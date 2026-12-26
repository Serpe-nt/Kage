#!/usr/bin/env bash
# try: Kage is killed (SIGKILL) while a batch of 12 pages at level 3 is read, then started: each item once, only pages under way asked twice, the old browsers hold no persona
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"

# The shipped lease (the end-to-end overlay shortens it to 10 s).
up KAGE__JOBS__LEASE=1m || exit 3

# Twelve pages over three sites, each answered after 20 s: up to three are
# loading at once, one per site.
DELAY=20
urls_list=()
for i in $(seq 0 11); do
    n="$(printf '%02d' $((i + 1)))"
    sites=(a b c)
    urls_list+=("http://page-${sites[$((i % 3))]}.test:8091/k${n}")
    page "{\"path\":\"/k${n}\",\"body\":\"<h1>marker-k${n}</h1><p>A page with a few words to read.</p>\",\"delay_ms\":$((DELAY * 1000))}" || exit 3
done
URLS="$(printf '%s\n' "${urls_list[@]}" | jq --raw-input . | jq --slurp --compact-output .)"
page '{"path":"/pre","body":"<h1>Before</h1><p>The ordinary case.</p>"}' || exit 3
page '{"path":"/m","body":"<h1>Afterwards</h1><p>A page read after the batch.</p>","delay_ms":8000}' || exit 3

# The pages the site was asked for by this try: path, from where, when (epoch).
seen() {
    pages_seen | jq --compact-output '[.[] | select(.url | test("^/(pre$|k[0-9][0-9]$|m[?])"))
        | {url, from, at: (.at | sub("[.][0-9]+Z$"; "Z") | fromdate)}]'
}
address() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")" | tr -d ' '; }
items() { call GET "/v1/jobs/${JOB}/items?results=false&limit=200"; }
rows() { sql "SELECT seq, state, coalesce(request_id::text, '-'), coalesce(extract(epoch FROM finished_at)::text, '-') FROM job_items WHERE job_id = '${JOB}' ORDER BY seq"; }
rows_json() {
    jq --raw-input --slurp --compact-output 'split("\n") | map(select(length > 0) | split("|")
        | {seq: (.[0] | tonumber), state: .[1], request: .[2], finished: .[3]})' <<< "$1"
}
evidence() {
    echo "     ----- evidence"
    if [ -n "${JOB:-}" ]; then
        call GET "/v1/jobs/${JOB}"
        echo "     | job: ${BODY:0:1500}"
        items
        jq --compact-output '.items[]? | {seq, state, outcome, error, not_before, request_id}' <<< "${BODY}" | sed 's/^/     | /'
        echo "     ----- attempts (seq|n|engine|persona|outcome|reason|began|ended)"
        attempts | sed 's/^/     | /'
    fi
    echo "     ----- the site (path, from, seconds since the kill)"
    seen | jq --raw-output --argjson k "${KILLED:-0}" '.[] | "\(.url) \(.from) \(.at - $k)"' | sed 's/^/     | /'
    echo "     ----- kage, warnings and errors"
    klog kage | grep --extended-regexp 'WARN|ERROR|"warn"|"error"' | tail -n 40 | cut -c 1-600
    local one
    for one in browser-chromium browser-firefox; do
        echo "     ----- ${one}, the last lines"
        klog "${one}" | tail -n 25 | cut -c 1-600
    done
}
attempts() {
    sql "SELECT i.seq, a.n, a.engine, right(a.persona_id::text, 4), a.outcome, a.reason, to_char(a.started_at, 'HH24:MI:SS'), to_char(a.finished_at, 'HH24:MI:SS') FROM attempts a JOIN job_items i ON i.request_id = a.request_id WHERE i.job_id = '${JOB}' ORDER BY a.started_at"
}

# --- the ordinary case ----------------------------------------------------

fetch "http://page-d.test:8091/pre" 3
must expect 200 "the ordinary fetch is answered before anything is killed"
must check "the ordinary fetch reads its page" '.outcome == "ok" and (.dom_html | contains("The ordinary case"))'
equal "the lease of this world is the shipped minute" \
    "$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container kage)" | grep '^KAGE__JOBS__LEASE=')" \
    "KAGE__JOBS__LEASE=1m"

# --- the batch, and the kill in the middle of it --------------------------

job "$(jq --null-input --compact-output --argjson urls "${URLS}" --arg hook "${HOOKS}/kage" --arg secret "${HOOK_SECRET}" \
    '{type: "batch", urls: $urls, defaults: {level: 3}, webhook: {url: $hook, secret: $secret}}')"
must expect 201 "the batch of 12 pages is accepted"
must check "it has 12 items" '.items.total == 12'

# Two items over, and two more whose page the site has had for less than 12 s
# of its 20: they are loading. One is enough from the fifth item on (one
# persona may be the visitor of two sites, which are then read in turns).
ENDED=0 LOADING=0
middle() {
    local log
    log="$(seen)"
    items
    [ "${STATUS}" = 200 ] || return 1
    ENDED="$(jq '[.items[] | select(.state == "succeeded" or .state == "failed")] | length' <<< "${BODY}")"
    LOADING="$(jq --argjson log "${log}" --argjson now "$(date -u +%s)" \
        '[.items[] | select(.state == "running") | .url as $u | $log[] | . as $e | select(($u | endswith($e.url)) and ($now - $e.at) < 12) | .url] | unique | length' <<< "${BODY}")"
    { [ "${ENDED}" -ge 2 ] && [ "${LOADING}" -ge 2 ]; } || { [ "${ENDED}" -ge 5 ] && [ "${LOADING}" -ge 1 ]; }
}
must until_true 600 "items are over and pages are loading" middle
call GET /v1/admin/personas '' "$(admin)"
OPEN="$(value '[.personas[] | select(.browser_open)] | length')"
note "before the kill: ${ENDED} items over, ${LOADING} pages loading, browsers open: $(value '[.personas[] | select(.browser_open) | .engine] | join(" ")')"

svc kill kage > /dev/null 2>&1
KILLED="$(date -u +%s)"
equal "Kage was killed, not stopped (exit code 137)" "$(exit_code kage)" 137
ROWS_AT_KILL="$(rows)"
LOG_AT_KILL="$(seen)"
AT_KILL="$(rows_json "${ROWS_AT_KILL}")"
printf '%s\n' "${ROWS_AT_KILL}" > "${OUT}/items-at-kill.txt"

# Paths by the item's place (seq 0 is /k01).
P='def p: "/k" + (("0" + ((.seq + 1) | tostring))[-2:]);
   def over: .state == "succeeded" or .state == "failed" or .state == "cancelled";'
OVER="$(jq --compact-output "${P} [.[] | select(over) | p]" <<< "${AT_KILL}")"
UNDER="$(jq --compact-output --argjson log "${LOG_AT_KILL}" "${P} [.[] | select(over | not) | p as \$p | select(any(\$log[]; .url == \$p)) | \$p]" <<< "${AT_KILL}")"
UNANSWERED="$(jq --compact-output --argjson log "${LOG_AT_KILL}" --argjson k "${KILLED}" --argjson d "$((DELAY - 2))" \
    --argjson under "${UNDER}" '[$under[] as $p | select(any($log[]; .url == $p and ($k - .at) < $d)) | $p]' <<< null)"
note "at the kill: over ${OVER}, under way ${UNDER}, of these not yet answered by the site ${UNANSWERED}"
if [ "$(jq length <<< "${UNANSWERED}")" -ge 1 ] && [ "${OPEN:-0}" -ge 1 ]; then
    pass "the middle was met: a page was loading in a browser of the old server when it died"
else
    not_met "the middle: no page loading, or no browser open, at the kill (open: ${OPEN:-?})"
    finish
fi

# --- started again --------------------------------------------------------

STARTED="$(date -u +%s)"
svc start kage > /dev/null 2>&1
READY=0
for _ in $(seq 1 180); do
    if curl --silent --fail --max-time 3 "$(base)/readyz" > /dev/null 2>&1; then READY="$(date -u +%s)"; break; fi
    sleep 1
done
must equal "the server is ready again within 180 s" "$([ "${READY}" -gt 0 ] && echo yes)" yes
note "ready $((READY - STARTED)) s after the start"

job_end "${JOB}" 900
ENDED_AT="$(date -u +%s)"
note "the job ended $((ENDED_AT - READY)) s after the server was ready"

# --- every item ends once -------------------------------------------------

call GET "/v1/jobs/${JOB}"
check "the job succeeded: 12 of 12, none failed, none pending" \
    '.state == "succeeded" and .items.total == 12 and .items.succeeded == 12 and .items.failed == 0 and .items.pending == 0'
items
ITEMS="${BODY}"
check "12 items in the order given, each succeeded with outcome ok" \
    "(.items | length) == 12 and [.items[].seq] == [range(12)] and [.items[].url] == ${URLS} and all(.items[]; .state == \"succeeded\" and .outcome == \"ok\")"
check "12 requests, one for each item" '([.items[].request_id | select(. != null)] | unique | length) == 12'
equal "no request was begun twice (requests of the job in the database)" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${JOB}'" | tr -d '[:space:]')" 12

wrong=""
i=0
for request in $(jq --raw-output '.items[].request_id' <<< "${ITEMS}"); do
    i=$((i + 1))
    n="$(printf '%02d' "${i}")"
    call GET "/v1/results/${request}"
    if [ "$(jq --arg m "marker-k${n}" '.state == "finished" and .outcome == "ok" and ((.dom_html // "") | contains($m))' <<< "${BODY}" 2> /dev/null)" != true ]; then
        wrong="${wrong} k${n}:HTTP-${STATUS}:$(value '"\(.state)/\(.outcome)/\(.reason)"')"
    fi
done
equal "every item's result is there and holds its own page" "${wrong:- none wrong}" " none wrong"

AT_END="$(rows_json "$(rows)")"
equal "an item that was over at the kill kept its request and its end" \
    "$(jq --compact-output "${P} [.[] | select(over)]" <<< "${AT_KILL}")" \
    "$(jq --compact-output --argjson k "${AT_KILL}" "${P} [\$k[] | select(over) | .seq] as \$s | [.[] | select(.seq as \$q | any(\$s[]; . == \$q))]" <<< "${AT_END}")"
equal "an item under way at the kill kept its request" \
    "$(jq --compact-output '[.[] | select(.request != "-") | [.seq, .request]]' <<< "${AT_KILL}")" \
    "$(jq --compact-output --argjson k "${AT_KILL}" '[$k[] | select(.request != "-") | .seq] as $s | [.[] | select(.seq as $q | any($s[]; . == $q)) | [.seq, .request]]' <<< "${AT_END}")"

# --- the site's side ------------------------------------------------------

counts() { # <log>: {path: how often} of the batch's pages
    jq --compact-output '[.[] | select(.url | startswith("/k"))] | group_by(.url) | map({key: .[0].url, value: length}) | from_entries' <<< "$1"
}
LOG="$(seen)"
C="$(counts "${LOG}")"
note "asked for, per page: ${C}"
note "attempts (seq|n|engine|persona|outcome|reason|began|ended):"
attempts | sed 's/^/     | /'
check "all 12 pages were asked for" 'length == 12' "${C}"
check "only pages under way at the kill were asked twice" \
    "[to_entries[] | select(.value > 1) | .key] - ${UNDER} == []" "${C}"
check "no page was asked for three times" '[.[] | select(. > 2)] == []' "${C}"
check "a page over at the kill was asked for once" "[${OVER}[] as \$p | .[\$p] | select(. != 1)] == []" "${C}"
check "a page not yet answered at the kill was asked for again (twice in all)" "[${UNANSWERED}[] as \$p | .[\$p] | select(. != 2)] == []" "${C}"
PROXIES="$(printf '%s\n' "$(address proxy-a)" "$(address proxy-b)" "$(address proxy-c)" | jq --raw-input . | jq --slurp --compact-output .)"
check "every page was asked for through a proxy, never from Kage itself" "[.[].from] - ${PROXIES} == []" "${LOG}"
FIRST="$(jq --argjson s "${STARTED}" '[.[] | select((.url | startswith("/k")) and .at >= $s) | .at] | min // 0' <<< "${LOG}")"
if [ "${FIRST}" -gt 0 ]; then
    note "the first page after the restart was asked for $((FIRST - READY)) s after ready, $((FIRST - KILLED)) s after the kill"
    equal "the first page is asked for within 150 s of ready (the lease of 1 min, then taken up again)" \
        "$([ $((FIRST - READY)) -le 150 ] && echo yes || echo "after $((FIRST - READY)) s")" yes
else
    fail "a page was asked for after the restart" "none was"
fi

# --- the personas of the old server's browsers ----------------------------

# Every exit (each proxy has one persona) that was read through before the
# kill reads again. Three pages at once on three free sites take all three.
BEFORE="$(jq --compact-output '[.[].from] | unique' <<< "${LOG_AT_KILL}")"
missing() { jq --compact-output --argjson s "${STARTED}" --argjson b "${BEFORE}" '$b - [.[] | select(.at >= $s) | .from]' <<< "$(seen)"; }
round=0
while [ "$(missing)" != '[]' ] && [ $(($(date -u +%s) - READY)) -lt 600 ]; do
    round=$((round + 1))
    for site in d e f; do
        (
            fetch "http://page-${site}.test:8091/m?r=${round}" 3
            echo "${STATUS} $(value '"\(.state // "-")/\(.outcome // "-")/\(.reason // "-")"')" > "${OUT}/round-${round}-${site}"
        ) &
    done
    wait
    note "round ${round} of three fetches: $(cat "${OUT}/round-${round}-d" "${OUT}/round-${round}-e" "${OUT}/round-${round}-f" | tr '\n' ' ')"
done
LOG="$(seen)"
for one in proxy-a proxy-b proxy-c; do
    ip="$(address "${one}")"
    when="$(jq --arg ip "${ip}" --argjson s "${STARTED}" '[.[] | select(.from == $ip and .at >= $s) | .at] | min // 0' <<< "${LOG}")"
    had="$(jq --arg ip "${ip}" --argjson under "${UNDER}" '[.[] | select(.from == $ip and (.url as $u | any($under[]; . == $u))) | .url] | unique | join(" ")' <<< "${LOG_AT_KILL}")"
    if [ "${when}" -gt 0 ]; then
        note "${one}: first page after the restart $((when - READY)) s after ready (under way through it at the kill: ${had})"
    else
        note "${one}: no page since the restart (under way through it at the kill: ${had})"
    fi
done
equal "every persona that read before the kill reads again within 10 min of ready (the sidecar's idle close is 6)" "$(missing)" '[]'

fetch "http://page-d.test:8091/pre" 3
check "an ordinary fetch works afterwards" '.outcome == "ok"'

# --- the webhook, and a last look at the site -----------------------------

completed() {
    hooks_seen | jq --compact-output --arg j "${JOB}" '[.[] | select(.body.job.id == $j and (.event == "job.completed" or .event == "job.failed"))]'
}
for _ in $(seq 1 60); do
    if [ "$(completed | jq 'any(.[]; .answered == 204)')" = true ]; then break; fi
    sleep 2
done
HOOKED="$(completed)"
check "the end of the job reached the receiver once: one job.completed, signed, 12 of 12" \
    'length >= 1 and all(.[]; .verified and .event == "job.completed" and .body.job.state == "succeeded" and .body.job.items.succeeded == 12) and ([.[].delivery] | unique | length) == 1 and ([.[] | select(.answered == 204)] | length) == 1' \
    "$(jq --compact-output '[.[] | {event, delivery, verified, answered, body: {job: {state: .body.job.state, items: .body.job.items}}}]' <<< "${HOOKED}")"
equal "a browser the old server left open asked for no page later on (counts as before)" "$(counts "$(seen)")" "${C}"
note "Kage's log lines with context_busy or context_conflict: $(klog kage | grep --count --extended-regexp 'context_busy|context_conflict')"
klog kage | grep --extended-regexp 'context_busy|context_conflict' | head -n 6 | cut -c 1-500 | sed 's/^/     | /'

if [ -f "${OUT}/.failed" ]; then evidence; fi
finish
