#!/usr/bin/env bash
# Shows that each test fails without the part of the change it is about: takes
# the part out, runs the test, wants it to fail for its own reason, puts the
# part back. First each has to pass as it is. `red.sh rust`, or `red.sh dry` (only edits).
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

# green <target args> <test>... : each passes as the tree is.
green() {
    local target="$1" name
    shift
    [[ "${mode}" == rust ]] || return 0
    # shellcheck disable=SC2086 # The target is several words.
    cargo test --workspace --all-features --locked ${target} --no-fail-fast -- --exact "$@" > "${out}" 2>&1
    for name in "$@"; do
        if grep -q "^test ${name} \.\.\. ok" "${out}"; then
            echo "green: ${name}"
        else
            echo "::error::${name} does not pass"
            bad=1
            grep -A8 "'${name}'.* panicked at" "${out}" | cut -c1-1200
            grep -A12 '^error' "${out}" | head -60
        fi
    done
}

green "--test repositories" requests_attempts_and_results_round_trip
green "--test jobs" \
    a_worker_whose_lease_was_taken_over_ends_none_of_the_jobs_requests \
    what_follows_an_answer_waits_longer_for_a_lock_than_what_comes_before_it \
    a_worker_that_lost_its_job_begins_no_request_of_it
green "--test crawl" \
    a_worker_that_lost_the_crawl_asks_for_no_sitemap \
    a_sitemap_that_was_put_off_and_then_cut_by_a_kill_counts_twice \
    a_sitemap_that_was_put_off_and_never_asked_for_counts_once \
    the_request_of_a_sitemap_whose_server_was_killed_ends \
    a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request \
    a_sitemaps_request_that_could_not_be_ended_ends_at_the_next_claim \
    a_sitemap_whose_fetch_was_cut_is_asked_for_again \
    a_sitemap_is_not_asked_for_again_before_its_cut_request_ended \
    a_scouts_request_that_ends_later_makes_it_no_reader \
    the_request_of_a_sitemap_that_waited_ends_with_it \
    a_sitemap_that_waits_is_counted_once \
    a_sitemaps_name_is_checked_like_a_pages \
    no_sitemap_that_deny_names_is_read
green "--test jobs" a_sitemap_that_panics_does_not_stop_its_crawl
green "--test led" a_sitemap_that_is_given_up_costs_no_scout_its_role
green "--test landing" \
    kages_own_clients_stop_before_a_hop_that_deny_names \
    a_browsers_page_behind_a_disallowed_redirect_is_dropped
green "--test paths" a_human_visit_answers_a_consent_dialog_as_the_sites_policy_says

crawl=crates/kage-api/src/jobs/worker/crawl.rs
fetch=crates/kage-store/src/repo/fetch.rs

# F498: the end of a request is not written with its result.
cargo_red "--test repositories" requests_attempts_and_results_round_trip "${fetch}" \
    '/pub async fn insert\(&self, record: &FetchRecord\)/,/^    \}/{/sqlx::query!\(/,/\.await\?;/d}'
# F497: the store asks for no lease, the pipeline hands none on, the worker
# says none.
cargo_red "--test jobs" a_worker_whose_lease_was_taken_over_ends_none_of_the_jobs_requests "${fetch}" \
    '/pub async fn insert_under\($/,/^    \}/s/super::jobs::hold\(&mut transaction, lease\)\.await\?;/let _ = lease;/'
cargo_red "--test jobs" a_worker_that_lost_its_job_begins_no_request_of_it \
    crates/kage-scheduler/src/pipeline.rs \
    's/save_request\(&request, order\.lease\)/save_request(\&request, None)/'
cargo_red "--test crawl" a_worker_that_lost_the_crawl_asks_for_no_sitemap \
    crates/kage-api/src/jobs/worker.rs \
    's/order\.lease = Some\(self\.lease\(\)\);/order.lease = None;/'
# F499: a crawl that is ended as a whole leaves its sitemaps as they were.
cargo_red "--test crawl" a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request "${crawl}" \
    's/if leave_unread\(&mut kept\.progress\.sitemaps\)/if false \&\& leave_unread(\&mut kept.progress.sitemaps)/'
# F500: a file that was put off goes on with its request.
cargo_red "--test crawl" a_sitemap_that_was_put_off_and_then_cut_by_a_kill_counts_twice "${crawl}" \
    's/(let Some\(request\) = self\.kept\.put_off\.get\(file\)) \{/\1.filter(|_| false) {/'
# F500: the write that says it is asked for is refused, and it stays said.
cargo_red "--test crawl" a_sitemap_that_was_put_off_and_never_asked_for_counts_once "${crawl}" \
    's/self\.kept\.asking\.remove\(&file\);//'

# The server is killed: the request is not written down before the site is
# asked; it is, and the next start does not end it.
cargo_red "--test crawl" the_request_of_a_sitemap_whose_server_was_killed_ends "${crawl}" \
    's/self\.kept\.asking\.insert\(file\.clone\(\), new\);/let _ = new;/'
cargo_red "--test crawl" the_request_of_a_sitemap_whose_server_was_killed_ends "${crawl}" \
    's/runner\.end_sitemaps\(&self\.kept\.asking, INTERRUPTED\)\.await\?;//'
# The crawl is ended as a whole: a file that waits, one that was asked for.
cargo_red "--test crawl" a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request "${crawl}" \
    's/self\.end_sitemaps\(&kept\.put_off, reason\)\.await\?;//'
cargo_red "--test crawl" the_request_of_a_sitemap_whose_server_was_killed_ends "${crawl}" \
    's/self\.end_sitemaps\(&kept\.asking, reason\)\.await\?;//'
# The fetch fails inside Kage.
cargo_red "--test jobs" a_sitemap_that_panics_does_not_stop_its_crawl "${crawl}" \
    's/self\.close_sitemap\(runner, file, "failed", &error\)\.await\?;/let _ = error; self.note_sitemap(file, "failed", 0);/'
# The database is away as a request is to end.
cargo_red "--test crawl" a_sitemaps_request_that_could_not_be_ended_ends_at_the_next_claim "${crawl}" \
    's/self\.kept\.asking\.insert\(file\.to_owned\(\), request\);//'
# F491, whose loop has moved: a crawl that is cancelled.
cargo_red "--test crawl" the_request_of_a_sitemap_that_waited_ends_with_it "${crawl}" \
    's/runner\.end_sitemaps\(&self\.kept\.put_off, reason\)\.await\?;//'
rm -f "${out}"
exit "${bad}"
