#!/usr/bin/env bash
# try: a sign-in form with labels over its fields gets exactly what was typed, twice by one persona
# limit: 15m
#
# The form: two required fields, each under its own label while it is empty, focus
# in the first on load, a "Show" button inside the right end of the password field,
# sent with Enter, answered 303 to a welcome page. The first Enter comes before the
# password is there. Then a click at each upper corner of the welcome page, where a
# browser shows its own offers after a sign-in, "Sign out", and a second sign-in as
# an account whose name is the start of the first one's.
set -uo pipefail
source "${QA3}/lib.sh"

BASE=http://try-a.test:8080
USER1='rowan.work'
PASS1='Tide pool ^7 é€@!Z'
USER2='rowan'
PASS2='Slack water 9-y!'

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const STYLE = `
body { font-family: sans-serif; margin: 0; }
main { width: 320px; margin: 80px auto; }
.field { position: relative; width: 300px; margin: 0 0 18px; }
.field input { box-sizing: border-box; width: 100%; height: 46px; padding: 16px 12px 2px; font-size: 16px; }
.field label { position: absolute; left: 0; right: 0; top: 0; bottom: 0; display: flex; align-items: center;
  padding-left: 13px; color: #666; cursor: text; }
.field input:not(:placeholder-shown) + label { bottom: auto; height: 16px; font-size: 11px; }
.password input { padding-right: 70px; }
.password label { right: 64px; }
.password button { position: absolute; right: 4px; top: 8px; width: 56px; height: 30px; }
#go { width: 300px; height: 40px; }
nav button { position: fixed; top: 6px; left: 6px; width: 110px; height: 34px; }
nav a { position: fixed; top: 6px; right: 6px; width: 110px; line-height: 34px; text-align: center; border: 1px solid #888; }
#log { font-size: 10px; max-height: 120px; overflow: hidden; }
`;

const APP = `
const read = () => JSON.parse(sessionStorage.getItem('log') || '[]');
const show = () => { document.getElementById('log').textContent = read().map((e) => JSON.stringify(e)).join('\\n'); };
const say = (...entry) => {
  const log = read();
  log.push(entry);
  sessionStorage.setItem('log', JSON.stringify(log));
  show();
  navigator.sendBeacon('/note', JSON.stringify({ n: log.length, entry }));
};
const trusted = (e) => (e.isTrusted ? 'trusted' : 'untrusted');
const name = (t) => t.id || (t.htmlFor ? 'label of ' + t.htmlFor : t.localName);
say('page', location.pathname);
addEventListener('focusin', (e) => say('focus', name(e.target)), true);
addEventListener('keydown', (e) => say('keydown', name(document.activeElement), e.key, trusted(e)), true);
addEventListener('click', (e) => say('click', name(e.target), trusted(e)), true);
addEventListener('invalid', (e) => say('invalid', e.target.id), true);
const form = document.querySelector('form');
if (form) {
  const user = document.getElementById('user');
  const pass = document.getElementById('pass');
  addEventListener('load', () => say('values', user.value, pass.value));
  form.addEventListener('submit', (e) => say('submit', user.value, pass.value, trusted(e)));
  document.getElementById('show').addEventListener('click', () => {
    pass.type = pass.type === 'password' ? 'text' : 'password';
    say('show', pass.type, pass.value);
    pass.focus();
  });
} else {
  document.getElementById('inbox').addEventListener('click', (e) => say('inbox', trusted(e)));
}
document.body.dataset.ready = '1';
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"><script src="/app.js" defer></script></head>
<body>${body}<pre id="log"></pre></body></html>`;

const LOGIN = page('Sign in', `<main><h1>Sign in</h1><p>Use your workshop account to see the orders.</p>
<form method="post" action="/session">
<div class="field"><input id="user" name="user" type="text" placeholder=" " required autofocus><label for="user">Username</label></div>
<div class="field password"><input id="pass" name="pass" type="password" placeholder=" " required><label for="pass">Password</label>
<button type="button" id="show">Show</button></div>
<button type="submit" id="go">Sign in</button>
</form></main>`);

const welcome = (who) => page('Welcome', `<nav><button type="button" id="inbox">Inbox</button><a id="signout" href="/logout">Sign out</a></nav>
<main><h1 id="welcome">Welcome, ${who.replace(/[&<>]/g, '')}</h1><p>Nothing new since your last visit.</p></main>`);

http
  .createServer((req, res) => {
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      const { pathname } = new URL(req.url, 'http://try.invalid');
      const send = (status, headers, text = '') => {
        res.writeHead(status, { 'cache-control': 'no-store', ...headers });
        res.end(text);
      };
      if (pathname === '/note') {
        console.log(JSON.stringify({ kind: 'note', ...JSON.parse(body) }));
        return send(204, {});
      }
      const sid = /(?:^|; )sid=([^;]+)/.exec(req.headers.cookie ?? '')?.[1] ?? null;
      console.log(JSON.stringify({
        kind: 'request', method: req.method, path: pathname, cookie: sid,
        form: req.method === 'POST' ? [...new URLSearchParams(body)] : null,
      }));
      const html = { 'content-type': 'text/html; charset=utf-8' };
      if (req.method === 'POST' && pathname === '/session') {
        const who = new URLSearchParams(body).get('user') ?? '';
        return send(303, { location: '/welcome', 'set-cookie': `sid=${encodeURIComponent(who)}; Path=/; HttpOnly; SameSite=Lax` });
      }
      if (pathname === '/login') return send(200, html, LOGIN);
      if (pathname === '/welcome') {
        return sid === null ? send(302, { location: '/login' }) : send(200, html, welcome(decodeURIComponent(sid)));
      }
      if (pathname === '/logout') return send(302, { location: '/login', 'set-cookie': 'sid=; Path=/; Max-Age=0' });
      if (pathname === '/style.css') return send(200, { 'content-type': 'text/css' }, STYLE);
      if (pathname === '/app.js') return send(200, { 'content-type': 'text/javascript' }, APP);
      return send(pathname === '/favicon.ico' ? 204 : 404, {});
    });
  })
  .listen(8080, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

actions="$(jq -nc --arg base "${BASE}" --arg u1 "${USER1}" --arg p1 "${PASS1}" --arg u2 "${USER2}" --arg p2 "${PASS2}" '[
    {action: "goto", url: ($base + "/login")},
    {action: "wait_for", selector: "body[data-ready]"},
    {action: "press", key: "k"},
    {action: "press", key: "Backspace"},
    {action: "type", selector: "#user", text: $u1},
    {action: "press", key: "Enter"},
    {action: "type", selector: "#pass", text: $p1},
    {action: "click", selector: "#show"},
    {action: "press", key: "Enter"},
    {action: "wait_for", selector: "#welcome"},
    {action: "click", selector: "#inbox"},
    {action: "click", selector: "#signout"},
    {action: "wait_for", selector: "#user"},
    {action: "type", selector: "#user", text: $u2},
    {action: "type", selector: "#pass", text: $p2},
    {action: "press", key: "Enter"},
    {action: "wait_for", selector: "#welcome"},
    {action: "extract", include: ["dom"]}
]')"
steps="$(jq 'length' <<< "${actions}")"
posts="$(jq -nc --arg u1 "${USER1}" --arg p1 "${PASS1}" --arg u2 "${USER2}" --arg p2 "${PASS2}" \
    '[[["user", $u1], ["pass", $p1]], [["user", $u2], ["pass", $p2]]]')"
submits="$(jq -nc --arg u1 "${USER1}" --arg p1 "${PASS1}" --arg u2 "${USER2}" --arg p2 "${PASS2}" \
    '[[$u1, $p1, "trusted"], [$u2, $p2, "trusted"]]')"
p1="$(jq -nc --arg p "${PASS1}" '$p')"

for engine in chromium firefox; do
    echo "==> ${engine}"
    before="${_failed}"
    from="$(served try-a.test | wc -l)"
    job "$(jq -nc --arg engine "${engine}" --argjson actions "${actions}" \
        '{type: "flow", level: 3, persona: {engines: [$engine]}, timeout_ms: 240000, actions: $actions}')"
    if [ "${STATUS}" != 201 ] || [ -z "${JOB}" ]; then
        fail "${engine}: the flow is taken" "HTTP ${STATUS} ${BODY}"
        continue
    fi
    job_end "${JOB}" 300
    state="$(value .state)"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="${BODY}"
    record="$(served try-a.test | tail -n "+$((from + 1))" | grep '^{' | jq -sc .)"
    heard="$(jq -c '[.[] | select(.kind == "note")] | sort_by(.n) | map(.entry)' <<< "${record}")"
    asked_of="$(jq -c '[.[] | select(.kind == "request")]' <<< "${record}")"
    printf '%s\n' "${items}" > "${OUT}/${engine}-items.json"
    printf '%s\n' "${record}" > "${OUT}/${engine}-server.json"
    brief="$(jq -c '.items[] | [.seq, .step.action, .step.ok, .step.error, .step.duration_ms]' <<< "${items}" 2> /dev/null)"

    # What was asked for first: that the page came and was heard from.
    if [ "$(jq 'length > 0 and .[0] == ["page", "/login"]' <<< "${heard}")" != true ]; then
        fail "${engine}: the sign-in page came and keeps a record" "steps: ${brief}"$'\n'"server: ${record}"
        continue
    fi
    pass "${engine}: the sign-in page came and keeps a record"

    equal "${engine}: the job succeeded" "${state}" succeeded
    check "${engine}: every step ran and succeeded" \
        "(.items | length == $((steps + 1))) and ([.items[] | select(.step.action != \"final\") | .step.ok] | all(. == true))" "${items}"
    check "${engine}: no step opened a tab" \
        '(.items | length > 0) and ([.items[].step.opened_tabs[]?] | length == 0)' "${items}"
    check "${engine}: the flow ended on the welcome page" \
        ".items[-1] | .step.action == \"final\" and .result.outcome == \"ok\" and .result.status == 200 and .result.final_url == \"${BASE}/welcome\"" "${items}"
    check "${engine}: one attempt, by the browser asked for" \
        "[.items[-1].result.attempts[].engine] == [\"${engine}\"]" "${items}"

    equal "${engine}: the server got the two sign-ins, one POST each, with exactly the typed values" \
        "$(jq -c '[.[] | select(.method == "POST") | .form]' <<< "${asked_of}")" "${posts}"
    check "${engine}: each welcome page was asked for once, with the cookie of its 303" \
        '[.[] | select(.path == "/welcome")] | length == 2 and all(.cookie != null)' "${asked_of}"

    check "${engine}: a key with no click before it reached the field that had the focus on load" \
        '(map(.[0] == "keydown") | index(true)) as $i | $i != null and .[$i] == ["keydown", "user", "k", "trusted"] and ([.[:$i][] | select(.[0] == "click")] | length == 0)' "${heard}"
    check "${engine}: both sign-in pages had empty fields after load" \
        '[.[] | select(.[0] == "values")] == [["values", "", ""], ["values", "", ""]]' "${heard}"
    check "${engine}: the Enter without a password was held back by the browser" \
        '(map(.[0] == "invalid") | index(true)) as $i | (map(.[0] == "submit") | index(true)) as $s | $i != null and $s != null and $i < $s and [.[] | select(.[0] == "invalid")] == [["invalid", "pass"]]' "${heard}"
    check "${engine}: the Show button, clicked, held the typed password" \
        "any(.[]; .[0] == \"show\" and .[2] == ${p1})" "${heard}"
    check "${engine}: the Show button was pressed once, by its own step, not by a click into a field" \
        '[.[] | select(.[0] == "show")] | length == 1' "${heard}"
    equal "${engine}: the page heard two submits with the typed values" \
        "$(jq -c '[.[] | select(.[0] == "submit") | .[1:]]' <<< "${heard}")" "${submits}"
    check "${engine}: the button at the upper left of the welcome page heard its click" \
        '[.[] | select(.[0] == "inbox")] == [["inbox", "trusted"]]' "${heard}"
    check "${engine}: the link at the upper right of the welcome page heard its click" \
        '[.[] | select(.[0] == "click" and .[1] == "signout")] == [["click", "signout", "trusted"]]' "${heard}"
    check "${engine}: nothing the page heard was made by a script" \
        '[.[] | select(.[-1] == "untrusted")] | length == 0' "${heard}"

    # The record as `extract` gives it, from the result the step names.
    id="$(jq -r ".items[$((steps - 1))].request_id // empty" <<< "${items}")"
    if [ -z "${id}" ]; then
        fail "${engine}: the extract step names a result" "steps: ${brief}"
    else
        call GET "/v1/results/${id}"
        check "${engine}: the extracted document holds the welcome page and both submits" \
            '.outcome == "ok" and (.dom_html | contains("id=\"welcome\"")) and ([.dom_html | scan("\\[\"submit\"")] | length == 2)'
    fi

    if [ "${_failed}" -gt "${before}" ]; then
        echo "     -- ${engine}: steps [seq, action, ok, error, ms]"
        echo "${brief}"
        echo "     -- ${engine}: what the server got"
        jq -c '.[]' <<< "${asked_of}"
        echo "     -- ${engine}: what the page heard"
        jq -c '.[]' <<< "${heard}"
    fi
done
finish
