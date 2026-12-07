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

/// What an error says about a reply: the driver's own words, with what the adapter printed
/// quoted in them.
///
/// What the adapter printed can be the frames of an answer, and a frame can carry a
/// vehicle identification number or a serial number as hex. So `Display` and `Debug`
/// print the driver's words and, in place of each quoted line, how many lines and
/// characters were withheld: `` `7E8 21 51 52`: not a CAN frame `` prints as
/// `<withheld: 1 line, 14 characters>: not a CAN frame`. A quoted line that is one of
/// the adapter's own messages and nothing else (a fault message that
/// [`Fault::from_line`] recognises, `OK`, `?`) carries no identifier and is printed:
/// `<withheld: 1 line, 20 characters> | NO DATA`. [`Detail::reveal`] gives the whole
/// text. Call it only where a person has asked to see identifiers, or to keep the
/// text in a record under the git-ignored `local/`.
///
/// A `Detail` made from a string with `into()` is a quote: text whose origin is not
/// stated is withheld.
#[derive(Clone, PartialEq, Eq)]
pub struct Detail(Vec<Part>);

#[derive(Clone, PartialEq, Eq)]
enum Part {
    /// The driver's own words. They name commands, identifiers on the bus, counts and
    /// settings of the driver, and quote nothing the adapter printed.
    Words(String),
    /// Lines the adapter printed, or a part of one, such as the bytes of a frame.
    Quote(Vec<String>),
}

impl Detail {
    /// The driver's own words, printed as they are. They must not quote anything the
    /// adapter printed.
    pub fn words(words: impl Into<String>) -> Detail {
        Detail(vec![Part::Words(words.into())])
    }

    /// One line the adapter printed, or a part of one.
    pub fn quote(text: impl Into<String>) -> Detail {
        Detail(vec![Part::Quote(vec![text.into()])])
    }

    /// Lines the adapter printed, in order. [`Detail::reveal`] joins them with ` | `.
    pub fn quote_lines<S: AsRef<str>>(lines: impl IntoIterator<Item = S>) -> Detail {
        Detail(vec![Part::Quote(
            lines
                .into_iter()
                .map(|line| line.as_ref().to_owned())
                .collect(),
        )])
    }

    /// This, followed by `more`.
    pub fn and(mut self, more: Detail) -> Detail {
        self.0.extend(more.0);
        self
    }

    /// The whole text, with every quote in it between backticks. It can hold a vehicle
    /// identification number or a serial number: call it only where a person asked to
    /// see identifiers, or to keep the text in a record under the git-ignored `local/`.
    pub fn reveal(&self) -> String {
        self.render(true)
    }

    /// Whether printing this leaves out anything the adapter printed.
    pub fn withholds_anything(&self) -> bool {
        self.0.iter().any(|part| match part {
            Part::Quote(lines) => lines.iter().any(|line| !shown(line)),
            Part::Words(_) => false,
        })
    }

    fn render(&self, reveal: bool) -> String {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Words(words) => out.push_str(words),
                Part::Quote(lines) if lines.is_empty() => out.push_str("no lines"),
                Part::Quote(lines) if reveal => {
                    out.push('`');
                    out.push_str(&lines.join(" | "));
                    out.push('`');
                }
                Part::Quote(lines) => {
                    // The lines that are shown, and in between them each run of
                    // withheld lines as one count.
                    let mut segments = Vec::new();
                    let mut run: Vec<&str> = Vec::new();
                    for line in lines {
                        if shown(line) {
                            segments.extend(withheld(&run));
                            run.clear();
                            segments.push(line.clone());
                        } else {
                            run.push(line);
                        }
                    }
                    segments.extend(withheld(&run));
                    out.push_str(&segments.join(" | "));
                }
            }
        }
        out
    }
}

/// Whether a line the adapter printed is one of its own messages and nothing else,
/// which carries no identifier: a fault message, `OK` or `?`.
fn shown(line: &str) -> bool {
    line.trim() == "OK" || Fault::from_line(line).is_some()
}

/// How many lines, and characters in them, were withheld. Nothing for no lines.
fn withheld(lines: &[&str]) -> Option<String> {
    if lines.is_empty() {
        return None;
    }
    let characters: usize = lines.iter().map(|line| line.chars().count()).sum();
    Some(format!(
        "<withheld: {}, {}>",
        count(lines.len(), "line", "lines"),
        count(characters, "character", "characters")
    ))
}

/// `n` and the word for one or for many.
pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The driver's words, with each quote replaced by how much of it was withheld.
impl fmt::Display for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(false))
    }
}

/// As `Display`: the quotes are withheld.
impl fmt::Debug for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Detail({:?})", self.render(false))
    }
}

/// A quote: see [`Detail::quote`].
impl From<String> for Detail {
    fn from(text: String) -> Detail {
        Detail::quote(text)
    }
}

/// A quote: see [`Detail::quote`].
impl From<&str> for Detail {
    fn from(text: &str) -> Detail {
        Detail::quote(text)
    }
}

/// Anything that can go wrong in this crate.
///
/// `Display` and `Debug` never print what the adapter printed: the variants that quote
/// it hold a [`Detail`], which withholds it. [`Error::reveal`] prints it.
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
    /// The adapter answered with something this driver does not understand. `command`
    /// is what the driver wrote, or names the step it was at.
    UnexpectedReply { command: String, reply: Detail },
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
    Reassembly(Detail),
    /// A control unit answered the first frame of a long request with a flow control frame
    /// whose status is "overflow": it has no room for a request of that length, and the
    /// request was not delivered. The detail names the control unit and quotes the frame.
    FlowControlOverflow(Detail),
    /// The adapter said `NO DATA` after a request longer than one frame. Unlike after a
    /// single frame this is not "nothing answered": the control unit may have refused or
    /// held back the request without the adapter printing its flow control frame, so the
    /// request may not have been delivered, or it took the request and did not answer.
    LongRequestUnanswered(Detail),
    /// The adapter restarted, losing its configuration. Nothing more is sent until
    /// `Adapter::reinitialise` succeeds.
    AdapterReset,
}

impl Error {
    /// The error in words with what the adapter printed quoted in full. It can hold a
    /// vehicle identification number or a serial number: call it only where a person
    /// asked to see identifiers, or to keep the text in a record under the git-ignored
    /// `local/`. Everywhere else, print the error with `{}`.
    pub fn reveal(&self) -> String {
        self.render(true)
    }

    /// Whether printing the error with `{}` or `{:?}` leaves out anything the adapter
    /// printed.
    pub fn withholds_anything(&self) -> bool {
        self.detail().is_some_and(Detail::withholds_anything)
    }

    /// The part of the error that can quote the adapter. A variant that quotes anything
    /// the adapter printed must hold it in a [`Detail`] and be listed here, never in a
    /// `String`: `Display` and `Debug` print a `String` whole.
    fn detail(&self) -> Option<&Detail> {
        match self {
            Error::UnexpectedReply { reply, .. } => Some(reply),
            Error::Reassembly(detail)
            | Error::FlowControlOverflow(detail)
            | Error::LongRequestUnanswered(detail) => Some(detail),
            Error::Io(_)
            | Error::InvalidCommand(_)
            | Error::Timeout { .. }
            | Error::Fault { .. }
            | Error::RequestRefused(_)
            | Error::FramingUnproven(_)
            | Error::AdapterReset => None,
        }
    }

    fn render(&self, reveal: bool) -> String {
        let detail = |detail: &Detail| detail.render(reveal);
        match self {
            Error::Io(error) => format!("serial link: {error}"),
            Error::InvalidCommand(why) => format!("command not sent: {why}"),
            Error::Timeout { command } => format!("`{command}`: no prompt from the adapter"),
            Error::Fault { command, fault } => format!("`{command}`: {fault}"),
            Error::UnexpectedReply { command, reply } => {
                format!("`{command}`: unexpected reply: {}", detail(reply))
            }
            Error::RequestRefused(why) => format!("request refused: {why}"),
            Error::FramingUnproven(why) => format!("request not sent: {why}"),
            Error::Reassembly(why) => format!("bad response framing: {}", detail(why)),
            Error::FlowControlOverflow(which) => format!(
                "the control unit has no room for the request: {}",
                detail(which)
            ),
            Error::LongRequestUnanswered(why) => format!(
                "no answer to a request longer than one frame, which may not have been \
                 delivered: {}",
                detail(why)
            ),
            Error::AdapterReset => "the adapter restarted and must be initialised again".into(),
        }
    }
}

/// The error in words. What the adapter printed is withheld: see [`Error::reveal`].
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(false))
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
        let overflow = Error::FlowControlOverflow(
            Detail::words("from 7E8: flow control frame ").and(Detail::quote("32 00 00")),
        );
        assert!(overflow.to_string().contains("no room") && overflow.to_string().contains("7E8"));
        let unanswered =
            Error::LongRequestUnanswered(Detail::words("`STPX` was answered `NO DATA`"));
        assert!(unanswered
            .to_string()
            .contains("may not have been delivered"));
        assert!(unanswered
            .to_string()
            .contains("`STPX` was answered `NO DATA`"));
    }

    /// Frames as an adapter prints them, made up for the test: the start of an answer
    /// that carries a vehicle identification number. Q, I and O are not allowed in one.
    const FRAMES: [&str; 2] = ["7E8 10 14 49 02 01 51 51 51", "7E8 21 49 49 49 4F 4F 4F 51"];

    /// Every part of [`FRAMES`] that would give away what they carry.
    fn leaks(text: &str) -> Vec<&'static str> {
        [
            "51 51", "49 49", "4F 4F", "10 14", "21 49", "QQQ", "III", "OOO",
        ]
        .into_iter()
        .filter(|part| text.contains(part))
        .collect()
    }

    /// One error of every kind, each with [`FRAMES`] quoted where the kind can quote.
    /// The match below has an arm for every variant, so a new variant does not compile
    /// until it is named there, and the count fails until it has a witness here.
    fn every_error() -> Vec<Error> {
        let quote = || Detail::quote_lines(FRAMES);
        let errors = vec![
            Error::Io(io::Error::other("unplugged")),
            Error::InvalidCommand("no letter or digit".into()),
            Error::Timeout {
                command: "STPX h:7E0, d:0902".into(),
            },
            Error::Fault {
                command: "STPX h:7E0, d:0902".into(),
                fault: Fault::BufferFull,
            },
            Error::UnexpectedReply {
                command: "STPX h:7E0, d:0902".into(),
                reply: quote().and(Detail::words(", which is not an answer")),
            },
            Error::RequestRefused("service 0x2E is not on the read-only list".into()),
            Error::FramingUnproven("`22 F1 90` would be another request".into()),
            Error::Reassembly(Detail::quote(FRAMES[1]).and(Detail::words(": out of order"))),
            Error::FlowControlOverflow(
                Detail::words("from 7E8: flow control frame ").and(Detail::quote(FRAMES[0])),
            ),
            Error::LongRequestUnanswered(Detail::words("`STPX` then ").and(quote())),
            Error::AdapterReset,
        ];
        let kind = |error: &Error| match error {
            Error::Io(_) => 0,
            Error::InvalidCommand(_) => 1,
            Error::Timeout { .. } => 2,
            Error::Fault { .. } => 3,
            Error::UnexpectedReply { .. } => 4,
            Error::RequestRefused(_) => 5,
            Error::FramingUnproven(_) => 6,
            Error::Reassembly(_) => 7,
            Error::FlowControlOverflow(_) => 8,
            Error::LongRequestUnanswered(_) => 9,
            Error::AdapterReset => 10,
        };
        let kinds: std::collections::BTreeSet<usize> = errors.iter().map(kind).collect();
        assert_eq!(kinds, (0..=10).collect(), "a variant has no witness");
        errors
    }

    #[test]
    fn no_error_prints_what_the_adapter_printed() {
        use std::error::Error as _;
        for error in every_error() {
            let shown = error.to_string();
            let debug = format!("{error:?}");
            assert!(leaks(&shown).is_empty(), "{shown}");
            assert!(leaks(&debug).is_empty(), "{debug}");
            let mut source = error.source();
            while let Some(cause) = source {
                assert!(leaks(&cause.to_string()).is_empty(), "{cause}");
                assert!(leaks(&format!("{cause:?}")).is_empty(), "{cause:?}");
                source = cause.source();
            }
            // As `unwrap` and `expect` put a failed `Result` in a panic message, also
            // pretty-printed.
            let failed: Result<()> = Err(error);
            for message in [format!("{failed:?}"), format!("{failed:#?}")] {
                assert!(leaks(&message).is_empty(), "{message}");
            }
        }
    }

    #[test]
    fn reveal_gives_what_the_adapter_printed_whole() {
        for error in every_error() {
            let revealed = error.reveal();
            if error.withholds_anything() {
                assert!(!leaks(&revealed).is_empty(), "{revealed}");
                assert!(
                    FRAMES.iter().any(|frame| revealed.contains(frame)),
                    "{revealed}"
                );
                assert!(error.to_string().contains("<withheld: "), "{error}");
            } else {
                assert_eq!(revealed, error.to_string());
                assert!(!error.to_string().contains("withheld"), "{error}");
            }
        }
        let quoting = every_error()
            .iter()
            .filter(|error| error.withholds_anything())
            .count();
        assert_eq!(quoting, 4);
        let reply = Error::UnexpectedReply {
            command: "STPX h:7E0, d:0902".into(),
            reply: Detail::quote_lines(FRAMES).and(Detail::words(", which is not an answer")),
        };
        assert_eq!(
            reply.reveal(),
            "`STPX h:7E0, d:0902`: unexpected reply: `7E8 10 14 49 02 01 51 51 51 | \
             7E8 21 49 49 49 4F 4F 4F 51`, which is not an answer"
        );
        assert_eq!(
            reply.to_string(),
            "`STPX h:7E0, d:0902`: unexpected reply: <withheld: 2 lines, 54 characters>, \
             which is not an answer"
        );
    }

    #[test]
    fn the_command_and_the_driver_words_stay_visible() {
        let error = Error::Reassembly(
            Detail::words("from 7E8: flow control frame ")
                .and(Detail::quote("31 00 00"))
                .and(Detail::words(
                    " says wait, so the request was not sent in full",
                )),
        );
        assert_eq!(
            error.to_string(),
            "bad response framing: from 7E8: flow control frame <withheld: 1 line, 8 \
             characters> says wait, so the request was not sent in full"
        );
        let words = Error::UnexpectedReply {
            command: "STPX h:7E0, d:0100".into(),
            reply: Detail::words("nothing before the prompt"),
        };
        assert!(!words.withholds_anything());
        assert_eq!(words.to_string(), words.reveal());
        assert_eq!(
            words.to_string(),
            "`STPX h:7E0, d:0100`: unexpected reply: nothing before the prompt"
        );
    }

    #[test]
    fn a_detail_counts_what_it_withholds() {
        let one = Detail::quote("A");
        assert_eq!(one.to_string(), "<withheld: 1 line, 1 character>");
        assert_eq!(
            format!("{one:?}"),
            "Detail(\"<withheld: 1 line, 1 character>\")"
        );
        assert_eq!(one.reveal(), "`A`");
        // Characters, not bytes, and the separators are not counted.
        let two = Detail::quote_lines(["ÅÄ", "ab"]);
        assert_eq!(two.to_string(), "<withheld: 2 lines, 4 characters>");
        assert_eq!(two.reveal(), "`ÅÄ | ab`");
        // An empty quote withholds nothing.
        let none = Detail::quote_lines(Vec::<String>::new());
        assert!(!none.withholds_anything());
        assert_eq!(none.to_string(), "no lines");
        assert_eq!(none.reveal(), "no lines");
        let empty = Detail::quote("");
        assert!(empty.withholds_anything());
        assert_eq!(empty.to_string(), "<withheld: 1 line, 0 characters>");
        // Words are printed as they are.
        let words = Detail::words("nothing before the prompt");
        assert!(!words.withholds_anything());
        assert_eq!(words.to_string(), "nothing before the prompt");
        assert_eq!(words.reveal(), "nothing before the prompt");
    }

    #[test]
    fn the_adapters_own_messages_are_shown_and_frames_are_not() {
        // Lines that carry no identifier: a fault message the driver recognises, `OK`
        // and `?`. They are printed, so that the last line of a reply can be told.
        for line in [
            "NO DATA",
            "CAN ERROR",
            "BUS BUSY",
            "STOPPED",
            "<RX ERROR",
            "OK",
            "?",
        ] {
            let detail = Detail::quote(line);
            assert_eq!(detail.to_string(), line);
            assert!(!detail.withholds_anything(), "{line}");
            assert_eq!(detail.reveal(), format!("`{line}`"));
        }
        // Frames and lines the driver does not recognise stay withheld, and the
        // withheld lines next to each other are counted together.
        let reply = Detail::quote_lines([FRAMES[0], FRAMES[1], "NO DATA"]);
        assert_eq!(
            reply.to_string(),
            "<withheld: 2 lines, 54 characters> | NO DATA"
        );
        assert!(reply.withholds_anything());
        let mixed = Detail::quote_lines(["CAN ERROR", FRAMES[0], "OK", "ELM327 v1.4b"]);
        assert_eq!(
            mixed.to_string(),
            "CAN ERROR | <withheld: 1 line, 27 characters> | OK | <withheld: 1 line, 12 \
             characters>"
        );
        assert_eq!(
            mixed.reveal(),
            format!("`CAN ERROR | {} | OK | ELM327 v1.4b`", FRAMES[0])
        );
        // A fault appended to a frame is part of a frame line.
        let appended = Detail::quote(format!("{} <RX ERROR", FRAMES[0]));
        assert!(appended.withholds_anything());
        assert!(leaks(&appended.to_string()).is_empty());
        // Only the whole line counts: no prefix or suffix of a known message.
        for line in ["NO DATA 51 51 51", "OK 51 51", "?51"] {
            assert!(Detail::quote(line).withholds_anything(), "{line}");
        }
    }

    #[test]
    fn text_of_no_stated_origin_is_withheld() {
        let from_str: Detail = "7E8 21 51 51 51".into();
        let from_string: Detail = String::from("7E8 21 51 51 51").into();
        for detail in [from_str, from_string] {
            assert_eq!(detail, Detail::quote("7E8 21 51 51 51"));
            assert!(detail.withholds_anything());
            assert!(leaks(&detail.to_string()).is_empty());
        }
    }
}
