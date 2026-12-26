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

# F567: everywhere the first line again.
without crates/kage-http/src/content_type.rs 's/lines\.len\(\) == 1 && !first\.contains\(.,.\)/!lines.is_empty()/'
red kage-api --test fetch -- a_page_of_two_content_types_is_read_by_the_last
back

# F567: each reader for itself goes by the first line again.
without crates/kage-api/src/jobs/worker/crawl.rs 's/kage_http::content_type::content_type_of\(&last\.headers\)/kage_http::content_type::content_type_of(\&last.headers[..=last.headers.iter().position(|one| one.name.eq_ignore_ascii_case("content-type"))?])/'
red kage-api --test crawl -- a_sitemap_of_two_content_types_is_read_by_the_last
back

without crates/kage-scheduler/src/archive.rs 's/    kage_http::content_type::content_type_of\(headers\)/    kage_http::content_type::content_type_of(\&headers[..headers.iter().position(|one| one.name.eq_ignore_ascii_case("content-type")).map_or(0, |at| at + 1)])/'
red kage-scheduler --lib -- archive::tests::the_media_type_is_the_responses_own
red kage-api --test fetch -- a_page_of_two_content_types_is_read_by_the_last
back

printf '%s\n' "${verdicts[@]}"
exit "${failed}"
