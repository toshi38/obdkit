//! `obdkit raw-read`: the frames of an answer joined into one message, what the message
//! holds, what of it is masked on every output, and every answer that is refused.
//!
//! Every answer here is made up. The layouts are the ones `docs/raw-can.md`, section 5,
//! cites.

use super::session_log::TempDir;
use super::*;
use crate::args::{self, Command};
use crate::fake::RawScript;
use crate::rawanswer::tests::identifying_data;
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

/// A configuration block of forty bytes behind the block number: a marker, the sum of
/// the 38 bytes behind it modulo 256, and those bytes, each of which would show if it
/// were printed.
fn configuration() -> Vec<u8> {
    let options: Vec<u8> = (0..38u8).map(|at| 0x80 + at).collect();
    let sum = options
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    let mut block = vec![0xF9, 0xFC, 0x77, sum];
    block.extend(options);
    block
}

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
          "trouble_codes": true }}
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

/// The five reads of a central module, in the order of `docs/first-vehicle.md`.
const SEQUENCE: [&str; 5] = [
    "50:block:F0",
    "50:block:FB",
    "50:block:F5",
    "50:trouble-codes",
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
        (request(0xB9, 0xFC), configuration()),
    ] {
        script = answering(script, &frame, &cut(UNIT, &answer));
    }
    script
}

/// The digest of the configuration block of these tests.
fn configuration_digest() -> String {
    crate::digest::sha256_hex(&configuration()[2..])
}

/// Nothing that identifies the vehicle or a unit, and nothing of the configuration, is
/// in `text`: not as characters, not as hex digits and not as a digest.
fn nothing_identifying_in(text: &str) {
    let digest = configuration_digest();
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
        // The configuration block, and the digest that stands for it.
        "80 81 82",
        "A3 A4 A5",
        "SHA-256",
        "sha256",
        &digest,
        // Frames as they were heard.
        "8F 50 F9",
    ] {
        assert!(!text.contains(needle), "`{needle}` in {text}");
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
fn the_block_added_to_the_read_list_is_named_like_the_others() {
    let parse = |words: &[&str]| args::parse(words.iter().map(OsString::from));
    let invocation = parse(&with(&["raw-read", "central", "50:block:F0"], &HS)).unwrap();
    let Command::RawRead { reads, .. } = invocation.command else {
        panic!("not a raw read");
    };
    assert_eq!(
        reads,
        [Read {
            unit: 0x50,
            what: What::Block(0xF0)
        }]
    );
    // The frame, and a sanction that names this one read and nothing else of the
    // entry.
    let (_directory, file) = with_file("answers-named");
    let script = answering(
        RawScript::entered(),
        &request(0xB9, 0xF0),
        &cut(UNIT, &IDENTIFICATION),
    );
    let outcome = obdkit(
        &words(&file, "central", &["50:block:F0"], &[]),
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.raw_sent,
        [(REQUEST_ID, vec![0xCB, 0x50, 0xB9, 0xF0, 0, 0, 0, 0])]
    );
    let announced = "raw frame `CB 50 B9 F0 00 00 00 00` to 000FFFFE (unit 50, block F0); \
                     answers are taken from 01200021";
    assert!(outcome.at(announced) < outcome.at("request 7DF [09, 00]"));
    let by_hand = RawSanction::new(obdkit_stn::RawProtocol::HsCan500Kbps29Bit)
        .reads(
            obdkit_stn::Framing::VolvoP1.request_id(),
            obdkit_stn::Framing::VolvoP1,
            &[obdkit_stn::UnitReads::of(0x50).block(0xF0)],
        )
        .unwrap()
        .answers_from(obdkit_stn::IdFilter::exactly(
            CanId::extended(ANSWERS).unwrap(),
        ))
        .unwrap();
    assert_eq!(outcome.sanctions, [format!("{by_hand:?}")]);
    // An entry that does not name the block refuses it before anything is opened.
    let outcome = obdkit(
        &words(&file, "list-only", &["50:block:F0"], &[]),
        Fake::new(),
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("does not name this read: unit 50, block F0"));
    assert!(outcome
        .stderr
        .contains("Nothing was opened and nothing was sent"));
    assert_eq!(outcome.opened, None);
}

#[test]
fn nothing_names_a_read_of_trouble_codes_other_than_the_list() {
    // The command line has no word for another sub-function of the trouble code
    // service, and takes nothing behind the one it has.
    let parse = |words: &[&str]| args::parse(words.iter().map(OsString::from));
    for bad in [
        "50:trouble-codes-with-status",
        "50:trouble-codes:31",
        "50:trouble-codes:E003",
        "50:trouble-codes:",
        "50:codes",
    ] {
        let error = parse(&with(&["raw-read", "central", bad], &HS)).unwrap_err();
        assert!(error.message.contains("is not a read"), "{bad}");
        assert_eq!(error.exit_code(), 2, "{bad}");
    }
    // The sanctions file has no field for one either: a field the format does not
    // have refuses the file.
    let text = sanctions();
    assert!(Sanctions::from_json(&text).is_ok());
    for field in [
        "\"trouble_codes_with_status\": true",
        "\"trouble_codes_with_status\": false",
        "\"sub_functions\": [\"31\"]",
        "\"trouble_code_status\": true",
    ] {
        let changed = text.replacen(
            "\"trouble_codes\": true",
            &format!("\"trouble_codes\": true, {field}"),
            1,
        );
        assert_ne!(changed, text);
        let error = Sanctions::from_json(&changed).unwrap_err();
        assert!(
            error.contains("which a sanctions file does not have"),
            "{field}: {error}"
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

/// What the report says of a length that nothing checks.
const UNCHECKED: &str = "is not checked against anything: a frame lost from the answer \
    shortens it without a sign (#147)";

#[test]
fn the_read_only_sequence_of_a_central_module_is_joined_and_decoded() {
    let (_directory, file) = with_file("answers-sequence");
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--prove-read-path"]),
        identified_and_proving().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 0, "{}\n{}", outcome.stdout, outcome.stderr);
    assert_eq!(outcome.raw_sent.len(), 5);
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
         \x20 Identity block: 30 bytes behind the block number. None of it is decoded: the \
         public descriptions put a vehicle identification number in it. Its length \
         {UNCHECKED}\n\
         Unit 50, block F5: `CB 50 B9 F5 00 00 00 00` to 000FFFFE\n\
         \x20 4 frames from 01200021, of 8, 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block F5\n\
         \x20 Joined: one message of 26 bytes from 4 frames\n\
         \x20 Software part numbers: 2 records. How many there are {UNCHECKED}\n\
         \x20   ********** ***\n\
         \x20   ********** ***\n\
         Unit 50, the trouble codes: `CB 50 AE 1B 00 00 00 00` to 000FFFFE\n\
         \x20 2 frames from 01200021, of 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, EE (service AE plus 40) and the sub-function 1B\n\
         \x20 Joined: one message of 10 bytes from 2 frames\n\
         \x20 Trouble codes: E003, 0C15\n\
         \x20 2 bytes follow the end of the list. No public description says what they are\n\
         Unit 50, block FC: `CB 50 B9 FC 00 00 00 00` to 000FFFFE\n\
         \x20 7 frames from 01200021, of 8, 8, 8, 8, 8, 8, 8 bytes\n\
         \x20 The data of the answer is not shown: it can hold identifiers\n\
         \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
         carries the unit address 50, F9 (service B9 plus 40) and the block FC\n\
         \x20 Joined: one message of 42 bytes from 7 frames\n\
         \x20 Configuration block: 40 bytes behind the block number. No meaning is given \
         to them. Its checksum fits its bytes, which does not show that it is whole: lost \
         bytes that sum to nothing are not seen, and its length {UNCHECKED}\n\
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
                "length_checked": true,
            }),
            &json!({ "kind": "identity", "bytes": 30, "length_checked": false }),
            &json!({
                "kind": "software_part_numbers",
                "records": [
                    { "part_number": "**********", "revision": "***" },
                    { "part_number": "**********", "revision": "***" },
                ],
                "length_checked": false,
            }),
            &json!({
                "kind": "trouble_codes",
                "codes": ["E003", "0C15"],
                "end_marker": true,
                "bytes_after_the_end": 2,
            }),
            &json!({
                "kind": "configuration",
                "bytes": 40,
                "checksum_fits": true,
                "length_checked": false,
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
            &json!({ "joined": true, "bytes": 42 }),
        ]
    );
    assert_eq!(reads[3]["trouble_codes"], true);
    for read in reads {
        assert!(read.get("frame_data").is_none(), "{read}");
        assert!(read.get("not_decoded").is_none(), "{read}");
        assert_eq!(read["answered_in_form"], true);
    }
}

#[test]
fn part_numbers_block_contents_and_the_digest_are_withheld_on_every_output_unless_asked() {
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
        // Trouble codes are not identifiers.
        for text in [&outcome.stdout, &log] {
            assert!(text.contains("E003") && text.contains("0C15"), "{text}");
        }
        assert!(outcome.stderr.contains("note: identifiers are masked"));
        // The log says of each read that it was read whole, and has the text standard
        // output has.
        let events = directory.events();
        let exchanges: Vec<&Json> = events
            .iter()
            .filter(|event| event["event"] == "raw-exchange")
            .collect();
        assert_eq!(exchanges.len(), 5);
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
    let digest = configuration_digest();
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
    assert!(log_text(&directory).contains(&digest));
    let digest_line = format!(
        "    SHA-256 {digest}. It stands for this vehicle's configuration: it stays under \
         local/ and is never posted\n"
    );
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
            "    F9 FC 77 ",
            " 80 81 82 83",
            digest_line.as_str(),
        ] {
            assert!(text.contains(shown), "{shown}\n{text}");
        }
    }
    assert!(outcome
        .stderr
        .contains("note: identifiers are printed in full"));
    // The identity block is not decoded even then, and the report does not say that
    // none of it is shown: its bytes stand above that line.
    assert!(outcome.stdout.contains(
        "Identity block: 30 bytes behind the block number. None of it is decoded: the \
         public descriptions put a vehicle identification number in it."
    ));
    assert!(!outcome.stdout.contains("or shown"));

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
    assert_eq!(report["reads"][0]["decoded"]["part_number"], "0012345678");
    assert_eq!(report["reads"][0]["decoded"]["diagnostic_revision"], " AB");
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
        report["reads"][4]["decoded"],
        json!({
            "kind": "configuration",
            "bytes": 40,
            "checksum_fits": true,
            "length_checked": false,
            "sha256": digest,
        })
    );
    assert_eq!(
        report["reads"][0]["frame_data"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn no_byte_of_an_identifiers_data_is_on_any_output_unless_asked() {
    // Data in which an identifier stands in a way no rule for runs of text finds.
    for (name, data, needles) in identifying_data() {
        let mut answer = vec![0xE6, 0x01, 0xA0];
        answer.extend(&data);
        let frames = cut(UNIT, &answer);
        let read = [0xCD, 0x50, 0xA6, 0x01, 0xA0, 0x01, 0, 0];
        let length = format!("  Data: {} bytes. The length {UNCHECKED}\n", data.len());
        for json in [false, true] {
            let more: &[&str] = if json { &["--json"] } else { &[] };
            let (directory, file) = with_file(&format!("answers-identifier-{json}"));
            let outcome = obdkit_in(
                &words(&file, "central", &["50:identifier:01A0"], more),
                identified().raw(answering(RawScript::entered(), &read, &frames)),
                &directory.env(),
            );
            assert_eq!(outcome.code, 0, "{name}: {}", outcome.stderr);
            let log = log_text(&directory);
            for text in [&outcome.stdout, &outcome.stderr, &log] {
                for needle in &needles {
                    assert!(!text.contains(needle), "{name}: `{needle}` in {text}");
                }
                assert!(!text.contains(&crate::device::hex(&data)), "{name}");
            }
            assert!(outcome.stderr.contains("note: identifiers are masked"));
            if json {
                assert_eq!(
                    outcome.json()["reads"][0]["decoded"],
                    json!({ "kind": "data", "bytes": data.len(), "length_checked": false }),
                    "{name}"
                );
            } else {
                assert!(
                    outcome.stdout.contains(&length),
                    "{name}: {}",
                    outcome.stdout
                );
            }
        }
        // Asked for, the bytes are there.
        let (_directory, file) = with_file("answers-identifier-shown");
        let outcome = obdkit(
            &words(
                &file,
                "central",
                &["50:identifier:01A0"],
                &["--show-identifiers", "--json"],
            ),
            identified().raw(answering(RawScript::entered(), &read, &frames)),
        );
        assert_eq!(
            outcome.json()["reads"][0]["decoded"]["data"],
            crate::device::hex(&data),
            "{name}"
        );
    }
}

/// How far a command is expected to get after the answer to its first read.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// The procedure stops: no further read and no request afterwards. Sending either
    /// fails the test.
    Stops,
    /// No further read, and the request afterwards.
    NothingBehindIt,
    /// The read behind it, and the request afterwards.
    GoesOn,
}

/// What a session gives for one read whose answer is `frames`, with a read of the
/// identity block behind it and the request afterwards asked for.
fn after_answer(name: &str, first: &str, frames: &[Vec<u8>], json: bool, then: Then) -> Outcome {
    let (_directory, file) = with_file(name);
    let frame = match first {
        "50:block:FC" => request(0xB9, 0xFC),
        "50:block:F0" => request(0xB9, 0xF0),
        "50:block:F5" => request(0xB9, 0xF5),
        "50:trouble-codes" => request(0xAE, 0x1B),
        other => panic!("{other}"),
    };
    let mut script = answering(RawScript::entered(), &frame, frames);
    if then == Then::GoesOn {
        script = answering(script, &request(0xB9, 0xFB), &cut(UNIT, &identity()));
    }
    let mut more = vec!["--prove-read-path"];
    if json {
        more.push("--json");
    }
    let fake = if then == Then::Stops {
        identified()
    } else {
        identified_and_proving()
    };
    obdkit(
        &words(&file, "central", &[first, "50:block:FB"], &more),
        fake.raw(script),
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
    let no_last_frame = ". No last frame was heard in the response window. The window may \
                         have cut the answer off, the adapter may not have passed on every \
                         frame (neither is confirmed: #116), or the unit ends its answers in \
                         another way than the public descriptions say (#145)";
    let cut_off =
        format!("the message was started and not ended within the 4 frames heard{no_last_frame}");
    let first_only =
        format!("the message was started and not ended within the 1 frames heard{no_last_frame}");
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
        ("cut-off", whole[..4].to_vec(), &cut_off),
        ("first-only", whole[..1].to_vec(), &first_only),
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
            Then::NothingBehindIt,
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
        // Nothing of the answer is used.
        assert!(!outcome.stdout.contains("Joined:"), "{name}");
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
            Then::NothingBehindIt,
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
fn the_request_after_an_answer_that_was_not_whole_waits_for_frames_still_arriving() {
    let whole = cut(UNIT, &configuration());
    let started = std::time::Instant::now();
    let outcome = after_answer(
        "answers-wait",
        "50:block:FC",
        &whole[..3],
        false,
        Then::NothingBehindIt,
    );
    let waited = started.elapsed();
    assert_eq!(outcome.code, 1);
    assert!(outcome.stdout.contains("Not joined:"));
    assert!(outcome.at("raw session closed") < outcome.at("request 7DF [01, 00]"));
    assert!(
        waited >= std::time::Duration::from_millis(500),
        "{waited:?}"
    );
    let note = "obdkit: an answer was not one whole message. Waiting 500 ms before the \
                request after the session";
    assert!(outcome.at(note) < outcome.at("request 7DF [01, 00]"));
    assert!(outcome.at("raw session closed") < outcome.at(note));
    // After answers that were whole it does not wait.
    let outcome = after_answer(
        "answers-no-wait",
        "50:block:FC",
        &whole,
        false,
        Then::GoesOn,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(!outcome.stderr.contains("Waiting"), "{}", outcome.stderr);
}

#[test]
fn a_first_frame_that_does_not_start_the_answer_is_not_in_form_and_stops_the_procedure() {
    // Each of these carries the unit address, the service plus 40 and the block behind
    // its first byte. None starts a message that holds them, so none shows that the
    // request went out as written.
    let not_a_start = "Answered by the addressed unit in the framing's form: NO. The first \
                       frame does not start a message of the framing: by its first byte it \
                       continues or ends one";
    let too_short = "Answered by the addressed unit in the framing's form: NO. The first \
                     frame is too short, or counts too few bytes, to carry the unit address \
                     50, F9 (service B9 plus 40) and the block FC";
    let cases: Vec<(&str, &str, Vec<u8>, &str)> = vec![
        // A single frame that counts two bytes: the block number is padding.
        (
            "count-two",
            "50:block:FC",
            vec![0xCA, 0x50, 0xF9, 0xFC, 0, 0, 0, 0],
            too_short,
        ),
        (
            "count-one",
            "50:block:FC",
            vec![0xC9, 0x50, 0xF9, 0xFC, 0, 0, 0, 0],
            too_short,
        ),
        (
            "count-none",
            "50:block:FC",
            vec![0xD8, 0x50, 0xF9, 0xFC, 0, 0, 0, 0],
            too_short,
        ),
        // A lone consecutive frame and a lone last frame.
        (
            "consecutive",
            "50:block:FC",
            vec![0x09, 0x50, 0xF9, 0xFC, 1, 2, 3, 4],
            not_a_start,
        ),
        (
            "last",
            "50:block:FC",
            vec![0x4B, 0x50, 0xF9, 0xFC, 0, 0, 0, 0],
            not_a_start,
        ),
        // A first frame of four bytes.
        (
            "short-first",
            "50:block:FC",
            vec![0x8F, 0x50, 0xF9, 0xFC],
            too_short,
        ),
        (
            "codes-consecutive",
            "50:trouble-codes",
            vec![0x00, 0x50, 0xEE, 0x1B, 0, 0, 0, 0],
            not_a_start,
        ),
        // A single frame that holds the form's bytes and fewer bytes than it counts.
        (
            "shorter-than-its-count",
            "50:block:FC",
            vec![0xCF, 0x50, 0xF9, 0xFC],
            too_short,
        ),
        // A read of trouble codes answered without the sub-function that was asked
        // among the counted bytes, and with another sub-function, in one frame and
        // as the first of several.
        (
            "codes-no-echo",
            "50:trouble-codes",
            vec![0xCA, 0x50, 0xEE, 0x1B, 0, 0, 0, 0],
            "Answered by the addressed unit in the framing's form: NO. The first frame is \
             too short, or counts too few bytes, to carry the unit address 50, EE (service \
             AE plus 40) and the sub-function 1B",
        ),
        (
            "codes-other-echo",
            "50:trouble-codes",
            vec![0xCB, 0x50, 0xEE, 0x31, 0, 0, 0, 0],
            "Answered by the addressed unit in the framing's form: NO. The first frame \
             does not carry the unit address 50, EE (service AE plus 40) and the \
             sub-function 1B",
        ),
        (
            "codes-other-echo-first",
            "50:trouble-codes",
            vec![0x8F, 0x50, 0xEE, 0x31, 1, 2, 3, 4],
            "Answered by the addressed unit in the framing's form: NO. The first frame \
             does not carry the unit address 50, EE (service AE plus 40) and the \
             sub-function 1B",
        ),
    ];
    for (name, read, frame, said) in cases {
        for json in [false, true] {
            let outcome = after_answer(
                &format!("answers-start-{name}-{json}"),
                read,
                std::slice::from_ref(&frame),
                json,
                Then::Stops,
            );
            assert_eq!(outcome.code, 1, "{name}");
            assert_eq!(
                outcome.stderr.lines().last().unwrap(),
                crate::STOP,
                "{name}: {}",
                outcome.stderr
            );
            // Nothing is sent behind it: not the next read, and not `01 00`.
            assert_eq!(outcome.raw_sent.len(), 1, "{name}");
            assert_eq!(outcome.sent.len(), 2, "{name}");
            assert!(
                outcome.stderr.contains(
                    "did not show that the frame went out as written: the answer is not the \
                     addressed unit's in the framing's form"
                ),
                "{name}: {}",
                outcome.stderr
            );
            if json {
                let report = outcome.json();
                let first = &report["reads"][0];
                assert_eq!(first["answered_in_form"], false, "{name}");
                assert!(first["form"].as_str().unwrap().starts_with(said), "{name}");
                assert!(first.get("message").is_none(), "{name}: {first}");
                assert!(first.get("decoded").is_none(), "{name}: {first}");
                assert_eq!(report["reads"][1]["sent"], false, "{name}");
                assert_eq!(report["read_path_check"]["made"], false, "{name}");
            } else {
                assert!(outcome.stdout.contains(said), "{name}: {}", outcome.stdout);
                for never in ["Joined:", "Not joined:", "Not decoded:", "form: yes"] {
                    assert!(!outcome.stdout.contains(never), "{name}: {never}");
                }
                assert!(outcome
                    .stdout
                    .contains("not sent: an earlier read of the session stopped it"));
                assert!(outcome.stdout.ends_with(
                    "Read path check: not made: the session did not go as it must, and \
                     nothing more is sent\n"
                ));
            }
        }
    }
    // The same bytes behind a first byte that starts a message that holds them are
    // in form.
    let outcome = after_answer(
        "answers-start-whole",
        "50:trouble-codes",
        &[vec![0xCB, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]],
        false,
        Then::GoesOn,
    );
    assert!(outcome.stdout.contains("form: yes"), "{}", outcome.stdout);
    assert!(outcome.stdout.contains("Trouble codes: none"));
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
    let mut long_identification = IDENTIFICATION.to_vec();
    long_identification.push(0x00);
    let mut not_decimal = IDENTIFICATION;
    not_decimal[4] = 0x3F;
    let half_a_record = part_numbers()[..20].to_vec();
    let mut damaged = configuration();
    damaged[20] ^= 0x01;
    let checksum = "the checksum of the configuration block does not fit its bytes. The block \
                    is short or damaged, as after a frame lost from the answer (#147), or it \
                    is not laid out as the one public description of it says";
    let cases: Vec<(&str, &str, Vec<u8>, &str)> = vec![
        (
            "odd-list",
            "50:trouble-codes",
            vec![0xEE, 0x1B, 0xE0, 0x03, 0x0C],
            "the list of trouble codes does not end with 00 00 and has a byte left over",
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
        ("damaged-configuration", "50:block:FC", damaged, checksum),
    ];
    for (name, read, answer, why) in cases {
        let frames = cut(UNIT, &answer);
        let (_directory, file) = with_file(&format!("answers-decode-{name}"));
        let frame = match read {
            "50:block:F0" => request(0xB9, 0xF0),
            "50:block:F5" => request(0xB9, 0xF5),
            "50:block:FC" => request(0xB9, 0xFC),
            _ => request(0xAE, 0x1B),
        };
        // The read behind it is sent: the answer was whole, so nothing is on its way.
        let script = answering(
            answering(RawScript::entered(), &frame, &frames),
            &request(0xB9, 0xFB),
            &cut(UNIT, &identity()),
        );
        let outcome = obdkit(
            &words(
                &file,
                "central",
                &[read, "50:block:FB"],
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
        for partial in [
            "Trouble codes",
            "Part number:",
            "Software part numbers",
            "Configuration block",
        ] {
            assert!(!outcome.stdout.contains(partial), "{name}: {partial}");
        }
        assert!(
            outcome.stdout.contains("Identity block: 30 bytes"),
            "{name}"
        );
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
}

#[test]
fn a_configuration_block_that_lost_a_frame_the_joining_cannot_see_fails_its_checksum() {
    // The frame directly before the last one is lost: the frames that are left fit
    // the framing's rules, and the block comes out seven bytes short.
    let whole = cut(UNIT, &configuration());
    let mut lost = whole.clone();
    lost.remove(whole.len() - 2);
    for json in [false, true] {
        let outcome = after_answer(
            &format!("answers-lost-frame-{json}"),
            "50:block:FC",
            &lost,
            json,
            Then::GoesOn,
        );
        if json {
            let report = outcome.json();
            let read = &report["reads"][0];
            assert_eq!(read["message"], json!({ "joined": true, "bytes": 35 }));
            assert!(read["not_decoded"]
                .as_str()
                .unwrap()
                .starts_with("the checksum of the configuration block does not fit its bytes"));
            assert!(read.get("decoded").is_none());
        } else {
            assert!(
                outcome.stdout.contains(
                    "  Joined: one message of 35 bytes from 6 frames\n  Not decoded: the \
                     checksum of the configuration block does not fit its bytes."
                ),
                "{}",
                outcome.stdout
            );
            assert!(!outcome.stdout.contains("Configuration block"));
        }
        assert_eq!(outcome.code, 1);
    }
}

#[test]
fn a_configuration_block_that_lost_zero_bytes_fits_its_checksum_and_is_said_to_be_unchecked() {
    // A block that ends in a run of zero bytes, and the same block with the frame
    // directly before its last one lost: seven of those zero bytes. The frames fit the
    // framing's rules and the checksum fits the bytes, so the block is reported, with
    // another length and with the statement that nothing checks the length.
    let mut options: Vec<u8> = (1..=17u8).collect();
    options.extend([0x00; 21]);
    let sum = options
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    let mut block = vec![0xF9, 0xFC, 0x8C, sum];
    block.extend(&options);
    let whole = cut(UNIT, &block);
    let mut lost = whole.clone();
    lost.remove(whole.len() - 2);
    let statement = "Its checksum fits its bytes, which does not show that it is whole: lost \
                     bytes that sum to nothing are not seen, and its length is not checked \
                     against anything: a frame lost from the answer shortens it without a \
                     sign (#147)";
    for (frames, bytes) in [(&whole, 40), (&lost, 33)] {
        let (_directory, file) = with_file("answers-zero-tail");
        let outcome = obdkit(
            &words(&file, "central", &["50:block:FC"], &[]),
            identified().raw(answering(
                RawScript::entered(),
                &request(0xB9, 0xFC),
                frames,
            )),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.stderr);
        assert!(
            outcome.stdout.contains(&format!(
                "  Configuration block: {bytes} bytes behind the block number. No meaning \
                 is given to them. {statement}\n"
            )),
            "{}",
            outcome.stdout
        );
        let outcome = obdkit(
            &words(&file, "central", &["50:block:FC"], &["--json"]),
            identified().raw(answering(
                RawScript::entered(),
                &request(0xB9, 0xFC),
                frames,
            )),
        );
        assert_eq!(
            outcome.json()["reads"][0]["decoded"],
            json!({
                "kind": "configuration",
                "bytes": bytes,
                "checksum_fits": true,
                "length_checked": false,
            })
        );
    }
    // A block with no byte for its checksum to sum is not decoded.
    let (_directory, file) = with_file("answers-nothing-summed");
    let outcome = obdkit(
        &words(&file, "central", &["50:block:FC"], &[]),
        identified().raw(answering(
            RawScript::entered(),
            &request(0xB9, 0xFC),
            &[vec![0xCD, 0x50, 0xF9, 0xFC, 0x8C, 0x00, 0, 0]],
        )),
    );
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.stdout.contains(
            "  Not decoded: the configuration block is described as a marker, a checksum and \
             the bytes it sums, and this one has 2 bytes: there is nothing to hold the \
             checksum against"
        ),
        "{}",
        outcome.stdout
    );
    assert!(!outcome.stdout.contains("Configuration block:"));
    assert!(!outcome.stderr.contains("stop:"));
}

#[test]
fn a_list_of_trouble_codes_without_its_end_marker_is_said_to_be_open() {
    let (_directory, file) = with_file("answers-open-list");
    let script = answering(
        RawScript::entered(),
        &request(0xAE, 0x1B),
        &cut(UNIT, &[0xEE, 0x1B, 0xE0, 0x03, 0x0C, 0x15]),
    );
    let outcome = obdkit(
        &words(&file, "central", &["50:trouble-codes"], &[]),
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.contains(
            "  Trouble codes: E003, 0C15\n  The list has no end marker (00 00), so it is not \
             shown to be complete: a frame lost from the answer shortens it without a sign \
             (#147)\n"
        ),
        "{}",
        outcome.stdout
    );
    let script = answering(
        RawScript::entered(),
        &request(0xAE, 0x1B),
        &cut(UNIT, &[0xEE, 0x1B, 0xE0, 0x03, 0x0C, 0x15]),
    );
    let outcome = obdkit(
        &words(&file, "central", &["50:trouble-codes"], &["--json"]),
        identified().raw(script),
    );
    assert_eq!(
        outcome.json()["reads"][0]["decoded"],
        json!({
            "kind": "trouble_codes",
            "codes": ["E003", "0C15"],
            "end_marker": false,
            "bytes_after_the_end": 0,
        })
    );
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
    // The first frame carries the form's bytes for the configuration block behind any
    // first byte. Behind it come up to six frames of any length with any first byte.
    // Every other byte is DD, which shows nowhere else in a report.
    let (_directory, file) = with_file("answers-hostile");
    let from = CanId::extended(ANSWERS).unwrap();
    let p1 = obdkit_stn::Framing::VolvoP1;
    let mut random = Random(0x0BD0_7002);
    let (mut decoded, mut refused, mut not_decoded, mut not_in_form) = (0, 0, 0, 0);
    for _ in 0..600 {
        // Half of the answers start as an answer does, so that both ways are gone.
        let marker = match random.next() % 4 {
            0 => 0x8F,
            1 => 0xC8 + (random.next() % 8) as u8,
            _ => random.next() as u8,
        };
        let mut frames = vec![vec![marker, UNIT, 0xF9, 0xFC, 0xDD, 0xDD, 0xDD, 0xDD]];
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
            assert!(!text.contains("SHA-256"), "{frames:02X?}\n{text}");
        }
        // What the driver says of the same frames, and what the layout says of the
        // message, each worked out here.
        let starts = p1.answer_start(UNIT, obdkit_stn::FramingRead::Block(0xFC), &frames[0])
            == obdkit_stn::AnswerStart::Starts;
        let heard: Vec<obdkit_stn::RawFrame> = frames
            .iter()
            .map(|data| obdkit_stn::RawFrame {
                id: from,
                data: data.clone(),
                at: std::time::Duration::ZERO,
            })
            .collect();
        let whole = p1.join_answer(UNIT, from, &heard);
        let fits = whole.as_ref().is_ok_and(|message| {
            let data = message.data();
            data.len() >= 5
                && data[..2] == [0xF9, 0xFC]
                && data[4..]
                    .iter()
                    .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
                    == data[3]
        });
        let stopped = outcome.stderr.lines().last() == Some(crate::STOP);
        assert_eq!(
            outcome.stdout.contains("form: yes"),
            starts,
            "{frames:02X?}"
        );
        // An answer that is not in form stops, and nothing of it is joined or decoded.
        assert_eq!(stopped, !starts, "{frames:02X?}\n{}", outcome.stderr);
        // The block is reported exactly when it is in form, whole and fits its
        // checksum, and the command succeeds exactly then.
        let reported = outcome.stdout.contains("Configuration block:");
        assert_eq!(
            reported,
            starts && fits,
            "{frames:02X?}\n{}",
            outcome.stdout
        );
        assert_eq!(outcome.code == 0, reported, "{frames:02X?}");
        if !starts {
            not_in_form += 1;
            for never in ["Joined:", "Not joined:", "Not decoded:"] {
                assert!(!outcome.stdout.contains(never), "{frames:02X?}: {never}");
            }
        } else if reported {
            decoded += 1;
        } else if whole.is_ok() {
            not_decoded += 1;
            assert!(outcome.stdout.contains("Not decoded:"), "{frames:02X?}");
        } else {
            refused += 1;
            assert!(outcome.stdout.contains("Not joined:"), "{frames:02X?}");
        }
    }
    // Every way was gone.
    assert!(
        decoded > 0 && refused > 50 && not_decoded > 10 && not_in_form > 100,
        "{decoded} decoded, {refused} refused, {not_decoded} not decoded, {not_in_form} not \
         in form"
    );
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
    nothing_identifying_in(&log_text(&directory));

    // An answer that is not in form: the log has the stop.
    let (directory, file) = with_file("answers-log-not-in-form");
    let script = answering(
        RawScript::entered(),
        &request(0xB9, 0xFC),
        &[vec![0xCA, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]],
    );
    let outcome = obdkit_in(
        &words(&file, "central", &["50:block:FC"], &[]),
        identified().raw(script),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    let events = directory.events();
    assert_eq!(events.last().unwrap()["stop"], true);
    let exchange = events
        .iter()
        .find(|event| event["event"] == "raw-exchange")
        .unwrap();
    assert_eq!(exchange["in_form"], false);
    assert_eq!(exchange["read_whole"], false);
}

// ---- meanings from a file pinned by its digest

/// A meanings file for the answers of these tests, made up: a text for one of the two
/// codes, three fields of the configuration block (one an identifier) and one of the
/// identity block.
fn meanings() -> String {
    let made_up = json!({ "source": "made-up", "verification": "unverified" });
    let file = json!({
        "format": "obdkit-raw-meanings",
        "version": 1,
        "title": "Made-up meanings",
        "sources": {
            "made-up": { "name": "Written for the tests", "reference": "nowhere",
                         "licence": "CC0-1.0", "retrieved": "2026-01-02" }
        },
        "framing": "volvo-p1",
        "units": [{
            "address": "50",
            "trouble_codes": [
                { "code": "E003", "text": "Made-up fault", "provenance": made_up }
            ],
            "blocks": [
                { "block": "FC", "length": 40, "provenance": made_up, "fields": [
                    { "name": "Made-up option", "byte": 2,
                      "values": { "80": "Made-up fitted" }, "provenance": made_up },
                    { "name": "Made-up level", "byte": 3, "mask": "0F",
                      "values": { "01": "Made-up high" }, "provenance": made_up },
                    { "name": "Made-up serial byte", "byte": 4, "identifier": true,
                      "provenance": made_up }
                ] },
                { "block": "FB", "length": 30, "provenance": made_up, "fields": [
                    { "name": "Made-up character", "byte": 1,
                      "values": { "5A": "Made-up maker" }, "provenance": made_up }
                ] }
            ]
        }]
    });
    serde_json::to_string_pretty(&file).unwrap()
}

/// [`sanctions`] with the entry `central` pinning `file` by `sha256`.
fn sanctions_pinning(file: &str, sha256: &str) -> String {
    sanctions().replacen(
        "\"framing\": \"volvo-p1\",",
        &format!(
            "\"framing\": \"volvo-p1\",\n      \"meanings\": {{ \"file\": \"{file}\", \"sha256\": \"{sha256}\" }},"
        ),
        1,
    )
}

/// A directory with the sanctions file, and `meanings` as `data/meanings.json` pinned
/// by the entry `central` with its own digest.
fn with_meanings(name: &str, meanings: &str) -> (TempDir, String) {
    let directory = TempDir::new(name);
    std::fs::create_dir_all(directory.path().join("data")).unwrap();
    std::fs::write(directory.path().join("data/meanings.json"), meanings).unwrap();
    let digest = crate::digest::sha256_hex(meanings.as_bytes());
    let file = directory.path().join("sanctions.json");
    std::fs::write(&file, sanctions_pinning("data/meanings.json", &digest)).unwrap();
    let file = file.display().to_string();
    (directory, file)
}

#[test]
fn meanings_from_the_pinned_file_stand_next_to_the_layout_and_change_nothing_sent() {
    let (directory, file) = with_meanings("answers-meanings", &meanings());
    let meanings_file = directory
        .path()
        .join("data/meanings.json")
        .display()
        .to_string();
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--prove-read-path"]),
        identified_and_proving().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 0, "{}\n{}", outcome.stdout, outcome.stderr);
    // What is sent is what is sent without the file, request by request.
    let (_bare_directory, bare) = with_file("answers-meanings-bare");
    let without = obdkit(
        &words(&bare, "central", &SEQUENCE, &["--prove-read-path"]),
        identified_and_proving().raw(the_sequence_answered()),
    );
    assert_eq!(without.code, 0);
    assert_eq!(outcome.raw_sent, without.raw_sent);
    assert_eq!(outcome.sent, without.sent);
    assert_eq!(outcome.sanctions, without.sanctions);
    // The layout's lines are all there, unchanged, and the file's lines after them.
    for line in without
        .stdout
        .lines()
        .filter(|line| !line.starts_with("Raw read under"))
    {
        assert!(outcome.stdout.contains(line), "{line}");
    }
    let from = format!("From {meanings_file}, the pinned file (not from this tool)");
    for line in [
        format!(
            "Meanings: {meanings_file}, whose digest is the one the entry pins. What it \
             gives is marked as from it, and is not from this tool"
        ),
        format!("  {from}:"),
        "    E003: Made-up fault [source `made-up`, unverified]".into(),
        "    0C15: the file has no text for it".into(),
        format!(
            "  {from}: block FC as 40 bytes behind the block number, the length of this \
             one [source `made-up`, unverified]"
        ),
        "    Byte 2: Made-up option = 80: Made-up fitted [source `made-up`, unverified]".into(),
        "    Byte 3, bits 0 to 3: Made-up level = 01: Made-up high [source `made-up`, \
         unverified]"
            .into(),
        "    Byte 4: Made-up serial byte: withheld, it can be an identifier".into(),
        format!(
            "  {from}: block FB as 30 bytes behind the block number, the length of this \
             one [source `made-up`, unverified]"
        ),
        "    Byte 1: Made-up character: withheld, it can be an identifier".into(),
        format!("  {meanings_file} gives no meaning for this read"),
    ] {
        assert!(outcome.stdout.contains(&line), "{line}\n{}", outcome.stdout);
    }
    // The file says nothing of the identification block, and the line says so under it.
    let at = |needle: &str| outcome.stdout.find(needle).unwrap();
    let nothing = at(&format!("{meanings_file} gives no meaning for this read"));
    assert!(at("Unit 50, block F0") < nothing && nothing < at("Unit 50, block FB"));
    nothing_identifying_in(&outcome.stdout);
    nothing_identifying_in(&outcome.stderr);
    for needle in ["Made-up maker", "= 5A", "= 82"] {
        assert!(!outcome.stdout.contains(needle), "{needle}");
    }
    assert!(!outcome.stderr.contains("stop:"));
    // With identifiers shown, the withheld fields as well.
    let shown = obdkit(
        &words(&file, "central", &SEQUENCE, &["--show-identifiers"]),
        identified().raw(the_sequence_answered()),
    );
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    for line in [
        "    Byte 4: Made-up serial byte = 82 [source `made-up`, unverified]",
        "    Byte 1: Made-up character = 5A: Made-up maker [source `made-up`, unverified]",
    ] {
        assert!(shown.stdout.contains(line), "{line}");
    }
}

#[test]
fn meanings_in_json_are_under_local_with_their_provenance() {
    let (directory, file) = with_meanings("answers-meanings-json", &meanings());
    let meanings_file = directory
        .path()
        .join("data/meanings.json")
        .display()
        .to_string();
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--json"]),
        identified().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    nothing_identifying_in(&outcome.stdout);
    let report = outcome.json();
    assert_eq!(report["meanings_file"], meanings_file);
    let reads = report["reads"].as_array().unwrap();
    assert_eq!(
        reads[3]["decoded"]["local"],
        json!({
            "file": meanings_file,
            "kind": "trouble_code_texts",
            "codes": [
                { "code": "E003", "text": "Made-up fault", "source": "made-up",
                  "verification": "unverified" },
                { "code": "0C15", "text": null },
            ]
        })
    );
    // The layout's fields are there as without the file.
    assert_eq!(reads[3]["decoded"]["codes"], json!(["E003", "0C15"]));
    assert_eq!(reads[4]["decoded"]["checksum_fits"], true);
    let fields = &reads[4]["decoded"]["local"]["fields"];
    assert_eq!(fields[0]["meaning"], "Made-up fitted");
    assert_eq!(fields[2]["withheld"], true);
    assert!(fields[2].get("value").is_none());
    assert_eq!(reads[1]["decoded"]["local"]["fields"][0]["withheld"], true);
    assert_eq!(reads[0]["decoded"]["local"]["kind"], "nothing");
    assert_eq!(reads[2]["decoded"]["local"]["kind"], "nothing");
}

#[test]
fn a_block_that_does_not_fit_the_file_is_a_finding_and_not_a_stop() {
    // The file describes the configuration block as 41 bytes, and the unit answers 40.
    let short = meanings().replacen("\"length\": 40", "\"length\": 41", 1);
    let (directory, file) = with_meanings("answers-meanings-length", &short);
    let meanings_file = directory
        .path()
        .join("data/meanings.json")
        .display()
        .to_string();
    let outcome = obdkit(
        &words(&file, "central", &SEQUENCE, &["--prove-read-path"]),
        identified_and_proving().raw(the_sequence_answered()),
    );
    assert_eq!(outcome.code, 1, "{}", outcome.stderr);
    assert!(!outcome.stderr.contains("stop:"), "{}", outcome.stderr);
    // Every read was sent, and the request after the session as well.
    assert_eq!(outcome.raw_sent.len(), 5);
    assert!(
        outcome.stdout.contains("framing proven"),
        "{}",
        outcome.stdout
    );
    // The layout's lines stand; the file's refusal is under them and on standard error.
    let why = "block FC of unit 50 has 40 bytes behind the block number, and the file \
               describes it as 41 bytes. Nothing of it is decoded by the file";
    assert!(outcome
        .stdout
        .contains("  Configuration block: 40 bytes behind the block number"));
    assert!(
        outcome
            .stdout
            .contains(&format!("  Not decoded by {meanings_file}: {why}")),
        "{}",
        outcome.stdout
    );
    assert!(
        outcome.stderr.contains(&format!(
            "the answer to the raw read of unit 50, block FC was decoded by its layout and \
             not by the meanings file: {why}."
        )),
        "{}",
        outcome.stderr
    );
    // The other answers are decoded by the file as before.
    assert!(outcome.stdout.contains("E003: Made-up fault"));
    let json = obdkit(
        &words(&file, "central", &["50:block:FC"], &["--json"]),
        identified().raw(answering(
            RawScript::entered(),
            &request(0xB9, 0xFC),
            &cut(UNIT, &configuration()),
        )),
    );
    assert_eq!(json.code, 1);
    assert_eq!(
        json.json()["reads"][0]["decoded"]["local"]["not_decoded"],
        why
    );
}

#[test]
fn a_meanings_file_that_is_not_the_pinned_one_is_refused_before_anything_is_opened() {
    let refused = |name: &str, sanctions: String, setup: &dyn Fn(&std::path::Path)| {
        let directory = TempDir::new(name);
        std::fs::create_dir_all(directory.path().join("data")).unwrap();
        setup(directory.path());
        let file = directory.path().join("sanctions.json");
        std::fs::write(&file, sanctions).unwrap();
        let file = file.display().to_string();
        let outcome = obdkit(
            &words(&file, "central", &["50:trouble-codes"], &[]),
            Fake::new(),
        );
        assert_eq!(outcome.code, 1, "{name}");
        assert_eq!(outcome.opened, None, "{name}");
        assert!(
            outcome.raw_sent.is_empty() && outcome.sent.is_empty(),
            "{name}"
        );
        assert!(!outcome.stderr.contains("stop:"), "{name}");
        assert!(
            outcome
                .stderr
                .contains("Nothing was opened and nothing was sent"),
            "{name}: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("entry `central` of"),
            "{name}: {}",
            outcome.stderr
        );
        outcome.stderr
    };
    let good = meanings();
    let digest = crate::digest::sha256_hex(good.as_bytes());
    let write = |name: &'static str, text: String| {
        move |directory: &std::path::Path| {
            std::fs::write(directory.join("data").join(name), &text).unwrap()
        }
    };
    // The file is not there.
    let why = refused(
        "meanings-missing",
        sanctions_pinning("data/meanings.json", &digest),
        &|_| {},
    );
    assert!(why.contains("data/meanings.json: No such file"), "{why}");
    // One byte changed, a byte added, and the pin of another file.
    for (name, text) in [
        (
            "meanings-changed",
            good.replacen("Made-up fault", "Made-up fauLt", 1),
        ),
        ("meanings-longer", format!("{good}\n")),
    ] {
        let has = crate::digest::sha256_hex(text.as_bytes());
        let why = refused(
            name,
            sanctions_pinning("data/meanings.json", &digest),
            &write("meanings.json", text),
        );
        assert!(
            why.contains(
                "its SHA-256 is not the one the entry pins, so it is not the file that was \
                 vetted"
            ),
            "{name}: {why}"
        );
        // Neither digest is printed: the pin is the operator's to write.
        assert!(
            !why.contains(&has[..16]) && !why.contains(&digest[..16]),
            "{why}"
        );
    }
    // A file that is too long, pinned with its digest, and one that is not text.
    let long = vec![b' '; 4 * 1024 * 1024 + 1];
    let why = refused(
        "meanings-long",
        sanctions_pinning("data/meanings.json", &crate::digest::sha256_hex(&long)),
        &|directory| std::fs::write(directory.join("data/meanings.json"), &long).unwrap(),
    );
    assert!(
        why.contains("a meanings file of more than 4194304 bytes is not read"),
        "{why}"
    );
    let binary = [0xFF, 0xFE, 0x7B];
    let why = refused(
        "meanings-binary",
        sanctions_pinning("data/meanings.json", &crate::digest::sha256_hex(&binary)),
        &|directory| std::fs::write(directory.join("data/meanings.json"), binary).unwrap(),
    );
    assert!(why.contains("not text in UTF-8"), "{why}");
    // A directory where the file should be.
    let why = refused(
        "meanings-directory",
        sanctions_pinning("data", &digest),
        &|_| {},
    );
    assert!(
        why.contains("not a regular file") || why.contains("Is a directory"),
        "{why}"
    );
    // A link, to the right bytes, is refused as a link.
    let why = refused(
        "meanings-link",
        sanctions_pinning("data/link.json", &digest),
        &|directory| {
            std::fs::write(directory.join("data/meanings.json"), meanings()).unwrap();
            std::os::unix::fs::symlink(
                directory.join("data/meanings.json"),
                directory.join("data/link.json"),
            )
            .unwrap();
        },
    );
    assert!(
        why.contains("a link, and a meanings file is read only as the file it is"),
        "{why}"
    );
    // A directory on the way that is a link into a place git tracks.
    let tracked = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let lib = std::fs::read(tracked.join("main.rs")).unwrap();
    let why = refused(
        "meanings-tracked-directory",
        sanctions_pinning("tracked/main.rs", &crate::digest::sha256_hex(&lib)),
        &|directory| std::os::unix::fs::symlink(&tracked, directory.join("tracked")).unwrap(),
    );
    assert!(
        why.contains("it is not read where git would track it"),
        "{why}"
    );
    // What the format refuses, with the digest right: a field it does not have, and a
    // character a text may not hold. An entry without provenance is the next test.
    for (name, text, expected) in [
        (
            "meanings-unknown-field",
            good.replacen("\"title\":", "\"request\": \"B9FC\",\n  \"title\":", 1),
            "the file has the field `request`, which a meanings file does not have",
        ),
        (
            "meanings-escape",
            good.replacen("Made-up fault", "Made-up \\u001b[2J fault", 1),
            "`text` of trouble code E003 of unit 50 holds the character U+001B",
        ),
    ] {
        let digest = crate::digest::sha256_hex(text.as_bytes());
        let why = refused(
            name,
            sanctions_pinning("data/meanings.json", &digest),
            &write("meanings.json", text.clone()),
        );
        assert!(why.contains(expected), "{name}: {why}");
        assert!(!why.contains('\u{1B}'), "{name}");
    }
}

#[test]
fn a_meanings_file_without_provenance_is_refused() {
    let mut file: Json = serde_json::from_str(&meanings()).unwrap();
    file["units"][0]["trouble_codes"][0]
        .as_object_mut()
        .unwrap()
        .remove("provenance");
    let text = serde_json::to_string(&file).unwrap();
    let (_directory, sanctions) = with_meanings("meanings-provenance", &text);
    let outcome = obdkit(
        &words(&sanctions, "central", &["50:trouble-codes"], &[]),
        Fake::new(),
    );
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.opened, None);
    assert!(
        outcome.stderr.contains(
            "trouble code E003 of unit 50 has no `provenance`: every entry of the file says \
             where it came from"
        ),
        "{}",
        outcome.stderr
    );
}

#[test]
fn a_meanings_file_where_git_tracks_it_is_refused() {
    // A sanctions file named in this crate's tracked sources, pinning a tracked file
    // with the right digest: refused for where it lies, before its bytes are read.
    let tracked = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let bytes = std::fs::read(tracked.join("main.rs")).unwrap();
    let sanctions = tracked.join("sanctions.json").display().to_string();
    let text = format!(
        "{{\"file\": \"main.rs\", \"sha256\": \"{}\"}}",
        crate::digest::sha256_hex(&bytes)
    );
    let pin =
        crate::meanings::Pin::read(serde_json::from_str(&text).unwrap(), "entry `x`").unwrap();
    let why = crate::meanings::Meanings::load(&pin, &sanctions, obdkit_stn::Framing::VolvoP1)
        .unwrap_err();
    assert!(
        why.contains("it is not read where git would track it"),
        "{why}"
    );
    assert!(why.contains("It belongs under local/"), "{why}");
}

#[test]
fn the_sanctions_file_takes_a_pin_and_nothing_more_about_meanings() {
    let digest = "ab".repeat(32);
    assert!(Sanctions::from_json(&sanctions_pinning("data/m.json", &digest)).is_ok());
    for (pin, expected) in [
        (
            format!("\"file\": \"data/m.json\", \"sha256\": \"{digest}\", \"reads\": []"),
            "has the field `reads`, which a sanctions file does not have",
        ),
        (
            "\"file\": \"data/m.json\"".to_owned(),
            "has no field `sha256`",
        ),
        (
            format!("\"file\": \"../m.json\", \"sha256\": \"{digest}\""),
            "is not the name of a file below the directory of the sanctions file",
        ),
        (
            format!(
                "\"file\": \"data/m.json\", \"sha256\": \"{}\"",
                digest.to_uppercase()
            ),
            "is not a SHA-256: 64 hex digits in lower case",
        ),
    ] {
        let text = sanctions().replacen(
            "\"framing\": \"volvo-p1\",",
            &format!("\"framing\": \"volvo-p1\", \"meanings\": {{ {pin} }},"),
            1,
        );
        let why = Sanctions::from_json(&text).unwrap_err();
        assert!(why.contains("`meanings` of entry `central`"), "{why}");
        assert!(why.contains(expected), "{why}");
    }
    let text = sanctions().replacen(
        "\"framing\": \"volvo-p1\",",
        "\"framing\": \"volvo-p1\", \"meanings\": \"data/m.json\",",
        1,
    );
    assert!(Sanctions::from_json(&text)
        .unwrap_err()
        .contains("`meanings` of entry `central` is not an object"));
}

#[test]
fn the_session_log_holds_the_meanings_masked_as_standard_output_is() {
    let (directory, file) = with_meanings("answers-meanings-log", &meanings());
    let outcome = obdkit_in(
        &words(&file, "central", &SEQUENCE, &[]),
        identified().raw(the_sequence_answered()),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let log = log_text(&directory);
    assert!(
        log.contains("E003: Made-up fault [source `made-up`, unverified]"),
        "{log}"
    );
    assert!(
        log.contains("Made-up serial byte: withheld, it can be an identifier"),
        "{log}"
    );
    for needle in ["= 82", "= 5A", "Made-up maker"] {
        assert!(!log.contains(needle), "{needle}");
    }
    nothing_identifying_in(&log);
}
