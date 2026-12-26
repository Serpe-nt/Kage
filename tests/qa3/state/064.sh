#!/usr/bin/env bash
# try: the trial of a paused site meets a dead sidecar or a dead proxy and never reaches the site: the next request is the trial
# limit: 15m
#
# One refused page pauses a site (threshold 1, breaker_pause 30 s). After the
# pause the trial fails before the site:
#   page-b.test  both sidecars are killed, no browser open (level 2)
#   page-e.test  both sidecars are killed, a browser open for each persona
#   page-a.test  the proxies refuse every connection, an https page, level 2
#   page-c.test  the same at level 1, with retries of its own
#   page-d.test  the same for a plain http page: the trial is NOT given back
# Each time the next request is asked at once, not breaker_trial_timeout later.
# The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

PAUSE=30
SUMMARY='"\(.outcome) reason=\(.reason) status=\(.status) retry_at=\(.retry_at) persona=\(.persona.id?) attempts=[\([.attempts[]? | "\(.render):\(.outcome):\(.reason):\(.persona)"] | join(", "))]"'
FAILED_AT=0 BEFORE='' EVENTS=0 AFTER=0

# A persona that was blocked is free again after a second.
up KAGE__SCHEDULER__COOLDOWN_FLOOR=1s || exit 3

rule() { echo "  $1: { breaker_threshold: 1, breaker_pause: ${PAUSE}s, retries: $2, cooldowns: { forbidden: 1s, short: 1s }, min_dwell: 500ms }"; }
add_rules <<YAML
$(rule page-a.test 0)
$(rule page-b.test 0)
$(rule page-c.test 2)
$(rule page-d.test 0)
$(rule page-e.test 0)
YAML
for letter in a b c d e; do
    call GET "/v1/policies/domains/page-${letter}.test"
    must check "the rule of page-${letter}.test is in force and it is not paused" \
        '.policy.breaker_threshold == 1 and .paused_until == null'
done

# <host> <status>: what the site says to every page from now on.
says() { page "{\"host\":\"$1\",\"path\":\"*\",\"status\":$2,\"body\":\"<h1>Answer $2</h1><p>A page with some words to read, and a few more.</p>\"}" || exit 3; }
now() { date +%s.%N; }
epoch() { [ -n "$1" ] && [ "$1" != null ] && date --date="$1" +%s.%N; }
plus() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.3f", a + b }'; }
within() { awk -v x="$1" -v lo="$2" -v hi="$3" 'BEGIN { exit !(x != "" && x + 0 >= lo + 0 && x + 0 <= hi + 0) }'; }
yes_if() { if "$@"; then echo yes; else echo no; fi; }
paused_until() {
    call GET "/v1/policies/domains/$1"
    if [ "${STATUS}" = 200 ]; then value '.paused_until // "null"'; else echo "no-preview-HTTP-${STATUS}"; fi
}
over() { [ "$(paused_until "$1")" = null ]; }
# state|trips|blocks|paused_until|no trial is held
row() { sql "SELECT state, trips, block_count_1h, paused_until, trial_started_at IS NULL FROM domain_breakers WHERE domain = '$1'"; }
raised() { sql "SELECT count(*) FROM health_events WHERE kind = 'domain_paused' AND details->'details'->>'domain' = '$1'"; }
# <host> <path>: how often the site was asked for it.
reached() { pages_seen | jq --arg h "$1" --arg p "$2" '[.[] | select(.host == $h and (.url | contains($p)))] | length'; }
said() { note "$1: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"; }

# The proxies are dead for Kage: every connection to them is refused.
proxies() { sudo nsenter --target "$(_pid kage)" --net iptables "$1" OUTPUT --protocol tcp --dport 3128 --jump REJECT --reject-with tcp-reset; }
proxies_die() { proxies --insert || { _bench "the proxies could not be cut off"; exit 3; }; }
proxies_live() { proxies --delete || { _bench "the proxies could not be reached again"; exit 3; }; }
sidecars_healthy() { healthy browser-chromium && healthy browser-firefox; }
sidecars_back() {
    svc start browser-chromium browser-firefox || { _bench "the sidecars did not start"; exit 3; }
    until_true 150 "both sidecars are healthy again" sidecars_healthy
    ready 120 3
}

# <host> <level>: one refused page, which pauses the site.
wall() {
    local until
    fetch "http://$1:8091/wall" "$2"
    said "$1 is refused"
    until="$(paused_until "$1")"
    if [ "${until}" = null ]; then
        not_met "a refused page pauses $1 (HTTP ${STATUS}: ${BODY:0:800})"
        finish
    fi
    note "$1 is paused until ${until}"
}
# <host>: waits for the end of its pause. Leaves BEFORE, its breaker then.
pause_over() {
    must until_true "${2:-$((PAUSE + 30))}" "the pause of $1 is over" over "$1"
    BEFORE="$(row "$1")"
    EVENTS="$(raised "$1")"
    note "$1 before the trial (state|trips|blocks|paused_until|no trial held): ${BEFORE}"
}
# <number> <host>: the trial that just failed is given back: the breaker is as it was.
given_back() {
    local _
    for _ in $(seq 1 10); do
        [ "$(row "$2")" = "${BEFORE}" ] && break
        sleep 1
    done
    equal "$1: the breaker of $2 is as before its trial, no trial held (state|trips|blocks|paused_until|no trial held)" \
        "$(row "$2")" "${BEFORE}"
    equal "$1: no domain_paused of $2 was raised for that trial" "$(raised "$2")" "${EVENTS}"
}
# Leaves AFTER, the seconds since the trial failed. Past 10 min the next request would say nothing.
gap() {
    AFTER="$(awk -v a="$(now)" -v b="${FAILED_AT}" 'BEGIN { printf "%.0f", a - b }')"
    if [ "${AFTER}" -ge 590 ]; then not_met "the next request came within breaker_trial_timeout (${AFTER} s)"; finish; fi
}
# <number> <host> <path> <level>: asked at once; the site is good: it is the trial and closes the breaker.
next_is_good_trial() {
    gap
    says "$2" 200
    fetch "http://$2:8091$3" "$4"
    said "$2$3, ${AFTER} s after the trial that failed"
    check "$1: the next request (${AFTER} s later) is served, not refused domain_paused" '.outcome == "ok"'
    equal "$1: it reached $2" "$(reached "$2" "$3")" 1
    equal "$1: and closed the breaker of $2 (state|trips)" "$(sql "SELECT state, trips FROM domain_breakers WHERE domain = '$2'")" "closed|0"
}

echo "==> five sites, one refused page each"
for letter in a b c d e; do says "page-${letter}.test" 403; done
wall page-b.test 2
wall page-e.test 2
wall page-a.test 2
wall page-c.test 1
wall page-d.test 1
note "breakers (domain|state|trips):"$'\n'"$(sql 'SELECT domain, state, trips FROM domain_breakers ORDER BY domain')"

# <number> <host>: both sidecars are dead: the trial fails and is given back.
sidecar_trial() {
    svc kill browser-chromium browser-firefox || { _bench "the sidecars were not killed"; exit 3; }
    fetch "http://$2:8091/trial-dead" 2
    FAILED_AT="$(now)"
    said "the trial of $2 with no sidecar"
    if [ "${STATUS}" = 200 ] && [ "$(value '.attempts | length')" = 0 ] && [ "$(value .reason)" != domain_paused ]; then
        not_met "$1: with no sidecar an attempt was made, so that the trial was taken (refused before one: ${BODY:0:600})"
    else
        check "$1: the trial with no sidecar ends provider_error, not domain_paused" \
            '.outcome == "provider_error" and .reason != "domain_paused" and (.attempts | length) == 1'
    fi
    equal "$1: $2 was not asked for it" "$(reached "$2" /trial-dead)" 0
    given_back "$1" "$2"
}

echo "==> page-b.test: the sidecars are dead, no browser is open"
pause_over page-b.test
sidecar_trial 4 page-b.test
sidecars_back
gap
begun="$(now)"
fetch http://page-b.test:8091/trial-blocked 2
ended="$(now)"
said "page-b.test, ${AFTER} s after the trial that failed"
check "5: the next request (${AFTER} s later) goes to the site, which refuses it" '.outcome == "forbidden" and (.attempts | length) == 1'
equal "5: it reached page-b.test" "$(reached page-b.test /trial-blocked)" 1
UNTIL="$(paused_until page-b.test)"
equal "5: it was the trial: the pause is doubled, $((PAUSE * 2)) s (got until ${UNTIL})" \
    "$(yes_if within "$(epoch "${UNTIL}")" "$(plus "${begun}" $((PAUSE * 2 - 2)))" "$(plus "${ended}" $((PAUSE * 2 + 2)))")" yes
equal "5: page-b.test has opened twice (state|trips)" "$(sql "SELECT state, trips FROM domain_breakers WHERE domain = 'page-b.test'")" "open|2"

echo "==> page-e.test: the sidecars die while each persona has a browser open"
HOLD=(page-f.test qa.kage.test other.qa.test)
for host in "${HOLD[@]}"; do
    page "{\"host\":\"${host}\",\"path\":\"/hold\",\"delay_ms\":8000,\"body\":\"<h1>Held</h1><p>A page with some words to read.</p>\"}" || exit 3
done
pause_over page-e.test
for host in "${HOLD[@]}"; do
    (
        fetch "http://${host}:8091/hold" 2
        echo "${host} $(value '"\(.outcome) \(.persona.id?)"')" > "${OUT}/hold-${host}"
    ) &
done
wait
note "browsers opened (host outcome persona):"$'\n'"$(cat "${OUT}"/hold-*)"
OPEN="$(cat "${OUT}"/hold-* | awk '$2 == "ok" { print $3 }' | sort -u | wc -l)"
if [ "${OPEN}" -ne 3 ]; then not_met "9: a browser open for each of the three personas (${OPEN})"; fi
sidecar_trial 9 page-e.test
sidecars_back
# At level 1: no browser is started for it, so none is left for what follows.
next_is_good_trial 9 page-e.test /after-dead 1

# Kage begins the proxy cases with no context of the killed browsers in mind.
svc restart kage || { _bench "kage did not restart"; exit 3; }
must ready 150 3

echo "==> page-a.test: the proxies are dead, an https page at level 2"
pause_over page-a.test
proxies_die
fetch https://page-a.test/trial-dead 2
FAILED_AT="$(now)"
proxies_live
said "the trial of page-a.test with dead proxies"
check "1: the trial ends provider_error, proxy_failed, after one attempt" \
    '.outcome == "provider_error" and .reason == "proxy_failed" and (.attempts | length) == 1'
equal "1: page-a.test was not asked for it" "$(reached page-a.test /trial-dead)" 0
given_back 2 page-a.test
next_is_good_trial 3 page-a.test /after-dead 2

echo "==> page-c.test: the proxies are dead, level 1, a request with two retries"
must ready 150 3
pause_over page-c.test 180
proxies_die
fetch https://page-c.test/trial-dead 1
FAILED_AT="$(now)"
proxies_live
said "the trial of page-c.test with dead proxies and two retries"
check "6: three attempts, each the trial anew, all proxy_failed; none is refused by the request's own trial" \
    '.outcome == "provider_error" and .reason == "proxy_failed" and (.attempts | length) == 3 and ([.attempts[].reason] | all(. == "proxy_failed"))'
given_back 6 page-c.test
next_is_good_trial 7 page-c.test /after-dead 1

echo "==> page-d.test: the proxies are dead, a plain http page (spec 10.1: nothing is given back)"
must ready 150 3
pause_over page-d.test
says page-d.test 200
proxies_die
fetch http://page-d.test:8091/trial-dead 1
proxies_live
said "the trial of page-d.test, plain http, with dead proxies"
check "8: the trial ends provider_error, proxy_failed" '.outcome == "provider_error" and .reason == "proxy_failed"'
note "page-d.test after it (state|trips|blocks|paused_until|no trial held): $(row page-d.test)"
asked_at="$(now)"
fetch http://page-d.test:8091/after-dead 1
said "page-d.test, asked at once"
check "8: the next request is refused domain_paused without an attempt: the trial is still held" \
    '.outcome == "provider_error" and .reason == "domain_paused" and (.attempts | length) == 0'
equal "8: with a retry_at to come within 10 min (got $(value .retry_at))" \
    "$(yes_if within "$(epoch "$(value .retry_at)")" "${asked_at}" "$(plus "$(now)" 601)")" yes

note "breakers at the end (domain|state|trips|blocks|paused_until|trial_started_at):"$'\n'"$(sql 'SELECT domain, state, trips, block_count_1h, paused_until, trial_started_at FROM domain_breakers ORDER BY domain')"
finish
