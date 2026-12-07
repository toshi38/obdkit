//! What the tool needs from an adapter, the pause it keeps between requests, and the
//! proving read it makes when the driver asks for one.

use crate::session::Session;
use obdkit_diag::Transport;
use obdkit_stn::write::{
    Digest, DryRun, Operation, Outcome, Refusal, Resolution, Surroundings, UnitTarget,
};
use obdkit_stn::{
    Adapter, CanId, CanTarget, Ended, Identity, Listen, ListenLimits, Message, Protocol, RawFrame,
    RawProtocol, RawSanction, RawSession, ReadRequest, Receiver, Unconfirmed,
};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// An adapter: a [`Transport`] for requests, plus the few settings and facts the tool uses.
///
/// Implemented for [`obdkit_stn::Adapter`]. It sends what the driver sends and nothing
/// else: a [`ReadRequest`], and in a raw session a frame that the session's
/// [`RawSanction`] admits. Listening sends nothing.
pub trait Device: Transport {
    /// The adapter's hardware, firmware and serial number.
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity>;
    /// The voltage at the OBD connector's battery pin, in volts.
    fn voltage(&mut self) -> obdkit_stn::error::Result<f32>;
    /// The adapter's description of the selected protocol.
    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String>;
    /// Selects a protocol preset.
    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()>;
    /// Sets how long the adapter waits for answers, in milliseconds.
    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()>;
    /// Whether an answer has shown that the adapter frames a request like `request` as
    /// ISO 15765-2 requires (`docs/driver.md`, "The framing proof"). Sends nothing.
    fn framing_proven_for(&self, request: &ReadRequest) -> bool;
    /// Listens on a raw preset, hands each frame to `receiver` as it arrives, and says
    /// whether the frames handed over are confirmed as the whole capture
    /// (`Adapter::listen_with`). Sends nothing. A protocol must be selected, and is
    /// selected again afterwards.
    fn listen(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
        receiver: &mut dyn Receiver,
    ) -> Result<Ended, Unconfirmed>;
    /// Enters a raw session under `sanction` for at most `limit`, hands it to `during`
    /// and closes it. `during` is not called when the session is not entered. A protocol
    /// must be selected, and is selected again by closing.
    fn raw_session(
        &mut self,
        sanction: RawSanction,
        limit: Duration,
        during: &mut dyn FnMut(&mut dyn RawExchange),
    ) -> RawEnd;
    /// Runs one job of the write gate (`obdkit_stn::write`): a dry run, an execute by
    /// digest, or resolving a write without an outcome. A protocol must be selected.
    /// Only an execute can send a request that changes a control unit, once, and only
    /// after the gate's own checks and the typed confirmation.
    fn gate(&mut self, job: GateJob<'_>, surroundings: &mut Surroundings<'_>) -> GateEnd;
}

/// One job of the write gate.
#[derive(Debug, Clone, Copy)]
pub enum GateJob<'a> {
    /// Identify, plan, keep the record. Reads only.
    DryRun {
        unit: UnitTarget,
        operation: &'static Operation,
    },
    /// Identify, plan, confirm against the digest of a dry run, execute.
    Execute {
        unit: UnitTarget,
        operation: &'static Operation,
        previewed: Digest,
    },
    /// Read back what the unit holds, against the value saved before a write to the
    /// vehicle with this identification number. Reads only.
    Resolve {
        unit: UnitTarget,
        vin: &'a str,
        saved: &'a [u8],
    },
}

/// How a job of the write gate ended.
#[derive(Debug)]
pub enum GateEnd {
    DryRun(DryRun),
    Outcome(Outcome),
    Resolved(Result<Resolution, Refusal>),
}

/// An open raw session, as far as the tool uses one: it sends one frame and returns the
/// frames heard in its response window. What is sent is the driver's to admit or refuse.
pub trait RawExchange {
    fn exchange(&mut self, id: CanId, data: &[u8]) -> obdkit_stn::error::Result<Vec<RawFrame>>;
}

impl RawExchange for RawSession<'_> {
    fn exchange(&mut self, id: CanId, data: &[u8]) -> obdkit_stn::error::Result<Vec<RawFrame>> {
        RawSession::exchange(self, id, data)
    }
}

/// How a raw session ended.
#[derive(Debug)]
pub enum RawEnd {
    /// The driver did not enter it: it refused the sanction, heard nothing on the bus,
    /// or failed while setting up. Nothing was sent.
    NotEntered(obdkit_stn::Error),
    /// It was entered and has been closed, with what closing said.
    Closed(obdkit_stn::error::Result<()>),
}

impl Device for Adapter {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        Adapter::identity(self)
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        Adapter::voltage(self)
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        Adapter::protocol_description(self)
    }

    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()> {
        Adapter::set_protocol(self, protocol)
    }

    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()> {
        Adapter::set_response_timeout(self, milliseconds)
    }

    fn framing_proven_for(&self, request: &ReadRequest) -> bool {
        Adapter::framing_proven_for(self, request)
    }

    fn listen(
        &mut self,
        listen: &Listen,
        limits: ListenLimits,
        receiver: &mut dyn Receiver,
    ) -> Result<Ended, Unconfirmed> {
        Adapter::listen_with(self, listen, limits, receiver)
    }

    fn raw_session(
        &mut self,
        sanction: RawSanction,
        limit: Duration,
        during: &mut dyn FnMut(&mut dyn RawExchange),
    ) -> RawEnd {
        match Adapter::raw_session(self, sanction, limit) {
            Err(error) => RawEnd::NotEntered(error),
            Ok(mut session) => {
                during(&mut session);
                RawEnd::Closed(session.close())
            }
        }
    }

    fn gate(&mut self, job: GateJob<'_>, surroundings: &mut Surroundings<'_>) -> GateEnd {
        match job {
            GateJob::DryRun { unit, operation } => GateEnd::DryRun(obdkit_stn::write::dry_run(
                self,
                unit,
                operation,
                surroundings,
            )),
            GateJob::Execute {
                unit,
                operation,
                previewed,
            } => GateEnd::Outcome(obdkit_stn::write::execute(
                self,
                unit,
                operation,
                &previewed,
                surroundings,
            )),
            GateJob::Resolve { unit, vin, saved } => GateEnd::Resolved(obdkit_stn::write::resolve(
                self,
                unit,
                vin,
                saved,
                surroundings.records,
            )),
        }
    }
}

/// A transport that leaves at least `interval` between the end of one request and the
/// start of the next, so a control unit is never asked in a tight loop.
pub struct Paced<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    interval: Duration,
    last: Option<Instant>,
    sleep: fn(Duration),
}

impl<'t, T: Transport + ?Sized> Paced<'t, T> {
    pub fn new(transport: &'t mut T, interval: Duration) -> Self {
        Self::with_sleep(transport, interval, std::thread::sleep)
    }

    /// Like [`Paced::new`], waiting with `sleep`.
    pub fn with_sleep(transport: &'t mut T, interval: Duration, sleep: fn(Duration)) -> Self {
        Paced {
            transport,
            interval,
            last: None,
            sleep,
        }
    }
}

impl<T: Transport + ?Sized> Transport for Paced<'_, T> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        if let Some(last) = self.last {
            let wait = self.interval.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                (self.sleep)(wait);
            }
        }
        let result = self.transport.request(target, request);
        self.last = Some(Instant::now());
        result
    }
}

/// The request that proves the framing: OBD service 01, PID 00. Without its length byte
/// it is service 00, which no diagnostic protocol defines.
pub const PROVING_REQUEST: [u8; 2] = [0x01, 0x00];

/// The longest request that fits one frame, in bytes.
const LONGEST_SINGLE_FRAME: usize = 7;

/// A transport that makes the proving read when the driver asks for one.
///
/// The driver refuses a request that could be another request without its ISO 15765-2
/// length byte until an answer has shown that the adapter adds that byte
/// (`obdkit_stn::Error::FramingUnproven`, `docs/driver.md`, "The framing proof"). When
/// it does, this transport sends `01 00` to the same target and then the request again.
/// It says so on `notes` before the proving read, and says how the read ended, and puts
/// the same lines in the session log. If the
/// driver still refuses, the refusal is returned and the request is not sent. A refused
/// request longer than one frame gets no proving read, because `01 00` proves nothing
/// about how the adapter segments: the refusal is returned with that said.
///
/// It holds no state of its own: whether the framing is proven is the driver's to say,
/// each time.
pub struct Proving<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    notes: &'t mut dyn Write,
    session: &'t Session,
}

impl<'t, T: Transport + ?Sized> Proving<'t, T> {
    pub fn new(transport: &'t mut T, notes: &'t mut dyn Write, session: &'t Session) -> Self {
        Proving {
            transport,
            notes,
            session,
        }
    }

    /// Writes a line to the notes and to the session log, where `stage` says which
    /// point of the check it is. Nothing more can be done if the notes cannot be
    /// written.
    fn note(&mut self, stage: &str, line: std::fmt::Arguments<'_>) {
        let line = line.to_string();
        let _ = writeln!(self.notes, "obdkit: {line}");
        self.session.framing_check(stage, &line);
    }
}

impl<T: Transport + ?Sized> Transport for Proving<'_, T> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        match self.transport.request(target, request) {
            Err(obdkit_stn::Error::FramingUnproven(_)) => {}
            other => return other,
        }
        let to = target.request_id();
        let asked = hex(request.bytes());
        if request.bytes().len() > LONGEST_SINGLE_FRAME {
            // `01 00` is a request of one frame, and the driver holds the proof for
            // longer requests apart: it cannot help here.
            self.note(
                "not-made",
                format_args!(
                    "framing check: `{asked}` is longer than one frame, and no answer \
                     has shown that the adapter segments such a request with the ISO \
                     15765-2 control bytes. `01 00` cannot show that, so no proving \
                     read is made. `{asked}` was not sent."
                ),
            );
            return Err(obdkit_stn::Error::FramingUnproven(format!(
                "`{asked}` to {to} is longer than one frame. The proof for such \
                 requests is an answer to a long request with no byte from 01 to 07 and \
                 no byte 10 in it, which this tool does not send"
            )));
        }
        self.note(
            "needed",
            format_args!(
                "framing check: `{asked}` is not sent until an answer has shown that \
                 the adapter puts the ISO 15765-2 length byte in front of a request. \
                 Sending `01 00` to {to} first."
            ),
        );
        let proving = ReadRequest::new(&PROVING_REQUEST)?;
        let answers = match self.transport.request(target, &proving) {
            Ok(answers) => answers,
            Err(error) => {
                self.note(
                    "failed",
                    format_args!(
                        "framing check failed: `01 00` to {to} ended in an error. \
                         `{asked}` was not sent."
                    ),
                );
                return Err(error);
            }
        };
        match self.transport.request(target, request) {
            Err(obdkit_stn::Error::FramingUnproven(_)) => {
                self.note(
                    "failed",
                    format_args!(
                        "framing check failed: `01 00` to {to} was not answered with a \
                         response to service 01 PID 00. `{asked}` was not sent."
                    ),
                );
                Err(obdkit_stn::Error::FramingUnproven(format!(
                    "`{asked}` to {to}. The proving read `01 00` to the same target was \
                     not answered as service 01: either nothing there answers OBD \
                     service 01, or the adapter does not put the ISO 15765-2 length \
                     byte in front of a request"
                )))
            }
            other => {
                // The driver went on, so it took one of the answers as proof. Say
                // which kind it was.
                let how = if answers
                    .iter()
                    .any(|answer| answer.data.starts_with(&[0x41, 0x00]))
                {
                    "was answered with a positive response to service 01 PID 00"
                } else if answers
                    .iter()
                    .any(|answer| matches!(answer.data[..], [0x7F, 0x01, _]))
                {
                    "was answered with a negative response that names service 01, so \
                     it was read as service 01"
                } else {
                    "drew an answer that the driver took as proof"
                };
                self.note(
                    "passed",
                    format_args!("framing check passed: `01 00` to {to} {how}."),
                );
                other
            }
        }
    }
}

/// Bytes as hex with spaces between them.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let digits: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    digits.join(" ")
}

/// The protocols `--protocol` can name, each with the name it is chosen by.
pub const PROTOCOLS: [(&str, Protocol); 5] = [
    ("hs-can-500", Protocol::HsCan500Kbps),
    ("hs-can-250", Protocol::HsCan250Kbps),
    ("ms-can-125", Protocol::MsCan125Kbps),
    ("hs-can-500-29bit", Protocol::HsCan500Kbps29Bit),
    ("hs-can-250-29bit", Protocol::HsCan250Kbps29Bit),
];

/// The name `--protocol` takes for `protocol`.
pub fn protocol_name(protocol: Protocol) -> &'static str {
    PROTOCOLS
        .iter()
        .find(|(_, known)| *known == protocol)
        .map_or("unnamed", |(name, _)| name)
}

/// The bus bit rate of `protocol`, in bits per second.
pub fn bit_rate(protocol: Protocol) -> u32 {
    match protocol {
        Protocol::HsCan500Kbps | Protocol::HsCan500Kbps29Bit => 500_000,
        Protocol::HsCan250Kbps | Protocol::HsCan250Kbps29Bit => 250_000,
        Protocol::MsCan125Kbps => 125_000,
    }
}

/// `protocol` in words: the bus, the bit rate and the identifier length.
pub fn describe_protocol(protocol: Protocol) -> String {
    let bus = match protocol {
        Protocol::MsCan125Kbps => "medium speed CAN (pins 3 and 11)",
        _ => "high speed CAN (pins 6 and 14)",
    };
    format!(
        "{}: {bus}, {} kbps, {} identifiers",
        protocol_name(protocol),
        bit_rate(protocol) / 1000,
        protocol.id_bits()
    )
}

/// The raw presets `--raw-protocol` can name, each with the name it is chosen by. The
/// names differ from those of `--protocol`, so that neither is taken for the other.
pub const RAW_PROTOCOLS: [(&str, RawProtocol); 4] = [
    ("raw-hs-500-11bit", RawProtocol::HsCan500Kbps11Bit),
    ("raw-hs-500-29bit", RawProtocol::HsCan500Kbps29Bit),
    ("raw-ms-125-11bit", RawProtocol::MsCan125Kbps11Bit),
    ("raw-ms-125-29bit", RawProtocol::MsCan125Kbps29Bit),
];

/// The raw preset `name` stands for.
pub fn raw_protocol_named(name: &str) -> Option<RawProtocol> {
    RAW_PROTOCOLS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, protocol)| *protocol)
}

/// The name `--raw-protocol` takes for `protocol`.
pub fn raw_protocol_name(protocol: RawProtocol) -> &'static str {
    RAW_PROTOCOLS
        .iter()
        .find(|(_, known)| *known == protocol)
        .map_or("unnamed", |(name, _)| name)
}

/// A CAN bus of the diagnostic connector at the bit rate it is used with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// Pins 6 and 14 at 500 kbit/s.
    HighSpeed500,
    /// Pins 6 and 14 at 250 kbit/s.
    HighSpeed250,
    /// Pins 3 and 11 at 125 kbit/s.
    MediumSpeed125,
}

/// The bus and bit rate requests on `protocol` are sent with.
pub fn bus_of(protocol: Protocol) -> Wire {
    match protocol {
        Protocol::HsCan500Kbps | Protocol::HsCan500Kbps29Bit => Wire::HighSpeed500,
        Protocol::HsCan250Kbps | Protocol::HsCan250Kbps29Bit => Wire::HighSpeed250,
        Protocol::MsCan125Kbps => Wire::MediumSpeed125,
    }
}

/// The bus and bit rate the raw preset `protocol` listens and transmits with.
pub fn raw_bus_of(protocol: RawProtocol) -> Wire {
    match protocol {
        RawProtocol::HsCan500Kbps11Bit | RawProtocol::HsCan500Kbps29Bit => Wire::HighSpeed500,
        RawProtocol::MsCan125Kbps11Bit | RawProtocol::MsCan125Kbps29Bit => Wire::MediumSpeed125,
    }
}

/// The raw preset `protocol` in words: the bus, the bit rate, the identifier length and
/// the preset number.
pub fn describe_raw_protocol(protocol: RawProtocol) -> String {
    let bus = match raw_bus_of(protocol) {
        Wire::MediumSpeed125 => "raw medium speed CAN (pins 3 and 11), 125 kbps",
        Wire::HighSpeed500 | Wire::HighSpeed250 => "raw high speed CAN (pins 6 and 14), 500 kbps",
    };
    format!(
        "{}: {bus}, {} identifiers, preset {}",
        raw_protocol_name(protocol),
        protocol.id_bits(),
        protocol.preset()
    )
}

/// The only `cu.usbserial-*` device in `directory`, if there is exactly one.
///
/// The names it reports hold adapter serial numbers, so callers print them through
/// [`crate::privacy::Privacy::port`].
pub fn find_port(directory: &Path) -> Result<String, PortError> {
    let mut found: Vec<String> = std::fs::read_dir(directory)
        .map_err(|error| PortError::Unreadable(format!("{}: {error}", directory.display())))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("cu.usbserial-"))
        .map(|name| directory.join(name).display().to_string())
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(PortError::None),
        _ => Err(PortError::Several(found)),
    }
}

/// Why no serial device was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError {
    /// The directory of devices could not be listed.
    Unreadable(String),
    /// There is no `cu.usbserial-*` device.
    None,
    /// There are several, with these paths.
    Several(Vec<String>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{engine, Fake};
    use std::sync::Mutex;

    static SLEEPS: Mutex<Vec<Duration>> = Mutex::new(Vec::new());

    fn record(duration: Duration) {
        SLEEPS.lock().unwrap().push(duration);
    }

    #[test]
    fn a_pause_is_kept_between_requests_and_not_before_the_first() {
        let interval = Duration::from_secs(3600);
        let mut fake = Fake::new()
            .on(engine(), &[0x22, 0xF1, 0x00], &[])
            .on(engine(), &[0x22, 0xF1, 0x01], &[])
            .on(engine(), &[0x22, 0xF1, 0x02], &[]);
        let mut paced = Paced::with_sleep(&mut fake, interval, record);
        for low in 0..3u8 {
            let request = ReadRequest::new(&[0x22, 0xF1, low]).unwrap();
            assert!(paced.request(&engine(), &request).unwrap().is_empty());
        }
        fake.finish();
        let sleeps = SLEEPS.lock().unwrap().clone();
        assert_eq!(sleeps.len(), 2, "{sleeps:?}");
        for sleep in sleeps {
            assert!(sleep <= interval && sleep > interval - Duration::from_secs(60));
        }
    }

    #[test]
    fn no_pause_without_an_interval_and_errors_pass_through() {
        fn never(_: Duration) {
            panic!("slept without an interval");
        }
        let mut fake = Fake::new()
            .fails(
                engine(),
                &[0x22, 0xF1, 0x00],
                obdkit_stn::Error::AdapterReset,
            )
            .on(
                engine(),
                &[0x22, 0xF1, 0x00],
                &[(0x7E8, &[0x62, 0xF1, 0x00, 0x01])],
            );
        let mut paced = Paced::with_sleep(&mut fake, Duration::ZERO, never);
        let request = ReadRequest::new(&[0x22, 0xF1, 0x00]).unwrap();
        assert!(matches!(
            paced.request(&engine(), &request),
            Err(obdkit_stn::Error::AdapterReset)
        ));
        assert_eq!(paced.request(&engine(), &request).unwrap().len(), 1);
        fake.finish();
    }

    #[test]
    fn the_proving_transport_passes_everything_but_the_refusal_through_untouched() {
        let mut fake = Fake::new()
            .on(
                engine(),
                &[0x22, 0xF1, 0x00],
                &[(0x7E8, &[0x62, 0xF1, 0x00, 0x01])],
            )
            .fails(engine(), &[0x01, 0x0C], obdkit_stn::Error::AdapterReset)
            .on(engine(), &[0x01, 0x0C], &[]);
        let mut notes = Vec::new();
        let session = Session::off();
        let mut proving = Proving::new(&mut fake, &mut notes, &session);
        let record = ReadRequest::new(&[0x22, 0xF1, 0x00]).unwrap();
        let speed = ReadRequest::new(&[0x01, 0x0C]).unwrap();
        assert_eq!(proving.request(&engine(), &record).unwrap().len(), 1);
        assert!(matches!(
            proving.request(&engine(), &speed),
            Err(obdkit_stn::Error::AdapterReset)
        ));
        assert!(proving.request(&engine(), &speed).unwrap().is_empty());
        fake.finish();
        assert_eq!(fake.sent.len(), 3);
        assert!(notes.is_empty());
    }

    #[test]
    fn the_proving_transport_asks_the_driver_each_time_and_keeps_nothing() {
        let refusal = || obdkit_stn::Error::FramingUnproven("unproven".into());
        let speed: &[u8] = &[0x01, 0x0C];
        // Refused, proven, sent. Refused again later (the driver lost the proof): the
        // proving read is made again.
        let mut fake = Fake::new()
            .fails(engine(), speed, refusal())
            .on(
                engine(),
                &PROVING_REQUEST,
                &[(0x7E8, &[0x41, 0x00, 0, 0, 0, 0])],
            )
            .on(engine(), speed, &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])])
            .fails(engine(), speed, refusal())
            .on(engine(), &PROVING_REQUEST, &[])
            .fails(engine(), speed, refusal());
        let mut notes = Vec::new();
        let session = Session::off();
        let mut proving = Proving::new(&mut fake, &mut notes, &session);
        let request = ReadRequest::new(speed).unwrap();
        assert_eq!(proving.request(&engine(), &request).unwrap().len(), 1);
        assert!(matches!(
            proving.request(&engine(), &request),
            Err(obdkit_stn::Error::FramingUnproven(_))
        ));
        fake.finish();
        let notes = String::from_utf8(notes).unwrap();
        let lines: Vec<&str> = notes.lines().collect();
        assert_eq!(lines.len(), 4, "{notes}");
        assert!(lines[0].starts_with("obdkit: framing check: `01 0C` is not sent until"));
        assert!(lines[0].ends_with("Sending `01 00` to 7E0 first."));
        assert!(lines[1].starts_with("obdkit: framing check passed"));
        assert!(lines[2].starts_with("obdkit: framing check: `01 0C`"));
        assert!(lines[3].starts_with("obdkit: framing check failed"));
        assert!(lines[3].ends_with("`01 0C` was not sent."));
    }

    #[test]
    fn a_refused_request_longer_than_one_frame_gets_no_proving_read() {
        let several: &[u8] = &[0x22, 0xF1, 0x01, 0xF1, 0x02, 0xF1, 0x03, 0xF1, 0x04];
        let mut fake = Fake::new().fails(
            engine(),
            several,
            obdkit_stn::Error::FramingUnproven("unproven".into()),
        );
        let mut notes = Vec::new();
        let session = Session::off();
        let mut proving = Proving::new(&mut fake, &mut notes, &session);
        let request = ReadRequest::new(several).unwrap();
        let Err(obdkit_stn::Error::FramingUnproven(why)) = proving.request(&engine(), &request)
        else {
            panic!("sent");
        };
        // Nothing but the refused request was asked of the driver.
        fake.finish();
        assert_eq!(fake.sent.len(), 1);
        assert!(why.contains("longer than one frame"), "{why}");
        assert!(!why.contains("was not answered"), "{why}");
        let notes = String::from_utf8(notes).unwrap();
        assert_eq!(notes.lines().count(), 1, "{notes}");
        assert!(notes.contains("no proving read is made"), "{notes}");
        assert!(notes.contains("was not sent"), "{notes}");
        assert!(!notes.contains("Sending `01 00`"), "{notes}");
        let failure = crate::failure::Failure::driver(
            &obdkit_stn::Error::FramingUnproven(why),
            &crate::privacy::Privacy::new(false),
        );
        assert!(failure.message.contains("longer than one frame"));
        assert!(!failure.message.contains("proving read `01 00`"));
    }

    #[test]
    fn a_proof_is_said_to_be_the_kind_of_answer_it_was() {
        let refusal = || obdkit_stn::Error::FramingUnproven("unproven".into());
        let speed: &[u8] = &[0x01, 0x0C];
        for (answer, said) in [
            (
                &[0x7F, 0x01, 0x12][..],
                "was answered with a negative response that names service 01",
            ),
            (
                &[0x41, 0x00, 0, 0, 0, 0],
                "was answered with a positive response to service 01 PID 00",
            ),
            (&[0x55], "drew an answer that the driver took as proof"),
        ] {
            let mut fake = Fake::new()
                .fails(engine(), speed, refusal())
                .on(engine(), &PROVING_REQUEST, &[(0x7E8, answer)])
                .on(engine(), speed, &[]);
            let mut notes = Vec::new();
            let session = Session::off();
            let mut proving = Proving::new(&mut fake, &mut notes, &session);
            let request = ReadRequest::new(speed).unwrap();
            proving.request(&engine(), &request).unwrap();
            let notes = String::from_utf8(notes).unwrap();
            assert!(notes.contains("framing check passed"), "{notes}");
            assert!(notes.contains(said), "{notes}");
            if answer[0] == 0x7F {
                assert!(!notes.contains("positive response"), "{notes}");
            }
        }
    }

    #[test]
    fn the_proving_request_is_one_the_driver_sends_before_the_framing_is_proven() {
        let request = ReadRequest::new(&PROVING_REQUEST).unwrap();
        assert!(request.inert_if_unframed());
        assert_eq!(request.bytes(), [0x01, 0x00]);
    }

    #[test]
    fn every_protocol_has_a_name_a_bit_rate_and_a_description() {
        let all = [
            (Protocol::HsCan500Kbps, "hs-can-500", 500_000, "11-bit"),
            (Protocol::HsCan250Kbps, "hs-can-250", 250_000, "11-bit"),
            (Protocol::MsCan125Kbps, "ms-can-125", 125_000, "11-bit"),
            (
                Protocol::HsCan500Kbps29Bit,
                "hs-can-500-29bit",
                500_000,
                "29-bit",
            ),
            (
                Protocol::HsCan250Kbps29Bit,
                "hs-can-250-29bit",
                250_000,
                "29-bit",
            ),
        ];
        assert_eq!(all.len(), PROTOCOLS.len());
        for (protocol, name, rate, bits) in all {
            assert_eq!(protocol_name(protocol), name);
            assert_eq!(bit_rate(protocol), rate);
            let words = describe_protocol(protocol);
            assert!(words.starts_with(name) && words.contains(bits), "{words}");
            assert!(words.contains(&format!("{} kbps", rate / 1000)), "{words}");
        }
        assert!(describe_protocol(Protocol::MsCan125Kbps).contains("medium speed"));
    }

    #[test]
    fn finds_the_port_only_when_there_is_exactly_one() {
        let directory =
            std::env::temp_dir().join(format!("obdkit-cli-find-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        assert_eq!(find_port(&directory), Err(PortError::None));

        std::fs::write(directory.join("cu.Bluetooth-Incoming-Port"), b"").unwrap();
        std::fs::write(directory.join("tty.usbserial-A"), b"").unwrap();
        std::fs::write(directory.join("cu.usbserial-A"), b"").unwrap();
        assert_eq!(
            find_port(&directory).unwrap(),
            directory.join("cu.usbserial-A").display().to_string()
        );

        std::fs::write(directory.join("cu.usbserial-B"), b"").unwrap();
        let Err(PortError::Several(found)) = find_port(&directory) else {
            panic!("expected several devices");
        };
        assert_eq!(found.len(), 2);
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(matches!(
            find_port(&directory),
            Err(PortError::Unreadable(_))
        ));
    }
}
