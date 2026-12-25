#!/usr/bin/env bash
# try: an order form whose links open new tabs between its fields, two in a row and one that answers late, in both browsers
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# The shop: an order form with three links into a new tab between its fields.
# The third one's page is held back until the form's page has told the server
# of ten characters of the last field, so it arrives in the middle of typing.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = 'body{font:16px sans-serif;max-width:40em;margin:2em auto}label{display:block;margin:.8em 0}' +
    'input{display:block;width:100%;padding:.4em}button{padding:.5em 1.5em}' +
    '#heard{height:6em;overflow:auto;white-space:pre-wrap;word-break:break-all;font-size:11px}';
const html = (title, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title><style>${style}</style></head><body>${body}</body></html>`;

const order = () => html('Your order', `<main><h1>Your order</h1>
<p>Three things to fill in and the parcel is on its way.</p>
<form id="order">
<label>Your name <input id="name" name="name" autocomplete="off"></label>
<p>Before you go on, read the <a id="terms" target="_blank" rel="noopener">terms of sale</a>
or the <a id="privacy" target="_blank" rel="noopener">privacy notice</a>.</p>
<label>Street <input id="street" name="street" autocomplete="off"></label>
<p>Our <a id="shipping" target="_blank" rel="noopener">delivery times</a> differ by area.</p>
<label>Note for the courier <input id="note" name="note" autocomplete="off"></label>
<button id="send" type="submit">Send order</button>
</form><pre id="heard"></pre></main><script>
const q = location.search;
const heard = [];
const hear = (entry) => { heard.push(entry); document.getElementById('heard').textContent = JSON.stringify(heard); };
for (const id of ['terms', 'privacy', 'shipping']) document.getElementById(id).href = '/' + id + q;
document.addEventListener('keydown', (e) => hear({ t: 'key', at: e.target.id, k: e.key }), true);
document.addEventListener('click', (e) => hear({ t: 'click', at: e.target.id }), true);
addEventListener('blur', (e) => { if (e.target === window) hear({ t: 'blur' }); });
addEventListener('focus', (e) => { if (e.target === window) hear({ t: 'focus' }); });
document.getElementById('note').addEventListener('input', (e) => fetch('/progress' + q + '&n=' + e.target.value.length, { method: 'POST' }));
document.getElementById('order').addEventListener('submit', (e) => {
    e.preventDefault();
    const value = (id) => document.getElementById(id).value;
    const body = JSON.stringify({ name: value('name'), street: value('street'), note: value('note') });
    fetch('/send' + q, { method: 'POST', headers: { 'content-type': 'application/json' }, body }).then(() => {
        hear({ t: 'sent', focus: document.hasFocus() });
        document.body.dataset.sent = '1';
    });
});
document.body.dataset.ready = '1';
</script>`);

// A page read in its new tab. It has a search field with the focus, so that a
// key or a press that went here instead of the order form is heard.
const aside = (tab, title, text) => html(title, `<main><h1>${title}</h1><p>${text}</p>
<label>Search these pages <input id="find" autofocus></label></main><script>
const q = location.search + '&tab=${tab}';
for (const type of ['keydown', 'mousedown', 'input', 'paste'])
    document.addEventListener(type, () => fetch('/tabheard' + q + '&what=' + type, { method: 'POST' }), true);
const beat = () => fetch('/beat' + q, { method: 'POST' });
beat();
setInterval(beat, 500);
</script>`);

const asides = {
    '/terms': aside('terms', 'Terms of sale', 'Goods stay ours until they are paid for. Returns within two weeks.'),
    '/privacy': aside('privacy', 'Privacy notice', 'We keep your address only as long as the parcel needs it.'),
    '/shipping': aside('shipping', 'Delivery times', 'Two days in town, four days everywhere else.'),
};

const typed = {}; // the most characters of the note heard, by run
const held = {}; // the answer to /shipping that waits, by run
const release = (run, why) => {
    const res = held[run];
    if (!res) return;
    delete held[run];
    console.log(`ANSWER ${run} shipping ${why}`);
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(asides['/shipping']);
};

http.createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const run = url.searchParams.get('run');
    const tab = url.searchParams.get('tab');
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
        const page = (text) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(text); };
        const done = () => { res.writeHead(204); res.end(); };
        if (req.method === 'GET' && run) console.log(`GET ${run} ${url.pathname}`);
        if (url.pathname === '/order' && run) return page(order());
        if (url.pathname === '/shipping' && run) {
            held[run] = res;
            if ((typed[run] ?? 0) >= 10) return release(run, 'at-once');
            setTimeout(() => release(run, 'after-60-s'), 60000);
            return;
        }
        if (asides[url.pathname] && run) return page(asides[url.pathname]);
        if (url.pathname === '/progress') {
            const n = Number(url.searchParams.get('n'));
            console.log(`PROGRESS ${run} ${n}`);
            typed[run] = Math.max(typed[run] ?? 0, n);
            if (n >= 10) release(run, 'while-typing');
            return done();
        }
        if (url.pathname === '/send') { console.log(`SENT ${run} ${body}`); return done(); }
        if (url.pathname === '/beat') { console.log(`BEAT ${run} ${tab}`); return done(); }
        if (url.pathname === '/tabheard') { console.log(`TABHEARD ${run} ${tab} ${url.searchParams.get('what')}`); return done(); }
        res.writeHead(404);
        res.end();
    });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# Letters, digits and spaces only: nothing a layout makes with a dead key.
NAME='Ada Miller'
STREET='Harbour Lane 12'
NOTE='please leave the parcel with the neighbour on the second floor'
TEXT="${NAME}${STREET}${NOTE}"

lines() { served try-a.test | grep --count "^$1\$"; } # how often the server said this line

for engine in chromium firefox; do
    echo "==> ${engine}"
    failed_before="${_failed}"
    record='' items=''
    order="http://try-a.test/order?run=${engine}"
    terms="http://try-a.test/terms?run=${engine}"
    privacy="http://try-a.test/privacy?run=${engine}"
    shipping="http://try-a.test/shipping?run=${engine}"
    flow="$(jq --null-input --compact-output \
        --arg url "${order}" --arg engine "${engine}" --arg name "${NAME}" --arg street "${STREET}" --arg note "${NOTE}" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 240000,
        persona: {engines: [$engine]}, behavior: {typos: false},
        actions: [
            {action: "goto", url: $url},
            {action: "wait_for", selector: "body[data-ready]"},
            {action: "type", selector: "#name", text: $name},
            {action: "click", selector: "#terms"},
            {action: "click", selector: "#privacy"},
            {action: "type", selector: "#street", text: $street},
            {action: "click", selector: "#shipping"},
            {action: "type", selector: "#note", text: $note, timeout_ms: 90000},
            {action: "click", selector: "#send"},
            {action: "wait_for", selector: "body[data-sent]"},
            {action: "extract", include: ["dom"]}
        ]}')"
    job "${flow}"
    if [ -z "${JOB}" ]; then
        fail "${engine}: the flow is accepted" "HTTP ${STATUS} ${BODY}"
        continue
    fi
    job_end "${JOB}" 300
    state="$(value .state)"
    # The beats are counted from here on: the job has just been said to be over.
    sleep 1
    beats_terms="$(lines "BEAT ${engine} terms")"
    beats_privacy="$(lines "BEAT ${engine} privacy")"
    beats_shipping="$(lines "BEAT ${engine} shipping")"

    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="${BODY}"
    equal "${engine}: the job succeeded" "${state}" succeeded
    check "${engine}: eleven steps and the last page" '.items | length == 12'
    check "${engine}: every step is ok" '[.items[] | select(.step.action != "final")] | length == 11 and all(.step.ok == true)'
    check "${engine}: ${engine} did it" '.items[-1].result.attempts | length >= 1 and all(.engine == "'"${engine}"'")'
    check "${engine}: no step before the first link names a tab" '(.items | length == 12) and ([.items[0:3][].step.opened_tabs[]] == [])'
    equal "${engine}: opened_tabs names the three tabs, once each, in order" \
        "$(value '[.items[].step.opened_tabs[]?] | join(" ")')" "${terms} ${privacy} ${shipping}"
    note "${engine}: named by: $(value '[.items[] | select((.step.opened_tabs | length) > 0) | "step \(.seq) \(.step.action) \(.step.opened_tabs | length)"] | join(", ")')"
    note "${engine}: durations (ms): $(value '[.items[].step.duration_ms] | tostring')"
    check "${engine}: the flow ended on the order page" '.items[-1].result.final_url == "'"${order}"'"'

    extract_id="$(value '.items[10].request_id // empty')"
    if [ -z "${extract_id}" ]; then
        fail "${engine}: the extract step has a result" "${items}"
    else
        call GET "/v1/results/${extract_id}"
        record="$(value '.dom_html | capture("<pre id=\"heard\">(?<t>[^<]*)</pre>").t')"
        if [ "$(jq 'length > 0' <<< "${record}" 2> /dev/null)" != true ]; then
            fail "${engine}: the page's record is in the extract" "${BODY}"
        else
            pass "${engine}: the page's record is in the extract"
            equal "${engine}: the order page heard every key of the three texts, in order" \
                "$(jq --raw-output '[.[] | select(.t == "key" and (.k | length) == 1) | .k] | join("")' <<< "${record}")" "${TEXT}"
            equal "${engine}: it heard one press on each link and on Send, in order" \
                "$(jq --raw-output '[.[] | select(.t == "click" and (.at | IN("terms", "privacy", "shipping", "send"))) | .at] | join(" ")' <<< "${record}")" \
                "terms privacy shipping send"
            check "${engine}: the order page had the focus when it was sent" '[.[] | select(.t == "sent")] == [{t: "sent", focus: true}]' "${record}"
        fi
    fi

    sent="$(served try-a.test | sed --quiet "s/^SENT ${engine} //p")"
    equal "${engine}: the server got one order" "$(grep --count . <<< "${sent}")" 1
    equal "${engine}: with the three texts whole" \
        "$(jq --raw-output '"\(.name)|\(.street)|\(.note)"' <<< "${sent}" 2> /dev/null)" "${NAME}|${STREET}|${NOTE}"
    for path in order terms privacy shipping; do
        equal "${engine}: /${path} was asked for once" "$(lines "GET ${engine} /${path}")" 1
    done

    # Was the late page really in the browser while the note was typed?
    first_beat="$(served try-a.test | grep --line-number --max-count=1 "^BEAT ${engine} shipping\$" | cut -d: -f1)"
    last_key="$(served try-a.test | grep --line-number --max-count=1 "^PROGRESS ${engine} ${#NOTE}\$" | cut -d: -f1)"
    note "${engine}: $(served try-a.test | grep "^ANSWER ${engine} " || echo 'the late page was never answered')"
    if [ -n "${first_beat}" ] && [ -n "${last_key}" ] && [ "${first_beat}" -lt "${last_key}" ]; then
        pass "${engine}: the late tab came up in the middle of the typing"
    elif [ -n "${first_beat}" ] && [ -n "${last_key}" ]; then
        not_met "${engine}: the late tab came up in the middle of the typing"
    else
        fail "${engine}: the late tab came up and the note was typed to its end" "first beat at line '${first_beat}', last character at line '${last_key}'"
    fi

    # The tabs ran (else their silence says nothing), and are gone.
    sleep 4
    for tab in terms privacy shipping; do
        before="beats_${tab}"
        before="${!before}"
        if [ "${before}" -eq 0 ]; then
            fail "${engine}: the ${tab} tab ran" "not one beat from it"
            continue
        fi
        equal "${engine}: the ${tab} tab is gone after the flow (beats then and 4 s later)" "$(lines "BEAT ${engine} ${tab}")" "${before}"
    done
    if [ "${beats_terms}${beats_privacy}${beats_shipping}" != 000 ]; then
        equal "${engine}: no tab heard a key or a press" "$(served try-a.test | grep "^TABHEARD ${engine} " || true)" ""
    fi

    if [ "${_failed}" -gt "${failed_before}" ]; then
        echo "--- ${engine}: the items";          head -c 6000 <<< "${items}"; echo
        echo "--- ${engine}: the page's record";  head -c 6000 <<< "${record}"; echo
        echo "--- ${engine}: the server's record (beats left out)"
        served try-a.test | grep -E "^(GET|PROGRESS|ANSWER|SENT|TABHEARD) ${engine} " | head -n 150
    fi
done
finish
