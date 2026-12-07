//! What a command found, and how it is printed: as text for people or as JSON.
//!
//! Everything that can hold a vehicle identification number or a serial number is printed
//! through a [`Privacy`]. A value read with a definition is always printed with the
//! source of the definition and whether it has been seen to hold on a vehicle.

use crate::commands::{failures, responders};
use crate::device::protocol_name;
use crate::failure::Failure;
use crate::privacy::Privacy;
use crate::reader::{Part, Reading, ValueError};
use obdkit_defs::{Decoded, Interpretation, Verification};
use obdkit_diag::obd::{pid_name, CodeKind, Ignition, MonitorStatus, Supported, Value};
use obdkit_diag::uds::DtcList;
use obdkit_diag::{Dtc, DtcStatus, NegativeResponseCode, Stray, UnitResult};
use obdkit_stn::{CanId, CanTarget, Identity, Protocol};
use serde_json::{json, Map, Value as Json};
use std::fmt::Write;

/// What a command found.
pub struct Report<'d> {
    /// The protocol the requests were sent on. `None` for a command that sends nothing to
    /// a vehicle.
    pub protocol: Option<Protocol>,
    pub body: Body<'d>,
    /// Messages that came back and were not taken as an answer.
    pub strays: Vec<Stray>,
    /// The failure that ended the command after part of the report was read. Only
    /// `values` reports what it read before such a failure; every other command fails
    /// without a report.
    pub stopped: Option<Failure>,
}

/// One information type of service 09.
pub enum InfoType<T> {
    /// No control unit lists it among its supported information types, so it was not
    /// asked for.
    NotSupported,
    /// It was asked for. `missing` are the control units that list it and did not answer.
    Asked {
        units: Vec<UnitResult<T>>,
        missing: Vec<CanId>,
    },
}

/// What a control unit that lists an information type and did not answer has instead.
const MISSING: &str = "no answer, though it lists the information type as supported";

/// The findings of each command.
pub enum Body<'d> {
    Adapter {
        identity: Identity,
        voltage: f32,
        protocol: String,
    },
    Pids(Vec<UnitResult<Supported>>),
    Data(Vec<(u8, Vec<UnitResult<obdkit_diag::obd::Reading>>)>),
    Codes {
        codes: Vec<(CodeKind, Vec<UnitResult<Vec<Dtc>>>)>,
        /// The kinds were named on the command line. A named kind that no control unit
        /// answers is a failed read.
        named: bool,
    },
    Info {
        /// The answers to the requests for supported information types.
        supported: Vec<UnitResult<Supported>>,
        vin: InfoType<String>,
        calibration_ids: InfoType<Vec<String>>,
        verification_numbers: InfoType<Vec<[u8; 4]>>,
        names: InfoType<String>,
    },
    UdsData {
        target: CanTarget,
        records: Vec<(u16, obdkit_diag::Result<Vec<u8>>)>,
    },
    UdsDtcs {
        target: CanTarget,
        mask: u8,
        list: DtcList,
    },
    Values(Vec<Reading<'d>>),
    /// What a listen heard.
    Listen(crate::listen::Heard),
    /// What a raw session read.
    RawRead(crate::rawread::RawReport),
    /// What a job of the write gate found.
    Write(crate::writes::WriteReport),
}

/// The eight status bits of a UDS trouble code, lowest bit first.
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

impl Report<'_> {
    /// How many reads failed, and how many there were. A request to the functional address
    /// counts one read per control unit that answered, or one failed read when none did.
    ///
    /// What is not supported is not a failed read: a control unit that answers a kind of
    /// trouble code with "service not supported", and an information type no control unit
    /// lists. A control unit that lists an information type and does not answer for it is
    /// a failed read.
    ///
    /// A kind of trouble code that no control unit answered is a failed read when the
    /// kind was named, and when no kind was answered at all. Silence does not say that
    /// the kind is not supported. When the three kinds were asked for because none was
    /// named, and another kind was answered, the silence is reported and not counted.
    pub fn failures(&self) -> (usize, usize) {
        let sum = |counts: Vec<(usize, usize)>| {
            counts
                .into_iter()
                .fold((0, 0), |(failed, total), (f, t)| (failed + f, total + t))
        };
        match &self.body {
            Body::Adapter { .. } | Body::UdsDtcs { .. } | Body::Listen(_) | Body::Write(_) => {
                (0, 1)
            }
            Body::RawRead(read) => read.failures(),
            Body::Pids(units) => failures(units),
            Body::Data(data) => sum(data.iter().map(|(_, units)| failures(units)).collect()),
            Body::Codes { codes, named } => {
                let answered = any_answered(codes);
                sum(codes
                    .iter()
                    .map(|(_, units)| {
                        if units.is_empty() {
                            return if answered && !named { (0, 0) } else { (1, 1) };
                        }
                        let counted: Vec<_> = units
                            .iter()
                            .filter(
                                |unit| !matches!(&unit.result, Err(error) if not_supported(error)),
                            )
                            .collect();
                        let failed = counted.iter().filter(|unit| unit.result.is_err()).count();
                        (failed, counted.len())
                    })
                    .collect())
            }
            Body::Info {
                supported,
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => sum(vec![
                failures(supported),
                info_failures(vin),
                info_failures(calibration_ids),
                info_failures(verification_numbers),
                info_failures(names),
            ]),
            Body::UdsData { records, .. } => (
                records.iter().filter(|(_, record)| record.is_err()).count(),
                records.len(),
            ),
            Body::Values(readings) => (
                readings
                    .iter()
                    .filter(|reading| reading.result.is_err())
                    .count(),
                readings.len(),
            ),
        }
    }

    /// How many of the values in the report were read with a definition nobody has seen
    /// hold on a vehicle.
    pub fn unverified(&self) -> usize {
        match &self.body {
            Body::Values(readings) => readings
                .iter()
                .filter(|reading| reading.is_unverified())
                .count(),
            _ => 0,
        }
    }

    /// The report as text for people, ending in a line break.
    pub fn text(&self, privacy: &Privacy) -> String {
        let mut out = String::new();
        // Writing to a `String` cannot fail.
        let _ = self.write_text(&mut out, privacy);
        out
    }

    fn write_text(&self, out: &mut String, privacy: &Privacy) -> std::fmt::Result {
        match &self.body {
            Body::Adapter {
                identity,
                voltage,
                protocol,
            } => {
                writeln!(out, "Device:    {}", escaped(&identity.device))?;
                writeln!(out, "Firmware:  {}", escaped(&identity.firmware))?;
                writeln!(
                    out,
                    "Serial #:  {}",
                    escaped(&privacy.serial(&identity.serial))
                )?;
                writeln!(out, "Voltage:   {} V", number(volts(*voltage)))?;
                writeln!(out, "Protocol:  {}", escaped(protocol))?;
            }
            Body::Pids(units) => {
                writeln!(out, "Supported PIDs (service 01)")?;
                text_units(out, units, privacy, supported_text)?;
            }
            Body::Data(data) => {
                for (pid, units) in data {
                    match pid_name(*pid) {
                        Some(name) => writeln!(out, "PID {pid:02X} ({name})")?,
                        None => writeln!(out, "PID {pid:02X}")?,
                    }
                    text_units(out, units, privacy, |reading| {
                        value_text(&reading.value, privacy)
                    })?;
                }
            }
            Body::Codes { codes, .. } => {
                for (kind, units) in codes {
                    let (name, service) = kind_name(*kind);
                    writeln!(out, "{name} trouble codes (service {service})")?;
                    if units.is_empty() {
                        writeln!(out, "  no control unit answered")?;
                        continue;
                    }
                    let codes = |codes: &Vec<Dtc>| {
                        if codes.is_empty() {
                            "none".into()
                        } else {
                            join(codes.iter(), " ")
                        }
                    };
                    text_units_of(out, units, privacy, codes, true)?;
                }
            }
            Body::Info {
                supported,
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => {
                writeln!(out, "Supported information types (service 09)")?;
                text_units(out, supported, privacy, supported_text)?;
                writeln!(out, "Vehicle identification number")?;
                text_info(out, vin, privacy, |vin| privacy.vin(vin))?;
                writeln!(out, "Calibration identifications")?;
                text_info(out, calibration_ids, privacy, |ids| {
                    list_or_none(ids.iter())
                })?;
                writeln!(out, "Calibration verification numbers")?;
                text_info(out, verification_numbers, privacy, |numbers| {
                    list_or_none(numbers.iter().map(cvn))
                })?;
                writeln!(out, "ECU names")?;
                text_info(out, names, privacy, |name| name.clone())?;
            }
            Body::UdsData { target, records } => {
                writeln!(out, "{}", unit_line(target))?;
                for (identifier, record) in records {
                    match record {
                        Ok(data) => {
                            write!(
                                out,
                                "  {identifier:04X}: {}",
                                privacy.record_hex(*identifier, data)
                            )?;
                            if let Some(text) = privacy.record_text(*identifier, data) {
                                write!(out, "  \"{text}\"")?;
                            }
                            writeln!(out)?;
                        }
                        Err(error) => writeln!(
                            out,
                            "  {identifier:04X}: error: {}",
                            privacy.diag_error(error)
                        )?,
                    }
                }
            }
            Body::UdsDtcs { target, mask, list } => {
                writeln!(out, "{}", unit_line(target))?;
                writeln!(
                    out,
                    "Trouble codes with status mask {mask:02X}; the control unit supports the \
                     status bits {:02X}",
                    list.availability.0
                )?;
                if list.entries.is_empty() {
                    writeln!(out, "  none")?;
                } else {
                    writeln!(
                        out,
                        "In brackets: the code read as an SAE J2012 code and failure type, \
                         which holds if the control unit uses one of those formats"
                    )?;
                }
                for entry in &list.entries {
                    writeln!(
                        out,
                        "  {} ({}-{:02X})  status {:02X}: {}",
                        entry.dtc,
                        entry.dtc.code(),
                        entry.dtc.failure_type(),
                        entry.status.0,
                        list_or_none(status_bits(entry.status).into_iter())
                    )?;
                }
            }
            Body::Values(readings) => {
                for reading in readings {
                    let found = match &reading.result {
                        Ok(decoded) => decoded_text(reading, decoded),
                        Err(error) => format!("error: {}", value_error(error, privacy)),
                    };
                    // Everything here may come from the definitions file.
                    writeln!(
                        out,
                        "{} ({}): {}",
                        escaped(&reading.value.id),
                        escaped(&reading.value.name),
                        escaped(&found)
                    )?;
                    let verification = match reading.unverified().as_slice() {
                        [] => "definition and control unit observed on a vehicle".to_owned(),
                        parts => format!(
                            "UNVERIFIED {}",
                            join(parts.iter().map(|part| part.name()), " and ")
                        ),
                    };
                    write!(
                        out,
                        "    control unit {}; source: {}; {verification}",
                        escaped(&reading.control_unit.id),
                        escaped(&reading.source.name),
                    )?;
                    if reading.model_years_unchecked {
                        write!(out, "; limited to some model years, not checked")?;
                    }
                    writeln!(out)?;
                }
            }
            Body::Listen(heard) => heard.write_text(out, privacy)?,
            Body::RawRead(read) => read.write_text(out, privacy)?,
            Body::Write(write) => write.write_text(out)?,
        }
        if !self.strays.is_empty() {
            writeln!(
                out,
                "Set aside (messages that do not answer what was asked)"
            )?;
            for stray in &self.strays {
                writeln!(out, "  {}: {}", stray.unit, privacy.hex(&stray.message))?;
            }
        }
        Ok(())
    }

    /// The report as JSON. `identifiers_masked` says whether anything in it is masked.
    pub fn json(&self, privacy: &Privacy) -> Json {
        let mut object = Map::new();
        if let Some(protocol) = self.protocol {
            object.insert("protocol".into(), json!(protocol_name(protocol)));
        }
        let command = match &self.body {
            Body::Adapter {
                identity,
                voltage,
                protocol,
            } => {
                object.insert("device".into(), json!(identity.device));
                object.insert("firmware".into(), json!(identity.firmware));
                object.insert("serial".into(), json!(privacy.serial(&identity.serial)));
                object.insert("voltage".into(), json!(volts(*voltage)));
                object.insert("adapter_protocol".into(), json!(protocol));
                "adapter"
            }
            Body::Pids(units) => {
                let results = json_units(units, privacy, supported_json);
                object.insert("results".into(), results);
                "obd-pids"
            }
            Body::Data(data) => {
                let data: Vec<Json> = data
                    .iter()
                    .map(|(pid, units)| {
                        json!({
                            "pid": format!("{pid:02X}"),
                            "name": pid_name(*pid),
                            "results": json_units(units, privacy, |reading| {
                                value_json(&reading.value, privacy)
                            }),
                        })
                    })
                    .collect();
                object.insert("data".into(), json!(data));
                "obd-data"
            }
            Body::Codes { codes, .. } => {
                let codes: Vec<Json> = codes
                    .iter()
                    .map(|(kind, units)| {
                        let (name, service) = kind_name(*kind);
                        json!({
                            "kind": name.to_lowercase(),
                            "service": service,
                            "answered": !units.is_empty(),
                            "results": json_units_of(units, privacy, |codes| {
                                json!(codes.iter().map(Dtc::to_string).collect::<Vec<_>>())
                            }, true),
                        })
                    })
                    .collect();
                object.insert("codes".into(), json!(codes));
                "obd-codes"
            }
            Body::Info {
                supported,
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => {
                object.insert(
                    "supported_info_types".into(),
                    json_units(supported, privacy, supported_json),
                );
                let mut not_supported = Vec::new();
                let mut info = |key: &'static str, json: Option<Json>| match json {
                    Some(json) => {
                        object.insert(key.into(), json);
                    }
                    None => {
                        object.insert(key.into(), json!([]));
                        not_supported.push(key);
                    }
                };
                info(
                    "vin",
                    json_info(vin, privacy, |vin| json!(privacy.vin(vin))),
                );
                info(
                    "calibration_ids",
                    json_info(calibration_ids, privacy, |ids| json!(ids)),
                );
                info(
                    "calibration_verification_numbers",
                    json_info(verification_numbers, privacy, |numbers| {
                        json!(numbers.iter().map(cvn).collect::<Vec<_>>())
                    }),
                );
                info("ecu_names", json_info(names, privacy, |name| json!(name)));
                object.insert("not_supported".into(), json!(not_supported));
                "obd-info"
            }
            Body::UdsData { target, records } => {
                json_target(&mut object, target);
                let records: Vec<Json> = records
                    .iter()
                    .map(|(identifier, record)| {
                        let mut entry = Map::new();
                        entry.insert("identifier".into(), json!(format!("{identifier:04X}")));
                        match record {
                            Ok(data) => {
                                entry.insert(
                                    "data".into(),
                                    json!(privacy.record_hex(*identifier, data)),
                                );
                                if let Some(text) = privacy.record_text(*identifier, data) {
                                    entry.insert("text".into(), json!(text));
                                }
                            }
                            Err(error) => {
                                entry.insert("error".into(), json!(privacy.diag_error(error)));
                            }
                        }
                        Json::Object(entry)
                    })
                    .collect();
                object.insert("records".into(), json!(records));
                "uds-data"
            }
            Body::UdsDtcs { target, mask, list } => {
                json_target(&mut object, target);
                object.insert("status_mask".into(), json!(format!("{mask:02X}")));
                object.insert(
                    "availability_mask".into(),
                    json!(format!("{:02X}", list.availability.0)),
                );
                let codes: Vec<Json> = list
                    .entries
                    .iter()
                    .map(|entry| {
                        json!({
                            "dtc": entry.dtc.to_string(),
                            "sae_code": entry.dtc.code().to_string(),
                            "failure_type": format!("{:02X}", entry.dtc.failure_type()),
                            "status": format!("{:02X}", entry.status.0),
                            "status_bits": status_bits(entry.status),
                        })
                    })
                    .collect();
                object.insert("codes".into(), json!(codes));
                "uds-dtcs"
            }
            Body::Values(readings) => {
                let values: Vec<Json> = readings
                    .iter()
                    .map(|reading| reading_json(reading, privacy))
                    .collect();
                object.insert("values".into(), json!(values));
                "values"
            }
            Body::Listen(heard) => {
                heard.json(&mut object, privacy);
                "listen"
            }
            Body::RawRead(read) => {
                read.json(&mut object, privacy);
                "raw-read"
            }
            Body::Write(write) => {
                write.json(&mut object);
                "write"
            }
        };
        object.insert("command".into(), json!(command));
        let strays: Vec<Json> = self
            .strays
            .iter()
            .map(|stray| {
                json!({
                    "control_unit": stray.unit.to_string(),
                    "message": privacy.hex(&stray.message),
                })
            })
            .collect();
        object.insert("strays".into(), json!(strays));
        if let Some(stopped) = &self.stopped {
            object.insert("stopped".into(), json!(stopped.message));
        }
        // Last, so that it covers everything above.
        object.insert(
            "identifiers_masked".into(),
            json!(privacy.masked_anything()),
        );
        Json::Object(object)
    }
}

fn unit_line(target: &CanTarget) -> String {
    format!(
        "Control unit at {}, answering from {}",
        target.request_id(),
        responders(target)
    )
}

fn json_target(object: &mut Map<String, Json>, target: &CanTarget) {
    object.insert("request_id".into(), json!(target.request_id().to_string()));
    object.insert("response_id".into(), json!(responders(target)));
}

/// One line per control unit, or "no answer" when there is none.
fn text_units<T>(
    out: &mut String,
    units: &[UnitResult<T>],
    privacy: &Privacy,
    show: impl Fn(&T) -> String,
) -> std::fmt::Result {
    text_units_of(out, units, privacy, show, false)
}

/// Like [`text_units`]. With `quiet`, a control unit that says the service is not
/// supported is printed as such rather than as an error.
fn text_units_of<T>(
    out: &mut String,
    units: &[UnitResult<T>],
    privacy: &Privacy,
    show: impl Fn(&T) -> String,
    quiet: bool,
) -> std::fmt::Result {
    if units.is_empty() {
        writeln!(out, "  no answer")?;
    }
    for unit in units {
        match &unit.result {
            Ok(value) => writeln!(out, "  {}: {}", unit.unit, show(value))?,
            Err(error) if quiet && not_supported(error) => writeln!(
                out,
                "  {}: not supported ({})",
                unit.unit,
                privacy.diag_error(error)
            )?,
            Err(error) => writeln!(out, "  {}: error: {}", unit.unit, privacy.diag_error(error))?,
        }
    }
    Ok(())
}

/// One object per control unit, with `result` or `error`. An empty list is no answer.
fn json_units<T>(units: &[UnitResult<T>], privacy: &Privacy, show: impl Fn(&T) -> Json) -> Json {
    json_units_of(units, privacy, show, false)
}

/// Like [`json_units`]. With `quiet`, a control unit that says the service is not
/// supported has `not_supported` rather than `error`.
fn json_units_of<T>(
    units: &[UnitResult<T>],
    privacy: &Privacy,
    show: impl Fn(&T) -> Json,
    quiet: bool,
) -> Json {
    units
        .iter()
        .map(|unit| match &unit.result {
            Ok(value) => json!({ "control_unit": unit.unit.to_string(), "result": show(value) }),
            Err(error) if quiet && not_supported(error) => json!({
                "control_unit": unit.unit.to_string(),
                "not_supported": privacy.diag_error(error),
            }),
            Err(error) => json!({
                "control_unit": unit.unit.to_string(),
                "error": privacy.diag_error(error),
            }),
        })
        .collect()
}

/// An information type as text: "not supported", or one line per control unit that
/// answered or lists it.
fn text_info<T>(
    out: &mut String,
    info: &InfoType<T>,
    privacy: &Privacy,
    show: impl Fn(&T) -> String,
) -> std::fmt::Result {
    match info {
        InfoType::NotSupported => writeln!(out, "  not supported by any control unit"),
        InfoType::Asked { units, missing } => {
            if !units.is_empty() {
                text_units(out, units, privacy, show)?;
            }
            for unit in missing {
                writeln!(out, "  {unit}: error: {MISSING}")?;
            }
            Ok(())
        }
    }
}

/// An information type as JSON, like [`json_units`], with an error for each control unit
/// that lists it and did not answer. `None` when no control unit lists it.
fn json_info<T>(info: &InfoType<T>, privacy: &Privacy, show: impl Fn(&T) -> Json) -> Option<Json> {
    let InfoType::Asked { units, missing } = info else {
        return None;
    };
    let Json::Array(mut entries) = json_units(units, privacy, show) else {
        unreachable!("json_units makes an array");
    };
    entries.extend(
        missing
            .iter()
            .map(|unit| json!({ "control_unit": unit.to_string(), "error": MISSING })),
    );
    Some(Json::Array(entries))
}

/// Failed reads and reads of an information type: none when no control unit lists it.
fn info_failures<T>(info: &InfoType<T>) -> (usize, usize) {
    match info {
        InfoType::NotSupported => (0, 0),
        InfoType::Asked { units, missing } => (
            units.iter().filter(|unit| unit.result.is_err()).count() + missing.len(),
            units.len() + missing.len(),
        ),
    }
}

/// Whether some kind of trouble code was answered by some control unit.
fn any_answered(codes: &[(CodeKind, Vec<UnitResult<Vec<Dtc>>>)]) -> bool {
    codes.iter().any(|(_, units)| !units.is_empty())
}

/// Whether `error` is a control unit saying it does not support the service.
fn not_supported(error: &obdkit_diag::Error) -> bool {
    matches!(
        error,
        obdkit_diag::Error::Negative {
            code: NegativeResponseCode::ServiceNotSupported,
            ..
        }
    )
}

fn supported_text(supported: &Supported) -> String {
    let ids: Vec<String> = supported.iter().map(|id| format!("{id:02X}")).collect();
    format!("{} ({} supported)", ids.join(" "), ids.len())
}

fn supported_json(supported: &Supported) -> Json {
    json!(supported
        .iter()
        .map(|id| format!("{id:02X}"))
        .collect::<Vec<_>>())
}

/// Text from a definitions file, the adapter, the command line or a control unit, with
/// the characters that [`hidden`] names written as escapes (`\u{a}`), so that it cannot
/// start a line of its own or drive the terminal. A backslash is written twice, so that
/// text which holds `\u{a}` as five characters does not print like a line break.
pub(crate) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character == '\\' {
            out.push_str("\\\\");
        } else if hidden(character) {
            out.extend(character.escape_unicode());
        } else {
            out.push(character);
        }
    }
    out
}

/// Text of several lines, each of them [`escaped`]. The line breaks stay.
pub(crate) fn escaped_lines(text: &str) -> String {
    text.split('\n').map(escaped).collect::<Vec<_>>().join("\n")
}

/// `value` as indented JSON that ends with a line break, with the characters that
/// [`hidden`] names written as JSON escapes (`\u200e`). JSON itself escapes only the
/// characters below U+0020. Every other one can only stand inside a string, where the
/// escape reads back as the same character.
pub(crate) fn json_text(value: &Json) -> serde_json::Result<String> {
    let mut text = String::new();
    for character in serde_json::to_string_pretty(value)?.chars() {
        // A line break here is one between two lines of the output: inside a string
        // JSON has already written it as an escape.
        if hidden(character) && character != '\n' {
            write!(text, "\\u{:04x}", u32::from(character)).expect("writing to a string");
        } else {
            text.push(character);
        }
    }
    text.push('\n');
    Ok(text)
}

/// `value` as JSON on one line, without a line break at its end, with the characters
/// that [`hidden`] names written as JSON escapes like [`json_text`] writes them.
pub(crate) fn json_line(value: &Json) -> serde_json::Result<String> {
    let mut text = String::new();
    for character in serde_json::to_string(value)?.chars() {
        if hidden(character) {
            write!(text, "\\u{:04x}", u32::from(character)).expect("writing to a string");
        } else {
            text.push(character);
        }
    }
    Ok(text)
}

/// Whether `character` is never printed as it is: a control character (Unicode category
/// Cc), a line or paragraph separator, a character that marks or changes the direction of
/// text, one of the deprecated format characters U+206A to U+206F, or a character of no
/// width (U+200B to U+200D).
///
/// It covers every character `obdkit-defs` refuses in the free text of a definitions file
/// (`docs/definitions.md`, "Text"). A loaded file holds none of them. Text that reaches
/// the screen another way, such as an adapter's reply, is not checked by anything else.
pub(crate) fn hidden(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{206F}'
        )
}

/// The adapter's voltage, to the hundredth of a volt it is measured in.
pub(crate) fn volts(voltage: f32) -> f64 {
    (f64::from(voltage) * 100.0).round() / 100.0
}

fn kind_name(kind: CodeKind) -> (&'static str, &'static str) {
    match kind {
        CodeKind::Stored => ("Stored", "03"),
        CodeKind::Pending => ("Pending", "07"),
        CodeKind::Permanent => ("Permanent", "0A"),
    }
}

fn join<T: ToString>(items: impl Iterator<Item = T>, separator: &str) -> String {
    items
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(separator)
}

fn list_or_none<T: ToString>(items: impl Iterator<Item = T>) -> String {
    let list = join(items, ", ");
    if list.is_empty() {
        "none".into()
    } else {
        list
    }
}

fn cvn(number: &[u8; 4]) -> String {
    number.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn status_bits(status: DtcStatus) -> Vec<&'static str> {
    STATUS_BITS
        .iter()
        .enumerate()
        .filter(|(bit, _)| status.0 & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect()
}

/// A number in the shortest form that reads back as the same number, which is also the
/// number in the JSON output. Negative zero is `0`.
fn number(value: f64) -> String {
    if value == 0.0 {
        "0".into()
    } else {
        value.to_string()
    }
}

fn ignition_name(ignition: Ignition) -> &'static str {
    match ignition {
        Ignition::Spark => "spark",
        Ignition::Compression => "compression",
    }
}

fn value_text(value: &Value, privacy: &Privacy) -> String {
    match value {
        Value::Number { value, unit } => format!("{} {unit}", number(*value)).trim_end().to_owned(),
        Value::MonitorStatus(status) => monitor_text(status),
        Value::TroubleCode(code) => code.to_string(),
        Value::Raw(bytes) => format!("{} (not decoded)", privacy.hex(bytes)),
        other => unknown_value(other, privacy),
    }
}

/// A kind of value this tool does not know how to print. What it holds is not known
/// either, so it is withheld unless identifiers are shown.
fn unknown_value(value: &Value, privacy: &Privacy) -> String {
    if privacy.may_print_raw() {
        format!("{value:?}")
    } else {
        "a value of a kind this tool does not print (withheld: it can hold identifiers, \
         --show-identifiers prints it)"
            .into()
    }
}

fn monitor_text(status: &MonitorStatus) -> String {
    let monitors = status.monitors.iter().map(|state| {
        format!(
            "{:?} {}",
            state.monitor,
            if state.complete {
                "complete"
            } else {
                "not complete"
            }
        )
    });
    format!(
        "malfunction indicator {}, {} stored codes, {} ignition; monitors: {}",
        if status.mil_on { "on" } else { "off" },
        status.dtc_count,
        ignition_name(status.ignition),
        list_or_none(monitors)
    )
}

fn value_json(value: &Value, privacy: &Privacy) -> Json {
    match value {
        Value::Number { value, unit } => json!({ "value": value, "unit": unit.to_string() }),
        Value::MonitorStatus(status) => json!({
            "malfunction_indicator_on": status.mil_on,
            "stored_codes": status.dtc_count,
            "ignition": ignition_name(status.ignition),
            "monitors": status.monitors.iter().map(|state| json!({
                "monitor": format!("{:?}", state.monitor),
                "complete": state.complete,
            })).collect::<Vec<_>>(),
        }),
        Value::TroubleCode(code) => json!({ "trouble_code": code.to_string() }),
        Value::Raw(bytes) => json!({ "raw": privacy.hex(bytes) }),
        other => json!({ "other": unknown_value(other, privacy) }),
    }
}

/// The unit of a value defined as a scaled number.
fn unit_of<'r>(reading: &'r Reading) -> Option<&'r str> {
    match &reading.value.interpretation {
        Interpretation::Scaled { unit, .. } => Some(unit),
        Interpretation::Enumeration { .. } => None,
    }
}

fn decoded_text(reading: &Reading, decoded: &Decoded) -> String {
    match decoded {
        Decoded::Number(value) => match unit_of(reading) {
            Some(unit) => format!("{} {unit}", number(*value)),
            None => number(*value),
        },
        Decoded::NotAvailable => "not available (the control unit reports no value)".into(),
        Decoded::Label { raw, label } => format!("{label} ({raw})"),
    }
}

fn value_error(error: &ValueError, privacy: &Privacy) -> String {
    match error {
        ValueError::Exchange(error) => privacy.diag_error(error),
        ValueError::Decode { error, response } => {
            format!("{error} (received: {})", privacy.hex(response))
        }
        ValueError::Driver(error) => Failure::driver(error, privacy).message,
        other => other.to_string(),
    }
}

fn reading_json(reading: &Reading, privacy: &Privacy) -> Json {
    let mut entry = Map::new();
    entry.insert("id".into(), json!(reading.value.id));
    entry.insert("name".into(), json!(reading.value.name));
    entry.insert("control_unit".into(), json!(reading.control_unit.id));
    entry.insert(
        "source".into(),
        json!({ "key": reading.value.provenance.source, "name": reading.source.name }),
    );
    entry.insert(
        "verification".into(),
        json!(match reading.verification() {
            Verification::Unverified => "unverified",
            Verification::ObservedOnVehicle => "observed-on-vehicle",
        }),
    );
    entry.insert(
        "unverified".into(),
        json!(reading
            .unverified()
            .into_iter()
            .map(|part| match part {
                Part::Definition => "definition",
                Part::ControlUnit => "control_unit",
            })
            .collect::<Vec<_>>()),
    );
    entry.insert(
        "model_years_unchecked".into(),
        json!(reading.model_years_unchecked),
    );
    let status = match &reading.result {
        Ok(Decoded::Number(value)) => {
            entry.insert("value".into(), json!(value));
            entry.insert("unit".into(), json!(unit_of(reading)));
            "ok"
        }
        Ok(Decoded::Label { raw, label }) => {
            entry.insert("label".into(), json!(label));
            entry.insert("raw".into(), json!(raw));
            "ok"
        }
        Ok(Decoded::NotAvailable) => "not-available",
        Err(error) => {
            entry.insert("error".into(), json!(value_error(error, privacy)));
            "error"
        }
    };
    entry.insert("status".into(), json!(status));
    Json::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use obdkit_defs::Definitions;

    #[test]
    fn numbers_are_printed_in_full_in_their_shortest_form() {
        for (value, text) in [
            (1726.0, "1726"),
            (355.25, "355.25"),
            (39.215_686, "39.215686"),
            (3.705, "3.705"),
            (0.004, "0.004"),
            (0.99997, "0.99997"),
            (2.0 / 3.0, "0.6666666666666666"),
            (0.5, "0.5"),
            (-10.0, "-10"),
            (-0.001, "-0.001"),
            (-0.0, "0"),
            (0.0, "0"),
            (100.0, "100"),
            (1e-7, "0.0000001"),
        ] {
            assert_eq!(number(value), text);
            // The text reads back as the number that is in the JSON output.
            assert_eq!(text.parse::<f64>().unwrap(), value + 0.0);
        }
    }

    #[test]
    fn characters_that_break_a_line_or_drive_the_terminal_are_escaped() {
        assert_eq!(escaped("plain text, 100 %"), "plain text, 100 %");
        assert_eq!(escaped("a\nb"), "a\\u{a}b");
        assert_eq!(escaped("\u{1b}[31mred"), "\\u{1b}[31mred");
        assert_eq!(escaped("\u{9b}31mred"), "\\u{9b}31mred");
        assert_eq!(escaped("\u{202e}txt"), "\\u{202e}txt");
        assert_eq!(escaped("tab\there\r"), "tab\\u{9}here\\u{d}");
        assert_eq!(escaped("a\u{2028}b\u{2029}c"), "a\\u{2028}b\\u{2029}c");
        assert_eq!(
            escaped("\u{61c}a\u{200e}b\u{200f}"),
            "\\u{61c}a\\u{200e}b\\u{200f}"
        );
        assert_eq!(
            escaped("\u{2066}a\u{2069}b\u{206a}c\u{206f}"),
            "\\u{2066}a\\u{2069}b\\u{206a}c\\u{206f}"
        );
        assert_eq!(escaped("a\u{200b}b"), "a\\u{200b}b");
        assert_eq!(escaped("äöå °C µ\u{a0}"), "äöå °C µ\u{a0}");
        // Text that already looks like an escape does not print like one.
        assert_eq!(escaped("a\\u{a}b"), "a\\\\u{a}b");
        assert_ne!(escaped("a\\u{a}b"), escaped("a\nb"));
        assert_eq!(escaped("C:\\dir"), "C:\\\\dir");
        assert_eq!(
            escaped_lines("one\u{1b}[2J\ntwo\r\n\\three"),
            "one\\u{1b}[2J\ntwo\\u{d}\n\\\\three"
        );
    }

    #[test]
    fn json_output_holds_no_character_that_drives_the_terminal_and_reads_back_the_same() {
        let text = "a\nb\u{1b}[31m\u{7f}\u{9b}0m\u{61c}\u{200b}\u{200e}\u{2028}\u{202e}\u{2066}\u{206f} äöå °C";
        let value = json!({ "name": text, text: [1, 2] });
        let printed = json_text(&value).unwrap();
        assert!(printed.ends_with("}\n"));
        assert!(
            printed.contains("\\u009b0m\\u061c\\u200b\\u200e\\u2028\\u202e\\u2066\\u206f äöå °C")
        );
        assert!(
            !printed
                .chars()
                .any(|character| hidden(character) && character != '\n'),
            "{printed:?}"
        );
        // Line breaks only where the indented output has them.
        assert_eq!(printed.lines().count(), 7, "{printed}");
        assert_eq!(serde_json::from_str::<Json>(&printed).unwrap(), value);
    }

    #[test]
    fn every_character_a_definitions_file_may_not_hold_in_free_text_is_escaped() {
        // The characters `obdkit-defs` refuses in free text are all below U+10000.
        let mut refused = 0;
        for character in (0..=0xFFFF_u32).filter_map(char::from_u32) {
            let file = json!({
                "format": "obdkit-definitions",
                "version": 1,
                "title": format!("a{character}b"),
                "sources": {},
            });
            match Definitions::from_json(&file.to_string()) {
                Ok(_) => {}
                Err(error) => {
                    let code = format!("U+{:04X}", u32::from(character));
                    assert!(error.to_string().contains(&code), "{code}: {error}");
                    assert!(hidden(character), "{code} is refused in a file and printed");
                    refused += 1;
                }
            }
        }
        // 65 control characters, 2 separators, 8 marks and overrides, 10 from U+2066.
        assert_eq!(refused, 85);
        // Ordinary text is printed as it is.
        for character in ['a', 'Z', '0', '_', '-', 'é', '°', 'µ', '\u{a0}', '\u{ad}'] {
            assert!(!hidden(character), "{character:?}");
        }
    }

    #[test]
    fn a_kind_of_value_the_tool_does_not_print_is_withheld_unless_identifiers_are_shown() {
        let value = Value::Raw(b"QQQIIIOOOQQQIIIOO".to_vec());
        let privacy = Privacy::new(false);
        let text = unknown_value(&value, &privacy);
        assert!(text.contains("withheld") && !text.contains("81"), "{text}");
        assert!(privacy.masked_anything());
        let full = Privacy::new(true);
        assert_eq!(unknown_value(&value, &full), format!("{value:?}"));
        assert!(!full.masked_anything());
    }

    #[test]
    fn the_voltage_is_given_to_the_hundredth_in_both_formats() {
        assert_eq!(volts(12.34), 12.34);
        assert_eq!(number(volts(12.34)), "12.34");
        assert_eq!(number(volts(12.3)), "12.3");
        assert_eq!(number(volts(0.0)), "0");
    }

    #[test]
    fn status_bits_are_named_lowest_bit_first() {
        assert_eq!(status_bits(DtcStatus(0x00)), Vec::<&str>::new());
        assert_eq!(status_bits(DtcStatus(0x09)), ["test failed", "confirmed"]);
        assert_eq!(status_bits(DtcStatus(0xFF)).len(), 8);
        assert_eq!(
            status_bits(DtcStatus(0x80)),
            ["warning indicator requested"]
        );
    }
}
