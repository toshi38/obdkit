//! A link that writes down everything that passes through it.

use super::format::{entry_line, header, Direction, Kind};
use crate::link::Link;
use std::io::{self, Write};
use std::time::{Duration, Instant};

/// Wraps a link and writes every write and every read that returned bytes to `out`, one
/// line each, as they happen. The bytes and results of the link pass through unchanged.
/// If the recording cannot be written, the write or read fails: an incomplete recording
/// is not made silently.
pub(crate) struct RecordingLink {
    inner: Box<dyn Link>,
    out: Box<dyn Write>,
    opened: Instant,
    /// The time of the last entry, plus the timeouts of the empty reads since: where the
    /// clock of a replay stands when it has been given the same writes and reads.
    clock: Duration,
}

impl RecordingLink {
    /// Starts a raw recording of `inner` on `out`.
    pub(crate) fn new(inner: Box<dyn Link>, mut out: Box<dyn Write>) -> io::Result<Self> {
        writeln!(out, "{}", header(Kind::Raw))?;
        writeln!(
            out,
            "# Raw: holds the adapter's serial number and whatever a vehicle sent."
        )?;
        writeln!(
            out,
            "# Keep it under local/ and publish only what `obdkit-adapter scrub` makes of it."
        )?;
        out.flush()?;
        let opened = inner.now();
        Ok(Self {
            inner,
            out,
            opened,
            clock: Duration::ZERO,
        })
    }

    fn since_opened(&self) -> Duration {
        self.inner.now().saturating_duration_since(self.opened)
    }

    fn note(&mut self, direction: Direction, bytes: &[u8]) -> io::Result<()> {
        // The file holds whole microseconds, so that is what the clock keeps too.
        self.clock = Duration::from_micros(self.clock.as_micros() as u64);
        writeln!(self.out, "{}", entry_line(self.clock, direction, bytes))?;
        self.out.flush()
    }
}

impl Link for RecordingLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_all(bytes)?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.clock = self.clock.max(self.since_opened());
        self.note(Direction::Written, bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let count = self.inner.read(buf, timeout)?;
        if count == 0 {
            self.clock += timeout;
            return Ok(0);
        }
        // A replay hands these bytes to a read whose timeout reaches their time. This
        // read got them, so their time is put within its timeout.
        self.clock = self.since_opened().clamp(self.clock, self.clock + timeout);
        self.note(Direction::Read, &buf[..count])?;
        Ok(count)
    }

    fn now(&self) -> Instant {
        self.inner.now()
    }
}
