# obdkit commands for an agent

The source of truth is the tool: `docs/cli.md`, and for `obdkit-adapter`
`docs/driver.md`. Every command here only reads. Run them from the repository root.

## obdkit

Pass `--json` and read standard output as one JSON object. Notes and errors are on
standard error as text. PIDs are two hex digits, data identifiers four.

```sh
cargo run -q --bin obdkit -- adapter --json
cargo run -q --bin obdkit -- obd-pids --protocol hs-can-500 --json
cargo run -q --bin obdkit -- obd-info --protocol hs-can-500 --json
cargo run -q --bin obdkit -- obd-codes --protocol hs-can-500 --json
cargo run -q --bin obdkit -- obd-codes permanent --protocol hs-can-500 --json
cargo run -q --bin obdkit -- obd-data 0C 0D 05 --protocol hs-can-500 --json
cargo run -q --bin obdkit -- uds-data F187 --request 7E0 --response 7E8 --protocol hs-can-500 --json
cargo run -q --bin obdkit -- uds-dtcs --request 7E0 --response 7E8 --mask FF --protocol hs-can-500 --json
cargo run -q --bin obdkit -- values local/data/example.obdkit.json PACK_VOLTAGE --protocol hs-can-500 --json
cargo run -q --bin obdkit -- values local/data/example.obdkit.json --unit battery --model-year 2019 --protocol hs-can-500 --json
cargo run -q --bin obdkit -- listen 01200021 18DAF100/1FFFFF00 --raw-protocol raw-hs-500-29bit --protocol hs-can-500 --frames 200 --duration 2000 --prove-read-path --json
cargo run -q --bin obdkit -- raw-read example 50:block:FB --protocol hs-can-500 --json
```

| Command | Sends | In the report |
| ------- | ----- | ------------- |
| `adapter` | Nothing to a vehicle | `device`, `firmware`, `serial` (masked), `voltage`, `adapter_protocol` |
| `obd-pids` | OBD 01, PID 00 and the further lists | `results`: per control unit, the supported PIDs |
| `obd-info` | OBD 09 | `vin` (masked), `calibration_ids`, `calibration_verification_numbers`, `ecu_names`, and `not_supported` |
| `obd-codes [stored\|pending\|permanent]` | OBD 03, 07, 0A | `codes`: per kind, `answered` and per control unit `result`, `error` or `not_supported` |
| `obd-data PID...` | OBD 01 | `data`: per PID, per control unit `result` or `error` |
| `uds-data DID...` | UDS 22 to one control unit | `records`: per identifier `data` or `error` |
| `uds-dtcs` | UDS 19 02 to one control unit | `codes` with `status_bits` |
| `values FILE ...` | What each definition names | `values`: each with its source and `verification`. `stopped` when the adapter failed part way |
| `listen FILTER...` | Nothing while listening. With `--prove-read-path`, `01 00` afterwards | `frames`, `ended`, `identifiers` (counts and lengths, no data), `capture` (the file with every frame), `read_path_check` with `framing_proven` |
| `raw-read ENTRY READ` | OBD 09 to ask the vehicle for its VIN, then one raw frame for the read | `vehicle`, `bus_heard`, `reads`: each with `answers` (counts and lengths, no data) and `answered_in_form`, and `session_closed` |

Every report has `command`, `strays` (messages that answer nothing asked) and
`identifiers_masked`. A result per control unit has `control_unit` and either `result`
or `error`.

Options:

- `--protocol`: `hs-can-500`, `hs-can-250`, `ms-can-125`, `hs-can-500-29bit`,
  `hs-can-250-29bit`. Required by every command but `adapter`. Stated, never tried.
- `--request`, `--response`: the control unit of `uds-data` and `uds-dtcs`.
- `--timeout`, `--interval`: milliseconds. Leave them at their defaults unless the
  operator says otherwise.
- `--port`, `--baud`: only when the tool says it cannot find or reach the adapter and
  the operator names the device.
- `listen`: a filter is an identifier (three hex digits, or eight) or `PATTERN/MASK`,
  as long as the identifiers of `--raw-protocol` (`raw-hs-500-11bit`,
  `raw-hs-500-29bit`, `raw-ms-125-11bit`, `raw-ms-125-29bit`). `--frames` and
  `--duration` (milliseconds) are both required. `--prove-read-path` belongs to every
  listen of the procedure: without it nothing shows that the read path is back.
  `--capture-dir` stays at its default. `--everything` and `--unproven-bit-rate` are
  the operator's to ask for: `docs/first-vehicle.md` says when.
- `raw-read`: `ENTRY` is an entry of the sanctions file, which the owner of the
  vehicle wrote. A read is `UNIT:block:BB`, `UNIT:identifier:IIII` or
  `UNIT:trouble-codes`. The procedure sends one. `--sanctions` and `--session-limit`
  stay at their defaults. What the entry does not name is refused before the adapter
  is opened, and a vehicle that does not give the entry's VIN gets no session: both
  end with exit 1 and no `stop:` line, and neither is worked around.
- `--show-identifiers`: hard rule 5. It also prints the data of raw frames.
- `--session-log`, `--no-session-log`: where the session log is kept. Leave them
  alone: the operator page reads the default place.

A raw read that worked prints, as text, `Bit rate check: the bus was heard`,
`Answered by the addressed unit in the framing's form: yes` and `Session closed`. In
JSON: `bus_heard`, `answered_in_form` and `session_closed.confirmed` are all true.
`No frame was heard in the response window` and `form: NO` are stop conditions.

The proving read: `obd-data`, and `obd-codes` for stored and pending codes, first
send `01 00` and say `framing check passed` or `framing check failed` on standard
error. `framing check failed` is a stop condition, and the `stop:` line follows it.

Exit codes: 0 everything asked for was read or is not supported, 1 something failed
(standard error says what), 2 the arguments do not make a command and nothing was
opened. When the failure stops the procedure of `docs/first-vehicle.md`, the last line
of standard error starts `stop:`. A failure without it is a finding.

## The operator page

```sh
cargo run -q --bin obdkit -- watch
cargo run -q --bin obdkit -- watch --listen 127.0.0.1:7840
```

It serves `http://127.0.0.1:7837/` (or the port given) until it is stopped, opens no
adapter and sends nothing. Run it in the background. It shows the session log,
`local/sessions/`, which every `obdkit` command appends to. The log holds what
standard output and standard error hold, masked the same way.

## obdkit-adapter

Prints text, one line per call with how it ended. Exit 1 when any call failed or ended
in a way that stops the procedure (`refused: ...`, `no answer; framing not proven`,
`framing NOT proven`), with that line on standard error as well. It writes no session
log, so the operator page does not show it: tell the operator what
it printed.

```sh
cargo run -q --bin obdkit-adapter -- probe
cargo run -q --bin obdkit-adapter -- probe --record local/captures/first-vehicle-2.raw.rec
cargo run -q --bin obdkit-adapter -- run unit --record local/captures/first-vehicle-3-unit.raw.rec
cargo run -q --bin obdkit-adapter -- run listen --record local/captures/first-vehicle-4.raw.rec
cargo run -q --bin obdkit-adapter -- run raw-session --record local/captures/first-vehicle-5a.raw.rec
```

- `obdkit-adapter info` is left to the operator: it prints the adapter's serial number
  in full. `obdkit adapter` reads the same three things and masks it.
- `probe`: `01 00` on 500 kbit/s CAN with 11-bit identifiers. Its line ends in
  `framing proven`, or says why not and the exit code is 1.
- `run unit`, `run listen`, `run raw-session`: steps 3, 4 and 5a of
  `docs/first-vehicle.md`, which says what each writes and what proves it worked.
- `--record FILE`: a raw recording. The name ends in `.raw.rec`, the file must not
  exist yet, and it stays under `local/captures/`.
