#!/usr/bin/env bash
# try: a form a script checks: errors on blur, a button enabled once all is valid, fields emptied by hand and typed again
# limit: 15m
#
# Three fields (name, address, four-digit code). A field's message comes when it
# is left (by Tab or by a click elsewhere) and goes as soon as the field is
# right. The button stays disabled until all three are right. The flow leaves a
# wrong address and a wrong code, clicks the disabled button, empties the address
# with End and Backspace, types it anew, does the same with the code and sends.
# Every `extract` on the way has to show the page as it was then, message
# included, and the server has to get one POST with the last values.
#
# The fields' messages are plain paragraphs. A summary line above the button has
# role="alert", as many forms have it: whether `extract` reads that one too is a
# check of its own (spec §14 names `nav`, `aside`, `footer`, their roles and
# dialogs as furniture, not an alert).
set -uo pipefail
source "${QA3}/lib.sh"

BASE=http://try-a.test:8080
NAME='Tess Example'
WRONG='tess@x'
ADDRESS='tess@example.test'
NO_DOT='The address needs a dot after the at sign.'
REQUIRED='An address is required.'
DIGITS='The club code has four digits.'
SUMMARY='Please correct the marked fields.'

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const STYLE = `
body { font-family: sans-serif; margin: 0; }
main { width: 420px; margin: 20px auto; }
h1 { font-size: 22px; margin: 0 0 8px; }
label { display: block; margin: 0 0 4px; }
input { box-sizing: border-box; width: 100%; height: 36px; padding: 4px 8px; font-size: 16px; }
input[aria-invalid="true"] { border: 2px solid #b00020; }
.msg { color: #b00020; font-size: 14px; line-height: 18px; min-height: 18px; margin: 4px 0 10px; }
button { width: 180px; height: 40px; font-size: 16px; }
button:disabled { opacity: 0.45; }
`;

const APP = `
const rules = {
  name: (v) => (v.trim() ? '' : 'Please give your name.'),
  email: (v) => (!v ? 'An address is required.'
    : /^[^@ ]+@[^@ ]+[.][^@ ]+$/.test(v) ? '' : 'The address needs a dot after the at sign.'),
  code: (v) => (/^[0-9]{4}$/.test(v) ? '' : 'The club code has four digits.'),
};
const record = [];
const form = document.querySelector('form');
const button = document.getElementById('send');
function say(entry) {
  record.push(entry);
  document.getElementById('record').textContent = JSON.stringify(record);
  navigator.sendBeacon('/note', JSON.stringify({ n: record.length, entry }));
}
function show(input, text) {
  const line = document.getElementById(input.id + '-msg');
  if (line.textContent === text) return;
  line.textContent = text;
  input.setAttribute('aria-invalid', text ? 'true' : 'false');
  const any = Object.keys(rules).some((id) => document.getElementById(id + '-msg').textContent !== '');
  document.getElementById('summary').textContent = any ? 'Please correct the marked fields.' : '';
  say('message ' + input.id + ': ' + text);
}
function check() {
  const off = Object.keys(rules).some((id) => rules[id](document.getElementById(id).value) !== '');
  if (button.disabled === off) return;
  button.disabled = off;
  say(off ? 'button off' : 'button on');
}
say('page');
for (const id of Object.keys(rules)) {
  const input = document.getElementById(id);
  input.addEventListener('focus', () => say('focus ' + id));
  input.addEventListener('blur', () => {
    say('blur ' + id + ' [' + input.value + ']');
    show(input, rules[id](input.value));
  });
  input.addEventListener('input', () => {
    if (document.getElementById(id + '-msg').textContent && rules[id](input.value) === '') show(input, '');
    check();
  });
  input.addEventListener('keydown', (e) => {
    if (['Tab', 'End', 'Backspace', 'Delete', 'Enter'].includes(e.key)) say('key ' + id + ' ' + e.key);
  });
}
button.addEventListener('click', () => say('click send'));
form.addEventListener('submit', () => say('submit ' + ['name', 'email', 'code']
  .map((id) => document.getElementById(id).value).join('|')));
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head>
<body>${body}</body></html>`;

const JOIN = page('Join the rowing club', `<main><h1>Join the rowing club</h1>
<p>Each field is checked when you leave it.</p>
<form method="post" action="/join" novalidate>
<label for="name">Your name</label>
<input id="name" name="name" aria-describedby="name-msg" type="text" autocomplete="name">
<p class="msg" id="name-msg" aria-live="polite"></p>
<label for="email">Email address</label>
<input id="email" name="email" aria-describedby="email-msg" type="email" autocomplete="email">
<p class="msg" id="email-msg" aria-live="polite"></p>
<label for="code">Club code (four digits)</label>
<input id="code" name="code" aria-describedby="code-msg" type="text" inputmode="numeric">
<p class="msg" id="code-msg" aria-live="polite"></p>
<p class="msg" id="summary" role="alert"></p>
<button type="submit" id="send" disabled>Send</button>
</form></main><pre id="record" hidden></pre><script src="/app.js"></script>`);

const plain = (text) => String(text ?? '').replace(/[&<>]/g, '');

http
  .createServer((req, res) => {
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      const { pathname } = new URL(req.url, 'http://try.invalid');
      const send = (status, type, text = '') => {
        res.writeHead(status, { 'cache-control': 'no-store', ...(type ? { 'content-type': type } : {}) });
        res.end(text);
      };
      if (pathname === '/note') {
        console.log(JSON.stringify({ kind: 'note', ...JSON.parse(body) }));
        return send(204);
      }
      console.log(JSON.stringify({
        kind: 'request', method: req.method, path: pathname,
        form: req.method === 'POST' ? [...new URLSearchParams(body)] : null,
      }));
      const html = 'text/html; charset=utf-8';
      if (pathname === '/join' && req.method === 'POST') {
        const sent = new URLSearchParams(body);
        return send(200, html, page('Welcome to the club', `<main><h1 id="done">Thank you, ${plain(sent.get('name'))}</h1>
<p>We wrote to ${plain(sent.get('email'))} with what happens next.</p></main>`));
      }
      if (pathname === '/join') return send(200, html, JOIN);
      if (pathname === '/style.css') return send(200, 'text/css', STYLE);
      if (pathname === '/app.js') return send(200, 'text/javascript', APP);
      return send(pathname === '/favicon.ico' ? 204 : 404);
    });
  })
  .listen(8080, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

actions="$(jq -nc --arg base "${BASE}" --arg name "${NAME}" --arg wrong "${WRONG}" --arg address "${ADDRESS}" '
    def shot: {action: "extract", include: ["dom", "extract"]};
    def press($key): {action: "press", key: $key};
    def type($selector; $text): {action: "type", selector: $selector, text: $text};
    def click($selector): {action: "click", selector: $selector};
    def backspaces($n): [range($n) | press("Backspace")];
    [{action: "goto", url: ($base + "/join")},
     type("#name"; $name), type("#email"; $wrong), press("Tab"), shot,
     type("#code"; "12"), click("#name"), click("#send"), shot,
     click("#email"), press("End")]
    + backspaces($wrong | length)
    + [press("Tab"), shot,
       type("#email"; $address), click("#code"), press("End")]
    + backspaces(2)
    + [type("#code"; "4711"), {action: "wait_for", selector: "#send:not([disabled])", timeout_ms: 10000}, shot,
       click("#send"), {action: "wait_for", selector: "#done", timeout_ms: 20000}, shot]')"
steps="$(jq 'length' <<< "${actions}")"
asked_for="$(jq -c '[.[].action] + ["final"]' <<< "${actions}")"
posts="$(jq -nc --arg name "${NAME}" --arg address "${ADDRESS}" '[[["name", $name], ["email", $address], ["code", "4711"]]]')"

# What a capture shows, taken from the result its step names: the three
# messages and the button as the document has them, the page's own record at
# that moment, and the text `extract` read.
SHOWN='{
    outcome,
    text: (.extract.text // null),
    name_message: ([(.dom_html // "") | capture("id=\"name-msg\"[^>]*>(?<m>[^<]*)<").m][0] // "<absent>"),
    email_message: ([(.dom_html // "") | capture("id=\"email-msg\"[^>]*>(?<m>[^<]*)<").m][0] // "<absent>"),
    code_message: ([(.dom_html // "") | capture("id=\"code-msg\"[^>]*>(?<m>[^<]*)<").m][0] // "<absent>"),
    summary: ([(.dom_html // "") | capture("id=\"summary\"[^>]*>(?<m>[^<]*)<").m][0] // "<absent>"),
    button: ([(.dom_html // "") | capture("(?<t><button[^>]*id=\"send\"[^>]*>)").t
        | if test(" disabled") then "disabled" else "enabled" end][0] // "<absent>"),
    record: ([(.dom_html // "") | capture("<pre id=\"record\"[^>]*>(?<r>[^<]*)</pre>").r
        | gsub("&lt;"; "<") | gsub("&gt;"; ">") | gsub("&amp;"; "&") | fromjson][0] // [])
}'

# captured <n> <name>: the n-th extract step (from 0), as SHOWN, in CAP.
# 1: there is nothing to judge.
captured() {
    local step id
    CAP=''
    step="$(jq -c "[.items[] | select(.step.action == \"extract\")][$1]" <<< "${items}" 2> /dev/null)"
    if [ "$(jq '.step.ok == true' <<< "${step}" 2> /dev/null)" != true ]; then
        skip "${engine}: $2: its extract step did not succeed ($(jq -c '.step | {ok, error}' <<< "${step}" 2> /dev/null))"
        return 1
    fi
    id="$(jq -r '.request_id // empty' <<< "${step}")"
    if [ -z "${id}" ]; then
        fail "${engine}: $2: the extract step names a result" "${step}"
        return 1
    fi
    call GET "/v1/results/${id}"
    CAP="$(jq -c "${SHOWN}" <<< "${BODY}" 2> /dev/null)"
    if [ "$(jq '(.record | length) > 0 and .record[0] == "page"' <<< "${CAP}" 2> /dev/null)" != true ]; then
        fail "${engine}: $2: the capture holds the page and its record" "HTTP ${STATUS} ${BODY}"
        return 1
    fi
}

# shows <what> <name msg> <email msg> <code msg> <button>: the document of CAP.
shows() {
    equal "${engine}: $1: the document has the messages and the button as they were then" \
        "$(jq -c '[.name_message, .email_message, .code_message, .button]' <<< "${CAP}")" \
        "$(jq -nc --arg a "$2" --arg b "$3" --arg c "$4" --arg d "$5" '[$a, $b, $c, $d]')"
}
# says <what> <name msg> <email msg> <code msg>: the text of `extract` has the
# messages that are shown ('' none) and none of the others.
says() {
    local expression
    expression="$(jq -nr --arg shown "$2|$3|$4" --arg no_dot "${NO_DOT}" --arg required "${REQUIRED}" --arg digits "${DIGITS}" '
        ($shown | split("|")) as $s
        | ["(.text | type) == \"string\"", "(.text | contains(\"Each field is checked\"))"]
          + [(["Please give your name.", $no_dot, $required, $digits][]) as $m
             | if ($s | index($m)) then "(.text | contains(\($m | @json)))" else "(.text | contains(\($m | @json)) | not)" end]
        | join(" and ")')"
    check "${engine}: $1: the text of extract has the messages the page showed, and no others" "${expression}" "${CAP}"
}
# entries <prefix> <json of the record>: its entries that begin so.
entries() { jq -c --arg p "$1" '[.[] | select(startswith($p))]' <<< "$2"; }

for engine in chromium firefox; do
    echo "==> ${engine}"
    before="${_failed}"
    from="$(served try-a.test | wc -l)"
    job "$(jq -nc --arg engine "${engine}" --argjson actions "${actions}" \
        '{type: "flow", level: 3, persona: {engines: [$engine]}, timeout_ms: 240000, actions: $actions}')"
    if [ -z "${JOB}" ]; then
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
    if [ "$(jq 'length > 0 and .[0] == "page"' <<< "${heard}")" != true ]; then
        fail "${engine}: the form came and keeps a record" "steps: ${brief}"$'\n'"server: ${record}"
        continue
    fi
    pass "${engine}: the form came and keeps a record"

    equal "${engine}: the job succeeded" "${state}" succeeded
    equal "${engine}: an item for each step asked, in order, and the last page" \
        "$(jq -c '[.items[].step.action]' <<< "${items}")" "${asked_for}"
    check "${engine}: every step ran and says ok, with no error" \
        "([.items[] | select(.step.action != \"final\")] | length == ${steps} and all(.step.ok == true and .step.error == null))" "${items}"
    check "${engine}: no step opened a tab" \
        '(.items | length > 0) and ([.items[].step.opened_tabs[]?] | length == 0)' "${items}"
    check "${engine}: the flow ended on the answer to the form" \
        ".items[-1] | .step.action == \"final\" and .result.outcome == \"ok\" and .result.status == 200 and .result.final_url == \"${BASE}/join\"" "${items}"
    check "${engine}: one attempt, by the browser asked for" \
        "[.items[-1].result.attempts[].engine] == [\"${engine}\"]" "${items}"
    # The documents do not say what a click on a disabled button says: told, not judged.
    note "the click on the disabled button said: $(jq -c '.items[7].step | {action, ok, error}' <<< "${items}" 2> /dev/null)"

    if captured 0 "after Tab left a wrong address"; then
        shows "after Tab left a wrong address" '' "${NO_DOT}" '' disabled
        says "after Tab left a wrong address" '' "${NO_DOT}" ''
        equal "${engine}: after Tab left a wrong address: the page had heard the blur with what was typed" \
            "$(entries 'blur email ' "$(jq -c .record <<< "${CAP}")")" "[\"blur email [${WRONG}]\"]"
        equal "${engine}: the summary line with role=alert was on the page" "$(jq -r .summary <<< "${CAP}")" "${SUMMARY}"
        check "${engine}: the summary line with role=alert, shown on the page, is in the text of extract too" \
            "(.summary == \"${SUMMARY}\") and ((.text // \"\") | contains(\"${SUMMARY}\"))" "${CAP}"
    fi
    if captured 1 "after the click on the disabled button"; then
        shows "after the click on the disabled button" '' "${NO_DOT}" "${DIGITS}" disabled
        says "after the click on the disabled button" '' "${NO_DOT}" "${DIGITS}"
        check "${engine}: the disabled button sent nothing and heard no click" \
            '.record | length > 1 and all(. != "click send" and (startswith("submit") | not))' "${CAP}"
    fi
    if captured 2 "after the address was emptied and left"; then
        shows "after the address was emptied and left" '' "${REQUIRED}" "${DIGITS}" disabled
        says "after the address was emptied and left" '' "${REQUIRED}" "${DIGITS}"
        equal "${engine}: after the address was emptied: one Backspace per letter, and the field left empty" \
            "$(jq -c '[([.record[] | select(. == "key email Backspace")] | length), ([.record[] | select(startswith("blur email "))] | last)]' <<< "${CAP}")" \
            "[${#WRONG},\"blur email []\"]"
    fi
    if captured 3 "after all was made right"; then
        shows "after all was made right" '' '' '' enabled
        says "after all was made right" '' '' ''
    fi
    # The answer page has no record: its text is all there is to read.
    answer="$(jq -c '[.items[] | select(.step.action == "extract")][4]' <<< "${items}" 2> /dev/null)"
    id="$(jq -r 'select(.step.ok == true) | .request_id // empty' <<< "${answer}" 2> /dev/null)"
    if [ -z "${id}" ]; then
        fail "${engine}: the last extract step succeeded and names a result" "steps: ${brief}"
    else
        call GET "/v1/results/${id}"
        check "${engine}: the last extract reads the answer with what was sent" \
            "(.extract.text // \"\") | contains(\"Thank you, ${NAME}\") and contains(\"We wrote to ${ADDRESS}\")"
    fi

    equal "${engine}: the server got one POST, with exactly the values typed last" \
        "$(jq -c '[.[] | select(.method == "POST") | .form]' <<< "${asked_of}")" "${posts}"
    equal "${engine}: the page heard one click on the button and one submit" \
        "$(jq -c '[.[] | select(. == "click send" or startswith("submit"))]' <<< "${heard}")" \
        "[\"click send\",\"submit ${NAME}|${ADDRESS}|4711\"]"
    equal "${engine}: the address was left three times, holding what it then held" \
        "$(entries 'blur email ' "${heard}")" "[\"blur email [${WRONG}]\",\"blur email []\",\"blur email [${ADDRESS}]\"]"
    equal "${engine}: the address's messages came and went in turn" \
        "$(entries 'message email: ' "${heard}")" \
        "[\"message email: ${NO_DOT}\",\"message email: ${REQUIRED}\",\"message email: \"]"
    equal "${engine}: the code's message came once and went" \
        "$(entries 'message code: ' "${heard}")" "[\"message code: ${DIGITS}\",\"message code: \"]"
    equal "${engine}: the name never had a message" "$(entries 'message name: ' "${heard}")" '[]'
    equal "${engine}: the button was enabled once and never disabled again" "$(entries 'button ' "${heard}")" '["button on"]'
    equal "${engine}: the keys pressed by their own steps, each once" \
        "$(jq -c '[.[] | select(startswith("key "))]' <<< "${heard}")" \
        "$(jq -nc --argjson n "${#WRONG}" '["key email Tab", "key email End"] + [range($n) | "key email Backspace"]
            + ["key email Tab", "key code End", "key code Backspace", "key code Backspace"]')"

    if [ "${_failed}" -gt "${before}" ]; then
        echo "     --- ${engine}: the steps"
        sed 's/^/     | /' <<< "${brief}"
        echo "     --- ${engine}: the page's record: ${heard:0:4000}"
        echo "     --- ${engine}: what the server was asked: ${asked_of:0:2000}"
    fi
done

finish
