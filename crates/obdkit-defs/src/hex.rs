//! Hexadecimal text for identifiers, the way diagnostic documents write them.

/// Parses `text` as hexadecimal with exactly `digits` digits and no prefix.
pub(crate) fn parse_fixed(text: &str, digits: usize) -> Option<u32> {
    if text.len() != digits || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(text, 16).ok()
}

/// Parses an even number of hexadecimal digits into bytes.
pub(crate) fn parse_bytes(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

pub(crate) fn format_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// An 11-bit CAN identifier as three hexadecimal digits.
pub(crate) mod can_id {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn parse(text: &str) -> Option<u16> {
        super::parse_fixed(text, 3)
            .filter(|id| *id <= 0x7FF)
            .map(|id| id as u16)
    }

    pub(crate) fn serialize<S: Serializer>(id: &u16, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{id:03X}"))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "`{text}` is not an 11-bit identifier written as three hexadecimal digits"
            ))
        })
    }
}

/// An optional 11-bit CAN identifier: three hexadecimal digits or `null`.
pub(crate) mod can_id_option {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(
        id: &Option<u16>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match id {
            Some(id) => super::can_id::serialize(id, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u16>, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            None => Ok(None),
            Some(text) => super::can_id::parse(&text).map(Some).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "`{text}` is not an 11-bit identifier written as three hexadecimal digits"
                ))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_width_hex_is_strict() {
        assert_eq!(parse_fixed("7E0", 3), Some(0x7E0));
        assert_eq!(parse_fixed("7e0", 3), Some(0x7E0));
        assert_eq!(parse_fixed("7E", 3), None);
        assert_eq!(parse_fixed("07E0", 3), None);
        assert_eq!(parse_fixed("0x7", 3), None);
        assert_eq!(parse_fixed("+7E", 3), None);
        assert_eq!(parse_fixed("", 0), None);
    }

    #[test]
    fn byte_strings_need_whole_bytes() {
        assert_eq!(parse_bytes("2A0C"), Some(vec![0x2A, 0x0C]));
        assert_eq!(parse_bytes(""), Some(vec![]));
        assert_eq!(parse_bytes("2A0"), None);
        assert_eq!(parse_bytes("2AZZ"), None);
        assert_eq!(format_bytes(&[0x2A, 0x0C]), "2A0C");
    }

    #[test]
    fn can_identifiers_are_eleven_bits() {
        assert_eq!(can_id::parse("7FF"), Some(0x7FF));
        assert_eq!(can_id::parse("800"), None);
        assert_eq!(can_id::parse("18DA"), None);
    }
}
