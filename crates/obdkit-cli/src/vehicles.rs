//! The list of vehicles a checkout is used with, `local/vehicles.yaml`, as far as the
//! write gate reads it: which vehicles may be written to, and where their records are
//! kept (`docs/write-gate.md`, G4.8 and G5.2).
//!
//! The file is written by hand and holds vehicle identification numbers, so it is read
//! only where git does not track it. It is YAML, and this module reads the block style
//! such a file is written in and nothing else: mappings and lists by indentation, and
//! values on one line. Anything else in the file is refused with its line number, and
//! so is a key that this module does not know, in the entry of a vehicle that is
//! written to and under its `writes`. No YAML library is in
//! the workspace, and this file is all that would need one.
//!
//! ```yaml
//! vehicles:
//!   - make: Example
//!     vin: ZZZEXAMPLEZZZZZZZ
//!     writes:
//!       store: local/writes
//!       mirror: /Volumes/backup/obdkit-writes
//!       units:
//!         - request: 7E0
//!           serial: ABC123
//! ```

use std::path::{Path, PathBuf};

/// The vehicles file when `--vehicles` is not given.
pub const DEFAULT_VEHICLES_FILE: &str = "local/vehicles.yaml";
/// The largest vehicles file that is read, in bytes.
const MAX_BYTES: u64 = 1024 * 1024;

/// The keys the entry of a vehicle that is written to may have.
const VEHICLE_KEYS: [&str; 8] = [
    "make", "model", "year", "engine", "name", "notes", "vin", "writes",
];

/// A value of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Scalar(String),
    Map(Vec<(String, Node)>),
    List(Vec<Node>),
}

impl Node {
    fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(entries) => entries
                .iter()
                .find(|(known, _)| known == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn scalar(&self) -> Option<&str> {
        match self {
            Node::Scalar(text) => Some(text),
            _ => None,
        }
    }
}

/// One line of the file that holds something: its number, its indentation and its
/// text.
struct Line<'a> {
    number: usize,
    indent: usize,
    text: &'a str,
}

/// The value of a `key: value` line: plain, or in single or double quotes. Refuses
/// what the block style of this module does not have.
fn scalar(text: &str, number: usize) -> Result<String, String> {
    let refuse = |what: &str| {
        Err(format!(
            "line {number}: {what}, which this tool does not read"
        ))
    };
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some(rest) = text.strip_prefix(quote) {
            let Some(inner) = rest.strip_suffix(quote) else {
                return refuse("a quoted value that does not end on its line");
            };
            if inner.contains(quote) || inner.contains('\\') {
                return refuse("a quoted value with a quote or an escape in it");
            }
            return Ok(inner.to_owned());
        }
    }
    match text.chars().next() {
        Some('[' | '{') => return refuse("a list or a mapping written on one line"),
        Some('&' | '*' | '!') => return refuse("an anchor, an alias or a tag"),
        Some('|' | '>') => return refuse("a value over several lines"),
        _ => {}
    }
    // A comment after a value starts with a space and a hash.
    let text = text.split(" #").next().unwrap_or("").trim();
    Ok(text.to_owned())
}

/// Splits `key: value` or `key:`.
fn key_value(text: &str, number: usize) -> Result<(String, Option<String>), String> {
    let Some((key, value)) = text.split_once(':') else {
        return Err(format!(
            "line {number}: not `key: value`, which is all this tool reads"
        ));
    };
    let key = key.trim();
    if key.is_empty() || key.contains(['"', '\'', ' ', '[', '{']) {
        return Err(format!(
            "line {number}: a key that is not one plain word, which this tool does not read"
        ));
    }
    if !value.is_empty() && !value.starts_with(' ') {
        return Err(format!(
            "line {number}: no space after the colon of `{key}`"
        ));
    }
    let value = scalar(value, number)?;
    Ok((key.to_owned(), (!value.is_empty()).then_some(value)))
}

/// Reads the block that starts at `lines[*at]`, all of whose lines are indented by
/// `indent`.
fn block(lines: &[Line<'_>], at: &mut usize, indent: usize) -> Result<Node, String> {
    let first = &lines[*at];
    if first.text.starts_with("- ") || first.text == "-" {
        let mut items = Vec::new();
        while *at < lines.len() && lines[*at].indent == indent {
            let line = &lines[*at];
            let Some(rest) = line.text.strip_prefix('-') else {
                return Err(format!(
                    "line {}: a list item was expected here",
                    line.number
                ));
            };
            let rest = rest.trim_start();
            if rest.is_empty() || !rest.contains(':') {
                return Err(format!(
                    "line {}: a list item that is not a mapping, which this tool does not read",
                    line.number
                ));
            }
            // The item is a mapping whose first key stands behind the dash, and whose
            // other keys are indented to the same column.
            let inner = indent + (line.text.len() - rest.len());
            let mut entries = Vec::new();
            entry(lines, at, inner, rest, line.number, &mut entries)?;
            while *at < lines.len() && lines[*at].indent == inner {
                let (text, number) = (lines[*at].text, lines[*at].number);
                entry(lines, at, inner, text, number, &mut entries)?;
            }
            items.push(Node::Map(entries));
        }
        return Ok(Node::List(items));
    }
    let mut entries = Vec::new();
    while *at < lines.len() && lines[*at].indent == indent {
        let (text, number) = (lines[*at].text, lines[*at].number);
        entry(lines, at, indent, text, number, &mut entries)?;
    }
    Ok(Node::Map(entries))
}

/// Reads one `key: value` or `key:` with the block under it, whose key stands at
/// `indent`, and moves past it.
fn entry(
    lines: &[Line<'_>],
    at: &mut usize,
    indent: usize,
    text: &str,
    number: usize,
    entries: &mut Vec<(String, Node)>,
) -> Result<(), String> {
    let (key, value) = key_value(text, number)?;
    if entries.iter().any(|(known, _)| *known == key) {
        return Err(format!("line {number}: `{key}` is given twice"));
    }
    *at += 1;
    let deeper = *at < lines.len() && lines[*at].indent > indent;
    let node = match (value, deeper) {
        (Some(value), false) => Node::Scalar(value),
        (Some(_), true) => {
            return Err(format!(
                "line {}: indented under `{key}`, which has a value already",
                lines[*at].number
            ))
        }
        (None, true) => {
            let inner = lines[*at].indent;
            block(lines, at, inner)?
        }
        (None, false) => Node::Scalar(String::new()),
    };
    if *at < lines.len() && lines[*at].indent > indent {
        return Err(format!(
            "line {}: indented in a way that fits no block",
            lines[*at].number
        ));
    }
    entries.push((key, node));
    Ok(())
}

fn parse(text: &str) -> Result<Node, String> {
    let mut lines = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let content = raw.trim_end();
        let trimmed = content.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if content[..content.len() - trimmed.len()].contains('\t') {
            return Err(format!("line {number}: indented with a tab"));
        }
        if trimmed == "---" || trimmed == "..." || trimmed.starts_with('%') {
            return Err(format!(
                "line {number}: a document marker or a directive, which this tool does not read"
            ));
        }
        lines.push(Line {
            number,
            indent: content.len() - trimmed.len(),
            text: trimmed,
        });
    }
    if lines.is_empty() {
        return Ok(Node::Map(Vec::new()));
    }
    if lines[0].indent != 0 {
        return Err(format!(
            "line {}: the file starts indented",
            lines[0].number
        ));
    }
    let mut at = 0;
    let node = block(&lines, &mut at, 0)?;
    match lines.get(at) {
        None => Ok(node),
        Some(line) => Err(format!(
            "line {}: indented in a way that fits no block",
            line.number
        )),
    }
}

/// What the entry of a vehicle says about writing to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writes {
    /// Where the vehicle's records are kept.
    pub store: PathBuf,
    /// Where the copy of a dry run record goes before an execute.
    pub mirror: Option<PathBuf>,
    /// The control units named, each by its request identifier and its serial number
    /// as bytes.
    pub units: Vec<(String, Vec<u8>)>,
}

/// The vehicles file, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vehicles {
    file: String,
    root: Node,
}

impl Vehicles {
    /// Reads `file`. Refused if git tracks the place, if it is not a regular file of
    /// a sensible size, and if it is not written as this module reads it.
    pub fn load(file: &str) -> Result<Vehicles, String> {
        let path =
            std::path::absolute(Path::new(file)).map_err(|error| format!("{file}: {error}"))?;
        crate::session::ignored_by_git(&path)?;
        let text = crate::read_file(&path, MAX_BYTES).map_err(|why| format!("{file}: {why}"))?;
        Vehicles::from_text(file, &text)
    }

    pub(crate) fn from_text(file: &str, text: &str) -> Result<Vehicles, String> {
        let root = parse(text).map_err(|why| format!("{file}: {why}"))?;
        Ok(Vehicles {
            file: file.to_owned(),
            root,
        })
    }

    /// What the entry of the vehicle with this identification number says about
    /// writing to it. An error when the vehicle is not in the list, when its entry
    /// does not list it as writable, and when the entry is not as it must be. No
    /// message holds an identification number.
    pub fn writes(&self, vin: &str) -> Result<Writes, String> {
        let file = &self.file;
        let Some(Node::List(vehicles)) = self.root.get("vehicles") else {
            return Err(format!("{file} has no list `vehicles`"));
        };
        let mut found = vehicles
            .iter()
            .filter(|vehicle| vehicle.get("vin").and_then(Node::scalar) == Some(vin));
        let Some(vehicle) = found.next() else {
            return Err(format!(
                "the vehicle is not in {file}: no entry of `vehicles` has its `vin`"
            ));
        };
        if found.next().is_some() {
            return Err(format!("{file} has two entries with the vehicle's `vin`"));
        }
        // A key this tool does not know is refused, here as under `writes`: a key that
        // was meant to be `writes` or `vin` and is spelt otherwise says nothing.
        if let Node::Map(entries) = vehicle {
            if let Some((key, _)) = entries
                .iter()
                .find(|(key, _)| !VEHICLE_KEYS.contains(&key.as_str()))
            {
                return Err(format!(
                    "{file}: `{key}` in the vehicle's entry is not something this tool \
                     knows. Its keys: {}",
                    VEHICLE_KEYS.join(", ")
                ));
            }
        }
        let Some(writes @ Node::Map(entries)) = vehicle.get("writes") else {
            return Err(format!(
                "the vehicle's entry in {file} has no `writes`: it is not listed as one \
                 that may be written to"
            ));
        };
        if let Some((key, _)) = entries
            .iter()
            .find(|(key, _)| !["store", "mirror", "units"].contains(&key.as_str()))
        {
            return Err(format!(
                "{file}: `{key}` under `writes` is not something this tool knows"
            ));
        }
        let path = |key: &str| match writes.get(key).map(Node::scalar) {
            None => Ok(None),
            Some(Some(text)) if !text.is_empty() => Ok(Some(PathBuf::from(text))),
            Some(_) => Err(format!("{file}: `{key}` under `writes` is not a path")),
        };
        let Some(store) = path("store")? else {
            return Err(format!(
                "the vehicle's entry in {file} does not say where its records are kept \
                 (`store` under `writes`)"
            ));
        };
        let mut units = Vec::new();
        match writes.get("units") {
            None => {}
            Some(Node::List(listed)) => {
                for unit in listed {
                    let Node::Map(entries) = unit else {
                        return Err(format!("{file}: a unit under `writes` is not a mapping"));
                    };
                    if let Some((key, _)) = entries.iter().find(|(key, _)| {
                        !["request", "serial", "serial_hex"].contains(&key.as_str())
                    }) {
                        return Err(format!(
                            "{file}: `{key}` of a unit under `writes` is not something this \
                             tool knows"
                        ));
                    }
                    let text = |key: &str| unit.get(key).and_then(Node::scalar);
                    let Some(request) = text("request").filter(|request| !request.is_empty())
                    else {
                        return Err(format!("{file}: a unit under `writes` has no `request`"));
                    };
                    let serial = match (text("serial"), text("serial_hex")) {
                        (Some(serial), None) if !serial.is_empty() => serial.as_bytes().to_vec(),
                        (None, Some(digits)) => hex_bytes(digits).ok_or_else(|| {
                            format!(
                                "{file}: `serial_hex` of a unit is not hex digits of whole bytes"
                            )
                        })?,
                        _ => {
                            return Err(format!(
                                "{file}: a unit under `writes` needs `serial` or `serial_hex`, \
                                 one of them"
                            ))
                        }
                    };
                    units.push((request.to_ascii_uppercase(), serial));
                }
            }
            Some(_) => return Err(format!("{file}: `units` under `writes` is not a list")),
        }
        Ok(Writes {
            store,
            mirror: path("mirror")?,
            units,
        })
    }
}

fn hex_bytes(digits: &str) -> Option<Vec<u8>> {
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.is_ascii() {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NUMBER: &str = "ZZZFAKEFAKEFAKEZZ";

    const FILE: &str = "# The vehicles of this checkout.
adapter:
  model: An adapter
  port: /dev/cu.example   # where it is plugged in

vehicles:
  - make: Example
    model: \"One: the first\"
    year: 2010
  - make: Example
    vin: ZZZFAKEFAKEFAKEZZ
    writes:
      store: local/writes
      mirror: '/Volumes/backup/obdkit writes'
      units:
        - request: 7e0
          serial: ABC-123
        - request: 18DA10F1
          serial_hex: 00FF10
    year: 2012
";

    fn vehicles(text: &str) -> Result<Vehicles, String> {
        Vehicles::from_text("vehicles.yaml", text)
    }

    #[test]
    fn the_entry_of_a_vehicle_says_where_its_records_are_and_which_units_it_names() {
        let writes = vehicles(FILE).unwrap().writes(NUMBER).unwrap();
        assert_eq!(writes.store, PathBuf::from("local/writes"));
        assert_eq!(
            writes.mirror,
            Some(PathBuf::from("/Volumes/backup/obdkit writes"))
        );
        assert_eq!(
            writes.units,
            [
                ("7E0".to_owned(), b"ABC-123".to_vec()),
                ("18DA10F1".to_owned(), vec![0x00, 0xFF, 0x10])
            ]
        );
        // The rest of the file is read as the same block style and not looked at.
        let root = vehicles(FILE).unwrap().root;
        let port = root.get("adapter").and_then(|adapter| adapter.get("port"));
        assert_eq!(port.and_then(Node::scalar), Some("/dev/cu.example"));
        let Some(Node::List(list)) = root.get("vehicles") else {
            panic!("{root:?}");
        };
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0].get("model").and_then(Node::scalar),
            Some("One: the first")
        );
        assert_eq!(list[1].get("year").and_then(Node::scalar), Some("2012"));
    }

    #[test]
    fn a_vehicle_is_writable_only_with_an_entry_that_says_so_and_no_message_names_it() {
        let refused = |text: &str| {
            let why = vehicles(text)
                .and_then(|vehicles| vehicles.writes(NUMBER))
                .unwrap_err();
            assert!(!why.contains(NUMBER), "{why}");
            why
        };
        assert!(refused("vehicles:\n  - make: Example\n").contains("not in vehicles.yaml"));
        assert!(refused("adapter:\n  model: X\n").contains("no list `vehicles`"));
        assert!(refused("").contains("no list `vehicles`"));
        let entry = |rest: &str| format!("vehicles:\n  - vin: {NUMBER}\n{rest}");
        assert!(refused(&entry("")).contains("not listed as one that may be written to"));
        assert!(refused(&entry("    writes: yes\n")).contains("not listed as one"));
        assert!(refused(&entry("    writes:\n      mirror: /m\n")).contains("where its records"));
        assert!(
            refused(&entry("    writes:\n      store: s\n      force: true\n"))
                .contains("`force` under `writes`")
        );
        assert!(refused(&entry(
            "    writes:\n      store: s\n      units:\n        - request: 7E0\n"
        ))
        .contains("needs `serial` or `serial_hex`"));
        assert!(refused(&entry(
            "    writes:\n      store: s\n      units:\n        - serial: A\n"
        ))
        .contains("has no `request`"));
        assert!(refused(&entry(
            "    writes:\n      store: s\n      units:\n        - request: 7E0\n          serial_hex: ABC\n"
        ))
        .contains("not hex digits"));
        assert!(refused(&entry(
            "    writes:\n      store: s\n      units:\n        - request: 7E0\n          serial: A\n          wildcard: yes\n"
        ))
        .contains("`wildcard` of a unit"));
        // A key of the entry that the tool does not know, a misspelt `writes` among
        // them.
        assert!(refused(&entry("    write:\n      store: s\n"))
            .contains("`write` in the vehicle's entry"));
        assert!(
            refused(&entry("    writable: yes\n    writes:\n      store: s\n"))
                .contains("`writable` in the vehicle's entry")
        );
        let twice = format!("vehicles:\n  - vin: {NUMBER}\n  - vin: {NUMBER}\n");
        assert!(refused(&twice).contains("two entries"));
        // A vehicle that is not this one is not this one.
        let other = vehicles(FILE)
            .unwrap()
            .writes("ZZZFAKEFAKEFAKEZY")
            .unwrap_err();
        assert!(other.contains("not in vehicles.yaml"), "{other}");
        // With a store and nothing else the entry is enough to plan, and names no
        // mirror and no unit.
        let writes = vehicles(&entry("    writes:\n      store: s\n")).unwrap();
        assert_eq!(
            writes.writes(NUMBER).unwrap(),
            Writes {
                store: "s".into(),
                mirror: None,
                units: Vec::new()
            }
        );
    }

    #[test]
    fn what_is_not_the_block_style_is_refused_with_its_line() {
        for (text, expected) in [
            (
                "vehicles: [a, b]\n",
                "line 1: a list or a mapping written on one line",
            ),
            ("a: {b: c}\n", "line 1: a list or a mapping"),
            ("a: &anchor b\n", "line 1: an anchor"),
            ("a: *alias\n", "line 1: an anchor"),
            ("a: !tag b\n", "line 1: an anchor"),
            ("a: |\n  text\n", "line 1: a value over several lines"),
            ("a: >\n  text\n", "line 1: a value over several lines"),
            ("---\na: b\n", "line 1: a document marker"),
            ("%YAML 1.2\n", "line 1: a document marker"),
            ("a: b\n\tc: d\n", "line 2: indented with a tab"),
            ("a: \"b\n", "line 1: a quoted value that does not end"),
            (
                "a: \"b\\n\"\n",
                "line 1: a quoted value with a quote or an escape",
            ),
            ("just words\n", "line 1: not `key: value`"),
            ("a:b\n", "line 1: no space after the colon"),
            ("a b: c\n", "line 1: a key that is not one plain word"),
            ("a: b\na: c\n", "line 2: `a` is given twice"),
            ("a: b\n  c: d\n", "line 2: indented under `a`"),
            (
                "a:\n    b: c\n  d: e\n",
                "line 3: indented in a way that fits no block",
            ),
            ("  a: b\n", "line 1: the file starts indented"),
            ("a:\n  - b\n", "line 2: a list item that is not a mapping"),
            ("a:\n  - b: c\n  d: e\n", "line 3: a list item was expected"),
        ] {
            let why = vehicles(text).unwrap_err();
            assert!(why.contains(expected), "{text:?}: {why}");
        }
    }

    #[test]
    fn a_file_that_git_tracks_is_not_read() {
        // The manifest of this crate is tracked.
        let tracked = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let why = Vehicles::load(tracked).unwrap_err();
        assert!(why.contains("git does not ignore it"), "{why}");
        let missing = std::env::temp_dir().join("obdkit-no-such-vehicles.yaml");
        assert!(Vehicles::load(missing.to_str().unwrap()).is_err());
    }
}
