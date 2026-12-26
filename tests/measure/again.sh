#!/usr/bin/env bash
# again.sh ENGINE: the tests of a tab used again by its name (F531), twice without
# the change and four times with it. Firefox may pass without it: its page knows.
set -euo pipefail
engine="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before the change: this one is on top of it.
before="$(git rev-parse HEAD~2)"
changed=(behavior/human.ts session.ts)
# tests NAME EXPECTED: `failed` or `passed`, or `either`.
tests() {
    local name="$1" expected="$2"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "parity-${engine}-*" --testNamePattern '\(F531\)' || true
    node "${root}/tests/measure/again.mjs" "${out}" "${name}" "${expected}" | tee --append "${out}/tests.txt"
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
for round in 1 2; do tests "again-without-${round}" "$([ "${engine}" = chromium ] && echo failed || echo either)" || status=1; done
as_it_is
git diff --exit-code
for round in 1 2 3 4; do tests "again-now-${round}" passed || status=1; done
exit "${status}"
