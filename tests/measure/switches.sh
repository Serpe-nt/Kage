#!/usr/bin/env bash
# switches.sh: measures the groups of Kage's switches, offline. The rows go to
# measured/rows.jsonl.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
export MEASURE_OUT="${root}/measured/rows.jsonl" MEASURE_TOOLS="${root}/tests/measure"
test="packages/engine-chromium/src/measure-switches.integration.test.ts"
cp tests/measure/switches.integration.test.ts "sidecar/${test}"
mkdir -p measured
cd sidecar
"${root}/tests/measure/offline.sh" ./node_modules/.bin/vitest run --project rest "${test}" \
    2>&1 | tee --append "${root}/measured/log.txt"
