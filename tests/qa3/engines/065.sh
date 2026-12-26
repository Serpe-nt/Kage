#!/usr/bin/env bash
# try: a page asks with alert, confirm, prompt and "leave this page?" (on a click, in the middle of a typed text, at goto, at back, at the flow's end): nothing hangs, no input is lost, nothing is deleted
# limit: 20m
#
# The documents say nothing about a box of the page's own. What is asked for
# here is what a caller would expect: the step whose click opens the box says
# ok and no later step loses its input; nobody said yes, so `confirm` is false,
# `prompt` is null and nothing is deleted; a `goto` and a `back` that the
# caller asked for leave a changed form; the flow ends on a changed form and
# the persona's next page comes. The pages keep a record in `#record` and tell
# the server what they heard; the server keeps what it got.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" << 'JS'
import http from 'node:http';
const log = [];
const script = `
const q = new URLSearchParams(location.search);
const e = q.get('e');
const page = document.body.dataset.page;
const record = document.getElementById('record');
let n = 0;
const heard = (what) => {
  record.textContent += what + ';';
  navigator.sendBeacon('/heard', JSON.stringify({ e, page, n: n++, what }));
};
const at = (id) => document.getElementById(id);
const on = (id, type, listener) => at(id) && at(id).addEventListener(type, listener);
on('delete', 'click', () => {
  heard('click:delete');
  const yes = confirm('Delete the lamp for good?');
  heard('confirm:delete:' + yes);
  if (yes) fetch('/delete?e=' + e, { method: 'POST', keepalive: true });
});
on('rename', 'click', () => {
  heard('click:rename');
  const name = prompt('A new name for the lamp', 'Lamp');
  heard('prompt:rename:' + JSON.stringify(name));
  if (name !== null) fetch('/rename?e=' + e, { method: 'POST', body: name, keepalive: true });
});
on('about', 'click', () => {
  heard('click:about');
  alert('Lamps are sent on Mondays.');
  heard('alert:about:closed');
});
on('remove-form', 'submit', (event) => {
  const yes = confirm('Remove the lamp from your list?');
  heard('confirm:remove:' + yes);
  if (!yes) event.preventDefault();
});
let warned = false;
let changed = false;
const leaving = (event) => {
  heard('beforeunload');
  event.preventDefault();
  event.returnValue = '';
};
for (const id of ['note', 'search']) {
  on(id, 'keydown', (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey) heard('modified-key:' + event.key);
  });
  on(id, 'input', () => {
    const value = at(id).value;
    heard('value:' + value);
    if (q.has('warn') && !warned && value.length >= 4) {
      warned = true;
      heard('alert:typing');
      alert('Notes are kept with the order.');
      heard('alert:typing:closed');
    }
    if (page === 'form' && !changed) {
      changed = true;
      addEventListener('beforeunload', leaving);
    }
  });
}
addEventListener('pagehide', () => navigator.sendBeacon('/heard', JSON.stringify({ e, page, n: n++, what: 'pagehide' })));
document.body.dataset.ready = '1';
`;
const style = 'body { font: 16px/1.5 sans-serif; max-width: 40rem; margin: 24px auto; } input, button { font: inherit; padding: 6px 12px; } input { width: 20em; } pre { white-space: pre-wrap; }';
const whole = (title, page, inner) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head><body data-page="${page}">${inner}
<pre id="record"></pre><script src="/page.js"></script></body></html>`;
const markup = (path, e, warn) => {
  if (path === '/items')
    return whole('Your things', 'items', `<h1>Your things</h1><p>One lamp is on your list. Keep it, rename it or let it go.</p>
<p><button type="button" id="delete">Delete the lamp</button></p>
<p><button type="button" id="rename">Rename the lamp</button></p>
<p><button type="button" id="about">About the delivery</button></p>
<form id="remove-form" method="post" action="/remove?e=${e}"><p><button id="remove">Remove from the list</button></p></form>
<form method="post" action="/note?e=${e}${warn}"><p><label for="note">A note</label> <input id="note" name="note" autocomplete="off"></p></form>`);
  if (path === '/form')
    return whole('A new note', 'form', `<h1 id="form">A new note</h1><p>Write a few words. They are not kept until you send them.</p>
<form method="post" action="/note?e=${e}"><p><label for="note">Your note</label> <input id="note" name="note" autocomplete="off"></p></form>`);
  if (path === '/list')
    return whole('Your notes', 'list', `<h1 id="list">Your notes</h1><p>There is nothing here yet.</p>
<p><a id="new" href="/form?e=${e}">Write a new note</a></p>
<p><label for="search">Search</label> <input id="search" autocomplete="off"></p>`);
  if (path === '/other')
    return whole('Another page', 'other', `<h1 id="other">Another page</h1><p>Here you can search the shop.</p>
<p><label for="search">Search</label> <input id="search" autocomplete="off"></p>`);
  if (path === '/plain')
    return whole('A quiet page', 'plain', '<h1 id="plain">A quiet page</h1><p>The garden is calm today and the gate stands open.</p>');
  return null;
};
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (piece) => chunks.push(piece));
    req.on('end', () => {
      const send = (status, type, body) => {
        res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
        res.end(body);
      };
      const text = Buffer.concat(chunks).toString('utf8');
      const e = (url.searchParams.get('e') || '').replace(/[^a-z-]/g, '');
      if (url.pathname === '/log') return send(200, 'application/json', JSON.stringify(log));
      if (url.pathname === '/page.js') return send(200, 'text/javascript', script);
      if (url.pathname === '/style.css') return send(200, 'text/css', style);
      if (url.pathname === '/favicon.ico') return send(404, 'text/plain', 'none');
      if (url.pathname === '/heard') {
        log.push({ kind: 'heard', ...JSON.parse(text) });
        res.writeHead(204).end();
        return;
      }
      const sent = url.pathname === '/note' ? new URLSearchParams(text).get('note') : text;
      log.push({ kind: 'got', method: req.method, path: url.pathname, e, body: sent });
      const html = 'text/html; charset=utf-8';
      if (req.method === 'POST')
        return send(200, html, '<!doctype html><title>Kept</title><h1 id="thanks">Thank you</h1><p>That was received. You may close this page.</p>');
      const found = markup(url.pathname, e, url.searchParams.has('warn') ? '&warn=1' : '');
      return found === null ? send(404, 'text/plain', 'nothing here') : send(200, html, found);
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
SITE_A=http://try-a.test
NOTE='Two lamps for the hall.'

# --- the site's record --------------------------------------------------------
# record <tag>: everything the server got and was told of one flow.
record() { get "${SITE_A}/log" | jq -c --arg e "$1" '[.[] | select(.e == $e)]'; }
# heard <tag> <page>: what that page told, in its order.
heard() { record "$1" | jq -c --arg p "$2" '[.[] | select(.kind == "heard" and .page == $p)] | sort_by(.n) | [.[].what]'; }
# got <tag> <method> <path>: how often the server got that.
got() { record "$1" | jq --arg m "$2" --arg p "$3" '[.[] | select(.kind == "got" and .method == $m and .path == $p)] | length'; }

# --- a flow -------------------------------------------------------------------
ITEMS='' STEPS='' STATE='' RAN=0
# flow <tag> <engine> <number of steps> <actions> [more members of the job]
# Leaves ITEMS, STEPS, STATE; RAN=1 when its steps are there to judge.
flow() {
    local k="$1" engine="$2" count="$3" actions="$4" more="${5:-}" begun="${SECONDS}"
    if [ -z "${more}" ]; then more="\"persona\":{\"engines\":[\"${engine}\"]}"; fi
    RAN=0 ITEMS='' STEPS='[]' STATE=''
    echo "==> ${k}"
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"timeout_ms\":120000,${more},\"behavior\":{\"dwell_ms\":500},\"actions\":[${actions}]}"
    if [ -z "${JOB}" ]; then fail "${k}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 180
    STATE="$(value .state)"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    STEPS="$(value '[.items[] | select(.step.action != "final") | {seq, action: .step.action, ok: .step.ok, error: (.step.error // .error), ms: .step.duration_ms, paced: .step.paced_ms}] | tostring')"
    note "the job ${STATE} after $((SECONDS - begun)) s"
    note "steps: ${STEPS}"
    if [ "$(jq 'length' <<< "${STEPS}" 2> /dev/null)" != "${count}" ]; then
        fail "${k}: its ${count} steps are reported" "${ITEMS}"
        return
    fi
    check "${k}: ${engine} did it" "[.items[].result.attempts[]?.engine] | unique == [\"${engine}\"]" "${ITEMS}"
    RAN=1
}
# all_ok <tag>: every step said ok and the job succeeded.
all_ok() {
    check "$1: every step is ok" 'all(.[]; .ok == true)' "${STEPS}"
    equal "$1: the job succeeded" "${STATE}" succeeded
}
# dom_record <seq>: leaves DOM, the document an extract step kept, and LINES,
# what its #record holds.
DOM='' LINES=''
dom_record() {
    local id
    DOM='' LINES=''
    id="$(value ".items[] | select(.seq == $1) | .request_id // empty" "${ITEMS}")"
    [ -n "${id}" ] || return 0
    call GET "/v1/results/${id}"
    DOM="$(value '.dom_html // empty')"
    LINES="$(value '.dom_html // "" | capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r')"
}
# holds <what> <text> <piece>
holds() { if [[ "$2" == *"$3"* ]]; then pass "$1"; else fail "$1" "expected to hold: $3"$'\n'"got: $2"; fi; }
# written <tag>: not a check. Whether the answer says anywhere that a box was answered.
written() {
    local of_items
    of_items="$(grep -o -i -E 'dialog|confirm|prompt|alert\b|beforeunload' <<< "${ITEMS}" | sort | uniq -c | tr '\n' ' ')"
    note "$1: words of a box in the job's items: ${of_items:-none}"
    note "$1: capture_notes of the results: $(value '[.items[].result.capture_notes? // empty] | tostring' "${ITEMS}")"
}

for engine in chromium firefox; do
    # 1. Boxes opened by a click: confirm, prompt, alert, and a form that asks.
    k="${engine}-asks"
    flow "${k}" "${engine}" 10 "
        {\"action\":\"goto\",\"url\":\"${SITE_A}/items?e=${k}\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-ready]\"},
        {\"action\":\"click\",\"selector\":\"#delete\"},
        {\"action\":\"click\",\"selector\":\"#rename\"},
        {\"action\":\"click\",\"selector\":\"#about\"},
        {\"action\":\"click\",\"selector\":\"#remove\"},
        {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"${NOTE}\"},
        {\"action\":\"extract\",\"include\":[\"dom\"]},
        {\"action\":\"press\",\"key\":\"Enter\"},
        {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}"
    if [ "${RAN}" = 1 ]; then
        all_ok "${k}"
        written "${k}"
        server="$(record "${k}")"
        page="$(heard "${k}" items)"
        if [ "$(got "${k}" GET /items)" -ge 1 ] && [ "${page}" != '[]' ]; then
            pass "${k}: the page came and told what it heard"
            check "${k}: the page heard the three clicks on its buttons" \
                '[.[] | select(startswith("click:"))] == ["click:delete", "click:rename", "click:about"]' "${page}"
            check "${k}: confirm on delete answered false" '[.[] | select(startswith("confirm:delete:"))] == ["confirm:delete:false"]' "${page}"
            check "${k}: prompt answered null" '[.[] | select(startswith("prompt:"))] == ["prompt:rename:null"]' "${page}"
            check "${k}: the alert returned" 'index("alert:about:closed") != null' "${page}"
            check "${k}: the form that asks was answered false" '[.[] | select(startswith("confirm:remove:"))] == ["confirm:remove:false"]' "${page}"
            equal "${k}: nothing was deleted, renamed or removed" \
                "$(got "${k}" POST /delete) $(got "${k}" POST /rename) $(got "${k}" POST /remove)" "0 0 0"
            check "${k}: the server got the note once, whole" \
                "[.[] | select(.kind == \"got\" and .path == \"/note\") | .body] == [\"${NOTE}\"]" "${server}"
            dom_record 7
            holds "${k}: the extracted record holds the answers" "${LINES}" \
                'click:delete;confirm:delete:false;click:rename;prompt:rename:null;click:about;alert:about:closed;confirm:remove:false;'
        else
            fail "${k}: the page came and told what it heard" "${server}"
        fi
    fi

    # 2. An alert in the middle of a text.
    k="${engine}-typing"
    flow "${k}" "${engine}" 6 "
        {\"action\":\"goto\",\"url\":\"${SITE_A}/items?e=${k}&warn=1\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-ready]\"},
        {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"${NOTE}\"},
        {\"action\":\"extract\",\"include\":[\"dom\"]},
        {\"action\":\"press\",\"key\":\"Enter\"},
        {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}"
    if [ "${RAN}" = 1 ]; then
        all_ok "${k}"
        written "${k}"
        server="$(record "${k}")"
        page="$(heard "${k}" items)"
        if [ "$(jq 'index("alert:typing") != null' <<< "${page}" 2> /dev/null)" != true ]; then
            not_met "${k}: the page raised its alert while the text was typed"
            note "${server}"
        else
            check "${k}: the alert returned" 'index("alert:typing:closed") != null' "${page}"
            if [ "$(jq '.[2].ok' <<< "${STEPS}")" = true ]; then
                dom_record 3
                holds "${k}: the type step said ok, and the field held the whole text" "${LINES}" "value:${NOTE};"
            else
                skip "${k}: the whole text in the field: the type step failed and said so"
            fi
            if [ "$(jq '.[4].ok' <<< "${STEPS}")" = true ]; then
                check "${k}: the server got the note once, whole" \
                    "[.[] | select(.kind == \"got\" and .path == \"/note\") | .body] == [\"${NOTE}\"]" "${server}"
            else
                skip "${k}: the server's note: the flow ended before the Enter"
            fi
        fi
    fi

    # 3. A changed form left by a goto.
    k="${engine}-goto"
    flow "${k}" "${engine}" 7 "
        {\"action\":\"goto\",\"url\":\"${SITE_A}/form?e=${k}\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-ready]\"},
        {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"a draft\"},
        {\"action\":\"goto\",\"url\":\"${SITE_A}/other?e=${k}\",\"timeout_ms\":30000},
        {\"action\":\"wait_for\",\"selector\":\"#other\",\"timeout_ms\":15000},
        {\"action\":\"type\",\"selector\":\"#search\",\"text\":\"brass lamp\"},
        {\"action\":\"extract\",\"include\":[\"dom\"]}"
    if [ "${RAN}" = 1 ]; then
        all_ok "${k}"
        written "${k}"
        server="$(record "${k}")"
        if [ "$(jq 'index("beforeunload") != null' <<< "$(heard "${k}" form)" 2> /dev/null)" != true ]; then
            not_met "${k}: the form asked before it was left"
            note "${server}"
        else
            pass "${k}: the form asked before it was left"
            equal "${k}: the other page was asked for once" "$(got "${k}" GET /other)" 1
            check "${k}: the flow ended on the other page" '.items[-1].result.final_url | contains("/other?")' "${ITEMS}"
            dom_record 6
            holds "${k}: the other page is what was extracted" "${DOM}" 'id="other"'
            holds "${k}: the keys reached the other page" "${LINES}" 'value:brass lamp;'
            equal "${k}: the draft was not sent" "$(got "${k}" POST /note)" 0
        fi
    fi

    # 4. A changed form left by back.
    k="${engine}-back"
    flow "${k}" "${engine}" 8 "
        {\"action\":\"goto\",\"url\":\"${SITE_A}/list?e=${k}\"},
        {\"action\":\"click\",\"selector\":\"#new\"},
        {\"action\":\"wait_for\",\"selector\":\"#form\",\"timeout_ms\":15000},
        {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"a draft\"},
        {\"action\":\"back\",\"timeout_ms\":30000},
        {\"action\":\"wait_for\",\"selector\":\"#list\",\"timeout_ms\":15000},
        {\"action\":\"type\",\"selector\":\"#search\",\"text\":\"brass lamp\"},
        {\"action\":\"extract\",\"include\":[\"dom\"]}"
    if [ "${RAN}" = 1 ]; then
        all_ok "${k}"
        written "${k}"
        server="$(record "${k}")"
        if [ "$(jq 'index("beforeunload") != null' <<< "$(heard "${k}" form)" 2> /dev/null)" != true ]; then
            not_met "${k}: the form asked before it was left"
            note "${server}"
        else
            pass "${k}: the form asked before it was left"
            check "${k}: the flow ended on the list" '.items[-1].result.final_url | contains("/list?")' "${ITEMS}"
            dom_record 7
            holds "${k}: the list is what was extracted" "${DOM}" 'id="list"'
            holds "${k}: the keys reached the list" "${LINES}" 'value:brass lamp;'
            check "${k}: no key was left held down by the way back" \
                '[.[] | select(.kind == "heard" and .page == "list" and (.what | startswith("modified-key:")))] == []' "${server}"
        fi
    fi

    # 5. The flow ends on a changed form; the same persona's next page.
    k="${engine}-end"
    session="try065-${engine}"
    call POST /v1/sessions "{\"id\":\"${session}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${engine}\"]}}"
    if [ "${STATUS}" != 201 ]; then fail "${k}: a session is opened" "HTTP ${STATUS} ${BODY}"; continue; fi
    persona="$(value .persona.id)"
    before="$(restarts "browser-${engine}")"
    flow "${k}" "${engine}" 4 "
        {\"action\":\"goto\",\"url\":\"${SITE_A}/form?e=${k}\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-ready]\"},
        {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"a draft\"},
        {\"action\":\"extract\",\"include\":[\"dom\"]}" "\"session_id\":\"${session}\""
    if [ "${RAN}" = 1 ]; then
        all_ok "${k}"
        written "${k}"
        check "${k}: the flow ended on its form" '.items[-1].result.final_url | contains("/form?")' "${ITEMS}"
        dom_record 3
        holds "${k}: the draft was in the field" "${LINES}" 'value:a draft;'
        CALL_LIMIT=90 fetch "${SITE_A}/plain?e=${k}" 3 "\"session_id\":\"${session}\""
        note "${k}: the next page: HTTP ${STATUS} after ${TOOK} s"
        expect 200 "${k}: the persona's next page is answered"
        check "${k}: it came, by the same persona and browser" \
            ".outcome == \"ok\" and (.dom_html | contains(\"id=\\\"plain\\\"\")) and .persona.id == \"${persona}\" and .attempts[-1].engine == \"${engine}\""
        equal "${k}: the site was asked for it once" "$(got "${k}" GET /plain)" 1
        equal "${k}: the draft was not sent" "$(got "${k}" POST /note)" 0
        note "${k}: what the form's page told: $(heard "${k}" form)"
    fi
    stuck="$(klog "browser-${engine}" | grep -c 'a tab did not close')"
    equal "${engine}: no tab stayed open behind a box" "${stuck}" 0
    equal "${engine}: the sidecar was not started again" "$(restarts "browser-${engine}")" "${before}"
    note "${engine}: lines of the sidecar's log with a box: $(klog "browser-${engine}" | grep -i -E 'dialog|beforeunload' | grep -v -i consent | head -c 800)"
done
finish
