//! The write commands against a scripted gate and the record store on disk: what a dry
//! run keeps, what an execute needs, who can give the confirmation, and what each
//! outcome prints and exits with.

use super::{obdkit_in, Outcome as Ran, ENGINE, HS};
use crate::args::{self, Command};
use crate::fake::{Fake, Gate};
use crate::session::Env;
use crate::store::read_log;
use crate::writes::NOT_A_TERMINAL;
use obdkit_stn::write::{
    Digest, Outcome, PlannedRequest, Power, ReadBack, Report, Rule, Source, Step, StoredCode, Tool,
};
use obdkit_stn::CanId;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Seventeen characters shaped like a vehicle identification number that end in
/// letters, which the numbers of real vehicles do not.
const NUMBER: &str = "ZZZFAKEFAKEFAKEZZ";
const TAIL: &str = "FAKEZZ";
const OPERATION: &str = "clear-stored-trouble-codes";
const SERIAL: &str = "UNIT-SERIAL-77";

/// A directory of a test, outside any work tree, with a vehicles file, a record
/// store and a mirror in it.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("obdkit-cli-{}-writes-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let scratch = Scratch { root };
        scratch.vehicles(&format!(
            "vehicles:\n  - make: Example\n    vin: {NUMBER}\n    writes:\n      store: {}\n      \
             mirror: {}\n      units:\n        - request: 7E0\n          serial: {SERIAL}\n",
            scratch.store().display(),
            scratch.mirror().display()
        ));
        scratch
    }

    fn vehicles(&self, text: &str) {
        std::fs::write(self.root.join("vehicles.yaml"), text).unwrap();
    }

    fn store(&self) -> PathBuf {
        self.root.join("writes")
    }

    fn mirror(&self) -> PathBuf {
        self.root.join("mirror")
    }

    /// The directory of the made-up vehicle in the store.
    fn vehicle(&self) -> PathBuf {
        self.store()
            .join(crate::store::vehicle_directory_name(NUMBER))
    }

    /// The directories of the vehicle's records whose names end in `kind`.
    fn records(&self, kind: &str) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.vehicle())
            .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default();
        found.retain(|path| path.to_string_lossy().ends_with(kind));
        found.sort();
        found
    }

    /// The options every write command of a test has.
    fn options(&self) -> Vec<String> {
        vec![
            "--vehicles".into(),
            self.root.join("vehicles.yaml").display().to_string(),
            "--write-store".into(),
            self.store().display().to_string(),
        ]
    }

    fn run(&self, words: &[&str], fake: Fake, env: &Env) -> Ran {
        let options = self.options();
        let mut all: Vec<&str> = words.to_vec();
        all.extend(HS);
        all.extend(options.iter().map(String::as_str));
        obdkit_in(&all, fake, env)
    }

    fn dry_run(&self, gate: Gate) -> Ran {
        let words = [&["write", OPERATION][..], &ENGINE].concat();
        self.run(&words, Fake::new().plays(gate), &env(None))
    }

    fn execute(&self, digest: &Digest, gate: Gate, env: &Env) -> Ran {
        let digest = digest.to_string();
        let words = [
            &["write", OPERATION][..],
            &ENGINE,
            &["--execute", "--plan", &digest],
        ]
        .concat();
        self.run(&words, Fake::new().plays(gate), env)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Surroundings with no session log, a computer on mains power, and a person who
/// types `typed`, or nobody at a terminal.
fn env(typed: Option<&str>) -> Env {
    Env {
        typed: typed.map(|typed| Ok(typed.to_owned())),
        power: Some(Ok(Power::Mains)),
        ..Env::without_session_log()
    }
}

fn confirmation() -> String {
    format!("{OPERATION} {TAIL}")
}

/// What a dry run reports of the made-up vehicle, with `stored` as the status of its
/// one code.
fn report(status: u8) -> Report {
    let saved = [
        &b"obdkit-saved-value 1\n"[..],
        &[0x00, 0x03, 0x19, 0x02, 0xFF],
        &[
            0x00, 0x00, 0x00, 0x07, 0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, status,
        ],
    ]
    .concat();
    let parts = vec![
        ("operation", Digest::of(b"clear 1")),
        ("saved value", Digest::of(&saved)),
        ("tool", Digest::of(b"tool")),
    ];
    Report {
        operation: OPERATION,
        version: 1,
        stage: 1,
        summary: "clear the stored trouble codes of one control unit",
        costs: vec!["It cannot be undone."],
        irreversible: true,
        tool: Tool {
            version: "0.1.0".into(),
            commit: "0123456789abcdef0123456789abcdef01234567".into(),
        },
        vin: NUMBER.into(),
        vin_sources: vec!["data identifier F190 of the control unit"],
        request_id: CanId::new(0x7E0).unwrap(),
        response_id: CanId::new(0x7E8).unwrap(),
        part_number: b"PART-1".to_vec(),
        software_number: Some(b"SW-1".to_vec()),
        software_version: None,
        hardware_number: None,
        serial_number: Some(SERIAL.as_bytes().to_vec()),
        unit_evidence: Some("a made-up record"),
        requests: vec![PlannedRequest {
            to: CanId::new(0x7E0).unwrap(),
            bytes: vec![0x14, 0xFF, 0xFF, 0xFF],
        }],
        codes: vec![StoredCode {
            code: [0x01, 0x23, 0x45],
            status,
        }],
        stored: 1,
        saved_records: 0,
        saved_sha256: Digest::of(&saved),
        digest: Digest::of(&[&saved[..], b"plan"].concat()),
        saved,
        expected_after: "no trouble code with a stored status bit",
        adapter_voltages: vec![12.6; 5],
        unit_voltages: vec![(0x7E8, 12.5)],
        speeds: vec![(0x7E8, 0)],
        host_power: Power::Mains,
        sources: vec![Source {
            what: "the request",
            source: "ISO 14229-1",
        }],
        notes: vec!["A dry run enters no session."],
        parts,
    }
}

fn gate(outcome: Outcome) -> Gate {
    Gate {
        report: report(0x2F),
        listed: true,
        outcome,
        found: ReadBack::Unchanged,
    }
}

fn unknown(read_back: ReadBack) -> Outcome {
    Outcome::Unknown {
        step: Step::Write,
        what: "no answer to the write arrived",
        read_back,
        others: None,
    }
}

fn digest() -> Digest {
    report(0x2F).digest
}

/// Nothing a command printed holds the identification number or the serial number.
fn assert_masked(ran: &Ran) {
    for text in [&ran.stdout, &ran.stderr] {
        assert!(!text.contains(NUMBER), "{text}");
        assert!(!text.contains(SERIAL), "{text}");
        assert!(!text.contains("554E49542D53455249414C"), "{text}");
    }
}

// ---- the command line

fn parse(words: &[&str]) -> Result<Command, String> {
    args::parse(words.iter().map(OsString::from))
        .map(|invocation| invocation.command)
        .map_err(|failure| failure.message)
}

#[test]
fn write_is_a_dry_run_unless_execute_is_given_with_the_digest_of_a_plan() {
    let base = [&["write", OPERATION][..], &HS, &ENGINE].concat();
    match parse(&base).unwrap() {
        Command::Write {
            operation,
            execute: None,
            vehicles: None,
            store: None,
            ..
        } => assert_eq!(operation, OPERATION),
        other => panic!("{other:?}"),
    }
    let plan = digest().to_string();
    let with = |more: &[&str]| parse(&[&base[..], more].concat());
    match with(&["--execute", "--plan", &plan]).unwrap() {
        Command::Write {
            execute: Some(given),
            ..
        } => assert_eq!(given, digest()),
        other => panic!("{other:?}"),
    }
    // Neither half alone, no digest that is not one, and nothing twice.
    assert!(with(&["--execute"])
        .unwrap_err()
        .contains("--execute needs --plan"));
    assert!(with(&["--plan", &plan])
        .unwrap_err()
        .contains("without --execute"));
    for bad in ["abc", &plan.to_uppercase(), &plan[1..], "latest"] {
        let why = with(&["--execute", "--plan", bad]).unwrap_err();
        assert!(why.contains("64 hex digits"), "{why}");
    }
    assert!(with(&["--execute", "--execute", "--plan", &plan])
        .unwrap_err()
        .contains("given twice"));
    // No option supplies the confirmation or skips a check.
    for option in [
        "--confirm",
        "--yes",
        "-y",
        "--force",
        "--no-confirm",
        "--confirmation",
        "--assume-yes",
        "--skip-checks",
        "--no-mirror",
        "--no-listen",
    ] {
        let why = with(&["--execute", "--plan", &plan, option]).unwrap_err();
        assert!(why.contains("unknown option"), "{option}: {why}");
    }
    // What does not apply to a write.
    assert!(with(&["--show-identifiers"])
        .unwrap_err()
        .contains("does not apply to write"));
    assert!(with(&["--timeout", "500"])
        .unwrap_err()
        .contains("does not apply to write"));
    assert!(with(&["--interval", "0"])
        .unwrap_err()
        .contains("does not apply to write"));
    assert!(with(&["extra"])
        .unwrap_err()
        .contains("unexpected argument"));
    // A write names its operation, its unit and its protocol.
    assert!(parse(&["write"])
        .unwrap_err()
        .contains("needs the name of an operation"));
    assert!(parse(&[&["write", OPERATION][..], &HS].concat()).is_err());
    assert!(parse(&[&["write", OPERATION][..], &ENGINE].concat())
        .unwrap_err()
        .contains("needs --protocol"));
    // And `--execute` belongs to no other command.
    for other in [&["adapter"][..], &["obd-codes", "--protocol", "hs-can-500"]] {
        let why = parse(&[other, &["--execute"]].concat()).unwrap_err();
        assert!(why.contains("--execute does not apply"), "{why}");
    }
    assert!(parse(&[
        "uds-dtcs",
        "--protocol",
        "hs-can-500",
        "--request",
        "7E0",
        "--response",
        "7E8",
        "--plan",
        &plan
    ])
    .unwrap_err()
    .contains("--plan does not apply"));
    match parse(&["resolve", "local/writes/x", "--protocol", "hs-can-500"]).unwrap() {
        Command::Resolve { record, .. } => assert_eq!(record, "local/writes/x"),
        other => panic!("{other:?}"),
    }
    assert!(parse(&["resolve", "--protocol", "hs-can-500"]).is_err());
}

#[test]
fn an_operation_that_is_not_on_the_list_and_a_functional_address_are_refused_unopened() {
    let scratch = Scratch::new("unlisted");
    let ran = scratch.run(
        &[&["write", "write-data-by-identifier"][..], &ENGINE].concat(),
        Fake::new(),
        &env(None),
    );
    assert_eq!(ran.code, 2);
    assert!(ran
        .stderr
        .contains("is not an operation. The operations: clear-stored-trouble-codes"));
    assert_eq!(ran.opened, None);
    // The functional address is not a control unit, with either identifier length.
    let ran = scratch.run(
        &["write", OPERATION, "--request", "7DF", "--response", "7E8"],
        Fake::new(),
        &env(None),
    );
    assert_eq!(ran.code, 2);
    assert_eq!(ran.opened, None);
    // A vehicles file that is not there is refused before the adapter is opened.
    std::fs::remove_file(scratch.root.join("vehicles.yaml")).unwrap();
    let ran = scratch.dry_run_unopened();
    assert_eq!(ran.code, 1);
    assert_eq!(ran.opened, None);
}

impl Scratch {
    fn dry_run_unopened(&self) -> Ran {
        let words = [&["write", OPERATION][..], &ENGINE].concat();
        self.run(&words, Fake::new(), &env(None))
    }
}

// ---- a dry run

#[test]
fn a_dry_run_prints_the_plan_keeps_its_record_and_shows_no_identifier_in_full() {
    let scratch = Scratch::new("dry-run");
    let ran = scratch.dry_run(gate(Outcome::Verified));
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_masked(&ran);
    let text = &ran.stdout;
    assert!(
        text.starts_with("Dry run of clear-stored-trouble-codes (definition version 1, stage 1)")
    );
    assert!(text.contains(&format!("identification number ends in {TAIL}")));
    assert!(text.contains("requests on 7E0, answers from 7E8"));
    assert!(text.contains("serial number: reported, held against the vehicle's entry, not shown"));
    // The exact bytes that would be sent, and to which identifier.
    assert!(text.contains("Would send, in this order\n  to 7E0: 14 FF FF FF\n"));
    // What was read is shown decoded, not as bytes.
    assert!(text.contains("012345 status 2F: test failed, "));
    assert!(text.contains(&format!("Plan digest\n  {}", digest())));
    assert!(text.contains("What it costs\n  - It cannot be undone."));
    // The command for the person, with the digest.
    let command = format!(
        "obdkit write {OPERATION} --protocol hs-can-500 --request 7E0 --response 7E8 --execute \
         --plan {}",
        digest()
    );
    assert!(text.contains(&command), "{text}");
    assert!(text.contains("a person types this in a terminal"));
    // Standard error said what the command would do before the adapter was asked.
    assert!(ran.stderr.contains("dry run of clear-stored-trouble-codes"));
    assert!(ran
        .stderr
        .contains("sends nothing that changes the vehicle"));
    assert!(ran.at("dry run of") < ran.at("write gate: dry run"));

    // The record: a directory of the vehicle, with the log, the saved value and the
    // report, and a chain of hashes that holds.
    let records = scratch.records("-dry-run");
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert!(text.contains(&record.display().to_string()));
    assert_eq!(
        std::fs::read(record.join("before.bin")).unwrap(),
        report(0x2F).saved
    );
    let facts: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record.join("before.json")).unwrap()).unwrap();
    assert_eq!(facts["sha256"], report(0x2F).saved_sha256.to_string());
    assert_eq!(facts["length"], report(0x2F).saved.len());
    assert_eq!(facts["request_id"], "7E0");
    let kept = std::fs::read_to_string(record.join("report.txt")).unwrap();
    assert!(kept.starts_with("Dry run of") && !kept.contains(NUMBER));
    let lines = read_log(&record.join("log.jsonl")).unwrap();
    let kinds: Vec<&str> = lines
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["listen", "identity", "plan", "saved", "shown"]);
    // The record holds the identification number in full, and the saved value's
    // SHA-256 in the line that reports the save.
    assert_eq!(lines[1]["vin"], NUMBER);
    assert_eq!(lines[3]["sha256"], report(0x2F).saved_sha256.to_string());
    assert!(lines[4]["text"].as_str().unwrap().contains("Plan digest"));
    // Nothing is marked used, and nothing is in the mirror yet.
    assert!(!scratch.vehicle().join("used").exists());
    assert!(!scratch.mirror().exists());
    // The files are this user's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(record.join("before.bin"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn a_dry_run_in_json_has_the_plan_and_no_identifier_in_full() {
    let scratch = Scratch::new("json");
    let words = [&["write", OPERATION, "--json"][..], &ENGINE].concat();
    let ran = scratch.run(
        &words,
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_masked(&ran);
    let json = ran.json();
    assert_eq!(json["command"], "write");
    assert_eq!(json["mode"], "dry-run");
    assert_eq!(json["vin_ends_in"], TAIL);
    assert_eq!(json["requests"][0]["bytes"], "14FFFFFF");
    assert_eq!(json["digest"], digest().to_string());
    assert_eq!(json["executable"], true);
    assert_eq!(json["stored"], 1);
}

#[test]
fn a_dry_run_of_a_unit_type_that_is_not_listed_keeps_its_record_and_exits_as_refused() {
    let scratch = Scratch::new("not-listed");
    let mut unlisted = gate(Outcome::Verified);
    unlisted.listed = false;
    unlisted.report.unit_evidence = None;
    let ran = scratch.dry_run(unlisted);
    assert_eq!(ran.code, 10);
    assert!(ran
        .stdout
        .contains("unit type: NOT on the operation's list"));
    assert!(ran.stdout.contains("This plan cannot be executed"));
    assert!(!ran.stdout.contains("--execute"));
    assert!(ran
        .stderr
        .contains("its record is kept, and its plan cannot be executed"));
    // The record is the read-only evidence for the type.
    assert_eq!(scratch.records("-dry-run").len(), 1);
}

#[test]
fn a_vehicle_is_written_to_only_with_an_entry_that_names_this_store_and_this_unit() {
    fn entry(rest: &str) -> String {
        format!("vehicles:\n  - vin: {NUMBER}\n{rest}")
    }
    type File = Box<dyn Fn(&Scratch) -> String>;
    let cases: [(&str, File, &str); 6] = [
        (
            "not in the list",
            Box::new(|_| "vehicles:\n  - make: Example\n".into()),
            "is not in",
        ),
        (
            "not writable",
            Box::new(|_| entry("    make: Example\n")),
            "not listed as one that may be written to",
        ),
        (
            "another store",
            Box::new(|scratch| {
                entry(&format!(
                    "    writes:\n      store: {}/elsewhere\n",
                    scratch.root.display()
                ))
            }),
            "is not the one the vehicle's entry names",
        ),
        (
            "no serial number for the unit",
            Box::new(|scratch| {
                entry(&format!(
                    "    writes:\n      store: {}\n",
                    scratch.store().display()
                ))
            }),
            "reports a serial number, and the vehicle's entry names none",
        ),
        (
            "another serial number",
            Box::new(|scratch| {
                entry(&format!(
                    "    writes:\n      store: {}\n      units:\n        - request: 7E0\n          serial: OTHER\n",
                    scratch.store().display()
                ))
            }),
            "reports another serial number",
        ),
        (
            "a wildcard",
            Box::new(|scratch| {
                entry(&format!(
                    "    writes:\n      store: {}\n      any_unit: true\n",
                    scratch.store().display()
                ))
            }),
            "`any_unit` under `writes`",
        ),
    ];
    for (case, vehicles, expected) in cases {
        let scratch = Scratch::new("approval");
        scratch.vehicles(&vehicles(&scratch));
        let ran = scratch.dry_run(gate(Outcome::Verified));
        assert_eq!(ran.code, 10, "{case}: {}", ran.stderr);
        assert!(
            ran.stdout
                .contains("Nothing was sent that changes the vehicle."),
            "{case}"
        );
        assert!(ran.stdout.contains(expected), "{case}: {}", ran.stdout);
        assert_masked(&ran);
        // The refusal is on record, in the vehicle's directory.
        let records = scratch.records("-dry-run");
        assert_eq!(records.len(), 1, "{case}");
        let lines = read_log(&records[0].join("log.jsonl")).unwrap();
        assert!(lines.iter().any(|line| line["kind"] == "refused"), "{case}");
    }
}

#[test]
fn the_record_store_is_not_made_where_git_would_track_it() {
    let scratch = Scratch::new("tracked");
    // The sources of this crate are tracked.
    let tracked = concat!(env!("CARGO_MANIFEST_DIR"), "/src/writes-store");
    let words = [&["write", OPERATION][..], &ENGINE, &HS].concat();
    let vehicles = scratch.root.join("vehicles.yaml").display().to_string();
    let all = [
        &words[..],
        &["--vehicles", &vehicles, "--write-store", tracked],
    ]
    .concat();
    let ran = obdkit_in(&all, Fake::new(), &env(None));
    assert_eq!(ran.code, 1);
    assert!(
        ran.stderr.contains("git does not ignore it"),
        "{}",
        ran.stderr
    );
    assert!(!Path::new(tracked).exists());
}

// ---- an execute

#[test]
fn an_execute_needs_the_dry_run_the_mirror_and_a_person_and_uses_its_digest_up() {
    let scratch = Scratch::new("execute");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 0, "{}\n{}", ran.stdout, ran.stderr);
    assert_masked(&ran);
    assert!(ran
        .stdout
        .starts_with("clear-stored-trouble-codes: VERIFIED\n"));
    assert!(ran.stdout.contains("reads back with no trouble code"));
    assert!(ran.stderr.contains("EXECUTE of clear-stored-trouble-codes"));
    // The person was asked, on standard error, by the end of the number and without
    // the line to type in one piece.
    assert!(
        ran.stderr
            .contains(&format!("identification number ends in\n{TAIL}"))
            || ran.stderr.contains(&format!("ends in {TAIL}"))
    );
    assert!(!ran.stderr.contains(&typed));
    assert!(ran.stderr.contains("It cannot be undone."));
    // The dry run record is in the mirror, byte for byte.
    let dry_run = &scratch.records("-dry-run")[0];
    let copy = scratch
        .mirror()
        .join(crate::store::vehicle_directory_name(NUMBER))
        .join(dry_run.file_name().unwrap());
    for file in ["log.jsonl", "before.bin", "before.json", "report.txt"] {
        assert_eq!(
            std::fs::read(copy.join(file)).unwrap(),
            std::fs::read(dry_run.join(file)).unwrap(),
            "{file}"
        );
    }
    // The record of the execute: the intent before the outcome, and the digest used.
    let execute = &scratch.records("-execute")[0];
    let lines = read_log(&execute.join("log.jsonl")).unwrap();
    let kinds: Vec<&str> = lines
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["listen", "identity", "plan", "intent", "outcome", "shown"]
    );
    assert_eq!(lines[3]["request"], "14FFFFFF");
    assert!(scratch
        .vehicle()
        .join("used")
        .join(digest().to_string())
        .is_file());

    // A second execute with the digest is refused, whatever the vehicle would do.
    let again = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(again.code, 10);
    assert!(again
        .stdout
        .contains("an execute was started with this digest before"));
    let lines = read_log(&scratch.records("-execute")[1].join("log.jsonl")).unwrap();
    assert!(!lines.iter().any(|line| line["kind"] == "intent"));
}

#[test]
fn the_confirmation_comes_from_a_person_at_a_terminal_and_from_nowhere_else() {
    let scratch = Scratch::new("confirmation");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let refused = |ran: &Ran, expected: &str| {
        assert_eq!(ran.code, 10, "{}", ran.stderr);
        assert!(ran.stdout.contains("REFUSED"), "{}", ran.stdout);
        assert!(ran
            .stdout
            .contains("Nothing was sent that changes the vehicle."));
        assert!(ran.stdout.contains(expected), "{}", ran.stdout);
        // No intent was recorded and the digest is not used.
        assert!(!scratch.vehicle().join("used").exists());
    };
    // Nobody at a terminal: this is how the tool is run by a program.
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(None));
    refused(&ran, NOT_A_TERMINAL);
    assert!(ran
        .stdout
        .contains("no option, no environment variable, no file"));
    // Typed, but not what was asked for.
    for typed in [
        "yes",
        "y",
        OPERATION,
        TAIL,
        &confirmation().to_lowercase(),
        "",
    ] {
        let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(typed)));
        refused(&ran, "the confirmation was not typed as asked");
    }
    // The environment of the process is not looked at for it: every variable a
    // program might try is set, and the execute is refused all the same.
    let typed = confirmation();
    for variable in [
        "OBDKIT_CONFIRM",
        "OBDKIT_CONFIRMATION",
        "OBDKIT_EXECUTE",
        "OBDKIT_YES",
    ] {
        std::env::set_var(variable, &typed);
    }
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(None));
    refused(&ran, NOT_A_TERMINAL);
}

#[test]
fn the_sources_of_the_tool_take_the_confirmation_from_standard_input_only() {
    // Read from the sources, as a second line: the confirmation is read in one
    // place, from standard input when it is a terminal, and the only stand-in for
    // the person exists in the tests of this crate.
    let writes = include_str!("../writes.rs");
    let whole = writes.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
    assert_eq!(whole.matches("std::io::stdin()").count(), 1);
    assert_eq!(whole.matches(".read_line(").count(), 1);
    // What reads and asks for the confirmation, up to where the computer begins.
    let from = whole.find("fn typed_at(").unwrap();
    let to = whole.find("/// The computer the tool runs on.").unwrap();
    let code = &whole[from..to];
    assert_eq!(code.matches("std::io::stdin()").count(), 1);
    assert_eq!(code.matches("stdin.is_terminal()").count(), 1);
    assert_eq!(code.matches("std::io::stderr().is_terminal()").count(), 1);
    assert!(!code.contains("env::var") && !code.contains("env::args"));
    assert!(!code.contains("File::open") && !code.contains("read_to_string"));
    assert_eq!(code.matches(".read_line(").count(), 1);
    // The stand-in is compiled for tests only, each time it is named.
    for (at, _) in code.match_indices("scripted") {
        let before = &code[..at];
        let line_start = before.rfind('\n').unwrap_or(0);
        let previous = before[..line_start].rfind('\n').unwrap_or(0);
        let context = &code[previous..at + 200.min(code.len() - at)];
        assert!(
            context.contains("#[cfg(test)]")
                || before[before.len().saturating_sub(600)..].contains("#[cfg(test)]"),
            "{context}"
        );
    }
    let session = include_str!("../session.rs");
    assert!(
        session.contains("    #[cfg(test)]\n    pub(crate) typed: Option<Result<String, String>>,")
    );
    // Nothing in the tool reads the environment for anything but the session log.
    for (name, source) in [
        ("writes.rs", writes),
        ("store.rs", include_str!("../store.rs")),
        ("vehicles.rs", include_str!("../vehicles.rs")),
        ("args.rs", include_str!("../args.rs")),
    ] {
        assert!(!source.contains("env::var"), "{name}");
    }
    // The tool asks the driver for nothing that only a build for the bench has.
    for source in [writes, include_str!("../store.rs")] {
        assert!(!source.contains("unclassified") && !source.contains("on_a_quiet_bus"));
    }
}

#[test]
fn an_execute_is_refused_without_its_dry_run_its_mirror_or_an_unchanged_record() {
    type Spoil = fn(&Scratch);
    let cases: [(&str, Spoil, &str); 6] = [
        (
            "no dry run record",
            |scratch| std::fs::remove_dir_all(&scratch.records("-dry-run")[0]).unwrap(),
            "no dry run record for this digest",
        ),
        (
            "a saved value that was changed",
            |scratch| {
                std::fs::write(scratch.records("-dry-run")[0].join("before.bin"), b"other").unwrap()
            },
            "the saved value does not have the SHA-256 its log gives",
        ),
        (
            "a log that was changed",
            |scratch| {
                let log = scratch.records("-dry-run")[0].join("log.jsonl");
                let text = std::fs::read_to_string(&log).unwrap().replace("7E0", "7E1");
                std::fs::write(&log, text).unwrap();
            },
            "the record was shortened or changed",
        ),
        (
            "a log that was shortened",
            |scratch| {
                let log = scratch.records("-dry-run")[0].join("log.jsonl");
                let text = std::fs::read_to_string(&log).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                std::fs::write(&log, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
            },
            "the record was shortened or changed",
        ),
        (
            "no mirror",
            |scratch| {
                scratch.vehicles(&format!(
                    "vehicles:\n  - vin: {NUMBER}\n    writes:\n      store: {}\n      units:\n        \
                     - request: 7E0\n          serial: {SERIAL}\n",
                    scratch.store().display()
                ))
            },
            "no mirror is configured",
        ),
        (
            "a mirror inside the store",
            |scratch| {
                scratch.vehicles(&format!(
                    "vehicles:\n  - vin: {NUMBER}\n    writes:\n      store: {}\n      mirror: {}/copy\n      \
                     units:\n        - request: 7E0\n          serial: {SERIAL}\n",
                    scratch.store().display(),
                    scratch.store().display()
                ))
            },
            "shares the fate of the original",
        ),
    ];
    for (case, spoil, expected) in cases {
        let scratch = Scratch::new("refused");
        assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0, "{case}");
        spoil(&scratch);
        let typed = confirmation();
        let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
        assert_eq!(ran.code, 10, "{case}: {}", ran.stdout);
        assert!(ran.stdout.contains(expected), "{case}: {}", ran.stdout);
        assert!(!scratch.vehicle().join("used").exists(), "{case}");
        assert_masked(&ran);
    }
    // A mirror that holds something else under the record's name does not compare.
    let scratch = Scratch::new("mirror-differs");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let dry_run = &scratch.records("-dry-run")[0];
    let copy = scratch
        .mirror()
        .join(crate::store::vehicle_directory_name(NUMBER))
        .join(dry_run.file_name().unwrap());
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("before.bin"), b"stale").unwrap();
    let typed = confirmation();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 10);
    assert!(
        ran.stdout.contains("the mirror copy: does not compare"),
        "{}",
        ran.stdout
    );
    // A digest of another state of the unit is not the digest of this plan.
    let scratch = Scratch::new("differs");
    let mut other = gate(Outcome::Verified);
    other.report = report(0x0F);
    assert_eq!(scratch.dry_run(other).code, 0);
    let ran = scratch.execute(
        &report(0x0F).digest,
        gate(Outcome::Verified),
        &env(Some(&typed)),
    );
    assert_eq!(ran.code, 10);
    assert!(ran.stdout.contains("is not what the dry run previewed"));
}

#[test]
fn each_outcome_has_its_own_exit_status_and_its_words() {
    let other = vec![0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x2B];
    let cases: [(Outcome, u8, &str, &str); 5] = [
        (Outcome::Verified, 0, "VERIFIED", "confirmed the clear"),
        (
            Outcome::Rejected {
                step: Step::Write,
                nrc: 0x22,
                read_back: ReadBack::Unchanged,
            },
            11,
            "REJECTED",
            "negative response code 22",
        ),
        (
            Outcome::Mismatch {
                read_back: ReadBack::Other(other),
            },
            12,
            "MISMATCH",
            "012345 status 2B",
        ),
        (
            unknown(ReadBack::AsExpected),
            13,
            "UNKNOWN",
            "No confirmation arrived, but the value reads back as written",
        ),
        (
            unknown(ReadBack::Unchanged),
            13,
            "UNKNOWN",
            "The write did not take effect. Nothing was changed.",
        ),
    ];
    for (outcome, code, name, expected) in cases {
        let scratch = Scratch::new("outcomes");
        assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
        let typed = confirmation();
        let ran = scratch.execute(&digest(), gate(outcome), &env(Some(&typed)));
        assert_eq!(ran.code, code, "{name}: {}", ran.stderr);
        assert!(
            ran.stdout.starts_with(&format!("{OPERATION}: {name}\n")),
            "{}",
            ran.stdout
        );
        assert!(ran.stdout.contains(expected), "{name}: {}", ran.stdout);
        assert_masked(&ran);
        // What was shown is in the record.
        let lines = read_log(&scratch.records("-execute")[0].join("log.jsonl")).unwrap();
        let shown = lines.last().unwrap();
        assert_eq!(shown["kind"], "shown");
        assert!(shown["text"].as_str().unwrap().contains(expected), "{name}");
    }
}

#[test]
fn a_write_without_an_outcome_blocks_the_vehicle_until_resolve_has_read_it_back() {
    let scratch = Scratch::new("resolve");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let unreadable = unknown(ReadBack::Unreadable(
        "the control unit did not answer".into(),
    ));
    let ran = scratch.execute(&digest(), gate(unreadable), &env(Some(&typed)));
    assert_eq!(ran.code, 13);
    let record = scratch.records("-execute")[0].clone();
    let resolve = format!("obdkit resolve {} --protocol hs-can-500", record.display());
    assert!(ran
        .stdout
        .contains("The write was sent and could not be verified."));
    assert!(ran.stdout.contains(&resolve), "{}", ran.stdout);
    assert!(ran.stdout.contains("Do not cycle the ignition"));

    // Every operation on the vehicle is refused now, a dry run included.
    let blocked = scratch.dry_run(gate(Outcome::Verified));
    assert_eq!(blocked.code, 10);
    assert!(blocked
        .stdout
        .contains("An earlier write to this vehicle has no recorded outcome"));

    // `resolve` reads the value back and records what it found.
    let record_text = record.display().to_string();
    let found = scratch.run(
        &["resolve", &record_text],
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert_eq!(found.code, 0, "{}\n{}", found.stdout, found.stderr);
    assert!(found
        .stdout
        .starts_with(&format!("{OPERATION}: RESOLVED\n")));
    assert!(found
        .stdout
        .contains("reads back with the trouble codes it had: nothing was changed"));
    assert!(found.stdout.contains("the write was not repeated"));
    assert!(found.stderr.contains("resolve on the control unit at 7E0"));
    assert_masked(&found);
    let marker: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record.join("resolved.json")).unwrap()).unwrap();
    assert_eq!(marker["found"], "unchanged");
    assert_eq!(scratch.records("-resolve").len(), 1);
    // The record of the execute itself is as it was: its chain still holds.
    assert!(read_log(&record.join("log.jsonl")).is_ok());

    // The vehicle can be planned for again, and the record is not resolved twice.
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let twice = scratch.run(&["resolve", &record_text], Fake::new(), &env(None));
    assert_eq!(twice.code, 1);
    assert!(
        twice.stderr.contains("There is nothing to resolve"),
        "{}",
        twice.stderr
    );
    assert_eq!(twice.opened, None);
    // A record of a dry run is not one to resolve, and neither is a place outside
    // the store.
    let dry_run = scratch.records("-dry-run")[0].display().to_string();
    let none = scratch.run(&["resolve", &dry_run], Fake::new(), &env(None));
    assert_eq!(none.code, 1);
    assert!(none.stderr.contains("has no intent"), "{}", none.stderr);
}

#[test]
fn resolve_that_cannot_read_the_value_leaves_the_write_without_an_outcome() {
    let scratch = Scratch::new("unresolved");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let unreadable = unknown(ReadBack::Unreadable(
        "the control unit did not answer".into(),
    ));
    assert_eq!(
        scratch
            .execute(&digest(), gate(unreadable), &env(Some(&typed)))
            .code,
        13
    );
    let record = scratch.records("-execute")[0].clone();
    let mut still = gate(Outcome::Verified);
    still.found = ReadBack::Unreadable("the control unit did not answer".into());
    let ran = scratch.run(
        &["resolve", &record.display().to_string()],
        Fake::new().plays(still),
        &env(None),
    );
    assert_eq!(ran.code, 13);
    assert!(ran.stdout.contains("The value could not be read back"));
    assert!(!record.join("resolved.json").exists());
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 10);
}

#[test]
fn a_host_on_a_low_battery_is_refused_and_an_attempt_without_a_vehicle_is_kept_too() {
    let scratch = Scratch::new("host");
    let low = Env {
        power: Some(Ok(Power::Battery { percent: 31 })),
        ..env(None)
    };
    let words = [&["write", OPERATION][..], &ENGINE].concat();
    let ran = scratch.run(&words, Fake::new().plays(gate(Outcome::Verified)), &low);
    assert_eq!(ran.code, 10);
    assert!(
        ran.stdout.contains("on its battery at 31 %"),
        "{}",
        ran.stdout
    );
    // A refusal before the vehicle is known is kept under `unidentified`.
    let mut early = gate(Outcome::Verified);
    early.report.vin = String::new();
    let scratch = Scratch::new("unidentified");
    let refusal = crate::fake::Gate {
        report: report(0x2F),
        ..early
    };
    let _ = refusal;
    let store = scratch.store();
    let mut records = crate::store::Store::new(
        &store,
        crate::vehicles::Vehicles::from_text("v", "vehicles:\n").unwrap(),
        crate::store::Attempt::DryRun,
        OPERATION,
        crate::writes::plan_text,
    )
    .unwrap();
    use obdkit_stn::write::{Field, Record, Records};
    records
        .append(&Record {
            kind: "refused",
            fields: vec![("rule", Field::Text(format!("{:?}", Rule::SecondTester)))],
        })
        .unwrap();
    assert_eq!(records.directory(), None);
    records.finish().unwrap();
    let directory = records.directory().unwrap();
    assert!(directory.starts_with(store.join("unidentified")));
    let lines = read_log(&directory.join("log.jsonl")).unwrap();
    assert_eq!(lines[0]["kind"], "refused");
}

#[test]
fn the_session_log_has_the_gates_events_and_no_identifier_in_full() {
    let scratch = Scratch::new("session-log");
    let sessions = scratch.root.join("sessions");
    let logged = |typed: Option<&str>| Env {
        session_log: Some(sessions.clone().into()),
        ..env(typed)
    };
    let words = [&["write", OPERATION][..], &ENGINE].concat();
    let ran = scratch.run(
        &words,
        Fake::new().plays(gate(Outcome::Verified)),
        &logged(None),
    );
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    let typed = confirmation();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &logged(Some(&typed)));
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    let unreadable = unknown(ReadBack::Unreadable("it did not answer".into()));
    let second = Scratch::new("session-log-2");
    assert_eq!(second.dry_run(gate(Outcome::Verified)).code, 0);
    let ran = second.execute(&digest(), gate(unreadable), &logged(Some(&typed)));
    assert_eq!(ran.code, 13);

    let file = std::fs::read_dir(&sessions)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(file).unwrap();
    // The log holds what the terminal held, masked the same way.
    assert!(!text.contains(NUMBER) && !text.contains(SERIAL), "{text}");
    let events: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let gate_events: Vec<(&str, &str)> = events
        .iter()
        .filter(|event| event["event"] == "write-gate")
        .map(|event| {
            (
                event["stage"].as_str().unwrap(),
                event["text"].as_str().unwrap(),
            )
        })
        .collect();
    let stages: Vec<&str> = gate_events.iter().map(|(stage, _)| *stage).collect();
    assert_eq!(
        stages,
        [
            "started",
            "ended",
            "started",
            "confirmation",
            "ended",
            "started",
            "confirmation",
            "ended"
        ]
    );
    assert!(gate_events[0]
        .1
        .starts_with("dry run of clear-stored-trouble-codes"));
    assert!(gate_events[1]
        .1
        .contains("a plan is pending. It is executed only by a person"));
    assert!(gate_events[3].1.contains(&format!("ends in {TAIL}")));
    assert_eq!(gate_events[4].1, "outcome: verified");
    assert_eq!(gate_events[7].1, "outcome: unknown");
    // The preview is in the log as the report, with the bytes of the request.
    let reports: Vec<&str> = events
        .iter()
        .filter(|event| event["event"] == "report")
        .map(|event| event["text"].as_str().unwrap())
        .collect();
    assert!(reports[0].contains("to 7E0: 14 FF FF FF") && reports[0].contains("Plan digest"));
    assert!(reports[1].starts_with("clear-stored-trouble-codes: VERIFIED"));
    // How each command ended, with the kind of a write that is not known.
    let finished: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["event"] == "command-finished")
        .collect();
    assert_eq!(finished[0]["exit_code"], 0);
    assert_eq!(finished[2]["exit_code"], 13);
    assert_eq!(finished[2]["kind"], "write-unknown");
    assert_eq!(finished[2]["stop"], false);
    // The typed line itself is not in the log.
    assert!(!text.contains(&typed), "{text}");
}
