# Raw CAN: receive and transmit

Raw CAN means frames as they are on the bus (ISO 11898), without the ISO 15765-2
transport that `Adapter::can_request` uses. It has two halves:

- **Raw receive** is built: `Adapter::listen`. Its description, its line sequences and
  its status are in `docs/driver.md` ("Listening on a raw preset"), which is the one
  source for it. Section 3 here only points there and adds the manual's sections.
- **Raw transmit** (#11) is not built. Sections 4 to 6 are its design. Nothing in the
  driver can send a raw frame, and no raw transmit line has been sent to an adapter.

Related: `docs/write-gate.md` designs how a write to a vehicle is performed. A raw
payload that is not a read goes through that gate.

Sources: the OBDLink Family Reference and Programming Manual, revision F
(<https://www.obdlink.com/frpm/>), cited by section; `docs/driver.md`; the measurements
in #86 and #12, made on an OBDLink EX (STN2232, firmware 5.13.1) with nothing connected
to its OBD plug. The Rust in this document is illustrative.

## 1. The problem

The read-only guarantee of `obdkit-stn` rests on two things: `ReadRequest` is the only
way to send, and it admits only services on a list of read services
(`crates/obdkit-stn/src/request.rs`). The driver can keep that promise because on ISO
15765 with UDS, KWP2000 or OBD the first byte of a request is the service, and the
standards say which services read.

Raw transmit removes that guarantee by construction. Arbitrary bytes to an arbitrary
identifier can be any service of any protocol, a frame of a transport the driver does not
know, or periodic traffic that a control unit takes for another unit's. The driver cannot
judge a raw frame safe by its shape. So raw transmit needs a guard that does not pretend
to: an explicit statement by the caller of what may be sent, checked by the driver.

Why it is needed at all: some control units do not speak ISO 15765-2. The first case is
the Volvo P1 platform, whose diagnostics use Volvo's own framing on 29-bit CAN (public
descriptions are cited in #4 and in section 5): every request is one 8 byte frame on the
identifier `000FFFFE`, with a length marker in byte 0, the control unit's address in
byte 1 and the service in byte 2, and each unit answers on an identifier of its own, in
several frames for a long answer, with no flow control. Reading such a unit takes raw
transmit. Watching one takes `Adapter::listen` only.

## 2. What both halves share

**Presets.** The manual's `STP` table (8.6) has four ISO 11898 presets, where frames are
not treated as ISO 15765. They are `RawProtocol` in the driver, and an OBDLink EX
accepts each:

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
- Other bit rates and single wire CAN are not part of this (#114).
- `STP` stores its preset in the adapter, and a restarted adapter comes back on the
  stored preset. So raw CAN is only entered with a `Protocol` selected, and leaving
  selects that protocol again, which stores it. While the adapter is on a raw preset the
  stored preset is the raw one (`docs/driver.md`, "The stored preset", and #97).

**Every line is terminated.** Raw CAN lines obey the rule every line of the driver obeys
(`docs/driver.md`, "Line tails and the terminator"): a line is one command, a `|` and the
no-op `ATSS`, written by the channel, which refuses any other shape. A restarted adapter
refuses a line with a `|` in it, and no end of such a line is hex digits.

**Characters lost from the middle of a line** are outside that rule (#100), and a raw
frame is exposed to it like a request: a transmit line that loses two digits of its data
is another frame, one byte shorter, to the same identifier.

**No setting the read path depends on is changed without being put back.**
Initialisation sets echo off, headers on, the length digit on, spaces off and CAN
formatting on, and `Adapter::can_request` depends on each. Raw CAN leaves them as they
are. This matters most for CAN formatting: with `ATCAF0` the adapter stops adding the
length byte of a single frame (7.2), and a read request sent in that state would be other
bytes on the bus than the ones `ReadRequest` checked. If raw frames turn out to need
`ATCAF0` (sections 4 and 7), then leaving raw CAN is a full `reinitialise`, never a
single command that sets it back.

**Raw CAN has its own type for the protocol.** `Protocol` is the list of ISO 15765
presets, and `can_request` runs only with one selected. A raw preset is a `RawProtocol`,
which `can_request` does not accept.

## 3. Raw receive

`Adapter::listen` is described in `docs/driver.md`, "Listening on a raw preset": the
lines for entering and leaving, how it is stopped, what the adapter prints, the limits,
overflow, the stored preset, and its tests. In short, as built:

- A `Protocol` must be selected first. Leaving selects it again.
- One to eight filters, 1 to 32767 frames, 100 ms to 10 minutes.
- A frame that no filter of the call accepts, or one with an identifier of the other
  length, fails the whole call (#113 is open on whether to drop such frames).
- A fault message (`BUFFER FULL`, `<RX ERROR`, `OUT OF MEMORY`) is an error with no
  frames, and the adapter is stopped 200 ms after it if it has not ended by itself.
- The reply to the monitoring line must end with the `OK` of the terminator, after
  `STOPPED` as well. That the adapter prints it there is known for firmware 5.13.1.
- An unconfirmed leave makes the driver refuse everything until `reinitialise`.

The manual sections behind it:

| Subject | Section |
| ------- | ------- |
| The presets, `STPC`, "does not actually open the communication channel" | 8.6 |
| `STCMM`: mode 0 is "Receive only" with "no CAN ACKs", the default, set by programmable parameter 21. Mode 2 is "Receive all frames, including frames with errors" | 8.8 |
| `STM` and `STMA`, the count, stopping with a character, `STOPPED` | 8.9, 9.0 |
| `STFAC`, `STFPA`, filter memory and `OUT OF MEMORY` | 8.10 |
| `ATCM`, `ATCF`, `ATCRA`, and "OBDLink never sends flow control frames while monitoring" (`ATCFC`) | 7.2 |
| How a frame passes the hardware filter and the pass filters on each kind of preset | 11.2 |
| Monitoring inside a batch | 16.1 |
| `BUFFER FULL`, `<RX ERROR` | 9.0 |

What remains to confirm on a bus is listed in #111: the format of a frame line, that
mode 0 is silent on a live bus at the right and at a wrong bit rate, the hardware filter,
which frames a pass filter lets through, what `STM n` counts and how its reply ends,
`BUFFER FULL`, and that every frame of a multi-frame exchange is printed. Until mode 0
has been seen to be silent, listen only at the bit rate the bus is known to use.

## 4. Raw transmit (#11)

Raw transmit is a first-class capability: part of the driver's public interface, with no
build switch. Its guard is that nothing is sent unless the caller has sanctioned it,
explicitly, for this session, and that what a session can send on a vehicle is a read of
a known framing.

### Not connected to a vehicle until the frame has been seen

Raw transmit is not connected to a vehicle until a second interface on a bench bus (#4)
has shown the exact frame the adapter sends for 1, 7 and 8 data bytes: the identifier,
the data length code, the bytes, no PCI byte, no padding, one frame. This is the same
gate the read path has (#99), and #116 tracks it.

What the manual supports:

- `STPX` turns segmentation on for its one message and puts it back (8.6).
- With segmentation, "Raw CAN: Messages are split into frames and sent without PCI
  bytes" (8.8).
- The ISO 11898 presets are "var DLC" (8.6).

What it does not say: that CAN formatting, which is on (`ATCAF1`), leaves a request on
an ISO 11898 preset alone. Its description of `ATCAF1` is "Automatically generate
Protocol Control Information (PCI) byte for requests" (7.2), with no word on which
presets. If the adapter adds a length byte or padding on a raw preset, the frame on the
bus is not the one that was sanctioned. `CAN ERROR` with no bus shows that the adapter
tried to transmit. It shows nothing about the bytes.

Two more preconditions for a vehicle:

- That monitoring in mode 0 puts no error flag on a bus whose bit rate is not the
  adapter's (#111). The check before the first frame listens at the sanctioned bit rate,
  and a caller can be wrong about it.
- The decisions of section 8.

### The sanction

A **sanction** is a value the caller builds that names:

- the raw protocol, which fixes the transceiver, the bit rate and the identifier length.
  There is no default and no automatic selection. The driver never starts a protocol
  search, which transmits on several buses and at several bit rates;
- the identifiers that may be transmitted on, each with the framing its frames belong to
  and the unit addresses inside that framing that may be addressed;
- the identifiers answers are expected from (the pass filters).

The sanction lasts for one session. Starting a raw session takes the sanction and
borrows the adapter, and nothing is stored by the library. A frame to an identifier that
is not in the sanction, with an identifier of another length than the protocol's, or
that the framing does not accept, is refused before anything is written.

Said plainly, because the difference matters:

- A raw transmit of a **read** still needs the sanction. The driver cannot prove that
  the bytes are a read. It checks the frame against the framing's read list, but that
  list comes from descriptions of one manufacturer's protocol, not from a standard. The
  sanction is the caller saying: on this bus, these identifiers carry this framing.
- A raw payload that is **not a read** is not sent through the raw session at all. It
  goes through the gate in `docs/write-gate.md`, whose executor is the only code that
  sends it, and the gate's plan is the sanction for it.

### Entering a session

A `Protocol` must be selected, as for `listen`, or the call is refused before anything
is written. Each row is one line with the terminator, answered `OK`.

| # | Line | Manual | What it is for |
| - | ---- | ------ | -------------- |
| 1 | `STPC` | 8.6 | Closes the protocol. |
| 2 | `STP 32` (or 31, 51, 52) | 8.6 | Selects the raw preset. Selecting does not open the bus. |
| 3 | `STCMM 0` | 8.8 | Monitoring mode: receive only, no acknowledgements. For rows 7 and 8. |
| 4 | `ATCM 00000000` (`ATCM 000`) | 7.2 | CAN hardware filter mask: no bit is compared. |
| 5 | `ATCF 00000000` (`ATCF 000`) | 7.2 | CAN hardware filter pattern. |
| 6 | `STFAC` | 8.10 | Clears every filter. |
| 7 | `STFPA 00000000, 00000000` (`STFPA 000, 000`) | 8.10 | A pass filter with an all-zero mask: every frame. |
| 8 | `STM 3` | 8.9 | The bit rate check: monitors for at most three frames. |
| 9 | `STPC` | 8.6 | Closes the protocol again. From here to the first frame the adapter is not a node on the bus. |
| 10 | `STFAC` | 8.10 | Clears the filter of row 7. |
| 11 | `STFPA 01200021, 1FFFFFFF`, one line for each identifier answers are expected from | 8.10 | The pass filters for answers. |
| 12 | `ATSH 000FFFFE` | 7.2 | The transmit identifier. Nothing transmitted depends on it: every frame names its identifier. It is set so that a transmit line which lost its beginning on the way, and is run as hex digits, goes to the same identifier (`docs/driver.md`, "Per-target setup"). Sent again when a frame goes to another sanctioned identifier. |
| 13 | `ATAT0` | 7.2 | Adaptive timing off, so that the response window is the fixed one of the transmit line. |

If the bit rate check refuses, or any row fails, `raw_session` runs the leaving lines
itself before it returns the error: `STFAC`, `ATCRA`, `STPC`, `STP nn` (and `ATAT1` if
row 13 was reached). If those are not all confirmed, the driver is marked not ready and
refuses everything until `reinitialise`, as `listen` does. The caller gets the first
thing that went wrong.

Rows 1 to 6 and the stop of row 8 are the lines `listen` writes, and have been typed on
the adapter (#12). `STFPA 000, 000`, `STM 3` with frames arriving, and `ATSH` and `ATAT0`
on a raw preset have not.

**The bit rate check (rows 7 to 9).** Transmitting at the wrong bit rate puts error
frames on the bus and disturbs every unit on it. So the bus must be heard at the
sanctioned bit rate before the first frame goes out:

- The filter passes everything, the count is three, and the time limit is 500 ms. With a
  count that small the adapter leaves monitoring before its buffer can fill.
- Any whole frame line counts as hearing the bus, with an identifier of either length:
  the check is about the bit rate, not about whose frame it was. Which length a line has
  is read from its number of digits, even for an 11-bit identifier and odd for a 29-bit
  one. The frames are not returned to anyone.
- This is a mode of its own inside the driver, not `Adapter::listen` with
  `IdFilter::everything`: `listen` fails a capture that holds a frame of the other
  identifier length (#113), which on a mixed bus would be every capture.
- No frame within the time is a refusal. In mode 0 a bus at another bit rate most
  likely shows as silence: the manual has the adapter print frames with errors only in
  mode 2. `<RX ERROR`, if it is printed, is a refusal too.
- A bus that is silent because nothing on it speaks (a bench with one control unit that
  only answers) needs the override of decision R5, which a build for a vehicle does not
  have.
- The reply to the monitoring line must end with the `OK` of the terminator, as for
  `listen`.

### Sending a frame

```
STPX h:000FFFFE, d:0011223344556677, t:200|ATSS
```

- `STPX` (8.6): "Transmit arbitrary message on OBD bus", with the identifier in `h:`,
  the data in `d:` and the response timeout in `t:`. The identifier travels in the same
  line as the data. A line of hex digits, which is the manual's other way to send a raw
  frame, cannot be terminated and is never written.
- The line has the terminator, so no end of it is hex digits and a restarted adapter
  refuses it whole. The reply must end with the `OK` of `ATSS`.
- The identifier in `h:` has the length of the preset. The driver refuses any other
  before writing, because the adapter does not: it answers `OK` to a header of the other
  length (`docs/driver.md`, "What it will and will not send").
- One frame is 1 to 8 data bytes, and a session sends single frames only.
- **The response window is fixed.** `t:` "overrides value, set by STPTO command. ATAT
  setting is still obeyed" (8.6), which is why row 13 turns adaptive timing off. The
  window is the time in `t:`, from the framing, and nothing a fast earlier answer could
  shorten. `docs/write-gate.md` requires the same of a write (G9.6). That `t:` and
  `ATAT0` together give a fixed window is the manual's wording and has not been timed.
- **The adapter is a node.** `STCMM` affects monitoring only. `STPX` opens the protocol,
  and from the first frame until `STPC` the adapter is a normal node that acknowledges
  every frame on the bus, whoever sent it. The session never sets `STCMM 1`. The
  consequence: for the whole session the adapter takes part in the bus, and a bus that
  loses its other acknowledging nodes while the session is open still sees its frames
  acknowledged.

### Answers

Answers arrive in the response window of `STPX`, not in monitoring, so what is known
about monitoring does not carry over. With CAN formatting on, the manual has the adapter
(7.2):

- "Ignore messages with invalid PCI (except when monitoring ...)",
- "Omit PCI bytes from responses" and "Omit padding bytes from responses",
- "Ignore Remote Transfer Request (RTR) frames".

If any of that applies to an answer on an ISO 11898 preset, the frames of a
manufacturer framing, whose first byte is not an ISO 15765 PCI byte, could be dropped or
printed with bytes missing. The manual's filtering section says that on an ISO 11898
preset all frames "are sent straight through to the pass filters" (11.2), and that
"ATH1 will override much of the ATCAF1 formatting", which reads the other way. It is to
be confirmed on the bench (#116) with answers whose first byte is every kind of PCI
byte and none. The driver's side:

- An answer line is read as a raw frame line: identifier, length digit 0 to 8, that many
  bytes. Anything else is `Error::Reassembly`. A frame from an identifier outside the
  session's answer filters, or of the other length, is `Error::UnexpectedReply`.
- A long answer is put together by the host under the framing's rules, from the frames
  of one window. An incomplete one is an error with no partial answer.
- If the bench shows that answers need `ATCAF0`, the session sends it on entering and
  leaving becomes a full `reinitialise` (section 2).

### Messages of several frames

A session sends single frames. A message of several frames exists only as a write, sent
by the gate's executor (`docs/write-gate.md`, G9.10). Two ways to send one:

| | Several lines, one frame each | One `STPX` with all the bytes |
| - | ----------------------------- | ----------------------------- |
| What the adapter does | Sends each frame as given. | Segments: "split into frames and sent without PCI bytes", 1 ms apart by default, adjustable with `STCSTM` (8.8). |
| Gap between frames | About 15 ms for the line (#83) plus the response window of the frame before, unless that window can be made empty with `r:0` or a minimal `t:`, which is not confirmed. | The adapter's own, 1 ms. |
| A restart or a host stall in the middle | Leaves part of the message on the bus with the rest unsent for as long as the host takes to notice. | The line is refused whole by a restarted adapter, or runs whole. One terminator `OK` covers the message. |
| What it rests on | Nothing beyond a single frame. | That the adapter cuts the bytes into frames of exactly eight, with nothing added, which the manual implies and does not state. |

The rule: a message of several frames is one `STPX` whose data is the frames the host
built, laid end to end, each exactly eight bytes, so that the adapter's cut falls on the
host's frame boundaries. The reason is that it is atomic with respect to the terminator
and keeps the frames a millisecond apart, where the other way leaves a half-sent write
on the bus across a gap of 15 ms or more that any stall lengthens. It applies only to a
framing whose frames are all eight bytes long, which the P1 framing's are. It is gated
on the bench like a single frame: #116 has to show the frames of a 16 and a 24 byte
message, and the nine-byte line of section 7 shows on the adapter alone only that the
line is accepted. If the bench shows another cut, several-frame messages are sent as
several lines with the gap stated in the operation definition.

If an operation needs another gap between the frames than the adapter's 1 ms, the
executor sets it with `STCSTM`. That is a setting like adaptive timing: set on a
terminated line before the message, put back to its default in leaving, and an
unconfirmed leave means `reinitialise`.

A restart between the frames of a message ends in `Error::AdapterReset` with no partial
answer. `CAN ERROR`, or any other fault message, in reply to a segmented message means
that some of its frames may have gone out and the rest not: for a write that is an
interrupted write (F1), and G9.10 says what happens next.

### Leaving

`RawSession::close` leaves and reports. Each row is one line with the terminator:

| # | Line | What it is for |
| - | ---- | -------------- |
| 1 | `ATAT1` | Adaptive timing as initialisation set it, or `ATAT0` if the caller had turned it off before the session. |
| 2 | `STFAC` | Clears the answer filters. |
| 3 | `ATCRA` | Gives the CAN hardware filter back to the protocol. |
| 4 | `STPC` | Closes the protocol. The adapter stops acknowledging. |
| 5 | `STP nn` | Selects the ISO 15765 protocol that was selected before, which also makes it the stored preset again. |

- The target setup of the read path is forgotten. The session set a header and pass
  filters, and the next `can_request` must not depend on either.
- If a line of leaving is not confirmed, the driver does not know which preset, header
  and filters the adapter has. It refuses every call with `Error::AdapterReset`, writing
  nothing, until `Adapter::reinitialise` has succeeded, as after an unconfirmed leave of
  `listen`.
- `Drop` cannot report a failure. A session that is dropped without `close` writes one
  line, `STPC|ATSS`, best effort and without looking at the reply, so that the adapter
  stops acknowledging. It is a terminated line and harmless to a restarted adapter. It
  then marks the driver not ready, so everything is refused until `reinitialise`. What
  stays exposed until then: the raw preset is the stored one, until `reinitialise` and
  a `set_protocol` have stored another, and the filters, the header and adaptive timing
  are as the session left them until the reset of `reinitialise`.

### How long a session lasts, and what is exposed during it

A session has a time limit, given when it starts, of at most ten minutes. After it,
`exchange` refuses, and `close` is all that is left. The limit is checked when a call
is made: a session that expires while nothing calls it is still open and acknowledging
until it is closed or dropped.

For the whole session the stored preset is the raw one. An adapter that restarts in
that time comes back on it, and the two ends of `STBC 1` that are hex digits would,
during the next initialisation, go out as one raw frame of one byte on that bus on the
adapter's default header (#97, `docs/driver.md`, "The stored preset"). The same holds
after a session whose leaving was not confirmed and after a program that died in one.

### Interface

```rust
/// What the caller has sanctioned for one raw session. No Default, no Deserialize.
pub struct RawSanction { /* protocol, transmit entries, answer filters */ }

impl RawSanction {
    pub fn new(protocol: RawProtocol) -> RawSanction;
    /// Reads of a known framing, on `id`, to the unit addresses given. Refused if the
    /// framing is not defined on the sanction's protocol, or `id` is not an identifier
    /// the framing sends on.
    pub fn reads(self, id: CanId, framing: Framing, units: &[u8]) -> Result<RawSanction>;
    pub fn answers_from(self, filter: IdFilter) -> Result<RawSanction>;
    /// The bus is known to be quiet: skip the refusal for a silent bus. Only with the
    /// cargo feature `bench` (decision R5).
    #[cfg(feature = "bench")]
    pub fn on_a_quiet_bus(self) -> RawSanction;
    /// Whole frames, each given with its exact length and bytes. Only with the cargo
    /// feature `bench` (decision R4).
    #[cfg(feature = "bench")]
    pub fn unclassified(self, id: CanId, frames: &[&[u8]]) -> Result<RawSanction>;
}

impl Adapter {
    /// Refused unless a `Protocol` is selected. Hears the bus, then sets the session up.
    pub fn raw_session(&mut self, sanction: RawSanction, limit: Duration)
        -> Result<RawSession<'_>>;
}

impl RawSession<'_> {
    /// Sends one frame and returns the frames heard in the response window.
    /// Refused unless the sanction covers the identifier and the framing accepts the
    /// frame as a read.
    pub fn exchange(&mut self, id: CanId, data: &[u8]) -> Result<Vec<RawFrame>>;
    /// Leaves the raw preset and selects the earlier protocol again.
    pub fn close(self) -> Result<()>;
}
```

What this changes in the crate's stated guarantee: `AGENTS.md` and `docs/driver.md` say
that the public API sends only read-only diagnostic services to diagnostic identifiers.
Raw transmit changes that sentence, and for the second time after the write module
(`docs/write-gate.md`, section 4): the identifiers stop being diagnostic identifiers
only. The pull request that builds raw transmit changes those invariants and the tour of
`src/api_guarantees.rs` together with the code.

## 5. Framings: telling a read from a write on raw CAN

A **framing** is the driver's knowledge of one manufacturer's protocol on raw CAN. It is
to a raw frame what the read-only list is to a `ReadRequest`, and it accepts a frame
only if all of this holds:

- the frame has exactly the length the framing's frames have (eight bytes for P1);
- the length marker in the frame agrees with the bytes that follow it, and the rest is
  the framing's padding;
- the unit address is one the sanction lists;
- the service, together with the identifier or the block it names, is on the framing's
  read list.

The read list is not a list of services alone. It is service plus identifier or block
ranges, because some reads are refused although the service reads: a block that holds an
immobiliser code is on the "never" list of `docs/write-gate.md`. The list is written out
in the code with its provenance and pinned by an exhaustive test of the kind
`exactly_these_services_are_accepted` is for `ReadRequest`: over every service byte and
every identifier or block, the accepted set equals a list written out in the test. A
service that is not known to read is not on it.

The first framing is the Volvo P1 one. From public descriptions (the sources cited in
#4, and the protocol notes of
<https://github.com/MarvinParanoid/VolvoDiagToolkit>, `docs/volvo-protocol.md`): byte 0
of a request carries a marker and a length, byte 1 the control unit's address, byte 2
the service, and a positive answer is the service plus 0x40. The same sources list
services that read (data by identifier, data blocks, trouble codes) and services that do
not (clear trouble codes, security access, write data block, input/output control,
routines, starting periodic transmission). None of it has been seen on a vehicle by
this project.

How a non-read is kept out of the session:

- `RawSession::exchange` builds nothing. It checks the frame with the framing and passes
  it to one private function of the channel that writes a raw transmit line. A frame
  that is not a read never reaches that function from the session.
- The write gate's executor calls the same private function, with frames that an
  operation built. It is the only other caller.
- Tests: the exhaustive read list test above; a test over every public function of the
  crate showing that the only ones that write a transmit line are `can_request`,
  `RawSession::exchange` and the gate's `execute`; and a compile-fail test that the
  private function and the executor's frame type cannot be named outside the crate.

Whole-frame patterns (`unclassified`) are for a bus where no framing is known: the
caller lists frames, each with its exact length and bytes, and the session sends only a
frame that equals one of them. A prefix is not a pattern. They exist only with the cargo
feature `bench` (decision R4).

`Adapter::listen` is the tool to see a framing with: a capture of the identifiers in
use and of a known tool's exchange, kept under `local/captures/`, is the observed trace
that the provenance rules of the write gate (G7) ask for, and the source for
record-and-replay fixtures from a vehicle once the scrubbing of frames is settled (#81).

## 6. What the simulated adapter needs

The simulated adapter (`src/sim.rs`) has the ISO 11898 presets, `STCMM`, the hardware
filter commands, pass filters compared with the first bytes of a frame, and monitoring
with a count, a stop character, `BUFFER FULL` and injected traffic on its own clock. It
is written from the manual and the measurements and shares no code with the driver. Raw
transmit adds:

- `STPX` on an ISO 11898 preset with `h:`, `d:` and `t:`: one frame with the given bytes
  and length on the simulated bus, the adapter acknowledging from then until `STPC`, and
  a record of whether it acknowledged, so a test can assert when it did.
- The response window: fixed by `t:` with `ATAT0`, shortened by adaptive timing with
  `ATAT1`, so a test can show the driver never leaves the second in place.
- Answers in the window on a raw preset, as raw frame lines. A setting for each reading
  of the manual that the bench has not settled: a length byte added to the request or
  not, padding added or not, answers with an invalid PCI byte dropped or printed, PCI
  and padding bytes left off an answer or not. The driver's result under each is pinned.
- `STPX` with more than eight bytes on a raw preset: frames of eight bytes, 1 ms apart,
  with `STCSTM`. A setting for another cut.
- `r:0`, as the manual describes it, for the fallback of section 4.
- A header of the other identifier length accepted with `OK`, as the real adapter does,
  so a test shows the driver never writes one.
- Control units that answer raw frames on other identifiers, in several frames without
  flow control, so a framing can be tested end to end.
- A restart at every byte of every line of entering, sending and leaving, with a raw
  preset stored: nothing is transmitted beyond the two ends of `STBC 1`.

## 7. What to confirm

### On the adapter, with nothing connected to its OBD plug (#116)

These lines make the adapter try to transmit, so they are typed only with nothing on
the plug. The data is all zeros and means nothing. With no bus a transmitted frame ends
in `CAN ERROR`, which shows that the adapter tried and nothing about the bytes. After
the driver's initialisation, on preset 32:

```
ATSH 000FFFFE|ATSS                              OK, OK
ATAT0|ATSS                                      OK, OK
STPX h:000FFFFE, d:0000000000000000, t:200|ATSS CAN ERROR, OK
STPX h:000FFFFE, d:00, t:200|ATSS               CAN ERROR, OK   (a frame of one byte)
STPX h:000FFFFE, d:00, r:0|ATSS                 record: is r:0 accepted, and how soon the reply comes
STPX h:7E0, d:00, t:200|ATSS                    record: the adapter is expected to accept an 11-bit
                                                identifier on a 29-bit preset. The driver refuses it
                                                before writing, and this line is the reason.
STPX h:000FFFFE, d:000000000000000000|ATSS      record: nine bytes, which the adapter segments into
                                                two frames. With no bus only acceptance shows.
STFPA 000, 000|ATSS (on preset 31)              OK, OK
ATCS|ATSS                                       record the counts
ATAT1|ATSS                                      OK, OK
STPC|ATSS                                       OK, OK
```

And a restarted adapter (after `ATWS`): each of the `STPX` lines above echoed and
answered `?`.

### On a bench bus with a second interface (#116, #4), before a vehicle

- The frame `STPX` puts on the bus on an ISO 11898 preset with CAN formatting on, for
  1, 7 and 8 data bytes: identifier, data length code, bytes, no PCI byte, no padding,
  one frame. For 11-bit and 29-bit presets.
- The frames of one `STPX` with 16 and with 24 bytes: how many, where they are cut, how
  far apart, and whether anything is added.
- Answers in the response window: frames whose first byte reads as each kind of ISO
  15765 PCI byte and as none, frames with padding, and a remote frame. Which are
  printed, and with which bytes.
- The response window with `t:` and `ATAT0`: that it is the time given, after fast and
  after slow answers. What `r:0` does.
- That the adapter acknowledges from the first `STPX` to `STPC`, and not before or
  after.
- The bit rate check: `STM 3` with an all-zero filter on a bus with traffic of both
  identifier lengths, and on a bus at another bit rate (silence or `<RX ERROR`, and no
  error flag from the adapter, #111).
- That leaving puts the read path back: a request on the ISO 15765 preset afterwards is
  the same frame as before the session.

### On a vehicle

- Which identifiers a bus carries, at which rate, and so which filters a capture needs.
- The Volvo P1 framing as described in section 5.

## 8. Decisions

**R1. A capture that overflowed is an error with no frames.** `BUFFER FULL` returns
nothing. The crate returns nothing partial anywhere else, and a trace with a hole in an
unknown place is the wrong thing to build an operation's evidence on. The error is how
the caller learns to narrow the filters.

**A frame outside the filters, or of the other identifier length, fails the call.**
That is how `listen` is built: a caller cannot mistake a filtered capture for
everything that passed the adapter. Whether to drop such frames instead stays open in
#113 until a bus has shown what the adapter lets through. The bit rate check of section
4 is the one exception, because it asks only whether the bus can be heard.

**R2. A sanction names a framing's read list, and patterns are whole frames.** A
transmit entry is an identifier, a framing and the unit addresses, and the session
sends only what that framing accepts as a read (section 5). A sanction for an
identifier alone does not exist: on the Volvo P1 platform every request to every unit
goes to the same identifier, so it would sanction everything at once. Patterns for a
bus with no framing are whole frames with exact length and bytes, because a prefix
leaves the rest of the frame to the caller.

**R3. The library keeps no sanction. The tool keeps a file.** In the library a sanction
lives for one session and is built by the calling code: a stored grant to transmit is
easy to leave behind. The command-line tool reads its sanctions from a file under
`local/`, keyed by the VIN it reads from the bus, because the owner's decision for a car
has to be written down somewhere. Where the car offers it, the VIN is read over the
checked read path (OBD service 09) before the session, and the entry is looked up by
it. Otherwise the user names the entry, the first exchange of the session reads the VIN
through the framing, and on a mismatch the session is closed before anything else is
sent. That file can name framings and unit addresses. It can never grant unclassified
frames.

**R4. On a vehicle a raw payload that is not a read always goes through the write
gate.** The raw session refuses anything a framing does not accept as a read. Exploring
an unknown control unit by sending it frames is how a unit gets changed by accident, and
listening covers exploring by watching. Unclassified whole-frame patterns exist only
behind the cargo feature `bench`, for tests and the bench rig. A run-time check for "this
is a bench" is not possible, since a bench bus and a vehicle bus look the same to the
adapter, so the line is drawn at build time, and the tool that is used on a vehicle is
built without the feature.

**R5. The bus must be heard before the first frame.** A session listens at the
sanctioned bit rate first and refuses on silence (section 4). It costs half a second at
most and catches the mistake that disturbs a whole bus. The override for a bus known to
be quiet is `RawSanction::on_a_quiet_bus`, a call in code that exists only with the
cargo feature `bench`: a vehicle bus with the ignition on is never silent, so only a
bench needs it. It is never a command-line flag and never an entry in a file, so it
cannot be left switched on.

**R6. All four presets for receive. Transmit only where a framing exists.** A wrong
preset costs a listener an empty capture. For transmit, `RawSanction::reads` returns an
error unless its framing is defined on the sanction's protocol, which for the P1 framing
is 32 and 52, so a sanction with a transmit entry exists only for such a preset. The
cargo feature `bench` allows two more things and nothing else: whole-frame patterns
(`unclassified`) on any of the four presets, and `on_a_quiet_bus`.

## 9. Status

- Raw receive is built and has its status in `docs/driver.md`: every line of it has
  been sent to a real adapter with no bus, and no frame has been received (#111).
- Raw transmit is not built. Sections 4 to 6 have run against nothing: no simulator, no
  adapter, no bench, no vehicle.
- No raw transmit line has been sent to an adapter. `STPX` on ISO 15765 presets has, and
  the adapter has accepted the four raw presets, the filter lines and `STPC` (#12).
- Raw transmit is not to be connected to a vehicle until #116 (the frame on a bench
  bus), #111 (mode 0 at a wrong bit rate) and the read path's own gate (#99) are done.
- From the manual and not confirmed: everything in section 4 about `t:`, `ATAT0`, `r:0`,
  segmentation on a raw preset, acknowledging, and what CAN formatting does to a raw
  request and to answers.
- The Volvo P1 framing is from public descriptions. The bus speeds and pins are from
  the same sources.
