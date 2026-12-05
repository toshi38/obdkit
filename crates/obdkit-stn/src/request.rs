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
const MAX_SINGLE_FRAME: usize = 7;

/// A diagnostic request that only reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    bytes: Vec<u8>,
}

impl ReadRequest {
    /// Accepts `bytes` if the first byte is a read-only service and the request fits an
    /// ISO 15765-2 single frame.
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
            return Err(Error::RequestRefused(format!(
                "{} bytes; requests longer than {MAX_SINGLE_FRAME} bytes are not supported",
                bytes.len()
            )));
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
    fn refuses_empty_and_oversized_requests() {
        assert!(ReadRequest::new(&[]).is_err());
        assert!(ReadRequest::new(&[0x22, 1, 2, 3, 4, 5, 6]).is_ok());
        assert!(ReadRequest::new(&[0x22, 1, 2, 3, 4, 5, 6, 7]).is_err());
    }
}
