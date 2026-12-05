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

## The three rules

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
misspelt field cannot be silently ignored.

### Top level

| Field | Meaning |
| ----- | ------- |
| `format` | Always `"obdkit-definitions"`. |
| `version` | Always `1`. |
| `title` | What the file covers, for people. |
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
| `retrieved` | The day the material was taken from it, `YYYY-MM-DD`. |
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
| `request_id` | The identifier requests are sent to, three hexadecimal digits. |
| `response_id` | The identifier the unit answers from, or `null` when the source does not say. It must be present. A unit with `null` cannot be queried until the identifier is known. |
| `provenance` | As above. |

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
| `offset` | Bits to skip, counted from the first data byte after the response service byte and the repeated identifier. Bit 0 is the most significant bit of that byte. |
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
- Commands for anything other than 11-bit CAN with normal addressing: four-digit `hdr`,
  `eax`, `pri`, `tst`, `baud`, `init`, or a `proto` other than `15765-4-11bit`.
- Read-only services that the schema defines no layout for.
- Signals whose unit is `ascii` or `hex` (not numbers), or is not in the schema's list.
- Enumerations that also carry scaling, a sign, a byte order or null bounds. The reference
  decoder ignores those on an enumeration, so what the author meant is unclear.
- `blsb` on a field that is not whole bytes.
- A model year filter whose `from` equals `to`, which the reference decoder reads as every
  year.
- A second signal with an identifier already imported.
- `synthetics`, which are computed from other signals.
- Any command, signal, format or filter with a field the importer does not know, and any
  entry that does not follow the schema.

An unknown field at the top level of the signalset refuses the whole import.

Ignored, because they do not change what a value means: `notice`, `signalGroups`, `freq`,
`tmo`, `fcm1`, `dbg`, `dbgfilter`, `path`, `hidden`, `suggestedMetric`, `omin`, `omax`,
`oval`, and `max` and `unit` on an enumeration.

## Licences

OBDb's vehicle repositories are licensed CC BY-SA 4.0 (checked for `Volkswagen-e-Golf`,
`Hyundai-IONIQ-5`, `Toyota-RAV4`, `SAEJ1979` and `.schemas` on 2026-12-05; check the `LICENSE` of the repository you fetch
from and pass `--licence` if it differs). obdkit is MIT. This is how the project keeps the
two apart, and it is not legal advice:

- No OBDb file is in the tracked tree, and none may be added. Fetch signalsets into
  `local/data/`, which git ignores. The convention is
  `local/data/obdb/<repository>/default.json`.
- A converted definitions file is adapted from OBDb data. Keep it under `local/data/` too.
  If you share one, share it under CC BY-SA 4.0, credit the OBDb and its contributors with
  a link to the database and the licence, and say that it was converted. The file's
  `sources` entry already records the name, reference, licence and retrieval date.
- The signalsets under `crates/obdkit-defs/tests/fixtures/` are written by hand for the
  tests. They use the schema's field names and contain no OBDb data.
- Definitions that describe your own vehicles, or that come from material that may not be
  redistributed, also belong in `local/data/`.

## Status

Nothing in this crate has been checked against a vehicle or a real control unit.

- The format, the checks on loading and the decoder have run against hand-written tests
  only.
- The importer has run against hand-written signalsets in the tests, and by hand against
  four real signalsets fetched on 2026-12-05 (Volkswagen e-Golf, Hyundai IONIQ 5, Toyota
  RAV4 and the SAE J1979 set): all four import into valid definitions files. For every
  imported signal the decoder's results on generated answers matched a second decoder
  written separately from the schema. OBDb's own reference decoder was read, not run.
- No imported value has been compared with what a vehicle reports. Whether OBDb's
  definitions are right for a given vehicle is exactly what `verification` records, and
  everything imported starts as `unverified`.
- Definitions are not yet connected to the driver: nothing builds a driver request from a
  value or feeds the driver's answers to `decode`.

## Tests

```sh
cargo test -p obdkit-defs
```

`tests/obdb_real.rs` imports every signalset it finds at
`local/data/obdb/<repository>/default.json` and checks the result. With none there it
passes without doing anything, which is what happens in CI.
