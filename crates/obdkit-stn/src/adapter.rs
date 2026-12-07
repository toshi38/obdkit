//! Typed operations on an adapter.

use crate::channel::{Channel, Patience, Seen, WriteLine, BATCHING_ON};
use crate::error::{Detail, Error, Fault, Result};
use crate::isotp::{leading_flow_control, reassemble, CanFrame, IdBits, Message};
use crate::link::Link;
#[cfg(feature = "serial")]
use crate::link::SerialLink;
use crate::powersave;
use crate::raw::{
    Capture, Ended, Flow, Listen, ListenLimits, RawFrame, RawProtocol, Receiver, Reception,
    Unconfirmed, WhyUnconfirmed,
};
#[cfg(feature = "serial")]
use crate::recording::RecordingLink;
use crate::request::{ReadRequest, MAX_SINGLE_FRAME};
use crate::transmit::{
    frames_heard, Admitted, RawSanction, RawSession, BIT_RATE_CHECK_FRAMES, BIT_RATE_CHECK_TIME,
    LONGEST_SESSION,
};
use crate::write::WriteRequest;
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
/// The longest separation a control unit can ask for between the consecutive frames of a
/// long request (STmin in its flow control frame, ISO 15765-2).
const LONGEST_SEPARATION: Duration = Duration::from_millis(127);
/// How long the adapter waits for a flow control frame while it transmits a long request,
/// unless it has been told otherwise with `STCTOR`, which this driver never sends.
const FLOW_CONTROL_WAIT: Duration = Duration::from_millis(75);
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
    /// The response timeout the adapter answered `OK` to since it was initialised, or
    /// `None` while it has confirmed none: a write is sent only on a confirmed one,
    /// because its line carries no timeout of its own.
    confirmed_timeout_ms: Option<u16>,
    /// Whether the adapter's adaptive timing is on, or `None` when the adapter did not
    /// confirm the last setting of it.
    adaptive_timing: Option<bool>,
    /// The raw preset of the raw session the adapter is in, from the moment one is
    /// entered until the adapter has confirmed every line of leaving it. A session
    /// borrows the adapter, so a call from outside while this is set means the session
    /// went away without leaving: the adapter is still set up for it.
    in_raw_session: Option<RawProtocol>,
    /// What answers have shown about the frames the adapter makes of a request, since
    /// the adapter was initialised and the protocol selected.
    framing: FramingProof,
    host_timing: HostTiming,
}

/// What became of a write, as far as the adapter's reply shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteAnswer {
    /// The line ran on the adapter that was set up, and these are the whole messages
    /// the control unit sent in answer, in order.
    Messages(Vec<Message>),
    /// The line ran, and nothing answered before the adapter stopped listening.
    NoAnswer,
    /// A restarted adapter read the whole line and refused it. Nothing was
    /// transmitted.
    RefusedWhole,
    /// Anything else. The request may have been transmitted.
    Unknown {
        /// Whether an adapter on its defaults echoed digits of the request: it then
        /// ran them as a request of its own, on the functional address.
        hex_digits_echoed: bool,
        /// What the reply was, in words that quote nothing the adapter printed.
        what: &'static str,
        /// What the adapter printed, for the record of the write only.
        reply: Detail,
        /// Whether the control unit may still have been at work on the request when
        /// the reply ended: the adapter gave no prompt, restarted, searched or printed
        /// an error message, or the last frame of the unit is its "response pending"
        /// to the request.
        at_work: bool,
    },
}

/// Whether the adapter has been shown to put the ISO 15765-2 protocol control bytes in
/// front of a request, for each of the two ways it sends one. A request of one frame
/// needs its length byte, and the manual does not say that `STPX` adds it. A longer
/// request is segmented, which the manual says inserts the bytes, and which is another
/// path through the adapter. Neither is taken from the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FramingProof {
    single_frame: bool,
    segmented: bool,
}

impl FramingProof {
    fn covers(self, request: &ReadRequest) -> bool {
        if is_long(request) {
            self.segmented
        } else {
            self.single_frame
        }
    }

    fn gained_for(&mut self, request: &ReadRequest) {
        if is_long(request) {
            self.segmented = true;
        } else {
            self.single_frame = true;
        }
    }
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

    /// Opens the serial port like [`Adapter::open`] and writes every byte sent to the
    /// adapter and every byte received from it to a new file at `recording`, in the
    /// format described in [`crate::recording`]. The file must not exist yet. What is sent
    /// to the adapter, and when, is the same as without a recording.
    ///
    /// The file holds the adapter's serial number and whatever a vehicle sends. Keep it
    /// under the git-ignored `local/` directory.
    #[cfg(feature = "serial")]
    pub fn open_recording(path: &str, baud: u32, recording: &std::path::Path) -> Result<Self> {
        Self::recording_to(Box::new(SerialLink::open(path, baud)?), recording)
    }

    /// Starts a recording of `link` in a new file and initialises the adapter on it.
    /// Nothing is written to the link if the file cannot be created.
    #[cfg(feature = "serial")]
    pub(crate) fn recording_to(link: Box<dyn Link>, recording: &std::path::Path) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(recording)?;
        Self::with_link(Box::new(RecordingLink::new(link, Box::new(file))?))
    }

    /// Takes over the adapter on `link` and initialises it.
    pub(crate) fn with_link(link: Box<dyn Link>) -> Result<Self> {
        let mut adapter = Adapter {
            channel: Channel::new(link),
            ready: false,
            protocol: None,
            configured: None,
            response_timeout_ms: DEFAULT_RESPONSE_TIMEOUT_MS,
            confirmed_timeout_ms: None,
            adaptive_timing: None,
            in_raw_session: None,
            framing: FramingProof::default(),
            host_timing: HostTiming::default(),
        };
        adapter.reinitialise()?;
        Ok(adapter)
    }

    /// Resets the adapter's settings, turns its batched commands on and sets every setting
    /// this driver depends on: echo off, no line feeds, no spaces, headers on, the length
    /// digit on, CAN formatting, flow control and adaptive timing on.
    ///
    /// Fails if the device is not an STN adapter, if its firmware has no batched commands,
    /// or if one of its sleep triggers is on, since an adapter that wakes from sleep has
    /// restarted without the driver having seen it.
    ///
    /// From the moment batched commands are on, every line written to the adapter ends
    /// with `|ATSS`, a command that does nothing, and has to be answered with that
    /// command's `OK`. See "Line tails and the terminator" in `docs/driver.md`.
    ///
    /// The selected protocol is forgotten: call [`Adapter::set_protocol`] again.
    pub fn reinitialise(&mut self) -> Result<()> {
        self.ready = false;
        self.protocol = None;
        self.configured = None;
        self.framing = FramingProof::default();
        self.response_timeout_ms = DEFAULT_RESPONSE_TIMEOUT_MS;
        self.confirmed_timeout_ms = None;
        self.adaptive_timing = None;
        self.channel.begin_initialisation()?;
        // The reset below closes the protocol and puts the settings of a session back.
        self.in_raw_session = None;
        let banner = self.send("ATWS")?;
        if !banner.iter().any(|line| line.contains("ELM327")) {
            return Err(unexpected("ATWS", &banner));
        }
        // Directly after the reset, so that as few lines as possible are written without
        // the terminator. The settings that follow are the first lines with it, and their
        // replies show whether the adapter really runs a line as a batch.
        let batching = self.send(BATCHING_ON)?;
        if batching != ["OK"] {
            return Err(Error::UnexpectedReply {
                command: BATCHING_ON.into(),
                reply: Detail::quote_lines(&batching).and(Detail::words(
                    ": the adapter did not turn batched commands on, and without them a line \
                     cannot be given an ending that a restarted adapter refuses",
                )),
            });
        }
        self.channel.batching_is_on();
        // A wake from sleep is a restart that the driver may never see. This is asked
        // before the driver starts looking for restart banners in what it reads, because
        // the summary can name the ELM327, as a banner does.
        let power_save = self.send(powersave::SUMMARY)?;
        powersave::never_sleeps(&power_save).map_err(|why| Error::UnexpectedReply {
            command: powersave::SUMMARY.into(),
            reply: why,
        })?;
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
                        reply: Detail::words(
                            "not echoed after a reset: this adapter's echo default is off, so \
                             a restart could not be detected",
                        ),
                    });
                }
                self.channel.echo_is_off();
            }
        }
        let firmware = self.send("STI")?;
        if firmware.len() != 1 || !firmware[0].starts_with("STN") {
            return Err(unexpected("STI", &firmware));
        }
        // The last of the settings above turned adaptive timing on.
        self.adaptive_timing = Some(true);
        self.ready = true;
        Ok(())
    }

    /// Reads the adapter's hardware, firmware and serial number.
    pub fn identity(&mut self) -> Result<Identity> {
        self.refuse_after_a_lost_session()?;
        Ok(Identity {
            device: self.line("STDI")?,
            firmware: self.line("STIX")?,
            serial: self.line("STSN")?,
        })
    }

    /// The voltage at the OBD connector's battery pin, in volts.
    pub fn voltage(&mut self) -> Result<f32> {
        self.refuse_after_a_lost_session()?;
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
    ///
    /// The framing proof (see [`Adapter::can_request`]) is forgotten, also when the
    /// preset is the one that was selected.
    pub fn set_protocol(&mut self, protocol: Protocol) -> Result<()> {
        self.refuse_after_a_lost_session()?;
        self.protocol = None;
        self.configured = None;
        self.framing = FramingProof::default();
        // A timeout the adapter confirmed is not relied on across this.
        self.confirmed_timeout_ms = None;
        self.expect_ok(&format!("STP {}", protocol.preset()))?;
        self.protocol = Some(protocol);
        Ok(())
    }

    /// The adapter's description of the selected protocol.
    pub fn protocol_description(&mut self) -> Result<String> {
        self.refuse_after_a_lost_session()?;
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
        self.refuse_after_a_lost_session()?;
        if milliseconds == 0 {
            return Err(Error::InvalidCommand(
                "a response timeout of 0 means wait forever".into(),
            ));
        }
        // Until the adapter has said OK it may be using either value: allow for the longer.
        self.response_timeout_ms = self.response_timeout_ms.max(milliseconds);
        self.confirmed_timeout_ms = None;
        self.expect_ok(&format!("STPTO {milliseconds}"))?;
        self.response_timeout_ms = milliseconds;
        self.confirmed_timeout_ms = Some(milliseconds);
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
    /// the mode. A raw session is refused until a call has succeeded, because leaving
    /// one puts the mode back.
    pub fn set_adaptive_timing(&mut self, on: bool) -> Result<()> {
        self.refuse_after_a_lost_session()?;
        self.adaptive_timing = None;
        self.expect_ok(if on { "ATAT1" } else { "ATAT0" })?;
        self.adaptive_timing = Some(on);
        Ok(())
    }

    /// Closes the protocol, releasing the bus. The next request opens it again.
    pub fn close_protocol(&mut self) -> Result<()> {
        self.refuse_after_a_lost_session()?;
        self.configured = None;
        self.expect_ok("STPC")
    }

    /// Sends a read-only diagnostic request and returns every complete message the
    /// adapter received before it stopped listening, in the order they were completed.
    ///
    /// No answer at all is `Ok` with an empty list, and only a reply to a request of one
    /// frame that is exactly the adapter's `NO DATA` message counts as that. Anything else that is not a set of
    /// complete messages from the target is an error: a fault reported by the adapter, a
    /// reply with nothing in it, `NO DATA` next to anything else, a line that is not a
    /// frame, a frame whose length digit does not match its data bytes, a frame from an
    /// identifier outside the target, a flow control frame that the request cannot have
    /// drawn, or frames that do not form complete messages. A list of messages is never
    /// empty unless the adapter said `NO DATA` to a request of one frame. After any error the target is set up
    /// afresh on the next request.
    ///
    /// A target whose identifiers are not as long as the selected protocol's is refused
    /// before anything is sent.
    ///
    /// The request is written as one command that names the target's request identifier
    /// (`STPX`), on a line that ends like every line of the driver's, with `|ATSS`. An
    /// adapter that has restarted refuses such a line and transmits nothing. A reply that
    /// does not end with the `OK` of that last command is an error, never data
    /// ([`Error::UnexpectedReply`], or [`Error::AdapterReset`] when the adapter echoed
    /// the line).
    ///
    /// A request longer than 7 bytes (see [`ReadRequest`]) is sent as a first frame and
    /// consecutive frames. The adapter does the segmentation and obeys the control unit's
    /// flow control frames. Such a request is refused on a functional target before
    /// anything is sent: ISO 15765-2 allows a first frame only to one control unit. Its
    /// own ways to fail:
    ///
    /// - [`Fault::FlowControlTimeout`] (`FC RX TIMEOUT`): the control unit did not send a
    ///   flow control frame in time, at the start or between blocks.
    /// - [`Error::FlowControlOverflow`]: the adapter printed the control unit's flow
    ///   control frame, and it says the unit has no room for the request.
    /// - [`Error::Reassembly`] when the last flow control frame the adapter printed says
    ///   "wait": the rest of the request was never let go.
    /// - [`Error::LongRequestUnanswered`] when the adapter says `NO DATA`, with or without
    ///   flow control frames before it. The request reaches the control unit only through
    ///   its flow control frames, so the unit refused or held back the request without the
    ///   adapter printing it, or took it and stayed silent: the request may not have been
    ///   delivered, which is not the same as no answer.
    /// - [`Fault::OutOfMemory`], [`Fault::UnknownCommand`] and the other fault messages,
    ///   as for any request.
    ///
    /// After any of these, a timeout or a restart, the control unit may have received the
    /// first frame and some of the consecutive frames. It discards an incomplete request,
    /// and the complete one would only have read. Flow control frames that the adapter
    /// prints at the start of the reply are checked and not returned. The wait described
    /// below is longer for such a request by the time the adapter can take to transmit
    /// it.
    ///
    /// # The framing proof
    ///
    /// The adapter is taken to put the ISO 15765-2 protocol control bytes in front of
    /// the request: the length byte of a single frame, and the first and consecutive
    /// frame bytes of a longer one. The manual does not say it for a request of one
    /// frame sent with `STPX`. Without the length byte a control unit would read the
    /// first byte of the request as one: `01 04` would be a single frame of one byte
    /// carrying service 04, which clears the stored trouble codes, and the reply would
    /// look right. So until an answer has shown that the bytes are there, a request is
    /// sent only if it would do nothing without them
    /// ([`ReadRequest::inert_if_unframed`]). Any other is refused with
    /// [`Error::FramingUnproven`] before anything is written.
    ///
    /// The proof is an answer, among the messages returned, that a control unit can
    /// only have given to the request as it was meant: a positive response (the
    /// request's service plus 0x40, followed by the request's second byte if it has
    /// one), or a negative response of three bytes that names the request's service.
    /// It is kept for requests of one frame and for longer ones separately, and it is
    /// forgotten by [`Adapter::reinitialise`] (so by a restart of the adapter too),
    /// [`Adapter::set_protocol`], [`Adapter::listen`] and [`Adapter::raw_session`].
    /// `01 00` to the same target is the request that proves it for one frame.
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
        self.refuse_after_a_lost_session()?;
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
        if is_long(request) && !matches!(target.responders, Responders::One(_)) {
            return Err(Error::RequestRefused(format!(
                "a request of {} bytes is longer than one frame and can only be sent to one \
                 control unit, not to the functional address {}",
                request.bytes().len(),
                target.request
            )));
        }
        if !self.framing.covers(request) && !request.inert_if_unframed() {
            return Err(Error::FramingUnproven(unproven(target, request)));
        }
        let result = self.exchange_request(target, request);
        match &result {
            Ok(messages) => {
                if messages
                    .iter()
                    .any(|message| proves_framing(request, message))
                {
                    self.framing.gained_for(request);
                }
            }
            Err(_) => self.configured = None,
        }
        result
    }

    /// Whether an answer has shown, since the adapter was initialised and the protocol
    /// selected, that the adapter puts the ISO 15765-2 protocol control bytes in front
    /// of a request like `request`: one of the same kind, of one frame or longer. See
    /// "The framing proof" under [`Adapter::can_request`]. Sends nothing.
    pub fn framing_proven_for(&self, request: &ReadRequest) -> bool {
        self.ready && self.in_raw_session.is_none() && self.framing.covers(request)
    }

    fn exchange_request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> Result<Vec<Message>> {
        self.prepare()?;
        // A resynchronisation, here or during any earlier command, means the adapter may not
        // be set up as it was left. The setup must also complete without one.
        let mut attempts = 0;
        while self.configured != Some((*target, self.channel.resynchronisations())) {
            self.configured = None;
            if attempts == SETUP_ATTEMPTS {
                return Err(Error::UnexpectedReply {
                    command: format!("setup for {}", target.request),
                    reply: Detail::words("the adapter would not stay idle while being set up"),
                });
            }
            attempts += 1;
            let before = self.channel.resynchronisations();
            self.configure(target)?;
            if self.channel.resynchronisations() == before {
                self.configured = Some((*target, before));
            }
        }

        let command = request_command(target, request);
        let patience = self.request_patience(request);
        let sent = self.channel.command_if_idle(&command, patience);
        let lines = self.note_restart(sent)?;

        // The adapter prints `NO DATA` when nothing answered. A reply with nothing in it
        // says nothing of the kind: it is what a prompt that belongs elsewhere looks like.
        if lines.is_empty() {
            return Err(Error::UnexpectedReply {
                command,
                reply: Detail::words("nothing before the prompt"),
            });
        }
        // What the adapter itself says went wrong comes before anything read from the
        // other lines, wherever in the reply it stands.
        let fault_in = |line: &String| fault_on(line).filter(|fault| *fault != Fault::NoData);
        if lines.iter().any(|line| line.starts_with("SEARCHING")) {
            // The adapter is hunting for a protocol, so it is not set up as this driver
            // left it.
            self.ready = false;
            return Err(Error::AdapterReset);
        }
        if let Some(fault) = lines.iter().find_map(fault_in) {
            return Err(self.fault(&command, fault));
        }
        let mut no_data = 0;
        let mut frames = Vec::new();
        for line in &lines {
            match Fault::from_line(line) {
                Some(_) => no_data += 1,
                None => {
                    let frame = CanFrame::parse_line(line, target.id_bits())?;
                    let sender = match frame.bits {
                        IdBits::Eleven => CanId::new(frame.id),
                        IdBits::TwentyNine => CanId::extended(frame.id),
                    };
                    if !sender.is_some_and(|id| target.responders.accepts(id)) {
                        return Err(Error::UnexpectedReply {
                            command,
                            reply: Detail::words(format!(
                                "frame from {}, which is not part of the target",
                                frame.bits.format_id(frame.id)
                            )),
                        });
                    }
                    frames.push(frame);
                }
            }
        }
        // The control unit's flow control frames for a long request, if the adapter
        // printed them, stand before everything else. After a request of one frame there
        // are none to take off, and any flow control frame is refused below.
        let answer = if is_long(request) {
            &frames[leading_flow_control(&frames)?..]
        } else {
            &frames[..]
        };
        if no_data > 0 {
            // Nothing answered only if `NO DATA` is all the adapter printed, apart from
            // those flow control frames.
            let alone = no_data == 1
                && answer.is_empty()
                && lines.last().and_then(|line| Fault::from_line(line)) == Some(Fault::NoData);
            return match (alone, is_long(request)) {
                (true, false) => Ok(Vec::new()),
                // A long request reaches the control unit only through its flow control
                // frames, and a unit that is not there shows as `FC RX TIMEOUT`. So
                // `NO DATA` here means the unit refused or held back the request without
                // the adapter printing it, or took it and stayed silent.
                (true, true) => Err(Error::LongRequestUnanswered(Detail::words(format!(
                    "`{command}` was answered `NO DATA`"
                )))),
                (false, _) => Err(unexpected(&command, &lines)),
            };
        }
        if answer.is_empty() {
            // Flow control frames and then a prompt, with neither an answer nor `NO DATA`.
            return Err(unexpected(&command, &lines));
        }
        reassemble(answer)
    }

    /// Listens on a raw CAN preset without transmitting and without acknowledging, and
    /// returns the frames whose identifiers the filters of `listen` accept.
    ///
    /// The adapter is put in its receive-only monitoring mode (`STCMM 0`, then `STM`) on
    /// the preset of `listen`, with its pass filters set to the filters of `listen`. It
    /// is told to stop after `limits` frames, and the host stops it when the time of
    /// `limits` has passed, counted from the moment it was told to listen. Nothing is
    /// sent on the bus: the call takes no identifier to send to and no data.
    ///
    /// The frames are returned only when the adapter has left monitoring and has
    /// answered every line that undoes the setup, each with the `OK` that an adapter
    /// which restarted cannot print. A bus on which no frame passed the filters in the
    /// time allowed is a capture with no frames. Everything else is an error, and no
    /// frames are returned with it:
    ///
    /// - [`Fault::BufferFull`]: the adapter lost frames because the serial line could
    ///   not carry them away fast enough. Use narrower filters.
    /// - [`Fault::RxError`]: the adapter could not read what is on the bus, which is the
    ///   sign of a bus at another bit rate than the preset's.
    /// - [`Fault::OutOfMemory`]: the adapter has no room for the filters.
    /// - [`Error::Reassembly`]: a line that is not a whole frame.
    /// - [`Error::UnexpectedReply`]: a frame that no filter of the call accepts, a frame
    ///   whose identifier is not as long as the preset's, more frames than were asked
    ///   for, or an end of the adapter's output that is not the end the call must have
    ///   had: no `STOPPED` after the host stopped the adapter, or `STOPPED` without the
    ///   `OK` that follows it.
    /// - [`Error::Timeout`]: no prompt within two seconds of the stop.
    /// - [`Error::AdapterReset`]: the adapter restarted, at any point.
    ///
    /// It is [`Adapter::listen_with`] with a receiver that keeps every frame and never
    /// stops: a listen that is not confirmed returns its error and no frame.
    ///
    /// A protocol has to be selected first ([`Adapter::set_protocol`]): without one the
    /// call is refused before anything is written. The adapter stores the preset it is
    /// given, and a restarted adapter comes back on its stored preset. So the raw preset
    /// is the stored one while the call runs, and leaving selects the protocol that was
    /// selected before, which makes that the stored preset again.
    ///
    /// Afterwards the adapter is as it was: its filters are cleared, the protocol is
    /// closed and the ISO 15765 protocol that was selected before is selected again, so
    /// the next [`Adapter::can_request`] sets its target up afresh and behaves as before.
    ///
    /// If the adapter does not confirm every line that undoes the setup, the driver does
    /// not know which preset and filters it has. Every later call then returns
    /// [`Error::AdapterReset`] without writing anything, until
    /// [`Adapter::reinitialise`] has succeeded and a protocol has been selected again.
    pub fn listen(&mut self, listen: &Listen, limits: ListenLimits) -> Result<Capture> {
        let mut frames = Vec::new();
        let mut keep = |frame: RawFrame| {
            frames.push(frame);
            Flow::Continue
        };
        match self.listen_with(listen, limits, &mut keep) {
            Ok(ended) => Ok(Capture { frames, ended }),
            Err(unconfirmed) => Err(unconfirmed.error),
        }
    }

    /// Listens as [`Adapter::listen`] does, writes the same lines, and hands each frame
    /// to `receiver` as soon as its line has been read and checked, in order.
    ///
    /// **A frame handed over is provisional.** What proves that the adapter did not
    /// restart while it monitored comes at the end: the reply to the monitoring line
    /// ends as it must (`STOPPED` and the `OK` of the terminator when the host stopped
    /// it, the frame limit reached when it ended by itself), and every line that undoes
    /// the setup is answered with the `OK` that a restarted adapter cannot print.
    /// `Ok(ended)` says that all of that was seen and that the frames handed over are
    /// the whole capture, every frame the adapter printed. `Err` says that they are not
    /// confirmed, why ([`WhyUnconfirmed`]), and the error [`Adapter::listen`] would
    /// return. The frames handed over before it are the caller's to keep, marked as
    /// not confirmed:
    ///
    /// - A restart ([`WhyUnconfirmed::Restart`]): frames before it may be real or may
    ///   be what a restarting adapter printed. Nothing more is written to the adapter.
    /// - `BUFFER FULL` ([`WhyUnconfirmed::BufferFull`]) and other fault messages
    ///   ([`WhyUnconfirmed::AdapterFault`]): the frames before the message are handed
    ///   over, none after it. After `BUFFER FULL` the capture has a hole, and nothing
    ///   says where it is.
    /// - A line that fails the checks of the host ([`WhyUnconfirmed::MalformedLine`],
    ///   [`WhyUnconfirmed::NotAsked`]) fails the listen as it fails
    ///   [`Adapter::listen`]. It is not handed over, nor anything after it, and the
    ///   adapter is stopped at once.
    /// - The end not confirmed ([`WhyUnconfirmed::EndNotConfirmed`]): the stop or the
    ///   end of the reply was not as it must be, the serial link failed (a pulled
    ///   cable), or a line of leaving was not confirmed.
    /// - [`WhyUnconfirmed::NotStarted`]: refused, or failed before the adapter was told
    ///   to monitor. No frame was handed over.
    ///
    /// **Ending early.** The receiver is asked after every frame ([`Receiver::frame`])
    /// and after every read of the adapter ([`Receiver::pause`], at least every 50 ms)
    /// whether to go on. [`Flow::Stop`] brings the time limit forward to that moment:
    /// the host stops the adapter with the one space it stops it with at the time
    /// limit, under the same rule for when that space is written, and leaves as it
    /// always does. Frames the adapter prints before it has stopped are still handed
    /// over, and a confirmed listen that ended so is [`Ended::Caller`]. Nothing is
    /// written that a listen to its limits does not write.
    ///
    /// The receiver runs while the adapter monitors. A receiver that takes long holds
    /// up the reading of the serial line, which the adapter does not wait for: on a
    /// busy bus that ends in `BUFFER FULL`.
    pub fn listen_with(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
        receiver: &mut dyn Receiver,
    ) -> std::result::Result<Ended, Unconfirmed> {
        let not_started = |error: Error| Unconfirmed {
            why: if matches!(error, Error::AdapterReset) {
                WhyUnconfirmed::Restart
            } else {
                WhyUnconfirmed::NotStarted
            },
            error,
        };
        self.refuse_after_a_lost_session().map_err(not_started)?;
        if !self.ready {
            return Err(not_started(Error::AdapterReset));
        }
        let Some(selected) = self.protocol else {
            return Err(not_started(Error::RequestRefused(
                "no protocol selected: select one first, so that the adapter can be given it \
                 back as its stored preset after listening"
                    .into(),
            )));
        };
        // No request may go out on the raw preset: until the protocol that was selected
        // has been selected again, none is. The preset is changed and changed back, so
        // what was shown about the frames of a request has to be shown again.
        self.protocol = None;
        self.configured = None;
        self.framing = FramingProof::default();
        // A timeout the adapter confirmed is not relied on across this.
        self.confirmed_timeout_ms = None;
        let heard = self.monitor(listen, limits, receiver);
        let unconfirmed = |(why, error): (WhyUnconfirmed, Error)| Unconfirmed {
            why: if matches!(error, Error::AdapterReset) {
                WhyUnconfirmed::Restart
            } else {
                why
            },
            error,
        };
        if !self.ready {
            // The adapter restarted. Nothing more is written to it.
            return heard.map_err(unconfirmed);
        }
        match self.leave_monitoring(selected) {
            Ok(()) => {
                self.protocol = Some(selected);
                heard.map_err(unconfirmed)
            }
            Err(left) => {
                self.ready = false;
                Err(unconfirmed(match (heard, left) {
                    (_, Error::AdapterReset) => (WhyUnconfirmed::Restart, Error::AdapterReset),
                    (Err(first), _) => first,
                    (Ok(_), left) => (WhyUnconfirmed::EndNotConfirmed, left),
                }))
            }
        }
    }

    /// The lines that set the adapter up to monitor for `listen`, each confirmed.
    fn enter_monitoring(&mut self, listen: &Listen) -> Result<()> {
        // An earlier request may have opened the bus, which makes the adapter a node
        // that acknowledges frames.
        self.expect_ok("STPC")?;
        self.expect_ok(&format!("STP {}", listen.protocol().preset()))?;
        // Receive only, no acknowledgements. It is the adapter's default, and the default
        // is programmable.
        self.expect_ok("STCMM 0")?;
        // The hardware filter compares no bit, so that the pass filters alone select.
        let open = listen.protocol().id_bits().format_id(0);
        self.expect_ok(&format!("ATCM {open}"))?;
        self.expect_ok(&format!("ATCF {open}"))?;
        self.expect_ok("STFAC")?;
        for filter in listen.filters() {
            self.expect_ok(&filter.command())?;
        }
        Ok(())
    }

    /// Sets the adapter up for `listen`, has it monitor, hands what it printed to
    /// `receiver` as it is read, and says how the monitoring ended. A failure before the
    /// monitoring line is written is [`WhyUnconfirmed::NotStarted`].
    fn monitor(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
        receiver: &mut dyn Receiver,
    ) -> std::result::Result<Ended, (WhyUnconfirmed, Error)> {
        let not_started = |error: Error| (WhyUnconfirmed::NotStarted, error);
        self.prepare().map_err(not_started)?;
        let before = self.channel.resynchronisations();
        self.enter_monitoring(listen).map_err(not_started)?;
        if self.channel.resynchronisations() != before {
            return Err(not_started(Error::UnexpectedReply {
                command: "setup for listening".into(),
                reply: Detail::words("the adapter would not stay idle while being set up"),
            }));
        }
        let command = format!("STM {}", limits.frames());
        let mut reception = Reception::new(listen, limits, &command);
        // Whether the receiver asked to stop.
        let mut by_caller = false;
        let mut watch = |seen: Seen<'_>| match seen {
            Seen::Line(at, line) => {
                if fault_on(line).is_some_and(|fault| fault != Fault::Stopped) {
                    // What comes after a fault message is not handed over. The channel
                    // brings the stop forward for it.
                    reception.fault_seen();
                    return Flow::Continue;
                }
                let failed = reception.has_failed();
                match reception.line(at, line) {
                    Some(frame) => {
                        let flow = receiver.frame(frame);
                        by_caller |= flow == Flow::Stop;
                        flow
                    }
                    // A line that failed the checks fails the listen: nothing after it
                    // counts, so the adapter is stopped at once.
                    None if !failed && reception.has_failed() => Flow::Stop,
                    None => Flow::Continue,
                }
            }
            Seen::Pause => {
                let flow = receiver.pause();
                by_caller |= flow == Flow::Stop;
                flow
            }
        };
        let monitored = self.channel.monitor(&command, limits.time(), &mut watch);
        let monitored = self
            .note_restart(monitored)
            .map_err(|error| (WhyUnconfirmed::EndNotConfirmed, error))?;
        // What the adapter itself says went wrong comes before anything read from the
        // other lines. `STOPPED` is how a capture ends when the host stops it.
        let fault_in = |(_, line): &(Duration, String)| {
            fault_on(line).filter(|fault| *fault != Fault::Stopped)
        };
        if let Some(fault) = monitored.lines.iter().find_map(fault_in) {
            let why = match fault {
                Fault::BufferFull => WhyUnconfirmed::BufferFull,
                _ => WhyUnconfirmed::AdapterFault,
            };
            return Err((why, self.fault(&command, fault)));
        }
        reception.end(monitored.stopped_by_host, by_caller)
    }

    /// Undoes the setup for listening: clears the pass filters, gives the hardware
    /// filter back to the protocol, closes the protocol and selects `selected` again.
    /// `STP` stores its preset in the adapter, so this is also what keeps a raw preset
    /// from being the one a later restart comes back on.
    ///
    /// The lines count only if the adapter stayed idle from the first to the last: a
    /// resynchronisation between them means something arrived that was not asked for,
    /// and the lines before it do not count as done.
    fn leave_monitoring(&mut self, selected: Protocol) -> Result<()> {
        self.prepare()?;
        let before = self.channel.resynchronisations();
        self.expect_ok("STFAC")?;
        self.expect_ok("ATCRA")?;
        self.expect_ok("STPC")?;
        self.expect_ok(&format!("STP {}", selected.preset()))?;
        if self.channel.resynchronisations() != before {
            return Err(Error::UnexpectedReply {
                command: "leaving the setup for listening".into(),
                reply: Detail::words("the adapter would not stay idle while the setup was undone"),
            });
        }
        Ok(())
    }

    /// Starts a raw CAN session under `sanction`, which lasts at most `limit`.
    ///
    /// **On a vehicle it is step 5 of `docs/first-vehicle.md`**, after the steps before
    /// it. What the adapter puts on a bus for a raw transmit line has not been seen:
    /// the first frame is one read of one unit, and an answer in the framing from that
    /// unit is what shows that the frame went out as written (`docs/raw-can.md`,
    /// section 4).
    ///
    /// A raw session is the one way this crate sends frames that are not ISO 15765
    /// requests, and it sends only what the sanction covers: frames that a
    /// [`Framing`](crate::Framing) named in the sanction admits as reads, on the
    /// identifiers named there, to the units named there, and from each unit only what
    /// the sanction names for it.
    ///
    /// Refused, before anything is written, unless a protocol is selected
    /// ([`Adapter::set_protocol`]), the sanction allows something to be transmitted and
    /// names where answers come from, `limit` is more than nothing and at most ten
    /// minutes, and the adapter confirmed the last setting of its adaptive timing.
    ///
    /// The adapter is then put on the sanction's raw preset and made to listen first,
    /// in its receive-only monitoring mode with a filter that passes every frame, for
    /// three frames or half a second. Transmitting at a bit rate the bus does not use
    /// disturbs every unit on it, so a session starts only when at least one whole
    /// frame was heard, of either identifier length. Silence is
    /// [`Error::RequestRefused`], and a fault message such as [`Fault::RxError`] is
    /// that fault. After that the answer filters of the sanction are set, the transmit
    /// identifier, and adaptive timing off, so that the response window of each frame
    /// is the fixed one written with it. Nothing is transmitted before the first
    /// [`RawSession::exchange`], and the adapter is not a node on the bus until then.
    ///
    /// If any of this fails, the setup is undone before the error is returned: adaptive
    /// timing put back if it was touched, the filters cleared, the hardware filter
    /// given back, the protocol closed and the protocol that was selected before
    /// selected again. The error is the first thing that went wrong. If the adapter
    /// does not confirm every line of that, every later call returns
    /// [`Error::AdapterReset`] without writing anything until
    /// [`Adapter::reinitialise`] has succeeded.
    ///
    /// The adapter stores the preset it is given, and a restarted adapter comes back on
    /// its stored preset. For as long as the session lasts that is the raw one.
    /// [`RawSession::close`] selects the earlier protocol again.
    pub fn raw_session(
        &mut self,
        sanction: RawSanction,
        limit: Duration,
    ) -> Result<RawSession<'_>> {
        self.refuse_after_a_lost_session()?;
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let Some(selected) = self.protocol else {
            return Err(Error::RequestRefused(
                "no protocol selected: select one first, so that the adapter can be given it \
                 back as its stored preset after the session"
                    .into(),
            ));
        };
        let header = sanction.first_transmit_id()?;
        if limit.is_zero() || limit > LONGEST_SESSION {
            return Err(Error::RequestRefused(format!(
                "{limit:?}: a session lasts more than nothing and at most 10 minutes"
            )));
        }
        let Some(adaptive_timing) = self.adaptive_timing else {
            return Err(Error::RequestRefused(
                "the adapter did not confirm the last setting of its adaptive timing, so it \
                 could not be put back after the session: set it again first"
                    .into(),
            ));
        };
        // No request may go out on the raw preset: until the protocol that was selected
        // has been selected again, none is. The preset is changed and changed back, so
        // what was shown about the frames of a request has to be shown again.
        self.protocol = None;
        self.configured = None;
        self.framing = FramingProof::default();
        // A timeout the adapter confirmed is not relied on across this.
        self.confirmed_timeout_ms = None;
        let mut timing_touched = false;
        let entered = self.enter_raw_session(&sanction, header, &mut timing_touched);
        if !self.ready {
            // The adapter restarted. Nothing more is written to it.
            return Err(entered.err().unwrap_or(Error::AdapterReset));
        }
        let Err(first) = entered else {
            self.in_raw_session = Some(sanction.protocol());
            return Ok(RawSession::entered(
                self,
                sanction,
                selected,
                adaptive_timing,
                header,
                limit,
            ));
        };
        match self.leave_raw_preset(selected, timing_touched.then_some(adaptive_timing)) {
            Ok(()) => {
                self.protocol = Some(selected);
                Err(first)
            }
            Err(left) => {
                self.ready = false;
                Err(match left {
                    Error::AdapterReset => Error::AdapterReset,
                    _ => first,
                })
            }
        }
    }

    /// Puts the adapter on the raw preset of `sanction`, hears the bus, and sets the
    /// answer filters, the transmit identifier and adaptive timing off. `timing_touched`
    /// is set before the line that turns adaptive timing off is written.
    fn enter_raw_session(
        &mut self,
        sanction: &RawSanction,
        header: CanId,
        timing_touched: &mut bool,
    ) -> Result<()> {
        self.prepare()?;
        let before = self.channel.resynchronisations();
        let not_idle = || Error::UnexpectedReply {
            command: "setup for a raw session".into(),
            reply: Detail::words("the adapter would not stay idle while being set up"),
        };
        let protocol = sanction.protocol();
        // An earlier request may have opened the bus, which makes the adapter a node
        // that acknowledges frames.
        self.expect_ok("STPC")?;
        self.expect_ok(&format!("STP {}", protocol.preset()))?;
        // The bit rate check: receive only, no acknowledgements, and every frame passes.
        self.expect_ok("STCMM 0")?;
        let open = protocol.id_bits().format_id(0);
        self.expect_ok(&format!("ATCM {open}"))?;
        self.expect_ok(&format!("ATCF {open}"))?;
        self.expect_ok("STFAC")?;
        self.expect_ok(&format!("STFPA {open}, {open}"))?;
        if self.channel.resynchronisations() != before {
            return Err(not_idle());
        }
        let command = format!("STM {BIT_RATE_CHECK_FRAMES}");
        // Only whether a frame was heard counts, once the check has ended.
        let monitored = self
            .channel
            .monitor(&command, BIT_RATE_CHECK_TIME, &mut |_| Flow::Continue);
        let monitored = self.note_restart(monitored)?;
        let fault_in = |(_, line): &(Duration, String)| {
            fault_on(line).filter(|fault| *fault != Fault::Stopped)
        };
        if let Some(fault) = monitored.lines.iter().find_map(fault_in) {
            return Err(self.fault(&command, fault));
        }
        let heard = frames_heard(&command, &monitored.lines, monitored.stopped_by_host)?;
        if heard == 0 && !sanction.accepts_a_quiet_bus() {
            return Err(Error::RequestRefused(format!(
                "no frame was heard on preset {} in {BIT_RATE_CHECK_TIME:?}: the bus is \
                 silent, or it runs at another bit rate, and nothing is transmitted on it",
                protocol.preset()
            )));
        }
        // From here to the first frame the adapter is not a node on the bus.
        self.expect_ok("STPC")?;
        self.expect_ok("STFAC")?;
        for filter in sanction.answer_filters() {
            self.expect_ok(&filter.command())?;
        }
        // Every frame names its identifier. The header is set so that a transmit line
        // which lost its beginning on the way, and is run as hex digits, goes to the
        // same identifier.
        self.expect_ok(&format!("ATSH {header}"))?;
        *timing_touched = true;
        self.expect_ok("ATAT0")?;
        if self.channel.resynchronisations() != before {
            return Err(not_idle());
        }
        Ok(())
    }

    /// Undoes the setup of a raw session: adaptive timing as `adaptive_timing` says, if
    /// it says anything, the filters cleared, the hardware filter given back to the
    /// protocol, the protocol closed, which ends the adapter's part in the bus, and
    /// `selected` selected again, which also makes it the stored preset.
    ///
    /// The lines count only if the adapter stayed idle from the first to the last.
    fn leave_raw_preset(
        &mut self,
        selected: Protocol,
        adaptive_timing: Option<bool>,
    ) -> Result<()> {
        self.prepare()?;
        let before = self.channel.resynchronisations();
        if let Some(on) = adaptive_timing {
            self.expect_ok(if on { "ATAT1" } else { "ATAT0" })?;
        }
        self.expect_ok("STFAC")?;
        self.expect_ok("ATCRA")?;
        self.expect_ok("STPC")?;
        self.expect_ok(&format!("STP {}", selected.preset()))?;
        if self.channel.resynchronisations() != before {
            return Err(Error::UnexpectedReply {
                command: "leaving a raw session".into(),
                reply: Detail::words("the adapter would not stay idle while the setup was undone"),
            });
        }
        Ok(())
    }

    /// Leaves a raw session that was entered. If the adapter does not confirm every
    /// line, the driver refuses everything until it is initialised again.
    pub(crate) fn leave_raw_session(
        &mut self,
        selected: Protocol,
        adaptive_timing: bool,
    ) -> Result<()> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        self.configured = None;
        match self.leave_raw_preset(selected, Some(adaptive_timing)) {
            Ok(()) => {
                self.in_raw_session = None;
                self.confirmed_timeout_ms = None;
                self.protocol = Some(selected);
                Ok(())
            }
            Err(left) => {
                self.ready = false;
                Err(left)
            }
        }
    }

    /// Gives up a raw session that was not closed: writes the one line that closes the
    /// protocol, so that the adapter stops acknowledging, without waiting for its
    /// reply, and refuses everything from here on until the adapter is initialised
    /// again. Nothing is written to an adapter that has restarted.
    pub(crate) fn abandon_raw_session(&mut self) {
        if self.ready {
            // Best effort: there is nobody to report a failure to.
            let _ = self.channel.close_protocol_unanswered();
        }
        self.ready = false;
    }

    /// Sets the identifier that a line of hex digits would be sent on, during a raw
    /// session, to the identifier of the frame about to be sent.
    pub(crate) fn set_raw_header(&mut self, id: CanId) -> Result<()> {
        self.expect_ok(&format!("ATSH {id}"))
    }

    /// Writes one raw CAN frame to the adapter for transmission and returns the lines
    /// of the reply, without the adapter's fault messages, and how long after the line
    /// was written the reply was complete.
    ///
    /// This is the only function that sends a raw frame. It takes a frame that a
    /// sanction has admitted ([`Admitted`]), a value that only the module of the
    /// sanction can make, so it cannot be called with bytes of anyone's choosing, from
    /// inside the crate or outside. [`RawSession::exchange`] is its caller.
    ///
    /// Refused, before anything is written, unless the adapter is in a raw session on
    /// the preset the frame was admitted for, the identifier is as long as that
    /// preset's and the frame has 1 to 8 bytes. The adapter itself answers `OK` to an
    /// identifier of the other length.
    pub(crate) fn transmit_raw(&mut self, frame: &Admitted<'_>) -> Result<(Vec<String>, Duration)> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let (protocol, id, window) = (frame.protocol(), frame.id(), frame.window());
        // Whether the session itself still exists cannot be asked here: the adapter
        // holds no handle on it. It need not be. A session borrows the adapter for as
        // long as it exists, so while one does, this function is reached through it
        // and through nothing else. Once it is gone without a confirmed leave, every
        // public entry point refuses, and no code outside the module of the sanction
        // can hold a frame to call this with.
        if self.in_raw_session != Some(protocol) {
            return Err(Error::RequestRefused(format!(
                "the adapter is not in a raw session on preset {}",
                protocol.preset()
            )));
        }
        if id.bits() != protocol.id_bits() {
            return Err(Error::RequestRefused(format!(
                "{id} is a {} identifier and preset {} transmits with {} ones",
                id.bits(),
                protocol.preset(),
                protocol.id_bits()
            )));
        }
        if !(1..=8).contains(&frame.data().len()) {
            return Err(Error::RequestRefused(format!(
                "a frame of {} bytes: a frame has 1 to 8",
                frame.data().len()
            )));
        }
        let window_ms = match u16::try_from(window.as_millis()) {
            Ok(milliseconds) if milliseconds > 0 => milliseconds,
            _ => {
                return Err(Error::RequestRefused(format!(
                    "{window:?}: a response window is 1 to 65535 ms"
                )))
            }
        };
        let patience = Patience {
            silence: window + self.host_timing.slack,
            limit: self.host_timing.limit.max(window + self.host_timing.slack),
        };
        let started = self.channel.now();
        let sent = self.channel.raw_transmit(frame, window_ms, patience);
        let lines = self.note_restart(sent)?;
        let at = self.channel.now() - started;
        let command = format!("raw frame to {id}");
        if lines.iter().any(|line| line.starts_with("SEARCHING")) {
            // The adapter is hunting for a protocol, so it is not set up as this driver
            // left it.
            self.ready = false;
            return Err(Error::AdapterReset);
        }
        let fault_in = |line: &String| fault_on(line).filter(|fault| *fault != Fault::NoData);
        if let Some(fault) = lines.iter().find_map(fault_in) {
            return Err(self.fault(&command, fault));
        }
        Ok((lines, at))
    }

    /// Writes the one request that changes a control unit, once, and says what became
    /// of it.
    ///
    /// This is the only function that sends a request which is not a [`ReadRequest`].
    /// It takes a [`WriteRequest`], a value that only the executor of the write module
    /// can make, from a plan that was confirmed, so it cannot be called with bytes of
    /// anyone's choosing, from inside the crate or outside.
    ///
    /// An error means that nothing was written. The request is refused, before
    /// anything is written, unless all of this holds:
    ///
    /// - the adapter is initialised, has not been seen to restart and is in no raw
    ///   session, and a protocol is selected whose identifiers are as long as the
    ///   target's;
    /// - the target is one control unit, and the request fits one frame;
    /// - the adapter is set up for exactly this target, by the reads that came before,
    ///   and has not had to be resynchronised since. It is never set up here: a setup
    ///   between the last read and the write would be a line the unit's identity was
    ///   not read through;
    /// - an answer has shown that the adapter puts the ISO 15765-2 length byte in
    ///   front of a request of one frame (the framing proof);
    /// - adaptive timing is off, so that the response timeout is the wait after every
    ///   frame;
    /// - the adapter has answered `OK` to a response timeout (`STPTO`) equal to the
    ///   request's window since it was initialised. The line carries no timeout of its
    ///   own (`t:`), so the adapter waits that one;
    /// - the line is idle.
    ///
    /// Once the line has been written there is no error, only an answer, and the
    /// request is never written again: it is taken by value and used up here.
    pub(crate) fn send_write(&mut self, request: WriteRequest) -> Result<WriteAnswer> {
        self.refuse_after_a_lost_session()?;
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let refused = |why: String| Err(Error::RequestRefused(why));
        let target = *request.target();
        let Some(protocol) = self.protocol else {
            return refused("no protocol selected".into());
        };
        if target.id_bits() != protocol.id_bits() {
            return refused(format!(
                "the target {} has {} identifiers and the selected protocol has {}",
                target.request,
                target.id_bits(),
                protocol.id_bits()
            ));
        }
        let Responders::One(response) = target.responders else {
            return refused(format!(
                "a write goes to one control unit, never to the functional address {}",
                target.request
            ));
        };
        if !(1..=MAX_SINGLE_FRAME).contains(&request.bytes().len()) {
            return refused(format!(
                "a write of {} bytes: it has to fit one frame",
                request.bytes().len()
            ));
        }
        if self.configured != Some((target, self.channel.resynchronisations())) {
            return refused(format!(
                "the adapter is not set up for {} by a read that came before, or it has \
                 been resynchronised since",
                target.request
            ));
        }
        if !self.framing.single_frame {
            return Err(Error::FramingUnproven(format!(
                "a write to {}: no answer has shown yet that the adapter puts the ISO \
                 15765-2 length byte in front of a request",
                target.request
            )));
        }
        if self.adaptive_timing != Some(false) {
            return refused(
                "adaptive timing is not off, so the response timeout would not be the \
                 wait after every frame"
                    .into(),
            );
        }
        let timeout_ms = match u16::try_from(request.window().as_millis()) {
            Ok(milliseconds) if milliseconds > 0 => milliseconds,
            _ => {
                return refused(format!(
                    "{:?}: a response timeout is 1 to 65535 ms",
                    request.window()
                ))
            }
        };
        // The line carries no timeout: the adapter waits the one it confirmed.
        if self.confirmed_timeout_ms != Some(timeout_ms) {
            return refused(format!(
                "the adapter has not confirmed a response timeout of {timeout_ms} ms \
                 (`STPTO`) since it was initialised, and the line of a write carries none"
            ));
        }
        // The adapter is silent for at most its window before a frame and after one.
        // An answer that comes at the cap is followed by one more window before the
        // prompt, so the host gives the adapter the cap, the window and its slack.
        let silence = request.window() + self.host_timing.slack;
        let patience = Patience {
            silence,
            limit: request.cap() + silence,
        };
        let written = self.channel.write_once(&request, patience);
        let written = self.note_restart(written)?;
        // Whatever comes back, the setup is not relied on again without a fresh one.
        self.configured = None;
        let service = request.bytes()[0];
        let bits = target.id_bits();
        // The last frame of the unit is its "response pending" to the request: a
        // single frame `7F`, the service, `78`. The adapter's own lines and frames of
        // other identifiers do not count.
        let pending_last = |lines: &[String]| {
            lines
                .iter()
                .filter_map(|line| CanFrame::parse_line(line, bits).ok())
                .rfind(|frame| frame.id == response.raw())
                .is_some_and(|frame| frame.data.get(..4) == Some(&[0x03, 0x7F, service, 0x78][..]))
        };
        // `stopped`: the adapter stopped listening in a way of its own (it searched,
        // restarted or printed an error message), so the unit may still be at work
        // whatever it was heard to say.
        let unknown = |what: &'static str, lines: &[String], stopped: bool| WriteAnswer::Unknown {
            hex_digits_echoed: false,
            what,
            reply: Detail::quote_lines(lines),
            at_work: stopped || pending_last(lines),
        };
        let lines = match written {
            WriteLine::Ran(lines) => lines,
            WriteLine::RefusedWhole => {
                self.ready = false;
                return Ok(WriteAnswer::RefusedWhole);
            }
            WriteLine::Unknown {
                hex_digits_echoed,
                what,
                reply,
            } => {
                // The adapter may have restarted, and is not used again before it has
                // been initialised. It stopped listening in a way of its own, or gave
                // no prompt: the unit may still be at work.
                self.ready = false;
                return Ok(WriteAnswer::Unknown {
                    hex_digits_echoed,
                    what,
                    reply,
                    at_work: true,
                });
            }
        };
        if lines.iter().any(|line| line.starts_with("SEARCHING")) {
            self.ready = false;
            return Ok(unknown(
                "the adapter searched for a protocol, so it was not set up as it was left",
                &lines,
                true,
            ));
        }
        if lines
            .iter()
            .any(|line| fault_on(line) == Some(Fault::LowVoltageReset))
        {
            self.ready = false;
            return Ok(unknown(
                "the adapter reported a low voltage reset",
                &lines,
                true,
            ));
        }
        if lines.len() == 1 && Fault::from_line(&lines[0]) == Some(Fault::NoData) {
            return Ok(WriteAnswer::NoAnswer);
        }
        if lines.is_empty() || lines.iter().any(|line| fault_on(line).is_some()) {
            return Ok(unknown(
                "the adapter printed an error message, or nothing, in answer to the write",
                &lines,
                true,
            ));
        }
        let mut frames = Vec::new();
        for line in &lines {
            let Ok(frame) = CanFrame::parse_line(line, target.id_bits()) else {
                return Ok(unknown(
                    "a line of the answer is not a whole frame",
                    &lines,
                    false,
                ));
            };
            if frame.id != response.raw() {
                return Ok(unknown(
                    "a frame from an identifier that is not the control unit's",
                    &lines,
                    false,
                ));
            }
            frames.push(frame);
        }
        match reassemble(&frames) {
            Ok(messages) => Ok(WriteAnswer::Messages(messages)),
            Err(_) => Ok(unknown(
                "the frames of the answer do not make whole messages",
                &lines,
                false,
            )),
        }
    }

    /// How long the adapter has been told to wait for answers, in milliseconds.
    pub(crate) fn response_timeout_ms(&self) -> u16 {
        self.response_timeout_ms
    }

    /// Whether adaptive timing is on, or `None` when the adapter did not confirm the
    /// last setting of it.
    pub(crate) fn adaptive_timing(&self) -> Option<bool> {
        self.adaptive_timing
    }

    /// Stops the driver until the adapter has been initialised again: something was
    /// left on the adapter that the driver did not put there for the next caller.
    pub(crate) fn stop_until_reinitialised(&mut self) {
        self.ready = false;
    }

    /// The protocol that is selected, if one is.
    pub(crate) fn selected_protocol(&self) -> Option<Protocol> {
        self.protocol
    }

    /// Waits for `time` and requires the line to stay silent for all of it. Any byte
    /// that arrives unprompted is an error, and the next command resynchronises first.
    pub(crate) fn stay_idle_for(&mut self, time: Duration) -> Result<()> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        let waited = self.channel.wait_in_silence(time);
        self.note_restart(waited)
    }

    /// Refuses, and stops the driver, if the adapter is still set up for a raw session
    /// that no longer exists: one that was leaked, so that neither `close` nor `Drop`
    /// ran. The adapter may still be a node on the bus, on the raw preset, with the
    /// session's filters and timing. Nothing is written to it until
    /// [`Adapter::reinitialise`], whose reset puts all of that back.
    fn refuse_after_a_lost_session(&mut self) -> Result<()> {
        if self.in_raw_session.is_some() {
            self.ready = false;
            return Err(Error::AdapterReset);
        }
        Ok(())
    }

    /// Takes the framing as proven without an answer, for tests of other things whose
    /// requests the proof would stand in front of. It exists only in the tests of this
    /// crate. Among the tests of the proof itself one uses it, to show what the rule
    /// prevents: the request the rule is for, sent to an adapter that generates no
    /// control bytes.
    #[cfg(test)]
    pub(crate) fn take_framing_as_proven(&mut self) {
        self.framing = FramingProof {
            single_frame: true,
            segmented: true,
        };
    }

    /// Whether the adapter is initialised and has not been seen to restart.
    pub(crate) fn is_ready(&self) -> bool {
        self.ready
    }

    /// The time on the clock of the link.
    pub(crate) fn now(&self) -> std::time::Instant {
        self.channel.now()
    }

    /// How many times the channel has had to resynchronise.
    pub(crate) fn resynchronisations(&self) -> u64 {
        self.channel.resynchronisations()
    }

    /// How long the adapter is waited for during `request`. While it transmits a long
    /// request the adapter may print nothing, so the time that can take is allowed for on
    /// top of the wait for answers.
    fn request_patience(&self, request: &ReadRequest) -> Patience {
        let patience = self
            .host_timing
            .patience(Duration::from_millis(u64::from(self.response_timeout_ms)));
        let transmit = transmit_allowance(request.bytes().len());
        Patience {
            silence: patience.silence + transmit,
            limit: patience.limit + transmit,
        }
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
        match lines.iter().find_map(|line| fault_on(line)) {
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
        if let Some(fault) = lines.iter().find_map(|line| fault_on(line)) {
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

/// Whether `request` does not fit one frame, so that the adapter has to segment it.
fn is_long(request: &ReadRequest) -> bool {
    request.bytes().len() > MAX_SINGLE_FRAME
}

/// Whether `message` is an answer that a control unit can only have given if it took
/// `request` as it was meant, with its first byte as the service.
///
/// Without the protocol control bytes, a request that the driver sends unproven reaches
/// no control unit as a message at all, or (`01 00`) as service 00. Neither draws a
/// positive response to the request's service, nor a negative response that names it.
/// The second byte of a positive response is compared as well, where the request has
/// one: every service on the read-only list that takes a parameter echoes the first
/// one, or for a few KWP2000 services answers with something else there, in which case
/// the answer proves nothing and nothing is lost but the proof.
fn proves_framing(request: &ReadRequest, message: &Message) -> bool {
    let asked = request.bytes();
    match &message.data[..] {
        [0x7F, service, _] => *service == asked[0],
        [service, rest @ ..] if *service == asked[0] + 0x40 => match asked.get(1) {
            Some(parameter) => rest.first() == Some(parameter),
            None => true,
        },
        _ => false,
    }
}

/// Why `request` to `target` is not sent while the framing is unproven.
fn unproven(target: &CanTarget, request: &ReadRequest) -> String {
    let bytes: Vec<String> = request
        .bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let bytes = bytes.join(" ");
    if is_long(request) {
        format!(
            "`{bytes}` to {}: no answer has shown yet that the adapter segments a request \
             longer than one frame with the ISO 15765-2 control bytes, and cut into frames \
             without them part of this request could be read as another one. Send a long \
             request first with no byte from 01 to 07 and no byte 10 in it, and have it \
             answered",
            target.request
        )
    } else {
        format!(
            "`{bytes}` to {}: no answer has shown yet that the adapter puts the ISO 15765-2 \
             length byte in front of a request, and without it a control unit would read \
             `{}` as a single frame of {} byte(s) and act on what follows. Send `01 00` \
             first, or another request that would do nothing unframed, and have it \
             answered",
            target.request,
            &bytes[..2],
            request.bytes()[0] & 0x0F
        )
    }
}

/// The command that sends `request` to `target`: `STPX`, which takes the transmit
/// identifier (`h:`) and the data (`d:`) together, for a request of any length.
///
/// A request is never written as a bare line of hex digits. Such a line is what an
/// adapter on its defaults broadcasts on the functional address, and nothing can be added
/// to it that is not a digit. `STPX` names the identifier the request goes to in the same
/// command as the data, and the channel ends the line with the terminator. The command
/// also turns the adapter's transmit segmentation on for the one message, so a request
/// longer than one frame needs no setting (`STCSEGT`) that a restart would turn off.
fn request_command(target: &CanTarget, request: &ReadRequest) -> String {
    let bytes: String = request
        .bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    format!("STPX h:{}, d:{bytes}", target.request)
}

/// The fault message on a reply line, standing alone or after a frame.
fn fault_on(line: &str) -> Option<Fault> {
    Fault::from_line(line).or_else(|| Fault::from_line_suffix(line))
}

/// The longest the adapter can take to transmit a request of `length` bytes without
/// printing anything: nothing for a single frame. For a longer request, each consecutive
/// frame can be preceded by a wait for a flow control frame (a control unit may ask for
/// blocks of one frame, so a flow control frame comes after the first frame and after every
/// consecutive frame but the last) and by the longest separation a control unit can ask
/// for.
fn transmit_allowance(length: usize) -> Duration {
    if length <= MAX_SINGLE_FRAME {
        return Duration::ZERO;
    }
    // The first frame carries six bytes and each consecutive frame seven.
    let consecutive = (length - 6).div_ceil(7) as u32;
    (FLOW_CONTROL_WAIT + LONGEST_SEPARATION) * consecutive
}

fn unexpected(command: &str, lines: &[String]) -> Error {
    Error::UnexpectedReply {
        command: command.into(),
        reply: Detail::quote_lines(lines),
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
    fn the_host_allows_for_the_time_a_long_request_takes_to_transmit() {
        assert_eq!(LONGEST_SEPARATION, Duration::from_millis(127));
        assert_eq!(FLOW_CONTROL_WAIT, Duration::from_millis(75));
        for length in 0..=7 {
            assert_eq!(transmit_allowance(length), Duration::ZERO, "{length}");
        }
        // Bytes, then the consecutive frames they take after the six in the first frame:
        // a wait for a flow control frame and a separation before each.
        for (length, consecutive) in [
            (8usize, 1u64),
            (9, 1),
            (13, 1),
            (14, 2),
            (15, 2),
            (33, 4),
            (63, 9),
            (65, 9),
            (69, 9),
            (70, 10),
        ] {
            assert_eq!(
                transmit_allowance(length),
                Duration::from_millis((75 + 127) * consecutive),
                "{length}"
            );
        }
        // The longest request: 1818 ms on top of the wait for answers.
        assert_eq!(transmit_allowance(65), Duration::from_millis(1818));
    }

    #[test]
    fn every_request_is_one_command_that_names_its_identifier() {
        let engine =
            CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap()).unwrap();
        let short = ReadRequest::new(&[0x22, 0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87]).unwrap();
        assert_eq!(
            request_command(&engine, &short),
            "STPX h:7E0, d:22F190F18CF187"
        );
        let one_byte = ReadRequest::new(&[0x03]).unwrap();
        assert_eq!(
            request_command(&CanTarget::obd_functional(), &one_byte),
            "STPX h:7DF, d:03"
        );
        assert_eq!(
            request_command(&CanTarget::obd_functional_29bit(), &one_byte),
            "STPX h:18DB33F1, d:03"
        );
        let long =
            ReadRequest::new(&[0x22, 0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87, 0xF1, 0x89]).unwrap();
        assert_eq!(
            request_command(&engine, &long),
            "STPX h:7E0, d:22F190F18CF187F189"
        );
        let extended = CanTarget::physical(extended(0x18DA10F1), extended(0x18DAF110)).unwrap();
        assert_eq!(
            request_command(&extended, &long),
            "STPX h:18DA10F1, d:22F190F18CF187F189"
        );
        // The longest command line is well inside what the channel sends.
        let longest = ReadRequest::new(&[0x22; 65]).unwrap();
        assert_eq!(request_command(&extended, &longest).len(), 149);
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

#[cfg(all(test, feature = "serial"))]
mod recording_tests {
    use super::*;
    use crate::recording::replay::ReplayLink;

    #[test]
    fn nothing_is_sent_when_the_recording_cannot_be_started() {
        let existing =
            std::env::temp_dir().join(format!("obdkit-existing-{}.rec", std::process::id()));
        std::fs::write(&existing, "kept").unwrap();
        // The replay of an empty recording fails the test on the first byte written.
        let link = ReplayLink::new("nothing", "obdkit-stn recording 1 scrubbed\n");
        // A recording is never written over a file that is already there.
        match Adapter::recording_to(Box::new(link), &existing) {
            Err(Error::Io(error)) => assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists),
            Err(other) => panic!("expected an I/O error, got {other:?}"),
            Ok(_) => panic!("started a recording over an existing file"),
        }
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "kept");
        std::fs::remove_file(&existing).unwrap();
    }

    #[test]
    fn an_adapter_opened_with_a_recording_writes_it_to_the_file() {
        let file = std::env::temp_dir().join(format!("obdkit-new-{}.rec", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let fixture = include_str!("../tests/fixtures/info.rec");
        let link = ReplayLink::new("info", fixture);
        let mut adapter = Adapter::recording_to(Box::new(link), &file).unwrap();
        adapter.identity().unwrap();
        adapter.voltage().unwrap();
        adapter.protocol_description().unwrap();
        drop(adapter);
        let recorded = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(recorded.starts_with("obdkit-stn recording 1 raw\n# Raw: "));
        // Every entry is recorded again. Reads keep their times; a write is stamped just
        // before the replay takes it, so only its direction and bytes are compared.
        let entries = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|line| line.starts_with(|first: char| first.is_ascii_digit()))
                .map(|line| match line.split_once(" tx ") {
                    Some((_, bytes)) => format!("tx {bytes}"),
                    None => line.to_owned(),
                })
                .collect()
        };
        assert_eq!(entries(&recorded), entries(fixture));
    }
}
