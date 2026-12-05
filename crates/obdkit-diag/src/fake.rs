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
