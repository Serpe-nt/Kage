#!/usr/bin/env bash
# run.sh TREE ENGINE NAME LABEL: runs NAME.integration.test.ts with the sources
# of that tree. The rows go to measured/rows.jsonl of this one, each with the label.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tree="$(cd "$1" && pwd)" engine="$2" name="$3"
test="packages/engine-${engine}/src/measure-${name}.integration.test.ts"
cp "${here}/${name}.integration.test.ts" "${tree}/sidecar/${test}"
trap 'rm -f "${tree}/sidecar/${test}"' EXIT
if [ "${engine}" = firefox ] && [ "$4" = before ]; then
    export SIDECAR_CAMOUFOX_DIR="${HOME}/camoufox-before"
fi
mkdir -p "${here}/../../measured"
out="$(cd "${here}/../../measured" && pwd)/rows.jsonl"
cd "${tree}/sidecar"
MEASURE_OUT="${out}" MEASURE_LABEL="$4" MEASURE_DIR="${here}" pnpm exec vitest run --project rest "${test}"
