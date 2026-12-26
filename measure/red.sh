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

store=crates/kage-store/src/artifact_store.rs
echo "--- F571: a link is read as the directory it leads to"
without "${store}" 's/^    if !is_real_directory(directory)? {$/    if !directory.is_dir() {/'
red '-p kage-store --lib' artifact_store::tests::a_directory_that_is_a_link_by_now_is_not_read
back "${store}"

echo "--- F571: a file is removed by a path that was looked at once"
without "${store}" 's/^            if !is_real_directory(directory)? {$/            if !directory.is_dir() {/'
red '-p kage-store --lib' artifact_store::tests::a_directory_that_became_a_link_after_it_was_read_loses_nothing
back "${store}"
exit "${bad}"
