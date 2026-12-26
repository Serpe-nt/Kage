#!/usr/bin/env bash
# try: a shop's cart by the persona's own hand: one article put in twice, two once, numbers changed, one taken out: each act counts once, and the next flow of the session finds the cart
# limit: 20m
#
# In chromium and in firefox, each in a session of its own.
#   visit 1, /shop: "Add" on the lamp twice in a row, on the chair once, on the rug once (fetch), the
#            "Basket" link in the head; /cart: the lamps to 4 in a select (fetch on change), the rugs to 2
#            with ArrowUp in a number field (fetch on change), the chair out with a form (POST, 303).
#   visit 2, a second flow of the session: /cart, one more rug with its "+" button.
# The page keeps what it heard in #log and tells its server; the server keeps one cart per cookie and
# every change it was asked for, in order.
# Expected: every step ok; the server got each change once, in the order of the steps; the page heard one
# click per click step, on the element named; the captures show the count of that moment (4, then 6); the
# second visit is the same persona with the same cookie and finds 6, and makes it 7.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
import { randomUUID } from 'node:crypto';

const carts = new Map(); // by cookie: sku -> quantity, in the order first put in
const names = { lamp: 'Desk lamp', chair: 'Oak chair', rug: 'Wool rug' };
const say = (entry) => console.log('LOG ' + JSON.stringify(entry));
const count = (cart) => [...cart.values()].reduce((sum, qty) => sum + qty, 0);

const style = `
  body { margin: 0; font: 16px/1.5 sans-serif; }
  header { display: flex; justify-content: space-between; padding: 16px 32px; background: #eee; }
  header a { padding: 6px 12px; }
  main { padding: 0 32px; max-width: 720px; }
  ul { list-style: none; padding: 0; }
  li { display: flex; justify-content: space-between; align-items: center; padding: 12px 0; border-bottom: 1px solid #ccc; }
  td { padding: 10px 16px 10px 0; }
  form { margin: 0; }
  button, select, input { font: inherit; padding: 8px 14px; }
  input[type=number] { width: 90px; appearance: textfield; -moz-appearance: textfield; }
  input::-webkit-inner-spin-button, input::-webkit-outer-spin-button { -webkit-appearance: none; margin: 0; }
  #log { display: none; }
`;

const script = `
const RUN = new URLSearchParams(location.search).get('run');
const log = document.getElementById('log');
const past = JSON.parse(sessionStorage.getItem('heard') || '[]');
const show = () => { log.textContent = past.map((entry) => JSON.stringify(entry)).join('\\n'); };
function note(what, data) {
  const entry = { kind: 'note', run: RUN, n: past.length + 1, what, data };
  past.push(entry);
  sessionStorage.setItem('heard', JSON.stringify(past));
  show();
  navigator.sendBeacon('/note', JSON.stringify(entry));
}
const name = (at) => {
  const found = at && at.closest && (at.closest('a, button, select, input') || at.closest('[id]'));
  return found && found.id ? found.id : (at && at.nodeName) || '?';
};
document.addEventListener('click', (e) => note('click', { id: name(e.target), detail: e.detail, trusted: e.isTrusted }), true);
document.addEventListener('dblclick', (e) => note('dblclick', { id: name(e.target) }), true);
document.addEventListener('change', (e) => note('change', { id: name(e.target), value: e.target.value }), true);
document.addEventListener('keydown', (e) => note('key', { id: name(e.target), key: e.key }), true);

const badge = document.getElementById('count');
note('page', { path: location.pathname, count: Number(badge.dataset.n) });

async function send(path, body) {
  const answer = await (await fetch(path + '?run=' + RUN, {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
  })).json();
  const lines = document.getElementById('lines');
  if (lines) lines.innerHTML = answer.rows;
  badge.dataset.n = answer.count;
  badge.textContent = answer.count;
  note('count', answer.count);
}
document.addEventListener('click', (e) => {
  const button = e.target.closest('button.add, button.more');
  if (button) send('/cart/add', { sku: button.dataset.sku });
});
document.addEventListener('change', (e) => {
  if (e.target.matches('.qty')) send('/cart/set', { sku: e.target.dataset.sku, qty: Number(e.target.value) });
});`;

function rows(run, cart) {
  return [...cart].map(([sku, qty]) => {
    const field = sku === 'lamp'
      ? `<select class="qty" id="qty-${sku}" data-sku="${sku}">`
        + [1, 2, 3, 4, 5, 6, 7, 8].map((n) => `<option value="${n}"${n === qty ? ' selected' : ''}>${n}</option>`).join('')
        + '</select>'
      : `<input class="qty" id="qty-${sku}" data-sku="${sku}" type="number" min="1" max="9" value="${qty}" aria-label="Quantity">`
        + ` <button type="button" class="more" id="more-${sku}" data-sku="${sku}">+</button>`;
    return `<tr data-sku="${sku}" data-qty="${qty}"><td>${names[sku]}</td><td>${field}</td>`
      + `<td><form method="post" action="/cart/remove?run=${run}"><input type="hidden" name="sku" value="${sku}">`
      + `<button id="remove-${sku}">Remove</button></form></td></tr>`;
  }).join('');
}

function page(run, title, cart, main) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title} - Hardware</title>`
    + `<link rel="icon" href="data:,"><style>${style}</style></head><body>`
    + `<header><a id="home" href="/shop?run=${run}">Hardware</a>`
    + `<a id="to-cart" href="/cart?run=${run}">Basket (<span id="count" data-n="${count(cart)}">${count(cart)}</span>)</a></header>`
    + `<main><h1>${title}</h1>${main}</main><pre id="log"></pre><script>${script}</script></body></html>`;
}

const shop = (run, cart) => page(run, 'Shop', cart,
  '<p>Tools and furnishings for the house. Orders placed before noon leave the same day.</p><ul>'
  + Object.entries(names).map(([sku, name]) =>
    `<li><span>${name}</span><button type="button" class="add" id="add-${sku}" data-sku="${sku}">Add to basket</button></li>`).join('')
  + '</ul>');

const basket = (run, cart) => page(run, 'Your basket', cart,
  `<p>Change the numbers or take an article out before you order.</p><table><tbody id="lines">${rows(run, cart)}</tbody></table>`);

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = (url.searchParams.get('run') || 'none').replace(/[^a-z-]/g, '');
  let body = '';
  req.on('data', (chunk) => (body += chunk));
  req.on('end', () => {
    if (url.pathname === '/note') {
      say(JSON.parse(body));
      res.writeHead(204).end();
      return;
    }
    const sent = /(?:^|;\s*)basket=([0-9a-f-]+)/.exec(req.headers.cookie || '')?.[1] ?? '';
    const sid = carts.has(sent) ? sent : randomUUID();
    say({ kind: 'request', run, method: req.method, path: url.pathname, sent, sid, ua: req.headers['user-agent'] });
    if (!carts.has(sid)) carts.set(sid, new Map());
    const cart = carts.get(sid);
    const head = { 'cache-control': 'no-store', 'set-cookie': `basket=${sid}; Path=/; Max-Age=86400; SameSite=Lax` };
    const html = (text) => res.writeHead(200, { ...head, 'content-type': 'text/html; charset=utf-8' }).end(text);
    const did = (op, sku) => say({ kind: 'op', run, sid, op, sku, qty: cart.get(sku) ?? 0, count: count(cart) });

    if (req.method === 'GET' && url.pathname === '/shop') return html(shop(run, cart));
    if (req.method === 'GET' && url.pathname === '/cart') return html(basket(run, cart));
    if (req.method === 'POST' && url.pathname === '/cart/remove') {
      const sku = new URLSearchParams(body).get('sku');
      cart.delete(sku);
      did('remove', sku);
      res.writeHead(303, { ...head, location: `/cart?run=${run}` }).end();
      return;
    }
    if (req.method === 'POST' && (url.pathname === '/cart/add' || url.pathname === '/cart/set')) {
      const { sku, qty } = JSON.parse(body);
      const op = url.pathname === '/cart/add' ? 'add' : 'set';
      cart.set(sku, op === 'add' ? (cart.get(sku) ?? 0) + 1 : qty);
      did(op, sku);
      const answer = JSON.stringify({ count: count(cart), rows: rows(run, cart) });
      // A shop's answer takes a moment.
      setTimeout(() => res.writeHead(200, { ...head, 'content-type': 'application/json' }).end(answer), 400);
      return;
    }
    res.writeHead(404, { 'content-type': 'text/html' }).end('<p>There is nothing here.</p>');
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

BASE=http://try-a.test
ITEMS='' RECORD='' DOM='' BEFORE=0
declare -A SESSION=() PERSONA=() FIRST=() SECOND=()

click() { jq -cn --arg s "$1" '{action:"click", selector:$s, timeout_ms:20000}'; }
counted() { jq -cn --arg n "$1" '{action:"wait_for", selector:("#count[data-n=\"" + $n + "\"]"), timeout_ms:15000}'; }

# The steps of the two visits, without their goto.
VISIT1="$(jq -cs . <<EOF
$(click '#add-lamp')
$(click '#add-lamp')
$(click '#add-chair')
$(click '#add-rug')
$(counted 4)
{"action":"extract","include":["dom"]}
$(click '#to-cart')
{"action":"wait_for","selector":"#lines","timeout_ms":15000}
{"action":"select","selector":"#qty-lamp","value":"4","timeout_ms":30000}
$(counted 6)
$(click '#qty-rug')
{"action":"press","key":"ArrowUp"}
$(counted 7)
$(click '#remove-chair')
$(counted 6)
EOF
)"
VISIT2="$(jq -cs . <<EOF
$(click '#more-rug')
$(counted 7)
EOF
)"

# submit <engine> <url of the goto> <steps after it>: leaves JOB.
submit() {
    local actions
    actions="$(jq -c --arg url "$2" '[{action:"goto", url:$url}] + .' <<< "$3")" || { _bench "bad actions"; return 1; }
    job "$(jq -cn --arg s "${SESSION[$1]}" --argjson actions "${actions}" \
        '{type:"flow", level:3, session_id:$s, max_retries:0, timeout_ms:240000,
          behavior:{dwell_ms:2000, typos:false}, actions:$actions}')"
    if [ -z "${JOB}" ]; then fail "$1: the flow to $2 is taken" "HTTP ${STATUS} ${BODY}"; fi
}

# log_of <run>: what the server and its pages told of that visit, in the order it came.
log_of() { served try-a.test | sed -n 's/^LOG //p' | jq -cs --arg run "$1" '[.[] | select(.run == $run)]'; }
steps() { value '.items | sort_by(.seq)[] | "\(.seq) \(.step.action) ok=\(.step.ok) ms=\(.step.duration_ms) paced=\(.step.paced_ms) \(.step.error // .error // "")"' "${ITEMS}"; }
# heard <jq filter over the notes, in the page's order>
heard() { jq -c "[.[] | select(.kind == \"note\")] | sort_by(.n) | $1" <<< "${RECORD}"; }
asked_to() { jq -c '[.[] | select(.kind == "op") | "\(.op) \(.sku) \(.qty)"]' <<< "${RECORD}"; }
# dom_of <jq filter giving an item's result>: leaves DOM, its document.
dom_of() {
    local id
    DOM=''
    id="$(value "$1 | .artifacts.dom_html // empty" "${ITEMS}")"
    [ -n "${id}" ] || return 0
    call GET "/v1/artifacts/${id}"
    if [ "${STATUS}" = 200 ]; then DOM="${BODY}"; else note "artifact ${id}: HTTP ${STATUS} ${BODY}"; fi
}
count_in() { grep -o 'id="count" data-n="[0-9]*"' <<< "${DOM}" | grep -o '[0-9]*"$' | tr -d '"'; }
lines_in() { grep -o 'data-sku="[a-z]*" data-qty="[0-9]*"' <<< "${DOM}" | sed 's/data-sku="\([a-z]*\)" data-qty="\([0-9]*\)"/\1:\2/' | tr '\n' ' ' | sed 's/ $//'; }

# collect <engine> <run> <job> <path of the goto> <count of actions>: waits for the flow, leaves ITEMS
# and RECORD. Says no when the flow or its page did not come.
collect() {
    local engine="$1" run="$2" family=Chrome
    BEFORE="${_failed}" ITEMS='{"items":[]}' RECORD='[]'
    [ -n "$3" ] || return 1
    [ "${engine}" = firefox ] && family=Firefox
    echo "==> ${run}"
    job_end "$3" 420
    call GET "/v1/jobs/$3/items?limit=50"
    ITEMS="${BODY}"
    RECORD="$(log_of "${run}")"
    steps | sed 's/^/     /'
    if [ "$(value '.items | length' "${ITEMS}")" != "$(($5 + 1))" ] \
        || [ "$(value '.items | sort_by(.seq) | .[0].step.ok' "${ITEMS}")" != true ] \
        || ! jq -e --arg p "$4" 'any(.[]; .kind == "request" and .method == "GET" and .path == $p) and any(.[]; .kind == "note" and .what == "page")' <<< "${RECORD}" > /dev/null; then
        fail "${run}: the page came, keeps a record, and there is an item for every step and the last page" \
            "items: ${ITEMS}"$'\n'"server: ${RECORD}"
        return 1
    fi
    pass "${run}: the page came and keeps a record"
    if [ "$(value '[.items[] | select(.step.action != "final") | .step.ok == true] | all' "${ITEMS}")" = true ]; then
        pass "${run}: every step is ok"
    else
        fail "${run}: every step is ok" "$(steps)"
    fi
    if jq -e --arg f "${family}/" '[.[] | select(.kind == "request") | .ua] | length > 0 and all(contains($f))' <<< "${RECORD}" > /dev/null \
        && [ "$(value '[.items[].result.attempts[]?.engine] | unique | join(",")' "${ITEMS}")" = "${engine}" ]; then
        pass "${run}: ${engine} did it"
    else
        fail "${run}: ${engine} did it" \
            "expected: ${engine}"$'\n'"got: attempts $(value '[.items[].result.attempts[]?.engine] | unique | join(",")' "${ITEMS}"), User-Agents $(jq -c '[.[] | select(.kind == "request") | .ua] | unique' <<< "${RECORD}")"
    fi
    equal "${run}: the session's persona did it" \
        "$(value '.items | sort_by(.seq) | last | .result.persona.id // "none"' "${ITEMS}")" "${PERSONA[$engine]}"
}
# after <run>: the records, where a check of that visit did not hold.
after() {
    [ "${_failed}" -gt "${BEFORE}" ] || return 0
    echo "     steps of $1:"
    steps | sed 's/^/       /'
    echo "     server: $(jq -c '[.[] | select(.kind == "request") | "\(.method) \(.path) cookie=\(.sent[0:8])"]' <<< "${RECORD}" | head -c 1500)"
    echo "     changes: $(asked_to)"
    echo "     page: $(heard 'map("\(.what) \(.data | tojson)")' | head -c 3000)"
    echo "     answer: $(jq -c '[.items[] | [.seq, .step.action, .state, .outcome, .error]]' <<< "${ITEMS}" | head -c 1500)"
}

# --- a session and the first visit for each engine, both at once ---------------

for engine in chromium firefox; do
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"try-a.test\"}"
    if { [ "${STATUS}" = 201 ] || [ "${STATUS}" = 200 ]; } && [ "$(value .persona.engine)" = "${engine}" ]; then
        pass "${engine}: a session with a persona of this engine"
        SESSION[$engine]="$(value .id)" PERSONA[$engine]="$(value .persona.id)"
    else
        fail "${engine}: a session with a persona of this engine" "expected: HTTP 201, ${engine}"$'\n'"got: HTTP ${STATUS} ${BODY}"
    fi
done
for engine in chromium firefox; do
    [ -n "${SESSION[$engine]:-}" ] || continue
    submit "${engine}" "${BASE}/shop?run=${engine}" "${VISIT1}"
    FIRST[$engine]="${JOB}"
done

for engine in chromium firefox; do
    collect "${engine}" "${engine}" "${FIRST[$engine]:-}" /shop "$(($(jq length <<< "${VISIT1}") + 1))" || continue

    equal "${engine}: the server got each change once, in the order of the steps (what, article, its number after)" \
        "$(asked_to)" '["add lamp 1","add lamp 2","add chair 1","add rug 1","set lamp 4","set rug 2","remove chair 0"]'
    equal "${engine}: the server has one cart, and every request after the first page carried its cookie" \
        "$(jq -c '[.[] | select(.kind == "request")] | [([.[].sid] | unique | length), ([.[1:][] | select(.sent != .sid)] | length)]' <<< "${RECORD}")" '[1,0]'
    equal "${engine}: the site was asked for the shop once and for the cart twice (the link, the removal's redirect)" \
        "$(jq -c '[.[] | select(.kind == "request" and .method == "GET") | .path]' <<< "${RECORD}")" '["/shop","/cart","/cart"]'
    # The clicks on the select are left out: whether a browser tells the page of them is its own affair.
    equal "${engine}: the page heard one click for every click step, on the element named" \
        "$(heard 'map(select(.what == "click" and .data.id != "qty-lamp") | .data.id)')" \
        '["add-lamp","add-lamp","add-chair","add-rug","to-cart","qty-rug","remove-chair"]'
    equal "${engine}: and every click is the browser's own" \
        "$(heard 'map(select(.what == "click") | .data.trusted) | unique')" '[true]'
    equal "${engine}: the page heard one change for every number changed, with that number" \
        "$(heard 'map(select(.what == "change") | "\(.data.id)=\(.data.value)")')" '["qty-lamp=4","qty-rug=2"]'
    equal "${engine}: the number field heard one key, ArrowUp" \
        "$(heard 'map(select(.what == "key" and .data.id == "qty-rug") | .data.key)')" '["ArrowUp"]'
    # Not said by the documents: whether two click steps may be one double click to the page.
    note "${engine}: the two clicks on the lamp's button had detail $(heard 'map(select(.what == "click" and .data.id == "add-lamp") | .data.detail)'); dblclick events: $(heard 'map(select(.what == "dblclick") | .data.id)')"

    dom_of '.items[] | select(.step.action == "extract") | .result'
    equal "${engine}: the capture after the four adds shows 4 in the head" "$(count_in)" 4
    dom_of '.items | sort_by(.seq) | last | .result'
    equal "${engine}: the last page shows 6 in the head" "$(count_in)" 6
    equal "${engine}: the last page holds 4 lamps and 2 rugs, and no chair" "$(lines_in)" 'lamp:4 rug:2'
    equal "${engine}: the last page is the cart, got" \
        "$(value '.items | sort_by(.seq) | last | .result | "\(.outcome) \(.final_url)"' "${ITEMS}")" "ok ${BASE}/cart?run=${engine}"
    after "${engine}"
done

# --- the next visit of the session finds the cart -----------------------------

for engine in chromium firefox; do
    [ -n "${FIRST[$engine]:-}" ] || continue
    submit "${engine}" "${BASE}/cart?run=${engine}-again" "${VISIT2}"
    SECOND[$engine]="${JOB}"
done

for engine in chromium firefox; do
    collect "${engine}" "${engine}-again" "${SECOND[$engine]:-}" /cart "$(($(jq length <<< "${VISIT2}") + 1))" || continue

    before="$(log_of "${engine}" | jq -r '[.[] | select(.kind == "request") | .sid] | last // "none"')"
    equal "${engine}: the next visit brings the cookie of the first" \
        "$(jq -r '[.[] | select(.kind == "request") | .sent] | first // "none"' <<< "${RECORD}")" "${before}"
    equal "${engine}: and finds 6 in the head" "$(heard 'map(select(.what == "page") | .data.count) | first')" 6
    equal "${engine}: one click on + is one rug more" "$(asked_to)" '["add rug 3"]'
    equal "${engine}: the page heard that one click" "$(heard 'map(select(.what == "click") | .data.id)')" '["more-rug"]'
    dom_of '.items | sort_by(.seq) | last | .result'
    equal "${engine}: the last page of the next visit shows 7" "$(count_in)" 7
    equal "${engine}: with 4 lamps and 3 rugs" "$(lines_in)" 'lamp:4 rug:3'
    after "${engine}-again"
done

finish
