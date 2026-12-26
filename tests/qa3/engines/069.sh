#!/usr/bin/env bash
# try: a one-page shop (pushState router, loading views, changing titles): back twice, links opened in the middle; address, title, document and data of each capture agree
# limit: 20m
#
# One document under /app renders every view. A view's data comes by fetch and takes a while; the title
# follows it. The list and "about" push their address first, the two lamps only when their data came.
# The page keeps what it heard in #record, the server notes what it was asked. Two flows per browser:
#   walk   home, list (wait_for network_idle once), brass, a `_blank` link, on to glass, back and back
#          with nothing between (the first view still loading), a capture at once and one when it is there,
#          on to "about", back.
#   leave  home, list, brass, a link that loads another document in the same tab, back onto the pushed
#          address, back again.
# Expected of every capture once its view is there: `final_url` is the address shown, `extract.title` and <title> are the view's,
# the document holds that view, status 200 with the app's header, and its answer is among `xhr`.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const log = [];
const VIEWS = {
  '/app': { heading: 'Home', wait: 1000, text: 'Lamps made by hand, sent to your door.', links: [] },
  '/app/lamps': { heading: 'Lamps', wait: 9000, text: 'Two lamps are on the shelf today.',
    links: [{ id: 'open-brass', path: '/app/lamps/brass', label: 'The brass lamp' }] },
  '/app/lamps/brass': { heading: 'Brass lamp', wait: 6000, text: 'A warm light for a reading corner.',
    links: [{ id: 'related', path: '/app/lamps/glass', label: 'Also see the glass lamp' }] },
  '/app/lamps/glass': { heading: 'Glass lamp', wait: 3000, text: 'A clear light for the hall.', links: [] },
  '/app/about': { heading: 'About us', wait: 2000, text: 'A small workshop with two benches.', links: [] },
};

const SCRIPT = `
const run = new URL(location.href).searchParams.get('run') || '';
const view = document.getElementById('view');
const record = document.getElementById('record');
const note = (what) => { record.textContent += what + ';'; };
const address = (path) => path + '?run=' + run;
for (const a of document.querySelectorAll('nav a')) a.setAttribute('href', address(a.getAttribute('href')));
let token = 0;
const push = (path) => { history.pushState(null, '', address(path)); note('push:' + path); };
async function show(path, when) {
  const mine = ++token;
  if (when === 'first') push(path);
  view.dataset.view = path;
  view.dataset.state = 'loading';
  view.innerHTML = '<p>Loading, one moment please.</p>';
  document.title = 'Loading - Lamp shop';
  const data = await (await fetch('/data' + address(path))).json();
  if (mine !== token) { note('stale:' + path); return; }
  if (when === 'late') push(path);
  view.innerHTML = '<h1>' + data.heading + '</h1><p>' + data.text + '</p>' +
    data.links.map((l) => '<p><a id="' + l.id + '" data-route href="' + address(l.path) + '">' + l.label + '</a></p>').join('');
  view.dataset.state = 'ready';
  document.title = data.heading + ' - Lamp shop';
  note('show:' + path);
}
document.addEventListener('click', (event) => {
  const a = event.target.closest('a');
  if (!a) return;
  note('click:' + a.id);
  if (!a.hasAttribute('data-route') || event.button !== 0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  event.preventDefault();
  const path = new URL(a.href).pathname;
  show(path, path.split('/').length > 3 ? 'late' : 'first');
});
addEventListener('popstate', () => { note('pop:' + location.pathname); show(location.pathname, null); });
addEventListener('pageshow', (event) => { if (event.persisted) note('restored:' + location.pathname); });
note('boot');
show(location.pathname, null);
`;

const STYLE = `body { font: 16px/1.5 sans-serif; max-width: 40rem; margin: 24px auto; }
nav a { display: inline-block; padding: 8px 12px; margin-right: 8px; }
a { padding: 4px 0; }
main { min-height: 14rem; }
pre { font-size: 11px; white-space: pre-wrap; word-break: break-all; color: #555; }`;

const SHELL = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Loading - Lamp shop</title>
<link rel="stylesheet" href="/style.css"></head><body>
<header><nav>
<a id="nav-home" data-route href="/app">Home</a>
<a id="nav-lamps" data-route href="/app/lamps">Lamps</a>
<a id="nav-about" data-route href="/app/about">About</a>
<a id="terms" href="/terms" target="_blank" rel="noopener">Terms (new tab)</a>
<a id="delivery" href="/delivery">Delivery</a>
</nav></header>
<main id="view" data-view="" data-state="loading"><p>Loading, one moment please.</p></main>
<pre id="record"></pre>
<script src="/app.js"></script></body></html>`;

const plain = (title, id, words) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head><body><h1 id="${id}">${title}</h1><p>${words}</p></body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-d.test');
  const run = url.searchParams.get('run') || '';
  const send = (status, type, body, more = {}) => {
    res.writeHead(status, { 'content-type': type, ...more });
    res.end(body);
  };
  if (url.pathname === '/log') return send(200, 'application/json', JSON.stringify(log), { 'cache-control': 'no-store' });
  log.push({ run, path: url.pathname });
  const html = 'text/html; charset=utf-8';
  if (url.pathname === '/app.js') return send(200, 'text/javascript', SCRIPT);
  if (url.pathname === '/style.css') return send(200, 'text/css', STYLE);
  if (url.pathname.startsWith('/data/')) {
    const data = VIEWS[url.pathname.slice('/data'.length)];
    if (!data) return send(404, 'application/json', '{}');
    return setTimeout(() => send(200, 'application/json', JSON.stringify(data), { 'cache-control': 'no-store' }), data.wait);
  }
  if (Object.hasOwn(VIEWS, url.pathname)) return send(200, html, SHELL, { 'x-shop': 'app' });
  if (url.pathname === '/delivery')
    return send(200, html, plain('Delivery', 'delivery-page', 'Lamps leave the workshop on Mondays.'), { 'x-shop': 'delivery' });
  if (url.pathname === '/terms')
    return send(200, html, plain('Terms', 'terms-page', 'Pay within two weeks.'), { 'x-shop': 'terms' });
  return send(404, 'text/plain', 'nothing here');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-d.test "${OUT}/site.mjs" || exit 3
BASE=http://try-d.test

# served_of <run> <jq filter for a path>: the paths the server was asked for, in order.
served_of() { get "${BASE}/log" | jq -c --arg run "$1" "[.[] | select(.run == \$run) | .path | select($2)]"; }

# --- the flows ----------------------------------------------------------------

# actions <walk|leave> <run>: the steps; the seq of an item is the step's place here, from 0.
actions() {
    jq -nc --arg kind "$1" --arg run "$2" --arg base "${BASE}" '
      def at($p): {action: "wait_for", url: ("**" + $p + "?run=" + $run), timeout_ms: 30000};
      def shown($p): {action: "wait_for", selector: ("#view[data-view=\u0027" + $p + "\u0027][data-state=\u0027ready\u0027]"), timeout_ms: 30000};
      def there($p): at($p), shown($p);
      def click($id): {action: "click", selector: ("#" + $id)};
      def back: {action: "back"};
      def see: {"action": "extract", "include": ["dom", "headers", "extract", "xhr"]};
      [{action: "goto", url: ($base + "/app?run=" + $run)}, shown("/app")]
      + if $kind == "walk" then
          [click("nav-lamps"), at("/app/lamps"), {action: "wait_for", network_idle: true}, see,     # 2..5
           shown("/app/lamps"), see,                                                               # 6, 7
           click("open-brass"), there("/app/lamps/brass"), see,                                    # 8..11
           click("terms"), click("related"), there("/app/lamps/glass"), see,                       # 12..16
           back, back, see,                                                                        # 17..19
           there("/app/lamps"), see,                                                               # 20..22
           click("nav-about"), there("/app/about"), back, there("/app/lamps"), see]                # 23..29
        else
          [click("nav-lamps"), there("/app/lamps"),                                                # 2..4
           click("open-brass"), there("/app/lamps/brass"), see,                                    # 5..8
           click("delivery"), {action: "wait_for", selector: "#delivery-page"}, see,               # 9..11
           back, there("/app/lamps/brass"), see,                                                   # 12..15
           back, there("/app/lamps"), see]                                                         # 16..19
        end'
}

ITEMS='' RUN_ID='' ENGINE=''
# flow <walk|leave> <engine>: runs it; leaves ITEMS and RUN_ID. 1 when there is nothing to judge.
flow() {
    local kind="$1" steps count begun="${SECONDS}"
    ENGINE="$2" RUN_ID="$2-$1" ITEMS=''
    echo "==> ${RUN_ID}"
    steps="$(actions "${kind}" "${RUN_ID}")"
    count="$(jq 'length' <<< "${steps}")"
    job "$(jq -nc --arg engine "${ENGINE}" --argjson actions "${steps}" \
        '{type: "flow", level: 3, max_retries: 0, timeout_ms: 180000, persona: {engines: [$engine]},
          behavior: {dwell_ms: 500, typos: false}, "include": ["dom", "headers", "extract", "xhr"], actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "${RUN_ID}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 200
    local state
    state="$(value .state)"
    call GET "/v1/jobs/${JOB}/items?limit=100"
    ITEMS="${BODY}"
    note "the job ${state} after $((SECONDS - begun)) s"
    jq -r '.items[] | "     \(.seq) \(.step.action) ok=\(.step.ok) \(.step.duration_ms // "-") ms (paced \(.step.paced_ms // "-")) \(.step.error // .error // "") \(.step.opened_tabs // [] | if length > 0 then tostring else "" end)"' <<< "${ITEMS}" 2> /dev/null
    equal "${RUN_ID}: every step is reported" "$(jq '[.items[] | select(.step.action != "final")] | length' <<< "${ITEMS}" 2> /dev/null)" "${count}"
    check "${RUN_ID}: every step is ok" '[.items[] | select(.step.action != "final") | select(.step.ok != true) | {seq, action: .step.action, error: .step.error}] == []' "${ITEMS}"
    equal "${RUN_ID}: the job succeeded" "${state}" succeeded
    check "${RUN_ID}: ${ENGINE} did it" "[.items[].result.attempts[]?.engine] | unique == [\"${ENGINE}\"]" "${ITEMS}"
    [ "$(jq '.items | length > 1' <<< "${ITEMS}" 2> /dev/null)" = true ]
}

# --- the captures -------------------------------------------------------------

# result_of <jq filter of one item>: leaves CAPTURE, the stored result it names.
CAPTURE=''
result_of() {
    local id
    CAPTURE=''
    id="$(value "$1 | .request_id // .result.id // empty" "${ITEMS}")"
    [ -n "${id}" ] || return 1
    call GET "/v1/results/${id}"
    [ "${STATUS}" = 200 ] || { note "result ${id}: HTTP ${STATUS} ${BODY}"; return 1; }
    CAPTURE="${BODY}"
}
# told: what CAPTURE says, as one object.
told() {
    jq -cS '
      def seen($re): ((.dom_html // "") | [capture($re)] | .[0].x // null);
      {final_url, status,
       shop: ([.headers[]? | select(.name | ascii_downcase == "x-shop") | .value] | .[0]),
       title: .extract.title,
       document_title: seen("<title>(?<x>[^<]*)</title>"),
       view: seen("<main id=\"view\" data-view=\"(?<x>[^\"]*)\""),
       state: seen("<main id=\"view\" data-view=\"[^\"]*\" data-state=\"(?<x>[^\"]*)\""),
       heading: seen("<h1[^>]*>(?<x>[^<]*)</h1>")}' <<< "${CAPTURE}" 2> /dev/null
}
record_in() { jq -r '(.dom_html // "") | [capture("<pre id=\"record\">(?<r>[^<]*)</pre>")] | .[0].r // ""' <<< "${CAPTURE}" 2> /dev/null; }
# wanted <path> <heading>: a view that is there.
wanted() {
    jq -ncS --arg url "${BASE}$1?run=${RUN_ID}" --arg path "$1" --arg heading "$2" \
        '{final_url: $url, status: 200, shop: "app", title: ($heading + " - Lamp shop"),
          document_title: ($heading + " - Lamp shop"), view: $path, state: "ready", heading: $heading}'
}
# has_data <what> <path>: the answer that view was drawn from is among the capture's xhr.
has_data() {
    local url="${BASE}/data$2?run=${RUN_ID}"
    if [ "$(jq --arg url "${url}" '[.xhr.responses[]? | select(.url == $url and .status == 200)] | length > 0' <<< "${CAPTURE}" 2> /dev/null)" = true ]; then
        pass "$1: the view's data is among its xhr"
    else
        fail "$1: the view's data is among its xhr" "expected: ${url}"$'\n'"got: $(jq -c '{xhr: (if .xhr == null then null else [.xhr.responses[] | [.status, .url]] end), missing}' <<< "${CAPTURE}" 2> /dev/null)"
    fi
}
# view_at <seq|last> <what> <path> <heading>: that capture shows that view, and agrees with itself.
view_at() {
    local filter=".items[] | select(.seq == $1)" what="${RUN_ID}: $2" got
    [ "$1" = last ] && filter='.items[-1]'
    if ! result_of "${filter}"; then fail "${what}: there is a capture" "step $1 has no result"; return; fi
    got="$(told)"
    equal "${what}: address, title and document agree" "${got}" "$(wanted "$3" "$4")"
    [ "${got}" = "$(wanted "$3" "$4")" ] || note "record: $(record_in)"
    has_data "${what}" "$3"
}

# either <seq> <what> <path> <heading>: a capture that may come while the view still loads:
# the address and the view are those, and the title is the one of the state the document is in.
either() {
    local what="${RUN_ID}: $2" now
    if ! result_of ".items[] | select(.seq == $1)"; then fail "${what}: there is a capture" "step $1 has no result"; return; fi
    now="$(told)"
    note "${what}: ${now}"
    check "${what}: the address shown and its view" \
        ".final_url == \"${BASE}$3?run=${RUN_ID}\" and .status == 200 and .shop == \"app\" and .view == \"$3\"" "${now}"
    check "${what}: title and document agree" \
        ".title == .document_title and ((.state == \"loading\" and .title == \"Loading - Lamp shop\") or (.state == \"ready\" and .title == \"$4 - Lamp shop\"))" "${now}"
}

for engine in chromium firefox; do
    # --- walk -----------------------------------------------------------------
    if flow walk "${engine}"; then
        # Not checked, only told (try 063 is about network_idle): whether the view, 9 s on
        # its way from the click, was there when `wait_for network_idle` returned.
        note "${RUN_ID}: wait_for network_idle took $(value '.items[] | select(.seq == 4) | .step.duration_ms' "${ITEMS}") ms"
        either 5 "after wait_for network_idle" /app/lamps Lamps
        view_at 7 "the list" /app/lamps Lamps
        view_at 11 "the brass lamp" /app/lamps/brass "Brass lamp"
        view_at 16 "the glass lamp" /app/lamps/glass "Glass lamp"

        either 19 "at once after two backs" /app/lamps Lamps
        view_at 22 "the list after two backs" /app/lamps Lamps
        view_at 29 "the list after 'about' and back" /app/lamps Lamps
        view_at last "the last page" /app/lamps Lamps

        # The page's own record: one document, one entry per back.
        record="$(record_in)"
        if [ -z "${record}" ]; then
            fail "${RUN_ID}: the last page holds the page's record" "${CAPTURE:0:600}"
        else
            events() { tr ';' '\n' <<< "${record}" | sed -n "s/^$1://p" | paste -sd ' ' -; }
            equal "${RUN_ID}: the page heard each click once" "$(events click)" "nav-lamps open-brass terms related nav-about"
            equal "${RUN_ID}: the addresses it pushed" "$(events push)" "/app/lamps /app/lamps/brass /app/lamps/glass /app/about"
            equal "${RUN_ID}: each back went one entry" "$(events pop)" "/app/lamps/brass /app/lamps /app/lamps"
            equal "${RUN_ID}: the document was drawn once" "$(tr ';' '\n' <<< "${record}" | grep -c '^boot$')" 1
            note "record: ${record}"
        fi
        equal "${RUN_ID}: the server was asked for one page of the app" "$(served_of "${RUN_ID}" 'startswith("/app/") or . == "/app"')" '["/app"]'
        check "${RUN_ID}: the tab of the new-tab link is named, by that step alone" \
            "[.items[] | select((.step.opened_tabs // []) | length > 0) | [.seq, .step.opened_tabs]] == [[12, [\"${BASE}/terms?run=${RUN_ID}\"]]]" "${ITEMS}"
        equal "${RUN_ID}: the new tab's page was asked for once" "$(served_of "${RUN_ID}" '. == "/terms"')" '["/terms"]'
        note "what the server was asked: $(served_of "${RUN_ID}" 'true')"
    fi

    # --- leave ----------------------------------------------------------------
    if flow leave "${engine}"; then
        view_at 8 "the brass lamp" /app/lamps/brass "Brass lamp"
        if result_of '.items[] | select(.seq == 11)'; then
            equal "${RUN_ID}: the other document: address, title and status agree" \
                "$(told | jq -cS '{final_url, status, shop, title, document_title}')" \
                "$(jq -ncS --arg url "${BASE}/delivery?run=${RUN_ID}" '{final_url: $url, status: 200, shop: "delivery", title: "Delivery", document_title: "Delivery"}')"
        else
            fail "${RUN_ID}: a capture of the other document" "step 11 has no result"
        fi
        view_at 15 "back from another document onto a pushed address" /app/lamps/brass "Brass lamp"
        note "the record there: $(record_in)"
        view_at 19 "back again" /app/lamps Lamps
        view_at last "the last page" /app/lamps Lamps
        note "what the server was asked: $(served_of "${RUN_ID}" 'startswith("/data/") | not')"
    fi
done
finish
