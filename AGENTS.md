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

## Layout and checks

- `crates/obdkit-stn`: the Rust adapter driver. Its public API can only send read-only
  diagnostic services to 11-bit diagnostic identifiers; keep it that way (`src/request.rs`,
  `CanTarget`, and the private `link` and `channel` modules).
- `tools/stnflash.py` with `tests/`: the Python firmware updater.
- Before a pull request: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test`, and `uv run --with pytest python -m pytest -q tests`.
- Test doubles for hardware (`tests/test_stnflash.py`, `crates/obdkit-stn/src/sim.rs`) are
  written from the vendor documentation and share no code with what they test.
- Docs say which behaviour has run on real hardware or a vehicle and which has only run
  against a simulator. Keep those status sections true.
