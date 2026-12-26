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

echo "--- F520: the schema without its fix"
git show 1b4c8265b5558841d57f91d6b1a7fee306b7d863:"${schema}" > "${schema}"
git diff --quiet && { echo "::error::the schema did not change"; bad=1; }
red '-p kage-store --test repositories' a_long_address_has_its_place_in_the_crawl_frontier
red '-p kage-api --test crawl' a_long_link_is_read_and_stops_no_crawl
back "${schema}"

echo "--- F521: the schema's three checks as they were"
sed -i 's/BETWEEN 100 AND 999/BETWEEN 100 AND 599/' "${schema}"
git diff --quiet && { echo "::error::the schema did not change"; bad=1; }
red '-p kage-store --test repositories --test jobs' \
    a_sites_status_is_kept_as_it_came_and_a_zero_character_is_replaced \
    deliveries_are_claimed_one_per_receiver_and_logged_attempt_by_attempt
red '-p kage-api --test fetch' an_odd_status_and_a_zero_character_in_a_page_end_with_a_result
back "${schema}"

echo "--- F521: zero characters left where they are"
store=crates/kage-store/src/convert.rs
sed -i '/^    without_nul(&mut json);$/d' "${store}"
git diff --quiet && { echo "::error::the store did not change"; bad=1; }
red '-p kage-store --lib --test repositories --test jobs' \
    convert::tests::a_zero_character_is_stored_as_a_browser_shows_it \
    a_sites_status_is_kept_as_it_came_and_a_zero_character_is_replaced \
    an_item_that_ends_with_a_zero_character_in_its_words_ends
red '-p kage-api --test fetch' an_odd_status_and_a_zero_character_in_a_page_end_with_a_result
back "${store}"

echo "--- F518: the count and its query data as they were"
git checkout --quiet 7d1cb0995e4cfd529be28cdbb2e9a890ade45954 -- crates/kage-store/src/repo/fetch.rs .sqlx
git reset --quiet
git diff --quiet && { echo "::error::the count did not change"; bad=1; }
red '-p kage-store --test repositories' a_keys_requests_are_counted_since_a_moment
back crates/kage-store/src/repo/fetch.rs
git checkout --quiet -- .sqlx && git clean -fdq .sqlx
exit "${bad}"
