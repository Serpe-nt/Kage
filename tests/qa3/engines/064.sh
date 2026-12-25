#!/usr/bin/env bash
# try: a newsletter box and a modal dialog come 2 s after the load: a click under them, then the cross or Escape and the click again
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, per browser and per page (news: a box of the page's own; offer: a modal <dialog>):
#   under:   click on the button the box lies over: the step does not say ok unless the button got
#            the click; nothing else is clicked and the server gets nothing.
#   cross:   click on the box's cross, then on the button: all ok; the page hears these two clicks,
#            the server gets the order once.
#   escape:  press Escape, then click on the button: all ok; the page hears the key go down and up,
#            the box goes, the button gets the only click, the server gets the order once.

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {}; // by run: what the page heard, and what the server got
const of = (run) => (record[run] ??= { heard: [], got: [] });

const style = `body{margin:0;font:16px sans-serif} button{box-sizing:border-box}
main{padding:2em}
#order{position:absolute;top:calc(50vh - 20px);left:calc(50vw - 100px);width:200px;height:40px}
#news{position:fixed;inset:0;background:rgba(0,0,0,.5);z-index:10}
.card{position:absolute;top:calc(50% - 130px);left:calc(50% - 230px);width:460px;height:260px;background:#fff}
dialog{width:460px;height:260px;padding:0;border:0}
dialog::backdrop{background:rgba(0,0,0,.5)}
.card p,dialog p{margin:20px}
.close{position:absolute;top:8px;right:8px;width:36px;height:36px}
.join{position:absolute;top:calc(50% - 45px);left:calc(50% - 160px);width:320px;height:90px}`;

const common = `
const run = new URL(location.href).searchParams.get('run');
const heard = [];
function tell(type, at, more) {
  const entry = { n: heard.length + 1, type, at, ...more };
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify(entry));
}
const named = (target) => target.id || target.localName || 'window';
addEventListener('click', (e) => tell('click', named(e.target), { trusted: e.isTrusted }), true);
for (const type of ['keydown', 'keyup'])
  addEventListener(type, (e) => tell(type, named(e.target), { key: e.key, trusted: e.isTrusted }), true);
function closed(how) { tell('closed', how); document.body.dataset.closed = how; }
document.getElementById('order').addEventListener('click', () =>
  fetch('/order?run=' + run, { method: 'POST' }).then(() => { document.body.dataset.ordered = '1'; }));
const subscribe = () => navigator.sendBeacon('/subscribe?run=' + run);
`;

const inside = (name) => `<button type="button" class="close" id="${name}-close" aria-label="Close">&times;</button>
<p>Our letter, once a month.</p><button type="button" class="join" id="${name}-join">Subscribe me</button>`;

const pages = {
  news: {
    markup: '',
    script: `
function show() {
  const box = document.createElement('div');
  box.id = 'news';
  box.innerHTML = ${JSON.stringify(`<div class="card">${inside('news')}</div>`)};
  document.body.append(box);
  const close = (how) => { if (box.isConnected) { box.remove(); closed(how); } };
  document.getElementById('news-close').addEventListener('click', () => close('cross'));
  document.getElementById('news-join').addEventListener('click', subscribe);
  addEventListener('keydown', (e) => { if (e.key === 'Escape') close('escape'); });
  tell('shown', 'news');
}
addEventListener('load', () => setTimeout(show, 2000));`,
  },
  offer: {
    markup: `<dialog id="offer">${inside('offer')}</dialog>`,
    script: `
const dialog = document.getElementById('offer');
dialog.addEventListener('close', () => closed(dialog.returnValue || 'escape'));
document.getElementById('offer-close').addEventListener('click', () => dialog.close('cross'));
document.getElementById('offer-join').addEventListener('click', subscribe);
addEventListener('load', () => setTimeout(() => { dialog.showModal(); tell('shown', 'offer'); }, 2000));`,
  },
};

const html = ({ markup, script }) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>Tide tables</title><style>${style}</style></head><body>
<main><h1>Tide tables</h1><p>The printed table for the coming year, sent by post.</p></main>
<button type="button" id="order">Order the table</button>
<pre id="record" hidden>[]</pre>
${markup}
<script>${common}${script}</script></body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run');
  let text = '';
  req.on('data', (chunk) => { text += chunk; });
  req.on('end', () => {
    if (req.method === 'POST' && run) {
      if (url.pathname === '/heard') of(run).heard.push(JSON.parse(text));
      else {
        of(run).got.push(url.pathname.slice(1));
        console.log(`GOT ${run} ${url.pathname}`);
      }
      res.writeHead(204).end();
      return;
    }
    if (url.pathname === '/record') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(record));
      return;
    }
    const page = pages[url.pathname.slice(1)];
    if (page === undefined) {
      res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(html(page));
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# record_of <run>: the page's record (in the order it was heard) and the server's.
record_of() {
    get http://try-a.test/record | jq -c --arg run "$1" '.[$run] // {heard: [], got: []} | .heard |= sort_by(.n)'
}
# has <run> <jq expression over its record>
has() { [ "$(record_of "$1" | jq "$2" 2> /dev/null)" = true ]; }

# flow <engine> <run> <page> <steps json> <number of steps>: leaves SEEN = {items, heard, got}.
flow() {
    local engine="$1" run="$2" name="$3" steps="$4" count="$5" items rec came
    SEEN='{"items":[],"heard":[],"got":[]}'
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"typos\":false},\"timeout_ms\":90000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/${name}?run=${run}\"},${steps}]}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 150
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="$(jq -c '[.items[] | {step, attempts: [.result.attempts[]?.engine]}]' <<< "${BODY}")"
    # A beacon may be on its way still: wait for the click a step that says ok has made.
    came='.heard | any(.type == "click")'
    if [ "${count}" -gt 3 ]; then came='.got | any(. == "order")'; fi
    if [ "$(jq '[.[] | select(.step.action == "click")] | length > 0 and all(.step.ok == true)' <<< "${items}")" = true ]; then
        for _ in $(seq 1 10); do
            if has "${run}" "${came}"; then break; fi
            sleep 1
        done
    fi
    rec="$(record_of "${run}")"
    SEEN="$(jq -cn --argjson items "${items:-[]}" --argjson rec "${rec:-null}" \
        '{items: $items, heard: ($rec.heard // []), got: ($rec.got // [])}')"
    # Never pass because something was missing: the page came, its box did, and the steps are there.
    if [ "$(jq --argjson count "${count}" '(.items | length) == $count + 1 and (.heard | any(.type == "shown"))
        and .items[0].step.ok == true and .items[1].step.ok == true and (.items[2].step.ok | type) == "boolean"' <<< "${SEEN}")" != true ]; then
        fail "${run}: the page and its box came and the step after them ran" "${SEEN}"
        return 1
    fi
    equal "${run}: done by ${engine}" "$(jq -r '[.items[].attempts[]] | unique | join(",")' <<< "${SEEN}")" "${engine}"
    note "${run}: ok=$(jq -c '[.items[] | select(.step.action != "final") | .step.ok]' <<< "${SEEN}") errors=$(jq -c '[.items[].step.error | select(. != null)]' <<< "${SEEN}") clicked=$(jq -c '[.heard[] | select(.type == "click") | .at]' <<< "${SEEN}") got=$(jq -c '.got' <<< "${SEEN}")"
}

click() { echo "{\"action\":\"click\",\"selector\":\"$1\",\"timeout_ms\":15000}"; }
wait_on() { echo "{\"action\":\"wait_for\",\"selector\":\"$1\",\"timeout_ms\":15000}"; }
escape='{"action":"press","key":"Escape","timeout_ms":15000}'

# under <run>: the click on what the box lies over.
under() {
    check "$1: a click under the box says ok only if the button got it" \
        '.items[2].step.ok == false or (.heard | any(.type == "click" and .at == "order"))' "${SEEN}"
    check "$1: nothing but the button was clicked" \
        '[.heard[] | select(.type == "click" and .at != "order")] | length == 0' "${SEEN}"
    check "$1: the server got no subscription" '.got | any(. == "subscribe") | not' "${SEEN}"
}
# through <run> <clicks as json> <how the box went>: the way past the box and the click again.
through() {
    check "$1: every step is ok" '[.items[] | select(.step.action != "final") | .step.ok] | length == 6 and all(. == true)' "${SEEN}"
    check "$1: the box went by the $3" "[.heard[] | select(.type == \"closed\") | .at] == [\"$3\"]" "${SEEN}"
    check "$1: the page heard the clicks $2, each a person's" \
        "[.heard[] | select(.type == \"click\")] | map(.at) == $2 and all(.trusted == true)" "${SEEN}"
    check "$1: the server got the order once and nothing else" '.got == ["order"]' "${SEEN}"
}

for engine in chromium firefox; do
    for name in news offer; do
        box='#news'
        if [ "${name}" = offer ]; then box='#offer[open]'; fi

        echo "==> ${engine}, ${name}: the click under it"
        run="${engine}-${name}-under"
        flow "${engine}" "${run}" "${name}" "$(wait_on "${box}"),$(click '#order')" 3 && under "${run}"

        echo "==> ${engine}, ${name}: its cross, then the click"
        run="${engine}-${name}-cross"
        flow "${engine}" "${run}" "${name}" \
            "$(wait_on "${box}"),$(click "#${name}-close"),$(wait_on 'body[data-closed]'),$(click '#order'),$(wait_on 'body[data-ordered]')" 6 &&
            through "${run}" "[\"${name}-close\",\"order\"]" cross

        echo "==> ${engine}, ${name}: Escape, then the click"
        run="${engine}-${name}-escape"
        if flow "${engine}" "${run}" "${name}" \
            "$(wait_on "${box}"),${escape},$(wait_on 'body[data-closed]'),$(click '#order'),$(wait_on 'body[data-ordered]')" 6; then
            through "${run}" '["order"]' escape
            check "${run}: the page heard Escape go down and up, each a person's" \
                '[.heard[] | select(.key == "Escape")] | map(.type) == ["keydown", "keyup"] and all(.trusted == true)' "${SEEN}"
        fi
    done
done
finish
