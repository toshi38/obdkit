//! The fixed sequences of calls that `obdkit-adapter` makes, and that the fixtures in
//! `tests/fixtures` were recorded with.
//!
//! The tool and the replay tests both include this file with `#[path]`, so the calls a
//! fixture was recorded with are the calls its test makes. Whoever includes it brings
//! `Adapter`, `CanId`, `CanTarget`, `Ended`, `Error`, `Framing`, `IdFilter`, `Listen`,
//! `ListenLimits`, `Protocol`, `RawProtocol`, `RawSanction`, `ReadRequest` and `UnitReads`
//! into the including module.
//!
//! No scenario of a build without the cargo feature `bench` sends a raw frame: the one
//! that enters a raw session leaves it again without sending. The scenario that sends
//! one exists only in a build for the bench, and is for an adapter with no bus.

use super::{
    Adapter, CanId, CanTarget, Ended, Error, Framing, IdFilter, Listen, ListenLimits, Protocol,
    RawProtocol, RawSanction, ReadRequest, UnitReads,
};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Scenario {
    Info,
    Probe,
    Probe29Bit,
    Unit,
    Unit29Bit,
    Timing,
    Reset,
    Listen,
    RawSession,
    #[cfg(feature = "bench")]
    RawSessionQuiet,
}

impl Scenario {
    /// Every scenario, by the name the tool and the fixtures know it by.
    pub(crate) const ALL: &'static [(&'static str, Scenario)] = &[
        ("info", Scenario::Info),
        ("probe", Scenario::Probe),
        ("probe-29bit", Scenario::Probe29Bit),
        ("unit", Scenario::Unit),
        ("unit-29bit", Scenario::Unit29Bit),
        ("timing", Scenario::Timing),
        ("reset", Scenario::Reset),
        ("listen", Scenario::Listen),
        ("raw-session", Scenario::RawSession),
        #[cfg(feature = "bench")]
        ("raw-session-quiet", Scenario::RawSessionQuiet),
    ];

    pub(crate) fn named(name: &str) -> Option<Scenario> {
        Self::ALL
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, scenario)| *scenario)
    }
}

/// Goes through `scenario`, telling `said` what each call was and how it ended. A call
/// that fails does not end the scenario: with no bus attached, a request is expected to
/// end in a CAN error.
pub(crate) fn play(
    adapter: &mut Adapter,
    scenario: Scenario,
    said: &mut dyn FnMut(&'static str, Result<String, Error>),
) {
    let done = |result: Result<(), Error>| result.map(|()| "done".to_string());
    match scenario {
        Scenario::Info => {
            let identity = adapter.identity().map(|identity| {
                format!(
                    "{}, {}, serial number {}",
                    identity.device, identity.firmware, identity.serial
                )
            });
            said("identity", identity);
            let voltage = adapter.voltage().map(|volts| format!("{volts:.1} V"));
            said("supply voltage", voltage);
            said("selected protocol", adapter.protocol_description());
        }
        Scenario::Probe => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional()),
            );
        }
        Scenario::Probe29Bit => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps29Bit));
            said("select 500 kbps CAN with 29-bit identifiers", selected);
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional_29bit()),
            );
        }
        Scenario::Unit | Scenario::Unit29Bit => {
            let (protocol, request, response) = if scenario == Scenario::Unit {
                (Protocol::HsCan500Kbps, CanId::new(0x7E0), CanId::new(0x7E8))
            } else {
                (
                    Protocol::HsCan500Kbps29Bit,
                    CanId::extended(0x18DA10F1),
                    CanId::extended(0x18DAF110),
                )
            };
            let unit = CanTarget::physical(
                request.expect("an identifier in range"),
                response.expect("an identifier in range"),
            )
            .expect("a target");
            said("select the protocol", done(adapter.set_protocol(protocol)));
            said("request 01 00 to one control unit", ask(adapter, &unit));
            said("close the protocol", done(adapter.close_protocol()));
        }
        Scenario::Timing => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            let longer = done(adapter.set_response_timeout(1000));
            said("response timeout 1000 ms", longer);
            let fixed = done(adapter.set_adaptive_timing(false));
            said("adaptive timing off", fixed);
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional()),
            );
            let adaptive = done(adapter.set_adaptive_timing(true));
            said("adaptive timing on", adaptive);
            let shorter = done(adapter.set_response_timeout(102));
            said("response timeout 102 ms", shorter);
            said("close the protocol", done(adapter.close_protocol()));
        }
        Scenario::Reset => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            said("selected protocol", adapter.protocol_description());
            said("initialise again", done(adapter.reinitialise()));
            said("selected protocol", adapter.protocol_description());
            let voltage = adapter.voltage().map(|volts| format!("{volts:.1} V"));
            said("supply voltage", voltage);
        }
        Scenario::Listen => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            said(
                "listen on 500 kbps raw CAN with 29-bit identifiers for one second",
                hear(adapter),
            );
            // The read path afterwards, on the protocol that was selected before.
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional()),
            );
        }
        Scenario::RawSession => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            said(
                "enter and leave a raw session on 500 kbps raw CAN with 29-bit identifiers",
                enter_and_leave(adapter),
            );
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional()),
            );
        }
        #[cfg(feature = "bench")]
        Scenario::RawSessionQuiet => {
            let selected = done(adapter.set_protocol(Protocol::HsCan500Kbps));
            said("select 500 kbps CAN", selected);
            said(
                "one read in a raw session on a quiet 500 kbps raw CAN bus",
                read_on_a_quiet_bus(adapter),
            );
            said(
                "request 01 00 to everyone",
                ask(adapter, &CanTarget::obd_functional()),
            );
        }
    }
}

/// One block of one unit of the Volvo P1 framing on the 500 kbps raw preset, with
/// answers expected from one identifier.
fn reads_of_one_unit() -> Result<RawSanction, Error> {
    let answers = CanId::extended(0x0120_0021).expect("an identifier in range");
    RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
        .reads(
            Framing::VolvoP1.request_id(),
            Framing::VolvoP1,
            &[UnitReads::of(0x50).block(0xFB)],
        )?
        .answers_from(IdFilter::exactly(answers))
}

/// Enters a raw session and leaves it again without sending anything. On a bus where
/// nothing is heard the session is refused, which is how this ends with no bus.
fn enter_and_leave(adapter: &mut Adapter) -> Result<String, Error> {
    match adapter.raw_session(reads_of_one_unit()?, std::time::Duration::from_secs(5)) {
        Ok(session) => {
            session.close()?;
            Ok("the bus was heard, and nothing was sent".to_string())
        }
        Err(Error::RequestRefused(why)) => Ok(format!("{REFUSED}{why}")),
        Err(other) => Err(other),
    }
}

/// How the outcome of a raw session that was refused starts.
pub(crate) const REFUSED: &str = "refused: ";
/// How the outcome of a proving request that nothing answered ends.
pub(crate) const NOT_PROVEN: &str = "framing not proven";
/// What the outcome of a proving request holds when it was answered, and by nothing
/// that proves the framing.
pub(crate) const ANSWERED_NOT_PROVEN: &str = "framing NOT proven";

/// The scenario that transmits a raw frame runs only if the adapter reads less than
/// this many volts on the battery pin of its OBD plug. With nothing on the plug the
/// adapter reads 0.0 V, which is what every recording from it holds. A vehicle or a
/// bench supply puts its supply there, and the adapter's own working range starts at
/// 8 V.
#[cfg(feature = "bench")]
pub(crate) const NOTHING_ON_THE_PLUG_BELOW_VOLTS: f32 = 1.0;

/// Enters a raw session on a bus that is taken to be quiet, sends one read and leaves.
/// With no bus the frame ends in the adapter's CAN error.
///
/// Refused, with nothing but the voltage asked for, unless the adapter's reading shows
/// that nothing is connected to its plug: the session skips the check that hears the
/// bus, so it must not run on one.
#[cfg(feature = "bench")]
fn read_on_a_quiet_bus(adapter: &mut Adapter) -> Result<String, Error> {
    let volts = adapter.voltage()?;
    if volts.is_nan() || volts >= NOTHING_ON_THE_PLUG_BELOW_VOLTS {
        return Err(Error::RequestRefused(format!(
            "the adapter reads {volts:.1} V on its plug, so something is connected to it: \
             this scenario transmits a raw frame without hearing the bus first and runs \
             only below {NOTHING_ON_THE_PLUG_BELOW_VOLTS:.1} V"
        )));
    }
    let sanction = reads_of_one_unit()?.on_a_quiet_bus();
    let mut session = adapter.raw_session(sanction, std::time::Duration::from_secs(5))?;
    let read_a_block = [0xCB, 0x50, 0xB9, 0xFB, 0x00, 0x00, 0x00, 0x00];
    let answer = session.exchange(Framing::VolvoP1.request_id(), &read_a_block);
    session.close()?;
    answer.map(|frames| format!("{} frames", frames.len()))
}

/// Listens for one identifier and for a range of them, for at most a hundred frames or
/// one second, and says how many frames were heard and what ended it. The frames
/// themselves are not shown: they are data from a vehicle.
fn hear(adapter: &mut Adapter) -> Result<String, Error> {
    let one = CanId::extended(0x0120_0021).expect("an identifier in range");
    let range = CanId::extended(0x18DA_F100).expect("an identifier in range");
    let listen = Listen::new(
        RawProtocol::HsCan500Kbps29Bit,
        &[
            IdFilter::exactly(one),
            IdFilter::masked(range, 0x1FFF_FF00)?,
        ],
    )?;
    let limits = ListenLimits::new(100, std::time::Duration::from_secs(1))?;
    let capture = adapter.listen(&listen, limits)?;
    Ok(format!(
        "{} frames, ended by the {}",
        capture.frames.len(),
        match capture.ended {
            Ended::FrameLimit => "frame limit",
            Ended::TimeLimit => "time limit",
            Ended::Caller => "caller",
        }
    ))
}

/// Asks `target` which PIDs of service 01 it supports, and gives the answers as text,
/// with whether they proved the framing: this is the request that does
/// (`docs/first-vehicle.md`, step 2).
fn ask(adapter: &mut Adapter, target: &CanTarget) -> Result<String, Error> {
    let supported_pids = ReadRequest::new(&[0x01, 0x00])?;
    let answers = adapter.can_request(target, &supported_pids)?;
    if answers.is_empty() {
        return Ok(format!("no answer; {NOT_PROVEN}"));
    }
    let proof = if adapter.framing_proven_for(&supported_pids) {
        "framing proven".to_string()
    } else {
        format!("{ANSWERED_NOT_PROVEN}: no answer is a response to service 01 PID 00")
    };
    let lines: Vec<String> = answers
        .iter()
        .map(|answer| {
            let bytes: Vec<String> = answer
                .data
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            format!("{:03X}: {}", answer.id, bytes.join(" "))
        })
        .collect();
    Ok(format!("{}; {proof}", lines.join(", ")))
}
