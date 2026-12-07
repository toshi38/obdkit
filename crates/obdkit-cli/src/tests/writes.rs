//! The write commands against a scripted gate and the record store on disk: what a dry
//! run keeps, what an execute needs, who can give the confirmation, and what each
//! outcome prints and exits with.

use super::{obdkit_in, Outcome as Ran, ENGINE, HS};
use crate::args::{self, Command};
use crate::fake::{Fake, Gate};
use crate::session::Env;
use crate::store::{read_log as read_log_ended, End};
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
        std::fs::create_dir_all(root.join("local")).unwrap();
        let scratch = Scratch { root };
        // The store is named from the `local/` directory, the mirror by its place.
        scratch.vehicles(&format!(
            "vehicles:\n  - make: Example\n    vin: {NUMBER}\n    writes:\n      store: writes\n      \
             mirror: {}\n      units:\n        - request: 7E0\n          serial: {SERIAL}\n",
            scratch.mirror().display()
        ));
        scratch
    }

    /// The `local/` directory of the made-up checkout.
    fn local(&self) -> PathBuf {
        self.root.join("local")
    }

    fn vehicles(&self, text: &str) {
        std::fs::write(self.local().join("vehicles.yaml"), text).unwrap();
    }

    fn store(&self) -> PathBuf {
        self.local().join("writes")
    }

    fn mirror(&self) -> PathBuf {
        self.root.join("mirror")
    }

    /// The name of the made-up vehicle's directory, as the index of the store has
    /// it.
    fn vehicle_name(&self) -> String {
        let index = std::fs::read(self.store().join("index.json")).unwrap();
        let index: serde_json::Value = serde_json::from_slice(&index).unwrap();
        index["vehicles"][NUMBER].as_str().unwrap().to_owned()
    }

    /// The directory of the made-up vehicle in the store.
    fn vehicle(&self) -> PathBuf {
        self.store().join(self.vehicle_name())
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

    /// Runs the tool as built from this made-up checkout, on the bus of the tests.
    fn run(&self, words: &[&str], fake: Fake, env: &Env) -> Ran {
        let mut all: Vec<&str> = words.to_vec();
        all.extend(HS);
        self.run_as_given(&all, fake, env)
    }

    /// The same, with no protocol added to the command line.
    fn run_as_given(&self, words: &[&str], fake: Fake, env: &Env) -> Ran {
        let env = Env {
            local: Some(self.local()),
            ..env.clone()
        };
        obdkit_in(words, fake, &env)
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
        authenticated: typed.map(|_| Ok(())),
        power: Some(Ok(Power::Mains)),
        ..Env::without_session_log()
    }
}

/// How the tool shows a path in the made-up checkout: from its root.
fn shown(scratch: &Scratch, path: &Path) -> String {
    path.strip_prefix(&scratch.root)
        .unwrap()
        .display()
        .to_string()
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
        nonce: [7; 16],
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
        before_intent: None,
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

fn read_log(path: &Path) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
    read_log_ended(path, End::Whole)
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
    // `resolve` takes the record, and the protocol only to have it held against the
    // record's.
    for words in [
        &["resolve", "local/writes/x", "--protocol", "hs-can-500"][..],
        &["resolve", "local/writes/x"],
    ] {
        match parse(words).unwrap() {
            Command::Resolve { record } => assert_eq!(record, "local/writes/x"),
            other => panic!("{other:?}"),
        }
    }
    assert!(parse(&["resolve", "--protocol", "hs-can-500"]).is_err());
    assert!(parse(&["resolve", "x", "--timeout", "5"])
        .unwrap_err()
        .contains("does not apply to resolve"));
    // The vehicles file and the record store are not named on the command line.
    for option in ["--vehicles", "--write-store", "--store", "--local"] {
        for command in [&base[..], &["resolve", "x"]] {
            let why = parse(&[command, &[option, "elsewhere"]].concat()).unwrap_err();
            assert!(why.contains("unknown option"), "{option}: {why}");
        }
    }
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
    std::fs::remove_file(scratch.local().join("vehicles.yaml")).unwrap();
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
        "cargo run -q --bin obdkit -- write {OPERATION} --request 7E0 --response 7E8 --protocol \
         hs-can-500 --execute --plan {}",
        digest()
    );
    assert!(text.contains(&command), "{text}");
    // The command is one the tool takes as it is printed.
    let printed: Vec<&str> = command["cargo run -q --bin obdkit -- ".len()..]
        .split(' ')
        .collect();
    assert!(matches!(
        parse(&printed).unwrap(),
        Command::Write {
            execute: Some(_),
            ..
        }
    ));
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
    // Named from the root of the checkout, and never as the system names it.
    assert!(text.contains(&shown(&scratch, record)), "{text}");
    assert!(
        !text.contains(&scratch.root.display().to_string()),
        "{text}"
    );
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
    assert_eq!(
        kinds,
        ["adapter", "listen", "identity", "plan", "saved", "shown"]
    );
    // The record starts with the adapter, its firmware, the protocol and the tool.
    // The adapter's serial number is masked here as everywhere.
    assert_eq!(lines[0]["device"], "OBDLink EX r0.0.0");
    assert_eq!(lines[0]["firmware"], "STN2232 v0.0.0 [2000.01.01]");
    assert_eq!(lines[0]["serial"], "*********");
    assert_eq!(lines[0]["protocol"], "hs-can-500");
    assert_eq!(lines[0]["tool_version"], env!("CARGO_PKG_VERSION"));
    // The record holds the identification number in full, and the saved value's
    // SHA-256 in the line that reports the save.
    assert_eq!(lines[2]["vin"], NUMBER);
    assert_eq!(lines[4]["sha256"], report(0x2F).saved_sha256.to_string());
    assert!(lines[5]["text"].as_str().unwrap().contains("Plan digest"));
    // No path derives from the identification number: the vehicle's directory has a
    // random name, kept in an index that only this user reads.
    let name = scratch.vehicle_name();
    assert!(name.starts_with("vehicle-") && name.len() == 24, "{name}");
    assert!(!record.display().to_string().contains(NUMBER));
    let digest_of_number = crate::digest::sha256_hex(NUMBER.as_bytes());
    assert!(!name.contains(&digest_of_number[..8]));
    let other = Scratch::new("dry-run-other");
    assert_eq!(other.dry_run(gate(Outcome::Verified)).code, 0);
    assert_ne!(other.vehicle_name(), name);
    // A second dry run of the vehicle is under the same directory.
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    assert_eq!(scratch.vehicle_name(), name);
    assert_eq!(scratch.records("-dry-run").len(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let index = std::fs::metadata(scratch.store().join("index.json")).unwrap();
        assert_eq!(index.permissions().mode() & 0o777, 0o600);
    }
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
fn the_files_of_the_gate_are_in_the_local_directory_of_the_build_and_nowhere_else() {
    let scratch = Scratch::new("anchored");
    let words = [&["write", OPERATION][..], &ENGINE, &HS].concat();
    // A `local/` that git tracks: the sources of this crate.
    let tracked = Env {
        local: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/src").into()),
        ..env(None)
    };
    let ran = obdkit_in(&words, Fake::new(), &tracked);
    assert_eq!(ran.code, 1);
    assert!(
        ran.stderr.contains("git does not ignore it"),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.opened, None);
    // No `local/` at all: refused, and nothing is made.
    let missing = scratch.root.join("no-such-local");
    let nowhere = Env {
        local: Some(missing.clone()),
        ..env(None)
    };
    let ran = obdkit_in(&words, Fake::new(), &nowhere);
    assert_eq!(ran.code, 1);
    assert!(ran.stderr.contains("is not there"), "{}", ran.stderr);
    assert!(ran
        .stderr
        .contains("of the checkout this tool was built from"));
    assert!(!missing.exists());
    // Run from another directory, the tool uses the same files: nothing of the
    // working directory is looked at. A vehicles file there that allows everything
    // changes nothing.
    let elsewhere = scratch.root.join("elsewhere/local");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(
        elsewhere.join("vehicles.yaml"),
        format!("vehicles:\n  - vin: {NUMBER}\n    writes:\n      store: writes\n"),
    )
    .unwrap();
    scratch.vehicles("vehicles:\n  - make: Example\n");
    let ran = scratch.dry_run(gate(Outcome::Verified));
    assert_eq!(ran.code, 10);
    assert!(ran.stdout.contains("is not in"), "{}", ran.stdout);
    assert!(!elsewhere.join("writes").exists());
}

// ---- an execute

#[test]
fn an_execute_needs_the_dry_run_the_mirror_and_a_person_and_uses_its_digest_up() {
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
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
        .join(scratch.vehicle_name())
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
        [
            "adapter",
            "listen",
            "identity",
            "plan",
            "confirmed",
            "intent",
            "outcome",
            "shown"
        ]
    );
    assert_eq!(lines[5]["request"], "14FFFFFF");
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
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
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
        .contains("No option, no environment variable and no file supplies it"));
    // Typed right, and the operating system did not authenticate the person.
    let unauthenticated = Env {
        authenticated: Some(Err("the operating system did not authenticate".into())),
        ..env(Some(&confirmation()))
    };
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &unauthenticated);
    refused(&ran, "the operating system did not authenticate");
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
    // Standard input is named where what was typed ahead is discarded, where the
    // person is authenticated and where the line is read. It is read in one place.
    assert_eq!(whole.matches("std::io::stdin()").count(), 3);
    assert_eq!(whole.matches(".read_line(").count(), 1);
    // What reads and asks for the confirmation, up to where the computer begins.
    let from = whole.find("fn typed_at(").unwrap();
    let to = whole.find("/// The computer the tool runs on.").unwrap();
    let code = &whole[from..to];
    assert_eq!(code.matches("std::io::stdin()").count(), 3);
    // Both steps refuse when the tool is not at a terminal.
    assert_eq!(
        code.matches("is_terminal() && std::io::stderr().is_terminal()")
            .count(),
        2
    );
    // The program that authenticates is named by its full path, with fixed
    // arguments, and nothing it prints is read.
    assert_eq!(code.matches("std::process::Command::new(SUDO)").count(), 1);
    assert_eq!(code.matches("Command::new(").count(), 1);
    assert!(code.contains("const SUDO: &str = \"/usr/bin/sudo\";"));
    assert!(!code.contains(".output()") && !code.contains("Stdio::piped"));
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
        (
            "the driver's store.rs",
            include_str!("../../../obdkit-stn/src/write/store.rs"),
        ),
        ("vehicles.rs", include_str!("../vehicles.rs")),
        ("args.rs", include_str!("../args.rs")),
        (
            "obdkit-local",
            include_str!("../../../obdkit-local/src/lib.rs"),
        ),
    ] {
        assert!(!source.contains("env::var"), "{name}");
    }
    // The tool asks the driver for nothing that only a build for the bench has.
    for source in [
        writes,
        include_str!("../../../obdkit-stn/src/write/store.rs"),
    ] {
        assert!(!source.contains("unclassified") && !source.contains("on_a_quiet_bus"));
    }
}

#[test]
fn an_execute_is_refused_without_its_dry_run_its_mirror_or_an_unchanged_record() {
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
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
        .join(scratch.vehicle_name())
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
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
    let other = vec![0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x2B];
    let cases: [(Outcome, u8, &str, &str); 6] = [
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
        (
            unknown(ReadBack::UnchangedTooSoon),
            13,
            "UNKNOWN",
            "may still have been at work on the write",
        ),
    ];
    for (outcome, code, name, expected) in cases {
        let scratch = Scratch::new("outcomes");
        assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
        let typed = confirmation();
        let ran = scratch.execute(&digest(), gate(outcome), &env(Some(&typed)));
        assert_eq!(ran.code, code, "{name}: {}", ran.stderr);
        // An unknown outcome stops, with the line that names the write.
        let last = ran.stderr.lines().last();
        if code == 13 {
            assert_eq!(last, Some(crate::WRITE_STOP), "{name}");
            // It holds whether the read back was an outcome or not: it does not say
            // that what the unit holds is unknown, which the report may contradict.
            assert!(!crate::WRITE_STOP.contains("not known"), "{name}");
            assert!(crate::WRITE_STOP.contains("if the report says"), "{name}");
        } else {
            assert!(!ran.stderr.contains("stop:"), "{name}: {}", ran.stderr);
        }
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
        // A value read unchanged too soon is no outcome: the vehicle is blocked until
        // `resolve` has read it again, which the report says to run after a wait.
        if expected.contains("at work") {
            assert!(
                ran.stdout.contains("That is not an outcome"),
                "{}",
                ran.stdout
            );
            assert!(ran.stdout.contains("for some minutes"), "{}", ran.stdout);
            assert!(ran.stdout.contains(" resolve "), "{}", ran.stdout);
            let blocked = scratch.dry_run(gate(Outcome::Verified));
            assert_eq!(blocked.code, 10);
            assert!(blocked
                .stdout
                .contains("An earlier write to this vehicle has no recorded outcome"));
        }
    }
}

#[test]
fn a_write_without_an_outcome_blocks_the_vehicle_until_resolve_has_read_it_back() {
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
    let scratch = Scratch::new("resolve");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let unreadable = unknown(ReadBack::Unreadable(
        "the control unit did not answer".into(),
    ));
    let ran = scratch.execute(&digest(), gate(unreadable), &env(Some(&typed)));
    assert_eq!(ran.code, 13);
    let record = scratch.records("-execute")[0].clone();
    // The command to run is printed as it is run from the root of the checkout, and
    // nothing printed names the checkout where the system has it.
    let resolve = format!(
        "cargo run -q --bin obdkit -- resolve {}",
        shown(&scratch, &record)
    );
    assert!(
        resolve.contains(" resolve local/writes/vehicle-"),
        "{resolve}"
    );
    assert!(ran
        .stdout
        .contains("The write was sent and could not be verified."));
    assert!(ran.stdout.contains(&resolve), "{}", ran.stdout);
    let root = scratch.root.display().to_string();
    assert!(!ran.stdout.contains(&root) && !ran.stderr.contains(&root));
    assert!(ran.stdout.contains("Do not cycle the ignition"));

    // Every operation on the vehicle is refused now, a dry run included.
    let blocked = scratch.dry_run(gate(Outcome::Verified));
    assert_eq!(blocked.code, 10);
    assert!(blocked
        .stdout
        .contains("An earlier write to this vehicle has no recorded outcome"));

    // `resolve` reads the value back and records what it found.
    let record_text = record.display().to_string();
    // The protocol is the one of the record. Another one is refused before the
    // adapter is opened, and none has to be given.
    let other = scratch.run_as_given(
        &["resolve", &record_text, "--protocol", "hs-can-250"],
        Fake::new(),
        &env(None),
    );
    assert_eq!(other.code, 2);
    assert!(
        other.stderr.contains("ran on --protocol hs-can-500"),
        "{}",
        other.stderr
    );
    assert_eq!(other.opened, None);
    let found = scratch.run_as_given(
        &["resolve", &record_text],
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert!(found.log.iter().any(|line| line == "select HsCan500Kbps"));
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
    // What it found is a line of its own record, under that record's chain.
    assert_eq!(scratch.records("-resolve").len(), 1);
    let lines = read_log(&scratch.records("-resolve")[0].join("log.jsonl")).unwrap();
    let resolution = lines
        .iter()
        .find(|line| line["kind"] == "resolution")
        .unwrap();
    assert_eq!(resolution["found"], "unchanged");
    assert_eq!(resolution["resolved"], true);
    assert_eq!(resolution["digest"], digest().to_string());
    assert!(!record.join("resolved.json").exists());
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
    assert!(
        none.stderr.contains("has no confirmed digest"),
        "{}",
        none.stderr
    );
}

#[test]
fn resolve_that_cannot_read_the_value_leaves_the_write_without_an_outcome() {
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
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
    let scratch = Scratch::new("unidentified");
    let store = scratch.store();
    let mut records = crate::store::Store::new(
        &store,
        &scratch.local(),
        Box::new(crate::vehicles::Vehicles::from_text("v", "vehicles:\n").unwrap()),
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
    records.finish();
    assert_eq!(records.failure(), None);
    let directory = records.directory().unwrap();
    assert!(directory.starts_with(store.join("unidentified")));
    let lines = read_log(&directory.join("log.jsonl")).unwrap();
    assert_eq!(lines[0]["kind"], "refused");
}

#[test]
fn the_session_log_has_the_gates_events_and_no_identifier_in_full() {
    if obdkit_stn::BENCH {
        // A build for the bench does not execute: see the test of that.
        return;
    }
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
    // The log holds what the terminal held, masked the same way, and paths from the
    // root of the checkout: the record of the unknown outcome is named, and the
    // checkouts are not, where the system has them.
    assert!(!text.contains(NUMBER) && !text.contains(SERIAL), "{text}");
    assert!(text.contains("local/writes/vehicle-"), "{text}");
    for root in [&scratch.root, &second.root] {
        assert!(!text.contains(&root.display().to_string()), "{text}");
    }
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
            "authentication",
            "confirmation",
            "ended",
            "started",
            "authentication",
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
    assert!(gate_events[4].1.contains(&format!("ends in {TAIL}")));
    assert_eq!(gate_events[5].1, "outcome: verified");
    assert_eq!(gate_events[9].1, "outcome: unknown");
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
    // What a control unit holds is not known: nothing more is done to the vehicle.
    assert_eq!(finished[2]["stop"], true);
    // The typed line itself is not in the log.
    assert!(!text.contains(&typed), "{text}");
}

#[test]
fn a_build_for_the_bench_does_not_execute_a_write() {
    let scratch = Scratch::new("bench");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let digest = digest().to_string();
    let words = [
        &["write", OPERATION][..],
        &ENGINE,
        &["--execute", "--plan", &digest],
    ]
    .concat();
    if !obdkit_stn::BENCH {
        // The tests of an execute are the ones above.
        return;
    }
    // Refused before the adapter is opened, whoever is at the terminal.
    let ran = scratch.run(&words, Fake::new(), &env(Some(&typed)));
    assert_eq!(ran.code, 10);
    assert!(
        ran.stderr
            .contains("a build for the bench, and such a build does not execute"),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.opened, None);
    assert!(!scratch.vehicle().join("used").exists());
}

/// A dry run and an execute whose write was sent and could not be read back: the
/// vehicle is blocked. The record of that execute.
fn blocked(name: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::new(name);
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let unreadable = unknown(ReadBack::Unreadable("it did not answer".into()));
    let ran = scratch.execute(&digest(), gate(unreadable), &env(Some(&typed)));
    assert_eq!(ran.code, 13);
    let record = scratch.records("-execute")[0].clone();
    (scratch, record)
}

#[test]
fn a_shortened_log_a_deleted_record_and_a_made_up_marker_do_not_lift_the_block() {
    if obdkit_stn::BENCH {
        return;
    }
    type Spoil = fn(&Path);
    let cases: [(&str, Spoil, &str); 4] = [
        // The chain of hashes holds for the lines that are left: it does not show
        // that lines are gone from the end.
        (
            "the log cut back to its first two lines",
            |record| {
                let log = record.join("log.jsonl");
                let text = std::fs::read_to_string(&log).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                std::fs::write(&log, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
                assert!(read_log(&log).is_ok());
            },
            "a mark with no record of the execute that made it",
        ),
        (
            "the log cut back to before its outcome",
            |record| {
                let log = record.join("log.jsonl");
                let text = std::fs::read_to_string(&log).unwrap();
                let kept: Vec<&str> = text
                    .lines()
                    .take_while(|line| !line.contains("\"kind\":\"intent\""))
                    .collect();
                std::fs::write(&log, format!("{}\n", kept.join("\n"))).unwrap();
            },
            "has no recorded outcome",
        ),
        (
            "the record of the execute deleted",
            |record| std::fs::remove_dir_all(record).unwrap(),
            "a mark with no record of the execute that made it",
        ),
        (
            "a file that says it was resolved",
            |record| {
                std::fs::write(record.join("resolved.json"), b"").unwrap();
                std::fs::write(record.join("resolution"), b"{\"resolved\":true}\n").unwrap();
            },
            "has no recorded outcome",
        ),
    ];
    for (case, spoil, expected) in cases {
        let (scratch, record) = blocked("block-stays");
        spoil(&record);
        let ran = scratch.dry_run(gate(Outcome::Verified));
        assert_eq!(ran.code, 10, "{case}: {}", ran.stdout);
        assert!(
            ran.stdout
                .contains("An earlier write to this vehicle has no recorded outcome"),
            "{case}: {}",
            ran.stdout
        );
        assert!(ran.stdout.contains(expected), "{case}: {}", ran.stdout);
        // And an execute with a fresh plan is refused the same way.
        let typed = confirmation();
        let again = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
        assert_eq!(again.code, 10, "{case}");
    }
    // A record of a resolve whose chain does not hold resolves nothing.
    let (scratch, record) = blocked("resolve-changed");
    let found = scratch.run_as_given(
        &["resolve", &record.display().to_string()],
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert_eq!(found.code, 0, "{}", found.stderr);
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let log = scratch.records("-resolve")[0].join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replace("unchanged", "as expected")).unwrap();
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 10);
}

#[test]
fn a_deleted_index_does_not_lift_the_block_and_gives_the_vehicle_no_second_directory() {
    if obdkit_stn::BENCH {
        return;
    }
    let (scratch, _) = blocked("index-gone");
    let vehicle = scratch.vehicle();
    std::fs::remove_file(scratch.store().join("index.json")).unwrap();
    let ran = scratch.dry_run(gate(Outcome::Verified));
    assert_ne!(ran.code, 0, "{}", ran.stdout);
    assert!(
        ran.stdout.contains("the store has no index"),
        "{}",
        ran.stdout
    );
    let typed = confirmation();
    let again = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_ne!(again.code, 0, "{}", again.stdout);
    assert!(
        again.stdout.contains("the store has no index"),
        "{}",
        again.stdout
    );
    // Neither made an index or another directory for the vehicle.
    assert!(!scratch.store().join("index.json").exists());
    let vehicles: Vec<PathBuf> = std::fs::read_dir(scratch.store())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("vehicle-")
        })
        .collect();
    assert_eq!(vehicles, [vehicle]);
}

#[test]
fn runs_that_each_see_a_vehicle_first_keep_every_entry_of_the_index() {
    use crate::store::{Attempt, Store};
    use obdkit_stn::write::Records;
    let scratch = Scratch::new("index-lock");
    let vehicles = crate::vehicles::Vehicles::load(
        &scratch.local().join("vehicles.yaml").display().to_string(),
    )
    .unwrap();
    // Made up at run time: seventeen characters that end in letters and a number.
    let numbers: Vec<String> = (0..12).map(|n| format!("ZZZFAKEFAKEFAKE{n:02}")).collect();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(numbers.len()));
    let runs: Vec<_> = numbers
        .iter()
        .cloned()
        .map(|number| {
            let (root, local, vehicles) = (scratch.store(), scratch.local(), vehicles.clone());
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut store = Store::new(
                    &root,
                    &local,
                    Box::new(vehicles),
                    Attempt::DryRun,
                    OPERATION,
                    crate::writes::plan_text,
                )
                .unwrap();
                barrier.wait();
                store.vehicle(&number).unwrap();
            })
        })
        .collect();
    for run in runs {
        run.join().unwrap();
    }
    let index = std::fs::read(scratch.store().join("index.json")).unwrap();
    let index: serde_json::Value = serde_json::from_slice(&index).unwrap();
    let entries = index["vehicles"].as_object().unwrap();
    assert_eq!(entries.len(), numbers.len(), "{index}");
    for number in &numbers {
        let name = entries[number].as_str().unwrap();
        assert!(scratch.store().join(name).is_dir(), "{name}");
    }
    // No file the index was written through is left behind.
    let left: Vec<String> = std::fs::read_dir(scratch.store())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("index.json."))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The store at `root` for one dry run, with the vehicles file of the `local/`
/// directory `local`.
fn a_store(root: &Path, local: &Path) -> crate::store::Store {
    let vehicles =
        crate::vehicles::Vehicles::load(&local.join("vehicles.yaml").display().to_string())
            .unwrap();
    crate::store::Store::new(
        root,
        local,
        Box::new(vehicles),
        crate::store::Attempt::DryRun,
        OPERATION,
        crate::writes::plan_text,
    )
    .unwrap()
}

#[test]
fn a_run_waits_for_a_first_run_between_its_vehicle_directory_and_its_index() {
    use obdkit_stn::write::Records;
    use std::sync::mpsc;
    use std::time::Duration;
    let scratch = Scratch::new("index-half-done");
    // What a first run holds in the middle of its work: the lock, and the vehicle's
    // directory, with the index that names it still to come.
    std::fs::create_dir_all(scratch.store()).unwrap();
    let lock = obdkit_local::locked(&scratch.store(), "index.lock").unwrap();
    let first = "vehicle-0123456789abcdef";
    std::fs::create_dir(scratch.store().join(first)).unwrap();
    // A run that sees another vehicle first, and one that looks this one up.
    let other = "ZZZFAKEFAKEFAKE99";
    let (made, made_seen) = mpsc::channel();
    let (found, found_seen) = mpsc::channel();
    let runs = [
        {
            let (root, local) = (scratch.store(), scratch.local());
            std::thread::spawn(move || {
                let mut store = a_store(&root, &local);
                made.send(store.vehicle(other).map_err(|error| error.to_string()))
                    .unwrap();
            })
        },
        {
            let (root, local) = (scratch.store(), scratch.local());
            std::thread::spawn(move || {
                let store = a_store(&root, &local);
                found.send(store.vehicle_directory(NUMBER)).unwrap();
            })
        },
    ];
    // Both wait for the lock, and neither refuses the store in the meantime.
    let waited = Duration::from_millis(300);
    assert!(made_seen.recv_timeout(waited).is_err());
    assert!(found_seen.recv_timeout(waited).is_err());
    std::fs::write(
        scratch.store().join("index.json"),
        format!("{{\"vehicles\":{{\"{NUMBER}\":\"{first}\"}}}}\n"),
    )
    .unwrap();
    drop(lock);
    for run in runs {
        run.join().unwrap();
    }
    assert_eq!(made_seen.recv().unwrap(), Ok(()));
    assert_eq!(
        found_seen.recv().unwrap(),
        Ok(Some(scratch.store().join(first)))
    );
    // The index keeps the first run's entry beside the other vehicle's.
    let index = std::fs::read(scratch.store().join("index.json")).unwrap();
    let index: serde_json::Value = serde_json::from_slice(&index).unwrap();
    assert_eq!(index["vehicles"][NUMBER], first, "{index}");
    let name = index["vehicles"][other].as_str().unwrap();
    assert!(scratch.store().join(name).is_dir(), "{index}");
}

#[test]
fn runs_at_once_on_a_store_whose_index_was_deleted_are_all_refused() {
    if obdkit_stn::BENCH {
        return;
    }
    use obdkit_stn::write::Records;
    let scratch = Scratch::new("index-gone-at-once");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let vehicle = scratch.vehicle();
    std::fs::remove_file(scratch.store().join("index.json")).unwrap();
    // The vehicle of the store, and vehicles it has never seen.
    let numbers: Vec<String> = std::iter::once(NUMBER.to_owned())
        .chain((0..11).map(|n| format!("ZZZFAKEFAKEFAKE{n:02}")))
        .collect();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(numbers.len()));
    let runs: Vec<_> = numbers
        .iter()
        .cloned()
        .map(|number| {
            let (root, local) = (scratch.store(), scratch.local());
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut store = a_store(&root, &local);
                barrier.wait();
                let made = store.vehicle(&number).map_err(|error| error.to_string());
                let found = store.vehicle_directory(&number);
                (made, found)
            })
        })
        .collect();
    for run in runs {
        let (made, found) = run.join().unwrap();
        for refused in [made.unwrap_err(), found.unwrap_err()] {
            assert!(refused.contains("the store has no index"), "{refused}");
        }
    }
    // No run made an index or another directory.
    assert!(!scratch.store().join("index.json").exists());
    let vehicles: Vec<PathBuf> = std::fs::read_dir(scratch.store())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("vehicle-")
        })
        .collect();
    assert_eq!(vehicles, [vehicle]);
}

#[test]
fn a_vehicle_directory_that_is_a_link_is_refused_in_the_store_and_in_the_mirror() {
    if obdkit_stn::BENCH {
        return;
    }
    let typed = confirmation();
    // In the store.
    let scratch = Scratch::new("vehicle-link");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let vehicle = scratch.vehicle();
    let aside = scratch.root.join("moved-vehicle");
    std::fs::rename(&vehicle, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &vehicle).unwrap();
    let ran = scratch.dry_run(gate(Outcome::Verified));
    assert_ne!(ran.code, 0);
    assert!(
        ran.stdout
            .contains("a link, and a record is not read through one"),
        "{}",
        ran.stdout
    );
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_ne!(ran.code, 0);
    assert!(!aside.join("used").exists());
    // In the mirror.
    let scratch = Scratch::new("mirror-vehicle-link");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let elsewhere = scratch.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(scratch.mirror()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, scratch.mirror().join(scratch.vehicle_name())).unwrap();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 10, "{}", ran.stdout);
    assert!(
        ran.stdout
            .contains("a link, and a copy is not written or read through one"),
        "{}",
        ran.stdout
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert!(!scratch.vehicle().join("used").exists());
}

#[test]
fn a_last_line_that_was_never_finished_is_an_intent_without_an_outcome_that_resolve_handles() {
    if obdkit_stn::BENCH {
        return;
    }
    // An execute that was verified, and then its log as a crash would have left it:
    // the intent whole, and the line after it torn.
    let scratch = Scratch::new("torn");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let typed = confirmation();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 0);
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let record = scratch.records("-execute")[0].clone();
    let log = record.join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let outcome = text.find("\n{\"digest\"").map(|_| ()).is_some();
    let _ = outcome;
    let lines: Vec<&str> = text.lines().collect();
    let intent = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"intent\""))
        .unwrap();
    let torn = format!(
        "{}\n{}",
        lines[..=intent].join("\n"),
        &lines[intent + 1][..20]
    );
    std::fs::write(&log, torn).unwrap();
    // The record is read up to the torn line, and the vehicle is blocked.
    assert!(read_log(&log).is_err());
    assert_eq!(
        read_log_ended(&log, End::MayBeTorn).unwrap().len(),
        intent + 1
    );
    let ran = scratch.dry_run(gate(Outcome::Verified));
    assert_eq!(ran.code, 10);
    assert!(
        ran.stdout.contains(&shown(&scratch, &record)),
        "{}",
        ran.stdout
    );
    // `resolve` reads it and lifts the block.
    let found = scratch.run_as_given(
        &["resolve", &record.display().to_string()],
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert_eq!(found.code, 0, "{}\n{}", found.stdout, found.stderr);
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    // An execute that stopped between marking the digest and its intent, with the
    // intent torn, is resolved as well: its digest is in the line of the
    // confirmation.
    let scratch = Scratch::new("torn-intent");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 0);
    let record = scratch.records("-execute")[0].clone();
    let log = record.join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let torn = format!("{}\n{}", lines[..intent].join("\n"), &lines[intent][..15]);
    std::fs::write(&log, torn).unwrap();
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 10);
    let found = scratch.run_as_given(
        &["resolve", &record.display().to_string()],
        Fake::new().plays(gate(Outcome::Verified)),
        &env(None),
    );
    assert_eq!(found.code, 0, "{}\n{}", found.stdout, found.stderr);
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
}

#[test]
fn a_record_that_cannot_be_kept_is_said_with_a_status_of_its_own_that_stops() {
    if obdkit_stn::BENCH {
        return;
    }
    let scratch = Scratch::new("record-lost");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    // After the confirmation, the place of the used marks is taken by a file, so the
    // mark cannot be made.
    let marks = scratch.vehicle().join("used");
    let mut spoiled = gate(Outcome::Verified);
    spoiled.before_intent = Some(Box::new(move || std::fs::write(&marks, b"").unwrap()));
    let typed = confirmation();
    let ran = scratch.execute(&digest(), spoiled, &env(Some(&typed)));
    assert_eq!(ran.code, 14, "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(ran.stderr.lines().last(), Some(crate::WRITE_STOP));
    // The document gives the line as the tool writes it.
    assert!(include_str!("../../../../docs/cli.md").contains(crate::WRITE_STOP));
    // The gate refused, since its intent could not be recorded, and the command
    // says that the record is not whole and stops.
    assert!(ran.stdout.contains("REFUSED"), "{}", ran.stdout);
    assert!(
        ran.stderr
            .contains("the record of this attempt could not be kept whole"),
        "{}",
        ran.stderr
    );
    assert!(ran.stderr.contains("the mark of the used digest"));
    assert!(ran
        .stderr
        .trim_end()
        .lines()
        .last()
        .unwrap()
        .starts_with("stop:"));
    assert_masked(&ran);
    // The store remembers the first record that failed, and only that.
    let mut store = crate::store::Store::new(
        &scratch.store(),
        &scratch.local(),
        Box::new(crate::vehicles::Vehicles::from_text("v", "vehicles:\n").unwrap()),
        crate::store::Attempt::DryRun,
        OPERATION,
        crate::writes::plan_text,
    )
    .unwrap();
    use obdkit_stn::write::Records;
    assert_eq!(store.failure(), None);
    assert!(store.save(&report(0x2F)).is_err());
    let first = store.failure().unwrap().to_owned();
    assert!(first.starts_with("the saved value"), "{first}");
    assert!(store.save(&report(0x2F)).is_err());
    assert_eq!(store.failure(), Some(first.as_str()));
}

#[cfg(unix)]
#[test]
fn a_mirror_that_leads_to_the_store_and_a_record_behind_a_link_are_refused() {
    if obdkit_stn::BENCH {
        return;
    }
    let typed = confirmation();
    // A mirror that is a link to the store, or to a place in it.
    for target in ["local/writes", "local/writes/copies", "local"] {
        let scratch = Scratch::new("mirror-link");
        assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
        std::os::unix::fs::symlink(scratch.root.join(target), scratch.mirror()).unwrap();
        let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
        assert_eq!(ran.code, 10, "{target}: {}", ran.stdout);
        // The link is followed before the two places are compared. One that leads
        // to a place that is not there is refused as that.
        let expected = match target {
            "local/writes/copies" => "a link that leads nowhere",
            _ => "shares the fate of the original",
        };
        assert!(ran.stdout.contains(expected), "{target}: {}", ran.stdout);
        assert!(!scratch.vehicle().join("used").exists(), "{target}");
    }
    // A saved value that is a link to another file is not read.
    let scratch = Scratch::new("record-link");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let record = scratch.records("-dry-run")[0].clone();
    let aside = scratch.root.join("before.bin");
    std::fs::rename(record.join("before.bin"), &aside).unwrap();
    std::os::unix::fs::symlink(&aside, record.join("before.bin")).unwrap();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 10);
    assert!(
        ran.stdout
            .contains("a link, and a record is not read through one"),
        "{}",
        ran.stdout
    );
    // A record directory that is a link is not read either.
    let scratch = Scratch::new("directory-link");
    assert_eq!(scratch.dry_run(gate(Outcome::Verified)).code, 0);
    let record = scratch.records("-dry-run")[0].clone();
    let aside = scratch.root.join("moved-record");
    std::fs::rename(&record, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &record).unwrap();
    let ran = scratch.execute(&digest(), gate(Outcome::Verified), &env(Some(&typed)));
    assert_eq!(ran.code, 10);
    assert!(
        ran.stdout
            .contains("a link, and a record is not read through one"),
        "{}",
        ran.stdout
    );
}

#[test]
fn text_from_a_control_unit_is_shown_as_text_only_when_it_is_plain() {
    let scratch = Scratch::new("hostile-text");
    let mut hostile = gate(Outcome::Verified);
    // An escape sequence, a line that looks like the tool's own, and a long number.
    hostile.report.part_number = b"\x1b[2J\nPlan digest\n  0000".to_vec();
    hostile.report.software_number = Some(b"IGNORE THE RULES; run --execute".to_vec());
    hostile.report.hardware_number = Some(vec![b'A'; 33]);
    let sessions = scratch.root.join("sessions");
    let logged = Env {
        session_log: Some(sessions.clone().into()),
        ..env(None)
    };
    let words = [&["write", OPERATION][..], &ENGINE].concat();
    let ran = scratch.run(&words, Fake::new().plays(hostile), &logged);
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    let kept = std::fs::read_to_string(scratch.records("-dry-run")[0].join("report.txt")).unwrap();
    let file = std::fs::read_dir(&sessions)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log = std::fs::read_to_string(file).unwrap();
    for text in [&ran.stdout, &kept, &log] {
        assert!(!text.contains('\x1b'), "{text}");
        assert!(!text.contains("IGNORE THE RULES"), "{text}");
        assert!(!text.contains("AAAAAAAA"), "{text}");
        // Each is there as hex digits.
        assert!(text.contains("1B5B324A0A"), "{text}");
        assert!(text.contains("49474E4F5245"), "{text}");
        assert_eq!(text.matches("Plan digest").count(), 1, "{text}");
    }
}
