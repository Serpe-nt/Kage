#!/usr/bin/env bash
# run.sh ENGINE PART: runs typed.integration.test.ts beside the sources of
# that engine, offline. The rows go to measured/rows.jsonl.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
test="packages/engine-$1/src/measure-typed.integration.test.ts"
cp tests/measure/typed.integration.test.ts "sidecar/${test}"
trap 'rm -f "${root}/sidecar/${test}"' EXIT
mkdir -p measured
export MEASURE_ENGINE="$1" MEASURE_PART="$2" MEASURE_OUT="${root}/measured/rows.jsonl"
cd sidecar
"${root}/tests/measure/offline.sh" ./node_modules/.bin/vitest run --project rest "${test}" \
    2>&1 | tee --append "${root}/measured/log.txt"
