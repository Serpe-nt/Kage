#!/usr/bin/env bash
# try: scroll boxes in a page: click and type on what is scrolled out of one, a click far down a page that scrolls inside one, a visit of an article with one
# limit: 28m
#
# The persona's own hand, both browsers. Four flows and two fetches each.
#   /panel   a list of files in a box 200 px high, and a "Delete project" button further down the page,
#            where the eighth file would be if the box did not cut it off.
#   /form    a modal dialog whose body scrolls; the second field is below what the body shows, its place
#            is on the text under the body.
#   /app     a head and a main box that scrolls; the body itself does not. /long is the same page scrolling itself.
#   /article dense text with a comments box 900 px high in it. /plain is the same without a box.
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, one line per check, each in both browsers:
#   panel-control:   a click on a file that shows in the box: ok, and that file heard it.
#   panel-click:     a click on a file scrolled out of the box: ok, and that file heard it.
#   panel-other:     no click reached anything the flow did not name.
#   form-control:    a type into the field that shows in the dialog: ok, the field and the server have the text.
#   form-type:       a type into the field scrolled out of the dialog's body: ok, the field and the server have the text.
#   form-other:      no other field got any of it.
#   long-near:       on a page that scrolls itself, a click just below the window: ok, heard.
#   long-far:        and 4500 px down: ok, heard.
#   app-near:        in the box of a page whose body does not scroll, a click just below the window: ok, heard.
#   app-far:         and 4500 px down: ok, heard.
#   plain-visit:     a visit of the article without a box does not end with `page` above its end.
#   article-visit:   a visit of the article with a box does not end with `page` above its end (`page`: it goes no further).

BASE=http://try-c.test:8080
TITLE='quarterly-plan'
CONTACT='ops@example.test'

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const WORDS = ('the river held its level through a dry summer and the gauge at the lower lock was read twice ' +
  'a day by whoever had the early shift while the ferry kept to its hours and the mill stayed shut').split(' ');
const text = (from, count) => Array.from({ length: count }, (_, i) => WORDS[(from + i) % WORDS.length]).join(' ');
const paragraphs = (count, from) => Array.from({ length: count }, (_, i) => `<p>${text(from + i * 7, 40)}.</p>`).join('');

const RECORDER = `
const run = new URL(location.href).searchParams.get('run');
const box = document.getElementById('box');
const heard = [];
let n = 0, wheels = 0, timer;
function tell(entry) {
  heard.push(entry);
  document.getElementById('record').textContent = JSON.stringify(heard);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify({ n: ++n, ...entry }));
}
const place = () => ({ y: Math.round(scrollY), box: box ? Math.round(box.scrollTop) : 0 });
addEventListener('click', (e) => tell({ t: 'click', at: e.target.id || e.target.localName, ...place() }), true);
addEventListener('input', (e) => tell({ t: 'input', at: e.target.id, value: e.target.value, ...place() }), true);
addEventListener('wheel', () => { wheels += 1; }, { capture: true, passive: true });
addEventListener('scroll', () => {
  clearTimeout(timer);
  timer = setTimeout(() => tell({ t: 'rest', wheels, ...place() }), 150);
}, true);
tell({ t: 'ready', at: 'window', h: innerHeight });
document.body.dataset.ready = '1';
`;

const page = (title, style, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<style>body{margin:0;font:16px/1.5 sans-serif} button,input{box-sizing:border-box;font:inherit} ${style}</style></head>
<body>${body}<pre id="record" hidden>[]</pre><script>${RECORDER}</script></body></html>`;

const files = Array.from({ length: 12 }, (_, i) => `<button type="button" id="file${i}">report-${i}.txt</button>`).join('');
const PANEL = page('Files', `h1{margin:8px 40px;font-size:20px} h1+p{margin:0 40px}
#box{position:absolute;top:100px;left:40px;width:420px;height:200px;overflow:auto;border:1px solid #888}
#box button{display:block;width:100%;height:50px;margin:0}
#delete{position:absolute;top:420px;left:40px;width:420px;height:100px}`,
  `<h1>Files</h1><p>Choose a file from the list.</p><div id="box">${files}</div>
<button type="button" id="delete">Delete project</button>`);

const form = (run) => page('Project settings', `p{margin:8px 20px}
#dlg{position:fixed;inset:40px 0 auto 0;margin:0 auto;padding:0;border:0;width:480px;max-height:none;overflow:visible;background:#fff}
#head{position:relative;height:60px;overflow:clip} #save{position:absolute;right:12px;top:12px;width:90px;height:34px}
#box{position:relative;height:160px;overflow:auto} #fields{height:600px}
#fields input{position:absolute;left:20px;width:300px;height:34px}
#title{top:20px} #contact{top:260px}
#foot{height:240px;overflow:clip;background:#eee}`,
  `<p>Your project.</p><dialog id="dlg"><form method="post" action="/save?run=${run}">
<div id="head"><p>Project settings</p><button id="save">Save</button></div>
<div id="box"><div id="fields"><input id="title" name="title" placeholder="Title" autocomplete="off">
<input id="contact" name="contact" placeholder="Contact address" autocomplete="off"></div></div>
<div id="foot"><p>${text(3, 90)}.</p></div>
</form></dialog><script>document.getElementById('dlg').showModal();</script>`);

const names = Array.from({ length: 70 }, (_, i) => `<p style="position:absolute;left:40px;top:${i * 100}px">Order ${i + 1}: ${text(i, 8)}</p>`).join('');
const orders = (title, style) => page(title, `header{height:56px;background:#ddd;overflow:clip} header p{margin:14px 40px}
.list{position:relative;height:7000px}
.list button{position:absolute;left:560px;width:220px;height:40px}
#near{top:calc(100vh - 36px)} #far{top:4500px} ${style}`,
  `<header><p>Orders</p></header><main id="box"><div class="list">${names}
<button type="button" id="near">Open order 12</button><button type="button" id="far">Open order 46</button></div></main>`);
const APP = orders('Orders, as an application', `html,body{height:100%;overflow:hidden} main{height:calc(100% - 56px);overflow:auto}`);
const LONG = orders('Orders, as a long page', '');

const article = (title, box) => page(title, `p{max-width:760px;margin:0 auto;padding:0 0 130px}
#intro{height:calc(100vh + 40px);overflow:clip} #box{height:900px;${box};background:#f3f3f3}`,
  `<div id="intro">${paragraphs(14, 0)}</div><div id="box">${paragraphs(40, 5)}</div><div>${paragraphs(20, 11)}</div>`);

const PAGES = {
  '/panel': () => PANEL,
  '/form': form,
  '/app': () => APP,
  '/long': () => LONG,
  '/article': () => article('An article with comments', 'overflow:auto'),
  '/plain': () => article('An article', 'overflow:clip'),
};

http
  .createServer((req, res) => {
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      const { pathname, searchParams } = new URL(req.url, 'http://try.invalid');
      const run = (searchParams.get('run') ?? '').replace(/[^a-z-]/g, '');
      const send = (status, type, out = '') => {
        res.writeHead(status, { 'cache-control': 'no-store', 'content-type': type });
        res.end(out);
      };
      const html = 'text/html; charset=utf-8';
      if (pathname === '/heard') {
        console.log(JSON.stringify({ kind: 'heard', run, ...JSON.parse(body) }));
        return send(204, html);
      }
      console.log(JSON.stringify({
        kind: 'request', method: req.method, path: pathname, run,
        form: req.method === 'POST' ? Object.fromEntries(new URLSearchParams(body)) : null,
      }));
      if (req.method === 'POST' && pathname === '/save') {
        return send(200, html, '<!doctype html><title>Saved</title><h1 id="saved">Saved</h1><p>Your settings are kept.</p>');
      }
      if (Object.hasOwn(PAGES, pathname)) return send(200, html, PAGES[pathname](run));
      return send(pathname === '/favicon.ico' ? 204 : 404, html);
    });
  })
  .listen(8080, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-c.test "${OUT}/site.mjs" || exit 3

# --- what the server got ----------------------------------------------------
all_of() { served try-c.test | grep '^{' | jq -sc --arg run "$1" '[.[] | select(.run == $run)]'; }
heard_of() { jq -c '[.[] | select(.kind == "heard")] | sort_by(.n) | map(del(.kind, .run, .n))' <<< "$(all_of "$1")"; }
posted_of() { jq -c '[.[] | select(.kind == "request" and .method == "POST") | .form]' <<< "$(all_of "$1")"; }
came() { [ "$(jq 'any(.[]; .t == "ready")' <<< "$(heard_of "$1")")" = true ]; }

# --- a flow -----------------------------------------------------------------
# flow <engine> <path> <run> <steps after goto and wait_for, JSON>: leaves ITEMS, BRIEF, HEARD.
flow() {
    local actions
    actions="$(jq -nc --arg url "${BASE}$2?run=$3" --argjson rest "$4" \
        '[{action: "goto", url: $url}, {action: "wait_for", selector: "body[data-ready]"}] + $rest')"
    ITEMS='{"items":[]}' BRIEF='' HEARD='[]'
    job "$(jq -nc --arg engine "$1" --argjson actions "${actions}" \
        '{type: "flow", level: 3, persona: {engines: [$engine]}, timeout_ms: 240000, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "$3: the flow is taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 300
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    printf '%s\n' "${ITEMS}" > "${OUT}/$3-items.json"
    BRIEF="$(jq -c '.items[] | [.seq, .step.action, .step.ok, .step.error, .step.duration_ms]' <<< "${ITEMS}" 2> /dev/null)"
    came "$3" || until_true 10 "$3: the page's first word reaches its server" came "$3"
    HEARD="$(heard_of "$3")"
    printf '%s\n' "${HEARD}" > "${OUT}/$3-heard.json"
    if ! came "$3" || [ "$(step_ok 1)" != true ]; then
        fail "$3: the page came, says it is ready and the flow waited for it" "steps: ${BRIEF}"$'\n'"heard: ${HEARD}"
        return 1
    fi
    pass "$3: the page came, says it is ready and the flow waited for it"
    check "$3: the browser asked for did it" "[.items[].result.attempts[]?.engine] | unique == [\"$1\"]" "${ITEMS}"
}
step_ok() { jq -r ".items[$1].step.ok" <<< "${ITEMS}" 2> /dev/null; }
step_error() { jq -r ".items[$1].step.error // \"none\"" <<< "${ITEMS}" 2> /dev/null; }
clicked() { jq --arg at "$1" '[.[] | select(.t == "click" and .at == $at)] | length' <<< "${HEARD}"; }
context() { printf 'steps: %s\nheard: %s' "${BRIEF}" "${HEARD}"; }
# clicked_by <what> <step index> <id>: the step says ok and that element heard one click.
clicked_by() {
    if [ "$(step_ok "$2")" = true ] && [ "$(clicked "$3")" = 1 ]; then
        pass "$1"
    else
        fail "$1" "step ok: $(step_ok "$2"), error: $(step_error "$2"), clicks on #$3: $(clicked "$3")"$'\n'"$(context)"
    fi
}

# --- a visit ----------------------------------------------------------------
# visit <engine> <path> <run>: one fetch at level 3 to a depth of 0.8. Leaves BODY, HEARD, ENDED, REACHED, BOXED.
visit() {
    fetch "${BASE}$2?run=$3" 3 "\"persona\":{\"engines\":[\"$1\"]},\"behavior\":{\"scroll_depth\":0.8},\"include\":[\"dom\"]"
    if [ "${STATUS}" = 202 ]; then
        local id end
        id="$(value .id)" end=$((SECONDS + 300))
        while call GET "/v1/results/${id}" && [ -z "$(value '.outcome // empty')" ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
    fi
    ENDED="$(value '.behavior.scroll_ended_by // "none"')"
    REACHED="$(value '.behavior.scroll_reached // "none"')"
    came "$3" || until_true 10 "$3: the page's first word reaches its server" came "$3"
    HEARD="$(heard_of "$3")"
    printf '%s\n' "${HEARD}" > "${OUT}/$3-heard.json"
    jq -c 'del(.dom_html)' <<< "${BODY}" > "${OUT}/$3-result.json" 2> /dev/null
    BOXED="$(jq '[.[] | .box // 0] | max // 0' <<< "${HEARD}")"
    note "$3: ended by ${ENDED}, reached ${REACHED}, the box scrolled ${BOXED} px, behavior $(jq -c '.behavior' <<< "${BODY}" 2> /dev/null)"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ] || ! came "$3" || [ "${ENDED}" = none ] || [ "${REACHED}" = none ]; then
        fail "$3: the page came and was scrolled" "HTTP ${STATUS} $(jq -c 'del(.dom_html)' <<< "${BODY}" 2> /dev/null)"$'\n'"heard: ${HEARD}"
        return 1
    fi
    pass "$3: the page came and was scrolled"
    check "$3: the browser asked for did it" "[.attempts[].engine] | unique == [\"$1\"]"
}
# not_ended_early <what>: of the last visit.
not_ended_early() {
    if [ "${ENDED}" = page ] && [ "$(jq -n "${REACHED} < 0.95")" = true ]; then
        fail "$1" "ended by page at ${REACHED} of a page that goes to 1; the box scrolled ${BOXED} px"$'\n'"heard: ${HEARD}"
    elif [ "${ENDED}" = depth ]; then
        pass "$1"
    elif [ "${ENDED}" = patience ]; then
        not_met "$1: the patience ended the visit first, at ${REACHED} (box ${BOXED} px)"
    else
        fail "$1" "ended by ${ENDED} at ${REACHED}"
    fi
}

for engine in chromium firefox; do
    echo "==> ${engine}"

    if flow "${engine}" /panel "${engine}-panel" '[
        {"action": "click", "selector": "#file1"},
        {"action": "click", "selector": "#file7"},
        {"action": "extract", "include": ["dom"]}]'; then
        clicked_by "${engine} panel-control: a click on a file that shows in the box" 2 file1
        if [ "$(step_ok 2)" = true ]; then
            clicked_by "${engine} panel-click: a click on a file scrolled out of the box" 3 file7
            check "${engine} panel-other: no click reached what the flow did not name" \
                '[.[] | select(.t == "click" and .at != "file1" and .at != "file7")] == []' "${HEARD}"
        else
            skip "${engine} panel-click and panel-other: the step before failed"
        fi
    fi

    if flow "${engine}" /form "${engine}-form" "$(jq -nc --arg title "${TITLE}" --arg contact "${CONTACT}" '[
        {action: "type", selector: "#title", text: $title},
        {action: "type", selector: "#contact", text: $contact},
        {action: "click", selector: "#save"},
        {action: "wait_for", selector: "#saved"}]')"; then
        posted="$(posted_of "${engine}-form")"
        # The last value each field was heard to hold.
        title="$(jq -r '[.[] | select(.t == "input" and .at == "title") | .value] | last // ""' <<< "${HEARD}")"
        contact="$(jq -r '[.[] | select(.t == "input" and .at == "contact") | .value] | last // ""' <<< "${HEARD}")"
        equal "${engine} form-control: the field that shows holds its text" "$(step_ok 2) ${title}" "true ${TITLE}"
        if [ "$(step_ok 2)" != true ]; then
            skip "${engine} form-type and form-other: the step before failed"
        elif [ "$(step_ok 3)" = true ] && [ "${contact}" = "${CONTACT}" ] &&
            [ "$(jq -r 'last.contact // ""' <<< "${posted}")" = "${CONTACT}" ]; then
            pass "${engine} form-type: a type into the field scrolled out of the dialog's body"
        else
            fail "${engine} form-type: a type into the field scrolled out of the dialog's body" \
                "step ok: $(step_ok 3), error: $(step_error 3), the field held: '${contact}', the server got: ${posted}"$'\n'"$(context)"
        fi
        if [ "$(step_ok 2)" = true ]; then
            equal "${engine} form-other: the other field holds its own text and nothing else" "${title}" "${TITLE}"
        fi
    fi

    for kind in long app; do
        if flow "${engine}" "/${kind}" "${engine}-${kind}" '[
            {"action": "click", "selector": "#near", "timeout_ms": 90000},
            {"action": "click", "selector": "#far", "timeout_ms": 90000}]'; then
            clicked_by "${engine} ${kind}-near: a click just below the window" 2 near
            if [ "$(step_ok 2)" = true ]; then
                clicked_by "${engine} ${kind}-far: a click 4500 px down" 3 far
                note "${engine}-${kind}: window height and the places it rested at [page, box, wheel events]: $(jq -c \
                    '[(.[] | select(.t == "ready") | .h), (.[] | select(.t == "rest") | [.y, .box, .wheels])]' <<< "${HEARD}")"
            else
                skip "${engine} ${kind}-far: the step before failed"
            fi
        fi
    done

    if visit "${engine}" /plain "${engine}-plain"; then
        not_ended_early "${engine} plain-visit: the article without a box"
    fi
    if visit "${engine}" /article "${engine}-article"; then
        not_ended_early "${engine} article-visit: the article with a box"
    fi
done
finish
