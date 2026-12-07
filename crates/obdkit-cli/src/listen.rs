//! `obdkit listen`: listening on a raw CAN preset, and the capture it keeps.
//!
//! Listening sends nothing: the driver puts the adapter in its receive-only mode
//! (`docs/driver.md`, "Listening on a raw preset"). The command sends one request, and
//! only when it is asked to with `--prove-read-path`: `01 00` to the OBD functional
//! address of `--protocol`, after the listen, to show that the read path is back.
//!
//! What was heard is data from a vehicle. Every frame goes into a capture file, which is
//! raw: it is made under `local/captures` or another place git does not track, with a
//! name that ends in `.raw.rec` and a first line that says it is raw. Standard output
//! has counts, identifiers and lengths, and a frame's data only with
//! `--show-identifiers`.

use crate::commands::{obd_target, responders};
use crate::device::{
    bus_of, describe_protocol, describe_raw_protocol, protocol_name, raw_bus_of, raw_protocol_name,
    Device, Wire, PROVING_REQUEST,
};
use crate::failure::{Failure, Kind};
use crate::privacy::Privacy;
use crate::session::{self, Interrupt, Opening, Session};
use obdkit_stn::{
    CanId, Capture, Ended, Fault, IdBits, IdFilter, Listen, ListenLimits, Protocol, RawFrame,
    RawProtocol, ReadRequest,
};
use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Where captures go when `--capture-dir` is not given, from the current directory. In
/// a checkout of the repository that is under `local/`, which git ignores.
pub const DEFAULT_CAPTURE_DIRECTORY: &str = "local/captures";

/// What the name of a capture ends in: the ending of every raw recording, which git
/// ignores wherever such a file lies.
pub const CAPTURE_SUFFIX: &str = ".raw.rec";

/// The first line of a capture. `tools/find-raw-recordings.sh` refuses a tracked file
/// that starts with it.
pub const CAPTURE_HEADER: &str = "obdkit capture 1 raw";

/// What the command line says about a listen, apart from the preset and the filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenChoices {
    /// `--everything`: every identifier of the preset's length.
    pub everything: bool,
    pub frames: u16,
    pub duration_ms: u64,
    pub capture_dir: Option<String>,
    pub prove_read_path: bool,
    pub unproven_bit_rate: bool,
}

/// A listen that the driver accepts: the preset, the filters and the limits, with what
/// to do around it.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenPlan {
    raw: RawProtocol,
    listen: Listen,
    limits: ListenLimits,
    /// The filters as they are printed: an identifier, or a pattern and a mask.
    filters: Vec<String>,
    frames: u16,
    duration_ms: u64,
    capture_dir: Option<String>,
    prove_read_path: bool,
    unproven_bit_rate: bool,
    /// `--everything`: every identifier of the preset's length.
    everything: bool,
}

impl ListenPlan {
    /// Reads the filters and checks everything the driver checks about a listen, so
    /// that what it would refuse is refused before anything is opened.
    pub fn new(
        raw: RawProtocol,
        words: &[String],
        choices: ListenChoices,
    ) -> Result<ListenPlan, Failure> {
        let bits = raw.id_bits();
        let mut filters = Vec::new();
        let mut shown = Vec::new();
        match (choices.everything, words.is_empty()) {
            (true, false) => {
                return Err(Failure::usage(
                    "name filters or give --everything, not both",
                ))
            }
            (false, true) => {
                return Err(Failure::usage(format!(
                    "listen needs the identifiers to listen for: an identifier, or \
                     PATTERN/MASK, as long as the preset's ({bits}). --everything listens \
                     for every one"
                )))
            }
            (true, true) => {
                filters.push(IdFilter::everything(bits));
                shown.push(format!("every {bits} identifier"));
            }
            (false, false) => {
                for word in words {
                    let (filter, text) = filter(word, bits)?;
                    if shown.contains(&text) {
                        return Err(Failure::usage(format!("`{word}` is given twice")));
                    }
                    filters.push(filter);
                    shown.push(text);
                }
            }
        }
        let refused = |error: obdkit_stn::Error| match error {
            obdkit_stn::Error::RequestRefused(why) => Failure::usage(why),
            other => Failure::usage(other.to_string()),
        };
        let listen = Listen::new(raw, &filters).map_err(refused)?;
        let limits = ListenLimits::new(choices.frames, Duration::from_millis(choices.duration_ms))
            .map_err(|error| match error {
                obdkit_stn::Error::RequestRefused(_) => Failure::usage(format!(
                    "--frames {} with --duration {}: a listen stops after 1 to 32767 frames \
                 or after 100 to 600000 milliseconds, whichever comes first",
                    choices.frames, choices.duration_ms
                )),
                other => refused(other),
            })?;
        Ok(ListenPlan {
            raw,
            listen,
            limits,
            filters: shown,
            frames: choices.frames,
            duration_ms: choices.duration_ms,
            capture_dir: choices.capture_dir,
            prove_read_path: choices.prove_read_path,
            unproven_bit_rate: choices.unproven_bit_rate,
            everything: choices.everything,
        })
    }

    /// Whether the listen is the one of step 4b of `docs/first-vehicle.md`: for named
    /// identifiers, with `--prove-read-path`, on a bus whose bit rate a request proves.
    /// What it is held against in the record of the procedure (`crate::procedure`).
    pub(crate) fn is_the_step(&self) -> bool {
        self.prove_read_path && !self.unproven_bit_rate && !self.everything
    }

    /// Whether the command line said that no request proves the bit rate of the bus.
    pub(crate) fn unproven_bit_rate(&self) -> bool {
        self.unproven_bit_rate
    }

    /// Holds the listen against the bus of `protocol`.
    ///
    /// A request on `protocol` proves the bit rate of the high speed bus at 500 kbit/s
    /// and of no other. So a medium speed preset, whatever `protocol` is, and a preset
    /// on another bus than the one of `protocol`, are refused unless the command line
    /// says that the bit rate is not proven. The statement is refused where it is not
    /// true. And the request of `--prove-read-path` is refused on the medium speed
    /// protocol: `docs/first-vehicle.md` sends nothing on that bus.
    ///
    /// The two refusals that keep something off a bus are not about how the command
    /// was typed: they end the command with exit code 1 and start `refused:`.
    pub fn check_bus(&self, protocol: Protocol) -> Result<(), Failure> {
        let unproven =
            raw_bus_of(self.raw) != Wire::HighSpeed500 || raw_bus_of(self.raw) != bus_of(protocol);
        if self.prove_read_path && bus_of(protocol) == Wire::MediumSpeed125 {
            return Err(Failure::input(format!(
                "refused: --prove-read-path would send `01 00` on the medium speed bus of \
                 --protocol {}, and docs/first-vehicle.md sends nothing on a bus whose bit \
                 rate no answered request has proven. Nothing was opened.",
                protocol_name(protocol)
            )));
        }
        match (unproven, self.unproven_bit_rate) {
            (false, false) | (true, true) => Ok(()),
            (false, true) => Err(Failure::usage(format!(
                "--unproven-bit-rate does not apply: {} is on the bus of --protocol {}, \
                 whose bit rate a request on that protocol proves",
                raw_protocol_name(self.raw),
                protocol_name(protocol)
            ))),
            (true, false) => Err(Failure::input(format!(
                "refused: no request of this tool proves the bit rate of the bus of {} \
                 (--protocol is {}). docs/first-vehicle.md listens on such a bus last, once, \
                 and only with a bit rate that a public source states for the vehicle. \
                 Whether that is the case is for the person at the vehicle to say, with \
                 --unproven-bit-rate: it is not an option to add in order to get past \
                 this. Nothing was opened.",
                raw_protocol_name(self.raw),
                protocol_name(protocol)
            ))),
        }
    }

    /// What the command will do, for standard error, before the adapter is told
    /// anything.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        let mut lines = vec![
            format!(
                "protocol {}. It is selected before the listen and again after it, and \
                 it is the one a restarted adapter comes back on",
                describe_protocol(protocol)
            ),
            format!(
                "listening on {}, for {}, for at most {} frames or {} ms. Nothing is \
                 sent while listening",
                describe_raw_protocol(self.raw),
                self.filters.join(", "),
                self.frames,
                self.duration_ms
            ),
        ];
        if self.unproven_bit_rate {
            lines.push(
                "no request has proven the bit rate of this bus (--unproven-bit-rate). \
                 The adapter manual does not say whether an adapter that only listens \
                 can put an error flag on a bus whose frames it cannot decode, so a \
                 wrong bit rate may disturb the bus"
                    .into(),
            );
        }
        let target = obd_target(protocol);
        lines.push(if self.prove_read_path {
            format!(
                "after the listen, `01 00` goes to the OBD functional address {} \
                 (--prove-read-path); answers are taken from {}",
                target.request_id(),
                responders(&target)
            )
        } else {
            "no request is sent: without --prove-read-path nothing shows that the read \
             path is back after the listen"
                .into()
        });
        lines
    }

    /// Makes the capture file of this listen. Nothing has been asked of an adapter yet.
    pub fn open_capture(&self, protocol: Protocol) -> Result<CaptureFile, Failure> {
        let directory = self
            .capture_dir
            .as_deref()
            .unwrap_or(DEFAULT_CAPTURE_DIRECTORY);
        let stamp = session::timestamp(SystemTime::now());
        let name = format!(
            "listen-{}-{}{CAPTURE_SUFFIX}",
            stamp.replace(['-', ':', '.'], ""),
            raw_protocol_name(self.raw)
        );
        let mut sink = session::open(Path::new(directory), &name, Opening::New)
            .map_err(|why| Failure::input(format!("the capture cannot be written: {why}")))?;
        let mut head = format!(
            "{CAPTURE_HEADER}\n\
             # Frames heard by `obdkit listen`. Data from a vehicle: keep it under local/captures.\n\
             raw-protocol {}\nrestores {}\n",
            raw_protocol_name(self.raw),
            protocol_name(protocol)
        );
        for filter in &self.filters {
            let _ = writeln!(head, "filter {filter}");
        }
        let _ = writeln!(head, "frame-limit {}", self.frames);
        let _ = writeln!(head, "time-limit-ms {}", self.duration_ms);
        let _ = writeln!(head, "started {stamp}");
        let path = Path::new(directory).join(&name).display().to_string();
        sink.write_all(head.as_bytes()).map_err(|error| {
            Failure::input(format!("the capture cannot be written: {path}: {error}"))
        })?;
        Ok(CaptureFile {
            sink: Box::new(sink),
            path,
        })
    }
}

/// One filter word: an identifier of three or eight hex digits, or a pattern and a mask
/// of that many digits each with `/` between them.
fn filter(word: &str, bits: IdBits) -> Result<(IdFilter, String), Failure> {
    let digits = match bits {
        IdBits::Eleven => 3,
        IdBits::TwentyNine => 8,
    };
    let bad = || {
        Failure::usage(format!(
            "`{word}` is not a filter for {bits} identifiers: {digits} hex digits, or \
             PATTERN/MASK with {digits} hex digits each"
        ))
    };
    let number = |text: &str| {
        (text.len() == digits && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(text, 16).ok())
            .flatten()
    };
    let id = |text: &str| {
        number(text).and_then(|raw| match bits {
            IdBits::Eleven => CanId::new(raw),
            IdBits::TwentyNine => CanId::extended(raw),
        })
    };
    match word.split_once('/') {
        None => {
            let id = id(word).ok_or_else(bad)?;
            Ok((IdFilter::exactly(id), id.to_string()))
        }
        Some((pattern, mask)) => {
            let pattern = id(pattern).ok_or_else(bad)?;
            let mask = number(mask).ok_or_else(bad)?;
            let filter = IdFilter::masked(pattern, mask).map_err(|error| match error {
                obdkit_stn::Error::RequestRefused(why) => {
                    Failure::usage(format!("`{word}`: {why}"))
                }
                other => Failure::usage(format!("`{word}`: {other}")),
            })?;
            Ok((filter, format!("{pattern}/{}", bits.format_id(mask))))
        }
    }
}

/// The capture file of one listen, open and with its head written.
pub struct CaptureFile {
    sink: Box<dyn std::io::Write>,
    /// The file as the directory was given, for the report.
    path: String,
}

impl std::fmt::Debug for CaptureFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureFile")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl CaptureFile {
    /// A capture that is written to `sink` and reported as `path`.
    #[cfg(test)]
    pub(crate) fn to_sink(sink: Box<dyn std::io::Write>, path: &str) -> CaptureFile {
        CaptureFile {
            sink,
            path: path.to_owned(),
        }
    }

    /// Writes every frame in full and how the listen ended.
    fn keep(&mut self, capture: &Capture) -> std::io::Result<()> {
        let mut text = String::new();
        for frame in &capture.frames {
            let data: String = frame
                .data
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            let _ = writeln!(
                text,
                "frame {} {} {} {data}",
                frame.at.as_millis(),
                frame.id,
                frame.data.len()
            );
        }
        let _ = writeln!(text, "ended {}", ended_name(capture.ended));
        self.sink.write_all(text.as_bytes())
    }

    /// Writes that the listen failed, or was never made, in the words standard error
    /// has.
    pub(crate) fn keep_failure(&mut self, failure: &Failure) {
        let line = failure.message.replace('\n', " ");
        // The failure is reported whether or not this line can be written.
        let _ = writeln!(self.sink, "failed {}", crate::report::escaped(&line));
    }
}

fn ended_name(ended: Ended) -> &'static str {
    match ended {
        Ended::FrameLimit => "frame-limit",
        Ended::TimeLimit => "time-limit",
    }
}

/// What the request after a listen showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadPath {
    /// `--prove-read-path` was not given, so nothing was sent.
    NotChecked,
    /// `01 00` was answered from these identifiers, and the driver took an answer as
    /// proof of the framing.
    Proven { to: CanId, answered_by: Vec<String> },
    /// It was not. The text is the failure as standard error has it.
    NotShown { to: CanId, why: String },
    /// It was asked for and not sent, for this reason.
    NotSent(String),
}

impl ReadPath {
    /// The line of a report about the request after a listen or a raw session.
    pub(crate) fn text(&self) -> String {
        match self {
            ReadPath::NotChecked => {
                "Read path check: not made. No request was sent (--prove-read-path makes it)".into()
            }
            ReadPath::Proven { to, answered_by } => format!(
                "Read path check: `01 00` to {to} was answered by {}; framing proven",
                answered_by.join(", ")
            ),
            ReadPath::NotShown { why, .. } => format!(
                "Read path check: FAILED: {}",
                crate::report::escaped_lines(why).replace('\n', "\n  ")
            ),
            ReadPath::NotSent(why) => format!("Read path check: not made: {why}"),
        }
    }

    pub(crate) fn json(&self) -> Json {
        match self {
            ReadPath::NotChecked => json!({ "made": false }),
            ReadPath::Proven { to, answered_by } => json!({
                "made": true,
                "request": "01 00",
                "to": to.to_string(),
                "answered_by": answered_by,
                "framing_proven": true,
            }),
            ReadPath::NotShown { to, why } => json!({
                "made": true,
                "request": "01 00",
                "to": to.to_string(),
                "framing_proven": false,
                "error": why,
            }),
            ReadPath::NotSent(why) => json!({ "made": false, "not_sent": why }),
        }
    }
}

/// What a listen heard.
#[derive(Debug)]
pub struct Heard {
    raw: RawProtocol,
    filters: Vec<String>,
    frame_limit: u16,
    time_limit_ms: u64,
    capture: Capture,
    /// The capture file.
    file: String,
    /// Why the frames are not in the capture file, if they could not be written.
    lost: Option<String>,
    read_path: ReadPath,
}

/// Runs `plan` on `device`, on which `protocol` is selected. Returns what was heard,
/// and the failure the command ends with if something after the listen did not go as
/// it must: the frames could not be kept, the request afterwards did not show what it
/// must, or the process was told to stop.
pub fn run<D: Device>(
    plan: &ListenPlan,
    mut file: CaptureFile,
    device: &mut D,
    protocol: Protocol,
    privacy: &Privacy,
    session: &Session,
    interrupt: &Interrupt,
) -> Result<(Heard, Option<Failure>), Failure> {
    if interrupt.raised() {
        let failure = Failure::new(
            Kind::Interrupted,
            "interrupted before the listen was started. The adapter was not told to listen.",
        );
        file.keep_failure(&failure);
        return Err(failure);
    }
    let capture = match device.listen(&plan.listen, plan.limits) {
        Ok(capture) => capture,
        Err(error) => {
            let failure = listen_failure(&error, privacy);
            file.keep_failure(&failure);
            session.step("listen", |privacy| {
                let text = crate::report::escaped_lines(&listen_failure(&error, privacy).message);
                json!({
                    "raw_protocol": raw_protocol_name(plan.raw),
                    "filters": plan.filters,
                    "error": text,
                    "text": format!("The listen failed, and no frame is kept.\n{text}"),
                })
            });
            return Err(failure);
        }
    };
    let count = capture.frames.len();
    // The frames exist only here until they are written.
    let lost = file
        .keep(&capture)
        .err()
        .map(|error| format!("{}: {error}", file.path));
    session.step("listen", |_| {
        json!({
            "raw_protocol": raw_protocol_name(plan.raw),
            "filters": plan.filters,
            "frames": count,
            "ended": ended_name(capture.ended),
            "capture": crate::report::escaped(&file.path),
            "capture_written": lost.is_none(),
            "text": format!(
                "{count} {}, ended by the {}. Nothing was sent{}",
                plural(count, "frame"),
                match capture.ended {
                    Ended::FrameLimit => "frame limit",
                    Ended::TimeLimit => "time limit",
                },
                if lost.is_some() {
                    ". The capture could NOT be written: the frames are lost"
                } else {
                    ""
                }
            ),
        })
    });
    let mut failures: Vec<Failure> = Vec::new();
    if let Some(why) = &lost {
        failures.push(Failure::new(
            Kind::CaptureLost,
            format!(
                "the capture could not be written, so the {count} {} that were heard are \
                 lost: {why}. On a vehicle this stops the procedure of \
                 docs/first-vehicle.md: the listen is not made again to get them.",
                plural(count, "frame")
            ),
        ));
    }
    let read_path = if !plan.prove_read_path {
        ReadPath::NotChecked
    } else if interrupt.raised() {
        ReadPath::NotSent("the command was interrupted, and sends nothing more".into())
    } else {
        // Also after a capture that was lost: whether the read path is back does not
        // depend on the file.
        let (read_path, failure) = prove_read_path(device, protocol, privacy, "the listen");
        failures.extend(failure);
        read_path
    };
    if interrupt.raised() {
        failures.push(Failure::new(
            Kind::Interrupted,
            format!(
                "interrupted: the listen had ended and the adapter is back on {}. Nothing \
                 more was sent.",
                protocol_name(protocol)
            ),
        ));
    }
    Ok((
        Heard {
            raw: plan.raw,
            filters: plan.filters.clone(),
            frame_limit: plan.frames,
            time_limit_ms: plan.duration_ms,
            capture,
            file: file.path,
            lost,
            read_path,
        },
        together(failures),
    ))
}

/// One failure for several: the kind of the first, which is the one that happened
/// first, and every message.
pub(crate) fn together(failures: Vec<Failure>) -> Option<Failure> {
    let kind = failures.first()?.kind;
    let messages: Vec<String> = failures
        .into_iter()
        .map(|failure| failure.message)
        .collect();
    Some(Failure::new(kind, messages.join("\n")))
}

/// Sends `01 00` to the OBD functional address of `protocol` and says whether an answer
/// proved the framing, in the words of `docs/first-vehicle.md`, step 2. `after` is what
/// the request follows: `the listen`, `the raw session`.
pub(crate) fn prove_read_path<D: Device>(
    device: &mut D,
    protocol: Protocol,
    privacy: &Privacy,
    after: &str,
) -> (ReadPath, Option<Failure>) {
    let target = obd_target(protocol);
    let to = target.request_id();
    let not_shown = |failure: Failure| {
        (
            ReadPath::NotShown {
                to,
                why: failure.message.clone(),
            },
            Some(failure),
        )
    };
    let request = match ReadRequest::new(&PROVING_REQUEST) {
        Ok(request) => request,
        Err(error) => return not_shown(Failure::driver(&error, privacy)),
    };
    let answers = match device.request(&target, &request) {
        Ok(answers) => answers,
        Err(error) => {
            let failure = Failure::driver(&error, privacy);
            return not_shown(Failure::new(
                failure.kind,
                format!(
                    "the request after {after} failed, so the adapter is not as the \
                     driver believes. On a vehicle: pull the adapter out of the \
                     diagnostic connector.\n{}",
                    failure.message
                ),
            ));
        }
    };
    if answers.is_empty() {
        return not_shown(Failure::new(
            Kind::NotShown,
            format!(
                "`01 00` to {to} after {after}: no answer; framing not proven. The \
                 read path is not shown to be back"
            ),
        ));
    }
    if !device.framing_proven_for(&request) {
        return not_shown(Failure::new(
            Kind::NotShown,
            format!(
                "`01 00` to {to} after {after}: framing NOT proven: no answer is a \
                 response to service 01 PID 00"
            ),
        ));
    }
    let answered_by = answers
        .iter()
        .map(|answer| target.id_bits().format_id(answer.id))
        .collect();
    (ReadPath::Proven { to, answered_by }, None)
}

/// A failure of the driver while listening. The two faults that say something about
/// the listen itself have their own wording.
pub fn listen_failure(error: &obdkit_stn::Error, privacy: &Privacy) -> Failure {
    match error {
        obdkit_stn::Error::Fault {
            fault: Fault::BufferFull,
            command,
        } => Failure::new(
            Kind::Driver,
            format!(
                "adapter buffer full on `{command}`: the filters let more frames \
                 through than the adapter can deliver, and no frame is kept, because a \
                 capture with a hole in it shows nothing. On a vehicle this stops the \
                 procedure of docs/first-vehicle.md. Where a listen may be repeated, \
                 the remedy is narrower filters."
            ),
        ),
        obdkit_stn::Error::Fault {
            fault: Fault::RxError,
            command,
        } => Failure::new(
            Kind::Driver,
            format!(
                "CAN receive error on `{command}`: the adapter saw an error in a frame \
                 it received, which is the sign of a bus at another bit rate than the \
                 raw preset's. No frame is kept. On a vehicle this stops the procedure \
                 of docs/first-vehicle.md: pull the adapter out of the diagnostic \
                 connector, and do not listen at another bit rate to see whether it \
                 works."
            ),
        ),
        other => Failure::driver(other, privacy),
    }
}

impl Heard {
    /// How many frames each identifier sent, with the shortest and the longest.
    fn identifiers(&self) -> Vec<(CanId, usize, usize, usize)> {
        let mut seen: BTreeMap<u32, (CanId, usize, usize, usize)> = BTreeMap::new();
        for frame in &self.capture.frames {
            let length = frame.data.len();
            let entry = seen
                .entry(frame.id.raw())
                .or_insert((frame.id, 0, length, length));
            entry.1 += 1;
            entry.2 = entry.2.min(length);
            entry.3 = entry.3.max(length);
        }
        seen.into_values().collect()
    }

    /// Whether any frame has data, which is what masking leaves out.
    fn has_data(&self) -> bool {
        self.capture
            .frames
            .iter()
            .any(|frame| !frame.data.is_empty())
    }

    pub(crate) fn write_text(&self, out: &mut String, privacy: &Privacy) -> std::fmt::Result {
        writeln!(out, "Listened on {}", describe_raw_protocol(self.raw))?;
        writeln!(out, "Filters: {}", self.filters.join(", "))?;
        let count = self.capture.frames.len();
        let (ended, limits) = match self.capture.ended {
            Ended::FrameLimit => (
                "frame limit",
                format!(
                    "{} frames; the time limit was {} ms",
                    self.frame_limit, self.time_limit_ms
                ),
            ),
            Ended::TimeLimit => (
                "time limit",
                format!(
                    "{} ms; the frame limit was {}",
                    self.time_limit_ms, self.frame_limit
                ),
            ),
        };
        writeln!(
            out,
            "{count} {}, ended by the {ended} ({limits})",
            plural(count, "frame")
        )?;
        if count == 0 {
            writeln!(
                out,
                "Nothing was heard: no frame with a listed identifier passed in that time"
            )?;
        } else {
            writeln!(out, "Identifiers heard")?;
            for (id, frames, shortest, longest) in self.identifiers() {
                writeln!(
                    out,
                    "  {id}: {frames} {} of {}",
                    plural(frames, "frame"),
                    lengths(shortest, longest)
                )?;
            }
        }
        if self.has_data() {
            if privacy.may_print_raw() {
                writeln!(
                    out,
                    "Frames (ms after the listen started, identifier, data)"
                )?;
                for frame in &self.capture.frames {
                    writeln!(out, "  {}", frame_line(frame))?;
                }
            } else {
                writeln!(
                    out,
                    "Frame data is not shown: it can hold identifiers.{}",
                    if self.lost.is_none() {
                        " It is in the capture"
                    } else {
                        ""
                    }
                )?;
            }
        }
        match &self.lost {
            None => writeln!(
                out,
                "Capture: {} (raw: every frame in full. It stays under local/)",
                crate::report::escaped(&self.file)
            )?,
            Some(why) => writeln!(
                out,
                "Capture: NOT written, and the frames are lost: {}",
                crate::report::escaped(why)
            )?,
        }
        writeln!(out, "{}", self.read_path.text())
    }

    pub(crate) fn json(&self, object: &mut Map<String, Json>, privacy: &Privacy) {
        object.insert("raw_protocol".into(), json!(raw_protocol_name(self.raw)));
        object.insert("preset".into(), json!(self.raw.preset()));
        object.insert("filters".into(), json!(self.filters));
        object.insert("frame_limit".into(), json!(self.frame_limit));
        object.insert("time_limit_ms".into(), json!(self.time_limit_ms));
        object.insert("frames".into(), json!(self.capture.frames.len()));
        object.insert("ended".into(), json!(ended_name(self.capture.ended)));
        let identifiers: Vec<Json> = self
            .identifiers()
            .into_iter()
            .map(|(id, frames, shortest, longest)| {
                json!({
                    "identifier": id.to_string(),
                    "frames": frames,
                    "shortest_bytes": shortest,
                    "longest_bytes": longest,
                })
            })
            .collect();
        object.insert("identifiers".into(), json!(identifiers));
        if self.has_data() && privacy.may_print_raw() {
            let frames: Vec<Json> = self
                .capture
                .frames
                .iter()
                .map(|frame| {
                    json!({
                        "at_ms": u64::try_from(frame.at.as_millis()).unwrap_or(u64::MAX),
                        "identifier": frame.id.to_string(),
                        "data": crate::device::hex(&frame.data),
                    })
                })
                .collect();
            object.insert("frame_data".into(), json!(frames));
        }
        object.insert("capture".into(), json!(self.file));
        object.insert("capture_written".into(), json!(self.lost.is_none()));
        let read_path = self.read_path.json();
        object.insert("read_path_check".into(), read_path);
    }
}

/// One frame as a line: the time, the identifier and the data.
fn frame_line(frame: &RawFrame) -> String {
    if frame.data.is_empty() {
        format!("{} {} (no data)", frame.at.as_millis(), frame.id)
    } else {
        format!(
            "{} {} {}",
            frame.at.as_millis(),
            frame.id,
            crate::device::hex(&frame.data)
        )
    }
}

/// `word` for one, and with an `s` for any other number.
pub(crate) fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_owned()
    } else {
        format!("{word}s")
    }
}

/// The lengths of some frames in words.
fn lengths(shortest: usize, longest: usize) -> String {
    if shortest == longest {
        format!("{shortest} {}", plural(shortest, "byte"))
    } else {
        format!("{shortest} to {longest} bytes")
    }
}
