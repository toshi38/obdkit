//! The write commands: a dry run and an execute of a listed operation, and `resolve`.
//!
//! The gate itself is the driver's (`obdkit_stn::write`): this module gives it what it
//! cannot know (the record store, the person, the computer), prints what it found and
//! turns its outcome into an exit status. Nothing here builds a request.
//!
//! What is printed and logged: the vehicle identification number by its last six
//! characters, never a serial number, and the bytes of requests in full, since showing
//! them is what a preview is for. Bytes read from a vehicle are shown decoded. They
//! are in the record under `local/` in full.

use crate::args::Command;
use crate::commands::Bus;
use crate::device::{protocol_name, Device, GateEnd, GateJob, PROTOCOLS};
use crate::failure::{Failure, Kind};
use crate::privacy::Privacy;
use crate::report::{escaped, Body, Report as Printed};
use crate::session::{Env, Session};
use crate::store::{self, Attempt, Started, Store, Writes};
use crate::vehicles::Vehicles;
use obdkit_diag::NegativeResponseCode;
use obdkit_stn::write::{
    Confirmation, Digest, DryRun, Host, Operation, Operator, OtherUnit, Outcome, Power, ReadBack,
    Records, Refusal, Report, Resolution, StoredCode, Surroundings, Tool, UnitTarget,
};
use obdkit_stn::{CanId, CanTarget, Protocol};
use serde_json::{json, Map, Value as Json};
use std::fmt::Write as _;
#[cfg(not(test))]
use std::io::IsTerminal;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Why a confirmation is not taken when nobody is at a terminal.
pub const NOT_A_TERMINAL: &str = "standard input is not a terminal. The confirmation of a \
    write is typed at a terminal, after the operating system has authenticated the \
    person there. No option, no environment variable and no file supplies it. Run the \
    command yourself in a terminal";

/// The files of the write gate, under the `local/` of the checkout this tool was
/// built from. The command line cannot name another place.
const VEHICLES_FILE: &str = "vehicles.yaml";
const STORE: &str = "writes";

/// The `local/` directory of the checkout this tool was built from, as it is named
/// before any link in it is followed.
fn local_named(env: &Env) -> PathBuf {
    #[cfg(test)]
    let built = env.local.clone();
    #[cfg(not(test))]
    let built: Option<PathBuf> = {
        let _ = env;
        None
    };
    built.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../local"))
}

/// The root of the checkout this tool was built from, as the system names it: the
/// directory `local/` is in.
fn checkout(env: &Env) -> Option<PathBuf> {
    let named = local_named(env);
    let root = named.parent()?;
    store::real(root).ok()
}

/// `text` with every path in it under the checkout `checkout` written from the root
/// of the checkout, which is where the commands a report prints are run. Reports and
/// errors of `write` and `resolve` go through this, so that standard output, standard
/// error and the session log do not show where the checkout is, and with it the home
/// directory. A path outside the checkout, such as a mirror, is shown as the system
/// names it.
pub(crate) fn from_checkout(text: &str, checkout: Option<&Path>) -> String {
    let Some(checkout) = checkout else {
        return text.to_owned();
    };
    let root = checkout.display().to_string();
    if root.is_empty() {
        return text.to_owned();
    }
    // A character that can be part of a path, before or after the checkout's.
    let in_a_path = |c: char| c.is_alphanumeric() || "/._-~+@".contains(c);
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&root) {
        let (before, after) = (&rest[..at], &rest[at + root.len()..]);
        shown.push_str(before);
        let starts = !before.chars().next_back().is_some_and(in_a_path);
        let mut next = after.chars();
        match next.next() {
            Some('/') if starts => {
                rest = &after[1..];
                continue;
            }
            // The checkout itself, at the end of a path: a full stop after it ends
            // the sentence only where nothing of a path follows.
            None if starts => shown.push('.'),
            Some('.') if starts && !next.next().is_some_and(in_a_path) => shown.push('.'),
            Some(c) if starts && !in_a_path(c) => shown.push('.'),
            // Part of a longer name, such as `<checkout>-backup`: left as it is.
            _ => shown.push_str(&root),
        }
        rest = after;
    }
    shown.push_str(rest);
    shown
}

impl Failure {
    /// The failure with its message [`from_checkout`].
    fn shown_from_checkout(self, checkout: Option<&Path>) -> Failure {
        Failure {
            message: from_checkout(&self.message, checkout),
            ..self
        }
    }
}

/// The `local/` directory of the checkout this tool was built from: where the
/// vehicles file and the record store are, whatever directory the tool is run in.
fn local(env: &Env) -> Result<PathBuf, Failure> {
    let local = local_named(env);
    match store::real(&local) {
        Ok(local) if local.is_dir() => Ok(local),
        _ => Err(Failure::input(format!(
            "{} is not there: the vehicles file and the record store of the write gate \
             are in the `local/` of the checkout this tool was built from, and nowhere \
             else",
            local.display()
        ))),
    }
}

/// What a write command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Every check that needs no state change, and the record of it.
    DryRun,
    /// The write, with the digest a dry run showed.
    Execute(Digest),
    /// Reading the value back for an execute whose outcome was not recorded.
    Resolve { record: PathBuf, started: Started },
}

/// A write command that is ready to run: everything that can be worked out before
/// the adapter is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePlan {
    operation: &'static Operation,
    unit: UnitTarget,
    request: CanId,
    response: CanId,
    mode: Mode,
    protocol: Protocol,
    /// The `local/` directory, which holds the vehicles file and the record store.
    local: PathBuf,
    vehicles: Vehicles,
    /// The vehicle and the adapter of the connection in the record of the first
    /// vehicle procedure, when the record has the adapter on a vehicle. The gate's
    /// vehicle and the adapter it reads are held against them.
    held: Option<Held>,
}

/// What a write is held against from the record of the procedure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) vin: String,
    pub(crate) adapter: obdkit_local::procedure::AdapterId,
}

/// The vehicles file, with the vehicle the record of the procedure has the adapter on:
/// a vehicle with another identification number is refused before its entry is read.
struct HeldVehicles {
    vehicles: Vehicles,
    vin: Option<String>,
}

impl store::VehicleEntries for HeldVehicles {
    fn writes(&self, vin: &str) -> Result<Writes, String> {
        if self.vin.as_deref().is_some_and(|held| held != vin) {
            return Err(
                "the vehicle's identification number is not the one of the vehicle the \
                 record of the first vehicle procedure has the adapter on. The steps of \
                 docs/first-vehicle.md were shown on another vehicle"
                    .into(),
            );
        }
        self.vehicles.writes(vin)
    }
}

fn names() -> String {
    obdkit_stn::write::operations()
        .iter()
        .map(|operation| operation.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn unit_of(request: CanId, response: CanId, protocol: Protocol) -> Result<UnitTarget, Failure> {
    let target = CanTarget::physical(request, response).map_err(|error| {
        Failure::usage(format!(
            "--request {request} with --response {response}: {error}"
        ))
    })?;
    if target.id_bits() != protocol.id_bits() {
        return Err(Failure::usage(format!(
            "--request {request} is a {} identifier and the protocol has {} identifiers",
            target.id_bits(),
            protocol.id_bits()
        )));
    }
    UnitTarget::iso15765(target).map_err(|error| Failure::usage(error.to_string()))
}

fn identifier(digits: &str) -> Option<CanId> {
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        3 => CanId::new(value),
        8 => CanId::extended(value),
        _ => None,
    }
}

impl WritePlan {
    /// Works out the plan for a `write` or a `resolve` command. The vehicles file is
    /// read here, and for `resolve` the record. No adapter is opened and nothing is
    /// sent.
    pub fn prepare(
        command: &Command,
        protocol: Option<Protocol>,
        env: &Env,
    ) -> Result<WritePlan, Failure> {
        let checkout = checkout(env);
        Self::prepared(command, protocol, env)
            .map_err(|failure| failure.shown_from_checkout(checkout.as_deref()))
    }

    fn prepared(
        command: &Command,
        protocol: Option<Protocol>,
        env: &Env,
    ) -> Result<WritePlan, Failure> {
        let local = local(env)?;
        let file = local.join(VEHICLES_FILE);
        let vehicles = Vehicles::load(&file.display().to_string()).map_err(Failure::input)?;
        match command {
            Command::Write {
                operation,
                request,
                response,
                execute,
            } => {
                let Some(operation) = obdkit_stn::write::operation(operation) else {
                    return Err(Failure::usage(format!(
                        "`{operation}` is not an operation. The operations: {}",
                        names()
                    )));
                };
                let protocol =
                    protocol.ok_or_else(|| Failure::usage("the command needs --protocol"))?;
                if execute.is_some() && obdkit_stn::BENCH {
                    return Err(Failure::new(
                        Kind::WriteRefused,
                        "this is a build for the bench, and such a build does not execute a \
                         write. Nothing was opened",
                    ));
                }
                Ok(WritePlan {
                    operation,
                    unit: unit_of(*request, *response, protocol)?,
                    request: *request,
                    response: *response,
                    mode: match execute {
                        Some(digest) => Mode::Execute(*digest),
                        None => Mode::DryRun,
                    },
                    protocol,
                    local,
                    vehicles,
                    held: None,
                })
            }
            Command::Resolve { record } => {
                let given = Path::new(record);
                let record = store::real(given).map_err(Failure::input)?;
                let started = store::started(&record).map_err(Failure::input)?;
                let Some(operation) = obdkit_stn::write::operation(&started.operation) else {
                    return Err(Failure::input(format!(
                        "{}: the record is of an operation this tool does not have",
                        record.display()
                    )));
                };
                // The record has to be one of this store: its vehicle's directory is
                // where the dry run it belongs to is looked up.
                let probe = Store::new(
                    &local.join(STORE),
                    &local,
                    Box::new(vehicles.clone()),
                    Attempt::Resolve,
                    operation.name(),
                    plan_text,
                )
                .map_err(Failure::input)?;
                let vehicle = probe
                    .vehicle_directory(&started.vin)
                    .map_err(Failure::input)?;
                if record.parent().map(Path::to_path_buf) != vehicle || vehicle.is_none() {
                    return Err(Failure::input(format!(
                        "{} is not a record of the store {}",
                        record.display(),
                        local.join(STORE).display()
                    )));
                }
                if probe
                    .has_outcome(&started.vin, &started.digest)
                    .map_err(Failure::input)?
                {
                    return Err(Failure::input(format!(
                        "{}: the record has an outcome, or was resolved before. There is \
                         nothing to resolve",
                        record.display()
                    )));
                }
                // The protocol is the one of the record. One that is given has to be
                // that one.
                let recorded = PROTOCOLS
                    .iter()
                    .find(|(name, _)| *name == started.protocol)
                    .map(|(_, protocol)| *protocol);
                let Some(recorded) = recorded else {
                    return Err(Failure::input(format!(
                        "{}: the record names no protocol this tool has",
                        record.display()
                    )));
                };
                if protocol.is_some_and(|given| given != recorded) {
                    return Err(Failure::usage(format!(
                        "the execute of this record ran on --protocol {}, and resolve reads \
                         on that one. Leave --protocol out, or give that one",
                        started.protocol
                    )));
                }
                let ids = (
                    identifier(&started.request_id),
                    identifier(&started.response_id),
                );
                let (Some(request), Some(response)) = ids else {
                    return Err(Failure::input(format!(
                        "{}: the record does not name a control unit",
                        record.display()
                    )));
                };
                Ok(WritePlan {
                    operation,
                    unit: unit_of(request, response, recorded)?,
                    request,
                    response,
                    mode: Mode::Resolve { record, started },
                    protocol: recorded,
                    local,
                    vehicles,
                    held: None,
                })
            }
            _ => Err(Failure::usage("not a write command")),
        }
    }

    /// Holds the write against the vehicle and the adapter of the connection in the
    /// record of the first vehicle procedure. A `resolve` is held against nothing.
    pub(crate) fn hold(&mut self, held: Held) {
        if !matches!(self.mode, Mode::Resolve { .. }) {
            self.held = Some(held);
        }
    }

    /// The protocol the command runs on: the one given, or for `resolve` the one of
    /// the record.
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// What the command will do, in words, one line each, for standard error.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        let unit = format!(
            "the control unit at {}, which answers from {}",
            self.request, self.response
        );
        let mut lines = vec![format!(
            "protocol {}",
            crate::device::describe_protocol(protocol)
        )];
        lines.push(match &self.mode {
            Mode::DryRun => format!(
                "dry run of {} on {unit}: it listens, reads and checks, and sends nothing \
                 that changes the vehicle",
                self.operation.name()
            ),
            Mode::Execute(_) => format!(
                "EXECUTE of {} on {unit}: after every check and a typed confirmation, one \
                 request that changes the control unit is sent, once",
                self.operation.name()
            ),
            Mode::Resolve { .. } => format!(
                "resolve on {unit}: it listens and reads what the unit holds, and sends \
                 nothing that changes the vehicle"
            ),
        });
        lines
    }

    /// What is written to standard error at once when the process is told to stop
    /// while the command runs.
    pub fn interrupt_note(&self) -> String {
        "told to stop. The sequence runs to its end, so that a write that was started \
         has its outcome read back and recorded. Do not pull the plug of the computer \
         or of the adapter: wait for the command to end"
            .into()
    }
}

/// The tool, as a plan digest covers it.
fn tool() -> Tool {
    Tool {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: env!("OBDKIT_COMMIT").to_owned(),
    }
}

/// Reads the confirmation: one line from `input`, without its ending, and only when
/// `terminal` says that the tool is at a terminal. Whatever was typed before the
/// question is discarded by `discard` first, so that a line typed ahead does not
/// answer a question nobody has read.
fn typed_at(
    terminal: bool,
    discard: &mut dyn FnMut() -> Result<(), String>,
    input: &mut dyn BufRead,
    notes: &mut dyn Write,
    confirmation: &Confirmation,
) -> Result<String, String> {
    if !terminal {
        return Err(NOT_A_TERMINAL.into());
    }
    let undone = if confirmation.irreversible {
        " It cannot be undone."
    } else {
        ""
    };
    discard()?;
    let asked = writeln!(
        notes,
        "obdkit: about to send {} to the vehicle whose identification number ends in \
         {}.{undone}\nobdkit: to go ahead, type the operation name, a space and those six \
         characters, then Enter. Anything else stops here:",
        confirmation.operation, confirmation.vin_tail
    )
    .and_then(|()| notes.flush());
    if asked.is_err() {
        return Err("the question could not be written to standard error".into());
    }
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) => Err("standard input ended before anything was typed".into()),
        Ok(_) => Ok(line.trim_end_matches(['\r', '\n']).to_owned()),
        Err(error) => Err(format!("standard input could not be read: {error}")),
    }
}

/// Discards what was typed at the terminal `terminal` and not read yet (`tcflush`
/// with `TCIFLUSH`, through the `nix` crate, which the serial port brings in already
/// and which has a safe call for it). The tool calls it on standard input.
fn discard_typeahead(terminal: std::os::fd::RawFd) -> Result<(), String> {
    nix::sys::termios::tcflush(terminal, nix::sys::termios::FlushArg::TCIFLUSH)
        .map_err(|error| format!("what was typed ahead could not be discarded: {error}"))
}

/// [`discard_typeahead`] on standard input.
#[cfg(not(test))]
pub(crate) fn discard_typeahead_on_standard_input() -> Result<(), String> {
    use std::os::fd::AsRawFd;
    discard_typeahead(std::io::stdin().as_raw_fd())
}

/// One call of a program: whether it could be run, and whether it succeeded.
pub(crate) type Call<'a> = &'a mut dyn FnMut(&[&str], bool) -> std::io::Result<bool>;

/// The program, by its full path, so that nothing on `PATH` stands in for it.
const SUDO: &str = "/usr/bin/sudo";

/// The steps of the authentication, each a call of `/usr/bin/sudo` with fixed
/// arguments. The second argument of `call` says whether the terminal is attached.
/// Nothing sudo prints is read.
pub(crate) fn authenticate_with(call: Call<'_>) -> Result<(), String> {
    let absent = |error: std::io::Error| {
        format!(
            "{SUDO} could not be run ({error}), so the operating system cannot be asked to \
             authenticate the person at the terminal"
        )
    };
    // Forget an authentication that is still held from earlier. This ends the sudo
    // session the person may have had in this terminal: after the command, their
    // next `sudo` asks again.
    call(&["-k"], false).map_err(absent)?;
    // Would the system ask at all? Without a terminal and with nothing held, this
    // succeeds only for an account that sudo lets through unasked.
    if call(&["-k", "-n", "-v"], false).map_err(absent)? {
        return Err(format!(
            "{SUDO} lets this account through without asking for anything, so it cannot \
             show that a person is present. A write is not executed from such an account"
        ));
    }
    // Ask, with the terminal attached, and keep nothing. sudo(8), on `-k`: "When
    // used in conjunction with a command or an option that may require a password,
    // this option will cause sudo to ignore the user's cached credentials. As a
    // result, sudo will prompt for a password (if one is required by the security
    // policy) and will not update the user's cached credentials." So `-k -v` asks
    // and leaves no authentication behind. The `-k` after it is for a sudo that
    // does not do as that manual says: with it, what such a sudo kept lasts until
    // that call, a moment.
    let passed = call(&["-k", "-v"], true);
    let forgotten = call(&["-k"], false);
    match (passed.map_err(absent)?, forgotten) {
        (true, Ok(true)) => Ok(()),
        (true, _) => Err(format!(
            "{SUDO} authenticated the person and the authentication could not be dropped \
             again (`sudo -k`)"
        )),
        (false, _) => Err(
            "the operating system did not authenticate the person at the terminal (`sudo \
             -v`): a wrong password, nobody there, or an account that may not use sudo"
                .to_owned(),
        ),
    }
}

/// Has the operating system authenticate the person at the terminal, through
/// `sudo`: it asks for the account's password, or what the system has in its place
/// (a fingerprint, for example). Nothing is run as root: `-k -v` only has the person
/// authenticate, and keeps nothing, and `-k` forgets whatever was kept all the same.
///
/// What it shows: that someone who can authenticate as this account was at the
/// terminal. What it does not: a program that holds the password passes it too.
#[cfg(not(test))]
pub(crate) fn sudo_authenticates() -> Result<(), String> {
    authenticate_with(&mut |arguments, terminal| {
        let mut command = std::process::Command::new(SUDO);
        command.args(arguments);
        if !terminal {
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
        }
        command.status().map(|status| status.success())
    })
}

/// The person, at the terminal the tool was started in.
struct Terminal<'a> {
    notes: &'a mut dyn Write,
    session: &'a Session,
    /// In the tests of this crate, what the operating system says of the person and
    /// what a person types. The tool as it is built for use has no such fields:
    /// there the terminal is the only way in.
    #[cfg(test)]
    authenticated: Option<Result<(), String>>,
    #[cfg(test)]
    scripted: Option<Result<String, String>>,
}

impl Operator for Terminal<'_> {
    fn authenticate(&mut self, confirmation: &Confirmation) -> Result<(), String> {
        self.session.step("write-gate", |_| {
            json!({
                "stage": "authentication",
                "text": format!(
                    "waiting for the operating system to authenticate the person at the \
                     terminal, for {} on the vehicle whose identification number ends in {}",
                    confirmation.operation, confirmation.vin_tail
                ),
            })
        });
        #[cfg(test)]
        let authenticated = match self.authenticated.take() {
            Some(scripted) => scripted,
            None => Err(NOT_A_TERMINAL.into()),
        };
        #[cfg(not(test))]
        let authenticated = {
            if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
                return Err(NOT_A_TERMINAL.into());
            }
            let _ = writeln!(
                self.notes,
                "obdkit: the operating system now asks for the password of this account, \
                 to show that a person is here. Nothing is run with it."
            )
            .and_then(|()| self.notes.flush());
            discard_typeahead_on_standard_input().and_then(|()| sudo_authenticates())
        };
        authenticated
    }

    fn typed(&mut self, confirmation: &Confirmation) -> Result<String, String> {
        self.session.step("write-gate", |_| {
            json!({
                "stage": "confirmation",
                "text": format!(
                    "waiting for a person to type the confirmation at the terminal: {} on \
                     the vehicle whose identification number ends in {}",
                    confirmation.operation, confirmation.vin_tail
                ),
            })
        });
        #[cfg(test)]
        let typed = match self.scripted.take() {
            Some(Ok(line)) => {
                let line = format!("{line}\n");
                typed_at(
                    true,
                    &mut || Ok(()),
                    &mut line.as_bytes(),
                    self.notes,
                    confirmation,
                )
            }
            Some(Err(why)) => Err(why),
            None => typed_at(
                false,
                &mut || Ok(()),
                &mut std::io::empty(),
                self.notes,
                confirmation,
            ),
        };
        #[cfg(not(test))]
        let typed = {
            let stdin = std::io::stdin();
            let terminal = stdin.is_terminal() && std::io::stderr().is_terminal();
            typed_at(
                terminal,
                &mut discard_typeahead_on_standard_input,
                &mut stdin.lock(),
                self.notes,
                confirmation,
            )
        };
        typed
    }
}

/// The programs the computer is asked through, each by its full path.
const PMSET: &str = "/usr/bin/pmset";
const CAFFEINATE: &str = "/usr/bin/caffeinate";
const SYSTEMD_INHIBIT: &str = "/usr/bin/systemd-inhibit";
const KILL: &str = "/bin/kill";
/// How long the program that keeps the computer awake is given to fail.
const AWAKE_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// The computer the tool runs on.
struct Machine {
    /// The process that keeps the computer awake, while it is asked to.
    awake: Option<std::process::Child>,
    /// In the tests of this crate, the power state. The tool as it is built for use
    /// asks the system.
    #[cfg(test)]
    scripted: Option<Result<Power, String>>,
}

/// Reads the output of `pmset -g batt` on macOS: the first line names the source, and
/// a battery line holds the charge.
pub(crate) fn power_from_pmset(output: &str) -> Result<Power, String> {
    let first = output.lines().next().unwrap_or("");
    if first.contains("'AC Power'") {
        return Ok(Power::Mains);
    }
    if !first.contains("'Battery Power'") {
        return Err("pmset does not name a power source".into());
    }
    output
        .split_whitespace()
        .filter_map(|word| word.trim_end_matches(';').strip_suffix('%'))
        .find_map(|percent| percent.parse::<u8>().ok())
        .filter(|percent| *percent <= 100)
        .map(|percent| Power::Battery { percent })
        .ok_or_else(|| "pmset does not give the charge of the battery".to_owned())
}

/// Reads the power supplies under `directory`, which is `/sys/class/power_supply` on
/// Linux: a mains supply that is online is mains power, and otherwise the battery
/// with the least charge counts.
pub(crate) fn power_from_sysfs(directory: &Path) -> Result<Power, String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut lowest: Option<u8> = None;
    for entry in entries.flatten() {
        let value = |name: &str| {
            std::fs::read_to_string(entry.path().join(name))
                .ok()
                .map(|text| text.trim().to_owned())
        };
        match value("type").as_deref() {
            Some("Mains" | "USB") if value("online").as_deref() == Some("1") => {
                return Ok(Power::Mains)
            }
            Some("Battery") => {
                if let Some(percent) = value("capacity").and_then(|text| text.parse::<u8>().ok()) {
                    lowest = Some(lowest.map_or(percent, |known| known.min(percent)));
                }
            }
            _ => {}
        }
    }
    lowest
        .filter(|percent| *percent <= 100)
        .map(|percent| Power::Battery { percent })
        .ok_or_else(|| {
            format!(
                "{} names no mains supply that is online and no battery with a charge",
                directory.display()
            )
        })
}

/// Starts `command` in a process group of its own and returns it only if it is
/// still running after `settle`: a program that ends at once keeps nothing awake.
pub(crate) fn started_and_running(
    mut command: std::process::Command,
    settle: std::time::Duration,
) -> Result<std::process::Child, String> {
    use std::os::unix::process::CommandExt;
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    std::thread::sleep(settle);
    match child.try_wait() {
        Ok(None) => Ok(child),
        Ok(Some(status)) => Err(format!(
            "{program} ended at once ({status}), so nothing keeps this computer awake"
        )),
        Err(error) => {
            stop_group(&mut child);
            Err(format!("{program}: {error}"))
        }
    }
}

/// Ends a process started by [`started_and_running`], and every process it started.
pub(crate) fn stop_group(child: &mut std::process::Child) {
    // The group has the number of its first process.
    let group = format!("-{}", child.id());
    let _ = std::process::Command::new(KILL)
        .args(["-TERM", "--", &group])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

impl Host for Machine {
    fn power(&mut self) -> Result<Power, String> {
        #[cfg(test)]
        if let Some(scripted) = &self.scripted {
            return scripted.clone();
        }
        if cfg!(target_os = "macos") {
            let output = std::process::Command::new(PMSET)
                .args(["-g", "batt"])
                .output()
                .map_err(|error| format!("{PMSET}: {error}"))?;
            if !output.status.success() {
                return Err(format!("{PMSET} failed ({})", output.status));
            }
            power_from_pmset(&String::from_utf8_lossy(&output.stdout))
        } else {
            power_from_sysfs(Path::new("/sys/class/power_supply"))
        }
    }

    fn stay_awake(&mut self) -> Result<(), String> {
        #[cfg(test)]
        if self.scripted.is_some() {
            return Ok(());
        }
        if self.awake.is_some() {
            return Ok(());
        }
        let command = if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new(CAFFEINATE);
            command.args(["-i", "-s", "-w", &std::process::id().to_string()]);
            command
        } else {
            let mut command = std::process::Command::new(SYSTEMD_INHIBIT);
            command.args([
                "--what=sleep:idle",
                "--who=obdkit",
                "--why=a write to a vehicle is in progress",
                "sleep",
                "3600",
            ]);
            command
        };
        self.awake = Some(started_and_running(command, AWAKE_SETTLE)?);
        Ok(())
    }

    fn may_sleep(&mut self) {
        if let Some(mut child) = self.awake.take() {
            stop_group(&mut child);
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.may_sleep();
    }
}

/// What a write command found, for the report.
pub enum WriteReport {
    /// A dry run that got as far as a plan.
    DryRun {
        report: Box<Report>,
        /// Why the plan cannot be executed, if it cannot.
        not_executable: Option<String>,
        /// The command a person types to execute it.
        command: String,
        record: Option<PathBuf>,
    },
    /// Anything else: what happened, in the words the person is told.
    Ended {
        /// `refused`, `rejected`, `verified`, `mismatch`, `unknown`, `resolved`.
        outcome: &'static str,
        operation: &'static str,
        lines: Vec<String>,
        record: Option<PathBuf>,
    },
}

/// The eight status bits of a trouble code, lowest bit first.
const STATUS_BITS: [&str; 8] = [
    "test failed",
    "test failed this operation cycle",
    "pending",
    "confirmed",
    "test not completed since last clear",
    "test failed since last clear",
    "test not completed this operation cycle",
    "warning indicator requested",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn spaced(bytes: &[u8]) -> String {
    let bytes: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    bytes.join(" ")
}

fn code_line(code: &StoredCode) -> String {
    let bits: Vec<&str> = STATUS_BITS
        .iter()
        .enumerate()
        .filter(|(bit, _)| code.status & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect();
    format!(
        "{} status {:02X}: {}",
        hex(&code.code),
        code.status,
        if bits.is_empty() {
            "no bit set".to_owned()
        } else {
            bits.join(", ")
        }
    )
}

/// A number a control unit reports of itself: its bytes as hex digits, and as text
/// as well where it is at most 32 letters, digits, spaces, dots, underscores and
/// hyphens. Anything else a control unit sends is shown as hex digits only, on
/// standard output, in `report.txt`, in the session log and on the page: text from a
/// vehicle is data, and is not printed as it came.
fn number(bytes: &[u8]) -> String {
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b" ._-".contains(byte);
    if !bytes.is_empty() && bytes.len() <= 32 && bytes.iter().all(plain) {
        format!("{} \"{}\"", hex(bytes), String::from_utf8_lossy(bytes))
    } else {
        hex(bytes)
    }
}

/// The codes in an answer to the read of the code list that have a stored status bit,
/// one line each.
fn stored_lines(answer: &[u8]) -> Vec<String> {
    answer
        .get(3..)
        .unwrap_or(&[])
        .chunks_exact(4)
        .map(|record| StoredCode {
            code: [record[0], record[1], record[2]],
            status: record[3],
        })
        .filter(|code| code.status & 0xAF != 0)
        .map(|code| format!("  {}", code_line(&code)))
        .collect()
}

/// The report of a dry run as text. The vehicle identification number is shown by its
/// last six characters and the serial number not at all.
pub fn plan_text(report: &Report) -> String {
    let mut out = String::new();
    let tail = &report.vin[report.vin.len().saturating_sub(6)..];
    let optional = |bytes: &Option<Vec<u8>>| match bytes {
        Some(bytes) => number(bytes),
        None => "not reported".to_owned(),
    };
    let _ = writeln!(
        out,
        "Dry run of {} (definition version {}, stage {})",
        report.operation, report.version, report.stage
    );
    let _ = writeln!(out, "  {}", report.summary);
    let _ = writeln!(out, "Vehicle");
    let _ = writeln!(
        out,
        "  identification number ends in {tail} (read from: {})",
        report.vin_sources.join("; ")
    );
    let _ = writeln!(out, "Control unit");
    let _ = writeln!(
        out,
        "  requests on {}, answers from {}",
        report.request_id, report.response_id
    );
    let _ = writeln!(out, "  part number: {}", number(&report.part_number));
    let _ = writeln!(
        out,
        "  software number: {}",
        optional(&report.software_number)
    );
    let _ = writeln!(
        out,
        "  software version: {}",
        optional(&report.software_version)
    );
    let _ = writeln!(
        out,
        "  hardware number: {}",
        optional(&report.hardware_number)
    );
    let _ = writeln!(
        out,
        "  serial number: {}",
        match &report.serial_number {
            Some(_) => "reported, held against the vehicle's entry, not shown",
            None => "not reported",
        }
    );
    let _ = writeln!(
        out,
        "  unit type: {}",
        match report.unit_evidence {
            Some(evidence) => format!("on the operation's list (evidence: {evidence})"),
            None => "NOT on the operation's list".to_owned(),
        }
    );
    let _ = writeln!(out, "Would send, in this order");
    for request in &report.requests {
        let _ = writeln!(out, "  to {}: {}", request.to, spaced(&request.bytes));
    }
    let _ = writeln!(out, "Read now, and saved");
    let _ = writeln!(
        out,
        "  {} trouble codes listed, {} with a stored status bit",
        report.codes.len(),
        report.stored
    );
    for code in &report.codes {
        let _ = writeln!(out, "    {}", code_line(code));
    }
    let _ = writeln!(
        out,
        "  {} answers to the reads of their snapshot and extended data records",
        report.saved_records
    );
    let _ = writeln!(
        out,
        "  saved value: {} bytes, SHA-256 {}",
        report.saved.len(),
        report.saved_sha256
    );
    let _ = writeln!(out, "Expected after\n  {}", report.expected_after);
    let volts: Vec<String> = report
        .adapter_voltages
        .iter()
        .map(|volts| format!("{volts:.1}"))
        .collect();
    let _ = writeln!(out, "Supply\n  adapter: {} V", volts.join(", "));
    if report.unit_voltages.is_empty() {
        let _ = writeln!(out, "  control units: none reports its voltage");
    }
    for (id, volts) in &report.unit_voltages {
        let _ = writeln!(out, "  control unit {id:03X}: {volts:.1} V");
    }
    for (id, speed) in &report.speeds {
        let _ = writeln!(out, "  speed from {id:03X}: {speed} km/h");
    }
    let _ = writeln!(
        out,
        "  this computer: {}",
        match report.host_power {
            Power::Mains => "on mains power".to_owned(),
            Power::Battery { percent } => format!("on its battery, at {percent} %"),
        }
    );
    let _ = writeln!(out, "What it costs");
    for cost in &report.costs {
        let _ = writeln!(out, "  - {cost}");
    }
    let _ = writeln!(out, "Notes");
    for note in &report.notes {
        let _ = writeln!(out, "  - {note}");
    }
    let _ = writeln!(out, "Where the bytes and the rules come from");
    for source in &report.sources {
        let _ = writeln!(out, "  - {}: {}", source.source, source.what);
    }
    let _ = writeln!(
        out,
        "Tool\n  version {}, commit {}",
        report.tool.version, report.tool.commit
    );
    let _ = writeln!(out, "Plan digest\n  {}", report.digest);
    out
}

impl WriteReport {
    /// The report with every path in its text [`from_checkout`].
    fn shown_from_checkout(self, checkout: Option<&Path>) -> WriteReport {
        let text = |text: &str| from_checkout(text, checkout);
        let path = |record: Option<PathBuf>| {
            record.map(|record| PathBuf::from(text(&record.display().to_string())))
        };
        match self {
            WriteReport::DryRun {
                report,
                not_executable,
                command,
                record,
            } => WriteReport::DryRun {
                report,
                not_executable: not_executable.map(|why| text(&why)),
                command: text(&command),
                record: path(record),
            },
            WriteReport::Ended {
                outcome,
                operation,
                lines,
                record,
            } => WriteReport::Ended {
                outcome,
                operation,
                lines: lines.iter().map(|line| text(line)).collect(),
                record: path(record),
            },
        }
    }

    /// Whether the command did what it was asked to: a completed dry run, a verified
    /// write, a resolved record.
    fn text_of(&self) -> String {
        let mut out = String::new();
        match self {
            WriteReport::DryRun {
                report,
                not_executable,
                command,
                record,
            } => {
                out.push_str(&plan_text(report));
                if let Some(record) = record {
                    let _ = writeln!(out, "Record\n  {}", escaped(&record.display().to_string()));
                }
                match not_executable {
                    Some(why) => {
                        let _ = writeln!(out, "This plan cannot be executed\n  {why}");
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "To execute it, a person types this in a terminal, and then the \
                             confirmation it asks for\n  {command}"
                        );
                    }
                }
            }
            WriteReport::Ended {
                outcome,
                operation,
                lines,
                record,
            } => {
                let _ = writeln!(out, "{operation}: {}", outcome.to_uppercase());
                for line in lines {
                    let _ = writeln!(out, "  {line}");
                }
                if let Some(record) = record {
                    let _ = writeln!(out, "Record\n  {}", escaped(&record.display().to_string()));
                }
            }
        }
        out
    }

    pub(crate) fn write_text(&self, out: &mut String) -> std::fmt::Result {
        out.write_str(&self.text_of())
    }

    pub(crate) fn json(&self, object: &mut Map<String, Json>) {
        let path = |record: &Option<PathBuf>| {
            record
                .as_ref()
                .map(|record| escaped(&record.display().to_string()))
        };
        match self {
            WriteReport::DryRun {
                report,
                not_executable,
                command,
                record,
            } => {
                let tail = &report.vin[report.vin.len().saturating_sub(6)..];
                let requests: Vec<Json> = report
                    .requests
                    .iter()
                    .map(|request| json!({"to": request.to.to_string(), "bytes": hex(&request.bytes)}))
                    .collect();
                let codes: Vec<Json> = report
                    .codes
                    .iter()
                    .map(|code| json!({"code": hex(&code.code), "status": format!("{:02X}", code.status)}))
                    .collect();
                object.insert("mode".into(), json!("dry-run"));
                object.insert("operation".into(), json!(report.operation));
                object.insert("version".into(), json!(report.version));
                object.insert("stage".into(), json!(report.stage));
                object.insert("vin_ends_in".into(), json!(tail));
                object.insert("request_id".into(), json!(report.request_id.to_string()));
                object.insert("response_id".into(), json!(report.response_id.to_string()));
                object.insert("part_number".into(), json!(hex(&report.part_number)));
                object.insert(
                    "software_number".into(),
                    json!(report.software_number.as_deref().map(hex)),
                );
                object.insert(
                    "software_version".into(),
                    json!(report.software_version.as_deref().map(hex)),
                );
                object.insert(
                    "unit_type_listed".into(),
                    json!(report.unit_evidence.is_some()),
                );
                object.insert("requests".into(), json!(requests));
                object.insert("codes".into(), json!(codes));
                object.insert("stored".into(), json!(report.stored));
                object.insert(
                    "saved_sha256".into(),
                    json!(report.saved_sha256.to_string()),
                );
                object.insert("adapter_volts".into(), json!(report.adapter_voltages));
                object.insert("digest".into(), json!(report.digest.to_string()));
                object.insert("executable".into(), json!(not_executable.is_none()));
                object.insert("not_executable".into(), json!(not_executable));
                object.insert("execute_command".into(), json!(command));
                object.insert("record".into(), json!(path(record)));
            }
            WriteReport::Ended {
                outcome,
                operation,
                lines,
                record,
            } => {
                object.insert("operation".into(), json!(operation));
                object.insert("outcome".into(), json!(outcome));
                object.insert("text".into(), json!(lines));
                object.insert("record".into(), json!(path(record)));
            }
        }
    }
}

/// A negative response code in words.
fn nrc_words(nrc: u8) -> String {
    format!(
        "{} (negative response code {nrc:02X})",
        NegativeResponseCode::from_byte(nrc).description()
    )
}

/// What a read back showed, in the words of `docs/write-gate.md`, section 8.
fn read_back_lines(read_back: &ReadBack, lines: &mut Vec<String>) {
    match read_back {
        ReadBack::Unchanged => lines.push(
            "The control unit reads back with the trouble codes it had: nothing was \
             changed."
                .into(),
        ),
        ReadBack::UnchangedTooSoon => lines.push(
            "The control unit reads back with the trouble codes it had, and it may still \
             have been at work on the write when it was read: its last answer asked for \
             more time, or the adapter stopped listening in a way of its own (no prompt, \
             a restart, a search, an error message). That is not an outcome."
                .into(),
        ),
        ReadBack::AsExpected => lines.push(
            "The control unit reads back with no trouble code that has a stored status \
             bit."
                .into(),
        ),
        ReadBack::Other(answer) => {
            lines.push(
                "The control unit holds a value that is neither the old nor the intended \
                 one. These trouble codes have a stored status bit now:"
                    .into(),
            );
            lines.extend(stored_lines(answer));
        }
        ReadBack::Unreadable(why) => {
            lines.push(format!("The value could not be read back: {why}."));
        }
    }
}

/// The words for an outcome, and the kind of failure it is, if it is one.
fn outcome_lines(outcome: &Outcome, resolve: &str) -> (&'static str, Vec<String>, Option<Kind>) {
    let mut lines = Vec::new();
    let unresolved = |lines: &mut Vec<String>| {
        lines.push(format!(
            "This write now has no recorded outcome, and every other write to the vehicle \
             is refused until it has one. Do not cycle the ignition before reading \
             again. Run, which only reads: {resolve}"
        ));
    };
    let too_soon = |lines: &mut Vec<String>| {
        lines.push(format!(
            "This write now has no recorded outcome, and every other write to the vehicle \
             is refused until it has one. Leave the vehicle as it is for some minutes, so \
             that the control unit can finish, and do not cycle the ignition. Then read \
             again with this, which only reads: {resolve}"
        ));
    };
    match outcome {
        Outcome::Refused(Refusal { why, .. }) => {
            lines.push("Nothing was sent that changes the vehicle.".into());
            lines.push(format!("{why}."));
            ("refused", lines, Some(Kind::WriteRefused))
        }
        Outcome::Verified => {
            lines.push(
                "The control unit confirmed the clear, and reads back with no trouble code \
                 that has a stored status bit."
                    .into(),
            );
            lines.push("No restore exists for this operation.".into());
            ("verified", lines, None)
        }
        Outcome::Rejected { nrc, read_back, .. } => {
            lines.push(format!(
                "The control unit refused the write: {}.",
                nrc_words(*nrc)
            ));
            read_back_lines(read_back, &mut lines);
            if matches!(read_back, ReadBack::Unreadable(_)) {
                unresolved(&mut lines);
            }
            lines.push("Nothing is sent again.".into());
            ("rejected", lines, Some(Kind::WriteRejected))
        }
        Outcome::Mismatch { read_back } => {
            match read_back {
                ReadBack::Unchanged => lines.push(
                    "The control unit confirmed the clear but still holds the trouble \
                     codes it had."
                        .into(),
                ),
                other => {
                    lines.push(
                        "The control unit confirmed the clear. A code that is stored again \
                         at once is a fault that is still present, not a write that failed."
                            .into(),
                    );
                    read_back_lines(other, &mut lines);
                }
            }
            lines.push(
                "Nothing is sent again, and nothing is restored: a clear has no restore.".into(),
            );
            ("mismatch", lines, Some(Kind::WriteMismatch))
        }
        Outcome::Unknown {
            what,
            read_back,
            others,
            ..
        } => {
            lines.push(format!(
                "The request may have been sent, and the outcome is not known from the \
                 answer: {what}."
            ));
            match read_back {
                ReadBack::AsExpected => lines.push(
                    "No confirmation arrived, but the value reads back as written: no \
                     trouble code has a stored status bit."
                        .into(),
                ),
                ReadBack::Unchanged => {
                    lines.push("The write did not take effect. Nothing was changed.".into())
                }
                ReadBack::UnchangedTooSoon => {
                    read_back_lines(read_back, &mut lines);
                    too_soon(&mut lines);
                }
                ReadBack::Other(_) => read_back_lines(read_back, &mut lines),
                ReadBack::Unreadable(_) => {
                    lines.push("The write was sent and could not be verified.".into());
                    read_back_lines(read_back, &mut lines);
                    unresolved(&mut lines);
                }
            }
            if let Some(others) = others {
                lines.push(
                    "The adapter restarted and may have sent the request to every control \
                     unit. What the units that answer on the functional address hold:"
                        .into(),
                );
                match others {
                    Ok(units) if units.is_empty() => lines.push("  none answered".into()),
                    Ok(units) => lines.extend(units.iter().map(other_line)),
                    Err(why) => lines.push(format!("  they could not be asked: {why}")),
                }
                lines.push(
                    "Units that do not answer there are not covered: read each of them.".into(),
                );
            }
            lines.push("Nothing is sent again.".into());
            ("unknown", lines, Some(Kind::WriteUnknown))
        }
    }
}

fn other_line(unit: &OtherUnit) -> String {
    match &unit.stored_codes {
        Ok(count) => format!(
            "  {:03X}: {count} trouble codes with a stored status bit",
            unit.id
        ),
        Err(why) => format!("  {:03X}: {why}", unit.id),
    }
}

/// Runs a write command on `device`, whose protocol is selected.
pub(crate) fn run<D: Device>(
    plan: WritePlan,
    device: &mut D,
    bus: Bus,
    env: &Env,
    session: &Session,
    notes: &mut dyn Write,
) -> Result<Printed<'static>, Failure> {
    let checkout = plan.local.parent().map(Path::to_path_buf);
    run_plan(plan, device, bus, env, session, notes)
        .map_err(|failure| failure.shown_from_checkout(checkout.as_deref()))
}

fn run_plan<D: Device>(
    plan: WritePlan,
    device: &mut D,
    bus: Bus,
    env: &Env,
    session: &Session,
    notes: &mut dyn Write,
) -> Result<Printed<'static>, Failure> {
    #[cfg(not(test))]
    let _ = env;
    let checkout = plan.local.parent().map(Path::to_path_buf);
    let attempt = match plan.mode {
        Mode::DryRun => Attempt::DryRun,
        Mode::Execute(_) => Attempt::Execute,
        Mode::Resolve { .. } => Attempt::Resolve,
    };
    let operation = plan.operation;
    let mut store = Store::new(
        &plan.local.join(STORE),
        &plan.local,
        Box::new(HeldVehicles {
            vehicles: plan.vehicles.clone(),
            vin: plan.held.as_ref().map(|held| held.vin.clone()),
        }),
        attempt,
        operation.name(),
        plan_text,
    )
    .map_err(Failure::input)?;
    let tool = tool();
    let protocol = protocol_name(bus.protocol);
    // The record starts with the tool, the adapter and the protocol. The adapter's
    // serial number is masked here as it is everywhere.
    let privacy = Privacy::new(false);
    let identity = device
        .identity()
        .map_err(|error| Failure::driver(&error, &privacy))?;
    if let Some(held) = &plan.held {
        if crate::procedure::adapter_id(&identity) != held.adapter {
            return Err(Failure::new(
                Kind::WriteRefused,
                "refused: the adapter, or its firmware, is not the one the record of the \
                 first vehicle procedure has on the vehicle. Nothing was sent to the vehicle",
            ));
        }
    }
    store.adapter_record(
        &identity.device,
        &identity.firmware,
        &privacy.serial(&identity.serial),
        protocol,
        &tool,
    );
    let mut operator = Terminal {
        notes,
        session,
        #[cfg(test)]
        authenticated: env.authenticated.clone(),
        #[cfg(test)]
        scripted: env.typed.clone(),
    };
    let mut host = Machine {
        awake: None,
        #[cfg(test)]
        scripted: env.power.clone(),
    };
    let unit_words = format!(
        "--request {} --response {} --protocol {protocol}",
        plan.request, plan.response
    );
    let saved;
    let job = match &plan.mode {
        Mode::DryRun => GateJob::DryRun {
            unit: plan.unit,
            operation,
        },
        Mode::Execute(digest) => GateJob::Execute {
            unit: plan.unit,
            operation,
            previewed: *digest,
        },
        Mode::Resolve { started, .. } => {
            saved = store
                .previewed(&started.vin, &started.digest)
                .map_err(Failure::input)?
                .saved;
            GateJob::Resolve {
                unit: plan.unit,
                vin: &started.vin,
                saved: &saved,
            }
        }
    };
    session.step("write-gate", |_| {
        json!({
            "stage": "started",
            "text": format!("{} of {} on the control unit at {}", attempt_words(attempt),
                operation.name(), plan.request),
        })
    });
    let end = device.gate(
        job,
        &mut Surroundings {
            tool: &tool,
            records: &mut store,
            operator: &mut operator,
            host: &mut host,
        },
    );
    drop(host);
    store.finish();
    let record = store.directory().map(Path::to_path_buf);
    // The gate identified a vehicle: a bus answered.
    if record
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(|parent| {
            parent
                .file_name()
                .is_some_and(|name| name != "unidentified")
        })
    {
        session.note_bus_answered();
    }
    let resolve_command = format!(
        "{RUN} resolve {}",
        record
            .as_ref()
            .map_or("RECORD".to_owned(), |record| record.display().to_string())
    );
    let (report, failure) = match end {
        GateEnd::DryRun(DryRun::Planned { report, executable }) => {
            let not_executable = executable.err().map(|refusal| refusal.why);
            let failure = not_executable.as_ref().map(|why| {
                Failure::new(
                    Kind::WriteRefused,
                    format!(
                        "the dry run is complete and its record is kept, and its plan \
                         cannot be executed: {why}"
                    ),
                )
            });
            let command = format!(
                "{RUN} write {} {unit_words} --execute --plan {}",
                operation.name(),
                report.digest
            );
            (
                WriteReport::DryRun {
                    report,
                    not_executable,
                    command,
                    record,
                },
                failure,
            )
        }
        GateEnd::DryRun(DryRun::Refused(refusal)) => ended(
            &Outcome::Refused(refusal),
            operation.name(),
            record,
            &resolve_command,
        ),
        GateEnd::Outcome(outcome) => ended(&outcome, operation.name(), record, &resolve_command),
        GateEnd::Resolved(Err(refusal)) => ended(
            &Outcome::Refused(refusal),
            operation.name(),
            record,
            &resolve_command,
        ),
        GateEnd::Resolved(Ok(Resolution { found })) => {
            let mut lines = Vec::new();
            read_back_lines(&found, &mut lines);
            // What was found is a line of this attempt's own record, under the chain
            // of hashes of its log.
            let read = match &plan.mode {
                Mode::Resolve {
                    started,
                    record: of,
                } => store.resolution(of, started, &found),
                _ => false,
            };
            let failure = if read {
                lines.push(
                    "This is recorded as the outcome of that write. Nothing was sent that \
                     changes the vehicle, and the write was not repeated."
                        .into(),
                );
                None
            } else {
                Some(Failure::new(
                    Kind::WriteUnknown,
                    "the value could not be read back, so the write is still without an \
                     outcome",
                ))
            };
            (
                WriteReport::Ended {
                    outcome: "resolved",
                    operation: operation.name(),
                    lines,
                    record,
                },
                failure,
            )
        }
    };
    let report = report.shown_from_checkout(checkout.as_deref());
    let failure = failure.map(|failure| failure.shown_from_checkout(checkout.as_deref()));
    let shown = report.text_of();
    store.shown(&shown);
    let outcome = match &report {
        WriteReport::DryRun {
            not_executable: None,
            ..
        } => "planned",
        WriteReport::DryRun { .. } => "not executable",
        WriteReport::Ended { outcome, .. } => outcome,
    };
    session.step("write-gate", |_| {
        json!({
            "stage": "ended",
            "outcome": outcome,
            "text": match &report {
                WriteReport::DryRun { not_executable: None, .. } =>
                    "dry run complete: a plan is pending. It is executed only by a person, \
                     at a terminal, with the command the report shows".to_owned(),
                WriteReport::DryRun { .. } =>
                    "dry run complete: its plan cannot be executed".to_owned(),
                WriteReport::Ended { outcome, .. } => format!("outcome: {outcome}"),
            },
        })
    });
    // A record that could not be kept is said, whatever else happened: the store may
    // hold an intent with no outcome, or less than the report says.
    let failure = match store.failure() {
        Some(why) => Some(Failure::new(
            Kind::WriteRecord,
            format!(
                "the record of this attempt could not be kept whole ({}). What the report \
                 above says happened did happen{}. Look at the record store before \
                 anything else is done with this vehicle",
                escaped(why),
                match &failure {
                    Some(failure) => format!(" ({})", failure.message),
                    None => String::new(),
                }
            ),
        )),
        None => failure,
    };
    let failure = failure.map(|failure| failure.shown_from_checkout(checkout.as_deref()));
    Ok(Printed {
        protocol: Some(bus.protocol),
        body: Body::Write(report),
        strays: Vec::new(),
        stopped: failure,
    })
}

/// How the tool is started from the root of its checkout, which is how the command
/// a report prints is run as it is printed.
const RUN: &str = "cargo run -q --bin obdkit --";

fn attempt_words(attempt: Attempt) -> &'static str {
    match attempt {
        Attempt::DryRun => "dry run",
        Attempt::Execute => "EXECUTE",
        Attempt::Resolve => "resolve",
    }
}

/// The report and the failure for an outcome of the gate.
fn ended(
    outcome: &Outcome,
    operation: &'static str,
    record: Option<PathBuf>,
    resolve_command: &str,
) -> (WriteReport, Option<Failure>) {
    let (name, lines, kind) = outcome_lines(outcome, resolve_command);
    let failure = kind.map(|kind| {
        Failure::new(
            kind,
            match kind {
                Kind::WriteRefused => "refused: nothing was sent that changes the vehicle",
                Kind::WriteRejected => "the control unit refused the write",
                Kind::WriteMismatch => {
                    "the write was confirmed and the value read back is not the expected one"
                }
                _ => "the outcome of the write is not known from its answer",
            },
        )
    });
    (
        WriteReport::Ended {
            outcome: name,
            operation,
            lines,
            record,
        },
        failure,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirmation() -> Confirmation {
        Confirmation {
            operation: "clear-stored-trouble-codes",
            vin_tail: "FAKEZZ".into(),
            irreversible: true,
            digest: Digest::of(b"plan"),
        }
    }

    #[test]
    fn a_confirmation_is_read_only_at_a_terminal_and_is_the_line_as_typed() {
        let mut notes = Vec::new();
        let discarded = std::cell::Cell::new(0);
        let typed = |terminal: bool, input: &str, notes: &mut Vec<u8>| {
            // What was typed ahead is discarded before the question is written.
            let written = notes.len();
            let mut discard = || {
                discarded.set(discarded.get() + 1);
                Ok(())
            };
            let line = typed_at(
                terminal,
                &mut discard,
                &mut input.as_bytes(),
                notes,
                &confirmation(),
            );
            assert!(!terminal || notes.len() > written);
            line
        };
        // Not a terminal: nothing is asked and nothing is read, whatever is waiting
        // on standard input.
        let refused = typed(false, "clear-stored-trouble-codes FAKEZZ\n", &mut notes);
        assert_eq!(refused.unwrap_err(), NOT_A_TERMINAL);
        assert!(notes.is_empty());
        assert_eq!(discarded.get(), 0);
        // At a terminal the question is written, and the answer is the line without
        // its ending, with nothing trimmed or changed besides.
        let line = typed(true, "clear-stored-trouble-codes FAKEZZ\r\n", &mut notes);
        assert_eq!(line.unwrap(), "clear-stored-trouble-codes FAKEZZ");
        assert_eq!(discarded.get(), 1);
        // If what was typed ahead cannot be discarded, nothing is asked or read.
        let mut failing = || Err("no terminal to discard from".to_owned());
        let mut unasked = Vec::new();
        let line = typed_at(
            true,
            &mut failing,
            &mut "clear-stored-trouble-codes FAKEZZ\n".as_bytes(),
            &mut unasked,
            &confirmation(),
        );
        assert_eq!(line.unwrap_err(), "no terminal to discard from");
        assert!(unasked.is_empty());
        let asked = String::from_utf8(notes.clone()).unwrap();
        assert!(asked.contains("ends in FAKEZZ") && asked.contains("cannot be undone"));
        // The question does not hold the line to type in one piece.
        assert!(
            !asked.contains("clear-stored-trouble-codes FAKEZZ"),
            "{asked}"
        );
        assert_eq!(typed(true, " yes \n", &mut notes).unwrap(), " yes ");
        assert_eq!(typed(true, "\n", &mut notes).unwrap(), "");
        assert!(typed(true, "", &mut notes)
            .unwrap_err()
            .contains("ended before anything was typed"));
    }

    #[test]
    fn a_path_is_shown_from_the_checkout_only_where_the_checkout_is_the_whole_of_its_start() {
        let checkout = Path::new("/home/someone/obdkit");
        let shown = |text: &str| from_checkout(text, Some(checkout));
        assert_eq!(
            shown("/home/someone/obdkit/local/writes/vehicle-0: a link"),
            "local/writes/vehicle-0: a link"
        );
        assert_eq!(
            shown("resolve /home/someone/obdkit/local/x"),
            "resolve local/x"
        );
        assert_eq!(shown("in /home/someone/obdkit, not here"), "in ., not here");
        assert_eq!(shown("in /home/someone/obdkit."), "in ..");
        assert_eq!(shown("/home/someone/obdkit"), ".");
        // A sibling of the checkout, or a place that only ends in its path, is not in
        // it, and is shown as it is.
        for other in [
            "/home/someone/obdkit-backup/local/x",
            "/home/someone/obdkit.old/x",
            "/home/someone/obdkit2/x",
            "/mnt/home/someone/obdkit/x",
        ] {
            assert_eq!(shown(other), other);
        }
        assert_eq!(
            shown("/home/someone/obdkit-backup and /home/someone/obdkit/local"),
            "/home/someone/obdkit-backup and local"
        );
        assert_eq!(
            from_checkout("/home/someone/obdkit/x", None),
            "/home/someone/obdkit/x"
        );
    }

    #[test]
    fn the_person_is_authenticated_by_sudo_only_where_sudo_would_ask() {
        // Each case: what the calls of sudo answer, in order, and what comes of it.
        type Answer = std::io::Result<bool>;
        let absent = || -> Answer { Err(std::io::Error::from(std::io::ErrorKind::NotFound)) };
        let run = |answers: Vec<Answer>| {
            let mut answers = answers.into_iter();
            let mut calls: Vec<(String, bool)> = Vec::new();
            let result = authenticate_with(&mut |arguments, terminal| {
                calls.push((arguments.join(" "), terminal));
                answers.next().expect("a call the test did not expect")
            });
            (result, calls)
        };
        let call = |arguments: &str, terminal: bool| (arguments.to_owned(), terminal);
        // The way through: forget, find that sudo would ask, ask at the terminal
        // with `-k`, which keeps no authentication, and forget again. Only the asking
        // has the terminal.
        let (result, calls) = run(vec![Ok(true), Ok(false), Ok(true), Ok(true)]);
        assert_eq!(result, Ok(()));
        assert_eq!(
            calls,
            [
                call("-k", false),
                call("-k -n -v", false),
                call("-k -v", true),
                call("-k", false)
            ]
        );
        // sudo is not there: nothing more is called.
        let (result, calls) = run(vec![absent()]);
        assert!(result.unwrap_err().contains("could not be run"));
        assert_eq!(calls.len(), 1);
        // An account sudo lets through unasked shows nothing: the person is not asked.
        let (result, calls) = run(vec![Ok(true), Ok(true)]);
        assert!(result.unwrap_err().contains("without asking for anything"));
        assert_eq!(calls.len(), 2);
        // A wrong password, or an account that may not use sudo. The authentication
        // is dropped again all the same.
        let (result, calls) = run(vec![Ok(true), Ok(false), Ok(false), Ok(true)]);
        assert!(result.unwrap_err().contains("did not authenticate"));
        assert_eq!(calls.last(), Some(&call("-k", false)));
        // Authenticated, and the authentication could not be dropped: refused.
        let (result, _) = run(vec![Ok(true), Ok(false), Ok(true), Ok(false)]);
        assert!(result.unwrap_err().contains("could not be dropped"));
        let (result, _) = run(vec![Ok(true), Ok(false), Ok(true), absent()]);
        assert!(result.unwrap_err().contains("could not be dropped"));
        // No argument ever names a command to run.
        let (_, calls) = run(vec![Ok(true), Ok(false), Ok(true), Ok(true)]);
        for (arguments, _) in calls {
            assert!(arguments
                .split(' ')
                .all(|word| ["-k", "-n", "-v"].contains(&word)));
        }
        assert_eq!(SUDO, "/usr/bin/sudo");
    }

    #[test]
    fn what_was_typed_ahead_at_a_terminal_is_discarded() {
        use nix::fcntl::{fcntl, FcntlArg, OFlag};
        use nix::unistd::{close, read, write};
        // A pseudo-terminal: what is written to its first end is what was typed at the
        // second.
        let Ok(pty) = nix::pty::openpty(None, None) else {
            // No pseudo-terminal can be had here. The seam is tested above.
            return;
        };
        let (keyboard, terminal) = (pty.master, pty.slave);
        fcntl(terminal, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).unwrap();
        let pending = |terminal| {
            let mut buffer = [0u8; 64];
            // A line needs a moment to pass through the terminal.
            for _ in 0..50 {
                if let Ok(count) = read(terminal, &mut buffer) {
                    return Some(String::from_utf8_lossy(&buffer[..count]).into_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            None
        };
        // Typed and not discarded: it is read.
        write(keyboard, b"clear-stored-trouble-codes FAKEZZ\n").unwrap();
        assert_eq!(
            pending(terminal).as_deref(),
            Some("clear-stored-trouble-codes FAKEZZ\n")
        );
        // Typed ahead and discarded by the tool's own function, as it does before it
        // asks: nothing is left to answer the question.
        write(keyboard, b"clear-stored-trouble-codes FAKEZZ\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        discard_typeahead(terminal).unwrap();
        assert_eq!(pending(terminal), None);
        // And what is typed after that is read.
        write(keyboard, b"yes\n").unwrap();
        assert_eq!(pending(terminal).as_deref(), Some("yes\n"));
        close(keyboard).unwrap();
        close(terminal).unwrap();
    }

    #[test]
    fn a_program_that_keeps_the_computer_awake_has_to_be_running_and_is_ended_with_its_group() {
        let settle = std::time::Duration::from_millis(200);
        // A program that is not there, and one that ends at once, keep nothing awake.
        let missing = std::process::Command::new("/usr/bin/no-such-program-of-obdkit");
        assert!(started_and_running(missing, settle).is_err());
        let ended = std::process::Command::new("/usr/bin/true");
        let why = started_and_running(ended, settle).unwrap_err();
        assert!(why.contains("ended at once"), "{why}");
        // One that runs is kept, and ended with every process it started.
        let mut shell = std::process::Command::new("/bin/sh");
        shell.args(["-c", "/bin/sleep 30 & wait"]);
        let mut child = started_and_running(shell, settle).unwrap();
        let group = child.id().to_string();
        let members = || {
            let listed = std::process::Command::new("/bin/ps")
                .args(["-o", "pid=", "-g", &group])
                .output()
                .unwrap();
            String::from_utf8_lossy(&listed.stdout)
                .split_whitespace()
                .count()
        };
        // Where `ps` cannot list a group this way, the count is nothing both times.
        let before = members();
        stop_group(&mut child);
        std::thread::sleep(settle);
        assert_eq!(members(), 0, "{before} before");
        assert!(child.try_wait().unwrap().is_some());
        // The programs are named by their full paths.
        for program in [PMSET, CAFFEINATE, SYSTEMD_INHIBIT, KILL, SUDO] {
            assert!(program.starts_with('/'), "{program}");
        }
    }

    #[test]
    fn the_host_power_is_read_from_what_the_system_prints() {
        let mains = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t83%; charging; 0:40 remaining present: true\n";
        assert_eq!(power_from_pmset(mains), Ok(Power::Mains));
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t49%; discharging; 2:10 remaining present: true\n";
        assert_eq!(
            power_from_pmset(battery),
            Ok(Power::Battery { percent: 49 })
        );
        assert!(power_from_pmset("").is_err());
        assert!(power_from_pmset("Now drawing from 'UPS Power'\n").is_err());
        assert!(power_from_pmset("Now drawing from 'Battery Power'\n no charge here\n").is_err());
        assert!(power_from_pmset("Now drawing from 'Battery Power'\n 300%;\n").is_err());

        let directory = std::env::temp_dir().join(format!("obdkit-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let supply = |name: &str, files: &[(&str, &str)]| {
            let supply = directory.join(name);
            std::fs::create_dir_all(&supply).unwrap();
            for (file, text) in files {
                std::fs::write(supply.join(file), text).unwrap();
            }
        };
        assert!(power_from_sysfs(&directory).is_err());
        supply("BAT0", &[("type", "Battery\n"), ("capacity", "71\n")]);
        supply("BAT1", &[("type", "Battery\n"), ("capacity", "38\n")]);
        supply("AC", &[("type", "Mains\n"), ("online", "0\n")]);
        assert_eq!(
            power_from_sysfs(&directory),
            Ok(Power::Battery { percent: 38 })
        );
        supply("AC", &[("type", "Mains\n"), ("online", "1\n")]);
        assert_eq!(power_from_sysfs(&directory), Ok(Power::Mains));
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(power_from_sysfs(&directory).is_err());
    }

    #[test]
    fn every_outcome_has_its_words_and_only_a_verified_write_is_no_failure() {
        let resolve = "obdkit resolve RECORD --protocol hs-can-500";
        let lines = |outcome: &Outcome| {
            let (name, lines, kind) = outcome_lines(outcome, resolve);
            (name, lines.join("\n"), kind)
        };
        let (name, text, kind) = lines(&Outcome::Verified);
        assert_eq!((name, kind), ("verified", None));
        assert!(text.contains("reads back with no trouble code"));

        let refused = Outcome::Refused(Refusal {
            rule: obdkit_stn::write::Rule::AdapterVoltage,
            why: "the adapter reads 11.9 V, below 12.2 V".into(),
        });
        let (name, text, kind) = lines(&refused);
        assert_eq!((name, kind), ("refused", Some(Kind::WriteRefused)));
        assert!(text.starts_with("Nothing was sent that changes the vehicle."));
        assert!(text.contains("11.9 V"));

        let rejected = |read_back| Outcome::Rejected {
            step: obdkit_stn::write::Step::Write,
            nrc: 0x22,
            read_back,
        };
        let (name, text, kind) = lines(&rejected(ReadBack::Unchanged));
        assert_eq!((name, kind), ("rejected", Some(Kind::WriteRejected)));
        assert!(text.contains("negative response code 22") && text.contains("nothing was changed"));
        let (_, text, _) = lines(&rejected(ReadBack::Unreadable("no answer".into())));
        assert!(text.contains(resolve) && text.contains("no recorded outcome"));

        let stored = vec![
            0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x2B, 0x0A, 0xBC, 0xDE, 0x50,
        ];
        let (name, text, kind) = lines(&Outcome::Mismatch {
            read_back: ReadBack::Other(stored.clone()),
        });
        assert_eq!((name, kind), ("mismatch", Some(Kind::WriteMismatch)));
        assert!(text.contains("a fault that is still present"));
        assert!(text.contains("012345 status 2B") && !text.contains("0ABCDE"));
        let (_, text, _) = lines(&Outcome::Mismatch {
            read_back: ReadBack::Unchanged,
        });
        assert!(text.contains("still holds the trouble codes it had"));

        let unknown = |read_back, others| Outcome::Unknown {
            step: obdkit_stn::write::Step::Write,
            what: "no answer to the write arrived",
            read_back,
            others,
        };
        let (name, text, kind) = lines(&unknown(ReadBack::AsExpected, None));
        assert_eq!((name, kind), ("unknown", Some(Kind::WriteUnknown)));
        assert!(text.contains("No confirmation arrived, but the value reads back as written"));
        let (_, text, _) = lines(&unknown(ReadBack::Unchanged, None));
        assert!(text.contains("The write did not take effect. Nothing was changed."));
        let (_, text, _) = lines(&unknown(
            ReadBack::Unreadable("it did not answer".into()),
            None,
        ));
        assert!(text.contains("The write was sent and could not be verified."));
        assert!(text.contains(resolve) && text.contains("Do not cycle the ignition"));
        let others = vec![
            OtherUnit {
                id: 0x7E8,
                stored_codes: Ok(0),
            },
            OtherUnit {
                id: 0x7E9,
                stored_codes: Err("a list of codes of the wrong length".into()),
            },
        ];
        let (_, text, _) = lines(&unknown(ReadBack::AsExpected, Some(Ok(others))));
        assert!(text.contains("may have sent the request to every control unit"));
        assert!(text.contains("7E8: 0 trouble codes") && text.contains("7E9: a list of codes"));
        let (_, text, _) = lines(&unknown(
            ReadBack::Unchanged,
            Some(Err("no adapter".into())),
        ));
        assert!(text.contains("they could not be asked: no adapter"));
        // Every text says that nothing is repeated, where something was sent.
        for outcome in [
            rejected(ReadBack::Unchanged),
            unknown(ReadBack::Unchanged, None),
            Outcome::Mismatch {
                read_back: ReadBack::Unchanged,
            },
        ] {
            assert!(lines(&outcome).1.contains("Nothing is sent again"));
        }
    }

    #[test]
    fn a_trouble_code_is_printed_with_its_status_bits_in_words() {
        let line = code_line(&StoredCode {
            code: [0x01, 0x23, 0x45],
            status: 0x2F,
        });
        assert_eq!(
            line,
            "012345 status 2F: test failed, test failed this operation cycle, pending, \
             confirmed, test failed since last clear"
        );
        let none = code_line(&StoredCode {
            code: [0, 0, 1],
            status: 0,
        });
        assert_eq!(none, "000001 status 00: no bit set");
        assert_eq!(number(b"SIM-PART"), "53494D2D50415254 \"SIM-PART\"");
        assert_eq!(number(b"A b.c_d-9"), "4120622E635F642D39 \"A b.c_d-9\"");
        assert_eq!(number(&[0x00, 0xFF]), "00FF");
        // Text is shown only when it is short and plain. A quote, a slash, a line
        // break, an escape and anything long is hex digits and nothing else.
        for bytes in [
            &b"say \"hi\""[..],
            b"a/b",
            b"a\nb",
            b"\x1b[31m",
            b"semi;colon",
            b"caf\xC3\xA9",
            &[b'A'; 33],
            b"",
        ] {
            assert_eq!(number(bytes), hex(bytes), "{bytes:02X?}");
        }
        assert!(number(&[b'A'; 32]).ends_with('"'));
    }
}
