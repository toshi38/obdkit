//! `obdkit raw-read`: reads of a manufacturer framing in one raw session, under a
//! sanction that comes from a file.
//!
//! The driver sends a raw frame only under a `RawSanction`, which the calling code
//! builds for one session and the library does not keep (`docs/raw-can.md`, decision
//! R3). This module is that calling code. The owner's decision for a vehicle is written
//! down in a sanctions file under `local/`. An entry of it names a vehicle, a raw
//! preset, a framing and, unit by unit, what may be read: identifiers, blocks, the
//! trouble codes. The command line names the entry and which of those reads to make
//! now, and the session's sanction names those reads and nothing else of the entry.
//!
//! The frames of an answer are put together by the driver under the framing's rules
//! (`Framing::join_answer`), and what the whole message holds is read by the layout in
//! `rawanswer`. An answer that is not one whole message, or not laid out as described,
//! is reported as that, and no part of it is used.
//!
//! What this module can ask the driver for is `RawSanction::new`, `reads` and
//! `answers_from`. Whole frames that belong to no framing and a session on a bus where
//! nothing is heard are not in the file format, not on the command line and not in this
//! code.

use crate::commands::obd_target;
use crate::device::{
    bus_of, describe_raw_protocol, protocol_name, raw_bus_of, raw_protocol_name,
    raw_protocol_named, Device, Paced, RawEnd, RawExchange, Wire, PROVING_REQUEST,
};
use crate::failure::{Failure, Kind};
use crate::listen::{plural, prove_read_path, together, ReadPath};
use crate::meanings::{Meanings, Pin};
use crate::privacy::Privacy;
use crate::rawanswer::{self, Decoded};
use crate::report::{escaped, escaped_lines};
use crate::session::{Interrupt, Session};
use obdkit_diag::Obd;
use obdkit_stn::{
    AnswerStart, CanId, Framing, FramingMessage, FramingRead, IdBits, IdFilter, JoinError,
    Protocol, RawFrame, RawProtocol, RawSanction, ReadRequest, UnitReads,
};
use serde_json::{json, Map, Value as Json};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

/// The sanctions file when `--sanctions` is not given, from the current directory. In a
/// checkout of the repository that is under `local/`, which git ignores.
pub const DEFAULT_SANCTIONS_FILE: &str = "local/sanctions.json";

/// What the `format` field of a sanctions file holds.
pub const FORMAT: &str = "obdkit-sanctions";
/// The version of the format this tool reads.
pub const VERSION: u64 = 1;

/// The largest sanctions file that is read, in bytes.
const MAX_SANCTIONS_BYTES: u64 = 1024 * 1024;

/// How long the request after a session waits when an answer of the session was not one
/// whole message, so that frames of it that are still arriving are over.
const LATE_ANSWER_WAIT: Duration = Duration::from_millis(500);

/// The information type of OBD service 09 that holds the vehicle identification number.
const INFO_VIN: u8 = 0x02;

/// The name a sanctions file gives the one framing the driver knows.
const P1_NAME: &str = "volvo-p1";
/// Whether `text` can be the name of an entry: 1 to 64 letters, digits, `-`, `_`, `.`,
/// and not seventeen characters that a vehicle identification number could be. A name
/// is printed as it is, and nothing that looks like such a number is.
pub fn is_entry_name(text: &str) -> bool {
    let like_a_vin = text.len() == 17
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() && !matches!(byte.to_ascii_uppercase(), b'I' | b'O' | b'Q')
        });
    (1..=64).contains(&text.len())
        && !like_a_vin
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// What to read from a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    /// One data block.
    Block(u8),
    /// The data of one identifier.
    Identifier(u16),
    /// The list of the unit's trouble codes.
    TroubleCodes,
}

/// One read of one unit, as the command line names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Read {
    /// The unit's address inside the framing.
    pub unit: u8,
    pub what: What,
}

impl Read {
    /// Reads `UNIT:block:BB`, `UNIT:identifier:IIII` or `UNIT:trouble-codes`, with the
    /// numbers in hex digits.
    pub fn parse(word: &str) -> Option<Read> {
        let mut parts = word.split(':');
        let unit = hex(parts.next()?, 2)? as u8;
        let what = match (parts.next()?, parts.next()) {
            ("block", Some(block)) => What::Block(hex(block, 2)? as u8),
            ("identifier", Some(identifier)) => What::Identifier(hex(identifier, 4)? as u16),
            ("trouble-codes", None) => What::TroubleCodes,
            _ => return None,
        };
        parts.next().is_none().then_some(Read { unit, what })
    }

    /// The read in words.
    fn name(&self) -> String {
        match self.what {
            What::Block(block) => format!("unit {:02X}, block {block:02X}", self.unit),
            What::Identifier(identifier) => {
                format!("unit {:02X}, identifier {identifier:04X}", self.unit)
            }
            What::TroubleCodes => format!("unit {:02X}, the trouble codes", self.unit),
        }
    }

    /// The read as the driver names it.
    fn of_framing(&self) -> FramingRead {
        match self.what {
            What::Block(block) => FramingRead::Block(block),
            What::Identifier(identifier) => FramingRead::Identifier(identifier),
            What::TroubleCodes => FramingRead::TroubleCodes,
        }
    }

    /// The request frame of the read, built by the driver next to its read list.
    /// Whether it is sent is the driver's decision as well: it checks the frame
    /// against that list and the session's sanction.
    fn frame(&self, framing: Framing) -> Vec<u8> {
        framing.read_request(self.unit, self.of_framing())
    }

    /// What the first frame of an answer must carry after its first byte for the answer
    /// to be the addressed unit's, in the framing's form: the unit address, the service
    /// plus `40`, and the block, the identifier or the sub-function that was asked for.
    fn expected(&self, framing: Framing) -> Vec<u8> {
        framing.positive_answer_start(self.unit, self.of_framing())
    }

    /// [`Read::expected`] in words.
    fn expected_words(&self, framing: Framing) -> String {
        let service = framing.read_service(self.of_framing());
        let answer = self.expected(framing)[1];
        let head = format!(
            "the unit address {:02X}, {answer:02X} (service {service:02X} plus 40)",
            self.unit
        );
        match self.what {
            What::Block(block) => format!("{head} and the block {block:02X}"),
            What::Identifier(identifier) => format!("{head} and the identifier {identifier:04X}"),
            What::TroubleCodes => format!(
                "{head} and the sub-function {:02X}",
                self.expected(framing)[2]
            ),
        }
    }
}

/// A number written as exactly `digits` hex digits.
pub(crate) fn hex(text: &str, digits: usize) -> Option<u32> {
    (text.len() == digits && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(text, 16).ok())
        .flatten()
}

/// How an entry says which vehicle it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Vehicle {
    /// By the vehicle identification number, which the vehicle gives over OBD service
    /// 09.
    Vin(String),
    /// The vehicle gives no identification number over OBD service 09, so nothing
    /// identifies it: the operator names the entry.
    OffersNoVin,
}

/// What an entry lets a raw session read from one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    address: u8,
    /// The one identifier the unit answers from.
    answers_from: CanId,
    blocks: Vec<u8>,
    identifiers: Vec<(u16, u16)>,
    trouble_codes: bool,
}

impl Unit {
    fn names(&self, what: What) -> bool {
        match what {
            What::Block(block) => self.blocks.contains(&block),
            What::Identifier(identifier) => self
                .identifiers
                .iter()
                .any(|(from, to)| (*from..=*to).contains(&identifier)),
            What::TroubleCodes => self.trouble_codes,
        }
    }

    /// Everything the entry names for this unit, as the driver takes it.
    fn reads(&self) -> UnitReads {
        let mut reads = UnitReads::of(self.address);
        for block in &self.blocks {
            reads = reads.block(*block);
        }
        for (from, to) in &self.identifiers {
            reads = reads.identifiers(*from..=*to);
        }
        if self.trouble_codes {
            reads = reads.trouble_codes();
        }
        reads
    }
}

/// One entry of a sanctions file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    vehicle: Vehicle,
    raw: RawProtocol,
    framing: Framing,
    units: Vec<Unit>,
    /// The meanings file that decodes this entry's answers, with its digest.
    meanings: Option<Pin>,
}

/// A sanctions file that has been read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sanctions {
    entries: Vec<Entry>,
}

/// JSON as it stands in a file: an object keeps every field in order, so that a field
/// given twice is seen and not merged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    Null,
    Bool(bool),
    /// A number written as a whole number that is not negative.
    Whole(u64),
    /// Any other number.
    Number(f64),
    Text(String),
    List(Vec<Node>),
    Object(Vec<(String, Node)>),
}

impl<'de> serde::Deserialize<'de> for Node {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Node, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Node;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_unit<E>(self) -> Result<Node, E> {
                Ok(Node::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Node, E> {
                Ok(Node::Bool(value))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Node, E> {
                Ok(Node::Whole(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Node, E> {
                Ok(Node::Number(value as f64))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Node, E> {
                Ok(Node::Number(value))
            }

            fn visit_str<E>(self, value: &str) -> Result<Node, E> {
                Ok(Node::Text(value.to_owned()))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Node::List(items))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry::<String, Node>()? {
                    fields.push(field);
                }
                Ok(Node::Object(fields))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The fields of one object of the file. Every field has to be taken: one that is left
/// is one the format does not have.
pub(crate) struct Fields {
    /// Where the object stands in the file, in words.
    pub(crate) place: String,
    fields: Vec<(String, Node)>,
    /// What the file is, in words, for a field it does not have.
    file: &'static str,
}

impl Fields {
    fn of(node: Node, place: String) -> Result<Fields, String> {
        Fields::in_file(node, place, "a sanctions file")
    }

    /// The fields of an object of the file `file`, such as "a meanings file".
    pub(crate) fn in_file(node: Node, place: String, file: &'static str) -> Result<Fields, String> {
        let Node::Object(fields) = node else {
            return Err(format!("{place} is not an object"));
        };
        for (at, (name, _)) in fields.iter().enumerate() {
            if fields[..at].iter().any(|(known, _)| known == name) {
                return Err(format!("{place} has the field `{}` twice", escaped(name)));
            }
        }
        Ok(Fields {
            place,
            fields,
            file,
        })
    }

    pub(crate) fn take(&mut self, name: &str) -> Option<Node> {
        let at = self.fields.iter().position(|(known, _)| known == name)?;
        Some(self.fields.remove(at).1)
    }

    pub(crate) fn need(&mut self, name: &str) -> Result<Node, String> {
        self.take(name)
            .ok_or_else(|| format!("{} has no field `{name}`", self.place))
    }

    pub(crate) fn text(&mut self, name: &str) -> Result<String, String> {
        match self.need(name)? {
            Node::Text(text) => Ok(text),
            _ => Err(format!("`{name}` of {} is not text", self.place)),
        }
    }

    /// A field of `digits` hex digits.
    pub(crate) fn hex(&mut self, name: &str, digits: usize) -> Result<u32, String> {
        let text = self.text(name)?;
        hex(&text, digits)
            .ok_or_else(|| format!("`{name}` of {} is not {digits} hex digits", self.place))
    }

    /// Refuses whatever has not been taken. The format has no field that can be left
    /// out of this check, so a file cannot say more than this tool reads.
    pub(crate) fn done(self) -> Result<(), String> {
        match self.fields.first() {
            None => Ok(()),
            Some((name, _)) => Err(format!(
                "{} has the field `{}`, which {} does not have",
                self.place,
                escaped(name),
                self.file
            )),
        }
    }
}

impl Sanctions {
    /// Reads the sanctions file at `path`. Refused: a file git would track, a file
    /// that is not a regular one, and anything in it that the format does not have or
    /// the driver does not let a sanction name.
    pub fn load(path: &str) -> Result<Sanctions, Failure> {
        let refused = |why: String| Failure::new(Kind::Sanction, format!("{path}: {why}"));
        let absolute =
            std::path::absolute(Path::new(path)).map_err(|error| refused(error.to_string()))?;
        crate::session::ignored_by_git(&absolute).map_err(|why| {
            Failure::new(
                Kind::Sanction,
                format!("the sanctions file is not read where git would track it: {why}"),
            )
        })?;
        let text = read_unlinked(Path::new(path)).map_err(refused)?;
        Sanctions::from_json(&text).map_err(refused)
    }

    /// Reads the text of a sanctions file. The error says what is wrong and quotes no
    /// value of the file but a field name and an entry name.
    pub fn from_json(text: &str) -> Result<Sanctions, String> {
        let root: Node =
            serde_json::from_str(text).map_err(|error| format!("not JSON: {error}"))?;
        let mut root = Fields::of(root, "the file".into())?;
        if root.text("format")? != FORMAT {
            return Err(format!("`format` is not `{FORMAT}`"));
        }
        if root.need("version")? != Node::Whole(VERSION) {
            return Err(format!(
                "`version` is not the whole number {VERSION}, the one version this tool reads"
            ));
        }
        let Node::List(nodes) = root.need("entries")? else {
            return Err("`entries` is not a list".into());
        };
        root.done()?;
        let mut entries: Vec<Entry> = Vec::new();
        for (at, node) in nodes.into_iter().enumerate() {
            let entry = entry(node, at + 1)?;
            if entries.iter().any(|known| known.name == entry.name) {
                return Err(format!("the entry `{}` is there twice", entry.name));
            }
            entries.push(entry);
        }
        Ok(Sanctions { entries })
    }

    /// Works out the session for `reads` under the entry `name`, on a tool that was
    /// told to use `protocol`. Refused unless the entry is there, every read is one it
    /// names, and its raw preset is on the bus of `protocol`. Nothing has been opened.
    pub fn plan(
        &self,
        file: &str,
        name: &str,
        reads: &[Read],
        protocol: Protocol,
        limit: Duration,
        prove_read_path: bool,
    ) -> Result<RawPlan, Failure> {
        let refused = |why: String| {
            Failure::new(
                Kind::Sanction,
                format!("{why}. Nothing was opened and nothing was sent."),
            )
        };
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| refused(format!("{file} has no entry `{name}`")))?;
        // The one bus on which an answered request can prove the bit rate is the high
        // speed bus at 500 kbit/s. No request and no raw session goes to another.
        if raw_bus_of(entry.raw) != Wire::HighSpeed500 || bus_of(protocol) != Wire::HighSpeed500 {
            return Err(Failure::new(
                Kind::Sanction,
                format!(
                    "refused: entry `{name}` is for {}, and --protocol is {}. A raw session \
                     is entered only on the high speed bus at 500 kbit/s, with a protocol \
                     on that bus: it is the one bus whose bit rate an answered request of \
                     this tool proves (docs/first-vehicle.md, step 5), and nothing is sent \
                     on another. Nothing was opened and nothing was sent.",
                    raw_protocol_name(entry.raw),
                    protocol_name(protocol)
                ),
            ));
        }
        let mut units: Vec<&Unit> = Vec::new();
        for read in reads {
            let unit = entry
                .units
                .iter()
                .find(|unit| unit.address == read.unit)
                .ok_or_else(|| {
                    refused(format!(
                        "entry `{name}` of {file} does not name unit {:02X}",
                        read.unit
                    ))
                })?;
            if !unit.names(read.what) {
                return Err(refused(format!(
                    "entry `{name}` of {file} does not name this read: {}",
                    read.name()
                )));
            }
            if !units.iter().any(|known| known.address == unit.address) {
                units.push(unit);
            }
        }
        // The session's sanction names the reads of this command and nothing else of
        // the entry.
        let named: Vec<UnitReads> = units
            .iter()
            .map(|unit| {
                reads.iter().filter(|read| read.unit == unit.address).fold(
                    UnitReads::of(unit.address),
                    |named, read| match read.what {
                        What::Block(block) => named.block(block),
                        What::Identifier(identifier) => named.identifiers(identifier..=identifier),
                        What::TroubleCodes => named.trouble_codes(),
                    },
                )
            })
            .collect();
        let driver = |error: obdkit_stn::Error| {
            refused(format!(
                "the driver does not take this sanction: {}",
                reason(&error)
            ))
        };
        let mut sanction = RawSanction::new(entry.raw)
            .reads(entry.framing.request_id(), entry.framing, &named)
            .map_err(driver)?;
        for unit in &units {
            sanction = sanction
                .answers_from(IdFilter::exactly(unit.answers_from))
                .map_err(driver)?;
        }
        let meanings = entry
            .meanings
            .as_ref()
            .map(|pin| Meanings::load(pin, file, entry.framing))
            .transpose()
            .map_err(|why| refused(format!("entry `{name}` of {file} pins {why}")))?;
        Ok(RawPlan {
            file: file.to_owned(),
            entry: entry.name.clone(),
            vehicle: entry.vehicle.clone(),
            raw: entry.raw,
            framing: entry.framing,
            reads: reads
                .iter()
                .map(|read| {
                    let unit = units
                        .iter()
                        .find(|unit| unit.address == read.unit)
                        .expect("every read has its unit");
                    (*read, unit.answers_from)
                })
                .collect(),
            sanction: Some(sanction),
            limit,
            prove_read_path,
            interval: Duration::ZERO,
            meanings,
        })
    }
}

/// The text of the sanctions file at `path`: a regular file, not a link to one, of at
/// most [`MAX_SANCTIONS_BYTES`]. Whether git tracks the file is asked for its name, so
/// a name that git ignores must not lead to a file that it tracks.
fn read_unlinked(path: &Path) -> Result<String, String> {
    let bytes = read_unlinked_bytes(path, MAX_SANCTIONS_BYTES, "a sanctions file")?;
    String::from_utf8(bytes).map_err(|_| "not text in UTF-8".to_owned())
}

/// The bytes of the file `what` at `path`: a regular file, not a link to one, of at
/// most `limit` bytes.
pub(crate) fn read_unlinked_bytes(path: &Path, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let io = |error: std::io::Error| error.to_string();
    let link = format!("a link, and {what} is read only as the file it is");
    if std::fs::symlink_metadata(path).map_err(io)?.is_symlink() {
        return Err(link);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The name may be a link by now, and a pipe with no writer must not hold the
        // command up.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|error| {
        if std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) {
            link.clone()
        } else {
            io(error)
        }
    })?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err("not a regular file".into());
    }
    let too_long = || format!("{what} of more than {limit} bytes is not read");
    if metadata.len() > limit {
        return Err(too_long());
    }
    let mut bytes = Vec::new();
    let read = file.take(limit + 1).read_to_end(&mut bytes).map_err(io)?;
    if read as u64 > limit {
        return Err(too_long());
    }
    Ok(bytes)
}

/// Why the driver refused, without the words every refusal starts with.
fn reason(error: &obdkit_stn::Error) -> String {
    match error {
        obdkit_stn::Error::RequestRefused(why) => why.clone(),
        other => other.to_string(),
    }
}

/// Reads entry number `number` of the file.
fn entry(node: Node, number: usize) -> Result<Entry, String> {
    let mut fields = Fields::of(node, format!("entry {number}"))?;
    let name = fields.text("name")?;
    if !is_entry_name(&name) {
        return Err(format!(
            "the name of entry {number} is not 1 to 64 letters, digits, `-`, `_` and `.`, \
             or is seventeen characters that could be a vehicle identification number"
        ));
    }
    fields.place = format!("entry `{name}`");
    let place = fields.place.clone();
    let vehicle = vehicle(fields.need("vehicle")?, &place)?;
    let raw = fields.text("raw_protocol")?;
    let raw = raw_protocol_named(&raw)
        .ok_or_else(|| format!("`raw_protocol` of {place} is not a raw preset of this tool"))?;
    let framing = match fields.text("framing")?.as_str() {
        P1_NAME => Framing::VolvoP1,
        _ => {
            return Err(format!(
                "`framing` of {place} is not a framing the driver knows ({P1_NAME})"
            ))
        }
    };
    let Node::List(nodes) = fields.need("units")? else {
        return Err(format!("`units` of {place} is not a list"));
    };
    let meanings = fields
        .take("meanings")
        .map(|node| Pin::read(node, &place))
        .transpose()?;
    fields.done()?;
    let mut units: Vec<Unit> = Vec::new();
    for node in nodes {
        let unit = unit(node, &place, raw.id_bits())?;
        units.push(unit);
    }
    // The driver says whether a sanction may name all of this: a framing on a preset
    // it is not defined on, no unit, a unit twice, a unit with nothing to read, a
    // block or an identifier the framing does not read.
    let reads: Vec<UnitReads> = units.iter().map(Unit::reads).collect();
    RawSanction::new(raw)
        .reads(framing.request_id(), framing, &reads)
        .map_err(|error| {
            format!(
                "{place} names what the driver does not let a sanction name: {}",
                reason(&error)
            )
        })?;
    for unit in &units {
        RawSanction::new(raw)
            .answers_from(IdFilter::exactly(unit.answers_from))
            .map_err(|error| {
                format!(
                    "`answers_from` of unit {:02X} of {place}: {}",
                    unit.address,
                    reason(&error)
                )
            })?;
    }
    Ok(Entry {
        name,
        vehicle,
        raw,
        framing,
        units,
        meanings,
    })
}

/// Reads the `vehicle` of an entry: `{"vin": "..."}` or `{"offers_no_vin": true}`.
fn vehicle(node: Node, place: &str) -> Result<Vehicle, String> {
    let mut fields = Fields::of(node, format!("`vehicle` of {place}"))?;
    let vehicle = match (fields.take("vin"), fields.take("offers_no_vin")) {
        (Some(Node::Text(vin)), None) => {
            let characters = |byte: u8| {
                (byte.is_ascii_uppercase() || byte.is_ascii_digit())
                    && !matches!(byte, b'I' | b'O' | b'Q')
            };
            if vin.len() != 17 || !vin.bytes().all(characters) {
                // The value is not quoted: it may be a real number with a slip in it.
                return Err(format!(
                    "`vin` of {place} is not a vehicle identification number: 17 capital \
                     letters and digits without I, O and Q"
                ));
            }
            Vehicle::Vin(vin)
        }
        (None, Some(Node::Bool(true))) => Vehicle::OffersNoVin,
        _ => {
            return Err(format!(
                "`vehicle` of {place} has to hold either `vin` with the vehicle \
                 identification number as text, or `offers_no_vin` with `true`"
            ))
        }
    };
    fields.done()?;
    Ok(vehicle)
}

/// Reads one unit of an entry.
fn unit(node: Node, place: &str, bits: IdBits) -> Result<Unit, String> {
    let mut fields = Fields::of(node, format!("a unit of {place}"))?;
    let address = fields.hex("address", 2)? as u8;
    fields.place = format!("unit {address:02X} of {place}");
    let place = fields.place.clone();
    let digits = match bits {
        IdBits::Eleven => 3,
        IdBits::TwentyNine => 8,
    };
    let answers_from = fields.hex("answers_from", digits)?;
    let answers_from = match bits {
        IdBits::Eleven => CanId::new(answers_from),
        IdBits::TwentyNine => CanId::extended(answers_from),
    }
    .ok_or_else(|| format!("`answers_from` of {place} is not a {bits} identifier"))?;
    let mut blocks = Vec::new();
    match fields.take("blocks") {
        None => {}
        Some(Node::List(nodes)) => {
            for node in nodes {
                let block = match node {
                    Node::Text(text) => hex(&text, 2),
                    _ => None,
                }
                .ok_or_else(|| format!("a block of {place} is not two hex digits as text"))?;
                blocks.push(block as u8);
            }
        }
        Some(_) => return Err(format!("`blocks` of {place} is not a list")),
    }
    let mut identifiers = Vec::new();
    match fields.take("identifiers") {
        None => {}
        Some(Node::List(nodes)) => {
            for node in nodes {
                let mut range = Fields::of(node, format!("a range of identifiers of {place}"))?;
                let from = range.hex("from", 4)? as u16;
                let to = range.hex("to", 4)? as u16;
                range.done()?;
                identifiers.push((from, to));
            }
        }
        Some(_) => return Err(format!("`identifiers` of {place} is not a list")),
    }
    let trouble_codes = match fields.take("trouble_codes") {
        None => false,
        Some(Node::Bool(allowed)) => allowed,
        Some(_) => return Err(format!("`trouble_codes` of {place} is not true or false")),
    };
    fields.done()?;
    Ok(Unit {
        address,
        answers_from,
        blocks,
        identifiers,
        trouble_codes,
    })
}

/// A raw session that is ready to be entered: the entry it comes from, the reads of
/// this command, and the sanction that names them.
#[derive(Debug)]
pub struct RawPlan {
    file: String,
    entry: String,
    vehicle: Vehicle,
    raw: RawProtocol,
    framing: Framing,
    /// Each read with the identifier its unit answers from.
    reads: Vec<(Read, CanId)>,
    /// Used up by the session.
    sanction: Option<RawSanction>,
    limit: Duration,
    /// Whether `01 00` is sent after the session, to show that the read path is back.
    prove_read_path: bool,
    /// The shortest pause between two requests and between two frames.
    pub(crate) interval: Duration,
    /// The meanings file the entry pins, read and held against its digest.
    meanings: Option<Meanings>,
}

impl RawPlan {
    /// What the command will do, for standard error, before the first request.
    pub fn announcement(&self, protocol: Protocol) -> Vec<String> {
        let target = obd_target(protocol);
        let mut lines = vec![format!(
            "protocol {}. It is selected before the raw session and again after it",
            crate::device::describe_protocol(protocol)
        )];
        lines.push(match &self.vehicle {
            Vehicle::Vin(_) => format!(
                "first the vehicle identification number is read with OBD service 09 on \
                 the functional address {}. The session is entered only if it is the one \
                 of entry `{}`",
                target.request_id(),
                self.entry
            ),
            Vehicle::OffersNoVin => format!(
                "entry `{}` says that the vehicle offers no vehicle identification \
                 number. OBD service 09 is asked on the functional address {}, and the \
                 session is entered only if no control unit offers one. Nothing then \
                 identifies the vehicle: that it is the one the entry was written for is \
                 the operator's statement",
                self.entry,
                target.request_id()
            ),
        });
        lines.push(format!(
            "then a raw session on {}, for at most {} s. It is entered only if the bus \
             is heard at that bit rate",
            describe_raw_protocol(self.raw),
            self.limit.as_secs()
        ));
        for (read, answers_from) in &self.reads {
            lines.push(format!(
                "raw frame `{}` to {} ({}); answers are taken from {answers_from}",
                crate::device::hex(&read.frame(self.framing)),
                self.framing.request_id(),
                read.name()
            ));
        }
        lines
    }
}

/// How the vehicle was held against the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Identified {
    /// Its identification number over OBD service 09 is the entry's.
    ByVin(String),
    /// It offers none, as the entry says.
    NotIdentified,
}

/// Why an answer is not the addressed unit's in the framing's form.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Form {
    /// It is.
    Shown,
    /// Nothing was heard in the response window.
    Empty,
    /// A frame came from another identifier than the unit's.
    OtherIdentifier,
    /// The first frame does not start a message of the framing: by its first byte it
    /// continues or ends one.
    NotAStart,
    /// The first frame is too short, or counts too few bytes, to hold what the form
    /// asks for.
    TooShort,
    /// The first frame does not hold it.
    OtherBytes,
}

/// What the frames of an answer hold as one message.
#[derive(Debug)]
enum Content {
    /// The answer is not the addressed unit's in the framing's form, so nothing of it
    /// is used. If its frames are one message that is the unit's negative answer to
    /// the service that was asked, this is the code it carries.
    NotUsed { negative: Option<u8> },
    /// The frames are not one whole message of the framing.
    NotJoined(JoinError),
    /// The frames are one message, and this is what it holds, or why it is not laid
    /// out as the public description has it.
    Joined {
        message: FramingMessage,
        decoded: Result<Decoded, String>,
    },
}

/// How one read went.
#[derive(Debug)]
enum Outcome {
    /// The frame was sent, and these frames were heard in its response window.
    Answered {
        frames: Vec<RawFrame>,
        form: Form,
        content: Content,
    },
    /// The exchange failed. The frame may have been sent.
    Failed(obdkit_stn::Error),
    /// The frame was not sent, for this reason.
    NotSent(&'static str),
}

/// One read of a raw session.
#[derive(Debug)]
struct Exchange {
    framing: Framing,
    read: Read,
    answers_from: CanId,
    outcome: Outcome,
}

/// What a raw session did.
#[derive(Debug)]
pub struct RawReport {
    file: String,
    entry: String,
    /// The meanings file the entry pins, as reports name it.
    meanings: Option<String>,
    identified: Identified,
    raw: RawProtocol,
    framing: Framing,
    limit: Duration,
    exchanges: Vec<Exchange>,
    /// What leaving the session said.
    closed: Result<(), obdkit_stn::Error>,
    /// The protocol that leaving selects again.
    protocol: Protocol,
    /// What the request after the session showed.
    read_path: ReadPath,
    /// Whether the process was told to stop while the command ran.
    interrupted: bool,
}

/// Holds the answer to `read` against the framing's form: every frame from the unit's
/// answer identifier, and the first one a start of the answer by the driver's rule
/// (`Framing::answer_start`): a message of one frame or the first frame of several,
/// whose counted bytes carry the unit address, the service plus `40` and what was
/// asked for.
fn form(framing: Framing, read: &Read, answers_from: CanId, frames: &[RawFrame]) -> Form {
    let Some(first) = frames.first() else {
        return Form::Empty;
    };
    if frames.iter().any(|frame| frame.id != answers_from) {
        return Form::OtherIdentifier;
    }
    match framing.answer_start(read.unit, read.of_framing(), &first.data) {
        AnswerStart::Starts => Form::Shown,
        AnswerStart::NotAStart => Form::NotAStart,
        AnswerStart::TooShort => Form::TooShort,
        AnswerStart::OtherBytes => Form::OtherBytes,
        // The driver's list of verdicts can grow. One this tool does not know is not
        // taken for an answer in form.
        _ => Form::OtherBytes,
    }
}

/// Puts the frames of an answer together and reads what the message holds. The form
/// check comes first and is not changed by this: an answer that is not in the framing's
/// form is not used, and one that is has shown that the frame went out as written
/// whatever joining and decoding then say.
fn content(
    framing: Framing,
    read: &Read,
    answers_from: CanId,
    frames: &[RawFrame],
    form: &Form,
    meanings: Option<&Meanings>,
) -> Content {
    let joined = framing.join_answer(read.unit, answers_from, frames);
    if *form != Form::Shown {
        let service = framing.read_service(read.of_framing());
        return Content::NotUsed {
            negative: joined
                .ok()
                .and_then(|message| rawanswer::negative(message.data(), service)),
        };
    }
    match joined {
        Err(error) => Content::NotJoined(error),
        Ok(message) => {
            let decoded = rawanswer::decode(read, message.data(), meanings);
            Content::Joined { message, decoded }
        }
    }
}

/// Runs `plan` on `device`, on which `protocol` is selected: the check of the vehicle,
/// then the session. Returns what the session did, and the failure it ended with if a
/// read did not show what it must. A session that was not entered is a failure with
/// no report.
pub fn run<D: Device>(
    plan: &mut RawPlan,
    device: &mut D,
    protocol: Protocol,
    privacy: &Privacy,
    session: &Session,
    interrupt: &Interrupt,
    notes: &mut dyn std::io::Write,
) -> Result<(RawReport, Option<Failure>), Failure> {
    let interval = plan.interval;
    let identified = identify(plan, device, protocol, interval, privacy)?;
    if identified == Identified::NotIdentified {
        let _ = writeln!(
            notes,
            "obdkit: no control unit offers a vehicle identification number. The vehicle \
             is NOT identified: nothing has held it against the entry"
        );
    }
    if interrupt.raised() {
        return Err(Failure::new(
            Kind::Interrupted,
            "interrupted before the raw session was entered. Nothing was sent in one.",
        ));
    }
    let sanction = plan
        .sanction
        .take()
        .ok_or_else(|| Failure::input("the sanction of this session has been used"))?;
    let framing = plan.framing;
    let request_id = framing.request_id();
    let mut exchanges: Vec<Exchange> = Vec::new();
    let reads = plan.reads.clone();
    let end = device.raw_session(sanction, plan.limit, &mut |raw: &mut dyn RawExchange| {
        session.step("raw-session", |_| {
            json!({
                "stage": "entered",
                "raw_protocol": raw_protocol_name(plan.raw),
                "entry": plan.entry,
                "text": "Bit rate check: the bus was heard",
            })
        });
        let mut stopped = None;
        for (at, (read, answers_from)) in reads.iter().enumerate() {
            // The pause between two frames is where a command spends its time, so it
            // is looked at before the pause, during it and after it.
            if stopped.is_none() && at > 0 {
                pause(interval, interrupt);
            }
            if stopped.is_none() && interrupt.raised() {
                stopped = Some("the command was interrupted");
            }
            let outcome = if let Some(why) = stopped {
                Outcome::NotSent(why)
            } else {
                match raw.exchange(request_id, &read.frame(framing)) {
                    Ok(frames) => {
                        let form = form(framing, read, *answers_from, &frames);
                        let content = content(
                            framing,
                            read,
                            *answers_from,
                            &frames,
                            &form,
                            plan.meanings.as_ref(),
                        );
                        Outcome::Answered {
                            frames,
                            form,
                            content,
                        }
                    }
                    Err(error) => Outcome::Failed(error),
                }
            };
            if stopped.is_none() {
                stopped = match &outcome {
                    // The frames that were heard are not a whole message, so the rest
                    // of the answer may still be on its way. A frame sent now would
                    // have that rest in its response window.
                    Outcome::Answered {
                        form: Form::Shown,
                        content: Content::NotJoined(_),
                        ..
                    } => Some(
                        "the answer to an earlier read of the session was not one whole \
                         message, and nothing is sent behind it",
                    ),
                    Outcome::Answered {
                        form: Form::Shown, ..
                    } => None,
                    _ => Some("an earlier read of the session stopped it"),
                };
            }
            let exchange = Exchange {
                framing,
                read: *read,
                answers_from: *answers_from,
                outcome,
            };
            session.step("raw-exchange", |privacy| {
                let mut text = String::new();
                let _ = exchange.write_text(&mut text, request_id, privacy);
                json!({
                    "to": request_id.to_string(),
                    "frame": crate::device::hex(&exchange.read.frame(framing)),
                    "answers_from": exchange.answers_from.to_string(),
                    "in_form": exchange.in_form(),
                    "read_whole": exchange.read_whole(),
                    "text": text.trim_end(),
                })
            });
            exchanges.push(exchange);
        }
    });
    let closed = match end {
        RawEnd::NotEntered(error) => {
            let failure = not_entered(&error, privacy);
            session.step("raw-session", |privacy| {
                json!({
                    "stage": "not-entered",
                    "raw_protocol": raw_protocol_name(plan.raw),
                    "entry": plan.entry,
                    "text": escaped_lines(&not_entered(&error, privacy).message),
                })
            });
            return Err(failure);
        }
        RawEnd::Closed(closed) => closed,
    };
    let mut report = RawReport {
        file: plan.file.clone(),
        entry: plan.entry.clone(),
        meanings: plan
            .meanings
            .as_ref()
            .map(|meanings| meanings.file().to_owned()),
        identified,
        raw: plan.raw,
        framing: plan.framing,
        limit: plan.limit,
        exchanges,
        closed,
        protocol,
        read_path: ReadPath::NotChecked,
        interrupted: interrupt.raised(),
    };
    session.step("raw-session", |privacy| {
        json!({
            "stage": "closed",
            "confirmed": report.closed.is_ok(),
            "text": report.closed_text(privacy),
        })
    });
    let mut failures = report.failures_of_the_session(privacy);
    // What the answers hold is looked at apart from how the session went: an answer
    // that could not be put together or decoded is a finding about that answer. The
    // frame went out as written, so the procedure has not stopped.
    let findings = report.findings_about_the_answers();
    if plan.prove_read_path {
        // The request goes out only after a session that went as it must. After
        // anything else the procedure has stopped, and nothing more is sent.
        if !failures.is_empty() {
            report.read_path = ReadPath::NotSent(
                "the session did not go as it must, and nothing more is sent".into(),
            );
        } else if interrupt.raised() {
            report.read_path =
                ReadPath::NotSent("the command was interrupted, and sends nothing more".into());
        } else {
            // Frames of an answer that was not whole may still arrive. The request
            // waits them out, so that none of them is taken for its answer.
            if report.exchanges.iter().any(Exchange::not_joined) {
                let _ = writeln!(
                    notes,
                    "obdkit: an answer was not one whole message. Waiting {} ms before the \
                     request after the session, so that frames of it still arriving are over",
                    LATE_ANSWER_WAIT.as_millis()
                );
                pause(LATE_ANSWER_WAIT, interrupt);
            }
            let (read_path, failure) =
                prove_read_path(device, protocol, privacy, "the raw session");
            report.read_path = read_path;
            failures.extend(failure);
        }
    }
    if interrupt.raised() {
        report.interrupted = true;
        failures.push(Failure::new(
            Kind::Interrupted,
            match &report.closed {
                Ok(()) => format!(
                    "interrupted: the raw session was left and the adapter is back on {}. \
                     Nothing more was sent.",
                    protocol_name(protocol)
                ),
                Err(_) => "interrupted, and leaving the raw session was not confirmed.".to_owned(),
            },
        ));
    }
    // What stops the procedure is said first, and decides the kind of the failure.
    failures.extend(findings);
    Ok((report, together(failures)))
}

/// Waits `interval`, in slices, and ends the wait as soon as the command is told to
/// stop.
fn pause(interval: Duration, interrupt: &Interrupt) {
    const SLICE: Duration = Duration::from_millis(10);
    let started = std::time::Instant::now();
    while !interrupt.raised() {
        let left = interval.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(SLICE));
    }
}

/// A session the driver did not enter. Nothing was sent.
fn not_entered(error: &obdkit_stn::Error, privacy: &Privacy) -> Failure {
    match error {
        obdkit_stn::Error::RequestRefused(why) => Failure::new(
            Kind::Driver,
            format!(
                "refused: the raw session was not entered, and nothing was sent: {why}. \
                 A session is entered only when the bus is heard at the bit rate of the \
                 raw preset."
            ),
        ),
        other => {
            let failure = Failure::driver(other, privacy);
            Failure::new(
                failure.kind,
                format!(
                    "the raw session was not entered, and nothing was sent in it.\n{}",
                    failure.message
                ),
            )
        }
    }
}

/// Holds the vehicle against the entry of `plan`, with OBD service 09 on `protocol`.
fn identify<D: Device>(
    plan: &RawPlan,
    device: &mut D,
    protocol: Protocol,
    interval: Duration,
    privacy: &Privacy,
) -> Result<Identified, Failure> {
    let refused = |why: String| {
        Failure::new(
            Kind::Sanction,
            format!("{why}. The raw session was not entered, and nothing was sent in it."),
        )
    };
    let diag = |error: obdkit_diag::Error| Failure::diag(&error, privacy);
    let mut paced = Paced::new(device, interval);
    let mut obd = Obd::with_target(&mut paced, obd_target(protocol));
    let supported = obd.supported_info_types().map_err(diag)?;
    let mut listing = Vec::new();
    for unit in &supported {
        match &unit.result {
            Ok(types) if types.contains(INFO_VIN) => listing.push(unit.unit),
            Ok(_) => {}
            Err(error) => {
                return Err(refused(format!(
                    "the vehicle cannot be held against entry `{}`: {} did not say which \
                     information types of service 09 it supports ({})",
                    plan.entry,
                    unit.unit,
                    privacy.diag_error(error)
                )))
            }
        }
    }
    match (&plan.vehicle, listing.is_empty()) {
        (Vehicle::OffersNoVin, true) => {
            // That no control unit lists the number says something only if a control
            // unit answered. If none answered service 09, one has to answer `01 00`:
            // silence on this protocol is what a vehicle whose units answer on other
            // identifiers gives, whatever they offer.
            if supported.is_empty() {
                if !interval.is_zero() {
                    std::thread::sleep(interval);
                }
                let target = obd_target(protocol);
                let request = ReadRequest::new(&PROVING_REQUEST)
                    .map_err(|error| Failure::driver(&error, privacy))?;
                let answers = device
                    .request(&target, &request)
                    .map_err(|error| Failure::driver(&error, privacy))?;
                if answers.is_empty() || !device.framing_proven_for(&request) {
                    // An unanswered proving request stops the procedure here as it
                    // does everywhere else.
                    return Err(Failure::new(
                        Kind::NotShown,
                        format!(
                            "entry `{}` says that the vehicle offers no vehicle \
                             identification number, and no control unit answered on \
                             --protocol {}: neither `09 00` nor `01 00` to {}, which was not \
                             answered as service 01 PID 00. Silence does not say that no \
                             number is offered, and no answered request has shown the bit \
                             rate of this bus. The raw session was not entered, and nothing \
                             was sent in it.",
                            plan.entry,
                            protocol_name(protocol),
                            target.request_id()
                        ),
                    ));
                }
            }
            Ok(Identified::NotIdentified)
        }
        (Vehicle::OffersNoVin, false) => Err(refused(format!(
            "entry `{}` says that the vehicle offers no vehicle identification number, \
             and {} offers one. An entry for this vehicle has to carry it",
            plan.entry, listing[0]
        ))),
        (Vehicle::Vin(_), true) => Err(refused(format!(
            "the vehicle offers no vehicle identification number over OBD service 09, so \
             it cannot be held against the one of entry `{}`",
            plan.entry
        ))),
        (Vehicle::Vin(expected), false) => {
            let answers = obd.vin().map_err(diag)?;
            // Every control unit that lists the number has to give it, and every
            // number that is given, by whichever unit, has to be the entry's.
            if let Some(unit) = listing
                .iter()
                .find(|unit| answers.iter().all(|answer| answer.unit != **unit))
            {
                return Err(refused(format!(
                    "the vehicle cannot be held against entry `{}`: {unit} lists the \
                     vehicle identification number and did not answer for it",
                    plan.entry
                )));
            }
            for answer in &answers {
                let unit = answer.unit;
                match &answer.result {
                    Ok(vin) if vin == expected => {}
                    Ok(vin) => {
                        return Err(refused(format!(
                            "this is not the vehicle of entry `{}`: {unit} gives the \
                             vehicle identification number {}",
                            plan.entry,
                            escaped(&privacy.vin(vin))
                        )))
                    }
                    Err(error) => {
                        return Err(refused(format!(
                            "the vehicle cannot be held against entry `{}`: {unit} did \
                             not give its vehicle identification number ({})",
                            plan.entry,
                            privacy.diag_error(error)
                        )))
                    }
                }
            }
            Ok(Identified::ByVin(expected.clone()))
        }
    }
}

impl Exchange {
    /// Whether the read was answered by the addressed unit in the framing's form.
    fn in_form(&self) -> bool {
        matches!(
            self.outcome,
            Outcome::Answered {
                form: Form::Shown,
                ..
            }
        )
    }

    /// Whether the answer was in the framing's form and its frames were not one whole
    /// message.
    fn not_joined(&self) -> bool {
        matches!(
            self.outcome,
            Outcome::Answered {
                form: Form::Shown,
                content: Content::NotJoined(_),
                ..
            }
        )
    }

    /// Whether the answer was read whole: in the framing's form, one whole message,
    /// laid out as the public description has it, and decoded by the meanings file if
    /// the entry pins one.
    fn read_whole(&self) -> bool {
        matches!(
            &self.outcome,
            Outcome::Answered {
                form: Form::Shown,
                content: Content::Joined { decoded: Ok(decoded), .. },
                ..
            } if decoded.refused_by_the_file().is_none()
        )
    }

    /// What is said of the message the frames make, as lines without indentation. The
    /// bytes of the message are among them only when identifiers are shown.
    fn content_lines(
        &self,
        frames: &[RawFrame],
        content: &Content,
        privacy: &Privacy,
    ) -> Vec<String> {
        let service = self.framing.read_service(self.read.of_framing());
        match content {
            Content::NotUsed { negative: None } => Vec::new(),
            Content::NotUsed {
                negative: Some(code),
            } => vec![format!(
                "The frames are one message: a negative answer of unit {:02X} (7F) to \
                 service {service:02X}, with the code {code:02X}",
                self.read.unit
            )],
            Content::NotJoined(error) => {
                vec![format!("Not joined: {}", not_joined_reason(error))]
            }
            Content::Joined { message, decoded } => {
                let length = message.data().len();
                let mut lines = vec![format!(
                    "Joined: one message of {length} {} from {} {}",
                    plural(length, "byte"),
                    frames.len(),
                    plural(frames.len(), "frame")
                )];
                if privacy.shows_identifiers() {
                    lines.push(format!("  {}", crate::device::hex(message.data())));
                }
                match decoded {
                    Ok(decoded) => lines.extend(decoded.lines(privacy)),
                    Err(why) => lines.push(format!("Not decoded: {why}")),
                }
                lines
            }
        }
    }

    /// The identifiers the answer came from, each with the lengths of its frames.
    fn sources(frames: &[RawFrame]) -> Vec<(CanId, Vec<usize>)> {
        let mut sources: Vec<(CanId, Vec<usize>)> = Vec::new();
        for frame in frames {
            match sources.iter_mut().find(|(id, _)| *id == frame.id) {
                Some((_, lengths)) => lengths.push(frame.data.len()),
                None => sources.push((frame.id, vec![frame.data.len()])),
            }
        }
        sources
    }

    /// What the form check found, in words.
    fn form_words(&self, form: &Form) -> String {
        let expected = self.read.expected_words(self.framing);
        match form {
            Form::Shown => format!(
                "Answered by the addressed unit in the framing's form: yes. The first \
                 frame carries {expected}"
            ),
            Form::Empty => "No frame was heard in the response window. That does not show \
                that the unit was asked and stayed silent: until an answer in the framing \
                has shown that the adapter sends a frame as it is written (#116), the \
                adapter may have put another frame on the bus, or dropped the answers"
                .into(),
            Form::OtherIdentifier => format!(
                "Answered by the addressed unit in the framing's form: NO. A frame came \
                 from another identifier than {}",
                self.answers_from
            ),
            Form::NotAStart => "Answered by the addressed unit in the framing's form: NO. \
                The first frame does not start a message of the framing: by its first \
                byte it continues or ends one"
                .into(),
            Form::TooShort => format!(
                "Answered by the addressed unit in the framing's form: NO. The first \
                 frame is too short, or counts too few bytes, to carry {expected}"
            ),
            Form::OtherBytes => format!(
                "Answered by the addressed unit in the framing's form: NO. The first \
                 frame does not carry {expected}"
            ),
        }
    }

    fn write_text(&self, out: &mut String, to: CanId, privacy: &Privacy) -> std::fmt::Result {
        let name = self.read.name();
        let mut name = name.chars();
        let name: String = name
            .next()
            .map(|first| first.to_ascii_uppercase())
            .into_iter()
            .chain(name)
            .collect();
        writeln!(
            out,
            "{name}: `{}` to {to}",
            crate::device::hex(&self.read.frame(self.framing))
        )?;
        match &self.outcome {
            Outcome::NotSent(why) => writeln!(out, "  not sent: {why}"),
            Outcome::Failed(error) => writeln!(
                out,
                "  error: {}",
                escaped_lines(&Failure::driver(error, privacy).message).replace('\n', "\n  ")
            ),
            Outcome::Answered {
                frames,
                form,
                content,
            } => {
                for (id, lengths) in Exchange::sources(frames) {
                    let lengths: Vec<String> =
                        lengths.iter().map(|length| length.to_string()).collect();
                    writeln!(
                        out,
                        "  {} {} from {id}, of {} bytes",
                        lengths.len(),
                        plural(lengths.len(), "frame"),
                        lengths.join(", ")
                    )?;
                }
                if frames.iter().any(|frame| !frame.data.is_empty()) {
                    if privacy.may_print_raw() {
                        for frame in frames {
                            writeln!(out, "    {}: {}", frame.id, crate::device::hex(&frame.data))?;
                        }
                    } else {
                        writeln!(
                            out,
                            "  The data of the answer is not shown: it can hold identifiers"
                        )?;
                    }
                }
                writeln!(out, "  {}", self.form_words(form))?;
                for line in self.content_lines(frames, content, privacy) {
                    writeln!(out, "  {line}")?;
                }
                Ok(())
            }
        }
    }

    fn json(&self, to: CanId, privacy: &Privacy) -> Json {
        let mut object = Map::new();
        object.insert("unit".into(), json!(format!("{:02X}", self.read.unit)));
        let (kind, value) = match self.read.what {
            What::Block(block) => ("block", json!(format!("{block:02X}"))),
            What::Identifier(identifier) => ("identifier", json!(format!("{identifier:04X}"))),
            What::TroubleCodes => ("trouble_codes", json!(true)),
        };
        object.insert(kind.into(), value);
        object.insert("to".into(), json!(to.to_string()));
        object.insert(
            "frame".into(),
            json!(crate::device::hex(&self.read.frame(self.framing))),
        );
        object.insert("answers_from".into(), json!(self.answers_from.to_string()));
        match &self.outcome {
            Outcome::NotSent(why) => {
                object.insert("sent".into(), json!(false));
                object.insert("not_sent".into(), json!(why));
            }
            Outcome::Failed(error) => {
                object.insert(
                    "error".into(),
                    json!(Failure::driver(error, privacy).message),
                );
            }
            Outcome::Answered {
                frames,
                form,
                content,
            } => {
                let answers: Vec<Json> = Exchange::sources(frames)
                    .into_iter()
                    .map(|(id, lengths)| {
                        json!({
                            "identifier": id.to_string(),
                            "frames": lengths.len(),
                            "bytes": lengths,
                        })
                    })
                    .collect();
                object.insert("answers".into(), json!(answers));
                if frames.iter().any(|frame| !frame.data.is_empty()) && privacy.may_print_raw() {
                    let data: Vec<Json> = frames
                        .iter()
                        .map(|frame| {
                            json!({
                                "identifier": frame.id.to_string(),
                                "data": crate::device::hex(&frame.data),
                            })
                        })
                        .collect();
                    object.insert("frame_data".into(), json!(data));
                }
                object.insert(
                    "answered_in_form".into(),
                    json!(matches!(form, Form::Shown)),
                );
                object.insert("form".into(), json!(self.form_words(form)));
                match content {
                    Content::NotUsed { negative: None } => {}
                    Content::NotUsed {
                        negative: Some(code),
                    } => {
                        let service = self.framing.read_service(self.read.of_framing());
                        object.insert(
                            "negative_answer".into(),
                            json!({
                                "service": format!("{service:02X}"),
                                "code": format!("{code:02X}"),
                            }),
                        );
                    }
                    Content::NotJoined(error) => {
                        object.insert(
                            "message".into(),
                            json!({ "joined": false, "not_joined": not_joined_reason(error) }),
                        );
                    }
                    Content::Joined { message, decoded } => {
                        let mut joined = Map::new();
                        joined.insert("joined".into(), json!(true));
                        joined.insert("bytes".into(), json!(message.data().len()));
                        if privacy.shows_identifiers() {
                            joined.insert("data".into(), json!(crate::device::hex(message.data())));
                        }
                        object.insert("message".into(), Json::Object(joined));
                        match decoded {
                            Ok(decoded) => {
                                object.insert("decoded".into(), decoded.json(privacy));
                            }
                            Err(why) => {
                                object.insert("not_decoded".into(), json!(why));
                            }
                        }
                    }
                }
            }
        }
        Json::Object(object)
    }
}

impl RawReport {
    /// How many reads were not read whole (answered in the framing's form, joined
    /// into one message and decoded), and how many there were.
    pub(crate) fn failures(&self) -> (usize, usize) {
        let failed = self
            .exchanges
            .iter()
            .filter(|exchange| !exchange.read_whole())
            .count();
        (failed, self.exchanges.len())
    }

    /// What went wrong in the session, in the order it happened: an exchange that
    /// failed and a leave that was not confirmed, both if both did, or else a read
    /// that was not answered by the addressed unit in the framing's form.
    fn failures_of_the_session(&self, privacy: &Privacy) -> Vec<Failure> {
        let mut failures = Vec::new();
        let failed = self
            .exchanges
            .iter()
            .find_map(|exchange| match &exchange.outcome {
                Outcome::Failed(error) => Some((exchange, error)),
                _ => None,
            });
        match failed {
            Some((exchange, obdkit_stn::Error::RequestRefused(why))) => {
                failures.push(Failure::new(
                    Kind::Driver,
                    format!(
                        "refused: the driver did not send the raw read of {}: {why}. The \
                         session sent nothing after it.",
                        exchange.read.name()
                    ),
                ));
            }
            Some((exchange, error)) => {
                let failure = Failure::driver(error, privacy);
                failures.push(Failure::new(
                    failure.kind,
                    format!(
                        "the raw read of {} failed. The frame may have been sent. The \
                         session sent nothing after it.\n{}",
                        exchange.read.name(),
                        failure.message
                    ),
                ));
            }
            None => {}
        }
        // Said whatever else went wrong: an adapter that did not confirm the leave may
        // still be a node on the bus.
        if let Err(error) = &self.closed {
            let failure = Failure::driver(error, privacy);
            failures.push(Failure::new(
                failure.kind,
                format!(
                    "leaving the raw session was not confirmed, so the adapter is not as \
                     the driver believes. On a vehicle: pull the adapter out of the \
                     diagnostic connector.\n{}",
                    failure.message
                ),
            ));
        }
        if !failures.is_empty() {
            return failures;
        }
        let unshown = self.exchanges.iter().find(|exchange| {
            matches!(exchange.outcome, Outcome::Answered { .. }) && !exchange.in_form()
        });
        if let Some(exchange) = unshown {
            let why = match &exchange.outcome {
                Outcome::Answered {
                    form: Form::Empty, ..
                } => {
                    "no frame was heard in the response window, which does not show that \
                     the unit was asked"
                }
                _ => "the answer is not the addressed unit's in the framing's form",
            };
            failures.push(Failure::new(
                Kind::NotShown,
                format!(
                    "the raw read of {} did not show that the frame went out as written: \
                     {why}. Do not send a second read to find out.",
                    exchange.read.name()
                ),
            ));
        }
        failures
    }

    /// What the answers hold that could not be used, one failure for each read: an
    /// answer in the framing's form that is not one whole message, or that is not laid
    /// out as the public description has it. Neither stops the procedure: the form
    /// has shown that the frame went out as written.
    fn findings_about_the_answers(&self) -> Vec<Failure> {
        self.exchanges
            .iter()
            .filter_map(|exchange| match &exchange.outcome {
                Outcome::Answered {
                    form: Form::Shown,
                    content: Content::NotJoined(error),
                    ..
                } => Some(format!(
                    "the answer to the raw read of {} was not put together: {}. No part \
                     of it is used, and the session sent nothing after it.",
                    exchange.read.name(),
                    not_joined_reason(error)
                )),
                Outcome::Answered {
                    form: Form::Shown,
                    content:
                        Content::Joined {
                            decoded: Err(why), ..
                        },
                    ..
                } => Some(format!(
                    "the answer to the raw read of {} is one whole message and was not \
                     decoded: {why}.",
                    exchange.read.name()
                )),
                Outcome::Answered {
                    form: Form::Shown,
                    content:
                        Content::Joined {
                            decoded: Ok(decoded),
                            ..
                        },
                    ..
                } => decoded.refused_by_the_file().map(|why| {
                    format!(
                        "the answer to the raw read of {} was decoded by its layout and \
                         not by the meanings file: {why}.",
                        exchange.read.name()
                    )
                }),
                _ => None,
            })
            .map(|message| Failure::new(Kind::Answer, message))
            .collect()
    }

    fn identified_text(&self, privacy: &Privacy) -> String {
        match &self.identified {
            Identified::ByVin(vin) => format!(
                "Vehicle: its identification number over OBD service 09 is the one of \
                 the entry ({})",
                escaped(&privacy.vin(vin))
            ),
            Identified::NotIdentified => "Vehicle: NOT identified. No control unit offers \
                a vehicle identification number over OBD service 09, as the entry says"
                .into(),
        }
    }

    fn closed_text(&self, privacy: &Privacy) -> String {
        match &self.closed {
            Ok(()) => format!(
                "Session closed: the adapter is back on {}",
                protocol_name(self.protocol)
            ),
            Err(error) => format!(
                "Leaving the session was NOT confirmed: {}",
                escaped_lines(&Failure::driver(error, privacy).message).replace('\n', "\n  ")
            ),
        }
    }

    pub(crate) fn write_text(&self, out: &mut String, privacy: &Privacy) -> std::fmt::Result {
        writeln!(
            out,
            "Raw read under entry `{}` of {}",
            self.entry,
            escaped(&self.file)
        )?;
        if let Some(meanings) = &self.meanings {
            writeln!(
                out,
                "Meanings: {}, whose digest is the one the entry pins. What it gives is \
                 marked as from it, and is not from this tool",
                escaped(meanings)
            )?;
        }
        writeln!(out, "{}", self.identified_text(privacy))?;
        writeln!(
            out,
            "Raw session on {}, framing {}, for at most {} s",
            describe_raw_protocol(self.raw),
            framing_name(self.framing),
            self.limit.as_secs()
        )?;
        writeln!(out, "Bit rate check: the bus was heard")?;
        for exchange in &self.exchanges {
            exchange.write_text(out, self.framing.request_id(), privacy)?;
        }
        writeln!(out, "{}", self.closed_text(privacy))?;
        match &self.read_path {
            // Requests were sent, so the words of a listen do not fit.
            ReadPath::NotChecked => writeln!(
                out,
                "Read path check: not made (--prove-read-path makes it)"
            )?,
            other => writeln!(out, "{}", other.text())?,
        }
        if self.interrupted {
            writeln!(
                out,
                "Interrupted: the command sent nothing more once it was told to stop"
            )?;
        }
        Ok(())
    }

    pub(crate) fn json(&self, object: &mut Map<String, Json>, privacy: &Privacy) {
        object.insert("sanctions_file".into(), json!(self.file));
        object.insert("entry".into(), json!(self.entry));
        object.insert("meanings_file".into(), json!(self.meanings));
        object.insert(
            "vehicle".into(),
            match &self.identified {
                Identified::ByVin(vin) => {
                    json!({ "identified_by": "obd-vin", "vin": privacy.vin(vin) })
                }
                Identified::NotIdentified => json!({ "identified_by": null }),
            },
        );
        object.insert("raw_protocol".into(), json!(raw_protocol_name(self.raw)));
        object.insert("preset".into(), json!(self.raw.preset()));
        object.insert("framing".into(), json!(framing_name(self.framing)));
        object.insert("session_limit_s".into(), json!(self.limit.as_secs()));
        object.insert("bus_heard".into(), json!(true));
        let reads: Vec<Json> = self
            .exchanges
            .iter()
            .map(|exchange| exchange.json(self.framing.request_id(), privacy))
            .collect();
        object.insert("reads".into(), json!(reads));
        object.insert("read_path_check".into(), self.read_path.json());
        object.insert("interrupted".into(), json!(self.interrupted));
        object.insert(
            "session_closed".into(),
            match &self.closed {
                Ok(()) => json!({ "confirmed": true }),
                Err(error) => json!({
                    "confirmed": false,
                    "error": Failure::driver(error, privacy).message,
                }),
            },
        );
    }
}

/// Why the frames of an answer are not one whole message, in words. An answer whose
/// last frame was not heard gets the caveat about the response window.
fn not_joined_reason(error: &JoinError) -> String {
    let more = match error {
        JoinError::Incomplete { .. } => {
            ". No last frame was heard in the response window. The window may have cut \
             the answer off, the adapter may not have passed on every frame (neither is \
             confirmed: #116), or the unit ends its answers in another way than the \
             public descriptions say (#145)"
        }
        _ => "",
    };
    format!("the frames are not one whole message of the framing: {error}{more}")
}

/// The name a sanctions file and the reports give `framing`.
fn framing_name(framing: Framing) -> &'static str {
    match framing {
        Framing::VolvoP1 => P1_NAME,
        // The driver's list of framings can grow. This tool reads through the one above.
        _ => "unnamed",
    }
}
