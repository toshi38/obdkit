//! Driver for OBDLink / STN OBD adapters (ELM327 AT commands plus the OBDLink ST set).
//!
//! [`Adapter`] is the whole public surface for talking to a vehicle: open a serial port,
//! initialise, identify, select a protocol, send a diagnostic request over CAN. The only
//! request it accepts is a [`ReadRequest`], which admits read-only diagnostic services and
//! nothing else, and the only targets a request goes to are diagnostic identifiers: 11-bit
//! ones from 700 to 7FF, and 29-bit ones in ISO 15765-4 normal fixed addressing with the tester
//! at address F1 (`18DA tt F1` answered on `18DA F1 tt`, and the functional `18DB33F1`). A
//! target is only used on a protocol with identifiers of the same length. A request fits one
//! frame (up to 7 bytes), except UDS read data by identifier with 4 to 32 identifiers, which
//! the adapter segments and which goes to one control unit only.
//!
//! Nothing here has run on a vehicle. The first connection to one follows
//! `docs/first-vehicle.md` in order, and the driver enforces the first proof of that
//! procedure: until an answer has shown that the adapter puts the ISO 15765-2 protocol
//! control bytes in front of a request, [`Adapter::can_request`] sends only a request
//! that would do nothing without them ([`ReadRequest::inert_if_unframed`]) and refuses
//! every other with [`Error::FramingUnproven`]. `01 00` is the request that proves it.
//!
//! An [`Adapter`] can also listen: [`Adapter::listen`] puts the adapter in its
//! receive-only monitoring mode on a raw CAN preset and returns the frames whose
//! identifiers the caller asked for. [`Adapter::listen_with`] hands each frame over as it
//! arrives, lets the caller end the listen early, and says at the end whether the frames
//! handed over are confirmed as the whole capture. Neither sends anything on the bus or
//! takes anything that could be sent. A protocol has to be selected first: listening selects it again when
//! it is done, so the preset the adapter has stored is a raw one only while it listens.
//!
//! So the crate sends three things. A request can only be a read-only service. A raw
//! frame of a session can only be a read of a framing under a sanction. And a write
//! can only come out of a plan built from a listed operation and run-time reads: the
//! gate of the [`mod@write`] module, whose [`write::Connected::execute`] is the one
//! function that sends a request which changes a control unit, from a
//! [`write::ConfirmedPlan`] and nothing else. The list has one operation, a UDS clear
//! of the stored trouble codes of one control unit, and names no unit type, so the
//! crate as it is built writes to no control unit. Nothing of the gate has been sent
//! to a vehicle or to a real adapter: `docs/write-gate.md`.
//!
//! The one way to send a raw frame is a raw CAN session, for
//! control units that do not speak ISO 15765-2. [`Adapter::raw_session`] takes a
//! [`RawSanction`], in which the caller names, for that one session, the raw preset, the
//! identifiers that may be transmitted on, for each the [`Framing`] its frames belong to
//! and the units that may be addressed, for each unit what may be read from it
//! ([`UnitReads`]: nothing until it is named), and the identifiers answers come from.
//! The adapter first has to hear a frame on the bus at the preset's bit rate. Then
//! [`RawSession::exchange`] sends one frame at a time, and only a frame that the framing
//! admits as a read: a frame of the framing's length, with a length marker that fits,
//! with a service and an identifier or block on the framing's read list, to a unit the
//! sanction names, for an identifier, a block or the trouble codes the sanction
//! names for that unit. The frames it returns are put together into one message by
//! [`Framing::join_answer`], which refuses what the framing's rules do not make whole.
//! Whole-frame patterns for a bus with no framing, and starting on
//! a bus where nothing is heard, exist only with the cargo feature `bench`, which a
//! build that is used on a vehicle does not have. Nothing in the crate sends a raw
//! frame that writes to a control unit. On a vehicle a raw session is step 5 of
//! `docs/first-vehicle.md`, after an answered request has proven the bit rate of the
//! bus and a listen has run on it, and its first frame is one read of one unit
//! (#116, #119): `docs/raw-can.md`.
//!
//! Inside:
//!
//! - `link`: a byte pipe to the adapter, a serial port in real use. Private.
//! - `channel`: one command in, one reply out, ending at the adapter's `>` prompt. It
//!   writes every line, and gives each the ending described below. Private.
//! - [`adapter`]: typed operations and per-target setup.
//! - [`isotp`]: reassembly of ISO 15765-2 frames into messages. The adapter sends the flow
//!   control frames and segments long requests; the host only puts the frames back
//!   together.
//! - [`request`]: the read-only request type.
//! - [`raw`]: what to listen for on a raw CAN preset, for how long, and what was heard.
//! - [`transmit`]: the sanction for a raw CAN session, and the session.
//! - [`framing`]: what the driver knows of a manufacturer's protocol on raw CAN: which
//!   frames of it are reads.
//! - [`mod@write`]: the write gate: the listed operations, the plan and the executor.
//! - [`answer`]: the frames of an answer in a framing put together into one message, or
//!   refused. It reads frames that were received and sends nothing.
//! - [`recording`]: recordings of the bytes exchanged with an adapter. Opening an adapter
//!   can make one, the scrubber makes it fit to publish, and tests in this crate replay it.
//!
//! The link and the channel are private so that code using this crate has no way to send
//! the adapter bytes or commands of its own.
//!
//! # What an error prints
//!
//! An [`Error`] that quotes what the adapter printed (a reply it did not understand, a
//! line that is not a frame, a flow control frame) holds the quote in a [`Detail`]. A
//! frame can carry a vehicle identification number or a serial number, so `{}` and `{:?}`
//! print the command the driver wrote and the driver's own words, and in place of each
//! run of quoted lines how many lines and characters were withheld. A line that is only
//! one of the adapter's own messages (`NO DATA`, `OK`, `?`) is printed. [`Error::reveal`] prints the whole
//! text, for a person who asked to see identifiers or for a record under the git-ignored
//! `local/`. A logger, a panic message or an error reporter that prints an error gets the
//! withheld form.
//!
//! # What a restarted adapter can transmit
//!
//! An adapter that restarts on its own is back on its defaults, where it sends any line of
//! hex digits as a request on the functional address, and it can start reading in the
//! middle of a line. Initialisation therefore turns the adapter's batched commands on, and
//! from then on every line written ends with `|ATSS`: a separator that a restarted adapter
//! refuses, and a command that does nothing. A request is never a line of hex digits: it
//! is `STPX` with the identifier it goes to, and so is a raw frame. So a restarted adapter
//! that receives a line the driver wrote, whole or from any character on, transmits nothing, and the reply to
//! every line has to end with the `OK` of `ATSS`, which only an adapter that has not
//! restarted prints.
//!
//! Two things are outside this. Three lines are written without the ending in every
//! initialisation, before batched commands are on: `ATI` (several times, if the adapter
//! is slow to identify itself or the channel resynchronises), `ATWS` and `STBC 1` (once
//! each). Two ends of `STBC 1` (`BC 1`, `C 1`) are hex digits: a restart at exactly that
//! point sends one frame of one byte, or starts a protocol search if the adapter has no
//! protocol stored. And nothing covers characters lost from the middle of a line. `docs/driver.md` ("What it
//! will and will not send", "Line tails and the terminator") has the details and says
//! what has run on a real adapter.

pub mod adapter;
pub mod answer;
mod api_guarantees;
mod channel;
pub mod error;
pub mod framing;
pub mod isotp;
mod link;
mod powersave;
pub mod raw;
pub mod recording;
pub mod request;
pub mod transmit;
pub mod write;

pub use adapter::{Adapter, CanId, CanTarget, Identity, Protocol, Responders};
pub use answer::{AnswerStart, FramingMessage, JoinError};
pub use error::{Detail, Error, Fault};
pub use framing::{Framing, FramingRead, UnitReads};
pub use isotp::{CanFrame, IdBits, Message};
pub use raw::{
    Capture, Ended, Flow, IdFilter, Listen, ListenLimits, RawFrame, RawProtocol, Receiver,
    Unconfirmed, WhyUnconfirmed,
};
pub use request::ReadRequest;
pub use transmit::{RawSanction, RawSession};

/// Whether this driver was built with the cargo feature `bench`: a raw session can then
/// be given whole frames that belong to no framing and can start on a bus on which
/// nothing is heard. A tool built on the driver says so on every run. No build that is
/// used on a vehicle has it.
pub const BENCH: bool = cfg!(feature = "bench");

#[cfg(test)]
mod driver_tests;
#[cfg(test)]
mod framing_proof_tests;
#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod transmit_tests;
