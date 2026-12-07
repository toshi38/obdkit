//! `obdkit raw-read`: the sanctions file and everything it cannot say, what is refused
//! before the adapter is opened, the check of the vehicle, the session, what is printed
//! of an answer, and every way the driver can refuse or fail.

use super::session_log::{check_envelope, git, kinds, TempDir};
use super::*;
use crate::args::{self, Command};
use crate::failure::Kind;
use crate::fake::RawScript;
use crate::rawread::{Read, Sanctions, What};

/// The identifier every request of the framing goes to.
const REQUEST_ID: u32 = 0x000F_FFFE;
/// The identifier the unit of the examples answers from.
const ANSWERS: u32 = 0x0120_0021;
/// The read of step 5b of `docs/first-vehicle.md`: block FB of the unit at 50.
const READ_BLOCK: [u8; 8] = [0xCB, 0x50, 0xB9, 0xFB, 0x00, 0x00, 0x00, 0x00];
/// An answer to it in the framing's form: a marker, the unit address, the service plus
/// 40, the block, and then data, here text that must not be printed.
const FIRST: [u8; 8] = [0x8F, 0x50, 0xF9, 0xFB, b'Z', b'Z', b'Z', b'F'];
const SECOND: [u8; 8] = [0x09, b'A', b'K', b'E', b'F', b'A', b'K', b'E'];
const LAST: [u8; 4] = [0x4A, 0x03, 0xE8, 0x7F];

/// A sanctions file with one entry that carries a vehicle identification number and
/// one that says the vehicle offers none.
pub(super) fn sanctions() -> String {
    format!(
        r#"{{
  "format": "obdkit-sanctions",
  "version": 1,
  "entries": [
    {{
      "name": "example",
      "vehicle": {{ "vin": "{vin}" }},
      "raw_protocol": "raw-hs-500-29bit",
      "framing": "volvo-p1",
      "units": [
        {{ "address": "50", "answers_from": "01200021", "blocks": ["FB", "F5"],
          "identifiers": [ {{ "from": "0100", "to": "01FF" }} ], "trouble_codes": true }},
        {{ "address": "40", "answers_from": "01200005", "blocks": ["FB"] }}
      ]
    }},
    {{
      "name": "no-vin",
      "vehicle": {{ "offers_no_vin": true }},
      "raw_protocol": "raw-hs-500-29bit",
      "framing": "volvo-p1",
      "units": [ {{ "address": "50", "answers_from": "01200021", "blocks": ["FB"] }} ]
    }}
  ]
}}"#,
        vin = std::str::from_utf8(FAKE_VIN).unwrap()
    )
}

/// A directory with a sanctions file in it.
pub(super) fn with_file(name: &str, text: &str) -> (TempDir, String) {
    let directory = TempDir::new(name);
    let file = directory.path().join("sanctions.json");
    std::fs::write(&file, text).unwrap();
    let file = file.display().to_string();
    (directory, file)
}

/// `raw-read` with `words` (the entry and the reads) under the sanctions file `file`.
fn raw_read(file: &str, words: &[&str], more: &[&str], fake: Fake) -> Outcome {
    let words: Vec<&str> = ["raw-read"]
        .into_iter()
        .chain(words.iter().copied())
        .chain(["--sanctions", file, "--interval", "0"])
        .chain(HS)
        .chain(more.iter().copied())
        .collect();
    obdkit(&words, fake)
}

/// The requests that read the vehicle identification number, answered with `vin`.
fn identified_as(vin: &[u8]) -> Fake {
    Fake::new()
        .on(functional(), &[0x09, 0x00], &[(0x7E8, &FOUR_TYPES)])
        .on(
            functional(),
            &[0x09, 0x02],
            &[(0x7E8, &message(&[0x49, 0x02, 0x01], vin, 0))],
        )
}

/// The vehicle of the entry `example`.
pub(super) fn identified() -> Fake {
    identified_as(FAKE_VIN)
}

/// A session in which the read of step 5b is answered in the framing's form.
pub(super) fn answered() -> RawScript {
    RawScript::entered().on(
        &READ_BLOCK,
        &[(ANSWERS, &FIRST), (ANSWERS, &SECOND), (ANSWERS, &LAST)],
    )
}

/// Nothing of the answer's data, and nothing of the vehicle identification number
/// after its first three characters, is in `text`.
fn nothing_of_the_vehicle_in(text: &str) {
    for needle in [
        "FAKE",
        "46 41 4B 45",
        "46414B45",
        "5A 5A 5A 46",
        "03 E8 7F",
        "8F 50 F9 FB",
    ] {
        assert!(!text.contains(needle), "`{needle}` in {text}");
    }
}

// ---- the command line

fn parse(words: &[&str]) -> Result<args::Invocation, Failure> {
    args::parse(words.iter().map(OsString::from))
}

#[test]
fn a_raw_read_names_an_entry_and_what_to_read_now() {
    let invocation = parse(&with(
        &[
            "raw-read",
            "example",
            "50:block:FB",
            "50:identifier:01a0",
            "40:trouble-codes",
            "--sanctions",
            "local/other.json",
            "--session-limit",
            "30",
            "--prove-read-path",
        ],
        &HS,
    ))
    .unwrap();
    assert_eq!(
        invocation.command,
        Command::RawRead {
            entry: "example".into(),
            reads: vec![
                Read {
                    unit: 0x50,
                    what: What::Block(0xFB)
                },
                Read {
                    unit: 0x50,
                    what: What::Identifier(0x01A0)
                },
                Read {
                    unit: 0x40,
                    what: What::TroubleCodes
                },
            ],
            sanctions: Some("local/other.json".into()),
            limit_s: 30,
            prove_read_path: true,
        }
    );
    assert_eq!(invocation.command.name(), "raw-read");
    let plain = parse(&with(&["raw-read", "example", "50:block:FB"], &HS)).unwrap();
    assert_eq!(
        plain.command,
        Command::RawRead {
            entry: "example".into(),
            reads: vec![Read {
                unit: 0x50,
                what: What::Block(0xFB)
            }],
            sanctions: None,
            limit_s: 5,
            prove_read_path: false,
        }
    );
    assert_eq!(
        crate::rawread::DEFAULT_SANCTIONS_FILE,
        "local/sanctions.json"
    );
}

#[test]
fn a_raw_read_that_names_nothing_readable_is_refused_before_anything_is_opened() {
    let bad: &[(&[&str], &str)] = &[
        (&["raw-read"], "needs the name of an entry"),
        (&["raw-read", "example"], "give at least a read"),
        (
            &["raw-read", "an entry", "50:block:FB"],
            "is not the name of an entry",
        ),
        (
            &["raw-read", "../x", "50:block:FB"],
            "is not the name of an entry",
        ),
        (&["raw-read", "50:block:FB"], "is not the name of an entry"),
        (&["raw-read", "example", "50:block"], "is not a read"),
        (&["raw-read", "example", "50:block:F"], "is not a read"),
        (&["raw-read", "example", "50:block:FB:00"], "is not a read"),
        (&["raw-read", "example", "5:block:FB"], "is not a read"),
        (&["raw-read", "example", "050:block:FB"], "is not a read"),
        (
            &["raw-read", "example", "50:identifier:01"],
            "is not a read",
        ),
        (
            &["raw-read", "example", "50:identifier:01A0:01"],
            "is not a read",
        ),
        (
            &["raw-read", "example", "50:trouble-codes:1B"],
            "is not a read",
        ),
        (&["raw-read", "example", "50:codes"], "is not a read"),
        // Nothing but the three reads has a word: no service, no bytes of a frame.
        (&["raw-read", "example", "50:service:B9"], "is not a read"),
        (&["raw-read", "example", "50:write:FB"], "is not a read"),
        (
            &["raw-read", "example", "50:frame:CB50B9FB00000000"],
            "is not a read",
        ),
        (
            &["raw-read", "example", "CB50B9FB00000000"],
            "is not a read",
        ),
        (
            &["raw-read", "example", "50:block:FB", "50:block:fb"],
            "given twice",
        ),
        (
            &["raw-read", "example", "50:block:FB", "--session-limit", "0"],
            "seconds from 1 to 600",
        ),
        (
            &[
                "raw-read",
                "example",
                "50:block:FB",
                "--session-limit",
                "601",
            ],
            "seconds from 1 to 600",
        ),
        (
            &["raw-read", "example", "50:block:FB", "--sanctions", ""],
            "takes a file",
        ),
        (
            &[
                "raw-read",
                "example",
                "50:block:FB",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "--raw-protocol does not apply to raw-read",
        ),
        (
            &["raw-read", "example", "50:block:FB", "--frames", "1"],
            "--frames does not apply to raw-read",
        ),
        (
            &["raw-read", "example", "50:block:FB", "--capture-dir", "x"],
            "--capture-dir does not apply to raw-read",
        ),
        (
            &["raw-read", "example", "50:block:FB", "--request", "7E0"],
            "--request does not apply to raw-read",
        ),
    ];
    for (words, said) in bad {
        let error = parse(&with(words, &HS)).unwrap_err();
        assert_eq!(error.kind, Kind::Usage, "{words:?}");
        assert!(error.message.contains(said), "{words:?}: {}", error.message);
    }
    let error = parse(&["raw-read", "example", "50:block:FB"]).unwrap_err();
    assert!(
        error.message.contains("needs --protocol"),
        "{}",
        error.message
    );
    // Seventeen reads are one too many.
    let reads: Vec<String> = (0..17)
        .map(|block| format!("50:identifier:01{block:02X}"))
        .collect();
    let words: Vec<&str> = ["raw-read", "example"]
        .into_iter()
        .chain(reads.iter().map(String::as_str))
        .chain(HS)
        .collect();
    assert!(parse(&words).unwrap_err().message.contains("at most 16"));
    assert!(parse(&words[..words.len() - 3]).is_err());
    for option in ["--sanctions", "--session-limit"] {
        let error = parse(&with(&["obd-pids", option, "1"], &HS)).unwrap_err();
        assert_eq!(
            error.message,
            format!("{option} does not apply to obd-pids")
        );
    }
}

#[test]
fn the_frames_of_the_three_reads_are_the_ones_the_public_description_gives() {
    for (word, expected) in [
        ("50:block:FB", [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0]),
        ("50:block:F5", [0xCB, 0x50, 0xB9, 0xF5, 0, 0, 0, 0]),
        (
            "50:identifier:01A0",
            [0xCD, 0x50, 0xA6, 0x01, 0xA0, 0x01, 0, 0],
        ),
        ("50:trouble-codes", [0xCB, 0x50, 0xAE, 0x1B, 0, 0, 0, 0]),
        ("40:block:FB", [0xCB, 0x40, 0xB9, 0xFB, 0, 0, 0, 0]),
    ] {
        let (_directory, file) =
            with_file(&format!("frames-{}", word.replace(':', "-")), &sanctions());
        // Nothing is heard in the window: the frame went out, and the command says
        // that this shows nothing.
        let fake = identified().raw(RawScript::entered().on(&expected, &[]));
        let outcome = raw_read(&file, &["example", word], &[], fake);
        assert_eq!(
            outcome.raw_sent,
            [(REQUEST_ID, expected.to_vec())],
            "{word}"
        );
        assert_eq!(outcome.code, 1, "{word}");
    }
    assert_eq!(READ_BLOCK, [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0]);
}

// ---- the read of step 5b

#[test]
fn one_read_of_one_unit_is_sent_under_a_sanction_that_names_only_that_read() {
    let (_directory, file) = with_file("raw-5b", &sanctions());
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &[],
        identified().raw(answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        format!(
            "Raw read under entry `example` of {file}\n\
             Vehicle: its identification number over OBD service 09 is the one of the entry \
             (ZZZ**************)\n\
             Raw session on raw-hs-500-29bit: raw high speed CAN (pins 6 and 14), 500 kbps, \
             29-bit identifiers, preset 32, framing volvo-p1, for at most 5 s\n\
             Bit rate check: the bus was heard\n\
             Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n\
             \x20 3 frames from 01200021, of 8, 8, 4 bytes\n\
             \x20 The data of the answer is not shown: it can hold identifiers\n\
             \x20 Answered by the addressed unit in the framing's form: yes. The first frame \
             carries the unit address 50, F9 (service B9 plus 40) and the block FB\n\
             \x20 Joined: one message of 15 bytes from 3 frames\n\
             \x20 Identity block: 13 bytes behind the block number. None of it is decoded: \
             the public descriptions put a vehicle identification number in it. Its length \
             is not checked against anything: a frame lost from the answer shortens it \
             without a sign (#147)\n\
             Session closed: the adapter is back on hs-can-500\n\
             Read path check: not made (--prove-read-path makes it)\n"
        )
    );
    nothing_of_the_vehicle_in(&outcome.stdout);
    nothing_of_the_vehicle_in(&outcome.stderr);
    assert!(outcome.stderr.contains("note: identifiers are masked"));
    assert!(!outcome.stderr.contains("stop:"));

    // The vehicle is asked for its number over the checked read path, then the
    // session, and one frame goes out in it.
    assert_eq!(
        outcome.sent,
        [(0x7DF, vec![0x09, 0x00]), (0x7DF, vec![0x09, 0x02])]
    );
    assert_eq!(outcome.raw_sent, [(REQUEST_ID, READ_BLOCK.to_vec())]);
    assert!(outcome.at("select HsCan500Kbps") < outcome.at("request 7DF [09, 00]"));
    assert!(outcome.at("request 7DF [09, 02]") < outcome.at("raw session for 5s"));
    assert!(outcome.at("raw session for 5s") < outcome.at("raw frame 000FFFFE"));
    assert!(outcome.at("raw frame 000FFFFE") < outcome.at("raw session closed"));
    // Everything is announced before the first request.
    for announced in [
        "protocol hs-can-500: high speed CAN (pins 6 and 14), 500 kbps, 11-bit identifiers",
        "first the vehicle identification number is read with OBD service 09 on the \
         functional address 7DF. The session is entered only if it is the one of entry \
         `example`",
        "then a raw session on raw-hs-500-29bit",
        "It is entered only if the bus is heard at that bit rate",
        "raw frame `CB 50 B9 FB 00 00 00 00` to 000FFFFE (unit 50, block FB); answers are \
         taken from 01200021",
    ] {
        assert!(
            outcome.at(announced) < outcome.at("request 7DF [09, 00]"),
            "{announced}"
        );
    }

    // The sanction of the session is exactly what the driver would be given by hand
    // for this one read: not the other block, the identifiers or the trouble codes of
    // the entry, and not its other unit.
    let by_hand = RawSanction::new(obdkit_stn::RawProtocol::HsCan500Kbps29Bit)
        .reads(
            obdkit_stn::Framing::VolvoP1.request_id(),
            obdkit_stn::Framing::VolvoP1,
            &[obdkit_stn::UnitReads::of(0x50).block(0xFB)],
        )
        .unwrap()
        .answers_from(obdkit_stn::IdFilter::exactly(
            CanId::extended(ANSWERS).unwrap(),
        ))
        .unwrap();
    assert_eq!(outcome.sanctions, [format!("{by_hand:?}")]);
}

#[test]
fn a_raw_read_in_json_has_counts_and_lengths_and_the_proof() {
    let (_directory, file) = with_file("raw-json", &sanctions());
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--json", "--session-limit", "9"],
        identified().raw(answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    nothing_of_the_vehicle_in(&outcome.stdout);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "raw-read",
            "protocol": "hs-can-500",
            "sanctions_file": file,
            "entry": "example",
            "vehicle": { "identified_by": "obd-vin", "vin": "ZZZ**************" },
            "raw_protocol": "raw-hs-500-29bit",
            "preset": 32,
            "framing": "volvo-p1",
            "session_limit_s": 9,
            "bus_heard": true,
            "reads": [{
                "unit": "50",
                "block": "FB",
                "to": "000FFFFE",
                "frame": "CB 50 B9 FB 00 00 00 00",
                "answers_from": "01200021",
                "answers": [{ "identifier": "01200021", "frames": 3, "bytes": [8, 8, 4] }],
                "answered_in_form": true,
                "form": "Answered by the addressed unit in the framing's form: yes. The \
                         first frame carries the unit address 50, F9 (service B9 plus 40) \
                         and the block FB",
                "message": { "joined": true, "bytes": 15 },
                "decoded": { "kind": "identity", "bytes": 13, "length_checked": false },
            }],
            "session_closed": { "confirmed": true },
            "read_path_check": { "made": false },
            "interrupted": false,
            "strays": [],
            "identifiers_masked": true,
        })
    );
    assert!(outcome
        .log
        .iter()
        .any(|line| line.starts_with("raw session for 9s")));
}

#[test]
fn the_answer_is_printed_as_bytes_only_with_show_identifiers() {
    let (_directory, file) = with_file("raw-shown", &sanctions());
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--show-identifiers"],
        identified().raw(answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.contains(
            "  3 frames from 01200021, of 8, 8, 4 bytes\n\
             \x20   01200021: 8F 50 F9 FB 5A 5A 5A 46\n\
             \x20   01200021: 09 41 4B 45 46 41 4B 45\n\
             \x20   01200021: 4A 03 E8 7F\n\
             \x20 Answered by the addressed unit in the framing's form: yes."
        ),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stdout.contains("(ZZZFAKEFAKEFAKEZZ)"));
    assert!(!outcome.stdout.contains("not shown"));
    assert!(outcome
        .stderr
        .contains("note: identifiers are printed in full"));

    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--show-identifiers", "--json"],
        identified().raw(answered()),
    );
    let report = outcome.json();
    assert_eq!(report["identifiers_masked"], false);
    assert_eq!(report["vehicle"]["vin"], "ZZZFAKEFAKEFAKEZZ");
    assert_eq!(
        report["reads"][0]["frame_data"],
        json!([
            { "identifier": "01200021", "data": "8F 50 F9 FB 5A 5A 5A 46" },
            { "identifier": "01200021", "data": "09 41 4B 45 46 41 4B 45" },
            { "identifier": "01200021", "data": "4A 03 E8 7F" },
        ])
    );
}

#[test]
fn several_reads_go_out_one_after_the_other_each_named_in_the_sanction() {
    let (_directory, file) = with_file("raw-several", &sanctions());
    let by_identifier = [0xCD, 0x50, 0xA6, 0x01, 0xA0, 0x01, 0, 0];
    let codes = [0xCB, 0x50, 0xAE, 0x1B, 0, 0, 0, 0];
    let other_unit = [0xCB, 0x40, 0xB9, 0xFB, 0, 0, 0, 0];
    let script = RawScript::entered()
        .on(
            &by_identifier,
            &[(ANSWERS, &[0xCD, 0x50, 0xE6, 0x01, 0xA0, 0x07])],
        )
        .on(&codes, &[(ANSWERS, &[0xCB, 0x50, 0xEE, 0x1B])])
        .on(
            &other_unit,
            &[(0x0120_0005, &[0xCC, 0x40, 0xF9, 0xFB, 0x01])],
        );
    let outcome = raw_read(
        &file,
        &[
            "example",
            "50:identifier:01A0",
            "50:trouble-codes",
            "40:block:FB",
        ],
        &[],
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}\n{}", outcome.stdout, outcome.stderr);
    for said in [
        "Unit 50, identifier 01A0: `CD 50 A6 01 A0 01 00 00` to 000FFFFE\n  1 frame from \
         01200021, of 6 bytes\n",
        "The first frame carries the unit address 50, E6 (service A6 plus 40) and the \
         identifier 01A0\n",
        "Unit 50, the trouble codes: `CB 50 AE 1B 00 00 00 00` to 000FFFFE\n  1 frame from \
         01200021, of 4 bytes\n",
        "The first frame carries the unit address 50, EE (service AE plus 40) and the \
         sub-function 1B\n",
        "Unit 40, block FB: `CB 40 B9 FB 00 00 00 00` to 000FFFFE\n  1 frame from 01200005, \
         of 5 bytes\n",
    ] {
        assert!(outcome.stdout.contains(said), "{said}\n{}", outcome.stdout);
    }
    let by_hand = RawSanction::new(obdkit_stn::RawProtocol::HsCan500Kbps29Bit)
        .reads(
            obdkit_stn::Framing::VolvoP1.request_id(),
            obdkit_stn::Framing::VolvoP1,
            &[
                obdkit_stn::UnitReads::of(0x50)
                    .identifiers(0x01A0..=0x01A0)
                    .trouble_codes(),
                obdkit_stn::UnitReads::of(0x40).block(0xFB),
            ],
        )
        .unwrap()
        .answers_from(obdkit_stn::IdFilter::exactly(
            CanId::extended(ANSWERS).unwrap(),
        ))
        .unwrap()
        .answers_from(obdkit_stn::IdFilter::exactly(
            CanId::extended(0x0120_0005).unwrap(),
        ))
        .unwrap();
    assert_eq!(outcome.sanctions, [format!("{by_hand:?}")]);
}

// ---- an answer that does not show what it must

#[test]
fn an_empty_answer_shows_nothing_and_stops_the_procedure() {
    let (directory, file) = with_file("raw-empty", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "50:block:F5",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    let fake = identified().raw(RawScript::entered().on(&READ_BLOCK, &[]));
    let outcome = obdkit_in(&words, fake, &directory.env());
    assert_eq!(outcome.code, 1);
    // The report is printed with the caveat of the driver's documentation in place.
    assert!(
        outcome.stdout.contains(
            "Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n\
             \x20 No frame was heard in the response window. That does not show that the unit \
             was asked and stayed silent: until an answer in the framing has shown that the \
             adapter sends a frame as it is written (#116), the adapter may have put another \
             frame on the bus, or dropped the answers\n"
        ),
        "{}",
        outcome.stdout
    );
    // The second read was not sent.
    assert!(outcome.stdout.contains(
        "Unit 50, block F5: `CB 50 B9 F5 00 00 00 00` to 000FFFFE\n  not sent: an earlier \
         read of the session stopped it\n"
    ));
    assert_eq!(outcome.raw_sent.len(), 1);
    assert!(outcome
        .stdout
        .contains("Session closed: the adapter is back on hs-can-500"));
    assert!(outcome.stderr.contains(
        "error: the raw read of unit 50, block FB did not show that the frame went out as \
         written: no frame was heard in the response window, which does not show that the \
         unit was asked. Do not send a second read to find out."
    ));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    let events = directory.events();
    let finished = events.last().unwrap();
    assert_eq!(finished["stop"], true);
    assert_eq!(finished["kind"], "not-shown");
}

#[test]
fn an_answer_that_is_not_the_addressed_units_in_the_framings_form_stops_the_procedure() {
    type Frames<'a> = Vec<(u32, &'a [u8])>;
    let cases: Vec<(&str, Frames, &str)> = vec![
        // A refusal in the framing: 7F where the service plus 40 stands.
        (
            "refusal",
            vec![(ANSWERS, &[0xCC, 0x50, 0x7F, 0xB9, 0x12])],
            "NO. The first frame does not carry the unit address 50, F9 (service B9 plus 40) \
             and the block FB",
        ),
        (
            "other-unit",
            vec![(ANSWERS, &[0xCC, 0x51, 0xF9, 0xFB, 0x01])],
            "NO. The first frame does not carry",
        ),
        (
            "other-block",
            vec![(ANSWERS, &[0xCC, 0x50, 0xF9, 0xFC, 0x01])],
            "NO. The first frame does not carry",
        ),
        // The bytes one place to the left, as if the first byte were missing: the
        // unit address stands where the marker does, and starts no message.
        (
            "shifted",
            vec![(ANSWERS, &[0x50, 0xF9, 0xFB, 0x01, 0x02])],
            "NO. The first frame does not start a message of the framing",
        ),
        (
            "short",
            vec![(ANSWERS, &[0xCA, 0x50, 0xF9])],
            "NO. The first frame is too short, or counts too few bytes, to carry",
        ),
        (
            "no-data",
            vec![(ANSWERS, &[])],
            "NO. The first frame does not start a message of the framing",
        ),
        // A good first frame, and then a frame from the other unit the session reads.
        (
            "other-identifier",
            vec![(ANSWERS, &FIRST), (0x0120_0005, &SECOND)],
            "NO. A frame came from another identifier than 01200021",
        ),
        // A good frame that is not the first.
        (
            "second",
            vec![(ANSWERS, &SECOND), (ANSWERS, &FIRST)],
            "NO. The first frame does not start a message of the framing",
        ),
    ];
    for (name, answers, said) in cases {
        let (_directory, file) = with_file(&format!("raw-form-{name}"), &sanctions());
        let fake = identified().raw(RawScript::entered().on(&READ_BLOCK, &answers));
        let outcome = raw_read(&file, &["example", "50:block:FB", "40:block:FB"], &[], fake);
        assert_eq!(outcome.code, 1, "{name}");
        assert!(
            outcome.stdout.contains(&format!(
                "Answered by the addressed unit in the framing's form: {said}"
            )),
            "{name}: {}",
            outcome.stdout
        );
        assert!(
            outcome
                .stdout
                .contains("Unit 40, block FB: `CB 40 B9 FB 00 00 00 00` to 000FFFFE\n  not sent"),
            "{name}"
        );
        assert_eq!(outcome.raw_sent.len(), 1, "{name}");
        assert!(
            outcome.stderr.contains(
                "error: the raw read of unit 50, block FB did not show that the frame went \
                 out as written: the answer is not the addressed unit's in the framing's \
                 form. Do not send a second read to find out."
            ),
            "{name}: {}",
            outcome.stderr
        );
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        nothing_of_the_vehicle_in(&outcome.stdout);
    }
}

// ---- every refusal and failure of the driver

fn can_error() -> obdkit_stn::Error {
    obdkit_stn::Error::Fault {
        command: "STPX h:000FFFFE, d:CB50B9FB00000000, t:200".into(),
        fault: Fault::CanError,
    }
}

#[test]
fn a_session_the_driver_does_not_enter_sends_nothing_and_stops_the_procedure() {
    let silent = "nothing was heard on the bus at the bit rate of preset 32";
    let cases: Vec<(&str, obdkit_stn::Error, String, &str)> = vec![
        (
            "silent",
            obdkit_stn::Error::RequestRefused(silent.into()),
            format!(
                "error: refused: the raw session was not entered, and nothing was sent: \
                 {silent}. A session is entered only when the bus is heard at the bit rate \
                 of the raw preset."
            ),
            "driver",
        ),
        (
            "rx",
            obdkit_stn::Error::Fault {
                command: "STM 3".into(),
                fault: Fault::RxError,
            },
            "error: the raw session was not entered, and nothing was sent in it.\n`STM 3`: \
             CAN receive error (wrong bit rate?)"
                .into(),
            "driver",
        ),
        (
            "line",
            obdkit_stn::Error::Reassembly(
                obdkit_stn::Detail::quote("012000218ZZZFAKEF")
                    .and(obdkit_stn::Detail::words(": not a CAN frame")),
            ),
            "error: the raw session was not entered, and nothing was sent in it.\nbad \
             response framing: <withheld: 1 line, 17 characters>: not a CAN frame (what the \
             adapter printed is withheld"
                .into(),
            "driver",
        ),
        (
            "restart",
            obdkit_stn::Error::AdapterReset,
            "error: the raw session was not entered, and nothing was sent in it.\nthe \
             adapter restarted and lost its settings"
                .into(),
            "adapter-restart",
        ),
        (
            "timeout",
            obdkit_stn::Error::Timeout {
                command: "STP 32".into(),
            },
            "error: the raw session was not entered, and nothing was sent in it.\ntimeout: \
             the adapter did not finish `STP 32` in time"
                .into(),
            "timeout",
        ),
    ];
    for (name, error, said, kind) in cases {
        let (directory, file) = with_file(&format!("raw-entry-{name}"), &sanctions());
        let words = [
            "raw-read",
            "example",
            "50:block:FB",
            "--sanctions",
            &file,
            "--interval",
            "0",
            "--protocol",
            "hs-can-500",
        ];
        let fake = identified().raw(RawScript::not_entered(error));
        let outcome = obdkit_in(&words, fake, &directory.env());
        assert_eq!(outcome.code, 1, "{name}");
        assert!(outcome.stdout.is_empty(), "{name}: {}", outcome.stdout);
        assert!(outcome.stderr.contains(&said), "{name}: {}", outcome.stderr);
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        assert!(outcome.raw_sent.is_empty(), "{name}");
        nothing_of_the_vehicle_in(&outcome.stderr);
        let events = directory.events();
        assert_eq!(
            kinds(&events),
            [
                "command-started",
                "protocol-selected",
                "request",
                "request",
                "raw-session",
                "command-finished",
            ],
            "{name}"
        );
        assert_eq!(events[4]["stage"], "not-entered", "{name}");
        assert_eq!(events[5]["stop"], true, "{name}");
        assert_eq!(events[5]["kind"], kind, "{name}");
    }
}

#[test]
fn an_exchange_that_fails_ends_the_reads_and_stops_the_procedure() {
    let cases: Vec<(&str, obdkit_stn::Error, &str, &str)> = vec![
        (
            "can",
            can_error(),
            "error: the raw read of unit 50, block FB failed. The frame may have been sent. \
             The session sent nothing after it.\nCAN error on `STPX h:000FFFFE, \
             d:CB50B9FB00000000, t:200`",
            "can-error",
        ),
        (
            "outside",
            obdkit_stn::Error::UnexpectedReply {
                command: "raw frame to 000FFFFE".into(),
                reply: obdkit_stn::Detail::words(
                    "a frame from 01200099, which the sanction expects no answers from",
                ),
            },
            "The session sent nothing after it.\n`raw frame to 000FFFFE`: unexpected reply: a \
             frame from 01200099, which the sanction expects no answers from",
            "driver",
        ),
        (
            "line",
            obdkit_stn::Error::Reassembly(
                obdkit_stn::Detail::quote("012000218ZZZFAKEF")
                    .and(obdkit_stn::Detail::words(": not a CAN frame")),
            ),
            "The session sent nothing after it.\nbad response framing: <withheld: 1 line, 17 \
             characters>: not a CAN frame (what the adapter printed is withheld",
            "driver",
        ),
        (
            "restart",
            obdkit_stn::Error::AdapterReset,
            "The session sent nothing after it.\nthe adapter restarted and lost its settings",
            "adapter-restart",
        ),
        (
            "timeout",
            obdkit_stn::Error::Timeout {
                command: "STPX h:000FFFFE, d:CB50B9FB00000000, t:200".into(),
            },
            "The session sent nothing after it.\ntimeout: the adapter did not finish",
            "timeout",
        ),
        // The session's own refusals: the time limit, and a frame the driver does not
        // admit. Nothing was sent for them.
        (
            "limit",
            obdkit_stn::Error::RequestRefused(
                "the time limit of the session has passed: close the session".into(),
            ),
            "error: refused: the driver did not send the raw read of unit 50, block FB: the \
             time limit of the session has passed: close the session. The session sent \
             nothing after it.",
            "driver",
        ),
        (
            "not-admitted",
            obdkit_stn::Error::RequestRefused(
                "the sanction does not name this read of service B9 for unit 50".into(),
            ),
            "error: refused: the driver did not send the raw read of unit 50, block FB: the \
             sanction does not name this read",
            "driver",
        ),
    ];
    for (name, error, said, kind) in cases {
        let (directory, file) = with_file(&format!("raw-exchange-{name}"), &sanctions());
        let words = [
            "raw-read",
            "example",
            "50:block:FB",
            "50:block:F5",
            "--sanctions",
            &file,
            "--interval",
            "0",
            "--protocol",
            "hs-can-500",
        ];
        let fake = identified().raw(RawScript::entered().fails(&READ_BLOCK, error));
        let outcome = obdkit_in(&words, fake, &directory.env());
        assert_eq!(outcome.code, 1, "{name}");
        assert!(outcome.stderr.contains(said), "{name}: {}", outcome.stderr);
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        // The report says what happened to each read, and that the session was left.
        assert!(
            outcome
                .stdout
                .contains("Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n  error: "),
            "{name}: {}",
            outcome.stdout
        );
        assert!(
            outcome.stdout.contains("  not sent: an earlier read"),
            "{name}"
        );
        assert!(outcome.stdout.contains("Session closed"), "{name}");
        assert_eq!(outcome.raw_sent.len(), 1, "{name}");
        nothing_of_the_vehicle_in(&outcome.stdout);
        nothing_of_the_vehicle_in(&outcome.stderr);
        let events = directory.events();
        let finished = events.last().unwrap();
        assert_eq!(finished["stop"], true, "{name}");
        assert_eq!(finished["kind"], kind, "{name}");
    }
}

#[test]
fn a_leave_that_is_not_confirmed_stops_the_procedure_even_after_a_good_answer() {
    let (_directory, file) = with_file("raw-close", &sanctions());
    let fake = identified().raw(answered().closing_fails(obdkit_stn::Error::AdapterReset));
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], fake);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stdout
        .contains("Answered by the addressed unit in the framing's form: yes"));
    assert!(outcome
        .stdout
        .contains("Leaving the session was NOT confirmed: the adapter restarted"));
    assert!(outcome.stderr.contains(
        "error: leaving the raw session was not confirmed, so the adapter is not as the \
         driver believes. On a vehicle: pull the adapter out of the diagnostic connector."
    ));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--json"],
        identified().raw(answered().closing_fails(can_error())),
    );
    assert_eq!(outcome.json()["session_closed"]["confirmed"], false);
}

// ---- the vehicle

#[test]
fn another_vehicle_than_the_entrys_gets_no_session() {
    let (directory, file) = with_file("raw-other-vehicle", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    // No raw session is scripted: asking for one would fail the test.
    let outcome = obdkit_in(
        &words,
        identified_as(b"ZZZANDERANDERANDE"),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.stdout.is_empty());
    assert!(
        outcome.stderr.contains(
            "error: this is not the vehicle of entry `example`: 7E8 gives the vehicle \
             identification number ZZZ**************. The raw session was not entered, and \
             nothing was sent in it."
        ),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("ANDER") && !outcome.stderr.contains("FAKE"));
    assert!(outcome.raw_sent.is_empty() && outcome.sanctions.is_empty());
    // A refusal by the sanctions file is no failure of a step: the line is not there.
    assert!(!outcome.stderr.contains("stop:"), "{}", outcome.stderr);
    let events = directory.events();
    let finished = events.last().unwrap();
    assert_eq!(finished["kind"], "sanction");
    assert_eq!(finished["stop"], false);
    assert!(!finished["error"].as_str().unwrap().contains("ANDER"));
}

#[test]
fn a_vehicle_that_cannot_be_held_against_the_entry_gets_no_session() {
    let no_types: &[u8] = &[0x49, 0x00, 0x00, 0x00, 0x00, 0x00];
    let cases: Vec<(&str, Fake, &str)> = vec![
        (
            "not-offered",
            Fake::new().on(functional(), &[0x09, 0x00], &[(0x7E8, no_types)]),
            "the vehicle offers no vehicle identification number over OBD service 09, so it \
             cannot be held against the one of entry `example`",
        ),
        (
            "silent",
            Fake::new().on(functional(), &[0x09, 0x00], &[]),
            "the vehicle offers no vehicle identification number over OBD service 09",
        ),
        (
            "not-answered",
            Fake::new()
                .on(functional(), &[0x09, 0x00], &[(0x7E8, &FOUR_TYPES)])
                .on(functional(), &[0x09, 0x02], &[]),
            "7E8 lists the vehicle identification number and did not answer for it",
        ),
        (
            "refused",
            Fake::new()
                .on(functional(), &[0x09, 0x00], &[(0x7E8, &FOUR_TYPES)])
                .on(functional(), &[0x09, 0x02], &[(0x7E8, &[0x7F, 0x09, 0x12])]),
            "7E8 did not give its vehicle identification number",
        ),
        // Two control units offer one, and only one of them gives the entry's.
        (
            "two-units",
            Fake::new()
                .on(
                    functional(),
                    &[0x09, 0x00],
                    &[(0x7E8, &FOUR_TYPES), (0x7E9, &FOUR_TYPES)],
                )
                .on(
                    functional(),
                    &[0x09, 0x02],
                    &[
                        (0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0)),
                        (
                            0x7E9,
                            &message(&[0x49, 0x02, 0x01], b"ZZZANDERANDERANDE", 0),
                        ),
                    ],
                ),
            "this is not the vehicle of entry `example`: 7E9 gives",
        ),
        // A control unit that does not list the number and gives another one all the
        // same.
        (
            "unlisted",
            Fake::new()
                .on(
                    functional(),
                    &[0x09, 0x00],
                    &[(0x7E8, &FOUR_TYPES), (0x7E9, no_types)],
                )
                .on(
                    functional(),
                    &[0x09, 0x02],
                    &[
                        (0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0)),
                        (
                            0x7E9,
                            &message(&[0x49, 0x02, 0x01], b"ZZZANDERANDERANDE", 0),
                        ),
                    ],
                ),
            "this is not the vehicle of entry `example`: 7E9 gives",
        ),
        (
            "list-unreadable",
            Fake::new().on(functional(), &[0x09, 0x00], &[(0x7E8, &[0x7F, 0x09, 0x12])]),
            "7E8 did not say which information types of service 09 it supports",
        ),
    ];
    for (name, fake, said) in cases {
        let (_directory, file) = with_file(&format!("raw-vehicle-{name}"), &sanctions());
        let outcome = raw_read(&file, &["example", "50:block:FB"], &[], fake);
        assert_eq!(outcome.code, 1, "{name}");
        assert!(outcome.stderr.contains(said), "{name}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains("The raw session was not entered"),
            "{name}"
        );
        assert!(
            outcome.sanctions.is_empty() && outcome.raw_sent.is_empty(),
            "{name}"
        );
        assert!(!outcome.stderr.contains("stop:"), "{name}");
        nothing_of_the_vehicle_in(&outcome.stderr);
    }
    // The adapter failing while the vehicle is asked is a failure of the adapter.
    let (_directory, file) = with_file("raw-vehicle-can", &sanctions());
    let fake = Fake::new().fails(
        functional(),
        &[0x09, 0x00],
        obdkit_stn::Error::Fault {
            command: driver_command(&functional(), &[0x09, 0x00]),
            fault: Fault::CanError,
        },
    );
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], fake);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("error: CAN error on `STPX h:7DF, d:0900`"));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    assert!(outcome.sanctions.is_empty());
}

#[test]
fn an_entry_without_a_number_is_only_for_a_vehicle_that_answers_and_offers_none() {
    let no_types: &[u8] = &[0x49, 0x00, 0x00, 0x00, 0x00, 0x00];
    type Script = fn(Fake) -> Fake;
    // A control unit answers service 09 and lists no number, or none answers service
    // 09 and one answers `01 00`.
    let lists_none: Script = |fake| {
        fake.on(
            functional(),
            &[0x09, 0x00],
            &[(0x7E8, &[0x49, 0, 0, 0, 0, 0])],
        )
    };
    let answers_01: Script = |fake| {
        fake.on(functional(), &[0x09, 0x00], &[]).on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])],
        )
    };
    let _ = no_types;
    for (name, script, sent) in [
        ("types", lists_none, vec![(0x7DF, vec![0x09, 0x00])]),
        (
            "service-01",
            answers_01,
            vec![(0x7DF, vec![0x09, 0x00]), (0x7DF, vec![0x01, 0x00])],
        ),
    ] {
        let (_directory, file) = with_file(&format!("raw-no-vin-{name}"), &sanctions());
        let outcome = raw_read(
            &file,
            &["no-vin", "50:block:FB"],
            &[],
            script(Fake::new()).raw(answered()),
        );
        assert_eq!(outcome.code, 0, "{name}: {}", outcome.stderr);
        assert!(outcome.stdout.contains(
            "Vehicle: NOT identified. No control unit offers a vehicle identification number \
             over OBD service 09, as the entry says\n"
        ));
        // Said before anything, and again once the vehicle has been asked.
        assert!(
            outcome.at(
                "Nothing then identifies the vehicle: that it is the one the entry was \
                 written for is the operator's statement"
            ) < outcome.at("request 7DF")
        );
        assert!(
            outcome.at("The vehicle is NOT identified: nothing has held it against the entry")
                < outcome.at("raw session for")
        );
        assert_eq!(outcome.sent, sent, "{name}");
    }

    // Silence is not a vehicle that offers no number. It is what a vehicle gives
    // whose control units answer on other identifiers than the protocol's, whatever
    // they offer, and it shows nothing about the bit rate of the bus either.
    let silent: Script = |fake| {
        fake.on(functional(), &[0x09, 0x00], &[])
            .on(functional(), &[0x01, 0x00], &[])
    };
    let not_service_01: Script = |fake| {
        fake.on(functional(), &[0x09, 0x00], &[]).on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x7F, 0x00, 0x11])],
        )
    };
    for (name, script) in [("silent", silent), ("other", not_service_01)] {
        let (_directory, file) = with_file(&format!("raw-no-vin-{name}"), &sanctions());
        // No raw session is scripted: asking for one would fail the test.
        let outcome = raw_read(&file, &["no-vin", "50:block:FB"], &[], script(Fake::new()));
        assert_eq!(outcome.code, 1, "{name}");
        assert!(
            outcome.stderr.contains(
                "error: entry `no-vin` says that the vehicle offers no vehicle \
                 identification number, and no control unit answered on --protocol \
                 hs-can-500: neither `09 00` nor `01 00` to 7DF, which was not answered as \
                 service 01 PID 00. Silence does not say that no number is offered, and no \
                 answered request has shown the bit rate of this bus. The raw session was \
                 not entered, and nothing was sent in it."
            ),
            "{name}: {}",
            outcome.stderr
        );
        assert!(
            outcome.sanctions.is_empty() && outcome.raw_sent.is_empty(),
            "{name}"
        );
        // An unanswered proving request stops the procedure, here as everywhere.
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
    }
    // The same on a protocol with 29-bit identifiers, where the requests go to the
    // 29-bit functional address.
    let (_directory, file) = with_file("raw-no-vin-29bit", &sanctions());
    let functional_29bit = CanTarget::obd_functional_29bit();
    let fake = Fake::new().on(functional_29bit, &[0x09, 0x00], &[]).on(
        functional_29bit,
        &[0x01, 0x00],
        &[],
    );
    let words = [
        "raw-read",
        "no-vin",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500-29bit",
    ];
    let outcome = obdkit(&words, fake);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("no control unit answered on --protocol hs-can-500-29bit"));
    assert!(outcome.sanctions.is_empty());

    let (_directory, file) = with_file("raw-no-vin-offered", &sanctions());
    let outcome = raw_read(&file, &["no-vin", "50:block:FB"], &["--json"], {
        Fake::new().on(functional(), &[0x09, 0x00], &[(0x7E8, &FOUR_TYPES)])
    });
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.stderr.contains(
            "error: entry `no-vin` says that the vehicle offers no vehicle identification \
             number, and 7E8 offers one. An entry for this vehicle has to carry it. The raw \
             session was not entered"
        ),
        "{}",
        outcome.stderr
    );
    assert!(outcome.sanctions.is_empty());
    // The number itself is not asked for.
    assert_eq!(outcome.sent, [(0x7DF, vec![0x09, 0x00])]);
    let (_directory, file) = with_file("raw-no-vin-json", &sanctions());
    let outcome = raw_read(
        &file,
        &["no-vin", "50:block:FB"],
        &["--json"],
        lists_none(Fake::new()).raw(answered()),
    );
    assert_eq!(outcome.json()["vehicle"], json!({ "identified_by": null }));
}

// ---- what the file does not allow is refused before the adapter is opened

#[test]
fn a_read_the_entry_does_not_name_is_refused_before_the_adapter_is_opened() {
    let (_directory, file) = with_file("raw-not-named", &sanctions());
    let cases: &[(&[&str], &str)] = &[
        (&["missing", "50:block:FB"], "has no entry `missing`"),
        (&["example", "51:block:FB"], "does not name unit 51"),
        (
            &["example", "50:block:FC"],
            "does not name this read: unit 50, block FC",
        ),
        (
            &["example", "40:block:F5"],
            "does not name this read: unit 40, block F5",
        ),
        (
            &["example", "50:identifier:00FF"],
            "does not name this read: unit 50, identifier 00FF",
        ),
        (
            &["example", "50:identifier:0200"],
            "does not name this read: unit 50, identifier 0200",
        ),
        (
            &["example", "40:trouble-codes"],
            "does not name this read: unit 40, the trouble codes",
        ),
        (
            &["example", "40:identifier:0100"],
            "does not name this read",
        ),
        // One read that is named does not carry one that is not.
        (
            &["example", "50:block:FB", "50:block:FC"],
            "does not name this read: unit 50, block FC",
        ),
        (&["no-vin", "50:block:F5"], "does not name this read"),
        (&["no-vin", "40:block:FB"], "does not name unit 40"),
        // A block that is not on the framing's read list, which no entry can name.
        (
            &["example", "50:block:00"],
            "does not name this read: unit 50, block 00",
        ),
    ];
    for (words, said) in cases {
        let outcome = raw_read(&file, words, &[], Fake::new());
        assert_eq!(outcome.code, 1, "{words:?}");
        assert!(outcome.opened.is_none(), "{words:?}");
        assert!(
            outcome.stderr.contains(said),
            "{words:?}: {}",
            outcome.stderr
        );
        assert!(
            outcome
                .stderr
                .contains("Nothing was opened and nothing was sent."),
            "{words:?}"
        );
        assert!(outcome.stdout.is_empty());
        assert!(!outcome.stderr.contains("stop:"), "{words:?}");
    }
    // The edges of the range that is named are read.
    for word in ["50:identifier:0100", "50:identifier:01FF"] {
        let read = Read::parse(word).unwrap();
        let What::Identifier(identifier) = read.what else {
            panic!();
        };
        let [high, low] = identifier.to_be_bytes();
        let frame = [0xCD, 0x50, 0xA6, high, low, 0x01, 0, 0];
        let fake = identified().raw(RawScript::entered().on(&frame, &[]));
        assert!(raw_read(&file, &["example", word], &[], fake)
            .opened
            .is_some());
    }
}

#[test]
fn a_raw_read_is_refused_on_every_bus_but_the_high_speed_bus_at_500_kbit() {
    let high_speed = sanctions();
    let medium_speed = sanctions().replace("raw-hs-500-29bit", "raw-ms-125-29bit");
    // A medium speed entry with any protocol, the medium speed one among them, and a
    // high speed entry with a protocol that is not on the high speed bus at 500
    // kbit/s.
    for (name, text, protocol) in [
        ("ms-hs", &medium_speed, "hs-can-500"),
        ("ms-ms", &medium_speed, "ms-can-125"),
        ("ms-250", &medium_speed, "hs-can-250"),
        ("hs-ms", &high_speed, "ms-can-125"),
        ("hs-250", &high_speed, "hs-can-250"),
        ("hs-250-29", &high_speed, "hs-can-250-29bit"),
    ] {
        let (_directory, file) = with_file(&format!("raw-bus-{name}"), text);
        for entry in ["example", "no-vin"] {
            let words = [
                "raw-read",
                entry,
                "50:block:FB",
                "--sanctions",
                &file,
                "--protocol",
                protocol,
            ];
            // Nothing is scripted: a request or a session would fail the test.
            let outcome = obdkit(&words, Fake::new());
            assert_eq!(outcome.code, 1, "{name} {entry}");
            assert!(outcome.opened.is_none(), "{name} {entry}");
            assert!(
                outcome
                    .stderr
                    .starts_with(&format!("error: refused: entry `{entry}` is for raw-"))
                    && outcome
                        .stderr
                        .contains(&format!("and --protocol is {protocol}."))
                    && outcome.stderr.contains(
                        "A raw session is entered only on the high speed bus at 500 kbit/s"
                    )
                    && outcome
                        .stderr
                        .contains("Nothing was opened and nothing was sent."),
                "{name} {entry}: {}",
                outcome.stderr
            );
            assert!(!outcome.stderr.contains("stop:"), "{name} {entry}");
        }
    }
    // Both protocols of the high speed bus at 500 kbit/s are taken.
    let (_directory, file) = with_file("raw-bus-29bit", &high_speed);
    let functional_29bit = CanTarget::obd_functional_29bit();
    let fake = Fake::new()
        .on(
            functional_29bit,
            &[0x09, 0x00],
            &[(0x18DA_F110, &FOUR_TYPES)],
        )
        .on(
            functional_29bit,
            &[0x09, 0x02],
            &[(0x18DA_F110, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0))],
        )
        .raw(answered());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500-29bit",
    ];
    let outcome = obdkit(&words, fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
}

/// The file with one thing in its first entry changed.
fn changed(from: &str, to: &str) -> String {
    let text = sanctions();
    assert!(text.contains(from), "{from}");
    text.replacen(from, to, 1)
}

#[test]
fn a_file_that_is_not_a_sanctions_file_of_this_version_is_refused() {
    let cases: Vec<(String, &str)> = vec![
        ("".into(), "not JSON"),
        ("{".into(), "not JSON"),
        ("[]".into(), "the file is not an object"),
        ("null".into(), "the file is not an object"),
        (
            r#"{"version": 1, "entries": []}"#.into(),
            "the file has no field `format`",
        ),
        (
            changed("obdkit-sanctions", "obdkit-definitions"),
            "`format` is not `obdkit-sanctions`",
        ),
        (
            changed(r#""format": "obdkit-sanctions""#, r#""format": 1"#),
            "`format` of the file is not text",
        ),
        (
            changed(r#""version": 1"#, r#""version": 2"#),
            "`version` is not the whole number 1",
        ),
        (
            changed(r#""version": 1"#, r#""version": "1""#),
            "`version` is not the whole number 1",
        ),
        (
            changed(r#""version": 1,"#, r#""version": 1.0,"#),
            "`version` is not the whole number 1",
        ),
        (
            changed(r#""version": 1,"#, r#""version": 1e0,"#),
            "`version` is not the whole number 1",
        ),
        (
            changed(r#""version": 1,"#, r#""version": -1,"#),
            "`version` is not the whole number 1",
        ),
        (
            changed(r#""version": 1,"#, r#""version": true,"#),
            "`version` is not the whole number 1",
        ),
        // A name that would be printed as it is and could be a vehicle's number.
        (
            changed(r#""name": "example""#, r#""name": "ZZZFAKEFAKEFAKE12""#),
            "or is seventeen characters that could be a vehicle identification number",
        ),
        (
            changed(r#""version": 1,"#, ""),
            "the file has no field `version`",
        ),
        (
            changed(r#""entries": ["#, r#""entries": [ 7, "#),
            "entry 1 is not an object",
        ),
        (
            r#"{"format": "obdkit-sanctions", "version": 1, "entries": {}}"#.into(),
            "`entries` is not a list",
        ),
        (
            r#"{"format": "obdkit-sanctions", "version": 1}"#.into(),
            "the file has no field `entries`",
        ),
        // A field given twice is not merged, at any depth.
        (
            changed(r#""version": 1,"#, r#""version": 1, "version": 1,"#),
            "the file has the field `version` twice",
        ),
        (
            changed(
                r#""name": "example","#,
                r#""name": "example", "name": "example","#,
            ),
            "entry 1 has the field `name` twice",
        ),
        (
            changed(
                r#""blocks": ["FB", "F5"],"#,
                r#""blocks": ["FB"], "blocks": ["F5"],"#,
            ),
            "has the field `blocks` twice",
        ),
        (
            changed(r#""name": "no-vin""#, r#""name": "example""#),
            "the entry `example` is there twice",
        ),
    ];
    for (text, said) in cases {
        let error = Sanctions::from_json(&text).unwrap_err();
        assert!(error.contains(said), "{said}: {error}");
    }
    assert!(Sanctions::from_json(&sanctions()).is_ok());
    // A file with no entry is a sanctions file that allows nothing.
    let (_directory, file) = with_file(
        "raw-empty-file",
        r#"{"format": "obdkit-sanctions", "version": 1, "entries": []}"#,
    );
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(outcome.stderr.contains("has no entry `example`"));
}

#[test]
fn a_file_cannot_say_more_than_the_format_has() {
    // Every place a field can stand, with a field the format does not have. Among
    // them every way one might try to write down whole frames or a quiet bus.
    let unit = r#""address": "50","#;
    let cases: Vec<(String, &str)> = vec![
        (
            changed(r#""version": 1,"#, r#""version": 1, "comment": "x","#),
            "the file has the field `comment`",
        ),
        (
            changed(r#""version": 1,"#, r#""version": 1, "quiet_bus": true,"#),
            "the file has the field `quiet_bus`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "on_a_quiet_bus": true,"#,
            ),
            "entry `example` has the field `on_a_quiet_bus`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "quiet_bus": true,"#,
            ),
            "entry `example` has the field `quiet_bus`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "bench": true,"#,
            ),
            "entry `example` has the field `bench`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "unclassified": [["00"]],"#,
            ),
            "entry `example` has the field `unclassified`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "frames": ["CB50B9FB00000000"],"#,
            ),
            "entry `example` has the field `frames`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "transmit_on": "000FFFFE","#,
            ),
            "entry `example` has the field `transmit_on`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "request_id": "000FFFFE","#,
            ),
            "entry `example` has the field `request_id`",
        ),
        (
            changed(
                r#""framing": "volvo-p1","#,
                r#""framing": "volvo-p1", "skip_bit_rate_check": true,"#,
            ),
            "entry `example` has the field `skip_bit_rate_check`",
        ),
        (
            changed(
                unit,
                r#""address": "50", "unclassified": ["CB50B9FB00000000"],"#,
            ),
            "unit 50 of entry `example` has the field `unclassified`",
        ),
        (
            changed(unit, r#""address": "50", "frames": ["00"],"#),
            "unit 50 of entry `example` has the field `frames`",
        ),
        (
            changed(unit, r#""address": "50", "services": ["B9", "B8"],"#),
            "unit 50 of entry `example` has the field `services`",
        ),
        (
            changed(unit, r#""address": "50", "writes": true,"#),
            "unit 50 of entry `example` has the field `writes`",
        ),
        (
            changed(r#""from": "0100","#, r#""from": "0100", "service": "A7","#),
            "has the field `service`",
        ),
        (
            changed(
                r#""vin": "ZZZFAKEFAKEFAKEZZ""#,
                r#""vin": "ZZZFAKEFAKEFAKEZZ", "any": true"#,
            ),
            "`vehicle` of entry `example` has the field `any`",
        ),
        // A framing the driver does not know, a preset the framing is not defined on,
        // and a raw protocol that is none.
        (
            changed(r#""framing": "volvo-p1""#, r#""framing": "unclassified""#),
            "is not a framing the driver knows",
        ),
        (
            changed(r#""framing": "volvo-p1""#, r#""framing": "none""#),
            "is not a framing the driver knows",
        ),
        (
            changed(r#""framing": "volvo-p1""#, r#""framing": null"#),
            "`framing` of entry `example` is not text",
        ),
        (
            changed("raw-hs-500-29bit", "raw-hs-500-11bit"),
            "is not 3 hex digits",
        ),
        (
            changed("raw-hs-500-29bit", "hs-can-500-29bit"),
            "is not a raw preset of this tool",
        ),
        (
            changed("raw-hs-500-29bit", "raw-hs-250-29bit"),
            "is not a raw preset of this tool",
        ),
    ];
    for (text, said) in cases {
        let error = Sanctions::from_json(&text).unwrap_err();
        assert!(error.contains(said), "{said}: {error}");
    }
    // The framing on a preset it is not defined on is the driver's refusal.
    let text = sanctions()
        .replace("raw-hs-500-29bit", "raw-hs-500-11bit")
        .replace("01200021", "7E8")
        .replace("01200005", "7E9");
    let error = Sanctions::from_json(&text).unwrap_err();
    assert!(
        error.contains("names what the driver does not let a sanction name")
            && error.contains("not defined on preset 31"),
        "{error}"
    );
}

#[test]
fn a_grant_wider_than_the_read_list_of_the_framing_is_refused() {
    let cases: Vec<(String, &str)> = vec![
        // A block that is not one of the four on the read list: the serial number
        // and the software block among them.
        (
            changed(r#"["FB", "F5"]"#, r#"["FB", "F8"]"#),
            "block F8 is not on the read list of the framing",
        ),
        (
            changed(r#"["FB", "F5"]"#, r#"["F0", "F2"]"#),
            "block F2 is not on the read list of the framing",
        ),
        (
            changed(r#"["FB", "F5"]"#, r#"["00"]"#),
            "block 00 is not on the read list of the framing",
        ),
        // Identifiers whose first byte is a service of the framing, alone and inside
        // a range that names everything.
        (
            changed(
                r#""from": "0100", "to": "01FF""#,
                r#""from": "0000", "to": "FFFF""#,
            ),
            "first byte is a service of the framing (A0 to BF)",
        ),
        (
            changed(
                r#""from": "0100", "to": "01FF""#,
                r#""from": "A600", "to": "A600""#,
            ),
            "first byte is a service of the framing",
        ),
        (
            changed(
                r#""from": "0100", "to": "01FF""#,
                r#""from": "9FFF", "to": "A000""#,
            ),
            "first byte is a service of the framing",
        ),
        (
            changed(
                r#""from": "0100", "to": "01FF""#,
                r#""from": "0200", "to": "0100""#,
            ),
            "are none",
        ),
        // A unit named twice, a unit with nothing to read, and no unit at all.
        (
            changed(r#""address": "40""#, r#""address": "50""#),
            "the unit address 50 is named twice",
        ),
        (
            changed(
                r#""answers_from": "01200005", "blocks": ["FB"]"#,
                r#""answers_from": "01200005""#,
            ),
            "nothing is named to read from unit 40",
        ),
        (
            changed(
                r#""answers_from": "01200005", "blocks": ["FB"]"#,
                r#""answers_from": "01200005", "blocks": [], "identifiers": [], "trouble_codes": false"#,
            ),
            "nothing is named to read from unit 40",
        ),
        // What a unit holds is written as the format has it and no other way.
        (
            changed(r#"["FB", "F5"]"#, r#""FB""#),
            "`blocks` of unit 50 of entry `example` is not a list",
        ),
        (
            changed(r#"["FB", "F5"]"#, r#"[251]"#),
            "a block of unit 50 of entry `example` is not two hex digits as text",
        ),
        (
            changed(r#"["FB", "F5"]"#, r#"["FBF5"]"#),
            "is not two hex digits as text",
        ),
        (
            changed(r#""from": "0100", "to": "01FF""#, r#""from": "0100""#),
            "has no field `to`",
        ),
        (
            changed(
                r#""from": "0100", "to": "01FF""#,
                r#""from": "100", "to": "01FF""#,
            ),
            "is not 4 hex digits",
        ),
        (
            changed(r#"[ { "from": "0100", "to": "01FF" } ]"#, r#"["0100"]"#),
            "a range of identifiers of unit 50 of entry `example` is not an object",
        ),
        (
            changed(r#""trouble_codes": true"#, r#""trouble_codes": "yes""#),
            "is not true or false",
        ),
        (
            changed(r#""address": "50""#, r#""address": "5""#),
            "`address` of a unit of entry `example` is not 2 hex digits",
        ),
        (
            changed(r#""address": "50""#, r#""address": 80"#),
            "`address` of a unit of entry `example` is not text",
        ),
        (
            changed(r#""answers_from": "01200021""#, r#""answers_from": "7E8""#),
            "`answers_from` of unit 50 of entry `example` is not 8 hex digits",
        ),
        (
            changed(
                r#""answers_from": "01200021""#,
                r#""answers_from": "FFFFFFFF""#,
            ),
            "is not a 29-bit identifier",
        ),
        (
            changed(r#""answers_from": "01200021","#, ""),
            "has no field `answers_from`",
        ),
        (
            changed(
                r#""answers_from": "01200021""#,
                r#""answers_from": ["01200021", "01200022"]"#,
            ),
            "is not text",
        ),
        (
            changed(
                r#""answers_from": "01200021""#,
                r#""answers_from": "01200000/1FFF0000""#,
            ),
            "is not 8 hex digits",
        ),
    ];
    for (text, said) in cases {
        let error = Sanctions::from_json(&text).unwrap_err();
        assert!(error.contains(said), "{said}: {error}");
    }
    let text = sanctions();
    let start = text.find(r#""units": ["#).unwrap();
    let end = text[start..].find("]\n    },").unwrap() + start;
    let no_units = format!("{}\"units\": [{}", &text[..start], &text[end..]);
    let error = Sanctions::from_json(&no_units).unwrap_err();
    assert!(error.contains("no unit"), "{error}");
}

#[test]
fn the_vehicle_of_an_entry_is_a_whole_number_or_the_statement_that_there_is_none() {
    let vin = r#"{ "vin": "ZZZFAKEFAKEFAKEZZ" }"#;
    for (vehicle, said) in [
        (
            r#"{ "vin": "ZZZFAKEFAKEFAKEZ" }"#,
            "is not a vehicle identification number",
        ),
        (
            r#"{ "vin": "ZZZFAKEFAKEFAKEZZZ" }"#,
            "is not a vehicle identification number",
        ),
        (
            r#"{ "vin": "zzzfakefakefakezz" }"#,
            "is not a vehicle identification number",
        ),
        (
            r#"{ "vin": "ZZZFAKEFAKEFAKEIO" }"#,
            "is not a vehicle identification number",
        ),
        (
            r#"{ "vin": "ZZZ**************" }"#,
            "is not a vehicle identification number",
        ),
        (r#"{ "vin": "" }"#, "is not a vehicle identification number"),
        (r#"{ "vin": null }"#, "has to hold either"),
        (r#"{ }"#, "has to hold either"),
        (r#"{ "offers_no_vin": false }"#, "has to hold either"),
        (r#"{ "offers_no_vin": "true" }"#, "has to hold either"),
        (
            r#"{ "vin": "ZZZFAKEFAKEFAKEZZ", "offers_no_vin": true }"#,
            "has to hold either",
        ),
        (
            r#"{ "vin": "ZZZFAKEFAKEFAKEZZ", "vin": "ZZZFAKEFAKEFAKEZZ" }"#,
            "has the field `vin` twice",
        ),
        (
            r#""ZZZFAKEFAKEFAKEZZ""#,
            "`vehicle` of entry `example` is not an object",
        ),
        (r#"{ "any": true }"#, "has to hold either"),
        (
            r#"{ "vin": "*" }"#,
            "is not a vehicle identification number",
        ),
    ] {
        let error = Sanctions::from_json(&changed(vin, vehicle)).unwrap_err();
        assert!(error.contains(said), "{vehicle}: {error}");
        // What the file holds where a number should be is not quoted.
        assert!(
            !error.contains("FAKE") && !error.contains("fake"),
            "{error}"
        );
    }
    let error = Sanctions::from_json(&changed(
        r#""vehicle": { "vin": "ZZZFAKEFAKEFAKEZZ" },"#,
        "",
    ))
    .unwrap_err();
    assert!(
        error.contains("entry `example` has no field `vehicle`"),
        "{error}"
    );
}

#[test]
fn a_refused_file_ends_the_command_before_the_adapter_is_opened() {
    let (_directory, file) = with_file(
        "raw-refused-file",
        &changed(
            r#""framing": "volvo-p1","#,
            r#""framing": "volvo-p1", "unclassified": [["00"]],"#,
        ),
    );
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert_eq!(
        outcome.stderr,
        format!(
            "error: {file}: entry `example` has the field `unclassified`, which a sanctions \
             file does not have\n"
        )
    );
    // A file that is not there, and something that is no file.
    let directory = TempDir::new("raw-no-file");
    let missing = directory
        .path()
        .join("sanctions.json")
        .display()
        .to_string();
    let outcome = raw_read(&missing, &["example", "50:block:FB"], &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(
        outcome.stderr.starts_with(&format!("error: {missing}: ")),
        "{}",
        outcome.stderr
    );
    let outcome = raw_read(
        &directory.path().display().to_string(),
        &["example", "50:block:FB"],
        &[],
        Fake::new(),
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(
        outcome.stderr.contains("not a regular file"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn a_sanctions_file_is_not_read_where_git_would_track_it() {
    let directory = TempDir::new("raw-tracked");
    git(directory.path(), &["init", "-q"]);
    let file = directory.path().join("sanctions.json");
    std::fs::write(&file, sanctions()).unwrap();
    let file = file.display().to_string();
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(
        outcome
            .stderr
            .contains("error: the sanctions file is not read where git would track it:")
            && outcome.stderr.contains("git does not ignore it"),
        "{}",
        outcome.stderr
    );
    // The file holds a vehicle identification number, and the refusal quotes none of it.
    assert!(!outcome.stderr.contains("FAKE"));
    std::fs::write(directory.path().join(".gitignore"), "/local/\n").unwrap();
    std::fs::create_dir_all(directory.path().join("local")).unwrap();
    let ignored = directory.path().join("local/sanctions.json");
    std::fs::write(&ignored, sanctions()).unwrap();
    let outcome = raw_read(
        &ignored.display().to_string(),
        &["example", "50:block:FB"],
        &[],
        identified().raw(answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
}

// ---- what no default build can reach

#[test]
fn nothing_in_the_tool_asks_the_driver_for_whole_frames_or_a_quiet_bus() {
    // The two functions exist in the driver only with its cargo feature `bench`. The
    // tool is built without it, names neither, and has no feature of its own.
    let sources = [
        ("args.rs", include_str!("../args.rs")),
        ("commands.rs", include_str!("../commands.rs")),
        ("device.rs", include_str!("../device.rs")),
        ("digest.rs", include_str!("../digest.rs")),
        ("failure.rs", include_str!("../failure.rs")),
        ("lib.rs", include_str!("../lib.rs")),
        ("listen.rs", include_str!("../listen.rs")),
        ("main.rs", include_str!("../main.rs")),
        ("privacy.rs", include_str!("../privacy.rs")),
        ("procedure.rs", include_str!("../procedure.rs")),
        ("rawanswer.rs", include_str!("../rawanswer.rs")),
        ("rawread.rs", include_str!("../rawread.rs")),
        ("reader.rs", include_str!("../reader.rs")),
        ("report.rs", include_str!("../report.rs")),
        ("session.rs", include_str!("../session.rs")),
        ("vehicles.rs", include_str!("../vehicles.rs")),
        ("watch.rs", include_str!("../watch.rs")),
        ("writes.rs", include_str!("../writes.rs")),
    ];
    for (name, source) in sources {
        for forbidden in ["unclassified", "on_a_quiet_bus", "quiet_bus", "feature ="] {
            assert!(!source.contains(forbidden), "{name} names `{forbidden}`");
        }
    }
    // Every source file of the crate that is not a test is in the list above.
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<String> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".rs") && name != "tests.rs" && name != "fake.rs")
        .collect();
    files.sort();
    assert_eq!(files, sources.map(|(name, _)| name.to_string()));
    // The sanction is made in one file, with the three calls the driver has in every
    // build.
    for (name, source) in sources {
        assert_eq!(
            source.contains("RawSanction::new"),
            name == "rawread.rs",
            "{name}"
        );
    }
    let manifest = include_str!("../../Cargo.toml");
    assert!(
        !manifest.contains("bench") && !manifest.contains("[features]"),
        "{manifest}"
    );
    assert!(manifest.contains("obdkit-stn = { path = \"../obdkit-stn\" }"));
}

#[test]
fn every_sanction_the_tool_asks_for_refuses_a_silent_bus_and_names_a_framing() {
    let (_directory, file) = with_file("raw-sanction-shape", &sanctions());
    let script = answered().on(
        &[0xCB, 0x50, 0xB9, 0xF5, 0, 0, 0, 0],
        &[
            (ANSWERS, &[0x8F, 0x50, 0xF9, 0xF5, 0x00, 0x30, 0x12, 0x45]),
            (ANSWERS, &[0x09, 0x67, b' ', b'A', b'A', 0x00, 0x00, 0xC0]),
            (ANSWERS, &[0x49, 0x00]),
        ],
    );
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB", "50:block:F5"],
        &[],
        identified().raw(script),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(outcome.sanctions.len(), 1);
    let sanction = &outcome.sanctions[0];
    // The driver's own words for a sanction that takes no silent bus and holds reads
    // of a framing, not whole frames.
    assert!(sanction.contains("quiet_bus: false"), "{sanction}");
    assert!(
        sanction.contains("Reads {") && sanction.contains("framing: VolvoP1"),
        "{sanction}"
    );
    assert!(!sanction.contains("Frames("), "{sanction}");
    assert!(
        sanction.contains("protocol: HsCan500Kbps29Bit"),
        "{sanction}"
    );
}

// ---- the session log

#[test]
fn the_session_log_of_a_raw_read_holds_what_standard_output_holds() {
    let (directory, file) = with_file("raw-log", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    let outcome = obdkit_in(&words, identified().raw(answered()), &directory.env());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    check_envelope(&events);
    assert_eq!(
        kinds(&events),
        [
            "command-started",
            "protocol-selected",
            "request",
            "request",
            "raw-session",
            "raw-exchange",
            "raw-session",
            "report",
            "command-finished",
        ]
    );
    assert_eq!(events[0]["command"], "raw-read");
    assert_eq!(events[4]["stage"], "entered");
    assert_eq!(events[4]["entry"], "example");
    assert_eq!(events[4]["text"], "Bit rate check: the bus was heard");
    assert_eq!(events[5]["frame"], "CB 50 B9 FB 00 00 00 00");
    assert_eq!(events[5]["to"], "000FFFFE");
    assert_eq!(events[5]["answers_from"], "01200021");
    assert_eq!(events[5]["in_form"], true);
    assert!(events[5]["text"]
        .as_str()
        .unwrap()
        .contains("3 frames from 01200021, of 8, 8, 4 bytes"));
    assert_eq!(events[6]["stage"], "closed");
    assert_eq!(events[6]["confirmed"], true);
    assert_eq!(events[7]["text"], outcome.stdout);
    assert_eq!(events[8]["stop"], false);
    let log = |directory: &TempDir| {
        std::fs::read_to_string(
            std::fs::read_dir(directory.path().join("sessions"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap()
    };
    nothing_of_the_vehicle_in(&log(&directory));

    let (directory, file) = with_file("raw-log-shown", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
        "--show-identifiers",
    ];
    let outcome = obdkit_in(&words, identified().raw(answered()), &directory.env());
    let events = directory.events();
    assert_eq!(events[7]["text"], outcome.stdout);
    assert!(events[5]["text"]
        .as_str()
        .unwrap()
        .contains("8F 50 F9 FB 5A 5A 5A 46"));
    assert!(log(&directory).contains("ZZZFAKEFAKEFAKEZZ"));
}

#[test]
fn a_raw_read_says_and_does_the_same_with_and_without_the_session_log() {
    let (directory, file) = with_file("raw-same", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    let logged = obdkit_in(&words, identified().raw(answered()), &directory.env());
    let plain = obdkit(&words, identified().raw(answered()));
    assert_eq!(logged.stdout, plain.stdout);
    assert_eq!(logged.stderr, plain.stderr);
    assert_eq!(logged.log, plain.log);
    assert_eq!((logged.code, plain.code), (0, 0));
}

// ---- the request after the session

#[test]
fn the_read_path_is_proven_after_the_session_when_asked() {
    let supported: &[u8] = &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13];
    let (_directory, file) = with_file("raw-prove", &sanctions());
    let fake = identified()
        .raw(answered())
        .on(functional(), &[0x01, 0x00], &[(0x7E8, supported)]);
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--prove-read-path"],
        fake,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.ends_with(
            "Session closed: the adapter is back on hs-can-500\n\
             Read path check: `01 00` to 7DF was answered by 7E8; framing proven\n"
        ),
        "{}",
        outcome.stdout
    );
    // After the session has been left, and not before.
    assert!(outcome.at("raw session closed") < outcome.at("request 7DF [01, 00]"));
    assert_eq!(outcome.sent.last().unwrap(), &(0x7DF, vec![0x01, 0x00]));

    // Not answered as service 01 PID 00: the read path is not shown to be back.
    let fake = identified()
        .raw(answered())
        .on(functional(), &[0x01, 0x00], &[]);
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--prove-read-path", "--json"],
        fake,
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.stderr.contains(
        "error: `01 00` to 7DF after the raw session: no answer; framing not proven. The read \
         path is not shown to be back"
    ));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    let report = outcome.json();
    assert_eq!(report["reads"][0]["answered_in_form"], true);
    assert_eq!(report["read_path_check"]["made"], true);
    assert_eq!(report["read_path_check"]["framing_proven"], false);

    // After a session that did not go as it must, nothing more is sent: the request
    // is not scripted here.
    let fake = identified().raw(RawScript::entered().on(&READ_BLOCK, &[]));
    let outcome = raw_read(
        &file,
        &["example", "50:block:FB"],
        &["--prove-read-path"],
        fake,
    );
    assert_eq!(outcome.code, 1);
    assert!(
        outcome.stdout.ends_with(
            "Read path check: not made: the session did not go as it must, and nothing more \
             is sent\n"
        ),
        "{}",
        outcome.stdout
    );
    assert_eq!(outcome.sent.len(), 2);
}

// ---- two things going wrong

#[test]
fn a_failed_exchange_and_a_failed_leave_are_both_said() {
    let (directory, file) = with_file("raw-both", &sanctions());
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
        "--prove-read-path",
    ];
    let fake = identified().raw(
        RawScript::entered()
            .fails(&READ_BLOCK, can_error())
            .closing_fails(obdkit_stn::Error::AdapterReset),
    );
    let outcome = obdkit_in(&words, fake, &directory.env());
    assert_eq!(outcome.code, 1);
    let first = outcome
        .stderr
        .find("error: the raw read of unit 50, block FB failed. The frame may have been sent.")
        .expect("the exchange");
    let second = outcome
        .stderr
        .find(
            "leaving the raw session was not confirmed, so the adapter is not as the driver \
             believes. On a vehicle: pull the adapter out of the diagnostic connector.",
        )
        .expect("the leave");
    assert!(first < second, "{}", outcome.stderr);
    assert!(outcome
        .stderr
        .contains("the adapter restarted and lost its settings"));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    // The kind is that of what went wrong first.
    let events = directory.events();
    assert_eq!(events.last().unwrap()["kind"], "can-error");
    assert!(outcome
        .stdout
        .contains("Leaving the session was NOT confirmed"));
    assert!(outcome
        .stdout
        .contains("Read path check: not made: the session did not go"));
}

// ---- names and links

#[test]
fn an_entry_name_that_could_be_a_vehicle_identification_number_is_refused() {
    use crate::rawread::is_entry_name;
    for name in [
        "ZZZFAKEFAKEFAKE12",
        "zzzfakefakefake12",
        "1234567890123456A",
        "ABCDEFGHJKLMNPRST",
    ] {
        assert!(!is_entry_name(name), "{name}");
        let error = parse(&with(&["raw-read", name, "50:block:FB"], &HS)).unwrap_err();
        assert_eq!(error.kind, Kind::Usage);
    }
    // Seventeen characters that no such number has, and other lengths, are names.
    for name in [
        "ZZZFAKEFAKEFAKE-1",
        "ZZZFAKEFAKEFAKEIO",
        "ZZZFAKEFAKEFAKE1",
        "ZZZFAKEFAKEFAKE123",
        "a",
        "my.car_1",
    ] {
        assert!(is_entry_name(name), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_sanctions_file_that_is_a_link_is_refused() {
    // A name git ignores that leads to a file git tracks.
    let directory = TempDir::new("raw-link");
    git(directory.path(), &["init", "-q"]);
    std::fs::write(directory.path().join(".gitignore"), "/local/\n").unwrap();
    std::fs::create_dir_all(directory.path().join("local")).unwrap();
    let tracked = directory.path().join("tracked.json");
    std::fs::write(&tracked, sanctions()).unwrap();
    let link = directory.path().join("local/sanctions.json");
    std::os::unix::fs::symlink(&tracked, &link).unwrap();
    let file = link.display().to_string();
    let outcome = raw_read(&file, &["example", "50:block:FB"], &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert_eq!(
        outcome.stderr,
        format!("error: {file}: a link, and a sanctions file is read only as the file it is\n")
    );
    // A link outside any repository is refused the same way.
    let directory = TempDir::new("raw-link-outside");
    let real = directory.path().join("real.json");
    std::fs::write(&real, sanctions()).unwrap();
    let link = directory.path().join("sanctions.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let outcome = raw_read(
        &link.display().to_string(),
        &["example", "50:block:FB"],
        &[],
        Fake::new(),
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("a link, and a sanctions file is read only"));
    // The file itself is read.
    let outcome = raw_read(
        &real.display().to_string(),
        &["example", "50:block:FB"],
        &[],
        identified().raw(answered()),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
}

// ---- being told to stop

#[test]
fn a_raw_read_that_is_told_to_stop_sends_no_further_frame_and_leaves_the_session() {
    let (directory, file) = with_file("raw-interrupted", &sanctions());
    let mut env = directory.env();
    env.signals = false;
    let interrupt = env.interrupt.clone();
    let mut fake = identified().raw(answered());
    // The signal arrives while the first frame is out. The second read and the
    // request afterwards are not scripted: sending either would fail the test.
    fake.interrupted_after_frames = Some((1, interrupt.clone()));
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "50:block:F5",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
        "--prove-read-path",
    ];
    let outcome = obdkit_in(&words, fake, &env);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.raw_sent.len(), 1);
    assert!(outcome.stdout.contains(
        "Unit 50, block F5: `CB 50 B9 F5 00 00 00 00` to 000FFFFE\n  not sent: the command \
         was interrupted\n"
    ));
    // The session is left like any other.
    assert!(outcome.log.iter().any(|line| line == "raw session closed"));
    assert!(outcome
        .stdout
        .contains("Session closed: the adapter is back on hs-can-500"));
    assert!(outcome.stdout.contains(
        "Read path check: not made: the command was interrupted, and sends nothing more"
    ));
    assert!(outcome
        .stdout
        .contains("Interrupted: the command sent nothing more"));
    assert!(
        outcome.stderr.contains(
            "error: interrupted: the raw session was left and the adapter is back on \
             hs-can-500. Nothing more was sent."
        ),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("stop:"));
    let events = directory.events();
    assert_eq!(events.last().unwrap()["kind"], "interrupted");
    assert_eq!(outcome.sent.len(), 2);
}

#[test]
fn a_raw_read_that_is_told_to_stop_before_the_session_enters_none() {
    let (_directory, file) = with_file("raw-interrupted-before", &sanctions());
    let env = Env::without_session_log();
    env.interrupt.raise();
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    // No raw session is scripted.
    let outcome = obdkit_in(&words, identified(), &env);
    assert_eq!(outcome.code, 1);
    assert!(outcome.sanctions.is_empty() && outcome.raw_sent.is_empty());
    assert!(outcome.stderr.contains(
        "error: interrupted before the raw session was entered. Nothing was sent in one."
    ));
}

#[test]
fn a_leave_that_fails_after_an_interrupt_is_said_with_what_to_do() {
    let (_directory, file) = with_file("raw-interrupted-close", &sanctions());
    let env = Env::without_session_log();
    let mut fake = identified().raw(
        RawScript::entered()
            .on(&READ_BLOCK, &[(ANSWERS, &FIRST)])
            .closing_fails(obdkit_stn::Error::AdapterReset),
    );
    fake.interrupted_after_frames = Some((1, env.interrupt.clone()));
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        &file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
    ];
    let outcome = obdkit_in(&words, fake, &env);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("pull the adapter out of the diagnostic connector"));
    assert!(outcome
        .stderr
        .contains("interrupted, and leaving the raw session was not confirmed."));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
}

// ---- a tool built on a driver for the bench

#[test]
fn a_tool_built_on_a_driver_for_the_bench_says_so_first_on_every_run() {
    // `obdkit_in` holds every run of these tests to it: the notice is the first
    // thing on standard error exactly when the driver has the feature.
    assert!(crate::BENCH_NOTICE.contains("THIS IS A BUILD FOR THE BENCH"));
    assert!(crate::BENCH_NOTICE.contains("Never use it on a vehicle"));
    let outcome = obdkit(&["adapter"], Fake::new());
    assert_eq!(outcome.code, 0);
    let outcome = obdkit(&["nonsense"], Fake::new());
    assert_eq!(outcome.code, 2);
    // Also for `--help`, which opens nothing.
    let mut stderr = Vec::new();
    let code = run(
        ["--help"].map(OsString::from),
        &Env::without_session_log(),
        |_: Option<&str>, _: u32, _: &Privacy| -> Result<Shared, Failure> { panic!("opened") },
        &mut Vec::new(),
        &mut stderr,
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(stderr)
            .unwrap()
            .contains("BUILD FOR THE BENCH"),
        obdkit_stn::BENCH
    );
}

#[test]
fn a_raw_read_that_is_told_to_stop_during_the_pause_does_not_send_the_next_frame() {
    let (_directory, file) = with_file("raw-interrupted-pause", &sanctions());
    let env = Env::without_session_log();
    let mut fake = identified().raw(answered());
    // The signal arrives a little after the first frame, while the command waits out
    // the pause before the second, which is not scripted.
    fake.interrupted_after_frames = Some((1, env.interrupt.clone()));
    fake.interrupt_delay = std::time::Duration::from_millis(60);
    let words = [
        "raw-read",
        "example",
        "50:block:FB",
        "50:block:F5",
        "--sanctions",
        &file,
        "--interval",
        "2000",
        "--protocol",
        "hs-can-500",
    ];
    let started = std::time::Instant::now();
    let outcome = obdkit_in(&words, fake, &env);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.raw_sent.len(), 1);
    assert!(outcome.stdout.contains(
        "Unit 50, block F5: `CB 50 B9 F5 00 00 00 00` to 000FFFFE\n  not sent: the command \
         was interrupted\n"
    ));
    assert!(outcome.log.iter().any(|line| line == "raw session closed"));
    assert!(outcome
        .stderr
        .contains("error: interrupted: the raw session was left"));
    // The pause between the two requests for the vehicle's number is waited out, and
    // the pause in the session is cut short.
    let took = started.elapsed();
    assert!(
        took >= std::time::Duration::from_millis(2000)
            && took < std::time::Duration::from_millis(3500),
        "{took:?}"
    );
}
