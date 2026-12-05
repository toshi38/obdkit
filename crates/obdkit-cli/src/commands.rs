//! The commands: from a parsed command line to a [`Report`].
//!
//! A [`Job`] is a command with everything worked out that can be worked out before the
//! adapter is opened: the target, and for `values` every request. [`Job::run`] then asks
//! through the diagnostic services layer and collects what comes back.

use crate::args::Command;
use crate::device::{describe_protocol, Device, Paced};
use crate::failure::Failure;
use crate::privacy::Privacy;
use crate::reader::Plan;
use crate::report::{Body, Report};
use obdkit_defs::Definitions;
use obdkit_diag::obd::CodeKind;
use obdkit_diag::{DtcStatus, Obd, Uds, UnitResult};
use obdkit_stn::{CanId, CanTarget, IdBits, Protocol, ReadRequest, Responders};
use std::time::Duration;

/// A command that is ready to run.
pub enum Job<'d> {
    Adapter,
    ObdPids,
    ObdData(Vec<u8>),
    ObdCodes(Vec<CodeKind>),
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
    /// command. Nothing is opened or sent.
    pub fn prepare(
        command: &Command,
        protocol: Option<Protocol>,
        definitions: Option<&'d Definitions>,
    ) -> Result<Job<'d>, Failure> {
        let needs_protocol = || Failure::usage("the command needs --protocol");
        Ok(match command {
            Command::Help | Command::Adapter => Job::Adapter,
            Command::ObdPids => Job::ObdPids,
            Command::ObdData(pids) => Job::ObdData(pids.clone()),
            Command::ObdCodes(kinds) => Job::ObdCodes(kinds.clone()),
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

    /// What the job will send to, in words, one line each. Empty for a job that sends
    /// nothing to a vehicle.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        let mut lines = vec![format!("protocol {}", describe_protocol(protocol))];
        match self {
            Job::Adapter => return Vec::new(),
            Job::ObdPids | Job::ObdData(_) | Job::ObdCodes(_) | Job::ObdInfo => {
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
                if targets.is_empty() {
                    lines.push("no request can be sent for the chosen values".into());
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
    pub fn run<D: Device>(
        self,
        device: &mut D,
        bus: Option<Bus>,
        privacy: &Privacy,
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
                }),
                _ => Err(Failure::usage("the command needs --protocol")),
            };
        };
        let diag = |error: obdkit_diag::Error| Failure::diag(&error, privacy);
        let mut paced = Paced::new(device, bus.interval);
        let mut strays = Vec::new();
        let body = match self {
            Job::Adapter => return Err(Failure::usage("adapter does not take --protocol")),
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
            Job::ObdCodes(kinds) => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let mut codes = Vec::new();
                for kind in kinds {
                    codes.push((kind, obd.trouble_codes(kind).map_err(diag)?));
                    strays.extend_from_slice(obd.strays());
                }
                answered(codes.iter().map(|(_, units)| units.len()))?;
                Body::Codes(codes)
            }
            Job::ObdInfo => {
                let mut obd = Obd::with_target(&mut paced, obd_target(bus.protocol));
                let vin = obd.vin().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                let calibration_ids = obd.calibration_ids().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                let verification_numbers = obd.calibration_verification_numbers().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                let names = obd.ecu_name().map_err(diag)?;
                strays.extend_from_slice(obd.strays());
                answered([
                    vin.len(),
                    calibration_ids.len(),
                    verification_numbers.len(),
                    names.len(),
                ])?;
                Body::Info {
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
                Body::UdsDtcs {
                    target,
                    mask,
                    list: list.map_err(diag)?,
                }
            }
            Job::Values(plan) => {
                let readings = plan.read(&mut paced).map_err(driver)?;
                strays = readings.strays;
                Body::Values(readings.readings)
            }
        };
        Ok(Report {
            protocol: Some(bus.protocol),
            body,
            strays,
        })
    }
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
