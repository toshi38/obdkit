//! The identifiers a control unit may be addressed on.
//!
//! The rule is the one the adapter driver applies to a single control unit with 11-bit
//! identifiers (`obdkit_stn::CanTarget::physical`). A test compares the two over every
//! pair of 11-bit identifiers.

use std::fmt;
use std::ops::RangeInclusive;

/// The 11-bit identifiers used for diagnostics.
pub const DIAGNOSTIC_IDS: RangeInclusive<u16> = 0x700..=0x7FF;
/// The OBD functional address. It reaches every control unit, so it is not one of them.
pub const OBD_FUNCTIONAL_REQUEST: u16 = 0x7DF;
/// The identifiers ISO 15765-4 gives to physical requests to the eight legislated OBD
/// control units. Each is answered on the identifier `OBD_PAIR_OFFSET` above it.
pub const OBD_REQUESTS: RangeInclusive<u16> = 0x7E0..=0x7E7;
/// The identifiers the legislated OBD control units answer on.
pub const OBD_RESPONSES: RangeInclusive<u16> = 0x7E8..=0x7EF;
/// How far an OBD response identifier lies above its request identifier.
pub const OBD_PAIR_OFFSET: u16 = 8;

/// Why a pair of identifiers cannot address one control unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    /// The identifier is outside 700 to 7FF.
    NotDiagnostic(u16),
    /// The identifier is the functional address 7DF.
    Functional,
    /// The request and response identifiers are the same.
    Same,
    /// The request identifier is one of 7E8 to 7EF, which control units transmit on.
    ObdResponseAsRequest(u16),
    /// The response identifier is one of 7E0 to 7E7, which no control unit answers on.
    ObdRequestAsResponse(u16),
    /// One of the identifiers is an OBD one (7E0 to 7EF) and the other is not its partner:
    /// 7E0 to 7E7 are each answered on the identifier 8 above, and on no other.
    ObdPairMismatch { request: u16, response: u16 },
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AddressError::NotDiagnostic(id) => write!(
                f,
                "{id:03X} is outside the diagnostic identifier range 700 to 7FF"
            ),
            AddressError::Functional => {
                write!(f, "7DF is the functional address, not one control unit")
            }
            AddressError::Same => write!(f, "the request and response identifiers are the same"),
            AddressError::ObdResponseAsRequest(id) => write!(
                f,
                "{id:03X} is an OBD response identifier (7E8 to 7EF): control units transmit \
                 on it, a tester does not"
            ),
            AddressError::ObdRequestAsResponse(id) => write!(
                f,
                "{id:03X} is an OBD request identifier (7E0 to 7E7), which no control unit \
                 answers on"
            ),
            AddressError::ObdPairMismatch { request, response } => {
                if OBD_REQUESTS.contains(request) {
                    write!(
                        f,
                        "answers to {request:03X} come from {:03X}, not {response:03X}",
                        request + OBD_PAIR_OFFSET
                    )
                } else {
                    write!(
                        f,
                        "{response:03X} answers requests on {:03X}, not {request:03X}",
                        response - OBD_PAIR_OFFSET
                    )
                }
            }
        }
    }
}

/// Checks the identifiers of one control unit. `response` is `None` when it is not known.
pub fn check(request: u16, response: Option<u16>) -> Result<(), AddressError> {
    for id in [Some(request), response].into_iter().flatten() {
        if !DIAGNOSTIC_IDS.contains(&id) {
            return Err(AddressError::NotDiagnostic(id));
        }
    }
    if request == OBD_FUNCTIONAL_REQUEST || response == Some(OBD_FUNCTIONAL_REQUEST) {
        return Err(AddressError::Functional);
    }
    if response == Some(request) {
        return Err(AddressError::Same);
    }
    if OBD_RESPONSES.contains(&request) {
        return Err(AddressError::ObdResponseAsRequest(request));
    }
    let Some(response) = response else {
        return Ok(());
    };
    if OBD_REQUESTS.contains(&response) {
        return Err(AddressError::ObdRequestAsResponse(response));
    }
    let paired = OBD_REQUESTS.contains(&request) && response == request + OBD_PAIR_OFFSET;
    if (OBD_REQUESTS.contains(&request) || OBD_RESPONSES.contains(&response)) && !paired {
        return Err(AddressError::ObdPairMismatch { request, response });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use obdkit_stn::{CanId, CanTarget};

    #[test]
    fn the_rule_matches_the_adapter_driver_for_every_pair_of_identifiers() {
        for request in 0u16..=0x7FF {
            let mut answerable = false;
            for response in 0u16..=0x7FF {
                let driver = CanTarget::physical(
                    CanId::new(u32::from(request)).unwrap(),
                    CanId::new(u32::from(response)).unwrap(),
                )
                .is_ok();
                assert_eq!(
                    check(request, Some(response)).is_ok(),
                    driver,
                    "{request:03X} and {response:03X}"
                );
                answerable |= driver;
            }
            // Without a response identifier, a request identifier is acceptable exactly
            // when the driver would take it with some response identifier.
            assert_eq!(check(request, None).is_ok(), answerable, "{request:03X}");
        }
    }

    #[test]
    fn the_accepted_addresses_are_the_eight_obd_pairs_and_the_manufacturer_range() {
        // Written out here, not taken from the constants.
        let obd_pairs = [
            (0x7E0u16, 0x7E8u16),
            (0x7E1, 0x7E9),
            (0x7E2, 0x7EA),
            (0x7E3, 0x7EB),
            (0x7E4, 0x7EC),
            (0x7E5, 0x7ED),
            (0x7E6, 0x7EE),
            (0x7E7, 0x7EF),
        ];
        // 700 to 7FF without the functional address 7DF and the OBD block 7E0 to 7EF.
        let manufacturer = |id: u16| (0x700..=0x7DE).contains(&id) || (0x7F0..=0x7FF).contains(&id);
        let mut accepted = 0u32;
        for request in 0u16..=0x7FF {
            for response in 0u16..=0x7FF {
                let expected = obd_pairs.contains(&(request, response))
                    || (manufacturer(request) && manufacturer(response) && request != response);
                assert_eq!(
                    check(request, Some(response)).is_ok(),
                    expected,
                    "{request:03X} and {response:03X}"
                );
                accepted += u32::from(expected);
            }
            assert_eq!(
                check(request, None).is_ok(),
                manufacturer(request) || (0x7E0..=0x7E7).contains(&request),
                "{request:03X}"
            );
        }
        assert_eq!(accepted, 239 * 238 + 8);
    }

    #[test]
    fn the_refusals_say_why() {
        assert_eq!(
            check(0x123, Some(0x7E8)),
            Err(AddressError::NotDiagnostic(0x123))
        );
        assert_eq!(
            check(0x7E0, Some(0x456)),
            Err(AddressError::NotDiagnostic(0x456))
        );
        assert_eq!(check(0x000, None), Err(AddressError::NotDiagnostic(0)));
        assert_eq!(check(0x7DF, Some(0x7E8)), Err(AddressError::Functional));
        assert_eq!(check(0x7DF, None), Err(AddressError::Functional));
        assert_eq!(check(0x7E0, Some(0x7DF)), Err(AddressError::Functional));
        assert_eq!(check(0x7E0, Some(0x7E0)), Err(AddressError::Same));
        assert_eq!(check(0x7E0, Some(0x7E8)), Ok(()));
        assert_eq!(check(0x700, None), Ok(()));
        assert_eq!(check(0x744, Some(0x7AE)), Ok(()));
        assert_eq!(check(0x7E7, None), Ok(()));
        // The OBD identifiers, 7E0 to 7EF, only in their own role and pair.
        assert_eq!(
            check(0x7E8, Some(0x7E0)),
            Err(AddressError::ObdResponseAsRequest(0x7E8))
        );
        assert_eq!(
            check(0x7EF, None),
            Err(AddressError::ObdResponseAsRequest(0x7EF))
        );
        assert_eq!(
            check(0x744, Some(0x7E3)),
            Err(AddressError::ObdRequestAsResponse(0x7E3))
        );
        assert_eq!(
            check(0x7E1, Some(0x7E0)),
            Err(AddressError::ObdRequestAsResponse(0x7E0))
        );
        for (request, response) in [
            (0x7E0, 0x7E9),
            (0x7E1, 0x7EA),
            (0x7E0, 0x7AE),
            (0x744, 0x7E8),
        ] {
            assert_eq!(
                check(request, Some(response)),
                Err(AddressError::ObdPairMismatch { request, response })
            );
        }
        assert_eq!(
            AddressError::ObdPairMismatch {
                request: 0x7E0,
                response: 0x7E9
            }
            .to_string(),
            "answers to 7E0 come from 7E8, not 7E9"
        );
        assert_eq!(
            AddressError::ObdPairMismatch {
                request: 0x744,
                response: 0x7E9
            }
            .to_string(),
            "7E9 answers requests on 7E1, not 744"
        );
        assert!(AddressError::ObdResponseAsRequest(0x7E8)
            .to_string()
            .starts_with("7E8 is an OBD response identifier"));
        assert!(AddressError::ObdRequestAsResponse(0x7E3)
            .to_string()
            .starts_with("7E3 is an OBD request identifier"));
        assert_eq!(
            AddressError::NotDiagnostic(0x123).to_string(),
            "123 is outside the diagnostic identifier range 700 to 7FF"
        );
    }
}
