//! The requests this crate sends.
//!
//! [`ReadRequest`] is the only request type the adapter accepts, and it can only be built
//! from a service on the read-only list below. There is no other way to put diagnostic
//! bytes on the bus through this crate, so code built on it cannot change a vehicle.

use crate::error::{Error, Result};

/// Services that only read from a control unit.
const READ_ONLY_SERVICES: &[(u8, &str)] = &[
    (0x01, "OBD current data"),
    (0x02, "OBD freeze frame data"),
    (0x03, "OBD stored trouble codes"),
    (0x05, "OBD oxygen sensor monitoring results"),
    (0x06, "OBD on-board monitoring results"),
    (0x07, "OBD pending trouble codes"),
    (0x09, "OBD vehicle information"),
    (0x0A, "OBD permanent trouble codes"),
    (0x12, "KWP2000 read freeze frame data"),
    (0x13, "KWP2000 read trouble codes"),
    (0x17, "KWP2000 read status of trouble codes"),
    (0x18, "KWP2000 read trouble codes by status"),
    (0x19, "UDS read DTC information"),
    (0x1A, "KWP2000 read ECU identification"),
    (0x21, "KWP2000 read data by local identifier"),
    (0x22, "UDS read data by identifier"),
    (0x3E, "tester present"),
];

/// Longest request that fits an ISO 15765-2 single frame with normal addressing.
pub(crate) const MAX_SINGLE_FRAME: usize = 7;

/// The one service that has a request longer than a single frame.
const SERVICE_WITH_LONG_REQUESTS: u8 = 0x22;

/// The most data identifiers in one UDS read data by identifier request.
const MAX_IDENTIFIERS: usize = 32;

/// Longest request accepted: service 22 and `MAX_IDENTIFIERS` identifiers of two bytes.
///
/// ISO 15765-2 could carry 4095 bytes. The limit is set by what a read needs, not by what
/// the transport can do. 32 identifiers is far more than a caller polling a set of values
/// groups into one request. At that size the request is a first frame and nine
/// consecutive frames, under two seconds on the bus at the slowest pace a control unit
/// can ask for, and the command line that carries it to the adapter is 149 characters at
/// most.
pub(crate) const MAX_REQUEST: usize = 1 + 2 * MAX_IDENTIFIERS;

/// A diagnostic request that only reads.
///
/// # What the bytes after the service can mean
///
/// The first byte decides whether a request is accepted, so the bytes after it must not be
/// able to turn a read into something else. Up to seven bytes (one frame) every service on
/// the list is accepted with any parameters. Beyond that only one form exists, because
/// only one service has a use for it:
///
/// - **UDS 22, read data by identifier.** Every two bytes after the service are one more
///   data identifier to read (ISO 14229-1). The service has no sub-function byte, so there
///   is no suppress-positive-response bit, and nothing follows the identifiers. A longer
///   request is accepted only as the service and whole identifiers, 4 to 32 of them (9 to
///   65 bytes, always an odd number), and all it can do is read more identifiers.
/// - **OBD 01, 02, 03, 05, 06, 07, 09, 0A.** The parameters are identifiers of what to
///   read: up to six PIDs, monitor or information types, up to three PID and frame pairs
///   for service 02, none for 03, 07 and 0A. SAE J1979 defines no request above seven
///   bytes, so none is accepted.
/// - **UDS 19, read DTC information.** The byte after the service is a sub-function that
///   selects a report, followed by a status mask, a trouble code or a record number. Every
///   report type reads. Bit 7 of the sub-function suppresses the positive response: the
///   control unit does the same read and does not answer. The longest defined request is
///   seven bytes, so none above that is accepted.
/// - **Tester present, 3E.** One sub-function byte, 00, or 80 to suppress the answer.
///   KWP2000 has a "response required" byte in its place. Nothing longer is defined. Either
///   form keeps a session alive that another tester opened and changes nothing else.
/// - **KWP2000 12, 13, 17, 18, 1A, 21.** A record number, a group of trouble codes, a
///   trouble code, a status, an identification option, a local identifier. No request is
///   longer than five bytes. No longer form is accepted for any of them.
///
/// Service 21, and service 22 on a control unit that speaks KWP2000, take an optional
/// transmission mode byte after the identifier: single, slow, medium, fast or stop. All
/// but single start periodic transmission of the record, which runs until it is stopped
/// or the session times out. That changes the control unit's state, though it writes
/// nothing to memory. It fits one frame, so it is not a matter of length, and a request of
/// one frame is accepted with any parameters today, as is a service 22 request with half
/// an identifier. Whether to refuse both is issue #93.
///
/// So a request above seven bytes is refused unless it is service 22 with whole
/// identifiers. No request of exactly eight bytes can be built: service 22 with whole
/// identifiers always has an odd length, and no other service goes beyond seven.
///
/// Service 22 is also a KWP2000 service, read data by common identifier, which takes one
/// identifier. KWP2000 defines no form of it with several identifiers, and how a control
/// unit that speaks KWP2000 treats a long one is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    bytes: Vec<u8>,
}

impl ReadRequest {
    /// Accepts `bytes` if the first byte is a read-only service and the request is either
    /// at most 7 bytes (an ISO 15765-2 single frame), or UDS service 22 followed by 4 to 32
    /// whole data identifiers (9 to 65 bytes).
    ///
    /// A request longer than 7 bytes is sent as a first frame and consecutive frames, to
    /// one control unit only: [`Adapter::can_request`](crate::Adapter::can_request) refuses
    /// it on a functional target.
    pub fn new(bytes: &[u8]) -> Result<Self> {
        let Some(&service) = bytes.first() else {
            return Err(Error::RequestRefused("the request is empty".into()));
        };
        if !READ_ONLY_SERVICES.iter().any(|(id, _)| *id == service) {
            return Err(Error::RequestRefused(format!(
                "service 0x{service:02X} is not on the read-only list"
            )));
        }
        if bytes.len() > MAX_SINGLE_FRAME {
            if service != SERVICE_WITH_LONG_REQUESTS {
                return Err(Error::RequestRefused(format!(
                    "{} bytes; service 0x{service:02X} has no request longer than \
                     {MAX_SINGLE_FRAME} bytes",
                    bytes.len()
                )));
            }
            if bytes.len() % 2 == 0 {
                return Err(Error::RequestRefused(format!(
                    "{} bytes; a request for several data identifiers is the service and \
                     two bytes for each identifier",
                    bytes.len()
                )));
            }
            if bytes.len() > MAX_REQUEST {
                return Err(Error::RequestRefused(format!(
                    "{} bytes; at most {MAX_IDENTIFIERS} data identifiers ({MAX_REQUEST} \
                     bytes) are read in one request",
                    bytes.len()
                )));
            }
        }
        Ok(Self {
            bytes: bytes.to_vec(),
        })
    }

    /// The request bytes, service first.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The service, the first byte.
    pub fn service(&self) -> u8 {
        self.bytes[0]
    }

    /// The name of a read-only service, if `service` is one.
    pub fn service_name(service: u8) -> Option<&'static str> {
        READ_ONLY_SERVICES
            .iter()
            .find(|(id, _)| *id == service)
            .map(|(_, name)| *name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_read_services() {
        for bytes in [
            &[0x01, 0x00][..],
            &[0x22, 0xF1, 0x90],
            &[0x19, 0x02, 0xFF],
            &[0x3E, 0x00],
            &[0x03],
        ] {
            assert_eq!(ReadRequest::new(bytes).unwrap().bytes(), bytes);
        }
    }

    #[test]
    fn exactly_these_services_are_accepted() {
        // Written out here, not derived from the list, so a change to the list fails this test.
        let allowed = [
            0x01u8, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A,
            0x21, 0x22, 0x3E,
        ];
        for service in 0u8..=0xFF {
            let result = ReadRequest::new(&[service, 0x00]);
            assert_eq!(
                result.is_ok(),
                allowed.contains(&service),
                "service 0x{service:02X}"
            );
            assert_eq!(
                ReadRequest::service_name(service).is_some(),
                allowed.contains(&service),
                "name of 0x{service:02X}"
            );
        }
        assert_eq!(READ_ONLY_SERVICES.len(), allowed.len());
    }

    #[test]
    fn service_and_bytes_are_reported_back() {
        let request = ReadRequest::new(&[0x22, 0xF1, 0x90]).unwrap();
        assert_eq!(request.service(), 0x22);
        assert_eq!(request.bytes(), [0x22, 0xF1, 0x90]);
        assert_eq!(
            ReadRequest::service_name(0x22),
            Some("UDS read data by identifier")
        );
    }

    #[test]
    fn the_read_only_list_has_no_service_that_writes_or_changes_state() {
        // Clear codes, control, sessions, reset, security access, communication control,
        // writes, I/O control, routines, download/upload/transfer, DTC settings, link control.
        for service in [
            0x04u8, 0x08, 0x10, 0x11, 0x14, 0x23, 0x27, 0x28, 0x2C, 0x2E, 0x2F, 0x30, 0x31, 0x32,
            0x34, 0x35, 0x36, 0x37, 0x3B, 0x3D, 0x85, 0x87,
        ] {
            assert!(
                ReadRequest::new(&[service]).is_err(),
                "service 0x{service:02X} must be refused"
            );
        }
    }

    #[test]
    fn refuses_empty_requests_and_accepts_seven_bytes_of_any_listed_service() {
        assert!(ReadRequest::new(&[]).is_err());
        assert!(ReadRequest::new(&[0x22, 1, 2, 3, 4, 5, 6]).is_ok());
        assert!(ReadRequest::new(&[0x01, 1, 2, 3, 4, 5, 6]).is_ok());
    }

    /// `service` followed by `length - 1` bytes that count up.
    fn request_of(service: u8, length: usize) -> Vec<u8> {
        let mut bytes = vec![service];
        bytes.extend((1..length).map(|index| index as u8));
        bytes
    }

    fn refusal(bytes: &[u8]) -> String {
        match ReadRequest::new(bytes) {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{bytes:02X?}: {other:?}"),
        }
    }

    #[test]
    fn the_limits_are_seven_bytes_and_thirty_two_identifiers() {
        assert_eq!(MAX_SINGLE_FRAME, 7);
        assert_eq!(MAX_IDENTIFIERS, 32);
        assert_eq!(MAX_REQUEST, 65);
        assert_eq!(SERVICE_WITH_LONG_REQUESTS, 0x22);
    }

    #[test]
    fn a_long_request_is_service_22_with_four_to_thirty_two_whole_identifiers() {
        // Written out: 9, 11, 13, ... 65 bytes and nothing else above 7.
        for length in 8..=200usize {
            let bytes = request_of(0x22, length);
            let whole_identifiers = length % 2 == 1;
            let expected = whole_identifiers && length <= 65;
            assert_eq!(ReadRequest::new(&bytes).is_ok(), expected, "{length} bytes");
            if expected {
                assert_eq!(ReadRequest::new(&bytes).unwrap().bytes(), bytes);
            }
        }
        assert!(refusal(&request_of(0x22, 8)).contains("two bytes for each identifier"));
        assert!(refusal(&request_of(0x22, 64)).contains("two bytes for each identifier"));
        assert!(refusal(&request_of(0x22, 67)).contains("at most 32 data identifiers"));
        assert!(refusal(&request_of(0x22, 4095)).contains("at most 32 data identifiers"));
    }

    #[test]
    fn no_other_service_has_a_request_longer_than_one_frame() {
        for service in 0u8..=0xFF {
            if service == 0x22 {
                continue;
            }
            for length in 8..=70usize {
                assert!(
                    ReadRequest::new(&request_of(service, length)).is_err(),
                    "service 0x{service:02X} with {length} bytes"
                );
            }
        }
        // The services with a sub-function, with and without the bit that suppresses the
        // positive response, and the KWP2000 local identifier with a transmission mode.
        for bytes in [
            &[0x19, 0x02, 0xFF, 0, 0, 0, 0, 0, 0][..],
            &[0x19, 0x82, 0xFF, 0, 0, 0, 0, 0, 0],
            &[0x3E, 0x00, 0, 0, 0, 0, 0, 0, 0],
            &[0x3E, 0x80, 0, 0, 0, 0, 0, 0, 0],
            &[0x21, 0x01, 0x02, 0xFF, 0, 0, 0, 0, 0],
            &[0x01, 0x00, 0x04, 0x05, 0x0C, 0x0D, 0x11, 0x1F, 0x21],
        ] {
            assert!(
                refusal(bytes).contains("has no request longer than 7 bytes"),
                "{bytes:02X?}"
            );
        }
    }

    #[test]
    fn a_request_of_exactly_eight_bytes_cannot_be_built() {
        for service in 0u8..=0xFF {
            assert!(
                ReadRequest::new(&request_of(service, 8)).is_err(),
                "0x{service:02X}"
            );
        }
    }

    #[test]
    fn a_writing_service_stays_refused_at_every_length_and_wherever_22_appears_later() {
        for service in [0x2Eu8, 0x14, 0x10, 0x11, 0x27, 0x2F, 0x31, 0x34, 0x3D, 0x04] {
            for length in 1..=70usize {
                let mut bytes = request_of(service, length);
                for byte in bytes.iter_mut().skip(1) {
                    *byte = 0x22;
                }
                assert!(
                    refusal(&bytes).contains("not on the read-only list"),
                    "{bytes:02X?}"
                );
            }
        }
    }
}
