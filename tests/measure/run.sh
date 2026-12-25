#!/usr/bin/env bash
# run.sh ROUNDS: starts Kage's Chrome as it was and as it is, by turns and
# offline. The rows go to measured/rows.jsonl.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
engine="${root}/sidecar/packages/engine-chromium/src/engine.ts"
test="packages/engine-chromium/src/measure-first-tab.integration.test.ts"
mkdir -p measured
cp "${engine}" "${RUNNER_TEMP}/engine-now.ts"
cp tests/measure/first-tab.integration.test.ts "sidecar/${test}"
trap 'cp "${RUNNER_TEMP}/engine-now.ts" "${engine}"; rm -f "${root}/sidecar/${test}"' EXIT
export MEASURE_OUT="${root}/measured/rows.jsonl" MEASURE_ROUND MEASURE_VARIANT
cd sidecar
for MEASURE_ROUND in $(seq "$1"); do
    order=(before now)
    if ((MEASURE_ROUND % 2 == 0)); then order=(now before); fi
    for MEASURE_VARIANT in "${order[@]}"; do
        cp "${RUNNER_TEMP}/engine-${MEASURE_VARIANT}.ts" "${engine}"
        "${root}/tests/measure/offline.sh" ./node_modules/.bin/vitest run --project rest "${test}" \
            2>&1 | tee --append "${root}/measured/log.txt"
    done
done
