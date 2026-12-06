//! JSON without repeated keys.
//!
//! JSON parsers commonly keep the last of two fields with the same name. In a file edited
//! by hand that would let one `mul` quietly replace another, so a repeated key anywhere is
//! refused before the text is read as anything else.

use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use std::collections::BTreeSet;
use std::fmt;

/// Checks that no object in `text` has the same key twice. The error is a message.
pub(crate) fn check_no_duplicate_keys(text: &str) -> Result<(), String> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    Walk.deserialize(&mut deserializer)
        .and_then(|()| deserializer.end())
        .map_err(|error| error.to_string())
}

/// Visits every value and keeps nothing.
struct Walk;

impl<'de> DeserializeSeed<'de> for Walk {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(Walk)
    }
}

impl<'de> Visitor<'de> for Walk {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        while items.next_element_seed(Walk)?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<(), A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = fields.next_key::<String>()? {
            if seen.contains(&key) {
                // A key that cannot be printed as it stands is not repeated in the error.
                return Err(A::Error::custom(
                    match crate::text::refused_in_identifier(&key) {
                        None => format!("the key `{key}` appears twice"),
                        Some(character) => format!(
                            "a key that holds the character U+{:04X} appears twice",
                            u32::from(character)
                        ),
                    },
                ));
            }
            fields.next_value_seed(Walk)?;
            seen.insert(key);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_keys_are_found_at_any_depth() {
        for text in [
            r#"{"a": 1, "a": 2}"#,
            r#"{"a": {"b": 1, "b": 1}}"#,
            r#"[1, [{"x": null, "y": [], "x": null}]]"#,
            r#"{"a": [{"mul": 1, "div": 2, "mul": 3}]}"#,
        ] {
            let error = check_no_duplicate_keys(text).unwrap_err();
            assert!(error.contains("appears twice"), "{text}: {error}");
        }
    }

    #[test]
    fn a_repeated_key_that_cannot_be_printed_is_not_repeated_in_the_error() {
        let error = check_no_duplicate_keys(r#"{"a\u001b[2J": 1, "a\u001b[2J": 2}"#).unwrap_err();
        assert!(
            error.contains("a key that holds the character U+001B appears twice"),
            "{error}"
        );
        assert!(!error.contains('\u{1B}'), "{error:?}");
    }

    #[test]
    fn the_same_key_in_different_objects_is_fine() {
        for text in [
            r#"{"a": {"a": 1}, "b": [{"a": 1}, {"a": 2}]}"#,
            r#"[true, false, null, 1, -1, 1.5, "x", {}, []]"#,
            "3",
        ] {
            assert_eq!(check_no_duplicate_keys(text), Ok(()), "{text}");
        }
    }

    #[test]
    fn text_that_is_not_json_is_an_error() {
        assert!(check_no_duplicate_keys("{").is_err());
        assert!(check_no_duplicate_keys("{} {}").is_err());
    }
}
