#!/usr/bin/env bash
# try: a sidecar is killed under a flow that only reads, per engine: run again by another persona, one run's steps, what the site was asked
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# The page of a name: tall enough to scroll, with the element the flow waits for.
document() {
    printf '<!doctype html><meta charset="utf-8"><title>%s</title><h1>%s</h1>' "$1" "$1"
    local i
    for i in $(seq 1 60); do printf '<p>Line %s of a page that is there to be read and scrolled through.</p>' "$i"; done
    printf '<p id="end">the end</p>'
}
# visits <path> <name>: every request for the path gets a page with the next number.
visits() {
    local n
    page "$(for n in 1 2 3 4 5 6 7 8; do jq --null-input --arg body "$(document "$2 visit-$n")" '{body: $body}'; done |
        jq --slurp --compact-output --arg path "$1" '{path: $path, times: .}')"
}
programme() { # <prefix>
    visits "/$1-one" page-one && visits "/$1-two" page-two && visits "/$1-hold" page-hold
}
# flow <engine> <site> <prefix> <how long the third page is held, ms>
flow() {
    jq --null-input --compact-output --arg engine "$1" --arg base "$2" --arg p "$3" --argjson ms "$4" '{
        type: "flow", level: 3, timeout_ms: 150000, persona: {engines: [$engine]}, behavior: {dwell_ms: 3000},
        actions: [
            {action: "goto", url: "\($base)/\($p)-one"},
            {action: "scroll", depth: 0.6},
            {action: "extract"},
            {action: "goto", url: "\($base)/\($p)-two"},
            {action: "back"},
            {action: "wait_for", url: "**/\($p)-one"},
            {action: "goto", url: "\($base)/\($p)-hold"},
            {action: "wait_for", ms: $ms},
            {action: "wait_for", selector: "#end"},
            {action: "extract"}
        ]}'
}
brief_items() { jq --compact-output '.items[] | {seq, state, action: .step.action, ok: .step.ok, step_error: .step.error, error, request_id}' <<< "$1" 2> /dev/null; }
brief_attempts() { jq --compact-output '.attempts[] | {n, engine, persona, outcome, reason, status, total_ms}' <<< "$1" 2> /dev/null; }

# What one needs to judge a part that did not hold.
evidence() { # <engine>
    echo "     ----- evidence, $1 -----"
    if [ -n "${JOB:-}" ]; then
        call GET "/v1/jobs/${JOB}"
        note "job: ${BODY}" | head -c 2000
        echo
        call GET "/v1/jobs/${JOB}/items?results=false"
        brief_items "${BODY}" | sed 's/^/     | /'
        sql "SELECT n, engine, outcome, reason, started_at, finished_at FROM attempts WHERE request_id IN (SELECT id FROM requests WHERE job_id = '${JOB}') ORDER BY started_at" | sed 's/^/     | /'
    fi
    echo "     ----- kage, warnings and errors"
    klog kage | grep --extended-regexp 'WARN|ERROR|"warn"|"error"' | tail -n 30 | cut -c 1-600
    echo "     ----- browser-$1, the last lines"
    klog "browser-$1" | tail -n 30 | cut -c 1-600
}

# counted <what> <query> <wanted>: a count from the database. The rows expected
# come from how results are stored, not from the public documents.
counted() {
    local got
    got="$(sql "$2" | tr -d '[:space:]')"
    if [ -z "${got}" ]; then note "no answer from the database: $1"; return; fi
    equal "$1" "${got}" "$3"
}

# Three personas fill the sidecar's default of three contexts, no more.
part() { # <engine> <site of the killed flow> <of the ordinary one> <of the page afterwards>
    local engine="$1" site="$2" plain="$3" later="$4" p="$1" sidecar="browser-$1" count before state begun
    local job_body items result final first second log
    JOB=''

    count="$(cli persona list --json | jq --arg engine "${engine}" '[.personas[] | select(.ready and .engine == $engine)] | length')"
    note "${engine}: ${count} ready personas of this engine"
    if [ "${count:-0}" -lt 2 ]; then not_met "${engine}: a second persona of the engine to run the flow again"; return; fi

    programme "${p}-plain" && programme "${p}" || return

    echo "==> ${engine}: the ordinary case, nothing dies"
    job "$(flow "${engine}" "${plain}" "${p}-plain" 1000)"
    if [ -z "${JOB}" ]; then fail "${engine}: the ordinary flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 400
    check "${engine}: the ordinary flow ends well, 11 of 11 items" '.state == "succeeded" and .items.total == 11 and .items.succeeded == 11'
    [ "${HELD}" = true ] || return

    echo "==> ${engine}: the sidecar is killed while the flow is on its third page"
    job "$(flow "${engine}" "${site}" "${p}" 20000)"
    if [ -z "${JOB}" ]; then fail "${engine}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    at_hold() { [ "$(asked "/${p}-hold")" -ge 1 ]; }
    until_true 150 "${engine}: the site was asked for the third page" at_hold
    [ "${HELD}" = true ] || return
    call GET "/v1/jobs/${JOB}"
    state="$(value .state)"
    before="$(restarts "${sidecar}")"
    begun="${SECONDS}"
    crash "${sidecar}"
    if [ "${state}" != running ]; then not_met "${engine}: the flow was under way at the kill (the job was ${state})"; return; fi
    restarted() { [ "$(restarts "${sidecar}")" -gt "${before}" ] && healthy "${sidecar}"; }
    until_true 150 "${engine}: the sidecar died, was started again and is healthy" restarted
    [ "${HELD}" = true ] || return
    note "${engine}: healthy $((SECONDS - begun)) s after the kill"

    job_end "${JOB}" 500
    [ "${HELD}" = true ] || return
    job_body="${BODY}"
    note "${engine}: the job ended $((SECONDS - begun)) s after the kill"
    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    final="$(value '.items[-1].request_id // empty' "${items}")"
    if [ -z "${final}" ]; then fail "${engine}: the last item names the flow's request" "${job_body}"$'\n'"$(brief_items "${items}")"; return; fi
    call GET "/v1/results/${final}"
    result="${BODY}"
    brief_attempts "${result}" | sed "s/^/     ${engine} attempt: /"
    sql "SELECT n, outcome, reason, round(extract(epoch FROM started_at - lag(finished_at) OVER (ORDER BY n))::numeric, 1) FROM attempts WHERE request_id = '${final}' ORDER BY n" |
        sed "s/^/     ${engine} attempt n|outcome|reason|seconds since the one before: /"
    if [ "$(value '(.attempts | length) == 1 and .outcome == "ok"' "${result}")" = true ]; then
        not_met "${engine}: the kill cut the run (one attempt, ok)"
        return
    fi

    # --- it is run again and ends well
    check "${engine}: the job succeeded, 11 of 11 items" '.state == "succeeded" and .items.total == 11 and .items.succeeded == 11' "${job_body}"
    check "${engine}: the result is ok and has no reason (not flow_acted)" '.outcome == "ok" and .reason == null' "${result}"
    check "${engine}: two or three attempts, the cut one not ok, the last ok" \
        '(.attempts | length) >= 2 and (.attempts | length) <= 3 and .attempts[0].outcome != "ok" and .attempts[-1].outcome == "ok"' "${result}"
    check "${engine}: the run that ended is another persona's than the cut one" \
        '.attempts[0].persona != null and .attempts[-1].persona != null and .attempts[0].persona != .attempts[-1].persona' "${result}"

    # --- one run's steps, not two
    check "${engine}: the items are the ten steps in order and one final, each once" \
        '[.items[].seq] == [range(11)] and [.items[].step.action] == ["goto","scroll","extract","goto","back","wait_for","goto","wait_for","wait_for","extract","final"] and .next_cursor == null' "${items}"
    check "${engine}: every step ran and succeeded" \
        '[.items[0:10][] | .step.ok] == [range(10) | true] and all(.items[]; .state == "succeeded")' "${items}"
    check "${engine}: only the two captures and the final item name a result, each another" \
        '[.items[] | select(.request_id != null) | .seq] == [2, 9, 10] and ([.items[].request_id | values] | unique | length) == 3' "${items}"
    counted "${engine}: the job has three stored requests (the flow and two captures), none of the cut run" \
        "$(sql "SELECT count(*) FROM requests WHERE job_id = '${JOB}'" | tr -d '[:space:]')" 3
    counted "${engine}: and three stored results" \
        "$(sql "SELECT count(*) FROM results r JOIN requests q ON q.id = r.request_id WHERE q.job_id = '${JOB}'" | tr -d '[:space:]')" 3
    counted "${engine}: nothing is marked as acted" \
        "$(sql "SELECT count(*) FROM requests WHERE job_id = '${JOB}' AND acted_at IS NOT NULL" | tr -d '[:space:]')" 0

    first="$(value '.items[2].request_id // empty' "${items}")"
    second="$(value '.items[9].request_id // empty' "${items}")"
    call GET "/v1/results/${first}"
    check "${engine}: the first capture is page one as a later visit than the cut run's got it" \
        '(.dom_html | contains("page-one visit-")) and (.dom_html | contains("page-one visit-1<") | not)'
    call GET "/v1/results/${second}"
    check "${engine}: the second capture is the third page of the second run" '.dom_html | contains("page-hold visit-2<")'
    check "${engine}: the page the flow ended on is the third page of the second run" \
        "(.final_url | endswith(\"/${p}-hold\")) and (.dom_html | contains(\"page-hold visit-2<\"))" "${result}"

    # --- the site's side
    log="$(pages_seen)"
    jq --raw-output --arg start "/${p}-" '.[] | select(.url | startswith($start)) | "\(.at) \(.url) from \(.from)"' <<< "${log}" | sed 's/^/     site: /'
    equal "${engine}: page two was asked once by each of the two runs" "$(asked "/${p}-two" "${log}")" 2
    equal "${engine}: the third page was asked once by each of the two runs" "$(asked "/${p}-hold" "${log}")" 2
    check "${engine}: page one was asked two to four times (once or twice a run: back may ask)" \
        "([.[] | select(.url == \"/${p}-one\")] | length) as \$n | \$n >= 2 and \$n <= 4" "${log}"
    check "${engine}: the two runs came to the third page from two addresses" \
        "[.[] | select(.url == \"/${p}-hold\") | .from] | unique | length == 2" "${log}"

    # --- the sidecar serves again
    page "$(jq --null-input --compact-output --arg path "/${p}-after" --arg body "$(document after)" '{path: $path, body: $body}')"
    fetch "${later}/${p}-after" 3 "\"persona\":{\"engines\":[\"${engine}\"]}"
    check "${engine}: a page is read through the new sidecar" '.outcome == "ok"'
    equal "${engine}: and the site was asked for it" "$([ "$(asked "/${p}-after")" -ge 1 ] && echo yes)" yes
}

run_part() { # <engine> <three sites>
    local had=$((_failed + _unmet))
    part "$@"
    if [ $((_failed + _unmet)) -gt "${had}" ]; then evidence "$1"; fi
}

# A world of one engine each: three personas, so that another of the same
# engine is there to run the flow again.
WORLD=c
up 'KAGE__PERSONAS__MIX=[{engine="chromium",os="linux",weight=100}]' || exit 3
run_part chromium http://page-a.test:8091 http://page-c.test:8091 http://page-d.test:8091
stack down "${WORLD}" > /dev/null 2>&1

WORLD=f
up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3
run_part firefox http://page-b.test:8091 http://page-e.test:8091 http://page-f.test:8091

finish
