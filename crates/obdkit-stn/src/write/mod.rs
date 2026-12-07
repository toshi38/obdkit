//! Writing to a vehicle: the operations, the plan and the executor.
//!
//! A write is a request that is not on the read-only list of
//! [`ReadRequest`](crate::ReadRequest). The driver sends one in exactly one way, which
//! `docs/write-gate.md` calls the gate: identify, plan, confirm, execute.
//!
//! - [`operations`] is the list of what can be done. It has one entry, of stage 1:
//!   clearing the stored trouble codes of one control unit with UDS service 14. An
//!   [`Operation`] cannot be made outside this module, and no function takes bytes.
//! - [`Connected::identify`] listens for a second tester, then reads the vehicle
//!   identification number and the identification of one control unit, with read-only
//!   requests. A [`UnitTarget`] is one control unit: a functional address is not one.
//! - [`Connected::plan`] reads the value the operation would change, twice, checks
//!   the supply voltage, the session, the speed and the host's power, and binds the
//!   operation to that vehicle and unit as a [`Plan`] with a [`Digest`]. A dry run
//!   stops there and keeps the plan's record ([`Plan::save`]).
//! - [`Plan::confirm`] takes the digest a dry run showed, finds that dry run in the
//!   record store, has the store copy it to its mirror and has a person type the
//!   confirmation. It returns a [`ConfirmedPlan`].
//! - [`Connected::execute`] is the only function that sends a state-changing request.
//!   It takes the confirmed plan by value, records its intent, writes the request
//!   once, reads the value back and returns an [`Outcome`] for every path.
//!
//! What the gate cannot know itself it asks of its caller through three traits:
//! [`Records`] (the record store on disk), [`Operator`] (the person) and [`Host`] (the
//! computer's power). [`store::Store`] is the record store on disk, which the
//! command-line tool uses, and the tool implements the other two.
//!
//! **Nothing here has been sent to a vehicle or to a real adapter.** Every part has
//! run against the simulated adapter only. The operation's list of unit types is
//! empty, so no control unit can be written to until a reviewed change lists one with
//! its evidence (`docs/write-gate.md`, G4.3 and decision D8).
//!
//! # What cannot be written outside this module
//!
//! The request of a write is private to the crate, so it cannot be named:
//!
//! ```compile_fail
//! use obdkit_stn::write::WriteRequest;
//! ```
//!
//! A plan and a confirmed plan are made by the gate only, and are used up by it:
//!
//! ```
//! use obdkit_stn::write::{ConfirmedPlan, Plan};
//! fn holds(_: &Plan, _: &ConfirmedPlan) {}
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! fn twice(plan: &Plan) -> Plan {
//!     plan.clone()
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::ConfirmedPlan;
//! fn twice(plan: &ConfirmedPlan) -> ConfirmedPlan {
//!     plan.clone()
//! }
//! ```
//!
//! A confirmed plan is the plan and the saved value of its dry run, and neither field
//! can be set from outside. The first of these two differs from the second only in
//! making the value:
//!
//! ```
//! use obdkit_stn::write::ConfirmedPlan;
//! fn pass_on(confirmed: ConfirmedPlan) -> ConfirmedPlan {
//!     confirmed
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{ConfirmedPlan, Plan};
//! fn skip_the_confirmation(plan: Plan, previewed: Vec<u8>) -> ConfirmedPlan {
//!     ConfirmedPlan { plan, previewed }
//! }
//! ```
//!
//! A plan is read through its report, and no field of it can be read or set from
//! outside: not the gate, the operation, the vehicle, the unit, the saved answer or
//! the report itself. It holds no request bytes. Each `compile_fail` below differs
//! from the compiling block before it only in reading a field in place of the report:
//!
//! ```
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = plan.report();
//!     (report.operation, report.vin.clone(), report.request_id, report.saved.clone())
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = plan.report();
//!     (plan.operation.name(), report.vin.clone(), report.request_id, report.saved.clone())
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = plan.report();
//!     (report.operation, plan.vehicle.vin().to_owned(), report.request_id, report.saved.clone())
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = plan.report();
//!     (report.operation, report.vin.clone(), plan.target.request_id(), report.saved.clone())
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = plan.report();
//!     (report.operation, report.vin.clone(), report.request_id, plan.codes_answer.clone())
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! use obdkit_stn::CanId;
//! fn read(plan: &Plan) -> (&'static str, String, CanId, Vec<u8>) {
//!     let report = &plan.report;
//!     (report.operation, report.vin.clone(), report.request_id, report.saved.clone())
//! }
//! ```
//!
//! The gate a plan was made in is not to be had either, through a field or a
//! function. The second of these differs from the first only in that:
//!
//! ```
//! use obdkit_stn::write::Plan;
//! fn number(plan: &Plan) -> u64 {
//!     u64::from(plan.report().version)
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! fn number(plan: &Plan) -> u64 {
//!     plan.gate
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! fn number(plan: &Plan) -> u64 {
//!     plan.gate()
//! }
//! ```
//!
//! A confirmed plan gives nothing of itself to read, not its plan and not the saved
//! value, through a field or a function:
//!
//! ```
//! use obdkit_stn::write::ConfirmedPlan;
//! fn read(confirmed: &ConfirmedPlan) -> &ConfirmedPlan {
//!     confirmed
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{ConfirmedPlan, Plan};
//! fn read(confirmed: &ConfirmedPlan) -> &Plan {
//!     &confirmed.plan
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{ConfirmedPlan, Plan};
//! fn read(confirmed: &ConfirmedPlan) -> &Plan {
//!     confirmed.plan()
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::ConfirmedPlan;
//! fn read(confirmed: &ConfirmedPlan) -> &[u8] {
//!     &confirmed.previewed
//! }
//! ```
//!
//! The adapter a gate holds cannot be taken out of it, to be used beside it:
//!
//! ```
//! use obdkit_stn::write::{Connected, Vehicle};
//! fn vehicle<'a>(unit: &'a Connected<'_>) -> &'a Vehicle {
//!     unit.vehicle()
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Connected;
//! use obdkit_stn::Adapter;
//! fn adapter<'a>(unit: Connected<'a>) -> &'a mut Adapter {
//!     unit.adapter
//! }
//! ```
//!
//! A target for a write is one control unit, and is not a target of a read request
//! that could be functional:
//!
//! ```
//! use obdkit_stn::write::UnitTarget;
//! use obdkit_stn::{CanId, CanTarget};
//! let engine = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap())?;
//! let unit = UnitTarget::iso15765(engine)?;
//! assert!(UnitTarget::iso15765(CanTarget::obd_functional()).is_err());
//! # let _ = unit;
//! # Ok::<(), obdkit_stn::Error>(())
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Connected;
//! use obdkit_stn::{Adapter, CanTarget};
//! fn identify(adapter: &mut Adapter, records: &mut dyn obdkit_stn::write::Records) {
//!     let _ = Connected::identify(adapter, CanTarget::obd_functional(), records);
//! }
//! ```
//!
//! `execute` takes a confirmed plan and nothing that carries bytes:
//!
//! ```
//! use obdkit_stn::write::{ConfirmedPlan, Connected, Host, Outcome, Records};
//! fn run(unit: Connected<'_>, plan: ConfirmedPlan, records: &mut dyn Records, host: &mut dyn Host) -> Outcome {
//!     unit.execute(plan, records, host)
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{Connected, Host, Outcome, Plan, Records};
//! fn run(unit: Connected<'_>, plan: Plan, records: &mut dyn Records, host: &mut dyn Host) -> Outcome {
//!     unit.execute(plan, records, host)
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{Connected, Host, Outcome, Records};
//! fn run(unit: Connected<'_>, records: &mut dyn Records, host: &mut dyn Host) -> Outcome {
//!     unit.execute(&[0x14u8, 0xFF, 0xFF, 0xFF][..], records, host)
//! }
//! ```
//!
//! And the adapter has no function that sends a write:
//!
//! ```compile_fail
//! use obdkit_stn::Adapter;
//! fn send(adapter: &mut Adapter) {
//!     let _ = adapter.send_write(&[0x14u8, 0xFF, 0xFF, 0xFF][..]);
//! }
//! ```

mod digest;
mod execute;
mod gate;
mod operation;
mod run;
mod sealed;
pub mod store;

#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod store_tests;

pub use digest::Digest;
pub use execute::ConfirmedPlan;
pub use gate::{Connected, Plan};
pub use operation::{operation, operations, Operation, Source, Stage, UnitType};
pub use run::{dry_run, execute, resolve, DryRun, Surroundings};
pub(crate) use sealed::WriteRequest;

use crate::adapter::{CanId, CanTarget, Responders};
use crate::error::{Error, Result};
use crate::framing::Framing;
use crate::raw::RawProtocol;
use std::io;

/// The lowest voltage at the adapter at which a stage 1 write is made, in volts.
pub const ADAPTER_VOLTAGE_FLOOR: f32 = 12.2;
/// The highest voltage, at the adapter or at a control unit, at which a write is made.
pub const VOLTAGE_CEILING: f32 = 15.0;
/// The most the adapter's readings may differ from each other.
pub const ADAPTER_VOLTAGE_SPREAD: f32 = 0.3;
/// The lowest voltage a control unit may report.
pub const UNIT_VOLTAGE_FLOOR: f32 = 12.0;
/// The most a control unit's voltage may differ from the adapter's.
pub const UNIT_VOLTAGE_DIFFERENCE: f32 = 0.7;
/// The lowest charge of the host's battery, in percent, when it is not on mains power.
pub const HOST_BATTERY_FLOOR: u8 = 50;

/// Where a control unit is reached. It is always a single control unit: a functional
/// address is not representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitTarget(Where);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Where {
    /// ISO 15765: one control unit by request and response identifier.
    Iso15765 { target: CanTarget, response: CanId },
    /// A framing on raw CAN: the preset, the framing, the unit's address inside it and
    /// the identifier it answers on. Requests go out on the framing's one identifier.
    Raw {
        protocol: RawProtocol,
        framing: Framing,
        unit: u8,
        answers: CanId,
    },
}

impl UnitTarget {
    /// The control unit `target` names. Refused for a functional address, which
    /// reaches every unit that listens there.
    pub fn iso15765(target: CanTarget) -> Result<UnitTarget> {
        match target.responders() {
            Responders::One(response) => Ok(UnitTarget(Where::Iso15765 { target, response })),
            Responders::ObdFunctional | Responders::ObdFunctional29Bit => {
                Err(Error::RequestRefused(format!(
                    "{} is a functional address: a write goes to one control unit",
                    target.request_id()
                )))
            }
        }
    }

    /// The control unit at address `unit` of `framing` on the raw preset `protocol`,
    /// which answers on `answers`. Refused if the framing is not defined on the
    /// preset or the identifier is not as long as the preset's.
    ///
    /// No operation is listed for a framing, so the gate refuses such a target when it
    /// is identified. The form exists so that a write on a framing has its place.
    pub fn raw(
        protocol: RawProtocol,
        framing: Framing,
        unit: u8,
        answers: CanId,
    ) -> Result<UnitTarget> {
        if !framing.is_defined_on(protocol) {
            return Err(Error::RequestRefused(format!(
                "the framing {framing:?} is not defined on preset {}",
                protocol.preset()
            )));
        }
        if answers.bits() != protocol.id_bits() || answers == framing.request_id() {
            return Err(Error::RequestRefused(format!(
                "{answers} is not an identifier a unit of the framing {framing:?} answers on"
            )));
        }
        Ok(UnitTarget(Where::Raw {
            protocol,
            framing,
            unit,
            answers,
        }))
    }

    /// The identifier requests to the unit go out on.
    pub fn request_id(&self) -> CanId {
        match self.0 {
            Where::Iso15765 { target, .. } => target.request_id(),
            Where::Raw { framing, .. } => framing.request_id(),
        }
    }

    /// The identifier the unit answers on.
    pub fn response_id(&self) -> CanId {
        match self.0 {
            Where::Iso15765 { response, .. } => response,
            Where::Raw { answers, .. } => answers,
        }
    }

    /// The unit's address inside a framing, for a unit on raw CAN.
    pub fn framing_address(&self) -> Option<(Framing, u8)> {
        match self.0 {
            Where::Iso15765 { .. } => None,
            Where::Raw { framing, unit, .. } => Some((framing, unit)),
        }
    }

    /// The request target of an ISO 15765 unit.
    pub(crate) fn can_target(&self) -> Option<CanTarget> {
        match self.0 {
            Where::Iso15765 { target, .. } => Some(target),
            Where::Raw { .. } => None,
        }
    }
}

/// A typed parameter of an operation. No operation of stage 1 takes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Value {
    /// The operation has no parameter.
    None,
}

/// The tool that runs the gate: part of what a plan digest covers, so that a rebuilt
/// tool does not execute a plan another build previewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    /// The version of the tool.
    pub version: String,
    /// The commit the tool was built from: 40 hex digits. Anything else (a build from
    /// changed sources, or with no commit known) can make a dry run and cannot
    /// execute.
    pub commit: String,
}

impl Tool {
    /// Whether the commit is 40 lower case hex digits, the form of a build from
    /// committed sources.
    pub fn is_from_a_commit(&self) -> bool {
        self.commit.len() == 40
            && self
                .commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
}

/// The vehicle the bus says is connected. Built only by [`Connected::identify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vehicle {
    vin: String,
}

impl Vehicle {
    pub(super) fn new(vin: String) -> Vehicle {
        Vehicle { vin }
    }

    /// The vehicle identification number, in full. It belongs in the record under
    /// `local/` and nowhere else.
    pub fn vin(&self) -> &str {
        &self.vin
    }

    /// The last six characters of the vehicle identification number, which is what is
    /// shown and what the confirmation asks for.
    pub fn vin_tail(&self) -> &str {
        &self.vin[self.vin.len() - 6..]
    }
}

/// The control unit the bus says is connected, with what it reports of itself. Built
/// only by [`Connected::identify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlUnit {
    pub(super) target: UnitTarget,
    pub(super) part_number: Vec<u8>,
    pub(super) software_number: Option<Vec<u8>>,
    pub(super) software_version: Option<Vec<u8>>,
    pub(super) hardware_number: Option<Vec<u8>>,
    pub(super) serial_number: Option<Vec<u8>>,
}

impl ControlUnit {
    /// Where the unit is reached.
    pub fn target(&self) -> UnitTarget {
        self.target
    }

    /// Data identifier F187, the spare part number, as the unit sent it.
    pub fn part_number(&self) -> &[u8] {
        &self.part_number
    }

    /// Data identifier F188, the software number, if the unit reports one.
    pub fn software_number(&self) -> Option<&[u8]> {
        self.software_number.as_deref()
    }

    /// Data identifier F189, the software version, if the unit reports one.
    pub fn software_version(&self) -> Option<&[u8]> {
        self.software_version.as_deref()
    }

    /// Data identifier F191, the hardware number, if the unit reports one.
    pub fn hardware_number(&self) -> Option<&[u8]> {
        self.hardware_number.as_deref()
    }

    /// Data identifier F18C, the serial number, if the unit reports one. It belongs in
    /// the record under `local/` and nowhere else.
    pub fn serial_number(&self) -> Option<&[u8]> {
        self.serial_number.as_deref()
    }
}

/// The requirement of `docs/write-gate.md` that a refusal rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rule {
    /// No listed operation can be made for this target.
    NoOperation,
    /// G4.9: a frame was heard on an identifier a tester sends on.
    SecondTester,
    /// G4.9: the bus could not be listened to.
    ListenFailed,
    /// G4.1: no vehicle identification number could be read, or two disagree.
    Vehicle,
    /// G4.2: the unit did not report a part number and a software number or version.
    UnitIdentity,
    /// G4.3: the unit's type is not on the operation's list.
    UnitNotListed,
    /// G4.5: the unit does not report its default session.
    Session,
    /// G4.8, G5.2: the vehicle is not listed as one that may be written to, or the
    /// record store is not the one its entry names.
    NotApproved,
    /// Section 8: an earlier write to this vehicle has no recorded outcome.
    Unresolved,
    /// G2.1: the value could not be read twice with the same bytes.
    Value,
    /// The value shows that there is nothing for the operation to do.
    NothingToDo,
    /// G2.4: the value differs from the one the dry run saved.
    ValueChanged,
    /// G3.1, G3.3, G3.6: the adapter's voltage reading.
    AdapterVoltage,
    /// G3.2: the control unit's voltage reading.
    UnitVoltage,
    /// G3.5: the host's power.
    HostPower,
    /// G4.10: the vehicle is moving, or its speed cannot be read.
    Moving,
    /// The tool was not built from a commit.
    Tool,
    /// G5.2: no dry run record for the digest.
    NoDryRun,
    /// G5.3: the digest of the fresh reads is not the one given.
    DigestDiffers,
    /// G5.5: the digest has been used.
    DigestUsed,
    /// Section 7: the mirror copy.
    Mirror,
    /// G5.6: the confirmation was not typed.
    Confirmation,
    /// G2.2, G9.2: a record could not be made durable.
    Audit,
    /// G6.5 and every failure of the driver before the write: the adapter was not
    /// idle, was not set up, restarted, or a read failed.
    Adapter,
    /// G6.4: a restarted adapter read the whole write line and refused it.
    AdapterRestarted,
}

/// Why nothing that changes state was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The requirement that was not met.
    pub rule: Rule,
    /// The reason, with the measured values. It quotes no line of the adapter and no
    /// byte of an answer.
    pub why: String,
}

impl Refusal {
    pub(super) fn new(rule: Rule, why: impl Into<String>) -> Refusal {
        Refusal {
            rule,
            why: why.into(),
        }
    }
}

/// The step of a write sequence that sent a state-changing request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// The write itself.
    Write,
}

/// What the value read back after a write showed, held against the value saved before
/// it and the value the operation expects after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBack {
    /// Byte for byte the value saved before the write.
    Unchanged,
    /// Byte for byte the value saved before the write, read after a write that the
    /// control unit may still have been at work on: its own last frame was "response
    /// pending", or the adapter stopped listening in a way of its own (no prompt, a
    /// restart, a protocol search, an error message). A unit may take longer than
    /// the operation's limit, so this is not an outcome: the write stays without one,
    /// and the value is read again later with `resolve`.
    UnchangedTooSoon,
    /// The value the operation expects after the write.
    AsExpected,
    /// Neither: these bytes.
    Other(Vec<u8>),
    /// The value could not be read. The text says why, in the gate's own words.
    Unreadable(String),
}

/// A control unit that answered a read over the functional address after the adapter
/// may have sent a request there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherUnit {
    /// The identifier it answered from.
    pub id: u32,
    /// How many trouble codes it reports with a stored status bit, or why its answer
    /// could not be read as a list of codes.
    pub stored_codes: std::result::Result<usize, String>,
}

/// How a write ended. Every path of [`Connected::execute`] returns one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing state-changing was sent.
    Refused(Refusal),
    /// The control unit answered the write with a negative response. `read_back` says
    /// what it holds.
    Rejected {
        step: Step,
        nrc: u8,
        read_back: ReadBack,
    },
    /// Written, and read back as the operation expects.
    Verified,
    /// The control unit confirmed the write, and the value read back is not the
    /// expected one: [`ReadBack::Unchanged`] or [`ReadBack::Other`].
    Mismatch { read_back: ReadBack },
    /// The request may have been sent and the outcome is not known from the answer.
    /// `read_back` says what the unit holds, if that could be read.
    Unknown {
        step: Step,
        /// What happened, in words that quote nothing the adapter printed.
        what: &'static str,
        read_back: ReadBack,
        /// After an adapter that restarted may have sent the request on the functional
        /// address: what the units that answer there hold. `None` when nothing points
        /// to that. An error when they could not be asked.
        others: Option<std::result::Result<Vec<OtherUnit>, String>>,
    },
}

impl ReadBack {
    /// Whether what was read back is an outcome of the write: not when the value
    /// could not be read, and not when it was read unchanged too soon.
    pub fn is_an_outcome(&self) -> bool {
        !matches!(self, ReadBack::Unreadable(_) | ReadBack::UnchangedTooSoon)
    }
}

/// What `resolve` found for a write whose outcome was not recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// What the control unit holds, held against the value saved before the write.
    pub found: ReadBack,
}

/// One planned frame: the identifier it goes to and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRequest {
    pub to: CanId,
    pub bytes: Vec<u8>,
}

/// One trouble code as a control unit reports it: three bytes and a status byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredCode {
    pub code: [u8; 3],
    pub status: u8,
}

/// What a dry run shows: everything a plan binds, in the order of
/// `docs/write-gate.md`, G1.2. Plain data. The vehicle identification number and the
/// serial number are here in full, for the record. What prints them masks them.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub operation: &'static str,
    pub version: u32,
    pub stage: u8,
    pub summary: &'static str,
    pub costs: Vec<&'static str>,
    pub irreversible: bool,
    pub tool: Tool,
    pub vin: String,
    /// Where the vehicle identification number was read from.
    pub vin_sources: Vec<&'static str>,
    pub request_id: CanId,
    pub response_id: CanId,
    pub part_number: Vec<u8>,
    pub software_number: Option<Vec<u8>>,
    pub software_version: Option<Vec<u8>>,
    pub hardware_number: Option<Vec<u8>>,
    pub serial_number: Option<Vec<u8>>,
    /// The evidence the operation's list has for this unit type, or `None` when the
    /// type is not listed, in which case the plan cannot be executed.
    pub unit_evidence: Option<&'static str>,
    /// The state-changing requests, in order, with every byte.
    pub requests: Vec<PlannedRequest>,
    /// Every code the unit reports, with its status.
    pub codes: Vec<StoredCode>,
    /// How many of them have a stored status bit, which is what the operation erases.
    pub stored: usize,
    /// How many snapshot and extended data answers were saved with them.
    pub saved_records: usize,
    /// The saved value: every answer read under G2.1, in one piece.
    pub saved: Vec<u8>,
    /// The SHA-256 of the saved value.
    pub saved_sha256: Digest,
    /// The value expected after, in words.
    pub expected_after: &'static str,
    /// The random value drawn for this plan, which is part of the digest.
    pub nonce: [u8; 16],
    /// The adapter's voltage readings, in volts, in the order they were taken.
    pub adapter_voltages: Vec<f32>,
    /// The voltage each control unit reports over the legislated address, by the
    /// identifier it answered from. Empty when none reports one.
    pub unit_voltages: Vec<(u32, f32)>,
    /// The vehicle speed each control unit reports, in km/h.
    pub speeds: Vec<(u32, u8)>,
    pub host_power: Power,
    pub sources: Vec<Source>,
    /// What the dry run cannot show, and what follows from the order on a vehicle.
    pub notes: Vec<&'static str>,
    /// The parts the digest covers, each with its own SHA-256, so that a later run
    /// can say which part differs.
    pub parts: Vec<(&'static str, Digest)>,
    pub digest: Digest,
}

/// The host's power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// On mains power.
    Mains,
    /// On its battery, at this charge in percent.
    Battery { percent: u8 },
}

/// One value of a [`Record`].
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Text(String),
    Bytes(Vec<u8>),
    Number(f64),
    Flag(bool),
    List(Vec<Field>),
}

/// One line of the audit record: what happened, with its values. The store adds the
/// time and the chain of hashes. A record holds the bytes of requests and answers in
/// full, and identifiers in full: it is written under `local/` and nowhere else.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// What happened: `listen`, `exchange`, `identity`, `voltage`, `plan`, `saved`,
    /// `refused`, `confirmed`, `intent`, `write`, `read-back`, `outcome`, `resolved`.
    pub kind: &'static str,
    pub fields: Vec<(&'static str, Field)>,
}

impl Record {
    pub(super) fn new(kind: &'static str) -> Record {
        Record {
            kind,
            fields: Vec::new(),
        }
    }

    pub(super) fn text(mut self, name: &'static str, value: impl Into<String>) -> Record {
        self.fields.push((name, Field::Text(value.into())));
        self
    }

    pub(super) fn bytes(mut self, name: &'static str, value: &[u8]) -> Record {
        self.fields.push((name, Field::Bytes(value.to_vec())));
        self
    }

    pub(super) fn number(mut self, name: &'static str, value: f64) -> Record {
        self.fields.push((name, Field::Number(value)));
        self
    }

    pub(super) fn flag(mut self, name: &'static str, value: bool) -> Record {
        self.fields.push((name, Field::Flag(value)));
        self
    }

    pub(super) fn list(mut self, name: &'static str, value: Vec<Field>) -> Record {
        self.fields.push((name, Field::List(value)));
        self
    }

    /// The field called `name`, if the record has it.
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, value)| value)
    }
}

/// What a dry run found in the record store for a digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previewed {
    /// The value the dry run saved, as it is on disk.
    pub saved: Vec<u8>,
    /// The parts the dry run's digest covered, each with its SHA-256.
    pub parts: Vec<(String, Digest)>,
    /// The random value that dry run drew for its plan.
    pub nonce: [u8; 16],
}

/// The record store, as the gate uses it (`docs/write-gate.md`, G4.8, G5 and
/// section 7). [`store::Store`] keeps it on disk, under `local/` for the command-line
/// tool.
///
/// A vehicle is named by its identification number in full, which the store keeps
/// under `local/` and nowhere else. Every function that returns an error refuses the
/// step it stands before. A message is shown to the person, so it holds no identifier
/// in full.
pub trait Records {
    /// The vehicle has been identified: from here on records belong to it.
    fn vehicle(&mut self, vin: &str) -> io::Result<()>;

    /// G4.8 and G5.2: the vehicle is listed as one that may be written to, with the
    /// serial number of the unit at `request_id` where the unit reports one, and the
    /// entry names this store.
    fn approve(
        &mut self,
        vin: &str,
        request_id: CanId,
        serial_number: Option<&[u8]>,
    ) -> std::result::Result<(), String>;

    /// Section 8: the record of an earlier write to this vehicle that has an intent
    /// and no outcome, if there is one.
    fn unresolved(&mut self, vin: &str) -> std::result::Result<Option<String>, String>;

    /// Appends one record and returns only after it is on disk.
    fn append(&mut self, record: &Record) -> io::Result<()>;

    /// Sixteen random bytes for one plan, from the operating system.
    fn nonce(&mut self) -> io::Result<[u8; 16]>;

    /// G2.2 and G5.2: keeps the record of a dry run, with its report and its saved
    /// value, and returns only after all of it is on disk.
    fn save(&mut self, report: &Report) -> io::Result<()>;

    /// G5.2: the dry run record for `digest` in this vehicle's directory, after its
    /// chain of hashes and the SHA-256 of its saved value have been checked.
    fn previewed(&mut self, vin: &str, digest: &Digest) -> std::result::Result<Previewed, String>;

    /// G5.5: whether an execute has been started with `digest`.
    fn used(&mut self, vin: &str, digest: &Digest) -> std::result::Result<bool, String>;

    /// Section 7: copies the dry run record for `digest` to the mirror, reads the
    /// copy back and compares it.
    fn mirror(&mut self, vin: &str, digest: &Digest) -> std::result::Result<(), String>;

    /// G5.5 and G9.2: marks `digest` used and appends the intent record, and returns
    /// only after both are on disk. An error if the digest was marked before.
    fn intent(&mut self, vin: &str, digest: &Digest, intent: &Record) -> io::Result<()>;
}

/// What the gate asks a person to type (`docs/write-gate.md`, G5.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    /// The name of the operation.
    pub operation: &'static str,
    /// The last six characters of the vehicle identification number.
    pub vin_tail: String,
    /// Whether the operation cannot be undone.
    pub irreversible: bool,
    /// The digest that was given.
    pub digest: Digest,
}

impl Confirmation {
    /// The line that has to be typed: the operation name, a space and the last six
    /// characters of the vehicle identification number.
    pub fn expected(&self) -> String {
        format!("{} {}", self.operation, self.vin_tail)
    }
}

/// The person at the keyboard. An implementation reads from a terminal and from
/// nothing else: no argument, no environment variable, no file.
pub trait Operator {
    /// Has the operating system authenticate the person, before anything is asked of
    /// them. An error when that cannot be done or was not passed. It shows that
    /// someone who can authenticate as the account was present, and nothing more.
    fn authenticate(&mut self, confirmation: &Confirmation) -> std::result::Result<(), String>;

    /// Asks for the confirmation and returns the line that was typed, without its
    /// line ending. An error when no person can be asked.
    fn typed(&mut self, confirmation: &Confirmation) -> std::result::Result<String, String>;
}

/// The computer the tool runs on (`docs/write-gate.md`, G3.5).
pub trait Host {
    /// The host's power. An error when it cannot be read.
    fn power(&mut self) -> std::result::Result<Power, String>;

    /// Keeps the host from sleeping until [`Host::may_sleep`]. An error when that
    /// cannot be arranged.
    fn stay_awake(&mut self) -> std::result::Result<(), String>;

    /// Ends what [`Host::stay_awake`] started.
    fn may_sleep(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isotp::IdBits;

    fn standard(raw: u32) -> CanId {
        CanId::new(raw).unwrap()
    }

    fn extended(raw: u32) -> CanId {
        CanId::extended(raw).unwrap()
    }

    #[test]
    fn a_unit_target_is_one_control_unit_and_never_a_functional_address() {
        let engine = CanTarget::physical(standard(0x7E0), standard(0x7E8)).unwrap();
        let unit = UnitTarget::iso15765(engine).unwrap();
        assert_eq!(unit.request_id(), standard(0x7E0));
        assert_eq!(unit.response_id(), standard(0x7E8));
        assert_eq!(unit.framing_address(), None);
        assert_eq!(unit.can_target(), Some(engine));
        let long = CanTarget::physical(extended(0x18DA_10F1), extended(0x18DA_F110)).unwrap();
        let unit = UnitTarget::iso15765(long).unwrap();
        assert_eq!(unit.request_id().bits(), IdBits::TwentyNine);
        for functional in [
            CanTarget::obd_functional(),
            CanTarget::obd_functional_29bit(),
        ] {
            match UnitTarget::iso15765(functional) {
                Err(Error::RequestRefused(why)) => {
                    assert!(why.contains("functional address"), "{why}")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_unit_of_a_framing_is_named_on_the_presets_of_the_framing_only() {
        let answers = extended(0x0120_0021);
        let unit = UnitTarget::raw(
            RawProtocol::HsCan500Kbps29Bit,
            Framing::VolvoP1,
            0x50,
            answers,
        )
        .unwrap();
        assert_eq!(unit.request_id(), Framing::VolvoP1.request_id());
        assert_eq!(unit.response_id(), answers);
        assert_eq!(unit.framing_address(), Some((Framing::VolvoP1, 0x50)));
        assert_eq!(unit.can_target(), None);
        let refused = |protocol, answers| {
            matches!(
                UnitTarget::raw(protocol, Framing::VolvoP1, 0x50, answers),
                Err(Error::RequestRefused(_))
            )
        };
        assert!(refused(RawProtocol::HsCan500Kbps11Bit, standard(0x7E8)));
        assert!(refused(RawProtocol::HsCan500Kbps29Bit, standard(0x7E8)));
        assert!(refused(
            RawProtocol::HsCan500Kbps29Bit,
            Framing::VolvoP1.request_id()
        ));
    }

    #[test]
    fn a_tool_executes_only_when_built_from_a_commit() {
        let tool = |commit: &str| Tool {
            version: "0.1.0".into(),
            commit: commit.into(),
        };
        assert!(tool("0123456789abcdef0123456789abcdef01234567").is_from_a_commit());
        for commit in [
            "",
            "unknown",
            "0123456789abcdef0123456789abcdef01234567-dirty",
            "0123456789ABCDEF0123456789ABCDEF01234567",
            "0123456789abcdef0123456789abcdef0123456",
        ] {
            assert!(!tool(commit).is_from_a_commit(), "{commit}");
        }
    }

    #[test]
    fn the_confirmation_is_the_operation_and_the_end_of_the_identification_number() {
        let vehicle = Vehicle::new("ZZZS1MULATEDZZZZZ".into());
        assert_eq!(vehicle.vin_tail(), "DZZZZZ");
        let confirmation = Confirmation {
            operation: "clear-stored-trouble-codes",
            vin_tail: vehicle.vin_tail().into(),
            irreversible: true,
            digest: Digest::of(b""),
        };
        assert_eq!(confirmation.expected(), "clear-stored-trouble-codes DZZZZZ");
    }

    #[test]
    fn the_thresholds_are_the_ones_of_the_design() {
        assert_eq!(ADAPTER_VOLTAGE_FLOOR, 12.2);
        assert_eq!(VOLTAGE_CEILING, 15.0);
        assert_eq!(ADAPTER_VOLTAGE_SPREAD, 0.3);
        assert_eq!(UNIT_VOLTAGE_FLOOR, 12.0);
        assert_eq!(UNIT_VOLTAGE_DIFFERENCE, 0.7);
        assert_eq!(HOST_BATTERY_FLOOR, 50);
    }
}
