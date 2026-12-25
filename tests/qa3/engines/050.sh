#!/usr/bin/env bash
# try: a search box that suggests: its third suggestion taken by a click, and by ArrowDown and Enter, in both browsers
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# The shop: the box asks for suggestions 200 ms after the last key and shows five.
# The page keeps what it heard in sessionStorage, so the results page shows it too.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = `
body { font-family: sans-serif; margin: 40px; line-height: 1.5; }
form { position: relative; width: 420px; }
input[type=text] { width: 100%; padding: 8px; font-size: 16px; box-sizing: border-box; }
#list { position: absolute; left: 0; right: 0; margin: 2px 0 0; padding: 0; list-style: none;
        border: 1px solid #999; background: #fff; z-index: 5; }
#list[hidden] { display: none; }
#list li { padding: 8px 10px; cursor: pointer; }
#list li:hover { background: #eee; }
#list li[aria-selected=true] { background: #cde; }
#record { margin-top: 260px; font-size: 11px; color: #555; }
`;

const script = `
const flow = new URLSearchParams(location.search).get('flow');
const heard = JSON.parse(sessionStorage.getItem('heard') || '[]');
const record = document.getElementById('record');
record.textContent = heard.join('\\n');
function note(line) {
  heard.push(line);
  sessionStorage.setItem('heard', JSON.stringify(heard));
  record.textContent = heard.join('\\n');
}
const input = document.getElementById('q');
if (input) {
  const list = document.getElementById('list');
  let timer = 0;
  let active = -1;
  let shown = [];
  document.getElementById('flow').value = flow;

  function choose(index, by) {
    note('choose ' + by + ' ' + (index + 1) + ' ' + shown[index]);
    location.href = '/results?' + new URLSearchParams({ flow, pick: shown[index], by });
  }
  function show(q, names) {
    shown = names;
    active = -1;
    list.replaceChildren(...names.map((name, index) => {
      const item = document.createElement('li');
      item.id = 'o' + (index + 1);
      item.setAttribute('role', 'option');
      item.setAttribute('aria-selected', 'false');
      item.textContent = name;
      // As such boxes do: the field keeps the focus while the list is clicked.
      item.addEventListener('mousedown', (event) => {
        event.preventDefault();
        note('mousedown ' + (index + 1) + ' ' + event.isTrusted);
      });
      item.addEventListener('click', (event) => {
        note('click ' + (index + 1) + ' ' + event.isTrusted);
        choose(index, 'click');
      });
      return item;
    }));
    list.dataset.for = q;
    list.hidden = false;
    input.setAttribute('aria-expanded', 'true');
    note('shown ' + q);
  }
  function mark(index) {
    active = index;
    [...list.children].forEach((item, i) => item.setAttribute('aria-selected', String(i === index)));
    note('active ' + (index + 1));
  }

  input.addEventListener('focus', () => note('focus'));
  input.addEventListener('blur', () => note('blur'));
  input.addEventListener('keydown', (event) => {
    note('keydown ' + (event.key === ' ' ? 'Space' : event.key) + ' ' + event.isTrusted);
    if (event.key === 'ArrowDown' && !list.hidden) {
      event.preventDefault();
      mark(Math.min(active + 1, shown.length - 1));
    } else if (event.key === 'Enter' && !list.hidden && active >= 0) {
      event.preventDefault();
      choose(active, 'enter');
    }
  });
  input.addEventListener('input', () => {
    note('value ' + input.value);
    list.hidden = true;
    delete list.dataset.for;
    input.setAttribute('aria-expanded', 'false');
    clearTimeout(timer);
    const q = input.value;
    if (!q) return;
    timer = setTimeout(async () => {
      const answer = await fetch('/suggest?' + new URLSearchParams({ flow, q }));
      const names = await answer.json();
      // An answer that comes after more was typed is dropped.
      if (input.value === q) show(q, names);
    }, 200);
  });
} else {
  note('results ' + document.getElementById('chosen').textContent);
}
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head>
<body><main>${body}<pre id="record"></pre></main><script src="/app.js"></script></body></html>`;

const search = page('Catalogue search', `
<h1>Find furniture</h1>
<p>Type a few letters and pick one of the suggestions under the box.</p>
<form action="/results" method="get" role="search">
<label for="q">Search the catalogue</label>
<input id="q" name="q" type="text" autocomplete="off" role="combobox" aria-controls="list" aria-expanded="false">
<input id="flow" name="flow" type="hidden">
<ul id="list" role="listbox" hidden></ul>
</form>`);

const escaped = (text) => text.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const given = (name) => url.searchParams.get(name);
  const send = (type, body) => {
    res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
    res.end(body);
  };
  if (url.pathname === '/style.css') return send('text/css', style);
  if (url.pathname === '/app.js') return send('text/javascript', script);
  if (url.pathname === '/favicon.ico') { res.writeHead(204); return res.end(); }
  console.log(JSON.stringify({ path: url.pathname, flow: given('flow'), q: given('q'), pick: given('pick'), by: given('by') }));
  if (url.pathname === '/suggest') {
    const names = ['chair', 'lamp', 'shelf', 'stool', 'rug'].map((thing) => `${given('q')} ${thing}`);
    return setTimeout(() => send('application/json', JSON.stringify(names)), 150);
  }
  if (url.pathname === '/results') {
    const what = given('pick') ?? given('q') ?? '';
    return send('text/html; charset=utf-8', page('Results', `
<h1 id="chosen">${escaped(what)}</h1><p>These are the results of your search in the catalogue.</p>`));
  }
  return send('text/html; charset=utf-8', search);
}).listen(8080, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# What is typed is 'oak desk'; its third suggestion is 'oak desk shelf'.
typed='"keydown o true","keydown a true","keydown k true","keydown Space true","keydown d true","keydown e true","keydown s true","keydown k true"'
down='{"action":"press","key":"ArrowDown"}'

# site_log <flow>: what the shop's server was asked by that flow, in order.
site_log() {
    served try-a.test | jq --raw-input --compact-output --arg flow "$1" 'fromjson? | objects | select(.flow == $flow)' \
        | jq --slurp --compact-output .
}

# one_flow <engine> <click|enter>
one_flow() {
    local engine="$1" by="$2" name="$1-$2" before="${_failed}"
    local take actions keys heard items='' result='' record='' lines='[]' log request
    echo "==> ${name}"
    if [ "${by}" = click ]; then
        take='{"action":"click","selector":"#o3"}'
        actions='["goto","type","wait_for","click","wait_for","final"]'
        keys="[${typed}]"
        heard='["mousedown 3 true","click 3 true"]'
    else
        take="${down},${down},${down},{\"action\":\"press\",\"key\":\"Enter\"}"
        actions='["goto","type","wait_for","press","press","press","press","wait_for","final"]'
        keys="[${typed},\"keydown ArrowDown true\",\"keydown ArrowDown true\",\"keydown ArrowDown true\",\"keydown Enter true\"]"
        heard='["active 1","active 2","active 3"]'
    fi

    job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"${engine}\"]},\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test:8080/?flow=${name}\"},{\"action\":\"type\",\"selector\":\"#q\",\"text\":\"oak desk\"},{\"action\":\"wait_for\",\"selector\":\"#list[data-for='oak desk'] #o3\"},${take},{\"action\":\"wait_for\",\"selector\":\"#chosen\"}]}"
    if [ -z "${JOB}" ]; then
        fail "${name}: the job was accepted" "HTTP ${STATUS} ${BODY}"
        return
    fi
    job_end "${JOB}" 300
    check "${name}: the job succeeded" '.state == "succeeded"'

    call GET "/v1/jobs/${JOB}/items"
    expect 200 "${name}: the job's items"
    items="${BODY}"
    check "${name}: every step ran in order and is ok" \
        "[.items[].step.action] == ${actions} and all(.items[]; .state == \"succeeded\" and (.step.action == \"final\" or .step.ok == true))"
    check "${name}: no step names an opened tab" \
        '(.items | length) > 0 and all(.items[]; (.step.opened_tabs // []) == [])'

    request="$(value '.items[-1] | select(.step.action == "final") | .request_id // empty')"
    if [ -z "${request}" ]; then
        fail "${name}: the page the flow ended on has a result" "${items}"
    else
        call GET "/v1/results/${request}"
        expect 200 "${name}: the result of the last page"
        result="${BODY}"
        check "${name}: ${engine} did it" \
            "(.attempts | length) > 0 and all(.attempts[]; .engine == \"${engine}\") and .persona.engine == \"${engine}\""
        check "${name}: the flow ended on the results, reached by ${by}" \
            ".final_url | startswith(\"http://try-a.test:8080/results?\") and contains(\"by=${by}\")"
        check "${name}: the results are of the third suggestion" \
            '.dom_html | contains("<h1 id=\"chosen\">oak desk shelf</h1>")'

        record="$(value '.dom_html // "" | capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r')"
        lines="$(jq --raw-input --slurp --compact-output 'split("\n") | map(select(length > 0))' <<< "${record}")"
        check "${name}: the page has its record" 'length > 0' "${lines}"
        check "${name}: the page heard these keys, in order, and no others" \
            "[.[] | select(startswith(\"keydown \"))] == ${keys}" "${lines}"
        check "${name}: the field held the whole text at last" \
            '[.[] | select(startswith("value "))] | last == "value oak desk"' "${lines}"
        check "${name}: the field kept the focus until the choice" \
            '([.[] | startswith("choose ")] | index(true)) as $at | $at != null and (.[0:$at] | index("focus") != null and index("blur") == null)' "${lines}"
        if [ "${by}" = click ]; then
            check "${name}: the pointer pressed the third suggestion and no other" \
                "[.[] | select(startswith(\"active \") or startswith(\"mousedown \") or startswith(\"click \"))] == ${heard}" "${lines}"
        else
            check "${name}: three arrows moved the highlight 1, 2, 3 and nothing was clicked" \
                "[.[] | select(startswith(\"active \") or startswith(\"mousedown \") or startswith(\"click \"))] == ${heard}" "${lines}"
        fi
        check "${name}: the page chose once, the third" \
            "[.[] | select(startswith(\"choose \"))] == [\"choose ${by} 3 oak desk shelf\"]" "${lines}"
    fi

    log="$(site_log "${name}")"
    check "${name}: the server gave the search page once" '[.[] | select(.path == "/")] | length == 1' "${log}"
    check "${name}: the last suggestions asked for were those of the whole text" \
        '[.[] | select(.path == "/suggest") | .q] | last == "oak desk"' "${log}"
    check "${name}: the server got one search, for the chosen suggestion" \
        "[.[] | select(.path == \"/results\") | {pick, by, q}] == [{\"pick\":\"oak desk shelf\",\"by\":\"${by}\",\"q\":null}]" "${log}"

    if [ "${_failed}" -gt "${before}" ]; then
        note "--- ${name}: the items"
        printf '%s\n' "${items}" | head -c 4000
        echo
        note "--- ${name}: the result of the last page"
        printf '%s\n' "${result}" | head -c 4000
        echo
        note "--- ${name}: what the page heard"
        printf '%s\n' "${record}"
        note "--- ${name}: what the server was asked"
        printf '%s\n' "${log}"
    fi
}

for engine in chromium firefox; do
    one_flow "${engine}" click
    one_flow "${engine}" enter
done
finish
