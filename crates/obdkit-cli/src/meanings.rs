//! What the answers to raw reads mean, from a file the operator keeps under
//! `local/data/`: texts for trouble codes, and what the bytes and bit fields of a block
//! hold.
//!
//! None of that is tracked (`docs/write-gate.md`, decision D7). This module holds the
//! format of such a file, reads and checks it, and applies it to an answer that the
//! layout of `rawanswer` has already read. It takes no part in what is sent: the file
//! has no field for a read, a unit's identifier or a frame, and a read it describes is
//! made only if the sanctions file names it.
//!
//! The file is used only as the operator vetted it. Its SHA-256 is written in the entry
//! of the sanctions file (`Pin`), and a file whose bytes do not have that digest is
//! refused before the adapter is opened, as is a file git would track or one reached
//! through a link.
//!
//! What it gives is marked as from that file, with the source and the verification of
//! each entry, and stands next to what the layout says: the trouble code as four hex
//! digits, the length of a block. A field the file marks as an identifier, and every
//! field of the identity block whatever the file says, is printed only with identifiers
//! shown. A block whose length is not the file's is not decoded by the file, which is a
//! finding about the answer like any answer that is not laid out as described.

use crate::digest::sha256_hex;
use crate::privacy::Privacy;
use crate::rawread::{hex, read_unlinked_bytes, Fields, Node};
use crate::report::escaped;
use obdkit_defs::text::{is_blank, refused_character, refused_in_identifier};
use obdkit_stn::Framing;
use serde_json::{json, Value as Json};
use std::path::{Component, Path, PathBuf};

/// What the `format` field of a meanings file holds.
pub const FORMAT: &str = "obdkit-raw-meanings";
/// The version of the format this tool reads.
pub const VERSION: u64 = 1;

/// The largest meanings file that is read, in bytes.
pub(crate) const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// The most characters a text, a name or a note may have.
const MAX_TEXT: usize = 200;
/// The most characters the key of a source may have.
const MAX_KEY: usize = 64;
/// The most characters the name of the file in a pin may have.
const MAX_PATH: usize = 255;
/// The longest block a file can describe, in bytes behind the block number.
const MAX_BLOCK: u64 = 1024;
/// What a file is called in its errors about a field it does not have.
const THIS_FILE: &str = "a meanings file";
/// The name a meanings file gives the one framing the driver knows.
const P1_NAME: &str = "volvo-p1";
/// The blocks a file can describe: the identity block and the configuration block,
/// whose bytes the public layout gives no meaning.
const IDENTITY: u8 = 0xFB;
const CONFIGURATION: u8 = 0xFC;

/// Where the meanings file of an entry is, and the digest it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pin {
    /// The file, relative to the directory of the sanctions file.
    file: String,
    /// Its SHA-256, as 64 lower case hex digits.
    sha256: String,
}

impl Pin {
    /// Reads the `meanings` field of an entry: `{"file": "...", "sha256": "..."}`.
    pub(crate) fn read(node: Node, place: &str) -> Result<Pin, String> {
        let mut fields =
            Fields::in_file(node, format!("`meanings` of {place}"), "a sanctions file")?;
        let file = fields.text("file")?;
        let sha256 = fields.text("sha256")?;
        let place = fields.place.clone();
        fields.done()?;
        if !is_relative_name(&file) {
            return Err(format!(
                "`file` of {place} is not the name of a file below the directory of the \
                 sanctions file: 1 to {MAX_PATH} characters, relative, with no `..`, no \
                 `.` and no character a name may not hold"
            ));
        }
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!(
                "`sha256` of {place} is not a SHA-256: 64 hex digits in lower case"
            ));
        }
        Ok(Pin { file, sha256 })
    }

    /// The file, in the directory of the sanctions file `sanctions`.
    pub(crate) fn path(&self, sanctions: &str) -> PathBuf {
        Path::new(sanctions)
            .parent()
            .unwrap_or(Path::new(""))
            .join(&self.file)
    }
}

/// Whether `file` names a file below a directory: relative, every part of it a name,
/// none blank, and no character an identifier may not hold.
fn is_relative_name(file: &str) -> bool {
    let path = Path::new(file);
    (1..=MAX_PATH).contains(&file.chars().count())
        && refused_in_identifier(file).is_none()
        && !file.contains('\\')
        && path.components().all(|part| match part {
            Component::Normal(name) => !is_blank(&name.to_string_lossy()),
            _ => false,
        })
        // `a/./b` is read as `a/b`, so a `.` is looked for in the text as well.
        && !file.split('/').any(|part| part == "." || part == "..")
}

/// How far an entry of the file has been checked, as the file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verification {
    /// Taken from the source as it stands.
    Unverified,
    /// Seen to hold on a real vehicle.
    ObservedOnVehicle,
}

impl Verification {
    fn name(self) -> &'static str {
        match self {
            Verification::Unverified => "unverified",
            Verification::ObservedOnVehicle => "observed-on-vehicle",
        }
    }

    fn words(self) -> &'static str {
        match self {
            Verification::Unverified => "unverified",
            Verification::ObservedOnVehicle => "observed on a vehicle",
        }
    }
}

/// Where an entry of the file came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Provenance {
    /// A key of the file's `sources`.
    source: String,
    verification: Verification,
}

impl Provenance {
    fn words(&self) -> String {
        format!("[source `{}`, {}]", self.source, self.verification.words())
    }

    fn json(&self, object: &mut serde_json::Map<String, Json>) {
        object.insert("source".into(), json!(self.source));
        object.insert("verification".into(), json!(self.verification.name()));
    }
}

/// The text the file gives a trouble code of a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CodeText {
    code: u16,
    text: String,
    provenance: Provenance,
}

/// One field of a block: a byte, or the bits of a byte under a mask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Field {
    name: String,
    /// Counted from the first byte behind the block number.
    byte: usize,
    /// The bits of the byte that are the field, next to each other.
    mask: u8,
    /// What each value of the field means. Empty: the file names the field and gives no
    /// meaning to its values.
    values: Vec<(u8, String)>,
    /// Printed only with identifiers shown.
    identifier: bool,
    provenance: Provenance,
}

impl Field {
    /// The value of the field in `byte`, shifted down to its lowest bit.
    fn value(&self, byte: u8) -> u8 {
        (byte & self.mask) >> self.mask.trailing_zeros()
    }

    /// Where the field stands, in words: `Byte 4`, `Byte 5, bits 4 to 7`.
    fn place(&self) -> String {
        if self.mask == 0xFF {
            format!("Byte {}", self.byte)
        } else {
            let low = self.mask.trailing_zeros();
            let high = 7 - self.mask.leading_zeros();
            if low == high {
                format!("Byte {}, bit {low}", self.byte)
            } else {
                format!("Byte {}, bits {low} to {high}", self.byte)
            }
        }
    }
}

/// What the file says of one block of a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    block: u8,
    /// How many bytes stand behind the block number.
    length: usize,
    provenance: Provenance,
    fields: Vec<Field>,
}

/// What the file says of one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    address: u8,
    codes: Vec<CodeText>,
    blocks: Vec<Block>,
}

/// A meanings file that has been read, held against its pin and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meanings {
    /// The file, as reports name it.
    file: String,
    units: Vec<Unit>,
}

/// What a read's answer holds, as far as a meanings file can use it: the trouble codes
/// of a list, or the bytes of a block behind its number.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Held<'a> {
    Codes(&'a [u16]),
    Block {
        block: u8,
        bytes: &'a [u8],
    },
    /// Anything else: nothing in a meanings file applies to it.
    Other,
}

/// What a meanings file says of one answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Local {
    /// The file gives nothing for this read.
    Nothing,
    /// The trouble codes of the list, each with its text if the file has one.
    Texts(Vec<(u16, Option<CodeText>)>),
    /// The fields of a block whose length is the one the file gives, each with its
    /// value.
    Fields {
        block: u8,
        length: usize,
        provenance: Provenance,
        values: Vec<(Field, u8)>,
    },
}

/// What a meanings file made of one answer, or why it made nothing of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FromFile {
    file: String,
    pub(crate) local: Result<Local, String>,
}

impl Meanings {
    /// The file, as reports name it.
    pub(crate) fn file(&self) -> &str {
        &self.file
    }

    /// Reads the meanings file `pin` names for an entry of the sanctions file
    /// `sanctions`, whose framing is `framing`. Refused: a file git would track, by its
    /// name or by where it lies after every link on the way to it, a link, a file that
    /// is not a regular one or is too long, a file whose SHA-256 is not the pinned one,
    /// and anything in it that the format does not have. The digest is held against the
    /// pin before anything of the file is read as JSON.
    pub(crate) fn load(pin: &Pin, sanctions: &str, framing: Framing) -> Result<Meanings, String> {
        let path = pin.path(sanctions);
        let shown = path.display().to_string();
        let refused = |why: String| format!("the meanings file {}: {why}", escaped(&shown));
        let absolute = std::path::absolute(&path).map_err(|error| refused(error.to_string()))?;
        let tracked =
            |why: String| refused(format!("it is not read where git would track it: {why}"));
        crate::session::ignored_by_git(&absolute).map_err(tracked)?;
        let bytes = read_unlinked_bytes(&path, MAX_FILE_BYTES, THIS_FILE).map_err(refused)?;
        // A directory on the way may be a link into a place git tracks.
        let canonical = std::fs::canonicalize(&path).map_err(|error| refused(error.to_string()))?;
        crate::session::ignored_by_git(&canonical).map_err(tracked)?;
        if sha256_hex(&bytes) != pin.sha256 {
            // The digest the file has is not printed: the pin is the operator's to
            // write, after the file has been read through.
            return Err(refused(
                "its SHA-256 is not the one the entry pins, so it is not the file that \
                 was vetted. It is used only with the digest written in the entry"
                    .into(),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| refused("not text in UTF-8".into()))?;
        Meanings::from_json(&text, &shown, framing).map_err(refused)
    }

    /// Reads the text of a meanings file, which reports name `file`, for an entry whose
    /// framing is `framing`. The error names a field, a unit, a code or a block, and
    /// quotes no text of the file.
    pub(crate) fn from_json(text: &str, file: &str, framing: Framing) -> Result<Meanings, String> {
        let root: Node =
            serde_json::from_str(text).map_err(|error| format!("not JSON: {error}"))?;
        let mut root = Fields::in_file(root, "the file".into(), THIS_FILE)?;
        if root.text("format")? != FORMAT {
            return Err(format!("`format` is not `{FORMAT}`"));
        }
        if root.need("version")? != Node::Whole(VERSION) {
            return Err(format!(
                "`version` is not the whole number {VERSION}, the one version this tool reads"
            ));
        }
        free_text(&mut root, "title")?;
        let sources = sources(root.need("sources")?)?;
        let named = match root.text("framing")?.as_str() {
            P1_NAME => Framing::VolvoP1,
            _ => {
                return Err(format!(
                    "`framing` of the file is not a framing the driver knows ({P1_NAME})"
                ))
            }
        };
        if named != framing {
            return Err("`framing` of the file is not the framing of the entry".into());
        }
        let Node::List(nodes) = root.need("units")? else {
            return Err("`units` of the file is not a list".into());
        };
        root.done()?;
        let mut units: Vec<Unit> = Vec::new();
        for node in nodes {
            let unit = unit(node, &sources)?;
            if units.iter().any(|known| known.address == unit.address) {
                return Err(format!("unit {:02X} is in the file twice", unit.address));
            }
            units.push(unit);
        }
        Ok(Meanings {
            file: file.to_owned(),
            units,
        })
    }

    /// What the file says of `held`, the answer of unit `unit`.
    pub(crate) fn decode(&self, unit: u8, held: Held) -> FromFile {
        let local = match (self.units.iter().find(|known| known.address == unit), held) {
            (Some(known), Held::Codes(codes)) if !known.codes.is_empty() => Ok(Local::Texts(
                codes
                    .iter()
                    .map(|code| {
                        (
                            *code,
                            known.codes.iter().find(|text| text.code == *code).cloned(),
                        )
                    })
                    .collect(),
            )),
            (Some(known), Held::Block { block, bytes }) => {
                match known
                    .blocks
                    .iter()
                    .find(|described| described.block == block)
                {
                    None => Ok(Local::Nothing),
                    Some(described) if described.length != bytes.len() => Err(format!(
                        "block {block:02X} of unit {unit:02X} has {} bytes behind the block \
                         number, and the file describes it as {} bytes. Nothing of it is \
                         decoded by the file",
                        bytes.len(),
                        described.length
                    )),
                    Some(described) => Ok(Local::Fields {
                        block,
                        length: described.length,
                        provenance: described.provenance.clone(),
                        values: described
                            .fields
                            .iter()
                            .map(|field| (field.clone(), field.value(bytes[field.byte])))
                            .collect(),
                    }),
                }
            }
            _ => Ok(Local::Nothing),
        };
        FromFile {
            file: self.file.clone(),
            local,
        }
    }
}

/// Reads the `sources` of the file: an object of keys, each with a `name`, a
/// `reference`, a `licence`, the day it was `retrieved` and an optional `note`.
fn sources(node: Node) -> Result<Vec<String>, String> {
    let Node::Object(entries) = node else {
        return Err("`sources` of the file is not an object".into());
    };
    let mut keys: Vec<String> = Vec::new();
    for (key, node) in entries {
        if !is_key(&key) {
            return Err(format!(
                "a key of `sources` is not 1 to {MAX_KEY} characters that an identifier \
                 may hold"
            ));
        }
        if keys.contains(&key) {
            return Err(format!("the source `{key}` is there twice"));
        }
        let mut fields = Fields::in_file(node, format!("source `{key}`"), THIS_FILE)?;
        for name in ["name", "reference", "licence"] {
            free_text(&mut fields, name)?;
        }
        let retrieved = fields.text("retrieved")?;
        if !is_date(&retrieved) {
            return Err(format!(
                "`retrieved` of source `{key}` is not a day written YYYY-MM-DD"
            ));
        }
        optional_free_text(&mut fields, "note")?;
        fields.done()?;
        keys.push(key);
    }
    if keys.is_empty() {
        return Err("`sources` of the file names no source".into());
    }
    Ok(keys)
}

/// Whether `key` can be the key of a source: 1 to [`MAX_KEY`] characters an identifier
/// may hold, and not blank.
fn is_key(key: &str) -> bool {
    (1..=MAX_KEY).contains(&key.chars().count())
        && refused_in_identifier(key).is_none()
        && !is_blank(key)
}

/// Whether `text` is a day written `YYYY-MM-DD`, with a month and a day that can be.
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        bytes[range.clone()]
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| text[range].parse().ok())
            .flatten()
    };
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && number(0..4).is_some()
        && number(5..7).is_some_and(|month| (1..=12).contains(&month))
        && number(8..10).is_some_and(|day| (1..=31).contains(&day))
}

/// Takes the field `name` as text for people: not blank, at most [`MAX_TEXT`]
/// characters, and no character that a text may not hold (`obdkit_defs::text`).
fn free_text(fields: &mut Fields, name: &str) -> Result<String, String> {
    let text = fields.text(name)?;
    check_free_text(&text, name, &fields.place)?;
    Ok(text)
}

/// Takes the field `name`, which may be left out, as text for people.
fn optional_free_text(fields: &mut Fields, name: &str) -> Result<(), String> {
    match fields.take(name) {
        None => Ok(()),
        Some(Node::Text(text)) => check_free_text(&text, name, &fields.place),
        Some(_) => Err(format!("`{name}` of {} is not text", fields.place)),
    }
}

fn check_free_text(text: &str, name: &str, place: &str) -> Result<(), String> {
    if let Some(character) = refused_character(text) {
        return Err(format!(
            "`{name}` of {place} holds the character U+{:04X}, which a text may not hold",
            u32::from(character)
        ));
    }
    if is_blank(text) {
        return Err(format!("`{name}` of {place} is empty"));
    }
    if text.chars().count() > MAX_TEXT {
        return Err(format!(
            "`{name}` of {place} is longer than {MAX_TEXT} characters"
        ));
    }
    Ok(())
}

/// Reads the `provenance` of an entry: the key of a source and how far it is verified.
fn provenance(fields: &mut Fields, sources: &[String]) -> Result<Provenance, String> {
    let place = fields.place.clone();
    let node = fields.take("provenance").ok_or_else(|| {
        format!("{place} has no `provenance`: every entry of the file says where it came from")
    })?;
    let mut inner = Fields::in_file(node, format!("`provenance` of {place}"), THIS_FILE)?;
    let source = inner.text("source")?;
    if !sources.contains(&source) {
        return Err(format!(
            "`provenance` of {place} names a source that `sources` does not have"
        ));
    }
    let verification = match inner.text("verification")?.as_str() {
        "unverified" => Verification::Unverified,
        "observed-on-vehicle" => Verification::ObservedOnVehicle,
        _ => {
            return Err(format!(
                "`verification` of {place} is not `unverified` or `observed-on-vehicle`"
            ))
        }
    };
    optional_free_text(&mut inner, "note")?;
    inner.done()?;
    Ok(Provenance {
        source,
        verification,
    })
}

/// Reads one unit of the file.
fn unit(node: Node, sources: &[String]) -> Result<Unit, String> {
    let mut fields = Fields::in_file(node, "a unit of the file".into(), THIS_FILE)?;
    let address = fields.hex("address", 2)? as u8;
    fields.place = format!("unit {address:02X}");
    let place = fields.place.clone();
    let mut codes: Vec<CodeText> = Vec::new();
    match fields.take("trouble_codes") {
        None => {}
        Some(Node::List(nodes)) => {
            for node in nodes {
                let code = code_text(node, &place, sources)?;
                if codes.iter().any(|known| known.code == code.code) {
                    return Err(format!(
                        "trouble code {:04X} of {place} is there twice",
                        code.code
                    ));
                }
                codes.push(code);
            }
        }
        Some(_) => return Err(format!("`trouble_codes` of {place} is not a list")),
    }
    let mut blocks: Vec<Block> = Vec::new();
    match fields.take("blocks") {
        None => {}
        Some(Node::List(nodes)) => {
            for node in nodes {
                let block = block(node, &place, sources)?;
                if blocks.iter().any(|known| known.block == block.block) {
                    return Err(format!(
                        "block {:02X} of {place} is there twice",
                        block.block
                    ));
                }
                blocks.push(block);
            }
        }
        Some(_) => return Err(format!("`blocks` of {place} is not a list")),
    }
    fields.done()?;
    if codes.is_empty() && blocks.is_empty() {
        return Err(format!("{place} gives no text and describes no block"));
    }
    Ok(Unit {
        address,
        codes,
        blocks,
    })
}

/// Reads the text of one trouble code of a unit.
fn code_text(node: Node, unit: &str, sources: &[String]) -> Result<CodeText, String> {
    let mut fields = Fields::in_file(node, format!("a trouble code of {unit}"), THIS_FILE)?;
    let code = fields.hex("code", 4)? as u16;
    fields.place = format!("trouble code {code:04X} of {unit}");
    if code == 0 {
        return Err(format!(
            "{}: 0000 ends a list of trouble codes and is no code",
            fields.place
        ));
    }
    let text = free_text(&mut fields, "text")?;
    let provenance = provenance(&mut fields, sources)?;
    fields.done()?;
    Ok(CodeText {
        code,
        text,
        provenance,
    })
}

/// Reads the description of one block of a unit.
fn block(node: Node, unit: &str, sources: &[String]) -> Result<Block, String> {
    let mut fields = Fields::in_file(node, format!("a block of {unit}"), THIS_FILE)?;
    let block = fields.hex("block", 2)? as u8;
    fields.place = format!("block {block:02X} of {unit}");
    let place = fields.place.clone();
    if ![IDENTITY, CONFIGURATION].contains(&block) {
        return Err(format!(
            "{place}: a meanings file describes the identity block (FB) and the \
             configuration block (FC), whose bytes the public layout gives no meaning"
        ));
    }
    let length = match fields.need("length")? {
        Node::Whole(length) if (1..=MAX_BLOCK).contains(&length) => length as usize,
        _ => {
            return Err(format!(
                "`length` of {place} is not a whole number of bytes from 1 to {MAX_BLOCK}"
            ))
        }
    };
    let provenance = provenance(&mut fields, sources)?;
    let Node::List(nodes) = fields.need("fields")? else {
        return Err(format!("`fields` of {place} is not a list"));
    };
    fields.done()?;
    let mut described: Vec<Field> = Vec::new();
    for (at, node) in nodes.into_iter().enumerate() {
        let field = field(node, &format!("field {} of {place}", at + 1), sources)?;
        let field = Field {
            // The public descriptions put a vehicle identification number in the
            // identity block: every field of it is an identifier, whatever the file
            // says.
            identifier: field.identifier || block == IDENTITY,
            ..field
        };
        if field.byte >= length {
            return Err(format!(
                "field {} of {place} is at byte {}, and the block has {length} bytes",
                at + 1,
                field.byte
            ));
        }
        if described
            .iter()
            .any(|known| known.byte == field.byte && known.mask & field.mask != 0)
        {
            return Err(format!(
                "field {} of {place} has a bit that another field of the block has",
                at + 1
            ));
        }
        if described.iter().any(|known| known.name == field.name) {
            return Err(format!(
                "field {} of {place} has the name of another field of the block",
                at + 1
            ));
        }
        described.push(field);
    }
    if described.is_empty() {
        return Err(format!("{place} has no field"));
    }
    Ok(Block {
        block,
        length,
        provenance,
        fields: described,
    })
}

/// Reads one field of a block.
fn field(node: Node, place: &str, sources: &[String]) -> Result<Field, String> {
    let mut fields = Fields::in_file(node, place.to_owned(), THIS_FILE)?;
    let name = free_text(&mut fields, "name")?;
    let byte = match fields.need("byte")? {
        Node::Whole(byte) if byte < MAX_BLOCK => byte as usize,
        _ => return Err(format!("`byte` of {place} is not a whole number")),
    };
    let mask = match fields.take("mask") {
        None => 0xFF,
        Some(Node::Text(text)) => hex(&text, 2)
            .map(|mask| mask as u8)
            .filter(|mask| *mask != 0 && is_contiguous(*mask))
            .ok_or_else(|| {
                format!(
                    "`mask` of {place} is not two hex digits whose bits are set, and next \
                     to each other"
                )
            })?,
        Some(_) => return Err(format!("`mask` of {place} is not text")),
    };
    let largest = mask >> mask.trailing_zeros();
    let mut values: Vec<(u8, String)> = Vec::new();
    match fields.take("values") {
        None => {}
        Some(Node::Object(entries)) => {
            for (key, node) in entries {
                let value = hex(&key, 2)
                    .map(|value| value as u8)
                    .ok_or_else(|| format!("a key of `values` of {place} is not two hex digits"))?;
                if value > largest {
                    return Err(format!(
                        "the value {value:02X} in `values` of {place} does not fit its mask"
                    ));
                }
                if values.iter().any(|(known, _)| *known == value) {
                    return Err(format!(
                        "the value {value:02X} is in `values` of {place} twice"
                    ));
                }
                let Node::Text(text) = node else {
                    return Err(format!(
                        "the meaning of {value:02X} in `values` of {place} is not text"
                    ));
                };
                check_free_text(&text, &format!("values.{value:02X}"), place)?;
                values.push((value, text));
            }
            if values.is_empty() {
                return Err(format!("`values` of {place} gives no value a meaning"));
            }
        }
        Some(_) => return Err(format!("`values` of {place} is not an object")),
    }
    let identifier = match fields.take("identifier") {
        None => false,
        Some(Node::Bool(identifier)) => identifier,
        Some(_) => return Err(format!("`identifier` of {place} is not true or false")),
    };
    let provenance = provenance(&mut fields, sources)?;
    fields.done()?;
    Ok(Field {
        name,
        byte,
        mask,
        values,
        identifier,
        provenance,
    })
}

/// Whether the set bits of `mask` stand next to each other.
fn is_contiguous(mask: u8) -> bool {
    let shifted = mask >> mask.trailing_zeros();
    shifted & shifted.wrapping_add(1) == 0
}

impl FromFile {
    /// Why the file did not decode the answer, if it did not.
    pub(crate) fn refusal(&self) -> Option<&str> {
        self.local.as_ref().err().map(String::as_str)
    }

    /// The words every line from the file starts with.
    fn from(&self) -> String {
        format!(
            "From {}, the pinned file (not from this tool)",
            escaped(&self.file)
        )
    }

    /// The lines of a report, without indentation.
    pub(crate) fn lines(&self, privacy: &Privacy) -> Vec<String> {
        match &self.local {
            Err(why) => vec![format!("Not decoded by {}: {why}", escaped(&self.file))],
            Ok(Local::Nothing) => vec![format!(
                "{} gives no meaning for this read",
                escaped(&self.file)
            )],
            Ok(Local::Texts(codes)) => {
                if codes.is_empty() {
                    return Vec::new();
                }
                let mut lines = vec![format!("{}:", self.from())];
                for (code, text) in codes {
                    lines.push(match text {
                        Some(text) => {
                            format!("  {code:04X}: {} {}", text.text, text.provenance.words())
                        }
                        None => format!("  {code:04X}: the file has no text for it"),
                    });
                }
                lines
            }
            Ok(Local::Fields {
                block,
                length,
                provenance,
                values,
            }) => {
                let mut lines = vec![format!(
                    "{}: block {block:02X} as {length} bytes behind the block number, the \
                     length of this one {}",
                    self.from(),
                    provenance.words()
                )];
                for (field, value) in values {
                    let place = field.place();
                    if field.identifier && !privacy.may_print_raw() {
                        lines.push(format!(
                            "  {place}: {}: withheld, it can be an identifier",
                            field.name
                        ));
                        continue;
                    }
                    let meaning = if field.values.is_empty() {
                        String::new()
                    } else {
                        match field.values.iter().find(|(known, _)| known == value) {
                            Some((_, meaning)) => format!(": {meaning}"),
                            None => ", which the file gives no meaning".into(),
                        }
                    };
                    lines.push(format!(
                        "  {place}: {} = {value:02X}{meaning} {}",
                        field.name,
                        field.provenance.words()
                    ));
                }
                lines
            }
        }
    }

    /// The same for `--json`.
    pub(crate) fn json(&self, privacy: &Privacy) -> Json {
        let mut object = serde_json::Map::new();
        object.insert("file".into(), json!(self.file));
        match &self.local {
            Err(why) => {
                object.insert("not_decoded".into(), json!(why));
            }
            Ok(Local::Nothing) => {
                object.insert("kind".into(), json!("nothing"));
            }
            Ok(Local::Texts(codes)) => {
                object.insert("kind".into(), json!("trouble_code_texts"));
                let codes: Vec<Json> = codes
                    .iter()
                    .map(|(code, text)| {
                        let mut entry = serde_json::Map::new();
                        entry.insert("code".into(), json!(format!("{code:04X}")));
                        match text {
                            Some(text) => {
                                entry.insert("text".into(), json!(text.text));
                                text.provenance.json(&mut entry);
                            }
                            None => {
                                entry.insert("text".into(), Json::Null);
                            }
                        }
                        Json::Object(entry)
                    })
                    .collect();
                object.insert("codes".into(), json!(codes));
            }
            Ok(Local::Fields {
                block,
                length,
                provenance,
                values,
            }) => {
                object.insert("kind".into(), json!("block_fields"));
                object.insert("block".into(), json!(format!("{block:02X}")));
                object.insert("length".into(), json!(length));
                object.insert("length_fits_the_file".into(), json!(true));
                provenance.json(&mut object);
                let fields: Vec<Json> = values
                    .iter()
                    .map(|(field, value)| {
                        let mut entry = serde_json::Map::new();
                        entry.insert("name".into(), json!(field.name));
                        entry.insert("byte".into(), json!(field.byte));
                        entry.insert("mask".into(), json!(format!("{:02X}", field.mask)));
                        if field.identifier && !privacy.may_print_raw() {
                            entry.insert("withheld".into(), json!(true));
                        } else {
                            entry.insert("value".into(), json!(format!("{value:02X}")));
                            if !field.values.is_empty() {
                                entry.insert(
                                    "meaning".into(),
                                    field
                                        .values
                                        .iter()
                                        .find(|(known, _)| known == value)
                                        .map_or(Json::Null, |(_, meaning)| json!(meaning)),
                                );
                            }
                        }
                        field.provenance.json(&mut entry);
                        Json::Object(entry)
                    })
                    .collect();
                object.insert("fields".into(), json!(fields));
            }
        }
        Json::Object(object)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A meanings file with made-up texts and fields: two codes of unit 50, a
    /// configuration block of eight bytes with a byte, two bit fields, a field with no
    /// table and one the file marks as an identifier, and an identity block of five.
    pub(crate) fn example() -> Json {
        let made_up = json!({ "source": "made-up", "verification": "unverified" });
        json!({
            "format": "obdkit-raw-meanings",
            "version": 1,
            "title": "Made-up meanings for tests",
            "sources": {
                "made-up": {
                    "name": "Written for the tests",
                    "reference": "nowhere",
                    "licence": "CC0-1.0",
                    "retrieved": "2026-01-02",
                    "note": "None of this is about a vehicle"
                }
            },
            "framing": "volvo-p1",
            "units": [{
                "address": "50",
                "trouble_codes": [
                    { "code": "E003", "text": "Made-up fault one", "provenance": made_up },
                    { "code": "0C15", "text": "Made-up fault two",
                      "provenance": { "source": "made-up", "verification": "observed-on-vehicle",
                                      "note": "Seen once" } }
                ],
                "blocks": [
                    {
                        "block": "FC",
                        "length": 8,
                        "provenance": made_up,
                        "fields": [
                            { "name": "Made-up option", "byte": 2,
                              "values": { "00": "Absent", "01": "Fitted" },
                              "provenance": made_up },
                            { "name": "Made-up level", "byte": 3, "mask": "F0",
                              "values": { "00": "Low", "01": "High" },
                              "provenance": made_up },
                            { "name": "Made-up flag", "byte": 3, "mask": "01",
                              "values": { "00": "Off", "01": "On" },
                              "provenance": made_up },
                            { "name": "Made-up count", "byte": 4, "provenance": made_up },
                            { "name": "Made-up serial byte", "byte": 5, "identifier": true,
                              "provenance": made_up }
                        ]
                    },
                    {
                        "block": "FB",
                        "length": 5,
                        "provenance": made_up,
                        "fields": [
                            { "name": "Made-up first character", "byte": 1,
                              "values": { "5A": "Z" }, "identifier": false,
                              "provenance": made_up }
                        ]
                    }
                ]
            }]
        })
    }

    fn read(file: &Json) -> Result<Meanings, String> {
        Meanings::from_json(
            &file.to_string(),
            "local/data/meanings.json",
            Framing::VolvoP1,
        )
    }

    fn shown() -> Privacy {
        Privacy::new(true)
    }

    fn masked() -> Privacy {
        Privacy::new(false)
    }

    #[test]
    fn the_example_is_read_whole() {
        let meanings = read(&example()).unwrap();
        assert_eq!(meanings.file(), "local/data/meanings.json");
        assert_eq!(meanings.units.len(), 1);
        let unit = &meanings.units[0];
        assert_eq!(unit.address, 0x50);
        assert_eq!(unit.codes.len(), 2);
        assert_eq!(unit.codes[1].code, 0x0C15);
        assert_eq!(
            unit.codes[1].provenance.verification,
            Verification::ObservedOnVehicle
        );
        let configuration = &unit.blocks[0];
        assert_eq!((configuration.block, configuration.length), (0xFC, 8));
        assert_eq!(configuration.fields[1].mask, 0xF0);
        assert_eq!(configuration.fields[0].mask, 0xFF);
        assert!(configuration.fields[4].identifier);
        assert!(!configuration.fields[0].identifier);
        // Every field of the identity block is an identifier, whatever the file says.
        assert!(unit.blocks[1].fields[0].identifier);
    }

    /// `example()` with `change` made to it, read.
    fn changed(change: impl FnOnce(&mut Json)) -> Result<Meanings, String> {
        let mut file = example();
        change(&mut file);
        read(&file)
    }

    /// The refusal of `example()` with `change` made to it.
    fn refusal(change: impl FnOnce(&mut Json)) -> String {
        changed(change).unwrap_err()
    }

    fn field(file: &mut Json, block: usize, at: usize) -> &mut Json {
        &mut file["units"][0]["blocks"][block]["fields"][at]
    }

    #[test]
    fn a_field_the_format_does_not_have_is_refused_wherever_it_stands() {
        type Place = fn(&mut Json) -> &mut Json;
        let places: [(&str, Place); 8] = [
            ("the file", |file| file),
            ("source `made-up`", |file| &mut file["sources"]["made-up"]),
            ("unit 50", |file| &mut file["units"][0]),
            ("trouble code E003 of unit 50", |file| {
                &mut file["units"][0]["trouble_codes"][0]
            }),
            ("`provenance` of trouble code E003 of unit 50", |file| {
                &mut file["units"][0]["trouble_codes"][0]["provenance"]
            }),
            ("block FC of unit 50", |file| {
                &mut file["units"][0]["blocks"][0]
            }),
            ("field 1 of block FC of unit 50", |file| field(file, 0, 0)),
            ("`provenance` of field 1 of block FC of unit 50", |file| {
                &mut field(file, 0, 0)["provenance"]
            }),
        ];
        for (place, at) in places {
            for name in ["request", "frame", "send", "service", "x"] {
                let why = refusal(|file| {
                    at(file)[name] = json!("01");
                });
                assert_eq!(
                    why,
                    format!("{place} has the field `{name}`, which a meanings file does not have"),
                    "{place}"
                );
            }
        }
        // A field given twice is refused, not merged.
        let text = example()
            .to_string()
            .replacen("\"title\":", "\"title\":\"one\",\"title\":", 1);
        let why = Meanings::from_json(&text, "file", Framing::VolvoP1).unwrap_err();
        assert!(why.contains("the field `title` twice"), "{why}");
        // And so is a key of `values` given twice.
        let text = example().to_string().replacen(
            "\"00\":\"Absent\"",
            "\"00\":\"Absent\",\"00\":\"Fitted\"",
            1,
        );
        let why = Meanings::from_json(&text, "file", Framing::VolvoP1).unwrap_err();
        assert!(why.contains("value 00 is in `values`"), "{why}");
    }

    #[test]
    fn every_entry_needs_its_provenance_and_a_source_the_file_has() {
        let missing = [
            refusal(|file| {
                file["units"][0]["trouble_codes"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("provenance");
            }),
            refusal(|file| {
                file["units"][0]["blocks"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("provenance");
            }),
            refusal(|file| {
                field(file, 0, 2)
                    .as_object_mut()
                    .unwrap()
                    .remove("provenance");
            }),
        ];
        assert!(missing[0].starts_with("trouble code E003 of unit 50 has no `provenance`"));
        assert!(missing[1].starts_with("block FC of unit 50 has no `provenance`"));
        assert!(missing[2].starts_with("field 3 of block FC of unit 50 has no `provenance`"));
        for why in &missing {
            assert!(why.contains("says where it came from"), "{why}");
        }
        assert!(refusal(|file| {
            file["units"][0]["trouble_codes"][0]["provenance"] = Json::Null;
        })
        .contains("is not an object"));
        assert!(refusal(|file| {
            file["units"][0]["trouble_codes"][0]["provenance"]["source"] = json!("other");
        })
        .contains("names a source that `sources` does not have"));
        assert!(refusal(|file| {
            file["units"][0]["trouble_codes"][0]["provenance"]["verification"] = json!("trusted");
        })
        .contains("is not `unverified` or `observed-on-vehicle`"));
        assert!(refusal(|file| {
            file["units"][0]["trouble_codes"][0]["provenance"]
                .as_object_mut()
                .unwrap()
                .remove("verification");
        })
        .contains("has no field `verification`"));
        // A source needs every field but its note, and a day that can be.
        for name in ["name", "reference", "licence", "retrieved"] {
            let why = refusal(|file| {
                file["sources"]["made-up"]
                    .as_object_mut()
                    .unwrap()
                    .remove(name);
            });
            assert_eq!(why, format!("source `made-up` has no field `{name}`"));
        }
        for day in [
            "2026-1-02",
            "2026-13-01",
            "2026-00-10",
            "2026-01-32",
            "02.01.2026",
            "2026-01-0x",
        ] {
            let why = refusal(|file| file["sources"]["made-up"]["retrieved"] = json!(day));
            assert!(why.contains("not a day written YYYY-MM-DD"), "{day}: {why}");
        }
        assert!(changed(|file| {
            file["sources"]["made-up"]
                .as_object_mut()
                .unwrap()
                .remove("note");
        })
        .is_ok());
        assert!(refusal(|file| file["sources"] = json!({})).contains("names no source"));
    }

    #[test]
    fn a_character_a_text_may_not_hold_is_refused_and_not_quoted() {
        for character in [
            '\n', '\r', '\t', '\u{1B}', '\u{7F}', '\u{9B}', '\u{202E}', '\u{2066}', '\u{2028}',
        ] {
            type Place = fn(&mut Json, &str);
            let places: [(&str, Place); 7] = [
                ("`title` of the file", |file, text| {
                    file["title"] = json!(text)
                }),
                ("`name` of source `made-up`", |file, text| {
                    file["sources"]["made-up"]["name"] = json!(text)
                }),
                ("`note` of source `made-up`", |file, text| {
                    file["sources"]["made-up"]["note"] = json!(text)
                }),
                ("`text` of trouble code E003 of unit 50", |file, text| {
                    file["units"][0]["trouble_codes"][0]["text"] = json!(text)
                }),
                (
                    "`note` of `provenance` of trouble code E003 of unit 50",
                    |file, text| {
                        file["units"][0]["trouble_codes"][0]["provenance"]["note"] = json!(text)
                    },
                ),
                ("`name` of field 1 of block FC of unit 50", |file, text| {
                    field(file, 0, 0)["name"] = json!(text)
                }),
                (
                    "`values.01` of field 1 of block FC of unit 50",
                    |file, text| field(file, 0, 0)["values"]["01"] = json!(text),
                ),
            ];
            for (place, set) in places {
                let why = refusal(|file| set(file, &format!("Made{character}up")));
                assert_eq!(
                    why,
                    format!(
                        "{place} holds the character U+{:04X}, which a text may not hold",
                        u32::from(character)
                    )
                );
                assert!(!why.contains("Made"), "{why:?}");
            }
        }
        // The key of a source is held to the rule for identifiers.
        for key in ["made\u{200B}up", "made\nup", "", " "] {
            let why = refusal(|file| {
                let source = file["sources"]["made-up"].take();
                file["sources"] = json!({ key: source });
            });
            assert!(why.contains("a key of `sources`"), "{key:?}: {why}");
        }
        // Blank text, and text that is too long.
        let why = refusal(|file| file["units"][0]["trouble_codes"][0]["text"] = json!(" \u{200B}"));
        assert_eq!(why, "`text` of trouble code E003 of unit 50 is empty");
        let long = "x".repeat(201);
        let why = refusal(|file| file["units"][0]["trouble_codes"][0]["text"] = json!(long));
        assert!(why.contains("longer than 200 characters"), "{why}");
        assert!(changed(|file| {
            file["units"][0]["trouble_codes"][0]["text"] = json!("x".repeat(200))
        })
        .is_ok());
        // Text in any script is a text.
        assert!(changed(|file| {
            file["units"][0]["trouble_codes"][0]["text"] = json!("Kühlmittel °C 電圧 a\u{200D}b")
        })
        .is_ok());
    }

    #[test]
    fn the_head_of_the_file_is_held_to_the_format() {
        assert_eq!(
            refusal(|file| file["format"] = json!("obdkit-definitions")),
            "`format` is not `obdkit-raw-meanings`"
        );
        for version in [json!(2), json!(1.0), json!("1")] {
            assert!(refusal(|file| file["version"] = version.clone())
                .starts_with("`version` is not the whole number 1"));
        }
        assert!(refusal(|file| file["framing"] = json!("other"))
            .contains("not a framing the driver knows"));
        assert!(refusal(|file| file["units"] = json!({})).contains("is not a list"));
        let why = Meanings::from_json("[1, 2]", "file", Framing::VolvoP1).unwrap_err();
        assert_eq!(why, "the file is not an object");
        let why = Meanings::from_json("{", "file", Framing::VolvoP1).unwrap_err();
        assert!(why.starts_with("not JSON"), "{why}");
    }

    #[test]
    fn units_codes_and_blocks_are_each_there_once() {
        assert_eq!(
            refusal(|file| {
                let unit = file["units"][0].clone();
                file["units"].as_array_mut().unwrap().push(unit);
            }),
            "unit 50 is in the file twice"
        );
        assert_eq!(
            refusal(|file| {
                let code = file["units"][0]["trouble_codes"][0].clone();
                file["units"][0]["trouble_codes"]
                    .as_array_mut()
                    .unwrap()
                    .push(code);
            }),
            "trouble code E003 of unit 50 is there twice"
        );
        assert_eq!(
            refusal(|file| {
                let block = file["units"][0]["blocks"][0].clone();
                file["units"][0]["blocks"]
                    .as_array_mut()
                    .unwrap()
                    .push(block);
            }),
            "block FC of unit 50 is there twice"
        );
        assert_eq!(
            refusal(|file| {
                let unit = file["units"][0].as_object_mut().unwrap();
                unit.remove("trouble_codes");
                unit.remove("blocks");
            }),
            "unit 50 gives no text and describes no block"
        );
        assert!(refusal(|file| file["units"][0]["address"] = json!("5")).contains("2 hex digits"));
        // 0000 ends a list and is no code. A code is four hex digits.
        assert!(
            refusal(|file| file["units"][0]["trouble_codes"][0]["code"] = json!("0000"))
                .contains("0000 ends a list of trouble codes")
        );
        for code in ["E03", "E0003", "G003", "P0300"] {
            assert!(
                refusal(|file| file["units"][0]["trouble_codes"][0]["code"] = json!(code))
                    .contains("is not 4 hex digits"),
                "{code}"
            );
        }
    }

    #[test]
    fn a_block_is_the_identity_or_the_configuration_block_with_fields_that_fit_it() {
        for block in ["F0", "F5", "00", "FD"] {
            let why = refusal(|file| file["units"][0]["blocks"][0]["block"] = json!(block));
            assert!(
                why.contains("describes the identity block (FB) and the configuration"),
                "{why}"
            );
        }
        for length in [json!(0), json!(1025), json!(-1), json!(8.0), json!("8")] {
            let why = refusal(|file| file["units"][0]["blocks"][0]["length"] = length.clone());
            assert!(why.contains("from 1 to 1024"), "{length}: {why}");
        }
        assert_eq!(
            refusal(|file| field(file, 0, 0)["byte"] = json!(8)),
            "field 1 of block FC of unit 50 is at byte 8, and the block has 8 bytes"
        );
        assert!(changed(|file| field(file, 0, 0)["byte"] = json!(7)).is_ok());
        assert_eq!(
            refusal(|file| file["units"][0]["blocks"][0]["fields"] = json!([])),
            "block FC of unit 50 has no field"
        );
        // Two fields with a bit in common, and two with one name.
        assert_eq!(
            refusal(|file| field(file, 0, 2)["mask"] = json!("10")),
            "field 3 of block FC of unit 50 has a bit that another field of the block has"
        );
        assert!(changed(|file| field(file, 0, 2)["mask"] = json!("0E")).is_ok());
        assert_eq!(
            refusal(|file| field(file, 0, 3)["name"] = json!("Made-up option")),
            "field 4 of block FC of unit 50 has the name of another field of the block"
        );
        // A mask is two hex digits, not zero, its bits next to each other.
        for mask in ["00", "A0", "81", "F", "FFF", "zz"] {
            let why = refusal(|file| field(file, 0, 1)["mask"] = json!(mask));
            assert!(
                why.contains("whose bits are set, and next to each other"),
                "{mask}: {why}"
            );
        }
        // Values fit the mask, are two hex digits, and have a text.
        let why = refusal(|file| field(file, 0, 1)["values"] = json!({ "10": "Too big" }));
        assert!(why.contains("value 10 in `values` of field 2"), "{why}");
        assert!(changed(|file| field(file, 0, 1)["values"] = json!({ "0F": "Largest" })).is_ok());
        let why = refusal(|file| field(file, 0, 0)["values"] = json!({ "1": "x" }));
        assert!(why.contains("is not two hex digits"), "{why}");
        let why = refusal(|file| field(file, 0, 0)["values"] = json!({ "01": 1 }));
        assert!(why.contains("is not text"), "{why}");
        let why = refusal(|file| field(file, 0, 0)["values"] = json!({}));
        assert!(why.contains("gives no value a meaning"), "{why}");
        let why = refusal(|file| field(file, 0, 0)["identifier"] = json!("yes"));
        assert!(why.contains("is not true or false"), "{why}");
    }

    #[test]
    fn a_pin_names_a_file_below_the_sanctions_file_and_its_digest() {
        let digest = "0".repeat(64);
        let pin = |file: &str, sha256: &str| {
            let node: Node =
                serde_json::from_value(json!({ "file": file, "sha256": sha256 })).unwrap();
            Pin::read(node, "entry `x`")
        };
        let read = pin("data/meanings.json", &digest).unwrap();
        assert_eq!(
            read.path("local/sanctions.json"),
            Path::new("local/data/meanings.json")
        );
        assert_eq!(read.path("sanctions.json"), Path::new("data/meanings.json"));
        assert!(pin("meanings.json", &"af".repeat(32)).is_ok());
        for file in [
            "",
            "/etc/meanings.json",
            "../meanings.json",
            "data/../../meanings.json",
            "./meanings.json",
            "data/./meanings.json",
            "data\\meanings.json",
            "data/mean\nings.json",
            "data/mean\u{200B}ings.json",
            " /x",
        ] {
            let why = pin(file, &digest).unwrap_err();
            assert!(
                why.starts_with("`file` of `meanings` of entry `x` is not the name"),
                "{file:?}: {why}"
            );
        }
        let long = "x".repeat(256);
        assert!(pin(&long, &digest).is_err());
        for sha256 in [
            "0".repeat(63),
            "0".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
            String::new(),
        ] {
            let why = pin("m.json", &sha256).unwrap_err();
            assert!(
                why.contains("64 hex digits in lower case"),
                "{sha256}: {why}"
            );
        }
        let node: Node = serde_json::from_value(
            json!({ "file": "m.json", "sha256": digest, "read": "50:block:FC" }),
        )
        .unwrap();
        assert_eq!(
            Pin::read(node, "entry `x`").unwrap_err(),
            "`meanings` of entry `x` has the field `read`, which a sanctions file does not have"
        );
    }

    /// The configuration block of the tests, behind its block number: a marker, a
    /// checksum, and four bytes. Two more are added where it is used.
    const CONFIGURATION_BYTES: [u8; 6] = [0x77, 0x00, 0x01, 0x11, 0x2A, 0xDE];

    #[test]
    fn trouble_codes_get_the_texts_the_file_has_with_their_provenance() {
        let meanings = read(&example()).unwrap();
        let decoded = meanings.decode(0x50, Held::Codes(&[0xE003, 0x0C15, 0x1234]));
        let lines = [
            "From local/data/meanings.json, the pinned file (not from this tool):",
            "  E003: Made-up fault one [source `made-up`, unverified]",
            "  0C15: Made-up fault two [source `made-up`, observed on a vehicle]",
            "  1234: the file has no text for it",
        ];
        for privacy in [shown(), masked()] {
            assert_eq!(decoded.lines(&privacy), lines);
            assert!(!privacy.masked_anything());
        }
        assert_eq!(
            decoded.json(&masked()),
            json!({
                "file": "local/data/meanings.json",
                "kind": "trouble_code_texts",
                "codes": [
                    { "code": "E003", "text": "Made-up fault one", "source": "made-up",
                      "verification": "unverified" },
                    { "code": "0C15", "text": "Made-up fault two", "source": "made-up",
                      "verification": "observed-on-vehicle" },
                    { "code": "1234", "text": null },
                ]
            })
        );
        assert_eq!(decoded.refusal(), None);
        // No code, nothing to say.
        assert!(meanings
            .decode(0x50, Held::Codes(&[]))
            .lines(&masked())
            .is_empty());
        // Another unit, and an answer that is no list or block.
        for decoded in [
            meanings.decode(0x51, Held::Codes(&[0xE003])),
            meanings.decode(0x50, Held::Other),
            meanings.decode(
                0x51,
                Held::Block {
                    block: 0xFC,
                    bytes: &[0; 8],
                },
            ),
        ] {
            assert_eq!(decoded.local, Ok(Local::Nothing));
            assert_eq!(
                decoded.lines(&masked()),
                ["local/data/meanings.json gives no meaning for this read"]
            );
            assert_eq!(
                decoded.json(&masked()),
                json!({ "file": "local/data/meanings.json", "kind": "nothing" })
            );
        }
    }

    #[test]
    fn a_block_is_decoded_byte_by_byte_and_field_by_field() {
        let meanings = read(&example()).unwrap();
        let mut bytes = CONFIGURATION_BYTES.to_vec();
        bytes.extend([0x00, 0x00]);
        let decoded = meanings.decode(
            0x50,
            Held::Block {
                block: 0xFC,
                bytes: &bytes,
            },
        );
        let head = "From local/data/meanings.json, the pinned file (not from this tool): \
                    block FC as 8 bytes behind the block number, the length of this one \
                    [source `made-up`, unverified]";
        let privacy = masked();
        assert_eq!(
            decoded.lines(&privacy),
            [
                head,
                "  Byte 2: Made-up option = 01: Fitted [source `made-up`, unverified]",
                "  Byte 3, bits 4 to 7: Made-up level = 01: High [source `made-up`, unverified]",
                "  Byte 3, bit 0: Made-up flag = 01: On [source `made-up`, unverified]",
                "  Byte 4: Made-up count = 2A [source `made-up`, unverified]",
                "  Byte 5: Made-up serial byte: withheld, it can be an identifier",
            ]
        );
        assert!(privacy.masked_anything());
        assert!(!decoded.lines(&masked()).join("\n").contains("DE"));
        let lines = decoded.lines(&shown());
        assert_eq!(
            lines[5],
            "  Byte 5: Made-up serial byte = DE [source `made-up`, unverified]"
        );
        let json = decoded.json(&masked());
        assert_eq!(json["kind"], "block_fields");
        assert_eq!(json["block"], "FC");
        assert_eq!(json["length"], 8);
        assert_eq!(json["length_fits_the_file"], true);
        assert_eq!(
            json["fields"][1],
            json!({ "name": "Made-up level", "byte": 3, "mask": "F0", "value": "01",
                    "meaning": "High", "source": "made-up", "verification": "unverified" })
        );
        assert_eq!(
            json["fields"][3],
            json!({ "name": "Made-up count", "byte": 4, "mask": "FF", "value": "2A",
                    "source": "made-up", "verification": "unverified" })
        );
        assert_eq!(
            json["fields"][4],
            json!({ "name": "Made-up serial byte", "byte": 5, "mask": "FF", "withheld": true,
                    "source": "made-up", "verification": "unverified" })
        );
        assert_eq!(decoded.json(&shown())["fields"][4]["value"], "DE");
        // A value the file gives no meaning is said to be one.
        bytes[2] = 0x07;
        let decoded = meanings.decode(
            0x50,
            Held::Block {
                block: 0xFC,
                bytes: &bytes,
            },
        );
        assert_eq!(
            decoded.lines(&masked())[1],
            "  Byte 2: Made-up option = 07, which the file gives no meaning [source \
             `made-up`, unverified]"
        );
        assert_eq!(decoded.json(&masked())["fields"][0]["meaning"], Json::Null);
        assert_eq!(decoded.refusal(), None);
        // Every value of every bit field is taken from its bits alone.
        for byte in 0..=u8::MAX {
            bytes[3] = byte;
            let Local::Fields { values, .. } = meanings
                .decode(
                    0x50,
                    Held::Block {
                        block: 0xFC,
                        bytes: &bytes,
                    },
                )
                .local
                .unwrap()
            else {
                panic!("not fields");
            };
            assert_eq!(values[1].1, byte >> 4);
            assert_eq!(values[2].1, byte & 1);
        }
    }

    #[test]
    fn a_block_of_another_length_is_not_decoded_by_the_file() {
        let meanings = read(&example()).unwrap();
        for length in [0, 1, 7, 9, 40] {
            let bytes = vec![0x11; length];
            let decoded = meanings.decode(
                0x50,
                Held::Block {
                    block: 0xFC,
                    bytes: &bytes,
                },
            );
            let why = decoded.refusal().unwrap();
            assert_eq!(
                why,
                format!(
                    "block FC of unit 50 has {length} bytes behind the block number, and \
                     the file describes it as 8 bytes. Nothing of it is decoded by the file"
                )
            );
            assert_eq!(
                decoded.lines(&shown()),
                [format!("Not decoded by local/data/meanings.json: {why}")]
            );
            assert_eq!(
                decoded.json(&shown()),
                json!({ "file": "local/data/meanings.json", "not_decoded": why })
            );
            assert!(!why.contains("11"), "{why}");
        }
    }

    #[test]
    fn every_field_of_the_identity_block_is_withheld_unless_identifiers_are_shown() {
        let meanings = read(&example()).unwrap();
        let bytes = *b"\x1FZZZF";
        let decoded = meanings.decode(
            0x50,
            Held::Block {
                block: 0xFB,
                bytes: &bytes,
            },
        );
        let privacy = masked();
        let lines = decoded.lines(&privacy);
        assert_eq!(
            lines[1],
            "  Byte 1: Made-up first character: withheld, it can be an identifier"
        );
        assert!(privacy.masked_anything());
        let text = format!("{lines:?}{}", decoded.json(&masked()));
        for needle in ["5A", "\"Z\"", ": Z"] {
            assert!(!text.contains(needle), "{needle}: {text}");
        }
        assert_eq!(
            decoded.lines(&shown())[1],
            "  Byte 1: Made-up first character = 5A: Z [source `made-up`, unverified]"
        );
    }

    #[test]
    fn a_mask_is_contiguous_bits() {
        for mask in 1..=u8::MAX {
            let low = mask.trailing_zeros();
            let width = 8 - mask.leading_zeros() - low;
            let expected = u32::from(mask) == ((1u32 << width) - 1) << low;
            assert_eq!(is_contiguous(mask), expected, "{mask:02X}");
        }
    }
}
