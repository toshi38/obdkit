# AGENTS.md

## Repo split

- Everything tracked by git must be safe to publish: no owner details, vehicle list, VINs,
  serial numbers, captures, vendor firmware or factory-derived data.
- All of that goes in `local/`, which is git-ignored (see `local/README.md` for its layout).
  Tracked code and docs refer to it by path and work when it is empty.

## Leak scanning

- gitleaks runs in CI and as a pre-commit hook, with the default secret rules plus a VIN rule
  (`.gitleaks.toml`). The hook also refuses any staged file under `local/`.
- Recordings of an adapter (`docs/driver.md`, "Recording and replay") are raw until
  scrubbed. Raw ones are named `*.raw.rec` and stay under `local/captures/`. Only what
  `obdkit-adapter scrub` wrote goes into `crates/obdkit-stn/tests/fixtures`, after reading
  it. The scrubber refuses any recording with a frame from a bus in it (#81). The hook
  refuses a staged raw recording, CI runs the same check over the tracked tree
  (`tools/find-raw-recordings.sh`), and a test refuses a fixture the scrubber would change.
- A capture of `obdkit listen` holds frames from a bus and is never tracked. It has the
  same ending and stays in the same place, the tool makes it only in a directory git
  ignores or outside a work tree, and the hook and CI refuse its first line like that of
  a raw recording. The sanctions file of `obdkit raw-read` holds a VIN and is read only
  where git does not track it.
- `local/never-publish.txt` (git-ignored, never tracked) lists literal strings that must
  never be committed, one per line, such as an adapter's serial number. The hook refuses a
  commit whose staged files contain any of them. `tools/record-fixtures.sh` adds the
  adapter's serial numbers to it; add anything else by hand.
- Enable the hook once per clone: `git config core.hooksPath .githooks` (needs `gitleaks`
  installed).

## How to work

- Work autonomously wherever possible. If something can be done, do it: do not stop to ask
  whether to continue, and do not offer a choice of next steps. When one piece of work is
  finished, start the next one from the open issues.
- Research first. At the start of a piece of work, read the code, the docs, the issues and
  any outside source it depends on, before anything is built.
- Ask questions once, straight after the research and before the work starts, and only
  those the research could not answer and that change what gets built. Where a reasoned
  recommendation exists, take it and say so. Then work through to the end without further
  questions.
- A pull request is reviewed by an agent that did not write it, its findings are fixed, and
  it is merged once CI is green, without waiting for the owner.
- Only what needs a person stays with the owner: anything done physically at a vehicle or
  an adapter, and whatever the tools themselves require a person to confirm.

## Changes

- Every change lands through a pull request, so CI (tests and gitleaks) runs before it
  reaches `main`. Open pull requests ready for review, not as drafts.
- A ruleset on `main` enforces this: a pull request is required, every CI job must pass
  (`rust`, `rust-macos`, `pytest`, `pytest-macos` and `gitleaks`), and force pushes and
  deletion are blocked. Nobody can bypass it.
- Every CI job is a required check. A change that adds or renames a job adds it to the
  ruleset as well, and keeps the list above true.

## Layout and checks

- `crates/obdkit-stn`: the Rust adapter driver. Its public API can send three things and
  nothing else; keep it that way, and keep the `link` and `channel` modules private.
  - A request: only read-only diagnostic services, to diagnostic identifiers (11-bit
    and 29-bit), on an ISO 15765 protocol (`src/request.rs`, `CanTarget`). Until an
    answer has shown that the adapter puts the ISO 15765-2 control bytes in front of
    a request, only a request that would do nothing without them
    (`ReadRequest::inert_if_unframed`); every other is refused with
    `Error::FramingUnproven` before anything is written. Keep that rule, keep the
    places that forget the proof (initialisation, protocol selection, a listen, a raw
    session), and never add a way to set the proof without an answer outside
    `#[cfg(test)]`. `docs/driver.md`, "The framing proof".
  - A raw CAN frame, in a raw session (`Adapter::raw_session`, `src/transmit.rs`): only
    a frame that a framing admits as a read (`src/framing.rs`), on the identifier the
    caller's `RawSanction` names for that session, to a unit it names, and only an
    identifier, a block or the trouble codes it names for that unit (nothing is
    admitted that is not named), after the bus has been heard at the sanctioned bit
    rate. The functions that write the transmit line take an `Admitted`, which only
    the sanction's module can make; keep that seal. The read list of a framing is
    service plus identifier or block, written out in the code and pinned by tests that
    walk every service. A read goes on the list only with a public source that states
    it and none that contradicts it, cited in `docs/raw-can.md`, section 5. The frames
    of an answer are put together by `Framing::join_answer` (`src/answer.rs`), which
    reads frames, has no way to an adapter, and returns one whole message or an
    error, never a part. Whether a first frame starts the answer to a read is
    `Framing::answer_start`, by the same rule: keep the two in one place. Whole-frame patterns (`unclassified`) and the override for a
    silent bus (`on_a_quiet_bus`) exist only with the cargo feature `bench`, which no
    build used on a vehicle has. `docs/raw-can.md` is the design of record.
  - A write, through the gate of `src/write` and in no other way: the one request of
    an operation on the list in `src/write/operation.rs`, to one control unit, from a
    plan that was made of reads at run time and confirmed
    (`Connected::identify`, `plan`, `Plan::confirm`, `Connected::execute`). The list
    has one operation, a UDS clear of stored trouble codes (stage 1), and it lists no
    unit type, so the crate as built writes to no control unit. Keep all of this:
    `WriteRequest` is made by its one constructor in `src/write/sealed.rs`, from a
    `ConfirmedPlan` and a `Prechecked` that only the checks in that file produce, with
    the bytes of the plan's operation, and `Adapter::send_write` takes it by value. A
    `Plan` holds no request bytes and its fields are private to `gate.rs`. `send_write`
    and `Channel::write_once` take nothing else and are called from nowhere else.
    Add nothing to the sealed file that makes a request or a proof another way (no
    second constructor, no trait, no `Clone`), and
    no trait on `Connected`; the checks are made for the plan and again after the
    person has typed; an unknown outcome is read back only after the unit's whole
    limit; a `Plan` and a `ConfirmedPlan` cannot be made or copied outside
    the gate; a `UnitTarget` is never a functional address; no public function takes
    bytes and sends them as anything but a `ReadRequest`; a write is written once and
    never again, and `Refused` is only the whole line echoed and answered `?`. An
    operation, and a unit type on an operation's list, is added only by a reviewed
    change with its evidence (`docs/write-gate.md`, G4.3, G7, G8, decisions D7 to
    D9). No session change, no security access, no write of data, no routine and no
    transfer is built, and OBD service 04 never is. `docs/write-gate.md` is the
    design of record, and its section 10 says what has run where: nothing of the
    gate has been sent to a vehicle or to a real adapter.
  - The first connection to a vehicle follows `docs/first-vehicle.md` in order: the
    adapter alone, the proving request, ordinary reads, listening at a proven bit
    rate, then one raw read of one unit. A later step is permitted on a vehicle once
    the one before it has been shown on that vehicle, and the tools hold that against
    the record of the procedure (`obdkit-local`, below). Nothing has run on one yet.
  - It can also listen (`Adapter::listen`, `src/raw.rs`), which sends nothing: it takes
    no identifier to send to and no data.
  - The record store of the write gate on disk (`src/write/store.rs`) is here, next to
    the gate, so that the gate's tests run with the store the tool uses
    (`src/write/store_tests.rs`). That puts file and git code inside the crate's
    privacy boundary, guarded by a check of its text and by review: a test in
    `tests/public_api.rs` holds that its only paths into the crate are its two `use`
    lines (the gate's record types and `CanId`), that it names no adapter, link,
    channel, request, sealed type, gate or transmit code, that it calls no
    `.write_all`, `fs::write`, `File::create`, `OpenOptions` or `std::process`, and
    that no other file of the driver calls `obdkit-local`, but the program
    `obdkit-adapter`, which names `obdkit_local::procedure` and nothing else of it.
    Keep all of it. With the store, the driver always depends on `obdkit-local`,
    `libc`, `nix` and `serde_json`.
- Every line the driver writes once batched commands are on ends with `|ATSS`, and a
  request is always `STPX` with its identifier, never a line of hex digits, so that an
  adapter which restarts and reads the end of a line transmits nothing. The channel is
  the one place that writes lines and it refuses any other shape (`check_shape` in
  `src/channel.rs`); keep it that way. `docs/driver.md`, "Line tails and the terminator".
- `crates/obdkit-diag`: read-only diagnostic services (OBD-II, UDS, KWP2000) on top of the
  driver. It reaches the driver only through `ReadRequest` and its `Transport` trait, and is
  tested against the scripted transports in `src/fake.rs`.
- `crates/obdkit-defs`: vehicle definitions as data, and the OBDb importer. A definition can
  only name a read-only service, and every entry carries provenance; keep both checks.
  Third-party data (OBDb signalsets, converted files) stays in `local/data/`; test
  fixtures are written by hand.
- `crates/obdkit-cli`: the `obdkit` command-line tool, on the public APIs of the three
  crates above. All logic is in its library and tested against the scripted adapter in
  `src/fake.rs`. Every command reads, but `write` with `--execute`, and output that can
  hold a VIN or a serial number goes through `src/privacy.rs`; keep both.
  - `write` and `resolve` (`src/writes.rs`) run the driver's write gate and build no
    request. An execute needs a terminal, the operating system's authentication of the
    person (`/usr/bin/sudo -k -v`, nothing run as root, no authentication kept) and a
    typed line. No option, no environment variable and no file supplies any of them, and
    nothing outside `#[cfg(test)]` stands in for the person. Never add one, and never
    write that this stops a program that makes a terminal and holds the password: it
    does not. The vehicles file and the record store are in the `local/` of the checkout
    the tool was built from and have no option. They print a vehicle identification
    number by its last six characters and never a serial number, and
    `--show-identifiers` does not apply to them. The record store (the driver's
    `src/write/store.rs`) and the vehicles file (`src/vehicles.rs`) hold identifiers in
    full and are written and read only where git does not track them; no path of the
    store derives from an identification number; a record is never deleted or changed;
    every mark of a used digest blocks the vehicle until it has an outcome on record;
    and the vehicles file has no way to say "any vehicle" or "any unit". Keep all of it,
    and keep `docs/cli.md`, "Writing", true.
  - `listen` (`src/listen.rs`) sends nothing unless `--prove-read-path` asks for the one
    `01 00` afterwards. It prints counts, identifiers and lengths, and a frame's data only
    with `--show-identifiers`. Every frame goes to the capture file, which is made before
    the adapter is opened and never where git would track it. A raw preset on another bus
    than the one of `--protocol`, and every medium speed preset, needs
    `--unproven-bit-rate`, and nothing is sent on the medium speed bus. Keep all of it.
  - `raw-read` (`src/rawread.rs`) is the one place that asks the driver for a raw
    session, and the one place a `RawSanction` is built: from an entry of the sanctions
    file, naming the reads of that command and nothing else. Whatever the file does not
    name is refused before the adapter is opened, and the vehicle is held against the
    entry (its VIN over OBD service 09) before the session. The file format has no way
    to say whole frames or a silent bus, a field it does not have is refused, and the
    crate neither has a cargo feature nor names `unclassified` or `on_a_quiet_bus`: a
    test reads the sources for that. Keep all of it, and never add an option that skips
    the check of the vehicle or of the bus. An answer is decoded only by a layout a
    public source states (`src/rawanswer.rs`), and one that is not whole or does not
    fit is reported as that. Without `--show-identifiers` no byte of an answer, no
    part number and no digest of a block is printed: counts, trouble codes and
    whether a check passed are. Where nothing in a layout tells a whole answer from
    a shortened one, the report says so. No trouble code text and no meaning of a
    configuration byte is tracked (`docs/write-gate.md`, decision D7): such data
    belongs under `local/data/`.
  - Both take the signals that end a process (`session::Interrupt`), so that a
    session is left and a listen is ended in order, and send nothing once told to
    stop. Keep it, and keep `docs/cli.md`, "Being told to stop", the procedure and
    the skill saying what to do after what it cannot cover.
  - A tool whose driver was built with the cargo feature `bench` says so first on
    every run (`BENCH_NOTICE`, from the driver's `BENCH`). Keep it.
  - The session log (`src/session.rs`) holds what standard output and standard error
    hold, masked by a `Privacy` of its own, and nothing unmasked. It asks the adapter
    nothing, never fails a command, and is not written where git would track it. Keep
    all four.
  - A command that fails in a way that stops the procedure of `docs/first-vehicle.md`
    ends standard error with the `stop:` line and has `stop` in the log
    (`Failure::stops_the_procedure`). Keep that rule, the procedure's steps 3, 4 and 5
    and the skill in step, and keep hints in error messages from saying what the procedure
    forbids on a vehicle.
  - Every command that uses a bus, but `adapter` and `resolve`, is held against the
    record of the procedure (`src/procedure.rs`) before anything is made or opened,
    and a refusal opens nothing. What is put on record comes from what a command read
    anyway: the record asks the adapter nothing, and a command sends the same with it
    as without it (a test holds that). The record is written by the tools when a step's
    condition is met and never by hand; `procedure-reset` needs a person at a terminal
    as an execute does, and no option, variable or file stands in for them. Keep all of
    it, and keep `docs/first-vehicle.md`, "The record of the steps", true.
  - `obdkit watch` (`src/watch.rs`) serves the operator page on 127.0.0.1 only, reads
    the session log and nothing else, and never opens the adapter. Its responder
    answers `GET` on four fixed paths under a loopback `Host`, and the page's script
    puts log text on the page only as text. Keep it that strict.
- `crates/obdkit-local`: files that hold data of a vehicle, made only where git does not
  track them (`ignored_by_git`), opened without following a link, and written durably.
  The session log, a capture and the record store all go through it. It knows nothing
  of an adapter. It has the record of the first vehicle procedure (`src/procedure.rs`,
  under `local/procedure` of the main checkout, found through git's common directory so
  that every worktree shares it): which steps were shown on which vehicle, keyed by a
  random directory per vehicle with an index of identification numbers, never a path
  derived from one. `obdkit` and `obdkit-adapter` both keep it and check it. Its lines
  are chained by SHA-256 (`src/sha256.rs`, held against the driver's in a test). A
  stop, a command whose lock nothing holds and that has no end, a broken chain and a
  torn last line block until a reset; a line is never changed or deleted.
- `.claude/skills/obdkit/`: the skill an agent follows to run `obdkit` for an operator.
  Its hard rule for writes: an agent runs the dry run and never the execute, which
  the operator types. Keep that rule, and keep the execute out of every command line
  of the skill (a test holds it). Likewise the agent reads the record of the
  procedure with `obdkit procedure` and never changes it or runs `procedure-reset`
  (a test holds that too).
  Tests in `crates/obdkit-cli` and in `obdkit-adapter` parse every command line in it,
  so a change to a command or an option changes the skill in the same pull request.
  It restates the stop conditions of `docs/first-vehicle.md`; keep the two in step.
- `tools/stnflash.py` with `tests/`: the Python firmware updater.
- A change to what the driver sends during initialisation or a target setup makes the
  replay tests fail until the fixtures are recorded again from a real adapter with
  `tools/record-fixtures.sh`. Never edit a fixture by hand.
- Before a pull request: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test`, and `uv run --with pytest python -m pytest -q tests`. A change to
  `crates/obdkit-stn` also runs clippy and the tests with the cargo feature `bench`, in
  a target directory of its own (`cargo test -p obdkit-stn --features bench --target-dir
  target/bench`, and clippy likewise), as the `rust` jobs in CI do. A change to
  `crates/obdkit-cli` runs its tests against that driver as well (`cargo test -p
  obdkit-cli --features obdkit-stn/bench --target-dir target/bench`). Never build with
  that feature into `target/debug`: the tool built with it can transmit a raw frame.
- Test doubles for hardware (`tests/test_stnflash.py`, `crates/obdkit-stn/src/sim.rs`) are
  written from the vendor documentation and share no code with what they test.
- Docs say which behaviour has run on real hardware or a vehicle and which has only run
  against a simulator. Keep those status sections true.

## Tracking work

- Work that could or will be done lives in GitHub issues on `toshi38/obdkit`, not in files
  in the repo. Check the open issues before starting something.
- Create an issue whenever something is left out of a change, a review finding is deferred,
  an assumption still needs checking on hardware or a vehicle, or an idea comes up that is
  worth keeping. Say what is known and what is open, and use the labels (`driver`, `stack`,
  `bench`, `flasher`, `safety`).
- Issues are public. The rules of the repo split apply to them: nothing personal, no
  vehicle identification numbers or serial numbers, no factory-derived data.
- Reference the issue in the pull request that addresses it (`Closes #N`) and close issues
  when their scope has shipped. New findings get new issues.
