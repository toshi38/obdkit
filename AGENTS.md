# AGENTS.md

## Repo split

- Everything tracked by git must be safe to publish: no owner details, vehicle list, VINs,
  serial numbers, captures, vendor firmware or factory-derived data.
- All of that goes in `local/`, which is git-ignored (see `local/README.md` for its layout).
  Tracked code and docs refer to it by path and work when it is empty.

## Leak scanning

- gitleaks runs in CI and as a pre-commit hook, with the default secret rules plus a VIN rule
  (`.gitleaks.toml`). The hook also refuses any staged file under `local/`.
- Enable the hook once per clone: `git config core.hooksPath .githooks` (needs `gitleaks`
  installed).

## Changes

- Every change lands through a pull request, so CI (tests and gitleaks) runs before it
  reaches `main`. Open pull requests ready for review, not as drafts.
- A ruleset on `main` enforces this: a pull request is required, every CI job must pass
  (`rust`, `rust-macos`, `pytest`, `pytest-macos` and `gitleaks`), and force pushes and
  deletion are blocked. Nobody can bypass it.
- Every CI job is a required check. A change that adds or renames a job adds it to the
  ruleset as well, and keeps the list above true.

## Layout and checks

- `crates/obdkit-stn`: the Rust adapter driver. Its public API can only send read-only
  diagnostic services to diagnostic identifiers (11-bit and 29-bit); keep it that way
  (`src/request.rs`, `CanTarget`, and the private `link` and `channel` modules).
- `crates/obdkit-diag`: read-only diagnostic services (OBD-II, UDS, KWP2000) on top of the
  driver. It reaches the driver only through `ReadRequest` and its `Transport` trait, and is
  tested against the scripted transports in `src/fake.rs`.
- `crates/obdkit-defs`: vehicle definitions as data, and the OBDb importer. A definition can
  only name a read-only service, and every entry carries provenance; keep both checks.
  Third-party data (OBDb signalsets, converted files) stays in `local/data/`; test
  fixtures are written by hand.
- `crates/obdkit-cli`: the `obdkit` command-line tool, on the public APIs of the three
  crates above. All logic is in its library and tested against the scripted adapter in
  `src/fake.rs`. Every command reads, and output that can hold a VIN or a serial number goes
  through `src/privacy.rs`; keep both.
- `tools/stnflash.py` with `tests/`: the Python firmware updater.
- Before a pull request: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test`, and `uv run --with pytest python -m pytest -q tests`.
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
