#!/usr/bin/env bash
# steps.sh new|near|fields ENGINE: the new tests once without the changes and twice
# with them (`new`, `fields`), or the tests beside them once. What every step said is
# printed and in measured/.
set -euo pipefail
group="$1" engine="$2"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before a group's changes, and the files they are in.
before='' changed=()
case "${group}" in
    new)
        pattern='\(F553\)|\(F555\)'
        before=bc1cf9f6526e4009f18c7007a555e772396476c0
        changed=(engine-core/src/flow/executor.ts engine-core/src/flow/field.ts engine-core/src/session.ts engine-core/src/behavior/human.ts engine-core/src/behavior/look.ts engine-chromium/src/context.ts engine-firefox/src/context.ts)
        ;;
    fields)
        pattern='\(F528\)|\(F529, F532, F544\)'
        before=9a21139ceda36abe6bc9b50e972510a7c063777e
        changed=(engine-core/src/flow/executor.ts engine-core/src/flow/field.ts engine-core/src/session.ts engine-core/src/behavior/human.ts)
        ;;
    near) pattern='\(F(184|270|280|282|338|357|390|413|443|474|531|533)\)|Tab|[Pp]ress|file window|file to choose|runs the other steps of a flow' ;;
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
    for file in "${changed[@]}"; do git show "HEAD:./packages/${file}" > "packages/${file}"; done
}
if [[ "${group}" == near ]]; then
    tests near passed
    exit
fi
status=0
trap as_it_is EXIT
for file in "${changed[@]}"; do git show "${before}:./packages/${file}" > "packages/${file}"; done
if git diff --quiet; then
    echo "error: the changes were not taken out" >&2
    exit 1
fi
tests without failed || status=1
as_it_is
git diff --exit-code
for round in 1 2; do tests "now-${round}" passed || status=1; done
exit "${status}"
