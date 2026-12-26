#!/usr/bin/env bash
# Shows that each test fails without its part of the change. Never merged.
set -uo pipefail
bad=0
out="$(mktemp)"

schema=crates/kage-store/migrations/0037_initial_schema.sql

# red <target> <test>...: each test fails as the tree stands now.
red() {
    local target="$1" name
    shift
    git diff --unified=0 | grep -E '^[-+] '
    # The migration is built into the store.
    touch crates/kage-store/src/*.rs crates/kage-store/src/repo/*.rs
    # shellcheck disable=SC2086 # The target is several words.
    cargo test --all-features --locked --no-fail-fast ${target} -- --exact "$@" > "${out}" 2>&1
    for name in "$@"; do
        if grep -q "^test ${name} \.\.\. FAILED" "${out}"; then
            echo "red, as it should be: ${name}"
        elif grep -q "^test ${name} \.\.\. ok" "${out}"; then
            echo "::error::passes without the change: ${name}"
            bad=1
        else
            echo "::error::did not compile or did not start: ${name}"
            bad=1
        fi
    done
    grep -A6 "panicked at" "${out}" | cut -c1-600 | head -60
    [[ "${bad}" == 0 ]] || tail -40 "${out}"
}

# back <file>
back() {
    git checkout --quiet -- "$1"
    touch "$1"
}

echo "--- F521: the schema's three checks as they were"
sed -i 's/BETWEEN 100 AND 999/BETWEEN 100 AND 599/' "${schema}"
git diff --quiet && { echo "::error::the schema did not change"; bad=1; }
red '-p kage-api --test fetch' an_odd_status_and_a_zero_character_in_a_page_end_with_a_result
back "${schema}"

echo "--- F521: zero characters left where they are"
store=crates/kage-store/src/convert.rs
sed -i '/^    without_nul(&mut json);$/d' "${store}"
git diff --quiet && { echo "::error::the store did not change"; bad=1; }
red '-p kage-api --test fetch' an_odd_status_and_a_zero_character_in_a_page_end_with_a_result \
    a_zero_character_in_what_a_browser_brings_back_ends_with_a_result
back "${store}"
exit "${bad}"
