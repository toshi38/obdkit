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
    legislated OBD functional address (7DF, with answers from 7E8 to 7EF).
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
driver has not seen it by the time the next request is written, that request reaches an
adapter that is back on its defaults. It broadcasts the request on the functional address
7DF and, if a control unit starts a long answer, sends a flow control frame on that unit's
answering identifier minus 8. (On a 29-bit protocol the manual gives the defaults as the
functional address `18DB33F1`, and flow control on `18DA tt F1` for a long answer from
`18DA F1 tt`.) The reply then reveals the restart and everything stops. The
request is still one of the read-only services. This needs either a restart of which no
byte reached the driver, or a banner arriving in the instant between the driver's last
look at the line and its write. See "Adapter restarts" below.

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
no line feeds (`ATL0`), no spaces (`ATS0`), headers on (`ATH1`), no length digit (`ATD0`),
CAN formatting on (`ATCAF1`), flow control on (`ATCFC1`), adaptive timing on (`ATAT1`).
The device must then answer `STI` with a firmware name starting `STN`.

**Per-target setup.** For each new target the driver sends, in this order: the transmit
identifier (`ATSH`), normal addressing (`STCAF 0`), clear all filters (`STFAC`), clear the
flow control address pairs (`STCFCPC`), a flow control filter for the expected answers
(`STFFCA`) and, for a single control unit, the pair that says which identifier flow control
frames go out on (`STCFCPA`). The pair matters when request and response identifiers are
not eight apart. The setup is cached. It is sent again when the target or protocol changes,
after `close_protocol`, and after any request that failed for any reason.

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
- *Received frames.* With headers on, spaces off and the length digit off, the driver
  expects each frame as the identifier in eight hex digits followed by the data bytes,
  for example `18DAF110064100BE3FA813`. The manual shows 29-bit identifiers as four bytes
  wherever it writes one, but has no example of a received 29-bit ISO 15765 line, so this
  format is the least certain point.
- *Line parsing.* The selected protocol decides how a line is cut: three identifier digits
  on an 11-bit protocol, eight on a 29-bit one. The length of the line is never used to
  guess. With whole data bytes an 11-bit line has an odd number of digits and a 29-bit line
  an even number, so a line of the other kind is an error.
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
with its default settings and prints a banner unprompted. The stored protocol preset
survives, so a restarted adapter would happily transmit. Three mechanisms catch this:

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
been sent, which is the case described under "What it will and will not send". A late
identity reply can also be mistaken for a banner; the cost is an unnecessary
reinitialisation.

**No partial data.** A fault message after data (`BUFFER FULL`, `<RX ERROR`,
`<DATA ERROR`), a frame out of sequence, or a message still incomplete at the end is an
error. `NO DATA` is not an error: it returns an empty list.

## Status

Run against a real OBDLink EX (STN2232, firmware 5.13.1) with no vehicle attached:

- Initialisation, identity, voltage and protocol description (`obdkit-adapter info`).
- Protocol selection, the setup for the OBD functional target, and a request ending in the
  adapter's CAN error (`obdkit-adapter probe`).
- The commands for 29-bit targets, typed by hand and each answered `OK`: `STP 34` and
  `STP 36` with the protocol descriptions quoted under "29-bit identifiers", and on preset
  34 `ATSH 18DA10F1`, `ATSH 18DB33F1`, `STFAC`, `STFFCA 18DAF110, 1FFFFFFF`,
  `STFFCA 18DAF100, 1FFFFF00`, `STCFCPC` and `STCFCPA 18DA10F1, 18DAF110`. Also that
  `ATSH 7E0` on preset 34 and `ATSH 18DA10F1` on preset 33 are answered `OK`. The driver
  itself has not been run against the adapter with a 29-bit target.
- The simulated adapter reproduces behaviour recorded from the same adapter: the reply
  framing, the echo, the banner after a warm reset, the protocol preset surviving that
  reset, the answer to an unknown command, and the empty-line repeat.

Run only against the simulated adapter, and still to be confirmed on a vehicle:

- For 29-bit identifiers, everything beyond the adapter accepting the commands: the
  format of received 29-bit frame lines, which frames the filters let through, which
  identifier the adapter sends flow control frames on, what a 29-bit preset transmits, and
  how frames of the other identifier length are treated. These follow the adapter manual;
  see "29-bit identifiers" above.
- Everything about answers: the format of received frame lines, which frames the filters
  let through, the adapter's flow control frames, and multi-frame answers. These follow the
  adapter manual.
- The setup for a single control unit, response timeout changes and closing the protocol.
- Restart detection and recovery. The banner text after a voltage dip is taken from the
  manual, not observed. The protocol preset was seen to survive a warm reset; whether it
  survives a loss of power has not been checked. If it does not, a restarted adapter would
  search for a protocol when it receives a request, which transmits on more than one bus
  speed.

Not modelled by the simulated adapter, so untested: adaptive timing, a control unit that
answers "response pending" and then takes longer than the timeout, and answers that
arrive after the adapter has stopped listening. The adapter's own response timeout is not
modelled either; tests only delay the adapter's replies as a whole.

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
