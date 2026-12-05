//! UDS services (ISO 14229-1) that read from one control unit.

use crate::dtc::{DtcStatus, UdsDtc};
use crate::error::{AnswerFault, Result};
use crate::transport::{exchange_one, one_unit, Answer, Stray, Transport};
use obdkit_stn::CanTarget;

const READ_DTC_INFORMATION: u8 = 0x19;
const READ_DATA_BY_IDENTIFIER: u8 = 0x22;

const NUMBER_OF_DTC_BY_STATUS_MASK: u8 = 0x01;
const DTC_BY_STATUS_MASK: u8 = 0x02;
const DTC_SNAPSHOT_IDENTIFICATION: u8 = 0x03;
const DTC_SNAPSHOT_RECORD_BY_DTC_NUMBER: u8 = 0x04;
const DTC_EXT_DATA_RECORD_BY_DTC_NUMBER: u8 = 0x06;
const SUPPORTED_DTC: u8 = 0x0A;
/// The record number that asks for every record.
const ALL_RECORDS: u8 = 0xFF;
/// The extended data record number that asks for every regulated OBD record.
const ALL_OBD_RECORDS: u8 = 0xFE;
/// The record numbers of the regulated OBD extended data records.
const OBD_EXT_DATA_RECORDS: std::ops::RangeInclusive<u8> = 0x90..=0xEF;

/// How a control unit lays out its three-byte trouble codes (the DTC format identifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DtcFormat {
    /// 00: SAE J2012-DA format 00, the format of ISO 15031-6.
    SaeJ2012Da00,
    /// 01: ISO 14229-1.
    Iso14229,
    /// 02: SAE J1939-73.
    SaeJ1939,
    /// 03: ISO 11992-4.
    Iso11992,
    /// 04: SAE J2012-DA format 04.
    SaeJ2012Da04,
    /// A value the standard reserves.
    Other(u8),
}

impl DtcFormat {
    fn from_byte(byte: u8) -> DtcFormat {
        match byte {
            0x00 => DtcFormat::SaeJ2012Da00,
            0x01 => DtcFormat::Iso14229,
            0x02 => DtcFormat::SaeJ1939,
            0x03 => DtcFormat::Iso11992,
            0x04 => DtcFormat::SaeJ2012Da04,
            other => DtcFormat::Other(other),
        }
    }
}

/// The answer to "how many trouble codes match this status mask".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DtcCount {
    /// The status bits the control unit supports.
    pub availability: DtcStatus,
    pub format: DtcFormat,
    pub count: u16,
}

/// A trouble code with its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DtcEntry {
    pub dtc: UdsDtc,
    pub status: DtcStatus,
}

/// A list of trouble codes with their status.
///
/// An entry of four zero bytes at the end of the list is fill, not a code, and is left
/// out. A code 000000 with status 00 can therefore not be the last entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtcList {
    /// The status bits the control unit supports.
    pub availability: DtcStatus,
    pub entries: Vec<DtcEntry>,
}

/// A snapshot the control unit has stored for a trouble code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotId {
    pub dtc: UdsDtc,
    /// The record number of the snapshot.
    pub record: u8,
}

/// Snapshot or extended data stored for one trouble code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtcRecords {
    pub dtc: UdsDtc,
    pub status: DtcStatus,
    /// The records as sent, each starting with its record number. Empty when the control
    /// unit has none stored. Their layout is defined per control unit, so they are not
    /// taken apart here.
    pub records: Vec<u8>,
}

/// UDS requests to one control unit.
pub struct Uds<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    target: CanTarget,
    strays: Vec<Stray>,
}

impl<'t, T: Transport + ?Sized> Uds<'t, T> {
    /// `target` must be one control unit. The functional address is refused.
    pub fn new(transport: &'t mut T, target: CanTarget) -> Result<Self> {
        Ok(Uds {
            transport,
            target: one_unit(target)?,
            strays: Vec::new(),
        })
    }

    /// The messages that came back during the latest operation and were set aside: see
    /// [`Stray`]. An empty list is the normal case, and the list is empty after an
    /// operation that failed before its messages were sorted.
    pub fn strays(&self) -> &[Stray] {
        &self.strays
    }

    /// The data record of `identifier` (service 22), without the identifier.
    ///
    /// One identifier is read per request: an answer to several can only be taken apart
    /// by someone who knows the length of each record.
    pub fn read_data_by_identifier(&mut self, identifier: u16) -> Result<Vec<u8>> {
        let [high, low] = identifier.to_be_bytes();
        let answer = self.ask(&[READ_DATA_BY_IDENTIFIER, high, low], 2)?;
        let data = answer.body();
        if data.is_empty() {
            return Err(answer.wrong_length(1, false, 0));
        }
        Ok(data.to_vec())
    }

    /// How many trouble codes have any of the status bits in `mask` set (service 19,
    /// sub-function 01).
    ///
    /// A count above zero when `mask` shares no bit with the status bits the control unit
    /// supports cannot be the answer to this request and is an error.
    pub fn dtc_count(&mut self, mask: DtcStatus) -> Result<DtcCount> {
        let answer = self.ask(
            &[READ_DTC_INFORMATION, NUMBER_OF_DTC_BY_STATUS_MASK, mask.0],
            1,
        )?;
        let &[availability, format, high, low] = answer.body() else {
            return Err(answer.wrong_length(4, true, answer.body().len()));
        };
        let count = u16::from_be_bytes([high, low]);
        if count != 0 && mask.0 & availability == 0 {
            return Err(answer.bad(AnswerFault::StatusOutsideMask));
        }
        Ok(DtcCount {
            availability: DtcStatus(availability),
            format: DtcFormat::from_byte(format),
            count,
        })
    }

    /// The trouble codes that have any of the status bits in `mask` set (service 19,
    /// sub-function 02).
    ///
    /// A code whose status shares no bit with `mask` cannot have been selected by this
    /// request and makes the answer an error. The availability mask is not part of this
    /// check, unlike in [`Uds::dtc_count`]: each code's own status is the direct evidence,
    /// and using the availability mask as well would turn a control unit that reports
    /// that mask wrongly into an error for every list.
    pub fn dtcs_by_status(&mut self, mask: DtcStatus) -> Result<DtcList> {
        let answer = self.ask(&[READ_DTC_INFORMATION, DTC_BY_STATUS_MASK, mask.0], 1)?;
        let list = dtc_list(&answer)?;
        if list
            .entries
            .iter()
            .any(|entry| entry.status.0 & mask.0 == 0)
        {
            return Err(answer.bad(AnswerFault::StatusOutsideMask));
        }
        Ok(list)
    }

    /// Every trouble code the control unit can set, with its status (service 19,
    /// sub-function 0A).
    pub fn supported_dtcs(&mut self) -> Result<DtcList> {
        let answer = self.ask(&[READ_DTC_INFORMATION, SUPPORTED_DTC], 1)?;
        dtc_list(&answer)
    }

    /// Which snapshots the control unit has stored (service 19, sub-function 03).
    pub fn snapshot_identification(&mut self) -> Result<Vec<SnapshotId>> {
        let answer = self.ask(&[READ_DTC_INFORMATION, DTC_SNAPSHOT_IDENTIFICATION], 1)?;
        let snapshots = groups_of_four(&answer, answer.body())?
            .map(|[high, middle, low, record]| SnapshotId {
                dtc: UdsDtc([high, middle, low]),
                record,
            })
            .collect();
        Ok(snapshots)
    }

    /// The snapshot data stored for `dtc` (service 19, sub-function 04). `record` is a
    /// record number, or FF for all records.
    pub fn snapshot_records(&mut self, dtc: UdsDtc, record: u8) -> Result<DtcRecords> {
        self.records(DTC_SNAPSHOT_RECORD_BY_DTC_NUMBER, dtc, record)
    }

    /// The extended data stored for `dtc` (service 19, sub-function 06). `record` is a
    /// record number, FE for all regulated OBD records (numbers 90 to EF), or FF for all
    /// records.
    pub fn extended_data_records(&mut self, dtc: UdsDtc, record: u8) -> Result<DtcRecords> {
        self.records(DTC_EXT_DATA_RECORD_BY_DTC_NUMBER, dtc, record)
    }

    /// The answer repeats the code. When records are stored, the first starts with a
    /// record number that was asked for: the number itself, any number for FF, and for
    /// extended data FE a number from 90 to EF.
    fn records(&mut self, sub_function: u8, dtc: UdsDtc, record: u8) -> Result<DtcRecords> {
        let [high, middle, low] = dtc.0;
        let answer = self.ask(
            &[
                READ_DTC_INFORMATION,
                sub_function,
                high,
                middle,
                low,
                record,
            ],
            4,
        )?;
        let Some((&status, records)) = answer.body().split_first() else {
            return Err(answer.bad(AnswerFault::TooShort));
        };
        if let Some(&first) = records.first() {
            let asked_for = match (sub_function, record) {
                (_, ALL_RECORDS) => true,
                (DTC_EXT_DATA_RECORD_BY_DTC_NUMBER, ALL_OBD_RECORDS) => {
                    OBD_EXT_DATA_RECORDS.contains(&first)
                }
                _ => first == record,
            };
            if !asked_for {
                return Err(answer.bad(AnswerFault::OtherRecord));
            }
        }
        Ok(DtcRecords {
            dtc,
            status: DtcStatus(status),
            records: records.to_vec(),
        })
    }

    /// Sends `request`. A positive response repeats its `echoed` bytes after the service.
    fn ask(&mut self, request: &[u8], echoed: usize) -> Result<Answer> {
        exchange_one(
            self.transport,
            &self.target,
            request,
            &request[1..=echoed],
            &mut self.strays,
        )
    }
}

/// Splits `bytes` into entries of four bytes.
///
/// Zero bytes after the last entry that has anything in it are fill and are dropped,
/// whether they make up whole entries or not. A list that ends inside an entry with
/// something in it is an error.
fn groups_of_four<'r>(
    answer: &Answer,
    bytes: &'r [u8],
) -> Result<impl Iterator<Item = [u8; 4]> + 'r> {
    let used = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |at| at + 1);
    let whole = used.div_ceil(4) * 4;
    let entries = bytes.get(..whole).ok_or_else(|| {
        answer.bad(AnswerFault::PartialEntry {
            extra: bytes.len() % 4,
        })
    })?;
    Ok(entries
        .chunks_exact(4)
        .map(|group| [group[0], group[1], group[2], group[3]]))
}

/// An availability mask followed by any number of trouble codes with their status.
fn dtc_list(answer: &Answer) -> Result<DtcList> {
    let Some((&availability, entries)) = answer.body().split_first() else {
        return Err(answer.bad(AnswerFault::TooShort));
    };
    Ok(DtcList {
        availability: DtcStatus(availability),
        entries: groups_of_four(answer, entries)?
            .map(|[high, middle, low, status]| DtcEntry {
                dtc: UdsDtc([high, middle, low]),
                status: DtcStatus(status),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::fake::{engine, engine_29bit, fault_of, received, Script};
    use crate::nrc::NegativeResponseCode;

    const TOO_SHORT: AnswerFault = AnswerFault::TooShort;
    const OTHER_IDENTIFIER: AnswerFault = AnswerFault::OtherIdentifier;
    const OTHER_SERVICE: AnswerFault = AnswerFault::OtherService;

    fn length(expected: usize, exactly: bool, actual: usize) -> AnswerFault {
        AnswerFault::DataLength {
            expected,
            exactly,
            actual,
        }
    }

    /// Runs `read` against a control unit that sends `answers` to `request`, and returns
    /// the result with the strays the operation set aside.
    fn with_answers<V>(
        request: &[u8],
        answers: &[&[u8]],
        read: impl FnOnce(&mut Uds<Script>) -> Result<V>,
    ) -> (Result<V>, Vec<Vec<u8>>) {
        let answers: Vec<(u32, &[u8])> = answers.iter().map(|answer| (0x7E8, *answer)).collect();
        let mut script = Script::new().on(engine(), request, &answers);
        let mut uds = Uds::new(&mut script, engine()).unwrap();
        let result = read(&mut uds);
        let strays = uds
            .strays()
            .iter()
            .map(|stray| stray.message.clone())
            .collect();
        script.finish();
        (result, strays)
    }

    fn with_answer<V>(
        request: &[u8],
        answer: &[u8],
        read: impl FnOnce(&mut Uds<Script>) -> Result<V>,
    ) -> Result<V> {
        with_answers(request, &[answer], read).0
    }

    #[test]
    fn the_functional_addresses_are_refused() {
        for target in [
            CanTarget::obd_functional(),
            CanTarget::obd_functional_29bit(),
        ] {
            let mut script = Script::new();
            assert!(matches!(
                Uds::new(&mut script, target),
                Err(Error::Refused(_))
            ));
            script.finish();
        }
    }

    #[test]
    fn a_control_unit_with_29_bit_identifiers_can_be_read() {
        let mut script = Script::new().on(
            engine_29bit(),
            &[0x22, 0xF1, 0x8C],
            &[(0x18DA_F110, &[0x62, 0xF1, 0x8C, 0x41])],
        );
        let mut uds = Uds::new(&mut script, engine_29bit()).unwrap();
        assert_eq!(uds.read_data_by_identifier(0xF18C).unwrap(), b"A");
        script.finish();
    }

    #[test]
    fn read_data_by_identifier_returns_the_record() {
        let data = with_answer(
            &[0x22, 0xF1, 0x8C],
            &[0x62, 0xF1, 0x8C, 0x41, 0x42, 0x43],
            |uds| uds.read_data_by_identifier(0xF18C),
        );
        assert_eq!(data.unwrap(), b"ABC");
        // A long record, as reassembled from several frames.
        let mut answer = vec![0x62, 0x02, 0x00];
        answer.extend(0..=200u8);
        let data = with_answer(&[0x22, 0x02, 0x00], &answer, |uds| {
            uds.read_data_by_identifier(0x0200)
        });
        assert_eq!(data.unwrap(), (0..=200u8).collect::<Vec<_>>());
    }

    #[test]
    fn read_data_by_identifier_checks_the_answer() {
        let read = |answer: &[u8]| {
            with_answer(&[0x22, 0xF1, 0x90], answer, |uds| {
                uds.read_data_by_identifier(0xF190)
            })
        };
        assert_eq!(fault_of(&read(&[0x62, 0xF1, 0x90])), &length(1, false, 0));
        assert_eq!(fault_of(&read(&[0x62, 0xF1])), &TOO_SHORT);
        assert_eq!(fault_of(&read(&[0x62])), &TOO_SHORT);
        assert_eq!(
            fault_of(&read(&[0x62, 0xF1, 0x91, 0x00])),
            &OTHER_IDENTIFIER
        );
        assert_eq!(
            fault_of(&read(&[0x62, 0xF0, 0x90, 0x00])),
            &OTHER_IDENTIFIER
        );
        assert_eq!(fault_of(&read(&[0x61, 0xF1, 0x90, 0x00])), &OTHER_SERVICE);
        assert_eq!(fault_of(&read(&[0x59, 0x02, 0xFF])), &OTHER_SERVICE);
        // The error carries the message as received.
        assert_eq!(
            received(&read(&[0x62, 0xF1, 0x91, 0x00])),
            [0x62, 0xF1, 0x91, 0x00]
        );
    }

    #[test]
    fn a_late_answer_for_another_identifier_is_set_aside() {
        let read = |answers: &[&[u8]]| {
            with_answers(&[0x22, 0xF1, 0x90], answers, |uds| {
                uds.read_data_by_identifier(0xF190)
            })
        };
        let late: &[u8] = &[0x62, 0xF1, 0x8C, 0x41];
        let wanted: &[u8] = &[0x62, 0xF1, 0x90, 0x42];

        let (result, strays) = read(&[late, wanted]);
        assert_eq!(result.unwrap(), [0x42]);
        assert_eq!(strays, [late]);

        let (result, strays) = read(&[&[0x7F, 0x22, 0x78], late, wanted]);
        assert_eq!(result.unwrap(), [0x42]);
        assert_eq!(strays, [late]);

        let (result, strays) = read(&[wanted, late]);
        assert_eq!(result.unwrap(), [0x42]);
        assert_eq!(strays, [late]);

        // The late answer alone is not the answer.
        let (result, strays) = read(&[late]);
        assert_eq!(fault_of(&result), &OTHER_IDENTIFIER);
        assert_eq!(received(&result), late);
        assert_eq!(strays, [late]);

        // Two answers for the identifier that was asked cannot be told apart.
        let (result, strays) = read(&[wanted, &[0x62, 0xF1, 0x90, 0x43]]);
        assert_eq!(
            fault_of(&result),
            &AnswerFault::SecondAnswer {
                first: wanted.to_vec()
            }
        );
        assert_eq!(received(&result), [0x62, 0xF1, 0x90, 0x43]);
        assert!(strays.is_empty());
    }

    #[test]
    fn the_strays_are_those_of_the_latest_operation() {
        let request = [0x22, 0xF1, 0x90];
        let mut script = Script::new()
            .on(
                engine(),
                &request,
                &[
                    (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
                    (0x7E8, &[0x62, 0xF1, 0x90, 0x42]),
                ],
            )
            .on(engine(), &request, &[(0x7E8, &[0x62, 0xF1, 0x90, 0x42])]);
        let mut uds = Uds::new(&mut script, engine()).unwrap();
        assert!(uds.strays().is_empty());
        uds.read_data_by_identifier(0xF190).unwrap();
        assert_eq!(uds.strays().len(), 1);
        assert_eq!(uds.strays()[0].unit.raw(), 0x7E8);
        uds.read_data_by_identifier(0xF190).unwrap();
        assert!(uds.strays().is_empty());
        script.finish();
    }

    #[test]
    fn a_failed_exchange_leaves_no_strays_from_the_one_before() {
        let request = [0x22, 0xF1, 0x90];
        let stray_then_answer: [(u32, &[u8]); 2] = [
            (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
            (0x7E8, &[0x62, 0xF1, 0x90, 0x42]),
        ];
        let mut script = Script::new()
            .on(engine(), &request, &stray_then_answer)
            .fails(engine(), &request, obdkit_stn::Error::AdapterReset)
            .on(engine(), &request, &stray_then_answer)
            .on(engine(), &request, &[(0x7E9, &[0x62, 0xF1, 0x90, 0x42])]);
        let mut uds = Uds::new(&mut script, engine()).unwrap();
        uds.read_data_by_identifier(0xF190).unwrap();
        assert_eq!(uds.strays().len(), 1);
        assert!(matches!(
            uds.read_data_by_identifier(0xF190),
            Err(Error::Driver(obdkit_stn::Error::AdapterReset))
        ));
        assert!(uds.strays().is_empty());
        uds.read_data_by_identifier(0xF190).unwrap();
        assert_eq!(uds.strays().len(), 1);
        let outside = uds.read_data_by_identifier(0xF190);
        assert_eq!(fault_of(&outside), &AnswerFault::OutsideTarget);
        assert!(uds.strays().is_empty());
        script.finish();
    }

    #[test]
    fn every_message_of_several_answers_is_in_the_error_or_the_strays() {
        let answers: [&[u8]; 4] = [
            &[0x62, 0xF1, 0x90, 0x01],
            &[0x62, 0xF1, 0x90, 0x02],
            &[0x62, 0xF1, 0x90, 0x03],
            &[0x7F, 0x22, 0x31],
        ];
        let (result, strays) = with_answers(&[0x22, 0xF1, 0x90], &answers, |uds| {
            uds.read_data_by_identifier(0xF190)
        });
        assert_eq!(
            fault_of(&result),
            &AnswerFault::SecondAnswer {
                first: answers[0].to_vec()
            }
        );
        assert_eq!(received(&result), answers[1]);
        assert_eq!(strays, answers[2..]);
    }

    #[test]
    fn negative_responses_carry_the_service_and_the_code() {
        for (byte, code) in [
            (0x31, NegativeResponseCode::RequestOutOfRange),
            (0x33, NegativeResponseCode::SecurityAccessDenied),
            (0x22, NegativeResponseCode::ConditionsNotCorrect),
            (
                0x7F,
                NegativeResponseCode::ServiceNotSupportedInActiveSession,
            ),
            (0xF0, NegativeResponseCode::Other(0xF0)),
        ] {
            let result = with_answer(&[0x22, 0xF1, 0x90], &[0x7F, 0x22, byte], |uds| {
                uds.read_data_by_identifier(0xF190)
            });
            assert!(
                matches!(result, Err(Error::Negative { service: 0x22, code: got }) if got == code),
                "0x{byte:02X}"
            );
        }
        let result = with_answer(&[0x19, 0x0A], &[0x7F, 0x19, 0x12], |uds| {
            uds.supported_dtcs()
        });
        assert!(matches!(
            result,
            Err(Error::Negative {
                service: 0x19,
                code: NegativeResponseCode::SubFunctionNotSupported
            })
        ));
    }

    #[test]
    fn pending_answers_are_followed_to_the_final_one() {
        let request = [0x22, 0xF1, 0x90];
        let mut script = Script::new()
            .on(
                engine(),
                &request,
                &[
                    (0x7E8, &[0x7F, 0x22, 0x78]),
                    (0x7E8, &[0x62, 0xF1, 0x90, 0x2A]),
                ],
            )
            .on(engine(), &request, &[(0x7E8, &[0x7F, 0x22, 0x78])])
            .on(engine(), &request, &[]);
        let mut uds = Uds::new(&mut script, engine()).unwrap();
        assert_eq!(uds.read_data_by_identifier(0xF190).unwrap(), [0x2A]);
        assert!(matches!(
            uds.read_data_by_identifier(0xF190),
            Err(Error::PendingWithoutAnswer { service: 0x22 })
        ));
        assert!(matches!(
            uds.read_data_by_identifier(0xF190),
            Err(Error::NoAnswer { service: 0x22 })
        ));
        script.finish();
    }

    #[test]
    fn dtc_count_reads_mask_format_and_count() {
        let count = with_answer(
            &[0x19, 0x01, 0x08],
            &[0x59, 0x01, 0x2F, 0x01, 0x01, 0x02],
            |uds| uds.dtc_count(DtcStatus(0x08)),
        )
        .unwrap();
        assert_eq!(
            count,
            DtcCount {
                availability: DtcStatus(0x2F),
                format: DtcFormat::Iso14229,
                count: 258,
            }
        );
    }

    #[test]
    fn every_dtc_format_identifier_is_named_or_kept() {
        let expected = [
            DtcFormat::SaeJ2012Da00,
            DtcFormat::Iso14229,
            DtcFormat::SaeJ1939,
            DtcFormat::Iso11992,
            DtcFormat::SaeJ2012Da04,
        ];
        for byte in 0u8..=0xFF {
            let format = expected
                .get(usize::from(byte))
                .copied()
                .unwrap_or(DtcFormat::Other(byte));
            assert_eq!(DtcFormat::from_byte(byte), format);
        }
    }

    #[test]
    fn dtc_count_checks_the_answer() {
        let read = |answer: &[u8]| {
            with_answer(&[0x19, 0x01, 0xFF], answer, |uds| {
                uds.dtc_count(DtcStatus(0xFF))
            })
        };
        assert_eq!(
            fault_of(&read(&[0x59, 0x01, 0xFF, 0x01, 0x00])),
            &length(4, true, 3)
        );
        assert_eq!(fault_of(&read(&[0x59, 0x01])), &length(4, true, 0));
        assert_eq!(
            fault_of(&read(&[0x59, 0x01, 0xFF, 0x01, 0x00, 0x01, 0x00])),
            &length(4, true, 5)
        );
        assert_eq!(fault_of(&read(&[0x59])), &TOO_SHORT);
        assert_eq!(
            fault_of(&read(&[0x59, 0x02, 0xFF, 0x01, 0x00, 0x01])),
            &OTHER_IDENTIFIER
        );
    }

    #[test]
    fn a_count_the_mask_cannot_have_selected_is_refused() {
        let read = |mask: u8, answer: &[u8]| {
            with_answer(&[0x19, 0x01, mask], answer, |uds| {
                uds.dtc_count(DtcStatus(mask))
            })
        };
        // The unit supports bits 0 to 3 only; bit 7 selects nothing.
        assert_eq!(
            fault_of(&read(0x80, &[0x59, 0x01, 0x0F, 0x01, 0x00, 0x03])),
            &AnswerFault::StatusOutsideMask
        );
        assert_eq!(
            fault_of(&read(0x00, &[0x59, 0x01, 0xFF, 0x01, 0x00, 0x01])),
            &AnswerFault::StatusOutsideMask
        );
        assert_eq!(
            read(0x80, &[0x59, 0x01, 0x0F, 0x01, 0x00, 0x00])
                .unwrap()
                .count,
            0
        );
        assert_eq!(
            read(0x88, &[0x59, 0x01, 0x0F, 0x01, 0x00, 0x03])
                .unwrap()
                .count,
            3
        );
    }

    #[test]
    fn dtcs_by_status_lists_codes_with_their_status() {
        let list = with_answer(
            &[0x19, 0x02, 0x0D],
            &[
                0x59, 0x02, 0xFF, 0x01, 0x71, 0x00, 0x2C, 0xC1, 0x00, 0x87, 0x08,
            ],
            |uds| uds.dtcs_by_status(DtcStatus(0x0D)),
        )
        .unwrap();
        assert_eq!(list.availability, DtcStatus(0xFF));
        assert_eq!(
            list.entries,
            [
                DtcEntry {
                    dtc: UdsDtc([0x01, 0x71, 0x00]),
                    status: DtcStatus(0x2C),
                },
                DtcEntry {
                    dtc: UdsDtc([0xC1, 0x00, 0x87]),
                    status: DtcStatus(0x08),
                },
            ]
        );
        assert!(list.entries[0].status.confirmed() && list.entries[0].status.pending());
        assert_eq!(list.entries[1].dtc.code().to_string(), "U0100");
    }

    #[test]
    fn a_code_the_mask_cannot_have_selected_is_refused() {
        let read = |mask: u8| {
            with_answer(
                &[0x19, 0x02, mask],
                &[
                    0x59, 0x02, 0xFF, 0x01, 0x71, 0x00, 0x2C, 0xC1, 0x00, 0x87, 0x08,
                ],
                |uds| uds.dtcs_by_status(DtcStatus(mask)),
            )
        };
        // Statuses 2C and 08: both have bit 3, only the first has bits 2 and 5.
        assert_eq!(read(0x08).unwrap().entries.len(), 2);
        assert_eq!(read(0xFF).unwrap().entries.len(), 2);
        for mask in [0x04, 0x20, 0x24, 0x01, 0x80, 0x00] {
            let result = read(mask);
            assert_eq!(
                fault_of(&result),
                &AnswerFault::StatusOutsideMask,
                "{mask:02X}"
            );
            assert_eq!(received(&result).len(), 11);
        }
    }

    #[test]
    fn a_list_without_codes_is_empty() {
        let list = with_answer(&[0x19, 0x02, 0x08], &[0x59, 0x02, 0x7F], |uds| {
            uds.dtcs_by_status(DtcStatus(0x08))
        })
        .unwrap();
        assert_eq!(list.availability, DtcStatus(0x7F));
        assert!(list.entries.is_empty());
    }

    #[test]
    fn supported_dtcs_uses_its_own_sub_function() {
        let list = with_answer(
            &[0x19, 0x0A],
            &[0x59, 0x0A, 0x09, 0x12, 0x34, 0x56, 0x00],
            |uds| uds.supported_dtcs(),
        )
        .unwrap();
        assert_eq!(list.availability, DtcStatus(0x09));
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].dtc.to_string(), "123456");
        assert_eq!(list.entries[0].status, DtcStatus(0x00));
        let wrong = with_answer(&[0x19, 0x0A], &[0x59, 0x02, 0x09], |uds| {
            uds.supported_dtcs()
        });
        assert_eq!(fault_of(&wrong), &OTHER_IDENTIFIER);
    }

    #[test]
    fn zero_bytes_after_the_last_code_are_fill() {
        let read = |tail: &[u8]| {
            let mut answer = vec![0x59, 0x0A, 0xFF, 0x01, 0x71, 0x00, 0x2C];
            answer.extend_from_slice(tail);
            with_answer(&[0x19, 0x0A], &answer, |uds| uds.supported_dtcs())
        };
        for fill in 0..=9 {
            let list = read(&vec![0x00; fill]).unwrap();
            assert_eq!(list.entries.len(), 1, "{fill} zero bytes");
            assert_eq!(list.entries[0].dtc, UdsDtc([0x01, 0x71, 0x00]));
        }
        // A list of nothing but fill is empty.
        let only_fill = with_answer(&[0x19, 0x0A], &[0x59, 0x0A, 0xFF, 0, 0, 0, 0, 0], |uds| {
            uds.supported_dtcs()
        });
        assert!(only_fill.unwrap().entries.is_empty());
        // Zero bytes inside an entry that has anything in it belong to the entry.
        assert_eq!(
            read(&[0x12, 0x00, 0x00, 0x00]).unwrap().entries[1],
            DtcEntry {
                dtc: UdsDtc([0x12, 0x00, 0x00]),
                status: DtcStatus(0x00),
            }
        );
        // An all-zero entry before a real one is an entry.
        assert_eq!(
            read(&[0, 0, 0, 0, 0x12, 0x34, 0x56, 0x08])
                .unwrap()
                .entries
                .len(),
            3
        );
    }

    #[test]
    fn a_list_that_ends_inside_an_entry_is_refused() {
        let read = |tail: &[u8]| {
            let mut answer = vec![0x59, 0x02, 0xFF, 0x01, 0x71, 0x00, 0x2C];
            answer.extend_from_slice(tail);
            with_answer(&[0x19, 0x02, 0xFF], &answer, |uds| {
                uds.dtcs_by_status(DtcStatus(0xFF))
            })
        };
        let cases: [(&[u8], usize); 5] = [
            (&[0xC1], 1),
            (&[0xC1, 0x00], 2),
            (&[0xC1, 0x00, 0x87], 3),
            (&[0x00, 0x00, 0x87], 3),
            (&[0xC1, 0x00, 0x87, 0x08, 0x00, 0x01], 2),
        ];
        for (tail, extra) in cases {
            assert_eq!(
                fault_of(&read(tail)),
                &AnswerFault::PartialEntry { extra },
                "{tail:02X?}"
            );
        }
        let no_mask = with_answer(&[0x19, 0x02, 0xFF], &[0x59, 0x02], |uds| {
            uds.dtcs_by_status(DtcStatus(0xFF))
        });
        assert_eq!(fault_of(&no_mask), &TOO_SHORT);
        let short = with_answer(&[0x19, 0x02, 0xFF], &[0x59], |uds| {
            uds.dtcs_by_status(DtcStatus(0xFF))
        });
        assert_eq!(fault_of(&short), &TOO_SHORT);
        let other = with_answer(&[0x19, 0x02, 0xFF], &[0x59, 0x0A, 0xFF], |uds| {
            uds.dtcs_by_status(DtcStatus(0xFF))
        });
        assert_eq!(fault_of(&other), &OTHER_IDENTIFIER);
    }

    #[test]
    fn snapshot_identification_lists_codes_with_record_numbers() {
        let read =
            |answer: &[u8]| with_answer(&[0x19, 0x03], answer, |uds| uds.snapshot_identification());
        assert_eq!(
            read(&[0x59, 0x03, 0x01, 0x71, 0x00, 0x01, 0x01, 0x71, 0x00, 0x02]).unwrap(),
            [
                SnapshotId {
                    dtc: UdsDtc([0x01, 0x71, 0x00]),
                    record: 1,
                },
                SnapshotId {
                    dtc: UdsDtc([0x01, 0x71, 0x00]),
                    record: 2,
                },
            ]
        );
        assert!(read(&[0x59, 0x03]).unwrap().is_empty());
        assert_eq!(
            read(&[0x59, 0x03, 0x01, 0x71, 0x00, 0x01, 0x00, 0x00])
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            fault_of(&read(&[0x59, 0x03, 0x01, 0x71, 0x00, 0x01, 0x01])),
            &AnswerFault::PartialEntry { extra: 1 }
        );
        // Zero bytes after the last entry with anything in it are fill, whole entries
        // or not. An all-zero entry before a real one is an entry.
        for fill in 0..=9 {
            let mut answer = vec![0x59, 0x03, 0x01, 0x71, 0x00, 0x01];
            answer.extend(std::iter::repeat_n(0x00, fill));
            assert_eq!(read(&answer).unwrap().len(), 1, "{fill} zero bytes");
        }
        assert!(read(&[0x59, 0x03, 0, 0, 0, 0, 0, 0]).unwrap().is_empty());
        assert_eq!(
            read(&[0x59, 0x03, 0, 0, 0, 0, 0x01, 0x71, 0x00, 0x02])
                .unwrap()
                .len(),
            2
        );
        // An entry whose record number is zero keeps its place when a code is in it.
        assert_eq!(
            read(&[0x59, 0x03, 0x01, 0x71, 0x00, 0x00, 0x00]).unwrap(),
            [SnapshotId {
                dtc: UdsDtc([0x01, 0x71, 0x00]),
                record: 0,
            }]
        );
        assert_eq!(
            fault_of(&read(&[0x59, 0x03, 0x01, 0x71, 0x00, 0x01, 0x00, 0x71])),
            &AnswerFault::PartialEntry { extra: 2 }
        );
        assert_eq!(fault_of(&read(&[0x59])), &TOO_SHORT);
        assert_eq!(
            fault_of(&read(&[0x59, 0x04, 0x01, 0x71, 0x00, 0x01])),
            &OTHER_IDENTIFIER
        );
    }

    #[test]
    fn snapshot_and_extended_data_records_come_back_whole() {
        let dtc = UdsDtc([0x01, 0x71, 0x00]);
        let records = with_answer(
            &[0x19, 0x04, 0x01, 0x71, 0x00, 0xFF],
            &[
                0x59, 0x04, 0x01, 0x71, 0x00, 0x2C, 0x01, 0x01, 0xF4, 0x0C, 0x1A, 0xF8,
            ],
            |uds| uds.snapshot_records(dtc, 0xFF),
        )
        .unwrap();
        assert_eq!(
            records,
            DtcRecords {
                dtc,
                status: DtcStatus(0x2C),
                records: vec![0x01, 0x01, 0xF4, 0x0C, 0x1A, 0xF8],
            }
        );
        let records = with_answer(
            &[0x19, 0x06, 0x01, 0x71, 0x00, 0x01],
            &[0x59, 0x06, 0x01, 0x71, 0x00, 0x2C, 0x01, 0x05],
            |uds| uds.extended_data_records(dtc, 0x01),
        )
        .unwrap();
        assert_eq!(records.records, [0x01, 0x05]);
        // A code that is known but has nothing stored.
        for record in [0x01, 0xFF] {
            let records = with_answer(
                &[0x19, 0x06, 0x01, 0x71, 0x00, record],
                &[0x59, 0x06, 0x01, 0x71, 0x00, 0x00],
                |uds| uds.extended_data_records(dtc, record),
            )
            .unwrap();
            assert_eq!(records.status, DtcStatus(0x00));
            assert!(records.records.is_empty());
        }
    }

    #[test]
    fn a_record_with_another_number_than_the_one_asked_for_is_refused() {
        let dtc = UdsDtc([0x01, 0x71, 0x00]);
        type Read = fn(&mut Uds<Script>, UdsDtc, u8) -> Result<DtcRecords>;
        let reads: [(u8, Read); 2] = [
            (0x04, |uds, dtc, record| uds.snapshot_records(dtc, record)),
            (0x06, |uds, dtc, record| {
                uds.extended_data_records(dtc, record)
            }),
        ];
        for (sub_function, read) in reads {
            let ask = |record: u8, sent: u8| {
                with_answer(
                    &[0x19, sub_function, 0x01, 0x71, 0x00, record],
                    &[0x59, sub_function, 0x01, 0x71, 0x00, 0x2C, sent, 0x05],
                    |uds| read(uds, dtc, record),
                )
            };
            assert_eq!(ask(0x02, 0x02).unwrap().records, [0x02, 0x05]);
            let wrong = ask(0x02, 0x01);
            assert_eq!(fault_of(&wrong), &AnswerFault::OtherRecord);
            assert_eq!(received(&wrong)[6..], [0x01, 0x05]);
            assert_eq!(fault_of(&ask(0x01, 0xFF)), &AnswerFault::OtherRecord);
            // Asking for all records accepts whichever comes first.
            assert_eq!(ask(0xFF, 0x01).unwrap().records, [0x01, 0x05]);
            assert_eq!(ask(0xFF, 0x07).unwrap().records, [0x07, 0x05]);
        }
    }

    #[test]
    fn extended_data_record_fe_asks_for_the_regulated_obd_records() {
        let dtc = UdsDtc([0x01, 0x71, 0x00]);
        let extended = |sent: u8| {
            with_answer(
                &[0x19, 0x06, 0x01, 0x71, 0x00, 0xFE],
                &[0x59, 0x06, 0x01, 0x71, 0x00, 0x2C, sent, 0x05],
                |uds| uds.extended_data_records(dtc, 0xFE),
            )
        };
        for sent in [0x90, 0x91, 0xC0, 0xEF] {
            assert_eq!(extended(sent).unwrap().records, [sent, 0x05], "{sent:02X}");
        }
        for sent in [0x00, 0x01, 0x8F, 0xF0, 0xFE, 0xFF] {
            assert_eq!(
                fault_of(&extended(sent)),
                &AnswerFault::OtherRecord,
                "{sent:02X}"
            );
        }
        // Nothing stored is still an answer.
        let none = with_answer(
            &[0x19, 0x06, 0x01, 0x71, 0x00, 0xFE],
            &[0x59, 0x06, 0x01, 0x71, 0x00, 0x2C],
            |uds| uds.extended_data_records(dtc, 0xFE),
        );
        assert!(none.unwrap().records.is_empty());
        // For snapshots FE is a record number like any other.
        let snapshot = |sent: u8| {
            with_answer(
                &[0x19, 0x04, 0x01, 0x71, 0x00, 0xFE],
                &[0x59, 0x04, 0x01, 0x71, 0x00, 0x2C, sent, 0x05],
                |uds| uds.snapshot_records(dtc, 0xFE),
            )
        };
        assert!(snapshot(0xFE).is_ok());
        assert_eq!(fault_of(&snapshot(0x90)), &AnswerFault::OtherRecord);
    }

    #[test]
    fn record_reads_check_the_answer() {
        let dtc = UdsDtc([0x01, 0x71, 0x00]);
        let read = |answer: &[u8]| {
            with_answer(&[0x19, 0x04, 0x01, 0x71, 0x00, 0x01], answer, |uds| {
                uds.snapshot_records(dtc, 0x01)
            })
        };
        assert_eq!(fault_of(&read(&[0x59, 0x04, 0x01, 0x71, 0x00])), &TOO_SHORT);
        assert_eq!(fault_of(&read(&[0x59, 0x04, 0x01, 0x71])), &TOO_SHORT);
        assert_eq!(fault_of(&read(&[0x59])), &TOO_SHORT);
        // Another code, or the other kind of record.
        assert_eq!(
            fault_of(&read(&[0x59, 0x04, 0x01, 0x71, 0x01, 0x2C])),
            &OTHER_IDENTIFIER
        );
        assert_eq!(
            fault_of(&read(&[0x59, 0x06, 0x01, 0x71, 0x00, 0x2C])),
            &OTHER_IDENTIFIER
        );
    }

    #[test]
    fn requests_never_set_the_suppress_response_bit_and_fit_one_frame() {
        use crate::fake::Always;
        let mut always = Always::new(Vec::new());
        let mut uds = Uds::new(&mut always, engine()).unwrap();
        let dtc = UdsDtc([0xFF, 0xFF, 0xFF]);
        let _ = uds.read_data_by_identifier(0xFFFF);
        let _ = uds.dtc_count(DtcStatus(0xFF));
        let _ = uds.dtcs_by_status(DtcStatus(0xFF));
        let _ = uds.supported_dtcs();
        let _ = uds.snapshot_identification();
        let _ = uds.snapshot_records(dtc, 0xFF);
        let _ = uds.extended_data_records(dtc, 0xFF);
        assert_eq!(always.requests.len(), 7);
        for request in &always.requests {
            assert!(request.len() <= 7);
            assert!(request[0] == 0x22 || request[0] == 0x19);
            if request[0] == 0x19 {
                assert!(
                    [0x01, 0x02, 0x03, 0x04, 0x06, 0x0A].contains(&request[1]),
                    "{request:02X?}"
                );
            }
        }
    }
}
