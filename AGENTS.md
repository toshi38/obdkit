# AGENTS.md

## Repo split

- Everything tracked by git must be safe to publish: no owner details, vehicle list, VINs,
  serial numbers, captures, vendor firmware or factory-derived data.
- All of that goes in `local/`, which is git-ignored (see `local/README.md` for its layout).
  Tracked code and docs refer to it by path and work when it is empty.
