//! Keeping vehicle identification numbers and serial numbers out of output.
//!
//! They are personal data. Everything the tool prints that can hold one goes through a
//! [`Privacy`], which masks it unless the person asked to see identifiers in full.
//!
//! What is masked:
//!
//! - a vehicle identification number: everything after its first three characters, the
//!   world manufacturer identifier, which names the maker and no vehicle;
//! - the adapter's serial number, and the part of a serial device path after
//!   `usbserial-`, which is that serial number: all of it;
//! - the record of the UDS identifier F190 (the vehicle identification number, after its
//!   first three bytes) and F18C (the control unit's serial number, all of it), and a
//!   message that carries one of them (`62 F1 90`, `62 F1 8C`) or the OBD vehicle
//!   identification number (`49 02`), wherever such a message is printed: as a record,
//!   among the messages set aside or quoted in an error;
//! - in any other bytes that are printed: every run of eight or more printable
//!   characters, all of it. Such a run may be an identification or serial number stored
//!   under an identifier of the manufacturer's own. It may as well be a part number: the
//!   bytes do not say;
//! - lines of the adapter quoted in a driver error, which are raw frames: they are left
//!   out, except the reply to a command that only sets up the adapter.
//!
//! Not masked: numbers decoded with a definition, calibration identifications, ECU names,
//! and a device path without `usbserial-` in it. See "Privacy" in `docs/cli.md`.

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
/// Positive response to UDS read data by identifier.
const UDS_RECORD: u8 = 0x62;
/// The start of a positive response with the OBD vehicle identification number: service
/// 09, information type 02. The count of data items follows.
const OBD_VIN: [u8; 2] = [0x49, 0x02];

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

    /// Bytes as hex digits separated by spaces, with masked bytes as `**`. The bytes may
    /// be a whole message or a part of one.
    pub fn hex(&self, bytes: &[u8]) -> String {
        self.render_hex(bytes, &self.message_mask(bytes))
    }

    /// Says that something was left out of the output because it can hold an identifier.
    /// Returns whether it may be printed after all.
    pub fn may_print_raw(&self) -> bool {
        if !self.show {
            self.masked.set(true);
        }
        self.show
    }

    /// Which bytes of a message to mask. A message that carries a vehicle identification
    /// number or a control unit's serial number is masked after its header, whatever the
    /// rest looks like. Anything else is masked by [`Privacy::runs`].
    fn message_mask(&self, bytes: &[u8]) -> Vec<bool> {
        let [high, low] = DID_VIN.to_be_bytes();
        let [serial_high, serial_low] = DID_ECU_SERIAL.to_be_bytes();
        let shown = if bytes.starts_with(&[UDS_RECORD, high, low]) {
            3 + SHOWN
        } else if bytes.starts_with(&[UDS_RECORD, serial_high, serial_low])
            || bytes.starts_with(&OBD_VIN)
        {
            3
        } else {
            return self.runs(bytes);
        };
        self.after(shown, bytes.len())
    }

    /// A mask of `length` bytes that hides everything after the first `shown`.
    fn after(&self, shown: usize, length: usize) -> Vec<bool> {
        if self.show {
            return vec![false; length];
        }
        let mask: Vec<bool> = (0..length).map(|at| at >= shown).collect();
        self.note(&mask);
        mask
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
        self.after(shown, data.len())
    }

    /// Which bytes to mask: every run of [`TEXT_RUN`] or more printable characters.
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
                for flag in &mut mask[start..start + length] {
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
            obdkit_diag::Error::Driver(error) => self.driver_error(error),
            // The other errors quote no message.
            other => other.to_string(),
        }
    }

    /// An error of the driver in words. Lines of the adapter that it quotes are raw
    /// frames or replies and are left out, except the reply to a command that only
    /// concerns the adapter's settings.
    pub fn driver_error(&self, error: &obdkit_stn::Error) -> String {
        const WITHHELD: &str = "withheld: it can hold identifiers, --show-identifiers prints it";
        match error {
            obdkit_stn::Error::Reassembly(_) if !self.may_print_raw() => {
                format!("bad response framing (the adapter's line is {WITHHELD})")
            }
            obdkit_stn::Error::UnexpectedReply { command, .. }
                if !is_setting(command) && !self.may_print_raw() =>
            {
                format!("`{command}`: unexpected reply (the reply is {WITHHELD})")
            }
            other => other.to_string(),
        }
    }
}

/// Whether `command` is an adapter command whose reply cannot hold an identifier: an AT
/// or ST command other than the one that reads the serial number.
fn is_setting(command: &str) -> bool {
    (command.starts_with("AT") || command.starts_with("ST")) && command != "STSN"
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

    fn with(head: &[u8], tail: &[u8]) -> Vec<u8> {
        [head, tail].concat()
    }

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
    fn runs_of_text_in_bytes_are_masked_whole() {
        let privacy = Privacy::new(false);
        // A run of one, a byte that is not text, a run of eight, one byte, a run of seven.
        let mut bytes = vec![0x62, 0xF1];
        bytes.extend_from_slice(b"ABCDEFGH");
        bytes.push(0x00);
        bytes.extend_from_slice(b"1234567");
        assert_eq!(
            privacy.hex(&bytes),
            "62 F1 ** ** ** ** ** ** ** ** 00 31 32 33 34 35 36 37"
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
        assert_eq!(privacy.record_text(0x0200, b"ABC").as_deref(), Some("ABC"));
        assert_eq!(privacy.record_text(0x0200, &[0x41, 0x00]), None);
        assert_eq!(privacy.record_text(0x0200, &[]), None);
        assert!(!privacy.masked_anything());
    }

    #[test]
    fn text_is_masked_like_the_hex_beside_it() {
        let privacy = Privacy::new(false);
        assert_eq!(
            privacy.record_text(0xF187, b"PART-0001").as_deref(),
            Some("*********")
        );
        assert_eq!(
            privacy.record_hex(0xF187, b"PART-0001"),
            "** ** ** ** ** ** ** ** **"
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
    fn a_message_that_carries_a_vin_or_a_serial_number_is_masked_after_its_header() {
        let privacy = Privacy::new(false);
        // Binary bytes, which the rule for runs of text would leave alone.
        let binary = [0x01, 0x02, 0x03, 0x04];
        assert_eq!(
            privacy.hex(&with(&[0x62, 0xF1, 0x90], &binary)),
            "62 F1 90 01 02 03 **"
        );
        assert_eq!(
            privacy.hex(&with(&[0x62, 0xF1, 0x8C], &binary)),
            "62 F1 8C ** ** ** **"
        );
        assert_eq!(
            privacy.hex(&with(&[0x49, 0x02, 0x01], &binary)),
            "49 02 01 ** ** ** **"
        );
        assert_eq!(
            privacy.hex(&with(&[0x49, 0x02, 0x01], NOT_A_VIN.as_bytes())),
            format!("49 02 01{}", " **".repeat(17))
        );
        assert!(privacy.masked_anything());
        // Other identifiers and other services are not.
        for bytes in [
            with(&[0x62, 0xF1, 0x87], &binary),
            with(&[0x49, 0x04, 0x01], &binary),
            with(&[0x22, 0xF1, 0x90], &binary),
            vec![0x62, 0xF1],
        ] {
            let quiet = Privacy::new(false);
            assert!(!quiet.hex(&bytes).contains("**"), "{bytes:02X?}");
            assert!(!quiet.masked_anything());
        }
        assert_eq!(
            Privacy::new(true).hex(&with(&[0x62, 0xF1, 0x8C], &binary)),
            "62 F1 8C 01 02 03 04"
        );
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
        let privacy = Privacy::new(false);
        let text = privacy.diag_error(&error);
        // Q is 51, I is 49 and O is 4F: no character of either copy is printed.
        assert!(!text.contains("51") && !text.contains("4F"), "{text}");
        assert_eq!(text.matches("**").count(), 34, "{text}");
        assert!(privacy.masked_anything());
        assert_eq!(Privacy::new(true).diag_error(&error), error.to_string());
        let plain = obdkit_diag::Error::PendingWithoutAnswer { service: 0x22 };
        assert_eq!(Privacy::new(false).diag_error(&plain), plain.to_string());
    }

    #[test]
    fn lines_of_the_adapter_quoted_in_a_driver_error_are_withheld() {
        let frames = "7E8 21 51 51 51 49 49 49 4F";
        let reassembly = obdkit_stn::Error::Reassembly(format!("`{frames}`: out of order"));
        let reply = obdkit_stn::Error::UnexpectedReply {
            command: "22F190".into(),
            reply: format!("{frames} | NO DATA"),
        };
        for error in [&reassembly, &reply] {
            let privacy = Privacy::new(false);
            let text = privacy.driver_error(error);
            assert!(!text.contains(frames) && !text.contains("51"), "{text}");
            assert!(text.contains("withheld") && text.contains("--show-identifiers"));
            assert!(privacy.masked_anything());
            let wrapped = obdkit_diag::Error::Driver(match error {
                obdkit_stn::Error::Reassembly(why) => obdkit_stn::Error::Reassembly(why.clone()),
                _ => obdkit_stn::Error::UnexpectedReply {
                    command: "22F190".into(),
                    reply: frames.into(),
                },
            });
            assert!(!Privacy::new(false).diag_error(&wrapped).contains(frames));
            let full = Privacy::new(true);
            assert_eq!(full.driver_error(error), error.to_string());
            assert!(!full.masked_anything());
        }
        assert!(Privacy::new(false)
            .driver_error(&reply)
            .starts_with("`22F190`: unexpected reply"));
    }

    #[test]
    fn the_reply_to_a_setting_is_quoted_and_the_serial_number_command_is_not() {
        let setting = obdkit_stn::Error::UnexpectedReply {
            command: "STP 33".into(),
            reply: "?".into(),
        };
        let privacy = Privacy::new(false);
        assert_eq!(privacy.driver_error(&setting), setting.to_string());
        assert!(!privacy.masked_anything());
        let serial = obdkit_stn::Error::UnexpectedReply {
            command: "STSN".into(),
            reply: "FAKE0001".into(),
        };
        assert!(!privacy.driver_error(&serial).contains("FAKE0001"));
        // Errors that quote no line of the adapter are printed as they are.
        let can = obdkit_stn::Error::Fault {
            command: "22F190".into(),
            fault: obdkit_stn::Fault::CanError,
        };
        assert_eq!(Privacy::new(false).driver_error(&can), can.to_string());
    }

    #[test]
    fn what_is_withheld_is_noted() {
        let privacy = Privacy::new(false);
        assert!(!privacy.may_print_raw());
        assert!(privacy.masked_anything());
        let full = Privacy::new(true);
        assert!(full.may_print_raw());
        assert!(!full.masked_anything());
    }
}
