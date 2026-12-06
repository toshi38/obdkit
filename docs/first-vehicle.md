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
- The order of the steps, and stopping, are the operator's. No tool knows which steps
  have been done on a vehicle (#127).

**The procedure is only for a vehicle whose legislated OBD is ISO 15765-4 CAN at
500 kbit/s with 11-bit identifiers** on pins 6 and 14 of the diagnostic connector: the
request goes to `7DF` and the control units answer from `7E8` to `7EF`. How to tell,
before starting and never by trying: the vehicle's documentation, or another public
source for the model and year, that names the protocol as "ISO 15765-4 CAN (11 bit ID,
500 kbaud)". A generic scan tool that has been on the vehicle before names it the same
way. A vehicle with 29-bit identifiers on that bus, or with 250 kbit/s, is outside this
document: the scenarios of steps 4 and 5 select the 11-bit 500 kbit/s preset and end
with a request to `7DF` (#129).

## What is kept, and where

- Raw recordings (`--record`) hold the adapter's serial number and whatever the vehicle
  sent, the vehicle identification number among it. They go under `local/captures/`,
  which git ignores, with a name ending in `.raw.rec`, and nowhere else.
- Output of `obdkit` goes under `local/` too. Identifiers in it are masked unless
  `--show-identifiers` is given.
- `obdkit` appends what each of its commands did to a session log under
  `local/sessions/`, masked like its output, and `obdkit watch` shows that log live to
  the person at the vehicle (`docs/cli.md`, "The session log" and "The operator page").
  `obdkit-adapter` writes no such log.
- The scrubber passes no recording with a frame from a bus in it (#81), so no recording
  of these steps can be published. What goes into an issue is written by hand: which
  step, how it ended, and the shape of what was seen (an identifier, the length digit,
  how many bytes), never a frame's data, a vehicle identification number, a serial
  number or a part number. Issues are public.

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
- With nothing on the adapter's plug, run `obdkit-adapter probe` once. It ends in a CAN
  error, and it leaves the 500 kbit/s 11-bit preset stored in the adapter, which is the
  preset a restarted adapter comes back on (#97).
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

- Either command is the step: both make the same calls. `obdkit-adapter info` prints
  the adapter's serial number in full. `obdkit adapter` masks it unless
  `--show-identifiers` is given, puts the reading in the session log and on the
  operator page, and is the one to use when somebody or something else runs the
  commands for the operator (#133).
- First with nothing on the plug: the identity, `0.0 V` (`obdkit adapter` prints
  `0 V`, and `0.0` with `--json`), the selected protocol.
- Then plugged into the vehicle: the same identity and the battery's voltage.
- What is written: the initialisation (`docs/driver.md`, "Initialisation"), then
  `STDI`, `STIX`, `STSN`, `ATRV` and `STPRS`.
- Proves: the adapter is the one the driver knows, it is powered from the vehicle, and
  its voltage reading is plausible.
- Stops the procedure: any error, a voltage under 12.0 V or over 15.0 V, a firmware
  other than the one in `docs/driver.md`, "Status" (the measurements there are for that
  firmware; another one starts again from the adapter with no bus).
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
- Kept under `local/captures/`: the recording.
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
codes, then a few values, then one request to one control unit at `7E0`.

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
  if something needs it. No tool command does it yet (#112).

```sh
cargo run --bin obdkit-adapter -- run listen --record local/captures/first-vehicle-4.raw.rec
```

- What is written: `STP 33`, then the lines of entering (`STPC`, `STP 32`, `STCMM 0`,
  the open hardware filter, `STFAC`, two pass filters, `STM 100`), a space after one
  second if the count was not reached, the lines of leaving, and then the request of
  step 2 again.
- The filters are narrow and the count small: one 29-bit identifier, the range
  `18DAF100` to `18DAF1FF`, at most 100 frames in one second. On a bus that carries
  neither, the capture is empty, which is a result too: the lines were accepted on a
  live bus and the adapter was stopped. A wider listen needs the command of #112.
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

**No tool sends this frame in a build that is used on a vehicle** (#124). Until one
does, the procedure ends after 5a. When it does:

- What proves it worked: a well formed answer in the framing from the addressed unit.
  That is: frames from the answer identifier the sanction names, the first with the
  unit's address and the service plus 0x40 (`F9`) followed by the block that was asked
  for (`FB`). A unit gives that answer only to a frame it read as this request, which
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
    on the read list (`F5`, `FB`, `FC`) are all outside `A0` to `BF`, and for a read by
    identifier the driver refuses an identifier whose first byte is in that range, for
    this reason.
  - So in each of these cases the byte a unit would take for a service is not one the
    public description gives a meaning to. That is an argument from one public
    description, not from a unit: what a unit does with a frame whose marker is wrong,
    or with a service the description does not list, is not known.
- What stops the procedure: no answer (an empty list does not show that the unit was
  asked: the frame may have been another one), an answer that is not the one described,
  a CAN error, any other error. Do not send a second read to find out.
- What may be named next (#119): only what the answer and the public description
  support for that unit. One unit and one block at a time.
- Reported: to #116, that the read was answered in the framing, or how it failed. To
  #119, that the block exists on the unit type, without its contents.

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
  is permitted on it once the one before has been shown on it.
- Another vehicle starts at step 0.
- Move what was confirmed from the simulator-only lists to the confirmed lists in the
  Status sections of `docs/driver.md`, `docs/cli.md` and `docs/diagnostics.md`, in the
  pull request that reports it. Say which firmware and, by platform only, which kind of
  vehicle.
- Writing to a vehicle has its own gate (`docs/write-gate.md`), which starts from a
  vehicle on which this procedure is complete.
