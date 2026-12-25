#!/usr/bin/env bash
# try: a long contact form, filled by hand and sent by a button below the fold: the body that arrives is the text, character by character
# limit: 15m
#
# Text, e-mail, number, telephone and postcode fields, a textarea with line breaks
# (empty lines, one CR LF, one at its end) and letters no one keyboard has, two
# radio groups and a checkbox clicked by their labels. Each engine fills it twice,
# with `behavior.typos` off and then on: the same persona may come to a form it
# has filled before, and a corrected slip must leave no trace in what is sent.
set -uo pipefail
source "${QA3}/lib.sh"

BASE=http://try-a.test

cat > "${OUT}/values.json" <<'JSON'
{
  "name": "Zoë Ångström-Müller O'Neil",
  "email": "zoe.angstrom+orders_2024@mail-box.example",
  "quantity": "12500",
  "phone": "+49 (0)30 1234-567 *8#",
  "postcode": "04109",
  "message": "Dear team,\n\nThe oak shelf (80 × 30 cm) arrived scratched – order #A-4471.\r\nI paid 129,90 € + 5% \"express\" fee; photo @ page 2.\n  Spaces  twice & at the end: {a}[b]<c> \\ / | ~ ^ ` ° § µ =?!  \nÉtagère, garçon, señor, Жук, λ 🙂🙂\n\nKind regards,\nZoë\n"
}
JSON

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const STYLE = `
body { font-family: sans-serif; margin: 0; line-height: 1.5; }
header { padding: 12px 40px; border-bottom: 1px solid #ddd; }
main { width: 560px; margin: 0 auto; padding: 16px 0 60px; }
.field { margin: 0 0 14px; }
.field label { display: block; font-weight: bold; }
.field input, textarea { box-sizing: border-box; width: 100%; padding: 8px; font-size: 16px; }
textarea { height: 170px; }
fieldset { margin: 0 0 14px; }
.pills input { position: absolute; opacity: 0; width: 1px; height: 1px; }
.pills label { display: inline-block; padding: 6px 14px; margin-right: 8px; border: 1px solid #888; border-radius: 16px; cursor: pointer; }
.pills input:checked + label { background: #246; color: #fff; }
.terms { min-height: 1700px; color: #555; }
#send { padding: 10px 24px; font-size: 16px; }
#log { font-size: 10px; max-height: 160px; overflow: hidden; white-space: pre-wrap; }
`;

const APP = String.raw`
const run = new URLSearchParams(location.search).get('run');
const read = () => JSON.parse(sessionStorage.getItem('log') || '[]');
const show = () => { document.getElementById('log').textContent = read().map((e) => JSON.stringify(e)).join('\n'); };
const say = (...entry) => {
  const log = read();
  log.push(entry);
  sessionStorage.setItem('log', JSON.stringify(log));
  show();
  navigator.sendBeacon('/note', JSON.stringify({ run, n: log.length, entry }));
};
show();
const form = document.querySelector('form');
if (form) {
  const keys = {};
  const typed = (t) => t.matches && t.matches('input:not([type=radio]):not([type=checkbox]), textarea');
  const name = (t) => t.id || (t.htmlFor ? 'label of ' + t.htmlFor : t.localName);
  addEventListener('keydown', (e) => {
    if (!typed(e.target)) say('stray key', name(e.target), e.key);
    else (keys[e.target.id] ||= []).push(e.key);
    if (!e.isTrusted) say('untrusted', 'keydown');
  }, true);
  addEventListener('focusout', (e) => {
    if (typed(e.target)) say('field', e.target.id, e.target.value, keys[e.target.id] || []);
  }, true);
  addEventListener('click', (e) => say('click', name(e.target), e.isTrusted), true);
  addEventListener('invalid', (e) => say('invalid', e.target.id, e.target.value), true);
  form.addEventListener('submit', (e) => {
    const el = (id) => document.getElementById(id);
    const checked = (n) => (document.querySelector('input[name=' + n + ']:checked') || {}).value || null;
    say('submit', {
      name: el('name').value, email: el('email').value, quantity: el('quantity').value,
      phone: el('phone').value, postcode: el('postcode').value, message: el('message').value,
      topic: checked('topic'), reply: checked('reply'), copy: el('copy').checked, news: el('news').checked,
    }, e.isTrusted);
  });
  addEventListener('load', () => say('page', {
    fold: innerHeight, button: Math.round(document.getElementById('send').getBoundingClientRect().top),
    language: navigator.language,
  }));
  addEventListener('load', () => { document.body.dataset.ready = '1'; });
}
`;

const page = (title, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"><script src="/app.js" defer></script></head>
<body><header>Workshop Supply Co.</header><main>${body}<pre id="log"></pre></main></body></html>`;

const field = (id, label, attributes) =>
  `<div class="field"><label for="${id}">${label}</label><input id="${id}" name="${id}" ${attributes}></div>`;
const terms = Array.from({ length: 12 }, (_, i) =>
  `<p>${i + 1}. We keep your message only as long as it takes to answer it, and use your details for nothing else.</p>`).join('');

const contact = (run) => page('Contact us', `<h1>Contact us</h1><p>Tell us what happened and we will answer within two working days.</p>
<form method="post" action="/send?run=${run}">
${field('name', 'Your name', 'type="text" maxlength="60" required')}
${field('email', 'E-mail', 'type="email" required')}
${field('quantity', 'Order number', 'type="number" min="1"')}
${field('phone', 'Telephone', 'type="tel"')}
${field('postcode', 'Postcode', 'type="text" inputmode="numeric" maxlength="5"')}
<div class="field"><label for="message">Message</label><textarea id="message" name="message" rows="8" required></textarea></div>
<fieldset class="pills"><legend>What is it about?</legend>
<input type="radio" id="topic-order" name="topic" value="order"><label for="topic-order">An order</label>
<input type="radio" id="topic-return" name="topic" value="return"><label for="topic-return">A return</label>
<input type="radio" id="topic-other" name="topic" value="other"><label for="topic-other">Something else</label>
</fieldset>
<fieldset><legend>How should we answer?</legend>
<input type="radio" id="reply-email" name="reply" value="email" checked> <label for="reply-email">By e-mail</label>
<input type="radio" id="reply-phone" name="reply" value="phone"> <label for="reply-phone">By telephone</label>
</fieldset>
<p><input type="checkbox" id="copy" name="copy" value="yes"> <label for="copy">Send me a copy of my message</label></p>
<p><input type="checkbox" id="news" name="news" value="yes"> <label for="news">Send me the newsletter</label></p>
<div class="terms"><h2>Before you send</h2>${terms}</div>
<button type="submit" id="send" name="send" value="Send message">Send message</button>
</form>`);

http
  .createServer((req, res) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const body = Buffer.concat(chunks).toString('utf8');
      const url = new URL(req.url, 'http://try.invalid');
      const run = (url.searchParams.get('run') ?? '').replace(/[^a-z-]/g, '');
      const send = (status, headers, text = '') => {
        res.writeHead(status, { 'cache-control': 'no-store', ...headers });
        res.end(text);
      };
      if (url.pathname === '/note') {
        console.log(JSON.stringify({ kind: 'note', ...JSON.parse(body) }));
        return send(204, {});
      }
      if (url.pathname !== '/style.css' && url.pathname !== '/app.js' && url.pathname !== '/favicon.ico') {
        console.log(JSON.stringify({
          kind: 'request', run, method: req.method, path: url.pathname,
          type: req.headers['content-type'] ?? null,
          form: req.method === 'POST' ? [...new URLSearchParams(body)] : null,
        }));
      }
      const html = { 'content-type': 'text/html; charset=utf-8' };
      if (req.method === 'POST' && url.pathname === '/send') return send(303, { location: `/thanks?run=${run}` });
      if (url.pathname === '/contact') return send(200, html, contact(run));
      if (url.pathname === '/thanks') {
        return send(200, html, page('Thank you', '<h1 id="thanks">Thank you</h1><p>Your message is with us. We will answer soon.</p>'));
      }
      if (url.pathname === '/style.css') return send(200, { 'content-type': 'text/css' }, STYLE);
      if (url.pathname === '/app.js') return send(200, { 'content-type': 'text/javascript' }, APP);
      return send(url.pathname === '/favicon.ico' ? 204 : 404, {});
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

values="$(jq -c . "${OUT}/values.json")"
[ -n "${values}" ] || { echo "BROKEN the values are no JSON"; exit 2; }
# What the fields hold (`\r\n` is one line break, spec 10.4) and what the form sends.
held="$(jq -c '.message |= gsub("\r\n"; "\n")' <<< "${values}")"
sent="$(jq -c '.message |= gsub("\n"; "\r\n")' <<< "${held}")"
pairs="$(jq -c '[["name", .name], ["email", .email], ["quantity", .quantity], ["phone", .phone],
    ["postcode", .postcode], ["message", .message], ["topic", "return"], ["reply", "phone"],
    ["copy", "yes"], ["send", "Send message"]]' <<< "${sent}")"

# first_difference <got> <wanted>: where two texts part, by characters.
first_difference() {
    jq -nr --arg got "$1" --arg wanted "$2" '
        ($got | explode) as $g | ($wanted | explode) as $w
        | ([range(0; [($g | length), ($w | length)] | max) | select($g[.] != $w[.])] | first) as $i
        | if $i == null then "the same" else
            "lengths: got \($g | length), wanted \($w | length); they part at character \($i)\ngot from there on: \($g[([$i - 12, 0] | max):$i + 30] | implode | @json)\nwanted there:      \($w[([$i - 12, 0] | max):$i + 30] | implode | @json)" end'
}

# start <run> <engine> <typos>: the flow as a job; leaves JOB.
start() {
    local request
    request="$(jq -nc --arg url "${BASE}/contact?run=$1" --arg engine "$2" --argjson typos "$3" --argjson v "${values}" '{
        type: "flow", level: 3, persona: {engines: [$engine]}, behavior: {typos: $typos}, timeout_ms: 280000,
        actions: [
          {action: "goto", url: $url},
          {action: "wait_for", selector: "body[data-ready]"},
          {action: "type", selector: "#name", text: $v.name},
          {action: "type", selector: "#email", text: $v.email},
          {action: "type", selector: "#quantity", text: $v.quantity},
          {action: "type", selector: "#phone", text: $v.phone},
          {action: "type", selector: "#postcode", text: $v.postcode},
          {action: "type", selector: "#message", text: $v.message, timeout_ms: 180000},
          {action: "click", selector: "label[for=topic-return]"},
          {action: "click", selector: "label[for=reply-phone]"},
          {action: "click", selector: "label[for=copy]"},
          {action: "click", selector: "#send"},
          {action: "wait_for", selector: "#thanks"},
          {action: "extract", include: ["dom"]}
        ]}')"
    job "${request}"
}
STEPS=14

# judge <run> <engine> <typos> <job id>
judge() {
    local run="$1" engine="$2" typos="$3" id="$4" before="${_failed}"
    local state items record heard asked_of brief posts form key id_of backspaces
    echo "==> ${run} (typos: ${typos})"
    job_end "${id}" 420
    state="$(value .state)"
    call GET "/v1/jobs/${id}/items?limit=50"
    items="${BODY}"
    record="$(served try-a.test | grep '^{' | jq -sc --arg run "${run}" '[.[] | select(.run == $run)]')"
    heard="$(jq -c '[.[] | select(.kind == "note")] | sort_by(.n) | map(.entry)' <<< "${record}")"
    asked_of="$(jq -c '[.[] | select(.kind == "request")]' <<< "${record}")"
    printf '%s\n' "${items}" > "${OUT}/${run}-items.json"
    printf '%s\n' "${record}" > "${OUT}/${run}-server.json"
    brief="$(jq -c '.items[] | [.seq, .step.action, .step.ok, .step.error, .step.duration_ms]' <<< "${items}" 2> /dev/null)"

    if [ "$(jq 'any(.[]; .[0] == "page")' <<< "${heard}")" != true ]; then
        fail "${run}: the contact page came and keeps a record" "job: ${state}"$'\n'"steps: ${brief}"$'\n'"server: ${record}"
        return
    fi
    pass "${run}: the contact page came and keeps a record"
    check "${run}: the button was below the fold when the page had loaded" \
        'any(.[]; .[0] == "page" and .[1].button > .[1].fold)' "${heard}"

    equal "${run}: the job succeeded" "${state}" succeeded
    # The last item is the page the flow ended on: it is no step and has no `ok`.
    check "${run}: every step ran and succeeded" \
        "[.items[] | select(.step.action != \"final\") | .step.ok] | length == ${STEPS} and all(. == true)" "${items}"
    check "${run}: the flow ended on the thank-you page, by one attempt of ${engine}" \
        ".items[-1] | .step.action == \"final\" and .result.outcome == \"ok\" and .result.status == 200 and .result.final_url == \"${BASE}/thanks?run=${run}\" and [.result.attempts[].engine] == [\"${engine}\"]" "${items}"

    posts="$(jq -c '[.[] | select(.method == "POST")]' <<< "${asked_of}")"
    equal "${run}: the server got one POST" "$(jq 'length' <<< "${posts}")" 1
    if [ "$(jq 'length' <<< "${posts}")" -ge 1 ]; then
        form="$(jq -c '.[0].form' <<< "${posts}")"
        check "${run}: it was a form as a browser encodes it" \
            '.[0].type == "application/x-www-form-urlencoded"' "${posts}"
        for key in name email quantity phone postcode message; do
            # `x` keeps a line break at a value's end, which $(...) would drop.
            local got wanted
            got="$(jq -j --arg k "${key}" '[.[] | select(.[0] == $k) | .[1]] | join("<twice>")' <<< "${form}"; echo x)"
            wanted="$(jq -j --arg k "${key}" '.[$k]' <<< "${sent}"; echo x)"
            if [ "${got}" = "${wanted}" ]; then
                pass "${run}: ${key} arrived character by character"
            else
                fail "${run}: ${key} arrived character by character" "$(first_difference "${got%x}" "${wanted%x}")"
            fi
        done
        equal "${run}: the whole body: these fields, in the form's order, and no others" "${form}" "${pairs}"
    fi

    check "${run}: the page heard one submit, made by the hand, with the typed values and the three choices" \
        "[.[] | select(.[0] == \"submit\")] == [[\"submit\", ($(jq -c . <<< "${held}") + {topic: \"return\", reply: \"phone\", copy: true, news: false}), true]]" "${heard}"
    check "${run}: each of the three labels and the button was clicked once" \
        '. as $h | ["label of topic-return", "label of reply-phone", "label of copy", "send"] | all(. as $n | [$h[] | select(.[0] == "click" and .[1] == $n and .[2] == true)] | length == 1)' "${heard}"
    check "${run}: no key went anywhere but into a field, none was made by a script" \
        '[.[] | select(.[0] == "stray key" or .[0] == "untrusted")] | length == 0' "${heard}"
    check "${run}: the browser held nothing back as invalid" \
        '[.[] | select(.[0] == "invalid")] | length == 0' "${heard}"

    # A field's last entry has all the keys it heard.
    backspaces="$(jq '[.[] | select(.[0] == "field")] | group_by(.[1]) | [.[] | last | .[3][] | select(. == "Backspace")] | length' <<< "${heard}")"
    if [ "${typos}" = false ]; then
        equal "${run}: with typos off nothing was deleted" "${backspaces}" 0
    elif [ "${backspaces}" = 0 ]; then
        skip "${run}: typos were asked for and this flow's draws made none"
    else
        note "${run}: ${backspaces} slips were made and deleted"
    fi

    id_of="$(jq -r ".items[$((STEPS - 1))].request_id // empty" <<< "${items}")"
    if [ -z "${id_of}" ]; then
        fail "${run}: the extract step names a result" "steps: ${brief}"
    else
        call GET "/v1/results/${id_of}"
        check "${run}: the extracted document is the thank-you page with its record of the submit" \
            '.outcome == "ok" and (.dom_html | contains("id=\"thanks\"")) and (.dom_html | contains("[\"submit\""))'
    fi

    if [ "${_failed}" -gt "${before}" ]; then
        echo "     -- ${run}: steps [seq, action, ok, error, ms]"
        echo "${brief}"
        echo "     -- ${run}: what the server got"
        jq -c '.[]' <<< "${asked_of}"
        echo "     -- ${run}: what the page heard"
        jq -c '.[]' <<< "${heard}"
    fi
}

# The two browsers at once, first without typos, then with them.
for round in "plain false" "typos true"; do
    read -r label typos <<< "${round}"
    ids=()
    for engine in chromium firefox; do
        start "${engine}-${label}" "${engine}" "${typos}"
        if [ "${STATUS}" != 201 ] || [ -z "${JOB}" ]; then
            fail "${engine}-${label}: the flow is taken" "HTTP ${STATUS} ${BODY}"
            ids+=("")
        else
            ids+=("${JOB}")
        fi
    done
    i=0
    for engine in chromium firefox; do
        if [ -n "${ids[$i]}" ]; then judge "${engine}-${label}" "${engine}" "${typos}" "${ids[$i]}"; fi
        i=$((i + 1))
    done
done
finish
