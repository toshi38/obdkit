# obdkit

Open tools for vehicle diagnostics, starting with the OBDLink EX USB adapter on macOS.

The adapter is an FTDI USB serial device (0403:6015) with an STN2232 chip. macOS exposes it
as `/dev/cu.usbserial-<serial>` with no extra driver. It takes ELM327 AT commands plus the
OBDLink ST command set at 115200 baud by default.

## Contents

- `crates/obdkit-stn`: Rust driver for the adapter. It sends read-only diagnostic requests
  over CAN and reassembles the answers, it can listen on a CAN bus without transmitting,
  and it can send raw CAN frames in a session that the caller has sanctioned, limited to
  frames a known framing admits as reads and the sanction names. Raw transmit is not to
  be connected to a vehicle until #116, #111, #99 and #119 are met. See
  `docs/driver.md`.
- `crates/obdkit-diag`: Rust library of read-only diagnostic services on top of the driver:
  OBD-II, UDS and KWP2000 requests with decoded answers, and discovery of the control units
  on a bus. See `docs/diagnostics.md`.
- `crates/obdkit-defs`: vehicle definitions as data (control units, readable values with
  scaling, trouble code text), each entry with its provenance, and an importer for OBDb
  signalsets. See `docs/definitions.md`.
- `crates/obdkit-cli`: the `obdkit` command-line tool. It reads OBD-II and UDS data and the
  values of a definitions file, and masks VINs and serial numbers in its output. It is
  not to be connected to a vehicle yet, for the reason in the "Status" section of
  `docs/driver.md`. See `docs/cli.md`.
- `docs/write-gate.md`: the design for writing to a vehicle: how a write is typed,
  previewed, checked, sent and read back. Nothing in the repository writes.
- `docs/raw-can.md`: raw CAN. Listening (`Adapter::listen`) and transmitting single
  frames in a sanctioned session (`Adapter::raw_session`) are built and described in
  `docs/driver.md`. This document has the reasons, what is still a design (messages of
  several frames, which exist only as writes), and what has to be seen on a bench bus
  before raw transmit is connected to a vehicle.
- `tools/stnflash.py`: firmware updater for the adapter's STN bootloader.
- `docs/firmware-update.md`: how to update firmware, how to recover an interrupted update,
  and the bootloader protocol.
- `local/`: everything personal or not ours to share (which vehicles and adapter are in use,
  VINs, captures, downloaded firmware, factory-derived data). Ignored by git.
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
