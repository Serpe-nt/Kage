#!/usr/bin/env bash
# try: a flow is cancelled in every phase (waiting, goto, typing, before and after the click, long wait, captures, the end), both engines
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA_SEED:-${RANDOM}}"
RANDOM="${SEED}"
note "seed ${SEED}"

up || exit 3

# A site of the try's own: every page is named by its tag, the log says when a
# request came (t) and when its answer had gone (done), and the form tells the
# site of the first key pressed in it (/ping/<tag>).
cat > "${OUT}/site065.mjs" <<'JS'
import http from 'node:http';
const log = [];
const page = (title, body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1>${body}` +
  '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>';
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      if (url.pathname === '/__log') {
        res.end(JSON.stringify(log));
        return;
      }
      const entry = { t: Date.now(), method: req.method, path: url.pathname, body: Buffer.concat(chunks).toString('utf8').slice(0, 300), done: null };
      log.push(entry);
      console.log(entry.t, entry.method, req.url);
      const [, kind, tag] = url.pathname.split('/');
      const send = (status, body) =>
        setTimeout(() => {
          res.writeHead(status, { 'content-type': 'text/html; charset=utf-8' });
          res.end(body, () => { entry.done = Date.now(); });
        }, Number(url.searchParams.get('ms') ?? '0'));
      if (kind === 'page') send(200, page(tag, `<p id="here">This is ${tag}.</p>`));
      else if (kind === 'form')
        send(200, page(tag, `<form method="post" action="/send/${tag}?ms=${Number(url.searchParams.get('sent') ?? '0')}"><input id="name" name="name" size="80"> <button id="send">Send</button></form>` +
          `<script>document.querySelector('#name').addEventListener('keydown', () => fetch('/ping/${tag}'), { once: true });</script>`));
      else if (kind === 'send') send(200, page('Sent', '<p id="sent">It was taken.</p>'));
      else if (kind === 'ping') send(200, '');
      else send(404, page('Not here', ''));
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site065.mjs" || exit 3
S=http://try-a.test

sitelog() { get "${S}/__log"; }
count() { sitelog | jq --arg p "$1" --arg m "${2:-GET}" '[.[] | select(.path == $p and .method == $m)] | length'; }
seen() { [ "$(count "$@")" -ge 1 ]; }
# came <path> [method]: when the site got its first such request (ms).
came() { sitelog | jq --arg p "$1" --arg m "${2:-GET}" '[.[] | select(.path == $p and .method == $m)][0].t // 0'; }
now() { date +%s%3N; }
pause_ms() { sleep "$(awk -v ms="$1" 'BEGIN { print ms / 1000 }')"; }

go() { printf '{"action":"goto","url":"%s%s"}' "${S}" "$1"; }
ms() { printf '{"action":"wait_for","ms":%s}' "$1"; }
CLICK='{"action":"click","selector":"#send"}'
typing() { printf '{"action":"type","selector":"#name","text":"%s"}' "$1"; }
HOOK="\"webhook\":{\"url\":\"${HOOKS}/065\",\"secret\":\"${HOOK_SECRET}\"}"
# flow <persona or session member> <steps>: starts it; leaves JOB.
flow() {
    job "{\"type\":\"flow\",\"level\":3,\"timeout_ms\":120000,\"behavior\":{\"dwell_ms\":2000},$1,${HOOK},\"actions\":[$2]}"
    if [ -z "${JOB}" ]; then fail "a flow was accepted" "HTTP ${STATUS} ${BODY}"; fi
}
taken_up() { call GET "/v1/jobs/${1}/items?results=false" && [ "$(value '.items[0] | .state == "running" or .started_at != null or .not_before != null')" = true ]; }

# cancel_now <tag> <job>: cancels; leaves T0 and T1, the moments before and after.
cancel_now() {
    local before
    call GET "/v1/jobs/$2"
    before="$(value .state)"
    T0="$(now)"
    call POST "/v1/jobs/$2/cancel"
    T1="$(now)"
    expect 200 "3: $1: the cancel is taken"
    note "$1: the job was ${before}; the cancel answered $(value .state) after $((T1 - T0)) ms"
    case "${before}" in
    queued | running | paused) ;;
    *) not_met "$1: the job had ended (${before}) before the cancel" ;;
    esac
}
# still_open <tag> <path> <method>: the answer to that request had not gone
# when the cancel was answered: the phase is caught.
still_open() {
    local open
    open="$(sitelog | jq --arg p "$2" --arg m "$3" --argjson t "${T1}" '[.[] | select(.path == $p and .method == $m)][0] | .done == null or .done > $t')"
    if [ "${open}" = true ]; then note "$1: $3 $2 was still under way"; else not_met "$1: $3 $2 had been answered before the cancel was"; fi
}
# cancelled_books <tag> <job> <seconds the job may take, or ''> <attempts>
cancelled_books() {
    local tag="$1" id="$2" within="$3" attempts="$4" took rid first
    job_end "${id}" 90
    took=$((($(now) - T0) / 1000))
    note "${tag}: ended ${took} s after the cancel"
    if [ -n "${within}" ]; then
        equal "4: ${tag}: the job ends without waiting for the step (within ${within} s)" "$([ "${took}" -le "${within}" ] && echo yes || echo "no, ${took} s")" yes
    fi
    check "3: ${tag}: the job is cancelled, and every item counted so" '.state == "cancelled" and .items.total > 0 and .items.cancelled == .items.total'
    first="$(jq --compact-output --sort-keys '{state, finished_at, items}' <<< "${BODY}")"
    call GET "/v1/jobs/${id}/items?results=false"
    check "3: ${tag}: every item is cancelled" '(.items | length) > 0 and all(.items[]; .state == "cancelled")'
    note "${tag}: the steps say ok=$(jq --compact-output '[.items[].step.ok]' <<< "${BODY}") request ids $(jq --compact-output '[.items[] | .request_id != null]' <<< "${BODY}")"
    rid="$(value '.items[-1].request_id // empty')"
    if [ -z "${rid}" ]; then
        fail "3: ${tag}: the flow's request is named on its last item" "${BODY}"
    else
        call GET "/v1/results/${rid}"
        note "${tag}: result HTTP ${STATUS} $(value '[.state, .outcome, .reason, [.attempts[]? | [.outcome, .reason]]] | tostring')"
        check "3: ${tag}: the request has ended provider_error, cancelled" '.state != "running" and .outcome == "provider_error" and .reason == "cancelled"'
        if [ "${attempts}" = 0 ]; then
            check "1: ${tag}: no attempt was made" '(.attempts | length) == 0'
        else
            check "3: ${tag}: the one attempt in its record is the cut one" '(.attempts | length) == 1 and .attempts[0].reason == "cancelled"'
        fi
    fi
    call POST "/v1/jobs/${id}/cancel"
    expect 200 "6: ${tag}: a second cancel is answered"
    equal "6: ${tag}: and changes nothing" "$(jq --compact-output --sort-keys '{state, finished_at, items}' <<< "${BODY}")" "${first}"
}

LONG_TEXT='the quick brown fox jumps over the lazy dog and runs back home again before dark'

engine_round() {
    local e="$1" P S_ONE HOLD TARGET delay rid began held next
    P="\"persona\":{\"engines\":[\"${e}\"]}"
    S_ONE="\"session_id\":\"s065-${e}\""
    echo "==> ${e}"
    call POST /v1/sessions "{\"id\":\"s065-${e}\",\"persona\":{\"engines\":[\"${e}\"]}}"
    case "${STATUS}" in 2*) note "session s065-${e}" ;; *) fail "a session on ${e}" "HTTP ${STATUS} ${BODY}" ;; esac

    echo "--- ${e}: control, no cancel"
    flow "${P}" "$(go "/form/ctl-${e}"),$(typing "hello-${e}"),${CLICK},{\"action\":\"wait_for\",\"selector\":\"#sent\"},$(go "/page/after-ctl-${e}"),{\"action\":\"extract\"}"
    [ -n "${JOB}" ] || finish
    job_end "${JOB}" 120
    check "control: ${e}: the flow succeeds" '.state == "succeeded"'
    equal "control: ${e}: the form came once" "$(count "/send/ctl-${e}" POST)" 1
    equal "control: ${e}: the step after it asked for its page" "$(count "/page/after-ctl-${e}")" 1
    equal "control: ${e}: the site heard the typing" "$([ "$(count "/ping/ctl-${e}")" -ge 1 ] && echo yes)" yes
    call POST "/v1/jobs/${JOB}/cancel"
    expect 200 "6: ${e}: the cancel of a job that has ended is answered"
    check "6: ${e}: as it ended" '.state == "succeeded" and .items.cancelled == 0'

    echo "--- ${e}: cancel while the flow waits for its persona"
    flow "${S_ONE}" "$(go "/page/hold-${e}"),$(ms 12000),$(go "/page/after-hold-${e}")"
    HOLD="${JOB}"
    until_true 90 "the holder's page is asked for" seen "/page/hold-${e}"
    flow "${S_ONE}" "$(go "/page/wait-${e}")"
    TARGET="${JOB}"
    until_true 30 "the second flow of the session is taken up" taken_up "${TARGET}"
    pause_ms 1500
    cancel_now "waiting-${e}" "${TARGET}"
    call GET "/v1/jobs/${HOLD}"
    if [ "$(value .state)" != running ]; then not_met "waiting-${e}: the holder had ended, so nothing proves the other waited"; fi
    equal "1: waiting-${e}: the site was not asked for the waiting flow" "$(count "/page/wait-${e}")" 0
    cancelled_books "waiting-${e}" "${TARGET}" 8 0
    job_end "${HOLD}" 90
    check "2: waiting-${e}: the holder is left alone and succeeds" '.state == "succeeded"'

    echo "--- ${e}: cancel during the first goto"
    flow "${P}" "$(go "/page/goto-${e}?ms=8000"),$(ms 1000),$(go "/page/after-goto-${e}")"
    until_true 90 "the first page is asked for" seen "/page/goto-${e}"
    cancel_now "goto-${e}" "${JOB}"
    still_open "goto-${e}" "/page/goto-${e}" GET
    cancelled_books "goto-${e}" "${JOB}" 5 1

    echo "--- ${e}: cancel while the text is typed"
    flow "${P}" "$(go "/form/type-${e}"),$(typing "${LONG_TEXT}"),${CLICK},$(go "/page/after-type-${e}")"
    until_true 90 "a key went down in the form" seen "/ping/type-${e}"
    cancel_now "typing-${e}" "${JOB}"
    note "typing-${e}: the cancel was sent $((T0 - $(came "/ping/type-${e}"))) ms after the first key"
    cancelled_books "typing-${e}" "${JOB}" '' 1

    echo "--- ${e}: cancel before the first click"
    flow "${P}" "$(go "/form/pre-${e}"),$(ms 6000),${CLICK},$(go "/page/after-pre-${e}")"
    until_true 90 "the form is asked for" seen "/form/pre-${e}"
    delay=$((RANDOM % 4000))
    note "preclick-${e}: the cancel comes ${delay} ms later"
    pause_ms "${delay}"
    cancel_now "preclick-${e}" "${JOB}"
    equal "2: preclick-${e}: no form had come when the cancel was answered" "$(count "/send/pre-${e}" POST)" 0
    cancelled_books "preclick-${e}" "${JOB}" '' 1

    echo "--- ${e}: cancel just after the click that sends the form"
    flow "${P}" "$(go "/form/sent-${e}?sent=7000"),${CLICK},{\"action\":\"wait_for\",\"selector\":\"#sent\"},$(go "/page/after-sent-${e}")"
    until_true 90 "the form has come" seen "/send/sent-${e}" POST
    cancel_now "sent-${e}" "${JOB}"
    still_open "sent-${e}" "/send/sent-${e}" POST
    cancelled_books "sent-${e}" "${JOB}" '' 1

    echo "--- ${e}: cancel during a long wait_for, then the persona again"
    flow "${S_ONE}" "$(go "/page/long-${e}"),{\"action\":\"wait_for\",\"selector\":\"#never\",\"timeout_ms\":25000},$(go "/page/after-long-${e}")"
    until_true 90 "the page of the long wait is asked for" seen "/page/long-${e}"
    # The dwell is 4 s at its 95th percentile: 8 s is well inside the wait.
    pause_ms 8000
    cancel_now "longwait-${e}" "${JOB}"
    cancelled_books "longwait-${e}" "${JOB}" 8 1
    CALL_LIMIT=150 call POST /v1/fetch "{\"url\":\"${S}/page/next-${e}\",\"level\":3,${S_ONE}}"
    note "longwait-${e}: the next fetch: HTTP ${STATUS} after ${TOOK} s, $(value '[.outcome, .reason, [.attempts[]? | [.outcome, .reason]]] | tostring')"
    check "4: longwait-${e}: the persona serves again" '.outcome == "ok"'
    check "4: longwait-${e}: with one attempt, none refused" '(.attempts | length) == 1 and .attempts[0].reason != "context_busy"'
    began="$(came "/page/long-${e}")"
    next="$(came "/page/next-${e}")"
    held=$((next - began))
    note "longwait-${e}: the next page was asked ${held} ms after the flow's page"
    equal "4: longwait-${e}: the persona was given nothing before the step was over" "$([ "${held}" -ge 25000 ] && echo yes || echo "no, after ${held} ms")" yes

    echo "--- ${e}: cancel among the captures"
    flow "${P}" "$(go "/page/cap-${e}"),{\"action\":\"screenshot\"},{\"action\":\"extract\"},{\"action\":\"screenshot\"},{\"action\":\"pdf\"},{\"action\":\"extract\"},$(ms 6000),$(go "/page/after-cap-${e}")"
    until_true 90 "the page to capture is asked for" seen "/page/cap-${e}"
    delay=$((1500 + RANDOM % 5000))
    note "captures-${e}: the cancel comes ${delay} ms later"
    pause_ms "${delay}"
    cancel_now "captures-${e}" "${JOB}"
    cancelled_books "captures-${e}" "${JOB}" '' 1
    note "captures-${e}: requests stored for the job (b): $(sql "SELECT count(*), count(*) FILTER (WHERE spec ? 'step') FROM requests WHERE job_id = '${JOB}'")"

    echo "--- ${e}: cancel at the end, the last step's form not yet answered"
    flow "${P}" "$(go "/form/end-${e}?sent=7000"),${CLICK}"
    until_true 90 "the form has come" seen "/send/end-${e}" POST
    delay=$((500 + RANDOM % 2500))
    note "end-${e}: the cancel comes ${delay} ms later"
    pause_ms "${delay}"
    cancel_now "end-${e}" "${JOB}"
    still_open "end-${e}" "/send/end-${e}" POST
    job_end "${JOB}" 90
    note "c: end-${e}: a cancel after the last step's click ends the job $(value .state)"
    if [ "$(value .state)" = cancelled ]; then
        cancelled_books "end-${e}" "${JOB}" '' 1
    else
        check "3: end-${e}: else it succeeded, whole" '.state == "succeeded" and .items.cancelled == 0 and .items.succeeded == .items.total'
    fi
}

engine_round chromium
engine_round firefox

echo "==> what the site was asked, in the end"
# The last step a cancelled flow could still be at ended with the session's next
# fetch; this is the time in which something that runs again would show.
sleep 15
LOG="$(sitelog)"
n() { jq --arg p "$1" --arg m "${2:-GET}" '[.[] | select(.path == $p and .method == $m)] | length' <<< "${LOG}"; }
for e in chromium firefox; do
    for path in page/hold page/goto form/type form/pre form/sent page/long page/cap form/end; do
        equal "5: ${e}: /${path} was asked once" "$(n "/${path}-${e}")" 1
    done
    for tag in wait after-goto after-type after-pre after-sent after-long after-cap; do
        equal "2: ${e}: /page/${tag} was never asked" "$(n "/page/${tag}-${e}")" 0
    done
    equal "2: ${e}: no form after a cancel while typing" "$(n "/send/type-${e}" POST)" 0
    equal "2: ${e}: no form after a cancel before the click" "$(n "/send/pre-${e}" POST)" 0
    equal "5: ${e}: the form of the cut click came once" "$(n "/send/sent-${e}" POST)" 1
    equal "5: ${e}: the form of the last step came once" "$(n "/send/end-${e}" POST)" 1
done
equal "7: /robots.txt was never asked for" "$(jq '[.[] | select(.path == "/robots.txt")] | length' <<< "${LOG}")" 0
none "5: no flow's request has two attempts" \
    "SELECT r.id, r.url, count(a.id) FROM requests r JOIN jobs j ON j.id = r.job_id JOIN attempts a ON a.request_id = r.id WHERE j.kind = 'flow' GROUP BY r.id HAVING count(a.id) > 1"

books
if [ "${_failed}" -gt 0 ]; then
    echo "==> the server on cancels"
    klog | grep -i 'cancel\|context_busy\|context_conflict' | cut -c 1-400 | tail -n 40
    echo "==> the sidecars on flows that broke"
    for one in browser-chromium browser-firefox; do klog "${one}" | grep -i 'flow\|"level":50' | cut -c 1-400 | tail -n 15; done
    echo "==> what the site got"
    jq --raw-output '.[] | "\(.t) \(.method) \(.path) done=\(.done)"' <<< "${LOG}"
fi
finish
