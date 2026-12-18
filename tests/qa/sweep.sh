#!/usr/bin/env bash
# Round two's regression sweep: round one's 111 repro.sh as filed, against
# the stacks of this round. Usage: sweep.sh LANE ID...
#   LANE shared: one stack `sw-<lane>` with `fast`, every id on it in turn.
#   LANE own:    each id brings its own stack (their second line says how).
#   LANE fresh:  each id on a fresh stack of its own (stack.sh up + fast).
# Writes /out/qa2/sweep/<id>[-fresh].log and appends `<id> <verdict> <seconds>`
# to /out/qa2/sweep/summary.txt.
#
# What a repro leaves: the stack it was given, up, as it found it, and no
# stack of its own. The sweep holds every lane to that (QA round four, F245:
# round two's pool-03 left its own stack up, brought down by hand; the round
# names round three's api-08 with it): the shared stack is brought up again
# before the next id when a repro took it down, and a stack a repro left up
# (its own, or one named after the stack it was given, `<stack>-...`) is
# brought down after it; each time a `note:` line in summary.txt says so.
set -uo pipefail
lane="${1:?lane}"
shift
out="${SWEEP_OUT:-/out/qa2/sweep}"
mkdir -p "${out}"
stack_sh=/scripts/qa/stack.sh
findings="${SWEEP_FINDINGS:-/out/qa1/findings}"
verdict_of() {
    local log="$1" code="$2"
    if [ "${code}" = 0 ] && tail -n 3 "${log}" | grep --quiet '^REPRODUCED'; then
        echo REPRODUCED
    elif tail -n 3 "${log}" | grep --quiet '^NOT-REPRODUCED'; then
        echo NOT-REPRODUCED
    else
        echo "ERROR(${code})"
    fi
}
run_one() {
    local id="$1" stack="$2" suffix="$3" script="${4:-${findings}/${1}/repro.sh}"
    local log="${out}/${id}${suffix}.log" start end code
    start=$(date +%s)
    (cd "${findings}/${id}" && timeout 2400 bash "${script}" "${stack}") > "${log}" 2>&1
    code=$?
    end=$(date +%s)
    local verdict
    verdict="$(verdict_of "${log}" "${code}")"
    { echo "--- firewall after ${id}"; bash "${stack_sh}" fw; } > "${out}/${id}${suffix}.fw" 2>&1
    echo "${id}${suffix} ${verdict} $((end - start)) $(date -u +%H:%M:%SZ)" | tee -a "${out}/summary.txt"
}
# Whether a stack is up (stack.sh's own test).
is_up() {
    [ -f "/target/qa/runs/$1/env.sh" ]
}
# leftovers ID STACK [after]: brings down STACK and the stacks named after it
# (`STACK-...`) that ID left up; with `after`, only those named after it.
leftovers() {
    local id="$1" stack="$2" run left
    for run in "/target/qa/runs/${stack}" "/target/qa/runs/${stack}"-*; do
        [ -f "${run}/env.sh" ] || continue
        [ "${3:-}" = after ] && [ "${run}" = "/target/qa/runs/${stack}" ] && continue
        left="${run##*/}"
        echo "note: ${id} left the stack ${left} up; the sweep brought it down" | tee -a "${out}/summary.txt"
        bash "${stack_sh}" down "${left}" > /dev/null 2>&1
    done
}
shared_up() {
    bash "${stack_sh}" up "$1" >> "${out}/$1-up.log" 2>&1 || return 1
    bash "${stack_sh}" fast "$1" >> "${out}/$1-up.log" 2>&1
}
case "${lane}" in
shared)
    stack="sw-shared"
    for id in "$@"; do
        if ! is_up "${stack}"; then
            shared_up "${stack}" || { echo "stack ${stack} failed before ${id}" | tee -a "${out}/summary.txt"; exit 1; }
        fi
        run_one "${id}" "${stack}" ""
        if ! is_up "${stack}"; then
            echo "note: ${id} took the shared stack ${stack} down; the next id gets it up again" | tee -a "${out}/summary.txt"
        fi
        leftovers "${id}" "${stack}" after
    done
    if is_up "${stack}"; then bash "${stack_sh}" down "${stack}" > /dev/null 2>&1; fi
    ;;
own)
    for id in "$@"; do
        run_one "${id}" "sw-own-${id}" ""
        leftovers "${id}" "sw-own-${id}"
    done
    ;;
fresh)
    for id in "$@"; do
        stack="sw-f-${id}"
        bash "${stack_sh}" up "${stack}" > "${out}/${id}-fresh-up.log" 2>&1
        bash "${stack_sh}" fast "${stack}" >> "${out}/${id}-fresh-up.log" 2>&1
        run_one "${id}" "${stack}" "-fresh"
        if is_up "${stack}"; then bash "${stack_sh}" down "${stack}" > /dev/null 2>&1; fi
        leftovers "${id}" "${stack}"
    done
    ;;
alt)
    # A corrected copy of a repro (round B's), on its own stack: alt ID FILE
    run_one "$1" "sw-alt-$1" "-alt" "$2"
    leftovers "$1" "sw-alt-$1"
    ;;
esac
echo "lane ${lane} done $(date -u +%H:%M:%SZ)" | tee -a "${out}/summary.txt"
