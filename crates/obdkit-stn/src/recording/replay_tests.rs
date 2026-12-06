//! The driver against recordings of a real adapter, and the replay link itself.
//!
//! The fixtures in `tests/fixtures` were recorded from an OBDLink EX (firmware 5.13.1)
//! with no bus attached, and scrubbed. Each test makes the calls that were made when its
//! fixture was recorded, from the same definition as `obdkit-adapter` (`scenarios.rs`),
//! and checks how each ended. The replay link fails the test if the driver writes anything
//! else, or stops before the end.

use super::format::{quote, Direction, Recording};
use super::replay::{ReplayLink, WRITE_TOLERANCE};
use super::RecordingLink;
use crate::link::Link;
use crate::{
    Adapter, CanId, CanTarget, Ended, Error, Framing, IdFilter, Listen, ListenLimits, Protocol,
    RawProtocol, RawSanction, ReadRequest, UnitReads,
};
use std::cell::RefCell;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::time::Duration;

/// A fixture: its name, its text and the calls that were made while it was recorded.
pub(crate) type Fixture = (&'static str, &'static str, fn(&mut Adapter));

macro_rules! fixture {
    ($name:literal, $calls:expr) => {
        (
            $name,
            include_str!(concat!("../../tests/fixtures/", $name, ".rec")),
            $calls,
        )
    };
}

/// Every fixture in `tests/fixtures`.
pub(crate) const FIXTURES: &[Fixture] = &[
    fixture!("info", info),
    fixture!("probe", probe),
    fixture!("probe-29bit", probe_29bit),
    fixture!("unit", unit),
    fixture!("unit-29bit", unit_29bit),
    fixture!("timing", timing),
    fixture!("reset", reset),
    fixture!("listen", listen),
    fixture!("raw-session", raw_session),
    #[cfg(feature = "bench")]
    fixture!("raw-session-quiet", raw_session_quiet),
];

/// The fixtures whose scenario this build does not have, by name and text: the one that
/// sends a raw frame is replayed only by a build with the cargo feature `bench`. They
/// are still checked for what a fixture may hold.
pub(crate) const UNPLAYED: &[(&str, &str)] = &[
    #[cfg(not(feature = "bench"))]
    (
        "raw-session-quiet",
        include_str!("../../tests/fixtures/raw-session-quiet.rec"),
    ),
];

#[path = "scenarios.rs"]
mod scenarios;

use scenarios::{play, Scenario};

/// What the calls of a scenario said, as `obdkit-adapter` prints it.
fn said(adapter: &mut Adapter, scenario: Scenario) -> Vec<String> {
    let mut lines = Vec::new();
    play(adapter, scenario, &mut |what, result| {
        lines.push(match result {
            Ok(text) => format!("{what}: {text}"),
            Err(error) => format!("{what}: error: {error}"),
        })
    });
    lines
}

const PROTOCOL: &str = "selected protocol: HS CAN (ISO 15765, 500K/11B)";
/// With no bus attached, the adapter answers a request with `CAN ERROR`. The error names
/// the command the request was sent with, which names the identifier it went to.
const CAN_ERROR: &str = "CAN error (is the adapter connected to a powered bus?)";

/// Checks what the calls of `scenario` said. `{CAN_ERROR}` in an expected line stands for
/// the error of a request for `01 00` sent to `identifier` with no bus attached.
fn expect(adapter: &mut Adapter, scenario: Scenario, identifier: &str, expected: &[&str]) {
    let error = format!("error: `STPX h:{identifier}, d:0100`: {CAN_ERROR}");
    let expected: Vec<String> = expected
        .iter()
        .map(|line| line.replace("{CAN_ERROR}", &error))
        .collect();
    assert_eq!(said(adapter, scenario), expected, "{scenario:?}");
}

/// `obdkit-adapter info`.
fn info(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Info,
        "",
        &[
            // The scrubber's stand-in for the twelve characters of the serial number.
            "identity: OBDLink EX r2.7.1, STN2232 v5.13.1 [2026.07.08], serial number XXXXXXXXXXXX",
            "supply voltage: 0.0 V",
            PROTOCOL,
        ],
    );
}

/// `obdkit-adapter probe`.
fn probe(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Probe,
        "7DF",
        &[
            "select 500 kbps CAN: done",
            "request 01 00 to everyone: {CAN_ERROR}",
        ],
    );
}

/// `obdkit-adapter run probe-29bit`.
fn probe_29bit(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Probe29Bit,
        "18DB33F1",
        &[
            "select 500 kbps CAN with 29-bit identifiers: done",
            "request 01 00 to everyone: {CAN_ERROR}",
        ],
    );
}

/// `obdkit-adapter run unit` and `run unit-29bit`.
const UNIT: [&str; 3] = [
    "select the protocol: done",
    "request 01 00 to one control unit: {CAN_ERROR}",
    "close the protocol: done",
];

fn unit(adapter: &mut Adapter) {
    expect(adapter, Scenario::Unit, "7E0", &UNIT);
}

fn unit_29bit(adapter: &mut Adapter) {
    expect(adapter, Scenario::Unit29Bit, "18DA10F1", &UNIT);
}

/// `obdkit-adapter run timing`.
fn timing(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Timing,
        "7DF",
        &[
            "select 500 kbps CAN: done",
            "response timeout 1000 ms: done",
            "adaptive timing off: done",
            "request 01 00 to everyone: {CAN_ERROR}",
            "adaptive timing on: done",
            "response timeout 102 ms: done",
            "close the protocol: done",
        ],
    );
}

/// `obdkit-adapter run reset`.
fn reset(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Reset,
        "",
        &[
            "select 500 kbps CAN: done",
            PROTOCOL,
            "initialise again: done",
            // The preset is still selected after the warm reset.
            PROTOCOL,
            "supply voltage: 0.0 V",
        ],
    );
}

/// `obdkit-adapter run listen`. With no bus attached the adapter hears nothing, the host
/// stops it when the second is up, and the request that follows ends as it always does.
fn listen(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::Listen,
        "7DF",
        &[
            "select 500 kbps CAN: done",
            "listen on 500 kbps raw CAN with 29-bit identifiers for one second: 0 frames, \
             ended by the time limit",
            "request 01 00 to everyone: {CAN_ERROR}",
        ],
    );
}

/// `obdkit-adapter run raw-session`. With no bus attached the adapter hears nothing
/// while it listens for traffic, so the session is refused, the setup is undone, and
/// the request that follows ends as it always does.
fn raw_session(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::RawSession,
        "7DF",
        &[
            "select 500 kbps CAN: done",
            "enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers: \
             refused: no frame was heard on preset 32 in 500ms: the bus is silent, or it \
             runs at another bit rate, and nothing is transmitted on it",
            "request 01 00 to everyone: {CAN_ERROR}",
        ],
    );
}

/// `obdkit-adapter run raw-session-quiet`, of a build for the bench. With no bus
/// attached the session starts although nothing was heard, the one frame ends in the
/// adapter's CAN error, the session is left, and the request that follows ends as it
/// always does.
#[cfg(feature = "bench")]
fn raw_session_quiet(adapter: &mut Adapter) {
    expect(
        adapter,
        Scenario::RawSessionQuiet,
        "7DF",
        &[
            "select 500 kbps CAN: done",
            "one read in a raw session on a quiet 500 kbps raw CAN bus: error: `raw frame to \
             000FFFFE`: CAN error (is the adapter connected to a powered bus?)",
            "request 01 00 to everyone: {CAN_ERROR}",
        ],
    );
}

#[cfg(feature = "bench")]
#[test]
fn the_scenario_that_transmits_refuses_unless_nothing_is_on_the_plug() {
    assert_eq!(scenarios::NOTHING_ON_THE_PLUG_BELOW_VOLTS, 1.0);
    for (reading, runs) in [
        ("0.0V", true),
        ("0.9V", true),
        ("1.0V", false),
        ("5.0V", false),
        ("8.0V", false),
        ("12.6V", false),
        ("14.4V", false),
        // A reading that cannot be read refuses as well.
        ("NaNV", false),
        ("?", false),
        ("OK", false),
    ] {
        let mut sim = crate::sim::Sim::new();
        sim.overrides.push(("ATRV".into(), vec![reading.into()]));
        let link = crate::sim::SimLink::new(sim);
        let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
        let lines = said(&mut adapter, Scenario::RawSessionQuiet);
        let sim = link.0.borrow();
        // The raw preset is selected, and the frame written, only when the scenario
        // runs. Otherwise the session is not even entered.
        assert_eq!(sim.count("STP 32"), usize::from(runs), "{reading}");
        assert_eq!(sim.count("STPX h:000FFFFE"), usize::from(runs), "{reading}");
        assert_eq!(sim.count("ATRV"), 1, "{reading}");
        assert_eq!(
            lines[1].contains("CAN error"),
            runs,
            "{reading}: {}",
            lines[1]
        );
    }
}

#[test]
fn there_is_a_fixture_for_every_scenario_of_the_tool() {
    // `tools/record-fixtures.sh` records each scenario into the fixture of its name.
    let fixtures: Vec<&str> = FIXTURES.iter().map(|(name, _, _)| *name).collect();
    for (name, _) in Scenario::ALL {
        assert!(fixtures.contains(name), "no fixture for {name}");
    }
    for (name, scenario) in Scenario::ALL.iter().copied() {
        assert_eq!(Scenario::named(name), Some(scenario));
    }
    assert_eq!(Scenario::named("flash"), None);
}

/// The index of the first entry that went `direction` with exactly `bytes`.
fn position(recording: &Recording, direction: Direction, bytes: &[u8]) -> usize {
    recording
        .entries
        .iter()
        .position(|entry| entry.direction == direction && entry.bytes == bytes)
        .unwrap_or_else(|| panic!("no entry {direction:?} {}", quote(bytes)))
}

/// The recording in `text` with the entries in `range` taken out, whatever the pieces
/// its reads came in.
fn without(text: &str, range: std::ops::Range<usize>) -> String {
    let mut recording = Recording::parse(text).unwrap();
    recording.entries.drain(range);
    recording.to_text(&[])
}

fn fixture(name: &str) -> Fixture {
    *FIXTURES
        .iter()
        .find(|(known, _, _)| *known == name)
        .expect("a fixture of that name")
}

/// Initialises the driver on a replay of `text`.
fn replay(name: &str, text: &str) -> Adapter {
    Adapter::with_link(Box::new(ReplayLink::new(name, text))).unwrap()
}

/// What the panic that ends `run` says.
fn failure(run: impl FnOnce()) -> String {
    let panic = catch_unwind(AssertUnwindSafe(run)).expect_err("the replay should have failed");
    match panic.downcast::<String>() {
        Ok(message) => *message,
        Err(_) => panic!("a panic without a message"),
    }
}

#[test]
fn the_driver_does_again_what_it_did_with_the_real_adapter() {
    for (name, text, calls) in FIXTURES.iter().copied() {
        let mut adapter = replay(name, text);
        calls(&mut adapter);
        // Dropping the link checks that the recording was played to its end.
        drop(adapter);
    }
}

#[test]
fn every_fixture_starts_with_an_initialisation_that_turns_batching_on_after_the_reset() {
    for (name, text, _) in FIXTURES.iter().copied() {
        let recording = Recording::parse(text).unwrap();
        let written: Vec<u8> = recording
            .entries
            .iter()
            .filter(|entry| entry.direction == Direction::Written)
            .flat_map(|entry| entry.bytes.clone())
            .collect();
        let written = String::from_utf8(written).unwrap();
        // Three lines without the terminator, and no other without it, here or in a
        // second initialisation.
        assert!(
            written.starts_with(" ATI\rATWS\rSTBC 1\rSTSLCS|ATSS\rATE0|ATSS\rATL0|ATSS\r"),
            "{name}: {written:?}"
        );
        let lines: Vec<&str> = written.trim_end_matches('\r').split('\r').collect();
        assert!(
            lines
                .iter()
                .all(|line| line.ends_with("|ATSS") || [" ATI", "ATWS", "STBC 1"].contains(line)),
            "{name}: {lines:?}"
        );
        let read: Vec<u8> = recording
            .entries
            .iter()
            .filter(|entry| entry.direction == Direction::Read)
            .flat_map(|entry| entry.bytes.clone())
            .collect();
        let read = String::from_utf8(read).unwrap();
        // The banner, then batching turned on, echoed. The PowerSave summary is the first
        // line that the adapter runs as a batch: echoed whole, and answered with the `OK`
        // of the terminator after it.
        assert!(
            read.contains("\r\rELM327 v1.4b\r\r>STBC 1\rOK\r\r>STSLCS|ATSS\rCTRL MODE:"),
            "{name}"
        );
        // Echo turned off, echoed for the last time, and the next setting not echoed.
        assert!(
            read.contains(" ms\r\r|OK\r\r>ATE0|ATSS\rOK\r\r|OK\r\r>OK\r\r|OK\r\r>"),
            "{name}"
        );
    }
}

#[test]
fn every_fixture_starts_from_an_adapter_with_echo_off() {
    // `tools/record-fixtures.sh` initialises the adapter once before it records, so every
    // fixture starts with the driver's `ATI` answered without an echo. The comparison
    // with the simulated adapter below starts it in the same state.
    for (name, text, _) in FIXTURES.iter().copied() {
        let read = stream(text, Direction::Read);
        assert!(read.starts_with("ELM327 v1.4b\r\r>"), "{name}: {read:?}");
    }
}

#[test]
fn a_driver_that_writes_something_else_fails_with_both_sides_shown() {
    let (name, text, calls) = fixture("probe");
    // The recording now has headers turned off where the driver turns them on.
    let altered = text.replace("tx \"ATH1|ATSS\\r\"", "tx \"ATH0|ATSS\\r\"");
    assert_ne!(altered, text);
    let message = failure(|| calls(&mut replay(name, &altered)));
    for part in [
        "replay of probe, ",
        "the driver did not write what was recorded",
        "recorded: \"ATH0|ATSS\\r\"",
        "written:  \"ATH1|ATSS\\r\"",
        "the first difference is at byte 3: recorded \"0\", written \"1\"",
        "next, line ",
    ] {
        assert!(message.contains(part), "missing `{part}` in:\n{message}");
    }
}

#[test]
fn a_request_other_than_the_recorded_one_fails() {
    let (name, text, _) = fixture("probe");
    let message = failure(|| {
        let mut adapter = replay(name, text);
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        let other = ReadRequest::new(&[0x09, 0x00]).unwrap();
        let _ = adapter.can_request(&CanTarget::obd_functional(), &other);
    });
    assert!(
        message.contains("recorded: \"STPX h:7DF, d:0100|ATSS\\r\"")
            && message.contains("written:  \"STPX h:7DF, d:0900|ATSS\\r\""),
        "{message}"
    );
}

#[test]
fn a_driver_that_stops_early_fails() {
    let (name, text, _) = fixture("info");
    let recording = Recording::parse(text).unwrap();
    // Everything from the voltage request on is left.
    let left = recording.entries.len() - position(&recording, Direction::Written, b"ATRV|ATSS\r");
    let message = failure(|| {
        let mut adapter = replay(name, text);
        adapter.identity().unwrap();
    });
    assert!(
        message.contains(&format!(
            "the driver stopped before the end of the recording, with {left} entries to go"
        )) && message.contains("next, line ")
            && message.contains("tx \"ATRV|ATSS\\r\""),
        "{message}"
    );
}

#[test]
fn a_recording_that_ends_early_fails() {
    let (name, text, calls) = fixture("info");
    // Without the last command and its reply, however many reads that took.
    let recording = Recording::parse(text).unwrap();
    let last = position(&recording, Direction::Written, b"STPRS|ATSS\r");
    let shortened = without(text, last..recording.entries.len());
    let message = failure(|| calls(&mut replay(name, &shortened)));
    assert!(
        message.contains("the driver wrote \"STPRS|ATSS\\r\" after the end of the recording")
            && message.contains("next: the end of the recording"),
        "{message}"
    );
}

#[test]
fn a_reply_missing_from_the_recording_is_a_timeout_on_the_clock_of_the_replay() {
    let (name, text, _) = fixture("info");
    // Every read between the voltage request and the next command, in however many
    // pieces the reply came.
    let recording = Recording::parse(text).unwrap();
    let asked = position(&recording, Direction::Written, b"ATRV|ATSS\r");
    let next = position(&recording, Direction::Written, b"STPRS|ATSS\r");
    let removed = &recording.entries[asked + 1..next];
    assert!(removed
        .iter()
        .all(|entry| entry.direction == Direction::Read));
    let reply: Vec<u8> = removed
        .iter()
        .flat_map(|entry| entry.bytes.clone())
        .collect();
    assert_eq!(reply, b"0.0V\r\r|OK\r\r>");
    let without = without(text, asked + 1..next);
    let mut adapter = replay(name, &without);
    adapter.identity().unwrap();
    assert!(matches!(adapter.voltage(), Err(Error::Timeout { .. })));
    // The driver then resynchronises, which is not what the recording has next.
    let message = failure(|| {
        let _ = adapter.protocol_description();
    });
    assert!(
        message.contains("replay of info, ")
            && message.contains("recorded: \"STPRS|ATSS\\r\"")
            && message.contains("written:  \" \""),
        "{message}"
    );
}

const SMALL: &str = "obdkit-stn recording 1 scrubbed\n\
                     0.000000 tx \"A\"\n\
                     0.000000 tx \"B\\r\"\n\
                     0.500000 rx \"CD\"\n\
                     0.600000 rx \"E\"\n\
                     0.700000 tx \"F\"\n\
                     0.950000 rx \"G\"\n";

fn passed(link: &ReplayLink, since: std::time::Instant) -> Duration {
    link.now() - since
}

#[test]
fn bytes_become_readable_at_their_recorded_times_and_in_their_recorded_pieces() {
    let mut link = ReplayLink::new("small", SMALL);
    let started = link.now();
    let ms = Duration::from_millis;
    let mut buf = [0u8; 16];
    // Nothing is readable before the driver has written what the recording has first.
    assert_eq!(link.read(&mut buf, ms(5)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(5));
    // A write within the tolerance of its recorded time leaves the clock where it is.
    link.write_all(b"A").unwrap();
    link.write_all(b"B\r").unwrap();
    assert_eq!(passed(&link, started), ms(5));
    // The bytes are 495 ms away: a shorter read returns nothing and takes its timeout.
    assert_eq!(link.read(&mut buf, ms(100)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(105));
    assert_eq!(link.read(&mut buf, ms(394)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(499));
    // A read that reaches them returns at their time, with the first piece only.
    assert_eq!(link.read(&mut buf, ms(1000)).unwrap(), 2);
    assert_eq!(&buf[..2], b"CD");
    assert_eq!(passed(&link, started), ms(500));
    assert_eq!(link.read(&mut buf, ms(99)).unwrap(), 0);
    assert_eq!(link.read(&mut buf, ms(1)).unwrap(), 1);
    assert_eq!(&buf[..1], b"E");
    assert_eq!(passed(&link, started), ms(600));
    // What follows was read after a write, so it is not readable before that write.
    assert_eq!(link.read(&mut buf, ms(95)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(695));
    // A write a little early moves the clock on to its recorded time.
    link.write_all(b"F").unwrap();
    assert_eq!(passed(&link, started), ms(700));
    assert_eq!(link.read(&mut buf, ms(249)).unwrap(), 0);
    assert_eq!(link.read(&mut buf, ms(1)).unwrap(), 1);
    assert_eq!(&buf[..1], b"G");
    assert_eq!(passed(&link, started), ms(950));
    // At the end of the recording there is nothing more to read.
    assert_eq!(link.read(&mut buf, ms(10)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(960));
}

/// Plays SMALL up to the write of `F`, then reads for `wait` and writes it.
fn write_f_after(wait: Duration) {
    let mut link = ReplayLink::new("small", SMALL);
    let mut buf = [0u8; 8];
    link.write_all(b"AB\r").unwrap();
    assert_eq!(link.read(&mut buf, Duration::from_secs(1)).unwrap(), 2);
    assert_eq!(link.read(&mut buf, Duration::from_secs(1)).unwrap(), 1);
    if !wait.is_zero() {
        assert_eq!(link.read(&mut buf, wait).unwrap(), 0);
    }
    link.write_all(b"F").unwrap();
    std::mem::forget(link);
}

#[test]
fn a_write_made_too_early_or_too_late_fails() {
    let ms = Duration::from_millis;
    // On time, and at the edges of the tolerance.
    for wait in [ms(100), ms(80), ms(120)] {
        write_f_after(wait);
    }
    let message = failure(|| write_f_after(Duration::ZERO));
    assert!(
        message.contains("the driver wrote \"F\" 0.100000 s early, more than 20 ms from its recorded time of 0.700000 s"),
        "{message}"
    );
    let message = failure(|| write_f_after(ms(79)));
    assert!(message.contains("0.021000 s early"), "{message}");
    let message = failure(|| write_f_after(ms(1100)));
    assert!(
        message.contains("the driver wrote \"F\" 1.000000 s late"),
        "{message}"
    );
}

/// A link that waits for `wait` on the replay's clock before every write, as a driver
/// with an extra wait would.
struct Slow {
    inner: ReplayLink,
    wait: Duration,
}

impl Link for Slow {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.read(&mut [], self.wait)?;
        self.inner.write_all(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.inner.read(buf, timeout)
    }

    fn now(&self) -> std::time::Instant {
        self.inner.now()
    }
}

/// The fixture's text with every time from the entry on line `from` on moved by `shift`.
fn shifted(text: &str, from: usize, shift: Duration) -> String {
    let mut recording = Recording::parse(text).unwrap();
    for entry in &mut recording.entries {
        if entry.line >= from {
            entry.at += shift;
        }
    }
    recording.to_text(&[])
}

#[test]
fn a_driver_that_waits_more_or_less_than_it_did_fails_on_every_fixture() {
    for (name, text, calls) in FIXTURES.iter().copied() {
        // A second more before every write.
        let message = failure(|| {
            let link = Slow {
                inner: ReplayLink::new(name, text),
                wait: Duration::from_secs(1),
            };
            calls(&mut Adapter::with_link(Box::new(link)).unwrap());
        });
        assert!(
            message.contains(" s late, more than 20 ms"),
            "{name}: {message}"
        );
        // The recording waited 200 ms longer after the first write than the driver does,
        // as if the driver had left out part of its quiet period.
        let recording = Recording::parse(text).unwrap();
        let first = recording.entries[position(&recording, Direction::Written, b"ATI\r")].line;
        let longer = shifted(text, first, Duration::from_millis(200));
        let message = failure(|| calls(&mut replay(name, &longer)));
        assert!(
            message.contains(" s early, more than 20 ms"),
            "{name}: {message}"
        );
    }
}

#[test]
fn a_read_into_a_small_buffer_gets_the_rest_at_once_on_the_next_read() {
    let mut link = ReplayLink::new("small", SMALL);
    let started = link.now();
    link.write_all(b"AB\r").unwrap();
    let mut one = [0u8; 1];
    assert_eq!(link.read(&mut one, Duration::from_secs(1)).unwrap(), 1);
    assert_eq!(&one, b"C");
    assert_eq!(link.read(&mut one, Duration::ZERO).unwrap(), 1);
    assert_eq!(&one, b"D");
    assert_eq!(passed(&link, started), Duration::from_millis(500));
    assert_eq!(link.read(&mut one, Duration::ZERO).unwrap(), 0);
    std::mem::forget(link);
}

#[test]
fn writes_are_compared_as_a_stream_of_bytes_whatever_the_pieces() {
    // One write for two recorded ones, and two for one.
    let mut link = ReplayLink::new("small", SMALL);
    link.write_all(b"AB\r").unwrap();
    std::mem::forget(link);
    let mut link = ReplayLink::new("small", SMALL);
    link.write_all(b"A").unwrap();
    link.write_all(b"B").unwrap();
    link.write_all(b"\r").unwrap();
    std::mem::forget(link);
}

#[test]
fn the_replay_link_fails_on_each_kind_of_wrong_write() {
    // Other bytes.
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        let _ = link.write_all(b"AX\r");
    });
    assert!(
        message.contains("recorded: \"AB\\r\"")
            && message.contains("written:  \"AX\\r\"")
            && message.contains("at byte 1: recorded \"B\", written \"X\""),
        "{message}"
    );
    // More than was recorded before the adapter's bytes were read.
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        let _ = link.write_all(b"AB\rF");
    });
    assert!(
        message.contains("at byte 3: recorded nothing more, written \"F\""),
        "{message}"
    );
    // A write where the recording has a read.
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        link.write_all(b"AB\r").unwrap();
        let _ = link.write_all(b"F");
    });
    assert!(
        message.contains("the driver wrote \"F\" where the recording has it read first")
            && message.contains("next, line 4: rx \"CD\""),
        "{message}"
    );
    // A write after the end.
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        link.write_all(b"AB\r").unwrap();
        let mut buf = [0u8; 8];
        let second = Duration::from_secs(1);
        assert_eq!(link.read(&mut buf, second).unwrap(), 2);
        assert_eq!(link.read(&mut buf, second).unwrap(), 1);
        assert_eq!(link.read(&mut buf, Duration::from_millis(100)).unwrap(), 0);
        link.write_all(b"F").unwrap();
        assert_eq!(link.read(&mut buf, second).unwrap(), 1);
        let _ = link.write_all(b"H");
    });
    assert!(
        message.contains("the driver wrote \"H\" after the end of the recording"),
        "{message}"
    );
    // Part of a recorded write, and then nothing.
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        link.write_all(b"A").unwrap();
        link.write_all(b"B").unwrap();
    });
    assert!(
        message.contains("stopped before the end of the recording, with 5 entries to go")
            && message.contains("(1 bytes of it played)"),
        "{message}"
    );
}

#[test]
fn a_driver_that_reads_for_ever_at_the_end_is_stopped() {
    let message = failure(|| {
        let mut link = ReplayLink::new("small", SMALL);
        let mut buf = [0u8; 8];
        loop {
            let _ = link.read(&mut buf, Duration::ZERO);
        }
    });
    assert!(
        message.contains("keeps reading and nothing more will come"),
        "{message}"
    );
}

#[test]
fn an_unreadable_recording_fails_the_test_that_uses_it() {
    let message = failure(|| {
        ReplayLink::new("broken", "obdkit-stn recording 1 raw\n0.000000 tx ATI\n");
    });
    assert!(
        message.contains("replay of broken: the recording is unreadable: line 2"),
        "{message}"
    );
}

/// Somewhere to record to that a test can read back.
#[derive(Clone, Default)]
pub(crate) struct Tape(pub(crate) Rc<RefCell<Vec<u8>>>);

impl io::Write for Tape {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Tape {
    pub(crate) fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

/// The entries of a recording without the lines they stand on.
pub(crate) fn entries(text: &str) -> Vec<(Duration, Direction, Vec<u8>)> {
    Recording::parse(text)
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| (entry.at, entry.direction, entry.bytes))
        .collect()
}

#[test]
fn recording_a_replay_gives_the_recording_back() {
    // The recorder stamps each read with the time at which a replay hands it over, so a
    // recording of a replay is the recording that was replayed: same bytes, same pieces,
    // same read times.
    for (name, text, calls) in FIXTURES.iter().copied() {
        let tape = Tape::default();
        let link = RecordingLink::new(
            Box::new(ReplayLink::new(name, text)),
            Box::new(tape.clone()),
        )
        .unwrap();
        let mut adapter = Adapter::with_link(Box::new(link)).unwrap();
        calls(&mut adapter);
        drop(adapter);
        assert!(tape.text().starts_with("obdkit-stn recording 1 raw\n# "));
        let (again, recorded) = (entries(&tape.text()), entries(text));
        assert_eq!(again.len(), recorded.len(), "{name}");
        for (again, recorded) in again.iter().zip(&recorded) {
            assert_eq!((again.1, &again.2), (recorded.1, &recorded.2), "{name}");
            if recorded.1 == Direction::Read {
                assert_eq!(again.0, recorded.0, "{name}");
            } else {
                // A write is stamped before it reaches the replay, on whose clock it may
                // come a little before its recorded time.
                assert!(
                    again.0 <= recorded.0 && recorded.0 - again.0 <= WRITE_TOLERANCE,
                    "{name}: {again:?} {recorded:?}"
                );
            }
        }
    }
}

/// The bytes that went one way in a recording, as text.
fn stream(text: &str, direction: Direction) -> String {
    let bytes: Vec<u8> = entries(text)
        .into_iter()
        .filter(|(_, way, _)| *way == direction)
        .flat_map(|(_, _, bytes)| bytes)
        .collect();
    String::from_utf8(bytes).unwrap()
}

/// A simulated adapter with no bus, giving the answers the recorded adapter gave where
/// those are particular to it: no supply voltage, and the scrubbed serial number.
fn simulated_without_a_bus() -> crate::sim::Sim {
    let mut sim = crate::sim::Sim::new();
    sim.read_chunk = 512;
    sim.overrides.push(("ATRV".into(), vec!["0.0V".into()]));
    sim.overrides
        .push(("STSN".into(), vec!["XXXXXXXXXXXX".into()]));
    sim
}

#[test]
fn the_simulated_adapter_says_what_the_real_one_said() {
    // The same calls against the simulated adapter must exchange the same bytes as they
    // did with the real one. Only the timing and the pieces replies arrive in may differ.
    for (name, text, calls) in FIXTURES.iter().copied() {
        let link = crate::sim::SimLink::new(simulated_without_a_bus());
        // Every fixture starts from an adapter the driver has initialised, with echo off
        // and the 500 kbps 11-bit preset selected: `tools/record-fixtures.sh` puts it
        // there with a probe it does not record, as this does.
        let mut earlier = Adapter::with_link(Box::new(link.clone())).unwrap();
        earlier.set_protocol(Protocol::HsCan500Kbps).unwrap();
        drop(earlier);
        let tape = Tape::default();
        let recorder = RecordingLink::new(Box::new(link), Box::new(tape.clone())).unwrap();
        let mut adapter = Adapter::with_link(Box::new(recorder)).unwrap();
        calls(&mut adapter);
        drop(adapter);
        let simulated = tape.text();
        assert_eq!(
            stream(&simulated, Direction::Written),
            stream(text, Direction::Written),
            "{name}: written"
        );
        assert_eq!(
            stream(&simulated, Direction::Read),
            stream(text, Direction::Read),
            "{name}: read"
        );
    }
}

/// A recording that fails once: on the first line containing `on`, after a line
/// containing `after` has been written.
struct FailingTape {
    tape: Tape,
    after: &'static str,
    on: &'static str,
    armed: bool,
    failed: bool,
}

impl io::Write for FailingTape {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(bytes);
        if self.armed && !self.failed && text.contains(self.on) {
            self.failed = true;
            return Err(io::Error::other("the disk is full"));
        }
        if text.contains(self.after) {
            self.armed = true;
        }
        self.tape.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type Shared<T> = Rc<RefCell<T>>;

/// A link that counts the calls that reach it and keeps what was written to it.
struct Counting {
    inner: Box<dyn Link>,
    calls: Rc<RefCell<usize>>,
    written: Rc<RefCell<Vec<u8>>>,
}

impl Link for Counting {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        *self.calls.borrow_mut() += 1;
        self.written.borrow_mut().extend_from_slice(bytes);
        self.inner.write_all(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        *self.calls.borrow_mut() += 1;
        self.inner.read(buf, timeout)
    }

    fn now(&self) -> std::time::Instant {
        self.inner.now()
    }
}

/// The driver on a simulated adapter, recorded to a tape that fails once as `after` and
/// `on` say. Returns the driver, the tape, the calls that reached the adapter and what
/// was written to it.
fn recorded_until_it_fails(
    after: &'static str,
    on: &'static str,
) -> (Adapter, Tape, Shared<usize>, Shared<Vec<u8>>) {
    let tape = Tape::default();
    let calls = Rc::new(RefCell::new(0));
    let written = Rc::new(RefCell::new(Vec::new()));
    let link = Counting {
        inner: Box::new(crate::sim::SimLink::new(crate::sim::Sim::new())),
        calls: calls.clone(),
        written: written.clone(),
    };
    let out = FailingTape {
        tape: tape.clone(),
        after,
        on,
        armed: after.is_empty(),
        failed: false,
    };
    let recorder = RecordingLink::new(Box::new(link), Box::new(out)).unwrap();
    let adapter = Adapter::with_link(Box::new(recorder)).unwrap();
    (adapter, tape, calls, written)
}

/// Asserts that every later call fails with the recording's error and reaches nothing.
fn nothing_more_reaches_the_adapter(adapter: &mut Adapter, calls: &Rc<RefCell<usize>>) {
    let before = *calls.borrow();
    for _ in 0..3 {
        match adapter.voltage() {
            Err(Error::Io(error)) => assert!(
                error.to_string().contains("the recording stopped"),
                "{error}"
            ),
            other => panic!("expected the recording's error, got {other:?}"),
        }
        assert!(matches!(adapter.identity(), Err(Error::Io(_))));
    }
    assert_eq!(*calls.borrow(), before, "a call reached the adapter");
}

#[test]
fn a_write_that_cannot_be_recorded_is_not_sent_and_nothing_follows_it() {
    let (mut adapter, tape, calls, written) = recorded_until_it_fails("", "tx \"STSN|ATSS\\r\"");
    match adapter.identity() {
        Err(Error::Io(error)) => assert_eq!(error.to_string(), "the disk is full"),
        other => panic!("expected the recording's error, got {other:?}"),
    }
    // The adapter never had the command, and the recording ends before it.
    let sent = String::from_utf8(written.borrow().clone()).unwrap();
    assert!(
        sent.ends_with("STIX|ATSS\r") && !sent.contains("STSN"),
        "{sent:?}"
    );
    assert!(!tape.text().contains("STSN"));
    nothing_more_reaches_the_adapter(&mut adapter, &calls);
    // Nothing was written after the recording stopped, so it ends with what was sent.
    let recorded = stream(&tape.text(), Direction::Written);
    assert_eq!(recorded, sent);
}

#[test]
fn a_read_that_cannot_be_recorded_fails_and_nothing_follows_it() {
    let (mut adapter, tape, calls, written) =
        recorded_until_it_fails("tx \"STDI|ATSS\\r\"", " rx \"");
    assert!(matches!(adapter.identity(), Err(Error::Io(_))));
    // The reply was taken from the adapter and lost with the recording: the driver
    // neither resynchronises nor asks again.
    let sent = String::from_utf8(written.borrow().clone()).unwrap();
    assert!(sent.ends_with("STDI|ATSS\r"), "{sent:?}");
    assert!(
        tape.text().ends_with("tx \"STDI|ATSS\\r\"\n"),
        "{}",
        tape.text()
    );
    nothing_more_reaches_the_adapter(&mut adapter, &calls);
    assert_eq!(*written.borrow(), sent.as_bytes());
}
