//! Confirm and execute: the one place a state-changing request is made and sent.
//!
//! [`WriteRequest`] is the write counterpart of [`ReadRequest`](crate::ReadRequest).
//! Its fields are private to this file, and the one place that writes it out as a
//! value is [`Connected::execute`], from a [`ConfirmedPlan`]. The adapter's function
//! that sends takes nothing else, so a reviewer has this file to read to know every
//! write that can reach a bus.

use super::gate::{
    ask, codes_in, digest_of, host_power, in_words, read_back_record, refused, saved_codes_answer,
    stored, Connected, Plan, DRY_RUN_PART,
};
use super::{
    Confirmation, Digest, Host, Operator, OtherUnit, Outcome, ReadBack, Record, Records, Refusal,
    Rule, Step,
};
use crate::adapter::{CanTarget, WriteAnswer};
use crate::isotp::Message;
use std::time::Duration;

/// How long the adapter waits for a frame after the write and after every frame of
/// its answer: the default of the enhanced response time of a control unit (P2*,
/// 5 s, ISO 14229-2) and a margin. Adaptive timing is off, so it is the same wait
/// every time, and a "response pending" answer starts it again.
const WRITE_RESPONSE_WINDOW: Duration = Duration::from_millis(5100);

const NEGATIVE: u8 = 0x7F;
const POSITIVE: u8 = 0x40;
const RESPONSE_PENDING: u8 = 0x78;
/// The read of the code list, for the units that answer on the functional address.
const READ_CODES: [u8; 3] = [0x19, 0x02, 0xFF];

/// A request that changes a control unit: the unit it goes to, its bytes, the response
/// timeout written with it and the longest the host waits for its reply.
///
/// Nothing outside this file can make one, and nothing outside the crate can name it.
#[derive(Debug)]
pub(crate) struct WriteRequest {
    target: CanTarget,
    bytes: Vec<u8>,
    window: Duration,
    cap: Duration,
}

impl WriteRequest {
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

/// A plan whose digest was found in the record store and whose confirmation a person
/// typed. Not `Clone`, no public constructor. Used up by [`Connected::execute`].
#[derive(Debug)]
pub struct ConfirmedPlan {
    plan: Plan,
    /// The answer to the code list in the value the dry run saved.
    previewed_codes: Vec<u8>,
}

impl Plan {
    /// Turns the plan into one that can be executed. `previewed` is the digest an
    /// earlier dry run showed.
    ///
    /// Refused, in this order, unless: the plan can be executed at all
    /// ([`Plan::executable`]); the record store has a dry run record for `previewed`
    /// in this vehicle's directory (G5.2); `previewed` has not been used (G5.5); the
    /// digest of this plan, made from the reads of this run, equals `previewed`
    /// (G5.3: the refusal names the parts that differ); the store has copied the dry
    /// run record to its mirror and compared the copy (section 7); and the person
    /// has typed the operation name and the last six characters of the vehicle
    /// identification number (G5.6).
    pub fn confirm(
        self,
        previewed: &Digest,
        records: &mut dyn Records,
        operator: &mut dyn Operator,
    ) -> Result<ConfirmedPlan, Refusal> {
        self.confirm_plan(previewed, records, operator)
            .map_err(|refusal| refused(records, refusal))
    }

    fn confirm_plan(
        self,
        previewed: &Digest,
        records: &mut dyn Records,
        operator: &mut dyn Operator,
    ) -> Result<ConfirmedPlan, Refusal> {
        self.executable()?;
        let dry_run = records
            .previewed(self.vehicle.vin(), previewed)
            .map_err(|why| Refusal::new(Rule::NoDryRun, why))?;
        if records
            .used(self.vehicle.vin(), previewed)
            .map_err(|why| Refusal::new(Rule::DigestUsed, why))?
        {
            return Err(Refusal::new(
                Rule::DigestUsed,
                "an execute was started with this digest before. Each execute is one \
                 attempt: make another dry run, which reads the control unit as it is now \
                 and has a digest of its own",
            ));
        }
        // The digest of this plan with the random value of that dry run in place of
        // its own: equal only if everything else that was read now is what was read
        // then.
        let mut plan = self;
        plan.report.nonce = dry_run.nonce;
        for (name, digest) in &mut plan.report.parts {
            if *name == DRY_RUN_PART {
                *digest = Digest::of(&dry_run.nonce);
            }
        }
        plan.report.digest = digest_of(&plan.report.parts);
        if plan.digest() != *previewed {
            let mut differing: Vec<&str> = plan
                .report
                .parts
                .iter()
                .filter(|(name, digest)| {
                    !dry_run
                        .parts
                        .iter()
                        .any(|(known, previewed)| known == name && previewed == digest)
                })
                .map(|(name, _)| *name)
                .collect();
            if differing.is_empty() {
                differing.push("the record of the dry run");
            }
            return Err(Refusal::new(
                Rule::DigestDiffers,
                format!(
                    "what was read now is not what the dry run previewed. It differs in: \
                     {}",
                    differing.join(", ")
                ),
            ));
        }
        // With equal digests the saved values are equal. Held against each other all
        // the same: the value on disk is the one the last read before the write is
        // compared with.
        if dry_run.saved != plan.report.saved {
            return Err(Refusal::new(
                Rule::ValueChanged,
                "the value the dry run saved is not the value read now",
            ));
        }
        let Some(previewed_codes) = saved_codes_answer(&dry_run.saved) else {
            return Err(Refusal::new(
                Rule::NoDryRun,
                "the saved value of the dry run is not one this tool wrote",
            ));
        };
        records
            .mirror(plan.vehicle.vin(), previewed)
            .map_err(|why| Refusal::new(Rule::Mirror, why))?;
        let confirmation = Confirmation {
            operation: plan.operation.name(),
            vin_tail: plan.vehicle.vin_tail().to_owned(),
            irreversible: plan.operation.irreversible(),
            digest: *previewed,
        };
        operator
            .authenticate(&confirmation)
            .map_err(|why| Refusal::new(Rule::Confirmation, why))?;
        let typed = operator
            .typed(&confirmation)
            .map_err(|why| Refusal::new(Rule::Confirmation, why))?;
        if typed != confirmation.expected() {
            return Err(Refusal::new(
                Rule::Confirmation,
                "the confirmation was not typed as asked: the operation name, a space and \
                 the last six characters of the vehicle identification number",
            ));
        }
        records
            .append(
                &Record::new("confirmed")
                    .text("digest", previewed.to_string())
                    .text("typed", typed),
            )
            .map_err(|error| {
                Refusal::new(
                    Rule::Audit,
                    format!(
                        "could not write the audit record ({}). Stopped",
                        error.kind()
                    ),
                )
            })?;
        Ok(ConfirmedPlan {
            plan: plan,
            previewed_codes,
        })
    }
}

/// What the answer to the write said.
enum Said {
    Positive,
    Negative(u8),
    /// Only "response pending", or nothing a write is answered with.
    Unclear(&'static str),
}

/// Reads the messages that came back for `request`: one final answer, positive (the
/// service plus 40 and nothing else) or negative, with any number of "response
/// pending" answers before it.
fn said(messages: &[Message], request: &[u8]) -> Said {
    let service = request[0];
    let finals: Vec<&Message> = messages
        .iter()
        .filter(|message| message.data != [NEGATIVE, service, RESPONSE_PENDING])
        .collect();
    match finals[..] {
        [] => Said::Unclear(
            "the control unit asked for more time and no answer arrived within the limit",
        ),
        [message] if message.data == [service.wrapping_add(POSITIVE)] => Said::Positive,
        [message] if message.data.len() == 3 && message.data[..2] == [NEGATIVE, service] => {
            Said::Negative(message.data[2])
        }
        [_] => Said::Unclear("the answer is not one the write is answered with"),
        _ => Said::Unclear("more than one answer to the write"),
    }
}

impl Connected<'_> {
    /// The only function in the crate that sends a state-changing request. It takes
    /// the confirmed plan by value and returns an outcome for every path.
    ///
    /// The sequence (`docs/write-gate.md`, G9 and the state machine):
    ///
    /// 1. The plan belongs to this gate, this vehicle and this unit. The host is on
    ///    mains power or has charge, and is kept awake until the end.
    /// 2. Prechecks, again, straight before the write: the default session (G4.5),
    ///    the speed (G4.10), adaptive timing off (G9.6), and last the value, read once
    ///    more and held against the value the dry run saved (G2.4).
    /// 3. The intent record, with the exact bytes, which also marks the digest used
    ///    (G9.2, G5.5). If it cannot be made durable, nothing is sent.
    /// 4. One voltage reading (G3.3).
    /// 5. The request, written once, on a line that has to be idle, to an adapter
    ///    that is set up for this unit by the reads before (G6). It is never written
    ///    again.
    /// 6. What the reply shows (G6.4, G9.5), then the value read back twice (G2.5),
    ///    and the outcome.
    ///
    /// Up to and including step 4 every failure is [`Outcome::Refused`]. After step 5
    /// the outcome says what the control unit may hold, and is never a retry.
    pub fn execute(
        mut self,
        plan: ConfirmedPlan,
        records: &mut dyn Records,
        host: &mut dyn Host,
    ) -> Outcome {
        let ConfirmedPlan {
            plan,
            previewed_codes,
        } = plan;
        let digest = plan.digest();
        let outcome = match self.until_the_intent(&plan, &previewed_codes, records, host) {
            Err(refusal) => Outcome::Refused(refused(records, refusal)),
            Ok(()) => {
                // The one place a write request is made.
                let request = WriteRequest {
                    target: plan.target,
                    bytes: plan.request.clone(),
                    window: WRITE_RESPONSE_WINDOW,
                    cap: plan.operation.pending_cap(),
                };
                self.send_once(&request, &plan, records)
            }
        };
        // Put back what the sequence changed, where the adapter can still be used.
        if let Some(milliseconds) = self.timeout_before {
            let _ = self.adapter.set_response_timeout(milliseconds);
        }
        if self.timing_off {
            let _ = self.adapter.set_adaptive_timing(true);
        }
        host.may_sleep();
        let resolved = !matches!(
            &outcome,
            Outcome::Rejected {
                read_back: ReadBack::Unreadable(_),
                ..
            } | Outcome::Mismatch {
                read_back: ReadBack::Unreadable(_)
            } | Outcome::Unknown {
                read_back: ReadBack::Unreadable(_),
                ..
            }
        );
        let _ = records.append(
            &Record::new("outcome")
                .text("digest", digest.to_string())
                .text("outcome", name_of(&outcome))
                .flag("resolved", resolved),
        );
        outcome
    }

    /// Steps 1 to 4: everything before the request. An error is a refusal with
    /// nothing state-changing sent.
    fn until_the_intent(
        &mut self,
        plan: &Plan,
        previewed_codes: &[u8],
        records: &mut dyn Records,
        host: &mut dyn Host,
    ) -> Result<(), Refusal> {
        if plan.gate != self.gate || plan.vehicle != self.vehicle || plan.target != self.target {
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
        self.default_session(records)?;
        self.standing_still(records)?;
        // G9.6: a fixed timeout. Adaptive timing off makes the response timeout the
        // wait after every frame. The timeout is written with the request as well, and
        // set here too, so that the wait does not rest on which of the two the adapter
        // uses once a frame has arrived.
        self.timing_off = true;
        self.adapter.set_adaptive_timing(false).map_err(|error| {
            Refusal::new(
                Rule::Adapter,
                format!(
                    "adaptive timing could not be turned off: {}",
                    in_words(&error)
                ),
            )
        })?;
        self.timeout_before = Some(self.adapter.response_timeout_ms());
        self.adapter
            .set_response_timeout(WRITE_RESPONSE_WINDOW.as_millis() as u16)
            .map_err(|error| {
                Refusal::new(
                    Rule::Adapter,
                    format!(
                        "the response timeout could not be set: {}",
                        in_words(&error)
                    ),
                )
            })?;
        // G2.4: the last thing before the first state-changing request.
        let now = self.read_codes(records)?;
        if now != previewed_codes || now != plan.codes_answer {
            return Err(Refusal::new(
                Rule::ValueChanged,
                "the trouble codes read straight before the write are not the ones the dry \
                 run saved: something else changed the control unit",
            ));
        }
        // G9.2 and G5.5: the intent, durable, before the request. It marks the digest
        // used.
        let intent = Record::new("intent")
            .text("digest", plan.digest().to_string())
            .text("to", plan.target.request_id().to_string())
            .bytes("request", &plan.request);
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
        Ok(())
    }

    /// Steps 5 and 6. The request goes out here, once.
    fn send_once(
        &mut self,
        request: &WriteRequest,
        plan: &Plan,
        records: &mut dyn Records,
    ) -> Outcome {
        let answer = match self.adapter.send_write(request) {
            Ok(answer) => answer,
            // Nothing was written.
            Err(error) => {
                return Outcome::Refused(Refusal::new(
                    Rule::Adapter,
                    format!("the write was not sent: {}", in_words(&error)),
                ))
            }
        };
        let before = &plan.codes_answer;
        let cap = plan.operation.pending_cap();
        match answer {
            WriteAnswer::RefusedWhole => {
                let _ = records.append(
                    &Record::new("write").text("reply", "the whole line echoed and refused"),
                );
                Outcome::Refused(Refusal::new(
                    Rule::AdapterRestarted,
                    "The adapter restarted before the write. Nothing was written. Check \
                     power and cabling before trying again",
                ))
            }
            WriteAnswer::Messages(messages) => {
                let _ = records.append(
                    &Record::new("write").list(
                        "answers",
                        messages
                            .iter()
                            .map(|message| super::Field::Bytes(message.data.clone()))
                            .collect(),
                    ),
                );
                match said(&messages, request.bytes()) {
                    Said::Positive => match self.read_back_recorded(records, before) {
                        ReadBack::AsExpected => Outcome::Verified,
                        read_back @ (ReadBack::Unchanged | ReadBack::Other(_)) => {
                            Outcome::Mismatch { read_back }
                        }
                        read_back @ ReadBack::Unreadable(_) => Outcome::Unknown {
                            step: Step::Write,
                            what: "the control unit confirmed the write, and the value could \
                                   not be read back",
                            read_back,
                            others: None,
                        },
                    },
                    Said::Negative(nrc) => Outcome::Rejected {
                        step: Step::Write,
                        nrc,
                        read_back: self.read_back_recorded(records, before),
                    },
                    Said::Unclear(what) => {
                        let read_back = self.after_waiting(records, before, cap);
                        Outcome::Unknown {
                            step: Step::Write,
                            what,
                            read_back,
                            others: None,
                        }
                    }
                }
            }
            WriteAnswer::NoAnswer => {
                let _ = records.append(&Record::new("write").text("reply", "no answer"));
                let read_back = self.after_waiting(records, before, cap);
                Outcome::Unknown {
                    step: Step::Write,
                    what: "no answer to the write arrived",
                    read_back,
                    others: None,
                }
            }
            WriteAnswer::Unknown {
                hex_digits_echoed,
                what,
                reply,
            } => {
                let _ = records.append(
                    &Record::new("write")
                        .text("reply", reply)
                        .text("what", what)
                        .flag("hex_digits_echoed", hex_digits_echoed),
                );
                // The adapter is initialised again, and then only read from.
                let protocol = self.protocol;
                let again = self
                    .adapter
                    .reinitialise()
                    .and_then(|()| self.adapter.set_protocol(protocol));
                let (read_back, others) = match again {
                    Err(error) => (
                        ReadBack::Unreadable(format!(
                            "the adapter could not be initialised again: {}",
                            in_words(&error)
                        )),
                        hex_digits_echoed
                            .then(|| Err("the adapter could not be initialised again".to_owned())),
                    ),
                    Ok(()) => {
                        let read_back = self.read_back_recorded(records, before);
                        let others = hex_digits_echoed.then(|| self.other_units(records));
                        (read_back, others)
                    }
                };
                Outcome::Unknown {
                    step: Step::Write,
                    what,
                    read_back,
                    others,
                }
            }
        }
    }

    fn read_back_recorded(&mut self, records: &mut dyn Records, before: &[u8]) -> ReadBack {
        let read_back = self.read_back(records, before);
        let _ = records.append(&read_back_record("read-back", &read_back));
        read_back
    }

    /// Lets the control unit's own limit pass in silence, then reads the value back.
    fn after_waiting(
        &mut self,
        records: &mut dyn Records,
        before: &[u8],
        cap: Duration,
    ) -> ReadBack {
        match self.adapter.stay_idle_for(cap) {
            Ok(()) => self.read_back_recorded(records, before),
            Err(error) => {
                let read_back = ReadBack::Unreadable(format!(
                    "the adapter did not stay idle while the control unit was given its \
                     time: {}",
                    in_words(&error)
                ));
                let _ = records.append(&read_back_record("read-back", &read_back));
                read_back
            }
        }
    }

    /// After an adapter that restarted may have sent the request on the functional
    /// address: what the control units that answer there hold, by one read of the
    /// code list over that address. Read-only, and nothing else.
    fn other_units(&mut self, records: &mut dyn Records) -> Result<Vec<OtherUnit>, String> {
        let functional = self.functional;
        let messages =
            ask(self.adapter, records, &functional, &READ_CODES).map_err(|refusal| refusal.why)?;
        let mut units: Vec<OtherUnit> = messages
            .iter()
            .filter(|message| message.data != [NEGATIVE, READ_CODES[0], RESPONSE_PENDING])
            .map(|message| OtherUnit {
                id: message.id,
                stored_codes: codes_in(&message.data)
                    .map(|codes| stored(&codes))
                    .map_err(str::to_owned),
            })
            .collect();
        units.sort_by_key(|unit| unit.id);
        Ok(units)
    }
}

/// The name of an outcome in a record.
fn name_of(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Refused(_) => "refused",
        Outcome::Rejected { .. } => "rejected",
        Outcome::Verified => "verified",
        Outcome::Mismatch { .. } => "mismatch",
        Outcome::Unknown { .. } => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{Adapter, CanId, Protocol};
    use crate::error::Error;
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
        let cases: [(&str, Spoil, &str); 12] = [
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
            match adapter.send_write(&bad) {
                Err(Error::RequestRefused(why)) => assert!(why.contains(expected), "{case}: {why}"),
                Err(Error::UnexpectedReply { reply, .. }) => {
                    assert_eq!(case, "a line that is not idle");
                    assert!(
                        reply.contains("not idle, so the write was not sent"),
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
            adapter.send_write(&good()),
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
            adapter.send_write(&good()),
            Err(Error::AdapterReset)
        ));
        assert_eq!(marks(&link), before);
        // And with everything in place the request goes out, once, as one frame.
        let (link, mut adapter) = ready();
        let (_, transmitted) = marks(&link);
        let answer = adapter.send_write(&good()).unwrap();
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
        assert_eq!(
            sim.log.last().unwrap(),
            "STPX h:7E0, d:14FFFFFF, t:5100|ATSS"
        );
    }

    /// What the function makes of a reply that the adapter prints in place of running
    /// the write line.
    fn answer_to_reply(reply: &[u8]) -> (SimLink, Adapter, WriteAnswer) {
        let (link, mut adapter) = ready();
        let line = link.0.borrow().lines_written();
        link.0.borrow_mut().replace_reply_of_line = Some((line, reply.to_vec()));
        let answer = adapter
            .send_write(&request(engine(), &CLEAR, 5100))
            .unwrap();
        (link, adapter, answer)
    }

    #[test]
    fn refused_is_only_the_whole_line_echoed_and_answered_with_a_question_mark() {
        const LINE: &str = "STPX h:7E0, d:14FFFFFF, t:5100|ATSS";
        let (_, mut adapter, answer) = answer_to_reply(format!("{LINE}\r?\r\r>").as_bytes());
        assert_eq!(answer, WriteAnswer::RefusedWhole);
        // The driver is stopped, as after any restart.
        assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
        // Every other reply without the `OK` of the terminator is an unknown outcome:
        // an echo that differs in one character, an echo of a part, the whole echo
        // with anything but `?` alone behind it, `?` with no echo, a banner, nothing.
        let unknown: [(String, &str, bool); 12] = [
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
                "7E80154AAAAAAAAAAAAAA\r\r>".into(),
                "without the `OK`",
                false,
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
                } => {
                    assert!(what.contains(expected), "{reply:?}: {what}");
                    assert_eq!(hex_digits_echoed, digits, "{reply:?}");
                    // The words quote nothing. The reply is kept for the record.
                    assert!(!what.contains("7E8") && !what.contains("STPX"), "{what}");
                    assert!(!kept.is_empty(), "{reply:?}");
                }
                other => panic!("{reply:?}: {other:?}"),
            }
            // Nothing is written until the adapter has been initialised again.
            let before = marks(&link);
            assert!(matches!(adapter.voltage(), Err(Error::AdapterReset)));
            assert_eq!(marks(&link), before);
        }
        // No reply at all.
        let (link, mut adapter) = ready();
        link.0.borrow_mut().hang_on = Some("STPXH:7E0,D:14FFFFFF,T:5100".into());
        let answer = adapter
            .send_write(&request(engine(), &CLEAR, 5100))
            .unwrap();
        match answer {
            WriteAnswer::Unknown { what, .. } => assert!(what.contains("no prompt"), "{what}"),
            other => panic!("{other:?}"),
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

    #[test]
    fn the_answer_to_a_write_is_one_final_message_after_any_number_of_pending_ones() {
        let message = |data: &[u8]| Message {
            id: 0x7E8,
            data: data.to_vec(),
        };
        let pending = message(&[0x7F, 0x14, 0x78]);
        let read = |messages: &[Message]| match said(messages, &CLEAR) {
            Said::Positive => "positive".to_owned(),
            Said::Negative(code) => format!("negative {code:02X}"),
            Said::Unclear(what) => what.to_owned(),
        };
        assert_eq!(read(&[message(&[0x54])]), "positive");
        assert_eq!(
            read(&[pending.clone(), pending.clone(), message(&[0x54])]),
            "positive"
        );
        assert_eq!(read(&[message(&[0x7F, 0x14, 0x22])]), "negative 22");
        assert_eq!(
            read(&[pending.clone(), message(&[0x7F, 0x14, 0x31])]),
            "negative 31"
        );
        assert!(read(std::slice::from_ref(&pending)).contains("asked for more time"));
        assert!(read(&[pending.clone(), pending]).contains("asked for more time"));
        assert!(read(&[]).contains("asked for more time"));
        // Not an answer to the write: a positive response with bytes behind it, the
        // positive response to another service, a negative response to another.
        for other in [
            &[0x54, 0x00][..],
            &[0x59, 0x02, 0xFF],
            &[0x7F, 0x22, 0x31],
            &[0x7F, 0x14],
            &[0x14],
            &[],
        ] {
            assert!(read(&[message(other)]).contains("not one the write is answered with"));
        }
        assert!(read(&[message(&[0x54]), message(&[0x54])]).contains("more than one answer"));
    }
}
