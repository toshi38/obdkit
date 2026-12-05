use super::*;
use crate::fake::{Answers, Bus, Event};
use std::rc::Rc;

/// A vehicle identification number that belongs to no vehicle.
const FAKE_VIN: &[u8; 17] = b"FAKEVNFRTESTSAMPL";
/// A serial number that belongs to no control unit.
const FAKE_SERIAL: &[u8] = b"NOTASERIAL";
const FAKE_PART: &[u8] = b"PART-A";

const PROBE: [u8; 3] = [0x22, 0xF1, 0x86];
const HS: Protocol = Protocol::HsCan500Kbps;
const HS_29: Protocol = Protocol::HsCan500Kbps29Bit;

// Building plans.

fn options(sweep: Sweep) -> Options {
    Options {
        sweep,
        ..Options::default()
    }
}

/// Probes only: no vehicle information and no identifiers.
fn presence_only(sweep: Sweep) -> Options {
    Options {
        sweep,
        identifiers: Vec::new(),
        obd_information: false,
        ..Options::default()
    }
}

fn plan(protocol: Protocol, options: &Options) -> Plan {
    Plan::new(protocol, options).unwrap()
}

fn pair(request: u32, response: u32) -> CanTarget {
    let id = |raw| {
        if raw > 0x7FF {
            CanId::extended(raw).unwrap()
        } else {
            CanId::new(raw).unwrap()
        }
    };
    CanTarget::physical(id(request), id(response)).unwrap()
}

/// The probes of a plan as request identifier, target and request bytes.
fn probes(plan: &Plan) -> Vec<(u32, CanTarget, Vec<u8>)> {
    plan.probes()
        .map(|probe| {
            (
                probe.target().request_id().raw(),
                *probe.target(),
                probe.request().bytes().to_vec(),
            )
        })
        .collect()
}

fn left_out(plan: &Plan) -> Vec<(u32, Option<u32>)> {
    plan.not_probed()
        .iter()
        .map(|entry| (entry.request.raw(), entry.response.map(CanId::raw)))
        .collect()
}

#[test]
fn the_default_plan_for_11_bit_identifiers() {
    let plan = plan(HS, &Options::default());

    let mut expected = vec![(0x7DF, CanTarget::obd_functional(), vec![0x01, 0x00])];
    // 700 to 7D6, then the legislated 7E0 to 7E7, then 7F0 to 7F7, each answered 8 above.
    for request in (0x700..=0x7D6).chain(0x7E0..=0x7E7).chain(0x7F0..=0x7F7) {
        expected.push((request, pair(request, request + 8), PROBE.to_vec()));
    }
    assert_eq!(expected.len(), 232);
    assert_eq!(probes(&plan), expected);

    assert_eq!(
        left_out(&plan),
        [
            (0x7D7, Some(0x7DF)),
            (0x7D8, Some(0x7E0)),
            (0x7D9, Some(0x7E1)),
            (0x7DA, Some(0x7E2)),
            (0x7DB, Some(0x7E3)),
            (0x7DC, Some(0x7E4)),
            (0x7DD, Some(0x7E5)),
            (0x7DE, Some(0x7E6)),
            (0x7DF, Some(0x7E7)),
            (0x7E8, Some(0x7F0)),
            (0x7E9, Some(0x7F1)),
            (0x7EA, Some(0x7F2)),
            (0x7EB, Some(0x7F3)),
            (0x7EC, Some(0x7F4)),
            (0x7ED, Some(0x7F5)),
            (0x7EE, Some(0x7F6)),
            (0x7EF, Some(0x7F7)),
        ]
    );
    // Each is a target the driver refuses, for the reason the driver gives.
    let reasons: Vec<String> = plan
        .not_probed()
        .iter()
        .map(|entry| match &entry.reason {
            NotProbedReason::Refused(obdkit_stn::Error::RequestRefused(why)) => why.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(reasons[0].contains("7DF is the functional address"));
    for (reason, response) in reasons[1..8].iter().zip(0x7E0..) {
        let expected = format!("{response:03X} is an OBD request identifier");
        assert!(reason.contains(&expected), "{reason}");
    }
    assert!(reasons[8].contains("7DF is the functional address"));
    for (reason, request) in reasons[9..].iter().zip(0x7E8..) {
        let expected = format!("{request:03X} is an OBD response identifier");
        assert!(reason.contains(&expected), "{reason}");
    }

    assert_eq!(plan.protocol(), HS);
    assert_eq!(plan.pause(), Duration::from_millis(50));
    assert_eq!(plan.identifiers(), [0xF187, 0xF189, 0xF191, 0xF18C, 0xF190]);
    assert!(plan.obd_information());
    assert_eq!(plan.max_requests(), 232 + 4 + 231 * 5);
}

#[test]
fn the_default_plan_for_29_bit_identifiers() {
    let plan = plan(HS_29, &Options::default());

    let mut expected = vec![(
        0x18DB_33F1,
        CanTarget::obd_functional_29bit(),
        vec![0x01, 0x00],
    )];
    for address in (0x00..=0x32u32).chain(0x34..=0xF0).chain(0xF2..=0xFD) {
        let request = 0x18DA_00F1 | address << 8;
        expected.push((
            request,
            pair(request, 0x18DA_F100 | address),
            PROBE.to_vec(),
        ));
    }
    assert_eq!(expected.len(), 253);
    assert_eq!(probes(&plan), expected);

    assert_eq!(
        left_out(&plan),
        [
            (0x18DA_33F1, Some(0x18DA_F133)),
            (0x18DA_F1F1, Some(0x18DA_F1F1)),
            (0x18DA_FEF1, Some(0x18DA_F1FE)),
            (0x18DA_FFF1, Some(0x18DA_F1FF)),
        ]
    );
    for entry in plan.not_probed() {
        assert!(matches!(
            entry.reason,
            NotProbedReason::Refused(obdkit_stn::Error::RequestRefused(_))
        ));
    }
    assert_eq!(plan.max_requests(), 253 + 4 + 252 * 5);
}

#[test]
fn a_restricted_range_is_probed_and_nothing_else() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x7DC..=0x7EA)));
    assert_eq!(
        probes(&plan),
        [
            (0x7DF, CanTarget::obd_functional(), vec![0x01, 0x00]),
            (0x7E0, pair(0x7E0, 0x7E8), PROBE.to_vec()),
            (0x7E1, pair(0x7E1, 0x7E9), PROBE.to_vec()),
            (0x7E2, pair(0x7E2, 0x7EA), PROBE.to_vec()),
            (0x7E3, pair(0x7E3, 0x7EB), PROBE.to_vec()),
            (0x7E4, pair(0x7E4, 0x7EC), PROBE.to_vec()),
            (0x7E5, pair(0x7E5, 0x7ED), PROBE.to_vec()),
            (0x7E6, pair(0x7E6, 0x7EE), PROBE.to_vec()),
            (0x7E7, pair(0x7E7, 0x7EF), PROBE.to_vec()),
        ]
    );
    assert_eq!(
        left_out(&plan),
        [
            (0x7DC, Some(0x7E4)),
            (0x7DD, Some(0x7E5)),
            (0x7DE, Some(0x7E6)),
            (0x7DF, Some(0x7E7)),
            (0x7E8, Some(0x7F0)),
            (0x7E9, Some(0x7F1)),
            (0x7EA, Some(0x7F2)),
        ]
    );
    assert_eq!(plan.max_requests(), 9);

    let one = Plan::new(
        HS,
        &Options {
            functional_probe: false,
            ..presence_only(Sweep::Requests(0x712..=0x712))
        },
    )
    .unwrap();
    assert_eq!(probes(&one), [(0x712, pair(0x712, 0x71A), PROBE.to_vec())]);
    assert!(one.not_probed().is_empty());
}

#[test]
fn request_identifiers_above_7f7_have_no_response_identifier() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x7F6..=0x7FF)));
    assert_eq!(
        probes(&plan)[1..],
        [
            (0x7F6, pair(0x7F6, 0x7FE), PROBE.to_vec()),
            (0x7F7, pair(0x7F7, 0x7FF), PROBE.to_vec()),
        ]
    );
    assert_eq!(
        left_out(&plan),
        (0x7F8..=0x7FF)
            .map(|request| (request, None))
            .collect::<Vec<_>>()
    );
    for entry in plan.not_probed() {
        assert!(matches!(
            entry.reason,
            NotProbedReason::NoResponseIdentifier
        ));
    }
}

#[test]
fn a_restricted_range_of_29_bit_addresses() {
    let plan = plan(HS_29, &presence_only(Sweep::Addresses(0x32..=0x34)));
    assert_eq!(
        probes(&plan),
        [
            (
                0x18DB_33F1,
                CanTarget::obd_functional_29bit(),
                vec![0x01, 0x00]
            ),
            (0x18DA_32F1, pair(0x18DA_32F1, 0x18DA_F132), PROBE.to_vec()),
            (0x18DA_34F1, pair(0x18DA_34F1, 0x18DA_F134), PROBE.to_vec()),
        ]
    );
    assert_eq!(left_out(&plan), [(0x18DA_33F1, Some(0x18DA_F133))]);
}

#[test]
fn the_functional_probe_and_the_sweep_can_each_be_left_out() {
    let only_functional = plan(HS, &presence_only(Sweep::None));
    assert_eq!(
        probes(&only_functional),
        [(0x7DF, CanTarget::obd_functional(), vec![0x01, 0x00])]
    );
    assert!(only_functional.not_probed().is_empty());
    assert_eq!(only_functional.max_requests(), 1);

    let only_sweep = plan(
        HS_29,
        &Options {
            functional_probe: false,
            ..presence_only(Sweep::Addresses(0x10..=0x10))
        },
    );
    assert_eq!(
        probes(&only_sweep),
        [(0x18DA_10F1, pair(0x18DA_10F1, 0x18DA_F110), PROBE.to_vec())]
    );
}

#[test]
fn every_protocol_gets_the_plan_for_its_identifier_length() {
    for protocol in [
        Protocol::HsCan500Kbps,
        Protocol::HsCan250Kbps,
        Protocol::MsCan125Kbps,
    ] {
        let plan = plan(protocol, &Options::default());
        assert_eq!(plan.probes().count(), 232, "{protocol:?}");
        assert_eq!(plan.protocol(), protocol);
    }
    for protocol in [Protocol::HsCan500Kbps29Bit, Protocol::HsCan250Kbps29Bit] {
        assert_eq!(
            plan(protocol, &Options::default()).probes().count(),
            253,
            "{protocol:?}"
        );
    }
}

#[test]
fn no_plan_transmits_where_a_control_unit_answers_or_shares_a_response_identifier() {
    let plans = [
        plan(HS, &Options::default()),
        plan(HS, &options(Sweep::Requests(0x700..=0x7FF))),
        plan(HS_29, &Options::default()),
        plan(HS_29, &options(Sweep::Addresses(0x00..=0xFF))),
    ];
    for plan in &plans {
        let mut responses = Vec::new();
        let mut last_request = None;
        for probe in plan.probes().skip(1) {
            let request = probe.target().request_id();
            let Responders::One(response) = probe.target().responders() else {
                panic!("a functional target in the sweep");
            };
            assert_eq!(request.bits(), plan.protocol().id_bits());
            assert_eq!(probe.request().bytes(), PROBE);
            assert!(!(0x7E8..=0x7EF).contains(&request.raw()), "{request}");
            assert_ne!(request.raw(), 0x7DF);
            assert_ne!(request.raw(), 0x18DB_33F1);
            assert!(!responses.contains(&response), "{response} twice");
            responses.push(response);
            assert!(last_request < Some(request.raw()), "not ascending");
            last_request = Some(request.raw());
        }
    }
}

#[test]
fn options_that_make_no_plan_are_refused() {
    let refused = |protocol, options: Options| Plan::new(protocol, &options).unwrap_err();

    for range in [
        0x6FF..=0x710,
        0x7F0..=0x800,
        0x000..=0x7FF,
        0x100..=0x200,
        0x800..=0x900,
        0x18DA_10F1..=0x18DA_10F1,
    ] {
        let (first, last) = (*range.start(), *range.end());
        assert!(
            matches!(
                refused(HS, options(Sweep::Requests(range))),
                PlanError::OutsideDiagnosticIdentifiers { first: f, last: l } if f == first && l == last
            ),
            "{first:X} to {last:X}"
        );
    }
    #[allow(clippy::reversed_empty_ranges)]
    let backwards = 0x710..=0x700;
    assert!(matches!(
        refused(HS, options(Sweep::Requests(backwards))),
        PlanError::EmptySweep
    ));
    #[allow(clippy::reversed_empty_ranges)]
    let backwards = 0x20..=0x10;
    assert!(matches!(
        refused(HS_29, options(Sweep::Addresses(backwards))),
        PlanError::EmptySweep
    ));
    assert!(matches!(
        refused(HS_29, options(Sweep::Requests(0x700..=0x710))),
        PlanError::SweepForOtherProtocol
    ));
    assert!(matches!(
        refused(HS, options(Sweep::Addresses(0x10..=0x20))),
        PlanError::SweepForOtherProtocol
    ));

    let reading = |identifiers: &[u16]| Options {
        identifiers: identifiers.to_vec(),
        ..Options::default()
    };
    for identifier in [0x0000, 0x0100, 0xF17F, 0xF200, 0xF010, 0xFFFF] {
        assert!(
            matches!(
                refused(HS, reading(&[0xF187, identifier])),
                PlanError::NotAnIdentificationIdentifier(found) if found == identifier
            ),
            "{identifier:04X}"
        );
    }
    assert!(matches!(
        refused(HS, reading(&[0xF187, 0xF190, 0xF187])),
        PlanError::RepeatedIdentifier(0xF187)
    ));
    assert!(matches!(
        refused(HS, reading(&[0xF186])),
        PlanError::RepeatedIdentifier(0xF186)
    ));
    let many: Vec<u16> = (0xF187..0xF187 + 17).collect();
    assert!(matches!(
        refused(HS, reading(&many)),
        PlanError::TooManyIdentifiers { given: 17 }
    ));
    assert!(Plan::new(HS, &reading(&many[..16])).is_ok());

    assert!(matches!(
        refused(
            HS,
            Options {
                functional_probe: false,
                ..Options::default()
            }
        ),
        PlanError::ObdInformationWithoutFunctionalProbe
    ));
    assert!(matches!(
        refused(
            HS,
            Options {
                functional_probe: false,
                ..presence_only(Sweep::None)
            }
        ),
        PlanError::NothingToProbe
    ));
}

#[test]
fn every_plan_error_describes_itself() {
    use std::error::Error as _;
    let cases: Vec<(PlanError, &[&str])> = vec![
        (
            PlanError::OutsideDiagnosticIdentifiers {
                first: 0x6FF,
                last: 0x710,
            },
            &["6FF", "710", "700 to 7FF"],
        ),
        (PlanError::EmptySweep, &["empty"]),
        (PlanError::SweepForOtherProtocol, &["another length"]),
        (
            PlanError::NotAnIdentificationIdentifier(0x0100),
            &["0100", "F180 to F1FF"],
        ),
        (PlanError::RepeatedIdentifier(0xF187), &["F187", "twice"]),
        (
            PlanError::TooManyIdentifiers { given: 17 },
            &["17", "limit of 16"],
        ),
        (
            PlanError::ObdInformationWithoutFunctionalProbe,
            &["functional probe"],
        ),
        (PlanError::NothingToProbe, &["no functional probe"]),
        (
            PlanError::Refused(obdkit_stn::Error::RequestRefused("nope".into())),
            &["refused", "nope"],
        ),
    ];
    for (error, expected) in cases {
        let text = error.to_string();
        for part in expected {
            assert!(text.contains(part), "`{text}` should contain `{part}`");
        }
        assert_eq!(
            error.source().is_some(),
            matches!(error, PlanError::Refused(_))
        );
    }
}

#[test]
fn a_plan_prints_exactly_what_it_would_send() {
    let plan = plan(
        HS,
        &Options {
            sweep: Sweep::Requests(0x7DE..=0x7E1),
            identifiers: vec![0xF187, 0xF1A2],
            pause: Duration::from_millis(20),
            ..Options::default()
        },
    );
    let expected = "\
Discovery on HsCan500Kbps, 20 ms between requests, at most 11 requests.
Probes, in this order (3):
    1  7DF -> 7E8 to 7EF  01 00
    2  7E0 -> 7E8  22 F1 86
    3  7E1 -> 7E9  22 F1 86
A probe is left out when a control unit has been heard on its request identifier.
Not probed (2):
       7DE -> 7E6  request refused: 7E6 is an OBD request identifier (7E0 to 7E7), which \
no control unit answers on
       7DF -> 7E7  request refused: 7DF is the functional address, not one control unit
Then, if a control unit answered 01 00 positively, to 7DF:
       09 00
       09 02  if a control unit lists it in its answer to 09 00
       09 04  if a control unit lists it in its answer to 09 00
       09 0A  if a control unit lists it in its answer to 09 00
Then, to each control unit that answered 22 F1 86 positively or with code 31 or 33, for \
as long as it goes on answering that way:
       22 F1 87  vehicle manufacturer spare part number
       22 F1 A2
";
    assert_eq!(plan.to_string(), expected);
}

#[test]
fn a_plan_prints_every_reason_and_leaves_out_what_it_does_not_do() {
    let text = plan(HS, &presence_only(Sweep::Requests(0x7D7..=0x7FF))).to_string();
    for line in [
        "    1  7DF -> 7E8 to 7EF  01 00\n",
        "       7D7 -> 7DF  request refused: 7DF is the functional address",
        "       7E8 -> 7F0  request refused: 7E8 is an OBD response identifier (7E8 to 7EF)",
        "       7F8 -> none  the identifier plus 8 is above 7FF\n",
    ] {
        assert!(text.contains(line), "`{line}` missing from:\n{text}");
    }
    assert!(!text.contains("Then"), "{text}");

    let text = plan(HS_29, &options(Sweep::Addresses(0x10..=0x10))).to_string();
    for line in [
        "Discovery on HsCan500Kbps29Bit, 50 ms between requests, at most 11 requests.\n",
        "    1  18DB33F1 -> 18DAF100 to 18DAF1FF  01 00\n",
        "    2  18DA10F1 -> 18DAF110  22 F1 86\n",
        "to 18DB33F1:\n",
        "       22 F1 8C  ECU serial number\n",
        "       22 F1 90  vehicle identification number\n",
    ] {
        assert!(text.contains(line), "`{line}` missing from:\n{text}");
    }
}

#[test]
fn the_identification_identifiers_have_their_standard_names() {
    assert_eq!(
        identifier_name(SPARE_PART_NUMBER),
        Some("vehicle manufacturer spare part number")
    );
    assert_eq!(
        identifier_name(SOFTWARE_VERSION),
        Some("vehicle manufacturer ECU software version number")
    );
    assert_eq!(identifier_name(SERIAL_NUMBER), Some("ECU serial number"));
    assert_eq!(identifier_name(VIN), Some("vehicle identification number"));
    assert_eq!(
        identifier_name(HARDWARE_NUMBER),
        Some("vehicle manufacturer ECU hardware number")
    );
    assert_eq!(identifier_name(ODX_FILE), Some("ODX file"));
    assert_eq!(
        identifier_name(PROBE_IDENTIFIER),
        Some("active diagnostic session")
    );
    assert_eq!(
        [
            SPARE_PART_NUMBER,
            SOFTWARE_VERSION,
            SERIAL_NUMBER,
            VIN,
            HARDWARE_NUMBER,
            ODX_FILE
        ],
        [0xF187, 0xF189, 0xF18C, 0xF190, 0xF191, 0xF19E]
    );
    // Reserved, and the ranges left to the manufacturer and the supplier.
    for unnamed in [
        0xF17F, 0xF18F, 0xF19F, 0xF1A0, 0xF1A2, 0xF1EF, 0xF1F0, 0xF1FF,
    ] {
        assert_eq!(identifier_name(unnamed), None, "{unnamed:04X}");
    }
    let named = (0xF180..=0xF19Eu16)
        .filter(|identifier| identifier_name(*identifier).is_some())
        .count();
    assert_eq!(named, 30);
}

// Running plans against a vehicle written by the test.

/// A control unit of the test vehicle.
#[derive(Clone)]
struct Ecu {
    request: u32,
    response: u32,
    /// What it sends for each request it knows, to a physical or a functional request
    /// alike. It is silent for every other request.
    replies: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
}

fn ecu(request: u32, response: u32) -> Ecu {
    Ecu {
        request,
        response,
        replies: Vec::new(),
    }
}

impl Ecu {
    fn on(mut self, request: &[u8], messages: &[&[u8]]) -> Ecu {
        self.replies.push((
            request.to_vec(),
            messages.iter().map(|message| message.to_vec()).collect(),
        ));
        self
    }

    fn says(&self, request: &[u8]) -> Vec<(u32, Vec<u8>)> {
        self.replies
            .iter()
            .filter(|(known, _)| known == request)
            .flat_map(|(_, messages)| {
                messages
                    .iter()
                    .map(|message| (self.response, message.clone()))
            })
            .collect()
    }
}

/// The answers of a vehicle made of `ecus`: a functional request reaches every unit that
/// answers on an identifier of the target, a physical one the unit it is addressed to.
fn vehicle(ecus: Vec<Ecu>) -> impl FnMut(usize, &CanTarget, &[u8]) -> Answers {
    move |_, target, request| {
        let id = |raw| match target.id_bits() {
            IdBits::Eleven => CanId::new(raw),
            IdBits::TwentyNine => CanId::extended(raw),
        };
        let physical = matches!(target.responders(), Responders::One(_));
        Ok(ecus
            .iter()
            .filter(|ecu| {
                id(ecu.response).is_some_and(|response| target.responders().accepts(response))
                    && (!physical || ecu.request == target.request_id().raw())
            })
            .flat_map(|ecu| ecu.says(request))
            .collect())
    }
}

/// A vehicle whose `at`-th request, counted from zero, fails with `error`.
fn failing(
    at: usize,
    error: obdkit_stn::Error,
    ecus: Vec<Ecu>,
) -> impl FnMut(usize, &CanTarget, &[u8]) -> Answers {
    let mut error = Some(error);
    let mut vehicle = vehicle(ecus);
    move |number, target, request| {
        if number == at {
            return Err(error.take().expect("the failing request is made once"));
        }
        vehicle(number, target, request)
    }
}

/// Runs `plan` and returns the outcome with everything the bus saw, pauses included.
fn run_on(
    plan: &Plan,
    answer: impl FnMut(usize, &CanTarget, &[u8]) -> Answers,
) -> (std::result::Result<Report, Stopped>, Vec<Event>) {
    let mut bus = Bus::new(answer);
    let events = Rc::clone(&bus.events);
    let pauses = Rc::clone(&bus.events);
    let outcome = discover(&mut bus, plan, |pause| {
        pauses.borrow_mut().push(Event::Pause(pause))
    });
    let events = events.borrow().clone();
    (outcome, events)
}

fn run(plan: &Plan, ecus: Vec<Ecu>) -> Report {
    let (outcome, events) = run_on(plan, vehicle(ecus));
    let report = outcome.unwrap();
    assert_eq!(
        sent(&report),
        requests(&events),
        "the list of what was sent"
    );
    report
}

fn requests(events: &[Event]) -> Vec<(u32, Vec<u8>)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Request(target, request) => Some((target.request_id().raw(), request.clone())),
            Event::Pause(_) => None,
        })
        .collect()
}

fn sent(report: &Report) -> Vec<(u32, Vec<u8>)> {
    report
        .sent
        .iter()
        .map(|probe| {
            (
                probe.target().request_id().raw(),
                probe.request().bytes().to_vec(),
            )
        })
        .collect()
}

fn unit(report: &Report, response: u32) -> &Unit {
    report
        .units
        .iter()
        .find(|unit| unit.response.raw() == response)
        .unwrap_or_else(|| panic!("no unit on {response:X}"))
}

fn heard(report: &Report) -> Vec<u32> {
    report
        .units
        .iter()
        .map(|unit| unit.response.raw())
        .collect()
}

fn positive(outcome: &Outcome) -> &[u8] {
    match outcome {
        Outcome::Positive(record) => record.expose(),
        other => panic!("expected a positive outcome, got {other:?}"),
    }
}

fn unusable(outcome: &Outcome) -> (&AnswerFault, &[u8]) {
    match outcome {
        Outcome::Unusable(error) => match error.expose() {
            Error::BadAnswer {
                fault, response, ..
            } => (fault, response),
            other => panic!("expected a bad answer, got {other}"),
        },
        other => panic!("expected an unusable outcome, got {other:?}"),
    }
}

/// What became of the probe sent on `request`.
fn probe_result(report: &Report, request: u32) -> &ProbeResult {
    &report
        .probes
        .iter()
        .find(|record| record.probe.target().request_id().raw() == request)
        .unwrap_or_else(|| panic!("no probe on {request:X}"))
        .result
}

fn answered(ids: &[u32]) -> ProbeResult {
    ProbeResult::Sent {
        answered: ids
            .iter()
            .map(|raw| {
                if *raw > 0x7FF {
                    CanId::extended(*raw).unwrap()
                } else {
                    CanId::new(*raw).unwrap()
                }
            })
            .collect(),
    }
}

/// The eight legislated pairs, probes only.
fn obd_pairs() -> Plan {
    plan(HS, &presence_only(Sweep::Requests(0x7E0..=0x7E7)))
}

fn info(info_type: u8, item: &[u8]) -> Vec<u8> {
    [&[0x49, info_type, 0x01][..], item].concat()
}

fn record(identifier: u16, data: &[u8]) -> Vec<u8> {
    let [high, low] = identifier.to_be_bytes();
    [&[0x62, high, low][..], data].concat()
}

fn read(identifier: u16) -> Vec<u8> {
    let [high, low] = identifier.to_be_bytes();
    vec![0x22, high, low]
}

#[test]
fn a_silent_bus_gets_every_probe_once_and_nothing_else() {
    for options in [Options::default(), options(Sweep::Requests(0x700..=0x7FF))] {
        let plan = plan(HS, &options);
        let report = run(&plan, Vec::new());
        let planned: Vec<(u32, Vec<u8>)> = probes(&plan)
            .into_iter()
            .map(|(request, _, bytes)| (request, bytes))
            .collect();
        assert_eq!(sent(&report), planned);
        assert!(report.units.is_empty() && report.strays.is_empty());
        assert_eq!(report.protocol, HS);
        assert_eq!(report.probes.len(), planned.len());
        for (record, probe) in report.probes.iter().zip(plan.probes()) {
            assert_eq!(&record.probe, probe);
            assert_eq!(record.result, answered(&[]));
        }
    }

    let plan = plan(HS_29, &Options::default());
    let report = run(&plan, Vec::new());
    assert_eq!(report.sent.len(), 253);
    assert!(report.units.is_empty());
}

#[test]
fn each_kind_of_answer_to_a_physical_probe_is_its_own_outcome() {
    let report = run(
        &obd_pairs(),
        vec![
            ecu(0x7E0, 0x7E8).on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
            ecu(0x7E1, 0x7E9).on(&PROBE, &[&[0x7F, 0x22, 0x31]]),
            ecu(0x7E2, 0x7EA).on(&PROBE, &[&[0x7F, 0x22, 0x78]]),
            ecu(0x7E3, 0x7EB).on(&PROBE, &[&[0x7F, 0x22, 0x11]]),
            ecu(0x7E4, 0x7EC).on(&PROBE, &[&[0x7F, 0x22, 0x78], &[0x62, 0xF1, 0x86, 0x03]]),
            ecu(0x7E5, 0x7ED).on(&PROBE, &[&[0x62, 0xF1, 0x90, 0x41]]),
            ecu(0x7E6, 0x7EE).on(&PROBE, &[&[0x7F, 0x22, 0x78], &[0x7F, 0x22, 0x33]]),
        ],
    );
    assert_eq!(
        heard(&report),
        [0x7E8, 0x7E9, 0x7EA, 0x7EB, 0x7EC, 0x7ED, 0x7EE]
    );
    let physical = |response| unit(&report, response).physical.as_ref().unwrap();
    assert_eq!(positive(physical(0x7E8)), [0x01]);
    assert!(matches!(
        physical(0x7E9),
        Outcome::Negative(NegativeResponseCode::RequestOutOfRange)
    ));
    assert!(matches!(physical(0x7EA), Outcome::PendingOnly));
    assert!(matches!(
        physical(0x7EB),
        Outcome::Negative(NegativeResponseCode::ServiceNotSupported)
    ));
    assert_eq!(positive(physical(0x7EC)), [0x03]);
    let (fault, message) = unusable(physical(0x7ED));
    assert_eq!(fault, &AnswerFault::OtherIdentifier);
    assert_eq!(message, [0x62, 0xF1, 0x90, 0x41]);
    assert!(matches!(
        physical(0x7EE),
        Outcome::Negative(NegativeResponseCode::SecurityAccessDenied)
    ));

    // The eighth pair was probed and stayed silent: no unit, and a record that says so.
    assert_eq!(probe_result(&report, 0x7E7), &answered(&[]));
    assert_eq!(probe_result(&report, 0x7E0), &answered(&[0x7E8]));
    assert_eq!(probe_result(&report, 0x7E2), &answered(&[0x7EA]));
    assert_eq!(probe_result(&report, 0x7E5), &answered(&[0x7ED]));
    assert_eq!(report.probes.len(), 9);

    for unit in &report.units {
        assert_eq!(unit.protocol, HS);
        assert_eq!(unit.request.raw(), unit.response.raw() - 8);
        // The functional probe was sent and none of them answered it.
        assert!(matches!(unit.functional, Some(Outcome::NoAnswer)));
        assert!(unit.obd_information.is_none() && unit.identifiers.is_empty());
    }
    // The message that answered another identifier is listed, with the probe it came with.
    assert_eq!(report.strays.len(), 1);
    assert_eq!(report.strays[0].unit.raw(), 0x7ED);
    assert_eq!(report.strays[0].message.expose(), &[0x62, 0xF1, 0x90, 0x41]);
    assert_eq!(
        sent(&report)[report.strays[0].sent],
        (0x7E5, PROBE.to_vec())
    );
}

#[test]
fn each_kind_of_answer_to_the_functional_probe_is_its_own_outcome() {
    let request = [0x01, 0x00];
    let report = run(
        &obd_pairs(),
        vec![
            ecu(0x7E0, 0x7E8).on(&request, &[&[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]]),
            ecu(0x7E1, 0x7E9).on(&request, &[&[0x7F, 0x01, 0x12]]),
            ecu(0x7E2, 0x7EA).on(&request, &[&[0x7F, 0x01, 0x78]]),
            ecu(0x7E3, 0x7EB).on(&request, &[&[0x41, 0x0C, 0x00, 0x00]]),
            ecu(0x7E4, 0x7EC).on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
        ],
    );
    assert_eq!(heard(&report), [0x7E8, 0x7E9, 0x7EA, 0x7EB, 0x7EC]);
    let functional = |response| unit(&report, response).functional.as_ref().unwrap();
    assert_eq!(positive(functional(0x7E8)), [0xBE, 0x3F, 0xA8, 0x13]);
    assert!(matches!(
        functional(0x7E9),
        Outcome::Negative(NegativeResponseCode::SubFunctionNotSupported)
    ));
    assert!(matches!(functional(0x7EA), Outcome::PendingOnly));
    assert_eq!(unusable(functional(0x7EB)).0, &AnswerFault::OtherIdentifier);
    assert!(matches!(functional(0x7EC), Outcome::NoAnswer));

    assert_eq!(
        probe_result(&report, 0x7DF),
        &answered(&[0x7E8, 0x7E9, 0x7EA, 0x7EB])
    );
    // Their own pairs were probed and only the fifth unit answered there.
    for response in [0x7E8, 0x7E9, 0x7EA, 0x7EB] {
        let unit = unit(&report, response);
        assert!(matches!(unit.physical, Some(Outcome::NoAnswer)));
        assert_eq!(unit.request.raw(), response - 8);
    }
    assert_eq!(
        positive(unit(&report, 0x7EC).physical.as_ref().unwrap()),
        [0x01]
    );
}

#[test]
fn a_unit_outside_the_sweep_is_known_from_the_functional_probe_alone() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x710)));
    let report = run(
        &plan,
        vec![
            ecu(0x7E0, 0x7E8)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
            ecu(0x705, 0x70D).on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
        ],
    );
    let engine = unit(&report, 0x7E8);
    assert!(engine.physical.is_none(), "7E0 is outside the range");
    assert_eq!(engine.request.raw(), 0x7E0);
    let other = unit(&report, 0x70D);
    // 70D is not an identifier the functional address is answered on.
    assert!(other.functional.is_none());
    assert_eq!(other.request.raw(), 0x705);
    assert!(!sent(&report).iter().any(|(request, _)| *request == 0x7E0));
}

#[test]
fn a_probe_is_withheld_when_a_unit_answers_on_its_request_identifier() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x720)));
    let report = run(
        &plan,
        vec![
            ecu(0x700, 0x708).on(&PROBE, &[&[0x7F, 0x22, 0x31]]),
            // This one would answer if it were asked on 708, which it must not be.
            ecu(0x708, 0x710).on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
            ecu(0x70A, 0x712).on(&PROBE, &[&[0x7F, 0x22, 0x78]]),
            ecu(0x710, 0x718).on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]]),
        ],
    );
    assert_eq!(heard(&report), [0x708, 0x712, 0x718]);
    for (request, answering) in [(0x708, 0x708), (0x712, 0x712), (0x718, 0x718)] {
        assert_eq!(
            probe_result(&report, request),
            &ProbeResult::Withheld {
                answering: CanId::new(answering).unwrap()
            }
        );
    }
    let transmitted: Vec<u32> = sent(&report).iter().map(|(request, _)| *request).collect();
    let mut expected = vec![0x7DF];
    expected.extend((0x700..=0x720).filter(|id| ![0x708, 0x712, 0x718].contains(id)));
    assert_eq!(transmitted, expected);
    // Every probe of the plan has its record, sent or not.
    assert_eq!(report.probes.len(), plan.probes().count());
}

#[test]
fn a_unit_found_with_29_bit_identifiers() {
    let plan = plan(HS_29, &options(Sweep::Addresses(0x0F..=0x11)));
    let report = run(
        &plan,
        vec![ecu(0x18DA_10F1, 0x18DA_F110)
            .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
            .on(&[0x09, 0x00], &[&[0x49, 0x00, 0x40, 0x00, 0x00, 0x00]])
            .on(&[0x09, 0x02], &[&info(0x02, FAKE_VIN)])
            .on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]])
            .on(&read(0xF187), &[&record(0xF187, FAKE_PART)])
            .on(&read(0xF189), &[&[0x7F, 0x22, 0x31]])],
    );
    assert_eq!(heard(&report), [0x18DA_F110]);
    let engine = unit(&report, 0x18DA_F110);
    assert_eq!(engine.protocol, HS_29);
    assert_eq!(engine.request, CanId::extended(0x18DA_10F1).unwrap());
    assert_eq!(engine.response.bits(), IdBits::TwentyNine);
    assert_eq!(
        positive(engine.functional.as_ref().unwrap()),
        [0x80, 0, 0, 0]
    );
    assert_eq!(positive(engine.physical.as_ref().unwrap()), [0x01]);
    let information = engine.obd_information.as_ref().unwrap();
    assert_eq!(
        information
            .vin
            .as_ref()
            .unwrap()
            .expose()
            .as_ref()
            .unwrap()
            .as_bytes(),
        FAKE_VIN
    );
    // The third identifier is not answered, so the fourth and fifth are not asked for.
    assert_eq!(engine.identifiers.len(), 3);
    assert_eq!(positive(&engine.identifiers[0].outcome), FAKE_PART);
    assert!(matches!(engine.identifiers[2].outcome, Outcome::NoAnswer));

    assert_eq!(
        sent(&report),
        [
            (0x18DB_33F1, vec![0x01, 0x00]),
            (0x18DA_0FF1, PROBE.to_vec()),
            (0x18DA_10F1, PROBE.to_vec()),
            (0x18DA_11F1, PROBE.to_vec()),
            (0x18DB_33F1, vec![0x09, 0x00]),
            (0x18DB_33F1, vec![0x09, 0x02]),
            (0x18DA_10F1, read(0xF187)),
            (0x18DA_10F1, read(0xF189)),
            (0x18DA_10F1, read(0xF191)),
        ]
    );
}

// Identification.

fn engine_with_everything() -> Ecu {
    ecu(0x7E0, 0x7E8)
        .on(&[0x01, 0x00], &[&[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13]])
        // Information types 02, 04, 06, 08 and 0A.
        .on(&[0x09, 0x00], &[&[0x49, 0x00, 0x55, 0x40, 0x00, 0x00]])
        .on(&[0x09, 0x02], &[&info(0x02, FAKE_VIN)])
        .on(&[0x09, 0x04], &[&info(0x04, b"CALIBRATION-0001")])
        .on(&[0x09, 0x0A], &[&info(0x0A, b"ECM-EngineControl\0\0\0")])
        .on(&PROBE, &[&[0x62, 0xF1, 0x86, 0x01]])
        .on(&read(0xF187), &[&record(0xF187, FAKE_PART)])
        .on(&read(0xF189), &[&record(0xF189, b"0042")])
        .on(&read(0xF191), &[&[0x7F, 0x22, 0x31]])
        .on(&read(0xF18C), &[&record(0xF18C, FAKE_SERIAL)])
        .on(&read(0xF190), &[&record(0xF190, FAKE_VIN)])
}

#[test]
fn a_unit_that_answers_is_identified_with_reads_in_the_planned_order() {
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E1)));
    let report = run(&plan, vec![engine_with_everything()]);

    assert_eq!(
        sent(&report),
        [
            (0x7DF, vec![0x01, 0x00]),
            (0x7E0, PROBE.to_vec()),
            (0x7E1, PROBE.to_vec()),
            (0x7DF, vec![0x09, 0x00]),
            (0x7DF, vec![0x09, 0x02]),
            (0x7DF, vec![0x09, 0x04]),
            (0x7DF, vec![0x09, 0x0A]),
            (0x7E0, read(0xF187)),
            (0x7E0, read(0xF189)),
            (0x7E0, read(0xF191)),
            (0x7E0, read(0xF18C)),
            (0x7E0, read(0xF190)),
        ]
    );
    assert_eq!(heard(&report), [0x7E8]);
    let engine = unit(&report, 0x7E8);

    let information = engine.obd_information.as_ref().unwrap();
    assert_eq!(positive(&information.supported), [0x55, 0x40, 0x00, 0x00]);
    let vin = information.vin.as_ref().unwrap().expose().as_ref().unwrap();
    assert_eq!(vin.as_bytes(), FAKE_VIN);
    let calibrations = information.calibration_ids.as_ref().unwrap().expose();
    assert_eq!(calibrations.as_ref().unwrap(), &["CALIBRATION-0001"]);
    let name = information.ecu_name.as_ref().unwrap().expose();
    assert_eq!(name.as_ref().unwrap(), "ECM-EngineControl");

    let read: Vec<u16> = engine
        .identifiers
        .iter()
        .map(|read| read.identifier)
        .collect();
    assert_eq!(read, [0xF187, 0xF189, 0xF191, 0xF18C, 0xF190]);
    assert_eq!(positive(&engine.identifiers[0].outcome), FAKE_PART);
    assert_eq!(positive(&engine.identifiers[1].outcome), b"0042");
    assert!(matches!(
        engine.identifiers[2].outcome,
        Outcome::Negative(NegativeResponseCode::RequestOutOfRange)
    ));
    assert_eq!(positive(&engine.identifiers[3].outcome), FAKE_SERIAL);
    assert_eq!(positive(&engine.identifiers[4].outcome), FAKE_VIN);
    assert!(report.strays.is_empty());
    assert!(report.sent.len() <= plan.max_requests());
}

/// A plan of the functional probe and vehicle information, and nothing else.
fn functional_only() -> Plan {
    plan(
        HS,
        &Options {
            identifiers: Vec::new(),
            ..options(Sweep::None)
        },
    )
}

/// An engine that answers the functional probe with `probe` and lists `bitmap` as its
/// information types, and has every information type to give.
fn engine_listing(probe: &[u8], bitmap: [u8; 4]) -> Ecu {
    let mut engine = engine_with_everything();
    engine
        .replies
        .retain(|(request, _)| request != &[0x01, 0x00] && request != &[0x09, 0x00]);
    engine
        .on(&[0x01, 0x00], &[probe])
        .on(&[0x09, 0x00], &[&[&[0x49, 0x00][..], &bitmap].concat()])
}

const PIDS: [u8; 6] = [0x41, 0x00, 0x80, 0x00, 0x00, 0x00];

#[test]
fn only_the_listed_information_types_are_requested() {
    let requested = |ecus: Vec<Ecu>| -> Vec<Vec<u8>> {
        sent(&run(&functional_only(), ecus))
            .into_iter()
            .map(|(request, bytes)| {
                assert_eq!(request, 0x7DF);
                bytes
            })
            .collect()
    };
    let start = [vec![0x01, 0x00], vec![0x09, 0x00]];
    let with = |more: &[[u8; 2]]| {
        let mut all = start.to_vec();
        all.extend(more.iter().map(|request| request.to_vec()));
        all
    };
    let alone = |bitmap| requested(vec![engine_listing(&PIDS, bitmap)]);

    assert_eq!(alone([0x00, 0x00, 0x00, 0x00]), with(&[]));
    assert_eq!(alone([0x40, 0x00, 0x00, 0x00]), with(&[[0x09, 0x02]]));
    assert_eq!(alone([0x10, 0x00, 0x00, 0x00]), with(&[[0x09, 0x04]]));
    assert_eq!(alone([0x00, 0x40, 0x00, 0x00]), with(&[[0x09, 0x0A]]));
    assert_eq!(
        alone([0x55, 0x40, 0x00, 0x00]),
        with(&[[0x09, 0x02], [0x09, 0x04], [0x09, 0x0A]])
    );
    // Every type but the three that are read, the bit for the next range included.
    assert_eq!(alone([0xAF, 0xBF, 0xFF, 0xFF]), with(&[]));

    // A type one unit lists is requested, whatever the others list.
    let other = ecu(0x7E1, 0x7E9)
        .on(&[0x01, 0x00], &[&PIDS])
        .on(&[0x09, 0x00], &[&[0x49, 0x00, 0x10, 0x00, 0x00, 0x00]]);
    assert_eq!(
        requested(vec![engine_listing(&PIDS, [0x40, 0x00, 0x00, 0x00]), other]),
        with(&[[0x09, 0x02], [0x09, 0x04]])
    );
}

#[test]
fn vehicle_information_is_read_only_after_a_positive_answer_to_the_functional_probe() {
    let everything = [0x55, 0x40, 0x00, 0x00];
    for not_positive in [
        &[0x7F, 0x01, 0x11][..],
        &[0x7F, 0x01, 0x78],
        &[0x41, 0x0C, 0x00, 0x00],
    ] {
        let report = run(
            &functional_only(),
            vec![engine_listing(not_positive, everything)],
        );
        assert_eq!(
            sent(&report),
            [(0x7DF, vec![0x01, 0x00])],
            "{not_positive:02X?}"
        );
        assert!(unit(&report, 0x7E8).obd_information.is_none());
    }
    // Nobody at all.
    let report = run(&functional_only(), Vec::new());
    assert_eq!(sent(&report), [(0x7DF, vec![0x01, 0x00])]);

    let report = run(&functional_only(), vec![engine_listing(&PIDS, everything)]);
    assert_eq!(sent(&report).len(), 5);

    // Switched off in the plan: not read, whatever answers.
    let plan = plan(
        HS,
        &Options {
            obd_information: false,
            ..options(Sweep::None)
        },
    );
    let report = run(&plan, vec![engine_with_everything()]);
    assert_eq!(sent(&report), [(0x7DF, vec![0x01, 0x00])]);
}

#[test]
fn each_units_vehicle_information_is_its_own() {
    let plan = plan(
        HS,
        &Options {
            identifiers: Vec::new(),
            ..options(Sweep::None)
        },
    );
    let report = run(
        &plan,
        vec![
            engine_with_everything(),
            ecu(0x7E1, 0x7E9)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(&[0x09, 0x00], &[&[0x7F, 0x09, 0x11]])
                .on(&[0x09, 0x02], &[&[0x7F, 0x09, 0x12]]),
            // Never answered the probe, and sends a name that is too short.
            ecu(0x7E2, 0x7EA).on(&[0x09, 0x0A], &[&info(0x0A, b"short")]),
            ecu(0x7E3, 0x7EB)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(&[0x09, 0x00], &[&[0x49, 0x00, 0x55, 0x40]]),
        ],
    );
    assert_eq!(heard(&report), [0x7E8, 0x7E9, 0x7EB, 0x7EA]);

    let engine = unit(&report, 0x7E8).obd_information.as_ref().unwrap();
    assert!(engine.vin.as_ref().unwrap().expose().is_ok());
    assert!(engine.ecu_name.as_ref().unwrap().expose().is_ok());

    let second = unit(&report, 0x7E9).obd_information.as_ref().unwrap();
    assert!(matches!(
        second.supported,
        Outcome::Negative(NegativeResponseCode::ServiceNotSupported)
    ));
    assert!(matches!(
        second.vin.as_ref().unwrap().expose(),
        Err(Error::Negative {
            service: 0x09,
            code: NegativeResponseCode::SubFunctionNotSupported
        })
    ));
    assert!(second.calibration_ids.is_none() && second.ecu_name.is_none());

    // First heard in answer to service 09: listed, with nothing claimed for the probe.
    let third = unit(&report, 0x7EA);
    assert!(matches!(third.functional, Some(Outcome::NoAnswer)));
    assert_eq!(third.request.raw(), 0x7E2);
    let third = third.obd_information.as_ref().unwrap();
    assert!(matches!(third.supported, Outcome::NoAnswer));
    assert!(third.vin.is_none());
    assert!(matches!(
        third.ecu_name.as_ref().unwrap().expose(),
        Err(Error::BadAnswer { .. })
    ));

    // A list of supported types that is not four bytes is not a list.
    let fourth = unit(&report, 0x7EB).obd_information.as_ref().unwrap();
    assert_eq!(
        unusable(&fourth.supported).0,
        &AnswerFault::DataLength {
            expected: 4,
            exactly: true,
            actual: 2
        }
    );
}

#[test]
fn identifiers_are_read_only_from_units_that_take_service_22() {
    let reads = |probe_answer: &[&[u8]]| {
        let plan = plan(
            HS,
            &Options {
                functional_probe: false,
                obd_information: false,
                ..options(Sweep::Requests(0x7E0..=0x7E0))
            },
        );
        let mut engine = engine_with_everything();
        engine.replies.retain(|(request, _)| request != &PROBE);
        let report = run(&plan, vec![engine.on(&PROBE, probe_answer)]);
        assert_eq!(
            unit(&report, 0x7E8).identifiers.len(),
            report.sent.len() - 1
        );
        report.sent.len() - 1
    };
    assert_eq!(reads(&[&[0x62, 0xF1, 0x86, 0x01]]), 5);
    assert_eq!(reads(&[&[0x7F, 0x22, 0x31]]), 5);
    assert_eq!(reads(&[&[0x7F, 0x22, 0x33]]), 5);
    assert_eq!(reads(&[&[0x7F, 0x22, 0x78], &[0x62, 0xF1, 0x86, 0x01]]), 5);
    // Not a unit to ask again: it does not take the service, is busy, owes an answer, or
    // sent something that is not an answer.
    for answer in [
        &[&[0x7F, 0x22, 0x11][..]][..],
        &[&[0x7F, 0x22, 0x7F]],
        &[&[0x7F, 0x22, 0x21]],
        &[&[0x7F, 0x22, 0x22]],
        &[&[0x7F, 0x22, 0x10]],
        &[&[0x7F, 0x22, 0x12]],
        &[&[0x7F, 0x22, 0x13]],
        &[&[0x7F, 0x22, 0x78]],
        &[&[0x62, 0xF1, 0x90, 0x41]],
        &[&[0x62, 0xF1, 0x86]],
        &[&[0x62, 0xF1, 0x86, 0x01], &[0x62, 0xF1, 0x86, 0x01]],
    ] {
        assert_eq!(reads(answer), 0, "{answer:02X?}");
    }
}

#[test]
fn reading_identifiers_stops_at_the_first_one_a_unit_does_not_answer() {
    let after = |identifier: u16, answer: &[&[u8]]| {
        let plan = plan(
            HS,
            &Options {
                functional_probe: false,
                obd_information: false,
                ..options(Sweep::Requests(0x7E0..=0x7E1))
            },
        );
        let mut engine = engine_with_everything();
        engine
            .replies
            .retain(|(request, _)| request != &read(identifier));
        let report = run(
            &plan,
            vec![
                engine.on(&read(identifier), answer),
                ecu(0x7E1, 0x7E9)
                    .on(&PROBE, &[&[0x7F, 0x22, 0x31]])
                    .on(&read(0xF187), &[&record(0xF187, b"B")]),
            ],
        );
        // The other unit is read whatever the first one did: one answer, then silence.
        let other = unit(&report, 0x7E9);
        assert_eq!(other.identifiers.len(), 2);
        assert_eq!(positive(&other.identifiers[0].outcome), b"B");
        assert!(matches!(other.identifiers[1].outcome, Outcome::NoAnswer));
        unit(&report, 0x7E8)
            .identifiers
            .iter()
            .map(|read| read.identifier)
            .collect::<Vec<_>>()
    };
    assert_eq!(after(0xF187, &[]), [0xF187]);
    assert_eq!(after(0xF189, &[&[0x7F, 0x22, 0x78]]), [0xF187, 0xF189]);
    assert_eq!(after(0xF189, &[&[0x7F, 0x22, 0x21]]), [0xF187, 0xF189]);
    assert_eq!(
        after(0xF191, &[&record(0xF190, b"X")]),
        [0xF187, 0xF189, 0xF191]
    );
    assert_eq!(
        after(0xF189, &[&[0x7F, 0x22, 0x33]]),
        [0xF187, 0xF189, 0xF191, 0xF18C, 0xF190]
    );
    assert_eq!(after(0xF190, &[]), [0xF187, 0xF189, 0xF191, 0xF18C, 0xF190]);
}

#[test]
fn the_callers_identifiers_are_the_ones_read() {
    let plan = plan(
        HS,
        &Options {
            functional_probe: false,
            obd_information: false,
            identifiers: vec![ODX_FILE, 0xF1A2, SPARE_PART_NUMBER],
            ..options(Sweep::Requests(0x7E0..=0x7E0))
        },
    );
    let report = run(
        &plan,
        vec![engine_with_everything()
            .on(&read(0xF19E), &[&record(0xF19E, b"EV_FAKE")])
            .on(&read(0xF1A2), &[&[0x7F, 0x22, 0x31]])],
    );
    assert_eq!(
        sent(&report),
        [
            (0x7E0, PROBE.to_vec()),
            (0x7E0, read(0xF19E)),
            (0x7E0, read(0xF1A2)),
            (0x7E0, read(0xF187)),
        ]
    );
    assert_eq!(
        positive(&unit(&report, 0x7E8).identifiers[0].outcome),
        b"EV_FAKE"
    );

    let none = Plan::new(
        HS,
        &Options {
            identifiers: Vec::new(),
            ..options(Sweep::Requests(0x7E0..=0x7E0))
        },
    )
    .unwrap();
    let report = run(&none, vec![engine_with_everything()]);
    assert!(unit(&report, 0x7E8).identifiers.is_empty());
    assert!(!sent(&report)
        .iter()
        .any(|(_, bytes)| bytes[0] == 0x22 && bytes != &PROBE));
}

// Failures.

fn driver_errors() -> Vec<obdkit_stn::Error> {
    vec![
        obdkit_stn::Error::AdapterReset,
        obdkit_stn::Error::Fault {
            command: "22F186".into(),
            fault: obdkit_stn::Fault::CanError,
        },
        obdkit_stn::Error::Timeout {
            command: "22F186".into(),
        },
        obdkit_stn::Error::Reassembly("frame out of sequence".into()),
        obdkit_stn::Error::RequestRefused("the target does not fit the protocol".into()),
    ]
}

#[test]
fn a_driver_error_stops_discovery_and_keeps_what_was_found() {
    let ecus = || {
        vec![
            engine_with_everything(),
            ecu(0x7E2, 0x7EA).on(&PROBE, &[&[0x7F, 0x22, 0x31]]),
        ]
    };
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E7)));
    let complete = run(&plan, ecus());
    assert_eq!(complete.sent.len(), 19);

    for at in 0..complete.sent.len() {
        for error in driver_errors() {
            let text = error.to_string();
            let (outcome, events) = run_on(&plan, failing(at, error, ecus()));
            let stopped = outcome.unwrap_err();
            assert!(
                matches!(&stopped.error, Error::Driver(inner) if inner.to_string() == text),
                "request {at}: {}",
                stopped.error
            );
            let report = &stopped.completed;
            // Nothing was sent after the failure, and the failed request is the last one.
            assert_eq!(requests(&events).len(), at + 1);
            assert_eq!(sent(report), requests(&events));
            assert_eq!(sent(report), sent(&complete)[..=at]);
            // Everything before it is reported as it would have been.
            let probed = at.min(9);
            assert_eq!(report.probes[..], complete.probes[..probed]);
            let engine_known = at >= 1;
            assert_eq!(
                report.units.iter().any(|unit| unit.response.raw() == 0x7E8),
                engine_known
            );
            assert_eq!(
                report.units.iter().any(|unit| unit.response.raw() == 0x7EA),
                at >= 4
            );
            if at >= 2 {
                assert!(matches!(
                    unit(report, 0x7E8).physical,
                    Some(Outcome::Positive(_))
                ));
            } else if engine_known {
                assert!(unit(report, 0x7E8).physical.is_none());
            }
            if at > 13 {
                assert_eq!(unit(report, 0x7E8).identifiers.len(), at - 13);
            }
            let message = stopped.to_string();
            assert!(
                message.contains(&format!("request {}", at + 1)),
                "{message}"
            );
            assert!(message.contains(&text), "{message}");
        }
    }
}

#[test]
fn a_failure_is_never_taken_for_silence() {
    use std::error::Error as _;
    // The very first request fails: nothing is known, and that is what the report says.
    let plan = plan(HS, &Options::default());
    let (outcome, events) = run_on(
        &plan,
        failing(
            0,
            obdkit_stn::Error::Fault {
                command: "0100".into(),
                fault: obdkit_stn::Fault::CanError,
            },
            Vec::new(),
        ),
    );
    let stopped = outcome.unwrap_err();
    assert!(matches!(
        stopped.error,
        Error::Driver(obdkit_stn::Error::Fault {
            fault: obdkit_stn::Fault::CanError,
            ..
        })
    ));
    assert!(stopped.completed.probes.is_empty() && stopped.completed.units.is_empty());
    assert_eq!(requests(&events), [(0x7DF, vec![0x01, 0x00])]);
    assert!(stopped.source().is_some());
    assert_eq!(
        stopped.to_string(),
        "discovery stopped at request 1 (7DF -> 7E8 to 7EF  01 00): `0100`: CAN error (is \
         the adapter connected to a powered bus?)"
    );

    // In the middle of the sweep: the probe that failed has no record at all.
    let (outcome, _) = run_on(
        &plan,
        failing(100, obdkit_stn::Error::AdapterReset, Vec::new()),
    );
    let stopped = outcome.unwrap_err();
    assert_eq!(stopped.completed.probes.len(), 100);
    assert_eq!(stopped.completed.sent.len(), 101);
    assert!(stopped
        .completed
        .probes
        .iter()
        .all(|record| record.result == answered(&[])));
}

#[test]
fn a_message_from_another_units_identifier_stops_discovery() {
    // A transport that hands the answer of 7E8 to the probe of 7E1, which expects 7E9.
    let plan = plan(HS, &presence_only(Sweep::Requests(0x7E0..=0x7E2)));
    let (outcome, events) = run_on(&plan, |_, target, _| {
        Ok(if target.request_id().raw() == 0x7E1 {
            vec![(0x7E8, vec![0x62, 0xF1, 0x86, 0x01])]
        } else {
            Vec::new()
        })
    });
    let stopped = outcome.unwrap_err();
    assert!(matches!(
        stopped.error,
        Error::BadAnswer {
            fault: AnswerFault::OutsideTarget,
            ..
        }
    ));
    assert!(stopped.completed.units.is_empty(), "no unit is made of it");
    assert_eq!(stopped.completed.probes.len(), 2);
    assert_eq!(requests(&events).len(), 3);

    // The same on the functional address.
    let (outcome, _) = run_on(&plan, |_, _, _| {
        Ok(vec![(0x7E0, vec![0x41, 0x00, 0x80, 0x00, 0x00, 0x00])])
    });
    let stopped = outcome.unwrap_err();
    assert!(matches!(
        stopped.error,
        Error::BadAnswer {
            fault: AnswerFault::OutsideTarget,
            ..
        }
    ));
    assert!(stopped.completed.units.is_empty() && stopped.completed.probes.is_empty());
}

// Late answers.

#[test]
fn a_late_answer_from_one_unit_is_not_taken_for_another_unit_answering() {
    // Unit A (7E8) says "pending" to its probe and sends the answer late, while the
    // functional request for vehicle information is being listened to. Unit B (7E9)
    // answers that request.
    let late = [0x62, 0xF1, 0x86, 0x01];
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E1)));
    let report = run(
        &plan,
        vec![
            ecu(0x7E0, 0x7E8)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(&PROBE, &[&[0x7F, 0x22, 0x78]])
                .on(&[0x09, 0x00], &[&late]),
            ecu(0x7E1, 0x7E9)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(&[0x09, 0x00], &[&[0x49, 0x00, 0x40, 0x00, 0x00, 0x00]])
                .on(&[0x09, 0x02], &[&info(0x02, FAKE_VIN)]),
        ],
    );
    assert_eq!(heard(&report), [0x7E8, 0x7E9]);

    let a = unit(&report, 0x7E8);
    // Its probe stays what it was: the late answer does not turn it into a positive one.
    assert!(matches!(a.physical, Some(Outcome::PendingOnly)));
    assert!(a.identifiers.is_empty());
    // It did not answer service 09, and is not said to have.
    let information = a.obd_information.as_ref().unwrap();
    let (fault, message) = unusable(&information.supported);
    assert_eq!((fault, message), (&AnswerFault::OtherService, &late[..]));
    assert!(information.vin.is_none());

    let b = unit(&report, 0x7E9);
    // B never answered a probe of its own, and the late answer is not counted as one.
    assert!(matches!(b.physical, Some(Outcome::NoAnswer)));
    assert!(b.identifiers.is_empty());
    let information = b.obd_information.as_ref().unwrap();
    assert_eq!(positive(&information.supported), [0x40, 0x00, 0x00, 0x00]);
    assert!(information.vin.as_ref().unwrap().expose().is_ok());

    // The late message is listed under the unit it came from and the request it came with.
    assert_eq!(report.strays.len(), 1);
    assert_eq!(report.strays[0].unit.raw(), 0x7E8);
    assert_eq!(report.strays[0].message.expose(), &late);
    assert_eq!(
        sent(&report)[report.strays[0].sent],
        (0x7DF, vec![0x09, 0x00])
    );
    // Nothing was read from either unit with service 22 after the probes.
    assert_eq!(
        sent(&report),
        [
            (0x7DF, vec![0x01, 0x00]),
            (0x7E0, PROBE.to_vec()),
            (0x7E1, PROBE.to_vec()),
            (0x7DF, vec![0x09, 0x00]),
            (0x7DF, vec![0x09, 0x02]),
        ]
    );
}

#[test]
fn a_late_answer_to_the_functional_probe_does_not_answer_a_units_own_probe() {
    let late = [0x41, 0x00, 0x80, 0x00, 0x00, 0x00];
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E1)));
    let report = run(
        &plan,
        vec![
            // Late and nothing else: something transmits on 7E8, and that is all.
            ecu(0x7E0, 0x7E8)
                .on(&[0x01, 0x00], &[&[0x7F, 0x01, 0x78]])
                .on(&PROBE, &[&late]),
            // Late, and then the answer to the probe.
            ecu(0x7E1, 0x7E9)
                .on(&[0x01, 0x00], &[&[0x7F, 0x01, 0x78]])
                .on(&PROBE, &[&late, &[0x62, 0xF1, 0x86, 0x01]])
                .on(&read(0xF187), &[&record(0xF187, FAKE_PART)]),
        ],
    );
    let first = unit(&report, 0x7E8);
    assert!(matches!(first.functional, Some(Outcome::PendingOnly)));
    let (fault, message) = unusable(first.physical.as_ref().unwrap());
    assert_eq!((fault, message), (&AnswerFault::OtherService, &late[..]));
    assert!(first.identifiers.is_empty(), "not read: it never answered");

    let second = unit(&report, 0x7E9);
    assert!(matches!(second.functional, Some(Outcome::PendingOnly)));
    assert_eq!(positive(second.physical.as_ref().unwrap()), [0x01]);
    assert_eq!(positive(&second.identifiers[0].outcome), FAKE_PART);

    let strays: Vec<(u32, usize)> = report
        .strays
        .iter()
        .map(|stray| (stray.unit.raw(), stray.sent))
        .collect();
    assert_eq!(strays, [(0x7E8, 1), (0x7E9, 2)]);
    // No unit answered the functional probe positively, so service 09 is not sent.
    assert!(!sent(&report).iter().any(|(_, bytes)| bytes[0] == 0x09));
}

#[test]
fn a_late_record_is_not_taken_for_the_identifier_being_read() {
    // The answer for F187 comes with the request for F189, in front of that one's own.
    let plan = plan(
        HS,
        &Options {
            functional_probe: false,
            obd_information: false,
            ..options(Sweep::Requests(0x7E0..=0x7E0))
        },
    );
    let mut engine = engine_with_everything();
    engine
        .replies
        .retain(|(request, _)| request != &read(0xF189));
    let report = run(
        &plan,
        vec![engine.on(
            &read(0xF189),
            &[&record(0xF187, b"LATE"), &record(0xF189, b"0042")],
        )],
    );
    let engine = unit(&report, 0x7E8);
    assert_eq!(positive(&engine.identifiers[0].outcome), FAKE_PART);
    assert_eq!(positive(&engine.identifiers[1].outcome), b"0042");
    assert_eq!(report.strays.len(), 1);
    assert_eq!(report.strays[0].message.expose(), &record(0xF187, b"LATE"));
    assert_eq!(sent(&report)[report.strays[0].sent], (0x7E0, read(0xF189)));
}

// Pacing.

#[test]
fn there_is_one_pause_between_every_two_requests_and_none_elsewhere() {
    for pause in [
        Duration::from_millis(50),
        Duration::from_millis(275),
        Duration::ZERO,
    ] {
        let plan = plan(
            HS,
            &Options {
                pause,
                ..options(Sweep::Requests(0x7E0..=0x7E2))
            },
        );
        let (outcome, events) = run_on(&plan, vehicle(vec![engine_with_everything()]));
        let report = outcome.unwrap();
        // The probes, service 09 and the identifiers: every kind of request is paced.
        assert_eq!(report.sent.len(), 13);
        assert_eq!(events.len(), 13 + 12);
        for (at, event) in events.iter().enumerate() {
            match event {
                Event::Request(..) => assert_eq!(at % 2, 0, "request at {at}"),
                Event::Pause(length) => {
                    assert_eq!(at % 2, 1, "pause at {at}");
                    assert_eq!(*length, pause);
                }
            }
        }
    }
}

#[test]
fn a_withheld_probe_takes_no_pause_and_a_failure_is_followed_by_none() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x710)));
    let (outcome, events) = run_on(
        &plan,
        vehicle(vec![ecu(0x700, 0x708).on(&PROBE, &[&[0x7F, 0x22, 0x31]])]),
    );
    outcome.unwrap();
    let pauses = events
        .iter()
        .filter(|event| matches!(event, Event::Pause(_)))
        .count();
    // 18 probes, one of them withheld.
    assert_eq!(requests(&events).len(), 17);
    assert_eq!(pauses, 16);

    let (outcome, events) = run_on(
        &plan,
        failing(3, obdkit_stn::Error::AdapterReset, Vec::new()),
    );
    outcome.unwrap_err();
    assert_eq!(events.len(), 7);
    assert!(matches!(events.last(), Some(Event::Request(..))));
}

#[test]
fn the_default_pause_is_what_the_plan_says() {
    assert_eq!(DEFAULT_PAUSE, Duration::from_millis(50));
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x701)));
    let (_, events) = run_on(&plan, vehicle(Vec::new()));
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == Event::Pause(DEFAULT_PAUSE))
            .count(),
        2
    );
}

// What goes out.

/// A vehicle on which everything answers everything: the functional address is answered
/// by two units that list every information type, and every physical request by a unit
/// on its response identifier.
fn everything_answers() -> impl FnMut(usize, &CanTarget, &[u8]) -> Answers {
    |_, target, request| {
        let Responders::One(response) = target.responders() else {
            let units: &[u32] = match target.id_bits() {
                IdBits::Eleven => &[0x7E8, 0x7EB],
                IdBits::TwentyNine => &[0x18DA_F110, 0x18DA_F1F1],
            };
            let answer = match request {
                [0x01, 0x00] => vec![0x41, 0x00, 0xFF, 0xFF, 0xFF, 0xFF],
                [0x09, 0x00] => vec![0x49, 0x00, 0xFF, 0xFF, 0xFF, 0xFF],
                [0x09, 0x02] => info(0x02, FAKE_VIN),
                [0x09, 0x04] => info(0x04, b"CALIBRATION-0001"),
                [0x09, 0x0A] => info(0x0A, b"ECM-EngineControl\0\0\0"),
                other => panic!("functional request {other:02X?}"),
            };
            return Ok(units.iter().map(|unit| (*unit, answer.clone())).collect());
        };
        let [0x22, high, low] = request else {
            panic!("physical request {request:02X?}");
        };
        Ok(vec![(response.raw(), vec![0x62, *high, *low, 0x01])])
    }
}

#[test]
fn nothing_outside_the_plan_and_the_read_only_list_is_ever_sent() {
    let cases = [
        (HS, Options::default()),
        (HS, options(Sweep::Requests(0x700..=0x7FF))),
        (
            HS,
            Options {
                identifiers: vec![0xF180, 0xF19E, 0xF1A2, 0xF1FF],
                ..options(Sweep::Requests(0x7C0..=0x7FF))
            },
        ),
        (HS_29, Options::default()),
    ];
    for (protocol, options) in cases {
        let plan = plan(protocol, &options);
        let (outcome, events) = run_on(&plan, everything_answers());
        let report = outcome.unwrap();
        let transmitted = bus_requests(&events);
        assert!(transmitted.len() <= plan.max_requests());
        assert_eq!(sent(&report), requests(&events));

        let planned: Vec<CanTarget> = plan.probes().map(|probe| *probe.target()).collect();
        let functional = planned[0];
        let mut seen = Vec::new();
        for (target, request) in &transmitted {
            // Only targets of the plan, each request at most once.
            assert!(planned.contains(target), "{target:?}");
            assert!(
                !seen.contains(&(*target, request.clone())),
                "{request:02X?} twice"
            );
            seen.push((*target, request.clone()));
            assert_eq!(target.id_bits(), protocol.id_bits());
            // Never on an identifier a control unit answers on.
            let on = target.request_id();
            assert!(!(0x7E8..=0x7EF).contains(&on.raw()));
            assert!(
                !report.units.iter().any(|unit| unit.response == on),
                "transmitted on {on}, where a unit answers"
            );
            if *target == functional {
                assert!(
                    [
                        &[0x01, 0x00][..],
                        &[0x09, 0x00],
                        &[0x09, 0x02],
                        &[0x09, 0x04],
                        &[0x09, 0x0A]
                    ]
                    .contains(&request.as_slice()),
                    "{request:02X?}"
                );
            } else {
                let [0x22, high, low] = request[..] else {
                    panic!("{request:02X?} to one control unit");
                };
                let identifier = u16::from_be_bytes([high, low]);
                assert!(
                    identifier == PROBE_IDENTIFIER || plan.identifiers().contains(&identifier),
                    "{identifier:04X}"
                );
                assert!((0xF180..=0xF1FF).contains(&identifier));
            }
            assert!(ReadRequest::new(request).is_ok());
        }
        // The probes went out first, in the order of the plan, less the withheld ones.
        let probes_sent: Vec<CanTarget> = report
            .probes
            .iter()
            .filter(|record| matches!(record.result, ProbeResult::Sent { .. }))
            .map(|record| *record.probe.target())
            .collect();
        let first: Vec<CanTarget> = transmitted[..probes_sent.len()]
            .iter()
            .map(|(target, _)| *target)
            .collect();
        assert_eq!(first, probes_sent);
        assert_eq!(report.probes.len(), plan.probes().count());
    }
}

fn bus_requests(events: &[Event]) -> Vec<(CanTarget, Vec<u8>)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Request(target, request) => Some((*target, request.clone())),
            Event::Pause(_) => None,
        })
        .collect()
}

#[test]
fn on_a_bus_where_everything_answers_every_second_block_is_withheld() {
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x71F)));
    let (outcome, _) = run_on(&plan, everything_answers());
    let report = outcome.unwrap();
    let withheld: Vec<u32> = report
        .probes
        .iter()
        .filter(|record| matches!(record.result, ProbeResult::Withheld { .. }))
        .map(|record| record.probe.target().request_id().raw())
        .collect();
    assert_eq!(
        withheld,
        (0x708..=0x70F).chain(0x718..=0x71F).collect::<Vec<_>>()
    );
    let found: Vec<u32> = heard(&report)[2..].to_vec();
    assert_eq!(
        found,
        (0x708..=0x70F).chain(0x718..=0x71F).collect::<Vec<_>>()
    );
}

#[test]
fn the_bus_helper_lists_requests_in_order() {
    let mut bus = Bus::new(|_, _, _| Ok(Vec::new()));
    let plan = plan(HS, &presence_only(Sweep::Requests(0x700..=0x701)));
    discover(&mut bus, &plan, |_| {}).unwrap();
    let on: Vec<u32> = bus
        .requests()
        .iter()
        .map(|(target, _)| target.request_id().raw())
        .collect();
    assert_eq!(on, [0x7DF, 0x700, 0x701]);
}

// Personal data.

#[test]
fn a_report_does_not_print_what_control_units_sent() {
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E1)));
    let mut engine = engine_with_everything();
    engine
        .replies
        .retain(|(request, _)| request != &read(0xF189));
    let report = run(
        &plan,
        vec![
            // A stray that carries the number, and a bad answer that carries it.
            engine.on(
                &read(0xF189),
                &[&record(0xF190, FAKE_VIN), &record(0xF189, FAKE_SERIAL)],
            ),
            ecu(0x7E1, 0x7E9)
                .on(&[0x01, 0x00], &[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]])
                .on(
                    &[0x09, 0x02],
                    &[&[&info(0x02, FAKE_VIN)[..], b"X"].concat()],
                )
                .on(&PROBE, &[&record(0xF190, FAKE_VIN)]),
        ],
    );
    assert!(!report.strays.is_empty());
    assert!(matches!(
        unit(&report, 0x7E9).physical,
        Some(Outcome::Unusable(_))
    ));

    let decimal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    for text in [format!("{report:?}"), format!("{report:#?}")] {
        for secret in [FAKE_VIN.as_slice(), FAKE_SERIAL, FAKE_PART] {
            let plain = String::from_utf8(secret.to_vec()).unwrap();
            assert!(!text.contains(&plain), "{plain} in the debug output");
            assert!(!text.contains(&decimal(secret)), "{plain} as bytes");
            assert!(!text.contains(&decimal(&secret[..4])), "{plain} in part");
            assert!(!text.contains(&hex(secret)), "{plain} as hex");
        }
        assert!(text.contains("<withheld>"));
        // What identifies the units and what they did is still there.
        for kept in [
            "raw: 2024",
            "RequestOutOfRange",
            "HsCan500Kbps",
            "identifier: 61831",
        ] {
            assert!(text.contains(kept), "{kept} missing");
        }
    }

    // The values are there for a caller that asks for them.
    let engine = unit(&report, 0x7E8);
    assert_eq!(positive(&engine.identifiers[3].outcome), FAKE_SERIAL);
    assert_eq!(positive(&engine.identifiers[4].outcome), FAKE_VIN);
}

#[test]
fn a_private_value_prints_nothing_of_itself_and_gives_itself_up_when_asked() {
    let private = Private(FAKE_VIN.to_vec());
    assert_eq!(format!("{private:?}"), "<withheld>");
    assert_eq!(format!("{private:#?}"), "<withheld>");
    assert_eq!(format!("{:?}", Some(&private)), "Some(<withheld>)");
    assert_eq!(private.expose(), FAKE_VIN);
    assert_eq!(private.clone().into_exposed(), FAKE_VIN);
    assert_eq!(private, Private(FAKE_VIN.to_vec()));

    let error = Private(Error::BadAnswer {
        service: 0x22,
        fault: AnswerFault::SecondAnswer {
            first: FAKE_VIN.to_vec(),
        },
        response: FAKE_VIN.to_vec(),
    });
    assert_eq!(format!("{error:?}"), "<withheld>");
    assert_eq!(
        format!("{:?}", Outcome::Unusable(error)),
        "Unusable(<withheld>)"
    );
}

#[test]
fn a_stopped_discovery_does_not_print_what_control_units_sent() {
    let plan = plan(HS, &options(Sweep::Requests(0x7E0..=0x7E0)));
    let (outcome, _) = run_on(
        &plan,
        failing(
            10,
            obdkit_stn::Error::AdapterReset,
            vec![engine_with_everything()],
        ),
    );
    let stopped = outcome.unwrap_err();
    assert_eq!(stopped.completed.sent.len(), 11);
    for text in [format!("{stopped:?}"), stopped.to_string()] {
        for secret in [FAKE_VIN.as_slice(), FAKE_SERIAL] {
            assert!(!text.contains(&String::from_utf8(secret.to_vec()).unwrap()));
        }
    }
}

#[test]
fn the_pause_can_be_the_standard_sleep() {
    let plan = plan(
        HS,
        &Options {
            pause: Duration::ZERO,
            ..presence_only(Sweep::Requests(0x700..=0x701))
        },
    );
    let mut bus = Bus::new(vehicle(Vec::new()));
    assert!(discover(&mut bus, &plan, std::thread::sleep).is_ok());
    let dynamic: &mut dyn Transport = &mut bus;
    assert!(discover(dynamic, &plan, std::thread::sleep).is_ok());
}
