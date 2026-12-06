//! A link that writes down everything that passes through it.

use super::format::{entry_line, header, Direction, Kind};
use crate::link::Link;
use std::io::{self, Write};
use std::time::{Duration, Instant};

/// Wraps a link and writes every write and every read that returned bytes to `out`, one
/// line each, as they happen. The bytes and results of the link pass through unchanged.
///
/// A write is noted before it is passed on, so a write that cannot be noted is never
/// sent. If the link then fails to send it, the recording holds a write the adapter may
/// not have had in full, and the driver sees the link's error. A read is noted after it returns, so bytes that cannot be noted are lost. Either
/// way the first failure to write the recording is kept: that write or read fails, and
/// so does every later one, without touching the link. A recording therefore never has a
/// gap, and nothing is sent that it does not hold.
pub(crate) struct RecordingLink {
    inner: Box<dyn Link>,
    out: Box<dyn Write>,
    /// Why the recording stopped, once it has.
    broken: Option<(io::ErrorKind, String)>,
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
            broken: None,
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
        let line = entry_line(self.clock, direction, bytes);
        let written = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
        if let Err(error) = &written {
            self.broken = Some((error.kind(), error.to_string()));
        }
        written
    }

    /// The error every write and read returns once the recording has stopped.
    fn check(&self) -> io::Result<()> {
        match &self.broken {
            None => Ok(()),
            Some((kind, why)) => Err(io::Error::new(
                *kind,
                format!("the recording stopped and nothing more is sent or read: {why}"),
            )),
        }
    }
}

impl Link for RecordingLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.check()?;
        if bytes.is_empty() {
            return self.inner.write_all(bytes);
        }
        self.clock = self.clock.max(self.since_opened());
        self.note(Direction::Written, bytes)?;
        self.inner.write_all(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.check()?;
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
