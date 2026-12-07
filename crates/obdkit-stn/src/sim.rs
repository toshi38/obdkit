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
//!
//! A test can pull the cable at a moment of that clock: from then on every read and
//! every write fails, as an operating system reports a USB serial device that has gone
//! away, after what had arrived before has been read. The error is the simulator's
//! choice.
//!
//! Requests longer than one frame follow the manual's `STPX` and `STCSEGT`: the message is
//! split into a first frame and consecutive frames with the protocol control bytes
//! inserted, the consecutive frames are sent at the separation time the control unit gives
//! in its flow control frame, and when no flow control frame arrives within 75 ms (the
//! default of `STCTOR`) the adapter prints `FC RX TIMEOUT`. The manual names a filter that
//! blocks the flow control frame and a missing flow control address pair as causes of
//! that message, so here the frame has to pass the filters and come from the identifier
//! paired with the one the request went out on. The simulator's choices, where the manual
//! is silent: the control unit's flow control frames are printed like any received frame
//! (a setting turns that off); a "wait" frame starts the 75 ms again, without limit; after
//! an "overflow" frame the adapter sends nothing more, listens for its response timeout
//! and prints `NO DATA`; the response timeout runs from the last consecutive frame; the
//! header given to `STPX` is used for that message only and the filters stay as they
//! were. `STPX` is modelled with its `h`, `d` and `t` parameters, and `STCTOR` and
//! `STCSTM` are not modelled.
//!
//! Batched commands follow the manual and what the real adapter (no bus attached) was
//! seen to do. They are off after every reset and turned on with `STBC 1`. With them on,
//! a line holds commands separated by `|`, run from left to right. Each answer ends with
//! an empty line, a `|` stands before every answer but the first, and the prompt comes
//! last: `ATRV|ATSS` is answered `12.6V\r\r|OK\r\r>`, as recorded. A command answered
//! `?` ends the batch (recorded), `CAN ERROR` does not (recorded), `NO DATA` does not
//! (manual). For the other error messages the manual says the batch ends, and that is
//! what happens here unless a test turns it off. `ATSS` does nothing and answers `OK`
//! (manual and recorded). With batching off, a line with a `|` in it is answered `?` and
//! nothing in it is run (recorded). `STBCOF`, which selects another output format, is not
//! modelled.
//!
//! What a line of hex digits does follows the real adapter on its defaults: one digit is
//! answered `?`; an odd number of digits is a request whose last digit is the number of
//! responses to wait for, which is accepted here and not acted on; an even number is a
//! request. A line that is neither a command nor all hex digits is answered `?`, as the
//! adapter answered `S`, `TSS`, `0100,`, `0100:`, `D:0100` and `7E8,7FF`. An empty line
//! with no command before it is answered `?`.
//!
//! The CAN hardware filter follows the manual. "When a CAN frame comes in from the
//! network, it must first go through the CAN hardware filter", whatever the protocol, so
//! it stands before the flow control filters of a request as it stands before the pass
//! filters of monitoring. `ATCM` and `ATCF` set its mask and its pattern, and setting
//! it switches automatic filtering off. `ATAR` and `ATCRA` without a parameter "reset
//! the CAN hardware filter to its default state", in which it is set from the protocol,
//! and `ATAR` also brings automatic filtering back. "Using STP will overwrite the value
//! previously set", so selecting a preset puts the filter back in that state as well.
//! The simulator's choices: the filter compares the identifier, of either length, under
//! the mask; set from an ISO 15765 preset it lets every frame through, and set from an
//! ISO 11898 preset none; a mask given alone has an all-zero pattern, and a pattern
//! given alone is compared in every bit. `ATCRA` with a parameter is not modelled.
//!
//! Monitoring follows the manual and what the real adapter (no bus attached) was seen to
//! do. From the manual: on an ISO 11898 preset (31, 32, 51 and 52, all accepted by the
//! real adapter) every received frame goes through the CAN hardware filter and then to
//! the pass filters (`STFPA`, cleared by `STFAC`),
//! which are compared with the first bytes of the frame like every filter; `STM` prints
//! the frames that pass "using current filters" and `STM n` stops after `n` of them;
//! `STCMM` selects whether the adapter acknowledges frames while it monitors (0: it
//! does not, the default, which is a programmable parameter); a filter that does not
//! fit is answered `OUT OF MEMORY`; and `BUFFER FULL` is printed when frames arrive
//! faster than the serial line carries them away. Measured with no bus: `STM` and
//! `STM n` wait without printing anything, a space stops them with `STOPPED` and the
//! line goes on (`STOPPED\r\r|OK\r\r>`), a carriage return does the same and is not
//! taken for an empty line, a line feed does nothing, and a space at an idle prompt
//! does nothing. The simulator's choices, where neither speaks: a frame line is the
//! identifier, the length digit and the data bytes as for a request, with a length of 0
//! to 8; `STM n` counts the frames printed, and when the count is reached the answer
//! ends with an empty line like the answer to a request; a damaged frame is printed with `<RX ERROR` after it and monitoring goes on; after
//! `BUFFER FULL` monitoring ends, or goes on if a test says so; and how many pass
//! filters fit is a setting (the real adapter took 16). `STM` on any other preset and
//! `STMA` are not modelled and are answered `?`. Remote frames are not modelled. A
//! test can give the adapter a time after the monitoring line in which it is not yet
//! monitoring and discards a character sent to stop it. The real adapter was stopped
//! by a space written 0.2 ms to 20 ms after the line in each of 36 trials.
//!
//! Raw transmit follows the manual's `STPX` on an ISO 11898 preset, and what the real
//! adapter (no bus attached) was seen to do. From the manual: the message goes out on
//! the header given with `h:`, "split into frames and sent without PCI bytes", on a
//! preset whose frames are as long as their data; `t:` gives the response timeout for
//! this message, and the `ATAT` setting is still obeyed; `STPX` opens the protocol and
//! does not close it, and `STPC` closes it. Measured with no bus: every such line is
//! answered `CAN ERROR` about 35 ms later, with `t:` from 1 to 1000, with 1, 7, 8, 9 and
//! 16 data bytes, and with a header of the other identifier length, which the adapter
//! accepts. The real adapter answered `t:0`, `r:0` and `r:1` the same way. Here `t:0`
//! and `r:` are answered `?`: what they do on a bus is not known, and the driver never
//! writes either. The simulator's choices, where neither speaks: a message of up to eight
//! bytes is one frame with those bytes, and a longer one is cut every eight bytes, the
//! frames a millisecond apart; while the protocol is open the adapter is a node that
//! acknowledges, from a transmit attempt until `STPC`, a new preset or a restart; an
//! answer is printed like a monitored frame, identifier, length digit and every byte,
//! after it has passed the CAN hardware filter and the pass filters; with adaptive
//! timing off the wait after each frame is the time of `t:`, and with it on the
//! measured one, never longer than `t:`. What CAN formatting (`ATCAF1`, which is on) does
//! on such a preset is not in the manual, so each reading of it is a setting a test can
//! turn on: a PCI byte put in front of the data of a transmitted frame, a transmitted
//! frame padded to eight bytes, answers whose first byte is not a valid ISO 15765 PCI
//! byte ignored, and the first byte left off a printed answer while the length digit
//! stays. `l:`, `x:` and `f:` are not modelled and are answered `?`.
//!
//! On an ISO 15765 preset the adapter generates the protocol control bytes of a message:
//! the manual says so for a line of hex digits with CAN formatting on ("Automatically
//! generate Protocol Control Information (PCI) byte for requests") and for a segmented
//! message ("Messages are split into frames and multi-frame PCI bytes inserted"). It does
//! not say that `STPX` generates the length byte of a message of up to seven bytes. A
//! test can have the adapter generate none: the bytes then go out as the manual
//! describes for formatting off and for raw CAN, as they are given, eight to a frame, a
//! millisecond apart, each frame filled up with a padding byte or left as long as its
//! data. A control unit reads every frame of a request as ISO 15765-2 has a receiver
//! read it: a single frame of 1 to 7 bytes that the frame holds is a message; a first
//! frame draws a flow control frame from a unit addressed by its own identifier, which
//! then takes consecutive frames in sequence for a second each and has a message when
//! the announced bytes are there; a consecutive frame with no message in progress or
//! out of sequence, a flow control frame and every other first byte are ignored. What
//! the units took, and how many frames they ignored, is kept for the tests.
//!
//! A control unit can have a fault memory, written from ISO 14229-1: trouble codes of
//! three bytes with a status byte, and snapshot and extended data records for some of
//! them. It reports them with service 19 (sub-functions 02, 04 and 06) and clears them
//! with service 14, which takes a group of three bytes and is answered with `54`. A
//! clear puts the status of every code to `50` (the two "test not completed" bits) and
//! erases the records. A test chooses what the unit does with a clear: clear and
//! confirm, refuse with a response code, clear and stay silent, ignore it, or confirm
//! and clear nothing, with "response pending" answers before the answer and a time
//! for the answer itself, and it names the codes whose fault is still present, which
//! are stored again at once. The memory is cleared when the unit answers, or would
//! have, and not when the request arrives. A test can have the unit answer reads of
//! its memory with "busy, repeat request" until then, and give it a status
//! availability mask other than `FF`. The unit counts the clears it was asked for and
//! the ones it made.
//!
//! Bytes written to the adapter arrive one after another, a byte time apart, though the
//! clock is not moved by a write. After a restart of its own the adapter can be deaf for
//! a while: bytes that arrive in that time are lost, so a line that straddles the end of
//! it is read from some character on, and what is left is run as a line. A test can
//! place a restart at the first byte of a chosen line, and can make a run of bytes of a
//! chosen line go missing with no restart.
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
    /// What the unit does with a request longer than one frame.
    pub reception: Reception,
    /// The block size in its flow control frames: how many consecutive frames it takes
    /// before it must send another one. Zero is all of them.
    pub block_size: u8,
    /// The separation time byte (STmin) in its flow control frames: 00 to 7F are
    /// milliseconds, F1 to F9 are 100 to 900 microseconds.
    pub separation: u8,
    /// How long it takes to send a flow control frame, after the first frame and after
    /// the last frame of a block.
    pub flow_control_after: Duration,
    /// Its fault memory, if it has one. A request the memory answers is not looked up
    /// in `answers`.
    pub memory: Option<RefCell<Memory>>,
}

/// What a control unit does when it is asked to clear its fault memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnClear {
    /// It clears and answers `54`.
    Clears,
    /// It answers with this negative response code and clears nothing.
    Refuses(u8),
    /// It clears and does not answer.
    ClearsInSilence,
    /// It neither clears nor answers.
    Ignores,
    /// It answers `54` and clears nothing.
    ConfirmsAndKeeps,
}

/// The fault memory of a control unit: its trouble codes and their records.
pub struct Memory {
    /// Each code with its status byte.
    pub codes: Vec<([u8; 3], u8)>,
    /// The snapshot records of a code, as the bytes that follow the code and its
    /// status in the answer.
    pub snapshots: Vec<([u8; 3], Vec<u8>)>,
    /// The extended data records of a code, likewise.
    pub extended: Vec<([u8; 3], Vec<u8>)>,
    pub on_clear: OnClear,
    /// Codes whose fault is still present: a clear is followed at once by the fault
    /// being stored again, with this status.
    pub still_present: Vec<([u8; 3], u8)>,
    /// When, counted from a clear request, the unit answers "response pending".
    pub clear_pending_at: Vec<Duration>,
    /// When, counted from a clear request, the unit sends its answer.
    pub clear_answers_after: Duration,
    /// How many clear requests reached the unit, and how many times it cleared.
    pub clear_requests: usize,
    pub cleared: usize,
    /// When a clear that the unit is at work on is done.
    pub clears_at: Option<Instant>,
    /// Whether the unit answers reads of its fault memory with "busy, repeat
    /// request" while it is at work on a clear.
    pub busy_while_clearing: bool,
    /// The status bits the unit supports: its status availability mask.
    pub availability: u8,
}

/// What a unit answers from its memory: when it says "response pending", when it
/// answers, and the answer. An empty answer never comes.
type FromMemory = (Vec<Duration>, Duration, Vec<u8>);

impl Memory {
    pub fn new(codes: &[([u8; 3], u8)]) -> Memory {
        Memory {
            codes: codes.to_vec(),
            snapshots: Vec::new(),
            extended: Vec::new(),
            on_clear: OnClear::Clears,
            still_present: Vec::new(),
            clear_pending_at: Vec::new(),
            clear_answers_after: Duration::ZERO,
            clear_requests: 0,
            cleared: 0,
            clears_at: None,
            busy_while_clearing: false,
            availability: 0xFF,
        }
    }

    /// Clears the memory if a clear that was asked for is done by `now`.
    pub fn settle(&mut self, now: Instant) {
        if self.clears_at.is_some_and(|at| at <= now) {
            self.clears_at = None;
            self.cleared += 1;
            self.snapshots.clear();
            self.extended.clear();
            for (code, status) in &mut self.codes {
                let present = self.still_present.iter().find(|(known, _)| known == code);
                *status = present.map_or(0x50, |(_, status)| *status);
            }
        }
    }

    /// What the unit makes of `request`, if it is one for its fault memory.
    fn take(&mut self, request: &[u8], now: Instant) -> Option<FromMemory> {
        self.settle(now);
        let at_once = |answer: Vec<u8>| Some((Vec::new(), Duration::ZERO, answer));
        // A unit that is at work on a clear and says so answers every read of its
        // fault memory with "busy, repeat request".
        if self.busy_while_clearing && self.clears_at.is_some() && request.first() == Some(&0x19) {
            return at_once(vec![0x7F, 0x19, 0x21]);
        }
        let record = |records: &[([u8; 3], Vec<u8>)], code: &[u8]| {
            records
                .iter()
                .find(|(known, _)| known == code)
                .map(|(_, data)| data.clone())
        };
        match request {
            [0x19, 0x02, mask] => {
                // The unit reports the status bits it supports, and names them first.
                let mut answer = vec![0x59, 0x02, self.availability];
                for (code, status) in &self.codes {
                    let status = status & self.availability;
                    if status & mask != 0 {
                        answer.extend_from_slice(code);
                        answer.push(status);
                    }
                }
                at_once(answer)
            }
            [0x19, report @ (0x04 | 0x06), code @ .., _number] if code.len() == 3 => {
                let records = if *report == 0x04 {
                    &self.snapshots
                } else {
                    &self.extended
                };
                let status = self.codes.iter().find(|(known, _)| known == code);
                match (status, record(records, code)) {
                    (Some((_, status)), Some(data)) => {
                        let mut answer = vec![0x59, *report];
                        answer.extend_from_slice(code);
                        answer.push(*status);
                        answer.extend_from_slice(&data);
                        at_once(answer)
                    }
                    // Request out of range.
                    _ => at_once(vec![0x7F, 0x19, 0x31]),
                }
            }
            [0x19, ..] => at_once(vec![0x7F, 0x19, 0x12]),
            [0x14, group @ ..] => {
                if group.len() != 3 {
                    // Incorrect message length.
                    return at_once(vec![0x7F, 0x14, 0x13]);
                }
                if group != [0xFF, 0xFF, 0xFF] {
                    return at_once(vec![0x7F, 0x14, 0x31]);
                }
                self.clear_requests += 1;
                let (clears, answer) = match self.on_clear {
                    OnClear::Clears => (true, vec![0x54]),
                    OnClear::Refuses(code) => (false, vec![0x7F, 0x14, code]),
                    OnClear::ClearsInSilence => (true, Vec::new()),
                    OnClear::Ignores => (false, Vec::new()),
                    OnClear::ConfirmsAndKeeps => (false, vec![0x54]),
                };
                if clears {
                    // The memory is cleared when the unit has done the work, which is
                    // when it answers, not when the request arrives.
                    self.clears_at = Some(now + self.clear_answers_after);
                    self.settle(now);
                }
                Some((
                    self.clear_pending_at.clone(),
                    self.clear_answers_after,
                    answer,
                ))
            }
            _ => None,
        }
    }
}

/// How a control unit receives a request longer than one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reception {
    /// It answers the first frame, and every block, with "continue to send".
    Accepts,
    /// It answers the first frame with "overflow": the request is too long for it.
    Overflow,
    /// Before the flow control frame that lets block `block` go ahead (0 is the first), it
    /// sends this many "wait" frames.
    Waits { block: usize, waits: usize },
    /// It sends flow control frames for this many blocks and then stops receiving. Zero:
    /// it never sends one.
    StopsAfter(usize),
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
            reception: Reception::Accepts,
            block_size: 0,
            separation: 0,
            flow_control_after: Duration::ZERO,
            memory: None,
        }
    }

    /// Gives the unit a fault memory.
    pub fn remembering(mut self, memory: Memory) -> Ecu {
        self.memory = Some(RefCell::new(memory));
        self
    }

    /// Receives long requests in blocks of `block_size` frames, `separation` (the STmin
    /// byte) apart, sending each flow control frame after `flow_control_after_ms`.
    pub fn receiving(mut self, block_size: u8, separation: u8, flow_control_after_ms: u64) -> Ecu {
        self.block_size = block_size;
        self.separation = separation;
        self.flow_control_after = Duration::from_millis(flow_control_after_ms);
        self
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
    /// The frames the adapter has yet to put on the bus, in order: when, the identifier
    /// and the data. If the request is cut short, the rest is never sent.
    transmissions: VecDeque<(Instant, u32, Vec<u8>)>,
    /// The single frames this request will hear, with the time each reaches the bus. If
    /// the request is interrupted, the ones still to come stay on their way.
    singles: Vec<Stray>,
    /// Whether the response timeout is infinite, so that the prompt never comes.
    endless: bool,
    /// Whether what the request ends with stops the batch it is part of.
    ends_batch: bool,
    /// Whether this is the adapter monitoring a bus, not a request.
    monitoring: bool,
    /// When the adapter acknowledges a frame on the bus while it monitors.
    acknowledgements: VecDeque<Instant>,
    /// Until when a monitoring adapter discards a character sent to stop it.
    deaf_to_a_stop_until: Instant,
}

/// A frame from other nodes on the bus, there for the adapter to hear while it monitors.
#[derive(Clone)]
pub struct Traffic {
    /// When it is on the bus, counted from the start of the monitoring.
    pub at: Duration,
    /// Whether its identifier is 29 bits long.
    pub extended: bool,
    pub id: u32,
    /// 0 to 8 bytes.
    pub data: Vec<u8>,
    /// Whether the adapter's CAN peripheral sees an error in it.
    pub damaged: bool,
}

impl Traffic {
    /// A frame with an 11-bit identifier, `milliseconds` after the monitoring starts.
    pub fn standard(milliseconds: u64, id: u32, data: &[u8]) -> Traffic {
        Traffic {
            at: Duration::from_millis(milliseconds),
            extended: false,
            id,
            data: data.to_vec(),
            damaged: false,
        }
    }

    /// The same with a 29-bit identifier.
    pub fn extended(milliseconds: u64, id: u32, data: &[u8]) -> Traffic {
        Traffic {
            extended: true,
            ..Traffic::standard(milliseconds, id, data)
        }
    }
}

/// A control unit that speaks a framing of its own on raw CAN: it takes a frame on one
/// identifier and answers on another, in one frame or several, with no flow control.
#[derive(Clone)]
pub struct RawUnit {
    /// Whether its identifiers are 29 bits long.
    pub extended: bool,
    pub listens_on: u32,
    pub answers_on: u32,
    /// The start of a frame it answers, with the frames of the answer.
    pub answers: Vec<(Vec<u8>, Vec<TimedFrame>)>,
}

/// The data of a frame and when it is on the bus, counted from the request it answers.
pub type TimedFrame = (Duration, Vec<u8>);

impl RawUnit {
    /// A unit with 29-bit identifiers.
    pub fn new_29bit(listens_on: u32, answers_on: u32) -> RawUnit {
        RawUnit {
            extended: true,
            listens_on,
            answers_on,
            answers: Vec::new(),
        }
    }

    /// The same with 11-bit identifiers.
    pub fn new_11bit(listens_on: u32, answers_on: u32) -> RawUnit {
        RawUnit {
            extended: false,
            ..RawUnit::new_29bit(listens_on, answers_on)
        }
    }

    /// Answers a frame that starts with `request` with `frames`, each given with the
    /// milliseconds after the request at which it is on the bus.
    pub fn answer(mut self, request: &[u8], frames: &[(u64, &[u8])]) -> RawUnit {
        let frames = frames
            .iter()
            .map(|(at, data)| (Duration::from_millis(*at), data.to_vec()))
            .collect();
        self.answers.push((request.to_vec(), frames));
        self
    }
}

/// What the adapter does with an answer on an ISO 11898 preset while CAN formatting is
/// on. The manual does not say, so each reading is here.
#[derive(Clone, Copy, PartialEq)]
pub enum RawAnswers {
    /// Printed as it was on the bus.
    AsOnTheBus,
    /// "Ignore messages with invalid PCI": a frame whose first byte is not a valid ISO
    /// 15765 PCI byte is not received at all.
    InvalidPciIgnored,
    /// "Omit PCI bytes from responses": the first byte is left off the line, and the
    /// length digit is still the frame's.
    PciOmitted,
}

/// A single frame on the bus at a time of its own: when it arrives, whether its identifier
/// is 29 bits long, the identifier and the data.
type Stray = (Instant, bool, u32, Vec<u8>);

/// What became of a request longer than one frame.
struct Segmented {
    /// The frames the adapter sends, with the time of each counted from the first.
    sent: Vec<(Duration, Vec<u8>)>,
    /// The flow control frames the adapter received from the control unit, likewise.
    flow_control: Vec<(Duration, Vec<u8>)>,
    end: SegmentedEnd,
}

/// How the transmission of a long request ended, and when, counted from the first frame.
enum SegmentedEnd {
    /// The last consecutive frame went out.
    Delivered(Duration),
    /// The wait for a flow control frame ran out.
    NoFlowControl(Duration),
    /// The control unit answered "overflow".
    Overflow(Duration),
}

/// How long the adapter waits for a flow control frame (`STCTOR`, first value).
const FLOW_CONTROL_TIMEOUT: Duration = Duration::from_millis(75);
/// How long a control unit waits for the next consecutive frame of a message it is
/// receiving before it gives the message up (N_Cr in ISO 15765-2).
const CONSECUTIVE_FRAME_TIMEOUT: Duration = Duration::from_millis(1000);

/// A message of several frames that a control unit is part way through receiving.
struct Receiving {
    /// How many bytes the first frame announced.
    announced: usize,
    data: Vec<u8>,
    /// The sequence number the next consecutive frame must have.
    next: u8,
    /// Until when that frame is waited for.
    until: Instant,
}
/// What the adapter makes of a message on an ISO 15765 preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestFraming {
    /// The protocol control bytes are generated: the length byte of a message of up to
    /// seven bytes ("Automatically generate Protocol Control Information (PCI) byte for
    /// requests", the manual on `ATCAF1`) and the bytes of a segmented one ("Messages
    /// are split into frames and multi-frame PCI bytes inserted", on `STCSEGT`).
    ControlBytes,
    /// None is generated, which is what the manual describes for CAN formatting off
    /// ("OBDLink will not automatically generate the PCI byte for requests") and for
    /// raw CAN ("Messages are split into frames and sent without PCI bytes. Default
    /// inter-frame delay is 1 millisecond"). The bytes go out as they are given, eight
    /// to a frame. With formatting off the manual has the adapter fill a frame up
    /// ("OBDLink still adds padding bytes to requests") unless the variable length
    /// setting is on: `padding` is the byte it fills with, if it does.
    None { padding: Option<u8> },
}

/// The longest message `STPX` takes on an OBDLink EX, from the manual's table ("2k").
const LONGEST_MESSAGE: usize = 2048;
/// The power-on response timeout (programmable parameter 03).
const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_millis(102);
/// The ISO 11898 presets of the manual's table, which the real adapter accepted.
const RAW_PRESETS: [u8; 4] = [31, 32, 51, 52];
/// How many measurements adaptive timing keeps. The manual says "several messages".
const ADAPTIVE_MEMORY: usize = 4;
/// The error messages of the manual's section 9, apart from `?`, `CAN ERROR` and
/// `NO DATA`, whose effect on a batch is known.
const OTHER_ERROR_MESSAGES: [&str; 13] = [
    "BUFFER FULL",
    "BUS BUSY",
    "BUS ERROR",
    "DATA ERROR",
    "<DATA ERROR",
    "<RX ERROR",
    "FB ERROR",
    "FC RX TIMEOUT",
    "LV RESET",
    "OUT OF MEMORY",
    "STOPPED",
    "UART RX OVERFLOW",
    "UNABLE TO CONNECT",
];
/// What an OBDLink EX (firmware 5.13.1) printed for `STSLCS`.
const POWER_SAVE_SUMMARY: [&str; 10] = [
    "CTRL MODE:  NATIVE",
    "PWR_CTRL:   LOW PWR = LOW",
    "UART SLEEP: OFF, 1200 s",
    "UART WAKE:  ON,  0-30000 us",
    "EXT INPUT:  HIGH = SLEEP",
    "EXT SLEEP:  OFF, HIGH FOR 3000 ms",
    "EXT WAKE:   ON,  LOW FOR 2000 ms",
    "VL SLEEP:   OFF, <13.00V FOR 600 s",
    "VL WAKE:    OFF, >13.20V FOR 1 s",
    "VCHG WAKE:  OFF, 0.20V IN 1000 ms",
];

pub struct Sim {
    echo: bool,
    spaces: bool,
    headers: bool,
    length_digit: bool,
    flow_control: bool,
    /// Whether requests longer than one frame are segmented (`STCSEGT`).
    segment_transmit: bool,
    /// Whether a line is split at `|` into commands (`STBC`).
    batching: bool,
    /// The commands of the line being run that are still to be run.
    batch: VecDeque<String>,
    /// The commands of the line being run that have been answered, without spaces.
    ran: Vec<String>,
    /// The echo of the line being run, until the first answer is printed.
    echo_pending: Option<Vec<u8>>,
    /// Until when the adapter loses every byte sent to it.
    deaf_until: Option<Instant>,
    /// How many carriage returns have been written to the adapter, and how many bytes
    /// since the last one: where the next byte written stands.
    line_number: usize,
    line_offset: usize,
    /// When the adapter restarts on its own, if `restart_in_request` asked for it.
    restart_due: Option<Instant>,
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
    /// The monitoring mode (`STCMM`): 0 receive only, 1 a normal node that acknowledges,
    /// 2 receive everything without acknowledging.
    monitor_mode: u8,
    /// The CAN hardware filter as the user set it: mask (`ATCM`) and pattern (`ATCF`).
    /// `None` while it is in its default state, set from the protocol.
    hardware: Option<(u32, u32)>,
    /// The pass filters (`STFPA`): pattern and mask, as bytes of equal number.
    pass_filters: Vec<(Vec<u8>, Vec<u8>)>,
    /// Single frames that arrived after the adapter stopped listening, with the time each
    /// reaches the bus. One that is still to come when a later request is listening is
    /// received then.
    unheard: Vec<Stray>,
    /// Whether the protocol is open, so that the adapter is a node on the bus that
    /// acknowledges frames: from a transmit attempt until `STPC`, a new preset or a
    /// restart.
    node: bool,

    /// What the adapter makes of a message on an ISO 15765 preset. Whether `STPX`
    /// generates the length byte of a message of up to seven bytes is not in the
    /// manual, so a test can have it generate none.
    pub request_framing: RequestFraming,
    /// Every message a control unit took from the frames of a request, read as ISO
    /// 15765-2 has a receiver read them, with the identifier the unit answers on.
    pub taken_by_units: Vec<(u32, Vec<u8>)>,
    /// The messages that control units are part way through receiving from frames the
    /// adapter sent with no control bytes of its own, by the identifier they came on.
    receiving: Vec<(u32, Receiving)>,
    /// How many of those frames no control unit made anything of: a single frame with
    /// a length the standard has a receiver ignore, a consecutive frame with no message
    /// in progress or out of sequence, a flow control frame, a reserved frame type.
    pub frames_ignored_by_units: usize,
    /// How many times the adapter became a node on the bus.
    pub node_opened: usize,
    /// Control units that speak a framing of their own on raw CAN.
    pub raw_units: Vec<RawUnit>,
    /// On an ISO 11898 preset, a PCI byte with the length is put in front of the data
    /// of a transmitted message.
    pub raw_transmit_adds_pci: bool,
    /// On an ISO 11898 preset, a transmitted frame is filled up to eight bytes.
    pub raw_transmit_pads: bool,
    /// What becomes of an answer on an ISO 11898 preset.
    pub raw_answers: RawAnswers,
    /// What the adapter answers to the next questions for its voltage, one each. After
    /// them it answers `12.6V`.
    pub voltages: VecDeque<String>,
    /// The next write to the adapter fails, as when the cable is pulled.
    pub fail_next_write: bool,
    /// From this moment the cable is pulled: every read and every write fails, and a
    /// read that would wait past it fails at it. What the adapter printed before it can
    /// still be read, as the serial port of the host has it. This is what an operating
    /// system reports for a USB serial device that goes away; the error is the
    /// simulator's choice.
    pub cable_pulled_at: Option<Instant>,
    /// How long the adapter is deaf after it restarts of its own accord.
    pub deaf_for: Duration,
    /// The adapter restarts, printing nothing, when the byte at this place reaches it,
    /// and is deaf for this long from then. The place is a line and a byte in it, both
    /// counted from 0. Lines are counted by the carriage returns written before them, so
    /// a space sent ahead of a line is its first byte.
    pub restart_at: Option<(usize, usize, Duration)>,
    /// These bytes of this line, counted the same way, never arrive.
    pub lose_from_line: Option<(usize, std::ops::Range<usize>)>,
    /// The adapter restarts, printing nothing, right after answering this many more
    /// lines. The answer to the last of them still arrives.
    pub silent_restart_in: Option<usize>,
    /// The same, right after answering a line with this command in it.
    pub silent_restart_after: Option<String>,
    /// Whether an error message other than `?`, `CAN ERROR` and `NO DATA` ends a batch,
    /// as the manual says every error message but `NO DATA` does.
    pub errors_end_a_batch: bool,
    /// What `STSLCS` prints.
    pub power_save: Vec<String>,
    /// Whether the flow control frames a control unit sends while it receives a long
    /// request are printed. The manual has such a frame pass the filters like any
    /// ISO 15765 frame that is not a first frame, and does not say that it is held back.
    pub print_request_flow_control: bool,
    /// The adapter restarts this long after it starts on the next request, printing the
    /// low voltage banner.
    pub restart_in_request: Option<Duration>,
    /// What the adapter does on receiving `7F xx 78`. The manual lists "Processing 7F xx
    /// 78's" as a programmable option (parameter 2A, bit 2) that is on by default, and does
    /// not say what the processing is. `None`: the frame is treated like any other.
    /// `Some(wait)`: the adapter waits this long for the next frame.
    pub pending_wait: Option<Duration>,

    /// Every frame the adapter put on the bus: identifier and data.
    pub transmitted: Vec<(u32, Vec<u8>)>,
    /// The data of every request that started an automatic protocol search. The manual:
    /// with no protocol selected, a request makes the adapter try its protocols in turn
    /// (`SEARCHING...`) and send the request on each until one answers. The frames of a
    /// search are not modelled, so they are not in `transmitted`: an entry here stands for
    /// a transmission on every bus and speed the adapter tries.
    pub searches: Vec<Vec<u8>>,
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
    /// What is on the bus while the adapter monitors with `STM`.
    pub traffic: Vec<Traffic>,
    /// How many frames the adapter acknowledged while it monitored.
    pub acknowledged: usize,
    /// Programmable default restored by a reset: the monitoring mode (parameter 21).
    pub default_monitor_mode: u8,
    /// How many pass filters fit. The next one is answered `OUT OF MEMORY`.
    pub pass_filter_room: usize,
    /// How many bytes of frame lines the adapter can hold while the serial line is busy.
    pub monitor_buffer: usize,
    /// Whether the adapter leaves monitoring after `BUFFER FULL`. The manual counts the
    /// message among the ways monitoring ends, and does not show what follows it.
    pub buffer_full_ends_monitoring: bool,
    /// Whether a stopped adapter drops the rest of its line. The real adapter went on
    /// with it: `STOPPED`, then the `OK` of the next command.
    pub stopping_ends_the_batch: bool,
    /// How long after the monitoring line the adapter discards a character sent to
    /// stop it, as an adapter would that had not started to monitor yet.
    pub monitor_turnaround: Duration,
    /// What a monitoring adapter prints when it is stopped, in place of `STOPPED` and
    /// the rest of its line. Nothing at all, if this is empty.
    pub stop_reply: Option<Vec<u8>>,
    /// The next command line is lost (the adapter is still starting up) and these bytes
    /// are printed in its place.
    pub lose_next_command_and_print: Option<Vec<u8>>,
    /// Programmable default restored by a reset: whether commands are echoed.
    pub default_echo: bool,
    /// The line with this number, counted as `lines_written` counts, is lost, and the
    /// adapter prints this in its place.
    pub replace_reply_of_line: Option<(usize, Vec<u8>)>,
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
    /// Commands (compared without spaces) that get these reply lines instead of the real
    /// ones. Here and in the other settings that name a command, hex digits alone stand
    /// for a message with those data bytes, sent with `STPX` to any identifier.
    pub overrides: Vec<(String, Vec<String>)>,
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
            segment_transmit: false,
            batching: false,
            batch: VecDeque::new(),
            ran: Vec::new(),
            echo_pending: None,
            deaf_until: None,
            line_number: 0,
            line_offset: 0,
            restart_due: None,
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
            monitor_mode: 0,
            hardware: None,
            pass_filters: Vec::new(),
            unheard: Vec::new(),
            node: false,
            node_opened: 0,
            raw_units: Vec::new(),
            request_framing: RequestFraming::ControlBytes,
            taken_by_units: Vec::new(),
            receiving: Vec::new(),
            frames_ignored_by_units: 0,
            raw_transmit_adds_pci: false,
            raw_transmit_pads: false,
            raw_answers: RawAnswers::AsOnTheBus,
            voltages: VecDeque::new(),
            fail_next_write: false,
            cable_pulled_at: None,
            deaf_for: Duration::ZERO,
            restart_at: None,
            lose_from_line: None,
            silent_restart_in: None,
            silent_restart_after: None,
            errors_end_a_batch: true,
            power_save: POWER_SAVE_SUMMARY
                .iter()
                .map(|line| line.to_string())
                .collect(),
            print_request_flow_control: true,
            restart_in_request: None,
            pending_wait: None,
            transmitted: Vec::new(),
            searches: Vec::new(),
            reply_delay: Duration::ZERO,
            stall_after: None,
            restart_on: None,
            restart_after: None,
            babble: false,
            babble_text: None,
            babble_at: 0,
            monitoring: false,
            traffic: Vec::new(),
            acknowledged: 0,
            default_monitor_mode: 0,
            pass_filter_room: 16,
            monitor_buffer: 4096,
            buffer_full_ends_monitoring: true,
            stopping_ends_the_batch: false,
            monitor_turnaround: Duration::ZERO,
            stop_reply: None,
            lose_next_command_and_print: None,
            default_echo: true,
            replace_reply_of_line: None,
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

    /// How many logged lines send `data` (hex digits) as a message, to any identifier.
    pub fn requests(&self, data: &str) -> usize {
        self.log
            .iter()
            .filter(|line| {
                line.split('|').any(|command| {
                    command.trim_start().starts_with("STPX")
                        && command.rsplit(':').next() == Some(data)
                })
            })
            .count()
    }

    /// How many lines have been written to the adapter, whether or not it read them.
    pub fn lines_written(&self) -> usize {
        self.line_number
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

    /// The adapter restarts with its defaults and prints nothing. What it had printed
    /// and not yet delivered is lost, and it is deaf for as long as `deaf_for` says.
    pub fn silent_restart(&mut self) {
        self.restart_keeping_output();
        self.out.clear();
        self.in_flight.clear();
    }

    /// The adapter restarts with its defaults. What it has already printed still arrives.
    fn restart_keeping_output(&mut self) {
        // What the adapter was still to transmit is never sent.
        self.transmit_due(self.clock);
        self.restart_due = None;
        self.restore_defaults();
        self.busy = false;
        self.listening = None;
        self.unheard.clear();
        self.line.clear();
        self.batch.clear();
        self.ran.clear();
        self.echo_pending = None;
        self.last_command = None;
        self.deaf_until = Some(self.clock + self.deaf_for);
    }

    /// Whether the cable has been pulled by now.
    fn cable_is_pulled(&self) -> bool {
        self.cable_pulled_at
            .is_some_and(|pulled| self.clock >= pulled)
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
        let acknowledged = self
            .listening
            .as_ref()
            .and_then(|l| l.acknowledgements.front());
        [printed, landing]
            .into_iter()
            .flatten()
            .map(|(at, _)| *at)
            .chain(acknowledged.copied())
            .chain(self.restart_due)
            .min()
    }

    /// Puts on the bus what a request in progress was to transmit by `now`.
    fn transmit_due(&mut self, now: Instant) {
        let Some(listening) = self.listening.as_mut() else {
            return;
        };
        while listening
            .transmissions
            .front()
            .is_some_and(|(at, _, _)| now >= *at)
        {
            let (_, id, data) = listening.transmissions.pop_front().unwrap();
            self.transmitted.push((id, data));
        }
        while listening
            .acknowledgements
            .front()
            .is_some_and(|at| now >= *at)
        {
            listening.acknowledgements.pop_front();
            self.acknowledged += 1;
        }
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
        self.segment_transmit = false;
        self.batching = false;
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
        self.monitor_mode = self.default_monitor_mode;
        self.hardware = None;
        self.pass_filters.clear();
        self.node = false;
    }

    /// Whether the adapter is a node on the bus that acknowledges frames.
    pub fn is_a_node(&self) -> bool {
        self.node
    }

    /// The adaptive timing mode (`ATAT`): 0 off, 1 normal, 2 aggressive.
    pub fn adaptive_timing_mode(&self) -> u8 {
        self.adaptive_timing
    }

    /// The header set with `ATSH`, if one is.
    pub fn header_set(&self) -> Option<u32> {
        self.header
    }

    /// How many pass filters are set.
    pub fn pass_filter_count(&self) -> usize {
        self.pass_filters.len()
    }

    /// The protocol is open from here on.
    fn open_protocol(&mut self) {
        if !self.node {
            self.node = true;
            self.node_opened += 1;
        }
    }

    fn on_a_raw_preset(&self) -> bool {
        self.protocol
            .is_some_and(|preset| RAW_PRESETS.contains(&preset))
    }

    /// Prints what a request in progress has received by now, and the prompt once the
    /// adapter has stopped listening.
    fn advance(&mut self) {
        // A restart that is due cuts off whatever was to happen after it.
        let restart = self.restart_due.filter(|at| self.clock >= *at);
        let now = restart.unwrap_or(self.clock);
        self.transmit_due(now);
        if let Some(listening) = self.listening.as_mut() {
            let mut due = Vec::new();
            while listening.output.front().is_some_and(|(at, _)| now >= *at) {
                due.push(listening.output.pop_front().unwrap());
            }
            let finished = listening.output.is_empty() && !listening.endless;
            for (at, bytes) in due {
                self.emit_at(at, &bytes);
            }
            if finished {
                // The request is over. The batch it is part of goes on, or ends here.
                if self.listening.take().unwrap().ends_batch {
                    self.batch.clear();
                }
                if !self.batch.is_empty() {
                    self.emit(b"|");
                }
                self.run_batch();
            }
        }
        if restart.is_some() {
            self.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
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
    ///
    /// `timeout` is the response timeout of the message: the adapter's own, or the one
    /// given with the message (`t:`), which the manual has stand in its place.
    fn frame_wait(&self, timeout: Duration) -> Duration {
        let longest = match (self.adaptive_timing, self.measured.iter().max()) {
            (0, _) | (_, None) => return timeout,
            (_, Some(longest)) => *longest,
        };
        let buffered = if self.adaptive_timing == 1 {
            longest * 3 / 2
        } else {
            longest * 5 / 4
        };
        buffered.min(timeout)
    }

    /// Whether the selected protocol uses 29-bit identifiers.
    fn extended(&self) -> bool {
        matches!(self.protocol, Some(32 | 34 | 36 | 52))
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

    /// A byte written to the adapter reaches it at `at`, unless it is lost on the way or
    /// the adapter is deaf.
    fn arrive(&mut self, byte: u8, at: Instant) {
        let (line, offset) = (self.line_number, self.line_offset);
        if byte == b'\r' {
            self.line_number += 1;
            self.line_offset = 0;
        } else {
            self.line_offset += 1;
        }
        if let Some((_, _, deaf)) = self
            .restart_at
            .take_if(|(at_line, at_byte, _)| (*at_line, *at_byte) == (line, offset))
        {
            self.silent_restart();
            self.deaf_until = Some(at + deaf);
        }
        // Bytes arrive in the order they were written, so once one has been heard the
        // adapter hears all that follow, though the clock does not move while a line is
        // written.
        if self.deaf_until.is_some_and(|until| at < until) {
            return;
        }
        self.deaf_until = None;
        let lost = self
            .lose_from_line
            .as_ref()
            .is_some_and(|(from_line, bytes)| *from_line == line && bytes.contains(&offset));
        if !lost {
            self.receive(byte);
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
        if self.listening.as_ref().is_some_and(|l| l.monitoring) {
            // A line feed is ignored. Any other character stops the monitoring and is
            // itself discarded, a carriage return included.
            if byte == b'\n' {
                return;
            }
            // A character that arrives before the adapter has started to monitor is
            // lost, if a test gave it such a time.
            if self
                .listening
                .as_ref()
                .is_some_and(|l| self.clock < l.deaf_to_a_stop_until)
            {
                return;
            }
            self.listening = None;
            self.interrupted += 1;
            if let Some(instead) = self.stop_reply.clone() {
                self.batch.clear();
                self.ran.clear();
                self.emit(&instead);
                return;
            }
            self.emit(b"STOPPED\r\r");
            if self.stopping_ends_the_batch {
                self.batch.clear();
            }
            if !self.batch.is_empty() {
                self.emit(b"|");
            }
            self.run_batch();
            return;
        }
        if self.busy || self.listening.is_some() {
            // Any character interrupts a running command and is itself discarded. The
            // rest of a batch is not run.
            self.busy = false;
            self.batch.clear();
            self.ran.clear();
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
        if self
            .replace_reply_of_line
            .take_if(|(number, _)| *number + 1 == self.line_number)
            .map(|(_, instead)| self.emit(&instead))
            .is_some()
        {
            return;
        }
        let echo = self.reply_start(self.echo, &typed);
        let command = if typed.is_empty() {
            // An empty line repeats the previous line.
            match self.last_command.clone() {
                Some(previous) => previous,
                None => {
                    self.emit(&echo);
                    self.emit(b"?\r\r>");
                    return;
                }
            }
        } else {
            self.last_command = Some(typed.clone());
            typed
        };
        self.log.push(command.clone());
        self.ran.clear();
        // Characters are echoed as they arrive, before the line takes effect.
        self.echo_pending = Some(echo);
        if command.contains('|') && !self.batching {
            // With batching off the line is refused whole: nothing in it is run.
            self.print_echo();
            self.emit(b"?\r\r>");
            self.after_line();
            return;
        }
        self.batch = command.split('|').map(str::to_owned).collect();
        self.run_batch();
    }

    /// Prints the echo of the line being run, if it has not been printed yet.
    fn print_echo(&mut self) {
        if let Some(echo) = self.echo_pending.take() {
            self.emit(&echo);
        }
    }

    /// Runs the commands of the line that are still to be run, from left to right. Each
    /// answer ends with an empty line, a `|` stands between two answers, and the prompt
    /// follows the last. A request leaves the rest for when it is over.
    fn run_batch(&mut self) {
        while let Some(command) = self.batch.pop_front() {
            let compact = compact(&command);
            if self
                .hang_on
                .as_deref()
                .is_some_and(|name| names(name, &compact))
            {
                self.busy = true;
                return;
            }
            if self
                .flood_on
                .as_deref()
                .is_some_and(|name| names(name, &compact))
            {
                self.batch.clear();
                self.out.extend(std::iter::repeat_n(b'A', (1 << 20) + 4096));
                return;
            }
            if self
                .restart_on
                .as_deref()
                .is_some_and(|name| names(name, &compact))
            {
                self.restart_on = None;
                self.reboot(b"\r\rLV RESET\r\rELM327 v1.4b\r\r>");
                return;
            }
            self.print_echo();
            let scripted = if compact == "ATI" {
                self.ati_answers.pop_front()
            } else {
                None
            };
            let overridden = scripted.or_else(|| {
                self.overrides
                    .iter()
                    .find(|(name, _)| names(name, &compact))
                    .map(|(_, lines)| lines.clone())
            });
            let lines = overridden.unwrap_or_else(|| self.execute(&compact));
            let reset = matches!(compact.as_str(), "ATZ" | "ATWS");
            self.ran.push(compact.clone());
            if let Some(listening) = self.listening.as_mut() {
                // A request is on the bus. Its reply follows as frames arrive.
                listening.command = compact;
                return;
            }
            let mut answer = lines.join("\r").into_bytes();
            answer.extend(b"\r\r");
            self.emit(&answer);
            // A reset loses the rest of the batch and the line that could be repeated,
            // and an error message ends the batch.
            if reset {
                self.last_command = None;
            }
            if reset || lines.iter().any(|line| self.ends_a_batch(line)) {
                self.batch.clear();
            }
            if !self.batch.is_empty() {
                self.emit(b"|");
            }
        }
        self.print_echo();
        self.emit(b">");
        self.after_line();
    }

    /// Whether the adapter stops running a batch after printing `line`.
    fn ends_a_batch(&self, line: &str) -> bool {
        match line {
            "?" => true,
            "CAN ERROR" | "NO DATA" => false,
            _ => {
                self.errors_end_a_batch
                    && OTHER_ERROR_MESSAGES
                        .iter()
                        .any(|message| line.ends_with(message))
            }
        }
    }

    /// What happens once a line has been answered.
    fn after_line(&mut self) {
        let ran = std::mem::take(&mut self.ran);
        let ran = |name: Option<&str>| {
            name.is_some_and(|name| ran.iter().any(|command| names(name, command)))
        };
        if ran(self.noise_after.as_ref().map(|(name, _)| name.as_str())) {
            let (_, noise) = self.noise_after.take().unwrap();
            self.emit(&noise);
        }
        if let Some((name, noise)) = self.noise_after_every.clone() {
            if ran(Some(&name)) {
                self.emit(&noise);
            }
        }
        if ran(self.restart_after.as_deref()) {
            self.restart_after = None;
            self.restart_keeping_output();
            self.emit(b"\r\rELM327 v1.4b\r\r>");
        }
        let counted_down = match self.silent_restart_in {
            Some(left) if left <= 1 => true,
            Some(left) => {
                self.silent_restart_in = Some(left - 1);
                false
            }
            None => false,
        };
        let named = ran(self.silent_restart_after.as_deref());
        if counted_down {
            self.silent_restart_in = None;
        }
        if named {
            self.silent_restart_after = None;
        }
        if counted_down || named {
            self.restart_keeping_output();
        }
    }

    /// `echoed` is the echo setting when the line was typed: characters are echoed as they
    /// arrive, before the command takes effect.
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
            "ATL0" | "ATL1" | "ATCAF1" => {}
            "STPC" => self.node = false,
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
            "STCSEGT0" if self.is_stn => self.segment_transmit = false,
            "STCSEGT1" if self.is_stn => self.segment_transmit = true,
            "ATRV" => return vec![self.voltages.pop_front().unwrap_or_else(|| "12.6V".into())],
            // The standard search order: a command that does nothing.
            "ATSS" => {}
            _ if compact.starts_with("ST") && !self.is_stn => return unknown(),
            "STBC0" => self.batching = false,
            "STBC1" => self.batching = true,
            "STSLCS" => return self.power_save.clone(),
            "STFAC" => {
                self.automatic_filter = false;
                self.flow_control_filters.clear();
                self.pass_filters.clear();
            }
            "STCMM0" => self.monitor_mode = 0,
            "STCMM1" => self.monitor_mode = 1,
            "STCMM2" => self.monitor_mode = 2,
            "ATCRA" => self.hardware = None,
            "ATAR" => {
                self.hardware = None;
                self.automatic_filter = true;
                self.flow_control_filters.clear();
            }
            "STM" => return self.monitor(None),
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
                    Some(31) => "HS CAN (ISO 11898, 500K/11B)".into(),
                    Some(32) => "HS CAN (ISO 11898, 500K/29B)".into(),
                    Some(51) => "MS CAN (ISO 11898, 125K/11B)".into(),
                    Some(52) => "MS CAN (ISO 11898, 125K/29B)".into(),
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
                if let Some(parameters) = compact.strip_prefix("STPX") {
                    return self.send_arbitrary_message(parameters);
                }
                if let Some(number) = compact.strip_prefix("STP") {
                    return match number.parse::<u8>() {
                        Ok(preset)
                            if [33, 34, 35, 36, 53].contains(&preset)
                                || RAW_PRESETS.contains(&preset) =>
                        {
                            self.protocol = Some(preset);
                            self.stored_protocol = Some(preset);
                            // A protocol that is selected is not open.
                            self.node = false;
                            // The hardware filter is set from the protocol again,
                            // whatever the user had set.
                            self.hardware = None;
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
                if let Some(rest) = compact.strip_prefix("STFPA") {
                    return match byte_pattern_pair(rest) {
                        Some(_) if self.pass_filters.len() >= self.pass_filter_room => {
                            vec!["OUT OF MEMORY".into()]
                        }
                        Some(filter) => {
                            self.pass_filters.push(filter);
                            ok()
                        }
                        None => unknown(),
                    };
                }
                if let Some(count) = compact.strip_prefix("STM") {
                    // "Any decimal number between 1 and 32,767."
                    return match count.parse::<u16>() {
                        Ok(count) if (1..=32_767).contains(&count) => self.monitor(Some(count)),
                        _ => unknown(),
                    };
                }
                for (name, mask) in [("ATCM", true), ("ATCF", false)] {
                    if let Some(digits) = compact.strip_prefix(name) {
                        return match (digits.len(), u32::from_str_radix(digits, 16)) {
                            (3 | 8, Ok(value)) => {
                                self.hardware = Some(match (mask, self.hardware) {
                                    (true, set) => (value, set.map_or(0, |(_, pattern)| pattern)),
                                    (false, set) => {
                                        (set.map_or(0x1FFF_FFFF, |(mask, _)| mask), value)
                                    }
                                });
                                // Setting the hardware filter switches automatic
                                // filtering off.
                                self.automatic_filter = false;
                                ok()
                            }
                            _ => unknown(),
                        };
                    }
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
        if !self.passes_hardware_filter(id) {
            return false;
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

    /// `STM`: monitors the bus with the filters as they are, until `count` frames have
    /// been printed if a count is given, and otherwise until a character stops it.
    fn monitor(&mut self, count: Option<u16>) -> Vec<String> {
        if !self
            .protocol
            .is_some_and(|preset| RAW_PRESETS.contains(&preset))
        {
            return vec!["?".into()];
        }
        let started = self.clock;
        if let Some(after) = self.restart_in_request.take() {
            self.restart_due = Some(started + after);
        }
        let mut traffic = self.traffic.clone();
        traffic.sort_by_key(|frame| frame.at);
        let mut output: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
        let mut acknowledgements = VecDeque::new();
        // When the serial line has carried away everything printed so far.
        let mut line_free = started;
        let mut printed = 0;
        let mut ended = None;
        let mut ends_batch = false;
        for frame in &traffic {
            let arrives = started + frame.at;
            if self.monitor_mode == 1 {
                acknowledgements.push_back(arrives);
            }
            if !self.passes(frame) {
                continue;
            }
            let mut line = self.raw_frame_line(frame);
            if frame.damaged {
                line.push_str(if self.spaces {
                    " <RX ERROR"
                } else {
                    "<RX ERROR"
                });
            }
            line.push('\r');
            // What is still waiting for the serial line when this frame arrives.
            let waiting = line_free.saturating_duration_since(arrives).as_nanos()
                / STREAM_BYTE_TIME.as_nanos();
            let at = arrives.max(line_free);
            if waiting as usize + line.len() > self.monitor_buffer {
                output.push_back((at, b"BUFFER FULL\r".to_vec()));
                if self.buffer_full_ends_monitoring {
                    ends_batch = self.ends_a_batch("BUFFER FULL");
                    ended = Some(at);
                    break;
                }
                line_free = arrives;
                continue;
            }
            line_free = at + STREAM_BYTE_TIME * line.len() as u32;
            output.push_back((line_free, line.into_bytes()));
            printed += 1;
            if count.is_some_and(|count| printed == usize::from(count)) {
                ended = Some(line_free);
                break;
            }
        }
        // The empty line that ends the answer, when the adapter ends by itself.
        output.extend(ended.map(|at| (at, b"\r".to_vec())));
        self.listening = Some(Listening {
            command: String::new(),
            output,
            transmissions: VecDeque::new(),
            singles: Vec::new(),
            endless: ended.is_none(),
            ends_batch,
            monitoring: true,
            acknowledgements,
            deaf_to_a_stop_until: started + self.monitor_turnaround,
        });
        Vec::new()
    }

    /// Whether a frame with this identifier gets past the CAN hardware filter, which
    /// every received frame meets first. In its default state the filter is set from
    /// the protocol: open on an ISO 15765 preset, closed on an ISO 11898 one.
    fn passes_hardware_filter(&self, id: u32) -> bool {
        match self.hardware {
            Some((mask, pattern)) => id & mask == pattern & mask,
            None => !self
                .protocol
                .is_some_and(|preset| RAW_PRESETS.contains(&preset)),
        }
    }

    /// The protocol preset the adapter has stored, which a restart comes back on.
    pub fn stored_preset(&self) -> Option<u8> {
        self.stored_protocol
    }

    /// Whether the adapter is monitoring a bus.
    pub fn is_monitoring(&self) -> bool {
        self.listening.as_ref().is_some_and(|l| l.monitoring)
    }

    /// Whether the CAN hardware filter is in its default state, set from the protocol.
    pub fn hardware_filter_is_default(&self) -> bool {
        self.hardware.is_none()
    }

    /// Whether a frame on the bus reaches the serial port of a monitoring adapter: it
    /// has to pass the CAN hardware filter, which compares the identifier, and then one
    /// of the pass filters, which compare the first bytes of the frame.
    fn passes(&self, frame: &Traffic) -> bool {
        if self.ignore_filters {
            return true;
        }
        if !self.passes_hardware_filter(frame.id) {
            return false;
        }
        let mut bytes = if frame.extended {
            frame.id.to_be_bytes().to_vec()
        } else {
            (frame.id as u16).to_be_bytes().to_vec()
        };
        bytes.extend_from_slice(&frame.data);
        self.pass_filters.iter().any(|(pattern, mask)| {
            bytes.len() >= pattern.len()
                && (0..pattern.len()).all(|at| bytes[at] & mask[at] == pattern[at] & mask[at])
        })
    }

    /// A frame as a monitoring adapter prints it with the current settings: the
    /// identifier and the length digit if headers are on, then every data byte.
    fn raw_frame_line(&self, frame: &Traffic) -> String {
        let mut fields: Vec<String> = Vec::new();
        if self.headers && frame.extended {
            fields.extend(
                frame
                    .id
                    .to_be_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02X}")),
            );
        } else if self.headers {
            fields.push(format!("{:03X}", frame.id));
        }
        if self.headers && self.length_digit {
            fields.push(format!("{:X}", frame.data.len()));
        }
        fields.extend(frame.data.iter().map(|byte| format!("{byte:02X}")));
        fields.join(if self.spaces { " " } else { "" })
    }

    /// What the adapter answers to a request for `data` when it has no protocol or no
    /// bus. With no protocol it searches for one with the request, which is recorded, and
    /// the search finds nothing.
    fn not_connected(&mut self, data: &[u8]) -> Option<Vec<String>> {
        if self.protocol.is_none() {
            self.searches.push(data.to_vec());
            return Some(vec!["SEARCHING...".into(), "UNABLE TO CONNECT".into()]);
        }
        // The adapter tries to transmit, which opens the protocol.
        self.open_protocol();
        if self.bus.is_none() {
            return Some(vec!["CAN ERROR".into()]);
        }
        None
    }

    /// A request typed as two or more hex digits. It goes out on the header set with
    /// `ATSH`, as one frame, or segmented if it is longer and `STCSEGT 1` has been sent.
    fn request(&mut self, digits: &str) -> Vec<String> {
        // One digit is not a request. An odd number of digits is a request followed by the
        // number of responses to wait for, which is not acted on here.
        if digits.len() == 1 {
            return vec!["?".into()];
        }
        let digits = &digits[..digits.len() - digits.len() % 2];
        let Some(payload) = hex_bytes(digits) else {
            return vec!["?".into()];
        };
        if let Some(reply) = self.not_connected(&payload) {
            return reply;
        }
        if self.on_a_raw_preset() {
            return self.send_raw(self.header(), payload, None);
        }
        if payload.len() > 7 && !self.segment_transmit {
            return vec!["?".into()];
        }
        self.send(self.header(), payload, None)
    }

    /// `STPX`: a message given with its own parameters, each a letter, a colon and a
    /// value, separated by commas. Segmentation is on for this message whatever `STCSEGT`
    /// says. Modelled: `h` (the header, in place of the one set with `ATSH`), `d` (the
    /// data) and `t` (the response timeout in milliseconds, in place of the one set with
    /// `STPTO`). Not modelled, and answered `?` here: `l` (the data follows at a `DATA>`
    /// prompt), `r`, `x` and `f`.
    fn send_arbitrary_message(&mut self, parameters: &str) -> Vec<String> {
        let unknown = vec!["?".to_string()];
        let mut header = None;
        let mut data = None;
        let mut timeout = None;
        for parameter in parameters.split(',') {
            let Some((name, value)) = parameter.split_once(':') else {
                return unknown;
            };
            match name {
                "H" => {
                    header = match (value.len(), u32::from_str_radix(value, 16)) {
                        (3, Ok(id)) if id <= 0x7FF => Some(id),
                        (8, Ok(id)) if id <= 0x1FFF_FFFF => Some(id),
                        _ => return unknown,
                    }
                }
                "D" => match hex_bytes(value) {
                    Some(bytes) if bytes.len() <= LONGEST_MESSAGE => data = Some(bytes),
                    _ => return unknown,
                },
                "T" => match value.parse::<u64>() {
                    Ok(ms) if (1..=65_535).contains(&ms) => {
                        timeout = Some(Duration::from_millis(ms))
                    }
                    _ => return unknown,
                },
                _ => return unknown,
            }
        }
        let Some(data) = data else {
            return unknown;
        };
        if let Some(reply) = self.not_connected(&data) {
            return reply;
        }
        if self.on_a_raw_preset() {
            return self.send_raw(header.unwrap_or(self.header()), data, timeout);
        }
        self.send(header.unwrap_or(self.header()), data, timeout)
    }

    /// Puts `data` on the bus of an ISO 11898 preset on `header`, as it is given, and
    /// listens for answers for `response_timeout` if one is given and for the adapter's
    /// own otherwise. Nothing is treated as ISO 15765, unless a test has turned on one
    /// of the readings of CAN formatting.
    fn send_raw(
        &mut self,
        header: u32,
        data: Vec<u8>,
        response_timeout: Option<Duration>,
    ) -> Vec<String> {
        let window = response_timeout.unwrap_or(self.response_timeout);
        let started = self.clock;
        if let Some(after) = self.restart_in_request.take() {
            self.restart_due = Some(started + after);
        }
        // The frames as they go on the bus: the bytes cut every eight, a millisecond
        // apart.
        let mut message = data;
        if self.raw_transmit_adds_pci {
            message.insert(0, message.len() as u8);
        }
        let mut on_the_wire: Vec<Vec<u8>> = message.chunks(8).map(<[u8]>::to_vec).collect();
        if self.raw_transmit_pads {
            for frame in &mut on_the_wire {
                frame.resize(8, 0x00);
            }
        }
        let gap = Duration::from_millis(1);
        let sent = started + gap * (on_the_wire.len() as u32 - 1);
        let transmissions: VecDeque<(Instant, u32, Vec<u8>)> = on_the_wire
            .iter()
            .enumerate()
            .map(|(index, frame)| (started + gap * index as u32, header, frame.clone()))
            .collect();

        // What is on the bus afterwards: the answer of a unit that takes the frame, and
        // the traffic of other nodes, of both identifier lengths.
        let mut arrivals: Vec<Traffic> = Vec::new();
        if let [frame] = &on_the_wire[..] {
            for unit in &self.raw_units {
                if unit.extended != self.extended() || unit.listens_on != header {
                    continue;
                }
                if let Some((_, answer)) = unit
                    .answers
                    .iter()
                    .find(|(request, _)| frame.starts_with(request))
                {
                    arrivals.extend(answer.iter().map(|(at, data)| Traffic {
                        at: *at,
                        extended: unit.extended,
                        id: unit.answers_on,
                        data: data.clone(),
                        damaged: false,
                    }));
                }
            }
        }
        let short = self.chatter.iter().map(|(id, data)| (false, *id, data));
        let long = self
            .chatter_extended
            .iter()
            .map(|(id, data)| (true, *id, data));
        arrivals.extend(short.chain(long).map(|(extended, id, data)| Traffic {
            at: Duration::ZERO,
            extended,
            id,
            data: data.clone(),
            damaged: false,
        }));
        arrivals.sort_by_key(|frame| frame.at);
        // Every frame goes through the hardware filter and then to the pass filters.
        arrivals.retain(|frame| self.passes(frame));
        if self.raw_answers == RawAnswers::InvalidPciIgnored {
            arrivals.retain(|frame| match frame.data.first() {
                Some(first) if first >> 4 == 0 => {
                    (1..=7).contains(first) && frame.data.len() > usize::from(*first)
                }
                Some(first) => first >> 4 <= 3,
                None => false,
            });
        }

        // The adapter listens until a wait runs out. With adaptive timing off the wait
        // after a frame is the whole timeout of the message.
        let wait_after_a_frame = match (self.adaptive_timing, self.measured.iter().max()) {
            (0, _) | (_, None) => window,
            (mode, Some(longest)) => {
                let buffered = if mode == 1 {
                    *longest * 3 / 2
                } else {
                    *longest * 5 / 4
                };
                buffered.min(window)
            }
        };
        let mut closes = window;
        let mut heard: Vec<Traffic> = Vec::new();
        let mut longest_gap = Duration::ZERO;
        for frame in arrivals {
            if frame.at > closes {
                continue;
            }
            let previous = heard.last().map_or(Duration::ZERO, |frame| frame.at);
            longest_gap = longest_gap.max(frame.at - previous);
            closes = frame.at.saturating_add(wait_after_a_frame);
            heard.push(frame);
        }
        if !heard.is_empty() {
            self.measured.push_back(longest_gap);
            if self.measured.len() > ADAPTIVE_MEMORY {
                self.measured.pop_front();
            }
        }

        let separator = if self.spaces { " " } else { "" };
        let mut lines: Vec<String> = heard
            .iter()
            .map(|frame| {
                let mut fields: Vec<String> = Vec::new();
                if self.headers && frame.extended {
                    fields.extend(
                        frame
                            .id
                            .to_be_bytes()
                            .iter()
                            .map(|byte| format!("{byte:02X}")),
                    );
                } else if self.headers {
                    fields.push(format!("{:03X}", frame.id));
                }
                if self.headers && self.length_digit {
                    fields.push(format!("{:X}", frame.data.len()));
                }
                let omitted = usize::from(self.raw_answers == RawAnswers::PciOmitted);
                let printed = frame.data.get(omitted..).unwrap_or(&[]);
                fields.extend(printed.iter().map(|byte| format!("{byte:02X}")));
                fields.join(separator)
            })
            .collect();
        if let (Some(suffix), Some(last)) = (self.fault_suffix, lines.last_mut()) {
            last.push_str(separator);
            last.push_str(suffix);
        }
        let mut output: VecDeque<(Instant, Vec<u8>)> = heard
            .iter()
            .zip(&lines)
            .map(|(frame, line)| (sent + frame.at, format!("{line}\r").into_bytes()))
            .collect();
        let mut ending = String::new();
        if let Some(fault) = self.fault_line {
            ending = format!("{fault}\r");
        } else if lines.is_empty() {
            ending = "NO DATA\r".into();
        }
        ending.push('\r');
        let ends_batch = self
            .fault_line
            .is_some_and(|fault| self.ends_a_batch(fault))
            || lines.last().is_some_and(|line| self.ends_a_batch(line));
        let end = sent.checked_add(closes);
        output.extend(end.map(|end| (end, ending.into_bytes())));
        self.listening = Some(Listening {
            command: String::new(),
            output,
            transmissions,
            singles: Vec::new(),
            endless: end.is_none(),
            ends_batch,
            monitoring: false,
            acknowledgements: VecDeque::new(),
            deaf_to_a_stop_until: self.clock,
        });
        self.transmit_due(self.clock);
        Vec::new()
    }

    /// The control unit that takes a first frame sent on `header`: one that is addressed
    /// by its own request identifier. A first frame on the functional address is answered
    /// by nobody.
    fn receiver_of_first_frame(&self, header: u32) -> Option<&Ecu> {
        self.bus.as_ref()?.iter().find(|ecu| {
            !self.extended_addressing && ecu.extended == self.extended() && ecu.request_id == header
        })
    }

    /// Sends `payload`, which is longer than one frame, on `header` as a first frame and
    /// consecutive frames, as far as the control unit's flow control frames allow.
    fn segment(&self, header: u32, payload: &[u8]) -> Segmented {
        let mut first = vec![0x10 | (payload.len() >> 8) as u8, payload.len() as u8];
        first.extend_from_slice(&payload[..6]);
        let consecutive: Vec<Vec<u8>> = payload[6..]
            .chunks(7)
            .enumerate()
            .map(|(index, chunk)| {
                let mut data = vec![0x20 | ((index + 1) & 0x0F) as u8];
                data.extend_from_slice(chunk);
                data.resize(8, 0x00);
                data
            })
            .collect();
        let mut sent = vec![(Duration::ZERO, first)];
        let mut flow_control = Vec::new();
        let unit = self.receiver_of_first_frame(header);
        let mut now = Duration::ZERO;
        let mut next = 0;
        let mut block = 0;
        loop {
            let mut waits = match unit.map(|unit| unit.reception) {
                Some(Reception::Waits { block: at, waits }) if at == block => waits,
                _ => 0,
            };
            // The wait for the flow control frame that lets this block go ahead.
            let unit = loop {
                let answering = unit.filter(|unit| match unit.reception {
                    Reception::StopsAfter(blocks) => block < blocks,
                    _ => true,
                });
                let status = match answering.map(|unit| unit.reception) {
                    _ if waits > 0 => 1,
                    Some(Reception::Overflow) => 2,
                    _ => 0,
                };
                let frame = answering.map(|unit| {
                    let mut data = vec![0x30 | status, unit.block_size, unit.separation];
                    data.resize(8, 0x55);
                    (unit, data)
                });
                // The adapter acts on a flow control frame that arrives in time, passes
                // its filters and comes from the identifier paired with the header.
                let heard = frame.filter(|(unit, data)| {
                    unit.flow_control_after <= FLOW_CONTROL_TIMEOUT
                        && self.accepts(unit.extended, unit.response_id, data)
                        && self.flow_control_id(unit.extended, unit.response_id) == Some(header)
                });
                let Some((unit, data)) = heard else {
                    let end = SegmentedEnd::NoFlowControl(now + FLOW_CONTROL_TIMEOUT);
                    return Segmented {
                        sent,
                        flow_control,
                        end,
                    };
                };
                now += unit.flow_control_after;
                flow_control.push((now, data));
                match status {
                    0 => break unit,
                    1 => waits -= 1,
                    _ => {
                        return Segmented {
                            sent,
                            flow_control,
                            end: SegmentedEnd::Overflow(now),
                        }
                    }
                }
            };
            let in_block = match unit.block_size {
                0 => usize::MAX,
                size => usize::from(size),
            };
            for index in 0..in_block {
                if index > 0 {
                    now += separation_time(unit.separation);
                }
                sent.push((now, consecutive[next].clone()));
                next += 1;
                if next == consecutive.len() {
                    return Segmented {
                        sent,
                        flow_control,
                        end: SegmentedEnd::Delivered(now),
                    };
                }
            }
            block += 1;
        }
    }

    /// A received frame as the adapter prints it with the current settings.
    fn frame_line(&self, extended: bool, id: u32, data: &[u8]) -> String {
        let mut fields: Vec<String> = Vec::new();
        if self.headers && extended {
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
            data
        };
        fields.extend(printed.iter().map(|byte| format!("{byte:02X}")));
        fields.join(if self.spaces { " " } else { "" })
    }

    /// Puts `payload` on the bus on `header` and listens for the answers, for
    /// `response_timeout` if one is given and for the adapter's own otherwise.
    fn send(
        &mut self,
        header: u32,
        payload: Vec<u8>,
        response_timeout: Option<Duration>,
    ) -> Vec<String> {
        // A timeout given with the message stands in place of the adapter's own.
        let response_timeout = response_timeout.unwrap_or(self.response_timeout);
        let started = self.clock;
        if let Some(after) = self.restart_in_request.take() {
            self.restart_due = Some(started + after);
        }
        let mut transmissions: Vec<(Instant, u32, Vec<u8>)> = Vec::new();
        // The lines printed while the request is transmitted, with their times.
        let mut output: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
        // When the request is on the bus in full.
        let mut sent = started;
        // The messages a control unit reads from the frames, and how many of the frames
        // it reads as the first frame of a longer message.
        let mut heard: Vec<Vec<u8>> = Vec::new();
        let mut first_frames = 0;
        // The messages of several frames that the unit addressed by `header` put
        // together from them.
        let mut completed: Vec<Vec<u8>> = Vec::new();
        if let RequestFraming::None { padding } = self.request_framing {
            let gap = Duration::from_millis(1);
            for (index, chunk) in payload.chunks(8).enumerate() {
                let mut frame = chunk.to_vec();
                if let Some(padding) = padding {
                    frame.resize(8, padding);
                }
                sent = started + gap * index as u32;
                // What ISO 15765-2 has a receiver make of the first byte.
                let length = usize::from(frame[0] & 0x0F);
                let in_progress = self.receiving.iter().position(|(id, _)| *id == header);
                match frame[0] >> 4 {
                    0 if (1..=7).contains(&length) && frame.len() > length => {
                        // A new message ends one that was being received.
                        self.receiving.retain(|(id, _)| *id != header);
                        heard.push(frame[1..=length].to_vec());
                    }
                    1 if frame.len() == 8 && (length << 8 | usize::from(frame[1])) >= 8 => {
                        self.receiving.retain(|(id, _)| *id != header);
                        first_frames += 1;
                        self.receiving.push((
                            header,
                            Receiving {
                                announced: length << 8 | usize::from(frame[1]),
                                data: frame[2..].to_vec(),
                                next: 1,
                                until: sent + CONSECUTIVE_FRAME_TIMEOUT,
                            },
                        ));
                    }
                    2 => match in_progress {
                        Some(at)
                            if sent <= self.receiving[at].1.until
                                && frame[0] & 0x0F == self.receiving[at].1.next =>
                        {
                            let message = &mut self.receiving[at].1;
                            message.data.extend_from_slice(&frame[1..]);
                            message.next = (message.next + 1) & 0x0F;
                            message.until = sent + CONSECUTIVE_FRAME_TIMEOUT;
                            if message.data.len() >= message.announced {
                                let (_, mut message) = self.receiving.remove(at);
                                message.data.truncate(message.announced);
                                completed.push(message.data);
                            }
                        }
                        // Out of sequence or too late: the message is given up. With
                        // none in progress the frame means nothing.
                        _ => {
                            self.receiving.retain(|(id, _)| *id != header);
                            self.frames_ignored_by_units += 1;
                        }
                    },
                    // A flow control frame means something only to a unit that is
                    // waiting for one from this identifier, and none is: a unit waits
                    // for the adapter's flow control frame only inside the request it
                    // is answering. Every other first byte is a single frame with a
                    // length to ignore, a first frame too short, or a reserved type.
                    _ => self.frames_ignored_by_units += 1,
                }
                transmissions.push((sent, header, frame));
            }
        } else if payload.len() <= 7 {
            let mut on_the_wire = vec![payload.len() as u8];
            on_the_wire.extend_from_slice(&payload);
            on_the_wire.resize(8, 0x00);
            transmissions.push((started, header, on_the_wire));
            heard.push(payload.clone());
        } else {
            let segmented = self.segment(header, &payload);
            transmissions.extend(
                segmented
                    .sent
                    .into_iter()
                    .map(|(at, data)| (started + at, header, data)),
            );
            if self.print_request_flow_control {
                let unit = self.receiver_of_first_frame(header);
                for (at, data) in &segmented.flow_control {
                    let unit = unit.expect("a flow control frame has a sender");
                    let line = self.frame_line(unit.extended, unit.response_id, data);
                    output.push_back((started + *at, format!("{line}\r").into_bytes()));
                }
            }
            let failed = match segmented.end {
                SegmentedEnd::Delivered(at) => {
                    sent = started + at;
                    None
                }
                SegmentedEnd::NoFlowControl(at) => Some((Some(at), "FC RX TIMEOUT")),
                // Nothing more is sent, and nothing answers a request that was not taken.
                SegmentedEnd::Overflow(at) => Some((at.checked_add(response_timeout), "NO DATA")),
            };
            if let Some((end, message)) = failed {
                let end = end.and_then(|end| started.checked_add(end));
                output.extend(end.map(|end| (end, format!("{message}\r\r").into_bytes())));
                self.listening = Some(Listening {
                    command: String::new(),
                    output,
                    transmissions: transmissions.into(),
                    singles: Vec::new(),
                    endless: end.is_none(),
                    ends_batch: self.ends_a_batch(message),
                    monitoring: false,
                    acknowledgements: VecDeque::new(),
                    deaf_to_a_stop_until: self.clock,
                });
                self.transmit_due(self.clock);
                return Vec::new();
            }
            heard.push(payload.clone());
        }

        // Each control unit's frames with the time each one arrives. Frames arriving at the
        // same time are interleaved round-robin, as on a real bus.
        let mut per_sender: Vec<Vec<Arrival>> = Vec::new();
        let mut taken: Vec<(u32, Vec<u8>)> = Vec::new();
        for ecu in self.bus.as_ref().unwrap() {
            // With extended addressing on, the frame carries an address byte no unit expects.
            let addressed = !self.extended_addressing
                && ecu.extended == self.extended()
                && (ecu.request_id == header
                    || (ecu.functional && header == self.default_header()));
            if !addressed {
                continue;
            }
            let arrival = |at: Duration, data: Vec<u8>, flow_control: Option<u32>| Arrival {
                at,
                extended: ecu.extended,
                id: ecu.response_id,
                data,
                flow_control,
            };
            // A unit addressed by its own identifier answers what it reads as a first
            // frame with a flow control frame, and waits for frames that never come.
            if ecu.request_id == header {
                let mut data = vec![0x30, ecu.block_size, ecu.separation];
                data.resize(8, 0x55);
                per_sender.push(
                    (0..first_frames)
                        .map(|_| arrival(Duration::ZERO, data.clone(), None))
                        .collect(),
                );
            }
            let assembled = completed.iter().filter(|_| ecu.request_id == header);
            for payload in heard.iter().chain(assembled) {
                taken.push((ecu.response_id, payload.clone()));
                let from_memory = ecu
                    .memory
                    .as_ref()
                    .and_then(|memory| memory.borrow_mut().take(payload, sent));
                let (pending_at, answers_after, response) = match from_memory {
                    Some(answered) => answered,
                    None => {
                        let answer = ecu
                            .answers
                            .iter()
                            .find(|(prefix, _)| payload.starts_with(prefix));
                        let Some((_, response)) = answer else {
                            continue;
                        };
                        (ecu.pending_at.clone(), ecu.answers_after, response.clone())
                    }
                };
                let response = &response;
                let mut frames = Vec::new();
                for at in &pending_at {
                    let mut data = vec![0x03, 0x7F, payload[0], 0x78];
                    data.resize(8, 0x55);
                    frames.push(arrival(*at, data, None));
                }
                let at = answers_after;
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
        }
        self.taken_by_units.extend(taken);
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
        let frame_wait = self.frame_wait(response_timeout);
        let mut closes = response_timeout;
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
                transmissions.push((sent + arrival.at, id, vec![0x30, 0, 0, 0, 0, 0, 0, 0]));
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
            .map(|(_, extended, id, data)| self.frame_line(*extended, *id, data))
            .collect();
        if let (Some(suffix), Some(last)) = (self.fault_suffix, lines.last_mut()) {
            last.push_str(separator);
            last.push_str(suffix);
        }
        output.extend(
            frames
                .iter()
                .zip(&lines)
                .map(|((at, _, _, _), line)| (sent + *at, format!("{line}\r").into_bytes())),
        );
        let mut ending = String::new();
        if let Some(fault) = self.fault_line {
            ending = format!("{fault}\r");
        } else if lines.is_empty() {
            ending = "NO DATA\r".into();
        }
        // The empty line that ends the answer. The prompt, or the rest of a batch,
        // follows when the request is over.
        ending.push('\r');
        let ends_batch = self
            .fault_line
            .is_some_and(|fault| self.ends_a_batch(fault))
            || lines.last().is_some_and(|line| self.ends_a_batch(line));
        let singles = frames
            .into_iter()
            .filter(|(_, _, _, data)| data[0] >> 4 == 0)
            .map(|(at, extended, id, data)| (sent + at, extended, id, data))
            .collect();
        // With an infinite timeout the prompt never comes.
        let end = sent.checked_add(closes);
        output.extend(end.map(|end| (end, ending.into_bytes())));
        transmissions.sort_by_key(|(at, _, _)| *at);
        self.listening = Some(Listening {
            command: String::new(),
            output,
            transmissions: transmissions.into(),
            singles,
            endless: end.is_none(),
            ends_batch,
            monitoring: false,
            acknowledgements: VecDeque::new(),
            deaf_to_a_stop_until: self.clock,
        });
        self.transmit_due(self.clock);
        Vec::new()
    }
}

/// Whether `name`, which a test gave to say which command it means, stands for the
/// command `compact`. A name is the command without spaces. A name of hex digits alone
/// also stands for a message with those data bytes sent with `STPX`, to any identifier.
fn names(name: &str, compact: &str) -> bool {
    name == compact
        || (name.bytes().all(|byte| byte.is_ascii_hexdigit())
            && compact
                .strip_prefix("STPX")
                .and_then(|parameters| parameters.rsplit_once("D:"))
                .is_some_and(|(_, data)| data == name))
}

fn compact(command: &str) -> String {
    command
        .to_uppercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect()
}

/// Whole bytes from an even number of hex digits, at least one byte.
fn hex_bytes(digits: &str) -> Option<Vec<u8>> {
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.is_ascii() {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).ok())
        .collect()
}

/// The time a separation time byte (STmin) stands for in ISO 15765-2: 00 to 7F are
/// milliseconds, F1 to F9 are 100 to 900 microseconds, and the reserved values are taken
/// as the longest, 127 ms.
fn separation_time(byte: u8) -> Duration {
    match byte {
        0x00..=0x7F => Duration::from_millis(u64::from(byte)),
        0xF1..=0xF9 => Duration::from_micros(u64::from(byte - 0xF0) * 100),
        _ => Duration::from_millis(127),
    }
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

/// How long one byte takes on the serial line, in either direction: ten bits at 115200
/// baud.
pub const STREAM_BYTE_TIME: Duration = Duration::from_micros(87);

impl Link for SimLink {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut sim = self.0.borrow_mut();
        if std::mem::take(&mut sim.fail_next_write) || sim.cable_is_pulled() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        }
        sim.written.extend_from_slice(bytes);
        for (index, &byte) in bytes.iter().enumerate() {
            let arrives = sim.clock + STREAM_BYTE_TIME * index as u32;
            sim.arrive(byte, arrives);
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut sim = self.0.borrow_mut();
        if sim.cable_is_pulled() && sim.out.is_empty() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        }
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
            let pulled = sim.cable_pulled_at.filter(|pulled| *pulled <= give_up);
            match sim.next_output() {
                Some(at) if pulled.is_some_and(|pulled| pulled <= at) => {
                    sim.clock = sim.clock.max(pulled.unwrap());
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
                }
                None if pulled.is_some() => {
                    sim.clock = sim.clock.max(pulled.unwrap());
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
                }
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

    // ---- batched commands, and what a line does on the adapter's defaults

    /// Sends a line and returns every byte of the reply, prompt included.
    fn bytes(link: &mut SimLink, line: &str) -> String {
        link.write_all(format!("{line}\r").as_bytes()).unwrap();
        read_raw(link)
    }

    fn read_raw(link: &mut SimLink) -> String {
        let started = link.now();
        let mut reply = Vec::new();
        let mut chunk = [0u8; 64];
        while reply.last() != Some(&b'>') {
            assert!(link.now() - started < Duration::from_secs(100));
            let count = link.read(&mut chunk, Duration::from_secs(1)).unwrap();
            reply.extend_from_slice(&chunk[..count]);
        }
        String::from_utf8(reply).unwrap()
    }

    /// An adapter fresh from a reset with echo turned off, so that replies show only what
    /// the adapter answers.
    fn quiet() -> SimLink {
        let mut link = SimLink::new(Sim::new());
        run(&mut link, "ATE0");
        link
    }

    #[test]
    fn a_batch_is_answered_as_the_real_adapter_answered_it() {
        let mut link = quiet();
        assert_eq!(bytes(&mut link, "STBC 1"), "OK\r\r>");
        // Recorded from an OBDLink EX with no bus attached, byte for byte.
        link.0
            .borrow_mut()
            .overrides
            .push(("ATRV".into(), vec!["0.0V".into()]));
        for (line, reply) in [
            ("ATSS", "OK\r\r>"),
            ("ATSS|ATSS", "OK\r\r|OK\r\r>"),
            ("STP 33|ATSS", "OK\r\r|OK\r\r>"),
            (
                "ATSH 7DF|STCAF 0|STFAC|STCFCPC|STFFCA 7E8, 7F8|ATSS",
                "OK\r\r|OK\r\r|OK\r\r|OK\r\r|OK\r\r|OK\r\r>",
            ),
            ("STI|ATSS", "STN2232 v5.13.1\r\r|OK\r\r>"),
            ("ATRV|ATSS", "0.0V\r\r|OK\r\r>"),
            // The batch goes on after a bus error, and stops at an unknown command.
            ("STPX h:7DF, d:0100|ATSS", "CAN ERROR\r\r|OK\r\r>"),
            ("BOGUS|ATSS", "?\r\r>"),
            ("ATSS|BOGUS|ATSS", "OK\r\r|?\r\r>"),
            // A single command is answered as it is with batching off.
            ("ATI", "ELM327 v1.4b\r\r>"),
            ("STPX h:7E0, d:22F190", "CAN ERROR\r\r>"),
            ("22F190", "CAN ERROR\r\r>"),
        ] {
            assert_eq!(bytes(&mut link, line), reply, "{line}");
        }
        assert!(link.0.borrow().transmitted.is_empty());
    }

    #[test]
    fn with_batching_off_a_line_with_a_separator_is_refused_whole() {
        // After a reset: echo on, batching off. Each line was echoed and answered `?` by
        // the real adapter, and nothing was sent.
        let mut link = adapter(&[], 0);
        run(&mut link, "ATSH 7E0");
        run(&mut link, "ATWS");
        for line in [
            "ATSS|ATSS",
            "STPX h:7DF, d:0100|ATSS",
            "|ATSS",
            "STBC",
            "0100|ATSS",
            "ATSH 7E0|0100",
            "0100|",
            "ATE0|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), format!("{line}\r?\r\r>"), "{line}");
        }
        assert!(transmitted(&link).is_empty());
        // Nothing in a refused line was run: echo is still on.
        assert_eq!(bytes(&mut link, "ATI"), "ATI\rELM327 v1.4b\r\r>");
        // Batching is off again after every reset, warm or not.
        for reset in ["ATWS", "ATZ"] {
            run(&mut link, "STBC 1");
            assert_eq!(run(&mut link, "ATSS|ATSS").0, ["ATSS|ATSS", "OK", "|OK"]);
            run(&mut link, reset);
            assert_eq!(run(&mut link, "ATSS|ATSS").0, ["ATSS|ATSS", "?"]);
        }
        run(&mut link, "STBC 1");
        assert_eq!(run(&mut link, "STBC 0").0, ["STBC 0", "OK"]);
        assert_eq!(run(&mut link, "ATSS|ATSS").0, ["ATSS|ATSS", "?"]);
        // A device without the ST commands has no batching to turn on.
        link.0.borrow_mut().is_stn = false;
        assert_eq!(run(&mut link, "STBC 1").0, ["STBC 1", "?"]);
    }

    #[test]
    fn the_ends_of_a_line_do_on_defaults_what_they_did_on_the_real_adapter() {
        // No bus: a line that is sent ends in `CAN ERROR`, a refused one in `?`.
        let mut link = SimLink::new(Sim::new());
        run(&mut link, "STP 33");
        run(&mut link, "ATWS");
        for (line, answer) in [
            ("", "?"),
            ("S", "?"),
            ("SS", "?"),
            ("TSS", "?"),
            ("90|ATSS", "?"),
            ("F8|ATSS", "?"),
            ("100|ATSS", "?"),
            (", 7F8|ATSS", "?"),
            ("h:7DF, d:0100|ATSS", "?"),
            // A single digit is not sent. An odd number of digits is: the last one is
            // the number of responses to wait for.
            ("0", "?"),
            ("01001", "CAN ERROR"),
            ("0100", "CAN ERROR"),
            ("0100,", "?"),
            ("0100:", "?"),
            ("0100|", "?"),
            ("D:0100", "?"),
            ("7E8,7FF", "?"),
        ] {
            assert_eq!(
                bytes(&mut link, line),
                format!("{line}\r{answer}\r\r>"),
                "{line:?}"
            );
        }
        // On a bus, what is sent is the digits without the count.
        let mut link = adapter(&[], 0);
        run(&mut link, "ATWS");
        run(&mut link, "BC 1");
        run(&mut link, "C 1");
        run(&mut link, "22F1001");
        assert_eq!(
            transmitted(&link),
            [
                (0x7DF, hex("01BC000000000000")),
                (0x7DF, hex("01C1000000000000")),
                (0x7DF, hex("0322F10000000000")),
            ]
        );
        for refused in ["1", "E", "0|", "1|ATSS"] {
            run(&mut link, refused);
        }
        assert!(transmitted(&link).is_empty());
    }

    #[test]
    fn a_request_in_a_batch_is_followed_by_the_rest_when_it_is_over() {
        let mut link = adapter(&[], 50);
        run(&mut link, "ATS0");
        run(&mut link, "STBC 1");
        // The answer after 50 ms, the response timeout, and then the no-op at once.
        link.write_all(b"STPX h:7E0, d:22F100|ATSS\r").unwrap();
        let started = link.now();
        assert_eq!(read_raw(&mut link), "7E80362F10055555555\r\r|OK\r\r>");
        assert_eq!(link.now() - started, ms(152));
        // Nothing answers: `NO DATA` does not end a batch.
        assert_eq!(
            bytes(&mut link, "STPX h:7E0, d:22F1FF|ATSS"),
            "NO DATA\r\r|OK\r\r>"
        );
        // Two requests in one line, each on the header it names.
        assert_eq!(
            bytes(&mut link, "STPX h:7E0, d:22F100|STPX h:7E1, d:22F100|ATSS"),
            "7E80362F10055555555\r\r|NO DATA\r\r|OK\r\r>"
        );
        assert_eq!(
            transmitted(&link)
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            [0x7E0, 0x7E0, 0x7E0, 0x7E1]
        );
        // A character while the request runs stops it, and the rest of the line with it.
        run(&mut link, "STPTO 5000");
        link.write_all(b"STPX h:7E0, d:22F100|ATSS\r").unwrap();
        pass(&link, 60);
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "7E80362F10055555555\rSTOPPED\r\r>");
        assert_eq!(bytes(&mut link, "ATI|ATSS"), "ELM327 v1.4b\r\r|OK\r\r>");
    }

    #[test]
    fn an_error_message_ends_a_batch_unless_a_test_says_otherwise() {
        // The manual: every error message but `NO DATA` ends the batch.
        let request = format!("STPX h:7E1, d:{SIX}|ATSS");
        let mut link = adapter(&[], 0);
        run(&mut link, "STBC 1");
        assert_eq!(run(&mut link, &request).0, ["FC RX TIMEOUT"]);
        link.0.borrow_mut().fault_line = Some("BUFFER FULL");
        assert_eq!(
            run(&mut link, "STPX h:7E0, d:22F100|ATSS").0,
            [ANSWER, "BUFFER FULL"]
        );
        link.0.borrow_mut().fault_line = None;
        link.0.borrow_mut().fault_suffix = Some("<RX ERROR");
        assert_eq!(
            run(&mut link, "STPX h:7E0, d:22F100|ATSS").0,
            [format!("{ANSWER} <RX ERROR")]
        );
        // With the batch going on after them, as it does after `CAN ERROR`.
        link.0.borrow_mut().errors_end_a_batch = false;
        assert_eq!(
            run(&mut link, "STPX h:7E0, d:22F100|ATSS").0,
            [format!("{ANSWER} <RX ERROR").as_str(), "|OK"]
        );
        link.0.borrow_mut().fault_suffix = None;
        assert_eq!(run(&mut link, &request).0, ["FC RX TIMEOUT", "|OK"]);
        // An unknown command ends it either way.
        assert_eq!(run(&mut link, "BOGUS|ATSS").0, ["?"]);
        // A reset in a batch loses the rest of it.
        assert_eq!(run(&mut link, "ATWS|ATSS").0, ["ELM327 v1.4b"]);
        assert_eq!(run(&mut link, "ATSS|ATSS").0, ["ATSS|ATSS", "?"]);
    }

    #[test]
    fn an_empty_line_repeats_the_line_before_it_batch_or_not() {
        let mut link = quiet();
        run(&mut link, "STBC 1");
        assert_eq!(bytes(&mut link, "ATRV|ATSS"), "12.6V\r\r|OK\r\r>");
        assert_eq!(bytes(&mut link, ""), "12.6V\r\r|OK\r\r>");
        assert_eq!(
            link.0.borrow().log,
            ["ATE0", "STBC 1", "ATRV|ATSS", "ATRV|ATSS"]
        );
        // A reset forgets the line before.
        run(&mut link, "ATWS");
        assert_eq!(bytes(&mut link, ""), "\r?\r\r>");
    }

    #[test]
    fn the_power_save_summary_is_printed_as_the_real_adapter_printed_it() {
        let mut link = quiet();
        let reply = bytes(&mut link, "STSLCS");
        let lines: Vec<&str> = reply.trim_end_matches("\r\r>").split('\r').collect();
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[0], "CTRL MODE:  NATIVE");
        assert_eq!(lines[2], "UART SLEEP: OFF, 1200 s");
        // One of its lines has the prompt character in it.
        assert_eq!(lines[8], "VL WAKE:    OFF, >13.20V FOR 1 s");
        link.0.borrow_mut().is_stn = false;
        assert_eq!(bytes(&mut link, "STSLCS"), "?\r\r>");
    }

    #[test]
    fn a_restarting_adapter_reads_a_line_from_the_first_byte_that_arrives_after_it_is_deaf() {
        let line = "STPX h:7E0, d:22F100|ATSS";
        for lost in 0..=line.len() + 1 {
            let mut link = adapter(&[], 0);
            run(&mut link, "STBC 1");
            let number = link.0.borrow().lines_written();
            link.0.borrow_mut().restart_at = Some((number, 0, STREAM_BYTE_TIME * lost as u32));
            link.write_all(format!("{line}\r").as_bytes()).unwrap();
            if lost > line.len() {
                // Not even the carriage return arrived: the adapter has nothing to answer.
                let mut chunk = [0u8; 8];
                assert_eq!(link.read(&mut chunk, ms(500)).unwrap(), 0);
                continue;
            }
            // Echo is back on, so the reply shows exactly what the adapter read. All of it
            // is refused but the no-op, which does nothing.
            let answer = match &line[lost..] {
                "ATSS" => "OK",
                _ => "?",
            };
            assert_eq!(
                read_raw(&mut link),
                format!("{}\r{answer}\r\r>", &line[lost..]),
                "{lost} bytes lost"
            );
            assert!(transmitted(&link).is_empty(), "{lost} bytes lost");
        }
        // The same cut in a line of hex digits leaves a request.
        let mut link = adapter(&[], 0);
        let number = link.0.borrow().lines_written();
        link.0.borrow_mut().restart_at = Some((number, 0, STREAM_BYTE_TIME * 2));
        link.write_all(b"221101\r").unwrap();
        assert_eq!(read_raw(&mut link), "1101\rNO DATA\r\r>");
        assert_eq!(transmitted(&link), [(0x7DF, hex("0211010000000000"))]);
    }

    #[test]
    fn a_request_with_no_protocol_selected_starts_a_search_that_is_recorded() {
        // A new adapter: nothing stored, so nothing selected after a reset.
        let mut link = SimLink::new(Sim::new());
        link.0.borrow_mut().bus = Some(Vec::new());
        assert_eq!(
            bytes(&mut link, "0100"),
            "0100\rSEARCHING...\rUNABLE TO CONNECT\r\r>"
        );
        // An odd number of digits: the last one is a count of responses.
        bytes(&mut link, "BC 1");
        bytes(&mut link, "STPX h:7DF, d:0902");
        // Not requests, so no search: a single digit and an unknown command.
        bytes(&mut link, "1");
        bytes(&mut link, "TBC 1");
        assert_eq!(
            link.0.borrow().searches,
            [vec![0x01, 0x00], vec![0xBC], vec![0x09, 0x02]]
        );
        // The frames of a search are not modelled.
        assert!(link.0.borrow().transmitted.is_empty());
        // With a protocol selected a request is sent and no search starts.
        bytes(&mut link, "STP 33");
        bytes(&mut link, "0100");
        assert_eq!(link.0.borrow().searches.len(), 3);
        assert_eq!(transmitted(&link).len(), 1);
    }

    #[test]
    fn an_adapter_that_restarts_by_itself_is_deaf_for_as_long_as_it_is_told_to_be() {
        let mut link = adapter(&[], 0);
        let received = link.0.borrow().log.len();
        link.0.borrow_mut().deaf_for = ms(70);
        link.0.borrow_mut().silent_restart();
        // A line written while it is deaf is lost whole.
        link.write_all(b"ATI\r").unwrap();
        let mut chunk = [0u8; 8];
        assert_eq!(link.read(&mut chunk, ms(500)).unwrap(), 0);
        assert_eq!(link.0.borrow().log.len(), received);
        // One written after that is read whole.
        assert_eq!(bytes(&mut link, "ATI"), "ATI\rELM327 v1.4b\r\r>");
        // One that straddles the end of the deaf time is read from there: here its first
        // two bytes arrive too early.
        link.0.borrow_mut().silent_restart();
        link.0.borrow_mut().pass(ms(70) - STREAM_BYTE_TIME * 2);
        assert_eq!(bytes(&mut link, "ATI"), "I\r?\r\r>");
        // A reset that the adapter was asked for is answered at once.
        pass(&link, 1);
        assert_eq!(bytes(&mut link, "ATWS"), "ATWS\r\r\rELM327 v1.4b\r\r>");
        assert_eq!(bytes(&mut link, "ATI"), "ATI\rELM327 v1.4b\r\r>");
    }

    #[test]
    fn bytes_can_go_missing_from_the_middle_of_a_line() {
        let mut link = adapter(&[], 0);
        run(&mut link, "ATS0");
        run(&mut link, "STBC 1");
        // The command and its identifier are lost: what is left is a line of hex digits
        // and the no-op, which the adapter runs as a batch on the header it has.
        let number = link.0.borrow().lines_written();
        link.0.borrow_mut().lose_from_line = Some((number, 0..14));
        assert_eq!(
            bytes(&mut link, "STPX h:7E0, d:22F100|ATSS"),
            "7E80362F10055555555\r\r|OK\r\r>"
        );
        assert_eq!(link.0.borrow().log.last().unwrap(), "22F100|ATSS");
        assert_eq!(transmitted(&link), [(0x7DF, hex("0322F10000000000"))]);
        // Only the bytes named are lost, and only from that line.
        assert_eq!(bytes(&mut link, "ATI|ATSS"), "ELM327 v1.4b\r\r|OK\r\r>");
    }

    // ---- requests longer than one frame

    /// Service 22 with six identifiers: 13 bytes, a first frame and one consecutive frame.
    const SIX: &str = "22F100F101F102F103F104F105";
    /// The same with sixteen: 33 bytes, a first frame and four consecutive frames.
    const SIXTEEN: &str = "22F100F101F102F103F104F105F106F107F108F109F10AF10BF10CF10DF10EF10F";
    const CONTINUE: &str = "7E8 30 00 00 55 55 55 55 55";

    fn hex(text: &str) -> Vec<u8> {
        hex_bytes(text).unwrap()
    }

    fn unit(link: &SimLink) -> std::cell::RefMut<'_, Ecu> {
        std::cell::RefMut::map(link.0.borrow_mut(), |sim| &mut sim.bus.as_mut().unwrap()[0])
    }

    fn transmitted(link: &SimLink) -> Vec<(u32, Vec<u8>)> {
        std::mem::take(&mut link.0.borrow_mut().transmitted)
    }

    #[test]
    fn a_message_longer_than_one_frame_is_sent_as_a_first_frame_and_consecutive_frames() {
        let mut link = adapter(&[], 10);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
        assert_eq!(lines, [CONTINUE, ANSWER]);
        // The answer 10 ms after the last frame, then the response timeout.
        assert_eq!(took, ms(112));
        assert_eq!(
            transmitted(&link),
            [
                (0x7E0, hex("100D22F100F101F1")),
                (0x7E0, hex("2102F103F104F105")),
            ]
        );

        let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        assert_eq!(lines, [CONTINUE, ANSWER]);
        assert_eq!(
            transmitted(&link),
            [
                (0x7E0, hex("102122F100F101F1")),
                (0x7E0, hex("2102F103F104F105")),
                (0x7E0, hex("22F106F107F108F1")),
                (0x7E0, hex("2309F10AF10BF10C")),
                (0x7E0, hex("24F10DF10EF10F00")),
            ]
        );
    }

    #[test]
    fn the_header_of_a_message_is_the_one_given_or_else_the_one_set_before() {
        let mut link = adapter(&[], 0);
        // No header given and none set: the functional address, where no unit answers a
        // first frame.
        let (lines, took) = run(&mut link, &format!("STPX d:{SIX}"));
        assert_eq!(lines, ["FC RX TIMEOUT"]);
        assert_eq!(took, ms(75));
        assert_eq!(transmitted(&link), [(0x7DF, hex("100D22F100F101F1"))]);

        run(&mut link, "ATSH 7E0");
        run(&mut link, "STFAC");
        run(&mut link, "STFFCA 7E8, 7FF");
        assert_eq!(
            run(&mut link, &format!("STPX d:{SIX}")).0,
            [CONTINUE, ANSWER]
        );
        assert_eq!(transmitted(&link).len(), 2);
        // A header given for one message does not replace the one that was set.
        assert_eq!(
            run(&mut link, &format!("STPX h:7E1, d:{SIX}")).0,
            ["FC RX TIMEOUT"]
        );
        assert_eq!(transmitted(&link), [(0x7E1, hex("100D22F100F101F1"))]);
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        assert_eq!(transmitted(&link)[0].0, 0x7E0);
    }

    #[test]
    fn an_adapter_that_generates_no_control_bytes_sends_a_message_as_it_is_given() {
        let mut link = adapter(&[], 0);
        unit(&link).answers.push((vec![0x04], vec![0x44]));
        for (padding, frame) in [
            (None, vec![0x01, 0x04]),
            (Some(0x00), vec![0x01, 0x04, 0, 0, 0, 0, 0, 0]),
            (
                Some(0xAA),
                vec![0x01, 0x04, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA],
            ),
        ] {
            link.0.borrow_mut().request_framing = RequestFraming::None { padding };
            link.0.borrow_mut().transmitted.clear();
            link.0.borrow_mut().taken_by_units.clear();
            // The unit reads a single frame of one byte: service 04.
            let (lines, _) = run(&mut link, "STPX h:7E0, d:0104");
            assert_eq!(lines, ["7E8 01 44 55 55 55 55 55 55"]);
            assert_eq!(transmitted(&link), [(0x7E0, frame)]);
            assert_eq!(link.0.borrow().taken_by_units, [(0x7E8, vec![0x04])]);
        }
        // A first byte that is no single frame reaches no unit as a message. One that
        // reads as a first frame draws a flow control frame from the unit addressed.
        link.0.borrow_mut().taken_by_units.clear();
        for request in ["0902", "0A", "22F190", "3E00", "2101"] {
            let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{request}"));
            assert_eq!(lines, ["NO DATA"], "{request}");
        }
        let (lines, _) = run(&mut link, "STPX h:7E0, d:1902FF");
        assert_eq!(lines, [CONTINUE]);
        assert!(link.0.borrow().taken_by_units.is_empty());
        // A longer message is cut every eight bytes, with nothing put in front.
        link.0.borrow_mut().transmitted.clear();
        let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
        assert_eq!(lines, ["NO DATA"]);
        let frames = transmitted(&link);
        let bytes: Vec<u8> = frames.iter().flat_map(|(_, frame)| frame.clone()).collect();
        assert_eq!(frames.len(), 2);
        assert!(bytes.starts_with(&hex(SIX)));
        assert!(bytes[hex(SIX).len()..].iter().all(|byte| *byte == 0xAA));
        // The second frame starts with the `03` of identifier F103, which a unit reads
        // as a single frame of three bytes.
        assert_eq!(
            std::mem::take(&mut link.0.borrow_mut().taken_by_units),
            [(0x7E8, vec![0xF1, 0x04, 0xF1])]
        );
        // Frames that read as a message of several frames. A first frame that
        // announces more than can follow is never completed: the consecutive frames
        // are taken in, and nothing comes of them.
        link.0.borrow_mut().taken_by_units.clear();
        link.0.borrow_mut().frames_ignored_by_units = 0;
        run(&mut link, "STPX h:7E0, d:1902FF");
        for consecutive in ["2101", "22F190"] {
            let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{consecutive}"));
            assert_eq!(lines, ["NO DATA"]);
        }
        assert_eq!(link.0.borrow().frames_ignored_by_units, 0);
        // The next one is out of sequence, which ends the message, and after that a
        // consecutive frame and a flow control frame mean nothing.
        for stray in ["22F190", "2101", "3E00", "3000"] {
            let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{stray}"));
            assert_eq!(lines, ["NO DATA"], "{stray}");
        }
        assert_eq!(link.0.borrow().frames_ignored_by_units, 4);
        assert!(link.0.borrow().taken_by_units.is_empty());
        // A first frame that announces ten bytes is completed by one frame in
        // sequence, and the unit has a message that no request was. This is why a long
        // request with a byte `10` in it is not sent unproven.
        run(&mut link, "STPX h:7E0, d:100A2EF190414243");
        run(&mut link, "STPX h:7E0, d:2144454647");
        assert_eq!(
            std::mem::take(&mut link.0.borrow_mut().taken_by_units),
            [(0x7E8, hex("2EF19041424344454647"))]
        );
        // Not if the frame comes after the unit has given the message up, and not on
        // the functional address, where a first frame is addressed to nobody.
        run(&mut link, "STPX h:7E0, d:100A2EF190414243");
        pass(&link, 1500);
        run(&mut link, "STPX h:7E0, d:2144454647");
        run(&mut link, "STPX h:7DF, d:100A2EF190414243");
        run(&mut link, "STPX h:7DF, d:2144454647");
        assert!(link.0.borrow().taken_by_units.is_empty());
        // With the control bytes the same message is the request it was meant to be.
        link.0.borrow_mut().request_framing = RequestFraming::ControlBytes;
        link.0.borrow_mut().transmitted.clear();
        run(&mut link, "STPX h:7E0, d:0104");
        assert_eq!(
            transmitted(&link),
            [(0x7E0, vec![0x02, 0x01, 0x04, 0, 0, 0, 0, 0])]
        );
        assert_eq!(link.0.borrow().taken_by_units, [(0x7E8, vec![0x01, 0x04])]);
    }

    #[test]
    fn a_short_message_goes_out_as_one_frame_and_a_timeout_can_be_given_with_it() {
        let mut link = adapter(&[], 50);
        let (lines, took) = run(&mut link, "STPX h:7E0, d:22F100");
        assert_eq!(lines, [ANSWER]);
        assert_eq!(took, ms(152));
        assert_eq!(transmitted(&link), [(0x7E0, hex("0322F10000000000"))]);
        let (lines, took) = run(&mut link, "STPX h:7E0, d:22F100, t:30");
        assert_eq!(lines, ["NO DATA"]);
        assert_eq!(took, ms(30));
        pass(&link, 50);
        // The timeout given with one message is not kept.
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
    }

    #[test]
    fn message_parameters_that_are_not_modelled_or_malformed_are_refused() {
        let mut link = adapter(&[], 0);
        for bad in [
            "STPX",
            "STPX h:7E0",
            "STPX d:",
            "STPX d:22F",
            "STPX d:22F1ZZ",
            "STPX h:7E, d:22F100",
            "STPX h:800, d:22F100",
            "STPX h:7E0 d:22F100",
            "STPX h:7E0, d:22F100, t:0",
            "STPX h:7E0, d:22F100, t:65536",
            "STPX h:7E0, l:3",
            "STPX h:7E0, d:22F100, r:1",
            "STPX h:7E0, d:22F100, x:F1",
            "STPX h:7E0, d:22F100, f:1",
            "STPX 7E0, 22F100",
        ] {
            assert_eq!(run(&mut link, bad).0, ["?"], "{bad}");
        }
        assert!(transmitted(&link).is_empty());
        let longest = "00".repeat(2048);
        assert_eq!(
            run(&mut link, &format!("STPX h:7E0, d:{longest}00")).0,
            ["?"]
        );
        // Without a bus the message ends as any request does.
        link.0.borrow_mut().bus = None;
        assert_eq!(
            run(&mut link, &format!("STPX h:7E0, d:{SIX}")).0,
            ["CAN ERROR"]
        );
    }

    #[test]
    fn a_request_typed_as_hex_is_segmented_only_with_transmit_segmentation_on() {
        let mut link = adapter(&[], 0);
        run(&mut link, "ATSH 7E0");
        assert_eq!(run(&mut link, SIX).0, ["?"]);
        assert!(transmitted(&link).is_empty());
        assert_eq!(run(&mut link, "STCSEGT 1").0, ["OK"]);
        run(&mut link, "STFAC");
        run(&mut link, "STFFCA 7E8, 7FF");
        assert_eq!(run(&mut link, SIX).0, [CONTINUE, ANSWER]);
        assert_eq!(transmitted(&link).len(), 2);
        // A message sent with its own command leaves the setting as it was.
        assert_eq!(run(&mut link, "STCSEGT 0").0, ["OK"]);
        assert_eq!(
            run(&mut link, &format!("STPX h:7E0, d:{SIX}")).0,
            [CONTINUE, ANSWER]
        );
        assert_eq!(run(&mut link, SIX).0, ["?"]);
        // A reset turns the setting off.
        run(&mut link, "STCSEGT 1");
        run(&mut link, "ATWS");
        run(&mut link, "ATE0");
        assert_eq!(run(&mut link, SIX).0, ["?"]);
    }

    #[test]
    fn consecutive_frames_keep_the_separation_and_block_size_of_the_flow_control_frame() {
        // Four consecutive frames. Milliseconds, then the microsecond values, then a
        // reserved value, which is taken as the longest separation.
        for (separation, gap) in [
            (0x00u8, Duration::ZERO),
            (0x14, ms(20)),
            (0x7F, ms(127)),
            (0xF1, Duration::from_micros(100)),
            (0xF9, Duration::from_micros(900)),
            (0x80, ms(127)),
            (0xFA, ms(127)),
        ] {
            let mut link = adapter(&[], 0);
            *unit(&link) = Ecu::new(0x7E0, 0x7E8)
                .answer(&[0x22, 0xF1, 0x00], &SHORT)
                .receiving(0, separation, 10);
            let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
            let flow_control = format!("7E8 30 00 {separation:02X} 55 55 55 55 55");
            assert_eq!(lines, [flow_control.as_str(), ANSWER], "{separation:02X}");
            // The flow control frame after 10 ms, the first consecutive frame at once and
            // three gaps to the last one, then the response timeout.
            assert_eq!(took, ms(10) + gap * 3 + ms(102), "{separation:02X}");
            assert_eq!(transmitted(&link).len(), 5);
        }

        // Blocks of two: a flow control frame before each block, 10 ms after the frame
        // that came before it.
        let mut link = adapter(&[], 0);
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(2, 5, 10);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        let flow_control = "7E8 30 02 05 55 55 55 55 55";
        assert_eq!(lines, [flow_control, flow_control, ANSWER]);
        assert_eq!(took, ms(10 + 5 + 10 + 5 + 102));

        // Blocks of one: a flow control frame before every consecutive frame.
        let mut link = adapter(&[], 0);
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(1, 0x7F, 10);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        assert_eq!(lines.len(), 5);
        assert_eq!(took, ms(4 * 10 + 102));
    }

    #[test]
    fn frames_go_out_at_their_times_and_an_interruption_stops_the_rest() {
        let mut link = adapter(&[], 0);
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(0, 20, 10);
        link.write_all(format!("STPX h:7E0, d:{SIXTEEN}\r").as_bytes())
            .unwrap();
        // The first frame is out at once.
        assert_eq!(link.0.borrow().transmitted.len(), 1);
        // 10 ms: the flow control frame and the first consecutive frame. 30 ms: the second.
        pass(&link, 35);
        link.write_all(b" ").unwrap();
        assert_eq!(
            read_to_prompt(&mut link),
            ["7E8 30 00 14 55 55 55 55 55", "STOPPED"]
        );
        assert_eq!(
            transmitted(&link),
            [
                (0x7E0, hex("102122F100F101F1")),
                (0x7E0, hex("2102F103F104F105")),
                (0x7E0, hex("22F106F107F108F1")),
            ]
        );
        // Nothing more goes out afterwards.
        pass(&link, 500);
        assert_eq!(run(&mut link, "ATI").0, ["ELM327 v1.4b"]);
        assert!(transmitted(&link).is_empty());
    }

    #[test]
    fn no_flow_control_frame_within_75_ms_ends_the_message() {
        // A unit that never sends one, one that sends it too late, one whose frame the
        // filters do not let through, and one that is not paired with the header.
        type Prepare = fn(&mut SimLink);
        let cases: [(&str, Prepare); 4] = [
            ("never", |link| {
                unit(link).reception = Reception::StopsAfter(0)
            }),
            ("late", |link| unit(link).flow_control_after = ms(76)),
            ("filtered", |link| {
                run(link, "STFAC");
                run(link, "STFFCA 7E9, 7FF");
            }),
            ("not paired", |link| {
                run(link, "STCFCPA 7E0, 7E9");
            }),
        ];
        for (name, prepare) in cases {
            let mut link = adapter(&[], 0);
            prepare(&mut link);
            let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
            assert_eq!(lines, ["FC RX TIMEOUT"], "{name}");
            assert_eq!(took, ms(75), "{name}");
            assert_eq!(
                transmitted(&link),
                [(0x7E0, hex("100D22F100F101F1"))],
                "{name}"
            );
        }
        // Just in time.
        let mut link = adapter(&[], 0);
        unit(&link).flow_control_after = ms(75);
        assert_eq!(
            run(&mut link, &format!("STPX h:7E0, d:{SIX}")).0,
            [CONTINUE, ANSWER]
        );
    }

    #[test]
    fn a_unit_that_stops_receiving_between_blocks_ends_the_message_there() {
        let mut link = adapter(&[], 0);
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(2, 0, 10);
        unit(&link).reception = Reception::StopsAfter(1);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        assert_eq!(lines, ["7E8 30 02 00 55 55 55 55 55", "FC RX TIMEOUT"]);
        assert_eq!(took, ms(10 + 75));
        // The first frame and the two frames of the first block.
        assert_eq!(transmitted(&link).len(), 3);
    }

    #[test]
    fn an_overflow_frame_stops_the_message_and_wait_frames_hold_it_back() {
        let mut link = adapter(&[], 0);
        unit(&link).reception = Reception::Overflow;
        unit(&link).flow_control_after = ms(10);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
        assert_eq!(lines, ["7E8 32 00 00 55 55 55 55 55", "NO DATA"]);
        assert_eq!(took, ms(10 + 102));
        assert_eq!(transmitted(&link).len(), 1);

        // Three wait frames 60 ms apart: each one starts the 75 ms again.
        unit(&link).reception = Reception::Waits { block: 0, waits: 3 };
        unit(&link).flow_control_after = ms(60);
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
        let wait = "7E8 31 00 00 55 55 55 55 55";
        assert_eq!(lines, [wait, wait, wait, CONTINUE, ANSWER]);
        assert_eq!(took, ms(4 * 60 + 102));
        assert_eq!(transmitted(&link).len(), 2);

        // Wait frames before a later block.
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(3, 0, 10);
        unit(&link).reception = Reception::Waits { block: 1, waits: 1 };
        let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        assert_eq!(
            lines,
            [
                "7E8 30 03 00 55 55 55 55 55",
                "7E8 31 03 00 55 55 55 55 55",
                "7E8 30 03 00 55 55 55 55 55",
                ANSWER
            ]
        );
    }

    #[test]
    fn the_flow_control_frames_of_a_request_can_be_left_unprinted() {
        let mut link = adapter(&[], 0);
        link.0.borrow_mut().print_request_flow_control = false;
        assert_eq!(run(&mut link, &format!("STPX h:7E0, d:{SIX}")).0, [ANSWER]);
        assert_eq!(transmitted(&link).len(), 2);
        // A request that the unit takes and does not answer.
        assert_eq!(
            run(&mut link, "STPX h:7E0, d:22F2FFF101F102F103F104F105").0,
            ["NO DATA"]
        );
        assert_eq!(transmitted(&link).len(), 2);
        unit(&link).reception = Reception::Overflow;
        assert_eq!(
            run(&mut link, &format!("STPX h:7E0, d:{SIX}")).0,
            ["NO DATA"]
        );
    }

    #[test]
    fn a_long_answer_to_a_long_request_gets_its_flow_control_frame_after_the_request() {
        let mut link = adapter(&[], 5);
        let long: Vec<u8> = (0..20).collect();
        unit(&link).answers = vec![(vec![0x22, 0xF1, 0x00], long)];
        run(&mut link, "ATSH 7E0");
        run(&mut link, "STFAC");
        run(&mut link, "STFFCA 7E8, 7FF");
        let (lines, _) = run(&mut link, &format!("STPX h:7E0, d:{SIX}"));
        assert_eq!(lines.len(), 4);
        let sent = transmitted(&link);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2], (0x7E0, vec![0x30, 0, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn a_restart_during_a_request_stops_what_was_still_to_be_sent() {
        let mut link = adapter(&[], 0);
        *unit(&link) = Ecu::new(0x7E0, 0x7E8)
            .answer(&[0x22, 0xF1, 0x00], &SHORT)
            .receiving(0, 20, 10);
        link.0.borrow_mut().restart_in_request = Some(ms(35));
        let (lines, took) = run(&mut link, &format!("STPX h:7E0, d:{SIXTEEN}"));
        assert_eq!(
            lines,
            ["7E8 30 00 14 55 55 55 55 55", "LV RESET", "ELM327 v1.4b"]
        );
        assert_eq!(took, ms(35));
        assert_eq!(transmitted(&link).len(), 3);
        // Echo is back on, as after any restart.
        assert_eq!(run(&mut link, "ATI").0, ["ATI", "ELM327 v1.4b"]);
        assert!(transmitted(&link).is_empty());
    }

    // ---- monitoring

    /// An adapter as the driver leaves it after initialisation (batched commands on,
    /// echo off, headers and the length digit on, spaces off), on the 29-bit 500 kbps
    /// ISO 11898 preset with the hardware filter open and one pass filter.
    fn monitor() -> SimLink {
        let mut link = SimLink::new(Sim::new());
        link.0.borrow_mut().read_chunk = 512;
        for line in ["STBC 1", "ATE0", "ATS0", "ATH1", "ATD1"] {
            run(&mut link, line);
        }
        for line in [
            "STP 32|ATSS",
            "STCMM 0|ATSS",
            "ATCM 00000000|ATSS",
            "ATCF 00000000|ATSS",
            "STFAC|ATSS",
            "STFPA 01200021, 1FFFFFFF|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), "OK\r\r|OK\r\r>", "{line}");
        }
        link
    }

    /// What can be read in the next `milliseconds`, which pass.
    fn within(link: &mut SimLink, milliseconds: u64) -> String {
        let until = link.now() + ms(milliseconds);
        let mut read = Vec::new();
        let mut chunk = [0u8; 512];
        while link.now() < until {
            let count = link.read(&mut chunk, until - link.now()).unwrap();
            read.extend_from_slice(&chunk[..count]);
        }
        String::from_utf8(read).unwrap()
    }

    const HEARD: u32 = 0x0120_0021;

    #[test]
    fn the_iso_11898_presets_and_the_setup_lines_are_accepted_as_the_real_adapter_did() {
        let mut link = SimLink::new(Sim::new());
        for line in ["STBC 1", "ATE0"] {
            run(&mut link, line);
        }
        for (preset, name) in [
            (32, "HS CAN (ISO 11898, 500K/29B)"),
            (31, "HS CAN (ISO 11898, 500K/11B)"),
            (51, "MS CAN (ISO 11898, 125K/11B)"),
            (52, "MS CAN (ISO 11898, 125K/29B)"),
        ] {
            let selected = bytes(&mut link, &format!("STP {preset}|ATSS"));
            assert_eq!(selected, "OK\r\r|OK\r\r>");
            assert_eq!(
                bytes(&mut link, "STPRS|ATSS"),
                format!("{name}\r\r|OK\r\r>")
            );
            assert_eq!(link.0.borrow().stored_protocol, Some(preset));
        }
        for line in [
            "STPC|ATSS",
            "STCMM 0|ATSS",
            "ATCM 00000000|ATSS",
            "ATCF 00000000|ATSS",
            "STFAC|ATSS",
            "STFPA 01200021, 1FFFFFFF|ATSS",
            "STFPA 00000000, 00000000|ATSS",
            "ATCM 000|ATSS",
            "ATCF 000|ATSS",
            "STFPA 7E8, 7FF|ATSS",
            "ATCRA|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), "OK\r\r|OK\r\r>", "{line}");
        }
        for line in [
            "STCMM 3|ATSS",
            "ATCM 00|ATSS",
            "ATCF 0000|ATSS",
            "STFPA 7E8|ATSS",
            "STFPA 7E8, 7|ATSS",
            "STM 0|ATSS",
            "STM 32768|ATSS",
            "STMA|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), "?\r\r>", "{line}");
        }
    }

    #[test]
    fn monitoring_with_no_bus_waits_in_silence_and_a_space_stops_it_and_the_line_goes_on() {
        for line in ["STM|ATSS\r", "STM 1|ATSS\r"] {
            let mut link = monitor();
            link.write_all(line.as_bytes()).unwrap();
            assert_eq!(within(&mut link, 2000), "");
            link.write_all(b" ").unwrap();
            assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");
            // A second space, at the idle prompt, does nothing.
            link.write_all(b" ").unwrap();
            assert_eq!(within(&mut link, 1000), "");
            assert_eq!(bytes(&mut link, "ATSS|ATSS"), "OK\r\r|OK\r\r>");
            assert_eq!(link.0.borrow().interrupted, 1);
            assert_eq!(link.0.borrow().acknowledged, 0);
        }
    }

    #[test]
    fn a_line_feed_does_not_stop_monitoring_and_a_carriage_return_does_without_repeating() {
        let mut link = monitor();
        link.write_all(b"STM|ATSS\r").unwrap();
        pass(&link, 1000);
        link.write_all(b"\n").unwrap();
        assert_eq!(within(&mut link, 1000), "");
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");

        link.write_all(b"STM|ATSS\r").unwrap();
        pass(&link, 1000);
        link.write_all(b"\r").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");
        // The carriage return was discarded: monitoring did not start again.
        assert_eq!(within(&mut link, 3000), "");
        link.write_all(b" ").unwrap();
        assert_eq!(within(&mut link, 1000), "");
        assert_eq!(link.0.borrow().interrupted, 2);
    }

    #[test]
    fn a_restarted_adapter_refuses_the_monitoring_lines_whole() {
        let mut link = monitor();
        run(&mut link, "ATWS");
        for line in [
            "STM|ATSS",
            "STM 5|ATSS",
            "STFPA 01200021, 1FFFFFFF|ATSS",
            "STCMM 0|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), format!("{line}\r?\r\r>"));
        }
        assert!(link.0.borrow().listening.is_none());
    }

    #[test]
    fn frames_that_pass_the_filters_are_printed_as_they_arrive_until_the_count_is_reached() {
        let mut link = monitor();
        link.0.borrow_mut().traffic = vec![
            Traffic::extended(10, HEARD, &[0x11, 0x22]),
            Traffic::extended(20, 0x0120_0022, &[0x33]),
            Traffic::extended(30, HEARD, &[]),
            Traffic::extended(40, HEARD, &[1, 2, 3, 4, 5, 6, 7, 8]),
            Traffic::extended(50, HEARD, &[0x99]),
        ];
        link.write_all(b"STM 3|ATSS\r").unwrap();
        assert_eq!(within(&mut link, 15), "0120002121122\r");
        assert_eq!(within(&mut link, 20), "012000210\r");
        // The third frame ends the answer, and the line goes on.
        assert_eq!(read_raw(&mut link), "0120002180102030405060708\r\r|OK\r\r>");
        assert_eq!(within(&mut link, 100), "");
        assert_eq!(link.0.borrow().interrupted, 0);
        assert!(link.0.borrow().transmitted.is_empty());

        // Without a count it goes on until it is stopped.
        link.write_all(b"STM|ATSS\r").unwrap();
        let heard = within(&mut link, 100);
        assert_eq!(heard.matches('\r').count(), 4, "{heard:?}");
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");
    }

    #[test]
    fn a_pulled_cable_fails_every_read_and_write_from_its_moment_on() {
        let mut link = monitor();
        link.0.borrow_mut().traffic = vec![
            Traffic::extended(10, HEARD, &[1]),
            Traffic::extended(20, HEARD, &[2]),
            Traffic::extended(60, HEARD, &[3]),
        ];
        let pulled = link.now() + ms(40);
        link.0.borrow_mut().cable_pulled_at = Some(pulled);
        link.write_all(b"STM|ATSS\r").unwrap();
        // What was printed before the pull is read, in the reads it arrives in.
        assert_eq!(within(&mut link, 15), "01200021101\r");
        let mut chunk = [0u8; 512];
        let count = link.read(&mut chunk, ms(10)).unwrap();
        assert_eq!(&chunk[..count], b"01200021102\r");
        // A read that would wait past the pull fails at its moment, and so does every
        // read and write after it.
        let error = link.read(&mut chunk, ms(1000)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(link.now(), pulled);
        assert!(link.read(&mut chunk, ms(1)).is_err());
        assert!(link.write_all(b" ").is_err());
        assert_eq!(link.0.borrow().interrupted, 0);
        // A read that ends before the pull is a read like any other.
        let mut link = monitor();
        link.0.borrow_mut().cable_pulled_at = Some(link.now() + ms(500));
        assert_eq!(link.read(&mut chunk, ms(100)).unwrap(), 0);
    }

    #[test]
    fn a_frame_line_follows_the_settings_for_headers_the_length_digit_and_spaces() {
        let mut link = monitor();
        link.0.borrow_mut().traffic = vec![Traffic::extended(1, HEARD, &[0xAA, 0xBB])];
        for (settings, line) in [
            (&["ATS1"][..], "01 20 00 21 2 AA BB\r"),
            (&["ATD0"], "01 20 00 21 AA BB\r"),
            (&["ATH0"], "AA BB\r"),
            (&["ATS0", "ATH1", "ATD1"], "012000212AABB\r"),
        ] {
            for setting in settings {
                run(&mut link, setting);
            }
            link.write_all(b"STM 1|ATSS\r").unwrap();
            assert_eq!(read_raw(&mut link), format!("{line}\r|OK\r\r>"));
        }
    }

    #[test]
    fn nothing_passes_until_the_hardware_filter_is_opened_and_a_pass_filter_is_added() {
        let mut link = SimLink::new(Sim::new());
        link.0.borrow_mut().traffic = vec![Traffic::extended(1, HEARD, &[0xAA])];
        for line in ["STBC 1", "ATE0", "ATS0", "ATH1", "ATD1"] {
            run(&mut link, line);
        }
        let heard = |link: &mut SimLink| {
            link.write_all(b"STM|ATSS\r").unwrap();
            let heard = within(link, 10);
            link.write_all(b" ").unwrap();
            assert_eq!(read_raw(link), "STOPPED\r\r|OK\r\r>");
            heard
        };
        run(&mut link, "STP 32|ATSS");
        assert_eq!(heard(&mut link), "");
        run(&mut link, "STFPA 01200021, 1FFFFFFF|ATSS");
        assert_eq!(heard(&mut link), "");
        // A pattern alone is compared in every bit, and a mask alone has no pattern.
        run(&mut link, "ATCF 00000000|ATSS");
        assert_eq!(heard(&mut link), "");
        run(&mut link, "ATCM 00000000|ATSS");
        assert_eq!(heard(&mut link), "012000211AA\r");
        // Selecting a preset overwrites what was set, so the order matters: the mask
        // and the pattern come after the preset.
        run(&mut link, "STP 32|ATSS");
        assert_eq!(heard(&mut link), "");
        run(&mut link, "ATCM 00000000|ATSS");
        run(&mut link, "ATCF 00000000|ATSS");
        assert_eq!(heard(&mut link), "012000211AA\r");
        // A hardware filter that compares bits lets through only what fits.
        run(&mut link, "ATCM 1FFFFFFF|ATSS");
        assert_eq!(heard(&mut link), "");
        run(&mut link, "ATCF 01200021|ATSS");
        assert_eq!(heard(&mut link), "012000211AA\r");
        // Clearing the filters and resetting the hardware filter each close it again.
        run(&mut link, "STFAC|ATSS");
        assert_eq!(heard(&mut link), "");
        run(&mut link, "STFPA 01200021, 1FFFFFFF|ATSS");
        run(&mut link, "ATCRA|ATSS");
        assert_eq!(heard(&mut link), "");
        // Monitoring is modelled on the ISO 11898 presets only.
        run(&mut link, "STP 33|ATSS");
        assert_eq!(bytes(&mut link, "STM|ATSS"), "?\r\r>");
    }

    #[test]
    fn the_hardware_filter_stands_before_the_answers_to_a_request_too() {
        // Automatic filtering on the default header: the answer is printed.
        let mut link = adapter(&[], 0);
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        // Setting the hardware filter switches automatic filtering off, so nothing is
        // taken for an answer until a flow control filter is added.
        run(&mut link, "ATCM 000");
        run(&mut link, "ATCF 000");
        assert!(!link.0.borrow().hardware_filter_is_default());
        assert_eq!(run(&mut link, "22F100").0, ["NO DATA"]);
        run(&mut link, "STFFCA 7E8, 7FF");
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        // A hardware filter that the answer does not fit keeps it from every filter.
        run(&mut link, "ATCM 7FF");
        run(&mut link, "ATCF 7E9");
        assert_eq!(run(&mut link, "22F100").0, ["NO DATA"]);
        // Resetting it lets the answer through again, and so does selecting a preset,
        // which overwrites it.
        run(&mut link, "ATCRA");
        assert!(link.0.borrow().hardware_filter_is_default());
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        run(&mut link, "ATCM 7FF");
        run(&mut link, "ATCF 7E9");
        assert_eq!(run(&mut link, "22F100").0, ["NO DATA"]);
        run(&mut link, "STP 33");
        assert!(link.0.borrow().hardware_filter_is_default());
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        // `ATAR` resets it as well and brings automatic filtering back.
        run(&mut link, "ATCM 7FF");
        run(&mut link, "ATCF 7E9");
        run(&mut link, "ATAR");
        assert!(link.0.borrow().hardware_filter_is_default());
        assert_eq!(run(&mut link, "22F100").0, [ANSWER]);
        // A reset puts it back in its default state too.
        run(&mut link, "ATCM 7FF");
        run(&mut link, "ATWS");
        assert!(link.0.borrow().hardware_filter_is_default());
    }

    #[test]
    fn a_character_sent_before_the_adapter_monitors_can_be_made_to_go_missing() {
        let mut link = monitor();
        link.0.borrow_mut().monitor_turnaround = ms(15);
        link.write_all(b"STM|ATSS\r").unwrap();
        pass(&link, 10);
        link.write_all(b" ").unwrap();
        // The space was lost: the adapter monitors, and the next one stops it.
        assert_eq!(within(&mut link, 1000), "");
        assert!(link.0.borrow().is_monitoring());
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");
        assert!(!link.0.borrow().is_monitoring());
        assert_eq!(link.0.borrow().interrupted, 1);
    }

    #[test]
    fn a_pass_filter_is_compared_with_the_bytes_of_a_frame_of_either_identifier_length() {
        // An eight digit filter for 01200021 also matches the 11-bit identifier 120 when
        // the data starts 00 21, and a three digit one for 7E8 matches 07E8xxxx.
        let mut link = monitor();
        run(&mut link, "STFPA 7E8, 7FF|ATSS");
        link.0.borrow_mut().traffic = vec![
            Traffic::standard(1, 0x120, &[0x00, 0x21, 0xFF]),
            Traffic::standard(2, 0x120, &[0x00, 0x22, 0xFF]),
            Traffic::standard(3, 0x120, &[0x00]),
            Traffic::standard(4, 0x7E8, &[]),
            Traffic::extended(5, 0x07E8_1234, &[0x55]),
            Traffic::extended(6, 0x07E9_1234, &[0x55]),
        ];
        link.write_all(b"STM|ATSS\r").unwrap();
        assert_eq!(within(&mut link, 10), "12030021FF\r7E80\r07E81234155\r");
    }

    #[test]
    fn the_adapter_acknowledges_frames_only_in_the_monitoring_mode_that_says_so() {
        for (mode, acknowledged) in [(0, 0), (1, 2), (2, 0)] {
            let mut link = monitor();
            link.0.borrow_mut().traffic = vec![
                Traffic::extended(10, HEARD, &[1]),
                // Acknowledged like any frame, though no filter passes it.
                Traffic::extended(20, 0x0000_0001, &[2]),
                Traffic::extended(900, HEARD, &[3]),
            ];
            run(&mut link, &format!("STCMM {mode}|ATSS"));
            link.write_all(b"STM|ATSS\r").unwrap();
            assert_eq!(within(&mut link, 100), "01200021101\r");
            link.write_all(b" ").unwrap();
            read_raw(&mut link);
            assert_eq!(link.0.borrow().acknowledged, acknowledged, "mode {mode}");
        }
        // The mode after a reset is a programmable default.
        let mut link = monitor();
        link.0.borrow_mut().default_monitor_mode = 1;
        link.0.borrow_mut().traffic = vec![Traffic::extended(10, HEARD, &[1])];
        for line in ["ATWS", "STBC 1", "ATE0", "STP 32|ATSS"] {
            run(&mut link, line);
        }
        link.write_all(b"STM|ATSS\r").unwrap();
        within(&mut link, 100);
        assert_eq!(link.0.borrow().acknowledged, 1);
    }

    #[test]
    fn frames_faster_than_the_serial_line_fill_the_buffer() {
        // A line of 26 characters takes 2.3 ms at 115200 baud. Frames 0.1 ms apart pile
        // up, and a buffer of 100 bytes overflows at the fifth.
        let burst: Vec<Traffic> = (0..50)
            .map(|index| Traffic {
                at: Duration::from_micros(1000 + index * 100),
                ..Traffic::extended(0, HEARD, &[index as u8; 8])
            })
            .collect();
        let mut link = monitor();
        link.0.borrow_mut().monitor_buffer = 100;
        link.0.borrow_mut().traffic = burst.clone();
        link.write_all(b"STM|ATSS\r").unwrap();
        let reply = read_raw(&mut link);
        assert!(reply.ends_with("\rBUFFER FULL\r\r>"), "{reply:?}");
        assert_eq!(reply.matches("01200021").count(), 4);

        // An adapter that goes on with its line after an error message.
        let mut link = monitor();
        link.0.borrow_mut().monitor_buffer = 100;
        link.0.borrow_mut().errors_end_a_batch = false;
        link.0.borrow_mut().traffic = burst.clone();
        link.write_all(b"STM|ATSS\r").unwrap();
        assert!(read_raw(&mut link).ends_with("\rBUFFER FULL\r\r|OK\r\r>"));

        // One that goes on monitoring after the message.
        let mut link = monitor();
        link.0.borrow_mut().monitor_buffer = 100;
        link.0.borrow_mut().buffer_full_ends_monitoring = false;
        link.0.borrow_mut().traffic = burst.clone();
        link.write_all(b"STM|ATSS\r").unwrap();
        let heard = within(&mut link, 500);
        assert!(heard.contains("\rBUFFER FULL\r0120002"), "{heard:?}");
        assert!(!heard.contains('>'));
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r|OK\r\r>");

        // The same frames far enough apart all fit.
        let mut link = monitor();
        link.0.borrow_mut().monitor_buffer = 100;
        link.0.borrow_mut().traffic = (0..50)
            .map(|index| Traffic::extended(index * 3, HEARD, &[index as u8; 8]))
            .collect();
        link.write_all(b"STM 50|ATSS\r").unwrap();
        let reply = read_raw(&mut link);
        assert_eq!(reply.matches("01200021").count(), 50);
        assert!(!reply.contains("BUFFER FULL"));
    }

    #[test]
    fn a_damaged_frame_is_marked_and_a_filter_too_many_is_out_of_memory() {
        let mut link = monitor();
        link.0.borrow_mut().traffic = vec![
            Traffic::extended(1, HEARD, &[1]),
            Traffic {
                damaged: true,
                ..Traffic::extended(2, HEARD, &[2])
            },
            Traffic::extended(3, HEARD, &[3]),
        ];
        link.write_all(b"STM|ATSS\r").unwrap();
        assert_eq!(
            within(&mut link, 10),
            "01200021101\r01200021102<RX ERROR\r01200021103\r"
        );
        link.write_all(b" ").unwrap();
        read_raw(&mut link);

        // Sixteen filters fit, as on the real adapter, and a setting makes fewer fit.
        run(&mut link, "STFAC|ATSS");
        for index in 0..16 {
            let line = format!("STFPA 012000{:02X}, 1FFFFFFF|ATSS", 0x20 + index);
            assert_eq!(bytes(&mut link, &line), "OK\r\r|OK\r\r>");
        }
        let line = "STFPA 01200030, 1FFFFFFF|ATSS";
        assert_eq!(bytes(&mut link, line), "OUT OF MEMORY\r\r>");
        run(&mut link, "STFAC|ATSS");
        link.0.borrow_mut().pass_filter_room = 2;
        assert_eq!(bytes(&mut link, line), "OK\r\r|OK\r\r>");
        assert_eq!(bytes(&mut link, line), "OK\r\r|OK\r\r>");
        assert_eq!(bytes(&mut link, line), "OUT OF MEMORY\r\r>");
    }

    #[test]
    fn a_stopped_adapter_can_be_made_to_drop_the_rest_of_its_line_and_a_restart_ends_monitoring() {
        let mut link = monitor();
        link.0.borrow_mut().stopping_ends_the_batch = true;
        link.write_all(b"STM|ATSS\r").unwrap();
        pass(&link, 10);
        link.write_all(b" ").unwrap();
        assert_eq!(read_raw(&mut link), "STOPPED\r\r>");

        let mut link = monitor();
        link.0.borrow_mut().traffic = vec![
            Traffic::extended(10, HEARD, &[1]),
            Traffic::extended(200, HEARD, &[2]),
        ];
        link.0.borrow_mut().restart_in_request = Some(ms(100));
        link.write_all(b"STM|ATSS\r").unwrap();
        assert_eq!(
            read_raw(&mut link),
            "01200021101\r\r\rLV RESET\r\rELM327 v1.4b\r\r>"
        );
        assert_eq!(within(&mut link, 500), "");
        // It is back on its defaults: echo on, batched commands off.
        assert_eq!(bytes(&mut link, "STM|ATSS"), "STM|ATSS\r?\r\r>");
    }

    // ---- raw transmit

    const ASKED: u32 = 0x000F_FFFE;

    /// An adapter set up as `monitor()`, on a bus with a unit that answers the frame
    /// `C1 02` on 000FFFFE from 01200021, in two frames 5 and 60 ms later.
    fn raw_bus() -> SimLink {
        let link = monitor();
        {
            let mut sim = link.0.borrow_mut();
            sim.bus = Some(Vec::new());
            sim.raw_units = vec![RawUnit::new_29bit(ASKED, HEARD)
                .answer(&[0xC1, 0x02], &[(5, &[0xC8, 0x01, 0x02]), (60, &[0x21])])];
        }
        link
    }

    #[test]
    fn a_message_on_an_iso_11898_preset_goes_out_as_it_is_given() {
        // With no bus, as the real adapter answered each of these.
        let mut link = monitor();
        for line in [
            "STPX h:000FFFFE, d:0000000000000000, t:200|ATSS",
            "STPX h:000FFFFE, d:00, t:200|ATSS",
            "STPX h:000FFFFE, d:0000000000000000, t:1|ATSS",
            "STPX h:7E0, d:00, t:200|ATSS",
            "STPX h:000FFFFE, d:000000000000000000|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), "CAN ERROR\r\r|OK\r\r>", "{line}");
        }
        assert!(link.0.borrow().transmitted.is_empty());
        // Parameters that are not modelled, and a timeout of nothing.
        for line in [
            "STPX h:000FFFFE, d:00, r:0|ATSS",
            "STPX h:000FFFFE, d:00, t:0|ATSS",
            "STPX h:000FFFFE, t:200|ATSS",
        ] {
            assert_eq!(bytes(&mut link, line), "?\r\r>", "{line}");
        }

        // On a bus: one frame with the bytes given, as long as its data, on the header
        // given, of either length. Nothing is added.
        let mut link = raw_bus();
        for (line, id, data) in [
            ("STPX h:000FFFFE, d:C1, t:50|ATSS", ASKED, vec![0xC1]),
            (
                "STPX h:000FFFFE, d:01020304050607, t:50|ATSS",
                ASKED,
                vec![1, 2, 3, 4, 5, 6, 7],
            ),
            (
                "STPX h:000FFFFE, d:0102030405060708, t:50|ATSS",
                ASKED,
                vec![1, 2, 3, 4, 5, 6, 7, 8],
            ),
            ("STPX h:7E0, d:0104, t:50|ATSS", 0x7E0, vec![0x01, 0x04]),
        ] {
            link.0.borrow_mut().transmitted.clear();
            assert_eq!(bytes(&mut link, line), "NO DATA\r\r|OK\r\r>", "{line}");
            assert_eq!(transmitted(&link), [(id, data)], "{line}");
        }
        // A longer message is cut every eight bytes.
        link.0.borrow_mut().transmitted.clear();
        bytes(
            &mut link,
            "STPX h:000FFFFE, d:0102030405060708090A, t:50|ATSS",
        );
        assert_eq!(
            transmitted(&link),
            [(ASKED, vec![1, 2, 3, 4, 5, 6, 7, 8]), (ASKED, vec![9, 10]),]
        );
        // The header set with `ATSH` is used when none is given, and a line of hex
        // digits is a raw frame on it.
        link.0.borrow_mut().transmitted.clear();
        assert_eq!(bytes(&mut link, "ATSH 000FFFFE|ATSS"), "OK\r\r|OK\r\r>");
        bytes(&mut link, "STPX d:0104, t:50|ATSS");
        bytes(&mut link, "0104|ATSS");
        assert_eq!(
            transmitted(&link),
            [(ASKED, vec![0x01, 0x04]), (ASKED, vec![0x01, 0x04])]
        );
    }

    #[test]
    fn the_adapter_is_a_node_from_a_transmit_attempt_until_the_protocol_is_closed() {
        let mut link = raw_bus();
        assert!(!link.0.borrow().is_a_node());
        bytes(&mut link, "STPX h:000FFFFE, d:00, t:50|ATSS");
        assert!(link.0.borrow().is_a_node());
        bytes(&mut link, "ATRV|ATSS");
        assert!(link.0.borrow().is_a_node());
        assert_eq!(bytes(&mut link, "STPC|ATSS"), "OK\r\r|OK\r\r>");
        assert!(!link.0.borrow().is_a_node());
        // A new preset and a reset close it too, and so does a restart.
        for closing in ["STP 33|ATSS", "ATWS"] {
            bytes(&mut link, "STPX h:000FFFFE, d:00, t:50|ATSS");
            assert!(link.0.borrow().is_a_node(), "{closing}");
            link.write_all(format!("{closing}\r").as_bytes()).unwrap();
            read_raw(&mut link);
            assert!(!link.0.borrow().is_a_node(), "{closing}");
            run(&mut link, "STBC 1");
            run(&mut link, "STP 32|ATSS");
        }
        // With no bus the attempt opens the protocol as well.
        let mut link = monitor();
        bytes(&mut link, "STPX h:000FFFFE, d:00, t:50|ATSS");
        assert!(link.0.borrow().is_a_node());
        assert_eq!(link.0.borrow().node_opened, 1);
        link.0.borrow_mut().silent_restart();
        assert!(!link.0.borrow().is_a_node());
    }

    #[test]
    fn answers_on_an_iso_11898_preset_are_printed_as_frames_within_the_window_of_the_message() {
        let mut link = raw_bus();
        run(&mut link, "ATAT0|ATSS");
        // With adaptive timing off the wait after each frame is the time given.
        let started = link.now();
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "012000213C80102\r01200021121\r\r|OK\r\r>"
        );
        assert_eq!(link.now() - started, ms(160));
        // A window shorter than the gap loses the second frame.
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:50|ATSS"),
            "012000213C80102\r\r|OK\r\r>"
        );
        // With adaptive timing on, the wait is the one measured, which the two answers
        // above made 55 ms plus a half, and never longer than the time given.
        run(&mut link, "ATAT1|ATSS");
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:1000|ATSS"),
            "012000213C80102\r01200021121\r\r|OK\r\r>"
        );
        link.0.borrow_mut().measured = [ms(4)].into();
        let started = link.now();
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:1000|ATSS"),
            "012000213C80102\r\r|OK\r\r>"
        );
        assert_eq!(link.now() - started, ms(11));
        // A frame the pass filters do not let through is not an answer.
        run(&mut link, "ATAT0|ATSS");
        run(&mut link, "STFAC|ATSS");
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "NO DATA\r\r|OK\r\r>"
        );
        // A frame that is not the one the unit answers gets no answer.
        run(&mut link, "STFPA 01200021, 1FFFFFFF|ATSS");
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C202, t:100|ATSS"),
            "NO DATA\r\r|OK\r\r>"
        );
    }

    #[test]
    fn each_reading_of_can_formatting_on_an_iso_11898_preset_can_be_turned_on() {
        let mut link = raw_bus();
        run(&mut link, "ATAT0|ATSS");
        // A length byte in front of the data, and padding to eight bytes.
        link.0.borrow_mut().raw_transmit_adds_pci = true;
        bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS");
        link.0.borrow_mut().raw_transmit_pads = true;
        bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS");
        link.0.borrow_mut().raw_transmit_adds_pci = false;
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "012000213C80102\r01200021121\r\r|OK\r\r>"
        );
        assert_eq!(
            transmitted(&link),
            [
                (ASKED, vec![0x02, 0xC1, 0x02]),
                (ASKED, vec![0x02, 0xC1, 0x02, 0, 0, 0, 0, 0]),
                (ASKED, vec![0xC1, 0x02, 0, 0, 0, 0, 0, 0]),
            ]
        );
        link.0.borrow_mut().raw_transmit_pads = false;
        // Answers whose first byte is not a valid PCI byte are ignored: `C8` is not,
        // and `21` reads as a consecutive frame.
        link.0.borrow_mut().raw_answers = RawAnswers::InvalidPciIgnored;
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "01200021121\r\r|OK\r\r>"
        );
        // The first byte left off the line, with the frame's own length digit.
        link.0.borrow_mut().raw_answers = RawAnswers::PciOmitted;
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "0120002130102\r012000211\r\r|OK\r\r>"
        );
    }

    #[test]
    fn a_restarted_adapter_on_a_stored_iso_11898_preset_sends_hex_digits_as_one_raw_frame() {
        let mut link = raw_bus();
        link.0.borrow_mut().silent_restart();
        // Its defaults: echo on, batched commands off, the header of the preset.
        assert_eq!(
            bytes(&mut link, "STPX h:000FFFFE, d:C102, t:100|ATSS"),
            "STPX h:000FFFFE, d:C102, t:100|ATSS\r?\r\r>"
        );
        assert!(link.0.borrow().transmitted.is_empty());
        link.write_all(b"C102\r").unwrap();
        read_raw(&mut link);
        assert_eq!(transmitted(&link), [(0x18DB_33F1, vec![0xC1, 0x02])]);
    }
}
