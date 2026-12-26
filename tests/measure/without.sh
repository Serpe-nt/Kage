#!/usr/bin/env bash
# The tests of F563 with other sources: which has to fail with which.
set -euo pipefail
manager=crates/kage-persona/src/manager.rs
stays=a_persona_stays_until_the_one_that_replaces_it_was_generated
mix=a_replaced_persona_leaves_its_place_in_the_mix
generator=a_corrected_persona_keeps_its_generator_whatever_is_set

# must_fail TEST: it alone of the three.
must_fail() {
    cargo test --package kage-persona --all-features --locked --test lifecycle -- \
        "${stays}" "${mix}" "${generator}" 2>&1 | tee run.log || true
    for test in "${stays}" "${mix}" "${generator}"; do
        if [ "${test}" = "$1" ]; then wanted=FAILED; else wanted=ok; fi
        grep --quiet "^test ${test} \.\.\. ${wanted}" run.log
    done
}

git fetch --quiet --depth 1 origin "${BEFORE}"
git checkout --quiet "${BEFORE}" -- "${manager}"
echo "== the sources before"
must_fail "${stays}"

git checkout --quiet HEAD -- "${manager}"
sed --in-place '/\.filter(|other| Some(other\.id) != replaces)/d' "${manager}"
git diff --quiet && exit 1
echo "== the old persona is counted"
must_fail "${mix}"

git checkout --quiet HEAD -- "${manager}"
sed --in-place 's/if replaces\.is_some() {/if false \&\& replaces.is_some() {/' "${manager}"
git diff --quiet && exit 1
echo "== the last corrected persona has a say"
must_fail "${generator}"
git checkout --quiet HEAD -- "${manager}"
