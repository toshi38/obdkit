# obdkit

Open tools for vehicle diagnostics, starting with the OBDLink EX USB adapter on macOS.

The adapter is an FTDI USB serial device (0403:6015) with an STN2232 chip. macOS exposes it
as `/dev/cu.usbserial-<serial>` with no extra driver. It takes ELM327 AT commands plus the
OBDLink ST command set at 115200 baud by default.

## Contents

- `crates/obdkit-stn`: Rust driver for the adapter. It sends read-only diagnostic requests
  over CAN and reassembles the answers, it can listen on a CAN bus without transmitting,
  and it can send raw CAN frames in a session that the caller has sanctioned, limited to
  frames a known framing admits as reads and the sanction names. Until an answer has
  shown that the adapter frames requests as ISO 15765-2 requires, it sends only
  requests that would do nothing unframed. It also has the write gate: the one way
  a request that changes a control unit is sent, for a listed operation (one, a
  clear of the stored trouble codes of one control unit), from a plan that a person
  confirmed. See `docs/driver.md`.
- `crates/obdkit-diag`: Rust library of read-only diagnostic services on top of the driver:
  OBD-II, UDS and KWP2000 requests with decoded answers, and discovery of the control units
  on a bus. See `docs/diagnostics.md`.
- `crates/obdkit-defs`: vehicle definitions as data (control units, readable values with
  scaling, trouble code text), each entry with its provenance, and an importer for OBDb
  signalsets. See `docs/definitions.md`.
- `crates/obdkit-cli`: the `obdkit` command-line tool. It reads OBD-II and UDS data and the
  values of a definitions file, and masks VINs and serial numbers in its output. It
  listens on a CAN bus without transmitting and keeps the frames in a capture file under
  `local/captures/`, and it reads from control units behind a manufacturer framing in a
  raw session, as far as a sanctions file under `local/` allows for that vehicle, and
  puts each answer together and decodes it as far as a public description gives its
  layout. Every
  command appends what it does to a session log under `local/sessions/`, and
  `obdkit watch` shows that log live on a page served on the loopback address, for the
  person at the vehicle. `obdkit write` is the write gate on the command line: a dry
  run that reads, checks and prints a plan, and an execute by the plan's digest that
  has the operating system authenticate the person at the terminal and asks for a
  typed confirmation, with its records under `local/writes/`. See `docs/cli.md`.
- `.claude/skills/obdkit/`: a skill for an agent that runs `obdkit` for an operator: the
  commands, how to read their reports, the order and the stop conditions of
  `docs/first-vehicle.md`, and what is never done. An agent makes the dry run of a
  write and never the execute.
- `docs/first-vehicle.md`: the procedure for the first connection to a vehicle, ordered
  from the most passive step to the least, each step proving what the next relies on.
  Nothing in this repository has run on a vehicle, and the first time follows it in
  order.
- `docs/write-gate.md`: the design for writing to a vehicle: how a write is typed,
  previewed, checked, sent and read back. Its first stage is built: a clear of the
  stored trouble codes of one control unit, with UDS service 14. Nothing of it has
  been sent to a vehicle or to a real adapter, and as built it writes to no control
  unit: the operation lists no unit type until a reviewed change adds one with its
  evidence.
- `docs/raw-can.md`: raw CAN. Listening (`Adapter::listen`) and transmitting single
  frames in a sanctioned session (`Adapter::raw_session`) are built and described in
  `docs/driver.md`. This document has the reasons, what is still a design (messages of
  several frames, which exist only as writes), and what is still to be confirmed.
- `tools/stnflash.py`: firmware updater for the adapter's STN bootloader.
- `docs/firmware-update.md`: how to update firmware, how to recover an interrupted update,
  and the bootloader protocol.
- `local/`: everything personal or not ours to share (which vehicles and adapter are in use,
  VINs, captures, session logs, the sanctions file, the records of the write gate,
  downloaded firmware, factory-derived data). Ignored by git.
- `tests/`: tests for the firmware updater, including a simulated bootloader.

## Requirements

[`uv`](https://docs.astral.sh/uv/). The tool declares its one dependency (pyserial) inline,
so `uv run tools/stnflash.py ...` needs no setup.

The driver needs a Rust toolchain (`cargo`), 1.85 or later.

## Reference

- OBDLink Family Reference and Programming Manual (AT and ST commands):
  <https://www.obdlink.com/frpm/>
- STN bootloader specification: <https://www.scantool.net/downloads/111/stn_bl.pdf>
- Firmware downloads: <https://www.scantool.net/scantool/downloads/firmware-updates>

## Licence

MIT, see `LICENSE`. This project is not affiliated with OBD Solutions or any vehicle
manufacturer. Flashing firmware and talking to vehicle control units carries risk, and you
use these tools at your own risk.
