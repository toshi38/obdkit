//! Raw CAN: the presets, and raw receive: what to listen to, for how long, and the frames
//! that were heard.
//!
//! Raw means frames as they are on the bus (ISO 11898), without the ISO 15765-2 transport
//! that [`Adapter::can_request`] uses. [`Adapter::listen`] puts the adapter in its
//! receive-only monitoring mode, in which it transmits nothing and acknowledges nothing,
//! and returns the frames whose identifiers the caller asked for. It needs an ISO 15765
//! protocol to have been selected, which it selects again when it is done, so that the
//! preset the adapter keeps stored is the same after the call as before it.
//!
//! Nothing in this module sends a frame. The values a caller chooses that reach the
//! adapter are one of four preset numbers, patterns and masks that are identifiers by
//! construction, and a count of frames. Sending raw frames is [`crate::transmit`], which
//! uses the presets, the filters and the frame type of this module.
//!
//! [`Adapter::can_request`]: crate::Adapter::can_request
//! [`Adapter::listen`]: crate::Adapter::listen

use crate::adapter::CanId;
use crate::error::{Detail, Error, Result};
use crate::isotp::IdBits;
use std::time::Duration;

/// The most filters one call can have.
const MOST_FILTERS: usize = 8;
/// The most frames one call can ask for: the largest count the adapter's `STM` takes.
const MOST_FRAMES: u16 = 32_767;
/// The longest one call can listen.
const LONGEST_LISTEN: Duration = Duration::from_secs(600);
/// The shortest one call can listen. The adapter takes about 15 ms to turn a line
/// around, and the character that stops it must not be on its way before it monitors.
const SHORTEST_LISTEN: Duration = Duration::from_millis(100);
/// The most data bytes a CAN frame carries.
const MOST_DATA_BYTES: usize = 8;

/// A raw CAN (ISO 11898) preset: which transceiver, bit rate, and the identifier length
/// the frames listened for have.
///
/// It is not a [`Protocol`](crate::Protocol): [`Adapter::can_request`] does not accept it,
/// so no request can be sent on a raw preset. The identifier length is also the one a
/// raw session transmits with.
///
/// [`Adapter::can_request`]: crate::Adapter::can_request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawProtocol {
    /// High speed CAN (OBD pins 6 and 14) at 500 kbps, 11-bit identifiers.
    HsCan500Kbps11Bit,
    /// High speed CAN at 500 kbps, 29-bit identifiers.
    HsCan500Kbps29Bit,
    /// Medium speed CAN (OBD pins 3 and 11) at 125 kbps, 11-bit identifiers.
    MsCan125Kbps11Bit,
    /// Medium speed CAN at 125 kbps, 29-bit identifiers.
    MsCan125Kbps29Bit,
}

impl RawProtocol {
    /// The preset number taken by the adapter's `STP` command.
    pub fn preset(self) -> u8 {
        match self {
            RawProtocol::HsCan500Kbps11Bit => 31,
            RawProtocol::HsCan500Kbps29Bit => 32,
            RawProtocol::MsCan125Kbps11Bit => 51,
            RawProtocol::MsCan125Kbps29Bit => 52,
        }
    }

    /// How long the identifiers listened for are on this preset.
    pub fn id_bits(self) -> IdBits {
        match self {
            RawProtocol::HsCan500Kbps11Bit | RawProtocol::MsCan125Kbps11Bit => IdBits::Eleven,
            RawProtocol::HsCan500Kbps29Bit | RawProtocol::MsCan125Kbps29Bit => IdBits::TwentyNine,
        }
    }
}

/// Which identifiers to let through: those equal to a pattern in the bits set in a mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdFilter {
    pattern: CanId,
    mask: u32,
}

impl IdFilter {
    /// One identifier.
    pub fn exactly(id: CanId) -> IdFilter {
        IdFilter {
            pattern: id,
            mask: highest(id.bits()),
        }
    }

    /// The identifiers as long as `pattern` that equal it in the bits set in `mask`.
    ///
    /// Refused if the mask has bits outside the identifier's length, or the pattern has
    /// bits outside the mask.
    pub fn masked(pattern: CanId, mask: u32) -> Result<IdFilter> {
        let bits = pattern.bits();
        if mask > highest(bits) {
            return Err(Error::RequestRefused(format!(
                "the mask {mask:X} has bits outside {bits} identifiers"
            )));
        }
        if pattern.raw() & !mask != 0 {
            return Err(Error::RequestRefused(format!(
                "the pattern {pattern} has bits outside the mask {}",
                bits.format_id(mask)
            )));
        }
        Ok(IdFilter { pattern, mask })
    }

    /// Every identifier of that length. On a busy bus this is more than the adapter can
    /// deliver at its serial rate, and the call ends in [`Fault::BufferFull`].
    ///
    /// [`Fault::BufferFull`]: crate::Fault::BufferFull
    pub fn everything(bits: IdBits) -> IdFilter {
        IdFilter {
            pattern: match bits {
                IdBits::Eleven => CanId::new(0),
                IdBits::TwentyNine => CanId::extended(0),
            }
            .expect("zero is an identifier of either length"),
            mask: 0,
        }
    }

    /// Whether the filter lets `id` through. An identifier of another length never
    /// passes, whatever its value.
    pub fn accepts(&self, id: CanId) -> bool {
        id.bits() == self.pattern.bits() && id.raw() & self.mask == self.pattern.raw()
    }

    /// How long the identifiers this filter lets through are.
    pub(crate) fn id_bits(&self) -> IdBits {
        self.pattern.bits()
    }

    /// The command that adds this filter to the adapter's pass filters: the pattern and
    /// the mask, each with as many digits as an identifier of that length.
    pub(crate) fn command(&self) -> String {
        format!(
            "STFPA {}, {}",
            self.pattern,
            self.pattern.bits().format_id(self.mask)
        )
    }
}

/// The highest identifier of a length, which is also the mask with every bit set.
fn highest(bits: IdBits) -> u32 {
    match bits {
        IdBits::Eleven => 0x7FF,
        IdBits::TwentyNine => 0x1FFF_FFFF,
    }
}

/// What to listen to: a raw preset and one to eight filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
    protocol: RawProtocol,
    filters: Vec<IdFilter>,
}

impl Listen {
    /// Refused with no filter, with more than eight, and with a filter for identifiers
    /// that are not as long as the preset's.
    pub fn new(protocol: RawProtocol, filters: &[IdFilter]) -> Result<Listen> {
        if filters.is_empty() {
            return Err(Error::RequestRefused(
                "no filter: say which identifiers to listen for".into(),
            ));
        }
        if filters.len() > MOST_FILTERS {
            return Err(Error::RequestRefused(format!(
                "{} filters, more than the {MOST_FILTERS} one call can have",
                filters.len()
            )));
        }
        if let Some(filter) = filters
            .iter()
            .find(|filter| filter.pattern.bits() != protocol.id_bits())
        {
            return Err(Error::RequestRefused(format!(
                "a filter for {} identifiers on a preset with {} ones",
                filter.pattern.bits(),
                protocol.id_bits()
            )));
        }
        Ok(Listen {
            protocol,
            filters: filters.to_vec(),
        })
    }

    pub(crate) fn protocol(&self) -> RawProtocol {
        self.protocol
    }

    pub(crate) fn filters(&self) -> &[IdFilter] {
        &self.filters
    }

    /// Whether one of the filters lets `id` through.
    fn accepts(&self, id: CanId) -> bool {
        self.filters.iter().any(|filter| filter.accepts(id))
    }
}

/// When to stop listening: after a number of frames or after a time, whichever comes
/// first. There is no way to listen without both. The time is at least 100 ms, so that
/// the character that stops the adapter is never on its way before the adapter has
/// started to listen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenLimits {
    frames: u16,
    time: Duration,
}

impl ListenLimits {
    /// Refused unless `frames` is 1 to 32767 and `time` is 100 ms to 10 minutes.
    pub fn new(frames: u16, time: Duration) -> Result<ListenLimits> {
        if !(1..=MOST_FRAMES).contains(&frames) {
            return Err(Error::RequestRefused(format!(
                "{frames} frames: the limit is 1 to {MOST_FRAMES}"
            )));
        }
        if !(SHORTEST_LISTEN..=LONGEST_LISTEN).contains(&time) {
            return Err(Error::RequestRefused(format!(
                "{time:?}: the time to listen is 100 ms to 10 minutes"
            )));
        }
        Ok(ListenLimits { frames, time })
    }

    pub(crate) fn frames(self) -> u16 {
        self.frames
    }

    pub(crate) fn time(self) -> Duration {
        self.time
    }
}

/// A frame as it was on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// The identifier, which carries its own length.
    pub id: CanId,
    /// The data bytes, 0 to 8.
    pub data: Vec<u8>,
    /// When the host had read the frame's line, counted from the moment the adapter was
    /// told to start listening. The adapter prints no time, so this is later than the
    /// frame by the serial and USB delays, and frames read in one burst get the same
    /// time. For a frame returned by a raw session it is the time the whole reply had
    /// been read, counted from the moment the frame of the session was written.
    pub at: Duration,
}

/// What ended a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The adapter had received as many frames as were asked for.
    FrameLimit,
    /// The time ran out first, and the host stopped the adapter.
    TimeLimit,
}

/// What one call heard: every frame the adapter printed, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    /// The frames, each from an identifier that a filter of the call accepts.
    pub frames: Vec<RawFrame>,
    /// What ended the capture.
    pub ended: Ended,
}

/// What the adapter prints when a character has stopped it.
const STOPPED: &str = "STOPPED";

/// Reads what the adapter printed while it monitored as a capture.
///
/// `lines` are the lines of the answer with the time each was read, and `stopped_by_host`
/// says whether the host wrote the character that stops monitoring. Fault messages have
/// been dealt with by the caller, apart from `STOPPED`.
///
/// Nothing is passed over: a line that is not a frame, a frame with an identifier of the
/// other length, a frame that no filter accepts, more frames than were asked for, and an
/// end that is not the one the call must have had are all errors.
pub(crate) fn capture(
    listen: &Listen,
    limits: ListenLimits,
    command: &str,
    lines: &[(Duration, String)],
    stopped_by_host: bool,
) -> Result<Capture> {
    // Every reason below is in the driver's own words, but the one about a line of the
    // other identifier length: that quotes the line.
    let unexpected = |why: String| Error::UnexpectedReply {
        command: command.into(),
        reply: Detail::words(why),
    };
    let stopped = lines.last().is_some_and(|(_, line)| line == STOPPED);
    let frame_lines = &lines[..lines.len() - usize::from(stopped)];
    if frame_lines.iter().any(|(_, line)| line == STOPPED) {
        return Err(unexpected(format!(
            "`{STOPPED}` before the end of what the adapter printed"
        )));
    }
    let bits = listen.protocol().id_bits();
    let mut frames = Vec::with_capacity(frame_lines.len());
    for (at, line) in frame_lines {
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
                    Ok(_) => Error::UnexpectedReply {
                        command: command.into(),
                        reply: Detail::quote(line.as_str()).and(Detail::words(format!(
                            ", which reads as a frame with an identifier of the other length \
                             ({other}), and this call listens for {bits} ones"
                        ))),
                    },
                    Err(_) => error,
                });
            }
        };
        if !listen.accepts(id) {
            return Err(unexpected(format!(
                "a frame from {id}, which no filter of the call accepts"
            )));
        }
        frames.push(RawFrame { id, data, at: *at });
    }
    let wanted = usize::from(limits.frames());
    if frames.len() > wanted {
        return Err(unexpected(format!(
            "{} frames, and the adapter was to stop after {wanted}",
            frames.len()
        )));
    }
    let ended = match (stopped, stopped_by_host) {
        (true, true) => Ended::TimeLimit,
        (true, false) => {
            return Err(unexpected(format!(
                "`{STOPPED}`, and the host had not stopped the adapter"
            )))
        }
        // The adapter ends by itself only when it has counted the frames asked for. That
        // can happen at the moment the host gives up: the character that was to stop it
        // then arrives at an idle prompt, where it does nothing.
        (false, _) if frames.len() == wanted => Ended::FrameLimit,
        (false, true) => {
            return Err(unexpected(format!(
                "no `{STOPPED}` after the adapter was stopped with {} of {wanted} frames \
                 received",
                frames.len()
            )))
        }
        (false, false) => {
            return Err(unexpected(format!(
                "the adapter stopped listening by itself after {} of {wanted} frames",
                frames.len()
            )))
        }
    };
    Ok(Capture { frames, ended })
}

/// Reads one line as a frame with an identifier of length `bits`: the identifier (three
/// hex digits, or eight), one length digit from 0 to 8, and exactly that many data bytes,
/// with nothing between them.
pub(crate) fn parse(line: &str, bits: IdBits) -> Result<(CanId, Vec<u8>)> {
    let bad =
        |why: &str| Error::Reassembly(Detail::quote(line).and(Detail::words(format!(": {why}"))));
    if !line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(bad("not a CAN frame"));
    }
    let id_digits = match bits {
        IdBits::Eleven => 3,
        IdBits::TwentyNine => 8,
    };
    let data_at = id_digits + 1;
    if line.len() < data_at {
        return Err(bad("shorter than an identifier and a length digit"));
    }
    let length = usize::from_str_radix(&line[id_digits..data_at], 16).expect("a hex digit");
    if length > MOST_DATA_BYTES {
        return Err(bad("a length digit above 8"));
    }
    if line.len() - data_at != length * 2 {
        return Err(bad(
            "the length digit does not match the data bytes on the line",
        ));
    }
    let raw = u32::from_str_radix(&line[..id_digits], 16).expect("hex digits");
    let id = match bits {
        IdBits::Eleven => CanId::new(raw),
        IdBits::TwentyNine => CanId::extended(raw),
    }
    .ok_or_else(|| bad("the identifier is out of range"))?;
    let data = (data_at..line.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&line[at..at + 2], 16).expect("hex digits"))
        .collect();
    Ok((id, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard(raw: u32) -> CanId {
        CanId::new(raw).unwrap()
    }

    fn extended(raw: u32) -> CanId {
        CanId::extended(raw).unwrap()
    }

    fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
        match result {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_raw_presets_are_the_four_iso_11898_ones_of_the_manual() {
        let presets = [
            RawProtocol::HsCan500Kbps11Bit,
            RawProtocol::HsCan500Kbps29Bit,
            RawProtocol::MsCan125Kbps11Bit,
            RawProtocol::MsCan125Kbps29Bit,
        ]
        .map(|protocol| (protocol.preset(), protocol.id_bits()));
        assert_eq!(
            presets,
            [
                (31, IdBits::Eleven),
                (32, IdBits::TwentyNine),
                (51, IdBits::Eleven),
                (52, IdBits::TwentyNine),
            ]
        );
    }

    #[test]
    fn a_filter_accepts_the_identifiers_that_equal_its_pattern_under_its_mask() {
        let one = IdFilter::exactly(extended(0x0120_0021));
        assert!(one.accepts(extended(0x0120_0021)));
        assert!(!one.accepts(extended(0x0120_0020)));
        assert!(!one.accepts(extended(0x1120_0021)));
        assert_eq!(one.command(), "STFPA 01200021, 1FFFFFFF");

        let short = IdFilter::exactly(standard(0x7E8));
        assert!(short.accepts(standard(0x7E8)) && !short.accepts(standard(0x7E9)));
        // The same value as an identifier of the other length is another identifier.
        assert!(!short.accepts(extended(0x7E8)));
        assert_eq!(short.command(), "STFPA 7E8, 7FF");

        let range = IdFilter::masked(standard(0x7E8), 0x7F8).unwrap();
        for id in 0..=0x7FF {
            assert_eq!(
                range.accepts(standard(id)),
                (0x7E8..=0x7EF).contains(&id),
                "{id:03X}"
            );
        }
        assert_eq!(range.command(), "STFPA 7E8, 7F8");
        let range = IdFilter::masked(extended(0x0120_0000), 0x1FFF_0000).unwrap();
        assert!(range.accepts(extended(0x0120_FFFF)) && !range.accepts(extended(0x0121_0000)));
        assert_eq!(range.command(), "STFPA 01200000, 1FFF0000");

        for bits in [IdBits::Eleven, IdBits::TwentyNine] {
            let all = IdFilter::everything(bits);
            let (lowest, top, other) = match bits {
                IdBits::Eleven => (standard(0), standard(0x7FF), extended(0)),
                IdBits::TwentyNine => (extended(0), extended(0x1FFF_FFFF), standard(0)),
            };
            assert!(all.accepts(lowest) && all.accepts(top) && !all.accepts(other));
        }
        assert_eq!(
            IdFilter::everything(IdBits::Eleven).command(),
            "STFPA 000, 000"
        );
        assert_eq!(
            IdFilter::everything(IdBits::TwentyNine).command(),
            "STFPA 00000000, 00000000"
        );
    }

    #[test]
    fn a_mask_or_a_pattern_that_does_not_fit_is_refused() {
        // A mask longer than the identifier.
        assert!(refused(IdFilter::masked(standard(0x7E8), 0x800)).contains("outside 11-bit"));
        assert!(refused(IdFilter::masked(standard(0), 0x1FFF_FFFF)).contains("outside 11-bit"));
        assert!(refused(IdFilter::masked(extended(0), 0x2000_0000)).contains("outside 29-bit"));
        assert!(IdFilter::masked(extended(0), u32::MAX).is_err());
        // A pattern with bits the mask does not compare.
        assert!(refused(IdFilter::masked(standard(0x7E8), 0x7F0)).contains("outside the mask"));
        assert!(IdFilter::masked(extended(0x0120_0021), 0x1FFF_0000).is_err());
        assert!(IdFilter::masked(standard(1), 0).is_err());
        // The edges that are accepted.
        assert!(IdFilter::masked(standard(0x7FF), 0x7FF).is_ok());
        assert!(IdFilter::masked(extended(0x1FFF_FFFF), 0x1FFF_FFFF).is_ok());
        assert_eq!(
            IdFilter::masked(standard(0), 0).unwrap(),
            IdFilter::everything(IdBits::Eleven)
        );
        assert_eq!(
            IdFilter::masked(standard(0x123), 0x7FF).unwrap(),
            IdFilter::exactly(standard(0x123))
        );
    }

    #[test]
    fn a_listen_has_one_to_eight_filters_as_long_as_its_preset() {
        let short = |id| IdFilter::exactly(standard(id));
        let long = |id| IdFilter::exactly(extended(id));
        assert!(refused(Listen::new(RawProtocol::HsCan500Kbps11Bit, &[])).contains("no filter"));
        for count in 1..=8u32 {
            let filters: Vec<IdFilter> = (0..count).map(short).collect();
            assert!(Listen::new(RawProtocol::HsCan500Kbps11Bit, &filters).is_ok());
            let filters: Vec<IdFilter> = (0..count).map(long).collect();
            assert!(Listen::new(RawProtocol::MsCan125Kbps29Bit, &filters).is_ok());
        }
        let nine: Vec<IdFilter> = (0..9).map(short).collect();
        assert!(refused(Listen::new(RawProtocol::HsCan500Kbps11Bit, &nine)).contains("9 filters"));
        // A filter of the other length, alone or among others.
        for (protocol, filters) in [
            (RawProtocol::HsCan500Kbps11Bit, vec![long(0x7E8)]),
            (RawProtocol::MsCan125Kbps11Bit, vec![short(1), long(1)]),
            (RawProtocol::HsCan500Kbps29Bit, vec![short(0x7E8)]),
            (RawProtocol::MsCan125Kbps29Bit, vec![long(1), short(1)]),
            (
                RawProtocol::HsCan500Kbps29Bit,
                vec![IdFilter::everything(IdBits::Eleven)],
            ),
        ] {
            assert!(
                refused(Listen::new(protocol, &filters)).contains("identifiers on a preset"),
                "{protocol:?}"
            );
        }
    }

    #[test]
    fn limits_outside_what_the_adapter_and_the_design_allow_are_refused() {
        let second = Duration::from_secs(1);
        assert!(refused(ListenLimits::new(0, second)).contains("1 to 32767"));
        assert!(refused(ListenLimits::new(32_768, second)).contains("1 to 32767"));
        assert!(ListenLimits::new(u16::MAX, second).is_err());
        assert!(ListenLimits::new(1, second).is_ok());
        assert!(ListenLimits::new(32_767, second).is_ok());
        assert!(refused(ListenLimits::new(1, Duration::ZERO)).contains("100 ms to 10 minutes"));
        assert!(ListenLimits::new(1, Duration::from_millis(1)).is_err());
        assert!(ListenLimits::new(1, Duration::from_micros(99_999)).is_err());
        assert!(ListenLimits::new(1, Duration::from_millis(100)).is_ok());
        assert!(ListenLimits::new(1, Duration::from_secs(600)).is_ok());
        assert!(ListenLimits::new(1, Duration::from_millis(600_001)).is_err());
        assert!(ListenLimits::new(1, Duration::MAX).is_err());
    }

    #[test]
    fn a_line_is_a_frame_only_with_an_identifier_a_length_digit_and_that_many_bytes() {
        assert_eq!(
            parse("0120002180011223344556677", IdBits::TwentyNine).unwrap(),
            (
                extended(0x0120_0021),
                vec![0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77]
            )
        );
        assert_eq!(
            parse("7E83410C00", IdBits::Eleven).unwrap(),
            (standard(0x7E8), vec![0x41, 0x0C, 0x00])
        );
        // A frame with no data.
        assert_eq!(
            parse("1230", IdBits::Eleven).unwrap(),
            (standard(0x123), vec![])
        );
        assert_eq!(
            parse("1FFFFFFF0", IdBits::TwentyNine).unwrap(),
            (extended(0x1FFF_FFFF), vec![])
        );
        for (line, bits) in [
            ("", IdBits::Eleven),
            ("7E8", IdBits::Eleven),
            ("7E8 3 41 0C 00", IdBits::Eleven),
            ("7E83410C", IdBits::Eleven),
            ("7E83410C0", IdBits::Eleven),
            ("7E83410C0000", IdBits::Eleven),
            ("7E89000000000000000000", IdBits::Eleven),
            ("8001AA", IdBits::Eleven),
            ("7E8341XX00", IdBits::Eleven),
            ("NO DATA", IdBits::Eleven),
            ("7e83410c00<RX ERROR", IdBits::Eleven),
            ("01200021", IdBits::TwentyNine),
            ("012000211", IdBits::TwentyNine),
            ("2120002100", IdBits::TwentyNine),
            ("01200021900112233445566778", IdBits::TwentyNine),
            ("0120002180011223344556", IdBits::TwentyNine),
        ] {
            assert!(
                matches!(parse(line, bits), Err(Error::Reassembly(_))),
                "{line:?}"
            );
        }
        // No line reads as a frame of both lengths: with whole bytes, one has an even
        // number of digits and the other an odd number.
        for length in 0..=8usize {
            let short = format!("7E8{length}{}", "AB".repeat(length));
            let long = format!("18DAF110{length}{}", "AB".repeat(length));
            assert!(parse(&short, IdBits::Eleven).is_ok());
            assert!(parse(&short, IdBits::TwentyNine).is_err());
            assert!(parse(&long, IdBits::TwentyNine).is_ok());
            assert!(parse(&long, IdBits::Eleven).is_err());
        }
    }

    fn listen_29bit() -> Listen {
        Listen::new(
            RawProtocol::HsCan500Kbps29Bit,
            &[
                IdFilter::exactly(extended(0x0120_0021)),
                IdFilter::masked(extended(0x0080_0000), 0x1FFF_0000).unwrap(),
            ],
        )
        .unwrap()
    }

    fn printed(lines: &[&str]) -> Vec<(Duration, String)> {
        lines
            .iter()
            .enumerate()
            .map(|(index, line)| (Duration::from_millis(index as u64 * 10), line.to_string()))
            .collect()
    }

    fn captured(lines: &[&str], frames: u16, stopped_by_host: bool) -> Result<Capture> {
        let limits = ListenLimits::new(frames, Duration::from_secs(1)).unwrap();
        capture(
            &listen_29bit(),
            limits,
            "STM",
            &printed(lines),
            stopped_by_host,
        )
    }

    fn unexpected(result: Result<Capture>) -> String {
        match result {
            Err(Error::UnexpectedReply { command, reply }) => {
                assert_eq!(command, "STM");
                reply.reveal()
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_capture_is_the_frames_in_order_with_their_times_and_how_it_ended() {
        let capture = captured(&["012000212AABB", "008012340", "STOPPED"], 10, true).unwrap();
        assert_eq!(capture.ended, Ended::TimeLimit);
        assert_eq!(
            capture.frames,
            [
                RawFrame {
                    id: extended(0x0120_0021),
                    data: vec![0xAA, 0xBB],
                    at: Duration::ZERO,
                },
                RawFrame {
                    id: extended(0x0080_1234),
                    data: vec![],
                    at: Duration::from_millis(10),
                },
            ]
        );
        // The count was reached: the adapter ended by itself.
        let capture = captured(&["012000212AABB", "008012340"], 2, false).unwrap();
        assert_eq!(capture.ended, Ended::FrameLimit);
        assert_eq!(capture.frames.len(), 2);
        // The count was reached at the moment the host gave up: the stop character came
        // too late to stop anything.
        let capture = captured(&["012000212AABB"], 1, true).unwrap();
        assert_eq!(capture.ended, Ended::FrameLimit);
        // A quiet bus is an empty capture.
        let capture = captured(&["STOPPED"], 10, true).unwrap();
        assert_eq!(capture.ended, Ended::TimeLimit);
        assert!(capture.frames.is_empty());
    }

    #[test]
    fn an_end_that_the_call_cannot_have_had_is_an_error() {
        // No `STOPPED` although the host stopped the adapter before the count.
        assert!(unexpected(captured(&["012000212AABB"], 2, true)).contains("no `STOPPED`"));
        assert!(unexpected(captured(&[], 2, true)).contains("no `STOPPED`"));
        // The adapter ended by itself before the count.
        assert!(unexpected(captured(&["012000212AABB"], 2, false)).contains("by itself"));
        assert!(unexpected(captured(&[], 1, false)).contains("by itself after 0 of 1"));
        // `STOPPED` that the host did not cause, or not at the end, or twice.
        assert!(unexpected(captured(&["STOPPED"], 2, false)).contains("had not stopped"));
        assert!(unexpected(captured(&["STOPPED", "012000212AABB"], 2, true)).contains("before"));
        assert!(unexpected(captured(&["STOPPED", "STOPPED"], 2, true)).contains("before"));
        // More frames than the adapter was to stop after.
        assert!(unexpected(captured(
            &["012000212AABB", "012000212AABB", "STOPPED"],
            1,
            true
        ))
        .contains("2 frames"));
        assert!(
            unexpected(captured(&["012000212AABB", "012000212AABB"], 1, false))
                .contains("2 frames")
        );
    }

    #[test]
    fn a_line_read_as_a_frame_of_the_other_length_is_quoted_and_its_digits_not_named() {
        // An 11-bit frame from 123 that lost a digit, with data 51 51 50 00: read with a
        // 29-bit identifier, two bytes of data would be named as part of 12385151.
        let line = "1238515150000000000";
        let short = Listen::new(
            RawProtocol::HsCan500Kbps11Bit,
            &[IdFilter::exactly(standard(0x123))],
        )
        .unwrap();
        let limits = ListenLimits::new(9, Duration::from_secs(1)).unwrap();
        let error = capture(&short, limits, "STM", &printed(&[line, "STOPPED"]), true).unwrap_err();
        assert!(error.withholds_anything(), "{error}");
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(
                !text.contains("5151") && !text.contains("12385151"),
                "{text}"
            );
            assert!(text.contains("reads as a frame"), "{text}");
        }
        assert!(error.reveal().contains(line), "{}", error.reveal());
    }

    #[test]
    fn a_frame_that_the_call_did_not_ask_for_fails_the_whole_capture() {
        // An identifier no filter accepts.
        let reply = unexpected(captured(
            &["012000212AABB", "012000222AABB", "STOPPED"],
            9,
            true,
        ));
        assert!(reply.contains("01200022") && reply.contains("no filter"));
        assert!(!reply.contains("AABB"), "the data is not quoted: {reply}");
        // A frame with an 11-bit identifier that the adapter's byte comparison let
        // through: 120 with data starting 00 21 has the bytes of 01200021.
        let reply = unexpected(captured(
            &["012000212AABB", "12030021FF", "STOPPED"],
            9,
            true,
        ));
        assert!(
            reply.contains(
                "`12030021FF`, which reads as a frame with an identifier of the other \
                 length (11-bit)"
            ),
            "{reply}"
        );
        // The same the other way round.
        let short = Listen::new(
            RawProtocol::HsCan500Kbps11Bit,
            &[IdFilter::exactly(standard(0x7E8))],
        )
        .unwrap();
        let limits = ListenLimits::new(9, Duration::from_secs(1)).unwrap();
        let result = capture(
            &short,
            limits,
            "STM",
            &printed(&["7E81AA", "07E812341AA", "STOPPED"]),
            true,
        );
        assert!(unexpected(result).contains("`07E812341AA`, which reads as a frame"));
        // A line that is not a frame of either length.
        for line in ["0120002", "012000212AAB", "01200021 2 AA BB", "OK", "?"] {
            assert!(
                matches!(
                    captured(&["012000212AABB", line, "STOPPED"], 9, true),
                    Err(Error::Reassembly(_))
                ),
                "{line}"
            );
        }
    }
}
