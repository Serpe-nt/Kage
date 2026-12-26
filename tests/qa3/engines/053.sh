#!/usr/bin/env bash
# try: text typed into a contenteditable editor (lines, quotes, dashes, umlauts, emoji) by a German and a US persona is read back as typed
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation, from the documents (spec §10.4, §10.5, runbook "Flows"):
#   both `type` steps say ok; each editor holds exactly the text, line by line
#   (a line break is one Enter, `\r\n` too); the page heard the same characters
#   as input; the server got one save with them; the last page as Kage returns
#   it holds the same. The keys are the persona's layout: `z` is KeyY in
#   Germany and KeyZ in the US. A character without a key (emoji, an umlaut on
#   `us`) is typed all the same.
# The try's own: `*word*` turns bold as the second star is typed (so the stars
# are in what the page heard, not in what the editor holds).

# What is typed: into the document's empty last line, then into a bare box.
DOC=$'Grüße aus Zürich – es war „sehr schön“.\r\nShe said "yes", he said \'no\' — twice.\n\n*wichtig* ist: Café, 2^8 = 256 % & <b> 👍\nzwei  Lücken, then done.'
BLANK=$'Ärger im Büro 👩‍🍳\n\n"Ok" – bis *später*, Zoë'

# What has to come of it.
WANT="$(jq -cn --arg doc "${DOC}" --arg blank "${BLANK}" '
    def heard: gsub("\r\n"; "\n");
    def held: heard | gsub("\\*"; "") | split("\n");
    { heard: {doc: ($doc | heard), blank: ($blank | heard)}, doc: ($doc | held), blank: ($blank | held),
      counter: "\($doc | held | map(length) | add) characters",
      old: ["The first point was agreed.", "Second point: open."] }')"

site() {
    cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const record = {};
const of = (run) => (record[run] ??= { saved: [], auto: [] });

const page = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Minutes</title><style>
body{font:16px/1.5 sans-serif;margin:24px;max-width:640px}
.editor{white-space:pre-wrap;border:1px solid #888;padding:8px;margin:0 0 8px;min-height:2em}
.editor p{margin:0 0 4px}
button{font:inherit;padding:6px 14px}
</style></head><body>
<h1>Minutes of the meeting</h1>
<p>Add your notes below. The counter counts what you add.</p>
<div id="doc" class="editor" contenteditable="true" spellcheck="false"><p>The <strong>first</strong> point was <b>agreed</b>.</p><p>Second point: <strong>open</strong>.</p><p id="here"><br></p></div>
<p id="counter">0 characters</p>
<p>A comment</p>
<div id="blank" class="editor" contenteditable="true" spellcheck="false"></div>
<p><button type="button" id="save">Save</button> <span id="status"></span></p>
<pre id="record" hidden></pre>
<script src="/editor.js"></script>
</body></html>`;

const script = `(() => {
const run = new URL(location.href).searchParams.get('run');
const byId = (id) => document.getElementById(id);
const heard = { doc: '', blank: '' };
const other = [];
const zed = [];
// The lines of an editor: a block or a <br> ends one; a <br> that only holds a block open adds none.
function lines(root) {
  const out = [];
  let current = null;
  const end = () => { if (current !== null) { out.push(current); current = null; } };
  const walk = (node) => {
    for (const child of node.childNodes) {
      if (child.nodeType === 3) {
        // A line feed in pre-wrapped text ends a line as a <br> does.
        child.data.split('\\n').forEach((part, nth) => {
          if (nth > 0) { out.push(current ?? ''); current = null; }
          if (part !== '') current = (current ?? '') + part;
        });
      } else if (child.nodeName === 'BR') {
        out.push(current ?? '');
        current = null;
      } else if (child.nodeName === 'DIV' || child.nodeName === 'P') {
        end();
        const before = out.length;
        walk(child);
        end();
        if (out.length === before) out.push('');
      } else {
        walk(child);
      }
    }
  };
  walk(root);
  end();
  return out.map((line) => line.replaceAll('\\u00a0', ' '));
}
const added = () => lines(byId('doc')).slice(2);
const state = () => ({
  old: lines(byId('doc')).slice(0, 2),
  doc: added(),
  blank: lines(byId('blank')),
  counter: byId('counter').textContent,
  bold: Array.from(document.querySelectorAll('#doc > :nth-child(n+3) :is(strong,b), #blank :is(strong,b)'), (b) => b.textContent),
  heard,
  other,
  zed,
  language: navigator.language,
  html: byId('doc').innerHTML + ' || ' + byId('blank').innerHTML,
});
const keep = () => { byId('record').textContent = JSON.stringify(state()); };
const editorOf = (node) => (node.nodeType === 1 ? node : node.parentElement)?.closest('.editor')?.id;

document.addEventListener('beforeinput', (event) => {
  const id = editorOf(event.target);
  if (!id) return;
  if (event.inputType === 'insertText') heard[id] += event.data ?? '';
  else if (event.inputType === 'insertParagraph' || event.inputType === 'insertLineBreak') heard[id] += '\\n';
  else if (!event.inputType.includes('Composition')) other.push(event.inputType);
}, true);
document.addEventListener('compositionend', (event) => {
  const id = editorOf(event.target);
  if (id) heard[id] += event.data;
}, true);
document.addEventListener('keydown', (event) => {
  if (event.key === 'z' && !zed.includes(event.code)) zed.push(event.code);
}, true);

// *word* becomes bold as its second star is typed.
document.addEventListener('input', (event) => {
  if (event.inputType !== 'insertText' || event.data !== '*') return;
  const selection = getSelection();
  const node = selection.anchorNode;
  if (!node || node.nodeType !== 3) return;
  const at = selection.anchorOffset;
  const match = node.data.slice(0, at).match(/\\*([^*]+)\\*$/);
  if (!match) return;
  const rest = node.splitText(at);
  const marked = node.splitText(at - match[0].length);
  const strong = document.createElement('strong');
  strong.textContent = match[1];
  marked.replaceWith(strong);
  selection.collapse(rest, 0);
}, true);

let timer;
document.addEventListener('input', () => {
  const count = added().reduce((all, line) => all + Array.from(line).length, 0);
  byId('counter').textContent = count + ' characters';
  keep();
  clearTimeout(timer);
  timer = setTimeout(() => navigator.sendBeacon('/auto?run=' + run, JSON.stringify(state())), 700);
});

byId('save').addEventListener('click', async () => {
  const answer = await fetch('/save?run=' + run, { method: 'POST', body: JSON.stringify(state()) });
  if (!answer.ok) return;
  const done = document.createElement('b');
  done.id = 'saved';
  done.textContent = 'Saved.';
  byId('status').append(done);
  keep();
});
keep();
})();`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run');
  if (req.method === 'POST') {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const kind = url.pathname === '/save' ? 'saved' : 'auto';
      of(run)[kind].push(JSON.parse(Buffer.concat(chunks).toString('utf8')));
      res.writeHead(200, { 'content-type': 'text/plain' }).end('kept');
    });
    return;
  }
  const answers = {
    '/editor': ['text/html; charset=utf-8', page],
    '/editor.js': ['text/javascript; charset=utf-8', script],
    '/record': ['application/json; charset=utf-8', JSON.stringify(record)],
  };
  const answer = answers[url.pathname];
  if (answer === undefined) {
    res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    return;
  }
  res.writeHead(200, { 'content-type': answer[0] }).end(answer[1]);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
    serve try-a.test "${OUT}/site.mjs"
}

# record_of <dom_html>: the JSON the page wrote into its record element.
record_of() {
    local nbsp=$'\xc2\xa0'
    tr -d '\n' <<< "$1" | sed -n 's/.*<pre id="record"[^>]*>\([^<]*\)<\/pre>.*/\1/p' |
        sed "s/&lt;/</g; s/&gt;/>/g; s/&nbsp;/${nbsp}/g; s/&amp;/\&/g"
}
# held <what> <jq filter> <record>: that part of the record is what has to come.
held() { equal "$1" "$(jq -cS "$2" <<< "$3" 2> /dev/null)" "$(jq -cS "$2" <<< "${WANT}")"; }

# flow <run> <engine> <country> <language> <code of z>
flow() {
    local run="$1" engine="$2" country="$3" language="$4" zed="$5"
    local before="${_failed}" items last seen saved page actions
    echo "==> ${run}"
    actions="$(jq -cn --arg url "http://try-a.test/editor?run=${run}" --arg doc "${DOC}" --arg blank "${BLANK}" '[
        {action: "goto", url: $url},
        {action: "type", selector: "#here", text: $doc, timeout_ms: 90000},
        {action: "type", selector: "#blank", text: $blank, timeout_ms: 90000},
        {action: "click", selector: "#save"},
        {action: "wait_for", selector: "#saved", timeout_ms: 20000}]')"
    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":1000,\"typos\":false},\"timeout_ms\":270000,\"actions\":${actions}}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 320
    call GET "/v1/jobs/${JOB}/items?limit=100"
    items="${BODY}"
    if [ "$(value '.items[0].step.ok')" != true ] || [ "$(value '.items[1].step.ok | type')" != boolean ]; then
        fail "${run}: the page came and the first type step ran" "$(head -c 2500 <<< "${items}")"
        return
    fi
    pass "${run}: the page came and the first type step ran"
    note "${run}: steps $(jq -c '[.items[].step | select(. != null and .action != "final") | {action, ok, duration_ms, error}]' <<< "${items}")"
    check "${run}: all five steps are ok" '[.items[0,1,2,3,4].step.ok] == [true, true, true, true, true]' "${items}"

    # The last page, as Kage returns it.
    last="$(value '.items[-1].request_id // empty')"
    page=''
    if [ -n "${last}" ]; then
        call GET "/v1/results/${last}"
        equal "${run}: done by ${engine}" "$(value '[.attempts[].engine] | unique | join(",")')" "${engine}"
        equal "${run}: a persona of ${country}" "$(value '.persona.country')" "${country}"
        page="$(record_of "$(value '.dom_html // ""')")"
    else
        fail "${run}: the flow has a last page" "$(head -c 2500 <<< "${items}")"
    fi

    seen="$(get http://try-a.test/record | jq -c --arg run "${run}" '.[$run] // {saved: [], auto: []}')"
    equal "${run}: the server got one save" "$(jq '.saved | length' <<< "${seen}")" 1
    saved="$(jq -c '.saved[0] // .auto[-1] // empty' <<< "${seen}")"
    if [ -z "${saved}" ]; then
        fail "${run}: the server has a copy of the editor" "items: $(head -c 2000 <<< "${items}")"
        return
    fi

    held "${run}: the document holds the lines typed" '.doc | map(gsub("\\*"; ""))' "${saved}"
    held "${run}: the comment box holds the lines typed" '.blank | map(gsub("\\*"; ""))' "${saved}"
    held "${run}: the document heard the characters typed, each once, in order" '.heard.doc' "${saved}"
    held "${run}: the comment box heard the characters typed, each once, in order" '.heard.blank' "${saved}"
    held "${run}: the paragraphs that were there are as they were" '.old' "${saved}"
    held "${run}: the counter counts what was added" '.counter' "${saved}"
    check "${run}: the two starred words are bold" \
        '(.bold | any(startswith("wichtig"))) and (.bold | any(startswith("später")))' "${saved}"
    check "${run}: the page heard nothing taken back" '.other == []' "${saved}"
    equal "${run}: z is the key of the persona's layout" "$(jq -c '.zed' <<< "${saved}")" "[\"${zed}\"]"
    equal "${run}: the persona's language" "$(jq -r '.language | split("-")[0]' <<< "${saved}")" "${language}"

    if [ -z "${page}" ]; then
        fail "${run}: the last page as Kage returns it has the page's record" "$(head -c 2000 <<< "${BODY}")"
    else
        equal "${run}: the last page as Kage returns it holds what the server got" \
            "$(jq -cS '{doc, blank, heard, counter}' <<< "${page}" 2> /dev/null)" \
            "$(jq -cS '{doc, blank, heard, counter}' <<< "${saved}")"
    fi

    if [ "${_failed}" -gt "${before}" ]; then
        note "${run}: wanted $(jq -c . <<< "${WANT}")"
        note "${run}: server $(head -c 5000 <<< "${seen}")"
        note "${run}: items $(head -c 3000 <<< "${items}")"
    fi
}

up || exit 3
site || exit 3
flow de-chromium chromium DE de KeyY
flow de-firefox firefox DE de KeyY

# A second world whose three exits are declared as American. Its fake geo
# service places every address in Berlin, so the lookup is off.
WORLD=us
up KAGE__PROXIES__STATIC_LIST=$'proxy-a:3128:provider-a:e2e-only-a:US\nproxy-b:3128:provider-b:e2e-only-b:US\nproxy-c:3128:provider-c:e2e-only-c:US\n' \
    KAGE__PROXIES__HEALTH__GEO_URL=null || exit 3
site || exit 3
flow us-chromium chromium US en KeyZ
flow us-firefox firefox US en KeyZ
finish
