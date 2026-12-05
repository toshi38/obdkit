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
