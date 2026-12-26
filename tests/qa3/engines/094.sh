#!/usr/bin/env bash
# try: a page that prints itself (at load, by a button a flow clicks, in a tab it opens): fetch 2 and 3, each next step, the persona's next request and flow; Firefox and no print() beside it
# limit: 60m
#
# The page is an order confirmation. p= says when it prints: none (the control,
# the same page), load, button (its "Print this page" button), tab (a link with
# target=_blank to a view that prints at load), window (a button that does
# window.open of that view: the view keeps its opener). It tells its server
# what it heard. The first failed step ends a flow, so in Chrome each step that
# follows a print has a flow of its own. After every case that printed, the
# same persona (a session) is asked for the control page. Pictures of the
# persona's display: 2 s after print() was called, after the case, and after
# that next request; judged against the control's.
set -uo pipefail
source "${QA3}/lib.sh"

# No scheduled self-test: it would open browsers and displays of its own.
up 'KAGE_E2E_SELFTEST_PAGES=[]' || exit 3

cat > "${OUT}/site.mjs" << 'JS'
import http from 'node:http';

const log = [];
const style = `
html { background: #2e7d5b }
body { margin: 0; padding: 20px; color: #fff; font: 15px/1.4 sans-serif }
main { max-width: 460px }
button { padding: 8px 18px; border: 0; background: #10261c; color: #fff }
input { padding: 6px; width: 220px; border: 0; background: #10261c; color: #fff }
a { color: #fff }
ol { font-size: 11px; line-height: 1.2 }
`;

const script = `
const query = new URLSearchParams(location.search);
const c = query.get('c');
const v = query.get('v') || '0';
const p = query.get('p');
function tell(what, more) {
  navigator.sendBeacon('/heard', JSON.stringify(Object.assign({ c, v, what }, more)));
  const item = document.createElement('li');
  item.textContent = what;
  document.getElementById('record').append(item);
}
function printIt() {
  tell('print-called');
  window.print();
  tell('print-returned');
}
addEventListener('beforeprint', () => tell('beforeprint'));
addEventListener('afterprint', () => tell('afterprint'));
document.getElementById('ack').addEventListener('click', (event) => tell('ack', { trusted: event.isTrusted }));
document.getElementById('note').addEventListener('input', (event) => tell('input', { value: event.target.value }));
document.getElementById('print').addEventListener('click', () => {
  tell('print-clicked');
  printIt();
});
document.getElementById('popup').addEventListener('click', () => {
  tell('popup-clicked');
  window.open(document.getElementById('open').href, '_blank');
});
addEventListener('load', () => {
  tell('load');
  if (p === 'load') printIt();
});
`;

const page = (c) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Order confirmation</title>
<link rel="icon" href="data:,"><link rel="stylesheet" href="/style.css"></head><body>
<main><h1>Order confirmation</h1>
<p>Thank you for your order. Print this page or keep it for your records.</p>
<p><button type="button" id="ack">Got it</button></p>
<p><label for="note">A note for the parcel</label> <input id="note" name="note" type="text" autocomplete="off"></p>
<p><button type="button" id="print">Print this page</button></p>
<p><a id="open" href="/page?c=${c}&amp;p=load&amp;v=1" target="_blank">Printable view</a></p>
<p><button type="button" id="popup">Open the printable view</button></p>
<p id="end">ENDOFPAGE</p></main>
<ol id="record"></ol>
<script src="/page.js"></script></body></html>`;

http.createServer((request, response) => {
  const url = new URL(request.url, 'http://try.test');
  let body = '';
  request.on('data', (part) => { body += part; });
  request.on('end', () => {
    const send = (type, text) => {
      response.writeHead(200, { 'content-type': type + '; charset=utf-8', 'cache-control': 'no-store' });
      response.end(text);
    };
    if (url.pathname === '/__log') return send('application/json', JSON.stringify(log));
    if (url.pathname === '/heard') {
      log.push({ t: Date.now(), method: request.method, path: url.pathname, ...JSON.parse(body) });
      response.writeHead(204).end();
      return;
    }
    const c = (url.searchParams.get('c') || '').replace(/[^a-z0-9-]/g, '');
    log.push({ t: Date.now(), method: request.method, path: url.pathname, c, v: url.searchParams.get('v') || '0' });
    if (url.pathname === '/page') return send('text/html', page(c));
    if (url.pathname === '/page.js') return send('text/javascript', script);
    if (url.pathname === '/style.css') return send('text/css', style);
    response.writeHead(404).end();
  });
}).listen(80, () => console.log('listening'));
JS
# Six sites: a timeout on one pauses none of the others.
HOSTS=(try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test)
for host in "${HOSTS[@]}"; do serve "${host}" "${OUT}/site.mjs" || exit 3; done

# --- a picture of the persona's display -------------------------------------
# The whole X screen as PNG on stdout (a step's screenshot shows the page only,
# not what the browser lays over it), and on stderr "other=N": the percent of
# the screen that is not the page's green.
cat > "${OUT}/shot.cjs" << 'JS'
const net = require('node:net');
const zlib = require('node:zlib');
const display = process.argv[process.argv.length - 1].replace(/^:(\d+).*$/, '$1');
const socket = net.createConnection(`/tmp/.X11-unix/X${display}`);
const stop = (why) => {
  process.stderr.write(why + '\n');
  process.exit(2);
};
setTimeout(() => stop('the X server did not answer'), 20000).unref();
const parts = [];
let have = 0;
let screen = null;
let need = 8;
socket.on('error', (error) => stop(error.message));
socket.on('connect', () => {
  const hello = Buffer.alloc(12);
  hello[0] = 0x6c;
  hello.writeUInt16LE(11, 2);
  socket.write(hello);
});
socket.on('data', (chunk) => {
  parts.push(chunk);
  have += chunk.length;
  if (have < need) return;
  const data = Buffer.concat(parts);
  if (screen === null) {
    need = 8 + data.readUInt16LE(6) * 4;
    if (have < need) return;
    if (data[0] !== 1) stop('the X server refused the connection');
    const vendor = data.readUInt16LE(24);
    const at = 40 + vendor + ((4 - (vendor % 4)) % 4) + data[29] * 8;
    screen = { root: data.readUInt32LE(at), width: data.readUInt16LE(at + 20), height: data.readUInt16LE(at + 22) };
    parts.length = 0;
    have = 0;
    need = 32;
    const ask = Buffer.alloc(20);
    ask[0] = 73; // GetImage
    ask[1] = 2; // ZPixmap
    ask.writeUInt16LE(5, 2);
    ask.writeUInt32LE(screen.root, 4);
    ask.writeUInt16LE(screen.width, 12);
    ask.writeUInt16LE(screen.height, 14);
    ask.writeUInt32LE(0xffffffff, 16);
    socket.write(ask);
    return;
  }
  if (data[0] !== 1) stop('GetImage was refused, error ' + data[1]);
  need = 32 + data.readUInt32LE(4) * 4;
  if (have < need) return;
  picture(data.subarray(32, need));
});
function picture(pixels) {
  const { width, height } = screen;
  if (pixels.length < width * height * 4) stop('not 32 bits a pixel');
  let other = 0;
  const rows = Buffer.alloc(height * (width * 3 + 1));
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      const o = y * (width * 3 + 1) + 1 + x * 3;
      rows[o] = pixels[i + 2];
      rows[o + 1] = pixels[i + 1];
      rows[o + 2] = pixels[i];
      if (!(Math.abs(pixels[i + 2] - 46) < 9 && Math.abs(pixels[i + 1] - 125) < 9 && Math.abs(pixels[i] - 91) < 9)) other++;
    }
  }
  const chunk = (type, body) => {
    const out = Buffer.alloc(body.length + 12);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, 'latin1');
    body.copy(out, 8);
    out.writeUInt32BE(zlib.crc32(out.subarray(4, body.length + 8)) >>> 0, body.length + 8);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 2;
  const png = Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', header), chunk('IDAT', zlib.deflateSync(rows)), chunk('IEND', Buffer.alloc(0))]);
  process.stderr.write(`other=${Math.round((other * 100) / (width * height))}\n`);
  process.stdout.write(png, () => process.exit(0));
}
JS

# shot <engine> <name>: a picture of every display of that sidecar; leaves PCT,
# the smallest percent of not-green among them (empty: no picture).
shot() {
    local container names name one
    PCT=''
    container="$(_container "browser-$1")"
    names="$(docker top "${container}" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2 | awk '$4 ~ /(^|\/)Xvfb$/ { print $5 }')"
    for name in ${names}; do
        if docker exec -i "${container}" node - "${name}" < "${OUT}/shot.cjs" > "${OUT}/$2-d${name#:}.png" 2> "${OUT}/$2-d${name#:}.txt"; then
            one="$(sed -n 's/.*other=\([0-9]*\).*/\1/p' "${OUT}/$2-d${name#:}.txt" | tail -n 1)"
            note "picture $2-d${name#:}.png: ${one:-?} % of the display is not the page's green"
            if [ -n "${one}" ] && { [ -z "${PCT}" ] || [ "${one}" -lt "${PCT}" ]; }; then PCT="${one}"; fi
        else
            rm -f "${OUT}/$2-d${name#:}.png"
            note "no picture of display ${name} for $2: $(head -c 300 "${OUT}/$2-d${name#:}.txt")"
        fi
    done
    [ -n "${names}" ] || note "no display runs in browser-$1 ($2)"
}
# uncovered <label> <percent> <the control's>: within 8 points.
uncovered() {
    if [ -z "$2" ] || [ -z "$3" ]; then skip "$1: no picture to compare (this one: ${2:-none}, the control's: ${3:-none})"; return 0; fi
    local diff=$(($2 - $3))
    [ "${diff}" -ge 0 ] || diff=$((-diff))
    equal "$1: nothing lies over the page (percent of the display not green: ${2}, control ${3}; see the picture)" \
        "$([ "${diff}" -le 8 ] && echo like-the-control || echo "${2} percent")" like-the-control
}

# --- the site's record --------------------------------------------------------
record() { get "http://$1/__log"; }
# count <host> <case> <v> <what>
count() { record "$1" | jq --arg c "$2" --arg v "$3" --arg w "$4" '[.[] | select(.c == $c and .v == $v and .what == $w)] | length'; }
# asked_page <host> <case> <v>
asked_page() { record "$1" | jq --arg c "$2" --arg v "$3" '[.[] | select(.c == $c and .v == $v and .path == "/page")] | length'; }
# told <host> <case>: what the pages of that case told, with ms since the first request.
told() {
    record "$1" | jq -r --arg c "$2" '[.[] | select(.c == $c)] as $a | ($a[0].t // 0) as $z
        | [$a[] | select(.path == "/page" or .path == "/heard")
           | "\(if .v == "1" then "view:" else "" end)\(.what // .path)\(if .value then "=" + .value else "" end)@\(.t - $z)"] | join(" ")'
}

now_ms() { date +%s%3N; }
since() { awk -v a="$1" -v b="$(now_ms)" 'BEGIN { printf "%.1f", (b - a) / 1000 }'; }
within() { awk -v t="$1" -v base="$2" -v more="$3" 'BEGIN { exit !(t <= base + more) }'; }

ROWS=()
# row: kept for the table, and said at once, for a try that runs out of time.
row() {
    ROWS+=("| $1 | $2 | $3 | $4 | $5 | $6 | $7 | $8 |")
    echo "ROW ${ROWS[-1]}"
}

N=0
# new_case <engine>: leaves CASE and HOST.
new_case() {
    N=$((N + 1))
    CASE="$1-${N}"
    HOST="${HOSTS[$((N % 6))]}"
}

SESSION='' PERSONA=''
open_session() {
    SESSION="t094-$1"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"persona\":{\"engines\":[\"$1\"]}}"
    expect 201 "$1: a session is opened, so that every case is one persona's"
    PERSONA="$(value '.persona.id // empty')"
    equal "$1: the session's persona is of that engine" "$(value '.persona.engine')" "$1"
}

# short: the answer in BODY without its long parts.
short() { jq -c '{outcome, reason, status, code, detail, missing, side_effects, capture_notes, attempts, persona: (.persona // {} | {id, engine})}' <<< "${BODY}" 2> /dev/null || head -c 800 <<< "${BODY}"; }
whole() { jq -e '.dom_html // "" | contains("ENDOFPAGE")' <<< "${BODY}" > /dev/null 2>&1; }

# closed <label> <host> <case> <v>: every print() the page made has returned,
# as it does once a person has closed the print window.
closed() {
    local called returned
    called="$(count "$2" "$3" "$4" print-called)"
    returned="$(count "$2" "$3" "$4" print-returned)"
    equal "$1: print() has returned by the end of the case (nobody is left in the print window)" \
        "${returned} of ${called}" "${called} of ${called}"
}

# --- a fetch ------------------------------------------------------------------
# a_fetch <engine> <level> <none|load> <control's seconds or ''> <control's percent or ''>
# Leaves F_TOOK and F_PCT, and ROW_* for the table.
a_fetch() {
    local e="$1" level="$2" p="$3" base="$4" base_pct="$5" label what request mid=''
    new_case "${e}"
    what="$([ "${p}" = load ] && echo 'at load' || echo 'never (control)')"
    label="${e}/fetch ${level}/${what}"
    echo "==> ${label}"
    request="{\"url\":\"http://${HOST}/page?c=${CASE}&p=${p}\",\"level\":${level},\"include\":[\"dom\"],\"session_id\":\"${SESSION}\",\"max_retries\":0,\"timeout_ms\":60000}"
    (
        CALL_LIMIT=100 call POST /v1/fetch "${request}"
        printf '%s %s' "${STATUS}" "${TOOK}" > "${OUT}/${CASE}.status"
        printf '%s' "${BODY}" > "${OUT}/${CASE}.json"
    ) &
    local waited=$((SECONDS + 60))
    if [ "${p}" = load ]; then
        while [ ! -s "${OUT}/${CASE}.status" ] && [ "$(count "${HOST}" "${CASE}" 0 print-called)" = 0 ] && [ "${SECONDS}" -lt "${waited}" ]; do sleep 1; done
        sleep 2 # nothing to wait for: whatever print() opens shows by itself
        shot "${e}" "${CASE}-mid"
        mid="${PCT}"
    fi
    wait
    read -r STATUS TOOK < "${OUT}/${CASE}.status"
    BODY="$(cat "${OUT}/${CASE}.json")"
    shot "${e}" "${CASE}-after"
    F_PCT="${PCT}" F_TOOK="${TOOK}"
    ROW_E="${e}" ROW_WAY="fetch ${level}" ROW_WHEN="${what}" ROW_SECONDS="${TOOK}"
    ROW_OUTCOME="$(value '.outcome // .code // "none"')" ROW_REASON="$(value '.reason // "-"')"
    ROW_FAILED="$([ "${STATUS}" = 200 ] && echo - || echo "HTTP ${STATUS} $(value '.detail // ""' | head -c 200 | tr '|\n' '/ ')")"
    if [ "${STATUS}" = 200 ] && [ "${ROW_OUTCOME}" != ok ]; then
        ROW_FAILED="attempts: $(value '[.attempts[] | "\(.outcome) \(.reason // "") \(.total_ms)ms"] | join(", ")' | head -c 200 | tr '|\n' '/ ')"
    fi
    note "${label}: HTTP ${STATUS} in ${TOOK} s: $(short | head -c 900)"
    note "${label}: the page told: $(told "${HOST}" "${CASE}")"

    if [ "${p}" = load ]; then
        if [ "$(count "${HOST}" "${CASE}" 0 print-called)" = 0 ]; then
            not_met "${label}: the page never said it called print(): nothing was measured"
            ROW_OUTCOME="not met (${ROW_OUTCOME})"
            return 0
        fi
        note "${label}: ${mid:-no picture} % not green while it printed"
        closed "${label}" "${HOST}" "${CASE}" 0
    fi
    equal "${label}: the fetch is answered 200, ok, without a reason" \
        "${STATUS} $(value '.outcome // .code') $(value '.reason // "-"')" "200 ok -"
    if whole; then pass "${label}: the page is whole in dom_html"; else
        fail "${label}: the page is whole in dom_html" "expected: ENDOFPAGE in dom_html"$'\n'"got: $(short)"
    fi
    check "${label}: it was ${e}, the session's persona, in one attempt" \
        "([.attempts[].engine] == [\"${e}\"]) and .persona.id == \"${PERSONA}\"" "$(short)"
    equal "${label}: the server was asked for the page once" "$(asked_page "${HOST}" "${CASE}" 0)" 1
    if [ -n "${base}" ]; then
        equal "${label}: it took no more than the control (${base} s) and 20 s" \
            "$(within "${TOOK}" "${base}" 20 && echo yes || echo "${TOOK} s")" yes
        uncovered "${label}: after the fetch" "${PCT}" "${base_pct}"
    fi
}

# next_request <engine> <label>: the same persona's next fetch, of the control
# page on the same site. Leaves NEXT for the table.
next_request() {
    local e="$1" label="$2"
    CASE="${e}-next-${N}"
    HOST="$3"
    CALL_LIMIT=100 call POST /v1/fetch "{\"url\":\"http://${HOST}/page?c=${CASE}&p=none\",\"level\":2,\"include\":[\"dom\"],\"session_id\":\"${SESSION}\",\"max_retries\":0,\"timeout_ms\":60000}"
    NEXT="$(value '.outcome // .code // "none"') $(value '.reason // ""') in ${TOOK} s"
    equal "${label}: the persona's next request is 200, ok, whole" \
        "${STATUS} $(value '.outcome // .code') $(value '.reason // "-"') $(whole && echo whole || echo not-whole)" "200 ok - whole"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ]; then note "${label}: next request: $(short | head -c 900)"; fi
    equal "${label}: the next request took no more than the control's (${NEXT_BASE} s) and 20 s" \
        "$(within "${TOOK}" "${NEXT_BASE}" 20 && echo yes || echo "${TOOK} s")" yes
    shot "${e}" "${CASE}"
    uncovered "${label}: after the next request" "${PCT}" "${NEXT_PCT}"
}

# --- a flow -------------------------------------------------------------------
action_for() {
    case "$1" in
    click) echo '{"action":"click","selector":"#ack","timeout_ms":20000}' ;;
    type) echo '{"action":"type","selector":"#note","text":"leave it here","timeout_ms":30000}' ;;
    extract) echo '{"action":"extract","include":["dom"],"timeout_ms":20000}' ;;
    screenshot) echo '{"action":"screenshot","timeout_ms":40000}' ;;
    pdf) echo '{"action":"pdf","timeout_ms":40000}' ;;
    esac
}
# file_of <artifact id> <file>
file_of() { curl --silent --max-time 60 --output "$2" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1"; }

# a_flow <engine> <none|load|button|tab|window> <steps, or ''> <title> <control's seconds or ''> <control's percent or ''>
# Leaves ROW_*, W_TOOK, W_PCT (after) and HOST.
a_flow() {
    local e="$1" p="$2" steps="$3" title="$4" base="$5" base_pct="$6"
    local label url actions view=0 first index kind id began waited items failed final file mid=''
    new_case "${e}"
    label="${e}/flow/${title}"
    echo "==> ${label}"
    url="http://${HOST}/page?c=${CASE}&p=${p}"
    actions="{\"action\":\"goto\",\"url\":\"${url}\",\"timeout_ms\":45000}"
    first=1
    case "${p}" in
    button) actions+=',{"action":"click","selector":"#print","timeout_ms":20000}' first=2 ;;
    tab) actions+=',{"action":"click","selector":"#open","timeout_ms":20000}' first=2 view=1 ;;
    window) actions+=',{"action":"click","selector":"#popup","timeout_ms":20000}' first=2 view=1 ;;
    esac
    # A person waits a moment; so the print is under way as the next step begins.
    actions+=',{"action":"wait_for","ms":3000,"timeout_ms":10000}'
    first=$((first + 1))
    for kind in ${steps}; do actions+=",$(action_for "${kind}")"; done

    ROW_E="${e}" ROW_WAY="flow" ROW_WHEN="${title}" ROW_OUTCOME=none ROW_REASON=- ROW_SECONDS=- ROW_FAILED=-
    W_TOOK='' W_PCT=''
    began="$(now_ms)"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"max_retries\":0,\"timeout_ms\":90000,\"include\":[\"dom\"],\"behavior\":{\"dwell_ms\":2000,\"typos\":false},\"actions\":[${actions}]}"
    if [ -z "${JOB}" ]; then
        fail "${label}: the flow is accepted" "HTTP ${STATUS} ${BODY}"
        ROW_FAILED="not accepted: HTTP ${STATUS}"
        return 0
    fi
    waited=$((SECONDS + 100))
    if [ "${p}" != none ] || [ -z "${base}" ]; then
        local what=print-called
        [ "${p}" != none ] || what=load
        over() {
            call GET "/v1/jobs/${JOB}"
            case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac
            return 1
        }
        while [ "$(count "${HOST}" "${CASE}" "${view}" "${what}")" = 0 ] && ! over && [ "${SECONDS}" -lt "${waited}" ]; do sleep 1; done
        sleep 2 # nothing to wait for: whatever print() opens shows by itself
        shot "${e}" "${CASE}-mid"
        mid="${PCT}"
    fi
    job_end "${JOB}" 150
    ROW_SECONDS="$(since "${began}")" W_TOOK="${ROW_SECONDS}"
    call GET "/v1/jobs/${JOB}"
    local job_body="${BODY}"
    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    sleep 2 # the flow closes the tabs its page opened
    shot "${e}" "${CASE}-after"
    W_PCT="${PCT}"
    failed="$(jq -r '[.items[] | select(.step.action != "final")] | to_entries | map(select(.value.step.ok != true)) | .[0] // empty
        | "#\(.key) \(.value.step.action): \((.value.step.error // .value.error // "not run") | tostring)"' <<< "${items}" 2> /dev/null)"
    ROW_FAILED="$(head -c 260 <<< "${failed:--}" | tr '|\n' '/ ')"
    ROW_OUTCOME="$(jq -r '.items[-1].result.outcome // .items[-1].outcome // ([.items[].outcome | values] | last) // "none"' <<< "${items}" 2> /dev/null)"
    ROW_REASON="$(jq -r '.items[-1].result.reason // ([.items[].result.reason? | values] | last) // "-"' <<< "${items}" 2> /dev/null)"
    note "${label}: job $(value .state "${job_body}") in ${ROW_SECONDS} s: $(jq -r '[.items[] | "\(.step.action)=\(.step.ok)\(if .step.duration_ms then " " + (.step.duration_ms | tostring) + "ms" else "" end)\(if .step.error then " (" + .step.error + ")" else "" end)"] | join("; ")' <<< "${items}" 2> /dev/null)"
    note "${label}: the pages told: $(told "${HOST}" "${CASE}")"

    if [ "${p}" != none ]; then
        if [ "$(count "${HOST}" "${CASE}" "${view}" print-called)" = 0 ]; then
            not_met "${label}: the page never said it called print(): nothing was measured (${failed:-no step failed})"
            ROW_OUTCOME="not met (${ROW_OUTCOME})"
            return 0
        fi
        note "${label}: ${mid:-no picture} % not green while it printed"
        closed "${label}" "${HOST}" "${CASE}" "${view}"
    fi

    if [ -z "${failed}" ] && [ "$(value .state "${job_body}")" = succeeded ]; then
        pass "${label}: the job succeeded and every step is ok"
    else
        fail "${label}: the job succeeded and every step is ok" \
            "expected: state succeeded, every step ok"$'\n'"got: state $(value .state "${job_body}"), ${failed:-no step failed}"$'\n'"$(jq -c '[.items[] | {seq, state, outcome, error, step}]' <<< "${items}" 2> /dev/null)"
    fi

    # What a step that says ok has really done.
    if [ "${p}" = button ] && [ "$(value '.items[1].step.ok' "${items}")" = true ]; then
        equal "${label}: the page heard the click on its print button once" "$(count "${HOST}" "${CASE}" 0 print-clicked)" 1
    fi
    if [ "${view}" = 1 ] && [ "$(value '.items[1].step.ok' "${items}")" = true ]; then
        check "${label}: the click names the tab it opened" '.opened_tabs // [] | any(contains("v=1"))' "$(jq -c '.items[1].step' <<< "${items}")"
    fi
    index="${first}"
    for kind in ${steps}; do
        if [ "$(value ".items[${index}].step.ok" "${items}")" = true ]; then
            case "${kind}" in
            click)
                equal "${label}: click says ok, and the page heard one click of a person" \
                    "$(record "${HOST}" | jq -r --arg c "${CASE}" '[.[] | select(.c == $c and .v == "0" and .what == "ack") | .trusted] | map(tostring) | join(",")')" true
                ;;
            type)
                equal "${label}: type says ok, and the field holds the text" \
                    "$(record "${HOST}" | jq -r --arg c "${CASE}" '[.[] | select(.c == $c and .v == "0" and .what == "input") | .value] | last // ""')" "leave it here"
                ;;
            extract | screenshot | pdf)
                id="$(value ".items[${index}].request_id // empty" "${items}")"
                if [ -z "${id}" ]; then
                    fail "${label}: the ${kind} step names a result" "$(jq -c ".items[${index}]" <<< "${items}")"
                else
                    call GET "/v1/results/${id}"
                    if [ "${kind}" = extract ]; then
                        if whole; then pass "${label}: the extract holds the whole page"; else
                            fail "${label}: the extract holds the whole page" "expected: ENDOFPAGE in dom_html"$'\n'"got: $(short)"
                        fi
                        note "${label}: the page's record in the extract: $(value '[.dom_html // "" | scan("<li[^>]*>([^<]*)</li>") | .[0]] | join(" ")')"
                    else
                        file="$(value ".artifacts.${kind} // empty")"
                        if [ -z "${file}" ]; then
                            fail "${label}: the ${kind} step's result has its file" "expected: artifacts.${kind}"$'\n'"got: $(short)"
                        else
                            file_of "${file}" "${OUT}/${CASE}-step.$([ "${kind}" = pdf ] && echo pdf || echo png)"
                            equal "${label}: the ${kind} step's result has its file" \
                                "$([ "$(wc -c < "${OUT}/${CASE}-step.$([ "${kind}" = pdf ] && echo pdf || echo png)" | tr -d ' ')" -gt 1000 ] && echo full)" full
                        fi
                    fi
                fi
                ;;
            esac
        fi
        index=$((index + 1))
    done

    # The last page.
    final="$(jq -r '.items[-1] | select(.step.action == "final") | .request_id // empty' <<< "${items}" 2> /dev/null)"
    if [ -z "${final}" ]; then
        fail "${label}: the flow has a final page" "expected: a final item that names a result"$'\n'"got: $(jq -c '.items[-1]' <<< "${items}" 2> /dev/null)"
    else
        call GET "/v1/results/${final}"
        ROW_OUTCOME="$(value '.outcome // "none"')" ROW_REASON="$(value '.reason // "-"')"
        check "${label}: the final page is ok, by ${e}, the session's persona" \
            ".outcome == \"ok\" and (.attempts | length > 0) and all(.attempts[]; .engine == \"${e}\") and .persona.id == \"${PERSONA}\"" "$(short)"
        if whole; then pass "${label}: the final page is whole"; else
            fail "${label}: the final page is whole" "expected: ENDOFPAGE in dom_html"$'\n'"got: $(short)"
        fi
    fi
    equal "${label}: the server was asked for the page once" "$(asked_page "${HOST}" "${CASE}" 0)" 1
    if [ "${view}" = 1 ]; then
        equal "${label}: and for the printable view once" "$(asked_page "${HOST}" "${CASE}" 1)" 1
    fi
    if [ -n "${base}" ]; then
        uncovered "${label}: after the flow" "${W_PCT}" "${base_pct}"
    fi
}

# printed_flow <engine> <p> <steps> <title>: a flow that prints, then the next request.
printed_flow() {
    a_flow "$1" "$2" "$3" "$4" "${FLOW_BASE}" "${FLOW_PCT}"
    local kept=("${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}")
    next_request "$1" "$1/flow/$4" "${HOST}"
    row "${kept[@]}" "${NEXT}"
}
# printed_fetch <engine> <level>
printed_fetch() {
    local base="$3" pct="$4"
    a_fetch "$1" "$2" load "${base}" "${pct}"
    local kept=("${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}")
    next_request "$1" "$1/fetch $2/at load" "${HOST}"
    row "${kept[@]}" "${NEXT}"
}
# next_flow <engine> <after what>: a flow of the control page once a group of
# cases is over, in about the control's time.
next_flow() {
    a_flow "$1" none 'click type extract' "next flow after ${2}" "${FLOW_BASE}" "${FLOW_PCT}"
    row "${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}" -
    if [ -n "${W_TOOK}" ]; then
        equal "$1: the next flow after ${2} took no more than the control (${FLOW_BASE} s) and 30 s" \
            "$(within "${W_TOOK}" "${FLOW_BASE}" 30 && echo yes || echo "${W_TOOK} s")" yes
    fi
}

# controls <engine>: a session, the page without print() by fetch 2, fetch 3 and
# a flow of every step. Leaves what the others are held against.
controls() {
    local e="$1"
    open_session "${e}"
    a_fetch "${e}" 2 none '' ''
    L2_BASE="${F_TOOK}" L2_PCT="${F_PCT}" NEXT_BASE="${F_TOOK}" NEXT_PCT="${F_PCT}"
    row "${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}" -
    a_fetch "${e}" 3 none '' ''
    L3_BASE="${F_TOOK}" L3_PCT="${F_PCT}"
    row "${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}" -
    a_flow "${e}" none 'click type extract screenshot pdf' 'never (control)' '' ''
    FLOW_BASE="${W_TOOK:-60}" FLOW_PCT="${W_PCT}"
    row "${ROW_E}" "${ROW_WAY}" "${ROW_WHEN}" "${ROW_OUTCOME}" "${ROW_REASON}" "${ROW_SECONDS}" "${ROW_FAILED}" -
}

# --- Firefox first: what fails in Chrome lands on the same sites ----------------
controls firefox
printed_fetch firefox 2 "${L2_BASE}" "${L2_PCT}"
printed_fetch firefox 3 "${L3_BASE}" "${L3_PCT}"
printed_flow firefox load 'click type extract screenshot pdf' 'at load, then every step'
printed_flow firefox button 'click type extract screenshot pdf' 'by its button, then every step'
printed_flow firefox tab 'click type extract screenshot pdf' 'in a _blank tab, then every step'
printed_flow firefox window 'click type extract screenshot pdf' 'in a window.open tab, then every step'
next_flow firefox 'all prints'

# --- Chrome -------------------------------------------------------------------
controls chromium
printed_fetch chromium 2 "${L2_BASE}" "${L2_PCT}"
printed_fetch chromium 3 "${L3_BASE}" "${L3_PCT}"
next_flow chromium 'the fetches'

# One flow for each step that follows the print ('' : only the final page).
for trigger in load button; do
    when="$([ "${trigger}" = load ] && echo 'at load' || echo 'by its button')"
    printed_flow chromium "${trigger}" '' "${when}, then the final page"
    for kind in click type extract screenshot pdf; do
        printed_flow chromium "${trigger}" "${kind}" "${when}, then ${kind}"
    done
    next_flow chromium "print ${when}"
done
printed_flow chromium tab 'click type extract screenshot pdf' 'in a _blank tab, then click first'
printed_flow chromium tab 'extract screenshot pdf click type' 'in a _blank tab, then extract first'
printed_flow chromium window 'click type extract screenshot pdf' 'in a window.open tab, then click first'
next_flow chromium 'print in a tab'

# --- what came of it ------------------------------------------------------------
for e in chromium firefox; do
    note "browser-${e}: restarted $(restarts "browser-${e}") time(s); its warnings and errors: $(klog "browser-${e}" | grep -E '"level":"(WARN|ERROR|FATAL)"' | jq -r -R 'fromjson? | .fields.message // .msg' 2> /dev/null | sort | uniq -c | tr '\n' ';' | head -c 1500)"
done
echo
echo '| engine | way | prints | outcome | reason | seconds | step that failed, with what | the next request |'
echo '|---|---|---|---|---|---|---|---|'
printf '%s\n' "${ROWS[@]}"
echo
finish
