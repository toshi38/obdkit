# The adapter driver (`obdkit-stn`)

A Rust library that drives an OBDLink / STN adapter over its serial port: initialise it,
identify it, select a CAN protocol, send a read-only diagnostic request and get the complete
answers back.

## Quick start

```sh
cargo run --bin obdkit-adapter -- info     # identity, supply voltage, selected protocol
cargo run --bin obdkit-adapter -- probe    # OBD service 01 PID 00 on 500 kbps CAN
```

Both take `--port /dev/cu.usbserial-XXXX` and `--baud N` (the rate the adapter is set to;
115200 unless it has been changed). With no vehicle attached `probe` ends with a CAN error,
which is the adapter saying it has no bus.

```rust
use obdkit_stn::{Adapter, CanId, CanTarget, Protocol, ReadRequest};

let mut adapter = Adapter::open("/dev/cu.usbserial-XXXX", 115_200)?;
adapter.set_protocol(Protocol::HsCan500Kbps)?;

let engine = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap())?;
let answers = adapter.can_request(&engine, &ReadRequest::new(&[0x22, 0xF1, 0x90])?)?;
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

`Adapter` is the only way this crate talks to a vehicle, and it is limited on three sides:

- **Services.** `Adapter::can_request` takes a `ReadRequest`, which can only be built from
  a service on the read-only list in `src/request.rs`: OBD services 01, 02, 03, 05, 06, 07,
  09 and 0A; KWP2000 12, 13, 17, 18, 1A and 21; UDS 19 and 22; and tester present (3E).
  Clearing fault codes, session changes, security access, writes, I/O control, routines and
  transfers are refused before anything is sent. Tester present does not change a control
  unit, but it does keep alive a session that another tester has opened.
- **Size.** Requests are limited to 7 bytes, an ISO 15765-2 single frame.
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

One case sends a request somewhere other than its target. If the adapter restarts and the
driver has not seen it by the time the request is written, that request reaches an
adapter that is back on its defaults. It broadcasts the request on the functional address
7DF and, if a control unit starts a long answer, sends a flow control frame on that unit's
answering identifier minus 8. (On a 29-bit protocol the manual gives the defaults as the
functional address `18DB33F1`, and flow control on `18DA tt F1` for a long answer from
`18DA F1 tt`.) The reply then reveals the restart and everything stops. The
request is still one of the read-only services. When this can happen depends on the
restart check, which is on unless the caller turns it off:

- With the check (`RestartCheck::BeforeEachRequest`, the default), the adapter has to
  restart after it has answered the check and before it acts on the request, a few
  milliseconds later, and no byte of its banner may reach the driver in that time.
- Without it (`RestartCheck::Off`), a restart at any time since the last command is
  enough, as long as no byte of its banner reached the driver: a banner that was lost, or
  one arriving in the instant between the driver's last look at the line and its write.

See "The restart check" below.

Selecting a protocol does not transmit; the first request opens the bus. Choose the
protocol that matches the bus: an adapter transmitting at the wrong bit rate disturbs the
other units on it.

## Layers

| Module | Job |
| ------ | --- |
| `link` (private) | A byte pipe: a serial port, or the simulated adapter in tests. |
| `channel` (private) | One command in, one reply out, ending at the adapter's `>` prompt. |
| `adapter` | Typed operations and the per-target adapter setup. |
| `isotp` | Parses the frame lines the adapter prints and reassembles multi-frame messages. |
| `request` | The read-only request type. |
| `error` | Errors, including every fault message in the adapter manual. |

## Design notes

**Who does what in ISO 15765-2.** The adapter formats the outgoing single frame and sends
the flow control frame that lets a control unit continue a long answer; both are timing
sensitive. The host only puts the received frames back together, which has no timing in it.
The adapter runs with headers on, so every received frame is printed with its identifier and
protocol control byte.

**Initialisation.** A warm reset (`ATWS`), then every setting the driver depends on is set
explicitly, because the adapter's power-on defaults are programmable: echo off (`ATE0`),
no line feeds (`ATL0`), no spaces (`ATS0`), headers on (`ATH1`), the length digit on
(`ATD1`), CAN formatting on (`ATCAF1`), flow control on (`ATCFC1`), adaptive timing on
(`ATAT1`). The device must then answer `STI` with a firmware name starting `STN`.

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
not eight apart. Unless the restart check is off, the transmit identifier is then sent
once more directly before every request (see "The restart check"). The setup is cached. It is sent again when the target or protocol changes,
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
control character.

**Resynchronising.** A character arriving while a command runs interrupts it. Before the
first command, after a timeout, and whenever input arrives unprompted (including bytes that
follow a prompt in the same read), the channel waits for the line to go quiet, sends a
single space (which interrupts a running command and is ignored at the start of an idle
line) and then `ATI`, and checks the answer. A late reply to an earlier command can arrive
first, so after a wrong answer the driver waits for a full quiet period and asks again,
three attempts in all. An adapter found streaming (left in a monitoring mode) is stopped
by the space.

Once echo is off, a good identity answer is confirmed by asking a second time: the banner
of an adapter that has just restarted reads the same as the answer, but a restarted adapter
echoes the question. This narrows the window without closing it, since the adapter could
restart between the two questions. What keeps a request off the bus in that case is the
next rule.

**No request on a setup made before a resynchronisation.** The channel counts its
resynchronisations. The target setup is trusted only while that count is unchanged since
the setup was completed, so a resynchronisation during any command, or in the middle of
the setup itself, makes the driver set the target up again (three attempts, then an
error). If the line turns out not to be idle at the moment the request is about to be
written, the request is refused. So the first command after any resynchronisation is a
setup command, never a request, and a restarted adapter gives itself away by echoing it.

**Adapter restarts.** If the adapter loses power briefly, or wakes from sleep, it restarts
with its default settings and prints a banner unprompted. (The manual says a wake from
sleep performs the same reset as `ATWS`.) The stored protocol preset survives, so a
restarted adapter would happily transmit. Three mechanisms catch this, and the restart
check described below puts the third of them directly in front of every request:

- Once initialisation has turned echo off, every byte the driver receives passes through
  one scanner that looks for the banner (`LV RESET` or `ELM327`), wherever it falls:
  between commands, inside a reply, after a prompt in the same read, or split across
  reads. The scanner is off only while the driver asks the adapter to identify itself.
- Any input at all arriving between commands is unexpected. The driver waits for the line
  to go quiet and resynchronises before sending the next command.
- Initialisation turns echo off, and a restart turns it back on. A reply that starts with
  an echo of the command therefore proves a restart, even if no banner was ever seen.
  Initialisation checks that this works: after the reset, the command that turns echo off
  must itself come back echoed. An adapter whose echo default has been programmed off is
  refused.

Once a restart is detected, no further command is sent and every operation returns
`Error::AdapterReset` until `Adapter::reinitialise` succeeds. The protocol then has to be
selected again. When the banner is seen before the next command is written, which is the
usual case, that command is never sent. The echo check can only fire after a command has
been sent. If that command is a request, it has gone out on the adapter's defaults by
then, which is the case described under "What it will and will not send" and what the
restart check is for. A late identity reply can also be mistaken for a banner; the cost
is an unnecessary reinitialisation.

**The restart check.** Unless it is turned off, the last command before every request is
the target's transmit identifier, sent again: `ATSH 7E0` before a request to 7E0,
`ATSH 18DA10F1` on a 29-bit protocol. The request is sent only if the reply is the single
line `OK` and is not echoed.

| Adapter | Reply to `ATSH 7E0` | The driver |
| ------- | ------------------- | ---------- |
| Set up by this driver | `OK` | sends the request |
| Restarted, on its defaults | `ATSH 7E0`, then `OK` | reports `Error::AdapterReset`, sends nothing more |

What a passed check shows, at the moment the adapter read the command:

- The adapter had not restarted since initialisation turned its echo off. A restart turns
  echo back on, and initialisation refuses an adapter on which it would not. This is an
  inference from one setting to all the others: the filters, the flow control pairs, the
  response timeout and the protocol are not looked at. They are as the driver left them
  because nothing but a restart or the driver changes them, and the driver sets the
  target up afresh after every reply it did not expect.
- The adapter transmits on the target's identifier. This does not rest on the inference:
  the command that was answered `OK` is the one that sets it.

What it does not show: anything about a program other than this driver writing to the
adapter, and anything that happens after the reply.

Why this command. The manual was searched for one whose reply differs between an adapter
set up for a target and one back on its defaults:

| Candidate | What its reply would show | Why not |
| --------- | ------------------------- | ------- |
| A command that prints the transmit identifier, the filters, the flow control pairs or the response timeout | The setup itself | The manual has none. Firmware 5.13.1 answers `?` to `STPTOR`. |
| Any query (`ATRV`, `STPR`) | No restart, by the missing echo | Shows nothing about the target. `STPR` prints the protocol number, which a restart keeps. |
| `ATRD`, a byte stored with `ATSD` | Nothing | The byte is kept in non-volatile memory, so a restart does not clear it. |
| `STDICPO`, the power-on reset count | No power cycle since a value read earlier | The manual says it counts power cycles and firmware updates. It does not say that a low voltage reset or a wake from sleep counts. |
| `STDITPO`, seconds since the last power cycle | The same, to the second | The same. |
| `STBC 1`, batched commands, as a marker | A setting the manual says "will not survive a reset or power cycle" | No command prints it. The one documented effect on a single command is that five commands which store text in the adapter are answered `?` while it is on. Sent to a restarted adapter, any of them would store that text. |

So the echo is the only thing a reply shows of a restart, any command carries it, and
`ATSH` is the one that also puts the transmit identifier beyond doubt. According to the
manual it changes nothing else here: `ATSH` updates the flow control filter only "while
in the automatic filtering mode", which ends "when the user clears the flow control
filters, adds a flow control filter", and the setup has done both.

What the check cannot do. The check and the request are two commands, and the adapter can
restart between them. A request written then is broadcast exactly as described under
"What it will and will not send", unless a byte of the banner reaches the driver first:
the driver looks at the line once more before writing, and anything there stops the
request. The time in which a restart is not seen runs from the adapter answering the
check to the adapter acting on the request:

- `OK` and the prompt on their way to the host: 5 characters, 0.4 ms at 115200 baud.
- The driver's look at the line for unprompted input: 1 ms.
- The request line on its way to the adapter: 3 to 15 characters, 0.3 to 1.3 ms.

That is about 2 to 3 ms at 115200 baud, computed, plus what the USB serial converter and
the operating system add in each direction, which has not been measured. A converter that
holds received bytes back for a latency timer (16 ms is a common default) adds that much
to the first item. On the simulated adapter's clock the time is the 1 ms of the second
item. Whether a real adapter can restart and be ready for a command within such a time is
not known. If it is still starting when the request arrives, it may lose the line or
read only the end of it, and what it does with half a line has not been looked at.

When the check does not pass, no request is sent:

- An echoed reply, a banner or `LV RESET` anywhere in it: `Error::AdapterReset`, and
  everything stops until `Adapter::reinitialise`, as for any detected restart.
- Any other reply (a fault message, another word, more or fewer lines than one): the
  error for that reply. No reply: `Error::Timeout`. The next request sets the target up
  from the start and checks again.
- Input after the check's prompt, or a resynchronisation on the way to the check: the
  rule above applies. The check then stands on a setup that is no longer trusted, so the
  setup and the check are sent again (within the same three attempts), or, if the input
  came after the check, the request is refused.

Whether to check is a setting of the `Adapter`, not of a request:
`Adapter::set_restart_check` and `Adapter::restart_check`. It starts as
`RestartCheck::BeforeEachRequest` and `reinitialise` leaves the caller's choice alone.
The check costs one more exchange with the adapter per request (a few milliseconds of
line time plus the same converter delays, not measured). `RestartCheck::Off` saves that
for a caller that polls quickly, and accepts the broadcast described above for it. That
is a fair trade only because every request this crate can send is a read. The setting is
read in one place, where a request is about to be written, and nothing that changed a
vehicle could be allowed to depend on it.

**No partial data, and no answer only when the adapter says so.** A fault message after
data (`BUFFER FULL`, `<RX ERROR`, `<DATA ERROR`), a frame out of sequence, or a message
still incomplete at the end is an error. So is every line that is neither a message of
the adapter's nor a whole frame with a matching length digit.

An empty list means that nothing answered, and it is returned for one reply only: the
single line `NO DATA`, which is what the manual has the adapter print when "there was no
response from the vehicle before a timeout occurred". Everything else that carries no
message is an error that says what was received:

- A reply with nothing before the prompt (`Error::UnexpectedReply`). The adapter is not
  documented to answer a request that way. It is what a prompt belonging to something
  else looks like, with the real reply still to come.
- `NO DATA` together with frames or with another `NO DATA` (`Error::UnexpectedReply`,
  with all the lines). The data is not returned. `NO DATA` together with a fault message
  is that fault (`Error::Fault`), and together with a line that is not a frame it is the
  error for that line (`Error::Reassembly`).
- A flow control frame, alone or among other frames (`Error::Reassembly`, with the
  frame). A control unit sends one in answer to the first frame of a long request, and
  every request this driver sends is a single frame.

So a list of messages is empty only after `NO DATA`, and never because frames were
passed over.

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

## Status

Run against a real OBDLink EX (STN2232, firmware 5.13.1) with no vehicle attached:

- Initialisation, identity, voltage and protocol description (`obdkit-adapter info`),
  with every setting but the length digit.
- The length digit setting, typed by hand after `ATWS`, `ATE0`, `ATL0`, `ATS0` and
  `ATH1`: `ATD1`, `ATD0` and `ATD1` again are each answered `OK`. The driver's own
  initialisation with `ATD1` in it has not been run against the adapter, and no frame
  line has been seen with the digit on.
- Protocol selection, the setup for the OBD functional target, and a request ending in the
  adapter's CAN error (`obdkit-adapter probe`).
- The commands for 29-bit targets, typed by hand and each answered `OK`: `STP 34` and
  `STP 36` with the protocol descriptions quoted under "29-bit identifiers", and on preset
  34 `ATSH 18DA10F1`, `ATSH 18DB33F1`, `STFAC`, `STFFCA 18DAF110, 1FFFFFFF`,
  `STFFCA 18DAF100, 1FFFFF00`, `STCFCPC` and `STCFCPA 18DA10F1, 18DAF110`. Also that
  `ATSH 7E0` on preset 34 and `ATSH 18DA10F1` on preset 33 are answered `OK`. The driver
  itself has not been run against the adapter with a 29-bit target.
- The timing commands, typed by hand: `ATAT0`, `ATAT1` and `ATAT2` are answered `OK`, as
  are `STPTO 5100`, `STPTO 102`, `STPTO 0`, `STPTO 65535`, `ATST 19` and `ATST 00`.
  `STPTO 65536` is answered `?`. `ATPPS` lists programmable parameter 2A with the value 04
  and not switched on by the user, so the factory default applies, in which the
  processing of `7F xx 78` is enabled. What these settings do on a bus has not been seen.
- The simulated adapter reproduces behaviour recorded from the same adapter: the reply
  framing, the echo, the banner after a warm reset, the protocol preset surviving that
  reset, the answer to an unknown command, and the empty-line repeat.

**The first thing to check on a bus: what a frame line looks like with the length digit
on.** The driver reads no answer at all unless the digit equals the number of data bytes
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
- Replies that carry no message: a reply with nothing before the prompt, `NO DATA` next
  to other lines, and flow control frames from a control unit are errors. Whether a real
  adapter ever prints any of these has not been seen.
- The setup for a single control unit, response timeout changes, switching adaptive timing
  and closing the protocol.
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
- The restart check. No part of it has run against a real adapter: that `ATSH` sent
  again after the filters and pairs are set is answered `OK`, that it leaves the filters
  and flow control pairs alone (the manual's wording on automatic filtering, quoted under
  "The restart check"), and that the reply to it is echoed after every kind of restart.
  The time in which a restart is not seen is computed, not measured.
- Restart detection and recovery. The banner text after a voltage dip is taken from the
  manual, not observed. The protocol preset was seen to survive a warm reset; whether it
  survives a loss of power has not been checked. If it does not, a restarted adapter would
  search for a protocol when it receives a request, which transmits on more than one bus
  speed.

Not modelled by the simulated adapter, so untested: the receive timeouts for flow control
and consecutive frames (`STCTOR`), the transmission timeout (`STPTOT`), a long answer
whose first frame arrives after the adapter has stopped listening for one request and
while it is listening for the next, frames that reach the bus while the adapter is
restarting, and an adapter that is still starting when a command line arrives and reads
only the end of it. The simulated adapter restarts in no time at all.

Not supported: 29-bit identifiers outside ISO 15765-4 normal fixed addressing with the
tester at F1 (other tester addresses, mixed addressing, J1939), 29-bit identifiers on
medium speed CAN, extended addressing, requests longer than one frame, raw CAN, K-line and
J1850 protocols, bus monitoring, and changing the adapter's baud rate.

The serial link is tested over a pseudo-terminal, not a real serial port. The command-line
tool has tests for its argument handling and port discovery, not for its actions.

## Tests

```sh
cargo test
```

`src/sim.rs` is a simulated adapter on a simulated bus, compiled only for tests. It uses
nothing from the driver except the `Link` trait. It does share its author's reading of the
manual, which is why the status section separates what a real adapter has confirmed from
what it has not.

The tests that use it do not run on real time. The driver measures every wait on the clock
of its link (`Link::now`). For a serial port that is the system clock. The simulated
adapter keeps a clock of its own: a read that finds nothing to read moves it to the moment
the next output becomes readable, or on by the read's timeout, and returns at once. A test
that needs time to go by says so to the simulator. So a five second wait takes no time to
test, and no result depends on how busy the machine is. Only the tests of the serial link
itself, over a pseudo-terminal, use real time.
