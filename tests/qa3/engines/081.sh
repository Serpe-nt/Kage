#!/usr/bin/env bash
# try: the browser killed while a flow that only reads loads a page and while it makes a PDF; the second run's result, the next Chrome's window, its keys, what is left
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# Kage closes an idle browser after 45 s (not 5 min), so that "nothing is left
# once all is closed" can be asked within the try.
up KAGE__SCHEDULER__CONTEXT_IDLE=45s || exit 3

# --- the site ---------------------------------------------------------------
# /desk and the second reading of /slow look alike: plain green, words on the
# left, a button in the top right corner, where Chrome hangs its bubbles. Both
# hold the flow until the try lets them go (#go). The first reading of /slow is
# never answered. The first copy of /article is busy for 8 s in "beforeprint",
# so that its print is under way long enough to be hit.
cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';
const log = [];
const released = new Set();
const held = [];
const count = {};
const next = (what) => (count[what] = (count[what] ?? 0) + 1);
const head = (title) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/style.css"></head><body>`;
const desk = (e, key, reading) => `${head('The desk')}<main><h1>The desk</h1>
<p>A quiet desk with room for one short note.</p>${reading}
<form method="post" action="/send?e=${e}"><label for="note">Your note</label>
<input id="note" name="note" type="text" autocomplete="off"><input id="heard" name="heard" type="hidden"></form>
<ol id="record"></ol></main>
<button type="button" id="corner">Menu</button><script src="/desk.js" data-e="${e}" data-key="${key}"></script></body></html>`;
const deskScript = `
const { e, key } = document.currentScript.dataset;
const heard = [];
function say(what) {
  heard.push(what);
  const item = document.createElement('li');
  item.textContent = what;
  document.getElementById('record').append(item);
  fetch('/heard?e=' + e + '&k=' + key, { method: 'POST', body: what, keepalive: true }).catch(() => {});
}
document.addEventListener('keydown', (event) => say('key ' + event.key));
document.getElementById('corner').addEventListener('click', () => say('click corner'));
const note = document.getElementById('note');
note.form.addEventListener('submit', () => {
  document.getElementById('heard').value = JSON.stringify(heard);
});
say('size ' + innerWidth + 'x' + innerHeight);
requestAnimationFrame(() => requestAnimationFrame(() => say('painted')));
const wait = async () => {
  const answer = await fetch('/go?k=' + key).then((r) => r.text()).catch(() => '');
  if (answer !== 'yes') return setTimeout(wait, 1000);
  const line = document.createElement('p');
  line.id = 'go';
  line.textContent = 'Go on.';
  document.querySelector('main').append(line);
};
wait();`;
const paragraphs = Array.from(
  { length: 30 },
  (_, i) => `<p>Part ${i + 1}. The orchard was pruned in the spring, the ladders went back into the shed, and the first blossom opened along the south wall.</p>`,
).join('');
const articleScript = `
const { e, n } = document.currentScript.dataset;
addEventListener('beforeprint', () => {
  navigator.sendBeacon('/printing?e=' + e + '&n=' + n, 'beforeprint');
  if (n === '1') {
    const end = Date.now() + 8000;
    while (Date.now() < end) {}
  }
});`;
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
      const html = 'text/html; charset=utf-8';
      if (url.pathname === '/record') return send('application/json', JSON.stringify(log));
      if (url.pathname === '/go') return send('text/plain', released.has(url.searchParams.get('k')) ? 'yes' : 'no');
      if (url.pathname === '/release') {
        released.add(url.searchParams.get('k'));
        return send('text/plain', 'released');
      }
      const e = url.searchParams.get('e') ?? '';
      const body = Buffer.concat(chunks).toString('utf8');
      const entry = { method: req.method, path: url.pathname, e, k: url.searchParams.get('k') ?? '', body: body.slice(0, 2000) };
      if (url.pathname === '/send') {
        const form = new URLSearchParams(body);
        entry.note = form.get('note');
        entry.heard = JSON.parse(form.get('heard') || '[]');
        delete entry.body;
      }
      if (url.pathname === '/printing') entry.t = Date.now();
      log.push(entry);
      if (url.pathname === '/first')
        return send(html, `${head('The gate')}<main><h1>The gate</h1><p>The path to the reading room starts here.</p></main><button type="button" id="corner">Menu</button></body></html>`);
      if (url.pathname === '/slow') {
        const n = next('slow ' + e);
        if (n === 1) return held.push(res);
        return send(html, desk(e, `${e}-slow-${n}`, `<p id="reading">reading number ${n}</p>`));
      }
      if (url.pathname === '/desk') return send(html, desk(e, `${e}-desk-${next('desk ' + e)}`, ''));
      if (url.pathname === '/article') {
        const n = next('article ' + e);
        return send(html, `${head('The orchard')}<main><h1>The orchard, copy number ${n}</h1>${paragraphs}</main><script src="/article.js" data-e="${e}" data-n="${n}"></script></body></html>`);
      }
      if (url.pathname === '/send')
        return send(html, `${head('Kept')}<main><p id="thanks">Thank you, your note was kept.</p></main></body></html>`);
      if (url.pathname === '/desk.js') return send('text/javascript', deskScript);
      if (url.pathname === '/article.js') return send('text/javascript', articleScript);
      if (url.pathname === '/style.css')
        return send('text/css', 'html { background: #2e7d5b } body { margin: 0; padding: 24px; color: #fff; font-family: sans-serif } main { max-width: 420px } input { width: 260px; padding: 6px } #corner { position: fixed; top: 50px; right: 60px; width: 160px; height: 60px; border: 0; padding: 0; background: #10261c; color: #fff }');
      res.writeHead(204).end();
    });
  })
  .listen(80, () => console.log('listening'));
EOF
serve try-a.test "${OUT}/site.mjs" || exit 3
SITE_A=http://try-a.test

# --- a picture of the persona's display -------------------------------------
# Run by the sidecar's own node: the whole X screen as PNG on stdout (a step's
# screenshot shows the page only, not what the browser lays over it), and on
# stderr: y0, the row where the page's green begins; other, how many pixels of
# the top right 600 x 400 of the page are not green (the button, and whatever
# covers the page there).
cat > "${OUT}/shot.cjs" << 'EOF'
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
  const green = (x, y) => {
    const i = (y * width + x) * 4;
    return Math.abs(pixels[i + 2] - 46) < 9 && Math.abs(pixels[i + 1] - 125) < 9 && Math.abs(pixels[i] - 91) < 9;
  };
  let y0 = -1;
  for (let y = 0; y + 20 < height && y0 < 0; y++) if (green(5, y) && green(5, y + 20)) y0 = y;
  let other = -1;
  if (y0 >= 0) {
    let x1 = width - 1;
    const low = Math.min(height - 1, y0 + 450);
    while (x1 > 600 && !green(x1, low)) x1--;
    other = 0;
    for (let y = y0; y < Math.min(height, y0 + 400); y++) for (let x = x1 - 599; x <= x1; x++) if (!green(x, y)) other++;
  }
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
  process.stderr.write(`y0=${y0} other=${other}\n`);
  process.stdout.write(png, () => process.exit(0));
}
EOF

# --- the site's record ------------------------------------------------------
record() { get "${SITE_A}/record"; }
# hits <engine> <method> <path>
hits() { record | jq --arg e "$1" --arg m "$2" --arg p "$3" '[.[] | select(.e == $e and .method == $m and .path == $p)] | length'; }
painted() { record | jq --arg e "$1" '[.[] | select(.e == $e and .path == "/heard" and .body == "painted")] | length'; }
painted_key() { record | jq -r --arg e "$1" '[.[] | select(.e == $e and .path == "/heard" and .body == "painted") | .k] | last // ""'; }
site_record() { record | jq -c --arg e "$1" '[.[] | select(.e == $e and .path != "/heard" and (.path | test("[.](js|css|ico)$") | not)) | {method, path, note, heard, body} | with_entries(select(.value != null and .value != ""))]'; }
page_heard() { record | jq -c --arg e "$1" '[.[] | select(.e == $e and .path == "/heard") | "\(.k): \(.body)"]'; }

# --- inside the sidecar's container, seen from outside ----------------------
# procs <engine>: pid ppid stat args; the pids are the host's.
procs() { docker top "$(_container "browser-$1")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
browsers() { procs "$1" | grep -E '/opt/(google/chrome|camoufox)/|chrome_crashpad|Xvfb|<defunct>'; }
brief() { cut -c 1-170; }
mains() { procs "$1" | grep -E -- '(--user-data-dir=|-profile )/var/lib/kage/personas/' | grep -v -E -- '--type=|-contentproc'; }
displays() { procs "$1" | awk '$4 ~ /(^|\/)Xvfb$/ { print $1 }'; }
display_names() { procs "$1" | awk '$4 ~ /(^|\/)Xvfb$/ { print $5 }'; }
zombies() { procs "$1" | awk '$3 ~ /^Z/'; }
inside() { docker exec "$(_container "browser-$1")" sh -c "$2" 2> /dev/null; }
tmp_list() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1; find /tmp/.X11-unix -mindepth 1' | sort; }
downloads() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1 -name "kage-downloads-*"' | sort; }
ours_in_tmp() { tmp_list "$1" | grep -E '/kage-downloads-|/kage-print-|/playwright|/\.X[0-9]+-lock$|/\.X11-unix/X'; }
locks() { inside "$1" 'find /var/lib/kage/personas \( -path "*/user-data/Singleton*" -o -path "*/user-data/lock" \)'; }
exit_type() { inside "$1" 'find /var/lib/kage/personas -path "*/user-data/Default/Preferences" -exec grep -ho "\"exit_type\":\"[A-Za-z]*\"" {} +' | tr '\n' ' '; }
gone_within() {
    local end=$((SECONDS + $1))
    shift
    while [ -n "$("$@")" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
still_of() { procs "$1" | awk -v list="$2" 'BEGIN { n = split(list, a); for (i = 1; i <= n; i++) old[a[i]] = 1 } $1 in old'; }

# shot <engine> <name>: OUT/<engine>-<name>.png and .txt (y0, other).
shot() {
    local names
    names="$(display_names "$1")"
    if [ "$(wc -w <<< "${names}" | tr -d ' ')" != 1 ]; then fail "$1: one display to take the picture of ($2)" "$(procs "$1" | brief)"; return 1; fi
    if docker exec -i "$(_container "browser-$1")" node - "${names}" < "${OUT}/shot.cjs" > "${OUT}/$1-$2.png" 2> "${OUT}/$1-$2.txt"; then
        note "$1: picture $1-$2.png of display ${names}: $(tr '\n' ' ' < "${OUT}/$1-$2.txt")"
    else
        fail "$1: the picture of the display was taken ($2)" "$(head -c 800 "${OUT}/$1-$2.txt")"
        return 1
    fi
}
measure() { sed -n "s/.*$3=\(-\{0,1\}[0-9]*\).*/\1/p" "${OUT}/$1-$2.txt" 2> /dev/null | tail -n 1; }
# same_window <engine> <name>: the page lies where it lay before any kill, and
# nothing new lies over its top right corner.
same_window() {
    local y0 other base_y0 base_other diff
    y0="$(measure "$1" "$2" y0)" other="$(measure "$1" "$2" other)"
    base_y0="$(measure "$1" before y0)" base_other="$(measure "$1" before other)"
    if [ -z "${y0}" ] || [ -z "${base_y0}" ]; then fail "$1: $2: there are two pictures to compare"; return; fi
    equal "$1: $2: the page area begins at the same row as before the kill" "${y0}" "${base_y0}"
    diff=$((other - base_other))
    [ "${diff}" -ge 0 ] || diff=$((-diff))
    equal "$1: $2: nothing new lies over the page's top right (no 'Restore pages?' bubble; see $1-$2.png)" \
        "$([ "${diff}" -le 1500 ] && echo yes || echo "${other} pixels that are not the page's green, before the kill ${base_other}")" yes
}

over() {
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac
    return 1
}
painted_or_over() { [ "$(painted "$1")" -ge "$2" ] || over; }
printing_or_over() { [ "$(hits "$1" POST /printing)" -ge 1 ] || over; }

# held_picture <engine> <name> <paint number>: waits until that page is
# painted, takes the picture and lets the flow go on. The 4 s have nothing to
# wait for: a bubble that did not come says nothing.
held_picture() {
    must until_true 150 "$1: the page of '$2' is painted (or the job is over)" painted_or_over "$1" "$3"
    if [ "$(painted "$1")" -lt "$3" ]; then fail "$1: the page of '$2' came" "$(head -c 1500 <<< "${BODY}")"; return 1; fi
    sleep 4
    shot "$1" "$2"
    get "${SITE_A}/release?k=$(painted_key "$1")" > /dev/null
}

# steps_of <engine> <what> <how many steps>: the job succeeded, every step ok.
steps_of() {
    job_end "${JOB}" 280
    check "$1: $2: the job succeeded" '.state == "succeeded"'
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    check "$1: $2: $3 steps and the last page, every step ok" \
        "(.items | length) == $(($3 + 1)) and ([.items[:-1][].step.ok] | all(. == true))" "${ITEMS}"
    check "$1: $2: it was $1 that did it, at every attempt" \
        "[.items[-1].result.attempts[].engine] | length > 0 and all(. == \"$1\")" "${ITEMS}"
    note "$1: $2: $(value '[.items[:-1][] | "\(.step.action)=\(.step.ok) \(.step.error // "")"] | join("; ")' "${ITEMS}")"
}

# desk <engine> <session> <name> <paint number>: a flow whose first input is a
# key with no click before it, then the button in the corner, a note, the
# page's record read by `extract`, and Enter.
desk() {
    local e="$1" sent page_record
    sent="$(hits "${e}" POST /send)"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"$2\",\"timeout_ms\":280000,\"behavior\":{\"typos\":false},\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/desk?e=${e}\"},
      {\"action\":\"wait_for\",\"selector\":\"#go\",\"timeout_ms\":100000},
      {\"action\":\"press\",\"key\":\"x\"},
      {\"action\":\"click\",\"selector\":\"#corner\"},
      {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"back again\"},
      {\"action\":\"extract\",\"include\":[\"dom\"]},
      {\"action\":\"press\",\"key\":\"Enter\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}]}"
    must expect 201 "${e}: the flow '$3' is accepted"
    held_picture "${e}" "$3" "$4" || true
    steps_of "${e}" "$3" 8
    equal "${e}: $3: the server got one more form" "$(hits "${e}" POST /send)" "$((sent + 1))"
    # The form of this flow, by its number: never an earlier one's.
    check "${e}: $3: with the note as typed" \
        "[.[] | select(.e == \"${e}\" and .path == \"/send\")] | .[${sent}].note == \"back again\"" "$(record)"
    check "${e}: $3: the page heard the first press, the click in the corner, every letter and Enter" \
        "[.[] | select(.e == \"${e}\" and .path == \"/send\")] | .[${sent}].heard
         | map(select(startswith(\"key \") or . == \"click corner\"))
         | .[0] == \"key x\" and .[1] == \"click corner\" and last == \"key Enter\"
           and (.[2:-1] | map(ltrimstr(\"key \")) | join(\"\")) == \"back again\"" "$(record)"
    note "${e}: $3: the form and what its page had heard: $(record | jq -c --arg e "${e}" --argjson n "${sent}" '[.[] | select(.e == $e and .path == "/send") | {note, heard}] | .[$n]')"
    if result_of 5; then
        page_record="$(value '[.dom_html // "" | scan("<li>([^<]*)</li>") | .[0]] | tojson')"
        check "${e}: $3: the record in the page, before Enter, is what the server got less that Enter" \
            "(${page_record:-[]} | length > 0) and ([.[] | select(.e == \"${e}\" and .path == \"/send\")] | .[${sent}].heard) == (${page_record:-[]} + [\"key Enter\"])" "$(record)"
    fi
}

# aim <engine>: the browser to kill; leaves OLD_PID, OLD_PIDS, OLD_DOWNLOAD,
# OLD_DISPLAY. Gathered beforehand, so that the kill itself is one command.
aim() {
    local e="$1"
    equal "${e}: one browser process runs on a persona's profile" "$(mains "${e}" | wc -l | tr -d ' ')" 1
    OLD_PID="$(mains "${e}" | head -n 1 | awk '{ print $1 }')"
    [ -n "${OLD_PID}" ] || { fail "${e}: the browser process was found" "$(procs "${e}" | brief)"; finish; }
    OLD_DISPLAY="$(displays "${e}")"
    OLD_DOWNLOAD="$(downloads "${e}")"
    OLD_PIDS="$(browsers "${e}" | grep -v -E 'Xvfb|/chrome_crashpad' | awk '{ print $1 }' | tr '\n' ' ')"
}
# kill_browser <engine>: kills the one aimed at; leaves KILLED_AT (ms).
kill_browser() {
    KILLED_AT="$(date +%s%3N)"
    sudo kill -KILL "${OLD_PID}" || { _bench "the browser could not be killed"; finish; }
    note "$1: the browser was killed"
    if [ "$1" = chromium ]; then note "$1: the profile's Preferences right after the kill: $(exit_type "$1")"; fi
}

# after_kill <engine> <what>: the second run's attempts, and what is left.
after_kill() {
    local e="$1" now
    check "${e}: $2: two attempts, the killed one and the one that came to it, both of ${e}" \
        "[.items[-1].result.attempts[] | [.engine, .outcome, .reason]] == [[\"${e}\",\"provider_error\",\"browser_ended\"],[\"${e}\",\"ok\",null]]" "${ITEMS}"
    check "${e}: $2: both attempts by the session's persona" \
        "[.items[-1].result.attempts[].persona] == [\"${PERSONA}\",\"${PERSONA}\"]" "${ITEMS}"
    check "${e}: $2: the last page is ok, by the session's persona, without flow_acted" \
        ".items[-1].result | .outcome == \"ok\" and .reason == null and .persona.id == \"${PERSONA}\"" "${ITEMS}"
    if gone_within 30 still_of "${e}" "${OLD_PIDS}"; then pass "${e}: $2: no process of the killed browser runs on"; else
        fail "${e}: $2: no process of the killed browser runs on" "$(still_of "${e}" "${OLD_PIDS}" | brief)"
    fi
    equal "${e}: $2: no zombie is left" "$(zombies "${e}" | brief)" ""
    now="$(displays "${e}")"
    equal "${e}: $2: one display, the new browser's" "$(wc -w <<< "${now}" | tr -d ' ') $([ "${now}" != "${OLD_DISPLAY}" ] && echo new)" "1 new"
    now="$(downloads "${e}")"
    equal "${e}: $2: one download directory, not the dead browser's" "$(grep -c . <<< "${now}") $(grep -c -x -F "${OLD_DOWNLOAD:-none}" <<< "${now}")" "1 0"
}

# result_of <step index>: the result that step's item names, in BODY.
result_of() {
    local id
    id="$(value ".items[$1].request_id // empty" "${ITEMS}")"
    if [ -z "${id}" ]; then BODY='{}'; fail "step $1 names a result" "${ITEMS}"; return 1; fi
    call GET "/v1/results/${id}"
}

# --- one engine -------------------------------------------------------------
one() {
    local e="$1" session="try081-$1" restarted paint id size late articles desks=1
    echo "==> ${e}"
    must until_true 150 "${e}: no browser and no display runs before the try" gone_within 0 browsers "${e}"
    restarted="$(restarts "browser-${e}")"

    call POST /v1/sessions "{\"id\":\"${session}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${e}\"]}}"
    must expect 201 "${e}: a session is opened, so that every run is the same persona's"
    PERSONA="$(value .persona.id)"
    equal "${e}: the session's persona is of that engine" "$(value .persona.engine)" "${e}"

    # A healthy browser first: its window is what the later ones are held against.
    desk "${e}" "${session}" before 1
    equal "${e}: the picture shows the page and its button (the comparison can be made)" \
        "$([ "$(measure "${e}" before y0)" -ge 0 ] && [ "$(measure "${e}" before other)" -ge 5000 ] && echo yes)" yes

    echo "--> ${e}: killed while a page loads"
    paint="$(($(painted "${e}") + 1))"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${session}\",\"timeout_ms\":280000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/first?e=${e}\"},
      {\"action\":\"goto\",\"url\":\"${SITE_A}/slow?e=${e}\"},
      {\"action\":\"wait_for\",\"selector\":\"#go\",\"timeout_ms\":100000},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    must expect 201 "${e}: the reading flow is accepted"
    asked_slow() { [ "$(hits "${e}" GET /slow)" -ge 1 ]; }
    must until_true 100 "${e}: the slow page was asked for and is not answered" asked_slow
    aim "${e}"
    kill_browser "${e}"
    # As early in the new browser as there is a page: a bubble may not stay.
    first_again() { [ "$(hits "${e}" GET /first)" -ge 2 ] || over; }
    must until_true 100 "${e}: the second run asked for its first page (or the job is over)" first_again
    if [ "$(hits "${e}" GET /first)" -ge 2 ]; then
        sleep 2 # nothing to wait for: the page has no script, a bubble says nothing
        shot "${e}" after-load-kill-early
        same_window "${e}" after-load-kill-early
    fi
    # The second run's page: a new browser, painted, held until the picture.
    held_picture "${e}" after-load-kill "${paint}" || true
    steps_of "${e}" "the reading flow" 4
    after_kill "${e}" "the reading flow"
    equal "${e}: the first page was asked for twice, once a run (no restored tab)" "$(hits "${e}" GET /first)" 2
    equal "${e}: the slow page was asked for twice, once a run" "$(hits "${e}" GET /slow)" 2
    if result_of 3; then
        check "${e}: the extract holds the second run's reading" \
            '.outcome == "ok" and (.dom_html // "" | contains("reading number 2"))' "$(jq -c '{outcome, reason, dom_html: (.dom_html // "" | .[0:1500])}' <<< "${BODY}")"
    fi
    same_window "${e}" after-load-kill

    # The next flow of the same persona, in the browser that came in the dead one's place.
    paint="$(($(painted "${e}") + 1))"
    desk "${e}" "${session}" next-after-load "${paint}"
    desks=2
    same_window "${e}" next-after-load

    echo "--> ${e}: killed while a PDF is made"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${session}\",\"timeout_ms\":280000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/article?e=${e}\"},
      {\"action\":\"pdf\",\"timeout_ms\":60000},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    must expect 201 "${e}: the PDF flow is accepted"
    aim "${e}"
    must until_true 120 "${e}: the print of the article began (or the job is over)" printing_or_over "${e}"
    if [ "$(hits "${e}" POST /printing)" -lt 1 ]; then
        call GET "/v1/jobs/${JOB}/items"
        fail "${e}: the page heard its print begin" "${BODY}"
        articles=1
    else
        kill_browser "${e}"
        late=$((KILLED_AT - $(record | jq --arg e "${e}" '[.[] | select(.e == $e and .path == "/printing")][0].t')))
        note "${e}: killed ${late} ms after the print began; the page is busy for 8000 ms"
        if [ "${late}" -gt 7000 ]; then
            not_met "${e}: the browser was killed while the print ran (${late} ms after it began)"
            job_end "${JOB}" 280
            articles="$(hits "${e}" GET /article)"
        else
            articles=2
            steps_of "${e}" "the PDF flow" 3
            after_kill "${e}" "the PDF flow"
            equal "${e}: the article was asked for twice, once a run" "$(hits "${e}" GET /article)" 2
            equal "${e}: it was printed in both runs" "$(record | jq -c --arg e "${e}" '[.[] | select(.e == $e and .path == "/printing")] | length >= 2')" true
            if result_of 1; then
                id="$(value '.artifacts.pdf // empty')"
                if [ -z "${id}" ]; then
                    fail "${e}: the pdf step's result has a PDF" "$(head -c 1500 <<< "${BODY}")"
                else
                    curl --silent --max-time 60 --output "${OUT}/${e}.pdf" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}"
                    size="$(wc -c < "${OUT}/${e}.pdf" | tr -d ' ')"
                    equal "${e}: the pdf step's result has a PDF" "$(head -c 5 "${OUT}/${e}.pdf") $([ "${size:-0}" -gt 2000 ] && echo full || echo "${size} bytes")" "%PDF- full"
                fi
            fi
            if result_of 2; then
                check "${e}: the extract holds the second run's copy of the article" \
                    '.outcome == "ok" and (.dom_html // "" | contains("copy number 2"))' "$(jq -c '{outcome, reason, dom_html: (.dom_html // "" | .[0:600])}' <<< "${BODY}")"
            fi
            paint="$(($(painted "${e}") + 1))"
            desk "${e}" "${session}" next-after-pdf "${paint}"
            desks=3
            same_window "${e}" next-after-pdf
        fi
    fi

    # Nothing of the killed browsers' tabs came back late: each page was asked
    # for by its own flow's runs and by nothing else.
    equal "${e}: at the end: no page was asked for again (first, slow, article, desk)" \
        "$(hits "${e}" GET /first) $(hits "${e}" GET /slow) $(hits "${e}" GET /article) $(hits "${e}" GET /desk)" \
        "2 2 ${articles} ${desks}"
    equal "${e}: the sidecar itself was not started again" "$(restarts "browser-${e}")" "${restarted}"

    # Kage closes the idle browser: then nothing of any of them is left.
    if gone_within 150 browsers "${e}"; then pass "${e}: after the idle close no browser and no display runs"; else
        fail "${e}: after the idle close no browser and no display runs" "$(browsers "${e}" | brief)"
    fi
    gone_within 20 ours_in_tmp "${e}" || true
    equal "${e}: no download or print directory, no display file is left in /tmp" "$(ours_in_tmp "${e}" | tr '\n' ' ')" ""
    equal "${e}: no profile is locked" "$(locks "${e}" | sed 's~.*/~~' | tr '\n' ' ')" ""
    if healthy "browser-${e}"; then pass "${e}: the sidecar is healthy"; else fail "${e}: the sidecar is healthy"; fi
    note "${e}: the site's record: $(site_record "${e}" | head -c 2500)"
    note "${e}: what the desk pages heard: $(page_heard "${e}" | head -c 2500)"
    note "${e}: the sidecar's warnings and errors: $(klog "browser-${e}" | grep -E '"level":"(WARN|ERROR|FATAL)"' | jq -r -R 'fromjson? | .fields.message' 2> /dev/null | sort | uniq -c | tr '\n' ';' | head -c 900)"
}

one chromium
one firefox
finish
