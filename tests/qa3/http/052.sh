#!/usr/bin/env bash
# try: level 0, a carried fetch with Cookie and Authorization over a restart (graceful, killed, while it waits)
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
trap 'rm -rf "${WORK}"' EXIT

# One random word for each thing that could leak, so that a find says which.
# `mark` is no secret: it goes in X-Trace, which the documents say is stored.
declare -A S
for name in g_cookie g_auth b_cookie b_auth c_cookie w_cookie w_auth mark; do
    S[${name}]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
done
SECRETS=(g_cookie g_auth b_cookie b_auth c_cookie w_cookie w_auth)

# Shipped values changed: scheduler.sync_wall_time (180s) is 4s. It only says
# when a fetch becomes a job; what the job then does is the same. RUST_LOG=trace,
# so that "never logged" has no level beside it. Everything else is as shipped:
# jobs.wind_down 150s, jobs.lease 60s, the pause after server errors 30s, the
# level-0 time limit of 30s (every held answer below is shorter).
up || exit 3
setting RUST_LOG=trace KAGE__SCHEDULER__SYNC_WALL_TIME=4s
recreate kage > /dev/null 2>&1
must ready 180

# headers <cookie name> <cookie> <authorization or empty>
headers() {
    jq --null-input --compact-output --arg n "$1" --arg c "$2" --arg a "$3" --arg m "${S[mark]}" \
        '{"X-Trace": $m} + (if $c == "" then {} else {($n): $c} end) + (if $a == "" then {} else {Authorization: $a} end)'
}
# seen <host> <path>: what the site was asked, in its own words.
seen() { pages_seen | jq --compact-output --arg h "$1" --arg p "$2" '[.[] | select(.host == $h and .url == $p)]'; }
count() { seen "$1" "$2" | jq length; }
# whole <requests> <cookie> <authorization>: how many carry exactly these (empty: none at all).
whole() {
    jq --arg c "$2" --arg a "$3" --arg m "${S[mark]}" '[.[] | .headers
        | select(.["x-trace"] == $m
            and (if $c == "" then has("cookie") | not else .cookie == $c end)
            and (if $a == "" then has("authorization") | not else .authorization == $a end))] | length' <<< "$1"
}
placeholders() { jq '[.[] | select([.headers[] | tostring | contains("[redacted]")] | any)] | length' <<< "$1"; }
# held <host> <path>: the first answer comes after 26 s, every later one at once.
held() {
    page "{\"host\":\"$1\",\"path\":\"$2\",\"times\":[{\"status\":200,\"body\":\"<h1>Held</h1><p>A page with some words to read.</p>\",\"delay_ms\":26000},{\"status\":200,\"body\":\"<h1>Again</h1><p>A page with some words to read.</p>\"}]}"
}
declare -A JOB_OF RID_OF
# carry <key> <host> <path> <headers json>: a fetch that outlasts the wall time.
carry() {
    local key="$1"
    JOB_OF[${key}]=""
    RID_OF[${key}]=""
    fetch "http://$2:8091$3" 0 "\"headers\":$4"
    printf '%s\n%s\n' "${HEADERS}" "${BODY}" >> "${WORK}/answers"
    if [ "${STATUS}" != 202 ]; then
        fail "${key}: the fetch is answered 202" "HTTP ${STATUS}, outcome $(value .outcome), reason $(value .reason), code $(value .code)"
        return 0
    fi
    pass "${key}: the fetch is answered 202"
    JOB_OF[${key}]="$(value .job_id)"
    RID_OF[${key}]="$(value .id)"
    equal "${key}: the 202 has the request's id, the job's id, Location and Retry-After" \
        "$([ -n "${RID_OF[${key}]}" ] && [ "${JOB_OF[${key}]}" != null ] && echo ids) $(grep --count --ignore-case --extended-regexp '^(location|retry-after):' <<< "${HEADERS}")" \
        "ids 2"
}
running() { call GET "/v1/results/${RID_OF[$1]}"; [ "${STATUS}" = 202 ]; }
# ended <key>: waits for the job's end; leaves GOT (outcome, status, reason),
# REASON and ROW (job state|item state|item error, from the database).
ended() {
    GOT="not carried" REASON="" ROW=""
    [ -n "${JOB_OF[$1]}" ] || { not_met "$1: there is no job to wait for"; return 0; }
    job_end "${JOB_OF[$1]}" 200
    echo "${BODY}" >> "${WORK}/answers"
    call GET "/v1/jobs/${JOB_OF[$1]}/items"
    echo "${BODY}" >> "${WORK}/answers"
    call GET "/v1/results/${RID_OF[$1]}"
    echo "${BODY}" >> "${WORK}/answers"
    GOT="${STATUS} $(value '"\(.state) \(.outcome) \(.status)"')"
    REASON="$(value '.reason // ""')"
    ROW="$(sql "SELECT j.state, i.state, coalesce(i.error, '') FROM jobs j JOIN job_items i ON i.job_id = j.id WHERE j.id = '${JOB_OF[$1]}'")"
    note "$1: result ${GOT}, reason '${REASON}', job|item|error ${ROW}"
}
# not_made <what>: the documents allow one end for a request Kage may not send
# again: ended, provider_error, with a reason.
not_made() {
    equal "$1: the result has ended, provider_error, no status of the site's" "${GOT}" "200 finished provider_error null"
    equal "$1: and it says why" "$([ -n "${REASON}" ] && echo yes || echo no)" yes
    equal "$1: the job and its item have failed, not succeeded" "$(cut --delimiter='|' --fields=1,2 <<< "${ROW}")" "failed|failed"
}
# found_in <word>: the tables of the database that have it in any column.
found_in() {
    sql "SELECT coalesce(string_agg(tablename, ',' ORDER BY tablename), '') FROM pg_tables WHERE schemaname = 'public' AND (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I x WHERE position(%L in x::text) > 0', tablename, '$1'), false, true, '')))[1]::text::int > 0"
}
tables_with_secrets() {
    local name out=""
    for name in "${SECRETS[@]}"; do
        local at
        at="$(found_in "${S[${name}]}")"
        [ -z "${at}" ] || out+="${name}:${at} "
    done
    printf '%s' "${out}"
}
answers_ready() { curl --silent --fail --max-time 3 "$(base)/readyz"; }

echo "==> 1. a graceful stop while the page is on its way (the site must see it once, whole)"
held page-a.test /graceful
BEGUN="${SECONDS}"
carry graceful page-a.test /graceful "$(headers Cookie "s=${S[g_cookie]}" "Bearer ${S[g_auth]}")"
if [ -n "${JOB_OF[graceful]}" ]; then
    FIRST="$(seen page-a.test /graceful)"
    equal "graceful: control: the site has the request, with both headers, before the stop" \
        "$(jq length <<< "${FIRST}") $(whole "${FIRST}" "s=${S[g_cookie]}" "Bearer ${S[g_auth]}")" "1 1"
    equal "graceful: while it runs, no table holds a caller's secret" "$(tables_with_secrets)" ""
    HELD=true
    running graceful || HELD=false
    if [ "${HELD}" = true ] && [ $((SECONDS - BEGUN)) -lt 22 ]; then
        pass "graceful: control: the fetch is still under way when the server is told to stop"
        STOPPING="${SECONDS}"
        svc stop kage > /dev/null 2>&1
        WAITED=$((SECONDS - STOPPING))
        note "the stop took ${WAITED} s"
        equal "graceful: the server ended by itself (exit code)" "$(exit_code kage)" 0
        equal "graceful: control: the stop waited for the page (5 s or more)" "$([ "${WAITED}" -ge 5 ] && echo yes || echo no)" yes
        svc start kage > /dev/null 2>&1
        must until_true 120 "the server answers again" answers_ready
        ended graceful
        equal "graceful: the fetch read its page" "${GOT}" "200 finished ok 200"
        equal "graceful: the job and its item succeeded" "${ROW}" "succeeded|succeeded|"
        ALL="$(seen page-a.test /graceful)"
        equal "graceful: the site was asked once in all" "$(jq length <<< "${ALL}")" 1
    else
        not_met "graceful: the fetch was over before the server could be told to stop"
    fi
fi

echo "==> 2. the server is killed while pages are on their way"
# both: Cookie and Authorization. one: only a cookie, its name in small letters.
# none: no credential, the control that the next server really takes the jobs up.
held page-b.test /killed
held page-c.test /killed
held page-d.test /killed
BEGUN="${SECONDS}"
carry both page-b.test /killed "$(headers Cookie "s=${S[b_cookie]}" "Bearer ${S[b_auth]}")"
carry one page-c.test /killed "$(headers cookie "s=${S[c_cookie]}" "")"
carry none page-d.test /killed "$(headers Cookie "" "")"
if [ -n "${JOB_OF[both]}" ] && [ -n "${JOB_OF[one]}" ] && [ -n "${JOB_OF[none]}" ]; then
    A="$(seen page-b.test /killed)"
    B="$(seen page-c.test /killed)"
    C="$(seen page-d.test /killed)"
    equal "killed: control: each site has its request, whole, before the kill" \
        "$(whole "${A}" "s=${S[b_cookie]}" "Bearer ${S[b_auth]}") $(whole "${B}" "s=${S[c_cookie]}" "") $(whole "${C}" "" "")" "1 1 1"
    UNDER=0
    for key in both one none; do running "${key}" && UNDER=$((UNDER + 1)); done
    if [ "${UNDER}" = 3 ] && [ $((SECONDS - BEGUN)) -lt 24 ]; then
        pass "killed: control: all three are under way at the kill"
        svc kill kage > /dev/null 2>&1
        equal "killed: control: the server was killed (exit code)" "$(exit_code kage)" 137
        svc start kage > /dev/null 2>&1
        must until_true 120 "the server answers again" answers_ready
        ended none
        equal "killed, no credential (control): taken up again and read" "${GOT}" "200 finished ok 200"
        C="$(seen page-d.test /killed)"
        equal "killed, no credential (control): asked a second time, with the caller's header" \
            "$(jq length <<< "${C}") $(whole "${C}" "" "")" "2 2"
        ended both
        not_made "killed, Cookie and Authorization"
        ended one
        not_made "killed, only a cookie"
        A="$(seen page-b.test /killed)"
        B="$(seen page-c.test /killed)"
        equal "killed, Cookie and Authorization: no request lacks a header or has a stand-in for it" \
            "$(($(jq length <<< "${A}") - $(whole "${A}" "s=${S[b_cookie]}" "Bearer ${S[b_auth]}"))) $(placeholders "${A}")" "0 0"
        equal "killed, only a cookie: no request lacks it or has a stand-in for it" \
            "$(($(jq length <<< "${B}") - $(whole "${B}" "s=${S[c_cookie]}" ""))) $(placeholders "${B}")" "0 0"
        note "asked in all: both $(jq length <<< "${A}"), one $(jq length <<< "${B}")"
    else
        not_met "killed: ${UNDER} of 3 were still under way at the kill"
    fi
fi

echo "==> 3. a graceful stop while a carried fetch waits for its site"
# boom <host>: two server errors, so that the third (the carried fetch's own) pauses the site.
boom() {
    local n
    page "{\"host\":\"$1\",\"path\":\"/boom\",\"status\":503,\"body\":\"Service unavailable\"}"
    page "{\"host\":\"$1\",\"path\":\"/wait\",\"times\":[{\"status\":503,\"body\":\"Service unavailable\",\"delay_ms\":8000},{\"status\":200,\"body\":\"<h1>Back</h1><p>The site is there again, with words to read.</p>\"}]}"
    for n in 1 2; do
        fetch "http://$1:8091/boom" 0 '"max_retries":0'
        equal "$1: control: server error number ${n}" "$(value .status)" 503
    done
}
attempts() { sql "SELECT count(*) FROM attempts WHERE request_id = '${RID_OF[$1]}'"; }
refused_once() { [ "$(attempts waiting)" -ge 1 ] && [ "$(attempts plain)" -ge 1 ]; }
boom page-e.test
boom page-f.test
carry waiting page-e.test /wait "$(headers Cookie "s=${S[w_cookie]}" "Bearer ${S[w_auth]}")"
carry plain page-f.test /wait "$(headers Cookie "" "")"
if [ -n "${JOB_OF[waiting]}" ] && [ -n "${JOB_OF[plain]}" ]; then
    until_true 30 "both first answers (503) are on the record" refused_once
    if [ "${HELD}" = true ] && running waiting && running plain; then
        svc stop kage > /dev/null 2>&1
        equal "waiting: the server ended by itself (exit code)" "$(exit_code kage)" 0
        W="$(seen page-e.test /wait)"
        equal "waiting: control: each site was asked once when the server was gone" \
            "$(jq length <<< "${W}") $(count page-f.test /wait)" "1 1"
        equal "waiting: control: the first request had both headers" "$(whole "${W}" "s=${S[w_cookie]}" "Bearer ${S[w_auth]}")" 1
        svc start kage > /dev/null 2>&1
        must until_true 120 "the server answers again" answers_ready
        ended plain
        equal "waiting, no credential (control): taken up again and read" "${GOT}" "200 finished ok 200"
        equal "waiting, no credential (control): asked a second time" "$(count page-f.test /wait)" 2
        ended waiting
        W="$(seen page-e.test /wait)"
        equal "waiting, Cookie and Authorization: no request lacks a header or has a stand-in for it" \
            "$(($(jq length <<< "${W}") - $(whole "${W}" "s=${S[w_cookie]}" "Bearer ${S[w_auth]}"))) $(placeholders "${W}")" "0 0"
        # Asked again, whole, would be right too; not asked again must say so.
        if [ "$(jq length <<< "${W}")" = 1 ]; then
            not_made "waiting, Cookie and Authorization"
        else
            equal "waiting, Cookie and Authorization: asked again whole, so read" "${GOT}" "200 finished ok 200"
        fi
    else
        not_met "waiting: the fetches were not both waiting when the server was to stop"
    fi
fi

echo "==> 4. where the values stand, after everything"
equal "control: the search finds the X-Trace word, which is stored, in the job's items" \
    "$(found_in "${S[mark]}" | tr ',' '\n' | grep --count --line-regexp job_items)" 1
equal "no table holds a Cookie or Authorization value" "$(tables_with_secrets)" ""
klog kage > "${WORK}/kage.log"
equal "control: the log has lines below info" \
    "$([ "$(grep --count --extended-regexp '"level": ?"(DEBUG|TRACE)"' "${WORK}/kage.log")" -gt 0 ] && echo yes || echo no)" yes
equal "control: the log, from before and after the restarts, speaks of these fetches" \
    "$(grep --quiet --extended-regexp "${RID_OF[graceful]:-none-graceful}|page-a\.test" "${WORK}/kage.log" && echo yes || echo no) $(grep --quiet --extended-regexp "${RID_OF[plain]:-none-plain}|page-f\.test" "${WORK}/kage.log" && echo yes || echo no)" "yes yes"
IN_LOG="" IN_ANSWERS=""
for name in "${SECRETS[@]}"; do
    n="$(grep --count --fixed-strings -- "${S[${name}]}" "${WORK}/kage.log")"
    [ "${n}" = 0 ] || IN_LOG+="${name}:${n}-lines "
    grep --quiet --fixed-strings -- "${S[${name}]}" "${WORK}/answers" && IN_ANSWERS+="${name} "
done
equal "Kage's log holds no Cookie or Authorization value" "${IN_LOG}" ""
equal "control: answers were collected" "$([ -s "${WORK}/answers" ] && echo yes || echo no)" yes
equal "no answer of the API holds one (202, job, items, result)" "${IN_ANSWERS}" ""
finish
