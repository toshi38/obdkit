//! The seam between this crate and whatever carries its requests, and the rules that turn
//! the messages that come back into one answer per control unit.

use crate::error::{AnswerFault, Error, Result};
use crate::nrc::NegativeResponseCode;
use obdkit_stn::{Adapter, CanId, CanTarget, IdBits, Message, ReadRequest, Responders};

/// Something that can carry a read-only request to a target and bring back the answers.
pub trait Transport {
    /// Sends `request` to `target` and returns every complete message that came back, in
    /// the order the messages completed, each with the identifier it came from.
    ///
    /// "Response pending" messages are included. No answer at all is an empty list.
    ///
    /// [`Message::id`] is a bare number without a length. It is read as an identifier of
    /// the same length as the target's, so a transport must only return messages received
    /// with identifiers of that length.
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>>;
}

impl Transport for Adapter {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        self.can_request(target, request)
    }
}

/// What one control unit answered.
#[derive(Debug)]
pub struct UnitResult<T> {
    /// The identifier the control unit answers on.
    pub unit: CanId,
    /// Its answer, decoded, or what was wrong with it.
    pub result: Result<T>,
}

/// A message that came back with a request's answers and was not taken as the answer:
///
/// - a response to another service, or to the same service for another identifier (an
///   answer to an earlier request that arrives late looks like this);
/// - a message too short to tell: empty, a positive response that ends before the
///   identifier, a negative response that is not three bytes;
/// - an answer after the second from a control unit that gave several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stray {
    /// The identifier the message came from.
    pub unit: CanId,
    /// The message as received.
    pub message: Vec<u8>,
}

/// A positive response that repeats what the request asked for.
#[derive(Debug)]
pub(crate) struct Answer {
    service: u8,
    response: Vec<u8>,
    /// Where the part after the service byte and the repeated identifier starts.
    body_at: usize,
}

impl Answer {
    /// What follows the service byte and the repeated identifier.
    pub(crate) fn body(&self) -> &[u8] {
        &self.response[self.body_at..]
    }

    /// The error for an answer with `fault`.
    pub(crate) fn bad(&self, fault: AnswerFault) -> Error {
        Error::BadAnswer {
            service: self.service,
            fault,
            response: self.response.clone(),
        }
    }

    /// The error for a body of the wrong length.
    pub(crate) fn wrong_length(&self, expected: usize, exactly: bool, actual: usize) -> Error {
        self.bad(AnswerFault::DataLength {
            expected,
            exactly,
            actual,
        })
    }
}

/// The outcome of one request.
pub(crate) struct Exchange {
    /// One entry per control unit that sent anything, in order of each unit's first
    /// message: its answer, or the reason it has none.
    pub(crate) replies: Vec<(CanId, Result<Answer>)>,
    /// Every message that was set aside.
    pub(crate) strays: Vec<Stray>,
}

/// Sends `request` and sorts the messages that come back into one reply per control unit.
///
/// `echo` is what a positive response repeats after its service byte: the part of the
/// request that says what is being asked for.
pub(crate) fn exchange<T: Transport + ?Sized>(
    transport: &mut T,
    target: &CanTarget,
    request: &[u8],
    echo: &[u8],
) -> Result<Exchange> {
    let request = ReadRequest::new(request)?;
    let messages = transport.request(target, &request)?;
    sort_by_unit(request.service(), echo, target, &messages)
}

/// Like [`exchange`], for a target that is one control unit. Strays go to `strays`.
pub(crate) fn exchange_one<T: Transport + ?Sized>(
    transport: &mut T,
    target: &CanTarget,
    request: &[u8],
    echo: &[u8],
    strays: &mut Vec<Stray>,
) -> Result<Answer> {
    // Cleared first, so a failed exchange does not leave the previous operation's list.
    strays.clear();
    let exchange = exchange(transport, target, request, echo)?;
    *strays = exchange.strays;
    // A target of one control unit admits one identifier, so there is at most one reply.
    match exchange.replies.into_iter().next() {
        Some((_, reply)) => reply,
        None => Err(Error::NoAnswer {
            service: request[0],
        }),
    }
}

/// Refuses a target that is not exactly one control unit.
pub(crate) fn one_unit(target: CanTarget) -> Result<CanTarget> {
    match target.responders() {
        Responders::One(_) => Ok(target),
        Responders::ObdFunctional | Responders::ObdFunctional29Bit => Err(Error::Refused(
            "this service is read from one control unit, not from the functional address".into(),
        )),
    }
}

/// What one message is, seen from the request.
enum Kind {
    /// "Response pending" for the service of the request.
    Pending,
    /// The answer: a positive response that repeats the request, or a negative response
    /// for the service.
    Final(Result<Answer>),
    /// Not the answer: provably a response to something else, or too short to tell.
    Stray(AnswerFault),
}

/// What one control unit has sent.
struct Unit {
    id: CanId,
    pending: bool,
    /// Each final message with its outcome.
    finals: Vec<(Vec<u8>, Result<Answer>)>,
    first_stray: Option<(AnswerFault, Vec<u8>)>,
}

fn sort_by_unit(
    service: u8,
    echo: &[u8],
    target: &CanTarget,
    messages: &[Message],
) -> Result<Exchange> {
    let bad = |fault, response: &[u8]| Error::BadAnswer {
        service,
        fault,
        response: response.to_vec(),
    };
    let mut units: Vec<Unit> = Vec::new();
    let mut strays = Vec::new();
    for message in messages {
        let id = match target.id_bits() {
            IdBits::Eleven => CanId::new(message.id),
            IdBits::TwentyNine => CanId::extended(message.id),
        }
        .filter(|id| target.responders().accepts(*id))
        .ok_or_else(|| bad(AnswerFault::OutsideTarget, &message.data))?;
        let at = units
            .iter()
            .position(|unit| unit.id == id)
            .unwrap_or_else(|| {
                units.push(Unit {
                    id,
                    pending: false,
                    finals: Vec::new(),
                    first_stray: None,
                });
                units.len() - 1
            });
        let unit = &mut units[at];
        match classify(service, echo, &message.data) {
            Kind::Pending => unit.pending = true,
            Kind::Final(outcome) => unit.finals.push((message.data.clone(), outcome)),
            Kind::Stray(fault) => {
                unit.first_stray
                    .get_or_insert_with(|| (fault, message.data.clone()));
                strays.push(Stray {
                    unit: id,
                    message: message.data.clone(),
                });
            }
        }
    }
    let replies = units
        .into_iter()
        .map(|mut unit| {
            let reply = match unit.finals.len() {
                0 if unit.pending => Err(Error::PendingWithoutAnswer { service }),
                0 => match unit.first_stray {
                    Some((fault, response)) => Err(bad(fault, &response)),
                    // A unit is only listed once it has sent a message of some kind.
                    None => Err(Error::NoAnswer { service }),
                },
                1 => unit.finals.remove(0).1,
                _ => {
                    let mut answers = unit.finals.into_iter().map(|(message, _)| message);
                    let first = answers.next().unwrap_or_default();
                    let second = answers.next().unwrap_or_default();
                    // The error has room for two messages. Any further ones are listed.
                    strays.extend(answers.map(|message| Stray {
                        unit: unit.id,
                        message,
                    }));
                    Err(bad(AnswerFault::SecondAnswer { first }, &second))
                }
            };
            (unit.id, reply)
        })
        .collect();
    Ok(Exchange { replies, strays })
}

fn classify(service: u8, echo: &[u8], data: &[u8]) -> Kind {
    match data {
        [] => Kind::Stray(AnswerFault::Empty),
        [0x7F, rejected, ..] if *rejected != service => Kind::Stray(AnswerFault::OtherService),
        [0x7F, _, code] => match NegativeResponseCode::from_byte(*code) {
            NegativeResponseCode::ResponsePending => Kind::Pending,
            code => Kind::Final(Err(Error::Negative { service, code })),
        },
        [0x7F, ..] => Kind::Stray(AnswerFault::NegativeResponseLength),
        [first, rest @ ..] if *first == service.wrapping_add(0x40) => {
            if rest.len() < echo.len() {
                Kind::Stray(AnswerFault::TooShort)
            } else if &rest[..echo.len()] != echo {
                Kind::Stray(AnswerFault::OtherIdentifier)
            } else {
                Kind::Final(Ok(Answer {
                    service,
                    response: data.to_vec(),
                    body_at: 1 + echo.len(),
                }))
            }
        }
        _ => Kind::Stray(AnswerFault::OtherService),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{engine, Script};

    type Replies = Vec<(CanId, Result<Answer>)>;

    fn sorted(request: &[u8], echo: &[u8], answers: &[(u32, &[u8])]) -> Exchange {
        let target = CanTarget::obd_functional();
        let mut script = Script::new().on(target, request, answers);
        let exchange = exchange(&mut script, &target, request, echo).unwrap();
        script.finish();
        exchange
    }

    fn functional(request: &[u8], answers: &[(u32, &[u8])]) -> Replies {
        sorted(request, &request[1..], answers).replies
    }

    fn fault(reply: &Result<Answer>) -> Option<(&AnswerFault, &[u8])> {
        match reply {
            Err(Error::BadAnswer {
                fault, response, ..
            }) => Some((fault, response)),
            _ => None,
        }
    }

    #[test]
    fn each_unit_gets_its_own_reply_in_order_of_first_message() {
        let replies = functional(
            &[0x01, 0x0C],
            &[
                (0x7E9, &[0x7F, 0x01, 0x78]),
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x7EA, &[0x7F, 0x01, 0x12]),
                (0x7E9, &[0x41, 0x0C, 0x00, 0x00]),
            ],
        );
        let units: Vec<u32> = replies.iter().map(|(unit, _)| unit.raw()).collect();
        assert_eq!(units, [0x7E9, 0x7E8, 0x7EA]);
        let first = replies[0].1.as_ref().unwrap();
        assert_eq!(first.body(), [0x00, 0x00]);
        assert_eq!(replies[1].1.as_ref().unwrap().body(), [0x1A, 0xF8]);
        assert!(matches!(
            replies[2].1,
            Err(Error::Negative {
                service: 0x01,
                code: NegativeResponseCode::SubFunctionNotSupported
            })
        ));
    }

    #[test]
    fn no_messages_is_no_replies() {
        let exchange = sorted(&[0x01, 0x00], &[0x00], &[]);
        assert!(exchange.replies.is_empty() && exchange.strays.is_empty());
    }

    #[test]
    fn pending_then_the_answer_gives_the_answer() {
        let replies = functional(
            &[0x09, 0x02],
            &[
                (0x7E8, &[0x7F, 0x09, 0x78]),
                (0x7E8, &[0x7F, 0x09, 0x78]),
                (0x7E8, &[0x49, 0x02, 0x01]),
            ],
        );
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].1.as_ref().unwrap().body(), [0x01]);
    }

    #[test]
    fn pending_then_a_negative_response_gives_the_negative_response() {
        let replies = functional(
            &[0x09, 0x02],
            &[(0x7E8, &[0x7F, 0x09, 0x78]), (0x7E8, &[0x7F, 0x09, 0x22])],
        );
        assert!(matches!(
            replies[0].1,
            Err(Error::Negative {
                service: 0x09,
                code: NegativeResponseCode::ConditionsNotCorrect
            })
        ));
    }

    #[test]
    fn pending_with_nothing_after_it_is_its_own_error() {
        let replies = functional(
            &[0x09, 0x02],
            &[
                (0x7E8, &[0x7F, 0x09, 0x78]),
                (0x7E9, &[0x49, 0x02, 0x01]),
                (0x7E8, &[0x7F, 0x09, 0x78]),
            ],
        );
        assert!(matches!(
            replies[0].1,
            Err(Error::PendingWithoutAnswer { service: 0x09 })
        ));
        assert!(replies[1].1.is_ok());
    }

    #[test]
    fn messages_that_answer_something_else_are_set_aside_and_reported() {
        // A late answer for another PID before the answer, and a response to another
        // service after it.
        let exchange = sorted(
            &[0x01, 0x0D],
            &[0x0D],
            &[
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
                (0x7E8, &[0x41, 0x0D, 0x32]),
                (0x7E8, &[0x62, 0xF1, 0x90, 0x01]),
                (0x7E9, &[0x7F, 0x22, 0x31]),
                (0x7E9, &[0x41, 0x0D, 0x33]),
            ],
        );
        assert_eq!(exchange.replies.len(), 2);
        assert_eq!(exchange.replies[0].1.as_ref().unwrap().body(), [0x32]);
        assert_eq!(exchange.replies[1].1.as_ref().unwrap().body(), [0x33]);
        let strays: Vec<(u32, &[u8])> = exchange
            .strays
            .iter()
            .map(|stray| (stray.unit.raw(), stray.message.as_slice()))
            .collect();
        assert_eq!(
            strays,
            [
                (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8][..]),
                (0x7E8, &[0x62, 0xF1, 0x90, 0x01]),
                (0x7E9, &[0x7F, 0x22, 0x31]),
            ]
        );
    }

    #[test]
    fn a_stray_between_pending_and_the_answer_does_not_hide_the_answer() {
        let exchange = sorted(
            &[0x22, 0xF1, 0x90],
            &[0xF1, 0x90],
            &[
                (0x7E8, &[0x7F, 0x22, 0x78]),
                (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
                (0x7E8, &[0x62, 0xF1, 0x90, 0x42]),
            ],
        );
        assert_eq!(exchange.replies[0].1.as_ref().unwrap().body(), [0x42]);
        assert_eq!(exchange.strays.len(), 1);
        assert_eq!(exchange.strays[0].message, [0x62, 0xF1, 0x8C, 0x41]);

        // Without the answer the unit is still pending, and the stray is still reported.
        let exchange = sorted(
            &[0x22, 0xF1, 0x90],
            &[0xF1, 0x90],
            &[
                (0x7E8, &[0x7F, 0x22, 0x78]),
                (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
            ],
        );
        assert!(matches!(
            exchange.replies[0].1,
            Err(Error::PendingWithoutAnswer { service: 0x22 })
        ));
        assert_eq!(exchange.strays.len(), 1);
    }

    #[test]
    fn a_unit_that_only_sent_strays_has_its_first_stray_as_its_error() {
        let cases: [(&[u8], AnswerFault); 5] = [
            (&[0x62, 0xF1, 0x90, 0x01], AnswerFault::OtherService),
            (&[0x7F, 0x22, 0x31], AnswerFault::OtherService),
            (&[0x7F, 0x22, 0x78], AnswerFault::OtherService),
            (&[0x01, 0x0D], AnswerFault::OtherService),
            (&[0x41, 0x0C, 0x1A, 0xF8], AnswerFault::OtherIdentifier),
        ];
        for (answer, expected) in cases {
            let exchange = sorted(
                &[0x01, 0x0D],
                &[0x0D],
                &[(0x7E8, answer), (0x7E8, &[0x45, 0x00])],
            );
            assert_eq!(
                fault(&exchange.replies[0].1),
                Some((&expected, answer)),
                "{answer:02X?}"
            );
            assert!(expected.is_mismatch());
            assert_eq!(exchange.strays.len(), 2);
        }
    }

    #[test]
    fn a_second_answer_from_one_unit_is_an_error_that_carries_both() {
        let finals: [&[u8]; 3] = [
            &[0x41, 0x0D, 0x10],
            &[0x7F, 0x01, 0x31],
            &[0x41, 0x0D, 0x11, 0x12],
        ];
        for first in finals {
            for second in finals {
                let exchange = sorted(&[0x01, 0x0D], &[0x0D], &[(0x7E8, first), (0x7E8, second)]);
                assert_eq!(exchange.replies.len(), 1);
                assert_eq!(
                    fault(&exchange.replies[0].1),
                    Some((
                        &AnswerFault::SecondAnswer {
                            first: first.to_vec()
                        },
                        second
                    )),
                    "{first:02X?} then {second:02X?}"
                );
                assert!(exchange.strays.is_empty());
            }
        }
    }

    #[test]
    fn answers_after_the_second_are_listed_so_that_none_is_hidden() {
        let answers: [&[u8]; 4] = [
            &[0x62, 0xF1, 0x90, 0x01],
            &[0x62, 0xF1, 0x90, 0x02],
            &[0x62, 0xF1, 0x90, 0x03],
            &[0x7F, 0x22, 0x31],
        ];
        let received: Vec<(u32, &[u8])> = answers.iter().map(|answer| (0x7E8, *answer)).collect();
        let exchange = sorted(&[0x22, 0xF1, 0x90], &[0xF1, 0x90], &received);
        assert_eq!(
            fault(&exchange.replies[0].1),
            Some((
                &AnswerFault::SecondAnswer {
                    first: answers[0].to_vec()
                },
                answers[1]
            ))
        );
        let listed: Vec<&[u8]> = exchange
            .strays
            .iter()
            .map(|stray| stray.message.as_slice())
            .collect();
        assert_eq!(listed, answers[2..]);
    }

    #[test]
    fn a_message_too_short_to_tell_does_not_spoil_the_answer_and_is_listed() {
        let short: [(&[u8], AnswerFault); 5] = [
            (&[], AnswerFault::Empty),
            (&[0x41], AnswerFault::TooShort),
            (&[0x7F], AnswerFault::NegativeResponseLength),
            (&[0x7F, 0x01], AnswerFault::NegativeResponseLength),
            (
                &[0x7F, 0x01, 0x12, 0x00],
                AnswerFault::NegativeResponseLength,
            ),
        ];
        let answer: &[u8] = &[0x41, 0x0D, 0x32];
        for (message, expected) in short {
            for order in [[message, answer], [answer, message]] {
                let exchange = sorted(
                    &[0x01, 0x0D],
                    &[0x0D],
                    &[(0x7E8, order[0]), (0x7E8, order[1])],
                );
                assert_eq!(exchange.replies[0].1.as_ref().unwrap().body(), [0x32]);
                assert_eq!(exchange.strays.len(), 1);
                assert_eq!(exchange.strays[0].message, message);
            }
            // On its own it is the unit's error.
            let exchange = sorted(&[0x01, 0x0D], &[0x0D], &[(0x7E8, message)]);
            assert_eq!(
                fault(&exchange.replies[0].1),
                Some((&expected, message)),
                "{message:02X?}"
            );
            assert!(!expected.is_mismatch());
        }
    }

    #[test]
    fn pending_after_the_answer_leaves_the_answer() {
        let replies = functional(
            &[0x01, 0x0D],
            &[(0x7E8, &[0x41, 0x0D, 0x10]), (0x7E8, &[0x7F, 0x01, 0x78])],
        );
        assert_eq!(replies[0].1.as_ref().unwrap().body(), [0x10]);
    }

    #[test]
    fn a_positive_response_too_short_for_a_longer_echo_is_too_short() {
        let replies = functional(&[0x02, 0x0D, 0x00], &[(0x7E8, &[0x42, 0x0D])]);
        assert_eq!(
            fault(&replies[0].1),
            Some((&AnswerFault::TooShort, &[0x42, 0x0D][..]))
        );
    }

    #[test]
    fn a_service_without_an_identifier_takes_any_positive_response() {
        let exchange = sorted(&[0x03], &[], &[(0x7E8, &[0x43, 0x00])]);
        assert_eq!(exchange.replies[0].1.as_ref().unwrap().body(), [0x00]);
    }

    #[test]
    fn a_message_from_outside_the_target_fails_the_whole_exchange() {
        for (target, id) in [
            (CanTarget::obd_functional(), 0x7E7),
            (CanTarget::obd_functional(), 0x7F0),
            (CanTarget::obd_functional(), 0x800),
            (CanTarget::obd_functional(), 0x18DA_F110),
            (CanTarget::obd_functional_29bit(), 0x7E8),
            (CanTarget::obd_functional_29bit(), 0x18DA_F210),
            (CanTarget::obd_functional_29bit(), 0x2000_0000),
            (engine(), 0x7E9),
        ] {
            let mut script = Script::new().on(target, &[0x01, 0x0D], &[(id, &[0x41, 0x0D, 0x00])]);
            let result = exchange(&mut script, &target, &[0x01, 0x0D], &[0x0D]);
            assert!(
                matches!(
                    &result,
                    Err(Error::BadAnswer { fault: AnswerFault::OutsideTarget, response, .. })
                        if response == &[0x41, 0x0D, 0x00]
                ),
                "{id:X}"
            );
        }
    }

    #[test]
    fn units_with_29_bit_identifiers_are_told_apart() {
        let target = CanTarget::obd_functional_29bit();
        let mut script = Script::new().on(
            target,
            &[0x01, 0x0D],
            &[
                (0x18DA_F110, &[0x41, 0x0D, 0x10]),
                (0x18DA_F118, &[0x41, 0x0D, 0x20]),
            ],
        );
        let exchange = exchange(&mut script, &target, &[0x01, 0x0D], &[0x0D]).unwrap();
        let units: Vec<String> = exchange
            .replies
            .iter()
            .map(|(unit, _)| unit.to_string())
            .collect();
        assert_eq!(units, ["18DAF110", "18DAF118"]);
        assert_eq!(exchange.replies[0].0.bits(), IdBits::TwentyNine);
    }

    #[test]
    fn requests_the_driver_refuses_are_never_sent() {
        let target = CanTarget::obd_functional();
        let requests: [&[u8]; 6] = [
            &[],
            &[0x04],
            &[0x14, 0xFF, 0xFF, 0xFF],
            &[0x2E, 0xF1, 0x90, 0x00],
            &[0x10, 0x03],
            &[0x22, 1, 2, 3, 4, 5, 6, 7],
        ];
        for request in requests {
            let mut script = Script::new();
            assert!(
                matches!(
                    exchange(&mut script, &target, request, &[]),
                    Err(Error::Driver(obdkit_stn::Error::RequestRefused(_)))
                ),
                "{request:02X?}"
            );
            script.finish();
        }
    }

    #[test]
    fn a_driver_error_is_passed_on() {
        let target = engine();
        let request = [0x22, 0xF1, 0x90];
        let mut script = Script::new().fails(target, &request, obdkit_stn::Error::AdapterReset);
        assert!(matches!(
            exchange(&mut script, &target, &request, &request[1..]),
            Err(Error::Driver(obdkit_stn::Error::AdapterReset))
        ));
    }

    #[test]
    fn one_unit_exchanges_give_that_units_reply() {
        let target = engine();
        let request = [0x22, 0xF1, 0x90];
        let mut script = Script::new()
            .on(target, &request, &[])
            .on(
                target,
                &request,
                &[
                    (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
                    (0x7E8, &[0x62, 0xF1, 0x90, 0x07]),
                ],
            )
            .on(target, &request, &[(0x7E8, &[0x7F, 0x22, 0x78])])
            .on(target, &request, &[(0x7E8, &[0x7F, 0x22, 0x33])]);
        let mut strays = Vec::new();
        let mut ask = |strays: &mut Vec<Stray>| {
            exchange_one(&mut script, &target, &request, &request[1..], strays)
        };
        assert!(matches!(
            ask(&mut strays),
            Err(Error::NoAnswer { service: 0x22 })
        ));
        assert_eq!(ask(&mut strays).unwrap().body(), [0x07]);
        assert_eq!(strays.len(), 1);
        assert!(matches!(
            ask(&mut strays),
            Err(Error::PendingWithoutAnswer { service: 0x22 })
        ));
        // The list holds the strays of the latest exchange only.
        assert!(strays.is_empty());
        assert!(matches!(
            ask(&mut strays),
            Err(Error::Negative {
                service: 0x22,
                code: NegativeResponseCode::SecurityAccessDenied
            })
        ));
        script.finish();
    }

    #[test]
    fn a_failed_exchange_leaves_no_strays_from_the_one_before() {
        let target = engine();
        let request = [0x22, 0xF1, 0x90];
        let stray_then_answer: [(u32, &[u8]); 2] = [
            (0x7E8, &[0x62, 0xF1, 0x8C, 0x41]),
            (0x7E8, &[0x62, 0xF1, 0x90, 0x07]),
        ];
        let mut script = Script::new()
            .on(target, &request, &stray_then_answer)
            .fails(target, &request, obdkit_stn::Error::AdapterReset)
            .on(target, &request, &stray_then_answer)
            .on(target, &request, &[(0x7E9, &[0x62, 0xF1, 0x90, 0x07])]);
        let mut strays = Vec::new();
        let mut ask = |strays: &mut Vec<Stray>| {
            exchange_one(&mut script, &target, &request, &request[1..], strays)
        };
        assert!(ask(&mut strays).is_ok());
        assert_eq!(strays.len(), 1);
        assert!(matches!(ask(&mut strays), Err(Error::Driver(_))));
        assert!(strays.is_empty());
        assert!(ask(&mut strays).is_ok());
        assert_eq!(strays.len(), 1);
        assert!(matches!(
            ask(&mut strays),
            Err(Error::BadAnswer {
                fault: AnswerFault::OutsideTarget,
                ..
            })
        ));
        assert!(strays.is_empty());
        script.finish();
    }

    #[test]
    fn only_a_single_unit_passes_as_one_unit() {
        assert_eq!(one_unit(engine()).unwrap(), engine());
        for target in [
            CanTarget::obd_functional(),
            CanTarget::obd_functional_29bit(),
        ] {
            assert!(matches!(one_unit(target), Err(Error::Refused(_))));
        }
    }
}
