//! What a command found, and how it is printed: as text for people or as JSON.
//!
//! Everything that can hold a vehicle identification number or a serial number is printed
//! through a [`Privacy`]. A value read with a definition is always printed with the
//! source of the definition and whether it has been seen to hold on a vehicle.

use crate::commands::{failures, responders};
use crate::device::protocol_name;
use crate::privacy::Privacy;
use crate::reader::{Reading, ValueError};
use obdkit_defs::{Decoded, Interpretation, Verification};
use obdkit_diag::obd::{pid_name, CodeKind, Ignition, MonitorStatus, Supported, Value};
use obdkit_diag::uds::DtcList;
use obdkit_diag::{Dtc, DtcStatus, Stray, UnitResult};
use obdkit_stn::{CanTarget, Identity, Protocol};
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
}

/// The findings of each command.
pub enum Body<'d> {
    Adapter {
        identity: Identity,
        voltage: f32,
        protocol: String,
    },
    Pids(Vec<UnitResult<Supported>>),
    Data(Vec<(u8, Vec<UnitResult<obdkit_diag::obd::Reading>>)>),
    Codes(Vec<(CodeKind, Vec<UnitResult<Vec<Dtc>>>)>),
    Info {
        vin: Vec<UnitResult<String>>,
        calibration_ids: Vec<UnitResult<Vec<String>>>,
        verification_numbers: Vec<UnitResult<Vec<[u8; 4]>>>,
        names: Vec<UnitResult<String>>,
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
    pub fn failures(&self) -> (usize, usize) {
        let sum = |counts: Vec<(usize, usize)>| {
            counts
                .into_iter()
                .fold((0, 0), |(failed, total), (f, t)| (failed + f, total + t))
        };
        match &self.body {
            Body::Adapter { .. } | Body::UdsDtcs { .. } => (0, 1),
            Body::Pids(units) => failures(units),
            Body::Data(data) => sum(data.iter().map(|(_, units)| failures(units)).collect()),
            Body::Codes(codes) => sum(codes.iter().map(|(_, units)| failures(units)).collect()),
            Body::Info {
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => sum(vec![
                failures(vin),
                failures(calibration_ids),
                failures(verification_numbers),
                failures(names),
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
                writeln!(out, "Device:    {}", identity.device)?;
                writeln!(out, "Firmware:  {}", identity.firmware)?;
                writeln!(out, "Serial #:  {}", privacy.serial(&identity.serial))?;
                writeln!(out, "Voltage:   {voltage:.1} V")?;
                writeln!(out, "Protocol:  {protocol}")?;
            }
            Body::Pids(units) => {
                writeln!(out, "Supported PIDs (service 01)")?;
                text_units(out, units, privacy, |supported| {
                    let pids: Vec<String> =
                        supported.iter().map(|pid| format!("{pid:02X}")).collect();
                    format!("{} ({} supported)", pids.join(" "), pids.len())
                })?;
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
            Body::Codes(codes) => {
                for (kind, units) in codes {
                    let (name, service) = kind_name(*kind);
                    writeln!(out, "{name} trouble codes (service {service})")?;
                    text_units(out, units, privacy, |codes| {
                        if codes.is_empty() {
                            "none".into()
                        } else {
                            join(codes.iter(), " ")
                        }
                    })?;
                }
            }
            Body::Info {
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => {
                writeln!(out, "Vehicle identification number")?;
                text_units(out, vin, privacy, |vin| privacy.vin(vin))?;
                writeln!(out, "Calibration identifications")?;
                text_units(out, calibration_ids, privacy, |ids| {
                    list_or_none(ids.iter())
                })?;
                writeln!(out, "Calibration verification numbers")?;
                text_units(out, verification_numbers, privacy, |numbers| {
                    list_or_none(numbers.iter().map(cvn))
                })?;
                writeln!(out, "ECU names")?;
                text_units(out, names, privacy, |name| name.clone())?;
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
                    writeln!(
                        out,
                        "{} ({}): {found}",
                        reading.value.id, reading.value.name
                    )?;
                    write!(
                        out,
                        "    control unit {}; source: {}; {}",
                        reading.control_unit.id,
                        reading.source.name,
                        match reading.value.provenance.verification {
                            Verification::Unverified => "UNVERIFIED definition",
                            Verification::ObservedOnVehicle => "definition observed on a vehicle",
                        }
                    )?;
                    if reading.model_years_unchecked {
                        write!(out, "; limited to some model years, not checked")?;
                    }
                    writeln!(out)?;
                }
            }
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
                object.insert(
                    "voltage".into(),
                    json!((f64::from(*voltage) * 100.0).round() / 100.0),
                );
                object.insert("adapter_protocol".into(), json!(protocol));
                "adapter"
            }
            Body::Pids(units) => {
                let results = json_units(units, privacy, |supported| {
                    json!(supported
                        .iter()
                        .map(|pid| format!("{pid:02X}"))
                        .collect::<Vec<_>>())
                });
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
            Body::Codes(codes) => {
                let codes: Vec<Json> = codes
                    .iter()
                    .map(|(kind, units)| {
                        let (name, service) = kind_name(*kind);
                        json!({
                            "kind": name.to_lowercase(),
                            "service": service,
                            "results": json_units(units, privacy, |codes| {
                                json!(codes.iter().map(Dtc::to_string).collect::<Vec<_>>())
                            }),
                        })
                    })
                    .collect();
                object.insert("codes".into(), json!(codes));
                "obd-codes"
            }
            Body::Info {
                vin,
                calibration_ids,
                verification_numbers,
                names,
            } => {
                object.insert(
                    "vin".into(),
                    json_units(vin, privacy, |vin| json!(privacy.vin(vin))),
                );
                object.insert(
                    "calibration_ids".into(),
                    json_units(calibration_ids, privacy, |ids| json!(ids)),
                );
                object.insert(
                    "calibration_verification_numbers".into(),
                    json_units(verification_numbers, privacy, |numbers| {
                        json!(numbers.iter().map(cvn).collect::<Vec<_>>())
                    }),
                );
                object.insert(
                    "ecu_names".into(),
                    json_units(names, privacy, |name| json!(name)),
                );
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
    if units.is_empty() {
        writeln!(out, "  no answer")?;
    }
    for unit in units {
        match &unit.result {
            Ok(value) => writeln!(out, "  {}: {}", unit.unit, show(value))?,
            Err(error) => writeln!(out, "  {}: error: {}", unit.unit, privacy.diag_error(error))?,
        }
    }
    Ok(())
}

/// One object per control unit, with `result` or `error`. An empty list is no answer.
fn json_units<T>(units: &[UnitResult<T>], privacy: &Privacy, show: impl Fn(&T) -> Json) -> Json {
    units
        .iter()
        .map(|unit| match &unit.result {
            Ok(value) => json!({ "control_unit": unit.unit.to_string(), "result": show(value) }),
            Err(error) => json!({
                "control_unit": unit.unit.to_string(),
                "error": privacy.diag_error(error),
            }),
        })
        .collect()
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

/// A number with at most two decimal places and no trailing zeros.
fn number(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.to_owned()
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
        other => format!("{other:?}"),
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
        other => json!({ "other": format!("{other:?}") }),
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
        json!(match reading.value.provenance.verification {
            Verification::Unverified => "unverified",
            Verification::ObservedOnVehicle => "observed-on-vehicle",
        }),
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

    #[test]
    fn numbers_are_printed_with_at_most_two_decimal_places() {
        for (value, text) in [
            (1726.0, "1726"),
            (355.25, "355.25"),
            (39.215_686, "39.22"),
            (0.5, "0.5"),
            (-10.0, "-10"),
            (-0.001, "0"),
            (0.0, "0"),
            (100.0, "100"),
        ] {
            assert_eq!(number(value), text);
        }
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
