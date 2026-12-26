#!/usr/bin/env bash
# scroll.sh ENGINE: the tests of a scroll to any place of any page (F530) and of
# the driver's click on a redirected mail address (F573), twice without the
# changes and three times with them. What they noted is printed and in measured/.
set -euo pipefail
engine="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before both changes, by its name: what lies on top may be merged.
before=de7e8ea58ebbc785ef00dbd3588f1910ec7d392c
changed=(behavior/human.ts flow/input-reached.ts session.ts)
# tests NAME EXPECTED: `failed` or `passed`, as scroll.mjs judges it.
tests() {
    local name="$1" expected="$2"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "parity-${engine}-*" --testNamePattern '\((F530|F573)\)' || true
    node "${root}/tests/measure/scroll.mjs" "${out}" "${name}" "${expected}" "${engine}" | tee --append "${out}/tests.txt"
}
as_it_is() {
    for file in "${changed[@]}"; do git show "HEAD:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
}
trap as_it_is EXIT
status=0
for file in "${changed[@]}"; do git show "${before}:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
if git diff --quiet || (cd packages/engine-core/src && grep -l 'F530\|F573' "${changed[@]}"); then
    echo "error: the changes were not taken out" >&2
    exit 1
fi
for round in 1 2; do tests "without-${round}" failed || status=1; done
as_it_is
git diff --exit-code
for round in 1 2 3; do tests "now-${round}" passed || status=1; done
exit "${status}"
