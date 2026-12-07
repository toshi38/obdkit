//! The record store of the write gate, on disk (`docs/write-gate.md`, G5.2 and
//! section 7).
//!
//! One configured location, by default `local/writes`, with a directory per vehicle,
//! named by a digest of its identification number, and under it one directory per
//! attempt:
//! `<UTC time>-<operation>-<kind>`, where the kind is `dry-run`, `execute` or
//! `resolve`. An attempt that ends before the vehicle is known is kept under
//! `unidentified`.
//!
//! - `log.jsonl`: one record per line, each made durable before the step it
//!   describes goes on. Each line carries the SHA-256 of the line before it, so a
//!   shortened or changed log shows.
//! - A dry run also has `before.bin` (the saved value), `before.json` (what it is
//!   and its SHA-256) and `report.txt`. The log line that reports the save holds
//!   that SHA-256, so the chain covers the saved value.
//! - `used/<digest>` in the vehicle's directory marks a digest that an execute was
//!   started with.
//! - `resolved.json` in the directory of an execute says that `resolve` read the
//!   value back for it.
//!
//! Everything here holds identifiers in full and bytes read from a vehicle. It is
//! written only where git does not track it, by the rule the session log uses, and
//! nothing here is ever deleted or changed by the tool.

use crate::digest::sha256_hex;
use crate::session::{ignored_by_git, open, timestamp, Opening};
use crate::vehicles::{Vehicles, Writes};
use obdkit_stn::write::{Digest, Field, Previewed, Record, Records, Report};
use obdkit_stn::CanId;
use serde_json::{json, Map, Value as Json};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The record store when `--write-store` is not given.
pub const DEFAULT_STORE: &str = "local/writes";
const LOG: &str = "log.jsonl";
const BEFORE: &str = "before.bin";
const BEFORE_FACTS: &str = "before.json";
const REPORT: &str = "report.txt";
const RESOLVED: &str = "resolved.json";
const USED: &str = "used";
const UNIDENTIFIED: &str = "unidentified";
/// The largest file of a record that is read back, in bytes.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The name of a vehicle's directory in the store: `vehicle-` and the first sixteen
/// hex digits of the SHA-256 of its identification number. The number itself is in
/// the records and not in any path, so that a path can be printed, logged and typed.
pub fn vehicle_directory_name(vin: &str) -> String {
    format!("vehicle-{}", &sha256_hex(vin.as_bytes())[..16])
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
    vehicles: Vehicles,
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
    /// The text of the report of a dry run, set before the gate saves it.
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

/// Writes `bytes` to the new file `name` in `directory` and returns after they are on
/// disk. Refused if the file exists, and where git would track it.
fn write_new(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = open(directory, name, Opening::New).map_err(io_error)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let refused = |why: String| format!("{}: {why}", path.display());
    let metadata = std::fs::metadata(path).map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(refused("not a regular file of a size a record has".into()));
    }
    std::fs::read(path).map_err(|error| refused(error.to_string()))
}

/// The lines of a log, after the chain of hashes has been checked from the first line
/// to the last: each line is a JSON object numbered in order, and holds the SHA-256
/// of the line before it.
pub(crate) fn read_log(path: &Path) -> Result<Vec<Map<String, Json>>, String> {
    let text =
        String::from_utf8(read(path)?).map_err(|_| format!("{}: not text", path.display()))?;
    let broken = |number: usize, why: &str| {
        format!(
            "{}: line {number} {why}: the record was shortened or changed",
            path.display()
        )
    };
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(broken(text.lines().count(), "does not end"));
    }
    let mut lines = Vec::new();
    let mut previous = String::new();
    for (index, line) in text.lines().enumerate() {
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

/// The directories of a vehicle's attempts of one kind, oldest first.
fn attempts(vehicle: &Path, attempt: Attempt) -> Result<Vec<PathBuf>, String> {
    let entries = match std::fs::read_dir(vehicle) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", vehicle.display())),
    };
    let ending = format!("-{}", attempt.name());
    let mut found = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("{}: {error}", vehicle.display()))?
            .path();
        // A second record of the same moment has a number behind its name.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit());
        if path.is_dir() && name.ends_with(&ending) {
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
    pub digest: Digest,
    /// Whether the record has an outcome that says what the unit holds, or has been
    /// resolved since.
    pub resolved: bool,
}

/// Reads the record of an execute in `directory`: its chain of hashes, the vehicle
/// and the unit it identified, and the intent it recorded.
pub fn started(directory: &Path) -> Result<Started, String> {
    let lines = read_log(&directory.join(LOG))?;
    let no = |what: &str| format!("{}: the record has no {what}", directory.display());
    let identity = lines
        .iter()
        .find(|line| kind(line) == "identity")
        .ok_or_else(|| no("identified vehicle"))?;
    let intent = lines
        .iter()
        .find(|line| kind(line) == "intent")
        .ok_or_else(|| no("intent: nothing was started that could be without an outcome"))?;
    let field = |line: &Map<String, Json>, name: &str| {
        text(line, name).map(str::to_owned).ok_or_else(|| no(name))
    };
    let plan = lines.iter().find(|line| kind(line) == "plan");
    let outcome = lines
        .iter()
        .any(|line| kind(line) == "outcome" && line.get("resolved") == Some(&json!(true)));
    Ok(Started {
        vin: field(identity, "vin")?,
        operation: plan
            .and_then(|plan| text(plan, "operation"))
            .ok_or_else(|| no("plan"))?
            .to_owned(),
        request_id: field(identity, "request_id")?,
        response_id: field(identity, "response_id")?,
        digest: text(intent, "digest")
            .and_then(Digest::parse)
            .ok_or_else(|| no("digest"))?,
        resolved: outcome || directory.join(RESOLVED).exists(),
    })
}

/// Says in the record of an execute that `resolve` read the value back for it, with
/// what it found and where its own record is. The record itself is not changed.
pub fn mark_resolved(directory: &Path, found: &str, by: &Path) -> Result<(), String> {
    let facts = json!({
        "found": found,
        "resolved_by": by.display().to_string(),
        "time": timestamp(SystemTime::now()),
    });
    write_new(directory, RESOLVED, format!("{facts}\n").as_bytes())
        .map_err(|error| format!("{}: {error}", directory.join(RESOLVED).display()))
}

impl Store {
    /// The store at `root` for one attempt. Refused where git would track what is
    /// written there.
    pub fn new(
        root: &Path,
        vehicles: Vehicles,
        attempt: Attempt,
        operation: &str,
        report_text: fn(&Report) -> String,
    ) -> Result<Store, String> {
        let root =
            std::path::absolute(root).map_err(|error| format!("{}: {error}", root.display()))?;
        ignored_by_git(&root.join("obdkit-file"))?;
        Ok(Store {
            root,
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
            report_text,
        })
    }

    /// The directory of this attempt, once it has one.
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    fn vehicle_directory(&self, vin: &str) -> PathBuf {
        self.root.join(vehicle_directory_name(vin))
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
        log.write_all(format!("{line}\n").as_bytes())?;
        log.sync_all()?;
        self.previous = sha256_hex(line.as_bytes());
        self.lines += 1;
        Ok(())
    }

    /// Adds what was shown to the person to the record, as far as that works.
    pub fn shown(&mut self, shown: &str) {
        let _ = self.append(&Record {
            kind: "shown",
            fields: vec![("text", Field::Text(shown.to_owned()))],
        });
    }

    /// Ends the attempt. One that never knew its vehicle is kept under
    /// `unidentified`, so that it leaves a record all the same.
    pub fn finish(&mut self) -> Result<(), String> {
        if self.log.is_none() && !self.waiting.is_empty() {
            let parent = self.root.join(UNIDENTIFIED);
            self.begin(&parent).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// The directory of the dry run of `vin` that saved under `digest`, the lines of
    /// its log, and the line that reports the save: the newest whose chain of hashes
    /// holds.
    fn dry_run(
        &self,
        vin: &str,
        digest: &Digest,
    ) -> Result<(PathBuf, Vec<Map<String, Json>>), String> {
        let wanted = digest.to_string();
        let mut problem = None;
        for directory in attempts(&self.vehicle_directory(vin), Attempt::DryRun)?
            .into_iter()
            .rev()
        {
            match read_log(&directory.join(LOG)) {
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
}

impl Records for Store {
    fn vehicle(&mut self, vin: &str) -> io::Result<()> {
        if self.log.is_some() {
            return Ok(());
        }
        let parent = self.vehicle_directory(vin);
        self.begin(&parent)
    }

    fn approve(
        &mut self,
        vin: &str,
        request_id: CanId,
        serial_number: Option<&[u8]>,
    ) -> Result<(), String> {
        let writes = self.vehicles.writes(vin)?;
        let named = std::path::absolute(&writes.store)
            .map_err(|error| format!("the store of the vehicle's entry: {error}"))?;
        if named != self.root {
            return Err(
                "the record store this tool is configured with is not the one the vehicle's \
                 entry names (`store` under `writes`). The records of a vehicle are kept in \
                 one place"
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
        for directory in attempts(&self.vehicle_directory(vin), Attempt::Execute)? {
            if Some(directory.as_path()) == self.directory() {
                continue;
            }
            let lines = read_log(&directory.join(LOG))?;
            let has = |wanted: &str| lines.iter().any(|line| kind(line) == wanted);
            let outcome = lines
                .iter()
                .any(|line| kind(line) == "outcome" && line.get("resolved") == Some(&json!(true)));
            if has("intent") && !outcome && !directory.join(RESOLVED).exists() {
                return Ok(Some(directory.display().to_string()));
            }
        }
        Ok(None)
    }

    fn append(&mut self, record: &Record) -> io::Result<()> {
        if self.log.is_none() {
            self.waiting.push(record.clone());
            return Ok(());
        }
        self.write(record)
    }

    fn save(&mut self, report: &Report) -> io::Result<()> {
        let Some(directory) = self.directory.clone() else {
            return Err(io_error("the record has no directory yet".into()));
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
        write_new(&directory, BEFORE, &report.saved)?;
        write_new(&directory, BEFORE_FACTS, format!("{facts}\n").as_bytes())?;
        write_new(&directory, REPORT, (self.report_text)(report).as_bytes())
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
            .and_then(|line| line.get("parts"))
            .and_then(Json::as_array)
            .ok_or_else(|| changed("the log has no plan for the digest"))?;
        let mut parts = Vec::new();
        for part in plan {
            let pair = part.as_array().map(Vec::as_slice);
            let Some([Json::String(name), Json::String(digest)]) = pair else {
                return Err(changed("a part of the plan is not a name and a digest"));
            };
            let digest =
                Digest::parse(digest).ok_or_else(|| changed("a part of the plan has no digest"))?;
            parts.push((name.clone(), digest));
        }
        Ok(Previewed { saved, parts })
    }

    fn used(&mut self, vin: &str, digest: &Digest) -> Result<bool, String> {
        Ok(self
            .vehicle_directory(vin)
            .join(USED)
            .join(digest.to_string())
            .exists())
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
        let mirror =
            std::path::absolute(&mirror).map_err(|error| format!("the mirror: {error}"))?;
        if mirror.starts_with(&self.root) || self.root.starts_with(&mirror) {
            return Err(
                "the mirror is inside the record store, or the store inside the mirror: a \
                 copy there shares the fate of the original"
                    .into(),
            );
        }
        let (directory, _) = self.dry_run(vin, digest)?;
        let name = directory.file_name().unwrap_or_default();
        let copy = mirror.join(vehicle_directory_name(vin)).join(name);
        let failed = |what: &str, why: String| format!("the mirror copy: {what}: {why}");
        for file in [LOG, BEFORE, BEFORE_FACTS, REPORT] {
            let original = read(&directory.join(file))?;
            let target = copy.join(file);
            if !target.exists() {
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
        // again, whichever process tries.
        let marks = self.vehicle_directory(vin).join(USED);
        let when = format!("{}\n", timestamp(SystemTime::now()));
        write_new(&marks, &digest.to_string(), when.as_bytes())?;
        if let Ok(directory) = std::fs::File::open(&marks) {
            // So that the name of the mark is on disk as well.
            let _ = directory.sync_all();
        }
        self.append(intent)
    }
}
