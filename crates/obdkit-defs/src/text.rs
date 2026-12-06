//! Characters that text in a definitions file may not hold.
//!
//! Text from a file ends up on a terminal and in reports. A line break in a name can print
//! a line of its own, an escape character can drive the terminal, and a character that
//! changes the direction of text can show something other than what the file says. None
//! of them has a place in a name, a unit, a label, a note or an identifier, so they are
//! refused in every string of a file and never cleaned out of one.

use serde_json::Value;

/// Whether `character` is refused: a control character (Unicode category Cc, which
/// includes tab, line feed, carriage return and escape), a line or paragraph separator,
/// or a character that marks or changes the direction of text.
pub(crate) fn is_refused(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// The first refused character in `text`.
pub(crate) fn refused_character(text: &str) -> Option<char> {
    text.chars().find(|character| is_refused(*character))
}

/// A refused character, and the field it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    /// The path to the field from the value that was searched, with `.` between the
    /// steps. A field name that itself holds the character is written `<key>`.
    pub(crate) field: String,
    pub(crate) character: char,
}

/// The first refused character in any string or field name of `value`.
pub(crate) fn find(value: &Value) -> Option<Found> {
    find_at(value, &mut Vec::new())
}

/// As [`find`], for the fields of `object` that `include` accepts.
pub(crate) fn find_in_fields(
    object: &serde_json::Map<String, Value>,
    include: impl Fn(&str) -> bool,
) -> Option<Found> {
    let mut path = Vec::new();
    for (key, value) in object {
        if !include(key) {
            continue;
        }
        if let Some(found) = find_in_field(key, value, &mut path) {
            return Some(found);
        }
    }
    None
}

fn find_in_field(key: &str, value: &Value, path: &mut Vec<String>) -> Option<Found> {
    if let Some(character) = refused_character(key) {
        path.push("<key>".into());
        return Some(Found {
            field: path.join("."),
            character,
        });
    }
    path.push(key.into());
    let found = find_at(value, path);
    path.pop();
    found
}

fn find_at(value: &Value, path: &mut Vec<String>) -> Option<Found> {
    match value {
        Value::String(text) => refused_character(text).map(|character| Found {
            field: path.join("."),
            character,
        }),
        Value::Array(items) => items.iter().enumerate().find_map(|(index, item)| {
            path.push((index + 1).to_string());
            let found = find_at(item, path);
            path.pop();
            found
        }),
        Value::Object(fields) => fields
            .iter()
            .find_map(|(key, value)| find_in_field(key, value, path)),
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
            '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            assert!(is_refused(character), "U+{:04X}", u32::from(character));
            let text = format!("a{character}b");
            assert_eq!(refused_character(&text), Some(character));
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
            '\u{202F}', '\u{2065}', '\u{206A}',
        ] {
            assert!(!is_refused(character), "U+{:04X}", u32::from(character));
        }
    }

    #[test]
    fn a_character_is_found_in_any_string_or_field_name_with_its_path() {
        let found = |value: Value| find(&value).map(|found| (found.field, found.character));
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
        assert_eq!(find_in_fields(object, |key| key != "skip"), None);
        assert_eq!(
            find_in_fields(object, |_| true).map(|found| found.field),
            Some("skip".into())
        );
    }
}
