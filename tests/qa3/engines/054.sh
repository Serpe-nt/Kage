#!/usr/bin/env bash
# try: date, time, slider, colour and search fields: does what a flow's type, press and click say ok to reach the field?
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, each in both browsers. The documents say nothing of these fields: `type` is "type text
# into an element", `press` presses one key, and a page that lost the focus to the browser's own
# dialog (a colour to choose) is put in front again (spec 10.3 to 10.5).
#   date, date-wide: type of 11112031 that says ok leaves the field at 2031-11-11 (the same date with
#                    the day or the month first), never at nothing or another date; the field below
#                    then takes its text, and the form sends both.
#   date-keys:       Tab into the date field and eight presses: every step ok, the field at 2031-11-11.
#   time:            type of 0909 that says ok leaves the field at 09:09 (the personas are German).
#   range:           click, Home, ArrowRight three times: every step ok, the slider at 3, the form sends 3.
#   colour-below/-above: after a click on a colour field a type into the field below / above it is ok
#                    and arrives whole; no colour is chosen; the send button still sends.
#   search:          type, Escape, the site's own clear button, type again, Enter: the form gets the second word.
#   range-type:      noted only: what a type into a slider says.

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {};
const of = (run) => (record[run] ??= { heard: [], got: [] });
const line = (id, label, more) => `<p><label for="${id}">${label}</label><br><input id="${id}" name="${id}" ${more}></p>`;
const above = line('above', 'Your reference', '');
const note = line('note', 'Your note', '');
const send = '<p><button id="send">Send</button></p>';
const pages = {
  date: above + line('day', 'Day of arrival', 'type="date"') + note + send,
  'date-wide': above + line('day', 'Day of arrival', 'type="date" class="wide"') + note + send,
  time: above + line('at', 'Time of arrival', 'type="time"') + note + send,
  range: above + line('volume', 'Loudness', 'type="range" min="0" max="100" value="80"') + note + send,
  colour: above + line('tint', 'Colour of the lamp', 'type="color" value="#336699"') + note + send,
  search: `<p><label for="q">Find a lamp</label><br><input id="q" name="q" type="search">
<button type="button" id="clear" aria-label="Clear">&times;</button></p>` + send,
};

const html = (body, run) => `<!doctype html><html><head><meta charset="utf-8"><title>A small form</title><style>
body{margin:40px;font:16px/1.4 sans-serif} form{width:420px} input,button{font:inherit} p{margin:0 0 14px}
input.wide{width:100%;box-sizing:border-box}
</style></head><body>
<h1>Order a lamp</h1>
<pre id="record" hidden>[]</pre>
<form action="/got" method="get"><input type="hidden" name="run" value="${run}">${body}</form>
<script>
const heard = [];
function tell(entry) {
  entry.n = heard.length;
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  navigator.sendBeacon('/heard?run=${run}', JSON.stringify(entry));
}
const told = (event) => {
  const entry = { type: event.type, at: event.target.id || event.target.localName };
  if (event.type === 'keydown') entry.key = event.key;
  else if (event.type === 'click') { entry.x = Math.round(event.offsetX); entry.wide = event.target.offsetWidth; }
  else if (event.target.value !== undefined) entry.value = event.target.value;
  tell(entry);
};
for (const type of ['click', 'keydown', 'input', 'change', 'search', 'focusin']) addEventListener(type, told, true);
document.getElementById('clear')?.addEventListener('click', () => {
  const q = document.getElementById('q');
  q.value = '';
  tell({ type: 'cleared', at: 'q', value: q.value });
});
addEventListener('load', () => tell({ type: 'ready', at: 'window',
  value: navigator.language + ' ' + new Intl.DateTimeFormat(undefined, { hour: 'numeric' }).resolvedOptions().hourCycle }));
</script>
</body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run') ?? '';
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
  if (url.pathname === '/got') {
    of(run).got.push(Object.fromEntries(url.searchParams));
    res.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Thank you</title><p>Your order came. Thank you.</p>');
    return;
  }
  const body = pages[url.pathname.slice(1)];
  if (body === undefined) {
    res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    return;
  }
  res.writeHead(200, { 'content-type': 'text/html' }).end(html(body, run.replace(/[^a-z-]/g, '')));
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

click() { echo "{\"action\":\"click\",\"selector\":\"$1\"}"; }
typed() { echo "{\"action\":\"type\",\"selector\":\"$1\",\"text\":\"$2\"}"; }
press() { echo "{\"action\":\"press\",\"key\":\"$1\"}"; }

# flow <engine> <run> <page> <steps>: leaves SEEN = {items, heard, got}; false when the page or the step did not come.
flow() {
    local engine="$1" run="$2" name="$3" steps="$4" items site engines
    SEEN='{"items":[],"heard":[],"got":[]}'
    DUMPED=0
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500,\"typos\":false},\"timeout_ms\":120000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/${name}?run=${run}\"},${steps}]}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "expected: a job"$'\n'"got: HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 180
    call GET "/v1/jobs/${JOB}/items"
    items="$(jq -c '[.items[] | {step: {action: .step.action, ok: .step.ok, error: .step.error}, outcome, error, engines: [.result.attempts[]?.engine]}]' <<< "${BODY}")"
    # A beacon may still be on its way as the job ends.
    sleep 1
    site="$(get http://try-a.test/record | jq -c --arg run "${run}" '.[$run] // {heard: [], got: []} | .heard |= sort_by(.n)')"
    SEEN="$(jq -cn --argjson items "${items:-[]}" --argjson site "${site:-null}" '{items: $items, heard: ($site.heard // []), got: ($site.got // [])}')"
    if [ "$(jq '(.heard | any(.type == "ready")) and (.items[1].step.ok | type == "boolean")' <<< "${SEEN}")" != true ]; then
        fail "${run}: the page came and the first step ran" "expected: the page's 'ready' and a step with ok true or false"$'\n'"got: ${SEEN}"
        return 1
    fi
    engines="$(jq -r '[.items[].engines[]] | unique | join(",")' <<< "${SEEN}")"
    if [ -z "${engines}" ]; then skip "${run}: no attempt names a browser"; else equal "${run}: done by ${engine}" "${engines}" "${engine}"; fi
    note "${run}: page $(jq -r '[.heard[] | select(.type == "ready") | .value] | first' <<< "${SEEN}"); steps $(jq -c '[.items[] | select(.step.action != "final") | .step.ok]' <<< "${SEEN}"); errors $(jq -c '[.items[].step.error | select(. != null)]' <<< "${SEEN}")"
}

# dump <run>: once after a failed check of a run, the answer, the page's record and the server's.
dump() {
    if [ "${HELD}" = true ] || [ "${DUMPED}" = 1 ]; then return 0; fi
    DUMPED=1
    echo "     | steps of $1:  $(jq -c '[.items[] | [.step.action, .step.ok, .step.error, .outcome]]' <<< "${SEEN}")"
    echo "     | page of $1:   $(jq -c '[.heard[] | [.type, .at, .key // .value // .x, .wide] | map(select(. != null))]' <<< "${SEEN}")"
    echo "     | server of $1: $(jq -c '.got' <<< "${SEEN}")"
}

ok_of() { jq -r ".items[$1].step.ok" <<< "${SEEN}"; }
# held <field>: the value at the last input the field told of.
held() { jq -r --arg at "$1" '[.heard[] | select(.type == "input" and .at == $at) | .value] | last // "(no input)"' <<< "${SEEN}"; }
# sent <field>: what the server got with the form.
sent() { jq -r --arg at "$1" 'if (.got | length) == 0 then "(no form came)" else .got[0][$at] end' <<< "${SEEN}"; }
# want <run> <what> <got> <expected>
want() { equal "$1: $2" "$3" "$4"; dump "$1"; }

# filled <engine> <run> <page> <field> <text> <value>: type into the field, then into the one below, then send.
filled() {
    local run="$2"
    flow "$1" "${run}" "$3" "$(typed "#$4" "$5"),$(typed '#note' lamp),$(click '#send')" || return 0
    if [ "$(ok_of 1)" != true ]; then
        pass "${run}: the type into #$4 does not say ok"
        note "${run}: it failed: $(jq -c '.items[1].step.error' <<< "${SEEN}")"
        return 0
    fi
    want "${run}" "a type that says ok left #$4 at $6" "$(held "$4")" "$6"
    want "${run}" "the type into the field below is ok" "$(ok_of 2)" true
    want "${run}" "the field below has its text" "$(held note)" lamp
    want "${run}" "the click on the send button is ok" "$(ok_of 3)" true
    want "${run}" "the server got #$4" "$(sent "$4")" "$6"
    want "${run}" "the server got the note" "$(sent note)" lamp
}

# coloured <engine> <run> <field>: a click on the colour field, a type into the field named, then send.
coloured() {
    local run="$2" field="$3"
    flow "$1" "${run}" colour "$(click '#tint'),$(typed "#${field}" 'green lamp'),$(click '#send')" || return 0
    want "${run}" "the click on the colour field is ok" "$(ok_of 1)" true
    want "${run}" "the page heard that click" "$(jq '.heard | any(.type == "click" and .at == "tint")' <<< "${SEEN}")" true
    want "${run}" "the type into #${field} after it is ok" "$(ok_of 2)" true
    want "${run}" "#${field} has the whole text" "$(held "${field}")" 'green lamp'
    want "${run}" "no colour was chosen" "$(jq '[.heard[] | select(.at == "tint" and (.type == "input" or .type == "change"))] | length' <<< "${SEEN}")" 0
    want "${run}" "the click on the send button is ok" "$(ok_of 3)" true
    want "${run}" "the server got the colour as it was" "$(sent tint)" '#336699'
    want "${run}" "the server got the text" "$(sent "${field}")" 'green lamp'
}

for engine in chromium firefox; do
    echo "==> ${engine}: a date"
    filled "${engine}" "${engine}-date" date day 11112031 2031-11-11
    filled "${engine}" "${engine}-date-wide" date-wide day 11112031 2031-11-11

    echo "==> ${engine}: a date by the keys alone"
    run="${engine}-date-keys"
    keys="$(click '#above'),$(press Tab)"
    for key in 1 1 1 1 2 0 3 1; do keys="${keys},$(press "${key}")"; done
    if flow "${engine}" "${run}" date "${keys},$(click '#send')"; then
        want "${run}" "every step is ok" "$(jq '[.items[] | select(.step.action != "final") | .step.ok] | length == 12 and all(. == true)' <<< "${SEEN}")" true
        want "${run}" "the date field is at 2031-11-11" "$(held day)" 2031-11-11
        want "${run}" "the server got the date" "$(sent day)" 2031-11-11
    fi

    echo "==> ${engine}: a time"
    filled "${engine}" "${engine}-time" time at 0909 09:09

    echo "==> ${engine}: a slider"
    run="${engine}-range"
    if flow "${engine}" "${run}" range "$(click '#volume'),$(press Home),$(press ArrowRight),$(press ArrowRight),$(press ArrowRight),$(click '#send')"; then
        want "${run}" "every step is ok" "$(jq '[.items[] | select(.step.action != "final") | .step.ok] | length == 7 and all(. == true)' <<< "${SEEN}")" true
        want "${run}" "the page heard the click on the slider" "$(jq '.heard | any(.type == "click" and .at == "volume")' <<< "${SEEN}")" true
        want "${run}" "the slider heard the four keys" "$(jq -r '[.heard[] | select(.type == "keydown" and .at == "volume") | .key] | join(",")' <<< "${SEEN}")" Home,ArrowRight,ArrowRight,ArrowRight
        want "${run}" "the slider stands at 3" "$(held volume)" 3
        want "${run}" "the server got 3" "$(sent volume)" 3
    fi

    echo "==> ${engine}: a colour"
    coloured "${engine}" "${engine}-colour-below" note
    coloured "${engine}" "${engine}-colour-above" above

    echo "==> ${engine}: a search field"
    run="${engine}-search"
    if flow "${engine}" "${run}" search "$(typed '#q' lamp),$(press Escape),$(click '#clear'),$(typed '#q' desk),$(press Enter)"; then
        note "${run}: after Escape the field told: $(jq -c '[.heard[] | select(.at == "q" and (.type == "input" or .type == "search")) | [.type, .value]]' <<< "${SEEN}")"
        want "${run}" "every step is ok" "$(jq '[.items[] | select(.step.action != "final") | .step.ok] | length == 6 and all(. == true)' <<< "${SEEN}")" true
        want "${run}" "the clear button got its click and the field was empty then" "$(jq '.heard | any(.type == "cleared" and .value == "")' <<< "${SEEN}")" true
        want "${run}" "the field has the second word alone" "$(held q)" desk
        want "${run}" "the server got the second word" "$(sent q)" desk
    fi

    echo "==> ${engine}: a type into a slider, noted only"
    run="${engine}-range-type"
    if flow "${engine}" "${run}" range "$(typed '#volume' 7)"; then
        note "${run}: ok=$(ok_of 1), the page: $(jq -c '[.heard[] | select(.at == "volume") | [.type, .key // .value // .x]]' <<< "${SEEN}")"
    fi
done
finish
