//! ISO 15765-2 reassembly.
//!
//! With headers and the length digit on, the adapter prints each received CAN frame on its
//! own line: the identifier (three hex digits for an 11-bit one, eight for a 29-bit one),
//! one digit giving the frame's data length code, then the data bytes including the
//! protocol control information. The adapter itself answers a first frame with a flow
//! control frame, so the host only has to put the frames back together.

use crate::error::{Error, Result};
use std::fmt;

/// How long CAN identifiers are: a property of the selected protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdBits {
    /// 11-bit identifiers, 0 to 7FF.
    Eleven,
    /// 29-bit identifiers, 0 to 1FFFFFFF.
    TwentyNine,
}

impl IdBits {
    /// `id` as the adapter writes an identifier of this length: three hex digits for 11
    /// bits, eight for 29.
    pub fn format_id(self, id: u32) -> String {
        match self {
            IdBits::Eleven => format!("{id:03X}"),
            IdBits::TwentyNine => format!("{id:08X}"),
        }
    }
}

impl fmt::Display for IdBits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            IdBits::Eleven => "11-bit",
            IdBits::TwentyNine => "29-bit",
        })
    }
}

/// A CAN frame as printed by the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanFrame {
    /// How long the identifier is: that of the protocol the frame was received on.
    pub bits: IdBits,
    /// The identifier: 0 to 7FF when 11 bits long, 0 to 1FFFFFFF when 29.
    pub id: u32,
    /// The data bytes, 1 to 8.
    pub data: Vec<u8>,
}

impl CanFrame {
    /// Parses a reply line received on a protocol with identifiers of length `bits`, such
    /// as `7E8 8 06 41 00 BE 3F A8 13 55` or `7E88064100BE3FA81355` for 11 bits and
    /// `18DAF1108064100BE3FA81355` for 29 bits.
    ///
    /// Spaces are optional. Anything that is not an identifier of exactly that length
    /// (three digits, or eight), one length digit from 1 to 8, and exactly that many whole
    /// data bytes is an error. So a line that lost some of its data digits on its way, with
    /// the identifier and the length digit left as they were, is not read as a shorter
    /// frame. A loss that takes the length digit, or that joins two lines, can still leave
    /// a line that reads as a frame. A whole line printed without the length digit is
    /// always refused, because half a byte is then left over. The length of the line is
    /// never used to guess the length of the identifier.
    pub fn parse_line(line: &str, bits: IdBits) -> Result<CanFrame> {
        let digits: Vec<u8> = line
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        let bad = |why: &str| Error::Reassembly(format!("`{}`: {why}", line.trim()));
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(bad("not a CAN frame"));
        }
        let (id_digits, highest) = match bits {
            IdBits::Eleven => (3, 0x7FF),
            IdBits::TwentyNine => (8, 0x1FFF_FFFF),
        };
        let data_at = id_digits + 1;
        if digits.len() < data_at {
            return Err(bad(match bits {
                IdBits::Eleven => "not an 11-bit identifier and a length digit",
                IdBits::TwentyNine => "not a 29-bit identifier and a length digit",
            }));
        }
        let text = std::str::from_utf8(&digits).expect("hex digits are ASCII");
        let length_digit = &text[id_digits..data_at];
        let length = usize::from_str_radix(length_digit, 16).expect("checked hex digit");
        if !(1..=8).contains(&length) {
            return Err(bad(&format!(
                "length digit {} where 1 to 8 data bytes are possible",
                length_digit.to_ascii_uppercase()
            )));
        }
        let data_digits = digits.len() - data_at;
        if data_digits % 2 != 0 {
            return Err(bad("the length digit is not followed by whole data bytes"));
        }
        let carried = data_digits / 2;
        if carried != length {
            return Err(bad(&format!(
                "the length digit says {length} data bytes but the line carries {carried}{}",
                if carried < length {
                    ": characters were lost, or the adapter leaves bytes off the line"
                } else {
                    ""
                }
            )));
        }
        let id = u32::from_str_radix(&text[..id_digits], 16).expect("checked hex digits");
        if id > highest {
            return Err(bad(match bits {
                IdBits::Eleven => "identifier above 7FF",
                IdBits::TwentyNine => "identifier above 1FFFFFFF",
            }));
        }
        let data = (data_at..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("checked hex digits"))
            .collect();
        Ok(CanFrame { bits, id, data })
    }
}

/// A complete diagnostic message from one sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The identifier the message came from. It is as long as the identifiers of the
    /// target the request was sent to.
    pub id: u32,
    /// The payload, without protocol control information or padding.
    pub data: Vec<u8>,
}

struct Partial {
    bits: IdBits,
    id: u32,
    expected: usize,
    data: Vec<u8>,
    next_sequence: u8,
}

/// Puts frames back together into messages, in the order the messages complete.
///
/// Frames from different senders may be interleaved. Any frame that breaks the protocol, and
/// any message still incomplete at the end, is an error: a partial message is never returned.
/// So is a flow control frame: it answers the first frame of a long request, and requests
/// here are single frames. No frame is passed over, so frames never reassemble to an empty
/// list.
pub fn reassemble(frames: &[CanFrame]) -> Result<Vec<Message>> {
    let mut messages = Vec::new();
    let mut partials: Vec<Partial> = Vec::new();

    for frame in frames {
        let sender = frame.bits.format_id(frame.id);
        let bad = |why: String| Error::Reassembly(format!("from {sender}: {why}"));
        let Some(&pci) = frame.data.first() else {
            return Err(bad("frame without data".into()));
        };
        let open = partials
            .iter()
            .position(|partial| partial.bits == frame.bits && partial.id == frame.id);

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
                    bits: frame.bits,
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
            // A flow control frame answers a first frame, and none is ever sent from here.
            0x3 => {
                let bytes: Vec<String> = frame.data.iter().map(|b| format!("{b:02X}")).collect();
                return Err(bad(format!(
                    "flow control frame `{}` where no long request was sent",
                    bytes.join(" ")
                )));
            }
            other => return Err(bad(format!("unknown frame type {other:X}"))),
        }
    }

    if let Some(partial) = partials.first() {
        return Err(Error::Reassembly(format!(
            "from {}: message incomplete, {} of {} bytes received",
            partial.bits.format_id(partial.id),
            partial.data.len(),
            partial.expected
        )));
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame whose identifier is 29 bits long if it does not fit in 11.
    fn frame(id: u32, data: &[u8]) -> CanFrame {
        CanFrame {
            bits: if id > 0x7FF {
                IdBits::TwentyNine
            } else {
                IdBits::Eleven
            },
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
            CanFrame::parse_line("7E8 8 06 41 00 BE 3F A8 13 00", IdBits::Eleven).unwrap(),
            expected
        );
        assert_eq!(
            CanFrame::parse_line("7E88064100BE3FA81300", IdBits::Eleven).unwrap(),
            expected
        );
        assert_eq!(
            CanFrame::parse_line(" 7e8 4 03 7f 22 31 ", IdBits::Eleven).unwrap(),
            frame(0x7E8, &[0x03, 0x7F, 0x22, 0x31])
        );
        assert_eq!(
            CanFrame::parse_line("7FF101", IdBits::Eleven).unwrap(),
            frame(0x7FF, &[0x01])
        );
        assert_eq!(
            CanFrame::parse_line("000101", IdBits::Eleven).unwrap(),
            frame(0x000, &[0x01])
        );
    }

    #[test]
    fn the_length_digit_must_match_the_data_bytes_on_the_line() {
        for count in 1..=8usize {
            let data = "A5".repeat(count);
            for digit in 0..=15usize {
                for (id, bits) in [("7E8", IdBits::Eleven), ("18DAF110", IdBits::TwentyNine)] {
                    let line = format!("{id}{digit:X}{data}");
                    match CanFrame::parse_line(&line, bits) {
                        Ok(parsed) => {
                            assert_eq!(digit, count, "{line}");
                            assert_eq!(parsed.data, vec![0xA5; count], "{line}");
                        }
                        Err(Error::Reassembly(_)) => assert_ne!(digit, count, "{line}"),
                        Err(other) => panic!("{line}: {other:?}"),
                    }
                }
            }
        }
        let text = |line: &str| match CanFrame::parse_line(line, IdBits::Eleven) {
            Err(Error::Reassembly(text)) => text,
            other => panic!("{line}: {other:?}"),
        };
        assert!(text("7E8703410C1A55555555")
            .ends_with("the length digit says 7 data bytes but the line carries 8"));
        // Fewer bytes than the digit says: the two things that can have happened.
        assert_eq!(
            text("7E88064100BE1FA813"),
            "`7E88064100BE1FA813`: the length digit says 8 data bytes but the line carries 7: \
             characters were lost, or the adapter leaves bytes off the line"
        );
        assert!(text("7E8903410C1A55555555").contains("length digit 9"));
        assert!(text("7E8F03410C1A55555555").contains("length digit F"));
        // A frame without data is not one this driver reads.
        assert!(text("7E80").contains("length digit 0"));
        // Half a byte.
        assert!(text("7E8803410C1A5555555").contains("whole data bytes"));
        // The line as it is printed with the length digit off.
        assert!(text("7E803410C1A55555555").contains("length digit 0"));
        assert!(text("7E8064100BE3FA813").contains("length digit 0"));
        assert!(text("7E8100A62F190010203").contains("whole data bytes"));
    }

    /// The messages a reply of these lines makes, as the driver reads them.
    fn read(lines: &[String], bits: IdBits) -> Result<Vec<Message>> {
        let frames: Result<Vec<CanFrame>> = lines
            .iter()
            .map(|line| CanFrame::parse_line(line, bits))
            .collect();
        reassemble(&frames?)
    }

    #[test]
    fn a_loss_within_the_data_digits_of_one_line_is_always_an_error() {
        // `7E8803410C1A55555555`, which carries `41 0C 1A`, having lost `0C`.
        assert!(read(&["7E8803411A55555555".into()], IdBits::Eleven).is_err());
        // Every run of characters that can go missing after the length digit, from lines
        // of every length. The identifier and the digit stay, so the digit no longer
        // counts the bytes that follow it, whatever those bytes are.
        let mut damaged = 0;
        for (id, bits) in [("7E8", IdBits::Eleven), ("18DAF110", IdBits::TwentyNine)] {
            for count in 1..=8usize {
                for fill in ["03", "55", "88", "21", "10"] {
                    let line = format!("{id}{count}{}", fill.repeat(count));
                    assert!(CanFrame::parse_line(&line, bits).is_ok(), "{line}");
                    for from in id.len() + 1..line.len() {
                        for to in from + 1..=line.len() {
                            let cut = format!("{}{}", &line[..from], &line[to..]);
                            assert!(
                                matches!(
                                    CanFrame::parse_line(&cut, bits),
                                    Err(Error::Reassembly(_))
                                ),
                                "`{line}` cut to `{cut}`"
                            );
                            damaged += 1;
                        }
                    }
                }
            }
        }
        assert!(damaged > 1000);
    }

    // The three tests that follow pin down what the length digit does not catch. Each is
    // one run of lost characters that leaves lines which read as whole frames, so the
    // driver returns data that no control unit sent. They are here so that the limitation
    // is known and a change that removes it shows up, not because the result is wanted.

    #[test]
    fn known_limitation_a_loss_that_takes_the_length_digit_can_read_as_another_answer() {
        let whole = "7E88064603010A0B0C55";
        assert_eq!(
            read(&[whole.into()], IdBits::Eleven).unwrap()[0].data,
            [0x46, 0x03, 0x01, 0x0A, 0x0B, 0x0C]
        );
        // `8064` lost: the `6` that was half a data byte now stands where the length digit
        // was, and six bytes follow it.
        let cut = whole.replacen("8064", "", 1);
        assert_eq!(cut, "7E8603010A0B0C55");
        assert_eq!(
            read(&[cut], IdBits::Eleven).unwrap()[0].data,
            [0x01, 0x0A, 0x0B]
        );
    }

    #[test]
    fn known_limitation_a_loss_that_takes_the_length_digit_can_change_the_end_of_a_long_answer() {
        // Fifty bytes: a first frame, six full consecutive frames and a seventh that
        // carries the last two, `27 E2`.
        let mut payload: Vec<u8> = (0..48u8).collect();
        payload.extend([0x27, 0xE2]);
        let mut lines: Vec<String> = multi(0x7E8, &payload)
            .iter()
            .map(|frame| {
                let bytes: String = frame.data.iter().map(|b| format!("{b:02X}")).collect();
                format!("7E88{bytes}")
            })
            .collect();
        assert_eq!(lines[7], "7E882727E25555555555");
        assert_eq!(read(&lines, IdBits::Eleven).unwrap()[0].data, payload);
        // The length digit and the first digit of the sequence byte lost: the second `7`
        // is read as the length and the payload byte `27` as the sequence byte.
        lines[7] = "7E8727E25555555555".into();
        let read_back = read(&lines, IdBits::Eleven).unwrap();
        assert_eq!(read_back[0].data[..48], payload[..48]);
        assert_eq!(read_back[0].data[48..], [0xE2, 0x55]);
    }

    #[test]
    fn known_limitation_a_loss_that_joins_two_lines_can_give_one_unit_anothers_answer() {
        let lines = ["7E88064100BE3FA81355", "7E98064100981880115A"];
        let whole: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        let messages = read(&whole, IdBits::Eleven).unwrap();
        assert_eq!(
            (messages[0].id, &messages[0].data[..]),
            (0x7E8, &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13][..])
        );
        assert_eq!(
            (messages[1].id, &messages[1].data[..]),
            (0x7E9, &[0x41, 0x00, 0x98, 0x18, 0x80, 0x11][..])
        );
        // Twenty-one characters lost: the end of the first line, the carriage return and
        // the start of the second.
        let stream = lines.join("\r");
        let joined = format!("{}{}", &stream[..10], &stream[31..]);
        assert_eq!(joined, "7E88064100981880115A");
        let messages = read(&[joined], IdBits::Eleven).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            (messages[0].id, &messages[0].data[..]),
            (0x7E8, &[0x41, 0x00, 0x98, 0x18, 0x80, 0x11][..])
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
            "7E8 9 01 02 03 04 05 06 07 08 09",
            "7E8 1 0G",
            "7E8 G 01",
            "7E8 06 41 00 BE 3F A8 13 00",
            "7E8 7 06 41 00 BE 3F A8 13 00",
            "7E8 8 06 41 00 BE 3F A8 13",
            "7E8 0",
            "18DAF110 3 06 41 00",
            "7E8 3 06 41 00 <RX ERROR",
        ] {
            assert!(
                matches!(
                    CanFrame::parse_line(bad, IdBits::Eleven),
                    Err(Error::Reassembly(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parses_29_bit_lines_with_and_without_spaces() {
        let expected = frame(
            0x18DAF110,
            &[0x06, 0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13, 0x00],
        );
        for line in [
            "18DAF1108064100BE3FA81300",
            "18 DA F1 10 8 06 41 00 BE 3F A8 13 00",
            "18DAF110 8 06 41 00 BE 3F A8 13 00",
            " 18daf1108064100be3fa81300 ",
        ] {
            assert_eq!(
                CanFrame::parse_line(line, IdBits::TwentyNine).unwrap(),
                expected,
                "{line:?}"
            );
        }
        assert_eq!(
            CanFrame::parse_line("1FFFFFFF101", IdBits::TwentyNine).unwrap(),
            frame(0x1FFF_FFFF, &[0x01])
        );
        assert_eq!(
            CanFrame::parse_line("00000000101", IdBits::TwentyNine).unwrap(),
            CanFrame {
                bits: IdBits::TwentyNine,
                id: 0,
                data: vec![0x01]
            }
        );
    }

    #[test]
    fn rejects_lines_that_are_not_29_bit_frames() {
        for bad in [
            "",
            "NO DATA",
            "18DAF110",
            "18DAF1100",
            "18DAF110 3 06 4",
            "20000000101",
            "FFFFFFFF 1 01",
            "18DAF110 9 01 02 03 04 05 06 07 08 09",
            "18DAF110 1 0G",
            "18DAF110 06 41 00 BE 3F A8 13 00",
            "18DAF110 7 06 41 00 BE 3F A8 13 00",
            "7E8 8 06 41 00 BE 3F A8 13 00",
            "7E87064100BE3FA813",
            "7E8101",
            "18DAF110 3 06 41 00 <RX ERROR",
        ] {
            assert!(
                matches!(
                    CanFrame::parse_line(bad, IdBits::TwentyNine),
                    Err(Error::Reassembly(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_protocol_decides_how_long_the_identifier_is_not_the_line() {
        // Every whole 29-bit frame line is refused as an 11-bit one, and the other way
        // round, whatever the number of data bytes.
        for count in 1..=8usize {
            let data = "A5".repeat(count);
            let short = format!("7E8{count}{data}");
            let long = format!("18DAF110{count}{data}");
            assert!(CanFrame::parse_line(&short, IdBits::Eleven).is_ok());
            assert!(CanFrame::parse_line(&long, IdBits::TwentyNine).is_ok());
            assert!(CanFrame::parse_line(&short, IdBits::TwentyNine).is_err());
            assert!(CanFrame::parse_line(&long, IdBits::Eleven).is_err());
        }
        // A line of digits is read as the selected protocol says: its first three digits
        // are the identifier on an 11-bit protocol and its first eight on a 29-bit one, in
        // range or not.
        let line = "7E88064100BE3FA81300";
        assert!(CanFrame::parse_line(line, IdBits::Eleven).is_ok());
        assert!(CanFrame::parse_line(line, IdBits::TwentyNine).is_err());
        let line = "123880645AABBCCDDEE";
        assert!(CanFrame::parse_line(line, IdBits::Eleven).is_err());
        assert_eq!(
            CanFrame::parse_line(line, IdBits::TwentyNine).unwrap(),
            CanFrame {
                bits: IdBits::TwentyNine,
                id: 0x1238_8064,
                data: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE]
            }
        );
        // A line that is whole when cut either way is never cut the other way.
        let line = "000403010203";
        assert_eq!(
            CanFrame::parse_line(line, IdBits::Eleven).unwrap(),
            frame(0x000, &[0x03, 1, 2, 3])
        );
        assert!(CanFrame::parse_line(line, IdBits::TwentyNine).is_err());
        let line = "0000070080001020304050607";
        assert!(CanFrame::parse_line(line, IdBits::Eleven).is_err());
        assert_eq!(
            CanFrame::parse_line(line, IdBits::TwentyNine).unwrap(),
            CanFrame {
                bits: IdBits::TwentyNine,
                id: 0x700,
                data: vec![0x00, 1, 2, 3, 4, 5, 6, 7]
            }
        );
        assert_eq!(IdBits::Eleven.to_string(), "11-bit");
        assert_eq!(IdBits::TwentyNine.to_string(), "29-bit");
    }

    #[test]
    fn multi_frame_messages_from_29_bit_senders_are_reassembled() {
        let long: Vec<u8> = (0..130u8).collect();
        let short: Vec<u8> = (100..120u8).collect();
        let (a, b) = (multi(0x18DAF110, &long), multi(0x18DAF118, &short));
        let mut frames = Vec::new();
        for index in 0..a.len().max(b.len()) {
            frames.extend(a.get(index).cloned());
            frames.extend(b.get(index).cloned());
        }
        let messages = reassemble(&frames).unwrap();
        assert_eq!(messages[0].id, 0x18DAF118);
        assert_eq!(messages[0].data, short);
        assert_eq!(messages[1].id, 0x18DAF110);
        assert_eq!(messages[1].data, long);
        assert!(error_text(&a[..2]).contains("from 18DAF110: message incomplete"));
    }

    #[test]
    fn errors_name_the_sender_with_the_length_of_its_identifier() {
        let long = |id: u32, data: &[u8]| CanFrame {
            bits: IdBits::TwentyNine,
            id,
            data: data.to_vec(),
        };
        let first = [0x10, 0x14, 1, 2, 3, 4, 5, 6];
        assert!(error_text(&[long(0x7E8, &first)]).contains("from 000007E8: message incomplete"));
        assert!(error_text(&[frame(0x7E8, &first)]).contains("from 7E8: message incomplete"));
        assert!(error_text(&[long(0x7E8, &[0x21, 1])]).contains("from 000007E8: consecutive"));
        assert!(error_text(&[frame(0x10, &[0x21, 1])]).contains("from 010: consecutive"));
        assert_eq!(IdBits::Eleven.format_id(0x10), "010");
        assert_eq!(IdBits::TwentyNine.format_id(0x10), "00000010");
    }

    #[test]
    fn the_same_identifier_value_with_another_length_is_another_sender() {
        // A consecutive frame from the 29-bit 000007E8 does not continue a message that
        // the 11-bit 7E8 started.
        let frames = [
            frame(0x7E8, &[0x10, 0x08, 1, 2, 3, 4, 5, 6]),
            CanFrame {
                bits: IdBits::TwentyNine,
                id: 0x7E8,
                data: vec![0x21, 7, 8, 0, 0, 0, 0, 0],
            },
        ];
        assert!(error_text(&frames).contains("from 000007E8: consecutive frame without"));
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
    fn a_flow_control_frame_is_an_error_wherever_it_stands() {
        let flow_control = frame(0x7E8, &[0x30, 0, 0]);
        let answer = frame(0x7E8, &[0x01, 0x7E]);
        let long = multi(0x7E8, &[7u8; 20]);
        for frames in [
            vec![flow_control.clone()],
            vec![flow_control.clone(), answer.clone()],
            vec![answer.clone(), flow_control.clone()],
            vec![
                long[0].clone(),
                flow_control.clone(),
                long[1].clone(),
                long[2].clone(),
            ],
            vec![frame(0x7E8, &[0x31, 0, 0, 0, 0, 0, 0, 0])],
            vec![frame(0x7E9, &[0x32]), answer.clone()],
        ] {
            let text = error_text(&frames);
            assert!(text.contains("flow control frame"), "{text}");
        }
        // The error carries the frame.
        assert!(error_text(&[flow_control]).contains("from 7E8: flow control frame `30 00 00`"));
    }

    #[test]
    fn frames_always_make_a_message_or_an_error() {
        // No frame is skipped: a list of frames never reassembles to nothing.
        for data in 0..=0xFFu8 {
            for length in 1..=8usize {
                let mut bytes = vec![data];
                bytes.resize(length, 0x01);
                if let Ok(messages) = reassemble(&[frame(0x7E8, &bytes)]) {
                    assert_eq!(messages.len(), 1, "{bytes:02X?}");
                }
            }
        }
        assert!(reassemble(&[]).unwrap().is_empty());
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
