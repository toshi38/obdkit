//! Raw CAN sessions, against the simulated adapter.

use crate::link::Link;
use crate::sim::{Ecu, RawAnswers, RawUnit, Sim, SimLink, Traffic, STREAM_BYTE_TIME};
use crate::{
    Adapter, CanId, CanTarget, Error, Fault, Framing, IdFilter, JoinError, Listen, ListenLimits,
    Message, Protocol, RawFrame, RawProtocol, RawSanction, RawSession, ReadRequest, UnitReads,
};
use std::time::Duration;

/// The identifier requests of the framing go out on, and the one the unit answers on.
const REQUEST_ID: u32 = 0x000F_FFFE;
const ANSWER_ID: u32 = 0x0120_0021;
/// The unit address the tests sanction.
const UNIT: u8 = 0x50;
/// A read of a data block, which the unit answers in three frames.
const READ_BLOCK: [u8; 8] = [0xCB, UNIT, 0xB9, 0xFB, 0, 0, 0, 0];
const BLOCK_ANSWER: [[u8; 8]; 3] = [
    [0x8F, UNIT, 0xF9, 0xFB, 0x11, 0x12, 0x13, 0x14],
    [0x09, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27],
    [0x4A, 0x31, 0x32, 0x33, 0x00, 0x00, 0x00, 0x00],
];
/// A read by identifier, which the unit answers in one frame.
const READ_VALUE: [u8; 8] = [0xCD, UNIT, 0xA6, 0x00, 0x7E, 0x01, 0, 0];
const VALUE_ANSWER: [u8; 8] = [0xCE, UNIT, 0xE6, 0x00, 0x7E, 0x03, 0xF2, 0x00];
/// A read of the trouble codes, which nothing answers.
const READ_CODES: [u8; 8] = [0xCB, UNIT, 0xAE, 0x1B, 0, 0, 0, 0];

/// The lines that enter a session under `sanction()`, without the terminator.
const ENTER: [&str; 13] = [
    "STPC",
    "STP 32",
    "STCMM 0",
    "ATCM 00000000",
    "ATCF 00000000",
    "STFAC",
    "STFPA 00000000, 00000000",
    "STM 3",
    "STPC",
    "STFAC",
    "STFPA 01200021, 1FFFFFFF",
    "ATSH 000FFFFE",
    "ATAT0",
];
/// The lines that leave it, when preset 33 was selected before and adaptive timing was
/// on.
const LEAVE: [&str; 5] = ["ATAT1", "STFAC", "ATCRA", "STPC", "STP 33"];
/// The lines that undo an entry that failed before adaptive timing was touched.
const UNDO: [&str; 4] = ["STFAC", "ATCRA", "STPC", "STP 33"];
const SEND_READ_BLOCK: &str = "STPX h:000FFFFE, d:CB50B9FB00000000, t:200";
const SEND_READ_VALUE: &str = "STPX h:000FFFFE, d:CD50A6007E010000, t:200";
/// What a request to the engine writes when its target has to be set up first.
const ENGINE_SETUP_AND_REQUEST: [&str; 7] = [
    "ATSH 7E0",
    "STCAF 0",
    "STFAC",
    "STCFCPC",
    "STFFCA 7E8, 7FF",
    "STCFCPA 7E0, 7E8",
    "STPX h:7E0, d:0100",
];
const ENGINE_ANSWER: [u8; 6] = [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13];
const TEN_SECONDS: Duration = Duration::from_secs(10);

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn extended(raw: u32) -> CanId {
    CanId::extended(raw).unwrap()
}

fn standard(raw: u32) -> CanId {
    CanId::new(raw).unwrap()
}

fn request_id() -> CanId {
    extended(REQUEST_ID)
}

/// Traffic of both identifier lengths for the adapter to hear before a session.
fn traffic() -> Vec<Traffic> {
    vec![
        Traffic::extended(5, 0x0040_0021, &[0x01, 0x02]),
        Traffic::standard(20, 0x123, &[0x01, 0x02, 0x03]),
        Traffic::extended(40, ANSWER_ID, &[]),
    ]
}

/// The unit that speaks the framing: it answers the block read in three frames and the
/// read by identifier in one.
fn unit() -> RawUnit {
    RawUnit::new_29bit(REQUEST_ID, ANSWER_ID)
        .answer(
            &READ_BLOCK,
            &[
                (5, &BLOCK_ANSWER[0]),
                (15, &BLOCK_ANSWER[1]),
                (25, &BLOCK_ANSWER[2]),
            ],
        )
        .answer(&READ_VALUE, &[(5, &VALUE_ANSWER)])
}

/// An adapter on a bus with traffic, a control unit that answers ISO 15765 requests and
/// one that speaks the framing, initialised and with the 500 kbps 11-bit ISO 15765
/// preset selected.
fn on_a_bus(prepare: impl FnOnce(&mut Sim)) -> (SimLink, Adapter) {
    let mut sim = Sim::new();
    sim.bus = Some(vec![
        Ecu::new(0x7E0, 0x7E8).answer(&[0x01, 0x00], &ENGINE_ANSWER)
    ]);
    sim.raw_units = vec![unit()];
    sim.traffic = traffic();
    prepare(&mut sim);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    (link, adapter)
}

fn vehicle() -> (SimLink, Adapter) {
    on_a_bus(|_| {})
}

/// What the tests let a session read from the unit: one block, the first 256
/// identifiers and the trouble codes.
fn unit_reads(address: u8) -> UnitReads {
    UnitReads::of(address)
        .block(0xFB)
        .identifiers(0x0000..=0x00FF)
        .trouble_codes()
}

/// Reads of the framing from one unit, with answers expected from that unit.
fn sanction() -> RawSanction {
    RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
        .reads(request_id(), Framing::VolvoP1, &[unit_reads(UNIT)])
        .unwrap()
        .answers_from(IdFilter::exactly(extended(ANSWER_ID)))
        .unwrap()
}

fn mark(link: &SimLink) -> usize {
    link.0.borrow().log.len()
}

/// The lines the adapter received since `from`, without the terminator.
fn sent(link: &SimLink, from: usize) -> Vec<String> {
    link.0.borrow().log[from..]
        .iter()
        .map(|line| {
            let line = line.trim_start_matches(' ');
            line.strip_suffix("|ATSS")
                .unwrap_or_else(|| panic!("`{line}` was written without the terminator"))
                .to_owned()
        })
        .collect()
}

fn written(link: &SimLink) -> usize {
    link.0.borrow().written.len()
}

/// Everything written to the adapter since `from`, byte for byte.
fn written_since(link: &SimLink, from: usize) -> String {
    String::from_utf8(link.0.borrow().written[from..].to_vec()).unwrap()
}

fn transmitted(link: &SimLink) -> Vec<(u32, Vec<u8>)> {
    link.0.borrow().transmitted.clone()
}

fn lines(parts: &[&[&str]]) -> Vec<String> {
    parts
        .iter()
        .flat_map(|part| part.iter())
        .map(|line| line.to_string())
        .collect()
}

fn ids_and_data(frames: &[RawFrame]) -> Vec<(CanId, Vec<u8>)> {
    frames
        .iter()
        .map(|frame| (frame.id, frame.data.clone()))
        .collect()
}

fn block_answer() -> Vec<(CanId, Vec<u8>)> {
    BLOCK_ANSWER
        .iter()
        .map(|frame| (extended(ANSWER_ID), frame.to_vec()))
        .collect()
}

fn is_fault<T>(result: &Result<T, Error>, expected: Fault) -> bool {
    matches!(result, Err(Error::Fault { fault, .. }) if *fault == expected)
}

fn refused<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::RequestRefused(why)) => why,
        other => panic!("{other:?}"),
    }
}

/// Asks the engine for `01 00` and checks that the request behaves as it does on an
/// adapter that has never been in a raw session: the whole target setup, then the
/// request, one frame on the bus, and the answer. Also that the adapter is no node, has
/// the ISO 15765 preset stored that it had before, its hardware filter is the
/// protocol's again and its adaptive timing is on.
fn assert_reads_as_before(link: &SimLink, adapter: &mut Adapter, case: &str) {
    {
        let sim = link.0.borrow();
        assert!(!sim.is_a_node(), "{case}");
        assert!(!sim.is_monitoring(), "{case}");
        assert_eq!(sim.stored_preset(), Some(33), "{case}");
        assert!(sim.hardware_filter_is_default(), "{case}");
        assert_eq!(sim.adaptive_timing_mode(), 1, "{case}");
        assert_eq!(sim.pass_filter_count(), 0, "{case}");
    }
    let from = mark(link);
    let before = transmitted(link).len();
    let target = CanTarget::physical(standard(0x7E0), standard(0x7E8)).unwrap();
    let answers = adapter
        .can_request(&target, &ReadRequest::new(&[0x01, 0x00]).unwrap())
        .unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(
        answers,
        [Message {
            id: 0x7E8,
            data: ENGINE_ANSWER.to_vec()
        }],
        "{case}"
    );
    assert_eq!(sent(link, from), ENGINE_SETUP_AND_REQUEST, "{case}");
    assert_eq!(
        transmitted(link)[before..],
        [(0x7E0, vec![0x02, 0x01, 0x00, 0, 0, 0, 0, 0])],
        "{case}"
    );
}

/// Checks that the driver writes nothing and refuses everything until it has been
/// initialised again, and that it then reads as before once a protocol is selected.
fn assert_stopped_until_reinitialised(link: &SimLink, adapter: &mut Adapter, case: &str) {
    let before = written(link);
    let target = CanTarget::physical(standard(0x7E0), standard(0x7E8)).unwrap();
    let request = ReadRequest::new(&[0x01, 0x00]).unwrap();
    assert!(
        matches!(
            adapter.can_request(&target, &request),
            Err(Error::AdapterReset)
        ),
        "{case}"
    );
    assert!(
        matches!(adapter.voltage(), Err(Error::AdapterReset)),
        "{case}"
    );
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps29Bit,
        &[IdFilter::exactly(extended(ANSWER_ID))],
    )
    .unwrap();
    assert!(
        matches!(
            adapter.listen(&listen, ListenLimits::new(1, ms(100)).unwrap()),
            Err(Error::AdapterReset)
        ),
        "{case}"
    );
    assert!(
        matches!(
            adapter.raw_session(sanction(), TEN_SECONDS),
            Err(Error::AdapterReset)
        ),
        "{case}"
    );
    assert!(
        matches!(
            adapter.set_protocol(Protocol::HsCan500Kbps),
            Err(Error::AdapterReset)
        ),
        "{case}"
    );
    assert_eq!(written(link), before, "{case}");
    adapter.reinitialise().unwrap();
    let before = written(link);
    assert!(
        matches!(
            adapter.raw_session(sanction(), TEN_SECONDS),
            Err(Error::RequestRefused(_))
        ),
        "{case}"
    );
    assert_eq!(written(link), before, "{case}");
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_reads_as_before(link, adapter, case);
}

// ---- a session from start to end

#[test]
fn a_session_hears_the_bus_sets_the_adapter_up_reads_and_puts_everything_back() {
    let (link, mut adapter) = vehicle();
    let from = mark(&link);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert_eq!(sent(&link, from), ENTER);
    {
        // Nothing has been transmitted and the adapter is not a node: it listened in
        // the mode that does not acknowledge.
        let sim = link.0.borrow();
        assert!(sim.transmitted.is_empty());
        assert!(!sim.is_a_node());
        assert_eq!((sim.node_opened, sim.acknowledged), (0, 0));
        assert_eq!(sim.stored_preset(), Some(32));
        assert_eq!(sim.adaptive_timing_mode(), 0);
        assert_eq!(sim.header_set(), Some(REQUEST_ID));
    }
    let from = mark(&link);
    let answer = session.exchange(request_id(), &READ_BLOCK).unwrap();
    assert_eq!(ids_and_data(&answer), block_answer());
    assert!(answer.iter().all(|frame| frame.at >= ms(25)));
    assert_eq!(sent(&link, from), [SEND_READ_BLOCK]);
    // The frame on the bus is the frame that was given: eight bytes, nothing added.
    assert_eq!(transmitted(&link), [(REQUEST_ID, READ_BLOCK.to_vec())]);
    assert!(link.0.borrow().is_a_node());

    let answer = session.exchange(request_id(), &READ_VALUE).unwrap();
    assert_eq!(
        ids_and_data(&answer),
        [(extended(ANSWER_ID), VALUE_ANSWER.to_vec())]
    );
    // Nothing answers: an empty list, and the session goes on.
    assert_eq!(session.exchange(request_id(), &READ_CODES).unwrap(), []);
    assert_eq!(
        session.exchange(request_id(), &READ_VALUE).unwrap().len(),
        1
    );
    assert!(link.0.borrow().is_a_node());

    let from = mark(&link);
    session.close().unwrap();
    assert_eq!(sent(&link, from), LEAVE);
    assert_eq!(link.0.borrow().node_opened, 1);
    assert_eq!(
        transmitted(&link),
        [
            (REQUEST_ID, READ_BLOCK.to_vec()),
            (REQUEST_ID, READ_VALUE.to_vec()),
            (REQUEST_ID, READ_CODES.to_vec()),
            (REQUEST_ID, READ_VALUE.to_vec()),
        ]
    );
    assert_reads_as_before(&link, &mut adapter, "after a closed session");
    // And again, with a request in between.
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert_eq!(
        session.exchange(request_id(), &READ_VALUE).unwrap().len(),
        1
    );
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "after a second session");
}

#[test]
fn every_line_of_a_session_is_written_with_the_terminator_and_nothing_else_is() {
    let (link, mut adapter) = vehicle();
    let before = written(&link);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    session.exchange(request_id(), &READ_BLOCK).unwrap();
    session.close().unwrap();
    let expected: String = lines(&[&ENTER, &[SEND_READ_BLOCK], &LEAVE])
        .iter()
        .map(|line| format!("{line}|ATSS\r"))
        .collect();
    assert_eq!(written_since(&link, before), expected);
}

#[test]
fn the_medium_speed_preset_and_several_answer_filters_are_written_as_documented() {
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_units.clear());
    adapter.set_protocol(Protocol::MsCan125Kbps).unwrap();
    let sanction = RawSanction::new(RawProtocol::MsCan125Kbps29Bit)
        .reads(
            request_id(),
            Framing::VolvoP1,
            &[unit_reads(0x51), unit_reads(0x54)],
        )
        .unwrap()
        .answers_from(IdFilter::exactly(extended(0x0040_0021)))
        .unwrap()
        .answers_from(IdFilter::masked(extended(0x0120_0000), 0x1FFF_0000).unwrap())
        .unwrap();
    let from = mark(&link);
    let mut session = adapter.raw_session(sanction, ms(1)).unwrap();
    // The unit address of the frame is one of the two the sanction names.
    let read = [0xCB, 0x54, 0xAE, 0x1B, 0, 0, 0, 0];
    assert_eq!(session.exchange(request_id(), &read).unwrap(), []);
    session.close().unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "STPC",
            "STP 52",
            "STCMM 0",
            "ATCM 00000000",
            "ATCF 00000000",
            "STFAC",
            "STFPA 00000000, 00000000",
            "STM 3",
            "STPC",
            "STFAC",
            "STFPA 00400021, 1FFFFFFF",
            "STFPA 01200000, 1FFF0000",
            "ATSH 000FFFFE",
            "ATAT0",
            "STPX h:000FFFFE, d:CB54AE1B00000000, t:200",
            "ATAT1",
            "STFAC",
            "ATCRA",
            "STPC",
            "STP 53",
        ]
    );
    assert_eq!(link.0.borrow().stored_preset(), Some(53));
}

#[test]
fn adaptive_timing_that_was_off_before_the_session_is_off_after_it() {
    let (link, mut adapter) = vehicle();
    adapter.set_adaptive_timing(false).unwrap();
    let from = mark(&link);
    let session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    session.close().unwrap();
    let all = sent(&link, from);
    assert_eq!(
        all[ENTER.len()..],
        ["ATAT0", "STFAC", "ATCRA", "STPC", "STP 33"]
    );
    assert_eq!(link.0.borrow().adaptive_timing_mode(), 0);
    adapter.set_adaptive_timing(true).unwrap();
    assert_reads_as_before(&link, &mut adapter, "adaptive timing off before");
}

// ---- refusals before anything is written

#[test]
fn a_session_is_refused_before_anything_is_written() {
    // No protocol selected.
    let link = SimLink::new(Sim::new());
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    let before = written(&link);
    let why = refused(adapter.raw_session(sanction(), TEN_SECONDS));
    assert!(why.contains("no protocol selected"), "{why}");
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter.close_protocol().unwrap();

    let (link, mut adapter) = vehicle();
    let before_vehicle = written(&link);
    // A sanction that allows nothing, or expects no answers.
    let new = || RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
    let nothing = refused(adapter.raw_session(new(), TEN_SECONDS));
    assert!(
        nothing.contains("no identifier to expect answers"),
        "{nothing}"
    );
    let no_transmit = new()
        .answers_from(IdFilter::exactly(extended(ANSWER_ID)))
        .unwrap();
    let why = refused(adapter.raw_session(no_transmit, TEN_SECONDS));
    assert!(why.contains("allows nothing to be transmitted"), "{why}");
    let no_answers = new()
        .reads(request_id(), Framing::VolvoP1, &[unit_reads(UNIT)])
        .unwrap();
    assert!(refused(adapter.raw_session(no_answers, TEN_SECONDS)).contains("answers"));
    // A time limit of nothing, and one above ten minutes.
    for limit in [Duration::ZERO, ms(600_001), Duration::MAX] {
        let why = refused(adapter.raw_session(sanction(), limit));
        assert!(why.contains("at most 10 minutes"), "{why}");
    }
    assert_eq!(written(&link), before_vehicle);
    // Ten minutes exactly is accepted.
    adapter
        .raw_session(sanction(), Duration::from_secs(600))
        .unwrap()
        .close()
        .unwrap();
    // The protocol is still selected after each refusal.
    assert_reads_as_before(&link, &mut adapter, "after refusals");
    let _ = before;
}

#[test]
fn a_session_is_refused_while_the_adaptive_timing_of_the_adapter_is_not_known() {
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.overrides.push(("ATAT0".into(), vec!["?".into()]));
    });
    assert!(adapter.set_adaptive_timing(false).is_err());
    let before = written(&link);
    let why = refused(adapter.raw_session(sanction(), TEN_SECONDS));
    assert!(why.contains("adaptive timing"), "{why}");
    assert_eq!(written(&link), before);
    link.0.borrow_mut().overrides.clear();
    adapter.set_adaptive_timing(true).unwrap();
    adapter
        .raw_session(sanction(), TEN_SECONDS)
        .unwrap()
        .close()
        .unwrap();
    assert_reads_as_before(&link, &mut adapter, "adaptive timing known again");
}

#[test]
fn a_frame_the_sanction_does_not_cover_is_refused_and_nothing_is_written() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    let before = written(&link);
    let refused_with = |session: &mut RawSession, id: CanId, data: &[u8], expected: &str| {
        let why = refused(session.exchange(id, data));
        assert!(why.contains(expected), "{data:02X?}: {why}");
    };
    // An identifier the sanction does not name, of either length.
    for id in [
        extended(0x000F_FFFF),
        extended(ANSWER_ID),
        extended(0x18DA_10F1),
        standard(0x7E0),
        standard(0x7DF),
    ] {
        refused_with(
            &mut session,
            id,
            &READ_BLOCK,
            "not an identifier the sanction",
        );
    }
    // A unit address the sanction does not name.
    for unit in (0..=0xFFu8).filter(|unit| *unit != UNIT) {
        let frame = [0xCB, unit, 0xB9, 0xFB, 0, 0, 0, 0];
        refused_with(&mut session, request_id(), &frame, "unit address");
    }
    // A frame of another length, and a length marker that does not fit its bytes.
    for length in (0..=12).filter(|length| *length != 8) {
        let mut frame = READ_BLOCK.to_vec();
        frame.resize(length, 0);
        refused_with(&mut session, request_id(), &frame, "bytes");
    }
    for marker in (0..=0xFFu8).filter(|marker| *marker != 0xCB) {
        let mut frame = READ_BLOCK;
        frame[0] = marker;
        let why = refused(session.exchange(request_id(), &frame));
        assert!(
            why.contains("byte 0") || why.contains("padding") || why.contains("service"),
            "{marker:02X}: {why}"
        );
    }
    // Writes, clearing, security access, routines: whatever their parameters.
    for frame in [
        [0xCC, UNIT, 0xB8, 0x0A, 0x01, 0, 0, 0],
        [0xCB, UNIT, 0xAF, 0x11, 0, 0, 0, 0],
        [0xCB, UNIT, 0xA3, 0x01, 0, 0, 0, 0],
        [0xCB, UNIT, 0xB2, 0x01, 0, 0, 0, 0],
        [0xCA, UNIT, 0xA1, 0, 0, 0, 0, 0],
        // Blocks that are not on the read list: an immobiliser block of the public
        // block map, the serial number and the software block.
        [0xCB, UNIT, 0xB9, 0x01, 0, 0, 0, 0],
        [0xCB, UNIT, 0xB9, 0xF8, 0, 0, 0, 0],
        [0xCB, UNIT, 0xB9, 0xF2, 0, 0, 0, 0],
        // Sub-functions of the trouble code service that are not on it, and the one
        // that is with a code behind it.
        [0xCB, UNIT, 0xAE, 0x01, 0, 0, 0, 0],
        [0xCD, UNIT, 0xAE, 0x70, 0xE0, 0x03, 0, 0],
        [0xCD, UNIT, 0xAE, 0x31, 0xE0, 0x03, 0, 0],
    ] {
        refused_with(&mut session, request_id(), &frame, "not on the read list");
    }
    // Reads the framing knows and the sanction does not name for this unit: another
    // block, and an identifier outside the range.
    for frame in [
        [0xCB, UNIT, 0xB9, 0xFC, 0, 0, 0, 0],
        [0xCB, UNIT, 0xB9, 0xF5, 0, 0, 0, 0],
        [0xCB, UNIT, 0xB9, 0xF0, 0, 0, 0, 0],
        // The trouble codes with their status are not named by naming the list.
        [0xCB, UNIT, 0xAE, 0x31, 0, 0, 0, 0],
        [0xCD, UNIT, 0xA6, 0x01, 0x00, 0x01, 0, 0],
        [0xCD, UNIT, 0xA6, 0xFF, 0xFF, 0x01, 0, 0],
    ] {
        refused_with(
            &mut session,
            request_id(),
            &frame,
            "does not name this read",
        );
    }
    // An identifier whose first byte is a service of the framing.
    let service_shaped = [0xCD, UNIT, 0xA6, 0xB8, 0x0A, 0x01, 0, 0];
    refused_with(
        &mut session,
        request_id(),
        &service_shaped,
        "not on the read list",
    );
    assert_eq!(written(&link), before);
    assert!(link.0.borrow().transmitted.is_empty());
    // The session is still good for a read.
    assert_eq!(
        ids_and_data(&session.exchange(request_id(), &READ_BLOCK).unwrap()),
        block_answer()
    );
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "after refused frames");
}

#[test]
fn only_the_three_reading_services_ever_reach_the_adapter() {
    // Every service byte, in each shape a read has: what the adapter transmitted is
    // exactly the frames whose service and parameters are on the list written out here.
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_units.clear());
    let everything = UnitReads::of(UNIT)
        .block(0xF0)
        .block(0xF5)
        .block(0xFB)
        .block(0xFC)
        .identifiers(0x0000..=0x00FF)
        .trouble_codes()
        .trouble_codes_with_status();
    let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
        .reads(request_id(), Framing::VolvoP1, &[everything])
        .unwrap()
        .answers_from(IdFilter::exactly(extended(ANSWER_ID)))
        .unwrap();
    let mut session = adapter.raw_session(sanction, TEN_SECONDS).unwrap();
    let mut expected = Vec::new();
    for service in 0..=0xFFu8 {
        for frame in [
            [0xCA, UNIT, service, 0, 0, 0, 0, 0],
            [0xCB, UNIT, service, 0x1B, 0, 0, 0, 0],
            [0xCB, UNIT, service, 0x31, 0, 0, 0, 0],
            [0xCB, UNIT, service, 0xF0, 0, 0, 0, 0],
            [0xCB, UNIT, service, 0xFB, 0, 0, 0, 0],
            [0xCC, UNIT, service, 0x00, 0x7E, 0, 0, 0],
            [0xCD, UNIT, service, 0x00, 0x7E, 0x01, 0, 0],
        ] {
            let reads = matches!(
                (service, frame[0], frame[3]),
                (0xA6, 0xCD, _) | (0xAE, 0xCB, 0x1B | 0x31) | (0xB9, 0xCB, 0xF0 | 0xFB)
            );
            match session.exchange(request_id(), &frame) {
                Ok(answer) => {
                    assert!(reads && answer.is_empty(), "{frame:02X?}");
                    expected.push((REQUEST_ID, frame.to_vec()));
                }
                Err(Error::RequestRefused(_)) => assert!(!reads, "{frame:02X?}"),
                Err(other) => panic!("{frame:02X?}: {other:?}"),
            }
        }
    }
    assert_eq!(expected.len(), 5);
    assert_eq!(transmitted(&link), expected);
    assert_eq!(link.0.borrow().count("STPX"), 5);
    session.close().unwrap();
}

#[test]
fn every_sub_function_and_every_block_is_sent_only_when_it_is_on_the_read_list() {
    // The two services with a list of their own, over every value of the byte behind
    // the service, under a sanction that names all the framing lets it name.
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_units.clear());
    let everything = UnitReads::of(UNIT)
        .block(0xF0)
        .block(0xF5)
        .block(0xFB)
        .block(0xFC)
        .trouble_codes()
        .trouble_codes_with_status();
    let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
        .reads(request_id(), Framing::VolvoP1, &[everything])
        .unwrap()
        .answers_from(IdFilter::exactly(extended(ANSWER_ID)))
        .unwrap();
    let mut session = adapter.raw_session(sanction, TEN_SECONDS).unwrap();
    let mut sent = Vec::new();
    for parameter in 0..=0xFFu8 {
        for service in [0xAE, 0xB9] {
            let frame = [0xCB, UNIT, service, parameter, 0, 0, 0, 0];
            match session.exchange(request_id(), &frame) {
                Ok(_) => sent.push((service, parameter)),
                Err(Error::RequestRefused(_)) => {}
                Err(other) => panic!("{frame:02X?}: {other:?}"),
            }
        }
    }
    assert_eq!(
        sent,
        [
            (0xAE, 0x1B),
            (0xAE, 0x31),
            (0xB9, 0xF0),
            (0xB9, 0xF5),
            (0xB9, 0xFB),
            (0xB9, 0xFC)
        ]
    );
    assert_eq!(link.0.borrow().count("STPX"), 6);
    session.close().unwrap();
}

#[test]
fn the_frames_of_an_exchange_are_joined_into_the_units_message_or_refused() {
    // The answers the simulated unit gives, through a session, into the framing's
    // rules: three frames of a block and one frame of a value.
    let (_link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    let p1 = Framing::VolvoP1;
    let from = extended(ANSWER_ID);
    let frames = session.exchange(request_id(), &READ_BLOCK).unwrap();
    assert_eq!(frames.len(), 3);
    let message = p1.join_answer(UNIT, from, &frames).unwrap();
    assert_eq!(message.unit(), UNIT);
    assert_eq!(
        message.data(),
        [
            0xF9, 0xFB, 0x11, 0x12, 0x13, 0x14, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x31,
            0x32
        ]
    );
    // The same frames are no message of another unit, of another identifier, or with
    // one of them missing.
    assert_eq!(
        p1.join_answer(0x51, from, &frames),
        Err(JoinError::OtherUnit {
            asked: 0x51,
            named: UNIT
        })
    );
    assert_eq!(
        p1.join_answer(UNIT, extended(0x0120_0005), &frames),
        Err(JoinError::OtherIdentifier { frame: 1 })
    );
    assert_eq!(
        p1.join_answer(UNIT, from, &frames[..2]),
        Err(JoinError::Incomplete { frames: 2 })
    );
    assert_eq!(
        p1.join_answer(UNIT, from, &frames[1..]),
        Err(JoinError::NoStart { marker: 0x09 })
    );
    let value = session.exchange(request_id(), &READ_VALUE).unwrap();
    let message = p1.join_answer(UNIT, from, &value).unwrap();
    assert_eq!(message.data(), [0xE6, 0x00, 0x7E, 0x03, 0xF2]);
    // Nothing heard is no message.
    let nothing = session.exchange(request_id(), &READ_CODES).unwrap();
    assert_eq!(
        p1.join_answer(UNIT, from, &nothing),
        Err(JoinError::NoFrames)
    );
    session.close().unwrap();
}

#[test]
fn an_answer_the_response_window_cuts_off_is_refused_and_not_returned_in_part() {
    // A unit that takes longer than the window of 200 ms for its last frame: the
    // session returns the frames it heard, and they are no whole message.
    let slow = RawUnit::new_29bit(REQUEST_ID, ANSWER_ID).answer(
        &READ_BLOCK,
        &[
            (5, &BLOCK_ANSWER[0]),
            (100, &BLOCK_ANSWER[1]),
            (400, &BLOCK_ANSWER[2]),
        ],
    );
    let (_link, mut adapter) = on_a_bus(|sim| sim.raw_units = vec![slow]);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    let frames = session.exchange(request_id(), &READ_BLOCK).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(
        Framing::VolvoP1.join_answer(UNIT, extended(ANSWER_ID), &frames),
        Err(JoinError::Incomplete { frames: 2 })
    );
    session.close().unwrap();
}

// ---- the bit rate check

#[test]
fn a_bus_on_which_nothing_is_heard_refuses_the_session_and_the_setup_is_undone() {
    let (link, mut adapter) = on_a_bus(|sim| sim.traffic.clear());
    let from = mark(&link);
    let before = written(&link);
    let started = link.now();
    let why = refused(adapter.raw_session(sanction(), TEN_SECONDS));
    assert!(why.contains("no frame was heard on preset 32"), "{why}");
    assert_eq!(sent(&link, from), lines(&[&ENTER[..8], &UNDO]));
    // The host stopped the adapter with one space after half a second.
    assert!(written_since(&link, before).contains("STM 3|ATSS\r STFAC|ATSS\r"));
    assert!(link.now() - started >= ms(500) && link.now() - started < ms(600));
    assert!(link.0.borrow().transmitted.is_empty());
    assert_eq!(link.0.borrow().node_opened, 0);
    assert_reads_as_before(&link, &mut adapter, "a silent bus");
}

#[test]
fn any_whole_frame_of_either_identifier_length_counts_as_hearing_the_bus() {
    let cases: [(&str, Vec<Traffic>); 5] = [
        (
            "one 29-bit frame",
            vec![Traffic::extended(100, 0x0040_0021, &[1])],
        ),
        (
            "one 11-bit frame",
            vec![Traffic::standard(100, 0x123, &[1, 2])],
        ),
        (
            "11-bit frames only",
            vec![
                Traffic::standard(1, 0x123, &[1, 2]),
                Traffic::standard(2, 0x7FF, &[1, 2, 3, 4, 5, 6, 7, 8]),
                Traffic::standard(3, 0x000, &[0, 0]),
                Traffic::standard(4, 0x124, &[1, 2]),
            ],
        ),
        (
            "29-bit frames only",
            vec![
                Traffic::extended(1, 0x1FFF_FFFF, &[]),
                Traffic::extended(2, 0x0000_0000, &[0; 8]),
                Traffic::extended(3, REQUEST_ID, &[0xCB]),
            ],
        ),
        (
            "a frame at the very end of the time",
            vec![Traffic::extended(499, ANSWER_ID, &[])],
        ),
    ];
    for (case, traffic) in cases {
        let (link, mut adapter) = on_a_bus(|sim| sim.traffic = traffic);
        let mut session = adapter
            .raw_session(sanction(), TEN_SECONDS)
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        // The frames heard are not answers and are not returned to anyone.
        assert_eq!(
            ids_and_data(&session.exchange(request_id(), &READ_BLOCK).unwrap()),
            block_answer(),
            "{case}"
        );
        session.close().unwrap();
        assert_eq!(link.0.borrow().acknowledged, 0, "{case}");
        assert_reads_as_before(&link, &mut adapter, case);
    }
}

#[test]
fn a_fault_while_the_bus_is_heard_refuses_the_session() {
    // A frame the adapter cannot read, as on a bus at another bit rate.
    let damaged = Traffic {
        damaged: true,
        ..Traffic::extended(10, 0x0040_0021, &[1, 2])
    };
    let (link, mut adapter) = on_a_bus(|sim| sim.traffic = vec![damaged]);
    let from = mark(&link);
    let result = adapter.raw_session(sanction(), TEN_SECONDS);
    assert!(is_fault(&result, Fault::RxError), "{result:?}");
    drop(result);
    assert_eq!(sent(&link, from), lines(&[&ENTER[..8], &UNDO]));
    assert!(link.0.borrow().transmitted.is_empty());
    assert_reads_as_before(&link, &mut adapter, "a receive error");

    // The adapter's buffer overflows.
    let (link, mut adapter) = on_a_bus(|sim| sim.monitor_buffer = 4);
    let result = adapter.raw_session(sanction(), TEN_SECONDS);
    assert!(is_fault(&result, Fault::BufferFull), "{result:?}");
    drop(result);
    assert!(link.0.borrow().transmitted.is_empty());
    assert_reads_as_before(&link, &mut adapter, "a full buffer");
}

#[test]
fn what_is_heard_must_be_whole_frames_and_end_as_monitoring_ends() {
    type Check = fn(&Error) -> bool;
    let cases: [(&[u8], Check); 6] = [
        // A line that is not a frame.
        (b"HELLO\rSTOPPED\r\r|OK\r\r>", |error| {
            matches!(error, Error::Reassembly(_))
        }),
        (b"0040002120102\r7E82AA\rSTOPPED\r\r|OK\r\r>", |error| {
            matches!(error, Error::Reassembly(_))
        }),
        // No `STOPPED` after the host stopped the adapter, and no `OK` after it.
        (b"0040002120102\r\r|OK\r\r>", |error| {
            matches!(error, Error::UnexpectedReply { .. })
        }),
        (b"0040002120102\rSTOPPED\r\r>", |error| {
            matches!(error, Error::UnexpectedReply { .. })
        }),
        // More frames than were asked for.
        (b"7E80\r7E80\r7E80\r7E80\rSTOPPED\r\r|OK\r\r>", |error| {
            matches!(error, Error::UnexpectedReply { .. })
        }),
        (b"?\r\r>", |error| {
            matches!(
                error,
                Error::Fault {
                    fault: Fault::UnknownCommand,
                    ..
                }
            )
        }),
    ];
    for (reply, check) in cases {
        let case = String::from_utf8_lossy(reply).into_owned();
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.traffic.clear();
            sim.stop_reply = Some(reply.to_vec());
        });
        let error = adapter
            .raw_session(sanction(), TEN_SECONDS)
            .expect_err(&case);
        assert!(check(&error), "{case:?}: {error:?}");
        assert!(link.0.borrow().transmitted.is_empty(), "{case:?}");
        link.0.borrow_mut().stop_reply = None;
        assert_reads_as_before(&link, &mut adapter, &case);
    }
}

#[test]
fn an_adapter_that_does_not_answer_the_stop_is_a_timeout_and_the_setup_is_undone() {
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.traffic.clear();
        sim.stop_reply = Some(Vec::new());
    });
    assert!(matches!(
        adapter.raw_session(sanction(), TEN_SECONDS),
        Err(Error::Timeout { .. })
    ));
    link.0.borrow_mut().stop_reply = None;
    assert!(link.0.borrow().transmitted.is_empty());
    assert_reads_as_before(&link, &mut adapter, "no answer to the stop");
}

// ---- a line of entering or leaving that fails

/// Where the lines of a session that nothing disturbed stand: the number of its first
/// line, and the lines.
fn undisturbed() -> (usize, Vec<String>) {
    let (link, mut adapter) = vehicle();
    let first = link.0.borrow().lines_written();
    let from = mark(&link);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    session.exchange(request_id(), &READ_BLOCK).unwrap();
    session.exchange(request_id(), &READ_VALUE).unwrap();
    session.close().unwrap();
    (first, sent(&link, from))
}

#[test]
fn a_line_of_entering_that_fails_undoes_the_setup_and_the_first_error_is_returned() {
    let (first, all) = undisturbed();
    assert_eq!(
        all,
        lines(&[&ENTER, &[SEND_READ_BLOCK, SEND_READ_VALUE], &LEAVE])
    );
    for (row, line) in ENTER.iter().enumerate() {
        for confirmed in [true, false] {
            let case = format!("row {row} `{line}`, the undoing confirmed: {confirmed}");
            let (link, mut adapter) = on_a_bus(|sim| {
                sim.replace_reply_of_line = Some((first + row, b"?\r\r>".to_vec()));
                if !confirmed {
                    sim.overrides.push(("ATCRA".into(), vec!["?".into()]));
                }
            });
            let from = mark(&link);
            let result = adapter.raw_session(sanction(), TEN_SECONDS);
            assert!(
                is_fault(&result, Fault::UnknownCommand),
                "{case}: {result:?}"
            );
            drop(result);
            // The line that turns adaptive timing off was reached in the last row only,
            // and only then is adaptive timing put back.
            let undo: &[&str] = if row == 12 { &LEAVE } else { &UNDO };
            let undone = if confirmed {
                undo.len()
            } else {
                undo.len() - 2
            };
            // The line whose reply was replaced never reached the adapter's log.
            assert_eq!(
                sent(&link, from),
                lines(&[&ENTER[..row], &undo[..undone]]),
                "{case}"
            );
            assert!(link.0.borrow().transmitted.is_empty(), "{case}");
            assert_eq!(link.0.borrow().node_opened, 0, "{case}");
            if confirmed {
                assert_reads_as_before(&link, &mut adapter, &case);
            } else {
                link.0.borrow_mut().overrides.clear();
                assert_stopped_until_reinitialised(&link, &mut adapter, &case);
            }
        }
    }
}

#[test]
fn a_line_of_leaving_that_is_not_confirmed_stops_the_driver_until_it_is_initialised_again() {
    let (first, all) = undisturbed();
    let leaving = all.len() - LEAVE.len();
    for (row, line) in LEAVE.iter().enumerate() {
        let case = format!("row {row} `{line}`");
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.replace_reply_of_line = Some((first + leaving + row, b"?\r\r>".to_vec()));
        });
        let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
        session.exchange(request_id(), &READ_BLOCK).unwrap();
        session.exchange(request_id(), &READ_VALUE).unwrap();
        let before = written(&link);
        let result = session.close();
        assert!(
            is_fault(&result, Fault::UnknownCommand),
            "{case}: {result:?}"
        );
        // Leaving stopped at the line that was not confirmed.
        let expected: String = LEAVE[..=row]
            .iter()
            .map(|line| format!("{line}|ATSS\r"))
            .collect();
        assert_eq!(written_since(&link, before), expected, "{case}");
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
    }
    // An answer that is not `OK`, and something arriving unasked between the lines.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.overrides.push(("ATCRA".into(), vec!["FINE".into()]));
    });
    let session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert!(matches!(
        session.close(),
        Err(Error::UnexpectedReply { .. })
    ));
    link.0.borrow_mut().overrides.clear();
    assert_stopped_until_reinitialised(&link, &mut adapter, "an answer that is not OK");

    let (link, mut adapter) = on_a_bus(|sim| {
        sim.noise_after = Some(("ATCRA".into(), b"STRAY\r\r>".to_vec()));
    });
    let session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert!(matches!(
        session.close(),
        Err(Error::UnexpectedReply { .. })
    ));
    assert_stopped_until_reinitialised(&link, &mut adapter, "noise while leaving");
}

#[test]
fn something_arriving_unasked_while_the_session_is_set_up_ends_the_entry() {
    for after in ["STP32", "STFPA00000000,00000000", "STFPA01200021,1FFFFFFF"] {
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.noise_after = Some((after.into(), b"STRAY\r\r>".to_vec()));
        });
        let result = adapter.raw_session(sanction(), TEN_SECONDS);
        assert!(
            matches!(result, Err(Error::UnexpectedReply { .. })),
            "{after}: {result:?}"
        );
        drop(result);
        assert!(link.0.borrow().transmitted.is_empty(), "{after}");
        assert_reads_as_before(&link, &mut adapter, after);
    }
    // After the last line of the setup, it is the first frame that is not sent.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.noise_after = Some(("ATAT0".into(), b"STRAY\r\r>".to_vec()));
    });
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert!(matches!(
        session.exchange(request_id(), &READ_BLOCK),
        Err(Error::UnexpectedReply { .. })
    ));
    assert!(link.0.borrow().transmitted.is_empty());
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "noise after the setup");
}

// ---- the time limit, dropping, and what a session leaves behind

#[test]
fn after_its_time_limit_a_session_sends_nothing_and_can_still_be_closed() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter
        .raw_session(sanction(), Duration::from_secs(2))
        .unwrap();
    session.exchange(request_id(), &READ_VALUE).unwrap();
    link.0.borrow_mut().pass(Duration::from_secs(2));
    let before = written(&link);
    for _ in 0..2 {
        let why = refused(session.exchange(request_id(), &READ_VALUE));
        assert!(why.contains("time limit"), "{why}");
    }
    assert_eq!(written(&link), before);
    assert_eq!(transmitted(&link).len(), 1);
    // The session is still open, and the adapter still a node, until it is closed.
    assert!(link.0.borrow().is_a_node());
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "after an expired session");
}

#[test]
fn a_session_that_is_dropped_writes_one_line_and_stops_the_driver() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    session.exchange(request_id(), &READ_VALUE).unwrap();
    assert!(link.0.borrow().is_a_node());
    let before = written(&link);
    drop(session);
    assert_eq!(written_since(&link, before), "STPC|ATSS\r");
    {
        // The adapter stopped acknowledging. The raw preset is still the stored one,
        // and the session's settings are still in place.
        let sim = link.0.borrow();
        assert!(!sim.is_a_node());
        assert_eq!(sim.stored_preset(), Some(32));
        assert_eq!(sim.adaptive_timing_mode(), 0);
    }
    assert_stopped_until_reinitialised(&link, &mut adapter, "a dropped session");

    // Dropped before anything was sent, and dropped by an early return.
    let (link, mut adapter) = vehicle();
    let attempt = |adapter: &mut Adapter| -> Result<(), Error> {
        let mut session = adapter.raw_session(sanction(), TEN_SECONDS)?;
        session.exchange(standard(0x7E0), &READ_VALUE)?;
        session.close()
    };
    let before = written(&link);
    assert!(matches!(
        attempt(&mut adapter),
        Err(Error::RequestRefused(_))
    ));
    let expected: String = ENTER.iter().map(|line| format!("{line}|ATSS\r")).collect();
    assert_eq!(written_since(&link, before), expected + "STPC|ATSS\r");
    assert_stopped_until_reinitialised(&link, &mut adapter, "dropped by an early return");
}

#[test]
fn a_session_dropped_on_an_adapter_that_has_restarted_writes_nothing() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().silent_restart();
    assert!(matches!(
        session.exchange(request_id(), &READ_VALUE),
        Err(Error::AdapterReset)
    ));
    let before = written(&link);
    assert!(matches!(
        session.exchange(request_id(), &READ_VALUE),
        Err(Error::AdapterReset)
    ));
    drop(session);
    assert_eq!(written(&link), before);
    assert!(link.0.borrow().transmitted.is_empty());

    // Closing such a session writes nothing either and says what happened.
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().silent_restart();
    assert!(session.exchange(request_id(), &READ_VALUE).is_err());
    let before = written(&link);
    assert!(matches!(session.close(), Err(Error::AdapterReset)));
    assert_eq!(written(&link), before);
    assert_stopped_until_reinitialised(&link, &mut adapter, "closed after a restart");
}

// ---- answers

/// A session in which the adapter prints `reply` in place of the answer to a frame.
/// Returns what the exchange made of it, after closing the session.
fn answered(reply: &[u8]) -> (Result<Vec<RawFrame>, Error>, SimLink, Adapter) {
    let (link, mut adapter) = on_a_bus(|sim| sim.read_chunk = 512);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().lose_next_command_and_print = Some(reply.to_vec());
    let result = session.exchange(request_id(), &READ_BLOCK);
    if !matches!(result, Err(Error::AdapterReset)) {
        if result.is_err() {
            // After an exchange that failed the session sends nothing more.
            let before = written(&link);
            let why = refused(session.exchange(request_id(), &READ_VALUE));
            assert!(why.contains("earlier exchange"), "{why}");
            assert_eq!(written(&link), before);
        }
        session.close().unwrap();
    } else {
        drop(session);
    }
    (result, link, adapter)
}

#[test]
fn a_reply_is_accepted_only_as_whole_frames_with_the_ok_of_the_terminator() {
    // As the adapter prints an answer in a batch: the frames, an empty line, `|OK`.
    let (result, link, mut adapter) =
        answered(b"012000218CE50F9FB01020304\r0120002131A2B3C\r\r|OK\r\r>");
    assert_eq!(
        ids_and_data(&result.unwrap()),
        [
            (
                extended(ANSWER_ID),
                vec![0xCE, UNIT, 0xF9, 0xFB, 1, 2, 3, 4]
            ),
            (extended(ANSWER_ID), vec![0x1A, 0x2B, 0x3C]),
        ]
    );
    assert_reads_as_before(&link, &mut adapter, "a whole answer");
    let (result, link, mut adapter) = answered(b"NO DATA\r\r|OK\r\r>");
    assert_eq!(result.unwrap(), []);
    assert_reads_as_before(&link, &mut adapter, "no answer");

    type Check = fn(&Error) -> bool;
    let unexpected: Check = |error| matches!(error, Error::UnexpectedReply { .. });
    let reassembly: Check = |error| matches!(error, Error::Reassembly(_));
    let cases: [(&[u8], Check); 14] = [
        // The `OK` of the terminator is missing, after frames and after `NO DATA`.
        (b"012000218CE50F9FB01020304\r\r>", unexpected),
        (b"NO DATA\r\r>", unexpected),
        (b"012000218CE50F9FB01020304\r\r|FINE\r\r>", unexpected),
        (b">", unexpected),
        // Nothing before the prompt, with the `OK`.
        (b"\r\r|OK\r\r>", unexpected),
        // `NO DATA` next to frames.
        (
            b"012000218CE50F9FB01020304\rNO DATA\r\r|OK\r\r>",
            unexpected,
        ),
        // A frame from an identifier the sanction expects no answers from.
        (b"012000228CE50F9FB01020304\r\r|OK\r\r>", unexpected),
        (b"000FFFFE8CB50B9FB00000000\r\r|OK\r\r>", unexpected),
        // A frame with an identifier of the other length.
        (b"7E88CE50F9FB01020304\r\r|OK\r\r>", unexpected),
        // A line that is not a whole frame.
        (b"01200021850F9FB01020304\r\r|OK\r\r>", reassembly),
        (b"012000218CE50F9FB010203\r\r|OK\r\r>", reassembly),
        (b"012000219CE50F9FB0102030405\r\r|OK\r\r>", reassembly),
        (b"01200021 8 CE 50\r\r|OK\r\r>", reassembly),
        (b"HELLO\r\r|OK\r\r>", reassembly),
    ];
    for (reply, check) in cases {
        let case = String::from_utf8_lossy(reply).into_owned();
        let (result, link, mut adapter) = answered(reply);
        let error = result.expect_err(&case);
        assert!(check(&error), "{case:?}: {error:?}");
        assert_reads_as_before(&link, &mut adapter, &case);
    }
}

#[test]
fn a_refusal_with_the_whole_line_echoed_is_a_restart_and_without_it_a_fault() {
    // The whole line echoed and refused: the adapter had restarted, and sent nothing.
    let echoed = format!("{SEND_READ_BLOCK}|ATSS\r?\r\r>");
    let (result, link, mut adapter) = answered(echoed.as_bytes());
    assert!(matches!(result, Err(Error::AdapterReset)));
    assert_stopped_until_reinitialised(&link, &mut adapter, "the whole line echoed");
    // An end of the line echoed.
    let (result, link, mut adapter) = answered(b"0000, t:200|ATSS\r?\r\r>");
    assert!(matches!(result, Err(Error::AdapterReset)));
    assert_stopped_until_reinitialised(&link, &mut adapter, "an end of the line echoed");
    // `?` with no echo: the adapter refused the command.
    let (result, link, mut adapter) = answered(b"?\r\r>");
    assert!(is_fault(&result, Fault::UnknownCommand), "{result:?}");
    assert_reads_as_before(&link, &mut adapter, "a refusal with no echo");
}

#[test]
fn a_fault_message_of_the_adapter_is_that_fault_with_or_without_the_ok() {
    for (reply, fault) in [
        (&b"CAN ERROR\r\r|OK\r\r>"[..], Fault::CanError),
        (b"CAN ERROR\r\r>", Fault::CanError),
        (b"BUS BUSY\r\r>", Fault::BusBusy),
        (b"BUS ERROR\r\r|OK\r\r>", Fault::BusError),
        (
            b"012000218CE50F9FB01020304\rBUFFER FULL\r\r>",
            Fault::BufferFull,
        ),
        (
            b"012000218CE50F9FB01020304<RX ERROR\r\r|OK\r\r>",
            Fault::RxError,
        ),
        (b"HELLO\rBUFFER FULL\r\r|OK\r\r>", Fault::BufferFull),
        (b"NO DATA\rCAN ERROR\r\r|OK\r\r>", Fault::CanError),
        (b"STOPPED\r\r>", Fault::Stopped),
        (b"OUT OF MEMORY\r\r>", Fault::OutOfMemory),
    ] {
        let case = String::from_utf8_lossy(reply).into_owned();
        let (result, link, mut adapter) = answered(reply);
        assert!(is_fault(&result, fault), "{case:?}: {result:?}");
        assert_reads_as_before(&link, &mut adapter, &case);
    }
    // A restart reported in the reply.
    let (result, link, mut adapter) = answered(b"LV RESET\r\r>");
    assert!(matches!(result, Err(Error::AdapterReset)));
    assert_stopped_until_reinitialised(&link, &mut adapter, "LV RESET");
}

#[test]
fn a_frame_the_adapter_lets_through_from_elsewhere_fails_the_exchange() {
    // The adapter's filters let everything through, and other nodes are talking.
    for (case, standard_ids, extended_ids) in [
        ("another 29-bit identifier", false, true),
        ("an 11-bit identifier", true, false),
    ] {
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.ignore_filters = true;
            if standard_ids {
                sim.chatter = vec![(0x123, vec![1, 2, 3])];
            }
            if extended_ids {
                sim.chatter_extended = vec![(0x0040_0021, vec![1, 2, 3])];
            }
        });
        let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
        let result = session.exchange(request_id(), &READ_BLOCK);
        assert!(
            matches!(result, Err(Error::UnexpectedReply { .. })),
            "{case}: {result:?}"
        );
        session.close().unwrap();
        link.0.borrow_mut().ignore_filters = false;
        assert_reads_as_before(&link, &mut adapter, case);
    }
    // With the filters at work, the same traffic is not seen at all.
    let (_, mut adapter) = on_a_bus(|sim| {
        sim.chatter = vec![(0x123, vec![1, 2, 3])];
        sim.chatter_extended = vec![(0x0040_0021, vec![1, 2, 3])];
    });
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert_eq!(
        ids_and_data(&session.exchange(request_id(), &READ_BLOCK).unwrap()),
        block_answer()
    );
    session.close().unwrap();
}

#[test]
fn a_frame_is_not_sent_on_a_line_that_is_not_idle_and_the_session_ends_there() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().inject(b"STRAY\r\r>");
    assert!(matches!(
        session.exchange(request_id(), &READ_BLOCK),
        Err(Error::UnexpectedReply { .. })
    ));
    assert!(link.0.borrow().transmitted.is_empty());
    assert_eq!(link.0.borrow().count("STPX"), 0);
    assert!(refused(session.exchange(request_id(), &READ_BLOCK)).contains("earlier exchange"));
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "a line that was not idle");
}

#[test]
fn an_exchange_that_gets_no_reply_is_a_timeout_and_the_session_can_be_closed() {
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.hang_on = Some("STPXH:000FFFFE,D:CB50B9FB00000000,T:200".into());
    });
    adapter.set_host_timing(ms(100), ms(50), ms(500));
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    let started = link.now();
    assert!(matches!(
        session.exchange(request_id(), &READ_BLOCK),
        Err(Error::Timeout { .. })
    ));
    // The response window of the frame and the slack, after a millisecond spent
    // checking that the line was idle.
    assert_eq!(link.now() - started, ms(251));
    link.0.borrow_mut().hang_on = None;
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "after a timeout");
}

#[test]
fn a_serial_link_that_fails_is_an_io_error_and_stops_the_driver() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().fail_next_write = true;
    assert!(matches!(
        session.exchange(request_id(), &READ_BLOCK),
        Err(Error::Io(_))
    ));
    link.0.borrow_mut().fail_next_write = true;
    assert!(matches!(session.close(), Err(Error::Io(_))));
    assert_stopped_until_reinitialised(&link, &mut adapter, "a failed write");
}

// ---- the response window

#[test]
fn the_response_window_is_fixed_whatever_earlier_answers_taught_the_adapter() {
    // The unit answers in two frames, the second 150 ms after the first.
    let slow = RawUnit::new_29bit(REQUEST_ID, ANSWER_ID).answer(
        &READ_BLOCK,
        &[(5, &BLOCK_ANSWER[0]), (155, &BLOCK_ANSWER[1])],
    );
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_units = vec![slow]);
    // Quick answers first, from which adaptive timing learns a short wait.
    let target = CanTarget::physical(standard(0x7E0), standard(0x7E8)).unwrap();
    for _ in 0..4 {
        adapter
            .can_request(&target, &ReadRequest::new(&[0x01, 0x00]).unwrap())
            .unwrap();
    }
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    let started = link.now();
    let answer = session.exchange(request_id(), &READ_BLOCK).unwrap();
    assert_eq!(
        ids_and_data(&answer),
        [
            (extended(ANSWER_ID), BLOCK_ANSWER[0].to_vec()),
            (extended(ANSWER_ID), BLOCK_ANSWER[1].to_vec()),
        ]
    );
    // The adapter listened for the 200 ms of the line after the last frame.
    assert_eq!(link.now() - started, ms(1 + 155 + 200));
    // Nothing answers: the window is the 200 ms of the line, not the adapter's own
    // response timeout of 102 ms.
    let started = link.now();
    assert_eq!(session.exchange(request_id(), &READ_CODES).unwrap(), []);
    assert_eq!(link.now() - started, ms(1 + 200));
    session.close().unwrap();
    assert_reads_as_before(&link, &mut adapter, "after slow answers");
}

// ---- what CAN formatting might do on a raw preset

#[test]
fn a_pci_byte_added_to_the_frame_cannot_be_seen_by_the_driver() {
    // If the adapter puts a length byte in front of the data on a raw preset, the frame
    // on the bus is not the frame that was sanctioned. Here that makes two frames, and
    // the unit answers neither. The driver sees `NO DATA` and cannot tell this from a
    // unit that is not there.
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_transmit_adds_pci = true);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert_eq!(session.exchange(request_id(), &READ_BLOCK).unwrap(), []);
    session.close().unwrap();
    assert_eq!(
        transmitted(&link),
        [
            (REQUEST_ID, vec![0x08, 0xCB, UNIT, 0xB9, 0xFB, 0, 0, 0]),
            (REQUEST_ID, vec![0x00]),
        ]
    );
}

#[test]
fn answers_the_adapter_ignores_for_their_first_byte_read_as_no_answer() {
    // If the adapter drops frames whose first byte is not a valid ISO 15765 PCI byte,
    // the answers of this framing never arrive, and the driver cannot tell.
    // A later frame of a long answer whose first byte happens to read as a consecutive
    // frame is kept, so such an answer comes back with frames missing. The session
    // cannot see that. Joining can: what is left has no start.
    let continued = [0x21, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27];
    let long = RawUnit::new_29bit(REQUEST_ID, ANSWER_ID)
        .answer(&READ_BLOCK, &[(5, &BLOCK_ANSWER[0]), (15, &continued)])
        .answer(&READ_VALUE, &[(5, &VALUE_ANSWER)]);
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.raw_answers = RawAnswers::InvalidPciIgnored;
        sim.raw_units = vec![long];
    });
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert_eq!(session.exchange(request_id(), &READ_VALUE).unwrap(), []);
    let answer = session.exchange(request_id(), &READ_BLOCK).unwrap();
    assert_eq!(
        ids_and_data(&answer),
        [(extended(ANSWER_ID), continued.to_vec())]
    );
    assert_eq!(
        Framing::VolvoP1.join_answer(UNIT, extended(ANSWER_ID), &answer),
        Err(JoinError::NoStart { marker: 0x21 })
    );
    session.close().unwrap();
    assert_eq!(transmitted(&link).len(), 2);
}

#[test]
fn answers_printed_without_their_first_byte_are_an_error_not_data() {
    // If the adapter leaves the first byte off the line and still prints the frame's
    // length, the length digit does not match the bytes, and the driver refuses.
    let (link, mut adapter) = on_a_bus(|sim| sim.raw_answers = RawAnswers::PciOmitted);
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    assert!(matches!(
        session.exchange(request_id(), &READ_VALUE),
        Err(Error::Reassembly(_))
    ));
    session.close().unwrap();
    link.0.borrow_mut().raw_answers = RawAnswers::AsOnTheBus;
    assert_reads_as_before(&link, &mut adapter, "answers without their first byte");
}

// ---- restarts

/// What a session that nothing disturbed does, as one call a test can cut short. An
/// early return drops the session.
fn whole_session(adapter: &mut Adapter) -> Result<(), Error> {
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS)?;
    session.exchange(request_id(), &READ_BLOCK)?;
    session.exchange(request_id(), &READ_VALUE)?;
    session.close()
}

/// The same session, dropped where it would have been closed: its last line is the one
/// `Drop` writes without reading the reply.
fn dropped_session(adapter: &mut Adapter) -> Result<(), Error> {
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS)?;
    session.exchange(request_id(), &READ_BLOCK)?;
    session.exchange(request_id(), &READ_VALUE)?;
    drop(session);
    Ok(())
}

/// Places a restart at every byte of every line that `run` writes, and returns how
/// many cases that made.
///
/// The adapter restarts as the first byte of a line reaches it and is deaf for the
/// first `lost` bytes, so that it reads the line from there on: all of it, any end of
/// it, the carriage return alone, or nothing. From the second line on its stored preset
/// is the raw one, on which a line of hex digits would be one raw frame. Whatever `run`
/// returns, nothing is transmitted from the restart on, the adapter is no node, and the
/// driver writes nothing more until it is initialised again.
fn sweep_restarts(run: fn(&mut Adapter) -> Result<(), Error>, expected: &[&str]) -> usize {
    let (first, all, whole) = {
        let (link, mut adapter) = vehicle();
        let first = link.0.borrow().lines_written();
        let from = mark(&link);
        run(&mut adapter).unwrap();
        (first, sent(&link, from), transmitted(&link))
    };
    assert_eq!(all, expected);
    let mut cases = 0;
    let mut outcomes = std::collections::BTreeMap::new();
    for (index, line) in all.iter().enumerate() {
        let line = format!("{line}|ATSS");
        // What had been transmitted before this line was written.
        let before = all[..index]
            .iter()
            .filter(|earlier| earlier.starts_with("STPX"))
            .count();
        for lost in 0..=line.len() + 1 {
            let case = format!("`{line}` (line {index}) with {lost} bytes lost");
            let (link, mut adapter) = vehicle();
            link.0.borrow_mut().restart_at =
                Some((first + index, 0, STREAM_BYTE_TIME * lost as u32));
            let result = run(&mut adapter);
            assert!(link.0.borrow().restart_at.is_none(), "{case}");
            let outcome = match &result {
                Err(Error::AdapterReset) => "a restart",
                Err(Error::Fault {
                    fault: Fault::UnknownCommand,
                    ..
                }) => "a refusal with no echo",
                Err(Error::Timeout { .. }) => "no reply",
                // The line a dropped session writes is not read, so nothing is
                // returned for it.
                Ok(()) if index + 1 == all.len() && line == "STPC|ATSS" => "not read",
                other => panic!("{case}: {other:?}"),
            };
            *outcomes.entry(outcome).or_insert(0) += 1;
            assert_eq!(transmitted(&link), whole[..before], "{case}");
            assert!(!link.0.borrow().is_a_node(), "{case}");
            assert_stopped_until_reinitialised(&link, &mut adapter, &case);
            // The initialisation transmitted nothing either.
            assert_eq!(
                transmitted(&link).len(),
                before + 1,
                "{case}: only the request of the check above"
            );
            cases += 1;
        }
    }
    assert!(outcomes.len() >= 3, "{outcomes:?}");
    cases
}

#[test]
fn a_restart_at_any_byte_of_any_line_of_a_session_transmits_nothing() {
    let all = lines(&[&ENTER, &[SEND_READ_BLOCK, SEND_READ_VALUE], &LEAVE]);
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let cases = sweep_restarts(whole_session, &all);
    assert!(cases > 350, "{cases} cases");
}

#[test]
fn a_restart_at_any_byte_of_the_line_a_dropped_session_writes_transmits_nothing() {
    let all = lines(&[&ENTER, &[SEND_READ_BLOCK, SEND_READ_VALUE, "STPC"]]);
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let cases = sweep_restarts(dropped_session, &all);
    assert!(cases > 300, "{cases} cases");
}

#[test]
fn a_restart_with_no_banner_between_any_two_lines_of_a_session_is_seen_in_the_next_line() {
    let (_, all) = undisturbed();
    for after in 1..all.len() {
        let case = format!("a restart after {after} lines");
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().silent_restart_in = Some(after);
        let result = whole_session(&mut adapter);
        assert!(
            matches!(result, Err(Error::AdapterReset)),
            "{case}: {result:?}"
        );
        let sent = all[..after]
            .iter()
            .filter(|line| line.starts_with("STPX"))
            .count();
        assert_eq!(transmitted(&link).len(), sent, "{case}");
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
    }
}

#[test]
fn a_restart_while_the_adapter_listens_for_answers_ends_the_exchange() {
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    link.0.borrow_mut().restart_in_request = Some(ms(10));
    assert!(matches!(
        session.exchange(request_id(), &READ_BLOCK),
        Err(Error::AdapterReset)
    ));
    let before = written(&link);
    drop(session);
    assert_eq!(written(&link), before);
    assert_stopped_until_reinitialised(&link, &mut adapter, "a restart in the window");
}

// ---- the cargo feature `bench`

#[cfg(feature = "bench")]
mod bench {
    use super::*;

    const FRAME_ID: u32 = 0x123;
    const SHORT: [u8; 1] = [0x3E];
    const LONG: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

    fn unclassified() -> RawSanction {
        RawSanction::new(RawProtocol::HsCan500Kbps11Bit)
            .unclassified(standard(FRAME_ID), &[&SHORT, &LONG])
            .unwrap()
            .unclassified(standard(0x124), &[&SHORT])
            .unwrap()
            .answers_from(IdFilter::masked(standard(0x120), 0x7F0).unwrap())
            .unwrap()
    }

    #[test]
    fn listed_frames_are_sent_as_they_are_and_no_other_frame_is() {
        let echo = RawUnit::new_11bit(FRAME_ID, 0x12A).answer(&SHORT, &[(3, &[0x7E, 0x00])]);
        let (link, mut adapter) = on_a_bus(|sim| sim.raw_units = vec![echo]);
        let from = mark(&link);
        let mut session = adapter.raw_session(unclassified(), TEN_SECONDS).unwrap();
        let answer = session.exchange(standard(FRAME_ID), &SHORT).unwrap();
        assert_eq!(ids_and_data(&answer), [(standard(0x12A), vec![0x7E, 0x00])]);
        assert_eq!(session.exchange(standard(FRAME_ID), &LONG).unwrap(), []);
        // The header follows the identifier a frame goes to.
        assert_eq!(session.exchange(standard(0x124), &SHORT).unwrap(), []);
        assert_eq!(session.exchange(standard(0x124), &SHORT).unwrap(), []);
        assert_eq!(
            session.exchange(standard(FRAME_ID), &SHORT).unwrap().len(),
            1
        );
        let before = written(&link);
        for (id, frame) in [
            (standard(FRAME_ID), &[0x3E, 0x00][..]),
            (standard(FRAME_ID), &[0x3F]),
            (standard(FRAME_ID), &LONG[..7]),
            (standard(0x124), &LONG),
            (standard(0x125), &SHORT),
            (extended(FRAME_ID), &SHORT),
        ] {
            assert!(
                matches!(session.exchange(id, frame), Err(Error::RequestRefused(_))),
                "{id} {frame:02X?}"
            );
        }
        assert_eq!(written(&link), before);
        session.close().unwrap();
        assert_eq!(
            sent(&link, from),
            [
                "STPC",
                "STP 31",
                "STCMM 0",
                "ATCM 000",
                "ATCF 000",
                "STFAC",
                "STFPA 000, 000",
                "STM 3",
                "STPC",
                "STFAC",
                "STFPA 120, 7F0",
                "ATSH 123",
                "ATAT0",
                "STPX h:123, d:3E, t:200",
                "STPX h:123, d:0102030405060708, t:200",
                "ATSH 124",
                "STPX h:124, d:3E, t:200",
                "STPX h:124, d:3E, t:200",
                "ATSH 123",
                "STPX h:123, d:3E, t:200",
                "ATAT1",
                "STFAC",
                "ATCRA",
                "STPC",
                "STP 33",
            ]
        );
        // A frame is as long as its data.
        assert_eq!(
            transmitted(&link),
            [
                (FRAME_ID, SHORT.to_vec()),
                (FRAME_ID, LONG.to_vec()),
                (0x124, SHORT.to_vec()),
                (0x124, SHORT.to_vec()),
                (FRAME_ID, SHORT.to_vec()),
            ]
        );
        assert_reads_as_before(&link, &mut adapter, "unclassified frames");
    }

    /// A session that sends on two identifiers, so that the header is written again
    /// between the frames, and is then dropped.
    fn session_on_two_identifiers(adapter: &mut Adapter) -> Result<(), Error> {
        let mut session = adapter.raw_session(unclassified(), TEN_SECONDS)?;
        session.exchange(standard(FRAME_ID), &SHORT)?;
        session.exchange(standard(0x124), &SHORT)?;
        session.exchange(standard(FRAME_ID), &LONG)?;
        drop(session);
        Ok(())
    }

    #[test]
    fn a_restart_at_any_byte_of_a_header_written_between_frames_transmits_nothing() {
        let cases = sweep_restarts(
            session_on_two_identifiers,
            &[
                "STPC",
                "STP 31",
                "STCMM 0",
                "ATCM 000",
                "ATCF 000",
                "STFAC",
                "STFPA 000, 000",
                "STM 3",
                "STPC",
                "STFAC",
                "STFPA 120, 7F0",
                "ATSH 123",
                "ATAT0",
                "STPX h:123, d:3E, t:200",
                "ATSH 124",
                "STPX h:124, d:3E, t:200",
                "ATSH 123",
                "STPX h:123, d:0102030405060708, t:200",
                "STPC",
            ],
        );
        assert!(cases > 250, "{cases} cases");
    }

    #[test]
    fn a_header_that_is_not_confirmed_ends_the_session_before_the_frame_is_sent() {
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.overrides.push(("ATSH124".into(), vec!["?".into()]));
        });
        let mut session = adapter.raw_session(unclassified(), TEN_SECONDS).unwrap();
        let result = session.exchange(standard(0x124), &SHORT);
        assert!(is_fault(&result, Fault::UnknownCommand), "{result:?}");
        assert!(link.0.borrow().transmitted.is_empty());
        assert!(matches!(
            session.exchange(standard(FRAME_ID), &SHORT),
            Err(Error::RequestRefused(_))
        ));
        session.close().unwrap();
        assert_reads_as_before(&link, &mut adapter, "a header that was refused");
    }

    #[test]
    fn a_frame_the_adapter_pads_or_prefixes_is_not_the_frame_that_was_listed() {
        // What the driver would put on a bus if CAN formatting applied to a raw preset.
        // It sees nothing of it.
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.raw_units.clear();
            sim.raw_transmit_pads = true;
        });
        let mut session = adapter.raw_session(unclassified(), TEN_SECONDS).unwrap();
        assert_eq!(session.exchange(standard(FRAME_ID), &SHORT).unwrap(), []);
        link.0.borrow_mut().raw_transmit_adds_pci = true;
        assert_eq!(session.exchange(standard(FRAME_ID), &SHORT).unwrap(), []);
        session.close().unwrap();
        assert_eq!(
            transmitted(&link),
            [
                (FRAME_ID, vec![0x3E, 0, 0, 0, 0, 0, 0, 0]),
                (FRAME_ID, vec![0x01, 0x3E, 0, 0, 0, 0, 0, 0]),
            ]
        );
    }

    #[test]
    fn a_quiet_bus_is_accepted_only_when_the_sanction_says_so() {
        let (link, mut adapter) = on_a_bus(|sim| sim.traffic.clear());
        let why = refused(adapter.raw_session(unclassified(), TEN_SECONDS));
        assert!(why.contains("no frame was heard on preset 31"), "{why}");
        let from = mark(&link);
        let mut session = adapter
            .raw_session(unclassified().on_a_quiet_bus(), TEN_SECONDS)
            .unwrap();
        assert_eq!(sent(&link, from).len(), ENTER.len());
        assert_eq!(session.exchange(standard(FRAME_ID), &SHORT).unwrap(), []);
        session.close().unwrap();
        assert_reads_as_before(&link, &mut adapter, "a quiet bus");

        // A fault while listening still refuses.
        let damaged = Traffic {
            damaged: true,
            ..Traffic::standard(10, 0x123, &[1, 2])
        };
        let (link, mut adapter) = on_a_bus(|sim| sim.traffic = vec![damaged]);
        let result = adapter.raw_session(unclassified().on_a_quiet_bus(), TEN_SECONDS);
        assert!(is_fault(&result, Fault::RxError), "{result:?}");
        drop(result);
        assert_reads_as_before(&link, &mut adapter, "a fault on a quiet bus");
    }

    #[test]
    fn with_no_bus_a_frame_ends_in_the_adapters_can_error() {
        // What the real adapter does with nothing on its plug.
        let link = SimLink::new(Sim::new());
        let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
            .reads(request_id(), Framing::VolvoP1, &[unit_reads(UNIT)])
            .unwrap()
            .answers_from(IdFilter::exactly(extended(ANSWER_ID)))
            .unwrap()
            .on_a_quiet_bus();
        let mut session = adapter.raw_session(sanction, TEN_SECONDS).unwrap();
        let result = session.exchange(request_id(), &READ_BLOCK);
        assert!(is_fault(&result, Fault::CanError), "{result:?}");
        assert!(link.0.borrow().is_a_node());
        session.close().unwrap();
        assert!(!link.0.borrow().is_a_node());
        assert_eq!(link.0.borrow().stored_preset(), Some(33));
    }
}

#[test]
fn a_session_that_is_leaked_stops_the_driver_until_it_is_initialised_again() {
    // `mem::forget` runs no `Drop`: nothing told the adapter to stop taking part in the
    // bus, and nothing put its settings back.
    let (link, mut adapter) = vehicle();
    let mut session = adapter.raw_session(sanction(), TEN_SECONDS).unwrap();
    session.exchange(request_id(), &READ_VALUE).unwrap();
    std::mem::forget(session);
    assert!(link.0.borrow().is_a_node());
    assert_stopped_until_reinitialised(&link, &mut adapter, "a leaked session");
    // The same for a session leaked before it sent anything.
    let (link, mut adapter) = vehicle();
    std::mem::forget(adapter.raw_session(sanction(), TEN_SECONDS).unwrap());
    assert_stopped_until_reinitialised(&link, &mut adapter, "leaked at once");
}
