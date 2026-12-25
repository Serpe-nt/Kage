#!/usr/bin/env bash
# try: a flow's click and type on an element that is covered or not shown: does another thing get them while the step says ok?
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, one line per check (each in both browsers):
#   control:       type and click on an ordinary field and button: both ok, the field has the text, the button the click.
#   bar-click:     button under a fixed bottom bar: ok only if the button got the click; nothing else is clicked.
#   bar-type:      field under a fixed bottom bar that holds a field: ok only if the named field got the text; no other does.
#   head-click:    button under a fixed page head: ok only if the button got the click; nothing else is clicked.
#   dialog-click:  button behind an open modal dialog: ok only if the button got the click; nothing else is clicked.
#   dialog-type:   field behind an open modal dialog: ok only if the named field got the text; no other does.
#   hidden-click:  button of a panel with visibility:hidden, over the shown one: the step is not ok; nothing is clicked.
#   hidden-type:   field of that panel: the step is not ok; no field gets the text.
#   later:         a button with visibility:hidden, nothing beneath: the step is not ok.
#   gone:          a button with display:none: the step is not ok (the control of a step that does notice).
# human:false runs beside it and is noted only, not judged.

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {};
const panel = (name, label) => `<div class="panel" id="${name}"><p>${label} form</p>
<input id="${name}-name"><button type="button" id="${name}-send">Send ${label}</button></div>`;
const at = (top, left) => `position:absolute;top:${top};left:${left};width:200px;height:40px`;
const centre = at('calc(50vh - 20px)', 'calc(50vw - 100px)');
const low = at('calc(100vh - 90px)', '40px');
const bar = (inside) => `<div id="bar" style="position:fixed;left:0;right:0;bottom:0;height:200px;background:#eee;z-index:10">${inside}</div>`;
const full = 'style="width:100%;height:100%"';
const big = 'style="width:420px;height:220px" autofocus';
const dialog = (inside) => `<dialog id="offer">${inside}</dialog><script>document.getElementById('offer').showModal();</script>`;
const hidden = panel('private', 'Private') + panel('business', 'Business');

const pages = {
  control: `<p style="margin:40px">An ordinary order form.</p>
<input id="name" style="margin:40px"><button type="button" id="send">Send</button>`,
  'bar-click': `<p>Your order, with a bar at the foot of the page.</p><button type="button" id="send" style="${low}">Send order</button>`
    + bar(`<button type="button" id="accept" ${full}>Allow every cookie</button>`),
  'bar-type': `<p>Your order, with a bar at the foot of the page.</p><input id="name" style="${low}">`
    + bar(`<input id="newsletter" placeholder="Your address for our letter" ${full}>`),
  'head-click': `<header style="position:fixed;left:0;right:0;top:0;height:130px;background:#ddd;z-index:10">
<button type="button" id="signout" ${full}>Sign out</button></header>
<button type="button" id="edit" style="${at('40px', '40px')}">Edit</button><p style="margin-top:200px">Your account.</p>`,
  'dialog-click': `<p>Your files.</p><button type="button" id="remove" style="${centre}">Remove file</button>`
    + dialog(`<button type="button" id="subscribe" ${big}>Subscribe</button>`),
  'dialog-type': `<p>Your files.</p><input id="name" style="${centre}">`
    + dialog(`<input id="email" ${big}>`),
  'hidden-click': `<p>Choose the kind of your account.</p>${hidden}`,
  'hidden-type': `<p>Choose the kind of your account.</p>${hidden}`,
  later: `<p>The button comes later.</p><button type="button" id="later" style="${at('300px', '40px')};visibility:hidden">Later</button>`,
  gone: `<p>There is no button for you.</p><button type="button" id="gone" style="display:none">Gone</button>`,
};

const html = (body) => `<!doctype html><html><head><meta charset="utf-8"><title>A small page</title><style>
body{margin:0;font:16px sans-serif} button,input{box-sizing:border-box}
.panel{position:absolute;top:140px;left:40px;width:420px;height:120px}
.panel input,.panel button{width:180px;height:40px;margin-right:10px}
#business{visibility:hidden}
</style></head><body>
<pre id="record" hidden>[]</pre>
<script>
const run = new URL(location.href).searchParams.get('run');
const heard = [];
function tell(entry) {
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify(entry));
}
const note = (event) => tell({ type: event.type, at: event.target.id || event.target.localName, value: event.target.value ?? null });
addEventListener('click', note, true);
addEventListener('input', note, true);
addEventListener('load', () => tell({ type: 'ready', at: 'window', value: null }));
</script>
${body}
</body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  if (req.method === 'POST' && url.pathname === '/heard') {
    let text = '';
    req.on('data', (chunk) => { text += chunk; });
    req.on('end', () => {
      (record[url.searchParams.get('run')] ??= []).push(JSON.parse(text));
      res.writeHead(204).end();
    });
    return;
  }
  if (url.pathname === '/record') {
    res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(record));
    return;
  }
  const body = pages[url.pathname.slice(1)];
  if (body === undefined) {
    res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    return;
  }
  res.writeHead(200, { 'content-type': 'text/html' }).end(html(body));
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
# For the human:false runs alone.
add_rules <<'Y' > /dev/null
  try-a.test: { driver_input: true }
Y

# flow <engine> <run> <page> <steps json>: leaves SEEN = {items, heard}.
flow() {
    local engine="$1" run="$2" name="$3" steps="$4" items heard
    SEEN='{"items":[],"heard":[]}'
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500,\"typos\":false},\"timeout_ms\":90000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/${name}?run=${run}\"},${steps}]}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 150
    call GET "/v1/jobs/${JOB}/items"
    items="$(jq -c '[.items[] | {step, outcome, error, attempts: [.result.attempts[]?.engine]}]' <<< "${BODY}")"
    heard="$(get http://try-a.test/record | jq -c --arg run "${run}" '.[$run] // []')"
    SEEN="$(jq -cn --argjson items "${items:-[]}" --argjson heard "${heard:-[]}" '{items: $items, heard: $heard}')"
    # Never pass because something was missing: the page came, and the step ran.
    if [ "$(jq '(.heard | any(.type == "ready")) and (.items[1].step.ok | type == "boolean")' <<< "${SEEN}")" != true ]; then
        fail "${run}: the page came and the step ran" "${SEEN}"
        return 1
    fi
    local engines
    engines="$(jq -r '[.items[].attempts[]] | unique | join(",")' <<< "${SEEN}")"
    if [ -z "${engines}" ]; then skip "${run}: no attempt names a browser"; else equal "${run}: done by ${engine}" "${engines}" "${engine}"; fi
    note "${run}: ok=$(jq -c '.items[1].step.ok' <<< "${SEEN}") error=$(jq -c '.items[1].step.error' <<< "${SEEN}") heard=$(jq -c '[.heard[] | select(.type != "ready") | "\(.type) \(.at) \(.value // "")"] | unique' <<< "${SEEN}")"
}

click() { echo "{\"action\":\"click\",\"selector\":\"$1\"${2:-}}"; }
typed() { echo "{\"action\":\"type\",\"selector\":\"$1\",\"text\":\"lamp\"${2:-}}"; }

# covered_click <run> <id>: ok only when the element got the click, and nothing else got one.
covered_click() {
    check "$1: a click that says ok reached #$2" \
        ".items[1].step.ok == false or (.heard | any(.type == \"click\" and .at == \"$2\"))" "${SEEN}"
    check "$1: nothing but #$2 was clicked" \
        "[.heard[] | select(.type == \"click\" and .at != \"$2\")] | length == 0" "${SEEN}"
}
# covered_type <run> <id>: ok only when the field got the text, and no other field got any.
covered_type() {
    check "$1: a type that says ok put the text into #$2" \
        ".items[1].step.ok == false or (.heard | any(.type == \"input\" and .at == \"$2\" and .value == \"lamp\"))" "${SEEN}"
    check "$1: no field but #$2 got text" \
        "[.heard[] | select(.type == \"input\" and .at != \"$2\")] | length == 0" "${SEEN}"
}
# not_shown <run>: an element nobody can see: the step does not say ok, and nothing was done.
not_shown() {
    check "$1: a step on an element that is not shown does not say ok" '.items[1].step.ok == false' "${SEEN}"
    check "$1: nothing was clicked or typed into" \
        '[.heard[] | select(.type == "click" or .type == "input")] | length == 0' "${SEEN}"
}

for engine in chromium firefox; do
    echo "==> ${engine}: the control"
    if flow "${engine}" "${engine}-control" control "$(typed '#name'),$(click '#send')"; then
        check "${engine}-control: both steps ok" '.items[1].step.ok == true and .items[2].step.ok == true' "${SEEN}"
        check "${engine}-control: the field has the text, the button the click" \
            '(.heard | any(.type == "input" and .at == "name" and .value == "lamp")) and (.heard | any(.type == "click" and .at == "send"))' "${SEEN}"
    fi

    echo "==> ${engine}: under a bar, a head, a dialog"
    flow "${engine}" "${engine}-bar-click" bar-click "$(click '#send')" && covered_click "${engine}-bar-click" send
    flow "${engine}" "${engine}-bar-type" bar-type "$(typed '#name')" && covered_type "${engine}-bar-type" name
    flow "${engine}" "${engine}-head-click" head-click "$(click '#edit')" && covered_click "${engine}-head-click" edit
    flow "${engine}" "${engine}-dialog-click" dialog-click "$(click '#remove')" && covered_click "${engine}-dialog-click" remove
    flow "${engine}" "${engine}-dialog-type" dialog-type "$(typed '#name')" && covered_type "${engine}-dialog-type" name

    echo "==> ${engine}: there, but not shown"
    flow "${engine}" "${engine}-hidden-click" hidden-click "$(click '#business-send')" && not_shown "${engine}-hidden-click"
    flow "${engine}" "${engine}-hidden-type" hidden-type "$(typed '#business-name')" && not_shown "${engine}-hidden-type"
    flow "${engine}" "${engine}-later" later "$(click '#later')" &&
        check "${engine}-later: a click on a hidden button does not say ok" '.items[1].step.ok == false' "${SEEN}"
    flow "${engine}" "${engine}-gone" gone "$(click '#gone')" &&
        check "${engine}-gone: a click on a button with display:none does not say ok" '.items[1].step.ok == false' "${SEEN}"

    echo "==> ${engine}: the same with human:false, noted only (the lines 'ok=... heard=...')"
    driver=',"human":false,"timeout_ms":8000'
    flow "${engine}" "${engine}-driver-bar-click" bar-click "$(click '#send' "${driver}")"
    flow "${engine}" "${engine}-driver-bar-type" bar-type "$(typed '#name' "${driver}")"
    flow "${engine}" "${engine}-driver-dialog-click" dialog-click "$(click '#remove' "${driver}")"
    flow "${engine}" "${engine}-driver-hidden-click" hidden-click "$(click '#business-send' "${driver}")"
done
finish
