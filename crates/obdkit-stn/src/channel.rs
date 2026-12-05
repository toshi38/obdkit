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
use std::time::{Duration, Instant};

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
        self.send(command, timeout)
    }

    /// Like [`Channel::command`], but refuses to send if the line turns out not to be idle.
    ///
    /// For a diagnostic request: after a resynchronisation the caller's idea of how the
    /// adapter is set up can no longer be trusted, so the request must not go out on it.
    pub(crate) fn command_if_idle(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<Vec<String>> {
        validate(command)?;
        if self.prepare()? {
            return Err(Error::UnexpectedReply {
                command: command.into(),
                reply: "the adapter was not idle, so the request was not sent".into(),
            });
        }
        self.send(command, timeout)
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

    fn send(&mut self, command: &str, timeout: Duration) -> Result<Vec<String>> {
        self.in_sync = false;
        let lines = self.exchange(command, timeout)?;
        self.in_sync = true;
        Ok(lines)
    }

    /// Brings the adapter to an idle prompt, whatever it was doing, and checks that it
    /// still identifies itself.
    fn resync(&mut self) -> Result<()> {
        self.in_sync = false;
        // A space interrupts a running command and is ignored at the start of an idle line.
        // If the adapter is streaming (left in a monitoring mode, say) the line never goes
        // quiet by itself, and the space is what stops it.
        match self.settle() {
            Err(Error::UnexpectedReply { .. }) => {}
            other => {
                other?;
            }
        }
        self.link.write_all(b" ")?;
        let quiet_until = Instant::now() + QUIET;
        while Instant::now() < quiet_until {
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
    /// first, so a wrong answer is retried once the line has gone quiet again.
    ///
    /// With echo off, one good answer is not enough: the banner of an adapter that has just
    /// restarted looks exactly like it. The question is asked again, and a restarted
    /// adapter gives itself away by echoing it.
    fn identify(&mut self) -> Result<()> {
        let mut last = Vec::new();
        for _ in 0..IDENTIFY_ATTEMPTS {
            last = self.exchange("ATI", IDENTIFY_TIMEOUT)?;
            if is_identity(&last) {
                if !self.echo_off {
                    return Ok(());
                }
                last = self.exchange("ATI", IDENTIFY_TIMEOUT)?;
                if is_identity(&last) {
                    return Ok(());
                }
            }
            self.settle()?;
        }
        Err(Error::UnexpectedReply {
            command: "ATI".into(),
            reply: last.join(" | "),
        })
    }

    /// Writes a command and reads its reply.
    fn exchange(&mut self, command: &str, timeout: Duration) -> Result<Vec<String>> {
        let mut line = Vec::with_capacity(command.len() + 1);
        line.extend_from_slice(command.as_bytes());
        line.push(b'\r');
        self.link.write_all(&line)?;
        let raw = self.read_to_prompt(command, timeout);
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
        let give_up = Instant::now() + SETTLE_LIMIT;
        let mut quiet_until = Instant::now() + QUIET;
        while Instant::now() < quiet_until {
            if Instant::now() >= give_up {
                return Err(Error::UnexpectedReply {
                    command: "(between commands)".into(),
                    reply: "the adapter keeps sending without being asked".into(),
                });
            }
            if !self.pull(READ_SLICE)?.is_empty() {
                quiet_until = Instant::now() + QUIET;
            }
        }
        self.check_restart()?;
        Ok(true)
    }

    fn read_to_prompt(&mut self, command: &str, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut reply = Vec::new();
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Timeout {
                    command: command.into(),
                });
            }
            let chunk = self.pull((deadline - now).min(READ_SLICE))?;
            if let Some(prompt) = chunk.iter().position(|&byte| byte == b'>') {
                reply.extend_from_slice(&chunk[..prompt]);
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
        for bad in ["", "  ", ",", "ATI\r", "AT\nI"] {
            assert!(matches!(
                channel.command(bad, SECOND),
                Err(Error::InvalidCommand(_))
            ));
        }
        assert!(log(&link).is_empty());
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
        let (_, mut silent) = channel(sim);
        let started = Instant::now();
        assert!(matches!(
            silent.command("ATRV", Duration::from_millis(40)),
            Err(Error::Timeout { .. })
        ));
        assert!(started.elapsed() < Duration::from_secs(1));

        let mut sim = Sim::new();
        sim.flood_on = Some("ATRV".into());
        sim.read_chunk = 512;
        let (_, mut flooded) = channel(sim);
        assert!(matches!(
            flooded.command("ATRV", Duration::from_secs(20)),
            Err(Error::UnexpectedReply { .. })
        ));
    }

    #[test]
    fn an_adapter_that_never_stops_talking_is_given_up_on() {
        let (link, mut channel) = channel(Sim::new());
        link.0.borrow_mut().babble = true;
        let started = Instant::now();
        assert!(matches!(
            channel.command("ATRV", SECOND),
            Err(Error::UnexpectedReply { .. })
        ));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(log(&link).is_empty());
    }
}
