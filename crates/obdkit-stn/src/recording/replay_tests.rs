//! The driver against recordings of a real adapter, and the replay link itself.
//!
//! The fixtures in `tests/fixtures` were recorded from an OBDLink EX (firmware 5.13.1)
//! with no bus attached, and scrubbed. Each test makes the calls that were made when its
//! fixture was recorded. The replay link fails the test if the driver writes anything
//! else, or stops before the end.

use super::format::{Direction, Recording};
use super::replay::ReplayLink;
use super::RecordingLink;
use crate::link::Link;
use crate::{Adapter, CanId, CanTarget, Error, Fault, Protocol, ReadRequest};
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
pub(crate) const FIXTURES: [Fixture; 7] = [
    fixture!("info", info),
    fixture!("probe", probe),
    fixture!("probe-29bit", probe_29bit),
    fixture!("unit", unit),
    fixture!("unit-29bit", unit_29bit),
    fixture!("timing", timing),
    fixture!("reset", reset),
];

const NO_VEHICLE_PROTOCOL: &str = "HS CAN (ISO 15765, 500K/11B)";

fn supported_pids() -> ReadRequest {
    ReadRequest::new(&[0x01, 0x00]).unwrap()
}

/// With no bus attached, the adapter answers a request with `CAN ERROR`.
fn assert_can_error<T: std::fmt::Debug>(result: Result<T, Error>) {
    match result {
        Err(Error::Fault {
            command,
            fault: Fault::CanError,
        }) => assert_eq!(command, "0100"),
        other => panic!("expected a CAN error, got {other:?}"),
    }
}

/// `obdkit-adapter info`.
fn info(adapter: &mut Adapter) {
    let identity = adapter.identity().unwrap();
    assert_eq!(identity.device, "OBDLink EX r2.7.1");
    assert_eq!(identity.firmware, "STN2232 v5.13.1 [2026.07.08]");
    // The scrubber's stand-in for the twelve characters of the serial number.
    assert_eq!(identity.serial, "XXXXXXXXXXXX");
    assert_eq!(adapter.voltage().unwrap(), 0.0);
    assert_eq!(adapter.protocol_description().unwrap(), NO_VEHICLE_PROTOCOL);
}

/// `obdkit-adapter probe`.
fn probe(adapter: &mut Adapter) {
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_can_error(adapter.can_request(&CanTarget::obd_functional(), &supported_pids()));
}

/// `obdkit-adapter run probe-29bit`.
fn probe_29bit(adapter: &mut Adapter) {
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    assert_can_error(adapter.can_request(&CanTarget::obd_functional_29bit(), &supported_pids()));
}

/// `obdkit-adapter run unit`.
fn unit(adapter: &mut Adapter) {
    let engine =
        CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_can_error(adapter.can_request(&engine, &supported_pids()));
    adapter.close_protocol().unwrap();
}

/// `obdkit-adapter run unit-29bit`.
fn unit_29bit(adapter: &mut Adapter) {
    let engine = CanTarget::physical(
        CanId::extended(0x18DA10F1).unwrap(),
        CanId::extended(0x18DAF110).unwrap(),
    )
    .unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    assert_can_error(adapter.can_request(&engine, &supported_pids()));
    adapter.close_protocol().unwrap();
}

/// `obdkit-adapter run timing`.
fn timing(adapter: &mut Adapter) {
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter.set_response_timeout(1000).unwrap();
    adapter.set_adaptive_timing(false).unwrap();
    assert_can_error(adapter.can_request(&CanTarget::obd_functional(), &supported_pids()));
    adapter.set_adaptive_timing(true).unwrap();
    adapter.set_response_timeout(102).unwrap();
    adapter.close_protocol().unwrap();
}

/// `obdkit-adapter run reset`.
fn reset(adapter: &mut Adapter) {
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_eq!(adapter.protocol_description().unwrap(), NO_VEHICLE_PROTOCOL);
    adapter.reinitialise().unwrap();
    // The preset is still selected after the warm reset.
    assert_eq!(adapter.protocol_description().unwrap(), NO_VEHICLE_PROTOCOL);
    assert_eq!(adapter.voltage().unwrap(), 0.0);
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
    for (name, text, calls) in FIXTURES {
        let mut adapter = replay(name, text);
        calls(&mut adapter);
        // Dropping the link checks that the recording was played to its end.
        drop(adapter);
    }
}

#[test]
fn every_fixture_starts_with_an_initialisation_and_a_warm_reset_banner() {
    for (name, text, _) in FIXTURES {
        let recording = Recording::parse(text).unwrap();
        let written: Vec<u8> = recording
            .entries
            .iter()
            .filter(|entry| entry.direction == Direction::Written)
            .flat_map(|entry| entry.bytes.clone())
            .collect();
        let written = String::from_utf8(written).unwrap();
        assert!(
            written.starts_with(" ATI\rATWS\rATE0\r"),
            "{name}: {written:?}"
        );
        let read: Vec<u8> = recording
            .entries
            .iter()
            .filter(|entry| entry.direction == Direction::Read)
            .flat_map(|entry| entry.bytes.clone())
            .collect();
        let read = String::from_utf8(read).unwrap();
        assert!(
            read.contains("\r\rELM327 v1.4b\r\r>ATE0\rOK\r\r>"),
            "{name}"
        );
    }
}

#[test]
fn a_driver_that_writes_something_else_fails_with_both_sides_shown() {
    let (name, text, calls) = fixture("probe");
    // The recording now has headers turned off where the driver turns them on.
    let altered = text.replace("tx \"ATH1\\r\"", "tx \"ATH0\\r\"");
    assert_ne!(altered, text);
    let message = failure(|| calls(&mut replay(name, &altered)));
    for part in [
        "replay of probe, 0.",
        "the driver did not write what was recorded",
        "recorded: \"ATH0\\r\"",
        "written:  \"ATH1\\r\"",
        "the first difference is at byte 3: recorded \"0\", written \"1\"",
        "tx \"ATS0\\r\"",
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
        let other = ReadRequest::new(&[0x01, 0x20]).unwrap();
        let _ = adapter.can_request(&CanTarget::obd_functional(), &other);
    });
    assert!(
        message.contains("recorded: \"0100\\r\"") && message.contains("written:  \"0120\\r\""),
        "{message}"
    );
}

#[test]
fn a_driver_that_stops_early_fails() {
    let (name, text, _) = fixture("info");
    let message = failure(|| {
        let mut adapter = replay(name, text);
        adapter.identity().unwrap();
    });
    assert!(
        message
            .contains("the driver stopped before the end of the recording, with 4 entries to go")
            && message.contains("next, line ")
            && message.contains("tx \"ATRV\\r\""),
        "{message}"
    );
}

#[test]
fn a_recording_that_ends_early_fails() {
    let (name, text, calls) = fixture("info");
    let lines: Vec<&str> = text.lines().collect();
    let shortened = lines[..lines.len() - 2].join("\n");
    let message = failure(|| calls(&mut replay(name, &shortened)));
    assert!(
        message.contains("the driver wrote \"STPRS\\r\" after the end of the recording")
            && message.contains("next: the end of the recording"),
        "{message}"
    );
}

#[test]
fn a_reply_missing_from_the_recording_is_a_timeout_on_the_clock_of_the_replay() {
    let (name, text, _) = fixture("info");
    let reply = text
        .lines()
        .find(|line| line.ends_with("rx \"0.0V\\r\\r>\""))
        .expect("the voltage reply");
    let without = text.replace(&format!("{reply}\n"), "");
    let mut adapter = replay(name, &without);
    adapter.identity().unwrap();
    assert!(matches!(adapter.voltage(), Err(Error::Timeout { .. })));
    // The driver then resynchronises, which is not what the recording has next.
    let message = failure(|| {
        let _ = adapter.protocol_description();
    });
    assert!(
        message.contains("replay of info, 3.5")
            && message.contains("recorded: \"STPRS\\r\"")
            && message.contains("written:  \" \""),
        "{message}"
    );
}

const SMALL: &str = "obdkit-stn recording 1 scrubbed\n\
                     1.000000 tx \"A\"\n\
                     1.000000 tx \"B\\r\"\n\
                     1.500000 rx \"CD\"\n\
                     1.600000 rx \"E\"\n\
                     3.000000 tx \"F\"\n\
                     3.250000 rx \"G\"\n";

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
    assert_eq!(link.read(&mut buf, ms(100)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(100));
    // A write moves the clock to its recorded time.
    link.write_all(b"A").unwrap();
    assert_eq!(passed(&link, started), ms(1000));
    link.write_all(b"B\r").unwrap();
    // The bytes are 500 ms away: a shorter read returns nothing and takes its timeout.
    assert_eq!(link.read(&mut buf, ms(100)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(1100));
    assert_eq!(link.read(&mut buf, ms(399)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(1499));
    // A read that reaches them returns at their time, with the first piece only.
    assert_eq!(link.read(&mut buf, ms(1000)).unwrap(), 2);
    assert_eq!(&buf[..2], b"CD");
    assert_eq!(passed(&link, started), ms(1500));
    assert_eq!(link.read(&mut buf, ms(99)).unwrap(), 0);
    assert_eq!(link.read(&mut buf, ms(1)).unwrap(), 1);
    assert_eq!(&buf[..1], b"E");
    assert_eq!(passed(&link, started), ms(1600));
    // What follows was read after a write, so it is not readable before that write.
    assert_eq!(link.read(&mut buf, ms(5000)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(6600));
    // The clock does not go back to the recorded time of a write.
    link.write_all(b"F").unwrap();
    assert_eq!(passed(&link, started), ms(6600));
    assert_eq!(link.read(&mut buf, Duration::ZERO).unwrap(), 1);
    assert_eq!(&buf[..1], b"G");
    // At the end of the recording there is nothing more to read.
    assert_eq!(link.read(&mut buf, ms(10)).unwrap(), 0);
    assert_eq!(passed(&link, started), ms(6610));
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
    assert_eq!(passed(&link, started), Duration::from_millis(1500));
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
        while link.read(&mut buf, second).unwrap() > 0 {}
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
    // The recorder stamps each entry with the time at which a replay hands it over, so a
    // recording of a replay is the recording that was replayed: same bytes, same pieces,
    // same times.
    for (name, text, calls) in FIXTURES {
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
        assert_eq!(entries(&tape.text()), entries(text), "{name}");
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
    for (name, text, calls) in FIXTURES {
        let link = crate::sim::SimLink::new(simulated_without_a_bus());
        // Every fixture was recorded from an adapter that an earlier run had left with
        // echo off and the 500 kbps preset stored.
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
