#!/usr/bin/env bash
# try: forms and buttons in frames of the same and of another site: click, type with Tab into the frame, wait_for, extract, selectors that match only inside
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# One server's file, started under two names, so two sites. /shop is the page;
# it holds a small form and a one-button frame of each site. Every frame tells
# its own server and the page above what it heard.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = 'body{font:16px sans-serif;max-width:40em;margin:1em auto}label{display:block;margin:.6em 0}' +
    'input{width:100%;padding:.3em;box-sizing:border-box}iframe{display:block;border:0;margin:.6em 0}' +
    '#heard{height:5em;overflow:auto;white-space:pre-wrap;word-break:break-all;font-size:11px}';
const html = (title, css, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title><style>${css}</style></head><body>${body}</body></html>`;

const shop = () => html('Send a parcel', style, `<main><h1>Send a parcel</h1>
<p>Your name, then the address. The address and the payment come in frames of their own.</p>
<label>Your name <input id="name" autocomplete="off"></label>
<iframe id="same" title="Delivery details" width="480" height="90"></iframe>
<label>Coupon <input id="coupon" autocomplete="off"></label>
<iframe id="other" title="Payment details" width="480" height="90"></iframe>
<iframe id="vote-same" title="Keep the address" width="240" height="60"></iframe>
<iframe id="vote-other" title="Keep the card" width="240" height="60"></iframe>
<pre id="heard"></pre></main><script>
const run = new URLSearchParams(location.search).get('run');
const heard = [];
let n = 0;
const hear = (entry) => { heard.push(entry); document.getElementById('heard').textContent = JSON.stringify(heard); };
const own = (entry) => {
    const said = { who: 'top', n: n++, ...entry };
    hear(said);
    fetch('/log?run=' + run, { method: 'POST', body: JSON.stringify(said), keepalive: true });
};
document.addEventListener('keydown', (e) => own({ t: 'key', at: e.target.id, k: e.key }), true);
document.addEventListener('click', (e) => own({ t: 'click', at: e.target.id, trusted: e.isTrusted }), true);
document.addEventListener('input', (e) => own({ t: 'input', at: e.target.id, v: e.target.value }), true);
addEventListener('message', (e) => {
    hear(e.data);
    if (e.data.t === 'sent') document.body.setAttribute('data-sent-' + e.data.who, '1');
});
addEventListener('load', () => { document.body.dataset.ready = '1'; });
document.getElementById('same').src = '/form?who=same&run=' + run;
document.getElementById('other').src = 'http://try-b.test/form?who=other&run=' + run;
document.getElementById('vote-same').src = '/vote?who=same&run=' + run;
document.getElementById('vote-other').src = 'http://try-b.test/vote?who=other&run=' + run;
</script>`);

const tell = (who) => `
const run = new URLSearchParams(location.search).get('run');
let n = 0;
const say = (entry) => {
    const said = { who: '${who}', n: n++, ...entry };
    parent.postMessage(said, '*');
    fetch('/log?run=' + run, { method: 'POST', body: JSON.stringify(said), keepalive: true });
};
document.addEventListener('keydown', (e) => say({ t: 'key', at: e.target.id, k: e.key }), true);
document.addEventListener('click', (e) => say({ t: 'click', at: e.target.id, trusted: e.isTrusted }), true);
document.addEventListener('input', (e) => say({ t: 'input', at: e.target.id, v: e.target.value }), true);`;

const words = { same: 'Cardamom', other: 'Juniper' };

// The first field fills the frame, so a press anywhere on the frame lands in it.
// A frame that is handed the focus with no field in it goes to its first one,
// as payment frames do.
const form = (who, run) => html('Address', 'body{margin:0;font:16px sans-serif}input{display:block;width:100%;box-sizing:border-box}' +
    `#first-${who}{height:100vh}`, `<form method="post" action="/send?who=${who}&run=${run}">
<input id="first-${who}" name="first" autocomplete="off" placeholder="Street">
<input id="second-${who}" name="second" autocomplete="off" placeholder="Floor">
<button type="submit">Send</button></form><p>Parcels are ${words[who]} coloured.</p><script>${tell(who)}
addEventListener('focus', () => setTimeout(() => {
    const at = document.activeElement;
    if (!at || at === document.body || at === document.documentElement) document.getElementById('first-${who}').focus();
}, 0));
</script>`);

const vote = (who) => html('Keep it', 'body{margin:0}button{display:block;width:100%;height:100vh}',
    `<button id="yes-${who}" type="button">Keep it, ${words[who]}</button><script>${tell('vote-' + who)}</script>`);

const thanks = (who) => html('Thank you', 'body{font:14px sans-serif}',
    `<p>Thank you, that is on its way.</p><script>parent.postMessage({ who: '${who}', t: 'sent' }, '*');</script>`);

http.createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const run = url.searchParams.get('run');
    const who = url.searchParams.get('who') === 'other' ? 'other' : 'same';
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
        const page = (text) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' }); res.end(text); };
        if (req.method === 'GET' && url.pathname === '/shop' && run) {
            console.log(`UA ${run} ${req.headers['user-agent']}`);
            return page(shop());
        }
        if (req.method === 'GET' && url.pathname === '/form' && run) return page(form(who, run));
        if (req.method === 'GET' && url.pathname === '/vote' && run) return page(vote(who));
        if (req.method === 'POST' && url.pathname === '/log') { console.log(`EV ${run} ${body}`); res.writeHead(204); return res.end(); }
        if (req.method === 'POST' && url.pathname === '/send') {
            console.log(`SENT ${run} ${who} ${JSON.stringify(Object.fromEntries(new URLSearchParams(body)))}`);
            return page(thanks(who));
        }
        res.writeHead(404);
        res.end();
    });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
serve try-b.test "${OUT}/site.mjs" || exit 3

# Letters, digits and spaces only, a Tab between the fields, an Enter at the end.
TOP='Ada Lovelace'
FIRST='Harbour Lane 12'
SECOND='third floor'
TEXT="${TOP}"$'\t'"${FIRST}"$'\t'"${SECOND}"$'\n'

said() { { served try-a.test; served try-b.test; } | grep "^$1 " || true; }
# events <run>: what the page and its frames told their servers, by teller, in its order.
events() {
    { served try-a.test; served try-b.test; } | sed --quiet "s/^EV $1 //p" | jq --slurp --compact-output 'sort_by(.who, .n)'
}
# typed_in <events> <who> <field>: the characters that field heard going down.
typed_in() {
    jq --raw-output --arg who "$2" --arg at "$3" '[.[] | select(.who == $who and .at == $at and .t == "key" and (.k | length) == 1) | .k] | join("")' <<< "$1"
}
# came <run> <engine>: the page was asked for, by that browser.
came() {
    local mark=Chrome/ agents
    [ "$2" = firefox ] && mark=Firefox/
    agents="$(said "UA $1")"
    if [ -n "${agents}" ] && ! grep --quiet --invert-match "${mark}" <<< "${agents}"; then
        pass "$1: the page was asked for by $2, and by no other browser"
    else
        fail "$1: the page was asked for by $2, and by no other browser" "expected: every request with ${mark}"$'\n'"got: ${agents:-no request}"
    fi
}
# run_flow <run> <engine> <steps after the first two, as JSON>: leaves ITEMS and STATE.
run_flow() {
    local flow
    ITEMS='' STATE=''
    flow="$(jq --null-input --compact-output --arg url "http://try-a.test/shop?run=$1" --arg engine "$2" --argjson steps "$3" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 180000,
        persona: {engines: [$engine]}, behavior: {typos: false},
        actions: ([{action: "goto", url: $url}, {action: "wait_for", selector: "body[data-ready]"}] + $steps)}')"
    job "${flow}"
    if [ -z "${JOB}" ]; then
        fail "$1: the flow is accepted" "HTTP ${STATUS} ${BODY}"
        return 1
    fi
    job_end "${JOB}" 240
    STATE="$(value .state)"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    sleep 2 # what a frame still sends; nothing to wait for where nothing should come
}

# --- the forms and the buttons, by what a caller can name in the page -------

for engine in chromium firefox; do
    for kind in same other; do
        run="${engine}-${kind}"
        echo "==> ${run}: the button of the ${kind} site's frame, then a text that goes on into its form"
        failed_before="${_failed}"
        top_field=name
        [ "${kind}" = other ] && top_field=coupon
        steps="$(jq --null-input --compact-output --arg kind "${kind}" --arg field "#${top_field}" --arg text "${TEXT}" '[
            {action: "click", selector: ("#vote-" + $kind)},
            {action: "type", selector: $field, text: $text, timeout_ms: 60000},
            {action: "wait_for", selector: ("body[data-sent-" + $kind + "]"), timeout_ms: 20000},
            {action: "extract", include: ["dom", "extract"]}]')"
        run_flow "${run}" "${engine}" "${steps}" || continue
        seen="$(events "${run}")"
        record=''

        equal "${run}: the job succeeded" "${STATE}" succeeded
        check "${run}: every step is ok" '[.items[] | select(.step.action != "final")] | length == 6 and all(.step.ok == true)' "${ITEMS}"
        note "${run}: steps: $(value '[.items[] | "\(.step.action)=\(.step.ok) \(.step.error // "")"] | join("; ")' "${ITEMS}")"
        came "${run}" "${engine}"
        check "${run}: the button in the frame heard one press, a real one" \
            "[.[] | select(.who == \"vote-${kind}\" and .t == \"click\") | [.at, .trusted]] == [[\"yes-${kind}\", true]]" "${seen}"
        equal "${run}: the page's field heard its part of the text, whole" "$(typed_in "${seen}" top "${top_field}")" "${TOP}"
        equal "${run}: the frame's first field heard its part, whole" "$(typed_in "${seen}" "${kind}" "first-${kind}")" "${FIRST}"
        equal "${run}: the frame's second field heard its part, whole" "$(typed_in "${seen}" "${kind}" "second-${kind}")" "${SECOND}"
        sent="$(said "SENT ${run}" | sed "s/^SENT ${run} //")"
        equal "${run}: the frame's form was sent once" "$(grep --count . <<< "${sent}")" 1
        equal "${run}: and the server got both fields whole" \
            "$(sed --quiet "s/^${kind} //p" <<< "${sent}" | jq --raw-output '"\(.first)|\(.second)"' 2> /dev/null)" "${FIRST}|${SECOND}"

        extract_id="$(value '.items[5].request_id // empty' "${ITEMS}")"
        if [ -z "${extract_id}" ]; then
            fail "${run}: the extract step has a result" "${ITEMS}"
        else
            call GET "/v1/results/${extract_id}"
            record="$(value '.dom_html | capture("<pre id=\"heard\">(?<t>[^<]*)</pre>").t')"
            if [ "$(jq 'length > 0' <<< "${record}" 2> /dev/null)" != true ]; then
                fail "${run}: the page's record is in the extract" "${BODY}"
            else
                pass "${run}: the page's record is in the extract"
                check "${run}: it holds what the frame told the page" "any(.[]; .who == \"${kind}\" and .t == \"sent\")" "${record}"
                check "${run}: extract says what the page says" '.extract.text | type == "string" and length > 0'
                check "${run}: the words that stand only in frames are not in dom_html" '.dom_html | type == "string" and (test("Cardamom|Juniper") | not)'
                check "${run}: nor in what extract says" '[.extract.text, .extract.markdown] | map(. // "") | join(" ") | test("Cardamom|Juniper") | not'
            fi
        fi

        if [ "${_failed}" -gt "${failed_before}" ]; then
            echo "--- ${run}: the items";                head -c 5000 <<< "${ITEMS}"; echo
            echo "--- ${run}: the page's record";        head -c 4000 <<< "${record}"; echo
            echo "--- ${run}: what the servers were told"; { said "EV ${run}"; said "SENT ${run}"; } | head -n 150
        fi
    done
done

# --- selectors that match an element only inside a frame --------------------
# The documents say "CSS selector" and nothing of frames. So either is taken:
# the step fails and nothing was pressed anywhere, or it is ok and exactly the
# element named got exactly the input.

# probe <run> <engine> <what: wait|click|type> <same|other>
probe() {
    local run="$1" engine="$2" what="$3" kind="$4" step ok error seen inputs failed_before="${_failed}"
    case "${what}" in
    wait) step="{\"action\":\"wait_for\",\"selector\":\"#yes-${kind}\",\"timeout_ms\":5000}" ;;
    click) step="{\"action\":\"click\",\"selector\":\"#yes-${kind}\",\"timeout_ms\":10000}" ;;
    type) step="{\"action\":\"type\",\"selector\":\"#first-${kind}\",\"text\":\"basil\",\"timeout_ms\":15000}" ;;
    esac
    echo "==> ${run}: ${what} on an element of the ${kind} site's frame"
    run_flow "${run}" "${engine}" "[${step}]" || return 0
    came "${run}" "${engine}"
    if [ "$(jq '.items[0].step.ok == true and .items[1].step.ok == true and (.items[2].step.ok | type) == "boolean"' <<< "${ITEMS}" 2> /dev/null)" != true ]; then
        fail "${run}: the page came and the step ran" "state ${STATE}: ${ITEMS}"
        return 0
    fi
    ok="$(value '.items[2].step.ok' "${ITEMS}")"
    error="$(value '.items[2].step.error // ""' "${ITEMS}")"
    seen="$(events "${run}")"
    inputs="$(jq --compact-output '[.[] | select(.t == "click" or .t == "key" or .t == "input")]' <<< "${seen}")"
    note "${run}: ok=${ok} ${error}"
    if [ "${ok}" = false ]; then
        check "${run}: the step failed, so no page and no frame got a click or a key" 'length == 0' "${inputs}"
        check "${run}: and it says why" '.items[2].step.error | type == "string" and length > 0' "${ITEMS}"
    else
        case "${what}" in
        wait) check "${run}: wait_for is ok and pressed nothing" 'length == 0' "${inputs}" ;;
        click)
            check "${run}: click says ok: the button named got one press and nothing else got input" \
                "map([.who, .t, .at, .trusted]) == [[\"vote-${kind}\", \"click\", \"yes-${kind}\", true]]" "${inputs}"
            ;;
        type)
            check "${run}: type says ok: the field named holds the text and nothing else got input" \
                "length > 0 and all(.who == \"${kind}\" and .at == \"first-${kind}\") and ([.[] | select(.t == \"input\") | .v] | last) == \"basil\"" "${inputs}"
            ;;
        esac
    fi
    if [ "${_failed}" -gt "${failed_before}" ]; then
        echo "--- ${run}: the items";                  head -c 3000 <<< "${ITEMS}"; echo
        echo "--- ${run}: what the servers were told"; said "EV ${run}" | head -n 60
    fi
}

for engine in chromium firefox; do
    for what in wait click type; do
        for kind in same other; do
            probe "${engine}-${what}-${kind}" "${engine}" "${what}" "${kind}"
        done
    done
done
finish
