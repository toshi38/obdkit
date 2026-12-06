//! The `obdkit` command-line tool: read-only vehicle diagnostics with an OBDLink adapter.
//!
//! The binary only hands its arguments to [`run`]. Everything else is here:
//!
//! - [`args`]: the command line.
//! - [`commands`]: each command, from its arguments to a [`report::Report`].
//! - [`reader`]: reading the values a definitions file describes.
//! - [`report`]: printing, as text or JSON.
//! - [`privacy`]: masking vehicle identification numbers and serial numbers.
//! - [`device`]: what the tool needs from an adapter.
//! - [`failure`]: what is said when a command does not succeed.
//!
//! The tool reaches a vehicle only through [`obdkit_diag::Transport`], which takes an
//! [`obdkit_stn::ReadRequest`] and nothing else. It has no command that writes.

pub mod args;
pub mod commands;
pub mod device;
pub mod failure;
pub mod privacy;
pub mod reader;
pub mod report;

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
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// Runs the tool: `args` are the arguments after the program name, `open` opens the
/// adapter on a serial device (`None`: find it) at a baud rate. Returns the exit code.
///
/// The arguments are parsed, a definitions file is loaded and every request that can be
/// built beforehand is built before `open` is called. Before the first request, the
/// protocol and the target are written to `stderr`.
pub fn run<D: Device>(
    args: impl IntoIterator<Item = OsString>,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    match attempt(args, open, stdout, stderr) {
        Ok(()) => 0,
        Err(failure) => {
            // Nothing more can be done if standard error is gone too.
            let _ = writeln!(stderr, "error: {}", failure.message);
            failure.exit_code()
        }
    }
}

fn attempt<D: Device>(
    args: impl IntoIterator<Item = OsString>,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), Failure> {
    let invocation: Invocation = args::parse(args)?;
    if invocation.command == Command::Help {
        return writeln!(stdout, "{}", args::USAGE).map_err(output);
    }
    let privacy = Privacy::new(invocation.show_identifiers);
    let mut printed = false;
    let outcome = execute(&invocation, open, &privacy, stdout, stderr, &mut printed);
    // Also after a failure: its message may have been masked, or a report printed.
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
    outcome
}

fn output(error: std::io::Error) -> Failure {
    Failure::new(Kind::Output, format!("output: {error}"))
}

/// Runs the command of `invocation`. `printed` is set once the report is written.
fn execute<D: Device>(
    invocation: &Invocation,
    open: impl FnOnce(Option<&str>, u32, &Privacy) -> Result<D, Failure>,
    privacy: &Privacy,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    printed: &mut bool,
) -> Result<(), Failure> {
    let definitions = match &invocation.command {
        Command::Values { file, .. } => Some(load(file)?),
        _ => None,
    };
    let job = Job::prepare(
        &invocation.command,
        invocation.protocol,
        definitions.as_ref(),
    )?;
    let bus = invocation.protocol.map(|protocol| Bus {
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
            let mut device = open(invocation.port.as_deref(), invocation.baud, privacy)?;
            if let Some(bus) = bus {
                for line in job.announcement(bus.protocol) {
                    writeln!(stderr, "obdkit: {line}").map_err(output)?;
                }
                let driver = |error: obdkit_stn::Error| Failure::driver(&error, privacy);
                device.set_protocol(bus.protocol).map_err(driver)?;
                if let Some(timeout) = bus.timeout_ms {
                    device.set_response_timeout(timeout).map_err(driver)?;
                }
            }
            job.run(&mut device, bus, privacy)?
        }
    };

    let text = if invocation.json {
        let mut text = serde_json::to_string_pretty(&report.json(privacy))
            .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))?;
        text.push('\n');
        text
    } else {
        report.text(privacy)
    };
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

/// Reads and checks a definitions file.
fn load(file: &str) -> Result<Definitions, Failure> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| Failure::input(format!("{file}: {error}")))?;
    // The error may quote the file, whose text is printed with its control characters
    // escaped.
    Definitions::from_json(&text)
        .map_err(|error| Failure::input(format!("{file}: {}", report::escaped(&error.to_string()))))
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
