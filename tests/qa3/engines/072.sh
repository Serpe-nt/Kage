#!/usr/bin/env bash
# try: a shop page with a late stylesheet and a picture that never ends: clicks and a key before all is there (F421), both browsers
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# The shop. Its script stands before the stylesheet, so it hears from the
# start; the stylesheet (colours alone, nothing moves) is late by `ms`; the
# picture's headers come and its body never does, so the page never has `load`.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const html = (title, head, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title>
<style>body{font:16px sans-serif;max-width:40em;margin:24px}button,a.go{display:block;width:240px;height:48px;margin:16px 0}
img{display:block;width:240px;height:160px}pre{height:8em;overflow:auto;white-space:pre-wrap;word-break:break-all;font-size:11px}</style>
${head}</head><body><main>${body}</main></body></html>`;

const start = (query) => html('Corner shop', '', `<h1>Corner shop</h1>
<p>Kettles, pots and other things for the kitchen.</p>
<button id="go" type="button">See the kettle</button>
<a id="link" class="go" href="/shop?${query}">The kettle's page</a>
<script>
document.getElementById('go').addEventListener('click', () => setTimeout(() => { location.href = '/shop?${query}'; }, 2500));
</script>`);

const listen = (run) => `<script>
const run = '${run}';
const heard = [];
const render = () => { const pre = document.getElementById('heard'); if (pre) pre.textContent = JSON.stringify(heard); };
const tell = (t, at, trusted) => {
    const link = document.getElementById('sheet');
    const sheet = link && link.sheet ? 1 : 0;
    heard.push({ t, at, trusted, sheet });
    render();
    fetch('/heard?run=' + run + '&t=' + t + '&at=' + encodeURIComponent(at) + '&trusted=' + (trusted ? 1 : 0) + '&sheet=' + sheet,
        { method: 'POST', keepalive: true });
};
tell('ready', 'page', true);
for (const type of ['pointerdown', 'mousedown', 'click'])
    document.addEventListener(type, (e) => tell(type, e.target.id || e.target.nodeName, e.isTrusted), true);
document.addEventListener('keydown', (e) => tell('keydown', e.key, e.isTrusted), true);
document.addEventListener('click', (e) => {
    if (e.target.id !== 'buy') return;
    fetch('/buy?run=' + run, { method: 'POST', keepalive: true });
    document.getElementById('said').textContent = 'One kettle is in your basket.';
});
document.addEventListener('DOMContentLoaded', render);
</script>`;

const shop = (run, ms) => html('The kettle', `${listen(run)}
<link id="sheet" rel="stylesheet" href="/shop.css?run=${run}&ms=${ms}">`, `<h1>Steel kettle</h1>
<p>A kettle in brushed steel that holds a litre and a half.</p>
<button id="buy" type="button">Add to basket</button>
<p id="said">Your basket is empty.</p>
<img alt="The kettle from the side" width="240" height="160" src="/never.jpg?run=${run}">
<pre id="heard"></pre>`);

const began = {}; // when the shop's document was asked for, by run

http.createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const run = url.searchParams.get('run');
    const ms = Number(url.searchParams.get('ms'));
    const log = (what) => console.log(`EV ${run} ${Date.now() - (began[run] ?? Date.now())} ${what}`);
    const send = (type, text) => { res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' }); res.end(text); };
    req.resume();
    if (!run) { res.writeHead(404); return res.end(); }
    if (url.pathname === '/start') return send('text/html; charset=utf-8', start(`run=${run}&ms=${ms}`));
    if (url.pathname === '/shop') {
        began[run] = Date.now();
        log('DOC');
        return send('text/html; charset=utf-8', shop(run, ms));
    }
    if (url.pathname === '/shop.css') {
        log('SHEET_ASKED');
        return setTimeout(() => {
            log('SHEET_SENT');
            send('text/css', 'body{color:#222;background:#fbfaf7}#buy{color:#fff;background:#1d4e89;border:0}');
        }, ms);
    }
    if (url.pathname === '/never.jpg') {
        log('PICTURE_ASKED');
        res.on('close', () => log('PICTURE_CLOSED'));
        res.writeHead(200, { 'content-type': 'image/jpeg', 'cache-control': 'no-store' });
        return res.flushHeaders();
    }
    if (url.pathname === '/heard') {
        const p = (name) => url.searchParams.get(name);
        log(`HEARD ${p('t')} ${p('at')} trusted=${p('trusted')} sheet=${p('sheet')}`);
    } else if (url.pathname === '/buy') {
        log('BUY');
    }
    res.writeHead(204);
    res.end();
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

events() { served try-a.test | grep "^EV ${run} "; }
# seen <extended regexp>: how many of the run's events end so.
seen() { events | grep --count --extended-regexp " $1\$"; }
item() { jq --raw-output ".items[$1]$2" <<< "${items}" 2> /dev/null; }
# own <step>: its time without the persona's own pauses, in ms; empty when not said.
own() { item "$1" '.step | if .duration_ms == null then empty else .duration_ms - (.paced_ms // 0) end'; }
# within <step> <ms> <what>
within() {
    local took
    took="$(own "$1")"
    if [ -n "${took}" ] && [ "${took}" -le "$2" ]; then pass "$3 (${took} ms of its own)"; else fail "$3" "expected: at most $2 ms"$'\n'"got: '${took}' ms; step: $(item "$1" '.step | tostring')"; fi
}

for engine in chromium firefox; do
    for case in click5 press5 click12 linked goto; do
        run="${engine}-${case}"
        echo "==> ${run}"
        failed_before="${_failed}"
        items='' record=''
        ms=5000
        if [ "${case}" = click12 ]; then ms=12000; fi
        from="http://try-a.test/start?run=${run}&ms=${ms}"
        shop="http://try-a.test/shop?run=${run}&ms=${ms}"
        flow="$(jq --null-input --compact-output --arg engine "${engine}" --arg case "${case}" --arg from "${from}" --arg shop "${shop}" '
            def late($act; $after): [
                {action: "goto", url: $from},
                {action: "click", selector: "#go"},
                {action: "wait_for", selector: "#buy"},
                $act,
                {action: "wait_for", ms: $after},
                {action: "extract", include: ["dom"]}];
            {type: "flow", level: 3, max_retries: 0, timeout_ms: 150000,
             persona: {engines: [$engine]}, behavior: {typos: false, dwell_ms: 2000},
             actions: (
                if $case == "click5" then late({action: "click", selector: "#buy"}; 7000)
                elif $case == "press5" then late({action: "press", key: "j"}; 7000)
                elif $case == "click12" then late({action: "click", selector: "#buy"}; 14000)
                elif $case == "linked" then [
                    {action: "goto", url: $from},
                    {action: "click", selector: "#link"},
                    {action: "click", selector: "#buy"},
                    {action: "wait_for", ms: 2000},
                    {action: "extract", include: ["dom"]}]
                else [
                    {action: "goto", url: $shop, timeout_ms: 12000},
                    {action: "wait_for", selector: "#buy"}]
                end)}')"
        job "${flow}"
        if [ -z "${JOB}" ]; then
            fail "${run}: the flow is accepted" "HTTP ${STATUS} ${BODY}"
            continue
        fi
        job_end "${JOB}" 240
        call GET "/v1/jobs/${JOB}/items?limit=50"
        items="${BODY}"

        case "${case}" in
        linked) count=6 target=2 extract=4 ;;
        goto) count=3 target=0 extract='' ;;
        *) count=7 target=3 extract=5 ;;
        esac
        check "${run}: an item for every step and the last page" ".items | length == ${count}"
        check "${run}: ${engine} did it" '.items[-1].result.attempts | length >= 1 and all(.engine == "'"${engine}"'")'

        # The premise: the page came, and its picture was on the way.
        if [ "$(seen DOC)" -ge 1 ] && [ "$(seen PICTURE_ASKED)" -ge 1 ] && [ "$(seen SHEET_ASKED)" -ge 1 ]; then
            pass "${run}: the shop's page, its stylesheet and its picture were asked for"
        else
            fail "${run}: the shop's page, its stylesheet and its picture were asked for" "$(events)"$'\n'"items: ${items}"
            continue
        fi

        if [ "${case}" = goto ]; then
            ok="$(item 0 .step.ok)"
            note "${run}: goto ok=${ok} duration=$(item 0 .step.duration_ms) ms error=$(item 0 .step.error)"
            # What a flow's goto waits for is not said; its budget is.
            within 0 15000 "${run}: the goto ends with its step's time of 12 s"
            if [ "${ok}" = false ]; then
                check "${run}: and says that it ran out of time" '.items[0].step.error | test("time|within"; "i")'
            elif [ "${ok}" != true ]; then
                fail "${run}: the goto ran" "${items}"
            fi
        else
            if [ "${case}" = linked ]; then
                check "${run}: the click on the link is ok" '.items[1].step.ok == true'
                # How long it waits for the next page's load is not said: its budget is.
                within 1 30000 "${run}: the click on the link does not outlast its step's time"
                note "${run}: the link click took $(item 1 .step.duration_ms) ms, $(item 1 .step.paced_ms) ms of them paced"
            else
                check "${run}: the steps before the act are ok" '[.items[0:3][].step.ok] == [true, true, true]'
            fi

            ok="$(item "${target}" .step.ok)"
            note "${run}: the act: ok=${ok} duration=$(item "${target}" .step.duration_ms) ms paced=$(item "${target}" .step.paced_ms) ms error=$(item "${target}" .step.error)"
            # 2 s for a page that draws, 2 s for its first paint, and the hand.
            within "${target}" 10000 "${run}: the act waits no longer than documented"

            if [ "${case}" = press5 ]; then
                what=key
                heard="$(seen 'HEARD keydown j trusted=1 sheet=[01]')"
                meant="${heard}"
            else
                what=click
                heard="$(seen 'HEARD click buy trusted=1 sheet=[01]')"
                meant="$(seen BUY)"
            fi
            note "${run}: the page heard it ${heard} time(s); sheet there then: $(events | grep --extended-regexp 'HEARD (click buy|keydown j) ' | sed 's/.*sheet=//' | tr '\n' ' ')"

            if [ "${ok}" != true ] && [ "${ok}" != false ]; then
                fail "${run}: the ${what} step ran" "${items}"
            elif [ "${ok}" = true ] && [ "${heard}" -eq 0 ]; then
                fail "${run}: a step that says ok was heard by the page" "expected: the page hears the ${what}, or the step says why not"$'\n'"got: ok, and the page heard none"
            else
                pass "${run}: no ok without the page hearing it"
            fi
            if [ "${case}" = click12 ]; then
                # Later than anything documented waits for: heard, or refused.
                if [ "$(events | grep --count ' HEARD click buy .*sheet=1$')" -gt 0 ]; then
                    not_met "${run}: the click came before the stylesheet was there"
                fi
                equal "${run}: the basket got at most one" "$([ "${meant}" -le 1 ] && echo yes || echo "${meant}")" yes
            else
                equal "${run}: the step is ok" "${ok}" true
                equal "${run}: the page heard the ${what} once" "${heard}" 1
                if [ "${what}" = click ]; then equal "${run}: the shop acted on it once" "${meant}" 1; fi
            fi

            extract_id="$(item "${extract}" '.request_id // empty')"
            if [ -z "${extract_id}" ]; then
                fail "${run}: the extract step has a result" "${items}"
            else
                call GET "/v1/results/${extract_id}"
                record="$(value '.dom_html | capture("<pre id=\"heard\">(?<t>[^<]*)</pre>").t')"
                if [ "$(jq 'any(.[]; .t == "ready")' <<< "${record}" 2> /dev/null)" != true ]; then
                    fail "${run}: the page's record is in the extract" "${BODY}"
                else
                    pass "${run}: the page's record is in the extract"
                fi
            fi
        fi

        # The picture still hung when the flow's steps had run: else it was not "before all is there".
        closed="$(events | sed --quiet 's/^EV [^ ]* \([0-9]*\) PICTURE_CLOSED$/\1/p' | head -n 1)"
        pressed="$(events | sed --quiet --regexp-extended 's/^EV [^ ]* ([0-9]+) HEARD (click buy|keydown j) .*/\1/p' | head -n 1)"
        if [ -n "${closed}" ] && [ -n "${pressed}" ] && [ "${closed}" -lt "${pressed}" ]; then
            not_met "${run}: the picture was still on its way when the page heard the act"
        fi

        if [ "${_failed}" -gt "${failed_before}" ]; then
            echo "--- ${run}: the items";         head -c 5000 <<< "${items}"; echo
            echo "--- ${run}: the page's record"; head -c 3000 <<< "${record}"; echo
            echo "--- ${run}: the server's record (ms after the shop's page was asked for)"
            events | head -n 60
        fi
    done
done
finish
