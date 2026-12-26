#!/usr/bin/env bash
# try: a shop with filters: two checkboxes (one by its label) and a sort select load the list by fetch and push the address, then back three times
# limit: 20m
#
# One page on try-c.test. Each change of a box or of the sort reads the choices, writes them into the
# address with history.pushState and loads the list by fetch; popstate sets the controls from the address
# and loads the list again. The page keeps what it heard in #record, the server notes what it was asked.
# One flow per browser: filter red, filter "in stock", sort by price, then back, back, back, and once more.
# Expected: every step `ok` but the last `back`, which has no page to go back to; one input and one change
# per choice (none for the sort passed over in the list); after each way back the address, the choices and
# the list are what they were; the document was loaded once.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const say = (line) => console.log(JSON.stringify(line));

// In the order "newest first", which is neither the order of the names nor of the prices.
const GOODS = [
  { name: 'Fir shelf', colour: 'red', price: 60, stock: true },
  { name: 'Cedar bench', colour: 'red', price: 120, stock: false },
  { name: 'Alder stool', colour: 'red', price: 40, stock: true },
  { name: 'Elm table', colour: 'blue', price: 200, stock: false },
  { name: 'Dune lamp', colour: 'red', price: 25, stock: true },
  { name: 'Birch chair', colour: 'blue', price: 90, stock: true },
];
const SORTS = [['new', 'Newest first'], ['name', 'Name'], ['price-asc', 'Price, low to high'], ['price-desc', 'Price, high to low']];

const choice = (params) => ({
  colours: ['red', 'blue'].filter((c) => params.getAll('colour').includes(c)),
  stock: params.get('stock') === '1',
  sort: params.get('sort') ?? 'new',
});
const keyOf = (c) => `${c.colours.join('-') || 'all'}/${c.stock ? 'stock' : 'any'}/${c.sort}`;
const found = (c) => {
  const list = GOODS.filter((g) => (!c.colours.length || c.colours.includes(g.colour)) && (!c.stock || g.stock));
  if (c.sort === 'name') list.sort((a, b) => a.name.localeCompare(b.name));
  if (c.sort === 'price-asc') list.sort((a, b) => a.price - b.price);
  if (c.sort === 'price-desc') list.sort((a, b) => b.price - a.price);
  return list.map((g) => g.name);
};

const SCRIPT = `
const at = (id) => document.getElementById(id);
const note = (line) => { at('record').textContent += line + '\\n'; };
const controls = () => ({
  colours: ['red', 'blue'].filter((c) => at(c).checked),
  stock: at('stock').checked,
  sort: at('sort').value,
});
const keyOf = (c) => (c.colours.join('-') || 'all') + '/' + (c.stock ? 'stock' : 'any') + '/' + c.sort;
const said = (params) => {
  const rest = new URLSearchParams(params);
  rest.delete('run');
  return rest.toString().split('&').join(';') || '-';
};
let asked = 0;
async function load() {
  const mine = ++asked;
  const answer = await (await fetch('/api/items' + location.search)).json();
  if (mine !== asked) return;
  at('list').innerHTML = answer.items.map((name) => '<li>' + name + '</li>').join('');
  at('list').dataset.for = keyOf(controls());
  at('count').textContent = answer.items.length + ' things found';
  note('shown ' + at('list').dataset.for);
}
for (const type of ['click', 'input', 'change']) {
  document.addEventListener(type, (e) => {
    const id = e.target.id;
    if (type === 'click') { if (['red', 'stock', 'stock-label'].includes(id)) note('click ' + id); return; }
    note(type + ' ' + id + '=' + (e.target.type === 'checkbox' ? e.target.checked : e.target.value));
  }, true);
}
document.addEventListener('keydown', (e) => note('key ' + (e.altKey ? 'Alt+' : '') + e.key), true);
at('filters').addEventListener('submit', (e) => e.preventDefault());
at('filters').addEventListener('change', () => {
  const c = controls();
  const params = new URLSearchParams();
  params.set('run', new URLSearchParams(location.search).get('run'));
  for (const colour of c.colours) params.append('colour', colour);
  if (c.stock) params.set('stock', '1');
  if (c.sort !== 'new') params.set('sort', c.sort);
  history.pushState(null, '', '/shop?' + params);
  note('push ' + said(params));
  load();
});
addEventListener('popstate', () => {
  const params = new URLSearchParams(location.search);
  note('pop ' + said(params));
  for (const colour of ['red', 'blue']) at(colour).checked = params.getAll('colour').includes(colour);
  at('stock').checked = params.get('stock') === '1';
  at('sort').value = params.get('sort') || 'new';
  load();
});
note('boot');
`;

const page = (c) => {
  const names = found(c);
  const checked = (yes) => (yes ? ' checked' : '');
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Furniture</title>
<style>
body { font: 16px/1.5 sans-serif; margin: 32px; max-width: 640px; }
fieldset { border: 1px solid #999; padding: 12px 16px; }
label { margin-right: 24px; }
select { font: inherit; padding: 4px 8px; }
#record { display: none; }
</style></head>
<body><h1>Furniture</h1>
<p>Narrow the list with the boxes, and put it in the order you like.</p>
<form id="filters" action="/shop" autocomplete="off">
<fieldset><legend>Filters</legend>
<label><input type="checkbox" id="red"${checked(c.colours.includes('red'))}> Red</label>
<label><input type="checkbox" id="blue"${checked(c.colours.includes('blue'))}> Blue</label>
<input type="checkbox" id="stock"${checked(c.stock)}> <label for="stock" id="stock-label">In stock only</label>
</fieldset>
<p><label for="sort">Sort by</label>
<select id="sort">${SORTS.map(([v, t]) => `<option value="${v}"${v === c.sort ? ' selected' : ''}>${t}</option>`).join('')}</select></p>
</form>
<p id="count">${names.length} things found</p>
<ul id="list" data-for="${keyOf(c)}">${names.map((n) => `<li>${n}</li>`).join('')}</ul>
<pre id="record"></pre>
<script>${SCRIPT}</script></body></html>`;
};

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-c.test');
  const send = (status, type, body) => {
    res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
    res.end(body);
  };
  const rest = new URLSearchParams(url.searchParams);
  rest.delete('run');
  say({ kind: 'request', run: url.searchParams.get('run') ?? 'none', path: url.pathname, query: rest.toString().split('&').join(';') || '-' });
  if (url.pathname === '/shop') return send(200, 'text/html; charset=utf-8', page(choice(url.searchParams)));
  if (url.pathname === '/api/items') {
    const body = JSON.stringify({ items: found(choice(url.searchParams)) });
    return setTimeout(() => send(200, 'application/json', body), 1200);
  }
  return send(404, 'text/html', '<p>There is nothing here.</p>');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-c.test "${OUT}/site.mjs" || exit 3

BASE=http://try-c.test
declare -A JOBS=()

# The steps of one flow; the numbers the checks use are 0-based.
actions() {
    jq -nc --arg run "$1" '
      def shown($k): {action: "wait_for", selector: ("#list[data-for=\"" + $k + "\"]")};
      def see: {"action": "extract", "include": ["dom"]};
      def there($q; $k): [{action: "wait_for", url: ("**/shop?run=" + $run + $q)}, shown($k), see];
      [{action: "goto", url: ("http://try-c.test/shop?run=" + $run)}, shown("all/any/new"), see]
      + [{action: "click", selector: "#red"}] + there("&colour=red"; "red/any/new")
      + [{action: "click", selector: "#stock-label"}] + there("&colour=red&stock=1"; "red/stock/new")
      + [{action: "select", selector: "#sort", value: "price-asc"}]
      + there("&colour=red&stock=1&sort=price-asc"; "red/stock/price-asc")
      + [{action: "back"}] + there("&colour=red&stock=1"; "red/stock/new")
      + [{action: "back"}] + there("&colour=red"; "red/any/new")
      + [{action: "back"}] + there(""; "all/any/new")
      + [{action: "back"}]'
}

submit() {
    job "$(jq -nc --arg engine "$1" --argjson actions "$(actions "$1")" \
        '{type: "flow", level: 3, max_retries: 0, timeout_ms: 240000, persona: {engines: [$engine]},
          behavior: {dwell_ms: 2000, typos: false}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "$1: the flow is taken" "HTTP ${STATUS} ${BODY}"; else JOBS[$1]="${JOB}"; fi
}

ITEMS=''
item() { jq -r "$2" <<< "$(jq -c ".items[$1]" <<< "${ITEMS}" 2> /dev/null)" 2> /dev/null; }
step_ok() { [ "$(item "$1" '.step.ok')" = true ]; }
# documents <engine>: an item of a job names its document as an artifact and does not carry it. Each
# one of the captures and of the last page goes to ${OUT}/<engine>-<step>.html.
documents() {
    local i id
    for i in 2 6 10 14 18 22 26 28; do
        : > "${OUT}/$1-$i.html"
        id="$(item "$i" '.result.artifacts.dom_html // empty')"
        [ -n "${id}" ] || continue
        call GET "/v1/artifacts/${id}"
        if [ "${STATUS}" = 200 ]; then printf '%s' "${BODY}" > "${OUT}/$1-$i.html"; else note "step $i: artifact ${id}: HTTP ${STATUS} ${BODY}"; fi
    done
}
in_document() { jq -Rrs "$3" "${OUT}/$1-$2.html" 2> /dev/null; }
record_of() { in_document "$1" "$2" '(capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r) // ""'; }
list_of() { in_document "$1" "$2" '(capture("<ul id=\"list\"[^>]*>(?<l>.*?)</ul>").l | [scan("<li>([^<]*)</li>") | .[0]] | join(",")) // ""'; }
key_of() { in_document "$1" "$2" '(capture("<ul id=\"list\" data-for=\"(?<k>[^\"]*)\"").k) // ""'; }
steps() {
    jq -r '.items | to_entries[] | "\(.key) \(.value.step.action) ok=\(.value.step.ok) \(.value.step.duration_ms // "-") ms \(.value.step.error // .value.error // "")"' <<< "${ITEMS}" 2> /dev/null
}

# capture <engine> <step> <what> <address> <choices> <list>
capture() {
    local k="$1" i="$2" what="$3"
    if ! step_ok "$i"; then skip "$k: $what: the capture of step $i was not made"; return; fi
    equal "$k: $what: the capture names the address in the bar" "$(item "$i" '.result.final_url // "none"')" "$4"
    equal "$k: $what: its status" "$(item "$i" '.result.status // "none"')" 200
    equal "$k: $what: the boxes and the sort, as the list was drawn for" "$(key_of "$k" "$i")" "$5"
    equal "$k: $what: the list" "$(list_of "$k" "$i")" "$6"
}

judge() {
    local k="$1" a0="${BASE}/shop?run=$1" log record last='' i mine heard expected before="${_failed}"
    echo "==> $k"
    [ -n "${JOBS[$k]:-}" ] || return 0
    job_end "${JOBS[$k]}" 420
    call GET "/v1/jobs/${JOBS[$k]}/items?limit=50"
    ITEMS="${BODY}"
    printf '%s\n' "${ITEMS}" > "${OUT}/$k-items.json"
    log="$(served try-c.test | grep '^{' | jq -sc --arg run "$k" '[.[] | select(.run == $run)]')"
    printf '%s\n' "${log}" > "${OUT}/$k-server.json"
    steps | sed 's/^/     /'

    if [ "$(jq '.items | length' <<< "${ITEMS}" 2> /dev/null)" != 29 ] || [ "$(item 28 '.step.action')" != final ]; then
        fail "$k: the 28 steps and the page the flow ended on are reported" "${ITEMS}"; return
    fi
    mine="$(item 28 '[.result.attempts[]?.engine] | unique | join(",")')"
    equal "$k: the browser asked for did it" "${mine}" "$k"
    documents "$k"
    if ! step_ok 2 || [ -z "$(record_of "$k" 2)" ]; then
        fail "$k: the shop came and its record is in the first capture" "$(steps)"$'\n'"server: ${log}"$'\n'"items: ${ITEMS}"; return
    fi
    pass "$k: the shop came and its record is in the first capture"

    for i in 2 6 10 14 18 22 26; do
        if step_ok "$i" && [ -n "$(record_of "$k" "$i")" ]; then last="$i"; fi
    done
    record="$(record_of "$k" "${last}")"

    mine="$(jq -r '[.items[0:27] | to_entries[] | select(.value.step.ok != true) | .key] | join(",")' <<< "${ITEMS}")"
    if [ -z "${mine}" ]; then
        pass "$k: every step up to the last capture is ok (goto, clicks, select, waits, three ways back)"
    else
        fail "$k: every step up to the last capture is ok" "not ok: ${mine}"$'\n'"$(steps)"$'\n'"page heard (up to step ${last}):"$'\n'"${record}"
    fi
    equal "$k: no step tells of a tab" "$(jq -c '[.items[].step.opened_tabs[]?]' <<< "${ITEMS}")" '[]'

    capture "$k" 2 "the shop as it came" "${a0}" all/any/new 'Fir shelf,Cedar bench,Alder stool,Elm table,Dune lamp,Birch chair'
    capture "$k" 6 "red" "${a0}&colour=red" red/any/new 'Fir shelf,Cedar bench,Alder stool,Dune lamp'
    capture "$k" 10 "red, in stock" "${a0}&colour=red&stock=1" red/stock/new 'Fir shelf,Alder stool,Dune lamp'
    capture "$k" 14 "by price" "${a0}&colour=red&stock=1&sort=price-asc" red/stock/price-asc 'Dune lamp,Alder stool,Fir shelf'
    capture "$k" 18 "back once" "${a0}&colour=red&stock=1" red/stock/new 'Fir shelf,Alder stool,Dune lamp'
    capture "$k" 22 "back twice" "${a0}&colour=red" red/any/new 'Fir shelf,Cedar bench,Alder stool,Dune lamp'
    capture "$k" 26 "back three times" "${a0}" all/any/new 'Fir shelf,Cedar bench,Alder stool,Elm table,Dune lamp,Birch chair'

    # What the page heard of the choices, once all three were made.
    if [ "${last}" -ge 14 ]; then
        heard="$(grep -E '^click ' <<< "${record}")"
        equal "$k: one click on each box, the second by way of its label" "${heard}" $'click red\nclick stock-label\nclick stock'
        heard="$(grep -E '^(input|change) ' <<< "${record}")"
        expected=$'input red=true\nchange red=true\ninput stock=true\nchange stock=true\ninput sort=price-asc\nchange sort=price-asc'
        equal "$k: one input and one change for each choice, none for a sort passed over or by the way back" "${heard}" "${expected}"
    else
        skip "$k: what the page heard of the choices: they were not all made (last capture at step ${last})"
    fi
    if step_ok 26; then
        heard="$(grep -E '^(boot|push |pop |shown )' <<< "${record}")"
        expected=$'boot\npush colour=red\nshown red/any/new\npush colour=red;stock=1\nshown red/stock/new'
        expected+=$'\npush colour=red;stock=1;sort=price-asc\nshown red/stock/price-asc'
        expected+=$'\npop colour=red;stock=1\nshown red/stock/new\npop colour=red\nshown red/any/new\npop -\nshown all/any/new'
        equal "$k: one document, three addresses pushed, three ways back, each drawn" "${heard}" "${expected}"
    else
        skip "$k: the order of what the page did: the third way back was not reached"
    fi

    if [ "$(jq 'length' <<< "${log}" 2> /dev/null)" = 0 ]; then
        fail "$k: the server has a record of the run" "$(served try-c.test)"
    else
        equal "$k: the server was asked for the document once" "$(jq '[.[] | select(.path == "/shop")] | length' <<< "${log}")" 1
        if step_ok 26; then
            equal "$k: the server was asked for the list once per choice and once per way back, in order" \
                "$(jq -r '[.[] | select(.path == "/api/items") | .query] | join(" | ")' <<< "${log}")" \
                "colour=red | colour=red;stock=1 | colour=red;stock=1;sort=price-asc | colour=red;stock=1 | colour=red | -"
        else
            skip "$k: what the server was asked for the list: the third way back was not reached"
        fi
    fi

    # The tab has nothing before the shop's first entry.
    if step_ok 26; then
        equal "$k: a fourth back is no success" "$(item 27 '.step.ok')" false
        mine="$(item 27 '.step.error // ""')"
        case "${mine}" in
        *"there is no page to go back to"*) pass "$k: and it says there is no page to go back to" ;;
        *) fail "$k: and it says there is no page to go back to" "expected: there is no page to go back to ..."$'\n'"got: ${mine}" ;;
        esac
        equal "$k: the flow ends on the shop as it came" "$(item 28 '.result.final_url // "none"')" "${a0}"
    else
        skip "$k: the fourth back: the third was not reached"
    fi

    if [ "${_failed}" -gt "${before}" ]; then
        note "$k: the answer: ${ITEMS:0:6000}"
        note "$k: what the page heard, up to the capture of step ${last}:"
        sed 's/^/     | /' <<< "${record}"
        note "$k: what the server was asked: ${log}"
    fi
}

submit chromium
submit firefox
judge chromium
judge firefox
finish
