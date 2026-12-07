//! The command line: which command, with which options.
//!
//! Parsing opens nothing and sends nothing. Every argument is either understood or
//! refused: an option given twice, an option that does not apply to the command and a
//! value that is not what the option takes are all errors.

use crate::device::{raw_protocol_named, PROTOCOLS, RAW_PROTOCOLS};
use crate::failure::Failure;
use crate::listen::{ListenChoices, ListenPlan};
use crate::rawread::Read;
use crate::reader::Selection;
use crate::session::Choice;
use obdkit_diag::obd::CodeKind;
use obdkit_stn::write::Digest;
use obdkit_stn::{CanId, Protocol};
use std::collections::HashSet;
use std::ffi::OsString;
use std::hash::Hash;

pub const USAGE: &str = "usage: obdkit COMMAND [ARGUMENTS] [OPTIONS]

Every command only reads, but `write` with --execute, which sends the one request
of a listed operation after the checks of docs/write-gate.md and a confirmation that
a person types at a terminal. Commands other than `adapter` use a CAN bus and need
--protocol.
Nothing here has run on a vehicle. The first connection to one follows
docs/first-vehicle.md, step by step and in order. A write is not part of it.

  adapter               the adapter's identity, supply voltage and selected protocol
  obd-pids              the parameters (PIDs) each control unit supports (OBD service 01)
  obd-data PID...       current data for PIDs, two hex digits each (OBD service 01)
  obd-codes [KIND...]   trouble codes: stored, pending, permanent (OBD services 03, 07, 0A;
                        default: all three)
  obd-info              VIN, calibration identifications and verification numbers, ECU
                        names (OBD service 09)
  uds-data DID...       read data by identifier from one control unit, four hex digits
                        each (UDS service 22); needs --request and --response
  uds-dtcs              trouble codes with their status from one control unit (UDS service
                        19, sub-function 02); needs --request and --response
  values FILE [ID...]   read values described by a definitions file: the named ones, or
                        all values of one control unit with --unit
  listen [FILTER...]    listen on a raw CAN preset without transmitting, and keep the
                        frames in a capture file. A FILTER is an identifier (three hex
                        digits, or eight) or PATTERN/MASK; needs --raw-protocol, --frames
                        and --duration. --protocol is selected before and after
  raw-read ENTRY READ...
                        read from control units that speak a manufacturer framing on raw
                        CAN, in one raw session, as far as ENTRY of the sanctions file
                        allows. A READ is UNIT:block:BB, UNIT:identifier:IIII or
                        UNIT:trouble-codes, in hex digits
  write OPERATION       the write gate. Without --execute a dry run: it listens for a
                        second tester, identifies the vehicle and one control unit,
                        reads and saves what the operation would change, checks
                        voltage, session, speed and this computer's power, and prints
                        the plan with its digest. It sends nothing that changes the
                        vehicle. With --execute and --plan it does all of that again,
                        has the operating system authenticate the person, asks for a
                        typed confirmation and sends the request once. The vehicles
                        file and the record store are local/vehicles.yaml and
                        local/writes of the checkout the tool was built from. The
                        only operation: clear-stored-trouble-codes (UDS service 14 to
                        one control unit). Needs --request and --response
  resolve RECORD        for an execute whose outcome was not recorded: read back what
                        the control unit holds and record it. RECORD is the directory
                        of that execute in the record store. It only reads, on the
                        protocol of the record: --protocol is not needed
  watch                 serve the operator page, which shows the session log as it is
                        written. It opens no adapter and sends nothing. It takes only
                        --listen and --session-log
  procedure             the record of docs/first-vehicle.md: where the adapter is, the
                        steps shown on the vehicle, what may run next, and a stop. It
                        opens no adapter. Every other command that uses a bus is
                        checked against this record and is refused before anything is
                        opened when it comes before its step
  procedure-reset       for a person at a terminal: after a stop, start the record of
                        the adapter and of its vehicle again from step 1. The operating
                        system authenticates the person, who then types a line

  --port DEVICE         serial device (default: the only /dev/cu.usbserial-* device)
  --baud RATE           baud rate the adapter is set to (default 115200)
  --protocol NAME       the bus to use. It is never detected by trying. One of:
                        hs-can-500, hs-can-250, ms-can-125 (11-bit identifiers),
                        hs-can-500-29bit, hs-can-250-29bit (29-bit identifiers)
  --request ID          identifier a control unit takes requests on: three hex digits, or
                        eight for a 29-bit identifier (uds-data, uds-dtcs, write)
  --response ID         identifier it answers from (uds-data, uds-dtcs, write)
  --execute             send the request of the plan (write). Needs --plan, and a
                        person at a terminal who can authenticate as this account
  --plan DIGEST         the digest a dry run printed, 64 hex digits (write --execute)
  --mask BYTE           status mask, two hex digits (uds-dtcs; default FF)
  --unit ID             read every value of this control unit (values)
  --model-year YEAR     the vehicle's model year: values defined for other years are not
                        read (values)
  --timeout MS          how long the adapter waits for answers (default: the adapter's own)
  --interval MS         shortest pause between two requests (default 100)
  --raw-protocol NAME   the raw preset to listen on (listen). One of: raw-hs-500-11bit,
                        raw-hs-500-29bit, raw-ms-125-11bit, raw-ms-125-29bit
  --everything          listen for every identifier of the preset's length instead of
                        naming filters (listen). On a busy bus the adapter overflows
  --frames COUNT        stop listening after this many frames, 1 to 32767 (listen)
  --duration MS         stop listening after this time, 100 to 600000 (listen)
  --capture-dir DIR     where the capture is written, as a new file whose name ends in
                        .raw.rec (listen; default local/captures). Not inside a git work
                        tree unless git ignores the directory
  --prove-read-path     after listening, or after the raw session, send `01 00` to the
                        OBD functional address of --protocol and require an answer
                        that proves the framing (listen, raw-read). Without it a
                        listen sends nothing
  --unproven-bit-rate   listen on a bus whose bit rate no request of this tool proves
                        (the medium speed bus, or another bus than the one of
                        --protocol): it is known from a public source (listen)
  --sanctions FILE      the sanctions file (raw-read; default local/sanctions.json). Not
                        inside a git work tree unless git ignores it
  --session-limit S     how long the raw session may last, 1 to 600 seconds (raw-read;
                        default 5)
  --session-log DIR     where the session log is kept: what every command did, one file
                        per day (default: local/sessions, or OBDKIT_SESSION_LOG). Not
                        written inside a git work tree unless git ignores the place
  --no-session-log      keep no session log (also: OBDKIT_SESSION_LOG=off)
  --listen ADDRESS      where watch serves the page: 127.0.0.1 and a port (default
                        127.0.0.1:7837). No other address is accepted
  --json                print JSON instead of text
  --show-identifiers    print VINs, serial numbers and the data of raw frames in full. They
                        are masked or left out otherwise. Keep saved output that contains
                        them under local/
  --help                print this";

/// The pause between requests when `--interval` is not given, in milliseconds.
pub const DEFAULT_INTERVAL_MS: u64 = 100;
const MAX_INTERVAL_MS: u64 = 60_000;
const DEFAULT_BAUD: u32 = 115_200;
/// The port `watch` serves the operator page on when `--listen` is not given.
pub const DEFAULT_WATCH_PORT: u16 = 7837;

/// How long a raw session may last when `--session-limit` is not given, in seconds.
pub const DEFAULT_SESSION_LIMIT_S: u64 = 5;
/// The longest a raw session may last, in seconds: the driver's limit.
const MAX_SESSION_LIMIT_S: u64 = 600;
/// The most reads one `raw-read` can name.
const MAX_RAW_READS: usize = 16;

/// What to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Help,
    Adapter,
    ObdPids,
    ObdData(Vec<u8>),
    /// `named`: the kinds were given on the command line, not taken as all three.
    ObdCodes {
        kinds: Vec<CodeKind>,
        named: bool,
    },
    ObdInfo,
    UdsData {
        request: CanId,
        response: CanId,
        identifiers: Vec<u16>,
    },
    UdsDtcs {
        request: CanId,
        response: CanId,
        mask: u8,
    },
    Values {
        file: String,
        selection: Selection,
        model_year: Option<u16>,
    },
    /// Listen on a raw preset and keep what was heard.
    Listen(ListenPlan),
    /// Read through one raw session what an entry of the sanctions file allows.
    RawRead {
        /// The name of the entry.
        entry: String,
        reads: Vec<Read>,
        /// The sanctions file, when not the default.
        sanctions: Option<String>,
        /// How long the session may last, in seconds.
        limit_s: u64,
        /// Send `01 00` after the session and require the framing proven.
        prove_read_path: bool,
    },
    /// The write gate for one operation on one control unit: a dry run, or with
    /// `execute` the write.
    Write {
        operation: String,
        request: CanId,
        response: CanId,
        /// The digest of the dry run to execute. `None` is a dry run.
        execute: Option<Digest>,
    },
    /// Read back what a control unit holds for an execute without an outcome.
    Resolve {
        /// The directory of that execute's record.
        record: String,
    },
    /// Serve the operator page on this port of 127.0.0.1.
    Watch {
        port: u16,
    },
    /// Show the record of the first vehicle procedure.
    Procedure,
    /// Reset that record, for a person at a terminal.
    ProcedureReset,
}

impl Command {
    /// The word the command is chosen by.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Help => "--help",
            Command::Adapter => "adapter",
            Command::ObdPids => "obd-pids",
            Command::ObdData(_) => "obd-data",
            Command::ObdCodes { .. } => "obd-codes",
            Command::ObdInfo => "obd-info",
            Command::UdsData { .. } => "uds-data",
            Command::UdsDtcs { .. } => "uds-dtcs",
            Command::Values { .. } => "values",
            Command::Listen(_) => "listen",
            Command::RawRead { .. } => "raw-read",
            Command::Write { .. } => "write",
            Command::Resolve { .. } => "resolve",
            Command::Watch { .. } => "watch",
            Command::Procedure => "procedure",
            Command::ProcedureReset => "procedure-reset",
        }
    }
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub command: Command,
    pub port: Option<String>,
    pub baud: u32,
    /// Present for every command that sends requests to a vehicle.
    pub protocol: Option<Protocol>,
    pub timeout_ms: Option<u16>,
    pub interval_ms: u64,
    pub json: bool,
    pub show_identifiers: bool,
    /// What the command line says about the session log.
    pub session_log: Choice,
}

/// Parses the arguments after the program name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, Failure> {
    let args: Vec<String> = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| Failure::usage(format!("the argument {arg:?} is not Unicode text")))
        })
        .collect::<Result<_, _>>()?;
    let mut given = Given::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--help" | "-h" => given.help = true,
            "--json" => set_flag(&mut given.json, word)?,
            "--show-identifiers" => set_flag(&mut given.show_identifiers, word)?,
            "--no-session-log" => set_flag(&mut given.no_session_log, word)?,
            "--everything" => set_flag(&mut given.everything, word)?,
            "--prove-read-path" => set_flag(&mut given.prove_read_path, word)?,
            "--unproven-bit-rate" => set_flag(&mut given.unproven_bit_rate, word)?,
            "--execute" => set_flag(&mut given.execute, word)?,
            option if option.starts_with('-') && option.len() > 1 => {
                let Some(known) = OPTIONS.iter().find(|known| **known == option) else {
                    return Err(Failure::usage(format!(
                        "unknown option `{option}`\n{USAGE}"
                    )));
                };
                let value = words
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| Failure::usage(format!("{option} needs a value")))?;
                if given.options.iter().any(|(name, _)| name == known) {
                    return Err(Failure::usage(format!("{option} is given twice")));
                }
                given.options.push((known, value.clone()));
            }
            _ => given.words.push(word.clone()),
        }
    }
    given.into_invocation()
}

/// The options that take a value.
const OPTIONS: [&str; 19] = [
    "--port",
    "--baud",
    "--protocol",
    "--request",
    "--response",
    "--mask",
    "--unit",
    "--model-year",
    "--timeout",
    "--interval",
    "--session-log",
    "--listen",
    "--raw-protocol",
    "--frames",
    "--duration",
    "--capture-dir",
    "--sanctions",
    "--session-limit",
    "--plan",
];

/// The flags that belong to `listen` and to no other command.
const LISTEN_FLAGS: [&str; 3] = ["--everything", "--prove-read-path", "--unproven-bit-rate"];

fn set_flag(flag: &mut bool, name: &str) -> Result<(), Failure> {
    if *flag {
        return Err(Failure::usage(format!("{name} is given twice")));
    }
    *flag = true;
    Ok(())
}

/// The command line sorted into flags, options with their values and other words.
#[derive(Default)]
struct Given {
    help: bool,
    json: bool,
    show_identifiers: bool,
    no_session_log: bool,
    everything: bool,
    prove_read_path: bool,
    unproven_bit_rate: bool,
    execute: bool,
    options: Vec<(&'static str, String)>,
    words: Vec<String>,
}

impl Given {
    /// Takes the value of `option`, if it was given.
    fn take(&mut self, option: &str) -> Option<String> {
        let at = self.options.iter().position(|(name, _)| *name == option)?;
        Some(self.options.remove(at).1)
    }

    /// Takes the value of `option` and reads it with `read`.
    fn take_as<V>(
        &mut self,
        option: &str,
        what: &str,
        read: impl Fn(&str) -> Option<V>,
    ) -> Result<Option<V>, Failure> {
        match self.take(option) {
            None => Ok(None),
            Some(text) => read(&text)
                .map(Some)
                .ok_or_else(|| Failure::usage(format!("{option} takes {what}, not `{text}`"))),
        }
    }

    fn into_invocation(mut self) -> Result<Invocation, Failure> {
        if self.help {
            return Ok(Invocation {
                command: Command::Help,
                port: None,
                baud: DEFAULT_BAUD,
                protocol: None,
                timeout_ms: None,
                interval_ms: DEFAULT_INTERVAL_MS,
                json: false,
                show_identifiers: false,
                session_log: Choice::Unset,
            });
        }
        let mut words = std::mem::take(&mut self.words).into_iter();
        let name = words.next().ok_or_else(|| Failure::usage(USAGE))?;
        let words: Vec<String> = words.collect();
        let nothing_more = |words: &[String]| match words.first() {
            None => Ok(()),
            Some(extra) => Err(Failure::usage(format!(
                "unexpected argument `{extra}` after {name}"
            ))),
        };
        let command = match name.as_str() {
            "adapter" => {
                nothing_more(&words)?;
                Command::Adapter
            }
            "obd-pids" => {
                nothing_more(&words)?;
                Command::ObdPids
            }
            "obd-info" => {
                nothing_more(&words)?;
                Command::ObdInfo
            }
            "obd-data" => Command::ObdData(list(&words, "a PID", "two hex digits", |word| {
                hex(word, 2).map(|pid| pid as u8)
            })?),
            "obd-codes" => {
                let kinds = if words.is_empty() {
                    vec![CodeKind::Stored, CodeKind::Pending, CodeKind::Permanent]
                } else {
                    list(
                        &words,
                        "a kind",
                        "stored, pending or permanent",
                        |word| match word {
                            "stored" => Some(CodeKind::Stored),
                            "pending" => Some(CodeKind::Pending),
                            "permanent" => Some(CodeKind::Permanent),
                            _ => None,
                        },
                    )?
                };
                Command::ObdCodes {
                    kinds,
                    named: !words.is_empty(),
                }
            }
            "uds-data" => {
                let identifiers = list(&words, "a data identifier", "four hex digits", |word| {
                    hex(word, 4).map(|identifier| identifier as u16)
                })?;
                let (request, response) = self.control_unit(&name)?;
                Command::UdsData {
                    request,
                    response,
                    identifiers,
                }
            }
            "uds-dtcs" => {
                nothing_more(&words)?;
                let (request, response) = self.control_unit(&name)?;
                let mask = self
                    .take_as("--mask", "two hex digits", |text| {
                        hex(text, 2).map(|mask| mask as u8)
                    })?
                    .unwrap_or(0xFF);
                Command::UdsDtcs {
                    request,
                    response,
                    mask,
                }
            }
            "values" => {
                let (file, ids) = words
                    .split_first()
                    .ok_or_else(|| Failure::usage("values needs a definitions file"))?;
                let selection = match (self.take("--unit"), ids.is_empty()) {
                    (Some(unit), true) => Selection::ControlUnit(unit),
                    (Some(_), false) => {
                        return Err(Failure::usage("name values or give --unit, not both"))
                    }
                    (None, false) => Selection::Values(list(ids, "a value", "a name", |word| {
                        Some(word.to_owned())
                    })?),
                    (None, true) => {
                        return Err(Failure::usage(
                            "values needs the names of values, or --unit with a control unit",
                        ))
                    }
                };
                let model_year =
                    self.take_as("--model-year", "a year from 1980 to 2100", |text| {
                        text.parse::<u16>()
                            .ok()
                            .filter(|year| (1980..=2100).contains(year))
                    })?;
                Command::Values {
                    file: file.clone(),
                    selection,
                    model_year,
                }
            }
            "listen" => Command::Listen(self.listen(&words)?),
            "raw-read" => {
                let (entry, reads) = words.split_first().ok_or_else(|| {
                    Failure::usage("raw-read needs the name of an entry of the sanctions file")
                })?;
                if !crate::rawread::is_entry_name(entry) {
                    return Err(Failure::usage(format!(
                        "`{entry}` is not the name of an entry: 1 to 64 letters, digits, \
                         `-`, `_` and `.`, and not seventeen characters that could be a \
                         vehicle identification number"
                    )));
                }
                let reads = list(
                    reads,
                    "a read",
                    "UNIT:block:BB, UNIT:identifier:IIII or UNIT:trouble-codes, in hex digits",
                    Read::parse,
                )?;
                if reads.len() > MAX_RAW_READS {
                    return Err(Failure::usage(format!(
                        "{} reads, and one raw session of this tool makes at most \
                         {MAX_RAW_READS}",
                        reads.len()
                    )));
                }
                let sanctions = self.take("--sanctions");
                if sanctions.as_deref() == Some("") {
                    return Err(Failure::usage("--sanctions takes a file, not ``"));
                }
                let limit_s = self
                    .take_as(
                        "--session-limit",
                        &format!("seconds from 1 to {MAX_SESSION_LIMIT_S}"),
                        |text| {
                            text.parse::<u64>()
                                .ok()
                                .filter(|limit| (1..=MAX_SESSION_LIMIT_S).contains(limit))
                        },
                    )?
                    .unwrap_or(DEFAULT_SESSION_LIMIT_S);
                Command::RawRead {
                    entry: entry.clone(),
                    reads,
                    sanctions,
                    limit_s,
                    prove_read_path: self.prove_read_path,
                }
            }
            "write" => {
                let (operation, more) = words.split_first().ok_or_else(|| {
                    Failure::usage(
                        "write needs the name of an operation: clear-stored-trouble-codes",
                    )
                })?;
                nothing_more(more)?;
                let (request, response) = self.control_unit(&name)?;
                let plan = self.take_as(
                    "--plan",
                    "the digest a dry run printed: 64 hex digits, in lower case",
                    Digest::parse,
                )?;
                let execute = match (std::mem::take(&mut self.execute), plan) {
                    (true, Some(digest)) => Some(digest),
                    (false, None) => None,
                    (true, None) => {
                        return Err(Failure::usage(
                            "--execute needs --plan with the digest a dry run printed. \
                             Without --execute, write is a dry run",
                        ))
                    }
                    (false, Some(_)) => {
                        return Err(Failure::usage(
                            "--plan is given without --execute. Without both, write is a \
                             dry run and takes no digest",
                        ))
                    }
                };
                Command::Write {
                    operation: operation.clone(),
                    request,
                    response,
                    execute,
                }
            }
            "resolve" => {
                let (record, more) = words.split_first().ok_or_else(|| {
                    Failure::usage(
                        "resolve needs the directory of the record of an execute, in the \
                         record store",
                    )
                })?;
                nothing_more(more)?;
                Command::Resolve {
                    record: record.clone(),
                }
            }
            "watch" => {
                nothing_more(&words)?;
                for (flag, given) in [
                    ("--json", self.json),
                    ("--show-identifiers", self.show_identifiers),
                    ("--no-session-log", self.no_session_log),
                ] {
                    if given {
                        return Err(Failure::usage(format!("{flag} does not apply to watch")));
                    }
                }
                self.no_listen_flags(&name)?;
                let port = self
                    .take_as(
                        "--listen",
                        "127.0.0.1 and a port, as in 127.0.0.1:7837. The page is served \
                         on the loopback address and on no other",
                        loopback_port,
                    )?
                    .unwrap_or(DEFAULT_WATCH_PORT);
                Command::Watch { port }
            }
            "procedure" | "procedure-reset" => {
                nothing_more(&words)?;
                self.no_listen_flags(&name)?;
                if self.show_identifiers {
                    return Err(Failure::usage(format!(
                        "--show-identifiers does not apply to {name}: it shows a vehicle \
                         identification number by its last six characters"
                    )));
                }
                if name == "procedure" {
                    Command::Procedure
                } else {
                    if self.json {
                        return Err(Failure::usage("--json does not apply to procedure-reset"));
                    }
                    Command::ProcedureReset
                }
            }
            other => {
                return Err(Failure::usage(format!(
                    "unknown command `{other}`\n{USAGE}"
                )))
            }
        };

        let session_log = match (self.take("--session-log"), self.no_session_log) {
            (Some(_), true) => {
                return Err(Failure::usage(
                    "--session-log and --no-session-log are given together",
                ))
            }
            (Some(directory), false) if directory.is_empty() => {
                return Err(Failure::usage("--session-log takes a directory, not ``"))
            }
            (Some(directory), false) => Choice::Directory(directory),
            (None, true) => Choice::Off,
            (None, false) => Choice::Unset,
        };
        if let Command::Watch { .. } = command {
            if let Some((option, _)) = self.options.first() {
                return Err(Failure::usage(format!("{option} does not apply to {name}")));
            }
            return Ok(Invocation {
                command,
                port: None,
                baud: DEFAULT_BAUD,
                protocol: None,
                timeout_ms: None,
                interval_ms: DEFAULT_INTERVAL_MS,
                json: false,
                show_identifiers: false,
                session_log,
            });
        }
        if self.execute {
            return Err(Failure::usage(format!(
                "--execute does not apply to {name}"
            )));
        }
        if matches!(command, Command::Procedure | Command::ProcedureReset) {
            // Neither opens the adapter.
            if let Some((option, _)) = self.options.first() {
                return Err(Failure::usage(format!("{option} does not apply to {name}")));
            }
            return Ok(Invocation {
                command,
                port: None,
                baud: DEFAULT_BAUD,
                protocol: None,
                timeout_ms: None,
                interval_ms: DEFAULT_INTERVAL_MS,
                json: self.json,
                show_identifiers: false,
                session_log,
            });
        }
        let writes = matches!(command, Command::Write { .. } | Command::Resolve { .. });
        if writes && self.show_identifiers {
            // `docs/write-gate.md`, G4.7: the record under local/ holds them in full,
            // and nothing else does.
            return Err(Failure::usage(format!(
                "--show-identifiers does not apply to {name}: what it prints shows the \
                 vehicle identification number by its last six characters, and the \
                 record in the store holds it in full"
            )));
        }
        match command {
            Command::Listen(_) => {}
            // The request afterwards is the one flag a raw read shares with a listen.
            Command::RawRead { .. } => {
                self.prove_read_path = false;
                self.no_listen_flags(&name)?;
            }
            _ => self.no_listen_flags(&name)?,
        }
        let port = self.take("--port");
        let baud = self
            .take_as("--baud", "a baud rate above zero", |text| {
                text.parse::<u32>().ok().filter(|baud| *baud > 0)
            })?
            .unwrap_or(DEFAULT_BAUD);
        if let Command::Resolve { .. } = command {
            // The protocol is the one of the record. One that is given is held
            // against it when the record has been read.
            let names: Vec<&str> = PROTOCOLS.iter().map(|(name, _)| *name).collect();
            let protocol = self.take_as(
                "--protocol",
                &format!("one of {}", names.join(", ")),
                |text| {
                    PROTOCOLS
                        .iter()
                        .find(|(name, _)| *name == text)
                        .map(|(_, protocol)| *protocol)
                },
            )?;
            return match self.options.first() {
                Some((option, _)) => {
                    Err(Failure::usage(format!("{option} does not apply to {name}")))
                }
                None => Ok(Invocation {
                    command,
                    port,
                    baud,
                    protocol,
                    timeout_ms: None,
                    interval_ms: DEFAULT_INTERVAL_MS,
                    json: self.json,
                    show_identifiers: false,
                    session_log,
                }),
            };
        }
        let (protocol, timeout_ms, interval_ms) = if command == Command::Adapter {
            (None, None, DEFAULT_INTERVAL_MS)
        } else {
            let names: Vec<&str> = PROTOCOLS.iter().map(|(name, _)| *name).collect();
            let protocol = self
                .take_as(
                    "--protocol",
                    &format!("one of {}", names.join(", ")),
                    |text| {
                        PROTOCOLS
                            .iter()
                            .find(|(name, _)| *name == text)
                            .map(|(_, protocol)| *protocol)
                    },
                )?
                .ok_or_else(|| {
                    Failure::usage(format!(
                        "{name} uses a CAN bus and needs --protocol: one of {}. \
                         The protocol is never detected by trying.",
                        names.join(", ")
                    ))
                })?;
            if matches!(command, Command::Listen(_)) || writes {
                // A listen makes at most one request, and its window is the adapter's.
                // The gate sets the timeout of a write itself.
                return match self.options.first() {
                    Some((option, _)) => {
                        Err(Failure::usage(format!("{option} does not apply to {name}")))
                    }
                    None => Ok(Invocation {
                        command,
                        port,
                        baud,
                        protocol: Some(protocol),
                        timeout_ms: None,
                        interval_ms: DEFAULT_INTERVAL_MS,
                        json: self.json,
                        show_identifiers: self.show_identifiers,
                        session_log,
                    }),
                };
            }
            let timeout = self.take_as("--timeout", "milliseconds from 1 to 65535", |text| {
                text.parse::<u16>().ok().filter(|timeout| *timeout > 0)
            })?;
            let interval = self
                .take_as(
                    "--interval",
                    &format!("milliseconds from 0 to {MAX_INTERVAL_MS}"),
                    |text| {
                        text.parse::<u64>()
                            .ok()
                            .filter(|interval| *interval <= MAX_INTERVAL_MS)
                    },
                )?
                .unwrap_or(DEFAULT_INTERVAL_MS);
            (Some(protocol), timeout, interval)
        };
        if let Some((option, _)) = self.options.first() {
            return Err(Failure::usage(format!("{option} does not apply to {name}")));
        }
        Ok(Invocation {
            command,
            port,
            baud,
            protocol,
            timeout_ms,
            interval_ms,
            json: self.json,
            show_identifiers: self.show_identifiers,
            session_log,
        })
    }

    /// Refuses the flags of `listen` for `command`, which is another one.
    fn no_listen_flags(&self, command: &str) -> Result<(), Failure> {
        let given = [
            self.everything,
            self.prove_read_path,
            self.unproven_bit_rate,
        ];
        match LISTEN_FLAGS.iter().zip(given).find(|(_, given)| *given) {
            Some((flag, _)) => Err(Failure::usage(format!(
                "{flag} does not apply to {command}"
            ))),
            None => Ok(()),
        }
    }

    /// What `listen` is to do, from its filters and its options.
    fn listen(&mut self, filters: &[String]) -> Result<ListenPlan, Failure> {
        let names: Vec<&str> = RAW_PROTOCOLS.iter().map(|(name, _)| *name).collect();
        let raw = self
            .take_as(
                "--raw-protocol",
                &format!("one of {}", names.join(", ")),
                raw_protocol_named,
            )?
            .ok_or_else(|| {
                Failure::usage(format!(
                    "listen needs --raw-protocol, the raw preset to listen on: one of {}. \
                     The bit rate of a bus is never found by trying.",
                    names.join(", ")
                ))
            })?;
        let frames = self
            .take_as("--frames", "a count of frames from 1 to 32767", |text| {
                text.parse::<u16>().ok()
            })?
            .ok_or_else(|| {
                Failure::usage("listen needs --frames, the number of frames to stop after")
            })?;
        let duration_ms = self
            .take_as("--duration", "milliseconds from 100 to 600000", |text| {
                text.parse::<u64>().ok()
            })?
            .ok_or_else(|| {
                Failure::usage("listen needs --duration, the milliseconds to stop after")
            })?;
        let capture_dir = self.take("--capture-dir");
        if capture_dir.as_deref() == Some("") {
            return Err(Failure::usage("--capture-dir takes a directory, not ``"));
        }
        ListenPlan::new(
            raw,
            filters,
            ListenChoices {
                everything: self.everything,
                frames,
                duration_ms,
                capture_dir,
                prove_read_path: self.prove_read_path,
                unproven_bit_rate: self.unproven_bit_rate,
            },
        )
    }

    /// The identifiers of one control unit from `--request` and `--response`.
    fn control_unit(&mut self, command: &str) -> Result<(CanId, CanId), Failure> {
        let mut id = |option: &str| {
            self.take_as(
                option,
                "three hex digits, or eight for a 29-bit identifier",
                can_id,
            )?
            .ok_or_else(|| {
                Failure::usage(format!(
                    "{command} reads from one control unit and needs --request and --response"
                ))
            })
        };
        Ok((id("--request")?, id("--response")?))
    }
}

/// Reads every word with `read`. No word may be missing, unreadable or given twice.
fn list<V: Clone + Eq + Hash>(
    words: &[String],
    one: &str,
    form: &str,
    read: impl Fn(&str) -> Option<V>,
) -> Result<Vec<V>, Failure> {
    if words.is_empty() {
        return Err(Failure::usage(format!("give at least {one} ({form})")));
    }
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for word in words {
        let item =
            read(word).ok_or_else(|| Failure::usage(format!("`{word}` is not {one} ({form})")))?;
        if !seen.insert(item.clone()) {
            return Err(Failure::usage(format!("`{word}` is given twice")));
        }
        items.push(item);
    }
    Ok(items)
}

/// A number written as exactly `digits` hex digits.
fn hex(text: &str, digits: usize) -> Option<u32> {
    (text.len() == digits && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(text, 16).ok())
        .flatten()
}

/// The port of an address `127.0.0.1:PORT`. No other host is read, whatever it would
/// resolve to: not `localhost`, not `0.0.0.0`, not an IPv6 address.
fn loopback_port(text: &str) -> Option<u16> {
    let port = text.strip_prefix("127.0.0.1:")?;
    (!port.is_empty() && port.len() <= 5 && port.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| port.parse().ok())
        .flatten()
}

/// An identifier: three hex digits for an 11-bit one, eight for a 29-bit one.
fn can_id(text: &str) -> Option<CanId> {
    match text.len() {
        3 => CanId::new(hex(text, 3)?),
        8 => CanId::extended(hex(text, 8)?),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::Kind;

    fn parse_words(words: &[&str]) -> Result<Invocation, Failure> {
        parse(words.iter().map(OsString::from))
    }

    fn command(words: &[&str]) -> Command {
        parse_words(words).unwrap().command
    }

    const HS: [&str; 2] = ["--protocol", "hs-can-500"];

    fn with_protocol<'w>(words: &[&'w str]) -> Vec<&'w str> {
        words.iter().copied().chain(HS).collect()
    }

    #[test]
    fn the_adapter_command_takes_only_the_port_options_and_the_output_flags() {
        assert_eq!(
            parse_words(&["adapter"]).unwrap(),
            Invocation {
                command: Command::Adapter,
                port: None,
                baud: 115_200,
                protocol: None,
                timeout_ms: None,
                interval_ms: DEFAULT_INTERVAL_MS,
                json: false,
                show_identifiers: false,
                session_log: Choice::Unset,
            }
        );
        let full = parse_words(&[
            "--json",
            "adapter",
            "--port",
            "/dev/x",
            "--show-identifiers",
            "--baud",
            "500000",
        ])
        .unwrap();
        assert_eq!(full.port.as_deref(), Some("/dev/x"));
        assert_eq!(full.baud, 500_000);
        assert!(full.json && full.show_identifiers);
        for option in ["--protocol", "--timeout", "--interval"] {
            let error = parse_words(&["adapter", option, "hs-can-500"]).unwrap_err();
            assert!(
                error.message.contains("does not apply to adapter"),
                "{option}"
            );
        }
    }

    #[test]
    fn every_command_that_sends_needs_an_explicit_protocol() {
        for words in [
            &["obd-pids"][..],
            &["obd-data", "0C"],
            &["obd-codes"],
            &["obd-info"],
            &["uds-data", "F187", "--request", "7E0", "--response", "7E8"],
            &["uds-dtcs", "--request", "7E0", "--response", "7E8"],
            &["values", "file.json", "X"],
        ] {
            let error = parse_words(words).unwrap_err();
            assert_eq!(error.kind, Kind::Usage);
            assert!(error.message.contains("needs --protocol"), "{words:?}");
            assert!(parse_words(&with_protocol(words)).is_ok(), "{words:?}");
        }
    }

    #[test]
    fn every_protocol_name_is_understood_and_nothing_else() {
        let all = [
            ("hs-can-500", Protocol::HsCan500Kbps),
            ("hs-can-250", Protocol::HsCan250Kbps),
            ("ms-can-125", Protocol::MsCan125Kbps),
            ("hs-can-500-29bit", Protocol::HsCan500Kbps29Bit),
            ("hs-can-250-29bit", Protocol::HsCan250Kbps29Bit),
        ];
        for (name, protocol) in all {
            let invocation = parse_words(&["obd-pids", "--protocol", name]).unwrap();
            assert_eq!(invocation.protocol, Some(protocol));
        }
        for bad in ["auto", "0", "HS-CAN-500", "can", ""] {
            let error = parse_words(&["obd-pids", "--protocol", bad]).unwrap_err();
            assert!(error.message.contains("--protocol takes one of"), "{bad}");
        }
    }

    #[test]
    fn obd_commands_parse_their_arguments() {
        assert_eq!(command(&with_protocol(&["obd-pids"])), Command::ObdPids);
        assert_eq!(command(&with_protocol(&["obd-info"])), Command::ObdInfo);
        assert_eq!(
            command(&with_protocol(&["obd-data", "0c", "0D", "5E"])),
            Command::ObdData(vec![0x0C, 0x0D, 0x5E])
        );
        assert_eq!(
            command(&with_protocol(&["obd-codes"])),
            Command::ObdCodes {
                kinds: vec![CodeKind::Stored, CodeKind::Pending, CodeKind::Permanent],
                named: false,
            }
        );
        assert_eq!(
            command(&with_protocol(&["obd-codes", "permanent", "stored"])),
            Command::ObdCodes {
                kinds: vec![CodeKind::Permanent, CodeKind::Stored],
                named: true,
            }
        );
    }

    #[test]
    fn uds_commands_parse_their_arguments() {
        let unit = ["--request", "7E0", "--response", "7E8"];
        let words: Vec<&str> = ["uds-data", "F187", "f18b"]
            .into_iter()
            .chain(unit)
            .collect();
        assert_eq!(
            command(&with_protocol(&words)),
            Command::UdsData {
                request: CanId::new(0x7E0).unwrap(),
                response: CanId::new(0x7E8).unwrap(),
                identifiers: vec![0xF187, 0xF18B],
            }
        );
        let words: Vec<&str> = ["uds-dtcs"].into_iter().chain(unit).collect();
        assert_eq!(
            command(&with_protocol(&words)),
            Command::UdsDtcs {
                request: CanId::new(0x7E0).unwrap(),
                response: CanId::new(0x7E8).unwrap(),
                mask: 0xFF,
            }
        );
        assert_eq!(
            command(&[
                "uds-dtcs",
                "--mask",
                "08",
                "--request",
                "18DA10F1",
                "--response",
                "18DAF110",
                "--protocol",
                "hs-can-500-29bit"
            ]),
            Command::UdsDtcs {
                request: CanId::extended(0x18DA_10F1).unwrap(),
                response: CanId::extended(0x18DA_F110).unwrap(),
                mask: 0x08,
            }
        );
    }

    #[test]
    fn the_values_command_takes_names_or_a_control_unit() {
        assert_eq!(
            command(&with_protocol(&["values", "defs.json", "A", "B"])),
            Command::Values {
                file: "defs.json".into(),
                selection: Selection::Values(vec!["A".into(), "B".into()]),
                model_year: None,
            }
        );
        assert_eq!(
            command(&with_protocol(&[
                "values",
                "defs.json",
                "--unit",
                "battery",
                "--model-year",
                "2019"
            ])),
            Command::Values {
                file: "defs.json".into(),
                selection: Selection::ControlUnit("battery".into()),
                model_year: Some(2019),
            }
        );
    }

    #[test]
    fn timing_options_are_parsed_and_bounded() {
        let invocation = parse_words(&with_protocol(&[
            "obd-pids",
            "--timeout",
            "500",
            "--interval",
            "0",
        ]))
        .unwrap();
        assert_eq!(invocation.timeout_ms, Some(500));
        assert_eq!(invocation.interval_ms, 0);
        for bad in [
            &["--timeout", "0"][..],
            &["--timeout", "65536"],
            &["--timeout", "soon"],
            &["--interval", "60001"],
            &["--interval", "-1"],
            &["--baud", "0"],
            &["--baud", "fast"],
        ] {
            let words: Vec<&str> = ["obd-pids"]
                .into_iter()
                .chain(bad.iter().copied())
                .collect();
            let error = parse_words(&with_protocol(&words)).unwrap_err();
            assert_eq!(error.kind, Kind::Usage, "{bad:?}");
        }
    }

    #[test]
    fn refuses_bad_arguments() {
        let bad: &[&[&str]] = &[
            &[],
            &["flash"],
            &["clear-codes"],
            &["--port", "/dev/x"],
            &["adapter", "extra"],
            &["adapter", "--port"],
            &["adapter", "--port", "--json"],
            &["adapter", "--speed", "9600"],
            &["adapter", "-x"],
            &["obd-pids", "0C"],
            &["obd-info", "02"],
            &["obd-data"],
            &["obd-data", "C"],
            &["obd-data", "0CC"],
            &["obd-data", "0G"],
            &["obd-data", "+C"],
            &["obd-data", "0C", "0c"],
            &["obd-codes", "cleared"],
            &["obd-codes", "stored", "stored"],
            &["obd-pids", "--request", "7E0"],
            &["obd-pids", "--mask", "FF"],
            &["obd-pids", "--unit", "x"],
            &["obd-pids", "--model-year", "2019"],
            &["uds-data", "F187"],
            &["uds-data", "F187", "--request", "7E0"],
            &["uds-data", "--request", "7E0", "--response", "7E8"],
            &["uds-data", "F18", "--request", "7E0", "--response", "7E8"],
            &[
                "uds-data",
                "F187",
                "F187",
                "--request",
                "7E0",
                "--response",
                "7E8",
            ],
            &["uds-data", "F187", "--request", "7E", "--response", "7E8"],
            &["uds-data", "F187", "--request", "07E0", "--response", "7E8"],
            &["uds-data", "F187", "--request", "FFF", "--response", "7E8"],
            &[
                "uds-data",
                "F187",
                "--request",
                "FFFFFFFF",
                "--response",
                "7E8",
            ],
            &[
                "uds-data",
                "F187",
                "--mask",
                "FF",
                "--request",
                "7E0",
                "--response",
                "7E8",
            ],
            &["uds-dtcs", "02", "--request", "7E0", "--response", "7E8"],
            &[
                "uds-dtcs",
                "--mask",
                "1FF",
                "--request",
                "7E0",
                "--response",
                "7E8",
            ],
            &["values"],
            &["values", "defs.json"],
            &["values", "defs.json", "A", "--unit", "battery"],
            &["values", "defs.json", "A", "A"],
            &["values", "defs.json", "A", "--model-year", "19"],
            &["values", "defs.json", "A", "--model-year", "soon"],
            &["values", "defs.json", "A", "--request", "7E0"],
        ];
        for words in bad {
            // The adapter command takes no protocol, so it is not given one here.
            let error = if words.first() == Some(&"adapter") {
                parse_words(words).unwrap_err()
            } else {
                parse_words(&with_protocol(words)).unwrap_err()
            };
            assert_eq!(error.kind, Kind::Usage, "{words:?}");
            assert_eq!(error.exit_code(), 2);
        }
    }

    #[test]
    fn refuses_repeated_options_and_flags() {
        for (repeated, value) in [
            ("--port", Some("/dev/x")),
            ("--baud", Some("115200")),
            ("--protocol", Some("hs-can-500")),
            ("--timeout", Some("100")),
            ("--interval", Some("100")),
            ("--request", Some("7E0")),
            ("--response", Some("7E8")),
            ("--mask", Some("FF")),
            ("--json", None),
            ("--show-identifiers", None),
        ] {
            let mut words = vec!["uds-dtcs"];
            for _ in 0..2 {
                words.push(repeated);
                words.extend(value);
            }
            let error = parse_words(&words).unwrap_err();
            assert_eq!(
                error.message,
                format!("{repeated} is given twice"),
                "{repeated}"
            );
        }
        for repeated in ["--unit", "--model-year"] {
            let error =
                parse_words(&["values", "f", repeated, "2019", repeated, "2019"]).unwrap_err();
            assert_eq!(error.message, format!("{repeated} is given twice"));
        }
    }

    #[test]
    fn help_wins_wherever_it_stands_and_prints_every_command() {
        for words in [
            &["--help"][..],
            &["-h"],
            &["obd-data", "--help"],
            &["nonsense", "-h"],
        ] {
            assert_eq!(command(words), Command::Help);
        }
        for name in [
            "adapter",
            "obd-pids",
            "obd-data",
            "obd-codes",
            "obd-info",
            "uds-data",
            "uds-dtcs",
            "values",
        ] {
            assert!(USAGE.contains(&format!("\n  {name} ")), "{name}");
        }
        for option in OPTIONS.iter().chain(&["--json", "--show-identifiers"]) {
            assert!(USAGE.contains(&format!("\n  {option} ")), "{option}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_unicode_is_refused_without_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let error = parse([
            OsString::from("adapter"),
            OsString::from_vec(vec![0xFF, 0xFE]),
        ])
        .unwrap_err();
        assert_eq!(error.kind, Kind::Usage);
        assert!(error.message.contains("not Unicode"));
    }

    #[test]
    fn the_session_log_is_chosen_by_two_options_that_exclude_each_other() {
        assert_eq!(
            parse_words(&["adapter"]).unwrap().session_log,
            Choice::Unset
        );
        assert_eq!(
            parse_words(&["adapter", "--no-session-log"])
                .unwrap()
                .session_log,
            Choice::Off
        );
        assert_eq!(
            parse_words(&with_protocol(&["obd-pids", "--session-log", "local/x"]))
                .unwrap()
                .session_log,
            Choice::Directory("local/x".into())
        );
        for (words, said) in [
            (
                &["adapter", "--session-log", "x", "--no-session-log"][..],
                "are given together",
            ),
            (
                &["adapter", "--no-session-log", "--no-session-log"],
                "given twice",
            ),
            (
                &["adapter", "--session-log", "x", "--session-log", "y"],
                "given twice",
            ),
            (&["adapter", "--session-log"], "needs a value"),
            (&["adapter", "--session-log", ""], "takes a directory"),
        ] {
            let error = parse_words(words).unwrap_err();
            assert_eq!(error.kind, Kind::Usage, "{words:?}");
            assert!(error.message.contains(said), "{words:?}: {}", error.message);
        }
    }

    #[test]
    fn watch_takes_a_port_of_the_loopback_address_and_the_place_of_the_log() {
        let watch = parse_words(&["watch"]).unwrap();
        assert_eq!(watch.command, Command::Watch { port: 7837 });
        assert_eq!(watch.session_log, Choice::Unset);
        let watch = parse_words(&[
            "watch",
            "--listen",
            "127.0.0.1:8080",
            "--session-log",
            "/tmp/x",
        ])
        .unwrap();
        assert_eq!(watch.command, Command::Watch { port: 8080 });
        assert_eq!(watch.session_log, Choice::Directory("/tmp/x".into()));
        assert_eq!(
            command(&["watch", "--listen", "127.0.0.1:0"]),
            Command::Watch { port: 0 }
        );
        assert_eq!(
            command(&["watch", "--listen", "127.0.0.1:65535"]),
            Command::Watch { port: 65535 }
        );
    }

    #[test]
    fn watch_refuses_every_address_but_the_loopback_address() {
        for address in [
            "0.0.0.0:7837",
            "localhost:7837",
            "[::1]:7837",
            "::1",
            "192.168.1.10:7837",
            "127.0.0.2:7837",
            "127.0.0.1",
            "127.0.0.1:",
            "127.0.0.1:65536",
            "127.0.0.1:-1",
            "127.0.0.1:+80",
            "127.0.0.1:80 ",
            "127.0.0.1:8a",
            "127.0.0.1:7837:1",
            "7837",
            ":7837",
            "",
        ] {
            let error = parse_words(&["watch", "--listen", address]).unwrap_err();
            assert_eq!(error.kind, Kind::Usage, "{address}");
            assert!(
                error
                    .message
                    .contains("--listen takes 127.0.0.1 and a port"),
                "{address}: {}",
                error.message
            );
            assert!(error.message.contains("on no other"), "{address}");
        }
    }

    #[test]
    fn watch_takes_nothing_that_belongs_to_an_adapter_or_a_report() {
        for (words, option) in [
            (&["watch", "--port", "/dev/x"][..], "--port"),
            (&["watch", "--baud", "9600"], "--baud"),
            (&["watch", "--protocol", "hs-can-500"], "--protocol"),
            (&["watch", "--timeout", "100"], "--timeout"),
            (&["watch", "--interval", "100"], "--interval"),
            (&["watch", "--request", "7E0"], "--request"),
            (&["watch", "--unit", "x"], "--unit"),
            (&["watch", "--json"], "--json"),
            (&["watch", "--show-identifiers"], "--show-identifiers"),
            (&["watch", "--no-session-log"], "--no-session-log"),
        ] {
            let error = parse_words(words).unwrap_err();
            assert_eq!(error.kind, Kind::Usage, "{words:?}");
            assert!(
                error
                    .message
                    .contains(&format!("{option} does not apply to watch")),
                "{words:?}: {}",
                error.message
            );
        }
        let error = parse_words(&["watch", "now"]).unwrap_err();
        assert!(error
            .message
            .contains("unexpected argument `now` after watch"));
        // And --listen belongs to nothing else.
        for words in [
            &["adapter", "--listen", "127.0.0.1:7837"][..],
            &[
                "obd-pids",
                "--protocol",
                "hs-can-500",
                "--listen",
                "127.0.0.1:7837",
            ],
        ] {
            let error = parse_words(words).unwrap_err();
            assert!(
                error.message.contains("--listen does not apply to"),
                "{words:?}"
            );
        }
    }

    #[test]
    fn every_command_and_option_is_in_the_usage_text() {
        for option in OPTIONS {
            assert!(USAGE.contains(&format!("\n  {option} ")), "{option}");
        }
        for flag in ["--json", "--show-identifiers", "--no-session-log", "--help"] {
            assert!(USAGE.contains(&format!("\n  {flag} ")), "{flag}");
        }
        for flag in LISTEN_FLAGS {
            assert!(USAGE.contains(&format!("\n  {flag} ")), "{flag}");
        }
        for name in [
            "adapter",
            "obd-pids",
            "obd-data",
            "obd-codes",
            "obd-info",
            "uds-data",
            "uds-dtcs",
            "values",
            "listen",
            "raw-read",
            "watch",
        ] {
            assert!(USAGE.contains(&format!("\n  {name} ")), "{name}");
        }
        // No line of the usage text is longer than a terminal is wide.
        for line in USAGE.lines() {
            assert!(line.len() <= 92, "{line}");
        }
    }
}
