//! The scrubber: what it replaces, what it keeps, and what it refuses.

use super::format::{entry_line, header, Direction, Kind};
use super::replay::ReplayLink;
use super::replay_tests::{entries, Tape, FIXTURES};
use super::scrub::{vin_shaped, vin_shaped_line};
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

/// Asserts that the recording is refused because of a frame, and that the refusal names
/// the issue and quotes nothing that was read.
fn refused_for_a_frame(recording: &str, data: &str) {
    let message = refusal(recording);
    assert!(
        message.contains("Frames are not scrubbed")
            && message.contains("https://github.com/toshi38/obdkit/issues/81"),
        "{data}: {message}"
    );
    let squeezed: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        !message.contains(data) && !message.contains(&squeezed),
        "{data}: {message}"
    );
}

#[test]
fn a_recording_with_a_frame_in_it_is_refused() {
    let vin = number();
    let answer = [&[0x49, 0x02, 0x01][..], vin.as_bytes()].concat();
    let long_answer = format!(
        "7E81014{}\r7E821{}\r7E822{}",
        hex(&answer[..6]),
        hex(&answer[6..13]),
        hex(&answer[13..])
    );
    for (preset, request, frames) in [
        // Bytes after the declared length of a single frame.
        (
            "STP 33\r",
            "22F190\r",
            "7E8 03 7F 22 31 57 41 55 5A".to_string(),
        ),
        ("STP 33\r", "22F190\r", "7E8037F223157415555".to_string()),
        // A first frame whose length is shorter than what follows it.
        (
            "STP 33\r",
            "0902\r",
            format!("7E8100649020141\r7E821{}", hex(&vin.as_bytes()[..7])),
        ),
        // The 32-bit length escape of a first frame.
        (
            "STP 33\r",
            "0902\r",
            format!("7E81000000000\r7E821{}", hex(&vin.as_bytes()[..7])),
        ),
        // A long answer as a control unit sends it.
        ("STP 33\r", "0902\r", long_answer.clone()),
        // Flow control shaped frames.
        ("STP 33\r", "0100\r", "7E0300000".to_string()),
        (
            "STP 33\r",
            "0100\r",
            "7E8 30 00 00 41 42 43 44 45".to_string(),
        ),
        // An answer shaped like the supported PIDs, in answer to something else.
        (
            "STP 33\r",
            "22F190\r",
            // Put together so that the leak scanner does not take it for a number.
            ["7E80641203157", "5641AA"].concat(),
        ),
        // The supported PIDs themselves, a negative response and tester present.
        ("STP 33\r", "0100\r", "7E8064100BE3FA813AA".to_string()),
        ("STP 33\r", "22F190\r", "7E8037F227855555555".to_string()),
        ("STP 33\r", "3E00\r", "7E8027E005555555555".to_string()),
        // 29-bit, with and without the length digit, with spaces, in lower case.
        (
            "STP 34\r",
            "22F190\r",
            "18DAF110 03 7F 22 31 57 41 55 5A".to_string(),
        ),
        (
            "STP 34\r",
            "010C\r",
            "18DAF110804410C1AF8AAAAAA".to_string(),
        ),
        ("STP 33\r", "010C\r", "7E8804410C1AF8AAAAAA".to_string()),
        ("STP 33\r", "010C\r", "7e8 04 41 0c 1a f8".to_string()),
        // Without headers: data bytes only.
        ("STP 33\r", "010C\r", "41 0C 1A F8".to_string()),
        ("STP 33\r", "010C\r", "410C".to_string()),
        // With a fault after the data on the same line, and alone after a message.
        ("STP 33\r", "010C\r", "7E804410C1AF8 <RX ERROR".to_string()),
        ("STP 33\r", "010C\r", "7E804410C1AF8<DATA ERROR".to_string()),
        (
            "STP 33\r",
            "010C\r",
            "7E804410C1AF8 BUFFER FULL".to_string(),
        ),
        (
            "STP 33\r",
            "0100\r",
            "SEARCHING...\r7E8064100BE3FA813AA".to_string(),
        ),
        (
            "STP 33\r",
            "0100\r",
            "7E8064100BE3FA813AA\rNO DATA".to_string(),
        ),
        // The identifier alone.
        ("STP 33\r", "0100\r", "7E8".to_string()),
    ] {
        let reply = format!("{frames}\r\r>");
        for pieces in [vec![reply.as_str()], reply.split_inclusive('\r').collect()] {
            let mut exchanges: Vec<(char, &str)> = vec![('>', request)];
            exchanges.extend(pieces.iter().map(|piece| ('<', *piece)));
            let recording = on_a_bus(preset, &exchanges);
            for line in frames.split('\r') {
                refused_for_a_frame(&recording, line);
            }
        }
    }
}

#[test]
fn a_frame_anywhere_else_is_refused_too() {
    let frame = "7E8064100BE3FA813AA";
    let late = format!("{frame}\r");
    let unasked = format!("{frame}\r\r>");
    for recording in [
        // In answer to a command that is answered OK.
        raw(&[('>', "STPC\r"), ('<', &unasked)]),
        raw(&[('>', "ATE0\r"), ('<', "OK\r"), ('<', &unasked)]),
        // After the prompt, which makes it part of the reply before it.
        raw(&[('>', "ATE0\r"), ('<', "OK\r\r>"), ('<', &late)]),
        // Before the first command.
        raw(&[('<', &unasked), ('>', "ATI\r")]),
        // In answer to the identity commands.
        raw(&[('>', "STI\r"), ('<', &unasked)]),
        raw(&[('>', "STPRS\r"), ('<', &unasked)]),
    ] {
        refused_for_a_frame(&recording, frame);
    }
}

#[test]
fn a_request_answered_by_the_adapter_alone_passes() {
    // With no bus, all that comes back is the echo and the adapter's messages.
    for (request, reply) in [
        ("0100\r", "CAN ERROR\r\r>"),
        ("0100\r", "NO DATA\r\r>"),
        ("0100\r", "SEARCHING...\rUNABLE TO CONNECT\r\r>"),
        ("0100\r", "0100\rCAN ERROR\r\r>"),
        ("22F190\r", "BUS ERROR\r\r>"),
        ("3E00\r", "?\r\r>"),
    ] {
        let recording = on_a_bus("STP 33\r", &[('>', request), ('<', reply)]);
        let scrubbed = scrub(&recording).unwrap();
        assert!(read(&scrubbed.text).ends_with(reply), "{reply}");
        assert!(scrubbed.replaced.is_empty() && scrubbed.secrets.is_empty());
    }
}

#[test]
fn a_simulated_vehicle_is_refused_and_its_number_never_comes_out() {
    let (recording, _) = recorded_from_a_simulated_vehicle();
    let vin = number();
    assert!(read(&recording).contains(&hex(&vin.as_bytes()[..3])));
    let message = refusal(&recording);
    assert!(message.contains("issues/81"), "{message}");
    for part in [&vin[..], &hex(vin.as_bytes()), &hex(&vin.as_bytes()[..3])] {
        assert!(!message.contains(part), "{message}");
    }
}

/// A recording in which the serial number is `serial` and the exchanges in `rest`
/// follow.
fn with_serial<'a>(serial: &'a str, rest: &[(char, &'a str)]) -> String {
    let mut exchanges = vec![('>', "STSN\r"), ('<', serial)];
    exchanges.extend_from_slice(rest);
    raw(&exchanges)
}

#[test]
fn any_six_characters_of_a_serial_number_elsewhere_are_refused() {
    let serial = "110098765432\r\r>";
    for (what, recording) in [
        (
            "the last eight digits as a hardware revision",
            with_serial(
                serial,
                &[('>', "STDI\r"), ('<', "OBDLink EX r98.765.432\r\r>")],
            ),
        ),
        (
            "the first ten digits as a firmware date",
            with_serial(
                serial,
                &[('>', "STI\r"), ('<', "STN2232 v5.13.1 [1100.98.76]\r\r>")],
            ),
        ),
        (
            "spaces inserted in what was written",
            with_serial(serial, &[('>', "STFFCA 110, 098\r"), ('<', "OK\r\r>")]),
        ),
        (
            "spaces inserted in the serial number",
            with_serial(
                "1100 9876 5432\r\r>",
                &[('>', "ATSH 11009876\r"), ('<', "OK\r\r>")],
            ),
        ),
        (
            "reversed",
            with_serial(
                serial,
                &[('>', "STDI\r"), ('<', "OBDLink EX r234.567.89\r\r>")],
            ),
        ),
        (
            "as hex",
            with_serial(
                serial,
                &[('>', "STFFCA 31313030, 39383736\r"), ('<', "OK\r\r>")],
            ),
        ),
        (
            "half of it",
            with_serial(
                serial,
                &[('>', "STDI\r"), ('<', "OBDLink EX r110.098\r\r>")],
            ),
        ),
        (
            "split across two reads with a write between them",
            with_serial(
                serial,
                &[
                    ('>', "STIX\r"),
                    ('<', "STN2232 v5.13.1 [2026.11.00]\r\r>"),
                    ('>', "ATRV\r"),
                    ('<', "98.76V\r\r>"),
                ],
            ),
        ),
        (
            "in lower case",
            with_serial(
                "ABCDEF123\r\r>",
                &[('>', "ATSH abcdef12\r"), ('<', "OK\r\r>")],
            ),
        ),
        (
            "a short value whole",
            with_serial(
                "A1B2\r\r>",
                &[('>', "STDI\r"), ('<', "OBDLink A1B2 r1\r\r>")],
            ),
        ),
    ] {
        let message = refusal(&recording);
        assert!(
            message.contains("part of a value that was replaced occurs somewhere else"),
            "{what}: {message}"
        );
        assert!(!message.contains("1100"), "{what}: {message}");
    }
    // Five characters of it are not enough.
    let recording = with_serial(
        serial,
        &[('>', "STDI\r"), ('<', "OBDLink EX r1.100.9\r\r>")],
    );
    let scrubbed = scrub(&recording).unwrap();
    assert_eq!(scrubbed.secrets, ["110098765432"]);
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
        ("ATI\r", "ELM327 v110098765432\r\r>"),
        ("ATI\r", "ELM327 v1.4bc\r\r>"),
        ("ATI\r", "OBDII to RS232 Interpreter\r\r>"),
        ("STI\r", "STN2232 v5.13.1 110098765432\r\r>"),
        ("STI\r", "STN110098765432 v5\r\r>"),
        // A version of more than four groups, or a group of more than three digits.
        ("STI\r", "STN2232 v110098765432\r\r>"),
        ("STI\r", "STN2232 v1.1.0.0.9\r\r>"),
        ("STI\r", "STN2232 v5.1300\r\r>"),
        // A date that is not dddd.dd.dd.
        ("STIX\r", "STN2232 v5.13.1 [110098765432]\r\r>"),
        ("STIX\r", "STN2232 v5.13.1 [1100987654]\r\r>"),
        ("STIX\r", "STN2232 v5.13.1 [11.0098.76]\r\r>"),
        ("STDI\r", "OBDLink EX 110098765432 r2.7.1\r\r>"),
        // A word of the device name without a letter in it.
        ("STDI\r", "OBDLink 11009876 r2.7.1\r\r>"),
        ("STDI\r", "OBDLink EX r1100.98\r\r>"),
        ("STDI\r", "OBDLink EX\r\r>"),
        ("ATRV\r", "12.6V 7\r\r>"),
        ("ATRV\r", voltage_and_more.as_str()),
        ("ATRV\r", "110098765432V\r\r>"),
        // Only the protocol names on the list pass.
        ("STPRS\r", "hs can\r\r>"),
        ("STPRS\r", "HS CAN (ISO 15765, 500K/11B) 110098765432\r\r>"),
        ("STPRS\r", "HS CAN (ISO 15765, 1100987654/11B)\r\r>"),
        ("STPRS\r", "110098765432\r\r>"),
        ("STPRS\r", name.as_str()),
        ("STPRS\r", "7E8064100BE3FA813\r\r>"),
        ("0100\r", "OK\r\r>"),
        ("0100\r", "7E8064100BE3FA813 and more\r\r>"),
    ] {
        let recording = on_a_bus("STP 33\r", &[('>', command), ('<', reply)]);
        let message = refusal(&recording);
        assert!(
            message.starts_with("not scrubbed: line 8: ")
                && (message.contains("of a kind the scrubber does not know")
                    || message.contains("issues/81")),
            "{command} {reply}: {message}"
        );
        assert!(
            !message.contains("1100") && !message.contains(&vin),
            "{message}"
        );
    }
}

#[test]
fn the_identity_replies_pass_in_the_forms_they_are_known_to_have() {
    for (command, reply) in [
        ("ATI\r", "ELM327 v1.4b"),
        ("ATI\r", "ELM327 v2.1"),
        ("STI\r", "STN2232 v5.13.1"),
        ("STI\r", "STN1110 v4.0"),
        ("STIX\r", "STN2232 v5.13.1 [2026.07.08]"),
        ("STDI\r", "OBDLink EX r2.7.1"),
        ("STDI\r", "STN2232 r2"),
        ("ATRV\r", "12.6V"),
        ("ATRV\r", "0.0V"),
        ("STPRS\r", "HS CAN (ISO 15765, 500K/11B)"),
        ("STPRS\r", "HS CAN (ISO 15765, 500K/29B)"),
        ("STPRS\r", "HS CAN (ISO 15765, 250K/29B)"),
        ("STPRS\r", "ISO 15765, 11-bit Tx, 125kbps, DLC=8"),
        ("STPRS\r", "SAE J1850 PWM"),
    ] {
        let full = format!("{reply}\r\r>");
        let result = scrub(&raw(&[('>', command), ('<', &full)]));
        assert!(result.is_ok(), "{command} {reply}: {result:?}");
    }
}

#[test]
fn what_arrives_unasked_or_is_not_text_is_refused() {
    // Before the first command.
    assert!(refusal(&raw(&[('<', "OBDLink\r\r>"), ('>', "ATI\r")]))
        .contains("line 3: what arrived before the first command has a line of a kind"));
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
    let late = raw(&[('>', "ATE0\r"), ('<', "OK\r\r>"), ('<', "FINE\r")]);
    assert!(refusal(&late)
        .contains("the reply to `ATE0` has a line of a kind the scrubber does not know"));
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
    // No reply the scrubber passes has the shape, so this last check is tried on text.
    let text = format!("obdkit-stn recording 1 scrubbed\n0.1 rx \"{}\"\n", number());
    assert_eq!(vin_shaped_line(&text), Some(2));
    assert_eq!(vin_shaped_line("obdkit-stn recording 1 scrubbed\n"), None);
    assert_eq!(
        vin_shaped_line(&format!("x\ny\n0.1 rx \"{}\"", seven_byte_frame())),
        Some(3)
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
        // The serial number is asked for only in `info`, and its reply is only ever X,
        // in however many reads it came. No other X stands in what was read.
        let written: Vec<u8> = entries(text)
            .into_iter()
            .filter(|(_, way, _)| *way == Direction::Written)
            .flat_map(|(_, _, bytes)| bytes)
            .collect();
        let asked = String::from_utf8(written)
            .unwrap()
            .matches("STSN\r")
            .count();
        let after = read(text);
        assert_eq!(after.matches(">XXXXXXXXXXXX\r\r>").count(), asked, "{name}");
        assert_eq!(after.matches("XXXX").count(), 3 * asked, "{name}");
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
