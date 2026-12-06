//! Turns a raw recording into one that can be published, or refuses.
//!
//! The scrubber works from a list of what it knows to be harmless. It follows the
//! recording line by line. Every line written must be one the driver writes: `ATI`,
//! `ATWS` or `STBC 1` alone, or one command the scrubber knows followed by `|ATSS`. A
//! line of hex digits is not among them: a request is a message sent with `STPX`, and
//! so is a raw frame, which has the response window `t:200` after its data. The
//! reply to a line is the echo of the line, if there is one, and then the answer to each
//! of its commands, with a `|` at the start of a line between two answers. Every line of
//! an answer must be of a kind the scrubber knows for that command:
//!
//! - Passed through unchanged: `OK`, the adapter's fault and status messages, the
//!   `ELM327` banner, the firmware and hardware names (`STI`, `STIX`, `STDI`), the supply
//!   voltage (`ATRV`), the protocol name (`STPRS`) and the lines of the PowerSave summary
//!   (`STSLCS`), each only in the form it is known to have.
//! - Replaced by `X` of the same length: the serial number (`STSN`).
//!
//! A frame from a bus is never passed. A recording with a frame line in it, in answer
//! to a request or anywhere else, is refused: how frames can be scrubbed is to be
//! settled once a vehicle or a bench bus has been recorded
//! (<https://github.com/toshi38/obdkit/issues/81>). In answer to a request only the
//! adapter's own messages, such as `CAN ERROR` or `NO DATA`, pass. The same goes for the
//! line that makes the adapter monitor a bus (`STM` with a count): a recording of a
//! quiet bus, where the adapter printed `STOPPED` and nothing else, passes, and one with
//! a frame in it is refused. The single space that stops a monitoring adapter is the
//! same space that starts a resynchronisation, and is not a line.
//!
//! A command or a reply line of any other kind makes the scrubber refuse: nothing is
//! written. It also refuses if any six characters of a replaced value, read either way
//! round or as hex, still occur anywhere in what was read or written, and if a line of
//! the result has the shape the leak scanner takes for a vehicle identification number.
//! A refusal names the line of the raw recording and never quotes what was read.

use super::format::{Direction, Entry, Kind, Recording};
use std::fmt;

/// A recording that passed the scrubber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scrubbed {
    /// The recording to publish, in the format of this module.
    pub text: String,
    /// One line for everything that was replaced, naming the line of the raw recording.
    pub replaced: Vec<String>,
    /// The values that were replaced, as they stood in the raw recording. They are for a
    /// list of what must never be published (`local/never-publish.txt`), and must never
    /// be written anywhere that is tracked.
    pub secrets: Vec<String>,
}

/// Why the scrubber would not produce a fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not scrubbed: {}", self.0)
    }
}

impl std::error::Error for Refused {}

const COMMENTS: [&str; 2] = [
    "Scrubbed by `obdkit-adapter scrub`: the serial number is replaced by X of the same",
    "length. See docs/driver.md, \"Recording and replay\".",
];

/// The messages the adapter prints in place of, or after, data. None of them carries
/// anything from the vehicle.
const MESSAGES: [&str; 19] = [
    "?",
    "NO DATA",
    "CAN ERROR",
    "BUS BUSY",
    "BUS ERROR",
    "BUFFER FULL",
    "DATA ERROR",
    "<DATA ERROR",
    "<RX ERROR",
    "FB ERROR",
    "FC RX TIMEOUT",
    "OUT OF MEMORY",
    "STOPPED",
    "UNABLE TO CONNECT",
    "UART RX OVERFLOW",
    "LV RESET",
    "ACT ALERT",
    "LP ALERT",
    "SEARCHING...",
];
/// The messages that can follow a frame on the same line.
const TRAILERS: [&str; 3] = ["<DATA ERROR", "<RX ERROR", "BUFFER FULL"];

/// The protocol names `STPRS` may print. The first three were printed by an OBDLink EX
/// (firmware 5.13.1) for presets 33, 34 and 36. The rest are the descriptions in the
/// table of presets under `STP` in the OBDLink Family Reference and Programming Manual;
/// the manual does not say that `STPRS` prints them, so they are here only because they
/// carry nothing from a vehicle.
const PROTOCOL_NAMES: [&str; 26] = [
    "HS CAN (ISO 15765, 500K/11B)",
    "HS CAN (ISO 15765, 500K/29B)",
    "HS CAN (ISO 15765, 250K/29B)",
    "SAE J1850 PWM",
    "SAE J1850 VPW",
    "ISO 9141 (no header, no autoinit)",
    "ISO 9141-2 (5 baud autoinit)",
    "ISO 14230-4 (no autoinit)",
    "ISO 14230-4 (5 baud autoinit)",
    "ISO 14230-4 (fast autoinit)",
    "ISO 11898, 11-bit Tx, 500kbps, var DLC",
    "ISO 11898, 29-bit Tx, 500kbps, var DLC",
    "ISO 15765, 11-bit Tx, 500kbps, DLC=8",
    "ISO 15765, 29-bit Tx, 500kbps, DLC=8",
    "ISO 15765, 11-bit Tx, 250kbps, DLC=8",
    "ISO 15765, 29-bit Tx, 250kbps, DLC=8",
    "J1939 (11-bit Tx)",
    "J1939 (29-bit Tx)",
    "ISO 11898, 11-bit Tx, 125kbps, var DLC",
    "ISO 11898, 29-bit Tx, 125kbps, var DLC",
    "ISO 15765, 11-bit Tx, 125kbps, DLC=8",
    "ISO 15765, 29-bit Tx, 125kbps, DLC=8",
    "ISO 11898, 11-bit Tx, 33.3kbps, var DLC",
    "ISO 11898, 29-bit Tx, 33.3kbps, var DLC",
    "ISO 15765, 11-bit Tx, 33.3kbps, DLC=8",
    "ISO 15765, 29-bit Tx, 33.3kbps, DLC=8",
];

/// How many characters of a replaced value may occur elsewhere before the scrubber
/// refuses. A shorter value may not occur elsewhere at all.
const SECRET_RUN: usize = 6;

/// Scrubs the text of a recording.
///
/// The result replays exactly as the original does: every entry keeps its time, its
/// direction and its length, and the bytes written are untouched. See the module
/// documentation for what is replaced and what is refused.
pub fn scrub(recording: &str) -> Result<Scrubbed, Refused> {
    let recording = Recording::parse(recording).map_err(Refused)?;
    let mut scrubber = Scrubber::new(&recording)?;
    scrubber.run()?;
    scrubber.finish(&recording)
}

/// What one line was answered with: a span of the received bytes.
struct Exchange {
    /// The line as it was written, or `None` for what was received before the first.
    command: Option<String>,
    start: usize,
    end: usize,
}

/// What ends a line written with batched commands on, and the command in it.
const SEPARATOR: char = '|';
const NO_OPERATION: &str = "ATSS";
/// The lines the driver writes without that ending.
const UNTERMINATED: [&str; 3] = ["ATI", "ATWS", "STBC 1"];

/// What kind of reply a command has.
enum Reply {
    /// `OK` and nothing else.
    Ok,
    /// Nothing but the messages every command can be answered with, the banner among
    /// them.
    Banner,
    Firmware,
    Device,
    Serial,
    Voltage,
    ProtocolName,
    /// The lines of the PowerSave configuration summary.
    PowerSave,
    /// A request to the bus, or monitoring it: frames, which are refused, or the
    /// adapter's messages.
    Request,
}

struct Scrubber {
    /// Every byte the driver read, in order.
    received: Vec<u8>,
    /// Every byte the driver wrote, in order.
    written: Vec<u8>,
    /// Where each read entry starts in `received`, and the line it is on.
    reads: Vec<(usize, usize)>,
    exchanges: Vec<Exchange>,
    replaced: Vec<String>,
    /// The values that were replaced. None may occur in the result.
    secrets: Vec<String>,
}

impl Scrubber {
    fn new(recording: &Recording) -> Result<Scrubber, Refused> {
        let mut scrubber = Scrubber {
            received: Vec::new(),
            written: Vec::new(),
            reads: Vec::new(),
            exchanges: vec![Exchange {
                command: None,
                start: 0,
                end: 0,
            }],
            replaced: Vec::new(),
            secrets: Vec::new(),
        };
        let mut typed: Vec<u8> = Vec::new();
        for entry in &recording.entries {
            match entry.direction {
                Direction::Read => {
                    scrubber.reads.push((scrubber.received.len(), entry.line));
                    scrubber.received.extend_from_slice(&entry.bytes);
                }
                Direction::Written => {
                    scrubber.written.extend_from_slice(&entry.bytes);
                    for &byte in &entry.bytes {
                        if byte == b'\r' {
                            // A space before a line is the driver's interrupt. The adapter
                            // ignores it, and the line is what follows.
                            let command = String::from_utf8_lossy(&typed)
                                .trim_start_matches(' ')
                                .to_string();
                            typed.clear();
                            if command.is_empty() {
                                return Err(refuse(entry.line, "an empty command line"));
                            }
                            let at = scrubber.received.len();
                            scrubber.exchanges.last_mut().expect("never empty").end = at;
                            scrubber.exchanges.push(Exchange {
                                command: Some(command),
                                start: at,
                                end: at,
                            });
                        } else if (0x20..=0x7E).contains(&byte) {
                            typed.push(byte);
                        } else {
                            return Err(refuse(
                                entry.line,
                                &format!("byte {byte:02X} written, which is not part of a command"),
                            ));
                        }
                    }
                }
            }
        }
        if typed.iter().any(|&byte| byte != b' ') {
            return Err(Refused(format!(
                "the recording ends in the middle of the command `{}`",
                String::from_utf8_lossy(&typed)
            )));
        }
        scrubber.exchanges.last_mut().expect("never empty").end = scrubber.received.len();
        Ok(scrubber)
    }

    /// The line of the raw recording that holds the received byte at `at`.
    fn line_of(&self, at: usize) -> usize {
        let index = self.reads.partition_point(|&(start, _)| start <= at);
        self.reads[index.saturating_sub(1)].1
    }

    fn run(&mut self) -> Result<(), Refused> {
        for index in 0..self.exchanges.len() {
            let (start, end) = (self.exchanges[index].start, self.exchanges[index].end);
            let line = self.exchanges[index].command.clone();
            // The commands on the line, each with the kind of answer it has.
            let commands: Vec<(String, Reply)> = match &line {
                None => vec![(String::new(), Reply::Banner)],
                Some(line) => commands_on(line).ok_or_else(|| {
                    refuse(
                        self.reads
                            .last()
                            .map_or(0, |_| self.line_of(start.min(end))),
                        &format!("the command `{line}` is not one the scrubber knows"),
                    )
                })?,
            };
            let is_end = |byte: u8| matches!(byte, b'\r' | b'\n' | 0);
            let mut at = start;
            // An adapter with echo on prints the line back first, separators and all.
            let echo = line.unwrap_or_default().into_bytes();
            let first = (start..end)
                .find(|&index| !is_end(self.received[index]) && self.received[index] != b' ')
                .unwrap_or(end);
            let after = first + echo.len();
            if !echo.is_empty()
                && after <= end
                && self.received[first..after] == echo[..]
                && (after == end || is_end(self.received[after]))
            {
                at = after;
            }
            // Which command of the line the answer being read belongs to.
            let mut answering = 0;
            let mut line_start = true;
            while at < end {
                let byte = self.received[at];
                if is_end(byte) {
                    line_start = true;
                    at += 1;
                    continue;
                }
                // The prompt and the separator of two answers stand at the start of a
                // line. Anywhere else they are part of the line they stand in.
                if line_start && byte == b'>' {
                    at += 1;
                    continue;
                }
                if line_start && byte == SEPARATOR as u8 {
                    answering += 1;
                    if answering == commands.len() {
                        return Err(refuse(
                            self.line_of(at),
                            "a reply has more answers than its line has commands",
                        ));
                    }
                    at += 1;
                    continue;
                }
                let line_end = (at..end)
                    .find(|&index| is_end(self.received[index]))
                    .unwrap_or(end);
                let (command, reply) = &commands[answering];
                self.line(command, reply, at, line_end)?;
                at = line_end;
                line_start = false;
            }
        }
        Ok(())
    }

    /// Checks one line of an answer, and replaces what has to be replaced in it.
    fn line(
        &mut self,
        command: &str,
        reply: &Reply,
        start: usize,
        end: usize,
    ) -> Result<(), Refused> {
        let number = self.line_of(start);
        let what = if command.is_empty() {
            "what arrived before the first command".to_string()
        } else {
            format!("the reply to `{command}`")
        };
        let raw = &self.received[start..end];
        if let Some(bad) = raw.iter().find(|byte| !(0x20..=0x7E).contains(*byte)) {
            return Err(refuse(
                number,
                &format!("byte {bad:02X} in {what}, which is not text"),
            ));
        }
        let text = String::from_utf8_lossy(raw).trim().to_string();
        if text.is_empty() {
            return Ok(());
        }
        let known = MESSAGES.contains(&text.as_str())
            || is_banner(&text)
            || match reply {
                Reply::Ok => text == "OK",
                Reply::Banner | Reply::Serial | Reply::Request => false,
                Reply::Firmware => is_firmware(&text),
                Reply::Device => is_device(&text),
                Reply::Voltage => is_voltage(&text),
                Reply::ProtocolName => PROTOCOL_NAMES.contains(&text.as_str()),
                Reply::PowerSave => is_power_save(&text),
            };
        if known {
            return Ok(());
        }
        if let Reply::Serial = reply {
            self.secrets.push(text);
            let mut count = 0;
            for byte in &mut self.received[start..end] {
                if *byte != b' ' {
                    *byte = b'X';
                    count += 1;
                }
            }
            self.replaced
                .push(format!("line {number}: {what}, {count} characters"));
            return Ok(());
        }
        if matches!(reply, Reply::Request) || frame_shaped(&text) {
            return Err(refuse(
                number,
                &format!(
                    "{what} has a frame from the bus, or a line that could be one. Frames are \
                     not scrubbed: see https://github.com/toshi38/obdkit/issues/81"
                ),
            ));
        }
        Err(refuse(
            number,
            &format!("{what} has a line of a kind the scrubber does not know"),
        ))
    }

    fn finish(self, recording: &Recording) -> Result<Scrubbed, Refused> {
        if let Some(why) = secret_elsewhere(&self.secrets, &[&self.received, &self.written]) {
            return Err(Refused(why));
        }
        let mut received = self.received.iter().copied();
        let entries: Vec<Entry> = recording
            .entries
            .iter()
            .map(|entry| Entry {
                bytes: match entry.direction {
                    Direction::Written => entry.bytes.clone(),
                    Direction::Read => received.by_ref().take(entry.bytes.len()).collect(),
                },
                ..entry.clone()
            })
            .collect();
        let text = Recording {
            kind: Kind::Scrubbed,
            entries,
        }
        .to_text(&COMMENTS);
        if let Some(line) = vin_shaped_line(&text) {
            return Err(Refused(format!(
                "line {line} of the result has the shape the leak scanner takes for a vehicle \
                 identification number"
            )));
        }
        Ok(Scrubbed {
            text,
            replaced: self.replaced,
            secrets: self.secrets,
        })
    }
}

fn refuse(line: usize, why: &str) -> Refused {
    Refused(format!("line {line}: {why}"))
}

/// The commands on a line the driver wrote, each with the kind of answer it has, if the
/// line is one the driver writes: one of the three lines of an initialisation that are
/// written alone, or one command and the no-op.
fn commands_on(line: &str) -> Option<Vec<(String, Reply)>> {
    if UNTERMINATED.contains(&line) {
        let reply = match line {
            "STBC 1" => Reply::Ok,
            _ => Reply::Banner,
        };
        return Some(vec![(line.to_owned(), reply)]);
    }
    let (command, last) = line.split_once(SEPARATOR)?;
    if last != NO_OPERATION || ["ATWS", "STBC 1"].contains(&command) {
        return None;
    }
    Some(vec![
        (command.to_owned(), reply_to(command)?),
        (NO_OPERATION.to_owned(), Reply::Ok),
    ])
}

/// Which reply the command has, if the scrubber knows the command.
fn reply_to(command: &str) -> Option<Reply> {
    let hex = |text: &str| {
        matches!(text.len(), 3 | 8) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let number = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let pair = |text: &str| {
        text.split_once(", ")
            .is_some_and(|(first, second)| hex(first) && hex(second) && first.len() == second.len())
    };
    let switch = |name: &str, most: char| {
        command.strip_prefix(name).is_some_and(|rest| {
            let mut rest = rest.chars();
            matches!((rest.next(), rest.next()), (Some(digit), None) if ('0'..=most).contains(&digit))
        })
    };
    // A message: the identifier and the data, 1 to 65 bytes, and nothing else.
    let message = |text: &str| {
        text.split_once(", ").is_some_and(|(header, data)| {
            header.strip_prefix("h:").is_some_and(hex)
                && data.strip_prefix("d:").is_some_and(|digits| {
                    (2..=130).contains(&digits.len())
                        && digits.len() % 2 == 0
                        && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
    };
    // A raw frame: the identifier, 1 to 8 bytes of data, and the one response window
    // the driver writes.
    let raw_frame = |text: &str| {
        text.strip_suffix(", t:200").is_some_and(|rest| {
            message(rest)
                && rest
                    .split_once(", d:")
                    .is_some_and(|(_, digits)| digits.len() <= 16)
        })
    };
    Some(match command {
        "ATI" => Reply::Banner,
        "STI" | "STIX" => Reply::Firmware,
        "STDI" => Reply::Device,
        "STSN" => Reply::Serial,
        "ATRV" => Reply::Voltage,
        "STPRS" => Reply::ProtocolName,
        "STSLCS" => Reply::PowerSave,
        "STPC" | "STFAC" | "STCFCPC" | "STCMM 0" | "ATCRA" => Reply::Ok,
        _ if ["ATE", "ATL", "ATS", "ATH", "ATD", "ATCAF", "ATCFC"]
            .iter()
            .any(|name| switch(name, '1'))
            || switch("ATAT", '2')
            || command
                .strip_prefix("STP ")
                .is_some_and(|rest| number(rest, 2))
            || command
                .strip_prefix("STPTO ")
                .is_some_and(|rest| number(rest, 5))
            || command
                .strip_prefix("STCAF ")
                .is_some_and(|rest| number(rest, 1))
            || command.strip_prefix("ATSH ").is_some_and(hex)
            || command.strip_prefix("ATCM ").is_some_and(hex)
            || command.strip_prefix("ATCF ").is_some_and(hex)
            || command.strip_prefix("STFPA ").is_some_and(pair)
            || command.strip_prefix("STFFCA ").is_some_and(pair)
            || command.strip_prefix("STCFCPA ").is_some_and(pair) =>
        {
            Reply::Ok
        }
        _ if command.strip_prefix("STPX ").is_some_and(message) => Reply::Request,
        _ if command.strip_prefix("STPX ").is_some_and(raw_frame) => Reply::Request,
        // Monitoring, for a number of frames.
        _ if command
            .strip_prefix("STM ")
            .is_some_and(|rest| number(rest, 5)) =>
        {
            Reply::Request
        }
        _ => return None,
    })
}

/// Whether `text` is a line of the PowerSave configuration summary, in the forms the
/// manual gives for `STSLCS`. Spaces are not compared. Every number is short, so a line
/// that passes holds nothing but settings.
fn is_power_save(text: &str) -> bool {
    let squeezed: String = text.chars().filter(|c| *c != ' ').collect();
    let Some((name, value)) = squeezed.split_once(':') else {
        return false;
    };
    let number = |text: &str| {
        (1..=6).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let hex = |text: &str| {
        text.strip_prefix("0x").is_some_and(|digits| {
            (1..=3).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    };
    let level = |text: &str| {
        let text = text.strip_prefix('!').unwrap_or(text);
        hex(text)
            || text
                .strip_suffix('V')
                .and_then(|volts| volts.split_once('.'))
                .is_some_and(|(whole, part)| {
                    (1..=2).contains(&whole.len())
                        && number(whole)
                        && part.len() == 2
                        && number(part)
                })
    };
    let side = |text: &str| matches!(text, "LOW" | "HIGH");
    // The part after `ON,` or `OFF,`, if the value starts with one of them.
    let trigger = value
        .strip_prefix("ON,")
        .or_else(|| value.strip_prefix("OFF,"));
    let lasting = |text: &str, word: &str, unit: &str, first: &dyn Fn(&str) -> bool| {
        text.split_once(word)
            .is_some_and(|(what, time)| first(what) && time.strip_suffix(unit).is_some_and(number))
    };
    match name {
        "CTRLMODE" => matches!(value, "NATIVE" | "ELM327"),
        "PWR_CTRL" => value.strip_prefix("LOWPWR=").is_some_and(side),
        "EXTINPUT" => value.strip_suffix("=SLEEP").is_some_and(side),
        "UARTSLEEP" => trigger.is_some_and(|rest| rest.strip_suffix('s').is_some_and(number)),
        "UARTWAKE" => trigger.is_some_and(|rest| {
            rest.strip_suffix("us")
                .and_then(|pulse| pulse.split_once('-'))
                .is_some_and(|(least, most)| number(least) && number(most))
        }),
        "EXTSLEEP" | "EXTWAKE" => trigger.is_some_and(|rest| lasting(rest, "FOR", "ms", &side)),
        "VLSLEEP" | "VLWAKE" => trigger.is_some_and(|rest| {
            lasting(rest, "FOR", "s", &|what| {
                what.strip_prefix(['<', '>']).is_some_and(level)
            })
        }),
        "VCHGWAKE" => trigger.is_some_and(|rest| {
            lasting(rest, "IN", "ms", &|what| {
                level(what.strip_prefix(['+', '-']).unwrap_or(what))
            })
        }),
        "PASLEEP" => trigger.is_some_and(|rest| lasting(rest, "FOR", "s", &hex)),
        "PAWAKE" => trigger.is_some_and(hex),
        _ => false,
    }
}

/// Whether a line could be a frame as the adapter prints one: hex digits, perhaps with
/// spaces between them and a fault message after them.
fn frame_shaped(text: &str) -> bool {
    let data = TRAILERS
        .iter()
        .find_map(|trailer| text.strip_suffix(trailer))
        .unwrap_or(text);
    let digits = data.bytes().filter(|&byte| byte != b' ').count();
    digits >= 2
        && data
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_hexdigit())
}

/// Why a replaced value still stands somewhere in `streams`, if it does. Every run of
/// [`SECRET_RUN`] letters and digits of a value is looked for, forwards, backwards and
/// as hex, in each stream with everything but letters and digits taken out, without
/// regard to case. So a value split by spaces, prompts or line ends, or across reads,
/// is found too.
fn secret_elsewhere(secrets: &[String], streams: &[&[u8]]) -> Option<String> {
    let squeeze = |bytes: &[u8]| -> Vec<u8> {
        bytes
            .iter()
            .filter(|byte| byte.is_ascii_alphanumeric())
            .map(u8::to_ascii_uppercase)
            .collect()
    };
    let haystacks: Vec<Vec<u8>> = streams.iter().map(|stream| squeeze(stream)).collect();
    let hex = |bytes: &[u8]| -> Vec<u8> {
        bytes
            .iter()
            .flat_map(|byte| format!("{byte:02X}").into_bytes())
            .collect()
    };
    for secret in secrets {
        let value: Vec<u8> = secret
            .bytes()
            .filter(|byte| byte.is_ascii_alphanumeric())
            .collect();
        if value.is_empty() || value.iter().all(|&byte| byte == b'X') {
            continue;
        }
        for run in value.windows(SECRET_RUN.min(value.len())) {
            let backwards: Vec<u8> = run.iter().rev().copied().collect();
            let needles = [
                run.to_ascii_uppercase(),
                backwards.to_ascii_uppercase(),
                hex(run),
                hex(&backwards),
            ];
            for haystack in &haystacks {
                if needles.iter().any(|needle| {
                    haystack
                        .windows(needle.len())
                        .any(|part| part == &needle[..])
                }) {
                    return Some(
                        "part of a value that was replaced occurs somewhere else in the \
                         recording"
                            .into(),
                    );
                }
            }
        }
    }
    None
}

/// `ELM327 v1.4b`: a version, perhaps with one lower case letter after it.
fn is_banner(text: &str) -> bool {
    text.strip_prefix("ELM327 v").is_some_and(|version| {
        let number = version
            .strip_suffix(|last: char| last.is_ascii_lowercase())
            .unwrap_or(version);
        is_version(number)
    })
}

/// Up to four groups of one to three digits, with a dot between groups: `5.13.1`.
fn is_version(text: &str) -> bool {
    let groups: Vec<&str> = text.split('.').collect();
    groups.len() <= 4
        && groups.iter().all(|group| {
            (1..=3).contains(&group.len()) && group.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// `2026.07.08`.
fn is_date(text: &str) -> bool {
    let groups: Vec<&str> = text.split('.').collect();
    groups.len() == 3
        && groups.iter().zip([4, 2, 2]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// `STN2232 v5.13.1`, with or without a date in brackets after it.
fn is_firmware(text: &str) -> bool {
    let mut words = text.split(' ');
    let chip = words.next().and_then(|word| word.strip_prefix("STN"));
    let version = words.next().and_then(|word| word.strip_prefix('v'));
    let date = words.next().map(|word| {
        word.strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(is_date)
    });
    chip.is_some_and(|chip| {
        (3..=5).contains(&chip.len()) && chip.bytes().all(|byte| byte.is_ascii_digit())
    }) && version.is_some_and(is_version)
        && date != Some(false)
        && words.next().is_none()
}

/// `OBDLink EX r2.7.1`: a name of at most three short words, each with a letter in it,
/// then a hardware revision.
fn is_device(text: &str) -> bool {
    let Some((name, revision)) = text.rsplit_once(" r") else {
        return false;
    };
    let words: Vec<&str> = name.split(' ').collect();
    is_version(revision)
        && (1..=3).contains(&words.len())
        && words.iter().all(|word| {
            (1..=8).contains(&word.len())
                && word.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && word.bytes().any(|byte| byte.is_ascii_alphabetic())
        })
}

/// `12.6V`.
fn is_voltage(text: &str) -> bool {
    text.strip_suffix('V')
        .and_then(|volts| volts.split_once('.'))
        .is_some_and(|(whole, part)| {
            let digits = |text: &str| {
                (1..=2).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
            };
            digits(whole) && digits(part)
        })
}

/// The first line of `text`, counted from 1, that has the shape of a vehicle
/// identification number. No reply the scrubber passes has that shape; this is the last
/// check before a fixture is written, and the one the leak scanner makes.
pub(super) fn vin_shaped_line(text: &str) -> Option<usize> {
    text.lines().position(vin_shaped).map(|index| index + 1)
}

/// Whether the text holds what the leak scanner's rule for vehicle identification
/// numbers matches: a word of 17 characters out of the digits and the upper case letters
/// other than I, O and Q, ending in four digits.
pub(super) fn vin_shaped(text: &str) -> bool {
    text.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .any(|word| {
            word.len() == 17
                && word.bytes().all(|byte| {
                    byte.is_ascii_digit() || (byte.is_ascii_uppercase() && !b"IOQ".contains(&byte))
                })
                && word.bytes().skip(13).all(|byte| byte.is_ascii_digit())
        })
}
