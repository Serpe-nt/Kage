#!/usr/bin/env bash
# try: keys made, rotated, revoked and at their limits while requests run: the server follows at once
# limit: 25m
#
# The whole stack. Keys are made and changed by `kage key ...` beside the
# running server; most fetches are at level 0, each site its own.
# Left out, tests show it already: the scope matrix, the requests a minute, in
# flight and a day one after another (crates/kage-api/tests/auth.rs); create,
# list, rotate, revoke, their refusals and audit events
# (crates/kage/tests/key_cli.rs, crates/kage-api/tests/admin.rs,
# tests/e2e/api.sh). The jobs of a disabled key are F519, being worked on.
# No output holds a token: every line goes through `redact`.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
cleanup() {
    local pid
    for pid in $(jobs -p); do kill "${pid}" 2> /dev/null; done
    rm -rf "${W}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

redact() { sed -E 's/kage_[0-9a-f-]{32,36}_[A-Za-z0-9_-]+/<token>/g' <<< "$1"; }
# chk <no> <what> <must> <got> [holds: yes]; without the fifth, got = must holds.
chk() {
    local line holds="${5-}"
    if [ "$#" -lt 5 ] && [ "$3" = "$4" ]; then holds=yes; fi
    line="$(redact "$(printf '%s' "$1 $2 | must: $3 | got: $(head -c 600 <<< "$4")" | tr '\n' ' ')")"
    if [ "${holds}" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
say() { note "$(redact "$*")"; }
# answer: the last call in a few words, never a body with a token.
answer() { echo "${STATUS} $(value '[.code // .outcome // empty, .limit // empty] | join(" ")')"; }
header() { sed --quiet "s/^$1: *//Ip" <<< "$2" | head -n 1; }

SECRETS=()
# keep <token>: for the look through the database and the logs at the end.
keep() { SECRETS+=("${1:38}"); }

# mk <name> <requests a minute> <in flight> <pages a day or -> <scope ...>
# leaves MK_ID and MK_TOKEN.
mk() {
    local name="$1" rpm="$2" flight="$3" budget="$4" scope arguments
    shift 4
    arguments=(key create --name "${name}" --requests-per-minute "${rpm}" --max-concurrent "${flight}" --json)
    if [ "${budget}" != - ]; then arguments+=(--daily-page-budget "${budget}"); fi
    for scope in "$@"; do arguments+=(--scope "${scope}"); done
    cli "${arguments[@]}" < /dev/null > "${W}/mk" 2> "${W}/mk.err"
    MK_ID="$(jq --raw-output '.id // empty' "${W}/mk")"
    MK_TOKEN="$(jq --raw-output '.token // empty' "${W}/mk")"
    rm -f "${W}/mk"
    if [ -z "${MK_TOKEN}" ]; then
        _bench "no key ${name}: $(redact "$(tail -c 500 "${W}/mk.err")")"
        exit 3
    fi
    keep "${MK_TOKEN}"
}
# rot <id>: leaves ROTATED, the new token (empty when it failed).
rot() {
    cli key rotate "$1" --json < /dev/null > "${W}/rot" 2> "${W}/rot.err"
    ROTATED="$(jq --raw-output '.token // empty' "${W}/rot")"
    rm -f "${W}/rot"
    if [ -n "${ROTATED}" ]; then keep "${ROTATED}"; else fail "rotate answered no token" "$(redact "$(tail -c 500 "${W}/rot.err")")"; fi
}
revoke() {
    cli key revoke "$1" < /dev/null > "${W}/revoke" 2>&1 || fail "revoke ended non-zero" "$(redact "$(tail -c 500 "${W}/revoke")")"
}
# bg <file> <token> <method> <path> [json]: the call in the background; leaves BG.
bg() {
    (
        CALL_LIMIT=90 call "$3" "$4" "${5:-}" "$2"
        printf '%s' "${STATUS}" > "$1.status"
        printf '%s' "${BODY}" > "$1.body"
        printf '%s' "${HEADERS}" > "$1.headers"
    ) &
    BG=$!
}
# take <file>: what a call in the background got, as the last answer.
take() {
    STATUS="$(cat "$1.status" 2> /dev/null || echo 000)"
    BODY="$(cat "$1.body" 2> /dev/null)"
    HEADERS="$(cat "$1.headers" 2> /dev/null)"
}
page_of() { printf '{"url":"%s","level":0}' "$1"; }
# programmed <path> <delay ms>
programmed() {
    page "{\"path\":\"$1\",\"delay_ms\":$2,\"headers\":{\"content-type\":\"text/html; charset=utf-8\"},\"body\":\"<html><head><title>Page</title></head><body><h1>Page</h1><p>A page with a few words to read, and then a few more of them.</p></body></html>\"}" || exit 3
}
came() { [ "$(asked "$1")" -ge 1 ]; }
HOSTS=(page-a.test page-b.test page-c.test page-d.test page-e.test page-f.test qa.kage.test other.qa.test)
# A path of the world's policies: a call that needs the fetch scope and asks no site.
PROBE=/v1/policies/domains/page-a.test

up || exit 3
keep "$(admin)"
keep "$(client)"

# --- a key made beside the running server ---------------------------------

mk qa063-rotated 6000 1 - fetch
R_ID="${MK_ID}"
R_OLD="${MK_TOKEN}"
call GET "${PROBE}" '' "${R_OLD}"
chk 1 "a key made by 'kage key create' beside the server is taken by its first request" 200 "${STATUS}"
[ "${HELD}" = true ] || finish

# --- rotate while its fetch runs ------------------------------------------

programmed /held-r 20000
bg "${W}/r" "${R_OLD}" POST /v1/fetch "$(page_of http://page-a.test:8091/held-r)"
r_pid="${BG}"
must until_true 30 "the site is asked for the fetch of the key to be rotated" came /held-r
rot "${R_ID}"
R_NEW="${ROTATED}"
call GET "${PROBE}" '' "${R_OLD}"
old_answer="$(answer)"
call GET "${PROBE}" '' "${R_NEW}"
new_answer="$(answer)"
if kill -0 "${r_pid}" 2> /dev/null; then
    chk 2 "rotate while a fetch runs: the old token's next request" "401 invalid_key" "${old_answer}"
    chk 3 "the new token is the same key: its one slot is still the running fetch's" "429 concurrency_limited max_concurrent" "${new_answer}"
else
    not_met "checks 2 and 3: the fetch had ended before the key was looked at again"
    say "old: ${old_answer}; new: ${new_answer}"
fi
wait "${r_pid}"
take "${W}/r"
chk 4 "the fetch sent with the old token before the rotation is answered" "200 ok" "$(answer)"
r_result="$(value '.id // empty')"
call GET "/v1/results/${r_result:-none}" '' "${R_NEW}"
chk 5 "the new token reads the result of that fetch" 200 "${STATUS}"
call GET "${PROBE}" '' "${R_NEW}"
chk 6 "once the fetch ended the key's slot is free" 200 "${STATUS}"

# --- revoke while its fetch runs ------------------------------------------

mk qa063-revoked 6000 8 - fetch
V_ID="${MK_ID}"
V_TOKEN="${MK_TOKEN}"
programmed /held-v 20000
programmed /after-v 0
bg "${W}/v" "${V_TOKEN}" POST /v1/fetch "$(page_of http://page-b.test:8091/held-v)"
v_pid="${BG}"
must until_true 30 "the site is asked for the fetch of the key to be revoked" came /held-v
revoke "${V_ID}"
call POST /v1/fetch "$(page_of http://page-c.test:8091/after-v)" "${V_TOKEN}"
next_answer="$(answer)"
# The same token with another last-but-one character: a wrong secret.
last2="${V_TOKEN: -2:1}"
other=A
[ "${last2}" != A ] || other=B
call GET "${PROBE}" '' "${V_TOKEN:0:${#V_TOKEN}-2}${other}${V_TOKEN: -1}"
wrong_answer="$(answer)"
kill -0 "${v_pid}" 2> /dev/null || say "the fetch of the revoked key had ended already"
chk 7 "revoke while a fetch runs: the key's next fetch" "401 key_disabled" "${next_answer}"
chk 8 "a wrong secret for the disabled key" "401 invalid_key" "${wrong_answer}"
chk 9 "nothing was asked of the site for the refused fetch" 0 "$(asked /after-v)"
wait "${v_pid}"
take "${W}/v"
say "the fetch that ran when its key was revoked was answered: $(answer) (the documents say nothing of it)"
chk 10 "the site was asked once for that fetch" 1 "$(asked /held-v)"

# --- requests in flight, all at once --------------------------------------

mk qa063-flight 6000 3 - fetch
C_TOKEN="${MK_TOKEN}"
pids=()
for n in 0 1 2 3 4 5 6 7; do
    programmed "/burst-${n}" 8000
done
for n in 0 1 2 3 4 5 6 7; do
    bg "${W}/c${n}" "${C_TOKEN}" POST /v1/fetch "$(page_of "http://${HOSTS[${n}]}:8091/burst-${n}")"
    pids+=("${BG}")
done
wait "${pids[@]}"
got=''
waits=0
for n in 0 1 2 3 4 5 6 7; do
    take "${W}/c${n}"
    got+="$(answer)"$'\n'
    if [ "${STATUS}" = 429 ] && [ -n "$(header retry-after "${HEADERS}")" ]; then waits=$((waits + 1)); fi
done
seen="$(pages_seen)"
chk 11 "max_concurrent 3, eight fetches at once: how many are served" 3 "$(grep -c '^200 ok' <<< "${got}")"
chk 12 "the other five are refused for the slots, each with a Retry-After" "5 refused, 5 with Retry-After" \
    "$(grep -c '^429 concurrency_limited max_concurrent' <<< "${got}") refused, ${waits} with Retry-After"
chk 13 "the sites were asked for three of the eight pages" 3 \
    "$(jq '[.[] | (.url // .path) | select(startswith("/burst-"))] | length' <<< "${seen}")"
call GET "${PROBE}" '' "${C_TOKEN}"
chk 14 "all slots are free again" 200 "${STATUS}"

# --- a client that hangs up -----------------------------------------------

mk qa063-hangup 6000 1 - fetch
H_TOKEN="${MK_TOKEN}"
programmed /hang 45000
curl --silent --output /dev/null --max-time 12 --request POST \
    --header "Authorization: Bearer ${H_TOKEN}" --header 'Content-Type: application/json' \
    --data "$(page_of http://page-d.test:8091/hang)" "$(base)/v1/fetch" &
h_pid=$!
must until_true 30 "the site is asked for the fetch whose client will hang up" came /hang
call GET "${PROBE}" '' "${H_TOKEN}"
chk 15 "while its one fetch runs the key has no slot" "429 concurrency_limited max_concurrent" "$(answer)"
wait "${h_pid}"
sleep 2
call GET "${PROBE}" '' "${H_TOKEN}"
chk 16 "2 s after the client hung up (the page had not come) the slot is back" 200 "${STATUS}"

# --- pages a day, all at once ---------------------------------------------

left=$((86400 - $(date -u +%s) % 86400))
if [ "${left}" -lt 900 ]; then
    skip "the budget checks (17-21 and 34-39): midnight UTC is ${left} s away"
else
    mk qa063-budget 6000 16 4 fetch
    B_ID="${MK_ID}"
    B_TOKEN="${MK_TOKEN}"
    pids=()
    for n in 0 1 2 3 4 5 6 7 8 9; do
        programmed "/budget-${n}" 3000
    done
    for n in 0 1 2 3 4 5 6 7 8 9; do
        bg "${W}/b${n}" "${B_TOKEN}" POST /v1/fetch "$(page_of "http://${HOSTS[$((n % 8))]}:8091/budget-${n}")"
        pids+=("${BG}")
    done
    wait "${pids[@]}"
    got=''
    retry=''
    for n in 0 1 2 3 4 5 6 7 8 9; do
        take "${W}/b${n}"
        got+="$(answer)"$'\n'
        if [ "${STATUS}" = 429 ]; then retry="$(header retry-after "${HEADERS}")"; fi
    done
    after=$((86400 - $(date -u +%s) % 86400))
    seen="$(pages_seen)"
    chk 17 "a budget of 4, ten fetches at once: served and refused" "4 served, 6 refused" \
        "$(grep -c '^200 ok' <<< "${got}") served, $(grep -c '^429 budget_exhausted daily_page_budget' <<< "${got}") refused"
    chk 18 "the sites were asked for four of the ten pages" 4 \
        "$(jq '[.[] | (.url // .path) | select(startswith("/budget-"))] | length' <<< "${seen}")"
    holds=no
    if [[ "${retry}" =~ ^[0-9]+$ ]] && [ "${retry}" -ge $((after - 5)) ] && [ "${retry}" -le $((left + 5)) ]; then holds=yes; fi
    chk 19 "Retry-After is the time to midnight UTC" "between ${after} and ${left} s" "${retry}" "${holds}"
    rot "${B_ID}"
    B_NEW="${ROTATED}"
    programmed /budget-after 0
    call POST /v1/fetch "$(page_of http://page-a.test:8091/budget-after)" "${B_NEW}"
    chk 20 "a rotated key has the same day: its budget is still spent" "429 budget_exhausted daily_page_budget" "$(answer)"
    chk 21 "and the site was not asked" 0 "$(asked /budget-after)"
fi

# --- requests a minute, across a rotation ---------------------------------

mk qa063-minute 3 4 - fetch
M_ID="${MK_ID}"
M_TOKEN="${MK_TOKEN}"
begun="${SECONDS}"
got=''
for _ in 1 2 3 4; do
    call GET "${PROBE}" '' "${M_TOKEN}"
    got+="${STATUS} "
done
chk 22 "3 a minute: the fourth request" "200 200 200 429, rate_limited requests_per_minute" \
    "${got% }, $(value '[.code, .limit] | join(" ")')"
retry="$(header retry-after "${HEADERS}")"
rot "${M_ID}"
M_NEW="${ROTATED}"
call GET "${PROBE}" '' "${M_NEW}"
if [ $((SECONDS - begun)) -ge 19 ]; then
    not_met "check 23: the four requests and the rotation took $((SECONDS - begun)) s, the bucket gives one back after 20"
else
    chk 23 "a rotation does not fill the key's minute again" "429 rate_limited requests_per_minute" "$(answer)"
fi
if [[ "${retry}" =~ ^[0-9]+$ ]] && [ "${retry}" -ge 1 ] && [ "${retry}" -le 20 ]; then
    sleep $((retry + 1))
    call GET "${PROBE}" '' "${M_NEW}"
    chk 23b "after the Retry-After (${retry} s) the next request is let in" 200 "${STATUS}"
else
    chk 23b "Retry-After of 3 a minute" "1 to 20 s" "${retry}" no
fi

# --- a job and a session go on across a rotation --------------------------

mk qa063-job 6000 4 - fetch jobs
J_ID="${MK_ID}"
J_OLD="${MK_TOKEN}"
for n in 1 2 3; do programmed "/job-${n}" 7000; done
batch='{"type":"batch","urls":["http://page-c.test:8091/job-1","http://page-d.test:8091/job-2","http://page-e.test:8091/job-3"],"defaults":{"level":0}}'
post_job() { # post_job <token>: leaves STATUS, BODY and HEADERS
    STATUS="$(curl --silent --max-time 30 --request POST --header "Authorization: Bearer $1" --header 'Content-Type: application/json' \
        --header 'Idempotency-Key: qa063-batch' --data "${batch}" --dump-header "${W}/jh" --output "${W}/jb" \
        --write-out '%{http_code}' "$(base)/v1/jobs")"
    BODY="$(cat "${W}/jb" 2> /dev/null)"
    HEADERS="$(tr -d '\r' < "${W}/jh" 2> /dev/null)"
}
post_job "${J_OLD}"
job_id="$(value '.id // empty')"
chk 24 "the key starts a batch" "201, an id" "${STATUS}, $([ -n "${job_id}" ] && echo 'an id' || echo 'no id')"
if [ -n "${job_id}" ]; then
    one_came() { [ "$(pages_seen | jq '[.[] | (.url // .path) | select(startswith("/job-"))] | length')" -ge 1 ]; }
    must until_true 40 "the batch is at its first page" one_came
    rot "${J_ID}"
    J_NEW="${ROTATED}"
    call GET "/v1/jobs/${job_id}" '' "${J_OLD}"
    chk 25 "the old token cannot read the running job" "401 invalid_key" "$(answer)"
    post_job "${J_NEW}"
    chk 26 "the same Idempotency-Key with the new token is the same job" "200, the job, replayed true" \
        "${STATUS}, $([ "$(value .id)" = "${job_id}" ] && echo 'the job' || echo "another: $(answer)"), replayed $(header idempotency-replayed "${HEADERS}")"
    end=$((SECONDS + 150))
    state=''
    while [ "${SECONDS}" -lt "${end}" ]; do
        call GET "/v1/jobs/${job_id}" '' "${J_NEW}"
        state="$(value .state)"
        case "${state}" in succeeded | partial | failed | cancelled) break ;; esac
        sleep 2
    done
    chk 27 "the job goes on across the rotation and the new token reads its end" succeeded "${state:-${STATUS}}"
    chk 28 "each of its pages was asked for once" "1 1 1" "$(asked /job-1) $(asked /job-2) $(asked /job-3)"
fi

mk qa063-session 6000 4 - fetch sessions
S_ID="${MK_ID}"
S_OLD="${MK_TOKEN}"
call POST /v1/sessions '{"id":"qa063","domain":"fixture.kage.test"}' "${S_OLD}"
chk 29 "the key opens a session" 201 "${STATUS}"
call POST /v1/fetch '{"url":"http://fixture.kage.test:8088/landing?s=1","level":2,"session_id":"qa063"}' "${S_OLD}"
who="$(value '.persona.id // empty')"
chk 30 "a fetch in the session" "200 ok" "$(answer)"
rot "${S_ID}"
S_NEW="${ROTATED}"
call GET /v1/sessions/qa063 '' "${S_OLD}"
chk 31 "the old token cannot read the session" "401 invalid_key" "$(answer)"
call POST /v1/fetch '{"url":"http://fixture.kage.test:8088/landing?s=2","level":2,"session_id":"qa063"}' "${S_NEW}"
chk 32 "the new token goes on in the session, by the persona under the same handle" "200 ok, the same persona" \
    "$(answer), $([ -n "${who}" ] && [ "$(value .persona.id)" = "${who}" ] && echo 'the same persona' || echo 'not the same persona')"

# --- what was refused is counted ------------------------------------------

call GET /metrics '' "$(admin)"
for code in invalid_key key_disabled concurrency_limited rate_limited budget_exhausted; do
    if [ "${code}" = budget_exhausted ] && [ "${left}" -lt 900 ]; then continue; fi
    chk 33 "kage_api_refusals_total counts ${code}" "a count above 0" \
        "$(grep -F "kage_api_refusals_total{code=\"${code}\"}" <<< "${BODY}" || echo 'no series')" \
        "$(grep -q -E "^kage_api_refusals_total\{code=\"${code}\"\} [1-9]" <<< "${BODY}" && echo yes)"
done

# --- the day across a restart ---------------------------------------------

left=$((86400 - $(date -u +%s) % 86400))
if [ "${left}" -ge 600 ]; then
    mk qa063-day 6000 4 5 fetch jobs
    D_ID="${MK_ID}"
    D_TOKEN="${MK_TOKEN}"
    for n in 1 2 3 4 5 6; do programmed "/day-${n}" 0; done
    cached_page='{"url":"http://page-a.test:8091/day-1","level":0,"cache_ttl_s":600}'
    call POST /v1/fetch "${cached_page}" "${D_TOKEN}"
    chk 34 "page 1 of a budget of 5" "200 ok" "$(answer)"
    call POST /v1/fetch "${cached_page}" "${D_TOKEN}"
    chk 35 "the same again is the cache's" "200 true" "${STATUS} $(value .cached)"
    call POST /v1/jobs '{"type":"batch","urls":["http://page-b.test:8091/day-2","http://page-c.test:8091/day-3"],"defaults":{"level":0}}' "${D_TOKEN}"
    day_job="$(value '.id // empty')"
    end=$((SECONDS + 90))
    state=''
    while [ -n "${day_job}" ] && [ "${SECONDS}" -lt "${end}" ]; do
        call GET "/v1/jobs/${day_job}" '' "${D_TOKEN}"
        state="$(value .state)"
        case "${state}" in succeeded | partial | failed | cancelled) break ;; esac
        sleep 2
    done
    chk 36 "a batch is pages 2 and 3" succeeded "${state:-no job: $(answer)}"
    rot "${D_ID}"
    D_NEW="${ROTATED}"
    dc restart kage > "${W}/restart" 2>&1 || { _bench "kage was not restarted"; exit 3; }
    must ready 180
    got=''
    for n in 4 5 6; do
        call POST /v1/fetch "$(page_of "http://page-d.test:8091/day-${n}")" "${D_NEW}"
        got+="$(answer); "
    done
    chk 37 "after a restart two pages are left, and no third" "200 ok; 200 ok; 429 budget_exhausted daily_page_budget; " "${got}"
    call POST /v1/fetch "${cached_page}" "${D_NEW}"
    chk 38 "a spent budget does not hold back what the cache answers" "200 true" "${STATUS} $(value .cached)"
    call POST /v1/fetch "$(page_of http://page-c.test:8091/after-v)" "${V_TOKEN}"
    chk 39 "the revoked key is still disabled after the restart" "401 key_disabled" "$(answer)"
fi

# --- no token is kept -----------------------------------------------------

: > "${W}/patterns"
for secret in "${SECRETS[@]}"; do
    [ "${#secret}" -ge 40 ] || { _bench "a secret was not read whole"; exit 3; }
    echo "${secret}" >> "${W}/patterns"
    # And its bytes, as a column of bytes is dumped.
    printf '%s=' "${secret}" | tr -- '_-' '/+' | base64 --decode 2> /dev/null | od -An -v -tx1 | tr -d ' \n' >> "${W}/patterns"
    echo >> "${W}/patterns"
done
sed -i '/^$/d' "${W}/patterns"
dc exec -T postgres pg_dump --username kage kage < /dev/null > "${W}/dump.sql" 2> "${W}/dump.err"
grep --quiet 'qa063-rotated' "${W}/dump.sql" || { _bench "the database was not dumped: $(tail -c 300 "${W}/dump.err")"; exit 3; }
chk 40 "no secret of ${#SECRETS[@]} tokens is in the database, as text or as bytes" 0 \
    "$(grep -c -F -f "${W}/patterns" "${W}/dump.sql")"
{ klog kage; klog browser-chromium; klog browser-firefox; } > "${W}/logs"
chk 41 "no secret of a token is in the logs of Kage and the sidecars" 0 "$(grep -c -F -f "${W}/patterns" "${W}/logs")"

finish
