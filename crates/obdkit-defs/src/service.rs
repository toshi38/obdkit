//! The diagnostic services a definition may name.
//!
//! The list is the same as the one the adapter driver accepts
//! (`crates/obdkit-stn/src/request.rs`). A test compares the two.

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

/// Whether `service` only reads from a control unit.
pub fn is_read_only(service: u8) -> bool {
    name(service).is_some()
}

/// The name of a read-only service, if `service` is one.
pub fn name(service: u8) -> Option<&'static str> {
    READ_ONLY_SERVICES
        .iter()
        .find(|(id, _)| *id == service)
        .map(|(_, name)| *name)
}

/// For the services a value can be read with: the number of identifier bytes that follow
/// the service in the request and are repeated at the start of the positive answer.
///
/// The other read-only services answer in a different shape (lists of trouble codes, for
/// example), so a value definition cannot use them.
pub fn identifier_length(service: u8) -> Option<usize> {
    match service {
        0x01 | 0x09 | 0x1A | 0x21 => Some(1),
        0x22 => Some(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_these_services_are_read_only() {
        // Written out here, not derived from the list, so a change to the list fails this test.
        let allowed = [
            0x01u8, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A,
            0x21, 0x22, 0x3E,
        ];
        for service in 0u8..=0xFF {
            assert_eq!(
                is_read_only(service),
                allowed.contains(&service),
                "service 0x{service:02X}"
            );
        }
        assert_eq!(READ_ONLY_SERVICES.len(), allowed.len());
    }

    #[test]
    fn the_list_matches_the_adapter_driver() {
        for service in 0u8..=0xFF {
            assert_eq!(
                name(service),
                obdkit_stn::ReadRequest::service_name(service),
                "service 0x{service:02X}"
            );
        }
    }

    #[test]
    fn services_that_write_or_change_state_are_not_read_only() {
        // Clear codes, control, sessions, reset, security access, communication control,
        // writes, I/O control, routines, download/upload/transfer, DTC settings, link control.
        for service in [
            0x04u8, 0x08, 0x10, 0x11, 0x14, 0x23, 0x27, 0x28, 0x2C, 0x2E, 0x2F, 0x30, 0x31, 0x32,
            0x34, 0x35, 0x36, 0x37, 0x3B, 0x3D, 0x85, 0x87,
        ] {
            assert!(!is_read_only(service), "service 0x{service:02X}");
        }
    }

    #[test]
    fn only_read_only_services_have_an_identifier_length() {
        for service in 0u8..=0xFF {
            if identifier_length(service).is_some() {
                assert!(is_read_only(service), "service 0x{service:02X}");
            }
        }
        assert_eq!(identifier_length(0x22), Some(2));
        assert_eq!(identifier_length(0x21), Some(1));
        assert_eq!(identifier_length(0x19), None);
    }
}
