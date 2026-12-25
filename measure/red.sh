#!/usr/bin/env bash
# Shows that each test fails without the part of the change it is about: takes
# the part out, runs the test, wants it to fail for its own reason, puts the
# part back. `red.sh rust`, `red.sh node`, or `red.sh dry` (only edits).
set -uo pipefail

mode="$1"
bad=0
out="$(mktemp)"

# without <file> <sed script> : takes a part out; false when nothing changed.
without() {
    git checkout --quiet -- "$1"
    sed -i -E "$2" "$1"
    if git diff --quiet -- "$1"; then
        echo "::error::nothing changed in $1: $2"
        bad=1
        return 1
    fi
    git diff --unified=0 -- "$1" | grep -E '^[-+] '
}

# cargo_red <target args> <test> <file> <sed script>
# Over the workspace, as the suite was built: a package by itself has other
# features and would be built anew.
cargo_red() {
    local target="$1" name="$2" file="$3"
    echo "--- ${name}"
    without "${file}" "$4" || return 0
    if [[ "${mode}" == rust ]]; then
        # shellcheck disable=SC2086 # The target is several words.
        if ! cargo test --workspace --all-features --locked ${target} --no-run; then
            echo "::error::does not compile without: $4"
            bad=1
        elif cargo test --workspace --all-features --locked ${target} -- --exact "${name}" > "${out}" 2>&1; then
            cat "${out}"
            echo "::error::${name} passes without: $4"
            bad=1
        elif ! grep -q "^test ${name} \.\.\. FAILED" "${out}"; then
            cat "${out}"
            echo "::error::${name} did not fail by itself"
            bad=1
        else
            echo "red, as it should be: ${name}"
            grep -A6 "panicked at" "${out}" | cut -c1-400 | head -14
        fi
    fi
    git checkout --quiet -- "${file}"
}

# node_red <test file> <words of its name> <file> <sed script>
node_red() {
    local tests="$1" name="$2" file="$3"
    echo "--- ${name}"
    without "${file}" "$4" || return 0
    if [[ "${mode}" == node ]]; then
        if (cd sidecar && NO_COLOR=1 pnpm exec vitest run --project rest "${tests}" -t "${name}") > "${out}" 2>&1; then
            cat "${out}"
            echo "::error::${name} passes without: $4"
            bad=1
        elif ! grep -qE 'Tests .*[1-9][0-9]* failed' "${out}"; then
            cat "${out}"
            echo "::error::${name} did not fail by itself"
            bad=1
        else
            echo "red, as it should be: ${name}"
            grep -E 'AssertionError|Tests ' "${out}" | cut -c1-400 | head -8
        fi
    fi
    git checkout --quiet -- "${file}"
}

crawl=crates/kage-api/src/jobs/worker/crawl.rs
worker=crates/kage-api/src/jobs/worker.rs
led=crates/kage-scheduler/src/pipeline/led.rs
landing=crates/kage-scheduler/src/pipeline/landing.rs
executor=crates/kage-scheduler/src/executor.rs
consent=sidecar/packages/engine-core/src/consent.ts
session=sidecar/packages/engine-core/src/session.ts

if [[ "${mode}" != node ]]; then
    # F492: the old request is not ended; it is not waited for.
    cargo_red "--test crawl" a_sitemap_whose_fetch_was_cut_is_asked_for_again "${worker}" \
        's/let ended = self\.abandon_request\(request, spec, INTERRUPTED, Next::Ends\);/let ended = std::future::ready(Ok::<(), SchedulerError>(()));/'
    cargo_red "--test crawl" a_sitemap_is_not_asked_for_again_before_its_cut_request_ended "${worker}" \
        's/(self\.abandon_request\(request, spec, INTERRUPTED, )Next::Ends\);/\1Next::Asks);/'
    # F492: a scout is no reader where its file led.
    cargo_red "--test crawl" a_scouts_request_that_ends_later_makes_it_no_reader "${worker}" \
        's/scout: input\.get\("sitemap"\)\.and_then\(Value::as_bool\) == Some\(true\),/scout: false,/'
    cargo_red "--test led" a_sitemap_that_is_given_up_costs_no_scout_its_role "${led}" \
        's/if course\.order\.scout \{/if course.order.scout \&\& course.attempts.is_empty() {/'
    # F491: a file nobody asks for any more; a crawl that is cancelled.
    cargo_red "--test crawl" the_request_of_a_sitemap_that_waited_ends_with_it "${crawl}" \
        's/if let Some\(request\) = self\.kept\.put_off\.get\(file\)\.copied\(\) \{/if let Some(request) = self.kept.put_off.get(file).copied().filter(|_| false) {/'
    cargo_red "--test crawl" the_request_of_a_sitemap_that_waited_ends_with_it "${crawl}" \
        's/in self\.kept\.put_off\.clone\(\) \{/in self.kept.put_off.clone().into_iter().take(0) {/'
    # F490
    cargo_red "--test crawl" a_sitemaps_name_is_checked_like_a_pages "${crawl}" \
        's/if guard\(&url, ssrf, resolver\)\.await\.is_err\(\) \{/if guard(\&url, ssrf, resolver).await.is_err() \&\& url.path().is_empty() {/'
    # `deny` and sitemaps: /sitemap.xml, an index, a redirect.
    cargo_red "--test crawl" no_sitemap_that_deny_names_is_read "${crawl}" \
        's/if self\.denies\(&file\) \{/if self.denies(\&file) \&\& file.path().is_empty() {/'
    cargo_red "--test crawl" no_sitemap_that_deny_names_is_read "${crawl}" \
        's/\.filter\(\|url\| !self\.denies\(url\)\)/.filter(|url| !self.denies(url) || !url.path().is_empty())/'
    cargo_red "--test crawl" no_sitemap_that_deny_names_is_read "${crawl}" \
        's/order\.deny\.clone_from\(&self\.deny\);/order.deny = None;/'
    cargo_red "--test landing" kages_own_clients_stop_before_a_hop_that_deny_names "${landing}" \
        's/deny: course\.order\.deny\.clone\(\),/deny: course.order.deny.clone().filter(|_| !course.order.scout),/'
    cargo_red "--test landing" a_browsers_page_behind_a_disallowed_redirect_is_dropped "${landing}" \
        's/if course\.order\.flow\.is_some\(\) \{/if course.order.scout || course.order.flow.is_some() {/'
    # F313: what the browser is told of the sites.
    cargo_red "--test paths" a_human_visit_answers_a_consent_dialog_as_the_sites_policy_says "${executor}" \
        's/^( +)\.map\(\|\(domain, answer\)\| ConsentSite \{/\1.take(0)\n&/'
fi
if [[ "${mode}" != rust ]]; then
    node_red packages/engine-core/src/consent.test.ts 'answers as the site the tab came to says' "${consent}" \
        's/this\.ask = consentAskOf\(this\.options, host\);/this.ask = consentAskOf(this.options, this.page.host);/'
    node_red packages/engine-core/src/session.test.ts 'gives the dialogs of every site the tab goes through one time' "${session}" \
        's/answer\.until = first \+ CONSENT_ANSWER_ALLOWANCE_MS;/answer.until = Math.max(first, now) + CONSENT_ANSWER_ALLOWANCE_MS;/'
fi
rm -f "${out}"
exit "${bad}"
