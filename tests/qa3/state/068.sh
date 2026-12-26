#!/usr/bin/env bash
# try: a site answers 503 three times, then again, then well: the pause, its doubling, a batch and level 0 in it
# limit: 20m
#
# First world, the shipped scheduler: three pages of page-a.test end in 503, the
# site is left alone for 30 s, a level 0 request waits that out and gets one
# more 503 (60 s), a batch waits that out and ends; after the good pages three
# 503 are needed again and the pause is 30 s. No persona cools, no breaker.
# Second world: a pause of 9 min, longer than anything waits, and a synchronous
# fetch that waits 20 s: what the held level 0 fetch and a batch are told.
# The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

A=page-a.test
B=page-b.test
SUMMARY='"\(.outcome) reason=\(.reason) status=\(.status) retry_at=\(.retry_at) job=\(.job_id) attempts=\([.attempts[]? | "\(.render):\(.outcome):\(.status)"] | join(",")) persona=\(.persona.id?)"'
declare -A BACK # <path>: the clock when its answer was here

url() { echo "http://$1:8091$2"; }
# <host> <status>: what the site says to every page from now on.
says() { page "{\"host\":\"$1\",\"path\":\"*\",\"status\":$2,\"body\":\"<h1>Answer $2</h1><p>A page with some words to read, and a few more.</p>\"}" || exit 3; }
quiet() {
    local path
    for path in /robots.txt /favicon.ico; do
        page "{\"host\":\"$1\",\"path\":\"${path}\",\"status\":404,\"body\":\"none\"}" || exit 3
    done
}
# The pages a site was asked for, without what is not a page: "time path".
log_of() { pages_seen | jq --raw-output --arg h "$1" '.[] | select(.host == $h and .url != "/robots.txt" and .url != "/favicon.ico") | "\(.at) \(.url)"'; }
pages_of() { log_of "$1" | grep -c .; }
now() { date +%s.%N; }
# <a time>: its seconds since 1970; nothing for null.
epoch() { [ -n "$1" ] && [ "$1" != null ] && date --date="$1" +%s.%N; }
# <path regex>: when page-a.test was first asked for such a path.
at_of() {
    local at
    at="$(log_of "${A}" | awk -v p="^($1)\$" '$2 ~ p { print $1; exit }')"
    epoch "${at}"
}
gap() { awk -v a="$1" -v b="$2" 'BEGIN { if (a != "" && b != "") printf "%.1f", b - a }'; }
plus() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.3f", a + b }'; }
within() { awk -v x="$1" -v lo="$2" -v hi="$3" 'BEGIN { exit !(x != "" && x + 0 >= lo + 0 && x + 0 <= hi + 0) }'; }
yes_if() { if "$@"; then echo yes; else echo no; fi; }
# <path> <level>: one request without retries, so one answer of the site at most.
one() {
    fetch "$(url "${A}" "$1")" "$2" '"max_retries":0'
    BACK[$1]="$(now)"
    note "$1 at level $2: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
}
a_503() { check "$1: provider_error with the site's 503, one attempt" '.outcome == "provider_error" and .status == 503 and (.attempts | length) == 1'; }
# <words> <path before> <path after>: the second was asked as soon as the first was answered.
at_once() {
    local g
    g="$(gap "${BACK[$2]}" "$(at_of "$3")")"
    equal "$1: $3 was asked without a pause after $2 was answered (${g} s)" "$(yes_if within "${g}" -30 20)" yes
}
# <words> <path before> <path after> <seconds>: nothing for so long after the
# first was asked, and not much longer than that after it was answered.
paused_for() {
    local asked_gap back_gap
    asked_gap="$(gap "$(at_of "$2")" "$(at_of "$3")")"
    back_gap="$(gap "${BACK[$2]}" "$(at_of "$3")")"
    equal "$1: $3 is asked $4 s after $2, not before (${asked_gap} s after it was asked)" "$(yes_if within "${asked_gap}" "$(plus "$4" -0.5)" 100000)" yes
    equal "$1: and not much later (${back_gap} s after its answer)" "$(yes_if within "${back_gap}" 0 "$(plus "$4" 20)")" yes
}
# <when>: a server error cools no persona and is nothing to the breaker.
untouched() {
    note "$1, persona_domain_state (persona|cooldown_until|blocks|last_outcome):"$'\n'"$(sql "SELECT persona_id, cooldown_until, block_count_24h, last_outcome FROM persona_domain_state WHERE domain = '${A}'")"
    note "$1, domain_breakers: $(sql "SELECT state, block_count_1h, trips, paused_until FROM domain_breakers WHERE domain = '${A}'")"
    equal "5: $1: no persona cools on ${A} or has a block there" \
        "$(sql "SELECT count(*) FROM persona_domain_state WHERE domain = '${A}' AND (cooldown_until IS NOT NULL OR block_count_24h > 0)")" 0
    equal "5: $1: the breaker of ${A} is not open and counts nothing" \
        "$(sql "SELECT count(*) FROM domain_breakers WHERE domain = '${A}' AND (state <> 'closed' OR block_count_1h > 0 OR trips > 0 OR paused_until IS NOT NULL)")" 0
    equal "5: $1: no domain_paused was raised" "$(sql "SELECT count(*) FROM health_events WHERE kind = 'domain_paused'")" 0
}
# Level 0 has its own exit: a world where it reads nothing cannot be tried.
level0_reads() {
    one /zero 0
    if [ "$(value .outcome)" != ok ]; then
        not_met "level 0 reads ${A} while it is good: ${BODY:0:800}"
        finish
    fi
}
job_paused() {
    call GET "/v1/jobs/$1"
    [ "$(value .state)" = paused ]
}

echo "==> first world: the shipped scheduler (30 s, doubling)"
up || exit 3
quiet "${A}"
quiet "${B}"
says "${A}" 200
says "${B}" 200
# Level 0 first: its scout is chosen while no persona has read the site.
level0_reads

echo "==> three 503 in a row"
says "${A}" 503
for n in 1 2 3; do
    one "/e${n}" 2
    a_503 "1: /e${n}"
done
untouched "after three 503"
at_once "3, after one 503" /e1 /e2
at_once "3, after two 503" /e2 /e3

echo "==> a level 0 request in the pause"
one /held-0 0
paused_for "3, 7: level 0 in the pause of the third 503" /e3 /held-0 30
a_503 "1, 7: /held-0, which waited the pause out"

echo "==> the fourth 503 doubled it; the site is good again; a batch"
says "${A}" 200
job "{\"type\":\"batch\",\"urls\":[\"$(url "${A}" /b1)\",\"$(url "${A}" /b2)\",\"$(url "${A}" /b3)\"],\"defaults\":{\"level\":2}}"
must expect 201 "8: the batch is taken in the pause"
BATCH="${JOB}"
BEFORE="$(pages_of "${A}")"
fetch "$(url "${B}" /other)" 2
note "${B} in the pause of ${A}: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
check "9: another site is served" '.outcome == "ok"'
equal "9: it was not held by the pause of ${A} (took ${TOOK} s)" "$(yes_if within "${TOOK}" 0 25)" yes
equal "9: and ${A} had not been asked meanwhile" "$(pages_of "${A}")" "${BEFORE}"
states='' reasons='' end=$((SECONDS + 200))
while :; do
    call GET "/v1/jobs/${BATCH}"
    state="$(value .state)"
    states="${states}${state}"$'\n'
    reasons="${reasons}$(value '.paused.reason // empty')"$'\n'
    case "${state}" in succeeded | partial | failed | cancelled) break ;; esac
    [ "${SECONDS}" -lt "${end}" ] || break
    sleep 2
done
note "the batch was seen as (looks are two seconds apart):"$'\n'"$(uniq -c <<< "${states}")"
note "the batch: ${BODY}"
equal "8: the batch ends by itself, succeeded" "$(value .state)" succeeded
equal "8: it never said it was paused for another reason than server_errors" "$(grep -v -e '^$' -e '^server_errors$' <<< "${reasons}" | sort -u)" ""
call GET "/v1/jobs/${BATCH}/items?results=true"
note "its items: $(value '[.items[]? | "\(.url) \(.state) \(.outcome) error=\(.error) attempts=\(.result.attempts | length)"] | join("; ")')"
check "8: every item succeeded, outcome ok" '(.items | length) == 3 and all(.items[]; .state == "succeeded" and .outcome == "ok")'
# The first of the batch's pages the site was asked for.
first="$(log_of "${A}" | awk '$2 ~ /^\/b[123]$/ { print $2; exit }')"
paused_for "4: the pause after the fourth 503" /held-0 "${first:-/b1}" 60
untouched "after the batch"

echo "==> good pages ended the row: three again, 30 s again"
says "${A}" 503
for n in 1 2 3; do
    one "/g${n}" 2
    a_503 "10: /g${n}"
done
at_once "10, after the good pages one 503" /g1 /g2
at_once "10, after the good pages two 503" /g2 /g3
says "${A}" 200
one /g4 2
check "8, 10: the good page after the pause is read" '.outcome == "ok"'
paused_for "10: the third of them pauses for 30 s again" /g3 /g4 30
call GET "/v1/policies/domains/${A}"
check "5: the policy preview shows no breaker pause" '.paused_until == null'
untouched "at the end"

echo "==> one request with the default retries"
says "${A}" 503
SEEN="$(pages_of "${A}")"
fetch "$(url "${A}" /down)" 0
note "/down at level 0: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
check "2: one request with the default retries (2) asks three times at level 0, from one exit" \
    '.outcome == "provider_error" and .status == 503 and (.attempts | length) == 3 and ([.attempts[].exit] | unique | length) == 1'
equal "2: and the site was asked three times" "$(($(pages_of "${A}") - SEEN))" 3
note "${A} was asked:"$'\n'"$(log_of "${A}")"

echo "==> second world: a pause of 9 min, a synchronous fetch waits 20 s"
WORLD=held
up KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=9m KAGE__SCHEDULER__SYNC_WALL_TIME=20s || exit 3
quiet "${A}"
says "${A}" 200
level0_reads
says "${A}" 503
for n in 1 2 3; do
    one "/f${n}" 0
    a_503 "1: /f${n}"
done
third="$(at_of /f3)"
END="$(plus "${third}" 540)"
note "the pause of ${A} ends about $(date --utc --date="@${END}" +%FT%TZ)"
ends_then() { yes_if within "$(epoch "$1")" "$(plus "${END}" -3)" "$(plus "${END}" 20)"; }
SEEN="$(pages_of "${A}")"

fetch "$(url "${A}" /held-0)" 0
note "/held-0 at level 0: HTTP ${STATUS} in ${TOOK} s: ${BODY:0:1200}"
CARRIED="$(value '.job_id // empty')"
check "6: a fetch the pause holds past what it waits is answered provider_error, server_errors, with a retry_at (openapi FetchResult.reason; spec 8.3 'is refused')" \
    '.outcome == "provider_error" and .reason == "server_errors" and .retry_at != null'
if [ "${STATUS}" = 200 ] && [ "$(value '.retry_at // "null"')" != null ]; then
    equal "6: its retry_at is the pause's end (got $(value .retry_at))" "$(ends_then "$(value .retry_at)")" yes
fi
if [ -n "${CARRIED}" ]; then
    until_true 90 "the job that carries /held-0 is paused" job_paused "${CARRIED}"
    note "the carried fetch's job: ${BODY}"
    check "6, 7: the carried level 0 fetch waits as server_errors" '.state == "paused" and .paused.reason == "server_errors"'
    equal "6: until the pause's end (got $(value .paused.until))" "$(ends_then "$(value .paused.until)")" yes
fi

job "{\"type\":\"batch\",\"urls\":[\"$(url "${A}" /h1)\",\"$(url "${A}" /h2)\"],\"defaults\":{\"level\":2}}"
must expect 201 "8: a batch is taken in the long pause"
HELD_BATCH="${JOB}"
until_true 90 "the batch is paused" job_paused "${HELD_BATCH}"
note "the batch: ${BODY}"
check "8: the batch is paused as server_errors, no item failed" \
    '.state == "paused" and .paused.reason == "server_errors" and .items.failed == 0 and .items.pending == 2'
equal "8: until the pause's end (got $(value .paused.until))" "$(ends_then "$(value .paused.until)")" yes
sleep 5
note "${A} was asked:"$'\n'"$(log_of "${A}")"
equal "3, 7: nothing of level 0 or level 2 reached the site in the pause" "$(pages_of "${A}")" "${SEEN}"
untouched "in the long pause"

for id in "${CARRIED}" "${HELD_BATCH}"; do
    [ -z "${id}" ] || call POST "/v1/jobs/${id}/cancel"
done
finish
