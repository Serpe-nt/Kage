#!/usr/bin/env bash
# try: fields that rewrite their value while one types (groups, capitals, limits), without and with typos
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const style = 'body{font:16px sans-serif;margin:16px}label{display:block;margin:6px 0}'
  + 'input{font:16px monospace;padding:4px;width:30em}.box{width:5em;margin-right:6px}'
  + 'pre{white-space:pre-wrap;word-break:break-all;font-size:10px}';

// What every page records: the keys each field heard, in order, what a field
// threw away, and what each field holds.
const common = `
const run = new URLSearchParams(location.search).get('run');
const rec = { order: [], heard: {}, refused: {}, value: {} };
const inputs = [...document.querySelectorAll('input')];
function write() {
  for (const i of inputs) rec.value[i.id] = i.value;
  document.getElementById('record').textContent = JSON.stringify(rec);
}
const nameOf = (i) => (i.className === 'box' ? 'boxes' : i.id);
for (const i of inputs) {
  i.addEventListener('focus', () => { rec.order.push(i.id); write(); });
  i.addEventListener('keydown', (e) => {
    const k = e.key.length === 1 ? e.key : e.key === 'Backspace' ? '~' : e.key === 'Enter' ? '$' : '';
    rec.heard[nameOf(i)] = (rec.heard[nameOf(i)] || '') + k;
    write();
  });
  i.addEventListener('keyup', write);
  i.addEventListener('input', write);
}
document.querySelector('form').addEventListener('submit', (e) => {
  e.preventDefault();
  write();
  fetch('/send', { method: 'POST', body: JSON.stringify({ run, record: rec }) }).then(() => {
    const p = document.createElement('p');
    p.id = 'sent';
    p.textContent = 'Sent.';
    document.body.prepend(p);
  });
});
const on = (id, f) => document.getElementById(id).addEventListener('input', (e) => { f(e.target); write(); });
write();
`;

const page = (fields, script) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>Membership form</title><style>${style}</style></head><body>
<h1>Membership form</h1><p>Please fill in every field and press Send.</p>
<form autocomplete="off">${fields}<button type="submit">Send</button></form>
<pre id="record">{}</pre><script>${common}${script}</script></body></html>`;

const field = (id, label, more = '') =>
  `<label>${label} <input id="${id}" autocomplete="off" spellcheck="false" autocapitalize="off" ${more}></label>`;

const plain = page(
  field('grouped', 'Member digits', 'maxlength="19"')
    + field('caps', 'Motto')
    + field('own', 'Voucher')
    + '<label>Code ' + [1, 2, 3, 4].map((n) =>
      `<input id="b${n}" class="box" maxlength="3" autocomplete="off">`).join('') + '</label>'
    + field('late', 'Contact digits')
    + field('short', 'Short name', 'maxlength="10"')
    + field('cut', 'Reference'),
  `
    // groups of four with blanks, at most sixteen digits
    on('grouped', (t) => { t.value = t.value.replace(/\\D/g, '').slice(0, 16).replace(/(.{4})(?=.)/g, '$1 '); });
    // capitals, the caret kept where it was
    on('caps', (t) => { const at = t.selectionStart; t.value = t.value.toUpperCase(); t.setSelectionRange(at, at); });
    // a mask that takes its keys itself: capitals in threes
    let raw = '';
    document.getElementById('own').addEventListener('keydown', (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === 'Backspace') raw = raw.slice(0, -1);
      else if (/^[a-z0-9]$/i.test(e.key)) raw += e.key.toUpperCase();
      else return;
      e.preventDefault();
      e.target.value = (raw.match(/.{1,3}/g) || []).join('-');
    });
    // four boxes, each passes the focus on when full
    const boxes = [...document.querySelectorAll('.box')];
    boxes.forEach((b, n) => on(b.id, (t) => { if (t.value.length === 3 && boxes[n + 1]) boxes[n + 1].focus(); }));
    // a number mask that rewrites a moment after the key
    on('late', (t) => setTimeout(() => {
      const d = t.value.replace(/\\D/g, '').slice(0, 10);
      t.value = d.length > 6 ? '(' + d.slice(0, 3) + ') ' + d.slice(3, 6) + '-' + d.slice(6)
        : d.length > 3 ? '(' + d.slice(0, 3) + ') ' + d.slice(3) : d;
      write();
    }, 25));
    // a limit held by the script
    on('cut', (t) => { t.value = t.value.slice(0, 8); });
  `,
);

const typos = page(
  field('licence', 'Licence letters') + field('hex', 'Key (0-9, a-f)'),
  `
    // capitals, grouped by five with dashes
    on('licence', (t) => { t.value = (t.value.toUpperCase().replace(/[^A-Z]/g, '').match(/.{1,5}/g) || []).join('-'); });
    // only what a hex key has; what else is typed goes
    on('hex', (t) => {
      const gone = t.value.replace(/[0-9a-f]/g, '');
      if (gone) { rec.refused.hex = (rec.refused.hex || '') + gone; t.value = t.value.replace(/[^0-9a-f]/g, ''); }
    });
  `,
);

http.createServer((req, res) => {
  let body = '';
  req.on('data', (c) => { body += c; });
  req.on('end', () => {
    console.log(req.method, req.url);
    if (req.method === 'POST' && req.url === '/send') {
      console.log('SENT ' + body);
      res.writeHead(200, { 'content-type': 'text/plain' });
      return res.end('ok');
    }
    const path = req.url.split('?')[0];
    if (path !== '/plain' && path !== '/typos') { res.writeHead(404); return res.end(); }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(path === '/plain' ? plain : typos);
  });
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

type_step() { jq -cn --arg s "$1" --arg t "$2" --argjson ms "${3:-60000}" '{action:"type",selector:$s,text:$t,timeout_ms:$ms}'; }

# run <engine> <page> <typos> <steps JSON>: the flow, its steps, the page's
# record (RECORD) and the server's (SERVER_RECORD). 1: there is nothing to judge.
run() {
    local engine="$1" kind="$2" typos="$3" steps="$4" tag="$2-$1" request final
    RECORD='' SERVER_RECORD=''
    echo "==> ${tag}"
    job "$(jq -cn --arg engine "${engine}" --arg url "http://try-a.test/${kind}?run=${tag}" --argjson typos "${typos}" --argjson steps "${steps}" \
        '{type:"flow", level:3, timeout_ms:300000, persona:{engines:[$engine]}, behavior:{typos:$typos},
          actions:([{action:"goto",url:$url}] + $steps + [{action:"press",key:"Enter"},{action:"wait_for",selector:"#sent",timeout_ms:20000}])}')"
    if [ -z "${JOB}" ]; then fail "${tag}: the flow was accepted" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 330
    local state="${BODY}"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    echo "${BODY}" > "${OUT}/${tag}-items.json"
    local items="${BODY}" summary
    summary="$(jq -c '[.items[] | {action: .step.action, ok: .step.ok, error: (.step.error // .error), ms: .step.duration_ms}]' <<< "${items}")"
    note "${summary}"
    request="$(jq -r '[.items[] | select(.step.action == "final")][0].request_id // empty' <<< "${items}")"
    if [ -z "${request}" ]; then fail "${tag}: the flow has its last page" "${state}"$'\n'"${items}"; return 1; fi
    call GET "/v1/results/${request}"
    final="${BODY}"
    echo "${final}" > "${OUT}/${tag}-final.json"
    equal "${tag}: the browser asked for did it" "$(jq -c '[.attempts[].engine] | unique' <<< "${final}")" "[\"${engine}\"]"
    note "seeds: $(jq -c '[.attempts[] | .seed]' <<< "${final}"), persona: $(jq -c '.persona | {engine, locale}' <<< "${final}")"
    check "${tag}: every step is ok" \
        '[.items[] | select(.step.action != "final")] | (length > 0) and all(.step.ok == true)' "${items}"
    RECORD="$(jq -r '.dom_html // "" | capture("<pre id=\"record\">(?<r>[^<]*)</pre>").r | gsub("&gt;"; ">") | gsub("&amp;"; "&")' <<< "${final}")"
    if ! jq -e '.value and .heard' <<< "${RECORD}" > /dev/null 2>&1; then
        fail "${tag}: the page came with its record" "$(head -c 1500 <<< "${final}")"
        return 1
    fi
    note "page: ${RECORD:0:2500}"
    SERVER_RECORD="$(served try-a.test | sed -n 's/^SENT //p' | jq -c --arg run "${tag}" 'select(.run == $run) | .record' | tail -n 1)"
    return 0
}

# holds <tag> <what> <jq path into the record> <wanted>
holds() { equal "$1: $2" "$(jq -r "$3 // \"\"" <<< "${RECORD}")" "$4"; }

GROUPED=1122334455667788
MOTTO='slow and steady wins 42 races'
VOUCHER=ab12cd34ef
CODE=246801357912
CONTACT=5550123456
NAME=abcdefghijklmno
REFERENCE=0123456789

plain="$(printf '%s\n' \
    "$(type_step '#grouped' "${GROUPED}")" "$(type_step '#caps' "${MOTTO}")" "$(type_step '#own' "${VOUCHER}")" \
    "$(type_step '#b1' "${CODE}")" "$(type_step '#late' "${CONTACT}")" "$(type_step '#short' "${NAME}")" \
    "$(type_step '#cut' "${REFERENCE}")" | jq -cs .)"

for engine in chromium firefox; do
    run "${engine}" plain false "${plain}" || continue
    t="plain-${engine}"
    holds "$t" "digits grouped by the page are all there, in order" .value.grouped '1122 3344 5566 7788'
    holds "$t" "the field of capitals" .value.caps "${MOTTO^^}"
    holds "$t" "the mask that takes its keys itself" .value.own 'AB1-2CD-34E-F'
    holds "$t" "four boxes that pass the focus on" '([.value.b1, .value.b2, .value.b3, .value.b4] | join("/"))' '246/801/357/912'
    holds "$t" "the mask that rewrites late" .value.late '(555) 012-3456'
    holds "$t" "maxlength keeps the first ten" .value.short abcdefghij
    holds "$t" "the script's limit keeps the first eight" .value.cut 01234567
    holds "$t" "keys of the grouped digits, each once" .heard.grouped "${GROUPED}"
    holds "$t" "keys of the capitals field, each once" .heard.caps "${MOTTO}"
    holds "$t" "keys of the own mask, each once" .heard.own "${VOUCHER}"
    holds "$t" "keys of the boxes, each once" .heard.boxes "${CODE}"
    holds "$t" "keys of the late mask, each once" .heard.late "${CONTACT}"
    holds "$t" "keys past maxlength are still pressed" .heard.short "${NAME}"
    holds "$t" "keys past the script's limit, and the Enter" .heard.cut "${REFERENCE}\$"
    equal "$t: the server got what the page holds" "$(jq -cS '.value' <<< "${SERVER_RECORD}")" "$(jq -cS '.value' <<< "${RECORD}")"
done

# Long texts, so that a typo comes (0.8 to 3.5 of a hundred letters).
words=thequickbrownfoxjumpsoverthelazydogpackmyboxwithfivedozenliquorjugs
LICENCE="${words}${words}"
LICENCE_WANTED="$(tr 'a-z' 'A-Z' <<< "${LICENCE}" | sed 's/...../&-/g; s/-$//')"
HEX=''
for _ in $(seq 1 16); do HEX+=deadbeefcafebabefacedbead; done

slips="$(printf '%s\n' "$(type_step '#licence' "${LICENCE}" 90000)" "$(type_step '#hex' "${HEX}" 180000)" | jq -cs .)"

for engine in chromium firefox; do
    run "${engine}" typos true "${slips}" || continue
    t="typos-${engine}"
    note "Backspaces heard: licence $(jq -r '.heard.licence // "" | [scan("~")] | length' <<< "${RECORD}"), hex $(jq -r '.heard.hex // "" | [scan("~")] | length' <<< "${RECORD}")"
    refused="$(jq -r '.refused.hex // ""' <<< "${RECORD}")"
    got="$(jq -r '.value.hex // ""' <<< "${RECORD}")"
    holds "$t" "a field that takes the wrong key ends right" .value.licence "${LICENCE_WANTED}"
    note "hex: ${#HEX} letters asked, ${#got} in the field; wrong keys the field threw away: '${refused}'"
    equal "$t: a field that throws the wrong key away ends with the text asked for" "${got}" "${HEX}"
    if [ -z "${refused}" ]; then not_met "$t: no typo fell on a key the hex field throws away"; fi
    equal "$t: the server got what the page holds" "$(jq -cS '.value' <<< "${SERVER_RECORD}")" "$(jq -cS '.value' <<< "${RECORD}")"
done

finish
