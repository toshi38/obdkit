//! Typed operations on an adapter.

use crate::channel::{Channel, Patience};
use crate::error::{Error, Fault, Result};
use crate::isotp::{reassemble, CanFrame, IdBits, Message};
use crate::link::Link;
#[cfg(feature = "serial")]
use crate::link::SerialLink;
use crate::request::ReadRequest;
use std::fmt;
use std::time::Duration;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Slack added to the longest silence the adapter is expected to keep during a request.
const REQUEST_SLACK: Duration = Duration::from_secs(2);
/// How long the adapter is allowed to stay silent while it waits on a control unit that
/// has answered "response pending" (`7F xx 78`). ISO 14229-2 gives a control unit 5000 ms
/// (P2* server) for what follows such an answer.
const PENDING_ALLOWANCE: Duration = Duration::from_secs(5);
/// The longest a request is waited for in all, however much keeps arriving. The silence
/// allowed is waited out even when it is longer than this, which it is for a response
/// timeout above 58 seconds.
const REQUEST_LIMIT: Duration = Duration::from_secs(60);
/// The adapter's power-on response timeout in milliseconds.
const DEFAULT_RESPONSE_TIMEOUT_MS: u16 = 102;
/// How many times a target setup is started before giving up on an adapter that keeps
/// needing to be resynchronised.
const SETUP_ATTEMPTS: usize = 3;
/// 11-bit diagnostic identifiers lie in this range.
const DIAGNOSTIC_IDS: std::ops::RangeInclusive<u32> = 0x700..=0x7FF;
const OBD_FUNCTIONAL_REQUEST: u32 = 0x7DF;
/// The identifiers ISO 15765-4 gives to physical requests to the eight legislated OBD
/// control units. Each one is answered on the identifier `OBD_PAIR_OFFSET` above it.
const OBD_REQUESTS: std::ops::RangeInclusive<u32> = 0x7E0..=0x7E7;
const OBD_RESPONSES: std::ops::RangeInclusive<u32> = 0x7E8..=0x7EF;
const OBD_PAIR_OFFSET: u32 = 8;
/// The tester's address in ISO 15765-4 normal fixed addressing. Every 29-bit request is
/// sent from it and every 29-bit answer is addressed to it.
const TESTER_ADDRESS: u32 = 0xF1;
/// The address that stands for every emissions-related control unit.
const OBD_FUNCTIONAL_ADDRESS: u32 = 0x33;
/// The J1939 address that every node listens on, and the one that means "no address".
/// 29-bit diagnostic identifiers share the J1939 identifier layout.
const J1939_GLOBAL_ADDRESS: u32 = 0xFF;
const J1939_NULL_ADDRESS: u32 = 0xFE;
/// A 29-bit physical request to the control unit at address 00: priority 6, physical
/// addressing (DA), from the tester. The target address goes in the third byte.
const PHYSICAL_REQUEST_29BIT: u32 = 0x18DA_00F1;
/// A 29-bit answer from the control unit at address 00 to the tester. The answering
/// address goes in the last byte.
const PHYSICAL_RESPONSE_29BIT: u32 = 0x18DA_F100;
const PHYSICAL_RESPONSE_29BIT_MASK: u32 = 0x1FFF_FF00;
const OBD_FUNCTIONAL_REQUEST_29BIT: u32 = 0x18DB_33F1;

/// A CAN identifier, 11 or 29 bits long.
///
/// An 11-bit identifier and a 29-bit identifier with the same value are different
/// identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CanId {
    raw: u32,
    bits: IdBits,
}

impl CanId {
    /// An 11-bit identifier. `None` if `id` is above 7FF.
    pub fn new(id: u32) -> Option<CanId> {
        (id <= 0x7FF).then_some(CanId {
            raw: id,
            bits: IdBits::Eleven,
        })
    }

    /// A 29-bit identifier. `None` if `id` is above 1FFFFFFF.
    pub fn extended(id: u32) -> Option<CanId> {
        (id <= 0x1FFF_FFFF).then_some(CanId {
            raw: id,
            bits: IdBits::TwentyNine,
        })
    }

    /// The identifier value.
    pub fn raw(self) -> u32 {
        self.raw
    }

    /// How long the identifier is.
    pub fn bits(self) -> IdBits {
        self.bits
    }
}

/// Three hex digits for an 11-bit identifier, eight for a 29-bit one.
impl fmt::Display for CanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.bits {
            IdBits::Eleven => write!(f, "{:03X}", self.raw),
            IdBits::TwentyNine => write!(f, "{:08X}", self.raw),
        }
    }
}

/// Which identifiers may answer a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Responders {
    /// Exactly one control unit, answering on this identifier.
    One(CanId),
    /// The legislated OBD response identifiers, 7E8 to 7EF.
    ObdFunctional,
    /// The legislated 29-bit OBD response identifiers, 18DAF100 to 18DAF1FF.
    ObdFunctional29Bit,
}

impl Responders {
    /// Whether an answer from `id` belongs to this set. An identifier of another length
    /// never does, whatever its value.
    pub fn accepts(self, id: CanId) -> bool {
        match self {
            Responders::One(response) => response == id,
            Responders::ObdFunctional => {
                id.bits() == IdBits::Eleven && OBD_RESPONSES.contains(&id.raw())
            }
            Responders::ObdFunctional29Bit => {
                id.bits() == IdBits::TwentyNine
                    && id.raw() & PHYSICAL_RESPONSE_29BIT_MASK == PHYSICAL_RESPONSE_29BIT
            }
        }
    }
}

/// Where a request goes and where its answers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanTarget {
    request: CanId,
    responders: Responders,
}

impl CanTarget {
    /// One control unit: requests on `request`, answers on `response`.
    ///
    /// With 11-bit identifiers, both must be diagnostic identifiers (700 to 7FF) and
    /// differ. The functional address 7DF is refused here; use
    /// [`CanTarget::obd_functional`]. The sixteen identifiers ISO 15765-4 reserves for the
    /// legislated OBD control units are only accepted in the role and the pair the standard
    /// gives them: 7E0 to 7E7 as a request identifier, each answered on the identifier 8
    /// above it and no other, and 7E8 to 7EF as the response identifier of that pair. So
    /// 7E8 to 7EF, which control units transmit on, are never a request identifier, and a
    /// call with the two arguments swapped is refused. The rest of the range is
    /// manufacturer specific and any two different identifiers in it are accepted.
    ///
    /// With 29-bit identifiers, the pair must follow ISO 15765-4 normal fixed addressing
    /// with the tester at address F1: the request is `18DA tt F1` and the response is
    /// `18DA F1 tt` for the same control unit address `tt`. Four addresses are not one
    /// control unit and are refused: F1 (the tester), 33 (the functional address), FF (the
    /// J1939 global address) and FE (the J1939 null address). So is any other 29-bit
    /// identifier. For the functional address use [`CanTarget::obd_functional_29bit`].
    ///
    /// Two identifiers of different lengths are refused.
    pub fn physical(request: CanId, response: CanId) -> Result<CanTarget> {
        match (request.bits(), response.bits()) {
            (IdBits::Eleven, IdBits::Eleven) => {}
            (IdBits::TwentyNine, IdBits::TwentyNine) => {
                return Self::physical_29bit(request, response)
            }
            _ => {
                return Err(Error::RequestRefused(format!(
                    "{request} and {response} are identifiers of different lengths"
                )))
            }
        }
        for id in [request, response] {
            if !DIAGNOSTIC_IDS.contains(&id.raw()) {
                return Err(Error::RequestRefused(format!(
                    "{id} is outside the diagnostic identifier range 700 to 7FF"
                )));
            }
        }
        if request.raw() == OBD_FUNCTIONAL_REQUEST || response.raw() == OBD_FUNCTIONAL_REQUEST {
            return Err(Error::RequestRefused(
                "7DF is the functional address, not one control unit".into(),
            ));
        }
        if request == response {
            return Err(Error::RequestRefused(
                "request and response identifiers are the same".into(),
            ));
        }
        if OBD_RESPONSES.contains(&request.raw()) {
            return Err(Error::RequestRefused(format!(
                "{request} is an OBD response identifier (7E8 to 7EF): control units \
                 transmit on it, a tester does not"
            )));
        }
        if OBD_REQUESTS.contains(&response.raw()) {
            return Err(Error::RequestRefused(format!(
                "{response} is an OBD request identifier (7E0 to 7E7), which no control \
                 unit answers on"
            )));
        }
        if OBD_REQUESTS.contains(&request.raw())
            && response.raw() != request.raw() + OBD_PAIR_OFFSET
        {
            return Err(Error::RequestRefused(format!(
                "answers to {request} come from {:03X}, not {response}",
                request.raw() + OBD_PAIR_OFFSET
            )));
        }
        if OBD_RESPONSES.contains(&response.raw())
            && request.raw() != response.raw() - OBD_PAIR_OFFSET
        {
            return Err(Error::RequestRefused(format!(
                "{response} answers requests on {:03X}, not {request}",
                response.raw() - OBD_PAIR_OFFSET
            )));
        }
        Ok(CanTarget {
            request,
            responders: Responders::One(response),
        })
    }

    fn physical_29bit(request: CanId, response: CanId) -> Result<CanTarget> {
        let address = (request.raw() >> 8) & 0xFF;
        if request.raw() != PHYSICAL_REQUEST_29BIT | address << 8 {
            return Err(Error::RequestRefused(format!(
                "{request} is not a physical diagnostic request from the tester (18DA tt F1)"
            )));
        }
        if address == TESTER_ADDRESS {
            return Err(Error::RequestRefused(
                "F1 is the tester's own address, not a control unit".into(),
            ));
        }
        if address == OBD_FUNCTIONAL_ADDRESS {
            return Err(Error::RequestRefused(
                "33 is the functional address, not one control unit".into(),
            ));
        }
        if address == J1939_GLOBAL_ADDRESS || address == J1939_NULL_ADDRESS {
            return Err(Error::RequestRefused(format!(
                "{address:02X} is a J1939 global or null address, not one control unit"
            )));
        }
        if response.raw() != PHYSICAL_RESPONSE_29BIT | address {
            return Err(Error::RequestRefused(format!(
                "answers to {request} come from 18DAF1{address:02X}, not {response}"
            )));
        }
        Ok(CanTarget {
            request,
            responders: Responders::One(response),
        })
    }

    /// The legislated OBD functional address: request 7DF, answers from 7E8 to 7EF.
    pub fn obd_functional() -> CanTarget {
        CanTarget {
            request: CanId {
                raw: OBD_FUNCTIONAL_REQUEST,
                bits: IdBits::Eleven,
            },
            responders: Responders::ObdFunctional,
        }
    }

    /// The legislated OBD functional address with 29-bit identifiers: request 18DB33F1,
    /// answers from 18DAF100 to 18DAF1FF.
    pub fn obd_functional_29bit() -> CanTarget {
        CanTarget {
            request: CanId {
                raw: OBD_FUNCTIONAL_REQUEST_29BIT,
                bits: IdBits::TwentyNine,
            },
            responders: Responders::ObdFunctional29Bit,
        }
    }

    /// How long the target's identifiers are. A request is only sent on a protocol with
    /// identifiers of the same length.
    pub fn id_bits(&self) -> IdBits {
        self.request.bits()
    }

    /// The identifier requests are sent on.
    pub fn request_id(&self) -> CanId {
        self.request
    }

    /// The identifiers answers are accepted from.
    pub fn responders(&self) -> Responders {
        self.responders
    }
}

/// An ISO 15765 protocol preset: which transceiver, bit rate and identifier length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// High speed CAN (OBD pins 6 and 14) at 500 kbps, 11-bit identifiers.
    HsCan500Kbps,
    /// High speed CAN at 250 kbps, 11-bit identifiers.
    HsCan250Kbps,
    /// Medium speed CAN (OBD pins 3 and 11) at 125 kbps, 11-bit identifiers.
    MsCan125Kbps,
    /// High speed CAN at 500 kbps, 29-bit identifiers.
    HsCan500Kbps29Bit,
    /// High speed CAN at 250 kbps, 29-bit identifiers.
    HsCan250Kbps29Bit,
}

impl Protocol {
    /// The preset number taken by the adapter's `STP` command.
    pub fn preset(self) -> u8 {
        match self {
            Protocol::HsCan500Kbps => 33,
            Protocol::HsCan250Kbps => 35,
            Protocol::MsCan125Kbps => 53,
            Protocol::HsCan500Kbps29Bit => 34,
            Protocol::HsCan250Kbps29Bit => 36,
        }
    }

    /// How long the identifiers are on this protocol.
    pub fn id_bits(self) -> IdBits {
        match self {
            Protocol::HsCan500Kbps | Protocol::HsCan250Kbps | Protocol::MsCan125Kbps => {
                IdBits::Eleven
            }
            Protocol::HsCan500Kbps29Bit | Protocol::HsCan250Kbps29Bit => IdBits::TwentyNine,
        }
    }
}

/// Whether the adapter has to show, directly before each request, that it has not
/// restarted since it was set up.
///
/// A restarted adapter is back on its defaults: it would broadcast a request on the
/// functional address instead of sending it to its target. The check is the target's
/// transmit identifier sent once more (`ATSH`), as the last command before the request.
/// Initialisation turned echo off and a restart turns it back on, so a reply that is `OK`
/// and not echoed shows that the adapter had not restarted when it read the command, and
/// leaves it transmitting on the target's identifier whatever went before. Any other reply
/// and the request is not sent.
///
/// The check cannot see a restart that happens after its reply and before the adapter
/// acts on the request. See "The restart check" in `docs/driver.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RestartCheck {
    /// The check is made before every request. This is what an [`Adapter`] starts with.
    #[default]
    BeforeEachRequest,
    /// No check. A request written to an adapter that restarted without the driver seeing
    /// it is broadcast on the functional address before the echo in its reply gives the
    /// restart away. Every request this crate can send is a read-only one, which is what
    /// makes this a choice at all.
    Off,
}

/// What the adapter says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Hardware name and revision, for example `OBDLink EX r2.7.1`.
    pub device: String,
    /// Firmware name, version and date, for example `STN2232 v5.13.1 [2026.07.08]`.
    pub firmware: String,
    /// Serial number.
    pub serial: String,
}

/// An initialised adapter.
pub struct Adapter {
    channel: Channel,
    /// False after the adapter restarted, until it has been initialised again.
    ready: bool,
    protocol: Option<Protocol>,
    /// The target the adapter is set up for, and how many resynchronisations the channel
    /// had seen when that setup was completed. The setup is trusted only while that count
    /// is unchanged.
    configured: Option<(CanTarget, u64)>,
    response_timeout_ms: u16,
    host_timing: HostTiming,
    restart_check: RestartCheck,
}

/// How long the host waits on the adapter during a request.
#[derive(Debug, Clone, Copy)]
struct HostTiming {
    pending_allowance: Duration,
    slack: Duration,
    limit: Duration,
}

impl Default for HostTiming {
    fn default() -> Self {
        HostTiming {
            pending_allowance: PENDING_ALLOWANCE,
            slack: REQUEST_SLACK,
            limit: REQUEST_LIMIT,
        }
    }
}

impl HostTiming {
    /// How long the adapter is waited for while it runs a request, given its response
    /// timeout.
    ///
    /// The adapter is silent for at most its response timeout before the first frame and
    /// between frames. After a "response pending" answer it may wait longer for the next
    /// frame (its handling of `7F xx 78` is a programmable option), so the silence allowed
    /// also covers the time a control unit has for the answer that follows. Every byte the
    /// adapter prints starts the silence again. The limit bounds the whole wait, but never
    /// below the silence allowed.
    fn patience(self, response_timeout: Duration) -> Patience {
        let silence = response_timeout.max(self.pending_allowance) + self.slack;
        Patience {
            silence,
            limit: self.limit.max(silence),
        }
    }
}

impl Adapter {
    /// Opens the serial port at `path`, at the baud rate the adapter is set to (115200
    /// unless it has been changed), and initialises the adapter. See
    /// [`Adapter::reinitialise`].
    #[cfg(feature = "serial")]
    pub fn open(path: &str, baud: u32) -> Result<Self> {
        Self::with_link(Box::new(SerialLink::open(path, baud)?))
    }

    /// Takes over the adapter on `link` and initialises it.
    pub(crate) fn with_link(link: Box<dyn Link>) -> Result<Self> {
        let mut adapter = Adapter {
            channel: Channel::new(link),
            ready: false,
            protocol: None,
            configured: None,
            response_timeout_ms: DEFAULT_RESPONSE_TIMEOUT_MS,
            host_timing: HostTiming::default(),
            restart_check: RestartCheck::default(),
        };
        adapter.reinitialise()?;
        Ok(adapter)
    }

    /// Resets the adapter's settings and sets every one this driver depends on: echo off, no
    /// line feeds, no spaces, headers on, the length digit on, CAN formatting, flow control
    /// and adaptive timing on. Fails if the device is not an STN adapter.
    ///
    /// The selected protocol is forgotten: call [`Adapter::set_protocol`] again. The choice
    /// made with [`Adapter::set_restart_check`] is kept: it is a setting of the driver, not
    /// of the adapter.
    pub fn reinitialise(&mut self) -> Result<()> {
        self.ready = false;
        self.protocol = None;
        self.configured = None;
        self.response_timeout_ms = DEFAULT_RESPONSE_TIMEOUT_MS;
        self.channel.begin_initialisation()?;
        let banner = self.send("ATWS")?;
        if !banner.iter().any(|line| line.contains("ELM327")) {
            return Err(unexpected("ATWS", &banner));
        }
        for command in [
            "ATE0", "ATL0", "ATS0", "ATH1", "ATD1", "ATCAF1", "ATCFC1", "ATAT1",
        ] {
            let reply = self.send(command)?;
            if reply != ["OK"] {
                return Err(unexpected(command, &reply));
            }
            if command == "ATE0" {
                // A restart is recognised by echo coming back on. That only works if echo
                // is on after a reset, which a programmable parameter can change.
                if !self.channel.last_reply_was_echoed() {
                    return Err(Error::UnexpectedReply {
                        command: "ATE0".into(),
                        reply: "not echoed after a reset: this adapter's echo default is off, \
                                so a restart could not be detected"
                            .into(),
                    });
                }
                self.channel.echo_is_off();
            }
        }
        let firmware = self.send("STI")?;
        if firmware.len() != 1 || !firmware[0].starts_with("STN") {
            return Err(unexpected("STI", &firmware));
        }
        self.ready = true;
        Ok(())
    }

    /// Reads the adapter's hardware, firmware and serial number.
    pub fn identity(&mut self) -> Result<Identity> {
        Ok(Identity {
            device: self.line("STDI")?,
            firmware: self.line("STIX")?,
            serial: self.line("STSN")?,
        })
    }

    /// The voltage at the OBD connector's battery pin, in volts.
    pub fn voltage(&mut self) -> Result<f32> {
        let reply = self.line("ATRV")?;
        match reply.strip_suffix('V').map(str::parse::<f32>) {
            Some(Ok(volts)) if volts.is_finite() => Ok(volts),
            _ => {
                self.configured = None;
                Err(unexpected("ATRV", &[reply]))
            }
        }
    }

    /// Selects a protocol preset. The channel is opened by the first request.
    pub fn set_protocol(&mut self, protocol: Protocol) -> Result<()> {
        self.protocol = None;
        self.configured = None;
        self.expect_ok(&format!("STP {}", protocol.preset()))?;
        self.protocol = Some(protocol);
        Ok(())
    }

    /// The adapter's description of the selected protocol.
    pub fn protocol_description(&mut self) -> Result<String> {
        self.line("STPRS")
    }

    /// Sets how long the adapter waits for answers to a request, in milliseconds.
    /// Zero, which the adapter takes as "wait forever", is refused.
    ///
    /// The adapter always waits this long for the first frame. How long it waits for each
    /// frame after that depends on [`Adapter::set_adaptive_timing`].
    ///
    /// If the adapter does not answer `OK`, which value it is using is not known. The
    /// host then waits as for the longer of the two, and the target is set up afresh on
    /// the next request.
    pub fn set_response_timeout(&mut self, milliseconds: u16) -> Result<()> {
        if milliseconds == 0 {
            return Err(Error::InvalidCommand(
                "a response timeout of 0 means wait forever".into(),
            ));
        }
        // Until the adapter has said OK it may be using either value: allow for the longer.
        self.response_timeout_ms = self.response_timeout_ms.max(milliseconds);
        self.expect_ok(&format!("STPTO {milliseconds}"))?;
        self.response_timeout_ms = milliseconds;
        Ok(())
    }

    /// Turns the adapter's adaptive timing on (its normal mode, which initialisation
    /// selects) or off.
    ///
    /// With it on, the adapter decides from the answers it has measured how long to wait
    /// for another frame once one has arrived. With it off, the manual calls the timeout
    /// fixed, which is read here as the full response timeout after every frame. If that
    /// reading is right, off together with a response timeout longer than a control unit
    /// takes keeps the adapter listening after a "response pending" answer. The manual
    /// does not say so itself, and it has not been tried on a bus.
    ///
    /// After a call that failed, which mode the adapter is in is not known. The target is
    /// set up afresh on the next request, and the wait for a request does not depend on
    /// the mode.
    pub fn set_adaptive_timing(&mut self, on: bool) -> Result<()> {
        self.expect_ok(if on { "ATAT1" } else { "ATAT0" })
    }

    /// Closes the protocol, releasing the bus. The next request opens it again.
    pub fn close_protocol(&mut self) -> Result<()> {
        self.configured = None;
        self.expect_ok("STPC")
    }

    /// Chooses whether every request is preceded by the check for an adapter restart
    /// described at [`RestartCheck`]. Nothing is sent to the adapter by this call.
    ///
    /// The check costs one more exchange with the adapter per request. Turning it off
    /// accepts that a request can be broadcast on the functional address after a restart
    /// the driver did not see. That is tolerable only because every request is read-only:
    /// this setting must not be what decides for anything that changes a vehicle.
    pub fn set_restart_check(&mut self, check: RestartCheck) {
        self.restart_check = check;
    }

    /// Whether requests are preceded by the check for an adapter restart.
    pub fn restart_check(&self) -> RestartCheck {
        self.restart_check
    }

    /// Sends a read-only diagnostic request and returns every complete message the
    /// adapter received before it stopped listening, in the order they were completed.
    ///
    /// No answer at all is `Ok` with an empty list, and only a reply that is exactly the
    /// adapter's `NO DATA` message counts as that. Anything else that is not a set of
    /// complete messages from the target is an error: a fault reported by the adapter, a
    /// reply with nothing in it, `NO DATA` next to anything else, a line that is not a
    /// frame, a frame whose length digit does not match its data bytes, a frame from an
    /// identifier outside the target, a flow control frame, or frames that do not form
    /// complete messages. A list of messages is never empty unless the adapter said
    /// `NO DATA`. After any error the target is set up afresh on the next request.
    ///
    /// A target whose identifiers are not as long as the selected protocol's is refused
    /// before anything is sent.
    ///
    /// Unless it has been turned off with [`Adapter::set_restart_check`], the last command
    /// before the request is a check that the adapter has not restarted (see
    /// [`RestartCheck`]). If the adapter fails it, the request is not sent: the error is
    /// [`Error::AdapterReset`] when the reply shows a restart, and otherwise the error for
    /// the reply that came.
    ///
    /// The messages are not interpreted. A control unit that needs more time answers
    /// "response pending" (`7F`, the service, `78`), possibly several times, and sends its
    /// answer later. Each of those is returned as a message of its own. If the adapter
    /// stopped listening before the answer came, the pending messages are all there is: a
    /// list whose last message from a control unit is a pending one means that unit's
    /// answer is still outstanding.
    ///
    /// A returned message is not proven to answer this request. An answer that comes after
    /// the adapter stopped listening is not kept, but if it arrives while any later request
    /// is being listened to, and that request's target accepts the identifier it comes
    /// from, it is returned with that request's messages. That includes a different target
    /// with the same response identifier, and the functional targets, 11-bit and 29-bit,
    /// when the identifier lies in their response range. A caller has to match each
    /// message to what it asked by its content.
    ///
    /// The wait for the adapter ends with [`Error::Timeout`] when the adapter has printed
    /// nothing for the response timeout or five seconds, whichever is longer, plus two
    /// seconds. Every byte received starts that silence again. The whole wait ends after a
    /// minute, or after that silence if it is longer than a minute, which it is for a
    /// response timeout above 58 seconds.
    pub fn can_request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> Result<Vec<Message>> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let Some(protocol) = self.protocol else {
            return Err(Error::RequestRefused("no protocol selected".into()));
        };
        if target.id_bits() != protocol.id_bits() {
            return Err(Error::RequestRefused(format!(
                "the target {} has {} identifiers and the selected protocol has {}",
                target.request,
                target.id_bits(),
                protocol.id_bits()
            )));
        }
        let result = self.exchange_request(target, request);
        if result.is_err() {
            self.configured = None;
        }
        result
    }

    fn exchange_request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> Result<Vec<Message>> {
        self.prepare()?;
        // A resynchronisation, here or during any earlier command, means the adapter may not
        // be set up as it was left. The setup must also complete without one, and so must
        // the restart check that follows it.
        let mut attempts = 0;
        while !self.is_set_up_for(target) || !self.passes_restart_check(target)? {
            self.configured = None;
            if attempts == SETUP_ATTEMPTS {
                return Err(Error::UnexpectedReply {
                    command: format!("setup for {}", target.request),
                    reply: "the adapter would not stay idle while being set up".into(),
                });
            }
            attempts += 1;
            let before = self.channel.resynchronisations();
            self.configure(target)?;
            if self.channel.resynchronisations() == before {
                self.configured = Some((*target, before));
            }
        }

        let command: String = request
            .bytes()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        let sent = self
            .channel
            .command_if_idle(&command, self.request_patience());
        let lines = self.note_restart(sent)?;

        // The adapter prints `NO DATA` when nothing answered. A reply with nothing in it
        // says nothing of the kind: it is what a prompt that belongs elsewhere looks like.
        if lines.is_empty() {
            return Err(Error::UnexpectedReply {
                command,
                reply: "nothing before the prompt".into(),
            });
        }
        // What the adapter itself says went wrong comes before anything read from the
        // other lines, wherever in the reply it stands.
        let fault_in = |line: &String| {
            Fault::from_line(line)
                .or_else(|| Fault::from_line_suffix(line))
                .filter(|fault| *fault != Fault::NoData)
        };
        if lines.iter().any(|line| line.starts_with("SEARCHING")) {
            // The adapter is hunting for a protocol, so it is not set up as this driver
            // left it.
            self.ready = false;
            return Err(Error::AdapterReset);
        }
        if let Some(fault) = lines.iter().find_map(fault_in) {
            return Err(self.fault(&command, fault));
        }
        let mut no_data = false;
        let mut frames = Vec::new();
        for line in &lines {
            match Fault::from_line(line) {
                Some(_) => no_data = true,
                None => {
                    let frame = CanFrame::parse_line(line, target.id_bits())?;
                    let sender = match frame.bits {
                        IdBits::Eleven => CanId::new(frame.id),
                        IdBits::TwentyNine => CanId::extended(frame.id),
                    };
                    if !sender.is_some_and(|id| target.responders.accepts(id)) {
                        return Err(Error::UnexpectedReply {
                            command,
                            reply: format!(
                                "frame from {}, which is not part of the target",
                                frame.bits.format_id(frame.id)
                            ),
                        });
                    }
                    frames.push(frame);
                }
            }
        }
        if no_data {
            // Nothing answered only if `NO DATA` is all the adapter printed.
            return if lines.len() == 1 {
                Ok(Vec::new())
            } else {
                Err(unexpected(&command, &lines))
            };
        }
        reassemble(&frames)
    }

    /// Whether the adapter was set up for `target` and has not had to be resynchronised
    /// since.
    fn is_set_up_for(&self, target: &CanTarget) -> bool {
        self.configured == Some((*target, self.channel.resynchronisations()))
    }

    /// Makes the restart check, if it is on: sends the target's transmit identifier again
    /// and requires `OK`. An echoed reply is a restart, which the channel reports. Returns
    /// whether the setup can still be relied on, which it cannot if the adapter had to be
    /// resynchronised on the way.
    ///
    /// This is the last command before the request. Nothing may be sent between the two.
    fn passes_restart_check(&mut self, target: &CanTarget) -> Result<bool> {
        if self.restart_check == RestartCheck::Off {
            return Ok(true);
        }
        self.expect_ok(&format!("ATSH {}", target.request))?;
        Ok(self.is_set_up_for(target))
    }

    fn request_patience(&self) -> Patience {
        self.host_timing
            .patience(Duration::from_millis(u64::from(self.response_timeout_ms)))
    }

    /// Shortens the host's waits so that tests of them do not take seconds.
    #[cfg(test)]
    pub(crate) fn set_host_timing(
        &mut self,
        pending_allowance: Duration,
        slack: Duration,
        limit: Duration,
    ) {
        self.host_timing = HostTiming {
            pending_allowance,
            slack,
            limit,
        };
    }

    /// Points the adapter at a target: transmit identifier, normal addressing, which frames
    /// to accept, and which identifier to send flow control frames on.
    fn configure(&mut self, target: &CanTarget) -> Result<()> {
        let request = target.request;
        self.expect_ok(&format!("ATSH {request}"))?;
        self.expect_ok("STCAF 0")?;
        self.expect_ok("STFAC")?;
        self.expect_ok("STCFCPC")?;
        match target.responders {
            Responders::One(response) => {
                let mask = match response.bits() {
                    IdBits::Eleven => "7FF",
                    IdBits::TwentyNine => "1FFFFFFF",
                };
                self.expect_ok(&format!("STFFCA {response}, {mask}"))?;
                self.expect_ok(&format!("STCFCPA {request}, {response}"))?;
            }
            Responders::ObdFunctional => {
                // With no address pairs set, the adapter sends each flow control frame on
                // the answering identifier minus 8: 7E0 to 7E7 for these answers.
                self.expect_ok("STFFCA 7E8, 7F8")?;
            }
            Responders::ObdFunctional29Bit => {
                // With no address pairs set, the adapter sends each flow control frame on
                // the answering identifier with its last two bytes swapped: 18DA tt F1
                // for an answer from 18DA F1 tt.
                self.expect_ok("STFFCA 18DAF100, 1FFFFF00")?;
            }
        }
        Ok(())
    }

    /// Sends a command, noting an adapter restart.
    fn exchange(&mut self, command: &str, timeout: Duration) -> Result<Vec<String>> {
        let sent = self.channel.command(command, timeout);
        self.note_restart(sent)
    }

    fn prepare(&mut self) -> Result<bool> {
        let prepared = self.channel.prepare();
        self.note_restart(prepared)
    }

    fn note_restart<T>(&mut self, result: Result<T>) -> Result<T> {
        if matches!(result, Err(Error::AdapterReset)) {
            self.ready = false;
        }
        result
    }

    /// Turns a fault message into an error, noting an adapter restart.
    fn fault(&mut self, command: &str, fault: Fault) -> Error {
        if fault == Fault::LowVoltageReset {
            self.ready = false;
            return Error::AdapterReset;
        }
        Error::Fault {
            command: command.into(),
            fault,
        }
    }

    /// Sends a setup command during initialisation, when a restart banner is expected.
    fn send(&mut self, command: &str) -> Result<Vec<String>> {
        let lines = self.channel.command(command, COMMAND_TIMEOUT)?;
        match lines.iter().find_map(|line| Fault::from_line(line)) {
            Some(fault) => Err(Error::Fault {
                command: command.into(),
                fault,
            }),
            None => Ok(lines),
        }
    }

    fn line(&mut self, command: &str) -> Result<String> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let result = self.single_line(command);
        if result.is_err() {
            // Whatever went wrong, do not trust the target setup to still be in place.
            self.configured = None;
        }
        result
    }

    fn single_line(&mut self, command: &str) -> Result<String> {
        let mut lines = self.exchange(command, COMMAND_TIMEOUT)?;
        if let Some(fault) = lines.iter().find_map(|line| Fault::from_line(line)) {
            return Err(self.fault(command, fault));
        }
        if lines.len() == 1 {
            Ok(lines.remove(0))
        } else {
            Err(unexpected(command, &lines))
        }
    }

    fn expect_ok(&mut self, command: &str) -> Result<()> {
        let reply = self.line(command)?;
        if reply == "OK" {
            Ok(())
        } else {
            // An answer that is not the one expected may belong to something else: do not
            // trust the target setup to still be in place.
            self.configured = None;
            Err(unexpected(command, &[reply]))
        }
    }
}

fn unexpected(command: &str, lines: &[String]) -> Error {
    Error::UnexpectedReply {
        command: command.into(),
        reply: lines.join(" | "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_ids_are_range_checked_and_printed_as_three_digits() {
        assert_eq!(CanId::new(0x7FF).unwrap().raw(), 0x7FF);
        assert!(CanId::new(0x800).is_none());
        assert_eq!(CanId::new(0x7E0).unwrap().to_string(), "7E0");
        assert_eq!(CanId::new(0x10).unwrap().to_string(), "010");
    }

    #[test]
    fn physical_targets_must_be_two_different_diagnostic_identifiers() {
        let id = |raw| CanId::new(raw).unwrap();
        let target = CanTarget::physical(id(0x7E0), id(0x7E8)).unwrap();
        assert_eq!(target.request_id(), id(0x7E0));
        assert_eq!(target.responders(), Responders::One(id(0x7E8)));
        assert!(CanTarget::physical(id(0x700), id(0x7FF)).is_ok());
        for (request, response) in [
            (0x6FF, 0x7E8),
            (0x7E0, 0x6FF),
            (0x0C0, 0x0C8),
            (0x7E0, 0x7E0),
            (0x7DF, 0x7E8),
            (0x7E0, 0x7DF),
            // The two arguments swapped: the adapter would transmit on 7E8.
            (0x7E8, 0x7E0),
            (0x7EF, 0x7E7),
            // An OBD response identifier as the request identifier, whatever answers.
            (0x7E8, 0x7E9),
            (0x7E8, 0x700),
            (0x7EF, 0x7FF),
            // An OBD request identifier as the response identifier.
            (0x7E1, 0x7E0),
            (0x744, 0x7E0),
            (0x7F0, 0x7E7),
            // OBD identifiers that are not a pair.
            (0x7E0, 0x7E9),
            (0x7E1, 0x7EA),
            (0x7E0, 0x7AE),
            (0x7E7, 0x7F0),
            (0x744, 0x7E8),
            (0x7D7, 0x7EF),
        ] {
            assert!(
                matches!(
                    CanTarget::physical(id(request), id(response)),
                    Err(Error::RequestRefused(_))
                ),
                "{request:03X} -> {response:03X}"
            );
        }
    }

    #[test]
    fn the_11_bit_physical_targets_are_the_eight_obd_pairs_and_the_manufacturer_range() {
        // Written out here, not taken from the constants.
        let obd_pairs = [
            (0x7E0u32, 0x7E8u32),
            (0x7E1, 0x7E9),
            (0x7E2, 0x7EA),
            (0x7E3, 0x7EB),
            (0x7E4, 0x7EC),
            (0x7E5, 0x7ED),
            (0x7E6, 0x7EE),
            (0x7E7, 0x7EF),
        ];
        // 700 to 7FF without the functional address 7DF and the OBD block 7E0 to 7EF.
        let manufacturer = |id: u32| (0x700..=0x7DE).contains(&id) || (0x7F0..=0x7FF).contains(&id);
        let id = |raw| CanId::new(raw).unwrap();
        let mut accepted = 0u32;
        for request in 0..=0x7FFu32 {
            for response in 0..=0x7FFu32 {
                let expected = obd_pairs.contains(&(request, response))
                    || (manufacturer(request) && manufacturer(response) && request != response);
                match CanTarget::physical(id(request), id(response)) {
                    Ok(target) => {
                        assert!(expected, "{request:03X} -> {response:03X} was accepted");
                        assert_eq!(target.request_id(), id(request));
                        assert_eq!(target.responders(), Responders::One(id(response)));
                        accepted += 1;
                    }
                    Err(Error::RequestRefused(_)) => {
                        assert!(!expected, "{request:03X} -> {response:03X} was refused")
                    }
                    Err(other) => panic!("{request:03X} -> {response:03X}: {other:?}"),
                }
            }
        }
        // 239 manufacturer identifiers paired with each of the 238 others, and 8 OBD pairs.
        assert_eq!(accepted, 239 * 238 + 8);
    }

    #[test]
    fn a_refused_obd_identifier_is_named_with_the_reason() {
        let id = |raw| CanId::new(raw).unwrap();
        let why = |request, response| match CanTarget::physical(id(request), id(response)) {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{request:03X} -> {response:03X}: {other:?}"),
        };
        assert_eq!(
            why(0x7E8, 0x7E0),
            "7E8 is an OBD response identifier (7E8 to 7EF): control units transmit on it, \
             a tester does not"
        );
        assert_eq!(
            why(0x744, 0x7E3),
            "7E3 is an OBD request identifier (7E0 to 7E7), which no control unit answers on"
        );
        assert_eq!(why(0x7E0, 0x7E9), "answers to 7E0 come from 7E8, not 7E9");
        assert_eq!(why(0x744, 0x7E9), "7E9 answers requests on 7E1, not 744");
    }

    #[test]
    fn responders_accept_only_their_own_identifiers() {
        let short = |raw| CanId::new(raw).unwrap();
        let one = Responders::One(short(0x7AE));
        assert!(one.accepts(short(0x7AE)));
        assert!(!one.accepts(short(0x7AF)) && !one.accepts(short(0x7A6)));
        // The same value 29 bits long is another identifier.
        assert!(!one.accepts(CanId::extended(0x7AE).unwrap()));
        let functional = CanTarget::obd_functional();
        assert_eq!(functional.request_id().raw(), 0x7DF);
        for id in 0..=0x7FFu32 {
            assert_eq!(
                functional.responders().accepts(short(id)),
                (0x7E8..=0x7EF).contains(&id),
                "{id:03X}"
            );
            assert!(
                !functional
                    .responders()
                    .accepts(CanId::extended(id).unwrap()),
                "{id:08X}"
            );
        }
    }

    #[test]
    fn the_host_waits_out_seven_seconds_of_silence_and_a_minute_in_all_by_default() {
        assert_eq!(PENDING_ALLOWANCE, Duration::from_secs(5));
        assert_eq!(REQUEST_SLACK, Duration::from_secs(2));
        assert_eq!(REQUEST_LIMIT, Duration::from_secs(60));
        assert_eq!(DEFAULT_RESPONSE_TIMEOUT_MS, 102);
        // Response timeout in ms, then the silence allowed and the whole wait in ms.
        for (response_timeout, silence, limit) in [
            (1, 7_000, 60_000),
            (102, 7_000, 60_000),
            (5_000, 7_000, 60_000),
            (5_001, 7_001, 60_000),
            (58_000, 60_000, 60_000),
            (58_001, 60_001, 60_001),
            (65_535, 67_535, 67_535),
        ] {
            let patience = HostTiming::default().patience(Duration::from_millis(response_timeout));
            assert_eq!(
                (patience.silence, patience.limit),
                (Duration::from_millis(silence), Duration::from_millis(limit)),
                "{response_timeout}"
            );
        }
    }

    #[test]
    fn presets_match_the_adapter_manual() {
        assert_eq!(Protocol::HsCan500Kbps.preset(), 33);
        assert_eq!(Protocol::HsCan250Kbps.preset(), 35);
        assert_eq!(Protocol::MsCan125Kbps.preset(), 53);
        assert_eq!(Protocol::HsCan500Kbps29Bit.preset(), 34);
        assert_eq!(Protocol::HsCan250Kbps29Bit.preset(), 36);
    }

    #[test]
    fn each_protocol_has_one_identifier_length() {
        for protocol in [
            Protocol::HsCan500Kbps,
            Protocol::HsCan250Kbps,
            Protocol::MsCan125Kbps,
        ] {
            assert_eq!(protocol.id_bits(), IdBits::Eleven, "{protocol:?}");
        }
        for protocol in [Protocol::HsCan500Kbps29Bit, Protocol::HsCan250Kbps29Bit] {
            assert_eq!(protocol.id_bits(), IdBits::TwentyNine, "{protocol:?}");
        }
    }

    fn extended(raw: u32) -> CanId {
        CanId::extended(raw).unwrap()
    }

    fn refused(request: CanId, response: CanId) -> bool {
        matches!(
            CanTarget::physical(request, response),
            Err(Error::RequestRefused(_))
        )
    }

    #[test]
    fn extended_can_ids_are_range_checked_and_printed_as_eight_digits() {
        assert_eq!(extended(0x1FFF_FFFF).raw(), 0x1FFF_FFFF);
        assert!(CanId::extended(0x2000_0000).is_none());
        assert!(CanId::extended(u32::MAX).is_none());
        assert_eq!(extended(0x18DA10F1).to_string(), "18DA10F1");
        assert_eq!(extended(0x7E0).to_string(), "000007E0");
        assert_eq!(extended(0x7E0).bits(), IdBits::TwentyNine);
        assert_eq!(CanId::new(0x7E0).unwrap().bits(), IdBits::Eleven);
        // The same value with a different length is a different identifier, also as a key.
        assert_ne!(extended(0x7E0), CanId::new(0x7E0).unwrap());
        let ids: std::collections::HashSet<CanId> = [
            CanId::new(0x7E0).unwrap(),
            extended(0x7E0),
            CanId::new(0x7E0).unwrap(),
            extended(0x7E0),
            extended(0x18DA10F1),
        ]
        .into_iter()
        .collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&extended(0x7E0)) && ids.contains(&CanId::new(0x7E0).unwrap()));
        assert!(!ids.contains(&CanId::new(0x0F1).unwrap()));
    }

    #[test]
    fn a_29_bit_physical_target_exists_for_every_address_that_is_one_control_unit() {
        // Written out here, not taken from the constants: the tester, the functional
        // address, and the J1939 null and global addresses.
        let not_one_unit = [0xF1u32, 0x33, 0xFE, 0xFF];
        let mut accepted = 0;
        for address in 0..=0xFFu32 {
            accepted += u32::from(!not_one_unit.contains(&address));
            let request = extended(0x18DA_00F1 | address << 8);
            let response = extended(0x18DA_F100 | address);
            match CanTarget::physical(request, response) {
                Ok(target) => {
                    assert!(!not_one_unit.contains(&address), "{address:02X}");
                    assert_eq!(target.request_id(), request);
                    assert_eq!(target.responders(), Responders::One(response));
                    assert_eq!(target.id_bits(), IdBits::TwentyNine);
                }
                Err(Error::RequestRefused(_)) => {
                    assert!(not_one_unit.contains(&address), "{address:02X}");
                }
                Err(other) => panic!("{address:02X}: {other:?}"),
            }
            // Only the unit's own answering identifier goes with its request identifier.
            for other in 0..=0xFFu32 {
                if other != address {
                    assert!(
                        refused(request, extended(0x18DA_F100 | other)),
                        "{address:02X} answered by {other:02X}"
                    );
                }
            }
        }
        assert_eq!(accepted, 252);
    }

    #[test]
    fn every_29_bit_request_identifier_outside_normal_fixed_addressing_is_refused() {
        // Every value of the five priority and page bits and of the format byte, for a
        // fixed target and source: only priority 6 with format DA (18DA) is a physical
        // diagnostic request.
        for top in 0..=0x1Fu32 {
            for format in 0..=0xFFu32 {
                let raw = top << 24 | format << 16 | 0x10F1;
                let accepted = CanTarget::physical(extended(raw), extended(0x18DAF110)).is_ok();
                assert_eq!(accepted, raw == 0x18DA10F1, "{raw:08X}");
            }
        }
        // Every source address: only the tester's, F1.
        for source in 0..=0xFFu32 {
            let raw = 0x18DA_1000 | source;
            let accepted = CanTarget::physical(extended(raw), extended(0x18DAF110)).is_ok();
            assert_eq!(accepted, source == 0xF1, "{raw:08X}");
        }
        // Every single bit flipped in a good request or response identifier.
        for bit in 0..29 {
            let request = extended(0x18DA10F1 ^ 1 << bit);
            assert!(refused(request, extended(0x18DAF110)), "request bit {bit}");
            let response = extended(0x18DAF110 ^ 1 << bit);
            assert!(
                refused(extended(0x18DA10F1), response),
                "response bit {bit}"
            );
        }
    }

    #[test]
    fn identifiers_that_are_not_diagnostic_ones_cannot_become_29_bit_targets() {
        for (request, response) in [
            // J1939: engine speed, engine temperature, a request and an address claim.
            (0x0CF00400, 0x0CF00400),
            (0x18FEEE00, 0x18FEEEF1),
            (0x18EAFFF9, 0x18EAF9FF),
            (0x18EEFF00, 0x18DAF100),
            // The right shape with another priority.
            (0x0CDA10F1, 0x0CDAF110),
            (0x1CDA10F1, 0x1CDAF110),
            (0x00DA10F1, 0x00DAF110),
            // The data page or extended data page bit set.
            (0x19DA10F1, 0x19DAF110),
            (0x1ADA10F1, 0x1ADAF110),
            // Another tester address.
            (0x18DA10F2, 0x18DAF210),
            (0x18DA10FA, 0x18DAFA10),
            // Mixed addressing (CE, CD) and neighbouring formats.
            (0x18CE10F1, 0x18CEF110),
            (0x18CD10F1, 0x18CDF110),
            (0x18D910F1, 0x18D9F110),
            // The functional address, in every position a physical target could take it.
            (0x18DB33F1, 0x18DAF110),
            (0x18DB10F1, 0x18DBF110),
            (0x18DA33F1, 0x18DAF133),
            // The J1939 global and null addresses.
            (0x18DAFFF1, 0x18DAF1FF),
            (0x18DAFEF1, 0x18DAF1FE),
            // The tester talking to itself, and request and response swapped or equal.
            (0x18DAF1F1, 0x18DAF1F1),
            (0x18DAF110, 0x18DA10F1),
            (0x18DA10F1, 0x18DA10F1),
            // An answer from another unit, and arbitrary identifiers.
            (0x18DA10F1, 0x18DAF111),
            (0x18DA10F1, 0x18DBF110),
            (0x000007E0, 0x000007E8),
            (0x00000000, 0x00000001),
            (0x1FFFFFFF, 0x1FFFFFFE),
            (0x12345678, 0x12345679),
        ] {
            assert!(
                refused(extended(request), extended(response)),
                "{request:08X} -> {response:08X}"
            );
        }
    }

    #[test]
    fn a_target_cannot_mix_identifier_lengths() {
        let short = |raw| CanId::new(raw).unwrap();
        assert!(refused(short(0x7E0), extended(0x18DAF110)));
        assert!(refused(extended(0x18DA10F1), short(0x7E8)));
        assert!(refused(short(0x7E0), extended(0x7E8)));
        assert!(refused(extended(0x7E0), short(0x7E8)));
        // 11-bit diagnostic values are not diagnostic identifiers when 29 bits long.
        assert!(refused(extended(0x7E0), extended(0x7E8)));
        assert_eq!(
            CanTarget::physical(short(0x7E0), short(0x7E8))
                .unwrap()
                .id_bits(),
            IdBits::Eleven
        );
        assert_eq!(CanTarget::obd_functional().id_bits(), IdBits::Eleven);
    }

    #[test]
    fn the_29_bit_functional_target_is_18db33f1_answered_from_18daf1xx() {
        let functional = CanTarget::obd_functional_29bit();
        assert_eq!(functional.request_id(), extended(0x18DB33F1));
        assert_eq!(functional.id_bits(), IdBits::TwentyNine);
        assert_eq!(functional.responders(), Responders::ObdFunctional29Bit);
        let accepts = |responders: Responders, id: u32| responders.accepts(extended(id));
        for id in 0x18DAF100..=0x18DAF1FFu32 {
            assert!(accepts(functional.responders(), id), "{id:08X}");
            // The low 11 bits of an answering identifier, as an 11-bit identifier.
            let short = CanId::new(id & 0x7FF).unwrap();
            assert!(!functional.responders().accepts(short), "{short}");
        }
        // Everything else within reach of one changed byte or bit, and some known others.
        for bit in 8..29 {
            let id = 0x18DAF110 ^ 1 << bit;
            assert!(!accepts(functional.responders(), id), "{id:08X}");
        }
        for id in [
            0x18DA10F1u32,
            0x18DB33F1,
            0x18DBF110,
            0x18DAF010,
            0x18DAF210,
            0x0CDAF110,
            0x18FEEE00,
            0x7E8,
            0,
            0x1FFFFFFF,
        ] {
            assert!(!accepts(functional.responders(), id), "{id:08X}");
        }
        // A value above 29 bits is not an identifier at all, so it cannot be offered.
        for raw in [0xF8DAF110u32, 0x38DAF110, 0x98DAF110, 0x2000_0000] {
            assert!(CanId::extended(raw).is_none(), "{raw:08X}");
        }
        let one = Responders::One(extended(0x18DAF110));
        assert!(accepts(one, 0x18DAF110));
        assert!(!accepts(one, 0x18DAF111) && !accepts(one, 0x18DA10F1) && !accepts(one, 0x110));
        assert!(!one.accepts(CanId::new(0x110).unwrap()));
    }
}
