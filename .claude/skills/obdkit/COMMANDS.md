# obdkit commands for an agent

The source of truth is the tool: `docs/cli.md`, and for `obdkit-adapter`
`docs/driver.md`. Every command here only reads. The one that does not, a write with
its execute option, is not here: the operator types it (SKILL.md, rule 7). Run them
from the repository root.

## obdkit

Pass `--json` and read standard output as one JSON object. Notes and errors are on
standard error as text. PIDs are two hex digits, data identifiers four.

```sh
cargo run -q --bin obdkit -- adapter --json
cargo run -q --bin obdkit -- procedure --json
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
cargo run -q --bin obdkit -- raw-read example 50:block:FB --protocol hs-can-500 --prove-read-path --json
cargo run -q --bin obdkit -- raw-read example 50:block:F0 --protocol hs-can-500 --prove-read-path --json
cargo run -q --bin obdkit -- raw-read example 50:block:F5 --protocol hs-can-500 --prove-read-path --json
cargo run -q --bin obdkit -- raw-read example 50:trouble-codes --protocol hs-can-500 --prove-read-path --json
cargo run -q --bin obdkit -- raw-read example 50:block:FC --protocol hs-can-500 --prove-read-path --json
cargo run -q --bin obdkit -- write clear-stored-trouble-codes --request 7E0 --response 7E8 --protocol hs-can-500
```

| Command | Sends | In the report |
| ------- | ----- | ------------- |
| `adapter` | Nothing to a vehicle | `device`, `firmware`, `serial` (masked), `voltage`, `adapter_protocol` |
| `procedure` | Nothing: it opens no adapter | `place`, `vehicle_ends_in`, `firmware`, `shown` (each `step`, `time`, `command`), `next`, `blocked` |
| `obd-pids` | OBD 01, PID 00 and the further lists | `results`: per control unit, the supported PIDs |
| `obd-info` | OBD 09 | `vin` (masked), `calibration_ids`, `calibration_verification_numbers`, `ecu_names`, and `not_supported` |
| `obd-codes [stored\|pending\|permanent]` | OBD 03, 07, 0A | `codes`: per kind, `answered` and per control unit `result`, `error` or `not_supported` |
| `obd-data PID...` | OBD 01 | `data`: per PID, per control unit `result` or `error` |
| `uds-data DID...` | UDS 22 to one control unit | `records`: per identifier `data` or `error` |
| `uds-dtcs` | UDS 19 02 to one control unit | `codes` with `status_bits` |
| `values FILE ...` | What each definition names | `values`: each with its source and `verification`. `stopped` when the adapter failed part way |
| `listen FILTER...` | Nothing while listening. With `--prove-read-path`, `01 00` afterwards | `frames`, `ended`, `identifiers` (counts and lengths, no data), `capture` (the file with every frame), `read_path_check` with `framing_proven` |
| `raw-read ENTRY READ` | OBD 09 to ask the vehicle for its VIN, then one raw frame for the read. With `--prove-read-path`, `01 00` afterwards | `vehicle`, `bus_heard`, `reads`: each with `answers` (counts and lengths, no data), `answered_in_form`, `message` (`joined`, and `bytes` or `not_joined`) and `decoded` or `not_decoded`, then `session_closed`, and `read_path_check` with `framing_proven` |
| `write OPERATION` (a dry run) | A listen that sends nothing, then read-only requests: UDS 22 and 19 to the one control unit, OBD 09 and 01 over the functional address. Nothing that changes the vehicle | As text: the vehicle by the end of its number, the unit, the bytes that would be sent, the trouble codes read, voltages, costs, notes, the plan digest, and the command the operator types to execute. With `--json`: `mode`, `vin_ends_in`, `requests`, `codes`, `digest`, `executable`, `execute_command` |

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
  the operator's to ask for: `docs/first-vehicle.md` says when. A listen on a bus
  whose bit rate no request proves (every medium speed preset) ends with exit 1 and a
  line that starts `refused:` unless `--unproven-bit-rate` is given. That is a
  refusal, not a mistake in the arguments: report it, and add the flag only when the
  operator asks for the medium speed listen by name.
- `raw-read`: `ENTRY` is an entry of the sanctions file, which the owner of the
  vehicle wrote. A read is `UNIT:block:BB` (blocks `F0`, `F5`, `FB`, `FC`),
  `UNIT:identifier:IIII` or `UNIT:trouble-codes`. The procedure sends one, with
  `--prove-read-path`.
  `--sanctions` and `--session-limit` stay at their defaults. What the entry does not name is refused before the adapter
  is opened, and a vehicle that does not give the entry's VIN gets no session: both
  end with exit 1 and no `stop:` line, and neither is worked around. A vehicle that
  gives another VIN is another vehicle, and the procedure starts at step 0 for it.
- `NOT identified` in the report (`"identified_by": null` under `vehicle`) means that
  the vehicle offers no VIN and was not checked against the entry at all. Say so to
  the operator in those words and wait for them before anything else.
- `write`: `OPERATION` is `clear-stored-trouble-codes`, the only one. `--request` and
  `--response` name the one control unit. The functional address is refused. The
  vehicles file and the record store are fixed places under `local/` and have no
  option. The execute option, the digest that goes with it, and `resolve` are the
  operator's to type (SKILL.md, rule 7): the report prints each of those commands
  whole. `--show-identifiers` does not apply.
- `--show-identifiers`: hard rule 5. It also prints the data of raw frames.
- `--session-log`, `--no-session-log`: where the session log is kept. Leave them
  alone: the operator page reads the default place.

A raw read that worked prints, as text, `Bit rate check: the bus was heard`,
`Answered by the addressed unit in the framing's form: yes`, `Session closed` and a
last line that ends in `framing proven`. In JSON: `bus_heard`, `answered_in_form`,
`session_closed.confirmed` and `read_path_check.framing_proven` are all true.
`No frame was heard in the response window` and `form: NO` are stop conditions.

After step 5b has been shown on the vehicle, further reads of the same unit are run
only when the operator asks, one read in a command, each named by the owner in the
entry (`docs/first-vehicle.md`, "What step 5b can read after the first read"). The
stop rules of step 5b hold for each.

What a raw read prints of an answer in the framing's form:

- `Joined: one message of N bytes from M frames`, then what the message holds:
  trouble codes as four hex digits, part numbers (masked), the length of the identity
  block, the length of the configuration block and that its checksum fits (which
  does not show that it is whole), the length of an identifier's data. In JSON: `message.joined` is true and `decoded` has a
  `kind`.
- The tool has no text for a trouble code and no meaning for a configuration byte.
  Neither do you: say what was printed.
- Where the report says that a length `is not checked against anything`
  (`"length_checked": false`), or that a list of trouble codes has no end marker
  (`"end_marker": false`), the answer may have lost frames without a sign. Say so
  with the result.
- One read of a block is not a backup of it. A backup is two reads with the same
  bytes (`docs/write-gate.md`, G2.1), and the tool does not make one.
- With `--show-identifiers` the configuration block also has a SHA-256. It stands for
  that vehicle's configuration: it stays under `local/` and is never posted.
- `Not joined:` (`message.joined` false, with `not_joined`) and `Not decoded:`
  (`not_decoded`) end the command with exit 1 and no `stop:` line. The frame went out
  as written and the answer could not be used: a finding. Report the reason as
  printed. Do not run the read again to get a better answer, and never piece an
  answer together from frames yourself.
- A negative answer of the unit is named (`negative_answer`), is `form: NO`, and is a
  stop condition like any other. So is a first frame that does not start the answer:
  one that continues or ends a message, or counts fewer bytes than the answer needs.

The record of the procedure (`docs/first-vehicle.md`, "The record of the steps"):
`adapter` puts on record where the adapter is, every other command that uses a bus is
held against it before anything is opened, and the tools put each step on record when
it ends as it must. A line that starts `procedure:` on standard error says what the
record made of a command. `error: refused: ...` with `Nothing was opened and nothing
was sent` is the record refusing: report which step it names as missing, and run
nothing to get past it. `blocked` that is not `null` is a stop on record: nothing that
uses a bus runs until the operator has looked and run `procedure-reset` themselves at
their terminal. You never run it and never touch `local/procedure`. `another command is
running` is not a stop: wait for that command. A reading with nothing on the plug
stands for 10 minutes; after that `obdkit adapter` reads again before anything else.

The proving read: `obd-data`, and `obd-codes` for stored and pending codes, first
send `01 00` and say `framing check passed` or `framing check failed` on standard
error. `framing check failed` is a stop condition, and the `stop:` line follows it.

Never interrupt `listen` or `raw-read` (Ctrl-C, a kill, a timeout of your own). Told
to stop, each leaves the adapter in order and ends with `interrupted:` and exit 1,
and a listen first runs to its limit. If one was killed or ended without its last
lines, the adapter may still be on the bus: the operator pulls it, plugs it in again,
and `obdkit adapter` is the next command.

Exit codes: 0 everything asked for was read or is not supported, 1 something failed
(standard error says what), 2 the arguments do not make a command and nothing was
opened. A write command has four more: 10 refused (nothing was sent that changes the
vehicle; also a dry run whose plan cannot be executed), 11 the control unit refused
the write, 12 the write was confirmed and the value read back is not the expected
one, 13 the outcome is not known, 14 the record of the attempt could not be kept.
None of them is followed by another attempt, and 13 and 14 end with the `stop:`
line. A line that starts `refused:` is exit 1 and is a refusal, never a typo. When the failure stops the procedure of `docs/first-vehicle.md`, the last line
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
log, so the operator page does not show it: tell the operator what it printed, and
run `obdkit procedure --json` afterwards, which puts the record on the page. With the
adapter on a vehicle the record lets only the four lines below run, each after the
steps before it, and puts the step or the stop on record.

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
