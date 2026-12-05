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
    /// Request prefix and the payload sent in answer.
    pub answers: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Ecu {
    pub fn new(request_id: u32, response_id: u32) -> Ecu {
        Ecu {
            request_id,
            response_id,
            extended: false,
            functional: true,
            answers: Vec::new(),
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

    pub fn answer(mut self, request: &[u8], response: &[u8]) -> Ecu {
        self.answers.push((request.to_vec(), response.to_vec()));
        self
    }
}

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
    /// A fault message printed on its own line after the frames.
    pub fault_line: Option<&'static str>,
    /// A fault message appended to the last frame line.
    pub fault_suffix: Option<&'static str>,
    /// Index of a consecutive frame that goes missing (0 is the first one).
    pub drop_consecutive: Option<usize>,
    /// Print frames whatever the filters say, as a misconfigured adapter would.
    pub ignore_filters: bool,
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
            transmitted: Vec::new(),
            reply_delay: Duration::ZERO,
            stall_after: None,
            restart_on: None,
            restart_after: None,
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
            fault_line: None,
            fault_suffix: None,
            drop_consecutive: None,
            ignore_filters: false,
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
        self.line.clear();
        self.last_command = None;
        self.out.clear();
        self.in_flight.clear();
    }

    fn emit(&mut self, bytes: &[u8]) {
        if self.reply_delay.is_zero() && self.in_flight.is_empty() {
            self.out.extend(bytes);
        } else {
            // Each piece of output takes the delay from when it was produced, and pieces
            // arrive in the order they were produced.
            self.in_flight
                .push_back((Instant::now() + self.reply_delay, bytes.to_vec()));
        }
    }

    fn land(&mut self) {
        while self
            .in_flight
            .front()
            .is_some_and(|(at, _)| Instant::now() >= *at)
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
        if self.busy {
            // Any character interrupts a running command and is itself discarded.
            self.busy = false;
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
        let overridden = scripted.or_else(|| {
            self.overrides
                .iter()
                .find(|(name, _)| *name == compact)
                .map(|(_, lines)| lines.clone())
        });
        let echoed = self.echo;
        let lines = overridden.unwrap_or_else(|| self.execute(&compact));
        self.reply(echoed, &typed, &lines);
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
        if self.restart_after.as_deref() == Some(compact.as_str()) {
            self.restart_after = None;
            self.restore_defaults();
            self.last_command = None;
            self.emit(b"\r\rELM327 v1.4b\r\r>");
        }
    }

    /// `echoed` is the echo setting when the line was typed: characters are echoed as they
    /// arrive, before the command takes effect.
    fn reply(&mut self, echoed: bool, typed: &str, lines: &[String]) {
        let mut bytes = Vec::new();
        if self.nul_noise {
            bytes.extend([0u8, 0u8]);
        }
        if echoed {
            bytes.extend(typed.bytes());
            bytes.push(b'\r');
        }
        bytes.extend(lines.join("\r").bytes());
        bytes.extend(b"\r\r>");
        self.emit(&bytes);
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
            "ATL0" | "ATL1" | "ATCAF1" | "ATAT1" | "STPC" => {}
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
                    return match number.parse::<u32>() {
                        Ok(value) if value <= 65_535 => ok(),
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

        // Each control unit's frames, then interleaved round-robin as on a real bus.
        // Whether the identifier is 29 bits long, the identifier and the data.
        let mut per_sender: Vec<Vec<(bool, u32, Vec<u8>)>> = Vec::new();
        let mut flow_control_sent = Vec::new();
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
            let mut frames = Vec::new();
            if response.len() <= 7 {
                let mut data = vec![response.len() as u8];
                data.extend_from_slice(response);
                data.resize(8, 0x55);
                if !self.accepts(ecu.extended, ecu.response_id, &data) {
                    continue;
                }
                frames.push((ecu.extended, ecu.response_id, data));
            } else {
                let mut data = vec![0x10 | (response.len() >> 8) as u8, response.len() as u8];
                data.extend_from_slice(&response[..6]);
                if !self.accepts(ecu.extended, ecu.response_id, &data) {
                    continue;
                }
                frames.push((ecu.extended, ecu.response_id, data));
                // The control unit goes on only if a flow control frame reaches it.
                let flow_control_id = self.flow_control_id(ecu.extended, ecu.response_id);
                flow_control_sent.extend(flow_control_id);
                if flow_control_id == Some(ecu.request_id) {
                    for (index, chunk) in response[6..].chunks(7).enumerate() {
                        if self.drop_consecutive == Some(index) {
                            continue;
                        }
                        let mut data = vec![0x20 | ((index + 1) & 0x0F) as u8];
                        data.extend_from_slice(chunk);
                        data.resize(8, 0x55);
                        if self.accepts(ecu.extended, ecu.response_id, &data) {
                            frames.push((ecu.extended, ecu.response_id, data));
                        }
                    }
                }
            }
            per_sender.push(frames);
        }
        for id in flow_control_sent {
            self.transmitted.push((id, vec![0x30, 0, 0, 0, 0, 0, 0, 0]));
        }
        // Traffic of both identifier lengths reaches the filters, whatever the preset.
        let short = self.chatter.iter().map(|(id, data)| (false, *id, data));
        let long = self
            .chatter_extended
            .iter()
            .map(|(id, data)| (true, *id, data));
        let overheard: Vec<(bool, u32, Vec<u8>)> = short
            .chain(long)
            .filter(|(extended, id, data)| self.accepts(*extended, *id, data))
            .map(|(extended, id, data)| (extended, id, data.clone()))
            .collect();
        if !overheard.is_empty() {
            per_sender.push(overheard);
        }
        let mut frames = Vec::new();
        let longest = per_sender.iter().map(Vec::len).max().unwrap_or(0);
        for index in 0..longest {
            for sender in &per_sender {
                frames.extend(sender.get(index).cloned());
            }
        }

        let separator = if self.spaces { " " } else { "" };
        let mut lines: Vec<String> = frames
            .iter()
            .map(|(extended, id, data)| {
                let mut fields: Vec<String> = Vec::new();
                if self.headers && *extended {
                    // A 29-bit identifier is printed as four bytes.
                    fields.extend(id.to_be_bytes().iter().map(|byte| format!("{byte:02X}")));
                } else if self.headers {
                    fields.push(format!("{id:03X}"));
                }
                if self.length_digit {
                    fields.push(format!("{}", data.len()));
                }
                fields.extend(data.iter().map(|byte| format!("{byte:02X}")));
                fields.join(separator)
            })
            .collect();
        if let (Some(suffix), Some(last)) = (self.fault_suffix, lines.last_mut()) {
            last.push_str(separator);
            last.push_str(suffix);
        }
        if let Some(fault) = self.fault_line {
            lines.push(fault.into());
        }
        if lines.is_empty() {
            lines.push("NO DATA".into());
        }
        lines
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

impl Link for SimLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut sim = self.0.borrow_mut();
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
            return Ok(1);
        }
        if sim.babble || sim.monitoring {
            buf[0] = b'!';
            return Ok(1);
        }
        sim.land();
        let stalled = sim.stall_after == Some(0);
        if stalled {
            sim.stall_after = None;
        }
        if sim.out.is_empty() || stalled {
            std::thread::sleep(timeout.min(Duration::from_millis(1)));
            return Ok(0);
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
}
