# Writing to a vehicle

**Stage 1 of this document is built, and nothing of it has been sent to a vehicle or
to a real adapter.** The driver has the write module (`crates/obdkit-stn/src/write`),
and `obdkit` has `write` and `resolve` (`docs/cli.md`, "Writing"). All of it has run
against the simulated adapter only. The one operation, a clear of the stored trouble
codes of one control unit, has an empty list of unit types, so the tool as it is
built writes to no control unit until a reviewed change lists one (G4.3, decision
D8). Stages 2 and 3 are design and no code. Section 4 shows the shape of the types.
Where what was built differs, "As built" in that section says how, and section 10
says what has run where.

Writing to a vehicle is in scope and is a first-class capability of the library: part of
the same crates and the same command-line tool as reading, built to be used. A write is
a distinct, explicit, well typed operation that cannot be produced by accident, and it
always runs through one sequence, called the gate here: preview, save, check, send once,
read back, record.

The concern the sequence answers: a mistake could leave a car that does not start, or a
control unit that has to be replaced.

Scope of the protection: accidents, not adversaries. Wrong bytes, wrong car, wrong moment,
stale assumptions, a slip of the hand. Someone who opens the serial device with a terminal
program can send anything, and no design in this repository can prevent that.

Related: `docs/raw-can.md` designs raw CAN transmit. Control units that do not
speak ISO 15765-2 are written to through raw transmit, and such a write goes through the
gate in this document like any other.

## 1. Terms

- **Write**: any request that is not on the read-only list in
  `crates/obdkit-stn/src/request.rs`. That includes requests that carry no data but
  change state: clearing trouble codes, changing session, security access, reset,
  routines, input/output control. Tester present (3E) is not on the read-only list
  either: it reads nothing and keeps a non-default session open. Inside a write sequence
  that holds a session (stage 2 and later) it is sent by the gate, as a request of the
  write module to the target's physical address, never as a `ReadRequest`. For a
  manufacturer framing on raw CAN, a write is any frame whose service is not on that
  framing's read list (`docs/raw-can.md`, section 5).
- **Operation**: one reviewed, named thing the tool can do to one kind of control unit,
  for example "clear stored trouble codes". Operations are a list, not a general API.
- **Plan**: an operation bound at run time to one vehicle, one control unit and the exact
  bytes that would be sent.
- **Gate**: the code that turns a plan into bytes on the bus, and the sequence it follows.
  It is how a write is done, not a switch that turns writing on.

## 2. Failure model

What can harm a vehicle, what each failure looks like, and whether it can be undone.
"Recoverable" means with this tool and the saved previous value. "Workshop" means it needs
manufacturer tooling. "Replace" means the control unit may be beyond repair in the field.

| # | Failure | Mechanism | Worst case | Recovery |
| - | ------- | --------- | ---------- | -------- |
| F1 | Interrupted write | Power, cable, host sleep or adapter restart between the request and the unit finishing its non-volatile write, or between the frames of a write that takes several. | Corrupt or half-written value. For a data identifier the unit usually keeps the old value or flags a checksum fault. For a memory transfer (34, 36, 37, 3D) the unit may not boot. | Data identifier or configuration block: usually recoverable by writing again. Transfer: workshop or replace. Transfers are excluded entirely (section 6). |
| F2 | Wrong value | Wrong byte order, length, scaling, bit position or encoding. A wrong checksum computed by the host. A value valid for a different market or equipment level. | Unit accepts a syntactically valid value that is functionally wrong: a feature disabled, a warning lamp, a unit that refuses to operate. | Recoverable if the previous value was saved and the same identifier is readable. Otherwise workshop. |
| F3 | Low or unstable supply voltage | Ignition on with engine off drains the 12 V battery. A weak battery sags when a relay or pump switches. | Unit resets mid-write (F1), or refuses with NRC 0x93 (voltage too low). | Refusal is harmless. A reset mid-write is F1. |
| F4 | Wrong control unit | Wrong address, or the right address on a vehicle where a different unit sits there. A write on a functional or broadcast address reaches every unit that listens there. | A unit other than the intended one changes. | Depends on the unit. Unbounded in the broadcast case. |
| F5 | Wrong variant | Right unit type, different hardware or software version, where the same identifier has a different layout or meaning. | As F2, and the read-back may still match, because the bytes were stored as sent. | Recoverable from the saved value if noticed. |
| F6 | Wrong session or security state | The write needs an extended session or unlocked security and the unit is in another state, or the session expired (S3 timeout, 5 s) between steps. | Normally a refusal: NRC 0x7F (service not supported in active session), 0x33 (security access denied), 0x22 (conditions not correct). Repeated wrong keys cause a lockout (0x36, 0x37) that can persist across ignition cycles. | Refusals are harmless. A lockout clears with time on most units, never on some. |
| F7 | Bus disturbance | Transmitting at the wrong bit rate produces error frames. Other units log communication faults, and a unit in the middle of its own write could be interrupted. An adapter left on automatic protocol selection transmits at several bit rates. | Stored communication trouble codes, warning lamps until the next ignition cycle. In the worst case it contributes to F1 on another tester's operation. | Usually clears with an ignition cycle and a code clear. |
| F8 | Adapter restart mid-sequence | The adapter restarts on its defaults, where it sends a line of hex digits as a request on the functional address, and it can start reading in the middle of a line (measured, `docs/driver.md`). | A request the gate did not build reaches every unit (F4). | Prevented by the line terminator for a line that arrives without a gap (G6). The residue is characters lost from the middle of a line (#100). |
| F9 | Tester present timing | Too slow: the session falls back to default and security locks again between steps. Sent to the functional address: holds open sessions on every unit, including one another tester opened. | Too slow is a refusal (F6). Too broad interferes with another tester. | Harmless if the gate re-checks state before writing. |
| F10 | A second tester on the bus | Another diagnostic tool, a telematics dongle or an insurance plug shares the diagnostic identifiers. Answers get mixed up, sessions are changed underneath the tool, both write. | Reading the other tester's answer as the read-back. Writing into a state someone else set up. | Prevented, not recovered: detect and refuse. |
| F11 | Stale assumptions about adapter state | Filters, header, timeout, protocol or echo are not what the driver last set. | Request to the wrong identifier, or an answer from the wrong unit accepted. | The driver refuses a request on a setup that predates a resynchronisation, and a write names its identifier in its own line (G6). |
| F12 | Replayed data from another vehicle | A saved value, a plan or a captured trace from vehicle A is applied to vehicle B. Coding often embeds the VIN, equipment and a checksum. | As F2 or F5. Units that cross-check the VIN may refuse to operate together. | Recoverable from B's own saved value. Workshop if none was saved. |
| F13 | Unknown outcome | The request went out and no answer came back (lost frame, timeout shorter than the unit's response-pending period, serial fault). | The tool does not know whether the unit changed. A blind retry applies a non-idempotent operation twice. | Read back to find out. Never retry blindly. |
| F14 | Lost evidence | Clearing trouble codes erases freeze frames and resets the emissions readiness monitors. | A fault can no longer be diagnosed. An emissions inspection can fail until the monitors complete again, which takes specific drive cycles. | Not recoverable on the vehicle. The saved copy is all that is left. |
| F15 | Physical hazard | Input/output control and routines move actuators: pumps, fans, throttle, brakes, windows, high voltage contactors. | Injury or mechanical damage. | Not a data problem. Not covered by this design (section 6). |

Three conclusions shape everything below:

1. The dangerous failures are not refusals. A control unit that answers with a negative
   response has protected itself. The danger is a write that is accepted and wrong
   (F2, F4, F5, F12), interrupted (F1, F3) or of unknown outcome (F13).
2. Reading back is necessary and not sufficient. It proves the bytes were stored, not that
   they were the right bytes (F5).
3. Some operations have no undo (F14, anything with a counter or a lockout). They need a
   higher bar than reversible ones, not the same one.

## 3. The sequence

The steps every write goes through, each as a requirement that a test or a reviewer can
check. "Refuse" means: nothing that changes state is sent, the reason is recorded and
shown, the exit status is non-zero.

### G1. Preview first, then an explicit execute step

- G1.1 A write command without `--execute` is a dry run. It listens, which sends
  nothing, and sends read-only requests only: through `can_request` on ISO 15765, and
  on a raw framing as read frames of a raw session under the plan's sanction (section
  4), so a dry run there transmits raw frames that the framing accepts as reads. This is how `tools/stnflash.py update` works: it
  checks everything and writes nothing unless `--execute` is given, and `--execute` also
  needs the SHA-256 of the firmware file.
- G1.2 A dry run performs every check that needs no state change: identity (G4), current
  value (G2), voltage (G3), provenance (G7), the evidence from the vehicle (G8). It
  prints the exact
  bytes it would send, frame by frame for a raw framing, to which identifiers, in which
  order, the value read, the value expected after, which bytes differ between the two,
  and the plan digest (G5). One thing is never shown: the code of an unlock frame is
  printed as a placeholder of its length (G1.6).
- G1.3 A dry run does not enter a session and does not unlock anything, so it cannot show
  whether the unit would accept the write. The report says so.
- G1.4 `--execute` takes the plan digest that a dry run printed and asks for a typed
  confirmation (G5). There is no environment variable, configuration file or default
  that implies `--execute`, supplies the digest or stands in for the confirmation.
- G1.5 The preview shows request bytes in full, since that is its purpose. Bytes read
  from the vehicle go to the audit record (section 7) and are shown on the terminal in
  decoded form only. Errors of the write path do not quote adapter lines or frame bytes
  when printed (the driver's `Detail`): a quoted reply can hold a VIN or a serial number.
  The audit record keeps them in full.
- G1.6 **Redaction.** A security code, and any seed or key a control unit sends or is
  sent in an unlock, is never printed in a preview or anywhere else, and never written
  to an intent record or the audit record. Where the bytes of an unlock frame are shown
  or recorded, the code bytes are replaced by a placeholder, and the record says that
  an unlock was sent and how long the code was. This rule comes before G1.2, G9.2 and
  section 7, which otherwise show and record every byte.

### G2. Read and save first, read back after

- G2.1 Before a write, the gate reads the value the write would change, twice, from the
  target unit. For a write that replaces a block, that is the whole block. The two reads
  must be byte-identical. A negative response, no answer, a block of the wrong length or
  a difference is a refusal.
- G2.2 The value is written to the audit record and flushed to disk (`fsync`) before any
  state-changing request is sent, including a session change or an unlock. If the flush
  fails, refuse.
- G2.3 An operation whose target cannot be read back with a read-only service is not
  eligible, with one exception: operations that are irreversible by nature (clearing
  codes), where G2.1 saves everything the operation destroys (all codes with status, and
  freeze frame or snapshot data for each).
- G2.4 Immediately before sending, the gate reads the value again and compares it with
  the value the dry run saved under this digest (G5.2), not only with its own first
  read. A difference means something else changed the unit since the preview: refuse.
  For a clear the value is every answer that was saved: the code list and the
  snapshot and extended data records of each stored code, byte for byte. A unit
  whose records hold a counter that moves by itself (an occurrence or an ageing
  counter) is refused whenever it has moved, and another dry run is made. That is
  the stricter reading, and it does not make the gate unusable by construction:
  such counters move with ignition cycles and new faults, not between a dry run
  and an execute at a standing vehicle. Whether a unit's records move faster than
  that shows in its first dry runs (#151).
- G2.5 After the write, the gate reads the value twice and compares it with the expected
  post-value defined by the operation. Match: verified. Mismatch: section 8. The
  expected value need not be bytes. For a clear it is a rule on the status of every
  code the unit lists (section 6, stage 1).
- G2.7 A value that shows that the operation has nothing to do is a refusal: a clear
  on a unit with no stored code would erase nothing and still start the readiness
  monitors again.
- G2.6 If the operation definition says the value takes effect after an ignition cycle,
  the tool asks for one and reads again before reporting success.

### G3. Supply voltage

Two measurements exist and neither is sufficient alone:

- **Adapter** (`Adapter::voltage`, `ATRV`): the voltage at the OBD connector's battery
  pin, as the adapter measures it. Always available. It is not the voltage at the control
  unit, it depends on the adapter's calibration, and its accuracy on this adapter is
  unverified (to be measured: compare with a multimeter across 11 to 15 V, #117).
- **Control unit**: the unit's own supply reading, where one is available by a read-only
  service (OBD service 01 PID 42, control module voltage, on engine control units; a
  manufacturer data identifier elsewhere). This is the voltage that matters, but not
  every unit offers it.

Requirements (decision D5 has the reasons for the numbers):

- G3.1 Take 5 adapter readings over 5 seconds. Refuse if any is below 12.2 V or above
  15.0 V, or if the spread exceeds 0.3 V. From stage 2 on the floor is 13.0 V, which
  shows that a supply is connected and not only a battery.
- G3.2 If the operation definition names a control unit voltage reading, read it. Refuse
  if it is below 12.0 V or above 15.0 V, or differs from the adapter's reading by more
  than 0.7 V (a difference that large means one of the two is wrong). Stage 1 reads
  OBD service 01 PID 42 over the legislated address and holds every unit that
  answers to these limits. Where none answers, the adapter's reading stands alone,
  and the report says so.
- G3.3 Repeat one adapter reading immediately before the write. Same limits.
- G3.4 For any operation that holds a non-default session or sends more than one
  state-changing frame, the user confirms that a battery maintainer or power supply is
  connected, or that the engine is running where the operation definition allows that.
  The confirmation is recorded. This cannot be measured, which is why G3.1 also rejects
  an unstable reading. A clear does neither, so stage 1 asks no such question.
- G3.5 The host is a power source too. Refuse to start unless the host is on mains
  power or its battery is at 50 % or more. A power state that cannot be read is a
  refusal. Hold a sleep-prevention assertion for the length of the sequence: a host
  that sleeps restarts the adapter (F8).
- G3.6 A voltage reading that cannot be parsed, or an adapter that reports a voltage near
  zero (nothing on the battery pin), is a refusal, not a skipped check.

### G4. One identified control unit on one identified vehicle

Nothing about which vehicle or control unit is connected is taken from a file alone. Files
say what is expected. The bus says what is there.

- G4.1 **Vehicle**: the VIN, read at run time. On a vehicle with UDS and legislated OBD
  it is read from two places where the vehicle offers both: OBD service 09 infotype 02,
  and data identifier F190 from the target unit. If both answer they must agree. On a
  manufacturer framing it is read from the block the operation definition names (on the
  Volvo P1 platform, the identity block of the central module). If no VIN can be read,
  refuse.
- G4.2 **Control unit**: its request and response identifiers (and its address inside a
  manufacturer framing), plus the identification the unit reports: F187 (spare part
  number), F188 or F189 (software number and version), F191 (hardware number), or the
  manufacturer's equivalents named in the operation definition. At least a part number
  and a software version are required. Read here as: F187, and at least one of F188
  and F189, which this requirement names together as the software's number and
  version, and of which G8.2 takes the number for the unit type. Requiring F189
  alone would refuse a unit that identifies its software by F188 only, and gain
  nothing, since the type is matched on every one of the three exactly as the unit
  reports it, an identifier it does not report included. The serial number (F18C)
  is read where the unit reports one.
- G4.3 The operation definition lists the exact part and software numbers it has evidence
  for. A unit not on the list is refused. There is no wildcard and no "newer than".
  The list is compiled in and starts empty. A dry run on a unit that is not on it
  still makes every read and check and keeps its record, which is the read-only
  evidence of G8.2 for that type, and ends as a refusal. The type goes on the list by
  a reviewed change that cites that record.
- G4.4 The target is a single control unit. A plan cannot be made for a functional
  address. This is a property of the plan type, not a check. Where a framing sends every
  request on one shared identifier and names the unit in the data (the P1 framing sends
  on `000FFFFE` with the unit's address in byte 1), the unit address is part of the plan
  and of every frame the gate builds.
- G4.5 Where the protocol has sessions, the unit must report the default session
  (F186 = 01) before the gate starts. Any other session means another tester is, or just
  was, talking to it (F10): refuse. A unit that does not report F186 cannot be shown
  to be in its default session and is refused as well.
- G4.6 Identity is read again in the same adapter session as the write. A plan made
  before an adapter restart, a reconnect or a protocol change is void. The gate's own
  listen (G4.9) and its own entering of a raw session are not such a change: both come
  before the identity reads of the run.
- G4.7 The VIN and serial numbers go to the audit record under `local/` and nowhere else.
  Console output shows the last 6 characters of the VIN.
- G4.8 **Per-vehicle approval.** A write is only planned for a vehicle that is listed in
  `local/vehicles.yaml` as one that may be written to: by its full VIN, and by the
  target unit's serial number as well where the unit reports one, so a control unit
  moved between two cars is noticed. The entry is made by hand. It is the owner's
  statement that this car is theirs to change. A vehicle or unit that is not on the
  list is refused, with the last 6 characters of the VIN shown. The entry also records
  where the vehicle's records are kept (G5.2). `docs/cli.md`, "The vehicles file",
  has its form. It has no way to say "any unit".
- G4.9 **No second tester.** Before anything else on the bus, the gate listens
  (`Adapter::listen`) for a short time on the target's request identifier and on the
  functional request identifier of the protocol (on a framing with one shared request
  identifier, that identifier). The gate sends nothing while it listens, so any frame
  heard there is another tester's: refuse. A listen that fails for any reason is a
  refusal too. The dry run does the same. It listens for 2.5 seconds, longer than the
  two seconds within which a tester that holds a session open sends again (G9.4).
  The adapter listens on a raw preset, and has none at 250 kbit/s (#114): on those
  protocols the gate refuses.
- G4.10 **Standing still.** The gate reads the vehicle speed where the operation
  definition names a reading for it, and refuses unless it is zero. For a unit class
  that should report a speed, a speed that cannot be read is a refusal. Stage 1 names
  OBD service 01 PID 0D over the legislated address for every unit: at least one
  control unit has to report a speed, and every one that does has to report zero.

The order at execute: listen (G4.9), then set up the target or enter the raw session,
then identity (G4.1 to G4.8) and the prechecks (G3, G4.5, G4.10), then the re-read of
G2.4 as the last thing before the first state-changing request.

As built, a person types between those, and may take any time. So the order is:
the listen, the identity and every precheck, and the plan held against the dry
run; then the authentication and the typed confirmation; and then, straight before
the write, all of it again that can have changed: the listen (G4.9), the session
(G4.5), the adapter's five readings and the units' voltage (G3.1, G3.2), the speed
(G4.10), the host's power (G3.5) and the value (G2.4). Then the intent, one more
voltage reading (G3.3), and the request.

### G5. The plan digest binds the execute step to what was previewed

- G5.1 A **plan digest** is a SHA-256 over: operation name and definition version, VIN,
  control unit identifiers and identification strings, the exact request bytes in order
  (with the code of an unlock left out, G1.6), the saved current value, the expected
  post-value, the tool's version and commit, and sixteen random bytes drawn for that
  dry run and kept in its record. Two dry runs of a unit that has not changed have
  two digests, so a digest that was used up can be followed by another.
- G5.2 **One store.** Records live in one location, `writes` under the `local/` of
  the checkout the tool was built from, with one directory per vehicle. The
  vehicles file is `vehicles.yaml` in the same `local/`. Neither has an option on
  the command line and neither depends on the directory the tool is run in, so
  that an intent with no outcome, a used digest or a failed unlock on record
  cannot be hidden by pointing the tool elsewhere. The vehicle's entry in
  `local/vehicles.yaml` names the store, and the tool refuses when it is another
  place. A vehicle's directory has a random name, `vehicle-` and sixteen hex
  digits, kept in an index in the store that only this user can read: no path
  derives from a VIN, so the path of a record can be printed, logged and typed.
  The VIN is in the records. The dry run writes its record there: the report, the
  saved value and the digest. `--execute --plan <digest>` looks the digest up in
  that vehicle's directory and refuses if no dry run record for it is found there.
  A digest typed from memory, copied from another machine or made by a build that
  keeps its records elsewhere does not execute. What remains possible for someone
  who edits files by hand: another build of the tool has another `local/`, and a
  mark or a record that is removed by hand is gone (section 7 says what the store
  holds against that and what it does not).
- G5.3 Execute then reads everything again, recomputes the digest from those fresh
  reads and proceeds only if it equals the one given. Any difference (another car,
  another software version, a value that changed, a tool rebuild) is a refusal that
  says which part differs.
- G5.4 A digest covers one operation on one control unit of one vehicle. There is no
  digest for a batch, a vehicle or a session.
- G5.5 Each execute is one attempt. The digest is marked used in the vehicle's
  directory when the first intent record is written (G9.2), which is before the session
  change and before any unlock, and a second `--execute` with it is refused whether or
  not the first succeeded. Another attempt starts with another dry run, which reads the
  unit as it is by then.
- G5.6 Execute asks for a typed confirmation on a terminal: the operation name and the
  last 6 characters of the VIN. It has no flag that supplies them. Before it asks,
  it has the operating system authenticate the person at the terminal.
  - **What is built.** The tool refuses unless standard input and standard error
    are a terminal. It then runs `/usr/bin/sudo -k`, `/usr/bin/sudo -k -n -v` and,
    with the terminal attached, `/usr/bin/sudo -k -v`, and `/usr/bin/sudo -k` again:
    the system asks for the account's password, or what it has in its place.
    Nothing is run as root and nothing sudo prints is read. The asking call keeps
    no authentication: with `-k`, sudo's manual says, an option that may need a
    password ignores the cached credentials and does not update them. The last
    `-k` is for a sudo that does not do as that manual says. The first `-k` ends the
    person's own sudo session in that terminal. An account that sudo lets through
    without asking, an account that may not use sudo, and a system without sudo
    are refused. Then what was typed ahead is discarded, the question is written,
    and one line is read.
  - **What the terminal check shows, and what it does not.** It stops input that is
    piped or redirected, and a tool that is run without a terminal. It does not
    stop a program that gives the tool a pseudo-terminal: such a program passes the
    check, and the line to type follows from what a dry run prints.
  - **What the authentication shows, and what it does not.** It shows that someone
    who can authenticate as the account was at the terminal. A program that an
    agent runs does not hold the account's password. One that does hold it passes.
    Where sudo takes a fingerprint in place of the password (on macOS, `pam_tid`),
    a program that gives the tool a pseudo-terminal needs no password: only a
    person who touches the sensor when the system asks, on a prompt that person did
    not start. Whether the probe `sudo -k -n -v` itself raises that prompt is open
    (#150).
  - No argument, no environment variable and no file supplies the confirmation or
    the password. The operator page shows that the tool waits, and grants nothing
    (#135).

### G6. The adapter must be the one that was set up: the line terminator

Measured on a real adapter: a restarting adapter can start reading in the middle of a
line, and on its defaults it sends any line of hex digits as a request on the functional
address. For a read that would be a stray read. For a write it is F8. The driver's rule
for every line answers it (`docs/driver.md`, "Line tails and the terminator"), and a
write is sent under it:

- G6.1 Initialisation turns the adapter's batched commands on. Every line the driver
  writes after that is one command, a `|` and the no-op `ATSS`. A restarted adapter has
  batched commands off and refuses a line with a `|` in it, and no end of such a line is
  hex digits.
- G6.2 A write is never a line of hex digits. On ISO 15765 it is
  `STPX h:<identifier>, d:<bytes>|ATSS`, the shape of a read line, which has run on
  the real adapter (`docs/driver.md`). The identifier it goes to is in the same line
  as its data. The time the adapter waits for its answer is not in the line: the
  manual has `t:` only override the timeout set with `STPTO`, and the gate sets
  that one (`STPTO 5100`) straight before the write and has the adapter confirm it.
  The function that sends refuses unless the adapter has answered `OK` to that
  timeout since it was initialised, and adaptive timing is off (G9.6). A timeout in
  the line would be digits that a run of lost characters can join to the
  identifier: without `7E0, t:5` the line `STPX h:7E0, t:5100, d:14FFFFFF` is the
  clear on 100, and without `E0, t:51` the clear on 700, which the read back of the
  target cannot see. A write on a raw framing is the raw transmit line of
  `docs/raw-can.md`, which has the same shape and its window in `t:`.
- G6.3 The reply to the write line must end with the `OK` of `ATSS`. Only an adapter
  with batched commands on, one that has not restarted since initialisation, prints it.
  That `OK` is the proof, in the reply to the write itself, that the write was run by
  the adapter the gate set up. It costs no extra exchange and leaves no interval between
  a check and the write.
- G6.4 The outcome is `Refused` in exactly one case: the reply starts with an echo that
  equals the whole line the gate wrote, character for character, and the answer after it
  is `?`. That is a restarted adapter that read the whole line and refused it, and
  nothing was transmitted. Every other reply without the `OK` is an unknown outcome
  (F13): an echo of part of the line, an echo that differs in any character, a timeout,
  a restart banner, anything unexpected. The write may have gone out. Section 8.
  A reply that has the `OK` is still an unknown outcome when it is not a clean answer
  of the unit: an error message of the adapter (`CAN ERROR` does not end a batch), a
  frame from another identifier, frames that make no whole message.
- G6.5 The line must be idle at the moment of sending (`command_if_idle`, as for reads).
  Any byte arriving unprompted before the write is a refusal.
- G6.6 This is the channel's rule for every line, reads and writes alike. It is not an
  option of the gate and cannot be left off.

What it leaves open, each tracked by an issue:

- Characters lost from the middle of a line (#100). On an adapter that has not
  restarted the reply is whole, so the gate cannot tell. What every run of lost
  characters, of any length and from any place, makes of the write line
  `STPX h:7E0, d:14FFFFFF|ATSS` on the simulated adapter, which a test holds to
  this list:
  - The clear itself, to the target: a space lost, the terminator (an unknown
    outcome, since its `OK` is missing), or the beginning of the line up to the
    data, which leaves digits that go to the identifier of the setup (`ATSH`), the
    target.
  - Nothing sent: anything else lost from `STPX`, a parameter letter, a colon, a
    comma, any digit of the identifier (on the simulated adapter, which takes three
    digits or eight), an odd number of digits of the data (on the simulated
    adapter, which answers such a `d:` with `?`: see below), or a run that joins the
    identifier to the data. No run leaves another identifier in the line: without
    its `d:` the line has no data, and with it the identifier keeps its own end.
  - Ten other requests, each to the target, by the identifier of its setup:
    - `14 FF FF` to 7E0: the clear with a group of two bytes. ISO 14229-1 has a
      unit refuse it for its length. KWP2000 gives a clear a group of two bytes,
      and `FF FF` is its every group: a KWP2000 unit on CAN may take it as a clear.
      It is still a clear, of the same unit, and the answer and the read back say
      what it did.
    - `14 FF` to 7E0 and `14` to 7E0: the clear with a group of one byte and of
      none, which ISO 14229-1 has a unit refuse for their length.
    - `1F FF FF` to 7E0, `1F FF` to 7E0 and `1F` to 7E0, and `FF FF FF` to 7E0,
      `FF FF` to 7E0 and `FF` to 7E0: request services ISO 14229-1 does not
      define.
    - `4F FF FF` to 7E0: the beginning lost up to the first digit of the data
      leaves seven digits, and the adapter drops the last (as it was measured to
      do with a line of hex digits, `docs/driver.md`). 4F is in the range ISO
      14229-1 gives to the answers of OBD services, not to a request.
  - On the simulated adapter no such run leaves a service of the "Never" list, or
    OBD service 04, which section 6 puts outside what the gate will build.
  - **An odd number of digits in `d:` is an assumption of the simulator.** The
    manual does not say what `STPX` does with one. Two other readings are possible
    on the real adapter, and they differ:
    - It drops the last digit, as it was measured to do with a line of hex digits.
      Then `d:1FFFFFF` is `1F FF FF`, `d:14FFFFF` is `14 FF FF` and `d:4FFFFFF` is
      `4F FF FF`, and every other odd run gives a request already in the list above.
    - It puts a 0 in front. Then a lost `1` gives `04 FF FF FF` to 7E0, which a unit
      may take as OBD service 04, clear emission-related diagnostic information,
      which also sets the readiness monitors back: a request outside what the gate
      will build (section 6, stage 1 and "Never").
      `d:1FFFFFF` gives `01 FF FF FF`, a read of OBD service 01, and the others
      give `01 4F ...` and `0F ...`.
    Which one the adapter does is to be shown on the real adapter with no bus,
    with `STPX h:7E0, d:14FFFFF|ATSS`: `?` is the simulator's reading, `CAN ERROR`
    is one of the other two (#150). No unit type is listed before that is known
    (section 6).
  - A lost carriage return leaves the write line waiting in the adapter until the
    next carriage return, which the resynchronisation of the reinitialise after the
    unknown outcome writes: the clear can go out then, and the wait for the cap
    follows it.
  - Not gone through: losses in two or more places of one line, which make more
    than this list. Not covered by the simulator: a real adapter may take an
    identifier of other than three or eight digits (`h:7E`, `h:E0`) and send the
    clear to it, which the read back of the target cannot see.
  On a restarted adapter, a line that loses both its beginning and its terminator
  leaves hex digits that are broadcast. Not observed in 320 trials. The read-back
  (G2.5) is what catches a wrong write to the target. Decision D6.
- A stored serial rate the session does not use, so that a fully reset adapter cannot
  hear the driver at all (#96), and what the adapter does on a real supply dip (#98).
- On a bus: the confirmations listed in #99, and what a request sent with `STPX` looks
  like there (#91). The rule itself is measured on a real adapter with no bus attached.

### G7. Provenance of the bytes

Builds on the provenance recorded in vehicle definitions (`docs/definitions.md`).

- G7.1 Every byte of a write request is derived from an operation definition. The
  definition records, for the service, the identifier, the data layout (length, byte
  order, scaling, bit positions) and the session and security preconditions: where each
  came from.
- G7.2 Acceptable evidence is either **two independent sources** that agree, or **one
  observed trace** of a known-good tool performing the same operation on a control unit
  with the same part and software numbers.
- G7.3 Independent means not derived from one another. Two community databases that copy
  the same origin count once. A published standard (ISO 14229, ISO 15031, SAE J1979) is a
  source for what it standardises: service 14, service 04, the F1xx identifiers.
- G7.4 A trace is evidence for exactly the bytes observed. Generalising a trace to other
  values needs a second source for the layout.
- G7.5 Traces contain VINs and serial numbers and live in `local/captures/`. The tracked
  definition cites a trace by its SHA-256 and a description, never by content. Raw
  receive (`docs/raw-can.md`, section 3) is the tool that makes such a trace.
- G7.6 Values are never free bytes. A parameterised operation takes a typed value, checks
  it against a range or an enumeration in the definition, and encodes it itself.
- G7.7 A value saved from one vehicle is never a source for another. A restore (section
  7) is only possible to the control unit the value was read from: same VIN, same serial
  number where the unit reports one.
- G7.8 **Bytes the host computes** (a checksum, a length, a counter) need the same
  evidence for the algorithm as any other byte, and one more check at run time: the
  algorithm, applied to the block just read from this unit, must give the value the unit
  itself stores there. If it does not, the layout is not the one the definition
  describes: refuse. Example: the configuration block of the Volvo P1 central module
  carries an 8-bit additive checksum over its option bytes. A plan that changes one
  option byte recomputes it, and only after the same sum over the unchanged block has
  matched the stored checksum.
- G7.9 The definition is reviewed in a pull request. The evidence is listed in the
  definition and repeated in the dry run report.

### G8. Evidence from the vehicle itself, read-only first

The control unit an operation is proven on is the one in the vehicle. No bench rig and
no second unit of the type stand between the design and the vehicle, so the evidence
is gathered there, in the order that changes least first.

- G8.1 Every operation runs against the simulator in CI, including every abort path in
  section 8, and with fault injection: missing answer, response pending longer than the
  timeout, a negative response at each step, adapter power cycle at each step, a second
  tester sending on the same identifiers. That is evidence about the gate, not about
  any control unit.
- G8.2 **Read-only evidence, before the first write of an operation on a unit type.**
  A unit type is a part number and a software number, the pair G4.3 matches on. On a
  vehicle that has been through `docs/first-vehicle.md`, and with requests that only
  read:
  - the identity of the unit, read and matched (G4.1 to G4.8);
  - the value or block the operation would change, read twice and the same both times
    (G2.1), and read again in a later ignition cycle with the same result where the
    value is not one that changes by itself;
  - every byte the host would compute (a checksum, a length, a counter) reproduced from
    what the unit stores: the algorithm applied to the block as read gives the value
    the unit holds (G7.8);
  - the second-tester listen (G4.9), which hears nothing;
  - a complete dry run (G1), whose report shows all of the above.
- G8.3 **The first write of an operation on a unit type is the smallest reversible
  one**, with its backup written and mirrored (G2.2, section 7) and its read back
  (G2.5): one value, changed to another value that the definition has evidence for
  and that the same operation can put back, and then put back from the tool's own
  record (section 7) and read back again. An operation has no larger form on a unit
  type until that pair, the change and its restore, is on record for the type. Where
  an operation has no reversible form (a code clear), its first use on a unit type
  rests on the read-only evidence of G8.2 and on the record of everything it destroys
  (G2.3), and what it changed besides is read afterwards and recorded as evidence for
  that type.
- G8.4 The evidence is a record under `local/` naming the operation, the definition
  version, the unit's part and software numbers, the tool commit and the results of
  G8.2, and after the first write those of G8.3. As built, it is the record of a
  completed dry run, and the entry of the unit type in the operation's list cites it
  by SHA-256 and a description. The gate requires the record of G8.2
  for the same operation, definition version and unit type before any execute, and
  the dry run report prints it. A changed definition needs the evidence again. A unit
  with another part or software number has no evidence and so no operation (decisions
  D2 and D8).
- G8.5 **What is given up without a bench**, stated so that nobody takes G8.3 for
  more than it is. A bench rig (issue #4) would give the fault injection of G8.1
  through a real adapter on a real bus, a second interface that shows the frames of a
  write as they are on the wire, and a unit that may be lost. None of these is a
  condition, and so:
  - The first write ever sent on a bus is the first real exercise of the gate, the
    record store and the terminated line, and by the build order of section 6 it is a
    code clear (stage 1), which has no reversible form. "The smallest reversible one"
    describes the first write of an operation that has such a form. It does not
    describe the first write of all. A clear is irreversible in what it erases, which
    is why everything it erases is read and recorded first (G2.3), and why it comes
    first all the same: it carries no data that can be wrong, needs no session and no
    security access, and a clear that reaches a unit it was not meant for is bounded.
  - Where a vehicle offers a reversible write that needs no security access and no
    session change, on a unit whose loss would not stop the vehicle, that write is
    made before the first clear, changed and put back as G8.3 says, so that the gate's
    first exercise on a bus can be undone. Where it offers none, the first exercise is
    the clear, and the dry run report says so.
  - What a restarted adapter does with a write line on a bus is not confirmed before
    the first write (#99). What bounds it: the sweeps on the real adapter with no bus,
    in which a line as the driver writes it was refused whole or in part and never
    transmitted (`docs/driver.md`, Status); the `OK` of the terminator in the reply to
    the write itself, which only an adapter that has not restarted prints (G6.3); and
    the rule that every reply without that `OK`, other than the whole line echoed and
    refused, is an unknown outcome and never a retry (G6.4, G9.1, section 8).
  - Characters lost from the middle of a write line (#100) are not bounded by any of
    that. Decision D6.
  Each of these is a reason to keep the first write as small as it can be.

### G9. Sequence, timing and "never retry"

- G9.1 The gate sends each state-changing request exactly once. There is no retry of a
  write, at any layer, for any reason.
- G9.2 Before each state-changing request, the gate appends an intent record (the exact
  bytes, with the code of an unlock redacted, G1.6) to the audit log and flushes it. The
  first one is written before the session change, so before any unlock and well before
  the write. An intent with no outcome record after it means "may have been sent".
- G9.3 **Sessions.** A session change (10 03) is confirmed by reading F186 afterwards. The
  timing values in the positive response (P2 and P2*) set the timeouts for the rest of
  the sequence. The programming session (10 02) is never requested.
- G9.4 **Keeping the session.** S3 is 5 s. The gate sends tester present (3E) to the
  target's physical address, never the functional one, whenever more than 2 s have passed
  since the previous request. If more than 4 s pass for any reason, the gate treats the
  session as lost: it re-reads F186 and, if the unit is back in default, aborts before
  writing.
- G9.5 **Response pending.** NRC 0x78 is not a refusal. The gate waits P2* after each
  one, for as long as the unit keeps sending them, up to a cap in the operation
  definition. Running out of patience is an unknown outcome (F13), not a failure. The
  adapter's own timeout has to be long enough that the final answer is not lost
  (`docs/driver.md`, "Response pending"; unconfirmed on a bus, #32).
- G9.6 **Adaptive timing** is switched off for the write exchange and a fixed timeout
  used, so a fast earlier answer cannot shorten the wait. Stage 1: 5.1 seconds (the
  default enhanced response time of a control unit, 5 s, and a margin), set as the
  adapter's response timeout (`STPTO`) straight before the write. The write line
  carries no timeout of its own (G6.2), and the function that sends refuses unless
  the adapter has confirmed that one and adaptive timing is off. The host
  gives the unit the operation's cap for its answer, 30 seconds for a clear, and the
  adapter one more window and two seconds to return its prompt: 37.1 seconds in
  all. An answer that comes within 30 seconds is taken, a later one is an unknown
  outcome. Both settings are put back to what the caller had after the read back,
  so that one that cannot be put back does not cost the read back: the reads of the
  read back wait as the write did. After an unknown outcome the adapter has been
  initialised again, which sets its defaults, and the caller's settings are put
  back on it all the same. One that cannot be put back is recorded, and the driver
  is stopped until the adapter has been initialised again.
- G9.7 **Leaving.** After the read-back the gate returns the unit to the default session
  (10 01) and confirms with F186. If that fails, the session expires by itself 5 s after
  the last request. The tool waits, re-reads F186 and reports the state it found.
- G9.8 The gate does not send ECU reset (11). Where a value needs a restart to take
  effect, the user cycles the ignition (G2.6).
- G9.9 Between the first state-changing request and the last, nothing else uses the
  adapter. The gate holds `&mut Adapter` for the whole sequence.
- G9.10 **A write of several frames.** Where the host builds the frames of a long write
  itself (a raw framing), every frame is a state-changing request for G9.1 and G9.2, and
  the frames go out as one line to the adapter where the framing allows it
  (`docs/raw-can.md`, "Messages of several frames"). A fault after the first frame and
  before the last is an interrupted write (F1): the gate stops, waits out the unit's own
  timeout and reads the block back.

G9.3, G9.4 and G9.7 describe UDS. A manufacturer framing has its own keep-alive and its
own states, and the operation definition has to give them with their evidence.

## 4. How a write is typed

### Where the code lives

Writing is part of the library, in the crates that read:

- `obdkit-stn` gains a `write` module with the operations, the plan and the executor.
  It is compiled always. Rust privacy stops at the crate boundary, so the executor sits
  in the crate that owns the private `channel`: no public function anywhere accepts a
  non-read request as bytes.
- The record store on disk is in `obdkit-stn` as well, in `src/write/store.rs`: the
  one implementation of `Records` that keeps records, next to the gate that writes
  them, so that the gate's tests run with it (`src/write/store_tests.rs`). Its files
  are made and written through the crate `obdkit-local`, which also opens the tool's
  session log and captures. That puts file and git code inside the crate's privacy
  boundary, where Rust does not stop it from naming the link, the channel or the
  sealed types. What guards it is a check of its text in `tests/public_api.rs` and
  review: the only paths into the crate are its two `use` lines, which name the
  gate's record types and `CanId`; it names no adapter, link, channel, request,
  sealed type, gate or transmit code, calls no `.write_all`, `fs::write`,
  `File::create` or `OpenOptions` and nothing of `std::process`; and no other file of
  the driver calls `obdkit-local`.
- The command-line tool `obdkit` (`crates/obdkit-cli`, `docs/cli.md`) gains the write
  commands (plan, execute, restore, resolve) next to its read commands, with the
  vehicles file and the terminal interaction, and uses the driver's record store.
  Built: `write OPERATION` (the dry run, and with `--execute --plan <digest>` the
  execute) and `resolve RECORD`. `restore` belongs to stage 2.

What stays as it is: `link` and `channel` are private. `Adapter::can_request` keeps
taking `ReadRequest` only, and the read-only list does not grow. The crate's guarantee
gains a sentence: a request can only be a read-only service, a raw frame of a session
can only be a read of a framing under a sanction (`docs/raw-can.md`, section 4), and a
write can only come out of a plan built from a listed operation and run-time reads.
`AGENTS.md`, `docs/driver.md` and the crate documentation state all three, and
`tests/public_api.rs`, `src/api_guarantees.rs` and the documentation tests of the write
module pin the third.

### Types

Illustrative signatures. The invariants are in the comments.

```rust
// crates/obdkit-stn/src/write/mod.rs

/// A reviewed operation. Values of this type exist only as items in this module's
/// list. No public constructor, no Deserialize.
pub struct Operation { /* name, version, stage, steps, unit list, evidence */ }

/// The list. Adding an entry is a reviewed change to this file.
pub fn operations() -> &'static [Operation];

/// What the bus said is connected. Built only by `Connected::identify`, from run-time reads.
pub struct Vehicle { /* vin */ }
pub struct ControlUnit { /* physical target, part, software, hardware numbers */ }

/// A typed parameter. Checked against the operation's range and encoded by the
/// operation, never by the caller.
pub enum Value { None, Unsigned(u32), Choice(&'static str) }

/// Where a control unit is reached.
pub enum UnitTarget {
    /// ISO 15765: one control unit by request and response identifier.
    Iso15765(CanTarget),
    /// A framing on raw CAN: the protocol, the identifier requests go out on, the
    /// unit's address inside the framing, and the identifier it answers on.
    Raw { protocol: RawProtocol, framing: Framing, request: CanId, unit: u8, answers: CanId },
}

/// The adapter, borrowed for the whole sequence, plus the identity read through it.
/// For a raw target it holds a `RawSession` for the whole sequence.
pub struct Connected<'a> { /* &'a mut Adapter or RawSession<'a>, Vehicle, ControlUnit */ }

impl<'a> Connected<'a> {
    /// Listens for a second tester, then reads VIN and unit identification with
    /// read-only requests. For a raw target it first enters a raw session whose
    /// sanction is built from the target and nothing else.
    pub fn identify(adapter: &'a mut Adapter, unit: UnitTarget) -> Result<Self>;

    /// Reads and saves the current value, runs every check that needs no state change,
    /// and binds the operation to this vehicle and unit. Read-only requests.
    pub fn plan(&mut self, operation: &'static Operation, value: Value) -> Result<Plan>;

    /// The only function in the crate that sends a state-changing request. Consumes the
    /// confirmed plan. Returns an outcome for every path, including refusals.
    pub fn execute(self, plan: ConfirmedPlan, audit: &mut dyn AuditLog) -> Outcome;
}

/// Not Clone. Holds the request bytes privately. They can be displayed, not extracted
/// as a request.
pub struct Plan { /* operation, vehicle, unit, value before, value expected, digest */ }

impl Plan {
    pub fn digest(&self) -> Digest;
    pub fn report(&self) -> Report;      // what a dry run prints
    /// Fails unless `previewed` is this plan's digest: the caller passes the digest
    /// that an earlier dry run showed.
    pub fn confirm(self, previewed: &Digest) -> Result<ConfirmedPlan>;
}

/// Not Clone, no public constructor. Consumed by `execute`.
pub struct ConfirmedPlan { /* Plan */ }

/// Private to the module: no `pub`, no constructor outside `execute`. This is the write
/// counterpart of `ReadRequest`, and nothing outside this file can name it.
struct WriteRequest { bytes: Vec<u8> }

/// Durable record. `append` must return only after the record is on disk. An error from
/// it stops the sequence before the next request.
pub trait AuditLog { fn append(&mut self, record: &Record) -> io::Result<()>; }

pub enum Outcome {
    Refused { reason: Refusal },                   // nothing state-changing was sent
    Rejected { step: Step, nrc: u8 },              // the unit said no; value re-read unchanged
    Verified,                                      // written and read back as expected
    Mismatch { read_back: Vec<u8> },               // written, read back differs
    Unknown { step: Step },                        // may have been sent, outcome not known
}
```

What the shapes buy:

- **No raw bytes in.** There is no function anywhere that takes `&[u8]` and sends it as a
  non-read request. Bytes come from `Operation` plus a range-checked `Value`.
- **No general write API.** There is no "write data identifier X" function. Each
  operation fixes its service and identifier. The list is the API.
- **Explicit.** A write is three calls with three types (`plan`, `confirm`, `execute`),
  none of which a read path produces. No read function has a parameter that turns it
  into a write.
- **Vehicle-bound.** A `Plan` can only come from a `Connected`, which can only come from
  run-time reads through the adapter it borrows. The borrow ties the plan to that adapter
  session: a restart or reconnect ends the `Connected`.
- **Single use.** `confirm` and `execute` take their inputs by value and the types are
  not `Clone`. The used-digest mark on disk (G5.5) covers a crash and a second process.
- **One unit.** `ControlUnit` holds a `UnitTarget`, which is a single control unit in
  both of its forms, so a functional address is not representable.
- **One sender.** The private `WriteRequest` and the single `execute` give a reviewer one
  function to read to know every write that can reach the bus.

### As built

The types of stage 1 are the ones above, with these differences. The code is the
reference.

- **`UnitTarget`** is not an enum with public variants. It has two constructors,
  `iso15765`, which refuses a functional target, and `raw`, so that no value of it is
  a functional address.
- **`WriteRequest`** is visible inside the crate and not outside it, because the
  channel and the adapter take it, as they take `Admitted` for a raw frame. It is
  in `src/write/sealed.rs` with the checks that stand before a write
  (`until_the_intent`) and the proof that they ran (`Prechecked`).
  - **What the types guarantee.** A request has one constructor, which takes a
    `ConfirmedPlan` and a `Prechecked`. A `ConfirmedPlan` is made only by
    `Plan::confirm`, after the person has authenticated and typed. A `Prechecked`
    is made in one place, as the last thing `until_the_intent` does, after the
    intent is on record, and it names the gate and the digest of the plan it was
    made for, which the constructor holds against the confirmed plan. Its fields
    and the request's are private to that file. The bytes of the request are taken
    in the constructor from the plan's operation, an entry of the closed list in
    `operation.rs`, and its target from the plan. A `Plan` holds no request bytes,
    and its fields are private to `gate.rs`, where its one value is made. So no
    code anywhere in the crate makes a request without a confirmation, without
    those checks having passed, or with other bytes than the operation's, or to
    another unit than the plan's. `Adapter::send_write` takes the request by value,
    so one request is sent once.
  - **What a test guards.** `tests/public_api.rs` reads the sources: that the
    sealed file has those two types, one value of each, no `Self {`, no trait
    written out and no other function; that the constructor takes a confirmed
    plan and the proof and its bytes are the operation's; that no field of a
    `Plan` is public to any other file and none holds a request; that no trait is
    written out for a `Plan` or a `ConfirmedPlan`; that `send_write` and
    `write_once` each have one caller, matched by name so that a function taken
    as a value is found; and that no trait is written out for `Connected`. The
    documentation tests of the write module show, with a compiling twin for each,
    that no field of a plan or a confirmed plan can be read from outside the
    crate. A test of the gate holds the constructor to its proof: the checks of
    one plan, or of another gate, make no request of another plan.
  - **What review carries.** That `until_the_intent` checks the right things in
    the right order, and that a change to the sealed file is what it says
    (decision D9). No type says that.
- **`AuditLog`** is the trait `Records`: appending a record, and what G4.8, G5.2,
  G5.5 and section 7 ask of the store. The person is the trait `Operator` and the
  computer the trait `Host`. The command-line tool implements all three.
- **`Plan::confirm`** takes the store and the operator: it looks the digest up,
  refuses a used one, has the mirror made and compared, has the operating system
  authenticate the person (`Operator::authenticate`), and has the confirmation
  typed.
- **`Outcome`**: `Rejected`, `Mismatch` and `Unknown` each carry what the read back
  showed (`ReadBack`), and `Unknown` carries what the units on the functional address
  hold where an adapter may have sent the request there.
- **`dry_run`, `execute` and `resolve`** are the gate's steps in their fixed order,
  each as one call. The command-line tool calls these and has no order of its own.
- **`Tool`**: a plan made by a tool that was not built from a commit with unchanged
  sources can be previewed and not executed. This is hygiene: it ties a digest to
  one state of the sources, and keeps an execute from a tree with edits in it. It
  is not evidence of review. A commit can be made by anyone, and nothing in the
  tool knows whether a commit was reviewed or merged (decision D9 is a rule for
  people).
- **Not built**, because stage 1 has no session: the states `InSession`, `Unlocked`
  and `Closed` of the state machine, tester present, and G3.4. A write on a framing
  on raw CAN is not built either: the gate refuses such a target, because no
  operation is listed for one (section 6).

### On a raw framing

For a unit that is reached through a framing on raw CAN (`docs/raw-can.md`), the gate
runs inside one raw session:

- `identify` builds the sanction from the target itself: the protocol, the one transmit
  identifier, the one unit address and the one answer identifier. The caller supplies no
  sanction of its own, and the gate's session can address no other unit.
- Every read of the sequence (identity, G2, the voltage reading of the unit, the
  read-back) is an `exchange` of that session, checked against the framing's read list
  like any other. The dry run does the same reads, so it transmits raw read frames.
- The executor sends its state-changing frames through the session's private transmit
  function, which the session's public `exchange` never reaches with a non-read. So
  everything the session does applies to a write: the bit rate check before the first
  frame, the terminated lines, the fixed response window, and leaving.
- The session's time limit is set from the operation definition to cover the whole
  sequence, its waits included. A sequence that would not fit is refused when the plan
  is made. When the gate ends, on any path, it closes the session and reports a leave
  that was not confirmed.
- The listen of G4.9 comes before the session is entered, since the adapter cannot do
  both at once.

### State machine

```
Identified --plan--> Planned --confirm--> Confirmed --execute-->
    (confirm: the digest is found in the store, and the confirmation is typed)
    Prechecked   (G4.9 no second tester, G4.10 standing still, G3 voltage,
                  G4.5 default session, and last G2.4 value unchanged)
 -> InSession    (first intent record, digest marked used; 10 03 and F186 if needed)
 -> Unlocked     (only if the operation needs security access: stage 3)
 -> Sent         (request written once, line idle, G3.3 voltage)
 -> Answered     (positive, negative, or none; the terminator's OK present or not)
 -> ReadBack     (G2.5)
 -> Closed       (default session confirmed)
 -> Outcome
```

Every state before `InSession` exits to `Refused` on any failed check, with nothing
state-changing sent. Intent records start at `InSession`: from the session change on,
every request is recorded before it is written, and a stop is reported with what was
sent. `Sent` is the point of no return for the value: from there the only exits are the
outcomes that describe what the unit may now contain. Dry run stops at `Planned`.

As built for stage 1, which has no session: `Confirmed` (the digest found, unused and
mirrored, the person authenticated, the confirmation typed), then `Prechecked` (the
listen, the session, the voltages, the speed, the host's power and the value, all
again), then the intent record, which marks the digest used, then the voltage of
G3.3, then `Sent`, `Answered`, `ReadBack` and the outcome.

### Tests and review required before any of this merges

Where they are: `crates/obdkit-stn/src/write/gate_tests.rs` (one refusal per rule,
every outcome, the restart at each byte of the write line, lost characters, and the
faults combined at random), the tests of `src/write/sealed.rs` (the function that
sends, and the reply of the write line) and of `src/write/execute.rs`, `tests/public_api.rs` and
`src/api_guarantees.rs` (the seal), `src/write/store_tests.rs` (the gate and the record
store on disk in one run), and `crates/obdkit-cli/src/tests/writes.rs` (the commands,
the store, the confirmation).

- **Negative tests, one per rule.** G4.9 and G4.10 among them: a frame heard on a
  listened identifier, a failed listen, a speed that is not zero and a speed that cannot
  be read each end in `Refused` with nothing state-changing sent. For each requirement
  in section 3, a test in which
  only that requirement is violated and the simulator records that no state-changing
  frame was sent. A rule without such a test is not implemented.
- **Exhaustive service test**, in the style of `exactly_these_services_are_accepted`:
  across all operations and all values, the set of service bytes the executor can emit
  is exactly a list written out in the test.
- **Compile-fail tests**: `WriteRequest` cannot be named outside the module. `Plan` and
  `ConfirmedPlan` cannot be constructed or cloned. No public function of the crate takes
  bytes and a target and sends them as anything but a `ReadRequest`.
- **Simulator fault injection** at every step of every operation: adapter restart at
  every byte of the write line, banner split across reads, no answer, late answer, NRC
  0x78 once and repeatedly, NRC 0x22, 0x31, 0x33, 0x7F, a frame from another identifier,
  a value that changes between the plan and the write, a voltage that sags between
  checks, an audit log that fails to flush. The simulator stays written from the
  standards and the manual, sharing no code with the gate.
- **Property test**: for any interleaving of injected faults, the number of
  state-changing frames per execute is at most the number in the plan, and each
  appears in the audit log before it appears on the simulated bus.
- **Evidence from the vehicle** as in G8.
- **Review.** Every pull request that touches the write module or an operation
  definition is reviewed, before merge, by a reviewer who did not write it, and carries
  its evidence (G8.4, decision D9).

## 5. Vehicle and control unit data

- Operation definitions are compiled into the write module. What is tracked is layout
  (service, identifier, lengths, byte and bit positions), standard services and
  identifiers, part and software numbers, and evidence citations.
- Factory-derived data is not tracked, as `AGENTS.md` says, and that includes values a
  public source took from observing a factory tool. Such a source may be cited for the
  framing and the layout of a protocol. The meanings and values of a manufacturer's
  options are loaded from `local/data/`, and the file is pinned by a SHA-256 kept under
  `local/`. Neither the file nor its hash is ever compiled in or tracked (decision D7).
- Records, saved values, traces, the evidence of G8, the list of vehicles that may be
  written to and the record of unlock attempts live under `local/` and are never
  tracked. A security code is not stored at all (decision D13).

## 6. Stages: the order capabilities are built and proven

The stages are a build order. Each one is built, tested as section 4 requires, and
used on a vehicle as G8 requires (read-only evidence, then the smallest write the
stage has, reversible where the stage has a reversible one) before the next is
started, because each adds a class of failure the one before did not have. The first
stage is a code clear, which is not reversible: G8.5 says what follows from that for
the order on a vehicle. They are not switches: once a stage is
built it is part of the tool.

### Today

The driver sends read-only services, can listen on a raw preset without transmitting
(`Adapter::listen`), can send reads of a framing in a raw session
(`Adapter::raw_session`), and has stage 1 of the gate. None of it has run on a
vehicle, and the gate has not run on a real adapter either. The list of unit types
of the clear is empty.

### Needed before the first write on a vehicle

- Steps 1 to 4a of `docs/first-vehicle.md` shown on the vehicle, in order, which the
  tool holds against the record of the procedure. Its step 2 is the proof that a request of one frame gets its length byte, which the driver
  enforces before any other request (#99), and no write is transmitted without the
  terminated-line rule (G6). The command-line tool holds this against the record of
  the procedure (`docs/first-vehicle.md`, "The record of the steps"): a dry run and an
  execute are refused, before the adapter is opened, until steps 1 to 3 and 4a are on
  record for the vehicle with the adapter and the firmware of the connection, and
  while the record has a stop. The vehicle the gate identifies is held against the
  identification number the connection is tied to, through the entries the gate
  approves the vehicle by (G4.8), and the adapter the tool reads before the gate
  against the adapter of the connection. Step 4a is the listen that the gate's check
  for a second tester is (D11). Steps 4b and 5 are not required for a clear on ISO
  15765, which no listen for named identifiers and no raw session bears on; a write on
  a framing would need step 5 on record as well, which is for when one is built
  (#149). A write that ends with its own `stop:` line is a stop in the record too. The record cannot see an adapter moved to another
  vehicle between two commands, so for the vehicle it rests on the gate's own
  identification (G4.1).
- Not a precondition, and open all the same: the confirmations of the terminated-line
  rule on a bus (#99), which need a second node. G8.5 says what bounds a write
  without them.
- The driver verified on that vehicle's bus (#3), including multi-frame answers and the
  setup for a single control unit, which have only run against the simulator.
- Errors that do not print adapter lines (#94), so the write path cannot leak a VIN
  through an error message (G1.5).
- The adapter's voltage reading compared with a multimeter at the battery (#117).
- Listening shown on the vehicle's bus (step 4 of `docs/first-vehicle.md`, #111), for
  the second tester check (decision D11).
- For a control unit that does not speak ISO 15765-2: a raw read answered in the
  framing by that unit (step 5, #116, `docs/raw-can.md`), the reads the operation
  needs shown on the unit (#119) and long answers of that unit put together by the
  driver's rules (which have only run on frames written by hand: #145). A write of
  several frames also needs the adapter's cut of a long raw message shown by a second
  interface on a bus (#116): no read can show it.
- The read-only evidence of G8.2 for the unit type: a dry run of the operation on the
  vehicle, and the reviewed change that puts the type on the operation's list (#151).
  Before that change: the real gate run against the record store on disk in one
  test, which is built (#154, `crates/obdkit-stn/src/write/store_tests.rs`), and what
  the real adapter does with an odd number of digits in `d:`, shown with
  `STPX h:7E0, d:14FFFFF|ATSS` and no bus (G6, #150): one of its readings turns a lost
  `1` into OBD service 04.
- The gate's own lines on the real adapter with no bus: the write line, and the
  reply a restarted adapter gives it (#150).

### Stage 1: clear stored trouble codes on one control unit

UDS service 14 with group FFFFFF, sent to one unit's physical address. On a manufacturer
framing, that framing's clear service addressed to one unit.

Built: the UDS clear, as the operation `clear-stored-trouble-codes`. The request is
`14 FF FF FF` (ISO 14229-1: the service and a group of three bytes, with no
sub-function), the positive answer is `54`, a negative one `7F 14` and a code.

Not built: a clear on the Volvo P1 framing. Public sources state its request frame
for the CAN form (`AF 11` behind the unit address, answered `EF 11`), and it is not
admitted, because the gate's other requirements cannot be met from what the sources
state: the status of a code and its freeze frame cannot be read with a read that is
on the read list, so the record of what a clear erases (G2.3) cannot be made; no
source ties the read that is on the list (`AE 1B`, "active codes") to what `AF 11`
clears ("stored" codes, next to a read `AE 11` that is not on the list), so neither
the value before nor the value expected after is defined; one source says a unit
refuses a clear unless a read of trouble codes came first, for the K-line form with
`AE 01`, and which read satisfies a unit on CAN is not stated; and the identity of
a unit of the framing is not decoded by the driver. #149 says what would have to
be found.

- Why first: it needs no session change and no security access, carries no data to
  get wrong (F2, F5, F12 do not apply) and fits a single frame. A unit that receives it
  unintended clears its codes and nothing else, so even F8 is bounded.
- What it costs: F14. Freeze frames are erased and readiness monitors reset. Some units
  also reset learned values. It is not reversible, so the gate reads and records every
  code with its status and snapshot data first (G2.3), and that record is the only copy.
  The dry run report says all of this in plain words.
- What is read first and saved (G2.3): `19 02 FF`, every code the unit lists with its
  status, and for every code with a stored status bit `19 04` (its snapshot records)
  and `19 06` (its extended data records), each read twice. A unit that answers one
  of those two with "sub-function not supported" or "request out of range" has no
  such record, and that answer is what is saved.
- The read-back (service 19, or the framing's code read) is expected to show no stored
  codes. A code that returns at once is a fault that is still present: reported, not
  treated as a failed write. "No stored codes" is a rule on the status byte, not an
  empty list: a clear puts the two "test not completed" bits to 1 and every other
  bit to 0 (ISO 14229-1), so a unit lists a code with status `50` after it. The
  expected value is that no record has any of the bits `AF`. Where a record has one
  after a confirmed clear, the outcome is `Mismatch` and the exit status is not 0:
  the text says that the unit confirmed the clear and that a code stored again at
  once is a fault still present. Nothing is sent again.
- A unit can keep codes elsewhere (permanent codes, a mirror memory). They are not
  read and not expected to change.
- Never OBD service 04: on the functional address it clears every emissions unit at
  once and conflicts with G4.4 (decision D10). Not the airbag unit, whatever the service
  (see "Never").
- Order on a vehicle: the clear is the first write that is built. It is the first
  write sent on a vehicle only if that vehicle offers no reversible write without
  security access and without a session change. Where it offers one, the single frame
  form of stage 2 is built and used for that value first (G8.5).
- Before the first clear on a unit type: the read-only evidence of G8.2. A clear has no
  reversible form, so what it resets besides the codes is known for a unit type only
  after the first clear on it, and is read and recorded then (G8.3, decision D2). The
  dry run report says that. What the adapter does with the clear request after a
  restart at each point of the sequence has run against the simulated adapter only.

### Stage 2: one reversible value, with backup and read-back

A single data or configuration value that the unit lets a tester write without security
access, where a read service returns the same value in the same layout. In UDS: service
2E on one data identifier that service 22 reads, in an extended session.

- Why second: the first real write. Reversible by construction (G2, section 7), but F1,
  F2, F5, F6, F9 and F12 all apply, and it may need a session and its keep-alive.
- Starts with: a value that fits a single frame, changed and put back as G8.3 says. A
  write of several frames comes after it, once a second interface on a bus has shown
  how the adapter cuts a long message (G9.10, #116).
- Units: body and comfort units first. Brakes, steering, engine and transmission control
  only after the stage has a record on the others.

### Stage 3: writes that need security access

- Adds: the unlock step. The code or key is not something obdkit works out. It is
  supplied from outside: a per-vehicle code that the owner obtained by other means,
  typed at a prompt with no echo, every time (decision D13). obdkit contains no key
  algorithm, no search for a code and no timing attack on a control unit.
- The code is a secret of one vehicle. It is never stored by the tool, never printed,
  never written to a preview, an intent record or the audit record (G1.6), and never
  passed on the command line, where it would land in the shell history.
- One unlock attempt per execute, never a second. Wrong codes count towards a lockout
  that may be permanent (F6), so the gate has to know how many are left:
  - Where the unit exposes an attempt counter or a delay state, the gate reads it first
    and refuses if any attempt has been used up.
  - Where it does not, the operation definition carries evidence of the unit's lockout
    rule (G7), and without that evidence the operation does not exist.
  - In both cases the tool keeps a record per vehicle, under `local/`, of every unlock
    attempt it made, failed ones included: when, which unit, the outcome, never the
    code. A failed attempt on record blocks every further unlock on that vehicle until
    the owner clears the record by hand, after finding out why the code was refused.
- A refused code is reported and the sequence ends.
- Everything of stage 2 applies to the write that follows the unlock.

Worked example: changing one option in the configuration of a central module on the
Volvo P1 platform. As public descriptions have it, the module's car configuration is one
block of option bytes with an 8-bit additive checksum, read as a block and written as a
block, and the module accepts a configuration write only after security access with a
per-car code (<https://github.com/MarvinParanoid/VolvoDiagToolkit>, `docs/config.md`:
one source, which derives from observing a factory tool, and nothing this project has
verified). The framing is Volvo's own on 29-bit raw CAN, not ISO 15765-2 (#4 and
`docs/raw-can.md`). As a plan:

1. Read the identity block and the configuration block from the central module, twice
   each (G4.1, G2.1). Check the block's length and that the additive checksum over its
   option bytes equals the stored one (G7.8). Save the block (G2.2).
2. Build the new block: the saved block with one option byte changed, and the checksum
   recomputed. Which byte is which option, and which values it can take, come from the
   pinned file under `local/data/`, not from tracked code (decision D7). The tracked
   definition holds the layout: a block of that length with a checksum in that place. The
   preview shows the two bytes that differ and every frame that would be sent, with the
   code of the unlock frame as a placeholder (G1.2, G1.6).
3. On execute: voltage (G3), the block unchanged since the dry run (G2.4), the unlock
   with the typed code (one attempt), the write frames (G9.10), the block read back and
   compared with the new block (G2.5).
4. Restore is the same sequence with the saved block as the new block (section 7).

What stands between this example and a vehicle, besides the stages before it: the
framing's write service is described by public sources but none of them shows a trace of
it being used, so G7.2 is not met for the write bytes; the checksum and the security
access rule each have one source; the multi-frame rules of the
framing for a request are unconfirmed; and how much time the module allows between the
frames of a block is unknown (`docs/raw-can.md`, "Messages of several frames").

### After stage 3, each its own design: routines (31) and input/output control (2F)

Each routine is its own program inside the control unit, with effects the service number
says nothing about. Input/output control moves hardware (F15). Neither fits a
read, write, read-back model, and each needs its own design, not an entry in the list
of operations.

### Never

In line with the out-of-scope list in issue #20, with the services that only exist to
support them:

- Reprogramming or flashing a control unit: request download or upload, transfer data,
  transfer exit (34, 35, 36, 37), write memory by address (3D), the programming session
  (10 02), and the services used to quieten the bus for it (communication control 28,
  control DTC setting 85).
- Immobiliser and key functions, in any unit, including reading or writing an
  immobiliser code.
- Airbag and restraint units: no write of any kind, including clearing codes or crash
  data. Reading stays available.

Also outside what the gate will build, for the same reason an operation list exists at
all: the odometer, the VIN and anything that alters the vehicle's identity or legal
record; emissions calibration and anything that disables an emissions monitor; and any
state-changing request on a functional address.

The list of operations enforces this negatively as well: a test asserts that no
operation contains any of these services, in the style of
`the_read_only_list_has_no_service_that_writes_or_changes_state`.

## 7. Audit trail and backups

Every attempt leaves a record, including dry runs and refusals.

- **Where**: one configured location, by default `local/writes/`, with a directory per
  vehicle and under it one per attempt: `<UTC time>-<operation>-<kind>/`, the kind
  being `dry-run`, `execute` or `resolve`. An attempt that ended before the vehicle
  was known is kept under `unidentified/`. Git-ignored, and the
  pre-commit hook already refuses staged files under `local/`. The dry run record, the
  used-digest marks and the unlock attempts of a vehicle are in its directory (G5.2).
- **Mirror**: a second directory, configured by the owner, on another disk or a synced
  folder. Before execute sends anything, the tool copies the dry run record with its
  saved value there, reads the copy back and compares it. If the mirror is not
  configured, cannot be written or does not compare, refuse. The backup then does not
  share the fate of the laptop that performs the write.
- **Format**: `log.jsonl`, append-only, one record per line, each flushed before the step
  it describes proceeds. Each record carries the SHA-256 of the previous line.
  - **What the chain shows.** A line that was changed, removed from the middle or
    put in.
  - **What it does not show.** Lines removed from the end, and a record that was
    deleted whole. So the block on a vehicle does not rest on a log alone: every
    mark of a used digest needs the record of an execute with its intent and an
    outcome that says what the unit holds, or a line of a `resolve`, and a mark
    without one blocks every write to the vehicle. A log cut back to before its
    outcome, a deleted record and a file that says "resolved" each leave the
    vehicle blocked. So does a deleted index: a store with a vehicle's directory
    and no index is refused, and the index is written under a lock and made as a
    new file, so that a vehicle never gets a second directory beside its first.
  - **What nothing here stops.** Someone who removes the mark as well, rewrites the
    index, or writes a log with a chain of their own. The store is evidence against accidents, and
    the mirror is the copy that such a person would have to change too.
  - A last line with no line feed, in the record of an execute, is a line that was
    being written when the tool or the computer stopped. It is taken as not
    there, so that such a record is an intent without an outcome that `resolve`
    can read.
  - A record that cannot be written after the intent is not passed over: the store
    keeps the first failure, and the command ends by saying that the record of the
    attempt is not whole, with exit status 14.
- **Records**: tool version and commit. Adapter identity and firmware (its serial
  number masked, as everywhere). Protocol. VIN and
  every identification string read. Operation name and definition version with its
  evidence citations. The evidence record of G8.4. Every voltage reading with its time. The
  plan digest, and for an execute the digest it was given. Every request and answer in
  the sequence, raw bytes, with timestamps, reads included. Each intent record (G9.2).
  The outcome, and the text shown to the user. Never a security code, a seed or a key:
  those bytes are redacted in every record (G1.6).
- **Saved values**: `before.bin` with the raw bytes of each value read under G2.1, plus
  `before.json` with identifier, length, the unit's identification and a SHA-256 of the
  bytes. The log records that SHA-256 in the line that reports the save, so the chain of
  hashes covers the saved value. Written once and never modified. For a code clear: every
  code with status and its freeze frame or snapshot data.
- **Restore** (stage 2, not built) is an operation like any other, and it restores
  from the tool's own record only: a record directory in the store or in the mirror. `restore <record>`
  first verifies the record's chain of hashes from its first line to its last, and that
  `before.bin` has the SHA-256 that `before.json` and the log give for it, then builds
  a plan whose value is that record's `before.bin`,
  and goes through the whole sequence again: dry run, identity, voltage, digest, typed
  confirmation, read-back. The VIN, and the unit's serial number where it reports one,
  must equal those in the record (G7.7), and the unit's current value must equal what
  that record wrote. If the current value is something else, the restore says so and
  its preview shows all three values. A value file given by path, outside a verified
  record, is not accepted.
- **Resolve** reads only. `resolve <record>` is for an intent with no outcome: it reads
  the value back, records what it found and lifts the block on the vehicle. It never
  completes a write that stopped half way and never repeats one. An outcome whose
  read back failed counts as no outcome. What resolve found is a line in the log of
  its own attempt, under that log's chain. The record of the execute is not
  changed. `resolve` reads on the protocol the record names.
- **No restore exists** for operations marked irreversible. The tool says so in the dry
  run and again at execute.
- Records are never deleted by the tool.
- Every stage keeps a backup, a mirror copy and an audit record, stage 1 included
  (decision D3).

## 8. Abort and recovery

Principles: before the point of no return, stop and send nothing more that changes state.
After it, find out what the unit contains, by reading only, and say exactly that. Never
retry, never guess, never report success that was not read back.

| Step | Failure | What the gate does | State the unit may be in | What the user is told |
| ---- | ------- | ------------------ | ------------------------ | --------------------- |
| Identify, plan | Any read fails, identity not on the operation's list, vehicle not listed as writable, values differ between reads, a host-computed byte does not reproduce | Refuse. Reads only so far. | Unchanged. | "Nothing was sent that changes the vehicle." and the reason. |
| Prechecks | Voltage out of range or unstable, unit not in default session, a second tester heard, value changed since the dry run, no dry run record for the digest, digest different or used, confirmation not typed | Refuse. | Unchanged. | The same, with the measured values. For a non-default session: "another tester may be connected". |
| Audit | A record cannot be flushed | Refuse before the next request. If a session is open, stop tester present and let it expire. | Unchanged, or in an extended session that ends within 5 s. | "Could not write the audit record. Stopped." |
| Session change | Negative response (0x22, 0x7E, 0x12) | Stop. Confirm F186 = 01. | Default session, unchanged. | "The control unit refused the session", NRC in words. |
| Session change | No answer | Stop. Wait 5 s. Read F186. | Default session after S3 expiry at the latest. Value unchanged. | "No answer to the session request. The control unit is back in its default session." or what F186 said. |
| Unlock | The unit refuses the code | Stop. No second attempt. Record the failed attempt for the vehicle, which blocks further unlocks until cleared by hand. Leave the session. | Value unchanged. One attempt used. | "The control unit refused the security code. Nothing was written. Do not try again before checking the code: further wrong attempts can lock the unit." |
| Write | The echo equals the whole line written and the answer is `?` (a restarted adapter refused it) | Outcome `Refused`. Nothing further is sent, as the driver does for `Error::AdapterReset`. The session expires by itself. | Value unchanged. Session ends within 5 s. | "The adapter restarted before the write. Nothing was written. Check power and cabling before trying again." |
| Write | Negative response other than 0x78 | Stop. Read the value back twice. Leave the session. | Should be unchanged. The read-back decides. | "The control unit refused the write" (NRC in words: 0x22 conditions not correct, 0x31 out of range, 0x33 security access denied, 0x7F not in this session, 0x93 voltage too low), then "value confirmed unchanged" or the mismatch text below. |
| Write | 0x78 response pending | Wait P2* after each, up to the cap. Keep the line otherwise silent. | Writing. | Progress only. |
| Write | No answer, or patience exhausted after 0x78 | Outcome unknown. Do not resend. Wait the cap, then read the value back twice. When the unit's own last frame was 0x78, or the adapter stopped listening in a way of its own (no prompt, a restart, a protocol search, an error message), a read back that equals the old value is not an outcome: a unit may work for longer than the cap, and clear after it was read. The write stays without an outcome, and the vehicle blocked, until `resolve` has read it again. As built, the reply the adapter printed before the host gave up is kept in the record. | Old value, new value, or mid-write. | If read-back = new: "No confirmation arrived, but the value reads back as written." If = old and the unit may still have been at work: that it may still have been at work, that this is not an outcome, and to leave the vehicle for some minutes and then run `resolve`. If = old otherwise: "The write did not take effect. Nothing was changed." If neither or unreadable: mismatch text. |
| Write | Any other reply without the terminator's `OK`: an echo of part of the line or one that differs from it, a restart banner, a timeout, anything unexpected | Outcome `Unknown`. Reinitialise, wait the cap in silence as for "no answer" (the request may be on the bus and the unit at work on it), then read the value from the target, twice. If the echo shows that the adapter read a line of hex digits on an ISO 15765 preset, also read the value from every unit discovery knows of that answers on that identifier, with read-only requests and nothing else. As built: one read of the trouble codes (`19 02 FF`) over the functional address, which reaches the units that answer there, and the report says that others are not covered. This does not apply on a raw preset, which has no functional address: there the digits went out as one frame on the adapter's header. | Old value, new value or mid-write in the target. In the hex digit case, any unit that accepts the request on the functional address may have changed. | As "no answer". In the hex digit case: "The adapter restarted and may have sent the request to every control unit." with the list of units read and what each holds. |
| Write of several frames | Any fault after the first frame and before the last | Stop sending frames. Wait out the unit's timeout for an incomplete request. Read the block back twice. | Old block (a unit discards an incomplete request), or mid-write. | What the read-back shows, in the words of the rows above. |
| Read-back | Differs from expected and equals the old value | Report. No retry. | Unchanged. | "The control unit confirmed the write but still holds the old value. It may need an ignition cycle." Then G2.6. |
| Read-back | Differs from both old and expected | Outcome `Mismatch`. No automatic restore. Leave the session. | Holds an unexpected value. | "The control unit holds a value that is neither the old nor the intended one." Both values and the saved file are shown, with the exact `restore` command. Restoring is the user's decision and goes through the gate. |
| Read-back | Cannot be read | Outcome `Unknown`. | Unknown. | "The write was sent and could not be verified." The saved value's path, and: do not cycle the ignition before reading again, if the definition says the value is applied at ignition. |
| Closing | Return to default session fails | Stop sending. Wait 5 s. Read F186. | Default session after S3 expiry. | The session state found. |
| Any step after the first intent record | The tool itself crashes or the host loses power | On the next run, the tool finds an intent with no outcome and refuses every operation on that VIN until `resolve <record>` has read the value back and recorded what it found. `resolve` sends read-only requests only. | Old value, new value, or mid-write. | "An earlier write to this vehicle has no recorded outcome." |

Why there is no automatic restore after a mismatch: the conditions that produced a wrong
result (voltage, a second tester, a wrong layout) are still present, and a restore is one
more write under them. The tool puts the facts and the command in front of the user.

Exit status: 0 only for `Verified` and for a completed dry run. Every other outcome has
its own non-zero status, so a script cannot mistake `Unknown` for success: 10
refused (also a dry run whose plan cannot be executed), 11 rejected, 12 mismatch,
13 unknown (also a `resolve` that could not read the value), 14 the record of the
attempt could not be kept whole. 13 and 14 stop: nothing more is done to the
vehicle until a person has looked.

## 9. Decisions

**D1. A vehicle is identified by its VIN, and by the target unit's serial number where
the unit reports one.** Both are read from the bus and matched against the entry in
`local/vehicles.yaml` (G4.8). The VIN alone does not notice a control unit that was
moved between two cars, and a value saved from one unit must never be restored to
another. Where a unit reports no serial number, the VIN stands alone.

**D2. No stage is used on a control unit without evidence from that unit, read-only
first, and the first write of an operation on a unit type is the smallest reversible
one.** The evidence is gathered on the vehicle itself (G8.2): identity, the value or
block read twice and stable, every host-computed byte reproduced from what the unit
stores, the second-tester listen. Then one value is changed and put back, with backup,
mirror and read back (G8.3). This holds for a code clear as far as it can: a clear can
reset learned values besides the codes, only a real unit shows what it resets, and it
cannot be undone, so its first use on a unit type is on record as the evidence for
that type. Stage 1 is built first and proves the gate, the record store and the
terminated line. That makes the first write of all a clear, which is irreversible in
what it erases: this is why everything it erases is read and recorded first, and why,
where a vehicle offers a reversible write that needs no security access, that write
is made before the first clear (G8.5).

**D3. Every stage keeps a backup and an audit record, and a restore comes from the
tool's own record only.** The record store is one configured location with a directory
per vehicle, recorded in the vehicle's entry in `local/vehicles.yaml` (G5.2, section 7).
The tool writes each dry run record to a configured mirror directory and verifies the
copy before execute, so the backup survives the machine that wrote. A restore accepts a
record directory from the store or the mirror, verifies its chain of hashes, which
covers the SHA-256 of the saved value, and requires the VIN and the unit's serial number
to match. A value file on its own is not accepted, because nothing ties it to the unit
it is about to be written to.

**D4. A dry run, then an execute by digest with a typed confirmation, at every stage.**
The digest binds the execute to exactly what was previewed, as `stnflash.py` binds a
flash to the file's SHA-256, and execute refuses a digest it has no dry run record for.
The typed confirmation is a person's act only as far as G5.6 says: the check for a
terminal keeps piped input and a tool without a terminal from writing, and the
authentication by the operating system keeps out a program that can make a
terminal and does not hold the account's password. A program that holds the
password is not kept out by anything in this design (section 2, "accidents, not
adversaries"). There is no minimum wait between
the two steps: a delay teaches waiting, not reading.

**D5. Voltage.** At the adapter, 12.2 V to 15.0 V with a spread of at most 0.3 V over
five readings. At the control unit, where it reports one, 12.0 V to 15.0 V and within
0.7 V of the adapter. The upper bound is on both readings, since an overvoltage is as
much a reason to stop as a sagging battery. From stage 2 on the adapter must read
13.0 V or more, which shows a supply is connected: a measurement is better than a typed
statement. The stage 1 floor of 12.2 V is lowered only after the adapter's reading has
been compared with a multimeter (#117). None of the numbers has a measurement behind
it yet.

**D6. The residue of the line terminator.** Characters lost from the middle of a line
can still make another request (#100). For stage 1 that is accepted, because a stray
clear is bounded. Before stage 2: #96 and #98 are settled on the adapter, and the stored
serial rate of #96 becomes a precondition if it holds; the idea in #100 of writing the
carriage return only after the echo of the line has been compared is evaluated; and if
neither closes the gap, writes go through an interface where the host builds the frames
(a USB-CAN interface). At every stage the outcome `Refused` needs
the echo to equal the whole line (G6.4).

**D7. Operation definitions are compiled in.** The list of operations changes only by a
reviewed code change: a definition loaded at run time is a raw-bytes interface with a
file in front of it. Tracked code holds layout and standard services. The rule of
`AGENTS.md` stands: factory-derived data is not tracked, and that includes values taken
from a public source that itself derives them from observing a factory tool. Such a
source may be cited for the framing and layout of a protocol. Option meanings and values
from it are loaded from `local/data/` by a SHA-256 pinned in `local/`, never compiled in
and never tracked.

**D8. No evidence from a real control unit with that part number and software number,
no operation.** The unit is the one in the vehicle, and the evidence is what it
answers to reads (G8.2). The simulator and a fake control unit are not a substitute at
any stage, and neither is an observed trace: a trace is evidence for bytes (G7), not
for what a unit does with them.

**D9. Review.** Every pull request that touches the write module or an operation
definition gets an independent review by a reviewer who did not write it, and has its
evidence (G8.4) recorded in it, before merge. Executing a write on a vehicle is meant
to be a person's act, through the dry run, the authentication and the typed
confirmation. G5.6 says how far the tool holds that, and where it does not.

**D10. No OBD service 04.** Clearing is UDS 14, or a framing's clear, on one unit. On
the functional address service 04 clears every emissions unit at once and contradicts
G4.4, and a tool that has it on one address has it one argument away from the other.

**D11. The gate listens for a second tester from stage 1.** Before anything else it
listens on the target's request identifier and on the functional request identifier,
and refuses if any frame is heard there (G4.9). A capture that fails for any reason is
a refusal too. The session check of G4.5 and
asking the user that nothing else is plugged in stay as well. This makes the listen of
`docs/first-vehicle.md`, step 4 (#111), a precondition of stage 1.

**D12. Engine off, ignition on, with a supply.** An operation may differ where its
definition has evidence that the unit requires it (some accept a request only with the
engine running, or refuse it then: NRC 0x83, 0x84). Never with the vehicle moving: the
gate reads the speed and refuses unless it is zero, and on a unit class that should
report a speed, a speed that cannot be read is a refusal, not a skipped check (G4.10).

**D13. The security code is typed at a prompt, every time, and never stored by the
tool.** No file, no keychain, no command-line argument. A stored code is one more copy
of a secret that unlocks a car, and typing it is the last deliberate act before the
unlock.

## 10. Status

- **Built: stage 1 for ISO 15765**, the gate and the UDS clear, in
  `crates/obdkit-stn/src/write` (with the record store on disk) and
  `crates/obdkit-cli` (`write`, `resolve`, the vehicles file, the confirmation at a
  terminal).
- **Nothing of it has been sent to a vehicle, to a bus or to a real adapter.** Every
  test runs against the simulated adapter and a simulated control unit with a fault
  memory, both written from the manual and from ISO 14229-1, with the record store in
  memory and on disk, and against a scripted gate in the command-line tool. That covers
  the gate, not any control unit (G8.1).
- **The tool as built writes to no control unit.** The operation's list of unit types
  is empty. A dry run on a vehicle makes the evidence a reviewed change needs to
  list a type (G4.3, G8.4). #151 has the path to a first clear, and the requirements
  a real unit may not meet.
- **Simulator only, and to be confirmed:** what the adapter waits after a frame of
  the answer to the write, with `ATAT0` and `STPTO 5100` and no `t:` in the line
  (#32, #91). The simulated adapter can be told to handle "response pending" itself
  with a shorter wait, and a simulated unit to answer "busy" while it clears and to
  support fewer status bits: in each the gate ends verified only when the clear was
  read back, and unknown otherwise. What a restarted adapter does with the write
  line on a bus (#99), the listen on a vehicle's bus
  (#111), the host's power state as `pmset` and `/sys/class/power_supply` give it and
  the two programs that keep a computer awake (#150).
- **The gate and the record store on disk in one run**
  (`crates/obdkit-stn/src/write/store_tests.rs`), against the simulated adapter: a
  dry run kept on disk and read back as planned, an execute confirmed against it with
  its mirror copy and its used digest, every outcome (verified, rejected, mismatch,
  unknown with each read back, and a unit still at work), the block a write without
  an outcome puts on the vehicle and `resolve` lifting it, a used digest refused, a
  mark whose record was deleted, an intent left without its mark, a log cut back or
  torn after its intent, a log changed in its middle, and an index entry whose
  directory was never made. The adapter's line and the resolution line of `resolve`,
  which the tool adds around the gate, are made with the store's own functions. The
  test's `resolve` does not build the unit from the record or hold the protocol
  against it, as the tool's does first: the command line's tests cover those. A record
  that cannot be written after the intent is tested in the halves only: with the
  store in memory in the driver, and with the scripted gate in the tool (#157).
- **Not run in any test:** the calls of `sudo`, `pmset`, `caffeinate` and
  `systemd-inhibit` themselves (their order, their arguments and the reading of
  what they return are tested).
- **The record of the procedure** holds a dry run and an execute to steps 1 to 3 and
  4a of `docs/first-vehicle.md` on the vehicle, in the command-line tool. It has run
  only in tests, against a record on disk and the scripted gate.
- **Not built:** a write on a framing on raw CAN (section 6 says why the P1 clear is
  not admitted, and #149), stages 2 and 3, `restore`, sessions and tester present,
  G3.4, and reading every unit that discovery knows after a broadcast (the gate
  reads the units that answer on the functional address, #152).
- Session, timing and negative response behaviour is taken from ISO 14229-1 and
  ISO 15765. Individual control units deviate, which is what G4.3, G7 and G8 are for.
- G6 rests on the driver's terminated-line rule, which is built and measured on a real
  OBDLink EX (firmware 5.13.1) with no bus attached (`docs/driver.md`, Status). Nothing
  about it has run on a bus (#99).
- G8 asks for evidence from the vehicle itself. No bench rig exists (#4), and none is a
  condition. What one would add is in G8.5.
- That the adapter is powered from USB and measures the vehicle's supply separately is
  taken from `docs/firmware-update.md` and `Adapter::voltage`. The accuracy of that
  measurement has not been checked (#117).
- The Volvo P1 example is built from public descriptions of the framing. Unverified
  assumptions in it, each from a single public source and never seen by this project:
  that the configuration block carries an 8-bit additive checksum over its option
  bytes, and that the module accepts a configuration write only after security access
  with a per-car code. No trace of the write itself is known.
- The thresholds and durations in G3, G4.9 and G9 have no measurement behind them.
