# The write gate (proposal)

**Status: a proposal for the owner to decide on. Nothing in this repository can write to a
vehicle, and this document does not change that.** No type, function, feature or tool
described here exists. The Rust in this document is illustrative, not code to copy.
`ReadRequest` remains the only request type the driver accepts (`docs/driver.md`, "What it
will and will not send").

The concern this answers: a mistake could leave a car that does not start, or a control unit
that has to be replaced. The gate is the single path every state-changing request would
have to take, designed before the first such request exists.

Scope of the protection: accidents, not adversaries. Wrong bytes, wrong car, wrong moment,
stale assumptions, a slip of the hand. Someone who opens the serial device with a terminal
program can send anything, and no design in this repository can prevent that.

## 1. Terms

- **Write**: any request that is not on the read-only list in
  `crates/obdkit-stn/src/request.rs`. That includes requests that carry no data but change
  state: clearing trouble codes, changing session, security access, reset, routines,
  input/output control. Tester present (3E) stays a read-only service, but inside a
  write sequence it is sent by the gate, because there it keeps a non-default session open.
- **Operation**: one reviewed, named thing the tool can do to one kind of control unit, for
  example "clear stored trouble codes". Operations are an allowlist, not a general API.
- **Plan**: an operation bound at run time to one vehicle, one control unit and the exact
  bytes that would be sent.
- **Gate**: the code that turns a plan into bytes on the bus, and the rules it enforces.

## 2. Failure model

What can harm a vehicle, what each failure looks like, and whether it can be undone.
"Recoverable" means with this tool and the saved previous value. "Workshop" means it needs
manufacturer tooling. "Replace" means the control unit may be beyond repair in the field.

| # | Failure | Mechanism | Worst case | Recovery |
| - | ------- | --------- | ---------- | -------- |
| F1 | Interrupted write | Power, cable, host sleep or adapter restart between the request and the unit finishing its non-volatile write. | Corrupt or half-written value. For a data identifier the unit usually keeps the old value or flags a checksum fault. For a memory transfer (34, 36, 37, 3D) the unit may not boot. | Data identifier: usually recoverable by writing again. Transfer: workshop or replace. Transfers are excluded entirely (section 6). |
| F2 | Wrong value | Wrong byte order, length, scaling, bit position or encoding. A value valid for a different market or equipment level. | Unit accepts a syntactically valid value that is functionally wrong: a feature disabled, a warning lamp, a unit that refuses to operate. | Recoverable if the previous value was saved and the same identifier is readable. Otherwise workshop. |
| F3 | Low or unstable supply voltage | Ignition on with engine off drains the 12 V battery. A weak battery sags when a relay or pump switches. | Unit resets mid-write (F1), or refuses with NRC 0x93 (voltage too low). | Refusal is harmless. A reset mid-write is F1. |
| F4 | Wrong control unit | Wrong address, or the right address on a vehicle where a different unit sits there. A write broadcast on the functional address reaches every unit. | A unit other than the intended one changes. | Depends on the unit. Unbounded in the broadcast case. |
| F5 | Wrong variant | Right unit type, different hardware or software version, where the same identifier has a different layout or meaning. | As F2, and the read-back may still match, because the bytes were stored as sent. | Recoverable from the saved value if noticed. |
| F6 | Wrong session or security state | The write needs an extended session or unlocked security and the unit is in another state, or the session expired (S3 timeout, 5 s) between steps. | Normally a refusal: NRC 0x7F (service not supported in active session), 0x33 (security access denied), 0x22 (conditions not correct). Repeated wrong keys cause a lockout (0x36, 0x37) that can persist across ignition cycles. | Refusals are harmless. A lockout clears with time on most units, never on some. |
| F7 | Bus disturbance | Transmitting at the wrong bit rate produces error frames. Other units log communication faults, and a unit in the middle of its own write could be interrupted. A restarted adapter that searches for a protocol transmits at several bit rates. | Stored communication trouble codes, warning lamps until the next ignition cycle. In the worst case it contributes to F1 on another tester's operation. | Usually clears with an ignition cycle and a code clear. |
| F8 | Adapter restart mid-sequence | The adapter restarts on its defaults. A request written before the driver notices is broadcast on the functional address 7DF (`docs/driver.md`). | A write intended for one unit reaches all of them (F4). | Unbounded. This is the reason for G6. |
| F9 | Tester present timing | Too slow: the session falls back to default and security locks again between steps. Sent to the functional address: holds open sessions on every unit, including one another tester opened. | Too slow is a refusal (F6). Too broad interferes with another tester. | Harmless if the gate re-checks state before writing. |
| F10 | A second tester on the bus | Another diagnostic tool, a telematics dongle or an insurance plug shares the diagnostic identifiers. Answers get mixed up, sessions are changed underneath the tool, both write. | Reading the other tester's answer as the read-back. Writing into a state someone else set up. | Prevented, not recovered: detect and refuse. |
| F11 | Stale assumptions about adapter state | Filters, header, timeout, protocol or echo are not what the driver last set. | Request to the wrong identifier, or an answer from the wrong unit accepted. | The driver already refuses a request on a setup that predates a resynchronisation. G6 adds a positive check. |
| F12 | Replayed data from another vehicle | A saved value, a plan or a captured trace from vehicle A is applied to vehicle B. Coding often embeds the VIN, equipment and a checksum. | As F2 or F5. Units that cross-check the VIN may refuse to operate together. | Recoverable from B's own saved value. Workshop if none was saved. |
| F13 | Unknown outcome | The request went out and no answer came back (lost frame, timeout shorter than the unit's response-pending period, serial fault). | The tool does not know whether the unit changed. A blind retry applies a non-idempotent operation twice. | Read back to find out. Never retry blindly. |
| F14 | Lost evidence | Clearing trouble codes erases freeze frames and resets the emissions readiness monitors. | A fault can no longer be diagnosed. An emissions inspection can fail until the monitors complete again, which takes specific drive cycles. | Not recoverable on the vehicle. The saved copy is all that is left. |
| F15 | Physical hazard | Input/output control and routines move actuators: pumps, fans, throttle, brakes, windows, high voltage contactors. | Injury or mechanical damage. | Not a data problem. Excluded (section 6). |

Three conclusions shape everything below:

1. The dangerous failures are not refusals. A control unit that answers with a negative
   response has protected itself. The danger is a write that is accepted and wrong
   (F2, F4, F5, F12), interrupted (F1, F3) or of unknown outcome (F13).
2. Reading back is necessary and not sufficient. It proves the bytes were stored, not that
   they were the right bytes (F5).
3. Some operations have no undo (F14, anything with a counter or a lockout). They need a
   higher bar than reversible ones, not the same one.

## 3. The rules

Each rule from issue #20 as a requirement that a test or a reviewer can check. "Refuse"
means: nothing is sent, the reason is recorded and shown, the exit status is non-zero.

### G1. Dry run by default

- G1.1 Without `--execute` the tool sends read-only requests only, through the existing
  `ReadRequest` path. This matches `stnflash.py update`, which flashes only with
  `--execute`.
- G1.2 A dry run performs every check that needs no state change: identity (G4), current
  value (G2), voltage (G3), provenance (G7), bench evidence (G8). It prints the exact
  bytes it would send, to which identifiers, in which order, the value read, the value
  expected after, and the plan digest (G5).
- G1.3 A dry run does not enter a session, so it cannot show whether the unit would accept
  the write. The report says so.
- G1.4 `--execute` without a valid approval (G5) is refused. There is no environment
  variable, configuration file or default that implies `--execute`.

### G2. Read and save first, read back after

- G2.1 Before a write, the gate reads the value the write would change, twice, from the
  target unit. The two reads must be byte-identical. A negative response, no answer or a
  difference is a refusal.
- G2.2 The value is written to the audit record and flushed to disk (`fsync`) before any
  state-changing request is sent, including the session change. If the flush fails, refuse.
- G2.3 An operation whose target cannot be read back with a read-only service is not
  eligible, with one exception: operations that are irreversible by nature (clearing
  codes), where G2.1 saves everything the operation destroys (all codes with status, and
  freeze frame or snapshot data for each).
- G2.4 Immediately before sending, the gate reads the value again and compares it with the
  saved one. A difference means something else changed the unit since the plan was made:
  refuse.
- G2.5 After the write, the gate reads the value twice and compares it with the expected
  post-value defined by the operation. Match: verified. Mismatch: section 8.
- G2.6 If the operation definition says the value takes effect after an ignition cycle,
  the tool asks for one and reads again before reporting success.

### G3. Supply voltage

Two measurements exist and neither is sufficient alone:

- **Adapter** (`Adapter::voltage`, `ATRV`): the voltage at the OBD connector's battery
  pin, as the adapter measures it. Always available. It is not the voltage at the control
  unit, it depends on the adapter's calibration, and its accuracy on this adapter is
  unverified (a bench task: compare with a multimeter across 11 to 15 V).
- **Control unit**: the unit's own supply reading, where one is available by a read-only
  service (OBD service 01 PID 42, control module voltage, on engine control units; a
  manufacturer data identifier elsewhere). This is the voltage that matters, but not
  every unit offers it.

Requirements, with proposed thresholds (decision D4):

- G3.1 Take 5 adapter readings over 5 seconds. Refuse if any is below 12.2 V or above
  15.0 V, or if the spread exceeds 0.3 V.
- G3.2 If the operation definition names a control unit voltage reading, read it. Refuse
  if it is below 12.0 V, or differs from the adapter's reading by more than 0.7 V
  (a difference that large means one of the two is wrong).
- G3.3 Repeat one adapter reading immediately before the write (after G6, so the reading
  itself is also covered). Same limits.
- G3.4 For any operation that holds a non-default session, the user confirms that a
  battery maintainer or power supply is connected, or that the engine is running where
  the operation definition allows that. The confirmation is recorded. This cannot be
  measured, which is why G3.1 also rejects an unstable reading.
- G3.5 The host is a power source too. Refuse to start on a laptop battery below a
  threshold, and hold a sleep-prevention assertion for the length of the sequence: a host
  that sleeps restarts the adapter (F8).
- G3.6 A voltage reading that cannot be parsed, or an adapter that reports a voltage near
  zero (nothing on the battery pin), is a refusal, not a skipped check.

### G4. Identity, read at run time

Nothing about which vehicle or control unit is connected is taken from a file alone. Files
say what is expected. The bus says what is there.

- G4.1 **Vehicle**: the VIN, read at run time from two places where the vehicle offers
  both: OBD service 09 infotype 02, and data identifier F190 from the target unit. If both
  answer they must agree. If neither answers, refuse.
- G4.2 **Control unit**: its request and response identifiers, plus the identification
  the unit reports: F187 (spare part number), F188 or F189 (software number and version),
  F191 (hardware number), or the manufacturer's equivalents named in the operation
  definition. At least a part number and a software version are required.
- G4.3 The operation definition lists the exact part and software numbers it has evidence
  for. A unit not on the list is refused. There is no wildcard and no "newer than".
- G4.4 The target is a single control unit with physical addressing. A plan cannot be
  made for the functional address. This is a property of the plan type, not a check.
- G4.5 The unit must report the default session (F186 = 01) before the gate starts. Any
  other session means another tester is, or just was, talking to it (F10): refuse.
- G4.6 Identity is read again in the same adapter session as the write. A plan made
  before an adapter restart, a reconnect or a protocol change is void.
- G4.7 The VIN and serial numbers go to the audit record under `local/` and nowhere else.
  Console output shows the last 6 characters of the VIN.

### G5. Approval: per operation, per vehicle, single use

- G5.1 A **plan digest** is a SHA-256 over: operation name and definition version, VIN,
  control unit identifiers and identification strings, the exact request bytes in order,
  the saved current value, the expected post-value, and the tool's version and commit.
- G5.2 Approval is a second, separate invocation. `plan` (a dry run) prints the report and
  the digest. `approve <digest>` shows the report again and requires the user to type the
  operation name and the last 6 characters of the VIN. It writes an approval record to
  `local/`.
- G5.3 `--execute` recomputes the digest from fresh run-time reads and requires an
  approval for exactly that digest. Any difference (another car, another software version,
  a value that changed, a tool rebuild) means no approval exists.
- G5.4 An approval expires 15 minutes after it is made and is consumed when the gate
  records its intent to send (G9.2), whether or not the write then succeeds. A second
  attempt needs a new plan and a new approval.
- G5.5 Approving is not possible non-interactively: `approve` requires a terminal and has
  no flag that supplies the typed confirmation.
- G5.6 An approval covers one operation on one control unit. There is no approval for a
  batch, a vehicle or a session.

### G6. Restart check immediately before the write

`docs/driver.md` documents the one case in which a request can reach an adapter that has
restarted: it is then broadcast on 7DF. For a read that is tolerable. For a write it is
F8. Issue #6 asks for a positive check. The proposal:

- G6.1 Immediately before the write request, the gate sends the complete target setup
  again (not from the cache) and then one query whose reply proves the adapter is the one
  that was initialised: the reply must arrive with no echo (a restart turns echo on).
  Where the adapter has a query that reports a setting the setup changed from its
  default, that query is used and the value checked as well. Which command that is has
  to be settled from the adapter manual and confirmed on hardware.
- G6.2 The write is the next command on the channel after that query. No other command
  comes between them, and no more than 50 ms.
- G6.3 The line must be idle at the moment of sending (`command_if_idle`, as for reads).
  Any byte arriving unprompted since the check is a refusal.
- G6.4 The check is always on for writes. It is not a per-request option (decision D3).
- G6.5 If the reply to the write itself arrives echoed, the adapter had restarted and the
  request went out on the functional address. The gate stops, records
  "BROADCAST: this request was sent to every control unit", and goes to section 8.

What this leaves open: a restart in the interval between the check reply and the write.
The host cannot close that interval, because the adapter offers no command that is
atomic with a setup check. G6.2 makes it tens of milliseconds. G3 removes the usual
cause (supply dips) and G3.5 the other (host sleep). Whether that residue is acceptable,
or whether writes should use an interface that fails closed, is decision D2. Until it is
decided, operations are limited to those that are harmless if every unit receives them or
that every unit except the target is shown to refuse (section 6, stage 1 preconditions).

Unconfirmed, from `docs/driver.md`: restart detection has only run against the simulator,
and whether the protocol preset survives a loss of power is unknown. Both must be
confirmed on hardware before G6 can be relied on.

### G7. Provenance of the bytes

Builds on the provenance recorded in vehicle definitions (issue #18).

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
  definition cites a trace by its SHA-256 and a description, never by content.
- G7.6 Values are never free bytes. A parameterised operation takes a typed value, checks
  it against a range or an enumeration in the definition, and encodes it itself.
- G7.7 A value saved from one vehicle is never a source for another. A restore (section
  7) is only possible to the control unit the value was read from: same VIN, same serial
  number where the unit reports one.
- G7.8 The definition is reviewed in a pull request. The evidence is listed in the
  definition and repeated in the dry run report.

### G8. Bench before vehicle

- G8.1 Every operation runs against the simulator in CI, including every abort path in
  section 8.
- G8.2 Before first use on a vehicle, the operation runs on the bench rig (issue #4)
  through a real adapter and a real bus, with fault injection: missing answer, response
  pending longer than the timeout, a negative response at each step, adapter power cycle
  at each step, a second tester sending on the same identifiers.
- G8.3 For stage 2 and above, the operation also runs against a real control unit of the
  same part number on the bench (a breaker's yard unit, as issue #4 suggests) where one
  can be had. Decision D8 covers what happens when one cannot.
- G8.4 Bench evidence is a record under `local/` naming the operation, the definition
  version, the tool commit and the result. The gate requires one for the same operation
  and definition version, and the dry run report prints it. A changed definition needs
  new bench evidence.

### G9. Sequence, timing and "never retry"

- G9.1 The gate sends each state-changing request exactly once. There is no retry of a
  write, at any layer, for any reason.
- G9.2 Before each state-changing request, the gate appends an intent record (the exact
  bytes) to the audit log and flushes it. An intent with no outcome record after it means
  "may have been sent".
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
  definition. Running out of patience is an unknown outcome (F13), not a failure. This
  depends on issue #7: the adapter's own timeout has to be long enough that the final
  answer is not lost.
- G9.6 **Adaptive timing** is switched off for the write exchange and a fixed timeout
  used, so a fast earlier answer cannot shorten the wait.
- G9.7 **Leaving.** After the read-back the gate returns the unit to the default session
  (10 01) and confirms with F186. If that fails, the session expires by itself 5 s after
  the last request. The tool waits, re-reads F186 and reports the state it found.
- G9.8 The gate does not send ECU reset (11). Where a value needs a restart to take
  effect, the user cycles the ignition (G2.6).
- G9.9 Between the first state-changing request and the last, nothing else uses the
  adapter. The gate holds `&mut Adapter` for the whole sequence.

## 4. Enforcement in the type system

### Where the code lives

Rust privacy stops at the crate boundary and has no notion of a friend crate. If the gate
were a separate crate, the driver would need a public function that accepts a non-read
request, and any other crate could call it. So the enforcing core sits in `obdkit-stn`
itself, where it can use the private `channel`, behind a feature that is off by default:

- `obdkit-stn`, feature `vehicle-write` (not in `default`): a `write` module with the
  operation allowlist, the plan, the approval check and the executor. Without the feature
  the module is not compiled and the crate is what it is today.
- `obdkit-write`: a separate package with the command-line tool (plan, approve, execute,
  restore), the audit log on disk and the terminal interaction. It is the only package
  that enables the feature.
- `obdkit-write` is kept out of the main workspace (`[workspace] exclude`), with its own
  lock file. Cargo unifies features across everything built in one invocation, so a
  workspace member that enabled `vehicle-write` would enable it for every tool built by
  `cargo build --workspace`. Excluded, no command run in the main workspace can compile
  the write path.
- CI asserts it: `cargo tree -e features` for every package in the main workspace must
  not contain `vehicle-write`, and a compile-fail test shows that `obdkit_stn::write`
  does not resolve with default features.

`link` and `channel` stay private. `Adapter::can_request` keeps taking `ReadRequest`
only. `ReadRequest`'s list does not grow.

### Types

Illustrative signatures. The invariants are in the comments.

```rust
// crates/obdkit-stn/src/write/mod.rs, compiled only with feature "vehicle-write"

/// A reviewed operation. Values of this type exist only as items in this module's
/// allowlist. No public constructor, no Deserialize.
pub struct Operation { /* name, version, stage, steps, unit allowlist, evidence */ }

/// The allowlist. Adding an entry is a reviewed change to this file.
pub fn operations() -> &'static [Operation];

/// What the bus said is connected. Built only by `Connected::identify`, from run-time reads.
pub struct Vehicle { /* vin */ }
pub struct ControlUnit { /* physical CanTarget, part, software, hardware numbers */ }

/// A typed parameter. Checked against the operation's range and encoded by the
/// operation, never by the caller.
pub enum Value { None, Unsigned(u32), Choice(&'static str) }

/// The adapter, borrowed for the whole sequence, plus the identity read through it.
pub struct Connected<'a> { /* &'a mut Adapter, Vehicle, ControlUnit */ }

impl<'a> Connected<'a> {
    /// Reads VIN and unit identification. Read-only requests.
    pub fn identify(adapter: &'a mut Adapter, unit: CanTarget) -> Result<Self>;

    /// Reads and saves the current value, runs every check that needs no state change,
    /// and binds the operation to this vehicle and unit. Read-only requests.
    pub fn plan(&mut self, operation: &'static Operation, value: Value) -> Result<Plan>;

    /// The only function in the crate that sends a state-changing request. Consumes the
    /// approved plan. Returns an outcome for every path, including refusals.
    pub fn execute(self, plan: ApprovedPlan, audit: &mut dyn AuditLog) -> Outcome;
}

/// Not Clone. Holds the request bytes privately. They can be displayed, not extracted
/// as a request.
pub struct Plan { /* operation, vehicle, unit, value before, value expected, digest */ }

impl Plan {
    pub fn digest(&self) -> Digest;
    pub fn report(&self) -> Report;      // what a dry run prints
    /// Fails unless the approval is for this digest, unexpired and unused.
    pub fn approve(self, approval: &Approval, now: SystemTime) -> Result<ApprovedPlan>;
}

/// Not Clone, no public constructor. Consumed by `execute`.
pub struct ApprovedPlan { /* Plan, approval id */ }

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
    Broadcast { step: Step },                      // went out on the functional address
}
```

What the shapes buy:

- **No raw bytes in.** There is no function anywhere that takes `&[u8]` and sends it as a
  non-read request. Bytes come from `Operation` plus a range-checked `Value`.
- **No general write API.** There is no "write data identifier X" function. Each
  operation fixes its service and identifier. The allowlist is the API.
- **Vehicle-bound.** A `Plan` can only come from a `Connected`, which can only come from
  run-time reads through the adapter it borrows. The borrow ties the plan to that adapter
  session: a restart or reconnect ends the `Connected`.
- **Single use.** `approve` and `execute` take their inputs by value and the types are
  not `Clone`. The approval is also marked consumed on disk before sending (G5.4), which
  covers a crash and a second process.
- **Physical only.** `ControlUnit` holds a target built by `CanTarget::physical`, so the
  functional address is not representable.
- **One sender.** The private `WriteRequest` and the single `execute` give a reviewer one
  function to read to know everything that can reach the bus.

### State machine

```
Identified --plan--> Planned --approve--> Approved --execute-->
    Prechecked   (G2.4 value unchanged, G3 voltage, G4.5 default session)
 -> InSession    (only if the operation needs one: 10 03, F186 confirmed)
 -> Checked      (G6 restart check, G3.3 voltage, line idle)
 -> Sent         (intent recorded, request written once)
 -> Answered     (positive, negative, or none)
 -> ReadBack     (G2.5)
 -> Closed       (default session confirmed)
 -> Outcome
```

Every state before `Sent` exits to `Refused` on any failed check. `Sent` is the point of
no return: from there the only exits are the outcomes that describe what the unit may now
contain. Dry run stops at `Planned`.

### Tests and review required before any of this merges

- **Negative tests, one per rule.** For each requirement in section 3, a test in which
  only that requirement is violated and the simulator records that no state-changing
  frame was sent. A rule without such a test is not implemented.
- **Exhaustive service test**, in the style of `exactly_these_services_are_accepted`:
  across all operations and all values, the set of service bytes the executor can emit
  is exactly a list written out in the test.
- **Compile-fail tests**: `WriteRequest` cannot be named outside the module. `Plan` and
  `ApprovedPlan` cannot be constructed or cloned. `obdkit_stn::write` does not exist
  without the feature.
- **Simulator fault injection** at every step of every operation: adapter restart, banner
  split across reads, no answer, late answer, NRC 0x78 once and repeatedly, NRC 0x22,
  0x31, 0x33, 0x7F, a frame from another identifier, a value that changes between the
  plan and the write, a voltage that sags between checks, an audit log that fails to
  flush. The simulator stays written from the standards and the manual, sharing no code
  with the gate.
- **Property test**: for any interleaving of injected faults, the number of
  state-changing frames per approval is at most the number in the plan, and each
  appears in the audit log before it appears on the simulated bus.
- **Bench** as in G8.
- **Review.** The write module and every operation definition get a second reviewer
  where one exists (a `CODEOWNERS` entry on the module). The tests for the write crate
  run as a required CI job, added to the ruleset on `main`. See decision D9.

## 5. Vehicle and control unit data

- Operation definitions hold only what is publishable: service, identifier, layout, part
  and software numbers, evidence citations. Whether part numbers and layouts taken from
  factory documentation count as factory-derived data, and so belong in `local/data/`, is
  decision D6.
- Approvals, audit records, saved values, traces and bench evidence live under `local/`
  and are never tracked.

## 6. Stages

What could be allowed, in order, if anything ever is. Each stage is a separate decision,
and each needs the one before it to have a clean record.

### Stage 0: nothing

The state of the repository. The driver sends read-only services.

### Preconditions for any stage

- The driver verified on a real bus (#3), including multi-frame answers and the setup for
  a single control unit, which have only run against the simulator.
- Restart detection confirmed on hardware, and the pre-write check (#6, G6) built and
  shown on the bench with the adapter power cycled at each step.
- Response-pending handling (#7).
- The services layer (#17), control unit discovery (#19) and definitions with provenance
  (#18), so that identity (G4) and evidence (G7) have something to stand on.
- The bench rig (#4) with fault injection.
- Decisions D1 to D4 made.

### Stage 1: clear stored trouble codes on one control unit

UDS service 14 with group FFFFFF, sent to one unit's physical address.

- Why first: it runs in the default session, needs no security access, carries no data to
  get wrong (F2, F5, F12 do not apply) and fits a single frame. A unit that receives it
  unintended clears its codes and nothing else, so even F8 is bounded.
- What it costs: F14. Freeze frames are erased and readiness monitors reset. Some units
  also reset learned values. It is not reversible, so the saved snapshot (G2.3) is the
  only copy. The dry run report says all of this in plain words.
- The read-back (service 19) is expected to show no stored codes. A code that returns at
  once is a fault that is still present: reported, not treated as a failed write.
- Not in this stage: OBD service 04 on the functional address, which clears every
  emissions unit at once and conflicts with G4.4. Not the airbag unit, whatever the
  service (see "Never").
- Extra precondition: a bench run that shows what the adapter does with service 14 after
  a restart at each point of the sequence, so the bound on F8 is observed, not assumed.

### Stage 2: one reversible value, extended session, no security access

Service 2E on a single data identifier, where service 22 reads the same identifier with
the same layout.

- Why second: the first real write. Reversible by construction (G2, section 7), but F1,
  F2, F5, F6, F9 and F12 all apply, and it needs a session (10 03) and tester present.
- Limited to: a value that fits a single frame (four data bytes), unless requests longer
  than one frame (#10) have been built and bench-tested. Units that are not on the
  excluded list below. Definitions with a real control unit bench run (G8.3).
- F8 is not bounded here: a 2E broadcast on the functional address is accepted by any
  unit that has that identifier writable in its current session. In the default session
  most refuse, but that is an observation per vehicle, not a guarantee. Stage 2 therefore
  depends on decision D2.
- Excluded units in this stage: brakes, steering, airbag, immobiliser, engine and
  transmission control. Body and comfort units first.

### Stage 3: writes that need security access (27)

- Adds: seed and key. The key algorithm is manufacturer data, so its provenance (G7) and
  where it may live (`local/` only) are problems of their own. Wrong keys count towards a
  lockout that may be permanent (F6).
- Extra rules: one key attempt per approval, never a second. The gate reads the attempt
  counter or delay state first where the unit exposes it. No brute force, ever.
- Recommendation: not planned. Revisit only after stage 2 has a track record, per
  operation, as its own decision.

### Not planned, individually decided if ever: routines (31) and input/output control (2F)

Each routine is its own program inside the control unit, with effects the service number
says nothing about. Input/output control moves hardware (F15). Neither fits a
read, write, read-back model, and each would need its own design, not an entry in an
allowlist.

### Never

In line with the out-of-scope list in issue #20, extended with the services that only
exist to support them:

- Reprogramming: request download or upload, transfer data, transfer exit (34, 35, 36,
  37), write memory by address (3D), the programming session (10 02), and the services
  used to quieten the bus for it (communication control 28, control DTC setting 85).
- Immobiliser and key functions, in any unit.
- Airbag and restraint units: no write of any kind, including clearing codes or crash
  data. Reading stays available.
- Odometer, VIN and anything that alters the vehicle's identity or legal record.
- Emissions calibration and anything that disables an emissions monitor.
- Any state-changing request on the functional address.
- Any raw CAN frame (#11) on a vehicle bus. Raw transmit bypasses services entirely. If
  it is ever built it needs its own guard, and the gate in this document does not
  cover it.

The allowlist enforces this list negatively as well: a test asserts that no operation
contains any of these services, in the style of
`the_read_only_list_has_no_service_that_writes_or_changes_state`.

## 7. Audit trail and backups

Every attempt leaves a record, including dry runs and refusals.

- **Where**: `local/writes/<UTC time>-<operation>-<last 6 of VIN>/`. Git-ignored, and the
  pre-commit hook already refuses staged files under `local/`.
- **Format**: `log.jsonl`, append-only, one record per line, each flushed before the step
  it describes proceeds. Each record carries the SHA-256 of the previous line, so a
  truncated or edited log is evident.
- **Records**: tool version and commit. Adapter identity and firmware. Protocol. VIN and
  every identification string read. Operation name and definition version with its
  evidence citations. Bench evidence reference. Every voltage reading with its time. The
  plan digest. The approval (when, what was typed). Every request and answer in the
  sequence, raw bytes, with timestamps, reads included. Each intent record (G9.2). The
  outcome, and the text shown to the user.
- **Saved values**: `before.bin` with the raw bytes of each value read under G2.1, plus
  `before.json` with identifier, length, the unit's identification and a SHA-256 of the
  bytes. Written once and never modified. For a code clear: every code with status and
  its freeze frame or snapshot data.
- **Restore** is an operation like any other. `restore <record>` builds a plan whose
  value is `before.bin`, and goes through the whole gate again: dry run, identity,
  voltage, approval, restart check, read-back. Extra conditions: the VIN and unit
  identification must equal those in the record (G7.7), and the unit's current value must
  equal what that record wrote. If the current value is something else, the restore says
  so and needs its own approval of that fact.
- **No restore exists** for operations marked irreversible. The tool says so at plan time
  and again at approval.
- Records are never deleted by the tool. An approval record is marked consumed, not
  removed.

## 8. Abort and recovery

Principles: before the point of no return, stop and send nothing more that changes state.
After it, find out what the unit contains, by reading only, and say exactly that. Never
retry, never guess, never report success that was not read back.

| Step | Failure | What the gate does | State the unit may be in | What the user is told |
| ---- | ------- | ------------------ | ------------------------ | --------------------- |
| Identify, plan | Any read fails, identity not on the allowlist, values differ between reads | Refuse. Reads only so far. | Unchanged. | "Nothing was sent that changes the vehicle." and the reason. |
| Prechecks | Voltage out of range or unstable, unit not in default session, value changed since plan, approval missing, expired or used | Refuse. | Unchanged. | The same, with the measured values. For a non-default session: "another tester may be connected". |
| Audit | A record cannot be flushed | Refuse before the next request. If a session is open, stop tester present and let it expire. | Unchanged, or in an extended session that ends within 5 s. | "Could not write the audit record. Stopped." |
| Session change | Negative response (0x22, 0x7E, 0x12) | Stop. Confirm F186 = 01. | Default session, unchanged. | "The control unit refused the session", NRC in words. |
| Session change | No answer | Stop. Wait 5 s. Read F186. | Default session after S3 expiry at the latest. Value unchanged. | "No answer to the session request. The control unit is back in its default session." or what F186 said. |
| Restart check | Echo seen, wrong setting reported, unprompted input | Stop. Nothing further is sent, as the driver does for `Error::AdapterReset`. The session expires by itself. | Value unchanged. Session ends within 5 s. | "The adapter restarted before the write. Nothing was written. Check power and cabling before trying again." |
| Write | Negative response other than 0x78 | Stop. Read the value back twice. Leave the session. | Should be unchanged. The read-back decides. | "The control unit refused the write" (NRC in words: 0x22 conditions not correct, 0x31 out of range, 0x33 security access denied, 0x7F not in this session, 0x93 voltage too low), then "value confirmed unchanged" or the mismatch text below. |
| Write | 0x78 response pending | Wait P2* after each, up to the cap. Keep the line otherwise silent. | Writing. | Progress only. |
| Write | No answer, or patience exhausted after 0x78 | Outcome unknown. Do not resend. Wait the cap, then read the value back twice. | Old value, new value, or mid-write. | If read-back = new: "No confirmation arrived, but the value reads back as written." If = old: "The write did not take effect. Nothing was changed." If neither or unreadable: mismatch text. |
| Write | Reply is echoed (adapter had restarted) | Outcome `Broadcast`. Stop. Reinitialise, then read the value from the target, and from every unit discovery knows of that answers on that identifier. | Any unit that accepts the request on the functional address may have changed. | "The adapter restarted and the request was sent to every control unit." with the list of units read and what each holds. |
| Write | Adapter or serial fault after the request was written | As "no answer": reinitialise, read back. | As "no answer". | As "no answer". |
| Read-back | Differs from expected and equals the old value | Report. No retry. | Unchanged. | "The control unit confirmed the write but still holds the old value. It may need an ignition cycle." Then G2.6. |
| Read-back | Differs from both old and expected | Outcome `Mismatch`. No automatic restore. Leave the session. | Holds an unexpected value. | "The control unit holds a value that is neither the old nor the intended one." Both values and the saved file are shown, with the exact `restore` command. Restoring is the user's decision and goes through the gate. |
| Read-back | Cannot be read | Outcome `Unknown`. | Unknown. | "The write was sent and could not be verified." The saved value's path, and: do not cycle the ignition before reading again, if the definition says the value is applied at ignition. |
| Closing | Return to default session fails | Stop sending. Wait 5 s. Read F186. | Default session after S3 expiry. | The session state found. |
| Any step after intent | The tool itself crashes or the host loses power | On the next run, the tool finds an intent with no outcome and refuses every operation on that VIN until `resolve <record>` has read the value back and recorded what it found. | Old value, new value, or mid-write. | "An earlier write to this vehicle has no recorded outcome." |

Why there is no automatic restore after a mismatch: the conditions that produced a wrong
result (voltage, a second tester, a wrong layout) are still present, and a restore is one
more write under them. The tool puts the facts and the command in front of the user.

Exit status: 0 only for `Verified` and for a completed dry run. Every other outcome has
its own non-zero status, so a script cannot mistake `Unknown` for success.

## 9. Decisions for the owner

Each with options and a recommendation. Nothing below is decided.

**D1. Should the repository ever contain a write path?**
Options: (a) never, and close #20 with this document as the reasoning; (b) yes, stage 1
only; (c) yes, staged as in section 6.
Recommendation: (c) as a direction, with each stage its own later decision, and no code
before every precondition in section 6 is met. If the only goal is clearing codes, (b).

**D2. The interval G6 cannot close: accept it, or write through an interface that fails
closed?**
Options: (a) accept the residue for operations that are bounded under broadcast (stage
1), and decide again for stage 2; (b) require a CAN interface where the host builds the
frames (a USB-CAN interface as on the bench rig, #4) for all writes, since such a device
has no "restart on defaults and keep transmitting" behaviour; (c) look for an adapter
setting that makes a restarted adapter unable to transmit (a stored protocol or
programmable parameter that leaves the bus closed), and confirm it on hardware.
Recommendation: (a) for stage 1. Investigate (c) in the manual and on the bench before
stage 2, and fall back to (b) if it does not exist. Stage 2 should not ship on (a).

**D3. Restart check: always, or chosen per request? (the open question in #6)**
Options: (a) always on for writes, never for reads; (b) per request; (c) always for
everything.
Recommendation: (a). An option that can be left off will be. Reads stay as they are: the
cost is one exchange per request and the documented case is tolerable for them.

**D4. Voltage thresholds and the power source rule.**
Options: (a) the values in G3 (12.2 V to 15.0 V at the adapter, 0.3 V spread, 12.0 V at
the control unit, 0.7 V disagreement); (b) stricter: require a reading that shows a
supply is connected (13.0 V or more) for any session-holding operation; (c) per-operation
thresholds in the definition.
Recommendation: (a) for stage 1, (b) for stage 2 and above, since a measured 13 V is
better than a typed confirmation. Calibrate the adapter's reading on the bench first.

**D5. Where operation definitions live: compiled in, or data files?**
Options: (a) compiled into the write module, so the allowlist changes only by a reviewed
code change; (b) data files as in #18, loaded at run time, pinned by SHA-256 in the
code; (c) data files loaded freely.
Recommendation: (a). A definition loaded at run time is a raw-bytes interface with a
file in front of it. (b) is acceptable if definitions have to stay in `local/` (D6). Not
(c).

**D6. Are part numbers, identifiers and layouts from factory documentation publishable?**
Options: (a) treat everything from factory documentation as factory-derived: such
operations live only in `local/data/` (which forces D5 (b)); (b) publish what is also
available from an independent public source, and cite that source.
Recommendation: (b), with the standardised services and identifiers (14, 19, F1xx) as
the tracked core. Anything known only from factory material stays in `local/`.

**D7. What counts as approval when there is one person?**
Options: (a) the two-step, typed confirmation in G5; (b) add a minimum delay between
`plan` and `approve` (for example 60 s) so the report is read, not skipped; (c) require
a second person's token for stage 2 and above.
Recommendation: (a) plus (b). (c) when a second person exists. Fifteen minutes of
approval lifetime is a guess: shorter is safer, longer is less likely to be worked
around.

**D8. Bench evidence when no real control unit of that part number can be had.**
Options: (a) refuse: no bench unit, no operation; (b) allow with an observed trace from
the same part and software number as the substitute; (c) allow on the simulator alone.
Recommendation: (a) for stage 2 and above, (b) for stage 1, never (c).

**D9. Review of the write module and its operations.**
Options: (a) the existing rule (a pull request with CI) is enough; (b) a required second
reviewer on the write module and definitions through `CODEOWNERS` and the ruleset; (c) an
external review before the first release with the feature.
Recommendation: (b) as soon as there is a second person, and (c) before stage 2. Until
then, a waiting period between opening and merging such a pull request.

**D10. Engine running or not.**
Options: (a) always engine off, ignition on, with a supply; (b) per operation, since
some units only accept some requests with the engine running or refuse them when it is
(NRC 0x83, 0x84); (c) allow engine running as the power source.
Recommendation: (a) by default, (b) where the definition has evidence for it. Never
with the vehicle moving: refuse if a speed reading is available and not zero.

**D11. Detecting a second tester.**
Options: (a) the F186 check in G4.5 only; (b) add a period of bus monitoring (#12) on
the diagnostic identifiers before starting, and refuse if any request not sent by this
tool is seen; (c) also ask the user to confirm that nothing else is plugged in.
Recommendation: (a) and (c) for stage 1. (b) is a precondition for stage 2, which makes
#12 one too.

**D12. Should stage 1 include OBD service 04?**
Options: (a) no, UDS 14 on one unit only; (b) yes, on a physical address; (c) yes, on
the functional address, as generic scan tools do.
Recommendation: (a). (c) contradicts G4.4 and clears every emissions unit at once. (b)
only for a vehicle whose engine unit has no UDS service 14.

**D13. Older protocols.**
KWP2000 has equivalents (14, 3B, 10) with different sessions and timing, and some
manufacturer protocols do not use ISO 15765-2 at all (#11).
Options: (a) the gate covers UDS on ISO 15765-2 with 11-bit identifiers only; (b) extend
per protocol later, each with its own review of sections 2, 3 and 8.
Recommendation: (a), and (b) only after stage 2 exists for UDS.

## 10. Status

- Nothing in this document is implemented. No part of it has run against a simulator, a
  bench or a vehicle.
- Session, timing and negative response behaviour is taken from ISO 14229-1 and
  ISO 15765. Individual control units deviate, which is what G4.3, G7 and G8 are for.
- Adapter behaviour is taken from `docs/driver.md`, where restart detection is listed as
  simulator-only. That the adapter is powered from USB and measures the vehicle's supply
  separately is taken from `docs/firmware-update.md` and `Adapter::voltage`. The
  accuracy of that measurement has not been checked.
- The thresholds and durations in G3, G5 and G6 are proposals with no measurement behind
  them.
