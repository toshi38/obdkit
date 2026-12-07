//! The session log: what each command did, appended to a file under `local/` as it
//! happens, for the operator page (`obdkit watch`) and for reading afterwards.
//!
//! One file per day (UTC), `YYYY-MM-DD.jsonl`, one JSON object per line. Every object
//! has `v` (the format, 1), `run` (one value per invocation), `seq` (0, 1, 2 and so on
//! within the run), `time` (UTC) and `event`. See `docs/cli.md`, "The session log".
//!
//! Three rules:
//!
//! - The log holds what standard output and standard error would show under the same
//!   options. Identifiers are masked by a [`Privacy`] of the log's own, made from the
//!   same `--show-identifiers`, so that what the log masks never changes what the
//!   report says was masked. Text is written with [`escaped`], and the report is the
//!   report's own text and JSON.
//! - Logging asks nothing of the adapter. Every event is made from what the command did
//!   anyway.
//! - Logging never fails a command. A log that cannot be opened or written is given up
//!   for the rest of the command, and the reason is kept for standard error, once.

use crate::commands::responders;
use crate::device::{describe_protocol, hex, protocol_name, Device, PROVING_REQUEST};
use crate::device::{RawEnd, RawExchange};
use crate::failure::{Failure, Kind};
use crate::privacy::Privacy;
use crate::report::{self, escaped, escaped_lines, Body, Report};
use obdkit_diag::Transport;
use obdkit_stn::{
    CanTarget, Capture, IdBits, Identity, Listen, ListenLimits, Message, Protocol, RawSanction,
    ReadRequest,
};
use serde_json::{json, Map, Value as Json};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The environment variable that names the directory of the session log, or turns the
/// log off with the value `off`.
pub const VARIABLE: &str = "OBDKIT_SESSION_LOG";

/// Where the session log is kept when nothing says otherwise, from the current
/// directory. In a checkout of the repository that is under `local/`, which git ignores.
pub const DEFAULT_DIRECTORY: &str = "local/sessions";

/// What the name of a log file ends in.
pub const SUFFIX: &str = ".jsonl";

/// The format of the log, in every event as `v`.
pub const FORMAT: u64 = 1;

/// Whether the process has been told to stop (an interrupt from the keyboard, a
/// termination, a hang-up) while a command that must leave the adapter in order runs.
///
/// A signal ends a process where it stands. In the middle of a raw session that
/// leaves the adapter a node that acknowledges every frame on the bus, with a raw
/// preset stored, and in the middle of a listen it leaves the adapter monitoring. So
/// `listen` and `raw-read` take the signals themselves ([`Interrupt::arm`]): the
/// signal is remembered here, the command sends nothing more, leaves as it always
/// does, and says that it was interrupted.
#[derive(Debug, Clone, Default)]
pub struct Interrupt(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Interrupt {
    /// Whether a signal has arrived, or [`Interrupt::raise`] was called.
    pub fn raised(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Remembers that the command is to stop.
    pub fn raise(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// From here on SIGINT, SIGTERM and SIGHUP are remembered here instead of ending
    /// the process. When one arrives, `note` is written to standard error at once, on
    /// a path of its own, since the command holds standard error while it runs.
    #[cfg(unix)]
    pub fn arm(&self, note: String) -> Result<(), String> {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP])
            .map_err(|error| error.to_string())?;
        let interrupt = self.clone();
        std::thread::Builder::new()
            .name("obdkit-signals".into())
            .spawn(move || {
                for _ in signals.forever() {
                    interrupt.raise();
                    if let Ok(mut stderr) =
                        std::fs::OpenOptions::new().write(true).open("/dev/stderr")
                    {
                        let _ = writeln!(stderr, "obdkit: {note}");
                    }
                }
            })
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Where the tool has no signals to take, a command runs as it would without this.
    #[cfg(not(unix))]
    pub fn arm(&self, _: String) -> Result<(), String> {
        Ok(())
    }
}

/// Two are the same only if they are one and the same.
impl PartialEq for Interrupt {
    fn eq(&self, other: &Interrupt) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Interrupt {}

/// What the tool takes from its surroundings, apart from its arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// The value of [`VARIABLE`], if it is set.
    pub session_log: Option<OsString>,
    /// Set when the process is told to stop.
    pub interrupt: Interrupt,
    /// Whether `listen` and `raw-read` take the signals of the process. Not in tests,
    /// where the process is the test runner's.
    pub signals: bool,
    /// In the tests of this crate, what a person types when the write gate asks for
    /// its confirmation, or why nobody can be asked. The tool as it is built for use
    /// has no such field: there the line is read from standard input at a terminal,
    /// after the operating system has authenticated the person.
    #[cfg(test)]
    pub(crate) typed: Option<Result<String, String>>,
    /// In the tests of this crate, whether the operating system authenticated the
    /// person, and the `local/` directory of the write gate.
    #[cfg(test)]
    pub(crate) authenticated: Option<Result<(), String>>,
    #[cfg(test)]
    pub(crate) local: Option<std::path::PathBuf>,
    /// In the tests of this crate, the power state of the computer.
    #[cfg(test)]
    pub(crate) power: Option<Result<obdkit_stn::write::Power, String>>,
}

impl Env {
    /// The surroundings of this process.
    pub fn of_process() -> Env {
        Env {
            session_log: std::env::var_os(VARIABLE),
            interrupt: Interrupt::default(),
            signals: true,
            #[cfg(test)]
            typed: None,
            #[cfg(test)]
            authenticated: None,
            #[cfg(test)]
            local: None,
            #[cfg(test)]
            power: None,
        }
    }

    /// Surroundings in which no session log is written.
    pub fn without_session_log() -> Env {
        Env {
            session_log: Some("off".into()),
            ..Env::default()
        }
    }
}

/// What the command line says about the session log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choice {
    /// Nothing: the environment decides, and then the default.
    #[default]
    Unset,
    /// `--no-session-log`.
    Off,
    /// `--session-log DIRECTORY`.
    Directory(String),
}

/// Where the session log goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Off,
    Directory(PathBuf),
}

/// Where the session log goes: what the command line says, then [`VARIABLE`], then
/// [`DEFAULT_DIRECTORY`].
pub fn place(choice: &Choice, env: &Env) -> Place {
    match choice {
        Choice::Off => Place::Off,
        Choice::Directory(directory) => Place::Directory(directory.into()),
        Choice::Unset => match &env.session_log {
            Some(value) if value == "off" => Place::Off,
            Some(value) if !value.is_empty() => Place::Directory(value.into()),
            _ => Place::Directory(DEFAULT_DIRECTORY.into()),
        },
    }
}

/// The log of one invocation.
pub struct Session {
    /// Masks what goes into the log. Not the one the report is printed with.
    privacy: Privacy,
    writer: RefCell<Option<Writer>>,
    /// Why the log is not written, until it has been said.
    problem: RefCell<Option<String>>,
    /// A request `01 00` was carried and its answer did not prove the framing. Kept
    /// whether or not a log is written.
    proving_read_unproven: Cell<bool>,
}

struct Writer {
    sink: Box<dyn Write>,
    run: String,
    seq: u64,
}

/// Counts the sessions of this process, so that two started in the same millisecond
/// have different names.
static SESSIONS: AtomicU64 = AtomicU64::new(0);

impl Session {
    /// A session that logs nothing.
    pub fn off() -> Session {
        Session {
            privacy: Privacy::new(false),
            writer: RefCell::new(None),
            problem: RefCell::new(None),
            proving_read_unproven: Cell::new(false),
        }
    }

    /// Opens the log of this invocation in `place`. If it cannot be opened, the session
    /// logs nothing and [`Session::take_problem`] says why.
    pub fn start(place: &Place, show_identifiers: bool) -> Session {
        let mut session = Session::off();
        session.privacy = Privacy::new(show_identifiers);
        let Place::Directory(directory) = place else {
            return session;
        };
        let now = SystemTime::now();
        match open(
            directory,
            &format!("{}{SUFFIX}", date(now)),
            Opening::Append,
        ) {
            Ok(file) => session.writer = RefCell::new(Some(Writer::new(Box::new(file), now))),
            Err(why) => session.problem = RefCell::new(Some(why)),
        }
        session
    }

    /// A session that writes to `sink`.
    #[cfg(test)]
    pub(crate) fn to_sink(sink: Box<dyn Write>, show_identifiers: bool) -> Session {
        Session {
            privacy: Privacy::new(show_identifiers),
            writer: RefCell::new(Some(Writer::new(sink, SystemTime::now()))),
            problem: RefCell::new(None),
            proving_read_unproven: Cell::new(false),
        }
    }

    /// Why the log is not written, the first time this is asked after it stopped.
    pub fn take_problem(&self) -> Option<String> {
        self.problem.borrow_mut().take()
    }

    /// Whether a request `01 00` of this command ended without an error and without
    /// proving the framing: nothing answered it, or what answered was not a response
    /// to service 01 PID 00.
    pub fn proving_read_unproven(&self) -> bool {
        self.proving_read_unproven.get()
    }

    /// `device` with every request it carries, and how it ended, put in the log.
    pub fn device<D: Device>(&self, device: D) -> Logged<'_, D> {
        Logged {
            device,
            session: self,
        }
    }

    /// The command has parsed and is about to run. `arguments` are the arguments as
    /// given, but for the value of `--port`: the name of a serial device can hold the
    /// adapter's serial number in more forms than `usbserial-` (a `by-id` name on
    /// Linux), and standard output never shows it, so unless identifiers are shown the
    /// name of the device is masked whole and its directory is kept.
    pub fn command_started(&self, command: &str, arguments: &[OsString]) {
        let mut after_port = false;
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| {
                let argument = argument.to_string_lossy();
                let shown = if std::mem::replace(&mut after_port, argument == "--port") {
                    self.device_path(&argument)
                } else {
                    self.privacy.port(&argument)
                };
                escaped(&shown)
            })
            .collect();
        self.emit(
            "command-started",
            json!({
                "command": command,
                "arguments": arguments,
                "identifiers_shown": self.privacy.shows_identifiers(),
            }),
        );
    }

    /// The path of a serial device as the log holds it: the part after `usbserial-`
    /// masked where there is one, and otherwise the whole name of the device.
    fn device_path(&self, path: &str) -> String {
        let masked = self.privacy.port(path);
        if masked != path || self.privacy.shows_identifiers() {
            return masked;
        }
        match path.rfind('/') {
            Some(at) => {
                let (directory, name) = path.split_at(at + 1);
                format!("{directory}{}", self.privacy.serial(name))
            }
            None => self.privacy.serial(path),
        }
    }

    /// The adapter was told to use `protocol`, and accepted it. `announcement` is what
    /// standard error says about the protocol and the target.
    pub fn protocol_selected(
        &self,
        protocol: Protocol,
        announcement: &[String],
        timeout_ms: Option<u16>,
    ) {
        let announcement: Vec<String> = announcement.iter().map(|line| escaped(line)).collect();
        self.emit(
            "protocol-selected",
            json!({
                "protocol": protocol_name(protocol),
                "description": describe_protocol(protocol),
                "announcement": announcement,
                "timeout_ms": timeout_ms,
            }),
        );
    }

    /// The tool said something about the proving read: `stage` is `needed` before it
    /// is sent, `passed`, `failed`, or `not-made` for a request no proving read can
    /// help. `text` is the line on standard error.
    pub fn framing_check(&self, stage: &str, text: &str) {
        self.emit(
            "framing-check",
            json!({ "stage": stage, "text": escaped(text) }),
        );
    }

    /// The report of the command, as standard output holds it with and without
    /// `--json`. For `adapter`, the identity and the voltage are an event of their own
    /// first.
    pub fn report(&self, report: &Report<'_>) {
        if self.writer.borrow().is_none() {
            return;
        }
        if let Body::Adapter {
            identity,
            voltage,
            protocol,
        } = &report.body
        {
            self.adapter(identity, *voltage, protocol);
        }
        let (failed, total) = report.failures();
        self.emit(
            "report",
            json!({
                "text": report.text(&self.privacy),
                "json": report.json(&self.privacy),
                "failed_reads": failed,
                "reads": total,
            }),
        );
    }

    fn adapter(&self, identity: &Identity, voltage: f32, protocol: &str) {
        self.emit(
            "adapter",
            json!({
                "device": escaped(&identity.device),
                "firmware": escaped(&identity.firmware),
                "serial": escaped(&self.privacy.serial(&identity.serial)),
                "voltage": report::volts(voltage),
                "adapter_protocol": escaped(protocol),
            }),
        );
    }

    /// Something a command did that is not a request: a listen, entering or leaving a
    /// raw session, one frame of a raw session. `fields` is given the log's own
    /// [`Privacy`], so that what it holds of a vehicle is masked as the log masks it.
    pub fn step(&self, event: &str, fields: impl FnOnce(&Privacy) -> Json) {
        if self.writer.borrow().is_none() {
            return;
        }
        self.emit(event, fields(&self.privacy));
    }

    /// The command ended with `code`, and with `failure` if it did not succeed. `stop`
    /// is [`Failure::stops_the_procedure`].
    pub fn finished(&self, code: u8, failure: Option<&Failure>, stop: bool) {
        let mut fields = Map::new();
        fields.insert("exit_code".into(), json!(code));
        if let Some(failure) = failure {
            fields.insert("error".into(), json!(escaped_lines(&failure.message)));
            fields.insert("kind".into(), json!(kind_name(failure.kind)));
        }
        fields.insert("stop".into(), json!(stop));
        self.emit("command-finished", Json::Object(fields));
    }

    fn request(
        &self,
        target: &CanTarget,
        request: &ReadRequest,
        result: &obdkit_stn::error::Result<Vec<Message>>,
        proven: bool,
    ) {
        if request.bytes() == PROVING_REQUEST && result.is_ok() && !proven {
            self.proving_read_unproven.set(true);
        }
        if self.writer.borrow().is_none() {
            return;
        }
        let mut fields = Map::new();
        fields.insert("to".into(), json!(target.request_id().to_string()));
        fields.insert("request".into(), json!(hex(request.bytes())));
        let event = match result {
            Ok(messages) => {
                let answers: Vec<Json> = messages
                    .iter()
                    .map(|message| {
                        json!({
                            "from": match target.id_bits() {
                                IdBits::Eleven => format!("{:03X}", message.id),
                                IdBits::TwentyNine => format!("{:08X}", message.id),
                            },
                            "message": self.privacy.hex(&message.data),
                        })
                    })
                    .collect();
                fields.insert("answers".into(), json!(answers));
                "request"
            }
            // The driver sent nothing.
            Err(
                error @ (obdkit_stn::Error::FramingUnproven(_)
                | obdkit_stn::Error::RequestRefused(_)
                | obdkit_stn::Error::InvalidCommand(_)),
            ) => {
                fields.insert(
                    "why".into(),
                    json!(escaped_lines(&self.privacy.driver_error(error))),
                );
                "refusal"
            }
            Err(error) => {
                fields.insert(
                    "error".into(),
                    json!(escaped_lines(
                        &Failure::driver(error, &self.privacy).message
                    )),
                );
                "request"
            }
        };
        fields.insert("answers_from".into(), json!(responders(target)));
        fields.insert("framing_proven".into(), json!(proven));
        self.emit(event, Json::Object(fields));
    }

    /// Appends one event. Does nothing once the log has failed.
    fn emit(&self, event: &str, fields: Json) {
        let mut writer = self.writer.borrow_mut();
        let Some(open) = writer.as_mut() else {
            return;
        };
        if let Err(why) = open.write(event, fields) {
            *writer = None;
            *self.problem.borrow_mut() = Some(format!(
                "the session log could not be written, and the rest of this command is \
                 not in it: {why}"
            ));
        }
    }
}

impl Writer {
    fn new(sink: Box<dyn Write>, now: SystemTime) -> Writer {
        Writer {
            sink,
            run: format!(
                "{}-{}-{}",
                timestamp(now).replace(['-', ':', '.'], ""),
                std::process::id(),
                SESSIONS.fetch_add(1, Ordering::Relaxed)
            ),
            seq: 0,
        }
    }

    /// Writes one event as one line, in one write: the file is opened for appending,
    /// so the lines of two invocations do not run into each other.
    fn write(&mut self, event: &str, fields: Json) -> Result<(), String> {
        let mut object = match fields {
            Json::Object(fields) => fields,
            _ => Map::new(),
        };
        object.insert("v".into(), json!(FORMAT));
        object.insert("run".into(), json!(self.run));
        object.insert("seq".into(), json!(self.seq));
        object.insert("time".into(), json!(timestamp(SystemTime::now())));
        object.insert("event".into(), json!(event));
        let mut line =
            report::json_line(&Json::Object(object)).map_err(|error| error.to_string())?;
        line.push('\n');
        self.sink
            .write_all(line.as_bytes())
            .map_err(|error| error.to_string())?;
        self.seq += 1;
        Ok(())
    }
}

/// An adapter whose requests, and how each ended, go into the session log.
///
/// It passes everything through as it is and asks the adapter nothing of its own.
pub struct Logged<'s, D> {
    device: D,
    session: &'s Session,
}

impl<D: Device> Transport for Logged<'_, D> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        let result = self.device.request(target, request);
        let proven = self.device.framing_proven_for(request);
        self.session.request(target, request, &result, proven);
        result
    }
}

impl<D: Device> Device for Logged<'_, D> {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        self.device.identity()
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        self.device.voltage()
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        self.device.protocol_description()
    }

    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()> {
        self.device.set_protocol(protocol)
    }

    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()> {
        self.device.set_response_timeout(milliseconds)
    }

    fn framing_proven_for(&self, request: &ReadRequest) -> bool {
        self.device.framing_proven_for(request)
    }

    fn listen(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
    ) -> obdkit_stn::error::Result<Capture> {
        self.device.listen(listen, limits)
    }

    fn raw_session(
        &mut self,
        sanction: RawSanction,
        limit: std::time::Duration,
        during: &mut dyn FnMut(&mut dyn RawExchange),
    ) -> RawEnd {
        self.device.raw_session(sanction, limit, during)
    }

    fn gate(
        &mut self,
        job: crate::device::GateJob<'_>,
        surroundings: &mut obdkit_stn::write::Surroundings<'_>,
    ) -> crate::device::GateEnd {
        self.device.gate(job, surroundings)
    }
}

/// The name of a kind of failure in the log.
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Usage => "usage",
        Kind::Input => "input",
        Kind::Port => "port",
        Kind::AdapterRestart => "adapter-restart",
        Kind::CanError => "can-error",
        Kind::Timeout => "timeout",
        Kind::FramingUnproven => "framing-unproven",
        Kind::Driver => "driver",
        Kind::Answer => "answer",
        Kind::NoAnswer => "no-answer",
        Kind::Partial => "partial",
        Kind::Sanction => "sanction",
        Kind::NotShown => "not-shown",
        Kind::CaptureLost => "capture-lost",
        Kind::Interrupted => "interrupted",
        Kind::WriteRefused => "write-refused",
        Kind::WriteRejected => "write-rejected",
        Kind::WriteMismatch => "write-mismatch",
        Kind::WriteUnknown => "write-unknown",
        Kind::WriteRecord => "write-record",
        Kind::Output => "output",
    }
}

/// How a file that holds data of a vehicle is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opening {
    /// For appending, made if it is not there: the session log.
    Append,
    /// Made, and refused if a file of that name is there: a capture.
    New,
}

/// Opens the file `name` in `directory` for writing, making the directory if it is not
/// there. Refuses a directory inside a git work tree unless git ignores what is put
/// there, and a file that is not a regular file of this user.
///
/// Whether git ignores the place is asked for `name`, and for an [`Opening::New`] file
/// for [`PROBE`] as well: a capture's own name is one git ignores wherever it lies, so
/// it says nothing about the directory.
pub(crate) fn open(
    directory: &Path,
    name: &str,
    opening: Opening,
) -> Result<std::fs::File, String> {
    let directory = std::path::absolute(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let path = directory.join(name);
    ignored_by_git(&path)?;
    if opening == Opening::New {
        ignored_by_git(&directory.join(PROBE))?;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        // The log can hold identifiers in full, with --show-identifiers.
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let refused = |why: String| format!("{}: {why}", path.display());
    let mut options = std::fs::OpenOptions::new();
    match opening {
        Opening::Append => options.append(true).create(true),
        Opening::New => options.write(true).create_new(true),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A link is not followed to wherever it leads, and a pipe with no reader is
        // an error here, where it would otherwise hold the command up for ever.
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(&path)
        .map_err(|error| refused(error.to_string()))?;
    // Asked of what was opened, not of the name, which may be something else by now.
    let metadata = file
        .metadata()
        .map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() {
        return Err(refused("not a regular file".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Only the owner of a file may change its mode, so this also refuses a file
        // that belongs to somebody else, and it closes a file that was left readable
        // by others.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|error| {
                refused(format!(
                    "its mode cannot be set, so it is not a file of this user: {error}"
                ))
            })?;
    }
    Ok(file)
}

/// A file name that no ignore rule is written for. Asking git about it in a directory
/// says whether the directory itself is ignored.
const PROBE: &str = "obdkit-file";

/// What git said when asked whether a directory is inside a work tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkTree {
    Inside,
    Outside,
    /// git failed in a way that does not say: a repository it does not trust or cannot
    /// read, for example.
    Unknown,
}

/// Reads the answer of `git rev-parse --is-inside-work-tree`. Only git saying that
/// there is no repository counts as outside one. Every other failure says nothing.
fn work_tree(succeeded: bool, stdout: &str, stderr: &str) -> WorkTree {
    match (succeeded, stdout.trim()) {
        (true, "true") => WorkTree::Inside,
        // Inside the `.git` directory of a repository: nothing there is tracked.
        (true, "false") => WorkTree::Outside,
        (false, _)
            if stderr
                .trim_start()
                .starts_with("fatal: not a git repository") =>
        {
            WorkTree::Outside
        }
        _ => WorkTree::Unknown,
    }
}

/// Refuses `file`, which need not exist, if it is inside a git work tree and git does
/// not ignore it there. A place outside any work tree is accepted. Fails if git cannot
/// say.
pub(crate) fn ignored_by_git(file: &Path) -> Result<(), String> {
    // git is run from the nearest directory that exists.
    let mut existing = file.parent();
    while let Some(directory) = existing {
        if directory.is_dir() {
            break;
        }
        existing = directory.parent();
    }
    let directory = existing.unwrap_or(Path::new("/"));
    let git = |args: &[&std::ffi::OsStr]| {
        let mut command = Command::new("git");
        // The repository is found from the directory, not from what the environment
        // names, and git's words are read in the language they are compared in.
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_NAMESPACE",
            "GIT_CEILING_DIRECTORIES",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        ] {
            command.env_remove(variable);
        }
        command
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .map_err(|error| {
                format!(
                    "cannot run git to check that {} is ignored: {error}",
                    file.display()
                )
            })
    };
    let cannot_say = |stderr: &[u8]| {
        format!(
            "git could not say whether {} is ignored: {}",
            file.display(),
            String::from_utf8_lossy(stderr).trim()
        )
    };
    let inside = git(&["rev-parse".as_ref(), "--is-inside-work-tree".as_ref()])?;
    match work_tree(
        inside.status.success(),
        &String::from_utf8_lossy(&inside.stdout),
        &String::from_utf8_lossy(&inside.stderr),
    ) {
        WorkTree::Outside => return Ok(()),
        WorkTree::Unknown => return Err(cannot_say(&inside.stderr)),
        WorkTree::Inside => {}
    }
    let ignored = git(&[
        "check-ignore".as_ref(),
        "-q".as_ref(),
        "--".as_ref(),
        file.as_os_str(),
    ])?;
    match ignored.status.code() {
        Some(0) => Ok(()),
        Some(1) => Err(format!(
            "{} is inside a git work tree and git does not ignore it. It belongs under \
             local/",
            file.display()
        )),
        _ => Err(cannot_say(&ignored.stderr)),
    }
}

/// The date of `time` in UTC, as `YYYY-MM-DD`.
pub(crate) fn date(time: SystemTime) -> String {
    timestamp(time)[..10].to_owned()
}

/// `time` in UTC, as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub(crate) fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil(seconds / 86_400);
    let of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60,
        since.subsec_millis()
    )
}

/// The year, month and day of the proleptic Gregorian calendar, `days` after 1 January
/// 1970. The year is counted from March inside, so that a leap day is the last day of
/// its year.
fn civil(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_place_is_the_command_line_then_the_environment_then_the_default() {
        let env = |value: Option<&str>| Env {
            session_log: value.map(OsString::from),
            ..Env::default()
        };
        let directory = |path: &str| Place::Directory(path.into());
        assert_eq!(
            place(&Choice::Unset, &env(None)),
            directory("local/sessions")
        );
        assert_eq!(
            place(&Choice::Unset, &env(Some(""))),
            directory("local/sessions")
        );
        assert_eq!(place(&Choice::Unset, &env(Some("off"))), Place::Off);
        assert_eq!(place(&Choice::Unset, &env(Some("/x/y"))), directory("/x/y"));
        assert_eq!(
            place(&Choice::Unset, &env(Some("./off"))),
            directory("./off")
        );
        assert_eq!(place(&Choice::Off, &env(Some("/x/y"))), Place::Off);
        assert_eq!(
            place(&Choice::Directory("z".into()), &env(Some("off"))),
            directory("z")
        );
        assert_eq!(
            place(&Choice::Unset, &Env::without_session_log()),
            Place::Off
        );
    }

    #[test]
    fn a_time_is_written_in_utc_with_milliseconds() {
        let at = |seconds: u64, millis: u64| {
            timestamp(UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(millis))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_399, 999), "2000-02-28T23:59:59.999Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(951_868_800, 7), "2000-03-01T00:00:00.007Z");
        assert_eq!(at(1_709_164_800, 0), "2024-02-29T00:00:00.000Z");
        assert_eq!(at(1_796_598_896, 120), "2026-12-06T23:14:56.120Z");
        assert_eq!(at(4_102_444_799, 0), "2099-12-31T23:59:59.000Z");
        assert_eq!(at(4_107_542_400, 0), "2100-03-01T00:00:00.000Z");
        assert_eq!(
            date(UNIX_EPOCH + Duration::from_secs(1_796_598_896)),
            "2026-12-06"
        );
    }

    #[test]
    fn every_kind_of_failure_has_a_name_and_only_some_stop() {
        // The name, whether it stops by itself, and whether it stops when the
        // command's `01 00` did not prove the framing.
        let all = [
            (Kind::Usage, "usage", false, false),
            (Kind::Input, "input", false, false),
            (Kind::Port, "port", true, true),
            (Kind::AdapterRestart, "adapter-restart", true, true),
            (Kind::CanError, "can-error", true, true),
            (Kind::Timeout, "timeout", true, true),
            (Kind::FramingUnproven, "framing-unproven", true, true),
            (Kind::Driver, "driver", true, true),
            (Kind::Answer, "answer", false, true),
            (Kind::NoAnswer, "no-answer", false, true),
            (Kind::Partial, "partial", false, true),
            (Kind::Sanction, "sanction", false, false),
            (Kind::NotShown, "not-shown", true, true),
            (Kind::CaptureLost, "capture-lost", true, true),
            (Kind::Interrupted, "interrupted", false, false),
            (Kind::Output, "output", false, false),
        ];
        for (kind, name, alone, unproven) in all {
            assert_eq!(kind_name(kind), name);
            let failure = Failure::new(kind, "x");
            assert_eq!(failure.stops_the_procedure(false), alone, "{name}");
            assert_eq!(failure.stops_the_procedure(true), unproven, "{name}");
        }
    }

    #[test]
    fn only_git_saying_there_is_no_repository_counts_as_outside_one() {
        assert_eq!(work_tree(true, "true\n", ""), WorkTree::Inside);
        assert_eq!(work_tree(true, "false\n", ""), WorkTree::Outside);
        assert_eq!(
            work_tree(
                false,
                "",
                "fatal: not a git repository (or any of the parent directories): .git\n"
            ),
            WorkTree::Outside
        );
        for stderr in [
            "fatal: detected dubious ownership in repository at '/x'\n",
            "fatal: invalid gitfile format: /x/.git\n",
            "fatal: unable to access '/x/.git/config': Permission denied\n",
            "error: something\nfatal: not a git repository\n",
            "",
        ] {
            assert_eq!(work_tree(false, "", stderr), WorkTree::Unknown, "{stderr}");
        }
        assert_eq!(work_tree(true, "", ""), WorkTree::Unknown);
    }
}
