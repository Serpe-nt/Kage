#!/usr/bin/env bash
# try: a form whose fields are drawn anew at every key, focus and caret put back: nothing typed is lost or doubled, in both browsers
# limit: 12m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# The form: one state, and every key draws all three fields anew from it, as a
# framework that renders a whole form does. The field that had the focus gets
# the focus and the caret back. When it draws depends on the field typed into:
# at once (label), at the next frame (place), 30 ms later (note). Like such
# frameworks it does not draw while an accent is being composed.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = `
body { font-family: sans-serif; margin: 40px; line-height: 1.5; }
.field { margin: 0 0 14px; }
label { display: block; }
input { width: 520px; padding: 8px; font-size: 16px; box-sizing: border-box; }
button { padding: 8px 24px; font-size: 16px; }
#record { margin-top: 260px; font-size: 11px; color: #555; }
`;

const script = `
const run = new URLSearchParams(location.search).get('run');
const heard = JSON.parse(sessionStorage.getItem('heard:' + run) || '[]');
const record = document.getElementById('record');
record.textContent = heard.join('\\n');
function note(line) {
  heard.push(line);
  sessionStorage.setItem('heard:' + run, JSON.stringify(heard));
  record.textContent = heard.join('\\n');
}
const form = document.getElementById('order');
if (form) {
  document.getElementById('run').value = run;
  const fields = document.getElementById('fields');
  const captions = { label: 'Name on the parcel', place: 'Street and number', note: 'Note for the courier' };
  const state = { label: '', place: '', note: '' };
  let composing = false;
  let drawn = 0;

  function draw() {
    const held = fields.contains(document.activeElement) ? document.activeElement : null;
    const from = held && held.selectionStart;
    const to = held && held.selectionEnd;
    // What the fields hold now is what is drawn: the page itself loses nothing.
    for (const input of fields.querySelectorAll('input')) state[input.name] = input.value;
    fields.innerHTML = Object.keys(captions).map((key) =>
      '<div class="field"><label for="' + key + '">' + captions[key] + '</label>' +
      '<input id="' + key + '" name="' + key + '" type="text" autocomplete="off" spellcheck="false"></div>').join('');
    for (const input of fields.querySelectorAll('input')) input.value = state[input.name];
    if (held) {
      const next = document.getElementById(held.id);
      next.focus({ preventScroll: true });
      next.setSelectionRange(from, to);
      drawn += 1;
      note('redraw ' + held.id + ' ' + drawn);
    }
  }
  const drawUnlessComposing = () => { if (!composing) draw(); };

  draw();
  form.addEventListener('compositionstart', () => { composing = true; });
  form.addEventListener('compositionend', () => { composing = false; });
  form.addEventListener('input', (event) => {
    const field = event.target;
    state[field.name] = field.value;
    note('input ' + field.id + ' ' + field.value);
    if (event.isComposing || composing) return;
    if (field.id === 'label') draw();
    else if (field.id === 'place') requestAnimationFrame(drawUnlessComposing);
    else setTimeout(drawUnlessComposing, 30);
  });
  document.addEventListener('keydown', (event) => {
    note('keydown ' + (event.target.id || event.target.localName) + ' ' + (event.key === ' ' ? 'Space' : event.key));
  });
}
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head>
<body><main>${body}<pre id="record"></pre></main><script src="/app.js"></script></body></html>`;

const form = page('Parcel label', `
<h1>Order a parcel label</h1>
<p>Fill in the three lines and press Enter to send the order.</p>
<form id="order" action="/send" method="get">
<input type="hidden" id="run" name="run">
<div id="fields"></div>
<button type="submit">Send the order</button>
</form>`);

const sent = page('Order sent', `
<h1 id="done">Order sent</h1><p>Your label is being printed and will be with you soon.</p>`);

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const send = (type, body) => {
    res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
    res.end(body);
  };
  if (url.pathname === '/style.css') return send('text/css', style);
  if (url.pathname === '/app.js') return send('text/javascript', script);
  if (url.pathname === '/favicon.ico') { res.writeHead(204); return res.end(); }
  const query = Object.fromEntries(url.searchParams);
  console.log(JSON.stringify({ path: url.pathname, run: query.run, label: query.label, place: query.place, note: query.note }));
  return send('text/html; charset=utf-8', url.pathname === '/send' ? sent : form);
}).listen(8080, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# Capitals, doubled letters, digits, signs, and letters that some keyboards
# have no key of their own for.
label='Jonna Abbott-Quill, 42b'
place='Große Löwenstraße 7, Hof B @ Tor 3'
remark='Please ring twice: café René, 2nd floor (left). Thanks a lot!'

# site_log <run>: what the server was asked in that run, in order.
site_log() {
    served try-a.test | jq --raw-input --compact-output --arg run "$1" 'fromjson? | objects | select(.run == $run)' \
        | jq --slurp --compact-output .
}

# one_flow <engine>
one_flow() {
    local engine="$1" before="${_failed}"
    local body items='' result='' record='' lines='[]' log request field text least

    echo "==> ${engine}"
    body="$(jq --null-input --compact-output --arg engine "${engine}" --arg url "http://try-a.test:8080/?run=${engine}" \
        --arg label "${label}" --arg place "${place}" --arg note "${remark}" '{
            type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {typos: true},
            actions: [
                {action: "goto", url: $url},
                {action: "type", selector: "#label", text: $label},
                {action: "type", selector: "#place", text: $place},
                {action: "type", selector: "#note", text: $note},
                {action: "press", key: "Enter"},
                {action: "wait_for", selector: "#done"}]}')"
    job "${body}"
    if [ -z "${JOB}" ]; then
        fail "${engine}: the job was accepted" "HTTP ${STATUS} ${BODY}"
        return
    fi
    job_end "${JOB}" 300

    call GET "/v1/jobs/${JOB}/items"
    expect 200 "${engine}: the job's items"
    items="${BODY}"
    check "${engine}: every step is there, in order" \
        '[.items[].step.action] == ["goto","type","type","type","press","wait_for","final"]'
    check "${engine}: every step is ok" \
        '(.items | length) == 7 and all(.items[:-1][]; .step.ok == true and .step.error == null)'
    check "${engine}: no step that failed is silent about why" \
        '(.items | length) > 0 and all(.items[]; .step.ok != false or ((.step.error // "") | length) > 0)'
    check "${engine}: the job succeeded and no step names an opened tab" \
        '(.items | length) > 0 and all(.items[]; .state == "succeeded" and (.step.opened_tabs // []) == [])'

    request="$(value '.items[-1] | select(.step.action == "final") | .request_id // empty')"
    if [ -z "${request}" ]; then
        fail "${engine}: the page the flow ended on has a result" "${items}"
    else
        call GET "/v1/results/${request}"
        expect 200 "${engine}: the result of the last page"
        result="${BODY}"
        check "${engine}: ${engine} did it, in one attempt" \
            "(.attempts | length) == 1 and .attempts[0].engine == \"${engine}\" and .persona.engine == \"${engine}\""
        check "${engine}: the flow ended on the page that says the order was sent" \
            '(.final_url | startswith("http://try-a.test:8080/send?")) and (.dom_html | contains("<h1 id=\"done\">"))'

        record="$(value '.dom_html // "" | capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r')"
        lines="$(jq --raw-input --slurp --compact-output 'split("\n") | map(select(length > 0))' <<< "${record}")"
        check "${engine}: the page has its record" 'length > 0' "${lines}"
        # Well under one draw for each character, so that an accent or two that
        # are not drawn do not count; well over what a try of nothing would give.
        for field in label place note; do
            case "${field}" in
            label) text="${label}" least=18 ;;
            place) text="${place}" least=25 ;;
            note) text="${remark}" least=45 ;;
            esac
            check "${engine}: ${field} was drawn anew while it was typed into" \
                "([.[] | select(startswith(\"redraw ${field} \"))] | length) >= ${least}" "${lines}"
            equal "${engine}: ${field} held exactly the text at last" \
                "$(jq --raw-output --arg start "input ${field} " '[.[] | select(startswith($start))] | (last // "") | ltrimstr($start)' <<< "${lines}")" \
                "${text}"
        done
        check "${engine}: no key went to the page instead of a field" \
            '(any(.[]; startswith("keydown label "))) and all(.[]; (startswith("keydown body ") or startswith("keydown html ")) | not)' "${lines}"
        check "${engine}: Enter was heard once, in the last field" \
            '[.[] | select(startswith("keydown ") and endswith(" Enter"))] == ["keydown note Enter"]' "${lines}"
    fi

    log="$(site_log "${engine}")"
    check "${engine}: the server gave the form once" '[.[] | select(.path == "/")] | length == 1' "${log}"
    check "${engine}: the server got one order" '[.[] | select(.path == "/send")] | length == 1' "${log}"
    equal "${engine}: the order has the name as typed" \
        "$(jq --raw-output '[.[] | select(.path == "/send") | .label] | join("|")' <<< "${log}")" "${label}"
    equal "${engine}: the order has the street as typed" \
        "$(jq --raw-output '[.[] | select(.path == "/send") | .place] | join("|")' <<< "${log}")" "${place}"
    equal "${engine}: the order has the note as typed" \
        "$(jq --raw-output '[.[] | select(.path == "/send") | .note] | join("|")' <<< "${log}")" "${remark}"

    if [ "${_failed}" -gt "${before}" ]; then
        note "--- ${engine}: the items"
        printf '%s\n' "${items}" | head -c 5000
        echo
        note "--- ${engine}: the result of the last page"
        printf '%s\n' "${result}" | head -c 3000
        echo
        note "--- ${engine}: what the page heard"
        printf '%s\n' "${record}"
        note "--- ${engine}: what the server was asked"
        printf '%s\n' "${log}"
    fi
}

for engine in chromium firefox; do
    one_flow "${engine}"
done
finish
