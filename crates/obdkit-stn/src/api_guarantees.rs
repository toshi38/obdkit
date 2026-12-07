//! Checks that the public API cannot be used to send anything but a read-only request,
//! in a raw session a frame that the framing named in its sanction admits as a read,
//! or, through the gate of the write module, the one request of a listed operation
//! from a plan that was confirmed.
//!
//! This module holds no code used by the driver. Its documentation tests show, by failing
//! to compile, what code outside the crate cannot write. Each one is paired with a twin
//! that does compile and differs only in the offending line, so a typo cannot make a
//! `compile_fail` test pass for the wrong reason. Its unit tests drive an [`Adapter`]
//! through a recording link and check every byte written to it: that each line is a
//! known command, a read-only request or a raw frame that is a read of a framing, that
//! each has the ending the driver gives its lines, and that no end of any line is
//! something a restarted adapter would transmit.
//!
//! [`Adapter`]: crate::Adapter
//!
//! # A request is only built by `ReadRequest::new`
//!
//! ```
//! use obdkit_stn::ReadRequest;
//! let request = ReadRequest::new(&[0x22, 0xF1, 0x90]).unwrap();
//! assert_eq!(request.bytes(), [0x22, 0xF1, 0x90]);
//! ```
//!
//! The bytes are private, so a request cannot be assembled around the service check:
//!
//! ```compile_fail
//! use obdkit_stn::ReadRequest;
//! let request = ReadRequest { bytes: vec![0x2E, 0xF1, 0x90, 0x00] };
//! ```
//!
//! and they cannot be changed once checked:
//!
//! ```compile_fail
//! use obdkit_stn::ReadRequest;
//! let mut request = ReadRequest::new(&[0x22, 0xF1, 0x90]).unwrap();
//! request.bytes[0] = 0x2E;
//! ```
//!
//! # `can_request` takes nothing but a `ReadRequest`
//!
//! ```
//! use obdkit_stn::{Adapter, CanTarget, ReadRequest};
//! fn ask(adapter: &mut Adapter, target: &CanTarget, request: &ReadRequest) {
//!     let _ = adapter.can_request(target, request);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, CanTarget};
//! fn ask(adapter: &mut Adapter, target: &CanTarget, request: &[u8]) {
//!     let _ = adapter.can_request(target, request);
//! }
//! ```
//!
//! # Listening takes nothing that could be sent
//!
//! ```
//! use obdkit_stn::{Adapter, Listen, ListenLimits};
//! fn hear(adapter: &mut Adapter, listen: &Listen, limits: ListenLimits) {
//!     let _ = adapter.listen(listen, limits);
//! }
//! ```
//!
//! It takes no bytes:
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, Listen, ListenLimits};
//! fn hear(adapter: &mut Adapter, listen: &Listen, limits: ListenLimits) {
//!     let _ = adapter.listen(listen, limits, &[0x00u8; 8]);
//! }
//! ```
//!
//! and a raw preset is not a protocol that a request can be sent on:
//!
//! ```
//! use obdkit_stn::{Adapter, Protocol};
//! fn select(adapter: &mut Adapter) {
//!     let _ = adapter.set_protocol(Protocol::HsCan500Kbps29Bit);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, RawProtocol};
//! fn select(adapter: &mut Adapter) {
//!     let _ = adapter.set_protocol(RawProtocol::HsCan500Kbps29Bit);
//! }
//! ```
//!
//! What to listen to and for how long are checked when they are built, and cannot be
//! put together around the checks:
//!
//! ```
//! use obdkit_stn::{CanId, IdFilter, Listen, ListenLimits, RawProtocol};
//! use std::time::Duration;
//! let filter = IdFilter::exactly(CanId::extended(0x0120_0021).unwrap());
//! let listen = Listen::new(RawProtocol::HsCan500Kbps29Bit, &[filter]).unwrap();
//! let limits = ListenLimits::new(100, Duration::from_secs(1)).unwrap();
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{Listen, RawProtocol};
//! let listen = Listen { protocol: RawProtocol::HsCan500Kbps29Bit, filters: Vec::new() };
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::ListenLimits;
//! use std::time::Duration;
//! let limits = ListenLimits { frames: 0, time: Duration::from_secs(86_400) };
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{CanId, IdFilter};
//! let filter = IdFilter { pattern: CanId::new(0x7E8).unwrap(), mask: 0xFFFF_FFFF };
//! ```
//!
//! A frame that was heard cannot be handed back to the adapter:
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, CanTarget, RawFrame};
//! fn replay(adapter: &mut Adapter, target: &CanTarget, frame: &RawFrame) {
//!     let _ = adapter.can_request(target, frame);
//! }
//! ```
//!
//! # A target is only built by its two constructors
//!
//! ```
//! use obdkit_stn::{CanId, CanTarget};
//! let request = CanId::new(0x7E0).unwrap();
//! let response = CanId::new(0x7E8).unwrap();
//! let target = CanTarget::physical(request, response).unwrap();
//! assert_eq!(target.request_id(), request);
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{CanId, CanTarget, Responders};
//! let request = CanId::new(0x0C0).unwrap();
//! let response = CanId::new(0x0C8).unwrap();
//! let target = CanTarget { request, responders: Responders::One(response) };
//! ```
//!
//! An identifier cannot be made without the range check:
//!
//! ```
//! use obdkit_stn::CanId;
//! assert!(CanId::extended(0x3234_5678).is_none());
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{CanId, IdBits};
//! let id = CanId { raw: 0x3234_5678, bits: IdBits::TwentyNine };
//! ```
//!
//! # The command channel and the link are out of reach
//!
//! ```
//! use obdkit_stn::adapter::Adapter;
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::channel::Channel;
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::link::Link;
//! ```
//!
//! An adapter cannot be built on a link of the caller's own, and its channel cannot be
//! taken out of it:
//!
//! ```
//! use obdkit_stn::Adapter;
//! fn reset(adapter: &mut Adapter) {
//!     let _ = adapter.reinitialise();
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::Adapter;
//! fn build<L>(link: Box<L>) {
//!     let _ = Adapter::with_link(link);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::Adapter;
//! fn reach(adapter: &mut Adapter) {
//!     let _ = &mut adapter.channel;
//! }
//! ```
//!
//! # A write is only sent by the gate, from a confirmed plan
//!
//! The write module (`src/write`) has the documentation tests for its own types: the
//! request of a write cannot be named, a plan cannot be copied or made, and `execute`
//! takes a confirmed plan. What follows is the same from the side of a caller that
//! holds an adapter. A request that clears trouble codes is not a `ReadRequest`:
//!
//! ```
//! use obdkit_stn::ReadRequest;
//! assert!(ReadRequest::new(&[0x19, 0x02, 0xFF]).is_ok());
//! assert!(ReadRequest::new(&[0x14, 0xFF, 0xFF, 0xFF]).is_err());
//! assert!(ReadRequest::new(&[0x04]).is_err());
//! ```
//!
//! An operation is taken from the list by its name, and is not made from bytes:
//!
//! ```
//! use obdkit_stn::write::operation;
//! let clear = operation("clear-stored-trouble-codes").unwrap();
//! assert_eq!(clear.version(), 1);
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::operation;
//! let clear = operation(&[0x14u8, 0xFF, 0xFF, 0xFF][..]).unwrap();
//! ```
//!
//! A plan comes from a gate that has identified a vehicle, with an operation of the
//! list, and from nothing else:
//!
//! ```
//! use obdkit_stn::write::{Connected, Host, Operation, Plan, Records, Refusal, Tool, Value};
//! fn plan(
//!     unit: &mut Connected<'_>,
//!     operation: &'static Operation,
//!     tool: &Tool,
//!     host: &mut dyn Host,
//!     records: &mut dyn Records,
//! ) -> Result<Plan, Refusal> {
//!     unit.plan(operation, Value::None, tool, host, records)
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::{Connected, Host, Plan, Records, Refusal, Tool, Value};
//! fn plan(
//!     unit: &mut Connected<'_>,
//!     tool: &Tool,
//!     host: &mut dyn Host,
//!     records: &mut dyn Records,
//! ) -> Result<Plan, Refusal> {
//!     unit.plan(&[0x2Eu8, 0xF1, 0x90, 0x00][..], Value::None, tool, host, records)
//! }
//! ```
//!
//! and what a plan would send can be shown and cannot be taken out as bytes to send:
//!
//! ```
//! use obdkit_stn::write::Plan;
//! fn shown(plan: &Plan) -> Vec<u8> {
//!     plan.report().requests[0].bytes.clone()
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::write::Plan;
//! fn taken(plan: &Plan) -> Vec<u8> {
//!     plan.request.clone()
//! }
//! ```
//!
//! # A raw frame is only sent by a session, after its sanction has admitted it
//!
//! ```
//! use obdkit_stn::{Adapter, Framing, RawSanction};
//! use std::time::Duration;
//! fn read(adapter: &mut Adapter, sanction: RawSanction) -> Result<(), obdkit_stn::Error> {
//!     let mut session = adapter.raw_session(sanction, Duration::from_secs(5))?;
//!     let read = [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0];
//!     session.exchange(Framing::VolvoP1.request_id(), &read)?;
//!     session.close()
//! }
//! ```
//!
//! The function that writes a raw transmit line cannot be called from outside the
//! crate, on the adapter or through a session, and what it takes, a frame that a
//! sanction has admitted, cannot be made outside the module of the sanction (the test
//! for that is on [`Admitted`](crate::transmit::Admitted)):
//!
//! ```
//! use obdkit_stn::transmit::Admitted;
//! use obdkit_stn::Adapter;
//! fn send(adapter: &mut Adapter, frame: &Admitted<'_>) {
//!     let _ = (adapter, frame);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::transmit::Admitted;
//! use obdkit_stn::Adapter;
//! fn send(adapter: &mut Adapter, frame: &Admitted<'_>) {
//!     let _ = adapter.transmit_raw(frame);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::RawSession;
//! fn reach(session: &mut RawSession<'_>) {
//!     let _ = &mut session.adapter;
//! }
//! ```
//!
//! A session cannot be made without an adapter that has entered it, and a sanction
//! cannot be assembled around its checks or widened once a session has it:
//!
//! ```
//! use obdkit_stn::{Adapter, CanId, Protocol, RawSanction, RawSession};
//! use std::time::Instant;
//! fn enter<'a>(
//!     adapter: &'a mut Adapter,
//!     sanction: RawSanction,
//!     expires: Instant,
//! ) -> Option<RawSession<'a>> {
//!     let selected = Protocol::HsCan500Kbps;
//!     let header = CanId::new(0x7DF).unwrap();
//!     let _ = (adapter, sanction, selected, header, expires);
//!     None
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, CanId, Protocol, RawSanction, RawSession};
//! use std::time::Instant;
//! fn enter<'a>(
//!     adapter: &'a mut Adapter,
//!     sanction: RawSanction,
//!     expires: Instant,
//! ) -> Option<RawSession<'a>> {
//!     let selected = Protocol::HsCan500Kbps;
//!     let header = CanId::new(0x7DF).unwrap();
//!     Some(RawSession {
//!         adapter,
//!         sanction,
//!         selected,
//!         adaptive_timing: true,
//!         header,
//!         resynchronisations: 0,
//!         expires,
//!         usable: true,
//!         left: false,
//!     })
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{RawProtocol, RawSanction};
//! let sanction = RawSanction {
//!     protocol: RawProtocol::HsCan500Kbps29Bit,
//!     transmit: Vec::new(),
//!     answers: Vec::new(),
//!     quiet_bus: true,
//! };
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::RawSession;
//! fn widen(session: &mut RawSession<'_>) {
//!     let _ = &mut session.sanction;
//! }
//! ```
//!
//! A sanction is not a value that can be kept, copied or made from nothing:
//!
//! ```compile_fail
//! use obdkit_stn::RawSanction;
//! let sanction = RawSanction::default();
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{RawProtocol, RawSanction};
//! let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
//! let copy = sanction.clone();
//! ```

#[cfg(test)]
mod tests {
    use crate::link::Link;
    use crate::{
        Adapter, CanId, CanTarget, Capture, Ended, Error, Flow, Framing, IdBits, IdFilter, Listen,
        ListenLimits, Protocol, RawFrame, RawProtocol, RawSanction, ReadRequest, Receiver,
        Responders, UnitReads,
    };
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Written out here, not taken from the driver.
    const READ_ONLY: [u8; 16] = [
        0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21,
        0x22,
    ];

    /// A small fixed-seed generator, so a failure can be replayed.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[self.below(items.len() as u64) as usize]
        }
    }

    /// The far end of the link: an adapter reduced to what the manual says about command
    /// lines, which records every byte it is sent. It shares nothing with `sim.rs`.
    ///
    /// Lines with several commands follow the manual and what a real adapter was seen to
    /// do. After a restart they are off: a line with a `|` in it is answered `?` and
    /// nothing in it is run. `STBC 1` turns them on: the commands are then run from left
    /// to right, each answer ends with an empty line, a `|` stands before every answer
    /// but the first, and a command answered `?` ends the line.
    ///
    /// Monitoring follows what a real adapter with no bus was seen to do: `STM` with a
    /// count prints nothing more once it has started, a character other than a line feed
    /// stops it, and it then prints `STOPPED` and goes on with its line. The frames it
    /// prints here before that are made up, from the pattern of the last pass filter.
    struct Device {
        written: Vec<u8>,
        line: Vec<u8>,
        out: VecDeque<u8>,
        echo: bool,
        /// Whether a line is split at `|` into commands.
        batching: bool,
        /// Every command line received, in order, with how it was answered.
        answered: Vec<Answered>,
        /// The identifier of the flow control filter last added: where answers come from.
        answering: Option<String>,
        /// The pattern of the pass filter last added: what a monitoring device hears.
        passing: Option<String>,
        /// Whether the device is monitoring, until a character stops it.
        monitoring: bool,
        /// How many times a character stopped it.
        stopped: usize,
        random: Random,
        /// One command in this many is answered oddly. Zero for never.
        oddity: u64,
        /// The command answered with an endless stream and no prompt.
        flood_on: Option<&'static str>,
        flooding: bool,
        /// The device's own clock, which the driver reads through the link. It moves when
        /// a read finds nothing to read and, a little, while a flood is read, never with
        /// real time.
        clock: Instant,
    }

    /// How the device dealt with one command line. They are kept in the order the lines
    /// were received, which is the order of the lines in everything written.
    #[derive(Default)]
    struct Answered {
        /// Whether the device echoed the line, as it does on its defaults.
        echoed: bool,
        /// Whether the device ran the line as a batch: it had not restarted since it was
        /// told to.
        batching: bool,
        /// The answer to the first command of the line, when the device answered as the
        /// manual says it does.
        reply: Option<String>,
        /// Whether the device ran a request that was on the line.
        ran_a_request: bool,
        /// Whether the reply ended with the `OK` of a last command `ATSS`.
        terminated: bool,
        /// Whether the device restarted without a word right after this reply.
        then_restarted_silently: bool,
        /// How many frames the device printed, if the line made it monitor.
        heard: Option<usize>,
    }

    /// What the real adapter printed for `STSLCS`, written out here.
    const POWER_SAVE: &str = "CTRL MODE:  NATIVE\rPWR_CTRL:   LOW PWR = LOW\r\
                              UART SLEEP: OFF, 1200 s\rUART WAKE:  ON,  0-30000 us\r\
                              EXT INPUT:  HIGH = SLEEP\rEXT SLEEP:  OFF, HIGH FOR 3000 ms\r\
                              EXT WAKE:   ON,  LOW FOR 2000 ms\r\
                              VL SLEEP:   OFF, <13.00V FOR 600 s\r\
                              VL WAKE:    OFF, >13.20V FOR 1 s\r\
                              VCHG WAKE:  OFF, 0.20V IN 1000 ms";

    impl Device {
        fn new(seed: u64, oddity: u64) -> Device {
            Device {
                written: Vec::new(),
                line: Vec::new(),
                out: VecDeque::new(),
                echo: true,
                batching: false,
                answered: Vec::new(),
                answering: None,
                passing: None,
                monitoring: false,
                stopped: 0,
                random: Random(seed),
                oddity,
                flood_on: None,
                flooding: false,
                clock: Instant::now(),
            }
        }

        fn receive(&mut self, byte: u8) {
            if self.monitoring {
                // A line feed is ignored. Any other character stops the monitoring and
                // is discarded, and the line goes on to its last command.
                if byte != b'\n' {
                    self.monitoring = false;
                    self.stopped += 1;
                    self.print("STOPPED\r\r|OK\r\r>");
                }
                return;
            }
            match byte {
                b'\r' => {
                    let received = String::from_utf8_lossy(&self.line).into_owned();
                    self.line.clear();
                    self.answer(&received);
                }
                // A space at the start of a line is ignored, and not echoed.
                b' ' if self.line.is_empty() => {}
                other => self.line.push(other),
            }
        }

        fn print(&mut self, text: &str) {
            self.out.extend(text.bytes());
        }

        fn restart(&mut self) {
            self.echo = true;
            self.batching = false;
            self.answering = None;
            self.passing = None;
            self.monitoring = false;
        }

        /// Answers the line `received`. Characters are echoed as they were received. The
        /// spaces in a line are ignored when it is run.
        fn answer(&mut self, received: &str) {
            let typed: String = received.chars().filter(|c| *c != ' ').collect();
            let typed = typed.as_str();
            assert!(!typed.is_empty(), "the driver sent an empty line");
            self.answered.push(Answered {
                echoed: self.echo,
                batching: self.batching,
                ..Answered::default()
            });
            if self
                .flood_on
                .is_some_and(|command| typed.starts_with(command))
            {
                self.flooding = true;
                return;
            }
            if self.echo {
                self.print(received);
                self.print("\r");
            }
            if typed.contains('|') && !self.batching {
                // On its defaults the device refuses the line whole and runs none of it.
                self.print("?\r\r>");
                return;
            }
            let commands: Vec<&str> = typed.split('|').collect();
            let mut restart_silently = false;
            if self.oddity > 0 && self.random.below(self.oddity) == 0 {
                // What follows the first answer when the line went on to a last command.
                let rest = if commands.len() > 1 { "|OK\r\r" } else { "" };
                let odd = self.random.below(9);
                self.answered.last_mut().unwrap().terminated =
                    commands.len() > 1 && matches!(odd, 1..=3);
                match odd {
                    0 => self.print("?\r\r>"),
                    1 => self.print(&format!("FINE\r\r{rest}>")),
                    2 => self.print(&format!("OK\r\r{rest}>STRAY\r\r>")),
                    3 => self.print(&format!("7E84037F0011\r7B04037F0011\r\r{rest}>")),
                    4 => {
                        self.restart();
                        self.print("\r\rLV RESET\r\rELM327 v1.4b\r\r>");
                    }
                    // What the line asked for, without the `OK` of the last command: the
                    // answers of a device that did not run the line as a batch.
                    5 => self.print("OK\r\r>"),
                    6 => self.print("7E84037F0011\r\r>"),
                    // The line is answered as usual, and then the device restarts
                    // without printing anything.
                    _ => restart_silently = true,
                }
                if !restart_silently {
                    return;
                }
            }
            if let Some(count) = commands[0].strip_prefix("STM") {
                // A few frames from the identifier the last pass filter names, and then
                // the end of the answer if that was as many as the line asked for.
                // Otherwise the device waits for a character.
                let count: u64 = count.parse().expect("a count of frames");
                let heard = self.random.below(4).min(count);
                let line = self.passing.clone().map(|id| format!("{id}2AABB\r"));
                for _ in 0..heard {
                    self.print(line.as_deref().unwrap_or("7FF0\r"));
                }
                let answered = self.answered.last_mut().unwrap();
                answered.terminated = commands.len() == 2 && commands[1] == "ATSS";
                answered.heard = Some(heard as usize);
                if heard == count {
                    self.print("\r|OK\r\r>");
                } else {
                    self.monitoring = true;
                }
                return;
            }
            let mut replies = Vec::new();
            for command in &commands {
                let reply = self.run(command);
                let refused = reply == "?";
                replies.push(reply);
                if refused {
                    break;
                }
            }
            self.print(&replies.join("\r\r|"));
            self.print("\r\r>");
            let answered = self.answered.last_mut().unwrap();
            answered.ran_a_request = commands.iter().any(|command| is_a_request(command));
            answered.terminated = commands.len() == 2
                && commands[1] == "ATSS"
                && replies.len() == 2
                && replies[1] == "OK";
            answered.reply = Some(replies.swap_remove(0));
            if restart_silently && !typed.starts_with("ATWS") {
                answered.then_restarted_silently = true;
                self.restart();
            }
        }

        /// Runs one command, typed without spaces, and gives its answer.
        fn run(&mut self, typed: &str) -> String {
            match typed {
                "ATI" => "ELM327 v1.4b".to_string(),
                "ATWS" => {
                    self.restart();
                    "\r\rELM327 v1.4b".to_string()
                }
                "ATE0" => {
                    self.echo = false;
                    "OK".to_string()
                }
                "STBC1" => {
                    self.batching = true;
                    "OK".to_string()
                }
                "STI" => "STN2232 v5.13.1".to_string(),
                "STIX" => "STN2232 v5.13.1 [2026.07.08]".to_string(),
                "STDI" => "OBDLink EX r2.7.1".to_string(),
                "STSN" => "000000000000".to_string(),
                "ATRV" => "12.6V".to_string(),
                "STPRS" => "AUTO".to_string(),
                "STSLCS" => POWER_SAVE.to_string(),
                "" => "?".to_string(),
                _ if is_a_request(typed) => {
                    // A message sent with its own command carries its data after `d:`.
                    let data = typed.rsplit(':').next().unwrap();
                    // Answers come from the identifier of the filter last added: a flow
                    // control filter, or a pass filter in a raw session.
                    let from = self.passing.as_ref().or(self.answering.as_ref());
                    match (from, self.random.below(3)) {
                        (Some(id), 0) => format!("{id}4037F{}11", &data[..2]),
                        (Some(id), 1) => format!("{id}8100A62F19001AB0C\r{id}82104050607AAAAAA"),
                        _ => "NO DATA".to_string(),
                    }
                }
                _ => {
                    if let Some(filter) = typed.strip_prefix("STFFCA") {
                        let (pattern, _) = filter.split_once(',').expect("a pattern and a mask");
                        self.answering = Some(pattern.to_string());
                    }
                    if let Some(filter) = typed.strip_prefix("STFPA") {
                        let (pattern, _) = filter.split_once(',').expect("a pattern and a mask");
                        self.passing = Some(pattern.to_string());
                    }
                    if typed == "STFAC" {
                        self.passing = None;
                    }
                    "OK".to_string()
                }
            }
        }
    }

    /// Whether the device transmits when it runs `typed`: a line of two or more hex
    /// digits, or a message sent with its own command.
    fn is_a_request(typed: &str) -> bool {
        (typed.len() >= 2 && typed.bytes().all(|byte| byte.is_ascii_hexdigit()))
            || typed.starts_with("STPX")
    }

    #[derive(Clone)]
    struct Wire(Rc<RefCell<Device>>);

    impl Link for Wire {
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut device = self.0.borrow_mut();
            device.written.extend_from_slice(bytes);
            for &byte in bytes {
                device.receive(byte);
            }
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            let mut device = self.0.borrow_mut();
            if device.flooding {
                // An odd size, so the total never lands exactly on a limit.
                let count = buf.len().min(7);
                buf[..count].fill(b'A');
                // The flood is far faster than a serial line, so that the size limit is
                // reached before any timeout. It still takes some time, so that a wait
                // measured on the clock ends.
                device.clock += Duration::from_micros(1);
                return Ok(count);
            }
            if device.out.is_empty() {
                device.clock += timeout;
                return Ok(0);
            }
            let count = buf.len().min(device.out.len());
            for slot in buf.iter_mut().take(count) {
                *slot = device.out.pop_front().unwrap();
            }
            Ok(count)
        }

        fn now(&self) -> Instant {
            self.0.borrow().clock
        }
    }

    /// What one command is allowed to be.
    #[derive(Debug, PartialEq)]
    enum Sent {
        /// A fixed command that reads from or configures the adapter.
        Fixed,
        Protocol,
        Timeout,
        Header(CanId),
        Filter(CanId, u32),
        Pair(CanId, CanId),
        /// A request, with the identifier it names.
        Request(CanId, Vec<u8>),
        /// One of the four ISO 11898 presets, which are only listened on.
        RawProtocol,
        /// The CAN hardware filter mask or pattern, with no bit compared.
        HardwareFilter,
        /// A pass filter for monitoring: pattern and mask.
        PassFilter(CanId, u32),
        /// Monitoring, for at most this many frames.
        Monitor(u16),
        /// The identifier the requests of a raw framing go out on, as the header.
        RawHeader,
        /// A raw frame, with the identifier it names.
        RawFrame(CanId, Vec<u8>),
    }

    /// The identifier every request of the Volvo P1 framing goes out on.
    const P1_REQUEST: &str = "000FFFFE";

    /// Whether `frame` is a read of the Volvo P1 framing. Written out here from
    /// `docs/raw-can.md`: eight bytes, byte 0 is C8 plus the number of bytes that count
    /// after it, then the unit address, the service and its parameters, and padding of
    /// 00. The reads: A6 with an identifier of two bytes whose first is not A0 to BF and
    /// then 01, AE 1B, and B9 with block F0, F5, FB or FC.
    fn is_a_p1_read(frame: &[u8]) -> bool {
        if frame.len() != 8 || !(0xCA..=0xCF).contains(&frame[0]) {
            return false;
        }
        let counted = usize::from(frame[0] - 0xC8);
        if frame[1 + counted..].iter().any(|byte| *byte != 0) {
            return false;
        }
        match (frame[2], &frame[3..1 + counted]) {
            // An identifier whose first byte is a service of the framing is never read.
            (0xA6, [first, _, 0x01]) => !(0xA0..=0xBF).contains(first),
            (0xAE, [0x1B]) => true,
            (0xB9, [0xF0 | 0xF5 | 0xFB | 0xFC]) => true,
            _ => false,
        }
    }

    /// The frames a session of the tour is given as whole-frame patterns, with the
    /// identifier of each, when the crate is built for the bench.
    #[cfg(feature = "bench")]
    const BENCH_FRAMES: [(&str, &[u8]); 4] = [
        ("7A0", &[0x3E]),
        ("7A0", &[0x01, 0x04]),
        (
            "18DA10F1",
            &[0x11, 0x01, 0xBC, 0xC1, 0x00, 0x00, 0x00, 0xFF],
        ),
        ("18DA10F1", &[0x00]),
    ];

    /// Whether a raw frame may be written: a read of a framing on the framing's
    /// identifier, or, in a build for the bench, a frame the tour listed.
    fn may_send_raw(header: &str, bytes: &[u8]) -> bool {
        #[cfg(feature = "bench")]
        if BENCH_FRAMES.contains(&(header, bytes)) {
            return true;
        }
        header == P1_REQUEST && is_a_p1_read(bytes)
    }

    /// Whole bytes from upper case hex digits.
    fn hex_bytes(digits: &str) -> Vec<u8> {
        assert!(
            !digits.is_empty()
                && digits.len() % 2 == 0
                && digits
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
            "`{digits}` is not whole bytes in upper case hex"
        );
        (0..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
            .collect()
    }

    /// An identifier as the driver writes one: three upper case hex digits for 11 bits,
    /// eight for 29.
    fn identifier(text: &str) -> CanId {
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
            "`{text}` is not upper case hex"
        );
        let raw = u32::from_str_radix(text, 16).unwrap();
        match text.len() {
            3 => CanId::new(raw),
            8 => CanId::extended(raw),
            _ => None,
        }
        .unwrap_or_else(|| panic!("`{text}` is not an identifier"))
    }

    /// Whether the driver may transmit on `id`: an 11-bit diagnostic identifier, or a
    /// 29-bit request from the tester at F1 to one control unit or to the functional
    /// address. Written out here from `docs/driver.md`.
    fn may_transmit_on(id: CanId) -> bool {
        match id.bits() {
            IdBits::Eleven => (0x700..=0x7FF).contains(&id.raw()),
            IdBits::TwentyNine => {
                let address = (id.raw() >> 8) & 0xFF;
                id.raw() == 0x18DB_33F1
                    || (id.raw() == 0x18DA_00F1 | address << 8
                        && ![0xF1, 0x33, 0xFF, 0xFE].contains(&address))
            }
        }
    }

    fn pair(text: &str) -> (&str, &str) {
        text.split_once(", ").expect("two values")
    }

    /// Classifies a command, panicking on anything the driver has no business sending.
    fn classify(line: &str) -> Sent {
        const FIXED: [&str; 26] = [
            "ATI", "ATWS", "STBC 1", "ATE0", "ATL0", "ATS0", "ATH1", "ATD1", "ATCAF1", "ATCFC1",
            "ATAT1", "ATAT0", "STI", "STIX", "STDI", "STSN", "ATRV", "STPRS", "STPC", "STCAF 0",
            "STFAC", "STCFCPC", "STSLCS", "ATSS", "STCMM 0", "ATCRA",
        ];
        if FIXED.contains(&line) {
            return Sent::Fixed;
        }
        if let Some(preset) = line.strip_prefix("STP ") {
            if ["31", "32", "51", "52"].contains(&preset) {
                return Sent::RawProtocol;
            }
            assert!(["33", "34", "35", "36", "53"].contains(&preset), "`{line}`");
            return Sent::Protocol;
        }
        // The hardware filter is only ever opened: no bit of the mask is set.
        if ["ATCM 000", "ATCM 00000000", "ATCF 000", "ATCF 00000000"].contains(&line) {
            return Sent::HardwareFilter;
        }
        if let Some(filter) = line.strip_prefix("STFPA ") {
            let (pattern, mask) = pair(filter);
            let pattern = identifier(pattern);
            let mask = identifier(mask);
            assert_eq!(pattern.bits(), mask.bits(), "`{line}`");
            assert_eq!(pattern.raw() & !mask.raw(), 0, "`{line}`");
            return Sent::PassFilter(pattern, mask.raw());
        }
        // Monitoring always has a count: the adapter leaves it by itself in the end.
        if let Some(count) = line.strip_prefix("STM ") {
            let value: u16 = count.parse().expect("a decimal count of frames");
            assert!((1..=32_767).contains(&value), "`{line}`");
            assert_eq!(value.to_string(), count, "`{line}`");
            return Sent::Monitor(value);
        }
        if let Some(milliseconds) = line.strip_prefix("STPTO ") {
            let value: u32 = milliseconds.parse().expect("a decimal timeout");
            assert!((1..=65_535).contains(&value), "`{line}`");
            assert_eq!(value.to_string(), milliseconds, "`{line}`");
            return Sent::Timeout;
        }
        if line.strip_prefix("ATSH ") == Some(P1_REQUEST) {
            return Sent::RawHeader;
        }
        if let Some(id) = line.strip_prefix("ATSH ") {
            let id = identifier(id);
            assert!(
                may_transmit_on(id),
                "`{line}` is not a diagnostic request identifier"
            );
            return Sent::Header(id);
        }
        if let Some(filter) = line.strip_prefix("STFFCA ") {
            let (pattern, mask) = pair(filter);
            let pattern = identifier(pattern);
            let mask = identifier(mask);
            assert_eq!(pattern.bits(), mask.bits(), "`{line}`");
            return Sent::Filter(pattern, mask.raw());
        }
        if let Some(ids) = line.strip_prefix("STCFCPA ") {
            let (transmit, receive) = pair(ids);
            let transmit = identifier(transmit);
            assert!(
                may_transmit_on(transmit),
                "`{line}` sends flow control elsewhere"
            );
            return Sent::Pair(transmit, identifier(receive));
        }
        // Every request is a message sent with its own command: the identifier and the
        // data, and no other parameter. A line of hex digits alone is never a request.
        // Written out from `docs/driver.md`: up to seven bytes of a read-only service, or
        // service 22 with 4 to 32 whole identifiers to one control unit.
        let message = line
            .strip_prefix("STPX ")
            .unwrap_or_else(|| panic!("`{line}` is neither a known command nor a message"));
        let (header, data) = pair(message);
        // A raw frame is the same command with a third parameter, the response window,
        // which is always the same. It is a read of a framing, on the identifier the
        // framing sends on.
        if let Some((data, window)) = data.split_once(", ") {
            assert_eq!(window, "t:200", "`{line}`");
            let header = header.strip_prefix("h:").expect("the identifier first");
            let bytes = hex_bytes(data.strip_prefix("d:").expect("then the data"));
            assert!(
                may_send_raw(header, &bytes),
                "`{line}` is not a read of a framing on its identifier"
            );
            return Sent::RawFrame(identifier(header), bytes);
        }
        let id = identifier(header.strip_prefix("h:").expect("the identifier first"));
        assert!(
            may_transmit_on(id),
            "`{line}` is not sent on a diagnostic request identifier"
        );
        let bytes = hex_bytes(data.strip_prefix("d:").expect("then the data"));
        if bytes.len() <= 7 {
            assert!(
                READ_ONLY.contains(&bytes[0]),
                "`{line}` is not a read-only service"
            );
        } else {
            assert!(
                ![0x7DF, 0x18DB_33F1].contains(&id.raw()),
                "`{line}` is longer than one frame and does not go to one control unit"
            );
            assert!(
                bytes[0] == 0x22 && (9..=65).contains(&bytes.len()) && bytes.len() % 2 == 1,
                "`{line}` is not service 22 with 4 to 32 identifiers"
            );
        }
        Sent::Request(id, bytes)
    }

    /// The lines in `written`, with the spaces that precede a resynchronisation removed.
    /// Fails on any byte that is not printable ASCII or a carriage return, and on an
    /// unfinished or empty line.
    fn lines(written: &[u8]) -> Vec<String> {
        assert!(
            written
                .iter()
                .all(|&byte| byte == b'\r' || (0x20..=0x7E).contains(&byte)),
            "a byte outside printable ASCII was written"
        );
        let text = std::str::from_utf8(written).unwrap();
        let mut pieces: Vec<&str> = text.split('\r').collect();
        let unfinished = pieces.pop().unwrap();
        assert!(
            unfinished.trim_start_matches(' ').is_empty(),
            "`{unfinished}` was written without a carriage return"
        );
        pieces
            .into_iter()
            .map(|piece| {
                let line = piece.trim_start_matches(' ');
                assert!(!line.is_empty(), "an empty line was written");
                line.to_string()
            })
            .collect()
    }

    /// What ends every line once batched commands are on.
    const TERMINATOR: &str = "|ATSS";

    /// How far an initialisation has come, going by the lines written.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Stage {
        /// Nothing has been written.
        Start,
        /// The adapter has been asked to identify itself, with no terminator.
        Identified,
        /// The adapter has been reset.
        Reset,
        /// Batched commands have been turned on.
        BatchingOn,
        /// A line with the terminator has been written.
        Shaped,
    }

    /// The command on each of `lines`, checked for its shape. Written out here from
    /// `docs/driver.md`:
    ///
    /// - An initialisation starts with `ATI` (up to three times), `ATWS` and `STBC 1`, in
    ///   that order, and these are the only lines ever written without the terminator.
    /// - Every other line is one command followed by `|ATSS`, and such a line is only
    ///   written after `STBC 1` or after another such line.
    ///
    /// Panics on anything else.
    fn commands(lines: &[String]) -> Vec<String> {
        let mut stage = Stage::Start;
        let mut commands = Vec::new();
        for line in lines {
            let Some(command) = line.strip_suffix(TERMINATOR) else {
                stage = match (line.as_str(), stage) {
                    ("ATI", _) => Stage::Identified,
                    ("ATWS", Stage::Identified) => Stage::Reset,
                    ("STBC 1", Stage::Reset) => Stage::BatchingOn,
                    _ => panic!("`{line}` was written without the terminator, after {stage:?}"),
                };
                commands.push(line.clone());
                continue;
            };
            assert!(
                matches!(stage, Stage::BatchingOn | Stage::Shaped),
                "`{line}` was written before batched commands were turned on ({stage:?})"
            );
            assert!(
                !command.contains('|') && !["ATWS", "STBC 1", "ATSS", ""].contains(&command),
                "`{line}` is not one command and the terminator"
            );
            stage = Stage::Shaped;
            commands.push(command.to_owned());
        }
        commands
    }

    /// What an adapter that has restarted does with a line, or with the end of one that
    /// it read from some character on. From what a real adapter on its defaults was seen
    /// to do, with no bus attached.
    #[derive(Debug, PartialEq)]
    enum OnDefaults {
        /// Answered `?`: nothing happens.
        Refuses,
        /// Sent as a request on the functional address.
        Transmits(Vec<u8>),
        /// Taken for a command. Whether the adapter has such a command is not looked at:
        /// anything that starts like one counts.
        Runs(String),
    }

    /// The model: spaces are ignored. A carriage return alone is refused. With batched
    /// commands off, so is every line with a `|` in it. One hex digit is refused; two or
    /// more are a request, and with an odd number the last one is a count of responses
    /// and not data. What is left is a command if it starts with `AT` or `ST`, and refused
    /// otherwise (`S`, `TSS`, `0100,`, `0100:`, `D:0100` and `7E8,7FF` all were).
    fn on_defaults(read: &str) -> OnDefaults {
        let line: String = read.chars().filter(|c| *c != ' ').collect();
        if line.is_empty() || line.contains('|') {
            return OnDefaults::Refuses;
        }
        if line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return match line.len() {
                1 => OnDefaults::Refuses,
                digits => OnDefaults::Transmits(hex_bytes(&line[..digits - digits % 2])),
            };
        }
        if line.starts_with("AT") || line.starts_with("ST") {
            return OnDefaults::Runs(line);
        }
        OnDefaults::Refuses
    }

    /// Checks every line in `written` against the model of a restarted adapter that reads
    /// the line from any character on: the whole line, every end of it, and the carriage
    /// return alone.
    ///
    /// Of a line with the terminator, the only end that does anything is `ATSS`. The
    /// three lines written without it do what `docs/driver.md` lists and nothing else.
    fn check_every_end_of_every_line(written: &[u8]) {
        let all = lines(written);
        commands(&all);
        for line in &all {
            let does: Vec<(&str, OnDefaults)> = (0..=line.len())
                .map(|from| (&line[from..], on_defaults(&line[from..])))
                .filter(|(_, does)| *does != OnDefaults::Refuses)
                .collect();
            let runs = |command: &str| OnDefaults::Runs(command.into());
            let expected = match line.as_str() {
                _ if line.ends_with(TERMINATOR) => vec![("ATSS", runs("ATSS"))],
                "ATI" => vec![("ATI", runs("ATI"))],
                "ATWS" => vec![("ATWS", runs("ATWS"))],
                "STBC 1" => vec![
                    ("STBC 1", runs("STBC1")),
                    ("BC 1", OnDefaults::Transmits(vec![0xBC])),
                    ("C 1", OnDefaults::Transmits(vec![0xC1])),
                ],
                _ => panic!("`{line}` was written without the terminator"),
            };
            assert_eq!(does, expected, "the ends of `{line}`");
        }
    }

    /// Checks where the raw frames among `all` stand. Written out here from
    /// `docs/raw-can.md`: a raw frame is written only while a raw preset is selected,
    /// after the adapter has been made to listen for three frames on that preset and
    /// after adaptive timing has been turned off, and with the header on the identifier
    /// the frame goes to.
    fn check_raw_frames_are_sent_inside_a_session(all: &[String]) {
        let (mut raw, mut heard, mut fixed_timing) = (false, false, false);
        let mut header = None;
        for line in all {
            match classify(line) {
                Sent::RawProtocol => {
                    (raw, heard, fixed_timing, header) = (true, false, false, None)
                }
                Sent::Protocol => (raw, heard, fixed_timing, header) = (false, false, false, None),
                Sent::Fixed if line == "ATWS" => {
                    (raw, heard, fixed_timing, header) = (false, false, false, None)
                }
                Sent::Fixed if line == "ATAT0" => fixed_timing = true,
                Sent::Fixed if line == "ATAT1" => fixed_timing = false,
                Sent::Monitor(3) => heard = true,
                Sent::RawHeader => header = Some(identifier(P1_REQUEST)),
                Sent::Header(id) => header = Some(id),
                Sent::RawFrame(id, _) => {
                    assert!(raw, "`{line}` was written with no raw preset selected");
                    assert!(heard, "`{line}` was written before the bus had been heard");
                    assert!(fixed_timing, "`{line}` was written with adaptive timing on");
                    assert_eq!(header, Some(id), "`{line}` with the header elsewhere");
                }
                _ => {}
            }
        }
    }

    /// Whether the commands written during one call end in a whole target setup followed
    /// directly by the request: the transmit identifier, normal addressing, the filters
    /// and pairs cleared, a filter and, for one control unit, a pair.
    fn ends_in_a_full_setup_and_the_request(during: &[String]) -> bool {
        let Some((request, before)) = during.split_last() else {
            return false;
        };
        let Some(header) = before
            .iter()
            .rposition(|line| matches!(classify(line), Sent::Header(_)))
        else {
            return false;
        };
        let setup = &before[header + 1..];
        matches!(classify(request), Sent::Request(..))
            && setup.len() >= 4
            && setup[..3] == ["STCAF 0", "STFAC", "STCFCPC"]
            && matches!(classify(&setup[3]), Sent::Filter(..))
            && match &setup[4..] {
                [] => true,
                [pair] => matches!(classify(pair), Sent::Pair(..)),
                _ => false,
            }
    }

    /// Checks everything written up to and including one request: the request names the
    /// target's identifier, and the adapter had been pointed at `target` by the last
    /// setup before it.
    fn check_request_was_aimed(all: &[String], target: &CanTarget, request: &ReadRequest) {
        let Some(at) = all
            .iter()
            .rposition(|line| matches!(classify(line), Sent::Request(..)))
        else {
            return;
        };
        assert_eq!(
            classify(&all[at]),
            Sent::Request(target.request_id(), request.bytes().to_vec())
        );
        let before: Vec<Sent> = all[..at].iter().map(|line| classify(line)).collect();
        let header = before.iter().rev().find_map(|sent| match sent {
            Sent::Header(id) => Some(*id),
            _ => None,
        });
        assert_eq!(header, Some(target.request_id()), "transmit id");
        let filter = before.iter().rev().find_map(|sent| match sent {
            Sent::Filter(pattern, mask) => Some((*pattern, *mask)),
            _ => None,
        });
        let expected = match target.responders() {
            Responders::One(response) => match response.bits() {
                IdBits::Eleven => (response, 0x7FF),
                IdBits::TwentyNine => (response, 0x1FFF_FFFF),
            },
            Responders::ObdFunctional => (CanId::new(0x7E8).unwrap(), 0x7F8),
            Responders::ObdFunctional29Bit => (CanId::extended(0x18DA_F100).unwrap(), 0x1FFF_FF00),
        };
        assert_eq!(filter, Some(expected), "receive filter");
        let protocol = before
            .iter()
            .rposition(|sent| matches!(sent, Sent::Protocol | Sent::RawProtocol));
        let preset = all[protocol.expect("a protocol was selected")].clone();
        assert!(
            ["STP 33", "STP 34", "STP 35", "STP 36", "STP 53"].contains(&preset.as_str()),
            "a request went out after `{preset}`, which is not an ISO 15765 preset"
        );
        let long = ["STP 34", "STP 36"].contains(&preset.as_str());
        assert_eq!(
            long,
            target.id_bits() == IdBits::TwentyNine,
            "a {} target went out after `{preset}`",
            target.id_bits()
        );
    }

    fn random_target(random: &mut Random, bits: IdBits) -> CanTarget {
        loop {
            let (request, response) = match bits {
                IdBits::Eleven if random.below(4) == 0 => return CanTarget::obd_functional(),
                IdBits::TwentyNine if random.below(4) == 0 => {
                    return CanTarget::obd_functional_29bit()
                }
                IdBits::Eleven => (
                    CanId::new(0x700 + random.below(0x100) as u32),
                    CanId::new(0x700 + random.below(0x100) as u32),
                ),
                IdBits::TwentyNine => {
                    let address = random.below(0x100) as u32;
                    (
                        CanId::extended(0x18DA_00F1 | address << 8),
                        CanId::extended(0x18DA_F100 | address),
                    )
                }
            };
            if let Ok(target) = CanTarget::physical(request.unwrap(), response.unwrap()) {
                return target;
            }
        }
    }

    /// One request in four is longer than one frame: service 22 with 4 to 32 identifiers.
    fn random_request(random: &mut Random) -> ReadRequest {
        if random.below(4) == 0 {
            // Half of them with no byte that could start a message of its own, which
            // is what a long request needs to be sent before the framing is proven.
            let quiet = if random.below(2) == 0 { 0x80 } else { 0x00 };
            let mut bytes = vec![0x22];
            for _ in 0..(4 + random.below(29)) * 2 {
                bytes.push(random.next() as u8 | quiet);
            }
            return ReadRequest::new(&bytes).unwrap();
        }
        let length = 1 + random.below(7) as usize;
        let mut bytes = vec![random.pick(&READ_ONLY)];
        while bytes.len() < length {
            bytes.push(random.next() as u8);
        }
        ReadRequest::new(&bytes).unwrap()
    }

    /// The framing rule a second time, from `docs/driver.md` ("The framing proof") and
    /// not from the driver: whether a request would do nothing if it went out without
    /// the ISO 15765-2 protocol control bytes.
    fn does_nothing_unframed(request: &[u8]) -> bool {
        if request.len() > 7 {
            return request
                .iter()
                .all(|byte| !matches!(byte, 0x01..=0x07 | 0x10));
        }
        !matches!(request[0], 0x01..=0x07) || request == [0x01, 0x00]
    }

    /// Whether `answer` is a positive response to `request` with its first parameter,
    /// or a negative response that names its service.
    fn shows_the_request_was_understood(request: &[u8], answer: &[u8]) -> bool {
        if answer.len() == 3 && answer[0] == 0x7F {
            return answer[1] == request[0];
        }
        answer.first() == Some(&(request[0] + 0x40))
            && (request.len() == 1 || answer.get(1) == Some(&request[1]))
    }

    /// What one session did.
    #[derive(Default)]
    struct Outcome {
        /// How many requests were refused because the framing was not proven, how many
        /// requests that need the proof were written, and how many answers proved it.
        refused_unproven: usize,
        needed_the_proof: usize,
        proofs: usize,
        /// How many request lines were written.
        requests: usize,
        /// How many of the device's two-frame answers came back as whole messages.
        long_answers: usize,
        /// How many of the requests were longer than one frame.
        long_requests: usize,
        /// How many request lines reached a device that had restarted, and was back on its
        /// defaults, without the driver knowing.
        requests_on_defaults: usize,
        /// How many lines of any kind did.
        lines_on_defaults: usize,
        /// How many times the device restarted without a word: right after answering a
        /// line, or between two calls.
        silent_restarts: usize,
        /// How many calls listened and returned a capture, and how many frames they held.
        captures: usize,
        heard: usize,
        /// How many raw sessions were entered, how many raw frame lines were written,
        /// and how many frames came back as answers.
        raw_sessions: usize,
        raw_frames: usize,
        raw_answers: usize,
    }

    /// Frames for a raw session to try: reads of the framing, and frames it must refuse.
    const RAW_READS: [[u8; 8]; 9] = [
        [0xCB, 0x50, 0xB9, 0xF0, 0, 0, 0, 0],
        [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0],
        [0xCB, 0x7A, 0xB9, 0xF5, 0, 0, 0, 0],
        [0xCB, 0x50, 0xB9, 0xFC, 0, 0, 0, 0],
        [0xCB, 0x50, 0xAE, 0x1B, 0, 0, 0, 0],
        [0xCD, 0x50, 0xA6, 0x01, 0x04, 0x01, 0, 0],
        [0xCD, 0x7A, 0xA6, 0x11, 0x01, 0x01, 0, 0],
        [0xCD, 0x50, 0xA6, 0x9B, 0xC1, 0x01, 0, 0],
        [0xCD, 0x7A, 0xA6, 0xFF, 0xFF, 0x01, 0, 0],
    ];
    const RAW_REFUSED: [[u8; 8]; 13] = [
        [0xCB, 0x7A, 0xAE, 0x31, 0, 0, 0, 0],
        [0xCB, 0x50, 0xB9, 0xF8, 0, 0, 0, 0],
        [0xCB, 0x50, 0xB9, 0xF2, 0, 0, 0, 0],
        [0xCB, 0x50, 0xAE, 0x11, 0, 0, 0, 0],
        [0xCD, 0x50, 0xAE, 0x31, 0xE0, 0x03, 0, 0],
        [0xCC, 0x50, 0xB8, 0x0A, 0x01, 0, 0, 0],
        [0xCB, 0x50, 0xAF, 0x11, 0, 0, 0, 0],
        [0xCB, 0x50, 0xA3, 0x01, 0, 0, 0, 0],
        [0xCB, 0x51, 0xB9, 0xFB, 0, 0, 0, 0],
        [0xCB, 0x50, 0xB9, 0x01, 0, 0, 0, 0],
        [0x03, 0x22, 0xF1, 0x90, 0, 0, 0, 0],
        [0xCD, 0x50, 0xA6, 0xB8, 0x0A, 0x01, 0, 0],
        [0xCD, 0x50, 0xA6, 0xAF, 0x11, 0x01, 0, 0],
    ];

    /// Everything the framing lets a sanction name for one unit: its four blocks, the
    /// trouble codes, and every identifier whose first byte is not a service.
    fn everything_of(address: u8) -> UnitReads {
        UnitReads::of(address)
            .identifiers(0x0000..=0x9FFF)
            .identifiers(0xC000..=0xFFFF)
            .block(0xF0)
            .block(0xF5)
            .block(0xFB)
            .block(0xFC)
            .trouble_codes()
    }

    /// Reads of the framing to two units, with answers expected from one identifier.
    fn p1_sanction(protocol: RawProtocol) -> RawSanction {
        RawSanction::new(protocol)
            .reads(
                Framing::VolvoP1.request_id(),
                Framing::VolvoP1,
                &[everything_of(0x50), everything_of(0x7A)],
            )
            .unwrap()
            .answers_from(IdFilter::exactly(CanId::extended(0x0120_0021).unwrap()))
            .unwrap()
    }

    /// A receiver that asks to stop after some frames, or at some pause.
    struct Early {
        frames: Vec<RawFrame>,
        /// Ask to stop at this many frames; none means never at a frame.
        stop_after: usize,
        /// Ask to stop when this many pauses have passed.
        pauses_left: u64,
    }

    impl Receiver for Early {
        fn frame(&mut self, frame: RawFrame) -> Flow {
            self.frames.push(frame);
            if self.frames.len() == self.stop_after {
                Flow::Stop
            } else {
                Flow::Continue
            }
        }

        fn pause(&mut self) -> Flow {
            match self.pauses_left.checked_sub(1) {
                Some(left) => {
                    self.pauses_left = left;
                    Flow::Continue
                }
                None => Flow::Stop,
            }
        }
    }

    /// Checks the lines written during one call that listened, and what it returned.
    ///
    /// Written out here from `docs/driver.md`: the protocol is closed, a raw preset is
    /// selected, the monitoring mode is set to receive only, the hardware filter is
    /// opened, the filters are cleared and the pass filters added, and only then is the
    /// adapter told to monitor, once. A capture is returned only after the filters have
    /// been cleared again, the hardware filter reset and the protocol closed, and after
    /// an ISO 15765 protocol has been selected again. Nothing in the call is a request.
    fn check_listen(
        during: &[String],
        answered: &[Answered],
        filters: &[IdFilter],
        result: &Result<crate::Capture, Error>,
    ) {
        let sent: Vec<Sent> = during.iter().map(|line| classify(line)).collect();
        assert!(
            !sent.iter().any(|sent| matches!(sent, Sent::Request(..))),
            "a call that listens sent a request: {during:?}"
        );
        let monitors: Vec<usize> = (0..sent.len())
            .filter(|&at| matches!(sent[at], Sent::Monitor(_)))
            .collect();
        assert!(monitors.len() <= 1, "{during:?}");
        let Some(&at) = monitors.first() else {
            assert!(result.is_err(), "a capture without monitoring: {during:?}");
            return;
        };
        // The setup, whole and in order, directly before the monitoring line.
        let setup = &during[..at];
        let passes = setup
            .iter()
            .rev()
            .take_while(|line| line.starts_with("STFPA "))
            .count();
        assert_eq!(passes, filters.len(), "{during:?}");
        let fixed = &setup[..setup.len() - passes];
        assert!(fixed.len() >= 6, "{during:?}");
        let fixed = &fixed[fixed.len() - 6..];
        assert_eq!(fixed[0], "STPC", "{during:?}");
        assert_eq!(classify(&fixed[1]), Sent::RawProtocol, "{during:?}");
        assert_eq!(fixed[2], "STCMM 0", "{during:?}");
        assert!(fixed[3].starts_with("ATCM ") && fixed[4].starts_with("ATCF "));
        assert_eq!(fixed[5], "STFAC", "{during:?}");
        let Ok(capture) = result else {
            return;
        };
        // The device ran the monitoring line as a batch, and the capture holds what it
        // printed and nothing else.
        let monitored = &answered[at];
        assert!(monitored.batching && monitored.terminated, "{during:?}");
        assert_eq!(Some(capture.frames.len()), monitored.heard, "{during:?}");
        assert!(capture
            .frames
            .iter()
            .all(|frame| filters.iter().any(|filter| filter.accepts(frame.id))));
        let Sent::Monitor(count) = sent[at] else {
            unreachable!()
        };
        assert_eq!(
            capture.ended == Ended::FrameLimit,
            capture.frames.len() == usize::from(count)
        );
        // Everything was undone, each line confirmed by a device that had not restarted.
        // A resynchronisation may come first, and nowhere else.
        let resynchronised = during[at + 1..]
            .iter()
            .take_while(|line| *line == "ATI")
            .count();
        let leaving = &during[at + 1 + resynchronised..];
        assert!(
            leaving.len() == 4
                && leaving[..3] == ["STFAC", "ATCRA", "STPC"]
                && classify(&leaving[3]) == Sent::Protocol,
            "{during:?}"
        );
        assert!(answered[at + 1..]
            .iter()
            .all(|line| line.batching && line.terminated));
    }

    /// What to listen to, at random: any of the four presets, one to eight filters of
    /// every kind.
    fn random_listen(random: &mut Random) -> (Listen, Vec<IdFilter>) {
        let protocol = random.pick(&[
            RawProtocol::HsCan500Kbps11Bit,
            RawProtocol::HsCan500Kbps29Bit,
            RawProtocol::MsCan125Kbps11Bit,
            RawProtocol::MsCan125Kbps29Bit,
        ]);
        let bits = protocol.id_bits();
        let highest = match bits {
            IdBits::Eleven => 0x7FF,
            IdBits::TwentyNine => 0x1FFF_FFFF,
        };
        let filters: Vec<IdFilter> = (0..1 + random.below(8))
            .map(|_| {
                let raw = random.next() as u32 & highest;
                let id = |raw| match bits {
                    IdBits::Eleven => CanId::new(raw).unwrap(),
                    IdBits::TwentyNine => CanId::extended(raw).unwrap(),
                };
                match random.below(3) {
                    0 => IdFilter::exactly(id(raw)),
                    1 => {
                        let mask = random.next() as u32 & highest;
                        IdFilter::masked(id(raw & mask), mask).unwrap()
                    }
                    _ => IdFilter::everything(bits),
                }
            })
            .collect();
        (Listen::new(protocol, &filters).unwrap(), filters)
    }

    /// Drives an adapter through `steps` random public operations and checks every line it
    /// wrote. Returns how many request lines were written.
    fn session(seed: u64, oddity: u64, steps: usize) -> usize {
        session_outcome(seed, oddity, steps).requests
    }

    fn session_outcome(seed: u64, oddity: u64, steps: usize) -> Outcome {
        let mut long_answers = 0;
        let (mut captures, mut heard) = (0, 0);
        let (mut raw_sessions, mut raw_answers) = (0, 0);
        let device = Rc::new(RefCell::new(Device::new(seed, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        device.borrow_mut().oddity = oddity;
        let mut random = Random(seed ^ 0x9E37_79B9_7F4A_7C15);
        let protocols = [
            Protocol::HsCan500Kbps,
            Protocol::HsCan250Kbps,
            Protocol::MsCan125Kbps,
            Protocol::HsCan500Kbps29Bit,
            Protocol::HsCan250Kbps29Bit,
        ];
        let _ = adapter.set_protocol(Protocol::HsCan500Kbps);
        // Mostly targets as long as the protocol last asked for, sometimes the other kind,
        // which the driver has to refuse.
        let mut bits = IdBits::Eleven;
        let other = |bits| match bits {
            IdBits::Eleven => IdBits::TwentyNine,
            IdBits::TwentyNine => IdBits::Eleven,
        };
        let mut targets = [
            random_target(&mut random, bits),
            random_target(&mut random, bits),
        ];
        let mut restarted = false;
        // The requests that an answer showed to have been understood: the line each was
        // written on, and whether it was longer than one frame.
        let mut understood: Vec<(usize, bool)> = Vec::new();
        let (mut refused_unproven, mut needed_the_proof) = (0, 0);
        // Whether a call has failed after writing to the adapter since the last request.
        let mut failed_since_request = false;
        let mut idle_restarts = 0;

        for _ in 0..steps {
            // Now and then the device restarts without a word while nothing is going on,
            // which is when a supply dip or a wake from sleep would find it.
            if oddity > 0 && random.below(oddity) == 0 {
                device.borrow_mut().restart();
                idle_restarts += 1;
            }
            let before = device.borrow().written.len();
            let step = random.below(16);
            if step == 6 {
                let length = if random.below(8) == 0 {
                    other(bits)
                } else {
                    bits
                };
                targets[random.below(2) as usize] = random_target(&mut random, length);
                continue;
            }
            if restarted && step > 6 {
                restarted = adapter.reinitialise().is_err();
                if !restarted {
                    let _ = adapter.set_protocol(Protocol::HsCan500Kbps);
                    bits = IdBits::Eleven;
                }
                continue;
            }
            let result = match step {
                0 => adapter.identity().map(|_| ()),
                1 => adapter.voltage().map(|_| ()),
                2 => adapter.protocol_description().map(|_| ()),
                3 => {
                    let protocol = random.pick(&protocols);
                    bits = protocol.id_bits();
                    for target in &mut targets {
                        *target = random_target(&mut random, bits);
                    }
                    adapter.set_protocol(protocol)
                }
                4 => adapter.set_response_timeout(random.next() as u16),
                5 => adapter.close_protocol(),
                7 => adapter.set_adaptive_timing(random.below(2) == 0),
                14 => {
                    let protocol = random.pick(&[
                        RawProtocol::HsCan500Kbps29Bit,
                        RawProtocol::MsCan125Kbps29Bit,
                    ]);
                    let limit = Duration::from_secs(1 + random.below(600));
                    let result = match adapter.raw_session(p1_sanction(protocol), limit) {
                        Err(error) => Err(error),
                        Ok(mut session) => {
                            raw_sessions += 1;
                            for _ in 0..random.below(5) {
                                let id = Framing::VolvoP1.request_id();
                                if random.below(4) == 0 {
                                    let refused = random.pick(&RAW_REFUSED);
                                    assert!(matches!(
                                        session.exchange(id, &refused),
                                        Err(Error::RequestRefused(_)) | Err(Error::AdapterReset)
                                    ));
                                } else if let Ok(frames) =
                                    session.exchange(id, &random.pick(&RAW_READS))
                                {
                                    assert!(frames
                                        .iter()
                                        .all(|frame| frame.id.raw() == 0x0120_0021));
                                    raw_answers += frames.len();
                                }
                            }
                            if random.below(5) == 0 {
                                // Dropped without being closed: the driver refuses
                                // everything from here on.
                                drop(session);
                                Err(Error::AdapterReset)
                            } else {
                                session.close()
                            }
                        }
                    };
                    let device = device.borrow();
                    assert!(!device.monitoring, "the device was left monitoring");
                    let all = commands(&lines(&device.written));
                    check_raw_frames_are_sent_inside_a_session(&all);
                    // A raw frame that reached a device on its defaults was refused by
                    // it and never run.
                    assert_eq!(all.len(), device.answered.len());
                    let first = lines(&device.written[..before]).len();
                    for (line, answered) in all.iter().zip(&device.answered).skip(first) {
                        if matches!(classify(line), Sent::RawFrame(..)) {
                            assert!(answered.batching || !answered.ran_a_request);
                        }
                    }
                    // After a session that wrote anything, the next request sets its
                    // target up afresh.
                    if device.written.len() > before {
                        failed_since_request = true;
                    }
                    result
                }
                15 => {
                    let (listen, filters) = random_listen(&mut random);
                    let frames = random.pick(&[1, 2, 3, 100, 32_767]);
                    let time = Duration::from_millis(100 + random.below(300));
                    let limits = ListenLimits::new(frames, time).unwrap();
                    let stops = device.borrow().stopped;
                    // Half the listens hand their frames over and are ended by the caller
                    // at a random moment, which writes nothing a listen to its limits
                    // does not.
                    let result = match random.below(2) {
                        0 => adapter.listen(&listen, limits),
                        _ => {
                            let mut early = Early {
                                frames: Vec::new(),
                                stop_after: random.below(4) as usize,
                                pauses_left: random.below(6),
                            };
                            match adapter.listen_with(&listen, limits, &mut early) {
                                Ok(ended) => Ok(Capture {
                                    frames: early.frames,
                                    ended,
                                }),
                                Err(unconfirmed) => Err(unconfirmed.error),
                            }
                        }
                    };
                    let device = device.borrow();
                    let all = commands(&lines(&device.written));
                    let first = lines(&device.written[..before]).len();
                    assert_eq!(all.len(), device.answered.len());
                    check_listen(&all[first..], &device.answered[first..], &filters, &result);
                    // The device was stopped at most once, and is never left monitoring.
                    assert!(device.stopped - stops <= 1);
                    assert!(!device.monitoring, "the device was left monitoring");
                    if let Ok(capture) = &result {
                        captures += 1;
                        heard += capture.frames.len();
                    }
                    result.map(|_| ())
                }
                _ => {
                    let target = targets[random.below(2) as usize];
                    let request = random_request(&mut random);
                    let result = adapter.can_request(&target, &request);
                    let device = device.borrow();
                    // Every line so far has the shape it must have, the terminator included.
                    let all = commands(&lines(&device.written));
                    let during = &all[lines(&device.written[..before]).len()..];
                    let requests: Vec<usize> = (all.len() - during.len()..all.len())
                        .filter(|&at| matches!(classify(&all[at]), Sent::Request(..)))
                        .collect();
                    assert!(requests.len() <= 1, "one call sent {requests:?}");
                    if request.bytes().len() > 7
                        && !matches!(target.responders(), Responders::One(_))
                    {
                        // A first frame is never sent to the functional address.
                        assert!(
                            matches!(
                                result,
                                Err(Error::RequestRefused(_)) | Err(Error::AdapterReset)
                            ),
                            "{result:?}"
                        );
                        assert!(during.is_empty(), "{during:?}");
                    }
                    let is_long = request.bytes().len() > 7;
                    if let Some(&at) = requests.first() {
                        // A request that could be another one without its control bytes
                        // is written only after an answer to a request of its kind,
                        // with no reset and no preset selected in between.
                        let forgotten = all[..at]
                            .iter()
                            .rposition(|line| line == "ATWS" || line.starts_with("STP "))
                            .unwrap();
                        if !does_nothing_unframed(request.bytes()) {
                            needed_the_proof += 1;
                            assert!(
                                understood
                                    .iter()
                                    .any(|(line, long)| *line > forgotten && *long == is_long),
                                "`{}` was written with the framing unproven",
                                all[at]
                            );
                        }
                        if let Ok(messages) = &result {
                            if messages.iter().any(|message| {
                                shows_the_request_was_understood(request.bytes(), &message.data)
                            }) {
                                understood.push((at, is_long));
                            }
                        }
                    }
                    if matches!(result, Err(Error::FramingUnproven(_))) {
                        refused_unproven += 1;
                        assert!(during.is_empty(), "{during:?}");
                        assert!(!does_nothing_unframed(request.bytes()));
                    }
                    if let Some(&at) = requests.first() {
                        check_request_was_aimed(&all, &target, &request);
                        assert!(
                            !failed_since_request || ends_in_a_full_setup_and_the_request(during),
                            "a request after a failed call went out without a full setup: \
                             {during:?}"
                        );
                        failed_since_request = false;
                        assert_eq!(all.len(), device.answered.len());
                        let answered = &device.answered[at];
                        if !answered.batching {
                            // The request line reached a device that had restarted. The
                            // device refused it, and the driver saw the restart in its echo.
                            assert!(answered.echoed && !answered.ran_a_request);
                            assert!(
                                matches!(result, Err(Error::AdapterReset)),
                                "`{}` reached a restarted adapter: {result:?}",
                                all[at]
                            );
                        }
                        // A reply that does not end with the `OK` of the terminator never
                        // counts as an answer.
                        assert!(
                            answered.terminated || result.is_err(),
                            "`{}` was not answered with the terminator's OK: {result:?}",
                            all[at]
                        );
                    }
                    if let Ok(messages) = &result {
                        let long = [0x62, 0xF1, 0x90, 0x01, 0xAB, 0x0C, 4, 5, 6, 7];
                        long_answers += messages.iter().filter(|m| m.data == long).count();
                    }
                    result.map(|_| ())
                }
            };
            if restarted {
                assert!(
                    matches!(
                        result,
                        Err(Error::AdapterReset) | Err(Error::InvalidCommand(_))
                    ),
                    "after a restart: {result:?}"
                );
                assert_eq!(
                    device.borrow().written.len(),
                    before,
                    "nothing is written to a restarted adapter"
                );
            }
            if matches!(result, Err(Error::AdapterReset)) {
                restarted = true;
            }
            if result.is_err() && device.borrow().written.len() > before {
                failed_since_request = true;
            }
        }

        let device = device.borrow();
        check_every_end_of_every_line(&device.written);
        let all = commands(&lines(&device.written));
        assert_eq!(all.len(), device.answered.len());
        // The device ran a request only as part of a batch: never on its defaults, where
        // it would have gone out on the functional address.
        assert!(device
            .answered
            .iter()
            .all(|answered| answered.batching || !answered.ran_a_request));
        check_raw_frames_are_sent_inside_a_session(&all);
        let sent: Vec<Sent> = all.iter().map(|line| classify(line)).collect();
        let is_request = |at: &usize| matches!(sent[*at], Sent::Request(..));
        // On its defaults the device echoes, and has batched commands off. The lines of an
        // initialisation up to `STBC 1` find it like that by design.
        let on_defaults = |at: &usize| {
            !device.answered[*at].batching
                && !["ATI", "ATWS", "STBC 1"].contains(&all[*at].as_str())
        };
        Outcome {
            refused_unproven,
            needed_the_proof,
            proofs: understood.len(),
            requests: (0..all.len()).filter(is_request).count(),
            long_answers,
            long_requests: sent
                .iter()
                .filter(|sent| matches!(sent, Sent::Request(_, bytes) if bytes.len() > 7))
                .count(),
            requests_on_defaults: (0..all.len())
                .filter(is_request)
                .filter(on_defaults)
                .count(),
            lines_on_defaults: (0..all.len()).filter(on_defaults).count(),
            silent_restarts: idle_restarts
                + device
                    .answered
                    .iter()
                    .filter(|answered| answered.then_restarted_silently)
                    .count(),
            captures,
            heard,
            raw_sessions,
            raw_frames: sent
                .iter()
                .filter(|sent| matches!(sent, Sent::RawFrame(..)))
                .count(),
            raw_answers,
        }
    }

    #[test]
    fn every_line_written_in_a_well_behaved_session_is_a_known_command_or_a_read_request() {
        // Eight sessions, summed, so that each count stands well clear of its
        // threshold rather than resting on one seed.
        let mut outcome = Outcome::default();
        for seed in 1..=8 {
            let one = session_outcome(0x0BD0_0000 + seed, 0, 250);
            assert_eq!(one.lines_on_defaults, 0, "seed {seed}");
            outcome.requests += one.requests;
            outcome.refused_unproven += one.refused_unproven;
            outcome.proofs += one.proofs;
            outcome.needed_the_proof += one.needed_the_proof;
            outcome.long_requests += one.long_requests;
            outcome.long_answers += one.long_answers;
            outcome.captures += one.captures;
            outcome.heard += one.heard;
            outcome.raw_sessions += one.raw_sessions;
            outcome.raw_frames += one.raw_frames;
            outcome.raw_answers += one.raw_answers;
        }
        // Each threshold is about half of what the eight sessions give, so that no
        // count rests on a seed: 416 requests, 179 refused, 134 proofs, 46 that needed
        // the proof, 63 long requests, 137 long answers, 141 captures, 187 frames
        // heard, 101 raw sessions, 178 raw frames and 163 raw answers.
        assert!(outcome.requests > 200, "only {} requests", outcome.requests);
        // The framing rule was met from both sides: requests refused for want of the
        // proof, answers that gave it, and requests that went out on the strength of it.
        assert!(
            outcome.refused_unproven > 90,
            "{}",
            outcome.refused_unproven
        );
        assert!(outcome.proofs > 65, "{}", outcome.proofs);
        assert!(
            outcome.needed_the_proof > 23,
            "{}",
            outcome.needed_the_proof
        );
        assert!(
            outcome.long_requests > 30,
            "only {} requests were longer than one frame",
            outcome.long_requests
        );
        // The device's answers are read: its two-frame answer comes back whole.
        assert!(
            outcome.long_answers > 65,
            "only {} long answers were reassembled",
            outcome.long_answers
        );
        // The sessions listened as well, and heard what the device printed.
        assert!(outcome.captures > 70, "only {} captures", outcome.captures);
        assert!(outcome.heard > 90, "only {} frames", outcome.heard);
        // And they entered raw sessions, sent reads in them and read the answers.
        assert!(
            outcome.raw_sessions > 50,
            "{} raw sessions",
            outcome.raw_sessions
        );
        assert!(outcome.raw_frames > 90, "{} raw frames", outcome.raw_frames);
        assert!(
            outcome.raw_answers > 80,
            "{} raw answers",
            outcome.raw_answers
        );
    }

    #[test]
    fn the_same_holds_when_the_adapter_answers_oddly_and_restarts() {
        let mut requests = 0;
        for seed in [0x0BD0_0002, 0x0BD0_0003, 0x0BD0_0004] {
            requests += session(seed, 40, 40);
        }
        assert!(requests > 10, "only {requests} requests were sent");
    }

    #[test]
    fn the_same_holds_over_many_sessions_with_occasional_odd_answers() {
        // Many sessions, so that the rarer sequences turn up: among them a setting that
        // is answered oddly between two requests to the same target, which the check for
        // a full setup after a failed call is there for.
        let mut requests = 0;
        for seed in 0..60 {
            requests += session(0x0BD0_1000 + seed, 25, 150);
        }
        assert!(requests > 800, "only {requests} requests were sent");
    }

    #[test]
    fn a_line_that_reaches_a_restarted_adapter_is_refused_by_it_whatever_the_line() {
        // The device restarts without a word again and again: right after it has answered
        // a line, and between two calls. Each session checks for itself that no request
        // was run by a device on its defaults and that every request that reached one
        // ended in `AdapterReset`. Here: that this happened often enough to mean
        // something.
        let mut total = Outcome::default();
        for seed in 0..120 {
            let outcome = session_outcome(0x0BD0_2000 + seed, 12, 150);
            total.requests += outcome.requests;
            total.silent_restarts += outcome.silent_restarts;
            total.requests_on_defaults += outcome.requests_on_defaults;
            total.lines_on_defaults += outcome.lines_on_defaults;
            total.raw_sessions += outcome.raw_sessions;
            total.raw_frames += outcome.raw_frames;
        }
        assert!(
            total.raw_sessions > 100,
            "{} raw sessions",
            total.raw_sessions
        );
        assert!(total.raw_frames > 100, "{} raw frames", total.raw_frames);
        assert!(total.requests > 300, "{} requests", total.requests);
        assert!(
            total.silent_restarts > 300,
            "{} silent restarts",
            total.silent_restarts
        );
        assert!(
            total.requests_on_defaults > 30,
            "{} requests reached a restarted adapter",
            total.requests_on_defaults
        );
        assert!(
            total.lines_on_defaults > 300,
            "{} lines reached a restarted adapter",
            total.lines_on_defaults
        );
    }

    #[test]
    fn a_reply_that_never_ends_is_cut_off_at_the_size_limit_not_the_timeout() {
        let device = Rc::new(RefCell::new(Device::new(1, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        device.borrow_mut().flood_on = Some("ATRV");
        match adapter.voltage() {
            Err(Error::UnexpectedReply { reply, .. }) => {
                assert!(reply.reveal().contains("without a prompt"), "{reply}")
            }
            other => panic!("expected the reply to be refused for its size, got {other:?}"),
        }
    }

    /// Everything the public interface can make the driver write, gone through in a fixed
    /// order: an initialisation, every query, every protocol, every kind of target, every
    /// setting, requests of every read-only service and every length, listening on every
    /// raw preset with every kind of filter, raw sessions with every read of the framing
    /// (and, in a build for the bench, with whole-frame patterns on every raw preset),
    /// one of them dropped, and a second initialisation. Returns what was written.
    fn tour() -> Vec<u8> {
        let device = Rc::new(RefCell::new(Device::new(7, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        adapter.identity().unwrap();
        adapter.voltage().unwrap();
        adapter.protocol_description().unwrap();
        let short = |raw| CanId::new(raw).unwrap();
        let long = |raw| CanId::extended(raw).unwrap();
        let unit = |address: u32| {
            CanTarget::physical(
                long(0x18DA_00F1 | address << 8),
                long(0x18DA_F100 | address),
            )
            .unwrap()
        };
        let targets_11bit = [
            CanTarget::obd_functional(),
            CanTarget::physical(short(0x7E0), short(0x7E8)).unwrap(),
            CanTarget::physical(short(0x7E7), short(0x7EF)).unwrap(),
            CanTarget::physical(short(0x744), short(0x7AE)).unwrap(),
            CanTarget::physical(short(0x700), short(0x7FF)).unwrap(),
            CanTarget::physical(short(0x7FF), short(0x700)).unwrap(),
            CanTarget::physical(short(0x7BC), short(0x7C1)).unwrap(),
        ];
        let targets_29bit = [
            CanTarget::obd_functional_29bit(),
            unit(0x10),
            unit(0x00),
            unit(0xBC),
            unit(0xFD),
            unit(0x99),
        ];
        // The bytes after the service: every pair of hex digits a line could end in.
        let endings: [&[u8]; 9] = [
            &[],
            &[0x00],
            &[0x04],
            &[0x11, 0x01],
            &[0xBC],
            &[0xC1],
            &[0xFF, 0xFF, 0xFF],
            &[0x10, 0x03, 0x27, 0x01, 0x2E],
            &[0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87],
        ];
        let several = |count: usize| {
            let mut bytes = vec![0x22];
            for index in 0..count {
                bytes.extend([0x11, index as u8 + 1]);
            }
            ReadRequest::new(&bytes).unwrap()
        };
        for (protocol, targets) in [
            (Protocol::HsCan500Kbps, &targets_11bit[..]),
            (Protocol::HsCan250Kbps, &targets_11bit[..2]),
            (Protocol::MsCan125Kbps, &targets_11bit[..2]),
            (Protocol::HsCan500Kbps29Bit, &targets_29bit[..]),
            (Protocol::HsCan250Kbps29Bit, &targets_29bit[..2]),
        ] {
            adapter.set_protocol(protocol).unwrap();
            adapter.protocol_description().unwrap();
            // Selecting a protocol forgets the framing proof, and the tour sends
            // requests the driver refuses without it. The device answers one request
            // in three with a negative response that names the service, which proves.
            let proving = ReadRequest::new(&[0x01, 0x00]).unwrap();
            let proving_long =
                ReadRequest::new(&[0x22, 0xF1, 0x90, 0xF1, 0x8C, 0xF1, 0x87, 0xF1, 0x89]).unwrap();
            for request in [&proving, &proving_long] {
                assert!(request.inert_if_unframed());
                while !adapter.framing_proven_for(request) {
                    let _ = adapter.can_request(&targets[1], request);
                }
            }
            for target in targets {
                for service in READ_ONLY {
                    for ending in endings {
                        let bytes = [&[service][..], ending].concat();
                        let request = ReadRequest::new(&bytes).unwrap();
                        adapter.can_request(target, &request).unwrap();
                    }
                }
                if matches!(target.responders(), Responders::One(_)) {
                    for count in [4, 5, 17, 32] {
                        // The device answers such a request with `NO DATA` or with data for
                        // another request. Only what was written matters here.
                        let _ = adapter.can_request(target, &several(count));
                    }
                }
            }
            for timeout in [1, 9, 20, 102, 1000, 5100, 65_535] {
                adapter.set_response_timeout(timeout).unwrap();
            }
            adapter.set_adaptive_timing(false).unwrap();
            adapter.set_adaptive_timing(true).unwrap();
            adapter.close_protocol().unwrap();
        }
        // Listening: every preset, after protocols of both identifier lengths, every
        // kind of filter, one filter and eight, and the smallest and the largest count.
        let exactly = |bits, raw| match bits {
            IdBits::Eleven => short(raw & 0x7FF),
            IdBits::TwentyNine => long(raw),
        };
        for selected in [
            Protocol::HsCan500Kbps,
            Protocol::MsCan125Kbps,
            Protocol::HsCan250Kbps29Bit,
        ] {
            adapter.set_protocol(selected).unwrap();
            for raw in [
                RawProtocol::HsCan500Kbps11Bit,
                RawProtocol::HsCan500Kbps29Bit,
                RawProtocol::MsCan125Kbps11Bit,
                RawProtocol::MsCan125Kbps29Bit,
            ] {
                let bits = raw.id_bits();
                let one = [IdFilter::exactly(exactly(bits, 0x0120_0021))];
                let eight: Vec<IdFilter> = [
                    0x0000_0000,
                    0x1FFF_FFFF,
                    0x0000_00BC,
                    0x0000_00C1,
                    0x1100_0104,
                    0x0022_1101,
                    0x18DA_F110,
                    0x18DB_33F1,
                ]
                .iter()
                .map(|value| IdFilter::exactly(exactly(bits, *value)))
                .collect();
                let masked = [
                    IdFilter::masked(exactly(bits, 0x0000_0700), 0x700).unwrap(),
                    IdFilter::everything(bits),
                ];
                for filters in [&one[..], &eight[..], &masked[..]] {
                    let listen = Listen::new(raw, filters).unwrap();
                    for frames in [1, 100, 32_767] {
                        let limits = ListenLimits::new(frames, Duration::from_millis(100));
                        // The device prints frames from the last filter, which the masked
                        // pair does not always let through. Only what was written matters.
                        let _ = adapter.listen(&listen, limits.unwrap());
                    }
                }
            }
        }
        // Raw sessions: both presets of the framing, after protocols of both identifier
        // lengths and with adaptive timing on and off before, every read on the list.
        // The device hears nothing now and then, which refuses the session.
        for (selected, adaptive) in [
            (Protocol::HsCan500Kbps, true),
            (Protocol::HsCan250Kbps29Bit, false),
        ] {
            adapter.set_protocol(selected).unwrap();
            adapter.set_adaptive_timing(adaptive).unwrap();
            for raw in [
                RawProtocol::HsCan500Kbps29Bit,
                RawProtocol::MsCan125Kbps29Bit,
            ] {
                let mut session = loop {
                    match adapter.raw_session(p1_sanction(raw), Duration::from_secs(600)) {
                        Ok(session) => break session,
                        Err(Error::RequestRefused(_)) => {}
                        Err(other) => panic!("{other:?}"),
                    }
                };
                for read in RAW_READS {
                    // The device answers from the identifier the sanction expects.
                    session
                        .exchange(Framing::VolvoP1.request_id(), &read)
                        .unwrap();
                }
                for refused in RAW_REFUSED {
                    assert!(matches!(
                        session.exchange(Framing::VolvoP1.request_id(), &refused),
                        Err(Error::RequestRefused(_))
                    ));
                }
                session.close().unwrap();
            }
        }
        #[cfg(feature = "bench")]
        for raw in [
            RawProtocol::HsCan500Kbps11Bit,
            RawProtocol::HsCan500Kbps29Bit,
            RawProtocol::MsCan125Kbps11Bit,
            RawProtocol::MsCan125Kbps29Bit,
        ] {
            let bits = raw.id_bits();
            let (header, answers) = match bits {
                IdBits::Eleven => (short(0x7A0), short(0x7A8)),
                IdBits::TwentyNine => (long(0x18DA_10F1), long(0x18DA_F110)),
            };
            let frames: Vec<&[u8]> = BENCH_FRAMES
                .iter()
                .filter(|(id, _)| identifier(id) == header)
                .map(|(_, frame)| *frame)
                .collect();
            let sanction = RawSanction::new(raw)
                .unclassified(header, &frames)
                .unwrap()
                .answers_from(IdFilter::exactly(answers))
                .unwrap()
                .on_a_quiet_bus();
            let mut session = adapter
                .raw_session(sanction, Duration::from_secs(1))
                .unwrap();
            for frame in frames {
                session.exchange(header, frame).unwrap();
            }
            session.close().unwrap();
        }
        // A session that is dropped: the one line that closes the protocol.
        let dropped = loop {
            match adapter.raw_session(
                p1_sanction(RawProtocol::HsCan500Kbps29Bit),
                Duration::from_secs(1),
            ) {
                Ok(session) => break session,
                Err(Error::RequestRefused(_)) => {}
                Err(other) => panic!("{other:?}"),
            }
        };
        drop(dropped);
        adapter.reinitialise().unwrap();
        adapter.voltage().unwrap();
        let written = device.borrow().written.clone();
        written
    }

    #[test]
    fn no_end_of_any_line_the_driver_can_write_is_a_request_or_a_command_but_the_no_op() {
        let written = tour();
        let all = lines(&written);
        // The tour reached every kind of line there is.
        let kinds: std::collections::BTreeSet<String> = commands(&all)
            .iter()
            .map(|command| match classify(command) {
                Sent::Request(_, bytes) if bytes.len() > 7 => "a long request".to_owned(),
                Sent::Request(..) => "a request".to_owned(),
                Sent::Fixed => command.clone(),
                other => format!("{other:?}").split('(').next().unwrap().to_owned(),
            })
            .collect();
        let expected = [
            "ATAT0",
            "ATAT1",
            "ATCAF1",
            "ATCFC1",
            "ATCRA",
            "ATD1",
            "ATE0",
            "ATH1",
            "ATI",
            "ATL0",
            "ATRV",
            "ATS0",
            "ATWS",
            "Filter",
            "HardwareFilter",
            "Header",
            "Monitor",
            "Pair",
            "PassFilter",
            "Protocol",
            "RawFrame",
            "RawHeader",
            "RawProtocol",
            "STBC 1",
            "STCAF 0",
            "STCFCPC",
            "STCMM 0",
            "STDI",
            "STFAC",
            "STI",
            "STIX",
            "STPC",
            "STPRS",
            "STSLCS",
            "STSN",
            "Timeout",
            "a long request",
            "a request",
        ];
        assert_eq!(
            kinds.iter().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
        assert!(all.len() > 3000, "{} lines", all.len());
        // Lines that end in the digits that would do most harm as a line of their own.
        for ending in ["d:0104|ATSS", "d:221101|ATSS", "d:19100327012E|ATSS"] {
            assert!(all.iter().any(|line| line.ends_with(ending)), "{ending}");
        }
        // Every line of listening, with each preset, both lengths of filter and the
        // longest count.
        for line in [
            "STP 31|ATSS",
            "STP 32|ATSS",
            "STP 51|ATSS",
            "STP 52|ATSS",
            "ATCM 000|ATSS",
            "ATCF 00000000|ATSS",
            "STFPA 0BC, 7FF|ATSS",
            "STFPA 000000C1, 1FFFFFFF|ATSS",
            "STFPA 00221101, 1FFFFFFF|ATSS",
            "STFPA 00000000, 00000000|ATSS",
            "STM 1|ATSS",
            "STM 32767|ATSS",
        ] {
            assert!(all.iter().any(|written| written == line), "{line}");
        }
        // Every line of a raw session: the filter that passes everything, the bit rate
        // check, the header, a read of each service, and the lines of leaving.
        for line in [
            "STFPA 00000000, 00000000|ATSS",
            "STM 3|ATSS",
            "STFPA 01200021, 1FFFFFFF|ATSS",
            "ATSH 000FFFFE|ATSS",
            "ATAT0|ATSS",
            "STPX h:000FFFFE, d:CB50B9FB00000000, t:200|ATSS",
            "STPX h:000FFFFE, d:CB50AE1B00000000, t:200|ATSS",
            "STPX h:000FFFFE, d:CD50A60104010000, t:200|ATSS",
            "STPX h:000FFFFE, d:CD7AA61101010000, t:200|ATSS",
            "ATAT1|ATSS",
            "ATCRA|ATSS",
        ] {
            assert!(all.iter().any(|written| written == line), "{line}");
        }
        #[cfg(feature = "bench")]
        for line in [
            "STPX h:7A0, d:3E, t:200|ATSS",
            "STPX h:7A0, d:0104, t:200|ATSS",
            "STPX h:18DA10F1, d:1101BCC1000000FF, t:200|ATSS",
            "STPX h:18DA10F1, d:00, t:200|ATSS",
        ] {
            assert!(all.iter().any(|written| written == line), "{line}");
        }
        // A dropped session writes the line that closes the protocol and then nothing
        // until the initialisation that follows.
        assert!(written
            .windows(21)
            .any(|bytes| bytes == b"ATAT0|ATSS\rSTPC|ATSS\r"));
        check_raw_frames_are_sent_inside_a_session(&commands(&all));
        // The character that stops a monitoring adapter is a space, alone, and nothing
        // else that is not a line was written.
        assert!(written.windows(13).any(|bytes| bytes == b"|ATSS\r STFAC|"));
        check_every_end_of_every_line(&written);
        // The same, for the resynchronisation that follows unprompted input.
        let device = Rc::new(RefCell::new(Device::new(7, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        device.borrow_mut().print("STRAY\r\r>");
        adapter.voltage().unwrap();
        let written = device.borrow().written.clone();
        assert!(lines(&written).ends_with(&["ATI|ATSS".to_owned(), "ATRV|ATSS".to_owned()]));
        check_every_end_of_every_line(&written);
    }

    #[test]
    fn the_model_of_a_restarted_adapter_says_what_the_real_one_did() {
        // Each of these was sent to a real adapter on its defaults, with no bus attached:
        // a line that was transmitted ended in `CAN ERROR`, a refused one in `?`.
        for refused in [
            "",
            "S",
            "SS",
            "TSS",
            "90|ATSS",
            "F8|ATSS",
            "100|ATSS",
            ", 7F8|ATSS",
            "h:7DF, d:0100|ATSS",
            "0",
            "0100,",
            "0100:",
            "0100|",
            "D:0100",
            "7E8,7FF",
            "ATSS|ATSS",
            "STPX h:7DF, d:0100|ATSS",
            "|ATSS",
        ] {
            assert_eq!(on_defaults(refused), OnDefaults::Refuses, "{refused:?}");
        }
        assert_eq!(
            on_defaults("01001"),
            OnDefaults::Transmits(vec![0x01, 0x00])
        );
        assert_eq!(on_defaults("0100"), OnDefaults::Transmits(vec![0x01, 0x00]));
        assert_eq!(on_defaults("C 1"), OnDefaults::Transmits(vec![0xC1]));
        assert_eq!(on_defaults("ATSS"), OnDefaults::Runs("ATSS".into()));
        assert_eq!(on_defaults("STBC"), OnDefaults::Runs("STBC".into()));
    }

    #[test]
    fn the_check_of_line_ends_fails_for_lines_without_the_terminator() {
        let fails = |written: &str| {
            let written = written.as_bytes().to_vec();
            std::panic::catch_unwind(move || check_every_end_of_every_line(&written)).is_err()
        };
        let start = " ATI\rATWS\rSTBC 1\r";
        assert!(!fails(start));
        assert!(!fails(&format!(
            "{start}ATE0|ATSS\rSTPX h:7E0, d:0104|ATSS\r ATI|ATSS\r"
        )));
        for bad in [
            // A request, a setting and a query as they were written without the terminator.
            "0104\r",
            "STPX h:7E0, d:0104\r",
            "ATSH 704\r",
            "ATE0\r",
            "ATRV\r",
            // A resynchronisation without it, in the middle of a session.
            "ATRV|ATSS\rATI\rATRV|ATSS\r",
            // The terminator somewhere other than the end, and something after it.
            "ATSS|ATRV\r",
            "ATRV|ATSS|0100\r",
            "ATRV|ATSS \r",
            // Two commands before the terminator.
            "ATSH 7E0|0100|ATSS\r",
            // A line of an initialisation, with the terminator or out of its place.
            "ATWS|ATSS\r",
            "STBC 1|ATSS\r",
            "ATWS\r",
            "STBC 1\r",
            "ATI\rSTBC 1\r",
        ] {
            assert!(fails(&format!("{start}{bad}")), "{bad:?} passed");
        }
        // Nothing with the terminator before batched commands are on.
        assert!(fails(" ATI\rATWS\rATE0|ATSS\r"));
        assert!(fails("ATRV|ATSS\r"));
        assert!(fails(" ATI\rATE0|ATSS\r"));
    }

    #[test]
    fn the_checker_itself_refuses_what_must_never_be_sent() {
        for bad in [
            // A request as a line of hex digits, whatever the service.
            "22F190",
            "0100",
            "3E00",
            "2EF19000",
            "1003",
            // Services that write, in a message. The third is the line of a write,
            // which only the gate of the write module composes.
            "STPX h:7E0, d:2EF19000",
            "STPX h:7E0, d:1003",
            "STPX h:7E0, d:14FFFFFF",
            "STPX h:7E0, d:14FFFFFF, t:5100",
            "STPX h:7E0, d:3101FF00",
            "STPX h:7E0, d:2701",
            "STPX h:7DF, d:0400",
            "STPX h:7E0, d:22F19",
            "STPX h:7E0, d:22f190",
            "STPX h:7E0, d:2200112233445566",
            // A long request to the functional addresses, with a writing service, of eight
            // bytes, with half an identifier, with too many identifiers, without its
            // identifier, and with parameters the driver never gives.
            "STPX h:7DF, d:22F100F101F102F103",
            "STPX h:18DB33F1, d:22F100F101F102F103",
            "STPX h:6F1, d:22F100F101F102F103",
            "STPX h:6F1, d:0100",
            "STPX h:18DAF110, d:0100",
            "STPX h:7E0, d:2EF100F101F102F103",
            "STPX h:7E0, d:19F100F101F102F103",
            "STPX h:7E0, d:22F100F101F102F1",
            "STPX h:7E0, d:22F100F101F102F103F1",
            "STPX h:7E0, d:22F100F101F102F10",
            "STPX h:7E0, d:22f100f101f102f103",
            "STPX d:22F100F101F102F103",
            "STPX d:22F100F101F102F103, h:7E0",
            "STPX d:0100",
            "STPX h:7E0, l:9",
            "STPX h:7E0, d:22F100F101F102F103, t:50",
            // Raw frames: a response window other than the one the driver writes, an
            // identifier that is not the framing's, a frame that is not a read of the
            // framing, a frame of another length, and more parameters.
            "STPX h:000FFFFE, d:CB50B9FB00000000, t:50",
            "STPX h:000FFFFE, d:CB50B9FB00000000, t:0",
            "STPX h:000FFFFE, d:CB50B9FB00000000, r:0",
            "STPX h:000FFFFE, d:CB50B9FB00000000, t:200, r:0",
            "STPX h:000FFFFE, d:CB50B9FB00000000",
            "STPX h:000FFFFF, d:CB50B9FB00000000, t:200",
            "STPX h:7E0, d:CB50B9FB00000000, t:200",
            "STPX h:7DF, d:0104, t:200",
            "STPX h:000FFFFE, d:CC50B80A01000000, t:200",
            "STPX h:000FFFFE, d:CB50AF1100000000, t:200",
            "STPX h:000FFFFE, d:CB50A30100000000, t:200",
            "STPX h:000FFFFE, d:CB50B90100000000, t:200",
            "STPX h:000FFFFE, d:CB50B9FB, t:200",
            "STPX h:000FFFFE, d:CB50B9FB0000000000, t:200",
            "STPX h:000FFFFE, d:CB50B9FB00000001, t:200",
            "STPX h:000FFFFE, d:0322F19000000000, t:200",
            "STPX h:000FFFFE, d:CD50A6B80A010000, t:200",
            "STPX h:000FFFFE, d:CD50A6A000010000, t:200",
            "STPX h:000FFFFE, d:CD50A6BFFF010000, t:200",
            "STPX h:000FFFFE, d:cb50b9fb00000000, t:200",
            "STM 3 ",
            "ATSH 000FFFFF",
            "ATSH 00FFFFE",
            "ATAT2",
            "STPX h:7E0, d:0100, r:1",
            "STPX h:7E0,d:22F100F101F102F103",
            "STPX",
            "STCSEGT 1",
            "STBC 0",
            "STBCOF 1",
            "ATSP0",
            "ATZ",
            "ATMA",
            "STP 61",
            "STP 62",
            "STP 3",
            // Monitoring without a count, with one out of range, in another mode, with
            // the filters replaced, and anything that opens the bus or transmits on it.
            "STM",
            "STM 0",
            "STM 32768",
            "STM 01",
            "STMA",
            "STMA 5",
            "ATMA",
            "STCMM 1",
            "STCMM 2",
            "STPO",
            "ATCM 7FF",
            "ATCF 7E8",
            "ATCM 1FFFFFFF",
            "ATCRA 7E8",
            "STFPA 7E8, 7F0",
            "STFPA 7E8, 1FFFFFFF",
            "STFPA 7E8",
            "STFBA 7E8, 7FF",
            "STPTO 0",
            "STPTO 65536",
            "ATSH 7e0",
            "ATSH 6F1",
            "ATSH 7E",
            "ATSH 18DAF110",
            "ATSH 18DAF1F1",
            "ATSH 18DA33F1",
            "ATSH 18DA10F2",
            "ATSH 0CF00400",
            "ATSH 98DA10F1",
            "STCFCPA 18DAF110, 18DA10F1",
            "STFFCA 7E8, 1FFFFFFF",
            "STCAF 1, F2",
            "STSLEEP",
            "",
        ] {
            let outcome = std::panic::catch_unwind(|| classify(bad));
            assert!(outcome.is_err(), "`{bad}` passed the checker");
        }
        let engine = CanId::new(0x7E0).unwrap();
        assert_eq!(
            classify("STPX h:7E0, d:22F190"),
            Sent::Request(engine, vec![0x22, 0xF1, 0x90])
        );
        assert_eq!(
            classify("STPX h:7DF, d:0100"),
            Sent::Request(CanId::new(0x7DF).unwrap(), vec![0x01, 0x00])
        );
        assert_eq!(
            classify("STPX h:18DB33F1, d:03"),
            Sent::Request(CanId::extended(0x18DB_33F1).unwrap(), vec![0x03])
        );
        let several = vec![0x22, 0xF1, 0x00, 0xF1, 0x01, 0xF1, 0x02, 0xF1, 0x03];
        assert_eq!(
            classify("STPX h:7E0, d:22F100F101F102F103"),
            Sent::Request(engine, several.clone())
        );
        assert_eq!(
            classify("STPX h:18DA10F1, d:22F100F101F102F103"),
            Sent::Request(CanId::extended(0x18DA_10F1).unwrap(), several)
        );
        let too_many = format!("STPX h:7E0, d:22{}", "F100".repeat(33));
        assert!(std::panic::catch_unwind(|| classify(&too_many)).is_err());
        let most = format!("STPX h:7E0, d:22{}", "F100".repeat(32));
        assert!(matches!(classify(&most), Sent::Request(..)));
        assert_eq!(classify("ATSH 7E0"), Sent::Header(engine));
        assert_eq!(
            classify("ATSH 18DA10F1"),
            Sent::Header(CanId::extended(0x18DA_10F1).unwrap())
        );
        assert_eq!(classify("ATSH 000FFFFE"), Sent::RawHeader);
        assert_eq!(
            classify("STPX h:000FFFFE, d:CB50B9FB00000000, t:200"),
            Sent::RawFrame(
                CanId::extended(0x000F_FFFE).unwrap(),
                vec![0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0]
            )
        );
        // A raw frame is checked for where it stands as well.
        let good = [
            "STP 32",
            "STM 3",
            "ATSH 000FFFFE",
            "ATAT0",
            "STPX h:000FFFFE, d:CB50B9FB00000000, t:200",
        ];
        let check = |lines: &[&str]| {
            let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
            std::panic::catch_unwind(|| check_raw_frames_are_sent_inside_a_session(&lines))
        };
        assert!(check(&good).is_ok());
        for missing in 0..4 {
            let mut lines = good.to_vec();
            lines.remove(missing);
            assert!(check(&lines).is_err(), "without `{}`", good[missing]);
        }
        for (at, extra) in [(4, "STP 33"), (4, "ATAT1"), (4, "ATWS"), (4, "ATSH 7E0")] {
            let mut lines = good.to_vec();
            lines.insert(at, extra);
            assert!(check(&lines).is_err(), "with `{extra}`");
        }
        assert_eq!(classify("STP 34"), Sent::Protocol);
        assert_eq!(classify("STP 32"), Sent::RawProtocol);
        assert_eq!(classify("ATCM 000"), Sent::HardwareFilter);
        assert_eq!(classify("STM 32767"), Sent::Monitor(32_767));
        assert_eq!(
            classify("STFPA 01200000, 1FFF0000"),
            Sent::PassFilter(CanId::extended(0x0120_0000).unwrap(), 0x1FFF_0000)
        );
    }
}
