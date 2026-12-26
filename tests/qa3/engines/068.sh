#!/usr/bin/env bash
# try: a window of its own size confirms, tells its opener by postMessage and closes itself; the flow goes on in its page
# limit: 20m
#
# An order page whose button opens a bank's window. Four ways, in both browsers:
#   atonce  the window confirms as it loads and closes itself
#   later   it confirms 2.5 s after it loaded, behind the page by then
#   typing  it confirms once the order page has 8 characters of the note: it
#           closes in the middle of the typing
#   stays   it waits for a press, which a flow cannot give: the flow goes on in
#           its page, where the window lies, and a click on the window's button
#           fails
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = 'body{font:16px sans-serif;margin:12px}h1{font-size:20px;margin:0 0 8px}p{margin:8px 0}' +
    'button,input{display:block;width:260px;box-sizing:border-box;font:inherit;padding:6px}' +
    '#heard{height:5em;overflow:auto;white-space:pre-wrap;word-break:break-all;font-size:11px}';
const html = (title, css, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title><style>${css}</style></head><body>${body}</body></html>`;

const shop = (run, mode) => html('Your order', style, `<main><h1>Your order</h1>
<p><button type="button" id="pay">Confirm with your bank</button></p>
<p><button type="button" id="check">Check the basket</button></p>
<div id="box">Not confirmed yet.</div>
<div id="after"${mode === 'atonce' || mode === 'later' ? ' hidden' : ''}>
<p><label for="note">Note for the courier</label><input id="note" autocomplete="off"></p>
<p><button type="button" id="finish">Finish the order</button></p>
</div>
<pre id="heard"></pre></main><script>
const run = '${run}', mode = '${mode}';
const heard = [];
let n = 0, bank = null, ready = false, told = false, code = '';
const hear = (entry) => {
    const said = { who: 'shop', n: n++, ...entry };
    heard.push(said);
    document.getElementById('heard').textContent = JSON.stringify(heard);
    fetch('/log?run=' + run, { method: 'POST', body: JSON.stringify(said), keepalive: true });
};
const note = document.getElementById('note');
const go = () => {
    if (mode !== 'typing' || told || !ready || note.value.length < 8) return;
    told = true;
    bank.postMessage({ type: 'go' }, location.origin);
};
for (const type of ['pointerdown', 'click', 'keydown']) {
    document.addEventListener(type, (e) => hear({ t: type, at: e.target.id, k: e.key, trusted: e.isTrusted,
        focus: document.hasFocus(), x: e.screenX, y: e.screenY }), true);
}
note.addEventListener('input', go);
addEventListener('message', (e) => {
    const data = e.data || {};
    hear({ t: 'message', origin: e.origin, type: data.type, code: data.code });
    if (e.origin !== location.origin) return;
    if (data.type === 'ready') {
        ready = true;
        document.body.dataset.bankReady = '1';
        go();
    }
    if (data.type === 'confirmed') {
        code = data.code;
        document.getElementById('box').innerHTML = '<span id="answer"></span>';
        document.getElementById('answer').textContent = 'Confirmed, code ' + code;
        document.getElementById('after').hidden = false;
    }
});
document.getElementById('pay').addEventListener('click', () => {
    bank = window.open('/confirm?run=' + run + '&mode=' + mode, '_blank', 'width=480,height=420,left=0,top=0');
    hear({ t: 'opened', got: bank !== null });
    const watch = setInterval(() => {
        if (bank && bank.closed) { clearInterval(watch); hear({ t: 'closed' }); }
    }, 100);
});
document.getElementById('finish').addEventListener('click', () => {
    const body = JSON.stringify({ note: note.value, code, open: bank !== null && !bank.closed });
    fetch('/order?run=' + run, { method: 'POST', body }).then(() => { document.body.dataset.sent = '1'; });
});
document.body.dataset.ready = '1';
</script>`);

// The button fills the window: a press anywhere in it lands on it.
const confirm = (run, mode) => html('Your bank',
    'body{margin:0;font:16px sans-serif}button{display:block;width:100%;height:100vh;font:inherit}',
    `<button type="button" id="confirm">Confirm the payment at your bank</button><p>One payment waits for you.</p><script>
const run = '${run}', mode = '${mode}';
let n = 0;
const say = (entry) => fetch('/log?run=' + run,
    { method: 'POST', body: JSON.stringify({ who: 'bank', n: n++, ...entry }), keepalive: true });
for (const type of ['pointerdown', 'mousedown', 'click', 'keydown']) {
    document.addEventListener(type, (e) => say({ t: type, k: e.key }), true);
}
let done = false;
const agree = async () => {
    if (done) return;
    done = true;
    await fetch('/confirmed?run=' + run, { method: 'POST', keepalive: true });
    window.opener.postMessage({ type: 'confirmed', code: '4471' }, location.origin);
    window.close();
};
addEventListener('load', () => {
    say({ t: 'loaded', opener: window.opener !== null, x: screenX, y: screenY, w: outerWidth, h: outerHeight });
    if (mode === 'atonce') agree();
    if (mode === 'later') setTimeout(agree, 2500);
    if (mode === 'typing') {
        addEventListener('message', (e) => { if (e.origin === location.origin && e.data.type === 'go') agree(); });
        window.opener.postMessage({ type: 'ready' }, location.origin);
    }
    if (mode === 'stays') {
        document.getElementById('confirm').addEventListener('click', agree);
        window.opener.postMessage({ type: 'ready' }, location.origin);
    }
});
</script>`);

http.createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const run = (url.searchParams.get('run') || '').replace(/[^a-z-]/g, '');
    const mode = (url.searchParams.get('mode') || '').replace(/[^a-z]/g, '');
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
        const page = (text) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' }); res.end(text); };
        const done = () => { res.writeHead(204); res.end(); };
        if (req.method === 'GET' && run && (url.pathname === '/shop' || url.pathname === '/confirm')) {
            console.log(`GET ${run} ${url.pathname}`);
            console.log(`UA ${run} ${req.headers['user-agent']}`);
            return page(url.pathname === '/shop' ? shop(run, mode) : confirm(run, mode));
        }
        if (req.method === 'POST' && url.pathname === '/log') { console.log(`EV ${run} ${body}`); return done(); }
        if (req.method === 'POST' && url.pathname === '/confirmed') { console.log(`CONFIRMED ${run}`); return done(); }
        if (req.method === 'POST' && url.pathname === '/order') { console.log(`ORDER ${run} ${body}`); return done(); }
        res.writeHead(404);
        res.end();
    });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# Letters and spaces only: nothing a layout makes with a dead key.
NOTE='leave the parcel with the neighbour'

said() { served try-a.test | grep "^$1\( \|\$\)" || true; }
# events <run>: what both pages told the server, by teller, in its order.
events() { served try-a.test | sed --quiet "s/^EV $1 //p" | jq --slurp --compact-output 'sort_by(.who, .n)'; }

# way <atonce|later|typing|stays> <chromium|firefox>
way() {
    local mode="$1" engine="$2" run="$1-$2" url bank_url actions flow steps mark agents
    local items='' state='' seen='' sent='' extract_id='' failed_before="${_failed}"
    url="http://try-a.test/shop?run=${run}&mode=${mode}"
    bank_url="http://try-a.test/confirm?run=${run}&mode=${mode}"
    echo "==> ${run}"
    actions="$(jq --null-input --compact-output --arg url "${url}" --arg mode "${mode}" --arg text "${NOTE}" '
        [{action: "goto", url: $url}, {action: "wait_for", selector: "body[data-ready]"}, {action: "click", selector: "#pay"}]
        + (if $mode == "atonce" or $mode == "later" then
              [{action: "wait_for", selector: "#answer", timeout_ms: 30000},
               {action: "type", selector: "#note", text: $text, timeout_ms: 60000}]
           elif $mode == "typing" then
              [{action: "wait_for", selector: "body[data-bank-ready]", timeout_ms: 30000},
               {action: "type", selector: "#note", text: $text, timeout_ms: 60000},
               {action: "wait_for", selector: "#answer", timeout_ms: 30000}]
           else
              [{action: "wait_for", selector: "body[data-bank-ready]", timeout_ms: 30000},
               {action: "click", selector: "#check"},
               {action: "type", selector: "#note", text: $text, timeout_ms: 60000}]
           end)
        + [{action: "click", selector: "#finish"}, {action: "wait_for", selector: "body[data-sent]", timeout_ms: 30000},
           {action: "extract", include: ["dom"]}]
        + (if $mode == "stays" then [{action: "click", selector: "#confirm", timeout_ms: 5000}] else [] end)')"
    steps="$(jq 'length' <<< "${actions}")"
    flow="$(jq --null-input --compact-output --arg engine "${engine}" --argjson actions "${actions}" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 150000,
        persona: {engines: [$engine]}, behavior: {typos: false, dwell_ms: 500},
        actions: $actions}')"
    job "${flow}"
    if [ -z "${JOB}" ]; then
        fail "${run}: the flow is accepted" "HTTP ${STATUS} ${BODY}"
        return
    fi
    job_end "${JOB}" 200
    state="$(value .state)"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="${BODY}"
    sleep 2 # what the pages still send; nothing to wait for where nothing should come
    seen="$(events "${run}")"
    sent="$(said "ORDER ${run}" | sed "s/^ORDER ${run} //")"
    note "${run}: state ${state}: $(value '[.items[] | select(.step.action != "final") | "\(.seq) \(.step.action)=\(.step.ok) \(.error // "")"] | join("; ")' "${items}")"

    # What every check below stands on.
    mark=Chrome/
    [ "${engine}" = firefox ] && mark=Firefox/
    agents="$(said "UA ${run}")"
    if [ -n "${agents}" ] && ! grep --quiet --invert-match "${mark}" <<< "${agents}"; then
        pass "${run}: the pages were asked for by ${engine}, and by no other browser"
    else
        fail "${run}: the pages were asked for by ${engine}, and by no other browser" \
            "expected: every request with ${mark}"$'\n'"got: ${agents:-no request}"$'\n'"items: ${items}"
        return
    fi
    if [ "$(jq --argjson n "${steps}" '(.items | length) == $n + 1 and ([.items[0:3][].step.ok] | all(. == true))' <<< "${items}" 2> /dev/null)" != true ]; then
        fail "${run}: the steps are reported and the page came" "expected: ${steps} steps and the last page, the first three ok"$'\n'"got: ${items}"
        return
    fi
    if [ "$(jq 'any(.[]; .who == "shop" and .t == "opened" and .got == true)' <<< "${seen}" 2> /dev/null)" != true ]; then
        fail "${run}: the press opened a window" "expected: the order page's record says it has a window"$'\n'"got: ${seen}"
        return
    fi
    equal "${run}: the bank's page was asked for once" "$(said "GET ${run} /confirm" | grep --count .)" 1
    check "${run}: it ran, and had its opener" '[.[] | select(.who == "bank" and .t == "loaded") | .opener] == [true]' "${seen}"
    note "${run}: the window stood at $(jq --compact-output '[.[] | select(.t == "loaded") | {x, y, w, h}]' <<< "${seen}"), presses on the order page at $(jq --compact-output '[.[] | select(.who == "shop" and .t == "pointerdown") | [.at, .x, .y]]' <<< "${seen}")"

    # The flow.
    if [ "${mode}" = stays ]; then
        check "${run}: every step up to the extract is ok" '[.items[0:9][].step.ok] | length == 9 and all(. == true)' "${items}"
        check "${run}: the click on the window's button fails and says why" \
            '.items[9].step.ok == false and ((.items[9].error // "") | length > 0)' "${items}"
    else
        equal "${run}: the job succeeded" "${state}" succeeded
        check "${run}: every step is ok" '[.items[] | select(.step.action != "final") | .step.ok] | all(. == true)' "${items}"
    fi
    equal "${run}: opened_tabs names the window, once in the flow" \
        "$(value '[.items[].step.opened_tabs[]?] | join(" ")' "${items}")" "${bank_url}"
    note "${run}: named by step $(value '[.items[] | select((.step.opened_tabs // []) | length > 0) | "\(.seq) (\(.step.action))"] | join(", ")' "${items}")"

    # What the pages heard.
    local presses='pay finish'
    [ "${mode}" = stays ] && presses='pay check finish'
    equal "${run}: the order page heard one click on each button the flow named, in order" \
        "$(jq --raw-output '[.[] | select(.who == "shop" and .t == "click" and .trusted and (.at | IN("pay", "check", "finish"))) | .at] | join(" ")' <<< "${seen}")" \
        "${presses}"
    equal "${run}: its field heard the note, every key once and in order" \
        "$(jq --raw-output '[.[] | select(.who == "shop" and .t == "keydown" and .at == "note" and (.k | length) == 1) | .k] | join("")' <<< "${seen}")" \
        "${NOTE}"
    check "${run}: the page said it had the focus at every press and key" \
        '[.[] | select(.who == "shop" and (.t == "pointerdown" or .t == "keydown"))] | length > 0 and all(.focus == true)' "${seen}"
    check "${run}: the bank's window heard no press and no key" \
        '[.[] | select(.who == "bank" and .t != "loaded")] == []' "${seen}"

    # The server's order.
    local code=4471
    [ "${mode}" = stays ] && code=''
    equal "${run}: the server got one order" "$(grep --count . <<< "${sent}")" 1
    equal "${run}: with the note whole and the bank's code" \
        "$(jq --raw-output '"\(.note)|\(.code)"' <<< "${sent}" 2> /dev/null)" "${NOTE}|${code}"

    # The window and its answer.
    if [ "${mode}" = stays ]; then
        equal "${run}: nobody confirmed at the bank" "$(said "CONFIRMED ${run}" | grep --count .)" 0
        equal "${run}: the window was still open as the order was sent" "$(jq '.open' <<< "${sent}" 2> /dev/null)" true
        check "${run}: and it sent the order page no confirmation" 'all(.[]; .type != "confirmed")' "${seen}"
    else
        equal "${run}: the bank was told once" "$(said "CONFIRMED ${run}" | grep --count .)" 1
        check "${run}: the order page got the window's message, once, from its own site" \
            '[.[] | select(.t == "message" and .type == "confirmed") | [.origin, .code]] == [["http://try-a.test", "4471"]]' "${seen}"
        check "${run}: the order page saw the window closed" 'any(.[]; .who == "shop" and .t == "closed")' "${seen}"
        equal "${run}: the flow ended on its own page" "$(value '.items[-1].result.final_url // ""' "${items}")" "${url}"
        check "${run}: ${engine} did it" \
            "[.items[-1].result.attempts[]?.engine] | length >= 1 and all(. == \"${engine}\")" "${items}"
    fi
    if [ "${mode}" = typing ]; then
        if [ "$(jq '([.[] | select(.who == "shop" and .t == "message" and .type == "confirmed") | .n] | first) as $told
                | ([.[] | select(.who == "shop" and .t == "keydown" and .at == "note") | .n] | last) as $last
                | $told != null and $last != null and $told < $last' <<< "${seen}")" = true ]; then
            pass "${run}: the window confirmed in the middle of the typing"
        else
            not_met "${run}: the window confirmed in the middle of the typing"
        fi
    fi

    # What the caller has in the result.
    extract_id="$(value '[.items[] | select(.step.action == "extract") | .request_id // empty] | first // empty' "${items}")"
    if [ -z "${extract_id}" ]; then
        fail "${run}: the extract step has a result" "${items}"
    else
        call GET "/v1/results/${extract_id}"
        local answer='<span id="answer">Confirmed, code 4471</span>'
        [ "${mode}" = stays ] && answer='<div id="box">Not confirmed yet.</div>'
        equal "${run}: the extract holds the order page as it then was" \
            "$(jq --raw-output --arg part "${answer}" '.dom_html // "" | contains($part)' <<< "${BODY}" 2> /dev/null)" true
    fi

    if [ "${_failed}" -gt "${failed_before}" ]; then
        echo "--- ${run}: the items";            head -c 6000 <<< "${items}"; echo
        echo "--- ${run}: what the pages heard"; head -c 7000 <<< "${seen}"; echo
        echo "--- ${run}: the server's record";  served try-a.test | grep -E "^(GET|CONFIRMED|ORDER) ${run}( |\$)" | head -n 30
    fi
}

for engine in chromium firefox; do
    for mode in atonce later typing stays; do
        way "${mode}" "${engine}"
    done
done
finish
