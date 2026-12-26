#!/usr/bin/env bash
# try: a batch cancelled in every phase, each time twice, by its owner and by an operator: queued, paused site, waiting for its persona, page under way at 0, 1 and 3, between items, last item, ended, and at drawn moments
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/064.md. The site's
# own log is the witness of what was asked. Every phase first shows that it was
# reached (the page was under way, the job was paused, ...), else it is NOT MET.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__JOBS__MAX_RUNNING=1 KAGE__JOBS__MAX_OPEN_PER_KEY=500 KAGE__SERVER__REQUESTS_PER_MINUTE=0 \
    KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=400s || exit 3

# --- a site of its own for "between two items", at a pace that stands still --
serve try-b.test "${HERE}/site.mjs" || exit 3
cat >> "$(policies)/pacing-profiles.yaml" <<'Y'

still:
  gap_ms: { dist: uniform, min: 40000, max: 40000 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 60
Y
add_rules <<'Y' > /dev/null
  try-b.test: { pacing: still, active_hours: ignore, min_dwell: 500ms }
Y
reload
call GET /v1/policies/domains/try-b.test
must check "setup: try-b.test reads at the pace that stands still" '[.. | strings] | any(. == "still")'

# --- the programmable pages ---------------------------------------------------
words='<p>The lamp064 stood on the kitchen table beside the letters until somebody came to read them in the morning.</p>'
route() { # <path> <delay ms> [more members]
    page "{\"path\":\"$1\",\"body\":\"<h1>Harbour</h1>${words}\",\"delay_ms\":$2${3:+,$3}}" || exit 3
}
route /quick064 0
route /slow064 9000
route /block064 20000
route /hold064 30000
route /ok064 0
route /r064 400
route /down064 0 '"status":500'
for one in c0 x0 c3 x3; do # first answer breaks off after 6 s, then the page is whole
    page "{\"path\":\"/drop-${one}\",\"times\":[{\"body\":\"<h1>Harbour</h1>${words}\",\"cut\":5,\"delay_ms\":6000},{\"body\":\"<h1>Harbour</h1>${words}\"}]}" || exit 3
done

u() { echo "http://page-$1.test:8091$2"; } # <site letter> <path?query>
# on <site letter> <path?query> [log]: how often the site was asked for it.
on() { jq --arg h "page-$1.test" --arg u "$2" '[.[] | select(.host == $h and .url == $u)] | length' <<< "${3-$(pages_seen)}"; }
asked_on() { [ "$(on "$1" "$2")" -ge 1 ]; }

# --- keys: the client owns the jobs; an operator has admin beside jobs ------
call POST /v1/admin/keys '{"name":"operator064","scopes":["admin","jobs"],"requests_per_minute":6000,"max_concurrent":8}' "$(admin)"
OPS="$(value '.token // empty')" OPS_ID="$(value '.key.id // empty')" BODY=''
[ -n "${OPS}" ] || { _bench "no operator key: HTTP ${STATUS}"; exit 3; }
OWNER_ID=''

# --- jobs and cancels -------------------------------------------------------
declare -A TAGJOB OWN_CANCELS OPS_CANCELS
TAGS=()
keep() { # <tag> <job id>
    TAGJOB[$1]="$2" OWN_CANCELS[$2]=0 OPS_CANCELS[$2]=0
    TAGS+=("$1")
}
# batch <tag> <urls, a JSON array> <defaults, a JSON object>: leaves JOB.
batch() {
    job "{\"type\":\"batch\",\"urls\":$2,\"defaults\":$3,\"webhook\":{\"url\":\"${HOOKS}/064/$1\",\"secret\":\"${HOOK_SECRET}\"}}"
    [ -n "${JOB}" ] || { fail "1 ($1): the batch was taken" "HTTP ${STATUS} ${BODY}"; return 1; }
    keep "$1" "${JOB}"
    [ -n "${OWNER_ID}" ] || OWNER_ID="$(sql "SELECT api_key_id FROM jobs WHERE id = '${JOB}'")"
}
arr() { jq --null-input --compact-output '$ARGS.positional' --args "$@"; }
cancel_by() { # <owner|ops> <job id>
    local token
    if [ "$1" = owner ]; then token="$(client)"; else token="${OPS}"; fi
    call POST "/v1/jobs/$2/cancel" '' "${token}"
    if [ "${STATUS}" = 200 ]; then
        if [ "$1" = owner ]; then OWN_CANCELS[$2]=$((OWN_CANCELS[$2] + 1)); else OPS_CANCELS[$2]=$((OPS_CANCELS[$2] + 1)); fi
    fi
}
# cancel_both <label> <job id>: one cancel by each, in a drawn order; leaves
# FIRST and SECOND, their answers.
cancel_both() {
    local a=owner b=ops
    if [ $((RANDOM % 2)) = 1 ]; then a=ops b=owner; fi
    cancel_by "${a}" "$2"
    expect 200 "$([ "${a}" = ops ] && echo 2 || echo 1) ($1): the first cancel, by the ${a}, is 200"
    FIRST="${BODY}"
    check "1 ($1): and says the cancel was asked for" '.cancel_requested == true'
    cancel_by "${b}" "$2"
    expect 200 "3 ($1): the second cancel, by the ${b}, is 200"
    SECOND="${BODY}"
    check "3 ($1): and says the same" '.cancel_requested == true'
    note "$1: first (${a}) $(jq -c '[.state, .items]' <<< "${FIRST}"), second (${b}) $(jq -c '[.state, .items]' <<< "${SECOND}")"
}
within() { # <seconds> <command ...>
    local end=$((SECONDS + $1))
    shift
    while ! "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 0.5
    done
}
job_is() { call GET "/v1/jobs/$1"; [ "$(value .state)" = "$2" ]; }
job_over() { call GET "/v1/jobs/$1"; case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac; return 1; }
under() { # <job id> <jq of the job>
    call GET "/v1/jobs/$1"
    [ "$(value "$2")" = true ]
}
# over <number> <label> <job id> <seconds>: the job ends within them.
over() {
    local begun="${SECONDS}"
    if within "$4" job_over "$3"; then
        pass "$1 ($2): the job ended within $4 s (after about $((SECONDS - begun)) s)"
    else
        fail "$1 ($2): the job ended within $4 s" "${BODY}"
        note "items: $(call GET "/v1/jobs/$3/items?results=false"; head -c 1500 <<< "${BODY}")"
        within 120 job_over "$3"
    fi
}
# items_of <label> <job id>: what holds of every item of an ended job.
items_of() {
    local job items rid state url
    call GET "/v1/jobs/$2"
    job="${BODY}"
    call GET "/v1/jobs/$2/items?limit=50"
    items="${BODY}"
    check "13 ($1): no item is left open" '(.items | length) > 0 and (.items | all(.state != "queued" and .state != "running"))' "${items}"
    check "13 ($1): every cancelled item says cancelled" '[.items[] | select(.state == "cancelled")] | all(.error == "cancelled")' "${items}"
    check "14 ($1): total = succeeded + failed + cancelled + pending, none pending" \
        '.items | .total == .succeeded + .failed + .cancelled + .pending and .pending == 0' "${job}"
    equal "14 ($1): the counters are those of the items" \
        "$(jq -c '.items | [.total, .succeeded, .failed, .cancelled]' <<< "${job}")" \
        "$(jq -c '.items | [length, ([.[] | select(.state == "succeeded")] | length), ([.[] | select(.state == "failed")] | length), ([.[] | select(.state == "cancelled")] | length)]' <<< "${items}")"
    while read -r rid state url; do
        [ -n "${rid}" ] || continue
        call GET "/v1/results/${rid}"
        case "${state}" in
        cancelled)
            expect 200 "13 ($1): the result of a cancelled item is there"
            check "13 ($1): and says provider_error, cancelled" '.state == "finished" and .outcome == "provider_error" and .reason == "cancelled"'
            ;;
        succeeded)
            expect 200 "8 ($1): the result of a page that was read is there"
            check "8 ($1): ok, with its document" '.state == "finished" and .outcome == "ok" and (((.raw_body // "") + (.dom_html // "")) | test("lamp064|harbour"))'
            ;;
        *)
            expect 200 "13 ($1): the result of a ${state} item is there"
            check "13 ($1): and has ended" '.state == "finished"'
            note "$1: ${state} item ${url}: $(jq -c '[.outcome, .reason, (.attempts | length)]' <<< "${BODY}")"
            ;;
        esac
    done <<< "$(jq -r '.items[] | select(.request_id != null) | "\(.request_id) \(.state) \(.url)"' <<< "${items}")"
}
# ended <label> <job id> <state> <succeeded> <cancelled>
ended() {
    call GET "/v1/jobs/$2"
    check "14 ($1): it ended $3 with $4 succeeded, $5 cancelled, none failed or pending" \
        ".state == \"$3\" and .items == {total: $(($4 + $5)), succeeded: $4, failed: 0, cancelled: $5, pending: 0}"
    items_of "$1" "$2"
}
state_and_end() { call GET "/v1/jobs/$1"; jq -c '[.state, .finished_at, .items, .cancel_requested]' <<< "${BODY}"; }

# --- the witness can say 0 and 1 ---------------------------------------------
fetch "$(u a '/ok064?n=witness')" 0
equal "setup: the witness reads 1 for a page asked once" "$(on a '/ok064?n=witness')" 1
equal "setup: and 0 for one nobody asked for" "$(on a '/ok064?n=nobody')" 0

# ==========================================================================
echo "==> a paused site: two batches wait for it"
for i in 1 2 3; do
    fetch "$(u c "/down064?n=${i}")" 0 '"max_retries":0'
done
note "the third 500 of page-c: HTTP ${STATUS} $(value .outcome) $(value .reason)"
batch paused "$(arr "$(u c '/ok064?n=p1')" "$(u c '/ok064?n=p2')")" '{"level":0}'
PAUSED="${JOB}"
batch paused3 "$(arr "$(u c '/ok064?n=p3')" "$(u c '/ok064?n=p4')")" '{"level":3}'
PAUSED3="${JOB}"
UNTIL=0
if within 30 job_is "${PAUSED}" paused && { note "paused: $(jq -c .paused <<< "${BODY}")"; UNTIL="$(date -d "$(value .paused.until)" +%s)"; within 30 job_is "${PAUSED3}" paused; }; then
    check "7: the job is paused for the site's server errors" '.paused.reason == "server_errors"'
    cancel_both "paused site" "${PAUSED}"
    over 7 "paused site" "${PAUSED}" 10
    ended "paused site" "${PAUSED}" cancelled 0 2
    echo "==> the second paused one, while another job holds the one running slot"
    batch blocker1 "$(arr "$(u a '/block064?n=1')")" '{"level":0}'
    BLOCKER="${JOB}"
    until_true 30 "the blocker's page is under way" asked_on a '/block064?n=1'
    cancel_both "paused site, slot taken" "${PAUSED3}"
    over 7 "paused site, slot taken" "${PAUSED3}" 10
    under "${BLOCKER}" '.state == "running"' && pass "7: while the other job still ran" || not_met "7: the blocker had ended before the paused job did"
    ended "paused site, slot taken" "${PAUSED3}" cancelled 0 2
    over 1 blocker "${BLOCKER}" 60
else
    not_met "7: a job was not paused for the site: ${BODY}"
fi

# ==========================================================================
echo "==> accepted and queued behind jobs.max_running"
batch blocker2 "$(arr "$(u a '/block064?n=2')")" '{"level":0}'
BLOCKER="${JOB}"
until_true 30 "the blocker's page is under way" asked_on a '/block064?n=2'
batch queued "$(arr "$(u b '/ok064?n=q1')" "$(u b '/ok064?n=q2')" "$(u b '/ok064?n=q3')")" '{"level":0}'
QUEUED="${JOB}"
sleep 2
call GET "/v1/jobs/${QUEUED}"
if [ "$(value .state)" = queued ]; then
    pass "5: the job is queued"
    call POST "/v1/jobs/${QUEUED}/cancel" '' "$(admin)"
    expect 403 "2: a key with admin and without jobs may not cancel"
    call GET "/v1/jobs/${QUEUED}"
    check "2: and nothing was changed by it" '.state == "queued" and .cancel_requested == false'
    cancel_both queued "${QUEUED}"
    over 5 queued "${QUEUED}" 10
    under "${BLOCKER}" '.state == "running"' && pass "5: while the job ahead of it still ran" || not_met "5: the blocker had ended before the queued job did"
    ended queued "${QUEUED}" cancelled 0 3
else
    not_met "5: the job was not queued: ${BODY}"
fi
over 1 blocker "${BLOCKER}" 60

# ==========================================================================
echo "==> waiting for its persona"
LONE="$(cli persona list --json | jq -r '[.personas[] | select(.ready) | .engine] | group_by(.) | map(select(length == 1)) | .[0][0] // empty')"
note "personas by engine: $(cli persona list --json | jq -c '[.personas[] | select(.ready) | .engine] | group_by(.) | map({(.[0]): length}) | add'); the one alone: ${LONE:-none}"
if [ -n "${LONE}" ]; then
    rm -f "${OUT}/holder"
    (
        fetch "$(u a '/hold064')" 3 "\"persona\":{\"engines\":[\"${LONE}\"]},\"max_retries\":0"
        echo "${STATUS} $(value .outcome) $(value .reason)" > "${OUT}/holder"
    ) &
    HOLDER=$!
    until_true 60 "the holder's page is under way" asked_on a /hold064
    batch waiting "$(arr "$(u b '/ok064?n=w1')" "$(u b '/ok064?n=w2')")" "{\"level\":3,\"persona\":{\"engines\":[\"${LONE}\"]}}"
    WAITING="${JOB}"
    sleep 7
    call GET "/v1/jobs/${WAITING}"
    note "after 7 s: $(jq -c '[.state, .items]' <<< "${BODY}"), items $(call GET "/v1/jobs/${WAITING}/items?results=false"; jq -c '[.items[] | [.state, .request_id != null]]' <<< "${BODY}")"
    if [ ! -f "${OUT}/holder" ] && [ "$(on b '/ok064?n=w1')" = 0 ] && under "${WAITING}" '.state == "running" or .state == "paused"'; then
        pass "6: the item waits while the only ${LONE} persona reads another page"
        cancel_both "waiting for a persona" "${WAITING}"
        over 6 "waiting for a persona" "${WAITING}" 10
        [ ! -f "${OUT}/holder" ] && pass "6: while the persona was still busy" || not_met "6: the holder's page had ended before the job did"
        ended "waiting for a persona" "${WAITING}" cancelled 0 2
    else
        not_met "6: the item did not wait for the persona (holder: $(cat "${OUT}/holder" 2> /dev/null), w1 asked $(on b '/ok064?n=w1'))"
        within 60 job_over "${WAITING}"
    fi
    wait "${HOLDER}"
    equal "8 (holder): the other fetch was not disturbed" "$(cat "${OUT}/holder" 2> /dev/null | cut -d ' ' -f 1,2)" "200 ok"
    fetch "$(u b '/ok064?n=after-wait')" 3 "\"persona\":{\"engines\":[\"${LONE}\"]},\"max_retries\":0"
    check "16: the persona serves the next fetch" '.outcome == "ok"'
    note "after ${TOOK} s: $(value .outcome) $(value .reason)"
    sleep 8
    equal "6: the cancelled pages were never asked for, the persona free again" "$(on b '/ok064?n=w1') $(on b '/ok064?n=w2')" "0 0"
else
    not_met "6: no engine has one persona alone"
fi

# ==========================================================================
# under_way <level> [more of the defaults]: two sites, two pages each; the
# cancel comes while the first pages are being read.
under_way() {
    local l="$1" id log n asked_count got d1 d2 e1 e2 began first_at end_at
    d1="/slow064?l=${l}&n=d1" d2="/slow064?l=${l}&n=d2" e1="/slow064?l=${l}&n=e1" e2="/slow064?l=${l}&n=e2"
    echo "==> a page under way at level ${l}"
    batch "way${l}" "$(arr "$(u d "${d1}")" "$(u d "${d2}")" "$(u e "${e1}")" "$(u e "${e2}")")" "{\"level\":${l}${2:+,$2}}" || return
    id="${JOB}"
    any() { asked_on d "${d1}" || asked_on e "${e1}"; }
    both() { asked_on d "${d1}" && asked_on e "${e1}"; }
    until_true 90 "a first page is under way at level ${l}" any
    [ "${HELD}" = true ] || { within 120 job_over "${id}"; return; }
    within 4 both
    cancel_both "level ${l}" "${id}"
    if [ "$(jq '.items.succeeded + .items.failed == 0' <<< "${FIRST}")" != true ]; then
        not_met "8 (level ${l}): no page was under way at the cancel"
    else
        check "1 (level ${l}): the job is not over while its page is" '.state == "running"' "${SECOND}"
    fi
    over 9 "level ${l}" "${id}" 120
    end_at="$(value .finished_at)"
    log="$(pages_seen)"
    asked_count=$(($(on d "${d1}" "${log}") + $(on e "${e1}" "${log}")))
    equal "9 (level ${l}): the second page of neither site was asked for" "$(on d "${d2}" "${log}") $(on e "${e2}" "${log}")" "0 0"
    equal "9 (level ${l}): neither first page was asked for twice" "$([ "$(on d "${d1}" "${log}")" -le 1 ] && [ "$(on e "${e1}" "${log}")" -le 1 ] && echo yes)" yes
    ended "level ${l}" "${id}" cancelled "${asked_count}" $((4 - asked_count))
    call GET "/v1/jobs/${id}/items?limit=50"
    got="$(jq -c '[.items[] | select(.state == "succeeded") | .url] | sort' <<< "${BODY}")"
    equal "8 (level ${l}): exactly the pages that were asked for are the ones kept" "${got}" \
        "$(jq -c --arg d "${d1}" --arg e "${e1}" '[.[] | select(.url == $d or .url == $e) | "http://\(.host):8091\(.url)"] | sort' <<< "${log}")"
    first_at="$(jq -r --arg d "${d1}" --arg e "${e1}" '[.[] | select(.url == $d or .url == $e) | .at] | min // empty' <<< "${log}")"
    if [ -n "${first_at}" ] && [ -n "${end_at}" ]; then
        began=$(($(date -d "${end_at}" +%s%3N) - $(date -d "${first_at}" +%s%3N)))
        equal "8 (level ${l}): the job ended after its page's 9 s, not by cutting it (${began} ms)" "$([ "${began}" -ge 8900 ] && echo yes || echo no)" yes
    fi
    fetch "$(u d "/quick064?l=after-${l}")" "${l}" "\"max_retries\":0${2:+,$2}"
    check "16 (level ${l}): the next fetch there is served" '.outcome == "ok"'
}
under_way 0
under_way 1 '"persona":{"engines":["firefox"]}'
under_way 3

# ==========================================================================
# between <level> <first page's number>: the cancel comes between two items.
B_PAGES=()
CANCELLED_AT=0
between() {
    local l="$1" n="$2" id
    echo "==> between two items at level ${l}"
    batch "between${l}" "$(arr "http://try-b.test/page/${n}" "http://try-b.test/page/$((n + 1))" "http://try-b.test/page/$((n + 2))")" "{\"level\":${l}}" || return
    id="${JOB}"
    if ! within 150 under "${id}" '.items.succeeded >= 1'; then
        not_met "10 (level ${l}): the first page did not end: ${BODY}"
        cancel_by owner "${id}"
        within 60 job_over "${id}"
        return
    fi
    sleep 3
    if [ "$(served try-b.test | grep --count " /page/$((n + 1))\$")" != 0 ]; then
        if [ "${l}" = 0 ]; then
            skip "10 (level 0): the next page followed at once, there is no pause between items to cancel in"
        else
            not_met "10 (level ${l}): the second page was asked before the cancel"
        fi
        within 150 job_over "${id}"
        return
    fi
    note "between: $(call GET "/v1/jobs/${id}"; jq -c '[.state, .paused, .items]' <<< "${BODY}")"
    cancel_both "between items, level ${l}" "${id}"
    CANCELLED_AT="${SECONDS}"
    B_PAGES+=("$((n + 1))" "$((n + 2))")
    over 10 "between items, level ${l}" "${id}" 10
    ended "between items, level ${l}" "${id}" cancelled 1 2
}
between 3 31
between 0 1

# ==========================================================================
# last <level>: the cancel comes while the last item is read.
last() {
    local l="$1" id a b
    a="/quick064?l=last${l}&n=1" b="/slow064?l=last${l}&n=2"
    echo "==> the last item under way at level ${l}"
    batch "last${l}" "$(arr "$(u d "${a}")" "$(u d "${b}")")" "{\"level\":${l}}" || return
    id="${JOB}"
    until_true 90 "the last page is under way at level ${l}" asked_on d "${b}"
    [ "${HELD}" = true ] || { within 120 job_over "${id}"; return; }
    cancel_both "last item, level ${l}" "${id}"
    check "11 (level ${l}): the cancel found the last page under way" '.items.succeeded == 1 and .items.pending == 1' "${FIRST}"
    over 11 "last item, level ${l}" "${id}" 120
    ended "last item, level ${l}" "${id}" succeeded 2 0
    equal "9 (level ${l}): each page once" "$(on d "${a}") $(on d "${b}")" "1 1"
}
last 0
last 3

# ==========================================================================
echo "==> just ended"
batch done "$(arr "$(u a '/ok064?n=done')")" '{"level":0}'
DONE="${JOB}"
over 12 "a job left alone" "${DONE}" 60
before="$(state_and_end "${DONE}")"
cancel_by owner "${DONE}"
expect 200 "12: the owner's cancel of an ended job is 200"
check "12: answered as it ended" '.state == "succeeded" and .cancel_requested == false'
cancel_by ops "${DONE}"
expect 200 "12: the operator's cancel of it too"
equal "12: state, end and counters are as they were" "$(state_and_end "${DONE}")" "${before}"
if [ -n "${TAGJOB[queued]:-}" ] && job_is "${TAGJOB[queued]}" cancelled; then
    before="$(state_and_end "${TAGJOB[queued]}")"
    cancel_both "a job cancelled long ago" "${TAGJOB[queued]}"
    equal "3: a later cancel of a cancelled job changes nothing" "$(state_and_end "${TAGJOB[queued]}")" "${before}"
fi

# ==========================================================================
# A page under way whose attempt fails after the cancel: the retry waits, so it
# is not sent (17). Each level first shows, left alone, that there is a retry.
dropped() { # <level>
    local l="$1" id retried
    echo "==> the page under way breaks off after the cancel, level ${l}"
    batch "control${l}" "$(arr "$(u f "/drop-c${l}")")" "{\"level\":${l}}" || return
    over 17 "left alone, level ${l}" "${JOB}" 120
    retried="$(on f "/drop-c${l}")"
    note "left alone at level ${l}: asked ${retried} times, $(jq -c .items <<< "${BODY}")"
    if [ "${retried}" -lt 2 ]; then
        skip "17 (level ${l}): a page that breaks off is not tried again here"
        return
    fi
    batch "drop${l}" "$(arr "$(u f "/drop-x${l}")" "$(u f "/ok064?n=after-drop${l}")")" "{\"level\":${l}}" || return
    id="${JOB}"
    until_true 90 "the page that will break off is under way at level ${l}" asked_on f "/drop-x${l}"
    [ "${HELD}" = true ] || { within 120 job_over "${id}"; return; }
    cancel_both "breaks off, level ${l}" "${id}"
    over 17 "breaks off, level ${l}" "${id}" 90
    note "ended: $(jq -c '[.state, .items]' <<< "${BODY}")"
    check "17 (level ${l}): the job is cancelled" '.state == "cancelled"'
    items_of "breaks off, level ${l}" "${id}"
    sleep 8
    equal "17 (level ${l}): the page was not asked for again, nor the next one" "$(on f "/drop-x${l}") $(on f "/ok064?n=after-drop${l}")" "1 0"
}
dropped 0
dropped 3

# ==========================================================================
echo "==> at drawn moments: two cancels at once"
# wrong_round <job state> <items> <log>: what contradicts "a page asked for is
# finished and kept, one never asked for is cancelled".
wrong_round() { # the log goes on stdin: it is too long for an argument
    jq -r --arg state "$1" --argjson items "$2" '
        . as $log | def asked($u): [$log[] | select("http://\(.host):8091\(.url)" == $u)] | length;
        ($items.items[] | asked(.url) as $n
           | select((.state == "succeeded" and $n == 1 | not) and (.state == "cancelled" and $n == 0 | not))
           | "\(.url): \(.state) \(.error), asked \($n) times"),
        ((if ([$items.items[] | select(.state == "cancelled")] | length) > 0 then "cancelled" else "succeeded" end) as $want
           | select($state != $want) | "the job is \($state), its items say \($want)")' <<< "$3"
}
equal "setup: the round's check sees a cancelled item that was asked for" \
    "$([ -n "$(wrong_round cancelled '{"items":[{"url":"http://x.test:8091/a","state":"cancelled","error":"cancelled"}]}' '[{"host":"x.test","url":"/a"}]')" ] && echo yes)" yes
ROUNDS=()
declare -A RSTATE RITEMS
for i in $(seq 1 20); do
    a="$(u e "/r064?i=${i}&p=a")"
    if [ $((i % 2)) = 0 ]; then b="$(u e "/r064?i=${i}&p=b")"; else b="$(u f "/r064?i=${i}&p=b")"; fi
    token="$(client)"
    batch "race${i}" "$(arr "${a}" "${b}")" '{"level":0}' || continue
    id="${JOB}"
    off=$((RANDOM % 1500))
    sleep "$((off / 1000)).$(printf '%03d' $((off % 1000)))"
    curl --silent --output /dev/null --write-out '%{http_code}' --max-time 60 --request POST --header "Authorization: Bearer ${token}" "$(base)/v1/jobs/${id}/cancel" > "${OUT}/race-owner" &
    one=$!
    curl --silent --output /dev/null --write-out '%{http_code}' --max-time 60 --request POST --header "Authorization: Bearer ${OPS}" "$(base)/v1/jobs/${id}/cancel" > "${OUT}/race-ops" &
    wait "${one}" "$!"
    statuses="$(cat "${OUT}/race-owner") $(cat "${OUT}/race-ops")"
    [ "${statuses}" = "200 200" ] || fail "3 (round ${i}, ${off} ms): both cancels are 200" "${statuses}"
    [ "${statuses%% *}" != 200 ] || OWN_CANCELS[$id]=$((OWN_CANCELS[$id] + 1))
    [ "${statuses##* }" != 200 ] || OPS_CANCELS[$id]=$((OPS_CANCELS[$id] + 1))
    if ! within 40 job_over "${id}"; then
        fail "9 (round ${i}, ${off} ms): the job ended within 40 s" "${BODY}"
        continue
    fi
    RSTATE[$i]="$(value .state)"
    call GET "/v1/jobs/${id}/items?limit=50"
    RITEMS[$i]="${BODY}"
    ROUNDS+=("${i}")
    note "round ${i}: cancel after ${off} ms: ${RSTATE[$i]} $(jq -c '[.items[].state]' <<< "${BODY}")"
done
rm -f "${OUT}/race-owner" "${OUT}/race-ops"
sleep 6
log="$(pages_seen)"
bad=''
cancelled_rounds=0
for i in "${ROUNDS[@]}"; do
    said="$(wrong_round "${RSTATE[$i]}" "${RITEMS[$i]}" "${log}" 2>&1)"
    [ -z "${said}" ] || bad+="round ${i}: ${said}"$'\n'
    [ "${RSTATE[$i]}" != cancelled ] || cancelled_rounds=$((cancelled_rounds + 1))
done
equal "9, 11: in every round the pages asked for are kept and the others cancelled" "${bad}" ''
note "${cancelled_rounds} of ${#ROUNDS[@]} rounds ended cancelled"
[ "${cancelled_rounds}" -gt 0 ] || not_met "9: no round was cancelled in time"
for i in "${ROUNDS[@]}"; do
    [ "${RSTATE[$i]}" = cancelled ] || continue
    items_of "round ${i}" "${TAGJOB[race${i}]}"
done

# ==========================================================================
echo "==> what was to come later has not come"
if [ "${UNTIL}" -gt 0 ]; then
    paused_over() { [ "$(date +%s)" -ge $((UNTIL + 8)) ]; }
    until_true 120 "the site's pause is over" paused_over
    equal "7: the paused site was never asked for the cancelled pages, the pause over" \
        "$(pages_seen | jq '[.[] | select(.host == "page-c.test" and (.url | startswith("/ok064")))] | length')" 0
fi
if [ "${#B_PAGES[@]}" -gt 0 ]; then
    late() { [ "${SECONDS}" -ge $((CANCELLED_AT + 62)) ]; }
    until_true 75 "the pace's gap is over" late
    for n in "${B_PAGES[@]}"; do
        equal "10: /page/${n} of try-b.test was never asked for" "$(served try-b.test | grep --count " /page/${n}\$")" 0
    done
fi

echo "==> one end event for each job (15)"
all_told() { [ "$(hooks_seen | jq '[.[] | select((.path | startswith("/064/")) and .event != "job.progress") | .path] | unique | length')" -ge "${#TAGS[@]}" ]; }
until_true 90 "every job's event has come" all_told
sleep 5
hooks="$(hooks_seen)"
wrong=''
for tag in "${TAGS[@]}"; do
    id="${TAGJOB[$tag]}"
    call GET "/v1/jobs/${id}"
    got="$(jq -c --arg p "/064/${tag}" '[.[] | select(.path == $p and .event != "job.progress" and .answered < 300)]' <<< "${hooks}")"
    verdict="$(jq -r --argjson job "${BODY}" 'if length != 1 then "\(length) events"
        elif .[0].verified != true then "signature not verified"
        elif .[0].body.job.id != $job.id or .[0].body.job.state != $job.state or .[0].body.job.items != $job.items then "it says \(.[0].body.job.state) \(.[0].body.job.items), the job \($job.state) \($job.items)"
        else empty end' <<< "${got}")"
    [ -z "${verdict}" ] || wrong+="${tag}: ${verdict}"$'\n'
done
equal "15: each of the ${#TAGS[@]} jobs sent one end event that says what the job says" "${wrong}" ''
note "event names of cancelled jobs: $(jq -c '[.[] | select((.path | startswith("/064/")) and .body.job.state == "cancelled") | .event] | group_by(.) | map({(.[0]): length}) | add' <<< "${hooks}")"

echo "==> the audit trail (4)"
events='[]' cursor=''
for _ in $(seq 1 40); do
    call GET "/v1/admin/audit?limit=200${cursor:+&cursor=${cursor}}" '' "$(admin)"
    [ "${STATUS}" = 200 ] || { fail "4: the audit trail can be read" "HTTP ${STATUS} ${BODY}"; break; }
    events="$(printf '%s\n%s\n' "${events}" "${BODY}" | jq -cs '.[0] + [.[1].events[] | select(.action == "job.cancel")]')"
    cursor="$(value '.next_cursor // empty')"
    [ -n "${cursor}" ] || break
done
wrong=''
for tag in "${TAGS[@]}"; do
    id="${TAGJOB[$tag]}"
    own="$(jq --arg j "${id}" --arg k "${OWNER_ID}" '[.[] | select(.target == $j and .api_key_id == $k and .details.another_keys == false)] | length' <<< "${events}")"
    ops="$(jq --arg j "${id}" --arg k "${OPS_ID}" --arg o "${OWNER_ID}" '[.[] | select(.target == $j and .api_key_id == $k and .details.another_keys == true and .details.owner_key == $o)] | length' <<< "${events}")"
    [ "${own} ${ops}" = "${OWN_CANCELS[$id]} ${OPS_CANCELS[$id]}" ] || wrong+="${tag}: trail has ${own} of the owner's and ${ops} of the operator's, sent ${OWN_CANCELS[$id]} and ${OPS_CANCELS[$id]}"$'\n'
done
equal "4: every cancel answered 200 is on the trail, the operator's with the owner's key" "${wrong}" ''

echo "==> what has to hold at the end"
books 300
log="$(pages_seen)"
equal "books: no page of this try was asked for twice" \
    "$(jq -c '[.[] | select(.url | test("064")) | "\(.host)\(.url)"] | group_by(.) | map(select(length > 1) | .[0])' <<< "${log}")" '[]'
equal "books: /robots.txt was never asked" "$({ jq -r '.[].url' <<< "${log}"; served try-b.test; } | grep --count 'robots.txt')" 0
if [ "${_failed}" -gt 0 ]; then
    note "Kage's warnings and errors:"
    klog | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-450 | sed 's/^/     | /'
fi
finish
