#!/usr/bin/env bash
# run.sh ENGINE WAY...: measures one way after the other, offline. The rows go
# to measured/rows.jsonl. One way's failure says nothing about the next.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
export MEASURE_ENGINE="$1" MEASURE_WAY MEASURE_OUT="${root}/measured/rows.jsonl" MEASURE_TOOLS="${root}/tests/measure"
shift
test="packages/engine-${MEASURE_ENGINE}/src/measure-windows.integration.test.ts"
cp tests/measure/windows.integration.test.ts "sidecar/${test}"
trap 'rm -f "${root}/sidecar/${test}"' EXIT
mkdir -p measured
failed=0
cd sidecar
for MEASURE_WAY in "$@"; do
    "${root}/tests/measure/offline.sh" ./node_modules/.bin/vitest run --project rest "${test}" \
        2>&1 | tee --append "${root}/measured/log.txt" || failed=1
done
exit "${failed}"
