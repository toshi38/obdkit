//! Keeping vehicle identification numbers and serial numbers out of output.
//!
//! They are personal data. Everything the tool prints that can hold one goes through a
//! [`Privacy`], which masks it unless the person asked to see identifiers in full.
//!
//! What is masked:
//!
//! - a vehicle identification number: everything after its first three characters, the
//!   world manufacturer identifier;
//! - the adapter's serial number, and the part of a serial device path after
//!   `usbserial-`, which is that serial number: all of it;
//! - the data of the UDS identifiers F190 (the vehicle identification number, after its
//!   first three bytes) and F18C (the control unit's serial number, all of it);
//! - in any other bytes that are printed (records, messages set aside, messages quoted in
//!   errors): every run of eight or more printable characters, after its first three.
//!   Such a run may be an identification or serial number stored under an identifier of
//!   the manufacturer's own. It may as well be a part number: the bytes do not say.

use obdkit_diag::AnswerFault;
use std::cell::Cell;

/// How many characters of a vehicle identification number are shown: the world
/// manufacturer identifier.
const SHOWN: usize = 3;
/// The shortest run of printable characters that is masked.
const TEXT_RUN: usize = 8;
/// UDS data identifier of the vehicle identification number.
const DID_VIN: u16 = 0xF190;
/// UDS data identifier of the control unit's serial number.
const DID_ECU_SERIAL: u16 = 0xF18C;

/// Masks identifiers and remembers whether it masked anything.
#[derive(Debug)]
pub struct Privacy {
    show: bool,
    masked: Cell<bool>,
}

impl Privacy {
    /// `show` prints identifiers in full.
    pub fn new(show: bool) -> Privacy {
        Privacy {
            show,
            masked: Cell::new(false),
        }
    }

    /// Whether identifiers are printed in full.
    pub fn shows_identifiers(&self) -> bool {
        self.show
    }

    /// Whether anything has been masked so far.
    pub fn masked_anything(&self) -> bool {
        self.masked.get()
    }

    /// A vehicle identification number: its first three characters, then one `*` for each
    /// of the others.
    pub fn vin(&self, vin: &str) -> String {
        self.text(vin, SHOWN)
    }

    /// A serial number: one `*` for each character.
    pub fn serial(&self, serial: &str) -> String {
        self.text(serial, 0)
    }

    /// A serial device path. The part after `usbserial-` is the adapter's serial number.
    pub fn port(&self, path: &str) -> String {
        const MARK: &str = "usbserial-";
        match path.rfind(MARK) {
            Some(at) => {
                let (shown, serial) = path.split_at(at + MARK.len());
                format!("{shown}{}", self.serial(serial))
            }
            None => path.to_owned(),
        }
    }

    fn text(&self, text: &str, shown: usize) -> String {
        if self.show {
            return text.to_owned();
        }
        let mut masked = false;
        let out = text
            .chars()
            .enumerate()
            .map(|(at, character)| {
                if at < shown {
                    character
                } else {
                    masked = true;
                    '*'
                }
            })
            .collect();
        if masked {
            self.masked.set(true);
        }
        out
    }

    /// Bytes as hex digits separated by spaces, with masked bytes as `**`.
    pub fn hex(&self, bytes: &[u8]) -> String {
        self.render_hex(bytes, &self.runs(bytes))
    }

    /// Bytes as text when every byte is a printable character, with masked ones as `*`.
    pub fn printable(&self, bytes: &[u8]) -> Option<String> {
        self.render_text(bytes, &self.runs(bytes))
    }

    /// The record of UDS data identifier `identifier` as hex.
    pub fn record_hex(&self, identifier: u16, data: &[u8]) -> String {
        self.render_hex(data, &self.record_mask(identifier, data))
    }

    /// The record of UDS data identifier `identifier` as text, when it is all printable.
    pub fn record_text(&self, identifier: u16, data: &[u8]) -> Option<String> {
        self.render_text(data, &self.record_mask(identifier, data))
    }

    fn record_mask(&self, identifier: u16, data: &[u8]) -> Vec<bool> {
        let shown = match identifier {
            DID_VIN => SHOWN,
            DID_ECU_SERIAL => 0,
            _ => return self.runs(data),
        };
        if self.show {
            return vec![false; data.len()];
        }
        let mask: Vec<bool> = (0..data.len()).map(|at| at >= shown).collect();
        self.note(&mask);
        mask
    }

    /// Which bytes to mask: every run of [`TEXT_RUN`] or more printable characters, after
    /// its first [`SHOWN`].
    fn runs(&self, bytes: &[u8]) -> Vec<bool> {
        let mut mask = vec![false; bytes.len()];
        if self.show {
            return mask;
        }
        let mut start = 0;
        while start < bytes.len() {
            let length = bytes[start..]
                .iter()
                .take_while(|byte| is_printable(**byte))
                .count();
            if length >= TEXT_RUN {
                for flag in &mut mask[start + SHOWN..start + length] {
                    *flag = true;
                }
            }
            start += length.max(1);
        }
        self.note(&mask);
        mask
    }

    fn note(&self, mask: &[bool]) {
        if mask.contains(&true) {
            self.masked.set(true);
        }
    }

    fn render_hex(&self, bytes: &[u8], mask: &[bool]) -> String {
        bytes
            .iter()
            .zip(mask)
            .map(|(byte, masked)| {
                if *masked {
                    "**".to_owned()
                } else {
                    format!("{byte:02X}")
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn render_text(&self, bytes: &[u8], mask: &[bool]) -> Option<String> {
        if bytes.is_empty() || !bytes.iter().all(|byte| is_printable(*byte)) {
            return None;
        }
        Some(
            bytes
                .iter()
                .zip(mask)
                .map(|(byte, masked)| if *masked { '*' } else { char::from(*byte) })
                .collect(),
        )
    }

    /// An error of the diagnostic services layer in words. A message it quotes is masked
    /// like any other bytes.
    pub fn diag_error(&self, error: &obdkit_diag::Error) -> String {
        match error {
            obdkit_diag::Error::BadAnswer {
                service,
                fault,
                response,
            } => {
                let fault = match fault {
                    AnswerFault::SecondAnswer { first } => {
                        format!("a second answer, after {}", self.hex(first))
                    }
                    other => other.to_string(),
                };
                format!(
                    "service {service:02X}: {fault} (received: {})",
                    self.hex(response)
                )
            }
            // The other errors quote no message.
            other => other.to_string(),
        }
    }
}

fn is_printable(byte: u8) -> bool {
    (0x20..=0x7E).contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seventeen characters that no vehicle has: the letters I, O and Q are not allowed in
    /// a vehicle identification number.
    const NOT_A_VIN: &str = "QQQIIIOOOQQQIIIOO";

    #[test]
    fn a_vin_keeps_only_its_first_three_characters() {
        let privacy = Privacy::new(false);
        assert_eq!(privacy.vin(NOT_A_VIN), "QQQ**************");
        assert!(privacy.masked_anything());
        let full = Privacy::new(true);
        assert_eq!(full.vin(NOT_A_VIN), NOT_A_VIN);
        assert!(!full.masked_anything() && full.shows_identifiers());
    }

    #[test]
    fn a_serial_number_is_masked_whole_also_in_a_device_path() {
        let privacy = Privacy::new(false);
        assert_eq!(privacy.serial("FAKE-0001"), "*********");
        assert_eq!(
            privacy.port("/dev/cu.usbserial-FAKE0001"),
            "/dev/cu.usbserial-********"
        );
        assert_eq!(Privacy::new(true).serial("FAKE-0001"), "FAKE-0001");
        assert_eq!(
            Privacy::new(true).port("/dev/cu.usbserial-FAKE0001"),
            "/dev/cu.usbserial-FAKE0001"
        );
    }

    #[test]
    fn a_path_without_a_serial_number_is_left_alone() {
        let privacy = Privacy::new(false);
        assert_eq!(privacy.port("/dev/ttyUSB0"), "/dev/ttyUSB0");
        assert_eq!(privacy.serial(""), "");
        assert!(!privacy.masked_anything());
    }

    #[test]
    fn runs_of_text_in_bytes_are_masked_after_three_characters() {
        let privacy = Privacy::new(false);
        // Two bytes, a run of eight characters, one byte, a run of seven.
        let mut bytes = vec![0x62, 0xF1];
        bytes.extend_from_slice(b"ABCDEFGH");
        bytes.push(0x00);
        bytes.extend_from_slice(b"1234567");
        assert_eq!(
            privacy.hex(&bytes),
            "62 F1 41 42 43 ** ** ** ** ** 00 31 32 33 34 35 36 37"
        );
        assert!(privacy.masked_anything());
        assert_eq!(
            Privacy::new(true).hex(&bytes),
            "62 F1 41 42 43 44 45 46 47 48 00 31 32 33 34 35 36 37"
        );
    }

    #[test]
    fn short_or_binary_bytes_are_not_masked() {
        let privacy = Privacy::new(false);
        assert_eq!(privacy.hex(&[0x41, 0x0C, 0x1A, 0xF8]), "41 0C 1A F8");
        assert_eq!(privacy.hex(b"1234567"), "31 32 33 34 35 36 37");
        assert_eq!(privacy.hex(&[]), "");
        assert_eq!(privacy.printable(b"ABC").as_deref(), Some("ABC"));
        assert_eq!(privacy.printable(&[0x41, 0x00]), None);
        assert_eq!(privacy.printable(&[]), None);
        assert!(!privacy.masked_anything());
    }

    #[test]
    fn text_is_masked_like_the_hex_beside_it() {
        let privacy = Privacy::new(false);
        assert_eq!(
            privacy.printable(b"PART-0001").as_deref(),
            Some("PAR******")
        );
    }

    #[test]
    fn the_vin_and_serial_number_identifiers_are_masked_whatever_they_hold() {
        let privacy = Privacy::new(false);
        assert_eq!(
            privacy.record_hex(0xF190, &[1, 2, 3, 4, 5]),
            "01 02 03 ** **"
        );
        assert_eq!(privacy.record_hex(0xF18C, &[1, 2, 3]), "** ** **");
        assert_eq!(
            privacy.record_text(0xF190, NOT_A_VIN.as_bytes()).as_deref(),
            Some("QQQ**************")
        );
        assert_eq!(privacy.record_text(0xF18C, b"S1").as_deref(), Some("**"));
        // Any other identifier is masked by the rule for runs of text.
        assert_eq!(privacy.record_hex(0xF187, &[1, 2, 3]), "01 02 03");
        let full = Privacy::new(true);
        assert_eq!(full.record_hex(0xF18C, &[1, 2, 3]), "01 02 03");
        assert!(!full.masked_anything());
    }

    #[test]
    fn a_message_quoted_in_an_error_is_masked() {
        let mut response = vec![0x49, 0x02, 0x02];
        response.extend_from_slice(NOT_A_VIN.as_bytes());
        let error = obdkit_diag::Error::BadAnswer {
            service: 0x09,
            fault: AnswerFault::SecondAnswer {
                first: response.clone(),
            },
            response,
        };
        let text = Privacy::new(false).diag_error(&error);
        // Q is 51: only the first three characters of each copy are printed.
        assert_eq!(text.matches("51").count(), 6, "{text}");
        assert_eq!(text.matches("**").count(), 28, "{text}");
        assert_eq!(Privacy::new(true).diag_error(&error), error.to_string());
        let plain = obdkit_diag::Error::PendingWithoutAnswer { service: 0x22 };
        assert_eq!(Privacy::new(false).diag_error(&plain), plain.to_string());
    }
}
