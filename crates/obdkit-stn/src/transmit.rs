//! Raw CAN transmit: the sanction a caller gives, and the session that sends under it.
//!
//! A raw frame is bytes to an identifier, and the driver cannot tell from its shape what
//! it does. So nothing is sent unless the caller has said, for this one session, what may
//! be: a [`RawSanction`] names the raw preset, the identifiers that may be transmitted
//! on, for each the [`Framing`] its frames belong to, the units that may be addressed
//! and what may be read from each ([`UnitReads`]), and the identifiers answers are
//! expected from. [`Adapter::raw_session`]
//! takes the sanction, hears the bus at the preset's bit rate, and returns a
//! [`RawSession`], whose [`RawSession::exchange`] sends one frame at a time and only a
//! frame the framing admits as a read.
//!
//! A frame that is not a read is never sent through a session, and nothing in this
//! crate sends a raw frame that is not a read. The write gate ([`crate::write`]) sends
//! its one request on ISO 15765 and refuses a unit of a framing.
//!
//! **On a vehicle it is step 5 of `docs/first-vehicle.md`**, after the steps before
//! it. What the adapter puts on a bus for a raw transmit line has not been seen: the
//! first frame is one read of one unit, and an answer in the framing from that unit is
//! what shows that the frame went out as written (`docs/raw-can.md`, section 4).
//!
//! [`Adapter::raw_session`]: crate::Adapter::raw_session

use crate::adapter::{Adapter, CanId, Protocol};
use crate::error::{Detail, Error, Fault, Result};
use crate::framing::{Framing, UnitReads};
use crate::isotp::IdBits;
use crate::raw::{parse, IdFilter, RawFrame, RawProtocol};
use std::time::{Duration, Instant};

/// The most answer filters one sanction can have.
const MOST_ANSWER_FILTERS: usize = 8;
/// The longest a session can last.
pub(crate) const LONGEST_SESSION: Duration = Duration::from_secs(600);
/// How many frames the bit rate check asks the adapter to hear. With a count this small
/// the adapter leaves monitoring before its buffer can fill.
pub(crate) const BIT_RATE_CHECK_FRAMES: u16 = 3;
/// How long the bit rate check listens.
pub(crate) const BIT_RATE_CHECK_TIME: Duration = Duration::from_millis(500);
/// How long the adapter listens for answers to a frame that belongs to no framing.
#[cfg(feature = "bench")]
const UNCLASSIFIED_RESPONSE_WINDOW: Duration = Duration::from_millis(200);
/// What the adapter prints when a character has stopped it.
const STOPPED: &str = "STOPPED";

/// What may be sent on one identifier.
#[derive(Debug)]
enum Admits {
    /// Reads of a framing, from these units, each with what may be read from it.
    Reads {
        framing: Framing,
        units: Vec<UnitReads>,
    },
    /// These frames, each whole, and no other.
    #[cfg(feature = "bench")]
    Frames(Vec<Vec<u8>>),
}

/// What the caller has sanctioned for one raw session: the raw preset, what may be
/// transmitted, and where answers are expected from.
///
/// It has no default, cannot be read from a file and is used up by the session it
/// starts. The library keeps none.
///
/// ```
/// use obdkit_stn::{CanId, Framing, IdFilter, RawProtocol, RawSanction, UnitReads};
/// let central = IdFilter::exactly(CanId::extended(0x0120_0021).unwrap());
/// let reads = UnitReads::of(0x50).block(0xFB).identifiers(0x0000..=0x00FF);
/// let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
///     .reads(Framing::VolvoP1.request_id(), Framing::VolvoP1, &[reads])?
///     .answers_from(central)?;
/// # Ok::<(), obdkit_stn::Error>(())
/// ```
///
/// A sanction for an identifier alone does not exist, and there is no way to sanction
/// frames by their bytes:
///
/// ```compile_fail
/// use obdkit_stn::{Framing, RawProtocol, RawSanction};
/// let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
///     .transmit_on(Framing::VolvoP1.request_id());
/// ```
#[cfg_attr(
    not(feature = "bench"),
    doc = r"
Whole-frame patterns and the override for a quiet bus exist only with the cargo feature
`bench`, which a build for a vehicle does not have:

```compile_fail
use obdkit_stn::{Framing, RawProtocol, RawSanction};
let frame: &[u8] = &[0x00];
let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
    .unclassified(Framing::VolvoP1.request_id(), &[frame]);
```

```compile_fail
use obdkit_stn::{RawProtocol, RawSanction};
let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit).on_a_quiet_bus();
```
"
)]
#[cfg_attr(
    feature = "bench",
    doc = r"
With the cargo feature `bench`, for tests and a bench rig only:

```
use obdkit_stn::{CanId, RawProtocol, RawSanction};
let frame: &[u8] = &[0x00];
let sanction = RawSanction::new(RawProtocol::HsCan500Kbps11Bit)
    .unclassified(CanId::new(0x123).unwrap(), &[frame])?
    .on_a_quiet_bus();
# Ok::<(), obdkit_stn::Error>(())
```
"
)]
#[derive(Debug)]
pub struct RawSanction {
    protocol: RawProtocol,
    /// What may be transmitted, by identifier. No identifier stands twice.
    transmit: Vec<(CanId, Admits)>,
    answers: Vec<IdFilter>,
    /// Whether a bus on which nothing is heard is accepted.
    quiet_bus: bool,
}

impl RawSanction {
    /// A sanction for `protocol` that allows nothing yet. The protocol fixes the
    /// transceiver, the bit rate and the identifier length. There is no default and no
    /// automatic selection.
    pub fn new(protocol: RawProtocol) -> RawSanction {
        RawSanction {
            protocol,
            transmit: Vec::new(),
            answers: Vec::new(),
            quiet_bus: false,
        }
    }

    /// Allows reads of `framing` on `id`, from the control units in `units`, and from
    /// each only what it names: identifiers, blocks, the trouble codes. Nothing is
    /// allowed that is not named, and nothing can be named that the framing's read
    /// list does not have.
    ///
    /// Refused if the framing is not defined on the sanction's protocol, if `id` is not
    /// the identifier the framing sends on, if `units` is empty, names a unit twice,
    /// names a unit with nothing to read or something the framing does not read, or if
    /// the sanction already says what may be sent on `id`.
    pub fn reads(
        mut self,
        id: CanId,
        framing: Framing,
        units: &[UnitReads],
    ) -> Result<RawSanction> {
        if !framing.is_defined_on(self.protocol) {
            return Err(Error::RequestRefused(format!(
                "the framing {framing:?} is not defined on preset {}",
                self.protocol.preset()
            )));
        }
        if id != framing.request_id() {
            return Err(Error::RequestRefused(format!(
                "the framing {framing:?} sends on {}, not on {id}",
                framing.request_id()
            )));
        }
        framing.check_units(units)?;
        self.add(
            id,
            Admits::Reads {
                framing,
                units: units.to_vec(),
            },
        )?;
        Ok(self)
    }

    /// Expects answers from the identifiers `filter` lets through. A frame from any
    /// other identifier fails the exchange it arrives in.
    ///
    /// Refused if the filter is for identifiers that are not as long as the protocol's,
    /// and with more than eight filters.
    pub fn answers_from(mut self, filter: IdFilter) -> Result<RawSanction> {
        if filter.id_bits() != self.protocol.id_bits() {
            return Err(Error::RequestRefused(format!(
                "a filter for {} identifiers on a preset with {} ones",
                filter.id_bits(),
                self.protocol.id_bits()
            )));
        }
        if self.answers.len() == MOST_ANSWER_FILTERS {
            return Err(Error::RequestRefused(format!(
                "more than the {MOST_ANSWER_FILTERS} answer filters one sanction can have"
            )));
        }
        self.answers.push(filter);
        Ok(self)
    }

    /// The bus is known to be quiet: a session starts although nothing was heard on it.
    /// The bus is still listened to first, and a fault there still refuses.
    ///
    /// Only with the cargo feature `bench`. A vehicle bus with the ignition on is never
    /// silent, so silence there means a wrong bit rate or a wrong bus.
    #[cfg(feature = "bench")]
    pub fn on_a_quiet_bus(mut self) -> RawSanction {
        self.quiet_bus = true;
        self
    }

    /// Allows these frames on `id`, each with exactly its length and bytes, for a bus
    /// where no framing is known. A frame is sent only if it equals one of them: a
    /// prefix is not a pattern.
    ///
    /// Only with the cargo feature `bench`, for tests and a bench rig. Refused if `id`
    /// is not as long as the protocol's identifiers, with no frame, with a frame that
    /// is not 1 to 8 bytes long, or if the sanction already says what may be sent on
    /// `id`.
    #[cfg(feature = "bench")]
    pub fn unclassified(mut self, id: CanId, frames: &[&[u8]]) -> Result<RawSanction> {
        if id.bits() != self.protocol.id_bits() {
            return Err(Error::RequestRefused(format!(
                "{id} is a {} identifier and preset {} transmits with {} ones",
                id.bits(),
                self.protocol.preset(),
                self.protocol.id_bits()
            )));
        }
        if frames.is_empty() {
            return Err(Error::RequestRefused(
                "no frame: list the frames that may be sent".into(),
            ));
        }
        if let Some(frame) = frames.iter().find(|frame| !(1..=8).contains(&frame.len())) {
            return Err(Error::RequestRefused(format!(
                "a frame of {} bytes: a frame has 1 to 8",
                frame.len()
            )));
        }
        let frames = frames.iter().map(|frame| frame.to_vec()).collect();
        self.add(id, Admits::Frames(frames))?;
        Ok(self)
    }

    fn add(&mut self, id: CanId, admits: Admits) -> Result<()> {
        if self.transmit.iter().any(|(known, _)| *known == id) {
            return Err(Error::RequestRefused(format!(
                "the sanction already says what may be sent on {id}"
            )));
        }
        self.transmit.push((id, admits));
        Ok(())
    }

    pub(crate) fn protocol(&self) -> RawProtocol {
        self.protocol
    }

    pub(crate) fn answer_filters(&self) -> &[IdFilter] {
        &self.answers
    }

    pub(crate) fn accepts_a_quiet_bus(&self) -> bool {
        self.quiet_bus
    }

    /// The identifier the adapter's header is set to when a session starts: the first
    /// one the sanction allows transmitting on. Refused if the sanction allows no
    /// transmit at all or expects no answers, since a session under it could do nothing.
    pub(crate) fn first_transmit_id(&self) -> Result<CanId> {
        if self.answers.is_empty() {
            return Err(Error::RequestRefused(
                "the sanction names no identifier to expect answers from".into(),
            ));
        }
        self.transmit.first().map(|(id, _)| *id).ok_or_else(|| {
            Error::RequestRefused("the sanction allows nothing to be transmitted".into())
        })
    }

    /// Refuses `data` on `id` unless the sanction covers it, and gives the frame as one
    /// that may be sent, with the response window it is sent with. This is the only
    /// place an [`Admitted`] is made.
    fn admits<'a>(&self, id: CanId, data: &'a [u8]) -> Result<Admitted<'a>> {
        let Some((_, admits)) = self.transmit.iter().find(|(known, _)| *known == id) else {
            return Err(Error::RequestRefused(format!(
                "{id} is not an identifier the sanction allows transmitting on"
            )));
        };
        let window = match admits {
            Admits::Reads { framing, units } => {
                framing.admits_read(data, units)?;
                framing.response_window()
            }
            #[cfg(feature = "bench")]
            Admits::Frames(frames) => {
                if !frames.iter().any(|frame| frame == data) {
                    return Err(Error::RequestRefused(format!(
                        "the frame is not one of the {} the sanction lists for {id}",
                        frames.len()
                    )));
                }
                UNCLASSIFIED_RESPONSE_WINDOW
            }
        };
        Ok(Admitted {
            protocol: self.protocol,
            id,
            data,
            window,
        })
    }

    fn expects_answers_from(&self, id: CanId) -> bool {
        self.answers.iter().any(|filter| filter.accepts(id))
    }
}

/// A frame that a [`RawSanction`] has admitted for transmission: the preset it was
/// admitted for, the identifier, the bytes and the response window.
///
/// It is what the functions that write a raw transmit line take, and all they take.
/// Its fields are private and nothing outside this module makes one, so those functions
/// cannot be given a frame that no sanction has checked. Code outside the crate has no
/// use for the type and cannot build it:
///
/// ```
/// use obdkit_stn::transmit::Admitted;
/// fn length(_: &Admitted<'_>) {}
/// ```
///
/// ```compile_fail
/// use obdkit_stn::transmit::Admitted;
/// use obdkit_stn::{CanId, RawProtocol};
/// let frame = Admitted {
///     protocol: RawProtocol::HsCan500Kbps11Bit,
///     id: CanId::new(0x7DF).unwrap(),
///     data: &[0x01, 0x04],
///     window: std::time::Duration::from_millis(200),
/// };
/// ```
#[derive(Debug)]
pub struct Admitted<'a> {
    protocol: RawProtocol,
    id: CanId,
    data: &'a [u8],
    window: Duration,
}

impl Admitted<'_> {
    pub(crate) fn protocol(&self) -> RawProtocol {
        self.protocol
    }

    pub(crate) fn id(&self) -> CanId {
        self.id
    }

    pub(crate) fn data(&self) -> &[u8] {
        self.data
    }

    pub(crate) fn window(&self) -> Duration {
        self.window
    }
}

/// A raw CAN session: the adapter on a raw preset, set up under one [`RawSanction`].
///
/// From the first frame it sends until it is closed, the adapter is a node on the bus
/// and acknowledges every frame there. Close it with [`RawSession::close`], which puts
/// the adapter back and says whether that worked. A session that is dropped without
/// being closed tells the adapter to stop taking part in the bus, without waiting for
/// its answer, and leaves the driver refusing every call until
/// [`Adapter::reinitialise`](crate::Adapter::reinitialise).
pub struct RawSession<'a> {
    adapter: &'a mut Adapter,
    sanction: RawSanction,
    /// The protocol that was selected before the session, which leaving selects again.
    selected: Protocol,
    /// Whether adaptive timing was on before the session.
    adaptive_timing: bool,
    /// The identifier the adapter's header is set to.
    header: CanId,
    /// How many resynchronisations the channel had seen when the session was set up.
    /// The setup is trusted only while that count is unchanged.
    resynchronisations: u64,
    expires: Instant,
    /// False once an exchange has failed after it started writing.
    usable: bool,
    /// Whether the session has been closed, so that dropping it writes nothing.
    left: bool,
}

impl std::fmt::Debug for RawSession<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawSession")
            .field("sanction", &self.sanction)
            .field("usable", &self.usable)
            .finish_non_exhaustive()
    }
}

impl<'a> RawSession<'a> {
    /// A session on an adapter that has just been set up for `sanction`, with its
    /// header on the sanction's first transmit identifier.
    pub(crate) fn entered(
        adapter: &'a mut Adapter,
        sanction: RawSanction,
        selected: Protocol,
        adaptive_timing: bool,
        header: CanId,
        limit: Duration,
    ) -> RawSession<'a> {
        let resynchronisations = adapter.resynchronisations();
        let expires = adapter.now() + limit;
        RawSession {
            adapter,
            sanction,
            selected,
            adaptive_timing,
            header,
            resynchronisations,
            expires,
            usable: true,
            left: false,
        }
    }

    /// Sends one frame on `id` and returns the frames heard in the response window, in
    /// the order the adapter printed them. No answer is an empty list, and only the
    /// adapter's `NO DATA` counts as that. An empty list does not prove that the unit
    /// was asked and stayed silent: until an answer in the framing has shown that the
    /// adapter sends a frame as it is written, it can also mean that the adapter put
    /// another frame on the bus than the one given, or dropped the answers
    /// (`docs/raw-can.md`, section 4, and #116). The same goes for an answer with
    /// frames missing.
    ///
    /// Refused, before anything is written, unless the sanction allows transmitting on
    /// `id`, the framing named there admits `data` as a read, and the sanction names
    /// that read for the unit the frame addresses. Refused as well once the session's
    /// time limit has passed (the limit is looked at when a call is made) and after an
    /// exchange that failed.
    ///
    /// The frame is written as one line that names the identifier, the data and a fixed
    /// response window, with the ending every line of the driver has. Its reply has to
    /// end with the `OK` of that ending. Errors:
    ///
    /// - [`Error::RequestRefused`]: as above. The session can still be used.
    /// - [`Error::Fault`]: the adapter's own message, such as [`Fault::CanError`] when
    ///   nothing on the bus acknowledged the frame.
    /// - [`Error::Reassembly`]: a line that is not a whole frame.
    /// - [`Error::UnexpectedReply`]: a frame from an identifier the sanction expects no
    ///   answers from, a frame whose identifier is not as long as the preset's, or a
    ///   reply that does not end as it must.
    /// - [`Error::Timeout`], [`Error::AdapterReset`]: as for every call.
    ///
    /// After any error but a refusal the frame may have been sent, and the session
    /// sends nothing more: close it.
    ///
    /// The time of each returned frame is the time the whole reply had been read,
    /// counted from the moment the line was written.
    pub fn exchange(&mut self, id: CanId, data: &[u8]) -> Result<Vec<RawFrame>> {
        if !self.adapter.is_ready() {
            return Err(Error::AdapterReset);
        }
        if !self.usable {
            return Err(Error::RequestRefused(
                "an earlier exchange of this session failed: close the session".into(),
            ));
        }
        if self.adapter.now() >= self.expires {
            return Err(Error::RequestRefused(
                "the time limit of the session has passed: close the session".into(),
            ));
        }
        let frame = self.sanction.admits(id, data)?;
        let result = self.send(&frame);
        if result.is_err() {
            self.usable = false;
        }
        result
    }

    fn send(&mut self, frame: &Admitted<'_>) -> Result<Vec<RawFrame>> {
        let id = frame.id();
        if id != self.header {
            self.adapter.set_raw_header(id)?;
            self.header = id;
        }
        if self.adapter.resynchronisations() != self.resynchronisations {
            return Err(Error::UnexpectedReply {
                command: format!("raw frame to {id}"),
                reply: Detail::words(
                    "the adapter did not stay idle during the session, so the frame was not \
                     sent",
                ),
            });
        }
        let (lines, at) = self.adapter.transmit_raw(frame)?;
        answers(&self.sanction, id, &lines, at)
    }

    /// Leaves the raw preset: adaptive timing as it was, the filters cleared, the
    /// hardware filter given back, the protocol closed, and the protocol that was
    /// selected before the session selected again, which makes it the stored preset.
    ///
    /// If the adapter does not confirm every one of those lines, the driver does not
    /// know how the adapter is set. Every later call then returns
    /// [`Error::AdapterReset`] without writing anything, until
    /// [`Adapter::reinitialise`](crate::Adapter::reinitialise) has succeeded.
    pub fn close(mut self) -> Result<()> {
        self.left = true;
        self.adapter
            .leave_raw_session(self.selected, self.adaptive_timing)
    }
}

impl Drop for RawSession<'_> {
    fn drop(&mut self) {
        if !self.left {
            self.adapter.abandon_raw_session();
        }
    }
}

/// How many frames the adapter heard while it monitored for the bit rate check.
///
/// `lines` are what it printed, fault messages apart from `STOPPED` having been dealt
/// with by the caller, and `stopped_by_host` says whether the host stopped it. Any whole
/// frame counts, with an identifier of either length: which one a line has is read from
/// its number of digits, even for an 11-bit identifier and odd for a 29-bit one.
/// Anything that is not a whole frame, and an end the monitoring cannot have had, is an
/// error.
pub(crate) fn frames_heard(
    command: &str,
    lines: &[(Duration, String)],
    stopped_by_host: bool,
) -> Result<usize> {
    // Every reason below is in the driver's own words: none quotes a line.
    let unexpected = |why: String| Error::UnexpectedReply {
        command: command.into(),
        reply: Detail::words(why),
    };
    let stopped = lines.last().is_some_and(|(_, line)| line == STOPPED);
    let frame_lines = &lines[..lines.len() - usize::from(stopped)];
    for (_, line) in frame_lines {
        if line == STOPPED {
            return Err(unexpected(format!(
                "`{STOPPED}` before the end of what the adapter printed"
            )));
        }
        let bits = if line.len() % 2 == 0 {
            IdBits::Eleven
        } else {
            IdBits::TwentyNine
        };
        parse(line, bits)?;
    }
    let heard = frame_lines.len();
    let wanted = usize::from(BIT_RATE_CHECK_FRAMES);
    match (stopped, stopped_by_host) {
        _ if heard > wanted => Err(unexpected(format!(
            "{heard} frames, and the adapter was to stop after {wanted}"
        ))),
        (true, true) => Ok(heard),
        (false, _) if heard == wanted => Ok(heard),
        (true, false) => Err(unexpected(format!(
            "`{STOPPED}`, and the host had not stopped the adapter"
        ))),
        (false, true) => Err(unexpected(format!(
            "no `{STOPPED}` after the adapter was stopped with {heard} of {wanted} frames \
             received"
        ))),
        (false, false) => Err(unexpected(format!(
            "the adapter stopped listening by itself after {heard} of {wanted} frames"
        ))),
    }
}

/// Reads the reply to a raw transmit line as the frames heard in its response window.
///
/// Fault messages other than `NO DATA` have been dealt with by the caller. `NO DATA`
/// alone is no answer. Every other line has to be a whole frame, with an identifier as
/// long as the preset's, from an identifier the sanction expects answers from.
fn answers(
    sanction: &RawSanction,
    sent_on: CanId,
    lines: &[String],
    at: Duration,
) -> Result<Vec<RawFrame>> {
    let unexpected = |reply: Detail| Error::UnexpectedReply {
        command: format!("raw frame to {sent_on}"),
        reply,
    };
    let words = |words: String| unexpected(Detail::words(words));
    if lines.is_empty() {
        return Err(words("nothing before the prompt".into()));
    }
    let no_data = |line: &String| Fault::from_line(line) == Some(Fault::NoData);
    if lines.iter().any(no_data) {
        return if lines.len() == 1 {
            Ok(Vec::new())
        } else {
            Err(unexpected(Detail::quote_lines(lines)))
        };
    }
    let bits = sanction.protocol().id_bits();
    let mut frames = Vec::with_capacity(lines.len());
    for line in lines {
        let (id, data) = match parse(line, bits) {
            Ok(frame) => frame,
            Err(error) => {
                let other = match bits {
                    IdBits::Eleven => IdBits::TwentyNine,
                    IdBits::TwentyNine => IdBits::Eleven,
                };
                // The identifier it reads is not named: from a line that lost or gained
                // digits, it can be made of data.
                return Err(match parse(line, other) {
                    Ok(_) => unexpected(Detail::quote(line.as_str()).and(Detail::words(format!(
                        ", which reads as a frame with an identifier of the other length \
                         ({other}), and the preset has {bits} ones"
                    )))),
                    Err(_) => error,
                });
            }
        };
        if !sanction.expects_answers_from(id) {
            return Err(words(format!(
                "a frame from {id}, which the sanction expects no answers from"
            )));
        }
        frames.push(RawFrame { id, data, at });
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extended(raw: u32) -> CanId {
        CanId::extended(raw).unwrap()
    }

    fn standard(raw: u32) -> CanId {
        CanId::new(raw).unwrap()
    }

    fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
        match result {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    const P1: Framing = Framing::VolvoP1;

    /// A unit from which the identity block, the first 256 identifiers and the trouble
    /// codes may be read.
    fn unit(address: u8) -> UnitReads {
        UnitReads::of(address)
            .block(0xFB)
            .identifiers(0x0000..=0x00FF)
            .trouble_codes()
    }
    const READ_IDENTITY: [u8; 8] = [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0];

    fn p1_sanction() -> RawSanction {
        RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
            .reads(P1.request_id(), P1, &[unit(0x50)])
            .unwrap()
            .answers_from(IdFilter::exactly(extended(0x0120_0021)))
            .unwrap()
    }

    #[test]
    fn reads_are_sanctioned_only_where_the_framing_is_defined_and_on_its_identifier() {
        for protocol in [
            RawProtocol::HsCan500Kbps29Bit,
            RawProtocol::MsCan125Kbps29Bit,
        ] {
            assert!(RawSanction::new(protocol)
                .reads(P1.request_id(), P1, &[unit(0x50), unit(0x51)])
                .is_ok());
        }
        for protocol in [
            RawProtocol::HsCan500Kbps11Bit,
            RawProtocol::MsCan125Kbps11Bit,
        ] {
            let why = refused(RawSanction::new(protocol).reads(P1.request_id(), P1, &[unit(0x50)]));
            assert!(why.contains("not defined on preset"), "{why}");
        }
        let new = || RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
        for id in [
            extended(0x000F_FFFF),
            extended(0x0120_0021),
            extended(0x18DA_10F1),
            standard(0x7E0),
            standard(0x7FE),
        ] {
            let why = refused(new().reads(id, P1, &[unit(0x50)]));
            assert!(why.contains("sends on 000FFFFE"), "{why}");
        }
        assert!(refused(new().reads(P1.request_id(), P1, &[])).contains("no unit"));
        let twice = new()
            .reads(P1.request_id(), P1, &[unit(0x50)])
            .unwrap()
            .reads(P1.request_id(), P1, &[unit(0x51)]);
        assert!(refused(twice).contains("already says"));
    }

    #[test]
    fn answer_filters_are_as_long_as_the_protocol_and_at_most_eight() {
        let new = || RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
        let why = refused(new().answers_from(IdFilter::exactly(standard(0x7E8))));
        assert!(why.contains("11-bit"), "{why}");
        let why = refused(new().answers_from(IdFilter::everything(IdBits::Eleven)));
        assert!(why.contains("11-bit"), "{why}");
        let mut sanction = new();
        for index in 0..8 {
            sanction = sanction
                .answers_from(IdFilter::exactly(extended(0x0120_0021 + index)))
                .unwrap();
        }
        let why = refused(sanction.answers_from(IdFilter::exactly(extended(0x1))));
        assert!(why.contains("more than the 8"), "{why}");
    }

    #[test]
    fn a_sanction_that_allows_nothing_or_expects_nothing_starts_no_session() {
        let new = || RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
        let why = refused(new().first_transmit_id());
        assert!(
            why.contains("no identifier to expect answers from"),
            "{why}"
        );
        let only_answers = new()
            .answers_from(IdFilter::exactly(extended(0x0120_0021)))
            .unwrap();
        let why = refused(only_answers.first_transmit_id());
        assert!(why.contains("allows nothing to be transmitted"), "{why}");
        let only_reads = new().reads(P1.request_id(), P1, &[unit(0x50)]).unwrap();
        assert!(refused(only_reads.first_transmit_id()).contains("answers"));
        assert_eq!(p1_sanction().first_transmit_id().unwrap(), P1.request_id());
        assert!(!p1_sanction().accepts_a_quiet_bus());
    }

    #[test]
    fn a_sanction_admits_only_reads_of_its_framing_on_its_identifier_to_its_units() {
        let sanction = p1_sanction();
        assert_eq!(
            sanction
                .admits(P1.request_id(), &READ_IDENTITY)
                .unwrap()
                .window(),
            Duration::from_millis(200)
        );
        // Another identifier, of either length, whatever the frame.
        for id in [
            extended(0x000F_FFFF),
            extended(0x0120_0021),
            standard(0x7E0),
        ] {
            let why = refused(sanction.admits(id, &READ_IDENTITY));
            assert!(
                why.contains("not an identifier the sanction allows"),
                "{why}"
            );
        }
        // A unit the sanction does not name, a write, and a frame of another length.
        let other_unit = [0xCB, 0x51, 0xB9, 0xFB, 0, 0, 0, 0];
        assert!(refused(sanction.admits(P1.request_id(), &other_unit)).contains("unit address"));
        let write = [0xCC, 0x50, 0xB8, 0x0A, 0x01, 0, 0, 0];
        assert!(refused(sanction.admits(P1.request_id(), &write)).contains("service B8"));
        let short = [0xCB, 0x50, 0xB9, 0xFB];
        assert!(refused(sanction.admits(P1.request_id(), &short)).contains("4 bytes"));
        // A read the framing knows and the sanction does not name for the unit.
        for unnamed in [
            [0xCB, 0x50, 0xB9, 0xFC, 0, 0, 0, 0],
            [0xCD, 0x50, 0xA6, 0x01, 0x00, 0x01, 0, 0],
        ] {
            let why = refused(sanction.admits(P1.request_id(), &unnamed));
            assert!(why.contains("does not name this read"), "{why}");
        }
        // What a sanction cannot name at all.
        let new = || RawSanction::new(RawProtocol::HsCan500Kbps29Bit);
        let naming = |unit: UnitReads| refused(new().reads(P1.request_id(), P1, &[unit]));
        assert!(naming(UnitReads::of(0x50)).contains("nothing is named"));
        assert!(naming(UnitReads::of(0x50).block(0x01)).contains("block 01"));
        assert!(naming(UnitReads::of(0x50).identifiers(0x0000..=0xFFFF)).contains("A0 to BF"));
        let twice = new().reads(P1.request_id(), P1, &[unit(0x50), unit(0x50)]);
        assert!(refused(twice).contains("named twice"));
    }

    #[test]
    fn the_function_that_sends_takes_only_an_admitted_frame_inside_a_session_on_its_preset() {
        use crate::sim::{Sim, SimLink, Traffic};
        let mut sim = Sim::new();
        sim.bus = Some(Vec::new());
        sim.traffic = vec![Traffic::extended(5, 0x0040_0021, &[1, 2])];
        let link = SimLink::new(sim);
        let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
        adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
        let written = || link.0.borrow().written.len();
        // Only this module can make the frames below. Each is one that no sanction
        // would admit, built by hand to show that the function refuses it all the same.
        let frame = |protocol, id, data: &'static [u8], milliseconds| Admitted {
            protocol,
            id,
            data,
            window: Duration::from_millis(milliseconds),
        };
        let fast = RawProtocol::HsCan500Kbps29Bit;
        let good = frame(fast, P1.request_id(), &READ_IDENTITY, 200);
        // With no session entered, nothing is sent, whatever the frame.
        let before = written();
        let why = refused(adapter.transmit_raw(&good));
        assert!(why.contains("not in a raw session on preset 32"), "{why}");
        assert_eq!(written(), before);

        let session = adapter
            .raw_session(p1_sanction(), Duration::from_secs(10))
            .unwrap();
        let before = written();
        for (bad, expected) in [
            // An identifier of the other length, which the adapter would accept.
            (
                frame(fast, standard(0x7E0), &READ_IDENTITY, 200),
                "identifier and preset",
            ),
            // A frame admitted for another preset than the one the session is on.
            (
                frame(
                    RawProtocol::MsCan125Kbps29Bit,
                    P1.request_id(),
                    &READ_IDENTITY,
                    200,
                ),
                "not in a raw session on preset 52",
            ),
            (
                frame(
                    RawProtocol::HsCan500Kbps11Bit,
                    standard(0x7E0),
                    &[0x01, 0x04],
                    200,
                ),
                "not in a raw session on preset 31",
            ),
            // Not one frame.
            (frame(fast, P1.request_id(), &[], 200), "a frame has 1 to 8"),
            (
                frame(fast, P1.request_id(), &[0; 9], 200),
                "a frame has 1 to 8",
            ),
            (
                frame(fast, P1.request_id(), &[0; 16], 200),
                "a frame has 1 to 8",
            ),
            // A response window the line cannot carry.
            (
                frame(fast, P1.request_id(), &READ_IDENTITY, 0),
                "response window",
            ),
            (
                frame(fast, P1.request_id(), &READ_IDENTITY, 65_536),
                "response window",
            ),
        ] {
            let why = refused(session.adapter.transmit_raw(&bad));
            assert!(why.contains(expected), "{why}");
        }
        assert_eq!(written(), before);
        assert!(link.0.borrow().transmitted.is_empty());
        // The frame a sanction would admit goes out, inside the session only.
        assert!(session.adapter.transmit_raw(&good).is_ok());
        assert_eq!(link.0.borrow().transmitted.len(), 1);
        session.close().unwrap();
        let before = written();
        assert!(refused(adapter.transmit_raw(&good)).contains("not in a raw session"));
        assert_eq!(written(), before);
    }

    #[cfg(feature = "bench")]
    #[test]
    fn unclassified_frames_are_whole_frames_on_an_identifier_of_the_protocols_length() {
        let new = || RawSanction::new(RawProtocol::HsCan500Kbps11Bit);
        let id = standard(0x123);
        let one: &[u8] = &[0x01, 0x02];
        let other: &[u8] = &[0xFF; 8];
        let sanction = new()
            .unclassified(id, &[one, other])
            .unwrap()
            .answers_from(IdFilter::exactly(standard(0x124)))
            .unwrap();
        assert!(sanction.admits(id, one).is_ok() && sanction.admits(id, other).is_ok());
        // A prefix, a longer frame and other bytes are not the frame.
        for frame in [&[0x01][..], &[0x01, 0x02, 0x00], &[0x01, 0x03], &[0xFF; 7]] {
            let why = refused(sanction.admits(id, frame));
            assert!(why.contains("not one of the 2"), "{why}");
        }
        assert!(refused(sanction.admits(standard(0x124), one)).contains("not an identifier"));
        // What cannot be listed at all.
        let why = refused(new().unclassified(extended(0x123), &[one]));
        assert!(why.contains("29-bit identifier"), "{why}");
        assert!(refused(new().unclassified(id, &[])).contains("no frame"));
        assert!(refused(new().unclassified(id, &[&[]])).contains("0 bytes"));
        assert!(refused(new().unclassified(id, &[&[0; 9]])).contains("9 bytes"));
        let twice = new().unclassified(id, &[one]).unwrap();
        assert!(refused(twice.unclassified(id, &[other])).contains("already says"));
        // On any of the four presets, and next to a framing's reads on another
        // identifier.
        let both = p1_sanction()
            .unclassified(extended(0x0000_0123), &[one])
            .unwrap();
        assert!(both.admits(extended(0x0000_0123), one).is_ok());
        assert!(both.admits(P1.request_id(), &READ_IDENTITY).is_ok());
        assert!(both.admits(P1.request_id(), one).is_err());
        assert!(new().on_a_quiet_bus().accepts_a_quiet_bus());
    }

    fn printed(lines: &[&str]) -> Vec<(Duration, String)> {
        lines
            .iter()
            .map(|line| (Duration::ZERO, line.to_string()))
            .collect()
    }

    #[test]
    fn the_bit_rate_check_counts_whole_frames_of_either_identifier_length() {
        let heard = |lines: &[&str], stopped_by_host| {
            frames_heard("STM 3", &printed(lines), stopped_by_host)
        };
        // Nothing heard, and the host stopped the adapter.
        assert_eq!(heard(&["STOPPED"], true).unwrap(), 0);
        // One or two frames and then the stop, of either length and with no data.
        assert_eq!(heard(&["7E80", "STOPPED"], true).unwrap(), 1);
        assert_eq!(
            heard(
                &[
                    "0120002180011223344556677",
                    "1238AABBCCDDEEFF0011",
                    "STOPPED"
                ],
                true
            )
            .unwrap(),
            2
        );
        // Three, at which the adapter ends by itself, also at the moment the host gives
        // up.
        let three = ["7E81AA", "000FFFFE0", "7E93414243"];
        assert_eq!(heard(&three, false).unwrap(), 3);
        assert_eq!(heard(&three, true).unwrap(), 3);
        // A line that is not a whole frame.
        for bad in [
            "7E8",
            "7E82AA",
            "0120002190011223344556677",
            "HELLO",
            "7E81AA0",
        ] {
            assert!(
                matches!(heard(&[bad, "STOPPED"], true), Err(Error::Reassembly(_))),
                "{bad}"
            );
        }
        // An end the monitoring cannot have had.
        for (lines, stopped_by_host) in [
            (&["STOPPED"][..], false),
            (&[][..], true),
            (&[][..], false),
            (&["7E80"][..], false),
            (&["7E80", "7E80"][..], true),
            (&["7E80", "7E80", "7E80", "7E80"][..], false),
            (&["7E80", "7E80", "7E80", "7E80", "STOPPED"][..], true),
            (&["STOPPED", "7E80", "STOPPED"][..], true),
        ] {
            assert!(
                matches!(
                    heard(lines, stopped_by_host),
                    Err(Error::UnexpectedReply { .. })
                ),
                "{lines:?} {stopped_by_host}"
            );
        }
    }

    #[test]
    fn answers_are_whole_frames_from_the_identifiers_the_sanction_expects() {
        let sanction = p1_sanction();
        let read = |lines: &[&str]| {
            let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
            answers(&sanction, P1.request_id(), &lines, Duration::from_millis(7))
        };
        assert_eq!(read(&["NO DATA"]).unwrap(), []);
        let frames = read(&["012000218CE50F9FB01020304", "0120002131A2B3C"]).unwrap();
        assert_eq!(
            frames,
            [
                RawFrame {
                    id: extended(0x0120_0021),
                    data: vec![0xCE, 0x50, 0xF9, 0xFB, 1, 2, 3, 4],
                    at: Duration::from_millis(7),
                },
                RawFrame {
                    id: extended(0x0120_0021),
                    data: vec![0x1A, 0x2B, 0x3C],
                    at: Duration::from_millis(7),
                },
            ]
        );
        for (lines, expected) in [
            (&[][..], "nothing before the prompt"),
            (&["NO DATA", "NO DATA"][..], "NO DATA | NO DATA"),
            (&["0120002131A2B3C", "NO DATA"][..], "NO DATA"),
            (&["0120002031A2B3C"][..], "expects no answers from"),
            (&["000FFFFE31A2B3C"][..], "expects no answers from"),
            (
                &["12031A2B3C"][..],
                "`12031A2B3C`, which reads as a frame with an identifier of the other length \
                 (11-bit)",
            ),
        ] {
            match read(lines) {
                Err(Error::UnexpectedReply { command, reply }) => {
                    assert_eq!(command, "raw frame to 000FFFFE");
                    assert!(reply.reveal().contains(expected), "{reply}");
                }
                other => panic!("{lines:?}: {other:?}"),
            }
        }
        // A 29-bit frame that lost digits can read as an 11-bit one whose identifier is
        // made of data: the line is quoted, and no identifier is named from it.
        let line = "515451515151";
        let error = read(&[line]).unwrap_err();
        assert!(error.withholds_anything(), "{error}");
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("515"), "{text}");
            assert!(text.contains("reads as a frame"), "{text}");
        }
        assert!(error.reveal().contains(line), "{}", error.reveal());
        // A line that is not a whole frame of either length: a byte left off the line
        // while the length digit stays, a length digit above 8, text.
        for bad in [
            "01200021850F9FB01020304",
            "012000219CE50F9FB0102030405",
            "OK",
        ] {
            assert!(matches!(read(&[bad]), Err(Error::Reassembly(_))), "{bad}");
        }
    }
}
