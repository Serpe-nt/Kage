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

# F613: the list is not asked for the name.
without crates/kage-core/src/ssrf.rs 's/if policy\.lists\(name\) \{/if policy.lists(name) && name.is_empty() {/'
red kage-core --lib -- ssrf::tests::a_listed_name_passes_the_check_of_the_name_and_nothing_near_it_does
red kage-core --lib -- config::loader_tests::the_guard_knows_the_operators_names_under_direct_only
red kage-browser --lib -- ssrf::tests::a_browser_may_reach_the_names_the_operator_listed_and_none_near_them
red kage-scheduler --test forwarder -- a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only
red kage-api --test crawl -- a_listed_name_of_the_operators_network_is_read_and_none_near_it
back

# The other side: a name under a listed one passes too.
without crates/kage-core/src/ssrf.rs 's/any\(\|listed\| listed == name\)/any(|listed| is_under(name, listed))/'
red kage-core --lib -- ssrf::tests::a_listed_name_passes_the_check_of_the_name_and_nothing_near_it_does
red kage-browser --lib -- ssrf::tests::a_browser_may_reach_the_names_the_operator_listed_and_none_near_them
red kage-scheduler --test forwarder -- a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only
red kage-api --test crawl -- a_listed_name_of_the_operators_network_is_read_and_none_near_it
back

# A list opens this machine's own names.
without crates/kage-core/src/ssrf.rs 's/if names_this_machine\(name\) \{/if names_this_machine(name) && !policy.lists(name) {/'
red kage-core --lib -- ssrf::tests::a_listed_name_passes_the_check_of_the_name_and_nothing_near_it_does
red kage-scheduler --test forwarder -- a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only
back

# The list counts under the pool.
without crates/kage-core/src/config/egress.rs 's/EgressMode::Proxies => &\[\],/EgressMode::Proxies => &self.direct.private_names,/'
red kage-core --lib -- config::loader_tests::the_guard_knows_the_operators_names_under_direct_only
red kage-scheduler --test forwarder -- the_settings_come_from_the_configuration
red kage-api --test crawl -- under_the_pool_a_listed_name_is_refused_like_any_other
back

# A proxy is asked for a listed name.
without crates/kage-scheduler/src/forwarder.rs 's/self\.check_target\(url, host, port, &THROUGH_PROXY\)/self.check_target(url, host, port, &self.own)/'
red kage-scheduler --test forwarder -- a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only
back

# A webhook's receiver is judged by the list.
without crates/kage-api/src/jobs/request.rs 's/&checks\.config\.security\.ssrf\(\)/&checks.config.ssrf()/'
red kage-api --test crawl -- a_listed_name_of_the_operators_network_is_read_and_none_near_it
back

# The executor's guard does not know the names.
without crates/kage-scheduler/src/executor.rs 's/security: config\.ssrf\(\)/security: config.security.ssrf()/'
red kage-api --test crawl -- a_listed_name_of_the_operators_network_is_read_and_none_near_it
back

# The configuration's check is silent.
without crates/kage/src/config_cmd.rs 's/if !never\.is_empty\(\) \{/if never.len() > 9 {/'
red kage --bin kage -- config_cmd::tests::a_listed_name_that_no_list_opens_is_warned_about
back

# F617: an empty pacing is taken and ignored.
without crates/kage-api/src/fetch/request.rs 's/\(None, None\) => Err\(invalid\(/(None, None) if asked.is_some() => Ok(None),\n        (None, None) => Err(invalid(/'
red kage-api --lib -- fetch::request::tests::pacing_is_a_profiles_name_or_a_profile_of_the_requests_own
back

printf '%s\n' "${verdicts[@]}"
exit "${failed}"
