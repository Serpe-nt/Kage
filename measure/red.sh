#!/usr/bin/env bash
# Shows that each test fails without its part of the change. Never merged.
set -uo pipefail
bad=0
out="$(mktemp)"

# red <file> <line to take out> <target> <test>...
red() {
    local file="$1" line="$2" target="$3" name
    shift 3
    echo "--- without: ${line}"
    grep -vF -- "${line}" "${file}" > "${out}.rs"
    if cmp -s "${file}" "${out}.rs"; then
        echo "::error::nothing to take out of ${file}"
        bad=1
        return
    fi
    cp "${out}.rs" "${file}"
    git diff --unified=0 -- "${file}" | grep -E '^[-+] '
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
    grep -A6 "panicked at" "${out}" | cut -c1-600 | head -40
    [[ "${bad}" == 0 ]] || tail -40 "${out}"
    git checkout --quiet -- "${file}"
    touch "${file}"
}

red crates/kage-api/src/fetch/request.rs '    check_header_names(request.headers.keys())?;' '-p kage-api --lib' \
    fetch::request::tests::a_header_name_is_taken_as_written_or_refused
red crates/kage-api/src/fetch/request.rs '    check_header_names(request.headers.keys())?;' '-p kage-api --test fetch --test jobs' \
    a_request_that_cannot_be_made_as_asked_is_refused_and_nothing_is_fetched \
    a_job_is_accepted_whole_or_not_at_all
red crates/kage-api/src/jobs/request.rs '        check_default_headers(defaults)?;' '-p kage-api --lib' \
    jobs::request::tests::every_item_of_a_batch_ends_with_a_level_and_a_job_keeps_no_credential
red crates/kage-api/src/jobs/request.rs '        check_default_headers(defaults)?;' '-p kage-api --test jobs' \
    a_job_is_accepted_whole_or_not_at_all
exit "${bad}"
