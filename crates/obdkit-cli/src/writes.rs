//! The write commands: a dry run and an execute of a listed operation, and `resolve`.
//!
//! The gate itself is the driver's (`obdkit_stn::write`): this module gives it what it
//! cannot know (the record store, the person, the computer), prints what it found and
//! turns its outcome into an exit status. Nothing here builds a request.
//!
//! What is printed and logged: the vehicle identification number by its last six
//! characters, never a serial number, and the bytes of requests in full, since showing
//! them is what a preview is for. Bytes read from a vehicle are shown decoded. They
//! are in the record under `local/` in full.

use crate::args::Command;
use crate::commands::Bus;
use crate::device::{protocol_name, Device, GateEnd, GateJob};
use crate::failure::{Failure, Kind};
use crate::report::{escaped, Body, Report as Printed};
use crate::session::{Env, Session};
use crate::store::{self, Attempt, Started, Store, DEFAULT_STORE};
use crate::vehicles::{Vehicles, DEFAULT_VEHICLES_FILE};
use obdkit_diag::NegativeResponseCode;
use obdkit_stn::write::{
    Confirmation, Digest, DryRun, Host, Operation, Operator, OtherUnit, Outcome, Power, ReadBack,
    Refusal, Report, Resolution, StoredCode, Surroundings, Tool, UnitTarget,
};
use obdkit_stn::{CanId, CanTarget, Protocol};
use serde_json::{json, Map, Value as Json};
use std::fmt::Write as _;
#[cfg(not(test))]
use std::io::IsTerminal;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Why a confirmation is not taken when nobody is at a terminal.
pub const NOT_A_TERMINAL: &str = "standard input is not a terminal. The confirmation of a \
    write is typed by a person at a terminal, and there is no other way to give it: no \
    option, no environment variable, no file. Run the command yourself in a terminal";

/// What a write command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Every check that needs no state change, and the record of it.
    DryRun,
    /// The write, with the digest a dry run showed.
    Execute(Digest),
    /// Reading the value back for an execute whose outcome was not recorded.
    Resolve { record: PathBuf, started: Started },
}

/// A write command that is ready to run: everything that can be worked out before
/// the adapter is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePlan {
    operation: &'static Operation,
    unit: UnitTarget,
    request: CanId,
    response: CanId,
    mode: Mode,
    store: PathBuf,
    vehicles: Vehicles,
}

fn names() -> String {
    obdkit_stn::write::operations()
        .iter()
        .map(|operation| operation.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn unit_of(request: CanId, response: CanId, protocol: Protocol) -> Result<UnitTarget, Failure> {
    let target = CanTarget::physical(request, response).map_err(|error| {
        Failure::usage(format!(
            "--request {request} with --response {response}: {error}"
        ))
    })?;
    if target.id_bits() != protocol.id_bits() {
        return Err(Failure::usage(format!(
            "--request {request} is a {} identifier and the protocol has {} identifiers",
            target.id_bits(),
            protocol.id_bits()
        )));
    }
    UnitTarget::iso15765(target).map_err(|error| Failure::usage(error.to_string()))
}

fn identifier(digits: &str) -> Option<CanId> {
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        3 => CanId::new(value),
        8 => CanId::extended(value),
        _ => None,
    }
}

impl WritePlan {
    /// Works out the plan for a `write` or a `resolve` command. The vehicles file is
    /// read here, and for `resolve` the record. No adapter is opened and nothing is
    /// sent.
    pub fn prepare(command: &Command, protocol: Protocol) -> Result<WritePlan, Failure> {
        let files = |vehicles: &Option<String>, store: &Option<String>| {
            let file = vehicles.as_deref().unwrap_or(DEFAULT_VEHICLES_FILE);
            let vehicles = Vehicles::load(file).map_err(Failure::input)?;
            let store = PathBuf::from(store.as_deref().unwrap_or(DEFAULT_STORE));
            Ok::<_, Failure>((vehicles, store))
        };
        match command {
            Command::Write {
                operation,
                request,
                response,
                execute,
                vehicles,
                store,
            } => {
                let Some(operation) = obdkit_stn::write::operation(operation) else {
                    return Err(Failure::usage(format!(
                        "`{operation}` is not an operation. The operations: {}",
                        names()
                    )));
                };
                let unit = unit_of(*request, *response, protocol)?;
                let (vehicles, store) = files(vehicles, store)?;
                Ok(WritePlan {
                    operation,
                    unit,
                    request: *request,
                    response: *response,
                    mode: match execute {
                        Some(digest) => Mode::Execute(*digest),
                        None => Mode::DryRun,
                    },
                    store,
                    vehicles,
                })
            }
            Command::Resolve {
                record,
                vehicles,
                store,
            } => {
                let (vehicles, store) = files(vehicles, store)?;
                let record = std::path::absolute(Path::new(record))
                    .map_err(|error| Failure::input(format!("{record}: {error}")))?;
                let started = store::started(&record).map_err(Failure::input)?;
                // The record has to be one of this store: its vehicle's directory is
                // where the dry run it belongs to is looked up.
                let root = std::path::absolute(&store)
                    .map_err(|error| Failure::input(format!("{}: {error}", store.display())))?;
                if record.parent()
                    != Some(
                        root.join(store::vehicle_directory_name(&started.vin))
                            .as_path(),
                    )
                {
                    return Err(Failure::input(format!(
                        "{} is not a record of the store {}",
                        record.display(),
                        root.display()
                    )));
                }
                if started.resolved {
                    return Err(Failure::input(format!(
                        "{}: the record has an outcome, or was resolved before. There is \
                         nothing to resolve",
                        record.display()
                    )));
                }
                let Some(operation) = obdkit_stn::write::operation(&started.operation) else {
                    return Err(Failure::input(format!(
                        "{}: the record is of an operation this tool does not have",
                        record.display()
                    )));
                };
                let ids = (
                    identifier(&started.request_id),
                    identifier(&started.response_id),
                );
                let (Some(request), Some(response)) = ids else {
                    return Err(Failure::input(format!(
                        "{}: the record does not name a control unit",
                        record.display()
                    )));
                };
                Ok(WritePlan {
                    operation,
                    unit: unit_of(request, response, protocol)?,
                    request,
                    response,
                    mode: Mode::Resolve { record, started },
                    store,
                    vehicles,
                })
            }
            _ => Err(Failure::usage("not a write command")),
        }
    }

    /// What the command will do, in words, one line each, for standard error.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        let unit = format!(
            "the control unit at {}, which answers from {}",
            self.request, self.response
        );
        let mut lines = vec![format!(
            "protocol {}",
            crate::device::describe_protocol(protocol)
        )];
        lines.push(match &self.mode {
            Mode::DryRun => format!(
                "dry run of {} on {unit}: it listens, reads and checks, and sends nothing \
                 that changes the vehicle",
                self.operation.name()
            ),
            Mode::Execute(_) => format!(
                "EXECUTE of {} on {unit}: after every check and a typed confirmation, one \
                 request that changes the control unit is sent, once",
                self.operation.name()
            ),
            Mode::Resolve { .. } => format!(
                "resolve on {unit}: it listens and reads what the unit holds, and sends \
                 nothing that changes the vehicle"
            ),
        });
        lines
    }

    /// What is written to standard error at once when the process is told to stop
    /// while the command runs.
    pub fn interrupt_note(&self) -> String {
        "told to stop. The sequence runs to its end, so that a write that was started \
         has its outcome read back and recorded. Do not pull the plug of the computer \
         or of the adapter: wait for the command to end"
            .into()
    }
}

/// The tool, as a plan digest covers it.
fn tool() -> Tool {
    Tool {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: env!("OBDKIT_COMMIT").to_owned(),
    }
}

/// Reads the confirmation: one line from `input`, without its ending, and only when
/// `terminal` says that a person is at a terminal.
fn typed_at(
    terminal: bool,
    input: &mut dyn BufRead,
    notes: &mut dyn Write,
    confirmation: &Confirmation,
) -> Result<String, String> {
    if !terminal {
        return Err(NOT_A_TERMINAL.into());
    }
    let undone = if confirmation.irreversible {
        " It cannot be undone."
    } else {
        ""
    };
    let asked = writeln!(
        notes,
        "obdkit: about to send {} to the vehicle whose identification number ends in \
         {}.{undone}\nobdkit: to go ahead, type the operation name, a space and those six \
         characters, then Enter. Anything else stops here:",
        confirmation.operation, confirmation.vin_tail
    )
    .and_then(|()| notes.flush());
    if asked.is_err() {
        return Err("the question could not be written to standard error".into());
    }
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) => Err("standard input ended before anything was typed".into()),
        Ok(_) => Ok(line.trim_end_matches(['\r', '\n']).to_owned()),
        Err(error) => Err(format!("standard input could not be read: {error}")),
    }
}

/// The person, at the terminal the tool was started in.
struct Terminal<'a> {
    notes: &'a mut dyn Write,
    session: &'a Session,
    /// In the tests of this crate, what a person types. The tool as it is built for
    /// use has no such field: there the terminal is the only way in.
    #[cfg(test)]
    scripted: Option<Result<String, String>>,
}

impl Operator for Terminal<'_> {
    fn typed(&mut self, confirmation: &Confirmation) -> Result<String, String> {
        self.session.step("write-gate", |_| {
            json!({
                "stage": "confirmation",
                "text": format!(
                    "waiting for a person to type the confirmation at the terminal: {} on \
                     the vehicle whose identification number ends in {}",
                    confirmation.operation, confirmation.vin_tail
                ),
            })
        });
        #[cfg(test)]
        let typed = match self.scripted.take() {
            Some(Ok(line)) => {
                let line = format!("{line}\n");
                typed_at(true, &mut line.as_bytes(), self.notes, confirmation)
            }
            Some(Err(why)) => Err(why),
            None => typed_at(false, &mut std::io::empty(), self.notes, confirmation),
        };
        #[cfg(not(test))]
        let typed = {
            let stdin = std::io::stdin();
            let terminal = stdin.is_terminal() && std::io::stderr().is_terminal();
            typed_at(terminal, &mut stdin.lock(), self.notes, confirmation)
        };
        typed
    }
}

/// The computer the tool runs on.
struct Machine {
    /// The process that keeps the computer awake, while it is asked to.
    awake: Option<std::process::Child>,
    /// In the tests of this crate, the power state. The tool as it is built for use
    /// asks the system.
    #[cfg(test)]
    scripted: Option<Result<Power, String>>,
}

/// Reads the output of `pmset -g batt` on macOS: the first line names the source, and
/// a battery line holds the charge.
pub(crate) fn power_from_pmset(output: &str) -> Result<Power, String> {
    let first = output.lines().next().unwrap_or("");
    if first.contains("'AC Power'") {
        return Ok(Power::Mains);
    }
    if !first.contains("'Battery Power'") {
        return Err("pmset does not name a power source".into());
    }
    output
        .split_whitespace()
        .filter_map(|word| word.trim_end_matches(';').strip_suffix('%'))
        .find_map(|percent| percent.parse::<u8>().ok())
        .filter(|percent| *percent <= 100)
        .map(|percent| Power::Battery { percent })
        .ok_or_else(|| "pmset does not give the charge of the battery".to_owned())
}

/// Reads the power supplies under `directory`, which is `/sys/class/power_supply` on
/// Linux: a mains supply that is online is mains power, and otherwise the battery
/// with the least charge counts.
pub(crate) fn power_from_sysfs(directory: &Path) -> Result<Power, String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut lowest: Option<u8> = None;
    for entry in entries.flatten() {
        let value = |name: &str| {
            std::fs::read_to_string(entry.path().join(name))
                .ok()
                .map(|text| text.trim().to_owned())
        };
        match value("type").as_deref() {
            Some("Mains" | "USB") if value("online").as_deref() == Some("1") => {
                return Ok(Power::Mains)
            }
            Some("Battery") => {
                if let Some(percent) = value("capacity").and_then(|text| text.parse::<u8>().ok()) {
                    lowest = Some(lowest.map_or(percent, |known| known.min(percent)));
                }
            }
            _ => {}
        }
    }
    lowest
        .filter(|percent| *percent <= 100)
        .map(|percent| Power::Battery { percent })
        .ok_or_else(|| {
            format!(
                "{} names no mains supply that is online and no battery with a charge",
                directory.display()
            )
        })
}

impl Host for Machine {
    fn power(&mut self) -> Result<Power, String> {
        #[cfg(test)]
        if let Some(scripted) = &self.scripted {
            return scripted.clone();
        }
        if cfg!(target_os = "macos") {
            let output = std::process::Command::new("pmset")
                .args(["-g", "batt"])
                .output()
                .map_err(|error| format!("pmset: {error}"))?;
            power_from_pmset(&String::from_utf8_lossy(&output.stdout))
        } else {
            power_from_sysfs(Path::new("/sys/class/power_supply"))
        }
    }

    fn stay_awake(&mut self) -> Result<(), String> {
        #[cfg(test)]
        if self.scripted.is_some() {
            return Ok(());
        }
        if self.awake.is_some() {
            return Ok(());
        }
        let mut command = if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new("caffeinate");
            command.args(["-i", "-s", "-w", &std::process::id().to_string()]);
            command
        } else {
            let mut command = std::process::Command::new("systemd-inhibit");
            command.args([
                "--what=sleep:idle",
                "--who=obdkit",
                "--why=a write to a vehicle is in progress",
                "sleep",
                "3600",
            ]);
            command
        };
        let child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| format!("{:?}: {error}", command.get_program()))?;
        self.awake = Some(child);
        Ok(())
    }

    fn may_sleep(&mut self) {
        if let Some(mut child) = self.awake.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.may_sleep();
    }
}

/// What a write command found, for the report.
pub enum WriteReport {
    /// A dry run that got as far as a plan.
    DryRun {
        report: Box<Report>,
        /// Why the plan cannot be executed, if it cannot.
        not_executable: Option<String>,
        /// The command a person types to execute it.
        command: String,
        record: Option<PathBuf>,
    },
    /// Anything else: what happened, in the words the person is told.
    Ended {
        /// `refused`, `rejected`, `verified`, `mismatch`, `unknown`, `resolved`.
        outcome: &'static str,
        operation: &'static str,
        lines: Vec<String>,
        record: Option<PathBuf>,
    },
}

/// The eight status bits of a trouble code, lowest bit first.
const STATUS_BITS: [&str; 8] = [
    "test failed",
    "test failed this operation cycle",
    "pending",
    "confirmed",
    "test not completed since last clear",
    "test failed since last clear",
    "test not completed this operation cycle",
    "warning indicator requested",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn spaced(bytes: &[u8]) -> String {
    let bytes: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    bytes.join(" ")
}

fn code_line(code: &StoredCode) -> String {
    let bits: Vec<&str> = STATUS_BITS
        .iter()
        .enumerate()
        .filter(|(bit, _)| code.status & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect();
    format!(
        "{} status {:02X}: {}",
        hex(&code.code),
        code.status,
        if bits.is_empty() {
            "no bit set".to_owned()
        } else {
            bits.join(", ")
        }
    )
}

/// A number a control unit reports of itself: its bytes, and as text where it is
/// text.
fn number(bytes: &[u8]) -> String {
    let printable = bytes.iter().all(|byte| (0x20..0x7F).contains(byte));
    if printable && !bytes.is_empty() {
        format!("{} \"{}\"", hex(bytes), String::from_utf8_lossy(bytes))
    } else {
        hex(bytes)
    }
}

/// The codes in an answer to the read of the code list that have a stored status bit,
/// one line each.
fn stored_lines(answer: &[u8]) -> Vec<String> {
    answer
        .get(3..)
        .unwrap_or(&[])
        .chunks_exact(4)
        .map(|record| StoredCode {
            code: [record[0], record[1], record[2]],
            status: record[3],
        })
        .filter(|code| code.status & 0xAF != 0)
        .map(|code| format!("  {}", code_line(&code)))
        .collect()
}

/// The report of a dry run as text. The vehicle identification number is shown by its
/// last six characters and the serial number not at all.
pub fn plan_text(report: &Report) -> String {
    let mut out = String::new();
    let tail = &report.vin[report.vin.len().saturating_sub(6)..];
    let optional = |bytes: &Option<Vec<u8>>| match bytes {
        Some(bytes) => number(bytes),
        None => "not reported".to_owned(),
    };
    let _ = writeln!(
        out,
        "Dry run of {} (definition version {}, stage {})",
        report.operation, report.version, report.stage
    );
    let _ = writeln!(out, "  {}", report.summary);
    let _ = writeln!(out, "Vehicle");
    let _ = writeln!(
        out,
        "  identification number ends in {tail} (read from: {})",
        report.vin_sources.join("; ")
    );
    let _ = writeln!(out, "Control unit");
    let _ = writeln!(
        out,
        "  requests on {}, answers from {}",
        report.request_id, report.response_id
    );
    let _ = writeln!(out, "  part number: {}", number(&report.part_number));
    let _ = writeln!(
        out,
        "  software number: {}",
        optional(&report.software_number)
    );
    let _ = writeln!(
        out,
        "  software version: {}",
        optional(&report.software_version)
    );
    let _ = writeln!(
        out,
        "  hardware number: {}",
        optional(&report.hardware_number)
    );
    let _ = writeln!(
        out,
        "  serial number: {}",
        match &report.serial_number {
            Some(_) => "reported, held against the vehicle's entry, not shown",
            None => "not reported",
        }
    );
    let _ = writeln!(
        out,
        "  unit type: {}",
        match report.unit_evidence {
            Some(evidence) => format!("on the operation's list (evidence: {evidence})"),
            None => "NOT on the operation's list".to_owned(),
        }
    );
    let _ = writeln!(out, "Would send, in this order");
    for request in &report.requests {
        let _ = writeln!(out, "  to {}: {}", request.to, spaced(&request.bytes));
    }
    let _ = writeln!(out, "Read now, and saved");
    let _ = writeln!(
        out,
        "  {} trouble codes listed, {} with a stored status bit",
        report.codes.len(),
        report.stored
    );
    for code in &report.codes {
        let _ = writeln!(out, "    {}", code_line(code));
    }
    let _ = writeln!(
        out,
        "  {} answers to the reads of their snapshot and extended data records",
        report.saved_records
    );
    let _ = writeln!(
        out,
        "  saved value: {} bytes, SHA-256 {}",
        report.saved.len(),
        report.saved_sha256
    );
    let _ = writeln!(out, "Expected after\n  {}", report.expected_after);
    let volts: Vec<String> = report
        .adapter_voltages
        .iter()
        .map(|volts| format!("{volts:.1}"))
        .collect();
    let _ = writeln!(out, "Supply\n  adapter: {} V", volts.join(", "));
    if report.unit_voltages.is_empty() {
        let _ = writeln!(out, "  control units: none reports its voltage");
    }
    for (id, volts) in &report.unit_voltages {
        let _ = writeln!(out, "  control unit {id:03X}: {volts:.1} V");
    }
    for (id, speed) in &report.speeds {
        let _ = writeln!(out, "  speed from {id:03X}: {speed} km/h");
    }
    let _ = writeln!(
        out,
        "  this computer: {}",
        match report.host_power {
            Power::Mains => "on mains power".to_owned(),
            Power::Battery { percent } => format!("on its battery, at {percent} %"),
        }
    );
    let _ = writeln!(out, "What it costs");
    for cost in &report.costs {
        let _ = writeln!(out, "  - {cost}");
    }
    let _ = writeln!(out, "Notes");
    for note in &report.notes {
        let _ = writeln!(out, "  - {note}");
    }
    let _ = writeln!(out, "Where the bytes and the rules come from");
    for source in &report.sources {
        let _ = writeln!(out, "  - {}: {}", source.source, source.what);
    }
    let _ = writeln!(
        out,
        "Tool\n  version {}, commit {}",
        report.tool.version, report.tool.commit
    );
    let _ = writeln!(out, "Plan digest\n  {}", report.digest);
    out
}

impl WriteReport {
    /// Whether the command did what it was asked to: a completed dry run, a verified
    /// write, a resolved record.
    fn text_of(&self) -> String {
        let mut out = String::new();
        match self {
            WriteReport::DryRun {
                report,
                not_executable,
                command,
                record,
            } => {
                out.push_str(&plan_text(report));
                if let Some(record) = record {
                    let _ = writeln!(out, "Record\n  {}", escaped(&record.display().to_string()));
                }
                match not_executable {
                    Some(why) => {
                        let _ = writeln!(out, "This plan cannot be executed\n  {why}");
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "To execute it, a person types this in a terminal, and then the \
                             confirmation it asks for\n  {command}"
                        );
                    }
                }
            }
            WriteReport::Ended {
                outcome,
                operation,
                lines,
                record,
            } => {
                let _ = writeln!(out, "{operation}: {}", outcome.to_uppercase());
                for line in lines {
                    let _ = writeln!(out, "  {line}");
                }
                if let Some(record) = record {
                    let _ = writeln!(out, "Record\n  {}", escaped(&record.display().to_string()));
                }
            }
        }
        out
    }

    pub(crate) fn write_text(&self, out: &mut String) -> std::fmt::Result {
        out.write_str(&self.text_of())
    }

    pub(crate) fn json(&self, object: &mut Map<String, Json>) {
        let path = |record: &Option<PathBuf>| {
            record
                .as_ref()
                .map(|record| escaped(&record.display().to_string()))
        };
        match self {
            WriteReport::DryRun {
                report,
                not_executable,
                command,
                record,
            } => {
                let tail = &report.vin[report.vin.len().saturating_sub(6)..];
                let requests: Vec<Json> = report
                    .requests
                    .iter()
                    .map(|request| json!({"to": request.to.to_string(), "bytes": hex(&request.bytes)}))
                    .collect();
                let codes: Vec<Json> = report
                    .codes
                    .iter()
                    .map(|code| json!({"code": hex(&code.code), "status": format!("{:02X}", code.status)}))
                    .collect();
                object.insert("mode".into(), json!("dry-run"));
                object.insert("operation".into(), json!(report.operation));
                object.insert("version".into(), json!(report.version));
                object.insert("stage".into(), json!(report.stage));
                object.insert("vin_ends_in".into(), json!(tail));
                object.insert("request_id".into(), json!(report.request_id.to_string()));
                object.insert("response_id".into(), json!(report.response_id.to_string()));
                object.insert("part_number".into(), json!(hex(&report.part_number)));
                object.insert(
                    "software_number".into(),
                    json!(report.software_number.as_deref().map(hex)),
                );
                object.insert(
                    "software_version".into(),
                    json!(report.software_version.as_deref().map(hex)),
                );
                object.insert(
                    "unit_type_listed".into(),
                    json!(report.unit_evidence.is_some()),
                );
                object.insert("requests".into(), json!(requests));
                object.insert("codes".into(), json!(codes));
                object.insert("stored".into(), json!(report.stored));
                object.insert(
                    "saved_sha256".into(),
                    json!(report.saved_sha256.to_string()),
                );
                object.insert("adapter_volts".into(), json!(report.adapter_voltages));
                object.insert("digest".into(), json!(report.digest.to_string()));
                object.insert("executable".into(), json!(not_executable.is_none()));
                object.insert("not_executable".into(), json!(not_executable));
                object.insert("execute_command".into(), json!(command));
                object.insert("record".into(), json!(path(record)));
            }
            WriteReport::Ended {
                outcome,
                operation,
                lines,
                record,
            } => {
                object.insert("operation".into(), json!(operation));
                object.insert("outcome".into(), json!(outcome));
                object.insert("text".into(), json!(lines));
                object.insert("record".into(), json!(path(record)));
            }
        }
    }
}

/// A negative response code in words.
fn nrc_words(nrc: u8) -> String {
    format!(
        "{} (negative response code {nrc:02X})",
        NegativeResponseCode::from_byte(nrc).description()
    )
}

/// What a read back showed, in the words of `docs/write-gate.md`, section 8.
fn read_back_lines(read_back: &ReadBack, lines: &mut Vec<String>) {
    match read_back {
        ReadBack::Unchanged => lines.push(
            "The control unit reads back with the trouble codes it had: nothing was \
             changed."
                .into(),
        ),
        ReadBack::AsExpected => lines.push(
            "The control unit reads back with no trouble code that has a stored status \
             bit."
                .into(),
        ),
        ReadBack::Other(answer) => {
            lines.push(
                "The control unit holds a value that is neither the old nor the intended \
                 one. These trouble codes have a stored status bit now:"
                    .into(),
            );
            lines.extend(stored_lines(answer));
        }
        ReadBack::Unreadable(why) => {
            lines.push(format!("The value could not be read back: {why}."));
        }
    }
}

/// The words for an outcome, and the kind of failure it is, if it is one.
fn outcome_lines(outcome: &Outcome, resolve: &str) -> (&'static str, Vec<String>, Option<Kind>) {
    let mut lines = Vec::new();
    let unresolved = |lines: &mut Vec<String>| {
        lines.push(format!(
            "This write now has no recorded outcome, and every other write to the vehicle \
             is refused until it has one. Do not cycle the ignition before reading \
             again. Run, which only reads: {resolve}"
        ));
    };
    match outcome {
        Outcome::Refused(Refusal { why, .. }) => {
            lines.push("Nothing was sent that changes the vehicle.".into());
            lines.push(format!("{why}."));
            ("refused", lines, Some(Kind::WriteRefused))
        }
        Outcome::Verified => {
            lines.push(
                "The control unit confirmed the clear, and reads back with no trouble code \
                 that has a stored status bit."
                    .into(),
            );
            lines.push("No restore exists for this operation.".into());
            ("verified", lines, None)
        }
        Outcome::Rejected { nrc, read_back, .. } => {
            lines.push(format!(
                "The control unit refused the write: {}.",
                nrc_words(*nrc)
            ));
            read_back_lines(read_back, &mut lines);
            if matches!(read_back, ReadBack::Unreadable(_)) {
                unresolved(&mut lines);
            }
            lines.push("Nothing is sent again.".into());
            ("rejected", lines, Some(Kind::WriteRejected))
        }
        Outcome::Mismatch { read_back } => {
            match read_back {
                ReadBack::Unchanged => lines.push(
                    "The control unit confirmed the clear but still holds the trouble \
                     codes it had."
                        .into(),
                ),
                other => {
                    lines.push(
                        "The control unit confirmed the clear. A code that is stored again \
                         at once is a fault that is still present, not a write that failed."
                            .into(),
                    );
                    read_back_lines(other, &mut lines);
                }
            }
            lines.push(
                "Nothing is sent again, and nothing is restored: a clear has no restore.".into(),
            );
            ("mismatch", lines, Some(Kind::WriteMismatch))
        }
        Outcome::Unknown {
            what,
            read_back,
            others,
            ..
        } => {
            lines.push(format!(
                "The request may have been sent, and the outcome is not known from the \
                 answer: {what}."
            ));
            match read_back {
                ReadBack::AsExpected => lines.push(
                    "No confirmation arrived, but the value reads back as written: no \
                     trouble code has a stored status bit."
                        .into(),
                ),
                ReadBack::Unchanged => {
                    lines.push("The write did not take effect. Nothing was changed.".into())
                }
                ReadBack::Other(_) => read_back_lines(read_back, &mut lines),
                ReadBack::Unreadable(_) => {
                    lines.push("The write was sent and could not be verified.".into());
                    read_back_lines(read_back, &mut lines);
                    unresolved(&mut lines);
                }
            }
            if let Some(others) = others {
                lines.push(
                    "The adapter restarted and may have sent the request to every control \
                     unit. What the units that answer on the functional address hold:"
                        .into(),
                );
                match others {
                    Ok(units) if units.is_empty() => lines.push("  none answered".into()),
                    Ok(units) => lines.extend(units.iter().map(other_line)),
                    Err(why) => lines.push(format!("  they could not be asked: {why}")),
                }
                lines.push(
                    "Units that do not answer there are not covered: read each of them.".into(),
                );
            }
            lines.push("Nothing is sent again.".into());
            ("unknown", lines, Some(Kind::WriteUnknown))
        }
    }
}

fn other_line(unit: &OtherUnit) -> String {
    match &unit.stored_codes {
        Ok(count) => format!(
            "  {:03X}: {count} trouble codes with a stored status bit",
            unit.id
        ),
        Err(why) => format!("  {:03X}: {why}", unit.id),
    }
}

/// Runs a write command on `device`, whose protocol is selected.
pub(crate) fn run<D: Device>(
    plan: WritePlan,
    device: &mut D,
    bus: Bus,
    env: &Env,
    session: &Session,
    notes: &mut dyn Write,
) -> Result<Printed<'static>, Failure> {
    #[cfg(not(test))]
    let _ = env;
    let attempt = match plan.mode {
        Mode::DryRun => Attempt::DryRun,
        Mode::Execute(_) => Attempt::Execute,
        Mode::Resolve { .. } => Attempt::Resolve,
    };
    let operation = plan.operation;
    let mut store = Store::new(
        &plan.store,
        plan.vehicles.clone(),
        attempt,
        operation.name(),
        plan_text,
    )
    .map_err(Failure::input)?;
    let tool = tool();
    let mut operator = Terminal {
        notes,
        session,
        #[cfg(test)]
        scripted: env.typed.clone(),
    };
    let mut host = Machine {
        awake: None,
        #[cfg(test)]
        scripted: env.power.clone(),
    };
    let protocol = protocol_name(bus.protocol);
    let unit_words = format!(
        "--protocol {protocol} --request {} --response {}",
        plan.request, plan.response
    );
    let saved;
    let job = match &plan.mode {
        Mode::DryRun => GateJob::DryRun {
            unit: plan.unit,
            operation,
        },
        Mode::Execute(digest) => GateJob::Execute {
            unit: plan.unit,
            operation,
            previewed: *digest,
        },
        Mode::Resolve { started, .. } => {
            use obdkit_stn::write::Records;
            saved = store
                .previewed(&started.vin, &started.digest)
                .map_err(Failure::input)?
                .saved;
            GateJob::Resolve {
                unit: plan.unit,
                vin: &started.vin,
                saved: &saved,
            }
        }
    };
    session.step("write-gate", |_| {
        json!({
            "stage": "started",
            "text": format!("{} of {} on the control unit at {}", attempt_words(attempt),
                operation.name(), plan.request),
        })
    });
    let end = device.gate(
        job,
        &mut Surroundings {
            tool: &tool,
            records: &mut store,
            operator: &mut operator,
            host: &mut host,
        },
    );
    drop(host);
    let finished = store.finish();
    let record = store.directory().map(Path::to_path_buf);
    let resolve_command = format!(
        "obdkit resolve {} --protocol {protocol}",
        record
            .as_ref()
            .map_or("RECORD".to_owned(), |record| record.display().to_string())
    );
    let (report, failure) = match end {
        GateEnd::DryRun(DryRun::Planned { report, executable }) => {
            let not_executable = executable.err().map(|refusal| refusal.why);
            let failure = not_executable.as_ref().map(|why| {
                Failure::new(
                    Kind::WriteRefused,
                    format!(
                        "the dry run is complete and its record is kept, and its plan \
                         cannot be executed: {why}"
                    ),
                )
            });
            let command = format!(
                "obdkit write {} {unit_words} --execute --plan {}",
                operation.name(),
                report.digest
            );
            (
                WriteReport::DryRun {
                    report,
                    not_executable,
                    command,
                    record,
                },
                failure,
            )
        }
        GateEnd::DryRun(DryRun::Refused(refusal)) => ended(
            &Outcome::Refused(refusal),
            operation.name(),
            record,
            &resolve_command,
        ),
        GateEnd::Outcome(outcome) => ended(&outcome, operation.name(), record, &resolve_command),
        GateEnd::Resolved(Err(refusal)) => ended(
            &Outcome::Refused(refusal),
            operation.name(),
            record,
            &resolve_command,
        ),
        GateEnd::Resolved(Ok(Resolution { found })) => {
            let mut lines = Vec::new();
            read_back_lines(&found, &mut lines);
            let (word, failure) = match &found {
                ReadBack::Unreadable(_) => (
                    "unreadable",
                    Some(Failure::new(
                        Kind::WriteUnknown,
                        "the value could not be read back, so the write is still without an \
                         outcome",
                    )),
                ),
                ReadBack::Unchanged => ("unchanged", None),
                ReadBack::AsExpected => ("as expected", None),
                ReadBack::Other(_) => ("other", None),
            };
            let mut failure = failure;
            if let (Mode::Resolve { record: of, .. }, None, Some(by)) =
                (&plan.mode, &failure, &record)
            {
                match store::mark_resolved(of, word, by) {
                    Ok(()) => lines.push(
                        "This is recorded as the outcome of that write. Nothing was sent \
                         that changes the vehicle, and the write was not repeated."
                            .into(),
                    ),
                    Err(why) => failure = Some(Failure::input(why)),
                }
            }
            (
                WriteReport::Ended {
                    outcome: "resolved",
                    operation: operation.name(),
                    lines,
                    record,
                },
                failure,
            )
        }
    };
    let text = report.text_of();
    store.shown(&text);
    session.step("write-gate", |_| {
        json!({
            "stage": "ended",
            "text": match &report {
                WriteReport::DryRun { not_executable: None, .. } =>
                    "dry run complete: a plan is pending. It is executed only by a person, \
                     at a terminal, with the command and the confirmation the report \
                     shows".to_owned(),
                WriteReport::DryRun { .. } =>
                    "dry run complete: its plan cannot be executed".to_owned(),
                WriteReport::Ended { outcome, .. } => format!("outcome: {outcome}"),
            },
        })
    });
    let failure = match (failure, finished) {
        (None, Err(why)) => Some(Failure::input(format!(
            "the record of this attempt could not be kept: {why}"
        ))),
        (failure, _) => failure,
    };
    Ok(Printed {
        protocol: Some(bus.protocol),
        body: Body::Write(report),
        strays: Vec::new(),
        stopped: failure,
    })
}

fn attempt_words(attempt: Attempt) -> &'static str {
    match attempt {
        Attempt::DryRun => "dry run",
        Attempt::Execute => "EXECUTE",
        Attempt::Resolve => "resolve",
    }
}

/// The report and the failure for an outcome of the gate.
fn ended(
    outcome: &Outcome,
    operation: &'static str,
    record: Option<PathBuf>,
    resolve_command: &str,
) -> (WriteReport, Option<Failure>) {
    let (name, lines, kind) = outcome_lines(outcome, resolve_command);
    let failure = kind.map(|kind| {
        Failure::new(
            kind,
            match kind {
                Kind::WriteRefused => "refused: nothing was sent that changes the vehicle",
                Kind::WriteRejected => "the control unit refused the write",
                Kind::WriteMismatch => {
                    "the write was confirmed and the value read back is not the expected one"
                }
                _ => "the outcome of the write is not known from its answer",
            },
        )
    });
    (
        WriteReport::Ended {
            outcome: name,
            operation,
            lines,
            record,
        },
        failure,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirmation() -> Confirmation {
        Confirmation {
            operation: "clear-stored-trouble-codes",
            vin_tail: "FAKEZZ".into(),
            irreversible: true,
            digest: Digest::of(b"plan"),
        }
    }

    #[test]
    fn a_confirmation_is_read_only_at_a_terminal_and_is_the_line_as_typed() {
        let mut notes = Vec::new();
        let typed = |terminal: bool, input: &str, notes: &mut Vec<u8>| {
            typed_at(terminal, &mut input.as_bytes(), notes, &confirmation())
        };
        // Not a terminal: nothing is asked and nothing is read, whatever is waiting
        // on standard input.
        let refused = typed(false, "clear-stored-trouble-codes FAKEZZ\n", &mut notes);
        assert_eq!(refused.unwrap_err(), NOT_A_TERMINAL);
        assert!(notes.is_empty());
        // At a terminal the question is written, and the answer is the line without
        // its ending, with nothing trimmed or changed besides.
        let line = typed(true, "clear-stored-trouble-codes FAKEZZ\r\n", &mut notes);
        assert_eq!(line.unwrap(), "clear-stored-trouble-codes FAKEZZ");
        let asked = String::from_utf8(notes.clone()).unwrap();
        assert!(asked.contains("ends in FAKEZZ") && asked.contains("cannot be undone"));
        // The question does not hold the line to type in one piece.
        assert!(
            !asked.contains("clear-stored-trouble-codes FAKEZZ"),
            "{asked}"
        );
        assert_eq!(typed(true, " yes \n", &mut notes).unwrap(), " yes ");
        assert_eq!(typed(true, "\n", &mut notes).unwrap(), "");
        assert!(typed(true, "", &mut notes)
            .unwrap_err()
            .contains("ended before anything was typed"));
    }

    #[test]
    fn the_host_power_is_read_from_what_the_system_prints() {
        let mains = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t83%; charging; 0:40 remaining present: true\n";
        assert_eq!(power_from_pmset(mains), Ok(Power::Mains));
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t49%; discharging; 2:10 remaining present: true\n";
        assert_eq!(
            power_from_pmset(battery),
            Ok(Power::Battery { percent: 49 })
        );
        assert!(power_from_pmset("").is_err());
        assert!(power_from_pmset("Now drawing from 'UPS Power'\n").is_err());
        assert!(power_from_pmset("Now drawing from 'Battery Power'\n no charge here\n").is_err());
        assert!(power_from_pmset("Now drawing from 'Battery Power'\n 300%;\n").is_err());

        let directory = std::env::temp_dir().join(format!("obdkit-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let supply = |name: &str, files: &[(&str, &str)]| {
            let supply = directory.join(name);
            std::fs::create_dir_all(&supply).unwrap();
            for (file, text) in files {
                std::fs::write(supply.join(file), text).unwrap();
            }
        };
        assert!(power_from_sysfs(&directory).is_err());
        supply("BAT0", &[("type", "Battery\n"), ("capacity", "71\n")]);
        supply("BAT1", &[("type", "Battery\n"), ("capacity", "38\n")]);
        supply("AC", &[("type", "Mains\n"), ("online", "0\n")]);
        assert_eq!(
            power_from_sysfs(&directory),
            Ok(Power::Battery { percent: 38 })
        );
        supply("AC", &[("type", "Mains\n"), ("online", "1\n")]);
        assert_eq!(power_from_sysfs(&directory), Ok(Power::Mains));
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(power_from_sysfs(&directory).is_err());
    }

    #[test]
    fn every_outcome_has_its_words_and_only_a_verified_write_is_no_failure() {
        let resolve = "obdkit resolve RECORD --protocol hs-can-500";
        let lines = |outcome: &Outcome| {
            let (name, lines, kind) = outcome_lines(outcome, resolve);
            (name, lines.join("\n"), kind)
        };
        let (name, text, kind) = lines(&Outcome::Verified);
        assert_eq!((name, kind), ("verified", None));
        assert!(text.contains("reads back with no trouble code"));

        let refused = Outcome::Refused(Refusal {
            rule: obdkit_stn::write::Rule::AdapterVoltage,
            why: "the adapter reads 11.9 V, below 12.2 V".into(),
        });
        let (name, text, kind) = lines(&refused);
        assert_eq!((name, kind), ("refused", Some(Kind::WriteRefused)));
        assert!(text.starts_with("Nothing was sent that changes the vehicle."));
        assert!(text.contains("11.9 V"));

        let rejected = |read_back| Outcome::Rejected {
            step: obdkit_stn::write::Step::Write,
            nrc: 0x22,
            read_back,
        };
        let (name, text, kind) = lines(&rejected(ReadBack::Unchanged));
        assert_eq!((name, kind), ("rejected", Some(Kind::WriteRejected)));
        assert!(text.contains("negative response code 22") && text.contains("nothing was changed"));
        let (_, text, _) = lines(&rejected(ReadBack::Unreadable("no answer".into())));
        assert!(text.contains(resolve) && text.contains("no recorded outcome"));

        let stored = vec![
            0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x2B, 0x0A, 0xBC, 0xDE, 0x50,
        ];
        let (name, text, kind) = lines(&Outcome::Mismatch {
            read_back: ReadBack::Other(stored.clone()),
        });
        assert_eq!((name, kind), ("mismatch", Some(Kind::WriteMismatch)));
        assert!(text.contains("a fault that is still present"));
        assert!(text.contains("012345 status 2B") && !text.contains("0ABCDE"));
        let (_, text, _) = lines(&Outcome::Mismatch {
            read_back: ReadBack::Unchanged,
        });
        assert!(text.contains("still holds the trouble codes it had"));

        let unknown = |read_back, others| Outcome::Unknown {
            step: obdkit_stn::write::Step::Write,
            what: "no answer to the write arrived",
            read_back,
            others,
        };
        let (name, text, kind) = lines(&unknown(ReadBack::AsExpected, None));
        assert_eq!((name, kind), ("unknown", Some(Kind::WriteUnknown)));
        assert!(text.contains("No confirmation arrived, but the value reads back as written"));
        let (_, text, _) = lines(&unknown(ReadBack::Unchanged, None));
        assert!(text.contains("The write did not take effect. Nothing was changed."));
        let (_, text, _) = lines(&unknown(
            ReadBack::Unreadable("it did not answer".into()),
            None,
        ));
        assert!(text.contains("The write was sent and could not be verified."));
        assert!(text.contains(resolve) && text.contains("Do not cycle the ignition"));
        let others = vec![
            OtherUnit {
                id: 0x7E8,
                stored_codes: Ok(0),
            },
            OtherUnit {
                id: 0x7E9,
                stored_codes: Err("a list of codes of the wrong length".into()),
            },
        ];
        let (_, text, _) = lines(&unknown(ReadBack::AsExpected, Some(Ok(others))));
        assert!(text.contains("may have sent the request to every control unit"));
        assert!(text.contains("7E8: 0 trouble codes") && text.contains("7E9: a list of codes"));
        let (_, text, _) = lines(&unknown(
            ReadBack::Unchanged,
            Some(Err("no adapter".into())),
        ));
        assert!(text.contains("they could not be asked: no adapter"));
        // Every text says that nothing is repeated, where something was sent.
        for outcome in [
            rejected(ReadBack::Unchanged),
            unknown(ReadBack::Unchanged, None),
            Outcome::Mismatch {
                read_back: ReadBack::Unchanged,
            },
        ] {
            assert!(lines(&outcome).1.contains("Nothing is sent again"));
        }
    }

    #[test]
    fn a_trouble_code_is_printed_with_its_status_bits_in_words() {
        let line = code_line(&StoredCode {
            code: [0x01, 0x23, 0x45],
            status: 0x2F,
        });
        assert_eq!(
            line,
            "012345 status 2F: test failed, test failed this operation cycle, pending, \
             confirmed, test failed since last clear"
        );
        let none = code_line(&StoredCode {
            code: [0, 0, 1],
            status: 0,
        });
        assert_eq!(none, "000001 status 00: no bit set");
        assert_eq!(number(b"SIM-PART"), "53494D2D50415254 \"SIM-PART\"");
        assert_eq!(number(&[0x00, 0xFF]), "00FF");
    }
}
