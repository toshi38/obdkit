//! `obdkit raw-read`: the frames of an answer joined into one message, what the message
//! holds, what of it is masked on every output, and every answer that is refused.
//!
//! Every answer here is made up. The layouts are the ones `docs/raw-can.md`, section 5,
//! cites.

use super::session_log::TempDir;
use super::*;
use crate::args::{self, Command};
use crate::fake::RawScript;
use crate::rawread::{Read, Sanctions, What};

/// The identifier every request of the framing goes to.
const REQUEST_ID: u32 = 0x000F_FFFE;
/// The identifier the unit of the examples answers from.
const ANSWERS: u32 = 0x0120_0021;
/// The unit of the examples.
const UNIT: u8 = 0x50;
/// What a control unit answers to `01 00`.
const SUPPORTED: [u8; 6] = [0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13];

/// An identification block: two part numbers, made up.
const IDENTIFICATION: [u8; 17] = [
    0xF9, 0xF0, 0x00, 0x12, 0x34, 0x56, 0x78, b' ', b' ', b'A', 0x87, 0x65, 0x43, 0x21, b' ', b'A',
    b'B',
];
/// A list of two trouble codes with its end, and bytes behind the end.
const CODES: [u8; 10] = [0xEE, 0x1B, 0xE0, 0x03, 0x0C, 0x15, 0x00, 0x00, 0xFF, 0xFF];
/// One trouble code with the status byte a public capture shows.
const CODE_WITH_STATUS: [u8; 5] = [0xEE, 0x31, 0xE0, 0x03, 0x11];

/// An identity block: a length byte and text that must never be printed.
fn identity() -> Vec<u8> {
    let mut block = vec![0xF9, 0xFB, 0x1F];
    block.extend(b"ZZZFAKEFAKEFAKEZZ\r\nSECRETTEXT");
    block
}

/// A software part number block of two records.
fn part_numbers() -> Vec<u8> {
    let mut block = vec![0xF9, 0xF5];
    block.extend([0x00, 0x30, 0x11, 0x22, 0x33, b' ', b'A', b'A']);
    block.extend([0x00, 0x00, 0xC0, 0x00]);
    block.extend([0x00, 0x30, 0x44, 0x55, 0x66, b' ', b'A', b'C']);
    block.extend([0x00, 0x00, 0x40, 0x00]);
    block
}

/// A configuration block of forty bytes, each of which would show if it were printed.
fn configuration() -> Vec<u8> {
    let mut block = vec![0xF9, 0xFC];
    block.extend((0..40u8).map(|at| 0x80 + at));
    block
}

/// The SHA-256 digest of the forty bytes of [`configuration`], worked out outside this
/// crate.
const CONFIGURATION_DIGEST: &str =
    "410e1925d90a2fa4d7b4d57effe97c579e035009c89ed4ca41e992d296d73135";

/// The request frame of a read: the marker for three bytes, the unit, the service and
/// one parameter.
fn request(service: u8, parameter: u8) -> [u8; 8] {
    [0xCB, UNIT, service, parameter, 0, 0, 0, 0]
}

/// The frames of a message from `unit`, cut as the public description cuts one: the
/// unit address and the message in chunks of seven bytes, each behind a format byte.
/// One chunk: `C8` plus its length. Several: `8F` for the first, `08` plus the frame
/// number less one, modulo eight, for those between, `48` plus its length for the last.
fn cut(unit: u8, message: &[u8]) -> Vec<Vec<u8>> {
    let mut bytes = vec![unit];
    bytes.extend_from_slice(message);
    let chunks: Vec<&[u8]> = bytes.chunks(7).collect();
    let last = chunks.len();
    chunks
        .iter()
        .enumerate()
        .map(|(index, chunk)| {
            let format = if last == 1 {
                0xC8 + chunk.len() as u8
            } else if index == 0 {
                0x8F
            } else if index + 1 == last {
                0x48 + chunk.len() as u8
            } else {
                0x08 + (index % 8) as u8
            };
            let mut frame = vec![format];
            frame.extend_from_slice(chunk);
            frame.resize(8, 0x00);
            frame
        })
        .collect()
}

/// `script`, with `frame` answered by `frames` from the unit's identifier.
fn answering(script: RawScript, frame: &[u8], frames: &[Vec<u8>]) -> RawScript {
    let answers: Vec<(u32, &[u8])> = frames.iter().map(|data| (ANSWERS, &data[..])).collect();
    script.on(frame, &answers)
}

/// A sanctions file whose entry names, for one unit, everything the framing reads.
fn sanctions() -> String {
    format!(
        r#"{{
  "format": "obdkit-sanctions",
  "version": 1,
  "entries": [
    {{
      "name": "central",
      "vehicle": {{ "vin": "{vin}" }},
      "raw_protocol": "raw-hs-500-29bit",
      "framing": "volvo-p1",
      "units": [
        {{ "address": "50", "answers_from": "01200021",
          "blocks": ["F0", "F5", "FB", "FC"],
          "identifiers": [ {{ "from": "0100", "to": "01FF" }} ],
          "trouble_codes": true, "trouble_codes_with_status": true }}
      ]
    }},
    {{
      "name": "list-only",
      "vehicle": {{ "vin": "{vin}" }},
      "raw_protocol": "raw-hs-500-29bit",
      "framing": "volvo-p1",
      "units": [
        {{ "address": "50", "answers_from": "01200021", "trouble_codes": true }}
      ]
    }}
  ]
}}"#,
        vin = std::str::from_utf8(FAKE_VIN).unwrap()
    )
}

fn with_file(name: &str) -> (TempDir, String) {
    let directory = TempDir::new(name);
    let file = directory.path().join("sanctions.json");
    std::fs::write(&file, sanctions()).unwrap();
    let file = file.display().to_string();
    (directory, file)
}

/// The vehicle of the entries, which gives their identification number.
fn identified() -> Fake {
    Fake::new()
        .on(functional(), &[0x09, 0x00], &[(0x7E8, &FOUR_TYPES)])
        .on(
            functional(),
            &[0x09, 0x02],
            &[(0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0))],
        )
}

/// The same, with `01 00` answered after the session.
fn identified_and_proving() -> Fake {
    identified().on(functional(), &[0x01, 0x00], &[(0x7E8, &SUPPORTED)])
}

fn words<'w>(file: &'w str, entry: &'w str, reads: &[&'w str], more: &[&'w str]) -> Vec<&'w str> {
    ["raw-read", entry]
        .into_iter()
        .chain(reads.iter().copied())
        .chain(["--sanctions", file, "--interval", "0"])
        .chain(HS)
        .chain(more.iter().copied())
        .collect()
}

/// The six reads of a central module, in the order of `docs/first-vehicle.md`.
const SEQUENCE: [&str; 6] = [
    "50:block:F0",
    "50:block:FB",
    "50:block:F5",
    "50:trouble-codes",
    "50:trouble-codes-with-status",
    "50:block:FC",
];

/// A session in which every read of [`SEQUENCE`] is answered whole.
fn the_sequence_answered() -> RawScript {
    let mut script = RawScript::entered();
    for (frame, answer) in [
        (request(0xB9, 0xF0), IDENTIFICATION.to_vec()),
        (request(0xB9, 0xFB), identity()),
        (request(0xB9, 0xF5), part_numbers()),
        (request(0xAE, 0x1B), CODES.to_vec()),
        (request(0xAE, 0x31), CODE_WITH_STATUS.to_vec()),
        (request(0xB9, 0xFC), configuration()),
    ] {
        script = answering(script, &frame, &cut(UNIT, &answer));
    }
    script
}

/// Nothing that identifies the vehicle or a unit, and nothing of the configuration, is
/// in `text`: not as characters and not as hex digits.
fn nothing_identifying_in(text: &str) {
    for needle in [
        // The vehicle identification number behind its first three characters, and
        // the text of the identity block.
        "FAKE",
        "46 41 4B 45",
        "SECRET",
        "53 45 43 52",
        // The part numbers, as digits and as bytes.
        "0012345678",
        "87654321",
        "12 34 56 78",
        "87 65 43 21",
        "0030112233",
        "0030445566",
        "30 11 22 33",
        // The configuration block.
        "80 81 82",
        "A5 A6 A7",
        // Frames as they were heard.
        "8F 50 F9",
    ] {
        assert!(!text.contains(needle), "`{needle}` in {text}");
    }
}

#[test]
fn the_digest_in_these_tests_is_the_one_of_the_configuration_bytes() {
    // The constant above is held against the tool's own digest once, so that the
    // tests below compare text with text.
    assert_eq!(
        crate::digest::sha256_hex(&configuration()[2..]),
        CONFIGURATION_DIGEST
    );
}

#[test]
fn the_two_reads_added_to_the_read_list_are_named_like_the_others() {
    let parse = |words: &[&str]| args::parse(words.iter().map(OsString::from));
    let invocation = parse(&with(
        &[
            "raw-read",
            "central",
            "50:trouble-codes-with-status",
            "50:block:F0",
        ],
        &HS,
    ))
    .unwrap();
    let Command::RawRead { reads, .. } = invocation.command else {
        panic!("not a raw read");
    };
    assert_eq!(
        reads,
        [
            Read {
                unit: 0x50,
                what: What::TroubleCodesWithStatus
            },
            Read {
                unit: 0x50,
                what: What::Block(0xF0)
            },
        ]
    );
    // Nothing is taken behind the name: no code, no mask.
    for bad in [
        "50:trouble-codes-with-status:E003",
        "50:trouble-codes-with-status:",
        "50:trouble-codes-with",
        "50:trouble-codes:31",
    ] {
        let error = parse(&with(&["raw-read", "central", bad], &HS)).unwrap_err();
        assert!(error.message.contains("is not a read"), "{bad}");
    }

    // The frames, and a sanction that names these two reads and nothing else of the
    // entry.
    let (_directory, file) = with_file("answers-named");
    let script = answering(
        answering(
            RawScript::entered(),
            &request(0xAE, 0x31),
            &cut(UNIT, &CODE_WITH_STATUS),
        ),
        &request(0xB9, 0xF0),
        &cut(UNIT, &IDENTIFICATION),
    );
    let outcome = obdkit(
        &words(
            &file,
            "central",
            &["50:trouble-codes-with-status", "50:block:F0"],
            &[],
        ),
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.raw_sent,
        [
            (REQUEST_ID, vec![0xCB, 0x50, 0xAE, 0x31, 0, 0, 0, 0]),
            (REQUEST_ID, vec![0xCB, 0x50, 0xB9, 0xF0, 0, 0, 0, 0]),
        ]
    );
    for announced in [
        "raw frame `CB 50 AE 31 00 00 00 00` to 000FFFFE (unit 50, the trouble codes with \
         their status); answers are taken from 01200021",
        "raw frame `CB 50 B9 F0 00 00 00 00` to 000FFFFE (unit 50, block F0); answers are \
         taken from 01200021",
    ] {
        assert!(
            outcome.at(announced) < outcome.at("request 7DF [09, 00]"),
            "{announced}"
        );
    }
    let by_hand = RawSanction::new(obdkit_stn::RawProtocol::HsCan500Kbps29Bit)
        .reads(
            obdkit_stn::Framing::VolvoP1.request_id(),
            obdkit_stn::Framing::VolvoP1,
            &[obdkit_stn::UnitReads::of(0x50)
                .trouble_codes_with_status()
                .block(0xF0)],
        )
        .unwrap()
        .answers_from(obdkit_stn::IdFilter::exactly(
            CanId::extended(ANSWERS).unwrap(),
        ))
        .unwrap();
    assert_eq!(outcome.sanctions, [format!("{by_hand:?}")]);
}

#[test]
fn the_trouble_codes_with_their_status_are_named_on_their_own_in_the_file() {
    // An entry that names the list does not name the read with the status, and a block
    // on the read list is read only where the entry names it.
    let (_directory, file) = with_file("answers-not-named");
    for (read, said) in [
        (
            "50:trouble-codes-with-status",
            "does not name this read: unit 50, the trouble codes with their status",
        ),
        ("50:block:F0", "does not name this read: unit 50, block F0"),
    ] {
        let outcome = obdkit(&words(&file, "list-only", &[read], &[]), Fake::new());
        assert_eq!(outcome.code, 1);
        assert!(outcome.stderr.contains(said), "{}", outcome.stderr);
        assert!(outcome
            .stderr
            .contains("Nothing was opened and nothing was sent"));
        assert!(!outcome.stderr.contains("stop:"));
        assert_eq!(outcome.opened, None);
    }
    // The field is true or false, and nothing else. Left out, it is false.
    let text = sanctions();
    assert!(Sanctions::from_json(&text).is_ok());
    for (value, said) in [
        ("\"yes\"", "`trouble_codes_with_status` of unit 50"),
        ("1", "`trouble_codes_with_status` of unit 50"),
        ("[\"31\"]", "`trouble_codes_with_status` of unit 50"),
        ("null", "`trouble_codes_with_status` of unit 50"),
    ] {
        let changed = text.replace(
            "\"trouble_codes_with_status\": true",
            &format!("\"trouble_codes_with_status\": {value}"),
        );
        assert_ne!(changed, text);
        let error = Sanctions::from_json(&changed).unwrap_err();
        assert!(
            error.contains(said) && error.contains("is not true or false"),
            "{error}"
        );
    }
    // Blocks the framing does not read cannot be named, the serial number among them.
    for block in ["F8", "F2", "F1", "01", "02"] {
        let changed = text.replace(
            "[\"F0\", \"F5\", \"FB\", \"FC\"]",
            &format!("[\"F0\", \"{block}\"]"),
        );
        let error = Sanctions::from_json(&changed).unwrap_err();
        assert!(
            error.contains(&format!(
                "block {block} is not on the read list of the framing"
            )),
            "{error}"
        );
    }
}

#[test]
fn the_read_only_sequence_of_a_central_module_is_joined_and_decoded() {
    let (_directory, file) = with_file("answers-sequence");
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--prove-read-path"]),
        identified_and_proving().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 0, "{}\n{}", outcome.stdout, outcome.stderr);
    assert_eq!(outcome.raw_sent.len(), 6);
    let expected = format!(
        "Unit 50, block F0: `CB 50 B9 F0 00 00 00 00` to 000FFFFE\n\
         \x20 3 frames from 01200021, of 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block F0\n\
         \x20 Joined: one message of 17 bytes from 3 frames\n\
         \x20 Part number: ********** ***\n\
         \x20 Diagnostic part number: ******** ***\n\
         Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n\
         \x20 5 frames from 01200021, of 8, 8, 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block FB\n\
         \x20 Joined: one message of 32 bytes from 5 frames\n\
         \x20 Identity block: 30 bytes behind the block number. Nothing of it is decoded or \
         shown: the public descriptions put a vehicle identification number in it\n\
         Unit 50, block F5: `CB 50 B9 F5 00 00 00 00` to 000FFFFE\n\
         \x20 4 frames from 01200021, of 8, 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block F5\n\
         \x20 Joined: one message of 26 bytes from 4 frames\n\
         \x20 Software part numbers: 2 records\n\
         \x20   ********** ***\n\
         \x20   ********** ***\n\
         Unit 50, the trouble codes: `CB 50 AE 1B 00 00 00 00` to 000FFFFE\n\
         \x20 2 frames from 01200021, of 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, EE (service AE plus 40)\n\
         \x20 Joined: one message of 10 bytes from 2 frames\n\
         \x20 Trouble codes: E003, 0C15\n\
         \x20 2 bytes follow the end of the list. No public description says what they are\n\
         Unit 50, the trouble codes with their status: `CB 50 AE 31 00 00 00 00` to 000FFFFE\n\
         \x20 1 frame from 01200021, of 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, EE (service AE plus 40)\n\
         \x20 Joined: one message of 5 bytes from 1 frame\n\
         \x20 Trouble code E003, status 11 (bits 0001 0001). 11 is the value one public \
         capture shows, with a code it calls confirmed. What its bits mean is not confirmed\n\
         Unit 50, block FC: `CB 50 B9 FC 00 00 00 00` to 000FFFFE\n\
         \x20 7 frames from 01200021, of 8, 8, 8, 8, 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block FC\n\
         \x20 Joined: one message of 42 bytes from 7 frames\n\
         \x20 Configuration block: 40 bytes behind the block number, SHA-256 \
         {CONFIGURATION_DIGEST}. No meaning is given to its bytes\n\
         Session closed: the adapter is back on hs-can-500\n\
         Read path check: `01 00` to 7DF was answered by 7E8; framing proven\n"
    );
    assert!(
        outcome.stdout.ends_with(&expected),
        "{}\n----\n{expected}",
        outcome.stdout
    );
    nothing_identifying_in(&outcome.stdout);
    nothing_identifying_in(&outcome.stderr);
    assert!(outcome.stderr.contains("note: identifiers are masked"));
    assert!(!outcome.stderr.contains("stop:"));
}

#[test]
fn the_sequence_in_json_has_each_message_and_what_it_holds() {
    let (_directory, file) = with_file("answers-json");
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--json"]),
        identified().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    nothing_identifying_in(&outcome.stdout);
    let report = outcome.json();
    assert_eq!(report["identifiers_masked"], true);
    let reads = report["reads"].as_array().unwrap();
    let decoded: Vec<&Json> = reads.iter().map(|read| &read["decoded"]).collect();
    assert_eq!(
        decoded,
        [
            &json!({
                "kind": "identification",
                "part_number": "**********",
                "revision": "***",
                "diagnostic_part_number": "********",
                "diagnostic_revision": "***",
            }),
            &json!({ "kind": "identity", "bytes": 30 }),
            &json!({
                "kind": "software_part_numbers",
                "records": [
                    { "part_number": "**********", "revision": "***" },
                    { "part_number": "**********", "revision": "***" },
                ],
            }),
            &json!({
                "kind": "trouble_codes",
                "codes": ["E003", "0C15"],
                "bytes_after_the_end": 2,
            }),
            &json!({
                "kind": "trouble_code_with_status",
                "code": "E003",
                "status": "11",
                "status_bits": "00010001",
                "status_note": "11 is the value one public capture shows, with a code it \
                                calls confirmed. What its bits mean is not confirmed",
            }),
            &json!({
                "kind": "configuration",
                "bytes": 40,
                "sha256": CONFIGURATION_DIGEST,
            }),
        ]
    );
    let messages: Vec<&Json> = reads.iter().map(|read| &read["message"]).collect();
    assert_eq!(
        messages,
        [
            &json!({ "joined": true, "bytes": 17 }),
            &json!({ "joined": true, "bytes": 32 }),
            &json!({ "joined": true, "bytes": 26 }),
            &json!({ "joined": true, "bytes": 10 }),
            &json!({ "joined": true, "bytes": 5 }),
            &json!({ "joined": true, "bytes": 42 }),
        ]
    );
    assert_eq!(reads[4]["trouble_codes_with_status"], true);
    assert_eq!(reads[3]["trouble_codes"], true);
    for read in reads {
        assert!(read.get("frame_data").is_none(), "{read}");
        assert!(read.get("not_decoded").is_none(), "{read}");
        assert_eq!(read["answered_in_form"], true);
    }
}

/// The text of the one session log file under `directory`.
fn log_text(directory: &TempDir) -> String {
    std::fs::read_to_string(
        std::fs::read_dir(directory.path().join("sessions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap()
}

#[test]
fn part_numbers_and_block_contents_are_masked_on_every_output_unless_asked() {
    for json in [false, true] {
        let more: &[&str] = if json { &["--json"] } else { &[] };
        let (directory, file) = with_file(&format!("answers-masked-{json}"));
        let outcome = obdkit_in(
            &words(&file, "central", &SEQUENCE, more),
            identified().raw(the_sequence_answered()),
            &directory.env(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.stderr);
        let log = log_text(&directory);
        for text in [&outcome.stdout, &outcome.stderr, &log] {
            nothing_identifying_in(text);
        }
        // Trouble codes are not identifiers, and the digest says nothing of a byte.
        for text in [&outcome.stdout, &log] {
            assert!(text.contains("E003") && text.contains("0C15"), "{text}");
            assert!(text.contains(CONFIGURATION_DIGEST), "{text}");
        }
        assert!(outcome.stderr.contains("note: identifiers are masked"));
        // The log says of each read that it was read whole, and has the text standard
        // output has.
        let events = directory.events();
        let exchanges: Vec<&Json> = events
            .iter()
            .filter(|event| event["event"] == "raw-exchange")
            .collect();
        assert_eq!(exchanges.len(), 6);
        for exchange in &exchanges {
            assert_eq!(exchange["in_form"], true);
            assert_eq!(exchange["read_whole"], true);
        }
        assert!(exchanges[0]["text"]
            .as_str()
            .unwrap()
            .ends_with("  Part number: ********** ***\n  Diagnostic part number: ******** ***"));
        assert!(exchanges[3]["text"]
            .as_str()
            .unwrap()
            .contains("  Trouble codes: E003, 0C15\n"));
    }

    // Asked for, everything is there: on standard output, in JSON and in the log.
    let (directory, file) = with_file("answers-shown");
    let outcome = obdkit_in(
        &words(&file, "central", &SEQUENCE, &["--show-identifiers"]),
        identified().raw(the_sequence_answered()),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    let logged = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(log_text(&directory).contains("0012345678"));
    for text in [&outcome.stdout, &logged] {
        for shown in [
            "  Part number: 0012345678   A\n",
            "  Diagnostic part number: 87654321  AB\n",
            "    0030112233  AA, then 00 00 C0 00\n",
            "    0030445566  AC, then 00 00 40 00\n",
            // The unjoined frames, and the message they make.
            "    01200021: 8F 50 F9 F0 00 12 34 56\n",
            "    01200021: 09 78 20 20 41 87 65 43\n",
            "    01200021: 4C 21 20 41 42 00 00 00\n",
            "  Joined: one message of 17 bytes from 3 frames\n    F9 F0 00 12 34 56 78 20 20 41 \
             87 65 43 21 20 41 42\n",
            "    F9 FC 80 81 82 83",
            "    EE 31 E0 03 11\n",
        ] {
            assert!(text.contains(shown), "{shown}\n{text}");
        }
    }
    assert!(outcome
        .stderr
        .contains("note: identifiers are printed in full"));
    // The identity block is not decoded even then: its bytes are there as bytes.
    assert!(outcome
        .stdout
        .contains("Identity block: 30 bytes behind the block number."));

    let (_directory, file) = with_file("answers-shown-json");
    let outcome = obdkit(
        &words(
            &file,
            "central",
            &SEQUENCE,
            &["--show-identifiers", "--json"],
        ),
        identified().raw(the_sequence_answered()),
    );
    let report = outcome.json();
    assert_eq!(report["identifiers_masked"], false);
    assert_eq!(
        report["reads"][0]["decoded"],
        json!({
            "kind": "identification",
            "part_number": "0012345678",
            "revision": "  A",
            "diagnostic_part_number": "87654321",
            "diagnostic_revision": " AB",
        })
    );
    assert_eq!(
        report["reads"][0]["message"],
        json!({
            "joined": true,
            "bytes": 17,
            "data": "F9 F0 00 12 34 56 78 20 20 41 87 65 43 21 20 41 42",
        })
    );
    assert_eq!(
        report["reads"][2]["decoded"]["records"][1],
        json!({ "part_number": "0030445566", "revision": " AC", "then": "00 00 40 00" })
    );
    assert_eq!(
        report["reads"][0]["frame_data"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn the_data_of_an_identifier_is_printed_as_bytes_with_text_masked() {
    let (_directory, file) = with_file("answers-identifier");
    let read = [0xCD, 0x50, 0xA6, 0x01, 0xA0, 0x01, 0, 0];
    let other = [0xCD, 0x50, 0xA6, 0x01, 0xA1, 0x01, 0, 0];
    let mut text = vec![0xE6, 0x01, 0xA1, 0x02];
    text.extend(b"SECRETTEXT");
    let script = answering(
        answering(
            RawScript::entered(),
            &read,
            &cut(UNIT, &[0xE6, 0x01, 0xA0, 0x03, 0xF2]),
        ),
        &other,
        &cut(UNIT, &text),
    );
    let outcome = obdkit(
        &words(
            &file,
            "central",
            &["50:identifier:01A0", "50:identifier:01A1"],
            &[],
        ),
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome
            .stdout
            .contains("  Joined: one message of 5 bytes from 1 frame\n  Data: 2 bytes: 03 F2\n"),
        "{}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains(
            "  Joined: one message of 14 bytes from 3 frames\n  Data: 11 bytes: 02 ** ** ** ** \
             ** ** ** ** ** **\n"
        ),
        "{}",
        outcome.stdout
    );
    nothing_identifying_in(&outcome.stdout);
}

/// What a session gives for one read whose answer is `frames`, with another read
/// behind it and the request afterwards asked for.
fn after_answer(name: &str, first: &str, frames: &[Vec<u8>], json: bool) -> Outcome {
    let (_directory, file) = with_file(name);
    let frame = match first {
        "50:block:FC" => request(0xB9, 0xFC),
        "50:block:F0" => request(0xB9, 0xF0),
        "50:block:F5" => request(0xB9, 0xF5),
        "50:trouble-codes" => request(0xAE, 0x1B),
        "50:trouble-codes-with-status" => request(0xAE, 0x31),
        other => panic!("{other}"),
    };
    let script = answering(RawScript::entered(), &frame, frames);
    let mut more = vec!["--prove-read-path"];
    if json {
        more.push("--json");
    }
    obdkit(
        &words(&file, "central", &[first, "50:block:FB"], &more),
        identified_and_proving().raw(script),
    )
}

#[test]
fn an_answer_that_is_not_one_whole_message_is_refused_and_ends_the_reads() {
    let whole = cut(UNIT, &configuration());
    assert_eq!(whole.len(), 7);
    let without = |at: usize| {
        let mut frames = whole.clone();
        frames.remove(at);
        frames
    };
    let twice = |at: usize| {
        let mut frames = whole.clone();
        frames.insert(at, whole[at].clone());
        frames
    };
    let mut swapped = whole.clone();
    swapped.swap(2, 3);
    let mut short = whole.clone();
    short[3].truncate(5);
    let mut counts_nothing = whole.clone();
    counts_nothing[6][0] = 0x48;
    let mut second_start = whole.clone();
    second_start.insert(3, vec![0xCB, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]);
    let mut behind_the_end = whole.clone();
    behind_the_end.push(vec![0xCB, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]);
    let cases: Vec<(&str, Vec<Vec<u8>>, &str)> = vec![
        (
            "missing",
            without(3),
            "frame 4 carries the counter 4 where 3 is next: a frame is missing, repeated or \
             out of order",
        ),
        (
            "repeated",
            twice(2),
            "frame 4 carries the counter 2 where 3 is next: a frame is missing, repeated or \
             out of order",
        ),
        (
            "swapped",
            swapped,
            "frame 3 carries the counter 3 where 2 is next: a frame is missing, repeated or \
             out of order",
        ),
        (
            "cut-off",
            whole[..4].to_vec(),
            "the message was started and not ended within the 4 frames heard. The response \
             window ended before the last frame of the answer was heard: the answer was cut \
             off. Whether the window is long enough for this answer, and whether the adapter \
             passes on every frame of an answer, is not confirmed (#116)",
        ),
        (
            "first-only",
            whole[..1].to_vec(),
            "the message was started and not ended within the 1 frames heard. The response \
             window ended",
        ),
        (
            "first-twice",
            twice(0),
            "frame 2 starts a message while the one before it has not ended: two messages \
             are mixed, or the end of the first is missing",
        ),
        (
            "second-start",
            second_start,
            "frame 4 starts a message while the one before it has not ended",
        ),
        (
            "behind-the-end",
            behind_the_end,
            "the message ends with frame 7, and 8 frames were heard",
        ),
        (
            "short",
            short,
            "frame 4 has 5 bytes where its place in the message needs 8",
        ),
        (
            "counts-nothing",
            counts_nothing,
            "frame 7 starts with 48, which counts fewer bytes than a frame of its kind holds",
        ),
    ];
    for (name, frames, why) in cases {
        let outcome = after_answer(
            &format!("answers-join-{name}"),
            "50:block:FC",
            &frames,
            false,
        );
        assert_eq!(outcome.code, 1, "{name}");
        // The frame went out as written, and that is still said.
        assert!(
            outcome
                .stdout
                .contains("Answered by the addressed unit in the framing's form: yes."),
            "{name}: {}",
            outcome.stdout
        );
        let said =
            format!("  Not joined: the frames are not one whole message of the framing: {why}");
        assert!(
            outcome.stdout.contains(&said),
            "{name}: {said}\n{}",
            outcome.stdout
        );
        // Nothing of the answer is used: no length, no digest.
        assert!(!outcome.stdout.contains("Joined:"), "{name}");
        assert!(!outcome.stdout.contains("SHA-256"), "{name}");
        assert!(!outcome.stdout.contains("Configuration block"), "{name}");
        // Nothing is sent behind an answer that may still be on its way.
        assert_eq!(outcome.raw_sent.len(), 1, "{name}");
        assert!(
            outcome.stdout.contains(
                "Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n  not sent: the \
                 answer to an earlier read of the session was not one whole message, and \
                 nothing is sent behind it\n"
            ),
            "{name}: {}",
            outcome.stdout
        );
        // The session is left, and the read path is shown to be back: the procedure
        // has not stopped.
        assert!(
            outcome.stdout.ends_with(
                "Session closed: the adapter is back on hs-can-500\n\
                 Read path check: `01 00` to 7DF was answered by 7E8; framing proven\n"
            ),
            "{name}: {}",
            outcome.stdout
        );
        assert!(
            outcome.stderr.contains(&format!(
                "error: the answer to the raw read of unit 50, block FC was not put \
                 together: the frames are not one whole message of the framing: {why}"
            )),
            "{name}: {}",
            outcome.stderr
        );
        assert!(
            outcome
                .stderr
                .contains("No part of it is used, and the session sent nothing after it."),
            "{name}"
        );
        assert!(
            !outcome.stderr.contains("stop:"),
            "{name}: {}",
            outcome.stderr
        );
        nothing_identifying_in(&outcome.stdout);
        nothing_identifying_in(&outcome.stderr);

        let outcome = after_answer(
            &format!("answers-join-json-{name}"),
            "50:block:FC",
            &frames,
            true,
        );
        assert_eq!(outcome.code, 1, "{name}");
        let report = outcome.json();
        let read = &report["reads"][0];
        assert_eq!(read["answered_in_form"], true, "{name}");
        assert_eq!(read["message"]["joined"], false, "{name}");
        assert!(
            read["message"]["not_joined"]
                .as_str()
                .unwrap()
                .contains(why),
            "{name}: {read}"
        );
        assert!(read.get("decoded").is_none() && read.get("not_decoded").is_none());
        assert_eq!(report["reads"][1]["sent"], false, "{name}");
        assert_eq!(report["read_path_check"]["framing_proven"], true, "{name}");
        nothing_identifying_in(&outcome.stdout);
    }
}

#[test]
fn frames_of_another_unit_or_identifier_are_not_the_answer_and_stop_the_procedure() {
    // Frames from two identifiers in one window, and a message that names another unit
    // as its sender: neither is the addressed unit's answer in the framing's form, so
    // these stop the procedure, and nothing of them is joined.
    let whole = cut(UNIT, &configuration());
    let from_another_unit = cut(0x51, &configuration());
    let (_directory, file) = with_file("answers-two-units");
    let mixed: Vec<(u32, &[u8])> = vec![
        (ANSWERS, &whole[0][..]),
        (0x0120_0005, &from_another_unit[1][..]),
        (ANSWERS, &whole[1][..]),
    ];
    for (answers, said) in [
        (
            mixed,
            "Answered by the addressed unit in the framing's form: NO. A frame came from \
             another identifier than 01200021",
        ),
        (
            from_another_unit
                .iter()
                .map(|frame| (ANSWERS, &frame[..]))
                .collect(),
            "Answered by the addressed unit in the framing's form: NO. The first frame does \
             not carry the unit address 50, F9 (service B9 plus 40) and the block FC",
        ),
    ] {
        let script = RawScript::entered().on(&request(0xB9, 0xFC), &answers);
        let outcome = obdkit(
            &words(
                &file,
                "central",
                &["50:block:FC", "50:block:FB"],
                &["--prove-read-path"],
            ),
            identified().raw(script),
        );
        assert_eq!(outcome.code, 1);
        assert!(outcome.stdout.contains(said), "{}", outcome.stdout);
        assert!(!outcome.stdout.contains("Joined:"));
        assert!(!outcome.stdout.contains("SHA-256"));
        assert!(outcome
            .stdout
            .contains("not sent: an earlier read of the session stopped it"));
        assert!(outcome.stdout.ends_with(
            "Read path check: not made: the session did not go as it must, and nothing more \
             is sent\n"
        ));
        assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
        assert_eq!(outcome.raw_sent.len(), 1);
        nothing_identifying_in(&outcome.stdout);
        nothing_identifying_in(&outcome.stderr);
    }
}

#[test]
fn an_answer_that_is_not_laid_out_as_described_is_not_decoded_and_the_reads_go_on() {
    let mut two_codes = CODE_WITH_STATUS.to_vec();
    two_codes.extend([0x0C, 0x15, 0x11]);
    let mut long_identification = IDENTIFICATION.to_vec();
    long_identification.push(0x00);
    let mut not_decimal = IDENTIFICATION;
    not_decimal[4] = 0x3F;
    let half_a_record = part_numbers()[..20].to_vec();
    let cases: Vec<(&str, &str, Vec<u8>, &str)> = vec![
        (
            "two-codes",
            "50:trouble-codes-with-status",
            two_codes,
            "the one public description of this answer shows a code of two bytes and one \
             status byte, and this answer has 6 bytes there. How any other number of bytes \
             is laid out is not described",
        ),
        (
            "no-code",
            "50:trouble-codes-with-status",
            vec![0xEE, 0x31],
            "the one public description of this answer shows a code of two bytes and one \
             status byte, and this answer has 0 bytes there",
        ),
        (
            "status-as-list",
            "50:trouble-codes-with-status",
            CODES.to_vec(),
            "the message does not start with EE 31, as the answer to this read does",
        ),
        (
            "odd-list",
            "50:trouble-codes",
            vec![0xEE, 0x1B, 0xE0, 0x03, 0x0C],
            "the list of trouble codes does not end with 00 00 and has a byte left over",
        ),
        (
            "no-echo",
            "50:trouble-codes",
            vec![0xEE],
            "the message does not start with EE 1B, as the answer to this read does",
        ),
        (
            "long-identification",
            "50:block:F0",
            long_identification,
            "the identification block is described as 15 bytes, and this one has 16",
        ),
        (
            "not-decimal",
            "50:block:F0",
            not_decimal.to_vec(),
            "a byte of a part number is not two decimal digits in binary coded decimal",
        ),
        (
            "half-a-record",
            "50:block:F5",
            half_a_record,
            "the software part number block is described as records of 12 bytes, and this \
             one has 18 bytes",
        ),
    ];
    for (name, read, answer, why) in cases {
        let frames = cut(UNIT, &answer);
        let (_directory, file) = with_file(&format!("answers-decode-{name}"));
        let frame = match read {
            "50:block:F0" => request(0xB9, 0xF0),
            "50:block:F5" => request(0xB9, 0xF5),
            "50:trouble-codes" => request(0xAE, 0x1B),
            _ => request(0xAE, 0x31),
        };
        // The read behind it is sent: the answer was whole, so nothing is on its way.
        let script = answering(
            answering(RawScript::entered(), &frame, &frames),
            &request(0xB9, 0xFC),
            &cut(UNIT, &configuration()),
        );
        let outcome = obdkit(
            &words(
                &file,
                "central",
                &[read, "50:block:FC"],
                &["--prove-read-path"],
            ),
            identified_and_proving().raw(script),
        );
        assert_eq!(outcome.code, 1, "{name}");
        assert_eq!(outcome.raw_sent.len(), 2, "{name}");
        let said = format!(
            "  Joined: one message of {} {} from {} {}\n  Not decoded: {why}",
            answer.len(),
            if answer.len() == 1 { "byte" } else { "bytes" },
            frames.len(),
            if frames.len() == 1 { "frame" } else { "frames" }
        );
        assert!(
            outcome.stdout.contains(&said),
            "{name}: {said}\n{}",
            outcome.stdout
        );
        // Nothing is decoded from a part of it.
        for partial in ["Trouble code", "Part number:", "Software part numbers"] {
            assert!(!outcome.stdout.contains(partial), "{name}: {partial}");
        }
        assert!(outcome.stdout.contains(CONFIGURATION_DIGEST), "{name}");
        assert!(
            outcome.stdout.ends_with(
                "Session closed: the adapter is back on hs-can-500\n\
                 Read path check: `01 00` to 7DF was answered by 7E8; framing proven\n"
            ),
            "{name}: {}",
            outcome.stdout
        );
        assert!(
            outcome
                .stderr
                .contains(&format!("is one whole message and was not decoded: {why}")),
            "{name}: {}",
            outcome.stderr
        );
        assert!(!outcome.stderr.contains("stop:"), "{name}");
        nothing_identifying_in(&outcome.stdout);
        nothing_identifying_in(&outcome.stderr);
    }

    // In JSON the reason stands where the decoded answer would.
    let (_directory, file) = with_file("answers-decode-json");
    let script = answering(
        answering(
            RawScript::entered(),
            &request(0xAE, 0x31),
            &cut(UNIT, &[0xEE, 0x31]),
        ),
        &request(0xB9, 0xFC),
        &cut(UNIT, &configuration()),
    );
    let outcome = obdkit(
        &words(
            &file,
            "central",
            &["50:trouble-codes-with-status", "50:block:FC"],
            &["--json"],
        ),
        identified().raw(script),
    );
    assert_eq!(outcome.code, 1);
    let report = outcome.json();
    let read = &report["reads"][0];
    assert_eq!(read["message"], json!({ "joined": true, "bytes": 2 }));
    assert!(read["not_decoded"]
        .as_str()
        .unwrap()
        .contains("this answer has 0 bytes there"));
    assert!(read.get("decoded").is_none());
    assert_eq!(report["reads"][1]["decoded"]["kind"], "configuration");
}

#[test]
fn a_negative_answer_is_named_and_still_stops_the_procedure() {
    let (_directory, file) = with_file("answers-negative");
    let negative = cut(UNIT, &[0x7F, 0xB9, 0x12]);
    for json in [false, true] {
        let more: &[&str] = if json { &["--json"] } else { &[] };
        let script = answering(RawScript::entered(), &request(0xB9, 0xF0), &negative);
        let outcome = obdkit(
            &words(&file, "central", &["50:block:F0", "50:block:FB"], more),
            identified().raw(script),
        );
        assert_eq!(outcome.code, 1);
        assert_eq!(outcome.raw_sent.len(), 1);
        assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
        if json {
            let report = outcome.json();
            let read = &report["reads"][0];
            assert_eq!(read["answered_in_form"], false);
            assert_eq!(
                read["negative_answer"],
                json!({ "service": "B9", "code": "12" })
            );
            assert!(read.get("message").is_none() && read.get("decoded").is_none());
        } else {
            assert!(
                outcome.stdout.contains(
                    "  Answered by the addressed unit in the framing's form: NO. The first \
                     frame does not carry the unit address 50, F9 (service B9 plus 40) and \
                     the block F0\n  The frames are one message: a negative answer of unit \
                     50 (7F) to service B9, with the code 12\n"
                ),
                "{}",
                outcome.stdout
            );
        }
    }
    // A negative answer to another service, from another unit, or with more behind it
    // is not named as one.
    for other in [
        cut(UNIT, &[0x7F, 0xAE, 0x12]),
        cut(0x51, &[0x7F, 0xB9, 0x12]),
        cut(UNIT, &[0x7F, 0xB9, 0x12, 0x00]),
        cut(UNIT, &[0x7F, 0xB9]),
    ] {
        let script = answering(RawScript::entered(), &request(0xB9, 0xF0), &other);
        let outcome = obdkit(
            &words(&file, "central", &["50:block:F0"], &[]),
            identified().raw(script),
        );
        assert_eq!(outcome.code, 1);
        assert!(!outcome.stdout.contains("negative answer"));
        assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    }
}

/// A small generator of numbers, the same on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn whatever_frames_come_back_no_byte_of_them_is_printed_and_nothing_is_guessed() {
    // The first frame is in the framing's form for the configuration block, with any
    // first byte. Behind it come up to six frames of any length with any first byte.
    // Every other byte is DD, which shows nowhere else in a report.
    let (_directory, file) = with_file("answers-hostile");
    let mut random = Random(0x0BD0_7002);
    let (mut joined, mut refused, mut not_decoded, mut unshown) = (0, 0, 0, 0);
    for _ in 0..400 {
        let mut frames = vec![vec![
            random.next() as u8,
            UNIT,
            0xF9,
            0xFC,
            0xDD,
            0xDD,
            0xDD,
            0xDD,
        ]];
        for _ in 0..random.next() % 7 {
            let mut frame = vec![random.next() as u8];
            frame.resize(1 + (random.next() % 8) as usize, 0xDD);
            frames.push(frame);
        }
        let script = answering(RawScript::entered(), &request(0xB9, 0xFC), &frames);
        let outcome = obdkit(
            &words(&file, "central", &["50:block:FC"], &[]),
            identified().raw(script),
        );
        for text in [&outcome.stdout, &outcome.stderr] {
            assert!(!text.contains("DD"), "{frames:02X?}\n{text}");
        }
        let whole = obdkit_stn::Framing::VolvoP1.join_answer(
            UNIT,
            CanId::extended(ANSWERS).unwrap(),
            &frames
                .iter()
                .map(|data| obdkit_stn::RawFrame {
                    id: CanId::extended(ANSWERS).unwrap(),
                    data: data.clone(),
                    at: std::time::Duration::ZERO,
                })
                .collect::<Vec<_>>(),
        );
        // A digest is printed exactly when the driver made one whole message of the
        // frames and the message is the answer to this read, and the command succeeds
        // exactly then.
        let answer = whole
            .as_ref()
            .ok()
            .filter(|message| message.data().starts_with(&[0xF9, 0xFC]));
        assert_eq!(
            outcome.stdout.contains("SHA-256"),
            answer.is_some(),
            "{frames:02X?}\n{}",
            outcome.stdout
        );
        assert_eq!(outcome.code == 0, answer.is_some(), "{frames:02X?}");
        match (&whole, answer) {
            (_, Some(message)) => {
                joined += 1;
                assert!(outcome.stdout.contains(&format!(
                    "Configuration block: {} bytes behind the block number",
                    message.data().len() - 2
                )));
            }
            // A first byte that counts fewer bytes than the block number stands
            // behind: one message, and not the answer to this read.
            (Ok(_), None) => {
                not_decoded += 1;
                assert!(outcome
                    .stdout
                    .contains("Not decoded: the message does not start"));
            }
            (Err(_), None) if outcome.stdout.contains("Not joined:") => refused += 1,
            (Err(_), None) => unshown += 1,
        }
    }
    // Both ways were gone, and an answer in the framing's form is never left without
    // a word about its message.
    assert!(
        joined >= 10 && refused > 100 && not_decoded > 0,
        "{joined} joined, {refused} refused, {not_decoded} not decoded"
    );
    assert_eq!(unshown, 0);
}

#[test]
fn the_session_log_says_which_answers_were_not_read_whole_and_that_nothing_stopped() {
    // An answer cut off, with a read behind it that is then not sent.
    let (directory, file) = with_file("answers-log-cut-off");
    let whole = cut(UNIT, &configuration());
    let script = answering(RawScript::entered(), &request(0xB9, 0xFC), &whole[..3]);
    let outcome = obdkit_in(
        &words(&file, "central", &["50:block:FC", "50:block:FB"], &[]),
        identified().raw(script),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    assert!(!outcome.stderr.contains("stop:"), "{}", outcome.stderr);
    let events = directory.events();
    let exchanges: Vec<&Json> = events
        .iter()
        .filter(|event| event["event"] == "raw-exchange")
        .collect();
    assert_eq!(exchanges.len(), 2);
    assert_eq!(exchanges[0]["in_form"], true);
    assert_eq!(exchanges[0]["read_whole"], false);
    assert!(exchanges[0]["text"]
        .as_str()
        .unwrap()
        .contains("Not joined: the frames are not one whole message of the framing"));
    assert_eq!(exchanges[1]["in_form"], false);
    assert_eq!(exchanges[1]["read_whole"], false);
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(
        (&report["failed_reads"], &report["reads"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(report["text"], outcome.stdout);
    let finished = events.last().unwrap();
    assert_eq!(finished["event"], "command-finished");
    assert_eq!(finished["exit_code"], 1);
    assert_eq!(finished["stop"], false);
    nothing_identifying_in(&log_text(&directory));

    // An answer that is whole and not laid out as described: one failed read of two,
    // and the second is read.
    let (directory, file) = with_file("answers-log-not-decoded");
    let script = answering(
        answering(
            RawScript::entered(),
            &request(0xAE, 0x1B),
            &cut(UNIT, &[0xEE, 0x1B, 0xE0, 0x03, 0x0C]),
        ),
        &request(0xB9, 0xFC),
        &whole,
    );
    let outcome = obdkit_in(
        &words(&file, "central", &["50:trouble-codes", "50:block:FC"], &[]),
        identified().raw(script),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    assert!(!outcome.stderr.contains("stop:"), "{}", outcome.stderr);
    let events = directory.events();
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(
        (&report["failed_reads"], &report["reads"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(events.last().unwrap()["stop"], false);
}
