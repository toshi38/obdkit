//! Turning the bytes of an answer into a value.
//!
//! Nothing here panics and nothing here guesses. Every way an answer can fail to hold the
//! value the definition describes is a [`DecodeError`].

use crate::error::DecodeError;
use crate::model::{BitField, ByteOrder, Interpretation, ValueDefinition, MAX_BIT_LENGTH};

/// First byte of a negative response.
const NEGATIVE_RESPONSE: u8 = 0x7F;
/// A positive response starts with the service plus this.
const POSITIVE_RESPONSE_OFFSET: u8 = 0x40;

/// A value read from an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// A number in the definition's unit.
    Number(f64),
    /// The control unit answered with the number that means it has no value to report.
    NotAvailable,
    /// One of an enumeration's numbers, with its label.
    Label { raw: u64, label: String },
}

impl ValueDefinition {
    /// Decodes the value from a complete answer to this definition's request: the response
    /// service byte, the repeated identifier, then the data.
    pub fn decode(&self, response: &[u8]) -> Result<Decoded, DecodeError> {
        let data = self.data_of(response)?;
        let raw = extract(&self.bits, data)?;
        match &self.interpretation {
            Interpretation::Scaled {
                mul,
                div,
                add,
                min,
                max,
                not_available_at_or_below,
                not_available_at_or_above,
                ..
            } => {
                if *div == 0.0 {
                    return Err(DecodeError::DivisionByZero);
                }
                let number = if self.bits.signed {
                    sign_extend(raw, self.bits.length) as f64
                } else {
                    raw as f64
                };
                let value = number * mul / div + add;
                if !value.is_finite() {
                    return Err(DecodeError::NotFinite);
                }
                // The "no value" test is made on the value held to its range, so a
                // sentinel beyond the range still counts as "no value".
                let mut held = value;
                if let Some(min) = min {
                    held = held.max(*min);
                }
                if let Some(max) = max {
                    held = held.min(*max);
                }
                let below = not_available_at_or_below.is_some_and(|at| held <= at + f64::EPSILON);
                let above = not_available_at_or_above.is_some_and(|at| held >= at - f64::EPSILON);
                if below || above {
                    return Ok(Decoded::NotAvailable);
                }
                if held != value {
                    return Err(DecodeError::OutOfRange {
                        value,
                        min: *min,
                        max: *max,
                    });
                }
                Ok(Decoded::Number(value))
            }
            Interpretation::Enumeration { labels } => {
                if self.bits.signed {
                    return Err(DecodeError::SignedEnumeration);
                }
                match labels.get(&raw) {
                    Some(label) => Ok(Decoded::Label {
                        raw,
                        label: label.label.clone(),
                    }),
                    None => Err(DecodeError::NoLabel { raw }),
                }
            }
        }
    }

    /// Checks that `response` answers this definition's request and returns the data after
    /// the service byte and the repeated identifier.
    fn data_of<'a>(&self, response: &'a [u8]) -> Result<&'a [u8], DecodeError> {
        let service = self.request.service();
        let identifier_length = self.request.identifier().len();
        let Some(&first) = response.first() else {
            return Err(DecodeError::Empty);
        };
        let expected = service.wrapping_add(POSITIVE_RESPONSE_OFFSET);
        if first == NEGATIVE_RESPONSE {
            return match response {
                [_, refused, code, ..] if *refused == service => {
                    Err(DecodeError::NegativeResponse { code: *code })
                }
                _ => Err(DecodeError::WrongService {
                    expected,
                    found: first,
                }),
            };
        }
        if first != expected {
            return Err(DecodeError::WrongService {
                expected,
                found: first,
            });
        }
        let rest = &response[1..];
        let Some(found) = rest.get(..identifier_length) else {
            return Err(DecodeError::TooShort {
                needed_bits: 8 * identifier_length as u64,
                available_bits: 8 * rest.len() as u64,
            });
        };
        if found != self.request.identifier() {
            return Err(DecodeError::WrongIdentifier {
                expected: self.request.identifier().to_vec(),
                found: found.to_vec(),
            });
        }
        Ok(&rest[identifier_length..])
    }
}

/// Reads the bits of `field` from `data` as an unsigned number.
fn extract(field: &BitField, data: &[u8]) -> Result<u64, DecodeError> {
    let invalid = DecodeError::InvalidBitField {
        offset: field.offset,
        length: field.length,
    };
    if field.length == 0 || field.length > MAX_BIT_LENGTH {
        return Err(invalid);
    }
    let start = u64::from(field.offset);
    let end = start + u64::from(field.length);
    let available = 8 * data.len() as u64;
    if end > available {
        return Err(DecodeError::TooShort {
            needed_bits: end,
            available_bits: available,
        });
    }
    match field.byte_order {
        ByteOrder::Big => {
            let mut raw = 0u64;
            for bit in start..end {
                // `bit` is below `available`, so the index is inside `data`.
                let byte = data[(bit / 8) as usize];
                let set = (byte >> (7 - (bit % 8))) & 1;
                raw = (raw << 1) | u64::from(set);
            }
            Ok(raw)
        }
        ByteOrder::Little => {
            if field.offset % 8 != 0 || field.length % 8 != 0 {
                return Err(invalid);
            }
            let bytes = &data[(start / 8) as usize..(end / 8) as usize];
            Ok(bytes
                .iter()
                .rev()
                .fold(0u64, |raw, byte| (raw << 8) | u64::from(*byte)))
        }
    }
}

/// Reads the low `length` bits of `raw` as a two's complement number. `length` is 1 to 64.
fn sign_extend(raw: u64, length: u32) -> i64 {
    let shift = MAX_BIT_LENGTH - length;
    ((raw << shift) as i64) >> shift
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Provenance, Request, Verification};
    use std::collections::BTreeMap;

    fn scaled(bits: BitField, interpretation: Interpretation) -> ValueDefinition {
        ValueDefinition {
            id: "TEST".into(),
            name: "Test".into(),
            description: None,
            control_unit: "unit".into(),
            request: Request::new(0x22, &[0x12, 0x34]).unwrap(),
            model_years: None,
            bits,
            interpretation,
            provenance: Provenance {
                source: "test".into(),
                verification: Verification::Unverified,
                note: None,
            },
        }
    }

    fn field(offset: u32, length: u32) -> BitField {
        BitField {
            offset,
            length,
            signed: false,
            byte_order: ByteOrder::Big,
        }
    }

    fn plain(unit: &str) -> Interpretation {
        Interpretation::Scaled {
            mul: 1.0,
            div: 1.0,
            add: 0.0,
            unit: unit.into(),
            min: None,
            max: None,
            not_available_at_or_below: None,
            not_available_at_or_above: None,
        }
    }

    fn number(value: &ValueDefinition, data: &[u8]) -> f64 {
        let mut response = vec![0x62, 0x12, 0x34];
        response.extend_from_slice(data);
        match value.decode(&response) {
            Ok(Decoded::Number(number)) => number,
            other => panic!("expected a number, got {other:?}"),
        }
    }

    fn error(value: &ValueDefinition, data: &[u8]) -> DecodeError {
        let mut response = vec![0x62, 0x12, 0x34];
        response.extend_from_slice(data);
        value.decode(&response).unwrap_err()
    }

    #[test]
    fn whole_bytes_are_read_most_significant_first() {
        assert_eq!(number(&scaled(field(0, 8), plain("x")), &[0xA5]), 165.0);
        assert_eq!(
            number(&scaled(field(0, 16), plain("x")), &[0x12, 0x34]),
            4660.0
        );
        assert_eq!(
            number(&scaled(field(8, 16), plain("x")), &[0xFF, 0x12, 0x34]),
            4660.0
        );
        assert_eq!(
            number(&scaled(field(0, 32), plain("x")), &[0x01, 0x02, 0x03, 0x04]),
            16_909_060.0
        );
    }

    #[test]
    fn bit_zero_is_the_most_significant_bit_of_the_first_data_byte() {
        let data = [0b1000_0000, 0b0000_0001];
        assert_eq!(number(&scaled(field(0, 1), plain("x")), &data), 1.0);
        assert_eq!(number(&scaled(field(1, 1), plain("x")), &data), 0.0);
        assert_eq!(number(&scaled(field(15, 1), plain("x")), &data), 1.0);
    }

    #[test]
    fn a_field_can_straddle_bytes() {
        // Bits 4 to 15 of 0xAB 0xCD are 0xBCD.
        assert_eq!(
            number(&scaled(field(4, 12), plain("x")), &[0xAB, 0xCD]),
            3021.0
        );
        // Bits 6 to 9 of 0b0000_0011 0b1100_0000 are 0b1111.
        assert_eq!(
            number(&scaled(field(6, 4), plain("x")), &[0x03, 0xC0]),
            15.0
        );
    }

    #[test]
    fn sixty_four_bits_are_read_without_overflow() {
        let all = [0xFF; 8];
        assert_eq!(
            number(&scaled(field(0, 64), plain("x")), &all),
            u64::MAX as f64
        );
        let mut signed = field(0, 64);
        signed.signed = true;
        assert_eq!(number(&scaled(signed, plain("x")), &all), -1.0);
    }

    #[test]
    fn little_endian_reverses_whole_bytes() {
        let mut bits = field(8, 16);
        bits.byte_order = ByteOrder::Little;
        assert_eq!(
            number(&scaled(bits, plain("x")), &[0xFF, 0x34, 0x12]),
            4660.0
        );
    }

    #[test]
    fn a_little_endian_field_that_is_not_whole_bytes_is_refused() {
        for (offset, length) in [(4, 16), (8, 12)] {
            let mut bits = field(offset, length);
            bits.byte_order = ByteOrder::Little;
            assert_eq!(
                error(&scaled(bits, plain("x")), &[0; 4]),
                DecodeError::InvalidBitField { offset, length }
            );
        }
    }

    #[test]
    fn signed_fields_are_twos_complement_at_any_width() {
        let signed = |offset, length| BitField {
            signed: true,
            ..field(offset, length)
        };
        assert_eq!(number(&scaled(signed(0, 8), plain("x")), &[0xFF]), -1.0);
        assert_eq!(number(&scaled(signed(0, 8), plain("x")), &[0x80]), -128.0);
        assert_eq!(number(&scaled(signed(0, 8), plain("x")), &[0x7F]), 127.0);
        assert_eq!(
            number(&scaled(signed(0, 16), plain("x")), &[0xFF, 0xFE]),
            -2.0
        );
        // Four bits, 0b1000, is -8. One bit, set, is -1.
        assert_eq!(number(&scaled(signed(4, 4), plain("x")), &[0x08]), -8.0);
        assert_eq!(number(&scaled(signed(7, 1), plain("x")), &[0x01]), -1.0);
        // 63 bits, all set after the first.
        assert_eq!(number(&scaled(signed(1, 63), plain("x")), &[0xFF; 8]), -1.0);
    }

    #[test]
    fn scaling_multiplies_then_divides_then_adds() {
        let value = scaled(
            field(0, 8),
            Interpretation::Scaled {
                mul: 3.0,
                div: 4.0,
                add: -40.0,
                unit: "celsius".into(),
                min: None,
                max: None,
                not_available_at_or_below: None,
                not_available_at_or_above: None,
            },
        );
        assert_eq!(number(&value, &[100]), 35.0);
        assert_eq!(number(&value, &[0]), -40.0);
    }

    fn ranged(min: Option<f64>, max: Option<f64>) -> Interpretation {
        Interpretation::Scaled {
            mul: 1.0,
            div: 1.0,
            add: 0.0,
            unit: "x".into(),
            min,
            max,
            not_available_at_or_below: None,
            not_available_at_or_above: None,
        }
    }

    #[test]
    fn a_value_outside_its_range_is_an_error_not_a_clamped_number() {
        let value = scaled(field(0, 8), ranged(Some(10.0), Some(100.0)));
        assert_eq!(number(&value, &[10]), 10.0);
        assert_eq!(number(&value, &[100]), 100.0);
        assert_eq!(
            error(&value, &[101]),
            DecodeError::OutOfRange {
                value: 101.0,
                min: Some(10.0),
                max: Some(100.0)
            }
        );
        assert_eq!(
            error(&value, &[9]),
            DecodeError::OutOfRange {
                value: 9.0,
                min: Some(10.0),
                max: Some(100.0)
            }
        );
        let open = scaled(field(0, 8), ranged(None, Some(100.0)));
        assert_eq!(number(&open, &[0]), 0.0);
        assert!(matches!(
            error(&open, &[200]),
            DecodeError::OutOfRange { .. }
        ));
    }

    #[test]
    fn the_not_available_numbers_are_reported_as_such() {
        let value = scaled(
            field(0, 8),
            Interpretation::Scaled {
                mul: 1.0,
                div: 1.0,
                add: 0.0,
                unit: "x".into(),
                min: None,
                max: None,
                not_available_at_or_below: Some(1.0),
                not_available_at_or_above: Some(254.0),
            },
        );
        let decode = |byte: u8| value.decode(&[0x62, 0x12, 0x34, byte]).unwrap();
        assert_eq!(decode(0), Decoded::NotAvailable);
        assert_eq!(decode(1), Decoded::NotAvailable);
        assert_eq!(decode(2), Decoded::Number(2.0));
        assert_eq!(decode(253), Decoded::Number(253.0));
        assert_eq!(decode(254), Decoded::NotAvailable);
        assert_eq!(decode(255), Decoded::NotAvailable);
    }

    #[test]
    fn a_sentinel_beyond_the_range_is_not_available_rather_than_out_of_range() {
        // A signed 16-bit tenth of a degree whose top end means "no value".
        let value = scaled(
            BitField {
                signed: true,
                ..field(0, 16)
            },
            Interpretation::Scaled {
                mul: 1.0,
                div: 10.0,
                add: 0.0,
                unit: "celsius".into(),
                min: Some(-3276.8),
                max: Some(100.0),
                not_available_at_or_below: None,
                not_available_at_or_above: Some(100.0),
            },
        );
        assert_eq!(number(&value, &[0x00, 0xD7]), 21.5);
        assert_eq!(
            value.decode(&[0x62, 0x12, 0x34, 0x7F, 0xFF]).unwrap(),
            Decoded::NotAvailable
        );
    }

    #[test]
    fn an_answer_that_ends_before_the_field_is_an_error() {
        let value = scaled(field(8, 16), plain("x"));
        assert_eq!(
            error(&value, &[0x01, 0x02]),
            DecodeError::TooShort {
                needed_bits: 24,
                available_bits: 16
            }
        );
        assert_eq!(
            error(&value, &[]),
            DecodeError::TooShort {
                needed_bits: 24,
                available_bits: 0
            }
        );
        // One bit short.
        assert_eq!(
            error(&scaled(field(1, 8), plain("x")), &[0xFF]),
            DecodeError::TooShort {
                needed_bits: 9,
                available_bits: 8
            }
        );
    }

    #[test]
    fn bit_positions_that_cannot_exist_are_errors_not_panics() {
        assert_eq!(
            error(&scaled(field(0, 0), plain("x")), &[0xFF]),
            DecodeError::InvalidBitField {
                offset: 0,
                length: 0
            }
        );
        assert_eq!(
            error(&scaled(field(0, 65), plain("x")), &[0xFF; 16]),
            DecodeError::InvalidBitField {
                offset: 0,
                length: 65
            }
        );
        assert_eq!(
            error(&scaled(field(u32::MAX, 64), plain("x")), &[0xFF; 16]),
            DecodeError::TooShort {
                needed_bits: u64::from(u32::MAX) + 64,
                available_bits: 128
            }
        );
    }

    #[test]
    fn division_by_zero_is_an_error() {
        let value = scaled(
            field(0, 8),
            Interpretation::Scaled {
                mul: 1.0,
                div: 0.0,
                add: 0.0,
                unit: "x".into(),
                min: None,
                max: None,
                not_available_at_or_below: None,
                not_available_at_or_above: None,
            },
        );
        assert_eq!(error(&value, &[1]), DecodeError::DivisionByZero);
        assert_eq!(error(&value, &[0]), DecodeError::DivisionByZero);
    }

    #[test]
    fn a_result_that_overflows_is_an_error() {
        let value = scaled(
            field(0, 8),
            Interpretation::Scaled {
                mul: f64::MAX,
                div: 0.1,
                add: 0.0,
                unit: "x".into(),
                min: None,
                max: None,
                not_available_at_or_below: None,
                not_available_at_or_above: None,
            },
        );
        assert_eq!(error(&value, &[2]), DecodeError::NotFinite);
    }

    fn enumeration() -> ValueDefinition {
        let label = |text: &str| crate::model::Label {
            label: text.into(),
            description: None,
        };
        scaled(
            field(4, 4),
            Interpretation::Enumeration {
                labels: BTreeMap::from([(1, label("LOW")), (2, label("HIGH"))]),
            },
        )
    }

    #[test]
    fn an_enumeration_gives_the_label_for_its_number() {
        assert_eq!(
            enumeration().decode(&[0x62, 0x12, 0x34, 0xF2]).unwrap(),
            Decoded::Label {
                raw: 2,
                label: "HIGH".into()
            }
        );
    }

    #[test]
    fn a_number_without_a_label_is_an_error() {
        assert_eq!(
            error(&enumeration(), &[0x03]),
            DecodeError::NoLabel { raw: 3 }
        );
    }

    #[test]
    fn a_signed_enumeration_is_refused() {
        let mut value = enumeration();
        value.bits.signed = true;
        assert_eq!(error(&value, &[0x01]), DecodeError::SignedEnumeration);
    }

    #[test]
    fn the_answer_must_be_to_this_request() {
        let value = scaled(field(0, 8), plain("x"));
        assert_eq!(value.decode(&[]).unwrap_err(), DecodeError::Empty);
        assert_eq!(
            value.decode(&[0x61, 0x12, 0x34, 0x01]).unwrap_err(),
            DecodeError::WrongService {
                expected: 0x62,
                found: 0x61
            }
        );
        assert_eq!(
            value.decode(&[0x62, 0x12, 0x35, 0x01]).unwrap_err(),
            DecodeError::WrongIdentifier {
                expected: vec![0x12, 0x34],
                found: vec![0x12, 0x35]
            }
        );
        assert_eq!(
            value.decode(&[0x62, 0x12]).unwrap_err(),
            DecodeError::TooShort {
                needed_bits: 16,
                available_bits: 8
            }
        );
        assert_eq!(
            value.decode(&[0x62]).unwrap_err(),
            DecodeError::TooShort {
                needed_bits: 16,
                available_bits: 0
            }
        );
    }

    #[test]
    fn a_negative_response_is_reported_with_its_code() {
        let value = scaled(field(0, 8), plain("x"));
        assert_eq!(
            value.decode(&[0x7F, 0x22, 0x31]).unwrap_err(),
            DecodeError::NegativeResponse { code: 0x31 }
        );
        // A refusal of some other service is not an answer to this request.
        assert_eq!(
            value.decode(&[0x7F, 0x21, 0x31]).unwrap_err(),
            DecodeError::WrongService {
                expected: 0x62,
                found: 0x7F
            }
        );
        assert_eq!(
            value.decode(&[0x7F]).unwrap_err(),
            DecodeError::WrongService {
                expected: 0x62,
                found: 0x7F
            }
        );
    }

    #[test]
    fn a_one_byte_identifier_is_checked_the_same_way() {
        let mut value = scaled(field(0, 8), plain("x"));
        value.request = Request::new(0x01, &[0x0C]).unwrap();
        assert_eq!(
            value.decode(&[0x41, 0x0C, 0x20]).unwrap(),
            Decoded::Number(32.0)
        );
        assert!(matches!(
            value.decode(&[0x41, 0x0D, 0x20]).unwrap_err(),
            DecodeError::WrongIdentifier { .. }
        ));
    }

    #[test]
    fn no_input_makes_decoding_panic() {
        // Every offset and length around the edges, both byte orders, signed and not,
        // against answers of every short length.
        let lengths = [0, 1, 7, 8, 9, 16, 31, 32, 33, 63, 64, 65, u32::MAX];
        let offsets = [0, 1, 7, 8, 9, 63, 64, 65, 1000, u32::MAX];
        for &length in &lengths {
            for &offset in &offsets {
                for signed in [false, true] {
                    for byte_order in [ByteOrder::Big, ByteOrder::Little] {
                        let value = scaled(
                            BitField {
                                offset,
                                length,
                                signed,
                                byte_order,
                            },
                            ranged(Some(-1.0), Some(1.0)),
                        );
                        for size in 0..20 {
                            let _ = value.decode(&vec![0x62; size]);
                            let mut response = vec![0x62, 0x12, 0x34];
                            response.extend(std::iter::repeat_n(0xA5, size));
                            let _ = value.decode(&response);
                        }
                    }
                }
            }
        }
    }
}
