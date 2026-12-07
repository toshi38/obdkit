//! Talks to an OBDLink adapter: `info` prints what it is, `probe` sends one OBD request.

use obdkit_local::procedure::{Begun, Outcome as Recorded, Record, Step, Use};
use obdkit_stn::recording::scrub;
use obdkit_stn::{
    Adapter, CanId, CanTarget, Ended, Error, Framing, IdFilter, Listen, ListenLimits, Protocol,
    RawProtocol, RawSanction, ReadRequest, UnitReads,
};
use std::path::Path;
use std::process::{Command, ExitCode};

#[path = "../recording/scenarios.rs"]
mod scenarios;

use scenarios::{play, Scenario, ANSWERED_NOT_PROVEN, NOT_PROVEN, REFUSED};

const USAGE: &str =
    "usage: obdkit-adapter <info|probe|run SCENARIO> [--port DEVICE] [--baud RATE] [--record FILE]
       obdkit-adapter scrub RAW FIXTURE [--never-publish LIST]

  info    print the adapter's identity, supply voltage and selected protocol
  probe   ask for supported OBD PIDs (service 01, PID 00) on 500 kbps CAN
  run     go through a fixed sequence of calls and print how each one ended:
            info, probe  the same as the actions of those names
            probe-29bit  the probe on 500 kbps CAN with 29-bit identifiers
            unit         one request to the control unit at 7E0, then close the protocol
            unit-29bit   the same to the control unit at 18DA10F1
            timing       the probe with a longer response timeout and adaptive timing off
            reset        select a protocol, initialise again, ask what is selected
            listen       listen on 500 kbps raw CAN without transmitting for one second,
                         then the probe
            raw-session  enter a raw CAN session, which listens for traffic first, and
                         leave it without sending anything, then the probe
  scrub   make a fixture that can be published out of the raw recording RAW

  Each call is printed with how it ended. The exit status is 1 if any call failed.

  Every scenario but info and reset is held against the record of
  docs/first-vehicle.md in local/procedure (`obdkit procedure` shows it). With the
  adapter on a vehicle, as far as the record knows, only probe, run unit, run listen
  and run raw-session run, each with --record and only after the steps before it;
  when one ends as its step must, the step is put on record, and a failure is a stop
  that blocks every command until a person resets the record.

  --port    serial device (default: the only /dev/cu.usbserial-* device)
  --baud    baud rate the adapter is set to (default 115200)
  --record  write every byte sent and received to FILE, which must not exist yet and
            must end in .raw.rec. The file holds the adapter's serial number and
            whatever a vehicle sends: keep it under local/. Inside a git work tree it
            must be a place git ignores, or nothing is opened.
  --never-publish
            add every value the scrubber replaced to LIST, one per line, for the
            pre-commit hook (local/never-publish.txt). LIST must be ignored by git too.

  Errors never show what follows `usbserial-` in a device name: on macOS that is the
  adapter's serial number. Nor do they show what the adapter printed: they say how many
  lines and characters were withheld. --record keeps every byte.";

/// What a build with the cargo feature `bench` prints on every run, ahead of anything
/// else: that it is one, and what it can do that the tool otherwise cannot.
#[cfg(feature = "bench")]
const BENCH_NOTICE: &str =
    "obdkit-adapter: THIS IS A BUILD FOR THE BENCH (cargo feature `bench`). Never use it on a vehicle.
  It has one scenario more than the tool otherwise has:
    run raw-session-quiet  enter a raw CAN session WITHOUT hearing the bus first and
                           TRANSMIT one raw frame, then the probe. For an adapter with
                           nothing on its OBD plug: it is refused unless the adapter
                           reads less than 1.0 V there.
";

/// What a raw recording's file name must end in. `.gitignore` ignores it.
const RAW_SUFFIX: &str = ".raw.rec";

#[derive(Debug, PartialEq)]
enum Action {
    Play(Scenario),
    Scrub {
        raw: String,
        fixture: String,
        never_publish: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
struct Options {
    action: Action,
    port: Option<String>,
    baud: u32,
    record: Option<String>,
}

fn main() -> ExitCode {
    #[cfg(feature = "bench")]
    eprintln!("{BENCH_NOTICE}");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // Nothing is opened, and so nothing is sent to any device, until the arguments parse.
    match parse(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {}", masked(&message));
            ExitCode::FAILURE
        }
    }
}

/// `text` with whatever follows `usbserial-` replaced by `XXXX`.
fn masked(text: &str) -> String {
    const MARK: &str = "usbserial-";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(MARK) {
        out.push_str(&rest[..at + MARK.len()]);
        rest = &rest[at + MARK.len()..];
        let name = rest
            .find(|character: char| !character.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        if name > 0 {
            out.push_str("XXXX");
        }
        rest = &rest[name..];
    }
    out.push_str(rest);
    out
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut args = args.iter();
    let scenario = |name: Option<&String>| match name.map(String::as_str) {
        Some(name) => {
            Scenario::named(name).ok_or_else(|| format!("unknown scenario `{name}`\n{USAGE}"))
        }
        None => Err(format!("run needs a scenario\n{USAGE}")),
    };
    let action = match args.next().map(String::as_str) {
        Some("info") => Action::Play(Scenario::Info),
        Some("probe") => Action::Play(Scenario::Probe),
        Some("run") => Action::Play(scenario(args.next())?),
        Some("scrub") => match (args.next(), args.next()) {
            (Some(raw), Some(fixture)) => Action::Scrub {
                raw: raw.clone(),
                fixture: fixture.clone(),
                never_publish: None,
            },
            _ => return Err(format!("scrub needs two files\n{USAGE}")),
        },
        Some(other) => return Err(format!("unknown action `{other}`\n{USAGE}")),
        None => return Err(USAGE.into()),
    };
    let mut options = Options {
        action,
        port: None,
        baud: 115_200,
        record: None,
    };
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match (&mut options.action, flag.as_str()) {
            (Action::Scrub { never_publish, .. }, "--never-publish") if never_publish.is_none() => {
                *never_publish = Some(value.clone())
            }
            (Action::Scrub { .. }, _) => {
                return Err(format!(
                    "scrub takes two files and --never-publish, nothing else\n{USAGE}"
                ))
            }
            (_, "--port") => options.port = Some(value.clone()),
            (_, "--baud") => {
                options.baud = match value.parse() {
                    Ok(baud) if baud > 0 => baud,
                    _ => return Err(format!("bad baud rate `{value}`")),
                }
            }
            (_, "--record") => {
                if !value.ends_with(RAW_SUFFIX) || value.ends_with(&format!("/{RAW_SUFFIX}")) {
                    return Err(format!(
                        "the name of a raw recording must end in {RAW_SUFFIX}: `{value}`"
                    ));
                }
                options.record = Some(value.clone())
            }
            _ => return Err(format!("unknown option `{flag}`\n{USAGE}")),
        }
    }
    Ok(options)
}

fn run(options: Options) -> Result<(), String> {
    let scenario = match &options.action {
        Action::Scrub {
            raw,
            fixture,
            never_publish,
        } => {
            if let Some(list) = never_publish {
                ignored_by_git(Path::new(list))?;
            }
            return scrub_file(
                Path::new(raw),
                Path::new(fixture),
                never_publish.as_deref().map(Path::new),
            );
        }
        Action::Play(scenario) => *scenario,
    };
    if let Some(file) = &options.record {
        ignored_by_git(Path::new(file))?;
        // Said here, before the record of the procedure is asked: a name that is taken
        // is a mistake in the arguments, and nothing has been sent.
        if std::fs::symlink_metadata(file).is_ok() {
            return Err(format!(
                "{file} is there already: a recording is a new file"
            ));
        }
    }
    let port = match options.port {
        Some(port) => port,
        None => find_port(Path::new("/dev"))?,
    };
    // Held against the record of the procedure before the adapter is opened.
    let held = procedure_use(scenario, options.record.is_some()).map(|what| (record(), what));
    let begun = match &held {
        Some((record, what)) => {
            let (begun, _) = record
                .begin(*what, &command_line(scenario))
                .map_err(|why| {
                    format!(
                        "refused: {why}. Nothing was opened and nothing was sent. `obdkit \
                         procedure` shows the record"
                    )
                })?;
            Some(begun)
        }
        None => None,
    };
    let end = |outcome: Recorded, answered: bool| {
        if let (Some((record, _)), Some(begun)) = (&held, &begun) {
            let said = match begun {
                // A bus answered while the record had the adapter on no vehicle.
                Begun::NoVehicle if answered => record.bus_answered(&command_line(scenario)),
                _ => record.end(begun, &outcome, "unknown"),
            };
            match said {
                Ok(said) if said.is_empty() => {}
                Ok(said) => eprintln!("procedure: {said}"),
                Err(why) => eprintln!(
                    "procedure: the record could not be written: {why}. Until a person has \
                     looked and reset it with `obdkit procedure-reset`, the record may \
                     refuse every command"
                ),
            }
        }
    };
    let opened = match &options.record {
        Some(file) => Adapter::open_recording(&port, options.baud, Path::new(file)),
        None => Adapter::open(&port, options.baud),
    };
    let mut adapter = match opened {
        Ok(adapter) => adapter,
        Err(error) => {
            let message = format!("{port}: {error}");
            end(Recorded::Failed(masked(&message)), false);
            return Err(message);
        }
    };
    let (mut calls, mut failed) = (0, 0);
    let mut lines = Vec::new();
    play(&mut adapter, scenario, &mut |what, result| {
        calls += 1;
        let (line, stops) = outcome(what, &result);
        println!("{line}");
        if stops {
            failed += 1;
            if result.is_ok() {
                eprintln!("error: {line}");
            }
        }
        lines.push((line, stops));
    });
    end(ended(scenario, &lines), answered(&lines));
    match failed {
        0 => Ok(()),
        _ => Err(format!(
            "{failed} of {calls} calls failed or did not end as docs/first-vehicle.md \
             requires. On a vehicle this stops the procedure."
        )),
    }
}

/// The record of `docs/first-vehicle.md`, in the `local/` of the main checkout of the
/// repository this tool was built from, which `obdkit` keeps as well.
fn record() -> Record {
    Record::of_checkout(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

/// The scenario as the record has it.
fn command_line(scenario: Scenario) -> String {
    let name = Scenario::ALL
        .iter()
        .find(|(_, known)| *known == scenario)
        .map_or("?", |(name, _)| *name);
    format!("obdkit-adapter run {name} --record")
}

/// What a scenario is for the record of the procedure: the four that are steps, when
/// they make a recording as the procedure has them do, and every other that uses a
/// bus, which runs only with the adapter on no vehicle. `None` for the two that send
/// nothing on a bus: `info` and `reset`.
fn procedure_use(scenario: Scenario, recorded: bool) -> Option<Use> {
    let step = match scenario {
        Scenario::Info | Scenario::Reset => return None,
        Scenario::Probe => Step::Probe,
        Scenario::Unit => Step::Unit,
        Scenario::Listen => Step::ListenRecorded,
        Scenario::RawSession => Step::RawSession,
        _ => return Some(Use::NotOnAVehicle),
    };
    Some(match recorded {
        true => Use::Step(step),
        false => Use::NotOnAVehicle,
    })
}

/// How a scenario ended, for the record: a line that stops the procedure is a stop,
/// and the step is shown when every line ended as `docs/first-vehicle.md` says, the
/// request afterwards with `framing proven`.
fn ended(scenario: Scenario, lines: &[(String, bool)]) -> Recorded {
    if let Some((line, _)) = lines.iter().find(|(_, stops)| *stops) {
        return Recorded::Failed(line.clone());
    }
    let ends = |start: &str, end: &str| {
        lines
            .iter()
            .any(|(line, _)| line.starts_with(start) && line.ends_with(end))
    };
    let proven = ends("request 01 00 to ", "; framing proven");
    let shown = proven
        && match scenario {
            Scenario::Listen => lines.iter().any(|(line, _)| {
                line.starts_with("listen on ")
                    && (line.ends_with("ended by the frame limit")
                        || line.ends_with("ended by the time limit"))
            }),
            Scenario::RawSession => ends(
                "enter and leave a raw session",
                ": the bus was heard, and nothing was sent",
            ),
            _ => true,
        };
    match shown {
        true => Recorded::Shown { vin: None },
        false => Recorded::NotShown("the scenario did not end as its step must".into()),
    }
}

/// Whether something on a bus answered in the scenario: a control unit answered a
/// request, a listen heard a frame, or a raw session heard the bus.
fn answered(lines: &[(String, bool)]) -> bool {
    lines.iter().any(|(line, _)| {
        let Some((what, text)) = line.split_once(": ") else {
            return false;
        };
        (what.starts_with("request ")
            && !text.starts_with("error: ")
            && !text.starts_with("no answer"))
            || (what.starts_with("listen ")
                && !text.starts_with("0 frames")
                && !text.starts_with("error: "))
            || text == "the bus was heard, and nothing was sent"
    })
}

/// Whether `outcome`, the text of a call that ended without an error, is one that
/// stops the procedure of `docs/first-vehicle.md`: a raw session that was refused, or
/// a proving request that did not prove the framing.
fn stops_the_procedure(outcome: &str) -> bool {
    outcome.starts_with(REFUSED)
        || outcome.ends_with(NOT_PROVEN)
        || outcome.contains(ANSWERED_NOT_PROVEN)
}

/// The line printed for a call, and whether the call counts against the exit status:
/// an error, and an outcome that the procedure of `docs/first-vehicle.md` stops on
/// (a raw session that was refused, a proving request that did not prove the framing).
fn outcome(what: &str, result: &Result<String, obdkit_stn::Error>) -> (String, bool) {
    match result {
        Ok(text) => (format!("{what}: {text}"), stops_the_procedure(text)),
        Err(error) => (
            format!("{what}: error: {}", masked(&error.to_string())),
            true,
        ),
    }
}

/// Refuses a place for a file that holds what must not be published, unless git would
/// ignore it there or it is outside any git work tree. Fails if git cannot say.
fn ignored_by_git(file: &Path) -> Result<(), String> {
    let directory = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let name = file
        .file_name()
        .ok_or_else(|| format!("`{}` is not a file name", file.display()))?;
    let git = |args: &[&std::ffi::OsStr]| {
        Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .map_err(|error| {
                format!(
                    "cannot run git to check that {} is ignored: {error}",
                    file.display()
                )
            })
    };
    let inside = git(&["rev-parse".as_ref(), "--is-inside-work-tree".as_ref()])?;
    if !inside.status.success() {
        if directory.is_dir() {
            return Ok(());
        }
        return Err(format!("{} does not exist", directory.display()));
    }
    if String::from_utf8_lossy(&inside.stdout).trim() != "true" {
        return Ok(());
    }
    let ignored = git(&["check-ignore".as_ref(), "-q".as_ref(), "--".as_ref(), name])?;
    match ignored.status.code() {
        Some(0) => Ok(()),
        Some(1) => Err(format!(
            "{} is inside a git work tree and git does not ignore it; put it under local/",
            file.display()
        )),
        _ => Err(format!(
            "git could not say whether {} is ignored: {}",
            file.display(),
            String::from_utf8_lossy(&ignored.stderr).trim()
        )),
    }
}

/// Scrubs the recording in `raw` into `fixture`, or leaves `fixture` unwritten. Adds
/// what was replaced to `never_publish`, if given, before the fixture is written.
fn scrub_file(raw: &Path, fixture: &Path, never_publish: Option<&Path>) -> Result<(), String> {
    let recording = std::fs::read_to_string(raw)
        .map_err(|error| format!("cannot read {}: {error}", raw.display()))?;
    let scrubbed = scrub(&recording).map_err(|refused| format!("{}: {refused}", raw.display()))?;
    if let Some(list) = never_publish {
        let added = add_to_list(list, &scrubbed.secrets)?;
        println!("{}: {added} added", list.display());
    }
    std::fs::write(fixture, &scrubbed.text)
        .map_err(|error| format!("cannot write {}: {error}", fixture.display()))?;
    for line in &scrubbed.replaced {
        println!("replaced: {line}");
    }
    println!(
        "{}: {} replaced",
        fixture.display(),
        match scrubbed.replaced.len() {
            1 => "1 value".to_string(),
            count => format!("{count} values"),
        }
    );
    Ok(())
}

/// Adds each of `values` that is not in the list at `path` yet as a line of its own,
/// making the list if there is none. Returns how many were added.
fn add_to_list(path: &Path, values: &[String]) -> Result<usize, String> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let mut text = existing.clone();
    let mut added = 0;
    for value in values {
        let value = value.trim();
        if value.is_empty() || text.lines().any(|line| line.trim() == value) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(value);
        text.push('\n');
        added += 1;
    }
    if text != existing {
        std::fs::write(path, text)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(added)
}

/// The only `cu.usbserial-*` device in `directory`, if there is exactly one.
fn find_port(directory: &Path) -> Result<String, String> {
    let mut found: Vec<String> = std::fs::read_dir(directory)
        .map_err(|error| format!("cannot list {}: {error}", directory.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("cu.usbserial-"))
        .map(|name| directory.join(name).display().to_string())
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("no cu.usbserial-* device found; plug the adapter in or pass --port".into()),
        _ => Err(format!(
            "several serial devices found, pass --port: {}",
            found.join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn parses_actions_and_options() {
        assert_eq!(
            parse(&args(&["info"])).unwrap(),
            Options {
                action: Action::Play(Scenario::Info),
                port: None,
                baud: 115_200,
                record: None
            }
        );
        assert_eq!(
            parse(&args(&["probe", "--baud", "500000", "--port", "/dev/x"])).unwrap(),
            Options {
                action: Action::Play(Scenario::Probe),
                port: Some("/dev/x".into()),
                baud: 500_000,
                record: None
            }
        );
        assert_eq!(
            parse(&args(&[
                "run",
                "unit-29bit",
                "--record",
                "local/captures/x.raw.rec"
            ]))
            .unwrap(),
            Options {
                action: Action::Play(Scenario::Unit29Bit),
                port: None,
                baud: 115_200,
                record: Some("local/captures/x.raw.rec".into())
            }
        );
        for (name, scenario) in Scenario::ALL.iter().copied() {
            assert_eq!(
                parse(&args(&["run", name])).unwrap().action,
                Action::Play(scenario)
            );
        }
        assert_eq!(
            parse(&args(&["scrub", "raw.rec", "fixture.rec"]))
                .unwrap()
                .action,
            Action::Scrub {
                raw: "raw.rec".into(),
                fixture: "fixture.rec".into(),
                never_publish: None,
            }
        );
        assert_eq!(
            parse(&args(&[
                "scrub",
                "raw.rec",
                "fixture.rec",
                "--never-publish",
                "local/never-publish.txt"
            ]))
            .unwrap()
            .action,
            Action::Scrub {
                raw: "raw.rec".into(),
                fixture: "fixture.rec".into(),
                never_publish: Some("local/never-publish.txt".into()),
            }
        );
    }

    #[test]
    fn refuses_bad_arguments() {
        for bad in [
            &[][..],
            &["flash"],
            &["--port", "/dev/x"],
            &["info", "--port"],
            &["info", "--baud", "fast"],
            &["info", "--baud", "0"],
            &["info", "--speed", "9600"],
            &["info", "extra"],
            &["info", "--record"],
            &["info", "--never-publish", "list.txt"],
            &["run"],
            &["run", "flash"],
            &["run", "--port", "/dev/x"],
            &["scrub"],
            &["scrub", "raw.rec"],
            &["scrub", "raw.rec", "fixture.rec", "more"],
            &["scrub", "raw.rec", "fixture.rec", "--port", "/dev/x"],
            &["scrub", "raw.rec", "fixture.rec", "--record", "x.raw.rec"],
            &[
                "scrub",
                "raw.rec",
                "fixture.rec",
                "--never-publish",
                "a",
                "--never-publish",
                "b",
            ],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_raw_recording_must_be_named_as_one() {
        for name in [
            "x.rec",
            "x.raw",
            "x.raw.rec.txt",
            "local/captures/info.rec",
            "local/captures/.raw.rec",
        ] {
            let message = parse(&args(&["info", "--record", name])).unwrap_err();
            assert!(
                message.contains("must end in .raw.rec"),
                "{name}: {message}"
            );
        }
        assert!(parse(&args(&["info", "--record", "a.raw.rec"])).is_ok());
    }

    /// A new empty directory for a test.
    fn scratch(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("obdkit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn git(directory: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn a_raw_recording_is_only_made_where_git_ignores_it() {
        let directory = scratch("ignored");
        // Outside any work tree.
        assert!(ignored_by_git(&directory.join("x.raw.rec")).is_ok());
        assert!(ignored_by_git(&directory.join("missing/x.raw.rec"))
            .unwrap_err()
            .contains("does not exist"));
        // Inside one, only where it is ignored.
        git(&directory, &["init", "-q"]);
        let message = ignored_by_git(&directory.join("x.raw.rec")).unwrap_err();
        assert!(message.contains("git does not ignore it"), "{message}");
        std::fs::create_dir_all(directory.join("local/captures")).unwrap();
        std::fs::write(directory.join(".gitignore"), "/local/\n").unwrap();
        assert!(ignored_by_git(&directory.join("local/captures/x.raw.rec")).is_ok());
        assert!(ignored_by_git(&directory.join("x.raw.rec")).is_err());
        std::fs::write(directory.join(".gitignore"), "*.raw.rec\n").unwrap();
        assert!(ignored_by_git(&directory.join("x.raw.rec")).is_ok());
        assert!(ignored_by_git(&directory.join("never-publish.txt")).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn this_repository_ignores_raw_recordings_and_the_list() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for file in [
            "crates/obdkit-stn/tests/fixtures/x.raw.rec",
            "x.raw.rec",
            "local/never-publish.txt",
        ] {
            let output = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["check-ignore", "-q", "--no-index", "--", file])
                .output()
                .unwrap();
            assert!(output.status.success(), "{file} is not ignored");
        }
    }

    #[test]
    fn errors_never_show_the_serial_number_in_a_device_name() {
        assert_eq!(
            masked("/dev/cu.usbserial-AB12CD34: No such file"),
            "/dev/cu.usbserial-XXXX: No such file"
        );
        assert_eq!(
            masked("several: /dev/cu.usbserial-A, /dev/cu.usbserial-B9"),
            "several: /dev/cu.usbserial-XXXX, /dev/cu.usbserial-XXXX"
        );
        assert_eq!(masked("usbserial-"), "usbserial-");
        assert_eq!(masked("/dev/ttyUSB0: busy"), "/dev/ttyUSB0: busy");
    }

    #[test]
    fn replaced_values_are_added_to_the_list_once() {
        let directory = scratch("list");
        let list = directory.join("never-publish.txt");
        let values = ["ABC123".to_string(), "  ".to_string(), "DEF456".to_string()];
        assert_eq!(add_to_list(&list, &values).unwrap(), 2);
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "ABC123\nDEF456\n");
        assert_eq!(add_to_list(&list, &values).unwrap(), 0);
        std::fs::write(&list, "# kept\nABC123").unwrap();
        assert_eq!(add_to_list(&list, &values).unwrap(), 1);
        assert_eq!(
            std::fs::read_to_string(&list).unwrap(),
            "# kept\nABC123\nDEF456\n"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn finds_the_port_only_when_there_is_exactly_one() {
        let directory =
            std::env::temp_dir().join(format!("obdkit-find-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        assert!(find_port(&directory)
            .unwrap_err()
            .contains("no cu.usbserial"));

        std::fs::write(directory.join("cu.Bluetooth-Incoming-Port"), b"").unwrap();
        std::fs::write(directory.join("tty.usbserial-A"), b"").unwrap();
        std::fs::write(directory.join("cu.usbserial-A"), b"").unwrap();
        assert_eq!(
            find_port(&directory).unwrap(),
            directory.join("cu.usbserial-A").display().to_string()
        );

        std::fs::write(directory.join("cu.usbserial-B"), b"").unwrap();
        let several = find_port(&directory).unwrap_err();
        assert!(several.contains("cu.usbserial-A") && several.contains("cu.usbserial-B"));
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(find_port(&directory).unwrap_err().contains("cannot list"));
    }

    #[test]
    fn only_a_build_for_the_bench_has_the_scenario_that_transmits_and_it_says_so_first() {
        let transmits = "raw-session-quiet";
        let listed = Scenario::ALL.iter().any(|(name, _)| *name == transmits);
        assert_eq!(listed, cfg!(feature = "bench"));
        assert!(!USAGE.contains(transmits));
        #[cfg(feature = "bench")]
        {
            assert!(BENCH_NOTICE.contains("BUILD FOR THE BENCH"));
            assert!(BENCH_NOTICE.contains(transmits) && BENCH_NOTICE.contains("TRANSMIT"));
            assert!(BENCH_NOTICE.contains("less than 1.0 V"));
        }
        // The notice is the first thing `main` does, before the arguments are looked at.
        let source = include_str!("obdkit-adapter.rs");
        let start = source.find("fn main() -> ExitCode {").unwrap();
        let body = source[start..].lines().nth(1).unwrap().trim().to_owned()
            + source[start..].lines().nth(2).unwrap().trim();
        assert_eq!(
            body,
            "#[cfg(feature = \"bench\")]eprintln!(\"{BENCH_NOTICE}\");"
        );
    }

    /// The skill that tells an agent how to drive the tools (`.claude/skills/obdkit`)
    /// runs this program only in ways it has.
    #[test]
    fn every_line_of_the_skill_that_runs_this_tool_parses() {
        const START: &str = "cargo run -q --bin obdkit-adapter -- ";
        let mut scenarios = Vec::new();
        for text in [
            include_str!("../../../../.claude/skills/obdkit/SKILL.md"),
            include_str!("../../../../.claude/skills/obdkit/COMMANDS.md"),
        ] {
            let mut inside = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with("```") {
                    inside = !inside;
                    continue;
                }
                let Some(arguments) = line.strip_prefix(START).filter(|_| inside) else {
                    continue;
                };
                let words: Vec<&str> = arguments.split_whitespace().collect();
                let options =
                    parse(&args(&words)).unwrap_or_else(|error| panic!("`{line}`: {error}"));
                // The skill reads and records. It never scrubs, and a recording it
                // names is a raw one under local/captures/.
                let Action::Play(scenario) = options.action else {
                    panic!("`{line}` is not a scenario");
                };
                if let Some(record) = &options.record {
                    assert!(record.starts_with("local/captures/"), "`{line}`");
                }
                scenarios.push(scenario);
            }
        }
        // The four it runs, and not `info`, which prints the serial number in full.
        let allowed = [
            Scenario::Probe,
            Scenario::Unit,
            Scenario::Listen,
            Scenario::RawSession,
        ];
        for expected in allowed {
            assert!(scenarios.contains(&expected), "{expected:?}");
        }
        assert!(scenarios.iter().all(|scenario| allowed.contains(scenario)));
    }

    #[test]
    fn the_lines_the_skill_waits_for_are_the_ones_the_scenarios_print() {
        let skill = include_str!("../../../../.claude/skills/obdkit/SKILL.md");
        let scenarios = include_str!("../recording/scenarios.rs");
        for phrase in [
            "framing proven",
            "the bus was heard, and nothing was sent",
            "ended by the {}",
            "frame limit",
            "time limit",
        ] {
            assert!(scenarios.contains(phrase), "{phrase}");
        }
        for phrase in [
            "`framing proven`",
            "`the bus was heard, and nothing was sent`",
            "`ended by the frame limit`",
            "`by the time limit`",
            &format!("`no answer; {NOT_PROVEN}`"),
            &format!("`{ANSWERED_NOT_PROVEN}`"),
            &format!("`{}`", REFUSED.trim_end_matches(": ")),
        ] {
            assert!(skill.contains(phrase), "the skill does not say {phrase}");
        }
    }

    #[test]
    fn the_four_steps_are_held_against_the_record_and_every_other_scenario_runs_on_no_vehicle() {
        for (name, scenario) in Scenario::ALL.iter().copied() {
            let expected = match name {
                "info" | "reset" => None,
                "probe" => Some(Use::Step(Step::Probe)),
                "unit" => Some(Use::Step(Step::Unit)),
                "listen" => Some(Use::Step(Step::ListenRecorded)),
                "raw-session" => Some(Use::Step(Step::RawSession)),
                _ => Some(Use::NotOnAVehicle),
            };
            assert_eq!(procedure_use(scenario, true), expected, "{name}");
            // Without a recording no scenario is a step.
            let unrecorded = expected.map(|_| Use::NotOnAVehicle);
            assert_eq!(procedure_use(scenario, false), unrecorded, "{name}");
        }
        assert_eq!(
            command_line(Scenario::Unit),
            "obdkit-adapter run unit --record"
        );
        // The record is the one `obdkit` keeps.
        assert!(record().root().ends_with("local/procedure"));
    }

    #[test]
    fn a_step_is_shown_by_the_lines_of_its_step_and_a_line_that_stops_is_a_stop() {
        let line = |text: &str| {
            (
                text.to_string(),
                stops_the_procedure(text.split_once(": ").unwrap().1),
            )
        };
        let proven = line("request 01 00 to everyone: 7E8: 41 00 BE 3F A8 13; framing proven");
        let selected = line("select 500 kbps CAN: done");
        assert_eq!(
            ended(Scenario::Probe, &[selected.clone(), proven.clone()]),
            Recorded::Shown { vin: None }
        );
        let unproven = line("request 01 00 to everyone: no answer; framing not proven");
        assert!(matches!(
            ended(Scenario::Probe, &[selected.clone(), unproven]),
            Recorded::Failed(why) if why.contains("framing not proven")
        ));
        let heard = line("listen on 500 kbps raw CAN with 29-bit identifiers for one second: 3 frames, ended by the time limit");
        assert_eq!(
            ended(Scenario::Listen, &[selected.clone(), heard, proven.clone()]),
            Recorded::Shown { vin: None }
        );
        // A listen whose request afterwards was not made shows nothing.
        let heard = line("listen on 500 kbps raw CAN with 29-bit identifiers for one second: 3 frames, ended by the frame limit");
        assert!(matches!(
            ended(Scenario::Listen, &[selected.clone(), heard]),
            Recorded::NotShown(_)
        ));
        let session = line("enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers: the bus was heard, and nothing was sent");
        assert_eq!(
            ended(
                Scenario::RawSession,
                &[selected.clone(), session, proven.clone()]
            ),
            Recorded::Shown { vin: None }
        );
        let refused = line("enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers: refused: nothing was heard");
        assert!(matches!(
            ended(
                Scenario::RawSession,
                &[selected.clone(), refused, proven.clone()]
            ),
            Recorded::Failed(_)
        ));
        // An error of any call stops.
        let (failed, stops) = outcome("select 500 kbps CAN", &Err(obdkit_stn::Error::AdapterReset));
        assert!(matches!(
            ended(Scenario::Unit, &[(failed, stops), proven]),
            Recorded::Failed(_)
        ));
    }

    #[test]
    fn a_bus_answered_when_a_unit_answered_a_frame_was_heard_or_the_bus_was_heard() {
        let line = |text: &str| (text.to_string(), false);
        for (lines, expected) in [
            (vec![line("request 01 00 to everyone: error: CAN error on `STPX`")], false),
            (vec![line("request 01 00 to everyone: no answer; framing not proven")], false),
            (vec![line("request 01 00 to everyone: 7E8: 41 00 00; framing proven")], true),
            (vec![line("request 01 00 to one control unit: 7E8: 7F 01 11; framing proven")], true),
            (vec![line("listen on 500 kbps raw CAN with 29-bit identifiers for one second: 0 frames, ended by the time limit")], false),
            (vec![line("listen on 500 kbps raw CAN with 29-bit identifiers for one second: 2 frames, ended by the time limit")], true),
            (vec![line("enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers: refused: nothing was heard")], false),
            (vec![line("enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers: the bus was heard, and nothing was sent")], true),
            (vec![line("select 500 kbps CAN: done")], false),
        ] {
            assert_eq!(answered(&lines), expected, "{lines:?}");
        }
    }

    #[test]
    fn an_outcome_the_procedure_stops_on_counts_against_the_exit_status() {
        let ok = |text: &str| outcome("request 01 00 to everyone", &Ok(text.to_string()));
        for (text, stops) in [
            ("7E8: 41 00 BE 3F A8 13; framing proven", false),
            (
                "7E8: 41 00 BE 3F A8 13, 7E9: 41 00 80 00 00 01; framing proven",
                false,
            ),
            ("the bus was heard, and nothing was sent", false),
            ("12 frames, ended by the time limit", false),
            ("OK", false),
            ("no answer; framing not proven", true),
            (
                "7E8: 7F 00 11; framing NOT proven: no answer is a response to service 01 PID 00",
                true,
            ),
            ("refused: nothing was heard on the bus", true),
        ] {
            let (line, counted) = ok(text);
            assert_eq!(line, format!("request 01 00 to everyone: {text}"));
            assert_eq!(counted, stops, "{text}");
        }
        let (line, counted) = outcome("select 500 kbps CAN", &Err(obdkit_stn::Error::AdapterReset));
        assert!(line.starts_with("select 500 kbps CAN: error: "), "{line}");
        assert!(counted);
    }
}
