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
    /// The reads this framing admits, each with the parameters it must have:
    ///
    /// | Service | Parameters | What it reads |
    /// | ------- | ---------- | ------------- |
    /// | `A6` | an identifier of two bytes, then `01` | data by identifier |
    /// | `AE` | `1B` | the list of stored trouble codes |
    /// | `B9` | one block: `F5`, `FB` or `FC` | a data block: software part number, identity, configuration |
    ///
    /// Everything else is refused: every other service, every other block (so a block
    /// that holds an immobiliser code cannot be asked for), and a listed service with
    /// other parameters than these.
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
/// P1: read trouble codes, with the sub-function that lists them.
const P1_READ_TROUBLE_CODES: u8 = 0xAE;
const P1_LIST_TROUBLE_CODES: u8 = 0x1B;
/// P1: read a data block, and the blocks that may be read: the software part number,
/// the identity and the configuration.
const P1_READ_DATA_BLOCK: u8 = 0xB9;
const P1_READABLE_BLOCKS: [u8; 3] = [0xF5, 0xFB, 0xFC];
/// How long the adapter listens for answers to a P1 request.
const P1_RESPONSE_WINDOW: Duration = Duration::from_millis(200);

impl Framing {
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

    /// Refuses `frame` unless it is a read of this framing addressed to one of `units`:
    /// the length of a frame, a length marker that agrees with the bytes after it,
    /// padding and nothing else behind those, a unit address on the list, and a service
    /// with parameters on the read list.
    pub(crate) fn admits_read(self, frame: &[u8], units: &[u8]) -> Result<()> {
        match self {
            Framing::VolvoP1 => p1_admits_read(frame, units),
        }
    }
}

fn p1_admits_read(frame: &[u8], units: &[u8]) -> Result<()> {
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
    let (unit, service, parameters) = (frame[1], frame[2], &frame[3..1 + counted]);
    if !units.contains(&unit) {
        return refused(format!(
            "the unit address {unit:02X} is not one the sanction names"
        ));
    }
    let reads = match service {
        P1_READ_BY_IDENTIFIER => {
            parameters.len() == 3 && parameters[2] == P1_READ_BY_IDENTIFIER_ENDING
        }
        P1_READ_TROUBLE_CODES => parameters == [P1_LIST_TROUBLE_CODES],
        P1_READ_DATA_BLOCK => parameters.len() == 1 && P1_READABLE_BLOCKS.contains(&parameters[0]),
        _ => false,
    };
    if !reads {
        return refused(format!(
            "service {service:02X} with these parameters is not on the read list of the \
             framing"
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

    fn admitted(frame: &[u8]) -> bool {
        match Framing::VolvoP1.admits_read(frame, &[UNIT]) {
            Ok(()) => true,
            Err(Error::RequestRefused(_)) => false,
            Err(other) => panic!("{other:?}"),
        }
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
        matches!(
            (service, parameters),
            (0xA6, [_, _, 0x01]) | (0xAE, [0x1B]) | (0xB9, [0xF5 | 0xFB | 0xFC])
        )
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
                for second in [0x00, 0x01, 0x1B, 0x7E, 0xFB, 0xFF] {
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
        // One list of trouble codes, three blocks, and every identifier, each counted as
        // often as the loops above reach it.
        assert_eq!(admitted_frames, 1 + 3 + 256 * 6 + 65_536 + 1);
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
                for fill in [0x00, 0x01, 0x11, 0x1B, 0xFB, 0xFF] {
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
        }
    }

    #[test]
    fn every_block_but_the_three_named_is_refused() {
        let readable: Vec<u8> = (0..=0xFFu8)
            .filter(|block| admitted(&frame(UNIT, 0xB9, &[*block])))
            .collect();
        assert_eq!(readable, [0xF5, 0xFB, 0xFC]);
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
                Framing::VolvoP1.admits_read(&read, &[0x50, 0x7A]).is_ok(),
                [0x50, 0x7A].contains(&unit),
                "{unit:02X}"
            );
            assert!(Framing::VolvoP1.admits_read(&read, &[]).is_err());
        }
    }

    #[test]
    fn a_refusal_says_what_was_wrong() {
        let why = |frame: &[u8]| match Framing::VolvoP1.admits_read(frame, &[UNIT]) {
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
}
