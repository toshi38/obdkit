#!/bin/sh
# Lists every tracked file that starts like a raw recording of an adapter or like a capture
# of `obdkit listen`, and fails if there is one. A raw recording holds the adapter's serial
# number and whatever a vehicle sent, and only scrubbed recordings are tracked
# (docs/driver.md, "Recording and replay"). A capture holds frames from a bus and is never
# tracked (docs/cli.md, "Listening").
#
#   tools/find-raw-recordings.sh            the tracked files as they are in the work tree
#   tools/find-raw-recordings.sh --cached   the files as they are staged (the pre-commit hook)
#
# The first line of a raw recording is `obdkit-stn recording N raw`, and that of a capture
# is `obdkit capture N raw`, with a line feed or a carriage return and line feed after it,
# and perhaps spaces around it.
set -u

pattern='^[[:space:]]*obdkit-stn recording [0-9][0-9]* raw[[:space:]]*$'
capture='^[[:space:]]*obdkit capture [0-9][0-9]* raw[[:space:]]*$'
case "${1:-}" in
    --cached) where=--cached ;;
    "") where= ;;
    *)
        echo "usage: tools/find-raw-recordings.sh [--cached]" >&2
        exit 2
        ;;
esac

# shellcheck disable=SC2086 # $where is empty or one word
found=$(git grep $where -l -e "$pattern" -e "$capture" -- ':(exclude)tools/find-raw-recordings.sh')
status=$?
if [ "$status" -gt 1 ]; then
    echo "find-raw-recordings: git grep failed" >&2
    exit 2
fi
if [ -n "$found" ]; then
    echo "raw recordings or captures are tracked; only scrubbed recordings may be:" >&2
    echo "$found" >&2
    exit 1
fi
exit 0
