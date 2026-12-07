//! The seal of a write: its request, the checks that stand before it, and the proof
//! that they ran.
//!
//! [`WriteRequest`] is the write counterpart of [`ReadRequest`](crate::ReadRequest).
//! Its fields are private to this file, and it has one constructor, which takes a
//! [`ConfirmedPlan`] and a [`Prechecked`]. A confirmed plan is made only by
//! `Plan::confirm`, after the person has typed. A `Prechecked` is made in one place,
//! at the end of `until_the_intent`, which is in this file too. The bytes of the
//! request are taken from the plan's operation, an entry of the closed list, and its
//! target from the plan, whose fields are private to `gate.rs`. So no code anywhere
//! in the crate can make a request without a confirmation, without those checks
//! having passed and the intent being on record, or with bytes that are not the
//! operation's: the types say so, not a convention. The adapter's function that
//! sends takes the request by value, so one request is sent once.
//!
//! What the types do not say: that `until_the_intent` checks the right things, and
//! that nothing is added to this file that makes a request another way. A test reads
//! this file for the second (`tests/public_api.rs`), and review carries the first
//! (`docs/write-gate.md`, decision D9).

use super::execute::ConfirmedPlan;
use super::gate::{host_power, in_words, listen_for_a_second_tester, Connected};
use super::{Digest, Host, Record, Records, Refusal, Rule};
use crate::adapter::CanTarget;
use std::time::Duration;

/// How long the adapter waits for a frame after the write and after every frame of
/// its answer: the default of the enhanced response time of a control unit (P2*,
/// 5 s, ISO 14229-2) and a margin. Adaptive timing is off, so it is the same wait
/// every time, and a "response pending" answer starts it again.
const WRITE_RESPONSE_WINDOW: Duration = Duration::from_millis(5100);

/// A request that changes a control unit: the unit it goes to, its bytes, the response
/// timeout the adapter has to have confirmed before it is written, and how long the
/// unit is given in all for its answer.
///
/// Nothing outside this file can make one, and nothing outside the crate can name it.
#[derive(Debug)]
pub(crate) struct WriteRequest {
    target: CanTarget,
    bytes: Vec<u8>,
    window: Duration,
    cap: Duration,
}

/// The proof that every check before a write has passed for one plan in one gate, and
/// that its intent is on record. Made at the end of `until_the_intent` and nowhere
/// else, and used up by [`WriteRequest::of`].
#[derive(Debug)]
pub(super) struct Prechecked {
    gate: u64,
    digest: Digest,
}

impl WriteRequest {
    /// The request of the plan a person confirmed, for the gate whose checks
    /// `prechecked` proves. This is the one way a request is made. Its bytes are the
    /// operation's, taken from the closed list of `operation.rs` here and from
    /// nowhere else, and its target is the unit the plan was made for. Refused if the
    /// proof is of another plan or another gate.
    pub(super) fn of(
        confirmed: &ConfirmedPlan,
        prechecked: Prechecked,
    ) -> Result<WriteRequest, Refusal> {
        let plan = confirmed.plan();
        if prechecked.gate != plan.gate() || prechecked.digest != plan.digest() {
            return Err(Refusal::new(
                Rule::Adapter,
                "the checks before the write were made for another plan",
            ));
        }
        Ok(WriteRequest {
            target: plan.target(),
            bytes: plan.operation().kind().request(),
            window: WRITE_RESPONSE_WINDOW,
            cap: plan.operation().pending_cap(),
        })
    }

    pub(crate) fn target(&self) -> &CanTarget {
        &self.target
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn window(&self) -> Duration {
        self.window
    }

    pub(crate) fn cap(&self) -> Duration {
        self.cap
    }
}

impl Connected<'_> {
    /// Everything before the request, straight before it. An error is a refusal with
    /// nothing state-changing sent. The proof it returns is what a request is made
    /// from.
    ///
    /// In order: the plan is of this gate, this vehicle and this unit; the host has
    /// power (G3.5) and is kept awake; the bus is listened to for a second tester
    /// (G4.9); the unit reports its default session (G4.5), which also shows again
    /// that the adapter frames a request, since the listen made the driver forget
    /// it; the voltages in full (G3.1, G3.2); the speed (G4.10); the value, read
    /// whole once more and held against what the dry run saved (G2.4); adaptive
    /// timing off and the response timeout set (G9.6); the intent record, which
    /// marks the digest used (G9.2, G5.5); one voltage reading (G3.3).
    pub(super) fn until_the_intent(
        &mut self,
        confirmed: &ConfirmedPlan,
        records: &mut dyn Records,
        host: &mut dyn Host,
    ) -> Result<Prechecked, Refusal> {
        let plan = confirmed.plan();
        if plan.gate() != self.gate
            || *plan.vehicle() != self.vehicle
            || plan.target() != self.target
        {
            return Err(Refusal::new(
                Rule::Adapter,
                "the plan was not made in this adapter session for this control unit",
            ));
        }
        host_power(host)?;
        host.stay_awake().map_err(|why| {
            Refusal::new(
                Rule::HostPower,
                format!("this computer cannot be kept from sleeping: {why}"),
            )
        })?;
        let (target, functional) = (self.target, self.functional);
        listen_for_a_second_tester(self.adapter, records, self.protocol, &target, &functional)?;
        self.default_session(records)?;
        let voltages = self.adapter_voltages(records)?;
        self.unit_voltages(records, voltages[voltages.len() - 1])?;
        self.standing_still(records)?;
        // G2.4: every answer the dry run saved, read again, byte for byte.
        if self.read_value(records)?.bytes() != confirmed.previewed() {
            return Err(Refusal::new(
                Rule::ValueChanged,
                "the trouble codes and their records, read straight before the write, are \
                 not the ones the dry run saved: something changed in the control unit",
            ));
        }
        // G9.6: a fixed timeout. Adaptive timing off makes the response timeout the
        // wait after every frame. The line of the write carries no timeout of its own,
        // so the adapter waits the one set here, and the function that sends refuses
        // unless the adapter has confirmed it. Both are put back after the write.
        let Some(adaptive) = self.adapter.adaptive_timing() else {
            return Err(Refusal::new(
                Rule::Adapter,
                "the adapter did not confirm the last setting of its adaptive timing, so it \
                 could not be put back",
            ));
        };
        let timing = |what: &str, error: crate::Error| {
            Refusal::new(
                Rule::Adapter,
                format!("{what} could not be set: {}", in_words(&error)),
            )
        };
        self.adaptive_before = adaptive;
        self.timing_off = true;
        self.adapter
            .set_adaptive_timing(false)
            .map_err(|error| timing("adaptive timing", error))?;
        self.timeout_before = Some(self.adapter.response_timeout_ms());
        self.adapter
            .set_response_timeout(WRITE_RESPONSE_WINDOW.as_millis() as u16)
            .map_err(|error| timing("the response timeout", error))?;
        // G9.2 and G5.5: the intent, durable, before the request. It marks the digest
        // used.
        let intent = Record::new("intent")
            .text("digest", plan.digest().to_string())
            .text("to", plan.target().request_id().to_string())
            .bytes("request", &plan.operation().kind().request());
        records
            .intent(self.vehicle.vin(), &plan.digest(), &intent)
            .map_err(|error| {
                Refusal::new(
                    Rule::Audit,
                    format!(
                        "could not write the audit record ({}). Stopped",
                        error.kind()
                    ),
                )
            })?;
        // G3.3.
        self.adapter_voltage(records)?;
        Ok(Prechecked {
            gate: self.gate,
            digest: plan.digest(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::WriteAnswer;
    use crate::adapter::{Adapter, CanId, Protocol};
    use crate::error::{Detail, Error};
    use crate::isotp::Message;
    use crate::raw::{IdFilter, Listen, ListenLimits, RawProtocol};
    use crate::request::ReadRequest;
    use crate::sim::{Ecu, Memory, Sim, SimLink};

    const CLEAR: [u8; 4] = [0x14, 0xFF, 0xFF, 0xFF];

    fn engine() -> CanTarget {
        CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap()
    }

    /// Only this file can make the requests below. Each but the first is one that no
    /// plan would make, built by hand to show that the function refuses it all the
    /// same.
    fn request(target: CanTarget, bytes: &[u8], window_ms: u64) -> WriteRequest {
        WriteRequest {
            target,
            bytes: bytes.to_vec(),
            window: Duration::from_millis(window_ms),
            cap: Duration::from_secs(30),
        }
    }

    /// An adapter on a bus with one unit that has a stored code, set up for that unit
    /// by an answered read, with adaptive timing off: everything a write needs.
    fn ready() -> (SimLink, Adapter) {
        let mut sim = Sim::new();
        let unit = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x87], &[0x62, 0xF1, 0x87, 0x41])
            .remembering(Memory::new(&[([1, 2, 3], 0x2F)]));
        sim.bus = Some(vec![unit, Ecu::new(0x7E1, 0x7E9)]);
        let link = SimLink::new(sim);
        let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        adapter.set_adaptive_timing(false).unwrap();
        adapter.set_response_timeout(5100).unwrap();
        let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
        assert_eq!(adapter.can_request(&engine(), &read).unwrap().len(), 1);
        (link, adapter)
    }

    fn marks(link: &SimLink) -> (usize, usize) {
        let sim = link.0.borrow();
        (sim.written.len(), sim.transmitted.len())
    }

    #[test]
    fn the_function_that_sends_refuses_before_it_writes_unless_everything_holds() {
        type Spoil = fn(&SimLink, &mut Adapter) -> WriteRequest;
        fn good() -> WriteRequest {
            request(engine(), &CLEAR, 5100)
        }
        let cases: [(&str, Spoil, &str); 17] = [
            (
                "a functional address",
                |_, _| request(CanTarget::obd_functional(), &CLEAR, 5100),
                "never to the functional address",
            ),
            (
                "an identifier of the other length",
                |_, _| {
                    let long = CanTarget::physical(
                        CanId::extended(0x18DA_10F1).unwrap(),
                        CanId::extended(0x18DA_F110).unwrap(),
                    );
                    request(long.unwrap(), &CLEAR, 5100)
                },
                "29-bit identifiers",
            ),
            (
                "no bytes",
                |_, _| request(engine(), &[], 5100),
                "has to fit one frame",
            ),
            (
                "more than one frame",
                |_, _| request(engine(), &[0x14; 8], 5100),
                "has to fit one frame",
            ),
            (
                "no response timeout",
                |_, _| request(engine(), &CLEAR, 0),
                "a response timeout is",
            ),
            (
                "a response timeout the line cannot carry",
                |_, _| request(engine(), &CLEAR, 65_536),
                "a response timeout is",
            ),
            (
                "another unit than the one the adapter is set up for",
                |_, _| {
                    let other =
                        CanTarget::physical(CanId::new(0x7E1).unwrap(), CanId::new(0x7E9).unwrap());
                    request(other.unwrap(), &CLEAR, 5100)
                },
                "not set up for 7E1",
            ),
            (
                "a setup that a failed command put in doubt",
                |link, adapter| {
                    link.0
                        .borrow_mut()
                        .overrides
                        .push(("ATRV".into(), vec!["HELLO".into()]));
                    assert!(adapter.voltage().is_err());
                    good()
                },
                "not set up for 7E0",
            ),
            (
                "adaptive timing on",
                |_, adapter| {
                    adapter.set_adaptive_timing(true).unwrap();
                    let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
                    adapter.can_request(&engine(), &read).unwrap();
                    good()
                },
                "adaptive timing is not off",
            ),
            (
                "another response timeout than the window",
                |_, adapter| {
                    adapter.set_response_timeout(250).unwrap();
                    good()
                },
                "not confirmed a response timeout of 5100 ms",
            ),
            (
                "a response timeout the adapter did not confirm",
                |link, adapter| {
                    link.0
                        .borrow_mut()
                        .overrides
                        .push(("STPTO5100".into(), vec!["?".into()]));
                    assert!(adapter.set_response_timeout(5100).is_err());
                    let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
                    adapter.can_request(&engine(), &read).unwrap();
                    good()
                },
                "not confirmed a response timeout of 5100 ms",
            ),
            (
                "an adapter initialised again, whose timeout is its default",
                |_, adapter| {
                    adapter.reinitialise().unwrap();
                    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
                    adapter.set_adaptive_timing(false).unwrap();
                    let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
                    adapter.can_request(&engine(), &read).unwrap();
                    good()
                },
                "not confirmed a response timeout of 5100 ms",
            ),
            (
                "a protocol selected again, and the unit read again",
                |_, adapter| {
                    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
                    let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
                    adapter.can_request(&engine(), &read).unwrap();
                    good()
                },
                "not confirmed a response timeout of 5100 ms",
            ),
            (
                "a listen, and the unit read again",
                |_, adapter| {
                    let filters = [IdFilter::exactly(CanId::new(0x7E8).unwrap())];
                    let listen = Listen::new(RawProtocol::HsCan500Kbps11Bit, &filters).unwrap();
                    let limits = ListenLimits::new(1, Duration::from_millis(200)).unwrap();
                    adapter.listen(&listen, limits).unwrap();
                    let read = ReadRequest::new(&[0x22, 0xF1, 0x87]).unwrap();
                    adapter.can_request(&engine(), &read).unwrap();
                    good()
                },
                "not confirmed a response timeout of 5100 ms",
            ),
            (
                "no protocol selected",
                |link, adapter| {
                    link.0
                        .borrow_mut()
                        .overrides
                        .push(("STP35".into(), vec!["?".into()]));
                    assert!(adapter.set_protocol(Protocol::HsCan250Kbps).is_err());
                    good()
                },
                "no protocol selected",
            ),
            (
                "a protocol selected again, which forgets the setup and the proof",
                |_, adapter| {
                    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
                    good()
                },
                "not set up for 7E0",
            ),
            (
                "a line that is not idle",
                |link, _| {
                    link.0.borrow_mut().inject(b"7E8 03 7F 22 78\r");
                    good()
                },
                "",
            ),
        ];
        for (case, spoil, expected) in cases {
            let (link, mut adapter) = ready();
            let bad = spoil(&link, &mut adapter);
            let before = marks(&link);
            let transmitted = before.1;
            match adapter.send_write(bad) {
                Err(Error::RequestRefused(why)) => assert!(why.contains(expected), "{case}: {why}"),
                Err(Error::UnexpectedReply { reply, .. }) => {
                    assert_eq!(case, "a line that is not idle");
                    assert!(
                        reply
                            .reveal()
                            .contains("not idle, so the write was not sent"),
                        "{reply}"
                    );
                }
                other => panic!("{case}: {other:?}"),
            }
            // No line of a write was written, and nothing was transmitted.
            let written = String::from_utf8_lossy(&link.0.borrow().written).into_owned();
            assert!(!written.contains("d:14"), "{case}");
            assert_eq!(link.0.borrow().transmitted.len(), transmitted, "{case}");
        }
        // The framing proof: an adapter that is set up for the unit by a read nothing
        // answered has shown nothing about its frames.
        let (link, mut adapter) = ready();
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        let unanswered = ReadRequest::new(&[0x22, 0xFF, 0xFF]).unwrap();
        assert_eq!(adapter.can_request(&engine(), &unanswered).unwrap(), []);
        let before = marks(&link);
        assert!(matches!(
            adapter.send_write(good()),
            Err(Error::FramingUnproven(_))
        ));
        assert_eq!(marks(&link), before);
        // A restarted adapter.
        let (link, mut adapter) = ready();
        link.0
            .borrow_mut()
            .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
        let before = marks(&link);
        assert!(matches!(
            adapter.send_write(good()),
            Err(Error::AdapterReset)
        ));
        assert_eq!(marks(&link), before);
        // And with everything in place the request goes out, once, as one frame.
        let (link, mut adapter) = ready();
        let (_, transmitted) = marks(&link);
        let answer = adapter.send_write(good()).unwrap();
        assert_eq!(
            answer,
            WriteAnswer::Messages(vec![Message {
                id: 0x7E8,
                data: vec![0x54]
            }])
        );
        let sim = link.0.borrow();
        assert_eq!(
            sim.transmitted[transmitted..],
            [(0x7E0, vec![0x04, 0x14, 0xFF, 0xFF, 0xFF, 0, 0, 0])]
        );
        assert_eq!(sim.log.last().unwrap(), "STPX h:7E0, d:14FFFFFF|ATSS");
    }

    /// What the function makes of a reply that the adapter prints in place of running
    /// the write line.
    fn answer_to_reply(reply: &[u8]) -> (SimLink, Adapter, WriteAnswer) {
        let (link, mut adapter) = ready();
        let line = link.0.borrow().lines_written();
        link.0.borrow_mut().replace_reply_of_line = Some((line, reply.to_vec()));
        let answer = adapter.send_write(request(engine(), &CLEAR, 5100)).unwrap();
        (link, adapter, answer)
    }

    #[test]
    fn refused_is_only_the_whole_line_echoed_and_answered_with_a_question_mark() {
        const LINE: &str = "STPX h:7E0, d:14FFFFFF|ATSS";
        let (_, mut adapter, answer) = answer_to_reply(format!("{LINE}\r?\r\r>").as_bytes());
        assert_eq!(answer, WriteAnswer::RefusedWhole);
        // The driver is stopped, as after any restart.
        assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
        // Every other reply without the `OK` of the terminator is an unknown outcome:
        // an echo that differs in one character, an echo of a part, the whole echo
        // with anything but `?` alone behind it, `?` with no echo, a banner, nothing.
        let unknown: [(String, &str, bool); 14] = [
            // `?` and something behind the prompt: not `?` alone.
            (
                format!("{LINE}\r?\r\r>STRAY\r\r>"),
                "what followed was not `?` alone",
                false,
            ),
            (
                format!("{LINE}\r?\r\r>\r\rELM327 v1.4b\r\r>"),
                "what followed was not `?` alone",
                false,
            ),
            (
                format!("{}\r?\r\r>", LINE.replace("7E0", "7E1")),
                "without the `OK`",
                false,
            ),
            (
                format!("{}\r?\r\r>", &LINE[1..]),
                "an echo of the end of the line",
                false,
            ),
            (
                format!("{}\r?\r\r>", &LINE[..LINE.len() - 1]),
                "without the `OK`",
                false,
            ),
            (
                "ATSS\rOK\r\r>".into(),
                "an echo of the end of the line",
                false,
            ),
            (
                "|ATSS\r?\r\r>".into(),
                "an echo of the end of the line",
                false,
            ),
            (
                format!("{LINE}\rOK\r\r>"),
                "what followed was not `?` alone",
                false,
            ),
            (
                format!("{LINE}\r?\r?\r\r>"),
                "what followed was not `?` alone",
                false,
            ),
            (
                format!("{LINE}\r7E8 01 54\r\r>"),
                "what followed was not `?` alone",
                false,
            ),
            ("?\r\r>".into(), "without the `OK`", false),
            (
                "\r\rLV RESET\r\rELM327 v1.4b\r\r>".into(),
                "a restart banner",
                false,
            ),
            (
                // A frame of an answer and the echo of digits look alike: both are
                // lines of hex digits alone.
                "7E80154AAAAAAAAAAAAAA\r\r>".into(),
                "without the `OK`",
                true,
            ),
            // An adapter on its defaults that received the digits alone echoes them
            // and runs them as a request of its own.
            ("14FFFFFF\r7E8 01 54 \r\r>".into(), "without the `OK`", true),
        ];
        for (reply, expected, digits) in unknown {
            let (link, mut adapter, answer) = answer_to_reply(reply.as_bytes());
            match answer {
                WriteAnswer::Unknown {
                    hex_digits_echoed,
                    what,
                    reply: kept,
                    at_work,
                } => {
                    assert!(what.contains(expected), "{reply:?}: {what}");
                    assert_eq!(hex_digits_echoed, digits, "{reply:?}");
                    // Without the `OK` the adapter stopped in a way of its own: the
                    // unit may still be at work, whatever it was heard to say.
                    assert!(at_work, "{reply:?}");
                    // The words quote nothing. The reply is kept for the record.
                    assert!(!what.contains("7E8") && !what.contains("STPX"), "{what}");
                    assert_ne!(kept, Detail::quote_lines([""; 0]), "{reply:?}");
                }
                other => panic!("{reply:?}: {other:?}"),
            }
            // Nothing is written until the adapter has been initialised again.
            let before = marks(&link);
            assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
            assert_eq!(marks(&link), before);
        }
        // No reply at all: the unit may still be at work.
        let (link, mut adapter) = ready();
        link.0.borrow_mut().hang_on = Some("STPXH:7E0,D:14FFFFFF".into());
        let answer = adapter.send_write(request(engine(), &CLEAR, 5100)).unwrap();
        match answer {
            WriteAnswer::Unknown { what, at_work, .. } => {
                assert!(what.contains("no prompt"), "{what}");
                assert!(at_work);
            }
            other => panic!("{other:?}"),
        }
        // With the `OK`: the unit may still be at work when its own last frame is its
        // "response pending" to the write, whatever stands after it from another
        // identifier, and whenever the adapter searched, restarted or printed an
        // error message. Not when the unit's last frame is another, or it sent none.
        for (reply, at) in [
            (
                "7E88037F1478AAAAAAAA\r7E980154000000000000\r\r|OK\r\r>",
                true,
            ),
            ("7E98037F1478AAAAAAAA\r\r|OK\r\r>", false),
            ("7E980154000000000000\r\r|OK\r\r>", false),
            (
                "7E88037F1478AAAAAAAA\r7E880154AAAAAAAAAAAA\r7E980154000000000000\r\r|OK\r\r>",
                false,
            ),
            (
                "7E88037F2278AAAAAAAA\r7E980154000000000000\r\r|OK\r\r>",
                false,
            ),
            ("7E8HELLO\r\r|OK\r\r>", false),
            ("7E88037F1478AAAAAAAA\rCAN ERROR\r\r|OK\r\r>", true),
            ("CAN ERROR\r7E88037F1478AAAAAAAA\r\r|OK\r\r>", true),
            ("CAN ERROR\r\r|OK\r\r>", true),
            ("SEARCHING...\r7E8 01 54\r\r|OK\r\r>", true),
            ("7E880154AAAAAAAAAAAA\rLV RESET\r\r|OK\r\r>", true),
        ] {
            match answer_to_reply(reply.as_bytes()).2 {
                WriteAnswer::Unknown { at_work, .. } => assert_eq!(at_work, at, "{reply:?}"),
                other => panic!("{reply:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_reply_with_the_ok_that_is_not_a_clean_answer_of_the_unit_is_unknown_too() {
        let cases: [(&str, &str); 6] = [
            ("CAN ERROR\r\r|OK\r\r>", "an error message"),
            ("7E8 01 54\r<RX ERROR\r\r|OK\r\r>", "an error message"),
            (
                "SEARCHING...\r7E8 01 54\r\r|OK\r\r>",
                "searched for a protocol",
            ),
            ("7E980154000000000000\r\r|OK\r\r>", "not the control unit's"),
            ("7E8HELLO\r\r|OK\r\r>", "not a whole frame"),
            (
                "7E882100000000000000\r\r|OK\r\r>",
                "do not make whole messages",
            ),
        ];
        for (reply, expected) in cases {
            let (_, _, answer) = answer_to_reply(reply.as_bytes());
            match answer {
                WriteAnswer::Unknown { what, .. } => {
                    assert!(what.contains(expected), "{reply:?}: {what}")
                }
                other => panic!("{reply:?}: {other:?}"),
            }
        }
        // `NO DATA` alone, with the `OK`, is no answer, and the unit's own messages
        // are returned whole, pending ones included.
        let (_, _, answer) = answer_to_reply(b"NO DATA\r\r|OK\r\r>");
        assert_eq!(answer, WriteAnswer::NoAnswer);
        let (_, _, answer) =
            answer_to_reply(b"7E88037F1478AAAAAAAA\r7E880154AAAAAAAAAAAA\r\r|OK\r\r>");
        let message = |data: &[u8]| Message {
            id: 0x7E8,
            data: data.to_vec(),
        };
        assert_eq!(
            answer,
            WriteAnswer::Messages(vec![message(&[0x7F, 0x14, 0x78]), message(&[0x54])])
        );
    }
}
