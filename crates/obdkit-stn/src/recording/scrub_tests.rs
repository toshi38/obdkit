//! The scrubber: what it replaces, what it keeps, and what it refuses.

use super::format::{entry_line, header, Direction, Kind};
use super::replay::ReplayLink;
use super::replay_tests::{entries, Tape, FIXTURES};
use super::scrub::vin_shaped;
use super::{scrub, RecordingLink};
use crate::sim::{Ecu, Sim, SimLink};
use crate::{Adapter, CanId, CanTarget, Message, Protocol, ReadRequest};
use std::time::Duration;

/// A raw recording of these writes (`>`) and reads (`<`), a millisecond apart.
fn raw(exchanges: &[(char, &str)]) -> String {
    let mut text = format!("{}\n# Made for a test.\n", header(Kind::Raw));
    for (index, (way, bytes)) in exchanges.iter().enumerate() {
        let direction = match way {
            '>' => Direction::Written,
            '<' => Direction::Read,
            other => panic!("{other} is not a direction"),
        };
        let at = Duration::from_millis(index as u64);
        text.push_str(&entry_line(at, direction, bytes.as_bytes()));
        text.push('\n');
    }
    text
}

/// The settings a frame line depends on, then `rest`.
fn on_a_bus<'a>(preset: &'a str, rest: &[(char, &'a str)]) -> String {
    let mut exchanges = vec![
        ('>', "ATH1\r"),
        ('<', "OK\r\r>"),
        ('>', preset),
        ('<', "OK\r\r>"),
    ];
    exchanges.extend_from_slice(rest);
    raw(&exchanges)
}

/// What was read in a recording, as text.
fn read(text: &str) -> String {
    let bytes: Vec<u8> = entries(text)
        .into_iter()
        .filter(|(_, way, _)| *way == Direction::Read)
        .flat_map(|(_, _, bytes)| bytes)
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn refusal(recording: &str) -> String {
    scrub(recording).expect_err("should be refused").to_string()
}

/// Seventeen characters with the shape of a vehicle identification number. Put together
/// here so that the leak scanner does not find one in this file.
fn number() -> String {
    ["FAKEVNFAKEVNA", "0001"].concat()
}

/// A frame line of seventeen hex digits that ends in four decimal digits: the supported
/// PIDs of a control unit, not padded. Put together here for the same reason.
fn seven_byte_frame() -> String {
    ["7E80641009818", "8011"].concat()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[test]
fn the_shape_of_a_vehicle_identification_number_is_what_the_leak_scanner_matches() {
    assert!(vin_shaped(&number()));
    assert!(vin_shaped(&format!("rx \"{}\\r\"", number())));
    assert!(vin_shaped(&format!("0.1 rx \"{}\"", seven_byte_frame())));
    for other in [
        // Sixteen and eighteen characters, a letter in the last four, the letters that
        // are not used, lower case, and a longer word around it.
        "FAKEVNFAKEVN0001".to_string(),
        "FAKEVNFAKEVNAA0001".to_string(),
        "FAKEVNFAKEVNA00A1".to_string(),
        "FAKEVIFAKEVNA0001".to_string(),
        "FAKEVOFAKEVNA0001".to_string(),
        "FAKEVQFAKEVNA0001".to_string(),
        "fakevnfakevna0001".to_string(),
        format!("x{}", number()),
        format!("{}_", number()),
        "XXXXXXXXXXXXXXXXX".to_string(),
        "7E8064100BE3FA813".to_string(),
    ] {
        assert!(!vin_shaped(&other), "{other}");
    }
}

#[test]
fn a_serial_number_never_comes_out() {
    let serial = "110098765432";
    for reply in [
        vec![('<', "110098765432\r\r>")],
        // Split across reads, where a search of the file line by line would miss it.
        vec![('<', "1100"), ('<', "98765"), ('<', "432\r\r>")],
        // With the command echoed first.
        vec![('<', "STSN\r110098765432\r\r>")],
    ] {
        let mut exchanges = vec![
            ('>', "STDI\r"),
            ('<', "OBDLink EX r2.7.1\r\r>"),
            ('>', "STSN\r"),
        ];
        exchanges.extend(reply);
        exchanges.extend([('>', "ATRV\r"), ('<', "12.6V\r\r>")]);
        let recording = raw(&exchanges);
        assert!(read(&recording).contains(serial));
        let scrubbed = scrub(&recording).unwrap();
        assert_ne!(scrubbed.text, recording);
        assert!(scrubbed
            .text
            .starts_with("obdkit-stn recording 1 scrubbed\n# Scrubbed by"));
        assert!(
            !scrubbed.text.contains("Made for a test"),
            "comments are dropped"
        );
        let after = read(&scrubbed.text);
        assert!(!after.contains(serial) && !after.contains("1100") && !after.contains("432"));
        assert!(after.contains("XXXXXXXXXXXX\r\r>"), "{after}");
        assert!(after.starts_with("OBDLink EX r2.7.1\r\r>") && after.ends_with("12.6V\r\r>"));
        assert_eq!(scrubbed.replaced.len(), 1);
        assert!(scrubbed.replaced[0].contains("the reply to `STSN`, 12 characters"));
        // Nothing but the replaced characters changed: every entry keeps its time, its
        // direction and its length.
        let (before, after) = (entries(&recording), entries(&scrubbed.text));
        assert_eq!(before.len(), after.len());
        for (before, after) in before.iter().zip(&after) {
            assert_eq!(
                (before.0, before.1, before.2.len()),
                (after.0, after.1, after.2.len())
            );
        }
    }
}

#[test]
fn a_serial_number_of_any_form_is_replaced_whole() {
    for serial in [
        "A1",
        "SN-0042/7 rev B",
        "0000000000000000000000000000000000000000",
    ] {
        let reply = format!("{serial}\r\r>");
        let scrubbed = scrub(&raw(&[('>', "STSN\r"), ('<', &reply)])).unwrap();
        let expected: String = serial
            .chars()
            .map(|character| if character == ' ' { ' ' } else { 'X' })
            .collect();
        assert_eq!(read(&scrubbed.text), format!("{expected}\r\r>"));
    }
}

#[test]
fn a_serial_number_that_also_stands_somewhere_else_is_refused() {
    // In something the driver wrote.
    let recording = raw(&[
        ('>', "STSN\r"),
        ('<', "1000\r\r>"),
        ('>', "STPTO 1000\r"),
        ('<', "OK\r\r>"),
    ]);
    assert!(refusal(&recording).contains("occurs somewhere else"));
    // A value that is already the stand-in is not a secret.
    let recording = raw(&[
        ('>', "STSN\r"),
        ('<', "XXXX\r\r>"),
        ('>', "STSN\r"),
        ('<', "XXXX\r\r>"),
    ]);
    assert!(scrub(&recording).is_ok());
}

#[test]
fn a_vehicle_identification_number_never_comes_out_of_a_service_09_answer() {
    let vin = number();
    let answer = [&[0x49, 0x02, 0x01][..], vin.as_bytes()].concat();
    // A first frame with six bytes of the answer, then two consecutive frames with seven.
    let frames = format!(
        "7E81014{}\r7E821{}\r7E822{}\r\r>",
        hex(&answer[..6]),
        hex(&answer[6..13]),
        hex(&answer[13..])
    );
    for pieces in [
        vec![frames.as_str()],
        frames.split_inclusive('\r').collect(),
    ] {
        let mut exchanges: Vec<(char, &str)> = vec![('>', "0902\r")];
        exchanges.extend(pieces.iter().map(|piece| ('<', *piece)));
        let recording = on_a_bus("STP 33\r", &exchanges);
        let scrubbed = scrub(&recording).unwrap();
        assert_ne!(scrubbed.text, recording);
        let after = read(&scrubbed.text);
        // The identifier, the frame type and length, the service and the PID are kept.
        // Everything after them is 58, in every frame.
        assert!(
            after.ends_with("7E81014490258585858\r7E82158585858585858\r7E82258585858585858\r\r>"),
            "{after}"
        );
        for part in [&vin[..], &hex(vin.as_bytes()), &hex(&vin.as_bytes()[3..10])] {
            assert!(!scrubbed.text.contains(part), "{part}");
        }
        assert_eq!(scrubbed.replaced.len(), 3, "{:?}", scrubbed.replaced);
        assert!(scrubbed.replaced[0].contains("4 bytes from 7E8 in answer to `0902`"));
        assert!(scrubbed.replaced[1].contains("7 bytes from 7E8"));
    }
}

#[test]
fn the_identifiers_a_control_unit_is_known_by_never_come_out_of_a_uds_answer() {
    // F190 is the vehicle identification number, F18C the control unit's serial number.
    for (request, identifier) in [("22F190\r", [0xF1, 0x90]), ("22F18C\r", [0xF1, 0x8C])] {
        let vin = number();
        let answer = [&[0x62][..], &identifier, vin.as_bytes()].concat();
        let frames = format!(
            "18DAF1101014{}\r18DAF11021{}\r18DAF11022{}\r\r>",
            hex(&answer[..6]),
            hex(&answer[6..13]),
            hex(&answer[13..])
        );
        let recording = on_a_bus("STP 34\r", &[('>', request), ('<', &frames)]);
        let after = read(&scrub(&recording).unwrap().text);
        let kept = hex(&answer[..3]);
        assert!(
            after.ends_with(&format!(
                "18DAF1101014{kept}585858\r18DAF1102158585858585858\r18DAF1102258585858585858\r\r>"
            )),
            "{after}"
        );
        assert!(!after.contains(&hex(&vin.as_bytes()[..3])));
    }
}

#[test]
fn answers_from_several_control_units_are_scrubbed_each_by_its_own_length() {
    // 7E8 sends a long answer of 10 bytes, so its consecutive frame has four bytes of it
    // and three of padding. 7E9 answers in a single frame in between.
    let recording = on_a_bus(
        "STP 33\r",
        &[
            ('>', "0902\r"),
            (
                '<',
                "7E8100A490201414243\r7E90549020144455555\r7E82145464748AAAAAA\r\r>",
            ),
        ],
    );
    let after = read(&scrub(&recording).unwrap().text);
    assert!(
        after.ends_with("7E8100A490258585858\r7E90549025858585555\r7E82158585858AAAAAA\r\r>"),
        "{after}"
    );
}

#[test]
fn the_answers_known_to_be_harmless_are_kept_whole() {
    for (request, frames) in [
        // Which PIDs are supported.
        ("0100\r", "7E8064100BE3FA813AA\r7E906410080000001AA\r\r>"),
        ("0120\r", "7E80641208007E011AA\r\r>"),
        // A negative response, and one saying the answer is still to come.
        ("22F190\r", "7E8037F223155555555\r\r>"),
        ("22F190\r", "7E8037F227855555555\r\r>"),
        // Tester present.
        ("3E00\r", "7E8027E005555555555\r\r>"),
        // A flow control frame carries nothing of an answer.
        ("0100\r", "7E0300000\r\r>"),
        // No answer, and the adapter's own messages.
        ("0100\r", "NO DATA\r\r>"),
        ("0100\r", "CAN ERROR\r\r>"),
        ("0100\r", "SEARCHING...\rUNABLE TO CONNECT\r\r>"),
        ("0100\r", "7E8064100BE3FA813AA\r<RX ERROR\r\r>"),
    ] {
        let recording = on_a_bus("STP 33\r", &[('>', request), ('<', frames)]);
        let scrubbed = scrub(&recording).unwrap();
        assert!(read(&scrubbed.text).ends_with(frames), "{frames}");
        assert!(scrubbed.replaced.is_empty(), "{frames}");
    }
}

#[test]
fn everything_else_a_control_unit_says_is_replaced() {
    for (request, frames, expected) in [
        // A measured value: the service and the PID are kept.
        (
            "010C\r",
            "7E804410C1AF8AAAAAA\r\r>",
            "7E804410C5858AAAAAA\r\r>",
        ),
        // Stored trouble codes.
        (
            "03\r",
            "7E806430201000200AA\r\r>",
            "7E806435858585858AA\r\r>",
        ),
        // A PID list that is not service 01's.
        (
            "0900\r",
            "7E806490055400000AA\r\r>",
            "7E806490058585858AA\r\r>",
        ),
        // An answer to something other than what was asked keeps nothing.
        (
            "0100\r",
            "7E80462F19041AAAAAA\r\r>",
            "7E80458585858AAAAAA\r\r>",
        ),
        // A negative response with more in it than there should be.
        (
            "0100\r",
            "7E8057F01314142AAAA\r\r>",
            "7E8055858585858AAAA\r\r>",
        ),
        // A consecutive frame that follows no first frame.
        (
            "0902\r",
            "7E82141424344454647\r\r>",
            "7E82158585858585858\r\r>",
        ),
        // A length that does not fit the frame, and a frame type that does not exist.
        (
            "0100\r",
            "7E8094100BE3FA81355\r\r>",
            "7E80958585858585858\r\r>",
        ),
        (
            "0100\r",
            "7E8F04100BE3FA81355\r\r>",
            "7E8F058585858585858\r\r>",
        ),
        // A fault after the data on the same line.
        (
            "010C\r",
            "7E804410C1AF8 <RX ERROR\r\r>",
            "7E804410C5858 <RX ERROR\r\r>",
        ),
        // Spaces between the bytes, and lower case.
        (
            "010C\r",
            "7E8 04 41 0C 1a f8\r\r>",
            "7E8 04 41 0C 58 58\r\r>",
        ),
    ] {
        let recording = on_a_bus("STP 33\r", &[('>', request), ('<', frames)]);
        let scrubbed = scrub(&recording).unwrap();
        let after = read(&scrubbed.text);
        assert!(after.ends_with(expected), "{frames}: {after}");
        assert_eq!(scrubbed.replaced.len(), 1, "{frames}");
        assert_eq!(after.len(), read(&recording).len());
    }
}

#[test]
fn frames_are_read_the_way_the_adapter_was_set_to_print_them() {
    // With the length digit on, the digit after the identifier is not data.
    let recording = raw(&[
        ('>', "ATH1\r"),
        ('<', "OK\r\r>"),
        ('>', "ATD1\r"),
        ('<', "OK\r\r>"),
        ('>', "STP 34\r"),
        ('<', "OK\r\r>"),
        ('>', "010C\r"),
        ('<', "18DAF110804410C1AF8AAAAAA\r\r>"),
    ]);
    let after = read(&scrub(&recording).unwrap().text);
    assert!(after.ends_with("18DAF110804410C5858AAAAAA\r\r>"), "{after}");
    // A length digit that does not match the data means the line is not understood.
    let recording = recording.replace("18DAF1108", "18DAF1107");
    assert!(refusal(&recording).contains("is not a reply to `010C` that the scrubber knows"));
}

#[test]
fn a_frame_is_refused_when_the_recording_does_not_say_how_frames_are_printed() {
    let frame = [('>', "010C\r"), ('<', "7E804410C1AF8AAAAAA\r\r>")];
    // No protocol selected, a protocol the scrubber does not know, headers never turned
    // on, headers off again, and a warm reset since they were turned on.
    for before in [
        vec![('>', "ATH1\r"), ('<', "OK\r\r>")],
        vec![
            ('>', "ATH1\r"),
            ('<', "OK\r\r>"),
            ('>', "STP 31\r"),
            ('<', "OK\r\r>"),
        ],
        vec![('>', "STP 33\r"), ('<', "OK\r\r>")],
        vec![
            ('>', "ATH1\r"),
            ('<', "OK\r\r>"),
            ('>', "STP 33\r"),
            ('<', "OK\r\r>"),
            ('>', "ATH0\r"),
            ('<', "OK\r\r>"),
        ],
        vec![
            ('>', "ATH1\r"),
            ('<', "OK\r\r>"),
            ('>', "STP 33\r"),
            ('<', "OK\r\r>"),
            ('>', "ATWS\r"),
            ('<', "\r\rELM327 v1.4b\r\r>"),
        ],
    ] {
        let mut exchanges = before.clone();
        exchanges.extend(frame);
        let message = refusal(&raw(&exchanges));
        assert!(
            message.contains("`7E804410C1AF8AAAAAA` is not a reply to `010C`"),
            "{message}"
        );
    }
    // The same line is understood once the recording says how it is printed.
    assert!(scrub(&on_a_bus("STP 33\r", &frame)).is_ok());
    // An 11-bit line on a 29-bit protocol has an odd number of data digits.
    assert!(refusal(&on_a_bus("STP 34\r", &frame)).contains("is not a reply to `010C`"));
}

#[test]
fn a_command_the_scrubber_does_not_know_is_refused() {
    for command in [
        "ATZ",
        "ATMA",
        "STMA",
        "ATPPS",
        "STSLCS",
        "ATE2",
        "ATAT3",
        "ATH",
        "ATSH 7E",
        "STP 100",
        "STPTO 100000",
        "STFFCA 7E8",
        "STFFCA 7E8, 7F",
        "STCFCPA 7E0, 18DAF110",
        "010",
        "0100000000000000",
        "XYZ",
    ] {
        let written = format!("{command}\r");
        let message = refusal(&raw(&[('>', &written), ('<', "OK\r\r>")]));
        assert!(
            message.contains("is not one the scrubber knows"),
            "{command}: {message}"
        );
    }
}

#[test]
fn every_command_the_driver_sends_is_known() {
    for command in [
        "ATE0",
        "ATL0",
        "ATS0",
        "ATH1",
        "ATD0",
        "ATD1",
        "ATCAF1",
        "ATCFC1",
        "ATAT0",
        "ATAT1",
        "STP 33",
        "STP 34",
        "STP 35",
        "STP 36",
        "STP 53",
        "STPC",
        "STPTO 1",
        "STPTO 65535",
        "ATSH 7DF",
        "ATSH 18DB33F1",
        "STCAF 0",
        "STFAC",
        "STCFCPC",
        "STFFCA 7E8, 7F8",
        "STFFCA 18DAF100, 1FFFFF00",
        "STCFCPA 7E0, 7E8",
        "STCFCPA 18DA10F1, 18DAF110",
    ] {
        let written = format!("{command}\r");
        for reply in ["OK\r\r>", "?\r\r>"] {
            let recording = raw(&[
                ('>', &written),
                ('<', reply),
                ('>', "ATI\r"),
                ('<', "ELM327 v1.4b\r\r>"),
            ]);
            assert!(scrub(&recording).is_ok(), "{command}");
        }
    }
}

#[test]
fn a_reply_the_scrubber_does_not_know_is_refused() {
    let vin = number();
    let voltage_and_more = format!("12.6V {vin}\r\r>");
    let name = format!("{vin}\r\r>");
    for (command, reply) in [
        ("ATE0\r", "FINE\r\r>"),
        ("ATE0\r", "OK 110098765432\r\r>"),
        ("ATE0\r", "ATE1\rOK\r\r>"),
        ("ATI\r", "ELM327 v1.4b 110098765432\r\r>"),
        ("ATI\r", "OBDII to RS232 Interpreter\r\r>"),
        ("STI\r", "STN2232 v5.13.1 110098765432\r\r>"),
        ("STI\r", "STN110098765432 v5\r\r>"),
        ("STIX\r", "STN2232 v5.13.1 [110098765432]\r\r>"),
        ("STDI\r", "OBDLink EX 110098765432 r2.7.1\r\r>"),
        ("STDI\r", "OBDLink EX\r\r>"),
        ("ATRV\r", "12.6V 7\r\r>"),
        ("ATRV\r", voltage_and_more.as_str()),
        ("ATRV\r", "110098765432V\r\r>"),
        ("STPRS\r", "hs can\r\r>"),
        // A protocol name is upper case letters and digits, and so is a vehicle
        // identification number.
        ("STPRS\r", name.as_str()),
        ("STPC\r", "7E8064100BE3FA813\r\r>"),
        ("0100\r", "OK\r\r>"),
        ("0100\r", "7E8064100BE3FA813 and more\r\r>"),
        ("0100\r", "7E8\r\r>"),
        ("0100\r", "7E806410\r\r>"),
        ("0100\r", "7E8064100BE3FA81300112233\r\r>"),
    ] {
        let recording = on_a_bus("STP 33\r", &[('>', command), ('<', reply)]);
        let message = refusal(&recording);
        assert!(
            message.starts_with("not scrubbed: line 8: ")
                && (message.contains("that the scrubber knows")
                    || message.contains("vehicle identification number")),
            "{command} {reply}: {message}"
        );
    }
}

#[test]
fn what_arrives_unasked_or_is_not_text_is_refused() {
    // Before the first command.
    assert!(refusal(&raw(&[('<', "110098765432\r\r>"), ('>', "ATI\r")]))
        .contains("line 3: `110098765432` is not a reply"));
    // The banner and the adapter's own messages may arrive at any time.
    assert!(scrub(&raw(&[
        ('<', "\r\rLV RESET\r\rELM327 v1.4b\r\r>"),
        ('>', " "),
        ('<', "STOPPED\r\r>"),
        ('>', "ATI\r"),
        ('<', "ELM327 v1.4b\r\r>"),
    ]))
    .is_ok());
    // After a prompt, which makes it part of the reply before it.
    let late = raw(&[
        ('>', "ATE0\r"),
        ('<', "OK\r\r>"),
        ('<', "7E8064100BE3FA813\r"),
    ]);
    assert!(refusal(&late).contains("is not a reply to `ATE0`"));
    // Bytes that are not text. NUL bytes are dropped by the driver and allowed here.
    let binary = raw(&[('>', "ATRV\r"), ('<', "12.\u{7f}6V\r\r>")]);
    assert!(refusal(&binary).contains("byte 7F in the reply to `ATRV`, which is not text"));
    assert!(scrub(&raw(&[('>', "ATRV\r"), ('<', "\x00\x0012.6V\r\r>")])).is_ok());
    // Bytes written that are not part of a command line.
    let mut odd = raw(&[('>', "ATRV\r")]);
    odd.push_str("0.900000 tx \"\\x1B\"\n");
    assert!(refusal(&odd).contains("byte 1B written"));
    assert!(refusal(&raw(&[('>', "\r")])).contains("an empty command line"));
    assert!(
        refusal(&raw(&[('>', "ATRV\r"), ('<', "12.6V\r\r>"), ('>', "ST")]))
            .contains("ends in the middle of the command `ST`")
    );
}

#[test]
fn something_that_is_not_a_recording_is_refused() {
    assert!(refusal("").contains("line 1: not a recording"));
    assert!(refusal("ATI\rELM327 v1.4b\r\r>").contains("line 1: not a recording"));
    let broken = format!("{}\n0.000000 tx ATI\n", header(Kind::Raw));
    assert!(refusal(&broken).contains("line 2: "));
}

#[test]
fn a_result_that_would_trip_the_leak_scanner_is_refused() {
    // An 11-bit frame of seven bytes is seventeen hex digits. One that ends in four
    // decimal digits and starts a read has the shape the leak scanner looks for, though
    // nothing in it identifies anything.
    let reply = format!("{}\r\r>", seven_byte_frame());
    let recording = on_a_bus("STP 33\r", &[('>', "0100\r"), ('<', &reply)]);
    let message = refusal(&recording);
    assert!(
        message.contains("line 10 of the result has the shape the leak scanner takes"),
        "{message}"
    );
}

#[test]
fn every_tracked_fixture_is_scrubbed_and_scrubbing_it_again_changes_nothing() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut on_disk: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    let mut known: Vec<String> = FIXTURES
        .iter()
        .map(|(name, _, _)| format!("{name}.rec"))
        .collect();
    known.sort();
    assert_eq!(
        on_disk, known,
        "every file in tests/fixtures is checked here"
    );

    for (name, text, _) in FIXTURES {
        assert!(
            text.starts_with("obdkit-stn recording 1 scrubbed\n"),
            "{name} is not marked as scrubbed"
        );
        // Anything the scrubber would replace or refuse is not in the fixture.
        let again = scrub(text).unwrap_or_else(|refused| panic!("{name}: {refused}"));
        assert_eq!(again.text, text, "{name}");
        assert!(!text.lines().any(vin_shaped), "{name}");
        // The serial number is asked for in two fixtures, and is only ever X.
        for line in text.lines().filter(|line| line.contains("XXXX")) {
            assert!(
                line.ends_with(" rx \"XXXXXXXXXXXX\\r\\r>\""),
                "{name}: {line}"
            );
        }
        let asked = text.matches("tx \"STSN\\r\"").count();
        assert_eq!(
            text.matches("rx \"XXXXXXXXXXXX\\r\\r>\"").count(),
            asked,
            "{name}"
        );
    }
}

/// A simulated vehicle whose engine control unit gives out the number above, recorded
/// through the driver. Returns the recording and the answers the driver returned.
fn recorded_from_a_simulated_vehicle() -> (String, Vec<Vec<Message>>) {
    let vin = number();
    let mut sim = Sim::new();
    sim.read_chunk = 5;
    sim.reply_delay = Duration::from_millis(3);
    sim.bus = Some(vec![Ecu::new(0x7E0, 0x7E8)
        .answer(&[0x01, 0x00], &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])
        .answer(
            &[0x09, 0x02],
            &[&[0x49, 0x02, 0x01][..], vin.as_bytes()].concat(),
        )
        .answer(
            &[0x22, 0xF1, 0x90],
            &[&[0x62, 0xF1, 0x90][..], vin.as_bytes()].concat(),
        )]);
    let tape = Tape::default();
    let link = RecordingLink::new(Box::new(SimLink::new(sim)), Box::new(tape.clone())).unwrap();
    let mut adapter = Adapter::with_link(Box::new(link)).unwrap();
    let answers = ask_the_vehicle(&mut adapter);
    drop(adapter);
    (tape.text(), answers)
}

fn ask_the_vehicle(adapter: &mut Adapter) -> Vec<Vec<Message>> {
    let engine =
        CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap();
    let request = |bytes: &[u8]| ReadRequest::new(bytes).unwrap();
    adapter.identity().unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    vec![
        adapter
            .can_request(&CanTarget::obd_functional(), &request(&[0x01, 0x00]))
            .unwrap(),
        adapter
            .can_request(&CanTarget::obd_functional(), &request(&[0x09, 0x02]))
            .unwrap(),
        adapter
            .can_request(&engine, &request(&[0x22, 0xF1, 0x90]))
            .unwrap(),
    ]
}

#[test]
fn a_recording_with_a_vehicle_in_it_replays_and_gives_the_number_back() {
    // What was recorded is what is replayed, split reads and delays included.
    let (recording, answers) = recorded_from_a_simulated_vehicle();
    let vin = number();
    assert!(answers[1][0].data.ends_with(vin.as_bytes()));
    assert!(answers[2][0].data.ends_with(vin.as_bytes()));
    let mut adapter = Adapter::with_link(Box::new(ReplayLink::new("vehicle", &recording))).unwrap();
    assert_eq!(ask_the_vehicle(&mut adapter), answers);
}

#[test]
fn the_same_recording_scrubbed_still_replays_and_the_number_is_gone() {
    let (recording, answers) = recorded_from_a_simulated_vehicle();
    let scrubbed = scrub(&recording).unwrap();
    assert_ne!(scrubbed.text, recording);
    assert!(!scrubbed.replaced.is_empty());
    let mut adapter = Adapter::with_link(Box::new(ReplayLink::new(
        "scrubbed vehicle",
        &scrubbed.text,
    )))
    .unwrap();
    assert_eq!(adapter.identity().unwrap().serial, "XXXXXXXXXXXX");
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let again = ask_the_vehicle_after_setup(&mut adapter);
    drop(adapter);
    // The supported PIDs are kept. The two answers with the number in them are as long
    // as they were, with nothing left of it.
    assert_eq!(again[0], answers[0]);
    assert_eq!(again[1][0].data, [&[0x49, 0x02][..], &[b'X'; 18]].concat());
    assert_eq!(
        again[2][0].data,
        [&[0x62, 0xF1, 0x90][..], &[b'X'; 17]].concat()
    );
    for (before, after) in answers.iter().flatten().zip(again.iter().flatten()) {
        assert_eq!((before.id, before.data.len()), (after.id, after.data.len()));
    }
}

fn ask_the_vehicle_after_setup(adapter: &mut Adapter) -> Vec<Vec<Message>> {
    let engine =
        CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap();
    let request = |bytes: &[u8]| ReadRequest::new(bytes).unwrap();
    vec![
        adapter
            .can_request(&CanTarget::obd_functional(), &request(&[0x01, 0x00]))
            .unwrap(),
        adapter
            .can_request(&CanTarget::obd_functional(), &request(&[0x09, 0x02]))
            .unwrap(),
        adapter
            .can_request(&engine, &request(&[0x22, 0xF1, 0x90]))
            .unwrap(),
    ]
}
