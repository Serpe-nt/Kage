#!/usr/bin/env bash
# The last warnings and errors of a log of Kage or of a sidecar, which write
# one shape (spec §20, F144), with anything that looks like an address
# replaced:
#
#   tests/live/warnings.sh <how many> < <log>
#
# A log without a single line of that shape cannot be read. That is an error
# and is said, or it would look like a log without a warning.
set -euo pipefail

log="$(cat)"
if ! grep --quiet -E '"level":"(TRACE|DEBUG|INFO|WARN|ERROR|FATAL)"' <<< "${log}"; then
    echo "error: no line of this log could be read" >&2
    exit 1
fi
{ grep -E '"level":"(WARN|ERROR|FATAL)"' <<< "${log}" || true; } | tail -n "$1" \
    | sed -E 's/([0-9]{1,3}\.){3}[0-9]{1,3}/[address]/g'
