//! What code outside the crate can do with it, using nothing but the public API.
//!
//! The rules are written out here from `docs/driver.md`, not taken from the crate, so a
//! change to the read-only list, the identifier range or the public surface fails a test.

use obdkit_stn::isotp::reassemble;
use obdkit_stn::{
    Adapter, CanFrame, CanId, CanTarget, Error, Fault, Message, Protocol, ReadRequest, Responders,
};
use std::collections::HashSet;

const READ_ONLY: [u8; 17] = [
    0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21, 0x22,
    0x3E,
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

#[test]
fn a_request_exists_only_for_a_read_only_service_of_one_to_seven_bytes() {
    let mut random = Random(0x0BD0_1001);
    for service in 0u8..=0xFF {
        for length in 0usize..=12 {
            for _ in 0..8 {
                let mut bytes = vec![service];
                bytes.extend(random.bytes(length.saturating_sub(1)));
                bytes.truncate(length);
                let allowed = READ_ONLY.contains(&service) && (1..=7).contains(&length);
                match ReadRequest::new(&bytes) {
                    Ok(request) => {
                        assert!(allowed, "{bytes:02X?} was accepted");
                        assert_eq!(request.bytes(), bytes);
                        assert_eq!(request.service(), service);
                        assert_eq!(request.clone(), request);
                    }
                    Err(Error::RequestRefused(_)) => {
                        assert!(!allowed, "{bytes:02X?} was refused");
                    }
                    Err(other) => panic!("{bytes:02X?}: {other:?}"),
                }
            }
        }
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
        for length in 1usize..=7 {
            for _ in 0..50 {
                let mut bytes = vec![service];
                bytes.extend(random.bytes(length - 1));
                assert!(
                    matches!(ReadRequest::new(&bytes), Err(Error::RequestRefused(_))),
                    "{bytes:02X?}"
                );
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

#[test]
fn identifiers_are_eleven_bits_and_print_as_three_upper_case_hex_digits() {
    for raw in 0..=0x7FFu32 {
        let id = CanId::new(raw).expect("11 bits");
        assert_eq!(id.raw(), raw);
        let text = id.to_string();
        assert_eq!(text.len(), 3);
        assert!(text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)));
        assert_eq!(u32::from_str_radix(&text, 16).unwrap(), raw);
    }
    for raw in [
        0x800u32,
        0x801,
        0xFFF,
        0x1000,
        0x7FF + 0x800,
        0x18DA_F110,
        0x1FFF_FFFF,
        0x8000_07E0,
        u32::MAX,
    ] {
        assert!(CanId::new(raw).is_none(), "{raw:X}");
    }
}

#[test]
fn a_physical_target_is_never_built_outside_the_documented_rules() {
    let id = |raw| CanId::new(raw).unwrap();
    let mut accepted = 0u32;
    for request in 0..=0x7FFu32 {
        for response in 0..=0x7FFu32 {
            let within = (0x700..=0x7FF).contains(&request)
                && (0x700..=0x7FF).contains(&response)
                && request != 0x7DF
                && response != 0x7DF
                && request != response;
            match CanTarget::physical(id(request), id(response)) {
                Ok(target) => {
                    assert!(within, "{request:03X} -> {response:03X} was accepted");
                    assert_eq!(target.request_id().raw(), request);
                    assert_eq!(target.responders(), Responders::One(id(response)));
                    accepted += 1;
                }
                Err(Error::RequestRefused(_)) => {}
                Err(other) => panic!("{request:03X} -> {response:03X}: {other:?}"),
            }
        }
    }
    assert!(accepted > 0);
    for (request, response) in [(0x7E0, 0x7E8), (0x7E1, 0x7E9), (0x744, 0x7AE)] {
        assert!(CanTarget::physical(id(request), id(response)).is_ok());
    }
}

#[test]
fn a_target_accepts_answers_from_its_own_responders_only() {
    let id = |raw| CanId::new(raw).unwrap();
    let functional = CanTarget::obd_functional();
    assert_eq!(functional.request_id().raw(), 0x7DF);
    assert_eq!(functional.responders(), Responders::ObdFunctional);
    let engine = CanTarget::physical(id(0x7E0), id(0x7E8)).unwrap();
    for from in (0..=0x7FFu32).chain([0x800, 0x7E8 + 0x800, 0x18DA_F110, u32::MAX]) {
        assert_eq!(
            functional.responders().accepts(from),
            (0x7E8..=0x7EF).contains(&from),
            "{from:X}"
        );
        assert_eq!(engine.responders().accepts(from), from == 0x7E8, "{from:X}");
    }
}

#[test]
fn the_protocol_presets_are_the_three_iso_15765_eleven_bit_ones() {
    let presets: Vec<u8> = [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::MsCan125Kbps,
    ]
    .iter()
    .map(|protocol| protocol.preset())
    .collect();
    assert_eq!(presets, [33, 35, 53]);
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
    // only after checking that it cannot send anything but a read-only request.
    assert_eq!(
        public_functions(include_str!("../src/adapter.rs")),
        [
            "new",
            "raw",
            "accepts",
            "physical",
            "obd_functional",
            "request_id",
            "responders",
            "preset",
            "open",
            "reinitialise",
            "identity",
            "voltage",
            "set_protocol",
            "protocol_description",
            "set_response_timeout",
            "close_protocol",
            "can_request",
        ]
    );
    assert_eq!(
        public_functions(include_str!("../src/request.rs")),
        ["new", "bytes", "service", "service_name"]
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
fn the_signatures_that_carry_requests_take_the_checked_types() {
    let _: fn(&[u8]) -> Result<ReadRequest, Error> = ReadRequest::new;
    let _: fn(&mut Adapter, &CanTarget, &ReadRequest) -> Result<Vec<Message>, Error> =
        Adapter::can_request;
    let _: fn(CanId, CanId) -> Result<CanTarget, Error> = CanTarget::physical;
    let _: fn(u32) -> Option<CanId> = CanId::new;
    let _: fn(&mut Adapter, Protocol) -> Result<(), Error> = Adapter::set_protocol;
    let _: fn(&mut Adapter, u16) -> Result<(), Error> = Adapter::set_response_timeout;
    let _: fn(&mut Adapter) -> Result<(), Error> = Adapter::close_protocol;
    let _: fn(&mut Adapter) -> Result<(), Error> = Adapter::reinitialise;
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
        Error::Reassembly("why".into()),
        Error::AdapterReset,
    ];
    let texts: HashSet<String> = errors.iter().map(|error| error.to_string()).collect();
    assert_eq!(texts.len(), errors.len(), "two errors read the same");
    assert!(Error::Timeout {
        command: "0100".into()
    }
    .to_string()
    .contains("0100"));
    assert!(Error::UnexpectedReply {
        command: "ATRV".into(),
        reply: "garbage".into()
    }
    .to_string()
    .contains("garbage"));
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
    let mut parsed = 0;
    for _ in 0..200_000 {
        let length = random.below(26);
        let line: String = (0..length)
            .map(|_| alphabet[random.below(alphabet.len())] as char)
            .collect();
        match CanFrame::parse_line(&line) {
            Ok(frame) => {
                parsed += 1;
                assert!(frame.id <= 0x7FF, "{line:?}");
                assert!((1..=8).contains(&frame.data.len()), "{line:?}");
                let compact: String = line
                    .chars()
                    .filter(|c| !c.is_ascii_whitespace())
                    .collect::<String>()
                    .to_uppercase();
                let printed: String = std::iter::once(format!("{:03X}", frame.id))
                    .chain(frame.data.iter().map(|byte| format!("{byte:02X}")))
                    .collect();
                assert_eq!(printed, compact, "{line:?}");
            }
            Err(Error::Reassembly(_)) => {}
            Err(other) => panic!("{line:?}: {other:?}"),
        }
    }
    assert!(parsed > 100, "only {parsed} lines parsed");
    for line in ["7E8\u{e9}06", "７E806", "7E8 06 \u{0}", "\u{7ff}"] {
        assert!(CanFrame::parse_line(line).is_err(), "{line:?}");
    }
}

// ---- reassembly

/// The frames that carry `payload` from `id`, cut up as ISO 15765-2 describes.
fn segment(id: u32, payload: &[u8], padding: Option<u8>) -> Vec<CanFrame> {
    let pad = |mut data: Vec<u8>| {
        if let Some(filler) = padding {
            data.resize(8, filler);
        }
        CanFrame { id, data }
    };
    if payload.len() <= 7 {
        let mut data = vec![payload.len() as u8];
        data.extend_from_slice(payload);
        return vec![pad(data)];
    }
    let mut data = vec![0x10 | (payload.len() >> 8) as u8, payload.len() as u8];
    data.extend_from_slice(&payload[..6]);
    let mut frames = vec![CanFrame { id, data }];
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
            let id = 0x7E8 + sender as u32;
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
    for _ in 0..100_000 {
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
                    id: [0x7E8, 0x7E9, 0x7EA, 0x000, 0x7FF, 0x800, u32::MAX][random.below(7)],
                    data,
                }
            })
            .collect();
        let carried: usize = frames.iter().map(|frame| frame.data.len()).sum();
        if let Ok(messages) = reassemble(&frames) {
            complete += messages.len();
            let returned: usize = messages.iter().map(|message| message.data.len()).sum();
            assert!(returned < carried || messages.is_empty(), "{frames:02X?}");
            for message in &messages {
                assert!((1..=4095).contains(&message.data.len()), "{frames:02X?}");
                assert!(frames.iter().any(|frame| frame.id == message.id));
            }
        }
    }
    assert!(complete > 500, "only {complete} messages completed");
}

#[test]
fn the_frame_type_and_length_limits_hold_at_their_edges() {
    let frame = |data: &[u8]| CanFrame {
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
}
