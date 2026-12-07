//! What the joined answer to a raw read holds, by the layout that public descriptions
//! of the framing give (`docs/raw-can.md`, section 5, has the sources).
//!
//! Only layout is written down here: where a trouble code and its status byte stand,
//! where a part number in binary coded decimal and its revision characters stand, how
//! long a record is. What the bytes of the identity block and of the configuration
//! block mean, texts for trouble codes and the meaning of status bits are not tracked
//! (`docs/write-gate.md`, decision D7): the identity block is reported as a length, the
//! configuration block as a length and a digest, a trouble code as its number and a
//! status byte as bits.
//!
//! An answer that is not laid out as described is not decoded. Nothing is taken from a
//! part of it.

use crate::digest::sha256_hex;
use crate::privacy::Privacy;
use crate::rawread::What;
use serde_json::{json, Value as Json};

/// The answer service of a read of trouble codes, then the sub-function that was asked.
const TROUBLE_CODES_ANSWER: u8 = 0xEE;
const LIST: u8 = 0x1B;
const WITH_STATUS: u8 = 0x31;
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
/// The one status byte a public capture shows with a trouble code, and what that
/// capture's description calls the code.
const STATUS_IN_A_PUBLIC_CAPTURE: u8 = 0x11;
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

/// What a joined answer holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// The list of trouble codes, and how many bytes follow its end.
    Codes {
        codes: Vec<u16>,
        after_the_end: usize,
    },
    /// One trouble code with its status byte.
    CodeWithStatus { code: u16, status: u8 },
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
    /// The configuration block: its length and the digest of its bytes.
    Configuration { bytes: usize, sha256: String },
    /// The data of an identifier.
    Data(Vec<u8>),
}

/// The bytes of a status byte, most significant first, in two groups of four.
fn bits(status: u8) -> String {
    format!("{:04b} {:04b}", status >> 4, status & 0x0F)
}

/// What is said about a status byte: its bits, and that their meaning is not confirmed.
fn status_note(status: u8) -> String {
    let unconfirmed = "What its bits mean is not confirmed";
    if status == STATUS_IN_A_PUBLIC_CAPTURE {
        format!(
            "{status:02X} is the value one public capture shows, with a code it calls \
             confirmed. {unconfirmed}"
        )
    } else {
        format!("{unconfirmed}: no public capture shows this value")
    }
}

/// Reads the joined answer `data` to the read `what`: the service byte of the answer
/// and what follows it.
pub(crate) fn decode(what: What, data: &[u8]) -> Result<Decoded, String> {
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
                    return Ok(Decoded::Codes {
                        codes: list,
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
            Ok(Decoded::Codes {
                codes: list,
                after_the_end: 0,
            })
        }
        What::TroubleCodesWithStatus => {
            let rest = after(data, &[TROUBLE_CODES_ANSWER, WITH_STATUS])?;
            match rest {
                [high, low, status] => Ok(Decoded::CodeWithStatus {
                    code: u16::from_be_bytes([*high, *low]),
                    status: *status,
                }),
                _ => Err(format!(
                    "the one public description of this answer shows a code of two bytes \
                     and one status byte, and this answer has {} bytes there. How any \
                     other number of bytes is laid out is not described",
                    rest.len()
                )),
            }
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
                    Ok(Decoded::Identification {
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
                        .map(Decoded::PartNumbers)
                }
                IDENTITY => Ok(Decoded::Identity { bytes: rest.len() }),
                CONFIGURATION => Ok(Decoded::Configuration {
                    bytes: rest.len(),
                    sha256: sha256_hex(rest),
                }),
                _ => Err(format!(
                    "no layout of block {block:02X} is known to this tool"
                )),
            }
        }
        What::Identifier(identifier) => {
            let [high, low] = identifier.to_be_bytes();
            let rest = after(data, &[IDENTIFIER_ANSWER, high, low])?;
            Ok(Decoded::Data(rest.to_vec()))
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

/// The service and the code of a negative answer of the unit to `service`: a message of
/// exactly `7F`, that service and one byte.
pub(crate) fn negative(data: &[u8], service: u8) -> Option<u8> {
    match data {
        [NEGATIVE_ANSWER, asked, code] if *asked == service => Some(*code),
        _ => None,
    }
}

impl Decoded {
    /// The lines of a report, without indentation.
    pub(crate) fn lines(&self, privacy: &Privacy) -> Vec<String> {
        match self {
            Decoded::Codes {
                codes,
                after_the_end,
            } => {
                let mut lines = vec![if codes.is_empty() {
                    "Trouble codes: none".to_owned()
                } else {
                    let codes: Vec<String> =
                        codes.iter().map(|code| format!("{code:04X}")).collect();
                    format!("Trouble codes: {}", codes.join(", "))
                }];
                if *after_the_end > 0 {
                    lines.push(format!(
                        "{after_the_end} bytes follow the end of the list. No public \
                         description says what they are"
                    ));
                }
                lines
            }
            Decoded::CodeWithStatus { code, status } => vec![format!(
                "Trouble code {code:04X}, status {status:02X} (bits {}). {}",
                bits(*status),
                status_note(*status)
            )],
            Decoded::Identification {
                complete,
                diagnostic,
            } => vec![
                format!("Part number: {}", complete.text(privacy)),
                format!("Diagnostic part number: {}", diagnostic.text(privacy)),
            ],
            Decoded::PartNumbers(records) => {
                let mut lines = vec![format!(
                    "Software part numbers: {} {}",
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
            Decoded::Identity { bytes } => vec![format!(
                "Identity block: {bytes} bytes behind the block number. Nothing of it is \
                 decoded or shown: the public descriptions put a vehicle identification \
                 number in it"
            )],
            Decoded::Configuration { bytes, sha256 } => vec![format!(
                "Configuration block: {bytes} bytes behind the block number, SHA-256 \
                 {sha256}. No meaning is given to its bytes"
            )],
            Decoded::Data(data) => vec![format!(
                "Data: {} {}{}",
                data.len(),
                crate::listen::plural(data.len(), "byte"),
                if data.is_empty() {
                    String::new()
                } else {
                    format!(": {}", privacy.hex(data))
                }
            )],
        }
    }

    /// The same for `--json`.
    pub(crate) fn json(&self, privacy: &Privacy) -> Json {
        match self {
            Decoded::Codes {
                codes,
                after_the_end,
            } => {
                let codes: Vec<String> = codes.iter().map(|code| format!("{code:04X}")).collect();
                json!({
                    "kind": "trouble_codes",
                    "codes": codes,
                    "bytes_after_the_end": after_the_end,
                })
            }
            Decoded::CodeWithStatus { code, status } => json!({
                "kind": "trouble_code_with_status",
                "code": format!("{code:04X}"),
                "status": format!("{status:02X}"),
                "status_bits": format!("{status:08b}"),
                "status_note": status_note(*status),
            }),
            Decoded::Identification {
                complete,
                diagnostic,
            } => json!({
                "kind": "identification",
                "part_number": privacy.serial(&complete.digits),
                "revision": privacy.serial(&complete.revision),
                "diagnostic_part_number": privacy.serial(&diagnostic.digits),
                "diagnostic_revision": privacy.serial(&diagnostic.revision),
            }),
            Decoded::PartNumbers(records) => {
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
                json!({ "kind": "software_part_numbers", "records": records })
            }
            Decoded::Identity { bytes } => json!({ "kind": "identity", "bytes": bytes }),
            Decoded::Configuration { bytes, sha256 } => json!({
                "kind": "configuration",
                "bytes": bytes,
                "sha256": sha256,
            }),
            Decoded::Data(data) => json!({
                "kind": "data",
                "bytes": data.len(),
                "data": privacy.hex(data),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn a_list_of_trouble_codes_ends_at_its_terminator_or_at_the_end_of_the_message() {
        let codes = |data: &[u8]| decode(What::TroubleCodes, data);
        let list = |codes: &[u16], after_the_end: usize| {
            Ok(Decoded::Codes {
                codes: codes.to_vec(),
                after_the_end,
            })
        };
        // A unit with none: the answer of one frame counts the service and the
        // sub-function and nothing else.
        assert_eq!(codes(&[0xEE, 0x1B]), list(&[], 0));
        assert_eq!(codes(&[0xEE, 0x1B, 0x00, 0x00]), list(&[], 0));
        assert_eq!(
            codes(&[0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00]),
            list(&[0xE003], 0)
        );
        assert_eq!(
            codes(&[0xEE, 0x1B, 0xE0, 0x03, 0x12, 0x00, 0x00, 0x00]),
            list(&[0xE003, 0x1200], 0)
        );
        // The capture in the public description: bytes follow the end of the list.
        let mut long = vec![0xEE, 0x1B, 0xE0, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        long.extend([0xFF; 9]);
        assert_eq!(codes(&long), list(&[0xE003], 13));
        // No terminator: the list ends with the message, if the bytes come out even.
        assert_eq!(codes(&[0xEE, 0x1B, 0xE0, 0x03]), list(&[0xE003], 0));
        // A byte left over after the terminator is counted, not read.
        assert_eq!(codes(&[0xEE, 0x1B, 0x00, 0x00, 0x2A]), list(&[], 1));
        // Refused: a byte left over with no terminator, another sub-function, another
        // service, a negative answer, and nothing.
        for bad in [
            &[0xEE, 0x1B, 0x2A][..],
            &[0xEE, 0x1B, 0xE0, 0x03, 0x12],
            &[0xEE, 0x31, 0xE0, 0x03, 0x11],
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
            assert_eq!(codes(&[0xEE, 0x1B, high, low, 0, 0]), list(&[code], 0));
        }
    }

    #[test]
    fn a_trouble_code_with_its_status_is_decoded_only_in_the_one_layout_that_is_described() {
        let status = |data: &[u8]| decode(What::TroubleCodesWithStatus, data);
        assert_eq!(
            status(&[0xEE, 0x31, 0xE0, 0x03, 0x11]),
            Ok(Decoded::CodeWithStatus {
                code: 0xE003,
                status: 0x11
            })
        );
        // Every other number of bytes behind the sub-function is not decoded.
        for length in (0..=40).filter(|length| *length != 3) {
            let mut data = vec![0xEE, 0x31];
            data.extend(std::iter::repeat_n(0x11, length));
            let why = status(&data).unwrap_err();
            assert!(why.contains(&format!("has {length} bytes there")), "{why}");
            // The reason quotes no byte of the answer.
            assert!(!why.contains("11 11"), "{why}");
        }
        for bad in [
            &[0xEE, 0x1B, 0xE0, 0x03, 0x11][..],
            &[0xEE],
            &[0x7F, 0xAE, 0x12],
            &[],
        ] {
            assert!(status(bad).is_err(), "{bad:02X?}");
        }
        // Every status byte is shown as its bits, and one of them is named as seen.
        for value in 0..=u8::MAX {
            let decoded = status(&[0xEE, 0x31, 0xE0, 0x03, value]).unwrap();
            let lines = decoded.lines(&masked());
            assert_eq!(lines.len(), 1);
            let expected = format!(
                "Trouble code E003, status {value:02X} (bits {:04b} {:04b}). ",
                value >> 4,
                value & 0x0F
            );
            assert!(lines[0].starts_with(&expected), "{}", lines[0]);
            assert!(lines[0].contains("What its bits mean is not confirmed"));
            assert_eq!(
                lines[0].contains("is the value one public capture shows"),
                value == 0x11
            );
            assert_eq!(
                lines[0].contains("no public capture shows this value"),
                value != 0x11
            );
            let json = decoded.json(&masked());
            assert_eq!(json["status_bits"], format!("{value:08b}"));
            assert_eq!(json["status"], format!("{value:02X}"));
            assert_eq!(json["code"], "E003");
        }
    }

    #[test]
    fn the_identification_block_is_two_part_numbers_masked_unless_asked() {
        let decoded = decode(What::Block(0xF0), &IDENTIFICATION_ANSWER).unwrap();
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
                decode(What::Block(0xF0), &data).is_ok(),
                length == 17,
                "{length}"
            );
        }
        for at in [2, 3, 4, 5, 6, 10, 11, 12, 13] {
            for value in [0x0A, 0xA0, 0x1F, 0xF1, 0xFF] {
                let mut data = IDENTIFICATION_ANSWER;
                data[at] = value;
                let why = decode(What::Block(0xF0), &data).unwrap_err();
                assert!(why.contains("binary coded decimal"), "{at}: {why}");
            }
        }
        for at in [7, 8, 9, 14, 15, 16] {
            for value in [0x00, 0x1F, 0x7F, 0x80, 0xFF] {
                let mut data = IDENTIFICATION_ANSWER;
                data[at] = value;
                let why = decode(What::Block(0xF0), &data).unwrap_err();
                assert!(why.contains("not a printable character"), "{at}: {why}");
            }
        }
        // The answer to another block, or to another service, is not this block.
        let mut other = IDENTIFICATION_ANSWER;
        other[1] = 0xF5;
        assert!(decode(What::Block(0xF0), &other).is_err());
        other[..2].copy_from_slice(&[0xE6, 0xF0]);
        assert!(decode(What::Block(0xF0), &other).is_err());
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
        let decoded = decode(What::Block(0xF5), &data).unwrap();
        assert_eq!(
            decoded.lines(&shown()),
            [
                "Software part numbers: 3 records",
                "  0030124567  AA, then 00 00 C0 00",
                "  0030344567  AA, then 00 00 40 00",
                "  0030564567  AA, then 00 FE 80 00",
            ]
        );
        assert_eq!(
            decoded.lines(&masked()),
            [
                "Software part numbers: 3 records",
                "  ********** ***",
                "  ********** ***",
                "  ********** ***",
            ]
        );
        let json = decoded.json(&masked());
        assert_eq!(json["records"].as_array().unwrap().len(), 3);
        assert_eq!(
            json["records"][0],
            json!({ "part_number": "**********", "revision": "***" })
        );
        assert_eq!(decoded.json(&shown())["records"][2]["then"], "00 FE 80 00");
        // One record.
        let one = decode(What::Block(0xF5), &data[..14]).unwrap();
        assert_eq!(one.lines(&masked())[0], "Software part numbers: 1 record");
        // Refused: no record, and every length that is not a whole number of them.
        for length in 2..data.len() {
            assert_eq!(
                decode(What::Block(0xF5), &data[..length]).is_ok(),
                length > 2 && (length - 2) % 12 == 0,
                "{length}"
            );
        }
        // A record that is no part number refuses the whole block.
        let mut bad = data.clone();
        bad[2 + 12 + 3] = 0x4A;
        assert!(decode(What::Block(0xF5), &bad).is_err());
    }

    #[test]
    fn the_identity_and_the_configuration_block_give_a_length_and_nothing_of_their_bytes() {
        let mut identity = vec![0xF9, 0xFB];
        identity.extend(b"ZZZFAKEFAKEFAKEZZ\r\n and more");
        let decoded = decode(What::Block(0xFB), &identity).unwrap();
        assert_eq!(decoded, Decoded::Identity { bytes: 28 });
        for privacy in [shown(), masked()] {
            let lines = decoded.lines(&privacy).join("\n");
            assert!(
                lines.starts_with("Identity block: 28 bytes behind the block number."),
                "{lines}"
            );
            assert!(
                !lines.contains("FAKE") && !lines.contains("46 41"),
                "{lines}"
            );
            assert_eq!(
                decoded.json(&privacy),
                json!({ "kind": "identity", "bytes": 28 })
            );
        }
        let mut configuration = vec![0xF9, 0xFC];
        configuration.extend(b"abc");
        let decoded = decode(What::Block(0xFC), &configuration).unwrap();
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            decoded.lines(&masked()),
            [format!(
                "Configuration block: 3 bytes behind the block number, SHA-256 {digest}. No \
                 meaning is given to its bytes"
            )]
        );
        assert_eq!(
            decoded.json(&masked()),
            json!({ "kind": "configuration", "bytes": 3, "sha256": digest })
        );
        // One byte changed gives another digest, and no byte is printed either way.
        configuration[4] ^= 0x01;
        let other = decode(What::Block(0xFC), &configuration).unwrap();
        assert_ne!(other, decoded);
        assert!(!other.lines(&shown()).join("").contains("61 62"));
        // An empty block has a length of none and the digest of nothing.
        assert_eq!(
            decode(What::Block(0xFC), &[0xF9, 0xFC]).unwrap(),
            Decoded::Configuration {
                bytes: 0,
                sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into()
            }
        );
        // A block whose layout this tool does not have, and an answer to another block.
        for block in (0..=u8::MAX).filter(|block| ![0xF0, 0xF5, 0xFB, 0xFC].contains(block)) {
            let why = decode(What::Block(block), &[0xF9, block, 0x01]).unwrap_err();
            assert!(why.contains("no layout of block"), "{why}");
        }
        assert!(decode(What::Block(0xFC), &identity).is_err());
        assert!(decode(What::Block(0xFB), &[0x7F, 0xB9, 0x12]).is_err());
    }

    #[test]
    fn the_data_of_an_identifier_is_bytes_with_text_in_it_masked() {
        let decoded = decode(What::Identifier(0x007E), &[0xE6, 0x00, 0x7E, 0x03, 0xF2]).unwrap();
        assert_eq!(decoded, Decoded::Data(vec![0x03, 0xF2]));
        assert_eq!(decoded.lines(&masked()), ["Data: 2 bytes: 03 F2"]);
        assert_eq!(
            decoded.json(&masked()),
            json!({ "kind": "data", "bytes": 2, "data": "03 F2" })
        );
        let empty = decode(What::Identifier(0x007E), &[0xE6, 0x00, 0x7E]).unwrap();
        assert_eq!(empty.lines(&masked()), ["Data: 0 bytes"]);
        // A run of text is masked like text in any record.
        let mut text = vec![0xE6, 0x01, 0x00, 0x05];
        text.extend(b"SERIAL123");
        let decoded = decode(What::Identifier(0x0100), &text).unwrap();
        let privacy = masked();
        assert_eq!(
            decoded.lines(&privacy),
            ["Data: 10 bytes: 05 ** ** ** ** ** ** ** ** **"]
        );
        assert!(privacy.masked_anything());
        assert_eq!(
            decoded.lines(&shown()),
            ["Data: 10 bytes: 05 53 45 52 49 41 4C 31 32 33"]
        );
        // The answer to another identifier, a negative answer and a short one.
        for bad in [
            &[0xE6, 0x00, 0x7F, 0x03, 0xF2][..],
            &[0xE6, 0x00],
            &[0x7F, 0xA6, 0x12],
            &[0xF9, 0x00, 0x7E],
            &[],
        ] {
            assert!(decode(What::Identifier(0x007E), bad).is_err(), "{bad:02X?}");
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
    fn a_reason_for_not_decoding_quotes_nothing_of_the_answer() {
        // Answers full of a byte that would show if it were quoted.
        let filled = |start: &[u8], length: usize| {
            let mut data = start.to_vec();
            data.resize(length, 0xDD);
            data
        };
        let reasons = [
            decode(What::TroubleCodes, &filled(&[0xEE, 0x1B], 5)).unwrap_err(),
            decode(What::TroubleCodesWithStatus, &filled(&[0xEE, 0x31], 9)).unwrap_err(),
            decode(What::Block(0xF0), &filled(&[0xF9, 0xF0], 17)).unwrap_err(),
            decode(What::Block(0xF0), &filled(&[0xF9, 0xF0], 12)).unwrap_err(),
            decode(What::Block(0xF5), &filled(&[0xF9, 0xF5], 14)).unwrap_err(),
            decode(What::Block(0xF5), &filled(&[0xF9, 0xF5], 9)).unwrap_err(),
            decode(What::Block(0xFB), &filled(&[0xDD], 9)).unwrap_err(),
            decode(What::Identifier(0x0100), &filled(&[0xDD], 9)).unwrap_err(),
        ];
        for reason in reasons {
            assert!(!reason.contains("DD"), "{reason}");
        }
    }
}
