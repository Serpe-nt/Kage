#!/usr/bin/env bash
# steps.sh waits|fields ENGINE: the new tests of a flow's steps, once without
# the changes and twice with them. What every step said is printed and in
# measured/.
set -euo pipefail
group="$1" engine="$2"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before the changes: six of them, the tests' own and this one are on top of it.
before="$(git rev-parse HEAD~8)"
changed=(behavior/device.ts behavior/human.ts behavior/key-counts.ts behavior/look.ts behavior/typing.ts flow/executor.ts session.ts)
case "${group}" in
    waits) pattern='between two that answered \(F533\)|\(F526, F527\)' ;;
    fields) pattern='\(F528\)|\(F529, F532, F544\)' ;;
esac
# tests NAME EXPECTED: `failed` or `passed`, as steps.mjs judges it.
tests() {
    local name="$1" expected="$2"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "parity-${engine}-*" --testNamePattern "${pattern}" || true
    node "${root}/tests/measure/steps.mjs" "${out}" "${name}" "${expected}" "${group}" "${engine}" |
        tee --append "${out}/tests.txt"
}
as_it_is() {
    for file in "${changed[@]}"; do git show "HEAD:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
}
trap as_it_is EXIT
status=0
for file in "${changed[@]}"; do git show "${before}:./packages/engine-core/src/${file}" > "packages/engine-core/src/${file}"; done
if git diff --quiet; then
    echo "error: the changes were not taken out" >&2
    exit 1
fi
tests without failed || status=1
as_it_is
git diff --exit-code
for round in 1 2; do tests "now-${round}" passed || status=1; done
exit "${status}"
