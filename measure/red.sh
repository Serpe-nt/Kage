#!/usr/bin/env bash
# Shows that each test fails without its part of the change. Never merged.
set -uo pipefail
bad=0
out="$(mktemp)"

# red <target> <test>...: each test fails as the tree stands now.
red() {
    local target="$1" name
    shift
    git diff --unified=0 | grep -E '^[-+] '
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

# without <file> <sed script>
without() {
    sed -i "$2" "$1"
    touch "$1"
    git diff --quiet && { echo "::error::$1 did not change"; bad=1; }
}

schema=crates/kage-store/migrations/0037_initial_schema.sql
echo "--- F590: one of the eight indexes is back"
without "${schema}" '$aCREATE INDEX results_created_idx ON results (created_at);'
red '-p kage-store --test migrations' a_busy_table_has_only_the_indexes_something_uses
back "${schema}"

echo "--- F590: the index of a key that deletes is gone"
without "${schema}" '/^CREATE INDEX response_cache_result_idx /d'
red '-p kage-store --test migrations' what_points_at_a_row_that_is_deleted_is_found_by_an_index
back "${schema}"

store=crates/kage-store/src/store.rs
echo "--- F588: tables in the way are not looked at"
without "${store}" 's/^        } else if self.in_the_way.is_empty() {$/        } else if self.in_the_way.len() < 1000 {/'
red '-p kage-store --test migrations' tables_without_the_record_of_their_migration_are_refused_as_they_are
red '-p kage --bins' migrate::tests::tables_without_their_record_ask_for_an_empty_database
back "${store}"

api=crates/kage-api/src/admin.rs
swept=counts_and_events_are_swept_past_what_the_budget_asks_for
echo "--- F595: before the account was read"
without "${api}" 's/ && pool.account().is_none()) {$/ \&\& pool.account().is_some()) {/'
red '-p kage-api --test admin' "${swept}"
back "${api}"

echo "--- F595: the budget's term is not spared"
without "${api}" 's/^    Some(term.map_or(before, |term| before.min(term)))$/    Some(term.map_or(before, |_| before))/'
red '-p kage-api --test admin' "${swept}"
red '-p kage-api --lib' admin::tests::counts_and_events_stay_as_long_as_something_asks_for_them
back "${api}"

echo "--- F595: the way back from a browser upgrade is not spared"
without "${api}" 's/checked_sub(retention.max(upgrade_backup))/checked_sub(retention.min(upgrade_backup.max(retention)))/'
red '-p kage-api --lib' admin::tests::counts_and_events_stay_as_long_as_something_asks_for_them
back "${api}"
exit "${bad}"
