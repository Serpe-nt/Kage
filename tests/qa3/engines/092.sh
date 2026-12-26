#!/usr/bin/env bash
# try: wait_for network_idle on pages that differ in one thing (an answer not read, a beacon, an icon, a slow or late request), both engines, and level-3 fetches
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"

S=http://try-a.test:8080

cat > "${OUT}/site.mjs" <<'SITE'
import http from 'node:http';

const t0 = Date.now();
const log = [];
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
);

// One case differs from `read` (or `control`) in one thing.
const post = "{ method: 'POST', body: 'x=1' }";
const read = (n) => `send('${n}', '/answer', ${post}, true);`;
const left = (n) => `send('${n}', '/answer', ${post}, false);`;
const three = read('a') + read('b') + read('c');
const CASES = {
  control: '',
  read: three,
  unread: read('a') + read('b') + left('c'),
  // As `unread`, but its answer may be stored (no cache-control: no-store), and as a GET.
  stored: read('a') + read('b') + `send('c', '/answer', ${post}, false, '&store=1');`,
  unreadget: read('a') + read('b') + "send('c', '/answer', {}, false);",
  empty: read('a') + read('b') + `send('c', '/answer', ${post}, false, '&status=204');`,
  beacon: three + "rec('beacon queued ' + navigator.sendBeacon('/answer?c=beacon&n=beacon', 'x=1'));",
  noicon: three,
  slow5: read('a') + read('b') + "send('c', '/slow', {}, true, '&ms=5000');",
  // Head and first part at once, the end after 8 s, and the page reads it.
  slowbody: read('a') + read('b') + "send('c', '/slow', {}, true, '&ms=8000&parts=1');",
  seen: left('a') + left('b') + left('c') + "send('data', '/slow', {}, true, '&ms=20000');",
  late: '',
};

const page = (name) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Stock list</title>
${name === 'noicon' || name === 'seen' ? '' : `<link rel="icon" type="image/png" href="/icon.png?c=${name}">`}
<style>body { font-family: sans-serif; margin: 2rem; } button { padding: .6rem 1rem; margin-right: 1rem; } li { line-height: 1.6; }</style>
</head><body>
<h1>Stock list</h1>
<p>A small page of a shop with a few words on it, so that it reads as a page with something to read.</p>
<button id="go" type="button">Load the totals</button><button id="mark" type="button">Note it</button>
<ul id="rec"></ul>
<script>
const rec = (text) => {
  const line = document.createElement('li');
  line.textContent = text + ' at ' + Math.round(performance.now()) + ' ms';
  document.getElementById('rec').append(line);
};
const send = (n, path, options, readIt, more = '') =>
  fetch(path + '?c=${name}&n=' + n + more, options).then((answer) => {
    rec(n + ' answered ' + answer.status);
    if (readIt) return answer.text().then(() => rec(n + ' read'));
    return undefined;
  });
${CASES[name]}
document.getElementById('go').addEventListener('click', () => {
  rec('go clicked');
  send('totals', '/slow', {}, true, '&ms=12000');
});
document.getElementById('mark').addEventListener('click', () => send('mark', '/mark', {}, true));
</script>
</body></html>`;

http
  .createServer((request, response) => {
    const url = new URL(request.url, 'http://try-a.test:8080');
    if (url.pathname === '/__log') {
      response.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' });
      response.end(JSON.stringify(log));
      return;
    }
    const entry = { m: request.method, u: url.pathname + url.search, in: Date.now() - t0, out: null, gone: false };
    log.push(entry);
    response.on('finish', () => { entry.out = Date.now() - t0; });
    response.on('close', () => { if (entry.out === null) entry.gone = true; });
    const answer = (status, type, body) => {
      const headers = url.searchParams.has('store') ? {} : { 'cache-control': 'no-store' };
      if (status !== 204) {
        headers['content-type'] = type;
        headers['content-length'] = Buffer.byteLength(body);
      }
      response.writeHead(status, headers);
      response.end(status === 204 ? undefined : body);
    };
    request.resume();
    request.on('end', () => {
      const name = url.searchParams.get('c');
      if (url.pathname === '/page' && Object.hasOwn(CASES, name)) answer(200, 'text/html; charset=utf-8', page(name));
      else if (url.pathname === '/icon.png') answer(200, 'image/png', png);
      else if (url.pathname === '/answer') answer(Number(url.searchParams.get('status') ?? 200), 'application/json', '{"ok":true}');
      else if (url.pathname === '/slow' && url.searchParams.has('parts')) {
        response.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' });
        response.write('{"total":');
        setTimeout(() => response.end('3}'), Number(url.searchParams.get('ms')));
      } else if (url.pathname === '/slow') setTimeout(() => answer(200, 'application/json', '{"total":3}'), Number(url.searchParams.get('ms')));
      else if (url.pathname === '/mark') answer(200, 'application/json', '{"noted":true}');
      else answer(404, 'text/plain', 'not here');
    });
  })
  .listen(8080, () => console.log('listening'));
SITE

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

server_log() { get "${S}/__log"; }
# The requests of the server since entry $1, times in ms after the first (the page).
since() {
    server_log | jq -c --argjson n "$1" '.[$n:]'
}
times() {
    jq -r '(.[0].in // 0) as $t | .[] | "\(.m) \(.u)  came \(.in - $t)  answered \(if .out == null then (if .gone then "never (hung up)" else "not yet" end) else .out - $t end)"' <<< "$1"
}
record() { grep -o '<li>[^<]*</li>' <<< "$1" | sed 's/<[^>]*>//g'; }

# Until every request since entry $1 is answered or hung up, at most 30 s: a
# wait that ended at once leaves its slow request on the way.
settle() {
    local end=$((SECONDS + 30))
    while [ "$(since "$1" | jq 'all(.[]; .out != null or .gone)')" != true ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 1; done
}

# How many requests of its own the page makes at its load (late: at the click).
expected() {
    case "$1" in
    control) echo 0 ;;
    beacon | seen) echo 4 ;;
    late) echo 1 ;;
    *) echo 3 ;;
    esac
}

SUMMARY=''

# flow <engine> <case> <timeout of wait_for in ms>
flow() {
    local engine="$1" name="$2" wait_ms="$3" go=false before spec items step ok duration paced waited error
    local request log dom made answered tag="$1/$2"
    [ "${name}" = late ] && go=true
    echo
    echo "=== ${tag}"
    before="$(server_log | jq length)"
    spec="$(jq -cn --arg e "${engine}" --arg u "${S}/page?c=${name}&e=${engine}" --argjson w "${wait_ms}" --argjson go "${go}" '
        {type: "flow", level: 3, max_retries: 0, persona: {engines: [$e]}, behavior: {dwell_ms: 500},
         timeout_ms: 150000, include: ["dom"],
         actions: ([{action: "goto", url: $u}]
            + (if $go then [{action: "click", selector: "#go"}] else [] end)
            + [{action: "wait_for", network_idle: true, timeout_ms: $w}, {action: "click", selector: "#mark"}])}')"
    job "${spec}"
    if [ -z "${JOB}" ]; then fail "${tag}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 240
    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    request="$(value '.items[] | select(.step.action == "final") | .request_id // empty')"
    settle "${before}"
    log="$(since "${before}")"
    BODY=''
    [ -n "${request}" ] && call GET "/v1/results/${request}"
    dom="$(value '.dom_html // empty')"

    if [ "$(jq -r '[.items[] | select(.step.action == "goto" and .step.ok == true)] | length' <<< "${items}")" != 1 ] ||
        [ "$(jq --arg u "/page?c=${name}&e=${engine}" '[.[] | select(.u == $u)] | length' <<< "${log}")" -lt 1 ]; then
        fail "${tag}: the page came" "items: ${items}"$'\n'"server: ${log}"
        return
    fi
    equal "${tag}: the engine asked for ran the flow" "$(value '.attempts[-1].engine // empty')" "${engine}"
    if [ "${name}" = late ] && [ "$(jq -r '[.items[] | select(.step.action == "click")][0].step.ok' <<< "${items}")" != true ]; then
        fail "${tag}: the click that starts the request is ok" "items: ${items}"
        return
    fi

    step="$(jq -c '.items[] | select(.step.action == "wait_for") | .step' <<< "${items}")"
    ok="$(jq -r '.ok' <<< "${step}")"
    duration="$(jq -r '.duration_ms // 0' <<< "${step}")"
    paced="$(jq -r '.paced_ms // 0' <<< "${step}")"
    waited=$((duration - paced))
    error="$(jq -r '.error // ""' <<< "${step}")"
    note "wait_for: ok=${ok} duration=${duration} ms, of it paced=${paced} ms, waited=${waited} ms ${error}"
    note "the server (ms after the page was asked for):"
    times "${log}" | sed 's/^/       /'
    note "the page's record:"
    record "${dom}" | sed 's/^/       /'

    made="$(jq --arg c "c=${name}&n=" '[.[] | select((.u | contains($c)) and (.u | startswith("/mark") | not))] | length' <<< "${log}")"
    answered="$(jq --arg c "c=${name}&n=" '[.[] | select((.u | contains($c)) and (.u | startswith("/mark") | not) and .out != null)] | length' <<< "${log}")"
    SUMMARY+="${tag}: ok=${ok} waited=${waited} ms requests=${made} answered=${answered} ${error}"$'\n'
    # late: a hang-up of its one slow request is judged by the check of the end.
    if [ "${made}" != "$(expected "${name}")" ] || { [ "${name}" != late ] && [ "${answered}" != "${made}" ]; }; then
        not_met "${tag}: the page made $(expected "${name}") requests and the server answered all (made ${made}, answered ${answered})"
        return
    fi
    # kage-api jobs/request.rs, WaitForStep: "Until no request ran for half a second."
    equal "${tag}: wait_for network_idle is ok (the server answers every request)" "${ok}" true
    if [ "${ok}" = true ] && { [ "${name}" = late ] || [ "${name}" = slow5 ] || [ "${name}" = slowbody ] || [ "${name}" = seen ]; }; then
        # The click after the wait tells the server when the wait had ended.
        check "${tag}: the wait said ok only after the slow answer (no request ran)" \
            '([.[] | select(.u | startswith("/slow"))][0]) as $slow | ([.[] | select(.u | startswith("/mark"))][0]) as $mark
             | $slow.out != null and $mark != null and $mark.in >= $slow.out' "${log}"
    fi
}

# plain <engine> <case>: a level-3 fetch with the documented wait (contract:
# "load, then no request for 500 ms").
plain() {
    local engine="$1" name="$2" before log tag="fetch $1/$2"
    echo
    echo "=== ${tag}"
    before="$(server_log | jq length)"
    fetch "${S}/page?c=${name}&e=fetch-${engine}" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"wait\":{\"until\":\"network_idle\"},\"timeout_ms\":30000,\"max_retries\":0,\"include\":[\"dom\"],\"cache_ttl_s\":0"
    log="$(since "${before}")"
    note "HTTP ${STATUS} after ${TOOK} s: $(value '{outcome, reason, attempts: [.attempts[]? | {outcome, reason, engine, total_ms}]} | tostring')"
    times "${log}" | sed 's/^/       /'
    SUMMARY+="${tag}: HTTP ${STATUS} outcome=$(value '.outcome // empty') reason=$(value '.reason // empty') took=${TOOK} s"$'\n'
    if [ "$(jq '[.[] | select(.u | startswith("/answer"))] | length == 3 and all(.[]; .out != null)' <<< "${log}")" != true ]; then
        not_met "${tag}: the page made its three requests and the server answered them"
        return
    fi
    equal "${tag}: the engine asked for made it" "$(value '.attempts[-1].engine // empty')" "${engine}"
    check "${tag}: a fetch that waits for an idle network gets its page" '.outcome == "ok" and (.dom_html // "" | contains("Stock list"))'
}

for engine in chromium firefox; do
    for name in control noicon read unread stored unreadget empty beacon slow5 slowbody late; do
        flow "${engine}" "${name}" 15000
    done
    # The page as it was seen: unread posts, no icon, data after 20 s.
    flow "${engine}" seen 45000
done
for engine in chromium firefox; do
    plain "${engine}" read
    plain "${engine}" unread
done

echo
echo "--- all cases"
printf '%s' "${SUMMARY}"
finish
