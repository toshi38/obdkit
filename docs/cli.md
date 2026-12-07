# The command-line tool (`obdkit`)

`obdkit` reads from a vehicle through an OBDLink adapter: OBD-II data and trouble codes,
UDS records and trouble codes from one control unit, and the values a definitions file
describes. It can listen on a CAN bus without transmitting, and it can read from control
units that speak a manufacturer framing on raw CAN, in a raw session whose sanction
comes from a file. Every one of those commands only reads, on layers that cannot send
anything else (`docs/driver.md`, `docs/diagnostics.md`).

One command can change a control unit: `write` with `--execute`, which runs the write
gate of the driver (`docs/write-gate.md`) for a listed operation. There is one
operation, a clear of the stored trouble codes of one control unit. See "Writing".
Nothing of it has been sent to a vehicle or to a real adapter.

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
| `listen [FILTER...]` | The frames on a raw CAN preset whose identifiers the filters name, into a capture file ("Listening") | None while listening. With `--prove-read-path`, OBD 01 PID 00 afterwards |
| `raw-read ENTRY READ...` | Blocks, identifiers and trouble codes of control units behind a manufacturer framing, as far as an entry of the sanctions file names them. Each answer is joined into one message and decoded as far as a public description gives its layout ("Raw reads") | OBD 09 (00, and 02 if a control unit lists it), then one raw frame for each read |
| `write OPERATION` | Without `--execute`, a dry run: the vehicle, one control unit, and what the operation would change, read twice and saved ("Writing") | A listen that sends nothing. UDS 22 and 19 to the one control unit, OBD 09 and 01 over the functional address. With `--execute --plan DIGEST`, after all of that and a typed confirmation, the one request of the operation, once: UDS 14 for `clear-stored-trouble-codes` |
| `resolve RECORD` | What a control unit holds, for an execute whose outcome was not recorded. It runs on the protocol of the record: `--protocol` is not needed, and another one than the record's is refused | The same listen and reads. Nothing that changes the vehicle |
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
| `--raw-protocol NAME` | For `listen`: the raw preset to listen on. Required. |
| `--everything` | For `listen`: every identifier of the preset's length, instead of filters. |
| `--frames COUNT`, `--duration MS` | For `listen`: stop after this many frames (1 to 32767) or after this time (100 to 600000), whichever comes first. Both are required. |
| `--capture-dir DIR` | For `listen`: the directory of the capture file. Default `local/captures`. |
| `--prove-read-path` | For `listen` and `raw-read`: send `01 00` to the OBD functional address after the listen, or after the raw session, and require an answer that proves the framing. |
| `--unproven-bit-rate` | For `listen`: no request of the tool proves the bit rate of the raw preset's bus (a medium speed preset, or a preset on another bus than `--protocol`). It is known from a public source. |
| `--sanctions FILE` | For `raw-read`: the sanctions file. Default `local/sanctions.json`. |
| `--session-limit S` | For `raw-read`: how long the raw session may last, 1 to 600 seconds. Default 5. |
| `--execute` | For `write`: send the request of the plan. Needs `--plan`, and a person at a terminal who can authenticate as this account. |
| `--plan DIGEST` | For `write --execute`: the digest a dry run printed, 64 hex digits. |
| `--session-log DIR` | The directory of the session log ("The session log"). Default `local/sessions`, or the environment variable `OBDKIT_SESSION_LOG`. |
| `--no-session-log` | Keep no session log. `OBDKIT_SESSION_LOG=off` does the same. |
| `--listen ADDRESS` | For `watch`: `127.0.0.1` and a port. Default `127.0.0.1:7837`. No other address is accepted. |
| `--json` | Print JSON instead of text. |
| `--show-identifiers` | Print VINs, serial numbers and the data of raw frames in full. |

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
send. `listen` and `raw-read` say what they will do in the same place, before the adapter
is told anything.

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

## Listening

```sh
cargo run --bin obdkit -- listen 01200021 18DAF100/1FFFFF00 --raw-protocol raw-hs-500-29bit --protocol hs-can-500 --frames 100 --duration 1000
```

`listen` puts the adapter in its receive-only mode on a raw preset
(`Adapter::listen`, `docs/driver.md`, "Listening on a raw preset") and keeps the frames
whose identifiers the filters name. While it listens the adapter transmits nothing and
acknowledges nothing.

| `--raw-protocol` | Bus |
| ---------------- | --- |
| `raw-hs-500-11bit` | High speed CAN (pins 6 and 14), 500 kbps, 11-bit identifiers (preset 31) |
| `raw-hs-500-29bit` | High speed CAN, 500 kbps, 29-bit identifiers (preset 32) |
| `raw-ms-125-11bit` | Medium speed CAN (pins 3 and 11), 125 kbps, 11-bit identifiers (preset 51) |
| `raw-ms-125-29bit` | Medium speed CAN, 125 kbps, 29-bit identifiers (preset 52) |

- **Filters.** One to eight, each an identifier (three hex digits, or eight) or
  `PATTERN/MASK`, which passes the identifiers that equal the pattern in the bits set
  in the mask. All are as long as the preset's identifiers. `--everything` passes every
  identifier of that length and is given instead of filters, never with them. On a busy
  bus it is more than the adapter can deliver, and on a bus with identifiers of both
  lengths it cannot return a capture (#113).
- **Limits.** `--frames` and `--duration` are both required, within the driver's
  limits. There is no listen without both.
- **`--protocol`** is required, although nothing is asked on it. The driver listens
  only with an ISO 15765 protocol selected, which it selects again afterwards: it is
  the preset the adapter is left on, and the one a restarted adapter comes back on.
- **Nothing is sent, unless asked.** With `--prove-read-path` the tool sends one
  request after the listen, `01 00` to the OBD functional address of `--protocol`, and
  requires an answer that proves the framing. Step 4 of `docs/first-vehicle.md` uses
  it: the answer shows that leaving gave the read path back. Without the flag the tool
  writes `no request is sent` before the listen and `Read path check: not made` in
  the report.
- **A bus whose bit rate no request proves.** A request of this tool proves the bit
  rate of one bus: the high speed bus, by an answer on a 500 kbit/s protocol. So a
  medium speed preset, whatever `--protocol` is, and a high speed preset with a
  `--protocol` on another bus or at another bit rate, are refused unless
  `--unproven-bit-rate` is given. The refusal is not about how the command was
  typed: it ends with exit code 1, starts `refused:`, and says that the flag is the
  statement of the person at the vehicle and not an option to add in order to get
  past it. With the flag the tool says the risk on standard error before the adapter
  is told to listen. Where the flag would not be true (a high speed preset with a
  500 kbit/s protocol) it is refused with exit code 2. `docs/first-vehicle.md` says
  when such a listen may be made.
- **Nothing is sent on the medium speed bus.** `--prove-read-path` with
  `--protocol ms-can-125` would send `01 00` there, and is refused the same way
  (`refused:`, exit code 1), with or without `--unproven-bit-rate`. After a listen on
  the medium speed bus with `--protocol hs-can-500` the request goes out on the high
  speed bus.
- Everything the driver would refuse about a listen (a filter of the other length,
  a pattern with bits outside its mask, nine filters, a limit out of range) is refused
  when the arguments are read, with exit code 2 and nothing opened.

```text
$ obdkit listen 01200021 18DAF100/1FFFFF00 --raw-protocol raw-hs-500-29bit --protocol hs-can-500 --frames 100 --duration 1000
Listened on raw-hs-500-29bit: raw high speed CAN (pins 6 and 14), 500 kbps, 29-bit identifiers, preset 32
Filters: 01200021, 18DAF100/1FFFFF00
4 frames, ended by the time limit (1000 ms; the frame limit was 100)
Identifiers heard
  01200021: 2 frames of 8 bytes
  18DAF110: 2 frames of 0 to 3 bytes
Frame data is not shown: it can hold identifiers. It is in the capture
Capture: local/captures/listen-20260115T101500123Z-raw-hs-500-29bit.raw.rec (raw: every frame in full. It stays under local/)
Read path check: not made. No request was sent (--prove-read-path makes it)
```

With `--json` the report has `raw_protocol`, `preset`, `filters`, `frame_limit`,
`time_limit_ms`, `frames`, `ended` (`frame-limit` or `time-limit`), `identifiers` (each
with `identifier`, `frames`, `shortest_bytes` and `longest_bytes`), `capture`,
`capture_written` and `read_path_check` (`made`, and when made `request`, `to`,
`framing_proven`, and `answered_by` or `error`; when asked for and not made,
`not_sent` with the reason). With `--show-identifiers` it also has `frame_data`: every
frame with `at_ms`, `identifier` and `data`.

**The capture file.** Every frame goes into a file of its own, whatever is printed:

- It is made in `local/captures`, or the directory of `--capture-dir`, as
  `listen-TIME-RAWPROTOCOL.raw.rec`, before the adapter is opened. A listen whose
  frames cannot be kept is not started: the command ends with exit code 1 and nothing
  opened.
- It is never written where git would track it. The directory has to be outside any
  git work tree or ignored by git, by the rule of the session log ("The session log"):
  git is asked, and if it cannot say, no capture is made. A rule that ignores the
  file's name does not count. The ending `.raw.rec` is the one of a raw recording,
  which git ignores wherever such a file lies, and the first line says that the file
  is raw, which the pre-commit hook and CI refuse in a tracked file
  (`tools/find-raw-recordings.sh`). The directory and the file are made for their
  owner only.
- It is text. The first line is `obdkit capture 1 raw`. Then the raw preset, the
  protocol that is selected again, each filter, both limits and the time the listen
  started, one line each. Then one line for each frame (`frame`, the milliseconds
  since the listen started as the host read the line, the identifier, the number of
  data bytes, the data as hex digits) and a last line `ended frame-limit` or
  `ended time-limit`. After a listen that failed, and after a command that failed
  before it listened (the adapter could not be opened, the protocol could not be
  selected, the process was told to stop), the last line is `failed` and the error as
  standard error has it, and there is no frame line: the driver returns no frame of a
  capture that failed.
- The frames are written when the listen has ended, not as they arrive (#144). If
  that write fails, they are lost. The report then says `Capture: NOT written, and
  the frames are lost`, the request of `--prove-read-path` is made all the same, and
  the command ends with exit code 1 and the `stop:` line.
- A capture is not a recording of the adapter: `obdkit-adapter scrub` does not read
  it, and no capture can be published (#81).

**When a listen fails** the command ends with exit code 1, nothing on standard output
and the `stop:` line. Two faults have their own wording: `adapter buffer full` (the
filters let through more than the adapter can deliver over its serial line, so the
remedy is narrower filters, where a listen may be repeated) and `CAN receive error`
(the sign of a bus at another bit rate). When the request of `--prove-read-path`
fails or is not answered as service 01 PID 00, the report is printed, with the capture
it names, and the command ends with exit code 1 and the `stop:` line.

## Raw reads

```sh
cargo run --bin obdkit -- raw-read ENTRY 50:block:FB --protocol hs-can-500
```

`raw-read ENTRY READ... --prove-read-path` is the form step 5b of
`docs/first-vehicle.md` uses.

`raw-read` reads from control units that do not speak ISO 15765-2 but a manufacturer
framing on raw CAN, in one raw session of the driver (`docs/driver.md`, "Raw
sessions"). The driver sends a raw frame only under a sanction, which names the raw
preset, the framing, the units, what may be read from each and where answers come
from, and it keeps none. The tool takes its sanctions from a file
(`docs/raw-can.md`, decision R3).

A `READ` names one read of one unit, with the numbers in hex digits:

| `READ` | What is read | The frame, for the P1 framing |
| ------ | ------------ | ----------------------------- |
| `UNIT:block:BB` | One data block | `CB UNIT B9 BB 00 00 00 00` |
| `UNIT:identifier:IIII` | The data of one identifier | `CD UNIT A6 II II 01 00 00` |
| `UNIT:trouble-codes` | The list of the unit's trouble codes | `CB UNIT AE 1B 00 00 00 00` |

The blocks the framing reads are `F0` (identification), `F5` (software part numbers),
`FB` (identity) and `FC` (configuration). No other sub-function of the trouble code
service can be named (`docs/raw-can.md`, section 5, and #119).

One to sixteen reads, none twice. The frames are the framing's layout from the public
descriptions cited in `docs/raw-can.md`, section 5. The driver builds them
(`Framing::read_request`), next to the read list it checks them against, and a test
there holds every frame it can build against that check: admitted exactly when the
read is on the list and the sanction names it. The driver checks each frame again,
against the session's sanction, before it writes anything.

What the command does, in this order:

1. **Before the adapter is opened.** The sanctions file is read and checked whole
   ("The sanctions file"). The entry `ENTRY` has to be in it, every read has to be one
   the entry names for its unit. The entry's raw preset and `--protocol` both have to
   be on the high speed bus at 500 kbit/s: a medium speed entry is refused with any
   protocol, `ms-can-125` among them, and so is any entry with a protocol on another
   bus or at another bit rate (`refused:`). Anything else ends the command with exit
   code 1, `Nothing was opened and nothing was sent`, and no `stop:` line.
2. **The vehicle.** With OBD service 09 on the functional address of `--protocol`,
   the tool asks which information types the control units support (`09 00`), and if
   one lists the vehicle identification number, asks for it (`09 02`). These are
   requests of the checked read path, and requests the driver sends before the framing
   is proven. What happens next depends on the entry:
   - An entry with a `vin`: every control unit that lists the number has to answer,
     and every number that is given has to be the entry's. A vehicle that gives
     another number from any control unit, a control unit that lists the number and
     does not give it, and a vehicle that offers none get no session.
   - An entry with `offers_no_vin`: a control unit has to answer, and none may list
     the number. If none answers `09 00`, the tool sends `01 00` and requires an
     answer that proves the framing: silence is what a vehicle gives whose control
     units answer on other identifiers than the protocol's, whatever they offer, so
     silence on both gets no session, and since that `01 00` is a proving request
     that was not answered, the command ends with the `stop:` line. Then **nothing
     identifies the vehicle**. The
     tool says `NOT identified`, which means that the vehicle was not held against
     the entry at all: that it is the one the entry was written for is the word of
     whoever named the entry. If a control unit does list the number, the entry is
     refused: an entry for such a vehicle has to carry it.
3. **The session.** The sanction handed to the driver names the reads of this command
   and nothing else of the entry: not its other units, blocks or identifiers. The
   driver hears the bus at the preset's bit rate first and refuses on silence.
4. **The reads**, one frame each, `--interval` apart, each with the frames heard in
   its response window. The first read that fails, or that is not answered by the
   addressed unit in the framing's form, is the last frame of the session: the reads
   after it are `not sent`. So is a read whose frames are not one whole message: the
   rest of that answer may still be on its way, and a frame sent now would have it in
   its response window.
5. **Leaving**, which selects `--protocol` again, and what the driver said about it.
6. **The request afterwards**, with `--prove-read-path`: `01 00` to the OBD
   functional address, which has to be answered with a proof of the framing. It shows
   that leaving gave the read path back, as after a listen. It is sent only after a
   session in which everything went as it must: after a failed or unanswered read, or
   a leave that was not confirmed, the procedure has stopped and nothing more is
   sent, and the report says `Read path check: not made` with the reason.

What is checked about the vehicle, and what is not:

- Checked: the number a vehicle gives over OBD service 09 on the bus of `--protocol`
  at the moment the command runs, against the entry.
- An answered request on the bus, in the same command, before the session: with a
  `vin` entry the answer that carries the number, with an `offers_no_vin` entry the
  answer to `09 00` or the proving answer to `01 00`. No session is entered on
  silence.
- Not checked: that the units named in the entry are what the entry's author took
  them to be, and anything about a vehicle that offers no number. The design (R3)
  has such a vehicle give its number through the framing in the first exchange of the
  session. The public descriptions put the number in the identity block, and one of
  them describes where. Reading it from there to hold a vehicle against an entry is
  not built (#139): the tool reports that block as a length and decodes nothing of
  it. `offers_no_vin` is the weaker form that is built.
- A raw session is entered only on the high speed bus at 500 kbit/s, with a protocol
  on that bus: it is the one bus whose bit rate an answered request of the tool
  proves. No request and no session goes to the medium speed bus, so no entry for a
  medium speed preset can be used (#141).

**The answer.** For each read the report has the identifiers the frames came from,
how many frames, and the length of each. The data of the frames is printed only with
`--show-identifiers`: a block can hold a serial number or a part number as text or as
binary. The report then says whether the read was **answered by the addressed unit in
the framing's form**, which is what step 5b of `docs/first-vehicle.md` takes as its
proof that the frame went out as written. The driver decides it
(`Framing::answer_start`), by the rule it joins by:

- every frame came from the identifier the entry gives for the unit;
- the first frame starts a message: by its first byte it is a message of one frame or
  the first frame of several, and a first frame of several has all eight bytes;
- behind its first byte it carries the unit address, the service plus `40`, and the
  block or the identifier that was asked for (for the trouble code list the
  sub-function, `1B`: every answer the sources show carries it);
- a message of one frame has every byte its first byte counts, and every one of the
  bytes above is among them. A byte that stands in the padding is not looked at.

A frame that continues or ends a message, a single frame that counts too few bytes
and a first frame that is cut short are not in form, whatever stands in them, and
stop the procedure like any answer that is not the one described.

**Joining.** The frames of an answer in the framing's form are put together into one
message by the driver, under the framing's rules (`Framing::join_answer`,
`docs/raw-can.md`, section 5, "Answers of the P1 framing"): `Joined: one message of N
bytes from M frames`. The driver returns one whole message or none. `Not joined:` with
the reason is printed for a frame that is missing, repeated or out of order, a frame
too short for its place, a second start before the end, frames behind the end, and an
answer whose last frame was not heard. Of that last case the report says what it can
be: the response window of 200 ms cut the answer off, the adapter did not pass on
every frame (neither is confirmed: #116), or the unit ends its answers in another way
than the public descriptions say (#145). Nothing of an answer that was not joined is
used, and the session sends nothing behind it. The request of `--prove-read-path`
then waits 500 ms, and says so on standard error, so that frames of that answer which
are still arriving are over before it is sent.

What joining cannot see is said in `docs/raw-can.md`: frames lost directly before the
last one, eight consecutive frames lost in a row, and two frames with the same
counter that changed places leave frames that fit the rules (#147). So the report
says, for each answer, whether anything in its layout tells a whole answer from a
shortened one:

- The identification block has a fixed length and is held against it.
- The configuration block is held against the checksum it is described to carry, and
  a block that fails it, or has no byte for it to sum, is `Not decoded:`. That
  catches a lost frame only if the bytes in it do not sum to nothing: a block that
  ends in a run of zero bytes fits its checksum at every length down to its last
  byte that is not zero. So the report says of a block whose checksum fits that this
  does not show it is whole, that lost bytes that sum to nothing are not seen, and
  that its length is not checked (`"length_checked": false`). The one source of the
  checksum also contradicts itself on it (`docs/raw-can.md`, section 5): on a unit
  where it does not hold, every read of the block is `Not decoded:`, a finding and
  not a stop.
- The identity block, the number of records of the software part number block and the
  data of an identifier have nothing of the kind. The report line says that the
  length `is not checked against anything: a frame lost from the answer shortens it
  without a sign`, and `--json` has `"length_checked": false`.
- A list of trouble codes that does not end with `00 00` is printed with the
  statement that it has no end marker and is not shown to be complete (`"end_marker":
  false`). An answer that holds no code and no end marker is `none`, with the
  statement that this is what the public description shows for a unit with none.
- One read of a block is therefore not a backup of it. A backup is two reads with the
  same bytes (`docs/write-gate.md`, G2.1), which the tool does not make.

**Decoding.** A joined message is read by the layout a public description gives for
it, and by nothing else (`docs/raw-can.md`, section 5):

| Read | What is printed |
| ---- | --------------- |
| `UNIT:trouble-codes` | `Trouble codes: none`, or each code as four hex digits. Whether the list has its end marker. If bytes follow the end of the list, how many |
| `UNIT:block:F0` | The part number and the diagnostic part number, each as its digits and three revision characters. Masked unless `--show-identifiers` |
| `UNIT:block:F5` | How many records, and of each the part number with its revision characters. Masked unless `--show-identifiers`, which also prints the four bytes behind each |
| `UNIT:block:FB` | The length. None of it is decoded, with or without `--show-identifiers`: the public descriptions put a vehicle identification number in it |
| `UNIT:block:FC` | The length, that its checksum fits its bytes (the second byte behind the block number is the sum of the bytes behind it, modulo 256, by one public source), and that this does not show the block to be whole. No meaning is given to any byte. With `--show-identifiers` the SHA-256 of the bytes behind the block number |
| `UNIT:identifier:IIII` | How many bytes of data. The bytes only with `--show-identifiers` |

- With `--show-identifiers` the bytes of every joined message are printed as well,
  under the `Joined:` line, and the frames as they were heard above it.
- `Not decoded:` with the reason is printed for a message that is not laid out as
  described: an identification block of another length, a part number with a byte
  that is not two decimal digits, a configuration block whose checksum does not fit,
  a list of trouble codes with a byte left over, a message that does not start with
  the answer to the read. Nothing is decoded from a part of it.
- No texts for trouble codes and no meaning of a configuration byte are in the tool
  (`docs/write-gate.md`, decision D7). They come from a meanings file the entry pins
  ("The meanings file"), and are printed under the layout's lines, marked as from
  that file.
- The digest of the configuration block is the same on every read of an unchanged
  block. That makes it a fingerprint of one vehicle's configuration, so it is printed
  only with `--show-identifiers`, stays under `local/` with the rest of such output,
  and is never posted. The checksum is a sum: it does not see bytes that changed
  places, lost bytes that sum to nothing, or a lost run of zero bytes.
- A **negative answer** (`7F`, the service that was asked, one byte) is named as one,
  with its code and no meaning for the code. It is not an answer in the framing's
  form, and ends the command as one that is not.

```text
$ obdkit raw-read example 50:block:FB 50:trouble-codes --protocol hs-can-500
Raw read under entry `example` of local/sanctions.json
Vehicle: its identification number over OBD service 09 is the one of the entry (ZZZ**************)
Raw session on raw-hs-500-29bit: raw high speed CAN (pins 6 and 14), 500 kbps, 29-bit identifiers, preset 32, framing volvo-p1, for at most 5 s
Bit rate check: the bus was heard
Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE
  3 frames from 01200021, of 8, 8, 4 bytes
  The data of the answer is not shown: it can hold identifiers
  Answered by the addressed unit in the framing's form: yes. The first frame carries the unit address 50, F9 (service B9 plus 40) and the block FB
  Joined: one message of 15 bytes from 3 frames
  Identity block: 13 bytes behind the block number. None of it is decoded: the public descriptions put a vehicle identification number in it. Its length is not checked against anything: a frame lost from the answer shortens it without a sign (#147)
Unit 50, the trouble codes: `CB 50 AE 1B 00 00 00 00` to 000FFFFE
  1 frame from 01200021, of 8 bytes
  The data of the answer is not shown: it can hold identifiers
  Answered by the addressed unit in the framing's form: yes. The first frame carries the unit address 50, EE (service AE plus 40)
  Joined: one message of 2 bytes from 1 frame
  Trouble codes: none
  The answer holds no code and no end marker (00 00), which is what the public description shows for a unit with none
Session closed: the adapter is back on hs-can-500
Read path check: not made (--prove-read-path makes it)
```

- **No frame heard** is reported as such, with the driver's caveat: it does not show
  that the unit was asked and stayed silent. Until an answer in the framing has shown
  that the adapter sends a frame as it is written (#116), the adapter may have put
  another frame on the bus, or dropped the answers.
- With `--json` the report has `sanctions_file`, `entry`, `vehicle` (`identified_by`:
  `obd-vin` with the masked `vin`, or `null`), `raw_protocol`, `preset`, `framing`,
  `session_limit_s`, `bus_heard`, `reads`, `session_closed` (`confirmed`, and
  `error`), `read_path_check` as for `listen`, and `interrupted`. Each read has
  `unit`, one of `block`, `identifier` and `trouble_codes`, `to`, `frame`,
  `answers_from`, and then `answers` (per
  identifier `frames` and `bytes`), `answered_in_form` and `form`, or `error`, or
  `"sent": false` with `not_sent`, the reason. An answer in the framing's form also
  has `message` (`joined`, and `bytes` or `not_joined`, the reason), and a joined one
  `decoded` (its `kind` and what the table above lists, masked the same way, with
  `length_checked`, `end_marker` or `checksum_fits` as said above) or `not_decoded`,
  the reason. A negative answer has `negative_answer` (`service`,
  `code`). With `--show-identifiers` a read also has `frame_data`, `message` has
  `data`, the data of an identifier is in `decoded` as `data`, and a configuration
  block has `sha256`.

How a raw read ends:

| What happened | Exit code | `stop:` line |
| ------------- | --------- | ------------ |
| Every read was answered by the addressed unit in the framing's form, joined and decoded, and leaving was confirmed. A length that nothing checks and a list without its end marker are said in the report and do not change this | 0 | No |
| An answer in the framing's form was not one whole message (`Not joined:`), or was whole and not laid out as described (`Not decoded:`) | 1, after the report | No. The frame went out as written, and the request of `--prove-read-path` is still sent. It is a finding about the answer |
| The file does not allow it, or the vehicle is not the entry's (steps 1 and 2) | 1 | No. Nothing was sent in a raw session |
| Under an `offers_no_vin` entry no control unit answered: neither `09 00` nor the proving `01 00` | 1 | Yes. Nothing was sent in a raw session |
| The adapter failed while the vehicle was asked (a CAN error, a restart, a timeout) | 1 | Yes |
| The driver did not enter the session: `refused: the raw session was not entered`, when nothing was heard on the bus or it did not take the sanction, or a fault while it set up. Nothing was sent | 1 | Yes |
| A read failed (a CAN error, an unexpected reply, a restart), or the driver refused its frame (the time limit) | 1, after the report | Yes |
| No frame was heard for a read, or the answer is not the addressed unit's in the framing's form | 1, after the report | Yes |
| Leaving was not confirmed. The adapter is then not as the driver believes. Said also when a read failed before it: both errors are on standard error, the read's first | 1, after the report | Yes |
| The request of `--prove-read-path` failed or did not prove the framing | 1, after the report | Yes |
| The process was told to stop ("Being told to stop") | 1, after the report if the session was entered | No, unless leaving was not confirmed |

### The sanctions file

`local/sanctions.json`, or the file of `--sanctions`. It is the owner's decision for
a vehicle, written down: which units of it may be read through a raw session, and what
of each. The values in this example are made up, apart from the request frame's layout
and the addresses the public sources of `docs/raw-can.md` give as examples:

```json
{
  "format": "obdkit-sanctions",
  "version": 1,
  "entries": [
    {
      "name": "example",
      "vehicle": { "vin": "ZZZFAKEFAKEFAKEZZ" },
      "raw_protocol": "raw-hs-500-29bit",
      "framing": "volvo-p1",
      "units": [
        {
          "address": "50",
          "answers_from": "01200021",
          "blocks": ["F0", "FB", "F5", "FC"],
          "identifiers": [{ "from": "0100", "to": "01FF" }],
          "trouble_codes": true
        }
      ]
    }
  ]
}
```

| Field | Meaning |
| ----- | ------- |
| `format` | `obdkit-sanctions`. |
| `version` | The whole number `1`. `1.0` is refused. |
| `entries` | The entries. Each has every field below. |
| `name` | What the command line names the entry by: 1 to 64 letters, digits, `-`, `_` and `.`. No name twice. A name is printed as it is, so seventeen letters and digits that could be a vehicle identification number are refused as a name. |
| `vehicle` | `{ "vin": "..." }` with the whole vehicle identification number, or `{ "offers_no_vin": true }` for a vehicle that gives none over OBD service 09. Nothing else. |
| `raw_protocol` | The raw preset, by the names of `--raw-protocol`. |
| `framing` | `volvo-p1`, the one framing the driver knows. |
| `units` | The units that may be addressed. No address twice. |
| `address` | The unit's address inside the framing, two hex digits. |
| `answers_from` | The one identifier the unit answers from, as long as the preset's identifiers. A frame from any other identifier fails the exchange it arrives in. |
| `blocks` | The blocks that may be read, two hex digits each: of `F0`, `F5`, `FB` and `FC`, the ones the framing reads. May be left out. |
| `identifiers` | The identifiers that may be read, as ranges `from` to `to`, four hex digits each. May be left out. |
| `trouble_codes` | Whether the list of the unit's trouble codes may be read. May be left out, which is `false`. |
| `meanings` | Optional. The meanings file that decodes this entry's answers, and its digest: `{ "file": "data/meanings.json", "sha256": "..." }` ("The meanings file"). Nothing else. |

The entry of step 5b of `docs/first-vehicle.md` names one block of one unit and
nothing else. An entry like the one above, with more of a unit named, is for after
that step has been shown on the vehicle.

This is what `UnitReads` of the driver holds, unit by unit, and nothing more:

- **What a file cannot say.** A field the format does not have is refused wherever it
  stands, and so is a field given twice. There is no field for a frame given by its
  bytes, for a service, for the identifier to transmit on, or for starting on a bus
  where nothing is heard. In the driver, whole frames that belong to no framing and
  the override for a silent bus exist only with the cargo feature `bench` (decisions
  R4 and R5). The tool is built without it, has no feature of its own, and its code
  names neither function.
- **The driver decides what a sanction may name.** Each entry is given to the driver
  as a sanction when the file is read, and what the driver refuses there refuses the
  file: a block that is not on the framing's read list (the block the public
  descriptions name a serial number among them), identifiers whose first byte
  is a service of the framing, a range that holds nothing, a unit with nothing to
  read, a unit named twice, a framing on a preset it is not defined on. So a file
  cannot grant more than the framing's read list, and the list is kept in one place.
- **Names.** An entry name is printed and logged as it is given, on the command line
  and in the file, so it must not hold a vehicle identification number or any other
  identifier. The tool refuses only a name that is exactly shaped like such a number.
- **Where it lies.** The file holds a vehicle identification number. It is read only
  where git does not track it (outside a git work tree, or ignored by git, asked as
  for the session log), and only if it is a regular file of at most 1 MiB. A link is
  refused, and the file is opened without following one: whether git tracks the file
  is asked for its name, and a name git ignores must not lead to a file it tracks. An
  error about the file names a field or an entry and never quotes a value.
- The tool reads the file and never writes it.

### The meanings file

Texts for a unit's trouble codes and the meaning of the bytes of the identity and the
configuration block are not tracked (`docs/write-gate.md`, decision D7): the public
descriptions that give them took them from a factory tool. The operator keeps them in
a meanings file under `local/data/`, which git ignores, and an entry of the sanctions
file pins it:

```json
"meanings": {
  "file": "data/meanings.json",
  "sha256": "64 hex digits in lower case"
}
```

- `file` is relative to the directory of the sanctions file, so with the default
  sanctions file it names `local/data/meanings.json`. It may not be absolute or hold
  `..` or `.`.
- `sha256` is the SHA-256 of the file's bytes, written by the operator after reading
  the file through (`shasum -a 256 local/data/meanings.json`). It is what makes the
  tool use exactly the file that was vetted: a file whose bytes do not have that digest
  is refused, and the error does not print the digest the file has.
- **Before the adapter is opened**, when the entry is planned: the file is refused if
  it is not there, if git would track it (asked for its name, and again for where it
  lies after every link on the way to it, so a directory that is a link into the
  tracked tree is refused), if it is a link, not a regular file or more than 4 MiB, if
  its digest is not the pinned one (checked before anything of it is read as JSON), if
  it is not UTF-8, and if anything in it is not as below. Each ends the command with
  exit code 1, `Nothing was opened and nothing was sent`, and no `stop:` line.
- The tool reads the file and never writes it, and neither the file nor its digest is
  tracked. An agent never writes or edits the file or its pin.
- Nothing in the file reaches what is sent. It has no field for a read, a frame, a
  service or an identifier to send on. Which reads are made is the sanctions file's,
  and the frames are the driver's (`docs/raw-can.md`, section 5). With and without a
  meanings file the same frames go out.

The format, with made-up values only:

```json
{
  "format": "obdkit-raw-meanings",
  "version": 1,
  "title": "Made-up meanings",
  "sources": {
    "notes": {
      "name": "The operator's notes",
      "reference": "where to find them",
      "licence": "the licence they are under",
      "retrieved": "2026-01-02",
      "note": "optional"
    }
  },
  "framing": "volvo-p1",
  "units": [
    {
      "address": "50",
      "trouble_codes": [
        { "code": "E003", "text": "Made-up fault",
          "provenance": { "source": "notes", "verification": "unverified" } }
      ],
      "blocks": [
        {
          "block": "FC",
          "length": 40,
          "provenance": { "source": "notes", "verification": "unverified" },
          "fields": [
            { "name": "Made-up option", "byte": 2,
              "values": { "00": "Made-up absent", "01": "Made-up fitted" },
              "provenance": { "source": "notes", "verification": "unverified" } },
            { "name": "Made-up level", "byte": 3, "mask": "F0",
              "values": { "00": "Made-up low", "01": "Made-up high" },
              "provenance": { "source": "notes", "verification": "unverified" } },
            { "name": "Made-up count", "byte": 4,
              "provenance": { "source": "notes", "verification": "unverified" } },
            { "name": "Made-up code", "byte": 5, "identifier": true,
              "provenance": { "source": "notes", "verification": "unverified" } }
          ]
        }
      ]
    }
  ]
}
```

| Field | Meaning |
| ----- | ------- |
| `format`, `version` | `obdkit-raw-meanings` and the whole number `1`. |
| `title` | What the file covers, for people. |
| `sources` | At least one source, by a key: `name`, `reference`, `licence`, `retrieved` (`YYYY-MM-DD`), and an optional `note`. |
| `framing` | `volvo-p1`. It has to be the framing of the entry that pins the file. |
| `units` | Per unit address (two hex digits, once each): `trouble_codes`, `blocks`, or both. |
| `trouble_codes` | Each `code` (four hex digits, not `0000`, once per unit) with its `text`. |
| `blocks` | `FB` (identity) or `FC` (configuration), once per unit, with its `length` (the bytes behind the block number, 1 to 1024) and at least one field. |
| `fields` | Each a `name` (once per block), the `byte` it is in, counted from the first byte behind the block number as the report counts, an optional `mask` (two hex digits, bits next to each other, `FF` if left out), optional `values` (two hex digits of the field's value, shifted down to its lowest bit, each with its meaning) and `identifier` (`true` or `false`, `false` if left out). No two fields of a block share a bit, and every field lies inside the block. |
| `provenance` | On every code, every block and every field: the key of a `source`, `verification` (`unverified` or `observed-on-vehicle`), and an optional `note`. An entry without it is refused. |

As a definitions file is (`docs/definitions.md`): a field the format does not have is
refused wherever it stands, and so is a field given twice. A text, a name, a title, a
note and a meaning may not hold a control character, a line or paragraph separator or
a character that changes the direction of text, may not be blank, and has at most 200
characters. The key of a source is held to the rule for identifiers, which also
refuses format characters. An error names the place in the file and quotes no text of
it.

**What is printed.** The layout's lines come first and are the same as without the
file; the raw bytes stay the evidence, printed as before only with
`--show-identifiers`. The file's lines follow, each marked as from it, with the
source and verification of each entry:

```text
  Trouble codes: E003, 0C15
  From local/data/meanings.json, the pinned file (not from this tool):
    E003: Made-up fault [source `notes`, unverified]
    0C15: the file has no text for it
```

```text
  Configuration block: 40 bytes behind the block number. ...
  From local/data/meanings.json, the pinned file (not from this tool): block FC as 40 bytes behind the block number, the length of this one [source `notes`, unverified]
    Byte 2: Made-up option = 01: Made-up fitted [source `notes`, unverified]
    Byte 3, bits 4 to 7: Made-up level = 01: Made-up high [source `notes`, unverified]
    Byte 4: Made-up count = 2A [source `notes`, unverified]
    Byte 5: Made-up code: withheld, it can be an identifier
```

- A field is printed as its value in hex digits and its meaning. A value the file gives
  no meaning is said to be one (`, which the file gives no meaning`), and a field
  without `values` is its value alone.
- **Identifiers.** A field with `"identifier": true` is withheld unless
  `--show-identifiers`, and so is every field of the identity block whatever the file
  says of it: the public descriptions put a vehicle identification number in that
  block. Trouble code texts and fields that are not identifiers are printed without
  it.
- **The length.** A block is decoded by the file only if it has exactly the length the
  file gives. Otherwise the report says `Not decoded by local/data/meanings.json:` with
  both lengths, and nothing of the block is decoded by the file. Like `Not decoded:`
  that is a finding about the answer: exit code 1 after the report, no `stop:` line,
  and the request of `--prove-read-path` is still sent. The layout's lines stand, and
  the layout's statement that nothing checks the block's length stays as it is: the
  file's length is a check against the file, which is the operator's.
- The file is asked only about an answer that its layout has read. An answer that is
  not joined or not decoded is reported as before, and the file adds nothing to it. A
  read the file says nothing of has the line `local/data/meanings.json gives no meaning
  for this read`.
- The file decides nothing about the procedure of `docs/first-vehicle.md`: what stops
  it, and what a finding is, are the same with and without it.
- With `--json` the report has `meanings_file` (the file, or `null`), and a decoded
  answer has `local`: its `file`, and `kind` `trouble_code_texts` (with `codes`, each
  `code`, `text` or `null`, `source` and `verification`), `block_fields` (with `block`,
  `length`, `length_fits_the_file`, `source`, `verification` and `fields`, each `name`,
  `byte`, `mask`, then `value` and `meaning` or `"withheld": true`, `source` and
  `verification`) or `nothing`; or `not_decoded` with the reason.

## Writing

`write` and `resolve` are the write gate of `docs/write-gate.md` on the command
line. The gate itself, with every check and the one function that sends, is in the
driver (`obdkit_stn::write`). The tool gives it a record store, the person at the
terminal and the computer's power state, prints what it found and turns its outcome
into an exit status. It builds no request.

**None of it has been sent to a vehicle or to a real adapter**, and as the tool is
built it writes to no control unit: the operation's list of unit types is empty
(`docs/write-gate.md`, G4.3). A write is not part of the first connection to a
vehicle. It comes after the whole of `docs/first-vehicle.md` on that vehicle.

```sh
cargo run --bin obdkit -- write clear-stored-trouble-codes --request 7E0 --response 7E8 --protocol hs-can-500
```

**A dry run** (no `--execute`) listens for a second tester, identifies the vehicle
and the one control unit, reads what the operation would erase, twice, and saves it,
checks the adapter's voltage (five readings over five seconds), the voltage and the
speed that control units report, the unit's session and this computer's power, and
prints the plan. It sends nothing that changes the vehicle. The report has:

- the vehicle, by the last six characters of its identification number, and where
  the number was read from;
- the control unit: its identifiers, its part, software and hardware numbers, that
  it reports a serial number (never the number), and whether its type is on the
  operation's list. A number is printed as hex digits, and as text as well only
  when it is at most 32 letters, digits, spaces, dots, underscores and hyphens:
  text from a control unit is data, and is not printed as it came;
- the bytes that would be sent, in full, and to which identifier;
- what was read: every trouble code with its status in words, how many records were
  saved with them, and the length and SHA-256 of the saved value. Bytes read from the
  vehicle are in the record, not on the terminal;
- what is expected after, the voltages, the speed, the computer's power;
- what the operation costs, what a dry run cannot show, and where each byte and rule
  comes from;
- the tool's version and commit, the record's directory and the plan digest;
- the command that executes the plan, as it is run from the root of the checkout,
  or why the plan cannot be executed.

Each dry run has a digest of its own, also when the unit has not changed: a random
value drawn for the dry run is part of it.

**An execute** takes the digest of a dry run:

```
cargo run -q --bin obdkit -- write clear-stored-trouble-codes --request 7E0 --response 7E8 --protocol hs-can-500 --execute --plan DIGEST
```

It does everything a dry run does again, and goes on only if the digest of what it
read equals the one given, the record of that dry run is in the vehicle's directory
of the store with its chain of hashes whole, the digest has not been used, and the
record has been copied to the mirror and compared. Then the operating system
authenticates the person and the tool asks for the confirmation. After that the
driver makes every check again that can have changed while the person typed (the
listen for a second tester, the session, the voltages, the speed, this computer's
power, the value), records its intent, reads the voltage, sends the request once,
reads the value back and says what happened.

**The confirmation.** Three things stand before a write, and each is said here as
far as it goes:

- **A terminal.** The tool refuses with `standard input is not a terminal` and exit
  10 unless standard input and standard error are a terminal. That stops piped and
  redirected input and a tool that is started without a terminal. It does not stop
  a program that gives the tool a pseudo-terminal of its own.
- **Authentication by the operating system.** The tool runs `/usr/bin/sudo -k`,
  then `/usr/bin/sudo -k -n -v` to find out that sudo would ask, then
  `/usr/bin/sudo -k -v` with the terminal attached, which asks for the password of
  the account (or what the system has in its place), and `/usr/bin/sudo -k` again.
  Nothing is run as root and nothing sudo prints is read. With `-k`, sudo's manual
  says, a call that may need a password ignores the cached credentials and does
  not update them, so the asking call keeps no authentication; the last `-k` is for
  a sudo that does not do as its manual says. The first `-k` ends the person's own
  sudo session in that terminal: their next `sudo` there asks again. An account
  that sudo lets through unasked, one that may not use sudo and a system without
  `/usr/bin/sudo` are refused, each with its reason. This shows that someone who
  can authenticate as the account was at the terminal. It does not stop a program
  that has the password. Where sudo takes a fingerprint in place of the password
  (on macOS, `pam_tid` in its configuration), a program that gives the tool a
  pseudo-terminal needs no password at all, only a person who touches the sensor
  when the system asks: a prompt that person did not start, and may take for
  another one. Whether the probe `sudo -k -n -v` itself brings that prompt up is
  to be seen on a machine set up so (#150).
- **The typed line**: the operation name, a space and the last six characters of
  the vehicle identification number. What was typed before the question appeared
  is discarded first (`tcflush`, through the `nix` crate, which the serial port
  already brings in), and the question does not hold the line in one piece.

There is no option, no environment variable and no file that supplies any of the
three or stands in for `--execute`. The operator page shows that the tool waits and
has nothing that confirms (#135).

How a write command ends:

| Exit code | Outcome | Meaning |
| --------- | ------- | ------- |
| 0 | a completed dry run, `VERIFIED`, `RESOLVED` | The plan can be executed. The write was confirmed and read back as expected. `resolve` read the value. A dry run does not end with 0 while the operation's list of unit types is empty: every plan is then one that cannot be executed, and ends with 10. |
| 10 | `REFUSED` | Nothing was sent that changes the vehicle. The reason is printed and recorded. Also a dry run whose plan cannot be executed: a unit type that is not on the operation's list, or a tool that was not built from a commit with unchanged sources. |
| 11 | `REJECTED` | The control unit answered the write with a negative response. The read back says what it holds. |
| 12 | `MISMATCH` | The control unit confirmed the write and the value read back is not the expected one: it holds what it held, or codes are stored again. |
| 13 | `UNKNOWN` | The request may have been sent and the answer does not say what happened. The unit is given its whole limit (30 seconds for a clear) before the value is read back, twice. The report says what it holds, if it could be read. When the unit's own last frame asked for more time, or the adapter stopped listening in a way of its own (no prompt, a restart, a protocol search, an error message), an unchanged value is read too soon to be an outcome: the report says to leave the vehicle for some minutes and then run `resolve`, and the vehicle stays blocked until then. Also a `resolve` that could not read the value. Ends with the `stop:` line. |
| 14 | any | The record of the attempt could not be kept whole. The report says what happened, and standard error says which record failed. Ends with the `stop:` line. |

Nothing is sent a second time after any of them, and a digest is used up by the
first execute that records its intent. Another attempt starts with another dry run.
A tool whose driver was built with the cargo feature `bench` does not execute.

**`resolve RECORD`** is for an execute whose outcome is not known and could not be
read back, or was read back unchanged while the unit may still have been at work on
it, or that never recorded one (a crash, a power loss). Until it has run,
every write command for that vehicle is refused, a dry run included. `RECORD` is
the directory of that execute, which its report names. `resolve` listens,
identifies the vehicle and the unit, reads the value back, records what it found
in its own record, and never repeats or completes the write. It reads on the
protocol the record names.

Reports and errors of `write` and `resolve`, on standard output, on standard error
and in the session log, name a path in the checkout from its root
(`local/writes/...`), as the commands they print are run, and not as the system
names it, which would show the home directory. A path outside the checkout, such as
a mirror, is shown as the system names it.

Told to stop (Ctrl-C, a termination, a hang-up), a write command runs to its end,
so that a write that was started has its outcome read back and recorded.

While an execute runs, the tool keeps the computer awake with `/usr/bin/caffeinate`
on macOS and `/usr/bin/systemd-inhibit` on Linux, started in a process group of its
own, checked to be still running a moment later, and ended with its group. That
prevents idle sleep. It does not prevent the sleep of a laptop whose lid is closed
while it runs on its battery: keep the lid open.

### The record store

One place: `writes` under the `local/` of the checkout the tool was built from.
It has no option, and the directory the tool is run in does not matter. The
vehicle's entry names the store, and another place is refused. In it:

- `index.json` names each vehicle's directory, `vehicle-` and sixteen random hex
  digits drawn when the vehicle is first seen. No path derives from an
  identification number. Only this user can read it.
- Under a vehicle's directory, one directory per attempt,
  `<UTC time>-<operation>-<kind>`, with `log.jsonl`: one record per line, written
  and flushed to disk before the step it describes goes on, each holding the
  SHA-256 of the line before it. The log starts with the adapter (its serial number
  masked), its firmware, the protocol and the tool, and has every request and
  answer of the sequence with its bytes, the identification in full, every voltage
  reading, the plan and its digest, the intent, the outcome and the text that was
  shown.
- For a dry run also `before.bin`, the saved value; `before.json`, what it is, its
  length and its SHA-256; and `report.txt`. The log line that reports the save holds
  that SHA-256.
- `used/<digest>` in the vehicle's directory marks a digest that an execute was
  started with. What `resolve` found is a line in the log of its own attempt.
- An attempt that ended before the vehicle was known is under `unidentified`.

What the store holds against, and what it does not:

- A changed line, a line taken out of the middle of a log and a line put in show
  in the chain of hashes, and such a record is not used.
- Lines taken off the end of a log, a record deleted whole and a file that says a
  write was resolved do not lift the block on a vehicle: every mark of a used
  digest needs an execute record with its intent and an outcome, or a line of a
  `resolve`, and blocks without one.
- A last line that was never finished is taken as not there, so a write that was
  interrupted is one `resolve` can read.
- A deleted `index.json` does not lift it either: a store that has a vehicle's
  directory and no index is refused, whatever the command, so a vehicle cannot get
  a second directory free of the block of its first. The index is made as a new
  file and written while `index.lock` is locked, so two first runs at once both
  keep their entry.
- A record is not read through a link, a vehicle's directory that is a link is
  refused in the store and in the mirror, and the mirror is compared with the store
  after every link in both paths has been followed.
- Someone who removes a mark as well, rewrites the index so that a vehicle points
  at another directory, or writes a whole log with a chain of their own, is not
  stopped by anything here. Neither is someone who builds the tool from another
  checkout, which has another `local/`.

The store holds identifiers in full and bytes read from a vehicle. It is made only
where git does not track it, by the rule the session log uses, with files only this
user can read. The tool never deletes or changes a record. The mirror is a second
directory, named in the vehicle's entry, outside the store: before an execute sends
anything, the dry run's record is copied there, read back and compared.

### The vehicles file

`vehicles.yaml` in the same `local/` is the list of vehicles a checkout is used
with. A vehicle may be written to only when its entry says so, by its full
identification number (`docs/write-gate.md`, G4.8). The entry is written by hand,
and the file is read only where git does not track it:

```yaml
vehicles:
  - make: Example
    vin: ZZZEXAMPLEZZZZZZZ
    writes:
      store: writes
      mirror: /Volumes/backup/obdkit-writes
      units:
        - request: 7E0
          serial: ABC123
```

- `writes` lists the vehicle as one that may be written to. Without it, every write
  command for the vehicle is refused.
- `store` is where its records are kept: `writes`, taken from `local/`. Any other
  place is refused.
- `mirror` is the second place. Without it nothing is executed.
- `units` names, for a control unit that reports a serial number, that number
  (`serial` as text, or `serial_hex` as hex digits). A unit that reports one and is
  not named with it is refused, so that a unit moved from another vehicle is
  noticed. There is no way to say "any unit".
- The entry of a vehicle that is written to may have the keys `make`, `model`,
  `year`, `engine`, `name`, `notes`, `vin` and `writes`. Another key is refused, so
  that a misspelt `writes` or `vin` does not pass as nothing.

The tool reads the block style shown here: mappings and lists by indentation, one
value per line, comments. Anything else YAML allows is refused with its line number.

## Being told to stop

A signal ends a process where it stands. In the middle of a raw session that would
leave the adapter a node that acknowledges every frame on the bus, with a raw preset
stored, and in the middle of a listen it would leave the adapter monitoring. So
`listen` and `raw-read` take SIGINT (Ctrl-C), SIGTERM and SIGHUP themselves, from
before the adapter is opened:

- The tool says at once, on standard error, that it was told to stop and what it will
  do.
- `raw-read` sends no further frame and no request, leaves the session as it always
  does, prints its report with `not sent: the command was interrupted` for the reads
  that were left, and ends with exit code 1 and `interrupted:`. Told to stop before
  the session, it enters none.
- `listen` cannot end a listen early: the driver has no way to (#144). The listen
  runs to its frame or time limit, which can be ten minutes, the adapter is then put
  back on its protocol, the frames are kept, and nothing is sent after it, the
  request of `--prove-read-path` included. Told to stop before the listen, it does
  not start one.
- An interrupted command has not shown what its step must show. It has no `stop:`
  line unless something failed as well: the adapter was left in order.

What this does not cover: SIGKILL, a crash of the tool, a terminal or a computer that
goes away with the process, and a cable that is pulled. After any of those during a
`listen` or a `raw-read`, and whenever one of the two ended without its last lines:
**pull the adapter out of the diagnostic connector, plug it in again, and run `obdkit
adapter` before anything else.** Unplugged, the adapter has no bus and loses its
power, and the next command initialises it from a reset. A `raw-read` that was killed
after its first frame otherwise leaves the adapter acknowledging frames on the
vehicle's bus until it loses power, and both leave a raw preset stored (#97, #120).

The other commands do not take signals: a request is one line to the adapter and one
answer, and the next command initialises the adapter again.

## A build for the bench

The driver has a cargo feature, `bench`, with which a raw session can be given whole
frames that belong to no framing and can start on a bus where nothing is heard
(`docs/driver.md`, "Raw sessions"). `obdkit` has no such feature and asks the driver
for neither. A build of `obdkit` in which the driver has the feature all the same (a
workspace build with features, `--features obdkit-stn/bench`) says so first, on
standard error, on every run, `--help` included:

```text
obdkit: THIS IS A BUILD FOR THE BENCH: the driver was built with its cargo feature `bench`. Never use it on a vehicle. Build the tool without that feature.
```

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
| `listen` | A listen has ended | `raw_protocol`, `filters`, then `frames`, `ended`, `capture` and `capture_written`, or `error`. `text` |
| `raw-session` | A raw session was entered, was not entered, or was left | `stage` (`entered`, `not-entered`, `closed`), `text`, and for `closed` `confirmed` |
| `raw-exchange` | One read of a raw session has ended | `to`, `frame`, `answers_from`, `in_form`, `read_whole` (in the framing's form, joined into one message and decoded), `text` (the lines of the report for this read, with what was decoded, masked as the log masks) |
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
- The request after a listen and the requests that ask a vehicle for its
  identification number are ordinary `request` events.

**The log holds what standard output and standard error hold under the same
options, and nothing else of what was read.** Identifiers are masked in it unless
`--show-identifiers` is given, by the same functions ("Privacy"): the serial number of
the adapter, every answer (masked as a message is wherever it is printed), every
error, and of a listen and a raw read the counts, identifiers and lengths and no
frame's data. The value of `--port` among the arguments is masked more than an error on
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
  vehicle was connected, and `obdkit-adapter`, which runs step 2 and the scenarios of
  steps 4 and 5, writes no log (#127).
- Every command, newest first, with its requests and answers, refusals and their
  reasons, the lines about the proving read, a listen and each step of a raw session
  as the log has them, the report as text, and how it ended. For each read of a raw
  session that is the text of the report: the frames as counts, whether the answer
  was in the framing's form, the joined message as a length, and what was decoded,
  masked as the log masks it (no digest, no part number and no byte of data unless
  the command had `--show-identifiers`). A read whose answer was not joined or not decoded is
  marked like an error.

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

The skill has a hard rule for writes: an agent may run the dry run of a write and
show its report, and never the execute. It gives the operator the command the dry
run printed, for them to type. The tool holds that rule itself: the confirmation of
an execute needs a terminal and the operating system's authentication of the person
("Writing"), so a command run by an agent without a terminal is refused, and one
that makes itself a terminal still does not hold the account's password. The
skill forbids both. The page has no way to give a confirmation (#135). A server that holds the adapter open across commands is a later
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
| What a driver error quotes of the adapter: an unexpected reply to any command (a request, a setting, the serial number command), a damaged frame, a flow control frame, the reply to a long request | Withheld by the driver's own error, which prints how many lines and characters it left out (`<withheld: 1 line, 27 characters>`). The command the driver wrote, the driver's own words, and a line that is only one of the adapter's messages (`NO DATA`, `CAN ERROR` and the other fault messages, `OK`, `?`) are printed. With `--show-identifiers` the quote is printed between backticks |
| An error of a kind the tool does not know | Its text is withheld: the error says so |
| A frame heard by `listen` | Its data is not printed. Per identifier: how many frames, and the shortest and the longest. With `--show-identifiers` every frame with its data |
| The capture file of `listen` | Every frame in full, always. It is raw: it is made only where git does not track it, and stays under `local/captures` |
| A frame of an answer in `raw-read` | Its data is not printed. Per identifier: how many frames and the length of each, and whether the first frame carries what the framing's form asks for. With `--show-identifiers` every frame with its data |
| The message joined from an answer in `raw-read` | Its length. With `--show-identifiers` its bytes |
| The vehicle identification number in `write` and `resolve` | Its last six characters, in the report, on standard error and in the session log. `--show-identifiers` does not apply to these commands |
| A control unit's serial number in `write` and `resolve` | That the unit reports one. Never the number |
| What `write` and `resolve` read from a vehicle | Decoded: trouble codes with their status, counts, a length and a SHA-256. Part, software and hardware numbers are printed. The bytes are in the record |
| The record store of `write` | Everything in full, always, but the adapter's serial number: it is made only where git does not track it, and no path in it derives from a vehicle identification number |
| A part, software or hardware number in `write` | Hex digits, and as text only when it is short and plain (at most 32 letters, digits, spaces, dots, underscores, hyphens) |
| A part number in `raw-read` (identification block, software part number block) | `*` for each digit and each revision character. The four bytes behind a software part number are not printed. In full with `--show-identifiers` |
| The identity block in `raw-read` | Its length, and nothing of it: the public descriptions put a vehicle identification number in it |
| The configuration block in `raw-read` | Its length, whether its checksum fits, and that its length is not checked. The SHA-256 of its bytes only with `--show-identifiers`: it is the same on every read of an unchanged block, so it stands for one vehicle's configuration. It stays under `local/` and is never posted |
| A trouble code in `raw-read` | Printed. A code names a fault and no vehicle |
| The data of an identifier in `raw-read` | How many bytes. No byte without `--show-identifiers`: no rule for text finds an identifier that is binary, split by a zero byte or a line end, shorter than eight characters, or two bytes to a character |
| A trouble code text from the meanings file in `raw-read` | Printed, with its source and verification. A text names a fault and no vehicle |
| A field of a block from the meanings file in `raw-read` | Its value and meaning, with its source and verification. Withheld unless `--show-identifiers` if the file marks it an identifier, and every field of the identity block, whatever the file says |
| A reason for `Not joined:` or `Not decoded:` in `raw-read` | Printed. It holds counts, places and the first byte of a frame, and no data of the answer |
| The session log | What standard output and standard error hold under the same options, masked by the rows above: the adapter's serial number, a `--port` path among the arguments, every answer as a message, every error. In full only with `--show-identifiers` |
| The operator page (`watch`) | What the session log holds, and nothing else. It is served on the loopback address only |

A message is masked by its first bytes wherever it is printed: as a record, among the
messages set aside, or quoted in an error. The world manufacturer identifier of a VIN is
the one exception to masking a whole identifier: it names the maker and no vehicle.

The driver writes a request as `STPX h:7E0, d:22F190`, and that command is what an error
names. No reply is quoted on the strength of its command: a reply that was not understood
can hold frames from the bus whatever was asked, a reply to a setting included. The driver
holds what it quotes in a type that withholds it when the error is printed (`Detail`, see
"What an error prints" in `docs/driver.md`), so the tool prints the error as the driver
words it and adds a note when something was withheld:

```text
error: `STPX h:7E0, d:22F190`: unexpected reply: <withheld: 1 line, 27 characters> | NO DATA (what the adapter printed is withheld: it can hold identifiers, --show-identifiers prints it)
```

A driver error that quotes nothing of the adapter (a CAN error, a timeout, a refused
request, a frame from an identifier outside the target, a consecutive frame out of order)
is printed as it is.

```text
$ obdkit obd-info --protocol hs-can-500
...
Vehicle identification number
  7E8: ZZZ**************
...
note: identifiers are masked (VINs, serial numbers, and text in records that may be one). --show-identifiers prints them in full.
```

A frame from a raw bus is held to a stricter rule than a record: none of its data is
printed, text or not. A record is the answer to a request for one thing, and the
rule for runs of text is a guess about what that thing is. A frame heard by a listen
is whatever a unit broadcasts, and the frames of an answer in a manufacturer framing
carry a message in pieces: an identifier can stand in either as binary, split over
frames, where no rule for text finds it. The same holds once the frames of an answer
are joined: of the message, only its length and what a cited layout names are
printed, with part numbers masked, and no byte of it otherwise. What says something
about the bus without saying anything about the vehicle is printed: the identifiers,
the counts and the lengths. A request frame of `raw-read` is printed in full: it
holds an address and a block or identifier number from the sanctions file and nothing
that was received.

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
- Fields of the configuration block that the meanings file does not mark as
  identifiers, and trouble code texts. The tool cannot tell what a byte holds beyond
  what the file says of it. Taken together, the fields of a configuration block
  describe one vehicle's equipment as its digest does: output that holds them stays
  under `local/` like the rest, and is not posted.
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
| 10, 11, 12, 13, 14 | A write command that was refused, rejected by the control unit, confirmed with another value read back, whose outcome is not known, or whose record could not be kept ("Writing"). |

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
- For `listen`: every failure of the listen (a fault such as `adapter buffer full` or
  `CAN receive error`, a frame outside the filters, a line that is no frame, a
  restart, a timeout), and a request of `--prove-read-path` that fails or does not
  prove the framing. For `raw-read`: the adapter failing while the vehicle is asked, a
  session the driver did not enter (nothing heard on the bus among it), a read that
  failed or that the driver refused, a read that was not answered by the addressed
  unit in the framing's form (no frame heard among it), a leave that was not
  confirmed, and a request of `--prove-read-path` that fails or does not prove the
  framing. For `listen` also frames that could not be written to the capture. These
  are steps 4 and 5 of the procedure, where any error stops.
- It is not written for what the procedure calls findings: a control unit that does
  not support a service or answers with an error, a request nobody answers once the
  framing is proven or that needs no proof (`obd-info`, permanent trouble codes), a
  report with failed reads, a definitions file that was refused, arguments that do
  not parse, a capture file that cannot be made, a sanctions file that was refused,
  a read the sanctions file does not name, and a vehicle that is not the one of the
  entry. Nothing is sent in a raw session in any of the last three. Nor for an answer
  of `raw-read` in the framing's form that could not be put together or decoded: the
  first frame has shown that the request went out as written. Nor is it written
  for a `listen` that is `refused:` because no request proves the bit rate of its bus,
  where nothing was opened, or for a command that was told to stop and left the
  adapter in order.
- The hints in the messages for a restart and a timeout (run it again, check
  `--port` and `--baud`) are worded for an adapter with no vehicle on it and say that
  on a vehicle the procedure stops. The line is the same whatever the hint says.
- A write is not a step of the procedure. A `write` or `resolve` that ends with exit
  13 or 14 ends with a `stop:` line that names the write:

  ```text
  stop: the answer to this write, or its record, is not whole. Nothing more is sent to the vehicle and no write is run again until a person has read the report and the record, and, if the report says the write has no outcome, `obdkit resolve` has read the control unit back.
  ```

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

Nothing in this tool has run against a vehicle, a control unit or a real bus. `write`
and `resolve` have not run against a real adapter either: they have run against a
scripted gate in this crate and, in the driver, against the simulated adapter, where
the real gate runs with the record store on disk in one test
(`crates/obdkit-stn/src/write/store_tests.rs`). The check for a terminal and the calls
of `sudo`, `pmset`, `caffeinate` and `systemd-inhibit` themselves have not run in a
test: the order and arguments of the `sudo` calls, the parsing of the power state,
the discarding of typed-ahead input on a pseudo-terminal and the starting and
ending of a process group have (#150). The first
connection to a vehicle follows `docs/first-vehicle.md` in order. This tool is its
step 3, after the adapter alone and the proving request, the listen for named
identifiers of step 4 (`listen`) and the one raw read of step 5b (`raw-read`).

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
- `listen` on each of the four raw presets, with `--protocol hs-can-500`: two filters
  on `raw-hs-500-29bit` for a second, `--everything` on `raw-hs-500-11bit` with
  `--json`, and one filter each on the two medium speed presets with
  `--unproven-bit-rate`. Each ended with `0 frames, ended by the time limit`, exit
  code 0, and a capture file under `local/captures` that holds its head and `ended
  time-limit`. The medium speed preset without `--unproven-bit-rate` was refused with
  nothing opened. `adapter` afterwards named `HS CAN (ISO 15765, 500K/11B)` as the
  selected protocol each time.
- `listen` with `--prove-read-path`: the report with `0 frames`, then `Read path
  check: FAILED` with `CAN error on ...` for `01 00`, exit code 1 and the `stop:`
  line.
- Not run against the real adapter: taking a signal (it has run in the tests, where
  the signals are raised in the test process and the adapter is the scripted one),
  the request after a raw session, the `failed` line of a capture whose listen was
  never made, and the refusal of a medium speed preset as `refused:` with exit code
  1, which has only run with no adapter opened.
- `raw-read` under an entry with a made-up vehicle identification number, and under
  one with `offers_no_vin`: the announcement, then `error: CAN error on ...` for
  `09 00`, the first request that asks the vehicle for its number, exit code 1 and the
  `stop:` line. With no bus the command ends there, so **no raw session has been
  asked of the real adapter by this tool**: entering one, the refusal on a silent bus
  and leaving have run on the real adapter only through `obdkit-adapter run
  raw-session` (`docs/driver.md`, "Status"). A read the entry does not name and an
  entry that is not in the file were refused with nothing opened.
- No frame has been heard by `listen`, and no raw frame has been sent by `raw-read`.
- A meanings file has been read, held against its pin and applied only in the tests,
  to answers and files written by hand with made-up values. No meanings file made
  from a real source has been read by the tool.
- So no answer of a control unit has been joined or decoded by this tool. Joining
  and every decoded layout (trouble codes, the identification and the software part
  number block, the length of the identity block, the configuration block with its
  checksum, the length of an identifier's data) have run only on answers written by
  hand from the public descriptions of `docs/raw-can.md`, section 5. Whether a unit
  lays its answers out that way, the checksum of the configuration block among it
  (one source), is #145.

Everything else has only run against the scripted adapter inside the crate
(`src/fake.rs`), which plays back answers written by hand: every answer of a control
unit, the proving read, every report, `refusal` and `framing-check` events, every
frame of a listen and every failure of one, the whole of a raw session of `raw-read`
(the vehicle's identification number, entering, every exchange, every answer and
leaving), and every command not named above. The scripted adapter does not check a
raw frame against a sanction: the driver does that, and the tests hold the sanction
the tool asks for against one built by hand. The scripted adapter shares no code with the driver's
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
cargo run --bin obdkit -- listen 01200021 --raw-protocol raw-hs-500-29bit --protocol hs-can-500 --frames 10 --duration 500
```

This is what ran, as described above. `listen` prints `0 frames, ended by the time
limit` and exits with 0. Expected of the others: `adapter` prints the device, the firmware, a serial number of `*` only, the
voltage and the protocol description, with the note about masked identifiers on standard
error, and exits with 0. `obd-pids` and `obd-info` write the two `obdkit:` lines and then
`error: CAN error on ...`, with nothing on standard output and exit code 1.

The operator page has been looked at in one browser. Its script is run by the tests
in node, against a document that holds only text, and not in a browser: what a
browser does with the page under other settings has not been checked (#130). The
`stop:` line, the stricter opening of the log file and the day change have only run
in tests. The page's rows for a listen and a raw session have only run in those
tests.

Not supported: discovering control units, reading repeatedly, freeze frame
data, the other sub-functions of UDS service 19, KWP2000 commands outside a definitions
file, trouble code text from a definitions file, several identifiers in one request,
a raw session on another bus than the one of `--protocol` (#141), and anything
that writes.

## Tests

```sh
cargo test -p obdkit-cli
```

The proving read is tested with the scripted adapter refusing as the driver does: the
read announced before it is sent, the request sent after it and the report unchanged,
a read that proves nothing and one that fails, each ending the command with the request
unsent, and no word about framing when the driver does not refuse.

`write` and `resolve` are tested against a scripted gate, which plays the driver's
part towards the record store, the person and the computer in the order
`docs/write-gate.md` gives and shares no code with the driver's gate, and against the
record store on disk: the command line (no option that supplies the confirmation or
skips a check), a dry run's report and record with its chain of hashes, that no
output and no session log holds an identification number or a serial number, the
vehicles file with every entry that does not allow a write, a `local/` git would
track and one that is not there, an execute with its mirror copy and its used
digest, a second execute with the same digest, an execute with nobody at a
terminal, with a person the operating system did not authenticate and with every
wrong line typed, a record that was changed, a log cut back at a line, a deleted
record and a made-up marker (the vehicle stays blocked), a last line that was
never finished (`resolve` reads it), a record that cannot be kept (exit 14), a
mirror that is a link to the store and a record behind a link, text from a control
unit that is not plain, each outcome with its exit status and its words, a write
without an outcome that blocks the vehicle until `resolve` has read it back, a
build for the bench, and the gate's events in the session log and on the operator
page. The gate's own sequence is tested in the
driver (`docs/driver.md`, "Tests").

The session log is tested against the scripted adapter: every kind of event and its
order, that the report in the log is standard output to the letter, masking with and
without `--show-identifiers`, escaping of hostile text, that a command says, sends and
asks the adapter the same with and without the log, a log that cannot be opened, a log
that fails part way, a place git would track or cannot speak for, a link, a pipe and a
readable file where the log should be, the masked name of a serial device, which
failures stop the procedure and which are findings, and two invocations appending at
once.

`listen` is tested against the scripted adapter: that the driver is asked for exactly
the preset, the filters and the limits that were named, every argument the driver
would refuse, the report as text and as JSON with and without `--show-identifiers`,
that no frame's data is on standard output, on standard error or in the session log
unless asked, the capture file to the letter with its name and its mode, a directory
git tracks (also when a rule ignores the file's name) or cannot speak for, the request
after the listen answered, unanswered, answered by something else and failed, every
kind of driver error with its `stop:` line and its kind in the log, and a raw preset
on another bus with and without the statement about its bit rate.

What `raw-read` makes of an answer is tested against the scripted adapter with
answers cut into frames as the public description cuts them: the read-only sequence
for a central module as text and as JSON, each decoded layout and each answer that
does not fit it, every way frames are not one whole message (a frame missing,
repeated, out of order, too short, a second start, frames behind the end, an answer
with no last frame) with its exit code, the absence of the `stop:` line, the reads
not sent behind it, the wait and the request afterwards, a first frame that does not
start the answer (a single frame that counts too few bytes, a lone consecutive and a
lone last frame, a first frame cut short) stopping the procedure with nothing sent
behind it, frames of another unit and of another identifier stopping it, a negative
answer, a configuration block that lost the frame before its last and fails its
checksum, a list of trouble codes without its end marker, masking of part numbers,
block contents and the digest on standard output, in JSON, on standard error and in
the session log, with and without `--show-identifiers`, the data of an identifier
that holds an identifier as binary, split, short or two bytes to a character on all
three outputs, and six hundred sets of frames with any first bytes and lengths, of
which no byte may be printed, none may be decoded unless the driver made one whole
message of them that fits its layout, and each must stop exactly when the driver says
its first frame starts no answer. The driver's own tests hold the joining against
every length of message, every first byte, and every frame dropped, repeated or
exchanged, and say which of those the rules cannot see.

`raw-read` is tested the same way: the three kinds of read and their frames, the
sanction of a session held against one built by hand (the reads of the command and
nothing else of the entry), every refusal before the adapter is opened, the vehicle
giving the entry's number, another number, none, an error, and two control units that
disagree, an entry without a number on a vehicle with and without one, a session the
driver does not enter, every kind of failed exchange, an empty answer with its caveat,
answers that are not in the framing's form, a leave that is not confirmed, a failed
read and a failed leave together, the request afterwards answered, unanswered and
withheld, each with its exit code, its `stop:` line or the absence of it, and what the
log holds. Being told to stop is tested with the scripted adapter raising the
interrupt while it listens and after a frame of a session: no further frame, no
request, the session left, the report and the exit code. One test arms the handler
and raises SIGTERM, SIGINT and SIGHUP in the test process. The frames themselves are
not tested here: the driver builds them, and its tests hold every one against its
read list. The
sanctions file is tested field by field: what is malformed, a field the format does
not have at every place one can stand (among them every way to write down whole frames
or a quiet bus), a field given twice, a grant wider than the framing's read list, and
a file where git would track it. One test reads every source file of the crate and
finds that none names the two functions the driver has only with its cargo feature
`bench`, that the sanction is built in one file, and that the crate has no feature.
Every run of every test checks that the notice of a build for the bench is the first
thing on standard error exactly when the driver has the feature, and CI runs the
tool's tests against such a driver as well.
`tests/test_pre_commit.py` runs the hook and the check of the tracked tree against a
capture file.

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

A request of the tool reaches a vehicle only through `obdkit_diag::Transport`, which takes
a driver `ReadRequest`, so the driver's list of read-only services already rules out every
service that writes, clears codes or changes a session. A raw frame reaches one only
through a raw session of the driver, which admits it against the framing's read list and
the sanction ("Raw reads"). One test pins something narrower: it runs
every command that sends requests and nothing else over every PID, every data identifier,
every status mask and a definitions file with every identifier of every service, named one
by one and by control unit, on 11-bit and 29-bit protocols. It records each request and checks that the tool sends only
the nine services it uses (01, 03, 07, 09, 0A, 19, 1A, 21, 22), service 19 only with
sub-function 02, no request over 7 bytes, and only OBD services to the functional
address. It also checks how many of each it sent, so nothing went unchecked.
