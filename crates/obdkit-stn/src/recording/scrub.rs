//! Turns a raw recording into one that can be published, or refuses.
//!
//! The scrubber works from a list of what it knows to be harmless. It follows the
//! recording command by command. Every command must be one it knows, and every line of
//! a reply must be of a kind it knows for that command:
//!
//! - Passed through unchanged: the echo of the command, `OK`, the adapter's fault and
//!   status messages, the `ELM327` banner, the firmware and hardware names (`STI`,
//!   `STIX`, `STDI`), the supply voltage (`ATRV`) and the protocol name (`STPRS`), each
//!   only in the form it is known to have.
//! - Replaced by `X` of the same length: the serial number (`STSN`).
//! - Frames received in answer to a request: the identifier, the length digit and the
//!   ISO 15765-2 protocol control bytes are kept, so the frames still fit together, and
//!   so is padding after a single frame. Three kinds of answer are kept whole: a
//!   negative response (`7F`, service, code), the answer to tester present, and the
//!   supported-PID masks of OBD service 01. Of every other answer only the response
//!   service byte and the bytes that repeat the request are kept, and every byte after
//!   them is replaced by `58` (an `X`). That covers vehicle identification numbers and
//!   control unit names (service 09), UDS identifiers such as F18C and F190, and
//!   anything else a control unit says about itself.
//!
//! A command or a reply line of any other kind makes the scrubber refuse: nothing is
//! written. It also refuses if a replaced value still occurs anywhere in the result, or
//! if a line of the result has the shape the leak scanner takes for a vehicle
//! identification number.

use super::format::{Direction, Entry, Kind, Recording};
use std::collections::HashMap;
use std::fmt;

/// A recording that passed the scrubber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scrubbed {
    /// The recording to publish, in the format of this module.
    pub text: String,
    /// One line for everything that was replaced, naming the line of the raw recording.
    pub replaced: Vec<String>,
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

const COMMENTS: [&str; 3] = [
    "Scrubbed by `obdkit-adapter scrub`: the serial number is replaced by X and what a",
    "control unit said about itself by 58, both of the same length.",
    "See docs/driver.md, \"Recording and replay\".",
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
/// The messages that can follow data on the same line.
const TRAILERS: [&str; 3] = ["<DATA ERROR", "<RX ERROR", "BUFFER FULL"];
/// What takes the place of a byte from a control unit: an `X`.
const FAKE_BYTE: u8 = b'X';

/// Scrubs the text of a recording.
///
/// The result replays exactly as the original does as far as the driver's commands go:
/// every entry keeps its time, its direction and its length, and the bytes written are
/// untouched. See the module documentation for what is replaced and what is refused.
pub fn scrub(recording: &str) -> Result<Scrubbed, Refused> {
    let recording = Recording::parse(recording).map_err(Refused)?;
    let mut scrubber = Scrubber::new(&recording)?;
    scrubber.run()?;
    scrubber.finish(&recording)
}

/// What one command was answered with: a span of the received bytes.
struct Exchange {
    /// `None` for what was received before the first command.
    command: Option<String>,
    start: usize,
    end: usize,
}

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
    /// Frames, in answer to this request.
    Frames(Vec<u8>),
}

struct Scrubber {
    /// Every byte the driver read, in order.
    received: Vec<u8>,
    /// Every byte the driver wrote, in order.
    written: Vec<u8>,
    /// Where each read entry starts in `received`, and the line it is on.
    reads: Vec<(usize, usize)>,
    exchanges: Vec<Exchange>,
    /// The adapter settings that decide how a frame is printed, as the commands in the
    /// recording leave them.
    headers: bool,
    length_digit: bool,
    id_digits: Option<usize>,
    replaced: Vec<String>,
    /// The values that were replaced. None may occur in the result.
    secrets: Vec<Vec<u8>>,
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
            headers: false,
            length_digit: false,
            id_digits: None,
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
                            let command = String::from_utf8_lossy(&typed).trim().to_string();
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
            let command = self.exchanges[index].command.clone();
            let reply = match &command {
                None => Reply::Banner,
                Some(command) => self.reply_to(command).ok_or_else(|| {
                    refuse(
                        self.reads
                            .last()
                            .map_or(0, |_| self.line_of(start.min(end))),
                        &format!("the command `{command}` is not one the scrubber knows"),
                    )
                })?,
            };
            let command = command.unwrap_or_default();
            // Per sender: how many bytes of a long answer are still to come.
            let mut outstanding: HashMap<String, usize> = HashMap::new();
            let mut at = start;
            while at < end {
                let is_break = |byte: u8| matches!(byte, b'\r' | b'\n' | b'>' | 0);
                if is_break(self.received[at]) {
                    at += 1;
                    continue;
                }
                let line_end = (at..end)
                    .find(|&index| is_break(self.received[index]))
                    .unwrap_or(end);
                self.line(&command, &reply, at, line_end, &mut outstanding)?;
                at = line_end;
            }
        }
        Ok(())
    }

    /// Which reply the command has, if the scrubber knows the command. Also keeps track
    /// of the settings that decide how frames are printed.
    fn reply_to(&mut self, command: &str) -> Option<Reply> {
        let hex = |text: &str| {
            matches!(text.len(), 3 | 8) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        let number = |text: &str, most: usize| {
            (1..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
        };
        let pair = |text: &str| {
            text.split_once(", ").is_some_and(|(first, second)| {
                hex(first) && hex(second) && first.len() == second.len()
            })
        };
        let switch = |name: &str, most: char| {
            command.strip_prefix(name).and_then(|rest| {
                let mut rest = rest.chars();
                match (rest.next(), rest.next()) {
                    (Some(digit), None) if ('0'..=most).contains(&digit) => Some(digit != '0'),
                    _ => None,
                }
            })
        };
        Some(match command {
            "ATI" => Reply::Banner,
            "ATWS" => {
                // A reset brings back the adapter's own settings, whatever they are.
                self.headers = false;
                self.length_digit = false;
                Reply::Banner
            }
            "STI" | "STIX" => Reply::Firmware,
            "STDI" => Reply::Device,
            "STSN" => Reply::Serial,
            "ATRV" => Reply::Voltage,
            "STPRS" => Reply::ProtocolName,
            "STPC" | "STFAC" | "STCFCPC" => Reply::Ok,
            _ => {
                if let Some(on) = switch("ATH", '1') {
                    self.headers = on;
                } else if let Some(on) = switch("ATD", '1') {
                    self.length_digit = on;
                } else if let Some(preset) = command.strip_prefix("STP ") {
                    if !number(preset, 2) {
                        return None;
                    }
                    self.id_digits = match preset {
                        "33" | "35" | "53" => Some(3),
                        "34" | "36" => Some(8),
                        _ => None,
                    };
                } else if ["ATE", "ATL", "ATS", "ATCAF", "ATCFC"]
                    .iter()
                    .any(|name| switch(name, '1').is_some())
                    || switch("ATAT", '2').is_some()
                    || command
                        .strip_prefix("STPTO ")
                        .is_some_and(|rest| number(rest, 5))
                    || command
                        .strip_prefix("STCAF ")
                        .is_some_and(|rest| number(rest, 1))
                    || command.strip_prefix("ATSH ").is_some_and(hex)
                    || command.strip_prefix("STFFCA ").is_some_and(pair)
                    || command.strip_prefix("STCFCPA ").is_some_and(pair)
                {
                } else if (2..=14).contains(&command.len())
                    && command.len() % 2 == 0
                    && command.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Some(Reply::Frames(bytes_of(command.as_bytes())));
                } else {
                    return None;
                }
                Reply::Ok
            }
        })
    }

    /// Checks one line of a reply, and replaces what has to be replaced in it.
    fn line(
        &mut self,
        command: &str,
        reply: &Reply,
        start: usize,
        end: usize,
        outstanding: &mut HashMap<String, usize>,
    ) -> Result<(), Refused> {
        let number = self.line_of(start);
        let raw = &self.received[start..end];
        if let Some(bad) = raw.iter().find(|byte| !(0x20..=0x7E).contains(*byte)) {
            return Err(refuse(
                number,
                &format!("byte {bad:02X} in the reply to `{command}`, which is not text"),
            ));
        }
        let text = String::from_utf8_lossy(raw).trim().to_string();
        if text.is_empty() {
            return Ok(());
        }
        let unknown = || {
            refuse(
                number,
                &format!("`{text}` is not a reply to `{command}` that the scrubber knows"),
            )
        };
        let known = (text == command && !command.is_empty())
            || MESSAGES.contains(&text.as_str())
            || is_banner(&text)
            || match reply {
                Reply::Ok => text == "OK",
                Reply::Banner => false,
                Reply::Firmware => is_firmware(&text),
                Reply::Device => is_device(&text),
                Reply::Voltage => is_voltage(&text),
                Reply::ProtocolName => is_protocol_name(&text),
                Reply::Serial | Reply::Frames(_) => false,
            };
        if known {
            if vin_shaped(&text) {
                return Err(refuse(
                    number,
                    &format!(
                        "the reply to `{command}` has the shape of a vehicle identification number"
                    ),
                ));
            }
            return Ok(());
        }
        match reply {
            Reply::Serial => {
                self.secrets.push(text.clone().into_bytes());
                let mut count = 0;
                for byte in &mut self.received[start..end] {
                    if *byte != b' ' {
                        *byte = FAKE_BYTE;
                        count += 1;
                    }
                }
                self.replaced.push(format!(
                    "line {number}: the reply to `{command}`, {count} characters"
                ));
                Ok(())
            }
            Reply::Frames(request) => {
                let (sender, count) = self
                    .frame(request, start, end, outstanding)
                    .ok_or_else(unknown)?;
                if count > 0 {
                    self.replaced.push(format!(
                        "line {number}: {count} bytes from {sender} in answer to `{command}`"
                    ));
                }
                Ok(())
            }
            _ => Err(unknown()),
        }
    }

    /// Scrubs a line that should be a received frame. Returns the sender and how many
    /// bytes were replaced, or `None` if the line is not a frame as the adapter is set
    /// to print one.
    fn frame(
        &mut self,
        request: &[u8],
        start: usize,
        end: usize,
        outstanding: &mut HashMap<String, usize>,
    ) -> Option<(String, usize)> {
        let id_digits = self.id_digits.filter(|_| self.headers)?;
        let mut end = end;
        let text = String::from_utf8_lossy(&self.received[start..end]).into_owned();
        if let Some(trailer) = TRAILERS
            .iter()
            .find(|trailer| text.trim_end().ends_with(*trailer))
        {
            end = start + text.trim_end().len() - trailer.len();
        }
        // Where each hex digit of the line is.
        let digits: Vec<usize> = (start..end)
            .filter(|&at| self.received[at] != b' ')
            .collect();
        if !digits
            .iter()
            .all(|&at| self.received[at].is_ascii_hexdigit())
        {
            return None;
        }
        let data_at = id_digits + usize::from(self.length_digit);
        let data_digits = digits.len().checked_sub(data_at)?;
        if !(2..=16).contains(&data_digits) || data_digits % 2 != 0 {
            return None;
        }
        let digit = |index: usize| self.received[digits[index]];
        if self.length_digit
            && (digit(id_digits) as char).to_digit(16) != Some(data_digits as u32 / 2)
        {
            return None;
        }
        let sender: String = (0..id_digits).map(|index| digit(index) as char).collect();
        let data = bytes_of(&(data_at..digits.len()).map(digit).collect::<Vec<u8>>());

        // Which data bytes of this frame are replaced.
        let replace: std::ops::Range<usize> = match data[0] >> 4 {
            0 => {
                let length = usize::from(data[0] & 0x0F);
                if length == 0 || length >= data.len() {
                    // Not a single frame this driver could read: nothing in it is kept.
                    1..data.len()
                } else {
                    1 + kept(&data[1..=length], request, true)..1 + length
                }
            }
            1 if data.len() >= 2 => {
                let total = usize::from(data[0] & 0x0F) << 8 | usize::from(data[1]);
                outstanding.insert(sender.clone(), total.saturating_sub(data.len() - 2));
                2 + kept(&data[2..], request, false)..data.len()
            }
            2 => {
                let left = outstanding.get(&sender).copied();
                let here = left.map_or(data.len() - 1, |left| left.min(data.len() - 1));
                if let Some(left) = left {
                    outstanding.insert(sender.clone(), left - here);
                }
                // A consecutive frame that follows no first frame keeps nothing.
                1..1 + here
            }
            3 => 0..0,
            _ => 1..data.len(),
        };
        let count = replace.len();
        for index in replace {
            let fake = format!("{FAKE_BYTE:02X}");
            for (offset, digit) in fake.bytes().enumerate() {
                self.received[digits[data_at + 2 * index + offset]] = digit;
            }
        }
        Some((sender, count))
    }

    fn finish(self, recording: &Recording) -> Result<Scrubbed, Refused> {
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
        for secret in &self.secrets {
            let fake = secret.iter().all(|&byte| byte == FAKE_BYTE || byte == b' ');
            let within = |all: &[u8]| all.windows(secret.len()).any(|part| part == &secret[..]);
            if !fake && (within(&self.received) || within(&self.written)) {
                return Err(Refused(
                    "a value that was replaced occurs somewhere else in the recording".into(),
                ));
            }
        }
        let text = Recording {
            kind: Kind::Scrubbed,
            entries,
        }
        .to_text(&COMMENTS);
        if let Some(index) = text.lines().position(vin_shaped) {
            return Err(Refused(format!(
                "line {} of the result has the shape the leak scanner takes for a vehicle \
                 identification number",
                index + 1
            )));
        }
        Ok(Scrubbed {
            text,
            replaced: self.replaced,
        })
    }
}

fn refuse(line: usize, why: &str) -> Refused {
    Refused(format!("line {line}: {why}"))
}

/// The bytes written as pairs of hex digits.
fn bytes_of(digits: &[u8]) -> Vec<u8> {
    digits
        .chunks(2)
        .map(|pair| {
            let value = |digit: u8| (digit as char).to_digit(16).expect("checked hex digit");
            (value(pair[0]) * 16 + value(pair[1])) as u8
        })
        .collect()
}

/// How many leading bytes of an answer are kept. `payload` is the answer, or the part of
/// it in a first frame. `whole` says whether it is the whole answer.
fn kept(payload: &[u8], request: &[u8], whole: bool) -> usize {
    let harmless = match payload {
        // A negative response: the service refused and why.
        [0x7F, _, _] => true,
        // Tester present.
        [0x7E, _] => true,
        // Which PIDs of service 01 are supported.
        [0x41, pid, _, _, _, _] => pid % 0x20 == 0,
        _ => false,
    };
    if whole && harmless {
        return payload.len();
    }
    match (payload.first(), request.first()) {
        (Some(&answer), Some(&service)) if answer == service.wrapping_add(0x40) => {
            1 + payload[1..]
                .iter()
                .zip(&request[1..])
                .take_while(|(answer, asked)| answer == asked)
                .count()
        }
        _ => 0,
    }
}

fn is_banner(text: &str) -> bool {
    text.strip_prefix("ELM327 v").is_some_and(|version| {
        (1..=8).contains(&version.len())
            && version
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase() || byte == b'.')
    })
}

fn is_version(text: &str) -> bool {
    (1..=12).contains(&text.len())
        && text.starts_with(|first: char| first.is_ascii_digit())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
}

/// `STN2232 v5.13.1`, with or without a date in brackets after it.
fn is_firmware(text: &str) -> bool {
    let mut words = text.split(' ');
    let chip = words.next().and_then(|word| word.strip_prefix("STN"));
    let version = words.next().and_then(|word| word.strip_prefix('v'));
    let date = words.next().map(|word| {
        word.strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|date| date.len() == 10 && is_version(date))
    });
    chip.is_some_and(|chip| {
        (3..=5).contains(&chip.len()) && is_version(chip) && !chip.contains('.')
    }) && version.is_some_and(is_version)
        && date != Some(false)
        && words.next().is_none()
}

/// `OBDLink EX r2.7.1`: a name of at most three short words, then a hardware revision.
fn is_device(text: &str) -> bool {
    let Some((name, revision)) = text.rsplit_once(" r") else {
        return false;
    };
    let words: Vec<&str> = name.split(' ').collect();
    is_version(revision)
        && (1..=3).contains(&words.len())
        && words.iter().all(|word| {
            (1..=8).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_alphanumeric())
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

/// `HS CAN (ISO 15765, 500K/11B)`: upper case words, digits and a little punctuation.
fn is_protocol_name(text: &str) -> bool {
    (1..=48).contains(&text.len())
        && text.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || b" (),/-.".contains(&byte)
        })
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
