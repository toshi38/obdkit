# The first connection to a vehicle

The driver is confirmed on a vehicle, in the order below. Each step is the most passive
one that has not been done, and each proves what the next one relies on. A step that
does not end as described stops the procedure: nothing after it is tried, and nothing
is tried again with other settings to see whether it works.

**Nothing in this document has run on a vehicle.** It is the procedure for the first
time. Every expectation in it comes from the adapter manual, ISO 15765-2 and the
simulated adapter (`docs/driver.md`, "Status").

What software enforces, and what only this procedure does:

- The driver refuses a request that could be another request without its ISO 15765-2
  length byte until an answer has shown that the adapter adds the byte (`docs/driver.md`,
  "The framing proof"). Step 2 is that answer. No command or option turns this off.
  What the rule assumes is in #126.
- A raw session refuses to start on a bus where the adapter hears nothing, and sends
  only what its sanction names (`docs/driver.md`, "Raw sessions").
- `obdkit raw-read` asks for a raw session only for reads that an entry of the
  sanctions file names, on the bus of `--protocol`, and only after the vehicle has
  been held against that entry (`docs/cli.md`, "Raw reads"). `obdkit listen` listens on
  another bus than the one of `--protocol` only when told that its bit rate is not
  proven.
- The order of the steps, and a stop, are held by a record that the tools keep under
  `local/procedure` ("The record of the steps", below). A command that comes before
  its step on the vehicle is refused before the adapter is opened, a failure that
  stops the procedure blocks every command that uses a bus until a person resets the
  record, and a write is refused until steps 1 to 4a are on record for the vehicle.
  What the record cannot see, it says below. Going on after a step, and whether a
  finding is a reason to stop, stay the operator's.

**The procedure is only for a vehicle whose legislated OBD is ISO 15765-4 CAN at
500 kbit/s with 11-bit identifiers** on pins 6 and 14 of the diagnostic connector: the
request goes to `7DF` and the control units answer from `7E8` to `7EF`. How to tell,
before starting and never by trying: the vehicle's documentation, or another public
source for the model and year, that names the protocol as "ISO 15765-4 CAN (11 bit ID,
500 kbaud)". A generic scan tool that has been on the vehicle before names it the same
way. A vehicle with 29-bit identifiers on that bus, or with 250 kbit/s, is outside this
document: the scenarios of steps 4 and 5a select the 11-bit 500 kbit/s preset and end
with a request to `7DF`, and the commands of steps 4 and 5b are given
`--protocol hs-can-500` (#129).

## What is kept, and where

- Raw recordings (`--record`) hold the adapter's serial number and whatever the vehicle
  sent, the vehicle identification number among it. They go under `local/captures/`,
  which git ignores, with a name ending in `.raw.rec`, and nowhere else.
- Output of `obdkit` goes under `local/` too. Identifiers in it are masked unless
  `--show-identifiers` is given.
- `obdkit listen` writes every frame it heard to a capture file of its own under
  `local/captures/`, with a name ending in `.raw.rec`. It is raw like a recording: it
  holds what the vehicle sent, in full, whatever standard output shows.
- The sanctions file of `obdkit raw-read`, `local/sanctions.json`, holds the vehicle
  identification number of the vehicle it is written for. It stays under `local/`.
- `obdkit` appends what each of its commands did to a session log under
  `local/sessions/`, masked like its output, and `obdkit watch` shows that log live to
  the person at the vehicle (`docs/cli.md`, "The session log" and "The operator page").
  `obdkit-adapter` writes no such log.
- The scrubber passes no recording with a frame from a bus in it (#81), so no recording
  of these steps can be published. What goes into an issue is written by hand: which
  step, how it ended, and the shape of what was seen (an identifier, the length digit,
  how many bytes), never a frame's data, a vehicle identification number, a serial
  number or a part number. Issues are public.

## The record of the steps

`obdkit` and `obdkit-adapter` keep a record of which steps of this document have been
shown on which vehicle, and hold every command that uses a bus against it before the
adapter is opened. The tools write it themselves, when a command ends as its step must:
nobody writes it by hand, and an agent that runs the commands for the operator reads it
with `obdkit procedure` and never changes it. It is under `local/procedure` of the
main checkout of the repository the tools were built from, which git ignores: a build
in a worktree uses the `local/` of the checkout whose git directory it shares, so that
a stop recorded from one worktree is seen from every other (`docs/cli.md`, "The record
of the procedure", has its files).

**Where the adapter is.** Only `obdkit adapter` reads that, and the record knows the
adapter by a digest of its serial number and by its firmware:

- *Not known*: nothing on record, or a reading that said nothing. Every command that
  uses a bus is refused until `obdkit adapter` has read the adapter.
- *On no vehicle*: the latest reading was under 1.0 V, nothing on the plug. Every
  command runs as it would without the record, nothing is recorded, and each says so
  on standard error. That is the bench. Two things keep it from standing for a vehicle
  plugged in afterwards: the reading stands for 10 minutes, after which every command
  that uses a bus is refused until `obdkit adapter` reads again; and a command that a
  bus answers in that place (a control unit answered a request, a listen heard a
  frame, a raw session heard the bus, the write gate identified a vehicle) is a stop.
  What remains: a vehicle plugged in within the 10 minutes and given only commands
  that nothing answers (#162).
- *On a vehicle*: a reading within the limits of step 1 (12.0 V to 15.0 V) with the
  firmware of `docs/driver.md`, "Status", directly after a reading with nothing on the
  plug of the same adapter with the same firmware. That starts a **connection**, and
  is step 1. A reading on the plug without one with nothing on it first is not step 1,
  and leaves the place not known. So does a reading on the plug with another firmware:
  nothing was sent, so it is a refusal of step 1 and not a stop.

**Steps 1 and 2 come before the vehicle is known.** No identification number is read
before step 3, so steps 1 and 2 and `obd-pids` are kept with the connection. When
`obd-info` reads a vehicle identification number, the same from every control unit
that gives one, the connection is tied to that vehicle and what it has shown is carried
into the vehicle's record with the times it was shown. That is the strict reading of
"a later step is permitted on a vehicle once the one before has been shown on it":
nothing is taken as shown on a vehicle before the vehicle is known, and every
connection shows steps 1, 2 and the first two reads of step 3 again, which are the
most passive steps there are. A vehicle that offers no number over OBD service 09 is
never identified, and gets no further than step 3 (#139).

**What each step records**, as shown, when the command ends as its step must:

| Step | The command | Recorded as shown when |
| ---- | ----------- | ---------------------- |
| 1 | `obdkit adapter`, plugged in | It read 12.0 V to 15.0 V and the firmware of `docs/driver.md`, "Status", right after a reading with nothing on the plug |
| 2 | `obdkit-adapter probe --record` | Every call ended without an error, and the request ended in `framing proven` |
| 3-pids | `obdkit obd-pids --protocol hs-can-500` | It printed its report and did not stop (failures in their places included) |
| 3-info | `obdkit obd-info --protocol hs-can-500` | The same, and a vehicle identification number was read, the same from every control unit that lists one. This ties the connection to the vehicle |
| 3-codes | `obdkit obd-codes --protocol hs-can-500`, all three kinds | It printed its report and did not stop |
| 3-data | `obdkit obd-data PID... --protocol hs-can-500` | The same |
| 3-unit | `obdkit-adapter run unit --record` | Every call ended without an error, and the request ended in `framing proven` |
| 4a | `obdkit-adapter run listen --record` | The listen `ended by the frame limit` or `by the time limit`, and the request after it ended in `framing proven` |
| 4b | `obdkit listen` for named identifiers, `--protocol hs-can-500`, `--prove-read-path` | Exit code 0: the listen ended, the capture was written, and the last line ends in `framing proven` |
| 5a | `obdkit-adapter run raw-session --record` | `the bus was heard, and nothing was sent`, and the request after it ended in `framing proven` |
| 5b | `obdkit raw-read` of one read, `--protocol hs-can-500`, `--prove-read-path` | Exit code 0 |

**What each command needs on record first**, with this adapter and this firmware on
this vehicle:

- A step: every step above it in the table, but 4b, which step 5 does not need.
- `uds-data`, `uds-dtcs`, `values`, `obd-codes` with only some kinds, and an `obd-`
  command on `hs-can-500-29bit`: the whole of step 3.
- A listen that is not step 4b (`--everything`, or without `--prove-read-path`): 4b.
- A raw read that is not the one of 5b (more reads, no request afterwards), and the
  listen on a bus whose bit rate no request has proven ("Last", below): 5b.
- `obdkit write`, a dry run or an execute: steps 1 to 3 and 4a. Step 4b and step 5 are
  not required: the procedure ends with step 4 for a vehicle whose units speak no
  framing on raw CAN, and the one operation there is a clear on ISO 15765. The write
  is also held against the connection: the vehicle the gate identifies has to have the
  identification number the connection is tied to, and the adapter the gate reads has
  to be the one of the connection, with its firmware.
- `obdkit resolve` needs nothing and is never refused by the record: a write without
  an outcome on record is read back whatever else happened.
- With the adapter on a vehicle, a command on another bus than the one of this
  procedure (`--protocol` other than `hs-can-500` and `hs-can-500-29bit`), and a
  scenario of `obdkit-adapter` that is no step (or a step's scenario without
  `--record`), is refused. On no vehicle they run.
- `obdkit raw-read` is refused unless its entry carries the identification number the
  connection is tied to: an entry with `offers_no_vin` cannot be held against the
  record.

A refusal ends the command with exit code 1 (10 for a write), a line that starts
`refused:`, nothing opened and nothing sent, and no `stop:` line.

**A stop.** A command on a vehicle that fails in a way that stops the procedure (it
ends with the `stop:` line, or for `obdkit-adapter` exit 1) is recorded as a failure
of its step on the vehicle, and from then on every command that uses a bus is refused,
the step that failed and every step before it as well, until a person resets the
record. A write that ends with its own `stop:` line (an outcome that is not known, a
record that could not be kept) is recorded as a stop in the same way, and `obdkit
resolve` still runs. So are a reading of `obdkit adapter` outside the voltage limits
of step 1, a failure of `obdkit adapter` with the adapter on a vehicle, a bus that
answered while the record had the adapter on no vehicle, a
vehicle identification number from `obd-info` that is not the one the connection is
tied to, a command that started on a vehicle and has no end on record (it was killed,
or its end could not be written), a last line of the record that was never finished,
and a log whose chain is broken.

**A command that runs** holds a lock on a file of its own under `local/procedure`
while it runs. Its start without an end counts as a command that was killed only once
nothing holds that lock: while it runs, `obdkit procedure`, the session log and the
operator page show it as running, and another command is refused as "another command
is running", which is no stop. Ctrl-C on `obdkit-adapter` during one of its steps with
`--record` ends it where it stands, without its end on record: that blocks until a
reset, as a command that was killed does. A finding, a refusal of the sanctions file and an interruption record the
step as not shown, and stop nothing.

**What makes a step no longer count.** Another adapter, or the same adapter with
another firmware: the vehicle's steps are kept with the adapter and the firmware they
were shown with, and count only for those. A reset: every step and every stop of the
adapter's log and of the vehicle it is tied to is left behind, and the vehicle starts
again from step 1. A later failure of a step is a stop, and so blocks until the reset
that clears the steps before it as well. A new connection to the same vehicle with the
same adapter and firmware keeps the vehicle's steps once `obd-info` has read its
number again.

**The reset** is `obdkit procedure-reset`, for a person at a terminal: the operating
system authenticates the person (as for the execute of a write, `docs/cli.md`,
"Writing"), and then they type `reset` and the last six characters of the vehicle's
identification number. No option, no environment variable and no file stands in for
any of it, and the skill forbids an agent to run it. It starts new logs and leaves the
old ones as they were.

**The chain.** Each line of a log carries its number and the SHA-256 of the line
before it, as the write store's records do. A line added by hand (`echo >>`), a line
changed (`sed`) and a line taken out of the middle, a stop among them, break the
chain, and a broken chain is a stop until a reset. Lines taken off the end of a log,
a log deleted whole, and a log written anew with a chain computed for it are not
seen. It is for after a person has looked at what stopped, and it
does not make a stopped step one to try again with other settings.

**What the record cannot see.** The adapter moved to another vehicle between two
commands: no command but `obdkit adapter` reads where the adapter is, and the record
asks the adapter nothing, so every command sends what it sends without the record.
Unplugging the adapter therefore means running `obdkit adapter` with nothing on its plug
and again plugged in, as step 1 says. A later `obd-info`, `raw-read` or write that reads
another vehicle's number than the connection's is caught; a command that reads no
number is not, within the limits said under "On no vehicle" (#162). Nor does the
record stop someone who removes the last lines of a log, deletes it, or computes a
chain of their own. `obdkit-adapter` records `unknown` as the commit it was built from
(#164). The record has run only in tests (#165).

## Step 0. Before plugging in

- The vehicle is stationary, parking brake on, in a place where it can stay.
- Ignition on, engine off. No other tester, dongle or logger on the diagnostic
  connector or elsewhere on the bus.
- Battery: rested at 12.4 V or more, measured with a meter across the battery. Without
  a meter, the adapter's reading in step 1 is the only figure, and its accuracy is not
  known (#117). For a session longer than a few minutes, a battery maintainer on the
  battery. Ignition on without the engine draws the battery
  down, and control units misbehave on a low supply. The voltages here and in step 1
  are chosen on the careful side and have no measurement behind them, and the accuracy
  of the adapter's own reading is not known (#117).
- With nothing on the adapter's plug, run `obdkit adapter` and then `obdkit-adapter
  probe` once. The first puts on record that the adapter is on no vehicle, without
  which the second is refused. The probe ends in a CAN error, and it leaves the
  500 kbit/s 11-bit preset stored in the adapter, which is the preset a restarted
  adapter comes back on (#97).
- How to stop, at any moment: pull the adapter out of the diagnostic connector. The
  adapter then has no bus. Stopping the program alone leaves the adapter as it was.

The risks that remain, whatever is done here:

- An adapter that restarts during an initialisation at one of two exact bytes sends one
  frame of one byte (`BC` or `C1`) on the functional address of its stored preset
  (`docs/driver.md`, "A restarted adapter"). Not seen on the real adapter.
- Characters lost from the middle of a line make another line (#100). Not seen in the
  trials made.
- A frame transmitted at a bit rate the bus does not use disturbs every unit on it
  until the adapter gives up. Control units can store communication fault codes for
  that. This is why the bit rate comes from a public source and is never tried.
- A request reaches every control unit that listens on its identifier. The requests of
  steps 2 and 3 are the ones a scan tool sends, and nothing here has shown how a given
  unit treats them.
- Nobody has watched the bus from a second node while the adapter is on it. Step 6.

## Step 1. The adapter alone

Nothing is sent on a bus in this step: the adapter transmits only for a request, and
none is made.

```sh
cargo run --bin obdkit-adapter -- info
cargo run --bin obdkit -- adapter
```

- Both make the same calls, and only `obdkit adapter` is the step in the record of the
  steps: it puts the reading on record, masks the serial number unless
  `--show-identifiers` is given, and puts the reading in the session log and on the
  operator page. `obdkit-adapter info` prints the serial number in full and records
  nothing (#133).
- First with nothing on the plug: the identity, `0.0 V` (`obdkit adapter` prints
  `0 V`, and `0.0` with `--json`), the selected protocol.
- Then plugged into the vehicle: the same identity and the battery's voltage. That
  reading, right after the one with nothing on the plug, starts the connection in the
  record and is step 1 shown.
- What is written: the initialisation (`docs/driver.md`, "Initialisation"), then
  `STDI`, `STIX`, `STSN`, `ATRV` and `STPRS`.
- Proves: the adapter is the one the driver knows, it is powered from the vehicle, and
  its voltage reading is plausible.
- Stops the procedure: any error, a voltage under 12.0 V or over 15.0 V, a firmware
  other than the one in `docs/driver.md`, "Status" (the measurements there are for that
  firmware; another one starts again from the adapter with no bus). The record holds
  the firmware as the adapter names it, `STN2232 v5.13.1 [2026.07.08]`. It records an
  error and a voltage outside the limits as a stop, and another firmware as a refusal
  of step 1 that leaves the place not known: nothing was sent.
- Kept under `local/`: the output. That of `obdkit-adapter info` holds the adapter's
  serial number.
- Reported: to #76, that the adapter identified itself on a vehicle's supply, and the
  voltage rounded to a volt.

## Step 2. The proving request

One request: OBD service 01, PID 00 ("which PIDs are supported"), on the functional
address `7DF`, on the 500 kbit/s 11-bit preset.

```sh
cargo run --bin obdkit-adapter -- probe --record local/captures/first-vehicle-2.raw.rec
```

- What is written: the initialisation, `STP 33`, the setup for the functional target
  (`ATSH 7DF`, `STCAF 0`, `STFAC`, `STCFCPC`, `STFFCA 7E8, 7F8`), then
  `STPX h:7DF, d:0100|ATSS`.
- What that puts on the bus: one frame on `7DF`. With the length byte it is `02 01 00`
  and padding. Without it, it is `01 00` and perhaps padding, which a control unit
  reads as a single frame of one byte carrying service 00. No diagnostic protocol
  defines service 00. That is why this request is the first one and why the driver
  sends it unproven.
- What proves it worked: the tool prints the answers and `framing proven`, for example
  `7E8: 41 00 ..; framing proven`. A positive response to service 01 PID 00 can only
  come from a unit that read the frame as service 01, so with the length byte in front.
  The same answer proves that the bus runs at 500 kbit/s (the adapter was acknowledged
  and understood), that a control unit is there, and that a frame line with the length
  digit reads as the driver expects (#65): the driver returns no answer at all from a
  line whose digit and bytes disagree.
- What stops the procedure, each with exit status 1 and the line on standard error
  as an error:
  - `CAN error`: nothing acknowledged the frame. The bus is not this one or not at
    this rate, or nothing on it is awake. Pull the adapter. Do not select another
    protocol to see whether it works.
  - `no answer; framing not proven`: the frame was acknowledged and nothing answered.
    **On a vehicle known to have legislated OBD on this bus, this is what an adapter
    that leaves the length byte out is expected to look like.** A control unit sends
    no negative response on the functional address for a service it does not support,
    so service 00 draws silence, where `01 00` with its length byte draws an answer
    from every emissions unit. Stop. Do not run the command again, and do not take the
    adapter to another vehicle to try there. Report it to #99: the driver has to
    change first.
  - `framing NOT proven: no answer is a response to service 01 PID 00`: something
    answered, and not as service 01 PID 00. That is the other signature of a missing
    length byte, from a unit that does answer an unknown service on the functional
    address (with `7F 00` and a code). Stop and report it to #99 in the same way.
  - Any other error, among them `bad response framing` (the frame line is not what the
    driver reads, #65).
- Kept under `local/captures/`: the recording. In the record of the steps: step 2, on
  the connection. Without `--record` the probe is no step, and is refused with the
  adapter on a vehicle.
- Reported: to #99, that `01 00` was answered positively and by how many units, or how
  it failed. To #65, the shape of a frame line (digits of the identifier, the length
  digit, the number of bytes printed), not its data. To #3, that a single frame answer
  was read end to end.

What the answer does not prove: which padding the adapter used, that it sent one frame
and nothing else, and that a request of another length is framed the same way. Step 6.

## Step 3. Ordinary reads

Reads a scan tool makes, on the same preset. Each `obdkit` command initialises the
adapter, so each starts with the framing unproven. The tool sends `01 00` to the same
target first, and says so, only when the driver refuses a request for that reason
(`docs/cli.md`, "The proving read"): `obd-data` always, and `obd-codes` for stored and
pending codes. `obd-pids` starts with `01 00` itself. `obd-info` and
`obd-codes permanent` send only requests that would do nothing unframed (services 09
and 0A), so they make no proving read and print no `framing check` line.

```sh
cargo run --bin obdkit -- obd-pids --protocol hs-can-500 > local/first-vehicle-3-pids.txt
cargo run --bin obdkit -- obd-info --protocol hs-can-500 > local/first-vehicle-3-info.txt
cargo run --bin obdkit -- obd-codes --protocol hs-can-500 > local/first-vehicle-3-codes.txt
cargo run --bin obdkit -- obd-data 0C 0D 05 --protocol hs-can-500
cargo run --bin obdkit-adapter -- run unit --record local/captures/first-vehicle-3-unit.raw.rec
```

In this order: the supported PIDs, then the vehicle information (the first answer of
several frames, for which the adapter sends a flow control frame), then the trouble
codes, then a few values, then one request to one control unit at `7E0`. The record
holds the order: each is refused until the one before it is shown, and `obd-info` is
the read that ties the connection to the vehicle.

- What is sent: `01 00` and the further masks (`01 20` and so on, as announced),
  `09 00` and the information types a unit lists, `03`, `07` and `0A`, `01` with the
  PIDs named, and for the last command `01 00` to `7E0` with the setup for one unit.
  All on `7DF` except the last.
- What proves it worked: each command prints what it read and exits with 0, or prints
  each failure in its place. `framing check passed` on standard error for `obd-codes`
  (unless only `permanent` is named) and `obd-data`, and for no other command above. An engine speed of 0 rpm and a coolant temperature near the
  weather's with the engine off and cold are a plausibility check of the decoding.
- Response pending (#32): a unit that needs time answers `7F`, the service, `78`. If
  one does, note which command, and whether the answer came or the tool reported it
  as outstanding. Nothing is done to provoke it.
- What stops the procedure: `framing check failed`, an adapter restart, a CAN error, a
  timeout of the adapter, or `bad response framing`. A value that does not decode, a
  unit that does not support a service, and a kind of trouble code nobody answers do
  not stop it: they are findings.
- `obdkit` marks which of the two a failure is. When a command fails in a way that
  stops the procedure, the last line of standard error starts `stop:`, and the
  session log has `"stop": true` for it: the port, an adapter restart, a CAN error, a
  timeout, an unproven framing, any other error of the driver, and any failure of a
  command whose `01 00` was not answered as service 01 PID 00 (for `obd-pids` that
  request is the proving read). A failure without the line is a finding. A hint in an
  error message is for an adapter with no vehicle on it and never permits what this
  document forbids.
- Kept under `local/`: the outputs and the recording. The vehicle information holds the
  vehicle identification number, masked in the output unless asked for. `obdkit` makes
  no recording of its own (#125), so the bytes of these commands are not kept.
- Reported: to #76, which commands ran and how each ended. To #35, values that are
  implausible. To #32, what was seen of response pending. To #3, that an answer of
  several frames was read (or the error). To #65, anything about frame lines that step
  2 did not show.

## Step 4. Listening

Listening transmits nothing: the adapter is put in its receive-only mode on a raw
preset and prints the frames that pass its filters (`docs/driver.md`, "Listening on a
raw preset"). It comes after steps 2 and 3 because of the one thing about it that the
manual leaves open: whether an adapter in that mode can put an error flag on a bus
whose frames it cannot decode (#111). At the bit rate of the bus there is nothing it
cannot decode. So:

- **The procedure listens only at a bit rate that an answered request has proven on
  that bus.** Step 2 proved 500 kbit/s on pins 6 and 14.
- Listening on another bus of the vehicle (the medium speed pins 3 and 11) rests on a
  bit rate stated for the platform by a public source, not on an answer. That is the
  riskier case. It is done last of everything in this document, after step 5, and only
  if something needs it: "Last: a bus whose bit rate no request has proven", below.

### 4a. A narrow listen, recorded

```sh
cargo run --bin obdkit-adapter -- run listen --record local/captures/first-vehicle-4.raw.rec
```

The first listen on a vehicle is this scenario, because it is recorded: if a frame
line is not what the driver reads, the recording shows what the adapter printed, and
`obdkit` makes no recording of its own (#125).

- What is written: `STP 33`, then the lines of entering (`STPC`, `STP 32`, `STCMM 0`,
  the open hardware filter, `STFAC`, two pass filters, `STM 100`), a space after one
  second if the count was not reached, the lines of leaving, and then the request of
  step 2 again.
- The filters are narrow and the count small: one 29-bit identifier, the range
  `18DAF100` to `18DAF1FF`, at most 100 frames in one second. On a bus that carries
  neither, the capture is empty, which is a result too: the lines were accepted on a
  live bus and the adapter was stopped. A wider listen is 4b.
- What is on the bus: nothing from the adapter while it listens (the manual: "receive
  only, no CAN ACKs"). Then the one frame of step 2.
- What proves it worked: `N frames, ended by the frame limit` or `by the time limit`,
  and after it the answers to `01 00` with `framing proven`. The second part shows that
  leaving gave the read path back as it was, and proves the framing again, which a
  listen makes the driver forget.
- What it settles of #111: the format of a frame line on a raw preset (the capture is
  only returned if every line is a whole frame), what `STM n` counts and how its reply
  ends if the count was reached, that a stopped adapter prints `STOPPED` and goes on
  with its line on a live bus, and that the hardware filter and the pass filters let
  through what was asked for and nothing else.
- What stops the procedure: any error. `CAN receive error` would be the sign of a
  wrong bit rate, `adapter buffer full` of filters too wide, `bad response framing` of
  a frame line the driver does not read, and an unexpected reply of a frame outside the
  filters (#113). If the request afterwards fails, the adapter is not as the driver
  believes: pull it.
- Kept under `local/captures/`: the recording. The frames are data from the vehicle.
- Reported: to #111, each item above as seen or not, with the shape of a frame line.

### 4b. A listen for named identifiers

Only after 4a has ended as described on this vehicle, and only if something needs to
be heard that 4a does not listen for. The filters are named by the operator: the
identifiers a public source gives for the platform, one at a time or as a pattern and
a mask.

```sh
cargo run --bin obdkit -- listen 01200021 18DAF100/1FFFFF00 --raw-protocol raw-hs-500-29bit --protocol hs-can-500 --frames 200 --duration 2000 --prove-read-path
```

- `--protocol hs-can-500` is the protocol that is selected before the listen and
  again after it: the one step 2 proved, and the one a restarted adapter comes back
  on. `--raw-protocol` names the raw preset with the same pins and bit rate. The tool
  refuses a raw preset on another bus unless it is told that the bit rate is not
  proven, which is not this step.
- `--prove-read-path` belongs to this step. Without it the tool sends nothing at all,
  and nothing shows that leaving gave the read path back.
- Do not stop the command from outside. Told to stop (Ctrl-C), it lets the listen run
  to its limit, puts the adapter back and sends nothing more, and the step is then not
  shown. A command that is killed leaves its start on record without an end, which
  blocks until the reset. If the tool was killed, crashed, or lost its terminal while it listened:
  pull the adapter out of the diagnostic connector, plug it in again, and run
  `obdkit adapter` before anything else (`docs/cli.md`, "Being told to stop").
- What is written: as in 4a, with the preset, the filters and the count that were
  named, and after leaving the request of step 2.
- What is on the bus: nothing from the adapter while it listens. Then the one frame
  of step 2.
- What proves it worked: on standard output `N frames, ended by the frame limit` or
  `by the time limit`, and the last line `Read path check: ... framing proven`. Exit
  code 0.
- What stops the procedure: any error. The tool ends standard error with the `stop:`
  line for every one of them: `adapter buffer full` (the filters let through more
  than the adapter can deliver, and no frame is kept), `CAN receive error`, `bad
  response framing`, an unexpected reply (a frame outside the filters or of the other
  identifier length, #113), a restart, a timeout, and a request afterwards that fails
  or is not answered as service 01 PID 00 (`no answer; framing not proven`, `framing
  NOT proven`), and frames that could not be written to the capture file (they are
  lost). A listen is not run again with wider or narrower filters to see whether it
  works then.
- Not on a vehicle before a narrower listen has shown what the bus carries:
  `--everything`, which passes every identifier of one length. The record refuses it
  until 4b is shown. On a busy bus it is
  more than the adapter can deliver, and on a bus with identifiers of both lengths it
  cannot return a capture (#113).
- Kept under `local/captures/`: the capture file the tool names, with every frame in
  full. Standard output and the session log hold counts, identifiers and lengths, and
  a frame's data only with `--show-identifiers`.
- Reported: to #111 and #112, how the listen ended and the shape of what was heard
  (identifiers, how many frames, their lengths), never a frame's data.

What listening does not show: that the adapter was silent. No error flag and no
acknowledgement can be seen from the adapter's own side. Step 6.

## Step 5. Raw transmit: one read of one unit

Only for a vehicle whose control units speak a framing the driver knows on raw CAN
(`docs/raw-can.md`, section 5), and only on a bus whose bit rate an answered request
has proven. For every other vehicle the procedure ends with step 4.

### 5a. Enter and leave, sending nothing

```sh
cargo run --bin obdkit-adapter -- run raw-session --record local/captures/first-vehicle-5a.raw.rec
```

- What is written: `STP 33`, the thirteen lines of entering a raw session on preset 32
  (`docs/driver.md`, "Raw sessions"), the five lines of leaving, then the request of
  step 2.
- What is on the bus: nothing from the adapter until the request of step 2. Entering
  listens for up to three frames with an open filter, which is the session's own check
  that the bus can be heard at this rate.
- What proves it worked: `the bus was heard, and nothing was sent`, then `01 00`
  answered with `framing proven`.
- What stops the procedure: `refused: ...` (nothing was heard: the session would not
  have been allowed to send), or any error. Either way the exit status is 1.
- Reported: to #116, that entering and leaving ran on a live bus and the bit rate check
  heard frames.

### 5b. The read

One frame, under a sanction that names one unit and one block of it and nothing else:
the preset, the framing's request identifier, the unit's address, the one block, and
the one identifier the unit answers from. For the P1 framing the scenario of 5a builds
exactly this sanction: preset 32, `000FFFFE`, the unit at address `50`, block `FB` (the
identity block in the public description), answers from `01200021`. The frame is
`CB 50 B9 FB 00 00 00 00`.

The tool for it is `obdkit raw-read`, which takes its sanction from a file
(`docs/cli.md`, "Raw reads" and "The sanctions file"). Before this step the owner of
the vehicle writes one entry into `local/sanctions.json`: the vehicle identification
number (step 3 read it: `obd-info` with `--show-identifiers`, kept under `local/`),
the raw preset `raw-hs-500-29bit`, the framing, and one unit with its address, the one
identifier it answers from and the one block. Nothing else. The addresses and the
block come from the public description of the platform, as above.

```sh
cargo run --bin obdkit -- raw-read ENTRY 50:block:FB --protocol hs-can-500 --prove-read-path
```

`ENTRY` is the name of that entry. In this order, the command:

1. Refuses, before the adapter is opened, a read the entry does not name, an entry
   for another bus than the one of `--protocol`, and a file it cannot read as a
   sanctions file.
2. Reads the vehicle identification number with OBD service 09 on `7DF`, which step 3
   has done on this vehicle, and goes on only if every control unit that offers one
   gives the number of the entry. That request being answered is also an answered
   request on this bus in this command.
3. Enters the raw session, which hears the bus first (5a).
4. Sends the one frame and takes what is heard in its response window of 200 ms.
5. Leaves the session, which selects `hs-can-500` again.
6. With `--prove-read-path`, which belongs to this step, sends the request of step 2
   and requires its answer to prove the framing: leaving gave the read path back. It
   is sent only if everything before it went as described.

A vehicle that offers no identification number over service 09 cannot be held against
anything. An entry can say so (`"offers_no_vin": true`): the session is then entered
only if a control unit answers and none offers a number, and the tool says `NOT
identified`. That means the vehicle was **not checked against the entry**: that it is
the one the entry was written for is the operator's word alone (#139). The operator
is told so and decides before anything else is done.

Do not stop the command from outside. Told to stop (Ctrl-C), it sends no further
frame, leaves the session and says `interrupted:`, and the step is then not shown. If
the tool was killed, crashed, or lost its terminal after `Bit rate check: the bus was
heard` would have been printed, the adapter may still be a node that acknowledges
frames on the bus: pull the adapter out of the diagnostic connector, plug it in
again, and run `obdkit adapter` before anything else (`docs/cli.md`, "Being told to
stop").

- What proves it worked: a well formed answer in the framing from the addressed unit.
  That is: frames from the answer identifier the sanction names, the first one a
  frame that starts a message (a message of one frame, or the first frame of several
  with all eight bytes), with the unit's address and the service plus 0x40 (`F9`)
  followed by the block that was asked for (`FB`), each among the bytes the frame's
  first byte counts. For the trouble code list the sub-function (`1B`) stands where
  the block does. A unit gives that answer only to a frame it read as this request, which
  is the proof for #116 that the frame the adapter put on the bus is the one that was
  written.
- What the frame would be if the adapter changed it, read under the public description
  of the framing (byte 0 a marker and a count, byte 1 the unit, byte 2 the service,
  services in the range `A0` to `BF`):
  - With an ISO 15765-2 length byte put in front (CAN formatting is on, and the manual
    does not say that it leaves a raw preset alone), nine bytes do not fit one frame. Either
    form the adapter could give it, a single frame cut short or a first frame, has a
    byte 0 that is not the framing's marker, and has the marker `CB` or the unit
    address `50` where the service stands. Neither is in the range of the framing's
    services.
  - Padding changes nothing: the frame is eight bytes already.
  - A line that loses the two digits of the service (#100) has the block number `FB`
    where the service stands, and a marker that counts one byte too many. The blocks
    on the read list (`F0`, `F5`, `FB`, `FC`) and the sub-function of the trouble code
    service on it (`1B`) are all outside `A0` to `BF`, and for a read by
    identifier the driver refuses an identifier whose first byte is in that range, for
    this reason.
  - So in each of these cases the byte a unit would take for a service is not one the
    public description gives a meaning to. That is an argument from one public
    description, not from a unit: what a unit does with a frame whose marker is wrong,
    or with a service the description does not list, is not known.
- What the tool prints when it worked: `Bit rate check: the bus was heard`, the frames
  of the answer as counts and lengths (their data only with `--show-identifiers`),
  `Answered by the addressed unit in the framing's form: yes`, then `Joined: one
  message of N bytes from M frames` and, for block `FB`, its length, the statement
  that nothing checks it, and nothing of its contents, `Session closed`, and as the last line `Read path check: ... framing
  proven`. Exit code 0.
- What is a finding and does not stop the procedure: the answer was in the framing's
  form, and its frames were not one whole message (`Not joined:`, with the reason) or
  the message was not laid out as described (`Not decoded:`). The first frame has
  shown that the request went out as written, the session is left, the request
  afterwards is sent (after a wait of 500 ms if the answer was not whole), and the
  exit code is 1 with no `stop:` line. The read is not sent again to get a better
  answer: the reason goes to #145 as it was printed, which holds no data of the
  answer. `Not joined:` for an answer whose last frame was not heard can mean that
  the response window cut it off, that the adapter did not pass on every frame
  (#116), or that the unit ends its answers in another way than described.
- What stops the procedure: no answer (an empty list does not show that the unit was
  asked: the frame may have been another one), an answer that is not the one described,
  a CAN error, any other error. Do not send a second read to find out. The tool ends
  standard error with the `stop:` line for each of them: `refused: the raw session was
  not entered` (nothing was heard, or the driver did not take the sanction), `No frame
  was heard in the response window`, `Answered by the addressed unit in the framing's
  form: NO`, a failed exchange, a leave that was not confirmed (then the adapter
  is not as the driver believes: pull it), and a request afterwards that fails or is
  not answered as service 01 PID 00.
- What ends the command without the `stop:` line, with nothing sent in a raw session:
  the vehicle does not give the number of the entry, or gives none, or the file does
  not name the read. That is the sanction doing its work. The entry is not changed,
  and no other entry is named, to get past it: whether the entry or the vehicle is
  the wrong one is the owner's to find out. A vehicle that gives another number is
  another vehicle: for it the procedure starts at step 0.
- What may be named next (#119): only what the answer and the public description
  support for that unit. One unit and one block at a time. "What step 5b can read
  after the first read" below has an example.
- Kept under `local/`: the output. The session log holds what standard output holds.
  `obdkit` makes no recording (#125), so the bytes of the answer are kept only if the
  command is run with `--show-identifiers`.
- Reported: to #116, that the read was answered in the framing, or how it failed. To
  #119, that the block exists on the unit type, without its contents.

### What step 5b can read after the first read

Nothing here is part of the procedure, and none of it is required. It is an example
of what the read list of the framing holds for a platform's central module once the
first read above has been shown on the vehicle and the owner has named more of that
unit in the entry. Every stop rule above holds for each of these reads as it does for
the first, and each is a command of its own, run when the operator asks for it:

| Read | What it is | What the tool prints of the answer |
| ---- | ---------- | ---------------------------------- |
| `50:block:F0` | The identification block | Two part numbers, masked |
| `50:block:FB` | The identity block, the read of step 5b | Its length, which nothing checks |
| `50:block:F5` | The software part number block | How many records, each part number masked |
| `50:trouble-codes` | The list of the unit's trouble codes | The codes as four hex digits, or `none`, and whether the list has its end marker |
| `50:block:FC` | The configuration block | Its length, that its checksum fits its bytes, and that this does not show it to be whole |

```sh
cargo run --bin obdkit -- raw-read ENTRY 50:trouble-codes --protocol hs-can-500 --prove-read-path
```

- The entry names each of these for the unit before it is read (`blocks`,
  `trouble_codes`), and a read the entry does not name is
  refused before the adapter is opened. What an owner names is still decided one unit
  and one read at a time (#119): the address `50` and the blocks are what the public
  descriptions give for the central module of the platform, and nothing says what a
  block number holds on another unit.
- One read in a command, as in the step itself. The tool takes several, and sends
  nothing behind a read that failed, was not answered in the framing's form, or whose
  answer was not one whole message.
- The trouble code list is the first read of the trouble code service on a unit, and
  the only one the read list has (#119). A negative answer is a possible outcome of
  any of these reads, is named as one by the tool, and stops the procedure like any
  answer that is not the one described.
- What the answers mean is not in the tool: no text for a trouble code and no meaning
  of a configuration byte.
- One read of a block is not a backup of it. The framing's rules cannot see every
  lost frame (#147), and the report says where nothing checks a length. A backup is
  two reads with the same bytes (`docs/write-gate.md`, G2.1).
- With `--show-identifiers` the configuration block is printed with a digest of its
  bytes. It is the same on every read of that vehicle's configuration, so it stays
  under `local/` like the bytes themselves and is never posted.
- None of this has run on a vehicle. What comes back is reported to #119 and #145 by
  its shape (which read, answered or not, how many frames, joined or not), never by
  its data.

### Last: a bus whose bit rate no request has proven

Listening on the medium speed bus (pins 3 and 11), if something needs it. Nothing in
the steps above depends on it, and it is the one thing in this document that rests on
a bit rate no answer has proven.

- The bit rate comes from a public source for the platform that states it for that
  bus: 125 kbit/s is what the two raw presets for those pins have. If no such source
  is at hand, this is not done.
- The risk: the adapter manual does not say whether an adapter that only listens can
  put an error flag on a bus whose frames it cannot decode (#111). At a wrong bit rate
  that would disturb every unit on that bus for as long as the listen lasts, and
  control units can store communication fault codes for it. So: one listen, short and
  with a small count, with the identifiers a public source gives, and no second one
  with other settings.
- No raw session is entered on this bus, and no request is sent on it. `obdkit
  raw-read` refuses a medium speed entry, and a medium speed `--protocol`, before the
  adapter is opened (#141).

```sh
cargo run --bin obdkit -- listen 01200021 --raw-protocol raw-ms-125-29bit --protocol hs-can-500 --frames 50 --duration 1000 --unproven-bit-rate --prove-read-path
```

- The record refuses this listen until step 5b is shown on the vehicle: it comes last
  of everything. On a vehicle without a framing on raw CAN, which has no step 5, it is
  therefore never made with the record (#163).
- `--unproven-bit-rate` is the operator's statement that the bit rate is from a public
  source. Without it the tool refuses every listen on a medium speed preset, whatever
  `--protocol` is, before the adapter is opened: `refused:`, exit code 1. That is a
  refusal and not a mistake in the arguments, and the flag is added only by the
  operator asking for this listen. The tool refuses the flag where it would not be
  true. With it, the tool says the risk on standard error before the adapter is told
  to listen.
- `--protocol hs-can-500` is selected before and after, as in step 4, and the request
  of `--prove-read-path` goes out on that bus, not on the one that was listened to.
  The tool refuses `--prove-read-path` with `--protocol ms-can-125`: this procedure
  sends nothing on the medium speed bus.
- What proves it worked, what stops the procedure, what is kept and what is reported
  are as in 4b. `CAN receive error` is the sign of a wrong bit rate: pull the adapter.
  An empty capture does not show that the bit rate is right: at a wrong one the
  adapter is expected to print nothing.

## Step 6. What stays unconfirmed

Everything above is seen from the adapter's side of the bus. These need a second
observer on the bus (a second CAN interface that shows frames and error flags as they
are on the wire), and stay open in their issues until one has shown them:

- The exact frame of a request: the padding bytes, the data length code, and that one
  frame went out and nothing else (#99). Step 2 shows that a unit understood it.
- The frames of a request longer than one frame (#91). The driver proves that path
  separately, with a long request that would do nothing unframed, before it sends any
  other long request. No command of the tool sends a long request.
- That listening is silent: no acknowledgement and no error flag, at the right bit
  rate and at a wrong one (#111).
- The exact frame of a raw transmit, when the adapter starts and stops acknowledging,
  and that it sends nothing of its own in a response window, a flow control frame in
  answer to a frame that reads as a first frame among it (#116).
- What a restarted adapter puts on a bus for the two ends of `STBC 1` (#99, #97), and
  what the adapter does on a real supply dip (#98).

A bench bus with a second interface (#4) would show each of these without a vehicle,
and would allow faults to be injected. It is not a condition for the steps above.
It is still the only way to see what this section lists.

## After the procedure

- A step that has been shown on a vehicle may be repeated on that vehicle. A later step
  is permitted on it once the one before has been shown on it. The record of the steps
  holds both, and `obdkit procedure` shows what is on record and what may come next.
- Another vehicle starts at step 0.
- Move what was confirmed from the simulator-only lists to the confirmed lists in the
  Status sections of `docs/driver.md`, `docs/cli.md` and `docs/diagnostics.md`, in the
  pull request that reports it. Say which firmware and, by platform only, which kind of
  vehicle.
- **A write is not part of the first connection.** No step of this procedure sends
  anything that changes a control unit, and `obdkit write` waits for steps 1 to 4a on
  the vehicle, which the tool holds against the record: a dry run and an execute are
  refused until they are on record. Steps 1 to 3 prove the adapter, the framing and
  the reads the gate makes, and 4a the listen that the gate's check for a second tester
  is (`docs/write-gate.md`, D11). Step 4b and step 5 are not among them: the one
  operation is a clear on ISO 15765, which no raw session and no listen for named
  identifiers bears on, and a vehicle without a framing on raw CAN has no step 5.
  Writing has its own gate (`docs/write-gate.md`) and its own order: first a dry run,
  which only listens and reads and whose record is the evidence for the control unit's
  type; then a reviewed change
  that lists that type; and only then an execute, typed by a person
  (`docs/cli.md`, "Writing"). Nothing of the gate has run on a vehicle or on a real
  adapter.
