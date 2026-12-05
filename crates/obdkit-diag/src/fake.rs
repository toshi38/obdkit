//! Scripted transports for tests. They share no code with the driver's simulated adapter.

use crate::error::{AnswerFault, Error, Result};
use crate::transport::Transport;
use obdkit_stn::{CanId, CanTarget, Message, ReadRequest};
use std::collections::VecDeque;

/// The engine control unit at its usual identifiers.
pub(crate) fn engine() -> CanTarget {
    CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap()
}

/// The engine control unit at its 29-bit identifiers.
pub(crate) fn engine_29bit() -> CanTarget {
    CanTarget::physical(
        CanId::extended(0x18DA_10F1).unwrap(),
        CanId::extended(0x18DA_F110).unwrap(),
    )
    .unwrap()
}

/// The fault of a result that must be [`Error::BadAnswer`].
pub(crate) fn fault_of<V>(result: &Result<V>) -> &AnswerFault {
    match result {
        Err(Error::BadAnswer { fault, .. }) => fault,
        Err(other) => panic!("expected a bad answer, got {other}"),
        Ok(_) => panic!("expected a bad answer, got a value"),
    }
}

/// The message carried by a result that must be [`Error::BadAnswer`].
pub(crate) fn received<V>(result: &Result<V>) -> &[u8] {
    match result {
        Err(Error::BadAnswer { response, .. }) => response,
        _ => panic!("expected a bad answer"),
    }
}

struct Step {
    target: CanTarget,
    request: Vec<u8>,
    outcome: obdkit_stn::error::Result<Vec<Message>>,
}

/// A transport that expects an exact sequence of requests and plays back the answers
/// written for each. Any other request fails the test.
#[derive(Default)]
pub(crate) struct Script {
    steps: VecDeque<Step>,
}

impl Script {
    pub(crate) fn new() -> Script {
        Script::default()
    }

    /// Expects `request` to `target` next and answers with `answers`, pairs of source
    /// identifier and message.
    pub(crate) fn on(
        mut self,
        target: CanTarget,
        request: &[u8],
        answers: &[(u32, &[u8])],
    ) -> Script {
        let messages = answers
            .iter()
            .map(|(id, data)| Message {
                id: *id,
                data: data.to_vec(),
            })
            .collect();
        self.steps.push_back(Step {
            target,
            request: request.to_vec(),
            outcome: Ok(messages),
        });
        self
    }

    /// Expects `request` to `target` next and fails it with `error`.
    pub(crate) fn fails(
        mut self,
        target: CanTarget,
        request: &[u8],
        error: obdkit_stn::Error,
    ) -> Script {
        self.steps.push_back(Step {
            target,
            request: request.to_vec(),
            outcome: Err(error),
        });
        self
    }

    /// Fails the test if an expected request was never made.
    pub(crate) fn finish(self) {
        let left: Vec<&Vec<u8>> = self.steps.iter().map(|step| &step.request).collect();
        assert!(left.is_empty(), "requests never made: {left:02X?}");
    }
}

impl Transport for Script {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        let step = self
            .steps
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected request {:02X?}", request.bytes()));
        assert_eq!(request.bytes(), step.request, "request bytes");
        assert_eq!(*target, step.target, "target of {:02X?}", step.request);
        step.outcome
    }
}

/// A transport that gives the same messages to every request and remembers the requests.
pub(crate) struct Always {
    pub(crate) messages: Vec<Message>,
    pub(crate) requests: Vec<Vec<u8>>,
}

impl Always {
    pub(crate) fn new(messages: Vec<Message>) -> Always {
        Always {
            messages,
            requests: Vec::new(),
        }
    }
}

impl Transport for Always {
    fn request(
        &mut self,
        _target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        self.requests.push(request.bytes().to_vec());
        Ok(self.messages.clone())
    }
}

/// What a [`Bus`] saw, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// A request handed to the transport.
    Request(CanTarget, Vec<u8>),
    /// A pause, recorded by whoever shares the bus's list of events.
    Pause(std::time::Duration),
}

/// What a [`Bus`] gives back for one request: pairs of source identifier and message.
pub(crate) type Answers = obdkit_stn::error::Result<Vec<(u32, Vec<u8>)>>;

/// A transport that answers every request from a function written by the test and
/// remembers each request. The function is given the number of the request, counted from
/// zero, its target and its bytes.
pub(crate) struct Bus<F: FnMut(usize, &CanTarget, &[u8]) -> Answers> {
    answer: F,
    pub(crate) events: std::rc::Rc<std::cell::RefCell<Vec<Event>>>,
}

impl<F: FnMut(usize, &CanTarget, &[u8]) -> Answers> Bus<F> {
    pub(crate) fn new(answer: F) -> Bus<F> {
        Bus {
            answer,
            events: Default::default(),
        }
    }

    /// The requests made so far, in order.
    pub(crate) fn requests(&self) -> Vec<(CanTarget, Vec<u8>)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                Event::Request(target, request) => Some((*target, request.clone())),
                Event::Pause(_) => None,
            })
            .collect()
    }
}

impl<F: FnMut(usize, &CanTarget, &[u8]) -> Answers> Transport for Bus<F> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        let number = self.requests().len();
        self.events
            .borrow_mut()
            .push(Event::Request(*target, request.bytes().to_vec()));
        let answers = (self.answer)(number, target, request.bytes())?;
        Ok(answers
            .into_iter()
            .map(|(id, data)| Message { id, data })
            .collect())
    }
}
