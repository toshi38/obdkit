//! Trouble codes and their status.

use std::fmt;

/// A two-byte trouble code as used by OBD-II, printed in the SAE J2012 form: a letter for
/// the system (P, C, B or U) and four digits, for example `P0133`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dtc(u16);

impl Dtc {
    /// The code in the two bytes a control unit sends, high byte first.
    pub fn from_bytes(bytes: [u8; 2]) -> Dtc {
        Dtc(u16::from_be_bytes(bytes))
    }

    /// The two bytes as one number.
    pub fn raw(self) -> u16 {
        self.0
    }
}

impl fmt::Display for Dtc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The top two bits choose the letter. The next two are the first digit, 0 to 3,
        // and the remaining twelve are three hexadecimal digits.
        let letter = ['P', 'C', 'B', 'U'][usize::from(self.0 >> 14)];
        write!(f, "{letter}{:04X}", self.0 & 0x3FFF)
    }
}

/// A three-byte trouble code as used by UDS, printed as six hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UdsDtc(pub [u8; 3]);

impl UdsDtc {
    /// The first two bytes read as an SAE J2012 code.
    ///
    /// This is the meaning of those bytes when the control unit reports one of the SAE
    /// J2012-DA formats (see [`crate::uds::DtcFormat`]). Most control units that report the
    /// ISO 14229-1 format lay their codes out the same way, but that format leaves it to
    /// the manufacturer.
    pub fn code(self) -> Dtc {
        Dtc::from_bytes([self.0[0], self.0[1]])
    }

    /// The third byte: the failure type in the SAE J2012-DA formats.
    pub fn failure_type(self) -> u8 {
        self.0[2]
    }
}

impl fmt::Display for UdsDtc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [high, middle, low] = self.0;
        write!(f, "{high:02X}{middle:02X}{low:02X}")
    }
}

/// The status byte of a UDS trouble code (ISO 14229-1, DTC status bit definitions).
///
/// The same byte is used as the status mask in requests and as the status availability
/// mask in answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DtcStatus(pub u8);

impl DtcStatus {
    /// Bit 0: the most recent test failed.
    pub fn test_failed(self) -> bool {
        self.bit(0)
    }

    /// Bit 1: a test failed during the current operation cycle.
    pub fn test_failed_this_operation_cycle(self) -> bool {
        self.bit(1)
    }

    /// Bit 2: a test failed during the current or the previous operation cycle.
    pub fn pending(self) -> bool {
        self.bit(2)
    }

    /// Bit 3: the fault is confirmed and stored.
    pub fn confirmed(self) -> bool {
        self.bit(3)
    }

    /// Bit 4: the test has not run to completion since the codes were last cleared.
    pub fn test_not_completed_since_last_clear(self) -> bool {
        self.bit(4)
    }

    /// Bit 5: a test failed at least once since the codes were last cleared.
    pub fn test_failed_since_last_clear(self) -> bool {
        self.bit(5)
    }

    /// Bit 6: the test has not run to completion during the current operation cycle.
    pub fn test_not_completed_this_operation_cycle(self) -> bool {
        self.bit(6)
    }

    /// Bit 7: the control unit requests the warning indicator for this code.
    pub fn warning_indicator_requested(self) -> bool {
        self.bit(7)
    }

    fn bit(self, bit: u8) -> bool {
        self.0 & (1 << bit) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_byte_codes_print_in_the_sae_form() {
        let table: [([u8; 2], &str); 10] = [
            ([0x01, 0x33], "P0133"),
            ([0x00, 0x00], "P0000"),
            ([0x3F, 0xFF], "P3FFF"),
            ([0x12, 0x34], "P1234"),
            ([0x40, 0x35], "C0035"),
            ([0x7A, 0xBC], "C3ABC"),
            ([0x80, 0x01], "B0001"),
            ([0x92, 0x00], "B1200"),
            ([0xC1, 0x00], "U0100"),
            ([0xFF, 0xFF], "U3FFF"),
        ];
        for (bytes, text) in table {
            let code = Dtc::from_bytes(bytes);
            assert_eq!(code.to_string(), text);
            assert_eq!(code.raw(), u16::from_be_bytes(bytes));
        }
    }

    #[test]
    fn every_two_byte_code_prints_as_a_letter_and_four_hex_digits() {
        for raw in 0..=u16::MAX {
            let text = Dtc::from_bytes(raw.to_be_bytes()).to_string();
            assert_eq!(text.len(), 5);
            assert!("PCBU".contains(&text[..1]));
            assert!("0123".contains(&text[1..2]));
            assert_eq!(
                u16::from_str_radix(&text[1..], 16).unwrap(),
                raw & 0x3FFF,
                "{text}"
            );
        }
    }

    #[test]
    fn three_byte_codes_print_as_hex_and_split_into_code_and_failure_type() {
        let code = UdsDtc([0xC1, 0x00, 0x87]);
        assert_eq!(code.to_string(), "C10087");
        assert_eq!(code.code().to_string(), "U0100");
        assert_eq!(code.failure_type(), 0x87);
        assert_eq!(UdsDtc([0x00, 0x0A, 0x01]).to_string(), "000A01");
    }

    #[test]
    fn each_status_bit_has_its_own_meaning() {
        let readers: [fn(DtcStatus) -> bool; 8] = [
            DtcStatus::test_failed,
            DtcStatus::test_failed_this_operation_cycle,
            DtcStatus::pending,
            DtcStatus::confirmed,
            DtcStatus::test_not_completed_since_last_clear,
            DtcStatus::test_failed_since_last_clear,
            DtcStatus::test_not_completed_this_operation_cycle,
            DtcStatus::warning_indicator_requested,
        ];
        for bit in 0..8 {
            for (index, reader) in readers.iter().enumerate() {
                assert_eq!(reader(DtcStatus(1 << bit)), index == bit, "bit {bit}");
                assert_eq!(reader(DtcStatus(!(1 << bit))), index != bit, "bit {bit}");
            }
        }
    }
}
