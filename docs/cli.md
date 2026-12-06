# The command-line tool (`obdkit`)

`obdkit` reads from a vehicle through an OBDLink adapter: OBD-II data and trouble codes,
UDS records and trouble codes from one control unit, and the values a definitions file
describes. It only reads. It has no command that clears codes, changes a session or writes
anything, and it is built on layers that cannot send such a request
(`docs/driver.md`, `docs/diagnostics.md`).

**Do not connect it to a vehicle yet.** Every request the tool sends goes through the
driver, and the driver must not be connected to a vehicle until a bench bus has shown
what a request of one frame looks like on the wire (`docs/driver.md`, "Status", and #99).
Until then the tool is for an adapter with no bus, or a bench bus with nothing on it that
matters. See "Status" below.

```sh
cargo run --bin obdkit -- adapter
cargo run --bin obdkit -- obd-pids --protocol hs-can-500
```

## Commands

| Command | What it reads | Requests |
| ------- | ------------- | -------- |
| `adapter` | The adapter's hardware, firmware, serial number, supply voltage and selected protocol | None to a vehicle |
| `obd-pids` | The PIDs each control unit supports | OBD 01, PIDs 00, 20, 40 and so on, as far as a control unit announces them |
| `obd-data PID...` | Current data, one PID after the other | OBD 01 |
| `obd-codes [KIND...]` | Trouble codes: `stored`, `pending`, `permanent`. All three when none is named | OBD 03, 07, 0A |
| `obd-info` | The supported information types, then VIN, calibration identifications, calibration verification numbers and ECU names where a control unit lists them | OBD 09: 00 (and 20, 40 and so on as far as announced), then those of 02, 04, 06, 0A that a control unit lists |
| `uds-data DID...` | Data records from one control unit, one identifier per request | UDS 22 |
| `uds-dtcs` | Trouble codes with their status from one control unit | UDS 19, sub-function 02 |
| `values FILE [ID...]` | Values described by a definitions file (`docs/definitions.md`) | The request of each definition: service 01, 09, 1A, 21 or 22 |

PIDs are two hex digits, data identifiers four. Naming one twice is refused.

## Options

| Option | Meaning |
| ------ | ------- |
| `--port DEVICE` | The serial device. Default: the only `/dev/cu.usbserial-*` device. |
| `--baud RATE` | The baud rate the adapter is set to. Default 115200. |
| `--protocol NAME` | The bus. Required by every command but `adapter`. |
| `--request ID`, `--response ID` | The identifiers of the control unit for `uds-data` and `uds-dtcs`: three hex digits, or eight for 29-bit identifiers. Both are required. |
| `--mask BYTE` | The status mask of `uds-dtcs`, two hex digits. Default `FF`. |
| `--unit ID` | For `values`: read every value of this control unit instead of naming values. |
| `--model-year YEAR` | For `values`: the vehicle's model year. |
| `--timeout MS` | How long the adapter waits for answers, 1 to 65535. Default: the adapter's own (see `docs/driver.md`). |
| `--interval MS` | The shortest pause between two requests, 0 to 60000. Default 100. |
| `--json` | Print JSON instead of text. |
| `--show-identifiers` | Print VINs and serial numbers in full. |

An option given twice, an option that does not apply to the command and a value an option
does not take are refused, with exit code 2, before anything is opened.

### The protocol is always stated

| `--protocol` | Bus |
| ------------ | --- |
| `hs-can-500` | High speed CAN (pins 6 and 14), 500 kbps, 11-bit identifiers |
| `hs-can-250` | High speed CAN, 250 kbps, 11-bit identifiers |
| `ms-can-125` | Medium speed CAN (pins 3 and 11), 125 kbps, 11-bit identifiers |
| `hs-can-500-29bit` | High speed CAN, 500 kbps, 29-bit identifiers |
| `hs-can-250-29bit` | High speed CAN, 250 kbps, 29-bit identifiers |

The tool never finds the protocol by trying: that would transmit at several bit rates, and
a frame at the wrong bit rate disturbs a running bus. Before the first request it writes
the protocol and the target to standard error:

```text
obdkit: protocol hs-can-500: high speed CAN (pins 6 and 14), 500 kbps, 11-bit identifiers
obdkit: requests go to the OBD functional address 7DF; answers are taken from 7E8 to 7EF
```

The `obd-` commands go to the OBD functional address with identifiers as long as the
protocol's. `uds-` commands go to the control unit named by `--request` and `--response`,
which must be a pair the driver accepts and as long as the protocol's identifiers.
`values` goes to the control units of the definitions file and lists every request it will
send.

## Output

Results go to standard output, as text or with `--json` as one JSON object. Notes and
errors go to standard error. The examples below use made-up data.

```text
$ obdkit obd-data 0C 0D --protocol hs-can-500
PID 0C (Engine speed)
  7E8: 1726 rpm
PID 0D (Vehicle speed)
  7E8: 45 km/h
  7E9: error: service 01: negative response, sub-function not supported (0x12)
```

A request to the functional address has one line per control unit that answered, each
with its value or its error, or `no answer`.

```text
$ obdkit obd-codes --protocol hs-can-500
Stored trouble codes (service 03)
  7E8: P0133 P0420
Pending trouble codes (service 07)
  7E8: none
  7E9: not supported (service 07: negative response, service not supported (0x11))
Permanent trouble codes (service 0A)
  not supported: no control unit answered
```

```text
$ obdkit obd-info --protocol hs-can-500
Supported information types (service 09)
  7E8: 02 04 0A (3 supported)
Vehicle identification number
  7E8: ZZZ**************
Calibration identifications
  7E8: CAL-0001
Calibration verification numbers
  not supported by any control unit
ECU names
  7E8: ECM-EngineControl
```

```text
$ obdkit uds-dtcs --request 7E0 --response 7E8 --protocol hs-can-500
Control unit at 7E0, answering from 7E8
Trouble codes with status mask FF; the control unit supports the status bits 2F
In brackets: the code read as an SAE J2012 code and failure type, which holds if the control unit uses one of those formats
  013300 (P0133-00)  status 2F: test failed, test failed this operation cycle, pending, confirmed, test failed since last clear
  042011 (P0420-11)  status 08: confirmed
```

```json
{
  "codes": [
    {
      "kind": "permanent",
      "not_supported": false,
      "results": [{ "control_unit": "7E8", "result": ["U0100"] }],
      "service": "0A"
    }
  ],
  "command": "obd-codes",
  "identifiers_masked": false,
  "protocol": "hs-can-500",
  "strays": []
}
```

Every JSON object has `command`, `strays` and `identifiers_masked`. A result per control
unit is an object with `control_unit` and either `result` or `error`, or for `obd-codes`
`not_supported` when the control unit answers "service not supported". A kind of trouble
code that no control unit answered while another kind was answered has
`"not_supported": true`. `obd-info` has `supported_info_types`, a list per information
type, empty for one no control unit lists, and `not_supported` with the names of those
lists. `values` has `stopped` with the error when the adapter failed part way.

Numbers are printed in full, in the shortest form that reads back as the same number: the
text output and the JSON output hold the same number. A PID whose formula divides, such as
the calculated engine load, can print many digits.

Messages that came back and do not answer what was asked (see "From messages to answers"
in `docs/diagnostics.md`) are listed at the end under "Set aside", and in `strays`.

## Values from a definitions file

```text
$ obdkit values local/data/example.obdkit.json PACK_VOLTAGE PACK_STATE CHARGE_STATE --protocol hs-can-500
PACK_VOLTAGE (Battery pack voltage): 355.25 volts
    control unit battery; source: Made-up bench readings; definition and control unit observed on a vehicle
PACK_STATE (Battery pack state): CHARGING (1)
    control unit battery; source: Made-up notes; UNVERIFIED definition
CHARGE_STATE (Charging state): error: the control unit's response identifier is not known, so it cannot be asked
    control unit charger; source: Made-up notes; UNVERIFIED definition and control unit
```

Every value is printed with its control unit, the source of its definition and whether it
has been seen to hold on a vehicle. That takes two entries of the file: the value's
definition and its control unit's entry, which gives the identifiers and the bus. A value
counts as observed on a vehicle only when both are; otherwise the text says which part is
`UNVERIFIED` (`definition`, `control unit`, or both), the JSON has
`"verification": "unverified"` and lists the parts in `unverified`, and a note on standard
error counts such values. A value read with an unverified part is a number nobody has
checked.

A definitions file that holds a control character, a line or paragraph separator or a
character that changes the direction of text is refused when it is loaded
(`docs/definitions.md`, "Text"), with exit code 1 and nothing sent. The tool does not
rely on that alone. In text output, everything it prints of a definition (identifiers,
names, units, labels, the name of a source), the adapter's identity and the error for a
file that was refused go through one function that writes such a character as an escape (`\u{a}` for a
line break), so no text can start a line of its own or drive the terminal, whichever way
it reached the tool. Written as escapes: the control characters (U+0000 to U+001F, U+007F
to U+009F), U+061C, U+200B to U+200F, U+2028 to U+202E and U+2066 to U+206F. That is
every character a definitions file may not hold in free text, and the three characters of
no width U+200B to U+200D, which a file may hold in free text and which are printed as
escapes all the same.

With `--json` the same characters are written as JSON escapes (`\u200e`) wherever they
are in the output, so a program that reads the JSON gets the text as it is and a terminal
that shows it does not.

How a value is read (`obdkit_cli::reader`, usable as a library with any
`obdkit_diag::Transport`):

- The request is the definition's service and identifier, built as a driver
  `ReadRequest`. The target is built from the control unit's identifiers with
  `CanTarget::physical`. What the driver refuses is an error for that value and is not
  sent another way.
- All requests are built before the adapter is opened. A value has an error, and no
  request, when its control unit has no response identifier, when the driver refuses its
  identifiers or its request, when its request is longer than 7 bytes, when its control
  unit states a bit rate other than the protocol's, when `--model-year` is given and the
  definition is limited to other years, and for service 09 information types 00, 20, 40
  and so on, which list supported types and have no data items.
- Two chosen values with the same request to two control units that have different
  request identifiers and the same response identifier both have an error, and neither is
  asked: an answer from that identifier, a late one included, could be either unit's.
- When none of the chosen values can be asked, the adapter is not opened and no protocol
  is selected. The values are printed with their errors.
- Values of one control unit with the same request are read with one request, and each is
  decoded from the same answer.
- Every answer is sorted by the diagnostic services layer, which reports a negative
  response, an answer announced as pending that never came, silence, two answers and a
  message from outside the target as errors. Services 22, 21 and 1A are read with its
  `Uds` and `Kwp`. Services 01 and 09 are read with its `Obd` on the control unit's
  target: `current_data`, which requires the length SAE J1979 gives a PID it decodes and
  at least one byte for any other PID, and `vehicle_info_raw`, which requires the count
  byte to divide the bytes after it into that many items of equal length (no bytes for a
  count of 0). The layer has no read of a record as bytes for these two services, so the
  reader takes the bytes from the one message the layer accepted as the answer.
- The answer is decoded by `obdkit-defs`. An answer that does not hold the value is an
  error that carries the answer.
- A failure of the driver ends the reading. The values read before it are printed, the
  value it happened on has the failure in its place, the values after it are `not asked`,
  and the command ends with the failure's own message and exit code 1.

Not decided by the reader: a control unit whose `bit_rate` is not stated is asked on
whatever `--protocol` says. A definition limited to some model years is used when no
`--model-year` is given, and the output says the limit was not checked. For a service 01
PID that `obdkit-diag` does not decode, nothing says how long its data is, so trailing
bytes in its answer cannot be told from data and the answer is taken as received.

## Privacy

A VIN and a serial number identify a vehicle, a control unit or an adapter, and with them
a person. The tool masks them unless `--show-identifiers` is given, and says on standard
error when it has masked or withheld something, also when the command fails:

| What | What is printed |
| ---- | --------------- |
| A VIN (`obd-info`, the record of UDS identifier F190) | Its first three characters, the world manufacturer identifier, then `*` for each of the other fourteen |
| The adapter's serial number (`adapter`) | `*` for each character |
| The serial number in a device path (`/dev/cu.usbserial-...`) in a message | `*` for each character after `usbserial-` |
| The record of UDS identifier F18C, the control unit's serial number | Every byte as `**` |
| A message that starts `62 F1 90` (UDS identifier F190) | The first three bytes and the three after them, the world manufacturer identifier; every other byte as `**` |
| A message that starts `62 F1 8C` (UDS identifier F18C) or `49 02` (OBD VIN) | The first three bytes; every other byte as `**` |
| Any other bytes: records, messages set aside, messages quoted in errors | Every run of eight or more printable characters, all of it, as `**` |
| Lines of the adapter quoted in a driver error (a damaged frame, an unexpected reply to a request) | Withheld: the error says so |

A message is masked by its first bytes wherever it is printed: as a record, among the
messages set aside, or quoted in an error. The world manufacturer identifier of a VIN is
the one exception to masking a whole identifier: it names the maker and no vehicle.

```text
$ obdkit obd-info --protocol hs-can-500
...
Vehicle identification number
  7E8: ZZZ**************
...
note: identifiers are masked (VINs, serial numbers, and text in records that may be one). --show-identifiers prints them in full.
```

The rule for runs of text is a guess in the safe direction. A manufacturer can keep a VIN
or a serial number under any identifier, so text in a record is treated as one. It also
hides part numbers and software versions, which are not personal: read those with
`--show-identifiers`. It does not catch an identifier stored as binary or in fewer than
eight characters, so masked output is not proof that nothing identifying is in it.

Not masked:

- Numbers decoded by `values`. A definition can decode any bytes as a number, an
  identifier among them; the tool cannot tell.
- Calibration identifications and ECU names from `obd-info`, which name software and
  control units.
- Labels and other text from a definitions file.
- A `--port` path that has no `usbserial-` in it is echoed as given.

Output with identifiers in full belongs under `local/`, which git ignores, and nowhere
else in this repository: not in an issue, a pull request, a test or a document. The same
holds for a definitions file made from third-party data (`docs/definitions.md`).

## Errors and exit codes

| Exit code | Meaning |
| --------- | ------- |
| 0 | Everything asked for was read, or is not supported (below). |
| 1 | Something failed. Standard error says what. |
| 2 | The arguments do not make a command. Nothing was opened. |

- A failure of the adapter or the bus ends the command with nothing on standard output,
  also when some requests had already been answered, except for `values`, which prints
  what it read with the failure in place (see above). Three have their own wording: the
  adapter restarted (run the command again), a CAN error (no bus, ignition off or the
  wrong protocol), and a timeout of the adapter itself (port, baud rate).
- When no control unit answers any request of an `obd-` command, or `uds-dtcs` cannot
  read its list, the command fails with nothing on standard output. For `uds-dtcs` the
  error lists the messages that were set aside, which may explain it.
- When some reads fail and others do not (one control unit of several, one identifier,
  one value), the whole report is printed, each failure in its place, and the command ends
  with exit code 1 and `error: N of M reads failed`.

What is not supported is printed as such and is not a failed read:

- `obd-codes`: a kind of trouble code that no control unit answers while another kind is
  answered, and a control unit that answers a kind with the negative response "service
  not supported" (0x11). When only one kind is asked and nobody answers, or nobody answers
  any kind, the command fails as above. Any other negative response, silence from every
  control unit for every kind, and an answer that cannot be used are failures.
- `obd-info`: an information type that no control unit lists in its answer to 09 00. It
  is not asked for. A control unit that lists a type and does not answer for it, or
  answers with an error, is a failed read; so is a control unit whose list of supported
  types cannot be read. When nobody answers 09 00 the command fails with nothing on
  standard output.

## Status

Nothing in this tool has run against a vehicle, a control unit or a real bus, and it
must not be connected to a vehicle yet. The driver sends every request, those of one
frame included, with the adapter's `STPX` command, and what such a request looks like on
a bus has not been seen. If the adapter left out the length byte, a request such as
`01 04` would reach the control units as service 04, which clears the stored trouble
codes. `docs/driver.md` ("Status") says what has to be shown on a bench bus first (#99).
The tool has no check of its own for this and cannot have one: the reply would look
right.

The tool has not run on a real adapter with the driver as it is. The following was seen
on a real adapter (OBDLink EX, firmware 5.13.1) with no bus connected, with a driver that
sent a request of one frame as plain data and not through `STPX`, and that did not end
its lines with `|ATSS` (#76):

- `adapter` and `adapter --json` print the identity with the serial number masked, and
  exit with 0.
- `obd-pids --protocol hs-can-500`, `obd-pids --protocol hs-can-500-29bit`,
  `obd-data 0C --json` and `uds-data F190 --request 7E0 --response 7E8` each write the
  two `obdkit:` lines to standard error, then
  ``error: CAN error on `...`: the adapter could not use the bus. ...``, with nothing on
  standard output, and exit with 1.
- `uds-data` with `--request` and `--response` swapped, and `obd-pids` without
  `--protocol`, are refused with exit code 2 before anything is sent.

That run opened the serial port, found the device and used the implementation of the
tool's `Device` trait for `obdkit_stn::Adapter`. It covers only what an adapter without a
bus answers: no answer from a control unit was read.

Everything else has only run against the scripted adapter inside the crate
(`src/fake.rs`), which plays back answers written by hand. It shares no code with the
driver's simulated adapter or with the scripted transports of `obdkit-diag`. That covers
every answer, the sorting of messages, the masking, `obd-info` and `obd-codes` with
types and kinds that are not supported, `values` and its failure part way, and every
wording above. `obd-info`, which asks for the supported information types first, has
not run on the real adapter.

- Everything the tool prints rests on `obdkit-diag` and `obdkit-defs`, whose own status
  sections say what in them is unconfirmed.
- `--timeout` uses the driver's response timeout. The real adapter accepted the driver's
  command for it with no bus (`docs/driver.md`, "Status"); what it does on a bus has not
  been seen, and the tool's option has only run against the scripted adapter.

To run on a real adapter with no vehicle and no bus attached:

```sh
cargo run --bin obdkit -- adapter
cargo run --bin obdkit -- adapter --json
cargo run --bin obdkit -- obd-pids --protocol hs-can-500
cargo run --bin obdkit -- obd-info --protocol hs-can-500
```

Expected: `adapter` prints the device, the firmware, a serial number of `*` only, the
voltage and the protocol description, with the note about masked identifiers on standard
error, and exits with 0. `obd-pids` and `obd-info` write the two `obdkit:` lines and then
`error: CAN error on ...`, with nothing on standard output and exit code 1.

Not supported: discovering control units, reading repeatedly or logging, freeze frame
data, the other sub-functions of UDS service 19, KWP2000 commands outside a definitions
file, trouble code text from a definitions file, several identifiers in one request, and
anything that writes.

## Tests

```sh
cargo test -p obdkit-cli
```

The tool reaches a vehicle only through `obdkit_diag::Transport`, which takes a driver
`ReadRequest`, so the driver's list of read-only services already rules out every service
that writes, clears codes or changes a session. One test pins something narrower: it runs
every command over every PID, every data identifier, every status mask and a definitions
file with every identifier of every service, named one by one and by control unit, on
11-bit and 29-bit protocols. It records each request and checks that the tool sends only
the nine services it uses (01, 03, 07, 09, 0A, 19, 1A, 21, 22), service 19 only with
sub-function 02, no request over 7 bytes, and only OBD services to the functional
address. It also checks how many of each it sent, so nothing went unchecked.
