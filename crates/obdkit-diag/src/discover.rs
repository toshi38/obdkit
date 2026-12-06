//! Discovery: which control units answer on the selected protocol, and what identifies them.
//!
//! A [`Plan`] is the complete, ordered list of the requests discovery may send. It is
//! built before anything is transmitted and prints itself, so a caller can read every
//! request that could go out, and the frames the adapter may transmit by itself while the
//! plan runs. [`discover`] then works through the plan with a pause between requests and
//! returns a [`Report`]: every probe with what came back, every control unit heard from,
//! and every request that was sent.
//!
//! Three kinds of request are sent, all of them reads:
//!
//! - OBD service 01 PID 00 to the legislated functional address, once;
//! - UDS service 22 for an identification identifier (F180 to F1FF) to one control unit;
//! - OBD service 09 (information types 00, 02, 04 and 0A) to the functional address.
//!
//! Discovery runs on the protocol the caller selected and never selects one itself. A
//! control unit is listed because a message came from its identifier, never because of
//! where a message stood in a list. What it sent is kept behind [`Private`], which does
//! not print its content: serial numbers and vehicle identification numbers are personal
//! data.

use crate::error::{AnswerFault, Error, Result};
use crate::nrc::NegativeResponseCode;
use crate::obd::Obd;
use crate::transport::{exchange, Answer, Stray, Transport, UnitResult};
use crate::uds::Uds;
use obdkit_stn::{CanId, CanTarget, IdBits, Message, Protocol, ReadRequest, Responders};
use std::fmt;
use std::ops::RangeInclusive;
use std::time::Duration;

/// The identifier every physical probe reads: the active diagnostic session.
///
/// Its record is one byte, so a control unit answers with a single frame and the adapter
/// has no flow control frame to send. It is not personal data.
pub const PROBE_IDENTIFIER: u16 = 0xF186;

/// Vehicle manufacturer spare part number.
pub const SPARE_PART_NUMBER: u16 = 0xF187;
/// Vehicle manufacturer ECU software number.
pub const SOFTWARE_NUMBER: u16 = 0xF188;
/// Vehicle manufacturer ECU software version number.
pub const SOFTWARE_VERSION: u16 = 0xF189;
/// ECU serial number. Personal data, and not read unless the caller names it.
pub const SERIAL_NUMBER: u16 = 0xF18C;
/// Vehicle identification number. Personal data, and not read unless the caller names it.
pub const VIN: u16 = 0xF190;
/// Vehicle manufacturer ECU hardware number.
pub const HARDWARE_NUMBER: u16 = 0xF191;
/// ODX file identifier.
pub const ODX_FILE: u16 = 0xF19E;

/// The identifiers read from each control unit unless the caller chooses others: part,
/// software and hardware numbers. Nothing in the list is personal data.
pub const DEFAULT_IDENTIFIERS: [u16; 4] = [
    SPARE_PART_NUMBER,
    SOFTWARE_NUMBER,
    SOFTWARE_VERSION,
    HARDWARE_NUMBER,
];

/// The pause between two requests unless the caller chooses another.
pub const DEFAULT_PAUSE: Duration = Duration::from_millis(50);

/// The most identifiers a plan reads from each control unit.
pub const MAX_IDENTIFIERS: usize = 16;

/// The 11-bit request identifiers swept by default: the ones ISO 15765-4 gives the
/// legislated control units.
pub const DEFAULT_REQUESTS: RangeInclusive<u32> = 0x7E0..=0x7E7;

/// The 11-bit request identifiers of [`Sweep::AllRequests`], before the driver refuses the
/// ones that are never transmitted on.
pub const ALL_REQUESTS: RangeInclusive<u32> = 0x700..=0x7F7;

/// The most pairs [`Sweep::Pairs`] takes.
pub const MAX_PAIRS: usize = 256;

/// The 29-bit control unit addresses swept by default, before the driver refuses the ones
/// that are not a control unit.
pub const DEFAULT_ADDRESSES: RangeInclusive<u8> = 0x00..=0xFF;

/// The identifiers ISO 14229-1 sets aside for identification.
const IDENTIFICATION_IDENTIFIERS: RangeInclusive<u16> = 0xF180..=0xF1FF;
const DIAGNOSTIC_IDS: RangeInclusive<u32> = 0x700..=0x7FF;
/// A control unit that takes requests on an 11-bit identifier is taken to answer on that
/// identifier plus this.
const RESPONSE_OFFSET: u32 = 8;
const PHYSICAL_REQUEST_29BIT: u32 = 0x18DA_00F1;
const PHYSICAL_RESPONSE_29BIT: u32 = 0x18DA_F100;

const SUPPORTED_PIDS: [u8; 2] = [0x01, 0x00];
const SUPPORTED_INFO_TYPES: [u8; 2] = [0x09, 0x00];
const READ_DATA_BY_IDENTIFIER: u8 = 0x22;
/// The negative response codes that leave a unit owing an answer.
const RESPONSE_PENDING: u8 = 0x78;
const BUSY_REPEAT_REQUEST: u8 = 0x21;
const INFO_VIN: u8 = 0x02;
const INFO_CALIBRATION_IDS: u8 = 0x04;
const INFO_ECU_NAME: u8 = 0x0A;
/// The most requests the vehicle information of the plan takes: the list of supported
/// information types and the three types read.
const OBD_INFORMATION_REQUESTS: usize = 4;

/// The name ISO 14229-1 gives an identification identifier, for F180 to F19E.
///
/// F18F is reserved by the standard and has no name. F19F is left out: the table this
/// list was checked against names it "entity", which says too little to print as a
/// name. F1A0 to F1EF are left to the vehicle manufacturer and F1F0 to F1FF to the system
/// supplier, so they have no name here either.
pub fn identifier_name(identifier: u16) -> Option<&'static str> {
    Some(match identifier {
        0xF180 => "boot software identification",
        0xF181 => "application software identification",
        0xF182 => "application data identification",
        0xF183 => "boot software fingerprint",
        0xF184 => "application software fingerprint",
        0xF185 => "application data fingerprint",
        0xF186 => "active diagnostic session",
        0xF187 => "vehicle manufacturer spare part number",
        0xF188 => "vehicle manufacturer ECU software number",
        0xF189 => "vehicle manufacturer ECU software version number",
        0xF18A => "system supplier identifier",
        0xF18B => "ECU manufacturing date",
        0xF18C => "ECU serial number",
        0xF18D => "supported functional units",
        0xF18E => "vehicle manufacturer kit assembly part number",
        0xF190 => "vehicle identification number",
        0xF191 => "vehicle manufacturer ECU hardware number",
        0xF192 => "system supplier ECU hardware number",
        0xF193 => "system supplier ECU hardware version number",
        0xF194 => "system supplier ECU software number",
        0xF195 => "system supplier ECU software version number",
        0xF196 => "exhaust regulation or type approval number",
        0xF197 => "system name or engine type",
        0xF198 => "repair shop code or tester serial number",
        0xF199 => "programming date",
        0xF19A => "calibration repair shop code or calibration equipment serial number",
        0xF19B => "calibration date",
        0xF19C => "calibration equipment software number",
        0xF19D => "ECU installation date",
        0xF19E => "ODX file",
        _ => return None,
    })
}

/// Something a control unit sent, kept out of `Debug` output.
///
/// What comes back during discovery can hold a serial number or a vehicle identification
/// number, in an answer or in a message that arrived late. Formatting a `Private` prints
/// that something is there and nothing of it. [`Private::expose`] is the way to the value.
#[derive(Clone, PartialEq, Eq)]
pub struct Private<T>(T);

impl<T> Private<T> {
    /// The value. Whoever calls this decides where it goes: reports and captures that
    /// contain it belong under the git-ignored `local/`.
    pub fn expose(&self) -> &T {
        &self.0
    }

    /// The value, owned.
    pub fn into_exposed(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Private<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<withheld>")
    }
}

/// One request to one target: an entry of a plan, or of the list of what was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    target: CanTarget,
    request: ReadRequest,
}

impl Probe {
    fn new(target: CanTarget, request: &[u8]) -> std::result::Result<Probe, PlanError> {
        Ok(Probe {
            target,
            request: ReadRequest::new(request).map_err(PlanError::Refused)?,
        })
    }

    /// Where the request goes and where answers are accepted from.
    pub fn target(&self) -> &CanTarget {
        &self.target
    }

    /// The request.
    pub fn request(&self) -> &ReadRequest {
        &self.request
    }
}

/// The request identifier, the identifiers answers are accepted from, and the request
/// bytes: `700 -> 708  22 F1 86`.
impl fmt::Display for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> ", self.target.request_id())?;
        match self.target.responders() {
            Responders::One(response) => write!(f, "{response}")?,
            Responders::ObdFunctional => f.write_str("7E8 to 7EF")?,
            Responders::ObdFunctional29Bit => f.write_str("18DAF100 to 18DAF1FF")?,
        }
        write!(f, "  {}", hex(self.request.bytes()))
    }
}

/// Which control units are probed one by one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sweep {
    /// [`DEFAULT_REQUESTS`] (7E0 to 7E7, the legislated control units) on a protocol with
    /// 11-bit identifiers, [`DEFAULT_ADDRESSES`] on one with 29-bit identifiers.
    Default,
    /// None: only the functional probe is sent.
    None,
    /// [`ALL_REQUESTS`]: every 11-bit request identifier from 700 to 7F7 that the driver
    /// lets a tester transmit on, each with answers expected 8 above it. This puts a
    /// frame on identifiers that the vehicle manufacturer assigns, and nothing says they
    /// are all diagnostic on a given vehicle, so it is the caller's explicit choice.
    AllRequests,
    /// These 11-bit request identifiers, in ascending order, each with answers expected 8
    /// above it. They must lie in 700 to 7FF.
    Requests(RangeInclusive<u32>),
    /// The 29-bit identifiers `18DA tt F1` for these control unit addresses `tt`, in
    /// ascending order.
    Addresses(RangeInclusive<u8>),
    /// These pairs of request and response identifier, in the order given, for control
    /// units known from data about the vehicle. At most [`MAX_PAIRS`], of the protocol's
    /// identifier length. No identifier may be the request or the response of two pairs,
    /// nor the request of one pair and the response of another.
    Pairs(Vec<(CanId, CanId)>),
}

/// What a plan is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Whether OBD service 01 PID 00 is sent to the legislated functional address.
    pub functional_probe: bool,
    /// Which control units are probed one by one.
    pub sweep: Sweep,
    /// The identification identifiers (F180 to F1FF) read with UDS service 22 from each
    /// control unit that answered its probe, in this order. Empty reads none.
    pub identifiers: Vec<u16>,
    /// Whether OBD service 09 is read from the control units that answered the functional
    /// probe.
    pub obd_information: bool,
    /// The pause between two requests. It must not be zero.
    pub pause: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            functional_probe: true,
            sweep: Sweep::Default,
            identifiers: DEFAULT_IDENTIFIERS.to_vec(),
            obd_information: true,
            pause: DEFAULT_PAUSE,
        }
    }
}

/// Why a plan cannot be made from the options given.
#[derive(Debug)]
#[non_exhaustive]
pub enum PlanError {
    /// The range of 11-bit request identifiers reaches outside 700 to 7FF.
    OutsideDiagnosticIdentifiers { first: u32, last: u32 },
    /// The range to sweep has nothing in it.
    EmptySweep,
    /// The sweep names identifiers of another length than the protocol's.
    SweepForOtherProtocol,
    /// An identifier to read lies outside F180 to F1FF.
    NotAnIdentificationIdentifier(u16),
    /// An identifier to read is listed twice, or is [`PROBE_IDENTIFIER`], which the probe
    /// reads already.
    RepeatedIdentifier(u16),
    /// More than [`MAX_IDENTIFIERS`] identifiers to read.
    TooManyIdentifiers { given: usize },
    /// Vehicle information is read from the units that answer the functional probe, which
    /// the options leave out.
    ObdInformationWithoutFunctionalProbe,
    /// The plan would hold no probe at all: no functional probe, and no sweep or one
    /// whose every identifier is left out.
    NothingToProbe,
    /// The pause between requests is zero.
    ZeroPause,
    /// More than [`MAX_PAIRS`] pairs to sweep.
    TooManyPairs { given: usize },
    /// An identifier is the request, or the response, of two pairs to sweep.
    RepeatedPairIdentifier(CanId),
    /// An identifier is the request of one pair to sweep and the response of another, so
    /// the sweep would transmit on an identifier a control unit is said to answer on.
    PairIdentifierInBothRoles(CanId),
    /// The driver refuses a request of the plan.
    Refused(obdkit_stn::Error),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::OutsideDiagnosticIdentifiers { first, last } => write!(
                f,
                "{first:03X} to {last:03X} reaches outside the diagnostic identifiers 700 to 7FF"
            ),
            PlanError::EmptySweep => f.write_str("the range to sweep is empty"),
            PlanError::SweepForOtherProtocol => {
                f.write_str("the sweep names identifiers of another length than the protocol's")
            }
            PlanError::NotAnIdentificationIdentifier(identifier) => write!(
                f,
                "{identifier:04X} is not an identification identifier (F180 to F1FF)"
            ),
            PlanError::RepeatedIdentifier(identifier) => {
                write!(f, "{identifier:04X} would be read twice")
            }
            PlanError::TooManyIdentifiers { given } => write!(
                f,
                "{given} identifiers to read, more than the limit of {MAX_IDENTIFIERS}"
            ),
            PlanError::ObdInformationWithoutFunctionalProbe => f.write_str(
                "vehicle information is read from the units that answer the functional \
                 probe, which is switched off",
            ),
            PlanError::NothingToProbe => f.write_str("the plan would hold no probe"),
            PlanError::ZeroPause => f.write_str("the pause between requests is zero"),
            PlanError::TooManyPairs { given } => {
                write!(
                    f,
                    "{given} pairs to sweep, more than the limit of {MAX_PAIRS}"
                )
            }
            PlanError::RepeatedPairIdentifier(identifier) => {
                write!(f, "{identifier} is in two pairs in the same role")
            }
            PlanError::PairIdentifierInBothRoles(identifier) => write!(
                f,
                "{identifier} is the request of one pair and the response of another"
            ),
            PlanError::Refused(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlanError::Refused(error) => Some(error),
            _ => None,
        }
    }
}

/// Why an identifier in the range to sweep gets no probe.
#[derive(Debug)]
#[non_exhaustive]
pub enum NotProbedReason {
    /// The identifier plus 8 is above 7FF, so the pairing rule gives it no response
    /// identifier.
    NoResponseIdentifier,
    /// The driver refuses the target: the request identifier is one a control unit
    /// answers on (7E8 to 7EF), the answers would come on a request identifier (7E0 to
    /// 7E7) or on the functional address, or the address is not a control unit.
    Refused(obdkit_stn::Error),
}

impl fmt::Display for NotProbedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotProbedReason::NoResponseIdentifier => {
                f.write_str("the identifier plus 8 is above 7FF")
            }
            NotProbedReason::Refused(error) => write!(f, "{error}"),
        }
    }
}

/// An identifier in the range to sweep that gets no probe.
#[derive(Debug)]
pub struct NotProbed {
    /// The request identifier.
    pub request: CanId,
    /// The identifier its answers would come from, if the pairing rule gives one.
    pub response: Option<CanId>,
    pub reason: NotProbedReason,
}

/// Every request discovery may send, in order. Frames the adapter transmits by itself are
/// not requests and are listed separately when the plan is printed.
///
/// A plan can only be made by [`Plan::new`], so every probe in it has passed the rules
/// there and the driver's own. Printing a plan (`{}`) lists it line by line, with the
/// frames the adapter may transmit by itself while the plan runs.
#[derive(Debug)]
pub struct Plan {
    protocol: Protocol,
    functional: Option<Probe>,
    sweep: Vec<Probe>,
    not_probed: Vec<NotProbed>,
    identifiers: Vec<u16>,
    obd_information: bool,
    pause: Duration,
}

impl Plan {
    /// The plan for `protocol`, the protocol the caller has selected on the adapter.
    ///
    /// Nothing is sent. The sweep pairs each request identifier with one response
    /// identifier: the request identifier plus 8 with 11-bit identifiers, and
    /// `18DA F1 tt` for the request `18DA tt F1` with 29-bit ones. Every pair is built
    /// with [`CanTarget::physical`], and a pair the driver refuses is listed under
    /// [`Plan::not_probed`] instead of being probed: the driver refuses to transmit on
    /// 7E8 to 7EF, where control units answer, and to expect answers on 7E0 to 7E7 or on
    /// 7DF. So is an 11-bit request identifier above 7F7, which has no identifier 8 above
    /// it.
    pub fn new(protocol: Protocol, options: &Options) -> std::result::Result<Plan, PlanError> {
        if options.identifiers.len() > MAX_IDENTIFIERS {
            return Err(PlanError::TooManyIdentifiers {
                given: options.identifiers.len(),
            });
        }
        for (at, identifier) in options.identifiers.iter().enumerate() {
            if !IDENTIFICATION_IDENTIFIERS.contains(identifier) {
                return Err(PlanError::NotAnIdentificationIdentifier(*identifier));
            }
            if *identifier == PROBE_IDENTIFIER || options.identifiers[..at].contains(identifier) {
                return Err(PlanError::RepeatedIdentifier(*identifier));
            }
        }
        if options.obd_information && !options.functional_probe {
            return Err(PlanError::ObdInformationWithoutFunctionalProbe);
        }
        if options.pause.is_zero() {
            return Err(PlanError::ZeroPause);
        }

        let functional = if options.functional_probe {
            let target = match protocol.id_bits() {
                IdBits::Eleven => CanTarget::obd_functional(),
                IdBits::TwentyNine => CanTarget::obd_functional_29bit(),
            };
            Some(Probe::new(target, &SUPPORTED_PIDS)?)
        } else {
            None
        };

        let candidates = match (&options.sweep, protocol.id_bits()) {
            (Sweep::None, _) => Vec::new(),
            (Sweep::Default, IdBits::Eleven) => requests_11bit(DEFAULT_REQUESTS)?,
            (Sweep::Default, IdBits::TwentyNine) => addresses_29bit(DEFAULT_ADDRESSES)?,
            (Sweep::AllRequests, IdBits::Eleven) => requests_11bit(ALL_REQUESTS)?,
            (Sweep::Pairs(pairs), bits) => pairs_given(pairs, bits)?,
            (Sweep::Requests(range), IdBits::Eleven) => requests_11bit(range.clone())?,
            (Sweep::Addresses(range), IdBits::TwentyNine) => addresses_29bit(range.clone())?,
            (Sweep::Requests(_) | Sweep::AllRequests, IdBits::TwentyNine)
            | (Sweep::Addresses(_), IdBits::Eleven) => {
                return Err(PlanError::SweepForOtherProtocol)
            }
        };
        let [high, low] = PROBE_IDENTIFIER.to_be_bytes();
        let mut sweep = Vec::new();
        let mut not_probed = Vec::new();
        for candidate in candidates {
            match candidate {
                Ok(target) => {
                    sweep.push(Probe::new(target, &[READ_DATA_BY_IDENTIFIER, high, low])?)
                }
                Err(left_out) => not_probed.push(left_out),
            }
        }
        if functional.is_none() && sweep.is_empty() {
            return Err(PlanError::NothingToProbe);
        }

        Ok(Plan {
            protocol,
            functional,
            sweep,
            not_probed,
            identifiers: options.identifiers.clone(),
            obd_information: options.obd_information,
            pause: options.pause,
        })
    }

    /// The protocol the plan is for.
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// Every probe, in the order it is sent: the functional probe, then the sweep in
    /// ascending order of request identifier, or in the order the pairs were given.
    pub fn probes(&self) -> impl Iterator<Item = &Probe> {
        self.functional.iter().chain(&self.sweep)
    }

    /// The identifiers in the range to sweep that get no probe, each with the reason.
    pub fn not_probed(&self) -> &[NotProbed] {
        &self.not_probed
    }

    /// The identifiers read from each control unit that answered its probe, in order.
    pub fn identifiers(&self) -> &[u16] {
        &self.identifiers
    }

    /// Whether vehicle information (OBD service 09) is read.
    pub fn obd_information(&self) -> bool {
        self.obd_information
    }

    /// The pause between two requests.
    pub fn pause(&self) -> Duration {
        self.pause
    }

    /// The most requests a run of this plan hands to the driver: every probe, the vehicle
    /// information requests, and every identifier from every control unit of the sweep.
    /// Frames the adapter transmits by itself are not counted.
    pub fn max_requests(&self) -> usize {
        let information = if self.obd_information {
            OBD_INFORMATION_REQUESTS
        } else {
            0
        };
        self.probes().count() + information + self.sweep.len() * self.identifiers.len()
    }
}

/// The dry-run listing: every probe on its own line, what is left out and why, what is
/// read from a control unit that answers, and the frames the adapter may transmit by
/// itself.
impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Discovery on {:?}, {} ms between requests, at most {} requests.",
            self.protocol,
            self.pause.as_millis(),
            self.max_requests()
        )?;
        writeln!(f, "Probes, in this order ({}):", self.probes().count())?;
        for (at, probe) in self.probes().enumerate() {
            writeln!(f, "{:>5}  {probe}", at + 1)?;
        }
        writeln!(
            f,
            "A probe is left out when a control unit has been heard on its request identifier,"
        )?;
        writeln!(
            f,
            "or when the control unit it is for owes an answer or said it is busy."
        )?;
        writeln!(f, "Not probed ({}):", self.not_probed.len())?;
        for left_out in &self.not_probed {
            write!(f, "       {} -> ", left_out.request)?;
            match left_out.response {
                Some(response) => write!(f, "{response}")?,
                None => f.write_str("none")?,
            }
            writeln!(f, "  {}", left_out.reason)?;
        }
        if let (true, Some(functional)) = (self.obd_information, &self.functional) {
            writeln!(
                f,
                "Then, if a control unit answered 01 00 positively and none owes an answer or \
                 said it is busy, to {}:",
                functional.target.request_id()
            )?;
            writeln!(f, "       09 00")?;
            for info_type in [INFO_VIN, INFO_CALIBRATION_IDS, INFO_ECU_NAME] {
                writeln!(
                    f,
                    "       09 {info_type:02X}  if a control unit lists it in its answer to 09 00"
                )?;
            }
        }
        if !self.identifiers.is_empty() && !self.sweep.is_empty() {
            writeln!(
                f,
                "Then, to each control unit that answered 22 F1 86 positively or with code \
                 31 or 33, for as long as it goes on answering that way:"
            )?;
            for identifier in &self.identifiers {
                let [high, low] = identifier.to_be_bytes();
                write!(f, "       22 {high:02X} {low:02X}")?;
                match identifier_name(*identifier) {
                    Some(name) => writeln!(f, "  {name}")?,
                    None => writeln!(f)?,
                }
            }
        }
        if self.functional.is_none() && self.sweep.is_empty() {
            return Ok(());
        }
        writeln!(f, "Frames the adapter may send by itself:")?;
        let (functional_request, flow_control, first_frame) = match self.protocol.id_bits() {
            IdBits::Eleven => ("7DF", "7E0 to 7E7", "7E8 to 7EF"),
            IdBits::TwentyNine => (
                "18DB33F1",
                "18DA tt F1, for any tt from 00 to FF (33, F1, FE and FF, which are no \
                 target, included)",
                "18DA F1 tt",
            ),
        };
        if self.functional.is_some() {
            writeln!(
                f,
                "       flow control on {flow_control}, after the first frame of a long answer \
                 from {first_frame} to a request on {functional_request}"
            )?;
        }
        if !self.sweep.is_empty() {
            writeln!(
                f,
                "       flow control on the request identifier of a probe, after the first \
                 frame of a long answer from its response identifier"
            )?;
        }
        Ok(())
    }
}

type Candidates = Vec<std::result::Result<CanTarget, NotProbed>>;

fn requests_11bit(range: RangeInclusive<u32>) -> std::result::Result<Candidates, PlanError> {
    if range.is_empty() {
        return Err(PlanError::EmptySweep);
    }
    if !DIAGNOSTIC_IDS.contains(range.start()) || !DIAGNOSTIC_IDS.contains(range.end()) {
        return Err(PlanError::OutsideDiagnosticIdentifiers {
            first: *range.start(),
            last: *range.end(),
        });
    }
    Ok(range
        .filter_map(|raw| {
            // Every value of the range is at most 7FF, so it is an 11-bit identifier.
            let request = CanId::new(raw)?;
            let response = CanId::new(raw + RESPONSE_OFFSET);
            let left_out = |reason| NotProbed {
                request,
                response,
                reason,
            };
            Some(match response {
                None => Err(left_out(NotProbedReason::NoResponseIdentifier)),
                Some(response) => CanTarget::physical(request, response)
                    .map_err(|error| left_out(NotProbedReason::Refused(error))),
            })
        })
        .collect())
}

fn pairs_given(
    pairs: &[(CanId, CanId)],
    bits: IdBits,
) -> std::result::Result<Candidates, PlanError> {
    if pairs.is_empty() {
        return Err(PlanError::EmptySweep);
    }
    if pairs.len() > MAX_PAIRS {
        return Err(PlanError::TooManyPairs { given: pairs.len() });
    }
    for (at, (request, response)) in pairs.iter().enumerate() {
        if request.bits() != bits || response.bits() != bits {
            return Err(PlanError::SweepForOtherProtocol);
        }
        // Two probes with one response identifier could take each other's late answer,
        // and two with one request identifier would put the same frame on the bus twice.
        for (earlier_request, earlier_response) in &pairs[..at] {
            if earlier_request == request {
                return Err(PlanError::RepeatedPairIdentifier(*request));
            }
            if earlier_response == response {
                return Err(PlanError::RepeatedPairIdentifier(*response));
            }
        }
    }
    // An identifier a unit answers on is never transmitted on, whichever pair comes first.
    // A pair whose two identifiers are the same is the driver's to refuse.
    for (at, (request, _)) in pairs.iter().enumerate() {
        let elsewhere =
            |(other, (_, response)): (usize, &(CanId, CanId))| other != at && response == request;
        if pairs.iter().enumerate().any(elsewhere) {
            return Err(PlanError::PairIdentifierInBothRoles(*request));
        }
    }
    Ok(pairs
        .iter()
        .map(|(request, response)| {
            CanTarget::physical(*request, *response).map_err(|error| NotProbed {
                request: *request,
                response: Some(*response),
                reason: NotProbedReason::Refused(error),
            })
        })
        .collect())
}

fn addresses_29bit(range: RangeInclusive<u8>) -> std::result::Result<Candidates, PlanError> {
    if range.is_empty() {
        return Err(PlanError::EmptySweep);
    }
    Ok(range
        .filter_map(|address| {
            // Both values are below 1FFFFFFF, so they are 29-bit identifiers.
            let request = CanId::extended(PHYSICAL_REQUEST_29BIT | u32::from(address) << 8)?;
            let response = CanId::extended(PHYSICAL_RESPONSE_29BIT | u32::from(address))?;
            Some(
                CanTarget::physical(request, response).map_err(|error| NotProbed {
                    request,
                    response: Some(response),
                    reason: NotProbedReason::Refused(error),
                }),
            )
        })
        .collect())
}

/// What one control unit did in answer to one request.
#[derive(Debug)]
#[non_exhaustive]
pub enum Outcome {
    /// A positive response that repeats what was asked. It holds what follows the
    /// repeated identifier.
    Positive(Private<Vec<u8>>),
    /// A negative response, with its code. The control unit is there and refused.
    Negative(NegativeResponseCode),
    /// "Response pending" and nothing after it: the control unit is there and its answer
    /// had not come when the adapter stopped listening.
    PendingOnly,
    /// Messages came from the control unit and none of them answers the request: an
    /// answer to something else that arrived late, a second answer, or a message that is
    /// not what the standard describes. Something transmits on the identifier. The error
    /// says what was received.
    Unusable(Private<Error>),
    /// Nothing came from the control unit.
    NoAnswer,
}

impl Outcome {
    /// Whether the control unit answered and showed that it takes service 22: a positive
    /// response, or a refusal that is about the identifier (request out of range,
    /// security access denied). Only then is another identifier read from it.
    fn takes_identifier_reads(&self) -> bool {
        matches!(
            self,
            Outcome::Positive(_)
                | Outcome::Negative(
                    NegativeResponseCode::RequestOutOfRange
                        | NegativeResponseCode::SecurityAccessDenied
                )
        )
    }

    /// Whether the control unit said it has not finished: "response pending" with no
    /// answer after it, or "busy, repeat request". Such a unit is sent nothing more.
    fn leaves_the_unit_busy(&self) -> bool {
        matches!(
            self,
            Outcome::PendingOnly | Outcome::Negative(NegativeResponseCode::BusyRepeatRequest)
        )
    }
}

/// One identifier read from a control unit with UDS service 22.
#[derive(Debug)]
pub struct IdentifierRead {
    pub identifier: u16,
    /// A positive outcome holds the record, without the identifier.
    pub outcome: Outcome,
}

/// What a control unit sent in answer to OBD service 09.
///
/// A `None` means nothing came from this control unit for that information type, either
/// because it was not requested (no control unit listed it) or because this unit stayed
/// silent. [`Report::sent`] says which requests went out.
#[derive(Debug)]
pub struct ObdInformation {
    /// The answer to information type 00. A positive outcome holds the four bytes that
    /// list the supported information types 01 to 20.
    pub supported: Outcome,
    /// The vehicle identification number (information type 02). Personal data.
    pub vin: Option<Private<Result<String>>>,
    /// The calibration identifications (information type 04).
    pub calibration_ids: Option<Private<Result<Vec<String>>>>,
    /// The name the control unit gives itself (information type 0A).
    pub ecu_name: Option<Private<Result<String>>>,
}

/// A control unit that sent at least one message during discovery.
#[derive(Debug)]
pub struct Unit {
    /// The protocol it was heard on.
    pub protocol: Protocol,
    /// The identifier its messages came from. This is what was observed.
    pub response: CanId,
    /// The request identifier the pairing rule gives for `response`. A unit heard only on
    /// the functional address has never been sent anything on it.
    pub request: CanId,
    /// What it did in answer to the functional probe. `None` if that probe was not sent
    /// or `response` is not an identifier the functional address is answered on.
    pub functional: Option<Outcome>,
    /// What it did in answer to the probe sent to `request`. `None` if no such probe was
    /// sent: it is not in the plan, or it was withheld.
    pub physical: Option<Outcome>,
    /// Its answers to OBD service 09. `None` if it sent nothing in answer to that service.
    pub obd_information: Option<ObdInformation>,
    /// The identifiers read from it with UDS service 22, in the order they were read.
    /// Reading stops at the first one that is not answered positively or with a refusal
    /// of that identifier.
    pub identifiers: Vec<IdentifierRead>,
}

/// What became of one probe of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProbeResult {
    /// It was sent. `answered` lists the identifiers messages came from, and is empty
    /// when nothing answered.
    Sent { answered: Vec<CanId> },
    /// It was not sent: a control unit had been heard on the identifier the probe would
    /// have been transmitted on.
    Withheld { answering: CanId },
    /// It was not sent: the control unit it is for, the one that answers on `unit`, had
    /// said "response pending" without the answer following, or "busy".
    NotAsked { unit: CanId },
}

/// What became of the requests for vehicle information (OBD service 09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InformationPhase {
    /// Discovery ended before it got there.
    NotReached,
    /// The plan does not read vehicle information.
    NotPlanned,
    /// No control unit answered the functional probe positively, so nothing was sent.
    NoObdUnit,
    /// Nothing was sent, because a request to the functional address reaches every
    /// control unit and the one that answers on `unit` owed an answer or had said it was
    /// busy.
    Withheld { unit: CanId },
    /// Information type 00 was requested, and the types the control units listed, up to
    /// the first request that a control unit answered with "response pending" only or
    /// "busy".
    Requested,
}

/// One probe of the plan and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRecord {
    pub probe: Probe,
    pub result: ProbeResult,
}

/// A message that came back and was not taken as the answer to the request it came back
/// with. See [`Stray`].
#[derive(Debug)]
pub struct StrayRecord {
    /// The request it came back with, as an index into [`Report::sent`].
    pub sent: usize,
    /// The identifier it came from.
    pub unit: CanId,
    /// The message as received.
    pub message: Private<Vec<u8>>,
}

/// What discovery found.
#[derive(Debug)]
pub struct Report {
    /// The protocol the plan was made for.
    pub protocol: Protocol,
    /// The probes of the plan that were reached, in order, each with what became of it.
    pub probes: Vec<ProbeRecord>,
    /// Every control unit a message came from, in the order they were first heard.
    pub units: Vec<Unit>,
    /// What became of the requests for vehicle information.
    pub vehicle_information: InformationPhase,
    /// Every message set aside.
    pub strays: Vec<StrayRecord>,
    /// Every request handed to the transport, in order. After a failure the last entry is
    /// the request that failed, which may or may not have reached the bus.
    pub sent: Vec<Probe>,
}

/// The kind of failure that ended discovery, without anything a control unit sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopKind {
    /// The adapter restarted and has to be initialised again.
    AdapterReset,
    /// The adapter reported a fault, such as a CAN error.
    Fault(obdkit_stn::Fault),
    /// The adapter did not finish the request in time.
    Timeout,
    /// The serial link failed.
    Io,
    /// The adapter replied with something the driver does not understand.
    UnexpectedReply,
    /// The frames received do not form valid messages.
    Reassembly,
    /// The driver refused the request or the target.
    RequestRefused,
    /// The driver refused the request because no answer has shown yet that the adapter
    /// frames a request (`obdkit_stn::Error::FramingUnproven`). The requests of a plan
    /// would do nothing unframed, so this kind is not expected.
    FramingUnproven,
    /// The driver refused a command to the adapter.
    InvalidCommand,
    /// A request longer than one frame may not have reached the control unit: it had no
    /// room for it, or the adapter said `NO DATA`. Discovery sends no such request, so
    /// this kind is not expected.
    LongRequest,
    /// A message came from an identifier outside the target.
    OutsideTarget,
    /// This crate refused to make the request.
    Refused,
    /// What a control unit sent could not be used. A run of a plan sorts every such
    /// answer into an [`Outcome`] and does not stop for it, so this kind is not expected.
    Answer,
}

impl fmt::Display for StopKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopKind::AdapterReset => f.write_str("the adapter restarted"),
            StopKind::Fault(fault) => write!(f, "the adapter reported a fault: {fault}"),
            StopKind::Timeout => f.write_str("the adapter did not finish in time"),
            StopKind::Io => f.write_str("the serial link failed"),
            StopKind::UnexpectedReply => {
                f.write_str("the adapter replied with something unexpected")
            }
            StopKind::Reassembly => f.write_str("the frames received do not form valid messages"),
            StopKind::RequestRefused => f.write_str("the driver refused the request"),
            StopKind::FramingUnproven => f.write_str(
                "the driver refused the request until an answer has shown that the adapter \
                 frames requests",
            ),
            StopKind::InvalidCommand => f.write_str("the driver refused a command"),
            StopKind::LongRequest => {
                f.write_str("a request longer than one frame may not have been delivered")
            }
            StopKind::OutsideTarget => {
                f.write_str("a message came from an identifier outside the target")
            }
            StopKind::Refused => f.write_str("the request was refused before it was sent"),
            StopKind::Answer => f.write_str("what a control unit sent could not be used"),
        }
    }
}

/// Discovery ended early because a request could not be exchanged.
///
/// Printing it, with `{}` or `{:?}`, names the kind of failure and the request, and
/// nothing a control unit sent. The error itself can quote what was received (a frame
/// line, a message), so it is held as a [`Private`] value.
pub struct Stopped {
    error: Private<Error>,
    /// Everything that was complete before the failure. The last entry of its `sent` is
    /// the request that failed.
    pub completed: Box<Report>,
}

impl Stopped {
    /// What went wrong: an error of the driver (the adapter restarted, a CAN error, a
    /// timeout, a refused request), or a message from an identifier outside the target.
    /// Its text can quote what a control unit sent.
    pub fn error(&self) -> &Private<Error> {
        &self.error
    }

    /// The kind of failure.
    pub fn kind(&self) -> StopKind {
        match self.error.expose() {
            Error::Driver(error) => match error {
                obdkit_stn::Error::AdapterReset => StopKind::AdapterReset,
                obdkit_stn::Error::Fault { fault, .. } => StopKind::Fault(*fault),
                obdkit_stn::Error::Timeout { .. } => StopKind::Timeout,
                obdkit_stn::Error::Io(_) => StopKind::Io,
                obdkit_stn::Error::UnexpectedReply { .. } => StopKind::UnexpectedReply,
                obdkit_stn::Error::Reassembly(_) => StopKind::Reassembly,
                obdkit_stn::Error::RequestRefused(_) => StopKind::RequestRefused,
                obdkit_stn::Error::FramingUnproven(_) => StopKind::FramingUnproven,
                obdkit_stn::Error::InvalidCommand(_) => StopKind::InvalidCommand,
                obdkit_stn::Error::FlowControlOverflow(_)
                | obdkit_stn::Error::LongRequestUnanswered(_) => StopKind::LongRequest,
            },
            Error::BadAnswer {
                fault: AnswerFault::OutsideTarget,
                ..
            } => StopKind::OutsideTarget,
            Error::Refused(_) => StopKind::Refused,
            Error::BadAnswer { .. }
            | Error::NoAnswer { .. }
            | Error::Negative { .. }
            | Error::PendingWithoutAnswer { .. } => StopKind::Answer,
        }
    }
}

impl fmt::Debug for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stopped")
            .field("kind", &self.kind())
            .field("error", &self.error)
            .field("completed", &self.completed)
            .finish()
    }
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "discovery stopped at request ")?;
        match self.completed.sent.last() {
            Some(last) => write!(f, "{} ({last})", self.completed.sent.len())?,
            None => f.write_str("0")?,
        }
        write!(f, ": {}", self.kind())
    }
}

/// No source: a chain of sources is printed by error reporters, and the error underneath
/// can quote what a control unit sent. [`Stopped::error`] gives it to a caller that asks.
impl std::error::Error for Stopped {}

/// Works through `plan` on the protocol the caller has selected and reports what answered.
///
/// `pause` is called with the plan's pause between every two requests, and nowhere else;
/// `std::thread::sleep` is the usual choice. Requests go out in this order:
///
/// 1. the functional probe;
/// 2. the sweep, one control unit at a time. A probe is withheld when a control unit has
///    been heard on the identifier it would be transmitted on;
/// 3. OBD service 09 to the functional address, if a control unit answered the functional
///    probe positively: information type 00, then 02, 04 and 0A, each only if a control
///    unit lists it;
/// 4. the plan's identifiers, from each control unit that answered its probe positively
///    or by refusing the identifier, for as long as it goes on answering that way.
///
/// A control unit that answers "response pending" without the answer following, or
/// "busy, repeat request", is sent nothing more by itself, and from then on nothing is
/// sent to the functional address, which reaches every control unit.
///
/// Any failure to exchange a request ends discovery at once with [`Stopped`], which holds
/// the error and everything found until then. It is never counted as "no answer".
///
/// These are the requests. The adapter also transmits flow control frames by itself: see
/// `docs/diagnostics.md` and the printed plan.
///
/// Nothing is printed or logged.
pub fn discover<T, P>(
    transport: &mut T,
    plan: &Plan,
    pause: P,
) -> std::result::Result<Report, Stopped>
where
    T: Transport + ?Sized,
    P: FnMut(Duration),
{
    let mut run = Run {
        paced: Paced {
            transport,
            pause,
            interval: plan.pause,
            sent: Vec::new(),
        },
        plan,
        probes: Vec::new(),
        units: Vec::new(),
        unsettled: Vec::new(),
        vehicle_information: InformationPhase::NotReached,
        strays: Vec::new(),
    };
    let outcome = run.all();
    let report = Report {
        protocol: plan.protocol,
        probes: run.probes,
        units: run.units,
        vehicle_information: run.vehicle_information,
        strays: run.strays,
        sent: run.paced.sent,
    };
    match outcome {
        Ok(()) => Ok(report),
        Err(error) => Err(Stopped {
            error: Private(error),
            completed: Box::new(report),
        }),
    }
}

/// A transport that pauses between requests and remembers each one. Every request of a
/// run goes through it, whichever part of the crate builds it.
struct Paced<'a, T: Transport + ?Sized, P: FnMut(Duration)> {
    transport: &'a mut T,
    pause: P,
    interval: Duration,
    sent: Vec<Probe>,
}

impl<T: Transport + ?Sized, P: FnMut(Duration)> Transport for Paced<'_, T, P> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        if !self.sent.is_empty() {
            (self.pause)(self.interval);
        }
        self.sent.push(Probe {
            target: *target,
            request: request.clone(),
        });
        self.transport.request(target, request)
    }
}

struct Run<'a, T: Transport + ?Sized, P: FnMut(Duration)> {
    paced: Paced<'a, T, P>,
    plan: &'a Plan,
    probes: Vec<ProbeRecord>,
    units: Vec<Unit>,
    /// The response identifiers of the control units that owe an answer or said they are
    /// busy. Nothing more is sent to them.
    unsettled: Vec<CanId>,
    vehicle_information: InformationPhase,
    strays: Vec<StrayRecord>,
}

impl<T: Transport + ?Sized, P: FnMut(Duration)> Run<'_, T, P> {
    fn all(&mut self) -> Result<()> {
        self.functional_probe()?;
        self.sweep()?;
        self.obd_information()?;
        self.identifiers()
    }

    fn functional_probe(&mut self) -> Result<()> {
        let Some(probe) = &self.plan.functional else {
            return Ok(());
        };
        let replies = self.ask_everyone(&probe.target, &SUPPORTED_PIDS, |answer| {
            Ok(answer.body().to_vec())
        })?;
        let mut answered = Vec::new();
        for (response, outcome) in replies {
            answered.push(response);
            self.note(response, &outcome);
            self.functional_unit(response)?.functional = Some(outcome);
        }
        self.probes.push(ProbeRecord {
            probe: probe.clone(),
            result: ProbeResult::Sent { answered },
        });
        Ok(())
    }

    fn sweep(&mut self) -> Result<()> {
        let plan = self.plan;
        for probe in &plan.sweep {
            let transmitted_on = probe.target.request_id();
            let Responders::One(response) = probe.target.responders() else {
                // The sweep of a plan holds single control units only.
                continue;
            };
            let result = if self
                .units
                .iter()
                .any(|unit| unit.response == transmitted_on)
            {
                ProbeResult::Withheld {
                    answering: transmitted_on,
                }
            } else if self.unsettled.contains(&response) {
                ProbeResult::NotAsked { unit: response }
            } else {
                let outcome = self.read(&probe.target, PROBE_IDENTIFIER)?;
                self.note(response, &outcome);
                let heard = !matches!(outcome, Outcome::NoAnswer);
                // A silent identifier is a control unit only if it was heard elsewhere.
                if heard || self.units.iter().any(|unit| unit.response == response) {
                    self.unit(response, transmitted_on).physical = Some(outcome);
                }
                ProbeResult::Sent {
                    answered: if heard { vec![response] } else { Vec::new() },
                }
            };
            self.probes.push(ProbeRecord {
                probe: probe.clone(),
                result,
            });
        }
        Ok(())
    }

    fn obd_information(&mut self) -> Result<()> {
        let plan = self.plan;
        let Some(probe) = plan.functional.as_ref().filter(|_| plan.obd_information) else {
            self.vehicle_information = InformationPhase::NotPlanned;
            return Ok(());
        };
        // A functional request reaches every control unit, the unsettled ones included.
        // This comes first: a unit that owes its answer to 01 00 may yet speak OBD.
        if let Some(unit) = self.unsettled.first() {
            self.vehicle_information = InformationPhase::Withheld { unit: *unit };
            return Ok(());
        }
        let speaks_obd = |unit: &Unit| matches!(unit.functional, Some(Outcome::Positive(_)));
        if !self.units.iter().any(speaks_obd) {
            self.vehicle_information = InformationPhase::NoObdUnit;
            return Ok(());
        }
        self.vehicle_information = InformationPhase::Requested;
        let target = probe.target;
        let replies = self.ask_everyone(&target, &SUPPORTED_INFO_TYPES, |answer| {
            match answer.body().len() {
                4 => Ok(answer.body().to_vec()),
                other => Err(answer.wrong_length(4, true, other)),
            }
        })?;
        let mut listed = [0u8; 4];
        for (response, supported) in replies {
            if let Outcome::Positive(bitmap) = &supported {
                for (all, own) in listed.iter_mut().zip(bitmap.expose()) {
                    *all |= own;
                }
            }
            self.note(response, &supported);
            self.information(response)?.supported = supported;
        }
        // Information type n, from 01 to 20, is bit 32 - n of the four bytes.
        let listed = u32::from_be_bytes(listed);
        let lists = |info_type: u8| listed & (1 << (32 - u32::from(info_type))) != 0;

        if lists(INFO_VIN) && self.unsettled.is_empty() {
            let mut obd = Obd::with_target(&mut self.paced, target);
            let (results, strays) = (obd.vin()?, obd.strays().to_vec());
            self.store_information(results, strays, |information, vin| {
                information.vin = Some(vin);
            })?;
        }
        if lists(INFO_CALIBRATION_IDS) && self.unsettled.is_empty() {
            let mut obd = Obd::with_target(&mut self.paced, target);
            let (results, strays) = (obd.calibration_ids()?, obd.strays().to_vec());
            self.store_information(results, strays, |information, ids| {
                information.calibration_ids = Some(ids);
            })?;
        }
        if lists(INFO_ECU_NAME) && self.unsettled.is_empty() {
            let mut obd = Obd::with_target(&mut self.paced, target);
            let (results, strays) = (obd.ecu_name()?, obd.strays().to_vec());
            self.store_information(results, strays, |information, name| {
                information.ecu_name = Some(name);
            })?;
        }
        Ok(())
    }

    /// Stores each control unit's result for one information type, and notes the units
    /// that owe an answer or said they are busy.
    fn store_information<V>(
        &mut self,
        results: Vec<UnitResult<V>>,
        strays: Vec<Stray>,
        store: impl Fn(&mut ObdInformation, Private<Result<V>>),
    ) -> Result<()> {
        self.set_aside(strays);
        for unit in results {
            let busy = matches!(
                unit.result,
                Err(Error::PendingWithoutAnswer { .. }
                    | Error::Negative {
                        code: NegativeResponseCode::BusyRepeatRequest,
                        ..
                    })
            );
            if busy && !self.unsettled.contains(&unit.unit) {
                self.unsettled.push(unit.unit);
            }
            store(self.information(unit.unit)?, Private(unit.result));
        }
        Ok(())
    }

    fn identifiers(&mut self) -> Result<()> {
        let plan = self.plan;
        for probe in &plan.sweep {
            let Responders::One(response) = probe.target.responders() else {
                continue;
            };
            let answered_its_probe = |unit: &Unit| {
                unit.response == response
                    && unit
                        .physical
                        .as_ref()
                        .is_some_and(Outcome::takes_identifier_reads)
            };
            if !self.units.iter().any(answered_its_probe) || self.unsettled.contains(&response) {
                continue;
            }
            for identifier in &plan.identifiers {
                let outcome = self.read(&probe.target, *identifier)?;
                self.note(response, &outcome);
                let go_on = outcome.takes_identifier_reads();
                self.unit(response, probe.target.request_id())
                    .identifiers
                    .push(IdentifierRead {
                        identifier: *identifier,
                        outcome,
                    });
                // A late "pending" or "busy" set aside with the read also ends it.
                if !go_on || self.unsettled.contains(&response) {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Sends `request` to a functional address and gives each control unit's outcome.
    /// `record` takes what is kept from a positive response.
    fn ask_everyone(
        &mut self,
        target: &CanTarget,
        request: &[u8; 2],
        record: impl Fn(&Answer) -> Result<Vec<u8>>,
    ) -> Result<Vec<(CanId, Outcome)>> {
        let exchange = exchange(&mut self.paced, target, request, &request[1..])?;
        self.set_aside(exchange.strays);
        exchange
            .replies
            .into_iter()
            .map(|(response, reply)| {
                let outcome = outcome(reply.and_then(|answer| record(&answer)))?;
                Ok((response, outcome))
            })
            .collect()
    }

    /// Reads `identifier` from the one control unit of `target`.
    fn read(&mut self, target: &CanTarget, identifier: u16) -> Result<Outcome> {
        let mut uds = Uds::new(&mut self.paced, *target)?;
        let record = uds.read_data_by_identifier(identifier);
        let strays = uds.strays().to_vec();
        self.set_aside(strays);
        outcome(record)
    }

    /// Remembers a control unit that owes an answer or said it is busy.
    fn note(&mut self, response: CanId, outcome: &Outcome) {
        if outcome.leaves_the_unit_busy() && !self.unsettled.contains(&response) {
            self.unsettled.push(response);
        }
    }

    /// Lists `strays` as having come back with the latest request. A stray that says
    /// "response pending" or "busy, repeat request", for whichever service, means its
    /// unit owes an answer to something.
    fn set_aside(&mut self, strays: Vec<Stray>) {
        for stray in &strays {
            let owes = matches!(
                stray.message[..],
                [0x7F, _, code] if code == RESPONSE_PENDING || code == BUSY_REPEAT_REQUEST
            );
            if owes && !self.unsettled.contains(&stray.unit) {
                self.unsettled.push(stray.unit);
            }
        }
        let sent = self.paced.sent.len().saturating_sub(1);
        self.strays
            .extend(strays.into_iter().map(|stray| StrayRecord {
                sent,
                unit: stray.unit,
                message: Private(stray.message),
            }));
    }

    /// The control unit that answers on `response` and takes requests on `request`,
    /// listed if it is not yet.
    fn unit(&mut self, response: CanId, request: CanId) -> &mut Unit {
        let at = match self.units.iter().position(|unit| unit.response == response) {
            Some(at) => at,
            None => {
                let on_functional_address = self
                    .plan
                    .functional
                    .as_ref()
                    .is_some_and(|probe| probe.target.responders().accepts(response));
                // Its own probe may have gone out and passed in silence before it was
                // first heard.
                let probed_in_silence = self.probes.iter().any(|record| {
                    record.probe.target.responders() == Responders::One(response)
                        && matches!(record.result, ProbeResult::Sent { .. })
                });
                self.units.push(Unit {
                    protocol: self.plan.protocol,
                    response,
                    request,
                    functional: on_functional_address.then_some(Outcome::NoAnswer),
                    physical: probed_in_silence.then_some(Outcome::NoAnswer),
                    obd_information: None,
                    identifiers: Vec::new(),
                });
                self.units.len() - 1
            }
        };
        &mut self.units[at]
    }

    /// The control unit that answered a functional request on `response`.
    fn functional_unit(&mut self, response: CanId) -> Result<&mut Unit> {
        let request = match response.bits() {
            IdBits::Eleven => response
                .raw()
                .checked_sub(RESPONSE_OFFSET)
                .and_then(CanId::new),
            IdBits::TwentyNine => {
                CanId::extended(PHYSICAL_REQUEST_29BIT | (response.raw() & 0xFF) << 8)
            }
        };
        // An identifier a functional address is answered on always has a request
        // identifier, so this error means the message came from somewhere else.
        let request = request.ok_or(Error::BadAnswer {
            service: SUPPORTED_PIDS[0],
            fault: AnswerFault::OutsideTarget,
            response: Vec::new(),
        })?;
        Ok(self.unit(response, request))
    }

    /// The vehicle information of the control unit that answers on `response`.
    fn information(&mut self, response: CanId) -> Result<&mut ObdInformation> {
        let unit = self.functional_unit(response)?;
        Ok(unit.obd_information.get_or_insert(ObdInformation {
            supported: Outcome::NoAnswer,
            vin: None,
            calibration_ids: None,
            ecu_name: None,
        }))
    }
}

/// Sorts the result of a read from one control unit into what that unit did, which is an
/// outcome, and a failure of the exchange itself, which ends discovery.
fn outcome(result: Result<Vec<u8>>) -> Result<Outcome> {
    match result {
        Ok(record) => Ok(Outcome::Positive(Private(record))),
        Err(Error::NoAnswer { .. }) => Ok(Outcome::NoAnswer),
        Err(Error::Negative { code, .. }) => Ok(Outcome::Negative(code)),
        Err(Error::PendingWithoutAnswer { .. }) => Ok(Outcome::PendingOnly),
        Err(
            error @ (Error::Driver(_)
            | Error::Refused(_)
            | Error::BadAnswer {
                fault: AnswerFault::OutsideTarget,
                ..
            }),
        ) => Err(error),
        Err(error @ Error::BadAnswer { .. }) => Ok(Outcome::Unusable(Private(error))),
    }
}

/// Bytes as hex digits separated by spaces.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
