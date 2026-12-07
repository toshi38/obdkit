//! The record store of the write gate, on disk (`docs/write-gate.md`, G5.2 and
//! section 7): the one implementation of [`Records`] that keeps records, used by the
//! command-line tool and by the tests that run the gate with it.
//!
//! It writes and reads files and nothing else: it holds no adapter, and every file is
//! written through `obdkit-local`, by the rules the tool's session log uses.
//!
//! One location, which the command-line tool keeps as `writes` under the `local/` of
//! the checkout it was built from, with a directory per vehicle and under it one
//! directory per attempt: `<UTC time>-<operation>-<kind>`, where the kind is
//! `dry-run`, `execute` or `resolve`. An attempt that ends before the vehicle is known is kept under
//! `unidentified`.
//!
//! - `index.json` names each vehicle's directory: `vehicle-` and sixteen random hex
//!   digits, drawn when the vehicle is first seen. No path derives from a vehicle
//!   identification number. It is the one file that is written again. It is read and
//!   written only while `index.lock` is locked, and a run that sees a vehicle first
//!   makes the vehicle's directory and the entry that names it in one hold of the
//!   lock: two first runs do not drop each other's entry, and no run sees a
//!   directory whose entry is still to come. It is written whole under another name
//!   and then put in place, the first one without writing over one that is there. A
//!   store that has a vehicle's directory and no index is refused: without the index
//!   nothing says whose a directory is, and a vehicle would get a second one, free
//!   of the block of the first.
//! - `log.jsonl`: one record per line, each made durable before the step it
//!   describes goes on. Each line carries the SHA-256 of the line before it.
//! - A dry run also has `before.bin` (the saved value), `before.json` (what it is
//!   and its SHA-256) and `report.txt`. The log line that reports the save holds
//!   that SHA-256, so the chain covers the saved value.
//! - `used/<digest>` in the vehicle's directory marks a digest that an execute was
//!   started with.
//! - What `resolve` found is a line in the log of its own attempt.
//!
//! What the chain of hashes shows, and what it does not: a line that was changed,
//! removed from the middle or put in shows. Lines removed from the end do not, and
//! neither does a record that was deleted whole. So the block on a vehicle does not
//! rest on the logs alone: every `used` mark needs an execute record with an intent
//! and an outcome that says what the unit holds, or a line of a `resolve`, and a
//! mark without one blocks. A deleted index does not lift it either: the store is
//! refused while it has a vehicle's directory and no index. Someone who removes a
//! mark by hand, rewrites the index, or writes a log with a chain of their own, is
//! not stopped by anything here. A vehicle's directory that is a link is refused, in
//! the store and in the mirror.
//!
//! Everything here holds identifiers in full and bytes read from a vehicle. It is
//! written only where git does not track it, by the rule the session log uses. No
//! record is ever deleted or changed by the tool.

use super::{Digest, Field, Previewed, ReadBack, Record, Records, Report, Tool};
use crate::adapter::CanId;
use obdkit_local::{
    append_durably, ignored_by_git, locked, new_directory, open, sync_directory, timestamp,
    write_new, Opening,
};
use serde_json::{json, Map, Value as Json};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const INDEX: &str = "index.json";
const INDEX_LOCK: &str = "index.lock";
const VEHICLE_PREFIX: &str = "vehicle-";
const LOG: &str = "log.jsonl";
const BEFORE: &str = "before.bin";
const BEFORE_FACTS: &str = "before.json";
const REPORT: &str = "report.txt";
const USED: &str = "used";
const UNIDENTIFIED: &str = "unidentified";
/// The largest file of a record that is read back, in bytes.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// What the vehicles file says about writing to a vehicle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writes {
    /// Where the vehicle's records are kept.
    pub store: PathBuf,
    /// Where the copy of a dry run record goes before an execute.
    pub mirror: Option<PathBuf>,
    /// The control units named, each by its request identifier and its serial number
    /// as bytes.
    pub units: Vec<(String, Vec<u8>)>,
}

/// The list of the vehicles that may be written to, as the store asks it: the
/// command-line tool's vehicles file (`docs/write-gate.md`, G4.8).
pub trait VehicleEntries {
    /// What the entry of the vehicle with this identification number says about
    /// writing to it. An error when the vehicle is not listed as one that may be
    /// written to. No message holds an identification number.
    fn writes(&self, vin: &str) -> Result<Writes, String>;
}

/// The SHA-256 of `bytes`, as 64 lower case hex digits: the chain of a log and the
/// saved value.
fn sha256_hex(bytes: &[u8]) -> String {
    Digest::of(bytes).to_string()
}

/// What a command does with the gate, as the name of its record says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    DryRun,
    Execute,
    Resolve,
}

impl Attempt {
    fn name(self) -> &'static str {
        match self {
            Attempt::DryRun => "dry-run",
            Attempt::Execute => "execute",
            Attempt::Resolve => "resolve",
        }
    }
}

/// The record of one attempt, and the store it is kept in.
pub struct Store {
    root: PathBuf,
    /// The directory a path of the vehicles file that does not start at the root of
    /// the file system is taken from: the `local/` directory.
    base: PathBuf,
    vehicles: Box<dyn VehicleEntries>,
    attempt: Attempt,
    operation: String,
    started: SystemTime,
    /// What the vehicle's entry says, once the vehicle has been approved.
    writes: Option<Writes>,
    /// The directory of this attempt, once the vehicle is known.
    directory: Option<PathBuf>,
    log: Option<std::fs::File>,
    /// Records appended before the vehicle was known.
    waiting: Vec<Record>,
    lines: u64,
    /// The SHA-256 of the line written last.
    previous: String,
    /// The first record that could not be made durable, in words.
    failure: Option<String>,
    /// The text of the report of a dry run.
    report_text: fn(&Report) -> String,
}

fn io_error(why: String) -> io::Error {
    io::Error::other(why)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn field_json(field: &Field) -> Json {
    match field {
        Field::Text(text) => json!(text),
        Field::Bytes(bytes) => json!(hex(bytes)),
        Field::Number(number) => json!(number),
        Field::Flag(flag) => json!(flag),
        Field::List(list) => Json::Array(list.iter().map(field_json).collect()),
    }
}

/// `path` with every link in it followed, as far as it exists: the part that exists
/// as the system names it, and the rest behind it. Two paths that lead to one place
/// are equal after this.
pub fn real(path: &Path) -> Result<PathBuf, String> {
    let path = std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut existing = path.as_path();
    let mut rest = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(mut real) => {
                real.extend(rest.iter().rev());
                return Ok(real);
            }
            // A link whose target is not there leads nowhere that can be named.
            Err(_)
                if existing
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.file_type().is_symlink()) =>
            {
                return Err(format!("{}: a link that leads nowhere", existing.display()))
            }
            Err(_) => match (existing.parent(), existing.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_owned());
                    existing = parent;
                }
                _ => return Err(format!("{}: no part of the path exists", path.display())),
            },
        }
    }
}

/// The bytes of the regular file at `path`. A link is not followed, and neither is
/// one in the place of the directory it is in.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let refused = |why: String| format!("{}: {why}", path.display());
    let linked = |path: &Path| {
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_type().is_symlink())
            .map_err(|error| refused(error.to_string()))
    };
    if linked(path)? || path.parent().map(linked).transpose()?.unwrap_or(false) {
        return Err(refused(
            "a link, and a record is not read through one".into(),
        ));
    }
    let metadata = std::fs::metadata(path).map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(refused("not a regular file of a size a record has".into()));
    }
    std::fs::read(path).map_err(|error| refused(error.to_string()))
}

/// How the end of a log is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Every line ends with its line feed. A dry run and a mirror copy are whole or
    /// not used.
    Whole,
    /// A last line without its line feed was being written when the tool or the
    /// computer stopped. It is taken as not there: what stands before it is the
    /// record. For the record of an execute, so that an intent whose outcome was
    /// never written can be resolved.
    MayBeTorn,
}

/// The lines of a log, after the chain of hashes has been checked from the first line
/// to the last: each line is a JSON object numbered in order, and holds the SHA-256
/// of the line before it. This shows a line that was changed, removed from the
/// middle or put in. It does not show lines removed from the end.
pub fn read_log(path: &Path, end: End) -> Result<Vec<Map<String, Json>>, String> {
    let text =
        String::from_utf8(read(path)?).map_err(|_| format!("{}: not text", path.display()))?;
    let broken = |number: usize, why: &str| {
        format!(
            "{}: line {number} {why}: the record was shortened or changed",
            path.display()
        )
    };
    let mut whole: Vec<&str> = text.split('\n').collect();
    // What stands behind the last line feed: nothing, or a line that has no end.
    let torn = whole.pop().unwrap_or("");
    if !torn.is_empty() && end == End::Whole {
        return Err(broken(whole.len() + 1, "does not end"));
    }
    let mut lines = Vec::new();
    let mut previous = String::new();
    for (index, line) in whole.into_iter().enumerate() {
        let number = index + 1;
        let Ok(Json::Object(object)) = serde_json::from_str::<Json>(line) else {
            return Err(broken(number, "is not a record"));
        };
        if object.get("n").and_then(Json::as_u64) != Some(index as u64) {
            return Err(broken(number, "is not numbered in order"));
        }
        if object.get("prev").and_then(Json::as_str) != Some(previous.as_str()) {
            return Err(broken(
                number,
                "does not hold the hash of the line before it",
            ));
        }
        previous = sha256_hex(line.as_bytes());
        lines.push(object);
    }
    Ok(lines)
}

fn kind(line: &Map<String, Json>) -> &str {
    line.get("kind").and_then(Json::as_str).unwrap_or("")
}

fn text<'a>(line: &'a Map<String, Json>, name: &str) -> Option<&'a str> {
    line.get(name).and_then(Json::as_str)
}

fn is_true(line: &Map<String, Json>, name: &str) -> bool {
    line.get(name) == Some(&json!(true))
}

/// The directories of a vehicle's attempts of one kind, oldest first. A link among
/// them is refused.
fn attempts(vehicle: &Path, attempt: Attempt) -> Result<Vec<PathBuf>, String> {
    let entries = match std::fs::read_dir(vehicle) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", vehicle.display())),
    };
    let ending = format!("-{}", attempt.name());
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", vehicle.display()))?;
        let path = entry.path();
        // A second record of the same moment has a number behind its name.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit());
        if !name.ends_with(&ending) {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if kind.is_symlink() {
            return Err(format!(
                "{}: a link, and a record is not read through one",
                path.display()
            ));
        }
        if kind.is_dir() {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// What the record of an execute says of the write it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub vin: String,
    pub operation: String,
    pub request_id: String,
    pub response_id: String,
    /// The protocol the execute ran on, by its name on the command line.
    pub protocol: String,
    pub digest: Digest,
    /// Whether the record has an intent. Without one nothing was sent.
    pub intent: bool,
    /// Whether the record has an outcome that says what the unit holds.
    pub outcome: bool,
}

/// Reads the record of an execute in `directory`: its chain of hashes, the vehicle
/// and the unit it identified, the protocol, and the digest it was confirmed or
/// started with. A last line that was never finished is taken as not there.
pub fn started(directory: &Path) -> Result<Started, String> {
    let lines = read_log(&directory.join(LOG), End::MayBeTorn)?;
    let no = |what: &str| format!("{}: the record has no {what}", directory.display());
    let find = |wanted: &str| lines.iter().find(|line| kind(line) == wanted);
    let identity = find("identity").ok_or_else(|| no("identified vehicle"))?;
    let field = |line: &Map<String, Json>, name: &str| {
        text(line, name).map(str::to_owned).ok_or_else(|| no(name))
    };
    // The digest is in the intent, and before that in the line that says the
    // confirmation was typed: a digest is marked used between the two.
    let digest = find("intent")
        .or_else(|| find("confirmed"))
        .and_then(|line| text(line, "digest"))
        .and_then(Digest::parse)
        .ok_or_else(|| {
            no("confirmed digest: the execute was refused before it could have marked one used")
        })?;
    Ok(Started {
        vin: field(identity, "vin")?,
        operation: find("plan")
            .and_then(|plan| text(plan, "operation"))
            .ok_or_else(|| no("plan"))?
            .to_owned(),
        request_id: field(identity, "request_id")?,
        response_id: field(identity, "response_id")?,
        protocol: find("adapter")
            .and_then(|adapter| text(adapter, "protocol"))
            .ok_or_else(|| no("protocol"))?
            .to_owned(),
        digest,
        intent: find("intent").is_some(),
        outcome: lines
            .iter()
            .any(|line| kind(line) == "outcome" && is_true(line, "resolved")),
    })
}

impl Store {
    /// The store at `root` for one attempt. Refused where git would track what is
    /// written there.
    pub fn new(
        root: &Path,
        base: &Path,
        vehicles: Box<dyn VehicleEntries>,
        attempt: Attempt,
        operation: &str,
        report_text: fn(&Report) -> String,
    ) -> Result<Store, String> {
        let root = real(root)?;
        ignored_by_git(&root.join("obdkit-file"))?;
        Ok(Store {
            root,
            base: base.to_path_buf(),
            vehicles,
            attempt,
            operation: operation.to_owned(),
            started: SystemTime::now(),
            writes: None,
            directory: None,
            log: None,
            waiting: Vec::new(),
            lines: 0,
            previous: String::new(),
            failure: None,
            report_text,
        })
    }

    /// The directory of this attempt, once it has one.
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    /// The first record of this attempt that could not be made durable, if one could
    /// not. The record of the attempt is then not whole.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    fn failed<T>(&mut self, what: &str, result: io::Result<T>) -> io::Result<T> {
        if let Err(error) = &result {
            self.failure
                .get_or_insert_with(|| format!("{what}: {error}"));
        }
        result
    }

    /// `index.lock`, locked for this run alone until what is returned is dropped. A
    /// store that is not there yet has no lock to take, and nothing in it to read. A
    /// root that cannot be looked at for any other reason is refused.
    fn index_lock(&self) -> Result<Option<std::fs::File>, String> {
        match std::fs::symlink_metadata(&self.root) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{}: {error}", self.root.display())),
        }
        locked(&self.root, INDEX_LOCK)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    /// The names of the vehicles' directories, by identification number, read while
    /// `index.lock` is locked. A run that sees a vehicle first makes its directory
    /// and the index entry that names it in one hold of the lock, so no other run
    /// sees the one without the other.
    fn index(&self) -> Result<Map<String, Json>, String> {
        let Some(lock) = self.index_lock()? else {
            return Ok(Map::new());
        };
        self.index_held(&lock)
    }

    /// The index, read by a run that holds `lock`. A store with no index has no
    /// vehicles, unless it has a vehicle's directory: then the index was lost, or a
    /// run stopped between the directory and the index, and the store is refused.
    fn index_held(&self, _lock: &std::fs::File) -> Result<Map<String, Json>, String> {
        let path = self.root.join(INDEX);
        if std::fs::symlink_metadata(&path).is_err() {
            if let Some(directory) = self.a_vehicle_directory()? {
                return Err(format!(
                    "{}: the store has no index and has the directory {} of a vehicle. \
                     The index says whose each directory is, and without it the block \
                     on a vehicle cannot be read: nothing is done with the store until \
                     its index is back (from the mirror or a backup)",
                    path.display(),
                    directory.display()
                ));
            }
            return Ok(Map::new());
        }
        let damaged = || format!("{}: not the index this tool wrote", path.display());
        let index: Json = serde_json::from_slice(&read(&path)?).map_err(|_| damaged())?;
        match index.get("vehicles") {
            Some(Json::Object(vehicles)) => Ok(vehicles.clone()),
            _ => Err(damaged()),
        }
    }

    /// A directory of a vehicle in the store, or a link in its place, if there is one.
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

    /// The directory of the vehicle with this identification number, if it has one.
    /// One that is a link is refused: the records of a vehicle are read where the
    /// store keeps them.
    pub fn vehicle_directory(&self, vin: &str) -> Result<Option<PathBuf>, String> {
        self.entry(&self.index()?, vin)
    }

    /// The directory that the index `vehicles` names for this identification number,
    /// if it names one. One that is a link is refused.
    fn entry(&self, vehicles: &Map<String, Json>, vin: &str) -> Result<Option<PathBuf>, String> {
        let name = match vehicles.get(vin) {
            None => return Ok(None),
            Some(Json::String(name)) => name.clone(),
            Some(_) => return Err(format!("{}: damaged", self.root.join(INDEX).display())),
        };
        let fits = name
            .strip_prefix(VEHICLE_PREFIX)
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if !fits {
            return Err(format!("{}: damaged", self.root.join(INDEX).display()));
        }
        let directory = self.root.join(name);
        if std::fs::symlink_metadata(&directory)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!(
                "{}: a link, and a record is not read through one",
                directory.display()
            ));
        }
        Ok(Some(directory))
    }

    /// The directory of the vehicle, made with a random name and put in the index
    /// if the vehicle has none. The index is read, and the directory and its entry
    /// made, in one hold of `index.lock`: two runs that each see a vehicle first both
    /// keep their entry, and no run sees a directory before the index that names it.
    fn vehicle_directory_made(&mut self, vin: &str) -> io::Result<PathBuf> {
        let lock = locked(&self.root, INDEX_LOCK)?;
        let mut vehicles = self.index_held(&lock).map_err(io_error)?;
        if let Some(directory) = self.entry(&vehicles, vin).map_err(io_error)? {
            return Ok(directory);
        }
        let random = self.nonce()?;
        let name = format!("{VEHICLE_PREFIX}{}", hex(&random[..8]).to_lowercase());
        // The directory first, its name on disk in the store, and only then the entry
        // of the index that names it.
        let directory = new_directory(&self.root, &name)?;
        vehicles.insert(vin.to_owned(), json!(name));
        let text = format!("{}\n", json!({ "vehicles": vehicles }));
        // A new file under another name, whole on disk, then put in place under the
        // index's name: a computer that stops in between leaves the index as it was
        // or as it is, never in part.
        let name_of_temporary = format!("{INDEX}.{}", hex(&random[8..]).to_lowercase());
        let (temporary, index) = (self.root.join(&name_of_temporary), self.root.join(INDEX));
        write_new(&self.root, &name_of_temporary, text.as_bytes())?;
        if std::fs::symlink_metadata(&index).is_err() {
            // The first index: a link under the name fails if one is there by now,
            // so that one is not written over.
            let linked = std::fs::hard_link(&temporary, &index);
            // Once the link is made the temporary name is a second name of the index,
            // and without it a file nothing reads. A failure to remove it leaves the
            // index in place, so the run goes on.
            let _ = std::fs::remove_file(&temporary);
            linked?;
        } else if let Err(error) = std::fs::rename(&temporary, &index) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        sync_directory(&self.root)?;
        Ok(directory)
    }

    /// Makes the directory of this attempt under `parent` and opens its log.
    fn begin(&mut self, parent: &Path) -> io::Result<()> {
        let stamp = timestamp(self.started).replace([':', '.'], "");
        let base = format!("{stamp}-{}-{}", self.operation, self.attempt.name());
        for number in 1..=99 {
            let name = match number {
                1 => base.clone(),
                _ => format!("{base}-{number}"),
            };
            let directory = parent.join(name);
            match open(&directory, LOG, Opening::New) {
                Ok(log) => {
                    sync_directory(&directory)?;
                    sync_directory(parent)?;
                    self.directory = Some(directory);
                    self.log = Some(log);
                    for record in std::mem::take(&mut self.waiting) {
                        self.write(&record)?;
                    }
                    return Ok(());
                }
                Err(_) if directory.join(LOG).exists() => continue,
                Err(why) => return Err(io_error(why)),
            }
        }
        Err(io_error(format!(
            "{}: too many records of the same moment",
            parent.display()
        )))
    }

    /// Writes one record as one line and returns after it is on disk.
    fn write(&mut self, record: &Record) -> io::Result<()> {
        let Some(log) = self.log.as_mut() else {
            return Err(io_error("the record has no log yet".into()));
        };
        let mut object = Map::new();
        for (name, field) in &record.fields {
            object.insert((*name).to_owned(), field_json(field));
        }
        object.insert("n".into(), json!(self.lines));
        object.insert("time".into(), json!(timestamp(SystemTime::now())));
        object.insert("kind".into(), json!(record.kind));
        object.insert("prev".into(), json!(self.previous));
        let line = Json::Object(object).to_string();
        append_durably(log, format!("{line}\n").as_bytes())?;
        self.previous = sha256_hex(line.as_bytes());
        self.lines += 1;
        Ok(())
    }

    /// The first line of an attempt's record: the adapter, its firmware, its serial
    /// number as it is shown (masked), the protocol by its name on the command line,
    /// and the tool. [`started`] reads the protocol from it, for `resolve`.
    pub fn adapter_record(
        &mut self,
        device: &str,
        firmware: &str,
        serial: &str,
        protocol: &str,
        tool: &Tool,
    ) {
        let text = |text: &str| Field::Text(text.to_owned());
        let _ = self.append(&Record {
            kind: "adapter",
            fields: vec![
                ("device", text(device)),
                ("firmware", text(firmware)),
                ("serial", text(serial)),
                ("protocol", text(protocol)),
                ("tool_version", text(&tool.version)),
                ("tool_commit", text(&tool.commit)),
            ],
        });
    }

    /// What a `resolve` found for the write of the execute record `of`, which
    /// [`started`] read, as a line of this attempt's own record under the chain of its
    /// log. Returns whether it is an outcome of that write, which lifts the block on
    /// the vehicle (`has_outcome`): a value that was read, and not one that could not
    /// be, and a line that is on disk.
    pub fn resolution(&mut self, of: &Path, started: &Started, found: &ReadBack) -> bool {
        let (word, read) = match found {
            ReadBack::Unreadable(_) => ("unreadable", false),
            // Not what `resolve` finds: it reads after the time has passed.
            ReadBack::UnchangedTooSoon => ("unchanged", false),
            ReadBack::Unchanged => ("unchanged", true),
            ReadBack::AsExpected => ("as expected", true),
            ReadBack::Other(_) => ("other", true),
        };
        let text = |text: &str| Field::Text(text.to_owned());
        let appended = self.append(&Record {
            kind: "resolution",
            fields: vec![
                ("digest", text(&started.digest.to_string())),
                ("of", text(&of.display().to_string())),
                ("found", text(word)),
                ("resolved", Field::Flag(read)),
            ],
        });
        read && appended.is_ok()
    }

    /// Adds what was shown to the person to the record.
    pub fn shown(&mut self, shown: &str) {
        let _ = self.append(&Record {
            kind: "shown",
            fields: vec![("text", Field::Text(shown.to_owned()))],
        });
    }

    /// Ends the attempt. One that never knew its vehicle is kept under
    /// `unidentified`, so that it leaves a record all the same.
    pub fn finish(&mut self) {
        if self.log.is_none() && !self.waiting.is_empty() {
            let parent = self.root.join(UNIDENTIFIED);
            let begun = self.begin(&parent);
            let _ = self.failed("the record of the attempt", begun);
        }
    }

    /// The directory of the dry run of `vin` that saved under `digest`, and the
    /// lines of its log: the newest whose chain of hashes holds.
    fn dry_run(
        &self,
        vin: &str,
        digest: &Digest,
    ) -> Result<(PathBuf, Vec<Map<String, Json>>), String> {
        let wanted = digest.to_string();
        let mut problem = None;
        let vehicle = self.vehicle_directory(vin)?;
        let directories = match &vehicle {
            Some(vehicle) => attempts(vehicle, Attempt::DryRun)?,
            None => Vec::new(),
        };
        for directory in directories.into_iter().rev() {
            match read_log(&directory.join(LOG), End::Whole) {
                Ok(lines) => {
                    let saved = lines.iter().any(|line| {
                        kind(line) == "saved" && text(line, "digest") == Some(wanted.as_str())
                    });
                    if saved {
                        return Ok((directory, lines));
                    }
                }
                Err(why) => problem = Some(why),
            }
        }
        Err(match problem {
            Some(why) => format!("no dry run record for this digest was found, and {why}"),
            None => "no dry run record for this digest is in the vehicle's directory of the \
                     record store. A digest executes only where its dry run was made"
                .to_owned(),
        })
    }

    /// Whether the write that was started with `digest` has an outcome on record: an
    /// execute with an intent for it and an outcome that says what the unit holds,
    /// or a line of a `resolve` that read the value back for it.
    pub fn has_outcome(&self, vin: &str, digest: &Digest) -> Result<bool, String> {
        let Some(vehicle) = self.vehicle_directory(vin)? else {
            return Ok(false);
        };
        let wanted = digest.to_string();
        let of_this = |line: &Map<String, Json>| text(line, "digest") == Some(wanted.as_str());
        for directory in attempts(&vehicle, Attempt::Execute)? {
            let lines = read_log(&directory.join(LOG), End::MayBeTorn)?;
            let intent = lines
                .iter()
                .any(|line| kind(line) == "intent" && of_this(line));
            let outcome = lines
                .iter()
                .any(|line| kind(line) == "outcome" && of_this(line) && is_true(line, "resolved"));
            if intent && outcome {
                return Ok(true);
            }
        }
        for directory in attempts(&vehicle, Attempt::Resolve)? {
            // A record of a resolve that does not hold together resolves nothing.
            let Ok(lines) = read_log(&directory.join(LOG), End::Whole) else {
                continue;
            };
            if lines.iter().any(|line| {
                kind(line) == "resolution" && of_this(line) && is_true(line, "resolved")
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Records for Store {
    fn vehicle(&mut self, vin: &str) -> io::Result<()> {
        if self.log.is_some() {
            return Ok(());
        }
        let begun = self
            .vehicle_directory_made(vin)
            .and_then(|parent| self.begin(&parent));
        self.failed("the record of the attempt", begun)
    }

    fn approve(
        &mut self,
        vin: &str,
        request_id: CanId,
        serial_number: Option<&[u8]>,
    ) -> Result<(), String> {
        let writes = self.vehicles.writes(vin)?;
        let named = real(&self.base.join(&writes.store))
            .map_err(|why| format!("the store of the vehicle's entry: {why}"))?;
        if named != self.root {
            return Err(
                "the record store of this tool is not the one the vehicle's entry names \
                 (`store` under `writes`). The records of a vehicle are kept in one place"
                    .into(),
            );
        }
        if let Some(serial) = serial_number {
            let request = request_id.to_string();
            let listed = writes
                .units
                .iter()
                .find(|(known, _)| *known == request)
                .map(|(_, serial)| serial.as_slice());
            match listed {
                Some(listed) if listed == serial => {}
                Some(_) => {
                    return Err(format!(
                        "the control unit at {request} reports another serial number than \
                         the vehicle's entry names for it: it may not be the unit of this \
                         vehicle"
                    ))
                }
                None => {
                    return Err(format!(
                        "the control unit at {request} reports a serial number, and the \
                         vehicle's entry names none for it (`units` under `writes`)"
                    ))
                }
            }
        }
        self.writes = Some(writes);
        Ok(())
    }

    fn unresolved(&mut self, vin: &str) -> Result<Option<String>, String> {
        let Some(vehicle) = self.vehicle_directory(vin)? else {
            return Ok(None);
        };
        // Every digest an execute was started with needs its outcome.
        let marks = vehicle.join(USED);
        let entries = match std::fs::read_dir(&marks) {
            Ok(entries) => entries.collect::<Result<Vec<_>, _>>(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
        .map_err(|error| format!("{}: {error}", marks.display()))?;
        let mut digests = Vec::new();
        for entry in entries {
            let name = entry.file_name();
            let Some(digest) = name.to_str().and_then(Digest::parse) else {
                return Err(format!(
                    "{}: something that is not the mark of a digest",
                    entry.path().display()
                ));
            };
            digests.push(digest);
        }
        // And every execute that recorded an intent, should its mark be gone.
        let executes = attempts(&vehicle, Attempt::Execute)?;
        for directory in &executes {
            if Some(directory.as_path()) == self.directory() {
                continue;
            }
            let lines = read_log(&directory.join(LOG), End::MayBeTorn)?;
            let intent = lines.iter().find(|line| kind(line) == "intent");
            if let Some(digest) = intent
                .and_then(|line| text(line, "digest"))
                .and_then(Digest::parse)
            {
                if !digests.contains(&digest) {
                    digests.push(digest);
                }
            }
        }
        digests.sort_by_key(Digest::to_string);
        for digest in digests {
            if self.has_outcome(vin, &digest)? {
                continue;
            }
            // The record to resolve is the execute that was confirmed with the digest.
            for directory in &executes {
                if started(directory).is_ok_and(|started| started.digest == digest) {
                    return Ok(Some(directory.display().to_string()));
                }
            }
            return Ok(Some(format!(
                "{}, a mark with no record of the execute that made it: nothing here \
                 says what was sent. Read the control unit, and remove the mark by hand \
                 once it is known what it holds",
                marks.join(digest.to_string()).display()
            )));
        }
        Ok(None)
    }

    fn append(&mut self, record: &Record) -> io::Result<()> {
        if self.log.is_none() {
            self.waiting.push(record.clone());
            return Ok(());
        }
        let written = self.write(record);
        self.failed("a line of the record", written)
    }

    fn nonce(&mut self) -> io::Result<[u8; 16]> {
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        Ok(random)
    }

    fn save(&mut self, report: &Report) -> io::Result<()> {
        let Some(directory) = self.directory.clone() else {
            let none = Err(io_error("the record has no directory yet".into()));
            return self.failed("the saved value", none);
        };
        let optional = |bytes: &Option<Vec<u8>>| bytes.as_deref().map(hex);
        let facts = json!({
            "operation": report.operation,
            "version": report.version,
            "what": "the answers to the reads of the trouble codes and of the snapshot and \
                     extended data records of each stored code",
            "request_id": report.request_id.to_string(),
            "response_id": report.response_id.to_string(),
            "part_number": hex(&report.part_number),
            "software_number": optional(&report.software_number),
            "software_version": optional(&report.software_version),
            "hardware_number": optional(&report.hardware_number),
            "serial_number": optional(&report.serial_number),
            "length": report.saved.len(),
            "sha256": report.saved_sha256.to_string(),
            "digest": report.digest.to_string(),
        });
        let saved = write_new(&directory, BEFORE, &report.saved)
            .and_then(|()| write_new(&directory, BEFORE_FACTS, format!("{facts}\n").as_bytes()))
            .and_then(|()| write_new(&directory, REPORT, (self.report_text)(report).as_bytes()));
        self.failed("the saved value", saved)
    }

    fn previewed(&mut self, vin: &str, digest: &Digest) -> Result<Previewed, String> {
        let (directory, lines) = self.dry_run(vin, digest)?;
        let wanted = digest.to_string();
        let of_this = |line: &&Map<String, Json>| text(line, "digest") == Some(wanted.as_str());
        let changed =
            |what: &str| format!("{}: {what}: the record was changed", directory.display());
        let saved = read(&directory.join(BEFORE))?;
        let sha256 = sha256_hex(&saved);
        let logged = lines
            .iter()
            .filter(of_this)
            .find(|line| kind(line) == "saved")
            .and_then(|line| text(line, "sha256"));
        if logged != Some(sha256.as_str()) {
            return Err(changed(
                "the saved value does not have the SHA-256 its log gives",
            ));
        }
        let facts: Json = serde_json::from_slice(&read(&directory.join(BEFORE_FACTS))?)
            .map_err(|_| changed("before.json is not what was written"))?;
        if facts.get("sha256").and_then(Json::as_str) != Some(sha256.as_str()) {
            return Err(changed(
                "the saved value does not have the SHA-256 before.json gives",
            ));
        }
        let plan = lines
            .iter()
            .filter(of_this)
            .find(|line| kind(line) == "plan")
            .ok_or_else(|| changed("the log has no plan for the digest"))?;
        let mut parts = Vec::new();
        for part in plan
            .get("parts")
            .and_then(Json::as_array)
            .ok_or_else(|| changed("the plan has no parts"))?
        {
            let pair = part.as_array().map(Vec::as_slice);
            let Some([Json::String(name), Json::String(digest)]) = pair else {
                return Err(changed("a part of the plan is not a name and a digest"));
            };
            let digest =
                Digest::parse(digest).ok_or_else(|| changed("a part of the plan has no digest"))?;
            parts.push((name.clone(), digest));
        }
        let digits = text(plan, "nonce").unwrap_or("");
        let mut nonce = [0u8; 16];
        if digits.len() != 32 || !digits.is_ascii() {
            return Err(changed("the plan has no random value"));
        }
        for (index, byte) in nonce.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&digits[2 * index..2 * index + 2], 16)
                .map_err(|_| changed("the plan has no random value"))?;
        }
        Ok(Previewed {
            saved,
            parts,
            nonce,
        })
    }

    fn used(&mut self, vin: &str, digest: &Digest) -> Result<bool, String> {
        Ok(match self.vehicle_directory(vin)? {
            Some(vehicle) => vehicle.join(USED).join(digest.to_string()).exists(),
            None => false,
        })
    }

    fn mirror(&mut self, vin: &str, digest: &Digest) -> Result<(), String> {
        let Some(mirror) = self
            .writes
            .as_ref()
            .and_then(|writes| writes.mirror.clone())
        else {
            return Err(
                "no mirror is configured for the vehicle (`mirror` under `writes` in its \
                 entry): the record of the dry run has to be copied to a second place \
                 before anything is written"
                    .into(),
            );
        };
        // Both as the system names them, so that a link to the store is the store.
        let mirror = real(&self.base.join(&mirror)).map_err(|why| format!("the mirror: {why}"))?;
        if mirror.starts_with(&self.root) || self.root.starts_with(&mirror) {
            return Err(
                "the mirror is inside the record store, or the store inside the mirror: a \
                 copy there shares the fate of the original"
                    .into(),
            );
        }
        let (directory, _) = self.dry_run(vin, digest)?;
        let vehicle = directory.parent().and_then(Path::file_name);
        let (Some(vehicle), Some(name)) = (vehicle, directory.file_name()) else {
            return Err("the record of the dry run has no place in the store".into());
        };
        let in_mirror = mirror.join(vehicle);
        if std::fs::symlink_metadata(&in_mirror)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!(
                "the mirror copy: {}: a link, and a copy is not written or read through one",
                in_mirror.display()
            ));
        }
        let failed = |what: &str, why: String| format!("the mirror copy: {what}: {why}");
        // The vehicle's directory and the record's, each name on disk before what is
        // put in it.
        let (Some(vehicle), Some(name)) = (vehicle.to_str(), name.to_str()) else {
            return Err("the record of the dry run has a name that is not text".into());
        };
        let copy = new_directory(&mirror, vehicle)
            .and_then(|in_mirror| new_directory(&in_mirror, name))
            .map_err(|error| failed("could not be made", error.to_string()))?;
        for file in [LOG, BEFORE, BEFORE_FACTS, REPORT] {
            let original = read(&directory.join(file))?;
            let target = copy.join(file);
            if std::fs::symlink_metadata(&target).is_err() {
                write_new(&copy, file, &original)
                    .map_err(|error| failed("could not be written", error.to_string()))?;
            }
            // Read back from the mirror, whether it was written now or was there.
            let copied = read(&target).map_err(|why| failed("could not be read back", why))?;
            if copied != original {
                return Err(failed(
                    "does not compare",
                    format!("{file} in the mirror is not {file} in the store"),
                ));
            }
        }
        Ok(())
    }

    fn intent(&mut self, vin: &str, digest: &Digest, intent: &Record) -> io::Result<()> {
        // The mark is a new file: a digest that was marked before cannot be marked
        // again, whichever process tries. The file and its name are on disk before
        // the intent is.
        let marked = self.vehicle_directory_made(vin).and_then(|vehicle| {
            let when = format!("{}\n", timestamp(SystemTime::now()));
            write_new(&vehicle.join(USED), &digest.to_string(), when.as_bytes())?;
            sync_directory(&vehicle)
        });
        self.failed("the mark of the used digest", marked)?;
        self.append(intent)
    }
}
