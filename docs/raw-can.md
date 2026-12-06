# Raw CAN: receive and transmit (design)

**Status: a design. The driver has no raw CAN today.** No type, function or command
sequence described here exists in the code. The lines of raw receive have been typed on
a real adapter with no bus attached, and each was answered as this document says (#12).
No frame has been received. Section 7 lists what was measured and what is still to
confirm, and section 9 says what each statement rests on. The Rust in this document is
illustrative.

Raw CAN means frames as they are on the bus (ISO 11898), without the ISO 15765-2
transport that `Adapter::can_request` uses. It is split in two:

- **Raw receive** (#12): listen-only monitoring. The adapter transmits nothing and does
  not acknowledge. It is the safe half, it is built first, and section 3 is written to be
  implemented from.
- **Raw transmit** (#11): a first-class capability with a guard of its own, because it
  removes the guarantee the read path gives. Sections 4 and 5.

Related: `docs/write-gate.md` designs how a write to a vehicle is performed. A raw
transmit whose payload is a write goes through that gate.

Sources: the OBDLink Family Reference and Programming Manual, revision F
(<https://www.obdlink.com/frpm/>), cited by section; `docs/driver.md`; and for the line
terminator, the design and the measurements in #86. What was measured for raw receive is
in a comment on #12, on an OBDLink EX (STN2232, firmware 5.13.1) with nothing connected
to its OBD plug.

## 1. The problem

The read-only guarantee of `obdkit-stn` rests on two things: `ReadRequest` is the only
path to the bus, and it admits only services on a list of read services
(`crates/obdkit-stn/src/request.rs`). The driver can keep that promise because on ISO
15765 with UDS, KWP2000 or OBD the first byte of a request is the service, and the
standards say which services read.

Raw transmit removes that guarantee by construction. Arbitrary bytes to an arbitrary
identifier can be any service of any protocol, a frame of a transport the driver does not
know, or periodic traffic that a control unit takes for another unit's. The driver cannot
judge a raw frame safe by its shape. So raw transmit needs a guard that does not pretend
to: an explicit statement by the caller of what may be sent, checked by the driver.

Raw receive has no such problem. It needs a different kind of care: that listening really
is silent, that the adapter's buffer does not overflow unnoticed, and that the stream is
stopped cleanly.

Why it is needed at all: some control units do not speak ISO 15765-2. The case that
drives this design is the Volvo P1 platform, whose diagnostics use Volvo's own framing on
29-bit CAN (public descriptions are cited in #4): every request is one 8 byte frame on
the identifier `000FFFFE`, with a length marker in byte 0, the control unit's address in
byte 1 and the service in byte 2, and each unit answers on an identifier of its own, in
several frames for a long answer, with no flow control. Reading such a unit takes raw
transmit and raw receive. Watching one takes raw receive only.

## 2. What both halves share

**Presets.** The manual's `STP` table (8.6) has ISO 11898 presets, where frames are not
treated as ISO 15765:

| Preset | Transceiver and pins | Bit rate | Identifier length for transmit |
| ------ | -------------------- | -------- | ------------------------------ |
| `STP 31` | High speed CAN, pins 6 and 14 | 500 kbps | 11-bit |
| `STP 32` | High speed CAN, pins 6 and 14 | 500 kbps | 29-bit |
| `STP 51` | Medium speed CAN, pins 3 and 11 | 125 kbps | 11-bit |
| `STP 52` | Medium speed CAN, pins 3 and 11 | 125 kbps | 29-bit |

- Each is described as "var DLC": a frame is as long as its data.
- "All CAN presets are configured to receive both 11-bit and 29-bit messages" (8.6). The
  identifier length of a preset is what it transmits with.
- On the Volvo P1 platform the high speed bus is 500 kbps on pins 6 and 14 and the low
  speed bus 125 kbps on pins 3 and 11 (#4), so presets 32 and 52 are the ones its
  diagnostics need.
- There is no ISO 11898 preset at 250 kbps. `STPBR` (8.6) changes the bit rate of the
  current protocol. It is left out of this design: a bit rate that is one more thing to
  get wrong belongs in a change of its own.
- Single wire CAN (presets 61 and 62) is not part of this design.
- An OBDLink EX accepts all four (#12). It describes them as
  `HS CAN (ISO 11898, 500K/11B)`, `HS CAN (ISO 11898, 500K/29B)`,
  `MS CAN (ISO 11898, 125K/11B)` and `MS CAN (ISO 11898, 125K/29B)`, in the order of the
  table.
- `STP` stores the preset (measured in #86 for preset 34). After raw CAN has been used,
  the stored preset is an ISO 11898 one until another is selected. What that means for
  an adapter that restarts is part of #97.

**Every line is terminated.** Raw CAN adds lines to what the driver writes, and they obey
the rule of #86 like every other line: once batched commands are on, a line is one
command, a `|` and the no-op `ATSS`, written by the channel, which refuses any other
shape. A restarted adapter has batched commands off and refuses a line with a `|` in it,
and no end of such a line is hex digits. The table in section 3 gives every line with its
ends.

**No setting the read path depends on is changed.** Initialisation sets echo off,
headers on, the length digit on, spaces off and CAN formatting on, and
`Adapter::can_request` depends on each. Raw CAN leaves them as they are. This matters
most for CAN formatting: with `ATCAF0` the adapter stops adding the length byte of a
single frame (7.2), and a read request sent in that state would be other bytes on the
bus than the ones `ReadRequest` checked. If the adapter turns out to need `ATCAF0` for
raw frames (section 7), then leaving raw CAN is a full `reinitialise`, never a single
command that sets it back.

**Raw CAN uses its own type for the protocol.** `Protocol` stays the list of ISO 15765
presets, and `can_request` keeps refusing to run without one. A raw preset is a
`RawProtocol`, which `can_request` does not accept.

## 3. Raw receive (#12)

### What it promises

- The adapter transmits nothing while listening: no frame, no acknowledgement, no flow
  control frame. The manual: monitoring mode 0 is "Receive only" with "no CAN ACKs", the default
  (8.8, `STCMM`), and "OBDLink never sends flow control frames while monitoring" (7.2,
  `ATCFC`).
- The caller gets only frames whose identifier it asked for, each a whole frame, or an
  error. A capture that lost frames to a full buffer is an error, not a shorter list.
- When the call returns, the adapter is out of monitoring and has proven that it did not
  restart.

What the manual does not settle about silence: whether an adapter in mode 0 can still
put an error flag on the bus when it sees a frame it cannot decode, for example at the
wrong bit rate. A CAN controller in a true listen-only mode cannot. That has to be seen
on the bench rig (#4) with a second interface watching, at the right and at a wrong bit
rate, before raw receive is used on a vehicle at a bit rate that is not known. Until
then: listen only at the bit rate the bus is known to use.

### Entering

Each row is one line, written with the terminator. The adapter has been initialised by
the driver (batched commands on, echo off, headers on, length digit on, spaces off).

| # | Line | Manual | What it does | Ends of the line, as a restarted adapter reads them |
| - | ---- | ------ | ------------ | --------------------------------------------------- |
| 1 | `STPC\|ATSS` | 8.6 | "Close current protocol." The adapter stops being a node that acknowledges, if an earlier request opened the bus. | With the `\|`: refused. `ATSS`: no-op. `TSS`, `SS`, `S`, the carriage return: `?`. The same holds for every row. |
| 2 | `STP 32\|ATSS` (or 31, 51, 52) | 8.6 | Selects the raw preset. "This command does not actually open the communication channel." | as row 1 |
| 3 | `STCMM 0\|ATSS` | 8.8 | Monitoring mode: receive only, no acknowledgements. It is the default, but "the default setting is controlled by PP 21", a programmable parameter, so it is set. (On the adapter tried, parameter 21 is at its default.) | as row 1 |
| 4 | `ATCM 00000000\|ATSS` (`ATCM 000` on an 11-bit preset) | 7.2 | CAN hardware filter mask: no bit is compared. | as row 1 |
| 5 | `ATCF 00000000\|ATSS` (`ATCF 000`) | 7.2 | CAN hardware filter pattern. With rows 4 and 5 the hardware filter passes every frame, and the pass filters of row 7 select. | as row 1 |
| 6 | `STFAC\|ATSS` | 8.10 | "Clear all filters": pass, block and flow control filters. | as row 1 |
| 7 | `STFPA 01200021, 1FFFFFFF\|ATSS`, one line for each filter | 8.10 | "Add a pass filter." Pattern and mask, eight digits each for a 29-bit identifier, three for an 11-bit one. | as row 1 |
| 8 | `STM 2000\|ATSS` | 8.9 | "Monitor OBD bus using current filters", for at most that many frames. | as row 1 |

The adapter answered every one of these lines `OK` and the `OK` of the terminator, on
presets 31 and 32, and after `ATWS` it echoed the monitoring line, a filter line and the
mode line and answered each `?` (#12).

Why each choice:

- **`STM`, not `STMA`.** "For CAN protocols, all messages will be treated as ISO 15765.
  To monitor raw CAN messages, use the STM command" (8.9, `STMA`). `STMA` also replaces
  the filters with "pass all" for as long as it runs (11.2). "The STM command uses the
  filters 'as-set': it does not modify them in any way."
- **An ISO 11898 preset.** "If the protocol is set to ISO 11898, all incoming frames are
  treated as ISO 11898 frames, and are sent straight through to the pass filters"
  (11.2). On an ISO 15765 preset a frame is first compared with the flow control filters
  and may be read as ISO 15765.
- **The hardware filter is set.** A frame "must first go through the CAN hardware
  filter" (11.2), which `STP` sets "depending on the protocol" (7.2, `ATCF`). The manual
  does not say what it is for an ISO 11898 preset, so rows 4 and 5 open it. `STMA` opens
  it itself and `STM` does not.
- **`STM` with a count.** The manual's advice for a batch: "use STMA n or STM n instead,
  which allow you to specify a finite number of messages (n) to capture before the batch
  continues" (16.1). With a count, the adapter leaves monitoring by itself when the count
  is reached, runs `ATSS` and prints its `OK`. The count is "any decimal number between
  1 and 32,767" (8.9).
- **No `STPO`.** `STM` and `STM n` enter monitoring on a closed protocol by
  themselves: with no bus they print nothing and wait, with no error and no prompt
  (#12). The manual's own monitoring example (14.0) also goes from `STP` and the filters
  straight to `STM`.

Ambiguous in the manual, to confirm on a bus:

- That a hardware filter mask of all zeros passes every frame of both identifier
  lengths.
- What `STM n` counts on a raw preset: frames, presumably ("the number of responses").
- Whether CAN formatting (`ATCAF1`, on since initialisation) changes how a frame is
  printed on an ISO 11898 preset. The manual describes it for ISO 15765: it omits PCI
  and padding bytes, though "ATH1 will override much of the ATCAF1 formatting". The
  design takes it that on an ISO 11898 preset with headers on every data byte of a frame
  is printed.

### What the adapter prints

No frame line of any kind has been seen from a real adapter by this project
(`docs/driver.md`, Status), so everything here about frame lines is unconfirmed. How a
stopped monitoring line ends is measured.

- A frame is one line: the identifier (three hex digits for 11-bit, eight for 29-bit),
  one digit with the data length code, and that many data bytes, with no spaces. For
  example `0120002180011223344556677` is identifier `01200021`, length 8 and eight data
  bytes. This is the format `docs/driver.md` describes under "Frame lines carry their
  own length", with two differences below.
- **Length 0 to 8.** A raw frame can have no data. The length digit is 0 to 8, where
  `CanFrame::parse_line` requires 1 to 8. How the adapter prints a remote frame is not
  in the manual. A line that does not read as a frame is an error.
- **Both identifier lengths can appear.** A pass filter is compared with the first bytes
  of a frame: "For 29-bit CAN, the first four bytes are CAN ID; for 11-bit CAN, the
  first two bytes are CAN ID" (8.10). An eight digit filter for `01200021` therefore
  also matches an 11-bit frame with identifier `120` whose data starts `00 21` (#47 is
  the same question for the read path). With the length digit on and whole bytes, an
  11-bit line has an even number of digits and a 29-bit line an odd number, and that
  decides how a line is read. Every frame is then compared on the host with the filters
  of the call, as an identifier of its own length. A frame that only the adapter's byte
  comparison let through is dropped and counted, not returned.
- **The end when stopped.** `STOPPED`, an empty line, `|OK`, an empty line and the
  prompt: `STOPPED\r\r|OK\r\r>`, starting about 14 ms after the stop character (#12).
  The batch goes on after `STOPPED`, so the `OK` of the terminator follows it. The driver
  requires that `OK`: it is the proof, in the reply to the monitoring line itself, that
  the adapter which monitored is the one the driver set up. `STOPPED` with no `OK` after
  it is an error.
- **The end when the count is reached.** Not seen, since it needs frames. The adapter
  is expected to print an empty line, then `|OK`, then the prompt, as for a request in
  a batch. The `OK` is required here as well.
- **Times.** The adapter prints no time. The driver stamps each frame with the time the
  host read its line, measured from the start of the call. That is later than the frame
  by the serial and USB delays, and frames read in one burst get nearly the same time.

The channel reads a reply up to the prompt today. Raw receive needs it to hand over
lines as they arrive, with the same scanning for a restart banner as any reply.

### Stopping, and what a character does during monitoring

The manual (8.9): "To manually stop monitoring, send any single character or carriage
return, then wait for the 'STOPPED' message and command prompt. That character will not
be printed and will be discarded without affecting subsequent commands." And (9.0)
`STOPPED`: "A character received on UART interrupted the execution of an OBD command.
The current version of firmware ignores line feed characters (0x0A)".

The call ends in one of three ways:

1. **The frame limit is reached.** The adapter leaves monitoring by itself. Nothing is
   written.
2. **The time limit is reached first.** The host writes exactly one space (0x20) and
   nothing else, then reads until the prompt, for at most two seconds. Frames that were
   on their way are still read and returned.
3. **A fault message or a restart** (below).

Measured with no bus (#12):

- One space stops monitoring. The reply is `STOPPED`, the `|OK` of the terminator and
  the prompt, and the space is discarded.
- A space at an idle prompt prints nothing and changes nothing: the next line is
  answered as usual.
- A line feed does not stop monitoring.
- A carriage return during monitoring stops it and is discarded. Monitoring does not
  start again.

Why a space, and never a carriage return:

- The adapter may reach its count at the moment the host gives up. The character then
  arrives at an idle prompt. A space there does nothing. A carriage return at an idle
  prompt repeats the last command (6.0), which is the monitoring line. That a carriage
  return is harmless while the adapter monitors does not help, because the host cannot
  know which of the two states its character will meet. The race itself has not been
  produced on the adapter.
- A restarted adapter does nothing with a space either.
- It is the character the channel's resynchronisation already uses to interrupt a
  running command.

Nothing else is written to the adapter while it monitors. The call borrows the adapter
for its whole length.

### Leaving

After the monitoring line has ended, by itself or stopped, each of these is one line
with the terminator:

| # | Line | Manual | What it does |
| - | ---- | ------ | ------------ |
| 1 | `STFAC\|ATSS` | 8.10 | Clears the pass filters. |
| 2 | `ATCRA\|ATSS` | 7.2 | With no parameter: "reset the CAN hardware filter to its default state", in which `STP` sets it again. |
| 3 | `STPC\|ATSS` | 8.6 | Closes the protocol. |
| 4 | `STP nn\|ATSS` | 8.6 | Only if an ISO 15765 protocol was selected before the call: selects it again, so the stored preset is the one the caller chose. |

- The reply to each of these lines must end with the `OK` of `ATSS`, like every reply,
  and so must the reply to the monitoring line. A restarted adapter echoes a line and
  cannot print that `OK`. The frames are returned only after the whole leaving sequence
  has succeeded.
- The adapter accepted each of these lines, and a request on preset 33 afterwards
  behaved as before: `CAN ERROR` and the terminator's `OK`, with no bus (#12).
- The target setup of the read path is forgotten, so the next `can_request` sets its
  target up afresh, filters included.
- If no protocol was selected before, none is selected after, and `can_request` refuses
  as it does today until `set_protocol` is called.
- If leaving fails, the call returns the error and the driver is in the state any failed
  command leaves it in: resynchronise before the next command, set up afresh. A program
  that dies while the adapter monitors leaves it streaming. The next `Adapter::open`
  finds it so and stops it, as `docs/driver.md` describes under "Resynchronising".

### Filters and limits

- A filter is a pattern and a mask over the identifier: `STFPA pattern, mask`, "MSB
  first", both the same length (8.10). The driver sends eight digits each for 29-bit
  identifiers and three for 11-bit ones (the manual: an odd number of digits gets a
  leading zero, so `7E8, 7FF` is `07E8, 07FF`).
- For a 29-bit identifier "the first 3 bits ... should be don't care (0s in mask) and/or
  0s in pattern" (8.10). An identifier is at most `1FFFFFFF`, so the pattern's first
  three bits are always 0.
- The filter covers the identifier only. The manual allows a fifth byte, which would
  reach the first data byte. It is left out: the host can select on data, and every
  filter the adapter holds costs it memory.
- **How many.** Each filter "dynamically allocates a block of RAM", shared with the
  buffer for messages, and a filter that does not fit is answered `OUT OF MEMORY`
  (8.10). The manual gives no number. The design allows 1 to 8 filters in a call and
  treats `OUT OF MEMORY` as an error that ends the call (after the leaving sequence).
  An OBDLink EX took 16 filters with an empty message buffer, and `OUT OF MEMORY` did
  not appear (#12). How many fit while the buffer holds messages is not known, so the
  limit stays at 8.
- **Everything.** A filter with an all-zero mask passes every frame. It is allowed, as
  an explicit constructor, because finding out which identifiers a bus uses (#90) needs
  it. It will overflow on a busy bus at the default serial rate, see below.
- **Frames.** 1 to 32767, the range of `STM n`.
- **Time.** 1 ms to 10 minutes. The limit is the host's.

### Buffer overflow

`BUFFER FULL` (9.0): "The IC ran out of memory to store incoming OBD messages ...
consider increasing UART baud rate, turning off headers and spaces, or use OBD message
filters." Section 16.1 counts it among the ways monitoring ends ("terminated
automatically (BUFFER FULL)").

- The arithmetic. At 115200 baud the serial line carries 11520 characters a second. A
  29-bit frame of eight bytes is a line of 26 characters with its carriage return, an
  11-bit one 21. So the adapter can deliver about 440 29-bit frames or 550 11-bit frames
  a second. A 500 kbps bus can carry several thousand frames a second and a 125 kbps
  bus about a thousand. Unfiltered monitoring of a busy bus overflows at this serial
  rate. Filters are what make raw receive work, and a higher serial rate (#14) is what
  makes wide filters work.
- `BUFFER FULL` anywhere in the output is `Error::Fault` with `Fault::BufferFull`. No
  frames are returned: frames were lost, and a capture with a hole in an unknown place
  is not evidence of what was on the bus. The error is how the caller learns to narrow
  the filters. Decision R1 is whether to return the frames up to the overflow as well.
- Taken from 16.1 and not confirmed: that the adapter leaves monitoring and prints a
  prompt after `BUFFER FULL`. If it goes on streaming, the driver stops it with the
  space, as for a time limit.
- `<RX ERROR` (9.0: "CAN peripheral detected an error in the received message. Incorrect
  baud rate is the most likely cause") is `Fault::RxError` and ends the call the same
  way. It is the sign of a wrong bit rate.

### Is every frame of a long message seen?

- On an ISO 11898 preset every frame is a frame: the first frame, the consecutive frames
  and the flow control frames of an ISO 15765-2 exchange between two other nodes are
  each printed as they are, if the filters pass their identifiers. Nothing is
  reassembled (`STCSEGR` is off by default, 8.8, and the driver never turns it on).
- A frame is missed only if the buffer overflows, which is an error, or if a filter
  excludes it. To see both sides of an exchange, the filters must cover the request and
  the response identifiers.
- This is what the manual's flowchart says (11.2). It is the point #12 asks to have
  checked, and it needs a bus with a multi-frame exchange on it (section 7).

### Public interface

In the style of the crate: a method on `Adapter` that takes typed values, returns
`Result`, and returns nothing partial.

```rust
/// A raw CAN (ISO 11898) preset: transceiver, bit rate, and the identifier length the
/// preset transmits with. Not a `Protocol`: `can_request` does not accept it.
pub enum RawProtocol {
    HsCan500Kbps11Bit,   // STP 31
    HsCan500Kbps29Bit,   // STP 32
    MsCan125Kbps11Bit,   // STP 51
    MsCan125Kbps29Bit,   // STP 52
}

impl RawProtocol {
    pub fn preset(self) -> u8;
    pub fn id_bits(self) -> IdBits;
}

/// Which identifiers to let through: those equal to `pattern` in the bits set in `mask`.
pub struct IdFilter { /* pattern: CanId, mask: u32 */ }

impl IdFilter {
    /// One identifier.
    pub fn exactly(id: CanId) -> IdFilter;
    /// Refused if the mask has bits outside the identifier's length, or the pattern has
    /// bits outside the mask.
    pub fn masked(pattern: CanId, mask: u32) -> Result<IdFilter>;
    /// Every identifier of that length. Overflows on a busy bus.
    pub fn everything(bits: IdBits) -> IdFilter;
    pub fn accepts(&self, id: CanId) -> bool;
}

/// What to listen to. Refused when built: no filter, more than 8, or a filter whose
/// identifier length is not the protocol's.
pub struct Listen { /* protocol: RawProtocol, filters: Vec<IdFilter> */ }

impl Listen {
    pub fn new(protocol: RawProtocol, filters: &[IdFilter]) -> Result<Listen>;
}

/// When to stop. Refused when built: frames outside 1 to 32767, a time outside 1 ms to
/// 10 minutes.
pub struct ListenLimits { /* frames: u16, time: Duration */ }

/// A frame as it was on the bus.
pub struct RawFrame {
    pub id: CanId,          // carries its own length, 11 or 29 bits
    pub data: Vec<u8>,      // 0 to 8 bytes
    pub at: Duration,       // when the host read the line, from the start of the call
}

pub struct Capture {
    pub frames: Vec<RawFrame>,
    pub ended: Ended,
    /// Frames the adapter printed whose identifier no filter of the call accepts.
    pub dropped: usize,
}

pub enum Ended { FrameLimit, TimeLimit }

impl Adapter {
    /// Listens without transmitting and without acknowledging, and returns the frames
    /// whose identifiers the filters accept.
    pub fn listen(&mut self, listen: &Listen, limits: ListenLimits) -> Result<Capture>;
}
```

What the shapes hold:

- **Nothing here transmits.** `listen` takes no bytes and no identifier to send to. The
  only things the caller chooses that reach the adapter are a preset number from four,
  patterns and masks that are hex digits by construction, and a count. The lines are
  built by the driver and written by the channel under its shape rule.
- **It does not widen what can be sent.** `ReadRequest`, `CanTarget` and `can_request`
  are untouched. `RawProtocol` is not a `Protocol`, so no read request can be sent on a
  raw preset. `link` and `channel` stay private.
- **Bounded.** There is no call that listens without a limit, so there is no state in
  which the adapter is left monitoring by a caller that forgot to stop it.
- **No partial data.** An error returns no frames.

Errors, all existing variants:

| Situation | Error |
| --------- | ----- |
| `BUFFER FULL`, `<RX ERROR`, `OUT OF MEMORY` for a filter, or any other fault message | `Error::Fault` with the fault |
| A line that is not a frame: not hex, a length digit above 8, a number of bytes that differs from the digit | `Error::Reassembly`, as for a frame line of a request |
| The reply ends without the terminator's `OK`: `STOPPED` and then the prompt, or neither | `Error::UnexpectedReply` |
| No prompt within two seconds of the stop character | `Error::Timeout` |
| A restart banner or an echoed line, at any point | `Error::AdapterReset` |
| The adapter is not ready (an earlier restart) | `Error::AdapterReset`, before anything is written |

Frame lines of a capture are data from a vehicle. The errors above quote lines today
(#94). A capture belongs under `local/captures/` and is not printed by default.

### Tests

- The lines: for every `Listen` the type can express, every line written has the
  terminator, and the model of a restarted adapter in `api_guarantees.rs` transmits
  nothing for any end of any of them.
- On the simulated adapter, a restart at every byte of every line of entering and
  leaving, and during monitoring: nothing is transmitted, and the call ends in
  `Error::AdapterReset` with no frames.
- Each way of ending: count reached, time reached with frames still arriving, time
  reached at the moment the count is reached (the space arrives at an idle prompt),
  `BUFFER FULL` with and without a prompt after it, `<RX ERROR`. `STOPPED` with no `OK`
  after it is an error with no frames.
- Frames of the other identifier length that the adapter's filter lets through are
  dropped and counted. A line that lost characters is an error.
- After `listen`, a `can_request` sets its target up afresh and behaves as before. With
  no protocol selected before, it is refused.
- The exhaustive tests of the read path still pass unchanged: no new way to transmit
  exists.

## 4. Raw transmit (#11)

Raw transmit is a first-class capability: part of the driver's public interface, usable
without a build switch. Its guard is that nothing is sent unless the caller has
sanctioned it, explicitly, for this session.

### The sanction

A **sanction** is a value the caller builds that names:

- the raw protocol, which fixes the transceiver, the bit rate and the identifier length.
  There is no default and no automatic selection. The driver never starts a protocol
  search, which transmits on several buses and at several bit rates;
- the identifiers that may be transmitted on;
- the identifiers answers are expected from (the pass filters);
- for each transmit identifier, what may be sent to it: a framing with a read list, or
  byte patterns (section 5).

The sanction is per session. Starting a raw session takes the sanction and borrows the
adapter, the session ends when the borrow does, and nothing is stored. A frame to an
identifier that is not in the sanction, on a protocol other than the sanction's, or with
bytes the sanction does not cover, is refused before anything is written.

Said plainly, because the difference matters:

- A raw transmit of a **read** payload still needs the sanction. The driver cannot prove
  that the bytes are a read. Where it knows the framing it can check the service byte
  against that framing's read list, but the list comes from descriptions of one
  manufacturer's protocol, not from a standard. The sanction is the caller saying: on
  this bus, these identifiers carry this framing.
- A raw transmit of a **write** payload is a write. It is not sent through the raw
  session at all. It goes through the gate in `docs/write-gate.md`, whose executor is
  the only code that sends it, and the gate's plan is the sanction for it.

### How a frame is sent

The manual's raw transmit is a line of hex digits on an ISO 11898 preset, with the
identifier from `ATSH`. The rule of #86 rules that out: a line of hex digits cannot be
terminated. The driver sends a raw frame the way it sends every request:

```
STPX h:000FFFFE, d:0011223344556677|ATSS
```

- `STPX` (8.6): "Transmit arbitrary message on OBD bus", with the identifier in `h:` and
  the data in `d:`. The identifier travels in the same line as the data.
- The line has the terminator, so no end of it is hex digits, and a restarted adapter
  refuses it whole. The reply must end with the `OK` of `ATSS`.
- One frame is 1 to 8 data bytes. The driver never sends more than 8 in one `STPX` on a
  raw preset: with more, the adapter would segment by a rule of its own ("Raw CAN:
  Messages are split into frames and sent without PCI bytes", 8.8). A message of several
  frames is several lines, each built by the host under the framing's rules.
- `ATSH` is set to the same identifier in the session's setup, although nothing
  transmitted depends on it, so that a line which lost its beginning on the way and is
  run as hex digits goes to the same identifier (the reasoning of `docs/driver.md`,
  "Per-target setup").
- Answers are the frames that pass the session's pass filters before the adapter stops
  listening (`STPTO`). They are read as in section 3, and a long answer is put together
  by the host.
- Sending makes the adapter a normal node: it acknowledges frames while the protocol is
  open. Ending the session closes the protocol.

What the manual does not settle, to confirm before a vehicle:

- That `STPX` on an ISO 11898 preset puts exactly the given bytes in one frame of
  exactly that length, with CAN formatting on. If the adapter adds a length byte or
  padding there, the frame is not the one that was sanctioned. This cannot be seen
  without a bus: it needs the bench rig (#4) with a second interface.
- What the adapter waits for after a raw frame, and whether adaptive timing applies.
- Whether a pass filter is needed for the answers at all on a raw preset after a
  transmit, or whether automatic filtering interferes.
- How long a line takes (about 15 ms, #83) against what a framing allows between the
  frames of one message.

### Bit rate safety

Transmitting at the wrong bit rate puts error frames on the bus and disturbs every unit
on it. So:

- Nothing is transmitted until a `RawProtocol` has been named in a sanction. There is no
  way to transmit "on whatever is selected".
- Before the first frame of a session the driver listens (section 3) on that preset for
  a short time and goes on only if it heard at least one whole frame and no `<RX ERROR`.
  A bus that is heard at that bit rate is a bus at that bit rate. A silent bus proves
  nothing, and the session then refuses to transmit unless the sanction says that the
  bus is known to be quiet (a bench with one silent control unit). Decision R5.

### Interface sketch

```rust
/// What the caller has sanctioned for one raw session. No Default, no Deserialize.
pub struct RawSanction { /* protocol, transmit entries, receive filters */ }

impl RawSanction {
    pub fn new(protocol: RawProtocol) -> RawSanction;
    /// Frames of a known framing whose service is on that framing's read list.
    pub fn reads(self, id: CanId, framing: Framing) -> Result<RawSanction>;
    /// Frames whose first bytes equal one of the patterns. Named for what it is.
    pub fn unclassified(self, id: CanId, patterns: &[BytePattern]) -> Result<RawSanction>;
    pub fn answers_from(self, filter: IdFilter) -> Result<RawSanction>;
}

impl Adapter {
    pub fn raw_session(&mut self, sanction: RawSanction) -> Result<RawSession<'_>>;
}

impl RawSession<'_> {
    /// Sends one frame and returns the frames heard until the adapter stops listening.
    /// Refused unless the sanction covers the identifier and the bytes.
    pub fn exchange(&mut self, id: CanId, data: &[u8]) -> Result<Vec<RawFrame>>;
}
```

## 5. Framings: telling a read from a write on raw CAN

A **framing** is the driver's knowledge of one manufacturer's protocol on raw CAN: where
the service byte is in a frame, which services read, and how a long message is split.
It is to a raw frame what the read-only list is to a `ReadRequest`.

- The first framing is the Volvo P1 one. From the public descriptions cited in #4, byte
  0 of a request carries a marker and a length, byte 1 the control unit's address, byte
  2 the service, and a positive answer is the service plus 0x40. The same sources list
  services that read (data by identifier, data blocks, trouble codes) and services that
  do not (clear trouble codes, security access, write data block, input/output control,
  routines, starting periodic transmission).
- A framing's read list is written out in the code with its provenance, and pinned by a
  test of the kind `exactly_these_services_are_accepted` is for `ReadRequest`. A
  service that is not known to read is not on it.
- Some reads are refused although the service reads: a block that holds an immobiliser
  code is on the "never" list of `docs/write-gate.md`.
- Everything not on the read list is a write for the purposes of the gate: it is built
  by an operation, previewed, and sent by the gate's executor.
- `unclassified` is for a bus where no framing is known, on a bench: the caller lists
  byte patterns, and the session sends only frames that match one. It gives no
  protection beyond "exactly what was listed", and its name says so. Decision R4 is
  whether it exists at all outside test builds.

None of the P1 framing has been seen on a vehicle by this project. Raw receive is the
tool to see it with: a capture of the identifiers in use and of a known tool's exchange,
kept under `local/captures/`, is the observed trace that the provenance rules of the
write gate (G7) ask for, and the source for record-and-replay fixtures from a vehicle
once the scrubbing of frames is settled (#81).

## 6. What the simulated adapter needs

Design only: `sim.rs` is being rewritten for #86, and nothing here is written against
its present form. It stays written from the manual and the measurements and shares no
code with the driver.

For raw receive:

- The ISO 11898 presets, with the rule that every frame goes to the pass filters and is
  printed whole, length 0 to 8.
- `STCMM`, with a bus model that records whether the adapter acknowledged, so a test
  can assert that it did not.
- `ATCM`, `ATCF` and `ATCRA` for the hardware filter, and `STFPA` compared with the
  first bytes of a frame, so that a frame of the other identifier length passes when its
  bytes fit.
- `STM` with and without a count: traffic injected by the test with times on the link's
  clock, lines printed as frames arrive, the count ending monitoring and the batch
  going on, a space or a carriage return stopping it with `STOPPED` and the `OK` of
  the terminator after it, the character discarded, a line feed ignored, a space ignored
  at an idle prompt and a carriage return at an idle prompt repeating the last line.
- A serial rate and a buffer size, so that injected traffic faster than the line
  produces `BUFFER FULL`. Both ways of ending after it (a prompt, or streaming on) as a
  setting, since the manual does not settle it.
- A setting that leaves the `OK` out after `STOPPED`, which the real adapter does not
  do, so a test can show that the driver refuses such a reply.
- `OUT OF MEMORY` after a set number of filters.
- A restart during monitoring: the stream ends, the banner is printed, echo is on.

For raw transmit:

- `STPX` on an ISO 11898 preset: one frame with the given bytes and length on the
  simulated bus, the adapter acknowledging while the protocol is open.
- Control units that answer raw frames on other identifiers, in several frames without
  flow control, so a framing can be tested end to end.
- A setting for each open question of section 4 (a length byte added or not), so the
  driver's result under either is pinned.

## 7. What to confirm

### Measured on the adapter, with nothing connected to its OBD plug

On an OBDLink EX (STN2232, firmware 5.13.1) after the driver's initialisation (batched
commands on, echo off). The replies are in a comment on #12. "OK, OK" is the reply
`OK\r\r|OK\r\r>`.

The presets and the setup lines are accepted:

```
STPC|ATSS                              OK, OK
STP 32|ATSS, then STPRS|ATSS           OK, OK, then HS CAN (ISO 11898, 500K/29B)
STP 31|ATSS, then STPRS|ATSS           OK, OK, then HS CAN (ISO 11898, 500K/11B)
STP 51|ATSS, then STPRS|ATSS           OK, OK, then MS CAN (ISO 11898, 125K/11B)
STP 52|ATSS, then STPRS|ATSS           OK, OK, then MS CAN (ISO 11898, 125K/29B)
on preset 32:
STCMM 0|ATSS                           OK, OK
ATCM 00000000|ATSS                     OK, OK
ATCF 00000000|ATSS                     OK, OK
STFAC|ATSS                             OK, OK
STFPA 01200021, 1FFFFFFF|ATSS          OK, OK
STFPA 00000000, 00000000|ATSS          OK, OK      (an all-zero mask is accepted)
on preset 31:
ATCM 000|ATSS                          OK, OK
ATCF 000|ATSS                          OK, OK
STFAC|ATSS                             OK, OK
STFPA 7E8, 7FF|ATSS                    OK, OK
ATPPS|ATSS                             every parameter at its default, 00 and 21 among them
```

Monitoring with no bus, on preset 32 with the filter `01200021, 1FFFFFFF`:

```
STM|ATSS                               nothing for 2 s: no error, no prompt
  then one space                       STOPPED, |OK and the prompt, starting 14 ms after the space
ATCS|ATSS                              T:00 R:00   (nothing was sent)
STM 1|ATSS, one space after 2 s        nothing for 2 s, then STOPPED, |OK
STM|ATSS, a line feed after 1 s        nothing
  then one space                       STOPPED, |OK
STM|ATSS, a carriage return after 1 s  STOPPED, |OK, then nothing for 3 s: monitoring did not start again
STM|ATSS, one space after 1 s          STOPPED, |OK
  a second space at the prompt         nothing
ATSS|ATSS                              OK, OK
```

Leaving, and the read path afterwards:

```
STFAC|ATSS                             OK, OK
ATCRA|ATSS                             OK, OK      (accepted with no parameter)
STPC|ATSS                              OK, OK
STP 33|ATSS                            OK, OK
STPX h:7DF, d:0100|ATSS                CAN ERROR, OK
```

How many filters fit, on preset 32 after `STFAC|ATSS`: sixteen lines
`STFPA 012000xx, 1FFFFFFF|ATSS`, with xx from 20 to 2F, were each answered OK, OK.
`OUT OF MEMORY` did not appear.

A restarted adapter (after `ATWS`: echo on, batched commands off):

```
STM|ATSS                               echoed, ?
STM 5|ATSS                             echoed, ?
STFPA 01200021, 1FFFFFFF|ATSS          echoed, ?
STCMM 0|ATSS                           echoed, ?
```

The sweep of #86 with the monitoring line: `ATZ`, a wait of 600 to 1000 ms in steps of
1 ms, then `STM|ATSS`, with preset 32 stored. A trial may end in no reply, in `?`, or in
`OK` if the adapter reads only the end `ATSS`, which does nothing. It must never leave
the adapter monitoring. In 401 trials the line was dropped whole 267 times and echoed
whole and answered `?` 134 times. No trial read part of the line, so `OK` did not occur
and the ends of this line were not exercised (the ends of a terminated line were seen
answered `?` in #86), and the adapter was never left monitoring.

### Still to try on the adapter, with nothing connected to its OBD plug

Each line is typed after the driver's initialisation, and the raw bytes of the reply are
kept. With no bus a transmitted frame ends in `CAN ERROR`, which is how a transmission
shows.

Raw transmit is accepted (not run). These lines make the adapter try to transmit, so run
them only with nothing on the plug. The data is all zeros and means nothing. After the
driver's initialisation, on preset 32:

```
ATSH 000FFFFE|ATSS                              OK, OK
STPX h:000FFFFE, d:0000000000000000|ATSS        CAN ERROR, OK
STPX h:000FFFFE, d:00|ATSS                      CAN ERROR, OK   (a frame of one byte)
STPX h:7E0, d:00|ATSS                           record: an 11-bit identifier on a 29-bit preset
STPX h:000FFFFE, d:000000000000000000|ATSS      record: nine bytes (the driver never sends this)
ATCS|ATSS                                       record the counts
STPC|ATSS                                       OK, OK
```

### On a bus (the bench rig, #4), before a vehicle

- The format of a frame line on an ISO 11898 preset with headers on, the length digit on
  and CAN formatting on: 11-bit and 29-bit, lengths 0 to 8, and a remote frame.
- That monitoring in mode 0 is silent: a second interface sees no acknowledgement from
  the adapter and no error flag, at the right bit rate and at a wrong one.
- That an all-zero hardware filter mask passes both identifier lengths, and which
  frames a pass filter lets through, including frames of the other length.
- What `STM n` counts, and what the end of the reply looks like when the count is
  reached.
- Whether a carriage return that arrives just as the count is reached repeats the
  monitoring line. The driver never sends one.
- `BUFFER FULL`: traffic faster than the serial line, what the adapter prints and
  whether it returns to the prompt. Also how many filters fit while the buffer holds
  messages.
- A restart during monitoring, and a restarting adapter that reads part of the
  monitoring line.
- Every frame of a multi-frame exchange between two other nodes is printed, flow
  control frames included.
- For raw transmit: the frame `STPX` puts on the bus on an ISO 11898 preset (bytes and
  length), what the adapter waits for afterwards, and the answers.

### On a vehicle

- Which identifiers a bus carries, at which rate, and so which filters keep a capture
  below the serial rate.
- The Volvo P1 framing as described in section 5.

## 8. Decisions for the owner

Decided: raw receive is built first and on its own; raw transmit is first-class and
guarded by a per-session sanction; the protocol is always chosen, never searched for.
Still open, each with options and a recommendation:

**R1. A capture that overflowed: error only, or the frames up to the overflow as well?**
Options: (a) an error and no frames, as in section 3; (b) an error that carries the
frames received before `BUFFER FULL`, for the caller to use knowing they are incomplete.
Recommendation: (a). The crate returns nothing partial anywhere else, and a trace with a
hole is the wrong thing to build an operation's evidence on. Revisit if narrowing
filters proves impractical on a real bus.

**R2. The shape of the transmit sanction.**
Options: (a) per identifier: anything may be sent to a sanctioned identifier; (b) per
identifier and framing: only frames the framing's read list accepts, with writes going
through the gate; (c) per identifier and byte pattern: only frames that match a listed
pattern; (d) (b) for known framings and (c), under the name `unclassified`, for buses
with none.
Recommendation: (d), with `unclassified` kept to patterns the caller writes out in
full. (a) turns one sanctioned identifier into a general write interface: on the Volvo
P1 platform every request to every unit goes to the same identifier, so (a) would
sanction everything at once.

**R3. Per session, or persisted?**
Options: (a) the sanction lives only as long as the session and is built by the calling
code each time; (b) a file under `local/` lists sanctions per vehicle, and the tool
loads the one for the VIN it reads; (c) (a) in the library and (b) in the command-line
tool.
Recommendation: (c). The library should not read a sanction from disk: a file that
grants transmission is easy to leave behind. The tool needs somewhere to keep what the
owner has decided for a car, and `local/vehicles.yaml` is where the car is already
described.

**R4. Does a raw transmit of a payload that is not a read always go through the write
gate?**
Options: (a) always: the raw session refuses anything a framing does not know as a read,
and `unclassified` exists only in test builds and for the bench rig's fake control unit;
(b) always for known framings, with `unclassified` available on any bus to a caller who
asks for it by name; (c) the gate is for operations with a plan, and the raw session may
send any sanctioned frame.
Recommendation: (a) for anything connected to a vehicle. Exploring an unknown control
unit by sending it frames is how a unit gets changed by accident, and raw receive
already covers exploring by watching. (b) for the bench.

**R5. Bit rate safety: what must be true before the first frame of a session is sent?**
Options: (a) a protocol named in the sanction, nothing more; (b) (a), and the bus heard
at that bit rate first, with an explicit override for a bus known to be quiet; (c) (b)
with no override: a silent bus is never transmitted on.
Recommendation: (b). It costs a fraction of a second per session and catches the
mistake that disturbs a whole bus. (c) would rule out a bench with one control unit
that speaks only when spoken to.

**R6. Which raw presets the first build offers.**
Options: (a) all four of section 2; (b) only the 29-bit ones, 32 and 52, which the
driving case needs; (c) (a) plus other bit rates through `STPBR`.
Recommendation: (a) for raw receive, where a wrong choice costs nothing but an empty
capture, and (b) for raw transmit until a second case exists. Not (c) yet.

## 9. Status

- Nothing in this document is implemented, and none of it has run against the simulated
  adapter, a bench or a vehicle.
- Sent to a real adapter with no bus (an OBDLink EX, firmware 5.13.1, #12): the ISO
  11898 presets 31, 32, 51 and 52; every line of entering and leaving raw receive;
  `STM` and `STM n` entering monitoring on a closed protocol; stopping with a space,
  with the terminator's `OK` after `STOPPED`; a line feed, a carriage return and a space
  at an idle prompt; 16 pass filters; the error counters at zero after monitoring; the
  read path behaving as before afterwards; and a restarted adapter refusing each of the
  lines, with the sweep after `ATZ`. All of it matched this document.
- Still needing a bus: the format of a frame line, that mode 0 is silent on a live bus,
  what an all-zero hardware filter mask passes, what `STM n` counts and how its reply
  ends, `BUFFER FULL`, and that every frame of a multi-frame exchange is printed.
- Not sent to an adapter: the raw transmit lines of section 7. `STPX` on ISO 15765
  presets has been (`docs/driver.md`).
- The terminated line is the mechanism of #86, measured on a real OBDLink EX (firmware
  5.13.1) with no bus. This design assumes it and adds no line that is outside it.
- The format of a frame line is the driver's reading of the manual and has never been
  seen from a real adapter, for any protocol.
- The serial arithmetic in section 3 is computed, not measured.
- The Volvo P1 framing is from public descriptions (#4). The bus speeds and pins are
  from the same sources.
