#!/usr/bin/env bash
# Shows that each test fails without the part of the change it is about: takes
# the part out, runs the test, wants it to fail for its own reason, puts the
# part back. First each has to pass as it is. `red.sh rust`, or `red.sh dry` (only edits).
set -uo pipefail

mode="$1"
bad=0
out="$(mktemp)"

# without <file> <sed script> : takes a part out; false when nothing changed.
without() {
    git checkout --quiet -- "$1"
    sed -i -E "$2" "$1"
    if git diff --quiet -- "$1"; then
        echo "::error::nothing changed in $1: $2"
        bad=1
        return 1
    fi
    git diff --unified=0 -- "$1" | grep -E '^[-+] '
}

# cargo_red <target args> <test> <file> <sed script>
# Over the workspace, as the suite was built: a package by itself has other
# features and would be built anew.
cargo_red() {
    local target="$1" name="$2" file="$3"
    echo "--- ${name}"
    without "${file}" "$4" || return 0
    if [[ "${mode}" == rust ]]; then
        # shellcheck disable=SC2086 # The target is several words.
        if ! cargo test --workspace --all-features --locked ${target} --no-run; then
            echo "::error::does not compile without: $4"
            bad=1
        elif cargo test --workspace --all-features --locked ${target} -- --exact "${name}" > "${out}" 2>&1; then
            cat "${out}"
            echo "::error::${name} passes without: $4"
            bad=1
        elif ! grep -q "^test ${name} \.\.\. FAILED" "${out}"; then
            cat "${out}"
            echo "::error::${name} did not fail by itself"
            bad=1
        else
            echo "red, as it should be: ${name}"
            grep -A6 "panicked at" "${out}" | cut -c1-400 | head -14
        fi
    fi
    git checkout --quiet -- "${file}"
}

# green <target args> <test>... : each passes as the tree is.
green() {
    local target="$1" name
    shift
    [[ "${mode}" == rust ]] || return 0
    # shellcheck disable=SC2086 # The target is several words.
    cargo test --workspace --all-features --locked ${target} --no-fail-fast -- --exact "$@" > "${out}" 2>&1
    for name in "$@"; do
        if grep -q "^test ${name} \.\.\. ok" "${out}"; then
            echo "green: ${name}"
        else
            echo "::error::${name} does not pass"
            bad=1
            grep -A8 "'${name}'.* panicked at" "${out}" | cut -c1-1200
            grep -A12 '^error' "${out}" | head -60
        fi
    done
}

worker=crates/kage-api/src/jobs/worker.rs

green "--test crawl" a_server_that_stops_does_not_ask_again_for_the_sitemap_it_cut
green "--test jobs" \
    a_server_that_stops_does_not_ask_again_for_the_page_it_cut \
    a_runner_hears_the_stop_while_a_claim_waits \
    a_runner_that_sleeps_gives_its_job_back_when_the_server_stops \
    a_worker_that_is_told_to_stop_claims_no_job

# The runner knows of the stop only what the task that renews its lease says.
deaf='s/_ if \*self\.stopping\.borrow\(\)/_ if false \&\& *self.stopping.borrow()/'
cargo_red "--test crawl" a_server_that_stops_does_not_ask_again_for_the_sitemap_it_cut "${worker}" "${deaf}"
cargo_red "--test jobs" a_server_that_stops_does_not_ask_again_for_the_page_it_cut "${worker}" "${deaf}"
# It is not woken by it.
cargo_red "--test jobs" a_runner_that_sleeps_gives_its_job_back_when_the_server_stops "${worker}" \
    's/Ok\(\(\)\) = self\.stopping\.changed\(\) => \{\}/Ok(()) = std::future::pending::<Result<(), ()>>() => {}/'
# The same of a flow only, which waits in a place of its own.
cargo_red "--test jobs" a_runner_that_sleeps_gives_its_job_back_when_the_server_stops "${worker}" \
    '/async fn wait_until/,/^    \}/s/\(\) = self\.told\(\) => \{\}/_ = self.signal.changed() => {}/'
# It is told late, as after a claim that waits.
cargo_red "--test jobs" a_runner_hears_the_stop_while_a_claim_waits "${worker}" \
    's/^            shutdown\.await;$/            shutdown.await; tokio::time::sleep(Duration::from_secs(20)).await;/'
# The worker looks at it only after a first round of claims.
cargo_red "--test jobs" a_worker_that_is_told_to_stop_claims_no_job "${worker}" \
    's/^    while !\*stopping\.borrow\(\) \{/    let mut turns = 0; while { turns += 1; turns == 1 || !*stopping.borrow() } {/'
rm -f "${out}"
exit "${bad}"
