//! The record of the procedure on disk: every step's place in the order, what a stop,
//! a reset, another adapter and another firmware do, and the file rules.

use super::*;
use std::io::Write as _;
use std::time::UNIX_EPOCH;

const VIN: &str = "ZZZFAKEFAKEFAKEZZ";
const OTHER_VIN: &str = "ZZZFAKEFAKEOTHERZ";
const COMMIT: &str = "0000000000000000000000000000000000000000";

/// A record of its own under the system's temporary directory, outside any work tree.
fn scratch(name: &str) -> (PathBuf, Record) {
    let directory = std::env::temp_dir().join(format!(
        "obdkit-procedure-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let record = Record::at(&directory.join(DIRECTORY));
    (directory, record)
}

fn adapter() -> AdapterId {
    AdapterId {
        id: "sha256:aaaa".into(),
        firmware: "STN2232 v5.13.1 [2026.07.08]".into(),
    }
}

fn off(record: &Record, adapter: &AdapterId) {
    record
        .reading(
            &Reading::NothingOnThePlug {
                adapter: adapter.clone(),
                volts: 0.0,
            },
            COMMIT,
        )
        .unwrap();
}

fn on(record: &Record, adapter: &AdapterId) -> String {
    record
        .reading(
            &Reading::OnAVehicle {
                adapter: adapter.clone(),
                volts: 12.6,
            },
            COMMIT,
        )
        .unwrap()
}

/// Runs `what` as `command` and ends it with `outcome`.
fn run(record: &Record, what: Use, outcome: Outcome) -> Result<String, String> {
    let (begun, _) = record.begin(what, "command")?;
    Ok(record.end(&begun, &outcome, COMMIT).unwrap())
}

fn shown(vin: Option<&str>) -> Outcome {
    Outcome::Shown {
        vin: vin.map(str::to_owned),
    }
}

fn step(record: &Record, step: Step) -> Result<String, String> {
    let vin = (step == Step::Info).then_some(VIN);
    run(record, Use::Step(step), shown(vin))
}

fn ids(steps: &[Step]) -> Vec<&'static str> {
    steps.iter().map(|step| step.id()).collect()
}

fn shown_ids(record: &Record) -> Vec<&'static str> {
    record
        .status()
        .unwrap()
        .shown
        .iter()
        .map(|shown| shown.step.id())
        .collect()
}

/// A connection with the steps up to `last` shown, in order.
fn up_to(record: &Record, last: Step) {
    off(record, &adapter());
    on(record, &adapter());
    for next in Step::ALL.into_iter().skip(1) {
        step(record, next).unwrap();
        if next == last {
            return;
        }
    }
}

fn vehicle_directories(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(VEHICLE_PREFIX)
        })
        .collect();
    found.sort();
    found
}

fn lines(path: &Path) -> Vec<Json> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn nothing_runs_until_the_adapter_has_been_read() {
    let (directory, record) = scratch("unknown");
    let status = record.status().unwrap();
    assert_eq!(status.place, Place::Unknown);
    assert!(status.blocked.is_none());
    for what in [
        Use::Step(Step::Probe),
        Use::Step(Step::Pids),
        Use::Reads,
        Use::Write,
        Use::NotOnAVehicle,
    ] {
        let refused = record.begin(what, "x").unwrap_err();
        assert!(
            refused.contains("does not know where the adapter is"),
            "{refused}"
        );
        assert!(refused.contains("obdkit adapter"), "{refused}");
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn on_no_vehicle_everything_runs_and_nothing_is_recorded() {
    let (directory, record) = scratch("bench");
    off(&record, &adapter());
    let before = std::fs::read(newest(&record.root.join(ADAPTER)).unwrap().unwrap().1).unwrap();
    for what in [
        Use::NotOnAVehicle,
        Use::Step(Step::RawRead),
        Use::Write,
        Use::AfterTheRawRead,
    ] {
        let (begun, _) = record.begin(what, "x").unwrap();
        assert!(matches!(begun, Begun::NoVehicle));
        assert_eq!(
            record
                .end(&begun, &Outcome::Failed("x".into()), COMMIT)
                .unwrap(),
            ""
        );
    }
    let after = std::fs::read(newest(&record.root.join(ADAPTER)).unwrap().unwrap().1).unwrap();
    assert_eq!(before, after);
    assert!(record.status().unwrap().blocked.is_none());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn step_1_starts_a_connection_only_after_a_reading_with_nothing_on_the_plug() {
    let (directory, record) = scratch("step-1");
    // Plugged in with no reading before it: not step 1.
    let said = on(&record, &adapter());
    assert!(said.contains("step 1 is not shown"), "{said}");
    assert_eq!(record.status().unwrap().place, Place::Unknown);
    // Another adapter's reading with nothing on the plug does not count either.
    let other = AdapterId {
        id: "sha256:bbbb".into(),
        ..adapter()
    };
    off(&record, &other);
    assert!(on(&record, &adapter()).contains("another adapter"));
    assert_eq!(record.status().unwrap().place, Place::Unknown);
    // Nor one of another firmware.
    let older = AdapterId {
        firmware: "STN2232 v5.10.3".into(),
        ..adapter()
    };
    off(&record, &older);
    assert!(on(&record, &adapter()).contains("another firmware"));
    off(&record, &adapter());
    assert!(on(&record, &adapter()).contains("step 1 shown"));
    let status = record.status().unwrap();
    assert!(matches!(status.place, Place::Vehicle { vin: None, .. }));
    assert_eq!(ids(&status.next()), ["2"]);
    assert_eq!(shown_ids(&record), ["1"]);
    // Again in the same connection: a repeat.
    assert!(on(&record, &adapter()).contains("again"));
    assert_eq!(shown_ids(&record), ["1", "1"]);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn each_step_is_refused_until_the_ones_before_it_are_shown_and_recorded_when_it_is() {
    let (directory, record) = scratch("order");
    off(&record, &adapter());
    on(&record, &adapter());
    for (at, next) in Step::ALL.into_iter().enumerate().skip(1) {
        // Every later step is refused, and says which step is missing. Step 5a does
        // not need 4b.
        for later in Step::ALL.into_iter().skip(at + 1) {
            if later == Step::RawSession && next == Step::ListenNamed {
                continue;
            }
            let refused = record.begin(Use::Step(later), "later").unwrap_err();
            assert!(refused.contains("has not been shown"), "{refused}");
            let first_missing = record.status().unwrap().missing(Use::Step(later))[0];
            assert!(
                refused.contains(&format!("after step {} of", first_missing.id())),
                "{refused}"
            );
        }
        let said = step(&record, next).unwrap();
        assert!(said.contains(next.id()), "{said}");
    }
    assert_eq!(
        shown_ids(&record),
        ["1", "2", "3-pids", "3-info", "3-codes", "3-data", "3-unit", "4a", "4b", "5a", "5b"]
    );
    assert!(record.status().unwrap().next().is_empty());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn what_comes_after_the_procedure_needs_the_steps_the_design_gives_it() {
    for (what, last_missing, enough) in [
        (Use::Reads, Step::Data, Step::Unit),
        (Use::Write, Step::Unit, Step::ListenRecorded),
        (Use::MoreListens, Step::ListenRecorded, Step::ListenNamed),
        (Use::AfterTheRawRead, Step::RawSession, Step::RawRead),
    ] {
        let (directory, record) = scratch("after");
        up_to(&record, last_missing);
        assert!(record.begin(what, "x").is_err(), "{what:?}");
        up_to_more(&record, last_missing, enough);
        let (begun, _) = record.begin(what, "x").unwrap();
        assert_eq!(begun.vin(), Some(VIN));
        record.end(&begun, &shown(None), COMMIT).unwrap();
        std::fs::remove_dir_all(&directory).unwrap();
    }
    // A write does not need step 4b or step 5: the procedure ends with step 4 for a
    // vehicle with no framing on raw CAN.
    let (directory, record) = scratch("write");
    up_to(&record, Step::ListenRecorded);
    assert!(record.begin(Use::Write, "x").is_ok());
    std::fs::remove_dir_all(&directory).unwrap();
}

/// Shows the steps after `from` up to `to`, in order, skipping 4b on the way to step 5.
fn up_to_more(record: &Record, from: Step, to: Step) {
    let start = Step::ALL.iter().position(|step| *step == from).unwrap() + 1;
    for next in Step::ALL.into_iter().skip(start) {
        if record.status().unwrap().missing(Use::Step(next)).is_empty() {
            step(record, next).unwrap();
        }
        if next == to {
            return;
        }
    }
}

#[test]
fn steps_1_and_2_are_carried_to_the_vehicle_once_its_number_is_read() {
    let (directory, record) = scratch("carried");
    up_to(&record, Step::Pids);
    assert!(vehicle_directories(&record.root).is_empty());
    // Nothing after obd-info runs before a vehicle is known.
    assert!(record.begin(Use::Step(Step::Codes), "x").is_err());
    let said = step(&record, Step::Info).unwrap();
    assert!(said.contains("ends in FAKEZZ"), "{said}");
    assert!(said.contains("1, 2, 3-pids"), "{said}");
    let vehicles = vehicle_directories(&record.root);
    assert_eq!(vehicles.len(), 1);
    // The directory's name is random and says nothing of the vehicle.
    let name = vehicles[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(is_vehicle_name(&name), "{name}");
    assert!(!name.contains("ZZZ") && !name.to_lowercase().contains("fake"));
    let carried = lines(&vehicles[0].join(log_name(1)));
    let steps: Vec<&str> = carried
        .iter()
        .map(|line| line["step"].as_str().unwrap())
        .collect();
    assert_eq!(steps, ["1", "2", "3-pids", "3-info"]);
    for line in &carried {
        assert_eq!(line["outcome"], "shown");
        assert_eq!(line["adapter"], "sha256:aaaa");
        assert_eq!(line["firmware"], "STN2232 v5.13.1 [2026.07.08]");
    }
    let index: Json =
        serde_json::from_slice(&std::fs::read(record.root.join(INDEX)).unwrap()).unwrap();
    assert_eq!(index["vehicles"][VIN], json!(name));
    assert_eq!(record.status().unwrap().vin(), Some(VIN));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn obd_info_without_a_number_shows_nothing_and_ties_nothing() {
    let (directory, record) = scratch("no-vin");
    up_to(&record, Step::Pids);
    let said = run(&record, Use::Step(Step::Info), shown(None)).unwrap();
    assert!(
        said.contains("not shown") && said.contains("not known"),
        "{said}"
    );
    let status = record.status().unwrap();
    assert_eq!(status.vin(), None);
    assert!(status.blocked.is_none());
    assert!(record.begin(Use::Step(Step::Codes), "x").is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_vehicle_keeps_its_steps_for_this_adapter_and_firmware_and_no_other() {
    let (directory, record) = scratch("adapters");
    up_to(&record, Step::ListenRecorded);
    // The adapter is unplugged and plugged in again: a new connection, which reads the
    // number again and then has the steps the vehicle has with it.
    off(&record, &adapter());
    assert!(record
        .begin(Use::Step(Step::Codes), "x")
        .is_ok_and(|(begun, _)| matches!(begun, Begun::NoVehicle)));
    on(&record, &adapter());
    step(&record, Step::Probe).unwrap();
    step(&record, Step::Pids).unwrap();
    step(&record, Step::Info).unwrap();
    run(&record, Use::Write, shown(None)).unwrap();
    // Another adapter, and the same adapter with other firmware, start over on it.
    for other in [
        AdapterId {
            id: "sha256:bbbb".into(),
            ..adapter()
        },
        AdapterId {
            firmware: "STN2232 v5.20.0".into(),
            ..adapter()
        },
    ] {
        off(&record, &other);
        on(&record, &other);
        run_with(&record, Step::Probe);
        run_with(&record, Step::Pids);
        run_with(&record, Step::Info);
        let status = record.status().unwrap();
        assert_eq!(status.vin(), Some(VIN));
        assert_eq!(
            status
                .shown
                .iter()
                .map(|shown| shown.step.id())
                .collect::<Vec<_>>(),
            ["1", "2", "3-pids", "3-info"]
        );
        let refused = record.begin(Use::Write, "x").unwrap_err();
        assert!(refused.contains("step 3-codes"), "{refused}");
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

fn run_with(record: &Record, next: Step) {
    step(record, next).unwrap();
}

#[test]
fn a_stop_blocks_everything_until_a_reset_and_the_reset_starts_from_step_1() {
    let (directory, record) = scratch("stop");
    up_to(&record, Step::Data);
    let said = run(
        &record,
        Use::Step(Step::Unit),
        Outcome::Failed("CAN error".into()),
    )
    .unwrap();
    assert!(
        said.contains("stopped the procedure") && said.contains(RESET_COMMAND),
        "{said}"
    );
    let status = record.status().unwrap();
    assert!(status
        .blocked
        .as_deref()
        .unwrap()
        .contains("step 3-unit stopped"));
    // Everything is refused, the step that stopped and the ones before it as well.
    for what in [
        Use::Step(Step::Unit),
        Use::Step(Step::Probe),
        Use::Reads,
        Use::NotOnAVehicle,
    ] {
        let refused = record.begin(what, "x").unwrap_err();
        assert!(
            refused.contains("has a stop") && refused.contains(RESET_COMMAND),
            "{refused}"
        );
    }
    // A new reading changes nothing: not with nothing on the plug, not plugged in.
    off(&record, &adapter());
    assert!(on(&record, &adapter()).contains("changes nothing"));
    assert!(record.begin(Use::NotOnAVehicle, "x").is_err());
    // The vehicle's log has the stop as well.
    let vehicle = &vehicle_directories(&record.root)[0];
    let last = lines(&vehicle.join(log_name(1))).pop().unwrap();
    assert_eq!(last["outcome"], "failed");
    assert_eq!(last["step"], "3-unit");

    assert_eq!(record.reset_target().unwrap().as_deref(), Some(VIN));
    let said = record.reset("test").unwrap();
    assert!(said.contains("ends in FAKEZZ"), "{said}");
    // The old logs are as they were, and new ones start with the reset.
    assert!(vehicle.join(log_name(1)).exists());
    assert_eq!(lines(&vehicle.join(log_name(2)))[0]["event"], "reset");
    assert_eq!(
        lines(&record.root.join(ADAPTER).join(log_name(2)))[0]["event"],
        "reset"
    );
    let status = record.status().unwrap();
    assert!(status.blocked.is_none());
    assert_eq!(status.place, Place::Unknown);
    // From step 1, and the vehicle's earlier steps no longer count.
    up_to(&record, Step::Info);
    assert_eq!(shown_ids(&record), ["1", "2", "3-pids", "3-info"]);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_finding_is_not_a_stop_and_shows_nothing() {
    let (directory, record) = scratch("finding");
    up_to(&record, Step::Codes);
    let said = run(
        &record,
        Use::Step(Step::Data),
        Outcome::NotShown("no control unit answered".into()),
    )
    .unwrap();
    assert!(said.contains("step 3-data is not shown"), "{said}");
    let status = record.status().unwrap();
    assert!(status.blocked.is_none());
    assert_eq!(ids(&status.next()), ["3-data"]);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_command_with_no_end_on_record_blocks() {
    let (directory, record) = scratch("killed");
    up_to(&record, Step::ListenRecorded);
    let (begun, _) = record
        .begin(Use::Step(Step::ListenNamed), "obdkit listen")
        .unwrap();
    // While it runs it holds its lock: it is running, not a stop, and another command
    // is refused as one while it runs.
    let status = record.status().unwrap();
    assert_eq!(status.running.as_deref(), Some("obdkit listen"));
    assert!(status.blocked.is_none());
    let refused = record.begin(Use::Step(Step::ListenNamed), "x").unwrap_err();
    assert!(refused.contains("another command is running"), "{refused}");
    assert!(!refused.contains("stop"), "{refused}");
    // The command was killed: its lock is let go, and there is no end.
    drop(begun);
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(
        blocked.contains("`obdkit listen` started") && blocked.contains("not on record"),
        "{blocked}"
    );
    assert!(record.begin(Use::Step(Step::ListenNamed), "x").is_err());
    record.reset("test").unwrap();
    assert!(record.status().unwrap().blocked.is_none());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn another_vehicle_number_in_the_same_connection_is_a_stop() {
    let (directory, record) = scratch("moved");
    up_to(&record, Step::Codes);
    let said = run(&record, Use::Step(Step::Info), shown(Some(OTHER_VIN))).unwrap();
    assert!(said.contains("another vehicle"), "{said}");
    assert!(record.status().unwrap().blocked.is_some());
    // The same number again is a repeat of the step.
    record.reset("test").unwrap();
    up_to(&record, Step::Codes);
    assert!(step(&record, Step::Info).unwrap().contains("3-info shown"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_reading_that_stops_or_fails_on_a_vehicle_blocks() {
    let (directory, record) = scratch("reading-stops");
    // Failing with the place unknown says nothing more.
    let said = record
        .reading(
            &Reading::Failed {
                why: "no port".into(),
            },
            COMMIT,
        )
        .unwrap();
    assert!(said.contains("does not know"), "{said}");
    assert!(record.status().unwrap().blocked.is_none());
    // On a vehicle it stops.
    up_to(&record, Step::Info);
    record
        .reading(
            &Reading::Failed {
                why: "timeout".into(),
            },
            COMMIT,
        )
        .unwrap();
    assert!(record
        .status()
        .unwrap()
        .blocked
        .unwrap()
        .contains("timeout"));
    record.reset("test").unwrap();
    // A reading outside the limits stops wherever the adapter is.
    let said = record
        .reading(
            &Reading::Stops {
                why: "11.6 V, under 12.0 V".into(),
            },
            COMMIT,
        )
        .unwrap();
    assert!(said.contains("step 1 stopped"), "{said}");
    assert!(record.status().unwrap().blocked.unwrap().contains("11.6 V"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_command_that_is_no_step_runs_only_on_no_vehicle() {
    let (directory, record) = scratch("no-step");
    up_to(&record, Step::RawRead);
    let refused = record
        .begin(Use::NotOnAVehicle, "obdkit-adapter run timing")
        .unwrap_err();
    assert!(
        refused.contains("no step of docs/first-vehicle.md"),
        "{refused}"
    );
    off(&record, &adapter());
    assert!(record.begin(Use::NotOnAVehicle, "x").is_ok());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_torn_last_line_blocks_and_nothing_is_appended_to_it() {
    let (directory, record) = scratch("torn");
    up_to(&record, Step::Info);
    let log = record.root.join(ADAPTER).join(log_name(1));
    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    file.write_all(br#"{"event":"ended","outcome":"fai"#)
        .unwrap();
    drop(file);
    let before = std::fs::read(&log).unwrap();
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(blocked.contains("never finished"), "{blocked}");
    assert!(record.begin(Use::Step(Step::Codes), "x").is_err());
    assert!(record
        .reading(
            &Reading::NothingOnThePlug {
                adapter: adapter(),
                volts: 0.0
            },
            COMMIT
        )
        .unwrap_err()
        .contains("never finished"));
    assert_eq!(std::fs::read(&log).unwrap(), before);
    // A reset starts a new log and leaves the torn one as it is.
    record.reset("test").unwrap();
    assert_eq!(std::fs::read(&log).unwrap(), before);
    assert!(record.status().unwrap().blocked.is_none());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_torn_last_line_of_the_vehicle_blocks_it() {
    let (directory, record) = scratch("torn-vehicle");
    up_to(&record, Step::Info);
    let vehicle = &vehicle_directories(&record.root)[0];
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(vehicle.join(log_name(1)))
        .unwrap();
    file.write_all(b"{\"event\":\"step\"").unwrap();
    drop(file);
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(
        blocked.contains("vehicle's log") && blocked.contains("never finished"),
        "{blocked}"
    );
    assert!(record.begin(Use::Step(Step::Codes), "x").is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_line_that_is_not_the_tools_is_a_stop() {
    let (directory, record) = scratch("damaged");
    off(&record, &adapter());
    let log = record.root.join(ADAPTER).join(log_name(1));
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.insert_str(0, "not json\n");
    std::fs::write(&log, text).unwrap();
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(blocked.contains("line 1 is not a line"), "{blocked}");
    assert!(record.begin(Use::NotOnAVehicle, "x").is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

/// A record on a vehicle with a stop, on whose log `change` is then made by hand.
fn changed_by_hand(name: &str, change: impl FnOnce(&mut Vec<String>)) -> (PathBuf, Record) {
    let (directory, record) = scratch(name);
    up_to(&record, Step::Codes);
    run(
        &record,
        Use::Step(Step::Data),
        Outcome::Failed("CAN error".into()),
    )
    .unwrap();
    assert!(record.status().unwrap().blocked.is_some());
    let log = record.root.join(ADAPTER).join(log_name(1));
    let mut lines: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    change(&mut lines);
    std::fs::write(&log, lines.join("\n") + "\n").unwrap();
    (directory, record)
}

#[test]
fn the_chain_shows_a_line_added_one_taken_out_and_one_changed_by_hand() {
    // A reset written in by hand, as `echo >>` would.
    let (directory, record) = changed_by_hand("forged", |lines| {
        lines.push(r#"{"event":"reset","time":"x"}"#.into())
    });
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(blocked.contains("changed by hand"), "{blocked}");
    assert!(record.begin(Use::Step(Step::Data), "x").is_err());
    std::fs::remove_dir_all(&directory).unwrap();
    // The stop taken out of the middle: the line after it does not hold its digest.
    let (directory, record) = changed_by_hand("deleted", |lines| {
        let stop = lines
            .iter()
            .position(|line| line.contains(r#""outcome":"failed""#))
            .unwrap();
        lines.remove(stop);
        // A line after it, as a later reading would have added.
        lines.push(lines[stop - 1].clone());
    });
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(blocked.contains("changed by hand"), "{blocked}");
    std::fs::remove_dir_all(&directory).unwrap();
    // A line in the middle changed, as `sed` would.
    let (directory, record) = changed_by_hand("edited", |lines| {
        lines[1] = lines[1].replace("\"place\":\"vehicle\"", "\"place\":\"none\"");
    });
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(blocked.contains("changed by hand"), "{blocked}");
    // Nothing is added to it, and a reset starts a log beside it.
    assert!(record
        .reading(
            &Reading::NothingOnThePlug {
                adapter: adapter(),
                volts: 0.0
            },
            COMMIT
        )
        .is_err());
    record.reset("test").unwrap();
    assert!(record.status().unwrap().blocked.is_none());
    std::fs::remove_dir_all(&directory).unwrap();
}

fn long_after() -> u64 {
    clock_ms() + NO_VEHICLE_FOR_MS + 1
}

#[test]
fn a_reading_with_nothing_on_the_plug_stands_for_ten_minutes() {
    let (directory, record) = scratch("expired");
    off(&record, &adapter());
    assert!(record.begin(Use::NotOnAVehicle, "x").is_ok());
    let later = Record::at(&record.root).with_clock(long_after);
    assert!(matches!(
        later.status().unwrap().place,
        Place::NoVehicle { expired: true, .. }
    ));
    let refused = later.begin(Use::NotOnAVehicle, "x").unwrap_err();
    assert!(refused.contains("older than 10 minutes"), "{refused}");
    // Not a stop: `obdkit adapter` reads again.
    assert!(later.status().unwrap().blocked.is_none());
    off(&later, &adapter());
    assert!(later.begin(Use::NotOnAVehicle, "x").is_ok());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_bus_that_answers_with_the_adapter_on_no_vehicle_is_a_stop() {
    let (directory, record) = scratch("answered");
    // With the place not known, or on a vehicle, nothing is recorded by it.
    assert_eq!(record.bus_answered("x").unwrap(), "");
    off(&record, &adapter());
    let said = record
        .bus_answered("obdkit obd-pids --protocol hs-can-500")
        .unwrap();
    assert!(said.contains("a bus answered"), "{said}");
    let blocked = record.status().unwrap().blocked.unwrap();
    assert!(
        blocked.contains("while the record had the adapter on no vehicle"),
        "{blocked}"
    );
    assert!(record.begin(Use::NotOnAVehicle, "x").is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn another_firmware_at_step_1_is_refused_and_is_no_stop() {
    let (directory, record) = scratch("firmware");
    off(&record, &adapter());
    let said = record
        .reading(
            &Reading::OtherFirmware {
                why: "the firmware is another".into(),
            },
            COMMIT,
        )
        .unwrap();
    assert!(
        said.contains("step 1 is refused") && said.contains("Nothing was sent"),
        "{said}"
    );
    let status = record.status().unwrap();
    assert!(status.blocked.is_none());
    assert_eq!(status.place, Place::Unknown);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_missing_index_with_a_vehicle_directory_is_refused() {
    let (directory, record) = scratch("index");
    up_to(&record, Step::Info);
    std::fs::remove_file(record.root.join(INDEX)).unwrap();
    let refused = record.status().unwrap_err();
    assert!(
        refused.contains("no index") && refused.contains("vehicle-"),
        "{refused}"
    );
    assert!(record.begin(Use::Step(Step::Codes), "x").is_err());
    // An index the tool did not write is refused too.
    std::fs::write(record.root.join(INDEX), r#"{"vehicles":{}}"#).unwrap();
    assert!(record.status().unwrap_err().contains("not the index"));
    std::fs::write(
        record.root.join(INDEX),
        format!(
            r#"{{"format":"{INDEX_FORMAT}","version":1,"vehicles":{{"{VIN}":"../elsewhere"}}}}"#
        ),
    )
    .unwrap();
    assert!(record.status().unwrap_err().contains("not the index"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[cfg(unix)]
#[test]
fn the_record_is_not_read_through_a_link() {
    use std::os::unix::fs::symlink;
    // The record's directory.
    let (directory, record) = scratch("links-root");
    std::fs::create_dir_all(directory.join("elsewhere")).unwrap();
    symlink(directory.join("elsewhere"), &record.root).unwrap();
    assert!(record.status().unwrap_err().contains("a link"));
    std::fs::remove_dir_all(&directory).unwrap();
    // The adapter's directory, and its log.
    let (directory, record) = scratch("links-adapter");
    off(&record, &adapter());
    let adapter_directory = record.root.join(ADAPTER);
    std::fs::rename(&adapter_directory, directory.join("moved")).unwrap();
    symlink(directory.join("moved"), &adapter_directory).unwrap();
    assert!(record.status().unwrap_err().contains("a link"));
    std::fs::remove_file(&adapter_directory).unwrap();
    std::fs::create_dir(&adapter_directory).unwrap();
    symlink(
        directory.join("moved").join(log_name(1)),
        adapter_directory.join(log_name(1)),
    )
    .unwrap();
    assert!(record.status().unwrap_err().contains("a link"));
    std::fs::remove_dir_all(&directory).unwrap();
    // A vehicle's directory.
    let (directory, record) = scratch("links-vehicle");
    up_to(&record, Step::Info);
    let vehicle = vehicle_directories(&record.root).remove(0);
    std::fs::rename(&vehicle, directory.join("moved")).unwrap();
    symlink(directory.join("moved"), &vehicle).unwrap();
    assert!(record.status().unwrap_err().contains("a link"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[cfg(unix)]
#[test]
fn the_files_are_the_owners_alone() {
    use std::os::unix::fs::PermissionsExt;
    let (directory, record) = scratch("modes");
    up_to(&record, Step::Info);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let vehicle = vehicle_directories(&record.root).remove(0);
    for made in [&record.root, &record.root.join(ADAPTER), &vehicle] {
        assert_eq!(mode(made), 0o700, "{}", made.display());
    }
    for file in [
        record.root.join(LOCK),
        record.root.join(INDEX),
        record.root.join(ADAPTER).join(log_name(1)),
        vehicle.join(log_name(1)),
    ] {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_record_is_never_made_where_git_tracks_it() {
    // This crate's own sources are tracked.
    let tracked = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(DIRECTORY);
    let record = Record::at(&tracked);
    assert!(record.status().is_err());
    assert!(record
        .reading(
            &Reading::NothingOnThePlug {
                adapter: adapter(),
                volts: 0.0
            },
            COMMIT
        )
        .is_err());
    assert!(record.reset("test").is_err());
    assert!(!tracked.exists());
}

#[test]
fn the_steps_are_the_procedure_s_in_its_order() {
    assert_eq!(
        Step::ALL.iter().map(|step| step.id()).collect::<Vec<_>>(),
        ["1", "2", "3-pids", "3-info", "3-codes", "3-data", "3-unit", "4a", "4b", "5a", "5b"]
    );
    for step in Step::ALL {
        assert_eq!(Step::from_id(step.id()), Some(step));
        // Each step needs every step before it in the order, but 4b, which step 5
        // does not need.
        let before: Vec<Step> = Step::ALL
            .into_iter()
            .take_while(|other| *other != step)
            .filter(|other| !(*other == Step::ListenNamed && late(step)))
            .collect();
        assert_eq!(step.before(), before, "{step:?}");
    }
    assert_eq!(Step::from_id("6"), None);
    assert_eq!(tail(VIN), "FAKEZZ");
    assert_eq!(tail("ABC"), "ABC");
}

/// Whether `step` is one of step 5.
fn late(step: Step) -> bool {
    matches!(step, Step::RawSession | Step::RawRead)
}
