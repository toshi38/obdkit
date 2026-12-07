//! The record of the first connection to a vehicle (`docs/first-vehicle.md`): which
//! steps of the procedure have been shown on which vehicle, written by the tools that
//! ran them, and the check each tool makes before it runs a step or a command that
//! comes after the procedure.
//!
//! Where the adapter is, as far as the record knows, is the place:
//!
//! - **unknown**: nothing on record, or a reading that did not say. Every command that
//!   uses a bus is refused until `obdkit adapter` has read the adapter.
//! - **on no vehicle**: the latest reading of `obdkit adapter` found nothing on the
//!   adapter's plug. Commands run as they always have and nothing is recorded: that is
//!   the bench.
//! - **on a vehicle**: a reading within the limits of step 1, with the one firmware the
//!   procedure is for, directly after a reading with nothing on the plug of the same
//!   adapter. That is the start of a connection. Steps 1 and 2 and the first read of
//!   step 3 are kept with the connection, because no vehicle identification number has
//!   been read yet. When `obd-info` reads one, the connection is tied to that vehicle and
//!   what it showed is carried into the vehicle's record. From then on a step is
//!   permitted once every step before it has been shown on that vehicle, with this
//!   adapter and this firmware.
//!
//! A stop blocks everything that uses a bus, whatever the place, until a person resets
//! the record (`obdkit procedure-reset`, at a terminal). So does a command that started
//! on a vehicle and has no end on record (it was killed, or its end could not be
//! written), and a log whose last line was never finished.
//!
//! The record cannot see an adapter that is moved to another vehicle between two
//! commands: no command but `obdkit adapter` reads where the adapter is, and the record
//! asks the adapter nothing. A vehicle identification number read later that is not the
//! one of the connection is a stop.
//!
//! Layout, under `local/procedure` of the checkout:
//!
//! - `record.lock`: held while the record is read and written.
//! - `adapter/log-NNNN.jsonl`: the adapter's log. Readings, commands started and ended,
//!   and the tie to a vehicle. One JSON object per line, each written whole and made
//!   durable before the command goes on.
//! - `index.json`: names each vehicle's directory by its identification number:
//!   `vehicle-` and sixteen random hex digits. No path derives from the number. A record
//!   that has a vehicle's directory and no index is refused.
//! - `vehicle-<id>/log-NNNN.jsonl`: the steps shown on the vehicle, and the stops.
//!
//! Only the newest log of each is read. A reset starts a new one, which begins with a
//! `reset` line, and leaves the old one as it was: the tool never changes or deletes a
//! line. Someone who edits or deletes the files by hand is not stopped by anything here.
//!
//! Every file is made where git does not track it, for its owner alone, and is read
//! without following a link. Nothing here knows of an adapter: the tools hand in what
//! they read.

use crate::sha256::sha256_hex;
use crate::{
    append_durably, ignored_by_git, locked, locked_elsewhere, new_directory, open, sync_directory,
    timestamp, write_new, Opening, PROBE,
};
use serde_json::{json, Map, Value as Json};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The directory of the record under `local/`.
pub const DIRECTORY: &str = "procedure";
const ADAPTER: &str = "adapter";
const INDEX: &str = "index.json";
const LOCK: &str = "record.lock";
const VEHICLE_PREFIX: &str = "vehicle-";
const INDEX_FORMAT: &str = "obdkit-procedure-index";
/// The directory of the locks that the commands running on a vehicle hold.
const RUNNING: &str = "running";
/// How long a reading with nothing on the adapter's plug stands, in milliseconds. After
/// it, every command that uses a bus is refused until `obdkit adapter` reads again.
pub const NO_VEHICLE_FOR_MS: u64 = 10 * 60 * 1000;
/// The largest log or index that is read, in bytes.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// What the person resets the record with.
pub const RESET_COMMAND: &str = "obdkit procedure-reset";

/// A step of `docs/first-vehicle.md` that the record keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    /// Step 1: `obdkit adapter`, plugged into the vehicle.
    Adapter,
    /// Step 2: `obdkit-adapter probe --record`.
    Probe,
    /// Step 3, in its order: `obd-pids`, `obd-info`, `obd-codes`, `obd-data`, then
    /// `obdkit-adapter run unit --record`.
    Pids,
    Info,
    Codes,
    Data,
    Unit,
    /// Step 4a: `obdkit-adapter run listen --record`.
    ListenRecorded,
    /// Step 4b: `obdkit listen` for named identifiers, with `--prove-read-path`.
    ListenNamed,
    /// Step 5a: `obdkit-adapter run raw-session --record`.
    RawSession,
    /// Step 5b: one `obdkit raw-read` of one unit, with `--prove-read-path`.
    RawRead,
}

/// Step 3 and what comes before it, in order.
const UP_TO_STEP_3: [Step; 7] = [
    Step::Adapter,
    Step::Probe,
    Step::Pids,
    Step::Info,
    Step::Codes,
    Step::Data,
    Step::Unit,
];

impl Step {
    /// Every step, in the order of the procedure.
    pub const ALL: [Step; 11] = [
        Step::Adapter,
        Step::Probe,
        Step::Pids,
        Step::Info,
        Step::Codes,
        Step::Data,
        Step::Unit,
        Step::ListenRecorded,
        Step::ListenNamed,
        Step::RawSession,
        Step::RawRead,
    ];

    /// The name of the step in the record and in what the tools print.
    pub fn id(self) -> &'static str {
        match self {
            Step::Adapter => "1",
            Step::Probe => "2",
            Step::Pids => "3-pids",
            Step::Info => "3-info",
            Step::Codes => "3-codes",
            Step::Data => "3-data",
            Step::Unit => "3-unit",
            Step::ListenRecorded => "4a",
            Step::ListenNamed => "4b",
            Step::RawSession => "5a",
            Step::RawRead => "5b",
        }
    }

    /// The command that is the step, as `docs/first-vehicle.md` gives it.
    pub fn command(self) -> &'static str {
        match self {
            Step::Adapter => "obdkit adapter",
            Step::Probe => "obdkit-adapter probe --record",
            Step::Pids => "obdkit obd-pids --protocol hs-can-500",
            Step::Info => "obdkit obd-info --protocol hs-can-500",
            Step::Codes => "obdkit obd-codes --protocol hs-can-500",
            Step::Data => "obdkit obd-data PID... --protocol hs-can-500",
            Step::Unit => "obdkit-adapter run unit --record",
            Step::ListenRecorded => "obdkit-adapter run listen --record",
            Step::ListenNamed => {
                "obdkit listen FILTER... --raw-protocol raw-hs-... --protocol hs-can-500 \
                 --prove-read-path"
            }
            Step::RawSession => "obdkit-adapter run raw-session --record",
            Step::RawRead => "obdkit raw-read ENTRY READ --protocol hs-can-500 --prove-read-path",
        }
    }

    pub fn from_id(id: &str) -> Option<Step> {
        Step::ALL.into_iter().find(|step| step.id() == id)
    }

    /// The steps that have to be shown before this one.
    pub fn before(self) -> Vec<Step> {
        match self {
            Step::ListenRecorded => UP_TO_STEP_3.to_vec(),
            Step::ListenNamed | Step::RawSession => {
                let mut steps = UP_TO_STEP_3.to_vec();
                steps.push(Step::ListenRecorded);
                steps
            }
            Step::RawRead => {
                let mut steps = UP_TO_STEP_3.to_vec();
                steps.extend([Step::ListenRecorded, Step::RawSession]);
                steps
            }
            step => {
                let at = UP_TO_STEP_3
                    .iter()
                    .position(|known| *known == step)
                    .unwrap_or(0);
                UP_TO_STEP_3[..at].to_vec()
            }
        }
    }
}

/// What a command is, as far as the procedure is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// The command is this step.
    Step(Step),
    /// A read that is no step: `uds-data`, `uds-dtcs`, `values`, the reads of step 3
    /// in another form. After step 3.
    Reads,
    /// A listen that is not step 4b: without `--prove-read-path`, or `--everything`.
    /// After step 4b.
    MoreListens,
    /// A raw read that is not the one of step 5b, and the listen on a bus whose bit
    /// rate no request has proven. After step 5b.
    AfterTheRawRead,
    /// The dry run or the execute of a write. After steps 3 and 4a.
    Write,
    /// A command that uses a bus and has no place in the procedure: another protocol,
    /// a scenario of `obdkit-adapter` that is no step. Only when the adapter is on no
    /// vehicle.
    NotOnAVehicle,
}

impl Use {
    /// The steps that have to be shown on the vehicle before the command runs there.
    pub fn needs(self) -> Vec<Step> {
        let mut three = UP_TO_STEP_3.to_vec();
        match self {
            Use::Step(step) => step.before(),
            Use::Reads => three,
            Use::MoreListens => {
                three.extend([Step::ListenRecorded, Step::ListenNamed]);
                three
            }
            Use::AfterTheRawRead => {
                three.extend([Step::ListenRecorded, Step::RawSession, Step::RawRead]);
                three
            }
            Use::Write => {
                three.push(Step::ListenRecorded);
                three
            }
            Use::NotOnAVehicle => Vec::new(),
        }
    }

    fn id(self) -> String {
        match self {
            Use::Step(step) => format!("step {}", step.id()),
            Use::Reads => "reads".into(),
            Use::MoreListens => "more listens".into(),
            Use::AfterTheRawRead => "after the raw read".into(),
            Use::Write => "write".into(),
            Use::NotOnAVehicle => "not on a vehicle".into(),
        }
    }
}

/// An adapter, as the record knows it: a digest of its serial number, which the tool
/// makes, and its firmware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterId {
    pub id: String,
    pub firmware: String,
}

/// What `obdkit adapter` read, sorted by the tool against the limits of step 1.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// Under the voltage that means nothing is on the plug.
    NothingOnThePlug { adapter: AdapterId, volts: f64 },
    /// Within the limits of step 1, with the firmware the procedure is for.
    OnAVehicle { adapter: AdapterId, volts: f64 },
    /// Something on the plug, outside the limits: step 1 stops the procedure.
    Stops { why: String },
    /// Something on the plug, with another firmware than the procedure is for. Nothing
    /// was sent: step 1 is refused, and where the adapter is is not known.
    OtherFirmware { why: String },
    /// The reading failed.
    Failed { why: String },
}

/// How a command that started on a vehicle ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// What its step must show was shown. `vin` is the vehicle identification number
    /// that `obd-info` read, the same from every control unit that gives one.
    Shown { vin: Option<String> },
    /// It did not show what its step must show, and did not stop the procedure: a
    /// finding, a refusal of the sanctions file, an interruption.
    NotShown(String),
    /// It stopped the procedure.
    Failed(String),
}

/// A step shown, as the record has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub step: Step,
    pub time: String,
    pub command: String,
}

/// Where the adapter is, as far as the record knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Unknown,
    NoVehicle {
        adapter: AdapterId,
        since: String,
        /// Whether the reading is older than [`NO_VEHICLE_FOR_MS`], so that it no longer
        /// stands.
        expired: bool,
    },
    Vehicle {
        adapter: AdapterId,
        since: String,
        /// The identification number of the vehicle the connection is tied to, once
        /// `obd-info` has read it.
        vin: Option<String>,
    },
}

/// What the record says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub place: Place,
    /// The steps shown, for the place: those of the connection, and once it is tied
    /// to a vehicle those of the vehicle with this adapter and this firmware.
    pub shown: Vec<Shown>,
    /// Why everything that uses a bus is refused until a reset, if it is.
    pub blocked: Option<String>,
    /// The command that is running on the vehicle now, if one is: it holds its lock.
    pub running: Option<String>,
}

impl Status {
    fn has(&self, step: Step) -> bool {
        self.shown.iter().any(|shown| shown.step == step)
    }

    /// The steps `what` needs that are not shown, in order.
    pub fn missing(&self, what: Use) -> Vec<Step> {
        what.needs()
            .into_iter()
            .filter(|step| !self.has(*step))
            .collect()
    }

    /// The steps that may be run next on the vehicle and have not been shown: each
    /// one whose steps before it are all shown.
    pub fn next(&self) -> Vec<Step> {
        Step::ALL
            .into_iter()
            .filter(|step| !self.has(*step) && self.missing(Use::Step(*step)).is_empty())
            .collect()
    }

    /// The identification number the connection is tied to.
    pub fn vin(&self) -> Option<&str> {
        match &self.place {
            Place::Vehicle { vin, .. } => vin.as_deref(),
            _ => None,
        }
    }
}

/// A command that the record let run.
#[derive(Debug)]
pub enum Begun {
    /// The adapter is on no vehicle: nothing is recorded, unless a bus answers.
    NoVehicle,
    /// On a vehicle: the start is on record and the end has to be.
    OnAVehicle {
        what: Use,
        command: String,
        vin: Option<String>,
        running: Running,
    },
}

/// The lock a command on a vehicle holds while it runs, through a file of its own.
/// A start on record without an end counts as a command that was killed only when
/// nothing holds that lock any more.
pub struct Running {
    path: PathBuf,
    _lock: std::fs::File,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Running({})", self.path.display())
    }
}

impl Begun {
    /// The identification number of the vehicle the connection is tied to.
    pub fn vin(&self) -> Option<&str> {
        match self {
            Begun::OnAVehicle { vin, .. } => vin.as_deref(),
            Begun::NoVehicle => None,
        }
    }
}

/// The record, in the directory `root` (`local/procedure`).
#[derive(Debug, Clone)]
pub struct Record {
    root: PathBuf,
    /// The clock a reading with nothing on the plug is held against.
    clock: fn() -> u64,
    /// Why the record cannot be used, if it cannot.
    problem: Option<String>,
}

/// A log as it was read: its lines, whether its last line was never finished, and
/// where its chain is broken.
struct Log {
    lines: Vec<Map<String, Json>>,
    torn: bool,
    /// Why the lines are not the chain the tool writes: a line that is not one of its
    /// lines, a line out of number, or one that does not hold the SHA-256 of the line
    /// before it. Only the lines before it are folded.
    broken: Option<String>,
    /// The SHA-256 of the last whole line, which the next line carries.
    last: String,
}

/// The newest log of a directory: its number and its path.
fn newest(directory: &Path) -> Result<Option<(u32, PathBuf)>, String> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", directory.display())),
    };
    let mut found = None;
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = name
            .strip_prefix("log-")
            .and_then(|rest| rest.strip_suffix(".jsonl"))
            .filter(|digits| digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            continue;
        };
        if found.as_ref().is_none_or(|(known, _)| number > *known) {
            found = Some((number, entry.path()));
        }
    }
    Ok(found)
}

fn log_name(number: u32) -> String {
    format!("log-{number:04}.jsonl")
}

/// Refuses `path` if it is a link.
fn not_a_link(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(format!(
            "{}: a link, and the record is not read through one",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// The bytes of the regular file at `path`. A link is not followed, and neither is one
/// in the place of the directory it is in.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    not_a_link(path)?;
    if let Some(parent) = path.parent() {
        not_a_link(parent)?;
    }
    let refused = |why: String| format!("{}: {why}", path.display());
    let metadata = std::fs::metadata(path).map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(refused(
            "not a regular file of a size the record has".into(),
        ));
    }
    std::fs::read(path).map_err(|error| refused(error.to_string()))
}

/// Reads a log and checks its chain from the first line to the last: each line is a
/// JSON object numbered in order (`n`, from 0) that holds the SHA-256 of the line
/// before it (`prev`, empty for the first). That shows a line that was added by hand,
/// changed, or taken out of the middle. It does not show lines taken off the end, or a
/// log written whole with a chain of its own. A last line without its line feed is
/// kept apart as torn.
fn read_log(path: &Path) -> Result<Log, String> {
    let text =
        String::from_utf8(read(path)?).map_err(|_| format!("{}: not text", path.display()))?;
    let mut parts: Vec<&str> = text.split('\n').collect();
    let torn = !parts.pop().unwrap_or("").is_empty();
    let mut log = Log {
        lines: Vec::new(),
        torn,
        broken: None,
        last: String::new(),
    };
    for (index, line) in parts.into_iter().enumerate() {
        let why = match serde_json::from_str::<Json>(line) {
            Ok(Json::Object(object)) => {
                if object.get("n").and_then(Json::as_u64) != Some(index as u64) {
                    Some("is not numbered in order")
                } else if object.get("prev").and_then(Json::as_str) != Some(log.last.as_str()) {
                    Some("does not hold the SHA-256 of the line before it")
                } else {
                    log.last = sha256_hex(line.as_bytes());
                    log.lines.push(object);
                    None
                }
            }
            _ => Some("is not a line of this tool's record"),
        };
        if let Some(why) = why {
            log.broken = Some(format!(
                "{}: line {} {why}: the record was changed by hand",
                path.display(),
                index + 1
            ));
            break;
        }
    }
    Ok(log)
}

fn text<'a>(line: &'a Map<String, Json>, name: &str) -> &'a str {
    line.get(name).and_then(Json::as_str).unwrap_or("")
}

fn adapter_of(line: &Map<String, Json>) -> AdapterId {
    AdapterId {
        id: text(line, "adapter").to_owned(),
        firmware: text(line, "firmware").to_owned(),
    }
}

/// The adapter's log, folded into what it says now.
#[derive(Debug, Default)]
struct Folded {
    place: FoldedPlace,
    /// The steps shown by the connection before it was tied to a vehicle.
    shown: Vec<Shown>,
    blocked: Option<String>,
    /// A command that started on a vehicle and has no end on record: its id, its
    /// command and its time.
    pending: Option<(String, String, String)>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum FoldedPlace {
    #[default]
    Unknown,
    NoVehicle {
        adapter: AdapterId,
        since: String,
        /// The time of the reading, in milliseconds since 1970.
        at_ms: u64,
    },
    Vehicle {
        adapter: AdapterId,
        since: String,
        /// The directory of the vehicle it is tied to.
        vehicle: Option<String>,
    },
}

fn fold(log: &Log) -> Folded {
    let mut folded = Folded::default();
    for line in &log.lines {
        let time = text(line, "time").to_owned();
        let command = text(line, "command").to_owned();
        match text(line, "event") {
            "reset" => folded = Folded::default(),
            "reading" => match text(line, "place") {
                "stop" => folded.blocked = Some(text(line, "why").to_owned()),
                "ignored" => {}
                _ if folded.blocked.is_some() => {}
                "none" => {
                    folded.place = FoldedPlace::NoVehicle {
                        adapter: adapter_of(line),
                        since: time,
                        at_ms: line.get("at_ms").and_then(Json::as_u64).unwrap_or(0),
                    };
                    folded.shown.clear();
                }
                "vehicle" if line.get("opened") == Some(&json!(true)) => {
                    folded.place = FoldedPlace::Vehicle {
                        adapter: adapter_of(line),
                        since: time.clone(),
                        vehicle: None,
                    };
                    folded.shown = vec![Shown {
                        step: Step::Adapter,
                        time,
                        command,
                    }];
                }
                "vehicle" => {
                    if matches!(folded.place, FoldedPlace::Vehicle { vehicle: None, .. }) {
                        folded.shown.push(Shown {
                            step: Step::Adapter,
                            time,
                            command,
                        });
                    }
                }
                _ => {
                    folded.place = FoldedPlace::Unknown;
                    folded.shown.clear();
                }
            },
            "started" => folded.pending = Some((text(line, "id").to_owned(), command, time)),
            "stop" => folded.blocked = Some(text(line, "why").to_owned()),
            "ended" => {
                folded.pending = None;
                match text(line, "outcome") {
                    "failed" => folded.blocked = Some(text(line, "why").to_owned()),
                    "shown" => {
                        let unbound =
                            matches!(folded.place, FoldedPlace::Vehicle { vehicle: None, .. });
                        if let (true, Some(step)) = (unbound, Step::from_id(text(line, "step"))) {
                            folded.shown.push(Shown {
                                step,
                                time,
                                command,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "bound" => {
                if let FoldedPlace::Vehicle { vehicle, .. } = &mut folded.place {
                    *vehicle = Some(text(line, "vehicle").to_owned());
                }
            }
            _ => {}
        }
    }
    if let Some(why) = &log.broken {
        folded.blocked = Some(why.clone());
    }
    if log.torn {
        folded.blocked.get_or_insert_with(|| {
            "the adapter's log ends in a line that was never finished: it may have been a \
             stop"
                .into()
        });
    }
    folded
}

/// A vehicle's log, folded: the steps shown with each adapter, and a stop.
struct VehicleLog {
    shown: Vec<(Shown, AdapterId)>,
    blocked: Option<String>,
}

fn fold_vehicle(log: &Log) -> VehicleLog {
    let mut folded = VehicleLog {
        shown: Vec::new(),
        blocked: None,
    };
    for line in &log.lines {
        match text(line, "event") {
            "reset" => {
                folded.shown.clear();
                folded.blocked = None;
            }
            "step" => match (text(line, "outcome"), Step::from_id(text(line, "step"))) {
                ("shown", Some(step)) => folded.shown.push((
                    Shown {
                        step,
                        time: text(line, "time").to_owned(),
                        command: text(line, "command").to_owned(),
                    },
                    adapter_of(line),
                )),
                ("failed", _) => folded.blocked = Some(text(line, "why").to_owned()),
                _ => {}
            },
            _ => {}
        }
    }
    if let Some(why) = &log.broken {
        folded.blocked = Some(why.clone());
    }
    if log.torn {
        folded.blocked.get_or_insert_with(|| {
            "the vehicle's log ends in a line that was never finished: it may have been a \
             stop"
                .into()
        });
    }
    folded
}

fn now() -> String {
    timestamp(SystemTime::now())
}

/// Milliseconds since 1970, by the computer's clock.
fn clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn random_hex() -> io::Result<String> {
    let mut random = [0u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn is_vehicle_name(name: &str) -> bool {
    name.strip_prefix(VEHICLE_PREFIX).is_some_and(|id| {
        id.len() == 16
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Record {
    /// The record in `root`, the `procedure` directory under `local/`. Nothing is read
    /// or made until it is asked.
    pub fn at(root: &Path) -> Record {
        Record {
            root: root.to_path_buf(),
            clock: clock_ms,
            problem: None,
        }
    }

    /// A record that cannot be used, for `why`: every command that uses a bus is then
    /// refused with it.
    pub fn unavailable(why: String) -> Record {
        Record {
            root: PathBuf::new(),
            clock: clock_ms,
            problem: Some(why),
        }
    }

    /// The record in the `procedure` directory of the `local/` of the main checkout of
    /// the repository `checkout` belongs to ([`crate::main_local`]), so that a stop
    /// recorded from one worktree is seen from every other.
    pub fn of_checkout(checkout: &Path) -> Record {
        match crate::main_local(checkout) {
            Ok(local) => Record::at(&local.join(DIRECTORY)),
            Err(why) => Record::unavailable(format!("the record of the procedure: {why}")),
        }
    }

    /// The same record, with a clock of a test.
    #[cfg(test)]
    fn with_clock(mut self, clock: fn() -> u64) -> Record {
        self.clock = clock;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Holds the record's lock, after checking that the record is in a place git does
    /// not track and is no link.
    fn lock(&self) -> Result<std::fs::File, String> {
        if let Some(why) = &self.problem {
            return Err(why.clone());
        }
        ignored_by_git(&self.root.join(PROBE))?;
        not_a_link(&self.root)?;
        locked(&self.root, LOCK).map_err(|error| error.to_string())
    }

    fn adapter_directory(&self) -> Result<PathBuf, String> {
        let directory = self.root.join(ADAPTER);
        not_a_link(&directory)?;
        Ok(directory)
    }

    /// The adapter's newest log, if it has one.
    fn adapter_log(&self) -> Result<Option<(u32, Log)>, String> {
        match newest(&self.adapter_directory()?)? {
            Some((number, path)) => Ok(Some((number, read_log(&path)?))),
            None => Ok(None),
        }
    }

    /// The identification numbers of the vehicles and their directories. A record with
    /// no index has none, unless it has a vehicle's directory: then the index was lost,
    /// and the record is refused.
    fn index(&self) -> Result<Map<String, Json>, String> {
        let path = self.root.join(INDEX);
        if std::fs::symlink_metadata(&path).is_err() {
            if let Some(directory) = self.a_vehicle_directory()? {
                return Err(format!(
                    "{}: the record has no index and has the directory {} of a vehicle. \
                     The index says whose each directory is, and without it the steps and \
                     the stops of a vehicle cannot be read: nothing that uses a bus runs \
                     until the index is back",
                    path.display(),
                    directory.display()
                ));
            }
            return Ok(Map::new());
        }
        let damaged = || format!("{}: not the index this tool writes", path.display());
        let index: Json = serde_json::from_slice(&read(&path)?).map_err(|_| damaged())?;
        if index.get("format") != Some(&json!(INDEX_FORMAT)) {
            return Err(damaged());
        }
        match index.get("vehicles") {
            Some(Json::Object(vehicles))
                if vehicles
                    .values()
                    .all(|name| name.as_str().is_some_and(is_vehicle_name)) =>
            {
                Ok(vehicles.clone())
            }
            _ => Err(damaged()),
        }
    }

    fn a_vehicle_directory(&self) -> Result<Option<PathBuf>, String> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{}: {error}", self.root.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", self.root.display()))?;
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(VEHICLE_PREFIX)
            {
                return Ok(Some(entry.path()));
            }
        }
        Ok(None)
    }

    fn vehicle_directory(&self, name: &str) -> Result<PathBuf, String> {
        if !is_vehicle_name(name) {
            return Err(format!(
                "{}: the adapter's log names a vehicle directory the tool does not make",
                self.root.join(ADAPTER).display()
            ));
        }
        let directory = self.root.join(name);
        not_a_link(&directory)?;
        Ok(directory)
    }

    fn vehicle_log(&self, name: &str) -> Result<Option<(u32, Log)>, String> {
        match newest(&self.vehicle_directory(name)?)? {
            Some((number, path)) => Ok(Some((number, read_log(&path)?))),
            None => Ok(None),
        }
    }

    /// The identification number whose directory is `name`.
    fn vin_of(index: &Map<String, Json>, name: &str) -> Option<String> {
        index
            .iter()
            .find(|(_, known)| known.as_str() == Some(name))
            .map(|(vin, _)| vin.clone())
    }

    /// The directory of the vehicle with this identification number, made with a
    /// random name and put in the index if it has none. Called with the lock held.
    fn vehicle_made(&self, vin: &str) -> Result<String, String> {
        let mut index = self.index()?;
        if let Some(name) = index.get(vin).and_then(Json::as_str) {
            return Ok(name.to_owned());
        }
        let io = |error: io::Error| error.to_string();
        let name = format!("{VEHICLE_PREFIX}{}", random_hex().map_err(io)?);
        // The directory first, its name on disk, and only then the entry that names it.
        new_directory(&self.root, &name).map_err(io)?;
        index.insert(vin.to_owned(), json!(name));
        let text = format!(
            "{}\n",
            json!({ "format": INDEX_FORMAT, "version": 1, "vehicles": index })
        );
        // Whole under another name, then put in place: the index is read as it was or
        // as it is, never in part.
        let temporary = format!("{INDEX}.{}", random_hex().map_err(io)?);
        write_new(&self.root, &temporary, text.as_bytes()).map_err(io)?;
        let renamed = std::fs::rename(self.root.join(&temporary), self.root.join(INDEX));
        if let Err(error) = renamed {
            let _ = std::fs::remove_file(self.root.join(&temporary));
            return Err(error.to_string());
        }
        sync_directory(&self.root).map_err(io)?;
        Ok(name)
    }

    /// Appends `line` to the newest log of `directory`, made if there is none, and
    /// returns once it is on disk.
    fn append(directory: &Path, line: Json) -> Result<(), String> {
        let (name, count, last) = match newest(directory)? {
            Some((number, path)) => {
                let log = read_log(&path)?;
                if log.torn || log.broken.is_some() {
                    return Err(format!(
                        "{}: nothing is added to a log whose last line was never finished or \
                         whose chain is broken. A person resets the record first",
                        path.display()
                    ));
                }
                (log_name(number), log.lines.len(), log.last)
            }
            None => (log_name(1), 0, String::new()),
        };
        let mut file = open(directory, &name, Opening::Append)?;
        let text = format!("{}\n", chained(line, count, &last));
        append_durably(&mut file, text.as_bytes())
            .and_then(|()| sync_directory(directory))
            .map_err(|error| format!("{}: {error}", directory.join(&name).display()))
    }

    /// Starts a new log in `directory` with a reset line.
    fn start_anew(directory: &Path, line: Json) -> Result<(), String> {
        let number = newest(directory)?.map_or(1, |(number, _)| number + 1);
        let text = format!("{}\n", chained(line, 0, ""));
        write_new(directory, &log_name(number), text.as_bytes())
            .map_err(|error| format!("{}: {error}", directory.display()))
    }

    /// What the record says, read with the lock held.
    /// The third value says whether nothing can be added to the adapter's log: its
    /// last line was never finished or its chain is broken.
    fn read_status(&self) -> Result<(Status, Folded, bool), String> {
        let index = self.index()?;
        let (folded, closed) = match self.adapter_log()? {
            Some((_, log)) => (fold(&log), log.torn || log.broken.is_some()),
            None => (Folded::default(), false),
        };
        let mut blocked = folded.blocked.clone();
        // A start without an end is a command that runs while its lock is held, and
        // one that was killed once nothing holds it.
        let mut running = None;
        if let (None, Some((id, command, time))) = (&blocked, &folded.pending) {
            let path = self.root.join(RUNNING).join(format!("{id}.lock"));
            let held = !id.is_empty()
                && locked_elsewhere(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
            if held {
                running = Some(command.clone());
            } else {
                blocked = Some(format!(
                    "`{command}` started on a vehicle at {time} and its end is not on record: \
                     it was killed or interrupted from outside, or its end could not be \
                     written"
                ));
            }
        }
        let (place, shown) = match &folded.place {
            FoldedPlace::Unknown => (Place::Unknown, Vec::new()),
            FoldedPlace::NoVehicle {
                adapter,
                since,
                at_ms,
            } => (
                Place::NoVehicle {
                    adapter: adapter.clone(),
                    since: since.clone(),
                    expired: (self.clock)().saturating_sub(*at_ms) > NO_VEHICLE_FOR_MS,
                },
                Vec::new(),
            ),
            FoldedPlace::Vehicle {
                adapter,
                since,
                vehicle: None,
            } => (
                Place::Vehicle {
                    adapter: adapter.clone(),
                    since: since.clone(),
                    vin: None,
                },
                folded.shown.clone(),
            ),
            FoldedPlace::Vehicle {
                adapter,
                since,
                vehicle: Some(name),
            } => {
                let Some(vin) = Self::vin_of(&index, name) else {
                    return Err(format!(
                        "{}: the adapter's log names the vehicle directory {name}, and the \
                         index does not",
                        self.root.join(INDEX).display()
                    ));
                };
                let vehicle = match self.vehicle_log(name)? {
                    Some((_, log)) => fold_vehicle(&log),
                    None => VehicleLog {
                        shown: Vec::new(),
                        blocked: None,
                    },
                };
                if blocked.is_none() {
                    blocked = vehicle
                        .blocked
                        .map(|why| format!("the vehicle has a stop on record: {why}"));
                }
                let shown = vehicle
                    .shown
                    .into_iter()
                    .filter(|(_, by)| by == adapter)
                    .map(|(shown, _)| shown)
                    .collect();
                (
                    Place::Vehicle {
                        adapter: adapter.clone(),
                        since: since.clone(),
                        vin: Some(vin),
                    },
                    shown,
                )
            }
        };
        Ok((
            Status {
                place,
                shown,
                blocked,
                running,
            },
            folded,
            closed,
        ))
    }

    /// What the record says now.
    pub fn status(&self) -> Result<Status, String> {
        let _lock = self.lock()?;
        self.read_status().map(|(status, _, _)| status)
    }

    /// Whether `command`, which is `what`, may run now. On a vehicle its start is put
    /// on record, and [`Record::end`] has to be called with how it ended. The error is
    /// the refusal, in words, and nothing is written for it.
    pub fn begin(&self, what: Use, command: &str) -> Result<(Begun, Status), String> {
        let _lock = self.lock()?;
        let (status, _, _) = self.read_status()?;
        if let Some(why) = &status.blocked {
            return Err(format!(
                "the record of the procedure has a stop: {why}. Nothing that uses a bus is \
                 run until a person has looked and reset the record with `{RESET_COMMAND}`, \
                 at a terminal"
            ));
        }
        if let Some(other) = &status.running {
            return Err(format!(
                "another command is running on the vehicle: `{other}`. One command uses the \
                 adapter at a time"
            ));
        }
        match &status.place {
            Place::Unknown => Err(
                "the record of the procedure does not know where the adapter is. Run \
                 `obdkit adapter` with nothing on the adapter's plug, and on a vehicle then \
                 again plugged in (docs/first-vehicle.md, step 1)"
                    .into(),
            ),
            Place::NoVehicle { expired: true, .. } => Err(format!(
                "the reading that has the adapter on no vehicle is older than {} minutes, \
                 and the adapter may have been plugged in since. Run `obdkit adapter` again \
                 (docs/first-vehicle.md, step 1)",
                NO_VEHICLE_FOR_MS / 60_000
            )),
            Place::NoVehicle { .. } => Ok((Begun::NoVehicle, status)),
            Place::Vehicle { vin, .. } => {
                if what == Use::NotOnAVehicle {
                    return Err(format!(
                        "the adapter is on a vehicle, as far as the record knows, and \
                         `{command}` is no step of docs/first-vehicle.md. It runs only with \
                         the adapter on no vehicle: `obdkit adapter` with nothing on its plug \
                         says so"
                    ));
                }
                let missing = status.missing(what);
                if let Some(first) = missing.first() {
                    let on = match vin {
                        Some(_) => "on this vehicle",
                        None => "in this connection",
                    };
                    return Err(format!(
                        "`{command}` comes after step {} of docs/first-vehicle.md, and that \
                         step has not been shown {on} (`{}`). Not shown: {}",
                        first.id(),
                        first.command(),
                        missing
                            .iter()
                            .map(|step| step.id())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                // The lock first, so that the start is never on record without a
                // holder while the command runs.
                let id = random_hex().map_err(|error| error.to_string())?;
                let name = format!("{id}.lock");
                let lock =
                    locked(&self.root.join(RUNNING), &name).map_err(|error| error.to_string())?;
                Self::append(
                    &self.adapter_directory()?,
                    json!({
                        "event": "started",
                        "time": now(),
                        "id": id,
                        "command": command,
                        "use": what.id(),
                    }),
                )?;
                let begun = Begun::OnAVehicle {
                    what,
                    command: command.to_owned(),
                    vin: vin.clone(),
                    running: Running {
                        path: self.root.join(RUNNING).join(name),
                        _lock: lock,
                    },
                };
                Ok((begun, status))
            }
        }
    }

    /// Puts on record how a command that [`Record::begin`] let run ended. Returns what
    /// is said about it. An error is a record that could not be written: the start is
    /// then on record without an end, which blocks.
    pub fn end(&self, begun: &Begun, outcome: &Outcome, commit: &str) -> Result<String, String> {
        let said = self.ended(begun, outcome, commit);
        // The end is on record, or could not be put there: either way the lock is let
        // go with `begun`, and its file is no longer needed. One that stays is a file
        // nothing holds, which says the same.
        if let (Ok(_), Begun::OnAVehicle { running, .. }) = (&said, begun) {
            let _ = std::fs::remove_file(&running.path);
        }
        said
    }

    fn ended(&self, begun: &Begun, outcome: &Outcome, commit: &str) -> Result<String, String> {
        let Begun::OnAVehicle { what, command, .. } = begun else {
            return Ok(String::new());
        };
        let _lock = self.lock()?;
        let (status, folded, _) = self.read_status()?;
        let adapter_directory = self.adapter_directory()?;
        let time = now();
        let step = match what {
            Use::Step(step) => Some(*step),
            _ => None,
        };
        let ended = |outcome: &str, why: &str| {
            json!({
                "event": "ended",
                "time": time,
                "command": command,
                "step": step.map(Step::id),
                "outcome": outcome,
                "why": why,
            })
        };
        let (adapter, vehicle) = match &folded.place {
            FoldedPlace::Vehicle {
                adapter, vehicle, ..
            } => (adapter.clone(), vehicle.clone()),
            _ => {
                // Reset while the command ran: its end goes on record, and a stop still
                // blocks.
                let (word, why) = match outcome {
                    Outcome::Failed(why) => ("failed", why.as_str()),
                    _ => ("done", ""),
                };
                Self::append(&adapter_directory, ended(word, why))?;
                return Ok("the record was reset while the command ran: nothing is \
                           recorded of it but its end"
                    .into());
            }
        };
        let step_line = |step: &str, outcome: &str, why: &str, time: &str, command: &str| {
            json!({
                "event": "step",
                "time": time,
                "step": step,
                "outcome": outcome,
                "why": why,
                "command": command,
                "adapter": adapter.id,
                "firmware": adapter.firmware,
                "commit": commit,
            })
        };
        match outcome {
            Outcome::Failed(why) => {
                let what_failed = match step {
                    Some(step) => format!("step {}", step.id()),
                    None => format!("`{command}`"),
                };
                let why = format!("{what_failed} stopped the procedure at {time}: {why}");
                if let Some(name) = &vehicle {
                    Self::append(
                        &self.vehicle_directory(name)?,
                        step_line(step.map_or("", Step::id), "failed", &why, &time, command),
                    )?;
                }
                Self::append(&adapter_directory, ended("failed", &why))?;
                Ok(format!(
                    "{why}. On record: everything that uses a bus is refused until a person \
                     resets the record with `{RESET_COMMAND}`"
                ))
            }
            Outcome::NotShown(why) => {
                Self::append(&adapter_directory, ended("not-shown", why))?;
                Ok(match step {
                    Some(step) => format!("step {} is not shown: {why}", step.id()),
                    None => String::new(),
                })
            }
            Outcome::Shown { vin } => {
                let Some(step) = step else {
                    Self::append(&adapter_directory, ended("done", ""))?;
                    return Ok(String::new());
                };
                if step == Step::Info {
                    let Some(vin) = vin else {
                        let why = "no vehicle identification number was read, so the \
                                   vehicle is not known";
                        Self::append(&adapter_directory, ended("not-shown", why))?;
                        return Ok(format!("step 3-info is not shown: {why}"));
                    };
                    match (&vehicle, status.vin()) {
                        (Some(_), Some(bound)) if bound != vin => {
                            let why = format!(
                                "obd-info read the identification number of another vehicle \
                                 than the one the record has the adapter on, at {time}. The \
                                 steps since the last `obdkit adapter` may have run on either"
                            );
                            if let Some(name) = &vehicle {
                                Self::append(
                                    &self.vehicle_directory(name)?,
                                    step_line(Step::Info.id(), "failed", &why, &time, command),
                                )?;
                            }
                            Self::append(&adapter_directory, ended("failed", &why))?;
                            return Ok(format!(
                                "{why}. On record as a stop: everything that uses a bus is \
                                 refused until a person resets the record with \
                                 `{RESET_COMMAND}`"
                            ));
                        }
                        (Some(_), _) => {}
                        (None, _) => {
                            let name = self.vehicle_made(vin)?;
                            let directory = self.vehicle_directory(&name)?;
                            let blocked = match self.vehicle_log(&name)? {
                                Some((_, log)) => fold_vehicle(&log).blocked,
                                None => None,
                            };
                            if blocked.is_none() {
                                for carried in &folded.shown {
                                    Self::append(
                                        &directory,
                                        step_line(
                                            carried.step.id(),
                                            "shown",
                                            "",
                                            &carried.time,
                                            &carried.command,
                                        ),
                                    )?;
                                }
                                Self::append(
                                    &directory,
                                    step_line(step.id(), "shown", "", &time, command),
                                )?;
                            }
                            Self::append(
                                &adapter_directory,
                                json!({ "event": "bound", "time": time, "vehicle": name }),
                            )?;
                            Self::append(&adapter_directory, ended("shown", ""))?;
                            return Ok(match blocked {
                                Some(why) => format!(
                                    "the connection is now tied to the vehicle whose \
                                     identification number ends in {}, which has a stop on \
                                     record: {why}",
                                    tail(vin)
                                ),
                                None => format!(
                                    "step 3-info shown. The connection is now tied to the \
                                     vehicle whose identification number ends in {}, and \
                                     steps {} of it are carried into that vehicle's record",
                                    tail(vin),
                                    folded
                                        .shown
                                        .iter()
                                        .map(|shown| shown.step.id())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ),
                            });
                        }
                    }
                }
                if let Some(name) = &vehicle {
                    Self::append(
                        &self.vehicle_directory(name)?,
                        step_line(step.id(), "shown", "", &time, command),
                    )?;
                }
                Self::append(&adapter_directory, ended("shown", ""))?;
                Ok(format!("step {} shown and recorded", step.id()))
            }
        }
    }

    /// Puts on record what `obdkit adapter` read. Returns what is said about it.
    pub fn reading(&self, reading: &Reading, commit: &str) -> Result<String, String> {
        const COMMAND: &str = "obdkit adapter";
        let _lock = self.lock()?;
        let (status, folded, closed) = self.read_status()?;
        if closed {
            return Err(
                "the adapter's log ends in a line that was never finished, or its chain is \
                 broken, and nothing is added to it: a person resets the record first"
                    .into(),
            );
        }
        if let Some(other) = &status.running {
            return Ok(format!(
                "another command is running on the vehicle (`{other}`): this reading changes \
                 nothing"
            ));
        }
        let adapter_directory = self.adapter_directory()?;
        let time = now();
        let line = |fields: Json| {
            let mut line = json!({ "event": "reading", "time": time, "command": COMMAND });
            if let (Json::Object(line), Json::Object(fields)) = (&mut line, fields) {
                line.extend(fields);
            }
            line
        };
        if let Some(why) = &status.blocked {
            Self::append(
                &adapter_directory,
                line(json!({ "place": "ignored", "why": "the record has a stop" })),
            )?;
            return Ok(format!(
                "the record has a stop ({why}): this reading changes nothing, until a person \
                 resets the record with `{RESET_COMMAND}`"
            ));
        }
        match reading {
            Reading::NothingOnThePlug { adapter, volts } => {
                Self::append(
                    &adapter_directory,
                    line(json!({
                        "place": "none",
                        "adapter": adapter.id,
                        "firmware": adapter.firmware,
                        "volts": volts,
                        "at_ms": (self.clock)(),
                    })),
                )?;
                Ok(
                    "the adapter is on no vehicle, as far as the record knows: commands are \
                    not recorded until it reads a vehicle's supply"
                        .into(),
                )
            }
            Reading::OnAVehicle { adapter, volts } => {
                let opens = matches!(
                    &folded.place,
                    FoldedPlace::NoVehicle { adapter: before, .. } if before == adapter
                );
                let repeats = matches!(
                    &folded.place,
                    FoldedPlace::Vehicle { adapter: before, .. } if before == adapter
                );
                if opens || repeats {
                    Self::append(
                        &adapter_directory,
                        line(json!({
                            "place": "vehicle",
                            "opened": opens,
                            "adapter": adapter.id,
                            "firmware": adapter.firmware,
                            "volts": volts,
                        })),
                    )?;
                    if let (
                        true,
                        FoldedPlace::Vehicle {
                            vehicle: Some(name),
                            ..
                        },
                    ) = (repeats, &folded.place)
                    {
                        Self::append(
                            &self.vehicle_directory(name)?,
                            json!({
                                "event": "step",
                                "time": time,
                                "step": Step::Adapter.id(),
                                "outcome": "shown",
                                "why": "",
                                "command": COMMAND,
                                "adapter": adapter.id,
                                "firmware": adapter.firmware,
                                "commit": commit,
                            }),
                        )?;
                    }
                    return Ok(if opens {
                        "step 1 shown: a connection to a vehicle starts here. Steps 1 and 2 \
                         and the first reads of step 3 are kept with it until obd-info has \
                         read the vehicle's identification number"
                            .into()
                    } else {
                        "step 1 shown again in this connection".into()
                    });
                }
                let why = match &folded.place {
                    FoldedPlace::Vehicle { .. } | FoldedPlace::NoVehicle { .. } => {
                        "the reading before it was of another adapter or another firmware"
                    }
                    FoldedPlace::Unknown => {
                        "there is no reading with nothing on the plug right before it"
                    }
                };
                Self::append(
                    &adapter_directory,
                    line(json!({
                        "place": "unknown",
                        "adapter": adapter.id,
                        "firmware": adapter.firmware,
                        "volts": volts,
                        "why": why,
                    })),
                )?;
                Ok(format!(
                    "step 1 is not shown: {why}. Step 1 starts with nothing on the adapter's \
                     plug: unplug the adapter, run `obdkit adapter`, plug it in, and run it \
                     again"
                ))
            }
            Reading::Stops { why } => self.reading_stops(&folded, why, &time, commit, &line),
            Reading::OtherFirmware { why } => {
                Self::append(
                    &adapter_directory,
                    line(json!({ "place": "unknown", "why": why })),
                )?;
                Ok(format!(
                    "step 1 is refused: {why}. Nothing was sent, and where the adapter is is \
                     not known: every command that uses a bus is refused until `obdkit \
                     adapter` reads it again with the firmware the procedure is for"
                ))
            }
            Reading::Failed { why } => {
                if matches!(folded.place, FoldedPlace::Vehicle { .. }) {
                    return self.reading_stops(&folded, why, &time, commit, &line);
                }
                Self::append(
                    &adapter_directory,
                    line(json!({ "place": "unknown", "why": why })),
                )?;
                Ok("the record does not know where the adapter is: the reading failed".into())
            }
        }
    }

    fn reading_stops(
        &self,
        folded: &Folded,
        why: &str,
        time: &str,
        commit: &str,
        line: &dyn Fn(Json) -> Json,
    ) -> Result<String, String> {
        let why = format!("step 1 stopped the procedure at {time}: {why}");
        if let FoldedPlace::Vehicle {
            vehicle: Some(name),
            adapter,
            ..
        } = &folded.place
        {
            Self::append(
                &self.vehicle_directory(name)?,
                json!({
                    "event": "step",
                    "time": time,
                    "step": Step::Adapter.id(),
                    "outcome": "failed",
                    "why": why,
                    "command": "obdkit adapter",
                    "adapter": adapter.id,
                    "firmware": adapter.firmware,
                    "commit": commit,
                }),
            )?;
        }
        Self::append(
            &self.adapter_directory()?,
            line(json!({ "place": "stop", "why": why })),
        )?;
        Ok(format!(
            "{why}. On record: everything that uses a bus is refused until a person resets \
             the record with `{RESET_COMMAND}`"
        ))
    }

    /// Puts a stop on record for `command`, which a bus answered while the record had
    /// the adapter on no vehicle: the adapter was on a bus after all. Nothing is done
    /// while the record has the adapter anywhere else.
    pub fn bus_answered(&self, command: &str) -> Result<String, String> {
        let _lock = self.lock()?;
        let (_, folded, closed) = self.read_status()?;
        if closed || !matches!(folded.place, FoldedPlace::NoVehicle { .. }) {
            return Ok(String::new());
        }
        let why = format!(
            "a bus answered `{command}` at {} while the record had the adapter on no \
             vehicle",
            now()
        );
        Self::append(
            &self.adapter_directory()?,
            json!({ "event": "stop", "time": now(), "command": command, "why": why }),
        )?;
        Ok(format!(
            "{why}. On record as a stop: everything that uses a bus is refused until a \
             person resets the record with `{RESET_COMMAND}`"
        ))
    }

    /// What a reset would clear: the identification number of the vehicle the
    /// connection is tied to, if it is, as far as the adapter's log can be read.
    pub fn reset_target(&self) -> Result<Option<String>, String> {
        let _lock = self.lock()?;
        Ok(self.bound_for_reset().ok().flatten().map(|(vin, _)| vin))
    }

    fn bound_for_reset(&self) -> Result<Option<(String, String)>, String> {
        let Some((_, log)) = self.adapter_log()? else {
            return Ok(None);
        };
        let FoldedPlace::Vehicle {
            vehicle: Some(name),
            ..
        } = fold(&log).place
        else {
            return Ok(None);
        };
        let index = self.index()?;
        Ok(Self::vin_of(&index, &name).map(|vin| (vin, name)))
    }

    /// Starts the adapter's log anew, and the log of the vehicle the connection is
    /// tied to: every step shown and every stop of both is left behind, and the next
    /// command that uses a bus needs `obdkit adapter` first. Only the command a person
    /// types at a terminal calls this. Returns what was reset, in words.
    pub fn reset(&self, by: &str) -> Result<String, String> {
        let _lock = self.lock()?;
        let line = json!({ "event": "reset", "time": now(), "by": by });
        // A log that cannot be read is left behind as well. A vehicle it was tied to
        // and that has a stop stays blocked until it is tied to again and reset then.
        let bound = self.bound_for_reset().ok().flatten();
        let mut said = Vec::new();
        if let Some((vin, name)) = &bound {
            Self::start_anew(&self.vehicle_directory(name)?, line.clone())?;
            said.push(format!(
                "the record of the vehicle whose identification number ends in {}",
                tail(vin)
            ));
        }
        let adapter_directory = self.adapter_directory()?;
        new_directory(&self.root, ADAPTER).map_err(|error| error.to_string())?;
        Self::start_anew(&adapter_directory, line)?;
        said.push("the adapter's log".into());
        Ok(format!(
            "reset: {}. Every step starts again from step 1",
            said.join(" and ")
        ))
    }
}

/// `line` with its place in the chain: its number and the SHA-256 of the line before.
fn chained(line: Json, n: usize, prev: &str) -> Json {
    let mut object = Map::new();
    object.insert("n".into(), json!(n));
    object.insert("prev".into(), json!(prev));
    if let Json::Object(fields) = line {
        object.extend(fields);
    }
    Json::Object(object)
}

/// The last six characters of an identification number, as the tools print it.
pub fn tail(vin: &str) -> String {
    let characters: Vec<char> = vin.chars().collect();
    characters[characters.len().saturating_sub(6)..]
        .iter()
        .collect()
}

#[cfg(test)]
#[path = "procedure_tests.rs"]
mod tests;
