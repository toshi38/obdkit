//! A simulated OBDLink adapter on a simulated CAN bus with 11-bit or 29-bit identifiers.
//!
//! It is written from the OBDLink reference manual and from replies recorded from a real
//! OBDLink EX (firmware 5.13.1) with no vehicle attached. It uses nothing from the driver
//! except the `Link` trait it has to implement, so a wrong assumption in the driver is not
//! mirrored here by construction. What it does share is its author's reading of the manual:
//! see `docs/driver.md` for what has and has not been checked against a vehicle.
//!
//! Identifier lengths follow the manual. Every CAN preset receives frames with 11-bit and
//! with 29-bit identifiers, and transmits with the one length the preset names. A filter is
//! a pattern and a mask of whole bytes, compared with the start of the frame: four
//! identifier bytes for a 29-bit frame, two for an 11-bit one, then the data. So a two byte
//! filter can match a 29-bit frame. The header command takes three digits or eight on
//! either kind of preset, as the real adapter was seen to. What the adapter transmits when
//! the header does not fit the preset has not been observed: here the value goes out as
//! given.
//!
//! Time on the bus follows the manual where it speaks, and is this simulator's choice
//! where it does not. From the manual: the adapter waits its response timeout (`STPTO`,
//! `ATST`, 102 ms by default) for the first frame, and after each frame it waits again,
//! a fixed timeout with adaptive timing off (`ATAT0`) or a time derived from the answers
//! it has measured with it on (`ATAT1`, `ATAT2`). The simulator's choices: the fixed
//! timeout is the response timeout, the derived time is never longer than the response
//! timeout, and when a wait runs out the adapter prints the prompt and does not see a
//! frame that arrives later. Which frames fall inside the wait is worked out when the
//! request is received; the lines are then delivered at the times the frames arrive.
//!
//! Those times are on a clock of the simulator's own, which the driver reads through
//! `Link::now`. No real time passes: a read that finds nothing to read moves the clock to
//! the moment the next output becomes readable, or on by its whole timeout if nothing
//! will be, and returns at once. Writing to the adapter and reading what is there take no
//! time, except that each byte of an endless stream takes as long as a byte at 115200
//! baud. So what a test sees does not depend on how fast it runs.
#![allow(dead_code)]

use crate::link::Link;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A control unit on the simulated bus.
pub struct Ecu {
    pub request_id: u32,
    pub response_id: u32,
    /// Whether its identifiers are 29 bits long. It then only hears 29-bit frames.
    pub extended: bool,
    /// Whether it also answers the functional address: 7DF, or 18DB33F1 with 29-bit
    /// identifiers.
    pub functional: bool,
    /// Request prefix and the payload sent in answer. An empty payload stands for an
    /// answer that never comes.
    pub answers: Vec<(Vec<u8>, Vec<u8>)>,
    /// When, counted from the request, the unit answers "response pending" (`7F xx 78`),
    /// once for each entry.
    pub pending_at: Vec<Duration>,
    /// When, counted from the request, the first frame of the answer itself is sent.
    pub answers_after: Duration,
    /// The time between one frame of a long answer and the next.
    pub frame_gap: Duration,
}

impl Ecu {
    pub fn new(request_id: u32, response_id: u32) -> Ecu {
        Ecu {
            request_id,
            response_id,
            extended: false,
            functional: true,
            answers: Vec::new(),
            pending_at: Vec::new(),
            answers_after: Duration::ZERO,
            frame_gap: Duration::ZERO,
        }
    }

    /// A control unit with 29-bit identifiers at `address`, in the normal fixed addressing
    /// of ISO 15765-4: it hears the tester (F1) on 18DA `address` F1 and answers on
    /// 18DA F1 `address`.
    pub fn new_29bit(address: u8) -> Ecu {
        let address = u32::from(address);
        Ecu {
            extended: true,
            ..Ecu::new(0x18DA_00F1 | address << 8, 0x18DA_F100 | address)
        }
    }

    /// Answers "response pending" at each of these times, then the answer itself at
    /// `answer`, all in milliseconds from the request.
    pub fn timed(mut self, pending: &[u64], answer: u64) -> Ecu {
        self.pending_at = pending
            .iter()
            .map(|&ms| Duration::from_millis(ms))
            .collect();
        self.answers_after = Duration::from_millis(answer);
        self
    }

    pub fn answer(mut self, request: &[u8], response: &[u8]) -> Ecu {
        self.answers.push((request.to_vec(), response.to_vec()));
        self
    }
}

/// A frame on its way to the adapter.
struct Arrival {
    /// When it arrives, counted from the request.
    at: Duration,
    /// Whether its identifier is 29 bits long.
    extended: bool,
    id: u32,
    data: Vec<u8>,
    /// For a first frame: the identifier the adapter answers it on with flow control.
    flow_control: Option<u32>,
}

/// A request in progress: what the adapter will print, and when.
struct Listening {
    command: String,
    output: VecDeque<(Instant, Vec<u8>)>,
    /// The single frames this request will hear, with the time each reaches the bus. If
    /// the request is interrupted, the ones still to come stay on their way.
    singles: Vec<Stray>,
    /// Whether the response timeout is infinite, so that the prompt never comes.
    endless: bool,
}

/// A single frame on the bus at a time of its own: when it arrives, whether its identifier
/// is 29 bits long, the identifier and the data.
type Stray = (Instant, bool, u32, Vec<u8>);

/// The power-on response timeout (programmable parameter 03).
const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_millis(102);
/// How many measurements adaptive timing keeps. The manual says "several messages".
const ADAPTIVE_MEMORY: usize = 4;

pub struct Sim {
    echo: bool,
    spaces: bool,
    headers: bool,
    length_digit: bool,
    flow_control: bool,
    protocol: Option<u8>,
    /// The header set with `ATSH`, or `None` for the protocol's default.
    header: Option<u32>,
    automatic_filter: bool,
    /// Pattern and mask, as bytes of equal number.
    flow_control_filters: Vec<(Vec<u8>, Vec<u8>)>,
    /// Whether the identifiers are 29 bits long, then transmit and receive identifier.
    flow_control_pairs: Vec<(bool, u32, u32)>,
    last_command: Option<String>,
    line: Vec<u8>,
    out: VecDeque<u8>,
    /// Output that is still on its way: each piece becomes readable at its own time.
    in_flight: VecDeque<(Instant, Vec<u8>)>,
    busy: bool,
    /// The protocol preset kept in the adapter's non-volatile memory.
    stored_protocol: Option<u8>,
    /// The adapter's clock. It starts at the time the simulator was made and from then on
    /// moves only when a read finds nothing to read, a stream is read, or a test lets time
    /// pass. The driver sees it through `Link::now`.
    clock: Instant,
    /// How long the adapter waits for the first frame (`STPTO`, `ATST`).
    response_timeout: Duration,
    /// The adaptive timing mode (`ATAT`): 0 off, 1 normal, 2 aggressive.
    adaptive_timing: u8,
    /// The longest wait for a frame in each of the last few answered requests.
    measured: VecDeque<Duration>,
    listening: Option<Listening>,
    /// Single frames that arrived after the adapter stopped listening, with the time each
    /// reaches the bus. One that is still to come when a later request is listening is
    /// received then.
    unheard: Vec<Stray>,

    /// The next write to the adapter fails, as when the cable is pulled.
    pub fail_next_write: bool,
    /// What the adapter does on receiving `7F xx 78`. The manual lists "Processing 7F xx
    /// 78's" as a programmable option (parameter 2A, bit 2) that is on by default, and does
    /// not say what the processing is. `None`: the frame is treated like any other.
    /// `Some(wait)`: the adapter waits this long for the next frame.
    pub pending_wait: Option<Duration>,

    /// Every frame the adapter put on the bus: identifier and data.
    pub transmitted: Vec<(u32, Vec<u8>)>,
    /// How long the adapter takes to answer anything.
    pub reply_delay: Duration,
    /// After this many more bytes, one read comes back empty, as a gap in delivery.
    pub stall_after: Option<usize>,
    /// The adapter restarts instead of answering this command; the banner is the reply.
    pub restart_on: Option<String>,
    /// The adapter restarts right after answering this command.
    pub restart_after: Option<String>,
    /// The adapter restarts right after answering this command and prints nothing.
    pub silent_restart_after: Option<String>,
    /// The adapter restarts, printing nothing, right after answering this many more
    /// commands.
    pub silent_restart_in: Option<usize>,
    /// The adapter sends without pause and without being asked.
    pub babble: bool,
    /// The same, repeating this text.
    pub babble_text: Option<Vec<u8>>,
    babble_at: usize,
    /// The adapter was left monitoring: it streams until any character interrupts it.
    pub monitoring: bool,
    /// The next command line is lost (the adapter is still starting up) and these bytes
    /// are printed in its place.
    pub lose_next_command_and_print: Option<Vec<u8>>,
    /// Programmable default restored by a reset: whether commands are echoed.
    pub default_echo: bool,
    /// Every byte written to the adapter, exactly as sent.
    pub written: Vec<u8>,
    /// After answering this command the adapter prints these bytes unprompted, once.
    pub noise_after: Option<(String, Vec<u8>)>,
    /// The same, every time the command is answered.
    pub noise_after_every: Option<(String, Vec<u8>)>,
    /// Successive answers to `ATI`, used up one per question, before the real answer.
    pub ati_answers: VecDeque<Vec<String>>,
    /// Stream data still in flight when monitoring is interrupted: it arrives after the
    /// `STOPPED` prompt.
    pub monitoring_residue: Vec<u8>,
    /// Control units on the bus, or `None` when the adapter is not plugged into a vehicle.
    pub bus: Option<Vec<Ecu>>,
    /// Frames with 11-bit identifiers from other traffic on the bus, present during every
    /// request.
    pub chatter: Vec<(u32, Vec<u8>)>,
    /// The same, with 29-bit identifiers.
    pub chatter_extended: Vec<(u32, Vec<u8>)>,
    /// Every command line received, in order, exactly as typed.
    pub log: Vec<String>,
    /// When each command line ever received was complete, on the adapter's clock.
    pub received_at: Vec<Instant>,
    /// How many times a running command was interrupted.
    pub interrupted: usize,
    /// Whether the device answers ST commands.
    pub is_stn: bool,
    /// What the device answers to `STI`.
    pub firmware_id: String,
    /// Extended addressing left on by an earlier user of the adapter.
    pub extended_addressing: bool,
    /// Programmable defaults that a reset restores: flow control frames and the length digit.
    pub default_flow_control: bool,
    pub default_length_digit: bool,
    /// Most bytes handed over per read, to exercise replies split across reads.
    pub read_chunk: usize,
    /// A command that never finishes, as if the adapter were waiting on the bus.
    pub hang_on: Option<String>,
    /// A command answered with an endless stream and no prompt.
    pub flood_on: Option<String>,
    /// Commands (compared without spaces) that get these reply lines instead of the real ones.
    pub overrides: Vec<(String, Vec<String>)>,
    /// The same, for the next time the command arrives only.
    pub overrides_once: Vec<(String, Vec<String>)>,
    /// A fault message printed on its own line after the frames.
    pub fault_line: Option<&'static str>,
    /// A fault message appended to the last frame line.
    pub fault_suffix: Option<&'static str>,
    /// Index of a consecutive frame that goes missing (0 is the first one).
    pub drop_consecutive: Option<usize>,
    /// Print frames whatever the filters say, as a misconfigured adapter would.
    pub ignore_filters: bool,
    /// Leave the padding bytes of a single frame off the line while the length digit still
    /// gives the frame's data length code. The manual's one example of a received line
    /// with headers on, `7E8 06 41 00 BE 1F A8 13`, has no eighth byte, and its text on
    /// automatic formatting says padding bytes are omitted from responses. Whether a real
    /// adapter does this with headers on is not known.
    pub omit_padding: bool,
    /// Emit NUL bytes before each reply.
    pub nul_noise: bool,
}

impl Sim {
    pub fn new() -> Sim {
        Sim {
            echo: true,
            spaces: true,
            headers: false,
            length_digit: false,
            flow_control: true,
            protocol: None,
            header: None,
            automatic_filter: true,
            flow_control_filters: Vec::new(),
            flow_control_pairs: Vec::new(),
            last_command: None,
            line: Vec::new(),
            out: VecDeque::new(),
            in_flight: VecDeque::new(),
            busy: false,
            stored_protocol: None,
            clock: Instant::now(),
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
            adaptive_timing: 1,
            measured: VecDeque::new(),
            listening: None,
            unheard: Vec::new(),
            fail_next_write: false,
            pending_wait: None,
            transmitted: Vec::new(),
            reply_delay: Duration::ZERO,
            stall_after: None,
            restart_on: None,
            restart_after: None,
            silent_restart_after: None,
            silent_restart_in: None,
            babble: false,
            babble_text: None,
            babble_at: 0,
            monitoring: false,
            lose_next_command_and_print: None,
            default_echo: true,
            written: Vec::new(),
            noise_after: None,
            noise_after_every: None,
            ati_answers: VecDeque::new(),
            monitoring_residue: Vec::new(),
            bus: None,
            chatter: Vec::new(),
            chatter_extended: Vec::new(),
            log: Vec::new(),
            received_at: Vec::new(),
            interrupted: 0,
            is_stn: true,
            firmware_id: "STN2232 v5.13.1".into(),
            extended_addressing: false,
            default_flow_control: true,
            default_length_digit: false,
            read_chunk: 7,
            hang_on: None,
            flood_on: None,
            overrides: Vec::new(),
            overrides_once: Vec::new(),
            fault_line: None,
            fault_suffix: None,
            drop_consecutive: None,
            ignore_filters: false,
            omit_padding: false,
            nul_noise: false,
        }
    }

    /// How many logged commands start with `prefix`, ignoring leading spaces.
    pub fn count(&self, prefix: &str) -> usize {
        self.log
            .iter()
            .filter(|line| line.trim_start().starts_with(prefix))
            .count()
    }

    /// Puts bytes into the adapter's output as if they had been sent unprompted.
    pub fn inject(&mut self, bytes: &[u8]) {
        self.emit(bytes);
    }

    /// The adapter restarts with its defaults and prints `banner` unprompted.
    pub fn reboot(&mut self, banner: &[u8]) {
        self.silent_restart();
        self.emit(banner);
    }

    /// The adapter restarts with its defaults and prints nothing.
    pub fn silent_restart(&mut self) {
        self.restore_defaults();
        self.busy = false;
        self.listening = None;
        self.unheard.clear();
        self.line.clear();
        self.last_command = None;
        self.out.clear();
        self.in_flight.clear();
    }

    /// The time on the simulated adapter's clock.
    pub fn now(&self) -> Instant {
        self.clock
    }

    /// Lets time go by with nothing written to the adapter and nothing read from it.
    pub fn pass(&mut self, time: Duration) {
        self.clock += time;
    }

    fn emit(&mut self, bytes: &[u8]) {
        self.emit_at(self.clock, bytes);
    }

    /// Output produced at `produced`, which is now or earlier.
    fn emit_at(&mut self, produced: Instant, bytes: &[u8]) {
        if self.reply_delay.is_zero() && self.in_flight.is_empty() {
            self.out.extend(bytes);
        } else {
            // Each piece of output takes the delay from when it was produced, and pieces
            // arrive in the order they were produced.
            self.in_flight
                .push_back((produced + self.reply_delay, bytes.to_vec()));
        }
    }

    /// When the next output becomes readable, if any is on its way.
    fn next_output(&self) -> Option<Instant> {
        let printed = self.listening.as_ref().and_then(|l| l.output.front());
        let landing = self.in_flight.front();
        [printed, landing]
            .into_iter()
            .flatten()
            .map(|(at, _)| *at)
            .min()
    }

    fn land(&mut self) {
        while self
            .in_flight
            .front()
            .is_some_and(|(at, _)| self.clock >= *at)
        {
            let (_, bytes) = self.in_flight.pop_front().unwrap();
            self.out.extend(bytes);
        }
    }

    fn restore_defaults(&mut self) {
        self.echo = self.default_echo;
        self.spaces = true;
        self.headers = false;
        self.length_digit = self.default_length_digit;
        self.flow_control = self.default_flow_control;
        self.extended_addressing = false;
        // The protocol preset is kept in non-volatile memory and survives a restart.
        self.protocol = self.stored_protocol;
        self.header = None;
        self.automatic_filter = true;
        self.flow_control_filters.clear();
        self.flow_control_pairs.clear();
        self.response_timeout = DEFAULT_RESPONSE_TIMEOUT;
        self.adaptive_timing = 1;
        self.measured.clear();
    }

    /// Prints what a request in progress has received by now, and the prompt once the
    /// adapter has stopped listening.
    fn advance(&mut self) {
        let Some(listening) = self.listening.as_mut() else {
            return;
        };
        let now = self.clock;
        let mut due = Vec::new();
        while listening.output.front().is_some_and(|(at, _)| now >= *at) {
            due.push(listening.output.pop_front().unwrap());
        }
        let finished = listening.output.is_empty() && !listening.endless;
        for (at, bytes) in due {
            self.emit_at(at, &bytes);
        }
        if finished {
            let command = self.listening.take().unwrap().command;
            self.after(&command);
        }
    }

    /// How long the adapter waits for another frame after one has arrived.
    ///
    /// With adaptive timing on, the manual says the adapter takes the longest time it has
    /// measured between responses over several messages and adds a safety buffer, a
    /// percentage that is smaller in mode 2, and that the first frame always gets the whole
    /// timeout. It gives no figures. The rest is this simulator's choice: the buffers are
    /// half and a quarter, the wait is never longer than the timeout, and until something
    /// has been measured the whole timeout is used.
    fn frame_wait(&self) -> Duration {
        let longest = match (self.adaptive_timing, self.measured.iter().max()) {
            (0, _) | (_, None) => return self.response_timeout,
            (_, Some(longest)) => *longest,
        };
        let buffered = if self.adaptive_timing == 1 {
            longest * 3 / 2
        } else {
            longest * 5 / 4
        };
        buffered.min(self.response_timeout)
    }

    /// Whether the selected protocol uses 29-bit identifiers.
    fn extended(&self) -> bool {
        matches!(self.protocol, Some(34 | 36))
    }

    /// The header requests go out on.
    fn header(&self) -> u32 {
        self.header.unwrap_or(self.default_header())
    }

    /// The header a protocol starts with: the functional address for its identifier length.
    fn default_header(&self) -> u32 {
        if self.extended() {
            0x18DB_33F1
        } else {
            0x7DF
        }
    }

    fn receive(&mut self, byte: u8) {
        self.advance();
        if self.monitoring {
            self.monitoring = false;
            self.interrupted += 1;
            self.out.clear();
            self.in_flight.clear();
            self.emit(b"STOPPED\r\r>");
            let residue = std::mem::take(&mut self.monitoring_residue);
            self.emit(&residue);
            return;
        }
        if self.busy || self.listening.is_some() {
            // Any character interrupts a running command and is itself discarded.
            self.busy = false;
            if let Some(listening) = self.listening.take() {
                // The control units know nothing of the interruption: what they have yet
                // to send still reaches the bus.
                let now = self.clock;
                self.unheard
                    .extend(listening.singles.into_iter().filter(|stray| stray.0 > now));
            }
            self.interrupted += 1;
            self.emit(b"STOPPED\r\r>");
            return;
        }
        if byte != b'\r' {
            self.line.push(byte);
            return;
        }
        let typed = String::from_utf8_lossy(&self.line).into_owned();
        self.line.clear();
        if let Some(instead) = self.lose_next_command_and_print.take() {
            self.emit(&instead);
            return;
        }
        let command = if typed.is_empty() {
            // An empty line repeats the previous command.
            match self.last_command.clone() {
                Some(previous) => previous,
                None => return self.reply(self.echo, &typed, &["?".to_string()]),
            }
        } else {
            self.last_command = Some(typed.clone());
            typed.clone()
        };
        self.log.push(command.clone());
        self.received_at.push(self.clock);
        let compact = compact(&command);
        if self.hang_on.as_deref() == Some(compact.as_str()) {
            self.busy = true;
            return;
        }
        if self.flood_on.as_deref() == Some(compact.as_str()) {
            self.out.extend(std::iter::repeat_n(b'A', (1 << 20) + 4096));
            return;
        }
        if self.restart_on.as_deref() == Some(compact.as_str()) {
            self.restart_on = None;
            self.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
            return;
        }
        let scripted = if compact == "ATI" {
            self.ati_answers.pop_front()
        } else {
            None
        };
        let once = self
            .overrides_once
            .iter()
            .position(|(name, _)| *name == compact)
            .map(|at| self.overrides_once.remove(at).1);
        let overridden = scripted.or(once).or_else(|| {
            self.overrides
                .iter()
                .find(|(name, _)| *name == compact)
                .map(|(_, lines)| lines.clone())
        });
        let echoed = self.echo;
        let lines = overridden.unwrap_or_else(|| self.execute(&compact));
        if let Some(listening) = self.listening.as_mut() {
            // A request is on the bus. The rest of the reply follows as frames arrive.
            listening.command = compact;
            let start = self.reply_start(echoed, &typed);
            self.emit(&start);
            return;
        }
        self.reply(echoed, &typed, &lines);
        self.after(&compact);
    }

    /// What happens once a command has been answered.
    fn after(&mut self, compact: &str) {
        if self
            .noise_after
            .as_ref()
            .is_some_and(|(name, _)| *name == compact)
        {
            let (_, noise) = self.noise_after.take().unwrap();
            self.emit(&noise);
        }
        if let Some((name, noise)) = self.noise_after_every.clone() {
            if name == compact {
                self.emit(&noise);
            }
        }
        if self.restart_after.as_deref() == Some(compact) {
            self.restart_after = None;
            self.restore_defaults();
            self.last_command = None;
            self.emit(b"\r\rELM327 v1.4b\r\r>");
        }
        // The reply that has just been printed is on its way and still arrives.
        let counted_down = match self.silent_restart_in {
            Some(left) if left <= 1 => true,
            Some(left) => {
                self.silent_restart_in = Some(left - 1);
                false
            }
            None => false,
        };
        let named = self.silent_restart_after.as_deref() == Some(compact);
        if counted_down {
            self.silent_restart_in = None;
        }
        if named {
            self.silent_restart_after = None;
        }
        if counted_down || named {
            self.restore_defaults();
            self.last_command = None;
        }
    }

    /// `echoed` is the echo setting when the line was typed: characters are echoed as they
    /// arrive, before the command takes effect.
    fn reply(&mut self, echoed: bool, typed: &str, lines: &[String]) {
        let mut bytes = self.reply_start(echoed, typed);
        bytes.extend(lines.join("\r").bytes());
        bytes.extend(b"\r\r>");
        self.emit(&bytes);
    }

    fn reply_start(&self, echoed: bool, typed: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.nul_noise {
            bytes.extend([0u8, 0u8]);
        }
        if echoed {
            bytes.extend(typed.bytes());
            bytes.push(b'\r');
        }
        bytes
    }

    fn execute(&mut self, compact: &str) -> Vec<String> {
        let ok = || vec!["OK".to_string()];
        let unknown = || vec!["?".to_string()];
        match compact {
            "ATZ" | "ATWS" => {
                self.restore_defaults();
                return vec![String::new(), String::new(), "ELM327 v1.4b".into()];
            }
            "ATI" => return vec!["ELM327 v1.4b".into()],
            "ATE0" => self.echo = false,
            "ATE1" => self.echo = true,
            "ATL0" | "ATL1" | "ATCAF1" | "STPC" => {}
            "ATAT0" => self.adaptive_timing = 0,
            "ATAT1" => self.adaptive_timing = 1,
            "ATAT2" => self.adaptive_timing = 2,
            "ATS0" => self.spaces = false,
            "ATS1" => self.spaces = true,
            "ATH0" => self.headers = false,
            "ATH1" => self.headers = true,
            "ATD0" => self.length_digit = false,
            "ATD1" => self.length_digit = true,
            "ATCFC0" => self.flow_control = false,
            "ATCFC1" => self.flow_control = true,
            "ATRV" => return vec!["12.6V".into()],
            _ if compact.starts_with("ST") && !self.is_stn => return unknown(),
            "STFAC" => {
                self.automatic_filter = false;
                self.flow_control_filters.clear();
            }
            "STCFCPC" => self.flow_control_pairs.clear(),
            "STCAF0" => self.extended_addressing = false,
            "STI" => return vec![self.firmware_id.clone()],
            "STIX" => return vec![format!("{} [2026.07.08]", self.firmware_id)],
            "STDI" => return vec!["OBDLink EX r2.7.1".into()],
            "STSN" => return vec!["000000000000".into()],
            "STPRS" => {
                return vec![match self.protocol {
                    Some(33) => "HS CAN (ISO 15765, 500K/11B)".into(),
                    Some(34) => "HS CAN (ISO 15765, 500K/29B)".into(),
                    Some(36) => "HS CAN (ISO 15765, 250K/29B)".into(),
                    Some(other) => format!("PRESET {other}"),
                    None => "AUTO".into(),
                }]
            }
            _ => {
                if let Some(number) = compact.strip_prefix("STPTO") {
                    return match number.parse::<u64>() {
                        Ok(value) if value <= 65_535 => {
                            // Zero is "infinite" in the manual.
                            self.response_timeout = match value {
                                0 => Duration::MAX,
                                _ => Duration::from_millis(value),
                            };
                            ok()
                        }
                        _ => unknown(),
                    };
                }
                if let Some(digits) = compact.strip_prefix("ATST") {
                    // Units of 4 ms. The manual does not say what 00 does: bringing back
                    // the default is this simulator's choice.
                    return match (digits.len(), u64::from_str_radix(digits, 16)) {
                        (2, Ok(0)) => {
                            self.response_timeout = DEFAULT_RESPONSE_TIMEOUT;
                            ok()
                        }
                        (2, Ok(value)) => {
                            self.response_timeout = Duration::from_millis(value * 4);
                            ok()
                        }
                        _ => unknown(),
                    };
                }
                if let Some(number) = compact.strip_prefix("STP") {
                    return match number.parse::<u8>() {
                        Ok(preset) if [33, 34, 35, 36, 53].contains(&preset) => {
                            self.protocol = Some(preset);
                            self.stored_protocol = Some(preset);
                            ok()
                        }
                        _ => unknown(),
                    };
                }
                if let Some(digits) = compact.strip_prefix("ATSH") {
                    // The manual gives the three digit form for 11-bit protocols and the
                    // four byte form for 29-bit ones. A real adapter answers OK to either
                    // form on either kind of preset.
                    return match (digits.len(), u32::from_str_radix(digits, 16)) {
                        (3, Ok(id)) if id <= 0x7FF => {
                            self.header = Some(id);
                            ok()
                        }
                        (8, Ok(id)) if id <= 0x1FFF_FFFF => {
                            self.header = Some(id);
                            ok()
                        }
                        _ => unknown(),
                    };
                }
                if let Some(rest) = compact.strip_prefix("STFFCA") {
                    return match byte_pattern_pair(rest) {
                        Some(filter) => {
                            self.automatic_filter = false;
                            self.flow_control_filters.push(filter);
                            ok()
                        }
                        None => unknown(),
                    };
                }
                if let Some(rest) = compact.strip_prefix("STCFCPA") {
                    return match identifier_pair(rest) {
                        Some(pair) => {
                            self.flow_control_pairs.push(pair);
                            ok()
                        }
                        None => unknown(),
                    };
                }
                if !compact.is_empty() && compact.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return self.request(compact);
                }
                return unknown();
            }
        }
        ok()
    }

    /// Whether a received frame is treated as an ISO 15765 frame and printed. `extended`
    /// says whether the frame's identifier is 29 bits long.
    fn accepts(&self, extended: bool, id: u32, data: &[u8]) -> bool {
        if self.ignore_filters {
            return true;
        }
        // The frame as the filters see it: the identifier bytes, then the data.
        let mut frame = if extended {
            id.to_be_bytes().to_vec()
        } else {
            (id as u16).to_be_bytes().to_vec()
        };
        frame.extend_from_slice(data);
        let matches = |pattern: &[u8], mask: &[u8]| {
            frame.len() >= pattern.len()
                && (0..pattern.len()).all(|at| frame[at] & mask[at] == pattern[at] & mask[at])
        };
        if self.automatic_filter {
            // The manual documents automatic filtering only for the default headers.
            return self.header.is_none()
                && if self.extended() {
                    matches(&[0x18, 0xDA, 0xF1, 0x00], &[0x1F, 0xFF, 0xFF, 0x00])
                } else {
                    matches(&[0x07, 0xE8], &[0x07, 0xF8])
                };
        }
        self.flow_control_filters
            .iter()
            .any(|(pattern, mask)| matches(pattern, mask))
    }

    /// The identifier a flow control frame goes out on in answer to a first frame.
    /// `extended` says whether the first frame's identifier is 29 bits long.
    fn flow_control_id(&self, extended: bool, response_id: u32) -> Option<u32> {
        if !self.flow_control {
            return None;
        }
        if self.flow_control_pairs.is_empty() {
            return if extended {
                // Normal fixed addressing: the last two bytes, target and source, swapped.
                Some(
                    response_id & 0x1FFF_0000 | (response_id & 0xFF) << 8 | response_id >> 8 & 0xFF,
                )
            } else {
                response_id.checked_sub(8)
            };
        }
        // Once pairs have been added, only they are used, whatever the identifier length.
        self.flow_control_pairs
            .iter()
            .find(|(pair_extended, _, rx)| *pair_extended == extended && *rx == response_id)
            .map(|(_, tx, _)| *tx)
    }

    fn request(&mut self, digits: &str) -> Vec<String> {
        if self.protocol.is_none() {
            return vec!["SEARCHING...".into(), "UNABLE TO CONNECT".into()];
        }
        if self.bus.is_none() {
            return vec!["CAN ERROR".into()];
        }
        if digits.len() % 2 != 0 || digits.len() > 14 {
            return vec!["?".into()];
        }
        let payload: Vec<u8> = (0..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
            .collect();
        let mut on_the_wire = vec![payload.len() as u8];
        on_the_wire.extend_from_slice(&payload);
        on_the_wire.resize(8, 0x00);
        self.transmitted.push((self.header(), on_the_wire));

        // Each control unit's frames with the time each one arrives. Frames arriving at the
        // same time are interleaved round-robin, as on a real bus.
        let sent = self.clock;
        let mut per_sender: Vec<Vec<Arrival>> = Vec::new();
        for ecu in self.bus.as_ref().unwrap() {
            // With extended addressing on, the frame carries an address byte no unit expects.
            let addressed = !self.extended_addressing
                && ecu.extended == self.extended()
                && (ecu.request_id == self.header()
                    || (ecu.functional && self.header() == self.default_header()));
            let answer = ecu
                .answers
                .iter()
                .find(|(prefix, _)| payload.starts_with(prefix));
            let (true, Some((_, response))) = (addressed, answer) else {
                continue;
            };
            let arrival = |at: Duration, data: Vec<u8>, flow_control: Option<u32>| Arrival {
                at,
                extended: ecu.extended,
                id: ecu.response_id,
                data,
                flow_control,
            };
            let mut frames = Vec::new();
            for at in &ecu.pending_at {
                let mut data = vec![0x03, 0x7F, payload[0], 0x78];
                data.resize(8, 0x55);
                frames.push(arrival(*at, data, None));
            }
            let at = ecu.answers_after;
            if response.is_empty() {
                // The answer never comes.
            } else if response.len() <= 7 {
                let mut data = vec![response.len() as u8];
                data.extend_from_slice(response);
                data.resize(8, 0x55);
                frames.push(arrival(at, data, None));
            } else {
                let mut data = vec![0x10 | (response.len() >> 8) as u8, response.len() as u8];
                data.extend_from_slice(&response[..6]);
                // The control unit goes on only if a flow control frame reaches it, and the
                // adapter sends one only for a first frame its filters let through.
                let flow_control_id = if self.accepts(ecu.extended, ecu.response_id, &data) {
                    self.flow_control_id(ecu.extended, ecu.response_id)
                } else {
                    None
                };
                frames.push(arrival(at, data, flow_control_id));
                if flow_control_id == Some(ecu.request_id) {
                    for (index, chunk) in response[6..].chunks(7).enumerate() {
                        if self.drop_consecutive == Some(index) {
                            continue;
                        }
                        let mut data = vec![0x20 | ((index + 1) & 0x0F) as u8];
                        data.extend_from_slice(chunk);
                        data.resize(8, 0x55);
                        let at = at + ecu.frame_gap * (index as u32 + 1);
                        frames.push(arrival(at, data, None));
                    }
                }
            }
            per_sender.push(frames);
        }
        // Traffic of both identifier lengths reaches the filters, whatever the preset.
        let short = self.chatter.iter().map(|(id, data)| (false, *id, data));
        let long = self
            .chatter_extended
            .iter()
            .map(|(id, data)| (true, *id, data));
        let overheard: Vec<Arrival> = short
            .chain(long)
            .map(|(extended, id, data)| Arrival {
                at: Duration::ZERO,
                extended,
                id,
                data: data.clone(),
                flow_control: None,
            })
            .collect();
        if !overheard.is_empty() {
            per_sender.push(overheard);
        }
        // Answers to earlier requests that are only now reaching the bus.
        let late: Vec<Arrival> = std::mem::take(&mut self.unheard)
            .into_iter()
            .filter(|(at, _, _, _)| *at >= sent)
            .map(|(at, extended, id, data)| Arrival {
                at: at - sent,
                extended,
                id,
                data,
                flow_control: None,
            })
            .collect();
        if !late.is_empty() {
            per_sender.push(late);
        }
        let mut arrivals: Vec<(usize, Arrival)> = per_sender
            .into_iter()
            .flat_map(|frames| frames.into_iter().enumerate())
            .collect();
        arrivals.sort_by_key(|(index, arrival)| (arrival.at, *index));
        // The filters decide which of them the adapter receives at all.
        arrivals.retain(|(_, arrival)| self.accepts(arrival.extended, arrival.id, &arrival.data));

        // The adapter listens until a wait runs out. What arrives after that is not seen.
        let frame_wait = self.frame_wait();
        let mut closes = self.response_timeout;
        let mut frames: Vec<(Duration, bool, u32, Vec<u8>)> = Vec::new();
        let mut longest_gap = Duration::ZERO;
        for (_, arrival) in arrivals {
            if arrival.at > closes {
                // A long answer whose first frame is not heard gets no flow control frame
                // and stops there, so only single frames are left on their way.
                if arrival.data[0] >> 4 == 0 {
                    self.unheard.push((
                        sent + arrival.at,
                        arrival.extended,
                        arrival.id,
                        arrival.data,
                    ));
                }
                continue;
            }
            // The time from the request to the first frame counts as a gap too. The manual
            // speaks only of "times between responses": this is the simulator's reading.
            let previous = frames.last().map_or(Duration::ZERO, |(at, _, _, _)| *at);
            longest_gap = longest_gap.max(arrival.at - previous);
            if let Some(id) = arrival.flow_control {
                self.transmitted.push((id, vec![0x30, 0, 0, 0, 0, 0, 0, 0]));
            }
            let pending = arrival.data[0] >> 4 == 0
                && arrival.data[0] >= 3
                && arrival.data[1] == 0x7F
                && arrival.data[3] == 0x78;
            let wait = match self.pending_wait {
                Some(wait) if pending => wait,
                _ => frame_wait,
            };
            closes = arrival.at.saturating_add(wait);
            frames.push((arrival.at, arrival.extended, arrival.id, arrival.data));
        }
        if !frames.is_empty() {
            self.measured.push_back(longest_gap);
            if self.measured.len() > ADAPTIVE_MEMORY {
                self.measured.pop_front();
            }
        }

        let separator = if self.spaces { " " } else { "" };
        let mut lines: Vec<String> = frames
            .iter()
            .map(|(_, extended, id, data)| {
                let mut fields: Vec<String> = Vec::new();
                if self.headers && *extended {
                    // A 29-bit identifier is printed as four bytes.
                    fields.extend(id.to_be_bytes().iter().map(|byte| format!("{byte:02X}")));
                } else if self.headers {
                    fields.push(format!("{id:03X}"));
                }
                if self.headers && self.length_digit {
                    // The data length code, between the identifier and the data bytes. It
                    // is printed only with headers on.
                    fields.push(format!("{:X}", data.len()));
                }
                let single = data[0] >> 4 == 0 && usize::from(data[0]) < data.len();
                let printed = if self.omit_padding && single {
                    &data[..=usize::from(data[0])]
                } else {
                    &data[..]
                };
                fields.extend(printed.iter().map(|byte| format!("{byte:02X}")));
                fields.join(separator)
            })
            .collect();
        if let (Some(suffix), Some(last)) = (self.fault_suffix, lines.last_mut()) {
            last.push_str(separator);
            last.push_str(suffix);
        }
        let mut output: VecDeque<(Instant, Vec<u8>)> = frames
            .iter()
            .zip(&lines)
            .map(|((at, _, _, _), line)| (sent + *at, format!("{line}\r").into_bytes()))
            .collect();
        let mut ending = String::new();
        if let Some(fault) = self.fault_line {
            ending = format!("{fault}\r");
        } else if lines.is_empty() {
            ending = "NO DATA\r".into();
        }
        ending.push_str("\r>");
        let singles = frames
            .into_iter()
            .filter(|(_, _, _, data)| data[0] >> 4 == 0)
            .map(|(at, extended, id, data)| (sent + at, extended, id, data))
            .collect();
        // With an infinite timeout the prompt never comes.
        let end = sent.checked_add(closes);
        output.extend(end.map(|end| (end, ending.into_bytes())));
        self.listening = Some(Listening {
            command: String::new(),
            output,
            singles,
            endless: end.is_none(),
        });
        Vec::new()
    }
}

fn compact(command: &str) -> String {
    command
        .to_uppercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect()
}

/// A pattern and a mask as the filter commands take them: up to five bytes each, both of
/// the same number of hex digits. An odd number of digits gets a leading zero.
fn byte_pattern_pair(text: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let (left, right) = text.split_once(',')?;
    if left.len() != right.len() || left.len() > 10 {
        return None;
    }
    let bytes = |digits: &str| {
        let padded = format!("{}{digits}", if digits.len() % 2 == 1 { "0" } else { "" });
        (0..padded.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&padded[at..at + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()
    };
    Some((bytes(left)?, bytes(right)?))
}

/// Two identifiers as the flow control pair command takes them: three hex digits each for
/// 11-bit identifiers, or eight each for 29-bit ones. The first field says which.
fn identifier_pair(text: &str) -> Option<(bool, u32, u32)> {
    let (left, right) = text.split_once(',')?;
    let extended = match (left.len(), right.len()) {
        (3, 3) => false,
        (8, 8) => true,
        _ => return None,
    };
    Some((
        extended,
        u32::from_str_radix(left, 16).ok()?,
        u32::from_str_radix(right, 16).ok()?,
    ))
}

/// The driver's end of the simulated serial cable.
#[derive(Clone)]
pub struct SimLink(pub Rc<RefCell<Sim>>);

impl SimLink {
    pub fn new(sim: Sim) -> SimLink {
        SimLink(Rc::new(RefCell::new(sim)))
    }
}

/// How long one byte of an endless stream takes to arrive: ten bits at 115200 baud.
const STREAM_BYTE_TIME: Duration = Duration::from_micros(87);

impl Link for SimLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut sim = self.0.borrow_mut();
        if std::mem::take(&mut sim.fail_next_write) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        }
        sim.written.extend_from_slice(bytes);
        for &byte in bytes {
            sim.receive(byte);
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut sim = self.0.borrow_mut();
        if let Some(text) = sim.babble_text.clone() {
            buf[0] = text[sim.babble_at % text.len()];
            sim.babble_at += 1;
            sim.clock += STREAM_BYTE_TIME;
            return Ok(1);
        }
        if sim.babble || sim.monitoring {
            buf[0] = b'!';
            sim.clock += STREAM_BYTE_TIME;
            return Ok(1);
        }
        sim.advance();
        sim.land();
        if sim.stall_after == Some(0) {
            sim.stall_after = None;
            sim.clock += timeout.min(Duration::from_millis(1));
            return Ok(0);
        }
        // Nothing to read yet: the clock moves on to the next output that becomes readable
        // within the timeout, or by the whole timeout if there is none.
        let give_up = sim.clock + timeout;
        while sim.out.is_empty() {
            match sim.next_output() {
                Some(at) if at <= give_up => {
                    sim.clock = sim.clock.max(at);
                    sim.advance();
                    sim.land();
                }
                _ => {
                    sim.clock = give_up;
                    return Ok(0);
                }
            }
        }
        let mut count = buf.len().min(sim.read_chunk).min(sim.out.len());
        if let Some(remaining) = sim.stall_after {
            count = count.min(remaining);
            sim.stall_after = Some(remaining - count);
        }
        for slot in buf.iter_mut().take(count) {
            *slot = sim.out.pop_front().unwrap();
        }
        Ok(count)
    }

    fn now(&self) -> Instant {
        self.0.borrow().clock
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: [u8; 3] = [0x62, 0xF1, 0x00];

    /// An adapter set to a protocol with echo off and headers on, on a bus with one
    /// control unit that answers `22 F1 00` after `answer` ms and "pending" before that.
    fn adapter(pending: &[u64], answer: u64) -> SimLink {
        let mut sim = Sim::new();
        sim.bus = Some(vec![Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .timed(pending, answer)]);
        let mut link = SimLink::new(sim);
        for command in ["ATE0", "ATH1", "STP 33"] {
            run(&mut link, command);
        }
        link
    }

    /// Sends a command and returns the reply lines and how long the prompt took.
    fn run(link: &mut SimLink, command: &str) -> (Vec<String>, Duration) {
        let started = link.now();
        link.write_all(format!("{command}\r").as_bytes()).unwrap();
        (read_to_prompt(link), link.now() - started)
    }

    fn read_to_prompt(link: &mut SimLink) -> Vec<String> {
        let started = link.now();
        let mut reply = Vec::new();
        let mut chunk = [0u8; 64];
        while !reply.contains(&b'>') {
            assert!(link.now() - started < Duration::from_secs(100));
            let count = link.read(&mut chunk, Duration::from_secs(1)).unwrap();
            reply.extend_from_slice(&chunk[..count]);
        }
        let text = String::from_utf8(reply).unwrap();
        text.split(['\r', '>'])
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    const ANSWER: &str = "7E8 03 62 F1 00 55 55 55 55";
    const PENDING: &str = "7E8 03 7F 22 78 55 55 55 55";

    fn set_answer_time(link: &SimLink, milliseconds: u64) {
        link.0.borrow_mut().bus.as_mut().unwrap()[0].answers_after = ms(milliseconds);
    }

    /// Lets time go by on the adapter's clock.
    fn pass(link: &SimLink, milliseconds: u64) {
        link.0.borrow_mut().pass(ms(milliseconds));
    }

    #[test]
    fn the_response_timeout_is_102_ms_until_it_is_set() {
        let mut link = adapter(&[], 50);
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        let (lines, took) = run(&mut link, "22F1FF");
        assert_eq!(lines, ["NO DATA"]);
        assert_eq!(took, ms(102));

        assert_eq!(run(&mut link, "STPTO 30").0, ["OK"]);
        let (lines, took) = run(&mut link, "22F100");
        assert_eq!(lines, ["NO DATA"]);
        assert_eq!(took, ms(30));
        // The answer goes by before the next request.
        pass(&link, 50);

        // In units of 4 ms: 60 ms, then 40 ms.
        assert_eq!(run(&mut link, "ATST 0F").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        assert_eq!(run(&mut link, "ATST 0A").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, ["NO DATA"]);
        pass(&link, 50);

        assert_eq!(run(&mut link, "ATST 00").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);

        assert_eq!(run(&mut link, "STPTO 30").0, ["OK"]);
        assert_eq!(run(&mut link, "ATWS").0, ["ELM327 v1.4b"]);
        for command in ["ATE0", "ATH1"] {
            run(&mut link, command);
        }
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);

        assert_eq!(run(&mut link, "STPTO 65535").0, ["OK"]);
        for bad in ["STPTO 65536", "STPTO x", "ATST 1", "ATST 100", "ATAT3"] {
            assert_eq!(run(&mut link, bad).0, ["?"], "{bad}");
        }
    }

    #[test]
    fn a_response_timeout_of_zero_waits_until_interrupted() {
        let mut link = adapter(&[], 10);
        assert_eq!(run(&mut link, "STPTO 0").0, ["OK"]);
        link.write_all(b"22F100\r").unwrap();
        let started = link.now();
        let mut reply = Vec::new();
        let mut chunk = [0u8; 64];
        while link.now() - started < ms(300) {
            let count = link.read(&mut chunk, ms(1)).unwrap();
            reply.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(reply, format!("{ANSWER}\r").as_bytes());
        link.write_all(b" ").unwrap();
        assert_eq!(read_to_prompt(&mut link), ["STOPPED"]);
        assert_eq!(run(&mut link, "ATI").0, ["ELM327 v1.4b"]);
    }

    #[test]
    fn with_adaptive_timing_off_every_frame_gets_the_whole_timeout() {
        let mut link = adapter(&[5], 50);
        run(&mut link, "ATAT0");
        run(&mut link, "STPTO 60");
        for _ in 0..3 {
            let (lines, took) = run(&mut link, "22F100");
            assert_eq!(lines, [PENDING, ANSWER]);
            assert_eq!(took, ms(110));
        }
        // Too short for the gap between the two frames.
        run(&mut link, "STPTO 30");
        let (lines, took) = run(&mut link, "22F100");
        assert_eq!(lines, [PENDING]);
        assert_eq!(took, ms(35));
    }

    #[test]
    fn adaptive_timing_waits_the_longest_measured_gap_plus_a_buffer() {
        // The first request is answered pending after 10 ms and in full 20 ms later, which
        // is the longest gap measured. Mode 1 then waits 30 ms after a frame and mode 2
        // waits 25 ms, so a gap of 28 ms shows which buffer is in use.
        for (mode, gap, heard) in [
            ("ATAT1", 28, true),
            ("ATAT1", 32, false),
            ("ATAT2", 24, true),
            ("ATAT2", 28, false),
        ] {
            let mut link = adapter(&[10], 30);
            run(&mut link, mode);
            let (lines, took) = run(&mut link, "22F100");
            assert_eq!(lines, [PENDING, ANSWER], "{mode}");
            assert_eq!(took, ms(132), "{mode}: nothing measured yet");
            set_answer_time(&link, 10 + gap);
            let lines = run(&mut link, "22F100").0;
            if heard {
                assert_eq!(lines, [PENDING, ANSWER], "{mode} {gap}");
            } else {
                assert_eq!(lines, [PENDING], "{mode} {gap}");
            }
        }
    }

    #[test]
    fn the_adaptive_wait_is_capped_at_the_response_timeout() {
        let mut link = adapter(&[10], 30);
        assert_eq!(run(&mut link, "22F100").0, [PENDING, ANSWER]);
        // The measured gap of 20 ms would give a wait of 30 ms.
        run(&mut link, "STPTO 15");
        assert_eq!(run(&mut link, "22F100").0, [PENDING]);
    }

    #[test]
    fn the_wait_after_a_pending_answer_can_be_longer_than_the_timeout() {
        let mut link = adapter(&[5], 80);
        run(&mut link, "STPTO 20");
        assert_eq!(run(&mut link, "22F100").0, [PENDING]);
        // Let the answer to that request go by.
        pass(&link, 80);
        link.0.borrow_mut().pending_wait = Some(ms(100));
        let (lines, took) = run(&mut link, "22F100");
        assert_eq!(lines, [PENDING, ANSWER]);
        // The answer after 80 ms, then the adaptive wait learnt from the first request:
        // half as long again as the 5 ms the pending answer took.
        assert_eq!(took, Duration::from_micros(87_500));
    }

    #[test]
    fn a_single_frame_still_on_its_way_is_heard_by_the_next_request() {
        // The answer comes 1000 ms after the first request, which is over in 25 ms: the
        // second request has to be sent within the 975 ms that remain.
        let mut link = adapter(&[5], 1000);
        run(&mut link, "STPTO 20");
        assert_eq!(run(&mut link, "22F100").0, [PENDING]);
        run(&mut link, "STPTO 1100");
        // A request nobody answers hears the answer to the one before.
        assert_eq!(run(&mut link, "22F1FF").0, [ANSWER]);
        run(&mut link, "STPTO 20");
        assert_eq!(run(&mut link, "22F1FF").0, ["NO DATA"]);
    }

    #[test]
    fn a_frame_still_on_its_way_when_a_request_is_interrupted_is_heard_by_the_next() {
        // As above, with the first request cut short by a character instead of a timeout.
        let mut link = adapter(&[5], 1000);
        run(&mut link, "STPTO 5000");
        link.write_all(b"22F100\r").unwrap();
        pass(&link, 10);
        link.write_all(b" ").unwrap();
        assert_eq!(read_to_prompt(&mut link), [PENDING, "STOPPED"]);
        run(&mut link, "STPTO 1100");
        assert_eq!(run(&mut link, "22F1FF").0, [ANSWER]);
    }

    #[test]
    fn the_length_digit_is_printed_after_the_identifier_and_only_with_headers_on() {
        let mut link = adapter(&[], 0);
        assert_eq!(run(&mut link, "ATD1").0, ["OK"]);
        assert_eq!(
            run(&mut link, "22F100").0,
            ["7E8 8 03 62 F1 00 55 55 55 55"]
        );
        assert_eq!(run(&mut link, "ATS0").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, ["7E880362F10055555555"]);
        assert_eq!(run(&mut link, "ATH0").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, ["0362F10055555555"]);
        assert_eq!(run(&mut link, "ATH1").0, ["OK"]);
        assert_eq!(run(&mut link, "ATD0").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, ["7E80362F10055555555"]);
    }

    #[test]
    fn padding_can_be_left_off_a_single_frame_line_while_the_digit_stays() {
        let mut link = adapter(&[], 0);
        link.0.borrow_mut().omit_padding = true;
        assert_eq!(run(&mut link, "22F100").0, ["7E8 03 62 F1 00"]);
        assert_eq!(run(&mut link, "ATD1").0, ["OK"]);
        assert_eq!(run(&mut link, "22F100").0, ["7E8 8 03 62 F1 00"]);
    }

    #[test]
    fn a_character_during_the_wait_stops_the_request() {
        // The adapter listens for five seconds after the answer, which comes at once.
        let mut link = adapter(&[], 0);
        run(&mut link, "STPTO 5000");
        link.write_all(b"22F100\r").unwrap();
        pass(&link, 30);
        link.write_all(b" ").unwrap();
        assert_eq!(read_to_prompt(&mut link), [ANSWER, "STOPPED"]);
        assert_eq!(run(&mut link, "ATI").0, ["ELM327 v1.4b"]);
        assert_eq!(link.0.borrow().interrupted, 1);
    }
}
