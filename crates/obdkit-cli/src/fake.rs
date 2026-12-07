//! A scripted adapter for tests. It shares no code with the driver's simulated adapter or
//! with the scripted transports of the diagnostic services layer.

use crate::device::{Device, RawEnd, RawExchange};
use crate::session::Interrupt;
use obdkit_diag::Transport;
use obdkit_stn::{
    CanId, CanTarget, Capture, Identity, Listen, ListenLimits, Message, Protocol, RawFrame,
    RawSanction, ReadRequest,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// What happened, in order: lines written to standard error and everything the adapter
/// was asked to do.
pub(crate) type Log = Rc<RefCell<Vec<String>>>;

/// The engine control unit at its usual identifiers.
pub(crate) fn engine() -> CanTarget {
    physical(0x7E0, 0x7E8)
}

/// The command the driver writes to send `request` to `target`, as its errors quote it. A
/// test holds it against the driver's recordings.
pub(crate) fn driver_command(target: &CanTarget, request: &[u8]) -> String {
    let bytes: String = request.iter().map(|byte| format!("{byte:02X}")).collect();
    format!("STPX h:{}, d:{bytes}", target.request_id())
}

/// One control unit with 11-bit identifiers.
pub(crate) fn physical(request: u32, response: u32) -> CanTarget {
    CanTarget::physical(CanId::new(request).unwrap(), CanId::new(response).unwrap()).unwrap()
}

struct Step {
    target: CanTarget,
    request: Vec<u8>,
    outcome: obdkit_stn::error::Result<Vec<Message>>,
}

/// The frames heard in a response window, each an identifier and data, or the error of
/// the exchange.
pub(crate) type Heard = obdkit_stn::error::Result<Vec<(u32, Vec<u8>)>>;

/// One raw session as a test writes it: whether the driver enters it, the frames it
/// expects with what comes back for each, and what leaving says.
pub(crate) struct RawScript {
    pub(crate) entered: obdkit_stn::error::Result<()>,
    /// The frame expected, and the frames heard in its response window (identifier
    /// and data) or the error of the exchange.
    pub(crate) exchanges: VecDeque<(Vec<u8>, Heard)>,
    pub(crate) closed: obdkit_stn::error::Result<()>,
}

impl RawScript {
    /// A session that is entered and left without trouble, with no exchange yet.
    pub(crate) fn entered() -> RawScript {
        RawScript {
            entered: Ok(()),
            exchanges: VecDeque::new(),
            closed: Ok(()),
        }
    }

    /// A session the driver does not enter.
    pub(crate) fn not_entered(error: obdkit_stn::Error) -> RawScript {
        RawScript {
            entered: Err(error),
            ..RawScript::entered()
        }
    }

    /// Expects `frame` next and answers with `answers`, pairs of a 29-bit identifier
    /// and data.
    pub(crate) fn on(mut self, frame: &[u8], answers: &[(u32, &[u8])]) -> RawScript {
        let answers = answers
            .iter()
            .map(|(id, data)| (*id, data.to_vec()))
            .collect();
        self.exchanges.push_back((frame.to_vec(), Ok(answers)));
        self
    }

    /// Expects `frame` next and fails the exchange with `error`.
    pub(crate) fn fails(mut self, frame: &[u8], error: obdkit_stn::Error) -> RawScript {
        self.exchanges.push_back((frame.to_vec(), Err(error)));
        self
    }

    /// Leaving the session ends in `error`.
    pub(crate) fn closing_fails(mut self, error: obdkit_stn::Error) -> RawScript {
        self.closed = Err(error);
        self
    }
}

/// The open session of a [`RawScript`].
struct ScriptedSession<'f> {
    exchanges: &'f mut VecDeque<(Vec<u8>, Heard)>,
    log: Log,
    sent: &'f mut Vec<(CanId, Vec<u8>)>,
    interrupted_after_frames: Option<(usize, Interrupt)>,
    interrupt_delay: Duration,
    frames: usize,
}

impl RawExchange for ScriptedSession<'_> {
    fn exchange(&mut self, id: CanId, data: &[u8]) -> obdkit_stn::error::Result<Vec<RawFrame>> {
        self.log
            .borrow_mut()
            .push(format!("raw frame {id} {data:02X?}"));
        self.sent.push((id, data.to_vec()));
        self.frames += 1;
        if let Some((after, interrupt)) = &self.interrupted_after_frames {
            if self.frames == *after {
                if self.interrupt_delay.is_zero() {
                    interrupt.raise();
                } else {
                    let (interrupt, delay) = (interrupt.clone(), self.interrupt_delay);
                    std::thread::spawn(move || {
                        std::thread::sleep(delay);
                        interrupt.raise();
                    });
                }
            }
        }
        let (expected, outcome) = self
            .exchanges
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected raw frame {data:02X?}"));
        assert_eq!(data, expected, "raw frame bytes");
        outcome.map(|frames| {
            frames
                .into_iter()
                .map(|(id, data)| RawFrame {
                    id: CanId::extended(id).expect("a 29-bit identifier"),
                    data,
                    at: Duration::from_millis(40),
                })
                .collect()
        })
    }
}

/// An adapter that expects an exact sequence of requests and plays back the answers
/// written for each. Any other request fails the test. Listens and raw sessions are
/// scripted the same way, each in its own queue.
pub(crate) struct Fake {
    steps: VecDeque<Step>,
    listens: VecDeque<obdkit_stn::error::Result<Capture>>,
    raw_sessions: VecDeque<RawScript>,
    /// The frames sent in raw sessions, with the identifier each went to.
    pub(crate) raw_sent: Vec<(CanId, Vec<u8>)>,
    /// Every sanction a raw session was asked for, as the driver's `Debug` prints it.
    pub(crate) sanctions: Vec<String>,
    /// Raised while the adapter listens, as a signal that arrives during a listen is.
    pub(crate) interrupted_while_listening: Option<Interrupt>,
    /// Raised when this many raw frames have been sent in a session.
    pub(crate) interrupted_after_frames: Option<(usize, Interrupt)>,
    /// How long after that frame it is raised: nothing, or a time that falls into the
    /// pause before the next frame.
    pub(crate) interrupt_delay: Duration,
    pub(crate) log: Log,
    /// The requests made, as sent.
    pub(crate) sent: Vec<(CanTarget, Vec<u8>)>,
    pub(crate) identity: obdkit_stn::error::Result<Identity>,
    pub(crate) protocol_failure: Option<obdkit_stn::Error>,
    /// Whether an answer has been played back that proves the framing, as
    /// `docs/driver.md` describes the proof ("The framing proof"): a positive response
    /// to the request's service that echoes its first parameter where it has one, or a
    /// negative response of three bytes that names the service.
    pub(crate) framing_proven: bool,
}

impl Fake {
    pub(crate) fn new() -> Fake {
        Fake {
            steps: VecDeque::new(),
            listens: VecDeque::new(),
            raw_sessions: VecDeque::new(),
            raw_sent: Vec::new(),
            sanctions: Vec::new(),
            interrupted_while_listening: None,
            interrupted_after_frames: None,
            interrupt_delay: Duration::ZERO,
            log: Log::default(),
            sent: Vec::new(),
            identity: Ok(Identity {
                device: "OBDLink EX r0.0.0".into(),
                firmware: "STN2232 v0.0.0 [2000.01.01]".into(),
                serial: "FAKE-0001".into(),
            }),
            protocol_failure: None,
            framing_proven: false,
        }
    }

    /// Expects `request` to `target` next and answers with `answers`, pairs of source
    /// identifier and message.
    pub(crate) fn on(
        mut self,
        target: CanTarget,
        request: &[u8],
        answers: &[(u32, &[u8])],
    ) -> Fake {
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
    ) -> Fake {
        self.steps.push_back(Step {
            target,
            request: request.to_vec(),
            outcome: Err(error),
        });
        self
    }

    /// The next listen ends with `outcome`.
    pub(crate) fn hears(mut self, outcome: obdkit_stn::error::Result<Capture>) -> Fake {
        self.listens.push_back(outcome);
        self
    }

    /// The next raw session goes as `script` says.
    pub(crate) fn raw(mut self, script: RawScript) -> Fake {
        self.raw_sessions.push_back(script);
        self
    }

    /// Fails the test if an expected request, listen or raw session was never made, or
    /// a frame expected in a raw session was never sent.
    pub(crate) fn finish(&self) {
        let left: Vec<&Vec<u8>> = self.steps.iter().map(|step| &step.request).collect();
        assert!(left.is_empty(), "requests never made: {left:02X?}");
        assert!(self.listens.is_empty(), "a listen was never made");
        assert!(
            self.raw_sessions.is_empty(),
            "a raw session was never asked for"
        );
    }

    fn note(&self, line: String) {
        self.log.borrow_mut().push(line);
    }
}

impl Transport for Fake {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        self.note(format!(
            "request {} {:02X?}",
            target.request_id(),
            request.bytes()
        ));
        self.sent.push((*target, request.bytes().to_vec()));
        let step = self
            .steps
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected request {:02X?}", request.bytes()));
        assert_eq!(request.bytes(), step.request, "request bytes");
        assert_eq!(*target, step.target, "target of {:02X?}", step.request);
        if let Ok(messages) = &step.outcome {
            let asked = request.bytes();
            self.framing_proven |= messages.iter().any(|message| match &message.data[..] {
                [0x7F, service, _] => *service == asked[0],
                [service, rest @ ..] => {
                    u16::from(*service) == u16::from(asked[0]) + 0x40
                        && (asked.len() < 2 || rest.first() == asked.get(1))
                }
                [] => false,
            });
        }
        step.outcome
    }
}

impl Device for Fake {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        self.note("identity".into());
        std::mem::replace(&mut self.identity, Err(obdkit_stn::Error::AdapterReset))
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        self.note("voltage".into());
        Ok(12.34)
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        self.note("protocol description".into());
        Ok("ISO 15765-4 (CAN 11/500)".into())
    }

    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()> {
        self.note(format!("select {protocol:?}"));
        self.framing_proven = false;
        match self.protocol_failure.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()> {
        self.note(format!("timeout {milliseconds}"));
        Ok(())
    }

    fn framing_proven_for(&self, _: &ReadRequest) -> bool {
        self.framing_proven
    }

    fn listen(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
    ) -> obdkit_stn::error::Result<Capture> {
        self.note(format!("listen {listen:?} {limits:?}"));
        // A listen makes the driver forget the proof (`docs/driver.md`, "The framing
        // proof").
        self.framing_proven = false;
        if let Some(interrupt) = &self.interrupted_while_listening {
            interrupt.raise();
        }
        self.listens
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected listen"))
    }

    fn raw_session(
        &mut self,
        sanction: RawSanction,
        limit: Duration,
        during: &mut dyn FnMut(&mut dyn RawExchange),
    ) -> RawEnd {
        let sanction = format!("{sanction:?}");
        self.note(format!("raw session for {limit:?} under {sanction}"));
        self.sanctions.push(sanction);
        self.framing_proven = false;
        let mut script = self
            .raw_sessions
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected raw session"));
        if let Err(error) = script.entered {
            return RawEnd::NotEntered(error);
        }
        during(&mut ScriptedSession {
            exchanges: &mut script.exchanges,
            log: Rc::clone(&self.log),
            sent: &mut self.raw_sent,
            interrupted_after_frames: self.interrupted_after_frames.clone(),
            interrupt_delay: self.interrupt_delay,
            frames: 0,
        });
        assert!(
            script.exchanges.is_empty(),
            "raw frames never sent: {:02X?}",
            script.exchanges
        );
        self.note("raw session closed".into());
        RawEnd::Closed(script.closed)
    }
}

/// A hand-written file: two control units that can be asked, one without a response
/// identifier, and values over every service a value can be read with.
pub(crate) const DEFINITIONS: &str = r#"{
  "format": "obdkit-definitions",
  "version": 1,
  "title": "Made-up vehicle",
  "sources": {
    "notes": { "name": "Made-up notes", "reference": "https://example.org/notes",
               "licence": "CC0-1.0", "retrieved": "2026-01-15" },
    "bench": { "name": "Made-up bench readings", "reference": "local/captures",
               "licence": "MIT", "retrieved": "2026-02-01" }
  },
  "control_units": [
    { "id": "battery", "name": "Battery management", "protocol": "iso15765-can-11bit",
      "bit_rate": 500000, "request_id": "7E5", "response_id": "7ED",
      "provenance": { "source": "bench", "verification": "observed-on-vehicle" } },
    { "id": "engine", "name": "Engine", "protocol": "iso15765-can-11bit",
      "bit_rate": null, "request_id": "7E0", "response_id": "7E8",
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "charger", "name": "On-board charger", "protocol": "iso15765-can-11bit",
      "bit_rate": null, "request_id": "744", "response_id": null,
      "provenance": { "source": "notes", "verification": "unverified" } }
  ],
  "values": [
    { "id": "PACK_VOLTAGE", "name": "Battery pack voltage", "control_unit": "battery",
      "request": { "service": "22", "identifier": "1E3B" },
      "bits": { "offset": 0, "length": 16 },
      "interpretation": { "kind": "scaled", "div": 4, "unit": "volts", "min": 0, "max": 500 },
      "provenance": { "source": "bench", "verification": "observed-on-vehicle" } },
    { "id": "PACK_STATE", "name": "Battery pack state", "control_unit": "battery",
      "request": { "service": "22", "identifier": "1E3B" },
      "bits": { "offset": 16, "length": 8 },
      "interpretation": { "kind": "enumeration", "labels": {
        "0": { "label": "IDLE" }, "1": { "label": "CHARGING" } } },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "PACK_CURRENT", "name": "Battery pack current", "control_unit": "battery",
      "request": { "service": "22", "identifier": "1E3D" },
      "model_years": { "from": 2017 },
      "bits": { "offset": 0, "length": 16, "signed": true },
      "interpretation": { "kind": "scaled", "div": 10, "unit": "amps",
                          "not_available_at_or_above": 3276.7 },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "ENGINE_SPEED", "name": "Engine speed", "control_unit": "engine",
      "request": { "service": "01", "identifier": "0C" },
      "bits": { "offset": 0, "length": 16 },
      "interpretation": { "kind": "scaled", "div": 4, "unit": "rpm" },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "INFO_COUNT", "name": "Number of items", "control_unit": "engine",
      "request": { "service": "09", "identifier": "04" },
      "bits": { "offset": 0, "length": 8 },
      "interpretation": { "kind": "scaled", "unit": "items" },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "OIL_LEVEL", "name": "Oil level", "control_unit": "engine",
      "request": { "service": "21", "identifier": "04" },
      "bits": { "offset": 0, "length": 8 },
      "interpretation": { "kind": "scaled", "unit": "mm" },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "VARIANT", "name": "Variant", "control_unit": "engine",
      "request": { "service": "1A", "identifier": "9B" },
      "bits": { "offset": 0, "length": 8 },
      "interpretation": { "kind": "scaled", "unit": "number" },
      "provenance": { "source": "notes", "verification": "unverified" } },
    { "id": "CHARGE_STATE", "name": "Charging state", "control_unit": "charger",
      "request": { "service": "21", "identifier": "04" },
      "bits": { "offset": 0, "length": 8 },
      "interpretation": { "kind": "scaled", "unit": "number" },
      "provenance": { "source": "notes", "verification": "unverified" } }
  ]
}"#;
