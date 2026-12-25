#!/usr/bin/env bash
# Prints what is stored of the site a sitemap's redirect led its scout to,
# after the first fetch and after the crawl: with F492's change, where the test
# has to pass, and without it, where it has to fail. `show.sh dry` only edits.
set -uo pipefail

mode="${1:-run}"
name=a_scouts_request_that_ends_later_makes_it_no_reader
tests=crates/kage-api/tests/crawl.rs
led=crates/kage-scheduler/src/pipeline/led.rs
out="$(mktemp)"
bad=0
trap 'git checkout --quiet -- "${tests}" "${led}"; rm -f "${out}"' EXIT

edit() {
    sed -i -E "$2" "$1"
    if git diff --quiet -- "$1"; then
        echo "::error::nothing changed in $1"
        exit 1
    fi
    git diff --unified=0 -- "$1" | grep -E '^[-+] '
}
run() {
    cargo test --workspace --all-features --locked --test crawl -- --exact "${name}" --nocapture > "${out}" 2>&1
    grep -E 'STORED|panicked at|left:|right:|a reader elsewhere|^error' "${out}" | cut -c1-900
}

edit "${tests}" 's/^( *let states = led\.list_for_domain\("elsewhere\.test"\)\.await\.unwrap\(\);)$/\1 println!("STORED {states:?}");/'
if [[ "${mode}" != dry ]]; then
    echo "--- with the change"
    run
    if ! grep -qE 'test result: ok\. 1 passed' "${out}"; then
        tail -n 80 "${out}"
        echo "::error::the test does not pass"
        bad=1
    fi
fi
edit "${led}" '/pub\(super\) async fn read_before/,/^    \}/s/if course\.order\.scout \{/if false {/'
if [[ "${mode}" != dry ]]; then
    echo "--- without it"
    run
    if ! grep -q 'a reader elsewhere' "${out}"; then
        tail -n 80 "${out}"
        echo "::error::the test did not fail for its own reason"
        bad=1
    fi
fi
exit "${bad}"
