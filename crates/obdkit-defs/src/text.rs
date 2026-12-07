//! Characters that a definitions file may not hold, and with it every other file of the
//! workspace that puts text from a person on a terminal.
//!
//! Text from a file ends up on a terminal and in reports. A line break in a name can print
//! a line of its own, an escape character can drive the terminal, and a character that
//! changes the direction of text can show something other than what the file says. None
//! of them has a place in a name, a unit, a label, a note or an identifier, so they are
//! refused in every string of a file and never cleaned out of one.
//!
//! An identifier is held to more than free text is. Two identifiers that differ only by a
//! character nobody can see print the same, so an identifier, and every other string that
//! is not free text, may hold no format character and no noncharacter at all.

use serde_json::Value;

/// Whether `character` is refused in every string: a control character (Unicode category
/// Cc, which includes tab, line feed, carriage return and escape), a line or paragraph
/// separator, a character that marks or changes the direction of text, or one of the
/// deprecated format characters U+206A to U+206F that change how the text after them is
/// shaped.
pub fn is_refused(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{206F}'
        )
}

/// Whether `character` is a format character: Unicode category Cf, as of Unicode 16.
fn is_format(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// Whether `character` is one of the 66 code points that are never a character: U+FDD0 to
/// U+FDEF, and the last two code points of every plane.
fn is_noncharacter(character: char) -> bool {
    let code = u32::from(character);
    (0xFDD0..=0xFDEF).contains(&code) || code & 0xFFFE == 0xFFFE
}

/// Whether `character` is refused in an identifier, a field name and any other string
/// that is not free text: everything [`is_refused`] refuses, every format character and
/// every noncharacter.
pub(crate) fn is_refused_in_identifier(character: char) -> bool {
    is_refused(character) || is_format(character) || is_noncharacter(character)
}

/// The first character of `text` that free text may not hold.
pub fn refused_character(text: &str) -> Option<char> {
    text.chars().find(|character| is_refused(*character))
}

/// The first character of `text` that an identifier may not hold.
pub fn refused_in_identifier(text: &str) -> Option<char> {
    text.chars()
        .find(|character| is_refused_in_identifier(*character))
}

/// Whether `text` shows nothing: it is empty, or made only of white space and format
/// characters.
pub fn is_blank(text: &str) -> bool {
    text.chars()
        .all(|character| character.is_whitespace() || is_format(character))
}

/// A refused character, and the field it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    /// The path to the field from the value that was searched, with `.` between the
    /// steps. A field name that itself holds the character is written `<key>`.
    pub(crate) field: String,
    pub(crate) character: char,
}

/// Says whether the string at a path is free text. Every other string, and every field
/// name, is held to the rule for identifiers.
pub(crate) type FreeText<'a> = &'a dyn Fn(&[String]) -> bool;

/// The first refused character in any string or field name of `value`.
pub(crate) fn find(value: &Value, free: FreeText) -> Option<Found> {
    find_at(value, &mut Vec::new(), free)
}

/// As [`find`], for the fields of `object` that `include` accepts.
pub(crate) fn find_in_fields(
    object: &serde_json::Map<String, Value>,
    include: impl Fn(&str) -> bool,
    free: FreeText,
) -> Option<Found> {
    let mut path = Vec::new();
    object
        .iter()
        .filter(|(key, _)| include(key))
        .find_map(|(key, value)| find_in_field(key, value, &mut path, free))
}

fn find_in_field(
    key: &str,
    value: &Value,
    path: &mut Vec<String>,
    free: FreeText,
) -> Option<Found> {
    if let Some(character) = refused_in_identifier(key) {
        path.push("<key>".into());
        let field = path.join(".");
        path.pop();
        return Some(Found { field, character });
    }
    path.push(key.into());
    let found = find_at(value, path, free);
    path.pop();
    found
}

fn find_at(value: &Value, path: &mut Vec<String>, free: FreeText) -> Option<Found> {
    match value {
        Value::String(text) => {
            let character = if free(path) {
                refused_character(text)
            } else {
                refused_in_identifier(text)
            };
            character.map(|character| Found {
                field: path.join("."),
                character,
            })
        }
        Value::Array(items) => items.iter().enumerate().find_map(|(index, item)| {
            path.push((index + 1).to_string());
            let found = find_at(item, path, free);
            path.pop();
            found
        }),
        Value::Object(fields) => fields
            .iter()
            .find_map(|(key, value)| find_in_field(key, value, path, free)),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn control_separator_and_direction_characters_are_refused() {
        for character in [
            '\0', '\t', '\n', '\r', '\u{1B}', '\u{7F}', '\u{85}', '\u{9B}', '\u{061C}', '\u{200E}',
            '\u{200F}', '\u{2028}', '\u{2029}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
            '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{206A}', '\u{206B}',
            '\u{206C}', '\u{206D}', '\u{206E}', '\u{206F}',
        ] {
            assert!(is_refused(character), "U+{:04X}", u32::from(character));
            let text = format!("a{character}b");
            assert_eq!(refused_character(&text), Some(character));
            assert_eq!(refused_in_identifier(&text), Some(character));
        }
    }

    #[test]
    fn an_identifier_may_hold_no_format_character_and_no_noncharacter() {
        for character in [
            '\u{00AD}',
            '\u{0600}',
            '\u{06DD}',
            '\u{070F}',
            '\u{08E2}',
            '\u{180E}',
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{2060}',
            '\u{2061}',
            '\u{2064}',
            '\u{FEFF}',
            '\u{FFF9}',
            '\u{FFFB}',
            '\u{110BD}',
            '\u{13430}',
            '\u{1BCA0}',
            '\u{1D173}',
            '\u{E0001}',
            '\u{E0020}',
            '\u{E0041}',
            '\u{E007F}',
            '\u{FDD0}',
            '\u{FDEF}',
            '\u{FFFE}',
            '\u{FFFF}',
            '\u{1FFFE}',
            '\u{10FFFF}',
        ] {
            let text = format!("a{character}b");
            assert_eq!(
                refused_in_identifier(&text),
                Some(character),
                "U+{:04X}",
                u32::from(character)
            );
            // Free text may hold it.
            assert_eq!(
                refused_character(&text),
                None,
                "U+{:04X}",
                u32::from(character)
            );
        }
        for text in [
            "PACK_VOLTAGE",
            "7E0-7E8",
            "Größe",
            "電圧",
            "a b",
            "🔋",
            "é",
            "e\u{301}",
        ] {
            assert_eq!(refused_in_identifier(text), None, "{text}");
        }
        for character in [
            '\u{00AC}',
            '\u{00AE}',
            '\u{2065}',
            '\u{2070}',
            '\u{FDCF}',
            '\u{FDF0}',
            '\u{FFFC}',
            '\u{FFFD}',
            '\u{E0100}',
        ] {
            assert!(
                !is_refused_in_identifier(character),
                "U+{:04X}",
                u32::from(character)
            );
        }
    }

    #[test]
    fn text_made_of_white_space_and_format_characters_is_blank() {
        for text in [
            "",
            " ",
            "\t\n",
            "\u{200B}",
            " \u{200B}\u{FEFF}\u{2060} ",
            "\u{00AD}",
        ] {
            assert!(is_blank(text), "{text:?}");
        }
        for text in ["a", " a ", "\u{200B}a", "0", "°"] {
            assert!(!is_blank(text), "{text:?}");
        }
    }

    #[test]
    fn ordinary_text_in_any_script_is_not_refused() {
        for text in [
            "Battery voltage",
            "°C",
            "µV",
            "Ω",
            "km/h",
            "Kühlmittel",
            "Température d'eau",
            "バッテリー電圧",
            "напряжение",
            "جهد البطارية",
            "מתח",
            "a b",
            "a\u{A0}b",
            "a\u{200D}b",
            "🔋",
            "",
        ] {
            assert_eq!(refused_character(text), None, "{text}");
        }
        // The characters on either side of each refused range.
        for character in [
            ' ', '~', '\u{A0}', '\u{061B}', '\u{061D}', '\u{200D}', '\u{2010}', '\u{2027}',
            '\u{202F}', '\u{2065}', '\u{2070}',
        ] {
            assert!(!is_refused(character), "U+{:04X}", u32::from(character));
        }
    }

    #[test]
    fn a_character_is_found_in_any_string_or_field_name_with_its_path() {
        let found =
            |value: Value| find(&value, &|_| true).map(|found| (found.field, found.character));
        assert_eq!(found(json!({"a": "x", "b": [1, null, true, 1.5]})), None);
        assert_eq!(found(json!("x\ny")), Some((String::new(), '\n')));
        assert_eq!(found(json!({"name": "x\ny"})), Some(("name".into(), '\n')));
        assert_eq!(
            found(json!({"a": {"b": {"c": "\u{1B}[2J"}}})),
            Some(("a.b.c".into(), '\u{1B}'))
        );
        assert_eq!(
            found(json!({"list": ["fine", "bad\r"]})),
            Some(("list.2".into(), '\r'))
        );
        assert_eq!(
            found(json!({"a": {"b\tc": 1}})),
            Some(("a.<key>".into(), '\t'))
        );
        assert_eq!(
            found(json!({"\u{202E}": 1})),
            Some(("<key>".into(), '\u{202E}'))
        );
    }

    #[test]
    fn only_the_chosen_fields_are_searched() {
        let value = json!({"skip": "x\ny", "look": "fine"});
        let object = value.as_object().unwrap();
        assert_eq!(find_in_fields(object, |key| key != "skip", &|_| true), None);
        assert_eq!(
            find_in_fields(object, |_| true, &|_| true).map(|found| found.field),
            Some("skip".into())
        );
    }

    #[test]
    fn only_free_text_may_hold_a_format_character_and_a_field_name_never_may() {
        let value = json!({"id": "a\u{200B}b", "name": "a\u{200D}b"});
        let free = |path: &[String]| path.last().is_some_and(|step| step == "name");
        assert_eq!(
            find(&value, &free).map(|found| (found.field, found.character)),
            Some(("id".into(), '\u{200B}'))
        );
        assert_eq!(find(&json!({"name": "a\u{200D}b"}), &free), None);
        assert_eq!(
            find(&json!({"name": "a\u{206A}b"}), &free).map(|found| found.character),
            Some('\u{206A}')
        );
        assert_eq!(
            find(&json!({"na\u{FEFF}me": "x"}), &|_| true).map(|found| found.field),
            Some("<key>".into())
        );
    }
}
