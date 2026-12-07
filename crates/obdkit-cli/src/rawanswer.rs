//! What the joined answer to a raw read holds, by the layout that public descriptions
//! of the framing give (`docs/raw-can.md`, section 5, has the sources).
//!
//! Only layout is written down here: where a trouble code stands, where a part number
//! in binary coded decimal and its revision characters stand, how long a record is,
//! where a block keeps a checksum of itself. What the bytes of the identity block and
//! of the configuration block mean, and texts for trouble codes, are not tracked
//! (`docs/write-gate.md`, decision D7).
//!
//! Nothing that can identify a vehicle or a control unit is printed unless identifiers
//! are shown: no part number, no byte of a block or of an identifier's data, and no
//! digest of a block. What is printed without them is counts, trouble codes, and
//! whether a check that the layout offers was passed.
//!
//! An answer that is not laid out as described is not decoded, and nothing is taken
//! from a part of it. Where a layout offers no way to tell a whole answer from one that
//! lost frames (`docs/raw-can.md`, "What the rule cannot see"), the report says so.
//!
//! Meanings that are not tracked come from the meanings file an entry of the sanctions
//! file pins (`meanings`), and only for an answer that the layout has read. They stand
//! next to what the layout says and change none of it.

use crate::digest::sha256_hex;
use crate::meanings::{FromFile, Held, Meanings};
use crate::privacy::Privacy;
use crate::rawread::{Read, What};
use serde_json::{json, Value as Json};

/// The answer service of a read of trouble codes, then the sub-function that was asked.
const TROUBLE_CODES_ANSWER: u8 = 0xEE;
const LIST: u8 = 0x1B;
/// The answer service of a block read, and the blocks whose layout is known here.
const BLOCK_ANSWER: u8 = 0xF9;
const IDENTIFICATION: u8 = 0xF0;
const SOFTWARE_PART_NUMBERS: u8 = 0xF5;
const IDENTITY: u8 = 0xFB;
const CONFIGURATION: u8 = 0xFC;
/// The answer service of a read by identifier.
const IDENTIFIER_ANSWER: u8 = 0xE6;
/// What a negative answer starts with, before the service that was asked and a code.
const NEGATIVE_ANSWER: u8 = 0x7F;
/// How many characters follow the digits of a part number.
const REVISION_CHARACTERS: usize = 3;
/// A part number of the identification block and of a software part number record:
/// five bytes of binary coded decimal and the revision characters.
const LONG_PART_NUMBER: usize = 5 + REVISION_CHARACTERS;
/// The second part number of the identification block: four bytes of binary coded
/// decimal and the revision characters.
const SHORT_PART_NUMBER: usize = 4 + REVISION_CHARACTERS;
/// A record of the software part number block: a long part number and four more bytes.
const SOFTWARE_RECORD: usize = LONG_PART_NUMBER + 4;
/// Where the configuration block keeps its checksum, counted from the byte behind the
/// block number, and where the bytes it sums begin. The checksum is their sum modulo
/// 256.
const CONFIGURATION_CHECKSUM_AT: usize = 1;
const CONFIGURATION_SUMMED_FROM: usize = 2;

/// What is said where nothing in a layout tells a whole answer from a shortened one.
const NOT_CHECKED: &str = "is not checked against anything: a frame lost from the answer \
    shortens it without a sign (#147)";

/// A part number: decimal digits, and the characters that follow them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartNumber {
    digits: String,
    revision: String,
}

impl PartNumber {
    /// Reads `bytes`: binary coded decimal, two digits to a byte, and the revision
    /// characters behind it.
    fn read(bytes: &[u8]) -> Result<PartNumber, String> {
        let (coded, characters) = bytes.split_at(bytes.len() - REVISION_CHARACTERS);
        let mut digits = String::new();
        for byte in coded {
            let (high, low) = (byte >> 4, byte & 0x0F);
            if high > 9 || low > 9 {
                return Err(
                    "a byte of a part number is not two decimal digits in binary coded decimal"
                        .into(),
                );
            }
            digits.push(char::from(b'0' + high));
            digits.push(char::from(b'0' + low));
        }
        if !characters
            .iter()
            .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
        {
            return Err(
                "a revision character of a part number is not a printable character".into(),
            );
        }
        Ok(PartNumber {
            digits,
            revision: characters.iter().map(|byte| char::from(*byte)).collect(),
        })
    }

    /// The digits and the revision, each character masked unless identifiers are shown.
    fn text(&self, privacy: &Privacy) -> String {
        format!(
            "{} {}",
            privacy.serial(&self.digits),
            privacy.serial(&self.revision)
        )
    }
}

/// What a joined answer holds: what its layout says, and what the meanings file of the
/// entry says of it, if the entry pins one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decoded {
    layout: Layout,
    /// Boxed: most answers have none, and an answer is kept in every exchange.
    from_file: Option<Box<FromFile>>,
}

/// Reads the joined answer `data` to `read`: the service byte of the answer and what
/// follows it. An answer the layout does not read is not decoded, and the meanings
/// file is not asked about it.
pub(crate) fn decode(
    read: &Read,
    data: &[u8],
    meanings: Option<&Meanings>,
) -> Result<Decoded, String> {
    let layout = layout(read.what, data)?;
    let from_file = meanings.map(|meanings| {
        let held = match (&layout, read.what) {
            (Layout::Codes { codes, .. }, _) => Held::Codes(codes),
            // The layout has checked that the message starts with the answer service
            // and the block.
            (Layout::Identity { .. } | Layout::Configuration { .. }, What::Block(block)) => {
                Held::Block {
                    block,
                    bytes: &data[2..],
                }
            }
            _ => Held::Other,
        };
        Box::new(meanings.decode(read.unit, held))
    });
    Ok(Decoded { layout, from_file })
}

impl Decoded {
    /// Why the meanings file did not decode the answer, if it did not. That is a
    /// finding about the answer, as an answer the layout does not fit is.
    pub(crate) fn refused_by_the_file(&self) -> Option<&str> {
        self.from_file.as_deref().and_then(FromFile::refusal)
    }

    /// The lines of a report, without indentation: the layout's, then the file's.
    pub(crate) fn lines(&self, privacy: &Privacy) -> Vec<String> {
        let mut lines = self.layout.lines(privacy);
        if let Some(from_file) = &self.from_file {
            lines.extend(from_file.lines(privacy));
        }
        lines
    }

    /// The same for `--json`: the layout's object, with the file's under `local`.
    pub(crate) fn json(&self, privacy: &Privacy) -> Json {
        let mut object = self.layout.json(privacy);
        if let Some(from_file) = &self.from_file {
            object["local"] = from_file.json(privacy);
        }
        object
    }
}

/// What a joined answer holds by its layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Layout {
    /// The list of trouble codes, whether it ended with its end marker, and how many
    /// bytes follow that marker.
    Codes {
        codes: Vec<u16>,
        ended: bool,
        after_the_end: usize,
    },
    /// The identification block: the complete part number and the diagnostic part
    /// number.
    Identification {
        complete: PartNumber,
        diagnostic: PartNumber,
    },
    /// The software part number block: records of a part number and four more bytes.
    PartNumbers(Vec<(PartNumber, [u8; 4])>),
    /// The identity block: its length, and nothing of what it holds.
    Identity { bytes: usize },
    /// The configuration block, whose checksum fits its bytes: its length and the
    /// digest of its bytes.
    Configuration { bytes: usize, sha256: String },
    /// The data of an identifier.
    Data(Vec<u8>),
}

/// Reads the joined answer `data` to the read `what` by its layout: the service byte of
/// the answer and what follows it.
pub(crate) fn layout(what: What, data: &[u8]) -> Result<Layout, String> {
    match what {
        What::TroubleCodes => {
            let codes = after(data, &[TROUBLE_CODES_ANSWER, LIST])?;
            let mut list = Vec::new();
            let mut pairs = codes.chunks_exact(2);
            let mut read = 0;
            for pair in pairs.by_ref() {
                read += 2;
                let code = u16::from_be_bytes([pair[0], pair[1]]);
                if code == 0 {
                    return Ok(Layout::Codes {
                        codes: list,
                        ended: true,
                        after_the_end: codes.len() - read,
                    });
                }
                list.push(code);
            }
            if !pairs.remainder().is_empty() {
                return Err(
                    "the list of trouble codes does not end with 00 00 and has a \
                    byte left over: codes are two bytes each"
                        .into(),
                );
            }
            Ok(Layout::Codes {
                codes: list,
                ended: false,
                after_the_end: 0,
            })
        }
        What::Block(block) => {
            let rest = after(data, &[BLOCK_ANSWER, block])?;
            match block {
                IDENTIFICATION => {
                    if rest.len() != LONG_PART_NUMBER + SHORT_PART_NUMBER {
                        return Err(format!(
                            "the identification block is described as {} bytes, and this \
                             one has {}",
                            LONG_PART_NUMBER + SHORT_PART_NUMBER,
                            rest.len()
                        ));
                    }
                    let (complete, diagnostic) = rest.split_at(LONG_PART_NUMBER);
                    Ok(Layout::Identification {
                        complete: PartNumber::read(complete)?,
                        diagnostic: PartNumber::read(diagnostic)?,
                    })
                }
                SOFTWARE_PART_NUMBERS => {
                    if rest.is_empty() || rest.len() % SOFTWARE_RECORD != 0 {
                        return Err(format!(
                            "the software part number block is described as records of \
                             {SOFTWARE_RECORD} bytes, and this one has {} bytes",
                            rest.len()
                        ));
                    }
                    rest.chunks_exact(SOFTWARE_RECORD)
                        .map(|record| {
                            let (number, more) = record.split_at(LONG_PART_NUMBER);
                            Ok((
                                PartNumber::read(number)?,
                                [more[0], more[1], more[2], more[3]],
                            ))
                        })
                        .collect::<Result<Vec<_>, String>>()
                        .map(Layout::PartNumbers)
                }
                IDENTITY => Ok(Layout::Identity { bytes: rest.len() }),
                CONFIGURATION => {
                    if rest.len() <= CONFIGURATION_SUMMED_FROM {
                        return Err(format!(
                            "the configuration block is described as a marker, a checksum \
                             and the bytes it sums, and this one has {} bytes: there is \
                             nothing to hold the checksum against",
                            rest.len()
                        ));
                    }
                    let sum = rest[CONFIGURATION_SUMMED_FROM..]
                        .iter()
                        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
                    if sum != rest[CONFIGURATION_CHECKSUM_AT] {
                        return Err("the checksum of the configuration block does not fit its \
                             bytes. The block is short or damaged, as after a frame lost \
                             from the answer (#147), or it is not laid out as the one \
                             public description of it says"
                            .into());
                    }
                    Ok(Layout::Configuration {
                        bytes: rest.len(),
                        sha256: sha256_hex(rest),
                    })
                }
                _ => Err(format!(
                    "no layout of block {block:02X} is known to this tool"
                )),
            }
        }
        What::Identifier(identifier) => {
            let [high, low] = identifier.to_be_bytes();
            let rest = after(data, &[IDENTIFIER_ANSWER, high, low])?;
            Ok(Layout::Data(rest.to_vec()))
        }
    }
}

/// What follows `start` in `data`, or why `data` does not start with it.
fn after<'a>(data: &'a [u8], start: &[u8]) -> Result<&'a [u8], String> {
    data.strip_prefix(start).ok_or_else(|| {
        let start: Vec<String> = start.iter().map(|byte| format!("{byte:02X}")).collect();
        format!(
            "the message does not start with {}, as the answer to this read does",
            start.join(" ")
        )
    })
}

/// The code of a negative answer of the unit to `service`: a message of exactly `7F`,
/// that service and one byte.
pub(crate) fn negative(data: &[u8], service: u8) -> Option<u8> {
    match data {
        [NEGATIVE_ANSWER, asked, code] if *asked == service => Some(*code),
        _ => None,
    }
}

impl Layout {
    /// The lines of a report, without indentation.
    pub(crate) fn lines(&self, privacy: &Privacy) -> Vec<String> {
        match self {
            Layout::Codes {
                codes,
                ended,
                after_the_end,
            } => {
                let mut lines = vec![if codes.is_empty() {
                    "Trouble codes: none".to_owned()
                } else {
                    let codes: Vec<String> =
                        codes.iter().map(|code| format!("{code:04X}")).collect();
                    format!("Trouble codes: {}", codes.join(", "))
                }];
                if !ended && codes.is_empty() {
                    lines.push(
                        "The answer holds no code and no end marker (00 00), which is \
                         what the public description shows for a unit with none"
                            .into(),
                    );
                } else if !ended {
                    lines.push(
                        "The list has no end marker (00 00), so it is not shown to be \
                         complete: a frame lost from the answer shortens it without a \
                         sign (#147)"
                            .into(),
                    );
                }
                if *after_the_end > 0 {
                    lines.push(format!(
                        "{after_the_end} bytes follow the end of the list. No public \
                         description says what they are"
                    ));
                }
                lines
            }
            Layout::Identification {
                complete,
                diagnostic,
            } => vec![
                format!("Part number: {}", complete.text(privacy)),
                format!("Diagnostic part number: {}", diagnostic.text(privacy)),
            ],
            Layout::PartNumbers(records) => {
                let mut lines = vec![format!(
                    "Software part numbers: {} {}. How many there are {NOT_CHECKED}",
                    records.len(),
                    crate::listen::plural(records.len(), "record")
                )];
                for (number, more) in records {
                    let number = number.text(privacy);
                    lines.push(if privacy.shows_identifiers() {
                        format!("  {number}, then {}", crate::device::hex(more))
                    } else {
                        format!("  {number}")
                    });
                }
                lines
            }
            Layout::Identity { bytes } => vec![format!(
                "Identity block: {bytes} bytes behind the block number. None of it is \
                 decoded: the public descriptions put a vehicle identification number in \
                 it. Its length {NOT_CHECKED}"
            )],
            Layout::Configuration { bytes, sha256 } => {
                let mut lines = vec![format!(
                    "Configuration block: {bytes} bytes behind the block number. No \
                     meaning is given to them. Its checksum fits its bytes, which does \
                     not show that it is whole: lost bytes that sum to nothing are not \
                     seen, and its length {NOT_CHECKED}"
                )];
                if privacy.may_print_raw() {
                    lines.push(format!(
                        "  SHA-256 {sha256}. It stands for this vehicle's configuration: \
                         it stays under local/ and is never posted"
                    ));
                }
                lines
            }
            Layout::Data(data) => {
                let mut line = format!(
                    "Data: {} {}",
                    data.len(),
                    crate::listen::plural(data.len(), "byte")
                );
                if !data.is_empty() && privacy.may_print_raw() {
                    line.push_str(&format!(": {}", crate::device::hex(data)));
                }
                vec![format!("{line}. The length {NOT_CHECKED}")]
            }
        }
    }

    /// The same for `--json`.
    pub(crate) fn json(&self, privacy: &Privacy) -> Json {
        match self {
            Layout::Codes {
                codes,
                ended,
                after_the_end,
            } => {
                let codes: Vec<String> = codes.iter().map(|code| format!("{code:04X}")).collect();
                json!({
                    "kind": "trouble_codes",
                    "codes": codes,
                    "end_marker": ended,
                    "bytes_after_the_end": after_the_end,
                })
            }
            Layout::Identification {
                complete,
                diagnostic,
            } => json!({
                "kind": "identification",
                "part_number": privacy.serial(&complete.digits),
                "revision": privacy.serial(&complete.revision),
                "diagnostic_part_number": privacy.serial(&diagnostic.digits),
                "diagnostic_revision": privacy.serial(&diagnostic.revision),
                "length_checked": true,
            }),
            Layout::PartNumbers(records) => {
                let records: Vec<Json> = records
                    .iter()
                    .map(|(number, more)| {
                        let mut record = json!({
                            "part_number": privacy.serial(&number.digits),
                            "revision": privacy.serial(&number.revision),
                        });
                        if privacy.shows_identifiers() {
                            record["then"] = json!(crate::device::hex(more));
                        }
                        record
                    })
                    .collect();
                json!({
                    "kind": "software_part_numbers",
                    "records": records,
                    "length_checked": false,
                })
            }
            Layout::Identity { bytes } => json!({
                "kind": "identity",
                "bytes": bytes,
                "length_checked": false,
            }),
            Layout::Configuration { bytes, sha256 } => {
                let mut block = json!({
                    "kind": "configuration",
                    "bytes": bytes,
                    "checksum_fits": true,
                    "length_checked": false,
                });
                if privacy.may_print_raw() {
                    block["sha256"] = json!(sha256);
                }
                block
            }
            Layout::Data(data) => {
                let mut record = json!({
                    "kind": "data",
                    "bytes": data.len(),
                    "length_checked": false,
                });
                if !data.is_empty() && privacy.may_print_raw() {
                    record["data"] = json!(crate::device::hex(data));
                }
                record
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn shown() -> Privacy {
        Privacy::new(true)
    }

    fn masked() -> Privacy {
        Privacy::new(false)
    }

    /// An identification block as the public description lays it out: five bytes of
    /// binary coded decimal and three characters, then four and three. The numbers are
    /// made up.
    const IDENTIFICATION_ANSWER: [u8; 17] = [
        0xF9, 0xF0, 0x00, 0x12, 0x34, 0x56, 0x78, b' ', b' ', b'A', 0x87, 0x65, 0x43, 0x21, b' ',
        b'A', b'B',
    ];

    /// A configuration block behind `F9 FC`: a marker, the checksum of `bytes`, and
    /// `bytes`.
    fn configuration(bytes: &[u8]) -> Vec<u8> {
        let sum = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        let mut block = vec![0xF9, 0xFC, 0x77, sum];
        block.extend_from_slice(bytes);
        block
    }

    #[test]
    fn a_list_of_trouble_codes_says_whether_it_has_its_end_marker() {
        let codes = |data: &[u8]| layout(What::TroubleCodes, data);
        let list = |codes: &[u16], ended: bool, after_the_end: usize| {
            Ok(Layout::Codes {
                codes: codes.to_vec(),
                ended,
                after_the_end,
            })
        };
        // A unit with none: the answer of one frame counts the service and the
        // sub-function and nothing else.
        assert_eq!(codes(&[0xEE, 0x1B]), list(&[], false, 0));
        assert_eq!(codes(&[0xEE, 0x1B, 0x00, 0x00]), list(&[], true, 0));
        assert_eq!(
            codes(&[0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00]),
            list(&[0xE003], true, 0)
        );
        assert_eq!(
            codes(&[0xEE, 0x1B, 0xE0, 0x03, 0x12, 0x00, 0x00, 0x00]),
            list(&[0xE003, 0x1200], true, 0)
        );
        // As in the capture of the public description: bytes follow the end of the
        // list.
        let mut long = vec![0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        long.extend([0xFF; 9]);
        assert_eq!(codes(&long), list(&[0xE003], true, 13));
        // No end marker: the codes that are there, and the statement that the list is
        // not shown to be complete.
        let open = codes(&[0xEE, 0x1B, 0xE0, 0x03]).unwrap();
        assert_eq!(open, list(&[0xE003], false, 0).unwrap());
        let lines = open.lines(&masked());
        assert_eq!(lines[0], "Trouble codes: E003");
        assert!(
            lines[1].starts_with("The list has no end marker (00 00), so it is not shown to be")
                && lines[1].contains("#147"),
            "{lines:?}"
        );
        assert_eq!(open.json(&masked())["end_marker"], false);
        // With its end marker nothing of that is said.
        let closed = codes(&[0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00]).unwrap();
        assert_eq!(closed.lines(&masked()), ["Trouble codes: E003"]);
        assert_eq!(
            closed.json(&masked()),
            json!({
                "kind": "trouble_codes",
                "codes": ["E003"],
                "end_marker": true,
                "bytes_after_the_end": 0,
            })
        );
        // None, without and with the end marker.
        let none = codes(&[0xEE, 0x1B]).unwrap().lines(&masked());
        assert_eq!(none[0], "Trouble codes: none");
        assert!(none[1].contains("no code and no end marker"), "{none:?}");
        assert_eq!(
            codes(&[0xEE, 0x1B, 0x00, 0x00]).unwrap().lines(&masked()),
            ["Trouble codes: none"]
        );
        // A byte left over after the end marker is counted, not read.
        assert_eq!(codes(&[0xEE, 0x1B, 0x00, 0x00, 0x2A]), list(&[], true, 1));
        // Refused: a byte left over with no end marker, another sub-function, another
        // service, a negative answer, and nothing.
        for bad in [
            &[0xEE, 0x1B, 0xE0][..],
            &[0xEE, 0x1B, 0xE0, 0x03, 0x12],
            &[0xEE, 0x31, 0xE0, 0x03, 0x11],
            &[0xEE, 0x11, 0xE0, 0x03],
            &[0xEE],
            &[0xEF, 0x1B],
            &[0x7F, 0xAE, 0x12],
            &[],
        ] {
            assert!(codes(bad).is_err(), "{bad:02X?}");
        }
        // Every code but 0000 is a code.
        for code in 1..=u16::MAX {
            let [high, low] = code.to_be_bytes();
            assert_eq!(
                codes(&[0xEE, 0x1B, high, low, 0, 0]),
                list(&[code], true, 0)
            );
        }
    }

    #[test]
    fn the_identification_block_is_two_part_numbers_masked_unless_asked() {
        let decoded = layout(What::Block(0xF0), &IDENTIFICATION_ANSWER).unwrap();
        assert_eq!(
            decoded.lines(&shown()),
            [
                "Part number: 0012345678   A",
                "Diagnostic part number: 87654321  AB"
            ]
        );
        let privacy = masked();
        assert_eq!(
            decoded.lines(&privacy),
            [
                "Part number: ********** ***",
                "Diagnostic part number: ******** ***"
            ]
        );
        assert!(privacy.masked_anything());
        assert_eq!(
            decoded.json(&masked()),
            json!({
                "kind": "identification",
                "part_number": "**********",
                "revision": "***",
                "diagnostic_part_number": "********",
                "diagnostic_revision": "***",
                "length_checked": true,
            })
        );
        assert_eq!(decoded.json(&shown())["part_number"], "0012345678");
        assert_eq!(decoded.json(&shown())["diagnostic_revision"], " AB");
        // Refused: every other length, a nibble that is no decimal digit at every
        // place, and a revision character that is not printable at every place.
        for length in 0..40 {
            let mut data = IDENTIFICATION_ANSWER.to_vec();
            data.resize(length, 0x20);
            if length >= 2 {
                data[..2].copy_from_slice(&[0xF9, 0xF0]);
            }
            assert_eq!(
                layout(What::Block(0xF0), &data).is_ok(),
                length == 17,
                "{length}"
            );
        }
        for at in [2, 3, 4, 5, 6, 10, 11, 12, 13] {
            for value in [0x0A, 0xA0, 0x1F, 0xF1, 0xFF] {
                let mut data = IDENTIFICATION_ANSWER;
                data[at] = value;
                let why = layout(What::Block(0xF0), &data).unwrap_err();
                assert!(why.contains("binary coded decimal"), "{at}: {why}");
            }
        }
        for at in [7, 8, 9, 14, 15, 16] {
            for value in [0x00, 0x1F, 0x7F, 0x80, 0xFF] {
                let mut data = IDENTIFICATION_ANSWER;
                data[at] = value;
                let why = layout(What::Block(0xF0), &data).unwrap_err();
                assert!(why.contains("not a printable character"), "{at}: {why}");
            }
        }
        // The answer to another block, or to another service, is not this block.
        let mut other = IDENTIFICATION_ANSWER;
        other[1] = 0xF5;
        assert!(layout(What::Block(0xF0), &other).is_err());
        other[..2].copy_from_slice(&[0xE6, 0xF0]);
        assert!(layout(What::Block(0xF0), &other).is_err());
    }

    #[test]
    fn the_software_part_number_block_is_records_of_twelve_bytes() {
        let record = |digit: u8, more: [u8; 4]| {
            let mut record = vec![0x00, 0x30, digit, 0x45, 0x67, b' ', b'A', b'A'];
            record.extend(more);
            record
        };
        let mut data = vec![0xF9, 0xF5];
        data.extend(record(0x12, [0x00, 0x00, 0xC0, 0x00]));
        data.extend(record(0x34, [0x00, 0x00, 0x40, 0x00]));
        data.extend(record(0x56, [0x00, 0xFE, 0x80, 0x00]));
        let decoded = layout(What::Block(0xF5), &data).unwrap();
        let head = "Software part numbers: 3 records. How many there are is not checked \
                    against anything: a frame lost from the answer shortens it without a \
                    sign (#147)";
        assert_eq!(
            decoded.lines(&shown()),
            [
                head,
                "  0030124567  AA, then 00 00 C0 00",
                "  0030344567  AA, then 00 00 40 00",
                "  0030564567  AA, then 00 FE 80 00",
            ]
        );
        assert_eq!(
            decoded.lines(&masked()),
            [
                head,
                "  ********** ***",
                "  ********** ***",
                "  ********** ***",
            ]
        );
        let json = decoded.json(&masked());
        assert_eq!(json["records"].as_array().unwrap().len(), 3);
        assert_eq!(json["length_checked"], false);
        assert_eq!(
            json["records"][0],
            json!({ "part_number": "**********", "revision": "***" })
        );
        assert_eq!(decoded.json(&shown())["records"][2]["then"], "00 FE 80 00");
        // One record.
        let one = layout(What::Block(0xF5), &data[..14]).unwrap();
        assert!(one.lines(&masked())[0].starts_with("Software part numbers: 1 record. "));
        // Refused: no record, and every length that is not a whole number of them.
        for length in 2..data.len() {
            assert_eq!(
                layout(What::Block(0xF5), &data[..length]).is_ok(),
                length > 2 && (length - 2) % 12 == 0,
                "{length}"
            );
        }
        // A record that is no part number refuses the whole block.
        let mut bad = data.clone();
        bad[2 + 12 + 3] = 0x4A;
        assert!(layout(What::Block(0xF5), &bad).is_err());
    }

    #[test]
    fn the_identity_block_gives_a_length_and_says_that_nothing_checks_it() {
        let mut identity = vec![0xF9, 0xFB];
        identity.extend(b"ZZZFAKEFAKEFAKEZZ\r\n and more");
        let decoded = layout(What::Block(0xFB), &identity).unwrap();
        assert_eq!(decoded, Layout::Identity { bytes: 28 });
        for privacy in [shown(), masked()] {
            let lines = decoded.lines(&privacy).join("\n");
            assert_eq!(
                lines,
                "Identity block: 28 bytes behind the block number. None of it is decoded: \
                 the public descriptions put a vehicle identification number in it. Its \
                 length is not checked against anything: a frame lost from the answer \
                 shortens it without a sign (#147)"
            );
            assert_eq!(
                decoded.json(&privacy),
                json!({ "kind": "identity", "bytes": 28, "length_checked": false })
            );
        }
        assert!(layout(What::Block(0xFB), &[0x7F, 0xB9, 0x12]).is_err());
        assert!(layout(What::Block(0xFB), &[0xF9, 0xFC, 0x00, 0x00]).is_err());
        // A block whose layout this tool does not have.
        for block in (0..=u8::MAX).filter(|block| ![0xF0, 0xF5, 0xFB, 0xFC].contains(block)) {
            let why = layout(What::Block(block), &[0xF9, block, 0x01]).unwrap_err();
            assert!(why.contains("no layout of block"), "{why}");
        }
    }

    #[test]
    fn the_configuration_block_is_held_against_its_own_checksum() {
        let block = configuration(b"abc");
        let decoded = layout(What::Block(0xFC), &block).unwrap();
        // The digest is of every byte behind the block number: the marker, the
        // checksum and the three bytes.
        let digest = sha256_hex(&block[2..]);
        assert_eq!(
            decoded,
            Layout::Configuration {
                bytes: 5,
                sha256: digest.clone()
            }
        );
        // Without identifiers shown: the length and that the checksum fits. No digest:
        // it is the same on every read of one vehicle's configuration.
        let privacy = masked();
        assert_eq!(
            decoded.lines(&privacy),
            [
                "Configuration block: 5 bytes behind the block number. No meaning is given \
                 to them. Its checksum fits its bytes, which does not show that it is \
                 whole: lost bytes that sum to nothing are not seen, and its length is not \
                 checked against anything: a frame lost from the answer shortens it \
                 without a sign (#147)"
            ]
        );
        assert!(privacy.masked_anything());
        assert_eq!(
            decoded.json(&masked()),
            json!({
                "kind": "configuration",
                "bytes": 5,
                "checksum_fits": true,
                "length_checked": false,
            })
        );
        // With them: the digest as well, with where it belongs.
        let lines = decoded.lines(&shown());
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[1],
            format!(
                "  SHA-256 {digest}. It stands for this vehicle's configuration: it stays \
                 under local/ and is never posted"
            )
        );
        assert_eq!(decoded.json(&shown())["sha256"], digest);
        // No byte of the block is printed either way.
        for privacy in [shown(), masked()] {
            assert!(!decoded.lines(&privacy).join("").contains("61 62"));
        }

        // Any one byte changed, the checksum or a byte it sums, is refused.
        for at in 3..block.len() {
            for flip in [0x01, 0x80, 0xFF] {
                let mut other = block.clone();
                other[at] ^= flip;
                let why = layout(What::Block(0xFC), &other).unwrap_err();
                assert!(
                    why.contains("the checksum of the configuration block does not fit"),
                    "{at}: {why}"
                );
            }
        }
        // A block that lost its end: every shorter length whose missing bytes do not
        // sum to nothing.
        let long = configuration(&(1..=60u8).collect::<Vec<u8>>());
        assert!(layout(What::Block(0xFC), &long).is_ok());
        for length in 4..long.len() {
            assert!(
                layout(What::Block(0xFC), &long[..length]).is_err(),
                "{length}"
            );
        }
        // Seven bytes lost from the middle, as with a frame that was not heard.
        let mut holed = long.clone();
        holed.drain(20..27);
        assert!(layout(What::Block(0xFC), &holed).is_err());
        // What the checksum cannot see: bytes that changed places, and lost bytes that
        // sum to nothing. A block that ends in a run of zero bytes fits its checksum
        // at every length down to the last byte that is not zero, so a block that
        // lost frames from that run is decoded, with another length and the statement
        // that nothing checks the length.
        let mut exchanged = block.clone();
        exchanged.swap(4, 5);
        assert!(layout(What::Block(0xFC), &exchanged).is_ok());
        let mut tail = (1..=40u8).collect::<Vec<u8>>();
        tail.extend([0x00; 21]);
        let zeros = configuration(&tail);
        for lost in 0..=21 {
            let short = &zeros[..zeros.len() - lost];
            let decoded = layout(What::Block(0xFC), short).unwrap();
            assert!(
                matches!(decoded, Layout::Configuration { bytes, .. } if bytes == 63 - lost),
                "{lost}"
            );
            let line = &decoded.lines(&masked())[0];
            assert!(
                line.contains("lost bytes that sum to nothing are not seen")
                    && line.contains("its length is not checked against anything"),
                "{line}"
            );
            assert_eq!(decoded.json(&masked())["length_checked"], false);
        }
        assert!(layout(What::Block(0xFC), &zeros[..zeros.len() - 22]).is_err());
        // Two whole frames of seven bytes lost from the middle of that run.
        let mut holed = zeros.clone();
        holed.drain(46..60);
        assert!(layout(What::Block(0xFC), &holed).is_ok());
        // A block with no byte for the checksum to sum is not held against anything,
        // and is refused: a checksum of 00 fits nothing as well as it fits no bytes.
        for short in [
            &[0xF9, 0xFC][..],
            &[0xF9, 0xFC, 0x00],
            &[0xF9, 0xFC, 0x8C, 0x00],
            &[0xF9, 0xFC, 0x77, 0x01],
        ] {
            let why = layout(What::Block(0xFC), short).unwrap_err();
            assert!(
                why.contains("there is nothing to hold the checksum against"),
                "{why}"
            );
        }
        assert!(layout(What::Block(0xFC), &[0xF9, 0xFC, 0x8C, 0x05, 0x05]).is_ok());
        assert!(layout(What::Block(0xFC), &[0xF9, 0xFC, 0x8C, 0x00, 0x05]).is_err());
        assert!(layout(What::Block(0xFC), &[0x7F, 0xB9, 0x12]).is_err());
    }

    /// Data of an identifier in which identifiers stand in ways a rule for runs of
    /// text does not find: a part number in the identification layout, a vehicle
    /// identification number split by a zero byte and by a line end, a run of seven
    /// characters, text of two bytes to a character, and a serial number in binary.
    pub(crate) fn identifying_data() -> Vec<(&'static str, Vec<u8>, Vec<&'static str>)> {
        let wide: Vec<u8> = b"ZZZFAKE".iter().flat_map(|byte| [*byte, 0x00]).collect();
        vec![
            (
                "a part number",
                vec![0x00, 0x12, 0x34, 0x56, 0x78, b' ', b' ', b'A'],
                vec!["12 34 56 78", "0012345678"],
            ),
            (
                "a number split by a zero byte",
                b"ZZZFAKE\x00FAKEFAKEZZ".to_vec(),
                vec!["FAKE", "46 41 4B 45"],
            ),
            (
                "a number split by a line end",
                b"ZZZFAKE\r\nFAKEFAKEZZ".to_vec(),
                vec!["FAKE", "46 41 4B 45"],
            ),
            (
                "seven characters",
                b"\x01SERIAL7\x02".to_vec(),
                vec!["SERIAL7", "53 45 52 49 41 4C 37"],
            ),
            (
                "text of two bytes to a character",
                wide,
                vec!["5A 00 5A 00", "46 00 41 00"],
            ),
            (
                "a serial number in binary",
                vec![0xDE, 0xAD, 0xBE, 0xEF, 0x12, 0x34],
                vec!["DE AD BE EF", "DEADBEEF"],
            ),
        ]
    }

    #[test]
    fn the_data_of_an_identifier_is_a_length_and_bytes_only_when_asked() {
        let decoded = layout(What::Identifier(0x007E), &[0xE6, 0x00, 0x7E, 0x03, 0xF2]).unwrap();
        assert_eq!(decoded, Layout::Data(vec![0x03, 0xF2]));
        let unchecked = "The length is not checked against anything: a frame lost from the \
                         answer shortens it without a sign (#147)";
        let privacy = masked();
        assert_eq!(
            decoded.lines(&privacy),
            [format!("Data: 2 bytes. {unchecked}")]
        );
        assert!(privacy.masked_anything());
        assert_eq!(
            decoded.json(&masked()),
            json!({ "kind": "data", "bytes": 2, "length_checked": false })
        );
        assert_eq!(
            decoded.lines(&shown()),
            [format!("Data: 2 bytes: 03 F2. {unchecked}")]
        );
        assert_eq!(decoded.json(&shown())["data"], "03 F2");
        // No data is no data, and nothing is withheld of it.
        let empty = layout(What::Identifier(0x007E), &[0xE6, 0x00, 0x7E]).unwrap();
        let privacy = masked();
        assert_eq!(
            empty.lines(&privacy),
            [format!("Data: 0 bytes. {unchecked}")]
        );
        assert!(!privacy.masked_anything());
        // Whatever the data is, none of it is printed unless asked.
        for (name, data, needles) in identifying_data() {
            let mut answer = vec![0xE6, 0x01, 0x00];
            answer.extend(&data);
            let decoded = layout(What::Identifier(0x0100), &answer).unwrap();
            let text = decoded.lines(&masked()).join("\n");
            let json = decoded.json(&masked());
            assert!(json.get("data").is_none(), "{name}");
            let json = json.to_string();
            assert_eq!(
                text,
                format!("Data: {} bytes. {unchecked}", data.len()),
                "{name}"
            );
            for needle in &needles {
                assert!(!text.contains(needle), "{name}: {needle}");
                assert!(!json.contains(needle), "{name}: {needle}");
            }
            assert!(
                decoded.lines(&shown())[0].contains(&crate::device::hex(&data)),
                "{name}"
            );
        }
        // The answer to another identifier, a negative answer and a short one.
        for bad in [
            &[0xE6, 0x00, 0x7F, 0x03, 0xF2][..],
            &[0xE6, 0x00],
            &[0x7F, 0xA6, 0x12],
            &[0xF9, 0x00, 0x7E],
            &[],
        ] {
            assert!(layout(What::Identifier(0x007E), bad).is_err(), "{bad:02X?}");
        }
    }

    #[test]
    fn a_negative_answer_is_seven_f_the_service_and_one_code() {
        assert_eq!(negative(&[0x7F, 0xB9, 0x12], 0xB9), Some(0x12));
        assert_eq!(negative(&[0x7F, 0xAE, 0x00], 0xAE), Some(0x00));
        for other in [
            &[0x7F, 0xB9][..],
            &[0x7F, 0xB9, 0x12, 0x00],
            &[0x7F, 0xAE, 0x12],
            &[0x7E, 0xB9, 0x12],
            &[0xF9, 0xB9, 0x12],
            &[],
        ] {
            assert_eq!(negative(other, 0xB9), None, "{other:02X?}");
        }
    }

    #[test]
    fn the_meanings_file_is_asked_only_about_an_answer_its_layout_has_read() {
        let meanings = crate::meanings::Meanings::from_json(
            &crate::meanings::tests::example().to_string(),
            "local/data/meanings.json",
            obdkit_stn::Framing::VolvoP1,
        )
        .unwrap();
        let read = |what: What| Read { unit: 0x50, what };
        // Without a file, the layout alone, as before.
        let codes = [0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00];
        let bare = decode(&read(What::TroubleCodes), &codes, None).unwrap();
        assert_eq!(bare.lines(&masked()), ["Trouble codes: E003"]);
        assert!(bare.json(&masked()).get("local").is_none());
        assert_eq!(bare.refused_by_the_file(), None);
        // With one, the layout's lines first and unchanged, then the file's.
        let with = decode(&read(What::TroubleCodes), &codes, Some(&meanings)).unwrap();
        assert_eq!(
            with.lines(&masked()),
            [
                "Trouble codes: E003",
                "From local/data/meanings.json, the pinned file (not from this tool):",
                "  E003: Made-up fault one [source `made-up`, unverified]",
            ]
        );
        let json = with.json(&masked());
        assert_eq!(json["codes"], json!(["E003"]));
        assert_eq!(json["local"]["kind"], "trouble_code_texts");
        // The configuration block: its bytes behind the block number go to the file.
        let block = configuration(&[0x01, 0x10, 0x2A, 0xDE, 0x00, 0x00]);
        let decoded = decode(&read(What::Block(0xFC)), &block, Some(&meanings)).unwrap();
        let lines = decoded.lines(&masked());
        assert!(
            lines[0].starts_with("Configuration block: 8 bytes"),
            "{lines:?}"
        );
        assert_eq!(
            lines[2],
            "  Byte 2: Made-up option = 01: Fitted [source `made-up`, unverified]"
        );
        assert_eq!(decoded.refused_by_the_file(), None);
        // A block that the layout refuses is not given to the file: the reason is the
        // layout's.
        let mut damaged = block.clone();
        damaged[5] ^= 0x01;
        let why = decode(&read(What::Block(0xFC)), &damaged, Some(&meanings)).unwrap_err();
        assert!(
            why.contains("checksum of the configuration block does not fit"),
            "{why}"
        );
        // A block the layout reads and the file does not fit: the layout stands, and
        // the file's refusal is said with it.
        let long = configuration(&[0x01; 7]);
        let decoded = decode(&read(What::Block(0xFC)), &long, Some(&meanings)).unwrap();
        assert!(decoded
            .refused_by_the_file()
            .unwrap()
            .starts_with("block FC of unit 50 has 9 bytes behind the block number"));
        let lines = decoded.lines(&masked());
        assert!(
            lines[0].starts_with("Configuration block: 9 bytes"),
            "{lines:?}"
        );
        assert!(
            lines[1].starts_with("Not decoded by local/data/meanings.json: "),
            "{lines:?}"
        );
        assert!(decoded.json(&masked())["local"]["not_decoded"].is_string());
        // What the file has nothing for: other blocks, an identifier, another unit.
        for (what, data) in [
            (What::Block(0xF0), IDENTIFICATION_ANSWER.to_vec()),
            (What::Identifier(0x0100), vec![0xE6, 0x01, 0x00, 0x05]),
        ] {
            let decoded = decode(&read(what), &data, Some(&meanings)).unwrap();
            assert_eq!(
                decoded.lines(&masked()).last().unwrap(),
                "local/data/meanings.json gives no meaning for this read"
            );
        }
        let other = Read {
            unit: 0x51,
            what: What::Block(0xFC),
        };
        let decoded = decode(&other, &block, Some(&meanings)).unwrap();
        assert_eq!(decoded.json(&masked())["local"]["kind"], "nothing");
    }

    #[test]
    fn a_reason_for_not_decoding_quotes_nothing_of_the_answer() {
        // Answers full of a byte that would show if it were quoted.
        let filled = |start: &[u8], length: usize| {
            let mut data = start.to_vec();
            data.resize(length, 0xDD);
            data
        };
        let reasons = [
            layout(What::TroubleCodes, &filled(&[0xEE, 0x1B], 5)).unwrap_err(),
            layout(What::Block(0xF0), &filled(&[0xF9, 0xF0], 17)).unwrap_err(),
            layout(What::Block(0xF0), &filled(&[0xF9, 0xF0], 12)).unwrap_err(),
            layout(What::Block(0xF5), &filled(&[0xF9, 0xF5], 14)).unwrap_err(),
            layout(What::Block(0xF5), &filled(&[0xF9, 0xF5], 9)).unwrap_err(),
            layout(What::Block(0xFB), &filled(&[0xDD], 9)).unwrap_err(),
            layout(What::Block(0xFC), &filled(&[0xF9, 0xFC], 9)).unwrap_err(),
            layout(What::Block(0xFC), &filled(&[0xF9, 0xFC], 3)).unwrap_err(),
            layout(What::Identifier(0x0100), &filled(&[0xDD], 9)).unwrap_err(),
        ];
        for reason in reasons {
            assert!(!reason.contains("DD"), "{reason}");
        }
    }
}
