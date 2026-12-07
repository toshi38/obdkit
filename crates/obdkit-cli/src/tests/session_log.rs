//! The session log: every kind of event, what is masked and escaped in it, that it
//! changes nothing about a command, and what happens when it cannot be written.

use super::*;
use crate::fake::physical;
use crate::session::Session;
use std::path::{Path, PathBuf};

/// A directory for one test, removed when dropped.
pub(super) struct TempDir(PathBuf);

impl TempDir {
    pub(super) fn new(name: &str) -> TempDir {
        let path =
            std::env::temp_dir().join(format!("obdkit-cli-{}-log-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    /// Surroundings in which the session log is kept in `sessions` under this
    /// directory.
    pub(super) fn env(&self) -> Env {
        Env {
            session_log: Some(self.0.join("sessions").into()),
            ..Env::default()
        }
    }

    /// The text of the one log file, or `None` when none was written.
    fn log_text(&self) -> Option<String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.0.join("sessions"))
            .ok()?
            .map(|entry| entry.unwrap().path())
            .collect();
        assert!(files.len() <= 1, "{files:?}");
        Some(std::fs::read_to_string(files.pop()?).unwrap())
    }

    /// The events of the log, in the order they were written.
    pub(super) fn events(&self) -> Vec<Json> {
        self.log_text()
            .expect("a log was written")
            .lines()
            .map(|line| serde_json::from_str(line).expect("every line is JSON"))
            .collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn kinds(events: &[Json]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect()
}

/// Checks what every event of one run has.
pub(super) fn check_envelope(events: &[Json]) {
    let run = events[0]["run"].as_str().unwrap();
    assert!(!run.is_empty());
    for (at, event) in events.iter().enumerate() {
        assert_eq!(event["v"], 1);
        assert_eq!(event["run"], run);
        assert_eq!(event["seq"], at);
        let time = event["time"].as_str().unwrap().as_bytes();
        assert_eq!(time.len(), 24, "{event}");
        assert_eq!(
            (time[4], time[10], time[19], time[23]),
            (b'-', b'T', b'.', b'Z'),
            "{event}"
        );
    }
}

fn unproven() -> obdkit_stn::Error {
    obdkit_stn::Error::FramingUnproven("`01 0C` to 7DF".into())
}

fn can_error(request: &[u8]) -> obdkit_stn::Error {
    obdkit_stn::Error::Fault {
        command: driver_command(&functional(), request),
        fault: Fault::CanError,
    }
}

// ---- every kind of event

#[test]
fn a_command_with_a_proving_read_logs_every_step_in_order() {
    let directory = TempDir::new("proving");
    let fake = Fake::new()
        .fails(functional(), &[0x01, 0x0C], unproven())
        .on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])],
        )
        .on(
            functional(),
            &[0x01, 0x0C],
            &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
        );
    let outcome = obdkit_in(
        &with(&["obd-data", "0C", "--timeout", "250"], &HS),
        fake,
        &directory.env(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    check_envelope(&events);
    assert_eq!(
        kinds(&events),
        [
            "command-started",
            "protocol-selected",
            "refusal",
            "framing-check",
            "request",
            "request",
            "framing-check",
            "report",
            "command-finished",
        ]
    );
    assert_eq!(events[0]["command"], "obd-data");
    assert_eq!(
        events[0]["arguments"],
        json!([
            "obd-data",
            "0C",
            "--timeout",
            "250",
            "--protocol",
            "hs-can-500"
        ])
    );
    assert_eq!(events[0]["identifiers_shown"], false);

    assert_eq!(events[1]["protocol"], "hs-can-500");
    assert_eq!(events[1]["timeout_ms"], 250);
    // The announcement is what standard error says about the protocol and the target.
    for line in events[1]["announcement"].as_array().unwrap() {
        let line = format!("obdkit: {}\n", line.as_str().unwrap());
        assert!(outcome.stderr.contains(&line), "{line}");
    }
    assert_eq!(events[1]["announcement"].as_array().unwrap().len(), 2);

    assert_eq!(events[2]["to"], "7DF");
    assert_eq!(events[2]["request"], "01 0C");
    assert_eq!(events[2]["framing_proven"], false);
    assert_eq!(events[2]["why"], "request not sent: `01 0C` to 7DF");
    assert!(events[2].get("answers").is_none());

    assert_eq!(events[3]["stage"], "needed");
    assert_eq!(events[6]["stage"], "passed");
    for check in [&events[3], &events[6]] {
        let line = format!("obdkit: {}\n", check["text"].as_str().unwrap());
        assert!(outcome.stderr.contains(&line), "{line}");
    }

    assert_eq!(
        events[4],
        json!({
            "v": 1, "run": events[4]["run"], "seq": 4, "time": events[4]["time"],
            "event": "request",
            "to": "7DF",
            "answers_from": "7E8 to 7EF",
            "request": "01 00",
            "answers": [{ "from": "7E8", "message": "41 00 BE 3F A8 13" }],
            "framing_proven": true,
        })
    );
    assert_eq!(events[5]["request"], "01 0C");
    assert_eq!(
        events[5]["answers"],
        json!([{ "from": "7E8", "message": "41 0C 1A F8" }])
    );
    assert_eq!(events[5]["framing_proven"], true);

    // The report is the report: standard output, to the letter.
    assert_eq!(events[7]["text"], outcome.stdout);
    assert_eq!(events[7]["json"]["command"], "obd-data");
    assert_eq!(events[7]["reads"], 1);
    assert_eq!(events[7]["failed_reads"], 0);

    assert_eq!(events[8]["exit_code"], 0);
    assert_eq!(events[8]["stop"], false);
    assert!(events[8].get("error").is_none());
}

#[test]
fn the_report_in_the_log_is_the_json_that_standard_output_holds() {
    let directory = TempDir::new("json");
    let outcome = obdkit_in(
        &with(&["obd-info", "--json"], &HS),
        vehicle_information(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(report["json"], outcome.json());
    // 29-bit answers are written with eight digits.
    let directory = TempDir::new("29bit");
    let fake = Fake::new().on(
        CanTarget::obd_functional_29bit(),
        &[0x09, 0x00],
        &[(0x18DA_F110, &[0x49, 0x00, 0x00, 0x00, 0x00, 0x00])],
    );
    obdkit_in(
        &["obd-info", "--protocol", "hs-can-500-29bit"],
        fake,
        &directory.env(),
    );
    let events = directory.events();
    assert_eq!(events[2]["to"], "18DB33F1");
    assert_eq!(events[2]["answers"][0]["from"], "18DAF110");
    assert_eq!(events[2]["answers_from"], "18DAF100 to 18DAF1FF");
}

#[test]
fn the_adapter_command_logs_the_identity_and_the_voltage() {
    let directory = TempDir::new("adapter");
    let outcome = obdkit_in(&["adapter"], Fake::new(), &directory.env());
    assert_eq!(outcome.code, 0);
    let events = directory.events();
    check_envelope(&events);
    assert_eq!(
        kinds(&events),
        ["command-started", "adapter", "report", "command-finished"]
    );
    assert_eq!(events[1]["device"], "OBDLink EX r0.0.0");
    assert_eq!(events[1]["firmware"], "STN2232 v0.0.0 [2000.01.01]");
    assert_eq!(events[1]["serial"], "*********");
    assert_eq!(events[1]["voltage"], 12.34);
    assert_eq!(events[1]["adapter_protocol"], "ISO 15765-4 (CAN 11/500)");
    assert_eq!(events[2]["text"], outcome.stdout);
    assert!(!directory.log_text().unwrap().contains("FAKE-0001"));

    let directory = TempDir::new("adapter-shown");
    obdkit_in(
        &["adapter", "--show-identifiers"],
        Fake::new(),
        &directory.env(),
    );
    let events = directory.events();
    assert_eq!(events[0]["identifiers_shown"], true);
    assert_eq!(events[1]["serial"], "FAKE-0001");
}

#[test]
fn a_failure_of_the_bus_is_logged_with_the_words_standard_error_has() {
    let directory = TempDir::new("can-error");
    let fake = Fake::new().fails(functional(), &[0x01, 0x00], can_error(&[0x01, 0x00]));
    let outcome = obdkit_in(&with(&["obd-pids"], &HS), fake, &directory.env());
    assert_eq!(outcome.code, 1);
    assert!(outcome.stdout.is_empty());
    let events = directory.events();
    check_envelope(&events);
    assert_eq!(
        kinds(&events),
        [
            "command-started",
            "protocol-selected",
            "request",
            "command-finished"
        ]
    );
    let error = events[2]["error"].as_str().unwrap();
    assert!(
        error.starts_with("CAN error on `STPX h:7DF, d:0100`"),
        "{error}"
    );
    assert!(events[2].get("answers").is_none());
    assert_eq!(events[2]["framing_proven"], false);
    assert_eq!(events[3]["exit_code"], 1);
    assert_eq!(events[3]["kind"], "can-error");
    assert_eq!(events[3]["stop"], true);
    assert_eq!(events[3]["error"], error);
    assert!(outcome.stderr.contains(&format!("error: {error}\n")));
}

#[test]
fn a_proving_read_that_proves_nothing_is_logged_as_refused_twice_and_stops() {
    let directory = TempDir::new("unproven");
    let fake = Fake::new()
        .fails(functional(), &[0x01, 0x0C], unproven())
        .on(functional(), &[0x01, 0x00], &[])
        .fails(functional(), &[0x01, 0x0C], unproven());
    let outcome = obdkit_in(&with(&["obd-data", "0C"], &HS), fake, &directory.env());
    assert_eq!(outcome.code, 1);
    let events = directory.events();
    assert_eq!(
        kinds(&events),
        [
            "command-started",
            "protocol-selected",
            "refusal",
            "framing-check",
            "request",
            "refusal",
            "framing-check",
            "command-finished",
        ]
    );
    assert_eq!(events[4]["answers"], json!([]));
    assert_eq!(events[4]["framing_proven"], false);
    assert_eq!(events[6]["stage"], "failed");
    assert_eq!(events[7]["kind"], "framing-unproven");
    assert_eq!(events[7]["stop"], true);
    let error = events[7]["error"].as_str().unwrap();
    assert!(error.contains("the framing is not proven, so the request was not sent"));
    // Both lines of the error, as standard error has them.
    assert!(outcome.stderr.contains(&format!("error: {error}\n")));
}

#[test]
fn a_report_with_failed_reads_is_logged_and_does_not_stop() {
    let directory = TempDir::new("partial");
    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0xF1, 0x87],
            &[(0x7E8, &[0x62, 0xF1, 0x87, 0x01])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x88],
            &[(0x7E8, &[0x7F, 0x22, 0x31])],
        );
    let words: Vec<&str> = ["uds-data", "F187", "F188"]
        .into_iter()
        .chain(ENGINE)
        .chain(HS)
        .collect();
    let outcome = obdkit_in(&words, fake, &directory.env());
    assert_eq!(outcome.code, 1);
    let events = directory.events();
    let report = &events[events.len() - 2];
    assert_eq!(report["event"], "report");
    assert_eq!(report["text"], outcome.stdout);
    assert_eq!(
        (&report["failed_reads"], &report["reads"]),
        (&json!(1), &json!(2))
    );
    let finished = events.last().unwrap();
    assert_eq!(finished["exit_code"], 1);
    assert_eq!(finished["kind"], "partial");
    assert_eq!(finished["stop"], false);
    assert_eq!(finished["error"], "1 of 2 reads failed");
}

#[test]
fn a_command_that_opens_no_adapter_is_logged_and_one_that_does_not_parse_is_not() {
    let directory = TempDir::new("no-adapter");
    let file = TempFile::new("log-no-adapter", DEFINITIONS);
    let outcome = obdkit_in(
        &with(&["values", file.path(), "CHARGE_STATE"], &HS),
        Fake::new(),
        &directory.env(),
    );
    assert!(outcome.opened.is_none());
    assert_eq!(
        kinds(&directory.events()),
        ["command-started", "report", "command-finished"]
    );

    let directory = TempDir::new("unparsed");
    for words in [&["--help"][..], &["obd-pids"], &["nonsense"], &[]] {
        let outcome = obdkit_in(words, Fake::new(), &directory.env());
        assert!(outcome.opened.is_none());
    }
    assert_eq!(directory.log_text(), None);
}

#[test]
fn a_file_that_is_refused_is_logged_as_a_failure_that_sent_nothing() {
    let directory = TempDir::new("refused-file");
    let outcome = obdkit_in(
        &with(&["values", "/dev/null", "X"], &HS),
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    let events = directory.events();
    assert_eq!(kinds(&events), ["command-started", "command-finished"]);
    assert_eq!(events[1]["kind"], "input");
    assert_eq!(events[1]["stop"], false);
    assert_eq!(events[1]["error"], "/dev/null: not a regular file");
}

// ---- masking and escaping

#[test]
fn identifiers_are_masked_in_the_log_as_they_are_on_standard_output() {
    let vin = std::str::from_utf8(FAKE_VIN).unwrap();
    let directory = TempDir::new("masked");
    let outcome = obdkit_in(
        &with(&["obd-info", "--port", "/dev/cu.usbserial-SERIAL99"], &HS),
        vehicle_information(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let text = directory.log_text().unwrap();
    assert!(!text.contains(vin));
    assert!(!text.contains(&vin[3..]));
    assert!(!text.contains("SERIAL99"));
    // The digits of the VIN's bytes are not there either.
    assert!(!text.contains("46 41 4B 45"), "{text}");
    let events = directory.events();
    assert_eq!(events[0]["arguments"][2], "/dev/cu.usbserial-********");
    let vin_request = events
        .iter()
        .find(|event| event["request"] == "09 02")
        .unwrap();
    assert_eq!(
        vin_request["answers"][0]["message"],
        format!("49 02 01{}", " **".repeat(17))
    );
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(report["text"], outcome.stdout);
    assert!(report["text"]
        .as_str()
        .unwrap()
        .contains("ZZZ**************"));
    assert_eq!(report["json"]["identifiers_masked"], true);

    // The record of UDS identifier F190, and an error that quotes the adapter.
    let directory = TempDir::new("masked-uds");
    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0xF1, 0x90],
            &[(0x7E8, &message(&[0x62, 0xF1, 0x90], FAKE_VIN, 0))],
        )
        .fails(
            engine(),
            &[0x22, 0xF1, 0x8C],
            obdkit_stn::Error::UnexpectedReply {
                command: "STPX h:7E0, d:22F18C".into(),
                reply: "7E8 10 14 62 F1 8C SERIAL99".into(),
            },
        );
    let words: Vec<&str> = ["uds-data", "F190", "F18C"]
        .into_iter()
        .chain(ENGINE)
        .chain(HS)
        .collect();
    let outcome = obdkit_in(&words, fake, &directory.env());
    assert_eq!(outcome.code, 1);
    let text = directory.log_text().unwrap();
    assert!(!text.contains(&vin[3..]));
    assert!(!text.contains("SERIAL99"));
    assert!(text.contains("withheld"));
}

#[test]
fn identifiers_are_in_the_log_in_full_only_with_show_identifiers() {
    let vin = std::str::from_utf8(FAKE_VIN).unwrap();
    let directory = TempDir::new("shown");
    let outcome = obdkit_in(
        &with(&["obd-info", "--show-identifiers"], &HS),
        vehicle_information(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0);
    let events = directory.events();
    assert_eq!(events[0]["identifiers_shown"], true);
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(report["text"], outcome.stdout);
    assert!(report["text"].as_str().unwrap().contains(vin));
}

#[test]
fn what_the_log_masks_does_not_change_what_the_report_says_was_masked() {
    // The answers hold text that the log masks as bytes, and the report prints
    // nothing masked: its note and its `identifiers_masked` stay as they are.
    let fake = || {
        Fake::new()
            .on(
                functional(),
                &[0x09, 0x00],
                &[(0x7E8, &[0x49, 0x00, 0x10, 0x00, 0x00, 0x00])],
            )
            .on(
                functional(),
                &[0x09, 0x04],
                &[(0x7E8, &message(&[0x49, 0x04, 0x01], b"CAL-0001", 8))],
            )
    };
    let directory = TempDir::new("mask-independent");
    let words = with(&["obd-info", "--json"], &HS);
    let logged = obdkit_in(&words, fake(), &directory.env());
    let plain = obdkit(&words, fake());
    assert_eq!(plain.json()["identifiers_masked"], false);
    assert_eq!(logged.stdout, plain.stdout);
    assert_eq!(logged.stderr, plain.stderr);
    assert!(directory.log_text().unwrap().contains("49 04 01 **"));
}

#[test]
fn text_in_the_log_is_escaped_and_every_event_is_one_line() {
    let directory = TempDir::new("escaped");
    // A file name with an escape sequence, a line break, a direction override and
    // markup in it. The file does not exist, so the error quotes the name.
    let name = "/nonexistent/\u{1b}[31m\nred\u{202e}<script>alert(1)</script>\\u{a}";
    let outcome = obdkit_in(
        &with(&["values", name, "X"], &HS),
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 1);
    let text = directory.log_text().unwrap();
    assert_eq!(text.lines().count(), 2);
    assert_eq!(text.matches('\n').count(), 2);
    for hidden in ['\u{1b}', '\u{202e}', '\r'] {
        assert!(!text.contains(hidden), "{hidden:?}");
    }
    let events = directory.events();
    let shown = "/nonexistent/\\u{1b}[31m\\u{a}red\\u{202e}<script>alert(1)</script>\\\\u{a}";
    assert_eq!(events[0]["arguments"][1], shown);
    // An error keeps a line break as one, and escapes each line.
    let error = events[1]["error"].as_str().unwrap();
    assert!(
        error.starts_with(&shown.replacen("\\u{a}", "\n", 1)),
        "{error}"
    );
    assert!(outcome.stderr.contains(&format!("error: {error}\n")));

    // Markup that a control unit sends is data in the log like any other text.
    let directory = TempDir::new("markup");
    let fake = Fake::new()
        .on(
            functional(),
            &[0x09, 0x00],
            &[(0x7E8, &[0x49, 0x00, 0x00, 0x40, 0x00, 0x00])],
        )
        .on(
            functional(),
            &[0x09, 0x0A],
            &[(
                0x7E8,
                &message(&[0x49, 0x0A, 0x01], b"<script>x</script>", 2),
            )],
        );
    let outcome = obdkit_in(&with(&["obd-info"], &HS), fake, &directory.env());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    let report = events
        .iter()
        .find(|event| event["event"] == "report")
        .unwrap();
    assert_eq!(report["text"], outcome.stdout);
    assert!(outcome.stdout.contains("<script>x</script>"));
}

// ---- logging changes nothing

#[test]
fn a_command_says_sends_and_asks_the_same_with_and_without_the_log() {
    let file = TempFile::new("log-same", DEFINITIONS);
    let battery = physical(0x7E5, 0x7ED);
    type Script = Box<dyn Fn() -> Fake>;
    let cases: Vec<(Vec<&str>, Script)> = vec![
        (vec!["adapter"], Box::new(Fake::new)),
        (
            vec!["adapter", "--json", "--show-identifiers"],
            Box::new(Fake::new),
        ),
        (with(&["obd-info"], &HS), Box::new(vehicle_information)),
        (
            with(&["obd-data", "0C", "--json", "--timeout", "300"], &HS),
            Box::new(|| {
                Fake::new()
                    .fails(functional(), &[0x01, 0x0C], unproven())
                    .on(
                        functional(),
                        &[0x01, 0x00],
                        &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])],
                    )
                    .on(
                        functional(),
                        &[0x01, 0x0C],
                        &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
                    )
            }),
        ),
        (
            with(&["obd-pids"], &HS),
            Box::new(|| Fake::new().fails(functional(), &[0x01, 0x00], can_error(&[0x01, 0x00]))),
        ),
        (
            with(&["obd-codes"], &HS),
            Box::new(|| {
                Fake::new()
                    .fails(functional(), &[0x03], unproven())
                    .on(
                        functional(),
                        &[0x01, 0x00],
                        &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])],
                    )
                    .on(functional(), &[0x03], &[(0x7E8, &[0x43, 0x00])])
                    .on(functional(), &[0x07], &[(0x7E8, &[0x47, 0x00])])
                    .on(functional(), &[0x0A], &[])
            }),
        ),
        (
            with(&with(&["uds-data", "F190", "F187", "--json"], &ENGINE), &HS),
            Box::new(|| {
                Fake::new()
                    .on(
                        engine(),
                        &[0x22, 0xF1, 0x90],
                        &[(0x7E8, &message(&[0x62, 0xF1, 0x90], FAKE_VIN, 0))],
                    )
                    .on(
                        engine(),
                        &[0x22, 0xF1, 0x87],
                        &[(0x7E8, &[0x7F, 0x22, 0x31])],
                    )
            }),
        ),
        (
            with(&with(&["uds-dtcs"], &ENGINE), &HS),
            Box::new(|| {
                Fake::new().on(
                    engine(),
                    &[0x19, 0x02, 0xFF],
                    &[(
                        0x7E8,
                        &[
                            0x59, 0x02, 0x2F, 0x01, 0x33, 0x00, 0x2F, 0x04, 0x20, 0x11, 0x08,
                        ],
                    )],
                )
            }),
        ),
        (
            with(&with(&["uds-dtcs"], &ENGINE), &HS),
            Box::new(|| {
                Fake::new().fails(
                    engine(),
                    &[0x19, 0x02, 0xFF],
                    obdkit_stn::Error::AdapterReset,
                )
            }),
        ),
        (
            with(
                &["values", file.path(), "PACK_VOLTAGE", "CHARGE_STATE"],
                &HS,
            ),
            Box::new(move || {
                Fake::new().on(
                    battery,
                    &[0x22, 0x1E, 0x3B],
                    &[(0x7ED, &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x01])],
                )
            }),
        ),
    ];
    for (at, (words, script)) in cases.iter().enumerate() {
        let directory = TempDir::new(&format!("same-{at}"));
        let logged = obdkit_in(words, script(), &directory.env());
        let plain = obdkit(words, script());
        assert_eq!(logged.code, plain.code, "{words:?}");
        assert_eq!(logged.stdout, plain.stdout, "{words:?}");
        assert_eq!(logged.stderr, plain.stderr, "{words:?}");
        assert_eq!(logged.sent, plain.sent, "{words:?}");
        // Standard error and everything asked of the adapter, in order.
        assert_eq!(logged.log, plain.log, "{words:?}");
        assert_eq!(logged.opened, plain.opened, "{words:?}");
        assert!(directory.log_text().is_some(), "{words:?}");
    }
}

// ---- where the log goes, and when it cannot be written

#[test]
fn the_log_can_be_turned_off_and_put_elsewhere() {
    let directory = TempDir::new("choice");
    let elsewhere = directory.path().join("elsewhere");
    let outcome = obdkit_in(
        &["adapter", "--no-session-log"],
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0);
    assert_eq!(directory.log_text(), None);
    // The option is taken before the environment.
    let outcome = obdkit_in(
        &["adapter", "--session-log", elsewhere.to_str().unwrap()],
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(outcome.code, 0);
    assert_eq!(directory.log_text(), None);
    let files: Vec<_> = std::fs::read_dir(&elsewhere).unwrap().collect();
    assert_eq!(files.len(), 1);
    let name = files[0]
        .as_ref()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    assert_eq!(
        name,
        format!(
            "{}.jsonl",
            crate::session::date(std::time::SystemTime::now())
        )
    );
    let outcome = obdkit_in(
        &["adapter", "--session-log", elsewhere.to_str().unwrap()],
        Fake::new(),
        &Env::without_session_log(),
    );
    assert_eq!(outcome.code, 0);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
}

#[test]
fn a_log_that_cannot_be_opened_is_said_once_and_the_command_carries_on() {
    let directory = TempDir::new("unwritable");
    // A file where the directory should be.
    std::fs::write(directory.path().join("sessions"), b"").unwrap();
    let script = || {
        Fake::new().on(
            functional(),
            &[0x01, 0x00],
            &[(0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x00])],
        )
    };
    let words = with(&["obd-pids"], &HS);
    let logged = obdkit_in(&words, script(), &directory.env());
    let plain = obdkit(&words, script());
    assert_eq!(logged.code, 0);
    assert_eq!(logged.stdout, plain.stdout);
    assert_eq!(logged.sent, plain.sent);
    let notes: Vec<&str> = logged
        .stderr
        .lines()
        .filter(|line| line.contains("session log"))
        .collect();
    assert_eq!(notes.len(), 1, "{}", logged.stderr);
    assert!(
        notes[0].starts_with("note: no session log: "),
        "{}",
        notes[0]
    );
    assert!(notes[0].ends_with("The command is not affected. --no-session-log turns the log off."));
    // It is said before the adapter is opened and before anything is sent.
    assert!(logged.at("no session log") < logged.at("request 7DF"));
    // Apart from the note, standard error is the same.
    assert_eq!(
        logged.stderr.replace(&format!("{}\n", notes[0]), ""),
        plain.stderr
    );
    assert_eq!(
        std::fs::read(directory.path().join("sessions")).unwrap(),
        b""
    );
}

/// A sink that takes `good` writes and fails every one after them.
struct Failing {
    good: usize,
    written: Rc<RefCell<Vec<u8>>>,
}

impl Write for Failing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.good == 0 {
            return Err(std::io::Error::other("the disk is full"));
        }
        self.good -= 1;
        self.written.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_log_that_fails_part_way_is_given_up_and_said_once() {
    let written = Rc::new(RefCell::new(Vec::new()));
    let session = Session::to_sink(
        Box::new(Failing {
            good: 2,
            written: Rc::clone(&written),
        }),
        false,
    );
    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0xF1, 0x00],
            &[(0x7E8, &[0x62, 0xF1, 0x00])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x01],
            &[(0x7E8, &[0x62, 0xF1, 0x01])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x02],
            &[(0x7E8, &[0x62, 0xF1, 0x02])],
        );
    let mut device = session.device(fake);
    session.command_started("uds-data", &[]);
    assert_eq!(session.take_problem(), None);
    // The second event is written, the third is not, and every request is carried
    // all the same.
    for low in 0..3u8 {
        let request = ReadRequest::new(&[0x22, 0xF1, low]).unwrap();
        assert_eq!(device.request(&engine(), &request).unwrap().len(), 1);
    }
    session.finished(0, None, false);
    let problem = session.take_problem().expect("the failure is kept");
    assert!(problem.contains("could not be written"), "{problem}");
    assert!(problem.contains("the disk is full"), "{problem}");
    assert_eq!(session.take_problem(), None);
    let written = String::from_utf8(written.borrow().clone()).unwrap();
    assert_eq!(written.lines().count(), 2, "{written}");
}

pub(super) fn git(directory: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn no_log_is_written_where_git_would_track_it() {
    let directory = TempDir::new("tracked");
    git(directory.path(), &["init", "-q"]);
    let outcome = obdkit_in(&["adapter"], Fake::new(), &directory.env());
    assert_eq!(outcome.code, 0);
    assert!(outcome.opened.is_some());
    assert!(
        outcome
            .stderr
            .contains("is inside a git work tree and git does not ignore it"),
        "{}",
        outcome.stderr
    );
    assert_eq!(outcome.stderr.matches("no session log").count(), 1);
    // Not even the directory is made.
    assert!(!directory.path().join("sessions").exists());

    // Under a directory that git ignores it is written, also when the directory is
    // not there yet.
    std::fs::write(directory.path().join(".gitignore"), "/local/\n").unwrap();
    let env = Env {
        session_log: Some(directory.path().join("local/sessions").into()),
        ..Env::default()
    };
    let outcome = obdkit_in(&["adapter"], Fake::new(), &env);
    assert_eq!(outcome.code, 0);
    assert!(
        !outcome.stderr.contains("session log"),
        "{}",
        outcome.stderr
    );
    assert_eq!(
        std::fs::read_dir(directory.path().join("local/sessions"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn two_invocations_at_once_append_whole_lines() {
    const RUNS: usize = 40;
    let directory = TempDir::new("concurrent");
    let env = directory.env();
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let env = env.clone();
            std::thread::spawn(move || {
                for _ in 0..RUNS {
                    let fake = Fake::new().on(
                        functional(),
                        &[0x09, 0x00],
                        &[(0x7E8, &[0x49, 0x00, 0x00, 0x00, 0x00, 0x00])],
                    );
                    let outcome = obdkit_in(&with(&["obd-info"], &HS), fake, &env);
                    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    // Every line is a whole event, and every run has its events in order with
    // nothing missing.
    let events = directory.events();
    let mut runs: std::collections::BTreeMap<String, Vec<&Json>> = Default::default();
    for event in &events {
        runs.entry(event["run"].as_str().unwrap().to_owned())
            .or_default()
            .push(event);
    }
    assert_eq!(runs.len(), 2 * RUNS);
    for events in runs.values() {
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "command-started",
                "protocol-selected",
                "request",
                "report",
                "command-finished"
            ]
        );
        for (at, event) in events.iter().enumerate() {
            assert_eq!(event["seq"], at);
        }
    }
}

// ---- what stops the procedure

/// Runs `words` with and without the log and returns the last event of the log, after
/// checking that standard error ends in the stop line exactly when the log says
/// `stop`, either way.
fn finished(name: &str, words: &[&str], script: impl Fn() -> Fake) -> (Outcome, Json) {
    let directory = TempDir::new(name);
    let logged = obdkit_in(words, script(), &directory.env());
    let plain = obdkit(words, script());
    assert_eq!(logged.stderr, plain.stderr);
    let last = directory.events().pop().unwrap();
    assert_eq!(last["event"], "command-finished");
    let stop_line = format!("\n{}\n", crate::STOP);
    assert_eq!(
        logged.stderr.ends_with(&stop_line),
        last["stop"] == true,
        "{}",
        logged.stderr
    );
    assert_eq!(
        logged.stderr.matches("\nstop: ").count(),
        usize::from(last["stop"] == true)
    );
    (logged, last)
}

#[test]
fn what_the_procedure_calls_a_finding_does_not_stop_and_what_it_stops_on_does() {
    let proof: &[(u32, &[u8])] = &[(0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13])];

    // Findings: exit code 1, and no stop.
    // Nobody answers the list of information types. Service 09 needs no proof.
    let (outcome, last) = finished("stop-info", &with(&["obd-info"], &HS), || {
        Fake::new().on(functional(), &[0x09, 0x00], &[])
    });
    assert_eq!((outcome.code, outcome.stdout.as_str()), (1, ""));
    assert_eq!(
        (&last["kind"], &last["stop"]),
        (&json!("no-answer"), &json!(false))
    );
    // A kind of trouble code nobody answers.
    let (outcome, last) = finished(
        "stop-codes",
        &with(&["obd-codes", "permanent"], &HS),
        || Fake::new().on(functional(), &[0x0A], &[]),
    );
    assert_eq!(outcome.code, 1);
    assert_eq!(last["stop"], false);
    // The framing is proven and then nobody answers the PID.
    let (outcome, last) = finished("stop-data", &with(&["obd-data", "0C"], &HS), || {
        Fake::new()
            .fails(functional(), &[0x01, 0x0C], unproven())
            .on(functional(), &[0x01, 0x00], proof)
            .on(functional(), &[0x01, 0x0C], &[])
    });
    assert_eq!(outcome.code, 1);
    assert_eq!(
        (&last["kind"], &last["stop"]),
        (&json!("no-answer"), &json!(false))
    );
    // A control unit that does not support the service.
    let (outcome, last) = finished(
        "stop-unsupported",
        &with(&with(&["uds-data", "F187"], &ENGINE), &HS),
        || {
            Fake::new().on(
                engine(),
                &[0x22, 0xF1, 0x87],
                &[(0x7E8, &[0x7F, 0x22, 0x11])],
            )
        },
    );
    assert_eq!(outcome.code, 1);
    assert_eq!(
        (&last["kind"], &last["stop"]),
        (&json!("partial"), &json!(false))
    );

    // Stops. `01 00` of obd-pids is the proving read: unanswered, it stops.
    let (outcome, last) = finished("stop-pids", &with(&["obd-pids"], &HS), || {
        Fake::new().on(functional(), &[0x01, 0x00], &[])
    });
    assert_eq!((outcome.code, outcome.stdout.as_str()), (1, ""));
    assert_eq!(
        (&last["kind"], &last["stop"]),
        (&json!("no-answer"), &json!(true))
    );
    // Answered, and not as service 01 PID 00.
    let (outcome, last) = finished("stop-pids-other", &with(&["obd-pids"], &HS), || {
        Fake::new().on(functional(), &[0x01, 0x00], &[(0x7E8, &[0x7F, 0x00, 0x11])])
    });
    assert_eq!(outcome.code, 1);
    assert_eq!(last["stop"], true);
    // A proving read that proves nothing, a CAN error, a restart, a timeout, another
    // error of the driver.
    let (_, last) = finished("stop-unproven", &with(&["obd-data", "0C"], &HS), || {
        Fake::new()
            .fails(functional(), &[0x01, 0x0C], unproven())
            .on(functional(), &[0x01, 0x00], &[])
            .fails(functional(), &[0x01, 0x0C], unproven())
    });
    assert_eq!(last["stop"], true);
    type Make = fn() -> obdkit_stn::Error;
    let errors: [(&str, Make); 4] = [
        ("stop-can", || can_error(&[0x09, 0x00])),
        ("stop-restart", || obdkit_stn::Error::AdapterReset),
        ("stop-timeout", || obdkit_stn::Error::Timeout {
            command: "STPX h:7DF, d:0900".into(),
        }),
        ("stop-framing", || {
            obdkit_stn::Error::Reassembly("`7E8 21 00`: bad".into())
        }),
    ];
    for (name, error) in errors {
        let (outcome, last) = finished(name, &with(&["obd-info"], &HS), || {
            Fake::new().fails(functional(), &[0x09, 0x00], error())
        });
        assert_eq!(outcome.code, 1, "{name}");
        assert_eq!(last["stop"], true, "{name}");
    }
}

// ---- more of what the log holds

#[test]
fn the_name_of_a_serial_device_is_masked_whole_when_it_is_not_a_usbserial_name() {
    let by_id = "/dev/serial/by-id/usb-FTDI_OBDLink_EX_SERIAL99-if00-port0";
    let directory = TempDir::new("by-id");
    let outcome = obdkit_in(&["adapter", "--port", by_id], Fake::new(), &directory.env());
    assert_eq!(outcome.code, 0);
    assert_eq!(outcome.opened, Some((Some(by_id.to_owned()), 115_200)));
    let text = directory.log_text().unwrap();
    assert!(!text.contains("SERIAL99"), "{text}");
    assert!(!text.contains("FTDI"), "{text}");
    let events = directory.events();
    assert_eq!(
        events[0]["arguments"],
        json!([
            "adapter",
            "--port",
            format!(
                "/dev/serial/by-id/{}",
                "*".repeat(by_id.len() - "/dev/serial/by-id/".len())
            )
        ])
    );
    // A name with no directory, and one that says `usbserial-`.
    for (port, shown) in [
        ("ttyUSB0", "*******"),
        ("/dev/cu.usbserial-SERIAL99", "/dev/cu.usbserial-********"),
    ] {
        let directory = TempDir::new("port-names");
        obdkit_in(&["adapter", "--port", port], Fake::new(), &directory.env());
        assert_eq!(directory.events()[0]["arguments"][2], shown, "{port}");
    }
    // Only the value of --port is a device: another argument is left as it is.
    let directory = TempDir::new("port-other");
    obdkit_in(
        &with(&["values", "/nonexistent/by-id/SERIAL99", "X"], &HS),
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(
        directory.events()[0]["arguments"][1],
        "/nonexistent/by-id/SERIAL99"
    );
    // In full when identifiers are shown.
    let directory = TempDir::new("by-id-shown");
    obdkit_in(
        &["adapter", "--port", by_id, "--show-identifiers"],
        Fake::new(),
        &directory.env(),
    );
    assert_eq!(directory.events()[0]["arguments"][2], by_id);
}

#[test]
fn a_request_other_than_01_00_can_prove_the_framing_and_the_log_says_so() {
    let directory = TempDir::new("proven-info");
    obdkit_in(
        &with(&["obd-info"], &HS),
        vehicle_information(),
        &directory.env(),
    );
    let requests: Vec<Json> = directory
        .events()
        .into_iter()
        .filter(|event| event["event"] == "request")
        .collect();
    assert_eq!(requests.len(), 5);
    assert!(requests.iter().all(|event| event["framing_proven"] == true));

    // A negative response of three bytes that names the service proves it, a
    // positive response to another identifier does not, and silence does not.
    let directory = TempDir::new("proven-uds");
    let fake = Fake::new()
        .on(engine(), &[0x22, 0xF1, 0x87], &[])
        .on(
            engine(),
            &[0x22, 0xF1, 0x88],
            &[(0x7E8, &[0x62, 0x00, 0x88, 0x01])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x89],
            &[(0x7E8, &[0x7F, 0x22, 0x31])],
        )
        .on(engine(), &[0x22, 0xF1, 0x8A], &[]);
    let words = with(
        &with(&["uds-data", "F187", "F188", "F189", "F18A"], &ENGINE),
        &HS,
    );
    obdkit_in(&words, fake, &directory.env());
    let proven: Vec<bool> = directory
        .events()
        .iter()
        .filter(|event| event["event"] == "request")
        .map(|event| event["framing_proven"] == true)
        .collect();
    assert_eq!(proven, [false, false, true, true]);
}

// ---- more of where the log may be written

#[test]
fn no_log_is_written_when_git_cannot_say_whether_the_place_is_tracked() {
    let directory = TempDir::new("git-unsure");
    // What stands where a repository's `.git` would be is not one git can read.
    std::fs::write(directory.path().join(".git"), "nonsense\n").unwrap();
    let outcome = obdkit_in(&["adapter"], Fake::new(), &directory.env());
    assert_eq!(outcome.code, 0);
    assert!(outcome.opened.is_some());
    assert!(
        outcome
            .stderr
            .contains("note: no session log: git could not say whether"),
        "{}",
        outcome.stderr
    );
    assert!(!directory.path().join("sessions").exists());
}

#[cfg(unix)]
mod files {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn today(directory: &TempDir) -> PathBuf {
        directory.path().join("sessions").join(format!(
            "{}.jsonl",
            crate::session::date(std::time::SystemTime::now())
        ))
    }

    /// Runs `adapter` and checks that it was refused its log and carried on.
    fn refused(directory: &TempDir, why: &str) {
        let outcome = obdkit_in(&["adapter"], Fake::new(), &directory.env());
        assert_eq!(outcome.code, 0);
        assert!(outcome.stdout.starts_with("Device:"));
        assert_eq!(outcome.stderr.matches("note: no session log: ").count(), 1);
        assert!(outcome.stderr.contains(why), "{}", outcome.stderr);
    }

    #[test]
    fn the_directory_is_made_for_its_owner_only_and_a_readable_file_is_closed() {
        let directory = TempDir::new("modes");
        obdkit_in(&["adapter"], Fake::new(), &directory.env());
        assert_eq!(mode(&directory.path().join("sessions")), 0o700);
        let file = today(&directory);
        assert_eq!(mode(&file), 0o600);
        // A file that somebody left readable is tightened before it is written to.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        obdkit_in(&["adapter"], Fake::new(), &directory.env());
        assert_eq!(mode(&file), 0o600);
        assert_eq!(directory.events().len(), 8);
    }

    #[test]
    fn a_link_where_the_log_should_be_is_not_followed() {
        let directory = TempDir::new("link");
        std::fs::create_dir(directory.path().join("sessions")).unwrap();
        let elsewhere = directory.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, "kept").unwrap();
        std::os::unix::fs::symlink(&elsewhere, today(&directory)).unwrap();
        refused(&directory, ".jsonl: ");
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "kept");
        // A link that leads nowhere creates nothing either.
        std::fs::remove_file(today(&directory)).unwrap();
        let nowhere = directory.path().join("nowhere.txt");
        std::os::unix::fs::symlink(&nowhere, today(&directory)).unwrap();
        refused(&directory, ".jsonl: ");
        assert!(!nowhere.exists());
    }

    #[test]
    fn a_pipe_or_a_directory_where_the_log_should_be_does_not_hold_the_command_up() {
        let directory = TempDir::new("pipe");
        std::fs::create_dir(directory.path().join("sessions")).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(today(&directory))
            .status()
            .expect("mkfifo runs");
        assert!(made.success());
        // Nothing reads the pipe: opening it without the flag would wait for ever.
        refused(&directory, ".jsonl: ");
        std::fs::remove_file(today(&directory)).unwrap();
        std::fs::create_dir(today(&directory)).unwrap();
        refused(&directory, ".jsonl: ");
    }
}
