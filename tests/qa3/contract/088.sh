#!/usr/bin/env bash
# try: a flow's click whose handler closes the flow's own tab (at once, after 0.5 s, as the last step), a popup that closes itself, and a control; both engines
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# The promise (spec 10.5): a step that was done as its tab went stays ok; the step cut short says
# "tab_closed: ..."; the flow ends provider_error / tab_closed, is not tried again, and what it sent
# was sent once. A flow never acts on a tab its page opened (F184), so the button that closes a tab
# is on the flow's own page, the first one its tab has shown.
#
# The middle is met when the page was really closed: a page that the browser did not let close says
# "refused" at once (window.closed is still false) and "alive" 1.5 s later. Then the part is NOT MET
# and is judged as an ordinary flow.
#
# Each engine has a site of its own for all its parts (page-a.test, page-b.test), so that no part
# waits for another persona's visit of a site.

dumped() {
    if [ -e "${OUT}/.failed" ] || [ "${_unmet}" -gt 0 ]; then
        echo "==> what the sites were asked"
        pages_seen | jq --compact-output '.[] | [.at, .from, .method, .host, .url, .body]' | tail -n 60 | cut -c 1-300
        echo "==> Kage: warnings and errors"
        klog kage | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-600
        for one in browser-chromium browser-firefox; do
            echo "==> ${one}: tabs, browsers, errors"
            klog "${one}" | grep -E 'WARN|ERROR|"level":"(warn|error)"|"level":(40|50)|tab_closed|browser_ended|closed' | tail -n 30 | cut -c 1-600
        done
    fi
}
up || exit 3
trap dumped EXIT

WORDS='<p>This is a page that a person reads before pressing its button. It has a few plain sentences, a heading and nothing that asks anyone to stop.</p>'
POST="function post(u, words) { var x = new XMLHttpRequest(); x.open('POST', u, false); x.send(words); }"
BIG='display:block;width:280px;height:90px;margin:24px;font-size:20px'

# program <path> <html>
program() { page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" '{path: $path, body: $body}')" || exit 3; }

# button_page <base> <what the click does after it has sent>
button_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Order</title>
<h1>Your order</h1>${WORDS}
<button id="go" style="${BIG}">Send the order</button>
<script>
${POST}
function alive() { post('$1/alive', 'closed=' + window.closed); }
function refused() { if (!window.closed) post('$1/refused', 'window.closed=false'); }
document.getElementById('go').addEventListener('click', function () {
  post('$1/hit', 'history=' + history.length + ' opener=' + (window.opener !== null));
  setTimeout(function () {
    var p = document.createElement('p'); p.id = 'later'; p.textContent = 'Sent.'; document.body.appendChild(p);
  }, 4000);
  $2
});
</script>
HTML
}
# opener_page <base>: a link into a new window, and a button of the page's own.
opener_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Receipts</title>
<h1>Your receipts</h1>${WORDS}
<a id="go" href="$1/popup" target="_blank" style="${BIG}">Open the receipt</a>
<button id="after" style="${BIG}">Go on</button>
<script>
${POST}
document.getElementById('after').addEventListener('click', function () { post('$1/after', 'went on'); });
</script>
HTML
}
popup_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Receipt</title>
<h1>Receipt</h1>${WORDS}
<script>
${POST}
post('$1/hit', 'history=' + history.length);
setTimeout(function () {
  window.close();
  if (!window.closed) post('$1/refused', 'window.closed=false');
  setTimeout(function () { post('$1/alive', 'closed=' + window.closed); }, 1500);
}, 800);
</script>
HTML
}

# run_flow <engine> <part> <host> <steps after the goto, JSON without brackets>
# Leaves P (the part's path), WHAT, ITEMS, RESULT (slim) and the counts.
run_flow() {
    local engine="$1" part="$2" host="$3" steps="$4" rid
    WHAT="${engine} ${part}"
    P="/s088/${engine}/${part}"
    echo "==> ${WHAT}"
    program "${P}/hit" 'ok'
    program "${P}/alive" 'ok'
    program "${P}/after" 'ok'
    program "${P}/refused" 'ok'
    job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"${engine}\"]},\"actions\":[{\"action\":\"goto\",\"url\":\"http://${host}:8091${P}/page\"},${steps}]}"
    if [ -z "${JOB}" ]; then
        fail "${WHAT}: the flow was accepted" "HTTP ${STATUS} ${BODY}"
        ITEMS='{"items":[]}' RESULT='{}'
        return 1
    fi
    until_true 240 "${WHAT}: the job ended" job_over
    if [ "${HELD}" != true ]; then
        call GET "/v1/jobs/${JOB}/items?results=false"
        note "items (error, not_before): ${BODY:0:2500}"
        return 1
    fi
    call GET "/v1/jobs/${JOB}/items?results=false"
    ITEMS="${BODY}"
    rid="$(value '[.items[].request_id // empty] | last // empty')"
    RESULT='{}'
    if [ -n "${rid}" ]; then
        call GET "/v1/results/${rid}"
        RESULT="$(jq --compact-output '{outcome, reason, status, final_url, attempts}' <<< "${BODY}" 2> /dev/null)"
    else
        fail "${WHAT}: an item names the flow's request" "${ITEMS}"
    fi
    # A page that was not closed says so within 2 s of the click: give it 8 more.
    for _ in 1 2 3 4 5 6 7 8; do
        [ "$(asked "${P}/alive")" -ge 1 ] && break
        sleep 1
    done
    PAGE_ASKED="$(asked "${P}/page")" HITS="$(asked "${P}/hit")" ALIVE="$(asked "${P}/alive")" REFUSED="$(asked "${P}/refused")"
    value '.items[] | "     step \(.seq) \(.step.action) state=\(.state) ok=\(.step.ok) ms=\(.step.duration_ms) opened=\(.step.opened_tabs) error=\(.step.error) item_error=\(.error)"' "${ITEMS}"
    note "result: $(value '{outcome, reason, attempts: [.attempts[]? | {engine, persona, outcome, reason}]} | tostring' "${RESULT}")"
    note "site: page asked ${PAGE_ASKED}, hit ${HITS}, refused ${REFUSED}, alive ${ALIVE}; who asked and what the page said: $(pages_seen | jq --raw-output --arg p "${P}/" '[.[] | select(.url | startswith($p)) | "\(.from) \(.method) \(.url | ltrimstr($p)) \(.body)"] | join("; ")')"
}
job_over() {
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in
    succeeded | partial | failed | cancelled) return 0 ;;
    esac
    return 1
}
# once <hit's name>: the site's side and the number of tries.
once() {
    equal "${WHAT}: the site was asked for the page once" "${PAGE_ASKED}" 1
    equal "${WHAT}: the site got $1 exactly once" "${HITS}" 1
    check "${WHAT}: the flow was tried once" '(.attempts | length) == 1' "${RESULT}"
}
# ordinary_end: every step ok and the flow ok.
ordinary_end() {
    check "${WHAT}: every step is ok" '(.items | length) >= 2 and all(.items[]; .step.ok == true)' "${ITEMS}"
    check "${WHAT}: the flow is ok" '.outcome == "ok"' "${RESULT}"
}

CLICK='{"action":"click","selector":"#go"}'
NEXT='{"action":"wait_for","selector":"#later","timeout_ms":30000}'

# --- the ordinary case, first and on both engines ----------------------------

control() {
    program "/s088/$1/control/page" "$(button_page "/s088/$1/control" '')"
    run_flow "$1" control "$2" "${CLICK},${NEXT}" || finish
    call GET "/v1/jobs/${JOB}"
    must equal "${WHAT}: the job succeeds" "$(value .state)" succeeded
    once "the click's request"
    ordinary_end
}

# --- the button that closes the flow's tab ------------------------------------

# closes <engine> <part> <host> <click's script> <yes: a step follows the click>
closes() {
    local engine="$1" part="$2" host="$3" script="$4" follows="$5" steps="${CLICK}"
    if [ "${follows}" = yes ]; then steps="${CLICK},${NEXT}"; fi
    program "/s088/${engine}/${part}/page" "$(button_page "/s088/${engine}/${part}" "${script}")"
    run_flow "${engine}" "${part}" "${host}" "${steps}" || return 0
    check "${WHAT}: the click that was done stays ok" '.items[1].step.action == "click" and .items[1].step.ok == true' "${ITEMS}"
    once "the click's request"
    if [ "${ALIVE}" -ge 1 ] || [ "${REFUSED}" -ge 1 ]; then
        not_met "${WHAT}: the browser did not let the page close its tab (it lived on after window.close())"
        ordinary_end
    elif grep --quiet 'browser_ended' <<< "${ITEMS}${RESULT}"; then
        not_met "${WHAT}: the browser ended with its tab, so tab_closed was not to be seen (BROWSER-ENDED: judge by hand)"
        check "${WHAT}: it says flow_acted, its attempt browser_ended" \
            '.outcome == "provider_error" and .reason == "flow_acted" and .attempts[0].reason == "browser_ended"' "${RESULT}"
    else
        if [ "${follows}" = yes ]; then
            check "${WHAT}: the step after it fails and says tab_closed" \
                '.items[2].step.ok == false and ((.items[2].step.error // "") | startswith("tab_closed: "))' "${ITEMS}"
        fi
        check "${WHAT}: the flow ends provider_error, tab_closed" '.outcome == "provider_error" and .reason == "tab_closed"' "${RESULT}"
    fi
}

# --- a window the page opens, which closes itself -----------------------------

popup() {
    program "/s088/$1/popup/page" "$(opener_page "/s088/$1/popup")"
    program "/s088/$1/popup/popup" "$(popup_page "/s088/$1/popup")"
    run_flow "$1" popup "$2" "${CLICK},{\"action\":\"wait_for\",\"ms\":6000},{\"action\":\"click\",\"selector\":\"#after\"}" || return 0
    once "the new window's request"
    equal "${WHAT}: the new window's page was asked for once" "$(asked "${P}/popup")" 1
    check "${WHAT}: a step names the tab that was opened" '[.items[].step.opened_tabs[]?] | any(endswith("/popup"))' "${ITEMS}"
    equal "${WHAT}: the flow went on in its own tab: the site got the later click once" "$(asked "${P}/after")" 1
    ordinary_end
    if [ "${ALIVE}" -ge 1 ] || [ "${REFUSED}" -ge 1 ]; then not_met "${WHAT}: the browser did not let the new window close itself"; else pass "${WHAT}: the new window closed itself"; fi
}

control chromium page-a.test
control firefox page-b.test

for engine in chromium firefox; do
    host=page-a.test
    if [ "${engine}" = firefox ]; then host=page-b.test; fi
    # First: it closes no tab of the flow's own, so its browser is as the control left it.
    popup "${engine}" "${host}"
    closes "${engine}" now "${host}" \
        "window.close(); refused(); setTimeout(alive, 1500);" yes
    closes "${engine}" later "${host}" \
        "setTimeout(function () { window.close(); refused(); setTimeout(alive, 1500); }, 500);" yes
    closes "${engine}" last "${host}" \
        "window.close(); refused(); setTimeout(alive, 1500);" no

    echo "==> ${engine}: the next request, to the site where tabs were closed (nothing is booked to it)"
    program "/s088/${engine}/next" "<h1>Next</h1>${WORDS}"
    fetch "http://${host}:8091/s088/${engine}/next" 3 "\"persona\":{\"engines\":[\"${engine}\"]}"
    if [ "${STATUS}" = 202 ]; then
        rid="$(value .id)"
        job_end "$(value .job_id)" 240
        call GET "/v1/results/${rid}"
    fi
    note "HTTP ${STATUS} after ${TOOK} s: $(value '{outcome, reason, attempts: [.attempts[]? | {persona, outcome, reason}]} | tostring')"
    check "${engine}: the next page is read at the first try" '.outcome == "ok" and (.attempts | length) == 1'
done

finish
