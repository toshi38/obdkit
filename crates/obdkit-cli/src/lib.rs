//! The `obdkit` command-line tool: vehicle diagnostics with an OBDLink adapter. It
//! reads, and through the write gate it can clear the stored trouble codes of one
//! control unit.
//!
//! The binary only hands its arguments to [`run`]. Everything else is here:
//!
//! - [`args`]: the command line.
//! - [`commands`]: each command, from its arguments to a [`report::Report`].
//! - [`reader`]: reading the values a definitions file describes.
//! - [`listen`]: listening on a raw CAN preset, and the capture file.
//! - [`rawread`]: the sanctions file, and reads of a framing in a raw session.
//! - `rawanswer`: what the joined answer to such a read holds, by the layout public
//!   descriptions give, and nothing beyond it.
//! - `digest`: SHA-256, for the digest of a block that is printed with identifiers.
//! - [`report`]: printing, as text or JSON.
//! - [`privacy`]: masking vehicle identification numbers and serial numbers.
//! - [`device`]: what the tool needs from an adapter.
//! - [`failure`]: what is said when a command does not succeed.
//! - [`session`]: the session log, which every command appends to.
//! - [`watch`]: the operator page, which shows the session log as it is written.
//! - [`writes`]: the write commands, around the driver's write gate.
//! - [`procedure`]: the record of the first vehicle procedure, which every command that
//!   uses a bus is held against before the adapter is opened.
//! - [`store`]: the record store of the write gate, on disk, which is the driver's.
//! - [`vehicles`]: the list of vehicles that may be written to.
//!
//! The tool sends two things, both through the driver. A request goes through
//! [`obdkit_diag::Transport`], which takes an [`obdkit_stn::ReadRequest`] and nothing
//! else. A raw frame goes out in a raw session of `raw-read`, under a sanction made from
//! an entry of the sanctions file, and the driver sends only a frame that its framing
//! admits as a read and that sanction names. Listening sends nothing.
//!
//! One command can change a control unit: `write` with `--execute`, which runs the
//! driver's write gate (`docs/write-gate.md`). The tool hands the gate a record store,
//! a terminal and the computer's power state, and builds no request itself. An
//! execute needs a terminal, the operating system's authentication of the person
//! there, and a typed line. That keeps out piped input and a program that does not
//! hold the account's password. It does not keep out a program that makes itself a
//! terminal and has the password. Nothing of it has been sent to a vehicle or to a real
//! adapter.

pub mod args;
pub mod commands;
pub mod device;
mod digest;
pub mod failure;
pub mod listen;
pub mod privacy;
pub mod procedure;
mod rawanswer;
pub mod rawread;
pub mod reader;
pub mod report;
pub mod session;
/// The record store of the write gate, which the driver has.
pub use obdkit_stn::write::store;
pub mod vehicles;
pub mod watch;
pub mod writes;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

use args::{Command, Invocation};
use commands::{Bus, Job};
use device::{Device, PortError};
use failure::{Failure, Kind};
use obdkit_defs::Definitions;
use obdkit_stn::Adapter;
use privacy::Privacy;
use session::{Env, Session};
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// Runs the tool: `args` are the arguments after the program name, `env` is what it
/// takes from its surroundings, `open` opens the adapter on a serial device (`None`:
/// find it) at a baud rate. Returns the exit code.
///
/// The arguments are parsed, a definitions file is loaded and every request that can be
/// built beforehand is built before `open` is called. Before the first request, the
/// protocol and the target are written to `stderr`.
///
/// A command whose arguments parse is put in the session log from there on
/// ([`session`]). A log that cannot be written is said on `stderr` once and changes
/// nothing else.
pub fn run<D: Device>(
    args: impl IntoIterator<Item = OsString>,
    env: &Env,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    if obdkit_stn::BENCH {
        // Before anything else, on every run, as `obdkit-adapter` does.
        let _ = writeln!(stderr, "{BENCH_NOTICE}");
    }
    let mut stop = false;
    match attempt(args, env, open, stdout, stderr, &mut stop) {
        Ok(()) => 0,
        Err(failure) => {
            // The message can quote the arguments, a file and the adapter. Nothing more
            // can be done if standard error is gone too.
            let _ = writeln!(stderr, "error: {}", report::escaped_lines(&failure.message));
            if stop {
                let _ = writeln!(stderr, "{}", failure.stop_line());
            }
            failure.exit_code()
        }
    }
}

/// What the tool says first, on every run, when the driver it was built with has its
/// cargo feature for the bench. The tool asks the driver for nothing that the feature
/// adds, and a build with it is still not one for a vehicle.
pub const BENCH_NOTICE: &str = "obdkit: THIS IS A BUILD FOR THE BENCH: the driver was built \
    with its cargo feature `bench`. Never use it on a vehicle. Build the tool without \
    that feature.";

/// The last line of standard error when a command ended in a way that stops the
/// procedure of `docs/first-vehicle.md` ([`Failure::stops_the_procedure`]). Whoever
/// reads the output, a person or a program, has one line to look for, whatever a hint
/// in the error says.
pub const STOP: &str = "stop: on a vehicle this stops the procedure of \
    docs/first-vehicle.md. Nothing after it is tried, and the command is not run \
    again, with these settings or others.";

/// The last line of standard error when the answer to a write did not say what
/// happened, or the record of what was done could not be kept (exit 13 and 14). The
/// read back may still have said what the unit holds, and the line holds for both. A
/// write is not a step of the procedure of `docs/first-vehicle.md`: this line names
/// the write.
pub const WRITE_STOP: &str = "stop: the answer to this write, or its record, is not \
    whole. Nothing more is sent to the vehicle and no write is run again until a \
    person has read the report and the record, and, if the report says the write has \
    no outcome, `obdkit resolve` has read the control unit back.";

/// Runs the tool up to its error message. `stop` is set when the command failed in a
/// way that stops the procedure of `docs/first-vehicle.md`.
fn attempt<D: Device>(
    args: impl IntoIterator<Item = OsString>,
    env: &Env,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    stop: &mut bool,
) -> Result<(), Failure> {
    let args: Vec<OsString> = args.into_iter().collect();
    let invocation: Invocation = args::parse(args.iter().cloned())?;
    let place = session::place(&invocation.session_log, env);
    match invocation.command {
        Command::Help => return writeln!(stdout, "{}", args::USAGE).map_err(output),
        Command::Watch { port } => return watch::run(port, &place, stdout),
        _ => {}
    }
    let privacy = Privacy::new(invocation.show_identifiers);
    let session = Session::start(&place, invocation.show_identifiers);
    say_log_problem(&session, stderr);
    session.command_started(invocation.command.name(), &args);
    let mut printed = false;
    let mut keeper = procedure::Keeper::new(&invocation, env);
    let outcome = execute(
        &invocation,
        env,
        open,
        &privacy,
        &session,
        &mut keeper,
        stdout,
        stderr,
        &mut printed,
    );
    let outcome = notes(&privacy, printed, stderr).and(outcome);
    if let Err(failure) = &outcome {
        *stop = failure.stops_the_procedure(session.proving_read_unproven());
    }
    keeper.finish(&outcome, *stop, &session, stderr);
    match &outcome {
        Ok(()) => session.finished(0, None, false),
        Err(failure) => session.finished(failure.exit_code(), Some(failure), *stop),
    }
    say_log_problem(&session, stderr);
    outcome
}

/// Says on `stderr` that the session log is not written, if that has not been said.
/// Nothing more can be done if standard error is gone too.
fn say_log_problem(session: &Session, stderr: &mut dyn Write) {
    if let Some(problem) = session.take_problem() {
        let _ = writeln!(
            stderr,
            "note: no session log: {}. The command is not affected. --no-session-log \
             turns the log off.",
            report::escaped_lines(&problem)
        );
    }
}

/// The notes after a command about identifiers, also after a failure: its message may
/// have been masked, or a report printed.
fn notes(privacy: &Privacy, printed: bool, stderr: &mut dyn Write) -> Result<(), Failure> {
    if privacy.masked_anything() {
        writeln!(
            stderr,
            "note: identifiers are masked (VINs, serial numbers, and text in records that \
             may be one). --show-identifiers prints them in full."
        )
        .map_err(output)?;
    }
    if printed && privacy.shows_identifiers() {
        writeln!(
            stderr,
            "note: identifiers are printed in full. They are personal data: keep saved \
             output under local/, which git ignores."
        )
        .map_err(output)?;
    }
    Ok(())
}

fn output(error: std::io::Error) -> Failure {
    Failure::new(Kind::Output, format!("output: {error}"))
}

/// Runs the command of `invocation`. `printed` is set once the report is written.
#[allow(clippy::too_many_arguments)]
fn execute<D: Device>(
    invocation: &Invocation,
    env: &Env,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    privacy: &Privacy,
    session: &Session,
    keeper: &mut procedure::Keeper,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    printed: &mut bool,
) -> Result<(), Failure> {
    match &invocation.command {
        Command::Procedure => {
            procedure::show(invocation, env, session, stdout)?;
            *printed = true;
            return Ok(());
        }
        Command::ProcedureReset => return procedure::reset(env, session, stdout, stderr),
        _ => {}
    }
    let definitions = match &invocation.command {
        Command::Values { file, .. } => Some(load(file)?),
        _ => None,
    };
    let mut job = Job::prepare(
        &invocation.command,
        invocation.protocol,
        definitions.as_ref(),
        env,
    )?;
    // Held against the record of the procedure before anything is made or opened.
    keeper.begin(&mut job, session, stderr)?;
    // The capture of a listen is made before the adapter is opened: a listen whose
    // frames cannot be kept is not started.
    job.open_files()?;
    // A `resolve` runs on the protocol of its record.
    let protocol = match &job {
        Job::Write(plan) => Some(plan.protocol()),
        _ => invocation.protocol,
    };
    let bus = protocol.map(|protocol| Bus {
        protocol,
        timeout_ms: invocation.timeout_ms,
        interval: Duration::from_millis(invocation.interval_ms),
    });

    let mut report = match bus {
        Some(bus) if !job.needs_adapter() => {
            for line in job.announcement(bus.protocol) {
                writeln!(stderr, "obdkit: {line}").map_err(output)?;
            }
            job.run_without_adapter(bus.protocol)?
        }
        _ => {
            // A listen and a raw read take the signals of the process from here on, so
            // that being told to stop does not end them where they stand.
            if let (true, Some(note)) = (env.signals, job.interrupt_note()) {
                env.interrupt.arm(note).map_err(|why| {
                    Failure::input(format!(
                        "the command cannot be told to stop in order (signals: {why}), so \
                         it is not started. Nothing was opened."
                    ))
                })?;
            }
            let ready = (|| {
                let mut device =
                    session.device(open(invocation.port.as_deref(), invocation.baud, privacy)?);
                if let Some(bus) = bus {
                    let announcement = job.announcement(bus.protocol);
                    for line in &announcement {
                        writeln!(stderr, "obdkit: {line}").map_err(output)?;
                    }
                    let driver = |error: obdkit_stn::Error| Failure::driver(&error, privacy);
                    device.set_protocol(bus.protocol).map_err(driver)?;
                    if let Some(timeout) = bus.timeout_ms {
                        device.set_response_timeout(timeout).map_err(driver)?;
                    }
                    session.protocol_selected(bus.protocol, &announcement, bus.timeout_ms);
                }
                Ok(device)
            })();
            let mut device = match ready {
                Ok(device) => device,
                Err(failure) => {
                    job.failed_before_running(&failure);
                    return Err(failure);
                }
            };
            match (job, bus) {
                (Job::Write(plan), Some(bus)) => {
                    writes::run(plan, &mut device, bus, env, session, stderr)?
                }
                (job, bus) => {
                    job.run(&mut device, bus, privacy, session, &env.interrupt, stderr)?
                }
            }
        }
    };

    let text = if invocation.json {
        report::json_text(&report.json(privacy))
            .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))?
    } else {
        report.text(privacy)
    };
    session.report(&report);
    keeper.saw(&report);
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(output)?;
    *printed = true;

    let (failed, total) = report.failures();
    let unverified = report.unverified();
    if unverified > 0 {
        writeln!(
            stderr,
            "note: {unverified} of {total} values use an UNVERIFIED definition or control \
             unit: nobody has seen it hold on a vehicle."
        )
        .map_err(output)?;
    }
    if let Some(stopped) = report.stopped.take() {
        return Err(stopped);
    }
    if failed > 0 {
        return Err(Failure::new(
            Kind::Partial,
            format!("{failed} of {total} reads failed"),
        ));
    }
    Ok(())
}

/// The largest definitions file that is read, in bytes.
const MAX_DEFINITIONS_BYTES: u64 = 16 * 1024 * 1024;

/// Reads and checks a definitions file.
fn load(file: &str) -> Result<Definitions, Failure> {
    let text = read_file(Path::new(file), MAX_DEFINITIONS_BYTES)
        .map_err(|why| Failure::input(format!("{file}: {why}")))?;
    Definitions::from_json(&text).map_err(|error| Failure::input(format!("{file}: {error}")))
}

/// The text of the regular file at `path`, if it is at most `limit` bytes long.
///
/// Anything else is refused before it is opened: opening a serial device talks to what is
/// plugged into it, opening a named pipe waits for a writer, and a device such as
/// `/dev/zero` never ends.
pub(crate) fn read_file(path: &Path, limit: u64) -> Result<String, String> {
    use std::io::Read;
    let regular = |metadata: std::fs::Metadata| {
        if !metadata.is_file() {
            return Err("not a regular file".to_owned());
        }
        if metadata.len() > limit {
            return Err(format!(
                "{} bytes long, and a file of more than {limit} bytes is not read",
                metadata.len()
            ));
        }
        Ok(())
    };
    let io = |error: std::io::Error| error.to_string();
    regular(std::fs::metadata(path).map_err(io)?)?;
    let file = std::fs::File::open(path).map_err(io)?;
    // The path may name something else by now.
    regular(file.metadata().map_err(io)?)?;
    let mut text = String::new();
    // One byte more than the limit shows a file that grew after it was measured.
    let read = file.take(limit + 1).read_to_string(&mut text).map_err(io)?;
    if read as u64 > limit {
        return Err(format!("a file of more than {limit} bytes is not read"));
    }
    Ok(text)
}

/// Opens the adapter on `port`, or on the only `/dev/cu.usbserial-*` device.
pub fn open_adapter(port: Option<&str>, baud: u32, privacy: &Privacy) -> Result<Adapter, Failure> {
    let port = match port {
        Some(port) => port.to_owned(),
        None => device::find_port(Path::new("/dev")).map_err(|error| no_port(error, privacy))?,
    };
    Adapter::open(&port, baud).map_err(|error| {
        let failure = Failure::driver(&error, privacy);
        let kind = match error {
            obdkit_stn::Error::Io(_) => Kind::Port,
            _ => failure.kind,
        };
        Failure::new(
            kind,
            format!("{}: {}", privacy.port(&port), failure.message),
        )
    })
}

/// Why no serial device was chosen, in words.
fn no_port(error: PortError, privacy: &Privacy) -> Failure {
    Failure::new(
        Kind::Port,
        match error {
            PortError::Unreadable(why) => format!("cannot list the serial devices: {why}"),
            PortError::None => {
                "no cu.usbserial-* device found; plug the adapter in or pass --port".into()
            }
            PortError::Several(found) => format!(
                "several serial devices found, pass --port: {}",
                found
                    .iter()
                    .map(|path| privacy.port(path))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        },
    )
}

#[cfg(test)]
mod file_tests {
    use super::read_file;
    use std::path::Path;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("obdkit-cli-{}-{name}", std::process::id()))
    }

    #[test]
    fn a_regular_file_within_the_limit_is_read() {
        let path = temp("read-file");
        std::fs::write(&path, "0123456789").unwrap();
        assert_eq!(read_file(&path, 10).as_deref(), Ok("0123456789"));
        let too_long = read_file(&path, 9).unwrap_err();
        assert!(too_long.contains("10 bytes long"), "{too_long}");
        assert!(too_long.contains("more than 9 bytes"), "{too_long}");
        std::fs::remove_file(&path).unwrap();
        assert!(read_file(&path, 10).is_err());
    }

    #[test]
    fn what_is_not_a_regular_file_is_refused_without_being_opened() {
        // A device that never ends, one that is always empty, and a directory. None of
        // them is a serial device: the check is the same and is made before opening.
        for path in ["/dev/zero", "/dev/null", "/dev"] {
            assert_eq!(
                read_file(Path::new(path), 1024).unwrap_err(),
                "not a regular file",
                "{path}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_device_is_refused_like_the_device() {
        let link = temp("link-to-zero");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        assert_eq!(read_file(&link, 1024).unwrap_err(), "not a regular file");
        std::fs::remove_file(&link).unwrap();
    }
}
