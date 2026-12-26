#!/usr/bin/env bash
# try: a form is sent and answered with a captcha, a 503, nothing, or a closed connection: one POST and flow_acted; the same flow without the click is retried
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# The promise (spec 10.5 and 8.3, ADR 0026, runbook api.md): a flow that has clicked is never run again;
# the result keeps the outcome that stopped it with the reason flow_acted. A flow that has only opened and
# read pages is run again: 3 attempts with `retries: 2`, after a captcha each by another persona.

# The bench's proxy answers 502 where a site closes without an answer. This try's proxies drop the
# connection instead, so that Kage and the browser see what the site did.
sed 's/else res\.writeHead(502)\.end();/else res.destroy();/' /scripts/qa/proxy.mjs > "${OUT}/proxy.mjs"
grep -q 'else res\.destroy();' "${OUT}/proxy.mjs" || { _bench "proxy.mjs has changed: nothing was replaced"; exit 3; }
chmod a+r "${OUT}/proxy.mjs"
{
    echo "services:"
    for one in proxy-a proxy-b proxy-c; do
        echo "  ${one}:"
        echo "    volumes:"
        echo "      - $(realpath "${OUT}/proxy.mjs"):/qa/proxy.mjs:ro"
    done
} > "${OUT}/close.yaml"

WORDS='<p>This is a page that a person reads before doing anything with it. It has a few plain sentences, a heading and nothing that asks anyone to stop.</p>'

# program <prefix> <ok|captcha|503|never|close>: a form that POSTs, and what answers /<prefix>/sent.
program() {
    local p="$1" answer
    page "$(jq -nc --arg p "$p" --arg words "${WORDS}" '{path: "/\($p)/form", body: ("<!doctype html><title>Order</title><h1>Order a lamp</h1>" + $words + "<form method=\"post\" action=\"/" + $p + "/sent\"><p><input id=\"q\" name=\"q\" type=\"text\"></p><p><button id=\"send\" type=\"submit\">Send the order</button></p></form>")}')" || exit 3
    case "$2" in
    ok) answer="$(jq -nc --arg p "$p" --arg words "${WORDS}" '{path: "/\($p)/sent", body: ("<!doctype html><title>Sent</title><h1 id=\"done\">Your order has arrived</h1>" + $words)}')" ;;
    captcha) answer="$(jq -nc --arg p "$p" '{path: "/\($p)/sent", body: "<!doctype html><title>Check</title><div class=\"g-recaptcha\"></div><p>Please confirm that you are a person.</p>"}')" ;;
    503) answer="$(jq -nc --arg p "$p" '{path: "/\($p)/sent", status: 503, body: "<!doctype html><title>Unavailable</title><h1>Service unavailable</h1><p>Please come back later.</p>"}')" ;;
    never) answer="$(jq -nc --arg p "$p" '{path: "/\($p)/sent", never: true}')" ;;
    close) answer="$(jq -nc --arg p "$p" '{path: "/\($p)/sent", raw: ""}')" ;;
    esac
    page "${answer}" || exit 3
}

# hits <METHOD> <path>: how often the responder was asked so.
hits() { jq --arg m "$1" --arg p "$2" '[.[] | select(.method == $m and .url == $p)] | length' <<< "$(pages_seen)"; }

# outcome_of <wall>
outcome_of() {
    case "$1" in
    captcha) echo captcha ;;
    never) echo timeout ;;
    *) echo provider_error ;;
    esac
}

# run_flow <job json> <name>: leaves ITEMS and RESULT (the flow's own request); false where there is none.
ITEMS='' RESULT=''
run_flow() {
    ITEMS='' RESULT=''
    job "$1"
    expect 201 "$2: the flow is taken"
    [ "${HELD}" = true ] || return 1
    job_end "${JOB}" 420
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    local rid
    rid="$(jq -r '.items[-1].request_id // .items[0].request_id // empty' <<< "${ITEMS}")"
    call GET "/v1/results/${rid}"
    RESULT="${BODY}"
    note "items: $(jq -c '[.items[] | [.step.action, .state, .outcome, .step.ok, (.error // "" | .[0:100])]]' <<< "${ITEMS}" 2> /dev/null)"
    note "result: $(jq -c '{state, outcome, reason, status, attempts: [.attempts[] | {outcome, reason, status, engine, persona}]}' <<< "${RESULT}" 2> /dev/null)"
}

dump() { # <prefix>
    echo "----- items, whole"; head -c 4000 <<< "${ITEMS}"; echo
    echo "----- the result, whole"; head -c 4000 <<< "${RESULT}"; echo
    echo "----- the site was asked"; jq -r --arg p "/$1/" '.[] | select(.url | startswith($p)) | "\(.at) \(.method) \(.host)\(.url)"' <<< "$(pages_seen)" | tail -n 40
    echo "----- kage"; klog kage | grep -E 'WARN|ERROR' | tail -n 20
    echo "----- kage, last"; klog kage | tail -n 15
    echo "----- chromium"; klog browser-chromium | tail -n 15
    echo "----- firefox"; klog browser-firefox | tail -n 15
}

# clicked <site> <prefix> <wall|ok> <engine>: the job of the flow that sends the form.
clicked() {
    jq -nc --arg site "$1" --arg p "$2" --arg engine "$4" '
      {type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {dwell_ms: 2000}, timeout_ms: 240000,
       actions: [{action: "goto", url: "\($site)/\($p)/form"},
                 {action: "type", selector: "#q", text: "lamp"},
                 {action: "click", selector: "#send"},
                 {action: "wait_for", selector: "#done", timeout_ms: 25000}]}'
}
# unclicked <site> <prefix>: nothing acts; the answer's address is opened instead. Any engine, so that
# three personas are there for three attempts.
unclicked() {
    jq -nc --arg site "$1" --arg p "$2" '
      {type: "flow", level: 3, behavior: {dwell_ms: 2000}, timeout_ms: 240000,
       actions: [{action: "goto", url: "\($site)/\($p)/form", timeout_ms: 20000},
                 {action: "goto", url: "\($site)/\($p)/sent", timeout_ms: 20000},
                 {action: "wait_for", selector: "#done", timeout_ms: 20000}]}'
}

ordinary() { # <site> <engine>
    local p="ok-$2" before="${_failed}"
    echo "==> the form flow, the site answers well ($2)"
    program "$p" ok
    run_flow "$(clicked "$1" "$p" ok "$2")" "$2 ordinary" || finish
    must check "$2 ordinary: all five items succeeded" '[.items[].state] == ["succeeded","succeeded","succeeded","succeeded","succeeded"]' "${ITEMS}"
    must equal "$2 ordinary: one POST" "$(hits POST "/$p/sent")" 1
    [ "${_failed}" -eq "${before}" ] || dump "$p"
}

SENT=() # "<name> <path>" of every form that was sent, looked at again at the end

acted() { # <site> <wall> <engine>
    local site="$1" wall="$2" engine="$3" p="c-$2-$3" name="$3 $2, clicked" want before="${_failed}"
    want="$(outcome_of "$wall")"
    echo "==> the form is sent and answered with: $wall ($engine)"
    program "$p" "$wall"
    run_flow "$(clicked "$site" "$p" "$wall" "$engine")" "$name" || return
    if [ "$(hits POST "/$p/sent")" -lt 1 ]; then
        not_met "$name: the site never had the POST, so no wall was met after the click"
        dump "$p"
        return
    fi
    SENT+=("$p /$p/sent")
    equal "$name: the site got ONE POST" "$(hits POST "/$p/sent")" 1
    equal "$name: the form was asked for once" "$(hits GET "/$p/form")" 1
    equal "$name: what was typed arrived" "$(jq -r --arg u "/$p/sent" '[.[] | select(.method == "POST" and .url == $u) | .body] | first' <<< "$(pages_seen)")" "q=lamp"
    check "$name: the click is reported done" '.items[2].step.ok == true' "${ITEMS}"
    check "$name: the last item failed, $want, flow_acted" \
        ".items[-1].state == \"failed\" and .items[-1].outcome == \"$want\" and .items[-1].error == \"flow_acted\"" "${ITEMS}"
    check "$name: the result is finished, $want, flow_acted" \
        ".state == \"finished\" and .outcome == \"$want\" and .reason == \"flow_acted\"" "${RESULT}"
    check "$name: one attempt, $want, with its own reason and not flow_acted" \
        "(.attempts | length) == 1 and .attempts[0].outcome == \"$want\" and .attempts[0].reason != \"flow_acted\"" "${RESULT}"
    [ "${_failed}" -eq "${before}" ] || dump "$p"
}

not_acted() { # <site> <wall>
    local site="$1" wall="$2" p="u-$2" name="$2, no click" want before="${_failed}" asked_it
    want="$(outcome_of "$wall")"
    echo "==> the same without the click: $wall"
    program "$p" "$wall"
    run_flow "$(unclicked "$site" "$p")" "$name" || return
    asked_it="$(hits GET "/$p/sent")"
    if [ "$asked_it" -lt 1 ]; then
        not_met "$name: the site was never asked for the answering page"
        dump "$p"
        return
    fi
    note "$name: the answering page was asked $asked_it times, the form $(hits GET "/$p/form") times"
    equal "$name: no POST" "$(hits POST "/$p/sent")" 0
    equal "$name: run again from the first step, the form asked 3 times" "$(hits GET "/$p/form")" 3
    if [ "$wall" = close ]; then
        # A browser may ask again by itself where a connection closes (spec 10.6).
        equal "$name: the answering page asked 3 to 33 times" "$([ "$asked_it" -ge 3 ] && [ "$asked_it" -le 33 ] && echo yes || echo "$asked_it")" yes
    else
        equal "$name: the answering page asked 3 times" "$asked_it" 3
    fi
    check "$name: the result is finished, $want, and does not say flow_acted" \
        ".state == \"finished\" and .outcome == \"$want\" and .reason != \"flow_acted\"" "${RESULT}"
    check "$name: three attempts, each $want" "(.attempts | length) == 3 and all(.attempts[]; .outcome == \"$want\")" "${RESULT}"
    if [ "$wall" = captcha ]; then
        check "$name: each by another persona" '([.attempts[].persona] | unique | length) == 3' "${RESULT}"
    fi
    [ "${_failed}" -eq "${before}" ] || dump "$p"
}

# later: an absence can only be waited out (a retry's pause: p95 20 s, a site's pause: 30 s).
later() {
    local one before="${_failed}"
    sleep 45
    for one in "${SENT[@]}"; do
        equal "${one%% *}: still ONE POST, 45 s after the last part" "$(hits POST "${one#* }")" 1
    done
    [ "${_failed}" -eq "${before}" ] || { klog kage | tail -n 40; }
    SENT=()
}

proxies_are_ours() {
    check "the proxy of this try is in place" 'any(.[]; .Destination == "/qa/proxy.mjs")' "$(docker inspect --format '{{json .Mounts}}' "$(_container proxy-a)")"
}

# --- chromium, with the same flows without the click ------------------------

up "--overlay=${OUT}/close.yaml" || exit 3
must proxies_are_ours
# A site of its own for each wall and each kind of flow: a cooldown, a breaker's count and a pause are a site's.
ordinary http://page-a.test:8091 chromium
acted http://page-a.test:8091 captcha chromium
not_acted http://page-b.test:8091 captcha
acted http://page-c.test:8091 503 chromium
not_acted http://page-d.test:8091 503
acted http://page-e.test:8091 never chromium
not_acted http://page-f.test:8091 never
acted "${PAGES}" close chromium
not_acted http://other.qa.test:8091 close
later
dc stop > /dev/null 2>&1

# --- firefox, the flows that click ------------------------------------------

WORLD=f
up "--overlay=${OUT}/close.yaml" || exit 3
must proxies_are_ours
ordinary http://page-a.test:8091 firefox
acted http://page-b.test:8091 captcha firefox
acted http://page-c.test:8091 503 firefox
acted http://page-d.test:8091 never firefox
acted http://page-e.test:8091 close firefox
later
finish
