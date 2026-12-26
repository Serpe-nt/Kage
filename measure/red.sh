#!/usr/bin/env bash
# Takes one part of the change out at a time and runs its test, which has to
# compile and to fail. Never merged.
set -uo pipefail
failed=0

# without <file> <perl substitution>: one place of the file is changed.
without() {
    file="$1"
    echo "::group::without: $2"
    perl -0pi -e "\$n = ($2); END { exit(\$n == 1 ? 0 : 1) }" "${file}" && ! git diff --quiet -- "${file}" \
        || { echo "::error::not one place changed in ${file}: $2"; failed=1; }
    git diff -- "${file}"
}

# red <package> <test target arguments> -- <the test's whole name>
red() {
    local package="$1"; shift
    local target=()
    while [ "$1" != "--" ]; do target+=("$1"); shift; done
    local test="$2"
    if ! cargo test --quiet --all-features --locked --package "${package}" "${target[@]}" --no-run; then
        echo "::error::does not compile: ${test}"; failed=1; return
    fi
    cargo test --all-features --locked --package "${package}" "${target[@]}" -- --exact "${test}" > red.txt 2>&1
    grep -E "panicked at|^test |assertion|left:|right:" red.txt | head -n 12
    if grep -qE "^test ${test} \.\.\. FAILED|^    ${test}\$" red.txt; then
        verdicts+=("red: ${test}")
    else
        tail -n 30 red.txt
        echo "::error::not red: ${test}"; verdicts+=("NOT RED: ${test}"); failed=1
    fi
}

back() { git checkout --quiet -- crates; echo "::endgroup::"; }
verdicts=()

# F535.
without crates/kage-http/src/fetch.rs 's/if let Ok\(text\) = std::str::from_utf8\(bytes\) \{\s+return text\.trim\(\)\.to_owned\(\);\s+\}/if true { return String::from_utf8_lossy(bytes).trim().to_owned(); }/'
bytes=a_location_that_is_no_utf8_is_asked_for_by_its_bytes
red kage-http --test plain -- "${bytes}"
red kage-http --test fetch -- "${bytes}"
red kage-http --test subresources -- an_assets_location_that_is_no_utf8_is_asked_for_by_its_bytes
back

# F550: Firefox's own reader, then the year.
dates=cookies::tests::a_date_ends_a_cookie_where_the_personas_browser_reads_it
without crates/kage-http/src/cookies.rs 's/parsed\.expires = firefox_date::read\(value\);/parsed.expires = parse_http_date(value).or(firefox_date::read(value).filter(|_| false));/'
red kage-http --lib -- "${dates}"
back
without crates/kage-http/src/cookies.rs 's/if hour > 23 \|\|/if year < 1601 || hour > 23 ||/'
red kage-http --lib -- "${dates}"
red kage-http --lib -- cookies::tests::cookie_dates_are_read_leniently
back

# F552: a persona's attempt and a plain client's are two places.
pipeline=crates/kage-scheduler/src/pipeline.rs
took=a_failed_attempt_says_how_long_it_took
without "${pipeline}" 's/if timing\.total_ms == 0 \{/if timing.total_ms == u64::MAX {/'
red kage-scheduler --test pipeline -- "${took}"
back

printf '%s\n' "${verdicts[@]}"
exit "${failed}"
