//! Read-only diagnostic services on top of `obdkit-stn`: typed requests and decoded answers.
//!
//! - [`obd`]: OBD-II (SAE J1979 / ISO 15031-5) over CAN. Supported PIDs, current and freeze
//!   frame data, trouble codes, vehicle information. Requests usually go to the functional
//!   address, so every result is per control unit.
//! - [`uds`]: UDS (ISO 14229-1). Read data by identifier and read DTC information, from one
//!   control unit.
//! - [`kwp`]: KWP2000 (ISO 14230-3) on CAN. Read ECU identification and read data by local
//!   identifier, from one control unit.
//! - [`discover`]: which control units answer on the selected protocol and what identifies
//!   them, from a plan that can be read before anything is sent.
//!
//! Everything is sent through a [`Transport`], which takes a [`obdkit_stn::ReadRequest`] and
//! nothing else, so this crate cannot send a service the driver refuses. [`Transport`] is
//! implemented for [`obdkit_stn::Adapter`].
//!
//! An answer that is malformed, truncated or does not match its request is an [`Error`],
//! never a value. The error carries the message as received.

pub mod discover;
mod dtc;
mod error;
pub mod kwp;
mod nrc;
pub mod obd;
mod pid;
mod transport;
pub mod uds;

pub use dtc::{Dtc, DtcStatus, UdsDtc};
pub use error::{AnswerFault, Error, Result};
pub use kwp::Kwp;
pub use nrc::NegativeResponseCode;
pub use obd::Obd;
pub use transport::{Stray, Transport, UnitResult};
pub use uds::Uds;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod robustness_tests;
