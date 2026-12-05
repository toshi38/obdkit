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
