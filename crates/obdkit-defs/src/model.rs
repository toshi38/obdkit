//! The definitions format: what is in a file and what makes it valid.

use crate::error::DefinitionError;
use crate::{address, hex, service, strict_json, text};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The value of the `format` field.
pub const FORMAT: &str = "obdkit-definitions";
/// The version of the format this crate reads and writes.
pub const VERSION: u64 = 1;

/// Longest bit field a value can occupy.
pub(crate) const MAX_BIT_LENGTH: u32 = 64;

/// One definitions file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definitions {
    /// Always [`FORMAT`].
    pub format: String,
    /// Always [`VERSION`].
    pub version: u64,
    /// What the file covers, for people.
    pub title: String,
    /// Where the entries came from, by the key their provenance refers to.
    pub sources: BTreeMap<String, Source>,
    #[serde(default)]
    pub control_units: Vec<ControlUnit>,
    #[serde(default)]
    pub values: Vec<ValueDefinition>,
    #[serde(default)]
    pub trouble_codes: Vec<TroubleCode>,
}

/// A place definitions were taken from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// What the source is called.
    pub name: String,
    /// A URL, or another reference that lets a reader find the source.
    pub reference: String,
    /// The licence the source is published under, as an SPDX identifier where one exists.
    pub licence: String,
    /// The day the material was taken from the source, `YYYY-MM-DD`.
    pub retrieved: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Where one entry came from and how far it has been checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// A key of the file's `sources`.
    pub source: String,
    pub verification: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// How far an entry has been checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verification {
    /// Taken from the source as it stands. Nobody working on this file has seen it hold.
    Unverified,
    /// Seen to hold on a real vehicle.
    ObservedOnVehicle,
}

/// The bus and protocol a control unit is reached over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusProtocol {
    /// ISO 15765-4 diagnostics on CAN with 11-bit identifiers and normal addressing.
    #[serde(rename = "iso15765-can-11bit")]
    Iso15765Can11Bit,
}

/// A control unit and how to address it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlUnit {
    /// The key values refer to.
    pub id: String,
    pub name: String,
    pub protocol: BusProtocol,
    /// Bits per second, when the source says. `null` when it does not.
    pub bit_rate: Option<u32>,
    /// The identifier requests are sent to: 700 to 7FF, and not the functional address 7DF.
    #[serde(with = "hex::can_id")]
    pub request_id: u16,
    /// The identifier the unit answers from. `null` when the source does not say, in which
    /// case the unit cannot be queried until it is known.
    #[serde(with = "hex::can_id_option")]
    pub response_id: Option<u16>,
    pub provenance: Provenance,
}

/// A read request: a read-only service and the identifier of what to read.
///
/// A `Request` can only be built for a service that values can be read with, so no value in
/// a loaded file names anything else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RequestText", into = "RequestText")]
pub struct Request {
    service: u8,
    identifier: Vec<u8>,
}

/// A request could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The service is not on the read-only list.
    NotReadOnly { service: u8 },
    /// The service is read-only, but values cannot be read with it.
    NotSupported { service: u8 },
    /// The identifier has the wrong number of bytes for the service.
    IdentifierLength { service: u8, expected: usize },
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequestError::NotReadOnly { service } => {
                write!(f, "service 0x{service:02X} is not on the read-only list")
            }
            RequestError::NotSupported { service } => {
                write!(f, "values cannot be read with service 0x{service:02X}")
            }
            RequestError::IdentifierLength { service, expected } => write!(
                f,
                "service 0x{service:02X} takes an identifier of {expected} byte(s)"
            ),
        }
    }
}

impl Request {
    /// Accepts a service that values can be read with and an identifier of the length that
    /// service takes.
    pub fn new(service: u8, identifier: &[u8]) -> Result<Self, RequestError> {
        if !service::is_read_only(service) {
            return Err(RequestError::NotReadOnly { service });
        }
        let Some(expected) = service::identifier_length(service) else {
            return Err(RequestError::NotSupported { service });
        };
        if identifier.len() != expected {
            return Err(RequestError::IdentifierLength { service, expected });
        }
        Ok(Self {
            service,
            identifier: identifier.to_vec(),
        })
    }

    pub fn service(&self) -> u8 {
        self.service
    }

    pub fn identifier(&self) -> &[u8] {
        &self.identifier
    }

    /// The request as it is sent: the service, then the identifier.
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.service];
        bytes.extend_from_slice(&self.identifier);
        bytes
    }
}

/// A request as written in a file: hexadecimal digits without a prefix.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestText {
    service: String,
    identifier: String,
}

impl TryFrom<RequestText> for Request {
    type Error = String;

    fn try_from(text: RequestText) -> Result<Self, String> {
        let service = hex::parse_fixed(&text.service, 2)
            .ok_or_else(|| format!("service `{}` is not two hexadecimal digits", text.service))?
            as u8;
        let identifier = hex::parse_bytes(&text.identifier).ok_or_else(|| {
            format!(
                "identifier `{}` is not whole bytes of hexadecimal digits",
                text.identifier
            )
        })?;
        Request::new(service, &identifier).map_err(|error| error.to_string())
    }
}

impl From<Request> for RequestText {
    fn from(request: Request) -> Self {
        RequestText {
            service: format!("{:02X}", request.service),
            identifier: hex::format_bytes(&request.identifier),
        }
    }
}

/// The model years an entry applies to.
///
/// A year is included when it is listed in `years`, or when it falls in the range. With
/// only `from` the range is that year and later, with only `to` that year and earlier.
/// With both and `from` no later than `to` it is the years between them, inclusive. With
/// both and `from` later than `to` it is everything outside the gap between them: `to` and
/// earlier, or `from` and later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelYears {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<u16>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub years: BTreeSet<u16>,
}

impl ModelYears {
    pub fn includes(&self, year: u16) -> bool {
        let in_range = match (self.from, self.to) {
            (Some(from), Some(to)) if from <= to => (from..=to).contains(&year),
            (Some(from), Some(to)) => year >= from || year <= to,
            (Some(from), None) => year >= from,
            (None, Some(to)) => year <= to,
            (None, None) => false,
        };
        in_range || self.years.contains(&year)
    }
}

/// The order of the bytes in a field that spans more than one byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ByteOrder {
    /// Most significant byte first.
    #[default]
    Big,
    /// Least significant byte first. The field must be made of whole bytes.
    Little,
}

fn is_big(order: &ByteOrder) -> bool {
    *order == ByteOrder::Big
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

/// Where a value sits in the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitField {
    /// Bits to skip, counted from the first data byte after the service and the repeated
    /// identifier. Bit 0 is the most significant bit of that byte.
    pub offset: u32,
    /// Number of bits, 1 to 64.
    pub length: u32,
    /// Whether the bits are a two's complement number.
    #[serde(default, skip_serializing_if = "is_false")]
    pub signed: bool,
    #[serde(default, skip_serializing_if = "is_big")]
    pub byte_order: ByteOrder,
}

fn one() -> f64 {
    1.0
}

fn is_one(number: &f64) -> bool {
    *number == 1.0
}

fn is_zero(number: &f64) -> bool {
    *number == 0.0
}

/// A label for one number of an enumeration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What the bits of a value mean.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Interpretation {
    /// A number: `raw * mul / div + add`, in `unit`.
    Scaled {
        #[serde(default = "one", skip_serializing_if = "is_one")]
        mul: f64,
        #[serde(default = "one", skip_serializing_if = "is_one")]
        div: f64,
        #[serde(default, skip_serializing_if = "is_zero")]
        add: f64,
        unit: String,
        /// Smallest value the definition expects. A smaller result is an error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        /// Largest value the definition expects. A larger result is an error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        /// A result at or below this means the control unit has no value to report.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_available_at_or_below: Option<f64>,
        /// A result at or above this means the control unit has no value to report.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_available_at_or_above: Option<f64>,
    },
    /// One of a fixed set of numbers, each with a label.
    Enumeration {
        /// The label for each number, keyed by the number in decimal.
        #[serde(with = "label_map")]
        labels: BTreeMap<u64, Label>,
    },
}

/// Labels keyed by a number written as plain decimal text, the only kind of key JSON has.
mod label_map {
    use super::Label;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub(super) fn serialize<S: Serializer>(
        labels: &BTreeMap<u64, Label>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        labels
            .iter()
            .map(|(raw, label)| (raw.to_string(), label))
            .collect::<BTreeMap<String, &Label>>()
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<u64, Label>, D::Error> {
        BTreeMap::<String, Label>::deserialize(deserializer)?
            .into_iter()
            .map(|(key, label)| {
                key.parse::<u64>()
                    .ok()
                    .filter(|raw| raw.to_string() == key)
                    .map(|raw| (raw, label))
                    .ok_or_else(|| {
                        serde::de::Error::custom(format!(
                            "enumeration key `{key}` is not a plain decimal number"
                        ))
                    })
            })
            .collect()
    }
}

/// A value that can be read from a control unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueDefinition {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The `id` of a control unit in the same file.
    pub control_unit: String,
    pub request: Request,
    /// The model years the definition applies to. Absent when the source does not limit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_years: Option<ModelYears>,
    pub bits: BitField,
    pub interpretation: Interpretation,
    pub provenance: Provenance,
}

/// The text for a trouble code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TroubleCode {
    /// The code in SAE J2012 form: `P`, `C`, `B` or `U`, a digit 0 to 3, three hexadecimal
    /// digits.
    pub code: String,
    pub text: String,
    /// The `id` of the control unit the text applies to, when it is specific to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_unit: Option<String>,
    pub provenance: Provenance,
}

impl Definitions {
    /// An empty file with the format fields filled in.
    pub fn new(title: &str) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            title: title.into(),
            sources: BTreeMap::new(),
            control_units: Vec::new(),
            values: Vec::new(),
            trouble_codes: Vec::new(),
        }
    }

    /// Reads and checks a definitions file.
    pub fn from_json(text: &str) -> Result<Self, DefinitionError> {
        strict_json::check_no_duplicate_keys(text).map_err(DefinitionError::Json)?;
        let json: serde_json::Value =
            serde_json::from_str(text).map_err(|error| DefinitionError::Json(error.to_string()))?;
        check_text(&json)?;
        check_shape(&json)?;
        check_before_typing(&json)?;
        let definitions: Definitions = serde_json::from_value(json)
            .map_err(|error| DefinitionError::Json(error.to_string()))?;
        definitions.validate()?;
        Ok(definitions)
    }

    /// Checks the definitions and writes them as JSON.
    pub fn to_json(&self) -> Result<String, DefinitionError> {
        self.validate()?;
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|error| DefinitionError::Json(error.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    pub fn control_unit(&self, id: &str) -> Option<&ControlUnit> {
        self.control_units.iter().find(|unit| unit.id == id)
    }

    pub fn value(&self, id: &str) -> Option<&ValueDefinition> {
        self.values.iter().find(|value| value.id == id)
    }

    /// The texts for `code`: one per control unit that defines it, and one that applies to
    /// any unit if the file has it.
    pub fn trouble_code(&self, code: &str) -> Vec<&TroubleCode> {
        self.trouble_codes
            .iter()
            .filter(|entry| entry.code == code)
            .collect()
    }

    /// Checks everything [`Definitions::from_json`] checks after parsing.
    pub fn validate(&self) -> Result<(), DefinitionError> {
        // Before anything else, so that no later error repeats a character refused here.
        let json =
            serde_json::to_value(self).map_err(|error| DefinitionError::Json(error.to_string()))?;
        check_text(&json)?;
        if self.format != FORMAT {
            return Err(DefinitionError::WrongFormat(self.format.clone()));
        }
        if self.version != VERSION {
            return Err(DefinitionError::UnsupportedVersion(self.version));
        }
        non_empty("the file", "title", &self.title)?;
        for (key, source) in &self.sources {
            validate_source(key, source)?;
        }

        let mut unit_ids = BTreeSet::new();
        // The first control unit to state each address, by what it answers from when that
        // is known and by what it is asked on when it is not.
        let mut answering: BTreeMap<u16, &str> = BTreeMap::new();
        let mut asked_without_answer: BTreeMap<u16, &str> = BTreeMap::new();
        for unit in &self.control_units {
            let entry = format!("control unit `{}`", unit.id);
            non_empty(&entry, "id", &unit.id)?;
            non_empty(&entry, "name", &unit.name)?;
            if !unit_ids.insert(unit.id.as_str()) {
                return Err(DefinitionError::Duplicate { entry });
            }
            if let Err(error) = address::check(unit.request_id, unit.response_id) {
                return Err(invalid(&entry, error.to_string()));
            }
            if unit.bit_rate == Some(0) {
                return Err(invalid(&entry, "the bit rate is zero".into()));
            }
            match unit.response_id {
                Some(response_id) => {
                    if let Some(other) = answering.insert(response_id, &unit.id) {
                        return Err(DefinitionError::SharedResponseId {
                            entry,
                            other: format!("control unit `{other}`"),
                            response_id,
                        });
                    }
                }
                None => {
                    if let Some(other) = asked_without_answer.insert(unit.request_id, &unit.id) {
                        return Err(invalid(
                            &entry,
                            format!(
                                "it has the request identifier {:03X} and no response \
                                 identifier, as control unit `{other}` does",
                                unit.request_id
                            ),
                        ));
                    }
                }
            }
            self.validate_provenance(&entry, &unit.provenance)?;
        }

        let mut value_ids = BTreeSet::new();
        for value in &self.values {
            let entry = format!("value `{}`", value.id);
            non_empty(&entry, "id", &value.id)?;
            non_empty(&entry, "name", &value.name)?;
            if !value_ids.insert(value.id.as_str()) {
                return Err(DefinitionError::Duplicate { entry });
            }
            if !unit_ids.contains(value.control_unit.as_str()) {
                return Err(invalid(
                    &entry,
                    format!("there is no control unit `{}`", value.control_unit),
                ));
            }
            if let Some(years) = &value.model_years {
                if years.from.is_none() && years.to.is_none() && years.years.is_empty() {
                    return Err(invalid(&entry, "model_years includes no year".into()));
                }
            }
            validate_bits(&entry, &value.bits)?;
            validate_interpretation(&entry, value)?;
            self.validate_provenance(&entry, &value.provenance)?;
        }

        let mut codes = BTreeSet::new();
        for code in &self.trouble_codes {
            let entry = match &code.control_unit {
                Some(unit) => format!("trouble code `{}` of control unit `{unit}`", code.code),
                None => format!("trouble code `{}`", code.code),
            };
            if !is_trouble_code(&code.code) {
                return Err(invalid(
                    &entry,
                    "the code is not in the form P0123 (P, C, B or U, a digit 0 to 3, three \
                     hexadecimal digits in capitals)"
                        .into(),
                ));
            }
            non_empty(&entry, "text", &code.text)?;
            if let Some(unit) = &code.control_unit {
                if !unit_ids.contains(unit.as_str()) {
                    return Err(invalid(
                        &entry,
                        format!("there is no control unit `{unit}`"),
                    ));
                }
            }
            if !codes.insert((code.code.as_str(), code.control_unit.as_deref())) {
                return Err(DefinitionError::Duplicate { entry });
            }
            self.validate_provenance(&entry, &code.provenance)?;
        }
        Ok(())
    }

    fn validate_provenance(
        &self,
        entry: &str,
        provenance: &Provenance,
    ) -> Result<(), DefinitionError> {
        if !self.sources.contains_key(&provenance.source) {
            return Err(DefinitionError::UnknownSource {
                entry: entry.into(),
                source: provenance.source.clone(),
            });
        }
        Ok(())
    }
}

/// The lists of entries in a file: the field, what one entry is called, and the field of
/// an entry that identifies it.
const ENTRY_LISTS: [(&str, &str, &str); 3] = [
    ("control_units", "control unit", "id"),
    ("values", "value", "id"),
    ("trouble_codes", "trouble code", "code"),
];

/// What to call the entry `item`, the `index`th of its list: by its identifier when it has
/// one that can be printed, and by its position when it does not.
fn entry_name(kind: &str, key: &str, item: &serde_json::Value, index: usize) -> String {
    match item.get(key).and_then(|id| id.as_str()) {
        Some(id) if text::refused_in_identifier(id).is_none() => format!("{kind} `{id}`"),
        _ => format!("{kind} number {}", index + 1),
    }
}

/// Whether the string at `path` is text for people: a title, a name, a description, a
/// unit, a label, a note, the text of a trouble code, and what a source says of itself.
/// Every other string is an identifier, refers to one, or is read as something else.
fn is_free_text(path: &[String]) -> bool {
    matches!(
        path.last().map(String::as_str),
        Some(
            "title"
                | "name"
                | "reference"
                | "licence"
                | "note"
                | "description"
                | "unit"
                | "label"
                | "text"
        )
    )
}

/// Refuses a character that a file may not hold ([`text`]) in any string and any field
/// name, and names the entry and the field it is in.
///
/// It is made on the untyped JSON so that it covers every string there is, whatever the
/// rest of the file turns out to be, and it runs before every other check so that no other
/// error can repeat the character.
fn check_text(json: &serde_json::Value) -> Result<(), DefinitionError> {
    let refused = |entry: &str, field: String, character: char| {
        Err(DefinitionError::UnsafeCharacter {
            entry: entry.into(),
            field,
            character,
        })
    };
    let in_entry = |entry: &str, value: &serde_json::Value| match text::find(value, &is_free_text) {
        Some(found) => refused(entry, found.field, found.character),
        None => Ok(()),
    };
    let Some(file) = json.as_object() else {
        // Not a definitions file. Its strings are checked all the same, as identifiers.
        return match text::find(json, &|_| false) {
            Some(found) if found.field.is_empty() => {
                refused("the file", "<top level>".into(), found.character)
            }
            Some(found) => refused("the file", found.field, found.character),
            None => Ok(()),
        };
    };
    for (key, value) in file {
        if let Some(character) = text::refused_in_identifier(key) {
            return refused("the file", "<key>".into(), character);
        }
        let list = ENTRY_LISTS.iter().find(|(list, _, _)| list == key);
        match (list, value) {
            (Some((_, kind, id)), serde_json::Value::Array(items)) => {
                for (index, item) in items.iter().enumerate() {
                    in_entry(&entry_name(kind, id, item, index), item)?;
                }
            }
            (None, serde_json::Value::Object(sources)) if key == "sources" => {
                for (source, fields) in sources {
                    if let Some(character) = text::refused_in_identifier(source) {
                        return refused("a source", "<key>".into(), character);
                    }
                    in_entry(&format!("source `{source}`"), fields)?;
                }
            }
            _ => {
                let found = text::find_in_fields(file, |field| field == key, &is_free_text);
                if let Some(found) = found {
                    return refused("the file", found.field, found.character);
                }
            }
        }
    }
    Ok(())
}

/// Refuses a file whose top level is not an object, and a list wherever the format has an
/// object: a source, an entry, and the `provenance`, `request`, `model_years`, `bits`,
/// `interpretation`, `labels` and each label inside one. A list of the fields in order
/// would otherwise be read as the fields by name, past the checks that are made on the
/// untyped JSON and past the refusal of unknown fields.
fn check_shape(json: &serde_json::Value) -> Result<(), DefinitionError> {
    let Some(file) = json.as_object() else {
        return Err(DefinitionError::Json(
            "the top level is not an object".into(),
        ));
    };
    let not_a_list = |entry: &str, field: &str, value: Option<&serde_json::Value>| {
        if value.is_some_and(serde_json::Value::is_array) {
            return Err(invalid(
                entry,
                format!("`{field}` is a list, not an object with named fields"),
            ));
        }
        Ok(())
    };
    if let Some(sources) = file.get("sources").and_then(|sources| sources.as_object()) {
        for (key, source) in sources {
            not_a_list("the file", &format!("sources.{key}"), Some(source))?;
        }
    }
    for (list, kind, id) in ENTRY_LISTS {
        let Some(items) = file.get(list).and_then(|items| items.as_array()) else {
            continue;
        };
        for (index, item) in items.iter().enumerate() {
            not_a_list("the file", &format!("{list}.{}", index + 1), Some(item))?;
            let entry = entry_name(kind, id, item, index);
            for field in ["provenance", "request", "model_years", "bits"] {
                not_a_list(&entry, field, item.get(field))?;
            }
            let interpretation = item.get("interpretation");
            not_a_list(&entry, "interpretation", interpretation)?;
            let labels = interpretation.and_then(|interpretation| interpretation.get("labels"));
            not_a_list(&entry, "interpretation.labels", labels)?;
            for (raw, label) in labels
                .and_then(|labels| labels.as_object())
                .into_iter()
                .flatten()
            {
                not_a_list(&entry, &format!("interpretation.labels.{raw}"), Some(label))?;
            }
        }
    }
    Ok(())
}

/// Checks made on the untyped JSON, so that the two refusals that matter most are reported
/// as themselves and name the entry: an entry without provenance, and a value whose
/// service is not read-only.
fn check_before_typing(json: &serde_json::Value) -> Result<(), DefinitionError> {
    for (list, kind, key) in ENTRY_LISTS {
        let Some(entries) = json.get(list).and_then(|entries| entries.as_array()) else {
            continue;
        };
        for (index, item) in entries.iter().enumerate() {
            let entry = entry_name(kind, key, item, index);
            match item.get("provenance") {
                None | Some(serde_json::Value::Null) => {
                    return Err(DefinitionError::MissingProvenance { entry })
                }
                Some(_) => {}
            }
            let service = item
                .get("request")
                .and_then(|request| request.get("service"))
                .and_then(|service| service.as_str())
                .and_then(|service| hex::parse_fixed(service, 2));
            if let Some(service) = service {
                let service = service as u8;
                if !service::is_read_only(service) {
                    return Err(DefinitionError::ServiceNotReadOnly { entry, service });
                }
                if service::identifier_length(service).is_none() {
                    return Err(DefinitionError::ServiceNotSupported { entry, service });
                }
            }
        }
    }
    Ok(())
}

fn invalid(entry: &str, problem: String) -> DefinitionError {
    DefinitionError::Invalid {
        entry: entry.into(),
        problem,
    }
}

fn non_empty(entry: &str, field: &str, text: &str) -> Result<(), DefinitionError> {
    if text::is_blank(text) {
        return Err(invalid(entry, format!("`{field}` is empty")));
    }
    Ok(())
}

fn validate_source(key: &str, source: &Source) -> Result<(), DefinitionError> {
    let entry = format!("source `{key}`");
    non_empty(&entry, "key", key)?;
    non_empty(&entry, "name", &source.name)?;
    non_empty(&entry, "reference", &source.reference)?;
    non_empty(&entry, "licence", &source.licence)?;
    if !is_date(&source.retrieved) {
        return Err(invalid(
            &entry,
            format!(
                "`retrieved` is `{}`, expected a date as YYYY-MM-DD",
                source.retrieved
            ),
        ));
    }
    Ok(())
}

/// Whether `text` is a day of the calendar, written `YYYY-MM-DD`.
pub(crate) fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let digits = &text[range];
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day)) = (number(0..4), number(5..7), number(8..10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn is_trouble_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 5
        && matches!(bytes[0], b'P' | b'C' | b'B' | b'U')
        && matches!(bytes[1], b'0'..=b'3')
        && bytes[2..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b))
}

fn validate_bits(entry: &str, bits: &BitField) -> Result<(), DefinitionError> {
    if bits.length == 0 || bits.length > MAX_BIT_LENGTH {
        return Err(invalid(
            entry,
            format!(
                "a value is 1 to {MAX_BIT_LENGTH} bits long, not {}",
                bits.length
            ),
        ));
    }
    if bits.offset.checked_add(bits.length).is_none() {
        return Err(invalid(entry, "the bit offset is too large".into()));
    }
    if bits.byte_order == ByteOrder::Little && (bits.offset % 8 != 0 || bits.length % 8 != 0) {
        return Err(invalid(
            entry,
            "a little-endian value must start on a byte and be whole bytes long".into(),
        ));
    }
    Ok(())
}

fn validate_interpretation(entry: &str, value: &ValueDefinition) -> Result<(), DefinitionError> {
    match &value.interpretation {
        Interpretation::Scaled {
            mul,
            div,
            add,
            unit,
            min,
            max,
            not_available_at_or_below,
            not_available_at_or_above,
        } => {
            if *div == 0.0 {
                return Err(DefinitionError::DivisionByZero {
                    entry: entry.into(),
                });
            }
            let numbers = [Some(*mul), Some(*div), Some(*add), *min, *max]
                .into_iter()
                .chain([*not_available_at_or_below, *not_available_at_or_above]);
            if numbers.flatten().any(|number| !number.is_finite()) {
                return Err(invalid(entry, "a number is not finite".into()));
            }
            non_empty(entry, "unit", unit)?;
            if let (Some(min), Some(max)) = (min, max) {
                if min > max {
                    return Err(invalid(entry, format!("min {min} is above max {max}")));
                }
            }
        }
        Interpretation::Enumeration { labels } => {
            if labels.is_empty() {
                return Err(invalid(entry, "the enumeration has no labels".into()));
            }
            if value.bits.signed {
                return Err(invalid(entry, "an enumeration cannot be signed".into()));
            }
            for (raw, label) in labels {
                non_empty(entry, &format!("label for {raw}"), &label.label)?;
                if value.bits.length < 64 && *raw >> value.bits.length != 0 {
                    return Err(invalid(
                        entry,
                        format!("{raw} does not fit in {} bits", value.bits.length),
                    ));
                }
            }
        }
    }
    Ok(())
}
