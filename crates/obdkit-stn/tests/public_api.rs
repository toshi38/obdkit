//! What code outside the crate can do with it, using nothing but the public API.
//!
//! The rules are written out here from `docs/driver.md`, not taken from the crate, so a
//! change to the read-only list, the identifier range or the public surface fails a test.

use obdkit_stn::isotp::reassemble;
use obdkit_stn::FramingRead;
use obdkit_stn::{
    Adapter, AnswerStart, CanFrame, CanId, CanTarget, Capture, Detail, Ended, Error, Fault,
    Framing, FramingMessage, IdBits, IdFilter, JoinError, Listen, ListenLimits, Message, Protocol,
    RawFrame, RawProtocol, RawSanction, RawSession, ReadRequest, Receiver, Responders, Unconfirmed,
    UnitReads,
};
use std::collections::HashSet;
use std::path::Path;

const READ_ONLY: [u8; 16] = [
    0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21, 0x22,
];

/// A small fixed-seed generator, so a failure can be replayed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }
}

// ---- requests

/// Whether a request of `length` bytes exists for `service`. Written out from
/// `docs/driver.md`: one frame (1 to 7 bytes) for every read-only service, and beyond that
/// only service 22 with 4 to 32 whole identifiers, which is 9, 11, 13 and so on to 65
/// bytes.
fn a_request_exists(service: u8, length: usize) -> bool {
    let one_frame = (1..=7).contains(&length);
    let several_identifiers = service == 0x22 && (9..=65).contains(&length) && length % 2 == 1;
    READ_ONLY.contains(&service) && (one_frame || several_identifiers)
}

/// Whether a request would do nothing if it went out without the ISO 15765-2 protocol
/// control bytes. Written out from `docs/driver.md`, "The framing proof".
fn does_nothing_unframed(request: &[u8]) -> bool {
    if request.len() > 7 {
        return request
            .iter()
            .all(|byte| !matches!(byte, 0x01..=0x07 | 0x10));
    }
    let first_byte_is_a_single_frame = request[0] >> 4 == 0 && matches!(request[0] & 0x0F, 1..=7);
    !first_byte_is_a_single_frame || request == [0x01, 0x00]
}

#[test]
fn a_request_is_inert_unframed_exactly_when_the_document_says_so() {
    let mut random = Random(0x0BD0_1002);
    let mut inert = 0;
    let mut not_inert = 0;
    for service in READ_ONLY {
        for length in 1usize..=65 {
            for _ in 0..64 {
                let mut bytes = vec![service];
                bytes.extend(random.bytes(length - 1));
                if random.below(2) == 0 {
                    for byte in bytes.iter_mut().skip(1) {
                        *byte |= 0x80;
                    }
                }
                let Ok(request) = ReadRequest::new(&bytes) else {
                    continue;
                };
                assert_eq!(
                    request.inert_if_unframed(),
                    does_nothing_unframed(&bytes),
                    "{bytes:02X?}"
                );
                if request.inert_if_unframed() {
                    inert += 1;
                } else {
                    not_inert += 1;
                }
            }
        }
        // Every second byte of a request of two bytes.
        for second in 0u8..=0xFF {
            let request = ReadRequest::new(&[service, second]).unwrap();
            let expected = ![0x01, 0x02, 0x03, 0x05, 0x06, 0x07].contains(&service)
                || (service == 0x01 && second == 0x00);
            assert_eq!(
                request.inert_if_unframed(),
                expected,
                "{service:02X} {second:02X}"
            );
        }
    }
    assert!(inert > 1000 && not_inert > 1000, "{inert} and {not_inert}");
}

#[test]
fn a_request_exists_only_for_a_read_only_service_in_one_frame_or_as_several_identifiers() {
    let mut random = Random(0x0BD0_1001);
    let mut long = 0;
    for service in 0u8..=0xFF {
        for length in 0usize..=70 {
            for _ in 0..4 {
                let mut bytes = vec![service];
                bytes.extend(random.bytes(length.saturating_sub(1)));
                bytes.truncate(length);
                let allowed = a_request_exists(service, length);
                match ReadRequest::new(&bytes) {
                    Ok(request) => {
                        assert!(allowed, "{bytes:02X?} was accepted");
                        assert_eq!(request.bytes(), bytes);
                        assert_eq!(request.service(), service);
                        assert_eq!(request.clone(), request);
                        long += usize::from(length > 7);
                    }
                    Err(Error::RequestRefused(_)) => {
                        assert!(!allowed, "{bytes:02X?} was refused");
                    }
                    Err(other) => panic!("{bytes:02X?}: {other:?}"),
                }
            }
        }
    }
    // 29 lengths from 9 to 65, four requests each, all of them service 22.
    assert_eq!(long, 29 * 4);
}

#[test]
fn the_lengths_of_a_request_are_these_and_no_others() {
    // Every accepted length, written out for each kind of service.
    let lengths = |service: u8| -> Vec<usize> {
        (0..=4200usize)
            .filter(|&length| ReadRequest::new(&vec![service; length]).is_ok())
            .collect()
    };
    let one_frame: Vec<usize> = vec![1, 2, 3, 4, 5, 6, 7];
    let with_identifiers: Vec<usize> = vec![
        1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31, 33, 35, 37, 39, 41, 43,
        45, 47, 49, 51, 53, 55, 57, 59, 61, 63, 65,
    ];
    for service in 0u8..=0xFF {
        let expected = match service {
            0x22 => &with_identifiers,
            _ if READ_ONLY.contains(&service) => &one_frame,
            _ => &Vec::new(),
        };
        assert_eq!(&lengths(service), expected, "service 0x{service:02X}");
    }
}

#[test]
fn a_longer_request_gives_no_other_service_a_form_of_its_own() {
    // What follows the service in a request above seven bytes is refused whatever it is:
    // sub-functions with and without the bit that suppresses the positive response,
    // local identifiers with a transmission mode, lists of parameter identifiers.
    let mut random = Random(0x0BD0_1003);
    for service in READ_ONLY {
        if service == 0x22 {
            continue;
        }
        for length in 8usize..=70 {
            for second in [0x00u8, 0x01, 0x02, 0x80, 0x81, 0x82, 0xFF] {
                let mut bytes = vec![service, second];
                bytes.extend(random.bytes(length - 2));
                match ReadRequest::new(&bytes) {
                    Err(Error::RequestRefused(why)) => {
                        assert!(why.contains("has no request longer than 7 bytes"), "{why}")
                    }
                    other => panic!("{bytes:02X?}: {other:?}"),
                }
            }
        }
    }
    // Service 22 with whole identifiers has an odd length and no other service goes beyond
    // seven bytes: no request of eight bytes exists, for any service.
    for service in 0u8..=0xFF {
        let mut bytes = vec![service];
        bytes.extend(random.bytes(7));
        assert!(ReadRequest::new(&bytes).is_err(), "{bytes:02X?}");
    }
}

#[test]
fn services_that_change_a_vehicle_are_refused_whatever_follows_them() {
    // OBD clear codes and control; UDS and KWP2000 sessions, reset, clear codes, security
    // access, communication control, periodic and dynamic identifiers, writes, I/O control,
    // routines, download, upload, transfer, write memory, DTC setting, link control; GMLAN
    // device control and programming mode.
    let writers = [
        0x04u8, 0x08, 0x10, 0x11, 0x14, 0x20, 0x23, 0x24, 0x27, 0x28, 0x29, 0x2A, 0x2C, 0x2E, 0x2F,
        0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x3B, 0x3D, 0x83, 0x84, 0x85, 0x86,
        0x87, 0xA5, 0xAE,
    ];
    let mut random = Random(0x0BD0_1002);
    for service in writers {
        assert!(!READ_ONLY.contains(&service));
        assert!(ReadRequest::service_name(service).is_none());
        // One frame, and every length a request for several identifiers can have.
        for length in 1usize..=70 {
            for _ in 0..20 {
                let mut bytes = vec![service];
                bytes.extend(random.bytes(length - 1));
                assert!(
                    matches!(ReadRequest::new(&bytes), Err(Error::RequestRefused(_))),
                    "{bytes:02X?}"
                );
                // Dressed as identifiers of service 22 after the first byte.
                let mut dressed = vec![service];
                dressed.resize(length, 0x22);
                assert!(ReadRequest::new(&dressed).is_err(), "{dressed:02X?}");
            }
        }
    }
}

#[test]
fn only_the_first_byte_decides_and_a_positive_response_code_is_not_a_service() {
    // A read-only service somewhere later in the bytes does not make a request readable,
    // and the answer to a read (service + 0x40) is not itself on the list.
    assert!(ReadRequest::new(&[0x2E, 0x22, 0xF1, 0x90]).is_err());
    assert!(ReadRequest::new(&[0x00, 0x01, 0x00]).is_err());
    for service in READ_ONLY {
        assert!(ReadRequest::new(&[service + 0x40, 0x00]).is_err());
        assert!(ReadRequest::new(&[service | 0x80, 0x00]).is_err());
        let name = ReadRequest::service_name(service).expect("a name");
        assert!(!name.is_empty());
    }
}

// ---- identifiers and targets

fn upper_case_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
}

#[test]
fn identifiers_are_range_checked_and_print_as_three_or_eight_upper_case_hex_digits() {
    for raw in 0..=0x7FFu32 {
        let id = CanId::new(raw).expect("11 bits");
        assert_eq!((id.raw(), id.bits()), (raw, IdBits::Eleven));
        let text = id.to_string();
        assert!(text.len() == 3 && upper_case_hex(&text), "{text}");
        assert_eq!(u32::from_str_radix(&text, 16).unwrap(), raw);
    }
    let too_long_for_11 = [
        0x800u32,
        0x801,
        0xFFF,
        0x1000,
        0x7FF + 0x800,
        0x18DA_F110,
        0x1FFF_FFFF,
        0x8000_07E0,
        u32::MAX,
    ];
    for raw in too_long_for_11 {
        assert!(CanId::new(raw).is_none(), "{raw:X}");
    }

    let mut random = Random(0x0BD0_1003);
    let edges = [
        0u32,
        0x7E0,
        0x7FF,
        0x800,
        0x18DA_10F1,
        0x1FFF_FFFE,
        0x1FFF_FFFF,
    ];
    for index in 0..20_000 {
        let raw = match edges.get(index) {
            Some(edge) => *edge,
            None => random.next() as u32 & 0x1FFF_FFFF,
        };
        let id = CanId::extended(raw).expect("29 bits");
        assert_eq!((id.raw(), id.bits()), (raw, IdBits::TwentyNine));
        let text = id.to_string();
        assert!(text.len() == 8 && upper_case_hex(&text), "{text}");
        assert_eq!(u32::from_str_radix(&text, 16).unwrap(), raw);
        // The same value 11 bits long is another identifier.
        assert!(CanId::new(raw) != Some(id));
    }
    for raw in [
        0x2000_0000u32,
        0x2000_07E0,
        0x8000_0000,
        0x98DA_10F1,
        u32::MAX,
    ] {
        assert!(CanId::extended(raw).is_none(), "{raw:X}");
    }
}

#[test]
fn an_11_bit_physical_target_is_never_built_outside_the_documented_rules() {
    let id = |raw| CanId::new(raw).unwrap();
    // The rules as `docs/driver.md` puts them, written out. The OBD control units: each of
    // 7E0 to 7E7 is a request identifier answered on the identifier 8 above it.
    let obd_pairs = [
        (0x7E0u32, 0x7E8u32),
        (0x7E1, 0x7E9),
        (0x7E2, 0x7EA),
        (0x7E3, 0x7EB),
        (0x7E4, 0x7EC),
        (0x7E5, 0x7ED),
        (0x7E6, 0x7EE),
        (0x7E7, 0x7EF),
    ];
    // The manufacturer specific identifiers: 700 to 7FF without the functional address 7DF
    // and without the OBD identifiers 7E0 to 7EF.
    let manufacturer = |raw: u32| (0x700..=0x7DE).contains(&raw) || (0x7F0..=0x7FF).contains(&raw);
    let mut accepted = 0u32;
    for request in 0..=0x7FFu32 {
        for response in 0..=0x7FFu32 {
            let within = obd_pairs.contains(&(request, response))
                || (manufacturer(request) && manufacturer(response) && request != response);
            match CanTarget::physical(id(request), id(response)) {
                Ok(target) => {
                    assert!(within, "{request:03X} -> {response:03X} was accepted");
                    assert_eq!(target.request_id().raw(), request);
                    assert_eq!(target.responders(), Responders::One(id(response)));
                    assert_eq!(target.id_bits(), IdBits::Eleven);
                    accepted += 1;
                }
                Err(Error::RequestRefused(_)) => {
                    assert!(!within, "{request:03X} -> {response:03X} was refused")
                }
                Err(other) => panic!("{request:03X} -> {response:03X}: {other:?}"),
            }
        }
    }
    // 239 manufacturer specific identifiers, each with the 238 others, and the 8 OBD pairs.
    assert_eq!(accepted, 239 * 238 + 8);
    for (request, response) in [(0x7E0, 0x7E8), (0x7E1, 0x7E9), (0x744, 0x7AE)] {
        assert!(CanTarget::physical(id(request), id(response)).is_ok());
    }
}

#[test]
fn the_adapter_is_never_pointed_at_an_obd_response_identifier_to_transmit_on() {
    let id = |raw| CanId::new(raw).unwrap();
    // No physical target transmits on 7E8 to 7EF, whatever it is paired with, 11-bit or
    // 29-bit, and no functional target does.
    for request in 0x7E8..=0x7EFu32 {
        for response in 0..=0x7FFu32 {
            assert!(
                matches!(
                    CanTarget::physical(id(request), id(response)),
                    Err(Error::RequestRefused(_))
                ),
                "{request:03X} -> {response:03X}"
            );
        }
        let long = CanId::extended(request).unwrap();
        assert!(CanTarget::physical(long, CanId::extended(request - 8).unwrap()).is_err());
        assert!(CanTarget::physical(id(request), long).is_err());
        assert_ne!(CanTarget::obd_functional().request_id(), id(request));
    }
    // The engine pair with the two arguments the wrong way round.
    match CanTarget::physical(id(0x7E8), id(0x7E0)) {
        Err(Error::RequestRefused(why)) => assert!(why.contains("7E8"), "{why}"),
        other => panic!("{other:?}"),
    }
    // Nor is anything expected to answer on a request identifier of the OBD block.
    for response in 0x7E0..=0x7E7u32 {
        for request in 0..=0x7FFu32 {
            assert!(
                CanTarget::physical(id(request), id(response)).is_err(),
                "{request:03X} -> {response:03X}"
            );
        }
    }
}

/// Whether a pair of 29-bit identifiers is one control unit under ISO 15765-4 normal fixed
/// addressing with the tester at F1, as `docs/driver.md` puts it.
fn one_control_unit_29bit(request: u32, response: u32) -> bool {
    let address = (request >> 8) & 0xFF;
    request == 0x18DA_00F1 | address << 8
        && response == 0x18DA_F100 | address
        && ![0xF1, 0x33, 0xFF, 0xFE].contains(&address)
}

#[test]
fn a_29_bit_physical_target_is_never_built_outside_the_documented_rules() {
    let id = |raw| CanId::extended(raw).unwrap();
    let mut random = Random(0x0BD0_1004);
    let mut accepted = HashSet::new();
    let mut check =
        |request: u32, response: u32| match CanTarget::physical(id(request), id(response)) {
            Ok(target) => {
                assert!(
                    one_control_unit_29bit(request, response),
                    "{request:08X} -> {response:08X} was accepted"
                );
                assert_eq!(target.request_id(), id(request));
                assert_eq!(target.responders(), Responders::One(id(response)));
                assert_eq!(target.id_bits(), IdBits::TwentyNine);
                accepted.insert((request, response));
            }
            Err(Error::RequestRefused(_)) => {}
            Err(other) => panic!("{request:08X} -> {response:08X}: {other:?}"),
        };
    for address in 0..=0xFFu32 {
        let (request, response) = (0x18DA_00F1 | address << 8, 0x18DA_F100 | address);
        check(request, response);
        // The pair the other way round, and each identifier with one bit changed.
        check(response, request);
        for bit in 0..29 {
            check(request ^ 1 << bit, response);
            check(request, response ^ 1 << bit);
            check(request ^ 1 << bit, response ^ 1 << bit);
        }
        // Another unit's answer does not go with this unit's request.
        check(request, 0x18DA_F100 | random.below(0x100) as u32);
    }
    for _ in 0..200_000 {
        check(
            random.next() as u32 & 0x1FFF_FFFF,
            random.next() as u32 & 0x1FFF_FFFF,
        );
    }
    // The functional address, J1939 traffic and 11-bit values written 29 bits long.
    for (request, response) in [
        (0x18DB_33F1, 0x18DA_F110),
        (0x18DA_33F1, 0x18DA_F133),
        (0x0CF0_0400, 0x0CF0_0401),
        (0x18EA_FFF9, 0x18EC_FF00),
        (0x0000_07E0, 0x0000_07E8),
        (0x18DA_10F0, 0x18DA_F010),
        (0x1CDA_10F1, 0x1CDA_F110),
        (0x19DA_10F1, 0x19DA_F110),
    ] {
        check(request, response);
        assert!(!one_control_unit_29bit(request, response));
    }
    assert_eq!(
        accepted.len(),
        252,
        "one target for each address that is one control unit"
    );
}

#[test]
fn identifiers_of_different_lengths_never_make_a_target() {
    let mut random = Random(0x0BD0_1005);
    let mixed = [
        (0x7E0u32, 0x18DA_F110u32),
        (0x7E0, 0x7E8),
        (0x0F1, 0x18DA_F110),
        (0x7DF, 0x18DA_F100),
    ];
    for (short, long) in mixed {
        let (short, long) = (CanId::new(short).unwrap(), CanId::extended(long).unwrap());
        assert!(matches!(
            CanTarget::physical(short, long),
            Err(Error::RequestRefused(_))
        ));
        assert!(matches!(
            CanTarget::physical(long, short),
            Err(Error::RequestRefused(_))
        ));
    }
    for _ in 0..20_000 {
        let short = CanId::new(random.below(0x800) as u32).unwrap();
        let address = random.below(0x100) as u32;
        let request = CanId::extended(0x18DA_00F1 | address << 8).unwrap();
        let response = CanId::extended(0x18DA_F100 | address).unwrap();
        assert!(CanTarget::physical(short, response).is_err());
        assert!(CanTarget::physical(request, short).is_err());
    }
}

#[test]
fn a_target_accepts_answers_from_its_own_responders_only() {
    let short = |raw| CanId::new(raw).unwrap();
    let long = |raw| CanId::extended(raw).unwrap();
    let functional = CanTarget::obd_functional();
    assert_eq!(functional.request_id(), short(0x7DF));
    assert_eq!(functional.responders(), Responders::ObdFunctional);
    let functional_29bit = CanTarget::obd_functional_29bit();
    assert_eq!(functional_29bit.request_id(), long(0x18DB_33F1));
    assert_eq!(
        functional_29bit.responders(),
        Responders::ObdFunctional29Bit
    );
    let engine = CanTarget::physical(short(0x7E0), short(0x7E8)).unwrap();
    let engine_29bit = CanTarget::physical(long(0x18DA_10F1), long(0x18DA_F110)).unwrap();

    for raw in 0..=0x7FFu32 {
        let from = short(raw);
        assert_eq!(
            functional.responders().accepts(from),
            (0x7E8..=0x7EF).contains(&raw),
            "{raw:03X}"
        );
        assert_eq!(engine.responders().accepts(from), raw == 0x7E8, "{raw:03X}");
        assert!(!functional_29bit.responders().accepts(from), "{raw:03X}");
        assert!(!engine_29bit.responders().accepts(from), "{raw:03X}");
        // The same value 29 bits long is another identifier.
        assert!(!functional.responders().accepts(long(raw)), "{raw:08X}");
        assert!(!engine.responders().accepts(long(raw)), "{raw:08X}");
    }
    let mut random = Random(0x0BD0_1006);
    for index in 0..200_000u32 {
        let raw = if index < 0x200 {
            0x18DA_F080 + index
        } else {
            random.next() as u32 & 0x1FFF_FFFF
        };
        let from = long(raw);
        assert_eq!(
            functional_29bit.responders().accepts(from),
            (0x18DA_F100..=0x18DA_F1FF).contains(&raw),
            "{raw:08X}"
        );
        assert_eq!(
            engine_29bit.responders().accepts(from),
            raw == 0x18DA_F110,
            "{raw:08X}"
        );
        assert!(!functional.responders().accepts(from), "{raw:08X}");
        assert!(!engine.responders().accepts(from), "{raw:08X}");
    }
}

#[test]
fn the_protocol_presets_are_the_five_iso_15765_ones() {
    let presets: Vec<(u8, IdBits)> = [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::MsCan125Kbps,
        Protocol::HsCan500Kbps29Bit,
        Protocol::HsCan250Kbps29Bit,
    ]
    .iter()
    .map(|protocol| (protocol.preset(), protocol.id_bits()))
    .collect();
    assert_eq!(
        presets,
        [
            (33, IdBits::Eleven),
            (35, IdBits::Eleven),
            (53, IdBits::Eleven),
            (34, IdBits::TwentyNine),
            (36, IdBits::TwentyNine),
        ]
    );
}

// ---- the public surface

/// The names of the `pub fn` items in a source file, in order.
fn public_functions(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("pub fn "))
        .map(|rest| rest.split(['(', '<']).next().unwrap())
        .collect()
}

#[test]
fn the_adapter_module_exposes_exactly_these_functions() {
    // A new public function here is a new way to reach the adapter. Add it to this list
    // only after checking that it cannot send anything but a read-only request, or, for
    // a raw session, a frame that its sanction's framing admits as a read.
    assert_eq!(
        public_functions(include_str!("../src/adapter.rs")),
        [
            "new",
            "extended",
            "raw",
            "bits",
            "accepts",
            "physical",
            "obd_functional",
            "obd_functional_29bit",
            "id_bits",
            "request_id",
            "responders",
            "preset",
            "id_bits",
            "open",
            "open_recording",
            "reinitialise",
            "identity",
            "voltage",
            "set_protocol",
            "protocol_description",
            "set_response_timeout",
            "set_adaptive_timing",
            "close_protocol",
            "can_request",
            "framing_proven_for",
            "listen",
            "listen_with",
            "raw_session",
        ]
    );
    // The sanction for a raw session, and the session. `exchange` is the one function
    // here that reaches an adapter with bytes of the caller's, and it checks them first.
    assert_eq!(
        public_functions(include_str!("../src/transmit.rs")),
        [
            "new",
            "reads",
            "answers_from",
            "on_a_quiet_bus",
            "unclassified",
            "exchange",
            "close"
        ]
    );
    // What a sanction names for a unit, the bytes of a read and of the start of its
    // answer, and what a framing is defined on. None reaches an adapter: the three
    // that make bytes return them to the caller, and a frame is sent by `exchange`
    // alone, which checks it.
    assert_eq!(
        public_functions(include_str!("../src/framing.rs")),
        [
            "of",
            "identifiers",
            "block",
            "trouble_codes",
            "read_request",
            "positive_answer_start",
            "read_service",
            "request_id",
            "is_defined_on"
        ]
    );
    // A message put together from frames that were received. Nothing here takes an
    // adapter, a session or a link: `join_answer` reads the frames it is given.
    assert_eq!(
        public_functions(include_str!("../src/answer.rs")),
        ["unit", "data", "answer_start", "join_answer"]
    );
    // Errors and the text they quote. Nothing here reaches an adapter: the functions
    // recognise a fault message, build the text of an error, and print it.
    assert_eq!(
        public_functions(include_str!("../src/error.rs")),
        [
            "from_line",
            "from_line_suffix",
            "words",
            "quote",
            "quote_lines",
            "and",
            "reveal",
            "withholds_anything",
            "reveal",
            "withholds_anything"
        ]
    );
    assert!(include_str!("../src/lib.rs").contains("pub use error::{Detail, Error, Fault};"));
    // The crate root declares modules and names, and no function of its own.
    assert_eq!(
        public_functions(include_str!("../src/lib.rs")),
        Vec::<&str>::new()
    );
    // What to listen to and for how long. None of these reaches an adapter.
    assert_eq!(
        public_functions(include_str!("../src/raw.rs")),
        [
            "preset",
            "id_bits",
            "exactly",
            "masked",
            "everything",
            "accepts",
            "new",
            "new"
        ]
    );
    assert_eq!(
        public_functions(include_str!("../src/request.rs")),
        [
            "new",
            "bytes",
            "service",
            "inert_if_unframed",
            "service_name"
        ]
    );
    // These only read what the adapter printed.
    assert_eq!(
        public_functions(include_str!("../src/isotp.rs")),
        ["format_id", "parse_line", "reassemble"]
    );
    // The write module. A new public function here is a new way towards a write. Of
    // these, `execute` alone sends a state-changing request, and it takes a confirmed
    // plan. `identify`, `plan` and `resolve` send read-only requests. The rest reach
    // no adapter.
    assert_eq!(
        public_functions(include_str!("../src/write/gate.rs")),
        [
            "identify",
            "vehicle",
            "unit",
            "plan",
            "resolve",
            "digest",
            "report",
            "save",
            "executable"
        ]
    );
    assert_eq!(
        public_functions(include_str!("../src/write/execute.rs")),
        ["confirm", "execute"]
    );
    // The request of a write and the checks before it. Nothing here is public.
    assert_eq!(
        public_functions(include_str!("../src/write/sealed.rs")),
        Vec::<&str>::new()
    );
    assert_eq!(
        public_functions(include_str!("../src/write/operation.rs")),
        [
            "number",
            "name",
            "version",
            "stage",
            "summary",
            "costs",
            "units",
            "sources",
            "irreversible",
            "pending_cap",
            "operations",
            "operation"
        ]
    );
    assert_eq!(
        public_functions(include_str!("../src/write/mod.rs")),
        [
            "iso15765",
            "raw",
            "request_id",
            "response_id",
            "framing_address",
            "is_from_a_commit",
            "vin",
            "vin_tail",
            "target",
            "part_number",
            "software_number",
            "software_version",
            "hardware_number",
            "serial_number",
            "is_an_outcome",
            "field",
            "expected"
        ]
    );
    assert_eq!(
        public_functions(include_str!("../src/write/digest.rs")),
        ["of", "parse", "bytes"]
    );
    // The gate's steps in their fixed order, each as one call. `execute` ends in the
    // gate's `execute` and sends nothing itself.
    assert_eq!(
        public_functions(include_str!("../src/write/run.rs")),
        ["dry_run", "execute", "resolve"]
    );
    // The record store on disk: none of these reaches an adapter. What it can reach
    // is checked in `the_record_store_reaches_files_and_nothing_else`.
    assert_eq!(
        public_functions(include_str!("../src/write/store.rs")),
        [
            "real",
            "read_log",
            "started",
            "new",
            "directory",
            "failure",
            "vehicle_directory",
            "adapter_record",
            "resolution",
            "shown",
            "finish",
            "has_outcome"
        ]
    );
}

#[test]
fn the_record_store_reaches_files_and_nothing_else() {
    // The store is inside the crate, where Rust privacy does not stop it from naming
    // the link, the channel or the gate's sealed types. This reads its source for what
    // it names. It is a check of the text, and review carries the rest.
    let store = include_str!("../src/write/store.rs");
    // What it takes from the crate is in its `use` lines, and nothing else: the
    // record types of the gate and the identifier type.
    let paths: Vec<&str> = store
        .lines()
        .filter(|line| line.contains("crate::") || line.contains("super::"))
        .collect();
    assert_eq!(
        paths,
        [
            "use super::{Digest, Field, Previewed, ReadBack, Record, Records, Report, Tool};",
            "use crate::adapter::CanId;",
        ]
    );
    for name in [
        "Adapter",
        "Connected",
        "Link",
        "Channel",
        "link::",
        "channel::",
        "ReadRequest",
        "WriteRequest",
        "send_write",
        "write_once",
        "can_request",
        "raw_session",
        "transmit",
        "sealed",
        "Prechecked",
        "ConfirmedPlan",
        "gate::",
        "run::",
        // Files are written through `obdkit-local` alone, and no program is run.
        ".write_all(",
        "fs::write",
        "File::create",
        "OpenOptions",
        "std::process",
    ] {
        assert!(!store.contains(name), "the record store names {name}");
    }
    // And `obdkit-local`'s writing functions are called from the store and from no
    // other file of the driver.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (name, text) in source_files(&root) {
        let calls = [
            "obdkit_local",
            "append_durably(",
            "write_new(",
            "new_directory(",
        ]
        .iter()
        .filter(|call| text.contains(*call))
        .count();
        if name == "write/store.rs" {
            assert_eq!(calls, 4, "{name}");
        } else {
            assert_eq!(calls, 0, "{name} writes files through obdkit-local");
        }
    }
}

/// Every `.rs` file under `directory`, with its path below it and its text.
fn source_files(directory: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, directory: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(directory).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                walk(root, &path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let name: Vec<_> = path
                    .strip_prefix(root)
                    .expect("a path under the root")
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect();
                let text = std::fs::read_to_string(&path).expect("a source file");
                found.push((name.join("/"), text));
            }
        }
    }
    let mut found = Vec::new();
    walk(directory, directory, &mut found);
    found.sort();
    found
}

/// `source` up to the module of tests at its end, if it has one: a `mod tests` that is
/// not inside another module and is compiled only for tests.
fn without_test_module(source: &str) -> &str {
    let Some(module) = source.find("\nmod tests {\n") else {
        return source;
    };
    let before = &source[..module];
    let attribute = before.rfind('\n').map_or(0, |at| at + 1);
    let condition = &before[attribute..];
    assert!(
        condition == "#[cfg(test)]" || condition.starts_with("#[cfg(all(test, "),
        "a module named tests that is compiled outside tests: {condition}"
    );
    &source[..attribute]
}

#[test]
fn every_line_is_written_in_one_place_that_checks_its_shape_first() {
    // The channel writes to the link twice: a line, and the single space that starts a
    // resynchronisation. A third write would be a way past the check of a line's shape.
    let channel = include_str!("../src/channel.rs");
    assert_eq!(channel.matches("link.write_all(").count(), 2);
    assert_eq!(channel.matches("self.link.write_all(b\" \")").count(), 1);
    let start = channel.find("fn write_line(").expect("the function");
    let body = &channel[start..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    let checked = body.find("check_shape(line, self.shaped)?;");
    let written = body.find("self.link.write_all(&bytes)?;");
    assert!(
        matches!((checked, written), (Some(checked), Some(written)) if checked < written),
        "{body}"
    );
    // The check: with batching on, exactly one command and the no-op. Before that, only
    // the lines listed.
    assert!(channel.contains("const NO_OPERATION: &str = \"ATSS\";"));
    assert!(channel.contains("const SEPARATOR: char = '|';"));
    assert!(channel.contains("const UNSHAPED_LINES: [&str; 3] = [\"ATI\", \"ATWS\", BATCHING_ON];"));
    assert!(channel.contains("pub(crate) const BATCHING_ON: &str = \"STBC 1\";"));
    // Nothing else in the crate writes to a link. Every source file is read, so a file
    // added later is covered too. Calls are counted in what is compiled outside tests.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let sources = source_files(&root);
    let source = |name: &str| -> &str {
        let found = sources.iter().find(|(file, _)| file == name);
        &found.unwrap_or_else(|| panic!("{name} was not read")).1
    };
    for name in [
        "adapter.rs",
        "bin/obdkit-adapter.rs",
        "recording/replay.rs",
        "recording/scenarios.rs",
    ] {
        source(name);
    }
    for (name, text) in &sources {
        let allowed = match name.as_str() {
            // A line and the space of a resynchronisation, as counted above.
            "channel.rs" => 2,
            // The recorder hands the channel's writes on to the link it wraps, from the
            // two branches of its own `Link::write_all`.
            "recording/record.rs" => 2,
            // The serial port itself, under the `Link` trait.
            "link.rs" => 1,
            // A file of tests, which writes to simulated adapters, if it is compiled
            // for tests only.
            _ if name.ends_with("_tests.rs") => {
                let (parent, module) = match name.rsplit_once('/') {
                    Some((directory, file)) => (format!("{directory}/mod.rs"), file),
                    None => ("lib.rs".to_string(), name.as_str()),
                };
                let module = module.trim_end_matches(".rs");
                assert!(
                    source(&parent).contains(&format!("#[cfg(test)]\nmod {module};")),
                    "{name} is not compiled for tests only"
                );
                continue;
            }
            _ => 0,
        };
        let calls = without_test_module(text).matches(".write_all(").count();
        assert_eq!(calls, allowed, "{name}");
    }
    let recorder = without_test_module(source("recording/record.rs"));
    assert_eq!(recorder.matches("self.inner.write_all(bytes)").count(), 2);
    let serial = without_test_module(source("link.rs"));
    assert_eq!(serial.matches("self.port.write_all(bytes)").count(), 1);
    // A request is composed in one place, as a message with its identifier.
    let adapter = include_str!("../src/adapter.rs");
    assert_eq!(
        adapter.matches("format!(\"STPX h:{}, d:{bytes}\"").count(),
        1
    );
}

#[test]
fn the_link_and_the_channel_stay_private() {
    let library = include_str!("../src/lib.rs");
    let declarations: Vec<&str> = library
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("pub ") || line.starts_with("mod "))
        .collect();
    // Every module of the crate, as declared: a module added here is a place where
    // code could be put that the checks of single files do not know.
    let modules: Vec<&str> = library
        .lines()
        .filter(|line| line.contains("mod ") && !line.trim_start().starts_with("//"))
        .collect();
    assert_eq!(
        modules,
        [
            "pub mod adapter;",
            "pub mod answer;",
            "mod api_guarantees;",
            "mod channel;",
            "pub mod error;",
            "pub mod framing;",
            "pub mod isotp;",
            "mod link;",
            "mod powersave;",
            "pub mod raw;",
            "pub mod recording;",
            "pub mod request;",
            "pub mod transmit;",
            "pub mod write;",
            "mod driver_tests;",
            "mod framing_proof_tests;",
            "mod listen_tests;",
            "mod sim;",
            "mod transmit_tests;",
        ]
    );
    assert!(declarations.contains(&"mod channel;"), "{declarations:?}");
    assert!(declarations.contains(&"mod link;"), "{declarations:?}");
    for line in &declarations {
        if line.starts_with("pub ") {
            assert!(
                !line.contains("channel") && !line.contains("link") && !line.contains("sim"),
                "`{line}` makes a private module reachable"
            );
        }
    }
    for (name, source) in [
        ("channel.rs", include_str!("../src/channel.rs")),
        ("link.rs", include_str!("../src/link.rs")),
    ] {
        for line in source.lines().map(str::trim_start) {
            assert!(
                !line.starts_with("pub ") && !line.starts_with("pub(super)"),
                "{name}: `{line}` is visible outside the crate's own modules"
            );
        }
    }
    let adapter = include_str!("../src/adapter.rs");
    assert!(adapter.contains("pub(crate) fn with_link("));
    assert!(!adapter.contains("pub channel") && !adapter.contains("pub fn channel"));
}

#[test]
fn recording_adds_nothing_that_writes_to_an_adapter() {
    // Outside the crate a recording can be made, by opening the adapter with one, and
    // scrubbed, which is text in and text out. The link that records, the link that
    // replays and the file format are for the crate alone.
    let _: fn(&str, u32, &std::path::Path) -> Result<Adapter, Error> = Adapter::open_recording;
    let _: fn(&str) -> Result<obdkit_stn::recording::Scrubbed, obdkit_stn::recording::Refused> =
        obdkit_stn::recording::scrub;
    assert_eq!(
        public_functions(include_str!("../src/recording/scrub.rs")),
        ["scrub"]
    );
    let module = include_str!("../src/recording/mod.rs");
    let public: Vec<&str> = module
        .lines()
        .filter(|line| line.starts_with("pub ") || line.starts_with("pub("))
        .collect();
    assert_eq!(
        public,
        [
            "pub(crate) mod replay;",
            "pub(crate) use record::RecordingLink;",
            "pub use scrub::{scrub, Refused, Scrubbed};",
        ]
    );
    assert!(module.contains("#[cfg(test)]\npub(crate) mod replay;"));
    for (name, source) in [
        ("format.rs", include_str!("../src/recording/format.rs")),
        ("record.rs", include_str!("../src/recording/record.rs")),
        ("replay.rs", include_str!("../src/recording/replay.rs")),
    ] {
        for line in source.lines().map(str::trim_start) {
            assert!(
                !line.starts_with("pub ") && !line.starts_with("pub(super)"),
                "{name}: `{line}` is visible outside the crate's own modules"
            );
        }
    }
    // The replay shares nothing with the simulated adapter, and the scrubber touches no
    // link at all.
    let replay = include_str!("../src/recording/replay.rs");
    assert!(!replay.contains("sim::") && !replay.contains("channel::"));
    let scrubber = include_str!("../src/recording/scrub.rs");
    assert!(!scrubber.contains("link::") && !scrubber.contains("dyn Link"));
}

#[test]
fn opening_with_a_recording_sends_nothing_when_the_port_cannot_be_opened() {
    let missing = std::env::temp_dir().join("obdkit-no-such-port");
    let recording =
        std::env::temp_dir().join(format!("obdkit-recording-{}.rec", std::process::id()));
    let _ = std::fs::remove_file(&recording);
    match Adapter::open_recording(missing.to_str().unwrap(), 115_200, &recording) {
        Err(Error::Io(_)) => {}
        Err(other) => panic!("expected an I/O error, got {other:?}"),
        Ok(_) => panic!("opened a port that does not exist"),
    }
    assert!(
        !recording.exists(),
        "no recording is started without a port"
    );
}

#[test]
fn the_driver_and_its_simulator_tests_do_not_use_the_system_clock() {
    // The driver measures every wait on the clock of its link, so that the simulated
    // adapter can supply one that does not depend on how fast a test runs.
    for (name, text) in [
        ("channel.rs", include_str!("../src/channel.rs")),
        ("adapter.rs", include_str!("../src/adapter.rs")),
    ] {
        for clock in ["Instant::now", "SystemTime", "thread::sleep", ".elapsed()"] {
            assert!(!text.contains(clock), "{name} uses {clock}");
        }
    }
    // The stand-ins for hardware read the system clock once, to start a clock of their
    // own, and never sleep.
    for (name, text) in [
        ("sim.rs", include_str!("../src/sim.rs")),
        ("driver_tests.rs", include_str!("../src/driver_tests.rs")),
        (
            "api_guarantees.rs",
            include_str!("../src/api_guarantees.rs"),
        ),
    ] {
        assert_eq!(text.matches("Instant::now").count(), 1, "{name}");
        for clock in ["SystemTime", "thread::sleep", ".elapsed()"] {
            assert!(!text.contains(clock), "{name} uses {clock}");
        }
    }
    // A recording is stamped by the clock of the link it records, and a replay keeps a
    // clock of its own.
    for (name, text, system_clock_reads) in [
        ("record.rs", include_str!("../src/recording/record.rs"), 0),
        ("format.rs", include_str!("../src/recording/format.rs"), 0),
        ("scrub.rs", include_str!("../src/recording/scrub.rs"), 0),
        ("replay.rs", include_str!("../src/recording/replay.rs"), 1),
        (
            "replay_tests.rs",
            include_str!("../src/recording/replay_tests.rs"),
            0,
        ),
        (
            "scrub_tests.rs",
            include_str!("../src/recording/scrub_tests.rs"),
            0,
        ),
    ] {
        assert_eq!(
            text.matches("Instant::now").count(),
            system_clock_reads,
            "{name}"
        );
        for clock in ["SystemTime", "thread::sleep", ".elapsed()"] {
            assert!(!text.contains(clock), "{name} uses {clock}");
        }
    }
}

#[test]
fn the_signatures_that_carry_requests_take_the_checked_types() {
    let _: fn(&[u8]) -> Result<ReadRequest, Error> = ReadRequest::new;
    let _: fn(&mut Adapter, &CanTarget, &ReadRequest) -> Result<Vec<Message>, Error> =
        Adapter::can_request;
    let _: fn(CanId, CanId) -> Result<CanTarget, Error> = CanTarget::physical;
    let _: fn(u32) -> Option<CanId> = CanId::new;
    let _: fn(u32) -> Option<CanId> = CanId::extended;
    let _: fn(&mut Adapter, Protocol) -> Result<(), Error> = Adapter::set_protocol;
    let _: fn(&mut Adapter, u16) -> Result<(), Error> = Adapter::set_response_timeout;
    let _: fn(&mut Adapter, bool) -> Result<(), Error> = Adapter::set_adaptive_timing;
    let _: fn(&mut Adapter) -> Result<(), Error> = Adapter::close_protocol;
    let _: fn(&mut Adapter) -> Result<(), Error> = Adapter::reinitialise;
    // Listening takes what to listen to and when to stop, and nothing that could be sent.
    let _: fn(&mut Adapter, &Listen, ListenLimits) -> Result<Capture, Error> = Adapter::listen;
    let _: fn(RawProtocol, &[IdFilter]) -> Result<Listen, Error> = Listen::new;
    let _: fn(u16, std::time::Duration) -> Result<ListenLimits, Error> = ListenLimits::new;
    let _: fn(CanId) -> IdFilter = IdFilter::exactly;
    let _: fn(CanId, u32) -> Result<IdFilter, Error> = IdFilter::masked;
    let _: fn(IdBits) -> IdFilter = IdFilter::everything;
}

#[test]
fn opening_a_port_that_does_not_exist_is_an_io_error() {
    let missing = std::env::temp_dir().join("obdkit-no-such-port");
    match Adapter::open(missing.to_str().unwrap(), 115_200) {
        Err(Error::Io(_)) => {}
        Err(other) => panic!("expected an I/O error, got {other:?}"),
        Ok(_) => panic!("opened a port that does not exist"),
    }
}

// ---- listening

#[test]
fn the_raw_presets_are_the_four_iso_11898_ones_and_no_protocol_for_requests() {
    let presets: Vec<(u8, IdBits)> = [
        RawProtocol::HsCan500Kbps11Bit,
        RawProtocol::HsCan500Kbps29Bit,
        RawProtocol::MsCan125Kbps11Bit,
        RawProtocol::MsCan125Kbps29Bit,
    ]
    .iter()
    .map(|protocol| (protocol.preset(), protocol.id_bits()))
    .collect();
    assert_eq!(
        presets,
        [
            (31, IdBits::Eleven),
            (32, IdBits::TwentyNine),
            (51, IdBits::Eleven),
            (52, IdBits::TwentyNine),
        ]
    );
    // No raw preset is among the presets a request can be sent on.
    let for_requests = [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::MsCan125Kbps,
        Protocol::HsCan500Kbps29Bit,
        Protocol::HsCan250Kbps29Bit,
    ]
    .map(|protocol| protocol.preset());
    assert!(presets
        .iter()
        .all(|(preset, _)| !for_requests.contains(preset)));
}

/// An identifier of `bits` from the low bits of `value`.
fn identifier(bits: IdBits, value: u32) -> CanId {
    match bits {
        IdBits::Eleven => CanId::new(value & 0x7FF),
        IdBits::TwentyNine => CanId::extended(value & 0x1FFF_FFFF),
    }
    .unwrap()
}

#[test]
fn a_filter_is_built_only_from_a_mask_and_a_pattern_that_fit_and_accepts_what_they_say() {
    // Written out from `docs/driver.md`: the mask has no bit outside the identifier's
    // length, the pattern has no bit outside the mask, and the filter accepts the
    // identifiers of the same length that equal the pattern in the bits of the mask.
    let mut random = Random(0x0BD0_0012);
    let (mut built, mut refused) = (0, 0);
    for _ in 0..20_000 {
        let bits = [IdBits::Eleven, IdBits::TwentyNine][random.below(2)];
        let highest = match bits {
            IdBits::Eleven => 0x7FF,
            IdBits::TwentyNine => 0x1FFF_FFFF,
        };
        let pattern = identifier(bits, random.next() as u32);
        // Masks of every kind: any 32 bits, in range, and with the pattern's bits in.
        let mask = match random.below(3) {
            0 => random.next() as u32,
            1 => random.next() as u32 & highest,
            _ => (random.next() as u32 & highest) | pattern.raw(),
        };
        let allowed = mask <= highest && pattern.raw() & !mask == 0;
        match IdFilter::masked(pattern, mask) {
            Ok(filter) => {
                assert!(allowed, "{pattern} under {mask:X} was built");
                built += 1;
                for _ in 0..8 {
                    let same = identifier(bits, random.next() as u32);
                    assert_eq!(
                        filter.accepts(same),
                        same.raw() & mask == pattern.raw(),
                        "{same} against {pattern} under {mask:X}"
                    );
                    let near = identifier(bits, pattern.raw() ^ (1 << random.below(29)));
                    assert_eq!(filter.accepts(near), near.raw() & mask == pattern.raw());
                }
                assert!(filter.accepts(pattern));
                // An identifier of the other length never passes, whatever its value.
                let other = match bits {
                    IdBits::Eleven => CanId::extended(pattern.raw()).unwrap(),
                    IdBits::TwentyNine => identifier(IdBits::Eleven, pattern.raw()),
                };
                assert!(!filter.accepts(other));
            }
            Err(Error::RequestRefused(_)) => {
                assert!(!allowed, "{pattern} under {mask:X} was refused");
                refused += 1;
            }
            Err(other) => panic!("{other:?}"),
        }
    }
    assert!(
        built > 5000 && refused > 5000,
        "{built} built, {refused} refused"
    );
    for bits in [IdBits::Eleven, IdBits::TwentyNine] {
        let everything = IdFilter::everything(bits);
        for _ in 0..1000 {
            let value = random.next() as u32;
            assert!(everything.accepts(identifier(bits, value)));
        }
        let one = identifier(bits, 0x0120_0021);
        assert_eq!(
            IdFilter::exactly(one),
            IdFilter::masked(
                one,
                match bits {
                    IdBits::Eleven => 0x7FF,
                    IdBits::TwentyNine => 0x1FFF_FFFF,
                }
            )
            .unwrap()
        );
    }
}

#[test]
fn what_to_listen_to_and_for_how_long_are_refused_outside_their_limits() {
    let raw = [
        RawProtocol::HsCan500Kbps11Bit,
        RawProtocol::HsCan500Kbps29Bit,
        RawProtocol::MsCan125Kbps11Bit,
        RawProtocol::MsCan125Kbps29Bit,
    ];
    // One to eight filters, each for identifiers as long as the preset's.
    for protocol in raw {
        for count in 0..=12u32 {
            for odd_one in [None, Some(0), Some(count.saturating_sub(1))] {
                let filters: Vec<IdFilter> = (0..count)
                    .map(|index| {
                        let bits = match (odd_one == Some(index), protocol.id_bits()) {
                            (false, bits) => bits,
                            (true, IdBits::Eleven) => IdBits::TwentyNine,
                            (true, IdBits::TwentyNine) => IdBits::Eleven,
                        };
                        IdFilter::exactly(identifier(bits, 0x100 + index))
                    })
                    .collect();
                let allowed = (1..=8).contains(&count) && odd_one.is_none();
                match Listen::new(protocol, &filters) {
                    Ok(_) => assert!(allowed, "{protocol:?} with {count} filters"),
                    Err(Error::RequestRefused(_)) => {
                        assert!(!allowed || count == 0, "{protocol:?} with {count} filters")
                    }
                    Err(other) => panic!("{other:?}"),
                }
                if count == 0 {
                    assert!(Listen::new(protocol, &filters).is_err());
                }
            }
        }
    }
    // 1 to 32767 frames, 100 ms to 10 minutes. There is no way to leave either out.
    let second = std::time::Duration::from_secs(1);
    for frames in 0..=u16::MAX {
        assert_eq!(
            ListenLimits::new(frames, second).is_ok(),
            (1..=32_767).contains(&frames),
            "{frames}"
        );
    }
    for (microseconds, allowed) in [
        (0, false),
        (1, false),
        (1000, false),
        (99_999, false),
        (100_000, true),
        (100_001, true),
        (600_000_000, true),
        (600_000_001, false),
        (3_600_000_000, false),
    ] {
        let time = std::time::Duration::from_micros(microseconds);
        assert_eq!(ListenLimits::new(1, time).is_ok(), allowed, "{time:?}");
    }
    assert!(ListenLimits::new(1, std::time::Duration::MAX).is_err());
}

#[test]
fn a_capture_is_plain_data_about_what_was_heard() {
    let frame = RawFrame {
        id: CanId::extended(0x0120_0021).unwrap(),
        data: vec![0x11, 0x22],
        at: std::time::Duration::from_millis(5),
    };
    let capture = Capture {
        frames: vec![frame.clone()],
        ended: Ended::TimeLimit,
    };
    assert_eq!(capture.frames, [frame]);
    assert_ne!(Ended::TimeLimit, Ended::FrameLimit);
}

#[test]
fn listening_adds_no_way_to_send_bytes_or_commands() {
    // The module of the listen types reaches neither the link nor the channel, and
    // writes nothing: it builds one command, a pass filter, out of an identifier and a
    // mask that it has checked.
    let raw = without_test_module(include_str!("../src/raw.rs"));
    for reach in [
        "crate::channel",
        "crate::link",
        "write_all",
        "dyn Link",
        "Channel",
    ] {
        assert!(!raw.contains(reach), "raw.rs uses {reach}");
    }
    assert_eq!(raw.matches("\"STFPA {}, {}\"").count(), 1);
    assert_eq!(
        raw.matches("\"ST").count(),
        2,
        "one command and one message"
    );
    assert_eq!(raw.matches("\"AT").count(), 0);
    // Nothing that a caller could put text or bytes into is public there.
    for line in raw.lines().map(str::trim_start) {
        if line.starts_with("pub fn ") {
            assert!(
                !line.contains("&str") && !line.contains("String") && !line.contains("u8]"),
                "`{line}` takes text or bytes"
            );
        }
    }
    // In the adapter, listening writes fixed commands, a preset number from a list, the
    // filters, and one monitoring command with a count. It never opens the protocol,
    // never monitors in a mode that acknowledges, and composes no message.
    let adapter = without_test_module(include_str!("../src/adapter.rs"));
    let start = adapter.find("pub fn listen(").expect("the function");
    let end = adapter.find("    /// Starts a raw CAN session under `sanction`");
    let listening = &adapter[start..end.expect("the function after")];
    let written: Vec<&str> = listening
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|text| text.starts_with("ST") || text.starts_with("AT"))
        .collect();
    assert_eq!(
        written,
        [
            "STPC",
            "STP {}",
            "STCMM 0",
            "ATCM {open}",
            "ATCF {open}",
            "STFAC",
            "STM {}",
            "STFAC",
            "ATCRA",
            "STPC",
            "STP {}"
        ]
    );
    for never in ["STPX", "STPO", "STMA", "ATMA", "STCMM 1", "STCMM 2", "ATSH"] {
        assert!(!listening.contains(never), "listening writes {never}");
    }
    // The count and the time come from limits that were checked when they were built.
    assert!(listening.contains("format!(\"STM {}\", limits.frames())"));
    // The adapter module still has one place that composes a message for the bus.
    assert_eq!(adapter.matches("\"STPX h:").count(), 1);
    let library = include_str!("../src/lib.rs");
    assert!(library.contains("\npub mod raw;\n"));
    assert!(library.contains(
        "pub use raw::{\n    Capture, Ended, Flow, IdFilter, Listen, ListenLimits, RawFrame, RawProtocol, Receiver,\n    Unconfirmed, WhyUnconfirmed,\n};"
    ));
    // Listening that hands frames over takes the same two values and something to hand
    // them to, which gets frames and says whether to go on, and nothing else.
    let _: fn(
        &mut Adapter,
        &Listen,
        ListenLimits,
        &mut dyn Receiver,
    ) -> Result<Ended, Unconfirmed> = Adapter::listen_with;
    let receiver = raw.find("pub trait Receiver").expect("the trait");
    let receiver = &raw[receiver..raw[receiver..].find("\n}\n").unwrap() + receiver];
    let methods: Vec<&str> = receiver
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("fn "))
        .collect();
    assert_eq!(
        methods,
        [
            "frame(&mut self, frame: RawFrame) -> Flow;",
            "pause(&mut self) -> Flow {"
        ]
    );
}

// ---- raw transmit

/// Whether a frame of the Volvo P1 framing is a read. Written out here from
/// `docs/raw-can.md` and the documentation of `Framing::VolvoP1`: eight bytes, byte 0 is
/// C8 plus the number of bytes that count after it, then the unit address, the service
/// and its parameters, then padding of 00. The reads are A6 with an identifier of two
/// bytes and 01, AE 1B, and B9 with block F0, F5, FB or FC.
fn a_p1_read(frame: &[u8]) -> bool {
    if frame.len() != 8 || !(0xCA..=0xCF).contains(&frame[0]) {
        return false;
    }
    let counted = usize::from(frame[0] - 0xC8);
    if frame[1 + counted..].iter().any(|byte| *byte != 0) {
        return false;
    }
    match (frame[2], &frame[3..1 + counted]) {
        // An identifier whose first byte is a service of the framing is never read.
        (0xA6, [first, _, 0x01]) => !(0xA0..=0xBF).contains(first),
        (0xAE, [0x1B]) => true,
        (0xB9, [0xF0 | 0xF5 | 0xFB | 0xFC]) => true,
        _ => false,
    }
}

#[test]
fn a_sanction_names_a_framing_on_its_own_identifier_and_preset_and_nothing_wider() {
    let p1 = Framing::VolvoP1;
    assert_eq!(p1.request_id(), CanId::extended(0x000F_FFFE).unwrap());
    let presets = [
        RawProtocol::HsCan500Kbps11Bit,
        RawProtocol::HsCan500Kbps29Bit,
        RawProtocol::MsCan125Kbps11Bit,
        RawProtocol::MsCan125Kbps29Bit,
    ];
    for protocol in presets {
        let defined = [32, 52].contains(&protocol.preset());
        assert_eq!(p1.is_defined_on(protocol), defined);
        assert_eq!(
            RawSanction::new(protocol)
                .reads(p1.request_id(), p1, &[UnitReads::of(0x50).block(0xFB)])
                .is_ok(),
            defined
        );
    }
    // Reads are sanctioned on the framing's identifier and on no other, of any length.
    let mut random = Random(0x0BD0_7001);
    for _ in 0..20_000 {
        let value = random.next() as u32 & 0x1FFF_FFFF;
        let ids = [CanId::extended(value), CanId::new(value & 0x7FF)];
        for id in ids.into_iter().flatten() {
            let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit).reads(
                id,
                p1,
                &[UnitReads::of(0x50).block(0xFB)],
            );
            assert_eq!(sanction.is_ok(), id == p1.request_id(), "{id}");
        }
    }
    // An answer filter is for identifiers as long as the preset's.
    for protocol in presets {
        for bits in [IdBits::Eleven, IdBits::TwentyNine] {
            assert_eq!(
                RawSanction::new(protocol)
                    .answers_from(IdFilter::everything(bits))
                    .is_ok(),
                bits == protocol.id_bits()
            );
        }
    }
    // The signatures: a sanction is built by value, from checked types, and a session
    // comes only out of an adapter and a sanction.
    let _: fn(RawProtocol) -> RawSanction = RawSanction::new;
    let _: fn(RawSanction, CanId, Framing, &[UnitReads]) -> Result<RawSanction, Error> =
        RawSanction::reads;
    // What may be read from a unit is named piece by piece, starting from nothing.
    let _: fn(u8) -> UnitReads = UnitReads::of;
    let _: fn(UnitReads, std::ops::RangeInclusive<u16>) -> UnitReads = UnitReads::identifiers;
    let _: fn(UnitReads, u8) -> UnitReads = UnitReads::block;
    let _: fn(UnitReads) -> UnitReads = UnitReads::trouble_codes;
    let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
    assert!(sanction
        .reads(p1.request_id(), p1, &[UnitReads::of(0x50)])
        .is_err());
    let _: fn(RawSanction, IdFilter) -> Result<RawSanction, Error> = RawSanction::answers_from;
    let _: for<'a> fn(
        &'a mut Adapter,
        RawSanction,
        std::time::Duration,
    ) -> Result<RawSession<'a>, Error> = Adapter::raw_session;
}

/// A session sends one frame of bytes it checks and gives back frames, and is closed by
/// value. Never called: it holds if it compiles.
#[allow(dead_code)]
fn a_session_takes_an_identifier_and_bytes_and_is_used_up_by_closing(
    mut session: RawSession<'_>,
    id: CanId,
    data: &[u8],
) -> Result<(), Error> {
    let _: Vec<RawFrame> = session.exchange(id, data)?;
    session.close()
}

#[test]
fn the_read_list_of_the_p1_framing_is_the_one_written_out_here() {
    // The read list lives in `src/framing.rs`, where a test walks every service through
    // the check itself. From outside the crate the list shows in its documentation and
    // in its constants, which are compared here with the list in `a_p1_read`.
    let framing = without_test_module(include_str!("../src/framing.rs"));
    for constant in [
        "const P1_REQUEST_ID: u32 = 0x000F_FFFE;",
        "const P1_FRAME_LENGTH: usize = 8;",
        "const P1_SINGLE_FRAME_MARKER: u8 = 0xC8;",
        "const P1_PADDING: u8 = 0x00;",
        "const P1_READ_BY_IDENTIFIER: u8 = 0xA6;",
        "const P1_READ_BY_IDENTIFIER_ENDING: u8 = 0x01;",
        "const P1_READ_TROUBLE_CODES: u8 = 0xAE;",
        "const P1_LIST_TROUBLE_CODES: u8 = 0x1B;",
        "const P1_READ_DATA_BLOCK: u8 = 0xB9;",
        "const P1_READABLE_BLOCKS: [u8; 4] = [0xF0, 0xF5, 0xFB, 0xFC];",
    ] {
        assert!(framing.contains(constant), "{constant}");
    }
    // No other service byte is named in the module: a service added to the list shows
    // here as a constant that is not on this one. The one byte that is no part of a
    // request is what a positive answer adds to the service.
    assert!(framing.contains("const P1_POSITIVE_ANSWER: u8 = 0x40;"));
    let bytes: Vec<&str> = framing
        .lines()
        .filter(|line| line.starts_with("const ") && line.contains(": u8 = "))
        .collect();
    assert_eq!(bytes.len(), 8, "{bytes:?}");
    // The frames the crate builds for a read are reads by the list written out here
    // exactly when the block or the identifier is on it.
    let p1 = Framing::VolvoP1;
    for unit in [0x00, 0x50, 0xFF] {
        for block in 0..=u8::MAX {
            let frame = p1.read_request(unit, FramingRead::Block(block));
            assert_eq!(
                a_p1_read(&frame),
                [0xF0, 0xF5, 0xFB, 0xFC].contains(&block),
                "{frame:02X?}"
            );
        }
        for identifier in 0..=u16::MAX {
            let frame = p1.read_request(unit, FramingRead::Identifier(identifier));
            assert_eq!(
                a_p1_read(&frame),
                !(0xA000..=0xBFFF).contains(&identifier),
                "{frame:02X?}"
            );
        }
        assert!(a_p1_read(&p1.read_request(unit, FramingRead::TroubleCodes)));
    }
    assert!(a_p1_read(&[0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0]));
    assert!(a_p1_read(&[0xCD, 0x50, 0xA6, 0x00, 0x7E, 0x01, 0, 0]));
    assert!(a_p1_read(&[0xCB, 0x50, 0xAE, 0x1B, 0, 0, 0, 0]));
    assert!(a_p1_read(&[0xCB, 0x50, 0xB9, 0xF0, 0, 0, 0, 0]));
    // The serial number and the software block, other sub-functions of the trouble
    // code service, and the list with a code behind its sub-function.
    assert!(!a_p1_read(&[0xCB, 0x50, 0xB9, 0xF8, 0, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCB, 0x50, 0xB9, 0xF2, 0, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCB, 0x50, 0xAE, 0x31, 0, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCB, 0x50, 0xAE, 0x11, 0, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCD, 0x50, 0xAE, 0x1B, 0xE0, 0x03, 0, 0]));
    assert!(!a_p1_read(&[0xCC, 0x51, 0xB8, 0x0A, 0x01, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCB, 0x50, 0xAF, 0x11, 0, 0, 0, 0]));
    assert!(!a_p1_read(&[0xCB, 0x50, 0xB9, 0x01, 0, 0, 0, 0]));
}

/// How often `needle` stands in `line`. A needle that is a name is counted only where
/// it stands as a whole name, so `raw_transmit` is not found in `raw_transmit_pads`.
fn occurrences(line: &str, needle: &str) -> usize {
    let part_of_a_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !needle.chars().all(part_of_a_name) {
        return line.matches(needle).count();
    }
    line.match_indices(needle)
        .filter(|(at, _)| {
            let before = line[..*at].chars().next_back();
            let after = line[at + needle.len()..].chars().next();
            !before.is_some_and(part_of_a_name) && !after.is_some_and(part_of_a_name)
        })
        .count()
}

#[test]
fn a_raw_frame_reaches_the_adapter_in_one_place_and_only_from_a_session() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let sources = source_files(&root);
    let compiled = |name: &str| -> &str {
        let found = sources.iter().find(|(file, _)| file == name);
        without_test_module(&found.unwrap_or_else(|| panic!("{name} was not read")).1)
    };
    // The line is composed once, in the channel, always with the identifier, the data
    // and the response window, and written through the function that refuses a line
    // that is not idle.
    let channel = compiled("channel.rs");
    let line = "format!(\"STPX h:{identifier}, d:{digits}, t:{window_ms}\")";
    assert_eq!(channel.matches(line).count(), 1);
    // The channel composes two lines that transmit: this one, and the line of a write
    // (`a_write_reaches_the_adapter_in_one_place_and_only_from_a_confirmed_plan`).
    assert_eq!(channel.matches("\"STPX").count(), 2);
    let start = channel
        .find("pub(crate) fn raw_transmit(")
        .expect("the function");
    let body = &channel[start..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    assert!(body.contains(line) && body.contains("self.command_if_idle(&command, patience)"));
    // The line that a dropped session writes is a fixed one.
    assert_eq!(
        channel
            .matches("const CLOSE_PROTOCOL: &str = \"STPC\";")
            .count(),
        1
    );
    // The functions that send take a frame a sanction has admitted, and nothing else
    // that could carry bytes: the type seals them, and `src/transmit.rs` has the test
    // that the frame cannot be built outside its module.
    let adapter = compiled("adapter.rs");
    let session = compiled("transmit.rs");
    assert!(channel.contains("        frame: &Admitted<'_>,\n        window_ms: u16,"));
    let signature = "pub(crate) fn transmit_raw(&mut self, frame: &Admitted<'_>)";
    assert_eq!(
        adapter
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .matches(signature)
            .count(),
        1
    );
    assert!(!adapter.contains("pub fn transmit_raw"));
    assert!(session.contains("pub struct Admitted<'a> {\n    protocol: RawProtocol,"));
    assert!(!session.contains("    pub protocol:") && !session.contains("    pub data:"));
    // As a second line, the source of the whole crate, tests included: where each of
    // these names stands in code, in any form of call (a method, a path), and how
    // often. Every source file is read, so a file added later is covered too.
    let uses = |needle: &str| -> Vec<(&str, usize)> {
        sources
            .iter()
            .map(|(name, text)| {
                // Code only: a documentation test that shows a call failing to compile
                // is not a call.
                let count: usize = text
                    .lines()
                    .filter(|line| !line.trim_start().starts_with("//"))
                    .map(|line| occurrences(line, needle))
                    .sum();
                (name.as_str(), count)
            })
            .filter(|(_, count)| *count > 0)
            .collect()
    };
    let files =
        |needle: &str| -> Vec<&str> { uses(needle).into_iter().map(|(name, _)| name).collect() };
    // The channel's function: defined once, called once, from the adapter's.
    // The bare names are counted, so that a function taken as a value (an alias, a
    // function pointer) is found like a call.
    assert_eq!(uses("raw_transmit"), [("adapter.rs", 1), ("channel.rs", 1)]);
    assert_eq!(channel.matches("fn raw_transmit(").count(), 1);
    assert_eq!(adapter.matches(".raw_transmit(frame, ").count(), 1);
    // The adapter's function: defined once there, and called in the module of the
    // sanction only, once outside its tests, from `send`.
    assert_eq!(files("transmit_raw"), ["adapter.rs", "transmit.rs"]);
    assert_eq!(uses("transmit_raw")[0], ("adapter.rs", 1));
    assert_eq!(
        session.matches("self.adapter.transmit_raw(frame)").count(),
        1
    );
    // An admitted frame is written out as a value in that module only, and outside
    // its tests once, where the sanction has checked the frame.
    assert_eq!(files("Admitted {"), ["transmit.rs"]);
    let session_code: Vec<&str> = session
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let session_code = session_code.join("\n");
    assert_eq!(session_code.matches("Admitted {").count(), 1);
    assert_eq!(occurrences(&session_code, "transmit_raw"), 1);
    assert_eq!(
        occurrences("let send = Adapter::transmit_raw;", "transmit_raw"),
        1
    );
    assert_eq!(
        occurrences("sim.raw_transmit_pads = true;", "raw_transmit"),
        0
    );
    // The type has its four accessors and nothing else: no constructor, no `Self {`,
    // no second `impl`, no trait that could make one.
    assert_eq!(session_code.matches("impl Admitted").count(), 1);
    assert_eq!(session_code.matches("for Admitted").count(), 0);
    let start = session_code.find("impl Admitted<'_> {").expect("the impl");
    let body = &session_code[start..];
    let body = &body[..body.find("\n}\n").expect("its end")];
    let functions: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("fn "))
        .collect();
    assert_eq!(
        functions,
        [
            "pub(crate) fn protocol(&self) -> RawProtocol {",
            "pub(crate) fn id(&self) -> CanId {",
            "pub(crate) fn data(&self) -> &[u8] {",
            "pub(crate) fn window(&self) -> Duration {",
        ]
    );
    assert!(
        !body.contains("Self {") && !body.contains("Self("),
        "{body}"
    );
    assert!(session.contains("#[derive(Debug)]\npub struct Admitted<'a> {"));
    assert_eq!(files(".close_protocol_unanswered("), ["adapter.rs"]);
    assert_eq!(files(".abandon_raw_session("), ["transmit.rs"]);
    // No macro in the crate could hide such a call: the one macro is in a file of
    // tests and names a fixture.
    assert_eq!(files("macro_rules!"), ["recording/replay_tests.rs"]);
    // In the session, the frame is checked against the sanction before the function
    // that sends is reached.
    let start = session.find("pub fn exchange(").expect("the function");
    let body = &session[start..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    let checked = body.find("let frame = self.sanction.admits(id, data)?;");
    let sent = body.find("self.send(&frame)");
    assert!(
        matches!((checked, sent), (Some(checked), Some(sent)) if checked < sent),
        "{body}"
    );
    // And the adapter's function refuses outside a session on the frame's preset.
    let start = adapter
        .find("pub(crate) fn transmit_raw(")
        .expect("the function");
    assert!(adapter[start..].contains("if self.in_raw_session != Some(protocol) {"));
    // The session and the framing reach neither the link nor the channel, and write no
    // command of their own.
    for name in ["transmit.rs", "framing.rs"] {
        let text = compiled(name);
        for reach in ["crate::channel", "crate::link", "write_all", "dyn Link"] {
            assert!(!text.contains(reach), "{name} uses {reach}");
        }
        // The one text that starts like a command is the message `STOPPED`, which is
        // read and never written.
        let stopped = text.matches("\"STOPPED\"").count();
        assert_eq!(text.matches("\"ST").count(), stopped, "{name}");
        assert_eq!(text.matches("\"AT").count(), 0, "{name}");
        // No public function there takes text.
        for line in text.lines().map(str::trim_start) {
            if line.starts_with("pub fn ") {
                assert!(!line.contains("&str") && !line.contains("String"), "{line}");
            }
        }
    }
    // Whole-frame patterns and the override for a quiet bus are compiled only with the
    // cargo feature `bench`.
    for gated in [
        "pub fn on_a_quiet_bus(",
        "pub fn unclassified(",
        "Frames(Vec<Vec<u8>>),",
    ] {
        let at = session.find(gated).expect(gated);
        let before = session[..at].trim_end();
        assert!(before.ends_with("#[cfg(feature = \"bench\")]"), "{gated}");
    }
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("\nbench = []\n"));
    assert!(manifest.contains("default = [\"serial\"]"));
    // What the adapter writes for a session: the lines of entering, in order, and the
    // lines of leaving. It never opens the protocol itself, never monitors in a mode
    // that acknowledges, and composes no message.
    let start = adapter.find("pub fn raw_session(").expect("the function");
    let end =
        adapter.find("    /// Sets the identifier that a line of hex digits would be sent on");
    let entering_and_leaving = &adapter[start..end.expect("the function after")];
    let written: Vec<&str> = entering_and_leaving
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|text| text.starts_with("ST") || text.starts_with("AT"))
        .collect();
    assert_eq!(
        written,
        [
            "STPC",
            "STP {}",
            "STCMM 0",
            "ATCM {open}",
            "ATCF {open}",
            "STFAC",
            "STFPA {open}, {open}",
            "STM {BIT_RATE_CHECK_FRAMES}",
            "STPC",
            "STFAC",
            "ATSH {header}",
            "ATAT0",
            "ATAT1",
            "ATAT0",
            "STFAC",
            "ATCRA",
            "STPC",
            "STP {}",
        ]
    );
    for never in [
        "STPX", "STPO", "STMA", "ATMA", "STCMM 1", "STCMM 2", "ATCAF",
    ] {
        assert!(!entering_and_leaving.contains(never), "{never}");
    }
    assert!(session.contains("pub(crate) const BIT_RATE_CHECK_FRAMES: u16 = 3;"));
    let library = include_str!("../src/lib.rs");
    assert!(library.contains("\npub mod transmit;\n") && library.contains("\npub mod framing;\n"));
    assert!(library.contains("pub use transmit::{RawSanction, RawSession};"));
    assert!(library.contains("pub use framing::{Framing, FramingRead, UnitReads};"));
}

#[test]
fn a_write_reaches_the_adapter_in_one_place_and_only_from_a_confirmed_plan() {
    // What the types guarantee is in `src/write/sealed.rs`: a request is made from a
    // proof that only the checks before a write produce, and is used up by the
    // function that sends it. This test guards what the types cannot: that nothing
    // is added to the sealed module, the channel or the adapter that makes or sends
    // a request another way. Names are matched without their parentheses, so that a
    // function taken as a value is found like a call.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let sources = source_files(&root);
    let compiled = |name: &str| -> &str {
        let found = sources.iter().find(|(file, _)| file == name);
        without_test_module(&found.unwrap_or_else(|| panic!("{name} was not read")).1)
    };
    let code = |name: &str| -> String {
        compiled(name)
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // Where a name stands in code that is compiled outside tests, by file.
    let uses = |needle: &str| -> Vec<(String, usize)> {
        sources
            .iter()
            .filter(|(name, _)| !name.ends_with("_tests.rs"))
            .map(|(name, _)| {
                let count: usize = code(name)
                    .lines()
                    .map(|line| occurrences(line, needle))
                    .sum();
                (name.clone(), count)
            })
            .filter(|(_, count)| *count > 0)
            .collect()
    };
    let at = |name: &str, count: usize| (name.to_owned(), count);

    // The line is composed once, in the channel, with the identifier and the data and
    // no timeout, from a write request and nothing else, and handed to the link once.
    let channel = code("channel.rs");
    let line = "format!(\"STPX h:{target}, d:{bytes}\")";
    assert_eq!(channel.matches(line).count(), 1);
    let start = channel
        .find("pub(crate) fn write_once(")
        .expect("the function");
    let body = &channel[start..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    assert!(body.contains("request: &WriteRequest,") && body.contains(line));
    assert_eq!(body.matches("self.write_line(&line)").count(), 1);
    for word in [
        "for ",
        "while ",
        "loop ",
        "self.send(",
        "self.exchange(",
        "self.command",
    ] {
        assert!(
            !body.contains(word),
            "`{word}` in the function that writes a write"
        );
    }
    // The channel's function is named twice: where it is defined, and in the
    // adapter's function. The adapter's is named twice: where it is defined, and in
    // the executor.
    assert_eq!(
        uses("write_once"),
        [at("adapter.rs", 1), at("channel.rs", 1)]
    );
    assert_eq!(
        uses("send_write"),
        [at("adapter.rs", 1), at("write/execute.rs", 1)]
    );
    // It takes the request by value, so a request is sent once, and it is not public.
    let adapter = code("adapter.rs");
    let signature =
        "pub(crate) fn send_write(&mut self, request: WriteRequest) -> Result<WriteAnswer>";
    assert_eq!(
        adapter
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .matches(signature)
            .count(),
        1
    );
    assert!(!adapter.contains("pub fn send_write"));
    let executor = code("write/execute.rs");
    assert_eq!(
        executor.matches("self.adapter.send_write(request)").count(),
        1
    );

    // The sealed module: the request, the proof, one constructor of each, and the
    // checks. Nothing else.
    let sealed = code("write/sealed.rs");
    assert_eq!(
        sealed.matches("pub(crate) struct WriteRequest {").count(),
        1
    );
    assert_eq!(sealed.matches("pub(super) struct Prechecked {").count(), 1);
    // Each is written out as a value once: the request in its constructor, the proof
    // at the end of the checks.
    assert_eq!(sealed.matches("Ok(WriteRequest {").count(), 1);
    assert_eq!(sealed.matches("Ok(Prechecked {").count(), 1);
    assert_eq!(sealed.matches("WriteRequest {").count(), 3);
    assert_eq!(sealed.matches("Prechecked {").count(), 2);
    // No second way to a value: no `Self {`, no path call on either type but the
    // one constructor, no trait written out for either, nothing derived but `Debug`.
    assert_eq!(
        sealed.matches("Self {").count() + sealed.matches("Self(").count(),
        0
    );
    assert_eq!(uses("WriteRequest::of"), [at("write/execute.rs", 1)]);
    for (name, _) in &sources {
        if name.ends_with("_tests.rs") {
            continue;
        }
        let text = code(name);
        let paths = text.matches("WriteRequest::").count();
        assert_eq!(paths, usize::from(name == "write/execute.rs"), "{name}");
        assert_eq!(text.matches("Prechecked::").count(), 0, "{name}");
    }
    let implementations: Vec<&str> = sealed
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("impl"))
        .collect();
    assert_eq!(
        implementations,
        ["impl WriteRequest {", "impl Connected<'_> {"]
    );
    // No trait is written out here for anything, and nothing is done in a loop.
    let traits_and_loops = sealed
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("for ")
                || line.starts_with("while ")
                || line.starts_with("loop ")
                || (line.starts_with("impl") && line.contains(" for "))
        })
        .count();
    assert_eq!(traits_and_loops, 0);
    assert_eq!(sealed.matches("#[derive(").count(), 2);
    assert_eq!(sealed.matches("#[derive(Debug)]").count(), 2);
    for field in ["target", "bytes", "window", "cap", "gate", "digest"] {
        assert!(!sealed.contains(&format!("    pub {field}:")), "{field}");
        assert!(
            !sealed.contains(&format!("    pub(crate) {field}:")),
            "{field}"
        );
        assert!(
            !sealed.contains(&format!("    pub(super) {field}:")),
            "{field}"
        );
    }
    // The functions of the sealed module are these.
    let functions: Vec<&str> = sealed
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("fn ") && !line.starts_with("let "))
        .map(|line| line.split("fn ").nth(1).unwrap().split('(').next().unwrap())
        .collect();
    assert_eq!(
        functions,
        ["of", "target", "bytes", "window", "cap", "until_the_intent",]
    );
    // The proof is made as the last thing the checks do, after the intent is on
    // record and the last voltage reading.
    let start = sealed.find("pub(super) fn until_the_intent(").unwrap();
    let checks = &sealed[start..];
    let order = [
        "host_power(host)?;",
        "listen_for_a_second_tester(",
        "self.default_session(records)?;",
        "self.adapter_voltages(records)?;",
        "self.standing_still(records)?;",
        "self.read_value(records)?",
        ".set_adaptive_timing(false)",
        ".intent(self.vehicle.vin()",
        "self.adapter_voltage(records)?;",
        "Ok(Prechecked {",
    ];
    let mut from = 0;
    for step in order {
        let found = checks[from..]
            .find(step)
            .unwrap_or_else(|| panic!("`{step}` is not where the order has it"));
        from += found + step.len();
    }
    // In the executor the request is made from the proof and moved into the one
    // function that sends, with nothing between.
    let start = executor.find("pub fn execute(").expect("the function");
    let body = &executor[start..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    let checked = body.find("self.until_the_intent(").expect("the checks");
    let made = body
        .find("WriteRequest::of(&confirmed, prechecked)")
        .expect("the request");
    let sent = body.find("self.send_once(request").expect("the send");
    assert!(checked < made && made < sent, "{body}");
    assert_eq!(uses("until_the_intent").len(), 2);
    assert_eq!(uses("send_once"), [at("write/execute.rs", 2)]);

    // The request is made of a confirmed plan and the proof, and its bytes are the
    // operation's, from the closed list: the plan holds no bytes of a request.
    let start = sealed.find("pub(super) fn of(").expect("the constructor");
    let constructor = &sealed[start..];
    let constructor = &constructor[..constructor.find("\n    }\n").expect("its end")];
    let flat = constructor.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("confirmed: &ConfirmedPlan, prechecked: Prechecked,"),
        "{flat}"
    );
    assert!(
        flat.contains("bytes: plan.operation().kind().request(),"),
        "{flat}"
    );
    assert!(flat.contains("target: plan.target(),"), "{flat}");
    // A confirmed plan is made in one place, by `confirm`, and a plan in one place,
    // by `plan`.
    assert_eq!(executor.matches("Ok(ConfirmedPlan {").count(), 1);
    assert_eq!(executor.matches("ConfirmedPlan {").count(), 3);
    let gate = code("write/gate.rs");
    assert_eq!(gate.matches("Ok(Plan {").count(), 1);
    // The type, its one value, its functions, and the function that gives it the
    // random value of a dry run, which changes the plan it is given and makes none.
    assert_eq!(gate.matches("Plan {").count(), 4);
    assert_eq!(gate.matches("-> Plan {").count(), 1);
    assert_eq!(executor.matches("impl Plan {").count(), 1);
    // Neither can be copied or built from data: each derives `Debug` and nothing
    // else, and no trait is written out for either.
    assert!(gate.contains("#[derive(Debug)]\npub struct Plan {"));
    // The fields of a plan are private to the file that makes it, and the plan holds
    // no request: nothing elsewhere in the module can set what a write sends.
    let fields = &gate[gate.find("pub struct Plan {").unwrap()..];
    let fields = &fields[..fields.find("\n}").unwrap()];
    for line in fields.lines().skip(1) {
        let line = line.trim();
        assert!(!line.starts_with("pub"), "a field of a plan: {line}");
        assert!(!line.starts_with("request"), "a field of a plan: {line}");
    }
    for (name, _) in &sources {
        let text = code(name);
        // No trait is written out for a plan, in any file.
        assert!(!text.contains(" for Plan "), "{name}");
        assert!(!text.contains(" for ConfirmedPlan "), "{name}");
    }
    assert!(executor.contains("#[derive(Debug)]\npub struct ConfirmedPlan {"));
    for text in [&gate, &executor, &sealed] {
        for name in [
            "Plan",
            "ConfirmedPlan",
            "Connected<'_>",
            "WriteRequest",
            "Prechecked",
        ] {
            for implemented in ["Clone", "Default", "From<"] {
                assert!(!text.contains(&format!("impl {implemented} for {name}")));
            }
        }
        assert!(!text.contains("Deserialize"));
    }
    // No trait is written out for a gate but `Debug`: a trait of the caller's on
    // `Connected` would be a way to hand it bytes.
    for (name, _) in &sources {
        let text = code(name);
        let traits = text.matches("for Connected<").count();
        assert_eq!(traits, usize::from(name == "write/gate.rs"), "{name}");
    }
    assert!(gate.contains("impl std::fmt::Debug for Connected<'_> {"));
    // The read-only half of the gate does not reach the function that sends, and
    // the operations name no function of the adapter at all.
    assert!(!gate.contains("send_write") && !gate.contains("WriteRequest"));
    let operations = code("write/operation.rs");
    assert!(!operations.contains("Adapter") && !operations.contains("channel"));
    // The gate asks for nothing that exists only in a build for the bench, and for no
    // raw session: a write on a framing has no operation.
    for (name, text) in &sources {
        if name.starts_with("write/") {
            for word in [
                "feature = \"bench\"",
                "unclassified",
                "on_a_quiet_bus",
                "raw_session",
            ] {
                assert!(!text.contains(word), "{name}: `{word}`");
            }
        }
    }
    // No public function of the write module takes bytes, but the three that read
    // them: the digest of bytes, and the saved value `resolve` compares with.
    let mut taking_bytes = Vec::new();
    for name in [
        "write/mod.rs",
        "write/gate.rs",
        "write/execute.rs",
        "write/sealed.rs",
        "write/run.rs",
        "write/operation.rs",
        "write/digest.rs",
    ] {
        let text = code(name);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for (at, _) in flat.match_indices("pub fn ") {
            let signature = &flat[at..];
            let signature = &signature[..signature.find('{').unwrap_or(signature.len())];
            // What it takes, without what it returns.
            let taken = signature.split(" -> ").next().unwrap();
            if taken.contains("[u8]") || taken.contains("Vec<u8>") {
                let function = taken["pub fn ".len()..].split(['(', '<']).next().unwrap();
                taking_bytes.push(function.to_owned());
            }
        }
    }
    assert_eq!(taking_bytes, ["resolve", "resolve", "of"]);
    // The calls that put the gate's steps in order reach the adapter through those
    // steps only.
    let run = code("write/run.rs");
    for word in [
        "send_write",
        "WriteRequest",
        "can_request",
        "channel",
        ".listen(",
    ] {
        assert!(!run.contains(word), "`{word}` in write/run.rs");
    }
}

#[test]
fn the_list_of_operations_is_one_clear_with_no_unit_type_in_a_build_that_is_not_a_test() {
    use obdkit_stn::write::{operation, operations, Stage};
    let names: Vec<&str> = operations().iter().map(|entry| entry.name()).collect();
    assert_eq!(names, ["clear-stored-trouble-codes"]);
    let clear = operation("clear-stored-trouble-codes").expect("the operation");
    assert_eq!(clear.stage(), Stage::One);
    assert!(clear.irreversible());
    // Nothing has run on a vehicle, so there is no evidence for any unit type, and
    // so no control unit this library, as it is built for use, would write to.
    assert!(clear.units().is_empty());
    assert!(operation("write-data").is_none() && operation("").is_none());
    // Every byte has its source.
    assert!(clear
        .sources()
        .iter()
        .all(|source| !source.source.is_empty()));
    assert!(clear
        .sources()
        .iter()
        .any(|source| source.source.contains("ISO 14229-1")));
}

#[test]
fn a_write_target_is_one_control_unit_and_the_gate_takes_nothing_wider() {
    use obdkit_stn::write::UnitTarget;
    let mut random = Random(0x0BD0_2014);
    // Every 11-bit physical target is one unit, and the functional ones are refused.
    for _ in 0..2000 {
        let request = 0x700 + random.below(0x100) as u32;
        let response = 0x700 + random.below(0x100) as u32;
        let (Some(request), Some(response)) = (CanId::new(request), CanId::new(response)) else {
            continue;
        };
        if let Ok(target) = CanTarget::physical(request, response) {
            let unit = UnitTarget::iso15765(target).expect("one control unit");
            assert_eq!(unit.request_id(), request);
            assert_eq!(unit.response_id(), response);
            assert_ne!(unit.request_id().raw(), 0x7DF);
        }
    }
    for functional in [
        CanTarget::obd_functional(),
        CanTarget::obd_functional_29bit(),
    ] {
        assert!(matches!(
            UnitTarget::iso15765(functional),
            Err(Error::RequestRefused(_))
        ));
    }
    // The gate's signatures: a unit target in, and a confirmed plan for the write.
    use obdkit_stn::write::{
        ConfirmedPlan, Connected, Digest, Host, Operator, Outcome, Plan, Records, Refusal,
    };
    fn identify<'a>(
        adapter: &'a mut Adapter,
        unit: UnitTarget,
        records: &mut dyn Records,
    ) -> Result<Connected<'a>, Refusal> {
        Connected::identify(adapter, unit, records)
    }
    let _ = identify;
    fn confirm(
        plan: Plan,
        previewed: &Digest,
        records: &mut dyn Records,
        operator: &mut dyn Operator,
    ) -> Result<ConfirmedPlan, Refusal> {
        plan.confirm(previewed, records, operator)
    }
    fn execute(
        unit: Connected<'_>,
        plan: ConfirmedPlan,
        records: &mut dyn Records,
        host: &mut dyn Host,
    ) -> Outcome {
        unit.execute(plan, records, host)
    }
    let _ = (confirm, execute);
}

#[test]
fn every_service_that_changes_state_stays_impossible_to_send_as_a_request() {
    // With the write module in the crate, a request is still only a read-only
    // service: the clear the gate sends is not one, and neither is anything else that
    // changes state. Sessions, reset, security access, communication control, dynamic
    // definitions, writes of data by identifier and by local identifier, input and
    // output control by either, routines by either, download, upload, transfer, write
    // memory by address, DTC settings, link control, OBD service 08, and both ways to
    // clear codes.
    let state_changing = [
        0x04u8, 0x08, 0x10, 0x11, 0x14, 0x27, 0x28, 0x2C, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x34, 0x35,
        0x36, 0x37, 0x3B, 0x3D, 0x85, 0x87,
    ];
    for service in state_changing {
        for tail in [
            &[][..],
            &[0xFF, 0xFF, 0xFF],
            &[0x01],
            &[0x03],
            &[0xF1, 0x90, 0x00],
        ] {
            let bytes = [&[service][..], tail].concat();
            assert!(
                matches!(ReadRequest::new(&bytes), Err(Error::RequestRefused(_))),
                "{bytes:02X?}"
            );
        }
    }
    // And no operation on the list is any of them but the one clear, to one unit.
    use obdkit_stn::write::operations;
    assert_eq!(operations().len(), 1);
    // The source of the list holds one service constant, 14, and no other byte that
    // could be a service of the stages that are not built.
    let operations = include_str!("../src/write/operation.rs");
    let operations = without_test_module(operations);
    assert_eq!(
        operations
            .matches("const CLEAR_DIAGNOSTIC_INFORMATION: u8 = 0x14;")
            .count(),
        1
    );
    let constants: Vec<&str> = operations
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("const ") && line.contains(": u8"))
        .collect();
    assert_eq!(
        constants,
        ["const CLEAR_DIAGNOSTIC_INFORMATION: u8 = 0x14;"]
    );
    assert_eq!(operations.matches("Kind::").count(), 2);
    assert_eq!(operations.matches("ClearStoredCodes").count(), 3);
}

#[test]
fn joining_an_answer_reads_frames_and_reaches_no_adapter() {
    // The module that puts an answer together names three things of the crate: an
    // identifier, the framing and a frame that was received. It has no way to an
    // adapter, a session, the channel or the link, so nothing in it can send.
    let answer = without_test_module(include_str!("../src/answer.rs"));
    let uses: Vec<&str> = answer
        .lines()
        .filter(|line| line.starts_with("use "))
        .collect();
    assert_eq!(
        uses,
        [
            "use crate::adapter::CanId;",
            "use crate::framing::{Framing, FramingRead};",
            "use crate::raw::RawFrame;",
            "use std::fmt;",
        ]
    );
    let code: String = answer
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for never in [
        "Adapter",
        "RawSession",
        "RawSanction",
        "Admitted",
        "transmit",
        "channel",
        "link",
        "exchange",
        "crate::",
    ] {
        let found = code
            .lines()
            .filter(|line| !line.starts_with("use "))
            .any(|line| line.contains(never));
        assert!(!found, "{never}");
    }
    // What a first byte means in an answer, written out here from `docs/raw-can.md`.
    for constant in [
        "const P1_KIND_BITS: u8 = 0xC0;",
        "const P1_KIND_SINGLE: u8 = 0xC0;",
        "const P1_KIND_FIRST: u8 = 0x80;",
        "const P1_KIND_CONSECUTIVE: u8 = 0x00;",
        "const P1_KIND_LAST: u8 = 0x40;",
        "const P1_COUNT_BITS: u8 = 0x07;",
        "const P1_FIRST_COUNTER: u8 = 1;",
    ] {
        assert!(answer.contains(constant), "{constant}");
    }
    // The signature: a unit, the identifier answers come from and frames in, a
    // message or a reason out.
    let _: fn(Framing, u8, CanId, &[RawFrame]) -> Result<FramingMessage, JoinError> =
        Framing::join_answer;
    // Whether a frame starts the answer to a read: bytes in, a verdict out.
    let _: fn(Framing, u8, FramingRead, &[u8]) -> AnswerStart = Framing::answer_start;
    assert_eq!(
        Framing::VolvoP1.answer_start(
            0x50,
            FramingRead::Block(0xF0),
            &[0x8F, 0x50, 0xF9, 0xF0, 0x01, 0x02, 0x03, 0x04]
        ),
        AnswerStart::Starts
    );
    // A frame that counts fewer bytes than the block number stands behind, and a
    // frame that continues a message, start no answer.
    assert_eq!(
        Framing::VolvoP1.answer_start(
            0x50,
            FramingRead::Block(0xFC),
            &[0xCA, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]
        ),
        AnswerStart::TooShort
    );
    assert_eq!(
        Framing::VolvoP1.answer_start(
            0x50,
            FramingRead::Block(0xF0),
            &[0x09, 0x50, 0xF9, 0xF0, 0x08, 0x09, 0x0A, 0x0B]
        ),
        AnswerStart::NotAStart
    );
    let _: fn(&FramingMessage) -> u8 = FramingMessage::unit;
    let _: for<'a> fn(&'a FramingMessage) -> &'a [u8] = FramingMessage::data;
    let library = include_str!("../src/lib.rs");
    assert!(library.contains("\npub mod answer;\n"));
    assert!(library.contains("pub use answer::{AnswerStart, FramingMessage, JoinError};"));
    // Frames as a public capture shows them, joined from outside the crate.
    let from = CanId::extended(0x0120_0021).unwrap();
    let frames: Vec<RawFrame> = [
        [0x8F, 0x50, 0xF9, 0xF0, 0x01, 0x02, 0x03, 0x04],
        [0x09, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B],
        [0x4C, 0x0C, 0x0D, 0x0E, 0x0F, 0x00, 0x00, 0x00],
    ]
    .iter()
    .map(|data| RawFrame {
        id: from,
        data: data.to_vec(),
        at: std::time::Duration::ZERO,
    })
    .collect();
    let message = Framing::VolvoP1.join_answer(0x50, from, &frames).unwrap();
    assert_eq!(message.unit(), 0x50);
    assert_eq!(message.data().len(), 17);
    assert_eq!(message.data()[..2], [0xF9, 0xF0]);
    assert!(matches!(
        Framing::VolvoP1.join_answer(0x50, from, &frames[..2]),
        Err(JoinError::Incomplete { frames: 2 })
    ));
}

// ---- errors

#[test]
fn every_fault_and_error_describes_itself() {
    let faults = [
        Fault::UnknownCommand,
        Fault::NoData,
        Fault::CanError,
        Fault::BusBusy,
        Fault::BusError,
        Fault::BufferFull,
        Fault::DataError,
        Fault::ResponseChecksum,
        Fault::RxError,
        Fault::FeedbackError,
        Fault::FlowControlTimeout,
        Fault::OutOfMemory,
        Fault::Stopped,
        Fault::UnableToConnect,
        Fault::UartOverflow,
        Fault::LowVoltageReset,
        Fault::PowerAlert,
    ];
    let texts: HashSet<String> = faults.iter().map(|fault| fault.to_string()).collect();
    assert_eq!(texts.len(), faults.len(), "two faults read the same");
    assert!(texts.iter().all(|text| !text.is_empty()));

    let errors = [
        Error::InvalidCommand("why".into()),
        Error::Timeout {
            command: "0100".into(),
        },
        Error::Fault {
            command: "0100".into(),
            fault: Fault::NoData,
        },
        Error::UnexpectedReply {
            command: "ATRV".into(),
            reply: "garbage".into(),
        },
        Error::RequestRefused("why".into()),
        Error::FramingUnproven("why".into()),
        Error::Reassembly("why".into()),
        Error::FlowControlOverflow("which".into()),
        Error::LongRequestUnanswered("why".into()),
        Error::AdapterReset,
    ];
    let texts: HashSet<String> = errors.iter().map(|error| error.to_string()).collect();
    assert_eq!(texts.len(), errors.len(), "two errors read the same");
    assert!(Error::Timeout {
        command: "0100".into()
    }
    .to_string()
    .contains("0100"));
    // What the adapter printed is quoted only by `reveal`. The command is printed.
    let garbage = Error::UnexpectedReply {
        command: "ATRV".into(),
        reply: "garbage".into(),
    };
    assert_eq!(
        garbage.to_string(),
        "`ATRV`: unexpected reply: <withheld: 1 line, 7 characters>"
    );
    assert!(!format!("{garbage:?}").contains("garbage"));
    assert_eq!(garbage.reveal(), "`ATRV`: unexpected reply: `garbage`");
    assert!(garbage.withholds_anything());
}

#[test]
fn what_the_adapter_printed_is_withheld_from_every_error_that_quotes_it() {
    use std::error::Error as _;
    // Frames made up for the test, as an answer that carries a vehicle identification
    // number would start. Q is not allowed in one.
    let frames = ["7E8 10 14 49 02 01 51 51 51", "7E8 21 51 51 51 51 51 51 51"];
    let quoting = [
        Error::UnexpectedReply {
            command: "STPX h:7E0, d:0902".into(),
            reply: Detail::quote_lines(frames),
        },
        Error::Reassembly(Detail::quote(frames[1]).and(Detail::words(": out of order"))),
        Error::FlowControlOverflow(
            Detail::words("from 7E8: flow control frame ").and(Detail::quote(frames[0])),
        ),
        Error::LongRequestUnanswered(Detail::words("then ").and(Detail::quote_lines(frames))),
    ];
    for error in &quoting {
        for text in [
            error.to_string(),
            format!("{error:?}"),
            format!("{error:#?}"),
        ] {
            assert!(!text.contains("51 51") && !text.contains("49 02"), "{text}");
            assert!(text.contains("withheld"), "{text}");
        }
        // No cause to print it either.
        assert!(error.source().is_none());
        assert!(error.withholds_anything());
        assert!(error.reveal().contains("51 51 51"), "{}", error.reveal());
    }
    assert!(quoting[0].to_string().contains("`STPX h:7E0, d:0902`"));
    assert!(quoting[0]
        .reveal()
        .contains(&format!("`{} | {}`", frames[0], frames[1])));
}

#[test]
fn errors_the_driver_returns_withhold_the_frames_they_quote() {
    // A damaged frame line: parsing it quotes it.
    let line = "7E8 21 51 51 51 51 51 51";
    let parsed = CanFrame::parse_line(line, IdBits::Eleven).unwrap_err();
    assert!(matches!(parsed, Error::Reassembly(_)));
    // A flow control frame with the status "overflow" where an answer was expected.
    let frames = [CanFrame {
        bits: IdBits::Eleven,
        id: 0x7E8,
        data: vec![0x30, 0x51, 0x51, 0x51, 0x51, 0x51, 0x51, 0x51],
    }];
    let reassembled = reassemble(&frames).unwrap_err();
    for error in [parsed, reassembled] {
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("51 51") && !text.contains("5151"), "{text}");
            assert!(text.contains("<withheld: 1 line, "), "{text}");
        }
        assert!(error.reveal().contains("51 51 51"), "{}", error.reveal());
    }
}

#[test]
fn fault_messages_are_matched_whole_and_in_upper_case_only() {
    let messages = [
        "?",
        "NO DATA",
        "CAN ERROR",
        "BUS BUSY",
        "BUS ERROR",
        "BUFFER FULL",
        "DATA ERROR",
        "<DATA ERROR",
        "<RX ERROR",
        "FB ERROR",
        "FC RX TIMEOUT",
        "OUT OF MEMORY",
        "STOPPED",
        "UNABLE TO CONNECT",
        "UART RX OVERFLOW",
        "LV RESET",
        "ACT ALERT",
        "LP ALERT",
    ];
    for message in messages {
        assert!(Fault::from_line(message).is_some(), "{message}");
        assert!(
            Fault::from_line(&format!("!{message}")).is_some(),
            "{message}"
        );
        assert!(
            Fault::from_line(&format!("{message} 7E8")).is_none(),
            "{message}"
        );
        assert!(
            Fault::from_line(&format!("7E8 {message}")).is_none(),
            "{message}"
        );
        if message != "?" {
            assert!(
                Fault::from_line(&message.to_lowercase()).is_none(),
                "{message}"
            );
        }
    }
    // Only the three messages that can follow data are recognised at the end of a line.
    for message in messages {
        let appended = Fault::from_line_suffix(&format!("7E8064100 {message}"));
        let follows_data = ["<DATA ERROR", "<RX ERROR", "BUFFER FULL"].contains(&message);
        assert_eq!(appended.is_some(), follows_data, "{message}");
    }
    assert_eq!(
        Fault::from_line_suffix("7E8064100 DATA ERROR"),
        None,
        "without the angle bracket it is not the appended form"
    );
}

// ---- frame lines

#[test]
fn frame_lines_of_any_content_parse_to_a_valid_frame_or_an_error() {
    let alphabet: &[u8] = b"0123456789ABCDEFabcdef  \t<>?GZ:.\r\n";
    let mut random = Random(0x0BD0_2001);
    let mut parsed = [0, 0];
    for round in 0..400_000 {
        let bits = [IdBits::Eleven, IdBits::TwentyNine][round % 2];
        let length = random.below(30);
        // Every other line is hex digits and spaces only, so that many of them parse.
        let letters = if round % 4 < 2 {
            alphabet
        } else {
            &alphabet[..24]
        };
        let line: String = (0..length)
            .map(|_| letters[random.below(letters.len())] as char)
            .collect();
        match CanFrame::parse_line(&line, bits) {
            Ok(frame) => {
                parsed[round % 2] += 1;
                assert_eq!(frame.bits, bits, "{line:?}");
                let highest = match bits {
                    IdBits::Eleven => 0x7FF,
                    IdBits::TwentyNine => 0x1FFF_FFFF,
                };
                assert!(frame.id <= highest, "{line:?}");
                assert!((1..=8).contains(&frame.data.len()), "{line:?}");
                let compact: String = line
                    .chars()
                    .filter(|c| !c.is_ascii_whitespace())
                    .collect::<String>()
                    .to_uppercase();
                // The identifier, the length digit, then exactly that many data bytes.
                let printed: String = [bits.format_id(frame.id), frame.data.len().to_string()]
                    .into_iter()
                    .chain(frame.data.iter().map(|byte| format!("{byte:02X}")))
                    .collect();
                assert_eq!(printed, compact, "{line:?}");
            }
            Err(Error::Reassembly(_)) => {}
            Err(other) => panic!("{line:?}: {other:?}"),
        }
    }
    assert!(
        parsed[0] > 100 && parsed[1] > 100,
        "{parsed:?} lines parsed"
    );
    for line in ["7E8\u{e9}06", "７E806", "7E8 06 \u{0}", "\u{7ff}"] {
        assert!(
            CanFrame::parse_line(line, IdBits::Eleven).is_err(),
            "{line:?}"
        );
        assert!(
            CanFrame::parse_line(line, IdBits::TwentyNine).is_err(),
            "{line:?}"
        );
    }
    // A line of one identifier length is never read as the other.
    assert!(CanFrame::parse_line("18DAF1107064100BE3FA813", IdBits::TwentyNine).is_ok());
    assert!(CanFrame::parse_line("18DAF1107064100BE3FA813", IdBits::Eleven).is_err());
    assert!(CanFrame::parse_line("7E87064100BE3FA813", IdBits::Eleven).is_ok());
    assert!(CanFrame::parse_line("7E87064100BE3FA813", IdBits::TwentyNine).is_err());
    assert!(CanFrame::parse_line("98DAF11020641", IdBits::TwentyNine).is_err());
}

#[test]
fn a_frame_line_is_read_only_when_its_length_digit_matches_its_data_bytes() {
    for (id, bits) in [("7E8", IdBits::Eleven), ("18DAF110", IdBits::TwentyNine)] {
        for count in 0..=9usize {
            let data = "5A".repeat(count);
            // Without the digit, as the adapter prints the line with the digit off.
            assert!(
                CanFrame::parse_line(&format!("{id}{data}"), bits).is_err(),
                "{id} {data}"
            );
            for digit in 0..=15usize {
                let line = format!("{id}{digit:X}{data}");
                let read = CanFrame::parse_line(&line, bits);
                if digit == count && (1..=8).contains(&count) {
                    assert_eq!(read.unwrap().data, vec![0x5A; count], "{line}");
                } else {
                    assert!(matches!(read, Err(Error::Reassembly(_))), "{line}");
                }
            }
        }
    }
    // The line of a three byte answer that lost two characters is not a two byte answer.
    assert!(CanFrame::parse_line("7E8803410C1A55555555", IdBits::Eleven).is_ok());
    assert!(CanFrame::parse_line("7E8803411A55555555", IdBits::Eleven).is_err());
}

// ---- reassembly

/// A frame from `id`: 29 bits long if the value does not fit 11 bits.
fn frame_from(id: u32, data: Vec<u8>) -> CanFrame {
    let bits = if id > 0x7FF {
        IdBits::TwentyNine
    } else {
        IdBits::Eleven
    };
    CanFrame { bits, id, data }
}

/// The frames that carry `payload` from `id`, cut up as ISO 15765-2 describes.
fn segment(id: u32, payload: &[u8], padding: Option<u8>) -> Vec<CanFrame> {
    let pad = |mut data: Vec<u8>| {
        if let Some(filler) = padding {
            data.resize(8, filler);
        }
        frame_from(id, data)
    };
    if payload.len() <= 7 {
        let mut data = vec![payload.len() as u8];
        data.extend_from_slice(payload);
        return vec![pad(data)];
    }
    let mut data = vec![0x10 | (payload.len() >> 8) as u8, payload.len() as u8];
    data.extend_from_slice(&payload[..6]);
    let mut frames = vec![frame_from(id, data)];
    for (index, chunk) in payload[6..].chunks(7).enumerate() {
        let mut data = vec![0x20 | ((index + 1) % 16) as u8];
        data.extend_from_slice(chunk);
        frames.push(pad(data));
    }
    frames
}

/// Several senders' frames in one stream, each sender's own frames kept in order.
fn interleave(random: &mut Random, mut senders: Vec<Vec<CanFrame>>) -> Vec<CanFrame> {
    let mut stream = Vec::new();
    senders.retain(|frames| !frames.is_empty());
    while !senders.is_empty() {
        let pick = random.below(senders.len());
        stream.push(senders[pick].remove(0));
        if senders[pick].is_empty() {
            senders.remove(pick);
        }
    }
    stream
}

fn random_payload(random: &mut Random) -> Vec<u8> {
    let length = match random.below(6) {
        0 => 1 + random.below(7),
        1 => 8 + random.below(8),
        2 => 4000 + random.below(96),
        _ => 1 + random.below(400),
    };
    random.bytes(length)
}

#[test]
fn interleaved_answers_from_several_control_units_come_back_whole() {
    let mut random = Random(0x0BD0_3001);
    for round in 0..300 {
        let padding = [None, Some(0x00), Some(0x55), Some(0xAA)][random.below(4)];
        let mut expected: Vec<(u32, Vec<Vec<u8>>)> = Vec::new();
        let mut senders = Vec::new();
        for sender in 0..1 + random.below(4) {
            let id = [0x7E8, 0x18DA_F110][round % 2] + sender as u32;
            let payloads: Vec<Vec<u8>> = (0..1 + random.below(3))
                .map(|_| random_payload(&mut random))
                .collect();
            senders.push(
                payloads
                    .iter()
                    .flat_map(|payload| segment(id, payload, padding))
                    .collect(),
            );
            expected.push((id, payloads));
        }
        let stream = interleave(&mut random, senders);
        let messages = reassemble(&stream).unwrap_or_else(|error| panic!("round {round}: {error}"));
        for (id, payloads) in &expected {
            let got: Vec<&Vec<u8>> = messages
                .iter()
                .filter(|message| message.id == *id)
                .map(|message| &message.data)
                .collect();
            assert_eq!(got, payloads.iter().collect::<Vec<_>>(), "round {round}");
        }
        let total: usize = expected.iter().map(|(_, payloads)| payloads.len()).sum();
        assert_eq!(messages.len(), total, "round {round}");
    }
}

#[test]
fn a_damaged_multi_frame_answer_is_an_error_never_a_shorter_message() {
    let mut random = Random(0x0BD0_3002);
    for round in 0..2_000 {
        let length = 8 + random.below(300);
        let payload = random.bytes(length);
        let padding = [None, Some(0x55)][random.below(2)];
        let mut frames = segment(0x7E8, &payload, padding);
        let other = segment(0x7E9, &[0x41, 0x00], padding);
        let at = random.below(frames.len());
        let damage = random.below(5);
        match damage {
            0 => {
                frames.remove(at);
            }
            1 => {
                let copy = frames[at].clone();
                frames.insert(at, copy);
            }
            2 if frames.len() > 2 && at + 1 < frames.len() && at > 0 => frames.swap(at, at + 1),
            3 => frames.truncate(at.max(1)),
            4 => {
                // A consecutive frame cut short, as a line that lost its end would be.
                let last = frames.len() - 1;
                let needed = (payload.len() - 6 - 7 * (last - 1)).min(7);
                frames[last].data.truncate(needed);
            }
            _ => continue,
        }
        let stream = interleave(&mut random, vec![frames, other]);
        match reassemble(&stream) {
            Err(Error::Reassembly(_)) => {}
            other => panic!("round {round}, damage {damage} at {at}: {other:?}"),
        }
    }
}

#[test]
fn reassembly_of_arbitrary_frames_never_panics_and_never_invents_data() {
    let mut random = Random(0x0BD0_3003);
    let mut complete = 0;
    let mut long_complete = 0;
    for round in 0..100_000 {
        let frames: Vec<CanFrame> = (0..random.below(12))
            .map(|_| {
                let length = random.below(11);
                let mut data = random.bytes(length);
                if let (Some(first), true) = (data.first_mut(), random.below(4) != 0) {
                    // Mostly plausible frame types and short lengths.
                    *first = [0x00, 0x10, 0x20, 0x30][random.below(4)] | (*first & 0x0F);
                }
                if data.len() > 1 && data[0] >> 4 == 1 && random.below(2) == 0 {
                    data[1] = random.below(24) as u8;
                    data[0] = 0x10;
                }
                CanFrame {
                    bits: [IdBits::Eleven, IdBits::TwentyNine][random.below(2)],
                    id: [0x7E8, 0x7E9, 0x7EA, 0x000, 0x7FF, 0x800, u32::MAX][random.below(7)],
                    data,
                }
            })
            .collect();
        // In every fourth round a whole long answer from a sender of its own runs through
        // the arbitrary frames, so that long messages complete among them.
        let long = (round % 4 == 0).then(|| {
            let length = 8 + random.below(120);
            random.bytes(length)
        });
        let frames = match &long {
            Some(payload) => {
                let padding = [None, Some(0x55)][random.below(2)];
                let whole = segment(0x7EB, payload, padding);
                interleave(&mut random, vec![whole, frames])
            }
            None => frames,
        };
        let carried: usize = frames.iter().map(|frame| frame.data.len()).sum();
        if let Ok(messages) = reassemble(&frames) {
            // The long answer comes back once, whole and unchanged, and nothing else is
            // attributed to its sender.
            let from_long: Vec<&Vec<u8>> = messages
                .iter()
                .filter(|message| message.id == 0x7EB)
                .map(|message| &message.data)
                .collect();
            assert_eq!(from_long, long.iter().collect::<Vec<_>>(), "{frames:02X?}");
            long_complete += from_long.len();
            // Frames are never passed over: only no frames at all make no messages, and
            // no flow control frame is among frames that were accepted.
            assert_eq!(messages.is_empty(), frames.is_empty(), "{frames:02X?}");
            assert!(
                frames.iter().all(|frame| frame.data[0] >> 4 != 3),
                "{frames:02X?}"
            );
            complete += messages.len();
            let returned: usize = messages.iter().map(|message| message.data.len()).sum();
            assert!(returned < carried || messages.is_empty(), "{frames:02X?}");
            for message in &messages {
                assert!((1..=4095).contains(&message.data.len()), "{frames:02X?}");
                assert!(frames.iter().any(|frame| frame.id == message.id));
            }
        }
    }
    assert!(complete > 400, "only {complete} messages completed");
    assert!(
        long_complete > 1000,
        "only {long_complete} long messages completed"
    );
}

#[test]
fn the_frame_type_and_length_limits_hold_at_their_edges() {
    let frame = |data: &[u8]| CanFrame {
        bits: IdBits::Eleven,
        id: 0x7E8,
        data: data.to_vec(),
    };
    // Single frames: 1 to 7 bytes, and the bytes must be there.
    assert!(reassemble(&[frame(&[0x00])]).is_err());
    assert!(reassemble(&[frame(&[0x00, 0, 0, 0, 0, 0, 0, 0])]).is_err());
    assert!(reassemble(&[frame(&[0x08, 1, 2, 3, 4, 5, 6, 7, 8])]).is_err());
    assert!(reassemble(&[frame(&[0x0F, 1, 2, 3, 4, 5, 6, 7])]).is_err());
    assert!(reassemble(&[frame(&[0x07, 1, 2, 3, 4, 5, 6])]).is_err());
    assert_eq!(
        reassemble(&[frame(&[0x07, 1, 2, 3, 4, 5, 6, 7])]).unwrap()[0].data,
        [1, 2, 3, 4, 5, 6, 7]
    );
    // First frames: 8 to 4095 bytes.
    for length in 0u8..=7 {
        assert!(
            reassemble(&[frame(&[0x10, length, 1, 2, 3, 4, 5, 6])]).is_err(),
            "{length}"
        );
    }
    let longest: Vec<u8> = (0..4095u32).map(|index| index as u8).collect();
    assert_eq!(
        reassemble(&segment(0x7E8, &longest, Some(0x55))).unwrap()[0].data,
        longest
    );
    // A frame after the message is complete does not belong to it.
    let mut frames = segment(0x7E8, &longest[..20], Some(0x55));
    frames.push(frame(&[0x23, 9, 9, 9, 9, 9, 9, 9]));
    assert!(reassemble(&frames).is_err());
    // Nothing in, nothing out.
    assert!(reassemble(&[]).unwrap().is_empty());
    // A flow control frame is not passed over, alone or next to an answer.
    for status in [0x30, 0x31, 0x32] {
        assert!(matches!(
            reassemble(&[frame(&[status, 0, 0, 0, 0, 0, 0, 0])]),
            Err(Error::Reassembly(_))
        ));
        assert!(reassemble(&[frame(&[0x01, 0x7E]), frame(&[status, 0, 0])]).is_err());
        assert!(reassemble(&[frame(&[status, 0, 0]), frame(&[0x01, 0x7E])]).is_err());
    }
}
