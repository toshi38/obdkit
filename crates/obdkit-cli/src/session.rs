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
use crate::device::{describe_protocol, hex, protocol_name, Device};
use crate::failure::{Failure, Kind};
use crate::privacy::Privacy;
use crate::report::{self, escaped, escaped_lines, Body, Report};
use obdkit_diag::Transport;
use obdkit_stn::{CanTarget, IdBits, Identity, Message, Protocol, ReadRequest};
use serde_json::{json, Map, Value as Json};
use std::cell::RefCell;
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

/// What the tool takes from its surroundings, apart from its arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// The value of [`VARIABLE`], if it is set.
    pub session_log: Option<OsString>,
}

impl Env {
    /// The surroundings of this process.
    pub fn of_process() -> Env {
        Env {
            session_log: std::env::var_os(VARIABLE),
        }
    }

    /// Surroundings in which no session log is written.
    pub fn without_session_log() -> Env {
        Env {
            session_log: Some("off".into()),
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
        match open(directory, &date(now)) {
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
        }
    }

    /// Why the log is not written, the first time this is asked after it stopped.
    pub fn take_problem(&self) -> Option<String> {
        self.problem.borrow_mut().take()
    }

    /// `device` with every request it carries, and how it ended, put in the log.
    pub fn device<D: Device>(&self, device: D) -> Logged<'_, D> {
        Logged {
            device,
            session: self,
        }
    }

    /// The command has parsed and is about to run. `arguments` are the arguments as
    /// given; a serial number in a device path is masked like everywhere else.
    pub fn command_started(&self, command: &str, arguments: &[OsString]) {
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| escaped(&self.privacy.port(&argument.to_string_lossy())))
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

    /// The command ended with `code`, and with `failure` if it did not succeed.
    pub fn finished(&self, code: u8, failure: Option<&Failure>) {
        let mut fields = Map::new();
        fields.insert("exit_code".into(), json!(code));
        if let Some(failure) = failure {
            fields.insert("error".into(), json!(escaped_lines(&failure.message)));
            fields.insert("kind".into(), json!(kind_name(failure.kind)));
        }
        fields.insert(
            "stop".into(),
            json!(failure.is_some_and(|failure| stops(failure.kind))),
        );
        self.emit("command-finished", Json::Object(fields));
    }

    fn request(
        &self,
        target: &CanTarget,
        request: &ReadRequest,
        result: &obdkit_stn::error::Result<Vec<Message>>,
        proven: bool,
    ) {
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
        Kind::Output => "output",
    }
}

/// Whether a failure of this kind ended the command before its reads were made: the
/// adapter, the bus, the framing, or nothing answering. On a vehicle that stops the
/// procedure of `docs/first-vehicle.md`. A report with some failed reads in it, a file
/// that was refused and output that could not be written do not.
fn stops(kind: Kind) -> bool {
    match kind {
        Kind::Port
        | Kind::AdapterRestart
        | Kind::CanError
        | Kind::Timeout
        | Kind::FramingUnproven
        | Kind::Driver
        | Kind::Answer
        | Kind::NoAnswer => true,
        Kind::Usage | Kind::Input | Kind::Partial | Kind::Output => false,
    }
}

/// Opens the log file of `date` in `directory` for appending, making the directory if
/// it is not there. Refuses a place inside a git work tree that git does not ignore.
fn open(directory: &Path, date: &str) -> Result<std::fs::File, String> {
    let directory = std::path::absolute(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let file = directory.join(format!("{date}{SUFFIX}"));
    ignored_by_git(&file)?;
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The log can hold identifiers in full, with --show-identifiers.
        options.mode(0o600);
    }
    options
        .open(&file)
        .map_err(|error| format!("{}: {error}", file.display()))
}

/// Refuses `file`, which need not exist, if it is inside a git work tree and git does
/// not ignore it there. A place outside any work tree is accepted. Fails if git cannot
/// say.
fn ignored_by_git(file: &Path) -> Result<(), String> {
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
        Command::new("git")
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
    let inside = git(&["rev-parse".as_ref(), "--is-inside-work-tree".as_ref()])?;
    if !inside.status.success() || String::from_utf8_lossy(&inside.stdout).trim() != "true" {
        return Ok(());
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
            "{} is inside a git work tree and git does not ignore it. The log belongs \
             under local/",
            file.display()
        )),
        _ => Err(format!(
            "git could not say whether {} is ignored: {}",
            file.display(),
            String::from_utf8_lossy(&ignored.stderr).trim()
        )),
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
        let all = [
            (Kind::Usage, "usage", false),
            (Kind::Input, "input", false),
            (Kind::Port, "port", true),
            (Kind::AdapterRestart, "adapter-restart", true),
            (Kind::CanError, "can-error", true),
            (Kind::Timeout, "timeout", true),
            (Kind::FramingUnproven, "framing-unproven", true),
            (Kind::Driver, "driver", true),
            (Kind::Answer, "answer", true),
            (Kind::NoAnswer, "no-answer", true),
            (Kind::Partial, "partial", false),
            (Kind::Output, "output", false),
        ];
        for (kind, name, stop) in all {
            assert_eq!(kind_name(kind), name);
            assert_eq!(stops(kind), stop, "{name}");
        }
    }
}
