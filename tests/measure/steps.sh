#!/usr/bin/env bash
# steps.sh near|fields|prints|tabs-N ENGINE: the new tests once without the changes and twice
# with them (`fields`), or the other tests once. What every step said is
# printed and in measured/.
set -euo pipefail
group="$1" engine="$2"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# The commit before a group's changes, and the files they are in.
before='' changed=() project="parity-${engine}-*"
case "${group}" in
    fields)
        pattern='\(F528\)|\(F529, F532, F544\)'
        before=5c10a40d00448c508cb0b521124078f398af570a
        changed=(engine-core/src/flow/field.ts engine-core/src/behavior/look.ts engine-firefox/src/context.ts)
        ;;
    near) pattern='\(([^()]*, )?F(184|270|280|281|282|290|338|357|372|382|390|413|443|474|477|506|531|533|553)(, [^()]*)?\)|Tab|[Pp]ress|file window|file to choose|a window (of its own|a page)|a tab the page opened|runs the other steps of a flow' ;;
    prints) pattern='' project=print ;;
    tabs-*) pattern="goes back in front of a tab, ${group#tabs-}" ;;
esac
# tests NAME EXPECTED: `failed` or `passed`, as steps.mjs judges it.
tests() {
    local name="$1" expected="$2"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "${project}" --testNamePattern "${pattern}" || true
    node "${root}/tests/measure/steps.mjs" "${out}" "${name}" "${expected}" "${group}" "${engine}" |
        tee --append "${out}/tests.txt"
}
as_it_is() {
    for file in "${changed[@]}"; do git show "HEAD:./packages/${file}" > "packages/${file}"; done
}
if [[ "${group}" != fields ]]; then
    tests "${group}" passed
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
