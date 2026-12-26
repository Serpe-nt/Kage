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

# F567: of several lines the last.
without crates/kage-http/src/content_type.rs 's/lines\.len\(\) == 1 && !first\.contains\(.,.\)/!lines.is_empty()/'
red kage-http --lib -- content_type::tests::of_several_lines_the_last_media_type_counts
red kage-http --lib -- fetch::tests::a_page_is_read_by_its_last_content_type
red kage-scheduler --lib -- pipeline::read::tests::a_response_is_a_document_when_it_says_so_or_says_nothing
red kage-api --test fetch -- a_page_of_two_content_types_is_read_by_the_last
back

# F567: of several charsets the first, known or not.
without crates/kage-http/src/content_type.rs 's/if value\.is_some\(\) && name/if value.as_deref().is_some_and(|label| encoding_rs::Encoding::for_label(label.as_bytes()).is_some()) && name/'
red kage-http --lib -- content_type::tests::of_several_charsets_the_first_counts
red kage-http --lib -- charset::tests::the_charset_of_a_content_type_is_the_one_the_browsers_take
back

# F567: an XML declaration in HTML.
without crates/kage-http/src/charset.rs 's/xml_declaration_of_html\(body\)\.map\(/xml_declaration_of_html(body).filter(|_| false).map(/'
red kage-http --lib -- charset::tests::an_xml_declaration_counts_in_an_html_page_without_a_meta
back

# F567: a body that never ends.
without crates/kage-http/src/reuse.rs 's/deadline\.min\(Instant::now\(\) \+ patience\(connect_timeout\)\)/{ let _ = patience(connect_timeout); deadline }/'
red kage-http --test preflight -- an_answer_whose_body_never_ends_does_not_hold_up_the_next_request
red kage-http --test plain -- a_redirect_whose_body_never_ends_is_followed
back

printf '%s\n' "${verdicts[@]}"
exit "${failed}"
