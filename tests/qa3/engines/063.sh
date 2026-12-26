#!/usr/bin/env bash
# try: a button drawn by the server gets its handler later: what the click says, and what each wait_for does about it
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# One page, a button "Order the table" that is in the markup at once. Its script
# attaches the handler later (and then adds <meta name="hydrated">, which is
# never shown). Per browser:
#   soon     handler 2 s after the load, no wait: the click comes after the
#            pace's floor of 2 s and the server gets the order.
#   early    handler 25 s after the load: the first click is ok and does
#            nothing; after wait_for on the hidden meta a second click orders.
#   ms       the same page, wait_for ms 27000, then the click.
#   netload  the handler waits for a fetch begun with the page, answered 20 s
#            later: wait_for network_idle, then the click.
#   netlate  the same fetch begun 1.5 s after the load (the page was quiet in
#            between): wait_for network_idle, then the click. "Until no request
#            ran for half a second" (openapi, WaitForStep).
#   offnow   the button is drawn disabled and enabled 25 s after the load; a
#            click at once says ok only if the button got it.
#   offwait  the same button, wait_for #buy:enabled, then the click.

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {}; // by run: what the page heard, and what the server got
const of = (run) => (record[run] ??= { heard: [], got: [] });

const style = `body{font:16px/1.5 sans-serif;margin:32px;max-width:40em}
button{font:inherit;padding:12px 24px}
button:disabled{color:#888}
#record{display:none}`;

const script = `
const query = new URL(location.href).searchParams;
const run = query.get('run');
const how = query.get('how');
const after = Number(query.get('after'));
const start = Number(query.get('start'));
const buy = document.getElementById('buy');
const heard = [];
let ready = false;
let loaded = 0;
function tell(type, more) {
  const entry = { n: heard.length + 1, type, ready, since_load: loaded ? Math.round(performance.now() - loaded) : null, ...more };
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  fetch('/heard?run=' + run, { method: 'POST', body: JSON.stringify(entry) });
}
for (const type of ['pointerdown', 'click'])
  document.addEventListener(type, (event) => tell(type, { on: event.target.id || event.target.localName, trusted: event.isTrusted }), true);
function hydrate() {
  buy.addEventListener('click', () => {
    fetch('/order?run=' + run, { method: 'POST' }).then(() => { document.getElementById('state').textContent = 'Your order is in.'; });
  });
  buy.disabled = false;
  ready = true;
  const mark = document.createElement('meta');
  mark.name = 'hydrated';
  document.head.append(mark);
  tell('ready');
}
function ask() {
  fetch('/data?run=' + run + '&ms=20000').then((answer) => answer.json()).then(hydrate);
  document.body.dataset.asked = '1';
  tell('asked');
}
addEventListener('load', () => {
  loaded = performance.now();
  tell('load');
  if (how === 'data' && start > 0) setTimeout(ask, start);
  if (how === 'timer' || how === 'disabled') setTimeout(hydrate, after);
});
if (how === 'data' && start === 0) ask();
`;

const html = (disabled) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>Tide tables</title><link rel="stylesheet" href="/style.css"></head><body>
<main><h1>Tide tables</h1><p>The printed table for the coming year, sent by post to your door.</p>
<p><button type="button" id="buy"${disabled ? ' disabled' : ''}>Order the table</button></p>
<p id="state">Nothing is ordered yet.</p></main>
<pre id="record">[]</pre>
<script src="/page.js"></script></body></html>`;

const answer = (res, type, body, status = 200) => {
  res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
  res.end(body);
};

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run');
  let text = '';
  req.on('data', (chunk) => { text += chunk; });
  req.on('end', () => {
    if (url.pathname === '/table') answer(res, 'text/html; charset=utf-8', html(url.searchParams.get('how') === 'disabled'));
    else if (url.pathname === '/style.css') answer(res, 'text/css', style);
    else if (url.pathname === '/page.js') answer(res, 'text/javascript', script);
    else if (url.pathname === '/heard' && run) {
      of(run).heard.push(JSON.parse(text));
      answer(res, 'text/plain', 'ok');
    } else if (url.pathname === '/order' && req.method === 'POST' && run) {
      of(run).got.push('order');
      console.log(`GOT ${run} order`);
      answer(res, 'text/plain', 'ok');
    } else if (url.pathname === '/data' && run) {
      setTimeout(() => answer(res, 'application/json', '{"price":12}'), Number(url.searchParams.get('ms')));
    } else if (url.pathname === '/record') answer(res, 'application/json', JSON.stringify(record));
    else answer(res, 'text/plain', 'no such page', 404);
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# record_of <run>: the page's record (in the order it was heard) and the server's.
record_of() {
    get http://try-a.test/record | jq -c --arg run "$1" '.[$run] // {heard: [], got: []} | .heard |= sort_by(.n)'
}
# came <run> <number of clicks> <number of orders>
came() {
    [ "$(record_of "$1" | jq --argjson c "$2" --argjson o "$3" '([.heard[] | select(.type == "click")] | length) >= $c and (.got | length) >= $o' 2> /dev/null)" = true ]
}

# flow <engine> <run> <query> <steps json after the goto> <steps with the goto>:
# leaves SEEN = {got, heard, items}. 1 when what the checks stand on is missing.
flow() {
    local engine="$1" run="$2" query="$3" steps="$4" count="$5" items rec made
    SEEN='{"got":[],"heard":[],"items":[]}'
    echo "==> ${run}"
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"timeout_ms\":120000,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500},\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/table?run=${run}&${query}\"},${steps}]}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 200
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="$(jq -c '[.items[] | {step, attempts: [.result.attempts[]?.engine]}]' <<< "${BODY}" 2> /dev/null)"
    # A message of the page may be on its way still: wait for the clicks the ok steps made,
    # and for the order where every step said ok. Under `offnow` ok may come with no click.
    case "${run}" in
    *-offnow) sleep 2 ;;
    *)
        made="$(jq '[.[] | select(.step.action == "click" and .step.ok == true)] | length' <<< "${items}" 2> /dev/null)"
        until_true 10 "${run}: the page's clicks have arrived" came "${run}" "${made:-0}" 0
        if [ "$(jq 'length > 0 and all(.[] | select(.step.action != "final"); .step.ok == true)' <<< "${items}" 2> /dev/null)" = true ]; then
            for _ in $(seq 1 5); do
                if came "${run}" 1 1; then break; fi
                sleep 1
            done
        fi
        ;;
    esac
    rec="$(record_of "${run}")"
    SEEN="$(jq -cn --argjson items "${items:-[]}" --argjson rec "${rec:-null}" \
        '{got: ($rec.got // []), heard: ($rec.heard // []), items: $items}')"
    # Never pass because something was missing: the page came, its script ran, the first click or wait ran.
    if [ "$(jq --argjson count "${count}" '(.items | length) == $count + 1 and (.heard | any(.type == "load"))
        and .items[0].step.ok == true and (.items[1].step.ok | type) == "boolean"' <<< "${SEEN}")" != true ]; then
        fail "${run}: the page came and the step after the goto ran" "${SEEN}"$'\n'"${BODY}"
        return 1
    fi
    equal "${run}: done by ${engine}" "$(jq -r '[.items[].attempts[]] | unique | join(",")' <<< "${SEEN}")" "${engine}"
    note "${run}: ok=$(jq -c '[.items[] | select(.step.action != "final") | .step.ok]' <<< "${SEEN}") ms=$(jq -c '[.items[] | select(.step.action != "final") | .step.duration_ms]' <<< "${SEEN}") errors=$(jq -c '[.items[].step.error | select(. != null)]' <<< "${SEEN}")"
    note "${run}: heard=$(jq -c '[.heard[] | [.type, .on, .ready, .since_load]]' <<< "${SEEN}") got=$(jq -c '.got' <<< "${SEEN}")"
}

click='{"action":"click","selector":"#buy","timeout_ms":15000}'
idle='{"action":"wait_for","network_idle":true,"timeout_ms":60000}'
on() { echo "{\"action\":\"wait_for\",\"selector\":\"$1\",\"timeout_ms\":60000}"; }

all_ok='[.items[] | select(.step.action != "final") | .step.ok] | length > 0 and all(. == true)'
clicks='[.heard[] | select(.type == "click")]'

# waited <run>: after a wait, one click that found the handler, and one order.
waited() {
    check "$1: every step is ok" "${all_ok}" "${SEEN}"
    check "$1: the page heard one click on the button, a person's, after its handler was there" \
        "${clicks} | length == 1 and .[0].on == \"buy\" and .[0].trusted == true and .[0].ready == true" "${SEEN}"
    check "$1: the server got the order once" '.got == ["order"]' "${SEEN}"
}

for engine in chromium firefox; do
    run="${engine}-soon"
    if flow "${engine}" "${run}" 'how=timer&after=2000' "${click}" 2; then
        check "${run}: every step is ok" "${all_ok}" "${SEEN}"
        check "${run}: the click came 2 s or more after the load (the pace's floor, spec §10.5)" \
            "${clicks} | length == 1 and .[0].on == \"buy\" and .[0].trusted == true and .[0].since_load >= 2000" "${SEEN}"
        check "${run}: the server got the order once" '.got == ["order"]' "${SEEN}"
    fi

    run="${engine}-early"
    if flow "${engine}" "${run}" 'how=timer&after=25000' "${click},$(on 'meta[name=hydrated]'),${click}" 4; then
        if [ "$(jq "${clicks} | .[0].ready == true" <<< "${SEEN}")" = true ]; then
            not_met "${run}: the first click did not come before the handler"
        else
            check "${run}: every step is ok, the wait for a mark that is never shown too" "${all_ok}" "${SEEN}"
            check "${run}: the page heard two clicks, one before the handler and one after, and no third" \
                "${clicks} | map(.ready) == [false, true] and all(.on == \"buy\" and .trusted == true)" "${SEEN}"
            check "${run}: the server got the order once" '.got == ["order"]' "${SEEN}"
        fi
    fi

    run="${engine}-ms"
    if flow "${engine}" "${run}" 'how=timer&after=25000' "{\"action\":\"wait_for\",\"ms\":27000,\"timeout_ms\":60000},${click}" 3; then
        waited "${run}"
    fi

    run="${engine}-netload"
    if flow "${engine}" "${run}" 'how=data&start=0' "${idle},${click}" 3; then
        waited "${run}"
    fi

    run="${engine}-netlate"
    if flow "${engine}" "${run}" 'how=data&start=1500' "$(on 'body[data-asked]'),${idle},${click}" 4; then
        if [ "$(jq '(.heard | any(.type == "asked")) and .items[1].step.ok == true and .items[2].step.ok == true' <<< "${SEEN}")" != true ]; then
            fail "${run}: the page's request began and both waits were ok" "${SEEN}"
        else
            waited "${run}"
        fi
    fi

    run="${engine}-offnow"
    if flow "${engine}" "${run}" 'how=disabled&after=25000' "${click}" 2; then
        if [ "$(jq '.heard | any(.type == "ready")' <<< "${SEEN}")" = true ] && [ "$(jq "${clicks} | any(.ready == true)" <<< "${SEEN}")" = true ]; then
            not_met "${run}: the button was enabled when the click came"
        else
            check "${run}: a click on the disabled button says ok only if the button got a click" \
                ".items[1].step.ok == false or (${clicks} | any(.on == \"buy\"))" "${SEEN}"
            check "${run}: the server got no order" '.got == []' "${SEEN}"
        fi
    fi

    run="${engine}-offwait"
    if flow "${engine}" "${run}" 'how=disabled&after=25000' "$(on '#buy:enabled'),${click}" 3; then
        waited "${run}"
    fi
done
finish
