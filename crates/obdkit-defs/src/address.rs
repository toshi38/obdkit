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

/// Why a pair of identifiers cannot address one control unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    /// The identifier is outside 700 to 7FF.
    NotDiagnostic(u16),
    /// The identifier is the functional address 7DF.
    Functional,
    /// The request and response identifiers are the same.
    Same,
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
        assert_eq!(
            AddressError::NotDiagnostic(0x123).to_string(),
            "123 is outside the diagnostic identifier range 700 to 7FF"
        );
    }
}
