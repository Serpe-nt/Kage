#!/usr/bin/env bash
# try: a sidecar is frozen for 60 s and more, in a visit and in a flow after its click
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# Four parts, each with its own site, paths and session, opened for the part and ended after it:
#   1  chromium  visit, level 3   the freeze fits inside Kage's wait: the visit goes on
#   2  firefox   visit, level 2   the freeze outlasts Kage's wait (15 s + dwell + 30 s): answered while frozen
#   3  firefox   flow, level 2    after the click, the wait is long enough: the flow goes on
#   4  chromium  flow, level 2    after the click, the wait runs out (30 s + 20 s): ends while frozen, never sent twice
# After each: the sidecar was not restarted, and the same persona reads another page.

thaw() {
    svc unpause browser-chromium > /dev/null 2>&1
    svc unpause browser-firefox > /dev/null 2>&1
}
# At any end: thaw, and after a failed check what is needed to judge it.
at_the_end() {
    thaw
    [ -e "${OUT}/.failed" ] || return 0
    echo "==> what the site was asked"
    pages_seen | jq --compact-output '.[] | [.at, .method, .host, .url, .from]' | tail -n 60
    local service
    for service in kage browser-chromium browser-firefox; do
        echo "==> the last lines of ${service}"
        klog "${service}" | tail -n 40 | cut -c 1-600
    done
}
trap at_the_end EXIT

up || exit 3
must ready 180

WORDS='<p>These are the words of a page that a person reads. There are enough of them to be a page, and nothing on it asks anyone to stop.</p>'

# add <path> <body> [delay_ms]
add() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" --argjson delay "${3:-0}" \
        '{path: $path, body: $body, delay_ms: $delay}')" || exit 3
}
# sent <method> <path>: how often the site was asked so.
sent() { jq --arg m "$1" --arg p "$2" '[.[] | select(.method == $m and .url == $p)] | length' <<< "$(pages_seen)"; }
seen() { [ "$(sent "$1" "$2")" -ge 1 ]; }
frozen() { [ "$(docker inspect --format '{{.State.Paused}}' "$(_container "$1")")" = true ]; }

# session <id> <host> <engine>
session() {
    call POST /v1/sessions "{\"id\":\"$1\",\"domain\":\"$2\",\"persona\":{\"engines\":[\"$3\"]}}"
    must expect 201 "a ${3} session for ${2}"
    SESSION="$1"
}
done_with() {
    call DELETE "/v1/sessions/$1"
    note "session $1 ended: HTTP ${STATUS}"
}
# from <path>: the address the site saw the last request for it come from.
from() { jq --raw-output --arg p "$1" '[.[] | select(.url == $p) | .from] | last // "nobody"' <<< "$(pages_seen)"; }
# whole <what>: a 202 is followed to the stored result, which is left in BODY.
whole() {
    [ "${STATUS}" = 202 ] || return 0
    local id job_id
    id="$(value .id)" job_id="$(value .job_id)"
    note "$1: answered 202, following job ${job_id}"
    job_end "${job_id}" 300
    call GET "/v1/results/${id}"
}
# reads <session> <host> <path> <what>: an ordinary visit in that session; leaves PERSONA
# and FROM. (An attempt that found the context busy costs no retry, spec 10.1.)
reads() {
    add "$3" "<h1>Another page</h1>${WORDS}"
    fetch "http://$2:8091$3" 2 "\"session_id\":\"$1\",\"max_retries\":0"
    whole "$4"
    check "$4" '.outcome == "ok"'
    note "attempts: $(value '[.attempts[]? | {outcome, reason}] | tostring')"
    PERSONA="$(value '.attempts[-1].persona // "none"')"
    local ok="${HELD}"
    FROM="$(from "$3")"
    equal "$4: the site was asked once" "$(sent GET "$3")" 1
    [ "${ok}" = true ] || HELD=false
}
# in_background <name> <url> <level> <more>: a fetch whose answer goes to files.
in_background() {
    rm -f "${OUT}/$1.done"
    (
        fetch "$2" "$3" "$4"
        printf '%s' "${BODY}" > "${OUT}/$1.body"
        printf '%s %s' "${STATUS}" "${TOOK}" > "${OUT}/$1.meta"
        touch "${OUT}/$1.done"
    ) &
}
# answer_of <name>: STATUS, TOOK and BODY of that fetch.
answer_of() {
    STATUS=000 TOOK=0 BODY=''
    if [ -e "${OUT}/$1.done" ]; then
        read -r STATUS TOOK < "${OUT}/$1.meta"
        BODY="$(cat "${OUT}/$1.body")"
    fi
}
# afterwards <service> <part> <restarts before>: thawed, it is well and was not restarted.
afterwards() {
    until_true 90 "$2: ${1} is healthy again" healthy "$1"
    [ "${HELD}" = true ] || fail "$2: ${1} is healthy within 90 s of the thaw"
    equal "$2: ${1} was not restarted (a pause is no stuck loop, spec 10.6)" "$(restarts "$1")" "$3"
}

# --- the flows ------------------------------------------------------------

# flow_pages <n> <ms>: a form at /form<n> that POSTs to /order<n>; the page
# that answers asks for /mark<n> and shows #done after <ms>.
flow_pages() {
    add "/form$1" "<h1>Order</h1>${WORDS}<form method=\"post\" action=\"/order$1\"><input type=\"hidden\" name=\"q\" value=\"one\"><button id=\"go\" type=\"submit\" style=\"font-size:24px;padding:20px\">Send the order</button></form>"
    add "/order$1" "<h1>Received</h1>${WORDS}<img src=\"/mark$1\" alt=\"\"><script>setTimeout(function(){var p=document.createElement('p');p.id='done';p.textContent='The order is done.';document.body.appendChild(p)},$2)</script>"
}
# flow <session> <host> <n> <flow timeout_ms> <wait timeout_ms>: starts it; leaves JOB.
flow() {
    job "{\"type\":\"flow\",\"level\":2,\"session_id\":\"$1\",\"timeout_ms\":$4,\"actions\":[
        {\"action\":\"goto\",\"url\":\"http://$2:8091/form$3\"},
        {\"action\":\"click\",\"selector\":\"#go\"},
        {\"action\":\"wait_for\",\"selector\":\"#done\",\"timeout_ms\":$5},
        {\"action\":\"assert\",\"selector\":\"#done\"}]}"
    [ -n "${JOB}" ] || { fail "the flow was accepted" "HTTP ${STATUS} ${BODY}"; finish; }
}
ended() {
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in
    succeeded | partial | failed | cancelled) return 0 ;;
    *) return 1 ;;
    esac
}
items() { call GET "/v1/jobs/${JOB}/items?results=true"; }

# --- the ordinary case ----------------------------------------------------

# control_flow <n>: the flow of this part's session and site, unfrozen.
control_flow() {
    flow_pages "$1" 1000
    flow "${SESSION}" "$2" "$1" 120000 60000
    job_end "${JOB}" 240
    must equal "an unfrozen flow succeeds in this session" "$(value .state)" succeeded
    must equal "and posts once" "$(sent POST "/order$1")" 1
}

# --- 1: a freeze inside a visit that has time for it ----------------------

echo "==> 1: chromium is frozen for 60 s while the persona stays on a page"
session s052a page-a.test chromium
must reads s052a page-a.test /before1 "1: unfrozen, chromium reads a page"
P1="${PERSONA}" F1="${FROM}" R="$(restarts browser-chromium)"
add /visit1 "<h1>A long stay</h1>${WORDS}<img src=\"/mark1\" alt=\"\">"
in_background one "http://page-a.test:8091/visit1" 3 '"session_id":"s052a","behavior":{"dwell_ms":30000,"scroll_depth":0.3}'
until_true 90 "1: the browser has the page (it asked for the picture)" seen GET /mark1
MET="${HELD}"
[ "${MET}" != true ] || svc pause browser-chromium > /dev/null 2>&1
if [ "${MET}" = true ] && frozen browser-chromium && [ ! -e "${OUT}/one.done" ]; then
    pass "1: frozen while the visit was under way"
    sleep 60
    thaw
    until_true 240 "1: the caller has an answer" test -e "${OUT}/one.done"
    wait
    answer_of one
    note "1: HTTP ${STATUS} after ${TOOK} s"
    whole "1"
    check "1: the visit went on and is ok (timeout 60 s + patience + dwell + 30 s is more than the freeze)" '.outcome == "ok"'
    check "1: in one attempt" '(.attempts | length) == 1'
    equal "1: by the session's persona" "$(value '.attempts[0].persona')" "${P1}"
else
    not_met "1: the freeze did not meet the visit"
    thaw
    wait
fi
afterwards browser-chromium 1 "${R}"
reads s052a page-a.test /after1 "1: the persona reads another page afterwards"
equal "1: the same persona" "${PERSONA}" "${P1}"
equal "1: the frozen page was asked for once" "$(sent GET /visit1)" 1
equal "1: and by the persona's own address, as the pages before and after" "$(from /visit1) ${FROM}" "${F1} ${F1}"
done_with s052a

# --- 2: a freeze that outlasts Kage's wait for a visit --------------------

echo "==> 2: firefox is frozen while a page is on its way, longer than Kage waits"
session s052b page-b.test firefox
must reads s052b page-b.test /before2 "2: unfrozen, firefox reads a page"
P2="${PERSONA}" F2="${FROM}" R="$(restarts browser-firefox)"
add /visit2 "<h1>On its way</h1>${WORDS}" 8000
T0="${SECONDS}"
in_background two "http://page-b.test:8091/visit2" 2 '"session_id":"s052b","timeout_ms":15000,"max_retries":0'
until_true 60 "2: the site was asked for the page" seen GET /visit2
MET="${HELD}"
[ "${MET}" != true ] || svc pause browser-firefox > /dev/null 2>&1
if [ "${MET}" = true ] && frozen browser-firefox && [ ! -e "${OUT}/two.done" ]; then
    pass "2: frozen while the visit was under way"
    AT="$(pages_seen | jq --raw-output '[.[] | select(.url == "/visit2")][0].at')"
    note "2: the site had the request at ${AT} and answers 8 s later; frozen by $(date -u +%H:%M:%S)"
    PAUSED="${SECONDS}" ANSWERED=''
    # At least 60 s; up to 100 s while no answer came.
    while :; do
        if [ -z "${ANSWERED}" ] && [ -e "${OUT}/two.done" ]; then ANSWERED=$((SECONDS - T0)); fi
        if [ $((SECONDS - PAUSED)) -ge 60 ] && [ -n "${ANSWERED}" ]; then break; fi
        if [ $((SECONDS - PAUSED)) -ge 100 ]; then break; fi
        sleep 1
    done
    thaw
    if [ -n "${ANSWERED}" ]; then
        pass "2: answered while firefox was still frozen (${ANSWERED} s after the request)"
    else
        fail "2: answered while firefox was still frozen" "expected: an answer about 47 s after the request (15 s + dwell + 30 s)
got: none after $((SECONDS - T0)) s, $((SECONDS - PAUSED)) s of them frozen"
    fi
    until_true 240 "2: the caller has an answer" test -e "${OUT}/two.done"
    wait
    answer_of two
    note "2: HTTP ${STATUS} after ${TOOK} s: $(value '{outcome, reason, attempts: [.attempts[]? | {outcome, reason, total_ms}]} | tostring')"
    equal "2: within 75 s (the documented wait is about 47 s)" "$(awk -v t="${TOOK}" 'BEGIN { print (t <= 75 ? "yes" : "no, " t " s") }')" yes
    whole "2"
    check "2: a typed outcome that is not ok, of at most one attempt" '.outcome != null and .outcome != "ok" and (.attempts | length) <= 1'
else
    not_met "2: the freeze did not meet the visit"
    thaw
    wait
fi
afterwards browser-firefox 2 "${R}"
reads s052b page-b.test /after2 "2: the persona reads another page afterwards"
equal "2: the same persona" "${PERSONA}" "${P2}"
equal "2: the frozen page was asked for once (max_retries 0)" "$(sent GET /visit2)" 1
equal "2: and by the persona's own address, as the pages before and after" "$(from /visit2) ${FROM}" "${F2} ${F2}"
done_with s052b

# --- 3: a freeze in a flow that has clicked and has time ------------------

echo "==> 3: firefox is frozen for 60 s after the click of a flow with a long budget"
session s052c page-c.test firefox
must reads s052c page-c.test /before3 "3: unfrozen, firefox reads a page"
P3="${PERSONA}" F3="${FROM}"
control_flow 90 page-c.test
R="$(restarts browser-firefox)"
flow_pages 3 20000
flow s052c page-c.test 3 240000 150000
until_true 120 "3: the form was posted and its answer is shown" seen GET /mark3
MET="${HELD}"
[ "${MET}" != true ] || svc pause browser-firefox > /dev/null 2>&1
if [ "${MET}" = true ] && frozen browser-firefox && ! ended; then
    pass "3: frozen after the click, the flow still under way"
    sleep 60
    thaw
    job_end "${JOB}" 300
    equal "3: the flow went on and succeeded" "$(value .state)" succeeded
    items
    check "3: every step is ok" '[.items[] | select(.step.action != "final")] | length == 4 and all(.[]; .step.ok == true)'
else
    not_met "3: the freeze did not meet the flow"
    thaw
    job_end "${JOB}" 300
fi
afterwards browser-firefox 3 "${R}"
reads s052c page-c.test /after3 "3: the persona reads another page afterwards"
equal "3: the same persona" "${PERSONA}" "${P3}"
equal "3: the form was posted exactly once" "$(sent POST /order3)" 1
equal "3: the form page was asked for once" "$(sent GET /form3)" 1
equal "3: the form came from the persona's own address, as the pages before and after" "$(from /order3) ${FROM}" "${F3} ${F3}"
done_with s052c

# --- 4: a freeze in a flow that has clicked, longer than Kage waits -------

echo "==> 4: chromium is frozen after the click of a flow whose budget is 30 s"
session s052d page-d.test chromium
must reads s052d page-d.test /before4 "4: unfrozen, chromium reads a page"
P4="${PERSONA}" F4="${FROM}"
control_flow 91 page-d.test
R="$(restarts browser-chromium)"
flow_pages 4 20000
T0="${SECONDS}"
flow s052d page-d.test 4 30000 25000
until_true 90 "4: the form was posted and its answer is shown" seen GET /mark4
MET="${HELD}"
[ "${MET}" != true ] || svc pause browser-chromium > /dev/null 2>&1
if [ "${MET}" = true ] && frozen browser-chromium && ! ended; then
    pass "4: frozen after the click, the flow still under way"
    PAUSED="${SECONDS}" ANSWERED=''
    while :; do
        if [ -z "${ANSWERED}" ] && ended; then ANSWERED=$((SECONDS - T0)); fi
        if [ $((SECONDS - PAUSED)) -ge 60 ] && [ -n "${ANSWERED}" ]; then break; fi
        if [ $((SECONDS - PAUSED)) -ge 100 ]; then break; fi
        sleep 1
    done
    thaw
    if [ -n "${ANSWERED}" ]; then
        pass "4: the job ended while chromium was still frozen (${ANSWERED} s after it was asked for)"
    else
        fail "4: the job ended while chromium was still frozen" "expected: its end about 50 s after it began (30 s budget + 20 s)
got: not ended after $((SECONDS - T0)) s, $((SECONDS - PAUSED)) s of them frozen"
    fi
    job_end "${JOB}" 300
    note "4: the job: $(value '{state, error} | tostring')"
    equal "4: the job did not succeed" "$([ "$(value .state)" != succeeded ] && echo yes || echo no)" yes
    items
    note "4: the items: $(value '[.items[] | {state, outcome, error, action: .step.action, ok: .step.ok, reason: .result.reason}] | tostring' | head -c 1500)"
    check "4: it says that the flow had acted (flow_acted, spec 10.5)" 'tostring | contains("flow_acted")'
else
    not_met "4: the freeze did not meet the flow"
    thaw
    job_end "${JOB}" 300
fi
afterwards browser-chromium 4 "${R}"
reads s052d page-d.test /after4 "4: the persona reads another page afterwards"
equal "4: the same persona" "${PERSONA}" "${P4}"
# A second run would come after a retry's pause (p95 20 s), and the visit above took some of it.
sleep 30
equal "4: the form was posted exactly once (a flow that clicked is never run again)" "$(sent POST /order4)" 1
equal "4: the form page was asked for once" "$(sent GET /form4)" 1
equal "4: the form came from the persona's own address, as the pages before and after" "$(from /order4) ${FROM}" "${F4} ${F4}"
done_with s052d
finish
