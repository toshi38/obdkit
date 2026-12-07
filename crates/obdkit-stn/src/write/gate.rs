//! Identify and plan: the part of the gate that only reads.
//!
//! Everything here goes through [`Adapter::listen`], [`Adapter::voltage`] and
//! [`Adapter::can_request`] with a [`ReadRequest`]. Nothing in this file can send a
//! request that changes a control unit: that is `execute.rs`, and nothing else.

use super::operation::Kind;
use super::{
    ControlUnit, Digest, Field, Host, Operation, PlannedRequest, Power, ReadBack, Record, Records,
    Refusal, Report, Resolution, Rule, StoredCode, Tool, UnitTarget, Value, Vehicle,
    ADAPTER_VOLTAGE_FLOOR, ADAPTER_VOLTAGE_SPREAD, HOST_BATTERY_FLOOR, UNIT_VOLTAGE_DIFFERENCE,
    UNIT_VOLTAGE_FLOOR, VOLTAGE_CEILING,
};
use crate::adapter::{Adapter, CanTarget, Protocol};
use crate::error::Error;
use crate::isotp::{IdBits, Message};
use crate::raw::{IdFilter, Listen, ListenLimits, RawProtocol};
use crate::request::ReadRequest;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long the gate listens for a second tester. A tester that holds a session open
/// sends at least every two seconds (`docs/write-gate.md`, G9.4), so this is longer.
pub(super) const LISTEN_TIME: Duration = Duration::from_millis(2500);
/// How many voltage readings the adapter is asked for, and how far apart: five over
/// five seconds.
pub(super) const VOLTAGE_READINGS: usize = 5;
pub(super) const VOLTAGE_SPACING: Duration = Duration::from_millis(1250);
/// A reading below this means nothing is connected to the battery pin.
const NOTHING_CONNECTED: f32 = 1.0;
/// The most stored codes whose records are read and saved for one clear.
const MOST_STORED_CODES: usize = 64;

/// UDS read data by identifier, and the identifiers the gate reads.
const READ_DATA_BY_IDENTIFIER: u8 = 0x22;
const ACTIVE_SESSION: u16 = 0xF186;
const PART_NUMBER: u16 = 0xF187;
const SOFTWARE_NUMBER: u16 = 0xF188;
const SOFTWARE_VERSION: u16 = 0xF189;
const SERIAL_NUMBER: u16 = 0xF18C;
const VIN: u16 = 0xF190;
const HARDWARE_NUMBER: u16 = 0xF191;
/// The default session, as F186 reports it.
const DEFAULT_SESSION: u8 = 0x01;
/// OBD: the vehicle identification number, the vehicle speed and the control module
/// voltage.
const OBD_VIN: [u8; 2] = [0x09, 0x02];
const OBD_SPEED: [u8; 2] = [0x01, 0x0D];
const OBD_MODULE_VOLTAGE: [u8; 2] = [0x01, 0x42];
/// UDS read DTC information: by status mask, snapshot records and extended data
/// records of one code.
const READ_DTC_INFORMATION: u8 = 0x19;
const BY_STATUS_MASK: u8 = 0x02;
const SNAPSHOT_RECORDS: u8 = 0x04;
const EXTENDED_DATA_RECORDS: u8 = 0x06;
const EVERY_STATUS: u8 = 0xFF;
const EVERY_RECORD: u8 = 0xFF;
/// The status bits a clear puts to 0: test failed, test failed this operation cycle,
/// pending, confirmed, test failed since last clear and warning indicator requested.
/// The two "test not completed" bits (10 and 40) are 1 after a clear.
pub(super) const STORED_BITS: u8 = 0xAF;
/// Negative response codes with which a unit says that it has no such record or
/// report: sub-function not supported, and request out of range.
const NOT_OFFERED: [u8; 2] = [0x12, 0x31];
const RESPONSE_PENDING: u8 = 0x78;
const NEGATIVE: u8 = 0x7F;
const POSITIVE: u8 = 0x40;

/// What the value after a clear has to be, in words. Part of the plan digest.
pub(super) const EXPECTED_AFTER: &str = "no trouble code with a stored status bit: in every \
    record of the answer to 19 02 FF, the status has none of the bits AF";

/// Counts the gates of this process, so that a plan is used only with the gate that
/// made it.
static GATES: AtomicU64 = AtomicU64::new(0);

/// The adapter, borrowed for the whole sequence, with the vehicle and the control unit
/// read through it.
///
/// It can only come from [`Connected::identify`]. The borrow ties everything made from
/// it to this adapter session: a restart ends it, since every call then fails, and
/// nothing else can use the adapter while it exists.
pub struct Connected<'a> {
    pub(super) adapter: &'a mut Adapter,
    pub(super) gate: u64,
    pub(super) protocol: Protocol,
    pub(super) target: CanTarget,
    pub(super) functional: CanTarget,
    pub(super) vehicle: Vehicle,
    vin_sources: Vec<&'static str>,
    pub(super) unit: ControlUnit,
    /// Whether the sequence has turned adaptive timing off.
    pub(super) timing_off: bool,
    /// The response timeout the adapter had before the sequence set its own.
    pub(super) timeout_before: Option<u16>,
    /// Whether adaptive timing was on before the sequence turned it off.
    pub(super) adaptive_before: bool,
}

impl std::fmt::Debug for Connected<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connected")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// An operation bound to one vehicle and one control unit. Not `Clone`. Its fields
/// are private to this file, where the one plan is made, and are read through its
/// functions. It holds no request bytes: what a write sends is taken from the
/// operation, on the closed list of `operation.rs`, when the request is made. The
/// bytes are shown in the [`Report`] and cannot be taken out as a request.
#[derive(Debug)]
pub struct Plan {
    gate: u64,
    operation: &'static Operation,
    vehicle: Vehicle,
    target: CanTarget,
    /// The answer to the read of the code list, which is what is read again before
    /// the write and after it.
    codes_answer: Vec<u8>,
    report: Report,
}

/// A final answer to a read.
pub(super) enum Answer {
    /// The positive response: the whole message, and what follows the echo of the
    /// request.
    Positive { message: Vec<u8>, data: Vec<u8> },
    /// A negative response with this code: the whole message.
    Negative { message: Vec<u8>, code: u8 },
    /// Nothing answered.
    Silent,
}

/// An error of the driver in words that quote nothing the adapter printed
/// (`docs/write-gate.md`, G1.5).
pub(super) fn in_words(error: &Error) -> String {
    match error {
        Error::Io(_) => "the serial link failed".into(),
        Error::InvalidCommand(_) => "the driver refused to write a command".into(),
        Error::Timeout { .. } => "the adapter did not answer in time".into(),
        Error::Fault { fault, .. } => format!("the adapter reported: {fault}"),
        Error::UnexpectedReply { .. } => "the adapter gave a reply the driver does not \
            accept"
            .into(),
        Error::RequestRefused(why) => format!("the driver refused: {why}"),
        Error::FramingUnproven(_) => "no answer has shown yet that the adapter frames a \
            request as ISO 15765-2 requires"
            .into(),
        Error::Reassembly(_) => "the frames of an answer do not make whole messages".into(),
        Error::FlowControlOverflow(_) | Error::LongRequestUnanswered(_) => {
            "a request longer than one frame was not delivered".into()
        }
        Error::AdapterReset => "the adapter restarted".into(),
    }
}

fn audit(error: std::io::Error) -> Refusal {
    Refusal::new(
        Rule::Audit,
        format!(
            "could not write the audit record ({}). Stopped",
            error.kind()
        ),
    )
}

/// Appends the record of a refusal, as far as that works, and hands the refusal on.
pub(super) fn refused(records: &mut dyn Records, refusal: Refusal) -> Refusal {
    let _ = records.append(
        &Record::new("refused")
            .text("rule", format!("{:?}", refusal.rule))
            .text("why", refusal.why.clone()),
    );
    refusal
}

/// Sends one read-only request and records it with what came back.
pub(super) fn ask(
    adapter: &mut Adapter,
    records: &mut dyn Records,
    target: &CanTarget,
    request: &[u8],
) -> Result<Vec<Message>, Refusal> {
    let read =
        ReadRequest::new(request).map_err(|error| Refusal::new(Rule::Adapter, in_words(&error)))?;
    let result = adapter.can_request(target, &read);
    let record = Record::new("exchange")
        .text("to", target.request_id().to_string())
        .bytes("request", request);
    let record = match &result {
        Ok(messages) => record.list(
            "answers",
            messages
                .iter()
                .map(|message| {
                    Field::List(vec![
                        Field::Text(target.id_bits().format_id(message.id)),
                        Field::Bytes(message.data.clone()),
                    ])
                })
                .collect(),
        ),
        Err(error) => record.text("error", error.to_string()),
    };
    records.append(&record).map_err(audit)?;
    result.map_err(|error| {
        Refusal::new(
            Rule::Adapter,
            format!(
                "a read of service {:02X} failed: {}",
                request[0],
                in_words(&error)
            ),
        )
    })
}

/// The one final answer among `messages` to `request`, whose positive response echoes
/// `echo` bytes behind the service. "Response pending" answers are passed over. An
/// error when the answer is still outstanding, when there is more than one, and when
/// a message answers something else.
pub(super) fn answer_to(
    messages: &[Message],
    request: &[u8],
    echo: usize,
) -> Result<Answer, &'static str> {
    let service = request[0];
    let pending = |message: &&Message| message.data == [NEGATIVE, service, RESPONSE_PENDING];
    let finals: Vec<&Message> = messages
        .iter()
        .filter(|message| !pending(message))
        .collect();
    match finals[..] {
        [] if messages.is_empty() => Ok(Answer::Silent),
        [] => Err("the control unit asked for more time and its answer did not arrive"),
        [message] => {
            let data = &message.data;
            if data.len() == 3 && data[0] == NEGATIVE && data[1] == service {
                return Ok(Answer::Negative {
                    message: data.clone(),
                    code: data[2],
                });
            }
            let echoed = &request[1..=echo];
            if data.first() == Some(&(service.wrapping_add(POSITIVE)))
                && data.get(1..=echo) == Some(echoed)
            {
                return Ok(Answer::Positive {
                    message: data.clone(),
                    data: data[1 + echo..].to_vec(),
                });
            }
            Err("a message that does not answer the request")
        }
        _ => Err("more than one answer to one request"),
    }
}

/// The positive answers to a request over the functional address, by the identifier
/// each came from. Negative and pending answers are passed over.
fn functional_answers(messages: &[Message], request: &[u8; 2]) -> Vec<(u32, Vec<u8>)> {
    messages
        .iter()
        .filter(|message| {
            message.data.len() >= 2
                && message.data[0] == request[0].wrapping_add(POSITIVE)
                && message.data[1] == request[1]
        })
        .map(|message| (message.id, message.data[2..].to_vec()))
        .collect()
}

/// Whether `bytes` are a vehicle identification number: 17 capital letters and digits,
/// without I, O and Q.
fn is_vin(bytes: &[u8]) -> bool {
    bytes.len() == 17
        && bytes.iter().all(|byte| {
            (byte.is_ascii_digit() || byte.is_ascii_uppercase())
                && !matches!(byte, b'I' | b'O' | b'Q')
        })
}

/// The raw preset on the bus of `protocol`, with identifiers of its length. There is
/// none for 250 kbit/s.
fn raw_preset(protocol: Protocol) -> Option<RawProtocol> {
    match protocol {
        Protocol::HsCan500Kbps => Some(RawProtocol::HsCan500Kbps11Bit),
        Protocol::HsCan500Kbps29Bit => Some(RawProtocol::HsCan500Kbps29Bit),
        Protocol::MsCan125Kbps => Some(RawProtocol::MsCan125Kbps11Bit),
        Protocol::HsCan250Kbps | Protocol::HsCan250Kbps29Bit => None,
    }
}

/// The codes in the answer to `19 02`: the bytes after the sub-function are a status
/// availability mask and then records of three code bytes and a status.
pub(super) fn codes_in(answer: &[u8]) -> Result<Vec<StoredCode>, &'static str> {
    let records = answer
        .get(3..)
        .ok_or("an answer too short for a list of codes")?;
    if answer[0] != READ_DTC_INFORMATION + POSITIVE || answer[1] != BY_STATUS_MASK {
        return Err("not an answer to the read of the code list");
    }
    if records.len() % 4 != 0 {
        return Err("a list of codes of the wrong length");
    }
    Ok(records
        .chunks_exact(4)
        .map(|record| StoredCode {
            code: [record[0], record[1], record[2]],
            status: record[3],
        })
        .collect())
}

/// How many of `codes` have a status bit that a clear puts to 0.
pub(super) fn stored(codes: &[StoredCode]) -> usize {
    codes
        .iter()
        .filter(|code| code.status & STORED_BITS != 0)
        .count()
}

/// The value an operation changes, as it was read: the answer to the code list, and
/// every request with its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReadValue {
    codes_answer: Vec<u8>,
    parts: Vec<(Vec<u8>, Vec<u8>)>,
}

impl ReadValue {
    /// Every request and answer in one piece: a line that names the format, then for
    /// each part the length of the request in two bytes, the request, the length of
    /// the answer in four bytes and the answer.
    pub(super) fn bytes(&self) -> Vec<u8> {
        let mut bytes = b"obdkit-saved-value 1\n".to_vec();
        for (request, answer) in &self.parts {
            bytes.extend_from_slice(&(request.len() as u16).to_be_bytes());
            bytes.extend_from_slice(request);
            bytes.extend_from_slice(&(answer.len() as u32).to_be_bytes());
            bytes.extend_from_slice(answer);
        }
        bytes
    }
}

impl<'a> Connected<'a> {
    /// Listens for a second tester, then reads the vehicle identification number and
    /// the identification of `unit`, with read-only requests, and has `records` check
    /// that the vehicle may be written to.
    ///
    /// The order (`docs/write-gate.md`, G4): first the listen, on the unit's request
    /// identifier and on the functional request identifier of the protocol. Any frame
    /// heard there is another tester's, and a listen that fails is a refusal too.
    /// Then the vehicle identification number, from the unit (data identifier F190)
    /// and over the legislated address (service 09, information type 02): one of them
    /// has to answer, and all that answer have to agree. Then the unit's part number
    /// (F187, required), software number and version (F188, F189, one of them
    /// required), hardware number (F191) and serial number (F18C).
    ///
    /// A protocol has to be selected. A unit of a framing on raw CAN is refused: no
    /// operation is listed for one.
    pub fn identify(
        adapter: &'a mut Adapter,
        unit: UnitTarget,
        records: &mut dyn Records,
    ) -> Result<Connected<'a>, Refusal> {
        Self::identify_unit(adapter, unit, records).map_err(|refusal| refused(records, refusal))
    }

    fn identify_unit(
        adapter: &'a mut Adapter,
        unit: UnitTarget,
        records: &mut dyn Records,
    ) -> Result<Connected<'a>, Refusal> {
        let Some(target) = unit.can_target() else {
            return Err(Refusal::new(
                Rule::NoOperation,
                "no operation is listed for a control unit of a framing on raw CAN",
            ));
        };
        let Some(protocol) = adapter.selected_protocol() else {
            return Err(Refusal::new(Rule::Adapter, "no protocol is selected"));
        };
        if target.id_bits() != protocol.id_bits() {
            return Err(Refusal::new(
                Rule::Adapter,
                format!(
                    "the control unit at {} has {} identifiers and the selected protocol \
                     has {}",
                    target.request_id(),
                    target.id_bits(),
                    protocol.id_bits()
                ),
            ));
        }
        let functional = match protocol.id_bits() {
            IdBits::Eleven => CanTarget::obd_functional(),
            IdBits::TwentyNine => CanTarget::obd_functional_29bit(),
        };
        listen_for_a_second_tester(adapter, records, protocol, &target, &functional)?;

        // The vehicle.
        let mut vins: Vec<(&'static str, Vec<u8>)> = Vec::new();
        let [high, low] = VIN.to_be_bytes();
        let request = [READ_DATA_BY_IDENTIFIER, high, low];
        let messages = ask(adapter, records, &target, &request)?;
        match answer_to(&messages, &request, 2) {
            Ok(Answer::Positive { data, .. }) if is_vin(&data) => {
                vins.push(("data identifier F190 of the control unit", data))
            }
            Ok(Answer::Positive { .. }) => {
                return Err(Refusal::new(
                    Rule::Vehicle,
                    "the control unit's data identifier F190 does not hold a vehicle \
                     identification number",
                ))
            }
            Ok(Answer::Negative { .. } | Answer::Silent) => {}
            Err(why) => return Err(Refusal::new(Rule::Vehicle, format!("reading F190: {why}"))),
        }
        let messages = ask(adapter, records, &functional, &OBD_VIN)?;
        for (_, data) in functional_answers(&messages, &OBD_VIN) {
            // The number of data items, 01, stands before the 17 characters.
            match data.split_first() {
                Some((1, vin)) if is_vin(vin) => {
                    vins.push(("OBD service 09, information type 02", vin.to_vec()))
                }
                _ => {
                    return Err(Refusal::new(
                        Rule::Vehicle,
                        "an answer to OBD service 09, information type 02, does not hold \
                         one vehicle identification number",
                    ))
                }
            }
        }
        let Some((_, first)) = vins.first().cloned() else {
            return Err(Refusal::new(
                Rule::Vehicle,
                "no vehicle identification number could be read, from the control unit \
                 or over the legislated address",
            ));
        };
        if vins.iter().any(|(_, vin)| *vin != first) {
            return Err(Refusal::new(
                Rule::Vehicle,
                "the vehicle identification numbers read from two places differ",
            ));
        }
        let mut vin_sources: Vec<&'static str> = vins.iter().map(|(source, _)| *source).collect();
        vin_sources.dedup();
        let vehicle = Vehicle::new(String::from_utf8(first).expect("capital letters and digits"));

        // The control unit.
        let mut identifier = |identifier: u16| -> Result<Option<Vec<u8>>, Refusal> {
            let [high, low] = identifier.to_be_bytes();
            let request = [READ_DATA_BY_IDENTIFIER, high, low];
            let messages = ask(adapter, records, &target, &request)?;
            match answer_to(&messages, &request, 2) {
                Ok(Answer::Positive { data, .. }) if !data.is_empty() => Ok(Some(data)),
                Ok(Answer::Positive { .. }) => Err(Refusal::new(
                    Rule::UnitIdentity,
                    format!("data identifier {identifier:04X} was answered with no data"),
                )),
                Ok(Answer::Negative { .. }) => Ok(None),
                Ok(Answer::Silent) => Err(Refusal::new(
                    Rule::UnitIdentity,
                    format!("the control unit did not answer data identifier {identifier:04X}"),
                )),
                Err(why) => Err(Refusal::new(
                    Rule::UnitIdentity,
                    format!("reading data identifier {identifier:04X}: {why}"),
                )),
            }
        };
        let part_number = identifier(PART_NUMBER)?;
        let software_number = identifier(SOFTWARE_NUMBER)?;
        let software_version = identifier(SOFTWARE_VERSION)?;
        let hardware_number = identifier(HARDWARE_NUMBER)?;
        let serial_number = identifier(SERIAL_NUMBER)?;
        let Some(part_number) = part_number else {
            return Err(Refusal::new(
                Rule::UnitIdentity,
                "the control unit reports no part number (data identifier F187)",
            ));
        };
        if software_number.is_none() && software_version.is_none() {
            return Err(Refusal::new(
                Rule::UnitIdentity,
                "the control unit reports neither a software number nor a software \
                 version (data identifiers F188 and F189)",
            ));
        }
        let unit = ControlUnit {
            target: unit,
            part_number,
            software_number,
            software_version,
            hardware_number,
            serial_number,
        };
        records.vehicle(vehicle.vin()).map_err(audit)?;
        let optional = |value: &Option<Vec<u8>>| match value {
            Some(bytes) => Field::Bytes(bytes.clone()),
            None => Field::Flag(false),
        };
        records
            .append(
                &Record::new("identity")
                    .text("vin", vehicle.vin())
                    .text("request_id", unit.target.request_id().to_string())
                    .text("response_id", unit.target.response_id().to_string())
                    .bytes("part_number", &unit.part_number)
                    .list(
                        "software_number_version_hardware_serial",
                        vec![
                            optional(&unit.software_number),
                            optional(&unit.software_version),
                            optional(&unit.hardware_number),
                            optional(&unit.serial_number),
                        ],
                    ),
            )
            .map_err(audit)?;
        records
            .approve(
                vehicle.vin(),
                unit.target.request_id(),
                unit.serial_number.as_deref(),
            )
            .map_err(|why| Refusal::new(Rule::NotApproved, why))?;
        Ok(Connected {
            adapter,
            gate: GATES.fetch_add(1, Ordering::Relaxed),
            protocol,
            target,
            functional,
            vehicle,
            vin_sources,
            unit,
            timing_off: false,
            timeout_before: None,
            adaptive_before: true,
        })
    }

    /// The vehicle the bus says is connected.
    pub fn vehicle(&self) -> &Vehicle {
        &self.vehicle
    }

    /// The control unit the bus says is connected.
    pub fn unit(&self) -> &ControlUnit {
        &self.unit
    }

    /// Reads and checks everything that needs no state change, and binds `operation`
    /// to this vehicle and unit. Read-only requests.
    ///
    /// In order: no earlier write to the vehicle is without an outcome; the unit
    /// reports its default session (G4.5); the value is read twice with the same
    /// bytes (G2.1), which for a clear is every code with its status and, for each
    /// code with a stored status bit, its snapshot records and extended data; the
    /// adapter's voltage, five readings over five seconds (G3.1, G3.6); the voltage
    /// control units report over the legislated address, where one does (G3.2); the
    /// vehicle speed, which has to be read and be zero (G4.10); the host's power
    /// (G3.5).
    ///
    /// A plan is made for a unit whose type is not on the operation's list too: its
    /// dry run is the read-only evidence for that type. [`Plan::executable`] says
    /// whether it can be executed.
    pub fn plan(
        &mut self,
        operation: &'static Operation,
        value: Value,
        tool: &Tool,
        host: &mut dyn Host,
        records: &mut dyn Records,
    ) -> Result<Plan, Refusal> {
        self.plan_operation(operation, value, tool, host, records)
            .map_err(|refusal| refused(records, refusal))
    }

    fn plan_operation(
        &mut self,
        operation: &'static Operation,
        value: Value,
        tool: &Tool,
        host: &mut dyn Host,
        records: &mut dyn Records,
    ) -> Result<Plan, Refusal> {
        let Value::None = value;
        let Kind::ClearStoredCodes { .. } = operation.kind();
        if let Some(record) = records
            .unresolved(self.vehicle.vin())
            .map_err(|why| Refusal::new(Rule::Unresolved, why))?
        {
            return Err(Refusal::new(
                Rule::Unresolved,
                format!(
                    "An earlier write to this vehicle has no recorded outcome: {record}. \
                     Run `obdkit resolve` on it first, which only reads"
                ),
            ));
        }
        self.default_session(records)?;

        let first = self.read_value(records)?;
        let second = self.read_value(records)?;
        if first != second {
            return Err(Refusal::new(
                Rule::Value,
                "two reads of the trouble codes and their records did not return the same \
                 bytes",
            ));
        }
        let codes = codes_in(&first.codes_answer).map_err(|why| Refusal::new(Rule::Value, why))?;
        if stored(&codes) == 0 {
            return Err(Refusal::new(
                Rule::NothingToDo,
                "the control unit reports no trouble code with a stored status bit: there \
                 is nothing to clear, and a clear would still start the readiness monitors \
                 again",
            ));
        }

        let adapter_voltages = self.adapter_voltages(records)?;
        let unit_voltages =
            self.unit_voltages(records, adapter_voltages[adapter_voltages.len() - 1])?;
        let speeds = self.standing_still(records)?;
        let host_power = host_power(host)?;

        let listed = operation.units().iter().find(|listed| {
            let same = |digits: Option<&str>, bytes: Option<&[u8]>| {
                digits.map(str::to_owned) == bytes.map(upper_hex)
            };
            same(Some(listed.part_number), Some(&self.unit.part_number))
                && same(listed.software_number, self.unit.software_number.as_deref())
                && same(
                    listed.software_version,
                    self.unit.software_version.as_deref(),
                )
        });
        let request = operation.kind().request();
        let saved = first.bytes();
        let saved_sha256 = Digest::of(&saved);
        let mut notes = vec![
            "A dry run enters no session and unlocks nothing, so it cannot show whether \
             the control unit would accept the write.",
            "No restore exists for this operation: it cannot be undone.",
            "Where the vehicle offers a reversible write that needs no security access \
             and no session change, that write comes before the first clear. This tool \
             has no such write, so the clear is the first exercise of the gate on a bus.",
            "What a restarted adapter does with the write line has run against the \
             simulated adapter only.",
        ];
        if listed.is_none() {
            notes.push(
                "This unit type is not on the operation's list, so this plan cannot be \
                 executed. The record of this dry run is the read-only evidence for the \
                 type: a reviewed change that lists the type cites it.",
            );
        }
        if !tool.is_from_a_commit() {
            notes.push(
                "This tool was not built from a commit with unchanged sources, so it \
                 cannot execute a plan.",
            );
        }
        let optional = |value: &Option<Vec<u8>>| match value {
            Some(bytes) => [&[1u8][..], bytes].concat(),
            None => vec![0u8],
        };
        let unit = &self.unit;
        let parts: Vec<(&'static str, Vec<u8>)> = vec![
            (
                "operation",
                format!("{} {}", operation.name(), operation.version()).into_bytes(),
            ),
            ("vehicle", self.vehicle.vin().as_bytes().to_vec()),
            (
                "control unit",
                [
                    format!(
                        "{} {} ",
                        unit.target.request_id(),
                        unit.target.response_id()
                    )
                    .into_bytes(),
                    optional(&Some(unit.part_number.clone())),
                    optional(&unit.software_number),
                    optional(&unit.software_version),
                    optional(&unit.hardware_number),
                    optional(&unit.serial_number),
                ]
                .concat(),
            ),
            (
                "requests",
                [
                    format!("{} ", self.target.request_id()).into_bytes(),
                    request.clone(),
                ]
                .concat(),
            ),
            ("saved value", saved.clone()),
            ("expected after", EXPECTED_AFTER.as_bytes().to_vec()),
            (
                "tool",
                format!("{} {}", tool.version, tool.commit).into_bytes(),
            ),
        ];
        // A value drawn for this plan alone, so that two dry runs of a unit that has
        // not changed have two digests, and a digest that was used up can be followed
        // by another.
        let nonce = records.nonce().map_err(|error| {
            Refusal::new(
                Rule::Audit,
                format!(
                    "no random value could be drawn for the plan ({})",
                    error.kind()
                ),
            )
        })?;
        let mut parts: Vec<(&'static str, Digest)> = parts
            .into_iter()
            .map(|(name, bytes)| (name, Digest::of(&bytes)))
            .collect();
        parts.push((DRY_RUN_PART, Digest::of(&nonce)));
        let digest = digest_of(&parts);
        let report = Report {
            operation: operation.name(),
            version: operation.version(),
            stage: operation.stage().number(),
            summary: operation.summary(),
            costs: operation.costs().to_vec(),
            irreversible: operation.irreversible(),
            tool: tool.clone(),
            vin: self.vehicle.vin().to_owned(),
            vin_sources: self.vin_sources.clone(),
            request_id: unit.target.request_id(),
            response_id: unit.target.response_id(),
            part_number: unit.part_number.clone(),
            software_number: unit.software_number.clone(),
            software_version: unit.software_version.clone(),
            hardware_number: unit.hardware_number.clone(),
            serial_number: unit.serial_number.clone(),
            unit_evidence: listed.map(|listed| listed.evidence),
            requests: vec![PlannedRequest {
                to: self.target.request_id(),
                bytes: request.clone(),
            }],
            stored: stored(&codes),
            codes,
            saved_records: first.parts.len() - 1,
            saved,
            saved_sha256,
            expected_after: EXPECTED_AFTER,
            nonce,
            adapter_voltages,
            unit_voltages,
            speeds,
            host_power,
            sources: operation.sources().to_vec(),
            notes,
            parts,
            digest,
        };
        records
            .append(
                &Record::new("plan")
                    .text("operation", operation.name())
                    .number("version", f64::from(operation.version()))
                    .text("digest", digest.to_string())
                    .bytes("nonce", &nonce)
                    .text("saved_sha256", saved_sha256.to_string())
                    .text("tool", format!("{} {}", tool.version, tool.commit))
                    .flag("unit_type_listed", listed.is_some())
                    .list(
                        "parts",
                        report
                            .parts
                            .iter()
                            .map(|(name, digest)| {
                                Field::List(vec![
                                    Field::Text((*name).to_owned()),
                                    Field::Text(digest.to_string()),
                                ])
                            })
                            .collect(),
                    ),
            )
            .map_err(audit)?;
        Ok(Plan {
            gate: self.gate,
            operation,
            vehicle: self.vehicle.clone(),
            target: self.target,
            codes_answer: first.codes_answer,
            report,
        })
    }

    /// For a write whose outcome was not recorded: reads the value back, twice, and
    /// holds it against `saved`, the value saved before that write. Reads only. It
    /// never completes a write and never repeats one.
    pub fn resolve(mut self, saved: &[u8], records: &mut dyn Records) -> Resolution {
        let found = match saved_codes_answer(saved) {
            Some(before) => self.read_back(records, &before),
            None => ReadBack::Unreadable(
                "the saved value of the record is not one this tool wrote".into(),
            ),
        };
        let _ = records.append(&read_back_record("resolved", &found));
        Resolution { found }
    }

    /// G4.5: the unit reports its default session.
    pub(super) fn default_session(&mut self, records: &mut dyn Records) -> Result<(), Refusal> {
        let [high, low] = ACTIVE_SESSION.to_be_bytes();
        let request = [READ_DATA_BY_IDENTIFIER, high, low];
        let messages = ask(self.adapter, records, &self.target, &request)?;
        let session = |why: &str| Refusal::new(Rule::Session, why);
        match answer_to(&messages, &request, 2) {
            Ok(Answer::Positive { data, .. }) if data == [DEFAULT_SESSION] => Ok(()),
            Ok(Answer::Positive { .. }) => Err(session(
                "the control unit is not in its default session: another tester may be \
                 connected",
            )),
            Ok(Answer::Negative { .. } | Answer::Silent) => Err(session(
                "the control unit does not report its session (data identifier F186), so \
                 it cannot be shown to be in its default session",
            )),
            Err(why) => Err(Refusal::new(
                Rule::Session,
                format!("reading the session: {why}"),
            )),
        }
    }

    /// One read of the answer to the code list.
    pub(super) fn read_codes(&mut self, records: &mut dyn Records) -> Result<Vec<u8>, Refusal> {
        let request = [READ_DTC_INFORMATION, BY_STATUS_MASK, EVERY_STATUS];
        let messages = ask(self.adapter, records, &self.target, &request)?;
        let value = |why: String| Refusal::new(Rule::Value, why);
        match answer_to(&messages, &request, 1) {
            Ok(Answer::Positive { message, .. }) => {
                codes_in(&message).map_err(|why| value(why.into()))?;
                Ok(message)
            }
            Ok(Answer::Negative { code, .. }) => Err(value(format!(
                "the control unit refused the read of its trouble codes (negative response \
                 code {code:02X})"
            ))),
            Ok(Answer::Silent) => Err(value(
                "the control unit did not answer the read of its trouble codes".into(),
            )),
            Err(why) => Err(value(format!("reading the trouble codes: {why}"))),
        }
    }

    /// G2.1 and G2.3 for a clear: every code with its status, and for each code with a
    /// stored status bit its snapshot records and its extended data records.
    pub(super) fn read_value(&mut self, records: &mut dyn Records) -> Result<ReadValue, Refusal> {
        let codes_answer = self.read_codes(records)?;
        let codes = codes_in(&codes_answer).map_err(|why| Refusal::new(Rule::Value, why))?;
        if stored(&codes) > MOST_STORED_CODES {
            return Err(Refusal::new(
                Rule::Value,
                format!(
                    "{} stored trouble codes, and the records of at most \
                     {MOST_STORED_CODES} are read and saved for one clear",
                    stored(&codes)
                ),
            ));
        }
        let mut parts = vec![(
            vec![READ_DTC_INFORMATION, BY_STATUS_MASK, EVERY_STATUS],
            codes_answer.clone(),
        )];
        for code in codes.iter().filter(|code| code.status & STORED_BITS != 0) {
            for report in [SNAPSHOT_RECORDS, EXTENDED_DATA_RECORDS] {
                let [first, second, third] = code.code;
                let request = [
                    READ_DTC_INFORMATION,
                    report,
                    first,
                    second,
                    third,
                    EVERY_RECORD,
                ];
                let messages = ask(self.adapter, records, &self.target, &request)?;
                let value = |why: String| Refusal::new(Rule::Value, why);
                let answer = match answer_to(&messages, &request, 1) {
                    Ok(Answer::Positive { message, .. }) => message,
                    // The unit has no such record, or does not make this report.
                    Ok(Answer::Negative { message, code }) if NOT_OFFERED.contains(&code) => {
                        message
                    }
                    Ok(Answer::Negative { code, .. }) => {
                        return Err(value(format!(
                            "the control unit refused the read of the records of a trouble \
                             code (report {report:02X}, negative response code {code:02X})"
                        )))
                    }
                    Ok(Answer::Silent) => {
                        return Err(value(format!(
                            "the control unit did not answer the read of the records of a \
                             trouble code (report {report:02X})"
                        )))
                    }
                    Err(why) => {
                        return Err(value(format!(
                            "reading the records of a trouble code (report {report:02X}): \
                             {why}"
                        )))
                    }
                };
                parts.push((request.to_vec(), answer));
            }
        }
        Ok(ReadValue {
            codes_answer,
            parts,
        })
    }

    /// One reading of the adapter's voltage, recorded and held against the limits.
    pub(super) fn adapter_voltage(&mut self, records: &mut dyn Records) -> Result<f32, Refusal> {
        let reading = self.adapter.voltage();
        let record = match &reading {
            Ok(volts) => Record::new("voltage").number("adapter_volts", f64::from(*volts)),
            Err(error) => Record::new("voltage").text("error", error.to_string()),
        };
        records.append(&record).map_err(audit)?;
        let volts = reading.map_err(|error| {
            Refusal::new(
                Rule::AdapterVoltage,
                format!(
                    "the adapter's voltage could not be read: {}",
                    in_words(&error)
                ),
            )
        })?;
        let refuse = |why: String| Err(Refusal::new(Rule::AdapterVoltage, why));
        if volts < NOTHING_CONNECTED {
            return refuse(format!(
                "the adapter reads {volts:.1} V: nothing is connected to the battery pin"
            ));
        }
        if volts < ADAPTER_VOLTAGE_FLOOR {
            return refuse(format!(
                "the adapter reads {volts:.1} V, below {ADAPTER_VOLTAGE_FLOOR:.1} V"
            ));
        }
        if volts > VOLTAGE_CEILING {
            return refuse(format!(
                "the adapter reads {volts:.1} V, above {VOLTAGE_CEILING:.1} V"
            ));
        }
        Ok(volts)
    }

    /// G3.1: five readings over five seconds, each within the limits and all within
    /// the spread. The line has to stay silent between them.
    pub(super) fn adapter_voltages(
        &mut self,
        records: &mut dyn Records,
    ) -> Result<Vec<f32>, Refusal> {
        let mut readings = Vec::with_capacity(VOLTAGE_READINGS);
        for index in 0..VOLTAGE_READINGS {
            if index > 0 {
                self.adapter
                    .stay_idle_for(VOLTAGE_SPACING)
                    .map_err(|error| {
                        Refusal::new(
                            Rule::Adapter,
                            format!(
                                "the adapter did not stay idle between two voltage \
                                 readings: {}",
                                in_words(&error)
                            ),
                        )
                    })?;
            }
            readings.push(self.adapter_voltage(records)?);
        }
        let lowest = readings.iter().copied().fold(f32::INFINITY, f32::min);
        let highest = readings.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        // Compared in hundredths of a volt, which is what the adapter prints.
        if ((highest - lowest) * 100.0).round() > ADAPTER_VOLTAGE_SPREAD * 100.0 {
            return Err(Refusal::new(
                Rule::AdapterVoltage,
                format!(
                    "the adapter's readings range from {lowest:.1} V to {highest:.1} V, \
                     more than {ADAPTER_VOLTAGE_SPREAD:.1} V apart: the supply is not \
                     stable"
                ),
            ));
        }
        Ok(readings)
    }

    /// G3.2: the voltage that control units report over the legislated address (OBD
    /// service 01, PID 42), where one does.
    pub(super) fn unit_voltages(
        &mut self,
        records: &mut dyn Records,
        adapter_volts: f32,
    ) -> Result<Vec<(u32, f32)>, Refusal> {
        let messages = ask(self.adapter, records, &self.functional, &OBD_MODULE_VOLTAGE)?;
        let mut voltages = Vec::new();
        for (id, data) in functional_answers(&messages, &OBD_MODULE_VOLTAGE) {
            let refuse = |why: String| Err(Refusal::new(Rule::UnitVoltage, why));
            let [high, low] = data[..] else {
                return refuse("a control module voltage that is not two bytes".into());
            };
            let volts = f32::from(u16::from_be_bytes([high, low])) / 1000.0;
            if volts < UNIT_VOLTAGE_FLOOR {
                return refuse(format!(
                    "a control unit reports {volts:.1} V, below {UNIT_VOLTAGE_FLOOR:.1} V"
                ));
            }
            if volts > VOLTAGE_CEILING {
                return refuse(format!(
                    "a control unit reports {volts:.1} V, above {VOLTAGE_CEILING:.1} V"
                ));
            }
            if ((volts - adapter_volts).abs() * 100.0).round() > UNIT_VOLTAGE_DIFFERENCE * 100.0 {
                return refuse(format!(
                    "a control unit reports {volts:.1} V and the adapter reads \
                     {adapter_volts:.1} V: more than {UNIT_VOLTAGE_DIFFERENCE:.1} V apart, \
                     so one of the two is wrong"
                ));
            }
            voltages.push((id, volts));
        }
        Ok(voltages)
    }

    /// G4.10: the vehicle speed (OBD service 01, PID 0D) has to be read from at least
    /// one control unit, and every unit that reports it has to report zero.
    pub(super) fn standing_still(
        &mut self,
        records: &mut dyn Records,
    ) -> Result<Vec<(u32, u8)>, Refusal> {
        let messages = ask(self.adapter, records, &self.functional, &OBD_SPEED)?;
        let mut speeds = Vec::new();
        for (id, data) in functional_answers(&messages, &OBD_SPEED) {
            let [speed] = data[..] else {
                return Err(Refusal::new(
                    Rule::Moving,
                    "a vehicle speed that is not one byte",
                ));
            };
            speeds.push((id, speed));
        }
        if speeds.is_empty() {
            return Err(Refusal::new(
                Rule::Moving,
                "the vehicle speed could not be read (OBD service 01, PID 0D), so the \
                 vehicle cannot be shown to stand still",
            ));
        }
        if let Some((_, speed)) = speeds.iter().find(|(_, speed)| *speed != 0) {
            return Err(Refusal::new(
                Rule::Moving,
                format!("the vehicle is moving: a control unit reports {speed} km/h"),
            ));
        }
        Ok(speeds)
    }

    /// G2.5: reads the code list twice and holds it against the answer saved before
    /// the write and the value expected after it.
    pub(super) fn read_back(&mut self, records: &mut dyn Records, before: &[u8]) -> ReadBack {
        let unreadable = |refusal: Refusal| ReadBack::Unreadable(refusal.why);
        let first = match self.read_codes(records) {
            Ok(answer) => answer,
            Err(refusal) => return unreadable(refusal),
        };
        let second = match self.read_codes(records) {
            Ok(answer) => answer,
            Err(refusal) => return unreadable(refusal),
        };
        if first != second {
            return ReadBack::Unreadable(
                "two reads of the trouble codes after the write did not return the same \
                 bytes"
                    .into(),
            );
        }
        match codes_in(&first) {
            Ok(codes) if stored(&codes) == 0 => ReadBack::AsExpected,
            Ok(_) if first == before => ReadBack::Unchanged,
            Ok(_) => ReadBack::Other(first),
            Err(why) => ReadBack::Unreadable(why.into()),
        }
    }
}

/// The name of the part of a digest that is the random value of one dry run.
pub(super) const DRY_RUN_PART: &str = "dry run";

/// The digest over the parts of a plan: a line that names the format, then each part's
/// name and SHA-256.
pub(super) fn digest_of(parts: &[(&'static str, Digest)]) -> Digest {
    let mut covered = b"obdkit-plan 1\n".to_vec();
    for (name, digest) in parts {
        covered.extend_from_slice(format!("{name}:{digest}\n").as_bytes());
    }
    Digest::of(&covered)
}

/// G3.5: the host is on mains power, or its battery is at the floor or above.
pub(super) fn host_power(host: &mut dyn Host) -> Result<Power, Refusal> {
    let power = host.power().map_err(|why| {
        Refusal::new(
            Rule::HostPower,
            format!("the power state of this computer cannot be read: {why}"),
        )
    })?;
    match power {
        Power::Mains => Ok(power),
        Power::Battery { percent } if percent >= HOST_BATTERY_FLOOR => Ok(power),
        Power::Battery { percent } => Err(Refusal::new(
            Rule::HostPower,
            format!(
                "this computer runs on its battery at {percent} %, below \
                 {HOST_BATTERY_FLOOR} %: connect it to mains power"
            ),
        )),
    }
}

/// The record of a read back.
pub(super) fn read_back_record(kind: &'static str, read_back: &ReadBack) -> Record {
    let record = Record::new(kind);
    match read_back {
        ReadBack::Unchanged => record.text("found", "unchanged").flag("resolved", true),
        ReadBack::UnchangedTooSoon => record
            .text("found", "unchanged")
            .text(
                "why",
                "the control unit may still have been at work on the write: its last \
                 answer was response pending, or the adapter stopped listening in a way \
                 of its own",
            )
            .flag("resolved", false),
        ReadBack::AsExpected => record.text("found", "as expected").flag("resolved", true),
        ReadBack::Other(bytes) => record
            .text("found", "other")
            .bytes("value", bytes)
            .flag("resolved", true),
        ReadBack::Unreadable(why) => record
            .text("found", "unreadable")
            .text("why", why.clone())
            .flag("resolved", false),
    }
}

/// The answer to the code list in a saved value, which is its first part.
pub(super) fn saved_codes_answer(saved: &[u8]) -> Option<Vec<u8>> {
    let rest = saved.strip_prefix(b"obdkit-saved-value 1\n")?;
    let request_length = usize::from(u16::from_be_bytes([*rest.first()?, *rest.get(1)?]));
    let rest = rest.get(2 + request_length..)?;
    let length = u32::from_be_bytes([*rest.first()?, *rest.get(1)?, *rest.get(2)?, *rest.get(3)?]);
    let answer = rest.get(4..4 + usize::try_from(length).ok()?)?;
    codes_in(answer).ok()?;
    Some(answer.to_vec())
}

/// G4.9: listens on the unit's request identifier and on the functional request
/// identifier. The gate sends nothing while it listens, so a frame there is another
/// tester's.
pub(super) fn listen_for_a_second_tester(
    adapter: &mut Adapter,
    records: &mut dyn Records,
    protocol: Protocol,
    target: &CanTarget,
    functional: &CanTarget,
) -> Result<(), Refusal> {
    let failed = |why: String| Refusal::new(Rule::ListenFailed, why);
    let Some(preset) = raw_preset(protocol) else {
        return Err(failed(
            "the adapter has no raw preset at the bit rate of this protocol, so the bus \
             cannot be listened to for a second tester"
                .into(),
        ));
    };
    let filters = [
        IdFilter::exactly(target.request_id()),
        IdFilter::exactly(functional.request_id()),
    ];
    let listen = Listen::new(preset, &filters).map_err(|error| failed(in_words(&error)))?;
    let limits = ListenLimits::new(1, LISTEN_TIME).map_err(|error| failed(in_words(&error)))?;
    let heard = adapter.listen(&listen, limits);
    let record = Record::new("listen").list(
        "identifiers",
        vec![
            Field::Text(target.request_id().to_string()),
            Field::Text(functional.request_id().to_string()),
        ],
    );
    let record = match &heard {
        Ok(capture) => record.list(
            "frames",
            capture
                .frames
                .iter()
                .map(|frame| {
                    Field::List(vec![
                        Field::Text(frame.id.to_string()),
                        Field::Bytes(frame.data.clone()),
                    ])
                })
                .collect(),
        ),
        Err(error) => record.text("error", error.to_string()),
    };
    records.append(&record).map_err(audit)?;
    let capture = heard.map_err(|error| {
        failed(format!(
            "the bus could not be listened to for a second tester: {}",
            in_words(&error)
        ))
    })?;
    match capture.frames.first() {
        None => Ok(()),
        Some(frame) => Err(Refusal::new(
            Rule::SecondTester,
            format!(
                "a frame was heard on {}, an identifier a tester sends on: another \
                 tester is connected",
                frame.id
            ),
        )),
    }
}

fn upper_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

impl Plan {
    /// The digest of the plan (`docs/write-gate.md`, G5.1): a SHA-256 over the
    /// operation name and version, the vehicle identification number, the unit's
    /// identifiers and identification, the request bytes, the saved value, the value
    /// expected after, the tool's version and commit, and a random value drawn for
    /// this plan. A plan made for an execute takes the value of the dry run it is
    /// confirmed against, in [`Plan::confirm`].
    pub fn digest(&self) -> Digest {
        self.report.digest
    }

    /// What a dry run prints.
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// The gate that made the plan.
    pub(super) fn gate(&self) -> u64 {
        self.gate
    }

    /// The operation, an entry of the closed list.
    pub(super) fn operation(&self) -> &'static Operation {
        self.operation
    }

    /// The vehicle the plan was made for.
    pub(super) fn vehicle(&self) -> &Vehicle {
        &self.vehicle
    }

    /// The control unit the plan was made for.
    pub(super) fn target(&self) -> CanTarget {
        self.target
    }

    /// The answer to the read of the code list when the plan was made.
    pub(super) fn codes_answer(&self) -> &[u8] {
        &self.codes_answer
    }

    /// The plan with the random value `nonce` of a dry run in place of its own. Its
    /// digest is then that dry run's only if everything else that was read now is
    /// what was read then.
    pub(super) fn with_dry_run_value(mut self, nonce: [u8; 16]) -> Plan {
        self.report.nonce = nonce;
        for (name, digest) in &mut self.report.parts {
            if *name == DRY_RUN_PART {
                *digest = Digest::of(&nonce);
            }
        }
        self.report.digest = digest_of(&self.report.parts);
        self
    }

    /// Keeps the record of the dry run, with the saved value, and returns only after
    /// it is on disk (G2.2, G5.2).
    pub fn save(&self, records: &mut dyn Records) -> Result<(), Refusal> {
        let saved = records
            .save(&self.report)
            .and_then(|()| {
                records.append(
                    &Record::new("saved")
                        .text("sha256", self.report.saved_sha256.to_string())
                        .number("bytes", self.report.saved.len() as f64)
                        .text("digest", self.report.digest.to_string()),
                )
            })
            .map_err(audit);
        saved.map_err(|refusal| refused(records, refusal))
    }

    /// Whether the plan can be executed at all: the unit's type is on the operation's
    /// list (G4.3), and the tool was built from a commit.
    pub fn executable(&self) -> Result<(), Refusal> {
        if self.report.unit_evidence.is_none() {
            return Err(Refusal::new(
                Rule::UnitNotListed,
                "this unit type (its part number and software numbers) is not on the \
                 operation's list: there is no evidence for it yet, and so no write",
            ));
        }
        if !self.report.tool.is_from_a_commit() {
            return Err(Refusal::new(
                Rule::Tool,
                "this tool was not built from a commit with unchanged sources, and only \
                 such a build executes a plan",
            ));
        }
        Ok(())
    }
}
