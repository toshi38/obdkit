//! Vehicle definitions as data: control units, readable values and trouble code text.
//!
//! A [`Definitions`] file says which control units a vehicle has, which values can be read
//! from them and how to turn the answer bytes into a number or a label, and what its
//! trouble codes mean. Every entry names where it came from and whether it has been seen
//! to work on a vehicle. The format is described in `docs/definitions.md`.
//!
//! This crate only handles data. It sends nothing, and it has no dependency on the adapter
//! driver. Four rules hold throughout:
//!
//! - A definition can only name a read-only diagnostic service ([`service`]). Anything else
//!   is refused when the file is loaded.
//! - An entry without provenance is refused when the file is loaded.
//! - A control unit can only have the 11-bit identifiers the adapter driver accepts for a
//!   single control unit ([`address`]).
//! - Decoding ([`ValueDefinition::decode`]) never guesses: an answer that is too short, a
//!   bit range that does not fit, a zero divisor, a value outside its stated range and a
//!   number with no label are all errors.
//!
//! Two more checks are made when a file is loaded or written: no string holds a control
//! character or a character that changes the direction of text, and no two control units
//! answer from the same identifier.
//!
//! [`obdb`] converts an OBDb signalset into this format.

pub mod address;
mod decode;
pub mod error;
mod hex;
pub mod model;
pub mod obdb;
pub mod service;
mod strict_json;
pub mod text;

pub use decode::Decoded;
pub use error::{DecodeError, DefinitionError};
pub use model::{
    BitField, BusProtocol, ByteOrder, ControlUnit, Definitions, Interpretation, Label, ModelYears,
    Provenance, Request, Source, TroubleCode, ValueDefinition, Verification,
};
