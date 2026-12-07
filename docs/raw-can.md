# Raw CAN: receive and transmit

Raw CAN means frames as they are on the bus (ISO 11898), without the ISO 15765-2
transport that `Adapter::can_request` uses. It has two halves:

- **Raw receive** is built: `Adapter::listen`. Its description, its line sequences and
  its status are in `docs/driver.md` ("Listening on a raw preset"), which is the one
  source for it. Section 3 here only points there and adds the manual's sections.
- **Raw transmit** (#11) is built for single frames: `Adapter::raw_session`, a
  `RawSanction`, a `Framing` and `RawSession::exchange`. What is built is described in
  `docs/driver.md` ("Raw sessions"), with its line sequences and its status. Sections 4
  to 6 here are the design it follows, and say where a part is not built: messages of
  several frames, which exist only as writes, and the joining of long answers. It has
  run against the simulated adapter and against a real adapter with no bus. On a
  vehicle it is step 5 of `docs/first-vehicle.md` (section 4).

Related: `docs/write-gate.md` designs how a write to a vehicle is performed. A raw
payload that is not a read goes through that gate.

Sources: the OBDLink Family Reference and Programming Manual, revision F
(<https://www.obdlink.com/frpm/>), cited by section; `docs/driver.md`; the measurements
in #86, #12 and #116, made on an OBDLink EX (STN2232, firmware 5.13.1) with nothing
connected to its OBD plug. The Rust in this document is illustrative, except the
interface at the end of section 4, which is the one built.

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
is another frame, one byte shorter, to the same identifier. For the P1 framing: a line
that loses the two digits of the service `A6` is a frame of seven bytes whose service
byte is the first byte of the identifier that was asked for, with a marker that counts
one byte too many. Whether a control unit acts on such a frame is not known. Two things
bound it: the sanction names the identifiers that may be read, so the byte is one the
caller chose, and the framing refuses every identifier whose first byte is `A0` to
`BF`, where the public descriptions put the framing's services, so the byte is never
one of those. That covers the loss of exactly those two digits and nothing else. A
line that loses other digits (the marker, the unit address, part of the identifier) is
not covered by either, and neither are two separate losses of one character each: the
`6` of `A6` and one `0` of the padding, say, leave a frame of the right length whose
marker still agrees and whose bytes after the unit address are shifted by half a byte,
so that they can spell a service.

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
- A fault message (`BUFFER FULL`, `<RX ERROR`, `OUT OF MEMORY`) is an error, and the
  adapter is stopped 200 ms after it if it has not ended by itself. `listen` returns
  no frames with it. `listen_with` has handed over the frames before it, and says that
  they are not confirmed (decision R1).
- `Adapter::listen_with` hands each frame to the caller as soon as its line has been
  read and checked, and lets the caller end the listen early with the same space the
  time limit uses. Its result says whether the frames handed over are confirmed as the
  whole capture, and if not, why. A frame handed over is provisional until then: the
  proof that the adapter did not restart comes only at the end.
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
`BUFFER FULL`, and that every frame of a multi-frame exchange is printed. Step 4 of
`docs/first-vehicle.md` settles what can be seen from the adapter's side. That mode 0
is silent cannot be seen from there, and the manual does not say whether an adapter in
that mode can put an error flag on a bus whose frames it cannot decode. So on a
vehicle a listen runs at a bit rate that an answered request has proven on that bus.
A bus whose rate is known only from a public source for the platform is the riskier
case and is listened to last.

## 4. Raw transmit (#11)

Raw transmit is a first-class capability: part of the driver's public interface, with no
build switch. Its guard is that nothing is sent unless the caller has sanctioned it,
explicitly, for this session, and that what a session can send on a vehicle is a read of
a known framing.

### On a vehicle: one read of one unit, after the steps before it

What the adapter puts on a bus for a raw transmit line has not been seen, and the
driver cannot see it. On a vehicle, raw transmit is step 5 of `docs/first-vehicle.md`:

- after the proving request of the read path has been answered on that bus (step 2),
  which proves the bit rate, and after ordinary reads (step 3) and a listen (step 4);
- first entering and leaving a session without sending;
- then one frame: one read of one unit, under a sanction that names that unit, that
  one identifier or block, and the one identifier the unit answers from.

The proof that the frame went out as it was written is the answer: frames from the
answer identifier the sanction names, well formed in the framing, with the unit's
address, the service plus 0x40 and the identifier or block that was asked for. A unit
gives that answer only to a frame it read as this request. #116 tracks it. What the
answer does not show (padding, the data length code, that nothing else was sent, when
the adapter acknowledges) needs a second interface on the bus and stays open there.

What an altered frame would be, for the first read of the P1 framing
(`CB 50 B9 FB 00 00 00 00`), read under the public description of section 5:

- With an ISO 15765-2 length byte in front, as CAN formatting adds to a request on an
  ISO 15765 preset, the frame would be nine bytes, which do not fit. Whether the adapter then
  cut the frame short or made a first frame of it, byte 0 would not be the framing's
  marker, and the byte where the service stands would be the marker `CB` or the unit
  address `50`. The public descriptions put the framing's services in `A0` to `BF`.
- Padding changes nothing in a frame of eight bytes.
- A line that lost the two digits of the service (section 2) would have the block
  number where the service stands. The blocks on the read list (`F0`, `F5`, `FB`,
  `FC`) are outside `A0` to `BF`, as is the sub-function of `AE` on it (`1B`) and
  every identifier of `A6` the driver admits.

In each case the byte in the place of the service is one the public description gives
no meaning. That bounds the risk under that description. It is not evidence from a
unit: what a unit does with a wrong marker or an unlisted service is not known.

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
tried to transmit. It shows nothing about the bytes. That is all the real adapter has
shown: every transmit line of section 7 ended in `CAN ERROR`.

What else the procedure rests on:

- The check before the first frame listens at the sanctioned bit rate, and whether
  monitoring in mode 0 can put an error flag on a bus at another rate is not known
  (#111). So a session is entered only on a bus whose bit rate an answered request has
  proven.
- What a framing's reads reach on a unit (#119). The read list of section 5 is an
  outer limit from public descriptions. The first read names one block that the public
  description gives for that unit. What a sanction may name after it needs evidence
  for that unit, and whether a read by identifier can reach data that must not be read
  is open.
- The decisions of section 8.

### The sanction

A **sanction** is a value the caller builds that names:

- the raw protocol, which fixes the transceiver, the bit rate and the identifier length.
  There is no default and no automatic selection. The driver never starts a protocol
  search, which transmits on several buses and at several bit rates;
- the identifiers that may be transmitted on, each with the framing its frames belong to
  and the units inside that framing that may be addressed, and for each unit what may
  be read from it: identifiers, blocks, the trouble codes. Nothing is admitted that is
  not named;
- the identifiers answers are expected from (the pass filters).

As built: a sanction says once for each identifier what may be sent on it, has one to
eight answer filters, and starts no session if it allows nothing to be transmitted or
expects no answers.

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
is written. It is refused as well while the driver does not know the adapter's adaptive
timing (a setting of it that the adapter did not confirm), since leaving has to put it
back. Each row is one line with the terminator, answered `OK`.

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
itself before it returns the error, in the order of leaving: `ATAT1` (or `ATAT0`, as it
was before) if row 13 was reached, then `STFAC`, `ATCRA`, `STPC`, `STP nn`. If those are
not all confirmed, the driver is marked not ready and refuses everything until
`reinitialise`, as `listen` does. The caller gets the first thing that went wrong. A
restart seen while entering ends the call with nothing more written.

Every row has been typed on the adapter with no bus and answered `OK` (#12, #116), and
the whole sequence is in a recorded fixture. `STM 3` with frames arriving has not been
seen.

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
- No frame within the time is a refusal (`Error::RequestRefused`). In mode 0 a bus at
  another bit rate most likely shows as silence: the manual has the adapter print
  frames with errors only in mode 2. `<RX ERROR`, if it is printed, is a refusal too.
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
- After an exchange that failed once it had started to write, or once anything arrived
  that was not asked for, the session sends nothing more and is closed. The driver does
  not know what the adapter did with the line, and does not send the next one on top
  of that.
- **The response window is fixed.** `t:` "overrides value, set by STPTO command. ATAT
  setting is still obeyed" (8.6), which is why row 13 turns adaptive timing off. The
  window is the time in `t:`, from the framing (200 ms for the P1 framing), and nothing
  a fast earlier answer could shorten. `docs/write-gate.md` requires the same of a
  write (G9.6). That `t:` and `ATAT0` together give a fixed window is the manual's
  wording and has not been timed: with no bus the adapter answers `CAN ERROR` about
  35 ms after the line whatever `t:` says.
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
"ATH1 will override much of the ATCAF1 formatting", which reads the other way. The
first read on a vehicle shows it for the answers that read returns (#116). Answers
whose first byte is every kind of PCI byte and none need a second node that sends
them. The driver's side:

- An answer line is read as a raw frame line: identifier, length digit 0 to 8, that many
  bytes. Anything else is `Error::Reassembly`. A frame from an identifier outside the
  session's answer filters, or of the other length, is `Error::UnexpectedReply`.
  `NO DATA` alone is an empty list.
- A long answer is put together by the host under the framing's rules, from the frames
  of one window. An incomplete one is an error with no partial answer. `exchange`
  returns the frames of the window as they were printed, in order, and
  `Framing::join_answer` makes the one message of them or says why they are not one
  (section 5, "Answers of the P1 framing", and decision R7). It reads frames and sends
  nothing: no description has the tester send anything to get the rest of an answer.
  Whether the first frame heard starts the answer to a read at all is the driver's to
  say as well (`Framing::answer_start`): a frame that continues or ends a message, or
  a message of one frame that counts fewer bytes than the answer's start, shows
  nothing about the request, whatever stands in it.
- An answer the response window cut off is refused like any other incomplete one. The
  window is fixed at 200 ms for the P1 framing. Whether that is long enough for the
  longest answer of a unit is not known, and neither is whether the adapter prints
  every frame of an answer of several frames (#116).
- If answers turn out to need `ATCAF0`, the session sends it on entering and leaving
  becomes a full `reinitialise` (section 2).

### Messages of several frames

A session sends single frames. A message of several frames exists only as a write, sent
by the gate's executor (`docs/write-gate.md`, G9.10). None of this subsection is built:
the function that writes a transmit line refuses more than eight bytes. Two ways to
send one:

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
framing whose frames are all eight bytes long, which the P1 framing's are. Where the
adapter cuts such a message cannot be shown by a read, since these messages exist only
as writes: a second interface on a bus has to show the frames of a 16 and a 24 byte
message first (#116, #4), and the nine-byte line of section 7 shows on the adapter
alone only that the line is accepted. If the cut is another one, several-frame
messages are sent as several lines with the gap stated in the operation definition.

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
- Two things the session set are not put back, and neither matters: `STCMM 0` is the
  adapter's default and the only monitoring mode the driver sets, and the header stays
  on the session's identifier until the next target setup writes `ATSH`, which it does
  before any request.
- A session that is leaked (`std::mem::forget`), so that neither `close` nor `Drop`
  runs, leaves the adapter as the session had it. The driver marks the adapter from
  the moment a session is entered until a leave is confirmed, and while the mark is
  set refuses every other call with `Error::AdapterReset` until `reinitialise`.
- If a line of leaving is not confirmed, the driver does not know which preset, header
  and filters the adapter has. It refuses every call with `Error::AdapterReset`, writing
  nothing, until `Adapter::reinitialise` has succeeded, as after an unconfirmed leave of
  `listen`.
- `Drop` cannot report a failure. A session that is dropped without `close` writes one
  line, `STPC|ATSS`, best effort and without looking at the reply, so that the adapter
  stops acknowledging. It is a terminated line and harmless to a restarted adapter, and
  it is not written at all to an adapter the driver knows to have restarted. It
  then marks the driver not ready, so everything is refused until `reinitialise`. If
  the adapter is in the middle of a command when the line arrives, the line does not
  run (#120). What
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
/// A manufacturer's framing on raw CAN. It lives in `obdkit-stn`, next to the checks.
#[non_exhaustive]
pub enum Framing { VolvoP1 }

impl Framing {
    pub fn request_id(self) -> CanId;
    pub fn is_defined_on(self, protocol: RawProtocol) -> bool;
    /// The frame of one read. It builds bytes, on the read list or not, and sends
    /// nothing: `RawSession::exchange` admits a frame or refuses it.
    pub fn read_request(self, unit: u8, read: FramingRead) -> Vec<u8>;
    /// The one message the frames of a response window are, from the unit at `unit`
    /// and the identifier `from`, or why they are not one. It reads frames and sends
    /// nothing.
    pub fn join_answer(self, unit: u8, from: CanId, frames: &[RawFrame])
        -> Result<FramingMessage, JoinError>;
    /// Whether `frame`, the first frame heard, starts the answer of the unit at `unit`
    /// to `read`: a start of a message whose counted bytes carry the unit address,
    /// the service plus `40` and what the read named. It reads a frame and sends
    /// nothing.
    pub fn answer_start(self, unit: u8, read: FramingRead, frame: &[u8]) -> AnswerStart;
}

/// One read of a framing: a block, an identifier, the trouble code list.
pub enum FramingRead { Block(u8), Identifier(u16), TroubleCodes }

/// `Starts`, or why not: `NotAStart`, `TooShort`, `OtherBytes`.
#[non_exhaustive]
pub enum AnswerStart { /* ... */ }

/// What may be read from one unit of a framing: nothing until it is named.
pub struct UnitReads { /* address, identifiers, blocks, trouble codes */ }

impl UnitReads {
    pub fn of(address: u8) -> UnitReads;
    pub fn identifiers(self, identifiers: RangeInclusive<u16>) -> UnitReads;
    pub fn block(self, block: u8) -> UnitReads;
    pub fn trouble_codes(self) -> UnitReads;
}

/// One message of a framing: the unit it names as its sender, and its bytes from the
/// service byte of the answer on.
pub struct FramingMessage { /* unit, data */ }

/// Why frames are not one whole message. It holds counts, places and the first byte of
/// a frame, never the data of a message.
#[non_exhaustive]
pub enum JoinError { /* no frames, another identifier, a frame too short, a count
    that cannot be, no start, a start inside a message, a counter out of sequence,
    frames after the end, no end, another unit */ }

/// A frame a sanction has admitted. Private fields, made only in the sanction's
/// module, and the only thing the functions that write a transmit line take.
pub struct Admitted<'a> { /* preset, identifier, bytes, response window */ }

/// What the caller has sanctioned for one raw session. No Default, no Clone, no
/// Deserialize.
pub struct RawSanction { /* protocol, transmit entries, answer filters */ }

impl RawSanction {
    pub fn new(protocol: RawProtocol) -> RawSanction;
    /// Reads of a known framing, on `id`, from the units given, and from each only
    /// what it names. Refused if the framing is not defined on the sanction's
    /// protocol, `id` is not an identifier the framing sends on, or a unit names
    /// nothing, or something the framing does not read.
    pub fn reads(self, id: CanId, framing: Framing, units: &[UnitReads])
        -> Result<RawSanction>;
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
    /// frame as a read, once the time limit has passed, and after an exchange that
    /// failed.
    pub fn exchange(&mut self, id: CanId, data: &[u8]) -> Result<Vec<RawFrame>>;
    /// Leaves the raw preset and selects the earlier protocol again.
    pub fn close(self) -> Result<()>;
}
```

What this means for the crate's stated guarantee: `AGENTS.md`, `docs/driver.md` and the
crate documentation say that the public API sends two things, a read-only diagnostic
service to a diagnostic identifier, and in a raw session a frame that a framing admits
as a read, to the identifier and unit addresses a sanction names. The tour and the
random sessions of `src/api_guarantees.rs` check every raw frame line against a read
list written out there. The write module (`docs/write-gate.md`, section 4) will change
the sentence again when it is built.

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

The read list of the P1 framing as built (`Framing::VolvoP1`, `src/framing.rs`), on
presets 32 and 52, to the identifier `000FFFFE`:

| Service | Parameters | What it reads |
| ------- | ---------- | ------------- |
| `A6` | an identifier of two bytes, then `01` | data by identifier |
| `AE` | `1B` | the list of a unit's active trouble codes |
| `B9` | one block: `F0`, `F5`, `FB` or `FC` | a data block: identification, software part number, identity, configuration |

A request is eight bytes: `C8` plus the number of bytes that count after byte 0, the
unit address, the service, its parameters, and `00` up to the end. Everything else is
refused, among it every other block, every other sub-function of `AE`, `AE 1B` with
anything behind it, and the reads the sources name that are not on this list (#119). Only the layout is tracked here: what the bytes of a block mean
is not (`docs/write-gate.md`, decision D7).

Where each read comes from. Every source was read for framing and layout only:

| Read | Sources | What they say |
| ---- | ------- | ------------- |
| `B9` with a block | spnda/volvo_vida_db `scripts/d2.py`; fenugrec/freediag `scantool/diag_l7_d2.c`; najnesnaj/moosesnif `doc/makingsense/respons.rst`; MarvinParanoid/VolvoDiagToolkit `docs/volvo-protocol.md` | The request is the service and one byte, and nothing behind that: spnda has one identifier byte and no mode byte for this service, freediag builds the two bytes for "reading non-volatile data", moosesnif quotes the request definition (a service and an identifier of eight bits each) and has captures, MarvinParanoid has the requests as captured. Tigo2000/Volvo-VIDA `ECU-Commands.txt` names the service "Read Data Block By Offset" and says nothing of what follows it |
| Block `F0` | moosesnif `doc/makingsense/partnumber.rst` and `respons.rst`; MarvinParanoid `docs/volvo-protocol.md` | A capture of `CB 50 B9 F0` answered with `F9 F0` and two part numbers; the block map names it identification |
| Blocks `F5`, `FB`, `FC` | MarvinParanoid `docs/volvo-protocol.md` and `docs/config.md`; moosesnif `partnumber.rst` for `F5` | Software part numbers, identity, configuration |
| `AE 1B` | MarvinParanoid `docs/volvo-protocol.md` and `tests/test_dtc.py` | "list the module's active codes", with the request and its answers as captured |

What the sources say of the service `AE`, all of it:

- spnda, Tigo2000 and MarvinParanoid name it "Read DTC", freediag
  `readDiagnosticTroubleCodes`, and all four have clearing as another service, `AF`.
- The sub-functions they describe: `1B` (the list, MarvinParanoid), `31` (a code with
  its status byte, MarvinParanoid, from a capture, with no request frame shown), `70`
  and `18` with a code behind them (freeze frame and extended data, MarvinParanoid),
  `01` on the K-line form of the protocol (freediag), and `11` (Alfaa123/Volvo-CAN-Gauge
  `Codes.txt`, rows "Read DTC Request 2 byte DTC;AE 11", next to "Clear DTC Clear all
  stored 2-byte DTC's ......;AF 11"). Each is described as reading.
- **The same byte has another meaning in another mode.** `Codes.txt` also lists, under
  "Other known commands for 3rd byte", `AE: Send Data`, between `9C: Jump to
  Address`, `A0: Run Code Segment at Jump Point`, `A8: Set End SBL`, `B4: End Data Get
  Checksum`, `C0: Start PBL`, `C8: Reset ECU` and `F8: Erase`. Those are the commands
  of a software download, where the service bytes of the diagnostic protocol are
  used again with other meanings (`A8` and `B4` are in both lists as well).
- Why that meaning is taken not to apply to the `AE 1B` this driver sends: the
  download commands are for a unit that has been put into its programming mode, which
  the same list does with `C0`, a command nothing in this project sends and the read
  list refuses. The file names a command for silencing the whole bus (`86` to the
  address `FF`) in the same breath, and a session of this driver refuses to start on
  a bus where it hears no frame. A unit in its normal mode is the one the four other
  sources describe. **This is an argument from public descriptions, not an
  observation.** No source says what a unit that is in its programming mode for
  another reason does with `AE 1B`, and this project has seen neither mode.
- No source lists every sub-function of `AE`, and none states that no sub-function
  changes anything. So one sub-function is on the list, with nothing behind it, and
  no other.
- freediag notes that the units it describes refuse a clear unless a read of trouble
  codes came before it. A read of trouble codes may therefore change what a unit
  accepts next. Nothing in this project sends a clear.

Not on the list, and why:

- `AE 31`: one source, which saw it in a capture, does not send it and shows no
  request frame. It goes on the list only with a second public source that states the
  request, or with the request frame itself seen in a capture, and after `AE 1B` has
  been answered by that unit (#119).
- Block `F8`, which the block map names a serial number: it returns an identifier and
  adds nothing to a diagnosis.
- Block `F2`, named software in the same map, with no layout anywhere and a capture
  in which the central module answers blocks `F1` to `F4` with a negative response.
- `BB`, which two sources call a read and one a write.

What the list supports, and what it does not:

- The four blocks are the ones the cited sources read with `B9`, on the units they
  describe. What a block number holds on another unit is not known.
- For `A6` the list has no identifiers: the sources give examples, not a map. Whether
  a read by identifier can reach data that must not be read, an immobiliser code among
  it, is open (#119).
- So the list is an outer limit and admits nothing by itself. A frame is sent only if
  the sanction names its identifier, its block or the trouble codes for the unit it
  goes to (`UnitReads`). On a vehicle the first sanction names one block of one unit
  that the public description gives for it, and what may be named after that is #119.
- An identifier of `A6` whose first byte is `A0` to `BF` is refused whoever names it,
  because of what a line that loses characters becomes (section 2).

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
  it to `Adapter::transmit_raw`, which is private to the crate, checks only what the
  adapter does not (the identifier length, 1 to 8 bytes) and hands the frame to the one
  function of the channel that composes a raw transmit line. A frame that is not a read
  never reaches that function from the session.
- The write gate's executor for a framing will call the same private function, with
  frames that an operation built, and be its only other caller. No such executor
  exists: the gate that is built (`src/write`, `docs/write-gate.md`) writes on
  ISO 15765 only, through a line of its own, and refuses a unit of a framing.
- Tests: the exhaustive read list test above; a session that is offered every service
  byte and transmits three frames; a test that reads every source file of the crate and
  finds the transmit line composed once and the private function called from
  `RawSession::exchange` alone; and compile-fail tests that the private function, the
  session's adapter and the sanction's fields cannot be reached from outside the crate.

### Answers of the P1 framing

An answer is one frame or several, on the identifier of the unit that answers. The
unit sends every frame behind the one request: no source has the tester send anything
in between, and one says "One request, one response, no ISO-TP". So putting an answer
together needs no frame of the driver's, and `Framing::join_answer` reads frames and
sends nothing.

How the frames belong together, from spnda/volvo_vida_db `scripts/d2.py`, which states
the rule, and from the captures in najnesnaj/moosesnif `doc/makingsense/partnumber.rst`
and MarvinParanoid/VolvoDiagToolkit `tests/test_dtc.py`, which show it (`8F`, `09`,
`0A` and so on, then `4C` or `4E`):

| Byte 0, two highest bits | The frame | Three lowest bits | What counts |
| ------------------------ | --------- | ----------------- | ----------- |
| `11` (`C8` plus a count) | a message of one frame | how many bytes count after byte 0 | the unit address, then that many bytes less one |
| `10` (`8F`) | the first of several | not looked at | the unit address, then six bytes |
| `00` (`08` plus a counter) | a consecutive frame | a counter: 1 after the first frame, up by one each frame, 0 after 7 | seven bytes |
| `01` (`48` plus a count) | the last frame | how many bytes count after byte 0 | that many bytes |

- Bits 3 to 5 of byte 0 are not looked at. One source gives other values for one
  block (a first frame `9x`, consecutive frames `1x`), which are the same kinds and the
  same counter under the two highest and the three lowest bits. What the bits between
  mean is not stated anywhere.
- The message is the unit address and then the bytes of the answer: the service plus
  `40`, what the request named, and the data. A negative answer is `7F`, the service
  that was asked and one byte.
- **Whether a frame starts the answer to a read** (`Framing::answer_start`): only a
  message of one frame or a first frame of several with all eight bytes, with the
  unit address, the service plus `40` and what the request named behind byte 0 (the
  block, the identifier, or for the trouble code list the sub-function `1B`, which
  every answer the sources show carries), each of them among the bytes byte 0 counts,
  and a message of one frame with every byte it counts. A frame that continues or ends a message,
  and a single frame that counts fewer bytes than those, start no answer, whatever
  stands in them. This is the check the first raw read on a vehicle rests on (section
  4), so it is made by the same rule the joining uses.
- Refused, with nothing returned: no frame, a frame from another identifier than the
  unit's, frames that do not begin with a single or a first frame, a consecutive frame
  whose counter is not the next one (a frame missing, repeated or out of order), a
  second start before the end, a first or consecutive frame of fewer than eight bytes,
  a single or last frame shorter than its count, a count that cannot be, frames behind
  the end, a first frame with no last frame, and a message that names another unit
  than the one that was asked.
- **What the rule cannot see.** A last frame carries a count and no counter, the
  counter has eight values, and the framing has no length of the whole message. Frames
  lost directly before the last frame, and eight consecutive frames lost in a row,
  leave frames that fit the rule, and the message comes out short. Two consecutive
  frames with the same counter that changed places are taken in the order they were
  heard. One source reports a short block of exactly this kind. A caller that knows
  the layout of an answer holds the message against it, and the tool does so where a
  layout offers a check: the fixed length of the identification block, and the
  checksum of the configuration block, which sees a lost frame only if its bytes do
  not sum to nothing. Where a layout offers none, or one that does not show an
  answer to be whole (the identity block, the configuration block, the number of
  software part number records, the data of an identifier, a list of trouble codes
  without its end marker), the tool says so with the result (#147).
  If a unit's counter is four bits wide on the wire, looking at three of them hides
  a loss of eight frames that four would show. No source says how wide it is.
- Bytes of a frame behind the ones that count are not looked at: the captures show
  `00` and other values there.

What an answer holds, as far as a layout is cited. `obdkit raw-read` reads it
(`crates/obdkit-cli/src/rawanswer.rs`), and nothing else is decoded:

| Answer to | Layout | Source |
| --------- | ------ | ------ |
| `AE 1B` | `EE 1B`, then codes of two bytes, ended by `00 00` or by the end of the message. A unit with none answers one frame that counts `EE 1B` and nothing more. Bytes can follow the end of the list, and nothing says what they are | MarvinParanoid `docs/volvo-protocol.md`, `tests/test_dtc.py` |
| `B9 F0` | `F9 F0`, then fifteen bytes: a part number of five bytes in binary coded decimal and three characters, and one of four bytes and three characters | moosesnif `respons.rst`, which quotes the item definition and two answers that fit it |
| `B9 F5` | `F9 F5`, then records of twelve bytes: a part number of five bytes in binary coded decimal, three characters, four more bytes | moosesnif `partnumber.rst`, one source, two answers that fit |
| `B9 FC` | `F9 FC`, then a marker, then a checksum, then the bytes it sums: the checksum is their sum modulo 256. Only this is used of the block | MarvinParanoid `docs/config.md`, one source: "Byte 0 of the block is a marker and byte 1 is an 8-bit additive checksum - the sum of the option bytes (from offset 2 on) modulo 256" |
| `B9 FB` | `F9 FB`, then the block. The same source calls its first byte a data length and does not say what it counts, so nothing is checked against it | MarvinParanoid `docs/config.md` |
| `A6` | `E6`, the identifier, then the data | every source that describes `A6` |

The checksum of the configuration block rests on one source that contradicts itself:

- Its `docs/config.md` states it: "Byte 0 of the block is a marker and **byte 1 is an
  8-bit additive checksum** - the sum of the option bytes (from offset 2 on) modulo
  256. Verified on the captured block".
- Its `definitions/volvo/p1/config-cem.yaml` says of the same block: "byte0/byte1 are
  a header ... the earlier "additive checksum" claim did not validate, so do not
  rely on it."
- The one block it publishes (in `python/tests/test_config.py`, 137 bytes) fits the
  rule. That block ends in 21 zero bytes, so it also fits at every length from 116
  bytes on: the rule does not tell that block from one that lost its end.
- What the tool does with that: it holds the block against the rule and refuses one
  that fails it or has no byte to sum, and it says of a block that fits that this
  does not show the block to be whole and that its length is not checked. On a unit
  where the rule does not hold, every read of the block is `Not decoded:`. That is a
  finding and not a stop: the first frame has shown that the request went out as
  written (#145).

Not tracked, by decision D7 of `docs/write-gate.md`:

- What the bytes of the identity block (`FB`) and of the configuration block (`FC`)
  mean. The sources say it of both, from observing a factory tool. The tool reports
  the identity block as a length, and the configuration block as a length and
  whether its checksum fits. Where a block keeps its checksum is layout. What an
  option byte means is not.
- The SHA-256 of the configuration block is printed only with `--show-identifiers`.
  It is the same on every read of an unchanged block, so it stands for one vehicle's
  configuration as a serial number stands for a unit.
- Texts for trouble codes. A code is printed as its four hex digits.
- Decoding that needs any of this would read it from a file under `local/data/`,
  pinned as D7 says, through the one function that turns a message into what it
  holds. That is not built (#146).

Whole-frame patterns (`unclassified`) are for a bus where no framing is known: the
caller lists frames, each with its exact length and bytes, and the session sends only a
frame that equals one of them. A prefix is not a pattern. They exist only with the cargo
feature `bench` (decision R4).

`Adapter::listen` is the tool to see a framing with, and `obdkit listen` is its
command: a capture of the identifiers in
use and of a known tool's exchange, kept under `local/captures/`, is the observed trace
that the provenance rules of the write gate (G7) ask for, and the source for
record-and-replay fixtures from a vehicle once the scrubbing of frames is settled (#81).

## 6. What the simulated adapter needs

The simulated adapter (`src/sim.rs`) has the ISO 11898 presets, `STCMM`, the hardware
filter commands, pass filters compared with the first bytes of a frame, and monitoring
with a count, a stop character, `BUFFER FULL` and injected traffic on its own clock. It
is written from the manual and the measurements and shares no code with the driver. Raw
transmit adds the following. Built: all of it except a setting for another cut of a
long message and `r:0`, which belong to messages of several frames.

- `STPX` on an ISO 11898 preset with `h:`, `d:` and `t:`: one frame with the given bytes
  and length on the simulated bus, the adapter acknowledging from then until `STPC`, and
  a record of whether it acknowledged, so a test can assert when it did.
- The response window: fixed by `t:` with `ATAT0`, shortened by adaptive timing with
  `ATAT1`, so a test can show the driver never leaves the second in place.
- Answers in the window on a raw preset, as raw frame lines. A setting for each reading
  of the manual that nothing has settled: a length byte added to the request or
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
STPX h:000FFFFE, d:00, r:0|ATSS                 CAN ERROR, OK   (r:0 is accepted)
STPX h:7E0, d:00, t:200|ATSS                    CAN ERROR, OK   (an 11-bit identifier on a 29-bit
                                                preset is accepted, which is why the driver
                                                refuses it before writing)
STPX h:000FFFFE, d:000000000000000000|ATSS      CAN ERROR, OK   (nine bytes are accepted)
STFPA 000, 000|ATSS (on preset 31)              OK, OK
ATCS|ATSS                                       T:80 R:00 after the first line, up to T:C8
ATAT1|ATSS                                      OK, OK
STPC|ATSS                                       OK, OK
```

Done, with these results (the log is on #116):

- Every transmit line was answered `CAN ERROR` and then the `OK` of the terminator, 33
  to 36 ms after the line: with 8, 7 and 1 bytes, with `t:200`, `t:1000`, `t:1` and
  `t:0`, and on presets 31, 51 and 52 as well. With no bus the window makes no
  difference to when the reply comes. With `r:0` the reply started 30 ms after the
  line.
- Also accepted, each with `CAN ERROR`: `r:1`, `t:200, r:0`, sixteen bytes of data, and
  an eight digit identifier on preset 31.
- `STM 3` after `STFPA 00000000, 00000000` printed nothing for half a second, and a
  space then gave `STOPPED`, `OK` 8 ms later.
- The error counters read `T:00 R:00` before the first line, `T:80` after it, and 8 more
  after most later lines. After the line with the 11-bit identifier on preset 32 they
  read `T:C0 R:80`, which this project cannot explain.
- `STPC` is answered `OK` at an idle prompt after a transmit line and again with the
  protocol already closed. The raw preset stays selected after it.
- A restarted adapter (after `ATWS`, preset 32 stored): each of the `STPX` lines above,
  and `ATSH 000FFFFE`, `ATAT0`, `ATAT1`, `STFPA 00000000, 00000000`, `STM 3`, `STPC`,
  `ATCRA`, `ATCM 00000000`, `ATCF 00000000`, `STP 32` and `STP 33`, each with the
  terminator, were echoed and answered `?`.

### On a vehicle, by `docs/first-vehicle.md`

Seen from the adapter's side, in the order of that document:

- Step 4 (listening at a proven bit rate): the format of a frame line on a raw preset,
  what `STM n` counts and how its reply ends, `STOPPED` on a live bus, which frames
  the filters let through (#111). Which identifiers a bus carries, and so which
  filters a capture needs.
- Step 5a (entering and leaving a session, nothing sent): the bit rate check
  `STM 3` with an all-zero filter on a bus with traffic, and that leaving puts the
  read path back: a request on the ISO 15765 preset afterwards is answered as before.
- Step 5b (one read of one unit): that a frame of eight bytes goes out as written, by
  the unit's answer in the framing, and how that answer is printed. The Volvo P1
  framing as described in section 5, for that one read. `obdkit raw-read` sends
  it (`docs/cli.md`, "Raw reads").

### With a second interface on a bus (#116, #4)

What no answer shows. A bench bus with a second interface would show these without a
vehicle. It is not a condition for the steps above:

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
- The bit rate check on a bus at another bit rate: silence or `<RX ERROR`, and no
  error flag from the adapter (#111).
- That a request on the ISO 15765 preset after leaving is the same frame as before the
  session.
- That the adapter transmits nothing of its own in the response window of a raw frame:
  in particular no flow control frame in answer to a frame whose first byte reads as an
  ISO 15765 first frame (`1x`), which some answers of a manufacturer framing will.
  Flow control is on (`ATCFC1`, which the read path needs), and the manual says only
  that the adapter never sends flow control frames while monitoring.

And on the adapter with nothing on the plug, still to do: a restarted adapter with a
raw preset stored given tails of the form hex digits then `|ATSS` (`00|ATSS`,
`0000, t:200|ATSS`), as `90|ATSS` and `F8|ATSS` were given to one with an ISO 15765
preset stored. They are taken to be refused the same way.

## 8. Decisions

**R1. A capture is kept as it is heard, and is confirmed whole or not at all.**
`Adapter::listen_with` hands every frame over as soon as its line has been read and
checked, and its result says whether the frames handed over are the whole capture:
every frame the adapter printed, with the end the call must have had and every line of
leaving confirmed. Anything else is not confirmed, with the reason: a restart, `BUFFER
FULL` or another fault message, a line that fails the checks of the host, or an end
that was not confirmed (a stop not answered as it must be, a pulled cable, a leave not
confirmed). The frames handed over before are kept by the caller and marked not
confirmed. `obdkit listen` writes each to its capture as it arrives and ends the file
with a line that says which of the two it is, so a capture without that line, as one
whose command crashed, reads as not confirmed.

So `BUFFER FULL` keeps the frames before it, marked not confirmed, and is still an
error: the listen fails, and on a vehicle the procedure stops. Nothing after the
message is handed over. A capture with a hole in an unknown place is the wrong thing to
build an operation's evidence on, and the mark says so; what it rules out is losing
frames that were heard, which a crash, a pulled cable or an overflow at the end of a
long listen would otherwise cost in full. `Adapter::listen` returns nothing partial
anywhere, as the rest of the crate: it keeps the frames to the end and returns them
only when they are confirmed, and the error otherwise. The error is how the caller
learns to narrow the filters.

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

As built (`obdkit raw-read`, `docs/cli.md`, "Raw reads" and "The sanctions file"):

- The file is `local/sanctions.json`, read only where git does not track it. An entry
  names a vehicle, a raw preset, a framing and, unit by unit, the one identifier the
  unit answers from and what may be read from it: identifiers, blocks, the trouble
  codes, as `UnitReads` holds them. The format has no field for a frame given by its
  bytes or for a silent bus, a field it does not have is refused, and every entry is
  given to `RawSanction::reads` when the file is read, so the driver's refusals are
  the file's.
- The operator names the entry on the command line, with the reads to make now, so
  that what the entry does not name is refused before the adapter is opened. The
  entry is not looked up by the VIN: the VIN is read over the checked read path and
  has to be the one the named entry carries. The session's sanction names the reads
  of that command and nothing else of the entry.
- The second form is not built (#139). The public descriptions put the VIN in the
  identity block of the P1 framing, whose frames the driver joins, and one of them
  describes where it stands. The tool decodes nothing of that block. In its place an
  entry can say that the vehicle offers no VIN. The tool then
  asks OBD service 09 all the same and enters the session only if a control unit
  answers and none offers one. If none answers service 09, one has to answer `01 00`
  with a proof of the framing: silence gets no session. Nothing then identifies the
  vehicle but the operator having named the entry, and the tool says so.
- The tool enters a session only on the high speed bus at 500 kbit/s, with a protocol
  on that bus, and only after a request on that protocol has been answered in the
  same command:
  the answer that carries the VIN, or for a vehicle that offers none the answer to
  `09 00` or to `01 00`. An entry for a medium speed preset, and a protocol on another
  bus or at another bit rate, are refused before the adapter is opened (#141).
- The frame of a read is built by the driver (`Framing::read_request`), which sends
  nothing by building it, and a test holds every frame it builds against the read
  list. After the session the tool can send `01 00` and require the framing proven,
  to show that the read path is back.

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

**R7. Answers are joined in the driver and decoded in the tool, and neither guesses.**
How the frames of an answer belong together is part of the framing, like the marker of
a request: it is written down once, next to the read list, and tested there against
frames cut by the public description (`src/answer.rs`). Joining returns one whole
message or an error, never a part. What stops the first raw read on a vehicle is
decided by the same rule (`Framing::answer_start`): the first frame has to start a
message whose counted bytes carry the unit address, the service plus `40` and what
was asked for. What a message holds is the tool's (`obdkit raw-read`): it decodes
only a layout that a public source states, prints no byte, part number or digest of
an answer unless identifiers are shown, holds an answer against whatever check its
layout offers, says where there is none, and treats an answer that does not fit its
layout as not decoded. Data that would give
bytes a meaning stays out of the tracked tree (D7 of `docs/write-gate.md`).

## 9. Status

- Raw receive is built and has its status in `docs/driver.md`: every line of it has
  been sent to a real adapter with no bus, and no frame has been received (#111).
  Handing frames over as they arrive, ending a listen early and a cable pulled while
  the adapter monitors have run against the simulated adapter only.
- Raw transmit is built for single frames (`docs/driver.md`, "Raw sessions", and its
  Status section). Every part of it has run against the simulated adapter.
- On a real adapter with no bus: every line of entering, sending and leaving has been
  typed by hand and is in two recorded fixtures, one of a session refused because
  nothing was heard, and one of a session on a bus taken to be quiet (cargo feature
  `bench`) whose one frame ended in `CAN ERROR`. Section 7 has the results.
- On a bus: nothing. No raw frame of the driver's has been on a bus, no answer has
  been received, and the bit rate check has heard no frame.
- Not built: messages of several frames and everything else that writes
  (`docs/write-gate.md`).
- Joining an answer of several frames, and decoding what it holds, are built and have
  run against frames written by hand from the public descriptions: in the driver's
  tests, through a session of the simulated adapter, and in the tool's tests against
  its scripted adapter. No answer of a control unit has been joined or decoded. The
  markers and the layouts are all from public descriptions, and confirming them on a
  vehicle is #145.
- The command-line side is built: `obdkit listen` and `obdkit raw-read`
  (`docs/cli.md`). With nothing on the adapter's plug `listen` has run on all four
  presets and heard nothing. `raw-read` ends there at its first request, which asks
  the vehicle for its VIN, so its raw session has only run against the scripted
  adapter of the tool's tests.
- On a vehicle: nothing. The first time follows `docs/first-vehicle.md` in order.
  Listening is its step 4, at a bit rate an answered request has proven. Raw transmit
  is its step 5: a session entered and left, then one read of one unit, whose answer
  in the framing is the proof that the frame went out as written (#116). The read
  path's own proof (#99) is enforced by the driver before that, and what a sanction
  may name beyond the first read is #119. What needs a second interface on the bus
  stays open in #116 and #111.
- From the manual and not confirmed: everything in section 4 about `t:`, `ATAT0`, `r:0`,
  segmentation on a raw preset, acknowledging, and what CAN formatting does to a raw
  request and to answers. The adapter accepts each of those lines, which is all that
  no bus can show.
- The Volvo P1 framing is from public descriptions. The bus speeds and pins are from
  the same sources. None of it has been sent to a control unit (#119).
