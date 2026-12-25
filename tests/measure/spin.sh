#!/usr/bin/env bash
# spin.sh COMMAND...: runs the command while twice as many loops as there are processors keep them busy.
set -euo pipefail
spinning=()
trap 'kill "${spinning[@]}" 2> /dev/null || true' EXIT
for _ in $(seq $(($(nproc) * 2))); do
    (while :; do :; done) &
    spinning+=("$!")
done
"$@"
