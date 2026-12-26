#!/usr/bin/env bash
# try: a click to a page that never answers, and to a site that closes the connection, then the same persona's next flow, both browsers
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# Per engine, one session, so that every flow is the same persona's:
#   never   click, then a wait_for: the step and the flow say timeout, flow_acted, one attempt
#   next    the next flow of that persona types, clicks and is ok
#   last    the click is the last step: timeout, flow_acted, and the flow does not hang
#   shut    https, closed as the browser's hello arrives: navigation_failed at once
#   cut     http, closed before any answer (the proxy says an empty 502): the same
#   shutl   the closed one as the last step: never `ok` with another page than the shop's
#   after   the next flow again

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
import net from 'node:net';

const [mode] = process.argv.slice(2);
const say = (what) => console.log(JSON.stringify(what));

const page = (run, never) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Corner shop</title>
<link rel="icon" href="data:,">
<style>body{font:16px sans-serif;max-width:40em;margin:24px}a,button,input{display:block;width:260px;height:40px;margin:18px 0}
pre{white-space:pre-wrap;font-size:11px}</style></head><body><main>
<h1>Corner shop</h1>
<p>Kettles, pots and other things for the kitchen.</p>
<a id="never" href="http://${never}:8080/never?run=${run}">The warehouse list</a>
<a id="shut" href="https://try-d.test/shut?run=${run}">The maker's page</a>
<a id="cut" href="http://try-e.test:8080/cut?run=${run}">The old catalogue</a>
<label for="q">What are you looking for?</label><input id="q" autocomplete="off">
<button id="add" type="button">Add to the list</button>
<p id="said">Your list is empty.</p>
<pre id="heard"></pre>
</main><script>
const heard = [];
const tell = (t, at, trusted, value) => {
  heard.push({ t, at, trusted, value });
  document.getElementById('heard').textContent = JSON.stringify(heard);
  fetch('/heard?run=${run}', { method: 'POST', keepalive: true, body: JSON.stringify({ t, at, trusted, value }) });
};
document.addEventListener('click', (e) => tell('click', e.target.id || e.target.nodeName, e.isTrusted, ''), true);
document.addEventListener('input', (e) => tell('input', e.target.id, e.isTrusted, e.target.value), true);
document.getElementById('add').addEventListener('click', async () => {
  await fetch('/add?run=${run}', { method: 'POST', body: document.getElementById('q').value });
  const done = document.createElement('p');
  done.id = 'added';
  done.textContent = 'It is on your list.';
  document.getElementById('said').replaceWith(done);
});
</script></body></html>`;

if (mode === 'shut') {
  net.createServer((socket) => {
    socket.on('error', () => {});
    socket.once('data', () => {
      say({ what: 'closed' });
      socket.destroy();
    });
  }).listen(443, () => say({ what: 'listening' }));
} else {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://x');
    const run = url.searchParams.get('run');
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      if (mode === 'never') return say({ run, what: url.pathname });
      if (mode === 'cut') {
        say({ run, what: url.pathname });
        return req.socket.destroy();
      }
      say({ run, what: url.pathname, body, cookie: req.headers.cookie ?? '' });
      if (url.pathname === '/start') {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store',
          'set-cookie': `visit=${run}; Path=/; Max-Age=3600` });
        return res.end(page(run, url.searchParams.get('never')));
      }
      res.writeHead(url.pathname === '/heard' || url.pathname === '/add' ? 204 : 404);
      res.end();
    });
  });
  server.requestTimeout = 0;
  server.keepAliveTimeout = 120000;
  server.listen(8080, () => say({ what: 'listening' }));
}
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" shop || exit 3
serve try-b.test "${OUT}/site.mjs" never || exit 3
serve try-c.test "${OUT}/site.mjs" never || exit 3
serve try-d.test "${OUT}/site.mjs" shut || exit 3
serve try-e.test "${OUT}/site.mjs" cut || exit 3

ENGINE=''
SESSION=''
PERSONA=''
NEVER=''
ITEMS=''
RUN=''
FINAL='{}'
SECS=0
FAILED_BEFORE=0

# server <host> <run> [path]: the lines that server printed of that run, one JSON each.
server() { served "$1" | grep '^{' | jq -c --arg run "$2" --arg path "${3:-}" 'select(.run == $run and ($path == "" or .what == $path))' 2> /dev/null; }
count() { server "$@" | grep -c .; }
step() { jq -r ".items[$1].step.$2 | if . == null then \"\" else tostring end" <<< "${ITEMS}" 2> /dev/null; }
steps() { jq -r '.items[] | [.seq, .step.action, .step.ok, .step.duration_ms, .step.paced_ms, (.step.error // .error // "")] | @tsv' <<< "${ITEMS}" 2> /dev/null; }
# document_of <item>: the document that item's result holds, or nothing.
document_of() {
    local id
    id="$(jq -r ".items[$1].request_id // empty" <<< "${ITEMS}" 2> /dev/null)"
    [ -n "${id}" ] || return 0
    call GET "/v1/results/${id}"
    [ "${STATUS}" = 200 ] && value '.dom_html // empty'
}

# flow <name> <actions after the goto, JSON>: runs it in the session; leaves ITEMS, FINAL, RUN and SECS.
# The first two items are always the goto and an extract: the proof that the shop came.
flow() {
    local began actions document
    RUN="$1-${ENGINE}" ITEMS='{"items":[]}' FINAL='{}' FAILED_BEFORE="${_failed}"
    echo "--> ${RUN}"
    actions="$(jq -nc --arg url "http://try-a.test:8080/start?run=${RUN}&never=${NEVER}" --argjson rest "$2" \
        '[{action: "goto", url: $url}, {action: "extract"}] + $rest')"
    job "$(jq -nc --arg session "${SESSION}" --argjson actions "${actions}" \
        '{type: "flow", level: 3, session_id: $session, timeout_ms: 120000, behavior: {dwell_ms: 2000}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "${RUN}: the flow is taken" "expected: a job"$'\n'"got: HTTP ${STATUS} ${BODY}"; return 1; fi
    began="${SECONDS}"
    job_end "${JOB}" 200
    SECS=$((SECONDS - began))
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    printf '%s\n' "${ITEMS}" > "${OUT}/${RUN}-items.json"
    FINAL="$(jq -c '.items[-1].result // {}' <<< "${ITEMS}" 2> /dev/null)"
    note "${RUN}: ${SECS} s; outcome $(value .outcome "${FINAL}"), reason $(value .reason "${FINAL}"), status $(value .status "${FINAL}"), final_url $(value .final_url "${FINAL}")"
    steps | sed 's/^/     /'
    document="$(document_of 1)"
    if [ "$(step 0 ok)" != true ] || [ "$(step 1 ok)" != true ] || ! grep -q 'Corner shop' <<< "${document}"; then
        fail "${RUN}: the shop came and was read before anything else" "expected: goto and extract ok, the shop's document"$'\n'"got: ${ITEMS:0:2500}"
        return 1
    fi
    pass "${RUN}: the shop came and was read before anything else"
    equal "${RUN}: the session's persona, of that engine, in one attempt" \
        "$(jq -c '[.persona.id, [.attempts[]?.engine]]' <<< "${FINAL}" 2> /dev/null)" "[\"${PERSONA}\",[\"${ENGINE}\"]]"
}
# shown: after a flow with a failed check, what there is to judge it by.
shown() {
    [ "${_failed}" -gt "${FAILED_BEFORE}" ] || return 0
    note "${RUN}: result: $(jq -c 'del(.dom_html)' <<< "${FINAL}" | head -c 2000)"
    note "${RUN}: shop's record: $(server try-a.test "${RUN}" | tr '\n' ' ' | head -c 1500)"
}
# clicked <link>: the click is ok, took no page load's time, and the page heard it once.
clicked() {
    equal "${RUN}: the click is ok" "$(step 2 ok)" true
    equal "${RUN}: the click step did not wait for the page (under 20 s, got $(step 2 duration_ms) ms)" \
        "$([ "$(step 2 duration_ms || echo 999999)" -lt 20000 ] 2> /dev/null && echo yes)" yes
    until_true 10 "${RUN}: the page's word of the click reaches its server" _heard_click "$1"
    equal "${RUN}: the page heard one trusted click on #$1" \
        "$(server try-a.test "${RUN}" /heard | jq -s --arg at "$1" '[.[] | .body | fromjson | select(.t == "click" and .at == $at and .trusted)] | length')" 1
}
_heard_click() { server try-a.test "${RUN}" /heard | jq -e -s --arg at "$1" 'any(.[]; .body | fromjson | .t == "click" and .at == $at)'; }

# ended <outcome>: how an acted flow that was stopped ends.
ended() {
    equal "${RUN}: the flow ends $1, flow_acted" "$(jq -c '[.outcome, .reason]' <<< "${FINAL}" 2> /dev/null)" "[\"$1\",\"flow_acted\"]"
}
# failed_wait <prefix> <max ms> [part of the address]: the wait_for behind the click.
failed_wait() {
    local error duration
    error="$(step 3 error)" duration="$(step 3 duration_ms)"
    equal "${RUN}: the wait_for is not ok" "$(step 3 ok)" false
    equal "${RUN}: its error begins with $1" "$(case "${error}" in "$1"*) echo "$1" ;; *) echo "${error}" ;; esac)" "$1"
    equal "${RUN}: it ended within $2 ms (got ${duration})" "$([ "${duration:-999999}" -lt "$2" ] && echo yes)" yes
    if [ -n "${3:-}" ]; then
        equal "${RUN}: its error names the address" "$(grep -q -F "$3" <<< "${error}" && echo "$3" || echo "${error}")" "$3"
    fi
}

never_waited() {
    flow never '[{"action":"click","selector":"#never"},{"action":"wait_for","selector":"#arrived","timeout_ms":20000}]' || { shown; return; }
    clicked never
    failed_wait timeout 32000
    ended timeout
    equal "${RUN}: the dead address was asked for once" "$(count "${NEVER}" "${RUN}" /never)" 1
    equal "${RUN}: the shop was asked for once" "$(count try-a.test "${RUN}" /start)" 1
    shown
}

never_last() {
    flow last '[{"action":"click","selector":"#never"}]' || { shown; return; }
    clicked never
    ended timeout
    equal "${RUN}: the flow ended without waiting out its 120 s (under 90 s, got ${SECS})" "$([ "${SECS}" -lt 90 ] && echo yes)" yes
    equal "${RUN}: the dead address was asked for once" "$(count "${NEVER}" "${RUN}" /never)" 1
    shown
}

closed_waited() {
    local name="$1" link="$2" host="$3" before
    before="$(served try-d.test | grep -c '"closed"')"
    flow "${name}" "[{\"action\":\"click\",\"selector\":\"#${link}\"},{\"action\":\"wait_for\",\"selector\":\"#arrived\",\"timeout_ms\":30000}]" || { shown; return; }
    clicked "${link}"
    failed_wait navigation_failed 20000 "${host}"
    ended provider_error
    check "${RUN}: the attempt says the page did not load" \
        '.attempts[0].reason == "navigation_failed" or .attempts[0].reason == "connection_failed"' "${FINAL}"
    if [ "${link}" = cut ]; then
        check "${RUN}: and keeps the 502 the browser saw" '.attempts[0].status == 502' "${FINAL}"
        equal "${RUN}: the site was reached" "$([ "$(count try-e.test "${RUN}" /cut)" -ge 1 ] && echo yes)" yes
    else
        equal "${RUN}: the site closed a connection of this flow's" "$([ "$(served try-d.test | grep -c '"closed"')" -gt "${before}" ] && echo yes)" yes
    fi
    shown
}

closed_last() {
    local document outcome
    flow shutl '[{"action":"click","selector":"#shut"}]' || { shown; return; }
    clicked shut
    outcome="$(value .outcome "${FINAL}")"
    if [ -z "${outcome}" ] || [ "${outcome}" = null ]; then
        fail "${RUN}: the flow has an outcome" "expected: an outcome"$'\n'"got: ${FINAL}"
    elif [ "${outcome}" = ok ]; then
        document="$(document_of -1)"
        equal "${RUN}: ended ok, so what it hands out is the shop's page and no error page" \
            "$(grep -q 'Corner shop' <<< "${document}" && echo shop || echo "final_url $(value .final_url "${FINAL}"): ${document:0:600}")" shop
    else
        pass "${RUN}: the flow does not end ok on the browser's error page (${outcome}, $(value .reason "${FINAL}"))"
    fi
    equal "${RUN}: it did not hang (under 90 s, got ${SECS})" "$([ "${SECS}" -lt 90 ] && echo yes)" yes
    shown
}

# next_flow <name> <earlier run>: what the next flow of the same persona finds.
next_flow() {
    local document record
    flow "$1" '[{"action":"type","selector":"#q","text":"blue kettle"},{"action":"click","selector":"#add"},
        {"action":"wait_for","selector":"#added","timeout_ms":15000},{"action":"extract"}]' || { shown; return; }
    equal "${RUN}: every step is ok" "$(jq -c '[.items[:-1][].step.ok] | [length, all(. == true)]' <<< "${ITEMS}")" '[6,true]'
    equal "${RUN}: the flow ends ok, on its own page" "$(jq -c '[.outcome, .final_url]' <<< "${FINAL}")" \
        "[\"ok\",\"http://try-a.test:8080/start?run=${RUN}&never=${NEVER}\"]"
    equal "${RUN}: its goto took no time of an earlier load (under 25 s, got $(step 0 duration_ms) ms)" \
        "$([ "$(step 0 duration_ms || echo 999999)" -lt 25000 ] 2> /dev/null && echo yes)" yes
    document="$(document_of 5)"
    record="$(sed -n 's~.*<pre id="heard">\([^<]*\)</pre>.*~\1~p' <<< "${document}")"
    equal "${RUN}: the page heard the text, trusted, and one click on #add" \
        "$(jq -c '[([.[] | select(.t == "input" and .at == "q" and .trusted)] | last | .value), ([.[] | select(.t == "click" and .at == "add" and .trusted)] | length)]' <<< "${record}" 2> /dev/null)" \
        '["blue kettle",1]'
    equal "${RUN}: the server got the text once" "$(server try-a.test "${RUN}" /add | jq -s -c '[.[].body]')" '["blue kettle"]'
    equal "${RUN}: the cookie of the earlier visit came along" \
        "$(server try-a.test "${RUN}" /start | jq -r 'if (.cookie | test("visit=")) then "yes" else "no cookie: " + .cookie end')" yes
    equal "${RUN}: the earlier flow's page was not asked for again" "$(count try-a.test "$2" /start)" 1
    shown
}

for ENGINE in chromium firefox; do
    echo "==> ${ENGINE}"
    NEVER=try-b.test
    [ "${ENGINE}" = firefox ] && NEVER=try-c.test
    SESSION="try074-${ENGINE}"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${ENGINE}\"]}}"
    expect 201 "${ENGINE}: a session is opened"
    [ "${HELD}" = true ] || continue
    PERSONA="$(value .persona.id)"
    equal "${ENGINE}: the session's persona is of that engine" "$(value .persona.engine)" "${ENGINE}"

    never_waited
    next_flow next "never-${ENGINE}"
    equal "never-${ENGINE}: still asked for once after the next flow" "$(count "${NEVER}" "never-${ENGINE}" /never)" 1
    never_last
    closed_waited shut shut try-d.test
    closed_waited cut cut try-e.test
    closed_last
    next_flow after "shutl-${ENGINE}"
    equal "last-${ENGINE}: the dead address is still asked for once at the end" "$(count "${NEVER}" "last-${ENGINE}" /never)" 1
done

finish
