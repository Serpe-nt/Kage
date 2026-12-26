#!/usr/bin/env bash
# try: five blocks pause a site; one of ten requests is the trial after the pause; a blocked trial doubles it
# limit: 15m
#
# page-a.test: five pages refused with 403 open the breaker (breaker_pause 45 s,
# no retries, so one fetch is one block). In the pause nothing reaches the site,
# at level 2 and at level 0. At its end ten pages are asked for at once: one is
# the trial, it is good, and the site is open.
# page-b.test: the trial is blocked, the pause doubles; a good trial after it,
# and the next pause is 45 s again.
# The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

PAUSE=45
SUMMARY='"\(.outcome) reason=\(.reason) status=\(.status) retry_at=\(.retry_at) attempts=\(.attempts | length) persona=\(.persona.id?)"'
LABEL=1 UNTIL=null

# A persona that was blocked is free again after a second, so that three are enough.
up KAGE__SCHEDULER__COOLDOWN_FLOOR=1s || exit 3

add_rules <<YAML
  page-a.test: { breaker_threshold: 5, breaker_pause: ${PAUSE}s, retries: 0, cooldowns: { forbidden: 1s, short: 1s }, min_dwell: 500ms }
  page-b.test: { breaker_threshold: 5, breaker_pause: ${PAUSE}s, retries: 0, cooldowns: { forbidden: 1s, short: 1s }, min_dwell: 500ms }
YAML
for host in page-a.test page-b.test; do
    call GET "/v1/policies/domains/${host}"
    must check "the rule of ${host} is in force and the site is not paused" \
        '.policy.breaker_threshold == 5 and .policy.retries == 0 and .paused_until == null'
    page "{\"host\":\"${host}\",\"path\":\"/robots.txt\",\"status\":404,\"body\":\"none\"}" || exit 3
    page "{\"host\":\"${host}\",\"path\":\"/favicon.ico\",\"status\":404,\"body\":\"none\"}" || exit 3
done

# <host> <status> <delay in ms>: what the site says to every page from now on.
says() { page "{\"host\":\"$1\",\"path\":\"*\",\"status\":$2,\"delay_ms\":$3,\"body\":\"<h1>Answer $2</h1><p>A page with some words to read, and a few more.</p>\"}" || exit 3; }
url() { echo "http://$1:8091/$2"; }
now() { date +%s.%N; }
# <a time of the API>: its seconds since 1970; nothing for null.
epoch() { [ -n "$1" ] && [ "$1" != null ] && date --date="$1" +%s.%N; }
plus() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.3f", a + b }'; }
within() { awk -v x="$1" -v lo="$2" -v hi="$3" 'BEGIN { exit !(x != "" && x + 0 >= lo + 0 && x + 0 <= hi + 0) }'; }
yes_if() { if "$@"; then echo yes; else echo no; fi; }
later_than() { within "$(now)" "$1" 99999999999; }
# What the policy preview says, which asks the site nothing and takes no trial.
# An answer that is no preview is not "not paused".
paused_until() {
    call GET "/v1/policies/domains/$1"
    if [ "${STATUS}" = 200 ]; then value '.paused_until // "null"'; else echo "no-preview-HTTP-${STATUS}"; fi
}
over() { [ "$(paused_until "$1")" = null ]; }
gauge() { call GET /metrics '' "$(admin)"; awk -v s="kage_breaker_open{domain=\"$1\"}" '$1 == s { print $2 + 0 }' <<< "${BODY}"; }
# state|blocks|trips
row() { sql "SELECT state, block_count_1h, trips FROM domain_breakers WHERE domain = '$1'"; }
hits() { pages_seen | jq --arg h "$1" '[.[] | select(.host == $h)] | length'; }
asked_of() { pages_seen | jq --raw-output --arg h "$1" '.[] | select(.host == $h) | "\(.at) \(.url)"'; }
raised() { sql "SELECT count(*) FROM health_events WHERE kind = 'domain_paused' AND details->'details'->>'domain' = '$1'"; }

# <host> <number>: one page at level 2 that the site refuses with 403: one block.
wall() {
    fetch "$(url "$1" "wall-$2")" 2
    note "$1 /wall-$2: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
    if [ "$(value .reason)" = domain_paused ]; then
        fail "${LABEL}: ${1} was paused before its fifth block, at /wall-$2" "$(row "$1") ${BODY}"
        finish
    fi
    if [ "${STATUS}" != 200 ] || [ "$(value '.outcome == "forbidden" and (.attempts | length) == 1')" != true ]; then
        not_met "a block of $1 at /wall-$2 (HTTP ${STATUS}: ${BODY:0:800})"
        finish
    fi
}
# <until> <before> <after> <seconds>: a pause of so long that began between the two.
lasts() { within "$(epoch "$1")" "$(plus "$2" $(($4 - 2)))" "$(plus "$3" $(($4 + 2)))"; }
# <host> <first number>: four blocks leave the site open, the fifth pauses it. Leaves UNTIL.
five() {
    local host="$1" first="$2" before after i
    for i in 0 1 2 3; do wall "${host}" $((first + i)); done
    equal "${LABEL}: four blocks leave ${host} open (paused_until)" "$(paused_until "${host}")" null
    note "${host} after four blocks (state|blocks|trips): $(row "${host}")"
    before="$(now)"
    wall "${host}" $((first + 4))
    after="$(now)"
    UNTIL="$(paused_until "${host}")"
    note "${host} after five: paused_until=${UNTIL}, row $(row "${host}"), now $(date --utc +%FT%T.%3NZ)"
    equal "${LABEL}: the fifth block pauses ${host} for breaker_pause, ${PAUSE} s (got until ${UNTIL})" \
        "$(yes_if lasts "${UNTIL}" "${before}" "${after}" "${PAUSE}")" yes
    if [ "${UNTIL}" = null ]; then note "the rest needs the pause: ending here"; finish; fi
}
# <host>: enough of the pause is left that what is asked now falls in it.
must_be_in_pause() {
    if ! within "$(epoch "${UNTIL}")" "$(plus "$(now)" 8)" 99999999999; then
        not_met "8 s of the pause of $1 were left (it ends ${UNTIL}, now $(date --utc +%FT%TZ))"
        finish
    fi
}
# <words>: the last answer is the refusal of a site paused until UNTIL.
refused() {
    local end
    end="$(epoch "${UNTIL}")"
    note "$1: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
    expect 200 "$1: HTTP 200"
    check "$1: provider_error, domain_paused, no attempt" \
        '.outcome == "provider_error" and .reason == "domain_paused" and (.attempts | length) == 0'
    equal "$1: retry_at is the pause's end ${UNTIL} (got $(value .retry_at))" \
        "$(yes_if within "$(epoch "$(value .retry_at)")" "$(plus "${end}" -1)" "$(plus "${end}" 1)")" yes
    equal "$1: answered at once, under 5 s (took ${TOOK} s)" "$(yes_if within "${TOOK}" 0 5)" yes
}

echo "==> page-a.test: five blocks, a pause, ten at once"
# Level 0 first: its scout is chosen while no persona has read the site.
says page-a.test 200 0
LEVEL0=no
fetch "$(url page-a.test before-0)" 0
note "level 0 before any block: HTTP ${STATUS}: $(value "${SUMMARY}")"
if [ "$(value .outcome)" = ok ]; then LEVEL0=yes; else skip "3 and the level 0 of 8: level 0 did not read the site before any block: ${BODY:0:600}"; fi

says page-a.test 403 0
LABEL=1
five page-a.test 1
equal "5: kage_breaker_open of page-a.test is 1 while the pause runs" "$(gauge page-a.test)" 1
sleep 2 # what the browser still asks of the last blocked page belongs to before the pause
SEEN="$(hits page-a.test)"

must_be_in_pause page-a.test
fetch "$(url page-a.test paused-2)" 2
refused "2: level 2 in the pause"
if [ "${LEVEL0}" = yes ]; then
    must_be_in_pause page-a.test
    fetch "$(url page-a.test paused-0)" 0
    refused "3: level 0 in the pause"
fi
equal "1: domain_paused is raised once for page-a.test" "$(raised page-a.test)" 1

says page-a.test 200 6000
must until_true $((PAUSE + 30)) "the pause of page-a.test is over" over page-a.test
note "page-a.test was asked:"$'\n'"$(asked_of page-a.test)"
equal "4: page-a.test was asked nothing from the fifth block to the pause's end" "$(hits page-a.test)" "${SEEN}"
equal "5: kage_breaker_open is 0 once the pause is over, before any trial" "$(gauge page-a.test)" 0
note "page-a.test before the trial (state|blocks|trips): $(row page-a.test)"

BEGUN="$(now)"
for n in $(seq 1 10); do
    (
        fetch "$(url page-a.test "trial-${n}")" 2
        echo "${STATUS} ${TOOK}" > "${OUT}/ten-${n}.head"
        printf '%s' "${BODY}" > "${OUT}/ten-${n}.json"
    ) &
done
wait
ENDED="$(now)"
served=0 turned=0 wrong_time=0
for n in $(seq 1 10); do
    read -r status took < "${OUT}/ten-${n}.head"
    body="$(cat "${OUT}/ten-${n}.json")"
    note "/trial-${n}: HTTP ${status} in ${took} s: $(value "${SUMMARY}" "${body}")"
    if [ "${status}" = 200 ] && [ "$(value '.outcome == "ok"' "${body}")" = true ]; then
        served=$((served + 1))
    elif [ "${status}" = 200 ] && [ "$(value '.outcome == "provider_error" and .reason == "domain_paused" and (.attempts | length) == 0' "${body}")" = true ]; then
        turned=$((turned + 1))
        if ! within "$(epoch "$(value .retry_at "${body}")")" "${BEGUN}" "$(plus "${ENDED}" 601)"; then wrong_time=$((wrong_time + 1)); fi
    else
        note "/trial-${n} is neither served nor turned away: ${body:0:800}"
    fi
done
note "page-a.test was asked:"$'\n'"$(asked_of page-a.test)"
equal "6: of ten asked at once one page reaches the site" \
    "$(pages_seen | jq '[.[] | select(.host == "page-a.test" and (.url | contains("/trial-")))] | length')" 1
equal "6: one of the ten is served, outcome ok" "${served}" 1
equal "7: the other nine are provider_error, domain_paused, without an attempt" "${turned}" 9
equal "7: of those turned away, none without a retry_at to come within 10 min" "${wrong_time}" 0

equal "8: after the good trial page-a.test is not paused" "$(paused_until page-a.test)" null
equal "8: its breaker is closed, trips 0 (state|trips)" "$(sql "SELECT state, trips FROM domain_breakers WHERE domain = 'page-a.test'")" "closed|0"
equal "8: kage_breaker_open of page-a.test is no longer 1" "$([ "$(gauge page-a.test)" = 1 ] && echo 1 || echo not-1)" not-1
says page-a.test 200 0
for n in 1 2 3; do
    fetch "$(url page-a.test "open-${n}")" 2
    check "8: the site is open, level 2 page ${n} of 3 is served" '.outcome == "ok"'
done
if [ "${LEVEL0}" = yes ]; then
    fetch "$(url page-a.test open-0)" 0
    check "8: the site is open at level 0" '.outcome == "ok"'
fi

echo "==> page-b.test: the trial is blocked, the pause doubles"
says page-b.test 403 0
LABEL="1 (second site)"
five page-b.test 1
must until_true $((PAUSE + 30)) "the first pause of page-b.test is over" over page-b.test

before="$(now)"
fetch "$(url page-b.test trial-blocked)" 2
after="$(now)"
note "the trial of page-b.test: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
must check "10: the trial goes out and is blocked" '.outcome == "forbidden" and (.attempts | length) == 1'
UNTIL="$(paused_until page-b.test)"
note "page-b.test after the blocked trial: paused_until=${UNTIL}, row $(row page-b.test), now $(date --utc +%FT%T.%3NZ)"
equal "10: the blocked trial pauses the site for twice as long, $((PAUSE * 2)) s (got until ${UNTIL})" \
    "$(yes_if lasts "${UNTIL}" "${before}" "${after}" $((PAUSE * 2)))" yes
equal "10: the breaker has opened twice (state|trips)" "$(sql "SELECT state, trips FROM domain_breakers WHERE domain = 'page-b.test'")" "open|2"
equal "10: kage_breaker_open of page-b.test is 1" "$(gauge page-b.test)" 1
if [ "${UNTIL}" = null ]; then finish; fi
sleep 2
SEEN="$(hits page-b.test)"
must until_true $((PAUSE + 20)) "one breaker_pause of the doubled pause has gone by" later_than "$(plus "${after}" $((PAUSE + 3)))"
must_be_in_pause page-b.test
fetch "$(url page-b.test paused-again)" 2
refused "11: in the second half of the doubled pause"
says page-b.test 200 0
must until_true $((PAUSE + 30)) "the doubled pause of page-b.test is over" over page-b.test
equal "11: page-b.test was asked nothing in the doubled pause" "$(hits page-b.test)" "${SEEN}"

fetch "$(url page-b.test trial-good)" 2
note "the second trial of page-b.test: HTTP ${STATUS}: $(value "${SUMMARY}")"
check "12: a good trial after the doubled pause is served" '.outcome == "ok"'
equal "12: it closes the breaker (state|trips)" "$(sql "SELECT state, trips FROM domain_breakers WHERE domain = 'page-b.test'")" "closed|0"

says page-b.test 403 0
LABEL="9 and 12, after a success"
five page-b.test 10

note "domain_paused events: page-a.test $(raised page-a.test), page-b.test $(raised page-b.test)"
note "breakers (domain|state|blocks|trips|paused_until):"$'\n'"$(sql 'SELECT domain, state, block_count_1h, trips, paused_until FROM domain_breakers ORDER BY domain')"
finish
