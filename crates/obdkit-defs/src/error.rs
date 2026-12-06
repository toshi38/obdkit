//! Errors.

use std::fmt;

/// Why a definitions file was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum DefinitionError {
    /// The text is not JSON, or not shaped like a definitions file.
    Json(String),
    /// The `format` field does not name this format.
    WrongFormat(String),
    /// The `version` field names a version this crate does not read.
    UnsupportedVersion(u64),
    /// An entry has no `provenance`.
    MissingProvenance { entry: String },
    /// An entry's provenance names a source that the file does not describe.
    UnknownSource { entry: String, source: String },
    /// A value names a service that is not on the read-only list.
    ServiceNotReadOnly { entry: String, service: u8 },
    /// A value names a read-only service that values cannot be read with.
    ServiceNotSupported { entry: String, service: u8 },
    /// A value would divide by zero.
    DivisionByZero { entry: String },
    /// Two entries of one kind share an identifier.
    Duplicate { entry: String },
    /// A string holds a character it may not: a control character, a line or paragraph
    /// separator or a character that changes the direction or the shaping of text, and in
    /// an identifier or a field name any format character or noncharacter. `field` is the
    /// path to the string inside the entry. A field name that itself holds the character
    /// is written `<key>`.
    UnsafeCharacter {
        entry: String,
        field: String,
        character: char,
    },
    /// Two control units answer from the same identifier, so an answer from it could be
    /// either unit's. `other` is the unit that comes first in the file.
    SharedResponseId {
        entry: String,
        other: String,
        response_id: u16,
    },
    /// Anything else that is wrong with one entry.
    Invalid { entry: String, problem: String },
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DefinitionError::Json(message) => write!(f, "not a definitions file: {message}"),
            DefinitionError::WrongFormat(found) => {
                write!(f, "format is `{found}`, expected `obdkit-definitions`")
            }
            DefinitionError::UnsupportedVersion(found) => {
                write!(f, "format version {found} is not supported")
            }
            DefinitionError::MissingProvenance { entry } => {
                write!(f, "{entry} has no provenance")
            }
            DefinitionError::UnknownSource { entry, source } => {
                write!(
                    f,
                    "{entry} names the source `{source}`, which is not described"
                )
            }
            DefinitionError::ServiceNotReadOnly { entry, service } => write!(
                f,
                "{entry} uses service 0x{service:02X}, which is not on the read-only list"
            ),
            DefinitionError::ServiceNotSupported { entry, service } => write!(
                f,
                "{entry} uses service 0x{service:02X}, which values cannot be read with"
            ),
            DefinitionError::DivisionByZero { entry } => write!(f, "{entry} divides by zero"),
            DefinitionError::Duplicate { entry } => write!(f, "{entry} is defined twice"),
            DefinitionError::UnsafeCharacter {
                entry,
                field,
                character,
            } => write!(
                f,
                "{entry}: `{field}` holds the character U+{:04X}, which is not allowed there",
                u32::from(*character)
            ),
            DefinitionError::SharedResponseId {
                entry,
                other,
                response_id,
            } => write!(
                f,
                "{entry} answers from {response_id:03X}, as {other} does, so an answer \
                 could be either unit's"
            ),
            DefinitionError::Invalid { entry, problem } => write!(f, "{entry}: {problem}"),
        }
    }
}

impl std::error::Error for DefinitionError {}

/// Why an answer could not be turned into a value.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodeError {
    /// The answer has no bytes.
    Empty,
    /// The control unit refused the request (`7F`, the service, a response code).
    NegativeResponse { code: u8 },
    /// The answer is to a different service than the one the definition asks for.
    WrongService { expected: u8, found: u8 },
    /// The answer repeats a different identifier than the one that was requested.
    WrongIdentifier { expected: Vec<u8>, found: Vec<u8> },
    /// The answer ends before the bits the definition asks for.
    TooShort {
        needed_bits: u64,
        available_bits: u64,
    },
    /// The definition's bit field cannot be read: no bits, more than 64 bits, or a
    /// little-endian field that is not made of whole bytes.
    InvalidBitField { offset: u32, length: u32 },
    /// The definition divides by zero.
    DivisionByZero,
    /// The scaled value is not a finite number.
    NotFinite,
    /// The scaled value is outside the range the definition states.
    OutOfRange {
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
    },
    /// The enumeration has no label for this number.
    NoLabel { raw: u64 },
    /// The definition gives an enumeration a sign.
    SignedEnumeration,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Empty => write!(f, "the answer is empty"),
            DecodeError::NegativeResponse { code } => {
                write!(
                    f,
                    "the control unit refused the request with code 0x{code:02X}"
                )
            }
            DecodeError::WrongService { expected, found } => write!(
                f,
                "the answer starts with 0x{found:02X}, expected 0x{expected:02X}"
            ),
            DecodeError::WrongIdentifier { expected, found } => write!(
                f,
                "the answer is for identifier {}, expected {}",
                crate::hex::format_bytes(found),
                crate::hex::format_bytes(expected)
            ),
            DecodeError::TooShort {
                needed_bits,
                available_bits,
            } => write!(
                f,
                "the value needs {needed_bits} bits of data and the answer has {available_bits}"
            ),
            DecodeError::InvalidBitField { offset, length } => write!(
                f,
                "a bit field of {length} bits at offset {offset} cannot be read"
            ),
            DecodeError::DivisionByZero => write!(f, "the definition divides by zero"),
            DecodeError::NotFinite => write!(f, "the scaled value is not a finite number"),
            DecodeError::OutOfRange { value, min, max } => {
                write!(f, "{value} is outside the stated range (")?;
                match min {
                    Some(min) => write!(f, "{min}")?,
                    None => write!(f, "no minimum")?,
                }
                write!(f, " to ")?;
                match max {
                    Some(max) => write!(f, "{max})"),
                    None => write!(f, "no maximum)"),
                }
            }
            DecodeError::NoLabel { raw } => write!(f, "the enumeration has no label for {raw}"),
            DecodeError::SignedEnumeration => write!(f, "an enumeration cannot be signed"),
        }
    }
}

impl std::error::Error for DecodeError {}
