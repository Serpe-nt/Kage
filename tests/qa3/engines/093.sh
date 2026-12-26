#!/usr/bin/env bash
# try: an English shop seen by a German persona: do clicks and typing under Chrome's Translate bubble reach the page, in both engines
# limit: 60m
set -uo pipefail
source "${QA3}/lib.sh"

up KAGE__SCHEDULER__CONTEXT_IDLE=45s || exit 3

# --- the shop ---------------------------------------------------------------
# /shop?l=en|de&k=KEY[&notr=1]: the same English page, only <html lang> differs.
# The page says what it hears to the server (/heard) and into <pre id="record">.
# It does nothing with a flow until the try opens a gate (/release): then it
# may move one control to the place the try names (where the picture of the
# display shows Chrome's bubble) and adds #go<n>, which the flow waits for.
# The page has no neutral colour (no white, grey or black), so a wide block of
# such pixels in a picture is something that lies over the page.
cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';
const log = [];
const gates = {};

function client() {
  const me = document.currentScript.dataset;
  const k = me.k;
  const record = document.getElementById('record');
  let n = 0;
  const say = (what) => {
    n += 1;
    record.textContent += n + ' ' + Math.round(performance.now()) + ' ' + what + '\n';
    fetch('/heard?k=' + k + '&n=' + n, { method: 'POST', body: what, keepalive: true }).catch(() => {});
  };
  const state = () =>
    'state inner=' + innerWidth + 'x' + innerHeight + ' outer=' + outerWidth + 'x' + outerHeight +
    ' at=' + screenX + ',' + screenY + ' dpr=' + devicePixelRatio +
    ' focus=' + document.hasFocus() + ' vis=' + document.visibilityState;
  let last = state();
  say(last);
  setInterval(() => {
    const now = state();
    if (now !== last) say((last = now));
  }, 250);
  addEventListener('resize', () => say('event resize ' + innerWidth + 'x' + innerHeight));
  addEventListener('focus', () => say('event focus'));
  addEventListener('blur', () => say('event blur'));
  document.addEventListener('visibilitychange', () => say('event visibilitychange ' + document.visibilityState));
  const name = (node) => (node.closest && node.closest('[id]') ? node.closest('[id]').id : node.nodeName);
  document.addEventListener('pointerdown', (e) => say('down ' + name(e.target)), true);
  document.addEventListener('click', (e) => say('click ' + name(e.target) + ' ' + Math.round(e.clientX) + ',' + Math.round(e.clientY)), true);
  document.addEventListener('keydown', (e) => say('key ' + e.key), true);
  const q = document.getElementById('q');
  q.addEventListener('input', () => say('value ' + q.value));
  document.getElementById('search').addEventListener('submit', (e) => {
    e.preventDefault();
    say('submit');
  });
  const aim = (id, x, y) => {
    const el = document.getElementById(id);
    el.classList.add('aimed');
    const cx = x / devicePixelRatio;
    const cy = y / devicePixelRatio;
    for (const other of document.querySelectorAll('.aimed')) {
      if (other !== el) {
        other.classList.remove('aimed');
        other.style.left = '';
        other.style.top = '';
      }
    }
    el.style.left = Math.round(Math.max(0, Math.min(innerWidth - el.offsetWidth, cx - el.offsetWidth / 2))) + 'px';
    el.style.top = Math.round(Math.max(0, Math.min(innerHeight - el.offsetHeight, cy - el.offsetHeight / 2))) + 'px';
    const r = el.getBoundingClientRect();
    say('rect ' + id + ' ' + [r.left, r.top, r.width, r.height].map(Math.round).join(' ') + ' ' + devicePixelRatio);
  };
  let done = 0;
  const gate = async () => {
    const list = await fetch('/gate?k=' + k).then((r) => r.json()).catch(() => []);
    for (; done < list.length; done++) {
      const g = list[done];
      if (g.what) aim(g.what, g.x, g.y);
      const line = document.createElement('p');
      line.id = 'go' + g.n;
      line.textContent = 'More below.';
      document.getElementById('notes').append(line);
      say('open ' + g.n);
    }
    setTimeout(gate, 400);
  };
  requestAnimationFrame(() => requestAnimationFrame(() => say('ready')));
  gate();
}

const prose = [
  'We have been making reading lamps in a small workshop behind the old bakery for more than twenty years. Each lamp is put together by hand, tested for a full evening and packed with a spare bulb, because we think that nobody should have to sit in the dark while waiting for the post.',
  'This autumn there are three new shades in the window. The first is a warm yellow that suits a kitchen table, the second is a deep green for a study, and the third is a soft orange which our neighbours say makes every room look as if somebody has just lit the fire.',
  'Orders placed before Thursday usually leave the workshop on Friday morning. If something arrives broken or simply does not look right in your house, write to us within thirty days and we will send another one or give you your money back without any argument.',
  'You are always welcome to visit us. The kettle is usually on, the dog is friendly, and you can try every switch before you decide which lamp you would like to take home with you.',
];
const page = (lang, k, notr) => `<!doctype html>
<html lang="${lang}"><head><meta charset="utf-8">${notr ? '<meta name="google" content="notranslate">' : ''}
<title>Willow Lane Lamps - reading lamps made by hand</title><link rel="stylesheet" href="/style.css"></head><body>
<header><button type="button" id="left">All lamps</button>
<nav id="tools"><form id="search" autocomplete="off"><input id="q" name="q" type="text" autocomplete="off" aria-label="Search the shop"></form>
<button type="button" id="login">Sign in</button><button type="button" id="cart">Basket (0)</button></nav></header>
<main><h1>Good light for long evenings</h1>${prose.map((p) => `<p>${p}</p>`).join('')}<div id="notes"></div></main>
<pre id="record" hidden></pre><script src="/shop.js" data-k="${k}"></script></body></html>`;

const style = `
html { background: #2e7d5b }
body { margin: 0; color: #f0e0a0; font: 15px/1.45 sans-serif }
header { height: 72px }
#left { position: absolute; left: 24px; top: 14px; width: 130px; height: 44px }
#tools { position: absolute; left: 50%; right: 0; top: 14px; display: flex; gap: 10px; padding-right: 10px }
#search { flex: 2; margin: 0 }
#q { box-sizing: border-box; width: 100%; height: 44px; border: 0; padding: 0 10px; background: #c8e0b0; color: #1d3a00; font: inherit }
button { flex: 1; height: 44px; border: 0; background: #ffcc33; color: #3a2a00; font: inherit }
.aimed { position: fixed; z-index: 10; margin: 0 }
button.aimed { width: 130px }
#q.aimed { width: 200px }
:focus-visible { outline: 2px solid #ff9900 }
main { width: 42%; padding: 0 0 0 24px }
h1 { font-size: 22px; margin: 6px 0 }
p { margin: 8px 0 }
`;

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const send = (type, body) => {
        res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
        res.end(body);
      };
      const k = (url.searchParams.get('k') ?? '').replace(/[^a-z0-9-]/g, '');
      if (url.pathname === '/shop') {
        const lang = url.searchParams.get('l') === 'de' ? 'de' : 'en';
        log.push({ k, n: 0, t: Date.now(), what: 'served' });
        return send('text/html; charset=utf-8', page(lang, k, url.searchParams.has('notr')));
      }
      if (url.pathname === '/shop.js') return send('text/javascript', `(${client.toString()})();`);
      if (url.pathname === '/style.css') return send('text/css', style);
      if (url.pathname === '/heard') {
        log.push({ k, n: Number(url.searchParams.get('n')), t: Date.now(), what: Buffer.concat(chunks).toString('utf8').slice(0, 300) });
        return send('text/plain', 'ok');
      }
      if (url.pathname === '/gate') return send('application/json', JSON.stringify(gates[k] ?? []));
      if (url.pathname === '/release') {
        (gates[k] ??= []).push({
          n: Number(url.searchParams.get('n')),
          what: url.searchParams.get('what') ?? '',
          x: Number(url.searchParams.get('x') ?? 0),
          y: Number(url.searchParams.get('y') ?? 0),
        });
        return send('text/plain', 'released');
      }
      if (url.pathname === '/record') return send('application/json', JSON.stringify(log));
      res.writeHead(204).end();
    });
  })
  .listen(80, () => console.log('listening'));
EOF
serve try-a.test "${OUT}/site.mjs" || exit 3
SITE_A=http://try-a.test

# --- pictures -----------------------------------------------------------------
# Run by the sidecar's own node. Without B64: the whole X screen of the display
# named last, as PNG on stdout. With B64 (a page's own screenshot): that PNG is
# read. On stderr (or stdout with B64) one line:
#   y0= x0= width= green= box=X Y W H | none | unknown
# box: the block of neutral pixels (white, grey, black: runs of 120 and more, 12
# rows and more) in the upper 400 rows of the page area, from the page's top
# left corner. The page has no such colour: that block lies over it.
cat > "${OUT}/shot.cjs" << 'EOF'
const zlib = require('node:zlib');
function isGreen(c) {
  return Math.abs(c[0] - 46) < 9 && Math.abs(c[1] - 125) < 9 && Math.abs(c[2] - 91) < 9;
}
function block(at, height, y0, x0, x1) {
  let rows = 0;
  let left = 1e9;
  let right = -1;
  let top = -1;
  let bottom = -1;
  for (let y = y0; y < Math.min(height, y0 + 400); y++) {
    let run = 0;
    let found = false;
    for (let x = x0; x <= x1 + 1; x++) {
      let neutral = false;
      if (x <= x1) {
        const c = at(x, y);
        neutral = Math.max(c[0], c[1], c[2]) - Math.min(c[0], c[1], c[2]) < 12;
      }
      if (neutral) {
        run++;
        continue;
      }
      if (run >= 120) {
        found = true;
        left = Math.min(left, x - run);
        right = Math.max(right, x - 1);
      }
      run = 0;
    }
    if (found) {
      rows++;
      if (top < 0) top = y;
      bottom = y;
    }
  }
  return rows >= 12 ? `${left - x0} ${top - y0} ${right - left + 1} ${bottom - top + 1}` : 'none';
}
function measure(at, width, height) {
  let y0 = -1;
  for (let y = 0; y + 20 < height && y0 < 0; y++) if (isGreen(at(5, y)) && isGreen(at(5, y + 20))) y0 = y;
  if (y0 < 0) return 'y0=-1 x0=-1 width=0 green=0 box=unknown';
  let x0 = 0;
  while (x0 < width - 1 && !isGreen(at(x0, y0 + 2))) x0++;
  let x1 = width - 1;
  const low = Math.min(height - 1, y0 + 450);
  while (x1 > x0 && !isGreen(at(x1, low))) x1--;
  return `y0=${y0} x0=${x0} width=${x1 - x0 + 1} green=1 box=${block(at, height, y0, x0, x1)}`;
}
function fromPng(data) {
  let width = 0;
  let height = 0;
  let step = 0;
  const idat = [];
  for (let at = 8; at < data.length; ) {
    const length = data.readUInt32BE(at);
    const type = data.toString('latin1', at + 4, at + 8);
    const body = data.subarray(at + 8, at + 8 + length);
    if (type === 'IHDR') {
      width = body.readUInt32BE(0);
      height = body.readUInt32BE(4);
      if (body[8] !== 8 || (body[9] !== 2 && body[9] !== 6) || body[12] !== 0) return 'not a plain 8 bit RGB(A) PNG';
      step = body[9] === 2 ? 3 : 4;
    }
    if (type === 'IDAT') idat.push(body);
    at += length + 12;
  }
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const line = width * step;
  const out = Buffer.alloc(height * line);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (line + 1)];
    for (let i = 0; i < line; i++) {
      const a = i >= step ? out[y * line + i - step] : 0;
      const b = y > 0 ? out[(y - 1) * line + i] : 0;
      const c = y > 0 && i >= step ? out[(y - 1) * line + i - step] : 0;
      let add = 0;
      if (filter === 1) add = a;
      else if (filter === 2) add = b;
      else if (filter === 3) add = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        add = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      out[y * line + i] = (raw[y * (line + 1) + 1 + i] + add) & 255;
    }
  }
  const at = (x, y) => [out[y * line + x * step], out[y * line + x * step + 1], out[y * line + x * step + 2]];
  return measure(at, width, height);
}
function fromDisplay() {
  const net = require('node:net');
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
    const at = (x, y) => {
      const i = (y * width + x) * 4;
      return [pixels[i + 2], pixels[i + 1], pixels[i]];
    };
    const rows = Buffer.alloc(height * (width * 3 + 1));
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const i = (y * width + x) * 4;
        const o = y * (width * 3 + 1) + 1 + x * 3;
        rows[o] = pixels[i + 2];
        rows[o + 1] = pixels[i + 1];
        rows[o + 2] = pixels[i];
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
    process.stderr.write(measure(at, width, height) + '\n');
    process.stdout.write(png, () => process.exit(0));
  }
}
if (globalThis.B64) console.log(fromPng(Buffer.from(globalThis.B64, 'base64')));
else fromDisplay();
EOF

# --- the site's record ------------------------------------------------------
record() { get "${SITE_A}/record"; }
# said <key> <regex>: how often the page of that visit said something like it.
said() { record | jq --arg k "$1" --arg r "$2" '[.[] | select(.k == $k and (.what | test($r)))] | length' 2> /dev/null; }
# first_said <key> <regex>: what it said the first time.
first_said() { record | jq -r --arg k "$1" --arg r "$2" '[.[] | select(.k == $k and (.what | test($r)))] | sort_by(.n) | .[0].what // ""' 2> /dev/null; }
last_said() { record | jq -r --arg k "$1" --arg r "$2" '[.[] | select(.k == $k and (.what | test($r)))] | sort_by(.n) | last | .what // ""' 2> /dev/null; }
# page_log <key>: all of it, "ms-after-served what", in the page's order.
page_log() {
    record | jq -r --arg k "$1" '([.[] | select(.k == $k and .what == "served")][0].t // 0) as $s
        | [.[] | select(.k == $k and .what != "served")] | sort_by(.n) | map("+\(.t - $s) \(.what)") | join("; ")' 2> /dev/null
}
# noticed <key>: only what a page could tell a bubble by.
noticed() {
    record | jq -r --arg k "$1" '([.[] | select(.k == $k and .what == "served")][0].t // 0) as $s
        | [.[] | select(.k == $k and (.what | test("^(state|event) ")))] | sort_by(.n) | map("+\(.t - $s) \(.what)") | join("; ")' 2> /dev/null
}

# --- inside the sidecar's container, seen from outside ----------------------
procs() { docker top "$(_container "browser-$1")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
browsers() { procs "$1" | grep -E '/opt/(google/chrome|camoufox)/|Xvfb'; }
mains() { procs "$1" | grep -E -- '(--user-data-dir=|-profile )/var/lib/kage/personas/' | grep -v -E -- '--type=|-contentproc'; }
display_names() { procs "$1" | awk '$4 ~ /(^|\/)Xvfb$/ { print $5 }'; }
gone_within() {
    local end=$((SECONDS + $1))
    shift
    while [ -n "$("$@")" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}

# look <engine> <name>: OUT/<engine>-<name>.png; leaves BOX ("X Y W H", none or
# unknown) and WIDTH (of the page area, display pixels).
look() {
    local e="$1" file="${OUT}/$1-$2.png" names
    BOX=unknown WIDTH=''
    names="$(display_names "${e}")"
    if [ "$(wc -w <<< "${names}" | tr -d ' ')" != 1 ]; then note "${e}: no picture $2: not one display but '${names}'"; return 1; fi
    if ! docker exec -i "$(_container "browser-${e}")" node - "${names}" < "${OUT}/shot.cjs" > "${file}" 2> "${OUT}/.shot"; then
        note "${e}: no picture $2: $(head -c 400 "${OUT}/.shot")"
        rm -f "${file}"
        return 1
    fi
    BOX="$(sed -n 's/^.*box=//p' "${OUT}/.shot" | tail -n 1)"
    WIDTH="$(sed -n 's/^.*width=\([0-9]*\).*/\1/p' "${OUT}/.shot" | tail -n 1)"
}
# series <engine> <key> <seconds> <name>: a picture a second; prints when the
# block over the page came, went or moved, in ms after the server sent the page.
# A picture like the one before it is not kept.
series() {
    local e="$1" k="$2" end=$((SECONDS + $3)) name="$4" served prior='' line='' i=0 begun now
    served="$(record | jq --arg k "${k}" '[.[] | select(.k == $k and .what == "served")][0].t // 0')"
    LAST_AT=''
    while [ "${SECONDS}" -lt "${end}" ]; do
        begun="$(date +%s%3N)"
        i=$((i + 1))
        if look "${e}" "${name}-${i}"; then
            now=$((begun - served))
            if [ "${BOX}" != "${prior}" ]; then
                line="${line} +${now}ms:[${BOX}]"
                prior="${BOX}"
            else
                rm -f "${OUT}/${e}-${name}-${i}.png"
            fi
            LAST_AT="${now}"
        fi
        sleep 0.7
    done
    note "${e}: ${name}: over the page, from the picture at each change (ms after the page was sent, last picture +${LAST_AT:-?}ms):${line}"
}

over() {
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac
    return 1
}
# came <key> <seconds>: waits until that page is ready or the job is over.
came() {
    local end=$((SECONDS + $2))
    while [ "${SECONDS}" -lt "${end}" ]; do
        [ "$(said "$1" '^ready$')" -ge 1 ] && return 0
        over && break
        sleep 1
    done
    [ "$(said "$1" '^ready$')" -ge 1 ]
}
release() { get "${SITE_A}/release?k=$1&n=$2&what=${3:-}&x=${4:-0}&y=${5:-0}" > /dev/null; }

# open_session <engine>
open_session() {
    SESSION="try093-$1"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"$1\"]}}"
    must expect 201 "$1: a session is opened, so that every visit is the same persona's"
    equal "$1: the session's persona is of that engine" "$(value .persona.engine)" "$1"
}
# start <engine> <actions json>: leaves JOB.
start() {
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"timeout_ms\":290000,\"max_retries\":0,\"behavior\":{\"typos\":false,\"dwell_ms\":1000},\"actions\":$2}"
}
# finished <engine> <label>: the job's end; leaves ITEMS; says who did it.
finished() {
    local e="$1"
    job_end "${JOB}" 300
    call GET "/v1/jobs/${JOB}/items?limit=100"
    ITEMS="${BODY}"
    check "${e} $2: it was ${e} that did it, at every attempt" \
        "[.items[].result.attempts[]?.engine] | length > 0 and all(. == \"${e}\")" "${ITEMS}"
    check "${e} $2: by a German persona" \
        "[.items[].result.persona.country? // empty] | length > 0 and all(. == \"DE\")" "${ITEMS}"
    note "${e} $2: steps: $(value '[.items[] | select(.step.action != "final") | "\(.step.action)=\(.step.ok) \(.step.duration_ms)ms \(.step.error // "")"] | join("; ")' "${ITEMS}")"
}

# own_record: the page's own record, from the document of the flow's last item
# (its result, not the items' answer, has it): one "what" a line.
own_record() {
    local id
    id="$(value '.items[-1].request_id // empty' "${ITEMS}")"
    [ -n "${id}" ] || return 0
    call GET "/v1/results/${id}"
    value '.dom_html // "" | [scan("<pre id=\"record\"[^>]*>([^<]*)</pre>")] | .[0][0] // ""' | sed -n 's/^[0-9]* [0-9]* //p'
}

# covered <box> <rect line>: does the block lie over the control? yes|part|no
covered() {
    awk -v b="$1" -v r="$2" 'BEGIN {
        if (split(b, B, " ") != 4) { print "no"; exit }
        if (split(r, R, " ") != 7) { print "?"; exit }
        d = R[7]; l = R[3] * d; t = R[4] * d; rr = l + R[5] * d; bb = t + R[6] * d
        br = B[1] + B[3]; bt = B[2] + B[4]
        if (l >= B[1] - 2 && t >= B[2] - 2 && rr <= br + 2 && bb <= bt + 2) print "yes"
        else if (l < br && rr > B[1] && t < bt && bb > B[2]) print "part"
        else print "no"
    }'
}

: > "${OUT}/table.tsv"
declare -A LASTBOX=()

# visit <engine> <number> <page: en|de|notr> <kind> <input ...>
# An input is click:login, click:cart, click:left, type:q or press:KEY. The
# flow: the page; for each input a wait for its gate, then the input; a last
# gate; extract. A picture before and after each input. kind: the label.
visit() {
    local e="$1" v="$2" lang="$3" kind="$4"
    shift 4
    local inputs=("$@") count="$#" tag="v${v}-${lang}" k="${e}-v${v}-${lang}" query i actions input action target
    local before=() after=() rects=() heard=() patterns=() x y cx cy bx by bw bh end pattern
    local label="${e} visit ${v} (${lang}, ${kind})" failed_before="${_failed}" theirs by_server by_page
    echo "==> ${label}: ${inputs[*]}"
    case "${lang}" in
    notr) query="l=en&notr=1&k=${k}" ;;
    *) query="l=${lang}&k=${k}" ;;
    esac
    actions="$(jq -cn --arg url "${SITE_A}/shop?${query}" --arg inputs "${inputs[*]}" '
        ($inputs | split(" ")) as $all
        | [{action: "goto", url: $url}]
        + ([range(0; $all | length) as $i
            | ($all[$i] | split(":")) as [$a, $t]
            | {action: "wait_for", selector: "#go\($i + 1)", timeout_ms: 90000},
              (if $a == "press" then {action: "press", key: $t}
               elif $a == "type" then {action: "type", selector: "#\($t)", text: "lamp"}
               else {action: "click", selector: "#\($t)"} end + {timeout_ms: 15000})])
        + [{action: "wait_for", selector: "#go\(($all | length) + 1)", timeout_ms: 90000},
           {action: "extract", include: ["dom"]}]')"
    start "${e}" "${actions}"
    if [ -z "${JOB}" ]; then fail "${label}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return; fi
    if ! came "${k}" 100; then
        call GET "/v1/jobs/${JOB}/items?limit=100"
        fail "${label}: the page came" "${BODY}"
        return
    fi
    note "${label}: browser process $(mains "${e}" | awk '{ print $1 }' | tr '\n' ' ')"
    series "${e}" "${k}" 8 "${tag}-load"

    for ((i = 1; i <= count; i++)); do
        input="${inputs[i - 1]}"
        action="${input%%:*}" target="${input#*:}"
        look "${e}" "${tag}-s${i}-before"
        before[i]="${BOX}"
        [ "$(wc -w <<< "${BOX}")" = 4 ] && LASTBOX[$e]="${BOX}"
        # Where the control goes: the middle of the block seen now, else of the
        # one seen last, else where try 081 had it (near the top right).
        x=0 y=0 cx=''
        if [ "${action}" != press ] && [ "${target}" != left ]; then
            cx="${BOX}"
            [ "$(wc -w <<< "${cx}")" = 4 ] || cx="${LASTBOX[$e]:-}"
            if [ "$(wc -w <<< "${cx}")" = 4 ]; then
                read -r bx by bw bh <<< "${cx}"
                x=$((bx + bw / 2)) y=$((by + bh / 2))
            else
                x=$((${WIDTH:-1900} - 450)) y=44
            fi
            release "${k}" "${i}" "${target}" "${x}" "${y}"
        else
            release "${k}" "${i}"
        fi
        case "${action}" in
        click) pattern="^click ${target} " ;;
        type) pattern='^value lamp$' ;;
        press) pattern="^key ${target}\$" ;;
        esac
        patterns[i]="${pattern}"
        # Until the page heard it, the job is over, or the step's time is past.
        end=$((SECONDS + 25))
        while [ "${SECONDS}" -lt "${end}" ]; do
            [ "$(said "${k}" "${pattern}")" -ge 1 ] && break
            over && break
            sleep 1
        done
        sleep 1.5
        look "${e}" "${tag}-s${i}-after"
        after[i]="${BOX}"
        [ "$(wc -w <<< "${BOX}")" = 4 ] && LASTBOX[$e]="${BOX}"
        heard[i]=no
        [ "$(said "${k}" "${pattern}")" -ge 1 ] && heard[i]=yes
        rects[i]="$(last_said "${k}" "^rect ${target} ")"
        if over; then break; fi
    done
    release "${k}" "$((count + 1))"
    finished "${e}" "visit ${v}"
    theirs="$(own_record)"
    [ -n "${theirs}" ] || note "${label}: the flow's last document has no record of the page's: only the server's is judged"

    local ok cover shown value
    for ((i = 1; i <= count; i++)); do
        input="${inputs[i - 1]}"
        action="${input%%:*}" target="${input#*:}"
        ok="$(value ".items[$((2 * i))].step.ok" "${ITEMS}")"
        if [ -z "${heard[i]:-}" ] || { [ "${ok}" != true ] && [ "${ok}" != false ]; }; then
            skip "${label}: ${input}: the step did not run (the flow had ended before it)"
            printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "${e}" "${lang}" "${v}" "${input}" "not run" "-" "-" "-" >> "${OUT}/table.tsv"
            continue
        fi
        # Two witnesses, asked now that the job is over: what reached the server
        # and what the page wrote into itself. Either one counts as heard.
        by_server=no by_page=no
        [ "$(said "${k}" "${patterns[i]}")" -ge 1 ] && by_server=yes
        grep -q -E -- "${patterns[i]}" <<< "${theirs}" && by_page=yes
        heard[i]=no
        if [ "${by_server}" = yes ] || [ "${by_page}" = yes ]; then heard[i]=yes; fi
        if [ -n "${theirs}" ] && [ "${by_server}" != "${by_page}" ]; then
            note "${label}: ${input}: the records differ: the server has it: ${by_server}, the page's own: ${by_page}"
        fi
        if [ "$(said "${k}" "^open ${i}\$")" -lt 1 ] && ! grep -q -x "open ${i}" <<< "${theirs}"; then
            fail "${label}: ${input}: a record shows that the page opened the gate of this input, so that 'not heard' can be told" \
                "server: $(page_log "${k}" | head -c 1200)"$'\n'"page: $(head -c 1200 <<< "${theirs}")"
            continue
        fi
        cover="-"
        [ "${action}" != press ] && [ "${target}" != left ] && cover="$(covered "${before[i]}" "${rects[i]}")"
        value=''
        [ "${action}" = type ] && value="$(last_said "${k}" '^value ')"
        shown="${label}: ${input} (input ${i} of the flow; block before [${before[i]}], after [${after[i]:-}], control '${rects[i]}', under it: ${cover})"
        printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "${e}" "${lang}" "${v}" "${input}" "${ok}" "${heard[i]}" \
            "${before[i]} (control under it: ${cover})" "${after[i]:-}" >> "${OUT}/table.tsv"
        if [ "${e}" = chromium ] && [ "${lang}" = en ] && [ "${cover}" = yes ]; then CHROME_COVERED=$((CHROME_COVERED + 1)); fi
        # Escape may be for the bubble, as it would be of a person's: only told.
        if [ "${input}" = press:Escape ]; then
            note "${shown}: step.ok=${ok}, the page heard the Escape: ${heard[i]}"
            continue
        fi
        if [ "${heard[i]}" = yes ]; then
            pass "${shown}: the page heard it"
        else
            fail "${shown}: the page heard it" "expected: the page hears the ${action}"$'\n'"got: it did not${value:+ (the field holds '${value#value }')}; step.ok=${ok}; pictures ${e}-${tag}-s${i}-before.png and -after.png"
        fi
        if { [ "${ok}" = true ] && [ "${heard[i]}" = yes ]; } || { [ "${ok}" = false ] && [ "${heard[i]}" = no ]; }; then
            pass "${shown}: the step's ok says the same"
        else
            fail "${shown}: the step's ok says the same" "expected: step.ok=$([ "${heard[i]}" = yes ] && echo true || echo false)"$'\n'"got: step.ok=${ok} $(value ".items[$((2 * i))].step.error // \"\"" "${ITEMS}")"
        fi
    done
    note "${label}: what a page could notice: $(noticed "${k}" | head -c 1500)"
    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "${label}: the page's record (server): $(page_log "${k}" | head -c 3000)"
        note "${label}: the page's record (its own document): $(tr '\n' ';' <<< "${theirs}" | head -c 3000)"
        note "${label}: the answer: $(jq -c '[.items[] | {step, outcome, error}]' <<< "${ITEMS}" | head -c 2500)"
    fi
}

# watch <engine> <number>: no input at all. The first page is looked at for 25 s
# (when does the block come, does it go by itself), then a second page in the
# same tab for 12 s (each page, or the first only).
watch() {
    local e="$1" v="$2" k1="$1-w1" k2="$1-w2"
    echo "==> ${e} visit ${v}: watching, no input"
    start "${e}" "[{\"action\":\"goto\",\"url\":\"${SITE_A}/shop?l=en&k=${k1}\"},
        {\"action\":\"wait_for\",\"selector\":\"#go1\",\"timeout_ms\":90000},
        {\"action\":\"goto\",\"url\":\"${SITE_A}/shop?l=en&k=${k2}\"},
        {\"action\":\"wait_for\",\"selector\":\"#go1\",\"timeout_ms\":90000},
        {\"action\":\"extract\",\"include\":[\"dom\"]}]"
    if [ -z "${JOB}" ]; then fail "${e} visit ${v}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return; fi
    if came "${k1}" 100; then
        series "${e}" "${k1}" 25 "v${v}-watch-page1"
    else
        fail "${e} visit ${v}: the first page came" "${BODY}"
    fi
    release "${k1}" 1
    if came "${k2}" 100; then
        series "${e}" "${k2}" 12 "v${v}-watch-page2"
    else
        fail "${e} visit ${v}: the second page came" "${BODY}"
    fi
    release "${k2}" 1
    finished "${e}" "visit ${v}"
    check "${e} visit ${v}: the watching flow ran to its end" '.items[4].step.ok == true' "${ITEMS}"
    note "${e} visit ${v}: page 1 could notice: $(noticed "${k1}" | head -c 1500)"
    note "${e} visit ${v}: page 2 could notice: $(noticed "${k2}" | head -c 1500)"
}

# plain <engine> <page: en|de>: a level 3 fetch: pictures of the display while
# it runs, then what its own screenshot holds.
plain() {
    local e="$1" lang="$2" k="$1-fetch-$2" id size seen result
    echo "==> ${e}: a plain level 3 fetch (${lang})"
    (
        call POST /v1/fetch "{\"url\":\"${SITE_A}/shop?l=${lang}&k=${k}\",\"level\":3,\"session_id\":\"${SESSION}\",\"include\":[\"dom\",\"screenshot\"],\"screenshot\":{\"full_page\":false,\"format\":\"png\"},\"behavior\":{\"dwell_ms\":12000},\"timeout_ms\":120000}"
        printf '%s' "${STATUS}" > "${OUT}/${k}.status"
        printf '%s' "${BODY}" > "${OUT}/${k}.json"
    ) &
    local under_way=$!
    local end=$((SECONDS + 100))
    while [ "${SECONDS}" -lt "${end}" ] && [ "$(said "${k}" '^ready$')" -lt 1 ] && kill -0 "${under_way}" 2> /dev/null; do sleep 1; done
    if [ "$(said "${k}" '^ready$')" -ge 1 ]; then series "${e}" "${k}" 9 "fetch-${lang}"; fi
    wait "${under_way}"
    STATUS="$(cat "${OUT}/${k}.status" 2> /dev/null)" BODY="$(cat "${OUT}/${k}.json" 2> /dev/null)"
    result="$(jq -c '{outcome, reason, artifacts, missing, capture_notes, behavior, engines: [.attempts[]?.engine]}' <<< "${BODY}" 2> /dev/null)"
    equal "${e} fetch (${lang}): the page came, fetched by ${e}" \
        "${STATUS} $(value '.outcome') $(value '[.attempts[].engine] | unique | join(",")')" "200 ok ${e}"
    note "${e} fetch (${lang}): what a page could notice: $(noticed "${k}" | head -c 1200)"
    id="$(value '.artifacts.screenshot // empty')"
    if [ -z "${id}" ]; then fail "${e} fetch (${lang}): there is a screenshot" "${result}"; return; fi
    curl --silent --max-time 60 --output "${OUT}/${k}.png" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}"
    size="$(wc -c < "${OUT}/${k}.png" | tr -d ' ')"
    seen="$({ printf 'globalThis.B64="'; base64 -w0 "${OUT}/${k}.png"; printf '";\n'; cat "${OUT}/shot.cjs"; } |
        docker exec -i "$(_container "browser-${e}")" node - 2>&1)"
    equal "${e} fetch (${lang}): the page's own screenshot shows the page and nothing over it (${size} bytes, ${k}.png)" \
        "$(sed -n 's/^.*\(green=.*\)$/\1/p' <<< "${seen}" | grep . || head -c 400 <<< "${seen}")" "green=1 box=none"
}

# --- one engine ---------------------------------------------------------------
# The visits of one persona, in this order; 1, 3, 5, 6 and 7 are the five with
# an input where the block is (or was).
one() {
    local e="$1" before_de
    echo "==> ${e}"
    must until_true 150 "${e}: no browser and no display runs before the try" gone_within 0 browsers "${e}"
    open_session "${e}"
    visit "${e}" 1 en "first visit, click first" click:login type:q click:cart click:left
    watch "${e}" 2
    visit "${e}" 3 en "type first" type:q click:login click:cart click:left
    visit "${e}" 4 en "keys" press:x press:Escape press:y click:left
    visit "${e}" 5 en "a click elsewhere first" click:left click:login type:q click:cart
    visit "${e}" 6 en "click first" click:login click:cart type:q click:left
    # One later visit in a browser started anew on the same profile.
    if gone_within 150 browsers "${e}"; then
        note "${e}: the idle browser was closed: visit 7 starts one anew"
    else
        note "${e}: the idle browser was not closed within 150 s: visit 7 runs in the same one"
    fi
    visit "${e}" 7 en "type first, after the browser was closed" type:q click:cart click:login click:left
    visit "${e}" 8 de "control, click first" click:login type:q click:cart click:left
    visit "${e}" 9 de "control, type first" type:q click:login click:cart click:left
    plain "${e}" en
    plain "${e}" de
    # A page with no offer to translate, if the German one had something over it too.
    before_de="$(awk -F '\t' -v e="${e}" '$1 == e && $2 == "de" && $7 ~ /^[0-9]/' "${OUT}/table.tsv" | wc -l | tr -d ' ')"
    if [ "${before_de}" -gt 0 ]; then
        note "${e}: the German page had a block over it ${before_de} times: now the same page with notranslate"
        visit "${e}" 10 notr "control without an offer" click:login type:q click:cart click:left
    fi
}

CHROME_COVERED=0
one chromium
one firefox

echo "==> the table"
{
    printf 'engine\tpage\tvisit\telement\tstep ok\theard\tblock before\tblock after\n'
    cat "${OUT}/table.tsv"
} | awk -F '\t' '{ printf "%-8s | %-4s | %-5s | %-12s | %-7s | %-5s | %-40s | %s\n", $1, $2, $3, $4, $5, $6, $7, $8 }'
note "a block is X Y WIDTH HEIGHT in display pixels from the page's top left corner"
if [ "${CHROME_COVERED}" -eq 0 ]; then
    not_met "chromium: nothing lay over a control of the English page, so the try's question was not asked"
else
    note "chromium, English page: ${CHROME_COVERED} inputs were made with a block over the control"
fi
finish
