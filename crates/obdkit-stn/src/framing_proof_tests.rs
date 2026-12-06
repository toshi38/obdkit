//! The framing proof against the simulated adapter: which requests are sent before an
//! answer has shown that the adapter generates the ISO 15765-2 protocol control bytes,
//! what gives the proof, what loses it, and an adapter that generates none.
//!
//! The rule is written out here from `docs/driver.md` ("The framing proof"), not taken
//! from the driver.

use crate::sim::{Ecu, RequestFraming, Sim, SimLink, Traffic};
use crate::{
    Adapter, CanId, CanTarget, Error, Framing, IdFilter, Listen, ListenLimits, Protocol,
    RawProtocol, RawSanction, ReadRequest, UnitReads,
};
use std::time::Duration;

const READ_ONLY: [u8; 17] = [
    0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21, 0x22,
    0x3E,
];

/// The services whose requests could be another request without the length byte.
const NEED_THE_PROOF: [u8; 6] = [0x01, 0x02, 0x03, 0x05, 0x06, 0x07];

/// Whether the document has `request` sent before the framing is proven.
fn sent_unproven(request: &[u8]) -> bool {
    if request.len() > 7 {
        return !request
            .iter()
            .any(|byte| (0x01..=0x07).contains(byte) || *byte == 0x10);
    }
    !NEED_THE_PROOF.contains(&request[0]) || request == [0x01, 0x00]
}

fn read(bytes: &[u8]) -> ReadRequest {
    ReadRequest::new(bytes).unwrap()
}

fn id(raw: u32) -> CanId {
    CanId::new(raw).unwrap()
}

fn extended(raw: u32) -> CanId {
    CanId::extended(raw).unwrap()
}

fn engine_target() -> CanTarget {
    CanTarget::physical(id(0x7E0), id(0x7E8)).unwrap()
}

fn engine_target_29bit() -> CanTarget {
    CanTarget::physical(extended(0x18DA10F1), extended(0x18DAF110)).unwrap()
}

/// A long request with no byte that could start a message of its own.
fn quiet_long() -> ReadRequest {
    read(&[0x22, 0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87, 0xF1, 0x89])
}

/// A long request with such bytes: identifiers F101 to F104.
fn loud_long() -> ReadRequest {
    read(&[0x22, 0xF1, 0x01, 0xF1, 0x02, 0xF1, 0x03, 0xF1, 0x04])
}

const VIN_ANSWER: &[u8] = b"\x49\x02\x01SIMULATED-VIN-001";

fn answers(unit: Ecu) -> Ecu {
    unit.answer(&[0x01, 0x00], &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])
        .answer(&[0x01, 0x0C], &[0x41, 0x0C, 0x1A, 0xF8])
        .answer(&[0x03], &[0x43, 0x00])
        .answer(&[0x09, 0x02], VIN_ANSWER)
        .answer(&[0x22, 0xF1, 0x90], &[0x62, 0xF1, 0x90, 0x31, 0x32])
        .answer(&[0x22, 0xF1, 0x01], &[0x62, 0xF1, 0x01, 0x33])
        .answer(&[0x22, 0xFF, 0xFF], &[0x7F, 0x22, 0x31])
        .answer(&[0x3E, 0x00], &[0x7E, 0x00])
        .answer(&[0x1A, 0x9B], &[0x5A, 0x9B, 0x01])
        // What a unit does with a service it does not know, and with the one a request
        // would turn into without its length byte.
        .answer(&[0x00], &[0x7F, 0x00, 0x11])
        .answer(&[0x04], &[0x44])
}

fn adapter_on(sim: Sim) -> (SimLink, Adapter) {
    let link = SimLink::new(sim);
    let adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    (link, adapter)
}

/// A vehicle with an engine control unit on 11-bit and on 29-bit identifiers.
fn vehicle_with(prepare: impl FnOnce(&mut Sim)) -> (SimLink, Adapter) {
    let mut sim = Sim::new();
    sim.bus = Some(vec![
        answers(Ecu::new(0x7E0, 0x7E8)),
        answers(Ecu::new_29bit(0x10)),
    ]);
    prepare(&mut sim);
    let (link, mut adapter) = adapter_on(sim);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    (link, adapter)
}

fn vehicle() -> (SimLink, Adapter) {
    vehicle_with(|_| {})
}

/// A vehicle whose one control unit gives `answer` to `request`.
fn vehicle_answering(request: &[u8], answer: &[u8]) -> (SimLink, Adapter) {
    let mut sim = Sim::new();
    sim.bus = Some(vec![Ecu::new(0x7E0, 0x7E8)
        .answer(request, answer)
        .answer(&[0x01, 0x0C], &[0x41, 0x0C, 0x1A, 0xF8])]);
    let (link, mut adapter) = adapter_on(sim);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    (link, adapter)
}

fn written(link: &SimLink) -> usize {
    link.0.borrow().written.len()
}

fn requests_sent(link: &SimLink) -> Vec<String> {
    link.0
        .borrow()
        .log
        .iter()
        .filter(|line| line.starts_with("STPX"))
        .map(|line| line.strip_suffix("|ATSS").unwrap().to_owned())
        .collect()
}

/// Whether the adapter holds the proof for requests of one frame, and for longer ones.
fn proven(adapter: &Adapter) -> (bool, bool) {
    (
        adapter.framing_proven_for(&read(&[0x01, 0x0C])),
        adapter.framing_proven_for(&loud_long()),
    )
}

/// Asserts that `request` is refused for want of the proof and that nothing is written.
fn assert_refused(link: &SimLink, adapter: &mut Adapter, target: &CanTarget, request: &[u8]) {
    let before = written(link);
    let transmitted = link.0.borrow().transmitted.len();
    match adapter.can_request(target, &read(request)) {
        Err(Error::FramingUnproven(_)) => {}
        other => panic!("{request:02X?}: {other:?}"),
    }
    assert_eq!(written(link), before, "{request:02X?} wrote to the adapter");
    assert_eq!(link.0.borrow().transmitted.len(), transmitted);
}

// ---- refusals

#[test]
fn a_request_that_needs_the_proof_is_refused_before_anything_is_written() {
    let (link, mut adapter) = vehicle();
    assert_eq!(proven(&adapter), (false, false));
    let functional = CanTarget::obd_functional();
    for request in [
        &[0x01][..],
        &[0x01, 0x04],
        &[0x01, 0x0C],
        &[0x01, 0x00, 0x20],
        &[0x01, 0x00, 0x00],
        &[0x02, 0x02, 0x00],
        &[0x02, 0x10, 0x03],
        &[0x03],
        &[0x05, 0x01, 0x01],
        &[0x06, 0x01],
        &[0x07],
        &[0x07, 0x2E, 0xF1, 0x90, 0x00, 0x00, 0x00],
    ] {
        assert_refused(&link, &mut adapter, &functional, request);
        assert_refused(&link, &mut adapter, &engine_target(), request);
    }
    assert_refused(&link, &mut adapter, &engine_target(), loud_long().bytes());
    assert!(requests_sent(&link).is_empty());
    assert_eq!(proven(&adapter), (false, false));
}

#[test]
fn the_refusal_names_the_request_and_says_what_to_send_first() {
    let (_, mut adapter) = vehicle();
    let Err(error) = adapter.can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x04])) else {
        panic!("sent");
    };
    let text = error.to_string();
    for part in [
        "request not sent",
        "`01 04` to 7DF",
        "length byte",
        "Send `01 00` first",
    ] {
        assert!(text.contains(part), "missing `{part}` in: {text}");
    }
    let Err(error) = adapter.can_request(&engine_target(), &loud_long()) else {
        panic!("sent");
    };
    let text = error.to_string();
    for part in ["to 7E0", "segments", "no byte from 01 to 07 and no byte 10"] {
        assert!(text.contains(part), "missing `{part}` in: {text}");
    }
}

#[test]
fn the_other_refusals_come_before_the_one_for_the_proof() {
    let (link, mut adapter) = adapter_on(Sim::new());
    let request = read(&[0x01, 0x0C]);
    // No protocol, a target of the other identifier length, a long request to the
    // functional address: each is refused for its own reason.
    assert!(matches!(
        adapter.can_request(&engine_target(), &request),
        Err(Error::RequestRefused(_))
    ));
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert!(matches!(
        adapter.can_request(&engine_target_29bit(), &request),
        Err(Error::RequestRefused(_))
    ));
    assert!(matches!(
        adapter.can_request(&CanTarget::obd_functional(), &loud_long()),
        Err(Error::RequestRefused(_))
    ));
    // After a restart the driver says so, whatever the request.
    link.0.borrow_mut().reboot(b"\r\rELM327 v1.4b\r\r>");
    let _ = adapter.voltage();
    assert!(matches!(
        adapter.can_request(&engine_target(), &request),
        Err(Error::AdapterReset)
    ));
}

#[test]
fn on_a_bus_where_nothing_answers_every_first_byte_is_sent_or_refused_as_the_rule_says() {
    let mut sim = Sim::new();
    sim.bus = Some(Vec::new());
    let (link, mut adapter) = adapter_on(sim);
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let mut sent = 0;
    let mut refused = 0;
    for first in 0u8..=0xFF {
        for second in 0u8..=0xFF {
            for length in [1usize, 2, 3, 7] {
                let mut bytes = vec![first, second, 0x04, 0x04, 0x04, 0x04, 0x04];
                bytes.truncate(length);
                let Ok(request) = ReadRequest::new(&bytes) else {
                    assert!(!READ_ONLY.contains(&first));
                    continue;
                };
                assert_eq!(request.inert_if_unframed(), sent_unproven(&bytes));
                let before = written(&link);
                let result = adapter.can_request(&engine_target(), &request);
                if sent_unproven(&bytes) {
                    assert_eq!(result.unwrap(), [], "{bytes:02X?}");
                    assert!(written(&link) > before);
                    sent += 1;
                } else {
                    assert!(
                        matches!(result, Err(Error::FramingUnproven(_))),
                        "{bytes:02X?}"
                    );
                    assert_eq!(written(&link), before, "{bytes:02X?}");
                    refused += 1;
                }
            }
        }
    }
    // Eleven services are sent with anything after them, and `01 00` of the other six.
    assert_eq!(sent, 11 * 4 * 256 + 1);
    assert_eq!(refused, 6 * 4 * 256 - 1);
    assert_eq!(requests_sent(&link).len(), sent);
    // Silence proves nothing.
    assert_eq!(proven(&adapter), (false, false));
}

// ---- gaining the proof

#[test]
fn the_proving_request_answered_lets_the_refused_request_through_unchanged() {
    for functional in [true, false] {
        let (link, mut adapter) = vehicle();
        let target = if functional {
            CanTarget::obd_functional()
        } else {
            engine_target()
        };
        assert_refused(&link, &mut adapter, &target, &[0x01, 0x0C]);
        let answer = adapter.can_request(&target, &read(&[0x01, 0x00])).unwrap();
        assert_eq!(answer[0].data, [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]);
        assert_eq!(proven(&adapter), (true, false));
        let answer = adapter.can_request(&target, &read(&[0x01, 0x0C])).unwrap();
        assert_eq!(answer[0].data, [0x41, 0x0C, 0x1A, 0xF8]);
        // The lines are the ones the driver writes for these requests with no rule.
        let header = target.request_id();
        assert_eq!(
            requests_sent(&link),
            [
                format!("STPX h:{header}, d:0100"),
                format!("STPX h:{header}, d:010C")
            ]
        );
        // A long request is still refused: its proof is another one.
        assert_refused(&link, &mut adapter, &engine_target(), loud_long().bytes());
    }
}

#[test]
fn any_answer_that_shows_the_request_was_understood_proves_it() {
    // A positive response with the first parameter, in one frame and in several, a
    // positive response to a request with no parameter, and a negative response that
    // names the service.
    for (request, answer) in [
        (&[0x01, 0x00][..], &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13][..]),
        (&[0x09, 0x02], VIN_ANSWER),
        (&[0x22, 0xF1, 0x90], &[0x62, 0xF1, 0x90, 0x31]),
        (&[0x3E, 0x00], &[0x7E, 0x00]),
        (&[0x1A, 0x9B], &[0x5A, 0x9B, 0x01]),
        (&[0x0A], &[0x4A, 0x00]),
        (&[0x01, 0x00], &[0x7F, 0x01, 0x12]),
        (&[0x22, 0xFF, 0xFF], &[0x7F, 0x22, 0x31]),
        (&[0x19, 0x02, 0xFF], &[0x7F, 0x19, 0x11]),
        (&[0x22, 0xF1, 0x90], &[0x7F, 0x22, 0x78]),
    ] {
        let (link, mut adapter) = vehicle_answering(request, answer);
        assert_refused(&link, &mut adapter, &engine_target(), &[0x01, 0x0C]);
        let messages = adapter
            .can_request(&engine_target(), &read(request))
            .unwrap();
        assert_eq!(messages[0].data, answer, "{request:02X?}");
        assert_eq!(proven(&adapter), (true, false), "{request:02X?}");
        adapter
            .can_request(&engine_target(), &read(&[0x01, 0x0C]))
            .unwrap();
    }
}

#[test]
fn an_answer_that_could_be_to_something_else_proves_nothing() {
    for (request, answer) in [
        // What a unit answers to `01 00` without its length byte: service 00.
        (&[0x01, 0x00][..], &[0x7F, 0x00, 0x11][..]),
        // Another service, positive and negative.
        (&[0x01, 0x00], &[0x49, 0x00, 0x55]),
        (&[0x01, 0x00], &[0x7F, 0x22, 0x31]),
        // The same service with another parameter, as a late answer would be.
        (&[0x01, 0x00], &[0x41, 0x0C, 0x1A, 0xF8]),
        (&[0x22, 0xF1, 0x90], &[0x62, 0x11, 0x01, 0x00]),
        // A positive response that ends before the parameter.
        (&[0x01, 0x00], &[0x41]),
        // A negative response that is not three bytes.
        (&[0x01, 0x00], &[0x7F, 0x01]),
        (&[0x01, 0x00], &[0x7F, 0x01, 0x12, 0x00]),
        // The request itself, and nothing recognisable.
        (&[0x01, 0x00], &[0x01, 0x00]),
        (&[0x01, 0x00], &[0xFF]),
    ] {
        let (link, mut adapter) = vehicle_answering(request, answer);
        let messages = adapter
            .can_request(&engine_target(), &read(request))
            .unwrap();
        assert_eq!(messages[0].data, answer);
        assert_eq!(proven(&adapter), (false, false), "{answer:02X?}");
        assert_refused(&link, &mut adapter, &engine_target(), &[0x01, 0x0C]);
    }
}

#[test]
fn a_request_that_fails_or_is_not_answered_proves_nothing() {
    // No answer.
    let (link, mut adapter) = vehicle();
    let nobody = CanTarget::physical(id(0x700), id(0x708)).unwrap();
    assert_eq!(
        adapter.can_request(&nobody, &read(&[0x01, 0x00])).unwrap(),
        []
    );
    assert_eq!(proven(&adapter), (false, false));
    // An answer in a reply the driver does not accept: a fault after the frame.
    link.0.borrow_mut().fault_suffix = Some("<RX ERROR");
    assert!(adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .is_err());
    link.0.borrow_mut().fault_suffix = None;
    assert_eq!(proven(&adapter), (false, false));
    // No bus.
    link.0.borrow_mut().bus = None;
    assert!(adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .is_err());
    assert_eq!(proven(&adapter), (false, false));
    assert_refused(&link, &mut adapter, &engine_target(), &[0x01, 0x0C]);
}

#[test]
fn requests_of_one_frame_and_longer_ones_are_proven_separately() {
    let (link, mut adapter) = vehicle();
    // A long request that would do nothing unframed is sent, and its answer proves the
    // long path only.
    let messages = adapter
        .can_request(&engine_target(), &quiet_long())
        .unwrap();
    assert_eq!(messages[0].data, [0x62, 0xF1, 0x90, 0x31, 0x32]);
    assert_eq!(proven(&adapter), (false, true));
    assert_refused(&link, &mut adapter, &engine_target(), &[0x01, 0x0C]);
    let messages = adapter.can_request(&engine_target(), &loud_long()).unwrap();
    assert_eq!(messages[0].data, [0x62, 0xF1, 0x01, 0x33]);
    // And the other way round.
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    assert_eq!(proven(&adapter), (true, true));
}

#[test]
fn the_proof_is_gained_and_used_on_29_bit_identifiers_the_same_way() {
    let (link, mut adapter) = vehicle();
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    for target in [CanTarget::obd_functional_29bit(), engine_target_29bit()] {
        adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
        assert_refused(&link, &mut adapter, &target, &[0x03]);
        adapter.can_request(&target, &read(&[0x01, 0x00])).unwrap();
        assert_eq!(proven(&adapter), (true, false));
        let codes = adapter.can_request(&target, &read(&[0x03])).unwrap();
        assert_eq!(codes[0].data, [0x43, 0x00]);
    }
    assert_refused(
        &link,
        &mut adapter,
        &engine_target_29bit(),
        loud_long().bytes(),
    );
    adapter
        .can_request(&engine_target_29bit(), &quiet_long())
        .unwrap();
    adapter
        .can_request(&engine_target_29bit(), &loud_long())
        .unwrap();
}

// ---- losing the proof

/// An adapter that holds both proofs.
fn proven_vehicle() -> (SimLink, Adapter) {
    let (link, mut adapter) = vehicle_with(|sim| {
        // Traffic for a listen and for the bit rate check of a raw session.
        sim.traffic = (0..20)
            .map(|index| Traffic::extended(index * 5, 0x0120_0021, &[0x11; 8]))
            .collect();
    });
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &quiet_long())
        .unwrap();
    assert_eq!(proven(&adapter), (true, true));
    (link, adapter)
}

fn assert_lost(link: &SimLink, adapter: &mut Adapter) {
    assert_eq!(proven(adapter), (false, false));
    assert_refused(link, adapter, &engine_target(), &[0x01, 0x0C]);
    assert_refused(link, adapter, &engine_target(), loud_long().bytes());
    // And it is gained again the same way.
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x0C]))
        .unwrap();
}

#[test]
fn the_proof_is_kept_through_everything_that_leaves_the_preset_alone() {
    let (link, mut adapter) = proven_vehicle();
    adapter.identity().unwrap();
    adapter.voltage().unwrap();
    adapter.protocol_description().unwrap();
    adapter.set_response_timeout(500).unwrap();
    adapter.set_adaptive_timing(false).unwrap();
    adapter.set_adaptive_timing(true).unwrap();
    adapter.close_protocol().unwrap();
    // Requests that are not answered, that fail and that are refused.
    let nobody = CanTarget::physical(id(0x700), id(0x708)).unwrap();
    adapter.can_request(&nobody, &read(&[0x01, 0x0C])).unwrap();
    link.0.borrow_mut().fault_line = Some("BUFFER FULL");
    assert!(adapter
        .can_request(&engine_target(), &read(&[0x01, 0x0C]))
        .is_err());
    link.0.borrow_mut().fault_line = None;
    assert!(adapter
        .can_request(&engine_target_29bit(), &read(&[0x01, 0x0C]))
        .is_err());
    // A resynchronisation.
    link.0.borrow_mut().inject(b"STRAY\r\r>");
    adapter.voltage().unwrap();
    assert_eq!(proven(&adapter), (true, true));
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x0C]))
        .unwrap();
    adapter.can_request(&engine_target(), &loud_long()).unwrap();
}

#[test]
fn initialising_again_loses_the_proof() {
    let (link, mut adapter) = proven_vehicle();
    adapter.reinitialise().unwrap();
    assert_eq!(proven(&adapter), (false, false));
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_lost(&link, &mut adapter);
}

#[test]
fn a_restart_of_the_adapter_loses_the_proof() {
    let (link, mut adapter) = proven_vehicle();
    link.0.borrow_mut().reboot(b"\r\rELM327 v1.4b\r\r>");
    assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
    // Nothing is proven for an adapter that has to be initialised again.
    assert_eq!(proven(&adapter), (false, false));
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x01, 0x0C])),
        Err(Error::AdapterReset)
    ));
    adapter.reinitialise().unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_lost(&link, &mut adapter);
}

#[test]
fn selecting_a_protocol_loses_the_proof_even_if_it_is_the_same_one() {
    for protocol in [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::HsCan500Kbps29Bit,
    ] {
        let (link, mut adapter) = proven_vehicle();
        adapter.set_protocol(protocol).unwrap();
        assert_eq!(proven(&adapter), (false, false), "{protocol:?}");
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        assert_lost(&link, &mut adapter);
    }
    // A selection the adapter refuses loses it too.
    let (link, mut adapter) = proven_vehicle();
    link.0
        .borrow_mut()
        .overrides
        .push(("STP33".into(), vec!["?".into()]));
    assert!(adapter.set_protocol(Protocol::HsCan500Kbps).is_err());
    link.0.borrow_mut().overrides.clear();
    assert_eq!(proven(&adapter), (false, false));
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    assert_lost(&link, &mut adapter);
}

#[test]
fn listening_loses_the_proof() {
    let (link, mut adapter) = proven_vehicle();
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps29Bit,
        &[IdFilter::exactly(extended(0x0120_0021))],
    )
    .unwrap();
    let limits = ListenLimits::new(2, Duration::from_millis(200)).unwrap();
    let capture = adapter.listen(&listen, limits).unwrap();
    assert_eq!(capture.frames.len(), 2);
    assert_lost(&link, &mut adapter);
}

#[test]
fn a_listen_that_is_refused_before_it_writes_keeps_the_proof() {
    let (link, mut adapter) = proven_vehicle();
    adapter.reinitialise().unwrap();
    // No protocol selected: nothing is written, and there is nothing to lose.
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps29Bit,
        &[IdFilter::exactly(extended(0x0120_0021))],
    )
    .unwrap();
    let limits = ListenLimits::new(2, Duration::from_millis(200)).unwrap();
    let before = written(&link);
    assert!(matches!(
        adapter.listen(&listen, limits),
        Err(Error::RequestRefused(_))
    ));
    assert_eq!(written(&link), before);
    assert_eq!(proven(&adapter), (false, false));
}

fn sanction() -> RawSanction {
    let p1 = Framing::VolvoP1;
    RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
        .reads(p1.request_id(), p1, &[UnitReads::of(0x50).block(0xFB)])
        .unwrap()
        .answers_from(IdFilter::exactly(extended(0x0120_0021)))
        .unwrap()
}

#[test]
fn a_raw_session_loses_the_proof_whether_it_is_entered_closed_or_refused_at_the_bus() {
    // Entered and closed.
    let (link, mut adapter) = proven_vehicle();
    let session = adapter
        .raw_session(sanction(), Duration::from_secs(5))
        .unwrap();
    session.close().unwrap();
    assert_lost(&link, &mut adapter);

    // Refused because the bus was silent: the preset was changed and changed back.
    let (link, mut adapter) = proven_vehicle();
    link.0.borrow_mut().traffic.clear();
    assert!(matches!(
        adapter.raw_session(sanction(), Duration::from_secs(5)),
        Err(Error::RequestRefused(_))
    ));
    assert_lost(&link, &mut adapter);

    // Refused before anything is written: the proof stands.
    let (link, mut adapter) = proven_vehicle();
    let before = written(&link);
    assert!(matches!(
        adapter.raw_session(sanction(), Duration::ZERO),
        Err(Error::RequestRefused(_))
    ));
    assert_eq!(written(&link), before);
    assert_eq!(proven(&adapter), (true, true));
}

// ---- an adapter that generates no control bytes

/// Every request the driver accepts, in a fixed order: each service alone, with every
/// second byte, with a few longer tails, and long requests quiet and loud.
fn every_kind_of_request() -> Vec<ReadRequest> {
    let mut requests = Vec::new();
    for service in READ_ONLY {
        requests.push(read(&[service]));
        for second in 0u8..=0xFF {
            requests.push(read(&[service, second]));
        }
        for tail in [
            &[0x00, 0x00][..],
            &[0x04, 0x04, 0x04],
            &[0x10, 0x03, 0x27, 0x01, 0x2E, 0x31],
            &[0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87],
        ] {
            requests.push(read(&[&[service][..], tail].concat()));
        }
    }
    for count in [4u8, 5, 17, 32] {
        let mut quiet = vec![0x22];
        let mut loud = vec![0x22];
        for index in 0..count {
            quiet.extend([0xF1, 0x80 + index]);
            loud.extend([0x11, index + 1]);
        }
        requests.push(read(&quiet));
        requests.push(read(&loud));
    }
    requests.push(quiet_long());
    requests.push(loud_long());
    requests
}

#[test]
fn an_adapter_that_generates_no_control_bytes_is_never_made_to_send_another_request() {
    for padding in [
        None,
        Some(0x00),
        Some(0x55),
        Some(0xAA),
        Some(0xCC),
        Some(0xFF),
    ] {
        let (link, mut adapter) =
            vehicle_with(|sim| sim.request_framing = RequestFraming::None { padding });
        let functional = CanTarget::obd_functional();
        let mut refused = 0;
        // Three times over, so that anything gained on the way would show.
        for _ in 0..3 {
            for request in every_kind_of_request() {
                for target in [&functional, &engine_target()] {
                    let before = written(&link);
                    let result = adapter.can_request(target, &request);
                    match result {
                        Err(Error::FramingUnproven(_)) => {
                            assert!(!sent_unproven(request.bytes()));
                            assert_eq!(written(&link), before);
                            refused += 1;
                        }
                        Err(Error::RequestRefused(_)) => {
                            // A long request to the functional address.
                            assert!(request.bytes().len() > 7);
                            assert_eq!(written(&link), before);
                        }
                        _ => assert!(
                            sent_unproven(request.bytes()),
                            "{:02X?} was sent",
                            request.bytes()
                        ),
                    }
                    assert_eq!(proven(&adapter), (false, false), "{:02X?}", request.bytes());
                }
            }
        }
        assert!(refused > 9000, "only {refused} refusals");
        let sim = link.0.borrow();
        // The frames on the bus are the requests as they were given.
        assert!(sim.transmitted.len() > 9000);
        assert!(sim
            .transmitted
            .iter()
            .any(|(_, frame)| frame.starts_with(&[0x09, 0x02])));
        // The only message any control unit took from them is service 00, which is what
        // `01 00` is without its length byte. Service 04, which the units of this
        // vehicle answer, was never among them.
        assert!(!sim.taken_by_units.is_empty());
        assert!(
            sim.taken_by_units
                .iter()
                .all(|(_, message)| message == &[0x00]),
            "padding {padding:02X?}"
        );
    }
}

#[test]
fn frames_that_read_as_parts_of_a_longer_message_come_to_nothing_on_such_an_adapter() {
    let (link, mut adapter) = vehicle_with(|sim| {
        sim.request_framing = RequestFraming::None {
            padding: Some(0x00),
        }
    });
    // `19 02 FF` reads as a first frame: the unit answers it with a flow control
    // frame, which is an error for the driver, and waits for the rest.
    assert!(matches!(
        adapter.can_request(&engine_target(), &read(&[0x19, 0x02, 0xFF])),
        Err(Error::Reassembly(_))
    ));
    // `21 ..` and `22 ..` read as the consecutive frames that follow it, in sequence.
    // The unit takes them in, and the message it was told to expect never completes.
    for request in [&[0x21, 0x01][..], &[0x22, 0xF1, 0x90]] {
        assert_eq!(
            adapter
                .can_request(&engine_target(), &read(request))
                .unwrap(),
            []
        );
    }
    assert_eq!(link.0.borrow().frames_ignored_by_units, 0);
    // Out of sequence, with nothing in progress, and a flow control frame nobody
    // waits for (`3E 00`): ignored.
    for request in [&[0x22, 0xF1, 0x90][..], &[0x21, 0x01], &[0x3E, 0x00]] {
        assert_eq!(
            adapter
                .can_request(&engine_target(), &read(request))
                .unwrap(),
            []
        );
    }
    let sim = link.0.borrow();
    assert_eq!(sim.frames_ignored_by_units, 3);
    assert!(sim.taken_by_units.is_empty());
    drop(sim);
    assert_eq!(proven(&adapter), (false, false));
}

#[test]
fn without_the_rule_the_same_adapter_would_have_sent_the_request_the_rule_is_for() {
    // The hazard, shown on the simulated adapter with the proof taken as given: `01 04`
    // reaches the control units as service 04, and the reply reads as an answer.
    let (link, mut adapter) = vehicle_with(|sim| {
        sim.request_framing = RequestFraming::None {
            padding: Some(0x00),
        }
    });
    adapter.take_framing_as_proven();
    let answers = adapter
        .can_request(&CanTarget::obd_functional(), &read(&[0x01, 0x04]))
        .unwrap();
    assert_eq!(answers[0].data, [0x44]);
    assert_eq!(link.0.borrow().taken_by_units, [(0x7E8, vec![0x04])]);
}

#[test]
fn with_the_control_bytes_the_units_take_each_request_as_it_was_given() {
    let (link, mut adapter) = vehicle();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x00]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &read(&[0x01, 0x04]))
        .unwrap();
    adapter
        .can_request(&engine_target(), &quiet_long())
        .unwrap();
    assert_eq!(
        link.0.borrow().taken_by_units,
        [
            (0x7E8, vec![0x01, 0x00]),
            (0x7E8, vec![0x01, 0x04]),
            (0x7E8, quiet_long().bytes().to_vec()),
        ]
    );
}
