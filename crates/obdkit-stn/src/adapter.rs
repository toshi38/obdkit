//! Typed operations on an adapter.

use crate::channel::Channel;
use crate::error::{Error, Fault, Result};
use crate::isotp::{reassemble, CanFrame, Message};
use crate::link::Link;
#[cfg(feature = "serial")]
use crate::link::SerialLink;
use crate::request::ReadRequest;
use std::fmt;
use std::time::Duration;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Slack added to the adapter's own response timeout when waiting for a request to finish.
const REQUEST_SLACK: Duration = Duration::from_secs(2);
/// The adapter's power-on response timeout in milliseconds.
const DEFAULT_RESPONSE_TIMEOUT_MS: u16 = 102;
/// How many times a target setup is started before giving up on an adapter that keeps
/// needing to be resynchronised.
const SETUP_ATTEMPTS: usize = 3;
/// 11-bit diagnostic identifiers lie in this range.
const DIAGNOSTIC_IDS: std::ops::RangeInclusive<u32> = 0x700..=0x7FF;
const OBD_FUNCTIONAL_REQUEST: u32 = 0x7DF;
const OBD_RESPONSES: std::ops::RangeInclusive<u32> = 0x7E8..=0x7EF;

/// An 11-bit CAN identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CanId(u32);

impl CanId {
    /// `None` if `id` is above 7FF.
    pub fn new(id: u32) -> Option<CanId> {
        (id <= 0x7FF).then_some(CanId(id))
    }

    /// The identifier value.
    pub fn raw(self) -> u32 {
        self.0
    }
}

impl fmt::Display for CanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:03X}", self.0)
    }
}

/// Which identifiers may answer a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Responders {
    /// Exactly one control unit, answering on this identifier.
    One(CanId),
    /// The legislated OBD response identifiers, 7E8 to 7EF.
    ObdFunctional,
}

impl Responders {
    /// Whether an answer from `id` belongs to this set.
    pub fn accepts(self, id: u32) -> bool {
        match self {
            Responders::One(response) => response.raw() == id,
            Responders::ObdFunctional => OBD_RESPONSES.contains(&id),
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
    /// Both must be diagnostic identifiers (700 to 7FF) and differ. The functional address
    /// 7DF is refused here; use [`CanTarget::obd_functional`].
    pub fn physical(request: CanId, response: CanId) -> Result<CanTarget> {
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
        Ok(CanTarget {
            request,
            responders: Responders::One(response),
        })
    }

    /// The legislated OBD functional address: request 7DF, answers from 7E8 to 7EF.
    pub fn obd_functional() -> CanTarget {
        CanTarget {
            request: CanId(OBD_FUNCTIONAL_REQUEST),
            responders: Responders::ObdFunctional,
        }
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

/// An ISO 15765 protocol preset with 11-bit identifiers: which transceiver and bit rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// High speed CAN (OBD pins 6 and 14) at 500 kbps.
    HsCan500Kbps,
    /// High speed CAN at 250 kbps.
    HsCan250Kbps,
    /// Medium speed CAN (OBD pins 3 and 11) at 125 kbps.
    MsCan125Kbps,
}

impl Protocol {
    /// The preset number taken by the adapter's `STP` command.
    pub fn preset(self) -> u8 {
        match self {
            Protocol::HsCan500Kbps => 33,
            Protocol::HsCan250Kbps => 35,
            Protocol::MsCan125Kbps => 53,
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
        };
        adapter.reinitialise()?;
        Ok(adapter)
    }

    /// Resets the adapter's settings and sets every one this driver depends on: echo off, no
    /// line feeds, no spaces, headers on, no length digit, CAN formatting, flow control and
    /// adaptive timing on. Fails if the device is not an STN adapter.
    ///
    /// The selected protocol is forgotten: call [`Adapter::set_protocol`] again.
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
            "ATE0", "ATL0", "ATS0", "ATH1", "ATD0", "ATCAF1", "ATCFC1", "ATAT1",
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
    pub fn set_response_timeout(&mut self, milliseconds: u16) -> Result<()> {
        if milliseconds == 0 {
            return Err(Error::InvalidCommand(
                "a response timeout of 0 means wait forever".into(),
            ));
        }
        self.expect_ok(&format!("STPTO {milliseconds}"))?;
        self.response_timeout_ms = milliseconds;
        Ok(())
    }

    /// Closes the protocol, releasing the bus. The next request opens it again.
    pub fn close_protocol(&mut self) -> Result<()> {
        self.configured = None;
        self.expect_ok("STPC")
    }

    /// Sends a read-only diagnostic request and returns every complete answer.
    ///
    /// No answer at all is `Ok` with an empty list. Anything else that is not a set of
    /// complete answers from the target is an error: a fault reported by the adapter, a
    /// frame from an identifier outside the target, or frames that do not form complete
    /// messages. After any error the target is set up afresh on the next request.
    pub fn can_request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> Result<Vec<Message>> {
        if !self.ready {
            return Err(Error::AdapterReset);
        }
        if self.protocol.is_none() {
            return Err(Error::RequestRefused("no protocol selected".into()));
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
        // be set up as it was left. The setup must also complete without one.
        let mut attempts = 0;
        while self.configured != Some((*target, self.channel.resynchronisations())) {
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
        let timeout = Duration::from_millis(u64::from(self.response_timeout_ms)) + REQUEST_SLACK;
        let sent = self.channel.command_if_idle(&command, timeout);
        let lines = self.note_restart(sent)?;

        let mut frames = Vec::new();
        for line in &lines {
            match Fault::from_line(line).or_else(|| Fault::from_line_suffix(line)) {
                Some(Fault::NoData) => {}
                Some(fault) => return Err(self.fault(&command, fault)),
                None if line.starts_with("SEARCHING") => {
                    // The adapter is hunting for a protocol, so it is not set up as this
                    // driver left it.
                    self.ready = false;
                    return Err(Error::AdapterReset);
                }
                None => {
                    let frame = CanFrame::parse_line(line)?;
                    if !target.responders.accepts(frame.id) {
                        return Err(Error::UnexpectedReply {
                            command,
                            reply: format!(
                                "frame from {:03X}, which is not part of the target",
                                frame.id
                            ),
                        });
                    }
                    frames.push(frame);
                }
            }
        }
        reassemble(&frames)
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
                self.expect_ok(&format!("STFFCA {response}, 7FF"))?;
                self.expect_ok(&format!("STCFCPA {request}, {response}"))?;
            }
            Responders::ObdFunctional => {
                // With no address pairs set, the adapter sends each flow control frame on
                // the answering identifier minus 8: 7E0 to 7E7 for these answers.
                self.expect_ok("STFFCA 7E8, 7F8")?;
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
    fn responders_accept_only_their_own_identifiers() {
        let one = Responders::One(CanId::new(0x7AE).unwrap());
        assert!(one.accepts(0x7AE));
        assert!(!one.accepts(0x7AF) && !one.accepts(0x7A6));
        let functional = CanTarget::obd_functional();
        assert_eq!(functional.request_id().raw(), 0x7DF);
        for id in 0..=0x7FFu32 {
            assert_eq!(
                functional.responders().accepts(id),
                (0x7E8..=0x7EF).contains(&id),
                "{id:03X}"
            );
        }
    }

    #[test]
    fn presets_match_the_adapter_manual() {
        assert_eq!(Protocol::HsCan500Kbps.preset(), 33);
        assert_eq!(Protocol::HsCan250Kbps.preset(), 35);
        assert_eq!(Protocol::MsCan125Kbps.preset(), 53);
    }
}
