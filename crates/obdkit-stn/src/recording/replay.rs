//! A link that plays a recording back in place of an adapter.
//!
//! It knows nothing about adapters: it compares what the driver writes with what was
//! written when the recording was made, and hands back what was read then. It shares no
//! code with the simulated adapter in `sim.rs`, so what it shows does not depend on
//! anyone's reading of the adapter manual.
//!
//! Writes are strict. Each write must be the bytes the recording has next, and nothing
//! may be written while the recording has bytes that were read first. Anything else
//! stops the test with a panic that shows both sides.
//!
//! Writes are timed as well. The link has a clock of its own, which starts at zero and
//! moves only when the driver reads or writes. A write must come within
//! [`WRITE_TOLERANCE`] of its recorded time on that clock, and moves the clock on to the
//! recorded time if it is behind.
//!
//! Reads keep the recorded timing. A read returns the next recorded bytes if their time lies within the
//! read's timeout, moving the clock to that time, and otherwise returns nothing and
//! moves the clock on by the timeout. Bytes that were read in separate pieces are handed
//! back in the same pieces.
//!
//! When the link is dropped the recording must have been played to its end.

use super::format::{quote, Direction, Entry, Recording};
use crate::link::Link;
use std::cell::Cell;
use std::io;
use std::time::{Duration, Instant};

/// How many reads in a row may return nothing before the driver is taken to be stuck.
const IDLE_READS: usize = 100_000;
/// How far the clock of the replay may be from the recorded time of a write when the
/// driver makes it. The clock moves only when the driver reads, so it leaves out the time
/// the driver itself took between a read and the next write; in the fixtures recorded
/// from the real adapter that was at most about 9 ms. A driver that waits longer, or
/// leaves out a wait, by more than this fails.
pub(crate) const WRITE_TOLERANCE: Duration = Duration::from_millis(20);
/// How many earlier entries a failure shows.
const CONTEXT: usize = 4;

pub(crate) struct ReplayLink {
    name: String,
    entries: Vec<Entry>,
    /// The entry being played and how many of its bytes have been.
    next: usize,
    offset: usize,
    started: Instant,
    clock: Duration,
    idle_reads: usize,
    /// Whether the replay has already failed the test.
    failed: Cell<bool>,
}

impl ReplayLink {
    /// Plays back the recording in `text`. `name` is used in failure messages.
    pub(crate) fn new(name: &str, text: &str) -> ReplayLink {
        let recording = Recording::parse(text).unwrap_or_else(|error| {
            panic!("replay of {name}: the recording is unreadable: {error}")
        });
        ReplayLink {
            name: name.to_string(),
            entries: recording.entries,
            next: 0,
            offset: 0,
            started: Instant::now(),
            clock: Duration::ZERO,
            idle_reads: 0,
            failed: Cell::new(false),
        }
    }

    /// Where the replay stands, for a failure message: the entries just played and the
    /// one that is next.
    fn position(&self) -> String {
        let mut text = String::new();
        let first = self.next.saturating_sub(CONTEXT);
        for entry in &self.entries[first..self.next] {
            text.push_str(&format!("\n    line {}: {}", entry.line, show(entry)));
        }
        match self.entries.get(self.next) {
            Some(entry) => {
                text.push_str(&format!("\n    next, line {}: {}", entry.line, show(entry)));
                if self.offset > 0 {
                    text.push_str(&format!(" ({} bytes of it played)", self.offset));
                }
            }
            None => text.push_str("\n    next: the end of the recording"),
        }
        text
    }

    fn fail(&self, what: &str) -> ! {
        self.failed.set(true);
        panic!(
            "replay of {}, {:.6} s in: {what}\n  the recording at this point:{}",
            self.name,
            self.clock.as_secs_f64(),
            self.position()
        );
    }

    /// What the recording has the driver write from here on, up to the next read.
    fn recorded_writes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (index, entry) in self.entries[self.next..].iter().enumerate() {
            if entry.direction != Direction::Written {
                break;
            }
            bytes.extend_from_slice(&entry.bytes[if index == 0 { self.offset } else { 0 }..]);
        }
        bytes
    }
}

fn show(entry: &Entry) -> String {
    let direction = match entry.direction {
        Direction::Written => "tx",
        Direction::Read => "rx",
    };
    format!("{direction} {}", quote(&entry.bytes))
}

impl Link for ReplayLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.idle_reads = 0;
        let recorded = self.recorded_writes();
        if !recorded.starts_with(bytes) {
            let what = match self.entries.get(self.next) {
                None => format!(
                    "the driver wrote {} after the end of the recording",
                    quote(bytes)
                ),
                Some(entry) if entry.direction == Direction::Read => format!(
                    "the driver wrote {} where the recording has it read first",
                    quote(bytes)
                ),
                Some(_) => {
                    let same = recorded
                        .iter()
                        .zip(bytes)
                        .take_while(|(recorded, written)| recorded == written)
                        .count();
                    let one = |side: &[u8]| match side.get(same) {
                        Some(&byte) => quote(&[byte]),
                        None => "nothing more".to_string(),
                    };
                    format!(
                        "the driver did not write what was recorded\n  \
                         recorded: {}\n  written:  {}\n  \
                         the first difference is at byte {same}: recorded {}, written {}",
                        quote(&recorded),
                        quote(bytes),
                        one(&recorded),
                        one(bytes)
                    )
                }
            };
            self.fail(&what);
        }
        let mut left = bytes.len();
        while left > 0 {
            let entry = &self.entries[self.next];
            if self.offset == 0 {
                let early = entry.at.saturating_sub(self.clock);
                let late = self.clock.saturating_sub(entry.at);
                if early > WRITE_TOLERANCE || late > WRITE_TOLERANCE {
                    let at = entry.at;
                    self.fail(&format!(
                        "the driver wrote {} {:.6} s {}, more than {} ms from its recorded \
                         time of {:.6} s",
                        quote(bytes),
                        early.max(late).as_secs_f64(),
                        if early > late { "early" } else { "late" },
                        WRITE_TOLERANCE.as_millis(),
                        at.as_secs_f64(),
                    ));
                }
            }
            let entry = &self.entries[self.next];
            self.clock = self.clock.max(entry.at);
            let take = left.min(entry.bytes.len() - self.offset);
            left -= take;
            self.offset += take;
            if self.offset == entry.bytes.len() {
                self.next += 1;
                self.offset = 0;
            }
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let ready = self.entries.get(self.next).is_some_and(|entry| {
            entry.direction == Direction::Read
                && (self.offset > 0 || entry.at <= self.clock + timeout)
        });
        if !ready || buf.is_empty() {
            self.clock += timeout;
            self.idle_reads += 1;
            if self.idle_reads > IDLE_READS {
                self.fail("the driver keeps reading and nothing more will come");
            }
            return Ok(0);
        }
        self.idle_reads = 0;
        let entry = &self.entries[self.next];
        self.clock = self.clock.max(entry.at);
        let count = buf.len().min(entry.bytes.len() - self.offset);
        buf[..count].copy_from_slice(&entry.bytes[self.offset..self.offset + count]);
        self.offset += count;
        if self.offset == entry.bytes.len() {
            self.next += 1;
            self.offset = 0;
        }
        Ok(count)
    }

    fn now(&self) -> Instant {
        self.started + self.clock
    }
}

impl Drop for ReplayLink {
    fn drop(&mut self) {
        if self.next < self.entries.len() && !self.failed.get() && !std::thread::panicking() {
            self.fail(&format!(
                "the driver stopped before the end of the recording, with {} entries to go",
                self.entries.len() - self.next
            ));
        }
    }
}
