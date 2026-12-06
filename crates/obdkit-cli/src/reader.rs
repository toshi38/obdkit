//! Reading the values a definitions file describes.
//!
//! A [`Plan`] turns chosen values into requests before anything is sent: each request is
//! an [`obdkit_stn::ReadRequest`] built from the definition, each target an
//! [`obdkit_stn::CanTarget`] built from the control unit's identifiers. A value the plan
//! cannot build a request for has a [`ValueError`] and is never asked for. Values of one
//! control unit that share a request are read with one request.
//!
//! [`Plan::read`] sends the requests through an [`obdkit_diag::Transport`] and gives back
//! a [`Reading`] per value: the decoded value or the reason there is none, always together
//! with the definition, its control unit and its source, so whoever prints it can say
//! where the definition came from and whether anyone has seen it hold.

use crate::device::bit_rate;
use obdkit_defs::{
    ControlUnit, DecodeError, Decoded, Definitions, Source, ValueDefinition, Verification,
};
use obdkit_diag::{Kwp, Obd, Stray, Transport, Uds, UnitResult};
use obdkit_stn::{CanId, CanTarget, IdBits, Message, Protocol, ReadRequest, Responders};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

/// Longest request the driver sends: one ISO 15765-2 single frame.
const MAX_REQUEST: usize = 7;
/// OBD service 01, current data.
const CURRENT_DATA: u8 = 0x01;
/// OBD service 09, vehicle information.
const VEHICLE_INFORMATION: u8 = 0x09;

/// Which values to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// The values with these identifiers, in this order.
    Values(Vec<String>),
    /// Every value of the control unit with this identifier, in file order.
    ControlUnit(String),
}

/// Why nothing can be read for a selection. Nothing is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The file has no value with this identifier.
    UnknownValue(String),
    /// The file has no control unit with this identifier.
    UnknownControlUnit(String),
    /// The control unit has no values.
    NoValues(String),
    /// No value was named.
    Nothing,
    /// A value was named twice.
    Repeated(String),
    /// The protocol has 29-bit identifiers. Definitions have 11-bit ones.
    IdentifierLength,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::UnknownValue(id) => write!(f, "the file has no value `{id}`"),
            PlanError::UnknownControlUnit(id) => write!(f, "the file has no control unit `{id}`"),
            PlanError::NoValues(id) => write!(f, "the file has no values for control unit `{id}`"),
            PlanError::Nothing => f.write_str("no value was named"),
            PlanError::Repeated(id) => write!(f, "the value `{id}` is named twice"),
            PlanError::IdentifierLength => f.write_str(
                "definitions address control units with 11-bit identifiers; choose a \
                 protocol with 11-bit identifiers",
            ),
        }
    }
}

/// Why one value has no reading.
#[derive(Debug, Clone)]
pub enum ValueError {
    /// The definition is limited to model years that do not include the vehicle's.
    ModelYear { year: u16 },
    /// The control unit is on a bus with another bit rate than the selected protocol.
    BitRate { control_unit: u32, protocol: u32 },
    /// The control unit's response identifier is not known, so its answers cannot be told
    /// from anything else on the bus.
    NoResponseIdentifier,
    /// The driver does not send to these identifiers.
    TargetRefused(String),
    /// The request is longer than the driver sends.
    RequestTooLong { length: usize },
    /// The driver, or the reader, does not send this request.
    RequestRefused(String),
    /// Another chosen value has the same request to a control unit with another request
    /// identifier and the same response identifier: an answer from that identifier could
    /// be the other unit's, so neither is asked. `other` is the other control unit.
    SharedResponse { other: String },
    /// The exchange with the control unit failed: no answer, a negative response, an
    /// answer announced as pending that never came, or a message that is not the answer.
    /// Values that share a request share this error.
    Exchange(Rc<obdkit_diag::Error>),
    /// The answer does not hold the value the definition describes. `response` is the
    /// answer as received.
    Decode {
        error: DecodeError,
        response: Vec<u8>,
    },
    /// The driver failed on this value's request, which ended the reading.
    Driver(Rc<obdkit_stn::Error>),
    /// Not asked: the driver failed on an earlier request.
    NotAsked,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueError::ModelYear { year } => {
                write!(f, "the definition does not apply to model year {year}")
            }
            ValueError::BitRate {
                control_unit,
                protocol,
            } => write!(
                f,
                "the control unit is on a bus at {control_unit} bit/s and the selected \
                 protocol runs at {protocol} bit/s"
            ),
            ValueError::NoResponseIdentifier => f.write_str(
                "the control unit's response identifier is not known, so it cannot be asked",
            ),
            ValueError::TargetRefused(why) => write!(f, "the driver refuses the target: {why}"),
            ValueError::RequestTooLong { length } => write!(
                f,
                "the request is {length} bytes long and at most {MAX_REQUEST} can be sent"
            ),
            ValueError::RequestRefused(why) => write!(f, "the request is refused: {why}"),
            ValueError::SharedResponse { other } => write!(
                f,
                "control unit `{other}` answers from the same identifier, has another \
                 request identifier and is asked the same request, so an answer could be \
                 its; neither is asked"
            ),
            ValueError::Exchange(error) => write!(f, "{error}"),
            ValueError::Decode { error, .. } => write!(f, "{error}"),
            ValueError::Driver(error) => write!(f, "the adapter failed: {error}"),
            ValueError::NotAsked => {
                f.write_str("not asked: the adapter failed on an earlier request")
            }
        }
    }
}

/// A part of what a reading rests on that can be unverified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The value's definition: its request, its bits and their meaning.
    Definition,
    /// The control unit's entry: its identifiers and its bus.
    ControlUnit,
}

impl Part {
    /// The part in words.
    pub fn name(self) -> &'static str {
        match self {
            Part::Definition => "definition",
            Part::ControlUnit => "control unit",
        }
    }
}

/// One value: what it is, where its definition came from, and what was read.
#[derive(Debug, Clone)]
pub struct Reading<'d> {
    pub value: &'d ValueDefinition,
    pub control_unit: &'d ControlUnit,
    /// The source the value's provenance names.
    pub source: &'d Source,
    /// The definition is limited to some model years and no model year was given to check
    /// it against.
    pub model_years_unchecked: bool,
    pub result: Result<Decoded, ValueError>,
}

impl Reading<'_> {
    /// The parts of the reading nobody has seen hold on a vehicle: the value's definition,
    /// its control unit's entry, both or neither.
    pub fn unverified(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        if self.value.provenance.verification == Verification::Unverified {
            parts.push(Part::Definition);
        }
        if self.control_unit.provenance.verification == Verification::Unverified {
            parts.push(Part::ControlUnit);
        }
        parts
    }

    /// The weaker of the verification of the definition and of its control unit: a value
    /// counts as observed on a vehicle only when both are.
    pub fn verification(&self) -> Verification {
        if self.unverified().is_empty() {
            Verification::ObservedOnVehicle
        } else {
            Verification::Unverified
        }
    }

    /// Whether any part of the reading is unverified.
    pub fn is_unverified(&self) -> bool {
        self.verification() == Verification::Unverified
    }
}

/// What [`Plan::read`] brings back.
#[derive(Debug)]
pub struct Readings<'d> {
    /// One reading per chosen value, in the order of the selection.
    pub readings: Vec<Reading<'d>>,
    /// Messages that came back and were not taken as an answer.
    pub strays: Vec<Stray>,
    /// The failure of the driver that ended the reading, if one did. The value it
    /// happened on has it as [`ValueError::Driver`], and the values after it are
    /// [`ValueError::NotAsked`].
    pub stopped: Option<Rc<obdkit_stn::Error>>,
}

struct Entry<'d> {
    value: &'d ValueDefinition,
    control_unit: &'d ControlUnit,
    source: &'d Source,
    model_years_unchecked: bool,
    /// The request that answers the value, as an index into the plan's requests.
    request: Result<usize, ValueError>,
}

/// The requests that read a selection of values, built and checked, not yet sent.
pub struct Plan<'d> {
    entries: Vec<Entry<'d>>,
    requests: Vec<(CanTarget, ReadRequest)>,
}

/// A chosen value, with the request that would read it.
type Wanted<'d> = (
    &'d ValueDefinition,
    &'d ControlUnit,
    &'d Source,
    Result<(CanTarget, ReadRequest), ValueError>,
);

impl<'d> Plan<'d> {
    /// Plans the reading of `selection` from `definitions` on `protocol`.
    ///
    /// With a `model_year`, a value whose definition is limited to other model years is
    /// not read.
    pub fn new(
        definitions: &'d Definitions,
        selection: &Selection,
        protocol: Protocol,
        model_year: Option<u16>,
    ) -> Result<Plan<'d>, PlanError> {
        if protocol.id_bits() != IdBits::Eleven {
            return Err(PlanError::IdentifierLength);
        }
        let values: Vec<&ValueDefinition> = match selection {
            Selection::Values(ids) => {
                if ids.is_empty() {
                    return Err(PlanError::Nothing);
                }
                let mut named = HashSet::new();
                let mut values = Vec::new();
                for id in ids {
                    if !named.insert(id) {
                        return Err(PlanError::Repeated(id.clone()));
                    }
                    values.push(
                        definitions
                            .value(id)
                            .ok_or_else(|| PlanError::UnknownValue(id.clone()))?,
                    );
                }
                values
            }
            Selection::ControlUnit(id) => {
                if definitions.control_unit(id).is_none() {
                    return Err(PlanError::UnknownControlUnit(id.clone()));
                }
                let values: Vec<_> = definitions
                    .values
                    .iter()
                    .filter(|value| value.control_unit == *id)
                    .collect();
                if values.is_empty() {
                    return Err(PlanError::NoValues(id.clone()));
                }
                values
            }
        };

        let mut wanted: Vec<Wanted<'d>> = Vec::new();
        for value in values {
            // A loaded file has the control unit and the source of each of its values. One
            // put together in memory may not.
            let control_unit = definitions
                .control_unit(&value.control_unit)
                .ok_or_else(|| PlanError::UnknownControlUnit(value.control_unit.clone()))?;
            let source = definitions
                .sources
                .get(&value.provenance.source)
                .ok_or_else(|| PlanError::UnknownValue(value.id.clone()))?;
            let request = request_for(value, control_unit, protocol, model_year);
            wanted.push((value, control_unit, source, request));
        }

        let shared = shared_responses(&wanted);
        let mut plan = Plan {
            entries: Vec::new(),
            requests: Vec::new(),
        };
        for ((value, control_unit, source, request), other) in wanted.into_iter().zip(shared) {
            let request = match (request, other) {
                (Err(error), _) => Err(error),
                (Ok(_), Some(other)) => Err(ValueError::SharedResponse { other }),
                (Ok(wanted), None) => Ok(plan.index_of(wanted)),
            };
            plan.entries.push(Entry {
                value,
                control_unit,
                source,
                model_years_unchecked: value.model_years.is_some() && model_year.is_none(),
                request,
            });
        }
        Ok(plan)
    }

    /// Where `wanted` is among the requests, added if it is not there yet.
    fn index_of(&mut self, wanted: (CanTarget, ReadRequest)) -> usize {
        match self.requests.iter().position(|known| *known == wanted) {
            Some(at) => at,
            None => {
                self.requests.push(wanted);
                self.requests.len() - 1
            }
        }
    }

    /// Every request the plan will send, in order, with its target.
    pub fn requests(&self) -> impl Iterator<Item = (&CanTarget, &ReadRequest)> {
        self.requests
            .iter()
            .map(|(target, request)| (target, request))
    }

    /// Sends each request once and decodes every value from the answer to its request.
    ///
    /// A failure of the driver ends the reading: it says nothing about one value and
    /// everything about whether more can be sent. What was read before it is kept, and
    /// the failure is in [`Readings::stopped`].
    pub fn read<T: Transport + ?Sized>(self, transport: &mut T) -> Readings<'d> {
        let mut strays = Vec::new();
        let mut answers: Vec<Result<Vec<u8>, ValueError>> = Vec::new();
        let mut stopped = None;
        for (target, request) in &self.requests {
            if stopped.is_some() {
                answers.push(Err(ValueError::NotAsked));
                continue;
            }
            match answer(transport, target, request, &mut strays) {
                Err(obdkit_diag::Error::Driver(error)) => {
                    let error = Rc::new(error);
                    answers.push(Err(ValueError::Driver(Rc::clone(&error))));
                    stopped = Some(error);
                }
                other => answers.push(other.map_err(|error| ValueError::Exchange(Rc::new(error)))),
            }
        }
        let readings = self
            .entries
            .into_iter()
            .map(|entry| {
                let result = entry.request.and_then(|at| match &answers[at] {
                    Ok(response) => {
                        entry
                            .value
                            .decode(response)
                            .map_err(|error| ValueError::Decode {
                                error,
                                response: response.clone(),
                            })
                    }
                    Err(error) => Err(error.clone()),
                });
                Reading {
                    value: entry.value,
                    control_unit: entry.control_unit,
                    source: entry.source,
                    model_years_unchecked: entry.model_years_unchecked,
                    result,
                }
            })
            .collect();
        Readings {
            readings,
            strays,
            stopped,
        }
    }
}

/// The request and target for one value, or why there is none.
fn request_for(
    value: &ValueDefinition,
    control_unit: &ControlUnit,
    protocol: Protocol,
    model_year: Option<u16>,
) -> Result<(CanTarget, ReadRequest), ValueError> {
    if let (Some(year), Some(years)) = (model_year, &value.model_years) {
        if !years.includes(year) {
            return Err(ValueError::ModelYear { year });
        }
    }
    if let Some(rate) = control_unit.bit_rate {
        if rate != bit_rate(protocol) {
            return Err(ValueError::BitRate {
                control_unit: rate,
                protocol: bit_rate(protocol),
            });
        }
    }
    let response = control_unit
        .response_id
        .ok_or(ValueError::NoResponseIdentifier)?;
    let target = target(control_unit.request_id, response)?;
    let request = read_request(&value.request.bytes())?;
    Ok((target, request))
}

/// A response identifier and the request bytes answered from it.
type Asked = (CanId, Vec<u8>);

/// For each chosen value, the control unit it is ambiguous with, if any: one with another
/// request identifier, the same response identifier and the same request. A late answer
/// to one of the two could be taken for the other's.
fn shared_responses(wanted: &[Wanted]) -> Vec<Option<String>> {
    let key = |target: &CanTarget, request: &ReadRequest| match target.responders() {
        Responders::One(response) => Some((response, request.bytes().to_vec())),
        Responders::ObdFunctional | Responders::ObdFunctional29Bit => None,
    };
    let mut askers: HashMap<Asked, Vec<(CanId, &str)>> = HashMap::new();
    for (_, control_unit, _, request) in wanted {
        if let Ok((target, request)) = request {
            if let Some(key) = key(target, request) {
                askers
                    .entry(key)
                    .or_default()
                    .push((target.request_id(), control_unit.id.as_str()));
            }
        }
    }
    wanted
        .iter()
        .map(|(_, _, _, request)| {
            let (target, request) = request.as_ref().ok()?;
            askers
                .get(&key(target, request)?)?
                .iter()
                .find(|(asked, _)| *asked != target.request_id())
                .map(|(_, other)| (*other).to_owned())
        })
        .collect()
}

/// The target for one control unit, if the driver takes its identifiers.
fn target(request: u16, response: u16) -> Result<CanTarget, ValueError> {
    let id = |raw: u16| {
        CanId::new(u32::from(raw)).ok_or_else(|| {
            ValueError::TargetRefused(format!("{raw:X} is not an 11-bit identifier"))
        })
    };
    CanTarget::physical(id(request)?, id(response)?)
        .map_err(|error| ValueError::TargetRefused(refusal(error)))
}

/// The request with `bytes`, if the driver sends it and the reader can read its answer.
fn read_request(bytes: &[u8]) -> Result<ReadRequest, ValueError> {
    if bytes.len() > MAX_REQUEST {
        return Err(ValueError::RequestTooLong {
            length: bytes.len(),
        });
    }
    if let [VEHICLE_INFORMATION, info_type] = bytes {
        if info_type % 0x20 == 0 {
            return Err(ValueError::RequestRefused(format!(
                "information type {info_type:02X} lists the supported information types \
                 and has no data items to read a value from"
            )));
        }
    }
    ReadRequest::new(bytes).map_err(|error| ValueError::RequestRefused(refusal(error)))
}

/// The driver's reason for refusing, without its own "request refused" in front.
fn refusal(error: obdkit_stn::Error) -> String {
    match error {
        obdkit_stn::Error::RequestRefused(why) => why,
        other => other.to_string(),
    }
}

/// Sends `request` and returns the complete positive answer: the response service byte,
/// the repeated identifier, then the data.
///
/// Every service goes through the diagnostic services layer, which sorts the messages
/// that come back (`docs/diagnostics.md`, "From messages to answers"): services 22, 21
/// and 1A with [`Uds`] and [`Kwp`], services 01 and 09 with [`Obd`] on the control unit's
/// target. For services 01 and 09 the layer has no read of a record as bytes, so the
/// answer is taken from the message the layer accepted (see [`obd_answer`]).
fn answer<T: Transport + ?Sized>(
    transport: &mut T,
    target: &CanTarget,
    request: &ReadRequest,
    strays: &mut Vec<Stray>,
) -> obdkit_diag::Result<Vec<u8>> {
    let service = request.service();
    let identifier = &request.bytes()[1..];
    let data = match (service, identifier) {
        (0x22, &[high, low]) => {
            let mut uds = Uds::new(transport, *target)?;
            let data = uds.read_data_by_identifier(u16::from_be_bytes([high, low]));
            strays.extend_from_slice(uds.strays());
            data?
        }
        (0x21 | 0x1A, &[identifier]) => {
            let mut kwp = Kwp::new(transport, *target)?;
            let data = if service == 0x21 {
                kwp.read_data_by_local_identifier(identifier)
            } else {
                kwp.read_ecu_identification(identifier)
            };
            strays.extend_from_slice(kwp.strays());
            data?
        }
        (CURRENT_DATA | VEHICLE_INFORMATION, &[identifier]) => {
            return obd_answer(transport, target, service, identifier, strays)
        }
        _ => {
            return Err(obdkit_diag::Error::Refused(format!(
                "the reader has no read for service {service:02X} with a {}-byte identifier",
                identifier.len()
            )))
        }
    };
    let mut response = vec![service.wrapping_add(0x40)];
    response.extend_from_slice(identifier);
    response.extend_from_slice(&data);
    Ok(response)
}

/// A transport that keeps the messages of the latest request it carried.
struct Kept<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    messages: Vec<Message>,
}

impl<T: Transport + ?Sized> Transport for Kept<'_, T> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        self.messages = self.transport.request(target, request)?;
        Ok(self.messages.clone())
    }
}

/// Reads PID or information type `identifier` of service 01 or 09 from the one control
/// unit of `target`, through [`Obd`].
///
/// The layer checks the answer: for service 01 [`Obd::current_data`], which requires the
/// length SAE J1979 gives a PID it decodes and at least one byte for any other PID; for
/// service 09 [`Obd::vehicle_info_raw`], which requires a count that divides the bytes
/// after it into that many items of equal length (none for a count of 0). Only when it
/// accepts the answer is the message it accepted returned: the one positive response
/// that repeats the identifier.
fn obd_answer<T: Transport + ?Sized>(
    transport: &mut T,
    target: &CanTarget,
    service: u8,
    identifier: u8,
    strays: &mut Vec<Stray>,
) -> obdkit_diag::Result<Vec<u8>> {
    let mut kept = Kept {
        transport,
        messages: Vec::new(),
    };
    let (outcome, set_aside) = {
        let mut obd = Obd::with_target(&mut kept, *target);
        let outcome = if service == CURRENT_DATA {
            obd.current_data(identifier).map(outcomes)
        } else {
            obd.vehicle_info_raw(identifier).map(outcomes)
        };
        (outcome, obd.strays().to_vec())
    };
    strays.extend(set_aside);
    let mut units = outcome?.into_iter();
    match (units.next(), units.next()) {
        (Some(unit), None) => unit.result?,
        (None, _) => return Err(obdkit_diag::Error::NoAnswer { service }),
        // A target of one control unit admits one identifier.
        (Some(_), Some(_)) => {
            return Err(obdkit_diag::Error::Refused(
                "answers from more than one control unit to a request to one".into(),
            ))
        }
    }
    let head = [service.wrapping_add(0x40), identifier];
    let mut accepted = kept
        .messages
        .into_iter()
        .filter(|message| message.data.starts_with(&head));
    match (accepted.next(), accepted.next()) {
        (Some(message), None) => Ok(message.data),
        _ => Err(obdkit_diag::Error::Refused(
            "the answer the services layer accepted is not among the messages".into(),
        )),
    }
}

/// Each control unit's outcome, without what was decoded from it.
fn outcomes<V>(units: Vec<UnitResult<V>>) -> Vec<UnitResult<()>> {
    units
        .into_iter()
        .map(|unit| UnitResult {
            unit: unit.unit,
            result: unit.result.map(|_| ()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{physical, Fake, DEFINITIONS as FILE};
    use obdkit_defs::model::Request;
    use obdkit_diag::{AnswerFault, NegativeResponseCode};

    const HS: Protocol = Protocol::HsCan500Kbps;

    fn file() -> Definitions {
        Definitions::from_json(FILE).unwrap()
    }

    fn names(ids: &[&str]) -> Selection {
        Selection::Values(ids.iter().map(|id| id.to_string()).collect())
    }

    fn battery() -> CanTarget {
        physical(0x7E5, 0x7ED)
    }

    fn engine() -> CanTarget {
        physical(0x7E0, 0x7E8)
    }

    /// Reads `selection` from the made-up file against `fake` and checks every scripted
    /// request was made.
    fn read<'d>(
        definitions: &'d Definitions,
        selection: &Selection,
        mut fake: Fake,
    ) -> Readings<'d> {
        let plan = Plan::new(definitions, selection, HS, None).unwrap();
        let readings = plan.read(&mut fake);
        fake.finish();
        assert!(readings.stopped.is_none());
        readings
    }

    fn number(reading: &Reading) -> f64 {
        match &reading.result {
            Ok(Decoded::Number(number)) => *number,
            other => panic!("expected a number, got {other:?}"),
        }
    }

    fn exchange_error<'r>(reading: &'r Reading) -> &'r obdkit_diag::Error {
        match &reading.result {
            Err(ValueError::Exchange(error)) => error,
            other => panic!("expected an exchange error, got {other:?}"),
        }
    }

    #[test]
    fn a_value_comes_back_with_its_unit_provenance_and_verification() {
        let definitions = file();
        let fake = Fake::new().on(
            battery(),
            &[0x22, 0x1E, 0x3B],
            &[(0x7ED, &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x01])],
        );
        let readings = read(&definitions, &names(&["PACK_VOLTAGE"]), fake);
        assert!(readings.strays.is_empty());
        let [reading] = readings.readings.as_slice() else {
            panic!("one reading expected");
        };
        assert_eq!(number(reading), 355.25);
        assert_eq!(reading.value.id, "PACK_VOLTAGE");
        assert_eq!(reading.control_unit.id, "battery");
        assert_eq!(reading.source.name, "Made-up bench readings");
        assert!(!reading.is_unverified() && !reading.model_years_unchecked);
    }

    #[test]
    fn values_that_share_a_request_are_read_with_one_request() {
        let definitions = file();
        // The fake fails the test on a second request for 22 1E3B.
        let fake = Fake::new()
            .on(
                battery(),
                &[0x22, 0x1E, 0x3B],
                &[(0x7ED, &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x01])],
            )
            .on(
                battery(),
                &[0x22, 0x1E, 0x3D],
                &[(0x7ED, &[0x62, 0x1E, 0x3D, 0xFF, 0x9C])],
            );
        let readings = read(
            &definitions,
            &Selection::ControlUnit("battery".into()),
            fake,
        );
        let ids: Vec<&str> = readings
            .readings
            .iter()
            .map(|reading| reading.value.id.as_str())
            .collect();
        assert_eq!(ids, ["PACK_VOLTAGE", "PACK_STATE", "PACK_CURRENT"]);
        assert_eq!(number(&readings.readings[0]), 355.25);
        assert!(matches!(
            &readings.readings[1].result,
            Ok(Decoded::Label { raw: 1, label }) if label == "CHARGING"
        ));
        assert!(readings.readings[1].is_unverified());
        assert_eq!(number(&readings.readings[2]), -10.0);
        assert!(readings.readings[2].model_years_unchecked);
    }

    #[test]
    fn the_same_request_to_two_control_units_is_two_requests() {
        let mut definitions = file();
        definitions.control_units[2].response_id = Some(0x7CC);
        let plan = Plan::new(
            &definitions,
            &names(&["OIL_LEVEL", "CHARGE_STATE"]),
            HS,
            None,
        )
        .unwrap();
        let requests: Vec<(u32, Vec<u8>)> = plan
            .requests()
            .map(|(target, request)| (target.request_id().raw(), request.bytes().to_vec()))
            .collect();
        assert_eq!(
            requests,
            [(0x7E0, vec![0x21, 0x04]), (0x744, vec![0x21, 0x04])]
        );
    }

    #[test]
    fn every_service_a_value_can_use_is_sent_as_the_definition_says() {
        let definitions = file();
        let fake = Fake::new()
            .on(
                engine(),
                &[0x01, 0x0C],
                &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
            )
            .on(
                engine(),
                &[0x09, 0x04],
                &[(0x7E8, &[0x49, 0x04, 0x02, 0x01, 0x02, 0x03, 0x04])],
            )
            .on(engine(), &[0x21, 0x04], &[(0x7E8, &[0x61, 0x04, 0x2A])])
            .on(engine(), &[0x1A, 0x9B], &[(0x7E8, &[0x5A, 0x9B, 0x07])]);
        let readings = read(&definitions, &Selection::ControlUnit("engine".into()), fake);
        let numbers: Vec<f64> = readings.readings.iter().map(number).collect();
        assert_eq!(numbers, [1726.0, 2.0, 42.0, 7.0]);
    }

    #[test]
    fn a_control_unit_without_a_response_identifier_is_never_asked() {
        let definitions = file();
        let readings = read(&definitions, &names(&["CHARGE_STATE"]), Fake::new());
        assert!(matches!(
            readings.readings[0].result,
            Err(ValueError::NoResponseIdentifier)
        ));
        assert!(readings.readings[0]
            .result
            .as_ref()
            .unwrap_err()
            .to_string()
            .contains("response identifier is not known"));
    }

    #[test]
    fn identifiers_the_driver_refuses_are_an_error_for_the_value() {
        // A file cannot hold these identifiers. A structure built in memory can.
        for (request, response, why) in [
            (0x123, 0x7E8, "outside the diagnostic identifier range"),
            (0x7E0, 0x7DF, "functional address"),
            (0x7E0, 0x7E0, "the same"),
            (0x800, 0x7E8, "not an 11-bit identifier"),
        ] {
            let mut definitions = file();
            definitions.control_units[1].request_id = request;
            definitions.control_units[1].response_id = Some(response);
            let readings = read(&definitions, &names(&["ENGINE_SPEED"]), Fake::new());
            match &readings.readings[0].result {
                Err(ValueError::TargetRefused(text)) => assert!(text.contains(why), "{text}"),
                other => panic!("{request:X}/{response:X}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_request_that_is_too_long_or_not_read_only_is_a_typed_error() {
        assert!(matches!(
            read_request(&[0x22, 1, 2, 3, 4, 5, 6, 7]),
            Err(ValueError::RequestTooLong { length: 8 })
        ));
        assert!(read_request(&[0x22, 1, 2, 3, 4, 5, 6]).is_ok());
        for service in [0x04u8, 0x10, 0x11, 0x14, 0x27, 0x2E, 0x2F, 0x31, 0x34, 0x3D] {
            match read_request(&[service, 0x01]) {
                Err(ValueError::RequestRefused(why)) => {
                    assert!(why.contains("not on the read-only list"), "{why}")
                }
                other => panic!("service {service:02X}: {other:?}"),
            }
        }
        assert!(matches!(
            read_request(&[]),
            Err(ValueError::RequestRefused(_))
        ));
        // The definitions crate does not build a request for such a service either.
        assert!(Request::new(0x2E, &[0xF1, 0x90]).is_err());
        let long = ValueError::RequestTooLong { length: 8 }.to_string();
        assert!(long.contains("8 bytes") && long.contains("at most 7"));
    }

    #[test]
    fn a_bit_rate_that_differs_from_the_protocol_is_an_error_for_the_value() {
        let definitions = file();
        let selection = names(&["PACK_VOLTAGE", "ENGINE_SPEED"]);
        let plan = Plan::new(&definitions, &selection, Protocol::HsCan250Kbps, None).unwrap();
        // The engine's bit rate is not stated, so only it is asked.
        let mut fake = Fake::new().on(
            engine(),
            &[0x01, 0x0C],
            &[(0x7E8, &[0x41, 0x0C, 0x00, 0x04])],
        );
        let readings = plan.read(&mut fake);
        fake.finish();
        assert!(matches!(
            readings.readings[0].result,
            Err(ValueError::BitRate {
                control_unit: 500_000,
                protocol: 250_000
            })
        ));
        assert_eq!(number(&readings.readings[1]), 1.0);
    }

    #[test]
    fn a_model_year_outside_the_definition_is_an_error_for_the_value() {
        let definitions = file();
        let selection = names(&["PACK_CURRENT"]);
        let plan = Plan::new(&definitions, &selection, HS, Some(2015)).unwrap();
        assert_eq!(plan.requests().count(), 0);
        let readings = plan.read(&mut Fake::new());
        assert!(matches!(
            readings.readings[0].result,
            Err(ValueError::ModelYear { year: 2015 })
        ));

        let plan = Plan::new(&definitions, &selection, HS, Some(2019)).unwrap();
        let mut fake = Fake::new().on(
            battery(),
            &[0x22, 0x1E, 0x3D],
            &[(0x7ED, &[0x62, 0x1E, 0x3D, 0x00, 0x64])],
        );
        let readings = plan.read(&mut fake);
        assert_eq!(number(&readings.readings[0]), 10.0);
        assert!(!readings.readings[0].model_years_unchecked);
    }

    #[test]
    fn a_selection_that_names_nothing_readable_is_refused_before_anything_is_sent() {
        let definitions = file();
        let plan = |selection: &Selection, protocol| {
            Plan::new(&definitions, selection, protocol, None)
                .err()
                .unwrap()
        };
        assert_eq!(
            plan(&names(&["PACK_VOLTAGE", "NOPE"]), HS),
            PlanError::UnknownValue("NOPE".into())
        );
        assert_eq!(
            plan(&names(&["PACK_VOLTAGE", "PACK_VOLTAGE"]), HS),
            PlanError::Repeated("PACK_VOLTAGE".into())
        );
        assert_eq!(plan(&names(&[]), HS), PlanError::Nothing);
        assert_eq!(
            plan(&Selection::ControlUnit("gearbox".into()), HS),
            PlanError::UnknownControlUnit("gearbox".into())
        );
        assert_eq!(
            plan(&names(&["PACK_VOLTAGE"]), Protocol::HsCan500Kbps29Bit),
            PlanError::IdentifierLength
        );
        let mut empty = file();
        empty.values.retain(|value| value.control_unit != "charger");
        assert_eq!(
            Plan::new(&empty, &Selection::ControlUnit("charger".into()), HS, None)
                .err()
                .unwrap(),
            PlanError::NoValues("charger".into())
        );
        for error in [
            PlanError::UnknownValue("X".into()),
            PlanError::UnknownControlUnit("X".into()),
            PlanError::NoValues("X".into()),
            PlanError::Repeated("X".into()),
        ] {
            assert!(error.to_string().contains("`X`"));
        }
        assert!(PlanError::IdentifierLength.to_string().contains("11-bit"));
    }

    #[test]
    fn a_negative_response_is_the_error_of_every_value_that_shares_the_request() {
        let definitions = file();
        let fake = Fake::new().on(
            battery(),
            &[0x22, 0x1E, 0x3B],
            &[(0x7ED, &[0x7F, 0x22, 0x31])],
        );
        let readings = read(&definitions, &names(&["PACK_VOLTAGE", "PACK_STATE"]), fake);
        for reading in &readings.readings {
            assert!(matches!(
                exchange_error(reading),
                obdkit_diag::Error::Negative {
                    service: 0x22,
                    code: NegativeResponseCode::RequestOutOfRange
                }
            ));
        }
    }

    #[test]
    fn silence_pending_without_an_answer_and_strays_are_reported_as_the_services_layer_does() {
        let definitions = file();
        let fake = Fake::new()
            .on(battery(), &[0x22, 0x1E, 0x3B], &[])
            .on(
                battery(),
                &[0x22, 0x1E, 0x3D],
                &[(0x7ED, &[0x7F, 0x22, 0x78])],
            )
            .on(
                engine(),
                &[0x21, 0x04],
                &[
                    (0x7E8, &[0x62, 0x1E, 0x3B, 0x00]),
                    (0x7E8, &[0x61, 0x04, 0x09]),
                ],
            );
        let selection = names(&["PACK_VOLTAGE", "PACK_CURRENT", "OIL_LEVEL"]);
        let readings = read(&definitions, &selection, fake);
        assert!(matches!(
            exchange_error(&readings.readings[0]),
            obdkit_diag::Error::NoAnswer { service: 0x22 }
        ));
        assert!(matches!(
            exchange_error(&readings.readings[1]),
            obdkit_diag::Error::PendingWithoutAnswer { service: 0x22 }
        ));
        assert_eq!(number(&readings.readings[2]), 9.0);
        assert_eq!(readings.strays.len(), 1);
        assert_eq!(readings.strays[0].unit.raw(), 0x7E8);
        assert_eq!(readings.strays[0].message, [0x62, 0x1E, 0x3B, 0x00]);
    }

    /// One exchange for a service 01 value, which this module sorts itself.
    fn engine_speed(answers: &[(u32, &[u8])]) -> Readings<'static> {
        let definitions: &'static Definitions = Box::leak(Box::new(file()));
        let fake = Fake::new().on(engine(), &[0x01, 0x0C], answers);
        read(definitions, &names(&["ENGINE_SPEED"]), fake)
    }

    fn fault(readings: &Readings) -> (AnswerFault, Vec<u8>) {
        match exchange_error(&readings.readings[0]) {
            obdkit_diag::Error::BadAnswer {
                service: 0x01,
                fault,
                response,
            } => (fault.clone(), response.clone()),
            other => panic!("expected a bad answer, got {other}"),
        }
    }

    #[test]
    fn service_01_pending_then_the_answer_gives_the_answer() {
        let readings = engine_speed(&[
            (0x7E8, &[0x7F, 0x01, 0x78]),
            (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
        ]);
        assert_eq!(number(&readings.readings[0]), 1726.0);
        assert!(readings.strays.is_empty());
    }

    #[test]
    fn service_01_silence_refusal_and_pending_are_told_apart() {
        assert!(matches!(
            exchange_error(&engine_speed(&[]).readings[0]),
            obdkit_diag::Error::NoAnswer { service: 0x01 }
        ));
        assert!(matches!(
            exchange_error(&engine_speed(&[(0x7E8, &[0x7F, 0x01, 0x12])]).readings[0]),
            obdkit_diag::Error::Negative {
                service: 0x01,
                code: NegativeResponseCode::SubFunctionNotSupported
            }
        ));
        let pending = engine_speed(&[(0x7E8, &[0x7F, 0x01, 0x78]), (0x7E8, &[0x7F, 0x01, 0x78])]);
        assert!(matches!(
            exchange_error(&pending.readings[0]),
            obdkit_diag::Error::PendingWithoutAnswer { service: 0x01 }
        ));
    }

    #[test]
    fn service_01_messages_that_answer_something_else_are_set_aside() {
        let cases: [(&[u8], AnswerFault); 6] = [
            (&[0x41, 0x0D, 0x20], AnswerFault::OtherIdentifier),
            (&[0x62, 0x1E, 0x3B, 0x00], AnswerFault::OtherService),
            (&[0x7F, 0x22, 0x31], AnswerFault::OtherService),
            (&[0x7F, 0x01], AnswerFault::NegativeResponseLength),
            (&[0x41], AnswerFault::TooShort),
            (&[], AnswerFault::Empty),
        ];
        for (message, expected) in cases {
            // Alone, the stray is the reason there is no answer.
            let alone = engine_speed(&[(0x7E8, message)]);
            assert_eq!(fault(&alone), (expected, message.to_vec()));
            assert_eq!(alone.strays.len(), 1);
            // Beside the answer, it is listed and the answer is used.
            let beside = engine_speed(&[(0x7E8, message), (0x7E8, &[0x41, 0x0C, 0x00, 0x08])]);
            assert_eq!(number(&beside.readings[0]), 2.0);
            assert_eq!(beside.strays.len(), 1);
            assert_eq!(beside.strays[0].message, message);
        }
    }

    #[test]
    fn service_01_two_answers_an_empty_record_and_a_foreign_identifier_are_errors() {
        let twice = engine_speed(&[
            (0x7E8, &[0x41, 0x0C, 0x00, 0x04]),
            (0x7E8, &[0x7F, 0x01, 0x12]),
            (0x7E8, &[0x41, 0x0C, 0x00, 0x08]),
        ]);
        assert_eq!(
            fault(&twice),
            (
                AnswerFault::SecondAnswer {
                    first: vec![0x41, 0x0C, 0x00, 0x04]
                },
                vec![0x7F, 0x01, 0x12]
            )
        );
        assert_eq!(twice.strays.len(), 1);
        assert_eq!(twice.strays[0].message, [0x41, 0x0C, 0x00, 0x08]);

        let empty = engine_speed(&[(0x7E8, &[0x41, 0x0C])]);
        assert_eq!(
            fault(&empty).0,
            AnswerFault::DataLength {
                expected: 2,
                exactly: true,
                actual: 0
            }
        );

        let foreign = engine_speed(&[(0x7E9, &[0x41, 0x0C, 0x00, 0x04])]);
        assert_eq!(fault(&foreign).0, AnswerFault::OutsideTarget);
    }

    #[test]
    fn an_answer_that_does_not_hold_the_value_is_a_decode_error_with_the_answer() {
        let definitions = file();
        let fake = Fake::new().on(
            battery(),
            &[0x22, 0x1E, 0x3B],
            &[(0x7ED, &[0x62, 0x1E, 0x3B, 0xFF, 0xFF])],
        );
        let readings = read(&definitions, &names(&["PACK_VOLTAGE", "PACK_STATE"]), fake);
        assert!(matches!(
            &readings.readings[0].result,
            Err(ValueError::Decode {
                error: DecodeError::OutOfRange { .. },
                response
            }) if response == &[0x62, 0x1E, 0x3B, 0xFF, 0xFF]
        ));
        assert!(matches!(
            &readings.readings[1].result,
            Err(ValueError::Decode {
                error: DecodeError::TooShort { .. },
                ..
            })
        ));
    }

    #[test]
    fn a_value_the_control_unit_marks_as_missing_is_not_available() {
        let definitions = file();
        let fake = Fake::new().on(
            battery(),
            &[0x22, 0x1E, 0x3D],
            &[(0x7ED, &[0x62, 0x1E, 0x3D, 0x7F, 0xFF])],
        );
        let readings = read(&definitions, &names(&["PACK_CURRENT"]), fake);
        assert!(matches!(
            readings.readings[0].result,
            Ok(Decoded::NotAvailable)
        ));
    }

    #[test]
    fn every_request_of_a_plan_is_listed_before_it_is_sent() {
        let definitions = file();
        let all: Vec<String> = definitions
            .values
            .iter()
            .map(|value| value.id.clone())
            .collect();
        let plan = Plan::new(&definitions, &Selection::Values(all), HS, None).unwrap();
        let requests: Vec<Vec<u8>> = plan
            .requests()
            .map(|(_, request)| request.bytes().to_vec())
            .collect();
        assert_eq!(
            requests,
            [
                vec![0x22, 0x1E, 0x3B],
                vec![0x22, 0x1E, 0x3D],
                vec![0x01, 0x0C],
                vec![0x09, 0x04],
                vec![0x21, 0x04],
                vec![0x1A, 0x9B],
            ]
        );
    }

    #[test]
    fn a_driver_failure_ends_the_reading_and_keeps_what_was_read() {
        let definitions = file();
        let selection = names(&["PACK_VOLTAGE", "ENGINE_SPEED", "OIL_LEVEL", "PACK_STATE"]);
        let voltage: (CanTarget, &[u8], &[u8]) = (
            battery(),
            &[0x22, 0x1E, 0x3B],
            &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x01],
        );
        let speed: (CanTarget, &[u8], &[u8]) = (engine(), &[0x01, 0x0C], &[0x41, 0x0C, 0x00, 0x08]);
        let oil: (CanTarget, &[u8], &[u8]) = (engine(), &[0x21, 0x04], &[0x61, 0x04, 0x09]);
        let requests = [voltage, speed, oil];
        // The failure on each request in turn: through UDS, OBD and KWP2000.
        for failing in 0..requests.len() {
            let mut fake = Fake::new();
            for (target, request, answer) in &requests[..failing] {
                fake = fake.on(*target, request, &[(target.request_id().raw() + 8, answer)]);
            }
            let (target, request, _) = requests[failing];
            fake = fake.fails(target, request, obdkit_stn::Error::AdapterReset);
            let plan = Plan::new(&definitions, &selection, HS, None).unwrap();
            let readings = plan.read(&mut fake);
            fake.finish();
            assert_eq!(
                fake.sent.len(),
                failing + 1,
                "nothing is sent after the failure"
            );
            assert!(matches!(
                readings.stopped.as_deref(),
                Some(obdkit_stn::Error::AdapterReset)
            ));
            // PACK_VOLTAGE and PACK_STATE share the first request.
            let at = |value: usize| match value {
                0 | 3 => 0,
                other => other,
            };
            for (value, reading) in readings.readings.iter().enumerate() {
                let request = at(value);
                match &reading.result {
                    Err(ValueError::Driver(error)) => {
                        assert_eq!(request, failing, "{value}");
                        assert!(matches!(**error, obdkit_stn::Error::AdapterReset));
                    }
                    Err(ValueError::NotAsked) => assert!(request > failing, "{value}"),
                    Ok(_) => assert!(request < failing, "{value}"),
                    other => panic!("{value}: {other:?}"),
                }
            }
        }
        assert!(ValueError::NotAsked.to_string().contains("earlier request"));
        assert!(ValueError::Driver(Rc::new(obdkit_stn::Error::AdapterReset))
            .to_string()
            .contains("the adapter failed"));
    }

    #[test]
    fn service_01_answer_with_bytes_the_pid_does_not_have_is_not_decoded() {
        let answer = [0x41, 0x0C, 0x1A, 0xF8, 0x0D, 0x2D];
        let readings = engine_speed(&[(0x7E8, &answer)]);
        assert_eq!(
            fault(&readings),
            (
                AnswerFault::DataLength {
                    expected: 2,
                    exactly: true,
                    actual: 4
                },
                answer.to_vec()
            )
        );
        let short = engine_speed(&[(0x7E8, &[0x41, 0x0C, 0x1A])]);
        assert!(matches!(
            fault(&short).0,
            AnswerFault::DataLength { expected: 2, .. }
        ));
    }

    #[test]
    fn service_01_answer_for_a_pid_without_a_known_length_is_taken_as_it_is() {
        let mut definitions = file();
        let speed = definitions
            .values
            .iter_mut()
            .find(|value| value.id == "ENGINE_SPEED")
            .unwrap();
        speed.request = Request::new(0x01, &[0xA6]).unwrap();
        let fake = Fake::new().on(
            engine(),
            &[0x01, 0xA6],
            &[(0x7E8, &[0x41, 0xA6, 0x00, 0x04, 0x02, 0x03])],
        );
        let readings = read(&definitions, &names(&["ENGINE_SPEED"]), fake);
        assert_eq!(number(&readings.readings[0]), 1.0);
        // It must still carry data.
        let fake = Fake::new().on(engine(), &[0x01, 0xA6], &[(0x7E8, &[0x41, 0xA6])]);
        let readings = read(&definitions, &names(&["ENGINE_SPEED"]), fake);
        assert!(matches!(
            exchange_error(&readings.readings[0]),
            obdkit_diag::Error::BadAnswer {
                fault: AnswerFault::DataLength {
                    expected: 1,
                    exactly: false,
                    actual: 0
                },
                ..
            }
        ));
    }

    /// One exchange for the service 09 value of the made-up file.
    fn info_count(answers: &[(u32, &[u8])]) -> Readings<'static> {
        let definitions: &'static Definitions = Box::leak(Box::new(file()));
        let fake = Fake::new().on(engine(), &[0x09, 0x04], answers);
        read(definitions, &names(&["INFO_COUNT"]), fake)
    }

    #[test]
    fn service_09_answer_must_have_as_many_items_as_its_count_says() {
        let two = info_count(&[(0x7E8, &[0x49, 0x04, 0x02, 0x01, 0x02, 0x03, 0x04])]);
        assert_eq!(number(&two.readings[0]), 2.0);
        let none = info_count(&[(0x7E8, &[0x49, 0x04, 0x00])]);
        assert_eq!(number(&none.readings[0]), 0.0);
        for (answer, announced, carried) in [
            (&[0x49u8, 0x04, 0x02, 0x01, 0x02, 0x03][..], 2, 3),
            (&[0x49, 0x04, 0x02], 2, 0),
            (&[0x49, 0x04, 0x00, 0x01], 0, 1),
        ] {
            let readings = info_count(&[(0x7E8, answer)]);
            match exchange_error(&readings.readings[0]) {
                obdkit_diag::Error::BadAnswer {
                    service: 0x09,
                    fault,
                    response,
                } => {
                    assert_eq!(
                        *fault,
                        AnswerFault::CountMismatch { announced, carried },
                        "{answer:02X?}"
                    );
                    assert_eq!(response, answer);
                }
                other => panic!("{answer:02X?}: {other}"),
            }
        }
        let empty = info_count(&[(0x7E8, &[0x49, 0x04])]);
        assert!(matches!(
            exchange_error(&empty.readings[0]),
            obdkit_diag::Error::BadAnswer {
                fault: AnswerFault::TooShort,
                ..
            }
        ));
    }

    #[test]
    fn information_types_that_list_supported_types_are_refused_before_anything_is_sent() {
        let mut definitions = file();
        let count = definitions
            .values
            .iter_mut()
            .find(|value| value.id == "INFO_COUNT")
            .unwrap();
        count.request = Request::new(0x09, &[0x20]).unwrap();
        let plan = Plan::new(&definitions, &names(&["INFO_COUNT"]), HS, None).unwrap();
        assert_eq!(plan.requests().count(), 0);
        let readings = plan.read(&mut Fake::new());
        match &readings.readings[0].result {
            Err(ValueError::RequestRefused(why)) => {
                assert!(why.contains("information type 20"), "{why}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_message_from_outside_the_target_drops_the_strays_of_its_exchange() {
        let readings = engine_speed(&[
            (0x7E8, &[0x41, 0x0D, 0x20]),
            (0x7E9, &[0x41, 0x0C, 0x00, 0x04]),
        ]);
        assert_eq!(fault(&readings).0, AnswerFault::OutsideTarget);
        assert!(readings.strays.is_empty(), "{:?}", readings.strays);
    }

    #[test]
    fn the_same_request_to_two_control_units_answering_from_one_identifier_is_not_sent() {
        let mut definitions = file();
        // The engine and the charger both answer from 748, from requests to 740 and 744.
        definitions.control_units[1].request_id = 0x740;
        definitions.control_units[1].response_id = Some(0x748);
        definitions.control_units[2].response_id = Some(0x748);
        let selection = names(&["OIL_LEVEL", "CHARGE_STATE", "ENGINE_SPEED"]);
        let plan = Plan::new(&definitions, &selection, HS, None).unwrap();
        let requests: Vec<Vec<u8>> = plan
            .requests()
            .map(|(_, request)| request.bytes().to_vec())
            .collect();
        assert_eq!(requests, [vec![0x01, 0x0C]]);
        let mut fake = Fake::new().on(
            physical(0x740, 0x748),
            &[0x01, 0x0C],
            &[(0x748, &[0x41, 0x0C, 0x00, 0x04])],
        );
        let readings = plan.read(&mut fake);
        fake.finish();
        for (reading, other) in readings.readings[..2].iter().zip(["charger", "engine"]) {
            match &reading.result {
                Err(error @ ValueError::SharedResponse { other: named }) => {
                    assert_eq!(named, other);
                    assert!(error.to_string().contains(&format!("`{other}`")));
                }
                result => panic!("{result:?}"),
            }
        }
        assert_eq!(number(&readings.readings[2]), 1.0);
        // Either value alone is read.
        let plan = Plan::new(&definitions, &names(&["CHARGE_STATE"]), HS, None).unwrap();
        assert_eq!(plan.requests().count(), 1);
    }

    #[test]
    fn a_reading_is_as_verified_as_the_weaker_of_its_definition_and_control_unit() {
        let mut definitions = file();
        let parts = |definitions: &Definitions, value: &str| {
            let value = definitions.value(value).unwrap();
            let reading = Reading {
                value,
                control_unit: definitions.control_unit(&value.control_unit).unwrap(),
                source: &definitions.sources[&value.provenance.source],
                model_years_unchecked: false,
                result: Ok(Decoded::NotAvailable),
            };
            (reading.unverified(), reading.verification())
        };
        assert_eq!(
            parts(&definitions, "PACK_VOLTAGE"),
            (vec![], Verification::ObservedOnVehicle)
        );
        assert_eq!(
            parts(&definitions, "PACK_STATE"),
            (vec![Part::Definition], Verification::Unverified)
        );
        assert_eq!(
            parts(&definitions, "ENGINE_SPEED"),
            (
                vec![Part::Definition, Part::ControlUnit],
                Verification::Unverified
            )
        );
        definitions.control_units[0].provenance.verification = Verification::Unverified;
        assert_eq!(
            parts(&definitions, "PACK_VOLTAGE"),
            (vec![Part::ControlUnit], Verification::Unverified)
        );
        assert_eq!(Part::ControlUnit.name(), "control unit");
    }

    /// What the reader and the diagnostic services layer each make of the same messages
    /// in answer to `request` to the engine control unit: the outcome, with the answer's
    /// bytes when there is one, and the messages set aside.
    fn both(
        request: &[u8],
        messages: &[(u32, Vec<u8>)],
    ) -> [(obdkit_diag::Result<Vec<u8>>, Vec<Stray>); 2] {
        let answers: Vec<(u32, &[u8])> = messages
            .iter()
            .map(|(id, data)| (*id, data.as_slice()))
            .collect();
        let script = || Fake::new().on(engine(), request, &answers);

        let mut fake = script();
        let mut strays = Vec::new();
        let read_request = ReadRequest::new(request).unwrap();
        let reader = answer(&mut fake, &engine(), &read_request, &mut strays);
        fake.finish();

        let mut fake = script();
        let single = |units: obdkit_diag::Result<Vec<UnitResult<Vec<u8>>>>| {
            let mut units = units?.into_iter();
            match (units.next(), units.next()) {
                (Some(unit), None) => unit.result,
                (None, _) => Err(obdkit_diag::Error::NoAnswer {
                    service: request[0],
                }),
                _ => panic!("two control units behind one target"),
            }
        };
        let head = [request[0] + 0x40, request[1]];
        let with_head = |data: &[u8]| [&head[..], data].concat();
        let layer = match request {
            [0x01, pid] => {
                let mut obd = Obd::with_target(&mut fake, engine());
                let result = obd.current_data(*pid).map(|units| {
                    // The layer decodes the data. Its bytes are what the reader returns,
                    // so the message that holds them is looked up in the script.
                    let accepted = messages
                        .iter()
                        .find(|(_, data)| data.starts_with(&head))
                        .map(|(_, data)| data.clone());
                    units
                        .into_iter()
                        .map(|unit| UnitResult {
                            unit: unit.unit,
                            result: unit.result.map(|_| accepted.clone().unwrap()),
                        })
                        .collect()
                });
                (single(result), obd.strays().to_vec())
            }
            [0x09, info_type] => {
                let mut obd = Obd::with_target(&mut fake, engine());
                let result = obd.vehicle_info_raw(*info_type).map(|units| {
                    units
                        .into_iter()
                        .map(|unit| UnitResult {
                            unit: unit.unit,
                            result: unit.result.map(|items| {
                                let mut data = vec![items.len() as u8];
                                data.extend(items.concat());
                                with_head(&data)
                            }),
                        })
                        .collect()
                });
                (single(result), obd.strays().to_vec())
            }
            [0x22, high, low] => {
                let mut uds = Uds::new(&mut fake, engine()).unwrap();
                let result = uds
                    .read_data_by_identifier(u16::from_be_bytes([*high, *low]))
                    .map(|data| [&[0x62, *high, *low][..], &data].concat());
                (result, uds.strays().to_vec())
            }
            other => panic!("no layer read for {other:02X?}"),
        };
        fake.finish();
        [(reader, strays), layer]
    }

    #[test]
    fn the_reader_and_the_services_layer_sort_the_same_messages_the_same_way() {
        type Case<'c> = (&'c [u8], &'c [u8], &'c [u8], &'c [u8]);
        let cases: [Case; 3] = [
            // Request, answer, an answer for another identifier, an answer with bytes the
            // identifier cannot have.
            (
                &[0x01, 0x0C],
                &[0x41, 0x0C, 0x1A, 0xF8],
                &[0x41, 0x0D, 0x2D],
                &[0x41, 0x0C, 0x1A, 0xF8, 0x0D, 0x2D],
            ),
            (
                &[0x09, 0x04],
                &[0x49, 0x04, 0x01, 0x41, 0x42],
                &[0x49, 0x06, 0x01, 0x12, 0x34, 0x56, 0x78],
                &[0x49, 0x04, 0x02, 0x41, 0x42, 0x43],
            ),
            (
                &[0x22, 0x1E, 0x3B],
                &[0x62, 0x1E, 0x3B, 0x05, 0x8D],
                &[0x62, 0x1E, 0x3D, 0x00],
                &[0x62, 0x1E, 0x3B],
            ),
        ];
        for (request, good, other, bad) in cases {
            let service = request[0];
            let from = |data: &[u8]| (0x7E8, data.to_vec());
            let negative = [0x7F, service, 0x31];
            let pending = [0x7F, service, 0x78];
            let elsewhere = (0x7E9, good.to_vec());
            let sequences: Vec<Vec<(u32, Vec<u8>)>> = vec![
                vec![],
                vec![from(good)],
                vec![from(&pending), from(good)],
                vec![from(&pending)],
                vec![from(&pending), from(&pending)],
                vec![from(&negative)],
                vec![from(other)],
                vec![from(other), from(good)],
                vec![from(good), from(other)],
                vec![from(good), from(good)],
                vec![from(good), from(&negative), from(good)],
                vec![from(&[])],
                vec![from(&[0x7F, service])],
                vec![from(&[0x7F, 0x10, 0x11]), from(good)],
                vec![from(bad)],
                vec![elsewhere.clone()],
                vec![from(other), elsewhere.clone()],
                vec![from(good), elsewhere],
            ];
            for messages in sequences {
                let [(reader, reader_strays), (layer, layer_strays)] = both(request, &messages);
                assert_eq!(
                    format!("{reader:?}"),
                    format!("{layer:?}"),
                    "{request:02X?} {messages:02X?}"
                );
                assert_eq!(
                    reader_strays, layer_strays,
                    "{request:02X?} {messages:02X?}"
                );
            }
        }
    }
}
