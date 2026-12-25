#!/usr/bin/env bash
# Shows that no test of a flow in session.test.ts rests on the clock standing
# still as a step begins: lets a millisecond pass there each time, and wants
# the tests to pass, and the assertion as it was to fail. `clock.sh dry` only
# edits.
set -uo pipefail

mode="${1:-run}"
source=sidecar/packages/engine-core/src/flow/executor.ts
tests=sidecar/packages/engine-core/src/session.test.ts
out="$(mktemp)"
bad=0

edit() {
    sed -i -E "$2" "$1"
    if git diff --quiet -- "$1"; then
        echo "::error::nothing changed in $1"
        exit 1
    fi
    git diff --unified=0 -- "$1" | grep -E '^[-+] '
}
suite() {
    (cd sidecar && NO_COLOR=1 pnpm exec vitest run --project rest "${tests#sidecar/}" "$@") > "${out}" 2>&1
}
trap 'git checkout --quiet -- "${source}" "${tests}"; rm -f "${out}"' EXIT

edit "${source}" 's/\? 0 : Date\.now\(\) - asked;/? 0 : Date.now() - asked + 1;/'
if [[ "${mode}" != dry ]]; then
    if suite && grep -qE 'Tests +[0-9]+ passed' "${out}"; then
        echo "green a millisecond later: $(grep -E 'Tests ' "${out}")"
    else
        tail -n 120 "${out}"
        echo "::error::a test rests on the clock"
        bad=1
    fi
fi
edit "${tests}" "s|expect\(failed\)\.toMatch\(/the URL did not match.*|expect(failed).toContain('the URL did not match **/dead within 600 ms');|"
if [[ "${mode}" != dry ]]; then
    if ! suite -t 'flow-01' && grep -qE 'Tests +1 failed' "${out}"; then
        echo "red, as it should be: the assertion as it was"
        grep -E '^(Expected|Received|AssertionError)' "${out}" | cut -c1-400 | head -4
    else
        tail -n 60 "${out}"
        echo "::error::the assertion as it was did not fail by itself"
        bad=1
    fi
fi
exit "${bad}"
