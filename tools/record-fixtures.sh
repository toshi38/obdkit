#!/bin/sh
# Records the replay fixtures of obdkit-stn again from the adapter that is plugged in.
#
#   tools/record-fixtures.sh              every fixture an adapter with no bus can give
#   tools/record-fixtures.sh --replugged  also info-echo-on; unplug the adapter and plug
#                                         it in again first, so that it starts with echo on
#
# Each scenario is recorded raw into local/captures of the main checkout (or the
# directory named by OBDKIT_CAPTURES), which git ignores, and then scrubbed into
# crates/obdkit-stn/tests/fixtures. Raw recordings hold the adapter's serial number and
# must stay where git ignores them. See docs/driver.md, "Recording and replay".
#
# Run it with no vehicle attached: the fixtures expect every request to end in the
# adapter's CAN error. It opens the serial port, so nothing else may be using it.
set -eu

root=$(git rev-parse --show-toplevel)
main=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
captures=${OBDKIT_CAPTURES:-$main/local/captures}
fixtures=$root/crates/obdkit-stn/tests/fixtures

mkdir -p "$captures"
if git -C "$captures" rev-parse --is-inside-work-tree >/dev/null 2>&1 &&
    ! git -C "$captures" check-ignore -q .; then
    echo "record-fixtures: $captures is in a git work tree and not ignored" >&2
    exit 1
fi

cd "$root"
cargo build --quiet --bin obdkit-adapter
tool=$root/target/debug/obdkit-adapter

# record NAME ACTION...: one scenario, raw and then scrubbed.
record() {
    name=$1
    shift
    rm -f "$captures/$name.raw.rec"
    echo "== $name"
    # A probe with no bus ends in an error, which is what is being recorded.
    "$tool" "$@" --record "$captures/$name.raw.rec" >/dev/null || true
    "$tool" scrub "$captures/$name.raw.rec" "$fixtures/$name.rec"
}

if [ "${1:-}" = "--replugged" ]; then
    record info-echo-on info
    if ! grep -q '^[0-9.]* rx "ATI\\r' "$captures/info-echo-on.raw.rec"; then
        rm -f "$fixtures/info-echo-on.rec"
        echo "record-fixtures: the adapter did not start with echo on; unplug it first" >&2
        exit 1
    fi
fi
record info info
record reset run reset
record timing run timing
record unit run unit
record unit-29bit run unit-29bit
record probe-29bit run probe-29bit
# Last, so that the adapter is left on the 11-bit preset.
record probe probe

echo "Now run: cargo test -p obdkit-stn"
