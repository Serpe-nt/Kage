#!/usr/bin/env bash
# try: a page whose body never ends (one short line a second): read it, click it, leave it; the flow ends in its time and the persona's next fetch is sound, both browsers
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

S=http://try-a.test

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const t0 = Date.now();
const log = [];
const note = (entry) => log.push({ ms: Date.now() - t0, ...entry });

const css = `body{font:16px sans-serif;max-width:40em;margin:24px}
button,a.go{display:block;width:240px;height:48px;margin:16px 0}
pre{height:5em;overflow:auto;white-space:pre-wrap;font-size:11px}
li{line-height:1.5}`;

// Every page keeps what it heard, in order, and tells its server. It waits for
// neither DOMContentLoaded nor load: the live page has neither.
const js = `(() => {
  const run = new URLSearchParams(location.search).get('run');
  const tell = (type, id, trusted) => {
    const lines = document.querySelectorAll('#feed li').length;
    const said = type + ' ' + id + ' trusted=' + trusted + ' state=' + document.readyState + ' lines=' + lines;
    const record = document.getElementById('heard');
    if (record) record.textContent += said + ';';
    fetch('/heard?' + new URLSearchParams({ run, page: location.pathname, type, id, trusted,
      state: document.readyState, lines }), { method: 'POST', keepalive: true });
  };
  document.addEventListener('click', (event) => {
    tell('click', event.target.id || event.target.nodeName, event.isTrusted);
    if (event.target.id !== 'like') return;
    const sent = document.createElement('p');
    sent.id = 'sent';
    sent.textContent = 'Noted, thank you.';
    document.getElementById('said').replaceChildren(sent);
  }, true);
  document.addEventListener('keydown', (event) => tell('keydown', event.key, event.isTrusted), true);
  window.addEventListener('pagehide', () => tell('pagehide', 'page', true));
  tell('ready', 'page', true);
})();`;

const head = (title) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="icon" href="data:,"><link rel="stylesheet" href="/site.css"></head><body>`;

const script = (run) => `<script src="/app.js?run=${run}"></script>`;

const finished = (title, body, run) =>
  `${head(title)}<main>${body}<pre id="heard"></pre></main>${script(run)}</body></html>`;

http
  .createServer((request, response) => {
    const url = new URL(request.url, 'http://try-a.test');
    const run = url.searchParams.get('run') ?? '';
    const send = (status, type, body) => {
      response.writeHead(status, {
        'content-type': type,
        'content-length': Buffer.byteLength(body),
        'cache-control': 'no-store',
      });
      response.end(body);
    };
    request.resume();
    if (url.pathname === '/__log') return send(200, 'application/json', JSON.stringify(log));
    if (url.pathname === '/site.css') return send(200, 'text/css', css);
    if (url.pathname === '/app.js') return send(200, 'text/javascript', js);
    if (url.pathname === '/heard') {
      note({ path: '/heard', ...Object.fromEntries(url.searchParams) });
      response.writeHead(204);
      return response.end();
    }
    note({ path: url.pathname, run, method: request.method });
    const html = 'text/html; charset=utf-8';
    if (url.pathname === '/start')
      return send(200, html, finished('Front page', `<h1>The town paper</h1>
<p>News of the town, the market and the weather, read by the people who live here.</p>
<a id="go" class="go" href="/live?run=${run}">Follow the live report</a>`, run));
    if (url.pathname === '/done')
      return send(200, html, finished('Weather', `<h1 id="done">The weather</h1>
<p>Dry in the morning, a few showers later in the day, and a light wind from the west.</p>`, run));
    if (url.pathname === '/after')
      return send(200, html, finished('Market', `<h1 id="after">Market day</h1>
<p>The market is open on Saturday from eight until two, with bread, cheese and flowers.</p>`, run));
    if (url.pathname !== '/live') return send(404, 'text/plain', 'not here');

    // Chunked and never ended: the whole page but its end, then a line a second.
    response.writeHead(200, { 'content-type': html, 'cache-control': 'no-store' });
    response.write(`${head('Live report')}<main><h1 id="live">Live from the market square</h1>
<p>Our reporter writes a line whenever something happens. The page stays open while the fair lasts.</p>
<button id="like" type="button">I am following</button>
<a id="leave" class="go" href="/done?run=${run}">On to the weather</a>
<div id="said"></div><pre id="heard"></pre></main>
<!-- ${'The fair of the town is held every summer. '.repeat(30)} -->
${script(run)}
<h2>Latest</h2><ul id="feed">
`);
    let line = 0;
    const timer = setInterval(() => {
      line += 1;
      response.write(`<li id="n${line}">Line ${line}: the band is playing by the fountain and the stalls are busy this afternoon. ${'People come and go between the stalls, and the smell of fresh bread is in the air. '.repeat(2)}</li>\n`);
    }, 1000);
    // The bench's proxy keeps its own connection to here when its client goes,
    // so that this says nothing about when the browser closed.
    response.on('close', () => clearInterval(timer));
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

server_log() { get "${S}/__log"; }
count() { jq --arg run "$1" "[.[] | select(.run == \$run and ($2))] | length" <<< "${LOG}" 2> /dev/null; }
record() { grep -o '<pre id="heard">[^<]*</pre>' <<< "$1" | sed 's/<[^>]*>//g' | tr ';' '\n'; }
feed_lines() { grep -o '<li id="n[0-9]*"' <<< "$1" | wc -l; }
show_server() { jq -c --arg run "$1" '.[] | select(.run == $run)' <<< "${LOG}" 2> /dev/null | head -n 60 | sed 's/^/     server | /'; }

# step <index> <jq of .step>
step() { jq -r ".items[$1].step | $2" <<< "${ITEMS}" 2> /dev/null; }
# result <jq of the item>: leaves RESULT, the stored result that item names.
result() {
    local id
    id="$(jq -r "[.items[] | select($1)][0].request_id // empty" <<< "${ITEMS}" 2> /dev/null)"
    RESULT=''
    if [ -n "${id}" ]; then
        call GET "/v1/results/${id}"
        RESULT="${BODY}"
    fi
}
in_result() { jq -r "$1" <<< "${RESULT}" 2> /dev/null; }

# seen <run>: after a failed check, the items, the server's record and the page's
# record from the last capture there is.
seen() {
    local n id
    printf '%s' "${ITEMS:-}" | head -c 2500 | sed 's/^/     items  | /'
    echo
    LOG="$(server_log)"
    show_server "$1"
    n="$(jq '[.items[] | select(.request_id != null)] | length' <<< "${ITEMS:-}" 2> /dev/null)"
    while [ "${n:-0}" -gt 0 ]; do
        n=$((n - 1))
        id="$(jq -r "[.items[] | select(.request_id != null)][${n}].request_id" <<< "${ITEMS}")"
        call GET "/v1/results/${id}"
        if [ -n "$(record "$(value '.dom_html // empty')")" ]; then
            record "$(value '.dom_html // empty')" | sed 's/^/     page   | /'
            return
        fi
    done
    echo "     page   | no capture holds a record"
}
# told <failures before> <run>: the records, where a check failed since.
told() { if [ "${_failed}" -gt "$1" ]; then seen "$2"; fi; }

# flow <tag> <actions>: in the session; leaves ITEMS. Fails when it does not end in its time.
flow() {
    local tag="$1" actions="$2" spec begun
    spec="$(jq -cn --arg s "${SESSION}" --argjson a "${actions}" \
        '{type: "flow", level: 3, session_id: $s, max_retries: 0, behavior: {dwell_ms: 2000, typos: false},
          timeout_ms: 120000, include: ["dom"], actions: $a}')"
    ITEMS=''
    begun="${SECONDS}"
    job "${spec}"
    if [ -z "${JOB}" ]; then fail "${tag}: the flow was taken" "expected: a job"$'\n'"got: HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 150
    if [ "${HELD}" != true ]; then
        call GET "/v1/jobs/${JOB}/items"
        ITEMS="${BODY}"
        seen "${run}"
        call POST "/v1/jobs/${JOB}/cancel"
        return 1
    fi
    equal "${tag}: the flow ended within its 120 s and a little for its turn (took $((SECONDS - begun)) s)" \
        "$([ $((SECONDS - begun)) -le 140 ] && echo yes || echo no)" yes
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    jq -r '.items[] | "     step \(.step.action) ok=\(.step.ok) ms=\(.step.duration_ms) paced=\(.step.paced_ms) outcome=\(.outcome) \(.step.error // "")"' <<< "${ITEMS}" | cut -c 1-400
}

# in_time <tag> <actions>: no step that ran took more than its budget and the grace.
in_time() {
    local over
    over="$(jq -c --argjson a "$2" \
        '[.items[] | select(.step.action != "final") | .step] | to_entries
         | map(select(.value.duration_ms != null)
               | select(.value.duration_ms - (.value.paced_ms // 0) > ($a[.key].timeout_ms + 2500))
               | {step: .key, action: .value.action, duration_ms: .value.duration_ms, paced_ms: .value.paced_ms, budget_ms: $a[.key].timeout_ms})' \
        <<< "${ITEMS}" 2> /dev/null)"
    equal "$1: every step that ran ended within its own time" "${over}" '[]'
}

# all_ok <tag> <number of steps>
all_ok() {
    check "$1: all $2 steps are ok" \
        "[.items[] | select(.step.action != \"final\") | .step.ok] | length == $2 and all(. == true)" "${ITEMS}"
    if [ "${HELD}" != true ]; then
        seen "${run}"
        return 1
    fi
}

# clicked <tag> <run>: the click on the unfinished page, at the page's and the server's end.
clicked() {
    local tag="$1" run="$2" state
    LOG="$(server_log)"
    state="$(jq -r --arg run "${run}" '[.[] | select(.run == $run and .path == "/heard" and .type == "click" and .id == "like")][0].state // empty' <<< "${LOG}")"
    equal "${tag}: the server got the page's word of exactly one click on the button" \
        "$(count "${run}" '.path == "/heard" and .type == "click" and .id == "like"')" 1
    equal "${tag}: that click was a person's (trusted)" \
        "$(count "${run}" '.path == "/heard" and .type == "click" and .id == "like" and .trusted == "true"')" 1
    if [ -n "${state}" ] && [ "${state}" != loading ]; then
        not_met "${tag}: the page was still arriving at the click (readyState ${state})"
    fi
    equal "${tag}: the live page was asked for once" "$(count "${run}" '.path == "/live"')" 1
}

# next <tag> <run>: the persona's next request, a fetch in the same session.
next() {
    local tag="$1" run="$2"
    CALL_LIMIT=90 call POST /v1/fetch "{\"url\":\"${S}/after?run=${run}\",\"level\":3,\"session_id\":\"${SESSION}\",\"include\":[\"dom\"],\"behavior\":{\"dwell_ms\":1000,\"scroll_depth\":0},\"timeout_ms\":45000,\"max_retries\":0}"
    note "${tag}: the next fetch: HTTP ${STATUS} after ${TOOK} s: $(value '{outcome, reason, status, final_url, attempts: [.attempts[]? | {outcome, reason, total_ms}]} | tostring')"
    expect 200 "${tag}: the next fetch answers"
    check "${tag}: the next fetch got its own page, whole and ok" \
        ".outcome == \"ok\" and .status == 200 and .final_url == \"${S}/after?run=${run}\" and (.dom_html // \"\" | contains(\"Market day\") and contains(\"</html>\"))"
    equal "${tag}: it was made by the same persona" "$(value '.persona.id // empty')" "${PERSONA}"
    equal "${tag}: and by the same browser" "$(value '.attempts[-1].engine // empty')" "${ENGINE}"
    sleep 2 # what a late hand would still send has no event to wait for
    LOG="$(server_log)"
    equal "${tag}: the server was asked once for the next page" "$(count "${run}" '.path == "/after"')" 1
    equal "${tag}: the next page's script ran and told its server" \
        "$(count "${run}" '.path == "/heard" and .type == "ready" and .page == "/after"')" 1
    equal "${tag}: the next page heard no click and no key of the flow" \
        "$(count "${run}" '.path == "/heard" and (.type == "click" or .type == "keydown")')" 0
    [ "${HELD}" = true ] || show_server "${run}"
}

# Reading, clicking and reading again on the live page; used by two flows.
read_and_click='[
    {"action":"wait_for","selector":"#n10","timeout_ms":30000},
    {"action":"extract","include":["dom"],"timeout_ms":30000},
    {"action":"click","selector":"#like","timeout_ms":20000},
    {"action":"wait_for","selector":"#sent","timeout_ms":15000},
    {"action":"extract","include":["dom"],"timeout_ms":30000}]'

# two_captures <tag> <index of the first extract> <index of the second>
two_captures() {
    local tag="$1" first second url
    result ".seq == $(jq -r ".items[$2].seq" <<< "${ITEMS}")"
    first="$(in_result '.dom_html // empty')"
    note "${tag}: first capture: truncated=$(in_result .truncated) missing=$(in_result '.missing | tostring')"
    url="$(in_result '.final_url // empty')"
    equal "${tag}: the first capture is of the live page" "${url%%\?*}" "${S}/live"
    equal "${tag}: the first capture reads the page (heading and at least ten lines)" \
        "$(grep -q 'Live from the market square' <<< "${first}" && [ "$(feed_lines "${first}")" -ge 10 ] && echo yes || echo "no: $(feed_lines "${first}") lines")" yes
    result ".seq == $(jq -r ".items[$3].seq" <<< "${ITEMS}")"
    second="$(in_result '.dom_html // empty')"
    note "${tag}: the page's record: $(record "${second}" | tr '\n' ';')"
    equal "${tag}: the second capture holds more of the page than the first" \
        "$([ "$(feed_lines "${second}")" -gt "$(feed_lines "${first}")" ] && echo yes || echo "no: $(feed_lines "${first}") then $(feed_lines "${second}") lines")" yes
    equal "${tag}: the second capture shows the page heard the click" \
        "$(record "${second}" | grep -c '^click like trusted=true ')" 1
}

for ENGINE in chromium firefox; do
    echo
    echo "=== ${ENGINE}"
    SESSION="try073-${ENGINE}"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"persona\":{\"engines\":[\"${ENGINE}\"]},\"domain\":\"try-a.test\"}"
    expect 201 "${ENGINE}: a session is opened"
    PERSONA="$(value '.persona.id // empty')"
    [ "${HELD}" = true ] && [ -n "${PERSONA}" ] || continue
    equal "${ENGINE}: the session's persona has that browser" "$(value .persona.engine)" "${ENGINE}"

    # A: come to it by a link, read, click, leave by a link.
    tag="${ENGINE} by link and away"
    run="${ENGINE}-away"
    echo "--- ${tag}"
    actions="$(jq -cn --arg u "${S}/start?run=${run}" --argjson mid "${read_and_click}" \
        '[{action: "goto", url: $u, timeout_ms: 30000}, {action: "click", selector: "#go", timeout_ms: 20000}]
         + $mid
         + [{action: "click", selector: "#leave", timeout_ms: 20000},
            {action: "wait_for", selector: "#done", timeout_ms: 20000}]')"
    before="${_failed}"
    if flow "${tag}" "${actions}"; then
        in_time "${tag}" "${actions}"
        if all_ok "${tag}" 9; then
            two_captures "${tag}" 3 6
            clicked "${tag}" "${run}"
            equal "${tag}: the server was asked once for the page the flow left for" "$(count "${run}" '.path == "/done"')" 1
            note "${tag}: the live page said pagehide $(count "${run}" '.path == "/heard" and .type == "pagehide" and .page == "/live"') time(s)"
            result '.step.action == "final"'
            equal "${tag}: the final page is the one after the live page" "$(in_result .final_url)" "${S}/done?run=${run}"
            equal "${tag}: the final page is ok" "$(in_result .outcome)" ok
            equal "${tag}: the engine of the session ran the flow" "$(in_result '.attempts[-1].engine')" "${ENGINE}"
            told "${before}" "${run}"
        fi
    fi

    # B: come to it by a link and end the flow on it.
    tag="${ENGINE} ends on it"
    run="${ENGINE}-stay"
    echo "--- ${tag}"
    actions="$(jq -cn --arg u "${S}/start?run=${run}" --argjson mid "${read_and_click}" \
        '[{action: "goto", url: $u, timeout_ms: 30000}, {action: "click", selector: "#go", timeout_ms: 20000}] + $mid')"
    before="${_failed}"
    if flow "${tag}" "${actions}"; then
        in_time "${tag}" "${actions}"
        if all_ok "${tag}" 7; then
            two_captures "${tag}" 3 6
            clicked "${tag}" "${run}"
            result '.step.action == "final"'
            note "${tag}: final page: outcome=$(in_result .outcome) reason=$(in_result .reason) status=$(in_result .status) truncated=$(in_result .truncated) missing=$(in_result '.missing | tostring')"
            equal "${tag}: the final page is ok" "$(in_result .outcome)" ok
            equal "${tag}: the final page is the live one, as far as it had come" \
                "$(in_result '.dom_html // "" | contains("Live from the market square") and contains("id=\"n10\"")')" true
            equal "${tag}: the engine of the session ran the flow" "$(in_result '.attempts[-1].engine')" "${ENGINE}"
            told "${before}" "${run}"
        fi
    fi
    next "${tag}" "${ENGINE}-next-stay"

    # C: typed. The documents do not say whether a goto to a page that is shown
    # and never finished is ok; either way it ends in the step's time.
    tag="${ENGINE} typed"
    run="${ENGINE}-typed"
    echo "--- ${tag}"
    actions="$(jq -cn --arg u "${S}/live?run=${run}" --argjson mid "${read_and_click}" \
        '[{action: "goto", url: $u, timeout_ms: 20000}] + $mid')"
    before="${_failed}"
    if flow "${tag}" "${actions}"; then
        in_time "${tag}" "${actions}"
        LOG="$(server_log)"
        equal "${tag}: the site was asked for the live page once" "$(count "${run}" '.path == "/live"')" 1
        went="$(step 0 .ok)"
        if [ "${went}" = true ]; then
            note "${tag}: the goto to the unfinished page is ok"
            if all_ok "${tag}" 6; then
                two_captures "${tag}" 2 5
                clicked "${tag}" "${run}"
            fi
        elif [ "${went}" = false ]; then
            note "${tag}: the goto to the unfinished page failed: $(step 0 .error | head -n 1)"
            equal "${tag}: the goto that failed says it was the time" \
                "$(step 0 '.error // "" | test("timeout|did not finish within"; "i")')" true
            check "${tag}: no step after the failed one ran" \
                '[.items[1:][] | select(.step.action != "final") | .step.ok] | length == 5 and all(. == null)' "${ITEMS}"
        else
            fail "${tag}: the goto ran" "expected: step.ok true or false"$'\n'"got: ${ITEMS}"
        fi
        result '.step.action == "final"'
        note "${tag}: final page: outcome=$(in_result .outcome) reason=$(in_result .reason) status=$(in_result .status) truncated=$(in_result .truncated) dom lines=$(feed_lines "$(in_result '.dom_html // empty')")"
        told "${before}" "${run}"
    fi
    next "${tag}" "${ENGINE}-next-typed"

    call DELETE "/v1/sessions/${SESSION}"
done

finish
