#!/usr/bin/env bash
# seen.sh ENGINE: the tests of a hand that goes to what a person sees (F526,
# F527), twice without the change and three times with it. What the step of
# every page said and what the page heard pressed is printed and in measured/.
set -euo pipefail
engine="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before the change: this one is on top of it.
before="$(git rev-parse HEAD~3)"
changed=(behavior/device.ts behavior/human.ts behavior/index.ts flow/executor.ts session.ts)
# tests NAME EXPECTED: `failed` or `passed`, as seen.mjs judges it.
tests() {
    local name="$1" expected="$2"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "parity-${engine}-*" --testNamePattern '\(F526, F527\)' || true
    node "${root}/tests/measure/seen.mjs" "${out}" "${name}" "${expected}" | tee --append "${out}/tests.txt"
}
as_it_is() {
    for file in "${changed[@]}"; do git show "HEAD:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
}
trap as_it_is EXIT
status=0
for file in "${changed[@]}"; do git show "${before}:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
if git diff --quiet; then
    echo "error: the change was not taken out" >&2
    exit 1
fi
for round in 1 2; do tests "without-${round}" failed || status=1; done
as_it_is
git diff --exit-code
for round in 1 2 3; do tests "now-${round}" passed || status=1; done
exit "${status}"
