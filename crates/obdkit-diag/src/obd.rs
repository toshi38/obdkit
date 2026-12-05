//! OBD-II services over CAN (SAE J1979, ISO 15031-5).
//!
//! A request to the functional address is answered by every control unit that has
//! something to say, so each operation returns one [`UnitResult`] per control unit that
//! answered. An empty list means nobody answered. The outer `Result` fails only when the
//! request could not be exchanged at all.
//!
//! A message that provably answers something else (another service, another PID) is set
//! aside and listed by [`Obd::strays`] instead of being taken for the answer. What cannot
//! be proven is taken as the answer: a late answer to an earlier request for the same PID
//! is indistinguishable from the current one.

use crate::dtc::Dtc;
use crate::error::{AnswerFault, Error, Result};
pub use crate::pid::{pid_name, Ignition, Monitor, MonitorState, MonitorStatus, Unit, Value};
use crate::transport::{exchange, Answer, Stray, Transport, UnitResult};
use obdkit_stn::CanTarget;

const CURRENT_DATA: u8 = 0x01;
const FREEZE_FRAME_DATA: u8 = 0x02;
const VEHICLE_INFORMATION: u8 = 0x09;

const INFO_VIN: u8 = 0x02;
const INFO_CALIBRATION_IDS: u8 = 0x04;
const INFO_CALIBRATION_VERIFICATION_NUMBERS: u8 = 0x06;
const INFO_ECU_NAME: u8 = 0x0A;
/// The most zero bytes accepted in front of a vehicle identification number.
const VIN_FILL: usize = 3;

/// The identifiers a control unit supports within one service: parameter identifiers for
/// services 01 and 02, information types for service 09.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supported {
    /// One bit per identifier, identifier 0 in the lowest bit of the first byte.
    bits: [u8; 32],
}

impl Supported {
    /// Whether the control unit says it supports `identifier`.
    ///
    /// Identifier 00 is always supported: it is the request the control unit answered.
    /// 20, 40 and so on up to E0 say whether the next range of 32 has anything in it.
    pub fn contains(&self, identifier: u8) -> bool {
        self.bits[usize::from(identifier / 8)] & (1 << (identifier % 8)) != 0
    }

    /// The supported identifiers in ascending order, leaving out 00, 20, 40 and so on,
    /// which carry the lists of supported identifiers and no data.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (0..=u8::MAX).filter(|identifier| identifier % 0x20 != 0 && self.contains(*identifier))
    }

    fn only_the_first_request() -> Supported {
        let mut bits = [0; 32];
        bits[0] = 1;
        Supported { bits }
    }

    /// Adds the answer to the request for `base`: four bytes, the highest bit of the
    /// first standing for `base` + 1 and the lowest bit of the last for `base` + 0x20.
    fn add(&mut self, base: u8, bitmap: [u8; 4]) {
        let bitmap = u32::from_be_bytes(bitmap);
        for offset in 1..=32u8 {
            let Some(identifier) = base.checked_add(offset) else {
                // The last bit of the E0 range would stand for 0x100.
                break;
            };
            if bitmap & (1 << (32 - offset)) != 0 {
                self.bits[usize::from(identifier / 8)] |= 1 << (identifier % 8);
            }
        }
    }
}

/// The data of one parameter from one control unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The parameter identifier.
    pub pid: u8,
    pub value: Value,
}

/// Which list of emission-related trouble codes to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeKind {
    /// Service 03: confirmed codes.
    Stored,
    /// Service 07: codes detected during the current or last driving cycle.
    Pending,
    /// Service 0A: codes that stay until the control unit has seen the fault gone.
    Permanent,
}

impl CodeKind {
    fn service(self) -> u8 {
        match self {
            CodeKind::Stored => 0x03,
            CodeKind::Pending => 0x07,
            CodeKind::Permanent => 0x0A,
        }
    }
}

/// OBD-II requests to one target.
pub struct Obd<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    target: CanTarget,
    strays: Vec<Stray>,
}

impl<'t, T: Transport + ?Sized> Obd<'t, T> {
    /// Requests go to the legislated functional address with 11-bit identifiers and every
    /// emission-related control unit may answer.
    pub fn functional(transport: &'t mut T) -> Self {
        Self::with_target(transport, CanTarget::obd_functional())
    }

    /// Requests go to `target`: one control unit, or a functional address of either
    /// identifier length.
    pub fn with_target(transport: &'t mut T, target: CanTarget) -> Self {
        Obd {
            transport,
            target,
            strays: Vec::new(),
        }
    }

    /// The messages that came back during the latest operation and were set aside: see
    /// [`Stray`]. An empty list is the normal case, and the list is empty after an
    /// operation that failed before its messages were sorted.
    pub fn strays(&self) -> &[Stray] {
        &self.strays
    }

    /// The parameter identifiers each control unit supports for current data (service 01).
    pub fn supported_pids(&mut self) -> Result<Vec<UnitResult<Supported>>> {
        self.supported(CURRENT_DATA, &[])
    }

    /// The parameter identifiers each control unit supports in freeze frame `frame`
    /// (service 02).
    pub fn supported_freeze_frame_pids(&mut self, frame: u8) -> Result<Vec<UnitResult<Supported>>> {
        self.supported(FREEZE_FRAME_DATA, &[frame])
    }

    /// The information types each control unit supports for vehicle information
    /// (service 09).
    pub fn supported_info_types(&mut self) -> Result<Vec<UnitResult<Supported>>> {
        self.supported(VEHICLE_INFORMATION, &[])
    }

    /// The current value of `pid` (service 01).
    ///
    /// PIDs 0B and 10 are decoded with their standard scaling. A vehicle can announce
    /// another full-scale value for them in PIDs 4F and 50, which is not applied: see
    /// [`Value::Number`].
    pub fn current_data(&mut self, pid: u8) -> Result<Vec<UnitResult<Reading>>> {
        self.ask(&[CURRENT_DATA, pid], |answer| reading(answer, pid, false))
    }

    /// The value of `pid` stored in freeze frame `frame` (service 02).
    pub fn freeze_frame_data(&mut self, pid: u8, frame: u8) -> Result<Vec<UnitResult<Reading>>> {
        self.ask(&[FREEZE_FRAME_DATA, pid, frame], |answer| {
            reading(answer, pid, true)
        })
    }

    /// The malfunction indicator, the number of stored codes and the readiness of the
    /// emission monitors (service 01, PID 01).
    pub fn monitor_status(&mut self) -> Result<Vec<UnitResult<MonitorStatus>>> {
        self.ask(&[CURRENT_DATA, 0x01], |answer| {
            let data = answer.body();
            crate::pid::decode_monitor_status(data)
                .map_err(|wrong| answer.wrong_length(wrong.expected, wrong.exactly, data.len()))
        })
    }

    /// The emission-related trouble codes of one kind (service 03, 07 or 0A).
    ///
    /// The answer is a count followed by that many two-byte codes. Whole zero codes after
    /// the announced ones are taken as fill and dropped. Fewer bytes than announced, an
    /// odd number of bytes, or anything else after the announced codes is an error that
    /// carries the whole message.
    ///
    /// An answer in the layout used off CAN, without the count, is refused when it has
    /// that layout's three codes. It cannot be told from a counted answer in general: its
    /// first byte is read as the count.
    pub fn trouble_codes(&mut self, kind: CodeKind) -> Result<Vec<UnitResult<Vec<Dtc>>>> {
        self.ask(&[kind.service()], trouble_codes)
    }

    /// The vehicle identification number (service 09, information type 02).
    ///
    /// The answer must carry one data item that is 17 permitted characters. Up to three
    /// zero bytes in front of them are taken as fill: that is the item of 20 bytes, five
    /// groups of four, that the layout used off CAN has.
    pub fn vin(&mut self) -> Result<Vec<UnitResult<String>>> {
        self.ask(&[VEHICLE_INFORMATION, INFO_VIN], vin)
    }

    /// The calibration identifications of each control unit's software (service 09,
    /// information type 04).
    ///
    /// Each is 16 bytes. Zero bytes at the end are fill and dropped; what is left must be
    /// printable and is returned as received, spaces included. An item of nothing but
    /// zero bytes is an empty string.
    pub fn calibration_ids(&mut self) -> Result<Vec<UnitResult<Vec<String>>>> {
        self.ask(
            &[VEHICLE_INFORMATION, INFO_CALIBRATION_IDS],
            calibration_ids,
        )
    }

    /// The calibration verification numbers, one per calibration (service 09, information
    /// type 06).
    pub fn calibration_verification_numbers(&mut self) -> Result<Vec<UnitResult<Vec<[u8; 4]>>>> {
        self.ask(
            &[VEHICLE_INFORMATION, INFO_CALIBRATION_VERIFICATION_NUMBERS],
            calibration_verification_numbers,
        )
    }

    /// The name each control unit gives itself, for example `ECM-EngineControl`
    /// (service 09, information type 0A).
    pub fn ecu_name(&mut self) -> Result<Vec<UnitResult<String>>> {
        self.ask(&[VEHICLE_INFORMATION, INFO_ECU_NAME], ecu_name)
    }

    /// The data items of any information type of service 09, as bytes.
    ///
    /// The answer must repeat the information type and carry a count that divides the
    /// bytes after it into items of equal length. Nothing else is checked, so this reads
    /// what the typed operations refuse and the information types they do not cover.
    ///
    /// Information types 00, 20, 40 and so on are refused: their answers are lists of
    /// supported information types without a count. Use [`Obd::supported_info_types`].
    pub fn vehicle_info_raw(&mut self, info_type: u8) -> Result<Vec<UnitResult<Vec<Vec<u8>>>>> {
        if info_type % 0x20 == 0 {
            return Err(Error::Refused(format!(
                "information type {info_type:02X} lists the supported information types and \
                 has no data items; use supported_info_types"
            )));
        }
        self.ask(&[VEHICLE_INFORMATION, info_type], raw_info_items)
    }

    /// Sends `request`, whose bytes after the service a positive response repeats, and
    /// decodes each control unit's answer.
    fn ask<V>(
        &mut self,
        request: &[u8],
        decode: impl Fn(&Answer) -> Result<V>,
    ) -> Result<Vec<UnitResult<V>>> {
        self.strays.clear();
        let exchange = exchange(self.transport, &self.target, request, &request[1..])?;
        self.strays = exchange.strays;
        Ok(exchange
            .replies
            .into_iter()
            .map(|(unit, reply)| UnitResult {
                unit,
                result: reply.and_then(|answer| decode(&answer)),
            })
            .collect())
    }

    /// Reads the lists of supported identifiers of `service`: 00 first, then each
    /// following range for as long as some control unit says it has one.
    ///
    /// `after` is what the request carries after the identifier (the frame number in
    /// service 02). A control unit's result is all of its ranges or an error.
    fn supported(&mut self, service: u8, after: &[u8]) -> Result<Vec<UnitResult<Supported>>> {
        self.strays.clear();
        let mut units: Vec<UnitResult<Supported>> = Vec::new();
        for base in (0x00..=0xE0u8).step_by(0x20) {
            let announced = |unit: &UnitResult<Supported>| matches!(&unit.result, Ok(supported) if supported.contains(base));
            if base != 0 && !units.iter().any(announced) {
                break;
            }
            let mut request = vec![service, base];
            request.extend_from_slice(after);
            let exchange = exchange(self.transport, &self.target, &request, &request[1..])?;
            self.strays.extend(exchange.strays);

            let mut answered = Vec::new();
            for (unit, reply) in exchange.replies {
                answered.push(unit);
                let range = reply.and_then(|answer| Ok((bitmap(&answer)?, answer)));
                let Some(known) = units.iter_mut().find(|known| known.unit == unit) else {
                    let result = range.and_then(|(bitmap, answer)| {
                        if base != 0 {
                            // Its answer for range 00 never came.
                            return Err(answer.bad(AnswerFault::UnannouncedRange { range: base }));
                        }
                        let mut supported = Supported::only_the_first_request();
                        supported.add(base, bitmap);
                        Ok(supported)
                    });
                    units.push(UnitResult { unit, result });
                    continue;
                };
                let Ok(supported) = &mut known.result else {
                    // The unit already has its error.
                    continue;
                };
                if supported.contains(base) {
                    match range {
                        Ok((bitmap, _)) => supported.add(base, bitmap),
                        Err(error) => known.result = Err(error),
                    }
                    continue;
                }
                // The unit did not announce this range, so nothing it sends now is part
                // of its list, and only a list with something in it contradicts what it
                // said. Anything else leaves its result alone and is listed as a stray.
                match range {
                    Ok((bitmap, answer)) if bitmap != [0; 4] => {
                        known.result =
                            Err(answer.bad(AnswerFault::UnannouncedRange { range: base }));
                    }
                    Ok(_) => {}
                    Err(error) => self.strays.extend(set_aside(unit, error)),
                }
            }
            for unit in &mut units {
                if base != 0 && announced(unit) && !answered.contains(&unit.unit) {
                    unit.result = Err(Error::NoAnswer { service });
                }
            }
        }
        Ok(units)
    }
}

/// The messages behind `error`, the outcome of a control unit whose answer is being
/// ignored, as strays. Messages that are already listed as strays are left out.
fn set_aside(unit: obdkit_stn::CanId, error: Error) -> Vec<Stray> {
    let messages = match error {
        Error::Negative { service, code } => vec![vec![0x7F, service, code.byte()]],
        Error::PendingWithoutAnswer { service } => vec![vec![0x7F, service, 0x78]],
        Error::BadAnswer {
            fault: AnswerFault::SecondAnswer { first },
            response,
            ..
        } => vec![first, response],
        Error::BadAnswer {
            fault: AnswerFault::DataLength { .. },
            response,
            ..
        } => vec![response],
        // Every other outcome of an exchange is a message the exchange listed itself.
        _ => Vec::new(),
    };
    messages
        .into_iter()
        .map(|message| Stray { unit, message })
        .collect()
}

fn bitmap(answer: &Answer) -> Result<[u8; 4]> {
    let body = answer.body();
    <[u8; 4]>::try_from(body).map_err(|_| answer.wrong_length(4, true, body.len()))
}

fn reading(answer: &Answer, pid: u8, freeze_frame: bool) -> Result<Reading> {
    let data = answer.body();
    let value = crate::pid::decode(pid, data, freeze_frame)
        .map_err(|wrong| answer.wrong_length(wrong.expected, wrong.exactly, data.len()))?;
    Ok(Reading { pid, value })
}

/// The count that starts the body of `answer`, and what follows it.
fn counted(answer: &Answer) -> Result<(usize, &[u8])> {
    match answer.body().split_first() {
        Some((&count, items)) => Ok((usize::from(count), items)),
        None => Err(answer.bad(AnswerFault::TooShort)),
    }
}

fn count_mismatch(answer: &Answer, announced: usize, carried: usize) -> Error {
    answer.bad(AnswerFault::CountMismatch { announced, carried })
}

/// On CAN the answer is a count followed by that many two-byte codes.
fn trouble_codes(answer: &Answer) -> Result<Vec<Dtc>> {
    let (count, bytes) = counted(answer)?;
    let (codes, fill) = bytes
        .split_at_checked(count * 2)
        .ok_or_else(|| count_mismatch(answer, count, bytes.len()))?;
    // Fill is whole zero codes. A lone zero byte would mean the bytes are not pairs
    // starting where the count says they do.
    if fill.len() % 2 != 0 || fill.iter().any(|byte| *byte != 0) {
        return Err(count_mismatch(answer, count, bytes.len()));
    }
    Ok(codes
        .chunks_exact(2)
        .map(|code| Dtc::from_bytes([code[0], code[1]]))
        .collect())
}

/// The data items of a service 09 answer: a count, then that many items of `length` bytes.
fn info_items(answer: &Answer, length: usize) -> Result<Vec<&[u8]>> {
    let (count, items) = counted(answer)?;
    if items.len() != count * length {
        return Err(count_mismatch(answer, count, items.len()));
    }
    Ok(items.chunks_exact(length).collect())
}

/// The data items of a service 09 answer whose item length is not known: a count, then
/// that many items of equal length.
fn raw_info_items(answer: &Answer) -> Result<Vec<Vec<u8>>> {
    let (count, items) = counted(answer)?;
    if count == 0 {
        return if items.is_empty() {
            Ok(Vec::new())
        } else {
            Err(count_mismatch(answer, count, items.len()))
        };
    }
    if items.is_empty() || items.len() % count != 0 {
        return Err(count_mismatch(answer, count, items.len()));
    }
    Ok(items
        .chunks_exact(items.len() / count)
        .map(<[u8]>::to_vec)
        .collect())
}

fn vin(answer: &Answer) -> Result<String> {
    let (count, item) = counted(answer)?;
    if count != 1 {
        return Err(answer.bad(AnswerFault::ItemCount { actual: count }));
    }
    // The item may be the 20 bytes of the layout used off CAN: three zero bytes, then the
    // number.
    let fill = item
        .iter()
        .take(VIN_FILL)
        .take_while(|byte| **byte == 0)
        .count();
    let characters = &item[fill..];
    if characters.len() != 17 {
        return Err(answer.wrong_length(17, true, characters.len()));
    }
    // ISO 3779: capital letters except I, O and Q, and digits.
    let allowed =
        |byte: &u8| byte.is_ascii_digit() || (byte.is_ascii_uppercase() && !b"IOQ".contains(byte));
    if !characters.iter().all(allowed) {
        return Err(answer.bad(AnswerFault::Characters));
    }
    Ok(characters.iter().map(|byte| char::from(*byte)).collect())
}

fn printable(bytes: &[u8]) -> Option<String> {
    bytes
        .iter()
        .all(|byte| (0x20..=0x7E).contains(byte))
        .then(|| bytes.iter().map(|byte| char::from(*byte)).collect())
}

fn calibration_ids(answer: &Answer) -> Result<Vec<String>> {
    info_items(answer, 16)?
        .into_iter()
        .map(|item| {
            // Shorter identifications are filled up with zero bytes at the end.
            let used = item
                .iter()
                .rposition(|byte| *byte != 0)
                .map_or(0, |at| at + 1);
            printable(&item[..used]).ok_or_else(|| answer.bad(AnswerFault::Characters))
        })
        .collect()
}

fn calibration_verification_numbers(answer: &Answer) -> Result<Vec<[u8; 4]>> {
    Ok(info_items(answer, 4)?
        .into_iter()
        .map(|item| [item[0], item[1], item[2], item[3]])
        .collect())
}

fn ecu_name(answer: &Answer) -> Result<String> {
    let items = info_items(answer, 20)?;
    let &[item] = items.as_slice() else {
        return Err(answer.bad(AnswerFault::ItemCount {
            actual: items.len(),
        }));
    };
    // An acronym, a hyphen and a description, each filled up with zero bytes.
    let used: Vec<u8> = item.iter().copied().filter(|byte| *byte != 0).collect();
    printable(&used).ok_or_else(|| answer.bad(AnswerFault::Characters))
}

#[cfg(test)]
mod tests;
