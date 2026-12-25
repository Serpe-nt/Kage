#!/usr/bin/env bash
# Runs the tests that cut a sitemap many times while every processor is busy:
# as the tree is, where none may fail, and without the runner's look at the
# stop, where the count is only told.
set -uo pipefail

times=40
worker=crates/kage-api/src/jobs/worker.rs
out="$(mktemp)"
busy=()
trap 'kill "${busy[@]}" 2> /dev/null; git checkout --quiet -- "${worker}"; rm -f "${out}"' EXIT

run() {
    cargo test --workspace --all-features --locked --test crawl -- --exact \
        a_server_that_stops_does_not_ask_again_for_the_sitemap_it_cut \
        a_sitemap_whose_fetch_was_cut_is_asked_for_again \
        a_sitemap_is_not_asked_for_again_before_its_cut_request_ended \
        "$@" > "${out}" 2>&1
}

# rounds <what> <args>... : sets `failed`.
rounds() {
    local what="$1" n
    shift
    failed=0
    cargo test --workspace --all-features --locked --test crawl --no-run || exit 1
    for ((n = 0; n < $(nproc) * 3; n++)); do
        while :; do :; done &
        busy+=("$!")
    done
    for ((n = 1; n <= times; n++)); do
        if ! run "$@"; then
            failed=$((failed + 1))
            grep -E -A4 'panicked at|^error' "${out}" | cut -c1-300 | head -8
        fi
    done
    kill "${busy[@]}"
    wait "${busy[@]}" 2> /dev/null
    busy=()
    echo "${what}: ${failed} of ${times} rounds failed"
}

rounds "as the tree is"
bad="${failed}"
sed -i -E 's/_ if \*self\.stopping\.borrow\(\)/_ if false \&\& *self.stopping.borrow()/' "${worker}"
git diff --quiet -- "${worker}" && { echo "::error::nothing changed"; exit 1; }
# The new test holds the renewal and fails every time.
rounds "without the look, the renewal left alone" \
    --skip a_server_that_stops_does_not_ask_again_for_the_sitemap_it_cut
if ((bad > 0)); then
    echo "::error::${bad} rounds failed as the tree is"
    exit 1
fi
