//! Framings: what the driver knows of a manufacturer's protocol on raw CAN.
//!
//! A raw frame has no standard that says which of its bytes is a service. A framing is
//! to a raw frame what the read-only list of [`ReadRequest`](crate::ReadRequest) is to a
//! request on ISO 15765: it says how long a frame is, where its length marker, its unit
//! address and its service stand, and which services, with which identifiers or blocks,
//! only read. A raw session sends a frame only if a framing named in its sanction admits
//! it as a read ([`RawSanction::reads`](crate::RawSanction::reads)).
//!
//! The lists here come from public descriptions of one manufacturer's protocol, not from
//! a standard, and this project has not seen any of it on a vehicle. That is why a
//! framing alone sends nothing: the caller's sanction says that a bus carries it.

use crate::adapter::CanId;
use crate::error::{Error, Result};
use crate::raw::RawProtocol;
use std::time::Duration;

/// A manufacturer's framing on raw CAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Framing {
    /// The diagnostic framing of the Volvo P1 platform on 29-bit CAN.
    ///
    /// From public descriptions (`docs/raw-can.md`, section 5, has the sources): every
    /// request is one frame of eight bytes on the identifier `000FFFFE`. Byte 0 is `C8`
    /// plus the number of bytes that follow it and count, byte 1 is the address of the
    /// control unit, byte 2 the service, then the parameters of the service, and the rest
    /// is padding of `00`. A positive answer carries the service plus `40`.
    ///
    /// The reads this framing knows, each with the parameters it must have:
    ///
    /// | Service | Parameters | What it reads |
    /// | ------- | ---------- | ------------- |
    /// | `A6` | an identifier of two bytes, then `01` | data by identifier |
    /// | `AE` | `1B` | the list of a unit's active trouble codes |
    /// | `AE` | `31` | a trouble code with its status byte |
    /// | `B9` | one block: `F0`, `F5`, `FB` or `FC` | a data block: identification, software part number, identity, configuration |
    ///
    /// Everything else is refused: every other service, every other block, every other
    /// sub-function of `AE`, and a listed service with other parameters than these. The
    /// four blocks are the ones the cited sources read, from the units they describe,
    /// and `AE 31` is described by one source. What a block number or an identifier
    /// holds on any other unit is not known to this project, so the list is an outer
    /// limit and admits nothing by itself: a frame is sent only if the sanction also
    /// names its identifier, its block, the trouble code list or the trouble codes
    /// with their status for the unit it goes to ([`UnitReads`]). Each of the two
    /// reads of trouble codes is named on its own.
    ///
    /// An answer is one frame or several. [`Framing::join_answer`] puts the frames of
    /// one response window together into one message and refuses what the framing's
    /// rules do not make whole.
    ///
    /// An identifier of `A6` whose first byte is `A0` to `BF`, where the public
    /// descriptions put this framing's services, is refused whoever names it. A
    /// transmit line that lost the two digits `A6` on its way to the adapter is a frame
    /// of seven bytes whose service byte is the first byte of the identifier
    /// (`docs/raw-can.md`, section 2), and this keeps that byte from being a service.
    VolvoP1,
}

/// The identifier every request of the P1 framing goes out on.
const P1_REQUEST_ID: u32 = 0x000F_FFFE;
/// How long a frame of the P1 framing is.
const P1_FRAME_LENGTH: usize = 8;
/// Byte 0 of a P1 request of one frame is this plus the number of bytes that count
/// after it.
const P1_SINGLE_FRAME_MARKER: u8 = 0xC8;
/// The byte a P1 frame is filled up with.
const P1_PADDING: u8 = 0x00;
/// P1: read data by identifier. The identifier is two bytes, and the request ends with
/// the byte `01`.
const P1_READ_BY_IDENTIFIER: u8 = 0xA6;
const P1_READ_BY_IDENTIFIER_ENDING: u8 = 0x01;
/// P1: read trouble codes, with the sub-function that lists them and the one that
/// gives a code with its status byte.
const P1_READ_TROUBLE_CODES: u8 = 0xAE;
const P1_LIST_TROUBLE_CODES: u8 = 0x1B;
const P1_TROUBLE_CODES_WITH_STATUS: u8 = 0x31;
/// P1: read a data block, and the blocks that may be read: the identification, the
/// software part number, the identity and the configuration.
const P1_READ_DATA_BLOCK: u8 = 0xB9;
const P1_READABLE_BLOCKS: [u8; 4] = [0xF0, 0xF5, 0xFB, 0xFC];
/// The first bytes of an `A6` identifier that are never admitted: the values the public
/// descriptions give to the services of this framing.
const P1_SERVICE_BYTES: std::ops::RangeInclusive<u8> = 0xA0..=0xBF;
/// A positive P1 answer carries the service plus this.
const P1_POSITIVE_ANSWER: u8 = 0x40;
/// How long the adapter listens for answers to a P1 request.
const P1_RESPONSE_WINDOW: Duration = Duration::from_millis(200);

/// What a sanction lets a raw session read from one control unit of a framing: nothing,
/// until it is named here.
///
/// ```
/// use obdkit_stn::UnitReads;
/// let central = UnitReads::of(0x50)
///     .identifiers(0x0000..=0x00FF)
///     .block(0xFB)
///     .trouble_codes();
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitReads {
    address: u8,
    identifiers: Vec<std::ops::RangeInclusive<u16>>,
    blocks: Vec<u8>,
    trouble_codes: bool,
    trouble_codes_with_status: bool,
}

impl UnitReads {
    /// The unit at `address` inside the framing, with nothing to read from it yet.
    pub fn of(address: u8) -> UnitReads {
        UnitReads {
            address,
            identifiers: Vec::new(),
            blocks: Vec::new(),
            trouble_codes: false,
            trouble_codes_with_status: false,
        }
    }

    /// Allows reading data by identifier for the identifiers in `identifiers`.
    pub fn identifiers(mut self, identifiers: std::ops::RangeInclusive<u16>) -> UnitReads {
        self.identifiers.push(identifiers);
        self
    }

    /// Allows reading the data block `block`.
    pub fn block(mut self, block: u8) -> UnitReads {
        self.blocks.push(block);
        self
    }

    /// Allows reading the list of the unit's trouble codes.
    pub fn trouble_codes(mut self) -> UnitReads {
        self.trouble_codes = true;
        self
    }

    /// Allows reading the unit's trouble codes with their status byte. This is a read
    /// of its own: naming the list does not name it, and naming it does not name the
    /// list.
    pub fn trouble_codes_with_status(mut self) -> UnitReads {
        self.trouble_codes_with_status = true;
        self
    }

    /// Whether nothing is named to read from the unit.
    fn names_nothing(&self) -> bool {
        self.identifiers.is_empty()
            && self.blocks.is_empty()
            && !self.trouble_codes
            && !self.trouble_codes_with_status
    }

    fn names_identifier(&self, identifier: u16) -> bool {
        self.identifiers
            .iter()
            .any(|range| range.contains(&identifier))
    }
}

/// One read of a framing, as [`Framing::read_request`] builds its frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FramingRead {
    /// One data block.
    Block(u8),
    /// The data of one identifier.
    Identifier(u16),
    /// The list of the unit's trouble codes.
    TroubleCodes,
    /// The unit's trouble codes with their status byte.
    TroubleCodesWithStatus,
}

impl Framing {
    /// The request frame of `read` for the unit at `unit`, in this framing's layout.
    ///
    /// This builds bytes and sends nothing, and it builds them for any block and any
    /// identifier, on the read list or not. Whether a frame is sent is decided where
    /// it always is: [`RawSession::exchange`](crate::RawSession::exchange) admits it
    /// only if the framing's read list has the read and the session's sanction names
    /// it for that unit. Building here, next to that check, keeps the layout written
    /// down once.
    ///
    /// ```
    /// use obdkit_stn::{Framing, FramingRead};
    /// assert_eq!(
    ///     Framing::VolvoP1.read_request(0x50, FramingRead::Block(0xFB)),
    ///     [0xCB, 0x50, 0xB9, 0xFB, 0x00, 0x00, 0x00, 0x00]
    /// );
    /// ```
    pub fn read_request(self, unit: u8, read: FramingRead) -> Vec<u8> {
        match self {
            Framing::VolvoP1 => {
                let (service, parameters) = p1_service(read);
                let mut frame = vec![
                    P1_SINGLE_FRAME_MARKER + 2 + parameters.len() as u8,
                    unit,
                    service,
                ];
                frame.extend_from_slice(&parameters);
                frame.resize(P1_FRAME_LENGTH, P1_PADDING);
                frame
            }
        }
    }

    /// What the first frame of an answer to `read` from the unit at `unit` carries
    /// after its first byte, by the public description of the framing: the unit
    /// address, the service plus `40`, and the block or identifier that was asked for.
    /// A read of trouble codes names neither, so for it these are the first two only.
    /// The first byte is a marker and a count, which this does not describe.
    pub fn positive_answer_start(self, unit: u8, read: FramingRead) -> Vec<u8> {
        match self {
            Framing::VolvoP1 => {
                let (service, parameters) = p1_service(read);
                let mut start = vec![unit, service.wrapping_add(P1_POSITIVE_ANSWER)];
                match read {
                    FramingRead::Block(_) => start.extend_from_slice(&parameters),
                    FramingRead::Identifier(_) => start.extend_from_slice(&parameters[..2]),
                    FramingRead::TroubleCodes | FramingRead::TroubleCodesWithStatus => {}
                }
                start
            }
        }
    }

    /// The service byte of `read` in this framing.
    pub fn read_service(self, read: FramingRead) -> u8 {
        match self {
            Framing::VolvoP1 => p1_service(read).0,
        }
    }

    /// The identifier requests of this framing are sent on.
    pub fn request_id(self) -> CanId {
        match self {
            Framing::VolvoP1 => {
                CanId::extended(P1_REQUEST_ID).expect("a 29-bit identifier written out above")
            }
        }
    }

    /// Whether this framing is defined on `protocol`: on its transceiver and bit rate,
    /// with its identifier length. The P1 framing is used on both of the platform's
    /// buses, with 29-bit identifiers.
    pub fn is_defined_on(self, protocol: RawProtocol) -> bool {
        match self {
            Framing::VolvoP1 => matches!(
                protocol,
                RawProtocol::HsCan500Kbps29Bit | RawProtocol::MsCan125Kbps29Bit
            ),
        }
    }

    /// How long the adapter listens for answers to a frame of this framing: the fixed
    /// response window written into every transmit line.
    pub(crate) fn response_window(self) -> Duration {
        match self {
            Framing::VolvoP1 => P1_RESPONSE_WINDOW,
        }
    }

    /// Refuses `units` unless a sanction can name them for this framing: at least one
    /// unit, no address twice, something to read from each, and nothing named that the
    /// framing's read list does not have.
    pub(crate) fn check_units(self, units: &[UnitReads]) -> Result<()> {
        match self {
            Framing::VolvoP1 => p1_check_units(units),
        }
    }

    /// Refuses `frame` unless it is a read of this framing that `units` name: the
    /// length of a frame, a length marker that agrees with the bytes after it, padding
    /// and nothing else behind those, a service with parameters on the read list, a
    /// unit address among `units`, and the identifier, block or trouble code list
    /// named for that unit.
    pub(crate) fn admits_read(self, frame: &[u8], units: &[UnitReads]) -> Result<()> {
        match self {
            Framing::VolvoP1 => p1_admits_read(frame, units),
        }
    }
}

/// The service of a P1 read and the parameters a request carries after it.
fn p1_service(read: FramingRead) -> (u8, Vec<u8>) {
    match read {
        FramingRead::Block(block) => (P1_READ_DATA_BLOCK, vec![block]),
        FramingRead::Identifier(identifier) => {
            let [high, low] = identifier.to_be_bytes();
            (
                P1_READ_BY_IDENTIFIER,
                vec![high, low, P1_READ_BY_IDENTIFIER_ENDING],
            )
        }
        FramingRead::TroubleCodes => (P1_READ_TROUBLE_CODES, vec![P1_LIST_TROUBLE_CODES]),
        FramingRead::TroubleCodesWithStatus => {
            (P1_READ_TROUBLE_CODES, vec![P1_TROUBLE_CODES_WITH_STATUS])
        }
    }
}

fn p1_check_units(units: &[UnitReads]) -> Result<()> {
    let refused = |why: String| Err(Error::RequestRefused(why));
    if units.is_empty() {
        return refused("no unit: say which control units may be addressed".into());
    }
    for (index, unit) in units.iter().enumerate() {
        let address = unit.address;
        if units[..index].iter().any(|other| other.address == address) {
            return refused(format!("the unit address {address:02X} is named twice"));
        }
        if unit.names_nothing() {
            return refused(format!(
                "nothing is named to read from unit {address:02X}: no identifier, no block \
                 and not the trouble codes"
            ));
        }
        if let Some(block) = unit
            .blocks
            .iter()
            .find(|block| !P1_READABLE_BLOCKS.contains(block))
        {
            return refused(format!(
                "block {block:02X} is not on the read list of the framing"
            ));
        }
        for range in &unit.identifiers {
            let (first, last) = (*range.start(), *range.end());
            if range.is_empty() {
                return refused(format!(
                    "the identifiers {first:04X} to {last:04X} are none"
                ));
            }
            let service_shaped = u16::from(*P1_SERVICE_BYTES.start()) << 8
                ..=u16::from(*P1_SERVICE_BYTES.end()) << 8 | 0xFF;
            if first <= *service_shaped.end() && last >= *service_shaped.start() {
                return refused(format!(
                    "the identifiers {first:04X} to {last:04X} include some whose first byte \
                     is a service of the framing (A0 to BF), which are never read"
                ));
            }
        }
    }
    Ok(())
}

fn p1_admits_read(frame: &[u8], units: &[UnitReads]) -> Result<()> {
    let refused = |why: String| Err(Error::RequestRefused(why));
    if frame.len() != P1_FRAME_LENGTH {
        return refused(format!(
            "a frame of {} bytes: every frame of this framing has {P1_FRAME_LENGTH}",
            frame.len()
        ));
    }
    // The marker counts the unit address, the service and its parameters.
    let counted = usize::from(frame[0].wrapping_sub(P1_SINGLE_FRAME_MARKER));
    if frame[0] < P1_SINGLE_FRAME_MARKER || !(2..P1_FRAME_LENGTH).contains(&counted) {
        return refused(format!(
            "byte 0 is {:02X}, which is not the marker of a request of one frame with a \
             unit address and a service in it",
            frame[0]
        ));
    }
    if frame[1 + counted..].iter().any(|byte| *byte != P1_PADDING) {
        return refused(format!(
            "the marker {:02X} counts {counted} bytes, and what follows them is not padding",
            frame[0]
        ));
    }
    let (address, service, parameters) = (frame[1], frame[2], &frame[3..1 + counted]);
    // The framing's read list first: the outer limit, whatever a sanction names.
    let reads = match service {
        P1_READ_BY_IDENTIFIER => {
            parameters.len() == 3
                && parameters[2] == P1_READ_BY_IDENTIFIER_ENDING
                && !P1_SERVICE_BYTES.contains(&parameters[0])
        }
        P1_READ_TROUBLE_CODES => {
            parameters == [P1_LIST_TROUBLE_CODES] || parameters == [P1_TROUBLE_CODES_WITH_STATUS]
        }
        P1_READ_DATA_BLOCK => parameters.len() == 1 && P1_READABLE_BLOCKS.contains(&parameters[0]),
        _ => false,
    };
    if !reads {
        return refused(format!(
            "service {service:02X} with these parameters is not on the read list of the \
             framing"
        ));
    }
    let Some(unit) = units.iter().find(|unit| unit.address == address) else {
        return refused(format!(
            "the unit address {address:02X} is not one the sanction names"
        ));
    };
    // Then what the sanction names for this unit. Nothing is admitted without it.
    let named = match service {
        P1_READ_BY_IDENTIFIER => {
            unit.names_identifier(u16::from_be_bytes([parameters[0], parameters[1]]))
        }
        // Each of the two reads of trouble codes is named on its own.
        P1_READ_TROUBLE_CODES if parameters[0] == P1_LIST_TROUBLE_CODES => unit.trouble_codes,
        P1_READ_TROUBLE_CODES => unit.trouble_codes_with_status,
        _ => unit.blocks.contains(&parameters[0]),
    };
    if !named {
        return refused(format!(
            "the sanction does not name this read of service {service:02X} for unit \
             {address:02X}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT: u8 = 0x50;

    /// A P1 request of one frame: the marker for `counted` bytes, the unit, the service,
    /// the parameters and padding.
    fn frame(unit: u8, service: u8, parameters: &[u8]) -> Vec<u8> {
        let mut frame = vec![0xC8 + 2 + parameters.len() as u8, unit, service];
        frame.extend_from_slice(parameters);
        frame.resize(8, 0x00);
        frame
    }

    /// Everything the framing lets a sanction name, for one unit.
    fn everything(address: u8) -> UnitReads {
        UnitReads::of(address)
            .identifiers(0x0000..=0x9FFF)
            .identifiers(0xC000..=0xFFFF)
            .block(0xF0)
            .block(0xF5)
            .block(0xFB)
            .block(0xFC)
            .trouble_codes()
            .trouble_codes_with_status()
    }

    fn admitted(frame: &[u8]) -> bool {
        admitted_under(frame, &[everything(UNIT)])
    }

    fn admitted_under(frame: &[u8], units: &[UnitReads]) -> bool {
        match Framing::VolvoP1.admits_read(frame, units) {
            Ok(()) => true,
            Err(Error::RequestRefused(_)) => false,
            Err(other) => panic!("{other:?}"),
        }
    }

    /// Everything a sanction can be asked to name for `unit` except `read`.
    fn everything_but(unit: u8, read: FramingRead) -> UnitReads {
        let mut reads = UnitReads::of(unit);
        for block in P1_READABLE_BLOCKS {
            if read != FramingRead::Block(block) {
                reads = reads.block(block);
            }
        }
        reads = match read {
            FramingRead::Identifier(identifier) => {
                if identifier > 0 {
                    reads = reads.identifiers(0..=identifier - 1);
                }
                if identifier < u16::MAX {
                    reads = reads.identifiers(identifier + 1..=u16::MAX);
                }
                reads
            }
            _ => reads.identifiers(0..=u16::MAX),
        };
        if read != FramingRead::TroubleCodes {
            reads = reads.trouble_codes();
        }
        if read != FramingRead::TroubleCodesWithStatus {
            reads = reads.trouble_codes_with_status();
        }
        reads
    }

    /// Only `read`, for `unit`.
    fn only(unit: u8, read: FramingRead) -> UnitReads {
        match read {
            FramingRead::Block(block) => UnitReads::of(unit).block(block),
            FramingRead::Identifier(identifier) => {
                UnitReads::of(unit).identifiers(identifier..=identifier)
            }
            FramingRead::TroubleCodes => UnitReads::of(unit).trouble_codes(),
            FramingRead::TroubleCodesWithStatus => UnitReads::of(unit).trouble_codes_with_status(),
        }
    }

    /// Holds the frame built for `read` against the check a session makes: admitted
    /// exactly when the read is on the read list and the sanction names it for that
    /// unit, and never under a sanction that names every other read of that unit and
    /// every read of another.
    fn judge(unit: u8, read: FramingRead, on_the_list: bool) {
        let frame = Framing::VolvoP1.read_request(unit, read);
        assert_eq!(frame.len(), 8, "{unit:02X} {read:?}");
        assert_eq!(
            admitted_under(&frame, &[only(unit, read)]),
            on_the_list,
            "{unit:02X} {read:?}"
        );
        let others = [everything_but(unit, read), everything(unit.wrapping_add(1))];
        assert!(!admitted_under(&frame, &others), "{unit:02X} {read:?}");
        assert!(!admitted_under(&frame, &[]), "{unit:02X} {read:?}");
    }

    #[test]
    fn a_built_read_is_admitted_exactly_when_the_sanction_names_that_read() {
        for unit in 0..=u8::MAX {
            for block in 0..=u8::MAX {
                judge(
                    unit,
                    FramingRead::Block(block),
                    P1_READABLE_BLOCKS.contains(&block),
                );
            }
            judge(unit, FramingRead::TroubleCodes, true);
            judge(unit, FramingRead::TroubleCodesWithStatus, true);
        }
        for unit in [0x00, 0x40, 0x50, 0xFF] {
            for identifier in 0..=u16::MAX {
                let [first, _] = identifier.to_be_bytes();
                judge(
                    unit,
                    FramingRead::Identifier(identifier),
                    !P1_SERVICE_BYTES.contains(&first),
                );
            }
        }
    }

    #[test]
    fn the_built_frames_are_the_layout_of_the_public_description() {
        let p1 = Framing::VolvoP1;
        assert_eq!(
            p1.read_request(0x50, FramingRead::Block(0xFB)),
            [0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0]
        );
        assert_eq!(
            p1.read_request(0x50, FramingRead::Identifier(0x01A0)),
            [0xCD, 0x50, 0xA6, 0x01, 0xA0, 0x01, 0, 0]
        );
        assert_eq!(
            p1.read_request(0x40, FramingRead::TroubleCodes),
            [0xCB, 0x40, 0xAE, 0x1B, 0, 0, 0, 0]
        );
        assert_eq!(
            p1.read_request(0x40, FramingRead::TroubleCodesWithStatus),
            [0xCB, 0x40, 0xAE, 0x31, 0, 0, 0, 0]
        );
        assert_eq!(
            p1.read_request(0x50, FramingRead::Block(0xF0)),
            [0xCB, 0x50, 0xB9, 0xF0, 0, 0, 0, 0]
        );
        // The same frames the tests of the read list write out by hand.
        assert_eq!(
            p1.read_request(UNIT, FramingRead::Block(0xF5)),
            frame(UNIT, 0xB9, &[0xF5])
        );
        assert_eq!(
            p1.read_request(UNIT, FramingRead::Identifier(0x1234)),
            frame(UNIT, 0xA6, &[0x12, 0x34, 0x01])
        );
        assert_eq!(
            p1.read_request(UNIT, FramingRead::TroubleCodes),
            frame(UNIT, 0xAE, &[0x1B])
        );
        // What an answer starts with after its first byte.
        assert_eq!(
            p1.positive_answer_start(0x50, FramingRead::Block(0xFB)),
            [0x50, 0xF9, 0xFB]
        );
        assert_eq!(
            p1.positive_answer_start(0x50, FramingRead::Identifier(0x01A0)),
            [0x50, 0xE6, 0x01, 0xA0]
        );
        assert_eq!(
            p1.positive_answer_start(0x40, FramingRead::TroubleCodes),
            [0x40, 0xEE]
        );
        assert_eq!(
            p1.positive_answer_start(0x40, FramingRead::TroubleCodesWithStatus),
            [0x40, 0xEE]
        );
        assert_eq!(p1.read_service(FramingRead::Block(0)), 0xB9);
        assert_eq!(p1.read_service(FramingRead::Identifier(0)), 0xA6);
        assert_eq!(p1.read_service(FramingRead::TroubleCodes), 0xAE);
        assert_eq!(p1.read_service(FramingRead::TroubleCodesWithStatus), 0xAE);
    }

    #[test]
    fn the_bench_constant_says_whether_the_feature_is_on() {
        assert_eq!(crate::BENCH, cfg!(feature = "bench"));
    }

    #[test]
    fn the_p1_framing_is_sent_on_one_identifier_and_defined_on_the_two_29_bit_presets() {
        let id = Framing::VolvoP1.request_id();
        assert_eq!(id.to_string(), "000FFFFE");
        let defined: Vec<u8> = [
            RawProtocol::HsCan500Kbps11Bit,
            RawProtocol::HsCan500Kbps29Bit,
            RawProtocol::MsCan125Kbps11Bit,
            RawProtocol::MsCan125Kbps29Bit,
        ]
        .into_iter()
        .filter(|protocol| Framing::VolvoP1.is_defined_on(*protocol))
        .map(RawProtocol::preset)
        .collect();
        assert_eq!(defined, [32, 52]);
        assert_eq!(
            Framing::VolvoP1.response_window(),
            Duration::from_millis(200)
        );
    }

    /// The read list, written out here and not taken from the constants: for a service
    /// and its parameters, whether the framing reads with them.
    fn on_the_read_list(service: u8, parameters: &[u8]) -> bool {
        match (service, parameters) {
            // An identifier whose first byte is a service of the framing is never read.
            (0xA6, [first, _, 0x01]) => !(0xA0..=0xBF).contains(first),
            (0xAE, [0x1B | 0x31]) => true,
            (0xB9, [0xF0 | 0xF5 | 0xFB | 0xFC]) => true,
            _ => false,
        }
    }

    #[test]
    fn exactly_these_services_and_parameters_are_admitted() {
        let mut admitted_frames = 0u32;
        let mut check = |service: u8, parameters: &[u8]| {
            let expected = on_the_read_list(service, parameters);
            assert_eq!(
                admitted(&frame(UNIT, service, parameters)),
                expected,
                "{service:02X} {parameters:02X?}"
            );
            admitted_frames += u32::from(expected);
        };
        // Every service with no parameter, with every single parameter, and with two to
        // five parameters whose first two take every value a read could hide behind.
        for service in 0..=0xFFu8 {
            check(service, &[]);
            for first in 0..=0xFFu8 {
                check(service, &[first]);
                for second in [0x00, 0x01, 0x1B, 0x31, 0x7E, 0xFB, 0xFF] {
                    check(service, &[first, second]);
                    for third in [0x00, 0x01, 0x02, 0xFF] {
                        check(service, &[first, second, third]);
                        check(service, &[first, second, third, 0x00]);
                        check(service, &[first, second, third, 0x01]);
                        check(service, &[first, second, third, 0x01, 0x01]);
                    }
                }
            }
        }
        // Every identifier of the read by identifier service, with every last byte.
        for identifier in 0..=0xFFFFu16 {
            let [high, low] = identifier.to_be_bytes();
            check(0xA6, &[high, low, 0x01]);
        }
        for last in 0..=0xFFu8 {
            check(0xA6, &[0x00, 0x7E, last]);
        }
        // Two reads of trouble codes, four blocks, and every identifier but the 32 times
        // 256 whose first byte is a service, each counted as often as the loops above
        // reach it.
        assert_eq!(admitted_frames, 2 + 4 + 224 * 7 + (65_536 - 32 * 256) + 1);
    }

    #[test]
    fn no_service_that_changes_a_control_unit_is_admitted_with_any_parameters() {
        // Named in the public descriptions as not reading: keep-alive, security access,
        // periodic transmission, defining data, clearing trouble codes, input and output
        // control, routines, and writing a data block.
        for service in [
            0xA1, 0xA3, 0xA8, 0xA9, 0xAA, 0xAF, 0xB0, 0xB1, 0xB2, 0xB4, 0xB8, 0xBA,
        ] {
            for length in 0..=5 {
                for fill in [0x00, 0x01, 0x11, 0x1B, 0x31, 0xF0, 0xFB, 0xFF] {
                    let parameters = vec![fill; length];
                    assert!(
                        !admitted(&frame(UNIT, service, &parameters)),
                        "{service:02X} {parameters:02X?}"
                    );
                }
            }
        }
        // The services next to the ones that read, which the list leaves out as well.
        for service in [0xA5, 0xA7, 0xAB, 0xAC, 0xAD, 0xBB] {
            assert!(!admitted(&frame(UNIT, service, &[0x00, 0x7E, 0x01])));
            assert!(!admitted(&frame(UNIT, service, &[0xFB])));
            assert!(!admitted(&frame(UNIT, service, &[0xF0])));
            assert!(!admitted(&frame(UNIT, service, &[0x31])));
        }
    }

    #[test]
    fn every_block_but_the_four_named_is_refused() {
        let readable: Vec<u8> = (0..=0xFFu8)
            .filter(|block| admitted(&frame(UNIT, 0xB9, &[*block])))
            .collect();
        assert_eq!(readable, [0xF0, 0xF5, 0xFB, 0xFC]);
    }

    #[test]
    fn every_sub_function_of_the_trouble_code_service_but_the_two_named_is_refused() {
        let readable: Vec<u8> = (0..=0xFFu8)
            .filter(|sub_function| admitted(&frame(UNIT, 0xAE, &[*sub_function])))
            .collect();
        assert_eq!(readable, [0x1B, 0x31]);
        // Neither takes anything after it: a code, a mask or a count behind the
        // sub-function is another request.
        for sub_function in [0x1B, 0x31] {
            for extra in 0..=0xFFu8 {
                assert!(!admitted(&frame(UNIT, 0xAE, &[sub_function, extra])));
                assert!(!admitted(&frame(UNIT, 0xAE, &[sub_function, extra, 0x00])));
                assert!(!admitted(&frame(UNIT, 0xAE, &[sub_function, 0x00, extra])));
                // The same byte in the padding, where the marker does not count it.
                let mut padded = frame(UNIT, 0xAE, &[sub_function]);
                padded[4] = extra;
                assert_eq!(admitted(&padded), extra == 0x00);
            }
        }
        // Each is named on its own.
        let list = frame(UNIT, 0xAE, &[0x1B]);
        let status = frame(UNIT, 0xAE, &[0x31]);
        let only_list = [UnitReads::of(UNIT).trouble_codes()];
        let only_status = [UnitReads::of(UNIT).trouble_codes_with_status()];
        assert!(admitted_under(&list, &only_list) && !admitted_under(&status, &only_list));
        assert!(admitted_under(&status, &only_status) && !admitted_under(&list, &only_status));
    }

    #[test]
    fn a_frame_of_another_length_is_refused() {
        let whole = frame(UNIT, 0xB9, &[0xFB]);
        assert!(admitted(&whole));
        for length in 0..=12 {
            let mut other = whole.clone();
            other.resize(length, 0x00);
            assert_eq!(admitted(&other), length == 8, "{length} bytes");
        }
    }

    #[test]
    fn the_length_marker_must_agree_with_the_bytes_and_the_rest_must_be_padding() {
        // Every value of byte 0 in front of a frame that is a read with the right one.
        for marker in 0..=0xFFu8 {
            let mut other = frame(UNIT, 0xB9, &[0xFB]);
            other[0] = marker;
            assert_eq!(admitted(&other), marker == 0xCB, "{marker:02X}");
            let mut other = frame(UNIT, 0xA6, &[0x00, 0x7E, 0x01]);
            other[0] = marker;
            assert_eq!(admitted(&other), marker == 0xCD, "{marker:02X}");
        }
        // A byte behind the counted ones that is not padding, at each place and value.
        for at in 4..8 {
            for value in 1..=0xFFu8 {
                let mut other = frame(UNIT, 0xB9, &[0xFB]);
                other[at] = value;
                assert!(!admitted(&other), "byte {at} = {value:02X}");
            }
        }
        // A marker that counts fewer bytes than a read has hides the rest as padding
        // that is not padding, and one that counts more makes the padding parameters.
        assert!(!admitted(&[0xCA, UNIT, 0xB9, 0xFB, 0, 0, 0, 0]));
        assert!(!admitted(&[0xCC, UNIT, 0xB9, 0xFB, 0, 0, 0, 0]));
        // Markers of the frames of a longer message are not requests of one frame.
        for marker in [0x08, 0x10, 0x18, 0x80, 0x88, 0x90, 0x98, 0xC0, 0xC8, 0xC9] {
            let mut other = frame(UNIT, 0xB9, &[0xFB]);
            other[0] = marker;
            assert!(!admitted(&other), "{marker:02X}");
        }
    }

    #[test]
    fn only_a_unit_the_sanction_names_is_addressed() {
        for unit in 0..=0xFFu8 {
            let read = frame(unit, 0xAE, &[0x1B]);
            assert_eq!(
                admitted_under(&read, &[everything(0x50), everything(0x7A)]),
                [0x50, 0x7A].contains(&unit),
                "{unit:02X}"
            );
            assert!(!admitted_under(&read, &[]));
        }
    }

    #[test]
    fn a_refusal_says_what_was_wrong() {
        let why = |frame: &[u8]| match Framing::VolvoP1.admits_read(frame, &[everything(UNIT)]) {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(why(&[0xCB, UNIT, 0xB9]).contains("a frame of 3 bytes"));
        assert!(why(&[0x03, UNIT, 0xB9, 0xFB, 0, 0, 0, 0]).contains("byte 0 is 03"));
        assert!(why(&[0xCB, UNIT, 0xB9, 0xFB, 1, 0, 0, 0]).contains("not padding"));
        assert!(why(&[0xCB, 0x51, 0xB9, 0xFB, 0, 0, 0, 0]).contains("unit address 51"));
        assert!(why(&[0xCB, UNIT, 0xB8, 0xFB, 0, 0, 0, 0]).contains("service B8"));
        assert!(why(&[0xCB, UNIT, 0xB9, 0x01, 0, 0, 0, 0]).contains("service B9"));
    }

    #[test]
    fn nothing_is_admitted_that_the_sanction_does_not_name_for_the_unit() {
        let block = frame(UNIT, 0xB9, &[0xFB]);
        let codes = frame(UNIT, 0xAE, &[0x1B]);
        let value = |identifier: u16| {
            let [high, low] = identifier.to_be_bytes();
            frame(UNIT, 0xA6, &[high, low, 0x01])
        };
        // A unit with nothing named reads nothing.
        let nothing = [UnitReads::of(UNIT)];
        for read in [&block, &codes, &value(0x007E)] {
            assert!(!admitted_under(read, &nothing));
        }
        // Each kind of read is named on its own.
        let only_block = [UnitReads::of(UNIT).block(0xFB)];
        assert!(admitted_under(&block, &only_block));
        assert!(!admitted_under(&frame(UNIT, 0xB9, &[0xFC]), &only_block));
        assert!(!admitted_under(&frame(UNIT, 0xB9, &[0xF5]), &only_block));
        assert!(!admitted_under(&codes, &only_block));
        assert!(!admitted_under(&value(0x007E), &only_block));
        let only_codes = [UnitReads::of(UNIT).trouble_codes()];
        assert!(admitted_under(&codes, &only_codes));
        assert!(!admitted_under(&block, &only_codes));
        assert!(!admitted_under(&frame(UNIT, 0xAE, &[0x31]), &only_codes));
        assert!(!admitted_under(&frame(UNIT, 0xB9, &[0xF0]), &only_block));
        let only_identification = [UnitReads::of(UNIT).block(0xF0)];
        assert!(admitted_under(
            &frame(UNIT, 0xB9, &[0xF0]),
            &only_identification
        ));
        assert!(!admitted_under(&block, &only_identification));
        // Every identifier against two ranges: exactly those in a range are read.
        let some = [UnitReads::of(UNIT)
            .identifiers(0x0005..=0x00B1)
            .identifiers(0x1101..=0x1101)];
        for identifier in 0..=0xFFFFu16 {
            assert_eq!(
                admitted_under(&value(identifier), &some),
                (0x0005..=0x00B1).contains(&identifier) || identifier == 0x1101,
                "{identifier:04X}"
            );
        }
        assert!(!admitted_under(&block, &some) && !admitted_under(&codes, &some));
        // What is named for one unit is not named for another.
        let two = [
            UnitReads::of(0x50).block(0xFC),
            UnitReads::of(0x7A).identifiers(0x0000..=0x00FF),
        ];
        assert!(admitted_under(&frame(0x50, 0xB9, &[0xFC]), &two));
        assert!(!admitted_under(&frame(0x7A, 0xB9, &[0xFC]), &two));
        assert!(admitted_under(
            &frame(0x7A, 0xA6, &[0x00, 0x7E, 0x01]),
            &two
        ));
        assert!(!admitted_under(
            &frame(0x50, 0xA6, &[0x00, 0x7E, 0x01]),
            &two
        ));
        let why = match Framing::VolvoP1.admits_read(&codes, &two) {
            Err(Error::RequestRefused(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(
            why.contains("does not name this read of service AE for unit 50"),
            "{why}"
        );
    }

    #[test]
    fn units_are_refused_that_name_nothing_or_more_than_the_read_list_has() {
        let check = |units: &[UnitReads]| match Framing::VolvoP1.check_units(units) {
            Ok(()) => String::new(),
            Err(Error::RequestRefused(why)) => why,
            Err(other) => panic!("{other:?}"),
        };
        assert_eq!(check(&[everything(0x50), everything(0x7A)]), "");
        assert_eq!(check(&[UnitReads::of(0x50).trouble_codes()]), "");
        assert_eq!(
            check(&[UnitReads::of(0x50).trouble_codes_with_status()]),
            ""
        );
        assert!(check(&[]).contains("no unit"));
        assert!(check(&[UnitReads::of(0x50)]).contains("nothing is named"));
        assert!(check(&[everything(0x50), everything(0x50)]).contains("named twice"));
        // Every block but the four of the read list.
        for block in 0..=0xFFu8 {
            assert_eq!(
                check(&[UnitReads::of(0x50).block(block)]).is_empty(),
                [0xF0, 0xF5, 0xFB, 0xFC].contains(&block),
                "{block:02X}"
            );
        }
        #[allow(clippy::reversed_empty_ranges)]
        let none = UnitReads::of(0x50).identifiers(0x0010..=0x000F);
        assert!(check(&[none]).contains("are none"));
        // A range that has been gone through to its end holds nothing either.
        let mut exhausted = 0x0010..=0x0010;
        assert_eq!(exhausted.next(), Some(0x0010));
        assert!(exhausted.is_empty());
        let why = check(&[UnitReads::of(0x50).identifiers(exhausted)]);
        assert!(why.contains("are none"), "{why}");
        // A range that reaches an identifier whose first byte is a service.
        for (range, allowed) in [
            (0x0000..=0x9FFF, true),
            (0xC000..=0xFFFF, true),
            (0x9FFF..=0xA000, false),
            (0xA600..=0xA6FF, false),
            (0xB8FB..=0xB8FB, false),
            (0xBFFF..=0xC000, false),
            (0x0000..=0xFFFF, false),
        ] {
            let why = check(&[UnitReads::of(0x50).identifiers(range.clone())]);
            assert_eq!(why.is_empty(), allowed, "{range:?}: {why}");
        }
    }

    #[test]
    fn an_identifier_whose_first_byte_is_a_service_is_never_read() {
        // A line that lost the digits `A6` is a frame whose service byte is the first
        // byte of the identifier. Whatever a caller manages to name, that byte is not
        // one of the framing's services.
        for first in 0..=0xFFu8 {
            let read = frame(UNIT, 0xA6, &[first, 0x11, 0x01]);
            let unit = UnitReads {
                address: UNIT,
                identifiers: vec![0x0000..=0x7FFF, 0x8000..=0xFFFF],
                blocks: Vec::new(),
                trouble_codes: false,
                trouble_codes_with_status: false,
            };
            assert_eq!(
                admitted_under(&read, &[unit]),
                !(0xA0..=0xBF).contains(&first),
                "{first:02X}"
            );
        }
    }
}
