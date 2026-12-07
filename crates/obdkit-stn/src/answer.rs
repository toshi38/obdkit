//! Answers of a framing: one message out of the frames of one response window.
//!
//! [`RawSession::exchange`](crate::RawSession::exchange) returns the frames heard in the
//! response window of one frame, as they were printed. A framing says how the frames of
//! an answer belong together: which frame starts a message, which continue it, which
//! ends it, and how many of a frame's bytes count. [`Framing::join_answer`] applies
//! those rules and returns the message, or says why the frames are not one whole
//! message. It never returns a part of one.
//!
//! Nothing here reaches an adapter. Joining reads frames that were received and sends
//! nothing: the public descriptions have a control unit send every frame of an answer
//! behind one request, with nothing from the tester in between.

use crate::adapter::CanId;
use crate::framing::{Framing, FramingRead};
use crate::raw::RawFrame;
use std::fmt;

/// The two highest bits of byte 0 of a P1 frame say what the frame is in a message.
const P1_KIND_BITS: u8 = 0xC0;
/// P1: a message of one frame.
const P1_KIND_SINGLE: u8 = 0xC0;
/// P1: the first frame of a message of several.
const P1_KIND_FIRST: u8 = 0x80;
/// P1: a frame between the first and the last.
const P1_KIND_CONSECUTIVE: u8 = 0x00;
/// P1: the last frame of a message of several.
const P1_KIND_LAST: u8 = 0x40;
/// The three lowest bits of byte 0 of a P1 frame: how many bytes count after byte 0 in a
/// single and a last frame, and the counter in a consecutive frame.
const P1_COUNT_BITS: u8 = 0x07;
/// The counter of the consecutive frame that follows a first frame. It goes up by one
/// with each frame and starts again at zero after seven.
const P1_FIRST_COUNTER: u8 = 1;
/// How long a first and a consecutive frame of the P1 framing are: every byte counts.
const P1_FULL_FRAME: usize = 8;
/// The fewest bytes a message of one frame holds after byte 0: the unit address and the
/// service of the answer.
const P1_FEWEST_IN_A_SINGLE_FRAME: usize = 2;

/// One message of a framing, put together from the frames of one response window by
/// [`Framing::join_answer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramingMessage {
    unit: u8,
    data: Vec<u8>,
}

impl FramingMessage {
    /// The address of the unit the message names as its sender.
    pub fn unit(&self) -> u8 {
        self.unit
    }

    /// The bytes of the message after the unit address. The first is the service byte
    /// of the answer: the service that was asked plus `40` in a positive answer.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// Why the frames of a response window are not one whole message of a framing.
///
/// Frames are counted from 1 in the order they were heard. A value of this type holds
/// counts, places and the first byte of a frame, and never the data of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JoinError {
    /// No frame was heard.
    NoFrames,
    /// A frame came from another identifier than the one the answer is expected from.
    OtherIdentifier { frame: usize },
    /// A frame is shorter than its place in a message needs it to be, or has no byte
    /// at all.
    FrameLength {
        frame: usize,
        bytes: usize,
        needs: usize,
    },
    /// A first byte that counts what a frame of its kind cannot hold: no unit address
    /// and service in a message of one frame, or no byte in a last frame.
    Count { frame: usize, marker: u8 },
    /// The frames do not begin with the start of a message.
    NoStart { marker: u8 },
    /// A frame starts a message while the one before it has not ended.
    StartInside { frame: usize },
    /// A consecutive frame does not carry the counter that is next: a frame is missing,
    /// repeated or out of order.
    OutOfSequence {
        frame: usize,
        expected: u8,
        found: u8,
    },
    /// Frames follow the end of the message.
    AfterTheEnd { frame: usize, frames: usize },
    /// A message was started and its last frame is not among the frames.
    Incomplete { frames: usize },
    /// The message names another unit as its sender than the one that was asked.
    OtherUnit { asked: u8, named: u8 },
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JoinError::NoFrames => f.write_str("no frame was heard"),
            JoinError::OtherIdentifier { frame } => write!(
                f,
                "frame {frame} came from another identifier than the one the answer is \
                 expected from"
            ),
            JoinError::FrameLength {
                frame,
                bytes,
                needs,
            } => write!(
                f,
                "frame {frame} has {bytes} bytes where its place in the message needs {needs}"
            ),
            JoinError::Count { frame, marker } => write!(
                f,
                "frame {frame} starts with {marker:02X}, which counts fewer bytes than a \
                 frame of its kind holds"
            ),
            JoinError::NoStart { marker } => write!(
                f,
                "the first frame starts with {marker:02X}, which does not start a message: \
                 the start of the answer is missing"
            ),
            JoinError::StartInside { frame } => write!(
                f,
                "frame {frame} starts a message while the one before it has not ended: two \
                 messages are mixed, or the end of the first is missing"
            ),
            JoinError::OutOfSequence {
                frame,
                expected,
                found,
            } => write!(
                f,
                "frame {frame} carries the counter {found} where {expected} is next: a frame \
                 is missing, repeated or out of order"
            ),
            JoinError::AfterTheEnd { frame, frames } => write!(
                f,
                "the message ends with frame {frame}, and {frames} frames were heard"
            ),
            JoinError::Incomplete { frames } => write!(
                f,
                "the message was started and not ended within the {frames} frames heard"
            ),
            JoinError::OtherUnit { asked, named } => write!(
                f,
                "the message names unit {named:02X} as its sender, and unit {asked:02X} was \
                 asked"
            ),
        }
    }
}

impl std::error::Error for JoinError {}

/// Whether a frame starts the answer of a unit to a read, in a framing's form
/// ([`Framing::answer_start`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerStart {
    /// The frame starts a message, and the bytes of it that count carry the unit
    /// address, the service plus `40` and what the read named.
    Starts,
    /// The frame does not start a message: its first byte makes it a frame that
    /// continues or ends one, or it has no byte at all.
    NotAStart,
    /// The frame starts a message and is too short to carry what the form asks for,
    /// or its first byte counts fewer bytes than that.
    TooShort,
    /// The frame starts a message, and the bytes that count are not the ones the form
    /// asks for.
    OtherBytes,
}

impl Framing {
    /// Whether `frame`, the first frame heard in a response window, starts the answer
    /// of the unit at `unit` to `read` in this framing's form.
    ///
    /// It does only if all of this holds:
    ///
    /// - its first byte makes it a message of one frame or the first frame of several,
    ///   by the rule [`Framing::join_answer`] joins by;
    /// - a first frame of several has all eight bytes;
    /// - a message of one frame has every byte its first byte counts;
    /// - the bytes [`Framing::positive_answer_start`] gives (the unit address, the
    ///   service plus `40`, and the block, identifier or sub-function that was asked
    ///   for) stand
    ///   behind the first byte, and in a message of one frame every one of them is
    ///   among the bytes the first byte counts. A byte in the padding is not looked
    ///   at.
    ///
    /// This reads `frame` and sends nothing.
    pub fn answer_start(self, unit: u8, read: FramingRead, frame: &[u8]) -> AnswerStart {
        let expected = self.positive_answer_start(unit, read);
        match self {
            Framing::VolvoP1 => p1_answer_start(&expected, frame),
        }
    }

    /// Puts the frames heard in one response window together into the one message
    /// they are, under this framing's rules: the answer of the unit at `unit`, from
    /// the identifier `from`.
    ///
    /// For the Volvo P1 framing, from public descriptions (`docs/raw-can.md`, section
    /// 5, has the sources): the two highest bits of byte 0 say what a frame is, and
    /// the three lowest carry a count or a counter.
    ///
    /// | Byte 0, two highest bits | The frame | Three lowest bits | What counts |
    /// | ------------------------ | --------- | ----------------- | ----------- |
    /// | `11` | a message of one frame | how many bytes count after byte 0 | the unit address, then that many bytes less one |
    /// | `10` | the first of several | not looked at | the unit address, then six bytes |
    /// | `00` | a consecutive frame | a counter: 1 after the first frame, up by one each frame, 0 after 7 | seven bytes |
    /// | `01` | the last frame | how many bytes count after byte 0 | that many bytes |
    ///
    /// Bits 3 to 5 of byte 0 are not looked at: the descriptions do not agree on
    /// them. Bytes of a frame behind the ones that count are not looked at either.
    ///
    /// Everything else is refused, and nothing is returned for it: no frame, a frame
    /// from another identifier than `from`, frames that do not begin with a message of
    /// one frame or a first frame, a consecutive frame whose counter is not the next
    /// one (a frame missing, repeated or out of order), a second start before the end,
    /// a first or consecutive frame of fewer than eight bytes, a single or last frame
    /// shorter than its count, a count that cannot be, frames behind the end, a first
    /// frame with no last frame (an answer cut off by the response window among it),
    /// and a message that names another unit than `unit`.
    ///
    /// What these rules cannot see: a last frame carries a count and no counter, the
    /// counter has eight values, and the framing has no length of the whole message.
    /// So frames lost directly before the last frame, and eight consecutive frames
    /// lost in a row, leave frames that fit the rules, and the message is returned
    /// shorter than it was sent. Two consecutive frames with the same counter that
    /// changed places are returned in the order they were heard. A caller that knows
    /// the layout of an answer has to hold the message against it.
    ///
    /// This reads `frames` and sends nothing.
    pub fn join_answer(
        self,
        unit: u8,
        from: CanId,
        frames: &[RawFrame],
    ) -> Result<FramingMessage, JoinError> {
        match self {
            Framing::VolvoP1 => p1_join(unit, from, frames),
        }
    }
}

fn p1_answer_start(expected: &[u8], frame: &[u8]) -> AnswerStart {
    let Some(&marker) = frame.first() else {
        return AnswerStart::NotAStart;
    };
    // How many bytes behind byte 0 belong to the message.
    let counted = match marker & P1_KIND_BITS {
        P1_KIND_SINGLE => {
            let counted = usize::from(marker & P1_COUNT_BITS);
            if frame.len() < 1 + counted {
                return AnswerStart::TooShort;
            }
            counted
        }
        P1_KIND_FIRST if frame.len() < P1_FULL_FRAME => return AnswerStart::TooShort,
        P1_KIND_FIRST => P1_FULL_FRAME - 1,
        _ => return AnswerStart::NotAStart,
    };
    if counted < expected.len() {
        return AnswerStart::TooShort;
    }
    if frame[1..1 + expected.len()] == *expected {
        AnswerStart::Starts
    } else {
        AnswerStart::OtherBytes
    }
}

fn p1_join(unit: u8, from: CanId, frames: &[RawFrame]) -> Result<FramingMessage, JoinError> {
    if frames.is_empty() {
        return Err(JoinError::NoFrames);
    }
    if let Some(at) = frames.iter().position(|frame| frame.id != from) {
        return Err(JoinError::OtherIdentifier { frame: at + 1 });
    }
    // The message so far: who it names as its sender, its bytes, and the counter the
    // next consecutive frame must carry.
    let mut open: Option<(u8, Vec<u8>, u8)> = None;
    let mut whole: Option<(usize, u8, Vec<u8>)> = None;
    for (at, frame) in frames.iter().enumerate() {
        let number = at + 1;
        if let Some((ended, _, _)) = &whole {
            return Err(JoinError::AfterTheEnd {
                frame: *ended,
                frames: frames.len(),
            });
        }
        let data = &frame.data[..];
        let Some(&marker) = data.first() else {
            return Err(JoinError::FrameLength {
                frame: number,
                bytes: 0,
                needs: 1,
            });
        };
        let needs = |needs: usize| {
            if data.len() < needs {
                Err(JoinError::FrameLength {
                    frame: number,
                    bytes: data.len(),
                    needs,
                })
            } else {
                Ok(())
            }
        };
        let counted = usize::from(marker & P1_COUNT_BITS);
        let starts = matches!(marker & P1_KIND_BITS, P1_KIND_SINGLE | P1_KIND_FIRST);
        if starts && open.is_some() {
            return Err(JoinError::StartInside { frame: number });
        }
        if !starts && open.is_none() {
            // Only the first frame can stand here: a later one follows an end, which
            // was refused above, or a start.
            return Err(JoinError::NoStart { marker });
        }
        match marker & P1_KIND_BITS {
            P1_KIND_SINGLE => {
                if counted < P1_FEWEST_IN_A_SINGLE_FRAME {
                    return Err(JoinError::Count {
                        frame: number,
                        marker,
                    });
                }
                needs(1 + counted)?;
                whole = Some((number, data[1], data[2..1 + counted].to_vec()));
            }
            P1_KIND_FIRST => {
                needs(P1_FULL_FRAME)?;
                open = Some((data[1], data[2..P1_FULL_FRAME].to_vec(), P1_FIRST_COUNTER));
            }
            P1_KIND_CONSECUTIVE => {
                let (_, bytes, expected) = open.as_mut().expect("a message is open");
                let found = marker & P1_COUNT_BITS;
                if found != *expected {
                    return Err(JoinError::OutOfSequence {
                        frame: number,
                        expected: *expected,
                        found,
                    });
                }
                needs(P1_FULL_FRAME)?;
                bytes.extend_from_slice(&data[1..P1_FULL_FRAME]);
                *expected = (*expected + 1) & P1_COUNT_BITS;
            }
            P1_KIND_LAST => {
                if counted == 0 {
                    return Err(JoinError::Count {
                        frame: number,
                        marker,
                    });
                }
                needs(1 + counted)?;
                let (named, mut bytes, _) = open.take().expect("a message is open");
                bytes.extend_from_slice(&data[1..1 + counted]);
                whole = Some((number, named, bytes));
            }
            _ => unreachable!("two bits have four values"),
        }
    }
    let Some((_, named, data)) = whole else {
        return Err(JoinError::Incomplete {
            frames: frames.len(),
        });
    };
    if named != unit {
        return Err(JoinError::OtherUnit { asked: unit, named });
    }
    Ok(FramingMessage { unit: named, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const UNIT: u8 = 0x50;
    const P1: Framing = Framing::VolvoP1;

    fn answer_id() -> CanId {
        CanId::extended(0x0120_0021).unwrap()
    }

    fn other_id() -> CanId {
        CanId::extended(0x0120_0005).unwrap()
    }

    fn heard(id: CanId, data: &[u8]) -> RawFrame {
        RawFrame {
            id,
            data: data.to_vec(),
            at: Duration::from_millis(30),
        }
    }

    fn window(frames: &[Vec<u8>]) -> Vec<RawFrame> {
        frames.iter().map(|data| heard(answer_id(), data)).collect()
    }

    fn join(frames: &[Vec<u8>]) -> Result<FramingMessage, JoinError> {
        P1.join_answer(UNIT, answer_id(), &window(frames))
    }

    /// The frames of a message from `unit`, cut as the public description cuts one:
    /// the unit address and the message in chunks of seven bytes, each behind a format
    /// byte. One chunk: `C8` plus its length. Several: `8F` for the first, `08` plus
    /// the frame number less one, modulo eight, for those between, `48` plus its length
    /// for the last. Every frame is filled up to eight bytes with `fill`.
    fn cut(unit: u8, message: &[u8], fill: u8) -> Vec<Vec<u8>> {
        let mut bytes = vec![unit];
        bytes.extend_from_slice(message);
        let chunks: Vec<&[u8]> = bytes.chunks(7).collect();
        let last = chunks.len();
        chunks
            .iter()
            .enumerate()
            .map(|(index, chunk)| {
                let number = index + 1;
                let format = if last == 1 {
                    0xC8 + chunk.len() as u8
                } else if number == 1 {
                    0x8F
                } else if number == last {
                    0x48 + chunk.len() as u8
                } else {
                    0x08 + (index % 8) as u8
                };
                let mut frame = vec![format];
                frame.extend_from_slice(chunk);
                frame.resize(8, fill);
                frame
            })
            .collect()
    }

    /// A message of `length` bytes whose bytes say where they stand.
    fn message(length: usize) -> Vec<u8> {
        let mut message = vec![0xF9, 0xFB];
        message.extend((2..length).map(|at| (at * 7 + 3) as u8));
        message.truncate(length);
        message
    }

    #[test]
    fn a_frame_starts_an_answer_only_as_a_start_whose_counted_bytes_carry_the_form() {
        let block = FramingRead::Block(0xFC);
        let codes = FramingRead::TroubleCodes;
        let value = FramingRead::Identifier(0x007E);
        let start = |read: FramingRead, frame: &[u8]| P1.answer_start(UNIT, read, frame);
        // A message of one frame and a first frame of several, as the captures show
        // them.
        assert_eq!(
            start(block, &[0x8F, 0x50, 0xF9, 0xFC, 1, 2, 3, 4]),
            AnswerStart::Starts
        );
        assert_eq!(
            start(block, &[0xCB, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]),
            AnswerStart::Starts
        );
        assert_eq!(
            start(codes, &[0xCB, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]),
            AnswerStart::Starts
        );
        assert_eq!(
            start(value, &[0xCE, 0x50, 0xE6, 0x00, 0x7E, 0x03, 0xF2, 0x00]),
            AnswerStart::Starts
        );
        // A single frame whose count leaves the block number in the padding.
        assert_eq!(
            start(block, &[0xCA, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]),
            AnswerStart::TooShort
        );
        // Counts of one and of none.
        assert_eq!(
            start(block, &[0xC9, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]),
            AnswerStart::TooShort
        );
        assert_eq!(
            start(block, &[0xD8, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]),
            AnswerStart::TooShort
        );
        // A lone consecutive frame and a lone last frame with the form's bytes in them.
        assert_eq!(
            start(block, &[0x09, 0x50, 0xF9, 0xFC, 1, 2, 3, 4]),
            AnswerStart::NotAStart
        );
        assert_eq!(
            start(block, &[0x4B, 0x50, 0xF9, 0xFC, 0, 0, 0, 0]),
            AnswerStart::NotAStart
        );
        assert_eq!(
            start(codes, &[0x00, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]),
            AnswerStart::NotAStart
        );
        // A first frame of four bytes.
        assert_eq!(
            start(block, &[0x8F, 0x50, 0xF9, 0xFC]),
            AnswerStart::TooShort
        );
        // A single frame cut off before the bytes it counts, and one that holds the
        // form's bytes and fewer bytes than it counts.
        assert_eq!(start(block, &[0xCB, 0x50, 0xF9]), AnswerStart::TooShort);
        assert_eq!(
            start(block, &[0xCF, 0x50, 0xF9, 0xFC]),
            AnswerStart::TooShort
        );
        assert_eq!(
            start(block, &[0xCF, 0x50, 0xF9, 0xFC, 1, 2, 3]),
            AnswerStart::TooShort
        );
        assert_eq!(
            start(block, &[0xCF, 0x50, 0xF9, 0xFC, 1, 2, 3, 4]),
            AnswerStart::Starts
        );
        // A read of trouble codes whose answer does not carry the sub-function that
        // was asked among its counted bytes.
        for frame in [
            [0xCA, 0x50, 0xEE, 0x1B, 0, 0, 0, 0],
            [0xCA, 0x50, 0xEE, 0x00, 0, 0, 0, 0],
        ] {
            assert_eq!(start(codes, &frame), AnswerStart::TooShort, "{frame:02X?}");
        }
        for frame in [
            [0xCB, 0x50, 0xEE, 0x31, 0, 0, 0, 0],
            [0x8F, 0x50, 0xEE, 0x31, 1, 2, 3, 4],
            [0xCB, 0x50, 0xEE, 0x11, 0, 0, 0, 0],
        ] {
            assert_eq!(
                start(codes, &frame),
                AnswerStart::OtherBytes,
                "{frame:02X?}"
            );
        }
        assert_eq!(
            start(codes, &[0x8F, 0x50, 0xEE, 0x1B, 1, 2, 3, 4]),
            AnswerStart::Starts
        );
        assert_eq!(start(block, &[]), AnswerStart::NotAStart);
        // Other bytes: another unit, a negative answer, another block.
        for frame in [
            [0xCB, 0x51, 0xF9, 0xFC, 0, 0, 0, 0],
            [0xCC, 0x50, 0x7F, 0xB9, 0x12, 0, 0, 0],
            [0xCB, 0x50, 0xF9, 0xFB, 0, 0, 0, 0],
            [0x8F, 0x50, 0xF9, 0xFB, 1, 2, 3, 4],
        ] {
            assert_eq!(
                start(block, &frame),
                AnswerStart::OtherBytes,
                "{frame:02X?}"
            );
        }
        // Every first byte and every length of a frame that carries the form's bytes:
        // it starts the answer exactly when the rule written out here says so.
        for marker in 0..=u8::MAX {
            for length in 0..=8usize {
                let mut frame = vec![marker, 0x50, 0xF9, 0xFC, 1, 2, 3, 4];
                frame.truncate(length);
                let counted = usize::from(marker & 0x07);
                let expected = match marker & 0xC0 {
                    _ if length == 0 => AnswerStart::NotAStart,
                    0xC0 if counted >= 3 && length > counted => AnswerStart::Starts,
                    0xC0 => AnswerStart::TooShort,
                    0x80 if length == 8 => AnswerStart::Starts,
                    0x80 => AnswerStart::TooShort,
                    _ => AnswerStart::NotAStart,
                };
                assert_eq!(
                    start(block, &frame),
                    expected,
                    "{marker:02X}, {length} bytes"
                );
                // What starts an answer is never refused by joining for having no
                // start, and what does not start one is never joined.
                let joined = join(&[frame.clone()]);
                // A message of one frame that starts an answer is a whole message.
                if expected == AnswerStart::Starts {
                    assert!(
                        !matches!(joined, Err(JoinError::NoStart { .. })),
                        "{marker:02X}, {length} bytes"
                    );
                    assert_eq!(
                        joined.is_ok(),
                        marker & 0xC0 == 0xC0,
                        "{marker:02X}, {length} bytes"
                    );
                }
                if expected == AnswerStart::NotAStart {
                    assert!(joined.is_err(), "{marker:02X}, {length} bytes");
                }
            }
        }
    }

    #[test]
    fn the_frames_in_the_public_captures_are_joined_into_their_message() {
        // An answer of three frames to a block read, with the markers the public
        // captures show: 8F, 09, then 48 plus the count.
        let joined = join(&[
            vec![0x8F, 0x50, 0xF9, 0xF0, 0x01, 0x02, 0x03, 0x04],
            vec![0x09, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B],
            vec![0x4C, 0x0C, 0x0D, 0x0E, 0x0F, 0x00, 0x00, 0x00],
        ])
        .unwrap();
        assert_eq!(joined.unit(), 0x50);
        assert_eq!(
            joined.data(),
            [
                0xF9, 0xF0, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
                0x0D, 0x0E, 0x0F
            ]
        );
        // An answer of one frame: the count takes in the unit address.
        let joined = join(&[vec![0xCB, 0x50, 0xEE, 0x1B, 0, 0, 0, 0]]).unwrap();
        assert_eq!((joined.unit(), joined.data()), (0x50, &[0xEE, 0x1B][..]));
        let joined = join(&[vec![0xCE, 0x50, 0xE6, 0x00, 0x7E, 0x03, 0xF2, 0x00]]).unwrap();
        assert_eq!(joined.data(), [0xE6, 0x00, 0x7E, 0x03, 0xF2]);
        // A negative answer is a message like any other.
        let joined = join(&[vec![0xCC, 0x50, 0x7F, 0xB9, 0x12, 0, 0, 0]]).unwrap();
        assert_eq!(joined.data(), [0x7F, 0xB9, 0x12]);
    }

    #[test]
    fn a_message_of_every_length_comes_back_from_its_frames_whatever_the_padding() {
        // One byte to the length whose counter has gone round three times.
        for length in 1..=200 {
            let sent = message(length);
            for fill in [0x00, 0xFF, 0x55] {
                let frames = cut(UNIT, &sent, fill);
                let joined = join(&frames).unwrap_or_else(|error| panic!("{length}: {error}"));
                assert_eq!(joined.unit(), UNIT, "{length}");
                assert_eq!(joined.data(), sent, "{length}");
            }
        }
        // Every unit address.
        for unit in 0..=u8::MAX {
            let frames = cut(unit, &message(20), 0x00);
            let joined = P1.join_answer(unit, answer_id(), &window(&frames)).unwrap();
            assert_eq!((joined.unit(), joined.data()), (unit, &message(20)[..]));
        }
    }

    #[test]
    fn only_the_two_highest_and_the_three_lowest_bits_of_byte_0_are_looked_at() {
        // The values one public description gives for some answers: a first frame
        // 9x and consecutive frames 1x, with the same counter.
        let sent = message(30);
        let mut frames = cut(UNIT, &sent, 0x00);
        for frame in &mut frames {
            frame[0] ^= 0x18;
        }
        assert_eq!(frames[0][0], 0x97);
        assert_eq!(frames[1][0], 0x11);
        assert_eq!(join(&frames).unwrap().data(), sent);
        // Every value of bits 3 to 5, on every frame.
        for bits in 0..8u8 {
            let mut frames = cut(UNIT, &sent, 0x00);
            for frame in &mut frames {
                frame[0] = frame[0] & 0xC7 | bits << 3;
            }
            assert_eq!(join(&frames).unwrap().data(), sent, "{bits}");
        }
        // The three lowest bits of a first frame carry nothing that is used.
        for bits in 0..8u8 {
            let mut frames = cut(UNIT, &sent, 0x00);
            frames[0][0] = 0x88 | bits;
            assert_eq!(join(&frames).unwrap().data(), sent, "{bits}");
        }
    }

    #[test]
    fn every_first_byte_of_a_lone_frame_is_a_message_only_when_it_is_a_single_frame() {
        for marker in 0..=u8::MAX {
            let frame = vec![marker, UNIT, 0xF9, 0xFB, 0x01, 0x02, 0x03, 0x04];
            let counted = usize::from(marker & 0x07);
            let expected = match marker & 0xC0 {
                0xC0 if counted >= 2 => Ok(frame[2..1 + counted].to_vec()),
                0xC0 => Err(JoinError::Count { frame: 1, marker }),
                0x80 => Err(JoinError::Incomplete { frames: 1 }),
                _ => Err(JoinError::NoStart { marker }),
            };
            assert_eq!(
                join(&[frame]).map(|message| message.data().to_vec()),
                expected,
                "{marker:02X}"
            );
        }
    }

    #[test]
    fn a_missing_a_repeated_and_a_misplaced_frame_are_refused() {
        // Long enough for the counter to go round twice.
        let sent = message(140);
        let frames = cut(UNIT, &sent, 0x00);
        let last = frames.len() - 1;
        assert_eq!(last, 20);
        // Without its first frame the answer has no start.
        assert_eq!(join(&frames[1..]), Err(JoinError::NoStart { marker: 0x09 }));
        // Without its last frame it has no end.
        assert_eq!(
            join(&frames[..last]),
            Err(JoinError::Incomplete { frames: last })
        );
        // A consecutive frame that is missing shows at the next consecutive frame.
        for missing in 1..last - 1 {
            let mut fewer = frames.clone();
            fewer.remove(missing);
            assert_eq!(
                join(&fewer),
                Err(JoinError::OutOfSequence {
                    frame: missing + 1,
                    expected: (missing % 8) as u8,
                    found: ((missing + 1) % 8) as u8,
                }),
                "{missing}"
            );
        }
        // Any frame twice.
        for repeated in 0..=last {
            let mut more = frames.clone();
            more.insert(repeated, frames[repeated].clone());
            let error = join(&more).unwrap_err();
            let expected = match repeated {
                0 => JoinError::StartInside { frame: 2 },
                at if at == last => JoinError::AfterTheEnd {
                    frame: last + 1,
                    frames: last + 2,
                },
                at => JoinError::OutOfSequence {
                    frame: at + 2,
                    expected: ((at + 1) % 8) as u8,
                    found: (at % 8) as u8,
                },
            };
            assert_eq!(error, expected, "{repeated}");
        }
        // Any two neighbours the other way round.
        for at in 0..last {
            let mut swapped = frames.clone();
            swapped.swap(at, at + 1);
            assert!(join(&swapped).is_err(), "{at}");
        }
        // Any two frames the other way round, and the frames in reverse. Two
        // consecutive frames that carry the same counter are the one exchange the
        // rules cannot see.
        for one in 0..=last {
            for other in one + 1..=last {
                let mut swapped = frames.clone();
                swapped.swap(one, other);
                let same_counter = one > 0 && other < last && (other - one) % 8 == 0;
                assert_eq!(join(&swapped).is_err(), !same_counter, "{one} and {other}");
            }
        }
        let mut reversed = frames.clone();
        reversed.reverse();
        assert!(join(&reversed).is_err());
    }

    #[test]
    fn what_the_rules_cannot_see_is_held_to_what_the_documentation_says() {
        // The documentation of `join_answer` says so. This holds it to its word, so
        // that a change which starts to see these shows here.
        let sent = message(140);
        let frames = cut(UNIT, &sent, 0x00);
        let last = frames.len() - 1;
        // The consecutive frame directly before the last frame.
        let mut fewer = frames.clone();
        fewer.remove(last - 1);
        let short = join(&fewer).unwrap();
        assert_eq!(short.data().len(), sent.len() - 7);
        // Every consecutive frame.
        let lone = [frames[0].clone(), frames[last].clone()];
        assert_eq!(join(&lone).unwrap().data().len(), 6 + 1);
        // Eight consecutive frames in a row.
        let mut fewer = frames.clone();
        fewer.drain(3..11);
        assert_eq!(join(&fewer).unwrap().data().len(), sent.len() - 56);
        // Two consecutive frames with the same counter that changed places.
        let mut swapped = frames.clone();
        swapped.swap(2, 10);
        let joined = join(&swapped).unwrap();
        assert_eq!(joined.data().len(), sent.len());
        assert_ne!(joined.data(), sent);
        // Seven or nine in a row are seen.
        for lost in [7, 9] {
            let mut fewer = frames.clone();
            fewer.drain(3..3 + lost);
            assert!(
                matches!(join(&fewer), Err(JoinError::OutOfSequence { frame: 4, .. })),
                "{lost}"
            );
        }
    }

    #[test]
    fn a_frame_that_is_too_short_for_its_place_is_refused() {
        let frames = cut(UNIT, &message(30), 0x00);
        // A first and a consecutive frame count every byte.
        for (at, frame) in frames.iter().enumerate().take(frames.len() - 1) {
            for length in 1..8 {
                let mut shorter = frames.clone();
                shorter[at] = frame[..length].to_vec();
                assert_eq!(
                    join(&shorter),
                    Err(JoinError::FrameLength {
                        frame: at + 1,
                        bytes: length,
                        needs: 8,
                    }),
                    "frame {at} of {length} bytes"
                );
            }
        }
        // A last frame holds at least what it counts, and may come without padding.
        let last = frames.len() - 1;
        let counted = usize::from(frames[last][0] & 0x07);
        for length in 1..=8 {
            let mut shorter = frames.clone();
            shorter[last].truncate(length);
            assert_eq!(
                join(&shorter).is_ok(),
                length > counted,
                "a last frame of {length} bytes that counts {counted}"
            );
        }
        // So does a message of one frame.
        for counted in 2..=7usize {
            for length in 1..=8 {
                let mut frame = vec![0xC8 + counted as u8, UNIT, 0xEE, 0x1B, 1, 2, 3, 4];
                frame.truncate(length);
                let joined = join(&[frame]);
                if length > counted {
                    assert_eq!(joined.unwrap().data().len(), counted - 1);
                } else {
                    assert_eq!(
                        joined,
                        Err(JoinError::FrameLength {
                            frame: 1,
                            bytes: length,
                            needs: counted + 1,
                        })
                    );
                }
            }
        }
        // A frame with no byte has no first byte to read.
        let mut empty = frames.clone();
        empty[1] = Vec::new();
        assert_eq!(
            join(&empty),
            Err(JoinError::FrameLength {
                frame: 2,
                bytes: 0,
                needs: 1,
            })
        );
        assert_eq!(
            join(&[Vec::new()]),
            Err(JoinError::FrameLength {
                frame: 1,
                bytes: 0,
                needs: 1,
            })
        );
    }

    #[test]
    fn a_count_that_cannot_be_is_refused() {
        // A message of one frame needs the unit address and a service.
        for marker in [0xC0, 0xC1, 0xC8, 0xC9, 0xD8, 0xF1] {
            assert_eq!(
                join(&[vec![marker, UNIT, 0xEE, 0x1B, 0, 0, 0, 0]]),
                Err(JoinError::Count { frame: 1, marker }),
                "{marker:02X}"
            );
        }
        // A last frame that counts nothing.
        let mut frames = cut(UNIT, &message(30), 0x00);
        let last = frames.len() - 1;
        for marker in [0x40, 0x48, 0x58, 0x78] {
            frames[last][0] = marker;
            assert_eq!(
                join(&frames),
                Err(JoinError::Count {
                    frame: last + 1,
                    marker,
                }),
                "{marker:02X}"
            );
        }
    }

    #[test]
    fn frames_of_two_messages_and_of_two_senders_are_refused() {
        let one = cut(UNIT, &message(30), 0x00);
        let single = vec![0xCB, UNIT, 0xEE, 0x1B, 0, 0, 0, 0];
        // A whole message and then more, of every kind.
        for more in [
            single.clone(),
            one[0].clone(),
            one[1].clone(),
            one[4].clone(),
        ] {
            let mut frames = one.clone();
            frames.push(more);
            assert_eq!(
                join(&frames),
                Err(JoinError::AfterTheEnd {
                    frame: 5,
                    frames: 6
                })
            );
            assert_eq!(
                join(&[single.clone(), frames[5].clone()]),
                Err(JoinError::AfterTheEnd {
                    frame: 1,
                    frames: 2
                })
            );
        }
        // A start inside a message that has not ended.
        for at in 1..one.len() {
            for start in [single.clone(), one[0].clone()] {
                let mut frames = one.clone();
                frames.insert(at, start);
                assert_eq!(
                    join(&frames),
                    Err(JoinError::StartInside { frame: at + 1 }),
                    "{at}"
                );
            }
        }
        // Two messages of several frames, frame by frame in turn.
        let other = cut(0x51, &message(30), 0x00);
        let mixed: Vec<Vec<u8>> = one
            .iter()
            .zip(&other)
            .flat_map(|(a, b)| [a.clone(), b.clone()])
            .collect();
        assert_eq!(join(&mixed), Err(JoinError::StartInside { frame: 2 }));
        // A frame from another identifier, wherever it stands and whatever it holds.
        for at in 0..one.len() {
            let mut frames = window(&one);
            frames[at].id = other_id();
            assert_eq!(
                P1.join_answer(UNIT, answer_id(), &frames),
                Err(JoinError::OtherIdentifier { frame: at + 1 })
            );
            let mut frames = window(&one);
            frames.insert(at, heard(other_id(), &[]));
            assert_eq!(
                P1.join_answer(UNIT, answer_id(), &frames),
                Err(JoinError::OtherIdentifier { frame: at + 1 })
            );
        }
        // A whole message that names another unit than the one that was asked.
        for named in 0..=u8::MAX {
            for length in [2, 30] {
                let frames = cut(named, &message(length), 0x00);
                let joined = join(&frames);
                if named == UNIT {
                    assert!(joined.is_ok());
                } else {
                    assert_eq!(joined, Err(JoinError::OtherUnit { asked: UNIT, named }));
                }
            }
        }
    }

    #[test]
    fn no_frame_is_no_message() {
        assert_eq!(join(&[]), Err(JoinError::NoFrames));
    }

    #[test]
    fn an_error_says_what_was_wrong_and_quotes_no_data() {
        let frames = cut(
            UNIT,
            &[0xF9, 0xFB, 0xDE, 0xAD, 0xBE, 0xEF, 0xDE, 0xAD, 0xBE],
            0x00,
        );
        let mut errors = vec![
            join(&[]).unwrap_err(),
            join(&frames[1..]).unwrap_err(),
            join(&frames[..1]).unwrap_err(),
            join(&[frames[0].clone(), frames[0].clone()]).unwrap_err(),
            join(&[frames[0][..5].to_vec()]).unwrap_err(),
            join(&[frames[0].clone(), vec![0x0A; 8]]).unwrap_err(),
            join(&[vec![0xC9, UNIT, 0xDE, 0xAD, 0xBE, 0xEF, 0, 0]]).unwrap_err(),
            join(&[frames[0].clone(), frames[1].clone(), frames[1].clone()]).unwrap_err(),
            P1.join_answer(0x51, answer_id(), &window(&frames))
                .unwrap_err(),
        ];
        let mut elsewhere = window(&frames);
        elsewhere[1].id = other_id();
        errors.push(P1.join_answer(UNIT, answer_id(), &elsewhere).unwrap_err());
        let words: Vec<String> = errors.iter().map(|error| error.to_string()).collect();
        for (text, expected) in words.iter().zip([
            "no frame was heard",
            "does not start a message",
            "not ended within the 1 frames heard",
            "starts a message while the one before it has not ended",
            "has 5 bytes where its place in the message needs 8",
            "carries the counter 2 where 1 is next",
            "counts fewer bytes",
            "ends with frame 2, and 3 frames were heard",
            "names unit 50 as its sender, and unit 51 was asked",
            "frame 2 came from another identifier",
        ]) {
            assert!(text.contains(expected), "{text}");
        }
        for text in &words {
            for data in ["DE", "AD", "BE", "EF", "F9", "FB"] {
                assert!(!text.contains(data), "{text}");
            }
        }
    }
}
