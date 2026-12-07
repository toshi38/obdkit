//! Listening on a raw CAN preset, against the simulated adapter.

use crate::link::Link;
use crate::sim::{Ecu, Sim, SimLink, Traffic};
use crate::{
    Adapter, CanId, CanTarget, Capture, Ended, Error, Fault, Flow, IdBits, IdFilter, Listen,
    ListenLimits, Message, Protocol, RawFrame, RawProtocol, ReadRequest, Receiver, Unconfirmed,
    WhyUnconfirmed,
};
use std::time::Duration;

/// The 29-bit identifier the tests listen for.
const HEARD: u32 = 0x0120_0021;
/// The lines that set the adapter up for `heard()`, without the terminator.
const ENTER: [&str; 7] = [
    "STPC",
    "STP 32",
    "STCMM 0",
    "ATCM 00000000",
    "ATCF 00000000",
    "STFAC",
    "STFPA 01200021, 1FFFFFFF",
];
/// The lines that undo it, when preset 33 was selected before.
const LEAVE: [&str; 4] = ["STFAC", "ATCRA", "STPC", "STP 33"];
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

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn extended(raw: u32) -> CanId {
    CanId::extended(raw).unwrap()
}

fn standard(raw: u32) -> CanId {
    CanId::new(raw).unwrap()
}

/// An adapter on a bus with one control unit that answers requests, initialised and
/// with the 500 kbps 11-bit ISO 15765 preset selected.
fn on_a_bus(prepare: impl FnOnce(&mut Sim)) -> (SimLink, Adapter) {
    let mut sim = Sim::new();
    sim.bus = Some(vec![
        Ecu::new(0x7E0, 0x7E8).answer(&[0x01, 0x00], &ENGINE_ANSWER)
    ]);
    prepare(&mut sim);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    (link, adapter)
}

/// The same with these frames on the bus while the adapter monitors.
fn hearing(traffic: Vec<Traffic>) -> (SimLink, Adapter) {
    on_a_bus(|sim| sim.traffic = traffic)
}

fn heard() -> Listen {
    Listen::new(
        RawProtocol::HsCan500Kbps29Bit,
        &[IdFilter::exactly(extended(HEARD))],
    )
    .unwrap()
}

fn limits(frames: u16, milliseconds: u64) -> ListenLimits {
    ListenLimits::new(frames, ms(milliseconds)).unwrap()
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

fn lines(parts: &[&[&str]]) -> Vec<String> {
    parts
        .iter()
        .flat_map(|part| part.iter())
        .map(|line| line.to_string())
        .collect()
}

/// Asks the engine for `01 00` and checks that the request behaves as it does on an
/// adapter that has never listened: the whole target setup, then the request, one frame
/// on the bus, and the answer.
fn assert_reads_as_before(link: &SimLink, adapter: &mut Adapter, case: &str) {
    // The adapter is not monitoring, has the ISO 15765 preset stored that it had before,
    // and its hardware filter is the protocol's again.
    assert!(!link.0.borrow().is_monitoring(), "{case}");
    assert_eq!(link.0.borrow().stored_preset(), Some(33), "{case}");
    assert!(link.0.borrow().hardware_filter_is_default(), "{case}");
    let from = mark(link);
    let transmitted = link.0.borrow().transmitted.len();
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
        link.0.borrow().transmitted[transmitted..],
        [(0x7E0, vec![0x02, 0x01, 0x00, 0, 0, 0, 0, 0])],
        "{case}"
    );
}

/// Checks that the driver writes nothing and refuses everything until it has been
/// initialised again, and that a request then needs a protocol to be selected first.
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
    assert!(
        matches!(
            adapter.listen(&heard(), limits(1, 100)),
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
            adapter.can_request(&target, &request),
            Err(Error::RequestRefused(_))
        ),
        "{case}"
    );
    assert_eq!(written(link), before, "{case}");
    let from = mark(link);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_eq!(sent(link, from), ["STP 33"], "{case}");
    assert_reads_as_before(link, adapter, case);
}

fn frame(raw: u32, data: &[u8]) -> (CanId, Vec<u8>) {
    (extended(raw), data.to_vec())
}

fn ids_and_data(capture: &Capture) -> Vec<(CanId, Vec<u8>)> {
    capture
        .frames
        .iter()
        .map(|frame| (frame.id, frame.data.clone()))
        .collect()
}

// ---- what a capture is

#[test]
fn listening_sets_the_adapter_up_monitors_and_puts_everything_back() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[0x11, 0x22]),
        Traffic::extended(20, 0x0120_0022, &[0x33]),
        Traffic::extended(30, HEARD, &[]),
        Traffic::extended(40, HEARD, &[1, 2, 3, 4, 5, 6, 7, 8]),
        Traffic::extended(50, HEARD, &[0x99]),
    ]);
    let from = mark(&link);
    let bytes = written(&link);
    let started = link.now();
    let capture = adapter.listen(&heard(), limits(3, 1000)).unwrap();
    assert_eq!(capture.ended, Ended::FrameLimit);
    assert_eq!(
        ids_and_data(&capture),
        [
            frame(HEARD, &[0x11, 0x22]),
            frame(HEARD, &[]),
            frame(HEARD, &[1, 2, 3, 4, 5, 6, 7, 8]),
        ]
    );
    // Each frame has the time its line was read, counted from the monitoring line.
    let at: Vec<Duration> = capture.frames.iter().map(|frame| frame.at).collect();
    assert!(at[0] >= ms(10) && at[0] < ms(20), "{at:?}");
    assert!(at[1] >= ms(30) && at[1] < ms(40), "{at:?}");
    assert!(at[2] >= ms(40) && at[2] < ms(50), "{at:?}");
    // The adapter ended by itself after the third frame: the time was not waited out.
    assert!(link.now() - started < ms(100));
    assert_eq!(sent(&link, from), lines(&[&ENTER, &["STM 3"], &LEAVE]));
    // Every byte written: lines with the terminator, and no character to stop with.
    let expected: String = lines(&[&ENTER, &["STM 3"], &LEAVE])
        .iter()
        .map(|line| format!("{line}|ATSS\r"))
        .collect();
    assert_eq!(written_since(&link, bytes), expected);
    assert_eq!(link.0.borrow().interrupted, 0);
    // Nothing was sent on the bus and nothing was acknowledged.
    assert!(link.0.borrow().transmitted.is_empty());
    assert_eq!(link.0.borrow().acknowledged, 0);
    assert_reads_as_before(&link, &mut adapter, "after a capture");
}

#[test]
fn the_host_stops_the_adapter_with_one_space_when_the_time_is_up() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(90, HEARD, &[2]),
        Traffic::extended(150, HEARD, &[3]),
    ]);
    let from = mark(&link);
    let bytes = written(&link);
    let started = link.now();
    let capture = adapter.listen(&heard(), limits(100, 100)).unwrap();
    assert_eq!(capture.ended, Ended::TimeLimit);
    assert_eq!(
        ids_and_data(&capture),
        [frame(HEARD, &[1]), frame(HEARD, &[2])]
    );
    assert_eq!(sent(&link, from), lines(&[&ENTER, &["STM 100"], &LEAVE]));
    // One space after the monitoring line, and nothing else that is not a line.
    let all = written_since(&link, bytes);
    assert!(
        all.contains("STM 100|ATSS\r STFAC|ATSS\rATCRA|ATSS\r"),
        "{all:?}"
    );
    assert_eq!(
        all.replace("STM 100|ATSS\r ", "STM 100|ATSS\r"),
        lines(&[&ENTER, &["STM 100"], &LEAVE])
            .iter()
            .map(|line| format!("{line}|ATSS\r"))
            .collect::<String>()
    );
    assert_eq!(link.0.borrow().interrupted, 1);
    let took = link.now() - started;
    assert!(took >= ms(100) && took < ms(200), "{took:?}");
    assert!(link.0.borrow().transmitted.is_empty());
    assert_reads_as_before(&link, &mut adapter, "after a capture that was stopped");
}

#[test]
fn a_quiet_bus_is_an_empty_capture() {
    // No bus at all, as on the bench, and a bus where nothing passes the filter.
    type Arrange = fn(&mut Sim);
    let cases: [(&str, Arrange); 2] = [
        ("no bus", |sim| sim.bus = None),
        ("nothing passes", |sim| {
            sim.traffic = (0..20)
                .map(|index| Traffic::extended(index * 5, 0x0120_0022, &[index as u8]))
                .collect()
        }),
    ];
    for (case, prepare) in cases {
        let (link, mut adapter) = on_a_bus(prepare);
        let started = link.now();
        let capture = adapter.listen(&heard(), limits(5, 500)).unwrap();
        assert_eq!(
            capture,
            Capture {
                frames: Vec::new(),
                ended: Ended::TimeLimit
            },
            "{case}"
        );
        let took = link.now() - started;
        assert!(took >= ms(500) && took < ms(600), "{case}: {took:?}");
        assert_eq!(link.0.borrow().interrupted, 1, "{case}");
        assert!(link.0.borrow().transmitted.is_empty(), "{case}");
    }
}

#[test]
fn the_count_reached_at_the_moment_the_host_gives_up_is_still_a_whole_capture() {
    // The adapter prints the frame that ends the capture just before the time is up,
    // and its output takes a few milliseconds to arrive. The host writes its space in
    // between, to an adapter that is back at its prompt.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.traffic = vec![Traffic::extended(95, HEARD, &[7])];
        sim.reply_delay = ms(4);
    });
    let from = mark(&link);
    let bytes = written(&link);
    let capture = adapter.listen(&heard(), limits(1, 100)).unwrap();
    assert_eq!(capture.ended, Ended::FrameLimit);
    assert_eq!(ids_and_data(&capture), [frame(HEARD, &[7])]);
    // The space was written, stopped nothing, and the line after it was read whole.
    assert!(written_since(&link, bytes).contains("STM 1|ATSS\r STFAC|ATSS\r"));
    assert_eq!(link.0.borrow().interrupted, 0);
    assert_eq!(sent(&link, from), lines(&[&ENTER, &["STM 1"], &LEAVE]));
    link.0.borrow_mut().reply_delay = Duration::ZERO;
    assert_reads_as_before(
        &link,
        &mut adapter,
        "after the space reached an idle prompt",
    );
}

#[test]
fn every_preset_and_every_filter_is_written_as_documented() {
    let cases = [
        (RawProtocol::HsCan500Kbps11Bit, "STP 31", IdBits::Eleven),
        (RawProtocol::HsCan500Kbps29Bit, "STP 32", IdBits::TwentyNine),
        (RawProtocol::MsCan125Kbps11Bit, "STP 51", IdBits::Eleven),
        (RawProtocol::MsCan125Kbps29Bit, "STP 52", IdBits::TwentyNine),
    ];
    for (protocol, preset, bits) in cases {
        let (filters, expected, open): (Vec<IdFilter>, Vec<&str>, &str) = match bits {
            IdBits::Eleven => (
                vec![
                    IdFilter::exactly(standard(0x7E8)),
                    IdFilter::masked(standard(0x120), 0x7F0).unwrap(),
                    IdFilter::everything(IdBits::Eleven),
                ],
                vec!["STFPA 7E8, 7FF", "STFPA 120, 7F0", "STFPA 000, 000"],
                "000",
            ),
            IdBits::TwentyNine => (
                vec![
                    IdFilter::exactly(extended(0x18DA_F110)),
                    IdFilter::masked(extended(0x0120_0000), 0x1FFF_0000).unwrap(),
                    IdFilter::everything(IdBits::TwentyNine),
                ],
                vec![
                    "STFPA 18DAF110, 1FFFFFFF",
                    "STFPA 01200000, 1FFF0000",
                    "STFPA 00000000, 00000000",
                ],
                "00000000",
            ),
        };
        let (link, mut adapter) = on_a_bus(|_| {});
        let from = mark(&link);
        let listen = Listen::new(protocol, &filters).unwrap();
        adapter.listen(&listen, limits(9, 100)).unwrap();
        let mut all = vec![
            "STPC".to_string(),
            preset.to_string(),
            "STCMM 0".to_string(),
            format!("ATCM {open}"),
            format!("ATCF {open}"),
            "STFAC".to_string(),
        ];
        all.extend(expected.iter().map(|line| line.to_string()));
        all.push("STM 9".to_string());
        all.extend(LEAVE.iter().map(|line| line.to_string()));
        assert_eq!(sent(&link, from), all, "{protocol:?}");
    }
    // Eight filters, and the largest count.
    let (link, mut adapter) = on_a_bus(|_| {});
    let filters: Vec<IdFilter> = (0..8)
        .map(|index| IdFilter::exactly(extended(HEARD + index)))
        .collect();
    let listen = Listen::new(RawProtocol::HsCan500Kbps29Bit, &filters).unwrap();
    let from = mark(&link);
    adapter.listen(&listen, limits(32_767, 100)).unwrap();
    let all = sent(&link, from);
    assert_eq!(
        all.iter().filter(|line| line.starts_with("STFPA ")).count(),
        8
    );
    assert!(all.contains(&"STM 32767".to_string()));
}

#[test]
fn an_11_bit_capture_reads_three_digit_identifiers() {
    let (link, mut adapter) = hearing(vec![
        Traffic::standard(5, 0x7E8, &[0x03, 0x41, 0x0C, 0x00]),
        Traffic::standard(6, 0x7E9, &[0x01]),
        Traffic::standard(7, 0x123, &[]),
    ]);
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps11Bit,
        &[
            IdFilter::masked(standard(0x7E8), 0x7F8).unwrap(),
            IdFilter::exactly(standard(0x123)),
        ],
    )
    .unwrap();
    let capture = adapter.listen(&listen, limits(3, 100)).unwrap();
    assert_eq!(capture.ended, Ended::FrameLimit);
    assert_eq!(
        ids_and_data(&capture),
        [
            (standard(0x7E8), vec![0x03, 0x41, 0x0C, 0x00]),
            (standard(0x7E9), vec![0x01]),
            (standard(0x123), vec![]),
        ]
    );
    assert_reads_as_before(&link, &mut adapter, "after an 11-bit capture");
}

#[test]
fn the_adapter_does_not_acknowledge_even_if_its_default_is_to() {
    // The monitoring mode after a reset is a programmable parameter. The driver sets
    // it, so an adapter whose default is to acknowledge stays silent.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.default_monitor_mode = 1;
        sim.traffic = (0..10)
            .map(|index| Traffic::extended(index * 5, HEARD, &[index as u8]))
            .collect();
    });
    // A request first, which opens the bus.
    assert_reads_as_before(&link, &mut adapter, "before");
    let transmitted = link.0.borrow().transmitted.len();
    let capture = adapter.listen(&heard(), limits(100, 100)).unwrap();
    assert_eq!(capture.frames.len(), 10);
    assert_eq!(link.0.borrow().acknowledged, 0);
    assert_eq!(link.0.borrow().transmitted.len(), transmitted);
}

#[test]
fn the_protocol_selected_before_is_selected_again_and_is_the_stored_one() {
    // A 29-bit ISO 15765 protocol.
    let (link, mut adapter) = on_a_bus(|_| {});
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    let from = mark(&link);
    adapter.listen(&heard(), limits(1, 100)).unwrap();
    assert_eq!(sent(&link, from).last().unwrap(), "STP 34");
    assert_eq!(
        adapter.protocol_description().unwrap(),
        "HS CAN (ISO 15765, 500K/29B)"
    );

    assert_eq!(link.0.borrow().stored_preset(), Some(34));
}

#[test]
fn listening_is_refused_until_a_protocol_is_selected() {
    // With no protocol selected there is nothing to select again on leaving, and the
    // adapter would keep the raw preset as its stored one. So nothing is written.
    let mut sim = Sim::new();
    sim.bus = Some(vec![
        Ecu::new(0x7E0, 0x7E8).answer(&[0x01, 0x00], &ENGINE_ANSWER)
    ]);
    sim.traffic = vec![Traffic::extended(5, HEARD, &[1])];
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    assert_eq!(link.0.borrow().stored_preset(), None);
    let refuse = |adapter: &mut Adapter, case: &str| {
        let stored = link.0.borrow().stored_preset();
        let before = written(&link);
        match adapter.listen(&heard(), limits(1, 100)) {
            Err(Error::RequestRefused(why)) => {
                assert!(why.contains("no protocol selected"), "{case}: {why}")
            }
            other => panic!("{case}: {other:?}"),
        }
        assert_eq!(written(&link), before, "{case}");
        assert_eq!(link.0.borrow().stored_preset(), stored, "{case}");
        assert!(!link.0.borrow().is_monitoring(), "{case}");
    };
    refuse(&mut adapter, "after opening");
    // After a second initialisation, which forgets the protocol.
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter.reinitialise().unwrap();
    assert_eq!(link.0.borrow().stored_preset(), Some(33));
    refuse(&mut adapter, "after initialising again");
    // After a protocol that the adapter refused.
    link.0
        .borrow_mut()
        .overrides
        .push(("STP33".into(), vec!["?".into()]));
    assert!(adapter.set_protocol(Protocol::HsCan500Kbps).is_err());
    refuse(&mut adapter, "after a refused protocol");
    link.0.borrow_mut().overrides.clear();
    // With one selected it listens, and the stored preset is that one afterwards.
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let capture = adapter.listen(&heard(), limits(1, 100)).unwrap();
    assert_eq!(ids_and_data(&capture), [frame(HEARD, &[1])]);
    assert_reads_as_before(&link, &mut adapter, "after selecting a protocol");
}

#[test]
fn the_raw_preset_is_the_stored_one_only_while_the_adapter_listens() {
    // `STP` stores its preset, so a restart during the call comes back on the raw one.
    let (link, mut adapter) = on_a_bus(|sim| sim.restart_in_request = Some(ms(50)));
    assert_eq!(link.0.borrow().stored_preset(), Some(33));
    assert!(matches!(
        adapter.listen(&heard(), limits(10, 100)),
        Err(Error::AdapterReset)
    ));
    assert_eq!(link.0.borrow().stored_preset(), Some(32));
    // Initialising again does not change it. Selecting a protocol does.
    adapter.reinitialise().unwrap();
    assert_eq!(link.0.borrow().stored_preset(), Some(32));
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_reads_as_before(&link, &mut adapter, "after a restart while listening");
}

#[test]
fn leaving_puts_the_hardware_filter_back_even_if_the_adapter_did_not_reset_it() {
    // The manual: selecting a preset overwrites a hardware filter the user set. So the
    // last line of leaving restores it by itself, and a request reads as before even
    // from an adapter that answered `OK` to `ATCRA` and did nothing.
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
    link.0
        .borrow_mut()
        .overrides
        .push(("ATCRA".into(), vec!["OK".into()]));
    adapter.listen(&heard(), limits(1, 100)).unwrap();
    assert_reads_as_before(&link, &mut adapter, "after a reset that did nothing");
}

#[test]
fn a_space_that_the_adapter_loses_ends_in_a_timeout_with_the_adapter_stopped() {
    // The adapter is not yet monitoring when the space arrives, discards it, and then
    // monitors. The host sees no prompt for two seconds. The resynchronisation before
    // the first line of leaving stops the adapter, and every line after is confirmed.
    let (link, mut adapter) = on_a_bus(|sim| sim.monitor_turnaround = ms(150));
    let from = mark(&link);
    let error = adapter.listen(&heard(), limits(10, 100)).unwrap_err();
    assert!(matches!(error, Error::Timeout { .. }), "{error:?}");
    assert_eq!(link.0.borrow().interrupted, 1);
    assert_eq!(
        sent(&link, from),
        lines(&[&ENTER, &["STM 10", "ATI"], &LEAVE])
    );
    assert_reads_as_before(&link, &mut adapter, "after a space that was lost");

    // The same with frames arriving all the while: the resynchronisation waits for a
    // quiet line, gives up, and stops the adapter all the same.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.monitor_turnaround = ms(150);
        sim.traffic = (0..2000)
            .map(|index| Traffic::extended(index * 5, HEARD, &[index as u8]))
            .collect();
    });
    let error = adapter.listen(&heard(), limits(30_000, 100)).unwrap_err();
    assert!(matches!(error, Error::Timeout { .. }), "{error:?}");
    assert_reads_as_before(
        &link,
        &mut adapter,
        "after a space that was lost on a busy bus",
    );
}

/// An adapter that a program left monitoring when it died: initialised as the driver
/// does it, set up to listen on preset 32, and told to monitor.
fn left_monitoring(traffic: Vec<Traffic>) -> SimLink {
    let mut sim = Sim::new();
    sim.bus = Some(vec![
        Ecu::new(0x7E0, 0x7E8).answer(&[0x01, 0x00], &ENGINE_ANSWER)
    ]);
    sim.traffic = traffic;
    let mut link = SimLink::new(sim);
    let mut type_line = |line: &str| {
        link.write_all(format!("{line}\r").as_bytes()).unwrap();
        let mut reply = Vec::new();
        let mut chunk = [0u8; 64];
        while !reply.contains(&b'>') {
            let count = link.read(&mut chunk, ms(100)).unwrap();
            assert!(count > 0, "`{line}` was not answered");
            reply.extend_from_slice(&chunk[..count]);
        }
    };
    for line in ["ATWS", "STBC 1"] {
        type_line(line);
    }
    for line in [
        "ATE0",
        "ATS0",
        "ATH1",
        "ATD1",
        "STP 33",
        "STPC",
        "STP 32",
        "STCMM 0",
        "ATCM 00000000",
        "ATCF 00000000",
        "STFAC",
        "STFPA 01200021, 1FFFFFFF",
    ] {
        type_line(&format!("{line}|ATSS"));
    }
    link.write_all(b"STM 32767|ATSS\r").unwrap();
    link.0.borrow_mut().pass(ms(500));
    assert!(link.0.borrow().is_monitoring());
    link
}

#[test]
fn an_adapter_left_monitoring_by_a_program_that_died_is_stopped_when_it_is_opened() {
    let busy: Vec<Traffic> = (0..10_000)
        .map(|index| Traffic::extended(index * 5, HEARD, &[index as u8]))
        .collect();
    for (case, traffic) in [("a quiet bus", Vec::new()), ("a busy bus", busy)] {
        let link = left_monitoring(traffic);
        let mut adapter = Adapter::with_link(Box::new(link.clone()))
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        assert!(!link.0.borrow().is_monitoring(), "{case}");
        assert_eq!(link.0.borrow().interrupted, 1, "{case}");
        assert!(link.0.borrow().transmitted.is_empty(), "{case}");
        assert_eq!(link.0.borrow().acknowledged, 0, "{case}");
        // The reset of the initialisation put the hardware filter back. The adapter
        // still has the raw preset stored, and no request goes out until a protocol
        // has been selected.
        assert!(link.0.borrow().hardware_filter_is_default(), "{case}");
        assert_eq!(link.0.borrow().stored_preset(), Some(32), "{case}");
        let before = written(&link);
        let target = CanTarget::physical(standard(0x7E0), standard(0x7E8)).unwrap();
        assert!(
            matches!(
                adapter.can_request(&target, &ReadRequest::new(&[0x01, 0x00]).unwrap()),
                Err(Error::RequestRefused(_))
            ),
            "{case}"
        );
        assert_eq!(written(&link), before, "{case}");
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        assert_reads_as_before(&link, &mut adapter, case);
    }
}

#[test]
fn listening_twice_and_between_requests_leaves_no_trace() {
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
    assert_reads_as_before(&link, &mut adapter, "first");
    for round in 0..3 {
        let capture = adapter.listen(&heard(), limits(1, 100)).unwrap();
        assert_eq!(ids_and_data(&capture), [frame(HEARD, &[1])], "{round}");
        assert_reads_as_before(&link, &mut adapter, "between captures");
    }
    // Only the four requests were ever on the bus.
    assert_eq!(link.0.borrow().transmitted.len(), 4);
}

// ---- what is refused, and what the adapter is like afterwards

/// A listen that must fail without disturbing the adapter: the error, and the lines.
fn failing(
    prepare: impl FnOnce(&mut Sim),
    frames: u16,
    milliseconds: u64,
) -> (SimLink, Adapter, Error, Vec<String>) {
    let (link, mut adapter) = on_a_bus(prepare);
    let from = mark(&link);
    let error = adapter
        .listen(&heard(), limits(frames, milliseconds))
        .expect_err("the capture must fail");
    let written = sent(&link, from);
    (link, adapter, error, written)
}

fn is_fault(error: &Error, expected: Fault) -> bool {
    matches!(error, Error::Fault { fault, .. } if *fault == expected)
}

/// Frames 0.1 ms apart, which the serial line cannot carry away.
fn burst() -> Vec<Traffic> {
    (0..200)
        .map(|index| Traffic {
            at: Duration::from_micros(5000 + index * 100),
            ..Traffic::extended(0, HEARD, &[index as u8; 8])
        })
        .collect()
}

#[test]
fn a_full_buffer_is_an_error_with_no_frames_whatever_the_adapter_does_after_it() {
    type Arrange = fn(&mut Sim);
    let cases: [(&str, Arrange, usize); 3] = [
        ("the adapter ends its line", |_| {}, 0),
        (
            "the adapter goes on with its line",
            |sim| sim.errors_end_a_batch = false,
            0,
        ),
        (
            "the adapter goes on monitoring",
            |sim| sim.buffer_full_ends_monitoring = false,
            1,
        ),
    ];
    for (case, arrange, stops) in cases {
        let started = std::cell::Cell::new(None);
        let (link, mut adapter, error, written) = failing(
            |sim| {
                sim.traffic = burst();
                sim.monitor_buffer = 200;
                arrange(sim);
                started.set(Some(sim.now()));
            },
            5000,
            60_000,
        );
        assert!(is_fault(&error, Fault::BufferFull), "{case}: {error:?}");
        // The adapter was not listened to for the rest of the minute.
        assert!(link.now() - started.get().unwrap() < ms(3000), "{case}");
        assert_eq!(link.0.borrow().interrupted, stops, "{case}");
        // The setup was undone, and the adapter is used as before.
        assert_eq!(written, lines(&[&ENTER, &["STM 5000"], &LEAVE]), "{case}");
        assert_reads_as_before(&link, &mut adapter, case);
    }
}

#[test]
fn a_receive_error_is_an_error_and_brings_the_stop_forward() {
    let (link, mut adapter, error, written) = failing(
        |sim| {
            sim.traffic = vec![
                Traffic::extended(10, HEARD, &[1]),
                Traffic {
                    damaged: true,
                    ..Traffic::extended(20, HEARD, &[2])
                },
                Traffic::extended(30, HEARD, &[3]),
            ]
        },
        100,
        60_000,
    );
    assert!(is_fault(&error, Fault::RxError), "{error:?}");
    assert_eq!(link.0.borrow().interrupted, 1);
    assert_eq!(written, lines(&[&ENTER, &["STM 100"], &LEAVE]));
    assert_reads_as_before(&link, &mut adapter, "after a receive error");
}

#[test]
fn a_filter_the_adapter_has_no_room_for_ends_the_call_before_it_monitors() {
    let (link, mut adapter) = on_a_bus(|sim| sim.pass_filter_room = 2);
    let filters: Vec<IdFilter> = (0..3)
        .map(|index| IdFilter::exactly(extended(HEARD + index)))
        .collect();
    let listen = Listen::new(RawProtocol::HsCan500Kbps29Bit, &filters).unwrap();
    let from = mark(&link);
    let error = adapter.listen(&listen, limits(1, 100)).unwrap_err();
    assert!(is_fault(&error, Fault::OutOfMemory), "{error:?}");
    let written = sent(&link, from);
    assert!(!written.iter().any(|line| line.starts_with("STM")));
    assert!(written.ends_with(&LEAVE.map(String::from)), "{written:?}");
    assert_reads_as_before(&link, &mut adapter, "after out of memory");
}

#[test]
fn a_line_of_the_setup_that_is_refused_ends_the_call_before_it_monitors() {
    for (index, line) in ENTER.iter().enumerate() {
        for answer in ["?", "FINE", "NO DATA"] {
            let case = format!("`{line}` answered `{answer}`");
            let name: String = line.chars().filter(|c| *c != ' ').collect();
            let (link, mut adapter) = on_a_bus(|_| {});
            // Only the line of the setup: `STPC` and `STFAC` are also written on leaving.
            link.0
                .borrow_mut()
                .overrides
                .push((name, vec![answer.to_string()]));
            let from = mark(&link);
            let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
            let written = sent(&link, from);
            assert_eq!(written[..=index], ENTER[..=index], "{case}");
            assert!(
                !written.iter().any(|line| line.starts_with("STM")),
                "{case}"
            );
            match answer {
                "?" => assert!(is_fault(&error, Fault::UnknownCommand), "{case}: {error:?}"),
                "NO DATA" => assert!(is_fault(&error, Fault::NoData), "{case}: {error:?}"),
                _ => assert!(
                    matches!(error, Error::UnexpectedReply { .. }),
                    "{case}: {error:?}"
                ),
            }
            // `STPC` and `STFAC` are refused again on leaving, so the driver does not
            // know what state the adapter is in, and stops. The others leave cleanly.
            link.0.borrow_mut().overrides.clear();
            if ["STPC", "STFAC"].contains(line) {
                assert_stopped_until_reinitialised(&link, &mut adapter, &case);
            } else {
                assert!(written.ends_with(&LEAVE.map(String::from)), "{case}");
                assert_reads_as_before(&link, &mut adapter, &case);
            }
        }
    }
}

#[test]
fn a_line_of_leaving_that_is_not_confirmed_stops_the_driver_until_it_is_initialised_again() {
    // `ATCRA` and `STP 33` are written only on leaving.
    for (name, line) in [("ATCRA", "ATCRA"), ("STP33", "STP 33")] {
        for answer in ["?", "FINE"] {
            let case = format!("`{line}` answered `{answer}`");
            let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
            link.0
                .borrow_mut()
                .overrides
                .push((name.to_string(), vec![answer.to_string()]));
            let from = mark(&link);
            let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
            // The capture was whole, and is still not returned.
            match answer {
                "?" => assert!(is_fault(&error, Fault::UnknownCommand), "{case}: {error:?}"),
                _ => assert!(
                    matches!(error, Error::UnexpectedReply { .. }),
                    "{case}: {error:?}"
                ),
            }
            assert_eq!(sent(&link, from).last().unwrap(), line, "{case}");
            link.0.borrow_mut().overrides.clear();
            assert_stopped_until_reinitialised(&link, &mut adapter, &case);
        }
    }
    // A line of leaving that is never answered.
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
    link.0.borrow_mut().hang_on = Some("ATCRA".into());
    let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
    assert!(matches!(error, Error::Timeout { .. }), "{error:?}");
    link.0.borrow_mut().hang_on = None;
    assert_stopped_until_reinitialised(&link, &mut adapter, "ATCRA never answered");
}

#[test]
fn something_arriving_unasked_while_the_setup_is_undone_stops_the_driver() {
    // Every line of leaving is answered `OK`, but the adapter printed something of its
    // own between two of them, so the lines before it are not taken as done.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.read_chunk = 512;
        sim.traffic = vec![Traffic::extended(5, HEARD, &[1])];
        sim.noise_after = Some(("ATCRA".into(), b"STRAY\r\r>".to_vec()));
    });
    let from = mark(&link);
    let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
    match &error {
        Error::UnexpectedReply { reply, .. } => {
            assert!(reply.reveal().contains("stay idle"), "{reply}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sent(&link, from),
        lines(&[&ENTER, &["STM 1"], &LEAVE[..2], &["ATI"], &LEAVE[2..]])
    );
    assert_stopped_until_reinitialised(&link, &mut adapter, "noise while leaving");

    // Something after the prompt of the monitoring line itself comes before the first
    // line of leaving: the driver resynchronises, and every line after that is done.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.read_chunk = 512;
        sim.traffic = vec![Traffic::extended(5, HEARD, &[1])];
        sim.noise_after = Some(("STM1".into(), b"STRAY\r\r>".to_vec()));
    });
    let from = mark(&link);
    let capture = adapter.listen(&heard(), limits(1, 100)).unwrap();
    assert_eq!(ids_and_data(&capture), [frame(HEARD, &[1])]);
    assert_eq!(
        sent(&link, from),
        lines(&[&ENTER, &["STM 1", "ATI"], &LEAVE])
    );
    assert_reads_as_before(&link, &mut adapter, "noise after the monitoring line");
}

#[test]
fn the_first_error_is_the_one_returned_when_leaving_fails_as_well() {
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.traffic = burst();
        sim.monitor_buffer = 200;
        sim.overrides.push(("ATCRA".into(), vec!["?".into()]));
    });
    let error = adapter.listen(&heard(), limits(5000, 1000)).unwrap_err();
    assert!(is_fault(&error, Fault::BufferFull), "{error:?}");
    link.0.borrow_mut().overrides.clear();
    assert_stopped_until_reinitialised(&link, &mut adapter, "buffer full, then a refusal");
}

/// What the adapter prints in answer to the monitoring line, in place of monitoring.
fn printing(lines: &[&str]) -> impl FnOnce(&mut Sim) {
    let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    move |sim: &mut Sim| sim.overrides.push(("STM3".into(), lines))
}

#[test]
fn a_frame_the_call_did_not_ask_for_fails_the_capture() {
    // A frame that no filter accepts, from an adapter that passes everything.
    let (link, mut adapter, error, _) = failing(
        |sim| {
            sim.ignore_filters = true;
            sim.traffic = vec![
                Traffic::extended(5, HEARD, &[1]),
                Traffic::extended(6, 0x0120_0022, &[2]),
            ];
        },
        2,
        100,
    );
    match &error {
        Error::UnexpectedReply { reply, .. } => {
            assert!(reply.reveal().contains("01200022") && reply.reveal().contains("no filter"))
        }
        other => panic!("{other:?}"),
    }
    assert_reads_as_before(&link, &mut adapter, "after a frame outside the filters");

    // A frame with an 11-bit identifier whose bytes fit the 29-bit filter: the adapter
    // compares bytes, so it lets 120 with data 00 21 through.
    let (link, mut adapter, error, _) = failing(
        |sim| {
            sim.traffic = vec![
                Traffic::extended(5, HEARD, &[1]),
                Traffic::standard(6, 0x120, &[0x00, 0x21, 0xFF]),
            ]
        },
        5,
        100,
    );
    match &error {
        Error::UnexpectedReply { reply, .. } => {
            assert!(
                reply
                    .reveal()
                    .contains("which reads as a frame with an identifier of the other length"),
                "{reply}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert_reads_as_before(&link, &mut adapter, "after a frame of the other length");

    // The same the other way round: a 29-bit frame that fits an 11-bit filter.
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, 0x07E8_1234, &[1])]);
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps11Bit,
        &[IdFilter::exactly(standard(0x7E8))],
    )
    .unwrap();
    match adapter.listen(&listen, limits(5, 100)).unwrap_err() {
        Error::UnexpectedReply { reply, .. } => {
            assert!(
                reply.reveal().contains(
                    "which reads as a frame with an identifier of the \
                     other length (29-bit)"
                ),
                "{reply}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert_reads_as_before(
        &link,
        &mut adapter,
        "after a 29-bit frame on an 11-bit listen",
    );
}

#[test]
fn a_line_that_is_not_a_whole_frame_fails_the_capture() {
    for bad in [
        // Characters lost from the data, from the identifier, and a whole line glued on.
        "012000212AA",
        "0120002AABB",
        "012000212AABB012000212AABB",
        // Not hex, a length digit above 8, spaces.
        "0120002X2AABB",
        "01200021900112233445566778",
        "01 20 00 21 2 AA BB",
        "OK",
    ] {
        let (link, mut adapter, error, _) =
            failing(printing(&["012000212AABB", bad, "012000210"]), 3, 100);
        assert!(matches!(error, Error::Reassembly(_)), "{bad}: {error:?}");
        assert_reads_as_before(&link, &mut adapter, bad);
    }
    // An adapter that does not print the length digit gives errors, not frames.
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1, 2])]);
    link.0
        .borrow_mut()
        .overrides
        .push(("ATD1".into(), vec!["OK".into()]));
    adapter.reinitialise().unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
    assert!(matches!(error, Error::Reassembly(_)), "{error:?}");
}

#[test]
fn an_end_the_call_cannot_have_had_fails_the_capture() {
    // The adapter ends by itself with fewer frames than asked for, or with none.
    for printed in [&["012000212AABB"][..], &[]] {
        let (link, mut adapter, error, _) = failing(printing(printed), 3, 100);
        match &error {
            Error::UnexpectedReply { reply, .. } => {
                assert!(reply.reveal().contains("by itself"), "{reply}")
            }
            other => panic!("{other:?}"),
        }
        assert_reads_as_before(&link, &mut adapter, "ended early");
    }
    // More frames than asked for.
    let four = ["012000210"; 4];
    let (link, mut adapter, error, _) = failing(printing(&four), 3, 100);
    assert!(matches!(error, Error::UnexpectedReply { .. }), "{error:?}");
    assert_reads_as_before(&link, &mut adapter, "too many frames");
    // `STOPPED` though the host stopped nothing.
    let (link, mut adapter, error, _) = failing(printing(&["012000210", "STOPPED"]), 3, 100);
    assert!(matches!(error, Error::UnexpectedReply { .. }), "{error:?}");
    assert_reads_as_before(&link, &mut adapter, "stopped by nobody");
}

#[test]
fn a_stop_that_is_not_confirmed_is_an_error_not_a_capture() {
    let cases: [(&str, &[u8]); 6] = [
        // `STOPPED` and the prompt, without the `OK` that proves the line went on.
        ("no OK", b"STOPPED\r\r>"),
        // The `OK` without `STOPPED`: the adapter was not monitoring.
        ("no STOPPED", b"\r\r|OK\r\r>"),
        ("a prompt alone", b">"),
        ("something else in place of OK", b"STOPPED\r\r|FINE\r\r>"),
        ("a second answer", b"STOPPED\r\r|OK\r\r|OK\r\r>"),
        ("a separator inside a line", b"STOPPED|OK\r\r>"),
    ];
    for (case, reply) in cases {
        let (link, mut adapter, error, written) = failing(
            |sim| {
                sim.traffic = vec![Traffic::extended(5, HEARD, &[1])];
                sim.stop_reply = Some(reply.to_vec());
            },
            10,
            100,
        );
        assert!(
            matches!(error, Error::UnexpectedReply { .. }),
            "{case}: {error:?}"
        );
        // The adapter answered every line of leaving, after a resynchronisation where
        // the reply could not be taken for the line's own, so it is known to be as it
        // was.
        assert!(
            written.starts_with(&lines(&[&ENTER, &["STM 10"]])),
            "{case}"
        );
        assert!(written.ends_with(&LEAVE.map(String::from)), "{case}");
        assert_reads_as_before(&link, &mut adapter, case);
    }
    // The setting that makes a stopped adapter drop the rest of its line.
    let (link, mut adapter, error, _) = failing(|sim| sim.stopping_ends_the_batch = true, 10, 100);
    assert!(matches!(error, Error::UnexpectedReply { .. }), "{error:?}");
    assert_reads_as_before(&link, &mut adapter, "a stopped adapter that drops its line");
}

#[test]
fn an_adapter_that_does_not_answer_the_stop_is_a_timeout_after_two_seconds() {
    let started = std::cell::Cell::new(None);
    let (link, mut adapter, error, _) = failing(
        |sim| {
            sim.stop_reply = Some(Vec::new());
            started.set(Some(sim.now()));
        },
        10,
        500,
    );
    assert!(matches!(error, Error::Timeout { .. }), "{error:?}");
    let took = link.now() - started.get().unwrap();
    assert!(took >= ms(2500) && took < ms(3500), "{took:?}");
    assert_reads_as_before(&link, &mut adapter, "after a stop that was not answered");
}

#[test]
fn the_adapter_is_not_told_to_monitor_on_a_line_that_is_not_idle() {
    // Something arrives unprompted after the last line of the setup.
    let (link, mut adapter, error, written) = failing(
        |sim| {
            sim.read_chunk = 512;
            sim.noise_after_every = Some(("STFPA01200021,1FFFFFFF".into(), b"STRAY\r\r>".to_vec()));
        },
        10,
        100,
    );
    assert!(matches!(error, Error::UnexpectedReply { .. }), "{error:?}");
    assert!(!written.iter().any(|line| line.starts_with("STM")));
    link.0.borrow_mut().noise_after_every = None;
    assert_reads_as_before(&link, &mut adapter, "after noise before monitoring");

    // Something arrives in the middle of the setup: the lines before it cannot be
    // trusted, so the adapter is not told to monitor on them.
    let (link, mut adapter, error, written) = failing(
        |sim| {
            sim.read_chunk = 512;
            sim.noise_after_every = Some(("STCMM0".into(), b"STRAY\r\r>".to_vec()));
        },
        10,
        100,
    );
    match &error {
        Error::UnexpectedReply { reply, .. } => {
            assert!(reply.reveal().contains("stay idle"), "{reply}")
        }
        other => panic!("{other:?}"),
    }
    assert!(!written.iter().any(|line| line.starts_with("STM")));
    link.0.borrow_mut().noise_after_every = None;
    assert_reads_as_before(&link, &mut adapter, "after noise during the setup");
}

#[test]
fn a_serial_link_that_fails_is_an_io_error_and_stops_the_driver() {
    let (link, mut adapter) = on_a_bus(|_| {});
    link.0.borrow_mut().fail_next_write = true;
    let error = adapter.listen(&heard(), limits(1, 100)).unwrap_err();
    assert!(matches!(error, Error::Io(_)), "{error:?}");
    // The first line of leaving went through, and the adapter answered all of them.
    assert_reads_as_before(&link, &mut adapter, "after a failed write");
}

// ---- restarts

#[test]
fn a_restart_while_the_adapter_monitors_ends_the_call_and_nothing_more_is_written() {
    // With the low voltage banner, before the first frame, between frames, after the
    // last one, and at the moment the time is up, when the banner is still arriving as
    // the host is about to write its space.
    for after in [1, 15, 60, 99, 100] {
        let case = format!("a restart {after} ms into the monitoring");
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.traffic = vec![
                Traffic::extended(10, HEARD, &[1]),
                Traffic::extended(20, HEARD, &[2]),
            ];
            sim.restart_in_request = Some(ms(after));
        });
        let bytes = written(&link);
        let error = adapter.listen(&heard(), limits(10, 100)).unwrap_err();
        assert!(matches!(error, Error::AdapterReset), "{case}: {error:?}");
        // Nothing after the monitoring line: no space, no line of leaving.
        assert!(
            written_since(&link, bytes).ends_with("STM 10|ATSS\r"),
            "{case}"
        );
        assert!(link.0.borrow().transmitted.is_empty(), "{case}");
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
        assert_eq!(link.0.borrow().transmitted.len(), 1, "{case}");
    }
}

#[test]
fn a_restart_with_no_banner_while_the_adapter_monitors_is_seen_when_it_is_stopped() {
    // The adapter restarts without a word as the space that is to stop it arrives. It
    // prints no `STOPPED`, and the line that follows comes back echoed.
    let (link, mut adapter) = hearing(vec![Traffic::extended(10, HEARD, &[1])]);
    let stop = link.0.borrow().lines_written() + ENTER.len() + 1;
    link.0.borrow_mut().restart_at = Some((stop, 0, Duration::ZERO));
    let from = mark(&link);
    let error = adapter.listen(&heard(), limits(10, 100)).unwrap_err();
    assert!(matches!(error, Error::AdapterReset), "{error:?}");
    assert!(link.0.borrow().restart_at.is_none());
    // After two seconds without a prompt the driver asked the adapter to identify
    // itself, and stopped at the echo. No line of leaving was written.
    assert_eq!(sent(&link, from), lines(&[&ENTER, &["STM 10", "ATI"]]));
    assert!(link.0.borrow().transmitted.is_empty());
    assert_stopped_until_reinitialised(&link, &mut adapter, "a silent restart");
}

#[test]
fn a_restart_between_any_two_lines_of_a_listen_is_seen_in_the_next_line() {
    let (link, mut adapter) = on_a_bus(|_| {});
    let from = mark(&link);
    adapter.listen(&heard(), limits(10, 100)).unwrap();
    let count = sent(&link, from).len();
    assert_eq!(count, ENTER.len() + 1 + LEAVE.len());
    for answered in 1..count {
        let case = format!("a restart after {answered} lines");
        let (link, mut adapter) = on_a_bus(|_| {});
        link.0.borrow_mut().silent_restart_in = Some(answered);
        let error = adapter.listen(&heard(), limits(10, 100)).unwrap_err();
        assert!(matches!(error, Error::AdapterReset), "{case}: {error:?}");
        assert!(link.0.borrow().transmitted.is_empty(), "{case}");
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
    }
    // After the last line the capture is whole, and the next call sees the restart.
    let (link, mut adapter) = on_a_bus(|_| {});
    link.0.borrow_mut().silent_restart_in = Some(count);
    adapter.listen(&heard(), limits(10, 100)).unwrap();
    assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    assert_stopped_until_reinitialised(&link, &mut adapter, "a restart after the last line");
}

#[test]
fn an_adapter_that_has_restarted_is_not_written_to() {
    let (link, mut adapter) = on_a_bus(|_| {});
    link.0
        .borrow_mut()
        .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
    let before = written(&link);
    assert!(matches!(
        adapter.listen(&heard(), limits(1, 100)),
        Err(Error::AdapterReset)
    ));
    assert_eq!(written(&link), before);
    assert_stopped_until_reinitialised(&link, &mut adapter, "a restart before the call");
}

#[test]
fn a_capture_holds_the_frames_as_values_a_caller_can_compare() {
    let (_, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[0xAB])]);
    let capture = adapter.listen(&heard(), limits(1, 100)).unwrap();
    let RawFrame { id, data, at } = capture.frames[0].clone();
    assert_eq!((id, data), frame(HEARD, &[0xAB]));
    assert!(at >= ms(5) && at < ms(50));
    assert!(heard() == heard() && limits(1, 100) == limits(1, 100));
}

// ---- frames handed over as they arrive

/// A receiver that notes each frame with the time on the simulated adapter's clock at
/// which it was handed over, and asks to stop when told to.
struct Kept {
    link: SimLink,
    started: std::time::Instant,
    frames: Vec<(Duration, RawFrame)>,
    pauses: usize,
    /// Answer `Stop` to the frame with this number, counted from 1, and to every one
    /// after it.
    stop_at_frame: Option<usize>,
    /// Answer `Stop` to every pause from this time on, counted from the start.
    stop_at: Option<Duration>,
    /// Pull the cable a millisecond after the frame with this number is handed over.
    pull_cable_at_frame: Option<usize>,
}

impl Kept {
    fn new(link: &SimLink) -> Kept {
        Kept {
            link: link.clone(),
            started: link.now(),
            frames: Vec::new(),
            pauses: 0,
            stop_at_frame: None,
            stop_at: None,
            pull_cable_at_frame: None,
        }
    }

    fn data(&self) -> Vec<Vec<u8>> {
        self.frames
            .iter()
            .map(|(_, frame)| frame.data.clone())
            .collect()
    }

    fn handed_at(&self) -> Vec<Duration> {
        self.frames.iter().map(|(at, _)| *at).collect()
    }
}

impl Receiver for Kept {
    fn frame(&mut self, frame: RawFrame) -> Flow {
        self.frames.push((self.link.now() - self.started, frame));
        if self.pull_cable_at_frame == Some(self.frames.len()) {
            let pulled = self.link.now() + ms(1);
            self.link.0.borrow_mut().cable_pulled_at = Some(pulled);
        }
        match self.stop_at_frame {
            Some(at) if self.frames.len() >= at => Flow::Stop,
            _ => Flow::Continue,
        }
    }

    fn pause(&mut self) -> Flow {
        self.pauses += 1;
        match self.stop_at {
            Some(at) if self.link.now() - self.started >= at => Flow::Stop,
            _ => Flow::Continue,
        }
    }
}

/// Listens for `heard()` with `limits(frames, milliseconds)`, handing frames to a `Kept`
/// that `arrange` sets up.
fn streamed(
    link: &SimLink,
    adapter: &mut Adapter,
    frames: u16,
    milliseconds: u64,
    arrange: impl FnOnce(&mut Kept),
) -> (Kept, Result<Ended, Unconfirmed>) {
    let mut kept = Kept::new(link);
    arrange(&mut kept);
    let result = adapter.listen_with(&heard(), limits(frames, milliseconds), &mut kept);
    (kept, result)
}

fn why(result: &Result<Ended, Unconfirmed>) -> WhyUnconfirmed {
    match result {
        Err(unconfirmed) => unconfirmed.why,
        Ok(ended) => panic!("confirmed, ended by {ended:?}"),
    }
}

#[test]
fn each_frame_is_handed_over_as_its_line_is_read_and_in_order() {
    let traffic = vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(15, 0x0120_0022, &[0xEE]),
        Traffic::extended(200, HEARD, &[2]),
        Traffic::extended(400, HEARD, &[3]),
        Traffic::extended(401, HEARD, &[4]),
    ];
    let (link, mut adapter) = hearing(traffic.clone());
    let bytes = written(&link);
    let (kept, result) = streamed(&link, &mut adapter, 100, 600, |_| {});
    assert_eq!(result.unwrap(), Ended::TimeLimit);
    assert_eq!(kept.data(), [[1], [2], [3], [4]]);
    // Each frame was in the receiver's hands within a few milliseconds of being on the
    // bus, long before the listen ended: the times it was handed over are as far apart
    // as the frames were on the bus, and the time the driver gives each is when it was
    // read.
    let at = kept.handed_at();
    let monitoring = at[0] - kept.frames[0].1.at;
    for ((handed, (_, frame)), on_the_bus) in at.iter().zip(&kept.frames).zip([10, 200, 400, 401]) {
        assert_eq!(*handed - monitoring, frame.at, "{at:?}");
        assert!(
            frame.at >= ms(on_the_bus) && frame.at < ms(on_the_bus + 5),
            "{at:?}"
        );
    }
    assert!(link.now() - kept.started - at[3] > ms(150), "{at:?}");
    // The receiver was asked between reads all along, at least every 50 ms.
    assert!(kept.pauses >= 600 / 50, "{}", kept.pauses);
    // The same lines and the same space as a listen that keeps everything to the end.
    let streamed_bytes = written_since(&link, bytes);
    let (link, mut adapter) = hearing(traffic);
    let bytes = written(&link);
    let capture = adapter.listen(&heard(), limits(100, 600)).unwrap();
    assert_eq!(written_since(&link, bytes), streamed_bytes);
    assert_eq!(
        capture.frames,
        kept.frames
            .iter()
            .map(|(_, frame)| frame.clone())
            .collect::<Vec<_>>()
    );
    assert_reads_as_before(&link, &mut adapter, "after a listen that kept everything");
}

#[test]
fn a_frame_limit_reached_is_confirmed_with_every_frame_handed_over() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(20, HEARD, &[2]),
        Traffic::extended(30, HEARD, &[3]),
    ]);
    let (kept, result) = streamed(&link, &mut adapter, 2, 1000, |_| {});
    assert_eq!(result.unwrap(), Ended::FrameLimit);
    assert_eq!(kept.data(), [[1], [2]]);
    assert_eq!(link.0.borrow().interrupted, 0);
    assert_reads_as_before(&link, &mut adapter, "after a frame limit");
}

#[test]
fn the_caller_ends_a_listen_early_with_the_one_space_and_leaves_as_always() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(20, HEARD, &[2]),
        Traffic::extended(5000, HEARD, &[3]),
    ]);
    let from = mark(&link);
    let bytes = written(&link);
    let started = link.now();
    let (kept, result) = streamed(&link, &mut adapter, 100, 60_000, |kept| {
        kept.stop_at_frame = Some(2)
    });
    assert_eq!(result.unwrap(), Ended::Caller);
    assert_eq!(kept.data(), [[1], [2]]);
    // Stopped within a read or two of the second frame, not at the minute.
    let took = link.now() - started;
    assert!(took < ms(100), "{took:?}");
    // Nothing was written that a listen to its time limit does not write: the lines,
    // and one space after the monitoring line.
    assert_eq!(sent(&link, from), lines(&[&ENTER, &["STM 100"], &LEAVE]));
    let expected: String = lines(&[&ENTER, &["STM 100"], &LEAVE])
        .iter()
        .map(|line| format!("{line}|ATSS\r"))
        .collect::<String>()
        .replace("STM 100|ATSS\r", "STM 100|ATSS\r ");
    assert_eq!(written_since(&link, bytes), expected);
    assert_eq!(link.0.borrow().interrupted, 1);
    assert!(link.0.borrow().transmitted.is_empty());
    assert_eq!(link.0.borrow().acknowledged, 0);
    assert_reads_as_before(&link, &mut adapter, "after a listen the caller ended");
}

#[test]
fn frames_the_adapter_prints_before_it_has_stopped_are_still_handed_over() {
    // Short 11-bit frames, closer together than the serial line carries them away: when
    // the caller asks to stop, the next line is already on its way, and the host reads
    // it before it writes its space.
    let traffic: Vec<Traffic> = (0..200)
        .map(|index| Traffic {
            at: Duration::from_micros(10_000 + index * 300),
            ..Traffic::standard(0, 0x7E8, &[index as u8])
        })
        .collect();
    let (link, mut adapter) = hearing(traffic);
    let short = Listen::new(
        RawProtocol::HsCan500Kbps11Bit,
        &[IdFilter::exactly(standard(0x7E8))],
    )
    .unwrap();
    let mut kept = Kept::new(&link);
    kept.stop_at_frame = Some(5);
    let result = adapter.listen_with(&short, limits(1000, 60_000), &mut kept);
    assert_eq!(result.unwrap(), Ended::Caller);
    let data = kept.data();
    assert!(data.len() > 5 && data.len() < 200, "{}", data.len());
    // Every frame up to `STOPPED`, in order, none lost and none twice.
    let expected: Vec<Vec<u8>> = (0..data.len()).map(|index| vec![index as u8]).collect();
    assert_eq!(data, expected);
    assert_eq!(link.0.borrow().interrupted, 1);
    assert_reads_as_before(&link, &mut adapter, "after a stop on a busy bus");
}

#[test]
fn the_caller_can_end_a_listen_on_a_quiet_bus_between_reads() {
    for (case, arrange) in [
        ("no bus", (|sim: &mut Sim| sim.bus = None) as fn(&mut Sim)),
        ("nothing passes", |sim: &mut Sim| {
            sim.traffic = (0..100)
                .map(|index| Traffic::extended(index * 5, 0x0120_0022, &[1]))
                .collect()
        }),
    ] {
        let (link, mut adapter) = on_a_bus(arrange);
        let from = mark(&link);
        let started = link.now();
        let (kept, result) = streamed(&link, &mut adapter, 100, 600_000, |kept| {
            kept.stop_at = Some(ms(300))
        });
        assert_eq!(result.unwrap(), Ended::Caller, "{case}");
        assert!(kept.frames.is_empty(), "{case}");
        let took = link.now() - started;
        assert!(took >= ms(300) && took < ms(400), "{case}: {took:?}");
        assert_eq!(link.0.borrow().interrupted, 1, "{case}");
        assert_eq!(
            sent(&link, from),
            lines(&[&ENTER, &["STM 100"], &LEAVE]),
            "{case}"
        );
        if case == "nothing passes" {
            assert_reads_as_before(&link, &mut adapter, case);
        }
    }
}

#[test]
fn a_stop_asked_for_as_the_count_is_reached_stops_nothing_and_is_the_frame_limit() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(20, HEARD, &[2]),
    ]);
    let (kept, result) = streamed(&link, &mut adapter, 2, 1000, |kept| {
        kept.stop_at_frame = Some(2)
    });
    assert_eq!(result.unwrap(), Ended::FrameLimit);
    assert_eq!(kept.data(), [[1], [2]]);
    assert_eq!(link.0.borrow().interrupted, 0);
    assert_reads_as_before(&link, &mut adapter, "after a stop at the count");
}

#[test]
fn a_restart_mid_listen_keeps_the_frames_handed_over_and_confirms_nothing() {
    for after in [25, 60, 100] {
        let case = format!("a restart {after} ms into the monitoring");
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.traffic = vec![
                Traffic::extended(10, HEARD, &[1]),
                Traffic::extended(20, HEARD, &[2]),
            ];
            sim.restart_in_request = Some(ms(after));
        });
        let bytes = written(&link);
        let (kept, result) = streamed(&link, &mut adapter, 10, 100, |_| {});
        assert_eq!(why(&result), WhyUnconfirmed::Restart, "{case}");
        assert!(
            matches!(result.unwrap_err().error, Error::AdapterReset),
            "{case}"
        );
        // The frames before the restart were handed over as they came.
        assert_eq!(kept.data(), [[1], [2]], "{case}");
        // Nothing after the monitoring line.
        assert!(
            written_since(&link, bytes).ends_with("STM 10|ATSS\r"),
            "{case}"
        );
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
    }
    // The caller's stop does not reach an adapter seen to restart: the stop is asked for
    // after the banner and nothing is written.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.traffic = vec![Traffic::extended(10, HEARD, &[1])];
        sim.restart_in_request = Some(ms(30));
    });
    let bytes = written(&link);
    let (_, result) = streamed(&link, &mut adapter, 10, 60_000, |kept| {
        kept.stop_at = Some(ms(30))
    });
    assert_eq!(why(&result), WhyUnconfirmed::Restart);
    assert!(written_since(&link, bytes).ends_with("STM 10|ATSS\r"));
    assert_stopped_until_reinitialised(&link, &mut adapter, "a stop asked for at a restart");
}

#[test]
fn a_restart_between_any_two_lines_of_a_listen_the_caller_ends_confirms_nothing() {
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
    let from = mark(&link);
    let (_, result) = streamed(&link, &mut adapter, 10, 60_000, |kept| {
        kept.stop_at_frame = Some(1)
    });
    assert_eq!(result.unwrap(), Ended::Caller);
    let count = sent(&link, from).len();
    assert_eq!(count, ENTER.len() + 1 + LEAVE.len());
    for answered in 1..count {
        let case = format!("a restart after {answered} lines");
        let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
        link.0.borrow_mut().silent_restart_in = Some(answered);
        let (kept, result) = streamed(&link, &mut adapter, 10, 60_000, |kept| {
            kept.stop_at_frame = Some(1)
        });
        assert_eq!(why(&result), WhyUnconfirmed::Restart, "{case}");
        // A restart before the monitoring line leaves nothing handed over.
        assert_eq!(
            kept.frames.len(),
            usize::from(answered > ENTER.len()),
            "{case}"
        );
        assert!(link.0.borrow().transmitted.is_empty(), "{case}");
        assert_stopped_until_reinitialised(&link, &mut adapter, &case);
    }
}

#[test]
fn a_cable_pulled_mid_listen_keeps_the_frames_handed_over_and_confirms_nothing() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic::extended(20, HEARD, &[2]),
        Traffic::extended(80, HEARD, &[3]),
    ]);
    let bytes = written(&link);
    let (kept, result) = streamed(&link, &mut adapter, 100, 60_000, |kept| {
        kept.pull_cable_at_frame = Some(2)
    });
    assert_eq!(why(&result), WhyUnconfirmed::EndNotConfirmed);
    assert!(
        matches!(result.unwrap_err().error, Error::Io(_)),
        "a pulled cable is an error of the serial link"
    );
    assert_eq!(kept.data(), [[1], [2]]);
    let pulled = link.0.borrow().cable_pulled_at.unwrap();
    assert_eq!(link.now(), pulled);
    // Nothing reached the adapter after the monitoring line, and the driver writes
    // nothing more until it is initialised again.
    assert!(written_since(&link, bytes).ends_with("STM 100|ATSS\r"));
    let before = written(&link);
    assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    assert!(matches!(
        adapter.listen(&heard(), limits(1, 100)),
        Err(Error::AdapterReset)
    ));
    assert_eq!(written(&link), before);
}

#[test]
fn a_full_buffer_keeps_the_frames_before_it_and_confirms_nothing() {
    type Arrange = fn(&mut Sim);
    let cases: [(&str, Arrange); 3] = [
        ("the adapter ends its line", |_| {}),
        ("the adapter goes on with its line", |sim| {
            sim.errors_end_a_batch = false
        }),
        ("the adapter goes on monitoring", |sim| {
            sim.buffer_full_ends_monitoring = false
        }),
    ];
    for (case, arrange) in cases {
        let (link, mut adapter) = on_a_bus(|sim| {
            sim.traffic = burst();
            sim.monitor_buffer = 200;
            arrange(sim);
        });
        let from = mark(&link);
        let (kept, result) = streamed(&link, &mut adapter, 5000, 60_000, |_| {});
        assert_eq!(why(&result), WhyUnconfirmed::BufferFull, "{case}");
        assert!(
            is_fault(&result.unwrap_err().error, Fault::BufferFull),
            "{case}"
        );
        // The frames printed before `BUFFER FULL` were handed over, in order, and none
        // after it.
        let data = kept.data();
        assert!(!data.is_empty(), "{case}");
        let expected: Vec<Vec<u8>> = (0..data.len()).map(|index| vec![index as u8; 8]).collect();
        assert_eq!(data, expected, "{case}");
        assert!(data.len() < 200, "{case}");
        assert_eq!(
            sent(&link, from),
            lines(&[&ENTER, &["STM 5000"], &LEAVE]),
            "{case}"
        );
        assert_reads_as_before(&link, &mut adapter, case);
    }
}

#[test]
fn frames_after_a_fault_message_are_not_handed_over() {
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(10, HEARD, &[1]),
        Traffic {
            damaged: true,
            ..Traffic::extended(20, HEARD, &[2])
        },
        Traffic::extended(30, HEARD, &[3]),
    ]);
    let (kept, result) = streamed(&link, &mut adapter, 100, 60_000, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::AdapterFault);
    assert!(is_fault(&result.unwrap_err().error, Fault::RxError));
    assert_eq!(kept.data(), [[1]]);
    assert_reads_as_before(&link, &mut adapter, "after a receive error");
}

#[test]
fn a_line_that_fails_the_checks_fails_the_listen_and_stops_the_adapter_at_once() {
    // Lines that are not whole frames.
    for bad in ["012000212AA", "0120002X2AABB", "OK"] {
        let (link, mut adapter) = on_a_bus(printing(&["012000212AABB", bad, "012000210"]));
        let (kept, result) = streamed(&link, &mut adapter, 3, 100, |_| {});
        assert_eq!(why(&result), WhyUnconfirmed::MalformedLine, "{bad}");
        assert!(
            matches!(result.unwrap_err().error, Error::Reassembly(_)),
            "{bad}"
        );
        // The frame before it is the caller's, the one after it is not handed over.
        assert_eq!(kept.data(), [vec![0xAA, 0xBB]], "{bad}");
        assert_reads_as_before(&link, &mut adapter, bad);
    }
    // A frame no filter accepts, on a minute's listen: the adapter is stopped at once.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.ignore_filters = true;
        sim.traffic = vec![
            Traffic::extended(5, HEARD, &[1]),
            Traffic::extended(6, 0x0120_0022, &[2]),
            Traffic::extended(7, HEARD, &[3]),
        ];
    });
    let started = link.now();
    let (kept, result) = streamed(&link, &mut adapter, 100, 60_000, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::NotAsked);
    assert_eq!(kept.data(), [[1]]);
    assert!(link.now() - started < ms(100), "{:?}", link.now() - started);
    assert_eq!(link.0.borrow().interrupted, 1);
    assert_reads_as_before(&link, &mut adapter, "after a frame outside the filters");
    // A frame of the other identifier length.
    let (link, mut adapter) = hearing(vec![
        Traffic::extended(5, HEARD, &[1]),
        Traffic::standard(6, 0x120, &[0x00, 0x21, 0xFF]),
    ]);
    let (kept, result) = streamed(&link, &mut adapter, 5, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::NotAsked);
    assert_eq!(kept.data(), [[1]]);
    assert_reads_as_before(&link, &mut adapter, "after a frame of the other length");
    // One frame more than the limit is not handed over.
    let four = ["012000210"; 4];
    let (link, mut adapter) = on_a_bus(printing(&four));
    let (kept, result) = streamed(&link, &mut adapter, 3, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::NotAsked);
    assert_eq!(kept.frames.len(), 3);
    assert_reads_as_before(&link, &mut adapter, "too many frames");
}

#[test]
fn an_end_that_is_not_confirmed_keeps_the_frames_and_says_so() {
    // `STOPPED` without the `OK` of the terminator.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.traffic = vec![Traffic::extended(5, HEARD, &[1])];
        sim.stop_reply = Some(b"STOPPED\r\r>".to_vec());
    });
    let (kept, result) = streamed(&link, &mut adapter, 10, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::EndNotConfirmed);
    assert_eq!(kept.data(), [[1]]);
    assert_reads_as_before(&link, &mut adapter, "no OK after the stop");
    // The adapter ends by itself before the count.
    let (link, mut adapter) = on_a_bus(printing(&["012000212AABB"]));
    let (kept, result) = streamed(&link, &mut adapter, 3, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::EndNotConfirmed);
    assert_eq!(kept.frames.len(), 1);
    assert_reads_as_before(&link, &mut adapter, "ended early");
    // A whole capture whose leaving is not confirmed.
    let (link, mut adapter) = hearing(vec![Traffic::extended(5, HEARD, &[1])]);
    link.0
        .borrow_mut()
        .overrides
        .push(("ATCRA".to_string(), vec!["?".to_string()]));
    let (kept, result) = streamed(&link, &mut adapter, 1, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::EndNotConfirmed);
    assert!(is_fault(&result.unwrap_err().error, Fault::UnknownCommand));
    assert_eq!(kept.data(), [[1]]);
    link.0.borrow_mut().overrides.clear();
    assert_stopped_until_reinitialised(&link, &mut adapter, "leaving not confirmed");
}

#[test]
fn a_listen_that_never_monitored_hands_nothing_over_and_says_so() {
    // No protocol selected: refused, nothing written.
    let link = SimLink::new(Sim::new());
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    let before = written(&link);
    let (kept, result) = streamed(&link, &mut adapter, 1, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::NotStarted);
    assert!(matches!(
        result.unwrap_err().error,
        Error::RequestRefused(_)
    ));
    assert!(kept.frames.is_empty() && kept.pauses == 0);
    assert_eq!(written(&link), before);
    // A line of the setup refused.
    let (link, mut adapter) = on_a_bus(|sim| {
        sim.overrides.push(("STCMM0".into(), vec!["?".into()]));
    });
    let (kept, result) = streamed(&link, &mut adapter, 1, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::NotStarted);
    assert!(kept.frames.is_empty() && kept.pauses == 0);
    link.0.borrow_mut().overrides.clear();
    assert_reads_as_before(&link, &mut adapter, "a setup line refused");
    // An adapter that restarted before the call.
    let (link, mut adapter) = on_a_bus(|_| {});
    link.0
        .borrow_mut()
        .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
    let (kept, result) = streamed(&link, &mut adapter, 1, 100, |_| {});
    assert_eq!(why(&result), WhyUnconfirmed::Restart);
    assert!(kept.frames.is_empty());
}
