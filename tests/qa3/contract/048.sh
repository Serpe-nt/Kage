#!/usr/bin/env bash
# try: a flow that sent a form loses its sidecar in a wait: one POST, one attempt, flow_acted, never run again
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# program <prefix>: a page with a form that POSTs, and the page that answers it.
# Eight seconds after its load the answering page asks for .../still-here: the
# site's own word that the click is over and the flow is in its long wait.
program() {
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/form", body: ("<!doctype html><title>Order</title><h1>Order a lamp</h1><p>Write what you would like to have, then send the form with the button below.</p><form method=\"post\" action=\"/" + $p + "/sent\"><p><input id=\"q\" name=\"q\" type=\"text\"></p><p><button id=\"send\" type=\"submit\">Send the order</button></p></form>")}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/sent", body: ("<!doctype html><title>Sent</title><h1>Your order has arrived</h1><p>Thank you. We have written it down and will answer in a few days.</p><script>setTimeout(function(){fetch(\"/" + $p + "/still-here\")},8000)</script>")}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/still-here", body: "yes"}')"
}

# hits <METHOD> <path>: how often the responder was asked so.
hits() { jq --arg m "$1" --arg p "$2" '[.[] | select(.method == $m and .url == $p)] | length' <<< "$(pages_seen)"; }
seen() { [ "$(hits "$1" "$2")" -ge 1 ]; }

# flow_json <site> <prefix> <engine> <wait ms> [webhook 1]
flow_json() {
    jq -nc --arg site "$1" --arg p "$2" --arg engine "$3" --argjson ms "$4" --arg hook "${5:-}" \
        --arg url "${HOOKS}/$2" --arg secret "${HOOK_SECRET}" '
      {type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {dwell_ms: 2000}, timeout_ms: 180000,
       actions: [{action: "goto", url: "\($site)/\($p)/form"},
                 {action: "type", selector: "#q", text: "lamp"},
                 {action: "click", selector: "#send"},
                 {action: "wait_for", ms: $ms, timeout_ms: 90000}]}
      + (if $hook == "" then {} else {webhook: {url: $url, secret: $secret}} end)'
}

# items_of <job>: leaves ITEMS, the answer to the job's items.
ITEMS=''
items_of() { call GET "/v1/jobs/$1/items"; ITEMS="${BODY}"; }
table() { jq -r '.items[] | "\(.seq) \(.step.action) state=\(.state) outcome=\(.outcome) ok=\(.step.ok) error=\(.error)"' <<< "${ITEMS}" 2> /dev/null; }

dump() { # <browser service>
    echo "----- items"; table
    echo "----- items, whole"; head -c 4000 <<< "${ITEMS}"; echo
    echo "----- the site was asked"; jq -r '.[] | "\(.at) \(.method) \(.host)\(.url)"' <<< "$(pages_seen)" | tail -n 30
    echo "----- kage"; klog kage | grep -E '"(WARN|ERROR)"| WARN | ERROR |flow' | tail -n 30
    echo "----- kage, last"; klog kage | tail -n 15
    echo "----- $1"; klog "$1" | tail -n 25
}

# --- 1. the ordinary case -------------------------------------------------

# A site of its own for each, so that none waits for another one's visitor.
for one in chromium:page-a.test firefox:page-e.test; do
    engine="${one%%:*}"
    echo "==> the form flow, nothing dies (${engine})"
    program "o-${engine}"
    job "$(flow_json "http://${one#*:}:8091" "o-${engine}" "${engine}" 2000)"
    must expect 201 "${engine}: the flow is taken"
    job_end "${JOB}" 200
    must check "${engine}: it succeeded, all five items" '.state == "succeeded" and .items.succeeded == 5'
    items_of "${JOB}"
    must equal "${engine}: one POST" "$(hits POST "/o-${engine}/sent")" 1
    check "${engine}: it ended on the answering page" ".items[-1].result.final_url | endswith(\"/o-${engine}/sent\")" "${ITEMS}"
done

# back <service> <restarts before>: it died, was started again and is healthy.
back() { [ "$(restarts "$1")" -gt "$2" ] && healthy "$1"; }

# --- 2. a flow that only reads loses its sidecar --------------------------

echo "==> a flow that only reads, its sidecar dies in the wait"
program r
job "$(jq -nc '{type: "flow", level: 3, persona: {engines: ["chromium"]}, behavior: {dwell_ms: 2000}, timeout_ms: 180000,
    actions: [{action: "goto", url: "http://page-b.test:8091/r/sent"}, {action: "wait_for", ms: 45000, timeout_ms: 90000}]}')"
expect 201 "read only: the flow is taken"
READ="${JOB}"
until_true 90 "read only: the page has been open 8 s" seen GET /r/still-here
if [ "${HELD}" = true ]; then
    before="$(restarts browser-chromium)"
    call GET "/v1/jobs/${READ}"
    if [ "$(value .state)" = running ]; then
        crash browser-chromium
        until_true 120 "read only: the sidecar died and is healthy again" back browser-chromium "${before}"
        job_end "${READ}" 280
        check "read only: it was run again and succeeded" '.state == "succeeded"'
        equal "read only: the site was asked twice or more" "$([ "$(hits GET /r/sent)" -ge 2 ] && echo yes || echo "$(hits GET /r/sent)")" yes
        items_of "${READ}"
        check "read only: not ended as flow_acted" '.items[-1].result.reason != "flow_acted" and (.items[-1].result.attempts | length) >= 2' "${ITEMS}"
        note "read only, attempts: $(jq -c '[.items[-1].result.attempts[] | {n, outcome, reason}]' <<< "${ITEMS}")"
        [ "${_failed}" -eq 0 ] || dump browser-chromium
    else
        not_met "read only: the job was not running at the kill (${BODY:0:600})"
    fi
fi
# --- 3. a flow that sent a form loses its sidecar -------------------------

# killed <engine> <site> <prefix> <site of the page read afterwards>
killed() {
    local engine="$1" site="$2" p="$3" after="$4" service="browser-$1" before id failed_before="${_failed}" from rid
    echo "==> a form flow, its sidecar dies in the wait after the click (${engine})"
    program "${p}"
    job "$(flow_json "${site}" "${p}" "${engine}" 60000 1)"
    expect 201 "${engine} killed: the flow is taken"
    id="${JOB}"
    until_true 100 "${engine} killed: the site has the POST" seen POST "/${p}/sent"
    [ "${HELD}" = true ] || { items_of "${id}"; dump "${service}"; return; }
    until_true 40 "${engine} killed: the answering page has been open 8 s" seen GET "/${p}/still-here"
    [ "${HELD}" = true ] || { items_of "${id}"; dump "${service}"; return; }
    before="$(restarts "${service}")"
    call GET "/v1/jobs/${id}"
    if [ "$(value .state)" != running ]; then
        not_met "${engine} killed: the job was no longer running at the kill (${BODY:0:600})"
        return
    fi
    crash "${service}"
    from="${SECONDS}"
    job_end "${id}" 180
    note "${engine}: the job ended $((SECONDS - from)) s after the kill"
    call GET "/v1/jobs/${id}"
    local ended="${BODY}" state
    state="$(value .state)"
    items_of "${id}"
    note "items:"; table | sed 's/^/     /'
    until_true 120 "${engine} killed: the sidecar died and is healthy again" back "${service}" "${before}"

    check "${engine} killed: the job failed, or is partial where steps count as succeeded" \
        '(.items.succeeded == 0 and .state == "failed") or (.items.succeeded > 0 and .state == "partial")' "${ended}"
    check "${engine} killed: five items, none pending" '.items.total == 5 and .items.pending == 0' "${ended}"
    check "${engine} killed: no item is left queued or running" '[.items[].state] | all(. == "succeeded" or . == "failed" or . == "cancelled")' "${ITEMS}"
    check "${engine} killed: the wait that was cut is not reported succeeded" '.items[3].state != "succeeded" and .items[3].step.ok != true' "${ITEMS}"
    check "${engine} killed: the click, which sent the form, is not said to be not_run" \
        '.items[2].error != "not_run" and .items[2].step.error != "not_run"' "${ITEMS}"
    check "${engine} killed: the last item is provider_error, flow_acted" \
        '.items[-1].state == "failed" and .items[-1].outcome == "provider_error" and .items[-1].error == "flow_acted"' "${ITEMS}"

    rid="$(jq -r '.items[-1].request_id // .items[0].request_id // empty' <<< "${ITEMS}")"
    call GET "/v1/results/${rid}"
    expect 200 "${engine} killed: the result of the flow's request is there"
    check "${engine} killed: it says finished, provider_error, flow_acted" \
        '.state == "finished" and .outcome == "provider_error" and .reason == "flow_acted"'
    check "${engine} killed: one attempt, which says why itself" \
        '(.attempts | length) == 1 and .attempts[0].reason != null and .attempts[0].reason != "flow_acted"'
    note "attempts: $(value '[.attempts[] | {n, outcome, reason, status}] | tostring')"

    told() { jq -e --arg id "${id}" 'any(.[]; .body.job.id == $id and .event != "job.progress" and .answered == 204)' <<< "$(hooks_seen)"; }
    until_true 90 "${engine} killed: the receiver has the end of the job" told
    local got
    got="$(jq -c --arg id "${id}" '[.[] | select(.body.job.id == $id)]' <<< "$(hooks_seen)")"
    check "${engine} killed: one end event, signed, job.completed or job.failed" \
        '([.[] | .delivery] | unique | length) == 1 and all(.[]; .verified and (.event == "job.completed" or .event == "job.failed"))' "${got}"
    check "${engine} killed: the webhook shows the job's final state" "length > 0 and all(.[]; .body.job.state == \"${state}\")" "${got}"
    note "webhook: $(jq -r '[.[] | "\(.event) \(.answered)"] | join(", ")' <<< "${got}")"

    # The sidecar works again. Then a while longer than a retry's pause (p95 20 s):
    # an absence can only be waited out.
    fetch "${after}/o-${engine}/form" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":120000,\"cache_ttl_s\":0"
    check "${engine} killed: the engine reads a page again" '.outcome == "ok"'
    sleep 45
    equal "${engine} killed: the site got ONE POST" "$(hits POST "/${p}/sent")" 1
    equal "${engine} killed: the site was asked for the form once" "$(hits GET "/${p}/form")" 1
    equal "${engine} killed: what was typed arrived" "$(jq -r --arg u "/${p}/sent" '[.[] | select(.method == "POST" and .url == $u) | .body] | first' <<< "$(pages_seen)")" "q=lamp"
    equal "${engine} killed: the database has one attempt of the job" \
        "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${id}'")" 1
    call GET "/v1/jobs/${id}"
    equal "${engine} killed: the job has not moved since" "$(value .state)" "${state}"

    if [ "${_failed}" -gt "${failed_before}" ]; then
        echo "----- the job"; head -c 3000 <<< "${ended}"; echo
        call GET "/v1/results/${rid}"; echo "----- the result"; head -c 4000 <<< "${BODY}"; echo
        dump "${service}"
    fi
}

killed chromium http://page-c.test:8091 kc http://page-f.test:8091
killed firefox http://page-d.test:8091 kf "${PAGES}"
finish
