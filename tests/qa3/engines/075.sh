#!/usr/bin/env bash
# try: the page's main thread stands still for 3 s while text is typed and while a button is pressed: nothing lost or doubled, or a step says so
# limit: 15m
#
# One form, five stalls of 3 s, each once:
#   title  at the keydown of a letter in the middle of the text
#   code   at the keydown of the last letter of the text
#   msg    at the focus the hand's click gives the field (the text follows)
#   save   at the button's pointerdown (the button is held meanwhile)
#   add    at the next button's pointerenter (it is pressed meanwhile)
# The page records what it heard with the browser's own time of each event
# (event.timeStamp, the clock of performance.now); its server records the
# bodies. No step has less than its 30 s.
set -uo pipefail
source "${QA3}/lib.sh"

tmp="$(mktemp --directory)"
cat << 'JS' > "${tmp}/site.mjs"
import http from 'node:http';

const log = (line) => console.log(line);

const page = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Order notes</title><link rel="stylesheet" href="/form.css"></head>
<body><main>
<h1>Order notes</h1>
<p>Give the note a title and a reference, write your message and save the draft.</p>
<p><label>Title <input id="title" autocomplete="off" spellcheck="false"></label></p>
<p><label>Reference <input id="code" autocomplete="off" spellcheck="false"></label></p>
<p><label>Message <textarea id="msg" rows="3" spellcheck="false"></textarea></label></p>
<p><button id="save" type="button">Save draft</button> <button id="add" type="button">Add to order</button></p>
<p id="status"></p>
<ol id="heard" hidden></ol>
</main><script src="/form.js"></script></body></html>`;

const css = `body{font:16px sans-serif;margin:2rem}main{max-width:44rem}label{display:block}
input,textarea{display:block;width:22rem;font-size:1rem;padding:.4rem}button{font-size:1rem;padding:.5rem 1rem}
#add{margin-left:14rem}#status{min-height:3rem;color:#264}`;

const js = `(() => {
  const engine = new URLSearchParams(location.search).get('e');
  const byId = (id) => document.getElementById(id);
  const list = byId('heard');
  const note = (text) => { const li = document.createElement('li'); li.textContent = text; list.append(li); };
  const at = (time) => 't=' + Math.round(time);
  const plain = (value) => value.split(' ').join('_');
  const stalled = new Set();
  const stall = (name) => {
    if (stalled.has(name)) return;
    stalled.add(name);
    const from = performance.now();
    note('stall ' + name + ' begin ' + at(from));
    while (performance.now() - from < 3000);
    note('stall ' + name + ' end ' + at(performance.now()));
  };
  // Recorded on the way down to the element, so before the element's own work.
  for (const type of ['keydown', 'keyup']) {
    document.addEventListener(type, (e) => {
      note(type + ' ' + (e.target.id || '-') + ' ' + plain(e.key) + ' r=' + (e.repeat ? 1 : 0) + ' x=' + (e.isTrusted ? 1 : 0) + ' ' + at(e.timeStamp));
    }, true);
  }
  document.addEventListener('input', (e) => note('value ' + e.target.id + ' ' + plain(e.target.value)), true);
  for (const type of ['pointerdown', 'pointerup', 'click']) {
    document.addEventListener(type, (e) => {
      const hit = e.target.closest('button');
      if (hit) note(type + ' ' + hit.id + ' x=' + (e.isTrusted ? 1 : 0) + ' ' + at(e.timeStamp));
    }, true);
  }
  byId('title').addEventListener('keydown', (e) => { if (e.key === 't') stall('title'); });
  byId('code').addEventListener('keydown', (e) => { if (e.key === 'x') stall('code'); });
  byId('msg').addEventListener('focus', () => stall('msg'));

  const post = async (path, fields, id, words) => {
    const answer = await fetch(path + '/' + engine, { method: 'POST', body: new URLSearchParams(fields) });
    if (!answer.ok) return;
    const done = document.createElement('span');
    done.id = id;
    done.textContent = words;
    byId('status').append(done);
  };
  let saved = false;
  let count = 0;
  byId('save').addEventListener('pointerdown', () => stall('save'));
  byId('save').addEventListener('click', () => {
    saved = true;
    post('/save', { title: byId('title').value, code: byId('code').value, msg: byId('msg').value }, 'saved', 'Draft saved. ');
  });
  byId('add').addEventListener('pointerenter', () => { if (saved) stall('add'); });
  byId('add').addEventListener('click', () => {
    count += 1;
    post('/add', { n: count }, 'added', 'Added to the order. ');
  });
})();`;

const send = (res, type, body) => {
  res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(body), 'cache-control': 'no-store' });
  res.end(body);
};

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    log(`REQ ${req.method} ${req.url}`);
    if (req.method === 'POST') {
      let body = '';
      req.on('data', (chunk) => (body += chunk));
      req.on('end', () => {
        log(`BODY ${url.pathname} ${body.slice(0, 300)}`);
        send(res, 'text/plain', 'thank you');
      });
    } else if (url.pathname === '/form') send(res, 'text/html; charset=utf-8', page);
    else if (url.pathname === '/form.css') send(res, 'text/css', css);
    else if (url.pathname === '/form.js') send(res, 'text/javascript; charset=utf-8', js);
    else res.writeHead(404, { 'content-type': 'text/plain' }).end('nothing here');
  })
  .listen(80, '0.0.0.0', () => log('listening'));
JS

up || exit 3
serve try-a.test "${tmp}/site.mjs" || exit 3

TITLE='quarterly figures'
CODE='north box'
MSG='call me back today'

# --- what the flow, the page and the server say ----------------------------
# step_ok <seq>: that step ran and succeeded.
step_ok() { [ "$(value ".items[] | select(.seq == $1) | .step.ok" "${ITEMS}")" = true ]; }
# events <pattern>: the page's record lines that match.
events() { grep -E "$1" <<< "${RECORD}" || true; }
count_of() { events "$1" | grep -c . || true; }
# downs <field>: the keys that went down in it, in order, but for the two modifiers.
downs() { events "^keydown $1 " | awk '$3 != "Shift" && $3 != "AltGraph" { printf "%s", $3 }'; }
# t_of <pattern>: the time of the first line that matches.
t_of() { events "$1" | head -n 1 | sed --quiet 's/.* t=\([0-9]*\).*/\1/p'; }
# within <time> <stall>: it lies inside that stall.
within() {
    local begin end
    begin="$(t_of "^stall $2 begin ")" end="$(t_of "^stall $2 end ")"
    [ -n "$1" ] && [ -n "${begin}" ] && [ -n "${end}" ] && [ "$1" -gt "${begin}" ] && [ "$1" -lt "${end}" ]
}
# keys_within <field> <stall>: how many keys went down in it while the page stood still.
keys_within() {
    local time n=0
    for time in $(events "^keydown $1 " | sed 's/.* t=\([0-9]*\).*/\1/'); do
        if within "${time}" "$2"; then n=$((n + 1)); fi
    done
    echo "${n}"
}
# field <id> <text> <seq of its type step>
field() {
    local label="${ENGINE}: #$1" want="${2// /_}" got value
    got="$(downs "$1")"
    value="$(events "^value $1 " | tail -n 1 | cut -d ' ' -f 3)"
    equal "${label}: no key repeated" "$(count_of "^keydown $1 .* r=1 ")" 0
    if step_ok "$3"; then
        equal "${label}: the step is ok, and the page heard each key once, in order" "${got}" "${want}"
        equal "${label}: the field ends with the text" "${value}" "${want}"
        equal "${label}: every key that went down came up" "$(count_of "^keyup $1 ")" "$(count_of "^keydown $1 ")"
    elif [ "${want#"${got}"}" != "${want}" ] || [ -z "${got}" ]; then
        pass "${label}: the step said it failed; what was typed is a beginning of the text (${got:-nothing})"
    else
        fail "${label}: the step failed, and the keys are not a beginning of the text" "expected: a beginning of ${want}"$'\n'"got: ${got}"
    fi
}
# button <id> <seq of its click step> <path> <body of its one POST>
button() {
    local label="${ENGINE}: #$1" heard posts
    heard="$(count_of "^pointerdown $1 ") $(count_of "^pointerup $1 ") $(count_of "^click $1 ")"
    posts="$(served try-a.test | grep "^BODY $3/${ENGINE} " | cut -d ' ' -f 3-)"
    if step_ok "$2"; then
        equal "${label}: the step is ok: one press, one release, one click" "${heard}" "1 1 1"
        equal "${label}: the server got one POST, with that body" "${posts}" "$4"
    else
        equal "${label}: the step said it failed; not clicked twice" "$([ "$(count_of "^click $1 ")" -le 1 ] && echo yes)" yes
        equal "${label}: the step said it failed; not posted twice" "$([ "$(grep -c . <<< "${posts}")" -le 1 ] && echo yes)" yes
    fi
}

for ENGINE in chromium firefox; do
    echo "==> ${ENGINE}"
    failed_before="${_failed}"
    ITEMS='' RECORD=''
    job "$(jq --null-input --compact-output --arg e "${ENGINE}" --arg url "http://try-a.test/form?e=${ENGINE}" \
        --arg title "${TITLE}" --arg code "${CODE}" --arg msg "${MSG}" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 150000, include: ["dom", "headers"],
        persona: {engines: [$e]}, behavior: {typos: false},
        actions: [
            {action: "goto", url: $url},
            {action: "type", selector: "#title", text: $title},
            {action: "type", selector: "#code", text: $code},
            {action: "extract", include: ["dom"]},
            {action: "type", selector: "#msg", text: $msg},
            {action: "click", selector: "#save"},
            {action: "click", selector: "#add"},
            {action: "wait_for", selector: "#saved"},
            {action: "wait_for", selector: "#added"},
            {action: "wait_for", ms: 1000},
            {action: "extract", include: ["dom"]}
        ]}')"
    if [ -z "${JOB}" ]; then
        fail "${ENGINE}: the flow is accepted" "HTTP ${STATUS} ${BODY}"
        continue
    fi
    job_end "${JOB}" 240
    call GET "/v1/jobs/${JOB}/items?limit=100"
    ITEMS="${BODY}"
    if ! step_ok 0; then
        fail "${ENGINE}: the flow came to the page" "${ITEMS:0:2500}"
        continue
    fi
    pass "${ENGINE}: the flow came to the page"
    equal "${ENGINE}: every step is ok" \
        "$(value '[.items | sort_by(.seq) | .[] | select(.step != null and .step.action != "final" and .step.ok != true) | "\(.seq) \(.step.action): \(.step.error // .error)"] | join("; ")' "${ITEMS}")" ""
    note "steps (ms): $(value '[.items | sort_by(.seq) | .[] | select(.step != null) | "\(.step.action)=\(.step.duration_ms)"] | join(" ")' "${ITEMS}")"

    final="$(value '.items | sort_by(.seq) | last | .request_id // ""' "${ITEMS}")"
    call GET "/v1/results/${final}"
    check "${ENGINE}: ${ENGINE} did the flow" "([.attempts[].engine] | unique) == [\"${ENGINE}\"]"
    RECORD="$(value '.dom_html // ""' | grep --only-matching '<li>[^<]*</li>' | sed 's/<li>//; s/<\/li>//')"
    if [ -z "${RECORD}" ]; then
        fail "${ENGINE}: the last page holds its record" "HTTP ${STATUS} ${BODY:0:2500}"$'\n'"${ITEMS:0:1500}"
        continue
    fi

    # Did the moments come that the try is after?
    for one in title:1 code:2 msg:4 save:5 add:6; do
        name="${one%:*}" seq="${one#*:}"
        if [ "$(count_of "^stall ${name} end ")" = 1 ]; then
            pass "${ENGINE}: the page stood still at #${name}"
        elif step_ok "${seq}"; then
            not_met "${ENGINE}: the page never stood still at #${name} though its step is ok"
        else
            skip "${ENGINE}: no stall at #${name}: its step did not succeed"
        fi
    done
    if step_ok 1; then
        during="$(keys_within title title)"
        if [ "${during}" -gt 0 ]; then
            pass "${ENGINE}: ${during} keys of the title went down while the page stood still"
        else
            not_met "${ENGINE}: no key of the title went down while the page stood still"
        fi
    fi
    note "keys of the message sent while the page stood still at its focus: $(keys_within msg msg)"
    if within "$(t_of '^pointerup save ')" save; then
        note "the first button was let up while the page stood still"
    else
        note "the first button was let up outside the stall (down $(t_of '^pointerdown save '), up $(t_of '^pointerup save '), stall from $(t_of '^stall save begin '))"
    fi
    if within "$(t_of '^pointerdown add ')" add; then
        note "the second button was pressed while the page stood still"
    else
        note "the second button was pressed outside the stall (down $(t_of '^pointerdown add '), stall $(t_of '^stall add begin ') to $(t_of '^stall add end '))"
    fi

    field title "${TITLE}" 1
    field code "${CODE}" 2
    field msg "${MSG}" 4
    equal "${ENGINE}: every key and press the page heard is trusted" "$(count_of ' x=0 ')" 0
    button save 5 /save "title=${TITLE// /+}&code=${CODE// /+}&msg=${MSG// /+}"
    button add 6 /add "n=1"

    # The capture right after a type step whose last key stalled the page. The
    # documents promise nothing here (a type may say ok 0.25 s after its last
    # key), so it is only noted.
    if step_ok 3; then
        early="$(value '.items[] | select(.seq == 3) | .request_id // ""' "${ITEMS}")"
        call GET "/v1/results/${early}"
        held="$(value '.dom_html // ""' | grep --only-matching '<li>[^<]*</li>' | sed 's/<li>//; s/<\/li>//')"
        note "the extract right after #code: value '$(grep '^value code ' <<< "${held}" | tail -n 1 | cut -d ' ' -f 3)' of '${CODE// /_}', keyups $(grep -c '^keyup code ' <<< "${held}")"
    fi

    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "the items:"
        value '.items | sort_by(.seq) | .[] | "\(.seq) \(.step.action) ok=\(.step.ok) \(.step.duration_ms) ms \(.step.error // .error // "")"' "${ITEMS}" | sed 's/^/     | /'
        note "the page's record of ${ENGINE}:"
        head -n 300 <<< "${RECORD}" | sed 's/^/     | /'
        note "the server's record:"
        served try-a.test | grep -E "/form\?e=${ENGINE}|/${ENGINE}( |$)" | sed 's/^/     | /'
        note "the sidecar's warnings:"
        klog "browser-${ENGINE}" | grep -E '"level":(40|50|"warn"|"error")' | tail -n 15 | cut -c 1-400 | sed 's/^/     | /'
    fi
done

finish
