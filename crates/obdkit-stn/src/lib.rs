//! Driver for OBDLink / STN OBD adapters (ELM327 AT commands plus the OBDLink ST set).
//!
//! [`Adapter`] is the whole public surface for talking to a vehicle: open a serial port,
//! initialise, identify, select a protocol, send a diagnostic request over CAN. The only
//! request it accepts is a [`ReadRequest`], which admits read-only diagnostic services and
//! nothing else, and the only targets it accepts are 11-bit diagnostic identifiers.
//!
//! Inside:
//!
//! - `link`: a byte pipe to the adapter, a serial port in real use. Private.
//! - `channel`: one command in, one reply out, ending at the adapter's `>` prompt. Private.
//! - [`adapter`]: typed operations and per-target setup.
//! - [`isotp`]: reassembly of ISO 15765-2 frames into messages. The adapter sends the flow
//!   control frames; the host only puts the frames back together.
//! - [`request`]: the read-only request type.
//!
//! The link and the channel are private so that code using this crate has no way to send
//! the adapter bytes or commands of its own.

pub mod adapter;
mod channel;
pub mod error;
pub mod isotp;
mod link;
pub mod request;

pub use adapter::{Adapter, CanId, CanTarget, Identity, Protocol, Responders};
pub use error::{Error, Fault};
pub use isotp::{CanFrame, Message};
pub use request::ReadRequest;

#[cfg(test)]
mod driver_tests;
#[cfg(test)]
mod sim;
