//! Converts an OBDb signalset (<https://github.com/OBDb>) into obdkit definitions.
//!
//! The signalset schema is OBDb's `signals.json` (in the `.schemas` repository), and the
//! decoding rules follow the reference decoder published beside it. The importer is
//! strict. Every field of the schema is either understood, deliberately ignored because it
//! does not change what a value means, or a reason to leave the command or signal out and
//! say so in the [`ImportReport`]. A field the importer has never heard of is such a
//! reason too. Nothing that needs a write-class service is ever imported.

use crate::error::DefinitionError;
use crate::model::{
    is_date, BitField, BusProtocol, ByteOrder, ControlUnit, Definitions, Interpretation, Label,
    ModelYears, Provenance, Request, RequestError, Source, ValueDefinition, Verification,
    MAX_BIT_LENGTH,
};
use crate::{address, hex, service, strict_json, text};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The key of the OBDb source in an imported file.
const SOURCE_KEY: &str = "obdb";

/// Where a signalset was taken from. All of it ends up in the imported file's provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    /// What the signalset covers, for example `OBDb Volkswagen-e-Golf`.
    pub name: String,
    /// The URL the signalset was fetched from, with the commit if it is known.
    pub reference: String,
    /// The licence of the repository the signalset came from.
    pub licence: String,
    /// The day it was fetched, `YYYY-MM-DD`.
    pub retrieved: String,
}

/// The result of an import.
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    pub definitions: Definitions,
    pub report: ImportReport,
}

/// What an import left out, and why.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportReport {
    /// Commands in the signalset.
    pub commands: usize,
    /// Values imported.
    pub values: usize,
    pub skipped: Vec<Skipped>,
}

/// A command, signal or computed signal that was not imported.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    /// Which one: `command 710.77A.222A07`, `signal SOME_ID`, `synthetic SOME_ID`.
    pub item: String,
    pub reason: SkipReason,
}

/// Why something was not imported.
#[derive(Debug, Clone, PartialEq)]
pub enum SkipReason {
    /// The command uses a service that is not on the read-only list.
    NotReadOnly { service: u8 },
    /// The command needs a control unit to be put into another diagnostic session, which
    /// is done with a service that is not read-only.
    NeedsDiagnosticSession,
    /// The command uses a read-only service whose layout the signalset schema does not
    /// define.
    UnsupportedService(String),
    /// The command uses an extended address.
    ExtendedAddressing,
    /// The command is not for CAN with 11-bit identifiers.
    UnsupportedBus(String),
    /// The command's identifiers are not ones a single control unit can be addressed on:
    /// outside 700 to 7FF, the functional address 7DF, or the same for request and answer.
    NotAControlUnitAddress(String),
    /// The command or signal has a field this importer does not know.
    UnknownField(String),
    /// The signal's unit says it is not a number (`ascii`, `hex`).
    NotANumber(String),
    /// The signal's unit is not in the schema this importer was written against.
    UnknownUnit(String),
    /// The signal is an enumeration that also carries scaling, a sign, a byte order or
    /// "no value" bounds. The reference decoder ignores those on an enumeration, so the
    /// intent is unclear.
    AmbiguousEnumeration,
    /// The signal asks for least-significant-byte-first on a field that is not whole bytes.
    UnalignedByteSwap,
    /// The command's model year filter has the same year as `from` and `to`, which the
    /// reference decoder reads as every year.
    AmbiguousModelYears,
    /// A signal with this identifier was already imported from an earlier command. The
    /// first one is kept.
    DuplicateId,
    /// A signal computed from other signals. Only signals read from an answer are imported.
    Computed,
    /// A string or field name of the command or signal holds a character that a
    /// definitions file may not hold there. `field` is the path to it.
    UnsafeCharacter { field: String, character: char },
    /// The command's answers come from an identifier that a control unit with another
    /// request identifier, imported from an earlier command, already answers from. The
    /// first one is kept.
    SharedResponseId { response_id: u16, request_id: u16 },
    /// The entry does not follow the schema.
    Malformed(String),
}

impl SkipReason {
    /// Whether the entry was left out because reading it would need a service that can
    /// change a control unit.
    pub fn is_write_capable(&self) -> bool {
        matches!(
            self,
            SkipReason::NotReadOnly { .. } | SkipReason::NeedsDiagnosticSession
        )
    }
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkipReason::NotReadOnly { service } => {
                write!(f, "service 0x{service:02X} is not on the read-only list")
            }
            SkipReason::NeedsDiagnosticSession => {
                write!(
                    f,
                    "needs a diagnostic session change, which is not read-only"
                )
            }
            SkipReason::UnsupportedService(service) => {
                write!(f, "service {service} has no layout in the signalset schema")
            }
            SkipReason::ExtendedAddressing => write!(f, "uses extended addressing"),
            SkipReason::UnsupportedBus(what) => {
                write!(f, "not CAN with 11-bit identifiers ({what})")
            }
            SkipReason::NotAControlUnitAddress(problem) => {
                write!(f, "not the address of one control unit: {problem}")
            }
            SkipReason::UnknownField(field) => write!(f, "unknown field `{field}`"),
            SkipReason::NotANumber(unit) => write!(f, "unit `{unit}` is not a number"),
            SkipReason::UnknownUnit(unit) => write!(f, "unknown unit `{unit}`"),
            SkipReason::AmbiguousEnumeration => {
                write!(
                    f,
                    "an enumeration with scaling, sign, byte order or null bounds"
                )
            }
            SkipReason::UnalignedByteSwap => {
                write!(
                    f,
                    "least-significant-byte-first on a field that is not whole bytes"
                )
            }
            SkipReason::AmbiguousModelYears => {
                write!(f, "model year filter with `from` equal to `to`")
            }
            SkipReason::DuplicateId => write!(f, "a signal with this id was already imported"),
            SkipReason::Computed => write!(f, "computed from other signals"),
            SkipReason::UnsafeCharacter { field, character } => {
                write!(f, "`{field}` {}", holds(*character))
            }
            SkipReason::SharedResponseId {
                response_id,
                request_id,
            } => write!(
                f,
                "answers from {response_id:03X}, as the control unit at {request_id:03X} \
                 that was already imported does"
            ),
            SkipReason::Malformed(problem) => write!(f, "does not follow the schema: {problem}"),
        }
    }
}

impl ImportReport {
    /// The entries left out because they need a service that can change a control unit.
    pub fn write_capable(&self) -> impl Iterator<Item = &Skipped> {
        self.skipped
            .iter()
            .filter(|skipped| skipped.reason.is_write_capable())
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} values imported from {} commands, {} entries skipped",
            self.values,
            self.commands,
            self.skipped.len()
        )?;
        for skipped in &self.skipped {
            writeln!(f, "skipped {}: {}", skipped.item, skipped.reason)?;
        }
        Ok(())
    }
}

/// Why a signalset could not be imported at all.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportError {
    /// The text is not JSON.
    Json(String),
    /// The JSON is not shaped like a signalset.
    NotASignalset(String),
    /// The origin is incomplete, or the result failed the checks every definitions file
    /// has to pass.
    Invalid(DefinitionError),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Json(message) => write!(f, "not JSON: {message}"),
            ImportError::NotASignalset(problem) => write!(f, "not an OBDb signalset: {problem}"),
            ImportError::Invalid(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ImportError {}

const TOP_LEVEL_FIELDS: &[&str] = &[
    "notice",
    "ecu",
    "diagnosticLevel",
    "commands",
    "signalGroups",
    "synthetics",
];
const ECU_FIELDS: &[&str] = &["hdr", "eax", "rax", "filter", "type"];
const COMMAND_FIELDS: &[&str] = &[
    "hdr",
    "rax",
    "eax",
    "pri",
    "tst",
    "tmo",
    "fcm1",
    "dbg",
    "din",
    "dout",
    "cmd",
    "freq",
    "baud",
    "init",
    "proto",
    "filter",
    "dbgfilter",
    "signals",
];
const SIGNAL_FIELDS: &[&str] = &[
    "id",
    "name",
    "hidden",
    "description",
    "fmt",
    "path",
    "suggestedMetric",
];
const FORMAT_FIELDS: &[&str] = &[
    "bix", "len", "blsb", "sign", "min", "max", "add", "mul", "div", "unit", "nullmin", "nullmax",
    "omin", "omax", "oval", "map",
];
const FILTER_FIELDS: &[&str] = &["from", "to", "years"];

/// The schema's units that are numbers. `ascii` and `hex` are the two that are not.
const NUMERIC_UNITS: &[&str] = &[
    "ampereHours",
    "amps",
    "bars",
    "celsius",
    "centimeters",
    "coulombs",
    "degrees",
    "fahrenheit",
    "feet",
    "framesPerSecond",
    "gallons",
    "gallonsPerHour",
    "gigahertz",
    "gramsPerLiter",
    "gramsPerSecond",
    "gravity",
    "hertz",
    "hours",
    "inches",
    "inchPound",
    "joules",
    "kelvin",
    "kiloampereHours",
    "kiloamps",
    "kilogramsPerHour",
    "kilohertz",
    "kilojoules",
    "kilometers",
    "kilometersPerHour",
    "kiloohms",
    "kilopascal",
    "kilovolts",
    "kilowattHours",
    "kilowattHoursPer100Kilometers",
    "kilowattHoursPer100Miles",
    "kilowatts",
    "liters",
    "litersPerHour",
    "megahertz",
    "megaohms",
    "meters",
    "metersPerSecond",
    "metersPerSecondSquared",
    "microhertz",
    "microohms",
    "miles",
    "milesPerKilowattHour",
    "milesPerHour",
    "milliampereHours",
    "milliamps",
    "milligramsPerDeciliter",
    "milligramsPerStroke",
    "millihertz",
    "millimeters",
    "milliohms",
    "milliseconds",
    "millivolts",
    "milliwatts",
    "minutes",
    "nanohertz",
    "newtonMeters",
    "normal",
    "noyes",
    "offon",
    "ohms",
    "onoff",
    "percent",
    "poundFoot",
    "psi",
    "radians",
    "rpm",
    "scalar",
    "seconds",
    "terahertz",
    "unknown",
    "volts",
    "watts",
    "yards",
    "yesno",
];
const TEXT_UNITS: &[&str] = &["ascii", "hex"];

/// Converts the signalset in `json` into definitions whose every entry names `origin` as
/// its source and is marked unverified.
pub fn import(json: &str, origin: &Origin) -> Result<Import, ImportError> {
    strict_json::check_no_duplicate_keys(json).map_err(ImportError::Json)?;
    let root: Value =
        serde_json::from_str(json).map_err(|error| ImportError::Json(error.to_string()))?;
    let root = root
        .as_object()
        .ok_or_else(|| ImportError::NotASignalset("the top level is not an object".into()))?;
    if let Some(character) = root.keys().find_map(|key| text::refused_in_identifier(key)) {
        return Err(ImportError::NotASignalset(format!(
            "a top-level field name {}",
            holds(character)
        )));
    }
    if let Some(field) = unknown_field(root, TOP_LEVEL_FIELDS) {
        return Err(ImportError::NotASignalset(format!(
            "unknown top-level field `{field}`"
        )));
    }
    let commands = root
        .get("commands")
        .and_then(Value::as_array)
        .ok_or_else(|| ImportError::NotASignalset("there is no `commands` list".into()))?;
    let names = unit_names(root.get("ecu"))?;
    // A diagnostic level for the whole vehicle means every command expects a session
    // change first.
    let session_for_all = root.contains_key("diagnosticLevel");

    for (field, value) in [
        ("name", &origin.name),
        ("reference", &origin.reference),
        ("licence", &origin.licence),
        ("retrieved", &origin.retrieved),
    ] {
        let character = if field == "retrieved" {
            text::refused_in_identifier(value)
        } else {
            text::refused_character(value)
        };
        if let Some(character) = character {
            return Err(ImportError::Invalid(DefinitionError::UnsafeCharacter {
                entry: format!("source `{SOURCE_KEY}`"),
                field: field.into(),
                character,
            }));
        }
    }
    if !is_date(&origin.retrieved) {
        return Err(ImportError::Invalid(DefinitionError::Invalid {
            entry: format!("source `{SOURCE_KEY}`"),
            problem: format!(
                "`retrieved` is `{}`, expected a date as YYYY-MM-DD",
                origin.retrieved
            ),
        }));
    }
    let mut definitions = Definitions::new(&origin.name);
    definitions.sources.insert(
        SOURCE_KEY.into(),
        Source {
            name: origin.name.clone(),
            reference: origin.reference.clone(),
            licence: origin.licence.clone(),
            retrieved: origin.retrieved.clone(),
            note: Some(
                "Converted from an OBDb signalset by obdkit-defs. Entries the converter left \
                 out are listed in its report, not here."
                    .into(),
            ),
        },
    );
    let provenance = Provenance {
        source: SOURCE_KEY.into(),
        verification: Verification::Unverified,
        note: None,
    };

    let mut report = ImportReport {
        commands: commands.len(),
        ..ImportReport::default()
    };
    let mut seen_ids = BTreeSet::new();
    let mut units: BTreeMap<(u16, Option<u16>), ControlUnit> = BTreeMap::new();

    for (index, command) in commands.iter().enumerate() {
        let item = command_label(command, index);
        let command = match read_command(command, session_for_all) {
            Ok(command) => command,
            Err(reason) => {
                report.skipped.push(Skipped { item, reason });
                continue;
            }
        };
        let unit_id = match command.response_id {
            Some(response) => format!("{:03X}-{response:03X}", command.request_id),
            None => format!("{:03X}", command.request_id),
        };
        // Two control units that answer from one identifier cannot be told apart by their
        // answers, and a definitions file with both is refused. The first is kept.
        let earlier = units.keys().find(|(request_id, response_id)| {
            response_id.is_some()
                && *response_id == command.response_id
                && *request_id != command.request_id
        });
        if let (Some((request_id, _)), Some(response_id)) = (earlier, command.response_id) {
            report.skipped.push(Skipped {
                item,
                reason: SkipReason::SharedResponseId {
                    response_id,
                    request_id: *request_id,
                },
            });
            continue;
        }
        for (index, signal) in command.signals.iter().enumerate() {
            let item = match signal.get("id").and_then(Value::as_str) {
                Some(id) if text::refused_in_identifier(id).is_none() => format!("signal {id}"),
                _ => format!("{item} signal number {}", index + 1),
            };
            let signal = match read_signal(signal) {
                Ok(signal) => signal,
                Err(reason) => {
                    report.skipped.push(Skipped { item, reason });
                    continue;
                }
            };
            if !seen_ids.insert(signal.id.clone()) {
                report.skipped.push(Skipped {
                    item,
                    reason: SkipReason::DuplicateId,
                });
                continue;
            }
            units
                .entry((command.request_id, command.response_id))
                .or_insert_with(|| ControlUnit {
                    id: unit_id.clone(),
                    name: names
                        .name(command.request_id, command.response_id)
                        .unwrap_or_else(|| format!("Control unit {:03X}", command.request_id)),
                    protocol: BusProtocol::Iso15765Can11Bit,
                    bit_rate: None,
                    request_id: command.request_id,
                    response_id: command.response_id,
                    provenance: provenance.clone(),
                });
            definitions.values.push(ValueDefinition {
                id: signal.id,
                name: signal.name,
                description: signal.description,
                control_unit: unit_id.clone(),
                request: command.request.clone(),
                model_years: command.model_years.clone(),
                bits: signal.bits,
                interpretation: signal.interpretation,
                provenance: provenance.clone(),
            });
        }
    }
    definitions.control_units = units.into_values().collect();
    report.values = definitions.values.len();

    if let Some(synthetics) = root.get("synthetics").and_then(Value::as_array) {
        for (index, synthetic) in synthetics.iter().enumerate() {
            let item = match synthetic.get("id").and_then(Value::as_str) {
                Some(id) if text::refused_in_identifier(id).is_none() => {
                    format!("synthetic {id}")
                }
                _ => format!("synthetic number {}", index + 1),
            };
            report.skipped.push(Skipped {
                item,
                reason: SkipReason::Computed,
            });
        }
    }

    definitions.validate().map_err(ImportError::Invalid)?;
    Ok(Import {
        definitions,
        report,
    })
}

fn unknown_field<'a>(object: &'a Map<String, Value>, known: &[&str]) -> Option<&'a str> {
    object
        .keys()
        .map(String::as_str)
        .find(|key| !known.contains(key))
}

/// What an error or a skip reason says about a character that is refused where it is.
fn holds(character: char) -> String {
    format!(
        "holds the character U+{:04X}, which is not allowed there",
        u32::from(character)
    )
}

/// Whether the string at `path` in a command, a signal or an `ecu` entry is text for
/// people: a name, a description, a label of a `map`, the kind of a control unit. Every
/// other string is an identifier or is read as something else.
fn is_free_text(path: &[String]) -> bool {
    let step = |back: usize| {
        path.len()
            .checked_sub(back)
            .map(|index| path[index].as_str())
    };
    matches!(step(1), Some("name" | "description" | "value" | "type")) || step(2) == Some("map")
}

/// A name for a command in the report, built from whatever of it can be read. A command
/// whose name would hold a character that an identifier may not hold is named by its
/// position.
fn command_label(command: &Value, index: usize) -> String {
    let numbered = format!("command number {}", index + 1);
    let field = |field: &str| command.get(field).and_then(Value::as_str);
    let Some(hdr) = field("hdr") else {
        return numbered;
    };
    let mut label = format!("command {hdr}");
    if let Some(rax) = field("rax") {
        label.push_str(&format!(".{rax}"));
    }
    if let Some(cmd) = command.get("cmd").and_then(Value::as_object) {
        for (service, parameter) in cmd {
            label.push_str(&format!(".{service}{}", parameter.as_str().unwrap_or("?")));
        }
    }
    if text::refused_in_identifier(&label).is_some() {
        return numbered;
    }
    label
}

/// Reads a `cmd` key as a service even when it is not written as the schema asks: with
/// spaces around it, with a `0x` prefix, or as a single digit.
fn loose_service(key: &str) -> Option<u8> {
    let digits = key.trim();
    let digits = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .unwrap_or(digits);
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(digits, 16).ok()
}

struct Command<'a> {
    request_id: u16,
    response_id: Option<u16>,
    request: Request,
    model_years: Option<ModelYears>,
    signals: &'a [Value],
}

fn malformed(problem: impl Into<String>) -> SkipReason {
    SkipReason::Malformed(problem.into())
}

fn read_command(command: &Value, session_for_all: bool) -> Result<Command<'_>, SkipReason> {
    let command = command
        .as_object()
        .ok_or_else(|| malformed("the command is not an object"))?;

    // Anything that would write is reported as that, whatever else is wrong with the
    // command. So every service is looked at before any other check, and read loosely:
    // a key that is not two hexadecimal digits is malformed, but if it can be read as a
    // service that writes it is reported as one.
    let cmd = command.get("cmd").and_then(Value::as_object);
    for key in cmd.into_iter().flat_map(|cmd| cmd.keys()) {
        if let Some(service) = loose_service(key) {
            if !service::is_read_only(service) {
                return Err(SkipReason::NotReadOnly { service });
            }
        }
    }
    if session_for_all || command.contains_key("din") || command.contains_key("dout") {
        return Err(SkipReason::NeedsDiagnosticSession);
    }

    // Before any check whose reason would repeat text from the command. The signals are
    // looked at one by one, so that one of them does not take the others with it.
    if let Some(found) = text::find_in_fields(command, |field| field != "signals", &is_free_text) {
        return Err(SkipReason::UnsafeCharacter {
            field: found.field,
            character: found.character,
        });
    }
    if let Some(field) = unknown_field(command, COMMAND_FIELDS) {
        return Err(SkipReason::UnknownField(field.into()));
    }
    let cmd = cmd.ok_or_else(|| malformed("`cmd` is not an object"))?;
    let mut services = Vec::new();
    for (key, parameter) in cmd {
        let service = hex::parse_fixed(key, 2)
            .ok_or_else(|| malformed(format!("service `{key}` is not two hexadecimal digits")))?
            as u8;
        services.push((key, service, parameter));
    }
    let [(key, service, parameter)] = services[..] else {
        return Err(malformed("`cmd` does not name exactly one service"));
    };
    // The schema defines these three and the length of the identifier each takes.
    let digits = match service {
        0x01 | 0x21 => 2,
        0x22 => 4,
        _ => return Err(SkipReason::UnsupportedService(key.clone())),
    };
    let identifier = parameter
        .as_str()
        .filter(|text| text.len() == digits)
        .and_then(hex::parse_bytes)
        .ok_or_else(|| {
            malformed(format!(
                "the identifier for service {key} is not {digits} hexadecimal digits"
            ))
        })?;
    let request = Request::new(service, &identifier).map_err(|error| match error {
        RequestError::NotReadOnly { service } => SkipReason::NotReadOnly { service },
        other => malformed(other.to_string()),
    })?;

    if command.contains_key("eax") {
        return Err(SkipReason::ExtendedAddressing);
    }
    for field in ["pri", "tst", "baud", "init"] {
        if command.contains_key(field) {
            return Err(SkipReason::UnsupportedBus(format!("has `{field}`")));
        }
    }
    if let Some(proto) = command.get("proto") {
        if proto.as_str() != Some("15765-4-11bit") {
            return Err(SkipReason::UnsupportedBus(format!("proto {proto}")));
        }
    }
    let hdr = command
        .get("hdr")
        .and_then(Value::as_str)
        .ok_or_else(|| malformed("`hdr` is not a string"))?;
    let request_id = match hdr.len() {
        3 => hex::can_id::parse(hdr)
            .ok_or_else(|| malformed(format!("`hdr` {hdr} is not an 11-bit identifier")))?,
        4 if hex::parse_fixed(hdr, 4).is_some() => {
            return Err(SkipReason::UnsupportedBus(format!("hdr {hdr}")))
        }
        _ => {
            return Err(malformed(format!(
                "`hdr` {hdr} is not 3 or 4 hexadecimal digits"
            )))
        }
    };
    let response_id = match command.get("rax") {
        None => None,
        Some(rax) => Some(
            rax.as_str()
                .and_then(hex::can_id::parse)
                .ok_or_else(|| malformed(format!("`rax` {rax} is not an 11-bit identifier")))?,
        ),
    };
    if let Err(error) = address::check(request_id, response_id) {
        return Err(SkipReason::NotAControlUnitAddress(error.to_string()));
    }

    let model_years = match command.get("filter") {
        None => None,
        Some(filter) => read_filter(filter)?,
    };
    let signals = command
        .get("signals")
        .and_then(Value::as_array)
        .filter(|signals| !signals.is_empty())
        .ok_or_else(|| malformed("`signals` is not a list with at least one signal"))?;

    Ok(Command {
        request_id,
        response_id,
        request,
        model_years,
        signals,
    })
}

fn read_filter(filter: &Value) -> Result<Option<ModelYears>, SkipReason> {
    let filter = filter
        .as_object()
        .ok_or_else(|| malformed("`filter` is not an object"))?;
    if let Some(field) = unknown_field(filter, FILTER_FIELDS) {
        return Err(SkipReason::UnknownField(format!("filter.{field}")));
    }
    // An empty filter is no filter.
    if filter.is_empty() {
        return Ok(None);
    }
    let year = |value: &Value| {
        value
            .as_u64()
            .and_then(|year| u16::try_from(year).ok())
            .ok_or_else(|| malformed(format!("{value} is not a model year")))
    };
    let from = filter.get("from").map(year).transpose()?;
    let to = filter.get("to").map(year).transpose()?;
    let years = match filter.get("years") {
        None => BTreeSet::new(),
        Some(years) => years
            .as_array()
            .ok_or_else(|| malformed("`filter.years` is not a list"))?
            .iter()
            .map(year)
            .collect::<Result<BTreeSet<u16>, SkipReason>>()?,
    };
    if from.is_some() && from == to {
        return Err(SkipReason::AmbiguousModelYears);
    }
    if from.is_none() && to.is_none() && years.is_empty() {
        return Err(malformed("`filter` includes no year"));
    }
    Ok(Some(ModelYears { from, to, years }))
}

struct Signal {
    id: String,
    name: String,
    description: Option<String>,
    bits: BitField,
    interpretation: Interpretation,
}

fn read_signal(signal: &Value) -> Result<Signal, SkipReason> {
    let signal = signal
        .as_object()
        .ok_or_else(|| malformed("the signal is not an object"))?;
    // Before any check whose reason would repeat text from the signal.
    if let Some(found) = text::find_in_fields(signal, |_| true, &is_free_text) {
        return Err(SkipReason::UnsafeCharacter {
            field: found.field,
            character: found.character,
        });
    }
    if let Some(field) = unknown_field(signal, SIGNAL_FIELDS) {
        return Err(SkipReason::UnknownField(field.into()));
    }
    let text = |field: &str| {
        signal
            .get(field)
            .and_then(Value::as_str)
            .filter(|field| !text::is_blank(field))
            .map(str::to_owned)
            .ok_or_else(|| malformed(format!("`{field}` is not a string with text in it")))
    };
    let id = text("id")?;
    let name = text("name")?;
    let description = match signal.get("description") {
        None => None,
        Some(description) => Some(
            description
                .as_str()
                .ok_or_else(|| malformed("`description` is not a string"))?
                .to_owned(),
        ),
    };
    let fmt = signal
        .get("fmt")
        .and_then(Value::as_object)
        .ok_or_else(|| malformed("`fmt` is not an object"))?;
    if let Some(field) = unknown_field(fmt, FORMAT_FIELDS) {
        return Err(SkipReason::UnknownField(format!("fmt.{field}")));
    }

    let whole = |field: &str| -> Result<Option<u32>, SkipReason> {
        match fmt.get(field) {
            None => Ok(None),
            Some(value) => value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .map(Some)
                .ok_or_else(|| malformed(format!("`{field}` {value} is not a whole number"))),
        }
    };
    let flag = |field: &str| -> Result<bool, SkipReason> {
        match fmt.get(field) {
            None => Ok(false),
            Some(value) => value
                .as_bool()
                .ok_or_else(|| malformed(format!("`{field}` {value} is not true or false"))),
        }
    };
    let number = |field: &str| -> Result<Option<f64>, SkipReason> {
        match fmt.get(field) {
            None => Ok(None),
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite())
                .map(Some)
                .ok_or_else(|| malformed(format!("`{field}` {value} is not a number"))),
        }
    };

    let length = whole("len")?.ok_or_else(|| malformed("`len` is missing"))?;
    if length == 0 || length > MAX_BIT_LENGTH {
        return Err(malformed(format!(
            "`len` {length} is not 1 to {MAX_BIT_LENGTH}"
        )));
    }
    let offset = whole("bix")?.unwrap_or(0);
    if offset.checked_add(length).is_none() {
        return Err(malformed(format!("`bix` {offset} is too large")));
    }
    let least_significant_byte_first = flag("blsb")?;
    let signed = flag("sign")?;

    if let Some(map) = fmt.get("map") {
        let scaling = ["mul", "div", "add", "nullmin", "nullmax"];
        if signed || least_significant_byte_first || scaling.iter().any(|f| fmt.contains_key(*f)) {
            return Err(SkipReason::AmbiguousEnumeration);
        }
        return Ok(Signal {
            id,
            name,
            description,
            bits: BitField {
                offset,
                length,
                signed: false,
                byte_order: ByteOrder::Big,
            },
            interpretation: Interpretation::Enumeration {
                labels: read_map(map, length)?,
            },
        });
    }

    let unit = fmt
        .get("unit")
        .ok_or_else(|| malformed("`unit` is missing"))?
        .as_str()
        .ok_or_else(|| malformed("`unit` is not a string"))?;
    if TEXT_UNITS.contains(&unit) {
        return Err(SkipReason::NotANumber(unit.into()));
    }
    if !NUMERIC_UNITS.contains(&unit) {
        return Err(SkipReason::UnknownUnit(unit.into()));
    }
    let max = number("max")?.ok_or_else(|| malformed("`max` is missing"))?;
    let min = number("min")?.unwrap_or(0.0);
    let div = number("div")?.unwrap_or(1.0);
    if div == 0.0 {
        return Err(malformed("`div` is zero"));
    }
    // The reference decoder swaps bytes only for fields longer than a byte.
    let byte_order = if least_significant_byte_first && length > 8 {
        if offset % 8 != 0 || length % 8 != 0 {
            return Err(SkipReason::UnalignedByteSwap);
        }
        ByteOrder::Little
    } else {
        ByteOrder::Big
    };
    // The reference decoder applies the range only when `max` is above `min`, and `min`
    // is zero when the signal does not give one.
    let (min, max) = if max > min {
        (Some(min), Some(max))
    } else {
        (None, None)
    };
    Ok(Signal {
        id,
        name,
        description,
        bits: BitField {
            offset,
            length,
            signed,
            byte_order,
        },
        interpretation: Interpretation::Scaled {
            mul: number("mul")?.unwrap_or(1.0),
            div,
            add: number("add")?.unwrap_or(0.0),
            unit: unit.into(),
            min,
            max,
            not_available_at_or_below: number("nullmin")?,
            not_available_at_or_above: number("nullmax")?,
        },
    })
}

fn read_map(map: &Value, length: u32) -> Result<BTreeMap<u64, Label>, SkipReason> {
    let map = map
        .as_object()
        .filter(|map| !map.is_empty())
        .ok_or_else(|| malformed("`map` is not an object with at least one entry"))?;
    let mut labels = BTreeMap::new();
    for (key, entry) in map {
        // The reference decoder looks the number up as decimal text, so `01` never matches.
        let raw = key
            .parse::<u64>()
            .ok()
            .filter(|raw| raw.to_string() == *key)
            .ok_or_else(|| malformed(format!("map key `{key}` is not a plain decimal number")))?;
        if length < 64 && raw >> length != 0 {
            return Err(malformed(format!(
                "map key {raw} does not fit in {length} bits"
            )));
        }
        let label = match entry {
            Value::String(label) => Label {
                label: label.clone(),
                description: None,
            },
            Value::Object(fields) => {
                if let Some(field) = unknown_field(fields, &["value", "description"]) {
                    return Err(SkipReason::UnknownField(format!("fmt.map.{key}.{field}")));
                }
                let text = |field: &str| fields.get(field).and_then(Value::as_str);
                Label {
                    label: text("value")
                        .ok_or_else(|| malformed(format!("map entry {key} has no `value`")))?
                        .to_owned(),
                    description: text("description").map(str::to_owned),
                }
            }
            _ => {
                return Err(malformed(format!(
                    "map entry {key} is not text or an object"
                )))
            }
        };
        if text::is_blank(&label.label) {
            return Err(malformed(format!("map entry {key} has an empty label")));
        }
        labels.insert(raw, label);
    }
    Ok(labels)
}

/// The names the signalset's `ecu` list gives to addresses.
struct UnitNames {
    /// Request identifier, response identifier if the entry gives one, kind of unit.
    entries: Vec<(u16, Option<u16>, String)>,
}

impl UnitNames {
    /// The kind of unit behind an address. An entry that names the response identifier
    /// wins over one that does not.
    fn name(&self, request_id: u16, response_id: Option<u16>) -> Option<String> {
        let matching = |with_response: bool| {
            self.entries
                .iter()
                .find(|(request, response, _)| {
                    *request == request_id
                        && if with_response {
                            response.is_some() && *response == response_id
                        } else {
                            response.is_none()
                        }
                })
                .map(|(_, _, kind)| kind.clone())
        };
        matching(true).or_else(|| matching(false))
    }
}

/// Reads the `ecu` list. Entries for an extended address, for a model year range or for
/// identifiers that are not 11-bit name nothing this importer brings in, so they are
/// passed over.
fn unit_names(ecu: Option<&Value>) -> Result<UnitNames, ImportError> {
    let mut entries = Vec::new();
    let Some(ecu) = ecu else {
        return Ok(UnitNames { entries });
    };
    let list = ecu
        .as_array()
        .ok_or_else(|| ImportError::NotASignalset("`ecu` is not a list".into()))?;
    for entry in list {
        let entry = entry
            .as_object()
            .ok_or_else(|| ImportError::NotASignalset("an `ecu` entry is not an object".into()))?;
        if let Some(found) = text::find_in_fields(entry, |_| true, &is_free_text) {
            return Err(ImportError::NotASignalset(format!(
                "`{}` of an `ecu` entry {}",
                found.field,
                holds(found.character)
            )));
        }
        if let Some(field) = unknown_field(entry, ECU_FIELDS) {
            return Err(ImportError::NotASignalset(format!(
                "unknown field `{field}` in an `ecu` entry"
            )));
        }
        let text = |field: &str| entry.get(field).and_then(Value::as_str);
        let (Some(hdr), Some(kind)) = (text("hdr"), text("type")) else {
            return Err(ImportError::NotASignalset(
                "an `ecu` entry lacks `hdr` or `type`".into(),
            ));
        };
        if entry.contains_key("eax") || entry.contains_key("filter") || text::is_blank(kind) {
            continue;
        }
        let Some(request_id) = hex::can_id::parse(hdr) else {
            continue;
        };
        let response_id = match entry.get("rax") {
            None => None,
            Some(rax) => match rax.as_str().and_then(hex::can_id::parse) {
                Some(id) => Some(id),
                None => continue,
            },
        };
        entries.push((request_id, response_id, kind.to_owned()));
    }
    Ok(UnitNames { entries })
}
