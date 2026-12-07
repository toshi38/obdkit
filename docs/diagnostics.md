# The diagnostic services layer (`obdkit-diag`)

A Rust library on top of the adapter driver: typed requests and decoded answers for OBD-II,
UDS and KWP2000, and discovery of the control units on a bus. It only reads.

## Quick start

```rust
use obdkit_diag::obd::{CodeKind, Value};
use obdkit_diag::{DtcStatus, Obd, Uds};
use obdkit_stn::{Adapter, CanId, CanTarget, Protocol};

let mut adapter = Adapter::open("/dev/cu.usbserial-XXXX", 115_200)?;
adapter.set_protocol(Protocol::HsCan500Kbps)?;

// OBD-II goes to the functional address, so every answer is per control unit.
let mut obd = Obd::functional(&mut adapter);
for unit in obd.current_data(0x0C)? {
    match unit.result {
        Ok(reading) => match reading.value {
            Value::Number { value, unit: symbol } => println!("{}: {value} {symbol}", unit.unit),
            other => println!("{}: {other:?}", unit.unit),
        },
        Err(error) => println!("{}: {error}", unit.unit),
    }
}
for unit in obd.trouble_codes(CodeKind::Stored)? {
    for code in unit.result? {
        println!("{}: {code}", unit.unit);
    }
}

// UDS goes to one control unit.
let engine = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap())?;
let mut uds = Uds::new(&mut adapter, engine)?;
let record = uds.read_data_by_identifier(0xF18C)?;
let confirmed = uds.dtcs_by_status(DtcStatus(0x08))?;
```

## What it sends

Every request is built as an `obdkit_stn::ReadRequest` and handed to a `Transport`, a trait
with one method that takes a `ReadRequest` and a `CanTarget`. The crate has no other way
out, so it cannot send a service the driver refuses, and it adds nothing to the driver's
list of read-only services. `Transport` is implemented for `obdkit_stn::Adapter`.

The services it uses: OBD 01, 02, 03, 07, 09 and 0A; UDS 19 and 22; KWP2000 1A and 21.
Within service 19 it sends sub-functions 01, 02, 03, 04, 06 and 0A, all of which read, and
never sets the bit that asks a control unit to suppress its answer.

Every request it builds is 6 bytes or fewer. The driver's limit is 7 bytes, except UDS 22
with 4 to 32 identifiers to one control unit. This layer still sends one identifier per
request: reading several at once needs, for UDS, an answer that can only be taken apart by
someone who knows the length of each record (#39).

## From messages to answers

The driver returns every complete message in arrival order, including "response pending"
ones, and an answer to an earlier request can arrive among them. This layer sorts the
messages by the control unit they came from and looks at each one on its own:

| A message that is | Counts as |
| ----------------- | --------- |
| The positive response to the service, repeating the identifier of the request | The answer |
| `7F`, the service, `78` | Pending |
| `7F`, the service, another code | The answer: `Error::Negative` with the service and the code |
| A positive or negative response to another service, or a positive response for another identifier | A stray: set aside |
| Too short to tell: empty, a positive response that ends before the identifier, a negative response that is not 3 bytes | A stray: set aside |

Each control unit then gets one outcome:

- exactly one answer: that answer, wherever the pending messages and strays fall around it;
- no answer but a pending message: `Error::PendingWithoutAnswer`;
- more than one answer: `Error::BadAnswer` with `AnswerFault::SecondAnswer`, which carries
  the first message, and the second as the error's `response`. Any after the second are
  listed as strays;
- nothing but strays: `Error::BadAnswer` with the first stray and the reason it is one.

A message from an identifier outside the target fails the whole exchange.

Nothing is dropped silently. Every message received is the answer, a pending message,
part of an error, or a stray. `Obd::strays`, `Uds::strays` and `Kwp::strays` list every
message set aside during the latest operation, with the control unit it came from; the
list is empty after an operation that failed before any message was sorted.

Negative response codes are a typed enum, `NegativeResponseCode`, covering the table of
ISO 14229-1. A code the table does not define is kept as `Other` with its byte.

## Errors, not guesses

`Error::BadAnswer` carries an `AnswerFault`, an enum a caller can branch on, and the whole
message as received. `AnswerFault::is_mismatch` is true when the message provably answers
something else (another service, identifier or record, a range that was not announced, an
identifier outside the target) and false when it is, or may be, a bad answer to the
request. `StatusOutsideMask` is on the false side: a status the mask cannot have selected
comes either from an answer to another mask or from a control unit that does not apply
the mask, and the message does not say which. There is no partial result: a list of
supported identifiers that fails in its third range is an error for that control unit, not
two ranges.

What is checked before a value is returned:

| Request | What the answer must repeat | What else is checked |
| ------- | --------------------------- | -------------------- |
| OBD 01 | The PID | Data length of a decoded PID |
| OBD 02 | The PID and the frame number | Data length of a decoded PID |
| OBD 03, 07, 0A | Nothing: the answer carries no identifier | The count against the bytes that follow |
| OBD 09 | The information type | The count against the bytes that follow, item lengths, characters |
| UDS 22 | The data identifier | At least one byte of data |
| UDS 19 01 | The sub-function | Length; a count above zero needs the status mask to overlap the availability mask |
| UDS 19 02 | The sub-function | Whole entries; every code's status overlaps the status mask (the availability mask is not used: a unit that reports it wrongly would fail every list) |
| UDS 19 03, 0A | The sub-function | Whole entries |
| UDS 19 04, 06 | The sub-function and the trouble code | When records are present, the first record number: the one asked for, any for FF, and 90 to EF for extended data FE (all regulated OBD records) |
| KWP2000 1A, 21 | The option or local identifier | At least one byte of data |

What cannot be checked, because the protocol does not send it back:

- Which of two identical requests an answer belongs to. This is the most common case:
  when the same PID or data identifier is polled, a late answer to the previous request
  is taken as the answer to the current one, with the previous value.
- The status mask of UDS 19 01 and 02. The answer carries the control unit's availability
  mask, not the mask that was asked. A status that the mask cannot have selected is caught;
  an answer to the same sub-function with another mask whose codes happen to fit is not.
- Which request an answer to OBD 03, 07 or 0A belongs to. They carry no identifier.
- Which request a negative response belongs to. It names the service and nothing else. A
  late "response pending" from an earlier request of the same service likewise gives the
  current request `Error::PendingWithoutAnswer` if its own answer does not come.
- Record numbers after the first in an answer to UDS 19 04 or 06, whose layout is defined
  per control unit.

Two answers to one request are reported as an error; a single late one is taken as the
answer. The driver says the same from its side: a returned message is not proven to answer
the request it is returned with (`docs/driver.md`).

Operations on the functional address return `Vec<UnitResult<T>>`: one entry per control
unit that sent anything, each with its own `Result`. One unit's refusal or malformed answer
does not hide another unit's value. An empty list means nobody answered. Operations on one
control unit return a plain `Result` and `Error::NoAnswer` when it stays silent.

Fill bytes are accepted in four places, each a deliberate choice, and nowhere else:

- Whole zero codes (pairs of zero bytes) after the announced number of trouble codes in
  OBD 03, 07 and 0A. An odd number of extra bytes is an error, which also refuses an
  answer in the layout used off CAN (three codes, no count). An answer without a count
  cannot be told from a counted one in general: its first byte is read as the count, and
  if the rest happens to fit, the codes come out shifted.
- Up to three zero bytes in front of the 17 characters of a VIN, which is the 20-byte item
  of the layout used off CAN. More than three is an error.
- Zero bytes at the end of a calibration identification, and anywhere in an ECU name. An
  item of nothing but zero bytes is an empty string.
- Zero bytes after the last entry with anything in it in a UDS list of trouble codes
  (19 02, 0A) or of snapshots (19 03), whether they make up whole entries or not. An
  all-zero entry before a real one is kept as an entry. A code 000000 with status 00, or
  with record number 00, can therefore not be the last entry of a list.

Spaces are characters, not fill, and are returned as received. When a typed read refuses
an answer, the error holds the message, and `Obd::vehicle_info_raw` reads the data items of
a service 09 information type as bytes.

## OBD-II (`obd`)

`Obd::functional` uses the legislated functional address with 11-bit identifiers.
`Obd::with_target` takes any target: `CanTarget::obd_functional_29bit()` for vehicles with
29-bit identifiers, or one control unit.

**Supported identifiers.** `supported_pids` (service 01), `supported_freeze_frame_pids`
(service 02, for one frame) and `supported_info_types` (service 09) ask for identifier 00
and then 20, 40 and so on up to E0, for as long as some control unit says it has the next
range. Each control unit gets its own `Supported` set. A unit that announces a range and
does not answer for it has `Error::NoAnswer` as its result, and one that answers it with
an error has that error. A unit that did not announce a range keeps its list whatever it
sends while that range is read (a late answer, a refusal, pending): those messages are
listed as strays. The exception is a list with something in it for the range it did not
announce, which contradicts what it said and is `AnswerFault::UnannouncedRange` with the
message. A unit that first appears after range 00 has no list and gets that error too.

**Data.** `current_data` (service 01) and `freeze_frame_data` (service 02) return a
`Reading`, whose value is one of:

- `Value::Number` with a `Unit`, for the parameters in the table below;
- `Value::MonitorStatus` for PID 01 (also available as `monitor_status`): malfunction
  indicator, number of stored codes, spark or compression ignition, and for each monitor
  the vehicle supports whether it has completed. Bit 4 of bytes C and D of a spark ignition
  engine is `Monitor::GasolineParticulateFilter`; older references name it the A/C
  refrigerant monitor;
- `Value::TroubleCode` for PID 02 of a freeze frame;
- `Value::Raw` for every other parameter, with the data bytes as received.

| PID | Parameter | Formula (A, B: data bytes) | Unit |
| --- | --------- | -------------------------- | ---- |
| 04 | Calculated engine load | A × 100 / 255 | % |
| 05, 0F, 46, 5C | Coolant, intake air, ambient air, engine oil temperature | A - 40 | °C |
| 06 to 09 | Short and long term fuel trim, banks 1 and 2 | A × 100 / 128 - 100 | % |
| 0A | Fuel pressure (gauge) | A × 3 | kPa |
| 0B, 33 | Intake manifold absolute pressure, barometric pressure | A | kPa |
| 0C | Engine speed | (256 A + B) / 4 | rpm |
| 0D | Vehicle speed | A | km/h |
| 0E | Timing advance | A / 2 - 64 | ° |
| 10 | Mass air flow rate | (256 A + B) / 100 | g/s |
| 11, 45, 47 to 4C, 5A | Throttle and accelerator pedal positions, commanded throttle actuator | A × 100 / 255 | % |
| 1F | Run time since engine start | 256 A + B | s |
| 21, 31 | Distance with MIL on, distance since codes cleared | 256 A + B | km |
| 22 | Fuel rail pressure relative to manifold vacuum | (256 A + B) × 0.079 | kPa |
| 23, 59 | Fuel rail gauge pressure, fuel rail absolute pressure | (256 A + B) × 10 | kPa |
| 2C, 2E, 2F, 5B | Commanded EGR, commanded evaporative purge, fuel tank level, hybrid battery remaining life | A × 100 / 255 | % |
| 30 | Warm-ups since codes cleared | A | count |
| 3C to 3F | Catalyst temperatures | (256 A + B) / 10 - 40 | °C |
| 42 | Control module voltage | (256 A + B) / 1000 | V |
| 43 | Absolute load value | (256 A + B) × 100 / 255 | % |
| 44 | Commanded equivalence ratio | (256 A + B) / 32768 | ratio |
| 4D, 4E | Time run with MIL on, time since codes cleared | 256 A + B | min |
| 5E | Engine fuel rate | (256 A + B) / 20 | L/h |

PIDs 0B and 10 use the standard scaling. SAE J1979 lets a vehicle announce a different
full-scale value for them in PIDs 4F and 50. This layer does not read those, so on such a
vehicle the two values are scaled wrongly and nothing says so.

**Trouble codes.** `trouble_codes` reads stored (service 03), pending (07) or permanent
(0A) codes. On CAN the answer is a count followed by that many two-byte codes. Fewer bytes
than the count announces is an error; zero bytes after the announced codes are fill. A
zero code inside the count is returned as `P0000`. A `Dtc` prints in the SAE J2012 form:
`P0133`, `C0420`, `B1200`, `U0100`.

**Vehicle information.** Service 09 answers on CAN carry a count of data items:

- `vin` (information type 02): one item that is 17 characters (capital letters without I,
  O and Q, and digits) after at most three zero bytes in front of them;
- `calibration_ids` (04): items of 16 bytes, printable characters with zero bytes filling
  up the end;
- `calibration_verification_numbers` (06): items of 4 bytes;
- `ecu_name` (0A): one item of 20 bytes, printed without its zero fill, for example
  `ECM-EngineControl`;
- `vehicle_info_raw`: the items of an information type as bytes. The count must divide
  the bytes that follow into items of equal length; nothing else is checked. Types 00,
  20, 40 and so on are refused before anything is sent: they are the lists of supported
  types and have no count (`supported_info_types` reads them).

## UDS (`uds`)

`Uds::new` takes one control unit; the functional address is refused.

- `read_data_by_identifier` (service 22): the record of one identifier. The answer must
  repeat the identifier and carry at least one byte after it.
- `dtc_count` (service 19, sub-function 01): the status availability mask, the format
  identifier of the control unit's codes and the number of codes matching a status mask.
- `dtcs_by_status` (02) and `supported_dtcs` (0A): the availability mask and a list of
  three-byte codes, each with its status. With a status mask, every code's status must
  share a bit with it.
- `snapshot_identification` (03): which snapshots are stored, as code and record number.
- `snapshot_records` (04) and `extended_data_records` (06): the status of one code and the
  records stored for it. The record number is one record, or FF for all; for extended
  data FE asks for all regulated OBD records (numbers 90 to EF). The answer must repeat
  the code, and the first record present must be one that was asked for. The records are
  returned as bytes, because their layout is defined per control unit.

`DtcStatus` names the eight status bits of ISO 14229-1. A `UdsDtc` prints as six
hexadecimal digits; `code()` reads its first two bytes as an SAE J2012 code and
`failure_type()` gives the third, which is what those bytes mean in the SAE J2012-DA
formats.

## KWP2000 (`kwp`)

`Kwp::new` takes one control unit. `read_ecu_identification` (service 1A) and
`read_data_by_local_identifier` (service 21) return the data after the echoed identifier,
as bytes. A negative response code is named only where ISO 14230-3 and ISO 14229-1 define
it alike: 10, 11, 12, 21, 31, 33, 35, 36, 37 and 78. Every other code comes back as
`Other` with its byte.

The KWP2000 trouble code services (13, 17, 18) are not implemented.

## Discovery (`discover`)

Finds out which control units answer on the protocol the caller selected, and reads what
identifies each one.

```rust
use obdkit_diag::discover::{discover, Options, Plan};
use obdkit_stn::{Adapter, Protocol};

let protocol = Protocol::HsCan500Kbps;
let mut adapter = Adapter::open("/dev/cu.usbserial-XXXX", 115_200)?;
adapter.set_protocol(protocol)?;

let plan = Plan::new(protocol, &Options::default())?;
print!("{plan}"); // every request that may go out, before any does
let report = match discover(&mut adapter, &plan, std::thread::sleep) {
    Ok(report) => report,
    Err(stopped) => {
        // The kind of failure and the request, never what a control unit sent.
        eprintln!("{stopped}");
        *stopped.completed
    }
};
for unit in &report.units {
    println!("{} -> {} on {:?}", unit.request, unit.response, unit.protocol);
}
```

### Before a run

Discovery puts frames on a bus that the vehicle's own control units use. Run it only when:

- the vehicle is stationary, with the ignition on and the engine off;
- no other tester, scan tool or plugged-in dongle is active on the diagnostic connector;
- the protocol selected on the adapter is the one the bus runs at.

These conditions are the caller's to establish. Discovery cannot check any of them.

### Design

- **A plan first.** `Plan::new` builds the complete, ordered list of requests discovery may
  send, from the protocol and the caller's `Options`. It transmits nothing. A plan cannot
  be built any other way and cannot be edited, so the requests `discover` sends are among
  the ones the plan lists. Printing a plan is the dry run: each probe on its own line, the
  identifiers left out with the reason, what is read from a unit that answers, and the
  frames the adapter may send by itself while the plan runs (see "Frames the adapter sends
  by itself" below), which no plan can rule out.
- **One protocol.** The plan is made for the protocol the caller has selected on the
  adapter, and `discover` never selects one. Transmitting at the wrong bit rate disturbs a
  bus, so trying another protocol is the caller's decision: select it, make a plan for it
  and run `discover` again. Every `Unit` in a report carries the protocol it was heard on.
  The driver refuses a target whose identifiers are not as long as the protocol's. It
  cannot tell that the protocol named in the plan is not the one selected when both have
  identifiers of the same length; the report then names the wrong one.
- **Paced.** `discover` calls the pause function it is given between every two requests,
  with the plan's pause, and nowhere else. `std::thread::sleep` is the usual function;
  tests pass one that only records. The default pause is 50 ms and a pause of zero is
  refused. The pause is only the gap between requests. How long each request waits for
  answers is set by the adapter's response timeout and adaptive timing
  (`Adapter::set_response_timeout`, `Adapter::set_adaptive_timing`), not by discovery: they
  decide how long a sweep takes, and a control unit that answers later than the adapter
  listens is recorded as `NoAnswer`.
- **Bounded.** `Plan::max_requests` is the most requests a run hands to the driver: the
  probes, four requests for vehicle information, and each identifier once per control
  unit of the sweep. The default plans come to 45 requests (11-bit: 9 probes, 4, and
  8 x 4) and 1265 (29-bit: 253 probes, 4, and 252 x 4) if every unit answered everything.
  On an ordinary vehicle it is the probes plus a handful per unit. No request is repeated
  and nothing is retried.
- **Stops on failure.** If a request cannot be exchanged (the adapter restarted, a CAN
  error, a timeout, a refused request, or a message from an identifier outside the
  target), `discover` returns `Stopped` at once with a `Report` of everything complete
  until then, whose last `sent` entry is the request that failed. A failure is never
  counted as "no answer", and nothing is sent after it. `Stopped::kind` says what kind of
  failure it was. The error itself can quote frame lines and messages, so it is held as a
  `Private` value behind `Stopped::error`; printing a `Stopped` with `{}` or `{:?}` names
  the kind and the request and nothing a control unit sent.
- **A unit is a response identifier.** A control unit is listed because a message came
  from its identifier. What it did is one of five outcomes, kept apart for the functional
  probe and for the unit's own probe: `Positive`, `Negative` with the code, `PendingOnly`,
  `Unusable` (it sent something that does not answer the request) and `NoAnswer`. A
  negative response is as good a sign of a control unit as a positive one. Nothing about
  a unit is inferred: no name, no role, no manufacturer.

### The probe plan

Requests go out in this order.

1. **The functional probe.** OBD service 01 PID 00 (`01 00`) to the legislated functional
   address: `7DF` with answers accepted from `7E8` to `7EF`, or `18DB33F1` with answers
   from `18DAF100` to `18DAF1FF` on a 29-bit protocol. One request.
2. **The sweep.** UDS service 22 for identifier F186 (`22 F1 86`), to one control unit at
   a time.
   - 11-bit, by default 8 probes: the legislated request identifiers `7E0` to `7E7`, each
     with answers accepted from the request identifier plus 8 (`7E8` to `7EF`).
   - 29-bit, by default 252 probes: `18DA tt F1` with answers accepted from `18DA F1 tt`,
     for every address `tt` from `00` to `FD` except `33` and `F1`.
3. **Vehicle information**, only if a control unit answered `01 00` positively and no
   unit owes an answer (see "Units that owe an answer"): `09 00` to the functional
   address, then `09 02` (VIN), `09 04` (calibration identifications) and `09 0A` (ECU
   name), each only if some control unit lists it in its answer to `09 00`. At most four
   requests.
4. **Identifiers.** `22 F1 87` (spare part number), `22 F1 88` (software number),
   `22 F1 89` (software version) and `22 F1 91` (hardware number), in that order, to each
   control unit that answered its own probe positively or with code 31 (request out of
   range) or 33 (security access denied). Reading from a unit ends at the first
   identifier that it does not answer in one of those ways.

The default plan for an 11-bit protocol therefore prints as:

```text
Discovery on HsCan500Kbps, 50 ms between requests, at most 45 requests.
Probes, in this order (9):
    1  7DF -> 7E8 to 7EF  01 00
    2  7E0 -> 7E8  22 F1 86
    ...
    9  7E7 -> 7EF  22 F1 86
```

followed by the vehicle information, the four identifiers, and the frames the adapter may
send by itself.

The caller can change all of it through `Options`: leave out the functional probe, the
sweep or the vehicle information; choose another sweep; read other identifiers or none
(at most 16, each from F180 to F1FF and once); and set the pause. Options that make no
sense are a typed `PlanError`, never a smaller plan. That includes a plan with nothing to
send (`PlanError::NothingToProbe`: no functional probe, and no sweep or one whose every
identifier is refused) and a pause of zero (`PlanError::ZeroPause`).

The sweeps (`Sweep`):

| Sweep | Probes |
| ----- | ------ |
| `Default` | `7E0` to `7E7` on 11-bit, every 29-bit address on 29-bit. |
| `None` | None: only the functional probe. |
| `AllRequests` | Every 11-bit request identifier from `700` to `7F7` the driver lets a tester transmit on: 231 probes, `700` to `7D6`, `7E0` to `7E7` and `7F0` to `7F7`. |
| `Requests(range)` | An 11-bit range inside `700` to `7FF`, each answered 8 above. |
| `Addresses(range)` | A range of 29-bit addresses `tt`. |
| `Pairs(list)` | Up to 256 pairs of request and response identifier, in the order given, for control units known from data about the vehicle. No identifier may be the request or the response of two pairs, nor the request of one pair and the response of another (`PlanError::PairIdentifierInBothRoles`), so a pair never transmits where another unit is said to answer. |

**Why the 11-bit default stops at the legislated identifiers.** `7E0` to `7E7` are the
only 11-bit identifiers whose diagnostic use, and pairing, the standard fixes on every
vehicle with legislated OBD. The rest of `700` to `7FF` is the manufacturer's, and nothing
guarantees that it carries only diagnostics on a given bus:

- CANopen sends its heartbeat and node guarding messages on `700` plus the node id, that
  is on `701` to `77F` (CiA 301). A bus with CANopen nodes on it uses that block for
  something else than diagnostics.
- Manufacturers are said to use identifiers in the range for other purposes, such as
  network management or calibration protocols. This is not verified for any make.
- Nothing in discovery has run on a vehicle (#69), so how real nodes treat a probe frame
  on their identifier is not known.

So the manufacturer-specific identifiers (`700` to `7D6` and `7F0` to `7F7`) are swept only
when the caller names them: `Sweep::AllRequests`, a `Sweep::Requests` range, or
`Sweep::Pairs` with pairs taken from data about the vehicle.

**Why the 29-bit default is the whole address range.** The identifiers `18DA tt F1` are
ISO 15765-2 normal fixed addressing: the parameter group DA is set aside for physically
addressed diagnostic messages, so a frame on it is a diagnostic request whatever the
vehicle. (This rests on published descriptions of ISO 15765-2 and SAE J1939-21, not on
their text.) The driver refuses the addresses that are not a control unit.

Identifiers in the range that get no probe are listed by `Plan::not_probed` with the
reason. The default 11-bit plan has none. The other sweeps can have these:

| Request identifier | Reason |
| ------------------ | ------ |
| `7D7` | Its answers would be on `7DF`, the functional address. |
| `7D8` to `7DE` | Their answers would be on `7E0` to `7E6`, which are legislated request identifiers and never carry an answer. |
| `7DF` | The functional address, not one control unit. |
| `7E8` to `7EF` | The legislated response identifiers. Control units transmit on them, so a tester never does. |
| `7F8` to `7FF` (only in a `Requests` range) | The identifier plus 8 is above `7FF`, so the pairing rule gives no response identifier. |
| `18DA33F1`, `18DAF1F1`, `18DAFEF1`, `18DAFFF1` | The functional address, the tester's own address and the two J1939 addresses that are not a control unit. |

All but the `7F8` to `7FF` row are refusals of the driver. Every pair of the sweep is built
with `CanTarget::physical`, and a pair it refuses is listed as not probed with the
driver's reason. Discovery has no rule of its own about which identifiers may be
transmitted on and no way around a refusal, so if the driver comes to refuse more, the
plan shrinks with it. A test checks that no plan, default or widened, transmits on `7E8`
to `7EF` or on a functional address during the sweep.

Two rules are applied while a run goes on, because they depend on what answers. Both only
leave requests out: a run can send less than its plan, never more.

- **A probe is withheld when a control unit has been heard on the identifier the probe
  would be transmitted on.** With answers 8 above the request, the unit asked on `700`
  answers on `708`, and `708` is itself a request identifier later in an `AllRequests`
  sweep. Once something has answered on `708`, the probe to `708` is recorded as
  `Withheld` and not sent. This only protects a vehicle whose units are paired 8 apart,
  swept with a range. It never triggers with `Sweep::Pairs`, which refuses an identifier
  that is one pair's request and another's response, nor in the default 11-bit sweep,
  since `7E8` to `7EF` are not in it, and on 29-bit it can never
  trigger: a response identifier `18DA F1 tt` is never a request identifier `18DA tt F1`,
  because the tester's own address `F1` is refused as a target.
- **A unit that owes an answer is sent nothing more**, as described next.

### Units that owe an answer

A control unit owes an answer when it said "response pending" (code 78) and the answer
did not follow before the adapter stopped listening, or said "busy, repeat request" (code
21). The same holds when such a message arrives late and is set aside, whichever service
it names. Its answer may still come, and a second request could be taken for it. So from that
moment until the end of the run:

- it is not sent its own probe, if it owed the answer to the functional probe (the probe
  is recorded as `NotAsked`);
- it is not read from with service 22, or no further if it comes to owe an answer while
  being read;
- nothing is sent to the functional address, because a functional request reaches every
  control unit, this one included. If a unit owes an answer when the vehicle information
  would start, none is requested (`InformationPhase::Withheld`), even when that unit
  is the only one that answered `01 00` and its answer was "pending". If a unit comes to owe
  one during it, the information types still to come are not requested.

A unit that refused `01 00` (any negative code but 21 and 78), or sent something that does
not answer it, does not owe an answer: it is not read from with service 22 unless it
answered its own probe as described above, but it still receives the functional `09 xx`
requests, as every unit on the bus does.

### What is sent and why

Every request is a read on the driver's read-only list. Each was chosen for what it does
to a control unit that receives it.

- **`01 00` to the functional address.** The request every generic scan tool sends first.
  Emissions-related control units are required to answer it, and the answer is one frame.
- **`22 F1 86` as the probe**, for three reasons. The record of F186 (active diagnostic
  session) is one byte, so the answer is a single frame. It is not personal data. And
  service 22 is a read in KWP2000 as well ("read data by common identifier" there), so a
  unit that speaks only KWP2000 on CAN is asked for something it understands as a read,
  and answers or refuses. Whether a unit supports F186 does not matter for finding it: a
  refusal (usually code 31, or 11 from a unit without service 22) shows the unit just as
  well. A positive answer also says which session the unit is in, so a caller can see
  that a unit is not in its default session (01).
- **Identification with service 22**, one identifier per request, identifiers from the
  range ISO 14229-1 sets aside for identification (F180 to F1FF) and no others.
- **OBD service 09** to the functional address, for the units that speak OBD. Information
  type 06 (calibration verification numbers) is not read: a control unit may have to
  compute them.

Every diagnostic request that reaches a control unit in a non-default session restarts
that session's timeout (S3 in ISO 14229-1), whatever the service. That holds for the
probe, for the identifier reads, and for the functional `01 00` and `09 xx`, which reach
every unit that speaks OBD. Discovery sends each unit a few requests once and does not
repeat them, but it does extend a session that another tester has opened by as long as
it runs. This is one reason for the condition that no other tester is active.

What is deliberately not sent:

- **Tester present (3E).** Other tools use it as the probe because nearly every unit
  answers it. Its answer carries nothing but presence, while the answer to `22 F1 86`
  carries the session, and its only purpose is to keep a session alive. It is not on the
  driver's read-only list, so it cannot be sent at all.
- **Any KWP2000 request** (1A, 21). A unit that speaks UDS has no such service, and the
  KWP2000 identification options are not standard across manufacturers. A KWP2000 unit is
  still found, by its answer to service 22, but is not identified.
- **Session control (10)** and everything else that changes a unit. The driver refuses
  them, and other discovery tools use exactly this service.
- **The serial number (F18C) and the VIN (F190)** by default. Both are personal data, and
  the VIN is already read once, through `09 02`, from the units that speak OBD. A caller
  that wants them names them in `Options::identifiers`.

What a probe still does, and cannot avoid:

- Every probe is a frame on the bus. On an identifier where no diagnostic server listens,
  a node that uses that identifier for something else receives eight bytes starting
  `03 22 F1 86`. The driver limits identifiers to the diagnostic ranges; which of them a
  given vehicle uses for other purposes is not known to this crate. This is why the
  default 11-bit sweep is the legislated identifiers only.
- A control unit with another pairing than the one assumed receives the probe, answers on
  an identifier nobody listens to, and is not found.

### Frames the adapter sends by itself

The plan lists requests. The adapter also transmits frames that no request names, and
`docs/driver.md` ("What it will and will not send") describes them. For discovery they
are:

- **Flow control after a long answer to the functional address.** When a unit answers
  `09 02`, `09 04` or `09 0A` (or anything else on `7DF`) in several frames, the adapter
  sends a flow control frame on the answering identifier minus 8, `7E0` to `7E7`. On a
  29-bit protocol it sends it on the answering identifier with its last two bytes
  swapped: `18DA tt F1` for a first frame from `18DA F1 tt`. The functional target
  accepts answers from all of `18DAF100` to `18DAF1FF`, so a first frame from an address
  that is not a control unit draws one too: from `18DAF1FF` the adapter sends on
  `18DAFFF1`, from `18DAF133` on `18DA33F1`, from `18DAF1FE` on `18DAFEF1` and from
  `18DAF1F1` on `18DAF1F1`, all identifiers that `CanTarget::physical` refuses as a target.
- **Flow control during identifier reads.** A record longer than one frame draws a flow
  control frame on the unit's request identifier, which is the probe's own.
An adapter that restarts without the driver having seen it adds no frame to these. Every
line the driver writes ends in a way that a restarted adapter refuses, so the next
request is not transmitted at all, and the run stops with `StopKind::AdapterReset`.
`docs/driver.md` ("Line tails and the terminator") says what this rests on and what it
does not cover: characters lost from the middle of a line.

The printed plan ends with these frames for the plan at hand. Whether the adapter
behaves as described is taken from the OBDLink manual and has not been checked on a bus
(#29, #47).

### Pairing, and what discovery misses

The sweep expects answers on the request identifier plus 8 (11-bit) or on `18DA F1 tt`
for a request to `18DA tt F1` (29-bit), or on the identifiers of the pairs the caller
gives. The second is ISO 15765-4 normal fixed addressing, the only 29-bit scheme the
driver supports. The first is the legislated rule for `7E0` to `7E7` and a common
convention among manufacturers for the rest of `700` to `7FF`. It is a convention, not a
standard.

Not found:

- 11-bit control units outside `7E0` to `7E7`, unless the caller sweeps their identifiers;
- control units with another pairing (answers a different distance above the request, or
  below it), unless the caller gives their pairs;
- control units that use extended or mixed addressing, where the address is a data byte;
- 29-bit control units outside normal fixed addressing with the tester at `F1`;
- control units on another bus or at another bit rate than the selected protocol, and
  units on K-line;
- control units behind a gateway that only routes diagnostic requests after being asked
  to, or only for some services;
- control units that answer no request in their current state (asleep, ignition off), or
  answer later than the adapter listens;
- control units that stay silent for an identifier they do not support and for service
  22 in general. Units that only speak OBD are found by the functional probe.

A node that transmits on a probed response identifier for reasons of its own (periodic
traffic) is listed with the outcome `Unusable` when its messages are well-formed, and is
read no further. If its frames are not ISO 15765-2 at all, the driver reports an error and
the run stops with `Stopped`: there is no way to skip one identifier and go on.

### Late answers

The driver can return an answer to an earlier request with a later one (`docs/driver.md`),
and a sweep sends many requests in a row. What keeps one unit's late answer from being
recorded as another unit answering:

- Every message is attributed to the identifier it came from, never to the probe that
  was running. A message from an identifier the target does not accept stops discovery.
- No two probes of a plan share a response identifier, so a late answer to the probe of
  one unit cannot arrive during the probe of another.
- A message counts as an answer only if it repeats the service and the identifier asked
  for. Anything else is set aside and listed in `Report::strays` with the identifier it
  came from and the request it came back with. A unit whose only messages were set aside
  has the outcome `Unusable`, not `Positive`, and is not asked for identifiers.
- No request is sent twice, and a unit that owes an answer is sent nothing more (see
  "Units that owe an answer"), so within a run there is no earlier request with the same
  content whose answer could be mistaken for the current one. The functional requests
  after the sweep (`09 xx`) differ in service from every probe, so a late answer to a
  probe that arrives with them is set aside.

What is left of the limits described under "Errors, not guesses": a negative response
names only its service. A late negative response to one identifier, arriving while the
next identifier is read from the same unit, is taken as the answer for that one. The only
way to get there within a run is a unit that answers "pending", is then heard again in
time to count as having answered, and refuses later.

### Identification identifiers

The assignments were checked against the identifier table of ISO 14229-1 as reproduced in
python-udsoncan (`udsoncan/common/dids.py`), not against the standard itself:

| Identifier | Meaning | Read by default |
| ---------- | ------- | --------------- |
| F186 | Active diagnostic session | As the probe |
| F187 | Vehicle manufacturer spare part number | Yes |
| F188 | Vehicle manufacturer ECU software number | Yes |
| F189 | Vehicle manufacturer ECU software version number | Yes |
| F191 | Vehicle manufacturer ECU hardware number | Yes |
| F18C | ECU serial number | No, personal data |
| F190 | Vehicle identification number | No, personal data |
| F19E | ODX file | No |

`identifier_name` gives the name for F180 to F19E from the same table. F18F is reserved by
the standard and has no name. F19F is left out as well: the table names it "entity",
which says too little to print as a name. F1A0 to F1EF are left to the vehicle
manufacturer and F1F0 to F1FF to the system supplier. F1A2 is in the first of those
ranges: some manufacturers use it for a data set version, the table gives it no meaning,
and this crate gives it none. It can be read by naming it in `Options`. The format of
each record is the manufacturer's, so records are returned as bytes.

### Personal data

Serial numbers and vehicle identification numbers are personal data, and a message that
arrives late can hold one where none was asked for. So everything a control unit sent is
held in a `Private` value: the records, the vehicle information, the messages set aside
and the errors that quote a message, including the error in `Stopped`. Formatting a
`Private` with `{:?}` prints `<withheld>`. `Private::expose` returns the value, and what
happens to it then is the caller's decision. A printed `Report` therefore shows which
units answered, on which identifiers, with which outcome and code, and no content. A
printed `Stopped` shows the kind of failure and the request that failed. `Stopped` gives
no error source to error reporters, since an error of this crate can quote a message
that was received (`BadAnswer`, a message from outside the target among them). The
driver's own errors withhold what they quote of the adapter when they are printed
(`obdkit_stn::Detail`, "What an error prints" in `docs/driver.md`); `Error::reveal` on
the driver's error gives it whole.

`discover` prints and logs nothing. A report with its values exposed, the text of the
error in `Stopped`, or a capture of a run, belongs under the git-ignored `local/` and
never in a tracked file, an issue or a pull request.

## Status

None of this has run against a vehicle, a control unit or a real bus. Every test runs
against a scripted transport inside the crate, which plays back answers written by hand
from the standards as its author understands them.

The first connection to a vehicle follows `docs/first-vehicle.md` in order. The driver
refuses a request that could be another request without its ISO 15765-2 length byte
(OBD services 01 other than `01 00`, 02, 03, 05, 06 and 07) until an answer has shown
that the adapter adds the byte (`docs/driver.md`, "The framing proof"). This crate
sends what it is asked to and makes no proving request of its own: on an adapter with
the framing unproven, `Obd::current_data`, `Obd::trouble_codes` for stored and pending
codes and the other reads of those services end in `Error::Driver` with
`obdkit_stn::Error::FramingUnproven`, and nothing is sent. `Obd::supported_pids`
starts with `01 00`, and a positive answer to it is the proof. Discovery sends nothing
that needs the proof, and reports the refusal as `StopKind::FramingUnproven` if a
transport gives it. The scripted transports of the tests never refuse this way.

- Discovery has run against the crate's scripted transports only. Nothing in it has been
  sent to a vehicle. Not confirmed anywhere: that control units answer `22 F1 86` with one
  frame or refuse it, how a unit that speaks only KWP2000 treats service 22, that answers
  come 8 above the request identifier on a given vehicle, how long a sweep takes, what
  nodes that are not diagnostic servers make of a probe on their identifier, and that a
  pause of 50 ms suits a real bus. The statements about tester present, about KWP2000
  service 22 and about the session timeout rest on published descriptions of ISO 14229
  and ISO 14230, not on their text; the one about parameter group DA rests on published
  descriptions of ISO 15765-2 and SAE J1939-21. That some manufacturers use identifiers
  in `700` to `7FF` for other purposes than diagnostics is not verified for any make. The
  frames the adapter sends by itself during a run are taken from `docs/driver.md` and the
  OBDLink manual, not observed.

- The implementation of `Transport` for `obdkit_stn::Adapter` is one call to
  `Adapter::can_request`. It is compiled and not exercised by any test.
- The PID formulas, the order of the supported-identifier bits, the trouble code letters,
  the monitor bits and the negative response code table have been compared with published
  tables. They have not been checked against the text of the standards (SAE J1979,
  ISO 15031-5, ISO 14229-1, ISO 14230-3).
- Not compared with anything, and written from the author's understanding of the
  standards: the count byte of services 03, 07, 0A and 09 on CAN, the layout of service 02
  answers, the layout of UDS 19 04 and 06 answers (in particular that the records start
  with a record number), and the KWP2000 answer formats.
- "Response pending" and late answers are handled for the messages that reach this layer.
  Whether the adapter keeps listening long enough for the final answer is a driver matter
  and is not confirmed (see `docs/driver.md`). This layer does not ask again after
  `Error::PendingWithoutAnswer` and does not change the adapter's timing; a caller can
  use `Adapter::set_adaptive_timing` and `Adapter::set_response_timeout` before reading.
- Strictness that may prove too tight on real vehicles, each an error that carries the
  message:
  - identifiers listed in a range that was not announced;
  - two answers from one unit to one request;
  - a VIN with characters outside ISO 3779, or with more than three zero bytes in front;
  - a calibration identification with unprintable characters or with zero bytes anywhere
    but its end;
  - `StatusOutsideMask`: a control unit that ignores the status mask, or that reports a
    wrong availability mask with a count above zero;
  - `OtherRecord`: a control unit that numbers the first record of its answer differently
    from the request. That FE selects records 90 to EF rests on published descriptions of
    ISO 14229-1, not on its text.

Not supported: several identifiers in one request, OBD services 05, 06 and 08, typed reads
of service 09 information types other than 02, 04, 06 and 0A, the other sub-functions of
UDS service 19,
KWP2000 trouble code services, sweeping other pairings than the request identifier plus 8
(other pairs can only be given one by one), discovery with extended addressing, a passive
listen before the sweep, identification of KWP2000 units, and anything that is not on the
driver's read-only list.

## Tests

```sh
cargo test -p obdkit-diag
```

`src/fake.rs` holds the scripted transports, compiled only for tests. They use nothing from
the driver except its public request, target and message types.

The discovery tests (`src/discover/tests.rs`) compare the plans with lists written out by
hand, run plans against a vehicle described in the test, and check every request the
transport received: that it is in the plan, that it is one of the reads named above, that
none goes out twice or on an identifier a unit answers on, and that a pause separates
every two. Pauses are recorded, not slept.
