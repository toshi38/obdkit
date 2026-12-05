//! KWP2000 services (ISO 14230-3) on CAN that read from one control unit.
//!
//! The data that comes back is defined by the vehicle manufacturer and is returned as
//! bytes. A negative response code is named only if ISO 14230-3 and ISO 14229-1 define it
//! alike (10, 11, 12, 21, 31, 33, 35, 36, 37 and 78). Every other code comes back as
//! [`crate::NegativeResponseCode::Other`] with its byte.

use crate::error::{Error, Result};
use crate::transport::{exchange_one, one_unit, Stray, Transport};
use obdkit_stn::CanTarget;

const READ_ECU_IDENTIFICATION: u8 = 0x1A;
const READ_DATA_BY_LOCAL_IDENTIFIER: u8 = 0x21;

/// KWP2000 requests to one control unit.
pub struct Kwp<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    target: CanTarget,
    strays: Vec<Stray>,
}

impl<'t, T: Transport + ?Sized> Kwp<'t, T> {
    /// `target` must be one control unit. The functional address is refused.
    pub fn new(transport: &'t mut T, target: CanTarget) -> Result<Self> {
        Ok(Kwp {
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

    /// The identification data selected by `option` (service 1A), without the option.
    pub fn read_ecu_identification(&mut self, option: u8) -> Result<Vec<u8>> {
        self.read(READ_ECU_IDENTIFICATION, option)
    }

    /// The record of local identifier `identifier` (service 21), without the identifier.
    pub fn read_data_by_local_identifier(&mut self, identifier: u8) -> Result<Vec<u8>> {
        self.read(READ_DATA_BY_LOCAL_IDENTIFIER, identifier)
    }

    fn read(&mut self, service: u8, identifier: u8) -> Result<Vec<u8>> {
        let answer = exchange_one(
            self.transport,
            &self.target,
            &[service, identifier],
            &[identifier],
            &mut self.strays,
        )
        .map_err(|error| match error {
            Error::Negative { service, code } => Error::Negative {
                service,
                code: code.as_kwp2000(),
            },
            other => other,
        })?;
        let data = answer.body();
        if data.is_empty() {
            return Err(answer.wrong_length(1, false, 0));
        }
        Ok(data.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AnswerFault;
    use crate::fake::{engine, fault_of, Script};
    use crate::nrc::NegativeResponseCode;

    #[test]
    fn the_functional_address_is_refused() {
        let mut script = Script::new();
        assert!(matches!(
            Kwp::new(&mut script, CanTarget::obd_functional()),
            Err(Error::Refused(_))
        ));
        script.finish();
    }

    #[test]
    fn both_reads_return_the_data_after_the_identifier() {
        let mut script = Script::new()
            .on(
                engine(),
                &[0x1A, 0x9B],
                &[(0x7E8, &[0x5A, 0x9B, 0x30, 0x31, 0x32])],
            )
            .on(
                engine(),
                &[0x21, 0x01],
                &[
                    (0x7E8, &[0x7F, 0x21, 0x78]),
                    (0x7E8, &[0x61, 0x02, 0xBB]),
                    (0x7E8, &[0x61, 0x01, 0xAA]),
                ],
            );
        let mut kwp = Kwp::new(&mut script, engine()).unwrap();
        assert_eq!(kwp.read_ecu_identification(0x9B).unwrap(), b"012");
        assert!(kwp.strays().is_empty());
        assert_eq!(kwp.read_data_by_local_identifier(0x01).unwrap(), [0xAA]);
        // The answer for another local identifier was set aside.
        assert_eq!(kwp.strays().len(), 1);
        assert_eq!(kwp.strays()[0].message, [0x61, 0x02, 0xBB]);
        script.finish();
    }

    #[test]
    fn a_failed_exchange_leaves_no_strays_from_the_one_before() {
        let request = [0x21, 0x01];
        let stray_then_answer: [(u32, &[u8]); 2] =
            [(0x7E8, &[0x61, 0x02, 0xBB]), (0x7E8, &[0x61, 0x01, 0xAA])];
        let mut script = Script::new()
            .on(engine(), &request, &stray_then_answer)
            .fails(engine(), &request, obdkit_stn::Error::AdapterReset)
            .on(engine(), &request, &stray_then_answer)
            .on(engine(), &request, &[(0x7E9, &[0x61, 0x01, 0xAA])]);
        let mut kwp = Kwp::new(&mut script, engine()).unwrap();
        kwp.read_data_by_local_identifier(0x01).unwrap();
        assert_eq!(kwp.strays().len(), 1);
        assert!(matches!(
            kwp.read_data_by_local_identifier(0x01),
            Err(Error::Driver(obdkit_stn::Error::AdapterReset))
        ));
        assert!(kwp.strays().is_empty());
        kwp.read_data_by_local_identifier(0x01).unwrap();
        assert_eq!(kwp.strays().len(), 1);
        assert_eq!(
            fault_of(&kwp.read_data_by_local_identifier(0x01)),
            &AnswerFault::OutsideTarget
        );
        assert!(kwp.strays().is_empty());
        script.finish();
    }

    #[test]
    fn answers_are_checked() {
        type Read = fn(&mut Kwp<Script>) -> Result<Vec<u8>>;
        let reads: [(u8, Read); 2] = [
            (0x1A, |kwp| kwp.read_ecu_identification(0x80)),
            (0x21, |kwp| kwp.read_data_by_local_identifier(0x80)),
        ];
        for (service, read) in reads {
            let positive = service + 0x40;
            let outcome = |answers: &[(u32, &[u8])]| {
                let mut script = Script::new().on(engine(), &[service, 0x80], answers);
                let result = read(&mut Kwp::new(&mut script, engine()).unwrap());
                script.finish();
                result
            };
            assert!(matches!(
                outcome(&[]),
                Err(Error::NoAnswer { service: got }) if got == service
            ));
            assert_eq!(
                fault_of(&outcome(&[(0x7E8, &[positive, 0x80])])),
                &AnswerFault::DataLength {
                    expected: 1,
                    exactly: false,
                    actual: 0
                }
            );
            assert_eq!(
                fault_of(&outcome(&[(0x7E8, &[positive])])),
                &AnswerFault::TooShort
            );
            assert_eq!(
                fault_of(&outcome(&[(0x7E8, &[positive, 0x81, 0x00])])),
                &AnswerFault::OtherIdentifier
            );
            assert_eq!(
                fault_of(&outcome(&[(0x7E8, &[0x62, 0x80, 0x00])])),
                &AnswerFault::OtherService
            );
            assert!(matches!(
                outcome(&[(0x7E8, &[0x7F, service, 0x78])]),
                Err(Error::PendingWithoutAnswer { .. })
            ));
        }
    }

    #[test]
    fn negative_response_codes_are_named_only_where_kwp2000_agrees() {
        use NegativeResponseCode as Code;
        let table = [
            (0x10, Code::GeneralReject),
            (0x11, Code::ServiceNotSupported),
            (0x12, Code::SubFunctionNotSupported),
            (0x21, Code::BusyRepeatRequest),
            (0x31, Code::RequestOutOfRange),
            (0x33, Code::SecurityAccessDenied),
            (0x35, Code::InvalidKey),
            (0x36, Code::ExceededNumberOfAttempts),
            (0x37, Code::RequiredTimeDelayNotExpired),
            // Codes with a name in ISO 14229-1 that KWP2000 uses differently or not at all.
            (0x13, Code::Other(0x13)),
            (0x22, Code::Other(0x22)),
            (0x23, Code::Other(0x23)),
            (0x24, Code::Other(0x24)),
            (0x7F, Code::Other(0x7F)),
            (0x80, Code::Other(0x80)),
            (0x93, Code::Other(0x93)),
        ];
        for (byte, code) in table {
            let mut script =
                Script::new().on(engine(), &[0x21, 0x01], &[(0x7E8, &[0x7F, 0x21, byte])]);
            let result = Kwp::new(&mut script, engine())
                .unwrap()
                .read_data_by_local_identifier(0x01);
            assert!(
                matches!(result, Err(Error::Negative { service: 0x21, code: got }) if got == code),
                "0x{byte:02X}"
            );
        }
    }
}
