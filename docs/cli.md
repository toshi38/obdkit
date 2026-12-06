# The command-line tool (`obdkit`)

`obdkit` reads from a vehicle through an OBDLink adapter: OBD-II data and trouble codes,
UDS records and trouble codes from one control unit, and the values a definitions file
describes. It only reads. It has no command that clears codes, changes a session or writes
anything, and it is built on layers that cannot send such a request
(`docs/driver.md`, `docs/diagnostics.md`).

**Nothing in it has run on a vehicle.** The first connection to one follows
`docs/first-vehicle.md`, step by step and in order: the adapter alone, then the one
request that proves the framing, then the reads of this tool. The driver enforces that
proof, and the tool makes the proving read where a command needs it ("The proving
read"). See "Status" below.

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
| `watch` | Nothing from an adapter: it serves the operator page, which shows the session log ("The operator page") | None. It does not open the adapter |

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
| `--session-log DIR` | The directory of the session log ("The session log"). Default `local/sessions`, or the environment variable `OBDKIT_SESSION_LOG`. |
| `--no-session-log` | Keep no session log. `OBDKIT_SESSION_LOG=off` does the same. |
| `--listen ADDRESS` | For `watch`: `127.0.0.1` and a port. Default `127.0.0.1:7837`. No other address is accepted. |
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

## The proving read

The driver sends no request that could be another request without its ISO 15765-2
length byte until an answer has shown that the adapter adds that byte
(`docs/driver.md`, "The framing proof"). Such a request is one of OBD services 01
(other than `01 00`), 02, 03, 05, 06 and 07. Every run of the tool initialises the
adapter, so every run starts without the proof.

When the driver refuses a request for this reason, the tool sends `01 00` (service 01,
PID 00) to the same target, and then the request again. It says so on standard error
before the proving read is sent, and says how it ended:

```text
obdkit: framing check: `01 0C` is not sent until an answer has shown that the adapter puts the ISO 15765-2 length byte in front of a request. Sending `01 00` to 7DF first.
obdkit: framing check passed: `01 00` to 7DF was answered with a positive response to service 01 PID 00.
```

- Which commands this is: `obd-data` always, `obd-codes` for stored and pending codes,
  and `values` for a value read with service 01, where the proving read goes to that
  value's control unit. `obd-pids` starts with `01 00` itself, and `obd-info`,
  `uds-data` and `uds-dtcs` send nothing that needs the proof.
- The answer to the proving read is not part of the report. The line that says the
  check passed says which kind of answer proved it: a positive response to service 01
  PID 00, or a negative response that names service 01.
- A refused request longer than one frame gets no proving read: `01 00` proves nothing
  about how the adapter segments, and the driver holds that proof apart. The tool says
  so and ends with the request unsent. No command sends such a request today.
- If the proving read is not answered with a response to service 01 PID 00, the
  request is not sent, by the driver, and the command ends with exit code 1:
  `framing check failed` and then `error: the framing is not proven, so the request
  was not sent`. For `values`, what was read before is printed with the failure in
  place. Either nothing at that target answers service 01, or the adapter does not add
  the length byte. On a vehicle that stops the procedure of `docs/first-vehicle.md`.
- If the proving read itself fails (a CAN error, a restart), the command ends with
  that error.
- The tool keeps no state about the proof and has no option to skip it. Whether a
  request is sent is the driver's decision each time, so a proof that the driver has
  lost (a protocol selected again) is asked for again.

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
  no control unit answered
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
      "answered": true,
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
unit is an object with `control_unit` and either `result` or `error`, or for `obd-codes`
`not_supported` when the control unit answers "service not supported". A kind of trouble
code that no control unit answered has `"answered": false` and no results. `obd-info` has `supported_info_types`, a list per information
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
escapes all the same. A backslash is printed twice, so text that holds `\u{a}` as five
characters does not look like an escaped line break.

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
  identifiers or its request, when its control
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

## The session log

Every command whose arguments parse appends what it does to a log, as it happens: one
file per day (UTC), `local/sessions/YYYY-MM-DD.jsonl`, one JSON object per line. The
operator page shows it live, and it is the record of a session afterwards.

| `event` | When | Fields |
| ------- | ---- | ------ |
| `command-started` | The arguments have parsed | `command`, `arguments` (as given, but for the value of `--port`, below), `identifiers_shown` |
| `adapter` | `adapter` has read the adapter | `device`, `firmware`, `serial`, `voltage`, `adapter_protocol` |
| `protocol-selected` | The adapter has accepted the protocol | `protocol`, `description`, `announcement` (the two `obdkit:` lines of standard error), `timeout_ms` |
| `request` | A request has ended | `to`, `answers_from`, `request`, then `answers` (each with `from` and `message`; empty when nothing answered) or `error`, and `framing_proven` |
| `refusal` | The driver refused a request and sent nothing | `to`, `request`, `why`, `framing_proven` |
| `framing-check` | The tool says something about the proving read | `stage` (`needed`, `passed`, `failed`, `not-made`), `text` (the line on standard error) |
| `report` | The report is ready | `text` and `json` (the report as standard output has it without and with `--json`), `reads`, `failed_reads` |
| `command-finished` | The command ends | `exit_code`, and after a failure `error` (as standard error has it) and `kind`. `stop` |

Every event also has `v` (the format, 1), `run` (one value per invocation), `seq` (0,
1, 2 and so on within the run) and `time` (UTC, to the millisecond).

- `framing_proven` is what the driver says after the request: whether an answer has
  shown the framing for a request like this one (`Adapter::framing_proven_for`). The
  proving read is an ordinary `request` event for `01 00`.
- `stop` is true when the command failed in a way that stops the procedure of
  `docs/first-vehicle.md` on a vehicle ("Errors and exit codes"). Standard error then
  ends in the `stop:` line, with or without a log.
- Not in the log: a command line that does not parse (exit code 2) and `--help`,
  which run nothing, and `watch`. A command that is killed writes no
  `command-finished` (#134).
- `obdkit-adapter` writes no log (#132).

**The log holds what standard output and standard error hold under the same
options, and nothing else of what was read.** Identifiers are masked in it unless
`--show-identifiers` is given, by the same functions ("Privacy"): the serial number of
the adapter, every answer (masked as a message is wherever it is printed), every
error. The value of `--port` among the arguments is masked more than an error on
standard error masks it: what follows `usbserial-`, and for any other name the whole
name of the device with its directory kept, because a device name can hold the
adapter's serial number in other forms (a `by-id` name on Linux) and standard output
never shows the port of a command that succeeds. A definitions file and the directory
of the log are written as given, as standard error quotes them. Text is written as it is
on standard error, with the characters listed under "Values from a definitions file"
as escapes; the `json` of a report is the report's JSON, and the file as a whole is
written with those characters as JSON escapes. There is no second, unmasked copy for
the operator: one file with one rule is what a reader of the log, the page and an
agent can all be given, and an operator who needs an identifier in full asks for it
with `--show-identifiers`, which the log then holds like standard output does. What
the log masks is counted apart from what the report masks, so the log never changes
the report's `identifiers_masked` or the note about masking.

Logging changes nothing else about a command:

- It asks the adapter nothing. The identity and the voltage are in the log only for
  `adapter`, the one command that reads them (#131). Whether the framing is proven is asked
  of the driver, which sends nothing for it.
- **A log that cannot be written never fails a command.** The reason is written to
  standard error once (`note: no session log: ...`), before the adapter is opened if
  the log cannot be opened and at the end if writing fails part way, and the command
  carries on as it would without a log. A read is still worth having when a disk is
  full, a write failure part way could not be turned into a refusal anyway, and one
  rule is easier to rely on than two. The cost is that such a command is not on the
  operator page: the note says so.
- No log is written where git would track it. A place inside a git work tree that
  git does not ignore is treated like a log that cannot be written: nothing is
  created there, and the note says to keep the log under `local/`. git is asked
  (`git rev-parse` and `git check-ignore`, without the `GIT_` variables that name a
  repository). A place counts as outside a work tree only when git says that there is
  no repository. If git cannot be run, or fails in any other way (a repository it does
  not trust or cannot read), no log is written.
- The default place is `local/sessions` from the current directory, which is ignored
  in a checkout when the tool is run from its root, as the examples here are.
- The directory is made for its owner only (mode 0700) and so is the file (0600); a
  file that is there and readable by others is closed to them before it is written
  to. The file is opened without following a link and without waiting, and what was
  opened must be a regular file of this user: a link, a named pipe, a directory or
  somebody else's file in its place is a log that cannot be written. Each event is appended with one write
  to a file opened for appending, so two commands that run at once do not cut each
  other's lines; their events are told apart by `run`.

## The operator page

```sh
cargo run --bin obdkit -- watch
```

`watch` serves one page at `http://127.0.0.1:7837/` that shows the session log as it
is written, for the person at the vehicle while somebody or something else runs the
commands. It never opens the adapter and has no way to send anything: it reads the
log files of one directory.

The page shows:

- Whether a command is running, and how the latest one ended. A command that ended
  before its reads (`stop`) is shown as stopped, with the tool's own error.
- The adapter, its firmware and its supply voltage, as the latest `adapter` command
  read them, with the voltage held against the limits of step 1 of
  `docs/first-vehicle.md` (12.0 V and 15.0 V).
- The protocol of the latest command, and whether the driver held the framing proof
  after that command's latest request.
- What the log shows of the steps of `docs/first-vehicle.md`: that `adapter`
  answered, that the framing was proven in some command, and how each read of step 3
  last ended. It does not say that a step is done. The log does not know whether a
  vehicle was connected, and `obdkit-adapter`, which runs steps 2, 4 and 5, writes no
  log (#127).
- Every command, newest first, with its requests and answers, refusals and their
  reasons, the lines about the proving read, the report as text, and how it ended.

How it is served:

- On the loopback address only. `--listen` takes `127.0.0.1` and a port and nothing
  else, and the server refuses to bind any other address. Nothing on the network can
  reach the page, and nothing authenticates a reader: every program of every user on
  the same computer can read it.
- `GET` only, and four fixed paths: `/`, `/watch.css`, `/watch.js` and `/events`.
  Nothing in a request names a file. A request of more than 8 KiB, a request with a
  body and a request that is not well formed are refused.
- A request is answered only when its `Host` is `127.0.0.1` or `localhost` with the
  port served, so a web page that points a name of its own at the loopback address
  cannot read the log through a browser. A request that names another origin
  (`Origin`, `Sec-Fetch-Site`) is refused, and no answer has a header that lets
  another origin read it.
- `/events` sends the newest log file and then each line added to it, as server-sent
  events. Of a file longer than 8 MiB only the end is sent, and the page says how
  much is left out. Each line is parsed and written again before it is sent; a line
  that is not a JSON object, and a line longer than 1 MiB (a very long report), is
  counted, said on the page and not passed on.
- When the file of a later day appears, the page is told, keeps what it shows, and
  gets the lines of both files from then on: a command that started the day before
  still writes to that day's file. A page loaded afterwards gets the newest file
  only.
- At most 16 requests are read at once and at most 8 event streams are held. One
  stream more ends the oldest, which is told so and does not come back by itself, so
  streams left open by something else on the computer cannot keep the operator's
  page out. A page whose connection was refused or lost tries again every few
  seconds.
- Only the command that started last is shown as running. An earlier one without an
  end in the log is marked `NO END LOGGED`, and the stop of the command that ended
  last stays on the page until another command has ended.
- The page loads nothing from anywhere else and works with no network. Its script
  puts text from the log on the page only as text, never as markup, after writing
  the characters the command line escapes as escapes. Every answer carries a
  Content-Security-Policy that allows scripts and styles from the server itself and
  nothing inline.
- The responder is written on the standard library's `TcpListener`. The page adds no
  dependency. The session log adds `libc`, which the driver's serial port already
  brings in, for the two flags its file is opened with.

## Driving the tool with an agent

`.claude/skills/obdkit/` is a skill for an agent that runs the tool for an operator:
which commands, how to read each report and exit code, the order of
`docs/first-vehicle.md` with its stop conditions as rules, and what is never done. It
adds no way to reach the adapter: the agent gets what the command line gives, masked
as the command line masks it, and the operator watches on the page. A test holds
every command line and option in the skill against the argument parsers of `obdkit`
and `obdkit-adapter`.

Nothing in the tool asks for a confirmation today. One that must come from a person
(#20) is not something a command run by an agent can give, and the page has no way to
give one (#135). A server that holds the adapter open across commands is a later
option (#136).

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
| What a driver error quotes of the adapter: an unexpected reply to any command (a request, a setting, the serial number command), a damaged frame, a flow control frame, the reply to a long request | Withheld: the error names the command the driver wrote and says that the rest is withheld |
| An error of a kind the tool does not know | Its text is withheld: the error says so |
| The session log | What standard output and standard error hold under the same options, masked by the rows above: the adapter's serial number, a `--port` path among the arguments, every answer as a message, every error. In full only with `--show-identifiers` |
| The operator page (`watch`) | What the session log holds, and nothing else. It is served on the loopback address only |

A message is masked by its first bytes wherever it is printed: as a record, among the
messages set aside, or quoted in an error. The world manufacturer identifier of a VIN is
the one exception to masking a whole identifier: it names the maker and no vehicle.

The driver writes a request as `STPX h:7E0, d:22F190`, and that command is what an error
names. No reply is quoted on the strength of its command: a reply that was not understood
can hold frames from the bus whatever was asked, a reply to a setting included. A driver
error that quotes nothing of the adapter (a CAN error, a timeout, a refused request) is
printed as it is.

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

The session log of a command run with `--show-identifiers` holds the identifiers in
full, like its output. It stays under `local/`, and the tool writes no log where git
would track it.

Output with identifiers in full belongs under `local/`, which git ignores, and nowhere
else in this repository: not in an issue, a pull request, a test or a document. The same
holds for a definitions file made from third-party data (`docs/definitions.md`).

## Errors and exit codes

| Exit code | Meaning |
| --------- | ------- |
| 0 | Everything asked for was read, or is not supported, or is a kind of trouble code that was not named and not answered (below). |
| 1 | Something failed. Standard error says what. |
| 2 | The arguments do not make a command. Nothing was opened. |

- A failure of the adapter or the bus ends the command with nothing on standard output,
  also when some requests had already been answered, except for `values`, which prints
  what it read with the failure in place (see above). Four have their own wording: the
  adapter restarted, a CAN error (no bus connected or powered,
  or the wrong protocol), a timeout of the adapter itself (port, baud rate), and a
  framing that the proving read did not prove ("The proving read").
- Every line of an error is written with the characters listed under "Values from a
  definitions file" as escapes and a backslash doubled, so nothing an error quotes (an
  argument, a file name, a reply of the adapter) can drive the terminal.
- `values FILE` reads a regular file of at most 16 MiB. Anything else (a device, a named
  pipe, a directory) is refused without being opened.
- When no control unit answers any request of an `obd-` command, or `uds-dtcs` cannot
  read its list, the command fails with nothing on standard output. For `uds-dtcs` the
  error lists the messages that were set aside, which may explain it.
- When some reads fail and others do not (one control unit of several, one identifier,
  one value), the whole report is printed, each failure in its place, and the command ends
  with exit code 1 and `error: N of M reads failed`.

**The `stop:` line.** When a command fails in a way that stops the procedure of
`docs/first-vehicle.md` on a vehicle, the last line of standard error is

```text
stop: on a vehicle this stops the procedure of docs/first-vehicle.md. Nothing after it is tried, and the command is not run again, with these settings or others.
```

- It is written for: a port that cannot be opened, an adapter restart, a CAN error, a
  timeout of the adapter, a framing the proving read did not prove, any other error
  of the driver (`bad response framing` among them), and any failure of a command
  whose `01 00` was carried and not answered as service 01 PID 00. For `obd-pids`
  that request is the proving read, so nobody answering it stops.
- It is not written for what the procedure calls findings: a control unit that does
  not support a service or answers with an error, a request nobody answers once the
  framing is proven or that needs no proof (`obd-info`, permanent trouble codes), a
  report with failed reads, a definitions file that was refused, arguments that do
  not parse.
- The hints in the messages for a restart and a timeout (run it again, check
  `--port` and `--baud`) are worded for an adapter with no vehicle on it and say that
  on a vehicle the procedure stops. The line is the same whatever the hint says.

What is not supported is printed as such and is not a failed read:

- `obd-codes`: a control unit that answers a kind with the negative response "service not
  supported" (0x11). Any other negative response and an answer that cannot be used are
  failures.
- `obd-info`: an information type that no control unit lists in its answer to 09 00. It
  is not asked for. A control unit that lists a type and does not answer for it, or
  answers with an error, is a failed read; so is a control unit whose list of supported
  types cannot be read. When nobody answers 09 00 the command fails with nothing on
  standard output.

Silence is not taken as "not supported". When no control unit answers a kind of trouble
code, `obd-codes` prints `no control unit answered` for it. That is a failed read when
the kind was named on the command line. When no kind was named and another kind was
answered, it is reported and the exit code is not changed by it. When nobody answers any
kind, the command fails with nothing on standard output.

## Status

Nothing in this tool has run against a vehicle, a control unit or a real bus. The first
connection to a vehicle follows `docs/first-vehicle.md` in order, and this tool is its
step 3, after the adapter alone and the proving request.

The driver sends every request, those of one frame included, with the adapter's `STPX`
command, and what such a request looks like on a bus has not been seen. If the adapter
left out the length byte, a request such as `01 04` would reach the control units as
service 04, which clears the stored trouble codes, and the reply would look right. So
the driver sends such a request only after an answer has shown that the byte is there,
and the tool asks for that answer first ("The proving read"). That, too, has only run
against the scripted adapter here and the simulated adapter of the driver.

On a real adapter (OBDLink EX, STN2232 firmware v5.13.1) with nothing on its OBD plug,
these have run, each with the session log on and the operator page open:

- `adapter` and `adapter --json`: the device, the firmware, a serial number of `*`
  only, 0 V, the protocol description `HS CAN (ISO 15765, 500K/11B)`, the note about
  masked identifiers, exit code 0.
- `obd-pids --protocol hs-can-500` and `obd-info --protocol hs-can-500`: the two
  `obdkit:` lines, then `error: CAN error on ...` for the first request (`01 00` and
  `09 00`), nothing on standard output, exit code 1.
- The session log held each of these as it ran (`command-started`, `adapter`,
  `protocol-selected`, `request` with the error, `report`, `command-finished`), with
  the serial number masked, and `watch` showed them in a browser on the same
  computer.

Everything else has only run against the scripted adapter inside the crate
(`src/fake.rs`), which plays back answers written by hand: every answer of a control
unit, the proving read, every report, `refusal` and `framing-check` events, and every
command not named above. The scripted adapter shares no code with the driver's
simulated adapter or with the scripted transports of `obdkit-diag`. What the driver
underneath has done on a real adapter is in `docs/driver.md`, "Status". A vehicle is
open (#76).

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

This is what ran, as described above. Expected: `adapter` prints the device, the firmware, a serial number of `*` only, the
voltage and the protocol description, with the note about masked identifiers on standard
error, and exits with 0. `obd-pids` and `obd-info` write the two `obdkit:` lines and then
`error: CAN error on ...`, with nothing on standard output and exit code 1.

The operator page has been looked at in one browser. Its script is run by the tests
in node, against a document that holds only text, and not in a browser: what a
browser does with the page under other settings has not been checked (#130). The
`stop:` line, the stricter opening of the log file and the day change have only run
in tests.

Not supported: discovering control units, reading repeatedly, freeze frame
data, the other sub-functions of UDS service 19, KWP2000 commands outside a definitions
file, trouble code text from a definitions file, several identifiers in one request, and
anything that writes.

## Tests

```sh
cargo test -p obdkit-cli
```

The proving read is tested with the scripted adapter refusing as the driver does: the
read announced before it is sent, the request sent after it and the report unchanged,
a read that proves nothing and one that fails, each ending the command with the request
unsent, and no word about framing when the driver does not refuse.

The session log is tested against the scripted adapter: every kind of event and its
order, that the report in the log is standard output to the letter, masking with and
without `--show-identifiers`, escaping of hostile text, that a command says, sends and
asks the adapter the same with and without the log, a log that cannot be opened, a log
that fails part way, a place git would track or cannot speak for, a link, a pipe and a
readable file where the log should be, the masked name of a serial device, which
failures stop the procedure and which are findings, and two invocations appending at
once.

The operator page is tested without a browser: which request gets which answer (paths,
methods, `Host`, other origins, requests that are not well formed, too long or never
finished), that no address but the loopback address is bound, the event stream from a
log as it is appended to, hostile text in a log reaching the stream as data on one
line, the limits on requests and streams, the day change, the end of a long log, and
the page's own text: no asset from elsewhere, nothing inline, no function that turns
text into markup, and the same characters escaped as on the command line. The page's
script is run in node (`src/watch/harness.js`) against a document on which anything
but text, a class and a hidden flag is an error: a command with no end in the log, a
stop that stays, run names such as `__proto__`, the day change, hostile text, and a
connection that is refused. Without node those tests say that they were skipped; in
CI, where `CI` is set, they fail instead.

The tool reaches a vehicle only through `obdkit_diag::Transport`, which takes a driver
`ReadRequest`, so the driver's list of read-only services already rules out every service
that writes, clears codes or changes a session. One test pins something narrower: it runs
every command over every PID, every data identifier, every status mask and a definitions
file with every identifier of every service, named one by one and by control unit, on
11-bit and 29-bit protocols. It records each request and checks that the tool sends only
the nine services it uses (01, 03, 07, 09, 0A, 19, 1A, 21, 22), service 19 only with
sub-function 02, no request over 7 bytes, and only OBD services to the functional
address. It also checks how many of each it sent, so nothing went unchecked.
