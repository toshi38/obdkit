//! Errors.

use crate::nrc::NegativeResponseCode;
use std::fmt;

/// Anything that can go wrong in this crate.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The driver failed, or refused the request.
    Driver(obdkit_stn::Error),
    /// This crate will not make the request as asked.
    Refused(String),
    /// No control unit answered.
    NoAnswer { service: u8 },
    /// The control unit answered with a negative response.
    Negative {
        service: u8,
        code: NegativeResponseCode,
    },
    /// The control unit said the answer was pending and no answer followed.
    PendingWithoutAnswer { service: u8 },
    /// What the control unit sent cannot be taken as the answer to the request.
    BadAnswer {
        service: u8,
        /// What is wrong with it.
        fault: AnswerFault,
        /// The message as received, service byte first. Nothing is cut from it, so a
        /// caller that knows better can still read it.
        response: Vec<u8>,
    },
}

/// Why a message was not taken as the answer to a request.
///
/// [`AnswerFault::is_mismatch`] separates the two families: the message provably answers
/// something else, or it may well be the answer to the request and is not what the
/// standard describes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerFault {
    /// It is a response, positive or negative, to another service.
    OtherService,
    /// It answers the same service for another identifier than the one asked for (PID,
    /// frame number, information type, data identifier, sub-function or trouble code).
    OtherIdentifier,
    /// It carries another record number than the one asked for.
    OtherRecord,
    /// It lists supported identifiers for `range`, which the control unit had not said it
    /// has, or the control unit never answered for range 00.
    UnannouncedRange { range: u8 },
    /// It came from an identifier that is not part of the target.
    OutsideTarget,

    /// It reports a trouble code status, or a count of codes, that the status mask of the
    /// request cannot have selected. Either it answers a request with another mask, or the
    /// control unit does not apply the mask as the standard says: the message alone does
    /// not tell which, so this is not counted as a mismatch.
    StatusOutsideMask,
    /// The message has no bytes.
    Empty,
    /// It is a negative response that is not three bytes long.
    NegativeResponseLength,
    /// It ends before the fields every answer of its kind has.
    TooShort,
    /// The data has `actual` bytes where `expected` are required, exactly or at least.
    DataLength {
        expected: usize,
        exactly: bool,
        actual: usize,
    },
    /// It announces `announced` items and the `carried` bytes that follow cannot be that
    /// many.
    CountMismatch { announced: usize, carried: usize },
    /// It carries `actual` data items where there must be exactly one.
    ItemCount { actual: usize },
    /// A list ends inside an entry, `extra` bytes into it, and those bytes are not fill.
    PartialEntry { extra: usize },
    /// Text with characters it cannot have.
    Characters,
    /// The control unit gave more than one answer. `first` is the first message and the
    /// error's `response` is the second. Any further ones are listed as strays.
    SecondAnswer { first: Vec<u8> },
}

impl AnswerFault {
    /// Whether the message provably answers something other than the request, as opposed
    /// to being, or possibly being, a bad answer to it.
    pub fn is_mismatch(&self) -> bool {
        matches!(
            self,
            AnswerFault::OtherService
                | AnswerFault::OtherIdentifier
                | AnswerFault::OtherRecord
                | AnswerFault::UnannouncedRange { .. }
                | AnswerFault::OutsideTarget
        )
    }
}

impl fmt::Display for AnswerFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnswerFault::OtherService => f.write_str("a response to another service"),
            AnswerFault::OtherIdentifier => {
                f.write_str("an answer for another identifier than the one asked for")
            }
            AnswerFault::OtherRecord => f.write_str("another record number than the one asked for"),
            AnswerFault::StatusOutsideMask => {
                f.write_str("a status the requested status mask does not select")
            }
            AnswerFault::UnannouncedRange { range } => write!(
                f,
                "supported identifiers for range {range:02X}, which was not announced"
            ),
            AnswerFault::OutsideTarget => {
                f.write_str("a message from an identifier that is not part of the target")
            }
            AnswerFault::Empty => f.write_str("an empty message"),
            AnswerFault::NegativeResponseLength => {
                f.write_str("a negative response that is not 3 bytes long")
            }
            AnswerFault::TooShort => f.write_str("too short"),
            AnswerFault::DataLength {
                expected,
                exactly,
                actual,
            } => write!(
                f,
                "{actual} data bytes where {} {expected} are required",
                if *exactly { "exactly" } else { "at least" }
            ),
            AnswerFault::CountMismatch { announced, carried } => write!(
                f,
                "{announced} items announced, which the {carried} bytes that follow cannot be"
            ),
            AnswerFault::ItemCount { actual } => {
                write!(f, "{actual} data items where there must be 1")
            }
            AnswerFault::PartialEntry { extra } => {
                write!(f, "a list that ends {extra} bytes into an entry")
            }
            AnswerFault::Characters => f.write_str("characters the text cannot have"),
            AnswerFault::SecondAnswer { first } => {
                write!(f, "a second answer, after {}", hex(first))
            }
        }
    }
}

/// Bytes as hex digits separated by spaces.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Driver(error) => write!(f, "{error}"),
            Error::Refused(why) => write!(f, "request refused: {why}"),
            Error::NoAnswer { service } => write!(f, "service {service:02X}: no answer"),
            Error::Negative { service, code } => {
                write!(f, "service {service:02X}: negative response, {code}")
            }
            Error::PendingWithoutAnswer { service } => write!(
                f,
                "service {service:02X}: the answer was announced as pending and did not arrive"
            ),
            Error::BadAnswer {
                service,
                fault,
                response,
            } => write!(
                f,
                "service {service:02X}: {fault} (received: {})",
                hex(response)
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Driver(error) => Some(error),
            _ => None,
        }
    }
}

impl From<obdkit_stn::Error> for Error {
    fn from(error: obdkit_stn::Error) -> Self {
        Error::Driver(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    fn bad(fault: AnswerFault) -> Error {
        Error::BadAnswer {
            service: 0x19,
            fault,
            response: vec![0x59, 0x02, 0xFF],
        }
    }

    #[test]
    fn every_error_describes_itself() {
        let cases: Vec<(Error, &[&str])> = vec![
            (
                Error::Driver(obdkit_stn::Error::AdapterReset),
                &["restarted"],
            ),
            (
                Error::Refused("functional".into()),
                &["refused", "functional"],
            ),
            (Error::NoAnswer { service: 0x22 }, &["22", "no answer"]),
            (
                Error::Negative {
                    service: 0x22,
                    code: NegativeResponseCode::RequestOutOfRange,
                },
                &["22", "request out of range", "0x31"],
            ),
            (
                Error::PendingWithoutAnswer { service: 0x19 },
                &["19", "pending"],
            ),
            (
                bad(AnswerFault::OtherService),
                &["service 19", "another service", "59 02 FF"],
            ),
            (bad(AnswerFault::OtherIdentifier), &["another identifier"]),
            (bad(AnswerFault::OtherRecord), &["another record number"]),
            (bad(AnswerFault::StatusOutsideMask), &["status mask"]),
            (
                bad(AnswerFault::UnannouncedRange { range: 0x40 }),
                &["range 40", "not announced"],
            ),
            (bad(AnswerFault::OutsideTarget), &["not part of the target"]),
            (bad(AnswerFault::Empty), &["empty message"]),
            (bad(AnswerFault::NegativeResponseLength), &["not 3 bytes"]),
            (bad(AnswerFault::TooShort), &["too short"]),
            (
                bad(AnswerFault::DataLength {
                    expected: 2,
                    exactly: true,
                    actual: 1,
                }),
                &["1 data bytes where exactly 2"],
            ),
            (
                bad(AnswerFault::DataLength {
                    expected: 1,
                    exactly: false,
                    actual: 0,
                }),
                &["0 data bytes where at least 1"],
            ),
            (
                bad(AnswerFault::CountMismatch {
                    announced: 2,
                    carried: 3,
                }),
                &["2 items announced", "3 bytes"],
            ),
            (bad(AnswerFault::ItemCount { actual: 2 }), &["2 data items"]),
            (
                bad(AnswerFault::PartialEntry { extra: 3 }),
                &["3 bytes into an entry"],
            ),
            (bad(AnswerFault::Characters), &["characters"]),
            (
                bad(AnswerFault::SecondAnswer {
                    first: vec![0x59, 0x02, 0x00],
                }),
                &["second answer", "59 02 00", "59 02 FF"],
            ),
        ];
        for (error, expected) in cases {
            let text = error.to_string();
            for part in expected {
                assert!(text.contains(part), "`{text}` should contain `{part}`");
            }
        }
    }

    #[test]
    fn faults_are_either_a_mismatch_or_a_malformed_answer() {
        let mismatches = [
            AnswerFault::OtherService,
            AnswerFault::OtherIdentifier,
            AnswerFault::OtherRecord,
            AnswerFault::UnannouncedRange { range: 0x20 },
            AnswerFault::OutsideTarget,
        ];
        let malformed = [
            AnswerFault::StatusOutsideMask,
            AnswerFault::Empty,
            AnswerFault::NegativeResponseLength,
            AnswerFault::TooShort,
            AnswerFault::DataLength {
                expected: 1,
                exactly: true,
                actual: 0,
            },
            AnswerFault::CountMismatch {
                announced: 1,
                carried: 0,
            },
            AnswerFault::ItemCount { actual: 0 },
            AnswerFault::PartialEntry { extra: 1 },
            AnswerFault::Characters,
            AnswerFault::SecondAnswer { first: Vec::new() },
        ];
        assert!(mismatches.iter().all(AnswerFault::is_mismatch));
        assert!(!malformed.iter().any(AnswerFault::is_mismatch));
    }

    #[test]
    fn a_driver_error_is_kept_as_the_cause() {
        let error = Error::from(obdkit_stn::Error::AdapterReset);
        assert!(matches!(
            error,
            Error::Driver(obdkit_stn::Error::AdapterReset)
        ));
        assert!(error.source().is_some());
        assert!(Error::NoAnswer { service: 1 }.source().is_none());
    }
}
