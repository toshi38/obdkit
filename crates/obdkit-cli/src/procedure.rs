//! The record of the first vehicle procedure (`docs/first-vehicle.md`) as the tool
//! keeps it: which command is which step, when a step was shown, and the check before
//! a command is opened. The record itself, its files and its rules are
//! [`obdkit_local::procedure`], which `obdkit-adapter` keeps it with as well.
//!
//! - `adapter` puts on record what it read: nothing on the adapter's plug, or a
//!   vehicle's supply within the limits of step 1 with the firmware the procedure is
//!   for, or a stop.
//! - Every other command that uses a bus is held against the record before anything is
//!   opened, and refused when a step before it has not been shown on the vehicle. On a
//!   vehicle its start and its end are put on record: a step whose success condition
//!   was met is shown, and a failure that stops the procedure blocks every command
//!   until a person resets the record.
//! - `procedure` shows the record. `procedure-reset` resets it, for a person at a
//!   terminal whom the operating system has authenticated.
//!
//! Nothing here asks the adapter anything: what is put on record comes from what a
//! command read in any case, so a command sends the same with the record as without it.

use crate::args::{Command, Invocation};
use crate::commands::Job;
use crate::device::protocol_name;
use crate::failure::{Failure, Kind};
use crate::report::{escaped, Body, InfoType, Report};
use crate::session::{Env, Session};
use crate::writes::Held;
use obdkit_local::procedure::{
    tail, AdapterId, Begun, Outcome, Place, Reading, Record, Status, Step, Use, RESET_COMMAND,
};
use obdkit_stn::{Identity, Protocol};
use serde_json::{json, Value as Json};
use std::io::Write;

/// The firmware that `docs/driver.md`, "Status", has measured, and the one the
/// procedure is for. Step 1 stops on another one.
pub const PROCEDURE_FIRMWARE: &str = "STN2232 v5.13.1 [2026.07.08]";

/// Under this many volts the adapter has nothing on its plug: with nothing there it
/// reads 0.0 V, and its own working range starts at 8 V.
pub const NOTHING_ON_THE_PLUG_BELOW: f64 = 1.0;

/// The record, as `docs/first-vehicle.md` names it.
pub const SHOWN_AS: &str = "local/procedure";

/// Why a reset is not taken when nobody is at a terminal.
pub const NOT_A_TERMINAL: &str = "standard input is not a terminal. The record of the \
    procedure is reset by a person at a terminal, after the operating system has \
    authenticated them. No option, no environment variable and no file stands in for \
    that. Run the command yourself in a terminal";

/// The record, in the `local/` of the main checkout of the repository this tool was
/// built from: for a worktree, the checkout whose git directory it shares, so that a
/// stop recorded from one worktree is seen from all. In the tests of this crate, the
/// one the test names, or none.
pub(crate) fn record(env: &Env) -> Option<Record> {
    #[cfg(test)]
    {
        env.procedure.as_deref().map(Record::at)
    }
    #[cfg(not(test))]
    {
        let _ = env;
        Some(Record::of_checkout(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        ))
    }
}

/// The adapter as the record knows it: the SHA-256 of its serial number, so that the
/// record and what is printed of it do not hold the number, and its firmware.
pub(crate) fn adapter_id(identity: &Identity) -> AdapterId {
    AdapterId {
        id: format!(
            "sha256:{}",
            crate::digest::sha256_hex(identity.serial.as_bytes())
        ),
        firmware: identity.firmware.clone(),
    }
}

/// What `adapter` read, held against the limits of step 1.
pub(crate) fn reading(identity: &Identity, voltage: f32) -> Reading {
    let adapter = adapter_id(identity);
    let volts = f64::from(voltage);
    let (low, high) = (crate::watch::VOLTAGE_MIN, crate::watch::VOLTAGE_MAX);
    if volts < NOTHING_ON_THE_PLUG_BELOW {
        return Reading::NothingOnThePlug { adapter, volts };
    }
    if identity.firmware != PROCEDURE_FIRMWARE {
        return Reading::OtherFirmware {
            why: format!(
                "the firmware is `{}`, and the procedure is for `{PROCEDURE_FIRMWARE}`, the \
                 one docs/driver.md has measured",
                escaped(&identity.firmware)
            ),
        };
    }
    if !(low..=high).contains(&volts) {
        return Reading::Stops {
            why: format!("the adapter read {voltage} V, outside {low:.1} V to {high:.1} V"),
        };
    }
    Reading::OnAVehicle { adapter, volts }
}

/// What a command is, as far as the procedure is concerned. `None` for a command that
/// is not held against the record: `adapter`, which reads where the adapter is,
/// `resolve`, which reads back a write that has no outcome and is never held up, and
/// the commands that open no adapter.
pub fn classify(command: &Command, protocol: Option<Protocol>) -> Option<Use> {
    let step = protocol == Some(Protocol::HsCan500Kbps);
    // The bus and the bit rate a request of the procedure proves.
    let proven = matches!(
        protocol,
        Some(Protocol::HsCan500Kbps | Protocol::HsCan500Kbps29Bit)
    );
    let read = |as_step: Step| match (step, proven) {
        (true, _) => Use::Step(as_step),
        (false, true) => Use::Reads,
        (false, false) => Use::NotOnAVehicle,
    };
    Some(match command {
        Command::Help
        | Command::Adapter
        | Command::Resolve { .. }
        | Command::Watch { .. }
        | Command::Procedure
        | Command::ProcedureReset => return None,
        _ if !proven => Use::NotOnAVehicle,
        Command::ObdPids => read(Step::Pids),
        Command::ObdInfo => read(Step::Info),
        Command::ObdData(_) => read(Step::Data),
        Command::ObdCodes { kinds, .. } => {
            // The step reads all three kinds.
            if kinds.len() == 3 {
                read(Step::Codes)
            } else {
                Use::Reads
            }
        }
        Command::UdsData { .. } | Command::UdsDtcs { .. } | Command::Values { .. } => Use::Reads,
        Command::Listen(plan) => {
            if plan.unproven_bit_rate() {
                Use::AfterTheRawRead
            } else if step && plan.is_the_step() {
                Use::Step(Step::ListenNamed)
            } else {
                Use::MoreListens
            }
        }
        // The step's own form is checked when the plan is made (`Keeper::begin`).
        Command::RawRead { .. } => Use::Step(Step::RawRead),
        Command::Write { .. } => Use::Write,
    })
}

/// The identification number `obd-info` read: the same from every control unit that
/// lists it, or why there is none.
fn vin_of(body: &Body<'_>) -> Option<Result<String, String>> {
    let Body::Info { vin, .. } = body else {
        return None;
    };
    Some(match vin {
        InfoType::NotSupported => {
            Err("no control unit lists the vehicle identification number".into())
        }
        InfoType::Asked { units, missing } => {
            if !missing.is_empty() {
                return Some(Err(
                    "a control unit lists the vehicle identification number and did not give it"
                        .into(),
                ));
            }
            let mut found: Option<&String> = None;
            for unit in units {
                match &unit.result {
                    Ok(number) if found.is_none_or(|known| known == number) => found = Some(number),
                    Ok(_) => {
                        return Some(Err(
                            "control units give different vehicle identification numbers".into(),
                        ))
                    }
                    Err(_) => {
                        return Some(Err("a control unit answered the request for the vehicle \
                                         identification number with an error"
                            .into()))
                    }
                }
            }
            found
                .cloned()
                .ok_or_else(|| "no control unit gave the vehicle identification number".into())
        }
    })
}

/// The first line of a failure's message.
fn first_line(failure: &Failure) -> String {
    failure.message.lines().next().unwrap_or("").to_owned()
}

/// How a command that ran on a vehicle ended, for the record.
pub(crate) fn outcome_of(
    what: Use,
    outcome: &Result<(), Failure>,
    stop: bool,
    printed: bool,
    vin: Option<Result<String, String>>,
) -> Outcome {
    if let Err(failure) = outcome {
        // The procedure's `stop:` line, and the write's (exit 13 and 14): both stop.
        if stop {
            return Outcome::Failed(first_line(failure));
        }
    }
    // Step 3: each command "prints what it read and exits with 0, or prints each
    // failure in its place".
    let shown = match (what, outcome) {
        (_, Ok(())) => true,
        (Use::Step(Step::Pids | Step::Info | Step::Codes | Step::Data), Err(failure)) => {
            failure.kind == Kind::Partial && printed
        }
        _ => false,
    };
    if !shown {
        return Outcome::NotShown(match outcome {
            Err(failure) => first_line(failure),
            Ok(()) => String::new(),
        });
    }
    if what != Use::Step(Step::Info) {
        return Outcome::Shown { vin: None };
    }
    match vin {
        Some(Ok(vin)) => Outcome::Shown { vin: Some(vin) },
        Some(Err(why)) => Outcome::NotShown(why),
        None => Outcome::NotShown("no report".into()),
    }
}

/// The record, as text for standard output.
pub(crate) fn text(status: &Status) -> String {
    let mut out = format!("Record of docs/first-vehicle.md: {SHOWN_AS}\n");
    match &status.place {
        Place::Unknown => out.push_str(
            "Adapter: where it is is not known. `obdkit adapter` reads it, first with \
             nothing on the adapter's plug\n",
        ),
        Place::NoVehicle {
            adapter,
            since,
            expired,
        } => out.push_str(&format!(
            "Adapter: on no vehicle since {since}: nothing on its plug. {}\nFirmware: {}\n",
            if *expired {
                "That reading is older than 10 minutes: `obdkit adapter` reads again before \
                 anything that uses a bus"
            } else {
                "Commands are not recorded, unless a bus answers one, which is a stop"
            },
            escaped(&adapter.firmware)
        )),
        Place::Vehicle {
            adapter,
            since,
            vin,
        } => {
            out.push_str(&format!(
                "Adapter: on a vehicle since {since}, {}\nFirmware: {}\n",
                match vin {
                    Some(vin) => format!(
                        "on the vehicle whose identification number ends in {}",
                        tail(vin)
                    ),
                    None => "and no identification number has been read yet (obd-info \
                             reads it)"
                        .into(),
                },
                escaped(&adapter.firmware)
            ));
            if status.shown.is_empty() {
                out.push_str("Steps shown: none\n");
            } else {
                out.push_str("Steps shown, with this adapter and firmware:\n");
                for shown in &status.shown {
                    out.push_str(&format!(
                        "  {:<7} {}  {}\n",
                        shown.step.id(),
                        shown.time,
                        escaped(&shown.command)
                    ));
                }
            }
            let next = status.next();
            if next.is_empty() {
                out.push_str("Next: every step is shown\n");
            } else {
                out.push_str("Next, one at a time and only when the operator says so:\n");
                for step in next {
                    out.push_str(&format!("  {:<7} {}\n", step.id(), step.command()));
                }
            }
        }
    }
    if let Some(why) = &status.blocked {
        out.push_str(&format!(
            "STOP: {}. Nothing that uses a bus runs until a person has looked and reset the \
             record with `{RESET_COMMAND}`, at a terminal\n",
            escaped(why)
        ));
    }
    out
}

/// The record, as JSON.
pub(crate) fn json(status: &Status) -> Json {
    let (place, since, firmware, vin) = match &status.place {
        Place::Unknown => ("unknown", None, None, None),
        Place::NoVehicle {
            adapter,
            since,
            expired,
        } => (
            if *expired {
                "no vehicle, expired"
            } else {
                "no vehicle"
            },
            Some(since),
            Some(&adapter.firmware),
            None,
        ),
        Place::Vehicle {
            adapter,
            since,
            vin,
        } => (
            "vehicle",
            Some(since),
            Some(&adapter.firmware),
            vin.as_deref().map(tail),
        ),
    };
    let on_a_vehicle = matches!(status.place, Place::Vehicle { .. });
    json!({
        "record": SHOWN_AS,
        "place": place,
        "since": since,
        "firmware": firmware,
        "vehicle_ends_in": vin,
        "shown": status.shown.iter().map(|shown| json!({
            "step": shown.step.id(),
            "time": shown.time,
            "command": shown.command,
        })).collect::<Vec<_>>(),
        "next": if on_a_vehicle {
            status.next().into_iter().map(|step| json!({
                "step": step.id(),
                "command": step.command(),
            })).collect::<Vec<_>>()
        } else {
            Vec::new()
        },
        "blocked": status.blocked,
        "running": status.running,
    })
}

/// Puts the record as it is now in the session log, with what was said about it.
fn logged(session: &Session, record: &Record, stage: &str, said: &str) {
    let status = record.status();
    session.step("procedure", |_| {
        let mut fields = match &status {
            Ok(status) => json(status),
            Err(why) => json!({ "record": SHOWN_AS, "error": why }),
        };
        if let Json::Object(fields) = &mut fields {
            fields.insert("stage".into(), json!(stage));
            fields.insert("text".into(), json!(said));
        }
        fields
    });
}

/// Writes `said` to standard error as a note of the record. Nothing more can be done if
/// standard error is gone.
fn note(stderr: &mut dyn Write, said: &str) {
    if !said.is_empty() {
        let _ = writeln!(stderr, "procedure: {}", crate::report::escaped_lines(said));
    }
}

/// What one command does with the record, from before the adapter is opened to its
/// end.
pub(crate) struct Keeper {
    record: Option<Record>,
    what: Option<Use>,
    /// Whether the command is `adapter`, which puts what it read on record.
    adapter: bool,
    /// Whether `--protocol` is the one of the procedure's steps, `hs-can-500`.
    on_the_step_bus: bool,
    command: String,
    begun: Option<Begun>,
    reading: Option<Reading>,
    vin: Option<Result<String, String>>,
    printed: bool,
}

impl Keeper {
    pub(crate) fn new(invocation: &Invocation, env: &Env) -> Keeper {
        let command = match invocation.protocol {
            Some(protocol) => format!(
                "obdkit {} --protocol {}",
                invocation.command.name(),
                protocol_name(protocol)
            ),
            None => format!("obdkit {}", invocation.command.name()),
        };
        Keeper {
            record: record(env),
            what: classify(&invocation.command, invocation.protocol),
            adapter: invocation.command == Command::Adapter,
            on_the_step_bus: invocation.protocol == Some(Protocol::HsCan500Kbps),
            command,
            begun: None,
            reading: None,
            vin: None,
            printed: false,
        }
    }

    /// Holds the command against the record before the adapter is opened. On a
    /// vehicle, its start is put on record. A refusal is the error.
    pub(crate) fn begin(
        &mut self,
        job: &mut Job<'_>,
        session: &Session,
        stderr: &mut dyn Write,
    ) -> Result<(), Failure> {
        let (Some(record), Some(mut what)) = (&self.record, self.what) else {
            return Ok(());
        };
        // A raw read is the step only in the step's form: one read, on the bus of the
        // step, with the request afterwards. Every other comes after it.
        if let (Use::Step(Step::RawRead), Job::RawRead(plan)) = (what, &*job) {
            let form = plan.read_count() == 1 && plan.proves_read_path();
            if !(form && self.on_the_step_bus) {
                what = Use::AfterTheRawRead;
            }
            self.what = Some(what);
        }
        let refused = |why: &str| {
            let text = format!(
                "refused: {why}. Nothing was opened and nothing was sent. `obdkit procedure` \
                 shows the record"
            );
            logged(session, record, "refused", &text);
            let kind = match what {
                Use::Write => Kind::WriteRefused,
                _ => Kind::Procedure,
            };
            Failure::new(kind, text)
        };
        let (begun, status) = record
            .begin(what, &self.command)
            .map_err(|why| refused(&why))?;
        match &begun {
            Begun::NoVehicle => {
                let said = "the record has the adapter on no vehicle, so this command is not \
                            recorded. If the adapter is on a vehicle now, stop: `obdkit \
                            adapter` puts it on record first (docs/first-vehicle.md, step 1)";
                note(stderr, said);
                logged(session, record, "not-recorded", said);
            }
            Begun::OnAVehicle { vin, .. } => {
                // A raw read is held against the vehicle the connection is tied to, by
                // the entry it is made under.
                if let Job::RawRead(plan) = &*job {
                    if plan.entry_vin() != vin.as_deref() {
                        let why = "the entry of the sanctions file is not for the vehicle the \
                                   record has the adapter on, or names no identification \
                                   number";
                        let _ = record.end(&begun, &Outcome::NotShown(why.into()), commit());
                        return Err(refused(why));
                    }
                }
                if let (
                    Job::Write(plan),
                    Place::Vehicle {
                        adapter,
                        vin: Some(vin),
                        ..
                    },
                ) = (&mut *job, &status.place)
                {
                    plan.hold(Held {
                        vin: vin.clone(),
                        adapter: adapter.clone(),
                    });
                }
                let said = match what {
                    Use::Step(step) => format!(
                        "step {} of docs/first-vehicle.md on {}. It is recorded as shown \
                         only if it ends as that step must",
                        step.id(),
                        on_the_vehicle(vin.as_deref())
                    ),
                    _ => format!(
                        "on {}, after the steps it needs",
                        on_the_vehicle(vin.as_deref())
                    ),
                };
                note(stderr, &said);
                logged(session, record, "started", &said);
            }
        }
        self.begun = Some(begun);
        Ok(())
    }

    /// Takes from the report what the record needs: what `adapter` read, and the
    /// identification number `obd-info` read.
    pub(crate) fn saw(&mut self, report: &Report<'_>) {
        self.printed = true;
        if let Body::Adapter {
            identity, voltage, ..
        } = &report.body
        {
            self.reading = Some(reading(identity, *voltage));
        }
        self.vin = vin_of(&report.body);
    }

    /// Puts the end of the command on record, and says on standard error what the
    /// record made of it. A record that cannot be written is said, and changes nothing
    /// about the command: its start is then on record without an end, which blocks.
    pub(crate) fn finish(
        &mut self,
        outcome: &Result<(), Failure>,
        stop: bool,
        session: &Session,
        stderr: &mut dyn Write,
    ) {
        let Some(record) = &self.record else {
            return;
        };
        let written = if self.adapter {
            let reading = match (outcome, self.reading.take()) {
                (Ok(()), Some(reading)) => reading,
                (Err(failure), _) if !self.printed => Reading::Failed {
                    why: first_line(failure),
                },
                (_, Some(reading)) => reading,
                (_, None) => Reading::Failed {
                    why: "nothing was read".into(),
                },
            };
            record.reading(&reading, commit())
        } else {
            let (Some(begun), Some(what)) = (self.begun.take(), self.what) else {
                return;
            };
            if matches!(begun, Begun::NoVehicle) {
                // A bus answered while the record had the adapter on no vehicle.
                if !session.bus_answered() {
                    return;
                }
                record.bus_answered(&self.command)
            } else {
                let ended = outcome_of(what, outcome, stop, self.printed, self.vin.take());
                record.end(&begun, &ended, commit())
            }
        };
        match written {
            Ok(said) if said.is_empty() => {}
            Ok(said) => {
                note(stderr, &said);
                logged(session, record, "recorded", &said);
            }
            Err(why) => {
                let said = format!(
                    "the record could not be written: {why}. Until a person has looked and \
                     reset it with `{RESET_COMMAND}`, the record may refuse every command"
                );
                note(stderr, &said);
                logged(session, record, "not-written", &said);
            }
        }
    }
}

fn on_the_vehicle(vin: Option<&str>) -> String {
    match vin {
        Some(vin) => format!(
            "the vehicle whose identification number ends in {}",
            tail(vin)
        ),
        None => "the vehicle of this connection, whose identification number has not been \
                 read yet"
            .into(),
    }
}

/// The commit the tool was built from, which each step on record carries.
fn commit() -> &'static str {
    env!("OBDKIT_COMMIT")
}

/// `procedure`: prints the record. Opens no adapter.
pub(crate) fn show(
    invocation: &Invocation,
    env: &Env,
    session: &Session,
    stdout: &mut dyn Write,
) -> Result<(), Failure> {
    let record =
        record(env).ok_or_else(|| Failure::input("this build keeps no record of the procedure"))?;
    let status = record.status().map_err(|why| {
        Failure::new(Kind::Procedure, format!("the record cannot be read: {why}"))
    })?;
    let printed = if invocation.json {
        let mut object = json(&status);
        if let Json::Object(object) = &mut object {
            object.insert("command".into(), json!("procedure"));
            object.insert("strays".into(), json!([]));
            object.insert("identifiers_masked".into(), json!(false));
        }
        crate::report::json_text(&object)
            .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))?
    } else {
        text(&status)
    };
    logged(session, &record, "shown", "");
    stdout
        .write_all(printed.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))
}

/// The person at the terminal, asked for the line that resets the record: the
/// operating system authenticates them first, then they type it.
fn typed_by_the_person(
    env: &Env,
    stderr: &mut dyn Write,
    expected: &str,
    whose: &str,
) -> Result<String, String> {
    #[cfg(test)]
    let authenticated = env
        .authenticated
        .clone()
        .unwrap_or(Err(NOT_A_TERMINAL.into()));
    #[cfg(not(test))]
    let authenticated = {
        use std::io::IsTerminal;
        let _ = env;
        if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
            return Err(NOT_A_TERMINAL.into());
        }
        let _ = writeln!(
            stderr,
            "obdkit: the operating system now asks for the password of this account, to \
             show that a person is here. Nothing is run with it."
        )
        .and_then(|()| stderr.flush());
        crate::writes::discard_typeahead_on_standard_input()
            .and_then(|()| crate::writes::sudo_authenticates())
    };
    authenticated?;
    let asked = writeln!(
        stderr,
        "obdkit: about to reset the record of docs/first-vehicle.md for {whose}. Every step \
         starts again from step 1, and a stop on record is lifted.\nobdkit: to go ahead, \
         type `{expected}`, then Enter. Anything else stops here:"
    )
    .and_then(|()| stderr.flush());
    if asked.is_err() {
        return Err("the question could not be written to standard error".into());
    }
    #[cfg(test)]
    let line = env.typed.clone().unwrap_or(Err(NOT_A_TERMINAL.into()));
    #[cfg(not(test))]
    let line = {
        use std::io::BufRead;
        crate::writes::discard_typeahead_on_standard_input()?;
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) => Err("standard input ended before anything was typed".to_owned()),
            Ok(_) => Ok(line.trim_end_matches(['\r', '\n']).to_owned()),
            Err(error) => Err(format!("standard input could not be read: {error}")),
        }
    };
    line
}

/// `procedure-reset`: for a person at a terminal, starts the record of the adapter, and
/// of the vehicle it is on, again from step 1. Opens no adapter.
pub(crate) fn reset(
    env: &Env,
    session: &Session,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), Failure> {
    let record =
        record(env).ok_or_else(|| Failure::input("this build keeps no record of the procedure"))?;
    let refused = |why: String| {
        let text = format!("refused: {why}. Nothing was reset");
        logged(session, &record, "refused", &text);
        Failure::new(Kind::Procedure, text)
    };
    let target = record.reset_target().map_err(refused)?;
    let (expected, whose) = match &target {
        Some(vin) => (
            format!("reset {}", tail(vin)),
            format!(
                "the adapter and the vehicle whose identification number ends in {}",
                tail(vin)
            ),
        ),
        None => ("reset".to_owned(), "the adapter".to_owned()),
    };
    session.step("procedure", |_| {
        json!({
            "stage": "reset-asked",
            "text": format!("waiting for a person at the terminal to reset the record for {whose}"),
        })
    });
    let typed = typed_by_the_person(env, stderr, &expected, &whose).map_err(refused)?;
    if typed != expected {
        return Err(refused(format!(
            "what was typed is not `{expected}`, so the record is as it was"
        )));
    }
    let said = record.reset(RESET_COMMAND).map_err(refused)?;
    logged(session, &record, "reset", &said);
    writeln!(stdout, "{said}")
        .and_then(|()| stdout.flush())
        .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))
}
