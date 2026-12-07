//! The operations: the reviewed, named things the gate can do to a control unit.
//!
//! The list in this file is the whole of what can be written. An entry fixes its
//! service, its parameters and what is read before and after. There is no entry that
//! takes bytes, and none is made at run time: adding one is a reviewed change to this
//! file (`docs/write-gate.md`, decision D7).

use std::time::Duration;

/// The order capabilities are built and proven in (`docs/write-gate.md`, section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Clearing the stored trouble codes of one control unit.
    One,
}

impl Stage {
    /// The number of the stage.
    pub fn number(self) -> u8 {
        match self {
            Stage::One => 1,
        }
    }
}

/// Where a byte of a request, or a rule of an operation, comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    /// What is taken from the source.
    pub what: &'static str,
    /// The source.
    pub source: &'static str,
}

/// A kind of control unit an operation has evidence for: the exact part number and
/// software numbers the unit reports, as hex digits of the bytes it answers with.
/// There is no pattern and no "newer than".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitType {
    /// Data identifier F187, the spare part number.
    pub part_number: &'static str,
    /// Data identifier F188, the software number, if the unit reports one.
    pub software_number: Option<&'static str>,
    /// Data identifier F189, the software version, if the unit reports one.
    pub software_version: Option<&'static str>,
    /// The evidence from a unit of this type: the record of a dry run on a vehicle,
    /// by its SHA-256 and a description, never by content.
    pub evidence: &'static str,
}

/// What an operation does, with every byte it sends. Private: nothing outside this
/// module makes one, so nothing outside it adds an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// UDS service 14 with a group of three bytes, to one control unit.
    ClearStoredCodes { group: [u8; 3] },
}

/// A reviewed operation. Values of this type exist only as the entries of
/// [`operations`]. It has no public constructor and cannot be read from a file.
///
/// ```
/// let clear = obdkit_stn::write::operation("clear-stored-trouble-codes").unwrap();
/// assert_eq!(clear.stage().number(), 1);
/// assert!(clear.irreversible());
/// ```
///
/// Its fields are read through its functions and cannot be set, so the unit types an
/// operation has evidence for cannot be widened from outside:
///
/// ```
/// use obdkit_stn::write::{Operation, UnitType};
/// fn units(operation: &Operation) -> &'static [UnitType] {
///     operation.units()
/// }
/// ```
///
/// ```compile_fail
/// use obdkit_stn::write::{Operation, UnitType};
/// fn units(operation: &Operation) -> &'static [UnitType] {
///     operation.units
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct Operation {
    name: &'static str,
    version: u32,
    stage: Stage,
    summary: &'static str,
    costs: &'static [&'static str],
    kind: Kind,
    units: &'static [UnitType],
    sources: &'static [Source],
    irreversible: bool,
    pending_cap: Duration,
}

impl Operation {
    /// The name the operation is chosen by.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The version of the definition. A change to what the operation sends, reads or
    /// expects raises it, and the evidence for a unit type has to be gathered again.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The stage the operation belongs to.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// What the operation does, in a sentence.
    pub fn summary(&self) -> &'static str {
        self.summary
    }

    /// What the operation costs, in plain words, for the report of a dry run.
    pub fn costs(&self) -> &'static [&'static str] {
        self.costs
    }

    /// The unit types the operation has evidence for. A unit that is not among them
    /// is refused at execute.
    pub fn units(&self) -> &'static [UnitType] {
        self.units
    }

    /// Where each byte and each rule of the operation comes from.
    pub fn sources(&self) -> &'static [Source] {
        self.sources
    }

    /// Whether what the operation changes cannot be put back. Such an operation has
    /// no restore.
    pub fn irreversible(&self) -> bool {
        self.irreversible
    }

    /// How long the gate waits in all for the answer to the write, however often the
    /// control unit answers "response pending".
    pub fn pending_cap(&self) -> Duration {
        self.pending_cap
    }

    pub(super) fn kind(&self) -> Kind {
        self.kind
    }
}

/// UDS ClearDiagnosticInformation.
const CLEAR_DIAGNOSTIC_INFORMATION: u8 = 0x14;
/// The group that stands for every group of trouble codes.
const ALL_GROUPS: [u8; 3] = [0xFF, 0xFF, 0xFF];

/// The unit types the clear has evidence for. None: nothing has run on a vehicle. A
/// type is added by a reviewed change that cites the record of a dry run on a unit of
/// that type (`docs/write-gate.md`, G4.3, G8.4 and decision D8).
#[cfg(not(test))]
const CLEAR_UNITS: &[UnitType] = &[];

/// For the tests of this crate, the control unit the simulated vehicle has.
#[cfg(test)]
const CLEAR_UNITS: &[UnitType] = &[UnitType {
    part_number: "53494D2D50415254",
    software_number: Some("53494D2D5357"),
    software_version: None,
    evidence: "the simulated control unit of the tests",
}];

const OPERATIONS: &[Operation] = &[Operation {
    name: "clear-stored-trouble-codes",
    version: 1,
    stage: Stage::One,
    summary: "clear the stored trouble codes of one control unit (UDS service 14, every \
              group), after reading and recording every code with its status, its \
              snapshot records and its extended data",
    costs: &[
        "It cannot be undone. The record made before it is the only copy of what it \
         erases.",
        "Snapshot (freeze frame) records and extended data of the codes are erased with \
         them.",
        "The readiness monitors start again. An emissions inspection can fail until \
         they have completed, which takes specific drive cycles.",
        "Some control units reset learned values as well. What this unit resets besides \
         its codes is known only after the first clear on its type.",
        "Codes a unit keeps elsewhere (permanent codes, a mirror memory) are not read \
         and not expected to change.",
    ],
    kind: Kind::ClearStoredCodes { group: ALL_GROUPS },
    units: CLEAR_UNITS,
    sources: &[
        Source {
            what: "the request: service 14 and a group of three bytes, FFFFFF for every \
                   group, with no sub-function; the positive response 54; a negative \
                   response 7F 14 and a code",
            source: "ISO 14229-1, ClearDiagnosticInformation",
        },
        Source {
            what: "what is read first and after: service 19 sub-function 02 with status \
                   mask FF, and for each stored code sub-function 04 (snapshot records) \
                   and 06 (extended data records) with record number FF",
            source: "ISO 14229-1, ReadDTCInformation",
        },
        Source {
            what: "the value expected after: in every record the status bits test \
                   failed, test failed this operation cycle, pending, confirmed, test \
                   failed since last clear and warning indicator requested are 0",
            source: "ISO 14229-1, the definitions of the DTC status bits",
        },
        Source {
            what: "the identification read from the unit: data identifiers F186, F187, \
                   F188, F189, F18C, F190 and F191",
            source: "ISO 14229-1, the data identifiers it reserves",
        },
        Source {
            what: "the vehicle identification number, the vehicle speed and the control \
                   module voltage over the legislated address: service 09 information \
                   type 02, service 01 PIDs 0D and 42",
            source: "SAE J1979 / ISO 15031-5",
        },
    ],
    irreversible: true,
    pending_cap: Duration::from_secs(30),
}];

/// The list of operations. Adding an entry is a reviewed change to this file.
pub fn operations() -> &'static [Operation] {
    OPERATIONS
}

/// The operation called `name`, if the list has it.
pub fn operation(name: &str) -> Option<&'static Operation> {
    OPERATIONS.iter().find(|operation| operation.name == name)
}

impl Kind {
    /// The bytes of the one state-changing request of the operation, service first.
    pub(super) fn request(self) -> Vec<u8> {
        match self {
            Kind::ClearStoredCodes { group } => {
                let mut request = vec![CLEAR_DIAGNOSTIC_INFORMATION];
                request.extend_from_slice(&group);
                request
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_one_operation_of_stage_one() {
        let names: Vec<&str> = operations().iter().map(Operation::name).collect();
        assert_eq!(names, ["clear-stored-trouble-codes"]);
        let clear = operation("clear-stored-trouble-codes").unwrap();
        assert_eq!(clear.version(), 1);
        assert_eq!(clear.stage(), Stage::One);
        assert_eq!(clear.stage().number(), 1);
        assert!(clear.irreversible());
        assert_eq!(clear.pending_cap(), Duration::from_secs(30));
        assert!(!clear.summary().is_empty() && clear.costs().len() == 5);
        assert!(clear.sources().len() >= 5);
        assert_eq!(operation("clear"), None);
        assert_eq!(operation("CLEAR-STORED-TROUBLE-CODES"), None);
        assert_eq!(operation(""), None);
    }

    #[test]
    fn exactly_these_bytes_can_be_the_request_of_an_operation() {
        // Written out here, not taken from the list: every request any operation can
        // make, across all operations. There is one, and it has no parameter.
        let requests: Vec<Vec<u8>> = operations()
            .iter()
            .map(|operation| operation.kind().request())
            .collect();
        assert_eq!(requests, [vec![0x14, 0xFF, 0xFF, 0xFF]]);
        let services: Vec<u8> = requests.iter().map(|request| request[0]).collect();
        assert_eq!(services, [0x14]);
    }

    #[test]
    fn no_operation_holds_a_service_of_the_never_list() {
        // `docs/write-gate.md`, "Never", and the services of the stages that are not
        // built: OBD clear (04), session control, reset, security access,
        // communication control, dynamic definitions, writes of data, input and output
        // control, routines, download, upload, transfer, write memory by address, DTC
        // settings and link control.
        let never = [
            0x04u8, 0x08, 0x10, 0x11, 0x23, 0x27, 0x28, 0x2C, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x34,
            0x35, 0x36, 0x37, 0x3B, 0x3D, 0x85, 0x87,
        ];
        for operation in operations() {
            let request = operation.kind().request();
            assert!(
                !never.contains(&request[0]),
                "{}: service {:02X}",
                operation.name(),
                request[0]
            );
            // A request of one frame, so that no part of it is cut off and sent alone.
            assert!((1..=7).contains(&request.len()), "{}", operation.name());
        }
    }

    #[test]
    fn a_unit_type_in_the_tests_is_hex_digits_of_whole_bytes() {
        for unit in operations().iter().flat_map(|operation| operation.units()) {
            for digits in [
                Some(unit.part_number),
                unit.software_number,
                unit.software_version,
            ]
            .into_iter()
            .flatten()
            {
                assert!(digits.len() % 2 == 0 && !digits.is_empty(), "{digits}");
                assert!(
                    digits
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
                    "{digits}"
                );
            }
            assert!(!unit.evidence.is_empty());
        }
    }
}
