//! Recordings of the bytes exchanged with an adapter, for use as test fixtures.
//!
//! A recording is made by opening the adapter with [`Adapter::open_recording`]. It holds
//! every byte the driver wrote and every byte it read, in the order the driver wrote and
//! read them. Tests inside this crate play a recording back to the driver in place of an
//! adapter. Nothing here lets code outside the crate write to an adapter.
//!
//! A recording made from real hardware is raw: it contains the adapter's serial number
//! and, with a vehicle attached, whatever the vehicle sent, which includes vehicle
//! identification numbers and control unit serial numbers. A raw recording belongs under
//! the git-ignored `local/` directory and nowhere else. [`scrub`] turns it into a fixture
//! that can be published, or refuses.
//!
//! # File format
//!
//! Text, one entry per line:
//!
//! ```text
//! obdkit-stn recording 1 raw
//! # A comment.
//! 0.000000 tx " "
//! 0.200000 tx "ATI\r"
//! 0.203518 rx "ELM327 v1.4b\r\r>"
//! ```
//!
//! - The first line names the format, its version, and `raw` or `scrubbed`.
//! - Blank lines and lines starting with `#` are ignored.
//! - Every other line is a time, a direction and the bytes. `tx` is one write by the
//!   driver. `rx` is what one read by the driver returned, so the way a reply was split
//!   across reads is kept. Reads that returned nothing are not written down.
//! - The bytes are in double quotes. Printable ASCII stands for itself. `\r`, `\n`, `\\`
//!   and `\"` are a carriage return, a line feed, a backslash and a double quote. Any
//!   other byte is `\x` and two upper case hex digits. There is one way to write each
//!   byte, so two recordings of the same bytes are the same text.
//! - The time is in seconds, with six decimals, since the link was opened, by the clock
//!   of the link, and never goes backwards. For `tx` it is when the driver wrote, taken
//!   just before the bytes go to the adapter. For `rx`
//!   it is when the read returned, moved if need be into the span of that read's timeout
//!   counted from the entry before it and the empty reads since. That is the time at
//!   which a replay hands the bytes over, so a replay of the same reads returns the same
//!   bytes to each of them.
//!
//! [`Adapter::open_recording`]: crate::Adapter::open_recording

mod format;
#[cfg(any(test, feature = "serial"))]
mod record;
#[cfg(test)]
pub(crate) mod replay;
#[cfg(test)]
mod replay_tests;
mod scrub;
#[cfg(test)]
mod scrub_tests;

#[cfg(any(test, feature = "serial"))]
pub(crate) use record::RecordingLink;
pub use scrub::{scrub, Refused, Scrubbed};
