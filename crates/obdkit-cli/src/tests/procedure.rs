//! The record of the first vehicle procedure, as the tool keeps it: what each command
//! puts on record, what it is refused before, a stop and the reset by a person, and
//! that the record changes nothing that is sent to the adapter.

use super::listen::{listen_words, some_traffic};
use super::raw_read::{answered, identified, sanctions, with_file};
use super::session_log::TempDir;
use super::*;
use crate::procedure::{adapter_id, classify, NOT_A_TERMINAL, PROCEDURE_FIRMWARE};
use obdkit_local::procedure::{Outcome as Ended, Place, Reading, Record, Step, Use, RESET_COMMAND};
use obdkit_stn::Ended as ListenEnded;

const SUPPORTED: &[u8] = &[0x41, 0x00, 0x00, 0x00, 0x00, 0x00];
const VIN: &str = "ZZZFAKEFAKEFAKEZZ";

/// The adapter the procedure is for: the firmware `docs/driver.md` measured.
fn identity() -> Identity {
    Identity {
        device: "OBDLink EX r0.0.0".into(),
        firmware: PROCEDURE_FIRMWARE.into(),
        serial: "FAKE-0001".into(),
    }
}

/// That adapter, reading `volts` on its plug.
fn adapter_reading(volts: f32) -> Fake {
    let mut fake = Fake::new();
    fake.identity = Ok(identity());
    fake.volts = volts;
    fake
}

/// A record and a session log of a test, each in a directory of its own.
struct Kept {
    directory: TempDir,
}

impl Kept {
    fn new(name: &str) -> Kept {
        Kept {
            directory: TempDir::new(&format!("kept-record-{name}")),
        }
    }

    fn record(&self) -> Record {
        Record::at(&self.directory.path().join("procedure"))
    }

    fn env(&self) -> Env {
        Env {
            procedure: Some(self.directory.path().join("procedure")),
            ..self.directory.env()
        }
    }

    fn run(&self, words: &[&str], fake: Fake) -> Outcome {
        obdkit_in(words, fake, &self.env())
    }

    fn run_with(&self, words: &[&str], fake: Fake, env: Env) -> Outcome {
        obdkit_in(
            words,
            fake,
            &Env {
                procedure: Some(self.directory.path().join("procedure")),
                ..env
            },
        )
    }

    fn shown(&self) -> Vec<&'static str> {
        self.record()
            .status()
            .unwrap()
            .shown
            .iter()
            .map(|shown| shown.step.id())
            .collect()
    }

    fn blocked(&self) -> Option<String> {
        self.record().status().unwrap().blocked
    }

    /// The events of the session log that are about the record.
    fn procedure_events(&self) -> Vec<Json> {
        self.directory
            .events()
            .into_iter()
            .filter(|event| event["event"] == "procedure")
            .collect()
    }
}

/// Puts on record, as the tools do, the readings of step 1 and every step up to
/// `last`, for the adapter `identity`.
pub(super) fn shown_up_to(record: &Record, identity: &Identity, last: Step) {
    shown_on(record, identity, last, VIN);
}

/// The same, on the vehicle with the identification number `vin`.
pub(super) fn shown_on(record: &Record, identity: &Identity, last: Step, vin: &str) {
    let adapter = adapter_id(identity);
    record
        .reading(
            &Reading::NothingOnThePlug {
                adapter: adapter.clone(),
                volts: 0.0,
            },
            "test",
        )
        .unwrap();
    record
        .reading(
            &Reading::OnAVehicle {
                adapter,
                volts: 12.6,
            },
            "test",
        )
        .unwrap();
    if last == Step::Adapter {
        return;
    }
    for step in Step::ALL.into_iter().skip(1) {
        if step == Step::ListenNamed && last != Step::ListenNamed {
            continue;
        }
        show_on(record, step, vin);
        if step == last {
            return;
        }
    }
}

/// Puts one step on record as shown, as the tool that ran it does.
fn show(record: &Record, step: Step) {
    show_on(record, step, VIN);
}

fn show_on(record: &Record, step: Step, vin: &str) {
    let (begun, _) = record.begin(Use::Step(step), "test").unwrap();
    let vin = (step == Step::Info).then(|| vin.to_owned());
    record.end(&begun, &Ended::Shown { vin }, "test").unwrap();
}

fn pids() -> Fake {
    Fake::new().on(functional(), &[0x01, 0x00], &[(0x7E8, SUPPORTED)])
}

fn info() -> Fake {
    Fake::new()
        .on(
            functional(),
            &[0x09, 0x00],
            &[(0x7E8, &[0x49, 0x00, 0x40, 0x00, 0x00, 0x00])],
        )
        .on(
            functional(),
            &[0x09, 0x02],
            &[(0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0))],
        )
}

fn codes() -> Fake {
    Fake::new()
        .on(functional(), &[0x03], &[(0x7E8, &[0x43, 0x00])])
        .on(functional(), &[0x07], &[(0x7E8, &[0x47, 0x00])])
        .on(functional(), &[0x0A], &[(0x7E8, &[0x4A, 0x00])])
}

fn data() -> Fake {
    Fake::new().on(
        functional(),
        &[0x01, 0x0C],
        &[(0x7E8, &[0x41, 0x0C, 0x00, 0x00])],
    )
}

/// The step's own form of a listen, with its capture under `directory`.
fn listen_step(directory: &TempDir) -> Vec<String> {
    let mut words = listen_words(directory);
    words.push("--prove-read-path".into());
    words
}

fn heard_and_proven() -> Fake {
    Fake::new()
        .hears(Ok(some_traffic()))
        .on(functional(), &[0x01, 0x00], &[(0x7E8, SUPPORTED)])
}

fn raw_read_step(file: &str) -> Vec<String> {
    [
        "raw-read",
        "example",
        "50:block:FB",
        "--sanctions",
        file,
        "--interval",
        "0",
        "--protocol",
        "hs-can-500",
        "--prove-read-path",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn read_and_proven() -> Fake {
    identified()
        .raw(answered())
        .on(functional(), &[0x01, 0x00], &[(0x7E8, SUPPORTED)])
}

fn words(words: &[String]) -> Vec<&str> {
    words.iter().map(String::as_str).collect()
}

/// A command the record refused: exit 1, `refused:`, no `stop:` line, and nothing
/// opened or sent.
fn assert_refused(outcome: &Outcome, why: &str) {
    assert_eq!(outcome.code, 1, "{}", outcome.stderr);
    assert!(
        outcome.stderr.contains("error: refused: "),
        "{}",
        outcome.stderr
    );
    assert!(
        outcome.stderr.contains(why),
        "`{why}` in {}",
        outcome.stderr
    );
    assert!(
        outcome
            .stderr
            .contains("Nothing was opened and nothing was sent"),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("\nstop:"), "{}", outcome.stderr);
    assert_eq!(outcome.opened, None);
    assert!(outcome.sent.is_empty() && outcome.raw_sent.is_empty());
    assert_eq!(outcome.stdout, "");
}

#[test]
fn the_adapter_puts_where_it_is_on_record_and_sends_nothing() {
    let kept = Kept::new("adapter");
    let off = kept.run(&["adapter"], adapter_reading(0.0));
    assert_eq!(off.code, 0, "{}", off.stderr);
    assert!(
        off.stderr
            .contains("procedure: the adapter is on no vehicle"),
        "{}",
        off.stderr
    );
    assert!(off.sent.is_empty());
    assert!(matches!(
        kept.record().status().unwrap().place,
        Place::NoVehicle { .. }
    ));
    let on = kept.run(&["adapter"], adapter_reading(12.6));
    assert_eq!(on.code, 0, "{}", on.stderr);
    assert!(
        on.stderr.contains("procedure: step 1 shown"),
        "{}",
        on.stderr
    );
    assert_eq!(kept.shown(), ["1"]);
    // The record holds no serial number: a digest of it.
    let log = std::fs::read_to_string(
        kept.directory
            .path()
            .join("procedure/adapter/log-0001.jsonl"),
    )
    .unwrap();
    assert!(!log.contains("FAKE-0001"), "{log}");
    assert!(log.contains(&adapter_id(&identity()).id));
}

#[test]
fn step_1_stops_on_a_low_or_high_supply_and_an_error_and_refuses_another_firmware() {
    // Another firmware: nothing was sent, so it is a refusal and not a stop, and the
    // place is not known until the adapter is read again.
    let kept = Kept::new("firmware");
    kept.run(&["adapter"], adapter_reading(0.0));
    let mut other = Fake::new();
    other.volts = 12.6;
    let ran = kept.run(&["adapter"], other);
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("step 1 is refused: the firmware is `STN2232 v0.0.0 [2000.01.01]`"),
        "{}",
        ran.stderr
    );
    assert!(kept.blocked().is_none());
    assert_eq!(kept.record().status().unwrap().place, Place::Unknown);
    assert_refused(
        &kept.run(&with(&["obd-pids"], &HS), Fake::new()),
        "does not know",
    );
    for (name, fake, why) in [
        ("low", adapter_reading(11.9), "11.9"),
        ("high", adapter_reading(15.2), "15.2"),
    ] {
        let kept = Kept::new(name);
        kept.run(&["adapter"], adapter_reading(0.0));
        let ran = kept.run(&["adapter"], fake);
        assert_eq!(ran.code, 0, "{}", ran.stderr);
        assert!(
            ran.stderr.contains("step 1 stopped the procedure"),
            "{}",
            ran.stderr
        );
        assert!(kept.blocked().unwrap().contains(why), "{name}");
        assert_refused(
            &kept.run(&with(&["obd-pids"], &HS), Fake::new()),
            "has a stop",
        );
    }
    // An adapter that fails while the record has it on a vehicle stops.
    let kept = Kept::new("error");
    kept.run(&["adapter"], adapter_reading(0.0));
    kept.run(&["adapter"], adapter_reading(12.6));
    let mut failing = adapter_reading(12.6);
    failing.identity = Err(obdkit_stn::Error::Timeout {
        command: "STDI".into(),
    });
    let ran = kept.run(&["adapter"], failing);
    assert_eq!(ran.code, 1);
    assert!(kept.blocked().unwrap().contains("timeout"));
}

#[test]
fn nothing_that_uses_a_bus_runs_before_the_adapter_has_been_read() {
    let kept = Kept::new("unknown");
    for command in [
        with(&["obd-pids"], &HS),
        with(&["obd-info"], &HS),
        with(&["uds-data", "F190"], &[&ENGINE[..], &HS[..]].concat()),
        with(&["obd-pids"], &["--protocol", "hs-can-250"]),
    ] {
        assert_refused(
            &kept.run(&command, Fake::new()),
            "does not know where the adapter is",
        );
    }
}

#[test]
fn each_command_of_the_procedure_is_refused_before_its_step_and_recorded_after_it() {
    let kept = Kept::new("walk");
    let record = kept.record();
    kept.run(&["adapter"], adapter_reading(0.0));
    kept.run(&["adapter"], adapter_reading(12.6));
    // Step 2 is obdkit-adapter's.
    assert_refused(
        &kept.run(&with(&["obd-pids"], &HS), Fake::new()),
        "after step 2 of docs/first-vehicle.md, and that step has not been shown in this \
         connection",
    );
    show(&record, Step::Probe);
    assert_refused(
        &kept.run(&with(&["obd-info"], &HS), Fake::new()),
        "after step 3-pids",
    );

    let ran = kept.run(&with(&["obd-pids"], &HS), pids());
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(
        ran.stderr.contains("procedure: step 3-pids shown"),
        "{}",
        ran.stderr
    );
    // Nothing after obd-info runs before it has read the vehicle's number.
    assert_refused(
        &kept.run(&with(&["obd-codes"], &HS), Fake::new()),
        "after step 3-info",
    );

    let ran = kept.run(&with(&["obd-info"], &HS), info());
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("tied to the vehicle whose identification number ends in FAKEZZ"),
        "{}",
        ran.stderr
    );
    // No more of the number than its end.
    assert!(!ran.stderr.contains(VIN));
    assert_eq!(kept.shown(), ["1", "2", "3-pids", "3-info"]);

    let directory = TempDir::new("procedure-walk-capture");
    assert_refused(
        &kept.run(&words(&listen_step(&directory)), Fake::new()),
        "after step 3-codes",
    );
    assert_refused(
        &kept.run(
            &with(&["uds-data", "F190"], &[&ENGINE[..], &HS[..]].concat()),
            Fake::new(),
        ),
        "after step 3-codes",
    );
    for (command, fake, step) in [
        (with(&["obd-codes"], &HS), codes(), "3-codes"),
        (with(&["obd-data", "0C"], &HS), data(), "3-data"),
    ] {
        let ran = kept.run(&command, fake);
        assert_eq!(ran.code, 0, "{}", ran.stderr);
        assert!(
            ran.stderr.contains(&format!("step {step} shown")),
            "{}",
            ran.stderr
        );
    }
    // The last read of step 3 and step 4a are obdkit-adapter's.
    assert_refused(
        &kept.run(&words(&listen_step(&directory)), Fake::new()),
        "after step 3-unit",
    );
    show(&record, Step::Unit);
    assert_refused(
        &kept.run(&words(&listen_step(&directory)), Fake::new()),
        "after step 4a",
    );
    show(&record, Step::ListenRecorded);

    // A wider listen comes after 4b, and 4b is only the listen with the request after
    // it.
    let mut everything = listen_words(&directory);
    everything.retain(|word| !word.starts_with("01200021") && !word.starts_with("18DAF100"));
    everything.push("--everything".into());
    assert_refused(&kept.run(&words(&everything), Fake::new()), "after step 4b");
    assert_refused(
        &kept.run(&words(&listen_words(&directory)), Fake::new()),
        "after step 4b",
    );
    let ran = kept.run(&words(&listen_step(&directory)), heard_and_proven());
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(ran.stderr.contains("step 4b shown"), "{}", ran.stderr);

    let (_sanctions, file) = with_file("procedure-walk", &sanctions());
    assert_refused(
        &kept.run(&words(&raw_read_step(&file)), Fake::new()),
        "after step 5a",
    );
    show(&record, Step::RawSession);
    // Two reads, or no request afterwards, are not the step: they come after it.
    let mut two = raw_read_step(&file);
    two.insert(3, "50:block:F5".into());
    assert_refused(&kept.run(&words(&two), Fake::new()), "after step 5b");
    let mut unproven = raw_read_step(&file);
    unproven.pop();
    assert_refused(&kept.run(&words(&unproven), Fake::new()), "after step 5b");
    let ran = kept.run(&words(&raw_read_step(&file)), read_and_proven());
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(ran.stderr.contains("step 5b shown"), "{}", ran.stderr);
    assert_eq!(
        kept.shown(),
        ["1", "2", "3-pids", "3-info", "3-codes", "3-data", "3-unit", "4a", "4b", "5a", "5b"]
    );
    // After it, a raw read in another form runs, and is no step.
    let ran = kept.run(&words(&unproven), identified().raw(answered()));
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(!ran.stderr.contains("refused"), "{}", ran.stderr);
    assert!(kept.blocked().is_none());
}

#[test]
fn a_stop_is_recorded_and_blocks_every_command_until_a_person_at_a_terminal_resets() {
    let kept = Kept::new("stop");
    shown_up_to(&kept.record(), &identity(), Step::Codes);
    let failing = Fake::new().fails(
        functional(),
        &[0x01, 0x0C],
        obdkit_stn::Error::Fault {
            command: "STPX h:7DF, d:010C".into(),
            fault: Fault::CanError,
        },
    );
    let ran = kept.run(&with(&["obd-data", "0C"], &HS), failing);
    assert_eq!(ran.code, 1);
    assert!(
        ran.stderr.contains("step 3-data stopped the procedure"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr.trim_end().ends_with(crate::STOP),
        "{}",
        ran.stderr
    );
    assert!(kept.blocked().unwrap().contains("CAN error"));
    // Every command that uses a bus is refused, the one that stopped among them.
    for command in [with(&["obd-data", "0C"], &HS), with(&["obd-pids"], &HS)] {
        assert_refused(&kept.run(&command, Fake::new()), "has a stop");
    }
    // The adapter can still be read, and that changes nothing.
    let read = kept.run(&["adapter"], adapter_reading(0.0));
    assert_eq!(read.code, 0);
    assert!(read.stderr.contains("changes nothing"), "{}", read.stderr);
    assert!(kept.blocked().is_some());
    let shown = kept.run(&["procedure"], Fake::new());
    assert_eq!(shown.code, 0);
    assert!(shown.stdout.contains("STOP: "), "{}", shown.stdout);
    assert!(shown.stdout.contains(RESET_COMMAND));

    // Nobody at a terminal, a person the system did not authenticate, a wrong line:
    // nothing is reset.
    for env in [
        Env::default(),
        Env {
            authenticated: Some(Err("the operating system did not authenticate".into())),
            typed: Some(Ok("reset FAKEZZ".into())),
            ..Env::default()
        },
        Env {
            authenticated: Some(Ok(())),
            typed: Some(Ok("reset".into())),
            ..Env::default()
        },
        Env {
            authenticated: Some(Ok(())),
            typed: Some(Err(NOT_A_TERMINAL.into())),
            ..Env::default()
        },
    ] {
        let ran = kept.run_with(&["procedure-reset"], Fake::new(), env);
        assert_eq!(ran.code, 1, "{}", ran.stderr);
        assert!(ran.stderr.contains("error: refused: "), "{}", ran.stderr);
        assert!(ran.stderr.contains("Nothing was reset"), "{}", ran.stderr);
        assert_eq!(ran.opened, None);
        assert!(kept.blocked().is_some());
    }
    let ran = kept.run_with(&["procedure-reset"], Fake::new(), Env::default());
    assert!(ran.stderr.contains(NOT_A_TERMINAL), "{}", ran.stderr);

    let ran = kept.run_with(
        &["procedure-reset"],
        Fake::new(),
        Env {
            authenticated: Some(Ok(())),
            typed: Some(Ok("reset FAKEZZ".into())),
            ..Env::default()
        },
    );
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(ran.stderr.contains("type `reset FAKEZZ`"), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("reset: the record of the vehicle"),
        "{}",
        ran.stdout
    );
    assert_eq!(ran.opened, None);
    let status = kept.record().status().unwrap();
    assert!(status.blocked.is_none());
    assert_eq!(status.place, Place::Unknown);
    // Everything starts again from step 1.
    assert_refused(
        &kept.run(&with(&["obd-pids"], &HS), Fake::new()),
        "does not know",
    );
}

#[test]
fn the_reset_takes_no_option_that_could_stand_in_for_the_person() {
    for refused in [
        &["procedure-reset", "--yes"][..],
        &["procedure-reset", "--json"],
        &["procedure-reset", "reset"],
        &["procedure-reset", "--protocol", "hs-can-500"],
        &["procedure-reset", "--show-identifiers"],
        &["procedure", "--port", "/dev/x"],
        &["procedure", "--show-identifiers"],
    ] {
        let parsed = crate::args::parse(refused.iter().map(OsString::from));
        assert!(parsed.is_err(), "{refused:?}");
    }
    // The sources take the line from standard input at a terminal and nowhere else.
    let source = include_str!("../procedure.rs");
    let reset = &source[source.find("fn typed_by_the_person").unwrap()..];
    let reset = &reset[..reset.find("\n}\n").unwrap()];
    for absent in ["std::env::var", "args", "File::open", "read_to_string"] {
        assert!(!reset.contains(absent), "{absent}");
    }
    assert!(reset.contains("is_terminal()"));
    assert!(reset.contains("sudo_authenticates()"));
}

#[test]
fn a_finding_does_not_stop_and_a_step_is_shown_only_as_it_must_end() {
    let kept = Kept::new("finding");
    shown_up_to(&kept.record(), &identity(), Step::Pids);
    // A vehicle that offers no number over service 09 is not identified.
    let no_vin = Fake::new().on(
        functional(),
        &[0x09, 0x00],
        &[(0x7E8, &[0x49, 0x00, 0x00, 0x00, 0x00, 0x00])],
    );
    let ran = kept.run(&with(&["obd-info"], &HS), no_vin);
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(
        ran.stderr.contains("step 3-info is not shown"),
        "{}",
        ran.stderr
    );
    assert!(kept.blocked().is_none());
    assert_eq!(kept.record().status().unwrap().vin(), None);
    // Two control units that give different numbers neither.
    let two = Fake::new()
        .on(
            functional(),
            &[0x09, 0x00],
            &[
                (0x7E8, &[0x49, 0x00, 0x40, 0x00, 0x00, 0x00]),
                (0x7E9, &[0x49, 0x00, 0x40, 0x00, 0x00, 0x00]),
            ],
        )
        .on(
            functional(),
            &[0x09, 0x02],
            &[
                (0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0)),
                (
                    0x7E9,
                    &message(&[0x49, 0x02, 0x01], b"ZZZFAKEFAKEFAKEZY", 0),
                ),
            ],
        );
    let ran = kept.run(&with(&["obd-info"], &HS), two);
    assert!(
        ran.stderr
            .contains("different vehicle identification numbers"),
        "{}",
        ran.stderr
    );
    assert_eq!(kept.record().status().unwrap().vin(), None);
    // A report with a failure in its place is the step (step 3: "or prints each failure
    // in its place").
    let ran = kept.run(&with(&["obd-info"], &HS), info());
    assert_eq!(ran.code, 0);
    let partial = Fake::new()
        .on(
            functional(),
            &[0x03],
            &[(0x7E8, &[0x43, 0x00]), (0x7E9, &[0x7F, 0x03, 0x22])],
        )
        .on(functional(), &[0x07], &[(0x7E8, &[0x47, 0x00])])
        .on(functional(), &[0x0A], &[(0x7E8, &[0x4A, 0x00])]);
    let ran = kept.run(&with(&["obd-codes"], &HS), partial);
    assert_eq!(ran.code, 1, "{}", ran.stderr);
    assert!(!ran.stderr.contains("\nstop:"));
    assert!(ran.stderr.contains("step 3-codes shown"), "{}", ran.stderr);
    // A command that answers nothing at all shows nothing and stops nothing.
    let silent = Fake::new().on(functional(), &[0x01, 0x0C], &[]);
    let ran = kept.run(&with(&["obd-data", "0C"], &HS), silent);
    assert_eq!(ran.code, 1, "{}", ran.stderr);
    assert!(
        ran.stderr.contains("step 3-data is not shown"),
        "{}",
        ran.stderr
    );
    assert!(kept.blocked().is_none());
    assert_eq!(kept.record().status().unwrap().next()[0], Step::Data);
}

#[test]
fn on_no_vehicle_the_commands_run_as_before_and_are_not_recorded() {
    let kept = Kept::new("bench");
    kept.run(&["adapter"], adapter_reading(0.0));
    let ran = kept.run(&with(&["obd-pids"], &["--protocol", "hs-can-250"]), {
        Fake::new().on(functional(), &[0x01, 0x00], &[(0x7E8, SUPPORTED)])
    });
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(ran
        .stderr
        .contains("procedure: the record has the adapter on no vehicle"));
    assert!(kept.shown().is_empty());
}

#[test]
fn on_a_vehicle_a_command_that_is_no_step_and_another_bus_are_refused() {
    let kept = Kept::new("other-bus");
    shown_up_to(&kept.record(), &identity(), Step::RawRead);
    for command in [
        with(&["obd-pids"], &["--protocol", "hs-can-250"]),
        with(&["obd-info"], &["--protocol", "ms-can-125"]),
    ] {
        assert_refused(
            &kept.run(&command, Fake::new()),
            "no step of docs/first-vehicle.md",
        );
    }
}

#[test]
fn a_raw_read_under_an_entry_of_another_vehicle_is_refused_by_the_record() {
    let kept = Kept::new("entry");
    shown_up_to(&kept.record(), &identity(), Step::RawSession);
    let other = sanctions().replace(VIN, "ZZZFAKEFAKEFAKEZY");
    let (_directory, file) = with_file("procedure-entry", &other);
    let ran = kept.run(&words(&raw_read_step(&file)), Fake::new());
    assert_refused(&ran, "not for the vehicle the record has the adapter on");
    // An entry for a vehicle that offers no number cannot be held against the record.
    let (_directory, file) = with_file("procedure-entry-no-vin", &sanctions());
    let mut no_vin = raw_read_step(&file);
    no_vin[1] = "no-vin".into();
    assert_refused(
        &kept.run(&words(&no_vin), Fake::new()),
        "names no identification number",
    );
    // Neither is a stop: the entry is the owner's to look at.
    assert!(kept.blocked().is_none());
}

#[test]
fn a_command_that_was_killed_blocks_until_a_reset() {
    let kept = Kept::new("killed");
    shown_up_to(&kept.record(), &identity(), Step::ListenRecorded);
    // What a listen that was killed leaves: its start, and no end.
    kept.record()
        .begin(
            Use::Step(Step::ListenNamed),
            "obdkit listen --protocol hs-can-500",
        )
        .unwrap();
    let directory = TempDir::new("procedure-killed");
    assert_refused(
        &kept.run(&words(&listen_step(&directory)), Fake::new()),
        "its end is not on record",
    );
}

#[test]
fn the_record_is_shown_as_text_and_json_and_nothing_is_opened() {
    let kept = Kept::new("show");
    shown_up_to(&kept.record(), &identity(), Step::Data);
    let ran = kept.run(&["procedure"], Fake::new());
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_eq!(ran.opened, None);
    for line in [
        "Record of docs/first-vehicle.md: local/procedure",
        "on the vehicle whose identification number ends in FAKEZZ",
        "Steps shown, with this adapter and firmware:",
        "  3-data ",
        "Next, one at a time and only when the operator says so:\n  3-unit  obdkit-adapter run unit --record\n",
    ] {
        assert!(ran.stdout.contains(line), "`{line}` in {}", ran.stdout);
    }
    assert!(!ran.stdout.contains(VIN));
    let json = kept.run(&["procedure", "--json"], Fake::new()).json();
    assert_eq!(json["command"], "procedure");
    assert_eq!(json["place"], "vehicle");
    assert_eq!(json["vehicle_ends_in"], "FAKEZZ");
    assert_eq!(json["firmware"], PROCEDURE_FIRMWARE);
    assert_eq!(
        json["next"],
        json!([{ "step": "3-unit", "command": "obdkit-adapter run unit --record" }])
    );
    assert_eq!(json["shown"].as_array().unwrap().len(), 6);
    assert_eq!(json["blocked"], Json::Null);
    // The session log has it, and every command logs what the record made of it.
    let events = kept.procedure_events();
    assert_eq!(events.last().unwrap()["stage"], "shown");
    assert_eq!(events.last().unwrap()["vehicle_ends_in"], "FAKEZZ");
    let text = std::fs::read_to_string(
        std::fs::read_dir(kept.directory.path().join("sessions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap();
    assert!(!text.contains(VIN), "{text}");
}

#[test]
fn every_command_logs_what_the_record_made_of_it() {
    let kept = Kept::new("logged");
    shown_up_to(&kept.record(), &identity(), Step::Info);
    kept.run(&with(&["obd-codes"], &HS), codes());
    let events = kept.procedure_events();
    let stages: Vec<&str> = events
        .iter()
        .map(|event| event["stage"].as_str().unwrap())
        .collect();
    assert_eq!(stages, ["started", "recorded"]);
    let recorded = &events[1];
    assert_eq!(recorded["text"], "step 3-codes shown and recorded");
    let shown: Vec<&str> = recorded["shown"]
        .as_array()
        .unwrap()
        .iter()
        .map(|shown| shown["step"].as_str().unwrap())
        .collect();
    assert_eq!(shown, ["1", "2", "3-pids", "3-info", "3-codes"]);
    assert_eq!(recorded["next"][0]["step"], "3-data");
}

/// The commands of the procedure, each with an adapter scripted for it.
fn commands(directory: &TempDir, file: &str, definitions: &str) -> Vec<(Vec<String>, Fake)> {
    let owned = |words: &[&str]| words.iter().map(|word| word.to_string()).collect();
    vec![
        (owned(&["adapter"]), adapter_reading(12.6)),
        (owned(&with(&["obd-pids"], &HS)), pids()),
        (owned(&with(&["obd-info"], &HS)), info()),
        (owned(&with(&["obd-codes"], &HS)), codes()),
        (owned(&with(&["obd-data", "0C"], &HS)), data()),
        (
            owned(&with(
                &["uds-data", "F190"],
                &[&ENGINE[..], &HS[..]].concat(),
            )),
            Fake::new().on(
                crate::fake::engine(),
                &[0x22, 0xF1, 0x90],
                &[(0x7E8, &[0x62, 0xF1, 0x90, 0x01])],
            ),
        ),
        (listen_step(directory), heard_and_proven()),
        (raw_read_step(file), read_and_proven()),
        (
            owned(&with(&["uds-dtcs"], &[&ENGINE[..], &HS[..]].concat())),
            Fake::new().on(
                crate::fake::engine(),
                &[0x19, 0x02, 0xFF],
                &[(0x7E8, &[0x59, 0x02, 0xFF])],
            ),
        ),
        (
            owned(&with(&["obd-codes", "permanent"], &HS)),
            Fake::new().on(functional(), &[0x0A], &[(0x7E8, &[0x4A, 0x00])]),
        ),
        (
            owned(&with(&["values", definitions, "ENGINE_SPEED"], &HS)),
            Fake::new().on(
                crate::fake::engine(),
                &[0x01, 0x0C],
                &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
            ),
        ),
        (
            {
                let mut everything = listen_words(directory);
                everything.retain(|word| word != "01200021" && word != "18DAF100/1FFFFF00");
                everything.push("--everything".into());
                everything
            },
            Fake::new().hears(Ok(some_traffic())),
        ),
    ]
}

#[test]
fn the_record_changes_nothing_that_is_sent_to_the_adapter() {
    let (_sanctions, file) = with_file("procedure-same", &sanctions());
    let directory = TempDir::new("procedure-same-capture");
    let definitions = TempFile::new("procedure-same-values", crate::fake::DEFINITIONS);
    let definitions = definitions.path().to_owned();
    for at in 0..commands(&directory, &file, &definitions).len() {
        // With the record, on a vehicle on which every step has been shown, and
        // without it.
        let kept = Kept::new(&format!("same-{at}"));
        shown_up_to(&kept.record(), &identity(), Step::RawRead);
        show(&kept.record(), Step::ListenNamed);
        let (command, fake) = commands(&directory, &file, &definitions).remove(at);
        let recorded = kept.run(&words(&command), fake);
        let (command, fake) = commands(&directory, &file, &definitions).remove(at);
        let unrecorded = obdkit(&words(&command), fake);
        assert!(!recorded.stderr.contains("refused"), "{}", recorded.stderr);
        assert_eq!(
            recorded.code, unrecorded.code,
            "{command:?}: {}",
            recorded.stderr
        );
        assert_eq!(recorded.sent, unrecorded.sent, "{command:?}");
        assert_eq!(recorded.raw_sent, unrecorded.raw_sent, "{command:?}");
        assert_eq!(recorded.sanctions, unrecorded.sanctions, "{command:?}");
        assert_eq!(recorded.opened, unrecorded.opened, "{command:?}");
        // The report is the same, but for the name of a listen's capture file, which
        // holds the time it was made.
        if command[0] != "listen" {
            assert_eq!(recorded.stdout, unrecorded.stdout, "{command:?}");
        }
        // What the adapter was asked, in order, leaving out standard error.
        let asked = |outcome: &Outcome| -> Vec<String> {
            outcome
                .log
                .iter()
                .filter(|line| !line.starts_with("stderr: "))
                .cloned()
                .collect()
        };
        assert_eq!(asked(&recorded), asked(&unrecorded), "{command:?}");
        // Everything the tool said without the record, it says with it, and the record's
        // own lines start `procedure:`.
        let without_record: Vec<&str> = recorded
            .stderr
            .lines()
            .filter(|line| !line.starts_with("procedure: "))
            .collect();
        assert_eq!(
            without_record,
            unrecorded.stderr.lines().collect::<Vec<_>>(),
            "{command:?}"
        );
    }
}

#[test]
fn which_command_is_which_step() {
    let parse = |words: &[&str]| crate::args::parse(words.iter().map(OsString::from)).unwrap();
    let of = |words: &[&str]| {
        let invocation = parse(words);
        classify(&invocation.command, invocation.protocol)
    };
    let hs = |words: &[&str]| of(&with(words, &HS));
    assert_eq!(of(&["adapter"]), None);
    assert_eq!(of(&["procedure"]), None);
    assert_eq!(of(&["resolve", "local/writes/x"]), None);
    assert_eq!(hs(&["obd-pids"]), Some(Use::Step(Step::Pids)));
    assert_eq!(hs(&["obd-info"]), Some(Use::Step(Step::Info)));
    assert_eq!(hs(&["obd-codes"]), Some(Use::Step(Step::Codes)));
    assert_eq!(
        hs(&["obd-codes", "stored", "pending", "permanent"]),
        Some(Use::Step(Step::Codes))
    );
    assert_eq!(hs(&["obd-codes", "permanent"]), Some(Use::Reads));
    assert_eq!(hs(&["obd-data", "0C"]), Some(Use::Step(Step::Data)));
    assert_eq!(
        of(&["obd-pids", "--protocol", "hs-can-500-29bit"]),
        Some(Use::Reads)
    );
    for protocol in ["hs-can-250", "ms-can-125", "hs-can-250-29bit"] {
        assert_eq!(
            of(&["obd-pids", "--protocol", protocol]),
            Some(Use::NotOnAVehicle)
        );
    }
    assert_eq!(
        hs(&["uds-dtcs", "--request", "7E0", "--response", "7E8"]),
        Some(Use::Reads)
    );
    let listen = |more: &[&str]| {
        let mut words = vec![
            "listen",
            "01200021",
            "--raw-protocol",
            "raw-hs-500-29bit",
            "--frames",
            "10",
            "--duration",
            "1000",
        ];
        words.extend_from_slice(more);
        hs(&words)
    };
    assert_eq!(
        listen(&["--prove-read-path"]),
        Some(Use::Step(Step::ListenNamed))
    );
    assert_eq!(listen(&[]), Some(Use::MoreListens));
    let unproven = hs(&[
        "listen",
        "01200021",
        "--raw-protocol",
        "raw-ms-125-29bit",
        "--frames",
        "10",
        "--duration",
        "1000",
        "--unproven-bit-rate",
        "--prove-read-path",
    ]);
    assert_eq!(unproven, Some(Use::AfterTheRawRead));
    assert_eq!(
        hs(&[
            "write",
            "clear-stored-trouble-codes",
            "--request",
            "7E0",
            "--response",
            "7E8"
        ]),
        Some(Use::Write)
    );
    let _ = ListenEnded::TimeLimit;
}

#[test]
fn a_command_that_runs_is_no_stop_and_a_second_one_is_refused_while_it_runs() {
    let kept = Kept::new("running");
    shown_up_to(&kept.record(), &identity(), Step::Info);
    // The started event of a command has no stop in it.
    kept.run(&with(&["obd-codes"], &HS), codes());
    let events = kept.procedure_events();
    let started = events
        .iter()
        .find(|event| event["stage"] == "started")
        .unwrap();
    assert_eq!(started["blocked"], Json::Null, "{started}");
    assert_eq!(started["running"], "obdkit obd-codes --protocol hs-can-500");
    // A command that runs elsewhere holds its lock: another is refused, as running and
    // not as a stop, and nothing is opened.
    let running = kept
        .record()
        .begin(
            Use::Step(Step::Data),
            "obdkit obd-data --protocol hs-can-500",
        )
        .unwrap();
    let ran = kept.run(&with(&["obd-data", "0C"], &HS), Fake::new());
    assert_refused(&ran, "another command is running on the vehicle");
    assert!(!ran.stderr.contains("has a stop"), "{}", ran.stderr);
    let shown = kept.run(&["procedure", "--json"], Fake::new()).json();
    assert_eq!(shown["blocked"], Json::Null);
    assert_eq!(shown["running"], "obdkit obd-data --protocol hs-can-500");
    // Its holder dies without an end: a stop.
    drop(running);
    assert!(kept.blocked().unwrap().contains("its end is not on record"));
}

#[test]
fn a_write_whose_outcome_is_not_known_stops_like_a_step() {
    let unknown = Failure::new(crate::failure::Kind::WriteUnknown, "no answer to the write");
    assert_eq!(unknown.stop_line(), crate::WRITE_STOP);
    assert!(matches!(
        crate::procedure::outcome_of(Use::Write, &Err(unknown), true, true, None),
        Ended::Failed(_)
    ));
    let record = Failure::new(crate::failure::Kind::WriteRecord, "record");
    assert!(matches!(
        crate::procedure::outcome_of(Use::Write, &Err(record), true, true, None),
        Ended::Failed(_)
    ));
    let refused = Failure::new(crate::failure::Kind::WriteRefused, "refused");
    assert!(matches!(
        crate::procedure::outcome_of(Use::Write, &Err(refused), false, true, None),
        Ended::NotShown(_)
    ));
}

#[test]
fn a_bus_that_answers_while_the_record_has_the_adapter_on_no_vehicle_is_a_stop() {
    let kept = Kept::new("answered");
    kept.run(&["adapter"], adapter_reading(0.0));
    // With nothing on the plug the bus says nothing: no stop.
    let silent = Fake::new().fails(
        functional(),
        &[0x01, 0x00],
        obdkit_stn::Error::Fault {
            command: "STPX h:7DF, d:0100".into(),
            fault: Fault::CanError,
        },
    );
    kept.run(&with(&["obd-pids"], &HS), silent);
    assert!(kept.blocked().is_none());
    // A control unit answers: the adapter was on a vehicle after all.
    let ran = kept.run(&with(&["obd-pids"], &HS), pids());
    assert!(
        ran.stderr.contains("procedure: a bus answered"),
        "{}",
        ran.stderr
    );
    assert!(kept
        .blocked()
        .unwrap()
        .contains("while the record had the adapter on no vehicle"));
    // So does a listen that hears a frame.
    let kept = Kept::new("answered-listen");
    kept.run(&["adapter"], adapter_reading(0.0));
    let directory = TempDir::new("procedure-answered-capture");
    kept.run(
        &words(&listen_words(&directory)),
        Fake::new().hears(Ok(some_traffic())),
    );
    assert!(kept.blocked().is_some());
}
