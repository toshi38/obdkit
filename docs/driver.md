# The adapter driver (`obdkit-stn`)

A Rust library that drives an OBDLink / STN adapter over its serial port: initialise it,
identify it, select a CAN protocol, send a read-only diagnostic request and get the complete
answers back. It can also listen on a CAN bus without transmitting anything, and send
raw CAN frames in a session that the caller has sanctioned, limited to frames a known
framing admits as reads. And it has the write gate (`src/write`, `docs/write-gate.md`):
the one way a request that changes a control unit is sent, from a plan made of a
listed operation and of reads at run time, after a person has confirmed it.

## Quick start

```sh
cargo run --bin obdkit-adapter -- info     # identity, supply voltage, selected protocol
cargo run --bin obdkit-adapter -- probe    # OBD service 01 PID 00 on 500 kbps CAN
```

`obdkit-adapter run SCENARIO` goes through one of a few fixed sequences of calls and prints
how each ended; `info` and `probe` are two of them. They exist to be recorded: see
"Recording and replay". The tool exits with status 1 if any call failed, and also
if a call ended in a way that stops the procedure of `docs/first-vehicle.md`: a raw session
that was refused, or a proving request that did not prove the framing. Such an outcome is
printed like any other and written to standard error as an error as well. Its error
messages never show what follows `usbserial-` in a device name, since on macOS that is the
adapter's serial number.

All of these take `--port /dev/cu.usbserial-XXXX` and `--baud N` (the rate the adapter is set to;
115200 unless it has been changed). With no vehicle attached `probe` ends with a CAN error,
which is the adapter saying it has no bus.

```rust
use obdkit_stn::{Adapter, CanId, CanTarget, Protocol, ReadRequest};

let mut adapter = Adapter::open("/dev/cu.usbserial-XXXX", 115_200)?;
adapter.set_protocol(Protocol::HsCan500Kbps)?;

let engine = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap())?;
let answers = adapter.can_request(&engine, &ReadRequest::new(&[0x22, 0xF1, 0x90])?)?;
```

Listening takes what to listen for and when to stop, and returns the frames it heard:

```rust
use obdkit_stn::{CanId, IdFilter, Listen, ListenLimits, RawProtocol};
use std::time::Duration;

adapter.set_protocol(Protocol::HsCan500Kbps29Bit)?;
let unit = IdFilter::exactly(CanId::extended(0x01200021).unwrap());
let listen = Listen::new(RawProtocol::HsCan500Kbps29Bit, &[unit])?;
let capture = adapter.listen(&listen, ListenLimits::new(2000, Duration::from_secs(5))?)?;
```

Or each frame as it arrives, with a way to end the listen early, and at the end whether
the frames handed over are confirmed as the whole capture:

```rust
use obdkit_stn::{Flow, RawFrame};

let limits = ListenLimits::new(2000, Duration::from_secs(5))?;
let mut keep = |frame: RawFrame| {
    println!("{} {:02X?}", frame.id, frame.data);
    Flow::Continue
};
match adapter.listen_with(&listen, limits, &mut keep) {
    Ok(ended) => println!("confirmed, ended by {ended:?}"),
    Err(unconfirmed) => println!("not confirmed ({:?}): {unconfirmed}", unconfirmed.why),
}
```

A raw session takes a sanction: which preset, which framing on which identifier, what
may be read from which unit, and where answers come from. On a vehicle it is step 5 of
`docs/first-vehicle.md`, after the steps before it:

```rust
use obdkit_stn::{Framing, RawSanction, UnitReads};

let p1 = Framing::VolvoP1;
let central = UnitReads::of(0x50).block(0xFB);
let sanction = RawSanction::new(RawProtocol::HsCan500Kbps29Bit)
    .reads(p1.request_id(), p1, &[central])?
    .answers_from(unit)?;
let mut session = adapter.raw_session(sanction, Duration::from_secs(30))?;
let frames = session.exchange(p1.request_id(), &[0xCB, 0x50, 0xB9, 0xFB, 0, 0, 0, 0])?;
session.close()?;
```

On a bus with 29-bit identifiers, select a 29-bit protocol and build the target from 29-bit
identifiers:

```rust
adapter.set_protocol(Protocol::HsCan500Kbps29Bit)?;
let engine = CanTarget::physical(
    CanId::extended(0x18DA10F1).unwrap(),
    CanId::extended(0x18DAF110).unwrap(),
)?;
let everyone = CanTarget::obd_functional_29bit();
```

## What it will and will not send

**The first connection to a vehicle follows `docs/first-vehicle.md`, in order.** Nothing
here has run on a vehicle. The driver enforces the first proof of that procedure itself
(the framing proof, below), and each later step is permitted on a vehicle once the one
before it has been shown there.

`Adapter` is the only way this crate talks to a vehicle. It sends three things and
nothing else: a request, which is a read-only service ("The framing proof" and the
four sides below); a raw frame in a sanctioned session, which is a read of a framing
("Raw sessions"); and a write, which only comes out of the write gate ("The write
gate", at the end of this section).

A request, which is what `Adapter::can_request` sends, is limited on four sides:

- **Services.** `Adapter::can_request` takes a `ReadRequest`, which can only be built from
  a service on the read-only list in `src/request.rs`: OBD services 01, 02, 03, 05, 06, 07,
  09 and 0A; KWP2000 12, 13, 17, 18, 1A and 21; and UDS 19 and 22.
  Clearing fault codes, session changes, security access, writes, I/O control, routines and
  transfers are refused before anything is sent. So is tester present (3E): it reads
  nothing, and its one effect is to keep alive a session that some tester opened, this
  one or another.
- **Size.** A request of 1 to 7 bytes, an ISO 15765-2 single frame, can be any service on
  the list. Longer requests exist for one service only: UDS 22 (read data by identifier)
  with 4 to 32 whole data identifiers, which is 9, 11, 13 and so on up to 65 bytes. They go
  to one control unit only, never to a functional address. See "Requests longer than one
  frame" below for why the limit is 32 and why length gives no service a writing form.
- **Identifiers.** Targets are diagnostic identifiers only.
  - 11-bit: 700 to 7FF. One control unit by request and response identifier, or the
    legislated OBD functional address (7DF, with answers from 7E8 to 7EF). For one
    control unit the two identifiers must differ, neither may be 7DF, and the sixteen
    identifiers that ISO 15765-4 reserves for the legislated OBD control units are
    accepted only in the role and the pair the standard gives them:
    - 7E0 to 7E7 are request identifiers. Each is answered on the identifier 8 above it
      (7E0 on 7E8, up to 7E7 on 7EF) and on no other, and none of them is accepted as a
      response identifier.
    - 7E8 to 7EF are response identifiers, each for the request identifier 8 below it
      and for no other. None of them is accepted as a request identifier, so the
      adapter is never set to transmit on an identifier a control unit answers on. A
      call with the two identifiers swapped is refused for this reason.
    - The rest, 700 to 7DE and 7F0 to 7FF, is manufacturer specific. Any two different
      identifiers from it make a target, because the distance between request and
      response is not fixed there (often 8, but not always). Nothing stops a pair from
      this range being the wrong way round: which of two such identifiers a control unit
      listens on is known only from data about the vehicle.

    That is 8 OBD pairs and 239 x 238 manufacturer specific ones. A control unit that
    used an identifier from 7E0 to 7EF in any other way could not be addressed. None is
    known, and the standard does not allow one on a vehicle with legislated OBD.
  - 29-bit: ISO 15765-4 normal fixed addressing with the tester at address F1, and nothing
    else. One control unit at address `tt` is the request identifier `18DA tt F1` paired
    with the response identifier `18DA F1 tt`. `tt` can be anything but F1 (the tester),
    33 (the functional address), FF (the J1939 global address) and FE (the J1939 null
    address). The legislated OBD functional address is `18DB33F1`, with
    answers from `18DAF100` to `18DAF1FF`. Every other 29-bit identifier is refused when
    the target is built: another priority, a set data page bit, another source address,
    mixed addressing, J1939 parameter groups, a response that does not belong to the
    request.
  - A target is only used on a protocol with identifiers of the same length. An 11-bit
    target on a 29-bit protocol, or the reverse, is refused before a byte is written to
    the adapter. This check in the driver is the only guard: the adapter itself answers
    `OK` to an 11-bit header on a 29-bit preset and to a 29-bit header on an 11-bit one.
- **The framing proof.** The adapter is taken to put the ISO 15765-2 protocol control
  bytes in front of a request, and nothing has shown on a bus that it does. Until an
  answer has shown it, since the last initialisation and the last selection of a
  protocol, the driver sends only a request that would do nothing without those bytes,
  and refuses every other with `Error::FramingUnproven` before anything is written.
  Of the services on the list that is 01 (other than the exact request `01 00`), 02,
  03, 05, 06 and 07, and a long request with a byte from 01 to 07 or a byte 10 in it.
  See "The framing proof" under "Design notes".

**A raw session sends only reads of a framing that the caller sanctioned.**
`Adapter::raw_session` is the one way to send something that is not a `ReadRequest`:
frames on a raw CAN preset, for control units that do not speak ISO 15765-2. See "Raw
sessions". Its limits:

- Nothing is sent without a `RawSanction` built by the calling code for that one
  session. The driver keeps none and has no default.
- A frame goes only to an identifier the sanction names, and only if the `Framing`
  named there admits it as a read: the length of a frame, a length marker that fits, a
  unit address the sanction names, and a service with an identifier or block on the
  framing's read list. That list comes from public descriptions of one manufacturer's
  protocol, not from a standard, which is why the sanction is needed as well.
- The identifiers are not diagnostic identifiers in the sense of the list above: a
  framing sends where its manufacturer's units listen (`000FFFFE` for the Volvo P1
  framing).
- Before the first frame the adapter has to hear a frame on the bus at the preset's bit
  rate. Silence refuses the session.
- A session sends single frames. Nothing in the crate sends a frame that writes to a
  control unit, changes a session or unlocks one.
- Whole-frame patterns for a bus with no framing, and starting on a silent bus, exist
  only with the cargo feature `bench`, which a build used on a vehicle does not have.
- For the whole session the adapter is a node on the bus that acknowledges frames, and
  its stored preset is the raw one.
- **On a vehicle it is step 5 of `docs/first-vehicle.md`**, on a bus whose bit rate an
  answered request has proven, after the listen of step 4, and with a sanction for one
  read of one unit. A well formed answer in the framing from that unit is what shows
  that the frame went out as written (#116). What a sanction may name on a unit beyond
  that is #119.

**Listening sends nothing.** `Adapter::listen` transmits nothing on a bus: no frame, no
acknowledgement and no flow control frame. See "Listening on a raw preset". What it
does not widen:

- It takes no identifier to send to and no data. The values a caller chooses that reach
  the adapter are one of four preset numbers, patterns and masks that are identifiers by
  construction, and a count of frames from 1 to 32767.
- A raw preset is a `RawProtocol`, not a `Protocol`. `can_request` runs only with a
  `Protocol` selected, and while the adapter is on a raw preset none is, so no request
  can go out on one.
- It is refused, before anything is written, unless a `Protocol` is selected. Leaving
  selects that protocol again, so the preset the adapter has stored after the call is
  the one it had stored before. During the call the stored preset is the raw one: see
  "The stored preset" under "Listening on a raw preset".
- Every line it writes has the terminator, like every other line. The one thing it
  writes that is not a line is the single space that stops the adapter, which is the
  same space that starts a resynchronisation. `Adapter::listen_with`, which hands
  frames over as they arrive and can be ended early by its caller, writes the same
  lines and the same space: ending early only writes that space sooner.
- The adapter does not acknowledge frames while it monitors in the mode the driver
  sets (`STCMM 0`). That is the manual's statement. On a bus it has not been seen
  (#111), and the manual does not say whether an adapter in this mode can put an error
  flag on a bus whose frames it cannot decode. So on a vehicle a listen comes after an
  answered request has proven the bit rate of that bus (`docs/first-vehicle.md`, step
  4). A bus whose bit rate is known only from a public source is the riskier case and
  is listened to last.

The serial link and the command channel are private to the crate, so code using the crate
cannot send the adapter bytes or commands of its own. The guarantee covers this crate's
API. It does not cover a program that opens the serial device with something else.

The adapter also transmits one kind of frame on its own: a flow control frame in answer to
the first frame of a long answer. For a single control unit it goes out on the request
identifier. For the OBD functional address it goes out on the answering identifier minus
8, which is 7E0 to 7E7. For the 29-bit OBD functional address it goes out on the answering
unit's own request identifier: `18DA tt F1` for an answer from `18DA F1 tt`. The 29-bit
functional target accepts answers from the whole range `18DAF100` to `18DAF1FF`, so a
first frame from any source address in that range makes the adapter send a flow control
frame on the identifier with the last two bytes swapped.

**A restarted adapter.** An adapter that restarts on its own comes back on its defaults.
There it sends any line of hex digits as a request on the functional address, and it can
start reading in the middle of a line that is on its way (measured, see Status). Every
line the driver writes once it has turned the adapter's batched commands on therefore ends
with `|ATSS`, and a request is never a line of hex digits: see "Line tails and the
terminator". What that gives, and what it does not:

- A restarted adapter that receives such a line, whole or from any character on,
  transmits nothing. It refuses whatever has the `|` in it, because batched commands are
  off again, and of what comes after the `|` only `ATSS` is a command, which does
  nothing.
- A request names the identifier it goes to in the same command as its data, so no
  request depends on an identifier that an earlier command set.
- Three lines are written before batched commands are on, in every initialisation:
  `ATI`, `ATWS` and `STBC 1`. `ATWS` and `STBC 1` are written once each. `ATI` is
  written up to three times while the adapter is asked to identify itself, and again if
  the channel resynchronises before `STBC 1`. Two ends of `STBC 1` are hex digits,
  `BC 1` and `C 1`. An adapter that restarts while that line is on its way and starts
  reading at exactly one of those two characters sends one frame with the single byte
  `BC` or `C1` on the functional address of the protocol it has stored. Neither byte is
  a service this project knows a control unit to act on (ISO 14229-1 has `C1` among the
  response identifiers and `BC` in a range left to system suppliers; that is the
  standard's table, not something seen on a vehicle).
- The worst case of those two ends is an adapter with no protocol stored, such as one
  that has never been given a preset. For it a line of hex digits starts an automatic
  protocol search, and a search transmits: the adapter tries its protocols one after
  another and sends the request on each, so the byte goes out on more than one bus and
  speed, at bit rates that need not be the vehicle's. Storing a preset beforehand
  limits this to one frame on one bus (#97).
- `STBC 1` is written as soon as the prompt after the reset has been read, about a
  millisecond later. That the banner before that prompt is the answer to the driver's
  `ATWS`, and not the banner of a restart the adapter made by itself at the same
  moment, is not checked. On a supply that keeps dipping, the moment after a banner is
  when the next restart is most likely, and that is when the one line with ends of hex
  digits is on its way. A caller that answers `Error::AdapterReset` by calling
  `Adapter::reinitialise` at once, again and again, writes `STBC 1` into every one of
  those moments. Do not reinitialise in a tight loop: after `Error::AdapterReset`,
  wait until the supply is steady (seconds, not milliseconds) and limit the number of
  attempts. An exchange or a quiet time ahead of `STBC 1` is proposed in #105.
- Nothing here covers characters that are lost from the middle of a line. On an adapter
  that has not restarted, a request line that loses its beginning (`STPX h:7E0, d:`)
  leaves hex digits and the terminator, which the adapter sends on the identifier of
  the target setup: the same control unit, since the setup still sets it. A line that
  loses digits from its data is another request: `221101`, a read of identifier 1101,
  without its first two digits is `1101`, which resets a control unit. The reply to
  either is whole, so the driver cannot tell. On a restarted adapter, a line that loses
  both its beginning and its terminator leaves hex digits that are broadcast. Each of
  these needs characters to vanish from inside a line. The one partial read that was
  measured was a clean end of a line.

That the adapter refuses a line is separate from the driver knowing that it restarted.
The second rests on the banner, the echo and the `OK` of the terminator: see "Adapter
restarts".

Selecting a protocol does not transmit; the first request opens the bus. Choose the
protocol that matches the bus: an adapter transmitting at the wrong bit rate disturbs the
other units on it.

### The write gate

`obdkit_stn::write` is the gate of `docs/write-gate.md`, stage 1. **Nothing of it has
been sent to a vehicle or to a real adapter**: it has run against the simulated
adapter only, and its one operation lists no unit type, so the library as it is
built writes to no control unit.

- **What can be written is a list.** `write::operations()` has one entry,
  `clear-stored-trouble-codes`: UDS service 14 with the group `FFFFFF`, to one control
  unit. An `Operation` cannot be made outside its module, and no function of the
  crate takes bytes and sends them as anything but a `ReadRequest`. OBD service 04,
  session changes, security access, writes of data, routines, input and output
  control and transfers are in no operation, and stay refused as requests.
- **One control unit.** A `UnitTarget` is built from a physical `CanTarget`. A
  functional address is refused when it is built, so the gate has no value for one.
- **The steps are types.** `Connected::identify` (a listen for a second tester, then
  the vehicle identification number and the unit's identification, read-only),
  `Connected::plan` (the value read twice, the voltage, the session, the speed, the
  host's power: a `Plan` with a digest), `Plan::confirm` (the digest found in the
  record store, not used, mirrored, and the confirmation typed: a `ConfirmedPlan`),
  `Connected::execute` (the intent on record, the request written once, the value
  read back: an `Outcome` for every path). A `Plan` and a `ConfirmedPlan` cannot be
  made or copied outside the gate. `write::dry_run`, `write::execute` and
  `write::resolve` are those steps in their fixed order.
- **One function sends, and a request is made from a proof.** `src/write/sealed.rs`
  holds the request (`WriteRequest`), the checks that stand before a write
  (`until_the_intent`) and the proof that they ran (`Prechecked`). A request has
  one constructor, which takes the confirmed plan and the proof, and the proof is
  made as the last thing the checks do, so no code in the crate makes a request
  without a confirmation and those checks. Its bytes are taken there from the
  plan's operation, on the closed list: a plan holds no request bytes.
  `Adapter::send_write`, private to the crate, takes the request by value, as
  `transmit_raw` takes an `Admitted`, so one request is sent once. It refuses,
  before anything is written, unless the adapter is set up for exactly that unit
  by the reads before it and has not been resynchronised since, the framing is
  proven, adaptive timing is off, the adapter has answered `OK` to a response
  timeout (`STPTO`) equal to the write's window since it was initialised, and the
  line is idle. It never sets a target up itself.
- **The checks are made twice.** Once for the plan, and again straight before the
  write, after the person has typed: the listen for a second tester, the session,
  the voltages, the speed, the host's power and the value.
- **The line.** `STPX h:<identifier>, d:<bytes>` with the ending every line has, the
  shape of a read line, composed in one place (`Channel::write_once`) and written
  once. It carries no timeout (`t:`): the manual has `t:` only override the one set
  with `STPTO`, which the gate sets and the adapter confirms before the write. A
  timeout in the line would be digits that a run of lost characters can join to the
  identifier or to the data (`docs/write-gate.md`, G6). The reply is read by the
  rule of `docs/write-gate.md`, G6.4: with the `OK` of the terminator and a clean
  answer of the unit it is an answer; the whole line echoed and then `?` is a
  restarted adapter that refused it; everything else is an unknown outcome, after
  which the adapter is initialised again and only read from. The request is never
  written a second time.
- **The waits.** The adapter waits 5.1 s for a frame and after each one, the unit
  has 30 s for its answer, and the host waits 37.1 s in all. After an unknown
  outcome the unit is given another 30 s in silence before the value is read back,
  twice: a unit that is still at work is not read as unchanged.
- **What the gate asks of its caller**: a record store (`Records`), the person
  (`Operator`) and the computer (`Host`). It reads no file and no terminal itself.
  The record store on disk is `write::store::Store`, which reads and writes files
  and names no adapter: the command-line tool uses it, and the gate's tests run with
  it against the simulated adapter.

## Layers

| Module | Job |
| ------ | --- |
| `link` (private) | A byte pipe: a serial port, or the simulated adapter in tests. |
| `channel` (private) | One command in, one reply out, ending at the adapter's `>` prompt. It gives every line its ending and refuses to write one without it. |
| `adapter` | Typed operations and the per-target adapter setup. |
| `isotp` | Parses the frame lines the adapter prints and reassembles multi-frame messages. |
| `request` | The read-only request type. |
| `raw` | What to listen for on a raw CAN preset, for how long, and the frames that were heard. |
| `transmit` | The sanction for a raw CAN session, and the session. |
| `framing` | Which frames of a manufacturer's protocol on raw CAN are reads. |
| `write` | The write gate: the listed operations, the plan and the executor. The one way a request that is not a read is sent. |
| `error` | Errors, including every fault message in the adapter manual. |
| `powersave` (private) | Reads the adapter's PowerSave summary and says whether it can fall asleep by itself. |
| `recording` | Recordings of the bytes exchanged with an adapter: making one, scrubbing it for publication and, in tests, replaying it. |

## Design notes

**What an error prints.** A frame can carry a vehicle identification number or a serial
number, so no error of the driver prints what the adapter printed. The errors that quote
it (`UnexpectedReply`, `Reassembly`, `FlowControlOverflow`, `LongRequestUnanswered`) hold
a `Detail`: the driver's own words, with each quote kept apart from them. `Display` and
`Debug` print the words and, for each run of quoted lines, how much was withheld. A quoted
line that is one of the adapter's own messages and nothing else (a fault message the
driver recognises, such as `NO DATA` or `CAN ERROR`, and `OK` and `?`) carries no
identifier and is printed, so that at a vehicle the last line of a reply can be told
without `--show-identifiers`:

```text
`STPX h:7E0, d:0100`: unexpected reply: <withheld: 1 line, 20 characters> | NO DATA
bad response framing: <withheld: 1 line, 18 characters>: the length digit says 8 data bytes but the line carries 7: ...
bad response framing: from 7E8: consecutive frame numbered 3 where 2 was expected
```

The command the driver wrote, the identifier a frame came from, counts and the driver's
reasons stay visible: they hold the request and nothing that was received. A line that
reads as a frame only with an identifier of the other length is quoted, and the
identifier it reads is not named: from a line that lost or gained digits it can be made
of data. Every reply line
is withheld, whatever the command, because a reply that was not understood can hold frames
from the bus whatever was asked: a reply to `STSN` is the adapter's serial number, and a
reply to a setting can carry frames that arrived late. Masking only the parts that look
like an identifier was not taken: a vehicle identification number reaches the adapter in
frames of at most seven bytes, so no frame line holds a run long enough for the rule for
text that the command line uses, and the header that marks a message as one (`49 02`,
`62 F1 90`) is in its first frame only.

`Error::reveal` and `Detail::reveal` print the whole text, with each quote between
backticks. They are called where a person asked for it (`obdkit` with
`--show-identifiers`) and where the write gate keeps the text in its record store, which
is under the git-ignored `local/`. Text turned into a `Detail` with `into()` is taken as a
quote, so text whose origin is not stated is withheld. An error has no source but a
failure of the serial link, so an error reporter that walks the chain finds nothing more.
`obdkit-adapter` prints errors in the withheld form too: with `--record` the recording
holds every byte the adapter printed.

**Who does what in ISO 15765-2.** The adapter formats the outgoing single frame and sends
the flow control frame that lets a control unit continue a long answer; both are timing
sensitive. The host only puts the received frames back together, which has no timing in it.
The adapter runs with headers on, so every received frame is printed with its identifier and
protocol control byte. A request longer than one frame is segmented by the adapter too: the
host never builds a first or consecutive frame.

**Requests longer than one frame.** What is accepted, and why length opens nothing:

- Only UDS 22 (read data by identifier) has a longer form. In ISO 14229-1 every two bytes
  after the service are one more data identifier to read; the service has no sub-function,
  so no suppress-positive-response bit, and nothing follows the identifiers. A long
  request is accepted only as the service and 4 to 32 whole identifiers (an odd length
  from 9 to 65 bytes). Up to three identifiers fit one frame.
- No other service on the list has a request above seven bytes. OBD services 01 to 0A
  take at most six PIDs or type bytes. UDS 19 takes a sub-function (bit 7 suppresses the
  answer, the read is the same), then a mask, a trouble code or a record number, seven
  bytes at most. The KWP2000 services take a record number, a group, a code, a status,
  an option or a local identifier; none is longer than five bytes. So every one of them
  is refused above seven bytes, whatever follows the service, including sub-functions
  with bit 7 set.
- Service 22 is also KWP2000 read data by common identifier, which takes one identifier.
  The KWP2000 standard defines no form of it with several, and how a KWP2000 control unit
  treats a long one is not known.
- KWP2000 services 21 and 22 take an optional transmission mode byte after the
  identifier: single, slow, medium, fast or stop. All but single start periodic
  transmission of the record, which runs until it is stopped or the session times out.
  That changes the control unit's state, though it writes nothing to memory. It fits one
  frame, so it is not a matter of length, and the single frame rule accepts it today, as
  it accepts a service 22 request with half an identifier (`22 F1`, `22 F190 F1`). Whether
  to refuse both is open (issue #93).
- No request of eight bytes can be built (service 22 with whole identifiers has an odd
  length).
- The limit of 32 identifiers is what grouping values for a read needs, far below the 4095
  bytes ISO 15765-2 allows and the "4k" the manual gives as the largest `STPX` message on
  an OBDLink EX. At 65 bytes the request is a first frame and nine consecutive frames,
  and the command line is at most 149 characters.

The tests that pin this are in `src/request.rs` and `tests/public_api.rs`.

How it is sent. The manual offers two ways: `STCSEGT 1`, a setting after which a line of
hex digits longer than seven bytes is segmented, or `STPX h:<identifier>, d:<data>`, one
command that "will turn on segmentation but will revert segmentation back to its previous
state (on or off) after sending the message", with the header given in the command ("If
omitted, the value set by ATSH is used"). The driver uses `STPX` with both `h:` and `d:`,
and for a request or a write nothing else (`r:`, `l:`, `x:` and `f:` are never sent,
and `t:` only with a raw frame: see "Raw sessions"). With `STCSEGT` what goes
on the bus would depend on a setting that a restart turns off, and the transmit identifier
on `ATSH`, which a restart sets back to the functional address. With `STPX` neither
depends on the adapter's state. A request of one frame is sent with the same command:
see "Line tails and the terminator".

What the manual says the adapter does while it transmits: it inserts the protocol control
bytes, waits for the control unit's flow control frame (`STCTOR`, "fcTimeout = 75 ms" by
default, which the driver does not change) and spaces the consecutive frames by the STmin
the unit gives ("The total separation time will never exceed 127 milliseconds"). If no
flow control frame comes, it prints `FC RX TIMEOUT` (`Fault::FlowControlTimeout`); the
manual names a filter that blocks the frame and a missing flow control pair as causes, and
the per-target setup provides both (`STFFCA` and `STCFCPA`). `OUT OF MEMORY` and the other
fault messages end a long request as they end any. The manual says nothing about the block
size, the "wait" status or the "overflow" status of a flow control frame, and documents no
message for them.

Whether the adapter prints the control unit's flow control frames is not in the manual.
Its reception flowchart sends frames that pass the flow control filter on to the block
filters and then to the serial port, which suggests it does. The driver accepts either:

- After a long request, flow control frames from the target that stand before every other
  frame of the reply are checked and not returned. Each must carry three bytes and the
  status "continue" or "wait", and the last must be "continue". "Overflow" is
  `Error::FlowControlOverflow`; an unknown status, a short frame or a run ending in "wait"
  is `Error::Reassembly`. Flow control frames and then a prompt, with no answer and no
  `NO DATA`, is `Error::UnexpectedReply`.
- A flow control frame anywhere else, and any flow control frame after a request of one
  frame, is still `Error::Reassembly`.

If the adapter does not print them, an overflow the control unit answers is not visible.

`NO DATA` after a long request is never returned as an empty list. A long request reaches
the control unit only through its flow control frames, and a unit that is not there shows
as `FC RX TIMEOUT`, so `NO DATA` means the unit refused or held back the request without
the adapter printing its flow control frame, or took it and stayed silent, which a unit
given a read data by identifier request to its own address should not do. Either way it
is `Error::LongRequestUnanswered`, which says the request may not have been delivered.
After a request of one frame, `NO DATA` alone is still the empty list.

A long request is refused on the functional targets (7DF and `18DB33F1`) before anything
is written: ISO 15765-2 allows only single frames to a functional address.

A long request that ends early (a fault message, a timeout of the host, a restart, a
character that interrupts the adapter) may have put the first frame and some consecutive
frames on the bus. A control unit discards an incomplete segmented message, so nothing
acts on part of it, and the whole of it would only have read. The driver ends in an error,
resynchronises where it always does, and sets the target up again before the next request.

**Initialisation.** A warm reset (`ATWS`), then batched commands on (`STBC 1`), and from
there every line with the terminator. The PowerSave summary is read (`STSLCS`) and an
adapter with a sleep trigger on is refused. Then every setting the driver depends on is
set explicitly, because the adapter's power-on defaults are programmable: echo off
(`ATE0`), no line feeds (`ATL0`), no spaces (`ATS0`), headers on (`ATH1`), the length
digit on (`ATD1`), CAN formatting on (`ATCAF1`), flow control on (`ATCFC1`), adaptive
timing on (`ATAT1`). The device must then answer `STI` with a firmware name starting
`STN`.

- *Batched commands.* The manual (sections 8.15 and 16): `STBC 1` turns them on, the
  setting is "saved in volatile memory and will not survive a reset or power cycle", and
  the default output format puts a `|` between the answers. The driver does not send
  `STBCOF` to select that format: the command has an end that is hex digits (`F 0`), and
  a reset has just restored the default. Another format would leave out the `OK` the
  driver requires, so it would be an error and not a misreading. An adapter that
  answers `STBC 1` with anything but `OK` is refused, with an error that says its
  firmware has no batched commands. One that answers `OK` and still does not run a line
  as a batch is refused at the next line, whose reply then has no `OK` of the
  terminator.
- *No sleep.* An adapter that sleeps wakes up through a reset that keeps its serial rate
  (the manual: it "will wake up and perform an ATWS reset"), and the driver sees a
  restart only in what the adapter prints afterwards. `STSLCS` lists the triggers. The
  reply is read line by line in the form the manual gives for it. Initialisation fails
  if a line is not one of those, if `UART SLEEP`, `EXT SLEEP` or `VL SLEEP` is missing,
  if any line whose name ends in `SLEEP` says `ON`, or if the control mode is not
  `NATIVE` (in the ELM327 mode other settings decide when the adapter sleeps). The
  summary is asked for before echo is turned off, which is when the driver starts
  looking for a restart banner in everything it reads: the summary can name the ELM327
  itself. The `STSLEEP` command is never sent.

**Frame lines carry their own length.** A frame line is hex digits with nothing to say
where it should end, so the driver has the adapter print the data length code of each
frame (`ATD1`). The manual: "Turn printing of CAN DLC on or off. The DLC will be printed
between the CAN ID and data bytes, but only if the headers are on (ATH1)." A line is
read as the identifier, one length digit, and data bytes, and it is a frame only if the
digit is 1 to 8 and exactly that many whole bytes follow. The manual does not say how
many characters the length takes or show such a line: one digit is this driver's reading,
and the same as the ELM327 the command comes from.

What the digit catches: a line that lost characters from its data bytes between the
adapter and the host, with the identifier and the digit left as they were and the loss
inside the one line. That is always an error. Without the digit such a line could pass
as a shorter frame, and where the lost bytes were covered by padding, as a complete
answer with other data. A whole line printed without the digit is always an error too
(half a byte is left over), so an adapter that did not apply the setting gives errors,
not data.

What it does not catch. Each of these still reads as whole frames and returns data that
no control unit sent:

- One run of lost characters that takes the length digit, when the digit that moves into
  its place counts the bytes left. `7E88064603010A0B0C55` (the answer
  `46 03 01 0A 0B 0C`) without `8064` is `7E8603010A0B0C55`, which reads as the answer
  `01 0A 0B`.
- The same in the last line of a long answer: `7E882727E25555555555`, the eighth frame
  of a 50 byte answer, without `82` is `7E8727E25555555555`, and the answer comes back
  whole with its last two bytes wrong.
- One run that spans two lines: the end of one, the carriage return and the start of the
  next. `7E88064100BE3FA81355` followed by `7E98064100981880115A`, without the 21
  characters in the middle, is `7E88064100981880115A`: the answer of 7E9 under the
  identifier 7E8, and one answer fewer.
- A line damaged in more than one place so that the data shrinks by as many bytes as the
  digit drops.
- Characters that were changed and not lost, which nothing on a serial line without a
  checksum can show.

The first three are pinned by tests named `known_limitation_...` in `src/isotp.rs`.

**Per-target setup.** For each new target the driver sends, in this order: the transmit
identifier (`ATSH`), normal addressing (`STCAF 0`), clear all filters (`STFAC`), clear the
flow control address pairs (`STCFCPC`), a flow control filter for the expected answers
(`STFFCA`) and, for a single control unit, the pair that says which identifier flow control
frames go out on (`STCFCPA`). The pair matters when request and response identifiers are
not eight apart. Every request names its identifier itself, so nothing that is
transmitted depends on `ATSH`. It is still set, so that a request line which lost its
beginning on the way to the adapter, and is run as hex digits, goes to the same control
unit and not to the functional address. The setup is cached. It is sent again when the target or protocol changes,
after `close_protocol`, after any request that failed for any reason, and after a query
or setting (the response timeout, adaptive timing) that was answered with anything but what
was expected. When a response timeout is not confirmed with `OK`, the adapter may be using
the old value or the requested one, so the host waits as for the longer of the two.

**29-bit identifiers.** Everything in this note follows the OBDLink Family Reference and
Programming Manual. A real adapter with no bus attached has accepted each command named
here. Everything about received frames, filters and flow control has only run against the
simulated adapter and is not confirmed on a real bus.

- *Protocols.* `STP 34` is ISO 15765 with 29-bit identifiers at 500 kbps and `STP 36` the
  same at 250 kbps (the manual's `STP` table; they correspond to ELM protocols 7 and 9).
  The adapter describes them as `HS CAN (ISO 15765, 500K/29B)` and
  `HS CAN (ISO 15765, 250K/29B)`.
- *Transmit identifier.* `ATSH 18DA10F1`: on a 29-bit protocol `ATSH` takes all four bytes
  at once (the manual's example is `ATSH 18 DB 33 F1`). The driver always sends all four,
  so the priority bits never depend on an earlier `ATCP`. The adapter also accepts a
  three digit header on a 29-bit preset and an eight digit one on an 11-bit preset. What
  it would transmit then is not known, and the driver never sends either.
- *Filters.* `STFFCA pattern, mask` with eight digits each: "for 29-bit CAN, the first
  four bytes are CAN ID" (`STFPA`, whose syntax `STFFCA` shares). One control unit is
  `STFFCA 18DAF110, 1FFFFFFF`. The functional target is `STFFCA 18DAF100, 1FFFFF00`, the
  same filter the manual lists as the automatic one for the default 29-bit header.
- *Flow control.* The manual says a 29-bit identifier contains the address of the
  transmitter, so by default the adapter answers a first frame on the received identifier
  with its last two bytes swapped (sections 12.0 and 13.2): `18DA10F1` for a first frame
  from `18DAF110`. The functional target relies on that default, after clearing the pairs
  with `STCFCPC`. For one control unit the driver also adds the pair explicitly,
  `STCFCPA 18DA10F1, 18DAF110` (the manual's own example). Section 13.0 says that once a
  pair is added only the added pairs are used, while section 12.0 reads as if a 29-bit
  first frame is always answered on the swapped identifier. The pair the driver adds is
  the swapped identifier, so both readings put the flow control frame on the request
  identifier.
- *Received frames.* With headers on, spaces off and the length digit on, the driver
  expects each frame as the identifier in eight hex digits, the length digit and the data
  bytes, for example `18DAF1108064100BE3FA81355`. The manual shows 29-bit identifiers as
  four bytes wherever it writes one, but has no example of a received 29-bit ISO 15765
  line, so this format is the least certain point.
- *Line parsing.* The selected protocol decides how a line is cut: three identifier digits
  on an 11-bit protocol, eight on a 29-bit one. The length of the line is never used to
  guess. With the length digit and whole data bytes an 11-bit line has an even number of
  digits and a 29-bit line an odd number, so a line of the other kind is an error.
- *Frames of the other length.* The manual says every CAN preset receives both 11-bit and
  29-bit frames, and that a filter is a pattern of bytes compared with the start of the
  frame (four identifier bytes for 29-bit, two for 11-bit). Read that way, the two byte
  filters the driver sets for 11-bit targets also let through a 29-bit frame whose first
  two identifier bytes fit, such as `07E8xxxx`. The simulated adapter models this and
  prints such a frame with eight identifier digits, which the driver reports as an error.
  Whether a real adapter behaves this way, and whether it would answer such a first frame
  with a flow control frame, is not known.

**Answers are checked against the target.** A frame from an identifier outside the target
is an error, not an extra answer.

**An empty line repeats the previous command.** The adapter does this by design, so the
channel refuses any command without a letter or digit in it, and any command containing a
control character. It also refuses a command with a `|` in it: the separator of a batch
is the channel's to write.

**Line tails and the terminator.** A restarting adapter can start reading in the middle
of a line and runs what is left as a line of its own (measured: 1 partial read in 134
trials around the end of the time the adapter is deaf after `ATZ`; it echoed the last 37
of 62 characters and answered `?`). On its defaults it sends any line of two or more
hex digits as a request on the functional address. Without a countermeasure, `ATSH 704`
ends in `04`, `STFFCA 7E8, 7FF` in `7FF`, and a read of identifier 1101, `221101`, in
`1101`.

*The rule.* Once initialisation has turned batched commands on, every line the driver
writes is one command, a `|`, and the command `ATSS`. Lines are written in one place in
the channel, which adds that ending and refuses to write a line that does not have it
(`Channel::write_line`, `check_shape`). Before batched commands are on, the same place
writes `ATI`, `ATWS` and `STBC 1` and refuses anything else. What follows for a line
with the ending, as a restarted adapter reads it:

- No end of the line is hex digits, with or without the spaces the adapter ignores:
  every end finishes in `S`.
- An end that includes the `|`, the whole line among them, is refused: with batched
  commands off the adapter answers `?` to a line with a `|` in it and runs none of it.
- The ends that are left are `ATSS`, `TSS`, `SS`, `S` and the carriage return alone.
  The last four are answered `?`. `ATSS` is a command.

*What `ATSS` does.* The manual: "Set standard protocol search sequence. This command is
implemented as a no-op, since OBDLink already uses the standard search order, specified
in SAE J1978. It returns 'OK' for backwards compatibility but has no effect on the device
behavior." On an ELM327 it selects the order in which protocols are tried by an automatic
search, which the driver never starts: it always selects a preset. The driver refuses
devices that are not STN adapters.

*Requests.* A line of hex digits cannot be given an ending: anything added is a digit
or makes the line invalid. So every request, of one frame or of several, is
`STPX h:<identifier>, d:<bytes>` with the terminator, and a line of hex digits is never
written. What the manual says changes for a request of one frame, compared with the
same bytes as a line of hex digits:

- The transmit identifier is the one given with `h:` ("If omitted, the value set by ATSH
  is used"). The driver always gives it.
- The response timeout is the one set with `STPTO`, unless `t:` is given, which for a
  request and for a write it never is ("ATAT setting is still obeyed"). The number of
  responses waited for is the same as for a line of hex digits: `r:` is never given.
- The command "will turn on segmentation but will revert segmentation back to its
  previous state". For up to seven bytes that is one frame. The manual does not say
  that this single frame gets its length byte, as a line of hex digits does with
  `ATCAF1`. The driver takes it that it does, and the simulated adapter does it that
  way, so the tests agree with the driver and prove nothing about the adapter. The real
  adapter accepted `STPX h:7E0, d:22F190` and answered `CAN ERROR` with no bus, as it
  answers `22F190`, which shows nothing about the frame either. The driver does not
  rest on it: see "The framing proof".
- Filters and the flow control for answers are those of the target setup, which do not
  depend on how the request was written.
- The manual's remark that `STPX` "will open the protocol but will not close it when it
  finishes" is what any request does.

What a request sent this way looks like on a bus has not been seen (#91, #99), and
every request the driver sends depends on it. If the adapter put the data of a short
`STPX` on the bus without a length byte, the first byte of the request would be read as
that length byte. `STPX h:7DF, d:0104` would be the frame `01 04 ..`: to a control unit
a single frame of one byte, service 04, which clears the stored trouble codes, sent on
the functional address to every control unit. In the same way any OBD request with a
service from 01 to 07 would become a message made of the bytes after the service. The
reply would be whole and correctly formed, so the driver could not tell from it. The
driver therefore sends no such request until an answer has shown that the byte is
there: "The framing proof", the next note.

*The reply.* The adapter answers the commands of a line in turn. Each answer ends with
an empty line, and a `|` stands before every answer but the first:
`12.6V\r\r|OK\r\r>`, as recorded. The channel accepts a reply to a line in two forms
only:

- One answer, a `|` at the start of a line, and the single line `OK`. The caller gets
  the lines of the answer. This `OK` is the answer of `ATSS`, and only an adapter with
  batched commands on prints it: one that has not restarted since initialisation. So it
  is proof, for every line, that the line was run by the adapter the driver set up.
- One answer in which a line is one of the adapter's error messages, other than
  `NO DATA`, and no `|`. The manual: "If any command in the batch produces an error
  message, other than NO DATA, batch execution will terminate immediately." The real
  adapter stopped after `?` and went on after `CAN ERROR`. Both forms give the caller
  the same lines, which every caller turns into an error.

Anything else is `Error::UnexpectedReply` and is followed by a resynchronisation before
the next command: an answer with no `OK` after it and no error message in it, something
other than `OK` in the second place, more answers than the line has commands, and a
`|` that does not stand at the start of a line (so a `|` inside data is never taken for
a separator). A reply that starts with an echo is a restart: see "Adapter restarts".

The prompt is recognised at the start of a line only. The PowerSave summary has a `>`
in the middle of a line (`VL WAKE:    OFF, >13.20V FOR 1 s`).

*The lines without the ending.* Before batched commands are on there is nothing a line
can be ended with, since a restarted adapter and one that has just been reset are in
the same state. Three lines and a space are written then. `ATWS` and `STBC 1` are
written once in an initialisation. The space is written once, and after it `ATI` up
to three times until the adapter has identified itself. Both are written again each
time the channel resynchronises before `STBC 1`:

| Written | Its ends | What a restarted adapter does with each |
| ------- | -------- | --------------------------------------- |
| a space | none | It is ignored at the start of a line. |
| `ATI` | `ATI`, `TI`, `I`, the carriage return | Identifies itself. `?` for the others. |
| `ATWS` | `ATWS`, `TWS`, `WS`, `S`, the carriage return | Resets once more. `?` for the others. |
| `STBC 1` | `STBC 1`, `TBC 1`, `BC 1`, `C 1`, `1`, the carriage return | Turns batched commands on. `?` for `TBC 1`. **Sends `BC`** (an odd number of digits: the last one is a count of responses). **Sends `C1`**. `?` for `1` and for the carriage return. |

`STBC 1` is sent directly after the prompt that follows the reset, ahead of every
setting, so that the settings with an end that is hex digits (`ATE0` ends in `E0`,
`ATD1` in `D1`, `ATCAF1` in `F1`) are all written with the ending. The two ends in bold are the whole of what a
restarted adapter can be made to transmit by a line the driver writes, as long as the
line reaches it without a gap. With a protocol stored each is one frame on that bus.
With none stored each starts a protocol search, which transmits on more than one bus
and speed. Of the ends in the table, the real adapter was given `S`, `SS`, `TSS`, the
carriage return alone, a single digit and an odd number of digits. `TI`, `I`, `TWS`,
`WS` and `TBC 1` are taken to be refused as those were. How soon after the reset
`STBC 1` is written, and what that means for a caller that reinitialises repeatedly, is
under "A restarted adapter" in "What it will and will not send".

A resynchronisation in the middle of a session is written with the ending like any
other line (a space, then `ATI|ATSS`), and its answer counts only with the `OK`. That
line has not been written to the real adapter: no recording has a resynchronisation
with batched commands on in it (see Status). A new
initialisation starts from an adapter whose state is unknown: batched commands may be
on from an earlier session, or off. `ATI` and `ATWS` are answered the same either way
and have no end that is hex digits, so they are written without it.

The tests: a model of a restarted adapter, written from the measurements and sharing
nothing with the simulated one, is applied to every end of every line of a tour through
everything the public interface can make the driver write, and of every random session
(`src/api_guarantees.rs`). On the simulated adapter, a restart is placed at every byte
of every line of a session, on 11-bit and 29-bit protocols, with the adapter on a bus
where anything taken for a request would be sent and answered, and nothing is
transmitted; the same for an initialisation, where exactly the two frames above are;
and the same for the first initialisation of an adapter with no protocol stored, where
exactly those two ends start a search (`src/driver_tests.rs`). The cases of characters
lost from the middle of a line are pinned by tests named `known_limitation_...` there.

Still open: the frame of a request as it is on a bus, which the framing proof infers
from an answer and no second node has shown (#99), what else is left to confirm on
the real adapter and on a bus (#99), characters
lost from the middle of a line (#100), a stored serial rate that would make a fully
reset adapter unable to hear the driver (#96), a stored protocol that keeps a restarted
adapter off the vehicle's buses (#97), and what the adapter does on a real supply dip
(#98).
An exchange or a quiet time between the reset and `STBC 1` is proposed in #105.

**The framing proof.** The driver holds, for the adapter as it was last initialised and
the protocol that was last selected, whether an answer has shown that the adapter puts
the ISO 15765-2 protocol control bytes in front of a request. It holds that twice: for
requests of one frame, which need a length byte, and for longer ones, which the adapter
segments. Until it is shown, `can_request` sends only a request that would do nothing
without those bytes, and refuses every other with `Error::FramingUnproven`, after the
other refusals and before anything is written. The line written for a request that is
sent is the same with or without the proof.

*What the manual says.* For a line of hex digits with CAN formatting on (`ATCAF1`,
which initialisation sets): "Automatically generate Protocol Control Information (PCI)
byte for requests". For a segmented message (`STCSEGT`, which `STPX` turns on for its
message): "Legislated CAN: Messages are split into frames and multi-frame PCI bytes
inserted". It does not say that `STPX` generates the byte for a message of up to seven
bytes. What an adapter does that generates none is in the manual too: with formatting
off it "will not automatically generate the PCI byte for requests" and "still adds
padding bytes to requests", and on raw CAN messages are "split into frames and sent
without PCI bytes".

*A request of one frame without its length byte.* The request goes out as its own
bytes, alone or filled up to eight bytes, and a control unit reads the first byte as
the protocol control byte (ISO 15765-2, normal addressing, frames of up to eight
bytes):

| First byte | Read as | What the unit does |
| ---------- | ------- | ------------------ |
| `01` to `07` | A single frame of that many bytes | Takes the bytes after it as a message. `01 04` is service 04, `02 10 03` is service 10 with sub-function 03, `03` padded with `AA` is service `AA` |
| `00`, `08` to `0F` | A single frame with a length the standard has a receiver ignore | Nothing |
| `10` to `1F` | A first frame, if the frame is eight bytes long. For the services on the list (12 to 1A) it announces at least 512 bytes | A unit addressed by its own identifier sends a flow control frame and waits for frames that never come. If the adapter prints that frame, the driver's result is `Error::Reassembly` |
| `20` to `2F` | A consecutive frame | Nothing, with no message in progress |
| `30` to `3F` | A flow control frame | Nothing, with no message being sent |
| `40` to `FF` | A reserved frame type | Nothing |

So a request of one frame is sent unproven when the high nibble of its first byte is
not 0, or the low nibble is 0 or more than 7. Of the read-only services that is 09,
0A, 12, 13, 17, 18, 19, 1A, 21 and 22. One more request is sent unproven: exactly
`01 00`. Without its length byte it is a single frame of one byte carrying service 00,
with or without padding, since the length it states is one. No diagnostic protocol
this project knows defines service 00 (ISO 14229-1 and SAE J1979 reserve it). The
requests that are refused are those of services 01 (other than `01 00`), 02, 03, 05,
06 and 07, whatever follows the service: a service alone is refused too, because the
padding would stand where the message is read from.

*A longer request without its control bytes.* Cut into frames with nothing put in
front, a frame can start with any byte of the request. Where an adapter would cut is
not known for this case, so the rule looks at every byte: a long request is sent
unproven when none of its bytes is `01` to `07` (a single frame) or `10` (the one first
frame short enough for the frames after it to complete). `22 F190 F18C F187 F189` is
such a request. `22 F100 F101 F102 F103` is not: cut every eight bytes, its second
frame starts with the `03` of the last identifier, a single frame of three bytes.

*What proves it.* An answer, among the messages `can_request` returns, that a control
unit can only have given to the request as it was meant:

- a positive response: the request's service plus 0x40 as the first byte, and, if the
  request has a second byte, that byte as the second;
- a negative response of exactly three bytes, `7F`, the request's service, a code.
  "Response pending" is one.

Why these and nothing else. Without the control bytes a request that is sent unproven
reaches no unit as a message, or (`01 00`) reaches it as service 00, to which a unit
answers nothing or `7F 00` and a code. Neither gives a response to the request's own
service. A negative response counts only if the service it names is the request's:
`7F 00 11` to `01 00` is exactly what an adapter without the length byte would draw. The
second byte of a positive response is compared because a message is not proven to
answer the request it is returned with (below): an answer to another request of the
same service that arrives late does not carry this request's first parameter, unless
it is the same. Every service on the list that takes a parameter repeats the first one
in its positive response, except KWP2000 13, 17 and 18, which answer with a count
there. A positive response to one of those proves nothing, and nothing is lost but the
proof.

A proof for requests of one frame is not one for longer requests, and the reverse: the
adapter makes the frames in two ways. `01 00` to the functional address is the request
that proves the first on a vehicle with legislated OBD (`docs/first-vehicle.md`, step
2). On a bus with no unit that answers service 01, any request that is sent unproven
and answered does: `22 F190` answered with the record or with `7F 22` and a code.

*What loses it.* `Adapter::reinitialise`, and so a restart of the adapter, after which
nothing is sent until the adapter has been initialised again. `Adapter::set_protocol`,
also for the protocol that was selected. `Adapter::listen` and `Adapter::raw_session`
once they have passed their own refusals, since both change the preset and change it
back. Nothing else: not a failed request, a resynchronisation, a timing setting or
closing the protocol.

*29-bit identifiers* change nothing: the control bytes are the same, and the proof is
held for the protocol, not for a target.

*What it does not show.* The proof is an inference from an answer. It does not show
the padding, the data length code or that one frame went out and no other. What it
assumes:

- That the adapter treats every request of one frame alike.
- That control units follow ISO 15765-2 for the frames they must ignore.
- That the units which hear the request use normal addressing. A unit with extended
  addressing on the identifier a request goes to reads the first byte of every frame
  as an address and the second as the protocol control byte: to a unit at address `22`
  the unframed request `22 03 14 FF 00` is a single frame of three bytes, `14 FF 00`.
  Such a unit reads a framed request in its own way as well, and the driver has no
  targets with extended addressing (#9).
- That every answer on the bus was caused by this adapter. A second tester that sends
  `01 00` at the same moment causes an answer that counts as proof.
  `docs/first-vehicle.md`, step 0, rules other testers out by instruction only.
- It covers an adapter that leaves the bytes out, not one that puts others in.

It has run against the simulated adapter only. #126 keeps these, and `docs/first-vehicle.md`, step 6, says what needs a second
node on the bus.

*The layers above.* `obdkit-diag` sends what it is asked to and passes the refusal on
as `Error::Driver`. Its discovery sends only `01 00`, service 09 and service 22 in one
frame, none of which needs the proof. The `obdkit` tool makes the proving read itself
and says so (`docs/cli.md`, "The proving read").

*The tests.* `src/request.rs` walks every first byte against a reading of a frame
written from the standard. `src/framing_proof_tests.rs` runs the driver against the
simulated adapter: every refusal with nothing written, every first and second byte on
a bus where nothing answers, each kind of answer that proves and each that does not,
both proofs apart, 29-bit identifiers, each way of losing the proof and what keeps it,
and an adapter that generates no control bytes, with and without padding, given every
kind of request three times over: the only message any control unit takes from its
frames is service 00, and the proof is never gained. `src/api_guarantees.rs` checks in
every random session, against a model of its own, that no request that needs the proof
is written unless an answer since the last reset and the last preset gave it.
`tests/public_api.rs` has the rule written out a third time.

**Listening on a raw preset.** `Adapter::listen` puts the adapter in its monitoring mode
on an ISO 11898 preset, where frames are printed as they are on the bus and nothing is
treated as ISO 15765, and returns the frames whose identifiers the caller asked for. It
is the receive half of raw CAN (#12). The transmit half is the note after this one,
"Raw sessions". The command for it is `obdkit listen` (`docs/cli.md`, "Listening").

*The presets.* The manual's `STP` table has four ISO 11898 presets, and `RawProtocol`
is those four. The real adapter accepted each and names them as follows:

| `RawProtocol` | Preset | The adapter's name for it |
| ------------- | ------ | ------------------------- |
| `HsCan500Kbps11Bit` | `STP 31` | `HS CAN (ISO 11898, 500K/11B)` |
| `HsCan500Kbps29Bit` | `STP 32` | `HS CAN (ISO 11898, 500K/29B)` |
| `MsCan125Kbps11Bit` | `STP 51` | `MS CAN (ISO 11898, 125K/11B)` |
| `MsCan125Kbps29Bit` | `STP 52` | `MS CAN (ISO 11898, 125K/29B)` |

The manual says every CAN preset receives frames of both identifier lengths, and that
the length a preset names is the one it transmits with. For listening the length is the
one the filters of the call have, and the only one a returned frame can have.

*Entering.* Each of these is one line with the terminator, answered `OK`:

| Line | What it is for |
| ---- | -------------- |
| `STPC` | Closes the protocol. An earlier request opens the bus, which makes the adapter a node that acknowledges frames. |
| `STP 32` (or 31, 51, 52) | Selects the raw preset. Selecting does not open the bus. |
| `STCMM 0` | Monitoring mode "receive only, no CAN ACKs". It is the default, and the default is a programmable parameter, so it is set. |
| `ATCM 00000000` (`ATCM 000` for 11-bit identifiers) | CAN hardware filter mask: no bit is compared. |
| `ATCF 00000000` (`ATCF 000`) | CAN hardware filter pattern. With the mask, the hardware filter passes every frame, and the pass filters select. The manual does not say what the hardware filter of an ISO 11898 preset is by default. |
| `STFAC` | Clears every filter. |
| `STFPA 01200021, 1FFFFFFF`, one line for each filter | Adds a pass filter: pattern and mask, eight digits each for 29-bit identifiers and three for 11-bit ones. |
| `STM 2000` | Monitors "using current filters", for at most that many frames. |

- `STM`, not `STMA`: the manual says that `STMA` treats CAN frames as ISO 15765 and
  replaces the filters while it runs, and that `STM` uses the filters as they are.
- `STM` always has a count (1 to 32767, the range the manual gives), so the adapter
  leaves monitoring by itself in the end even if the host never stops it.
- `STPO` is not sent. The real adapter starts monitoring on a closed protocol.
- The mask and the pattern come after the preset: the manual says that `STP`
  overwrites a hardware filter the user set.
- If the adapter had to be resynchronised between the first of these lines and the
  monitoring line, or is not idle when that line is about to be written, the adapter is
  not told to monitor and the call fails.
- Without a protocol selected (`set_protocol`) the call is refused with
  `Error::RequestRefused` and none of these lines is written.

*Stopping.* The call ends in one of four ways:

1. The adapter has counted the frames asked for. It leaves monitoring by itself and
   nothing is written.
2. The time is up first, counted from the moment the monitoring line was written. The
   host writes exactly one space and waits at most two seconds for the prompt.
3. The caller of `Adapter::listen_with` asks to stop (below). The time is then up at
   that moment, and the host stops the adapter as in 2.
4. A fault message, a line that fails the checks of the host, or a restart (below).

Why a space, and never a carriage return:

- Measured on the real adapter: a space stops monitoring, and does nothing at an idle
  prompt, where the adapter is if it reached its count at the moment the host gave up.
  A carriage return stops monitoring too and is discarded. A line feed does not stop
  monitoring.
- From the manual, not measured for this case: an empty line at an idle prompt
  replays the last line (section 16.2.1, "Sending an empty message with a carriage
  return will replay the last set of batched commands"), which here is the monitoring
  line. The driver relies on never writing one, not on what it would do.

The space is written only after a read that returned nothing. If bytes were still
arriving when the time was up, one more read of a millisecond comes first, so that a
restart banner or a prompt that is arriving at that moment is seen before anything is
written: an adapter that has restarted is not written to, and one that is back at its
prompt is not stopped. On a bus that never falls silent the space follows that one
read. A banner that starts to arrive after the last read, while the space is being
written, is still followed by the space. A restarted adapter ignores a space at the
start of a line.

The time is at least 100 ms. The adapter takes about 15 ms to turn a line around, and
a space that reached it before it had started to monitor could be lost, leaving it
monitoring with the host waiting for a prompt. On the real adapter that did not
happen: a space written 0.2, 1, 2, 5, 10 and 20 ms after `STM|ATSS`, six times each,
stopped it every time (`STOPPED`, `|OK`, the prompt). If a space is lost all the same,
the call ends in `Error::Timeout` after two seconds, and the resynchronisation ahead of
the first line of leaving stops the adapter.

*What the adapter prints, and what counts.* A stopped adapter prints `STOPPED` and goes
on with its line. That is measured, on firmware 5.13.1 only. The manual says otherwise
for a batch in general: monitoring in the middle of a batch "may cause the remainder of
the batch to be aborted", among other things "because the command is manually
interrupted (STOPPED)" (section 16.1). An adapter whose firmware drops the rest of the
line prints `STOPPED` and the prompt with no `OK`, and on it every listen that the host
has to stop fails with `Error::UnexpectedReply`: no capture is returned, the driver
resynchronises, and the adapter is left as it was. A listen that ends at its count is
not affected. On firmware 5.13.1 the reply to the monitoring line ends with the `OK` of
the terminator in both cases: `STOPPED\r\r|OK\r\r>` when stopped (recorded), and the frame
lines, an empty line and `|OK` when the count is reached (the manual's form for a
request in a batch, not seen). That `OK` is required. `STOPPED` without it is
`Error::UnexpectedReply`, not a capture. So is the `OK` without `STOPPED` when the host
stopped the adapter before the count, `STOPPED` when the host stopped nothing, an
adapter that ends by itself before the count, and more frames than the count.

*Frame lines.* A frame is one line: the identifier (three hex digits or eight), one
digit with the data length code, and that many data bytes, with nothing between them,
as under "Frame lines carry their own length", except that a raw frame can have no
data, so the digit is 0 to 8. `0120002180011223344556677` is identifier `01200021`,
length 8 and eight data bytes. Every line is read with the identifier length of the
call. The adapter compares a filter with the first bytes of a frame, so it can let
through a frame of the other identifier length whose bytes fit (an eight digit filter
for `01200021` matches the 11-bit identifier `120` when its data starts `00 21`). The
host checks every frame again: a frame with an identifier of the other length, and a
frame that no filter of the call accepts, are `Error::UnexpectedReply` for the whole
call. Nothing is passed over. On a bus with identifiers of both lengths this makes a
filter with an all-zero mask unusable, if the adapter behaves as the manual reads
(#113). A line that is not a whole frame is `Error::Reassembly`.
None of this has been seen from an adapter: see Status.

*Times.* The adapter prints no time. Each frame carries the time at which the host had
read its line, counted from the moment the monitoring line was written. That is later
than the frame by the serial and USB delays, and frames read in one burst get the same
time.

*Limits.* One to eight filters in a call (the real adapter took sixteen), each a
pattern and a mask over the identifier only. `IdFilter::everything` has an all-zero
mask and passes every identifier of its length. 1 to 32767 frames, and 100 ms to 10
minutes. There is no call that listens without both limits.

*Overflow.* At 115200 baud the serial line carries 11520 characters a second, which is
about 440 29-bit frames of eight bytes or 550 11-bit ones (computed, not measured). A
busy bus carries more, so a wide filter overflows the adapter's buffer. `BUFFER FULL`
anywhere in the output is `Error::Fault` with `Fault::BufferFull`, and no frames are
returned: a capture with a hole in an unknown place is not evidence of what was on the
bus. `<RX ERROR` is `Fault::RxError`, the sign of a bus at another bit rate, and
`OUT OF MEMORY` in answer to a filter is `Fault::OutOfMemory`. After a fault message
the host does not go on listening for the rest of the time: if the adapter has not
ended by itself 200 ms later, it is stopped. `Adapter::listen_with` hands over the
frames printed before a fault message and none after it, and its result says that they
are not confirmed (`WhyUnconfirmed::BufferFull`, `WhyUnconfirmed::AdapterFault`):
`docs/raw-can.md`, decision R1.

*Leaving.* After the monitoring line has ended, however it ended, unless the adapter
restarted:

| Line | What it is for |
| ---- | -------------- |
| `STFAC` | Clears the pass filters. |
| `ATCRA` | Gives the CAN hardware filter back to the protocol. |
| `STPC` | Closes the protocol. |
| `STP nn` | Selects the ISO 15765 protocol that was selected before the call, which also makes it the stored preset again. |

- The frames are returned only after every one of these lines has been answered `OK`
  with the `OK` of the terminator after it, and without a resynchronisation between
  them. That is the proof that the adapter did not restart while it monitored.
  `Adapter::listen_with` has handed them over before; its result is where this proof
  is given or withheld.
- The target setup of the read path is forgotten, so the next `can_request` sets its
  target up afresh, filters included, and behaves as it does on an adapter that has
  never listened.
- By the manual, `STP` alone puts the hardware filter back ("Using STP will overwrite
  the value previously set by ATCF", and the same for `ATCM`), so `ATCRA` ahead of it
  is a second line to the same end. The simulated adapter follows the manual in this,
  and a request after a listen reads as before there even if `ATCRA` did nothing.
  What a real adapter sets the hardware filter to has not been seen on a bus (#111).
- If a line of leaving is not confirmed, the driver does not know which preset and
  filters the adapter has. It then refuses every call with `Error::AdapterReset`,
  writing nothing, until `Adapter::reinitialise` has succeeded, after which the
  protocol has to be selected again. So no request can go out on a raw preset or on
  filters left over from listening. The error of the call itself is the first thing
  that went wrong, or `Error::AdapterReset` if the adapter turned out to have
  restarted.

*The stored preset.* `STP` stores its preset in the adapter, and an adapter that
restarts comes back on its stored preset. A listen needs a protocol selected, and
leaving selects it again, so the stored preset after a listen is the one from before.
What is left:

- For the duration of a listen, up to ten minutes, the stored preset is the raw one.
  An adapter that restarts in that time comes back on it. The driver then refuses
  everything until it is initialised again, and what the two ends of `STBC 1` that are
  hex digits would put on the bus during that initialisation is one frame on the raw
  preset (#97). The raw preset stays stored until a protocol is selected.
- The same holds after a listen whose leaving was not confirmed, and after a program
  that died while the adapter listened.

*Frames as they arrive.* `Adapter::listen` keeps the frames until the end and returns
them only with the proof. `Adapter::listen_with` writes the same lines and hands each
frame to a `Receiver` as soon as its line has been read and has passed the checks of
the host, in the order the adapter printed them. That way a caller can keep a capture
as it is heard, and loses nothing it was handed if it, the adapter or the cable fails
before the end.

- *A frame handed over is provisional.* The proof that the adapter did not restart
  comes at the end: the reply to the monitoring line ends as it must, and every line
  of leaving is confirmed. A restart can only be seen after the fact: from its banner,
  an echo, or a line of leaving answered as only a restarted adapter answers, and a
  restarting adapter can print a line that reads as a frame before its banner. So the
  result is `Ok(Ended)` when every frame the adapter printed was handed over and all
  of the proof was seen, and otherwise `Err(Unconfirmed)`, with why
  (`WhyUnconfirmed`) and the error `Adapter::listen` returns in that case. The frames
  handed over before are the caller's, marked by that result as not confirmed.
- *Why not confirmed.* `Restart` (at any point, leaving included), `BufferFull` and
  `AdapterFault` (frames before the message are handed over, none after it),
  `MalformedLine` and `NotAsked` (a line that is not a whole frame; a frame no filter
  accepts, of the other identifier length, or one more than the frame limit: the line
  is not handed over, nor anything after it, and the adapter is stopped at once, since
  the call has failed), `EndNotConfirmed` (no `STOPPED` or no `OK` where they must be,
  no prompt, a serial link that failed, as when the cable is pulled, or a line of
  leaving not confirmed), and `NotStarted` (refused, or failed before the monitoring
  line: nothing was handed over).
- *Ending early.* The receiver answers each frame with a `Flow`, and is also asked
  after every read of the adapter (`Receiver::pause`, at least every 50 ms), so that
  a caller can end a listen on a quiet bus. `Flow::Stop` brings the time limit forward
  to that moment, and everything else is as at the time limit: the space is written
  under the same rule (after a read that returned nothing, or one short read more),
  frames printed before `STOPPED` are still handed over, and leaving is the same. A
  confirmed listen that ended so is `Ended::Caller`. If the count is reached as the
  stop is asked for, the adapter has ended by itself and it is `Ended::FrameLimit`.
  Nothing is written that a listen to its limits does not write.
- The receiver runs while the adapter monitors. One that takes long holds up the
  reading of the serial line, and on a busy bus that ends in `BUFFER FULL`.

*A program that dies while the adapter monitors* leaves it monitoring until it has
counted its frames, with the raw preset stored. The next `Adapter::open` finds it so
and stops it with the space of its first resynchronisation, on a quiet bus and on a
busy one, and the reset of the initialisation puts the filters back. A request is
refused until a protocol has been selected. This has run against the simulated
adapter only.

*The tests.* `src/listen_tests.rs` runs the driver against the simulated adapter: every
way of ending, every refusal and fault, a restart between any two lines, while the
adapter monitors and as it is stopped, and after each of them a request that has to
behave as on an adapter that never listened. For `listen_with` it has frames handed
over in order as they arrive, an early stop by the caller on a busy and on a quiet
bus, a restart mid-listen and between any two lines of a listen the caller ends, a
cable pulled mid-listen (the simulated adapter's serial link fails from a set moment),
`BUFFER FULL`, a fault message, every line that fails the checks, an end that is not
confirmed and a listen that never monitored, each with the frames kept and the reason. The session of the restart sweep
(`src/driver_tests.rs`) listens too, so a restart is placed at every byte of every line
of listening, and the tour and the random sessions of `src/api_guarantees.rs` check
every end of every one of those lines against the model of a restarted adapter. Half
the listens of the random sessions hand their frames over and are ended by the caller
at a random frame or pause. The
simulated adapter's side of monitoring has tests of its own in `src/sim.rs`, written
from the manual and the measurements.

**Raw sessions.** `Adapter::raw_session` is the transmit half of raw CAN (#11): frames
as they are on the bus, for control units that do not speak ISO 15765-2.
`docs/raw-can.md` has the reasons and the decisions. This note says what is built.
**On a vehicle a raw session is step 5 of `docs/first-vehicle.md`**, after the steps
before it: see Status.

*The sanction.* Nothing is sent unless the caller has sanctioned it for this session. A
`RawSanction` names:

- the raw preset (`RawProtocol`), which fixes the transceiver, the bit rate and the
  identifier length. There is no default, and the driver never searches for a protocol;
- what may be transmitted, by identifier: `reads(id, framing, units)` allows reads of a
  `Framing` on the identifier that framing sends on. Each of `units` is a `UnitReads`:
  a unit address and what may be read from that unit, which is nothing until it is
  named (`identifiers(range)`, `block(n)`, `trouble_codes()`). It is refused if the
  framing is not defined on the preset, if the identifier is not the framing's, with
  no unit, with a unit named twice or with nothing to read, with a block or an
  identifier the framing does not read, and for an identifier the sanction already
  covers;
- where answers come from: `answers_from(filter)`, one to eight `IdFilter`s for
  identifiers as long as the preset's.

It has no default, cannot be copied or read from a file, and is used up by the session.
A sanction that allows nothing to be transmitted, or expects no answers, starts no
session. A sanction for an identifier alone does not exist.

*Framings.* A `Framing` is what the driver knows of one manufacturer's protocol
(`src/framing.rs`). It admits a frame only if the frame has the framing's length, its
length marker agrees with the bytes after it and the rest is padding, the service with
its parameters is on the framing's read list, the unit address is one the sanction
names, and the sanction names that identifier, that block or the trouble codes for
that unit. The read list is an outer limit and admits nothing by itself. The first one
is `Framing::VolvoP1`, from public descriptions (`docs/raw-can.md`,
section 5), on presets 32 and 52:

- a request is eight bytes on `000FFFFE`: byte 0 is `C8` plus the number of bytes that
  count after it, byte 1 the unit address, byte 2 the service, then its parameters, then
  `00` up to eight bytes. `Framing::read_request(unit, read)` builds that frame for a
  block, an identifier or the trouble code list (`FramingRead`), and
  `Framing::positive_answer_start` gives what the first frame of an answer carries
  after its first byte. Both only make bytes: a frame is sent by
  `RawSession::exchange` alone, which admits it or not as before, and a test holds
  every frame that can be built against that check;
- the reads: `A6` with an identifier of two bytes and then `01` (data by identifier),
  `AE 1B` (the list of a unit's active trouble codes), and `B9` with one of the blocks
  `F0`, `F5`, `FB` and `FC` (identification, software part number, identity,
  configuration);
- everything else is refused: every other service, every other block, every other
  sub-function of `AE`, and a listed service with other parameters. #119 has the reads
  that were left off, and `docs/raw-can.md`, section 5, which source says what;
- what the list does not know: what an identifier of `A6` holds, and what a block
  number holds on a unit other than the ones the cited source describes. Whether a
  read by identifier can reach data that must not be read, an immobiliser code among
  it (`docs/write-gate.md`, "Never"), is open (#119). That is why the sanction names
  identifiers and blocks unit by unit, and why the first read on a vehicle is one
  block of one unit that the public description gives for it;
- an identifier of `A6` whose first byte is `A0` to `BF` is refused whoever names it.
  Characters lost from the middle of a line are outside what a line's shape prevents
  (#100): a transmit line that loses the two digits `A6` is a frame of seven bytes in
  which the first byte of the identifier stands where the service was. `A0` to `BF` is
  where the public descriptions put this framing's services, so that byte is never
  one of them, and the identifiers a sanction names bound what it can be. Other losses
  (the marker, the unit address, digits of the identifier) are not covered by this.

*Entering.* Refused before anything is written unless a `Protocol` is selected, the
time limit is more than nothing and at most ten minutes, and the adapter confirmed the
last setting of its adaptive timing (leaving puts it back). Then, each one line with the
terminator, answered `OK`:

| # | Line | What it is for |
| - | ---- | -------------- |
| 1 | `STPC` | Closes the protocol. |
| 2 | `STP 32` (or 31, 51, 52) | Selects the raw preset. |
| 3 | `STCMM 0` | Monitoring mode: receive only, no acknowledgements. |
| 4 | `ATCM 00000000` (`ATCM 000`) | CAN hardware filter mask: no bit is compared. |
| 5 | `ATCF 00000000` (`ATCF 000`) | CAN hardware filter pattern. |
| 6 | `STFAC` | Clears every filter. |
| 7 | `STFPA 00000000, 00000000` (`STFPA 000, 000`) | A pass filter that passes every frame. |
| 8 | `STM 3` | The bit rate check: monitors for at most three frames. |
| 9 | `STPC` | Closes the protocol again. |
| 10 | `STFAC` | Clears the filter of row 7. |
| 11 | `STFPA 01200021, 1FFFFFFF`, one line for each answer filter | The pass filters for answers. |
| 12 | `ATSH 000FFFFE` | The transmit identifier, as in a target setup: so that a transmit line which lost its beginning goes to the same identifier. Written again when a frame goes to another sanctioned identifier. |
| 13 | `ATAT0` | Adaptive timing off, so that the response window is the fixed one of each transmit line. |

*The bit rate check.* Transmitting at a bit rate the bus does not use disturbs every
unit on it, so the bus has to be heard first. Row 8 is the monitoring of `listen` with
its own reading of the result: the adapter is given half a second, and the host stops
it with one space after that. Any whole frame line counts, with an identifier of either
length (which one is read from the number of digits on the line), and the frames are
not returned. No frame is `Error::RequestRefused`, and that is what a bus at another
bit rate is expected to give: in mode 0 the manual has the adapter print nothing for a
frame with an error (it prints those in mode 2 only). A fault message, `<RX ERROR`
among them if the adapter prints it after all, is that fault. A line that is not
a whole frame is `Error::Reassembly`, and an end the monitoring cannot have had is
`Error::UnexpectedReply`. The override for a bus known to be silent exists only with
the cargo feature `bench`.

*A failed entry.* If any row fails, `raw_session` undoes the setup itself before it
returns: `ATAT1` (or `ATAT0`, as it was before) if row 13 was reached, then `STFAC`,
`ATCRA`, `STPC` and `STP nn` for the protocol that was selected. The error is the first
thing that went wrong. If one of those lines is not confirmed, the driver refuses every
call with `Error::AdapterReset`, writing nothing, until `Adapter::reinitialise`.
Something arriving unasked during the setup ends the entry the same way.

*Sending.* `RawSession::exchange(id, data)` checks the frame against the sanction and
writes nothing if it is refused. Otherwise it writes

```
STPX h:000FFFFE, d:CB50B9FB00000000, t:200|ATSS
```

- The line is composed in one place (`Channel::raw_transmit`), always with the
  identifier, the data and the response window. That function and the one that reaches
  it, `Adapter::transmit_raw`, are private to the crate and take one thing: an
  `Admitted`, a frame with private fields that only `RawSanction` makes, in the module
  of the sanction, once it has checked the frame. So neither can be handed bytes that
  no sanction admitted, from inside the crate or outside. `transmit_raw` also refuses
  unless the adapter is in a raw session on the preset the frame was admitted for, an
  identifier that is not as long as the preset's (the adapter answers `OK` to one), a
  frame that is not 1 to 8 bytes, and a window outside 1 to 65535 ms.
- An empty list does not prove that the unit was asked and stayed silent. Until an
  answer in the framing has shown that the adapter sends the frame as written (#116),
  it can also mean that the adapter put another frame on the bus than the one given,
  or dropped the answers.
- The response window is in the line (`t:`), from the framing: 200 ms for the P1
  framing. With adaptive timing off the manual has the adapter wait that long after
  every frame.
- The reply has to end with the `OK` of the terminator. `NO DATA` alone is an empty
  list. Every other line has to be a whole raw frame line (identifier, a length digit
  from 0 to 8, that many bytes) from an identifier an answer filter accepts. A frame
  from elsewhere or with an identifier of the other length is
  `Error::UnexpectedReply`, a line that is not a frame `Error::Reassembly`, and the
  adapter's own message its fault (`CAN ERROR` when nothing acknowledged the frame).
- The frames are returned as they were printed, in order. `Framing::answer_start`
  (`src/answer.rs`) says whether the first of them starts the answer to a read: a
  message of one frame or a first frame of several, whose counted bytes carry the
  unit address, the service plus `40` and what was asked for. `Framing::join_answer`
  (`src/answer.rs`) puts them together into the one message they are, for the unit
  that was asked and the identifier it answers from, or says why they are not one: no
  frame, a frame from another identifier, no start, a counter that is not the next
  one, a second start, a frame too short for its place, frames behind the end, no
  end, another unit. It returns no part of a message, reads frames that were
  received, and has no way to an adapter. The rule and what it cannot see (frames
  lost directly before the last one, eight consecutive frames lost in a row, two
  frames with the same counter exchanged) are in `docs/raw-can.md`, section 5,
  "Answers of the P1 framing".
- After an exchange that failed once it had started to write, and after anything
  arrived unasked, the session sends nothing more: `exchange` is refused and the
  session is closed. A refusal by the sanction leaves the session usable.
- The session has a time limit, at most ten minutes, looked at when `exchange` is
  called. After it only `close` is left.
- From the first frame until the protocol is closed the adapter is a node that
  acknowledges every frame on the bus. That is the manual's `STPX` ("will open the
  protocol but will not close it"), not something seen on a bus.

*Leaving.* `RawSession::close` writes `ATAT1` (or `ATAT0`, as it was before the
session), `STFAC`, `ATCRA`, `STPC` and `STP nn`, and reports. The target setup of the
read path is forgotten, the stored preset is the one from before, and the next
`can_request` behaves as on an adapter that was never in a session. If a line is not
confirmed the driver refuses everything until `reinitialise`. A session that is dropped
without `close` writes the one line `STPC|ATSS`, without reading its reply, so that the
adapter stops acknowledging, and the driver then refuses everything until
`reinitialise`. Nothing is written to an adapter that is known to have restarted. What
that leaves: the raw preset stored and the session's filters, header and adaptive
timing in place until the initialisation, and a line that does not run if the adapter
was in the middle of a command (#120).

A session that goes away without either (`std::mem::forget`, a leak) leaves the adapter
as the session had it: on the raw preset, perhaps a node, adaptive timing off. The
adapter keeps a mark from the moment a session is entered until a leave is confirmed,
and while the mark is set every other call is refused with `Error::AdapterReset`,
writing nothing, until `reinitialise`, whose reset closes the protocol and puts the
settings back.

Leaving does not put back two things the session set, and neither matters. `STCMM 0`
is the adapter's default and the only monitoring mode the driver ever sets. The header
(`ATSH`) stays on the session's identifier, on a preset that is no longer selected:
every request names its identifier itself, and a target setup writes `ATSH` again
before any request goes out.

*The stored preset* is the raw one for the whole session, as while listening: see "The
stored preset" above.

*The cargo feature `bench`* is what the constant `obdkit_stn::BENCH` says, so that a
tool built on the driver can say on every run that it is not a build for a vehicle
(`obdkit` and `obdkit-adapter` both do). It adds two functions to `RawSanction`, and
one scenario to the tool `obdkit-adapter`, and nothing else:
`unclassified(id, frames)`, whole frames with exact length and bytes for a bus where no
framing is known, on any of the four presets, and `on_a_quiet_bus()`, which lets a
session start although nothing was heard. Without the feature neither exists, which
documentation tests check by failing to compile. A build that is used on a vehicle
does not have the feature. A build of `obdkit-adapter` with it has the scenario
`raw-session-quiet`, which transmits one raw frame without hearing the bus first. It
says on every run that it is a build for the bench, and the scenario is refused unless
the adapter reads less than 1.0 V on the battery pin of its plug (0.0 V is what it
reads with nothing connected, in every recording). Builds with the feature go to a
target directory of their own (`--target-dir target/bench`, in CI, in
`tools/record-fixtures.sh` and in `AGENTS.md`), so that the tool in `target/debug` is
never one of them.

*What is not built.* Messages of several frames, which exist only as writes
(`docs/raw-can.md`, "Messages of several frames", and `docs/write-gate.md`), and
anything that writes. The command-line side is `obdkit raw-read`, which builds its
sanctions from a file and decodes what a joined answer holds (`docs/cli.md`, "Raw
reads").

*The tests.* `src/transmit_tests.rs` runs sessions against the simulated adapter: every
refusal before a line is written, each row of entering and of leaving failing with the
undoing confirmed and not, the bit rate check silent, faulted and satisfied by frames
of each identifier length, every service byte walked through a session, answers that
are not what they must be, the time limit, dropping, a restart at every byte of every
line of a session with the raw preset stored, and after each of them a request that has
to behave as before. `src/framing.rs` and `src/transmit.rs` test the read list and the
sanction on their own. `src/answer.rs` tests the joining against frames cut by the
public description, written out there by hand: every first byte and length of a
frame against the rule for what starts an answer, every length of message up to 200
bytes, every first byte of a lone frame, every frame dropped, repeated or exchanged,
frames too short, counts that cannot be, two messages mixed, another identifier and
another unit, and what the rules cannot see, which it holds to what the documentation
says. A session of the simulated adapter is joined as well, among it an answer the
response window cut off. `src/api_guarantees.rs` puts sessions in its tour and its
random sessions and checks every raw frame line against a read list written out there,
and every end of every line against the model of a restarted adapter.

**Resynchronising.** A character arriving while a command runs interrupts it. Before the
first command, after a timeout, and whenever input arrives unprompted (including bytes that
follow a prompt in the same read), the channel waits for the line to go quiet, sends a
single space (which interrupts a running command and is ignored at the start of an idle
line) and then `ATI`, and checks the answer. A late reply to an earlier command can arrive
first, so after a wrong answer the driver waits for a full quiet period and asks again,
three attempts in all. An adapter found streaming (left in a monitoring mode) is stopped
by the space.

Once batched commands are on, the question is a line like any other, `ATI|ATSS`, and the
answer counts only with the `OK` of the terminator after it. The banner of an adapter
that has just restarted reads the same as the answer but has no such `OK`, and a
restarted adapter that is asked the question echoes it and answers `?`.

**No request on a setup made before a resynchronisation.** The channel counts its
resynchronisations. The target setup is trusted only while that count is unchanged since
the setup was completed, so a resynchronisation during any command, or in the middle of
the setup itself, makes the driver set the target up again (three attempts, then an
error). If the line turns out not to be idle at the moment the request is about to be
written, the request is refused. So the first command after any resynchronisation is a
setup command, never a request, and a restarted adapter gives itself away by echoing it.

**Adapter restarts.** If the adapter loses power briefly it restarts with its default
settings and prints a banner unprompted. The stored protocol preset survives. (A wake
from sleep would do the same, which is why an adapter that can fall asleep by itself is
refused.) What a restarted adapter can transmit is described under "What it will and
will not send". Four mechanisms tell the driver that it happened:

- Once initialisation has turned echo off, every byte the driver receives passes through
  one scanner that looks for the banner (`LV RESET` or `ELM327`), wherever it falls:
  between commands, inside a reply, after a prompt in the same read, or split across
  reads. The scanner is off only while the driver asks the adapter to identify itself.
- Any input at all arriving between commands is unexpected. The driver waits for the line
  to go quiet and resynchronises before sending the next command.
- Initialisation turns echo off, and a restart turns it back on. A reply that starts with
  an echo of the line, or of the end of the line that the adapter read while it was
  restarting, therefore proves a restart, even if no banner was ever seen. No answer of
  the adapter's own ends in the last characters of a line. Initialisation checks that
  this works: after the reset, the line that turns echo off must itself come back
  echoed. An adapter whose echo default has been programmed off is refused.
- A restarted adapter cannot print the `OK` of the terminator, so whatever it answers is
  not accepted as the reply to a line.

The echo and the `OK` look at the same reply from two sides. The echo is what names the
restart: it gives `Error::AdapterReset` at once, where a missing `OK` alone gives
`Error::UnexpectedReply` and a resynchronisation, whose question the restarted adapter
then echoes. The `OK` is what does not depend on the echo: a reply is refused without
it whatever the adapter's echo setting is. One case shows neither at first. An adapter
that restarted and read nothing of a line but its carriage return answers `?` with no
echo, which reads like a refused command (`Error::Fault`). The next line then comes
back echoed.

Once a restart is detected, no further command is sent and every operation returns
`Error::AdapterReset` until `Adapter::reinitialise` succeeds. The protocol then has to be
selected again. When the banner is seen before the next command is written, which is the
usual case, that command is never sent. A late identity reply can also be mistaken for a
banner; the cost is an unnecessary reinitialisation.

**No partial data, and no answer only when the adapter says so.** A fault message after
data (`BUFFER FULL`, `<RX ERROR`, `<DATA ERROR`), a frame out of sequence, or a message
still incomplete at the end is an error. So is every line that is neither a message of
the adapter's nor a whole frame with a matching length digit.

An empty list means that nothing answered, and it is returned for one reply only: the
single line `NO DATA` after a request of one frame, which is what the manual has the
adapter print when "there was no response from the vehicle before a timeout occurred".
Everything else that carries no message is an error that says what was received:

- `NO DATA` after a request longer than one frame (`Error::LongRequestUnanswered`): the
  request may not have been delivered. See "Requests longer than one frame".

- A reply with nothing before the prompt (`Error::UnexpectedReply`). The adapter is not
  documented to answer a request that way. It is what a prompt belonging to something
  else looks like, with the real reply still to come.
- `NO DATA` together with frames or with another `NO DATA` (`Error::UnexpectedReply`,
  with all the lines). The data is not returned. `NO DATA` together with a fault message
  is that fault (`Error::Fault`), and together with a line that is not a frame it is the
  error for that line (`Error::Reassembly`).
- A flow control frame, alone or among other frames (`Error::Reassembly`, with the
  frame). A control unit sends one in answer to the first frame of a long request. After
  a request of one frame none is expected; after a long request only those at the start
  of the reply are taken off, as described under "Requests longer than one frame".

So a list of messages is empty only after `NO DATA` to a request of one frame, and
never because frames were passed over.

**The adapter's own fault message comes first.** A reply is searched for fault messages,
on lines of their own or appended to a frame line, before any line is read as a frame.
A reply of a line that cannot be read followed by `BUFFER FULL` is reported as the
fault, which says why the line is damaged, not as the damaged line. The same holds for a
restart reported anywhere in the reply.

**Messages are returned, not interpreted.** `can_request` returns every complete message
the adapter received before it stopped listening, in the order they were completed, each
with the identifier it came from (`Message::id`) and its payload (`Message::data`). A
negative response is a message like any other. What it means is for the layer above.

**Response pending.** A control unit that needs more time answers `7F`, the service, `78`,
possibly several times, and sends its answer later. ISO 14229-2 gives it 5000 ms after each
of these. What the driver returns depends on when the adapter stops listening:

- The answer arrives while the adapter is listening: the pending messages, then the answer.
- The adapter stops listening first: the pending messages only. This is not an error and
  not an empty list. A list whose last message from a control unit is a pending one means
  that unit's answer is still outstanding.
- A long answer cut off part way is an error, as any incomplete message is.

**A returned message is not proven to answer the request it is returned with.** An answer
that comes after the adapter stopped listening is not kept by anyone. But if it arrives
while any later request is being listened to, and that request's target accepts the
identifier it comes from, the adapter prints it and the driver returns it with that
request's messages. The later request need not be to the same control unit:

- another request to the same target;
- a different target with the same response identifier, which only manufacturer specific
  identifiers allow (a request sent to 744 with answers expected on 77A receives a late
  answer that 77A owed to a request sent to 712);
- a functional target, 11-bit or 29-bit, when the identifier lies in its response range (a
  late answer from 7EA is returned with a request to 7DF, after the answers from the other
  units).

A target that does not accept the identifier does not receive it. The same goes for a
late pending answer, which can therefore follow the answer to a later request, and for an
answer still on its way when the host gave up on a request and interrupted the adapter. A
late single frame that lands inside a long answer from the same identifier makes that
answer an error. The layer above has to match every message to what it asked by its
content (the service, and the identifier or parameter echoed in the answer), and must not
take a message for an answer because of where it stands in the list.

**When the adapter stops listening.** What the adapter manual (the OBDLink Family Reference
and Programming Manual) says:

- It waits the response timeout for the first frame: `STPTO` in milliseconds, 102 by
  default (`ATST` is the older form, in units of 4 ms). `Adapter::set_response_timeout`
  sends `STPTO`.
- After a frame it waits "a preset amount of time" for the next one before printing the
  prompt. With adaptive timing off (`ATAT0`) that is a "fixed timeout". With it on
  (`ATAT1`, the default and what initialisation selects, or `ATAT2`) the adapter measures
  the times between responses over several messages, takes the longest and adds a safety
  buffer, which is smaller in mode 2. `Adapter::set_adaptive_timing` switches between
  `ATAT1` and `ATAT0`.
- Programmable parameter 2A, bit 2, is "Processing 7F xx 78's", on by default.

What the manual does not say, and this driver and its simulated adapter assume:

- That the fixed timeout of `ATAT0` is the response timeout, waited in full after every
  frame.
- That the adaptive wait is never longer than the response timeout. The manual gives no
  figures for the buffer either.
- What the processing of `7F xx 78` does. It may be that the adapter keeps listening
  longer after such a frame. That is a guess.

So with adaptive timing on, an adapter that has seen quick answers may stop listening
shortly after a pending answer, unless its own handling of `7F xx 78` keeps it there. If
the first assumption holds, adaptive timing off with a response timeout longer than the
control unit takes makes the adapter wait that long after every frame, pending ones
included, at the cost of every request taking that long to finish. The manual does not
describe this use, and it has not been tried on a bus. The driver does not choose it. The
layer above can, with the two calls named above.

**How long the host waits.** The driver does not rely on any of the above to know when a
request is over: it waits for the prompt. It gives up, with `Error::Timeout`, when the
adapter has printed nothing for the response timeout or five seconds, whichever is longer,
plus two seconds: 7 seconds at the default, up to 67.5 seconds at the longest response
timeout. Every byte received starts that silence again, so a control unit that answers
pending repeatedly is waited for. Five seconds covers an adapter that keeps listening for
the time a control unit has after a pending answer. The whole wait ends after one minute,
or after the silence allowed if that is longer, which it is for a response timeout above
58 seconds. A timeout is followed by a resynchronisation, which interrupts the adapter,
and the target is set up again. This assumes the adapter prints each frame as it receives
it. An adapter that held its output back until the end, or that waited longer than five
seconds in silence, would produce a timeout, not a short answer.

While it transmits a long request the adapter may print nothing, so for such a request
the silence and the whole wait are each longer by the most the transmission can take: 75
ms for a flow control frame and 127 ms of separation before every consecutive frame (a
control unit may ask for blocks of one, so a flow control frame comes after the first
frame and after every consecutive frame but the last). That is 1818 ms for the longest
request. "Wait" frames that the adapter does not
print are not allowed for: a control unit that holds a request back longer than that
produces a timeout.

## Status

**The write gate has run against the simulated adapter only.** No line it writes for a
write has been sent to a real adapter: the write line (which has the shape of a read
line, measured below, with the data of a write), the reply a restarted adapter gives
it, the listen it starts
with, and its waits. Nothing of it has run on a bus or a vehicle
(`docs/write-gate.md`, section 10). Reads, listens and raw sessions write what they
wrote before: the gate adds lines and changes none.

Run against a real OBDLink EX (STN2232, firmware 5.13.1) with no vehicle attached:

- Recorded from that adapter and replayed in the tests (`tests/fixtures`, see "Recording
  and replay"), so the driver is checked against these exchanges on every run:
  - Initialisation as the driver does it: batched commands turned on directly after the
    reset, the PowerSave summary, then every setting, the length digit (`ATD1`)
    included. Each line from the summary on is written with the terminator and
    answered with its `OK`, the first two of them echoed whole. Then identity, voltage
    and protocol description (`info`).
  - Protocol selection, the setup for the OBD functional target, and a request ending in
    the adapter's CAN error, on the 11-bit preset 33 (`probe`) and the 29-bit preset 34
    (`probe-29bit`).
  - The setup for a single control unit, a request ending in the CAN error, and closing
    the protocol, for 7E0 answered on 7E8 (`unit`) and for `18DA10F1` answered on
    `18DAF110` (`unit-29bit`).
  - A response timeout of 1000 ms and adaptive timing off, a request, and both set back
    (`timing`). The CAN error came about 30 ms after the request, as it did with the
    default settings.
  - A second initialisation in the same session: the warm reset banner, echo back on
    after it, and the protocol preset still selected (`reset`).
  - Listening with nothing to hear (`listen`): the setup for two filters on the raw
    preset 32, `STM 100`, no output for the second allowed, the space, the reply
    `STOPPED\r\r|OK\r\r>` about 7 ms later, the four lines of leaving with preset 33
    selected again, and then the setup for the OBD functional target and a request
    ending in the CAN error as before.
  - A raw session that is refused (`raw-session`): the lines of entering up to the bit
    rate check on preset 32, `STM 3`, no output for the half second allowed, the space,
    `STOPPED\r\r|OK\r\r>` about 10 ms later, the four lines that undo the setup with
    preset 33 selected again, and then a request ending in the CAN error as before.
  - A raw session on a bus taken to be quiet (`raw-session-quiet`, recorded and
    replayed with the cargo feature `bench`): the voltage read as `0.0V`, which the
    scenario requires, all thirteen lines of entering, with nothing heard, the
    transmit line
    `STPX h:000FFFFE, d:CB50B9FB00000000, t:200|ATSS` answered
    `CAN ERROR\r\r|OK\r\r>` 47 ms later, the five lines of leaving with `ATAT1` and
    preset 33, and then a request ending in the CAN error as before. `CAN ERROR` shows
    that the adapter tried to transmit. It shows nothing about the frame.

  All of it is the adapter talking to the driver with no bus: every command was accepted
  and every request, sent with `STPX` and the terminator, ended in `CAN ERROR` followed
  by the `OK` of the terminator. No frame was received, so no frame line has been seen,
  with the length digit or without, alone or in the reply to a batch. Every recording starts from an adapter
  that the driver had initialised before (echo off, batched commands on, preset 33
  selected); the recording
  script puts it there first with a probe it does not record. An adapter that starts with
  echo on, as after power-on, is not among the fixtures (#82).
- With the bytes of the recordings the simulated adapter agrees: a test makes the same
  calls against it and compares what was written and what was read. Times are not
  compared.
- The replay checks when the driver writes as well as what: each write must come within
  20 ms of its recorded time. The recorded time of a read is when the read returned,
  moved if need be into the span of that read's timeout. So a replay checks that the
  driver would have waited long enough for each reply, not when the adapter sent it: a
  driver that gives up a little sooner than the adapter took to answer, but after the
  recorded read returned, still replays. The real adapter took about 15 ms to answer a command over USB, 80 ms to
  print its banner after `ATWS` and 30 ms to report the CAN error. The simulated one
  answers at once unless a test says otherwise.
- The lines of listening, typed by hand with the terminator and with nothing on the
  plug (#12 has the tables):
  - `STP 31`, `STP 32`, `STP 51` and `STP 52` are answered `OK`, and `STPRS` names them
    as in the table under "Listening on a raw preset".
  - `STCMM 0`, `ATCM` and `ATCF` with eight and with three zeros, `ATCRA` with no
    parameter, and `STFPA` with eight and three digit values and with an all-zero mask
    of eight digits are answered `OK`. Sixteen pass filters in a row were accepted.
  - `STM` and `STM 1` start monitoring on a closed protocol, with no `STPO`, and print
    nothing while there is no bus. One space stops it: `STOPPED\r\r|OK\r\r>`, starting
    14 ms after the space. A line feed does not stop it. A carriage return stops it,
    and is discarded. A space at the idle prompt afterwards prints nothing.
  - After monitoring the error counters read `T:00 R:00` (`ATCS`), and after the lines
    of leaving and `STP 33` a request ends in `CAN ERROR` as before.
  - A restarted adapter (after `ATWS`) echoes `STM|ATSS`, `STM 5|ATSS`,
    `STFPA 01200021, 1FFFFFFF|ATSS` and `STCMM 0|ATSS` and answers each `?`. In 401
    trials with `STM|ATSS` written 600 to 1000 ms after `ATZ`, the line was dropped
    whole 267 times and refused whole 134 times, and the adapter was never left
    monitoring. No trial hit a partial read.
  - A space written 0.2, 1, 2, 5, 10 and 20 ms after `STM|ATSS`, six trials each: in all
    36 the adapter answered `STOPPED\r\r|OK\r\r>`, between 2 and 16 ms after the
    space. No space was lost, and a second space afterwards printed nothing.
- The lines of a raw session, typed by hand with the terminator and with nothing on
  the plug (#116 has the log):
  - On preset 32: `STFPA 00000000, 00000000`, `ATSH 000FFFFE`, `ATAT0` and `ATAT1` are
    answered `OK`. `STM 3` with the all-zero filter prints nothing for half a second,
    and one space then gives `STOPPED\r\r|OK\r\r>` 8 ms later. On preset 31 the same
    with `STFPA 000, 000` and `ATSH 7E0`.
  - `STPX h:000FFFFE, d:<bytes>, t:200` with 8, 7 and 1 bytes is answered
    `CAN ERROR\r\r|OK\r\r>`, 33 to 36 ms after the line. So is the same line with
    `t:1000`, `t:1` and `t:0`, at the same time: with no bus the window makes no
    difference. The same on presets 31 (`h:7E0`), 51 and 52.
  - The adapter accepts what the driver refuses to write: `h:7E0` on preset 32 and
    `h:000FFFFE` on preset 31 (an identifier of the other length), 9 and 16 bytes of
    data, `r:0`, `r:1` and `t:200, r:0`. Each is answered `CAN ERROR`.
  - The error counters (`ATCS`) read `T:00 R:00` before the first transmit line, `T:80`
    after it and 8 more after most of the later ones, up to `T:C8`. After the line with
    the 11-bit identifier on preset 32 they read `T:C0 R:80`.
  - Leaving: `ATAT1`, `STFAC`, `ATCRA`, `STPC` and `STP 33` are answered `OK`, the
    adapter names preset 33 again, and a request ends in `CAN ERROR` as before. `STPC`
    at an idle prompt is answered `OK` with the protocol open after a transmit line,
    and again with it already closed, twice. After `STPC` the raw preset is still the
    selected one.
  - A restarted adapter (after `ATWS`, with preset 32 stored) echoes each of these and
    answers `?`: the transmit line with 8 bytes, with 1 byte, with `r:0`, with `h:7E0`
    and with 9 bytes, `ATSH 000FFFFE`, `ATAT0`, `ATAT1`, `STFPA 00000000, 00000000`,
    `STM 3`, `STPC`, `ATCRA`, `ATCM 00000000`, `ATCF 00000000`, `STP 32` and `STP 33`,
    each with the terminator. The raw preset was still the stored one afterwards.
- The commands for 29-bit targets, typed by hand and each answered `OK`: `STP 34` and
  `STP 36` with the protocol descriptions quoted under "29-bit identifiers", and on preset
  34 `ATSH 18DA10F1`, `ATSH 18DB33F1`, `STFAC`, `STFFCA 18DAF110, 1FFFFFFF`,
  `STFFCA 18DAF100, 1FFFFF00`, `STCFCPC` and `STCFCPA 18DA10F1, 18DAF110`. Also that
  `ATSH 7E0` on preset 34 and `ATSH 18DA10F1` on preset 33 are answered `OK`.
- The timing commands, typed by hand: `ATAT0`, `ATAT1` and `ATAT2` are answered `OK`, as
  are `STPTO 5100`, `STPTO 102`, `STPTO 0`, `STPTO 65535`, `ATST 19` and `ATST 00`.
  `STPTO 65536` is answered `?`. `ATPPS` lists programmable parameter 2A with the value 04
  and not switched on by the user, so the factory default applies, in which the
  processing of `7F xx 78` is enabled. What these settings do on a bus has not been seen.
- `STPX`, typed by hand after the driver's initialisation (with `ATH1`, `ATD1` and
  `ATCAF1`). On `STP 33`, `STPX h:7E0, d:22F190F18CF187F189`, `STPX h:7E0, d:22F190`
  and the longest line the driver sends, `STPX h:7E0, d:22` followed by `F100` 32 times
  (149 characters), are each answered `CAN ERROR`, not `?` and not `OUT OF MEMORY`. On
  `STP 34`, `STPX h:18DA10F1, d:22F190F18CF187F189` is answered `CAN ERROR`. Afterwards
  `ATSH 7DF` and `0100` behave as before. The driver's own requests of one frame go
  through `STPX` in the recordings above. Its requests longer than one frame have not
  been run against the adapter.
- Batched commands, typed by hand with echo off after `STBC 1` (answered `OK`). The
  replies, byte for byte: `ATSS` gives `OK\r\r>`; `ATSS|ATSS` and `STP 33|ATSS` give
  `OK\r\r|OK\r\r>`; `ATSH 7DF|STCAF 0|STFAC|STCFCPC|STFFCA 7E8, 7F8|ATSS` gives six
  `OK\r\r` with a `|` between them; `STI|ATSS` gives `STN2232 v5.13.1\r\r|OK\r\r>`;
  `ATRV|ATSS` gives `0.0V\r\r|OK\r\r>`; `STPX h:7DF, d:0100|ATSS` gives
  `CAN ERROR\r\r|OK\r\r>`, so the batch goes on after a bus error; `BOGUS|ATSS` gives
  `?\r\r>`, so it stops at an unknown command.
- A restarted adapter and a line with a `|` in it, typed by hand after `ATWS` (echo on,
  batched commands off): `ATSS|ATSS`, `STPX h:7DF, d:0100|ATSS`, `|ATSS` and `STBC` are
  each echoed and answered `?`. With no bus a line that is transmitted ends in
  `CAN ERROR`, so nothing was sent.
- The ends of a line on the adapter's defaults, typed by hand after `ATWS`. Answered
  `?`: the carriage return alone, `S`, `SS`, `TSS`, `90|ATSS`, `F8|ATSS`, `100|ATSS`,
  `, 7F8|ATSS`, `h:7DF, d:0100|ATSS`, the single digit `0`, and `0100,`, `0100:`,
  `0100|`, `D:0100` and `7E8,7FF`. Answered `CAN ERROR`, so sent: `01001`, an odd
  number of digits, of which the last is a count of responses.
- That a restarting adapter can read a line from its middle. A line of letters written
  at different times after a reset was dropped whole, read whole or, once in 134 trials
  around the end of the deaf time after `ATZ`, read from its 26th character on: the
  adapter echoed the last 37 of 62 characters and answered `?`. After `ATWS` the adapter
  was deaf for roughly 60 to 80 ms and printed its banner after about 110 ms; after
  `ATZ` it was deaf for roughly 850 ms. The stored protocol preset survived both.
- A line as the driver writes it, written while the adapter restarts. After a reset the
  line `STPX h:7DF, d:0100|ATSS` was written at delays 0.5 ms apart across the moment
  the adapter starts to listen: 160 trials around the end of the deaf time after `ATWS`
  and 160 around the end of it after `ATZ`. After `ATWS`, 146 trials had the whole line
  refused with `?`, 2 were partial reads refused with `?` and 12 had no reply. After
  `ATZ` the numbers were 74, 3 and 83. No trial ended in `CAN ERROR`, so none
  transmitted. The ends the adapter was seen to read in the 5 partial reads include
  `X h:7DF, d:0100|ATSS` and `S`. That is one line and the ends of it that those trials
  happened to produce. No other line the driver writes has been swept, and no line has
  been cut at each of its characters on the real adapter.
- The PowerSave summary (`STSLCS`): ten lines, with `UART SLEEP`, `EXT SLEEP` and
  `VL SLEEP` all `OFF` and the control mode `NATIVE`. This adapter does not go to sleep
  by itself.
- The simulated adapter reproduces behaviour recorded from the same adapter: the reply
  framing, the echo, the banner after a warm reset, the protocol preset surviving that
  reset, the answer to an unknown command, and the empty-line repeat.

**Nothing here has run on a vehicle or on any bus.** The first connection to a vehicle
follows `docs/first-vehicle.md`, in order, from the most passive step to the least.
Each step proves what the next relies on:

1. The adapter alone: identity and voltage, nothing on the bus.
2. The proving request, `01 00` on the functional address of the 500 kbit/s 11-bit
   preset. A positive answer proves the bit rate, the length byte of a request of one
   frame and that a unit is there. The driver enforces this step: until such an
   answer, it sends no request that could be another request without the length byte
   ("The framing proof"). Every request goes out through `STPX`, the manual does not
   say that `STPX` adds the byte to a message of up to seven bytes, and with no bus the
   real adapter only answered `CAN ERROR`. Without the byte `STPX h:7DF, d:0104` would
   be `01 04 ..` on the bus: service 04, clear the stored trouble codes, to every
   control unit (#99; #91 has the open questions about longer requests).
3. Ordinary reads, the length digit (#65) and response pending as it is met (#32).
4. Listening, at the bit rate step 2 proved. The manual does not say whether an
   adapter that monitors in mode 0 can put an error flag on a bus whose bit rate is
   not its own (#111), so a bus whose rate is known only from a public source is
   listened to last.
5. Raw transmit: one read of one unit under a sanction that names only that. A well
   formed answer in the framing from that unit is the proof that the frame went out
   as written (#116). CAN formatting is on (`ATCAF1`, which the read path needs), and
   the manual does not say that it leaves a frame on an ISO 11898 preset alone: if the
   adapter adds a length byte, the frame on the bus is not the one that was
   sanctioned, and the driver's result is an empty answer or an error, not the
   answer. What a sanction may name beyond the first read is #119. The command that
   sends that read is `obdkit raw-read` (`docs/cli.md`, "Raw reads").
6. What stays open after all of it, because it needs a second node on the bus: the
   exact frames (padding, data length code, nothing else sent), that listening is
   silent, when the adapter acknowledges. A bench bus (#4) would show these. It is not
   a condition for the steps above.

A later step is permitted on a vehicle once the one before it has been shown on that
vehicle.

**What step 2 also shows: what a frame line looks like with the length digit on.** The driver reads no answer at all unless the digit equals the number of data bytes
printed on the line. The manual's one example of a received line with headers on (the
batch command example `STP 33|ATAT 0|ATH 1|ATSH 7E0|0100 1`) prints
`7E8 06 41 00 BE 1F A8 13`: seven data bytes and no eighth, for a frame that legislated
OBD requires to be eight bytes long. Its text on automatic formatting (`ATCAF1`, which
the driver selects) lists "Omit padding bytes from responses", and also says that headers
on override much of that formatting. If the adapter prints the frame's data length code
(8) and leaves the padding off the line, every single frame answer with fewer than seven
bytes of payload is refused with `Error::Reassembly`, "the length digit says 8 data bytes but the
line carries 7: characters were lost, or the adapter leaves bytes off the line". That is
safe, since nothing is returned, but the driver would then read almost nothing from a
vehicle, and the check would have to compare the digit with something else. The
simulated adapter has a setting that prints lines this way, and a test shows the driver's
result is that error. Which of the two a real adapter does is not known.

Run only against the simulated adapter, and still to be confirmed on a vehicle:

- Everything about a raw session beyond the adapter accepting its lines and answering
  `CAN ERROR` with no bus (#116). All of the following is the manual, read by the driver
  and by the simulated adapter alike:
  - The frame a transmit line puts on the bus. The simulated adapter sends the bytes
    as they are given, as long as the data. It has a setting that puts a length byte
    in front and one that pads to eight bytes, and the driver sees neither: tests pin
    that its result is then an empty answer, or the answer of whatever took the frame.
  - Answers in the response window. The simulated adapter prints them like monitored
    frames, after the hardware filter and the pass filters. It has a setting that
    ignores frames whose first byte is not a valid ISO 15765 PCI byte, which the
    driver sees as no answer (or as an answer with frames missing), and one that
    leaves the first byte off the line, which the driver refuses with
    `Error::Reassembly`.
  - The response window: that `t:` with `ATAT0` is a fixed wait after every frame. In
    the simulated adapter it is, and with `ATAT1` the wait is the measured one, which
    a test uses to show that a session hears a slow second frame after quick answers
    had taught the adapter a short wait.
  - That the adapter is a node from the first transmit line until `STPC`, and not
    while it listens for the bit rate check. The simulated adapter records when it is.
  - The bit rate check with frames arriving: `STM 3` with the all-zero pass filter on
    a bus with frames of both identifier lengths, at the right bit rate and at a wrong
    one. In the simulated adapter an 11-bit frame with fewer than two data bytes does
    not pass an eight digit all-zero filter, because the filter is compared with the
    first four bytes of the frame.
  - Every refusal and failure of a session: a row of entering or leaving answered
    with something else, something arriving unasked, a restart at every byte of every
    line and between any two lines, a dropped session, an expired one.
  - The Volvo P1 framing itself: nothing of it has been sent to a control unit (#119).
  - Joining an answer of several frames (`Framing::join_answer`). The rule is from
    public descriptions, and it has run on frames written by hand from them, in tests
    and through a session of the simulated adapter, whose control unit sends what a
    test gives it. No answer of a control unit has been joined (#145). With the
    setting of the simulated adapter that ignores frames whose first byte is no ISO
    15765 PCI byte, an answer comes back without its first frame, and joining refuses
    what is left. Whether the real adapter passes on every frame of such an answer is
    #116.

- For 29-bit identifiers, everything beyond the adapter accepting the commands: the
  format of received 29-bit frame lines, which frames the filters let through, which
  identifier the adapter sends flow control frames on, what a 29-bit preset transmits, and
  how frames of the other identifier length are treated. These follow the adapter manual;
  see "29-bit identifiers" above.
- Everything about answers: the format of received frame lines, which frames the filters
  let through, the adapter's flow control frames, and multi-frame answers. These follow the
  adapter manual.
- The length digit on frame lines. That the adapter prints one digit with the data length
  code between the identifier and the data bytes with spaces off, for 11-bit and 29-bit
  identifiers, and that the digit equals the number of bytes printed, is from the manual
  and has not been seen on a bus. See the paragraph above. If the format differs, every
  answer is an error, not wrong data.
- Everything about frames arriving while the adapter listens. No frame line has been
  seen, so all of the following is the manual, read by the driver and by the simulated
  adapter alike (#111):
  - The format of a frame line on an ISO 11898 preset with headers on, the length digit
    on, spaces off and CAN formatting on: the identifier, one length digit from 0 to 8
    and every data byte. How a remote frame is printed is not in the manual and not
    modelled. If the format differs, every capture with a frame in it is an error.
  - What `STM n` counts (the simulated adapter counts the frames it prints), and what
    the end of the reply looks like when the count is reached (an empty line, then
    `|OK`, as the manual shows for a request in a batch).
  - `BUFFER FULL`: when it is printed, on a line of its own, and whether monitoring
    ends there. The simulated adapter has a buffer size and a serial rate and can do
    either, with or without the rest of the line, and the driver reports the fault in
    each case.
  - `<RX ERROR`: printed after a damaged frame on the same line, with monitoring going
    on, is the simulated adapter's choice.
  - The CAN hardware filter and the pass filters on a bus: that an all-zero hardware
    mask passes frames of both identifier lengths, which frames a pass filter lets
    through, and that a frame of the other identifier length whose bytes fit passes.
    In the simulated adapter nothing passes on an ISO 11898 preset until `ATCM` and
    `ATCF` have both been given, which is its own choice.
  - That monitoring in mode 0 is silent on a live bus: no acknowledgement and no error
    flag, at the right bit rate and at a wrong one. The simulated adapter counts the
    frames it acknowledges, by the mode set with `STCMM`, and the tests require none.
  - That every frame of a multi-frame exchange between two other nodes is printed.
  - `OUT OF MEMORY` in answer to a pass filter. The real adapter took sixteen with an
    empty buffer.
  - A restart at every byte of every line of listening, between any two of them, while
    the adapter monitors and as the space that stops it arrives: the simulated adapter
    only. The sweep of `STM|ATSS` on the real adapter is in the list above.
  - The count reached at the moment the host stops the adapter, so that the space
    arrives at an idle prompt: the simulated adapter only. The real adapter ignored a
    space at an idle prompt.
  - A space that the adapter loses because it has not started to monitor: the
    simulated adapter can be given such a time, and the driver then ends in a timeout
    with the adapter stopped by the resynchronisation. The real adapter lost no space
    (see the list above).
  - An adapter left monitoring by a program that died, opened again, on a quiet and on
    a busy bus.
  - An adapter that drops the rest of its line when it is stopped, as the manual says
    a batch may be: the simulated adapter has a setting for it, and the driver's result
    is an error and an adapter left as it was. Firmware 5.13.1 goes on with the line.
  - The CAN hardware filter on the read path. In the simulated adapter every received
    frame meets it first, as the manual says, `STP` overwrites what `ATCM` and `ATCF`
    set, setting it switches automatic filtering off, and `ATCRA` and `ATAR` reset it.
    What the filter is when it is set from a protocol is the simulated adapter's
    choice: open on an ISO 15765 preset, closed on an ISO 11898 one.
  - A carriage return that arrives when the count has just been reached. The driver
    never writes one to stop the adapter.
  - Frames handed over as they arrive (`Adapter::listen_with`), a listen ended early
    by its caller, and a cable pulled while the adapter monitors: the simulated
    adapter only. With nothing on the plug a listen ended early is the same space as
    at the time limit, written sooner; it has not been typed on the real adapter.
- Replies that carry no message: a reply with nothing before the prompt, `NO DATA` next
  to other lines, and flow control frames from a control unit are errors. Whether a real
  adapter ever prints any of these has not been seen.
- What the setup for a single control unit, a response timeout change and switching
  adaptive timing do on a bus. The adapter accepted the commands (see the recordings
  above).
- Everything about time on the bus beyond the adapter accepting the commands. The
  simulated adapter follows the manual for the response timeout before the first frame
  (`STPTO`, `ATST`, the 102 ms default) and for the existence of a fixed wait with adaptive
  timing off and a measured one with it on. Its own choices, which the manual does not
  settle: the fixed wait is the response timeout; the measured wait is the longest gap
  plus a half (mode 1) or a quarter (mode 2), capped at the response timeout; the time
  from the request to the first frame counts as a gap; the whole timeout is used until
  something has been measured; `ATST 00` brings back the default; and a frame that
  arrives after the prompt is not seen until the next request listens.
- Slow answers. Tests cover a control unit that answers pending and then answers inside
  the wait, one that answers after the adapter has stopped listening, one that answers
  pending repeatedly, and one that never answers. They cover an outstanding answer or
  pending answer arriving during a later request to the same target, to another target
  with the same response identifier, to the 11-bit functional target, and to a target
  that does not accept it; one landing inside a long answer; and one still on its way
  when the host gave up and interrupted the adapter. The 29-bit functional target is
  covered by the same code but has no test of its own for this.
- What the adapter does on receiving `7F xx 78`. The simulated adapter can treat it like
  any other frame or wait a set time after it, and the driver is tested against both.
  Which of these a real adapter does, for how long, and whether it prints each frame as it
  arrives, are not known.
- Which response timeout the adapter is using after a reset or a protocol change. The
  driver takes it that `ATWS` brings back the default of 102 ms (`reinitialise` forgets
  any other value) and that `STP` and `STPC` leave the timeout alone. Firmware 5.13.1 has
  no command that reads the response timeout back (`STPTOR` is answered `?`), so this can
  only be checked by timing answers on a bus. If the adapter were waiting longer than the
  driver believes, the host could give up first: the result is a timeout and a
  resynchronisation, never a short answer.
- Restart detection and recovery. The banner text after a voltage dip is taken from the
  manual, not observed, and no supply dip has been produced on the real adapter. The
  protocol preset was seen to survive `ATWS` and `ATZ`; whether it survives a loss of
  power has not been checked. The stored protocol matters only for the two ends of
  `STBC 1` that are hex digits: with a preset stored they are one frame on that bus,
  and with none they start a protocol search, which transmits on more than one bus and
  speed. That is the worst case of a restart during an initialisation. The simulated
  adapter records that a search started and with which bytes, answers `SEARCHING...`
  and `UNABLE TO CONNECT`, and does not model the frames of the search or which
  protocols are tried. Neither end has been given to the real adapter.
- The length byte of a request of one frame sent with `STPX`, and the control bytes
  of a longer one. Step 2 of `docs/first-vehicle.md` is where an answer shows the
  first.
- The framing proof: every refusal, every answer that proves and every one that does
  not, each way of losing the proof, and the driver against a simulated adapter that
  generates no control bytes. In the simulated adapter a control unit reads each frame
  of a request as ISO 15765-2 has a receiver read it. That real control units do, for
  the frames the standard has them ignore, and that service 00 does nothing on them,
  is taken from the standards (#126).
- Line tails beyond what was typed by hand and what the sweep of
  `STPX h:7DF, d:0100|ATSS` produced (both above). That a restart at every byte of
  every line the driver writes transmits nothing, and at two bytes of `STBC 1` one frame
  each, has run against the simulated adapter only, which takes the rules from those
  measurements: a line with a `|` is refused whole with batched commands off, one hex
  digit is refused, two or more are sent, and anything else that is not a command is
  refused. Not given to the real adapter: the ends `TI`, `I`, `TWS`, `WS` and `TBC 1`,
  taken to be refused like `S` and `TSS`; the ends `BC 1` and `C 1`, taken to be sent;
  a sweep of any line but that one, such as `ATSH 7E0|ATSS` or
  `STFFCA 7E8, 7FF|ATSS`; and the ends of any line that the trials did not produce
  (#99).
- The resynchronisation with batched commands on: a space, then `ATI|ATSS`. No
  recording has it and it was not typed by hand. That the real adapter ignores the
  space ahead of a batched line and answers the line with the identity and `|OK` is
  taken from the same behaviour seen for `ATI` alone and for `STI|ATSS` (#99).
- A restart between the reset and `STBC 1`. The adapter restarting again within the
  millisecond between its prompt and that line has only been placed there in the
  simulated adapter. How the simulated adapter comes to read part of a
  line is its own model: bytes arrive a byte time apart, and the adapter is deaf from
  the restart until a time the test sets.
- The reply to a batch with a request in it on a bus. The manual's example prints the
  frame line, an empty line and then the prompt, and the simulated adapter follows it:
  frames, an empty line, `|OK`. With no bus the real adapter printed
  `CAN ERROR\r\r|OK\r\r>`. `NO DATA` followed by `|OK` is from the manual ("NO DATA is
  not considered a terminating error").
- Which error messages end a batch. The real adapter stopped after `?` and went on after
  `CAN ERROR`. For the others the manual says the batch ends. The simulated adapter can
  do either, and the driver is tested against both: it reports the fault with or
  without an `OK` after it.
- Characters lost from the middle of a line. The simulated adapter can lose a run of
  bytes of a chosen line. The three tests named `known_limitation_...` in
  `src/driver_tests.rs` show what then reaches the bus. Whether a real adapter or a real
  serial link ever does this has not been seen (#100).
- The refusal of an adapter with a sleep trigger on, of one in the ELM327 control mode,
  and of one whose firmware has no batched commands. The real adapter has none of
  these.
- Requests longer than one frame on a bus. The adapter accepts the `STPX` lines the
  driver sends (see above); everything about a segmented transmit has only run against
  the simulated adapter: flow control handling, block size, STmin, the "wait" and
  "overflow" statuses, whether and how the control unit's flow control frames are
  printed, what is printed after an overflow, and which response timeout `STPX` uses when
  `t:` is left out. The simulated adapter follows the manual for `STPX` (`h`, `d` and `t`; the others
  are answered `?` there), `STCSEGT`, the inserted protocol control bytes, the 75 ms wait
  for a flow control frame ending in `FC RX TIMEOUT`, the filter and the flow control pair
  that frame must pass, and the STmin spacing. Its own choices, which the manual does not
  settle: block sizes are obeyed with a flow control frame before each block; "wait"
  starts the 75 ms again, without limit; after "overflow" nothing more is sent and the
  adapter prints `NO DATA` after the response timeout; the response timeout runs from the
  last consecutive frame; the header given to `STPX` holds for that message only; and the
  control unit's flow control frames are printed like any received frame, with a setting
  that leaves them out. The driver is tested both with and without them printed, with
  block sizes and separation times up to the slowest a control unit can ask for, with no
  flow control frame, a request to an identifier nobody listens on, overflow, wait frames
  printed and not, a control unit that stops between blocks, a restart part way through
  and an unseen restart before the request. The simulated adapter's own tests add a flow
  control frame that comes too late, one the filter blocks and one from an identifier that
  is not paired with the header.

Not modelled by the simulated adapter, so untested: changing the flow control and
consecutive frame timeouts (`STCTOR`, used at its defaults) and the separation added by
`STCSTM`, the transmission timeout (`STPTOT`), the `r:` parameter of `STPX` and a `t:`
of zero (the real adapter accepts both, and the driver writes neither), a long answer
whose first frame arrives after the adapter has stopped listening for one request and
while it is listening for the next, frames that reach the bus while the adapter is
restarting, the other output formats of a batch (`STBCOF`), a count of responses after a
request (it is accepted and not acted on), the protocol search of an adapter with no
preset stored, and a serial rate that differs between the two ends.

Not supported: 29-bit identifiers outside ISO 15765-4 normal fixed addressing with the
tester at F1 (other tester addresses, mixed addressing, J1939), 29-bit identifiers on
medium speed CAN, extended addressing, requests longer than one frame other than service
22 with several identifiers, long requests to a functional address, raw messages of
several frames and anything that writes (`docs/raw-can.md`, `docs/write-gate.md`),
listening at bit rates other than 500 kbps
on the high speed pins and 125 kbps on the medium speed pins, listening on single wire
CAN, filters that reach into the data bytes and remote frames (#114), K-line and J1850
protocols, and changing the adapter's baud rate.

The serial link is tested over a pseudo-terminal, not a real serial port. Opening the
adapter with a recording (`Adapter::open_recording`) has run on the real adapter, which is
how the fixtures were made. The recorder's handling of a recording it cannot write has
only run against the simulated adapter. The scrubber passes no frame at all, so no frame
from a vehicle can be in a fixture yet (#81). The command-line tool has tests for its
argument handling, port discovery, error masking and the git checks on `--record`; its
actions run in `tools/record-fixtures.sh`.

## Recording and replay

The simulated adapter is written from the manual, by the same hand as the driver. A
recording is the other kind of evidence: the bytes a real adapter exchanged with the
driver, kept and played back to the driver in the tests.

**Making a recording.** `Adapter::open_recording(port, baud, file)` opens the adapter as
`Adapter::open` does and writes every byte the driver sends and every byte it receives to
`file`, which must not exist yet. The command-line tool takes `--record FILE` with `info`,
`probe` and `run`. What is sent to the adapter, and when, is the same with or without a
recording. Without one the link is the plain serial port. Recording is the only thing
added to the public interface: it gives no way to send anything.

A write is put in the recording before it is sent, so a write that cannot be recorded is
never sent. A read is put in the recording after it returns, so bytes that cannot be
recorded are lost. Either way the first failure stops the recording for good: that call
fails, and every later write and read fails with it without reaching the adapter. The
driver sees an I/O error each time and sends nothing more, so a recording never has a
gap, and the adapter never has a command the recording does not hold.

**The format** is text, one line for each write and for each read that returned bytes,
with the time on the clock of the link. It is described at the top of
`src/recording/mod.rs`. A reply that arrived in several reads is recorded as several
lines, and replayed that way.

**Privacy.** A raw recording holds the adapter's serial number. With a vehicle attached it
also holds whatever the control units sent: vehicle identification numbers, control unit
serial numbers and names. So:

- Raw recordings live under `local/captures/`, which git ignores, and nowhere else. The
  name of a raw recording must end in `.raw.rec`, which `.gitignore` ignores anywhere,
  and the tool refuses to open the adapter if the file would be inside a git work tree in
  a place git does not ignore (it asks git, and refuses if git cannot be run). The
  recorder does not put the name of the serial device into the file, because on macOS
  that name contains a serial number too.
- Only a scrubbed recording is tracked. `obdkit-adapter scrub RAW FIXTURE` makes one, and
  prints what it replaced. With `--never-publish local/never-publish.txt` it also adds
  every value it replaced to that list (see below).
- The scrubber passes only what it knows. It follows the recording line by line. Every
  line written must have the shape the driver gives it: `ATI`, `ATWS` or `STBC 1` alone,
  or one command it knows followed by `|ATSS`. A known command without the terminator,
  a line of hex digits and a line with two commands before the terminator are refused.
  A request is `STPX` with an identifier and 1 to 65 bytes of data, and nothing else,
  and a raw frame is the same with 1 to 8 bytes and the response window `t:200` after
  them.
  The reply is the echo of the whole line, if there is one, and then one answer for
  each command of the line, with a `|` at the start of a line between them. Every line
  of an answer must be of a kind the scrubber knows for that command: `OK`, the
  adapter's own messages, the banner (`ELM327 v` and a version), the firmware name
  (`STN`, a chip number, a version of up to four groups of one to three digits, and
  perhaps a date of the form `dddd.dd.dd`), the hardware name (up to three short words,
  each with a letter, and a revision), a voltage, a protocol name from a fixed list
  (those the adapter was seen to print and the preset descriptions in the manual's
  table under `STP`), and the lines of the PowerSave summary in the forms the manual
  gives, with every number in them short. The answer of `ATSS` can only be `OK`. A
  reply with more answers than its line has commands is refused. The serial number
  (`STSN`) is replaced by `X` of the same length.
- No frame from a bus passes. A recording with a frame line in it, or any line that could
  be one, is refused, whatever it answers and wherever it stands. In answer to a request
  only the adapter's own messages, such as `CAN ERROR` or `NO DATA`, pass.
  How a frame can be scrubbed is to be settled once a vehicle or a bench bus has been
  recorded (#81). The same holds for the line that makes the adapter monitor (`STM`
  with a count): a recording in which the adapter heard nothing passes, and one with a
  frame in it is refused.
- It fails closed. An unknown command, a reply line of an unknown kind, a frame, bytes
  that are not text, six characters of a replaced value anywhere else in what was read or
  written (forwards, backwards or as hex, with everything but letters and digits taken
  out, so across spaces, line ends and reads), or a line with the shape of a vehicle
  identification number: each makes it refuse, and no fixture is written. A refusal names
  the line of the raw recording and never quotes what was read.
- A test scrubs every tracked fixture again and requires the result to be the fixture
  itself, so a file in `tests/fixtures` that the scrubber would change or refuse fails
  the tests. gitleaks, with its rule for vehicle identification numbers, runs over the
  fixtures as over everything else.
- The pre-commit hook refuses a staged file whose first line marks it as a raw recording,
  with any line ending, and CI runs the same check (`tools/find-raw-recordings.sh`) over
  every tracked file. Neither can know a serial number. For that the hook reads
  `local/never-publish.txt`, which git ignores: one literal string per line, blank lines
  and lines starting with `#` skipped. It refuses a commit if any staged file contains any
  of them. `tools/record-fixtures.sh` adds the adapter's serial number and the one in the
  name of its USB serial device to the list each time it records. The list itself is
  never tracked.
- Read a fixture before committing it. The scrubber is a filter, not a proof.

**Replay.** `src/recording/replay.rs` is a link that plays a recording back, for tests
inside the crate. It shares no code with the simulated adapter and knows nothing about
adapters. It is strict about what the driver writes: each write must be the bytes the
recording has next, and nothing may be written while the recording has bytes that were
read first. Anything else stops the test and shows the recorded bytes, the written bytes,
where they first differ, and the entries before. A driver that stops before the end of
the recording fails the test as well, and so does one that goes on after it.

It is faithful about when bytes can be read. It has a clock of its own, which the driver
reads through `Link::now`. A read returns the next recorded bytes if their time lies
within the read's timeout, and otherwise returns nothing and moves the clock on by the
timeout, so a timeout in the driver takes no real time to reach. The recorder stamps each
read with the time at which a replay hands it over: the time the read returned, kept
within the span of that read's own timeout. Recording a replay therefore gives back the
recording, with the same reads at the same times, which is tested for every fixture.

It checks when the driver writes. The clock moves only when the driver reads, so it does
not count the time the driver spends between a read and its next write; in the fixtures
that was at most about 9 ms. A write that comes more than 20 ms before or after its
recorded time on the replay's clock fails the test, so a driver that waits longer than it
did, or leaves out a wait such as the quiet period before initialisation, fails. Only
writes are checked this way. Read times are the times the reads returned, so a replay
cannot show when the adapter sent a reply, only that the driver waited for it.

**The fixtures** are in `crates/obdkit-stn/tests/fixtures`, and
`src/recording/replay_tests.rs` makes, for each, the calls that were made when it was
recorded and checks how each ended. The calls come from `src/recording/scenarios.rs`,
which the command-line tool includes as well, so the tool and the tests cannot drift
apart. They come from an OBDLink EX with no bus attached; the Status section lists
what they cover.

**Recording them again.** Every fixture starts with the driver's initialisation, so a
change to what the driver sends there, or in a target setup, makes the replay tests fail
until the fixtures are recorded again. With the adapter plugged in, no vehicle attached
and nothing else using the port:

```sh
tools/record-fixtures.sh
cargo test -p obdkit-stn
```

The script records `raw-session-quiet` with a second build of the tool that has the
cargo feature `bench`, the only build with that scenario, and that scenario makes the
adapter try to transmit one raw frame: nothing may be on the adapter's OBD plug. The
tests replay that fixture only with the feature (`cargo test -p obdkit-stn --features
bench`). Without it they still check it for what a fixture may hold.

The script first runs the probe without recording it, so that every fixture starts from
the same state whatever the adapter was doing before: initialised by the driver, with echo
off, batched commands on and the 500 kbps 11-bit preset (33) selected. The tests take that state as given
(`every_fixture_starts_from_an_adapter_with_echo_off`, and the comparison with the
simulated adapter, which is brought to the same state first). It then records each
scenario into `local/captures/` of the main checkout and scrubs it into `tests/fixtures`.
It checks how the adapter answered the first `ATI` of each recording, and writes no fixture
if the echo was not as expected. A scenario may end with failed calls only if each failure is the
adapter's CAN error; anything else stops the script. It does not show what the calls
printed, since `info` prints the serial number. If a recording shows the adapter doing something new, the
replay tests or the comparison with the simulated adapter say so. Do not edit a fixture
by hand to make a test pass. `tools/record-fixtures.sh --replugged`, run right after
unplugging the adapter and plugging it in again, also records `info-echo-on`, the `info`
scenario on an adapter that starts with echo on, before the probe that sets the starting
state. That fixture needs an entry in the table in `replay_tests.rs`, and an exception in
the tests that take echo off as the starting state.

No test depends on how a recording happens to be laid out: the times, how replies were
split across reads, or which line an entry is on. Tests find entries by their bytes and
compare streams, so a fresh recording of the same exchanges passes the same tests.

## Tests

```sh
cargo test
```

The write gate is tested in `src/write/gate_tests.rs` against the simulated adapter
and a simulated control unit with a fault memory (written from ISO 14229-1 in
`src/sim.rs`: it reports codes, snapshot and extended data records, and clears,
refuses, answers pending, answers late, or stays silent, as a test chooses). There is
a refusal for each requirement of `docs/write-gate.md`, section 3, with only that
requirement violated and no state-changing frame on the simulated bus; each outcome;
a restart at every byte of the write line; characters lost from its middle (a known
limitation, #100); and 400 rounds of faults combined at random, in which a write
goes out at most once, only with every requirement met, and after its intent is on
record; that an unknown outcome is read back only after the unit's whole limit,
with a unit that finishes its clear late; the checks repeated after the person
typed; every loss of one or two characters from the write line; and an adapter and
a unit that behave another way the manual and the standard allow.
`src/write/sealed.rs` tests the function that sends and how the reply of the write
line is read. `tests/public_api.rs` reads the sources for the seal: one
place that makes a write request, one that composes the line, one caller each.

`src/sim.rs` is a simulated adapter on a simulated bus, compiled only for tests. It uses
nothing from the driver except the `Link` trait. `src/api_guarantees.rs` has a second,
much smaller stand-in for an adapter and a model of a restarted one, which share nothing
with the first: they record and check every line the driver writes. It does share its author's reading of the
manual, which is why the status section separates what a real adapter has confirmed from
what it has not.

The tests that use it do not run on real time. The driver measures every wait on the clock
of its link (`Link::now`). For a serial port that is the system clock. The simulated
adapter keeps a clock of its own: a read that finds nothing to read moves it to the moment
the next output becomes readable, or on by the read's timeout, and returns at once. A test
that needs time to go by says so to the simulator. So a five second wait takes no time to
test, and no result depends on how busy the machine is. Only the tests of the serial link
itself, over a pseudo-terminal, use real time.
