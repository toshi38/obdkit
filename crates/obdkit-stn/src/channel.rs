//! One command in, one reply out.
//!
//! The adapter reads a line ending in a carriage return, prints its reply, and ends with a
//! `>` prompt. Four properties of the command line shape this module:
//!
//! - An empty line makes the adapter repeat its previous command, so an empty command is
//!   never sent.
//! - Any character arriving while a command is running interrupts it. After a timeout the
//!   adapter may still be busy, so the next command is preceded by a resynchronisation.
//! - The adapter can restart on its own (a supply voltage dip, a wake from sleep) and comes
//!   back with its default settings. A command sent after that would run on those defaults.
//! - An adapter that is restarting can start reading in the middle of a line, and runs
//!   what is left of the line as a command of its own. On its defaults it transmits any
//!   line of hex digits as a request on the functional address.
//!
//! # The shape of a line
//!
//! Every line is written by `Channel::write_line`, and nowhere else. Initialisation
//! turns the adapter's batched commands on (`STBC 1`), which lets one line hold several
//! commands separated by `|`, and tells the channel so. From then on a line is one
//! command, `|`, and the command `ATSS`, which the manual documents as doing nothing and
//! answering `OK`. The channel adds that ending itself and refuses to write a line
//! without it. What follows from it:
//!
//! - No suffix of a line is a line of hex digits, with or without the spaces the adapter
//!   ignores: every suffix ends in `S`.
//! - A suffix that includes the `|` is refused by a restarted adapter, on which batched
//!   commands are off again. That covers the whole line too.
//! - The suffixes left are `ATSS`, `TSS`, `SS`, `S` and the carriage return alone. Only
//!   `ATSS` is a command, and it does nothing.
//!
//! So a restarted adapter that reads a line, or the end of one, transmits nothing. This
//! holds for what the adapter receives without losing characters from its middle: a line
//! that lost its `|ATSS` and kept hex digits before it is outside what a line's shape can
//! prevent.
//!
//! Before batching is on, the lines written are `ATI`, `ATWS` and `STBC 1` (after the
//! space that starts a resynchronisation), and no others. Their suffixes are listed in
//! `docs/driver.md`: two suffixes of `STBC 1` are hex digits.
//!
//! # The reply to a line
//!
//! The adapter answers each command of a batch in turn, with `|` between the answers:
//! `12.6V\r\r|OK\r\r>`. The second answer is the `OK` of `ATSS`, and only an adapter with
//! batching on prints it, which means one that has not restarted since initialisation. A
//! reply without it is accepted in one case only: a single answer that holds one of the
//! adapter's error messages, since the adapter ends a batch at an error. Anything else is
//! an error here, and the next command is preceded by a resynchronisation.
//!
//! # Restarts
//!
//! Restarts are caught four ways. Once initialisation has turned echo off, every byte
//! received passes through one scanner that looks for the restart banner, wherever it
//! falls: between commands, inside a reply, after a prompt, or split across reads. (The
//! scanner is off only while the driver asks the adapter to identify itself, whose answer
//! looks like a banner.) Any input at all arriving between commands is treated as a sign
//! that something is off and forces a resynchronisation before the next command. A reply
//! that begins with an echo of the line, or of the end of the line, proves the settings
//! were lost. And the `OK` of the terminator is missing from whatever a restarted adapter
//! answers. After a restart is seen, nothing is sent until the channel is told that a
//! fresh initialisation is starting.
//!
//! This module is private to the crate. Everything sent to the adapter is composed by the
//! `adapter` module.

use crate::error::{Error, Fault, Result};
use crate::link::Link;
use std::time::Duration;

/// Longest reply accepted, to bound memory if something other than an adapter is talking.
pub(crate) const MAX_REPLY_BYTES: usize = 1 << 20;
/// Longest command the driver will send.
pub(crate) const MAX_COMMAND_BYTES: usize = 512;
/// The command that turns the adapter's batched commands on.
pub(crate) const BATCHING_ON: &str = "STBC 1";
/// What separates the commands of a batch, and their answers.
const SEPARATOR: char = '|';
/// The command that ends every line once batching is on. The manual: "implemented as a
/// no-op", "returns 'OK' for backwards compatibility but has no effect on the device
/// behavior".
const NO_OPERATION: &str = "ATSS";
/// The only lines written while batching is off.
const UNSHAPED_LINES: [&str; 3] = ["ATI", "ATWS", BATCHING_ON];
/// How long the line must stay silent after an interrupt, or after unprompted input.
const QUIET: Duration = Duration::from_millis(200);
/// Longest wait for unprompted input to stop.
const SETTLE_LIMIT: Duration = Duration::from_secs(2);
const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(2);
const IDENTIFY_ATTEMPTS: usize = 3;
const READ_SLICE: Duration = Duration::from_millis(50);
const DRAIN_SLICE: Duration = Duration::from_millis(1);
/// What a restarted adapter prints unprompted.
const RESTART_MARKERS: [&[u8]; 2] = [b"LV RESET", b"ELM327"];
/// Bytes kept from one read to the next so a marker split across reads is still found.
const SCAN_OVERLAP: usize = 7;

/// How long a reply is waited for.
///
/// A plain `Duration` converts to a fixed wait: no prompt within that time is a timeout.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Patience {
    /// The longest silence accepted. Every byte received starts it again.
    pub(crate) silence: Duration,
    /// The longest wait in all, however much arrives.
    pub(crate) limit: Duration,
}

impl From<Duration> for Patience {
    fn from(timeout: Duration) -> Self {
        Patience {
            silence: timeout,
            limit: timeout,
        }
    }
}

/// What the adapter printed in answer to one line, up to the prompt.
struct Reply {
    /// The lines of each answer. A line written without the terminator has one answer.
    answers: Vec<Vec<String>>,
    /// Whether a `|` stood anywhere but at the start of a line, where the adapter puts
    /// the one that separates two answers.
    stray_separator: bool,
}

impl Reply {
    /// Whether the reply is one answer followed by the `OK` of the terminator.
    fn is_terminated(&self) -> bool {
        !self.stray_separator && self.answers.len() == 2 && self.answers[1] == ["OK"]
    }

    /// Whether the reply is a single answer in which the adapter reports an error. The
    /// adapter ends a batch there, so no `OK` follows.
    fn ended_at_an_error(&self) -> bool {
        !self.stray_separator
            && self.answers.len() == 1
            && self.answers[0].iter().any(|line| ends_a_batch(line))
    }

    fn describe(&self) -> String {
        let answers: Vec<String> = self.answers.iter().map(|lines| lines.join(" | ")).collect();
        answers.join(" || ")
    }
}

/// The command/reply channel to an adapter.
pub(crate) struct Channel {
    link: Box<dyn Link>,
    in_sync: bool,
    /// Whether initialisation has turned the adapter's batched commands on. Every line
    /// written while this is set ends with the terminator.
    shaped: bool,
    /// Whether the driver has turned the adapter's echo off.
    echo_off: bool,
    /// Whether received bytes are being checked for a restart banner.
    watching: bool,
    restart_seen: bool,
    tail: Vec<u8>,
    /// Whether the reply to the most recent command began with an echo of it.
    last_echoed: bool,
    /// Whether bytes followed the prompt of the most recent reply in the same read.
    trailing_input: bool,
    resynchronisations: u64,
}

impl Channel {
    /// Wraps a link. Nothing is sent until the first command.
    pub(crate) fn new(link: Box<dyn Link>) -> Self {
        Self {
            link,
            in_sync: false,
            shaped: false,
            echo_off: false,
            watching: false,
            restart_seen: false,
            tail: Vec::new(),
            last_echoed: false,
            trailing_input: false,
            resynchronisations: 0,
        }
    }

    /// Starts an initialisation: forgets any restart seen, stops watching for banners (the
    /// initialisation prints one itself), takes batching and echo to be in an unknown
    /// state and brings the adapter to an idle prompt.
    pub(crate) fn begin_initialisation(&mut self) -> Result<()> {
        self.shaped = false;
        self.echo_off = false;
        self.watching = false;
        self.restart_seen = false;
        self.tail.clear();
        self.resync()
    }

    /// Records that the adapter has answered `OK` to [`BATCHING_ON`]. Every line from now
    /// on is written with the terminator, and its reply has to end with the terminator's
    /// `OK`, so the first line written after this proves that batching really is on.
    pub(crate) fn batching_is_on(&mut self) {
        self.shaped = true;
    }

    /// Records that the adapter's echo is now off, and starts watching for restarts.
    pub(crate) fn echo_is_off(&mut self) {
        self.echo_off = true;
        self.watching = true;
        self.tail.clear();
    }

    /// Sends one command and returns the lines of its answer, without the prompt, without
    /// the echo that an adapter with echo on prints, and without the `OK` of the
    /// terminator, which has to be there.
    ///
    /// Fault messages are returned as lines like any other; callers decide what they mean.
    /// A reply that ends without the terminator's `OK` is returned only if one of its
    /// lines is such a message. Returns `Error::AdapterReset` if the adapter has
    /// restarted. When the restart is noticed before the command is written, the command
    /// is not sent.
    pub(crate) fn command(&mut self, command: &str, timeout: Duration) -> Result<Vec<String>> {
        self.check(command)?;
        self.prepare()?;
        self.send(command, timeout.into())
    }

    /// Like [`Channel::command`], but refuses to send if the line turns out not to be idle.
    ///
    /// For a diagnostic request: after a resynchronisation the caller's idea of how the
    /// adapter is set up can no longer be trusted, so the request must not go out on it.
    pub(crate) fn command_if_idle(
        &mut self,
        command: &str,
        patience: impl Into<Patience>,
    ) -> Result<Vec<String>> {
        self.check(command)?;
        if self.prepare()? {
            return Err(Error::UnexpectedReply {
                command: command.into(),
                reply: "the adapter was not idle, so the request was not sent".into(),
            });
        }
        self.send(command, patience.into())
    }

    /// Refuses a command that could not be written as a line, before anything is done
    /// for it.
    fn check(&self, command: &str) -> Result<()> {
        validate(command)?;
        check_shape(&self.line_for(command), self.shaped)
    }

    /// The line that `command` is written as: with the terminator once batching is on.
    fn line_for(&self, command: &str) -> String {
        if self.shaped {
            format!("{command}{SEPARATOR}{NO_OPERATION}")
        } else {
            command.to_owned()
        }
    }

    /// Makes sure the adapter is at an idle prompt, resynchronising if a command timed out
    /// or anything arrived unprompted. Returns whether a resynchronisation was needed.
    pub(crate) fn prepare(&mut self) -> Result<bool> {
        if self.restart_seen {
            return Err(Error::AdapterReset);
        }
        let mut resynchronised = false;
        if !self.in_sync {
            self.resync()?;
            resynchronised = true;
        }
        self.in_sync = false;
        if self.settle()? {
            // Something arrived unprompted. Make sure the adapter is where we think it is.
            self.resync()?;
            resynchronised = true;
        }
        self.in_sync = true;
        Ok(resynchronised)
    }

    /// Whether the reply to the most recent command began with an echo of the command.
    pub(crate) fn last_reply_was_echoed(&self) -> bool {
        self.last_echoed
    }

    /// How many times the adapter has had to be resynchronised. A caller that set the
    /// adapter up for something compares this before relying on that setup.
    pub(crate) fn resynchronisations(&self) -> u64 {
        self.resynchronisations
    }

    fn send(&mut self, command: &str, patience: Patience) -> Result<Vec<String>> {
        // Until the reply has been accepted, the next command resynchronises first.
        self.in_sync = false;
        let mut reply = self.exchange(command, patience)?;
        if self.shaped && !reply.is_terminated() && !reply.ended_at_an_error() {
            return Err(Error::UnexpectedReply {
                command: command.into(),
                reply: format!(
                    "`{}`, which does not end with the `OK` of `{NO_OPERATION}`: the line did \
                     not run as a batch, or this is not its reply",
                    reply.describe()
                ),
            });
        }
        // Anything that came after the prompt was not asked for: resynchronise next time.
        self.in_sync = !self.trailing_input;
        Ok(reply.answers.swap_remove(0))
    }

    /// Brings the adapter to an idle prompt, whatever it was doing, and checks that it
    /// still identifies itself.
    fn resync(&mut self) -> Result<()> {
        self.in_sync = false;
        self.resynchronisations += 1;
        // If the adapter is streaming (left in a monitoring mode, say) the line never goes
        // quiet by itself. Only that case is let through: the space below is what stops it.
        match self.settle() {
            Err(Error::UnexpectedReply { .. }) => {}
            other => {
                other?;
            }
        }
        self.check_restart()?;
        self.interrupt()?;
        let quiet_until = self.link.now() + QUIET;
        while self.link.now() < quiet_until {
            if self.pull(READ_SLICE)?.contains(&b'>') {
                break;
            }
        }
        self.settle()?;
        self.check_restart()?;

        // The identity reply names the adapter just as a restart banner does, so the
        // scanner is off while asking. A restart in this window still shows as an echo.
        let was_watching = std::mem::replace(&mut self.watching, false);
        let result = self.identify();
        self.tail.clear();
        self.watching = was_watching;
        result?;
        self.in_sync = true;
        Ok(())
    }

    /// Asks the adapter to identify itself. A late reply to an earlier command can arrive
    /// first, so after a wrong answer the line is left to go quiet before asking again.
    ///
    /// With batching on, the question is a line like any other, and its answer counts
    /// only with the `OK` of the terminator after it. The banner of an adapter that has
    /// just restarted reads the same as the answer, but has no such `OK`, and a restarted
    /// adapter asked the question echoes it and answers `?`.
    fn identify(&mut self) -> Result<()> {
        let mut last = String::new();
        for _ in 0..IDENTIFY_ATTEMPTS {
            let reply = self.exchange("ATI", IDENTIFY_TIMEOUT.into())?;
            let whole = if self.shaped {
                reply.is_terminated()
            } else {
                reply.answers.len() == 1
            };
            if whole && is_identity(&reply.answers[0]) && !self.trailing_input {
                return Ok(());
            }
            last = reply.describe();
            self.wait_for_quiet()?;
        }
        Err(Error::UnexpectedReply {
            command: "ATI".into(),
            reply: last,
        })
    }

    /// Writes a command as a line and reads its reply.
    fn exchange(&mut self, command: &str, patience: Patience) -> Result<Reply> {
        let line = self.line_for(command);
        self.write_line(&line)?;
        let raw = self.read_to_prompt(command, patience);
        self.check_restart()?;
        let text = printable(&raw?);
        let mut body = text.trim_start_matches(['\r', '\n', ' ']);
        let first = body.split(['\r', '\n']).next().unwrap_or("").trim_end();
        self.last_echoed = first == line;
        // Echo was off. An adapter that echoes the line, or the end of it that it read
        // while restarting, has lost its settings. No answer of the adapter's own ends in
        // the last characters of a line.
        if self.echo_off && !first.is_empty() && line.ends_with(first) {
            self.restart_seen = true;
            return Err(Error::AdapterReset);
        }
        if self.last_echoed {
            body = &body[first.len()..];
        }
        Ok(if self.shaped {
            answers(body)
        } else {
            Reply {
                answers: vec![reply_lines(body)],
                stray_separator: false,
            }
        })
    }

    /// Writes one line and its carriage return. Every line the driver sends is written
    /// here, and is refused here unless it has the shape described at the top of this
    /// module: with batching on, one command and the terminator; before that, one of the
    /// three lines an initialisation starts with.
    fn write_line(&mut self, line: &str) -> Result<()> {
        check_shape(line, self.shaped)?;
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\r');
        self.link.write_all(&bytes)?;
        Ok(())
    }

    /// Writes the one thing that is not a line: a single space, which interrupts a
    /// running command and is ignored at the start of an idle line.
    fn interrupt(&mut self) -> Result<()> {
        self.link.write_all(b" ")?;
        Ok(())
    }

    /// Reads input that arrived unprompted until the line has been silent for a while.
    /// Returns whether there was any.
    fn settle(&mut self) -> Result<bool> {
        if self.pull(DRAIN_SLICE)?.is_empty() {
            self.check_restart()?;
            return Ok(false);
        }
        self.wait_for_quiet()?;
        Ok(true)
    }

    /// Reads and drops input until nothing has arrived for the quiet period. Fails if the
    /// adapter restarted, or if it is still sending when the limit is reached.
    fn wait_for_quiet(&mut self) -> Result<()> {
        let give_up = self.link.now() + SETTLE_LIMIT;
        let mut quiet_until = self.link.now() + QUIET;
        while self.link.now() < quiet_until {
            if self.link.now() >= give_up {
                self.check_restart()?;
                return Err(Error::UnexpectedReply {
                    command: "(between commands)".into(),
                    reply: "the adapter keeps sending without being asked".into(),
                });
            }
            if !self.pull(READ_SLICE)?.is_empty() {
                quiet_until = self.link.now() + QUIET;
            }
        }
        self.check_restart()
    }

    /// Reads a reply up to its prompt. The adapter prints the prompt at the start of a
    /// line, so a `>` anywhere else is part of a line: the PowerSave summary has one in
    /// `VL WAKE: OFF, >13.20V FOR 1 s`.
    fn read_to_prompt(&mut self, command: &str, patience: Patience) -> Result<Vec<u8>> {
        let give_up = self.link.now() + patience.limit;
        let mut silent_since = self.link.now();
        let mut reply: Vec<u8> = Vec::new();
        self.trailing_input = false;
        loop {
            let now = self.link.now();
            let deadline = give_up.min(silent_since + patience.silence);
            if now >= deadline {
                return Err(Error::Timeout {
                    command: command.into(),
                });
            }
            let chunk = self.pull((deadline - now).min(READ_SLICE))?;
            if !chunk.is_empty() {
                silent_since = self.link.now();
            }
            for (index, &byte) in chunk.iter().enumerate() {
                let line_start = matches!(reply.last(), None | Some(b'\r' | b'\n'));
                if byte == b'>' && line_start {
                    self.trailing_input = index + 1 < chunk.len();
                    return Ok(reply);
                }
                // NUL bytes carry nothing and are left out, so that one cannot hide the
                // start of a line.
                if byte != 0 {
                    reply.push(byte);
                }
            }
            if reply.len() > MAX_REPLY_BYTES {
                return Err(Error::UnexpectedReply {
                    command: command.into(),
                    reply: format!("more than {MAX_REPLY_BYTES} bytes without a prompt"),
                });
            }
        }
    }

    /// Reads from the link. Every byte the driver receives comes through here, so every
    /// byte is checked for a restart banner.
    fn pull(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let mut chunk = [0u8; 512];
        let count = self.link.read(&mut chunk, timeout)?;
        let received = chunk[..count].to_vec();
        if self.watching && count > 0 {
            let mut window = std::mem::take(&mut self.tail);
            window.extend_from_slice(&received);
            if RESTART_MARKERS
                .iter()
                .any(|marker| window.windows(marker.len()).any(|part| part == *marker))
            {
                self.restart_seen = true;
            }
            let keep = window.len().min(SCAN_OVERLAP);
            self.tail = window[window.len() - keep..].to_vec();
        }
        Ok(received)
    }

    fn check_restart(&self) -> Result<()> {
        if self.restart_seen {
            Err(Error::AdapterReset)
        } else {
            Ok(())
        }
    }
}

fn is_identity(lines: &[String]) -> bool {
    lines.len() == 1 && lines[0].contains("ELM327")
}

/// Whether the adapter ends a batch after printing `line`. The manual: "If any command in
/// the batch produces an error message, other than NO DATA, batch execution will
/// terminate immediately."
fn ends_a_batch(line: &str) -> bool {
    Fault::from_line(line)
        .or_else(|| Fault::from_line_suffix(line))
        .is_some_and(|fault| fault != Fault::NoData)
}

/// Refuses anything that is not a single command of printable ASCII with a letter or digit
/// in it. The `|` that separates the commands of a batch is the channel's to write.
fn validate(command: &str) -> Result<()> {
    if !command.bytes().any(|byte| byte.is_ascii_alphanumeric()) {
        return Err(Error::InvalidCommand(
            "no letter or digit (an empty line makes the adapter repeat its previous command)"
                .into(),
        ));
    }
    if command.len() > MAX_COMMAND_BYTES {
        return Err(Error::InvalidCommand(format!(
            "{} bytes, more than the {MAX_COMMAND_BYTES} allowed",
            command.len()
        )));
    }
    if let Some(bad) = command
        .bytes()
        .find(|byte| !(0x20..=0x7E).contains(byte) || *byte == b'>' || *byte == SEPARATOR as u8)
    {
        return Err(Error::InvalidCommand(format!(
            "contains byte 0x{bad:02X}; only printable ASCII without `>` and `{SEPARATOR}` is \
             sent"
        )));
    }
    Ok(())
}

/// Refuses a line that may not be written in the state the adapter is in.
///
/// With batching on (`shaped`), a line is one command, the separator and the no-op, so
/// that no end of it is a line of hex digits and the only end that is a command does
/// nothing. With batching off, only the lines that an initialisation starts with are
/// written.
fn check_shape(line: &str, shaped: bool) -> Result<()> {
    if !shaped {
        return if UNSHAPED_LINES.contains(&line) {
            Ok(())
        } else {
            Err(Error::InvalidCommand(format!(
                "`{line}` is not one of the lines sent before batched commands are on"
            )))
        };
    }
    match line.split_once(SEPARATOR) {
        Some((command, NO_OPERATION)) => validate(command),
        _ => Err(Error::InvalidCommand(format!(
            "`{line}` is not one command followed by `{SEPARATOR}{NO_OPERATION}`"
        ))),
    }
}

/// What was received as text: NUL bytes dropped, anything else that is not ASCII marked.
fn printable(raw: &[u8]) -> String {
    raw.iter()
        .filter(|&&byte| byte != 0)
        .map(|&byte| if byte.is_ascii() { byte as char } else { '?' })
        .collect()
}

/// Splits text into lines, dropping blank lines.
fn reply_lines(text: &str) -> Vec<String> {
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Splits the reply to a batch into the answers to its commands. The adapter ends each
/// answer with an empty line and starts the next with the separator, as in
/// `0.0V\r\r|OK\r\r`. A separator anywhere but at the start of a line is not one the
/// adapter put between two answers.
fn answers(body: &str) -> Reply {
    let mut stray_separator = false;
    let mut previous = '\r';
    for character in body.chars() {
        if character == SEPARATOR && !matches!(previous, '\r' | '\n') {
            stray_separator = true;
        }
        previous = character;
    }
    Reply {
        answers: body.split(SEPARATOR).map(reply_lines).collect(),
        stray_separator,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Sim, SimLink};

    const SECOND: Duration = Duration::from_secs(1);

    /// A request as the driver writes one, and the same as the simulated adapter knows
    /// it: without spaces.
    const REQUEST: &str = "STPX h:7E0, d:0100";
    const REQUEST_KEY: &str = "STPXH:7E0,D:0100";
    const OTHER_REQUEST: &str = "STPX h:7E0, d:22F190";

    /// A channel that has been through the start of an initialisation: in step, batching
    /// on, echo off.
    fn channel(sim: Sim) -> (SimLink, Channel) {
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command(BATCHING_ON, SECOND).unwrap(), ["OK"]);
        channel.batching_is_on();
        assert_eq!(channel.command("ATE0", SECOND).unwrap(), ["OK"]);
        channel.echo_is_off();
        link.0.borrow_mut().log.clear();
        (link, channel)
    }

    /// The lines the adapter received, each without the terminator if it had one.
    fn log(link: &SimLink) -> Vec<String> {
        let lines = link.0.borrow().log.clone();
        lines
            .iter()
            .map(|line| line.strip_suffix("|ATSS").unwrap_or(line).to_owned())
            .collect()
    }

    /// The lines the adapter received, exactly as written.
    fn lines(link: &SimLink) -> Vec<String> {
        link.0.borrow().log.clone()
    }

    #[test]
    fn validate_refuses_empty_punctuation_control_and_prompt_characters() {
        for bad in [
            "",
            "   ",
            ",",
            " , ",
            "ATI\r",
            "ATI\nATZ",
            "AT>",
            "AT\u{e9}",
            "AT\t",
            "AT\u{7f}",
            // The separator of a batch is the channel's to write.
            "ATRV|ATSS",
            "ATSH 7E0|0100",
            "|",
        ] {
            assert!(
                matches!(validate(bad), Err(Error::InvalidCommand(_))),
                "{bad:?}"
            );
        }
        assert!(validate(&"A".repeat(MAX_COMMAND_BYTES)).is_ok());
        assert!(validate(&"A".repeat(MAX_COMMAND_BYTES + 1)).is_err());
        assert!(validate("STCFCPA 7E0, 7E8").is_ok());
        assert!(validate("0100").is_ok());
    }

    #[test]
    fn reply_lines_drop_blank_lines_and_nul_bytes_and_mark_non_ascii() {
        let lines = |raw: &[u8]| reply_lines(&printable(raw));
        assert_eq!(lines(b"ATE0\rOK\r\r"), ["ATE0", "OK"]);
        assert_eq!(lines(b"\r\rELM327 v1.4b\r\r"), ["ELM327 v1.4b"]);
        assert_eq!(
            lines(b"\x007E8 06 41 00\r\n7E9 06 41 00\r\r"),
            ["7E8 06 41 00", "7E9 06 41 00"]
        );
        assert_eq!(lines(b"12.\xFF6V\r"), ["12.?6V"]);
        assert!(lines(b"\r\r").is_empty());
    }

    #[test]
    fn a_line_is_refused_unless_it_has_the_shape_for_the_state_the_adapter_is_in() {
        let refused = |line: &str, shaped: bool| {
            matches!(check_shape(line, shaped), Err(Error::InvalidCommand(_)))
        };
        // With batching on: one command, the separator and the no-op, and nothing else.
        for good in [
            "ATRV|ATSS",
            "ATI|ATSS",
            "ATSH 7E0|ATSS",
            "STFFCA 7E8, 7FF|ATSS",
            "STPX h:18DA10F1, d:22F190|ATSS",
        ] {
            assert!(check_shape(good, true).is_ok(), "{good}");
            assert!(refused(good, false), "{good} with batching off");
        }
        for bad in [
            "ATRV",
            "ATI",
            "ATWS",
            "STBC 1",
            "0100",
            "22F190",
            "STPX h:7E0, d:22F190",
            "ATSH 7E0",
            "ATRV|",
            "ATRV|ATS",
            "ATRV|ATSS ",
            "ATRV|ATSS|",
            "ATRV|ATI",
            "ATRV|0100",
            "ATRV|ATSS|0100",
            "ATSH 7E0|0100|ATSS",
            "ATSS|ATRV",
            "|ATSS",
            " |ATSS",
            "ATSS",
            "",
        ] {
            assert!(refused(bad, true), "{bad:?}");
        }
        // With batching off: the three lines of the start of an initialisation, exactly.
        for good in UNSHAPED_LINES {
            assert!(check_shape(good, false).is_ok(), "{good}");
        }
        assert_eq!(UNSHAPED_LINES, ["ATI", "ATWS", "STBC 1"]);
        for bad in [
            "ATE0", "ATRV", "STI", "0100", "ATZ", "STBC 0", "STBC1", " ATI", "ATI ", "",
        ] {
            assert!(refused(bad, false), "{bad:?}");
        }
    }

    #[test]
    fn nothing_is_written_for_a_line_without_the_terminator_once_batching_is_on() {
        let (link, mut channel) = channel(Sim::new());
        let before = written(&link);
        for line in ["ATRV", "0100", "STPX h:7E0, d:0100", "ATWS", "STBC 1"] {
            assert!(
                matches!(channel.write_line(line), Err(Error::InvalidCommand(_))),
                "{line}"
            );
        }
        assert_eq!(written(&link), before);
        // The terminator is added to every command on its way out, the identity question
        // of a resynchronisation included.
        channel.command("ATRV", SECOND).unwrap();
        channel.command_if_idle(REQUEST, SECOND).unwrap();
        link.0.borrow_mut().inject(b"noise\r\r>");
        channel.command("STDI", SECOND).unwrap();
        assert_eq!(
            lines(&link),
            [
                "ATRV|ATSS",
                "STPX h:7E0, d:0100|ATSS",
                " ATI|ATSS",
                "STDI|ATSS"
            ]
        );
        let all = String::from_utf8(link.0.borrow().written[before..].to_vec()).unwrap();
        assert_eq!(
            all,
            "ATRV|ATSS\rSTPX h:7E0, d:0100|ATSS\r ATI|ATSS\rSTDI|ATSS\r"
        );
    }

    #[test]
    fn before_batching_is_on_only_the_lines_of_an_initialisation_are_written() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        let before = written(&link);
        for command in ["ATE0", "ATRV", "STI", "STPX h:7E0, d:0100", "0100"] {
            assert!(
                matches!(
                    channel.command(command, SECOND),
                    Err(Error::InvalidCommand(_))
                ),
                "{command}"
            );
        }
        assert_eq!(written(&link), before);
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
        assert_eq!(channel.command(BATCHING_ON, SECOND).unwrap(), ["OK"]);
        // A new initialisation starts from an adapter in an unknown state again.
        channel.batching_is_on();
        channel.begin_initialisation().unwrap();
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::InvalidCommand(_))
        ));
    }

    /// The reply of a channel with batching on and echo off to `ATRV`, when the adapter
    /// prints `reply` and nothing else.
    fn replied(reply: &[u8]) -> (Result<Vec<String>>, SimLink, Channel) {
        let mut sim = Sim::new();
        sim.read_chunk = 512;
        let (link, mut channel) = channel(sim);
        link.0.borrow_mut().lose_next_command_and_print = Some(reply.to_vec());
        let result = channel.command("ATRV", SECOND);
        (result, link, channel)
    }

    #[test]
    fn the_answers_of_a_batch_are_split_at_the_separator_the_adapter_prints() {
        // The bytes a real adapter printed, with batching on and echo off.
        for (reply, expected) in [
            (&b"OK\r\r|OK\r\r>"[..], vec!["OK"]),
            (b"STN2232 v5.13.1\r\r|OK\r\r>", vec!["STN2232 v5.13.1"]),
            (b"0.0V\r\r|OK\r\r>", vec!["0.0V"]),
            // The batch goes on after a bus error.
            (b"CAN ERROR\r\r|OK\r\r>", vec!["CAN ERROR"]),
            // And stops at an unknown command: no `OK` follows.
            (b"?\r\r>", vec!["?"]),
        ] {
            let (result, _, _) = replied(reply);
            assert_eq!(result.unwrap(), expected);
        }
        // Several lines in the answer, a `>` inside one of them, and line feeds.
        let (result, _, _) = replied(
            b"VL SLEEP:   OFF, <13.00V FOR 600 s\rVL WAKE:    OFF, >13.20V FOR 1 s\r\r|OK\r\r>",
        );
        assert_eq!(
            result.unwrap(),
            [
                "VL SLEEP:   OFF, <13.00V FOR 600 s",
                "VL WAKE:    OFF, >13.20V FOR 1 s"
            ]
        );
        let (result, _, _) = replied(b"7E8 03 41 0C 00\r\n7E9 03 41 0C 00\r\n\r\n|OK\r\n\r\n>");
        assert_eq!(result.unwrap(), ["7E8 03 41 0C 00", "7E9 03 41 0C 00"]);
        // An answer with nothing in it, and NUL bytes anywhere.
        let (result, _, _) = replied(b"\r\r|OK\r\r>");
        assert!(result.unwrap().is_empty());
        let (result, _, _) = replied(b"\x0012.6V\r\r\x00|\x00OK\r\r\x00>");
        assert_eq!(result.unwrap(), ["12.6V"]);
    }

    #[test]
    fn an_error_message_in_the_only_answer_explains_a_missing_ok() {
        // The manual: every error message but `NO DATA` ends a batch.
        for reply in [
            &b"?\r\r>"[..],
            b"CAN ERROR\r\r>",
            b"BUS BUSY\r\r>",
            b"FC RX TIMEOUT\r\r>",
            b"7E8 03 41 0C 00\rBUFFER FULL\r\r>",
            b"7E8 03 41 0C 00 <RX ERROR\r\r>",
            b"SEARCHING...\rUNABLE TO CONNECT\r\r>",
            b"OUT OF MEMORY\r\r>",
            b"STOPPED\r\r>",
        ] {
            let (result, _, mut channel) = replied(reply);
            let lines = result.unwrap();
            assert!(lines.iter().any(|line| ends_a_batch(line)), "{lines:?}");
            // The reply was the line's own: no resynchronisation follows.
            let before = channel.resynchronisations();
            assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
            assert_eq!(channel.resynchronisations(), before);
        }
        assert!(!ends_a_batch("NO DATA") && !ends_a_batch("OK") && !ends_a_batch("12.6V"));
    }

    #[test]
    fn a_reply_without_the_ok_of_the_terminator_is_an_error_and_forces_a_resynchronisation() {
        for reply in [
            // The answer alone: what an adapter that did not run the line as a batch prints.
            &b"12.6V\r\r>"[..],
            b"OK\r\r>",
            b"NO DATA\r\r>",
            b"7E8 03 41 0C 00\r\r>",
            b"\r\r>",
            b">",
            // Something else where the `OK` should stand, or after it.
            b"12.6V\r\r|FINE\r\r>",
            b"12.6V\r\r|?\r\r>",
            b"12.6V\r\r|OK\rOK\r\r>",
            b"12.6V\r\r|\r\r>",
            b"12.6V\r\r|12.6V\r\r>",
            b"12.6V\r\r|CAN ERROR\r\r>",
            // An error message in the answer does not excuse a wrong second answer.
            b"?\r\r|?\r\r>",
            b"CAN ERROR\r\r|NO DATA\r\r>",
            // More answers than the line has commands.
            b"12.6V\r\r|OK\r\r|OK\r\r>",
            b"OK\r\r|12.6V\r\r|OK\r\r>",
            b"?\r\r|OK\r\r|OK\r\r>",
            // A separator that does not stand at the start of a line.
            b"12.6V|OK\r\r>",
            b"12.6V\r\r|OK|\r\r>",
            b"12.6V\r\r |OK\r\r>",
            b"? |\r\r>",
            b"12|6V\r\r|OK\r\r>",
        ] {
            let (result, link, mut channel) = replied(reply);
            match result {
                Err(Error::UnexpectedReply { command, reply }) => {
                    assert_eq!(command, "ATRV");
                    assert!(
                        reply.contains("does not end with the `OK` of `ATSS`"),
                        "{reply}"
                    );
                }
                other => panic!("{:?}: {other:?}", String::from_utf8_lossy(reply)),
            }
            // The next command starts with a resynchronisation, whose answer has to come
            // with the `OK`, so a request cannot follow directly.
            let before = channel.resynchronisations();
            assert!(matches!(
                channel.command_if_idle(REQUEST, SECOND),
                Err(Error::UnexpectedReply { .. })
            ));
            assert_eq!(channel.resynchronisations(), before + 1);
            assert_eq!(link.0.borrow().requests("0100"), 0);
            assert_eq!(log(&link).last().unwrap(), " ATI");
        }
    }

    #[test]
    fn a_prompt_inside_a_line_does_not_end_the_reply_and_one_at_the_start_of_a_line_does() {
        // Bytes after the prompt are unprompted input, as before.
        let (result, _, mut channel) = replied(b"12.6V\r\r|OK\r\r>7E8 03 41 0C 00\r\r>");
        assert_eq!(result.unwrap(), ["12.6V"]);
        let before = channel.resynchronisations();
        channel.command("ATRV", SECOND).unwrap();
        assert_eq!(channel.resynchronisations(), before + 1);
        // A prompt in the middle of the first answer cuts the reply short: an error.
        let (result, _, _) = replied(b"12.6V\r>\r|OK\r\r>");
        assert!(matches!(result, Err(Error::UnexpectedReply { .. })));
        // A `>` that is not at the start of a line is part of the line.
        let (result, _, _) = replied(b"A>B\r\r|OK\r\r>");
        assert_eq!(result.unwrap(), ["A>B"]);
    }

    #[test]
    fn an_echo_of_the_line_or_of_its_end_proves_a_restart() {
        // A restarted adapter echoes what it read and refuses it. It may have read the
        // whole line or only the end of it.
        let line = "ATRV|ATSS";
        for from in 0..line.len() {
            let mut reply = line.as_bytes()[from..].to_vec();
            reply.extend_from_slice(b"\r?\r\r>");
            let (result, link, mut channel) = replied(&reply);
            assert!(
                matches!(result, Err(Error::AdapterReset)),
                "{:?}",
                &line[from..]
            );
            let before = written(&link);
            assert!(matches!(
                channel.command("ATRV", SECOND),
                Err(Error::AdapterReset)
            ));
            assert_eq!(written(&link), before);
        }
        // Whatever follows the echo: an adapter that kept its settings does not echo.
        for reply in [
            &b"ATRV|ATSS\r12.6V\r\r|OK\r\r>"[..],
            b"ATRV|ATSS\rOK\r\r>",
            b"\r\rATRV|ATSS\r?\r\r>",
            b"SS\r\r>",
        ] {
            let (result, _, _) = replied(reply);
            assert!(matches!(result, Err(Error::AdapterReset)));
        }
        // The carriage return alone, read by an adapter that restarted: the reply is the
        // refusal of an empty line, with nothing in it that tells it from a refused
        // command. The next line shows the restart.
        let (result, _, _) = replied(b"\r?\r\r>");
        assert_eq!(result.unwrap(), ["?"]);
        // While echo is on, an echoed line is no sign of anything, and only the whole
        // line counts as an echo.
        let link = SimLink::new(Sim::new());
        let mut echoing = Channel::new(Box::new(link.clone()));
        echoing.begin_initialisation().unwrap();
        echoing.command(BATCHING_ON, SECOND).unwrap();
        echoing.batching_is_on();
        assert_eq!(echoing.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert!(echoing.last_reply_was_echoed());
        link.0.borrow_mut().lose_next_command_and_print = Some(b"SS\r12.6V\r\r|OK\r\r>".to_vec());
        assert_eq!(echoing.command("ATRV", SECOND).unwrap(), ["SS", "12.6V"]);
        assert!(!echoing.last_reply_was_echoed());
    }

    #[test]
    fn a_restart_banner_inside_a_batch_reply_is_a_restart() {
        for reply in [
            &b"12.6V\r\r|\r\rELM327 v1.4b\r\r>"[..],
            b"\r\rLV RESET\r\rELM327 v1.4b\r\r>",
            b"12.6V\r\r|OK\r\r>\r\rELM327 v1.4b\r\r>",
            b"7E8 03 41\r\rLV RESET\r\r|OK\r\r>",
        ] {
            let (result, _, _) = replied(reply);
            assert!(
                matches!(result, Err(Error::AdapterReset)),
                "{:?}",
                String::from_utf8_lossy(reply)
            );
        }
    }

    #[test]
    fn initialisation_resynchronises_once_and_strips_the_echo_while_it_is_on() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
        assert_eq!(channel.command(BATCHING_ON, SECOND).unwrap(), ["OK"]);
        assert!(channel.last_reply_was_echoed());
        channel.batching_is_on();
        // Echo is still on: the whole line comes back, and then the answers.
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert!(channel.last_reply_was_echoed());
        assert_eq!(channel.command("BOGUS", SECOND).unwrap(), ["?"]);
        assert_eq!(channel.command("ATE0", SECOND).unwrap(), ["OK"]);
        assert!(channel.last_reply_was_echoed());
        channel.echo_is_off();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert!(!channel.last_reply_was_echoed());
        assert_eq!(
            lines(&link),
            [
                " ATI",
                "ATWS",
                "STBC 1",
                "ATRV|ATSS",
                "BOGUS|ATSS",
                "ATE0|ATSS",
                "ATRV|ATSS"
            ]
        );
    }

    #[test]
    fn a_new_channel_resynchronises_before_its_first_command() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link.clone()));
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
        assert_eq!(lines(&link), [" ATI", "ATWS"]);
    }

    #[test]
    fn invalid_commands_are_not_sent() {
        let (link, mut channel) = channel(Sim::new());
        let before = link.0.borrow().written.len();
        for bad in ["", "  ", ",", "ATI\r", "AT\nI"] {
            assert!(matches!(
                channel.command(bad, SECOND),
                Err(Error::InvalidCommand(_))
            ));
            assert!(matches!(
                channel.command_if_idle(bad, SECOND),
                Err(Error::InvalidCommand(_))
            ));
        }
        assert!(log(&link).is_empty());
        assert_eq!(link.0.borrow().written.len(), before);
    }

    fn written(link: &SimLink) -> usize {
        link.0.borrow().written.len()
    }

    #[test]
    fn a_request_is_refused_after_a_timeout_forced_a_resynchronisation() {
        let mut sim = Sim::new();
        sim.hang_on = Some(REQUEST_KEY.into());
        let (link, mut channel) = channel(sim);
        assert!(matches!(
            channel.command_if_idle(REQUEST, Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        link.0.borrow_mut().hang_on = None;
        let before = channel.resynchronisations();
        assert!(matches!(
            channel.command_if_idle(OTHER_REQUEST, SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().requests("22F190"), 0);
        assert_eq!(channel.resynchronisations(), before + 1);
        assert_eq!(channel.command_if_idle("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(channel.resynchronisations(), before + 1);
    }

    #[test]
    fn an_identity_answer_counts_only_with_the_ok_of_the_terminator_after_it() {
        // The banner of a restart reads the same as the answer and has no `OK` after it.
        // Here it arrives in place of the answer, with the adapter otherwise as it was.
        let (link, mut lost) = channel(Sim::new());
        link.0.borrow_mut().inject(b"noise\r\r>");
        link.0.borrow_mut().lose_next_command_and_print = Some(b"ELM327 v1.4b\r\r>".to_vec());
        assert_eq!(lost.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        // The first question never reached the adapter's log, and the second did.
        assert_eq!(log(&link), ["ATI", "ATRV"]);
        let written = String::from_utf8(link.0.borrow().written.clone()).unwrap();
        assert_eq!(written.matches("ATI|ATSS\r").count(), 2);

        // An answer that is not the identity is not believed either, `OK` or not.
        let (link, mut odd) = channel(Sim::new());
        link.0.borrow_mut().inject(b"noise\r\r>");
        link.0.borrow_mut().ati_answers = [vec!["OK".to_string()]].into();
        assert_eq!(odd.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), [" ATI", "ATI", "ATRV"]);

        // One good answer with its `OK` is enough.
        let (link, mut good) = channel(Sim::new());
        link.0.borrow_mut().inject(b"noise\r\r>");
        assert_eq!(good.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(lines(&link), [" ATI|ATSS", "ATRV|ATSS"]);
    }

    #[test]
    fn a_device_that_never_identifies_is_asked_a_fixed_number_of_times() {
        let mut sim = Sim::new();
        sim.overrides.push(("ATI".into(), vec!["OK".into()]));
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        assert!(matches!(
            channel.command("ATWS", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().count("ATI"), 3);
        assert_eq!(link.0.borrow().count("ATWS"), 0);
    }

    #[test]
    fn a_stray_line_during_the_identity_check_does_not_leave_an_answer_in_flight() {
        // The adapter answers slowly and a stray line follows its first identity answer.
        // The second question then reads the stray line. Asking again without waiting for
        // quiet would leave the driver one answer behind, and the leftover identity answer
        // would later be taken for a restart banner.
        let (link, mut channel) = channel(Sim::new());
        {
            let mut sim = link.0.borrow_mut();
            sim.inject(b"noise\r\r>");
            sim.reply_delay = Duration::from_millis(30);
            sim.read_chunk = 15;
            sim.noise_after = Some(("ATI".into(), b"STRAY\r\r>".to_vec()));
        }
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(
            channel.command("STDI", SECOND).unwrap(),
            ["OBDLink EX r2.7.1"]
        );
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(channel.resynchronisations(), 2, "only the two at the start");
    }

    #[test]
    fn an_identity_answer_with_something_after_its_prompt_is_not_accepted() {
        let mut sim = Sim::new();
        sim.read_chunk = 512;
        let (link, mut channel) = channel(sim);
        link.0.borrow_mut().inject(b"noise\r\r>");
        link.0.borrow_mut().noise_after = Some(("ATI".into(), b"EXTRA\r\r>".to_vec()));
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        // The first answer came with something after it, so the question was asked again.
        assert_eq!(log(&link), [" ATI", "ATI", "ATRV"]);
    }

    #[test]
    fn nothing_is_written_once_a_banner_is_pending_even_after_a_timeout() {
        for banner in [
            &b"\r\rLV RESET\r\rELM327 v1.4b\r\r>"[..],
            b"\r\rELM327 v1.4b\r\r>",
            b"\r\rLV RESET\r\r>",
        ] {
            for read_chunk in [1, 3, 512] {
                let mut sim = Sim::new();
                sim.hang_on = Some(REQUEST_KEY.into());
                sim.read_chunk = read_chunk;
                let (link, mut channel) = channel(sim);
                assert!(matches!(
                    channel.command(REQUEST, Duration::from_millis(30)),
                    Err(Error::Timeout { .. })
                ));
                link.0.borrow_mut().reboot(banner);
                let before = written(&link);
                assert!(matches!(
                    channel.command("ATRV", SECOND),
                    Err(Error::AdapterReset)
                ));
                assert_eq!(written(&link), before, "chunk {read_chunk}, {banner:?}");
            }
        }
    }

    #[test]
    fn nothing_is_written_when_a_banner_arrives_between_commands_in_small_pieces() {
        for banner in [&b"\r\rELM327 v1.4b\r\r>"[..], b"\r\rLV RESET\r\r>"] {
            let mut sim = Sim::new();
            sim.read_chunk = 1;
            let (link, mut channel) = channel(sim);
            assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
            link.0.borrow_mut().reboot(banner);
            let before = written(&link);
            assert!(matches!(
                channel.command("ATRV", SECOND),
                Err(Error::AdapterReset)
            ));
            assert_eq!(written(&link), before, "{banner:?}");
        }
    }

    #[test]
    fn a_banner_in_a_stream_that_never_stops_is_reported_as_a_restart_and_nothing_is_written() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().babble_text = Some(b"ELM327 ".to_vec());
        let before = written(&link);
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(written(&link), before);
    }

    #[test]
    fn input_right_after_a_prompt_forces_a_resynchronisation_before_the_next_command() {
        let mut sim = Sim::new();
        sim.read_chunk = 512;
        sim.noise_after = Some(("ATRV".into(), b"HELLO\r\r>".to_vec()));
        let (link, mut channel) = channel(sim);
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        let before = channel.resynchronisations();
        assert!(matches!(
            channel.command_if_idle(OTHER_REQUEST, SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().requests("22F190"), 0);
        assert_eq!(channel.resynchronisations(), before + 1);
    }

    #[test]
    fn a_command_that_failed_because_the_line_was_busy_is_followed_by_a_resynchronisation() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().babble = true;
        assert!(channel.command("ATRV", SECOND).is_err());
        link.0.borrow_mut().babble = false;
        link.0.borrow_mut().log.clear();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link).last().unwrap(), "ATRV");
        assert!(log(&link).len() > 1, "a resynchronisation came first");
    }

    #[test]
    fn stream_data_still_arriving_after_the_stop_is_not_taken_for_an_answer() {
        let mut sim = Sim::new();
        sim.monitoring = true;
        sim.monitoring_residue = b"7E8 03 41 0C 00\r7E8 03 41 0D 00\r".to_vec();
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(link.0.borrow().count("ATI"), 1);
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
    }

    #[test]
    fn recovers_after_a_command_that_never_finished() {
        for delay in [Duration::ZERO, Duration::from_millis(30)] {
            let mut sim = Sim::new();
            sim.hang_on = Some(REQUEST_KEY.into());
            sim.reply_delay = delay;
            let (link, mut channel) = channel(sim);
            assert!(matches!(
                channel.command(REQUEST, Duration::from_millis(60)),
                Err(Error::Timeout { .. })
            ));
            link.0.borrow_mut().hang_on = None;
            assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
            // The interrupted request was not repeated.
            // The space that interrupted it was swallowed by the adapter.
            assert_eq!(log(&link), [REQUEST, "ATI", "ATRV"]);
            assert_eq!(link.0.borrow().interrupted, 1);
        }
    }

    #[test]
    fn resync_refuses_a_device_that_does_not_identify_as_one_elm327_line() {
        for reply in [vec!["OK"], vec!["ELM327 v1.4b", "EXTRA"], vec![]] {
            let mut sim = Sim::new();
            sim.overrides.push((
                "ATI".into(),
                reply.iter().map(|line| line.to_string()).collect(),
            ));
            let mut channel = Channel::new(Box::new(SimLink::new(sim)));
            assert!(
                matches!(
                    channel.command("ATWS", SECOND),
                    Err(Error::UnexpectedReply { .. })
                ),
                "{reply:?}"
            );
        }
    }

    #[test]
    fn a_late_reply_to_a_timed_out_command_does_not_derail_the_resynchronisation() {
        let mut sim = Sim::new();
        sim.reply_delay = Duration::from_millis(400);
        let (link, mut channel) = channel(sim);
        assert!(matches!(
            channel.command("STDI", Duration::from_millis(150)),
            Err(Error::Timeout { .. })
        ));
        link.0.borrow_mut().reply_delay = Duration::ZERO;
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
    }

    #[test]
    fn replies_split_across_reads_and_nul_bytes_are_handled() {
        let mut sim = Sim::new();
        sim.read_chunk = 1;
        sim.nul_noise = true;
        let (_, mut channel) = channel(sim);
        assert_eq!(
            channel.command("STDI", SECOND).unwrap(),
            ["OBDLink EX r2.7.1"]
        );
    }

    #[test]
    fn slow_replies_are_waited_for() {
        let mut sim = Sim::new();
        sim.reply_delay = Duration::from_millis(250);
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link));
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
    }

    #[test]
    fn unprompted_input_forces_a_resynchronisation_and_is_not_taken_for_a_reply() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().inject(b"7E8 03 41 0C 00\r\r>");
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), [" ATI", "ATRV"]);
    }

    #[test]
    fn a_request_is_not_sent_when_the_line_was_not_idle() {
        let (link, mut channel) = channel(Sim::new());
        assert_eq!(channel.command_if_idle("ATRV", SECOND).unwrap(), ["12.6V"]);
        link.0.borrow_mut().inject(b"7E8 03 41 0C 00\r\r>");
        assert!(matches!(
            channel.command_if_idle(OTHER_REQUEST, SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().requests("22F190"), 0);
        // The line is idle again, so the next one goes through.
        assert_eq!(channel.command_if_idle("ATRV", SECOND).unwrap(), ["12.6V"]);
    }

    #[test]
    fn a_banner_arriving_as_the_answer_to_the_identity_question_is_not_believed() {
        // Noise makes the driver resynchronise while the adapter is still restarting: the
        // first identity question is lost and the banner arrives in its place.
        let (link, mut channel) = channel(Sim::new());
        {
            let mut sim = link.0.borrow_mut();
            sim.silent_restart();
            sim.inject(b"\xFF\xFF");
            sim.lose_next_command_and_print = Some(b"\r\rELM327 v1.4b\r\r>".to_vec());
        }
        assert!(matches!(
            channel.command(OTHER_REQUEST, SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(link.0.borrow().requests("22F190"), 0);
        assert!(link.0.borrow().transmitted.is_empty());
    }

    #[test]
    fn the_scanner_still_works_after_a_resynchronisation() {
        let mut sim = Sim::new();
        sim.read_chunk = 512;
        let (link, mut channel) = channel(sim);
        link.0.borrow_mut().inject(b"noise\r\r>");
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        // The banner follows a complete, unechoed reply, so only the scanner can see it.
        link.0.borrow_mut().restart_after = Some("ATRV".into());
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::AdapterReset)
        ));
    }

    #[test]
    fn a_timeout_right_after_a_forced_resynchronisation_still_forces_the_next_one() {
        let mut sim = Sim::new();
        sim.hang_on = Some(REQUEST_KEY.into());
        let (link, mut channel) = channel(sim);
        link.0.borrow_mut().inject(b"noise\r\r>");
        assert!(matches!(
            channel.command(REQUEST, Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        link.0.borrow_mut().hang_on = None;
        link.0.borrow_mut().log.clear();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), ["ATI", "ATRV"]);
    }

    #[test]
    fn an_adapter_left_streaming_is_stopped_and_taken_over() {
        let mut sim = Sim::new();
        sim.monitoring = true;
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
        assert_eq!(link.0.borrow().interrupted, 1);
    }

    #[test]
    fn echo_is_reported_so_the_caller_can_tell_whether_it_was_on() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link));
        channel.begin_initialisation().unwrap();
        channel.command(BATCHING_ON, SECOND).unwrap();
        channel.batching_is_on();
        channel.command("ATE1", SECOND).unwrap();
        assert!(channel.last_reply_was_echoed());
        channel.command("ATE0", SECOND).unwrap();
        assert!(channel.last_reply_was_echoed());
        channel.command("ATRV", SECOND).unwrap();
        assert!(!channel.last_reply_was_echoed());
    }

    #[test]
    fn a_restart_banner_is_caught_wherever_it_arrives() {
        type Arrange = fn(&mut Sim);
        let cases: [(&str, Arrange); 6] = [
            ("between commands", |sim| {
                sim.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>")
            }),
            ("without a low voltage line", |sim| {
                sim.reboot(b"\r\rELM327 v1.4b\r\r>")
            }),
            ("one byte per read", |sim| {
                sim.read_chunk = 1;
                sim.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>")
            }),
            ("with a gap in the middle", |sim| {
                sim.stall_after = Some(6);
                sim.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>")
            }),
            ("glued to a partial line", |sim| {
                sim.reboot(b"7E906LV RESET\r\rELM327 v1.4b\r\r>")
            }),
            ("with unfamiliar text", |sim| sim.reboot(b"\r\rHELLO\r\r>")),
        ];
        for (name, arrange) in cases {
            let (link, mut channel) = channel(Sim::new());
            assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
            arrange(&mut link.0.borrow_mut());
            assert!(
                matches!(
                    channel.command(OTHER_REQUEST, SECOND),
                    Err(Error::AdapterReset)
                ),
                "{name}"
            );
            assert_eq!(
                link.0.borrow().requests("22F190"),
                0,
                "{name}: the command was not sent"
            );
            // It stays refused, with nothing more sent, until a new initialisation.
            let sent = log(&link).len();
            assert!(
                matches!(channel.command("ATRV", SECOND), Err(Error::AdapterReset)),
                "{name}"
            );
            assert_eq!(log(&link).len(), sent, "{name}");
            channel.begin_initialisation().unwrap();
            assert_eq!(
                channel.command(BATCHING_ON, SECOND).unwrap(),
                ["OK"],
                "{name}"
            );
            channel.batching_is_on();
            assert_eq!(
                channel.command("ATRV", SECOND).unwrap(),
                ["12.6V"],
                "{name}"
            );
        }
    }

    #[test]
    fn a_restart_in_place_of_a_reply_or_right_after_a_prompt_is_caught() {
        // The adapter restarts while running the command, so the banner is the reply.
        let mut sim = Sim::new();
        sim.restart_on = Some("ATRV".into());
        let (_, mut during) = channel(sim);
        assert!(matches!(
            during.command("ATRV", SECOND),
            Err(Error::AdapterReset)
        ));

        // The banner follows a complete reply in the same read.
        let mut sim = Sim::new();
        sim.read_chunk = 512;
        sim.restart_after = Some("ATRV".into());
        let (link, mut after) = channel(sim);
        assert!(matches!(
            after.command("ATRV", SECOND),
            Err(Error::AdapterReset)
        ));
        let sent = log(&link).len();
        assert!(matches!(
            after.command(OTHER_REQUEST, SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(log(&link).len(), sent);
    }

    #[test]
    fn echo_coming_back_proves_a_restart_even_with_no_banner_seen() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().silent_restart();
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::AdapterReset)
        ));
        let sent = log(&link).len();
        assert!(matches!(
            channel.command(OTHER_REQUEST, SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(log(&link).len(), sent);
    }

    #[test]
    fn a_restart_during_a_timed_out_command_is_noticed_by_the_resync() {
        let mut sim = Sim::new();
        sim.hang_on = Some(REQUEST_KEY.into());
        let (link, mut channel) = channel(sim);
        assert!(matches!(
            channel.command(REQUEST, Duration::from_millis(30)),
            Err(Error::Timeout { .. })
        ));
        link.0
            .borrow_mut()
            .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
        assert!(matches!(
            channel.command(OTHER_REQUEST, SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(link.0.borrow().requests("22F190"), 0);
    }

    #[test]
    fn a_reply_without_a_prompt_is_bounded_in_time_and_size() {
        let mut sim = Sim::new();
        sim.hang_on = Some("ATRV".into());
        let (link, mut silent) = channel(sim);
        let started = link.now();
        assert!(matches!(
            silent.command("ATRV", Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        // The 40 ms allowed, after a millisecond spent checking that the line was idle.
        assert_eq!(link.now() - started, Duration::from_millis(41));

        let mut sim = Sim::new();
        sim.flood_on = Some("ATRV".into());
        sim.read_chunk = 512;
        let (_, mut flooded) = channel(sim);
        assert!(matches!(
            flooded.command("ATRV", Duration::from_secs(20)),
            Err(Error::UnexpectedReply { .. })
        ));
    }

    /// A channel to an adapter on a bus with one control unit, which answers `22 F1 00`
    /// with "response pending" 5, 105 and 205 ms after the request and in full after
    /// 305 ms. The adapter listens for 150 ms after each pending answer and for its
    /// response timeout of 102 ms after the answer, so its reply comes in four lines
    /// 100 ms apart and a prompt 102 ms after the last.
    fn channel_with_a_slow_unit() -> (SimLink, Channel) {
        let mut sim = Sim::new();
        sim.bus = Some(vec![crate::sim::Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &[0x62, 0xF1, 0x00])
            .timed(&[5, 105, 205], 305)]);
        sim.pending_wait = Some(Duration::from_millis(150));
        let (link, mut channel) = channel(sim);
        for command in ["ATH1", "STP 33"] {
            assert_eq!(channel.command(command, SECOND).unwrap(), ["OK"]);
        }
        (link, channel)
    }

    fn patience(silence: u64, limit: u64) -> Patience {
        Patience {
            silence: Duration::from_millis(silence),
            limit: Duration::from_millis(limit),
        }
    }

    const SLOW_REPLY: [&str; 4] = [
        "7E8 03 7F 22 78 55 55 55 55",
        "7E8 03 7F 22 78 55 55 55 55",
        "7E8 03 7F 22 78 55 55 55 55",
        "7E8 03 62 F1 00 55 55 55 55",
    ];

    #[test]
    fn a_plain_duration_is_a_wait_with_no_separate_silence() {
        let patience = Patience::from(Duration::from_millis(40));
        assert_eq!(patience.silence, Duration::from_millis(40));
        assert_eq!(patience.limit, Duration::from_millis(40));
    }

    #[test]
    fn every_byte_received_starts_the_silence_again() {
        // The reply takes over 400 ms, four times the silence allowed, and the longest
        // silence in it is 102 ms.
        let (_, mut channel) = channel_with_a_slow_unit();
        assert_eq!(
            channel
                .command_if_idle("STPX h:7E0, d:22F100", patience(103, 10_000))
                .unwrap(),
            SLOW_REPLY
        );
    }

    #[test]
    fn a_silence_longer_than_allowed_is_a_timeout_measured_from_the_last_byte() {
        let (link, mut channel) = channel_with_a_slow_unit();
        let started = link.now();
        assert!(matches!(
            channel.command_if_idle("STPX h:7E0, d:22F100", patience(99, 10_000)),
            Err(Error::Timeout { .. })
        ));
        // A millisecond checking that the line was idle, the first line after 5 ms, and
        // 99 ms of silence after it.
        assert_eq!(link.now() - started, Duration::from_millis(105));
        // The rest of the reply is not taken for the answer to the next command.
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
    }

    #[test]
    fn the_limit_ends_the_wait_however_much_keeps_arriving() {
        let (link, mut channel) = channel_with_a_slow_unit();
        let started = link.now();
        assert!(matches!(
            channel.command_if_idle("STPX h:7E0, d:22F100", patience(150, 250)),
            Err(Error::Timeout { .. })
        ));
        assert_eq!(link.now() - started, Duration::from_millis(251));
        // With the limit beyond the end of the reply, the same silence is enough.
        let (_, mut channel) = channel_with_a_slow_unit();
        assert_eq!(
            channel
                .command_if_idle("STPX h:7E0, d:22F100", patience(150, 450))
                .unwrap(),
            SLOW_REPLY
        );
    }

    #[test]
    fn an_adapter_that_never_stops_talking_is_given_up_on() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().babble = true;
        let started = link.now();
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert!(link.now() - started < Duration::from_secs(5));
        assert!(log(&link).is_empty());
    }
}
