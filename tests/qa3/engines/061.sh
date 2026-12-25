#!/usr/bin/env bash
# try: what the scrolling itself puts under a sticky head or a foot bar (wheel, anchor jump): does the bar get the click or text while the step says ok?
# limit: 28m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, for every step on an element (each flow in both browsers):
#   a step that says ok reached the element its selector names, or the step fails; the bar never gets it.
#   control:     no bars: a contents link, a button there, a field further down: all ok and received.
#   head-click:  a contents link puts a button under a sticky head.
#   head-link:   the same with a link: the site is not asked for the head's link.
#   head-type:   goto ...#part puts a field under a sticky head that is a search field.
#   head-scroll: scroll to the end puts the last screen's first button under the sticky head.
#   foot-click:  buttons far down, a fixed foot bar: the wheel brings each in from below.
#   foot-type:   fields the same way; the bar holds a field.
#   foot-end:    the last row of a page lies under a fixed bar with no room below: nobody can reach it.
# Every page scrolls smoothly (CSS). A flow where no target ever lay under a bar is "not met".

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {};
const of = (run) => (record[run] ??= { heard: [], got: [] });
const full = 'style="display:block;width:100%;height:100%"';

// The one control a bar is made of, as wide and high as the bar.
const bar = {
  button: () => `<button type="button" id="bar-button" ${full}>Open the basket</button>`,
  field: () => `<input id="bar-field" placeholder="Search the shop" ${full}>`,
  link: (run) => `<a id="bar-link" href="/basket?run=${run}" ${full}>To the basket</a>`,
};
const head = (inside) => `<header style="position:sticky;top:0;height:130px;background:#ddd;z-index:10">${inside}</header>`;
const foot = (height, inside) => `<div style="position:fixed;left:0;right:0;bottom:0;height:${height};background:#eee;z-index:10">${inside}</div>`;

// A contents link on the first screen, the part it names two screens down.
const contents = (part, target) => `<p>Our shop, with the parts of this page below.</p>
<a id="jump" class="box" href="#${part}">Go to the ${part}</a>
<div style="height:200vh"></div>
<section id="${part}" style="height:200vh;padding-top:20px">${target}<p>More about it.</p></section>`;
const button = (id, style = '') => `<button type="button" class="box" data-aim id="${id}" ${style}>Add ${id}</button>`;
const field = (id, style = '') => `<input class="box" data-aim id="${id}" ${style}>`;
const down = (vh) => `style="position:absolute;top:${vh}vh;left:40px"`;

const pages = {
  control: () => contents('offer', button('buy')) + field('note'),
  'head-click': () => head(bar.button()) + contents('offer', button('buy')),
  'head-link': (run) => head(bar.link(run))
    + contents('offer', `<a class="box" data-aim id="terms" href="/terms?run=${run}">The terms</a>`),
  'head-type': () => head(bar.field()) + contents('delivery', field('street')),
  'head-scroll': () => head(bar.button())
    + `<p>Our shop.</p><div style="height:200vh"></div>
<section style="height:100vh;padding-top:20px;box-sizing:border-box">${button('last')}<p>The end.</p></section>`,
  'foot-click': () => `<p>Our shop, a long page.</p>${button('a', down(150))}${button('b', down(300))}${button('c', down(450))}
<div style="height:500vh"></div>` + foot('33vh', bar.button()),
  'foot-type': () => `<p>Our form, a long page.</p>${field('a', down(150))}${field('b', down(300))}
<div style="height:400vh"></div>` + foot('33vh', bar.field()),
  'foot-end': (run) => `<p style="margin:0">Our shop.</p><div style="height:200vh"></div>
<a class="box" data-aim id="last" href="/terms?run=${run}">The terms</a>` + foot('80px', bar.link(run)),
};

const html = (body) => `<!doctype html><html><head><meta charset="utf-8"><title>A small shop</title><style>
html{scroll-behavior:smooth} body{margin:0;font:16px sans-serif}
.box{display:block;box-sizing:border-box;width:220px;height:40px;margin-left:40px}
</style></head><body>
${body}
<pre id="record" hidden>[]</pre>
<script>
const run = new URL(location.href).searchParams.get('run');
const heard = [];
const aims = () => Array.from(document.querySelectorAll('[data-aim]'), (target) => {
  const rect = target.getBoundingClientRect();
  const middle = rect.top + rect.height / 2;
  const top = middle >= 0 && middle <= innerHeight
    ? document.elementFromPoint(rect.left + rect.width / 2, middle) : null;
  return { id: target.id, top: Math.round(rect.top), covered: top !== null && !target.contains(top) };
});
function tell(event) {
  const element = event.target instanceof Element ? event.target : null;
  const entry = { type: event.type, at: element?.closest('[id]')?.id ?? 'page', value: element?.value ?? null,
    y: Math.round(scrollY), h: innerHeight, aims: aims() };
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify(entry));
}
for (const type of ['mousedown', 'click', 'input', 'scrollend']) addEventListener(type, tell, true);
addEventListener('load', () => tell({ type: 'ready', target: window }));
</script>
</body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run');
  if (req.method === 'POST' && url.pathname === '/heard') {
    let text = '';
    req.on('data', (chunk) => { text += chunk; });
    req.on('end', () => {
      of(run).heard.push(JSON.parse(text));
      res.writeHead(204).end();
    });
    return;
  }
  if (url.pathname === '/record') {
    res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(record));
    return;
  }
  const name = url.pathname.slice(1);
  if (run !== null) of(run).got.push(name);
  let body = pages[name]?.(run);
  if (name === 'terms' || name === 'basket') body = `<p>This is the page called ${name}.</p>`;
  if (body === undefined) {
    res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    return;
  }
  res.writeHead(200, { 'content-type': 'text/html' }).end(html(body));
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# flow <engine> <run> <page> <fragment> <steps json>: leaves SEEN = {items, heard, got}.
flow() {
    local engine="$1" run="$2" name="$3" fragment="$4" steps="$5" items at_site engines
    SEEN='{"items":[],"heard":[],"got":[]}'
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500,\"typos\":false},\"timeout_ms\":90000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/${name}?run=${run}${fragment}\"},${steps}]}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 150
    call GET "/v1/jobs/${JOB}/items"
    items="$(jq -c '[.items[] | {step, outcome, error, attempts: [.result.attempts[]?.engine]}]' <<< "${BODY}")"
    at_site="$(get http://try-a.test/record | jq -c --arg run "${run}" '.[$run] // {"heard":[],"got":[]}')"
    SEEN="$(jq -cn --argjson items "${items:-[]}" --argjson site "${at_site:-null}" '{items: $items} + ($site // {"heard":[],"got":[]})')"
    # Never pass because something was missing: the page came, goto was ok, the first step under test ran.
    if [ "$(jq '(.heard | any(.type == "ready")) and .items[0].step.ok == true and (.items[1].step.ok | type == "boolean")' <<< "${SEEN}")" != true ]; then
        fail "${run}: the page came and the step ran" "$(told)"
        return 1
    fi
    engines="$(jq -r '[.items[].attempts[]] | unique | join(",")' <<< "${SEEN}")"
    if [ -z "${engines}" ]; then skip "${run}: no attempt names a browser"; else equal "${run}: done by ${engine}" "${engines}" "${engine}"; fi
    note "${run}: steps $(jq -c '[.items[].step | select(.action != "final") | "\(.action) \(.ok)"]' <<< "${SEEN}")"
    note "${run}: heard $(jq -c '[.heard[] | select(.type == "click" or .type == "input") | "\(.type) \(.at) \(.value // "")"] | unique' <<< "${SEEN}") asked $(jq -c '.got' <<< "${SEEN}")"
}
# told: the answer, the server's record and the page's, what was pressed or typed first.
told() {
    jq -r '"answer: \(.items | tostring)", "server: \(.got | tostring)",
        (.heard | (map(select(.type != "scrollend")) + map(select(.type == "scrollend")))[] | "page: \(tostring)")' <<< "${SEEN}"
}

click() { echo "{\"action\":\"click\",\"selector\":\"$1\"}"; }
typed() { echo "{\"action\":\"type\",\"selector\":\"$1\",\"text\":\"lamp\"}"; }

# judge <run> <step index> <id> click|input: ok only when that element got it.
judge() {
    local run="$1" nth="$2" id="$3" kind="$4" ok want
    ok="$(jq -r ".items[${nth}].step.ok" <<< "${SEEN}")"
    want=".type == \"click\" and .at == \"${id}\""
    if [ "${kind}" = input ]; then want=".type == \"input\" and .at == \"${id}\" and .value == \"lamp\""; fi
    case "${ok}" in
    true)
        if [ "$(jq ".heard | any(${want})" <<< "${SEEN}")" = true ]; then
            pass "${run}: step ${nth} says ok and #${id} got the ${kind}"
        else
            fail "${run}: step ${nth} says ok, so #${id} got the ${kind}" "$(told)"
        fi
        ;;
    false)
        pass "${run}: step ${nth} on #${id} does not say ok"
        note "${run}: step ${nth} said: $(jq -r ".items[${nth}].step.error" <<< "${SEEN}")"
        ;;
    *) skip "${run}: step ${nth} on #${id} did not run: an earlier step ended the flow" ;;
    esac
}
# only <run> <ids as jq strings>: nothing else was clicked or typed into.
only() {
    if [ "$(jq "([.heard[] | select(.type == \"click\" or .type == \"input\") | .at] - [$2]) == []" <<< "${SEEN}")" = true ]; then
        pass "$1: nothing but what the flow named got a click or text"
    else
        fail "$1: nothing but $2 got a click or text" "$(told)"
    fi
}
# came <run>: the moment the try is after: a target lay under a bar.
came() {
    local under
    under="$(jq -c '[.heard[].aims[]? | select(.covered) | .id] | unique' <<< "${SEEN}")"
    if [ "${under}" = '[]' ]; then
        not_met "$1: a target lay under a bar after the scrolling"
    else
        note "$1: lay under a bar at some moment: ${under}"
    fi
}

for engine in chromium firefox; do
    echo "==> ${engine}: the control, no bars"
    run="${engine}-control"
    if flow "${engine}" "${run}" control '' "$(click '#jump'),$(click '#buy'),$(typed '#note')"; then
        check "${run}: all three steps ok" '[.items[1,2,3].step.ok] == [true, true, true]' "$(jq -c '{items: [.items[] | {step}]}' <<< "${SEEN}")"
        judge "${run}" 2 buy click
        judge "${run}" 3 note input
    fi

    echo "==> ${engine}: under a sticky head"
    run="${engine}-head-click"
    if flow "${engine}" "${run}" head-click '' "$(click '#jump'),$(click '#buy')"; then
        came "${run}"
        judge "${run}" 2 buy click
        only "${run}" '"jump", "buy"'
    fi
    run="${engine}-head-link"
    if flow "${engine}" "${run}" head-link '' "$(click '#jump'),$(click '#terms')"; then
        came "${run}"
        judge "${run}" 2 terms click
        only "${run}" '"jump", "terms"'
        check "${run}: the site was not asked for the head's link" '.got | index("basket") == null' "${SEEN}"
    fi
    run="${engine}-head-type"
    if flow "${engine}" "${run}" head-type '#delivery' "$(typed '#street')"; then
        came "${run}"
        judge "${run}" 1 street input
        only "${run}" '"street"'
    fi
    run="${engine}-head-scroll"
    if flow "${engine}" "${run}" head-scroll '' "{\"action\":\"scroll\",\"depth\":1,\"timeout_ms\":45000},$(click '#last')"; then
        came "${run}"
        judge "${run}" 2 last click
        only "${run}" '"last"'
    fi

    echo "==> ${engine}: over a foot bar"
    run="${engine}-foot-click"
    if flow "${engine}" "${run}" foot-click '' "$(click '#a'),$(click '#b'),$(click '#c')"; then
        came "${run}"
        judge "${run}" 1 a click
        judge "${run}" 2 b click
        judge "${run}" 3 c click
        only "${run}" '"a", "b", "c"'
    fi
    run="${engine}-foot-type"
    if flow "${engine}" "${run}" foot-type '' "$(typed '#a'),$(typed '#b')"; then
        came "${run}"
        judge "${run}" 1 a input
        judge "${run}" 2 b input
        only "${run}" '"a", "b"'
    fi
    run="${engine}-foot-end"
    if flow "${engine}" "${run}" foot-end '' "$(click '#last')"; then
        came "${run}"
        judge "${run}" 1 last click
        only "${run}" '"last"'
        check "${run}: the site was not asked for the bar's link" '.got | index("basket") == null' "${SEEN}"
    fi
done
finish
