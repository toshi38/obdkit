//! No answer, however wrong, makes this crate panic, and a cut-off answer is never a value.

use crate::fake::{engine, Always};
use crate::obd::CodeKind;
use crate::{AnswerFault, DtcStatus, Error, Kwp, Obd, Uds, UdsDtc};
use obdkit_stn::Message;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A small deterministic generator (xorshift64), so a failure can be reproduced.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

/// First bytes worth trying more often than chance would: negative response, and the
/// positive responses of the services this crate sends.
const LIKELY_FIRST: [u8; 12] = [
    0x7F, 0x41, 0x42, 0x43, 0x47, 0x49, 0x4A, 0x59, 0x5A, 0x61, 0x62, 0x00,
];
/// Second bytes that match what the calls below ask for.
const LIKELY_SECOND: [u8; 14] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x06, 0x0A, 0x0C, 0x20, 0x80, 0xF1, 0x19, 0x22, 0x78,
];
/// Whole beginnings of answers to the requests the loops make, each with body lengths a
/// good answer can have, so that messages get past the checks on service, identifier and
/// length often enough to reach the decoders.
const LIKELY_START: [(&[u8], &[usize]); 16] = [
    (&[0x41, 0x0C], &[2]),
    (&[0x41, 0x01], &[4]),
    (&[0x42, 0x02, 0x00], &[2]),
    (&[0x43, 0x02], &[4, 5]),
    (&[0x49, 0x02, 0x01], &[17, 18]),
    (&[0x49, 0x04, 0x01], &[16]),
    (&[0x49, 0x08, 0x02], &[4]),
    (&[0x62, 0xF1, 0x90], &[1, 5]),
    (&[0x59, 0x01, 0xFF], &[3]),
    (&[0x59, 0x02, 0xFF], &[0, 4, 5, 8]),
    (&[0x59, 0x0A, 0x00], &[4, 6]),
    (&[0x59, 0x03], &[4, 8]),
    (&[0x59, 0x04, 0x00, 0x01, 0x02], &[1, 5]),
    (&[0x59, 0x06, 0x00, 0x01, 0x02], &[1, 3]),
    (&[0x5A, 0x80], &[2]),
    (&[0x61, 0x01], &[2]),
];

fn random_message(random: &mut Random, ids: &[u32]) -> Message {
    let length = match random.below(4) {
        0 => random.below(4),
        1 => random.below(9),
        2 => random.below(40),
        _ => random.below(300),
    } as usize;
    let mut data: Vec<u8> = (0..length).map(|_| random.byte()).collect();
    if random.below(2) == 0 {
        // The beginning of an answer, then a body, random or zero as fill would be.
        let (start, good) = LIKELY_START[random.below(LIKELY_START.len() as u64) as usize];
        let body = if random.below(3) == 0 {
            random.below(24) as usize
        } else {
            good[random.below(good.len() as u64) as usize]
        };
        let zero = random.below(3) == 0;
        data = start.to_vec();
        data.extend((0..body).map(|_| if zero { 0 } else { random.byte() }));
    } else if random.below(4) != 0 {
        if let Some(first) = data.first_mut() {
            *first = LIKELY_FIRST[random.below(LIKELY_FIRST.len() as u64) as usize];
        }
        if random.below(2) == 0 {
            if let Some(second) = data.get_mut(1) {
                *second = LIKELY_SECOND[random.below(LIKELY_SECOND.len() as u64) as usize];
            }
        }
    }
    Message {
        id: ids[random.below(ids.len() as u64) as usize],
        data,
    }
}

/// How many values the checked operations have returned, to show the loops reach them.
static VALUES: AtomicUsize = AtomicUsize::new(0);

/// Whether `messages` hold one from `unit` that starts with `start`.
fn sent(messages: &[Message], unit: u32, start: &[u8]) -> bool {
    messages
        .iter()
        .any(|message| message.id == unit && message.data.starts_with(start))
}

/// Whether `message`, received from a control unit whose outcome is `result`, shows up
/// somewhere: as the answer behind a value, as pending, in the error, or among the strays.
/// `start` is the positive response and identifier of the request.
fn accounted_for<V>(
    message: &Message,
    result: Option<&crate::Result<V>>,
    strays: &[crate::Stray],
    start: &[u8],
) -> bool {
    let service = start[0] - 0x40;
    let data = &message.data;
    if strays
        .iter()
        .any(|stray| stray.unit.raw() == message.id && &stray.message == data)
    {
        return true;
    }
    if data == &[0x7F, service, 0x78] {
        return true;
    }
    match result {
        Some(Ok(_)) => data.starts_with(start),
        Some(Err(Error::Negative { code, .. })) => data == &[0x7F, service, code.byte()],
        Some(Err(Error::BadAnswer {
            response, fault, ..
        })) => {
            response == data
                || matches!(fault, AnswerFault::SecondAnswer { first } if first == data)
        }
        _ => false,
    }
}

/// Checks what must hold for the results of an OBD operation whatever came back: every
/// value belongs to a message from that control unit that starts with the positive
/// response and the identifier of the request, every error that carries a message carries
/// one that was received, every stray is a received message, and every received message
/// is accounted for.
fn check<V>(
    transport: &Always,
    strays: &[crate::Stray],
    results: crate::Result<Vec<crate::UnitResult<V>>>,
    start: &[u8],
) {
    let messages = &transport.messages;
    for stray in strays {
        assert!(sent(messages, stray.unit.raw(), &stray.message));
    }
    let Ok(results) = results else {
        // Only a message from outside the target fails the whole operation here.
        assert!(messages
            .iter()
            .any(|message| !(0x7E8..=0x7EF).contains(&message.id)));
        return;
    };
    for message in messages {
        let result = results
            .iter()
            .find(|unit| unit.unit.raw() == message.id)
            .map(|unit| &unit.result);
        assert!(
            accounted_for(message, result, strays, start),
            "{:02X?} from {:03X} is in no result, error or stray",
            message.data,
            message.id
        );
    }
    for unit in results {
        match unit.result {
            Ok(_) => {
                VALUES.fetch_add(1, Ordering::Relaxed);
                assert!(
                    sent(messages, unit.unit.raw(), start),
                    "a value from {} without an answer to {start:02X?}",
                    unit.unit
                );
            }
            Err(Error::BadAnswer {
                response, fault, ..
            }) => {
                assert!(sent(messages, unit.unit.raw(), &response));
                if let AnswerFault::SecondAnswer { first } = fault {
                    assert!(sent(messages, unit.unit.raw(), &first));
                }
            }
            Err(_) => {}
        }
    }
}

/// Calls every OBD operation, whatever comes back, and checks each result.
fn every_obd_operation(transport: &mut Always) {
    macro_rules! checked {
        ($start:expr, $call:expr) => {{
            let (results, strays) = {
                let mut obd = Obd::functional(&mut *transport);
                let call: fn(&mut Obd<Always>) -> _ = $call;
                let results = call(&mut obd);
                (results, obd.strays().to_vec())
            };
            check(transport, &strays, results, &$start);
        }};
    }
    // The lists of supported identifiers take several requests, so only the first range
    // can be tied to a message here.
    {
        let mut obd = Obd::functional(&mut *transport);
        let _ = obd.supported_pids();
        let _ = obd.supported_freeze_frame_pids(0x00);
        let _ = obd.supported_info_types();
    }
    checked!([0x41, 0x00], |obd| obd.current_data(0x00));
    checked!([0x41, 0x01], |obd| obd.current_data(0x01));
    checked!([0x41, 0x04], |obd| obd.current_data(0x04));
    checked!([0x41, 0x0C], |obd| obd.current_data(0x0C));
    checked!([0x41, 0x1C], |obd| obd.current_data(0x1C));
    checked!([0x41, 0xFF], |obd| obd.current_data(0xFF));
    checked!([0x42, 0x02, 0x00], |obd| obd.freeze_frame_data(0x02, 0x00));
    checked!([0x42, 0x0C, 0x00], |obd| obd.freeze_frame_data(0x0C, 0x00));
    checked!([0x42, 0x42, 0x01], |obd| obd.freeze_frame_data(0x42, 0x01));
    checked!([0x41, 0x01], |obd| obd.monitor_status());
    checked!([0x43], |obd| obd.trouble_codes(CodeKind::Stored));
    checked!([0x47], |obd| obd.trouble_codes(CodeKind::Pending));
    checked!([0x4A], |obd| obd.trouble_codes(CodeKind::Permanent));
    checked!([0x49, 0x02], |obd| obd.vin());
    checked!([0x49, 0x04], |obd| obd.calibration_ids());
    checked!([0x49, 0x06], |obd| obd.calibration_verification_numbers());
    checked!([0x49, 0x0A], |obd| obd.ecu_name());
    checked!([0x49, 0x08], |obd| obd.vehicle_info_raw(0x08));
}

/// Calls every UDS and KWP2000 operation, whatever comes back. A value must belong to a
/// message that starts with the positive response and what the request asked for.
fn every_single_unit_operation(transport: &mut Always) {
    let messages = transport.messages.clone();
    let from_engine = |start: &[u8]| {
        VALUES.fetch_add(1, Ordering::Relaxed);
        sent(&messages, 0x7E8, start)
    };
    let dtc = UdsDtc([0x00, 0x01, 0x02]);

    let mut uds = Uds::new(transport, engine()).unwrap();
    let read = uds.read_data_by_identifier(0xF190);
    // Unless a message from outside the target failed the exchange, every message is in
    // the value, the error or the strays.
    if messages.iter().all(|message| message.id == 0x7E8) {
        for message in &messages {
            assert!(
                accounted_for(message, Some(&read), uds.strays(), &[0x62, 0xF1, 0x90]),
                "{:02X?} is in no result, error or stray",
                message.data
            );
        }
    }
    if let Ok(data) = read {
        assert!(from_engine(&[&[0x62, 0xF1, 0x90][..], &data].concat()));
    }
    for stray in uds.strays() {
        assert!(sent(&messages, 0x7E8, &stray.message));
    }
    if let Ok(data) = uds.read_data_by_identifier(0x0001) {
        assert!(from_engine(&[&[0x62, 0x00, 0x01][..], &data].concat()));
    }
    if let Ok(count) = uds.dtc_count(DtcStatus(0xFF)) {
        let [high, low] = count.count.to_be_bytes();
        assert!(from_engine(&[0x59, 0x01, count.availability.0]));
        assert!(messages
            .iter()
            .any(|message| message.data.ends_with(&[high, low])));
    }
    if let Ok(list) = uds.dtcs_by_status(DtcStatus(0x08)) {
        assert!(from_engine(&[0x59, 0x02, list.availability.0]));
        assert!(list.entries.iter().all(|entry| entry.status.confirmed()));
    }
    if let Ok(list) = uds.supported_dtcs() {
        assert!(from_engine(&[0x59, 0x0A, list.availability.0]));
    }
    if uds.snapshot_identification().is_ok() {
        assert!(from_engine(&[0x59, 0x03]));
    }
    if let Ok(records) = uds.snapshot_records(dtc, 0xFF) {
        assert!(from_engine(&[
            0x59,
            0x04,
            0x00,
            0x01,
            0x02,
            records.status.0
        ]));
    }
    if let Ok(records) = uds.extended_data_records(dtc, 0x01) {
        assert!(from_engine(&[
            0x59,
            0x06,
            0x00,
            0x01,
            0x02,
            records.status.0
        ]));
        assert!(records.records.first().is_none_or(|record| *record == 0x01));
    }

    let mut kwp = Kwp::new(transport, engine()).unwrap();
    if let Ok(data) = kwp.read_ecu_identification(0x80) {
        assert!(from_engine(&[&[0x5A, 0x80][..], &data].concat()));
    }
    if let Ok(data) = kwp.read_data_by_local_identifier(0x01) {
        assert!(from_engine(&[&[0x61, 0x01][..], &data].concat()));
    }
}

#[test]
fn random_answers_never_panic_and_values_always_belong_to_a_matching_message() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    // Mostly identifiers inside the targets, and a few that are not.
    let mut functional_ids = vec![0x7E8; 12];
    functional_ids.extend([0x7E9, 0x7E9, 0x7E9, 0x7EA, 0x7EF, 0x7E0, 0x800, u32::MAX]);
    let mut engine_ids = vec![0x7E8; 19];
    engine_ids.push(0x7E9);
    for _ in 0..3000 {
        let count = random.below(5);
        let messages = (0..count)
            .map(|_| random_message(&mut random, &functional_ids))
            .collect();
        every_obd_operation(&mut Always::new(messages));
        let messages = (0..count)
            .map(|_| random_message(&mut random, &engine_ids))
            .collect();
        every_single_unit_operation(&mut Always::new(messages));
    }
    let values = VALUES.load(Ordering::Relaxed);
    assert!(values > 1000, "only {values} values were returned");
}

#[test]
fn every_one_and_two_byte_answer_is_handled() {
    for first in 0..=u8::MAX {
        let one = Message {
            id: 0x7E8,
            data: vec![first],
        };
        every_obd_operation(&mut Always::new(vec![one.clone()]));
        every_single_unit_operation(&mut Always::new(vec![one]));
        for second in 0..=u8::MAX {
            let two = Message {
                id: 0x7E8,
                data: vec![first, second],
            };
            if [0x41, 0x49, 0x59, 0x62, 0x7F].contains(&first) {
                every_obd_operation(&mut Always::new(vec![two.clone()]));
                every_single_unit_operation(&mut Always::new(vec![two]));
            }
        }
    }
    every_obd_operation(&mut Always::new(vec![Message {
        id: 0x7E8,
        data: Vec::new(),
    }]));
}

/// Gives `answer`, cut to every shorter length, to `read` and expects an error each time,
/// then the whole answer and expects a value.
fn only_the_whole_answer_is_accepted(answer: &[u8], read: impl Fn(&mut Always) -> bool) {
    for length in 0..answer.len() {
        let cut = Message {
            id: 0x7E8,
            data: answer[..length].to_vec(),
        };
        assert!(
            !read(&mut Always::new(vec![cut])),
            "{:02X?} cut to {length} bytes was accepted",
            answer
        );
    }
    let whole = Message {
        id: 0x7E8,
        data: answer.to_vec(),
    };
    assert!(read(&mut Always::new(vec![whole])), "{answer:02X?}");
}

/// Whether the only control unit that answered gave a value.
fn one_value<V>(results: crate::Result<Vec<crate::UnitResult<V>>>) -> bool {
    matches!(results.as_deref(), Ok([unit]) if unit.result.is_ok())
}

#[test]
fn an_answer_cut_short_is_never_a_value() {
    only_the_whole_answer_is_accepted(&[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x12], |transport| {
        one_value(Obd::functional(transport).supported_pids())
    });
    only_the_whole_answer_is_accepted(&[0x49, 0x00, 0x55, 0x40, 0x00, 0x00], |transport| {
        one_value(Obd::functional(transport).supported_info_types())
    });
    only_the_whole_answer_is_accepted(&[0x41, 0x0C, 0x1A, 0xF8], |transport| {
        one_value(Obd::functional(transport).current_data(0x0C))
    });
    only_the_whole_answer_is_accepted(&[0x41, 0x05, 0x7B], |transport| {
        one_value(Obd::functional(transport).current_data(0x05))
    });
    only_the_whole_answer_is_accepted(&[0x42, 0x02, 0x00, 0x01, 0x33], |transport| {
        one_value(Obd::functional(transport).freeze_frame_data(0x02, 0x00))
    });
    only_the_whole_answer_is_accepted(&[0x41, 0x01, 0x82, 0x07, 0x65, 0x04], |transport| {
        one_value(Obd::functional(transport).monitor_status())
    });
    only_the_whole_answer_is_accepted(
        &[0x43, 0x03, 0x01, 0x33, 0xC1, 0x00, 0x44, 0x20],
        |transport| one_value(Obd::functional(transport).trouble_codes(CodeKind::Stored)),
    );
    let mut vin = vec![0x49, 0x02, 0x01];
    vin.extend_from_slice(b"FAKEVNFRTESTSAMPL");
    only_the_whole_answer_is_accepted(&vin, |transport| {
        one_value(Obd::functional(transport).vin())
    });
    let mut calibrations = vec![0x49, 0x04, 0x02];
    calibrations.extend_from_slice(b"CALIBRATION_ONE_");
    calibrations.extend_from_slice(b"CALIBRATION_TWO_");
    only_the_whole_answer_is_accepted(&calibrations, |transport| {
        one_value(Obd::functional(transport).calibration_ids())
    });
    only_the_whole_answer_is_accepted(&[0x49, 0x06, 0x02, 1, 2, 3, 4, 5, 6, 7, 8], |transport| {
        one_value(Obd::functional(transport).calibration_verification_numbers())
    });
    let mut name = vec![0x49, 0x0A, 0x01];
    name.extend_from_slice(b"ECM\0-EngineControlXX");
    only_the_whole_answer_is_accepted(&name, |transport| {
        one_value(Obd::functional(transport).ecu_name())
    });

    only_the_whole_answer_is_accepted(&[0x62, 0xF1, 0x90, 0x2A], |transport| {
        Uds::new(transport, engine())
            .unwrap()
            .read_data_by_identifier(0xF190)
            .is_ok()
    });
    only_the_whole_answer_is_accepted(&[0x59, 0x01, 0xFF, 0x01, 0x00, 0x02], |transport| {
        Uds::new(transport, engine())
            .unwrap()
            .dtc_count(DtcStatus(0xFF))
            .is_ok()
    });
    only_the_whole_answer_is_accepted(&[0x59, 0x04, 0x00, 0x01, 0x02, 0x2C], |transport| {
        Uds::new(transport, engine())
            .unwrap()
            .snapshot_records(UdsDtc([0x00, 0x01, 0x02]), 0xFF)
            .is_ok()
    });
    only_the_whole_answer_is_accepted(&[0x5A, 0x80, 0x31], |transport| {
        Kwp::new(transport, engine())
            .unwrap()
            .read_ecu_identification(0x80)
            .is_ok()
    });
    only_the_whole_answer_is_accepted(&[0x61, 0x01, 0x31], |transport| {
        Kwp::new(transport, engine())
            .unwrap()
            .read_data_by_local_identifier(0x01)
            .is_ok()
    });
}

#[test]
fn a_list_of_codes_cut_inside_an_entry_is_never_a_value() {
    let answer = [
        0x59, 0x02, 0xFF, 0x01, 0x71, 0x00, 0x2C, 0xC1, 0x00, 0x87, 0x08,
    ];
    for length in 0..=answer.len() {
        let mut transport = Always::new(vec![Message {
            id: 0x7E8,
            data: answer[..length].to_vec(),
        }]);
        let result = Uds::new(&mut transport, engine())
            .unwrap()
            .dtcs_by_status(DtcStatus(0xFF));
        // Whole entries only: the mask alone, one entry, two entries.
        assert_eq!(result.is_ok(), [3, 7, 11].contains(&length), "{length}");
    }
}

#[test]
fn every_request_is_a_read_only_service_that_fits_one_frame() {
    let mut transport = Always::new(vec![Message {
        id: 0x7E8,
        data: vec![0x41, 0x00, 0xFF, 0xFF, 0xFF, 0xFF],
    }]);
    every_obd_operation(&mut transport);
    every_single_unit_operation(&mut transport);
    assert!(transport.requests.len() > 30);
    for request in &transport.requests {
        assert!(request.len() <= 7, "{request:02X?}");
        assert!(
            [0x01, 0x02, 0x03, 0x07, 0x09, 0x0A, 0x19, 0x1A, 0x21, 0x22].contains(&request[0]),
            "{request:02X?}"
        );
    }
}
