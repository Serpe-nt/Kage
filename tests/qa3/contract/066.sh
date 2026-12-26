#!/usr/bin/env bash
# try: a Firefox page closes the flow's own tab during a type, after the last step and after the flow; what is kept, and the persona's next request
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# The promise (spec 10.5, 16.6, runbook api.md): the step cut short says "tab_closed: ...", the steps
# before stay ok and what they captured is readable, those after are not_run, the flow ends
# provider_error / tab_closed, is not run again and books nothing to the site. All in one session, so
# that "the persona's next request" is the same persona's.
#
# The middle of each part is proved by the page itself: it says ".../gone" just before window.close()
# and ".../still" 1.5 s later if it lived on. A page the browser did not let close makes NOT MET.
#   type:  "gone?n=N" names how many letters were in the field: N < the text's length.
#   last:  the last step is a hover, which starts the clock (8 s) and a navigation that is never
#          answered, so the flow's last read waits (F235). A hover that took under 8 s was over
#          before the tab closed; the job must end after the page said "gone".
#   idle:  "gone" comes after the job's finished_at.
# A browser that quits with its last tab before the sidecar asks is told as browser_ended (spec
# 10.5): then the part is NOT MET and is for a hand to judge.

up || exit 3

WORDS='<p>This is a page that a person reads before doing anything with it. It has a few plain sentences, a heading and nothing that asks anyone to stop.</p>'
# program <path> <html> [name of a cookie it sets]
program() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" --arg cookie "${3:-}" \
        '{path: $path, body: $body, headers: ({"content-type": "text/html; charset=utf-8"}
          + (if $cookie == "" then {} else {"set-cookie": ($cookie + "=1; Path=/; Max-Age=86400")} end))}')" || exit 3
}
small() { program "$1/gone" ok; program "$1/still" ok; }
CLOSE="function closeTab(base, q) { fetch(base + '/gone' + q).then(function () { window.close(); setTimeout(function () { fetch(base + '/still'); }, 1500); }); }"

said() { pages_seen | jq --arg u "$1" '[.[] | select(.url == $u or (.url | startswith($u + "?")))] | length'; }
said_at() { pages_seen | jq --raw-output --arg u "$1" 'first(.[] | select(.url == $u or (.url | startswith($u + "?"))) | .at) // empty'; }
has_said() { [ "$(said "$1")" -ge 1 ]; }
ms() { date --date="$1" +%s%3N; }
cookie_sent() { pages_seen | jq --raw-output --arg u "$1" 'first(.[] | select(.url == $u) | .headers.cookie) // ""'; }

# run_flow <name> <steps, JSON without brackets>: leaves JOB, JOBVIEW, ITEMS, RID, RESULT.
run_flow() {
    echo "==> $1"
    ITEMS='{"items":[]}' RESULT='{}' RID='' JOBVIEW='{}'
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"s066\",\"behavior\":{\"dwell_ms\":2000},\"timeout_ms\":120000,\"actions\":[$2]}"
    if [ -z "${JOB}" ]; then fail "$1: the flow was accepted" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 240
    JOBVIEW="${BODY}"
    call GET "/v1/jobs/${JOB}/items?results=false"
    ITEMS="${BODY}"
    RID="$(value '.items[-1].request_id // empty')"
    if [ -n "${RID}" ]; then
        call GET "/v1/results/${RID}"
        RESULT="$(jq --compact-output '{outcome, reason, status, persona: .persona.id, attempts: [.attempts[] | {outcome, reason, persona}]}' <<< "${BODY}" 2> /dev/null)"
    fi
    value '.items[] | "     step \(.seq) \(.step.action) state=\(.state) ok=\(.step.ok) ms=\(.step.duration_ms) error=\(.step.error) item_error=\(.error)"' "${ITEMS}"
    note "job: $(value .state "${JOBVIEW}"); result: ${RESULT}"
}
# kept <item> <what> <marker>: what an extract before the close captured is readable.
kept() {
    local rid
    rid="$(value ".items[$1].request_id // empty" "${ITEMS}")"
    if [ -z "${rid}" ]; then fail "$2: the capture before the close names a result" "${ITEMS}"; return; fi
    call GET "/v1/results/${rid}"
    check "$2: what was captured before the close is kept and readable" ".outcome == \"ok\" and ((.dom_html // \"\") | contains(\"$3\"))"
}
# next_request <name> <url's path> <host> <cookie the closed tab's site had set>
next_request() {
    program "$2" "<h1>Next</h1>${WORDS}"
    fetch "http://$3:8091$2" 3 '"session_id":"s066","timeout_ms":90000'
    note "$1, next request: HTTP ${STATUS} after ${TOOK} s: $(value '{outcome, reason, persona: .persona.id, attempts: [.attempts[]? | {outcome, reason}]} | tostring')"
    check "$1: the persona's next request reads its page at the first try" ".outcome == \"ok\" and (.attempts | length) == 1 and .persona.id == \"${PERSONA}\""
    case "$(cookie_sent "$2")" in
    *"$4=1"*) pass "$1: the cookie the site set before the close is still the persona's" ;;
    *) fail "$1: the cookie the site set before the close is still the persona's" "expected: $4=1; got: $(cookie_sent "$2")" ;;
    esac
}

# --- the ordinary case -------------------------------------------------------

call POST /v1/sessions '{"id":"s066","persona":{"engines":["firefox"]}}'
PERSONA="$(value '.persona.id // empty')"
must equal "a session with a Firefox persona" "$(value '.persona.engine')" firefox
program /s066/plain "<h1>S066-PLAIN</h1>${WORDS}<input id=\"f\" style=\"width:400px;height:40px\">"
run_flow ordinary '{"action":"goto","url":"http://page-d.test:8091/s066/plain"},{"action":"hover","selector":"#f"},{"action":"extract","include":["dom"]},{"action":"type","selector":"#f","text":"good morning"}'
must equal "ordinary: the flow succeeds" "$(value .state "${JOBVIEW}")" succeeded

# --- a timer during a type ---------------------------------------------------

TEXT='the quick brown fox jumps over the lazy dog and then walks slowly the long way home'
B=/s066/type
small "${B}"
program "${B}" "<title>Form</title><h1>S066-TYPE</h1>${WORDS}<input id=\"f\" style=\"width:600px;height:40px\"><p id=\"end\">The end.</p>
<script>${CLOSE}
var f = document.getElementById('f'), armed = false;
f.addEventListener('input', function () {
  if (armed) return; armed = true;
  setTimeout(function () { closeTab('${B}', '?n=' + f.value.length); }, 1500);
});</script>" s066type
if run_flow type "{\"action\":\"goto\",\"url\":\"http://page-a.test:8091${B}\"},{\"action\":\"extract\",\"include\":[\"dom\"]},{\"action\":\"screenshot\"},{\"action\":\"type\",\"selector\":\"#f\",\"text\":\"${TEXT}\",\"timeout_ms\":60000},{\"action\":\"wait_for\",\"selector\":\"#end\"},{\"action\":\"extract\",\"include\":[\"dom\"]}"; then
    TYPE_JOB="${JOB}" TYPE_ITEMS="$(jq --compact-output '[.items[] | [.state, .step.ok, .step.error]]' <<< "${ITEMS}")"
    sleep 4 # only so that a page that lived on has said so
    N="$(pages_seen | jq --raw-output --arg u "${B}/gone?n=" 'first(.[] | select(.url | startswith($u)) | .url | ltrimstr($u)) // empty')"
    note "the page closed its tab with ${N:-no} of ${#TEXT} letters in the field"
    if [ -z "${N}" ] || [ "${N}" -ge "${#TEXT}" ] || has_said "${B}/still"; then
        not_met "type: the tab closed in the middle of the typing (letters: ${N:-none}, lived on: $(said "${B}/still"))"
    elif grep --quiet browser_ended <<< "${ITEMS}${RESULT}"; then
        not_met "type: told as tab_closed (BROWSER-ENDED: judge by hand)"
        check "type: then it says flow_acted" '.outcome == "provider_error" and .reason == "flow_acted"' "${RESULT}"
    else
        check "type: the steps before stay ok" '[.items[0,1,2].step.ok] == [true, true, true]' "${ITEMS}"
        check "type: the step cut short is not ok and says tab_closed" \
            '.items[3].step.ok == false and ((.items[3].step.error // "") | startswith("tab_closed: "))' "${ITEMS}"
        check "type: the steps after it are failed, not_run" \
            '[.items[4,5] | .state == "failed" and (((.step.error // "") + " " + (.error // "")) | contains("not_run"))] == [true, true]' "${ITEMS}"
        check "type: the flow ends provider_error, tab_closed" '.outcome == "provider_error" and .reason == "tab_closed"' "${RESULT}"
        check "type: the job does not succeed" '.state != "succeeded"' "${JOBVIEW}"
    fi
    check "type: one attempt, by the session's persona" "(.attempts | length) == 1 and .persona == \"${PERSONA}\"" "${RESULT}"
    kept 1 type S066-TYPE
    SHOT="$(value '.items[2].request_id // empty' "${ITEMS}")"
    call GET "/v1/results/${SHOT}"
    SHOT="$(value '.artifacts.screenshot // empty')"
    call GET "/v1/artifacts/${SHOT:-none}" 2> /dev/null
    equal "type: the screenshot taken before the close can be fetched" "${STATUS}" 200
    next_request type /s066/next-type page-a.test s066type
    equal "type: the site was asked for the form once" "$(asked "${B}")" 1
fi

# --- a timer that fires after the last step, before the last page is read ----

B=/s066/last
small "${B}"
page "{\"path\":\"${B}/stall\",\"never\":true}" || exit 3
program "${B}" "<title>Menu</title><h1>S066-LAST</h1>${WORDS}<div style=\"height:1500px\"></div><button id=\"go\" style=\"width:280px;height:90px\">More</button><div style=\"height:600px\"></div>
<script>${CLOSE}
var armed = false;
document.getElementById('go').addEventListener('mouseover', function () {
  if (armed) return; armed = true;
  setTimeout(function () { closeTab('${B}', ''); }, 8000);
  location.href = '${B}/stall';
});</script>" s066last
if run_flow last "{\"action\":\"goto\",\"url\":\"http://page-b.test:8091${B}\"},{\"action\":\"extract\",\"include\":[\"dom\"]},{\"action\":\"hover\",\"selector\":\"#go\"}"; then
    sleep 4 # only so that a page that lived on has said so
    GONE="$(said_at "${B}/gone")"
    ENDED="$(value .finished_at "${JOBVIEW}")"
    HOVER_MS="$(value '.items[2].step.duration_ms // 999999' "${ITEMS}")"
    note "the hover took ${HOVER_MS} ms; the page said gone at ${GONE:-never}; the job ended at ${ENDED}"
    if [ -z "${GONE}" ] || has_said "${B}/still" || [ "${HOVER_MS}" -ge 8000 ] || [ "$(ms "${GONE}")" -gt "$(ms "${ENDED}")" ]; then
        not_met "last: the tab closed after the last step and before the job ended"
    elif grep --quiet browser_ended <<< "${ITEMS}${RESULT}"; then
        not_met "last: told as tab_closed (BROWSER-ENDED: judge by hand; a flow that only reads is then tried again)"
    else
        check "last: every step is ok" '[.items[0,1,2].step.ok] == [true, true, true]' "${ITEMS}"
        check "last: the flow ends provider_error, tab_closed" '.outcome == "provider_error" and .reason == "tab_closed"' "${RESULT}"
        check "last: one attempt, though the flow only read" '(.attempts | length) == 1' "${RESULT}"
        equal "last: the site was asked for the page once" "$(asked "${B}")" 1
        equal "last: and for where it was sent once" "$(asked "${B}/stall")" 1
    fi
    kept 1 last S066-LAST
    next_request last /s066/next-last page-b.test s066last
fi

# --- a timer that fires after the flow is over -------------------------------

B=/s066/idle
small "${B}"
program "${B}" "<title>Done</title><h1>S066-IDLE</h1>${WORDS}
<script>${CLOSE}
setTimeout(function () { closeTab('${B}', ''); }, 30000);</script>" s066idle
if run_flow idle "{\"action\":\"goto\",\"url\":\"http://page-c.test:8091${B}\"},{\"action\":\"extract\",\"include\":[\"dom\"]}"; then
    IDLE_JOB="${JOB}"
    check "idle: the flow that ended before the timer is ok" '.outcome == "ok" and (.attempts | length) == 1' "${RESULT}"
    ENDED="$(value .finished_at "${JOBVIEW}")"
    RECYCLED="$(klog browser-firefox | grep --count 'browser recycled')"
    until_true 60 "idle: the page that was left open says it closes its tab" has_said "${B}/gone"
    GONE="$(said_at "${B}/gone")"
    sleep 5 # for a browser that quits with its last tab, or a page that lived on to say so
    if [ -z "${GONE}" ] || has_said "${B}/still" || [ "$(ms "${GONE}")" -lt "$(ms "${ENDED}")" ]; then
        not_met "idle: the tab closed after the flow had ended (gone at ${GONE:-never}, job ended ${ENDED}, lived on: $(said "${B}/still"))"
    else
        pass "idle: the page closed its tab after the flow had ended"
    fi
    next_request idle /s066/next-idle page-c.test s066idle
    note "browsers recycled by that request: $(($(klog browser-firefox | grep --count 'browser recycled') - RECYCLED))"
    kept 1 idle S066-IDLE
    call GET "/v1/jobs/${IDLE_JOB}"
    equal "idle: the flow that was over stays succeeded" "$(value .state)" succeeded
    equal "idle: its site was asked for the page once" "$(asked "${B}")" 1
fi

# --- and after all of it -----------------------------------------------------

run_flow again '{"action":"goto","url":"http://page-d.test:8091/s066/plain"},{"action":"type","selector":"#f","text":"good evening"}'
equal "after all of it a flow of the session succeeds" "$(value .state "${JOBVIEW}")" succeeded
if [ -n "${TYPE_JOB:-}" ]; then
    call GET "/v1/jobs/${TYPE_JOB}/items?results=false"
    equal "the flow that was cut in its type says the same minutes later" \
        "$(jq --compact-output '[.items[] | [.state, .step.ok, .step.error]]' <<< "${BODY}")" "${TYPE_ITEMS}"
    equal "and its form was never asked for again" "$(asked /s066/type)" 1
fi

if [ -e "${OUT}/.failed" ] || [ "${_unmet}" -gt 0 ]; then
    echo "==> what the sites were asked"
    pages_seen | jq --raw-output '.[] | select(.url | startswith("/s066/")) | "\(.at) \(.host) \(.url)"'
    echo "==> Kage: warnings and errors"
    klog kage | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-600
    echo "==> browser-firefox"
    klog browser-firefox | grep -E '"level":"(warn|error)"|"level":(40|50)|tab_closed|browser_ended|closed|recycled|replaced' | tail -n 30 | cut -c 1-600
fi
finish
