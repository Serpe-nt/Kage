#!/usr/bin/env bash
# try: a booking form filled and sent with `press` alone: Tab, space, arrows, Enter; the focus at each key is what the page says
# limit: 15m
#
# The form: a skip link; name and email; a box to tick and a ticked one to untick;
# a radio group with one chosen and one with none; a select; a textarea; a button
# that adds a field; submit. No step names an element or uses the mouse.
#
# Expected, one line per check. "note" lines judge nothing.
#   all  every flow is taken, its page came, and the browser asked for is the one that did it
#   F1   every step ran and says ok; no tab was opened
#   F2   each Tab, space, arrow and Enter reached the element that had the focus by then
#   F3   the elements took the focus in the form's order, and no other did
#   F4   the server got one POST with exactly what the keys chose and typed
#   F5   no button of the mouse went down; every click the page heard is a key's (detail 0), once each
#   F6   no Tab came with Shift held; nothing the page heard was made by a script
#   F7   the flow ended on the answer page, and `extract` there holds the record of the submit
#   H1   `Shift+Tab` by the hand (a combination is the driver's): a step that says ok went back a field
#   D1   `Shift+Tab` with `human: false`: ok, the focus is one field back, and the next key lands there
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const STYLE = `
body { font: 16px/1.5 sans-serif; margin: 24px; max-width: 560px; }
.skip { position: absolute; left: -999px; }
.skip:focus { left: 24px; top: 4px; }
label { display: block; margin: 8px 0; }
input[type=text], input[type=email], select, textarea { font: inherit; padding: 6px; width: 320px; }
fieldset { margin: 8px 0; }
fieldset label { display: inline-block; margin-right: 16px; }
:focus { outline: 3px solid #06c; }
#log { display: none; }
`;

// The record: kept over the answer page (sessionStorage), sent to the server too.
const APP = `
const RUN = new URLSearchParams(location.search).get('run');
const log = JSON.parse(sessionStorage.getItem('log') || '[]');
const show = () => { document.getElementById('log').textContent = JSON.stringify(log); };
const id = (el) => el ? (el.id || el.tagName.toLowerCase()) : 'none';
function note(what, data) {
  const entry = { run: RUN, n: log.length + 1, what, ...data };
  log.push(entry);
  sessionStorage.setItem('log', JSON.stringify(log));
  show();
  navigator.sendBeacon('/note', JSON.stringify(entry));
}
const on = (type, say) => document.addEventListener(type, (e) => note(say, {
  at: id(e.target), trusted: e.isTrusted,
  ...(type === 'keydown' ? { key: e.key, shift: e.shiftKey } : {}),
  ...(type === 'click' ? { detail: e.detail } : {}),
  ...(type === 'change' ? { value: e.target.type === 'checkbox' ? e.target.checked : e.target.value } : {}),
}), true);
on('keydown', 'down');
on('focusin', 'focus');
on('click', 'click');
on('mousedown', 'mouse');
on('change', 'change');
on('submit', 'submit');
on('invalid', 'invalid');
const add = document.getElementById('add');
if (add) add.addEventListener('click', () => {
  if (document.getElementById('guest')) return;
  add.insertAdjacentHTML('afterend', '<label>Guest <input type="text" id="guest" name="guest" autocomplete="off"></label>');
});
note('page', { at: location.pathname, focus: id(document.activeElement) });
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title><style>${STYLE}</style></head>
<body>${body}<pre id="log"></pre><script>${APP}</script></body></html>`;

const radio = (name, value, label, checked) =>
  `<label><input type="radio" id="${name}-${value}" name="${name}" value="${value}"${checked ? ' checked' : ''}> ${label}</label>`;

const form = (run) => page('Book a table', `
<a class="skip" id="skip" href="#main">Skip to the form</a>
<header><h1>Book a table</h1><p>We answer on the same day.</p></header>
<main id="main"><form method="post" action="/book?run=${encodeURIComponent(run)}">
<label>Your name <input type="text" id="name" name="name" autocomplete="name" required></label>
<label>Email <input type="email" id="email" name="email" autocomplete="email" required></label>
<label><input type="checkbox" id="news" name="news"> Send me the menu of the week</label>
<label><input type="checkbox" id="sms" name="sms" checked> Remind me by text message</label>
<fieldset><legend>Where to sit</legend>
${radio('seat', 'inside', 'Inside', true)}${radio('seat', 'outside', 'Outside', false)}${radio('seat', 'bar', 'At the bar', false)}
</fieldset>
<fieldset><legend>How to reach you</legend>
${radio('contact', 'mail', 'By mail', false)}${radio('contact', 'phone', 'By phone', false)}
</fieldset>
<label>Time <select id="time" name="time" required><option value="">Choose a time</option><option value="1800">18:00</option>
<option value="1900">19:00</option><option value="2000">20:00</option><option value="2100">21:00</option></select></label>
<label>Anything else <textarea id="note" name="note" rows="3"></textarea></label>
<button type="button" id="add">Add a guest</button>
<p><button type="submit" id="send">Send the booking</button></p>
</form></main>`);

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run') ?? 'none';
  const send = (status, headers, body = '') => {
    res.writeHead(status, { 'cache-control': 'no-store', ...headers });
    res.end(body);
  };
  let body = '';
  req.setEncoding('utf8');
  req.on('data', (chunk) => { body += chunk; });
  req.on('end', () => {
    if (url.pathname === '/note') {
      console.log(JSON.stringify({ kind: 'note', ...JSON.parse(body) }));
      return send(204, {});
    }
    console.log(JSON.stringify({
      kind: 'request', run, method: req.method, path: url.pathname, ua: req.headers['user-agent'],
      form: req.method === 'POST' ? [...new URLSearchParams(body)] : null,
    }));
    const html = { 'content-type': 'text/html; charset=utf-8' };
    if (url.pathname === '/form') return send(200, html, form(run));
    if (url.pathname === '/book' && req.method === 'POST') return send(303, { location: `/thanks?run=${encodeURIComponent(run)}` });
    if (url.pathname === '/thanks') return send(200, html, page('Booked', '<h1 id="done">Booked</h1><p>We keep a table for you.</p>'));
    return send(url.pathname === '/favicon.ico' ? 204 : 404, {});
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
# Only the step that asks for the driver (`human: false`) needs this.
add_rules <<'Y' > /dev/null
  try-a.test: { driver_input: true }
Y

BASE=http://try-a.test
ITEMS='' RECORD='' HEARD='' RUN_ID='' BEFORE=0

keys() { jq -nc '$ARGS.positional | map({action: "press", key: .})' --args "$@"; }

# start <engine> <case> <actions after the goto>: one flow, waited for. Leaves ITEMS,
# RECORD (the server's) and HEARD (the page's notes in order). Fails, and says no,
# when there is no flow or its page did not come.
start() {
    local engine="$1" actions family=Chrome ua
    RUN_ID="$1-$2" BEFORE="${_failed}" ITEMS='' RECORD='[]' HEARD='[]' JOB=''
    [ "${engine}" = firefox ] && family=Firefox
    actions="$(jq -nc --arg u "${BASE}/form?run=${RUN_ID}" --argjson more "$3" '[{action: "goto", url: $u}] + $more')" \
        || { _bench "bad actions for ${RUN_ID}"; return 1; }
    echo "==> ${RUN_ID}"
    job "$(jq -nc --arg engine "${engine}" --argjson actions "${actions}" \
        '{type: "flow", level: 3, max_retries: 0, timeout_ms: 240000, persona: {engines: [$engine]},
          behavior: {dwell_ms: 2000, typos: false}, actions: $actions}')"
    if [ -z "${JOB}" ]; then
        # A hand that presses one key may be refused a combination right away: that is an answer too.
        if [ "$2" = hand-back ] && [ "${STATUS}" = 400 ] && [ "$(value .code)" = validation_failed ]; then
            pass "H1 ${engine}: a hand's Shift+Tab is refused when the job is sent"
            note "${BODY}"
        else
            fail "${RUN_ID}: the flow is taken" "HTTP ${STATUS} ${BODY}"
        fi
        return 1
    fi
    job_end "${JOB}" 300
    call GET "/v1/jobs/${JOB}/items?limit=100"
    ITEMS="${BODY}"
    RECORD="$(served try-a.test | grep '^{' | jq -sc --arg run "${RUN_ID}" '[.[] | select(.run == $run)]')"
    HEARD="$(jq -c '[.[] | select(.kind == "note")] | sort_by(.n)' <<< "${RECORD}")"
    printf '%s\n' "${ITEMS}" > "${OUT}/${RUN_ID}-items.json"
    printf '%s\n' "${RECORD}" > "${OUT}/${RUN_ID}-server.json"
    if ! jq -e 'any(.[]; .what == "page" and .at == "/form")' <<< "${HEARD}" > /dev/null || [ "$(ok_of 0)" != true ]; then
        fail "${RUN_ID}: the page came and keeps a record" "items: ${ITEMS}"$'\n'"server: ${RECORD}"
        return 1
    fi
    pass "${RUN_ID}: the page came and keeps a record"
    ua="$(jq -r '[.[] | select(.kind == "request") | .ua] | first // ""' <<< "${RECORD}")"
    if [[ "${ua}" == *"${family}/"* ]] \
        && jq -e --arg e "${engine}" '[.items[].result.attempts[]?.engine] | length > 0 and all(. == $e)' <<< "${ITEMS}" > /dev/null; then
        pass "${RUN_ID}: ${engine} did it"
    else
        fail "${RUN_ID}: ${engine} did it" "User-Agent ${ua}"$'\n'"engines: $(jq -c '[.items[].result.attempts[]?.engine]' <<< "${ITEMS}")"
    fi
}
steps() { jq -r '.items[] | "\(.seq) \(.step.action) ok=\(.step.ok) ms=\(.step.duration_ms) \(.step.error // .error // "")"' <<< "${ITEMS}"; }
ok_of() { jq -r ".items[] | select(.seq == $1) | .step.ok" <<< "${ITEMS}" 2> /dev/null; }
err_of() { jq -r ".items[] | select(.seq == $1) | .step.error // .error // \"\"" <<< "${ITEMS}" 2> /dev/null; }
# The page's record as one short line an event.
told() { jq -r '.[] | [.n, .what, .key, .at, .value, .detail, (if .shift then "shift" else null end)] | map(select(. != null) | tostring) | join(" ")' <<< "${HEARD}"; }
# The elements in the order they took the focus, one after itself left out.
focused() { jq -c '[.[] | select(.what == "focus") | .at] | reduce .[] as $x ([]; if length > 0 and .[-1] == $x then . else . + [$x] end)' <<< "${HEARD}"; }
# after: what was heard and what was said, where a check of this flow did not hold.
after() {
    [ "${_failed}" -gt "${BEFORE}" ] || return 0
    echo "     -- ${RUN_ID}: steps"
    steps | sed 's/^/     /'
    echo "     -- ${RUN_ID}: the page heard (n, what, key, at, value, detail)"
    told | sed 's/^/     /'
    echo "     -- ${RUN_ID}: the server was asked"
    jq -c '.[] | select(.kind == "request") | [.method, .path, .form]' <<< "${RECORD}" | sed 's/^/     /'
    echo "     -- ${RUN_ID}: the raw answer"
    head -c 3000 <<< "${ITEMS}"
    echo
}

# --- going back a field: by the hand, and by the driver -------------------

# Tab, Tab, Tab: the skip link, the name, the email. Then back, and a letter.
to_email="$(keys Tab Tab Tab)"
back_and_x() { jq -nc --argjson first "${to_email}" --argjson back "$1" '$first + [$back, {action: "press", key: "x"}, {action: "wait_for", ms: 1000}]'; }

for engine in chromium firefox; do
    if start "${engine}" hand-back "$(back_and_x '{"action": "press", "key": "Shift+Tab"}')"; then
        equal "${engine} hand: the three Tabs before it say ok" "$(ok_of 1),$(ok_of 2),$(ok_of 3)" true,true,true
        x_at="$(jq -r '[.[] | select(.what == "down" and .key == "x") | .at] | join(",")' <<< "${HEARD}")"
        case "$(ok_of 4)" in
        true)
            equal "H1 ${engine}: a hand's Shift+Tab that says ok went back to the name" "$(focused) x at ${x_at}" \
                '["skip","name","email","name"] x at name'
            ;;
        false)
            equal "H1 ${engine}: a hand's Shift+Tab that fails moved no focus and typed nothing on" "$(focused) x at ${x_at}" \
                '["skip","name","email"] x at '
            equal "H1 ${engine}: and says why" "$([ -n "$(err_of 4)" ] && echo yes)" yes
            ;;
        *) fail "H1 ${engine}: the Shift+Tab step ran" "$(steps)" ;;
        esac
        note "${engine} Shift+Tab by the hand: ok=$(ok_of 4) '$(err_of 4)'"
        after
    fi

    if start "${engine}" driver-back "$(back_and_x '{"action": "press", "key": "Shift+Tab", "human": false}')"; then
        equal "D1 ${engine}: every step says ok" "$(jq -c '[.items[] | select(.step.action != "final") | .step.ok]' <<< "${ITEMS}")" \
            '[true,true,true,true,true,true,true]'
        equal "D1 ${engine}: the focus went back to the name" "$(focused)" '["skip","name","email","name"]'
        equal "D1 ${engine}: the next key landed there" \
            "$(jq -r '[.[] | select(.what == "down" and .key == "x") | .at] | join(",")' <<< "${HEARD}")" name
        after
    fi
done

# --- the whole form -------------------------------------------------------

# Tab to the skip link and follow it; then the fields in their order.
filling="$(keys \
    Tab Enter \
    Tab A d a \
    Tab a @ b \
    Tab ' ' \
    Tab ' ' \
    Tab ArrowDown ArrowDown ArrowUp \
    Tab ' ' ArrowRight \
    Tab ArrowDown ArrowDown ArrowDown ArrowUp \
    Tab h i Enter o k \
    Tab ' ' \
    Tab Z o é \
    Tab Enter)"
actions="$(jq -nc --argjson keys "${filling}" \
    '$keys + [{action: "wait_for", selector: "#done", timeout_ms: 20000}, {action: "extract", include: ["dom"]}]')"
# The goto, the steps above, and the last page.
ITEMS_WANTED="$(jq 'length + 2' <<< "${actions}")"

# Where each key that is no letter had to arrive. Where the focus stands right after
# the skip link was followed the documents do not say: the link or the page.
keys_wanted='[["Tab","body"],["Enter","skip"],["Tab","*"],["Tab","name"],["Tab","email"],[" ","news"],["Tab","news"],
  [" ","sms"],["Tab","sms"],["ArrowDown","seat-inside"],["ArrowDown","seat-outside"],["ArrowUp","seat-bar"],
  ["Tab","seat-outside"],[" ","contact-mail"],["ArrowRight","contact-mail"],["Tab","contact-phone"],
  ["ArrowDown","time"],["ArrowDown","time"],["ArrowDown","time"],["ArrowUp","time"],["Tab","time"],
  ["Enter","note"],["Tab","note"],[" ","add"],["Tab","add"],["Tab","guest"],["Enter","send"]]'
keys_wanted="$(jq -c . <<< "${keys_wanted}")"
focus_wanted='["skip","name","email","news","sms","seat-inside","seat-outside","seat-bar","seat-outside","contact-mail","contact-phone","time","note","add","guest","send"]'
post_wanted='[[["name","Ada"],["email","a@b"],["news","on"],["seat","outside"],["contact","phone"],["time","1900"],["note","hi\r\nok"],["guest","Zoé"]]]'
post_wanted="$(jq -c . <<< "${post_wanted}")"

for engine in chromium firefox; do
    start "${engine}" form "${actions}" || continue

    check "F1 ${engine}: every step ran and says ok" \
        "(.items | length == ${ITEMS_WANTED}) and ([.items[] | select(.step.action != \"final\") | .step.ok] | all(. == true))" "${ITEMS}"
    [ "${HELD}" = true ] || steps | grep -v ' ok=true ' | sed 's/^/     /'
    equal "F1 ${engine}: no step opened a tab" "$(jq -c '[.items[].step.opened_tabs[]?]' <<< "${ITEMS}")" '[]'

    equal "F2 ${engine}: each Tab, space, arrow and Enter reached the element with the focus" \
        "$(jq -c '[.[] | select(.what == "down" and (.key | IN("Tab", "Enter", " ", "ArrowUp", "ArrowDown", "ArrowRight", "ArrowLeft"))) | [.key, .at]]
            | if (.[2][1]? | IN("body", "skip")) then .[2][1] = "*" else . end' <<< "${HEARD}")" "${keys_wanted}"
    equal "F3 ${engine}: the elements took the focus in the form's order" "$(focused)" "${focus_wanted}"
    equal "F4 ${engine}: the server got one POST with exactly what was chosen and typed" \
        "$(jq -c '[.[] | select(.kind == "request" and .method == "POST") | .form]' <<< "${RECORD}")" "${post_wanted}"

    equal "F5 ${engine}: no button of the mouse went down" "$(jq -c '[.[] | select(.what == "mouse") | .at]' <<< "${HEARD}")" '[]'
    equal "F5 ${engine}: every click the page heard is a key's" \
        "$(jq -c '[.[] | select(.what == "click" and .detail != 0) | [.at, .detail]]' <<< "${HEARD}")" '[]'
    equal "F5 ${engine}: the link, the boxes, the first radio of the second group and the buttons were activated once" \
        "$(jq -c '. as $h | ["skip","news","sms","contact-mail","add","send"] | map(. as $a | [$h[] | select(.what == "click" and .at == $a)] | length)' <<< "${HEARD}")" \
        '[1,1,1,1,1,1]'
    check "F6 ${engine}: no Tab came with Shift held" \
        '[.[] | select(.what == "down" and .key == "Tab")] | length > 0 and all(.shift == false)' "${HEARD}"
    check "F6 ${engine}: nothing the page heard was made by a script" \
        '([.[] | select(.what != "page")] | length > 0) and ([.[] | select(.what != "page" and .trusted != true)] | length == 0)' "${HEARD}"

    check "F7 ${engine}: the flow ended on the answer page" \
        ".items[-1] | .step.action == \"final\" and .result.outcome == \"ok\" and .result.final_url == \"${BASE}/thanks?run=${RUN_ID}\"" "${ITEMS}"
    id="$(jq -r ".items[$((ITEMS_WANTED - 2))] | select(.step.action == \"extract\" and .step.ok) | .request_id // empty" <<< "${ITEMS}")"
    if [ -z "${id}" ]; then
        fail "F7 ${engine}: the extract step ran and names a result" "$(steps)"
    else
        call GET "/v1/results/${id}"
        check "F7 ${engine}: the extracted document holds the answer page and the record of the submit" \
            '.outcome == "ok" and (.dom_html | contains("id=\"done\"") and contains("\"what\":\"submit\""))'
    fi
    note "${engine} changes heard: $(jq -c '[.[] | select(.what == "change") | [.at, .value]]' <<< "${HEARD}")"
    after
done

finish
