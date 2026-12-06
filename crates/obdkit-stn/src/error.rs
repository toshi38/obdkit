//! Errors.

use std::fmt;
use std::io;

/// An error or status message printed by the adapter in place of, or after, data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// `?`: the adapter did not accept the command.
    UnknownCommand,
    /// `NO DATA`: nothing answered before the timeout.
    NoData,
    /// `CAN ERROR`: trouble transmitting or receiving on CAN, for example no bus connected.
    CanError,
    /// `BUS BUSY`: no idle bus state seen before the transmit timeout.
    BusBusy,
    /// `BUS ERROR`: the bus voltage did not change as expected when transmitting.
    BusError,
    /// `BUFFER FULL`: the adapter ran out of memory for incoming messages.
    BufferFull,
    /// `DATA ERROR`: a malformed response.
    DataError,
    /// `<DATA ERROR`: the response it follows failed its checksum.
    ResponseChecksum,
    /// `<RX ERROR`: the CAN peripheral saw an error in a received message.
    RxError,
    /// `FB ERROR`: the transmitter state did not match what the receiver saw.
    FeedbackError,
    /// `FC RX TIMEOUT`: the control unit sent no flow control frame in time while the
    /// adapter was transmitting a request longer than one frame.
    FlowControlTimeout,
    /// `OUT OF MEMORY`: the adapter has no memory for the operation, for example for the
    /// message it was asked to send.
    OutOfMemory,
    /// `STOPPED`: a character sent to the adapter interrupted the command.
    Stopped,
    /// `UNABLE TO CONNECT`: no protocol detected.
    UnableToConnect,
    /// `UART RX OVERFLOW`.
    UartOverflow,
    /// `LV RESET`: the adapter restarted after its supply voltage dropped.
    LowVoltageReset,
    /// `ACT ALERT` or `LP ALERT`: the adapter is about to enter a low power mode.
    PowerAlert,
}

impl Fault {
    /// Recognises a whole reply line as a fault message.
    pub fn from_line(line: &str) -> Option<Fault> {
        Some(match line.trim().trim_start_matches('!') {
            "?" => Fault::UnknownCommand,
            "NO DATA" => Fault::NoData,
            "CAN ERROR" => Fault::CanError,
            "BUS BUSY" => Fault::BusBusy,
            "BUS ERROR" => Fault::BusError,
            "BUFFER FULL" => Fault::BufferFull,
            "DATA ERROR" => Fault::DataError,
            "<DATA ERROR" => Fault::ResponseChecksum,
            "<RX ERROR" => Fault::RxError,
            "FB ERROR" => Fault::FeedbackError,
            "FC RX TIMEOUT" => Fault::FlowControlTimeout,
            "OUT OF MEMORY" => Fault::OutOfMemory,
            "STOPPED" => Fault::Stopped,
            "UNABLE TO CONNECT" => Fault::UnableToConnect,
            "UART RX OVERFLOW" => Fault::UartOverflow,
            "LV RESET" => Fault::LowVoltageReset,
            "ACT ALERT" | "LP ALERT" => Fault::PowerAlert,
            _ => return None,
        })
    }

    /// Recognises a fault appended to a data line, as in `7E8 06 41 00 <RX ERROR`.
    pub fn from_line_suffix(line: &str) -> Option<Fault> {
        let line = line.trim_end();
        ["<DATA ERROR", "<RX ERROR", "BUFFER FULL"]
            .iter()
            .find(|suffix| line.ends_with(*suffix))
            .and_then(|suffix| Fault::from_line(suffix))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Fault::UnknownCommand => "the adapter rejected the command",
            Fault::NoData => "no response before the timeout",
            Fault::CanError => "CAN error (is the adapter connected to a powered bus?)",
            Fault::BusBusy => "bus busy",
            Fault::BusError => "bus error",
            Fault::BufferFull => "adapter buffer full",
            Fault::DataError => "malformed response",
            Fault::ResponseChecksum => "response failed its checksum",
            Fault::RxError => "CAN receive error (wrong bit rate?)",
            Fault::FeedbackError => "transmitter feedback error",
            Fault::FlowControlTimeout => "no flow control frame received",
            Fault::OutOfMemory => "adapter out of memory",
            Fault::Stopped => "command interrupted",
            Fault::UnableToConnect => "unable to detect a protocol",
            Fault::UartOverflow => "adapter UART receive overflow",
            Fault::LowVoltageReset => "adapter reset after a supply voltage drop",
            Fault::PowerAlert => "adapter is about to enter low power mode",
        })
    }
}

/// Anything that can go wrong in this crate.
#[derive(Debug)]
pub enum Error {
    /// The serial link failed.
    Io(io::Error),
    /// A command was refused before being sent because of what it contains.
    InvalidCommand(String),
    /// No prompt arrived in time.
    Timeout { command: String },
    /// The adapter answered with a fault message.
    Fault { command: String, fault: Fault },
    /// The adapter answered with something this driver does not understand.
    UnexpectedReply { command: String, reply: String },
    /// The request is not one this crate sends: not a read-only service, or the wrong size.
    RequestRefused(String),
    /// The request was not sent, because nothing has shown yet that the adapter puts the
    /// ISO 15765-2 protocol control bytes in front of a request on the selected
    /// protocol, and this request would be another one without them. A request that
    /// would do nothing without them has to be answered first: `01 00`, or any request
    /// for which [`ReadRequest::inert_if_unframed`](crate::ReadRequest::inert_if_unframed)
    /// holds. The text names the request and says which.
    FramingUnproven(String),
    /// The frames received do not form valid ISO 15765-2 messages.
    Reassembly(String),
    /// A control unit answered the first frame of a long request with a flow control frame
    /// whose status is "overflow": it has no room for a request of that length, and the
    /// request was not delivered. The text names the control unit and the frame.
    FlowControlOverflow(String),
    /// The adapter said `NO DATA` after a request longer than one frame. Unlike after a
    /// single frame this is not "nothing answered": the control unit may have refused or
    /// held back the request without the adapter printing its flow control frame, so the
    /// request may not have been delivered, or it took the request and did not answer.
    LongRequestUnanswered(String),
    /// The adapter restarted, losing its configuration. Nothing more is sent until
    /// `Adapter::reinitialise` succeeds.
    AdapterReset,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "serial link: {error}"),
            Error::InvalidCommand(why) => write!(f, "command not sent: {why}"),
            Error::Timeout { command } => write!(f, "`{command}`: no prompt from the adapter"),
            Error::Fault { command, fault } => write!(f, "`{command}`: {fault}"),
            Error::UnexpectedReply { command, reply } => {
                write!(f, "`{command}`: unexpected reply `{reply}`")
            }
            Error::RequestRefused(why) => write!(f, "request refused: {why}"),
            Error::FramingUnproven(why) => write!(f, "request not sent: {why}"),
            Error::Reassembly(why) => write!(f, "bad response framing: {why}"),
            Error::FlowControlOverflow(which) => {
                write!(f, "the control unit has no room for the request: {which}")
            }
            Error::LongRequestUnanswered(why) => write!(
                f,
                "no answer to a request longer than one frame, which may not have been \
                 delivered: {why}"
            ),
            Error::AdapterReset => {
                f.write_str("the adapter restarted and must be initialised again")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_message_in_the_manual_maps_to_its_own_fault() {
        let table = [
            ("?", Fault::UnknownCommand),
            ("NO DATA", Fault::NoData),
            ("CAN ERROR", Fault::CanError),
            ("BUS BUSY", Fault::BusBusy),
            ("BUS ERROR", Fault::BusError),
            ("BUFFER FULL", Fault::BufferFull),
            ("DATA ERROR", Fault::DataError),
            ("<DATA ERROR", Fault::ResponseChecksum),
            ("<RX ERROR", Fault::RxError),
            ("FB ERROR", Fault::FeedbackError),
            ("FC RX TIMEOUT", Fault::FlowControlTimeout),
            ("OUT OF MEMORY", Fault::OutOfMemory),
            ("STOPPED", Fault::Stopped),
            ("UNABLE TO CONNECT", Fault::UnableToConnect),
            ("UART RX OVERFLOW", Fault::UartOverflow),
            ("LV RESET", Fault::LowVoltageReset),
            ("ACT ALERT", Fault::PowerAlert),
            ("LP ALERT", Fault::PowerAlert),
        ];
        for (line, fault) in table {
            assert_eq!(Fault::from_line(line), Some(fault), "{line}");
            assert_eq!(
                Fault::from_line(&format!("  {line} ")),
                Some(fault),
                "{line} padded"
            );
        }
        assert_eq!(Fault::from_line("!ACT ALERT"), Some(Fault::PowerAlert));
        for line in ["", "OK", "7E8 06 41 00", "NO DATA 1", "CAN", "ERROR"] {
            assert_eq!(Fault::from_line(line), None, "{line:?}");
        }
    }

    #[test]
    fn faults_appended_to_a_data_line_are_recognised() {
        assert_eq!(
            Fault::from_line_suffix("7E8064100 <RX ERROR"),
            Some(Fault::RxError)
        );
        assert_eq!(
            Fault::from_line_suffix("7E8064100<DATA ERROR"),
            Some(Fault::ResponseChecksum)
        );
        assert_eq!(
            Fault::from_line_suffix("7E8064100 BUFFER FULL "),
            Some(Fault::BufferFull)
        );
        assert_eq!(Fault::from_line_suffix("7E8064100"), None);
    }

    #[test]
    fn errors_describe_themselves_and_keep_their_cause() {
        use std::error::Error as _;
        let fault = Error::Fault {
            command: "0100".into(),
            fault: Fault::CanError,
        };
        assert!(fault.to_string().contains("0100") && fault.to_string().contains("CAN error"));
        assert!(fault.source().is_none());
        let io = Error::from(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        assert!(io.to_string().contains("unplugged") && io.source().is_some());
        assert!(Error::AdapterReset.to_string().contains("restarted"));
        let overflow = Error::FlowControlOverflow("from 7E8: `32 00 00`".into());
        assert!(overflow.to_string().contains("no room") && overflow.to_string().contains("7E8"));
        let unanswered = Error::LongRequestUnanswered("`STPX` was answered `NO DATA`".into());
        assert!(unanswered
            .to_string()
            .contains("may not have been delivered"));
    }
}
