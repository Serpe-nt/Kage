#!/usr/bin/env bash
# run.sh ENGINE LOAD ROUNDS KINDS: runs tab.integration.test.ts beside the
# sources of that engine. The rows go to measured/rows.jsonl.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
test="packages/engine-$1/src/measure-tab.integration.test.ts"
cp tests/measure/tab.integration.test.ts "sidecar/${test}"
trap 'rm -f "${root}/sidecar/${test}"' EXIT
mkdir -p measured
export MEASURE_ENGINE="$1" MEASURE_LOAD="$2" MEASURE_ROUNDS="$3" MEASURE_KINDS="$4"
export MEASURE_OUT="${root}/measured/rows.jsonl"
cd sidecar
pnpm exec vitest run --project rest "${test}"
