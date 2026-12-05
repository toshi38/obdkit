//! Driver for OBDLink / STN OBD adapters (ELM327 AT commands plus the OBDLink ST set).
//!
//! [`Adapter`] is the whole public surface for talking to a vehicle: open a serial port,
//! initialise, identify, select a protocol, send a diagnostic request over CAN. The only
//! request it accepts is a [`ReadRequest`], which admits read-only diagnostic services and
//! nothing else, and the only targets it accepts are diagnostic identifiers: 11-bit ones
//! from 700 to 7FF, and 29-bit ones in ISO 15765-4 normal fixed addressing with the tester
//! at address F1 (`18DA tt F1` answered on `18DA F1 tt`, and the functional `18DB33F1`). A
//! target is only used on a protocol with identifiers of the same length. A request fits one
//! frame (up to 7 bytes), except UDS read data by identifier with 4 to 32 identifiers, which
//! the adapter segments and which goes to one control unit only.
//!
//! Inside:
//!
//! - `link`: a byte pipe to the adapter, a serial port in real use. Private.
//! - `channel`: one command in, one reply out, ending at the adapter's `>` prompt. Private.
//! - [`adapter`]: typed operations and per-target setup.
//! - [`isotp`]: reassembly of ISO 15765-2 frames into messages. The adapter sends the flow
//!   control frames and segments long requests; the host only puts the frames back
//!   together.
//! - [`request`]: the read-only request type.
//! - [`recording`]: recordings of the bytes exchanged with an adapter. Opening an adapter
//!   can make one, the scrubber makes it fit to publish, and tests in this crate replay it.
//!
//! The link and the channel are private so that code using this crate has no way to send
//! the adapter bytes or commands of its own.

pub mod adapter;
mod api_guarantees;
mod channel;
pub mod error;
pub mod isotp;
mod link;
pub mod recording;
pub mod request;

pub use adapter::{Adapter, CanId, CanTarget, Identity, Protocol, Responders};
pub use error::{Error, Fault};
pub use isotp::{CanFrame, IdBits, Message};
pub use request::ReadRequest;

#[cfg(test)]
mod driver_tests;
#[cfg(test)]
mod sim;
