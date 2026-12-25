#!/usr/bin/env bash
# Takes one part of the change out at a time and runs its test, which has to
# compile and to fail. Never merged.
set -uo pipefail
failed=0

# without <file> <perl substitution>: one place of the file is changed.
without() {
    file="$1"
    echo "::group::without: $2"
    perl -0pi -e "\$n = ($2); END { exit(\$n == 1 ? 0 : 1) }" "${file}" && ! git diff --quiet -- "${file}" \
        || { echo "::error::not one place changed in ${file}: $2"; failed=1; }
    git diff -- "${file}"
}

# red <package> <test target arguments> -- <the test's whole name>
red() {
    local package="$1"; shift
    local target=()
    while [ "$1" != "--" ]; do target+=("$1"); shift; done
    local test="$2"
    if ! cargo test --quiet --all-features --locked --package "${package}" "${target[@]}" --no-run; then
        echo "::error::does not compile: ${test}"; failed=1; return
    fi
    cargo test --all-features --locked --package "${package}" "${target[@]}" -- --exact "${test}" > red.txt 2>&1
    grep -E "panicked at|^test |assertion|left:|right:" red.txt | head -n 12
    if grep -qE "^test ${test} \.\.\. FAILED|^    ${test}\$" red.txt; then
        verdicts+=("red: ${test}")
    else
        tail -n 30 red.txt
        echo "::error::not red: ${test}"; verdicts+=("NOT RED: ${test}"); failed=1
    fi
}

back() { git checkout --quiet -- crates; echo "::endgroup::"; }
verdicts=()

manager=crates/kage-persona/src/manager.rs
client=crates/kage-browser/src/client.rs
handoff=crates/kage-persona/src/handoff.rs
major=a_sidecar_of_another_browser_major_is_said_once_and_again_when_it_changes
order=the_order_of_the_cookies_moves_with_them
hangs=a_sidecar_that_fails_its_health_check_works_on_where_its_contract_is_known

# Nothing is warned of.
without "${manager}" 's/self\.note_browser\(engine, health\.browser_version\.as_deref\(\)\);//'
red kage-persona --test contexts -- "${major}"
back
# It is warned of at every sweep.
without "${manager}" 's/majors\.insert\(engine, runs\) != Some\(runs\)/{ majors.insert(engine, runs); true }/'
red kage-persona --test contexts -- "${major}"
back
# A major set right is not forgotten.
without "${manager}" 's/majors\.remove\(&engine\);//'
red kage-persona --test contexts -- "${major}"
back

# Any contract will do.
without "${client}" 's/speaks\.filter\(\|speaks\| \*speaks != CONTRACT_VERSION\)/speaks.filter(|_| false)/'
red kage-browser --test client -- a_sidecar_of_another_contract_is_asked_for_nothing
red kage-persona --test contexts -- a_sidecar_of_another_contract_generates_no_persona
red kage-scheduler --test paths -- a_sidecar_replaced_by_one_of_another_contract_gets_no_visit
red kage-api --test security -- readiness_says_what_is_missing_and_a_stop_lets_requests_in_flight_finish
back
# A context is opened without the question.
without "${client}" 's/self\.speaks_our_contract\(\)\.await\?;(?=\s+self\.post\("open_context")//'
red kage-browser --test client -- the_contract_is_asked_for_each_time_something_begins
back
# A failed health check passes always, and never.
without "${client}" 's/if self\.spoke_ours\.load\(Ordering::Relaxed\)/if true || self.spoke_ours.load(Ordering::Relaxed)/'
red kage-browser --test client -- "${hangs}"
back
without "${client}" 's/if self\.spoke_ours\.load\(Ordering::Relaxed\)/if false \&\& self.spoke_ours.load(Ordering::Relaxed)/'
red kage-browser --test client -- "${hangs}"
back

# Firefox's order after a page, and its cookie set anew.
without "${handoff}" 's/in_order: loaded \|\| !firefox,/in_order: !firefox,/'
red kage-persona --test services -- "${order}"
back
without "${handoff}" 's/sets_anew: firefox,/sets_anew: false,/'
red kage-persona --test services -- "${order}"
back

printf '%s\n' "${verdicts[@]}"
exit "${failed}"
