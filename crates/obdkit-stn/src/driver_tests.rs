//! The driver against the simulated adapter.

use crate::link::Link;
use crate::sim::{Ecu, Sim, SimLink};
use crate::{
    Adapter, CanId, CanTarget, Error, Fault, Message, Protocol, ReadRequest, RestartCheck,
};
use std::cell::Cell;
use std::time::{Duration, Instant};

/// Seventeen bytes standing in for a vehicle identification number.
const NUMBER: &[u8] = b"SIMULATED-VIN-001";
const INIT: [&str; 11] = [
    " ATI", "ATWS", "ATE0", "ATL0", "ATS0", "ATH1", "ATD1", "ATCAF1", "ATCFC1", "ATAT1", "STI",
];

fn number_answer() -> Vec<u8> {
    [&[0x49, 0x02, 0x01][..], NUMBER].concat()
}

fn long_answer() -> Vec<u8> {
    let mut answer = vec![0x62, 0x02, 0x00];
    answer.extend((0..297u32).map(|index| (index * 5 + 1) as u8));
    answer
}

/// The longest message ISO 15765-2 can carry with a 12-bit length.
fn longest_answer() -> Vec<u8> {
    let mut answer = vec![0x62, 0x0F, 0xFF];
    answer.extend((0..4092u32).map(|index| (index % 251) as u8));
    answer
}

fn engine() -> Ecu {
    Ecu::new(0x7E0, 0x7E8)
        .answer(&[0x01, 0x00], &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])
        .answer(&[0x09, 0x02], &number_answer())
        .answer(
            &[0x22, 0xF1, 0x90],
            &[&[0x62, 0xF1, 0x90][..], NUMBER].concat(),
        )
        .answer(&[0x22, 0x02, 0x00], &long_answer())
        .answer(&[0x22, 0x0F, 0xFF], &longest_answer())
        .answer(&[0x3E, 0x00], &[0x7E, 0x00])
}

fn gearbox() -> Ecu {
    Ecu::new(0x7E1, 0x7E9)
        .answer(&[0x01, 0x00], &[0x41, 0x00, 0x80, 0x00, 0x00, 0x01])
        .answer(
            &[0x09, 0x02],
            &[&[0x49, 0x02, 0x01][..], b"GEARBOX-SIM-NUM-2"].concat(),
        )
}

/// A body module answering on request id + 0x6A, as on Volkswagen group cars.
fn charger() -> Ecu {
    let mut charger = Ecu::new(0x744, 0x7AE).answer(
        &[0x22, 0x1D, 0xD0],
        &[&[0x62, 0x1D, 0xD0][..], &[7u8; 20]].concat(),
    );
    charger.functional = false;
    charger
}

fn id(raw: u32) -> CanId {
    CanId::new(raw).unwrap()
}

fn read(bytes: &[u8]) -> ReadRequest {
    ReadRequest::new(bytes).unwrap()
}

fn engine_target() -> CanTarget {
    CanTarget::physical(id(0x7E0), id(0x7E8)).unwrap()
}

fn vehicle_with(prepare: impl FnOnce(&mut Sim)) -> (SimLink, Adapter) {
    let mut sim = Sim::new();
    sim.bus = Some(vec![engine(), gearbox(), charger()]);
    prepare(&mut sim);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    (link, adapter)
}

fn vehicle() -> (SimLink, Adapter) {
    vehicle_with(|_| {})
}

/// The commands logged since `from`, for asserting on exactly what was sent.
fn sent(link: &SimLink, from: usize) -> Vec<String> {
    link.0.borrow().log[from..].to_vec()
}

fn mark(link: &SimLink) -> usize {
    link.0.borrow().log.len()
}

// ---- initialisation and simple queries

#[test]
fn init_sends_exactly_the_settings_the_driver_depends_on() {
    let link = SimLink::new(Sim::new());
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    assert_eq!(sent(&link, 0), INIT);

    let from = mark(&link);
    let identity = adapter.identity().unwrap();
    assert_eq!(identity.device, "OBDLink EX r2.7.1");
    assert_eq!(identity.firmware, "STN2232 v5.13.1 [2026.07.08]");
    assert_eq!(identity.serial, "000000000000");
    assert_eq!(adapter.voltage().unwrap(), 12.6);
    assert_eq!(adapter.protocol_description().unwrap(), "AUTO");
    assert_eq!(sent(&link, from), ["STDI", "STIX", "STSN", "ATRV", "STPRS"]);
}

#[test]
fn init_refuses_anything_that_is_not_a_well_behaved_stn_adapter() {
    type Prepare = fn(&mut Sim);
    let cases: [(&str, Prepare); 8] = [
        ("no ST commands", |sim| sim.is_stn = false),
        ("firmware is not STN", |sim| {
            sim.firmware_id = "ACME v2.1".into()
        }),
        ("no banner", |sim| {
            sim.overrides.push(("ATWS".into(), vec!["OK".into()]))
        }),
        ("echo off by default", |sim| sim.default_echo = false),
        ("setting refused", |sim| {
            sim.overrides.push(("ATH1".into(), vec!["?".into()]))
        }),
        ("setting answered oddly", |sim| {
            sim.overrides.push(("ATD1".into(), vec!["FINE".into()]))
        }),
        ("two lines for a setting", |sim| {
            sim.overrides
                .push(("ATCFC1".into(), vec!["OK".into(), "OK".into()]))
        }),
        ("two lines for the firmware", |sim| {
            sim.overrides
                .push(("STI".into(), vec!["STN2232 v5.13.1".into(), "EXTRA".into()]))
        }),
    ];
    for (name, prepare) in cases {
        let mut sim = Sim::new();
        prepare(&mut sim);
        assert!(
            Adapter::with_link(Box::new(SimLink::new(sim))).is_err(),
            "{name}"
        );
    }
}

#[test]
fn init_times_out_on_a_silent_link() {
    /// A link on which nothing ever arrives. Each read takes its whole timeout, on a
    /// clock of the link's own.
    struct Silent(Cell<Instant>);
    impl Link for Silent {
        fn write_all(&mut self, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn read(&mut self, _: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            self.0.set(self.0.get() + timeout);
            Ok(0)
        }
        fn now(&self) -> Instant {
            self.0.get()
        }
    }
    assert!(matches!(
        Adapter::with_link(Box::new(Silent(Cell::new(Instant::now())))),
        Err(Error::Timeout { .. })
    ));
}

#[test]
fn link_failures_surface_as_io_errors() {
    struct Broken;
    impl Link for Broken {
        fn write_all(&mut self, _: &[u8]) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "unplugged",
            ))
        }
        fn read(&mut self, _: &mut [u8], _: std::time::Duration) -> std::io::Result<usize> {
            Ok(0)
        }
    }
    assert!(matches!(
        Adapter::with_link(Box::new(Broken)),
        Err(Error::Io(_))
    ));
}

#[test]
fn odd_replies_to_queries_are_errors_not_values() {
    for (command, lines) in [
        ("ATRV", vec!["garbage"]),
        ("ATRV", vec!["12.6"]),
        ("ATRV", vec!["NaNV"]),
        ("ATRV", vec!["12.6V", "12.7V"]),
        ("STDI", vec![]),
    ] {
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().overrides.push((
            command.into(),
            lines.iter().map(|l| l.to_string()).collect(),
        ));
        let result = if command == "ATRV" {
            adapter.voltage().map(|_| ())
        } else {
            adapter.identity().map(|_| ())
        };
        assert!(
            matches!(result, Err(Error::UnexpectedReply { .. })),
            "{command} {lines:?}"
        );
    }
}

#[test]
fn protocol_and_timeout_commands_are_sent_as_documented() {
    let (link, mut adapter) = vehicle();
    assert_eq!(link.0.borrow().log.last().unwrap(), "STP 33");
    assert_eq!(
        adapter.protocol_description().unwrap(),
        "HS CAN (ISO 15765, 500K/11B)"
    );
    let from = mark(&link);
    adapter.set_protocol(Protocol::MsCan125Kbps).unwrap();
    adapter.set_protocol(Protocol::HsCan250Kbps).unwrap();
    adapter.set_response_timeout(500).unwrap();
    adapter.set_response_timeout(65_535).unwrap();
    adapter.close_protocol().unwrap();
    assert_eq!(
        sent(&link, from),
        ["STP 53", "STP 35", "STPTO 500", "STPTO 65535", "STPC"]
    );
    let from = mark(&link);
    assert!(matches!(
        adapter.set_response_timeout(0),
        Err(Error::InvalidCommand(_))
    ));
    assert_eq!(mark(&link), from, "a zero timeout is not sent");
}

#[test]
fn a_refused_protocol_leaves_no_protocol_selected() {
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("STP35".into(), vec!["?".into()]));
    assert!(matches!(
        adapter.set_protocol(Protocol::HsCan250Kbps),
        Err(Error::Fault {
            fault: Fault::UnknownCommand,
            ..
        })
    ));
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::RequestRefused(_))
    ));
    assert_eq!(mark(&link), from);
}

// ---- requests

#[test]
fn a_physical_request_sets_up_the_target_then_sends_the_bytes() {
    let (link, mut adapter) = vehicle();
    let from = mark(&link);
    let answers = adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
            "ATSH 7E0",
            "0100"
        ]
    );
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].id, 0x7E8);
    assert_eq!(answers[0].data, [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]);
}

#[test]
fn a_functional_request_sets_up_the_obd_response_range() {
    let (link, mut adapter) = vehicle();
    let from = mark(&link);
    let answers = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 7DF",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7F8",
            "ATSH 7DF",
            "0100"
        ]
    );
    assert_eq!(
        answers.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x7E8, 0x7E9]
    );

    let mut numbers = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x09, 0x02]))
        .unwrap();
    numbers.sort_by_key(|m| m.id);
    assert_eq!(numbers[0].data, number_answer());
    assert_eq!(&numbers[1].data[3..], b"GEARBOX-SIM-NUM-2");
}

#[test]
fn multi_frame_answers_are_reassembled_including_ones_over_255_bytes() {
    let (_, mut adapter) = vehicle();
    let answers = adapter
        .can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]))
        .unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].data, [&[0x62, 0xF1, 0x90][..], NUMBER].concat());
    let answers = adapter
        .can_request(&engine_target(), &read(&[0x22, 0x02, 0x00]))
        .unwrap();
    assert_eq!(answers[0].data, long_answer());
    assert_eq!(answers[0].data.len(), 300);
    let answers = adapter
        .can_request(&engine_target(), &read(&[0x22, 0x0F, 0xFF]))
        .unwrap();
    assert_eq!(answers[0].data, longest_answer());
    assert_eq!(answers[0].data.len(), 4095);
}

#[test]
fn flow_control_goes_to_the_paired_identifier_when_the_ids_are_not_eight_apart() {
    let (link, mut adapter) = vehicle();
    let target = CanTarget::physical(id(0x744), id(0x7AE)).unwrap();
    let from = mark(&link);
    let answers = adapter
        .can_request(&target, &read(&[0x22, 0x1D, 0xD0]))
        .unwrap();
    assert_eq!(answers[0].data.len(), 23);
    assert!(sent(&link, from).contains(&"STCFCPA 744, 7AE".to_string()));
}

#[test]
fn a_physical_target_hears_only_its_own_control_unit() {
    let (_, mut adapter) = vehicle();
    let gearbox = CanTarget::physical(id(0x7E1), id(0x7E9)).unwrap();
    let answers = adapter.can_request(&gearbox, &read(&[0x01, 0x00])).unwrap();
    assert_eq!(answers.iter().map(|m| m.id).collect::<Vec<_>>(), [0x7E9]);
}

#[test]
fn filters_from_an_earlier_target_do_not_leak_into_the_next() {
    let (link, mut adapter) = vehicle();
    // Another unit that happens to transmit in the OBD response range.
    link.0.borrow_mut().chatter = vec![(0x7EA, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0])];
    let heard = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert!(heard.iter().any(|message| message.id == 0x7EA));
    let heard = adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        heard.iter().map(|message| message.id).collect::<Vec<_>>(),
        [0x7E8]
    );
}

#[test]
fn extended_addressing_left_on_by_someone_else_is_switched_off() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().extended_addressing = true;
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn settings_restored_by_a_reset_do_not_break_answers() {
    // Flow control frames off by default: without ATCFC1 a long answer stops after one frame.
    let (_, mut adapter) = vehicle_with(|sim| sim.default_flow_control = false);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]))
            .unwrap()[0]
            .data
            .len(),
        20
    );
    // Length digit on by default: the frame lines are the ones the driver asks for.
    let (_, mut adapter) = vehicle_with(|sim| sim.default_length_digit = true);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()[0]
            .id,
        0x7E8
    );
}

#[test]
fn a_frame_line_must_carry_as_many_data_bytes_as_its_length_digit_says() {
    let (link, mut adapter) = vehicle();
    let answer_to = |link: &SimLink, lines: &[&str]| {
        let mut sim = link.0.borrow_mut();
        sim.overrides.clear();
        sim.overrides.push((
            "010C".into(),
            lines.iter().map(|line| line.to_string()).collect(),
        ));
    };
    answer_to(&link, &["7E8803410C1A55555555"]);
    let messages = adapter
        .can_request(&engine_target(), &read(&[0x01, 0x0C]))
        .unwrap();
    assert_eq!(messages[0].data, [0x41, 0x0C, 0x1A]);
    for damaged in [
        // `0C` lost: without the length digit this would read as `41 1A 55`.
        "7E8803411A55555555",
        // The end of the line lost, into the padding and into the data.
        "7E8803410C1A555555",
        "7E8803410C",
        // The length digit lost, and the line as printed with the digit off.
        "7E803410C1A55555555",
        // A length no CAN frame of this kind has.
        "7E8903410C1A5555555555",
    ] {
        answer_to(&link, &[damaged]);
        match adapter.can_request(&engine_target(), &read(&[0x01, 0x0C])) {
            Err(Error::Reassembly(text)) => assert!(text.contains(damaged), "{text}"),
            other => panic!("{damaged}: {other:?}"),
        }
    }
    // The last consecutive frame of a long answer, cut inside its padding.
    answer_to(&link, &["7E88100A62F190010203", "7E8821040506075555"]);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x0C])),
        Err(Error::Reassembly(_))
    ));
    answer_to(&link, &["7E88100A62F190010203", "7E882104050607555555"]);
    let messages = adapter
        .can_request(&engine_target(), &read(&[0x01, 0x0C]))
        .unwrap();
    assert_eq!(messages[0].data, [0x62, 0xF1, 0x90, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn an_adapter_that_does_not_print_the_length_digit_gives_errors_not_data() {
    // The adapter says OK to the setting and goes on printing lines without the digit.
    let (_, mut adapter) =
        vehicle_with(|sim| sim.overrides.push(("ATD1".into(), vec!["OK".into()])));
    for request in [&[0x01, 0x00][..], &[0x22, 0xF1, 0x90]] {
        assert!(matches!(
            adapter.can_request(&engine_target(), &read(request)),
            Err(Error::Reassembly(_))
        ));
    }
    let (_, mut adapter) =
        vehicle_29bit_with(|sim| sim.overrides.push(("ATD1".into(), vec!["OK".into()])));
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
}

#[test]
fn an_adapter_that_leaves_padding_off_the_line_gives_errors_that_name_the_mismatch() {
    // The frame has 8 data bytes and the line carries the 7 that are not padding.
    let (_, mut adapter) = vehicle_with(|sim| sim.omit_padding = true);
    match adapter.can_request(&engine_target(), &read(&[0x01, 0x00])) {
        Err(Error::Reassembly(text)) => assert_eq!(
            text,
            "`7E88064100BE3FA813`: the length digit says 8 data bytes but the line carries 7: \
             characters were lost, or the adapter leaves bytes off the line"
        ),
        other => panic!("{other:?}"),
    }
    // A shorter answer, and the functional target.
    match adapter.can_request(&engine_target(), &read(&[0x3E, 0x00])) {
        Err(Error::Reassembly(text)) => assert!(
            text.contains(
                "`7E88027E00`: the length digit says 8 data bytes but the line carries 3"
            ),
            "{text}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    let (_, mut adapter) = vehicle_29bit_with(|sim| sim.omit_padding = true);
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
}

#[test]
fn a_fault_the_adapter_reports_comes_before_anything_else_in_the_reply() {
    let (link, mut adapter) = vehicle();
    let request = read(&[0x01, 0x00]);
    let frame = "7E88064100BE3FA81355";
    for (lines, expected) in [
        // A line that cannot be read, then the adapter's own account of why.
        (&["7E88064100BE", "BUFFER FULL"][..], Fault::BufferFull),
        (&["GARBAGE", "CAN ERROR"], Fault::CanError),
        (&["7E883000000000000000", "<RX ERROR"], Fault::RxError),
        // A frame from outside the target, then a fault.
        (&["7B08064100BE3FA81355", "BUFFER FULL"], Fault::BufferFull),
        (&["NO DATA", frame, "BUS BUSY"], Fault::BusBusy),
        (
            &[frame, "7E88064100BE <DATA ERROR"],
            Fault::ResponseChecksum,
        ),
    ] {
        let mut sim = link.0.borrow_mut();
        sim.overrides.clear();
        sim.overrides.push((
            "0100".into(),
            lines.iter().map(|line| line.to_string()).collect(),
        ));
        drop(sim);
        match adapter.can_request(&engine_target(), &request) {
            Err(Error::Fault { fault, command }) => {
                assert_eq!((fault, command.as_str()), (expected, "0100"), "{lines:?}")
            }
            other => panic!("{lines:?}: {other:?}"),
        }
    }
    // A restart reported after an unreadable line stops everything, as it does alone.
    for lines in [&["GARBAGE", "LV RESET"][..], &["GARBAGE", "SEARCHING..."]] {
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().overrides.push((
            "0100".into(),
            lines.iter().map(|line| line.to_string()).collect(),
        ));
        assert!(matches!(
            adapter.can_request(&engine_target(), &request),
            Err(Error::AdapterReset)
        ));
        assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    }
}

#[test]
fn only_the_adapters_no_data_message_alone_means_no_answer() {
    let (link, mut adapter) = vehicle();
    let answer_with = |link: &SimLink, lines: &[&str]| {
        let mut sim = link.0.borrow_mut();
        sim.overrides.clear();
        sim.overrides.push((
            "0100".into(),
            lines.iter().map(|line| line.to_string()).collect(),
        ));
    };
    let request = read(&[0x01, 0x00]);
    answer_with(&link, &["NO DATA"]);
    assert!(adapter
        .can_request(&engine_target(), &request)
        .unwrap()
        .is_empty());

    // A reply with nothing in it, as a stray prompt would look.
    answer_with(&link, &[]);
    match adapter.can_request(&engine_target(), &request) {
        Err(Error::UnexpectedReply { command, reply }) => {
            assert_eq!(command, "0100");
            assert_eq!(reply, "nothing before the prompt");
        }
        other => panic!("an empty reply: {other:?}"),
    }

    // `NO DATA` next to anything else, in either order.
    let frame = "7E88064100BE3FA81355";
    for lines in [
        &[frame, "NO DATA"][..],
        &["NO DATA", frame],
        &["NO DATA", "NO DATA"],
        &[frame, "NO DATA", frame],
    ] {
        answer_with(&link, lines);
        match adapter.can_request(&engine_target(), &request) {
            Err(Error::UnexpectedReply { command, reply }) => {
                assert_eq!(command, "0100");
                assert_eq!(reply, lines.join(" | "));
            }
            other => panic!("{lines:?}: {other:?}"),
        }
    }
    // A fault or an unreadable line next to `NO DATA` is still reported as itself.
    answer_with(&link, &["NO DATA", "OK"]);
    assert!(matches!(
        adapter.can_request(&engine_target(), &request),
        Err(Error::Reassembly(text)) if text.contains("`OK`")
    ));
    answer_with(&link, &["NO DATA", "CAN ERROR"]);
    assert!(matches!(
        adapter.can_request(&engine_target(), &request),
        Err(Error::Fault {
            fault: Fault::CanError,
            ..
        })
    ));

    // Flow control frames, which nothing this driver sends can draw: alone and with data.
    for lines in [
        &["7E883000000000000000"][..],
        &["7E883000000000000000", "7E883000000000000000"],
        &["7E883000000000000000", frame],
        &[frame, "7E883000000000000000"],
    ] {
        answer_with(&link, lines);
        match adapter.can_request(&engine_target(), &request) {
            Err(Error::Reassembly(text)) => {
                assert!(
                    text.contains("from 7E8: flow control frame `30 00 00 00 00 00 00 00`"),
                    "{text}"
                );
            }
            other => panic!("{lines:?}: {other:?}"),
        }
    }

    // Lines that are neither a frame nor a message of the adapter's.
    for line in ["OK", "HELLO", "7E8", "41 00 BE 3F A8 13", "NO DATA 7E8"] {
        answer_with(&link, &[line]);
        match adapter.can_request(&engine_target(), &request) {
            Err(Error::Reassembly(text)) => assert!(text.contains(line), "{text}"),
            other => panic!("{line}: {other:?}"),
        }
    }

    // Every one of these is followed by a fresh target setup.
    answer_with(&link, &[]);
    assert!(adapter.can_request(&engine_target(), &request).is_err());
    link.0.borrow_mut().overrides.clear();
    let from = mark(&link);
    let messages = adapter.can_request(&engine_target(), &request).unwrap();
    assert_eq!(messages[0].id, 0x7E8);
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn no_answer_is_an_empty_list_not_an_error() {
    let (_, mut adapter) = vehicle();
    assert!(adapter
        .can_request(&engine_target(), &read(&[0x22, 0x12, 0x34]))
        .unwrap()
        .is_empty());
    let nobody = CanTarget::physical(id(0x700), id(0x708)).unwrap();
    assert!(adapter
        .can_request(&nobody, &read(&[0x01, 0x00]))
        .unwrap()
        .is_empty());
}

#[test]
fn target_setup_is_sent_once_per_target_and_again_after_a_protocol_change() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x09, 0x02]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x3E, 0x00]))
        .unwrap();
    assert_eq!(sent(&link, from), ["ATSH 7E0", "0902", "ATSH 7E0", "3E00"]);

    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("STFAC"), 2);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("STFAC"), 3);
    adapter.close_protocol().unwrap();
    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("STFAC"), 4);
}

#[test]
fn requests_are_refused_before_anything_is_sent() {
    let link = SimLink::new(Sim::new());
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::RequestRefused(_))
    ));
    assert_eq!(mark(&link), from);
}

#[test]
fn writing_services_cannot_be_turned_into_requests() {
    let writes: [&[u8]; 8] = [
        &[0x2E, 0xF1, 0x90, 0x00],
        &[0x14, 0xFF, 0xFF, 0xFF],
        &[0x04],
        &[0x31, 0x01, 0x02, 0x03],
        &[0x27, 0x01],
        &[0x10, 0x03],
        &[0x11, 0x01],
        &[0x2F, 0x01, 0x02, 0x03],
    ];
    for bytes in writes {
        assert!(
            matches!(ReadRequest::new(bytes), Err(Error::RequestRefused(_))),
            "{bytes:02X?}"
        );
    }
}

// ---- things going wrong

#[test]
fn every_fault_message_becomes_its_own_error() {
    let cases = [
        ("CAN ERROR", Fault::CanError),
        ("BUS BUSY", Fault::BusBusy),
        ("BUS ERROR", Fault::BusError),
        ("BUFFER FULL", Fault::BufferFull),
        ("DATA ERROR", Fault::DataError),
        ("FB ERROR", Fault::FeedbackError),
        ("FC RX TIMEOUT", Fault::FlowControlTimeout),
        ("OUT OF MEMORY", Fault::OutOfMemory),
        ("STOPPED", Fault::Stopped),
        ("UNABLE TO CONNECT", Fault::UnableToConnect),
        ("UART RX OVERFLOW", Fault::UartOverflow),
        ("ACT ALERT", Fault::PowerAlert),
        ("?", Fault::UnknownCommand),
    ];
    for (line, expected) in cases {
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().fault_line = Some(line);
        match adapter.can_request(&engine_target(), &read(&[0x01, 0x00])) {
            Err(Error::Fault { fault, command }) => {
                assert_eq!(fault, expected, "{line}");
                assert_eq!(command, "0100");
            }
            other => panic!("{line}: expected a fault, got {other:?}"),
        }
    }
    for (suffix, expected) in [
        ("<RX ERROR", Fault::RxError),
        ("<DATA ERROR", Fault::ResponseChecksum),
        ("BUFFER FULL", Fault::BufferFull),
    ] {
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().fault_suffix = Some(suffix);
        let result = adapter.can_request(&engine_target(), &read(&[0x01, 0x00]));
        assert!(
            matches!(result, Err(Error::Fault { fault, .. }) if fault == expected),
            "{suffix}"
        );
    }
}

#[test]
fn an_unplugged_adapter_reports_a_can_error() {
    let link = SimLink::new(Sim::new());
    let mut adapter = Adapter::with_link(Box::new(link)).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let result = adapter.can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]));
    assert!(matches!(
        result,
        Err(Error::Fault {
            fault: Fault::CanError,
            ..
        })
    ));
}

#[test]
fn a_missing_consecutive_frame_is_an_error_not_a_short_message() {
    for dropped in [0, 1] {
        let (link, mut adapter) = vehicle();
        link.0.borrow_mut().drop_consecutive = Some(dropped);
        let result = adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]));
        assert!(
            matches!(result, Err(Error::Reassembly(_))),
            "dropped {dropped}"
        );
    }
}

#[test]
fn a_frame_from_outside_the_target_is_an_error() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().ignore_filters = true;
    link.0.borrow_mut().chatter = vec![(0x7B0, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0])];
    let result = adapter.can_request(&engine_target(), &read(&[0x01, 0x00]));
    assert!(matches!(result, Err(Error::UnexpectedReply { .. })));
}

#[test]
fn the_target_is_set_up_again_after_any_failed_request() {
    type Break = fn(&mut Sim);
    let breakages: [(&str, Break); 4] = [
        ("fault", |sim| sim.fault_line = Some("BUFFER FULL")),
        ("bad framing", |sim| sim.drop_consecutive = Some(0)),
        ("foreign frame", |sim| {
            sim.ignore_filters = true;
            sim.chatter = vec![(0x7B0, vec![0x01, 0x50, 0, 0, 0, 0, 0, 0])];
        }),
        ("setup refused", |sim| {
            sim.overrides.push(("STFAC".into(), vec!["?".into()]))
        }),
    ];
    for (name, breakage) in breakages {
        let (link, mut adapter) = vehicle();
        if name != "setup refused" {
            adapter
                .can_request(&engine_target(), &read(&[0x01, 0x00]))
                .unwrap();
        }
        breakage(&mut link.0.borrow_mut());
        assert!(
            adapter
                .can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]))
                .is_err(),
            "{name}"
        );
        {
            let mut sim = link.0.borrow_mut();
            sim.fault_line = None;
            sim.drop_consecutive = None;
            sim.ignore_filters = false;
            sim.chatter.clear();
            sim.overrides.clear();
        }
        let from = mark(&link);
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        assert_eq!(sent(&link, from)[0], "ATSH 7E0", "{name}");
    }
}

#[test]
fn an_adapter_restart_stops_everything_until_it_is_initialised_again() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0
        .borrow_mut()
        .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
    link.0.borrow_mut().transmitted.clear();

    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::AdapterReset)
    ));
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::AdapterReset)
    ));
    assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    assert!(matches!(
        adapter.set_protocol(Protocol::HsCan500Kbps),
        Err(Error::AdapterReset)
    ));
    assert_eq!(mark(&link), from, "nothing is sent to a restarted adapter");
    assert!(
        link.0.borrow().transmitted.is_empty(),
        "nothing went out on the bus"
    );

    adapter.reinitialise().unwrap();
    assert_eq!(sent(&link, from), INIT);
    // The protocol has to be chosen again, and the target is set up from scratch.
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::RequestRefused(_))
    ));
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let from = mark(&link);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn reinitialising_forgets_the_protocol_and_the_target() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    let from = mark(&link);
    adapter.reinitialise().unwrap();
    assert_eq!(sent(&link, from), INIT);
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::RequestRefused(_))
    ));
    assert_eq!(mark(&link), from);
}

#[test]
fn reinitialising_restores_the_default_response_timeout() {
    let (link, mut adapter) = vehicle();
    short_waits(&mut adapter);
    adapter.set_response_timeout(2000).unwrap();
    adapter.reinitialise().unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    // The reply takes 1200 ms. The default response timeout allows 252 ms of silence, a
    // 2000 ms one would allow 2150 ms.
    link.0.borrow_mut().reply_delay = ms(1200);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::Timeout { .. })
    ));
}

#[test]
fn a_request_is_not_sent_when_something_arrives_after_the_last_setup_command() {
    let (link, mut adapter) = vehicle();
    adapter.set_restart_check(RestartCheck::Off);
    link.0.borrow_mut().noise_after =
        Some(("STCFCPA7E0,7E8".into(), b"7E8 03 41 0C 00\r\r>".to_vec()));
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::UnexpectedReply { .. })
    ));
    assert_eq!(link.0.borrow().count("0100"), 0);
    assert!(link.0.borrow().transmitted.is_empty());

    let from = mark(&link);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn a_resynchronisation_during_another_command_makes_the_next_request_set_up_again() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().inject(b"noise\r\r>");
    assert_eq!(adapter.voltage().unwrap(), 12.6);
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn a_resynchronisation_in_the_middle_of_the_setup_starts_the_setup_again() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().noise_after = Some(("ATSH7E0".into(), b"noise\r\r>".to_vec()));
    let from = mark(&link);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
    let commands = sent(&link, from);
    // The identifier set before the resynchronisation is not relied on: it is set again,
    // and the whole setup and the restart check follow it without interruption before the
    // request goes out.
    assert_eq!(
        commands.iter().filter(|line| *line == "ATSH 7E0").count(),
        3
    );
    assert_eq!(
        commands[commands.len() - 8..],
        [
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
            "ATSH 7E0",
            "0100"
        ]
    );
}

#[test]
fn an_adapter_that_will_not_stay_idle_during_setup_is_given_up_on() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().noise_after_every = Some(("ATSH7E0".into(), b"noise\r\r>".to_vec()));
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::UnexpectedReply { .. })
    ));
    assert_eq!(link.0.borrow().count("0100"), 0);
    assert_eq!(link.0.borrow().count("ATSH"), 3);
}

#[test]
fn a_setup_command_answered_with_anything_but_ok_fails_the_request() {
    for command in [
        "ATSH7E0",
        "STCAF0",
        "STFAC",
        "STCFCPC",
        "STFFCA7E8,7FF",
        "STCFCPA7E0,7E8",
    ] {
        let (link, mut adapter) = vehicle();
        link.0
            .borrow_mut()
            .overrides
            .push((command.into(), vec!["FINE".into()]));
        let result = adapter.can_request(&engine_target(), &read(&[0x01, 0x00]));
        assert!(
            matches!(result, Err(Error::UnexpectedReply { .. })),
            "{command}"
        );
        assert_eq!(
            link.0.borrow().count("0100"),
            0,
            "{command}: the request was not sent"
        );
    }
}

#[test]
fn a_restart_reported_inside_a_reply_is_treated_the_same() {
    for line in ["LV RESET", "SEARCHING..."] {
        let (link, mut adapter) = vehicle();
        link.0
            .borrow_mut()
            .overrides
            .push(("0100".into(), vec![line.into()]));
        assert!(
            matches!(
                adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
                Err(Error::AdapterReset)
            ),
            "{line}"
        );
        link.0.borrow_mut().overrides.clear();
        assert!(
            matches!(adapter.identity(), Err(Error::AdapterReset)),
            "{line}"
        );
    }
}

// ---- what goes out on the bus

fn single_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![payload.len() as u8];
    frame.extend_from_slice(payload);
    frame.resize(8, 0);
    frame
}

const FLOW_CONTROL: [u8; 8] = [0x30, 0, 0, 0, 0, 0, 0, 0];

#[test]
fn only_the_request_and_flow_control_frames_are_transmitted() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        link.0.borrow().transmitted,
        [(0x7E0, single_frame(&[0x01, 0x00]))]
    );

    link.0.borrow_mut().transmitted.clear();
    adapter
        .can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]))
        .unwrap();
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7E0, single_frame(&[0x22, 0xF1, 0x90])),
            (0x7E0, FLOW_CONTROL.to_vec())
        ]
    );

    link.0.borrow_mut().transmitted.clear();
    let charger = CanTarget::physical(id(0x744), id(0x7AE)).unwrap();
    adapter
        .can_request(&charger, &read(&[0x22, 0x1D, 0xD0]))
        .unwrap();
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x744, single_frame(&[0x22, 0x1D, 0xD0])),
            (0x744, FLOW_CONTROL.to_vec())
        ]
    );

    link.0.borrow_mut().transmitted.clear();
    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x09, 0x02]))
        .unwrap();
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7DF, single_frame(&[0x09, 0x02])),
            (0x7E0, FLOW_CONTROL.to_vec()),
            (0x7E1, FLOW_CONTROL.to_vec())
        ]
    );
}

#[test]
fn a_restart_with_no_banner_is_caught_by_the_first_reply_and_nothing_follows() {
    let (link, mut adapter) = vehicle();
    adapter.set_restart_check(RestartCheck::Off);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().silent_restart();
    link.0.borrow_mut().transmitted.clear();

    // The target setup is cached and the restart check is off, so the request itself is
    // the first thing sent. The restarted adapter, back on its defaults, broadcasts it on the functional identifier
    // and answers the engine's first frame with a flow control frame. Then the echo in
    // its reply gives the restart away.
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7DF, single_frame(&[0x22, 0xF1, 0x90])),
            (0x7E0, FLOW_CONTROL.to_vec())
        ]
    );

    let from = mark(&link);
    for _ in 0..3 {
        assert!(matches!(
            adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
            Err(Error::AdapterReset)
        ));
    }
    assert_eq!(mark(&link), from);
    assert_eq!(link.0.borrow().transmitted.len(), 2);
}

#[test]
fn a_failed_query_makes_the_next_request_set_its_target_up_again() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0
        .borrow_mut()
        .overrides
        .push(("ATRV".into(), vec!["garbage".into()]));
    assert!(adapter.voltage().is_err());
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn a_query_answered_oddly_makes_the_next_request_set_its_target_up_again() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0
        .borrow_mut()
        .overrides
        .push(("STDI".into(), vec!["ONE".into(), "TWO".into()]));
    assert!(matches!(
        adapter.identity(),
        Err(Error::UnexpectedReply { .. })
    ));
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(sent(&link, from)[0], "ATSH 7E0");
}

#[test]
fn a_failed_reinitialisation_leaves_the_adapter_refusing_everything() {
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("STI".into(), vec!["ACME v2.1".into()]));
    assert!(matches!(
        adapter.reinitialise(),
        Err(Error::UnexpectedReply { .. })
    ));
    link.0.borrow_mut().overrides.clear();
    let from = mark(&link);
    assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(mark(&link), from);
    adapter.reinitialise().unwrap();
    assert_eq!(adapter.voltage().unwrap(), 12.6);
}

#[test]
fn unprompted_input_before_a_request_makes_the_target_be_set_up_again() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().inject(b"noise\r\r>");
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    let commands = sent(&link, from);
    let setup = commands.iter().position(|line| line == "ATSH 7E0").unwrap();
    let request = commands.iter().position(|line| line == "0100").unwrap();
    assert!(setup < request, "{commands:?}");
}

// ---- the restart check

/// Everything the adapter still refuses, without writing a byte, after a restart was
/// detected.
fn assert_stopped_until_reinitialised(link: &SimLink, adapter: &mut Adapter, case: &str) {
    let written = link.0.borrow().written.len();
    let transmitted = link.0.borrow().transmitted.len();
    assert!(
        matches!(
            adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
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
            adapter.set_protocol(Protocol::HsCan500Kbps),
            Err(Error::AdapterReset)
        ),
        "{case}"
    );
    assert_eq!(link.0.borrow().written.len(), written, "{case}");
    assert_eq!(link.0.borrow().transmitted.len(), transmitted, "{case}");
}

/// Makes the simulated adapter restart without a word once it has answered `commands`
/// more commands.
fn restart_silently_after(link: &SimLink, commands: usize) {
    let mut sim = link.0.borrow_mut();
    match commands {
        0 => sim.silent_restart(),
        _ => sim.silent_restart_in = Some(commands),
    }
}

#[test]
fn the_restart_check_is_on_from_the_start_and_is_the_callers_to_change() {
    let (link, mut adapter) = vehicle();
    assert_eq!(RestartCheck::default(), RestartCheck::BeforeEachRequest);
    assert_eq!(adapter.restart_check(), RestartCheck::BeforeEachRequest);
    let from = mark(&link);
    adapter.set_restart_check(RestartCheck::Off);
    assert_eq!(adapter.restart_check(), RestartCheck::Off);
    adapter.set_restart_check(RestartCheck::BeforeEachRequest);
    assert_eq!(adapter.restart_check(), RestartCheck::BeforeEachRequest);
    assert_eq!(mark(&link), from, "the setting is not sent to the adapter");

    // It is a setting of the driver: reinitialising the adapter leaves it alone.
    adapter.set_restart_check(RestartCheck::Off);
    adapter.reinitialise().unwrap();
    assert_eq!(adapter.restart_check(), RestartCheck::Off);
    adapter.set_restart_check(RestartCheck::BeforeEachRequest);
    adapter.reinitialise().unwrap();
    assert_eq!(adapter.restart_check(), RestartCheck::BeforeEachRequest);
}

#[test]
fn the_check_is_the_target_identifier_sent_again_directly_before_every_request() {
    let (link, mut adapter) = vehicle();
    let charger = CanTarget::physical(id(0x744), id(0x7AE)).unwrap();
    for (target, request, line, check) in [
        (engine_target(), [0x01, 0x00], "0100", "ATSH 7E0"),
        (engine_target(), [0x3E, 0x00], "3E00", "ATSH 7E0"),
        (
            CanTarget::obd_functional(),
            [0x01, 0x00],
            "0100",
            "ATSH 7DF",
        ),
        (
            CanTarget::obd_functional(),
            [0x09, 0x02],
            "0902",
            "ATSH 7DF",
        ),
        (charger, [0x22, 0x1D], "221D", "ATSH 744"),
    ] {
        let from = mark(&link);
        adapter.can_request(&target, &read(&request)).unwrap();
        let commands = sent(&link, from);
        assert_eq!(
            commands[commands.len() - 2..],
            [check, line],
            "{commands:?}"
        );
        // The request is with the adapter one millisecond after the check, on the
        // simulated clock: the time the driver spends looking for unprompted input.
        // Writing and the reply's way back take no time there.
        let received = &link.0.borrow().received_at;
        assert_eq!(
            received[received.len() - 1] - received[received.len() - 2],
            ms(1)
        );
    }
    // The check does not disturb what the setup arranged: a long answer still draws its
    // flow control frame on the paired identifier, and other units are still not heard.
    link.0.borrow_mut().transmitted.clear();
    let answers = adapter
        .can_request(&charger, &read(&[0x22, 0x1D, 0xD0]))
        .unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x744, single_frame(&[0x22, 0x1D, 0xD0])),
            (0x744, FLOW_CONTROL.to_vec())
        ]
    );
}

#[test]
fn with_the_check_off_nothing_stands_between_the_setup_and_the_request() {
    let (link, mut adapter) = vehicle();
    adapter.set_restart_check(RestartCheck::Off);
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x09, 0x02]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
            "0100",
            "0902"
        ]
    );
    // Turned back on, it applies to the very next request, on the setup already there.
    adapter.set_restart_check(RestartCheck::BeforeEachRequest);
    let from = mark(&link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(sent(&link, from), ["ATSH 7E0", "0100"]);
}

#[test]
fn with_the_check_on_a_silent_restart_at_any_point_up_to_the_check_keeps_the_request_off_the_bus() {
    let charger = CanTarget::physical(id(0x744), id(0x7AE)).unwrap();
    // The target, how many commands its setup takes, and whether it is set up already.
    for (target, setup, cached) in [
        (engine_target(), 6, false),
        (engine_target(), 6, true),
        (charger, 6, false),
        (charger, 6, true),
        (CanTarget::obd_functional(), 5, false),
        (CanTarget::obd_functional(), 5, true),
    ] {
        // Before the check is answered there are the setup commands, if the setup is
        // still to be sent, and the check itself.
        let before_the_check_is_answered = if cached { 0 } else { setup };
        for point in 0..=before_the_check_is_answered {
            let case = format!("{target:?}, cached {cached}, after {point} commands");
            let (link, mut adapter) = vehicle();
            if cached {
                adapter.can_request(&target, &read(&[0x01, 0x00])).unwrap();
            }
            link.0.borrow_mut().transmitted.clear();
            restart_silently_after(&link, point);
            let from = mark(&link);
            assert!(
                matches!(
                    adapter.can_request(&target, &read(&[0x22, 0xF1, 0x90])),
                    Err(Error::AdapterReset)
                ),
                "{case}"
            );
            assert!(link.0.borrow().transmitted.is_empty(), "{case}");
            assert_eq!(link.0.borrow().count("22F190"), 0, "{case}");
            // The command after the restart came back echoed, and nothing followed it.
            assert_eq!(sent(&link, from).len(), point + 1, "{case}");
            assert_stopped_until_reinitialised(&link, &mut adapter, &case);
        }
    }
}

#[test]
fn with_the_check_on_a_silent_restart_on_a_29_bit_protocol_keeps_the_request_off_the_bus() {
    for (cached, points) in [(false, 6), (true, 0)] {
        for point in 0..=points {
            let (link, mut adapter) = vehicle_29bit();
            if cached {
                adapter
                    .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
                    .unwrap();
            }
            link.0.borrow_mut().transmitted.clear();
            restart_silently_after(&link, point);
            assert!(matches!(
                adapter.can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90])),
                Err(Error::AdapterReset)
            ));
            assert!(
                link.0.borrow().transmitted.is_empty(),
                "cached {cached}, after {point} commands"
            );
        }
    }
}

#[test]
fn with_the_check_off_a_silent_restart_after_the_setup_broadcasts_the_request() {
    // Unchanged by the check being there to turn on: a restart during the setup shows in
    // the echo of the next setup command, and one after the last setup command does not
    // show until the request has gone out on the functional address.
    for point in 0..=6 {
        let (link, mut adapter) = vehicle();
        adapter.set_restart_check(RestartCheck::Off);
        restart_silently_after(&link, point);
        assert!(matches!(
            adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
            Err(Error::AdapterReset)
        ));
        let transmitted = link.0.borrow().transmitted.clone();
        if point < 6 {
            assert!(transmitted.is_empty(), "after {point} commands");
            assert_eq!(link.0.borrow().count("0100"), 0);
        } else {
            assert_eq!(transmitted, [(0x7DF, single_frame(&[0x01, 0x00]))]);
        }
        assert_stopped_until_reinitialised(&link, &mut adapter, "check off");
    }
}

#[test]
fn a_silent_restart_between_the_check_and_the_request_is_not_seen_until_the_request_is_out() {
    // What the check cannot do. The adapter answers the check and then restarts without
    // a word, so the request reaches it on its defaults.
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().transmitted.clear();
    link.0.borrow_mut().silent_restart_after = Some("ATSH7E0".into());
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(sent(&link, from), ["ATSH 7E0", "22F190"]);
    // The request is broadcast on the functional address, and the engine's first frame is
    // answered with a flow control frame on its answering identifier minus 8. Nothing
    // else goes out, then or later.
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7DF, single_frame(&[0x22, 0xF1, 0x90])),
            (0x7E0, FLOW_CONTROL.to_vec())
        ]
    );
    assert_stopped_until_reinitialised(&link, &mut adapter, "after the check");

    // The same during a first request to a target, after the setup and the check.
    let (link, mut adapter) = vehicle();
    restart_silently_after(&link, 7);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(
        link.0.borrow().transmitted,
        [(0x7DF, single_frame(&[0x01, 0x00]))]
    );

    // And with 29-bit identifiers, on the 29-bit functional address.
    let (link, mut adapter) = vehicle_29bit();
    adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().transmitted.clear();
    link.0.borrow_mut().silent_restart_after = Some("ATSH18DA10F1".into());
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DB33F1, single_frame(&[0x22, 0xF1, 0x90])),
            (0x18DA10F1, FLOW_CONTROL.to_vec())
        ]
    );
}

#[test]
fn a_restart_between_the_check_and_the_request_is_caught_when_its_banner_arrives_in_time() {
    for read_chunk in [1, 7, 512] {
        let (link, mut adapter) = vehicle();
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        {
            let mut sim = link.0.borrow_mut();
            sim.transmitted.clear();
            sim.read_chunk = read_chunk;
            sim.restart_after = Some("ATSH7E0".into());
        }
        let from = mark(&link);
        assert!(
            matches!(
                adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90])),
                Err(Error::AdapterReset)
            ),
            "{read_chunk}"
        );
        assert_eq!(sent(&link, from), ["ATSH 7E0"], "{read_chunk}");
        assert!(link.0.borrow().transmitted.is_empty(), "{read_chunk}");
        assert_stopped_until_reinitialised(&link, &mut adapter, "banner after the check");
    }
}

/// What a check that did not pass has to lead to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum CheckFailure {
    /// A restart: everything stops until the adapter is initialised again.
    Restart,
    /// The adapter's own fault message.
    Fault(Fault),
    /// A reply that is not the one expected.
    Unexpected,
    Timeout,
}

#[test]
fn a_check_answered_with_anything_but_an_unechoed_ok_keeps_the_request_off_the_bus() {
    type Arrange = fn(&mut SimLink);
    fn answer(link: &mut SimLink, lines: &[&str]) {
        let lines = lines.iter().map(|line| line.to_string()).collect();
        // Only the check is answered this way: the setup that follows a check that did
        // not pass gets the adapter's usual answer.
        link.0
            .borrow_mut()
            .overrides_once
            .push(("ATSH7E0".into(), lines));
    }
    let cases: [(&str, Arrange, CheckFailure); 15] = [
        // The echo: the adapter repeats the command before an otherwise good answer.
        (
            "echoed",
            |link| {
                typed(link, "ATE1");
            },
            CheckFailure::Restart,
        ),
        // The answer itself.
        (
            "refused",
            |link| answer(link, &["?"]),
            CheckFailure::Fault(Fault::UnknownCommand),
        ),
        (
            "another word",
            |link| answer(link, &["FINE"]),
            CheckFailure::Unexpected,
        ),
        (
            "lower case",
            |link| answer(link, &["ok"]),
            CheckFailure::Unexpected,
        ),
        (
            "more after OK on the line",
            |link| answer(link, &["OK 7E0"]),
            CheckFailure::Unexpected,
        ),
        (
            "a frame line",
            |link| answer(link, &["7E88064100BE3FA81355"]),
            CheckFailure::Unexpected,
        ),
        (
            "interrupted",
            |link| answer(link, &["STOPPED"]),
            CheckFailure::Fault(Fault::Stopped),
        ),
        // The number of lines.
        (
            "nothing before the prompt",
            |link| answer(link, &[]),
            CheckFailure::Unexpected,
        ),
        (
            "a line after OK",
            |link| answer(link, &["OK", "OK"]),
            CheckFailure::Unexpected,
        ),
        (
            "a line before OK",
            |link| answer(link, &["7E88064100BE3FA81355", "OK"]),
            CheckFailure::Unexpected,
        ),
        // A restart in or around the answer.
        (
            "a low voltage reset reported",
            |link| answer(link, &["LV RESET"]),
            CheckFailure::Restart,
        ),
        (
            "a banner in place of the answer",
            |link| link.0.borrow_mut().restart_on = Some("ATSH7E0".into()),
            CheckFailure::Restart,
        ),
        (
            "a banner after OK and before the prompt",
            |link| answer(link, &["OK", "", "ELM327 v1.4b"]),
            CheckFailure::Restart,
        ),
        // What follows the prompt, and an answer that does not come.
        (
            "input after the prompt",
            |link| {
                let mut sim = link.0.borrow_mut();
                sim.read_chunk = 512;
                sim.noise_after = Some(("ATSH7E0".into(), b"7E8 03 41 0C 00\r\r>".to_vec()));
            },
            CheckFailure::Unexpected,
        ),
        (
            "no answer",
            |link| link.0.borrow_mut().hang_on = Some("ATSH7E0".into()),
            CheckFailure::Timeout,
        ),
    ];
    for (name, arrange, expected) in cases {
        let (mut link, mut adapter) = vehicle();
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        link.0.borrow_mut().transmitted.clear();
        arrange(&mut link);
        let from = mark(&link);
        let failure = match adapter.can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90])) {
            Err(Error::AdapterReset) => CheckFailure::Restart,
            Err(Error::Fault { command, fault }) => {
                assert_eq!(command, "ATSH 7E0", "{name}");
                CheckFailure::Fault(fault)
            }
            Err(Error::UnexpectedReply { .. }) => CheckFailure::Unexpected,
            Err(Error::Timeout { command }) => {
                assert_eq!(command, "ATSH 7E0", "{name}");
                CheckFailure::Timeout
            }
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(failure, expected, "{name}");
        assert_eq!(link.0.borrow().count("22F190"), 0, "{name}");
        assert!(link.0.borrow().transmitted.is_empty(), "{name}");
        assert_eq!(sent(&link, from)[0], "ATSH 7E0", "{name}");

        link.0.borrow_mut().hang_on = None;
        if expected == CheckFailure::Restart {
            assert_stopped_until_reinitialised(&link, &mut adapter, name);
        } else {
            // Nothing is taken on trust after a check that did not pass: the next request
            // sets the target up from the start and checks again.
            assert_the_next_request_sets_its_target_up(&link, &mut adapter, name);
        }
    }
}

#[test]
fn input_between_the_setup_and_the_check_makes_the_driver_set_up_and_check_again() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().noise_after =
        Some(("STCFCPA7E0,7E8".into(), b"7E8 03 41 0C 00\r\r>".to_vec()));
    let from = mark(&link);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
    let commands = sent(&link, from);
    // The check that followed the resynchronisation was answered well, but it stood on a
    // setup from before it, so no request went out on it.
    assert_eq!(commands.iter().filter(|line| *line == "0100").count(), 1);
    assert_eq!(commands.iter().filter(|line| *line == "STFAC").count(), 2);
    assert!(
        commands.ends_with(&ENGINE_SETUP_AND_REQUEST.map(String::from)),
        "{commands:?}"
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [(0x7E0, single_frame(&[0x01, 0x00]))]
    );
}

#[test]
fn an_adapter_that_is_never_idle_between_the_setup_and_the_check_is_given_up_on() {
    let (link, mut adapter) = vehicle();
    // Something arrives after every setup, so every check is preceded by a
    // resynchronisation and none of them can be relied on.
    link.0.borrow_mut().noise_after_every = Some(("STCFCPA7E0,7E8".into(), b"noise\r\r>".to_vec()));
    match adapter.can_request(&engine_target(), &read(&[0x01, 0x00])) {
        Err(Error::UnexpectedReply { command, reply }) => {
            assert_eq!(command, "setup for 7E0");
            assert!(reply.contains("would not stay idle"), "{reply}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(link.0.borrow().count("STFAC"), 3);
    assert_eq!(link.0.borrow().count("0100"), 0);
    assert!(link.0.borrow().transmitted.is_empty());
}

// ---- 29-bit identifiers

fn engine_29bit() -> Ecu {
    Ecu::new_29bit(0x10)
        .answer(&[0x01, 0x00], &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])
        .answer(&[0x09, 0x02], &number_answer())
        .answer(
            &[0x22, 0xF1, 0x90],
            &[&[0x62, 0xF1, 0x90][..], NUMBER].concat(),
        )
        .answer(&[0x22, 0x02, 0x00], &long_answer())
        .answer(&[0x22, 0x0F, 0xFF], &longest_answer())
}

fn gearbox_29bit() -> Ecu {
    Ecu::new_29bit(0x18)
        .answer(&[0x01, 0x00], &[0x41, 0x00, 0x80, 0x00, 0x00, 0x01])
        .answer(
            &[0x09, 0x02],
            &[&[0x49, 0x02, 0x01][..], b"GEARBOX-SIM-NUM-2"].concat(),
        )
}

/// A unit that does not answer the functional address.
fn body_29bit() -> Ecu {
    let mut body = Ecu::new_29bit(0x40).answer(
        &[0x22, 0x1D, 0xD0],
        &[&[0x62, 0x1D, 0xD0][..], &[7u8; 20]].concat(),
    );
    body.functional = false;
    body
}

fn extended(raw: u32) -> CanId {
    CanId::extended(raw).unwrap()
}

fn engine_target_29bit() -> CanTarget {
    CanTarget::physical(extended(0x18DA10F1), extended(0x18DAF110)).unwrap()
}

/// A bus carrying control units with 29-bit identifiers and, beside them, the ones with
/// 11-bit identifiers, with a 29-bit protocol selected.
fn vehicle_29bit_with(prepare: impl FnOnce(&mut Sim)) -> (SimLink, Adapter) {
    let (link, mut adapter) = vehicle_with(|sim| {
        sim.bus
            .as_mut()
            .unwrap()
            .extend([engine_29bit(), gearbox_29bit(), body_29bit()]);
        prepare(sim);
    });
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    (link, adapter)
}

fn vehicle_29bit() -> (SimLink, Adapter) {
    vehicle_29bit_with(|_| {})
}

#[test]
fn the_29_bit_presets_are_selected_as_documented() {
    let (link, mut adapter) = vehicle();
    let from = mark(&link);
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    adapter.set_protocol(Protocol::HsCan250Kbps29Bit).unwrap();
    assert_eq!(sent(&link, from), ["STP 34", "STP 36"]);
}

#[test]
fn a_29_bit_physical_request_sets_up_the_target_then_sends_the_bytes() {
    let (link, mut adapter) = vehicle_29bit();
    let from = mark(&link);
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DA10F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF110, 1FFFFFFF",
            "STCFCPA 18DA10F1, 18DAF110",
            "ATSH 18DA10F1",
            "0100"
        ]
    );
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].id, 0x18DAF110);
    assert_eq!(answers[0].data, [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]);
    assert_eq!(
        link.0.borrow().transmitted,
        [(0x18DA10F1, single_frame(&[0x01, 0x00]))]
    );
}

#[test]
fn a_29_bit_functional_request_sets_up_the_obd_response_range() {
    let (link, mut adapter) = vehicle_29bit();
    let from = mark(&link);
    let answers = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DB33F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF100, 1FFFFF00",
            "ATSH 18DB33F1",
            "0100"
        ]
    );
    // The units with 11-bit identifiers on the same bus do not hear a 29-bit request.
    assert_eq!(
        answers.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x18DAF110, 0x18DAF118]
    );
    assert_eq!(answers[0].data, [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]);
    assert_eq!(
        link.0.borrow().transmitted,
        [(0x18DB33F1, single_frame(&[0x01, 0x00]))]
    );
}

#[test]
fn multi_frame_answers_on_a_29_bit_physical_target_are_reassembled() {
    let (link, mut adapter) = vehicle_29bit();
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90]))
        .unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].id, 0x18DAF110);
    assert_eq!(answers[0].data, [&[0x62, 0xF1, 0x90][..], NUMBER].concat());
    // The flow control frame goes out on the request identifier.
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DA10F1, single_frame(&[0x22, 0xF1, 0x90])),
            (0x18DA10F1, FLOW_CONTROL.to_vec())
        ]
    );
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x22, 0x02, 0x00]))
        .unwrap();
    assert_eq!(answers[0].data, long_answer());
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x22, 0x0F, 0xFF]))
        .unwrap();
    assert_eq!(answers[0].data, longest_answer());

    // A unit that only answers when addressed physically.
    let body = CanTarget::physical(extended(0x18DA40F1), extended(0x18DAF140)).unwrap();
    link.0.borrow_mut().transmitted.clear();
    let answers = adapter
        .can_request(&body, &read(&[0x22, 0x1D, 0xD0]))
        .unwrap();
    assert_eq!(answers[0].id, 0x18DAF140);
    assert_eq!(answers[0].data.len(), 23);
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DA40F1, single_frame(&[0x22, 0x1D, 0xD0])),
            (0x18DA40F1, FLOW_CONTROL.to_vec())
        ]
    );
}

#[test]
fn multi_frame_answers_on_the_29_bit_functional_target_are_reassembled() {
    let (link, mut adapter) = vehicle_29bit();
    let mut numbers = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x09, 0x02]))
        .unwrap();
    numbers.sort_by_key(|m| m.id);
    assert_eq!(
        numbers.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x18DAF110, 0x18DAF118]
    );
    assert_eq!(numbers[0].data, number_answer());
    assert_eq!(&numbers[1].data[3..], b"GEARBOX-SIM-NUM-2");
    // Each answering unit gets its flow control frame on its own physical identifier.
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DB33F1, single_frame(&[0x09, 0x02])),
            (0x18DA10F1, FLOW_CONTROL.to_vec()),
            (0x18DA18F1, FLOW_CONTROL.to_vec())
        ]
    );
}

#[test]
fn a_29_bit_physical_target_hears_only_its_own_control_unit() {
    let (link, mut adapter) = vehicle_29bit();
    // Traffic that is not diagnostic, and a diagnostic answer from another unit.
    link.0.borrow_mut().chatter_extended = vec![
        (0x18FEEE00, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0]),
        (0x18DAF119, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0]),
    ];
    let from = mark(&link);
    let heard = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        heard.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x18DAF110, 0x18DAF118, 0x18DAF119]
    );
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DB33F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF100, 1FFFFF00",
            "ATSH 18DB33F1",
            "0100"
        ]
    );

    let gearbox = CanTarget::physical(extended(0x18DA18F1), extended(0x18DAF118)).unwrap();
    let from = mark(&link);
    let heard = adapter.can_request(&gearbox, &read(&[0x01, 0x00])).unwrap();
    assert_eq!(heard.iter().map(|m| m.id).collect::<Vec<_>>(), [0x18DAF118]);
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DA18F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF118, 1FFFFFFF",
            "STCFCPA 18DA18F1, 18DAF118",
            "ATSH 18DA18F1",
            "0100"
        ]
    );

    let nobody = CanTarget::physical(extended(0x18DA77F1), extended(0x18DAF177)).unwrap();
    let from = mark(&link);
    assert!(adapter
        .can_request(&nobody, &read(&[0x01, 0x00]))
        .unwrap()
        .is_empty());
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DA77F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF177, 1FFFFFFF",
            "STCFCPA 18DA77F1, 18DAF177",
            "ATSH 18DA77F1",
            "0100"
        ]
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DB33F1, single_frame(&[0x01, 0x00])),
            (0x18DA18F1, single_frame(&[0x01, 0x00])),
            (0x18DA77F1, single_frame(&[0x01, 0x00]))
        ]
    );
}

#[test]
fn a_frame_from_outside_a_29_bit_target_is_an_error() {
    let foreign = [
        // Not diagnostic at all, then a diagnostic answer from another unit, then a
        // request from the tester's own address.
        (engine_target_29bit(), 0x18FEEE00u32),
        (engine_target_29bit(), 0x18DAF118),
        (engine_target_29bit(), 0x18DA10F1),
        (CanTarget::obd_functional_29bit(), 0x18FEEE00),
        (CanTarget::obd_functional_29bit(), 0x18DBF110),
        (CanTarget::obd_functional_29bit(), 0x0CDAF110),
        (CanTarget::obd_functional_29bit(), 0x000007E8),
    ];
    for (target, id) in foreign {
        let (link, mut adapter) = vehicle_29bit();
        link.0.borrow_mut().ignore_filters = true;
        link.0.borrow_mut().chatter_extended = vec![(id, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0])];
        let result = adapter.can_request(&target, &read(&[0x01, 0x00]));
        match result {
            Err(Error::UnexpectedReply { reply, .. }) => {
                // The identifier is named with all eight digits.
                assert!(reply.contains(&format!("frame from {id:08X},")), "{reply}");
            }
            other => panic!("{id:08X}: {other:?}"),
        }
        // The target is set up again for the next request.
        link.0.borrow_mut().ignore_filters = false;
        let from = mark(&link);
        adapter.can_request(&target, &read(&[0x01, 0x00])).unwrap();
        assert!(sent(&link, from)[0].starts_with("ATSH 18D"), "{id:08X}");
    }
}

#[test]
fn a_target_is_refused_on_a_protocol_with_identifiers_of_another_length() {
    let short = [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::MsCan125Kbps,
    ];
    let long = [Protocol::HsCan500Kbps29Bit, Protocol::HsCan250Kbps29Bit];
    let cases = [
        (engine_target(), &long[..]),
        (CanTarget::obd_functional(), &long[..]),
        (engine_target_29bit(), &short[..]),
        (CanTarget::obd_functional_29bit(), &short[..]),
    ];
    for (target, protocols) in cases {
        for protocol in protocols {
            // The simulated adapter, like the real one, would accept this target's header
            // on this protocol. Only the driver stands in the way.
            let (link, mut adapter) = vehicle_29bit();
            adapter.set_protocol(*protocol).unwrap();
            let from = mark(&link);
            let written = link.0.borrow().written.len();
            let result = adapter.can_request(&target, &read(&[0x01, 0x00]));
            assert!(
                matches!(result, Err(Error::RequestRefused(_))),
                "{target:?} on {protocol:?}: {result:?}"
            );
            assert_eq!(mark(&link), from, "{target:?} on {protocol:?}");
            assert_eq!(
                link.0.borrow().written.len(),
                written,
                "not one byte is written to the adapter"
            );
            assert!(link.0.borrow().transmitted.is_empty());
        }
    }
}

#[test]
fn a_refused_target_does_not_replace_the_one_the_adapter_is_set_up_for() {
    let (link, mut adapter) = vehicle_29bit();
    adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::RequestRefused(_))
    ));
    let from = mark(&link);
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(answers[0].id, 0x18DAF110);
    // Nothing was sent for the refused target, so the setup in the adapter still stands.
    assert_eq!(sent(&link, from), ["ATSH 18DA10F1", "0100"]);
}

#[test]
fn one_adapter_moves_between_11_bit_and_29_bit_protocols() {
    let (link, mut adapter) = vehicle_29bit();
    let from = mark(&link);
    let long = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x09, 0x02]))
        .unwrap();
    assert_eq!(
        long.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x18DAF110, 0x18DAF118]
    );
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DB33F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF100, 1FFFFF00",
            "ATSH 18DB33F1",
            "0902"
        ]
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DB33F1, single_frame(&[0x09, 0x02])),
            (0x18DA10F1, FLOW_CONTROL.to_vec()),
            (0x18DA18F1, FLOW_CONTROL.to_vec())
        ]
    );

    // 29-bit to 11-bit: nothing of the 29-bit setup is relied on.
    link.0.borrow_mut().transmitted.clear();
    let from = mark(&link);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let short = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x09, 0x02]))
        .unwrap();
    assert_eq!(
        short.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x7E8, 0x7E9]
    );
    assert_eq!(
        sent(&link, from),
        [
            "STP 33",
            "ATSH 7DF",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7F8",
            "ATSH 7DF",
            "0902"
        ]
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7DF, single_frame(&[0x09, 0x02])),
            (0x7E0, FLOW_CONTROL.to_vec()),
            (0x7E1, FLOW_CONTROL.to_vec())
        ]
    );

    // 11-bit to 29-bit at the other bit rate, one control unit.
    link.0.borrow_mut().transmitted.clear();
    let from = mark(&link);
    adapter.set_protocol(Protocol::HsCan250Kbps29Bit).unwrap();
    let answers = adapter
        .can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90]))
        .unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].id, 0x18DAF110);
    assert_eq!(answers[0].data.len(), 20);
    assert_eq!(
        sent(&link, from),
        [
            "STP 36",
            "ATSH 18DA10F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF110, 1FFFFFFF",
            "STCFCPA 18DA10F1, 18DAF110",
            "ATSH 18DA10F1",
            "22F190"
        ]
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DA10F1, single_frame(&[0x22, 0xF1, 0x90])),
            (0x18DA10F1, FLOW_CONTROL.to_vec())
        ]
    );

    // And back to one control unit with 11-bit identifiers.
    link.0.borrow_mut().transmitted.clear();
    let from = mark(&link);
    adapter.set_protocol(Protocol::HsCan250Kbps).unwrap();
    let answers = adapter
        .can_request(&engine_target(), &read(&[0x22, 0xF1, 0x90]))
        .unwrap();
    assert_eq!(answers[0].id, 0x7E8);
    assert_eq!(
        sent(&link, from),
        [
            "STP 35",
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
            "ATSH 7E0",
            "22F190"
        ]
    );
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x7E0, single_frame(&[0x22, 0xF1, 0x90])),
            (0x7E0, FLOW_CONTROL.to_vec())
        ]
    );
}

/// Sends one command straight to a simulated adapter and returns everything it prints.
fn typed(link: &mut SimLink, command: &str) -> String {
    link.write_all(format!("{command}\r").as_bytes()).unwrap();
    let mut reply = Vec::new();
    let mut buffer = [0u8; 64];
    while !reply.contains(&b'>') {
        let count = link
            .read(&mut buffer, std::time::Duration::from_millis(1))
            .unwrap();
        assert!(count > 0, "no prompt after {command}");
        reply.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8(reply).unwrap()
}

#[test]
fn the_adapter_itself_accepts_a_header_of_the_other_length() {
    // As a real adapter does. The driver's own check is the only guard: see
    // `a_target_is_refused_on_a_protocol_with_identifiers_of_another_length`.
    let mut link = SimLink::new(Sim::new());
    for (command, expected) in [
        ("STP 34", "OK"),
        ("STPRS", "HS CAN (ISO 15765, 500K/29B)"),
        ("ATSH 7E0", "OK"),
        ("ATSH 18DA10F1", "OK"),
        ("STP 36", "OK"),
        ("STPRS", "HS CAN (ISO 15765, 250K/29B)"),
        ("STP 33", "OK"),
        ("ATSH 18DA10F1", "OK"),
        ("ATSH 7E0", "OK"),
    ] {
        let reply = typed(&mut link, command);
        assert!(reply.contains(expected), "{command}: {reply:?}");
        assert!(!reply.contains('?'), "{command}: {reply:?}");
    }
}

#[test]
fn a_29_bit_frame_that_passes_an_11_bit_filter_is_an_error_not_an_answer() {
    // A two byte filter is compared with the first two identifier bytes of a 29-bit
    // frame, so 07E8xxxx passes the filter for the 11-bit functional answers.
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().chatter_extended =
        vec![(0x07E8_1234, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0])];
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    // One control unit's filter, 07E8 exactly, is passed by 07E8xxxx as well.
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    // Frames with 11-bit identifiers do not pass a four byte filter.
    let (link, mut adapter) = vehicle_29bit();
    link.0.borrow_mut().chatter = vec![
        (0x7E8, vec![0x02, 0x50, 0x01, 0, 0, 0, 0, 0]),
        (0x0DA, vec![0xF1, 0x10, 0x01, 0, 0, 0, 0, 0]),
    ];
    let heard = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        heard.iter().map(|m| m.id).collect::<Vec<_>>(),
        [0x18DAF110, 0x18DAF118]
    );
}

#[test]
fn a_refused_29_bit_protocol_leaves_no_protocol_selected() {
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("STP34".into(), vec!["?".into()]));
    assert!(matches!(
        adapter.set_protocol(Protocol::HsCan500Kbps29Bit),
        Err(Error::Fault {
            fault: Fault::UnknownCommand,
            ..
        })
    ));
    // The 11-bit protocol selected before is not fallen back on either.
    for target in [
        engine_target_29bit(),
        CanTarget::obd_functional_29bit(),
        engine_target(),
    ] {
        let from = mark(&link);
        assert!(matches!(
            adapter.can_request(&target, &read(&[0x01, 0x00])),
            Err(Error::RequestRefused(_))
        ));
        assert_eq!(mark(&link), from, "{target:?}");
    }
    assert!(link.0.borrow().transmitted.is_empty());
}

#[test]
fn a_reply_line_is_read_with_the_identifier_length_of_the_protocol() {
    // An 11-bit frame line in answer to a request on a 29-bit protocol, and the reverse.
    let (link, mut adapter) = vehicle_29bit();
    link.0
        .borrow_mut()
        .overrides
        .push(("0100".into(), vec!["7E87064100BE3FA813".into()]));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("0100".into(), vec!["18DAF1107064100BE3FA813".into()]));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    // A line that is whole under both lengths is read as the protocol says, and then it
    // is a frame from outside the target.
    let (link, mut adapter) = vehicle_29bit();
    link.0
        .borrow_mut()
        .overrides
        .push(("0100".into(), vec!["000007E87064100BE3FA813".into()]));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00])),
        Err(Error::UnexpectedReply { .. })
    ));
}

#[test]
fn the_length_digit_on_by_default_does_not_break_29_bit_answers() {
    let (_, mut adapter) = vehicle_29bit_with(|sim| sim.default_length_digit = true);
    assert_eq!(
        adapter
            .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
            .unwrap()[0]
            .id,
        0x18DAF110
    );
}

#[test]
fn a_29_bit_setup_command_answered_with_anything_but_ok_fails_the_request() {
    for (command, functional) in [
        ("ATSH18DA10F1", false),
        ("STFFCA18DAF110,1FFFFFFF", false),
        ("STCFCPA18DA10F1,18DAF110", false),
        ("ATSH18DB33F1", true),
        ("STFFCA18DAF100,1FFFFF00", true),
    ] {
        let (link, mut adapter) = vehicle_29bit();
        link.0
            .borrow_mut()
            .overrides
            .push((command.into(), vec!["?".into()]));
        let target = if functional {
            CanTarget::obd_functional_29bit()
        } else {
            engine_target_29bit()
        };
        assert!(
            adapter.can_request(&target, &read(&[0x01, 0x00])).is_err(),
            "{command}"
        );
        assert_eq!(link.0.borrow().count("0100"), 0, "{command}");
        assert!(link.0.borrow().transmitted.is_empty(), "{command}");
    }
}

#[test]
fn a_missing_consecutive_frame_from_a_29_bit_unit_is_an_error() {
    let (link, mut adapter) = vehicle_29bit();
    link.0.borrow_mut().drop_consecutive = Some(1);
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::Reassembly(_))
    ));
}

#[test]
fn a_restart_with_no_banner_on_a_29_bit_protocol_is_caught_by_the_first_reply() {
    let (link, mut adapter) = vehicle_29bit();
    adapter.set_restart_check(RestartCheck::Off);
    adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().silent_restart();
    link.0.borrow_mut().transmitted.clear();

    // With the restart check off, the restarted adapter, back on its defaults, broadcasts
    // the request on the 29-bit functional identifier and answers the engine's first frame with a flow control
    // frame. Then the echo in its reply gives the restart away.
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x22, 0xF1, 0x90])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(
        link.0.borrow().transmitted,
        [
            (0x18DB33F1, single_frame(&[0x22, 0xF1, 0x90])),
            (0x18DA10F1, FLOW_CONTROL.to_vec())
        ]
    );
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &read(&[0x01, 0x00])),
        Err(Error::AdapterReset)
    ));
    assert_eq!(mark(&link), from);
}

// ---- time

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

/// Shortens the host's waits so a test of them takes milliseconds: nothing extra for
/// "response pending", 150 ms of slack, and five seconds in all.
fn short_waits(adapter: &mut Adapter) {
    adapter.set_host_timing(Duration::ZERO, ms(150), Duration::from_secs(5));
}

#[test]
fn a_slow_adapter_is_waited_for() {
    let (link, mut adapter) = vehicle();
    link.0.borrow_mut().reply_delay = std::time::Duration::from_millis(300);
    assert_eq!(adapter.voltage().unwrap(), 12.6);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn initialisation_copes_with_a_slow_adapter() {
    let mut sim = Sim::new();
    sim.reply_delay = std::time::Duration::from_millis(120);
    assert!(Adapter::with_link(Box::new(SimLink::new(sim))).is_ok());
}

#[test]
fn a_longer_response_timeout_extends_how_long_a_request_is_waited_for() {
    let (link, mut adapter) = vehicle();
    short_waits(&mut adapter);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    // The reply takes 1200 ms. The default response timeout allows 252 ms of silence.
    link.0.borrow_mut().reply_delay = ms(1200);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::Timeout { .. })
    ));
    link.0.borrow_mut().reply_delay = Duration::ZERO;
    // A 2000 ms response timeout allows 2150 ms.
    adapter.set_response_timeout(2000).unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().reply_delay = ms(1200);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
}

// ---- answers that take their time

const PENDING: [u8; 3] = [0x7F, 0x22, 0x78];
const SLOW_ANSWER: [u8; 4] = [0x62, 0xF1, 0x00, 0x2A];
const SLOW_SHORT: [u8; 3] = [0x22, 0xF1, 0x00];
const SLOW_LONG: [u8; 3] = [0x22, 0xF1, 0x01];
const SLOW_NEVER: [u8; 3] = [0x22, 0xF1, 0x02];

fn slow_long_answer() -> Vec<u8> {
    [&[0x62, 0xF1, 0x01][..], NUMBER].concat()
}

/// A control unit that answers "response pending" at each of the `pending` times and
/// starts its answer at `answer`, in milliseconds from the request. One of its requests
/// is never answered beyond the pending answers.
fn slow_unit(pending: &[u64], answer: u64) -> Ecu {
    slow_unit_at(0x7E2, 0x7EA, pending, answer)
}

fn slow_unit_at(request_id: u32, response_id: u32, pending: &[u64], answer: u64) -> Ecu {
    let mut unit = Ecu::new(request_id, response_id)
        .answer(&SLOW_SHORT, &SLOW_ANSWER)
        .answer(&SLOW_LONG, &slow_long_answer())
        .answer(&SLOW_NEVER, &[])
        .timed(pending, answer);
    unit.functional = false;
    unit
}

fn slow_target() -> CanTarget {
    CanTarget::physical(id(0x7E2), id(0x7EA)).unwrap()
}

fn vehicle_with_slow_unit(pending: &[u64], answer: u64) -> (SimLink, Adapter) {
    vehicle_with(|sim| sim.bus.as_mut().unwrap().push(slow_unit(pending, answer)))
}

/// The payloads of messages that must all come from the slow unit.
fn slow_payloads(messages: &[Message]) -> Vec<Vec<u8>> {
    assert!(messages.iter().all(|message| message.id == 0x7EA));
    messages
        .iter()
        .map(|message| message.data.clone())
        .collect()
}

#[test]
fn a_pending_answer_and_the_answer_that_follows_are_both_returned_in_order() {
    let (_, mut adapter) = vehicle_with_slow_unit(&[5], 40);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(
        slow_payloads(&messages),
        [PENDING.to_vec(), SLOW_ANSWER.to_vec()]
    );
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_LONG))
        .unwrap();
    assert_eq!(
        slow_payloads(&messages),
        [PENDING.to_vec(), slow_long_answer()]
    );
}

#[test]
fn repeated_pending_answers_are_all_returned() {
    let (_, mut adapter) = vehicle_with_slow_unit(&[5, 45, 85], 125);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(
        slow_payloads(&messages),
        [
            PENDING.to_vec(),
            PENDING.to_vec(),
            PENDING.to_vec(),
            SLOW_ANSWER.to_vec()
        ]
    );
}

#[test]
fn an_answer_after_the_adapter_stopped_listening_leaves_the_pending_answer_alone() {
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 80);
    adapter.set_response_timeout(20).unwrap();
    for request in [SLOW_SHORT, SLOW_LONG, SLOW_NEVER] {
        let messages = adapter
            .can_request(&slow_target(), &read(&request))
            .unwrap();
        assert_eq!(
            slow_payloads(&messages),
            [PENDING.to_vec()],
            "{request:02X?}"
        );
        // The answer goes by with nobody listening. It is not kept for the next request.
        link.0.borrow_mut().pass(ms(80));
    }
}

/// A vehicle whose slow unit has just been asked `SLOW_SHORT` and has answered pending
/// only: its answer reaches the bus 1000 ms after that request, which was over in 25 ms.
/// The adapter is then made to listen for 1100 ms after every frame, so a request sent
/// within the 975 ms that remain hears the answer if its filters let it through.
fn vehicle_with_an_answer_outstanding() -> (SimLink, Adapter) {
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 1000);
    adapter.set_response_timeout(20).unwrap();
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_response_timeout(1100).unwrap();
    (link, adapter)
}

fn ids_and_payloads(messages: &[Message]) -> Vec<(u32, Vec<u8>)> {
    messages
        .iter()
        .map(|message| (message.id, message.data.clone()))
        .collect()
}

#[test]
fn an_answer_that_arrives_during_the_next_request_is_returned_with_that_request() {
    let (link, mut adapter) = vehicle_with_an_answer_outstanding();
    // The next request is one the unit never answers: what comes back after its pending
    // answer is the answer to the first.
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(sent(&link, from), ["ATSH 7E2", "22F102"]);
    assert_eq!(
        slow_payloads(&messages),
        [PENDING.to_vec(), SLOW_ANSWER.to_vec()]
    );
}

#[test]
fn an_outstanding_answer_is_returned_with_a_functional_request_that_accepts_its_identifier() {
    let (link, mut adapter) = vehicle_with_an_answer_outstanding();
    let from = mark(&link);
    let messages = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 7DF",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7F8",
            "ATSH 7DF",
            "0100"
        ]
    );
    assert_eq!(
        ids_and_payloads(&messages),
        [
            (0x7E8, vec![0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]),
            (0x7E9, vec![0x41, 0x00, 0x80, 0x00, 0x00, 0x01]),
            (0x7EA, SLOW_ANSWER.to_vec()),
        ]
    );
}

#[test]
fn an_outstanding_answer_is_returned_with_a_request_to_another_unit_on_the_same_response_id() {
    // Two request identifiers can share a response identifier only outside the OBD block,
    // so the slow unit sits in the manufacturer range here: 712 answered on 77A.
    let (link, mut adapter) = vehicle_with(|sim| {
        let unit = slow_unit_at(0x712, 0x77A, &[5], 1000);
        sim.bus.as_mut().unwrap().push(unit)
    });
    adapter.set_response_timeout(20).unwrap();
    let slow = CanTarget::physical(id(0x712), id(0x77A)).unwrap();
    let messages = adapter.can_request(&slow, &read(&SLOW_SHORT)).unwrap();
    assert_eq!(ids_and_payloads(&messages), [(0x77A, PENDING.to_vec())]);
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_response_timeout(1100).unwrap();
    // The charger hears this request and answers on 7AE, which this target does not accept.
    let target = CanTarget::physical(id(0x744), id(0x77A)).unwrap();
    let from = mark(&link);
    let messages = adapter
        .can_request(&target, &read(&[0x22, 0x1D, 0xD0]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 744",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 77A, 7FF",
            "STCFCPA 744, 77A",
            "ATSH 744",
            "221DD0"
        ]
    );
    assert_eq!(ids_and_payloads(&messages), [(0x77A, SLOW_ANSWER.to_vec())]);
}

#[test]
fn an_outstanding_answer_is_not_returned_with_a_request_whose_target_does_not_accept_it() {
    let (link, mut adapter) = vehicle_with_an_answer_outstanding();
    let from = mark(&link);
    let messages = adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
            "ATSH 7E0",
            "0100"
        ]
    );
    assert_eq!(
        ids_and_payloads(&messages),
        [(0x7E8, vec![0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])]
    );
}

#[test]
fn an_outstanding_pending_answer_is_returned_with_the_next_request_too() {
    // The unit answers pending twice, 5 ms and 1000 ms after the request. The adapter
    // stops listening 25 ms after it, so the next request has 975 ms to be sent in.
    let (link, mut adapter) = vehicle_with_slow_unit(&[5, 1000], 0);
    adapter.set_response_timeout(20).unwrap();
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_response_timeout(1100).unwrap();
    // A request the unit does not answer at all.
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target(), &read(&[0x22, 0x12, 0x34]))
        .unwrap();
    assert_eq!(sent(&link, from), ["ATSH 7E2", "221234"]);
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
}

#[test]
fn an_outstanding_answer_landing_inside_a_long_answer_is_an_error() {
    let (link, mut adapter) = vehicle_with_an_answer_outstanding();
    // The long answer now starts at once and takes 700 ms between its three frames, so
    // the answer to the earlier request arrives after its first frame and before its last.
    {
        let mut sim = link.0.borrow_mut();
        let unit = sim.bus.as_mut().unwrap().last_mut().unwrap();
        unit.pending_at.clear();
        unit.answers_after = Duration::ZERO;
        unit.frame_gap = ms(700);
    }
    let from = mark(&link);
    assert!(matches!(
        adapter.can_request(&slow_target(), &read(&SLOW_LONG)),
        Err(Error::Reassembly(_))
    ));
    assert_eq!(sent(&link, from), ["ATSH 7E2", "22F101"]);
    assert_eq!(
        link.0.borrow().transmitted.last().unwrap(),
        &(0x7E2, FLOW_CONTROL.to_vec())
    );
}

#[test]
fn an_answer_outstanding_after_a_host_timeout_is_returned_with_the_next_request() {
    // The adapter keeps listening for three seconds after the pending answer, and the
    // host allows 120 ms of silence. The answer comes 1500 ms after the request.
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 1500);
    link.0.borrow_mut().pending_wait = Some(ms(3000));
    adapter.set_response_timeout(20).unwrap();
    adapter.set_host_timing(Duration::ZERO, ms(100), Duration::from_secs(5));
    assert!(matches!(
        adapter.can_request(&slow_target(), &read(&SLOW_SHORT)),
        Err(Error::Timeout { .. })
    ));

    // The next request interrupts the adapter, sets the target up again, and is still
    // being listened to when that answer arrives.
    link.0.borrow_mut().pending_wait = Some(ms(1500));
    adapter.set_host_timing(ms(2000), ms(500), Duration::from_secs(10));
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(link.0.borrow().interrupted, 1);
    let commands = sent(&link, from);
    let setup = commands.iter().rposition(|line| line == "ATSH 7E2");
    assert!(setup.is_some(), "{commands:?}");
    assert_eq!(commands.last().unwrap(), "22F102");
    assert_eq!(
        slow_payloads(&messages),
        [PENDING.to_vec(), SLOW_ANSWER.to_vec()]
    );
}

#[test]
fn adaptive_timing_can_end_the_wait_before_the_answer_and_a_fixed_timeout_does_not() {
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 40);
    // Quick answers teach the adapter to stop listening soon after a frame.
    for _ in 0..2 {
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
    }
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
    // Let the answer to that request go by.
    link.0.borrow_mut().pass(ms(40));

    let from = mark(&link);
    adapter.set_adaptive_timing(false).unwrap();
    assert_eq!(sent(&link, from), ["ATAT0"]);
    for (request, answer) in [
        (SLOW_SHORT, SLOW_ANSWER.to_vec()),
        (SLOW_LONG, slow_long_answer()),
    ] {
        let messages = adapter
            .can_request(&slow_target(), &read(&request))
            .unwrap();
        assert_eq!(slow_payloads(&messages), [PENDING.to_vec(), answer]);
    }
}

#[test]
fn adaptive_timing_is_switched_with_the_documented_commands_and_a_refusal_is_an_error() {
    let (link, mut adapter) = vehicle();
    let from = mark(&link);
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_adaptive_timing(true).unwrap();
    assert_eq!(sent(&link, from), ["ATAT0", "ATAT1"]);
    link.0
        .borrow_mut()
        .overrides
        .push(("ATAT0".into(), vec!["?".into()]));
    assert!(matches!(
        adapter.set_adaptive_timing(false),
        Err(Error::Fault {
            fault: Fault::UnknownCommand,
            ..
        })
    ));
}

#[test]
fn an_adapter_that_waits_longer_after_a_pending_answer_is_waited_for() {
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 150);
    link.0.borrow_mut().pending_wait = Some(ms(200));
    adapter.set_response_timeout(20).unwrap();
    // 1600 ms of silence is allowed. Without the allowance for pending answers it would
    // be 120 ms, and the adapter prints nothing for 145 ms.
    adapter.set_host_timing(ms(1500), ms(100), Duration::from_secs(5));
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(
        slow_payloads(&messages),
        [PENDING.to_vec(), SLOW_ANSWER.to_vec()]
    );
    // When the answer never comes, the adapter gives up and the pending answer is returned.
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
}

#[test]
fn an_adapter_silent_for_longer_than_allowed_is_a_timeout_not_a_short_answer() {
    let (link, mut adapter) = vehicle_with_slow_unit(&[5], 2000);
    link.0.borrow_mut().pending_wait = Some(ms(3000));
    adapter.set_response_timeout(20).unwrap();
    adapter.set_host_timing(ms(50), ms(100), Duration::from_secs(5));
    assert!(matches!(
        adapter.can_request(&slow_target(), &read(&SLOW_SHORT)),
        Err(Error::Timeout { .. })
    ));

    // The adapter is interrupted and the target set up again before anything else is asked.
    link.0.borrow_mut().pending_wait = None;
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(slow_payloads(&messages), [PENDING.to_vec()]);
    assert_eq!(link.0.borrow().interrupted, 1);
    assert!(sent(&link, from).contains(&"ATSH 7E2".to_string()));
}

#[test]
fn every_line_the_adapter_prints_starts_the_allowed_silence_again() {
    let pending: Vec<u64> = (0..8).map(|index| 5 + index * 150).collect();
    let (link, mut adapter) = vehicle_with_slow_unit(&pending, 1205);
    link.0.borrow_mut().pending_wait = Some(ms(250));
    adapter.set_response_timeout(20).unwrap();
    // 1000 ms of silence is allowed. The lines come 150 ms apart and the whole exchange
    // takes longer than 1000 ms.
    adapter.set_host_timing(Duration::ZERO, ms(980), Duration::from_secs(10));
    let started = link.now();
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert!(link.now() - started >= ms(1205));
    assert_eq!(messages.len(), 9);
    assert_eq!(messages[8].data, SLOW_ANSWER);
}

#[test]
fn a_control_unit_that_never_stops_answering_pending_is_given_up_on() {
    // A pending answer every 20 ms for five seconds, and the adapter listens for 100 ms
    // after each. The host allows 600 ms of silence and 700 ms in all.
    let pending: Vec<u64> = (0..250).map(|index| 5 + index * 20).collect();
    let (link, mut adapter) = vehicle_with_slow_unit(&pending, 0);
    link.0.borrow_mut().pending_wait = Some(ms(100));
    adapter.set_host_timing(ms(500), ms(100), ms(700));
    let started = link.now();
    assert!(matches!(
        adapter.can_request(&slow_target(), &read(&SLOW_NEVER)),
        Err(Error::Timeout { .. })
    ));
    // The 700 ms allowed for the request, after a few spent on setting the target up.
    let took = link.now() - started;
    assert!(took >= ms(700) && took < ms(750), "{took:?}");

    // The adapter is interrupted and the same target is set up again. This request is
    // answered at once, and the adapter now stops listening 10 ms after a frame. Pending
    // answers to the request that was given up on are still arriving and may follow.
    adapter.set_response_timeout(10).unwrap();
    {
        let mut sim = link.0.borrow_mut();
        sim.pending_wait = None;
        sim.bus
            .as_mut()
            .unwrap()
            .last_mut()
            .unwrap()
            .pending_at
            .clear();
    }
    adapter.set_host_timing(ms(500), ms(100), Duration::from_secs(10));
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(link.0.borrow().interrupted, 1);
    let commands = sent(&link, from);
    assert!(commands.contains(&"ATSH 7E2".to_string()), "{commands:?}");
    let payloads = slow_payloads(&messages);
    let (answer, stragglers) = payloads.split_first().unwrap();
    assert_eq!(answer, &SLOW_ANSWER.to_vec());
    assert!(stragglers
        .iter()
        .all(|payload| payload == &PENDING.to_vec()));
}

// ---- answers that take their time, with 29-bit identifiers

const SLOW_29BIT: u32 = 0x18DAF155;

/// The slow unit with 29-bit identifiers, at address 55.
fn slow_unit_29bit(pending: &[u64], answer: u64) -> Ecu {
    let mut unit = Ecu::new_29bit(0x55)
        .answer(&SLOW_SHORT, &SLOW_ANSWER)
        .answer(&SLOW_LONG, &slow_long_answer())
        .answer(&SLOW_NEVER, &[])
        .timed(pending, answer);
    unit.functional = false;
    unit
}

fn slow_target_29bit() -> CanTarget {
    CanTarget::physical(extended(0x18DA55F1), extended(SLOW_29BIT)).unwrap()
}

#[test]
fn pending_answers_with_29_bit_identifiers_are_returned_like_any_other_message() {
    let (link, mut adapter) =
        vehicle_29bit_with(|sim| sim.bus.as_mut().unwrap().push(slow_unit_29bit(&[5], 40)));
    for (request, answer) in [
        (SLOW_SHORT, SLOW_ANSWER.to_vec()),
        (SLOW_LONG, slow_long_answer()),
    ] {
        let messages = adapter
            .can_request(&slow_target_29bit(), &read(&request))
            .unwrap();
        assert_eq!(
            ids_and_payloads(&messages),
            [(SLOW_29BIT, PENDING.to_vec()), (SLOW_29BIT, answer)]
        );
    }
    assert_eq!(
        link.0.borrow().transmitted.last().unwrap(),
        &(0x18DA55F1, FLOW_CONTROL.to_vec())
    );
    // The adapter stops listening before the answer: the pending answer is all there is.
    adapter.set_response_timeout(20).unwrap();
    let messages = adapter
        .can_request(&slow_target_29bit(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(
        ids_and_payloads(&messages),
        [(SLOW_29BIT, PENDING.to_vec())]
    );
}

/// As `vehicle_with_an_answer_outstanding`, on a 29-bit protocol.
fn vehicle_29bit_with_an_answer_outstanding() -> (SimLink, Adapter) {
    let (link, mut adapter) =
        vehicle_29bit_with(|sim| sim.bus.as_mut().unwrap().push(slow_unit_29bit(&[5], 1000)));
    adapter.set_response_timeout(20).unwrap();
    let messages = adapter
        .can_request(&slow_target_29bit(), &read(&SLOW_SHORT))
        .unwrap();
    assert_eq!(
        ids_and_payloads(&messages),
        [(SLOW_29BIT, PENDING.to_vec())]
    );
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_response_timeout(1100).unwrap();
    (link, adapter)
}

#[test]
fn an_outstanding_29_bit_answer_is_returned_with_a_later_request_to_the_same_target() {
    let (link, mut adapter) = vehicle_29bit_with_an_answer_outstanding();
    let from = mark(&link);
    let messages = adapter
        .can_request(&slow_target_29bit(), &read(&SLOW_NEVER))
        .unwrap();
    assert_eq!(sent(&link, from), ["ATSH 18DA55F1", "22F102"]);
    assert_eq!(
        ids_and_payloads(&messages),
        [
            (SLOW_29BIT, PENDING.to_vec()),
            (SLOW_29BIT, SLOW_ANSWER.to_vec())
        ]
    );
}

#[test]
fn an_outstanding_29_bit_answer_is_returned_with_a_29_bit_functional_request() {
    let (link, mut adapter) = vehicle_29bit_with_an_answer_outstanding();
    let from = mark(&link);
    let messages = adapter
        .can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        sent(&link, from),
        [
            "ATSH 18DB33F1",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 18DAF100, 1FFFFF00",
            "ATSH 18DB33F1",
            "0100"
        ]
    );
    assert_eq!(
        ids_and_payloads(&messages),
        [
            (0x18DAF110, vec![0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]),
            (0x18DAF118, vec![0x41, 0x00, 0x80, 0x00, 0x00, 0x01]),
            (SLOW_29BIT, SLOW_ANSWER.to_vec()),
        ]
    );
}

#[test]
fn an_outstanding_29_bit_answer_is_not_returned_to_a_target_that_does_not_accept_it() {
    let (_, mut adapter) = vehicle_29bit_with_an_answer_outstanding();
    let messages = adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(
        ids_and_payloads(&messages),
        [(0x18DAF110, vec![0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])]
    );
}

// ---- settings that are refused

const ENGINE_SETUP_AND_REQUEST: [&str; 8] = [
    "ATSH 7E0",
    "STCAF 0",
    "STFAC",
    "STCFCPC",
    "STFFCA 7E8, 7FF",
    "STCFCPA 7E0, 7E8",
    "ATSH 7E0",
    "0100",
];

/// Asks the engine for `01 00` and checks that the whole target setup was sent first,
/// with nothing between it and the request.
fn assert_the_next_request_sets_its_target_up(link: &SimLink, adapter: &mut Adapter, case: &str) {
    let from = mark(link);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    let commands = sent(link, from);
    assert!(
        commands.ends_with(&ENGINE_SETUP_AND_REQUEST.map(String::from)),
        "{case}: {commands:?}"
    );
}

#[test]
fn a_setting_that_times_out_makes_the_next_request_set_its_target_up_again() {
    type Set = fn(&mut Adapter) -> crate::error::Result<()>;
    let cases: [(&str, Set); 3] = [
        ("STPTO500", |adapter| adapter.set_response_timeout(500)),
        ("ATAT0", |adapter| adapter.set_adaptive_timing(false)),
        ("STPC", |adapter| adapter.close_protocol()),
    ];
    for (command, set) in cases {
        let (link, mut adapter) = vehicle();
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        link.0.borrow_mut().hang_on = Some(command.into());
        assert!(
            matches!(set(&mut adapter), Err(Error::Timeout { .. })),
            "{command}"
        );
        link.0.borrow_mut().hang_on = None;
        assert_the_next_request_sets_its_target_up(&link, &mut adapter, command);
    }
}

#[test]
fn a_setting_that_cannot_be_written_makes_the_next_request_set_its_target_up_again() {
    type Set = fn(&mut Adapter) -> crate::error::Result<()>;
    let cases: [(&str, Set); 3] = [
        ("response timeout", |adapter| {
            adapter.set_response_timeout(500)
        }),
        ("adaptive timing", |adapter| {
            adapter.set_adaptive_timing(false)
        }),
        ("close protocol", |adapter| adapter.close_protocol()),
    ];
    for (name, set) in cases {
        let (link, mut adapter) = vehicle();
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        link.0.borrow_mut().fail_next_write = true;
        assert!(matches!(set(&mut adapter), Err(Error::Io(_))), "{name}");
        assert_the_next_request_sets_its_target_up(&link, &mut adapter, name);
    }
}

#[test]
fn closing_the_protocol_answered_with_anything_but_ok_is_followed_by_a_full_setup() {
    for reply in ["FINE", "?"] {
        let (link, mut adapter) = vehicle();
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap();
        link.0
            .borrow_mut()
            .overrides
            .push(("STPC".into(), vec![reply.into()]));
        assert!(adapter.close_protocol().is_err(), "{reply}");
        assert_the_next_request_sets_its_target_up(&link, &mut adapter, reply);
    }
}

#[test]
fn a_shorter_response_timeout_that_is_not_confirmed_does_not_shorten_the_hosts_wait() {
    type Break = fn(&mut Sim);
    let cases: [(&str, Break); 3] = [
        ("answered oddly", |sim| {
            sim.overrides.push(("STPTO20".into(), vec!["FINE".into()]))
        }),
        ("refused", |sim| {
            sim.overrides.push(("STPTO20".into(), vec!["?".into()]))
        }),
        ("timed out", |sim| sim.hang_on = Some("STPTO20".into())),
    ];
    for (name, breakage) in cases {
        let (link, mut adapter) = vehicle();
        short_waits(&mut adapter);
        adapter.set_response_timeout(2000).unwrap();
        breakage(&mut link.0.borrow_mut());
        assert!(adapter.set_response_timeout(20).is_err(), "{name}");
        link.0.borrow_mut().hang_on = None;
        assert_eq!(adapter.voltage().unwrap(), 12.6, "{name}");
        // The adapter may still be waiting 2000 ms. A reply that takes 1200 ms is inside
        // the 2150 ms that allows, and far outside the 170 ms a 20 ms timeout would.
        link.0.borrow_mut().reply_delay = ms(1200);
        assert_eq!(
            adapter
                .can_request(&engine_target(), &read(&[0x01, 0x00]))
                .unwrap()
                .len(),
            1,
            "{name}"
        );
    }
}

#[test]
fn a_setting_answered_with_anything_but_ok_makes_the_next_request_set_its_target_up_again() {
    type Set = fn(&mut Adapter) -> crate::error::Result<()>;
    let cases: [(&str, Set); 3] = [
        ("STPTO500", |adapter| adapter.set_response_timeout(500)),
        ("ATAT0", |adapter| adapter.set_adaptive_timing(false)),
        ("ATAT1", |adapter| adapter.set_adaptive_timing(true)),
    ];
    for (command, set) in cases {
        for reply in ["FINE", "?"] {
            let (link, mut adapter) = vehicle();
            adapter
                .can_request(&engine_target(), &read(&[0x01, 0x00]))
                .unwrap();
            link.0
                .borrow_mut()
                .overrides
                .push((command.into(), vec![reply.into()]));
            assert!(set(&mut adapter).is_err(), "{command} {reply}");
            let from = mark(&link);
            adapter
                .can_request(&engine_target(), &read(&[0x01, 0x00]))
                .unwrap();
            assert_eq!(sent(&link, from)[0], "ATSH 7E0", "{command} {reply}");
        }
    }
}

#[test]
fn a_refused_response_timeout_is_allowed_for_as_if_it_had_been_set() {
    let (link, mut adapter) = vehicle();
    short_waits(&mut adapter);
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0
        .borrow_mut()
        .overrides
        .push(("STPTO2000".into(), vec!["FINE".into()]));
    assert!(matches!(
        adapter.set_response_timeout(2000),
        Err(Error::UnexpectedReply { .. })
    ));
    // The adapter may be using either value, so the reply is waited for as for the longer:
    // 1200 ms is inside the 2150 ms that allows and outside the 252 ms of the default.
    link.0.borrow_mut().reply_delay = ms(1200);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn adaptive_timing_is_not_switched_on_an_adapter_that_has_restarted() {
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
    let written = link.0.borrow().written.len();
    for on in [false, true] {
        assert!(matches!(
            adapter.set_adaptive_timing(on),
            Err(Error::AdapterReset)
        ));
    }
    assert_eq!(link.0.borrow().written.len(), written);
}
