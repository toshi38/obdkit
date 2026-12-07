//! The commands: from a parsed command line to a [`Report`].
//!
//! A [`Job`] is a command with everything worked out that can be worked out before the
//! adapter is opened: the target, and for `values` every request. [`Job::run`] then asks
//! through the diagnostic services layer and collects what comes back.

use crate::args::Command;
use crate::device::{describe_protocol, Device, Paced, Proving};
use crate::failure::Failure;
use crate::listen::{CaptureFile, ListenPlan};
use crate::privacy::Privacy;
use crate::rawread::{RawPlan, Sanctions, DEFAULT_SANCTIONS_FILE};
use crate::reader::Plan;
use crate::report::{Body, InfoType, Report};
use crate::session::{Interrupt, Session};
use obdkit_defs::Definitions;
use obdkit_diag::obd::{CodeKind, Supported};
use obdkit_diag::{DtcStatus, Obd, Stray, Transport, Uds, UnitResult};
use obdkit_stn::{CanId, CanTarget, IdBits, Message, Protocol, ReadRequest, Responders};
use std::time::Duration;

/// A command that is ready to run.
pub enum Job<'d> {
    Adapter,
    ObdPids,
    ObdData(Vec<u8>),
    ObdCodes {
        kinds: Vec<CodeKind>,
        named: bool,
    },
    ObdInfo,
    UdsData {
        target: CanTarget,
        identifiers: Vec<u16>,
    },
    UdsDtcs {
        target: CanTarget,
        mask: u8,
    },
    Values(Plan<'d>),
    /// A listen, with its capture file once that has been made.
    Listen {
        plan: ListenPlan,
        protocol: Protocol,
        capture: Option<CaptureFile>,
    },
    /// A raw session under a sanction.
    RawRead(RawPlan),
    /// A job of the write gate.
    Write(crate::writes::WritePlan),
}

/// How a job talks to the vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bus {
    pub protocol: Protocol,
    /// How long the adapter waits for answers, when not its own default.
    pub timeout_ms: Option<u16>,
    /// The shortest pause between two requests.
    pub interval: Duration,
}

impl<'d> Job<'d> {
    /// Works out the job for `command`. `definitions` is the loaded file of a `values`
    /// command. For `raw-read` the sanctions file is read here, and everything it does
    /// not allow is refused. No adapter is opened and nothing is sent.
    pub fn prepare(
        command: &Command,
        protocol: Option<Protocol>,
        definitions: Option<&'d Definitions>,
        env: &crate::session::Env,
    ) -> Result<Job<'d>, Failure> {
        let needs_protocol = || Failure::usage("the command needs --protocol");
        Ok(match command {
            Command::Help | Command::Adapter => Job::Adapter,
            Command::Watch { .. } => {
                return Err(Failure::usage("watch serves a page and reads nothing"))
            }
            Command::Procedure | Command::ProcedureReset => {
                return Err(Failure::usage(
                    "the record of the procedure opens no adapter",
                ))
            }
            Command::ObdPids => Job::ObdPids,
            Command::ObdData(pids) => Job::ObdData(pids.clone()),
            Command::ObdCodes { kinds, named } => Job::ObdCodes {
                kinds: kinds.clone(),
                named: *named,
            },
            Command::ObdInfo => Job::ObdInfo,
            Command::UdsData {
                request,
                response,
                identifiers,
            } => Job::UdsData {
                target: control_unit(*request, *response, protocol.ok_or_else(needs_protocol)?)?,
                identifiers: identifiers.clone(),
            },
            Command::UdsDtcs {
                request,
                response,
                mask,
            } => Job::UdsDtcs {
                target: control_unit(*request, *response, protocol.ok_or_else(needs_protocol)?)?,
                mask: *mask,
            },
            Command::Listen(plan) => {
                let protocol = protocol.ok_or_else(needs_protocol)?;
                plan.check_bus(protocol)?;
                Job::Listen {
                    plan: plan.clone(),
                    protocol,
                    capture: None,
                }
            }
            Command::RawRead {
                entry,
                reads,
                sanctions,
                limit_s,
                prove_read_path,
            } => {
                let protocol = protocol.ok_or_else(needs_protocol)?;
                let file = sanctions.as_deref().unwrap_or(DEFAULT_SANCTIONS_FILE);
                Job::RawRead(Sanctions::load(file)?.plan(
                    file,
                    entry,
                    reads,
                    protocol,
                    Duration::from_secs(*limit_s),
                    *prove_read_path,
                )?)
            }
            Command::Write { .. } | Command::Resolve { .. } => {
                Job::Write(crate::writes::WritePlan::prepare(command, protocol, env)?)
            }
            Command::Values {
                selection,
                model_year,
                ..
            } => {
                let definitions =
                    definitions.ok_or_else(|| Failure::input("no definitions file was loaded"))?;
                let protocol = protocol.ok_or_else(needs_protocol)?;
                Job::Values(
                    Plan::new(definitions, selection, protocol, *model_year)
                        .map_err(|error| Failure::input(error.to_string()))?,
                )
            }
        })
    }

    /// Makes the files the job writes to, before the adapter is opened: the capture of
    /// a listen.
    pub fn open_files(&mut self) -> Result<(), Failure> {
        if let Job::Listen {
            plan,
            protocol,
            capture,
        } = self
        {
            *capture = Some(plan.open_capture(*protocol)?);
        }
        Ok(())
    }

    /// Says in the capture of a listen that the listen was never made, because the
    /// command failed before it: the adapter could not be opened, or the protocol not
    /// selected.
    pub fn failed_before_running(&mut self, failure: &Failure) {
        if let Job::Listen {
            capture: Some(capture),
            ..
        } = self
        {
            capture.keep_failure(failure);
        }
    }

    /// What is written to standard error at once when the process is told to stop
    /// while this job runs, if the job takes the signals itself: a listen and a raw
    /// read do, so that the adapter is left in order.
    pub fn interrupt_note(&self) -> Option<String> {
        match self {
            Job::Listen { .. } => Some(
                "told to stop. The listen runs to its frame or time limit, then the \
                 adapter is put back on its protocol, and nothing is sent after it. Do \
                 not pull the plug of the computer: wait for the command to end"
                    .into(),
            ),
            Job::RawRead(_) => Some(
                "told to stop. No further frame is sent, and the raw session is left \
                 before the command ends"
                    .into(),
            ),
            Job::Write(plan) => Some(plan.interrupt_note()),
            _ => None,
        }
    }

    /// Whether the job needs the adapter. A `values` job none of whose values can be asked
    /// for does not: it neither opens the adapter nor selects a protocol.
    pub fn needs_adapter(&self) -> bool {
        match self {
            Job::Values(plan) => plan.requests().next().is_some(),
            _ => true,
        }
    }

    /// What the job will send to, in words, one line each. Empty for a job that sends
    /// nothing to a vehicle.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        if !self.needs_adapter() {
            return vec![
                "no request can be sent for the chosen values, so the adapter is not opened".into(),
            ];
        }
        let mut lines = vec![format!("protocol {}", describe_protocol(protocol))];
        match self {
            Job::Adapter => return Vec::new(),
            Job::Listen { plan, .. } => return plan.announcement(protocol),
            Job::RawRead(plan) => return plan.announcement(protocol),
            Job::Write(plan) => return plan.announcement(protocol),
            Job::ObdPids | Job::ObdData(_) | Job::ObdCodes { .. } | Job::ObdInfo => {
                let target = obd_target(protocol);
                lines.push(format!(
                    "requests go to the OBD functional address {}; answers are taken from {}",
                    target.request_id(),
                    responders(&target)
                ));
            }
            Job::UdsData { target, .. } | Job::UdsDtcs { target, .. } => {
                lines.push(format!(
                    "requests go to the control unit at {}; answers are taken from {}",
                    target.request_id(),
                    responders(target)
                ));
            }
            Job::Values(plan) => {
                let mut targets: Vec<(&CanTarget, Vec<&ReadRequest>)> = Vec::new();
                for (target, request) in plan.requests() {
                    match targets.iter_mut().find(|(known, _)| *known == target) {
                        Some((_, requests)) => requests.push(request),
                        None => targets.push((target, vec![request])),
                    }
                }
                for (target, requests) in targets {
                    let requests: Vec<String> = requests
                        .iter()
                        .map(|request| hex(request.bytes()))
                        .collect();
                    lines.push(format!(
                        "requests go to the control unit at {}; answers are taken from {}: {}",
                        target.request_id(),
                        responders(target),
                        requests.join(", ")
                    ));
                }
            }
        }
        lines
    }

    /// Runs the job on `device`. `bus` is present for every job but [`Job::Adapter`];
    /// its protocol must already be selected on the device.
    ///
    /// When the driver refuses a request until the framing is proven, the proving read
    /// `01 00` is made to the same target first, and `notes` is told before it is sent
    /// and how it ended ([`Proving`]), and so is `session`.
    pub fn run<D: Device>(
        self,
        device: &mut D,
        bus: Option<Bus>,
        privacy: &Privacy,
        session: &Session,
        interrupt: &Interrupt,
        notes: &mut dyn std::io::Write,
    ) -> Result<Report<'d>, Failure> {
        let driver = |error: obdkit_stn::Error| Failure::driver(&error, privacy);
        let Some(bus) = bus else {
            return match self {
                Job::Adapter => Ok(Report {
                    protocol: None,
                    body: Body::Adapter {
                        identity: device.identity().map_err(driver)?,
                        voltage: device.voltage().map_err(driver)?,
                        protocol: device.protocol_description().map_err(driver)?,
                    },
                    strays: Vec::new(),
                    stopped: None,
                }),
                _ => Err(Failure::usage("the command needs --protocol")),
            };
        };
        let diag = |error: obdkit_diag::Error| Failure::diag(&error, privacy);
        let job = match self {
            Job::Listen { plan, capture, .. } => {
                let capture =
                    capture.ok_or_else(|| Failure::input("the capture file was not made"))?;
                let (heard, stopped) = crate::listen::run(
                    &plan,
                    capture,
                    device,
                    bus.protocol,
                    privacy,
                    session,
                    interrupt,
                )?;
                return Ok(Report {
                    protocol: Some(bus.protocol),
                    body: Body::Listen(heard),
                    strays: Vec::new(),
                    stopped,
                });
            }
            Job::RawRead(mut plan) => {
                plan.interval = bus.interval;
                let (read, stopped) = crate::rawread::run(
                    &mut plan,
                    device,
                    bus.protocol,
                    privacy,
                    session,
                    interrupt,
                    notes,
                )?;
                return Ok(Report {
                    protocol: Some(bus.protocol),
                    body: Body::RawRead(read),
                    strays: Vec::new(),
                    stopped,
                });
            }
            Job::Write(_) => {
                return Err(Failure::input(
                    "a write command is run by the write gate, not as a read",
                ))
            }
            other => other,
        };
        let mut paced = Paced::new(device, bus.interval);
        let mut paced = Proving::new(&mut paced, notes, session);
        let mut strays = Vec::new();
        let mut stopped = None;
        let body = match job {
            Job::Adapter => return Err(Failure::usage("adapter does not take --protocol")),
            Job::Listen { .. } | Job::RawRead(_) | Job::Write(_) => {
                return Err(Failure::input("the command was run above"))
            }
            Job::ObdPids => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let units = obd.supported_pids().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                answered([units.len()])?;
                Body::Pids(units)
            }
            Job::ObdData(pids) => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let mut data = Vec::new();
                for pid in pids {
                    data.push((pid, obd.current_data(pid).map_err(diag)?));
                    strays.extend_from_slice(obd.strays());
                }
                answered(data.iter().map(|(_, units)| units.len()))?;
                Body::Data(data)
            }
            Job::ObdCodes { kinds, named } => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let mut codes = Vec::new();
                for kind in kinds {
                    codes.push((kind, obd.trouble_codes(kind).map_err(diag)?));
                    strays.extend_from_slice(obd.strays());
                }
                answered(codes.iter().map(|(_, units)| units.len()))?;
                Body::Codes { codes, named }
            }
            Job::ObdInfo => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let supported = obd.supported_info_types().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                answered([supported.len()])?;
                let mut info = Info {
                    obd,
                    supported: &supported,
                    strays: &mut strays,
                };
                let vin = info.read(INFO_VIN, Obd::vin).map_err(diag)?;
                let calibration_ids = info
                    .read(INFO_CALIBRATION_IDS, Obd::calibration_ids)
                    .map_err(diag)?;
                let verification_numbers = info
                    .read(
                        INFO_CALIBRATION_VERIFICATION_NUMBERS,
                        Obd::calibration_verification_numbers,
                    )
                    .map_err(diag)?;
                let names = info.read(INFO_ECU_NAME, Obd::ecu_name).map_err(diag)?;
                Body::Info {
                    supported,
                    vin,
                    calibration_ids,
                    verification_numbers,
                    names,
                }
            }
            Job::UdsData {
                target,
                identifiers,
            } => {
                let mut uds = Uds::new(&mut paced, target).map_err(diag)?;
                let mut records = Vec::new();
                for identifier in identifiers {
                    let record = match uds.read_data_by_identifier(identifier) {
                        // The driver failing is not about this identifier.
                        Err(obdkit_diag::Error::Driver(error)) => return Err(driver(error)),
                        other => other,
                    };
                    strays.extend_from_slice(uds.strays());
                    records.push((identifier, record));
                }
                Body::UdsData { target, records }
            }
            Job::UdsDtcs { target, mask } => {
                let mut uds = Uds::new(&mut paced, target).map_err(diag)?;
                let list = uds.dtcs_by_status(DtcStatus(mask));
                strays.extend_from_slice(uds.strays());
                match list {
                    Ok(list) => Body::UdsDtcs { target, mask, list },
                    Err(error) => {
                        return Err(with_strays(
                            Failure::diag(&error, privacy),
                            &strays,
                            privacy,
                        ))
                    }
                }
            }
            Job::Values(plan) => {
                let readings = plan.read(&mut paced);
                strays = readings.strays;
                stopped = readings
                    .stopped
                    .map(|error| Failure::driver(&error, privacy));
                Body::Values(readings.readings)
            }
        };
        Ok(Report {
            protocol: Some(bus.protocol),
            body,
            strays,
            stopped,
        })
    }

    /// Runs a job that does not need the adapter (see [`Job::needs_adapter`]): a `values`
    /// job whose every value has an error before anything is sent.
    pub fn run_without_adapter(self, protocol: Protocol) -> Result<Report<'d>, Failure> {
        match self {
            Job::Values(plan) if plan.requests().next().is_none() => {
                let readings = plan.read(&mut Unopened);
                Ok(Report {
                    protocol: Some(protocol),
                    body: Body::Values(readings.readings),
                    strays: readings.strays,
                    stopped: None,
                })
            }
            _ => Err(Failure::input("the command needs the adapter")),
        }
    }
}

/// The transport of a job that does not open the adapter. It is never asked to carry a
/// request, and refuses one.
struct Unopened;

impl Transport for Unopened {
    fn request(
        &mut self,
        _: &CanTarget,
        _: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        Err(obdkit_stn::Error::InvalidCommand(
            "the adapter is not open".into(),
        ))
    }
}

/// Information types of service 09 that `obd-info` reads.
const INFO_VIN: u8 = 0x02;
const INFO_CALIBRATION_IDS: u8 = 0x04;
const INFO_CALIBRATION_VERIFICATION_NUMBERS: u8 = 0x06;
const INFO_ECU_NAME: u8 = 0x0A;

/// Reads information types of service 09 that some control unit lists as supported.
struct Info<'o, 't, T: Transport + ?Sized> {
    obd: Obd<'t, T>,
    /// The answers to the requests for supported information types.
    supported: &'o [UnitResult<Supported>],
    strays: &'o mut Vec<Stray>,
}

impl<'t, T: Transport + ?Sized> Info<'_, 't, T> {
    /// Reads `info_type` with `read` if a control unit lists it, and notes the control
    /// units that list it and did not answer.
    fn read<V>(
        &mut self,
        info_type: u8,
        read: impl FnOnce(&mut Obd<'t, T>) -> obdkit_diag::Result<Vec<UnitResult<V>>>,
    ) -> obdkit_diag::Result<InfoType<V>> {
        let listing: Vec<CanId> = self
            .supported
            .iter()
            .filter(|unit| matches!(&unit.result, Ok(types) if types.contains(info_type)))
            .map(|unit| unit.unit)
            .collect();
        if listing.is_empty() {
            return Ok(InfoType::NotSupported);
        }
        let units = read(&mut self.obd)?;
        self.strays.extend_from_slice(self.obd.strays());
        let missing = listing
            .into_iter()
            .filter(|listed| units.iter().all(|unit| unit.unit != *listed))
            .collect();
        Ok(InfoType::Asked { units, missing })
    }
}

/// `failure` with the messages that were set aside during the exchange, which may
/// explain it.
fn with_strays(failure: Failure, strays: &[Stray], privacy: &Privacy) -> Failure {
    if strays.is_empty() {
        return failure;
    }
    let mut message = failure.message;
    message.push_str("\nSet aside (messages that do not answer what was asked):");
    for stray in strays {
        message.push_str(&format!(
            "\n  {}: {}",
            stray.unit,
            privacy.hex(&stray.message)
        ));
    }
    Failure::new(failure.kind, message)
}

/// Fails when no control unit answered any of the requests of a command, given how many
/// answered each.
fn answered(counts: impl IntoIterator<Item = usize>) -> Result<(), Failure> {
    if counts.into_iter().all(|count| count == 0) {
        return Err(Failure::no_answer());
    }
    Ok(())
}

/// The OBD functional address with identifiers as long as the protocol's.
pub(crate) fn obd_target(protocol: Protocol) -> CanTarget {
    match protocol.id_bits() {
        IdBits::Eleven => CanTarget::obd_functional(),
        IdBits::TwentyNine => CanTarget::obd_functional_29bit(),
    }
}

/// The target for one control unit named on the command line.
fn control_unit(request: CanId, response: CanId, protocol: Protocol) -> Result<CanTarget, Failure> {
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
    Ok(target)
}

/// Where the answers of `target` come from, in words.
pub(crate) fn responders(target: &CanTarget) -> String {
    match target.responders() {
        Responders::One(id) => id.to_string(),
        Responders::ObdFunctional => "7E8 to 7EF".into(),
        Responders::ObdFunctional29Bit => "18DAF100 to 18DAF1FF".into(),
    }
}

/// Request bytes as hex digits separated by spaces. Requests hold no identifiers of a
/// person or a vehicle, so they are not masked.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the results of one request to the functional address hold a failure: nobody
/// answered, or a control unit's answer is an error.
pub(crate) fn failures<T>(units: &[UnitResult<T>]) -> (usize, usize) {
    if units.is_empty() {
        return (1, 1);
    }
    let failed = units.iter().filter(|unit| unit.result.is_err()).count();
    (failed, units.len())
}
