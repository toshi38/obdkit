//! Confirm and execute: the steps of a write after the plan.
//!
//! The request itself, and the checks that stand before it, are in `sealed.rs`. This
//! file turns a plan into a confirmed plan, and runs the sequence: the checks, the one
//! request, what the reply shows, the read back, the outcome. A reviewer reads
//! `sealed.rs` and [`Connected::execute`] to know every write that can reach a bus.

use super::gate::{ask, codes_in, in_words, read_back_record, refused, stored, Connected, Plan};
use super::sealed::WriteRequest;
use super::{
    Confirmation, Digest, Field, Host, Operator, OtherUnit, Outcome, ReadBack, Record, Records,
    Refusal, Rule, Step,
};
use crate::adapter::WriteAnswer;
use crate::isotp::Message;
use std::time::Duration;

const NEGATIVE: u8 = 0x7F;
const POSITIVE: u8 = 0x40;
const RESPONSE_PENDING: u8 = 0x78;
/// The read of the code list, for the units that answer on the functional address.
const READ_CODES: [u8; 3] = [0x19, 0x02, 0xFF];

/// A plan whose digest was found in the record store and whose confirmation a person
/// typed. Not `Clone`, no public constructor: [`Plan::confirm`] makes it, after the
/// person has typed, and nothing else does. Used up by [`Connected::execute`]. The
/// request of a write is made from it, so that a confirmation is part of what the
/// request proves.
#[derive(Debug)]
pub struct ConfirmedPlan {
    plan: Plan,
    /// The value the dry run saved, as the record store holds it.
    previewed: Vec<u8>,
}

impl ConfirmedPlan {
    /// The plan the person confirmed.
    pub(super) fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The value the dry run saved, as the record store holds it.
    pub(super) fn previewed(&self) -> &[u8] {
        &self.previewed
    }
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
            .previewed(self.vehicle().vin(), previewed)
            .map_err(|why| Refusal::new(Rule::NoDryRun, why))?;
        if records
            .used(self.vehicle().vin(), previewed)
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
        let plan = self.with_dry_run_value(dry_run.nonce);
        if plan.digest() != *previewed {
            let mut differing: Vec<&str> = plan
                .report()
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
        if dry_run.saved != plan.report().saved {
            return Err(Refusal::new(
                Rule::ValueChanged,
                "the value the dry run saved is not the value read now",
            ));
        }
        records
            .mirror(plan.vehicle().vin(), previewed)
            .map_err(|why| Refusal::new(Rule::Mirror, why))?;
        let confirmation = Confirmation {
            operation: plan.operation().name(),
            vin_tail: plan.vehicle().vin_tail().to_owned(),
            irreversible: plan.operation().irreversible(),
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
            plan,
            previewed: dry_run.saved,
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
/// pending" answers before it and nothing after it.
fn said(messages: &[Message], request: &[u8]) -> Said {
    let service = request[0];
    let pending = |message: &Message| message.data == [NEGATIVE, service, RESPONSE_PENDING];
    let finals: Vec<&Message> = messages
        .iter()
        .filter(|message| !pending(message))
        .collect();
    // A unit that says it needs more time after it has answered has not finished.
    if !finals.is_empty() && messages.last().is_some_and(pending) {
        return Said::Unclear("the control unit asked for more time after its answer");
    }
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
    /// 1. Everything before the request (`until_the_intent`, in `sealed.rs`): the
    ///    plan belongs to this gate; the host has power and is kept awake; the bus
    ///    is listened to again for a second tester (G4.9), since the person may have
    ///    taken any time to type; the default session (G4.5); the voltages in full
    ///    (G3.1, G3.2); the speed (G4.10); the value read again, whole, and held
    ///    against the value the dry run saved (G2.4); a fixed timeout (G9.6); the
    ///    intent record, which marks the digest used (G9.2, G5.5); one more voltage
    ///    reading (G3.3).
    /// 2. The request, made from the plan and the proof that step 1 passed, written
    ///    once, on a line that has to be idle, to an adapter that is set up for this
    ///    unit by the reads before (G6). It is used up by the function that sends it.
    /// 3. What the reply shows (G6.4, G9.5). An answer of the unit is followed by the
    ///    read back at once. Everything else is an unknown outcome: the adapter is
    ///    initialised again if its reply was not whole, the unit is given the
    ///    operation's whole limit in silence, and only then is the value read back,
    ///    twice (G2.5, section 8).
    ///
    /// Every failure of step 1 is [`Outcome::Refused`]. After step 2 the outcome says
    /// what the control unit may hold, and is never a retry.
    pub fn execute(
        mut self,
        confirmed: ConfirmedPlan,
        records: &mut dyn Records,
        host: &mut dyn Host,
    ) -> Outcome {
        let digest = confirmed.plan().digest();
        let outcome = match self.until_the_intent(&confirmed, records, host) {
            Err(refusal) => {
                self.restore_timing(records);
                Outcome::Refused(refused(records, refusal))
            }
            Ok(prechecked) => match WriteRequest::of(&confirmed, prechecked) {
                Ok(request) => self.send_once(request, confirmed.plan(), records),
                Err(refusal) => {
                    self.restore_timing(records);
                    Outcome::Refused(refused(records, refusal))
                }
            },
        };
        host.may_sleep();
        let resolved = match &outcome {
            Outcome::Refused(_) | Outcome::Verified => true,
            Outcome::Rejected { read_back, .. }
            | Outcome::Mismatch { read_back }
            | Outcome::Unknown { read_back, .. } => read_back.is_an_outcome(),
        };
        // A record that cannot be appended from here on is remembered by the store,
        // which says so when the command ends.
        let _ = records.append(
            &Record::new("outcome")
                .text("digest", digest.to_string())
                .text("outcome", name_of(&outcome))
                .flag("resolved", resolved),
        );
        outcome
    }

    /// Puts the adapter's timing back as the caller had it, where the sequence
    /// changed it and the adapter can still be used. A setting that cannot be put
    /// back is recorded, and the driver is stopped until the adapter has been
    /// initialised again: the next caller must not find a timeout it did not set.
    fn restore_timing(&mut self, records: &mut dyn Records) {
        if !self.adapter.is_ready() {
            return;
        }
        let mut failed = Vec::new();
        if let Some(milliseconds) = self.timeout_before.take() {
            if let Err(error) = self.adapter.set_response_timeout(milliseconds) {
                failed.push(format!("the response timeout: {}", error.reveal()));
            }
        }
        if std::mem::take(&mut self.timing_off) {
            if let Err(error) = self.adapter.set_adaptive_timing(self.adaptive_before) {
                failed.push(format!("adaptive timing: {}", error.reveal()));
            }
        }
        if !failed.is_empty() {
            self.adapter.stop_until_reinitialised();
            let _ = records.append(
                &Record::new("restore")
                    .flag("restored", false)
                    .text("failed", failed.join("; ")),
            );
        }
    }

    /// Steps 2 and 3. The request goes out here, once: it is moved into the function
    /// that sends it.
    ///
    /// The caller's timing is put back after the read back, so that a setting that
    /// cannot be put back, which stops the driver, does not cost the read back of a
    /// write. After the adapter has been initialised again, which sets its timing to
    /// its defaults, the caller's is put back on it all the same.
    fn send_once(
        &mut self,
        request: WriteRequest,
        plan: &Plan,
        records: &mut dyn Records,
    ) -> Outcome {
        let outcome = self.sent_and_read_back(request, plan, records);
        self.restore_timing(records);
        outcome
    }

    fn sent_and_read_back(
        &mut self,
        request: WriteRequest,
        plan: &Plan,
        records: &mut dyn Records,
    ) -> Outcome {
        let service = request.bytes().to_vec();
        let answer = match self.adapter.send_write(request) {
            Ok(answer) => answer,
            // Nothing was written.
            Err(error) => {
                return Outcome::Refused(refused(
                    records,
                    Refusal::new(
                        Rule::Adapter,
                        format!("the write was not sent: {}", in_words(&error)),
                    ),
                ));
            }
        };
        let before = plan.codes_answer();
        let cap = plan.operation().pending_cap();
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
                            .map(|message| Field::Bytes(message.data.clone()))
                            .collect(),
                    ),
                );
                // The last the unit said was that it needs more time.
                let at_work = messages.last().is_some_and(|message| {
                    message.data == [NEGATIVE, service[0], RESPONSE_PENDING]
                });
                match said(&messages, &service) {
                    Said::Positive => match self.read_back_recorded(records, before, false) {
                        ReadBack::AsExpected => Outcome::Verified,
                        read_back @ (ReadBack::Unchanged
                        | ReadBack::UnchangedTooSoon
                        | ReadBack::Other(_)) => Outcome::Mismatch { read_back },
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
                        read_back: self.read_back_recorded(records, before, false),
                    },
                    Said::Unclear(what) => Outcome::Unknown {
                        step: Step::Write,
                        what,
                        read_back: self.after_waiting(records, before, cap, at_work),
                        others: None,
                    },
                }
            }
            WriteAnswer::NoAnswer => {
                let _ = records.append(&Record::new("write").text("reply", "no answer"));
                Outcome::Unknown {
                    step: Step::Write,
                    what: "no answer to the write arrived",
                    read_back: self.after_waiting(records, before, cap, false),
                    others: None,
                }
            }
            WriteAnswer::Unknown {
                hex_digits_echoed,
                what,
                reply,
                at_work,
            } => {
                let _ = records.append(
                    &Record::new("write")
                        .text("reply", reply.reveal())
                        .text("what", what)
                        .flag("hex_digits_echoed", hex_digits_echoed)
                        .flag("unit_may_be_at_work", at_work),
                );
                // The adapter is initialised again, and then only read from. The
                // request may be on the bus and the unit at work on it: it is given
                // its whole limit before anything is asked of it.
                let protocol = self.protocol;
                let again = self
                    .adapter
                    .reinitialise()
                    .and_then(|()| self.adapter.set_protocol(protocol));
                let (read_back, others) = match again {
                    Err(error) => {
                        let read_back = ReadBack::Unreadable(format!(
                            "the adapter could not be initialised again: {}",
                            in_words(&error)
                        ));
                        let _ = records.append(&read_back_record("read-back", &read_back));
                        let others = hex_digits_echoed
                            .then(|| Err("the adapter could not be initialised again".to_owned()));
                        (read_back, others)
                    }
                    Ok(()) => {
                        let read_back = self.after_waiting(records, before, cap, at_work);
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

    /// Reads the value back and records what it showed. `at_work` says that the unit
    /// may still have been at work on the write, so that an unchanged value is read
    /// too soon to be an outcome.
    fn read_back_recorded(
        &mut self,
        records: &mut dyn Records,
        before: &[u8],
        at_work: bool,
    ) -> ReadBack {
        let read_back = match self.read_back(records, before) {
            ReadBack::Unchanged if at_work => ReadBack::UnchangedTooSoon,
            read_back => read_back,
        };
        let _ = records.append(&read_back_record("read-back", &read_back));
        read_back
    }

    /// Lets the control unit's own limit pass in silence, then reads the value back,
    /// twice.
    fn after_waiting(
        &mut self,
        records: &mut dyn Records,
        before: &[u8],
        cap: Duration,
        at_work: bool,
    ) -> ReadBack {
        match self.adapter.stay_idle_for(cap) {
            Ok(()) => self.read_back_recorded(records, before, at_work),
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

    const CLEAR: [u8; 4] = [0x14, 0xFF, 0xFF, 0xFF];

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
        // A unit that asks for more time after its answer has not finished.
        let pending = message(&[0x7F, 0x14, 0x78]);
        assert!(read(&[message(&[0x54]), pending.clone()]).contains("after its answer"));
        assert!(read(&[pending.clone(), message(&[0x54]), pending.clone()])
            .contains("after its answer"));
        assert!(read(&[message(&[0x7F, 0x14, 0x22]), pending]).contains("after its answer"));
    }
}
