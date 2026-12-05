//! One command in, one reply out.
//!
//! The adapter reads a line ending in a carriage return, prints its reply, and ends with a
//! `>` prompt. Three properties of the command line shape this module:
//!
//! - An empty line makes the adapter repeat its previous command, so an empty command is
//!   never sent.
//! - Any character arriving while a command is running interrupts it. After a timeout the
//!   adapter may still be busy, so the next command is preceded by a resynchronisation.
//! - The adapter can restart on its own (a supply voltage dip, a wake from sleep) and comes
//!   back with its default settings. A command sent after that would run on those defaults.
//!
//! Restarts are caught three ways. Once initialisation has turned echo off, every byte
//! received passes through one scanner that looks for the restart banner, wherever it
//! falls: between commands, inside a reply, after a prompt, or split across reads. (The
//! scanner is off only while the driver asks the adapter to identify itself, whose answer
//! looks like a banner.) Any input at all arriving between commands is treated as a sign
//! that something is off and forces a resynchronisation before the next command. And a
//! reply that begins with an echo of the command proves the settings were lost. After a restart is seen, nothing is sent until the channel
//! is told that a fresh initialisation is starting.
//!
//! This module is private to the crate. Everything sent to the adapter is composed by the
//! `adapter` module.

use crate::error::{Error, Result};
use crate::link::Link;
use std::time::Duration;

/// Longest reply accepted, to bound memory if something other than an adapter is talking.
pub(crate) const MAX_REPLY_BYTES: usize = 1 << 20;
/// Longest command line the driver will send.
pub(crate) const MAX_COMMAND_BYTES: usize = 512;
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

/// The command/reply channel to an adapter.
pub(crate) struct Channel {
    link: Box<dyn Link>,
    in_sync: bool,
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
    /// initialisation prints one itself) and brings the adapter to an idle prompt.
    pub(crate) fn begin_initialisation(&mut self) -> Result<()> {
        self.echo_off = false;
        self.watching = false;
        self.restart_seen = false;
        self.tail.clear();
        self.resync()
    }

    /// Records that the adapter's echo is now off, and starts watching for restarts.
    pub(crate) fn echo_is_off(&mut self) {
        self.echo_off = true;
        self.watching = true;
        self.tail.clear();
    }

    /// Sends one command and returns the reply lines, without the prompt and without the
    /// echo that an adapter with echo on prints.
    ///
    /// Fault messages are returned as lines like any other; callers decide what they mean.
    /// Returns `Error::AdapterReset` if the adapter has restarted. When the restart is
    /// noticed before the command is written, the command is not sent.
    pub(crate) fn command(&mut self, command: &str, timeout: Duration) -> Result<Vec<String>> {
        validate(command)?;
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
        validate(command)?;
        if self.prepare()? {
            return Err(Error::UnexpectedReply {
                command: command.into(),
                reply: "the adapter was not idle, so the request was not sent".into(),
            });
        }
        self.send(command, patience.into())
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
        self.in_sync = false;
        let lines = self.exchange(command, patience)?;
        // Anything that came after the prompt was not asked for: resynchronise next time.
        self.in_sync = !self.trailing_input;
        Ok(lines)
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
        // A space interrupts a running command and is ignored at the start of an idle line.
        self.link.write_all(b" ")?;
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
    /// With echo off, one good answer is not enough: the banner of an adapter that has just
    /// restarted looks exactly like it. The question is asked again, and a restarted
    /// adapter gives itself away by echoing it. This narrows the window without closing
    /// it: a restart between the two questions can still pass. What keeps a request off
    /// the bus in that case is that no request is ever the first command after a
    /// resynchronisation, and the command that is first comes back echoed.
    fn identify(&mut self) -> Result<()> {
        let mut last = Vec::new();
        for _ in 0..IDENTIFY_ATTEMPTS {
            last = self.exchange("ATI", IDENTIFY_TIMEOUT.into())?;
            if is_identity(&last) && !self.trailing_input {
                if !self.echo_off {
                    return Ok(());
                }
                last = self.exchange("ATI", IDENTIFY_TIMEOUT.into())?;
                if is_identity(&last) && !self.trailing_input {
                    return Ok(());
                }
            }
            self.wait_for_quiet()?;
        }
        Err(Error::UnexpectedReply {
            command: "ATI".into(),
            reply: last.join(" | "),
        })
    }

    /// Writes a command and reads its reply.
    fn exchange(&mut self, command: &str, patience: Patience) -> Result<Vec<String>> {
        let mut line = Vec::with_capacity(command.len() + 1);
        line.extend_from_slice(command.as_bytes());
        line.push(b'\r');
        self.link.write_all(&line)?;
        let raw = self.read_to_prompt(command, patience);
        self.check_restart()?;
        let mut lines = reply_lines(&raw?);
        self.last_echoed = lines.first().map(String::as_str) == Some(command.trim());
        if self.last_echoed {
            if self.echo_off {
                // Echo was off. It is back, so the adapter has lost its settings.
                self.restart_seen = true;
                return Err(Error::AdapterReset);
            }
            lines.remove(0);
        }
        Ok(lines)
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

    fn read_to_prompt(&mut self, command: &str, patience: Patience) -> Result<Vec<u8>> {
        let give_up = self.link.now() + patience.limit;
        let mut silent_since = self.link.now();
        let mut reply = Vec::new();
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
            if let Some(prompt) = chunk.iter().position(|&byte| byte == b'>') {
                reply.extend_from_slice(&chunk[..prompt]);
                self.trailing_input = prompt + 1 < chunk.len();
                return Ok(reply);
            }
            reply.extend_from_slice(&chunk);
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

/// Refuses anything that is not a single line of printable ASCII with a letter or digit in it.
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
        .find(|byte| !(0x20..=0x7E).contains(byte) || *byte == b'>')
    {
        return Err(Error::InvalidCommand(format!(
            "contains byte 0x{bad:02X}; only printable ASCII without `>` is sent"
        )));
    }
    Ok(())
}

/// Splits a raw reply into lines, dropping NUL bytes and blank lines.
fn reply_lines(raw: &[u8]) -> Vec<String> {
    let text: String = raw
        .iter()
        .filter(|&&byte| byte != 0)
        .map(|&byte| if byte.is_ascii() { byte as char } else { '?' })
        .collect();
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Sim, SimLink};

    const SECOND: Duration = Duration::from_secs(1);

    /// A channel that has been through the start of an initialisation: in step, echo off.
    fn channel(sim: Sim) -> (SimLink, Channel) {
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command("ATE0", SECOND).unwrap(), ["OK"]);
        channel.echo_is_off();
        link.0.borrow_mut().log.clear();
        (link, channel)
    }

    fn log(link: &SimLink) -> Vec<String> {
        link.0.borrow().log.clone()
    }

    #[test]
    fn validate_refuses_empty_punctuation_control_and_prompt_characters() {
        for bad in [
            "", "   ", ",", " , ", "ATI\r", "ATI\nATZ", "AT>", "AT\u{e9}", "AT\t", "AT\u{7f}",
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
        assert_eq!(reply_lines(b"ATE0\rOK\r\r"), ["ATE0", "OK"]);
        assert_eq!(reply_lines(b"\r\rELM327 v1.4b\r\r"), ["ELM327 v1.4b"]);
        assert_eq!(
            reply_lines(b"\x007E8 06 41 00\r\n7E9 06 41 00\r\r"),
            ["7E8 06 41 00", "7E9 06 41 00"]
        );
        assert_eq!(reply_lines(b"12.\xFF6V\r"), ["12.?6V"]);
        assert!(reply_lines(b"\r\r").is_empty());
    }

    #[test]
    fn initialisation_resynchronises_once_and_strips_the_echo_while_it_is_on() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(channel.command("BOGUS", SECOND).unwrap(), ["?"]);
        assert_eq!(channel.command("ATWS", SECOND).unwrap(), ["ELM327 v1.4b"]);
        assert_eq!(channel.command("ATE0", SECOND).unwrap(), ["OK"]);
        channel.echo_is_off();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(
            log(&link),
            [" ATI", "ATRV", "BOGUS", "ATWS", "ATE0", "ATRV"]
        );
    }

    #[test]
    fn a_new_channel_resynchronises_before_its_first_command() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link.clone()));
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), [" ATI", "ATRV"]);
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
        sim.hang_on = Some("0100".into());
        let (link, mut channel) = channel(sim);
        assert!(matches!(
            channel.command_if_idle("0100", Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        link.0.borrow_mut().hang_on = None;
        let before = channel.resynchronisations();
        assert!(matches!(
            channel.command_if_idle("22F190", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().count("22F190"), 0);
        assert_eq!(channel.resynchronisations(), before + 1);
        assert_eq!(channel.command_if_idle("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(channel.resynchronisations(), before + 1);
    }

    #[test]
    fn the_identity_answer_must_be_right_both_times_once_echo_is_off() {
        // First answer good, second not: not believed, and asked again from the start.
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().inject(b"noise\r\r>");
        link.0.borrow_mut().ati_answers =
            [vec!["ELM327 v1.4b".to_string()], vec!["OK".to_string()]].into();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), [" ATI", "ATI", "ATI", "ATI", "ATRV"]);
    }

    #[test]
    fn a_device_that_never_identifies_is_asked_a_fixed_number_of_times() {
        let mut sim = Sim::new();
        sim.overrides.push(("ATI".into(), vec!["OK".into()]));
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().count("ATI"), 3);
        assert_eq!(link.0.borrow().count("ATRV"), 0);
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
        // The first answer came with something after it, so the question was asked again,
        // and then once more to confirm.
        assert_eq!(log(&link), [" ATI", "ATI", "ATI", "ATRV"]);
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
                sim.hang_on = Some("0100".into());
                sim.read_chunk = read_chunk;
                let (link, mut channel) = channel(sim);
                assert!(matches!(
                    channel.command("0100", Duration::from_millis(30)),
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
            channel.command_if_idle("22F190", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().count("22F190"), 0);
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
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
    }

    #[test]
    fn recovers_after_a_command_that_never_finished() {
        for delay in [Duration::ZERO, Duration::from_millis(30)] {
            let mut sim = Sim::new();
            sim.hang_on = Some("0100".into());
            sim.reply_delay = delay;
            let (link, mut channel) = channel(sim);
            assert!(matches!(
                channel.command("0100", Duration::from_millis(60)),
                Err(Error::Timeout { .. })
            ));
            link.0.borrow_mut().hang_on = None;
            assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
            // The interrupted request was not repeated.
            // The space that interrupted it was swallowed by the adapter.
            assert_eq!(log(&link), ["0100", "ATI", "ATI", "ATRV"]);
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
                    channel.command("ATRV", SECOND),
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
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
    }

    #[test]
    fn unprompted_input_forces_a_resynchronisation_and_is_not_taken_for_a_reply() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().inject(b"7E8 03 41 0C 00\r\r>");
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), [" ATI", "ATI", "ATRV"]);
    }

    #[test]
    fn a_request_is_not_sent_when_the_line_was_not_idle() {
        let (link, mut channel) = channel(Sim::new());
        assert_eq!(channel.command_if_idle("ATRV", SECOND).unwrap(), ["12.6V"]);
        link.0.borrow_mut().inject(b"7E8 03 41 0C 00\r\r>");
        assert!(matches!(
            channel.command_if_idle("22F190", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert_eq!(link.0.borrow().count("22F190"), 0);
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
            channel.command("22F190", SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(link.0.borrow().count("22F190"), 0);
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
        sim.hang_on = Some("0100".into());
        let (link, mut channel) = channel(sim);
        link.0.borrow_mut().inject(b"noise\r\r>");
        assert!(matches!(
            channel.command("0100", Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        link.0.borrow_mut().hang_on = None;
        link.0.borrow_mut().log.clear();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(log(&link), ["ATI", "ATI", "ATRV"]);
    }

    #[test]
    fn an_adapter_left_streaming_is_stopped_and_taken_over() {
        let mut sim = Sim::new();
        sim.monitoring = true;
        let link = SimLink::new(sim);
        let mut channel = Channel::new(Box::new(link.clone()));
        channel.begin_initialisation().unwrap();
        assert_eq!(channel.command("ATRV", SECOND).unwrap(), ["12.6V"]);
        assert_eq!(link.0.borrow().interrupted, 1);
    }

    #[test]
    fn echo_is_reported_so_the_caller_can_tell_whether_it_was_on() {
        let link = SimLink::new(Sim::new());
        let mut channel = Channel::new(Box::new(link));
        channel.begin_initialisation().unwrap();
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
                matches!(channel.command("22F190", SECOND), Err(Error::AdapterReset)),
                "{name}"
            );
            assert_eq!(
                link.0.borrow().count("22F190"),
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
            after.command("22F190", SECOND),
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
            channel.command("22F190", SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(log(&link).len(), sent);
    }

    #[test]
    fn a_restart_during_a_timed_out_command_is_noticed_by_the_resync() {
        let mut sim = Sim::new();
        sim.hang_on = Some("0100".into());
        let (link, mut channel) = channel(sim);
        assert!(matches!(
            channel.command("0100", Duration::from_millis(30)),
            Err(Error::Timeout { .. })
        ));
        link.0
            .borrow_mut()
            .reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
        assert!(matches!(
            channel.command("22F190", SECOND),
            Err(Error::AdapterReset)
        ));
        assert_eq!(link.0.borrow().count("22F190"), 0);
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
                .command_if_idle("22F100", patience(103, 10_000))
                .unwrap(),
            SLOW_REPLY
        );
    }

    #[test]
    fn a_silence_longer_than_allowed_is_a_timeout_measured_from_the_last_byte() {
        let (link, mut channel) = channel_with_a_slow_unit();
        let started = link.now();
        assert!(matches!(
            channel.command_if_idle("22F100", patience(99, 10_000)),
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
            channel.command_if_idle("22F100", patience(150, 250)),
            Err(Error::Timeout { .. })
        ));
        assert_eq!(link.now() - started, Duration::from_millis(251));
        // With the limit beyond the end of the reply, the same silence is enough.
        let (_, mut channel) = channel_with_a_slow_unit();
        assert_eq!(
            channel
                .command_if_idle("22F100", patience(150, 450))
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
