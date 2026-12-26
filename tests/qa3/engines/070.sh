#!/usr/bin/env bash
# try: a form in three steps: next, next, back twice, next, next, send; values as kept, one POST per press
# limit: 15m
#
# An order on try-a.test, built as a shop builds it: each step posts to an address
# of its own, the answer is a 303 to the next step, and the step pages are filled
# from a draft the server keeps. The flow fills two steps, goes back twice from
# the third, presses Next on both again without filling anything, and sends.
# The pages keep what they heard in #record (kept over the steps in the tab's
# sessionStorage); the server keeps every request for /o/ in order.
# Expected: every step `ok`; after each way back the fields hold what was typed
# and chosen; the server is asked nothing for a way back and gets the send once;
# what a step captured after `back` is that page with its own address and headers.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const say = (line) => console.log(JSON.stringify(line));
const drafts = new Map();
const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

const STYLE = `
body { font: 16px/1.5 sans-serif; margin: 32px; max-width: 560px; }
label { display: inline-block; min-width: 130px; }
input[type=text], select, textarea { font: inherit; padding: 6px 8px; width: 260px; }
input[type=checkbox], input[type=radio] { width: 18px; height: 18px; vertical-align: middle; }
button { font: inherit; padding: 8px 28px; }
#record { display: none; }
`;

const SCRIPT = `
const step = location.pathname.split('/')[3];
const read = () => JSON.parse(sessionStorage.getItem('record') || '[]');
const render = () => { document.getElementById('record').textContent = JSON.stringify(read()); };
const note = (entry) => {
  sessionStorage.setItem('record', JSON.stringify([...read(), entry]));
  render();
};
const values = () => {
  const out = {};
  for (const field of document.querySelectorAll('input, select, textarea')) {
    if (field.type === 'checkbox') out[field.name] = field.checked;
    else if (field.type === 'radio') { if (field.checked) out[field.name] = field.value; }
    else out[field.name] = field.value;
  }
  return out;
};
render();
addEventListener('pageshow', (event) => {
  // A browser that loads the page again restores the fields after the parser:
  // read them a moment later.
  setTimeout(() => {
    note({ t: 'shown', page: step, values: values(), persisted: event.persisted });
    document.body.dataset.shown = '1';
  }, 300);
});
document.addEventListener('click', (event) => {
  if (event.target.localName === 'button') note({ t: 'press', page: step, id: event.target.id });
}, true);
document.addEventListener('submit', () => note({ t: 'submit', page: step, values: values() }), true);
document.addEventListener('change', (event) => {
  const field = event.target;
  if (field.localName === 'select' || field.type === 'checkbox' || field.type === 'radio') {
    note({ t: 'change', page: step, name: field.name, value: field.type === 'checkbox' ? field.checked : field.value });
  }
}, true);
`;

const frame = (title, inner) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/style.css"></head>
<body><h1>${title}</h1>
${inner}
<pre id="record"></pre>
<script src="/page.js"></script></body></html>`;

const PAGES = {
  details: (run, d) => frame('Your details', `<p>The first of three steps. Tell us who the lamp is for.</p>
<form method="post" action="/o/${run}/save-details">
<p><label for="name">Name</label> <input type="text" id="name" name="name" value="${esc(d.name)}"></p>
<p><label for="size">Size</label> <select id="size" name="size">${['small', 'medium', 'large']
    .map((v) => `<option value="${v}"${v === (d.size ?? 'small') ? ' selected' : ''}>${v}</option>`)
    .join('')}</select></p>
<p><input type="checkbox" id="gift" name="gift"${d.gift ? ' checked' : ''}> <label for="gift" id="gift-label">It is a gift</label></p>
<p><button id="next-details">Next</button></p>
</form>`),
  delivery: (run, d) => frame('Delivery', `<p>The second of three steps. Where shall it go?</p>
<form method="post" action="/o/${run}/save-delivery">
<p><label for="street">Street</label> <input type="text" id="street" name="street" value="${esc(d.street)}"></p>
<p><input type="radio" id="standard" name="speed" value="standard"${d.speed === 'express' ? '' : ' checked'}> <label for="standard">Standard</label>
<input type="radio" id="express" name="speed" value="express"${d.speed === 'express' ? ' checked' : ''}> <label for="express">Express</label></p>
<p><label for="note">A note</label> <textarea id="note" name="note" rows="3">${esc(d.note)}</textarea></p>
<p><button id="next-delivery">Next</button></p>
</form>`),
  review: (run, d) => frame('Review', `<p>The last step. Look it over and send it.</p>
<p id="summary">${esc(`${d.name}, ${d.size}, ${d.gift ? 'gift' : 'no gift'}, ${d.street}, ${d.speed}, ${d.note}`)}</p>
<form method="post" action="/o/${run}/send">
<p><label for="greeting">Greeting</label> <input type="text" id="greeting" name="greeting"></p>
<p><button id="send">Send the order</button></p>
</form>`),
  done: (run, d) => frame('Order sent', `<p>Thank you. We write back soon.</p>
<p id="order">${esc(`${d.name}, ${d.size}, ${d.gift ? 'gift' : 'no gift'}, ${d.street}, ${d.speed}, ${d.note}, ${d.greeting}`)}</p>`),
};

const NEXT = { 'save-details': 'delivery', 'save-delivery': 'review', send: 'done' };

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const reply = (status, headers, body = '') => {
    res.writeHead(status, headers);
    res.end(body);
  };
  if (url.pathname === '/style.css') return reply(200, { 'content-type': 'text/css', 'cache-control': 'max-age=300' }, STYLE);
  if (url.pathname === '/page.js') return reply(200, { 'content-type': 'text/javascript', 'cache-control': 'max-age=300' }, SCRIPT);
  const found = /^\/o\/([a-z]+)\/([a-z-]+)$/.exec(url.pathname);
  if (!found) return reply(404, { 'content-type': 'text/plain' }, 'nothing here');
  const [, run, what] = found;
  let body = '';
  req.setEncoding('utf8');
  req.on('data', (piece) => (body += piece));
  req.on('end', () => {
    const sent = [...new URLSearchParams(body)].map(([k, v]) => `${k}=${v}`).join(';');
    say({ run, line: `${req.method} ${what}${sent ? ' ' + sent : ''}` });
    const draft = drafts.get(run) ?? {};
    drafts.set(run, draft);
    if (req.method === 'POST' && NEXT[what]) {
      const form = new URLSearchParams(body);
      for (const [k, v] of form) draft[k] = v;
      if (what === 'save-details') draft.gift = form.has('gift');
      return reply(303, { location: `/o/${run}/${NEXT[what]}` });
    }
    if (req.method === 'GET' && PAGES[what]) {
      return reply(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'private, max-age=0', 'x-step': what },
        PAGES[what](run, draft));
    }
    return reply(404, { 'content-type': 'text/plain' }, 'nothing here');
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

BASE=http://try-a.test

# The steps of one flow; the numbers the checks use are 0-based.
actions() {
    jq -nc --arg at "${BASE}/o/$1/" --arg run "$1" '
      def on($s): {action: "wait_for", url: ("**/o/" + $run + "/" + $s)};
      def see: {action: "extract"};
      def next($id): {action: "click", selector: ("#next-" + $id)};
      [{action: "goto", url: ($at + "details")},                        # 0
       {action: "wait_for", selector: "body[data-shown]"},              # 1
       {action: "type", selector: "#name", text: "Mara Lind"},          # 2
       {action: "select", selector: "#size", value: "large"},           # 3
       {action: "click", selector: "#gift-label"},                      # 4
       see,                                                             # 5
       next("details"), on("delivery"),                                 # 6 7
       {action: "wait_for", selector: "body[data-shown] #street"},    # 8
       {action: "type", selector: "#street", text: "12 Orchard Way"},   # 9
       {action: "click", selector: "#express"},                         # 10
       {action: "type", selector: "#note", text: "Ring twice"},         # 11
       next("delivery"), on("review"),                                  # 12 13
       {action: "wait_for", selector: "body[data-shown] #greeting"},  # 14
       {action: "back"}, on("delivery"), see,                           # 15 16 17
       {action: "back"}, on("details"), see,                            # 18 19 20
       next("details"),                                                 # 21
       {action: "wait_for", selector: "body[data-shown] #street"}, see, # 22 23
       next("delivery"),                                                # 24
       {action: "wait_for", selector: "body[data-shown] #greeting"},    # 25
       {action: "type", selector: "#greeting", text: "With love"},      # 26
       {action: "click", selector: "#send"},                            # 27
       {action: "wait_for", selector: "body[data-shown] #order"}, see]   # 28 29'
}

ITEMS=''
step_ok() { [ "$(jq ".items[$1].step.ok == true" <<< "${ITEMS}" 2> /dev/null)" = true ]; }
steps() {
    jq -r '.items | to_entries[] | "\(.key) \(.value.step.action) ok=\(.value.step.ok) \(.value.step.duration_ms // "-") ms \(.value.step.error // .value.error // "")"' <<< "${ITEMS}" 2> /dev/null
}
# captures <engine>: what each extract step captured, to ${OUT}/<engine>-<step>.json.
captures() {
    local i id
    for i in 5 17 20 23 29; do
        : > "${OUT}/$1-$i.json"
        id="$(jq -r ".items[$i].request_id // empty" <<< "${ITEMS}" 2> /dev/null)"
        if ! step_ok "$i" || [ -z "${id}" ]; then continue; fi
        call GET "/v1/results/${id}"
        if [ "${STATUS}" = 200 ]; then printf '%s' "${BODY}" > "${OUT}/$1-$i.json"; else note "step $i: result ${id}: HTTP ${STATUS} ${BODY}"; fi
    done
}
# record_in <engine> <step>: the page's record in that capture, or nothing.
record_in() { jq -c '.dom_html | capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r | fromjson' "${OUT}/$1-$2.json" 2> /dev/null; }

# came_as <engine> <step> <what> <page>: that capture is that page, as it was served.
came_as() {
    local k="$1" i="$2" file="${OUT}/$1-$2.json"
    if ! step_ok "$i"; then skip "$k: $3: the extract at step $i did not run"; return; fi
    equal "$k: $3: the capture's address, status and x-step header are that page's" \
        "$(jq -c '[.final_url, .status, ([.headers[]? | select((.name | ascii_downcase) == "x-step") | .value] | join(","))]' "${file}" 2> /dev/null)" \
        "[\"${BASE}/o/$k/$4\",200,\"$4\"]"
}

judge() {
    local k="$1" before="${_failed}" record='' log i bad details delivery expected
    echo "==> $k"
    job "$(jq -nc --arg engine "$k" --argjson actions "$(actions "$k")" \
        '{type: "flow", level: 3, max_retries: 0, timeout_ms: 240000, persona: {engines: [$engine]},
          behavior: {dwell_ms: 2000}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "$k: the flow is taken" "expected: a job id"$'\n'"got: HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 330
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    printf '%s\n' "${ITEMS}" > "${OUT}/$k-items.json"
    steps | sed 's/^/     /'
    if [ "$(jq '.items | length' <<< "${ITEMS}" 2> /dev/null)" != 31 ] || [ "$(jq -r '.items[30].step.action' <<< "${ITEMS}" 2> /dev/null)" != final ]; then
        fail "$k: the 30 steps and the page the flow ended on are reported" "expected: 31 items, the last \`final\`"$'\n'"got: HTTP ${STATUS} ${ITEMS}"
        return
    fi
    equal "$k: one attempt, of the browser asked for, and it ended ok" \
        "$(jq -c '.items[30].result | [[.attempts[]?.engine], .outcome]' <<< "${ITEMS}")" "[[\"$k\"],\"ok\"]"
    captures "$k"
    log="$(served try-a.test | grep '^{' | jq -r --arg run "$k" 'select(.run == $run) | .line')"
    printf '%s\n' "${log}" > "${OUT}/$k-server.txt"

    # The page came and ran: everything below stands on it.
    if [ "$(record_in "$k" 5 | jq 'any(.[]; .t == "shown" and .page == "details")' 2> /dev/null)" != true ]; then
        fail "$k: the first step's page came and its record is in the first capture" "$(steps)"$'\n'"server: ${log}"$'\n'"items: ${ITEMS:0:2000}"
        return
    fi
    pass "$k: the first step's page came and its record is in the first capture"

    bad="$(jq -r '[.items[0:30] | to_entries[] | select(.value.step.ok != true) | "\(.key) \(.value.step.action): \(.value.step.error // .value.error)"] | join("\n")' <<< "${ITEMS}")"
    equal "$k: every one of the 30 steps is ok" "${bad}" ''
    equal "$k: no step tells of a tab" "$(jq -c '[.items[].step.opened_tabs[]?]' <<< "${ITEMS}")" '[]'

    # The server's list is the one a person makes: nothing for a way back.
    details='save-details name=Mara Lind;size=large;gift=on'
    delivery='save-delivery street=12 Orchard Way;speed=express;note=Ring twice'
    expected="GET details"$'\n'"POST ${details}"$'\n'"GET delivery"$'\n'"POST ${delivery}"$'\n'"GET review"
    expected+=$'\n'"POST ${details}"$'\n'"GET delivery"$'\n'"POST ${delivery}"$'\n'"GET review"
    expected+=$'\n'"POST send greeting=With love"$'\n'"GET done"
    equal "$k: the server was asked what a person's browser asks, in order, each post with the values, the send once" \
        "${log}" "${expected}"

    # What the page heard, from the last capture that there is.
    for i in 5 17 20 23 29; do
        if [ -n "$(record_in "$k" "$i")" ]; then record="$(record_in "$k" "$i")"; fi
    done

    if step_ok 29; then
        equal "$k: one press and one submit for each Next and for Send" \
            "$(jq -r '[.[] | select(.t == "press" or .t == "submit") | "\(.t) \(.page) \(.id // "")" | rtrimstr(" ")] | join(" | ")' <<< "${record}")" \
            "press details next-details | submit details | press delivery next-delivery | submit delivery | press details next-details | submit details | press delivery next-delivery | submit delivery | press review send | submit review"
        equal "$k: one change for the list, the box and the radio, none by a way back" \
            "$(jq -c '[.[] | select(.t == "change") | [.name, .value]]' <<< "${record}")" \
            '[["size","large"],["gift",true],["speed","express"]]'
        equal "$k: the pages shown, in order" \
            "$(jq -r '[.[] | select(.t == "shown") | .page] | join(" ")' <<< "${record}")" \
            "details delivery review delivery details delivery review done"
    else
        skip "$k: what the pages heard up to the send: step 29 did not capture it (record below)"
        note "$k: record: ${record}"
    fi

    # The values the browser kept, read by the page a moment after it was shown.
    if step_ok 17; then
        equal "$k: back once: the second step holds what was typed and chosen" \
            "$(record_in "$k" 17 | jq -cS '[.[] | select(.t == "shown" and .page == "delivery")] | if length == 2 then .[1].values else "not shown a second time" end')" \
            '{"note":"Ring twice","speed":"express","street":"12 Orchard Way"}'
    else
        skip "$k: back once: the values: the extract at step 17 did not run"
    fi
    if step_ok 20; then
        equal "$k: back twice: the first step holds what was typed and chosen" \
            "$(record_in "$k" 20 | jq -cS '[.[] | select(.t == "shown" and .page == "details")] | if length == 2 then .[1].values else "not shown a second time" end')" \
            '{"gift":true,"name":"Mara Lind","size":"large"}'
    else
        skip "$k: back twice: the values: the extract at step 20 did not run"
    fi
    note "$k: pages the browser had kept whole (pageshow.persisted): $(jq -c '[.[] | select(.t == "shown" and .persisted) | .page]' <<< "${record}" 2> /dev/null)"

    came_as "$k" 17 "after the first back" delivery
    came_as "$k" 20 "after the second back" details
    came_as "$k" 23 "forward again by the button" delivery
    came_as "$k" 29 "after the send" done
    if step_ok 29; then
        equal "$k: the order's page says all of it" \
            "$(jq -r '.dom_html | capture("<p id=\"order\">(?<s>[^<]*)</p>").s' "${OUT}/$k-29.json" 2> /dev/null)" \
            "Mara Lind, large, gift, 12 Orchard Way, express, Ring twice, With love"
    else
        skip "$k: the order's page: it was not captured"
    fi
    equal "$k: the flow ends on the order's page" \
        "$(jq -c '.items[30].result | [.final_url, .status]' <<< "${ITEMS}")" "[\"${BASE}/o/$k/done\",200]"

    if [ "${_failed}" -gt "${before}" ]; then
        note "$k: the answer: ${ITEMS:0:6000}"
        note "$k: the pages' record: ${record}"
        note "$k: the server's record:"
        sed 's/^/     | /' <<< "${log}"
    fi
}

judge chromium
judge firefox
finish
