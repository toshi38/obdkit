//! The gate and the record store on disk together, in one run: the real gate against
//! the simulated adapter, with [`Store`] keeping every record in a directory of the
//! system's temporary directory, and each attempt a store of its own, as the
//! command-line tool makes one per command.
//!
//! The lines the tool adds around the gate are made here with the store's own
//! functions: the adapter's line first, and for `resolve` the record read with
//! [`started`], the saved value looked up, and what was found kept with
//! [`Store::resolution`]. This `resolve` does not build the unit from the record or
//! hold the protocol against it, as the tool's does first: the command line's tests
//! cover those. The person and the host are the stand-ins of `gate_tests.rs`.

use super::gate_tests::{
    clear, engine, gearbox, writes_on_the_bus, Computer, Person, CLEAR_FRAME, COMMIT, NUMBER,
    OPERATION,
};
use super::store::{read_log, started, Attempt, End, Store, VehicleEntries, Writes};
use super::*;
use crate::adapter::{Adapter, Protocol};
use crate::sim::{Memory, OnClear, Sim, SimLink};
use serde_json::Value as Json;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The vehicles file, as the store asks it: the simulated vehicle may be written to,
/// its records are kept in the store under test, and its engine unit is named by its
/// serial number.
struct Entries {
    store: PathBuf,
    mirror: PathBuf,
}

impl VehicleEntries for Entries {
    fn writes(&self, vin: &str) -> std::result::Result<Writes, String> {
        if vin.as_bytes() != NUMBER {
            return Err("the vehicle is not in the list".into());
        }
        Ok(Writes {
            store: self.store.clone(),
            mirror: Some(self.mirror.clone()),
            units: vec![("7E0".into(), b"SERIAL-0001".to_vec())],
        })
    }
}

fn report_text(report: &Report) -> String {
    format!(
        "dry run of {} with digest {}\n",
        report.operation, report.digest
    )
}

/// What a test has done to the simulator when a record of a kind is appended for the
/// nth time, counted from 0.
type Hook = (&'static str, usize, Box<dyn FnMut(&mut Sim)>);

/// The store on disk, with hooks in front of it: every call goes to the store as it
/// is, and a hook changes the simulated vehicle at a step of the sequence.
struct Hooked<'a> {
    store: &'a mut Store,
    link: SimLink,
    hooks: &'a mut Vec<Hook>,
    seen: std::collections::HashMap<&'static str, usize>,
}

impl Hooked<'_> {
    fn hook(&mut self, kind: &'static str) {
        let seen = self.seen.entry(kind).or_insert(0);
        let nth = *seen;
        *seen += 1;
        for (at_kind, at, hook) in self.hooks.iter_mut() {
            if *at_kind == kind && *at == nth {
                hook(&mut self.link.0.borrow_mut());
            }
        }
    }
}

impl Records for Hooked<'_> {
    fn vehicle(&mut self, vin: &str) -> io::Result<()> {
        self.store.vehicle(vin)
    }

    fn approve(
        &mut self,
        vin: &str,
        request_id: CanId,
        serial_number: Option<&[u8]>,
    ) -> std::result::Result<(), String> {
        self.store.approve(vin, request_id, serial_number)
    }

    fn unresolved(&mut self, vin: &str) -> std::result::Result<Option<String>, String> {
        self.store.unresolved(vin)
    }

    fn append(&mut self, record: &Record) -> io::Result<()> {
        let appended = self.store.append(record);
        self.hook(record.kind);
        appended
    }

    fn nonce(&mut self) -> io::Result<[u8; 16]> {
        self.store.nonce()
    }

    fn save(&mut self, report: &Report) -> io::Result<()> {
        self.store.save(report)
    }

    fn previewed(&mut self, vin: &str, digest: &Digest) -> std::result::Result<Previewed, String> {
        self.store.previewed(vin, digest)
    }

    fn used(&mut self, vin: &str, digest: &Digest) -> std::result::Result<bool, String> {
        self.store.used(vin, digest)
    }

    fn mirror(&mut self, vin: &str, digest: &Digest) -> std::result::Result<(), String> {
        self.store.mirror(vin, digest)
    }

    fn intent(&mut self, vin: &str, digest: &Digest, intent: &Record) -> io::Result<()> {
        let marked = self.store.intent(vin, digest, intent);
        self.hook(intent.kind);
        marked
    }
}

/// A vehicle, an adapter, a record store and a mirror in a directory of their own.
struct Desk {
    link: SimLink,
    adapter: Adapter,
    person: Person,
    host: Computer,
    tool: Tool,
    unit: UnitTarget,
    /// The directory everything is in, removed when the test ends.
    scratch: PathBuf,
    root: PathBuf,
    mirror: PathBuf,
    /// Run during the next attempt.
    hooks: Vec<Hook>,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

fn vin() -> String {
    String::from_utf8(NUMBER.to_vec()).unwrap()
}

fn desk() -> Desk {
    let mut sim = Sim::new();
    sim.bus = Some(vec![engine(), gearbox()]);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let target = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap());
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let scratch = std::env::temp_dir().join(format!(
        "obdkit-gate-store-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    // As the system names it, as the store names its own root.
    let scratch = scratch.canonicalize().unwrap();
    Desk {
        link,
        adapter,
        person: Person {
            types: None,
            asked: Vec::new(),
            not_authenticated: None,
            authenticated: 0,
            meanwhile: None,
        },
        host: Computer {
            power: Rc::new(RefCell::new(Ok(Power::Mains))),
            awake: Ok(()),
            kept_awake: 0,
            released: 0,
        },
        tool: Tool {
            version: "0.1.0".into(),
            commit: COMMIT.into(),
        },
        unit: UnitTarget::iso15765(target.unwrap()).unwrap(),
        root: scratch.join("writes"),
        mirror: scratch.join("mirror"),
        scratch,
        hooks: Vec::new(),
    }
}

/// How an attempt ended, and the directory of its record.
struct Ended<T> {
    end: T,
    record: PathBuf,
    /// The first record the store could not make durable, if any.
    failure: Option<String>,
}

impl Desk {
    /// The store for one attempt, as the tool makes it.
    fn store(&self, attempt: Attempt) -> Store {
        let entries = Entries {
            store: self.root.clone(),
            mirror: self.mirror.clone(),
        };
        std::fs::create_dir_all(&self.root).unwrap();
        let mut store = Store::new(
            &self.root,
            &self.scratch,
            Box::new(entries),
            attempt,
            OPERATION,
            report_text,
        )
        .unwrap();
        store.adapter_record("OBDLink EX", "5.13.1", "******", "hs-can-500", &self.tool);
        store
    }

    /// Runs `step` with a store of its own for `attempt` and the hooks set for it, and
    /// ends the attempt as the tool does.
    fn attempt<T>(
        &mut self,
        attempt: Attempt,
        step: impl FnOnce(&mut Self, &mut Hooked<'_>) -> T,
    ) -> Ended<T> {
        let mut store = self.store(attempt);
        let mut hooks = std::mem::take(&mut self.hooks);
        let end = {
            let mut hooked = Hooked {
                store: &mut store,
                link: self.link.clone(),
                hooks: &mut hooks,
                seen: Default::default(),
            };
            step(self, &mut hooked)
        };
        store.shown("what the tool showed");
        store.finish();
        Ended {
            end,
            record: store.directory().unwrap().to_path_buf(),
            failure: store.failure().map(str::to_owned),
        }
    }

    fn dry_run(&mut self) -> Ended<DryRun> {
        self.attempt(Attempt::DryRun, |desk, records| {
            let mut surroundings = Surroundings {
                tool: &desk.tool,
                records,
                operator: &mut desk.person,
                host: &mut desk.host,
            };
            dry_run(&mut desk.adapter, desk.unit, clear(), &mut surroundings)
        })
    }

    /// A dry run that ends in a plan that can be executed, and its report.
    fn planned(&mut self) -> (Box<Report>, PathBuf) {
        let ended = self.dry_run();
        match ended.end {
            DryRun::Planned {
                report,
                executable: Ok(()),
            } => (report, ended.record),
            other => panic!("{other:?}"),
        }
    }

    fn execute(&mut self, digest: &Digest) -> Ended<Outcome> {
        self.attempt(Attempt::Execute, |desk, records| {
            let mut surroundings = Surroundings {
                tool: &desk.tool,
                records,
                operator: &mut desk.person,
                host: &mut desk.host,
            };
            execute(
                &mut desk.adapter,
                desk.unit,
                clear(),
                digest,
                &mut surroundings,
            )
        })
    }

    /// `resolve` of the execute record `record`, as the tool runs it: the record read,
    /// the saved value of its dry run looked up in the store, the value read back, and
    /// what was found kept. Whether it is an outcome of the write.
    fn resolve(&mut self, record: &Path) -> (ReadBack, bool) {
        let of = started(record).unwrap();
        assert_eq!(of.vin, vin());
        assert!(!self
            .store(Attempt::Resolve)
            .has_outcome(&of.vin, &of.digest)
            .unwrap());
        let ended = self.attempt(Attempt::Resolve, |desk, records| {
            let saved = records.previewed(&of.vin, &of.digest).unwrap().saved;
            let found = resolve(&mut desk.adapter, desk.unit, &of.vin, &saved, records)
                .unwrap()
                .found;
            // What was found, as a line of this attempt's own record.
            let lifted = records.store.resolution(record, &of, &found);
            (found, lifted)
        });
        ended.end
    }

    /// What blocks the vehicle, as a store of a new attempt reads it.
    fn unresolved(&self) -> Option<String> {
        self.store(Attempt::DryRun).unresolved(&vin()).unwrap()
    }

    /// The vehicle's directory in the store.
    fn vehicle(&self) -> PathBuf {
        self.store(Attempt::DryRun)
            .vehicle_directory(&vin())
            .unwrap()
            .unwrap()
    }

    fn memory<T>(&self, index: usize, read: impl FnOnce(&mut Memory) -> T) -> T {
        let sim = self.link.0.borrow();
        let unit = &sim.bus.as_ref().unwrap()[index];
        let mut memory = unit.memory.as_ref().unwrap().borrow_mut();
        read(&mut memory)
    }
}

/// The permissions of `path`.
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The kinds of the lines of the log in `record`, after its chain was checked.
fn kinds(record: &Path, end: End) -> Vec<String> {
    read_log(&record.join("log.jsonl"), end)
        .unwrap()
        .iter()
        .map(|line| line["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn refused(outcome: &Outcome) -> Rule {
    match outcome {
        Outcome::Refused(refusal) => refusal.rule,
        other => panic!("{other:?}"),
    }
}

fn dry_run_refused(ended: &Ended<DryRun>) -> Rule {
    match &ended.end {
        DryRun::Refused(refusal) => refusal.rule,
        other => panic!("{other:?}"),
    }
}

// ---- a dry run and an execute

#[test]
fn a_dry_run_is_kept_on_disk_and_read_back_by_the_store_as_it_was_planned() {
    let mut desk = desk();
    let (report, record) = desk.planned();
    assert_eq!(writes_on_the_bus(&desk.link), []);
    // The record is a directory of the vehicle's, which is named by the index and by
    // nothing taken from the vehicle identification number.
    let vehicle = desk.vehicle();
    assert_eq!(record.parent(), Some(vehicle.as_path()));
    assert!(record
        .display()
        .to_string()
        .ends_with(&format!("-{OPERATION}-dry-run")));
    let name = vehicle.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("vehicle-") && !name.contains(&vin()));
    let index = std::fs::read_to_string(desk.root.join("index.json")).unwrap();
    assert!(index.contains(&vin()) && index.contains(&name));
    // Made for this user alone, and no temporary name of the index is left.
    assert_eq!(mode(&vehicle), 0o700);
    assert_eq!(mode(&record), 0o700);
    let names: Vec<String> = std::fs::read_dir(&desk.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|entry| entry.starts_with("index.json"))
        .collect();
    assert_eq!(names, ["index.json"]);
    // The log holds together, in the gate's order, after the tool's own first line.
    let kinds = kinds(&record, End::Whole);
    assert_eq!(kinds[0], "adapter");
    let at = |kind: &str| kinds.iter().position(|known| known == kind).unwrap();
    assert!(at("listen") < at("identity") && at("identity") < at("plan"));
    assert!(at("plan") < at("saved") && at("saved") < at("shown"));
    // The saved value, its facts and the report text are the plan's.
    assert_eq!(
        std::fs::read(record.join("before.bin")).unwrap(),
        report.saved
    );
    let facts: Json =
        serde_json::from_slice(&std::fs::read(record.join("before.json")).unwrap()).unwrap();
    assert_eq!(facts["sha256"], report.saved_sha256.to_string());
    assert_eq!(facts["digest"], report.digest.to_string());
    assert_eq!(facts["serial_number"], "53455249414C2D30303031");
    assert_eq!(
        std::fs::read_to_string(record.join("report.txt")).unwrap(),
        report_text(&report)
    );
    // What a later execute is given by the store is what the dry run planned.
    let mut store = desk.store(Attempt::Execute);
    let previewed = store.previewed(&vin(), &report.digest).unwrap();
    assert_eq!(previewed.saved, report.saved);
    assert_eq!(previewed.nonce, report.nonce);
    let parts: Vec<(String, Digest)> = report
        .parts
        .iter()
        .map(|(name, digest)| (name.to_string(), *digest))
        .collect();
    assert_eq!(previewed.parts, parts);
    assert!(!store.used(&vin(), &report.digest).unwrap());
    assert_eq!(desk.unresolved(), None);
}

#[test]
fn an_execute_is_confirmed_against_the_record_on_disk_and_leaves_an_outcome_there() {
    let mut desk = desk();
    let (report, dry_run) = desk.planned();
    let ended = desk.execute(&report.digest);
    assert_eq!(ended.end, Outcome::Verified);
    assert_eq!(ended.failure, None);
    assert_eq!(
        writes_on_the_bus(&desk.link),
        [(0x7E0, CLEAR_FRAME.to_vec())]
    );
    // The digest is marked used in the vehicle's directory.
    let mark = desk.vehicle().join("used").join(report.digest.to_string());
    assert!(mark.is_file());
    // The dry run record was copied to the mirror, file for file.
    let copy = desk
        .mirror
        .join(desk.vehicle().file_name().unwrap())
        .join(dry_run.file_name().unwrap());
    assert_eq!(mode(copy.parent().unwrap()), 0o700);
    assert_eq!(mode(&copy), 0o700);
    for file in ["log.jsonl", "before.bin", "before.json", "report.txt"] {
        assert_eq!(
            std::fs::read(copy.join(file)).unwrap(),
            std::fs::read(dry_run.join(file)).unwrap(),
            "{file}"
        );
    }
    // The execute record holds together, in the gate's order, and the store reads
    // the write it started from it.
    let kinds = kinds(&ended.record, End::Whole);
    let at = |kind: &str| kinds.iter().position(|known| known == kind).unwrap();
    assert!(at("identity") < at("confirmed") && at("confirmed") < at("intent"));
    assert!(at("intent") < at("write") && at("write") < at("read-back"));
    assert!(at("read-back") < at("outcome"));
    let of = started(&ended.record).unwrap();
    assert_eq!(
        (
            of.vin.as_str(),
            of.request_id.as_str(),
            of.response_id.as_str()
        ),
        (vin().as_str(), "7E0", "7E8")
    );
    assert_eq!(
        (of.operation.as_str(), of.protocol.as_str()),
        (OPERATION, "hs-can-500")
    );
    assert_eq!(of.digest, report.digest);
    assert!(of.intent && of.outcome);
    let store = desk.store(Attempt::DryRun);
    assert!(store.has_outcome(&vin(), &report.digest).unwrap());
    assert_eq!(desk.unresolved(), None);
    // The person was asked once, for this vehicle.
    assert_eq!(desk.person.asked.len(), 1);
    assert_eq!(desk.person.asked[0].digest, report.digest);
}

#[test]
fn a_digest_the_store_holds_as_used_is_refused_and_nothing_more_is_written() {
    let mut desk = desk();
    // The unit refuses the clear and keeps its codes, so the same plan could be made
    // again from fresh reads.
    desk.memory(0, |memory| memory.on_clear = OnClear::Refuses(0x22));
    let (report, _) = desk.planned();
    let first = desk.execute(&report.digest);
    assert!(matches!(first.end, Outcome::Rejected { nrc: 0x22, .. }));
    assert_eq!(desk.unresolved(), None);
    let again = desk.execute(&report.digest);
    assert_eq!(refused(&again.end), Rule::DigestUsed);
    assert_eq!(writes_on_the_bus(&desk.link).len(), 1);
    // A dry run that was never made is not found, and a digest of another vehicle's
    // directory is not either.
    let other = Digest::of(b"not a dry run");
    assert_eq!(refused(&desk.execute(&other).end), Rule::NoDryRun);
    // With the record of the execute that used it deleted, the mark alone blocks the
    // vehicle, and says what to do.
    std::fs::remove_dir_all(&first.record).unwrap();
    let blocked = desk.unresolved().unwrap();
    assert!(blocked.contains("a mark with no record"), "{blocked}");
    assert_eq!(dry_run_refused(&desk.dry_run()), Rule::Unresolved);
    assert_eq!(writes_on_the_bus(&desk.link).len(), 1);
}

// ---- every outcome, and what the store makes of it

/// Runs a dry run and an execute on a unit prepared by `prepare`, with `hooks` set for
/// the execute.
fn ended_with(prepare: impl FnOnce(&mut Memory), hooks: Vec<Hook>) -> (Desk, Ended<Outcome>) {
    let mut desk = desk();
    desk.memory(0, prepare);
    let (report, _) = desk.planned();
    desk.hooks = hooks;
    let ended = desk.execute(&report.digest);
    assert!(writes_on_the_bus(&desk.link).len() <= 1);
    assert_eq!(ended.failure, None);
    // Whatever happened, the record has its intent and the outcome of the gate.
    let kinds = kinds(&ended.record, End::Whole);
    assert!(kinds.contains(&"intent".to_owned()));
    assert_eq!(
        kinds
            .iter()
            .rev()
            .find(|kind| *kind != "shown")
            .map(String::as_str),
        Some("outcome")
    );
    (desk, ended)
}

#[test]
fn an_outcome_that_says_what_the_unit_holds_leaves_the_vehicle_free() {
    let pending = |memory: &mut Memory| {
        memory.clear_pending_at = (1..=12).map(|n| Duration::from_secs(n * 4)).collect();
        memory.clear_answers_after = Duration::from_secs(52);
    };
    type Case = (
        &'static str,
        Box<dyn FnOnce(&mut Memory)>,
        fn(&Outcome) -> bool,
    );
    let cases: [Case; 6] = [
        ("cleared", Box::new(|_| {}), |outcome| {
            *outcome == Outcome::Verified
        }),
        (
            "refused",
            Box::new(|memory| memory.on_clear = OnClear::Refuses(0x31)),
            |outcome| {
                matches!(
                    outcome,
                    Outcome::Rejected {
                        nrc: 0x31,
                        read_back: ReadBack::Unchanged,
                        ..
                    }
                )
            },
        ),
        (
            "confirmed and kept",
            Box::new(|memory| memory.on_clear = OnClear::ConfirmsAndKeeps),
            |outcome| {
                *outcome
                    == Outcome::Mismatch {
                        read_back: ReadBack::Unchanged,
                    }
            },
        ),
        (
            "cleared in silence",
            Box::new(|memory| memory.on_clear = OnClear::ClearsInSilence),
            |outcome| {
                matches!(
                    outcome,
                    Outcome::Unknown {
                        read_back: ReadBack::AsExpected,
                        ..
                    }
                )
            },
        ),
        (
            "ignored",
            Box::new(|memory| memory.on_clear = OnClear::Ignores),
            |outcome| {
                matches!(
                    outcome,
                    Outcome::Unknown {
                        read_back: ReadBack::Unchanged,
                        ..
                    }
                )
            },
        ),
        (
            "pending past the limit, then cleared",
            Box::new(pending),
            |outcome| {
                matches!(
                    outcome,
                    Outcome::Unknown {
                        read_back: ReadBack::AsExpected,
                        ..
                    }
                )
            },
        ),
    ];
    for (case, prepare, expected) in cases {
        let (mut desk, ended) = ended_with(prepare, Vec::new());
        assert!(expected(&ended.end), "{case}: {:?}", ended.end);
        let of = started(&ended.record).unwrap();
        assert!(of.intent && of.outcome, "{case}");
        assert_eq!(desk.unresolved(), None, "{case}");
        // The next dry run is not held up by the write.
        match desk.dry_run().end {
            DryRun::Refused(refusal) => assert_ne!(refusal.rule, Rule::Unresolved, "{case}"),
            DryRun::Planned { .. } => {}
        }
    }
}

#[test]
fn a_read_back_that_fails_blocks_the_vehicle_until_resolve_has_read_it() {
    // After the write is on record, the unit stops answering the read of its codes:
    // its fault memory is put aside.
    let aside = Rc::new(RefCell::new(None));
    let put_aside = aside.clone();
    let hooks: Vec<Hook> = vec![(
        "write",
        0,
        Box::new(move |sim: &mut Sim| {
            *put_aside.borrow_mut() = sim.bus.as_mut().unwrap()[0].memory.take();
        }),
    )];
    let (mut desk, ended) = ended_with(|_| {}, hooks);
    assert!(matches!(
        ended.end,
        Outcome::Unknown {
            read_back: ReadBack::Unreadable(_),
            ..
        }
    ));
    // The store finds the write without an outcome and names its record.
    assert_eq!(desk.unresolved(), Some(ended.record.display().to_string()));
    let of = started(&ended.record).unwrap();
    assert!(of.intent && !of.outcome);
    assert_eq!(dry_run_refused(&desk.dry_run()), Rule::Unresolved);
    // A resolve that cannot read either lifts nothing.
    let (found, lifted) = desk.resolve(&ended.record);
    assert!(matches!(found, ReadBack::Unreadable(_)), "{found:?}");
    assert!(!lifted);
    assert!(desk.unresolved().is_some());
    // The unit answers again: resolve reads it cleared, and the vehicle is free.
    desk.link.0.borrow_mut().bus.as_mut().unwrap()[0].memory = aside.borrow_mut().take();
    let (found, lifted) = desk.resolve(&ended.record);
    assert_eq!(found, ReadBack::AsExpected);
    assert!(lifted);
    assert_eq!(desk.unresolved(), None);
    assert_ne!(dry_run_refused(&desk.dry_run()), Rule::Unresolved);
    assert_eq!(writes_on_the_bus(&desk.link).len(), 1);
}

#[test]
fn a_unit_still_at_work_blocks_the_vehicle_until_resolve_reads_it_later() {
    // At work on the clear for 90 s, "response pending" every four seconds: read back
    // unchanged after the limit, which is not an outcome.
    let (mut desk, ended) = ended_with(
        |memory| {
            memory.clear_pending_at = (1..=22).map(|n| Duration::from_secs(n * 4)).collect();
            memory.clear_answers_after = Duration::from_secs(90);
        },
        Vec::new(),
    );
    assert!(matches!(
        ended.end,
        Outcome::Unknown {
            read_back: ReadBack::UnchangedTooSoon,
            ..
        }
    ));
    assert_eq!(desk.memory(0, |memory| memory.cleared), 0);
    assert_eq!(desk.unresolved(), Some(ended.record.display().to_string()));
    assert_eq!(dry_run_refused(&desk.dry_run()), Rule::Unresolved);
    // Once the unit is done, resolve reads it cleared, and that is the outcome.
    desk.adapter.stay_idle_for(Duration::from_secs(30)).unwrap();
    let (found, lifted) = desk.resolve(&ended.record);
    assert_eq!(found, ReadBack::AsExpected);
    assert!(lifted);
    assert_eq!(desk.memory(0, |memory| memory.cleared), 1);
    assert_eq!(desk.unresolved(), None);
    assert_eq!(writes_on_the_bus(&desk.link).len(), 1);
}

// ---- a record cut short

/// Keeps the lines of the log in `record` up to the first of `kind`, that one
/// included, and then `torn`, a line that has no end.
fn cut_after(record: &Path, kind: &str, torn: &str) {
    let log = record.join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let mut kept = String::new();
    for line in text.lines() {
        kept.push_str(line);
        kept.push('\n');
        if line.contains(&format!("\"kind\":\"{kind}\"")) {
            break;
        }
    }
    kept.push_str(torn);
    std::fs::write(&log, kept).unwrap();
}

#[test]
fn a_log_cut_back_or_torn_after_its_intent_blocks_the_vehicle_until_resolve() {
    for (case, kind, torn) in [
        ("cut back to its intent", "intent", ""),
        ("cut back to its write", "write", ""),
        (
            "torn in the outcome",
            "read-back",
            "{\"n\":99,\"kind\":\"outc",
        ),
        ("cut back to its confirmation", "confirmed", ""),
    ] {
        let mut desk = desk();
        let (report, _) = desk.planned();
        let ended = desk.execute(&report.digest);
        assert_eq!(ended.end, Outcome::Verified, "{case}");
        assert_eq!(desk.unresolved(), None, "{case}");
        cut_after(&ended.record, kind, torn);
        // A whole log is wanted of a dry run, and the record of an execute is read
        // with its torn line taken as not there.
        if !torn.is_empty() {
            assert!(read_log(&ended.record.join("log.jsonl"), End::Whole).is_err());
        }
        assert!(read_log(&ended.record.join("log.jsonl"), End::MayBeTorn).is_ok());
        // The mark of the digest has no outcome to go with it any more.
        assert_eq!(
            desk.unresolved(),
            Some(ended.record.display().to_string()),
            "{case}"
        );
        assert_eq!(dry_run_refused(&desk.dry_run()), Rule::Unresolved, "{case}");
        let of = started(&ended.record).unwrap();
        assert_eq!(of.digest, report.digest, "{case}");
        assert!(!of.outcome, "{case}");
        // Resolve reads what the unit holds and lifts the block, without a write.
        let (found, lifted) = desk.resolve(&ended.record);
        assert_eq!(found, ReadBack::AsExpected, "{case}");
        assert!(lifted, "{case}");
        assert_eq!(desk.unresolved(), None, "{case}");
        assert_eq!(writes_on_the_bus(&desk.link).len(), 1, "{case}");
    }
}

#[test]
fn an_intent_whose_mark_was_removed_blocks_the_vehicle_by_itself() {
    let mut desk = desk();
    let (report, _) = desk.planned();
    let ended = desk.execute(&report.digest);
    assert_eq!(ended.end, Outcome::Verified);
    // The log cut back to its intent, and the mark of the digest removed by hand: the
    // intent alone is what is left of the write.
    cut_after(&ended.record, "intent", "");
    std::fs::remove_file(desk.vehicle().join("used").join(report.digest.to_string())).unwrap();
    assert_eq!(desk.unresolved(), Some(ended.record.display().to_string()));
    assert_eq!(dry_run_refused(&desk.dry_run()), Rule::Unresolved);
    let (found, lifted) = desk.resolve(&ended.record);
    assert_eq!(found, ReadBack::AsExpected);
    assert!(lifted);
    assert_eq!(desk.unresolved(), None);
    assert_eq!(writes_on_the_bus(&desk.link).len(), 1);
}

#[test]
fn a_log_changed_in_its_middle_is_not_read_as_a_record() {
    let mut desk = desk();
    let (report, dry_run) = desk.planned();
    let log = dry_run.join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(
        &log,
        text.replacen("\"kind\":\"listen\"", "\"kind\":\"lusten\"", 1),
    )
    .unwrap();
    // The dry run is no longer found for its digest, so nothing is executed with it.
    assert_eq!(refused(&desk.execute(&report.digest).end), Rule::NoDryRun);
    assert_eq!(writes_on_the_bus(&desk.link), []);
}

// ---- the index

#[test]
fn an_index_entry_whose_directory_was_never_made_is_taken_up_by_the_next_run() {
    // What a run leaves when it put the vehicle in the index and stopped before it
    // made the vehicle's directory.
    let mut desk = desk();
    std::fs::create_dir_all(&desk.root).unwrap();
    let name = "vehicle-0123456789abcdef";
    std::fs::write(
        desk.root.join("index.json"),
        format!("{{\"vehicles\":{{\"{}\":\"{name}\"}}}}\n", vin()),
    )
    .unwrap();
    assert_eq!(desk.unresolved(), None);
    let (report, record) = desk.planned();
    // The record is in the directory the index names, and no second one was made.
    assert_eq!(record.parent(), Some(desk.root.join(name).as_path()));
    let vehicles: Vec<_> = std::fs::read_dir(&desk.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|entry| entry.starts_with("vehicle-"))
        .collect();
    assert_eq!(vehicles, [name]);
    assert_eq!(desk.execute(&report.digest).end, Outcome::Verified);
    assert_eq!(desk.unresolved(), None);
}
