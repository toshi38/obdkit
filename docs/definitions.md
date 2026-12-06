# Vehicle definitions (`obdkit-defs`)

What a vehicle's control units are called, where they answer, which values can be read from
them, how to turn the answer bytes into a number, and what its trouble codes mean: all of
that is data, kept in definitions files, not code. Every entry in a file says where it came
from and whether anyone has seen it hold on a vehicle.

`crates/obdkit-defs` reads, checks and writes these files, decodes answers with them, and
converts OBDb signalsets into them. It handles data only. It sends nothing and does not
depend on the adapter driver.

## Quick start

```sh
# Check a definitions file.
cargo run --bin obdkit-defs -- check crates/obdkit-defs/tests/fixtures/example.json

# Convert an OBDb signalset that has been fetched into local/data/ (ignored by git).
cargo run --bin obdkit-defs -- import-obdb local/data/obdb/Volkswagen-e-Golf/default.json \
    --name "OBDb Volkswagen-e-Golf" \
    --reference "https://github.com/OBDb/Volkswagen-e-Golf/blob/main/signalsets/v3/default.json" \
    --retrieved 2026-12-05 \
    --out local/data/volkswagen-e-golf.obdkit.json
```

`import-obdb` does not replace an existing file unless `--force` is given, never writes over
the signalset it is reading, and warns when the output is inside a git work tree at a path
git does not ignore.

```rust
use obdkit_defs::{Decoded, Definitions};

let definitions = Definitions::from_json(&std::fs::read_to_string(path)?)?;
let voltage = definitions.value("PACK_VOLTAGE").unwrap();
let request = voltage.request.bytes();            // 22 1E 3B
let unit = definitions.control_unit(&voltage.control_unit).unwrap();
// ... send `request` to `unit` with the driver, get `answer` back ...
match voltage.decode(&answer)? {
    Decoded::Number(volts) => println!("{volts}"),
    Decoded::NotAvailable => println!("no value"),
    Decoded::Label { label, .. } => println!("{label}"),
}
```

## The four rules

- **Read-only.** A value can only name a service on the read-only list, the same list the
  driver enforces (`crates/obdkit-stn/src/request.rs`; a test compares the two). A file
  that names any other service is refused when it is loaded, with an error that names the
  entry and the service. Of the read-only services, values can be read with 01, 09, 1A, 21
  and 22, whose answers repeat the requested identifier and then carry data. The others
  answer in other shapes and are refused with a different error.
- **Provenance.** Every control unit, value and trouble code has a `provenance`. A file
  with an entry that lacks one is refused, as is one whose provenance names a source the
  file does not describe, or whose source lacks a name, a reference, a licence or a
  retrieval date.
- **Addresses the driver accepts.** A control unit's identifiers are 11-bit, in 700 to 7FF,
  different from each other, and never 7DF, which is the functional address and not one
  control unit. The identifiers of the legislated OBD control units keep their role and
  their pair: 7E0 to 7E7 are request identifiers, each answered on the identifier 8 above
  it and no other, and 7E8 to 7EF are the response identifiers of those pairs and never a
  request identifier. A control unit without a response identifier cannot have a request
  identifier from 7E8 to 7EF either. This is the rule the driver applies to a single
  control unit with 11-bit identifiers (`CanTarget::physical`), and a test compares the
  two over every pair of identifiers. The driver also takes 29-bit identifiers.
  Definitions do not: a definitions file is 11-bit only.
- **No guessing when decoding.** An answer that is too short, an answer to a different
  request, a negative response, a bit field that cannot exist, a zero divisor, a result
  outside the stated range, and an enumeration number without a label are each a distinct
  error. Decoding does not panic on any input.

## The file format

A definitions file is JSON, in UTF-8. `crates/obdkit-defs/tests/fixtures/example.json` is a
complete example.

Why JSON: the open data this project starts from is JSON, so conversion loses nothing, and
`serde_json` is the only parser the crate needs. YAML was ruled out because it retypes
plain text: an identifier written `1E3` becomes the number 1000, and `22` becomes an
integer. TOML is pleasant to edit by hand but is another dependency, and long lists of
values in it are no easier to read. JSON has no comments, so every provenance and every
source has an optional `note`.

Identifiers are written as hexadecimal text without a prefix, the way diagnostic documents
write them: `"7E5"`, `"22"`, `"1E3B"`. Unknown fields are refused everywhere, so a
misspelt field cannot be silently ignored. The top level is an object, and so is every
source, every entry and every part of one that has named fields: a list of the fields in
order is refused, not read as the fields by name. A key that appears twice in one object is refused
too, wherever it is, so a second `mul` cannot quietly replace the first. Numbers load as
the nearest 64-bit floating point value.

### Text

Text from a definitions file ends up on a terminal and in reports, so some characters are
refused. A file that holds one is refused when it is loaded and when it is written, with an
error that names the entry, the field and the character. Nothing is cleaned out or escaped.

```text
value `PACK_VOLTAGE`: `name` holds the character U+000A, which is not allowed there
```

Refused in every string and every field name:

- Control characters (Unicode category Cc): U+0000 to U+001F, U+007F, and U+0080 to
  U+009F. Tab, line feed and carriage return are among them, and they are refused in
  descriptions and notes as they are in names. A line break can print a line of its own,
  and an escape character can drive a terminal.
- The line separator U+2028 and the paragraph separator U+2029, which break a line too.
- Characters that mark or change the direction of text: U+061C, U+200E, U+200F, U+202A to
  U+202E and U+2066 to U+2069. They can make a line show something other than what the
  file says.
- The deprecated format characters U+206A to U+206F, which change how the text after them
  is shaped.

Free text is the `title`, a `name`, a `description`, a `unit`, a `label`, a `note`, the
`text` of a trouble code, and the `reference` and `licence` of a source. Everything else
in it is allowed: letters of any script, accents, symbols such as `°` and `µ`, the no-break
space, emoji, and the format characters not listed above, such as the joiners some scripts
are written with (U+200C, U+200D) and the soft hyphen.

Every other string is an identifier, refers to one, or is read as something else: an
`id`, a `control_unit`, a `code`, a provenance `source`, a key of `sources`, `retrieved`,
the hexadecimal identifiers, and every field name. Those are held to more, because two
identifiers that differ by a character nobody can see print the same. Refused in them as
well:

- Every format character (Unicode category Cf, as of Unicode 16): U+00AD, U+0600 to
  U+0605, U+061C, U+06DD, U+070F, U+0890, U+0891, U+08E2, U+180E, U+200B to U+200F, U+202A
  to U+202E, U+2060 to U+2064, U+2066 to U+206F, U+FEFF, U+FFF9 to U+FFFB, U+110BD,
  U+110CD, U+13430 to U+1343F, U+1BCA0 to U+1BCA3, U+1D173 to U+1D17A, U+E0001 and U+E0020
  to U+E007F.
- Every noncharacter: U+FDD0 to U+FDEF and the last two code points of each plane (U+FFFE,
  U+FFFF, U+1FFFE and so on).

Text that must not be empty (a title, a name, a unit, a label, the text of a trouble code,
what a source says of itself) is empty when it holds only white space and format
characters.

The check runs before every other check, so no other error repeats such a character. An
entry whose own identifier holds one is named by its position (`value number 3`), and a
field name that holds one is written `<key>`.

### Top level

| Field | Meaning |
| ----- | ------- |
| `format` | Always `"obdkit-definitions"`. |
| `version` | Always `1`. |
| `title` | What the file covers, for people. Not empty. |
| `sources` | Where entries came from, by key. See below. |
| `control_units` | List of control units. May be omitted when empty. |
| `values` | List of readable values. May be omitted when empty. |
| `trouble_codes` | List of trouble code texts. May be omitted when empty. |

### Sources and provenance

A source is described once and referred to by key:

| Field | Meaning |
| ----- | ------- |
| `name` | What the source is called. |
| `reference` | A URL, or another reference that lets a reader find it. |
| `licence` | The licence it is published under, as an SPDX identifier where one exists. |
| `retrieved` | The day the material was taken from it, `YYYY-MM-DD`. It must be a day that exists. |
| `note` | Optional. |

Every entry carries a `provenance`:

| Field | Meaning |
| ----- | ------- |
| `source` | A key of `sources`. |
| `verification` | `"unverified"`: taken from the source as it stands. `"observed-on-vehicle"`: seen to hold on a real vehicle. |
| `note` | Optional: what was observed, or what is doubtful. |

The source is shared so that its licence and date are stated once. The verification state
is per entry, because values are confirmed one at a time.

### Control units

| Field | Meaning |
| ----- | ------- |
| `id` | The key values refer to. Unique in the file. |
| `name` | A name for people. |
| `protocol` | `"iso15765-can-11bit"`: ISO 15765-4 on CAN with 11-bit identifiers and normal addressing. The only one so far. |
| `bit_rate` | Bits per second, or `null` or absent when the source does not say. |
| `request_id` | The identifier requests are sent to, three hexadecimal digits, 700 to 7FF and not 7DF or 7E8 to 7EF. |
| `response_id` | The identifier the unit answers from: 700 to 7FF, not 7DF or 7E0 to 7E7, and different from `request_id`. If either identifier is in 7E0 to 7EF the two are a pair 8 apart, such as 7E0 and 7E8. `null` when the source does not say. It must be present. A unit with `null` cannot be queried until the identifier is known. |
| `provenance` | As above. |

No two control units answer from the same identifier. A file in which two entries have
the same `response_id` is refused, whether their request identifiers differ or not, with
an error that names both. When both are asked the same request, an answer from that
identifier, a late one included, could be either unit's and would be decoded for the wrong
one. Two entries with the same `request_id` and a `null` `response_id` are refused as
well: nothing tells them apart. Entries that differ in what they answer from are accepted,
including one request identifier stated once with its answering identifier and once with
`null`, which is what an imported signalset can hold.

### Values

| Field | Meaning |
| ----- | ------- |
| `id` | Unique in the file. |
| `name` | A name for people. |
| `description` | Optional. |
| `control_unit` | The `id` of a control unit in the file. |
| `request` | `service` (two hexadecimal digits) and `identifier` (one byte for services 01, 09, 1A and 21, two bytes for 22). |
| `model_years` | Optional. The model years the value applies to: `from`, `to`, `years`. |
| `bits` | Where the value sits in the answer. See below. |
| `interpretation` | What the bits mean. See below. |
| `provenance` | As above. |

`model_years` includes a year that is listed in `years` or falls in the range. With only
`from` the range is that year and later, with only `to` that year and earlier. With both,
and `from` no later than `to`, it is the years between them, inclusive. With both, and
`from` later than `to`, it is everything outside the gap: `to` and earlier, or `from` and
later.

`bits`:

| Field | Meaning |
| ----- | ------- |
| `offset` | Bits to skip, counted from the first data byte after the response service byte and the repeated identifier. Bit 0 is the most significant bit of that byte. For service 09 that first byte is the count of data items, so the count is bits 0 to 7 and the first item starts at bit 8. |
| `length` | Number of bits, 1 to 64. |
| `signed` | Whether the bits are a two's complement number. Default `false`. |
| `byte_order` | `"big"` (default) or `"little"`. A little-endian field must start on a byte and be whole bytes long. |

`interpretation` with `"kind": "scaled"` is a number, `raw * mul / div + add`:

| Field | Meaning |
| ----- | ------- |
| `mul`, `div`, `add` | Defaults 1, 1 and 0. `div` must not be zero. |
| `unit` | The unit, as text. |
| `min`, `max` | Optional. A result outside them is an error that carries the result. |
| `not_available_at_or_below`, `not_available_at_or_above` | Optional. A result at or beyond one of them means the control unit has no value to report. The test is made on the result held to `min` and `max`, so a marker beyond the range still counts. |

Numbers are 64-bit floating point, so a raw value wider than 53 bits is rounded.

`interpretation` with `"kind": "enumeration"` is one of a fixed set of numbers. `labels`
maps each number, written in decimal, to a `label` and an optional `description`. An
enumeration cannot be signed, and a number without a label is an error.

### Trouble codes

| Field | Meaning |
| ----- | ------- |
| `code` | SAE J2012 form: `P`, `C`, `B` or `U`, a digit 0 to 3, three hexadecimal digits in capitals. |
| `text` | What the code means. |
| `control_unit` | Optional: the control unit the text is specific to. A code may have one text per control unit and one general text. |
| `provenance` | As above. |

## Importing OBDb signalsets

[OBDb](https://github.com/OBDb) publishes signalsets, one repository per vehicle model, at
`signalsets/v3/default.json`. `obdkit_defs::obdb::import` and `obdkit-defs import-obdb`
convert one into a definitions file. Every imported entry names the signalset as its source
and is marked `unverified`. The name, reference and retrieval date are supplied by whoever
runs the import, because the importer cannot know them.

The importer follows the OBDb signalset schema (`signals.json` in OBDb's `.schemas`
repository) and the reference decoder published beside it, as they stood on 2026-12-05.

What the schema's fields become:

| OBDb | obdkit |
| ---- | ------ |
| `hdr`, `rax` | A control unit's `request_id` and `response_id`. Without `rax` the answering identifier is `null`, never derived. |
| `ecu` | Control unit names, where an entry matches the address. |
| `cmd` | The request. The schema defines services 01, 21 and 22. |
| `filter` | `model_years`. |
| `bix`, `len` | `bits.offset` and `bits.length`. Both formats count from the first byte after the repeated identifier, most significant bit first. |
| `sign` | `bits.signed`. |
| `blsb` | `bits.byte_order` `"little"`, for fields longer than a byte. The reference decoder ignores it on shorter fields, and so does the importer. |
| `mul`, `div`, `add`, `unit` | The same. |
| `min`, `max` | `min` and `max`, when `max` is above `min`. As in OBDb, a missing `min` is 0, and when `max` is not above `min` there is no range. |
| `nullmin`, `nullmax` | `not_available_at_or_below` and `not_available_at_or_above`. |
| `map` | An enumeration. |

One deliberate difference: where OBDb's decoder clamps a result to `min` and `max`, obdkit
returns an error that carries the unclamped result. A clamped number looks like a reading
and is not one. Many signalsets state a `max` that is a rough guess, so expect this error
to point at definitions that need a wider range as well as at bad data.

Left out, and listed in the import report with the reason:

- Commands whose service is not read-only, and commands that ask for a diagnostic session
  (`din`, `dout`, or a signalset-wide `diagnosticLevel`), because entering a session takes
  a service that is not read-only. `ImportReport::write_capable` lists these.
  A command is reported this way whatever else is wrong with it: every key of `cmd` is
  looked at before any other check.
- Commands for anything other than 11-bit CAN with normal addressing: four-digit `hdr`,
  `eax`, `pri`, `tst`, `baud`, `init`, or a `proto` other than `15765-4-11bit`.
- Commands whose `hdr` or `rax` is not an identifier a control unit can have here: outside
  700 to 7FF, the functional address 7DF, the same for both, or an OBD identifier (7E0 to
  7EF) outside its role and pair, such as `hdr` 7E8 or `hdr` 7E0 with `rax` 7E9.
- Read-only services that the schema defines no layout for.
- Signals whose unit is `ascii` or `hex` (not numbers), or is not in the schema's list.
- Enumerations that also carry scaling, a sign, a byte order or null bounds. The reference
  decoder ignores those on an enumeration, so what the author meant is unclear.
- `blsb` on a field that is not whole bytes.
- A model year filter whose `from` equals `to`, which the reference decoder reads as every
  year.
- A second signal with an identifier already imported. Values are keyed by signal
  identifier alone, so when two commands define a signal with the same identifier (usually
  the same reading at different addresses or for different model years) the first in the
  file is imported and each later one is reported. OBDb's reference decoder keeps them
  apart by command, and where two commands compete it prefers the later one, so check the
  report before relying on such a value.
- A command whose `rax` is the answering identifier of a control unit that an earlier
  command brought in under another `hdr`. A definitions file with both is refused, so the
  first is kept and each later command is reported.
- A command or a signal with a character that a definitions file may not hold (see
  "Text"), in any string or field name. A signal's `name` and `description` and the labels
  of a `map` are free text, and everything else is held to the rule for identifiers. The
  report gives the field. A signal is left out on its own, without the other signals of its command, and a character in the rest of
  a command leaves the command out. Nothing is cleaned: a description with a line break is
  a reason to leave the signal out. A command or signal whose own identifier holds such a
  character is named by its position in the report, so the report never repeats one.
  A command that would write is still reported as that.
- `synthetics`, which are computed from other signals.
- Any command, signal, format or filter with a field the importer does not know, and any
  entry that does not follow the schema.

An unknown field at the top level of the signalset refuses the whole import. So does a
refused character in a top-level field name, in any entry of the `ecu` list (its `type` is
free text), or in the name, reference, licence or date given for the origin. That includes
an `ecu` entry the importer would pass over (#108).

Ignored, because they do not change what a value means: `notice`, `signalGroups`, `freq`,
`tmo`, `fcm1`, `dbg`, `dbgfilter`, `path`, `hidden`, `suggestedMetric`, `omin`, `omax`,
`oval`, and `min`, `max` and `unit` on an enumeration. `notice` and `signalGroups` are not
read at all, so their text is not checked.

Entries of the `ecu` list that carry a `filter` or an `eax`, or whose identifiers are not
11-bit, are passed over: they name nothing the importer brings in. A control unit that no
remaining entry names is called by its request identifier.

A signalset with a key that appears twice in one object is refused, as a definitions file
is.

## Licences

OBDb's vehicle repositories are licensed CC BY-SA 4.0 (checked for `Volkswagen-e-Golf`,
`Hyundai-IONIQ-5`, `Toyota-RAV4`, `SAEJ1979` and `.schemas` on 2026-12-05; check the
`LICENSE` of the repository you fetch from and pass `--licence` if it differs). obdkit is
MIT. This is how the project keeps the two apart, and it is not legal advice:

- No OBDb data file is in the tracked tree, and none may be added. Fetch signalsets into
  `local/data/`, which git ignores. The convention is
  `local/data/obdb/<repository>/default.json`.
- What the tracked tree does contain from OBDb is the vocabulary of its schema: the field
  names of a signalset and the list of unit names, in `crates/obdkit-defs/src/obdb.rs`.
  They are the identifiers a program needs in order to read the format. No signal
  definition, address or scaling from any OBDb repository is tracked.
- A converted definitions file is adapted from OBDb data. Keep it under `local/data/` too.
  If you share one, share it under CC BY-SA 4.0, credit the OBDb and its contributors with
  a link to the database and the licence, and say that it was converted. The file's
  `sources` entry already records the name, reference, licence and retrieval date.
  `import-obdb` warns when it writes inside a git work tree at a path git does not ignore.
- The signalsets under `crates/obdkit-defs/tests/` are written by hand for the tests. They
  use the schema's field names and contain no OBDb data.
- Definitions that describe your own vehicles, or that come from material that may not be
  redistributed, also belong in `local/data/`.

## Status

Nothing in this crate has been checked against a vehicle or a real control unit.

- The format, the checks on loading, the decoder and the importer have run against the
  tests in the repository only. Those tests use files and signalsets written by hand.
- `tests/differential.rs` compares the decoder with a second decoder in the test tree,
  built differently and working straight from the OBDb format fields, over a grid of
  hand-written signal formats and generated answers. It shows the two agree with each
  other and with the reading of the OBDb schema they share. It does not run OBDb's own
  decoder.
- Real OBDb signalsets are not part of the test suite. `tests/obdb_real.rs` imports and
  checks whatever signalsets it is pointed at, and does nothing otherwise. How many
  signals of real signalsets hold a line break or another refused character, and so are
  left out, has not been measured, nor whether any real signalset is refused whole for one
  in its `ecu` list (#108).
- Whether a real vehicle has two control units that answer from one identifier is not
  known. A gateway answering for several units could look like this. So could two units on
  different buses of one vehicle: a control unit entry cannot name the bus it is on, so
  the format cannot tell them apart. Such a file is refused (#106).
- A control unit that answers from the identifier another unit is asked on is accepted, in
  a file and by the importer (#107).
- No imported value has been compared with what a vehicle reports. Whether OBDb's
  definitions are right for a given vehicle is exactly what `verification` records, and
  everything imported starts as `unverified`.
- This crate does not send anything. `obdkit-cli` builds driver requests from values and
  decodes the answers (`docs/cli.md`, "Values from a definitions file"); that has run
  against a scripted adapter only. The importer drops `freq`, `tmo` and `fcm1`, which say
  how often to ask, how long to wait and whether a long answer needs flow control.

## Tests

```sh
cargo test -p obdkit-defs
```

To run the importer over real signalsets fetched into `local/data/obdb/`:

```sh
OBDKIT_OBDB_SIGNALSETS=local/data/obdb cargo test -p obdkit-defs --test obdb_real -- --nocapture
```

Without the variable that test does nothing, which is what happens in CI.
