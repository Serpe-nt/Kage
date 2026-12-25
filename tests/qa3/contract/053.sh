#!/usr/bin/env bash
# try: docker stop of kage under a flow that has clicked, both engines: waited for, killed mid-wait, cut at wind_down; one POST each
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

ENGINES='chromium firefox'
declare -A FLOW=()
ITEMS='' MIDDLE=0 MET=1 KID='' CODE='' STOP_S=0

# program <prefix>: a form that POSTs, the page that answers it, the page the
# flow goes to after its wait, and one for a later fetch. Eight seconds after
# its load the answering page asks for .../still-here: the site's own word that
# the click is over and the flow is in its long wait.
program() {
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/form", body: ("<!doctype html><title>Order</title><h1>Order a lamp</h1><p>Write what you would like to have, then send the form with the button below.</p><form method=\"post\" action=\"/" + $p + "/sent\"><p><input id=\"q\" name=\"q\" type=\"text\"></p><p><button id=\"send\" type=\"submit\">Send the order</button></p></form>")}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/sent", body: ("<!doctype html><title>Sent</title><h1>Your order has arrived</h1><p>Thank you. We have written it down and will answer in a few days.</p><script>setTimeout(function(){fetch(\"/" + $p + "/still-here\")},8000)</script>")}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/still-here", body: "yes"}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/after", body: "<!doctype html><title>After</title><h1>After the order</h1><p>This page is read once the flow has waited.</p>"}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/next", body: "<!doctype html><title>Next</title><h1>Another day</h1><p>A page somebody reads later, with some words on it.</p>"}')"
}

# hits <METHOD> <path>: how often the responder was asked so.
hits() { jq --arg m "$1" --arg p "$2" '[.[] | select(.method == $m and .url == $p)] | length' <<< "$(pages_seen)"; }
seen() { [ "$(hits "$1" "$2")" -ge 1 ]; }
# site_of <part> <engine>: a site of its own for each flow.
site_of() {
    case "$1-$2" in
    a-chromium) echo http://page-a.test:8091 ;;
    a-firefox) echo http://page-b.test:8091 ;;
    b-chromium) echo http://page-c.test:8091 ;;
    b-firefox) echo http://page-d.test:8091 ;;
    c-chromium) echo http://page-e.test:8091 ;;
    c-firefox) echo http://page-f.test:8091 ;;
    esac
}
contexts() { dc exec -T "browser-$1" node dist/healthcheck.js 2> /dev/null | jq -r '.contexts_in_use' 2> /dev/null; }

items_of() { call GET "/v1/jobs/$1/items"; ITEMS="${BODY}"; }
table() { jq -r '.items[] | "\(.seq) \(.step.action) state=\(.state) outcome=\(.outcome) ok=\(.step.ok) error=\(.error)"' <<< "${ITEMS}" 2> /dev/null; }

dump() {
    local engine
    echo "----- the site was asked"; jq -r '.[] | "\(.at) \(.method) \(.host)\(.url)"' <<< "$(pages_seen)" | tail -n 40
    echo "----- kage"; klog kage | grep -E '"(WARN|ERROR)"| WARN | ERROR |flow|stops|cut' | tail -n 40
    echo "----- kage, last"; klog kage | tail -n 15
    for engine in ${ENGINES}; do
        echo "----- browser-${engine}"; klog "browser-${engine}" | tail -n 20
    done
}

# begin <part>: a flow per engine, and waits until both are in their wait.
begin() {
    local part="$1" engine p site
    for engine in ${ENGINES}; do
        p="${part}-${engine}"
        site="$(site_of "${part}" "${engine}")"
        program "${p}"
        job "$(jq -nc --arg site "${site}" --arg p "${p}" --arg engine "${engine}" --arg url "${HOOKS}/053-${p}" --arg secret "${HOOK_SECRET}" '
          {type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {dwell_ms: 2000}, timeout_ms: 180000,
           webhook: {url: $url, secret: $secret},
           actions: [{action: "goto", url: "\($site)/\($p)/form"},
                     {action: "type", selector: "#q", text: "lamp"},
                     {action: "click", selector: "#send"},
                     {action: "wait_for", ms: 45000, timeout_ms: 90000},
                     {action: "goto", url: "\($site)/\($p)/after"}]}')"
        must expect 201 "${part} ${engine}: the flow is taken"
        FLOW[${engine}]="${JOB}"
    done
    both_wait() { seen GET "/$1-chromium/still-here" && seen GET "/$1-firefox/still-here"; }
    until_true 150 "${part}: both flows clicked and wait on the answering page" both_wait "${part}"
    MIDDLE="${SECONDS}" MET=1
    [ "${HELD}" = true ] || MET=0
    for engine in ${ENGINES}; do
        call GET "/v1/jobs/${FLOW[${engine}]}"
        if [ "$(value .state)" != running ] || [ "$(hits GET "/${part}-${engine}/after")" -ne 0 ]; then
            not_met "${part} ${engine}: the flow was not in its wait at the stop (job ${BODY:0:400})"
            MET=0
        fi
        equal "${part} ${engine}: the sidecar counts an open context while the flow waits" "$([ "$(contexts "${engine}")" -ge 1 ] 2> /dev/null && echo yes || echo "$(contexts "${engine}")")" yes
    done
    if [ "${MET}" -eq 0 ]; then
        for engine in ${ENGINES}; do items_of "${FLOW[${engine}]}"; table; done
        dump
        finish
    fi
    for engine in ${ENGINES}; do
        equal "${part} ${engine}: one POST before the stop" "$(hits POST "/${part}-${engine}/sent")" 1
    done
}

is_stopping() { CALL_LIMIT=3 call GET /readyz '' ''; [ "${STATUS}" = 503 ] && [ "$(value .status)" = stopping ]; }

# stop_kage <what> <ready|-> [docker stop options]: as an operator does it.
# Leaves CODE and STOP_S. With `ready`, /readyz is asked while it stops.
stop_kage() {
    local what="$1" ask="$2" from pid said=''
    shift 2
    KID="$(_container kage)"
    from="${SECONDS}"
    docker stop "$@" "${KID}" > "${OUT}/stop.out" 2>&1 &
    pid=$!
    if [ "${ask}" = ready ]; then
        while kill -0 "${pid}" 2> /dev/null; do
            if is_stopping; then said=yes; break; fi
            sleep 1
        done
        equal "${what}: /readyz answers 503 stopping while the server stops" "${said:-no, last: HTTP ${STATUS} ${BODY:0:300}}" yes
    fi
    wait "${pid}" || _bench "docker stop of kage failed: $(cat "${OUT}/stop.out")"
    STOP_S=$((SECONDS - from))
    CODE="$(docker inspect --format '{{.State.ExitCode}}' "${KID}")"
    note "${what}: docker stop took ${STOP_S} s, exit code ${CODE}"
    equal "${what}: kage is not running" "$(docker inspect --format '{{.State.Running}}' "${KID}")" false
}

start_kage() {
    svc start kage > /dev/null 2>&1
    must ready 180
}

# reads <part> <engine>: somebody reads a page of the same site, at once.
reads() {
    local part="$1" engine="$2"
    fetch "$(site_of "${part}" "${engine}")/${part}-${engine}/next" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":120000,\"cache_ttl_s\":0"
    check "${part} ${engine}: after the start a level 3 fetch of this engine succeeds" '.outcome == "ok"'
    check "${part} ${engine}: none of its attempts was refused context_busy" '[.attempts[].reason] | all(. != "context_busy")'
    note "${part} ${engine}: that fetch took ${TOOK} s, attempts $(value '[.attempts[] | {n, outcome, reason, persona}] | tostring')"
}

# webhook_told <part> <engine> <state>: one end event, signed, with that state.
webhook_told() {
    local part="$1" engine="$2" state="$3" id="${FLOW[$2]}" got
    told() { jq -e --arg id "$1" 'any(.[]; .body.job.id == $id and .event != "job.progress" and .answered == 204)' <<< "$(hooks_seen)"; }
    until_true 120 "${part} ${engine}: the receiver has the end of the job" told "${id}"
    got="$(jq -c --arg id "${id}" '[.[] | select(.body.job.id == $id and .event != "job.progress")]' <<< "$(hooks_seen)")"
    check "${part} ${engine}: one end event (by its delivery id), signed, with the job's state" \
        "length > 0 and ([.[].delivery] | unique | length) == 1 and all(.[]; .verified and .body.job.state == \"${state}\")" "${got}"
}

db_attempts() { sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '$1'"; }

# result_of_flow: the stored result of the flow's own request, into BODY.
result_of_flow() {
    local rid
    rid="$(jq -r '.items[-1].request_id // empty' <<< "${ITEMS}")"
    call GET "/v1/results/${rid}"
}

# acted <part> <engine> <cut|killed>: how a flow that had clicked has ended.
acted() {
    local part="$1" engine="$2" how="$3" p="$1-$2" id="${FLOW[$2]}" state
    job_end "${id}" 240
    call GET "/v1/jobs/${id}"
    local ended="${BODY}"
    state="$(value .state)"
    items_of "${id}"
    table | sed 's/^/     /'
    check "${part} ${engine}: the job ended by itself, failed or partial" \
        '(.items.succeeded == 0 and .state == "failed") or (.items.succeeded > 0 and .state == "partial")' "${ended}"
    check "${part} ${engine}: six items, none pending" '.items.total == 6 and .items.pending == 0' "${ended}"
    check "${part} ${engine}: the click, which sent the form, is not said to be not_run" \
        '.items[2].error != "not_run" and .items[2].step.error != "not_run"' "${ITEMS}"
    check "${part} ${engine}: neither the cut wait nor the goto after it is reported succeeded" \
        '.items[3].state != "succeeded" and .items[4].state != "succeeded" and .items[3].step.ok != true and .items[4].step.ok != true' "${ITEMS}"
    check "${part} ${engine}: the last item is provider_error, flow_acted" \
        '.items[-1].state == "failed" and .items[-1].outcome == "provider_error" and .items[-1].error == "flow_acted"' "${ITEMS}"
    result_of_flow
    expect 200 "${part} ${engine}: the result of the flow's request is there"
    check "${part} ${engine}: it says finished, provider_error, flow_acted" \
        '.state == "finished" and .outcome == "provider_error" and .reason == "flow_acted"'
    note "${part} ${engine}: attempts $(value '[.attempts[] | {n, outcome, reason}] | tostring')"
    if [ "${how}" = cut ]; then
        check "${part} ${engine}: one attempt, written down as cut: provider_error, interrupted" \
            '(.attempts | length) == 1 and .attempts[0].outcome == "provider_error" and .attempts[0].reason == "interrupted"'
        equal "${part} ${engine}: the database has one attempt" "$(db_attempts "${id}")" 1
    else
        check "${part} ${engine}: at most one attempt" '(.attempts | length) <= 1'
        equal "${part} ${engine}: the database has at most one attempt" "$([ "$(db_attempts "${id}")" -le 1 ] && echo yes || db_attempts "${id}")" yes
    fi
    webhook_told "${part}" "${engine}" "${state}"
    equal "${part} ${engine}: one POST" "$(hits POST "/${p}/sent")" 1
}

# nothing_more <part>: past the sidecar's wait of 45 s, what did the site get?
# An absence can only be waited out.
nothing_more() {
    local part="$1" engine p rest
    rest=$((MIDDLE + 70 - SECONDS))
    if [ "${rest}" -gt 0 ]; then sleep "${rest}"; fi
    for engine in ${ENGINES}; do
        p="${part}-${engine}"
        equal "${part} ${engine}: 70 s on, still ONE POST" "$(hits POST "/${p}/sent")" 1
        equal "${part} ${engine}: the form was asked for once" "$(hits GET "/${p}/form")" 1
        equal "${part} ${engine}: the goto after the wait was never begun" "$(hits GET "/${p}/after")" 0
        equal "${part} ${engine}: what was typed arrived" \
            "$(jq -r --arg u "/${p}/sent" '[.[] | select(.method == "POST" and .url == $u) | .body] | first' <<< "$(pages_seen)")" "q=lamp"
    done
}

# --- 0. the ordinary case --------------------------------------------------

echo "==> the flow with nobody stopping anything"
for engine in ${ENGINES}; do
    p="o-${engine}"
    program "${p}"
    site="$(site_of a "${engine}")"
    job "$(jq -nc --arg site "${site}" --arg p "${p}" --arg engine "${engine}" '
      {type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {dwell_ms: 2000}, timeout_ms: 180000,
       actions: [{action: "goto", url: "\($site)/\($p)/form"},
                 {action: "type", selector: "#q", text: "lamp"},
                 {action: "click", selector: "#send"},
                 {action: "wait_for", ms: 2000},
                 {action: "goto", url: "\($site)/\($p)/after"}]}')"
    must expect 201 "0 ${engine}: the flow is taken"
    job_end "${JOB}" 200
    must check "0 ${engine}: it succeeded, all six items" '.state == "succeeded" and .items.succeeded == 6'
    must equal "0 ${engine}: one POST" "$(hits POST "/${p}/sent")" 1
done

# --- A. docker stop, as shipped --------------------------------------------

echo "==> A: docker stop with the shipped wind_down: the flows are waited for"
failed_before="${_failed}"
equal "A: the container is given 200 s to stop (stop_grace_period)" \
    "$(docker inspect --format '{{.Config.StopTimeout}}' "$(_container kage)")" 200
begin a
stop_kage A ready
equal "A: Docker did not have to kill it" "$([ "${CODE}" != 137 ] && echo yes || echo "exit ${CODE}")" yes
for engine in ${ENGINES}; do
    equal "A ${engine}: the flow went on to its last goto before the server left" "$(hits GET "/a-${engine}/after")" 1
    equal "A ${engine}: no context left in the sidecar once the server is gone" "$(contexts "${engine}")" 0
done
start_kage
for engine in ${ENGINES}; do
    job_end "${FLOW[${engine}]}" 120
    check "A ${engine}: the job succeeded, all six items" '.state == "succeeded" and .items.succeeded == 6'
    state="$(value .state)"
    items_of "${FLOW[${engine}]}"
    table | sed 's/^/     /'
    result_of_flow
    check "A ${engine}: one attempt, ok, no reason" \
        '.outcome == "ok" and .reason == null and (.attempts | length) == 1 and .attempts[0].outcome == "ok" and .attempts[0].reason == null'
    check "A ${engine}: it ended on the page after the wait" ".final_url | endswith(\"/a-${engine}/after\")"
    webhook_told a "${engine}" "${state}"
    equal "A ${engine}: one POST" "$(hits POST "/a-${engine}/sent")" 1
    equal "A ${engine}: the form was asked for once" "$(hits GET "/a-${engine}/form")" 1
    equal "A ${engine}: the page after the wait was asked for once" "$(hits GET "/a-${engine}/after")" 1
    reads a "${engine}"
done
[ "${_failed}" -eq "${failed_before}" ] || dump

# --- B. docker stop -t 5: Docker kills it in the middle of its wind-down ----

echo "==> B: docker stop -t 5: the server is killed while it waits for the flows"
failed_before="${_failed}"
begin b
stop_kage B - -t 5
equal "B: Docker had to kill it (the middle of the wind-down was met)" "${CODE}" 137
for engine in ${ENGINES}; do
    note "B ${engine}: contexts_in_use with the server gone: $(contexts "${engine}")"
done
start_kage
for engine in ${ENGINES}; do reads b "${engine}"; done
for engine in ${ENGINES}; do acted b "${engine}" killed; done
nothing_more b
[ "${_failed}" -eq "${failed_before}" ] || dump

# --- C. a wind_down shorter than the flow's wait ----------------------------

echo "==> C: jobs.wind_down 5 s: the flows are cut"
failed_before="${_failed}"
setting KAGE__JOBS__WIND_DOWN=5s
recreate kage > /dev/null 2>&1
must ready 180
begin c
stop_kage C ready
equal "C: Docker did not have to kill it" "$([ "${CODE}" != 137 ] && echo yes || echo "exit ${CODE}")" yes
for engine in ${ENGINES}; do
    note "C ${engine}: contexts_in_use with the server gone: $(contexts "${engine}")"
done
note "C: kage said: $(klog kage | grep -E 'the server stops|were cut|was cut|cut' | tail -n 4 | cut -c 1-400)"
start_kage
for engine in ${ENGINES}; do reads c "${engine}"; done
for engine in ${ENGINES}; do acted c "${engine}" cut; done
nothing_more c
[ "${_failed}" -eq "${failed_before}" ] || dump

finish
