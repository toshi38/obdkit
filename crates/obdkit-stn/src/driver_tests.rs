//! The driver against the simulated adapter.

use crate::link::Link;
use crate::sim::{Ecu, Sim, SimLink};
use crate::{Adapter, CanId, CanTarget, Error, Fault, Protocol, ReadRequest};

/// Seventeen bytes standing in for a vehicle identification number.
const NUMBER: &[u8] = b"SIMULATED-VIN-001";
const INIT: [&str; 11] = [
    " ATI", "ATWS", "ATE0", "ATL0", "ATS0", "ATH1", "ATD0", "ATCAF1", "ATCFC1", "ATAT1", "STI",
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
            sim.overrides.push(("ATD0".into(), vec!["FINE".into()]))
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
    struct Silent;
    impl Link for Silent {
        fn write_all(&mut self, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn read(&mut self, _: &mut [u8], timeout: std::time::Duration) -> std::io::Result<usize> {
            std::thread::sleep(timeout.min(std::time::Duration::from_millis(1)));
            Ok(0)
        }
    }
    assert!(matches!(
        Adapter::with_link(Box::new(Silent)),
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
    // Length digit on by default: without ATD0 every frame line has an extra digit.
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
    assert_eq!(sent(&link, from), ["0902", "3E00"]);

    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("ATSH"), 2);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("ATSH"), 3);
    adapter.close_protocol().unwrap();
    adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(link.0.borrow().count("ATSH"), 4);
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
    adapter.set_response_timeout(1500).unwrap();
    adapter.reinitialise().unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    // Within the allowance a 1500 ms response timeout gives, beyond the default one.
    link.0.borrow_mut().reply_delay = std::time::Duration::from_millis(2500);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::Timeout { .. })
    ));
}

#[test]
fn a_request_is_not_sent_when_something_arrives_after_the_last_setup_command() {
    let (link, mut adapter) = vehicle();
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
    // and the whole setup follows it without interruption before the request goes out.
    let last_setup = commands
        .iter()
        .rposition(|line| line == "ATSH 7E0")
        .unwrap();
    assert_eq!(
        commands.iter().filter(|line| *line == "ATSH 7E0").count(),
        2
    );
    assert_eq!(
        commands[last_setup..],
        [
            "ATSH 7E0",
            "STCAF 0",
            "STFAC",
            "STCFCPC",
            "STFFCA 7E8, 7FF",
            "STCFCPA 7E0, 7E8",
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
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().silent_restart();
    link.0.borrow_mut().transmitted.clear();

    // The target setup is cached, so the request itself is the first thing sent. The
    // restarted adapter, back on its defaults, broadcasts it on the functional identifier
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
    assert_eq!(sent(&link, from), ["0100"]);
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
        .push(("0100".into(), vec!["7E8064100BE3FA813".into()]));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00])),
        Err(Error::Reassembly(_))
    ));
    let (link, mut adapter) = vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("0100".into(), vec!["18DAF110064100BE3FA813".into()]));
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
        .push(("0100".into(), vec!["000007E8064100BE3FA813".into()]));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional_29bit(), &read(&[0x01, 0x00])),
        Err(Error::UnexpectedReply { .. })
    ));
}

#[test]
fn the_length_digit_left_on_does_not_break_29_bit_answers() {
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
    adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().silent_restart();
    link.0.borrow_mut().transmitted.clear();

    // The restarted adapter, back on its defaults, broadcasts the request on the 29-bit
    // functional identifier and answers the engine's first frame with a flow control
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
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    // Slower than the default allowance of about two seconds.
    link.0.borrow_mut().reply_delay = std::time::Duration::from_millis(2500);
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x00])),
        Err(Error::Timeout { .. })
    ));
    link.0.borrow_mut().reply_delay = std::time::Duration::ZERO;
    adapter.set_response_timeout(1500).unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    link.0.borrow_mut().reply_delay = std::time::Duration::from_millis(2500);
    assert_eq!(
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x00]))
            .unwrap()
            .len(),
        1
    );
}
