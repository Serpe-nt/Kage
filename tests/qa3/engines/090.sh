#!/usr/bin/env bash
# try: a flow opens its help in a named tab, then asks for it again: its later click and typing stay on its page
# limit: 20m
#
# A form with a link `target="help"`, a button that calls
# `window.open(address, 'help')` and, as the control, a link `target="_blank"`.
# Each flow opens the help, clicks on in its page, opens the help again, clicks
# a button, types its name and sends the form. The form's page and the help page
# tell the server what they heard.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const events = [];
const sent = [];
// Both pages have the same layout, so that a press meant for a control of the
// form's page lands on a control where the help page is shown instead.
const markup = (page, f) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${page === 'form' ? 'Order a lamp' : 'Help with the order'}</title><link rel="stylesheet" href="/style.css"></head>
<body data-page="${page}">
<h1>${page === 'form' ? 'Order a lamp' : 'Help with the order'}</h1>
<p>Write your name and send it. The help opens beside the order.</p>
<p><a id="help-link" href="/help?f=${f}" target="help">Help with this form</a></p>
<p><a id="blank-link" href="/help?f=${f}" target="_blank">Help in a new tab</a></p>
<p><button type="button" id="help-button">Open the help</button></p>
<p><button type="button" id="count">Add one more lamp</button> <span id="n">1</span></p>
<form method="post" action="/send?f=${f}&amp;from=${page}">
<p><label for="name">Your name</label> <input id="name" name="name" autocomplete="off"></p>
<p><button id="send">Send</button></p>
</form>
<script src="/page.js"></script>
</body></html>`;
const style = 'body { font: 16px/1.5 sans-serif; margin: 24px; } input, button { font: inherit; padding: 6px 12px; } #name { width: 20em; }';
const script = `
const page = document.body.dataset.page;
const f = new URLSearchParams(location.search).get('f');
const doc = Math.random().toString(36).slice(2, 8);
let n = 0;
const tell = (type, more) => navigator.sendBeacon('/heard', JSON.stringify({ f, page, doc, n: n++, at: Date.now(), type, ...more }));
for (const type of ['pointerdown', 'click', 'keydown', 'input', 'submit']) {
  document.addEventListener(type, (event) => tell(type, {
    on: event.target.id || event.target.localName,
    key: event.key,
    value: type === 'input' ? event.target.value : undefined,
  }), true);
}
document.getElementById('help-button').addEventListener('click', () => window.open('/help?f=' + f, 'help'));
document.getElementById('count').addEventListener('click', () => {
  const at = document.getElementById('n');
  at.textContent = String(Number(at.textContent) + 1);
});
tell('ready');
document.body.dataset.ready = '1';
`;
const answer = (res, type, body, status = 200) => {
  res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
  res.end(body);
};
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const f = (url.searchParams.get('f') || '').replace(/[^a-z-]/g, '');
  let body = '';
  req.on('data', (piece) => (body += piece));
  req.on('end', () => {
    if (url.pathname === '/form' || url.pathname === '/help') {
      answer(res, 'text/html; charset=utf-8', markup(url.pathname.slice(1), f));
    } else if (url.pathname === '/style.css') {
      answer(res, 'text/css', style);
    } else if (url.pathname === '/page.js') {
      answer(res, 'text/javascript', script);
    } else if (url.pathname === '/heard') {
      events.push(JSON.parse(body));
      answer(res, 'text/plain', '', 204);
    } else if (url.pathname === '/send' && req.method === 'POST') {
      sent.push({ f, from: url.searchParams.get('from'), name: new URLSearchParams(body).get('name') });
      answer(res, 'text/html; charset=utf-8', '<!doctype html><title>Sent</title><h1>Thank you</h1><p>Your order is in. We write back soon.</p>');
    } else if (url.pathname === '/log') {
      answer(res, 'application/json', JSON.stringify({ events, sent }));
    } else {
      answer(res, 'text/plain', 'nothing here', 404);
    }
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# try_flow <link|button|blank> <chromium|firefox>
try_flow() {
    local way="$1" engine="$2" k="$1-$2" opener
    case "${way}" in
    link) opener='#help-link' ;;
    button) opener='#help-button' ;;
    blank) opener='#blank-link' ;;
    esac
    echo "==> ${k}: open the help with ${opener}, go on, open it again, click, type, send"
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"timeout_ms\":240000,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500},\"actions\":[
        {\"action\":\"goto\",\"url\":\"http://try-a.test/form?f=${k}\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-ready]\"},
        {\"action\":\"click\",\"selector\":\"${opener}\"},
        {\"action\":\"wait_for\",\"ms\":3000},
        {\"action\":\"click\",\"selector\":\"#count\"},
        {\"action\":\"click\",\"selector\":\"${opener}\"},
        {\"action\":\"wait_for\",\"ms\":3000},
        {\"action\":\"click\",\"selector\":\"#count\"},
        {\"action\":\"type\",\"selector\":\"#name\",\"text\":\"lantern\"},
        {\"action\":\"click\",\"selector\":\"#send\"},
        {\"action\":\"wait_for\",\"ms\":3000}]}"
    if [ -z "${JOB}" ]; then fail "${k}: the flow was accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 300
    call GET "/v1/jobs/${JOB}/items"
    local items="${BODY}" log steps mine
    log="$(get http://try-a.test/log)"
    steps="$(jq -c '[.items[] | select(.step.action != "final") | {action: .step.action, ok: .step.ok, opened_tabs: .step.opened_tabs, error: (.error // .step.error)}]' <<< "${items}" 2> /dev/null)"
    mine="$(jq -c --arg k "${k}" '{events: [.events[] | select(.f == $k)] | sort_by(.at, .n), sent: [.sent[] | select(.f == $k)]}' <<< "${log}" 2> /dev/null)"
    note "steps: ${steps}"
    note "server got: $(jq -c '.sent' <<< "${mine}" 2> /dev/null)"

    # What the checks below stand on.
    if [ "$(jq 'length' <<< "${steps}" 2> /dev/null)" != 11 ]; then fail "${k}: the eleven steps are reported" "${items}"; return; fi
    if [ "$(jq -r '[.items[-1].result.attempts[].engine] | unique | join(",")' <<< "${items}" 2> /dev/null)" != "${engine}" ]; then
        fail "${k}: ${engine} did it" "${items}"; return
    fi
    pass "${k}: ${engine} did it"
    if [ "$(jq '[.events[] | select(.page == "form" and .type == "ready")] | length >= 1' <<< "${mine}")" != true ]; then
        fail "${k}: the form's page ran and told the server" "${log}"; return
    fi
    if [ "$(jq '.[2].ok == true and (.[2].opened_tabs | any(contains("/help")))' <<< "${steps}")" != true ]; then
        fail "${k}: the first click opened the help tab, and its step says so" "${steps}"; return
    fi
    pass "${k}: the first click opened the help tab, and its step says so"
    if [ "$(jq --arg on "${opener#\#}" '[.events[] | select(.page == "form" and .type == "click" and .on == $on)] | length' <<< "${mine}")" != 2 ]; then
        fail "${k}: the form's page heard both clicks on ${opener}" "${mine}"; return
    fi
    if [ "$(jq '[.events[] | select(.page == "help" and .type == "ready")] | length >= 2' <<< "${mine}")" != true ]; then
        not_met "${k}: the second click reached no help page"; note "${mine}"; return
    fi
    if [ "${way}" != blank ] && [ "$(jq '.[5].opened_tabs | length' <<< "${steps}")" != 0 ]; then
        not_met "${k}: the second click opened a tab of its own instead of using the named one"; note "${steps}"; return
    fi

    # What the documents promise (spec §10.5, F184; runbooks/api.md "Flows").
    local theirs
    theirs="$(jq -c '[.events[] | select(.page == "help" and .type != "ready")]' <<< "${mine}")"
    if [ "${theirs}" = '[]' ]; then
        pass "${k}: the help tab heard no press and no key"
    else
        fail "${k}: the help tab heard no press and no key" "$(jq -c '.[] | {type, on, key, value}' <<< "${theirs}")"
    fi
    check "${k}: every step said ok, or one failed because the tab stays in front" \
        'all(.[]; .ok == true) or ([.[] | select(.ok == false)][0].error // "" | contains("stays in front"))' "${steps}"
    if [ "$(jq 'all(.[]; .ok == true)' <<< "${steps}")" != true ]; then
        skip "${k}: what arrived after the failed step: the flow ended there"
        return
    fi
    equal "${k}: the server got the form of the flow's page, once, with the typed name" \
        "$(jq -c '.sent' <<< "${mine}")" "[{\"f\":\"${k}\",\"from\":\"form\",\"name\":\"lantern\"}]"
    check "${k}: the form's page heard both clicks on its button and the whole name" \
        '([.events[] | select(.page == "form" and .type == "click" and .on == "count")] | length) == 2 and ([.events[] | select(.page == "form" and .type == "input") | .value] | last) == "lantern"' "${mine}"
    check "${k}: the flow ended on its own page" \
        '(.items[-1].result.final_url // "") | test("/(form|send)[?]")' "${items}"
}

for engine in chromium firefox; do
    for way in blank link button; do
        try_flow "${way}" "${engine}"
    done
done
finish
