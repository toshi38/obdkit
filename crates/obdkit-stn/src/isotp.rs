//! ISO 15765-2 reassembly.
//!
//! With headers on, the adapter prints each received CAN frame on its own line: the 11-bit
//! identifier as three hex digits, then the data bytes including the protocol control
//! information. The adapter itself answers a first frame with a flow control frame, so the
//! host only has to put the frames back together.

use crate::error::{Error, Result};

/// A CAN frame with an 11-bit identifier, as printed by the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanFrame {
    /// The identifier, 0 to 7FF.
    pub id: u32,
    /// The data bytes, 1 to 8.
    pub data: Vec<u8>,
}

impl CanFrame {
    /// Parses a reply line such as `7E8 06 41 00 BE 3F A8 13` or `7E8064100BE3FA813`.
    ///
    /// Spaces are optional. Anything that is not three identifier digits followed by one to
    /// eight whole data bytes is an error.
    pub fn parse_line(line: &str) -> Result<CanFrame> {
        let digits: Vec<u8> = line
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        let bad = |why: &str| Error::Reassembly(format!("`{}`: {why}", line.trim()));
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(bad("not a CAN frame"));
        }
        if digits.len() < 5 || digits.len() > 19 || digits.len() % 2 == 0 {
            return Err(bad(
                "not an 11-bit identifier followed by 1 to 8 data bytes",
            ));
        }
        let text = std::str::from_utf8(&digits).expect("hex digits are ASCII");
        let id = u32::from_str_radix(&text[..3], 16).expect("checked hex digits");
        if id > 0x7FF {
            return Err(bad("identifier above 7FF"));
        }
        let data = (3..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("checked hex digits"))
            .collect();
        Ok(CanFrame { id, data })
    }
}

/// A complete diagnostic message from one sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The identifier the message came from.
    pub id: u32,
    /// The payload, without protocol control information or padding.
    pub data: Vec<u8>,
}

struct Partial {
    id: u32,
    expected: usize,
    data: Vec<u8>,
    next_sequence: u8,
}

/// Puts frames back together into messages, in the order the messages complete.
///
/// Frames from different senders may be interleaved. Any frame that breaks the protocol, and
/// any message still incomplete at the end, is an error: a partial message is never returned.
pub fn reassemble(frames: &[CanFrame]) -> Result<Vec<Message>> {
    let mut messages = Vec::new();
    let mut partials: Vec<Partial> = Vec::new();

    for frame in frames {
        let sender = format!("{:03X}", frame.id);
        let bad = |why: String| Error::Reassembly(format!("from {sender}: {why}"));
        let Some(&pci) = frame.data.first() else {
            return Err(bad("frame without data".into()));
        };
        let open = partials.iter().position(|partial| partial.id == frame.id);

        match pci >> 4 {
            0x0 => {
                let length = usize::from(pci & 0x0F);
                if open.is_some() {
                    return Err(bad("single frame inside a multi-frame message".into()));
                }
                if length == 0 || length > 7 || length > frame.data.len() - 1 {
                    return Err(bad(format!(
                        "single frame declares {length} bytes but carries {}",
                        frame.data.len() - 1
                    )));
                }
                messages.push(Message {
                    id: frame.id,
                    data: frame.data[1..=length].to_vec(),
                });
            }
            0x1 => {
                if open.is_some() {
                    return Err(bad("first frame inside a multi-frame message".into()));
                }
                if frame.data.len() != 8 {
                    return Err(bad(format!(
                        "first frame with {} data bytes instead of 8",
                        frame.data.len()
                    )));
                }
                let expected = usize::from(pci & 0x0F) << 8 | usize::from(frame.data[1]);
                if expected < 8 {
                    return Err(bad(format!(
                        "first frame declares {expected} bytes, which fits a single frame"
                    )));
                }
                partials.push(Partial {
                    id: frame.id,
                    expected,
                    data: frame.data[2..].to_vec(),
                    next_sequence: 1,
                });
            }
            0x2 => {
                let Some(at) = open else {
                    return Err(bad("consecutive frame without a first frame".into()));
                };
                let partial = &mut partials[at];
                let sequence = pci & 0x0F;
                if sequence != partial.next_sequence {
                    return Err(bad(format!(
                        "consecutive frame numbered {sequence} where {} was expected",
                        partial.next_sequence
                    )));
                }
                let wanted = (partial.expected - partial.data.len()).min(7);
                let carried = frame.data.len() - 1;
                if carried < wanted {
                    return Err(bad(format!(
                        "consecutive frame carries {carried} bytes where {wanted} were expected"
                    )));
                }
                partial.data.extend_from_slice(&frame.data[1..=wanted]);
                partial.next_sequence = (sequence + 1) & 0x0F;
                if partial.data.len() == partial.expected {
                    let done = partials.remove(at);
                    messages.push(Message {
                        id: done.id,
                        data: done.data,
                    });
                }
            }
            // Flow control frames belong to a transmission, not to a received message.
            0x3 => {}
            other => return Err(bad(format!("unknown frame type {other:X}"))),
        }
    }

    if let Some(partial) = partials.first() {
        return Err(Error::Reassembly(format!(
            "from {:03X}: message incomplete, {} of {} bytes received",
            partial.id,
            partial.data.len(),
            partial.expected
        )));
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u32, data: &[u8]) -> CanFrame {
        CanFrame {
            id,
            data: data.to_vec(),
        }
    }

    /// A first frame and its consecutive frames for `payload`, padded with 0x55.
    fn multi(id: u32, payload: &[u8]) -> Vec<CanFrame> {
        let mut first = vec![0x10 | (payload.len() >> 8) as u8, payload.len() as u8];
        first.extend_from_slice(&payload[..6]);
        let mut frames = vec![frame(id, &first)];
        for (index, chunk) in payload[6..].chunks(7).enumerate() {
            let mut data = vec![0x20 | ((index + 1) & 0x0F) as u8];
            data.extend_from_slice(chunk);
            data.resize(8, 0x55);
            frames.push(frame(id, &data));
        }
        frames
    }

    fn error_text(frames: &[CanFrame]) -> String {
        match reassemble(frames) {
            Err(Error::Reassembly(text)) => text,
            other => panic!("expected a reassembly error, got {other:?}"),
        }
    }

    #[test]
    fn parses_lines_with_and_without_spaces() {
        let expected = frame(0x7E8, &[0x06, 0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13, 0x00]);
        assert_eq!(
            CanFrame::parse_line("7E8 06 41 00 BE 3F A8 13 00").unwrap(),
            expected
        );
        assert_eq!(
            CanFrame::parse_line("7E8064100BE3FA81300").unwrap(),
            expected
        );
        assert_eq!(
            CanFrame::parse_line(" 7e8 03 7f 22 31 ").unwrap(),
            frame(0x7E8, &[0x03, 0x7F, 0x22, 0x31])
        );
        assert_eq!(
            CanFrame::parse_line("7FF01").unwrap(),
            frame(0x7FF, &[0x01])
        );
        assert_eq!(
            CanFrame::parse_line("00001").unwrap(),
            frame(0x000, &[0x01])
        );
    }

    #[test]
    fn rejects_lines_that_are_not_11_bit_frames() {
        for bad in [
            "",
            "NO DATA",
            "7E8",
            "7E",
            "7E8 0",
            "800 01",
            "FFF 01 02",
            "7E8 01 02 03 04 05 06 07 08 09",
            "7E8 0G",
            "7E8 8 06 41 00 BE 3F A8 13 00",
            "18DAF110 06 41 00",
            "7E8 06 41 00 <RX ERROR",
        ] {
            assert!(
                matches!(CanFrame::parse_line(bad), Err(Error::Reassembly(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn single_frames_of_every_length() {
        for length in 1..=7usize {
            let payload: Vec<u8> = (1..=length as u8).collect();
            let mut data = vec![length as u8];
            data.extend_from_slice(&payload);
            // Unpadded and padded forms both decode to the declared length.
            assert_eq!(reassemble(&[frame(0x7E8, &data)]).unwrap()[0].data, payload);
            data.resize(8, 0xAA);
            let messages = reassemble(&[frame(0x7E8, &data)]).unwrap();
            assert_eq!(
                messages,
                [Message {
                    id: 0x7E8,
                    data: payload
                }]
            );
        }
    }

    #[test]
    fn multi_frame_messages_of_many_lengths() {
        for length in [8usize, 9, 13, 14, 20, 111, 255, 256, 300, 4095] {
            let payload: Vec<u8> = (0..length).map(|index| (index * 7 + 3) as u8).collect();
            let messages = reassemble(&multi(0x7E8, &payload)).unwrap();
            assert_eq!(messages.len(), 1, "length {length}");
            assert_eq!(messages[0].data, payload, "length {length}");
        }
    }

    #[test]
    fn interleaved_senders_complete_independently() {
        let long: Vec<u8> = (0..130u8).collect();
        let short: Vec<u8> = (100..120u8).collect();
        let (a, b) = (multi(0x7E8, &long), multi(0x7E9, &short));
        let mut frames = Vec::new();
        for index in 0..a.len().max(b.len()) {
            frames.extend(a.get(index).cloned());
            frames.extend(b.get(index).cloned());
        }
        frames.insert(3, frame(0x7EA, &[0x02, 0x41, 0x05]));
        let messages = reassemble(&frames).unwrap();
        let summary: Vec<(u32, usize)> = messages.iter().map(|m| (m.id, m.data.len())).collect();
        assert_eq!(summary, [(0x7EA, 2), (0x7E9, 20), (0x7E8, 130)]);
        assert_eq!(messages[2].data, long);
        assert_eq!(messages[1].data, short);
    }

    #[test]
    fn two_messages_from_one_sender_are_both_returned() {
        // A response-pending answer followed by the real one.
        let frames = [
            frame(0x7E8, &[0x03, 0x7F, 0x22, 0x78]),
            frame(0x7E8, &[0x04, 0x62, 0xF1, 0x90, 0x01]),
        ];
        let messages = reassemble(&frames).unwrap();
        assert_eq!(messages[0].data, [0x7F, 0x22, 0x78]);
        assert_eq!(messages[1].data, [0x62, 0xF1, 0x90, 0x01]);
    }

    #[test]
    fn flow_control_frames_are_ignored() {
        let messages =
            reassemble(&[frame(0x7E8, &[0x30, 0, 0]), frame(0x7E8, &[0x01, 0x7E])]).unwrap();
        assert_eq!(
            messages,
            [Message {
                id: 0x7E8,
                data: vec![0x7E]
            }]
        );
    }

    #[test]
    fn each_protocol_violation_is_reported_as_itself() {
        let first = frame(0x7E8, &[0x10, 0x14, 1, 2, 3, 4, 5, 6]);
        let complete_after = |extra: CanFrame| {
            // 13 bytes: the first frame, `extra`, then the consecutive frame that would finish it.
            vec![
                frame(0x7E8, &[0x10, 0x0D, 1, 2, 3, 4, 5, 6]),
                extra,
                frame(0x7E8, &[0x21, 7, 8, 9, 10, 11, 12, 13]),
            ]
        };
        let cases: Vec<(Vec<CanFrame>, &str)> = vec![
            (vec![frame(0x7E8, &[0x00, 1, 2])], "declares 0 bytes"),
            (
                vec![frame(0x7E8, &[0x05, 1, 2])],
                "declares 5 bytes but carries 2",
            ),
            (
                vec![frame(0x7E8, &[0x03, 1, 2])],
                "declares 3 bytes but carries 2",
            ),
            (
                vec![frame(0x7E8, &[0x08, 1, 2, 3, 4, 5, 6, 7, 8])],
                "declares 8 bytes but carries 8",
            ),
            (
                vec![frame(0x7E8, &[0x08, 1, 2, 3, 4, 5, 6, 7])],
                "declares 8 bytes",
            ),
            (
                vec![frame(0x7E8, &[0x21, 1, 2, 3, 4, 5, 6, 7])],
                "without a first frame",
            ),
            (vec![first.clone()], "incomplete, 6 of 20 bytes"),
            (
                vec![
                    frame(0x7E8, &[0x10, 0x0D, 1, 2, 3, 4, 5, 6]),
                    frame(0x7E8, &[0x22, 7, 8, 9, 10, 11, 12, 13]),
                ],
                "numbered 2 where 1 was expected",
            ),
            (
                vec![first.clone(), frame(0x7E8, &[0x21, 7, 8])],
                "carries 2 bytes where 7 were expected",
            ),
            (
                complete_after(frame(0x7E8, &[0x01, 0x7E])),
                "single frame inside",
            ),
            (
                complete_after(frame(0x7E8, &[0x10, 0x0D, 1, 2, 3, 4, 5, 6])),
                "first frame inside",
            ),
            (
                vec![frame(0x7E8, &[0x10, 0x07, 1, 2, 3, 4, 5, 6])],
                "declares 7 bytes, which fits a single frame",
            ),
            (
                vec![frame(0x7E8, &[0x10, 0x00, 1, 2, 3, 4, 5, 6])],
                "declares 0 bytes",
            ),
            (
                vec![frame(0x7E8, &[0x10, 0x14, 1, 2])],
                "first frame with 4 data bytes",
            ),
            (vec![frame(0x7E8, &[0x40, 1, 2])], "unknown frame type 4"),
            (
                vec![
                    first.clone(),
                    frame(0x7E9, &[0x21, 7, 8, 9, 10, 11, 12, 13]),
                ],
                "from 7E9: consecutive frame without",
            ),
            (vec![frame(0x7E8, &[])], "frame without data"),
        ];
        for (frames, expected) in cases {
            let text = error_text(&frames);
            assert!(
                text.contains(expected),
                "`{text}` should contain `{expected}`"
            );
        }
    }

    #[test]
    fn sequence_numbers_wrap_after_fifteen() {
        let payload: Vec<u8> = (0..=200u8).collect();
        let mut frames = multi(0x7E8, &payload);
        assert!(frames.len() > 17);
        assert_eq!(
            frames[16].data[0], 0x20,
            "frame 16 carries sequence 0 after the wrap"
        );
        assert_eq!(reassemble(&frames).unwrap()[0].data, payload);
        frames[16].data[0] = 0x21;
        assert!(error_text(&frames).contains("numbered 1 where 0 was expected"));
    }

    #[test]
    fn padding_after_the_last_byte_is_dropped() {
        let frames = [
            frame(0x7E8, &[0x10, 0x08, 1, 2, 3, 4, 5, 6]),
            frame(0x7E8, &[0x21, 7, 8, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA]),
        ];
        assert_eq!(
            reassemble(&frames).unwrap()[0].data,
            [1, 2, 3, 4, 5, 6, 7, 8]
        );
    }
}
