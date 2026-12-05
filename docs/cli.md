# The command-line tool (`obdkit`)

`obdkit` reads from a vehicle through an OBDLink adapter: OBD-II data and trouble codes,
UDS records and trouble codes from one control unit, and the values a definitions file
describes. It only reads. It has no command that clears codes, changes a session or writes
anything, and it is built on layers that cannot send such a request
(`docs/driver.md`, `docs/diagnostics.md`).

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
| `obd-info` | VIN, calibration identifications, calibration verification numbers, ECU names | OBD 09, information types 02, 04, 06, 0A |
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
Permanent trouble codes (service 0A)
  no answer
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
unit is an object with `control_unit` and either `result` or `error`.

Messages that came back and do not answer what was asked (see "From messages to answers"
in `docs/diagnostics.md`) are listed at the end under "Set aside", and in `strays`.

## Values from a definitions file

```text
$ obdkit values local/data/example.obdkit.json PACK_VOLTAGE PACK_STATE CHARGE_STATE --protocol hs-can-500
PACK_VOLTAGE (Battery pack voltage): 355.25 volts
    control unit battery; source: Made-up bench readings; definition observed on a vehicle
PACK_STATE (Battery pack state): CHARGING (1)
    control unit battery; source: Made-up notes; UNVERIFIED definition
CHARGE_STATE (Charging state): error: the control unit's response identifier is not known, so it cannot be asked
    control unit charger; source: Made-up notes; UNVERIFIED definition
```

Every value is printed with its control unit, the source of its definition and whether the
definition has been seen to hold on a vehicle. A value read with an unverified definition
is a number nobody has checked: the text says `UNVERIFIED definition`, the JSON has
`"verification": "unverified"`, and a note on standard error counts them.

How a value is read (`obdkit_cli::reader`, usable as a library with any
`obdkit_diag::Transport`):

- The request is the definition's service and identifier, built as a driver
  `ReadRequest`. The target is built from the control unit's identifiers with
  `CanTarget::physical`. What the driver refuses is an error for that value and is not
  sent another way.
- All requests are built before the adapter is opened. A value has an error, and no
  request, when its control unit has no response identifier, when the driver refuses its
  identifiers or its request, when its request is longer than 7 bytes, when its control
  unit states a bit rate other than the protocol's, and when `--model-year` is given and
  the definition is limited to other years.
- Values of one control unit with the same request are read with one request, and each is
  decoded from the same answer.
- The answer must be a positive response that repeats the identifier, with at least one
  byte of data. A negative response, an answer announced as pending that never came,
  silence, and two answers are errors, reported as the diagnostic services layer reports
  them. Services 22, 21 and 1A are read through that layer. For services 01 and 09 it has
  no read of a record as bytes, so the reader sorts the messages itself by the same rules.
- The answer is decoded by `obdkit-defs`. An answer that does not hold the value is an
  error that carries the answer.

Not decided by the reader: a control unit whose `bit_rate` is not stated is asked on
whatever `--protocol` says. A definition limited to some model years is used when no
`--model-year` is given, and the output says the limit was not checked.

## Privacy

A VIN and a serial number identify a vehicle, a control unit or an adapter, and with them
a person. The tool masks them unless `--show-identifiers` is given, and says on standard
error when it has masked something:

| What | What is printed |
| ---- | --------------- |
| A VIN (`obd-info`, UDS identifier F190) | Its first three characters, the world manufacturer identifier, then `*` for each of the other fourteen |
| The adapter's serial number (`adapter`) | `*` for each character |
| The serial number in a device path (`/dev/cu.usbserial-...`) in a message | `*` for each character after `usbserial-` |
| The record of UDS identifier F18C, the control unit's serial number | Every byte as `**` |
| Any other bytes: records, messages set aside, messages quoted in errors | Every run of eight or more printable characters after its first three, as `**` |

```text
$ obdkit obd-info --protocol hs-can-500
Vehicle identification number
  7E8: ZZZ**************
...
note: identifiers are masked (VINs, serial numbers, and text in records that may be one). --show-identifiers prints them in full.
```

The last rule is a guess in the safe direction. A manufacturer can keep a VIN or a serial
number under any identifier, so text in a record is treated as one. It also hides part
numbers and software versions, which are not personal: read those with
`--show-identifiers`. It does not catch an identifier stored as binary or in fewer than
eight characters, so masked output is not proof that nothing identifying is in it.

Output with identifiers in full belongs under `local/`, which git ignores, and nowhere
else in this repository: not in an issue, a pull request, a test or a document. The same
holds for a definitions file made from third-party data (`docs/definitions.md`).

## Errors and exit codes

| Exit code | Meaning |
| --------- | ------- |
| 0 | Everything asked for was read. |
| 1 | Something failed. Standard error says what. |
| 2 | The arguments do not make a command. Nothing was opened. |

- A failure of the adapter or the bus ends the command with nothing on standard output,
  also when some requests had already been answered. Three have their own wording: the
  adapter restarted (run the command again), a CAN error (no bus, ignition off or the
  wrong protocol), and a timeout of the adapter itself (port, baud rate).
- When no control unit answers any request of an `obd-` command, or `uds-dtcs` cannot
  read its list, the command fails with nothing on standard output.
- When some reads fail and others do not (one control unit of several, one identifier,
  one value), the whole report is printed, each failure in its place, and the command ends
  with exit code 1 and `error: N of M reads failed`. "No answer" to one of several
  requests counts as a failed read, so `obd-codes` exits with 1 on a vehicle that has no
  service 0A.

## Status

Nothing in this tool has run against a vehicle, a control unit or a real bus, and it has
not been run against a real adapter.

- Every test runs against a scripted adapter inside the crate (`src/fake.rs`), which
  plays back answers written by hand. It shares no code with the driver's simulated
  adapter or with the scripted transports of `obdkit-diag`.
- Opening the serial port, finding the device and the implementation of the tool's
  `Device` trait for `obdkit_stn::Adapter` are compiled and not exercised by any test.
- Everything the tool prints rests on `obdkit-diag` and `obdkit-defs`, whose own status
  sections say what in them is unconfirmed.
- `--timeout` uses the driver's response timeout, which has only run against the
  simulated adapter.

To run on a real adapter with no vehicle attached:

```sh
cargo run --bin obdkit -- adapter
cargo run --bin obdkit -- adapter --json
cargo run --bin obdkit -- obd-pids --protocol hs-can-500
```

Expected: `adapter` prints the device, the firmware, a serial number of `*` only, the
voltage and the protocol description, with the note about masked identifiers on standard
error, and exits with 0. `obd-pids` writes the two `obdkit:` lines and then
`error: CAN error on ...`, with nothing on standard output and exit code 1.

Not supported: discovering control units, reading repeatedly or logging, freeze frame
data, the other sub-functions of UDS service 19, KWP2000 commands outside a definitions
file, trouble code text from a definitions file, several identifiers in one request, and
anything that writes.

## Tests

```sh
cargo test -p obdkit-cli
```

One test runs every command over every PID, every data identifier, every status mask and
a definitions file with every identifier of every service, records each request, and
checks it against a list of read-only services written out in the test.
