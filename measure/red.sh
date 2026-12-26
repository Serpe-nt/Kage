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

echo "--- F562: a response from the cache names the visit's body"
cache=crates/kage-scheduler/src/pipeline/cache.rs
without "${cache}" 's/^        \*body = serde_json::json!(own.get(&id)?);$/        let _ = own.get(\&id)?;/'
red '-p kage-scheduler --lib' pipeline::cache::tests::a_response_from_the_cache_names_a_body_of_the_request_that_asked
red '-p kage-api --test extract' an_answer_from_the_cache_names_what_scripts_were_answered_by_its_own
back "${cache}"

guard=crates/kage-browser/src/ssrf.rs
for line in 'result.download = None;' 'result.missing.clear();'; do
    echo "--- F571: without ${line}"
    without "${guard}" "/^    ${line}\$/d"
    red '-p kage-browser --lib' ssrf::tests::dropping_the_captures_keeps_the_record_and_none_of_the_content
    back "${guard}"
done

echo "--- F571: what the sidecars left is not swept"
store=crates/kage-store/src/artifact_store.rs
without "${store}" 's/^        let left = run_blocking(move || sweep_sidecar_area(&root, cutoff)).await?;$/        let left = SweepReport::default(); drop(root);/'
red '-p kage-store --test artifacts' what_a_sidecar_wrote_and_nobody_took_is_collected
back "${store}"
exit "${bad}"
