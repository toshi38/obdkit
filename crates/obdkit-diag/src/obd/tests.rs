use super::*;
use crate::fake::{engine, fault_of, received, Script};
use crate::nrc::NegativeResponseCode;

/// A vehicle identification number that belongs to no vehicle.
const FAKE_VIN: &[u8; 17] = b"FAKEVNFRTESTSAMPL";

const TOO_SHORT: AnswerFault = AnswerFault::TooShort;
const OTHER_IDENTIFIER: AnswerFault = AnswerFault::OtherIdentifier;
const OTHER_SERVICE: AnswerFault = AnswerFault::OtherService;

fn length(expected: usize, exactly: bool, actual: usize) -> AnswerFault {
    AnswerFault::DataLength {
        expected,
        exactly,
        actual,
    }
}

fn count(announced: usize, carried: usize) -> AnswerFault {
    AnswerFault::CountMismatch { announced, carried }
}

fn functional() -> CanTarget {
    CanTarget::obd_functional()
}

/// Runs `read` against a bus where `answers` come back to `request`.
fn with_answers<V>(
    request: &[u8],
    answers: &[(u32, &[u8])],
    read: impl FnOnce(&mut Obd<Script>) -> Result<Vec<UnitResult<V>>>,
) -> Vec<UnitResult<V>> {
    let mut script = Script::new().on(functional(), request, answers);
    let results = read(&mut Obd::functional(&mut script)).unwrap();
    script.finish();
    results
}

/// The result of the only control unit that answered.
fn only<V>(mut results: Vec<UnitResult<V>>) -> Result<V> {
    assert_eq!(results.len(), 1, "exactly one control unit should answer");
    results.remove(0).result
}

fn pids(supported: &Supported) -> Vec<u8> {
    supported.iter().collect()
}

// Supported identifiers.

#[test]
fn one_range_of_supported_pids() {
    let results = with_answers(
        &[0x01, 0x00],
        &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x12])],
        |obd| obd.supported_pids(),
    );
    let supported = only(results).unwrap();
    assert_eq!(
        pids(&supported),
        [
            0x01, 0x03, 0x04, 0x05, 0x06, 0x07, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x13,
            0x15, 0x1C, 0x1F
        ]
    );
    assert!(supported.contains(0x00));
    assert!(supported.contains(0x0C) && !supported.contains(0x02));
    assert!(!supported.contains(0x20) && !supported.contains(0x21));
}

#[test]
fn ranges_are_followed_per_control_unit() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]),
                (0x7E9, &[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[(0x7E8, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x01])],
        )
        .on(
            functional(),
            &[0x01, 0x40],
            &[(0x7E8, &[0x41, 0x40, 0x40, 0x00, 0x00, 0x00])],
        );
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].unit.raw(), 0x7E8);
    let engine = results[0].result.as_ref().unwrap();
    assert_eq!(pids(engine)[17..], [0x21, 0x42]);
    assert!(engine.contains(0x20) && engine.contains(0x40) && !engine.contains(0x60));
    assert_eq!(results[1].unit.raw(), 0x7E9);
    assert_eq!(pids(results[1].result.as_ref().unwrap()), [0x01]);
}

#[test]
fn all_eight_ranges_can_be_read() {
    let mut script = Script::new();
    let answers: Vec<[u8; 6]> = (0..8u8)
        .map(|range| [0x41, range * 0x20, 0xFF, 0xFF, 0xFF, 0xFF])
        .collect();
    for answer in &answers {
        script = script.on(functional(), &[0x01, answer[1]], &[(0x7E8, answer)]);
    }
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    let supported = only(results).unwrap();
    // Everything from 01 to FF except the seven identifiers that carry the lists.
    assert_eq!(supported.iter().count(), 248);
    assert!((0..=u8::MAX).all(|pid| supported.contains(pid)));
    assert!(supported.iter().all(|pid| pid % 0x20 != 0));
}

#[test]
fn each_bit_of_a_range_stands_for_its_own_identifier() {
    for bit in 0..32u8 {
        let bitmap = (1u32 << (31 - bit)).to_be_bytes();
        let mut supported = Supported::only_the_first_request();
        supported.add(0x40, bitmap);
        let expected = 0x41 + bit;
        for pid in 1..=u8::MAX {
            assert_eq!(supported.contains(pid), pid == expected, "bit {bit}");
        }
    }
    // The last bit of the last range has no identifier to stand for.
    let mut supported = Supported::only_the_first_request();
    supported.add(0xE0, [0x00, 0x00, 0x00, 0x01]);
    assert_eq!(supported.iter().count(), 0);
    supported.add(0xE0, [0x00, 0x00, 0x00, 0x02]);
    assert_eq!(pids(&supported), [0xFF]);
}

#[test]
fn nobody_answering_is_an_empty_list() {
    let results = with_answers(&[0x01, 0x00], &[], |obd| obd.supported_pids());
    assert!(results.is_empty());
}

#[test]
fn a_unit_that_announces_a_range_and_does_not_answer_for_it_has_no_result() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
                (0x7E9, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[(0x7E9, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00])],
        );
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    assert!(matches!(
        results[0].result,
        Err(Error::NoAnswer { service: 0x01 })
    ));
    assert_eq!(pids(results[1].result.as_ref().unwrap()), [0x21]);
}

#[test]
fn an_answer_for_a_range_that_was_not_announced_is_refused_with_its_bytes() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
                (0x7E9, &[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]),
                (0x7EB, &[0x41, 0x00, 0x40, 0x00, 0x00, 0x00]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[
                (0x7E8, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00]),
                (0x7E9, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00]),
                (0x7EA, &[0x41, 0x20, 0x00, 0x00, 0x00, 0x00]),
                (0x7EB, &[0x41, 0x20, 0x00, 0x00, 0x00, 0x00]),
            ],
        );
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    let units: Vec<u32> = results.iter().map(|result| result.unit.raw()).collect();
    assert_eq!(units, [0x7E8, 0x7E9, 0x7EB, 0x7EA]);
    assert_eq!(pids(results[0].result.as_ref().unwrap()), [0x21]);
    // 7E9 lists something in a range it said it does not have.
    assert_eq!(
        fault_of(&results[1].result),
        &AnswerFault::UnannouncedRange { range: 0x20 }
    );
    assert_eq!(
        received(&results[1].result),
        [0x41, 0x20, 0x80, 0x00, 0x00, 0x00]
    );
    // 7EB lists nothing there, which agrees with what it said: its first range stands.
    assert_eq!(pids(results[2].result.as_ref().unwrap()), [0x02]);
    // 7EA never answered for range 00.
    assert_eq!(
        fault_of(&results[3].result),
        &AnswerFault::UnannouncedRange { range: 0x20 }
    );
    assert_eq!(
        received(&results[3].result),
        [0x41, 0x20, 0x00, 0x00, 0x00, 0x00]
    );
}

#[test]
fn a_late_answer_for_another_range_is_set_aside() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01])],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[
                (0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
                (0x7E8, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00]),
            ],
        );
    let mut obd = Obd::functional(&mut script);
    let results = obd.supported_pids().unwrap();
    assert_eq!(obd.strays().len(), 1);
    assert_eq!(
        obd.strays()[0].message,
        [0x41, 0x00, 0x00, 0x00, 0x00, 0x01]
    );
    script.finish();
    assert_eq!(pids(&only(results).unwrap()), [0x21]);
}

#[test]
fn what_a_unit_sends_in_a_range_it_did_not_announce_leaves_its_list_alone() {
    // 7E8 announces range 20 and keeps the read going. 7E9 has PID 01 only and did not
    // announce it. Whatever 7E9 sends during range 20 is not part of its list.
    type Messages<'a> = &'a [&'a [u8]];
    let cases: [(Messages, Messages); 8] = [
        (&[&[0x41, 0x0C, 0x1A, 0xF8]], &[&[0x41, 0x0C, 0x1A, 0xF8]]),
        (&[&[0x7F, 0x22, 0x31]], &[&[0x7F, 0x22, 0x31]]),
        (&[&[0x7F, 0x01, 0x12]], &[&[0x7F, 0x01, 0x12]]),
        (&[&[0x7F, 0x01, 0x78]], &[&[0x7F, 0x01, 0x78]]),
        (&[&[0x41]], &[&[0x41]]),
        (&[&[0x41, 0x20, 0x80]], &[&[0x41, 0x20, 0x80]]),
        (
            &[&[0x41, 0x20, 0, 0, 0, 0], &[0x41, 0x20, 0, 0, 0, 0]],
            &[&[0x41, 0x20, 0, 0, 0, 0], &[0x41, 0x20, 0, 0, 0, 0]],
        ),
        // An empty list agrees with not announcing the range and is not a stray.
        (&[&[0x41, 0x20, 0, 0, 0, 0]], &[]),
    ];
    for (sent, strays) in cases {
        let mut second: Vec<(u32, &[u8])> = vec![(0x7E8, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00])];
        second.extend(sent.iter().map(|message| (0x7E9, *message)));
        let mut script = Script::new()
            .on(
                functional(),
                &[0x01, 0x00],
                &[
                    (0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
                    (0x7E9, &[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]),
                ],
            )
            .on(functional(), &[0x01, 0x20], &second);
        let mut obd = Obd::functional(&mut script);
        let results = obd.supported_pids().unwrap();
        let listed: Vec<(u32, Vec<u8>)> = obd
            .strays()
            .iter()
            .map(|stray| (stray.unit.raw(), stray.message.clone()))
            .collect();
        script.finish();
        assert_eq!(pids(results[0].result.as_ref().unwrap()), [0x21]);
        assert_eq!(
            pids(results[1].result.as_ref().unwrap()),
            [0x01],
            "{sent:02X?}"
        );
        let expected: Vec<(u32, Vec<u8>)> = strays
            .iter()
            .map(|message| (0x7E9, message.to_vec()))
            .collect();
        assert_eq!(listed, expected, "{sent:02X?}");
    }
}

#[test]
fn a_refusal_in_any_range_is_the_result_of_that_unit() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01]),
                (0x7E9, &[0x7F, 0x01, 0x11]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[
                (0x7E8, &[0x7F, 0x01, 0x22]),
                (0x7E9, &[0x41, 0x20, 0, 0, 0, 0]),
            ],
        );
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    assert!(matches!(
        results[0].result,
        Err(Error::Negative {
            code: NegativeResponseCode::ConditionsNotCorrect,
            ..
        })
    ));
    // The first error of a unit stays its result.
    assert!(matches!(
        results[1].result,
        Err(Error::Negative {
            code: NegativeResponseCode::ServiceNotSupported,
            ..
        })
    ));
}

#[test]
fn lists_of_supported_identifiers_must_be_four_bytes_for_the_range_asked() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x01, 0x00], &[(0x7E8, answer)], |obd| {
            obd.supported_pids()
        }))
    };
    assert_eq!(
        fault_of(&read(&[0x41, 0x00, 0xBE, 0x3F, 0xA8])),
        &length(4, true, 3)
    );
    assert_eq!(
        fault_of(&read(&[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13, 0x00])),
        &length(4, true, 5)
    );
    assert_eq!(fault_of(&read(&[0x41, 0x00])), &length(4, true, 0));
    assert_eq!(fault_of(&read(&[0x41])), &TOO_SHORT);
    assert_eq!(
        fault_of(&read(&[0x41, 0x20, 0xBE, 0x3F, 0xA8, 0x13])),
        &OTHER_IDENTIFIER
    );
    assert_eq!(
        fault_of(&read(&[0x49, 0x00, 0xBE, 0x3F, 0xA8, 0x13])),
        &OTHER_SERVICE
    );
}

#[test]
fn a_malformed_later_range_fails_the_unit() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0x80, 0x00, 0x00, 0x01])],
        )
        .on(functional(), &[0x01, 0x20], &[(0x7E8, &[0x41, 0x20, 0x80])]);
    let results = Obd::functional(&mut script).supported_pids().unwrap();
    script.finish();
    assert_eq!(fault_of(&only(results)), &length(4, true, 1));
}

#[test]
fn a_driver_error_in_any_range_fails_the_whole_read() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01])],
        )
        .fails(functional(), &[0x01, 0x20], obdkit_stn::Error::AdapterReset);
    let result = Obd::functional(&mut script).supported_pids();
    script.finish();
    assert!(matches!(
        result,
        Err(Error::Driver(obdkit_stn::Error::AdapterReset))
    ));
}

#[test]
fn freeze_frame_pids_carry_the_frame_number() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x02, 0x00, 0x03],
            &[(0x7E8, &[0x42, 0x00, 0x03, 0x7E, 0x00, 0x00, 0x01])],
        )
        .on(
            functional(),
            &[0x02, 0x20, 0x03],
            &[(0x7E8, &[0x42, 0x20, 0x03, 0x00, 0x00, 0x00, 0x00])],
        );
    let results = Obd::functional(&mut script)
        .supported_freeze_frame_pids(0x03)
        .unwrap();
    script.finish();
    assert_eq!(
        pids(&only(results).unwrap()),
        [0x02, 0x03, 0x04, 0x05, 0x06, 0x07]
    );

    // An answer for another frame is not the answer.
    let results = with_answers(
        &[0x02, 0x00, 0x03],
        &[(0x7E8, &[0x42, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00])],
        |obd| obd.supported_freeze_frame_pids(0x03),
    );
    assert_eq!(fault_of(&only(results)), &OTHER_IDENTIFIER);
}

#[test]
fn supported_info_types_use_service_09() {
    let results = with_answers(
        &[0x09, 0x00],
        &[(0x7E8, &[0x49, 0x00, 0x55, 0x40, 0x00, 0x00])],
        |obd| obd.supported_info_types(),
    );
    assert_eq!(
        pids(&only(results).unwrap()),
        [0x02, 0x04, 0x06, 0x08, 0x0A]
    );
}

// Current and freeze frame data.

#[test]
fn current_data_is_decoded_per_control_unit() {
    let results = with_answers(
        &[0x01, 0x0C],
        &[
            (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            (0x7E9, &[0x41, 0x0C, 0x00, 0x00]),
            (0x7EA, &[0x7F, 0x01, 0x12]),
            (0x7EB, &[0x41, 0x0C, 0x1A]),
        ],
        |obd| obd.current_data(0x0C),
    );
    let units: Vec<u32> = results.iter().map(|result| result.unit.raw()).collect();
    assert_eq!(units, [0x7E8, 0x7E9, 0x7EA, 0x7EB]);
    let rpm = |value| Reading {
        pid: 0x0C,
        value: Value::Number {
            value,
            unit: Unit::RevolutionsPerMinute,
        },
    };
    assert_eq!(results[0].result.as_ref().unwrap(), &rpm(1726.0));
    assert_eq!(results[1].result.as_ref().unwrap(), &rpm(0.0));
    assert!(matches!(
        results[2].result,
        Err(Error::Negative {
            service: 0x01,
            code: NegativeResponseCode::SubFunctionNotSupported
        })
    ));
    assert_eq!(fault_of(&results[3].result), &length(2, true, 1));
    assert_eq!(received(&results[3].result), [0x41, 0x0C, 0x1A]);
}

#[test]
fn a_pid_without_a_decoder_comes_back_raw() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x01, 0x1C], &[(0x7E8, answer)], |obd| {
            obd.current_data(0x1C)
        }))
    };
    assert_eq!(
        read(&[0x41, 0x1C, 0x06]).unwrap(),
        Reading {
            pid: 0x1C,
            value: Value::Raw(vec![0x06]),
        }
    );
    assert_eq!(fault_of(&read(&[0x41, 0x1C])), &length(1, false, 0));
}

#[test]
fn current_data_must_answer_the_pid_that_was_asked() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x01, 0x0D], &[(0x7E8, answer)], |obd| {
            obd.current_data(0x0D)
        }))
    };
    assert!(read(&[0x41, 0x0D, 0x32]).is_ok());
    assert_eq!(fault_of(&read(&[0x41, 0x0C, 0x32])), &OTHER_IDENTIFIER);
    assert_eq!(fault_of(&read(&[0x42, 0x0D, 0x32])), &OTHER_SERVICE);
    assert_eq!(fault_of(&read(&[0x41])), &TOO_SHORT);
    assert_eq!(fault_of(&read(&[0x41, 0x0D])), &length(1, true, 0));
    assert_eq!(
        fault_of(&read(&[0x41, 0x0D, 0x32, 0x00])),
        &length(1, true, 2)
    );
}

#[test]
fn a_late_answer_for_another_pid_does_not_hide_the_answer() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x0D],
            &[
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x7E8, &[0x41, 0x0D, 0x32]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x0D],
            &[(0x7E8, &[0x41, 0x0D, 0x32]), (0x7E8, &[0x41, 0x0D, 0x33])],
        )
        .on(functional(), &[0x01, 0x0D], &[(0x7E8, &[0x41, 0x0D, 0x32])]);
    let mut obd = Obd::functional(&mut script);
    let speed = |value| Reading {
        pid: 0x0D,
        value: Value::Number {
            value,
            unit: Unit::KilometresPerHour,
        },
    };
    assert_eq!(only(obd.current_data(0x0D).unwrap()).unwrap(), speed(50.0));
    assert_eq!(obd.strays().len(), 1);
    assert_eq!(obd.strays()[0].unit.raw(), 0x7E8);
    assert_eq!(obd.strays()[0].message, [0x41, 0x0C, 0x1A, 0xF8]);

    // Two answers for the PID that was asked cannot be told apart: both are reported.
    let twice = only(obd.current_data(0x0D).unwrap());
    assert_eq!(
        fault_of(&twice),
        &AnswerFault::SecondAnswer {
            first: vec![0x41, 0x0D, 0x32]
        }
    );
    assert_eq!(received(&twice), [0x41, 0x0D, 0x33]);
    assert!(obd.strays().is_empty());

    assert_eq!(only(obd.current_data(0x0D).unwrap()).unwrap(), speed(50.0));
    assert!(obd.strays().is_empty());
    script.finish();
}

#[test]
fn freeze_frame_data_echoes_pid_and_frame() {
    let read = |pid: u8, answer: &[u8]| {
        only(with_answers(
            &[0x02, pid, 0x00],
            &[(0x7E8, answer)],
            |obd| obd.freeze_frame_data(pid, 0x00),
        ))
    };
    assert_eq!(
        read(0x02, &[0x42, 0x02, 0x00, 0x01, 0x33]).unwrap().value,
        Value::TroubleCode(Dtc::from_bytes([0x01, 0x33]))
    );
    assert_eq!(
        read(0x05, &[0x42, 0x05, 0x00, 0x7B]).unwrap().value,
        Value::Number {
            value: 83.0,
            unit: Unit::Celsius,
        }
    );
    assert_eq!(
        fault_of(&read(0x05, &[0x42, 0x05, 0x01, 0x7B])),
        &OTHER_IDENTIFIER
    );
    assert_eq!(
        fault_of(&read(0x05, &[0x42, 0x04, 0x00, 0x7B])),
        &OTHER_IDENTIFIER
    );
    assert_eq!(
        fault_of(&read(0x05, &[0x41, 0x05, 0x00, 0x7B])),
        &OTHER_SERVICE
    );
    assert_eq!(fault_of(&read(0x05, &[0x42, 0x05])), &TOO_SHORT);
    assert_eq!(
        fault_of(&read(0x05, &[0x42, 0x05, 0x00])),
        &length(1, true, 0)
    );
    assert_eq!(
        fault_of(&read(0x02, &[0x42, 0x02, 0x00, 0x01])),
        &length(2, true, 1)
    );
}

#[test]
fn monitor_status_is_read_from_pid_01() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x01, 0x01], &[(0x7E8, answer)], |obd| {
            obd.monitor_status()
        }))
    };
    let status = read(&[0x41, 0x01, 0x82, 0x07, 0x65, 0x04]).unwrap();
    assert!(status.mil_on);
    assert_eq!(status.dtc_count, 2);
    assert_eq!(status.ignition, Ignition::Spark);
    assert_eq!(status.monitors.len(), 7);
    assert_eq!(
        status
            .monitors
            .iter()
            .filter(|state| !state.complete)
            .map(|state| state.monitor)
            .collect::<Vec<_>>(),
        [Monitor::EvaporativeSystem]
    );
    assert_eq!(
        fault_of(&read(&[0x41, 0x01, 0x82, 0x07, 0x65])),
        &length(4, true, 3)
    );
    assert_eq!(
        fault_of(&read(&[0x41, 0x01, 0x82, 0x07, 0x65, 0x04, 0x00])),
        &length(4, true, 5)
    );
    assert_eq!(
        fault_of(&read(&[0x41, 0x00, 0x82, 0x07, 0x65, 0x04])),
        &OTHER_IDENTIFIER
    );

    // The same data through the general read.
    let results = with_answers(
        &[0x01, 0x01],
        &[(0x7E8, &[0x41, 0x01, 0x00, 0x00, 0x00, 0x00])],
        |obd| obd.current_data(0x01),
    );
    assert!(matches!(
        only(results).unwrap().value,
        Value::MonitorStatus(MonitorStatus { mil_on: false, .. })
    ));
}

// Trouble codes.

#[test]
fn each_kind_of_trouble_code_has_its_service() {
    for (kind, service) in [
        (CodeKind::Stored, 0x03u8),
        (CodeKind::Pending, 0x07),
        (CodeKind::Permanent, 0x0A),
    ] {
        let positive = service + 0x40;
        let results = with_answers(
            &[service],
            &[
                (0x7E8, &[positive, 0x03, 0x01, 0x33, 0xC1, 0x00, 0x44, 0x20]),
                (0x7E9, &[positive, 0x00]),
            ],
            |obd| obd.trouble_codes(kind),
        );
        let codes: Vec<String> = results[0]
            .result
            .as_ref()
            .unwrap()
            .iter()
            .map(Dtc::to_string)
            .collect();
        assert_eq!(codes, ["P0133", "U0100", "C0420"], "service {service:02X}");
        assert!(results[1].result.as_ref().unwrap().is_empty());
    }
}

#[test]
fn a_long_list_of_trouble_codes_is_read_in_full() {
    let mut answer = vec![0x43, 100];
    for code in 0..100u16 {
        answer.extend((0x0100 + code).to_be_bytes());
    }
    let results = with_answers(&[0x03], &[(0x7E8, &answer)], |obd| {
        obd.trouble_codes(CodeKind::Stored)
    });
    let codes = only(results).unwrap();
    assert_eq!(codes.len(), 100);
    assert_eq!(codes[99].to_string(), "P0163");
}

#[test]
fn trouble_codes_must_match_their_count() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x03], &[(0x7E8, answer)], |obd| {
            obd.trouble_codes(CodeKind::Stored)
        }))
    };
    assert_eq!(fault_of(&read(&[0x43])), &TOO_SHORT);
    assert_eq!(fault_of(&read(&[0x43, 0x01])), &count(1, 0));
    assert_eq!(fault_of(&read(&[0x43, 0x01, 0x01])), &count(1, 1));
    assert_eq!(fault_of(&read(&[0x43, 0x02, 0x01, 0x33])), &count(2, 2));
    assert_eq!(fault_of(&read(&[0x43, 0x00, 0x01, 0x33])), &count(0, 2));
    let extra = read(&[0x43, 0x01, 0x01, 0x33, 0xC1]);
    assert_eq!(fault_of(&extra), &count(1, 3));
    assert_eq!(received(&extra), [0x43, 0x01, 0x01, 0x33, 0xC1]);
    assert_eq!(fault_of(&read(&[0x47, 0x00])), &OTHER_SERVICE);
    assert!(matches!(
        read(&[0x7F, 0x03, 0x11]),
        Err(Error::Negative {
            service: 0x03,
            code: NegativeResponseCode::ServiceNotSupported
        })
    ));
}

#[test]
fn whole_zero_codes_after_the_announced_trouble_codes_are_fill() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x03], &[(0x7E8, answer)], |obd| {
            obd.trouble_codes(CodeKind::Stored)
        }))
    };
    for pairs in 0..=3 {
        let mut answer = vec![0x43, 0x01, 0x01, 0x33];
        answer.extend(std::iter::repeat_n(0x00, pairs * 2));
        let codes = read(&answer).unwrap();
        assert_eq!(codes.len(), 1, "{pairs} zero codes");
        assert_eq!(codes[0].to_string(), "P0133");
        let mut none = vec![0x43, 0x00];
        none.extend(std::iter::repeat_n(0x00, pairs * 2));
        assert!(read(&none).unwrap().is_empty());
    }
    // A zero code inside the announced count is what the control unit reported.
    assert_eq!(
        read(&[0x43, 0x02, 0x01, 0x33, 0x00, 0x00]).unwrap()[1].to_string(),
        "P0000"
    );
    // Fill is zero bytes only, and whole codes only.
    assert_eq!(
        fault_of(&read(&[0x43, 0x01, 0x01, 0x33, 0x00, 0xAA])),
        &count(1, 4)
    );
    assert_eq!(
        fault_of(&read(&[0x43, 0x01, 0x01, 0x33, 0x00])),
        &count(1, 3)
    );
    assert_eq!(fault_of(&read(&[0x43, 0x00, 0x00])), &count(0, 1));
    assert_eq!(
        fault_of(&read(&[0x43, 0x01, 0x01, 0x33, 0x00, 0x00, 0x00])),
        &count(1, 5)
    );
}

#[test]
fn an_answer_without_a_count_in_the_layout_used_off_can_is_refused() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x03], &[(0x7E8, answer)], |obd| {
            obd.trouble_codes(CodeKind::Stored)
        }))
    };
    // Three codes without a count: P0133 and two zero codes. Read with a count it would
    // be one code, P3300, which the control unit never reported.
    let result = read(&[0x43, 0x01, 0x33, 0x00, 0x00, 0x00, 0x00]);
    assert_eq!(fault_of(&result), &count(1, 5));
    assert_eq!(
        received(&result),
        [0x43, 0x01, 0x33, 0x00, 0x00, 0x00, 0x00]
    );
    // Whatever the first of three codes is, six bytes are never a count and pairs.
    for first in 0..=u8::MAX {
        for second in [0x00, 0x33, 0xFF] {
            assert!(
                read(&[0x43, first, second, 0x00, 0x00, 0x00, 0x00]).is_err(),
                "{first:02X}{second:02X}"
            );
        }
    }
}

// Vehicle information.

fn info(info_type: u8, count: u8, items: &[u8]) -> Vec<u8> {
    let mut answer = vec![0x49, info_type, count];
    answer.extend_from_slice(items);
    answer
}

#[test]
fn the_vin_is_seventeen_permitted_characters() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x09, 0x02], &[(0x7E8, answer)], |obd| {
            obd.vin()
        }))
    };
    assert_eq!(read(&info(0x02, 1, FAKE_VIN)).unwrap().as_bytes(), FAKE_VIN);

    assert_eq!(
        fault_of(&read(&info(0x02, 1, &FAKE_VIN[..16]))),
        &length(17, true, 16)
    );
    let mut long = FAKE_VIN.to_vec();
    long.push(b'X');
    assert_eq!(
        fault_of(&read(&info(0x02, 1, &long))),
        &length(17, true, 18)
    );
    assert_eq!(fault_of(&read(&info(0x02, 1, &[]))), &length(17, true, 0));
    assert_eq!(
        fault_of(&read(&info(0x02, 0, &[]))),
        &AnswerFault::ItemCount { actual: 0 }
    );
    let twice = [FAKE_VIN.as_slice(), FAKE_VIN].concat();
    let two = read(&info(0x02, 2, &twice));
    assert_eq!(fault_of(&two), &AnswerFault::ItemCount { actual: 2 });
    assert_eq!(received(&two).len(), 37);
    assert_eq!(fault_of(&read(&[0x49, 0x02])), &TOO_SHORT);
    assert_eq!(fault_of(&read(&[0x49])), &TOO_SHORT);
    assert_eq!(fault_of(&read(&info(0x04, 1, FAKE_VIN))), &OTHER_IDENTIFIER);

    for bad in [b'I', b'O', b'Q', b'a', b' ', 0xFF, b'-'] {
        for at in [0, 8, 16] {
            let mut vin = *FAKE_VIN;
            vin[at] = bad;
            assert_eq!(
                fault_of(&read(&info(0x02, 1, &vin))),
                &AnswerFault::Characters,
                "{bad:02X} at {at}"
            );
        }
    }
}

#[test]
fn up_to_three_zero_bytes_in_front_of_the_vin_are_fill() {
    let read = |item: &[u8]| {
        only(with_answers(
            &[0x09, 0x02],
            &[(0x7E8, &info(0x02, 1, item))],
            |obd| obd.vin(),
        ))
    };
    for fill in 1..=3 {
        let item = [vec![0x00; fill], FAKE_VIN.to_vec()].concat();
        assert_eq!(read(&item).unwrap().as_bytes(), FAKE_VIN, "{fill}");
    }
    // More than the 20-byte item has is not fill.
    let four = [vec![0x00; 4], FAKE_VIN.to_vec()].concat();
    assert_eq!(fault_of(&read(&four)), &length(17, true, 18));
    // What is left after the fill must still be a whole number.
    let short = [&[0x00][..], &FAKE_VIN[..16]].concat();
    assert_eq!(fault_of(&read(&short)), &length(17, true, 16));
    assert_eq!(fault_of(&read(&[0x00; 17])), &length(17, true, 14));
    let zeros = [vec![0x00; 3], vec![0x00; 17]].concat();
    assert_eq!(fault_of(&read(&zeros)), &AnswerFault::Characters);
    // Zero bytes anywhere else are not fill.
    let mut inside = *FAKE_VIN;
    inside[8] = 0x00;
    assert_eq!(fault_of(&read(&inside)), &AnswerFault::Characters);
    let behind = [FAKE_VIN.as_slice(), &[0x00]].concat();
    assert_eq!(fault_of(&read(&behind)), &length(17, true, 18));
}

#[test]
fn any_information_type_can_be_read_as_bytes() {
    let read = |info_type: u8, answer: &[u8]| {
        only(with_answers(
            &[0x09, info_type],
            &[(0x7E8, answer)],
            |obd| obd.vehicle_info_raw(info_type),
        ))
    };
    // What the typed read refuses is still readable: a VIN item with a forbidden
    // character.
    let mut odd = *FAKE_VIN;
    odd[3] = b' ';
    assert_eq!(read(0x02, &info(0x02, 1, &odd)).unwrap(), [odd.to_vec()]);
    // An information type without a typed read.
    let tracking: Vec<u8> = (0..32).collect();
    let items = read(0x08, &info(0x08, 16, &tracking)).unwrap();
    assert_eq!(items.len(), 16);
    assert_eq!(items[15], [30, 31]);
    assert!(read(0x08, &info(0x08, 0, &[])).unwrap().is_empty());

    assert_eq!(fault_of(&read(0x08, &info(0x08, 0, &[1]))), &count(0, 1));
    assert_eq!(fault_of(&read(0x08, &info(0x08, 2, &[]))), &count(2, 0));
    assert_eq!(
        fault_of(&read(0x08, &info(0x08, 3, &[1, 2, 3, 4]))),
        &count(3, 4)
    );
    assert_eq!(fault_of(&read(0x08, &[0x49, 0x08])), &TOO_SHORT);
    assert_eq!(
        fault_of(&read(0x08, &info(0x06, 1, &[1, 2, 3, 4]))),
        &OTHER_IDENTIFIER
    );
}

#[test]
fn the_lists_of_supported_information_types_are_not_read_as_items() {
    for info_type in (0x00..=0xE0u8).step_by(0x20) {
        // Nothing is sent: the script expects no request.
        let mut script = Script::new();
        let result = Obd::functional(&mut script).vehicle_info_raw(info_type);
        script.finish();
        assert!(
            matches!(result, Err(Error::Refused(why)) if why.contains("supported_info_types")),
            "{info_type:02X}"
        );
    }
}

#[test]
fn a_failed_request_leaves_no_strays_from_the_one_before() {
    let mut script = Script::new()
        .on(
            functional(),
            &[0x01, 0x0D],
            &[
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x7E8, &[0x41, 0x0D, 0x32]),
            ],
        )
        .fails(functional(), &[0x01, 0x0D], obdkit_stn::Error::AdapterReset)
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x7E8, &[0x41, 0x00, 0, 0, 0, 0]),
            ],
        )
        .fails(functional(), &[0x01, 0x00], obdkit_stn::Error::AdapterReset);
    let mut obd = Obd::functional(&mut script);
    assert!(obd.current_data(0x0D).is_ok());
    assert_eq!(obd.strays().len(), 1);
    assert!(obd.current_data(0x0D).is_err());
    assert!(obd.strays().is_empty());
    assert!(obd.supported_pids().is_ok());
    assert_eq!(obd.strays().len(), 1);
    assert!(obd.supported_pids().is_err());
    assert!(obd.strays().is_empty());
    script.finish();
}

#[test]
fn the_vin_comes_from_whichever_units_have_one() {
    let answer = info(0x02, 1, FAKE_VIN);
    let results = with_answers(
        &[0x09, 0x02],
        &[
            (0x7E8, &[0x7F, 0x09, 0x78]),
            (0x7E9, &[0x7F, 0x09, 0x12]),
            (0x7E8, &answer),
        ],
        |obd| obd.vin(),
    );
    assert_eq!(results[0].unit.raw(), 0x7E8);
    assert_eq!(results[0].result.as_ref().unwrap().len(), 17);
    assert!(matches!(results[1].result, Err(Error::Negative { .. })));
}

#[test]
fn calibration_ids_are_sixteen_bytes_each_with_zero_fill() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x09, 0x04], &[(0x7E8, answer)], |obd| {
            obd.calibration_ids()
        }))
    };
    let mut items = b"CAL-A 0001\0\0\0\0\0\0".to_vec();
    items.extend_from_slice(b"SIXTEEN_CHARS_ID");
    items.extend_from_slice(&[0; 16]);
    assert_eq!(
        read(&info(0x04, 3, &items)).unwrap(),
        ["CAL-A 0001", "SIXTEEN_CHARS_ID", ""]
    );
    assert!(read(&info(0x04, 0, &[])).unwrap().is_empty());
    // Spaces are characters, not fill.
    assert_eq!(
        read(&info(0x04, 1, b"CAL-B           ")).unwrap(),
        ["CAL-B           "]
    );

    assert_eq!(fault_of(&read(&info(0x04, 2, &items))), &count(2, 48));
    assert_eq!(fault_of(&read(&info(0x04, 3, &items[..47]))), &count(3, 47));
    assert_eq!(fault_of(&read(&[0x49, 0x04])), &TOO_SHORT);
    assert_eq!(fault_of(&read(&info(0x06, 3, &items))), &OTHER_IDENTIFIER);
    let bad: [&[u8; 16]; 3] = [
        b"CAL\0A\0\0\0\0\0\0\0\0\0\0\0",
        b"CAL\x01\0\0\0\0\0\0\0\0\0\0\0\0",
        b"CAL\xFF\0\0\0\0\0\0\0\0\0\0\0\0",
    ];
    for item in bad {
        let result = read(&info(0x04, 1, item));
        assert_eq!(fault_of(&result), &AnswerFault::Characters);
        assert_eq!(received(&result)[3..], item[..]);
    }
}

#[test]
fn calibration_verification_numbers_are_four_bytes_each() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x09, 0x06], &[(0x7E8, answer)], |obd| {
            obd.calibration_verification_numbers()
        }))
    };
    assert_eq!(
        read(&info(
            0x06,
            2,
            &[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x00, 0x00, 0x01]
        ))
        .unwrap(),
        [[0xDE, 0xAD, 0xBE, 0xEF], [0x00, 0x00, 0x00, 0x01]]
    );
    assert!(read(&info(0x06, 0, &[])).unwrap().is_empty());
    assert_eq!(fault_of(&read(&info(0x06, 2, &[1, 2, 3, 4]))), &count(2, 4));
    assert_eq!(fault_of(&read(&info(0x06, 1, &[1, 2, 3]))), &count(1, 3));
    assert_eq!(
        fault_of(&read(&info(0x06, 1, &[1, 2, 3, 4, 5]))),
        &count(1, 5)
    );
    assert_eq!(
        fault_of(&read(&info(0x04, 1, &[1, 2, 3, 4]))),
        &OTHER_IDENTIFIER
    );
}

#[test]
fn the_ecu_name_drops_its_zero_fill() {
    let read = |answer: &[u8]| {
        only(with_answers(&[0x09, 0x0A], &[(0x7E8, answer)], |obd| {
            obd.ecu_name()
        }))
    };
    let name = b"ECM\0-EngineControl\0\0";
    assert_eq!(read(&info(0x0A, 1, name)).unwrap(), "ECM-EngineControl");
    assert_eq!(read(&info(0x0A, 1, &[0; 20])).unwrap(), "");

    assert_eq!(fault_of(&read(&info(0x0A, 1, &name[..19]))), &count(1, 19));
    assert_eq!(
        fault_of(&read(&info(0x0A, 0, &[]))),
        &AnswerFault::ItemCount { actual: 0 }
    );
    let twice = [name.as_slice(), name].concat();
    assert_eq!(
        fault_of(&read(&info(0x0A, 2, &twice))),
        &AnswerFault::ItemCount { actual: 2 }
    );
    let mut bad = *name;
    bad[6] = 0x07;
    assert_eq!(
        fault_of(&read(&info(0x0A, 1, &bad))),
        &AnswerFault::Characters
    );
    assert_eq!(fault_of(&read(&info(0x02, 1, name))), &OTHER_IDENTIFIER);
}

// Targets.

#[test]
fn a_single_control_unit_can_be_asked_directly() {
    let mut script = Script::new().on(engine(), &[0x01, 0x0D], &[(0x7E8, &[0x41, 0x0D, 0x32])]);
    let results = Obd::with_target(&mut script, engine())
        .current_data(0x0D)
        .unwrap();
    script.finish();
    assert_eq!(
        only(results).unwrap().value,
        Value::Number {
            value: 50.0,
            unit: Unit::KilometresPerHour,
        }
    );
}

#[test]
fn the_29_bit_functional_address_works_like_the_11_bit_one() {
    let target = CanTarget::obd_functional_29bit();
    let answer = info(0x02, 1, FAKE_VIN);
    let mut script = Script::new()
        .on(
            target,
            &[0x01, 0x00],
            &[
                (0x18DA_F110, &[0x41, 0x00, 0x00, 0x18, 0x00, 0x01]),
                (0x18DA_F118, &[0x41, 0x00, 0x00, 0x10, 0x00, 0x00]),
            ],
        )
        .on(
            target,
            &[0x01, 0x20],
            &[(0x18DA_F110, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00])],
        )
        .on(
            target,
            &[0x01, 0x0C],
            &[
                (0x18DA_F118, &[0x41, 0x0D, 0x32]),
                (0x18DA_F110, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x18DA_F118, &[0x41, 0x0C, 0x1A, 0xF0]),
            ],
        )
        .on(target, &[0x03], &[(0x18DA_F110, &[0x43, 0x01, 0x01, 0x33])])
        .on(
            target,
            &[0x09, 0x02],
            &[(0x18DA_F110, &[0x7F, 0x09, 0x78]), (0x18DA_F110, &answer)],
        );
    let mut obd = Obd::with_target(&mut script, target);

    let supported = obd.supported_pids().unwrap();
    let units: Vec<String> = supported.iter().map(|unit| unit.unit.to_string()).collect();
    assert_eq!(units, ["18DAF110", "18DAF118"]);
    assert_eq!(
        pids(supported[0].result.as_ref().unwrap()),
        [0x0C, 0x0D, 0x21]
    );
    assert_eq!(pids(supported[1].result.as_ref().unwrap()), [0x0C]);

    let speeds = obd.current_data(0x0C).unwrap();
    let units: Vec<u32> = speeds.iter().map(|unit| unit.unit.raw()).collect();
    assert_eq!(units, [0x18DA_F118, 0x18DA_F110]);
    assert!(speeds.iter().all(|unit| unit.result.is_ok()));
    assert_eq!(obd.strays().len(), 1);
    assert_eq!(obd.strays()[0].unit.to_string(), "18DAF118");

    let codes = only(obd.trouble_codes(CodeKind::Stored).unwrap()).unwrap();
    assert_eq!(codes[0].to_string(), "P0133");
    assert_eq!(only(obd.vin().unwrap()).unwrap().as_bytes(), FAKE_VIN);
    script.finish();
}

#[test]
fn the_transport_can_be_a_trait_object() {
    let mut script = Script::new().on(functional(), &[0x03], &[]);
    {
        let transport: &mut dyn Transport = &mut script;
        assert!(Obd::functional(transport)
            .trouble_codes(CodeKind::Stored)
            .unwrap()
            .is_empty());
    }
    script.finish();
}

#[test]
fn a_driver_error_fails_the_read() {
    let mut script = Script::new().fails(
        functional(),
        &[0x09, 0x02],
        obdkit_stn::Error::Fault {
            command: "0902".into(),
            fault: obdkit_stn::Fault::CanError,
        },
    );
    assert!(matches!(
        Obd::functional(&mut script).vin(),
        Err(Error::Driver(obdkit_stn::Error::Fault { .. }))
    ));
    script.finish();
}
