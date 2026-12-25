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

green "--test flows" \
    a_capture_whose_result_is_not_written_leaves_no_request_open \
    a_flow_is_one_browser_attempt_paced_like_a_person_with_a_capture_per_step
green "--test crawl" \
    a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request \
    a_disabled_key_leaves_a_crawl_partial_and_a_batch_that_was_read_whole

crawl=crates/kage-api/src/jobs/worker/crawl.rs

# F501: the request of a capture is stored as an open one.
cargo_red "--test flows" a_capture_whose_result_is_not_written_leaves_no_request_open \
    crates/kage-scheduler/src/pipeline.rs \
    '/pub async fn keep_capture/,/save_answered/{s/finished_at: Some\(now\)/finished_at: None/;s/outcome: Some\(outcome\)/outcome: None/}'
# F502: a crawl that is ended as a whole does not say so.
cargo_red "--test crawl" a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request "${crawl}" \
    's/\.get_or_insert_with\(\|\| "failed"\.to_owned\(\)\);/.is_some();/'
cargo_red "--test crawl" a_disabled_key_leaves_a_crawl_partial_and_a_batch_that_was_read_whole "${crawl}" \
    's/\.get_or_insert_with\(\|\| "failed"\.to_owned\(\)\);/.is_some();/'
# F499, whose write has changed: its sitemaps stay as they were.
cargo_red "--test crawl" a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request "${crawl}" \
    '/fn end_stored_crawl/,/^    \}/s/leave_unread\(&mut kept\.progress\.sitemaps\);//'
rm -f "${out}"
exit "${bad}"
