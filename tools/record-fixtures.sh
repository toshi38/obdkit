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

# record NAME [SCENARIO]: one scenario (by default the one called NAME) into the fixture
# NAME, raw and then scrubbed. A scenario may end with a failed
# call only if every failure is the adapter's CAN error, which is what an adapter with
# no bus answers a request with. Anything else stops the script.
record() {
    name=$1
    scenario=${2:-$1}
    rm -f "$captures/$name.raw.rec"
    echo "== $name"
    out=$captures/$name.out
    status=0
    # What the calls printed is not shown: `info` prints the serial number.
    "$tool" run "$scenario" --record "$captures/$name.raw.rec" >"$out" || status=$?
    unexpected=$(grep -F ': error: ' "$out" | grep -vF "$can_error" || true)
    if [ -n "$unexpected" ] || { [ "$status" -ne 0 ] && ! grep -qF ': error: ' "$out"; }; then
        rm -f "$out"
        echo "record-fixtures: $name did not end as an adapter with no bus does" >&2
        if [ -n "$unexpected" ]; then
            echo "$unexpected" >&2
        fi
        exit 1
    fi
    rm -f "$out"
    "$tool" scrub "$captures/$name.raw.rec" "$fixtures/$name.rec" --never-publish "$never_publish"
}

if [ "${1:-}" = "--replugged" ]; then
    record info-echo-on info
    if ! grep -q '^[0-9.]* rx "ATI\\r' "$captures/info-echo-on.raw.rec"; then
        rm -f "$fixtures/info-echo-on.rec"
        echo "record-fixtures: the adapter did not start with echo on; unplug it first" >&2
        exit 1
    fi
fi
record info
record reset
record timing
record unit
record unit-29bit
record probe-29bit
# Last, so that the adapter is left on the 11-bit preset.
record probe

echo "Now run: cargo test -p obdkit-stn"
