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
# must stay where git ignores them. The serial number, and the one in the name of the
# USB serial device, are added to local/never-publish.txt of the main checkout, which the
# pre-commit hook reads. See docs/driver.md, "Recording and replay".
#
# Run it with no vehicle attached and nothing on the adapter's OBD plug: the fixtures
# expect every request to end in the adapter's CAN error and nothing to be heard when
# the adapter listens, and one of them, raw-session-quiet, makes the adapter try to
# transmit a raw frame. That one is recorded with a build of the tool that has the cargo
# feature `bench`, which is the only build with that scenario. It opens the
# serial port, so nothing else may be using it. Before recording, it runs the probe once
# without recording, so that every fixture starts from an initialised adapter (echo off,
# batched commands on, preset 33), whatever the adapter was doing before.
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
# The build for the bench, kept apart from the tool that is used otherwise.
cargo build --quiet --bin obdkit-adapter --features bench --target-dir "$root/target/bench"
bench_tool=$root/target/bench/debug/obdkit-adapter
cargo build --quiet --bin obdkit

never_publish=$main/local/never-publish.txt
can_error='CAN error (is the adapter connected to a powered bus?)'
mkdir -p "$main/local"

# remember VALUE: adds VALUE to the never-publish list that the pre-commit hook reads,
# unless it is there already.
remember() {
    if ! { [ -f "$never_publish" ] && tr -d '\r' <"$never_publish" | grep -qxF -e "$1"; }; then
        printf '%s\n' "$1" >>"$never_publish"
    fi
}

# The serial number in the name of each USB serial device, which the hook must also stop.
for device in /dev/cu.usbserial-*; do
    if [ -e "$device" ]; then
        remember "${device#/dev/cu.usbserial-}"
    fi
done

# play NAME SCENARIO [OPTION...]: runs the scenario. It may end with a failed call only
# if every failure is the adapter's CAN error, which is what an adapter with no bus
# answers a request with, or a raw session refused because nothing was heard, which is
# how entering one ends with no bus. Anything else stops the script. What the calls printed is not
# shown: `info` prints the serial number.
play() {
    name=$1
    scenario=$2
    shift 2
    out=$captures/$name.out
    status=0
    "$tool" run "$scenario" "$@" >"$out" || status=$?
    unexpected=$(grep -F ': error: ' "$out" | grep -vF "$can_error" || true)
    if [ -n "$unexpected" ] ||
        { [ "$status" -ne 0 ] && ! grep -qF -e ': error: ' -e ': refused: ' "$out"; }; then
        rm -f "$out"
        echo "record-fixtures: $name did not end as an adapter with no bus does" >&2
        if [ -n "$unexpected" ]; then
            echo "$unexpected" >&2
        fi
        exit 1
    fi
    rm -f "$out"
}

# echo_at_start RAW: `on` or `off`, by whether the adapter echoed the driver's first
# `ATI` in the raw recording RAW. It looks at the first byte read after that write, so
# it does not matter how the reply was split across reads.
echo_at_start() {
    first=$(awk '/^[0-9.]* tx "ATI\\r"$/ { asked = 1; next }
        asked && /^[0-9.]* rx "/ { sub(/^[0-9.]* rx "/, ""); print substr($0, 1, 1); exit }' "$1")
    case "$first" in
        A) echo on ;;
        E) echo off ;;
        *) echo unknown ;;
    esac
}

# record NAME [SCENARIO [ECHO]]: one scenario (by default the one called NAME) into the
# fixture NAME, raw and then scrubbed. The adapter must start with echo ECHO (default
# off); if it did not, no fixture is written.
record() {
    name=$1
    scenario=${2:-$1}
    expected=${3:-off}
    rm -f "$captures/$name.raw.rec"
    echo "== $name"
    play "$name" "$scenario" --record "$captures/$name.raw.rec"
    started=$(echo_at_start "$captures/$name.raw.rec")
    if [ "$started" != "$expected" ]; then
        echo "record-fixtures: $name started with echo $started, not $expected; nothing written" >&2
        exit 1
    fi
    "$tool" scrub "$captures/$name.raw.rec" "$fixtures/$name.rec" --never-publish "$never_publish"
}

# `info` is not held against the record of docs/first-vehicle.md, and has to be the
# first thing an adapter that was plugged in again hears, so that it starts with echo
# on: it comes before `obdkit adapter`.
if [ "${1:-}" = "--replugged" ]; then
    record info-echo-on info on
fi

# The record (local/procedure, `obdkit procedure`) lets the scenarios that are no step
# of it run only with the adapter on no vehicle: `obdkit adapter` puts on record that
# nothing is on its plug. It prints nothing kept here.
"$root/target/debug/obdkit" adapter --no-session-log >/dev/null

# Every other fixture starts from the same state: an adapter that the driver has
# initialised (echo off, batched commands on) with the 500 kbps 11-bit preset selected. A probe that is not
# recorded puts it there, whatever state it was left in.
echo "== putting the adapter in its starting state"
play warm-up probe
record info
record reset
record timing
record unit
record unit-29bit
record probe-29bit
# Listens on a raw preset, which the adapter stores, and selects preset 33 again.
record listen
# Enters a raw session, which hears nothing and is refused, and selects preset 33 again.
record raw-session
# The same on a bus taken to be quiet: one raw frame, which ends in the CAN error.
plain_tool=$tool
tool=$bench_tool
record raw-session-quiet
tool=$plain_tool
# Last, so that the adapter is left in the starting state again.
record probe

echo "Now run: cargo test -p obdkit-stn"
