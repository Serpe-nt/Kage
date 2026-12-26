#!/usr/bin/env bash
# try: the proxies are processes of its own that are killed, or hang, in the middle of a page, at levels 0, 1 and 2
# limit: 55m
# needs: apt:libnss3-tools
#
# What is expected is in the report's list, from the documents. In short: a cut
# body is never given as whole; a proxy that did not answer is `proxy_failed`,
# retried on another persona (level 0: by the same exit only), nothing against
# the site; after the proxy's 200 to a CONNECT what ends the page is the
# site's; a hanging proxy is `proxy_failed` within the forwarder's bound, and
# the pool probes it.
#
# proxy-a, proxy-b and proxy-c run proxy.mjs (below): a supervisor on port 3129
# and the proxy itself, a child of it on 3128, that SIGKILL ends. try-a.test ..
# try-f.test run origin.mjs: it says when a proxy is to die, so that the death
# comes after a known byte, inside TLS too.
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
trap 'rm -rf "${WORK}"' EXIT
PROXIES=(proxy-a proxy-b proxy-c)
SITES=(try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test)
N=0 ID='' MARK=0 SINCE=''

# --- the proxy -----------------------------------------------------------

cat > "${WORK}/proxy.mjs" <<'JS'
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { fileURLToPath } from 'node:url';

const argv = process.argv.slice(2);
const option = (name) => argv[argv.indexOf(`--${name}`) + 1];
// writeSync: a line written just before the death is there.
const say = (text) => fs.writeSync(1, `${new Date().toISOString()} ${text}\n`);

if (!argv.includes('--child')) {
  let child = null;
  let gone = Promise.resolve();
  let up = Promise.resolve();
  const alive = () => child !== null && child.exitCode === null && child.signalCode === null;
  const start = () => {
    const one = spawn(process.execPath, [fileURLToPath(import.meta.url), ...argv, '--child'], { stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
    child = one;
    up = new Promise((done) => one.once('message', done));
    gone = new Promise((done) => one.once('exit', (code, signal) => { say(`DIED ${signal ?? code}`); done(); }));
  };
  start();
  http.createServer(async (req, res) => {
    if (req.url === '/die' && alive()) { child.kill('SIGKILL'); await gone; }
    if (req.url === '/respawn' && !alive()) { start(); await up; }
    res.end(alive() ? 'alive' : 'dead');
  }).listen(3129, '0.0.0.0');
  for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => { child?.kill('SIGKILL'); process.exit(0); });
} else {
  const expected = `Basic ${Buffer.from(`${option('user')}:${option('pass')}`).toString('base64')}`;
  let sockets = 0;
  const die = (why) => { say(`DIE ${why}`); process.kill(process.pid, 'SIGKILL'); };
  // What the site wants of this request: nothing, or a death or a hang here.
  const claim = (host, path) => new Promise((done) => {
    if (!host.startsWith('try-')) return done('');
    const req = http.get({ host, port: 8080, path: `/__claim?path=${encodeURIComponent(path)}` }, (res) => {
      let text = '';
      res.on('data', (c) => (text += c));
      res.on('end', () => done(text));
    });
    req.setTimeout(2000, () => req.destroy());
    req.on('error', () => done(''));
  });
  const server = net.createServer({ allowHalfOpen: true }, (client) => {
    const sock = ++sockets;
    let count = 0;
    let buffer = Buffer.alloc(0);
    let body = 0;
    let upstream = null;
    let key = '';
    let tunnel = false;
    let silent = false;
    let queue = Promise.resolve();
    const refuse = (status, more = '') => client.end(`HTTP/1.1 ${status}\r\n${more}Content-Length: 0\r\nConnection: close\r\n\r\n`);
    const open = (host, port, ready) => {
      const next = net.connect(Number(port), host, ready);
      next.on('data', (d) => client.write(d));
      next.on('end', () => client.end());
      next.on('error', () => client.destroy());
      return next;
    };
    const feed = async (chunk) => {
      if (silent) return;
      if (tunnel) { upstream.write(chunk); return; }
      buffer = Buffer.concat([buffer, chunk]);
      for (;;) {
        if (body > 0) {
          const part = buffer.subarray(0, body);
          if (part.length === 0) return;
          upstream.write(part);
          body -= part.length;
          buffer = buffer.subarray(part.length);
          continue;
        }
        const end = buffer.indexOf('\r\n\r\n');
        if (end < 0) return;
        const lines = buffer.subarray(0, end).toString('latin1').split('\r\n');
        buffer = buffer.subarray(end + 4);
        const [method, target] = lines[0].split(' ');
        if (target.startsWith('/')) { client.end('HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}'); return; }
        const headers = lines.slice(1);
        const given = headers.find((l) => /^proxy-authorization:/i.test(l))?.replace(/^[^:]*:\s*/, '');
        if (given !== expected) { refuse('407 Proxy Authentication Required', 'Proxy-Authenticate: Basic realm="provider"\r\n'); return; }
        const connect = method === 'CONNECT';
        const url = connect ? new URL(`http://${target}`) : new URL(target);
        const host = url.hostname;
        const port = connect ? target.split(':').pop() : url.port || '80';
        if (!host.endsWith('.test')) { refuse('403 Forbidden'); return; }
        say(`REQ sock=${sock} n=${++count} ${method} ${target}`);
        const moment = await claim(host, connect ? '' : url.pathname);
        if (moment === 'unasked') die(`unasked ${target}`);
        if (moment === 'hang') { say(`HANG ${target}`); silent = true; return; }
        if (connect) {
          if (moment === 'connected') {
            client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
            setTimeout(() => die(`connected ${target}`), 300);
            silent = true;
            return;
          }
          upstream = open(host, port, () => client.write('HTTP/1.1 200 Connection Established\r\n\r\n'));
          tunnel = true;
          if (buffer.length > 0) upstream.write(buffer);
          return;
        }
        if (upstream === null || upstream.destroyed || key !== `${host}:${port}`) {
          upstream?.removeAllListeners('end');
          upstream?.destroy();
          key = `${host}:${port}`;
          upstream = open(host, port);
        }
        const kept = headers.filter((l) => !/^proxy-(authorization|connection):/i.test(l));
        upstream.write(`${method} ${url.pathname}${url.search} HTTP/1.1\r\n${kept.join('\r\n')}\r\n\r\n`);
        body = Number(headers.find((l) => /^content-length:/i.test(l))?.split(':')[1] ?? 0);
      }
    };
    client.on('data', (chunk) => { queue = queue.then(() => feed(chunk)).catch(() => client.destroy()); });
    // A hanging proxy closes nothing, not even after the other side did.
    client.on('end', () => { if (!silent) { client.end(); upstream?.end(); } });
    client.on('error', () => upstream?.destroy());
    client.on('close', () => upstream?.destroy());
  });
  server.listen(3128, '0.0.0.0', () => process.send('up'));
}
JS

# --- the site ------------------------------------------------------------

cat > "${WORK}/origin.mjs" <<'JS'
import http from 'node:http';
import https from 'node:https';

const [key, cert] = process.argv.slice(2).map((v) => Buffer.from(v, 'base64'));
const say = (text) => console.log(`${new Date().toISOString()} ${text}`);
const seen = new Set();
let armed = null;
const first = (path) => !seen.has(path) && Boolean(seen.add(path));
const kill = (address) => http.get(`http://${address}:3129/die`, (r) => r.resume()).on('error', () => {});
const paragraph = '<p>The harbour opens at seven, the first boat leaves a quarter of an hour later, and the ticket office keeps its own hours through the winter months.</p>';
const halves = (id) => [
  `<!doctype html><html><head><meta charset="utf-8"><title>Harbour notes ${id}</title></head><body><h1>KSTART-${id}</h1>${paragraph.repeat(6)}`,
  `${paragraph.repeat(6)}<p>KEND-${id}</p></body></html>`,
];

const handle = (tls) => (req, res) => {
  const socket = req.socket;
  socket.asked = (socket.asked ?? 0) + 1;
  const url = new URL(req.url, 'http://origin.invalid');
  const path = url.pathname;
  const from = String(socket.remoteAddress).replace(/^::ffff:/, '');
  if (path === '/__arm') { armed = { moment: url.searchParams.get('moment'), by: null }; return res.end('armed'); }
  if (path === '/__disarm') { armed = null; return res.end('disarmed'); }
  if (path === '/__claim') {
    const asked = url.searchParams.get('path');
    let answer = '';
    if (armed?.moment === 'unasked' && asked.startsWith('/unasked/')) { answer = 'unasked'; armed = null; }
    else if (asked === '' && armed?.moment === 'connected') answer = 'connected';
    else if (asked === '' && armed?.moment === 'hangall') answer = 'hang';
    else if (asked === '' && armed?.moment === 'hang') { armed.by ??= from; if (armed.by === from) answer = 'hang'; }
    return res.end(answer);
  }
  if (path === '/robots.txt' || path === '/favicon.ico') { res.writeHead(404, { 'content-length': '0' }); return res.end(); }
  say(`GOT ${req.method} ${path} n=${socket.asked} tls=${tls}`);
  req.resume();
  const [, kind, id] = path.split('/');
  const [half, rest] = halves(id);
  const size = Buffer.byteLength(half + rest);
  const head = 'HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n';
  if (['head', 'len', 'chunk', 'got', 'then'].includes(kind) && first(path)) {
    if (kind === 'head') socket.write('HTTP/1.1 200 OK\r\nContent-Type: text/ht');
    if (kind === 'len') socket.write(`${head}Content-Length: ${size}\r\n\r\n${half}`);
    if (kind === 'chunk') socket.write(`${head}Transfer-Encoding: chunked\r\n\r\n${Buffer.byteLength(half).toString(16)}\r\n${half}\r\n`);
    setTimeout(() => kill(from), ['got', 'then'].includes(kind) ? 300 : 700);
    return;
  }
  if (kind === 'redir') { res.writeHead(302, { location: `/then/${id}`, 'content-length': '0' }); return res.end(); }
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-length': String(size) });
  res.end(half + rest);
};

let listening = 0;
const up = () => { if (++listening === 3) console.log('listening'); };
for (const [server, port] of [[http.createServer(handle(0)), 80], [http.createServer(handle(0)), 8080], [https.createServer({ key, cert }, handle(1)), 443]]) {
  server.keepAliveTimeout = 60000;
  server.listen(port, '0.0.0.0', up);
}
JS

# --- certificates, the world ----------------------------------------------

(
    cd "${WORK}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj "/CN=qa3 try 071 root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2> /dev/null
    openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" 2> /dev/null
    printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' \
        "$(printf 'DNS:%s,' "${SITES[@]}" | sed 's/,$//')" > leaf.ext
    openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 2 -extfile leaf.ext 2> /dev/null
) || { echo "no certificates"; exit 3; }
chmod a+r "${WORK}/ca.pem" "${WORK}/proxy.mjs"

{
    echo "services:"
    echo "  kage:"
    echo "    environment:"
    echo "      KAGE__HTTP__CA_FILE: /run/qa3/ca.pem"
    echo "      KAGE__PROXIES__HEALTH__INTERVAL: 1h"
    echo "      RUST_LOG: info,kage_scheduler=debug"
    echo "    volumes:"
    echo "      - ${WORK}/ca.pem:/run/qa3/ca.pem:ro"
    for letter in a b c; do
        echo "  proxy-${letter}:"
        echo "    command: [/try071/proxy.mjs, --user, provider-${letter}, --pass, e2e-only-${letter}]"
        echo "    volumes:"
        echo "      - ${WORK}/proxy.mjs:/try071/proxy.mjs:ro"
    done
} > "${WORK}/overlay.yaml"

up "--overlay=${WORK}/overlay.yaml" || exit 3
for site in "${SITES[@]}"; do
    serve "${site}" "${WORK}/origin.mjs" "$(base64 --wrap=0 "${WORK}/leaf.key")" "$(base64 --wrap=0 "${WORK}/leaf.pem")" || exit 3
done

echo "==> the browsers are told to trust the try's authority"
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${WORK}/ca.pem" || note "trust.sh did not end well"
svc restart browser-chromium browser-firefox > /dev/null 2>&1
browsers_back() { healthy browser-chromium && healthy browser-firefox; }
until_true 180 "both sidecars are healthy again" browsers_back
ready 180

# --- helpers ---------------------------------------------------------------

now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
next() { N=$((N + 1)); ID="c${N}"; }
has() { [[ "${BODY}" == *"$1"* ]]; }
pctl() { dc exec -T "$1" node -e "fetch('http://127.0.0.1:3129/$2').then((r) => r.text()).then(console.log, () => process.exit(1))"; }
arm() { get "http://$1:8080/__arm?moment=$2" > /dev/null; }
disarm() { get "http://$1:8080/__disarm" > /dev/null; }
# plog <since>: what the three proxies logged from then on, "proxy-x time WHAT ...".
plog() {
    local p
    for p in "${PROXIES[@]}"; do klog "${p}" | awk -v t="$1" -v p="${p}" '$1 >= t { print p, $0 }'; done
}
# logged <since> <pattern>: whether a proxy logged it. Never `plog | grep
# --quiet`: under pipefail, grep's early end kills the next proxy's awk with
# SIGPIPE and the line that is there reads as not there.
logged() { grep --quiet --extended-regexp -- "$2" <<< "$(plog "$1")"; }
died() { logged "$1" ' DIED '; }
all_died() { [ "$(plog "$1" | grep --count ' DIED ')" -ge "${#PROXIES[@]}" ]; }
hung() { logged "$1" ' HANG '; }
# proxies_asked <since> <text>: how many of the three proxies were asked for it.
proxies_asked() { plog "$1" | grep ' REQ ' | grep --fixed-strings -- "$2" | awk '{ print $1 }' | sort -u | wc -l | tr -d ' '; }
summary() {
    value '"outcome=\(.outcome) reason=\(.reason) status=\(.status) truncated=\(.truncated) attempts=["
        + ([.attempts[]? | "\(.n):\(.render) \(.outcome)/\(.reason) \(.total_ms)ms"] | join("; ")) + "]"'
}
first_attempt() { value '.attempts[0] | "\(.outcome)/\(.reason)"'; }
# begin <what>: a cell starts. seen <what>: its answer is noted, with what the
# proxies and Kage's log said of it.
begin() {
    echo "==> $1"
    MARK="$(klog kage | wc -l)"
    SINCE="$(now)"
}
seen() {
    echo "${BODY}" >> "${WORK}/answers"
    note "$1: HTTP ${STATUS}, $(summary), the caller waited ${TOOK} s"
    plog "${SINCE}" | grep -E ' (REQ|DIE|DIED|HANG) ' | grep -v 'world.kage.test' | sed -E 's/^(proxy-.) [^ ]+ /     \1: /' | head -n 12
    klog kage | tail -n "+$((MARK + 1))" | grep -E 'forwarder|the proxy ' | cut -c1-300 | head -n 4 | sed 's/^/     kage: /'
}
# restore: every proxy runs again and is probed. When the forwarder had refused
# a connection of this cell, one proxy may be refused at once for 15 s yet
# (proxies.md): that is waited out.
restore() {
    local p id wait=1
    for p in "${PROXIES[@]}"; do pctl "${p}" respawn > /dev/null 2>&1; done
    if [[ "$(klog kage | tail -n "+$((MARK + 1))")" == *"the forwarder refused a connection"* ]]; then wait=16; fi
    sleep "${wait}"
    call GET /v1/admin/proxies '' "$(admin)"
    for id in $(value '.proxies[] | select(.retired_at == null) | .id'); do
        CALL_LIMIT=60 call POST "/v1/admin/proxies/${id}/health" '' "$(admin)"
    done
    ready 120
}
# fresh: every proxy is ended and started again, so that no tunnel is kept and
# the next request is a new CONNECT. No fetch in between; the 16 s outlast the
# forwarder's 15 s refusal of a proxy it could not reach (proxies.md).
fresh() {
    local p
    for p in "${PROXIES[@]}"; do pctl "${p}" die > /dev/null 2>&1; pctl "${p}" respawn > /dev/null 2>&1; done
    sleep 16
}
# serves <level> <scheme> <site> <what>: a whole page is read there.
serves() {
    next
    fetch "$2://$3/ok/${ID}" "$1"
    if [ "$(value .reason)" = server_errors ]; then
        note "the site is paused for its server errors; waiting it out"
        sleep 35
        fetch "$2://$3/ok/${ID}" "$1"
    fi
    echo "${BODY}" >> "${WORK}/answers"
    if [ "$(value .outcome)" = ok ] && has "KEND-${ID}"; then pass "$4"; else fail "$4" "$(summary)"; fi
}

# --- the moments ------------------------------------------------------------

# The proxy is killed with the request in hand, before the site hears of it.
unasked() { # level site
    local level="$1" site="$2" name="L$1 killed before it passed the request on"
    begin "${name}"
    arm "${site}" unasked
    next
    fetch "http://${site}/unasked/${ID}" "${level}"
    seen "${name}"
    if ! died "${SINCE}"; then
        not_met "${name}: a proxy died"
    else
        equal "${name}: the first attempt is the proxy's" "$(first_attempt)" provider_error/proxy_failed
        if [ "${level}" = 0 ]; then
            equal "${name}: no other address asked the site" "$(proxies_asked "${SINCE}" "/unasked/${ID}")" 1
            equal "${name}: the caller is told it failed at its exit" \
                "$(value '.reason | if . == "proxy_failed" or . == "plain_exit_unavailable" then "at the exit" else . end')" "at the exit"
        else
            if [ "$(value .outcome)" = ok ] && has "KEND-${ID}"; then pass "${name}: the retry read the whole page"; else fail "${name}: the retry read the whole page" "$(summary)"; fi
            equal "${name}: the retry left by another proxy" "$(proxies_asked "${SINCE}" "/unasked/${ID}")" 2
            check "${name}: the retry is another persona's" '.attempts[0].persona != .attempts[1].persona and (.attempts | length) >= 2'
        fi
    fi
    restore
    serves "${level}" http "${site}" "${name}: afterwards the site is read again"
}

# The proxy answers 200 to the CONNECT and is killed.
connected() { # level site
    local level="$1" site="$2" name="L$1 killed after its 200 to the CONNECT" wanted=connection_failed
    [ "${level}" = 2 ] && wanted=navigation_failed
    begin "${name}"
    arm "${site}" connected
    next
    fetch "https://${site}/ok/${ID}" "${level}" '"max_retries":0'
    seen "${name}"
    disarm "${site}"
    if ! died "${SINCE}"; then
        not_met "${name}: a proxy died"
    else
        check "${name}: the page is not ok" '.outcome != "ok" and (.attempts | length) >= 1'
        # A browser may dial once more after the tunnel broke. The dead proxy
        # then cannot be reached, which spec 8.3 calls `proxy_failed`.
        # The log line names no target (a browser's own request may have met
        # the dead proxy), so then either name is taken.
        if [ "${level}" = 2 ] && [[ "$(klog kage | tail -n "+$((MARK + 1))")" == *"Connection refused"* ]]; then
            check "${name}: the site's, or the proxy's that was dialled again" '.reason == "navigation_failed" or .reason == "proxy_failed"'
        else
            equal "${name}: what ended it is the site's, as the documents say of an open tunnel" "$(value .reason)" "${wanted}"
        fi
    fi
    restore
    serves "${level}" https "${site}" "${name}: afterwards the site is read again"
}

# The proxy is killed inside the answer: in its head, or half way through its
# body (with a Content-Length, or chunked).
broken() { # level site scheme head|len|chunk [engine]
    local level="$1" site="$2" scheme="$3" kind="$4" engine="${5:-}" more='"max_retries":0'
    [ -n "${engine}" ] && more="${more},\"persona\":{\"engines\":[\"${engine}\"]}"
    local name="L$1 ${3} ${4}${5:+ ${5}}: killed inside the answer"
    begin "${name}"
    next
    fetch "${scheme}://${site}/${kind}/${ID}" "${level}" "${more}"
    seen "${name}"
    if ! died "${SINCE}" || [ "$(value '.attempts | length')" = 0 ]; then
        not_met "${name}: a proxy died under the page"
    else
        check "${name}: the cut page is not ok" '.outcome != "ok"'
        if [ "${kind}" != head ]; then
            if [ "${level}" != 2 ]; then
                if has "KSTART-${ID}"; then fail "${name}: no part of the cut body is returned" "$(summary)"; else pass "${name}: no part of the cut body is returned"; fi
            else
                # A browser's failed result may hold the part that came (no
                # text says it may not); an `ok` one with it gives it as whole.
                if [ "$(value .outcome)" = ok ] && has "KSTART-${ID}"; then fail "${name}: a part of the body is not given as a whole page" "$(summary)"; else pass "${name}: a part of the body is not given as a whole page"; fi
                if [ "$(value .outcome)" != ok ] && has "KSTART-${ID}"; then note "${name}: the failed result still holds the part that came"; fi
            fi
        fi
        if [ "${scheme}" = https ]; then
            check "${name}: inside an open tunnel it is not laid on the proxy" '.reason != "proxy_failed"'
        fi
    fi
    restore
    serves "${level}" "${scheme}" "${site}" "${name}: afterwards the site is read again"
}

# A redirect of the same origin: the proxy is killed with the second request of
# one kept connection, after the site got it.
kept() { # level site
    local level="$1" site="$2" name="L$1 killed between two requests of one connection"
    begin "${name}"
    next
    fetch "http://${site}/redir/${ID}" "${level}"
    seen "${name}"
    if ! died "${SINCE}" || ! logged "${SINCE}" " REQ sock=[0-9]+ n=([2-9]|[1-9][0-9]+) GET [^ ]*/then/${ID}\$"; then
        not_met "${name}: the second request came on the kept connection and the proxy died"
    else
        equal "${name}: the first attempt is the proxy's" "$(first_attempt)" provider_error/proxy_failed
        if [ "${level}" = 0 ]; then
            equal "${name}: no other address asked the site" "$(proxies_asked "${SINCE}" "/then/${ID}")" 1
        else
            if [ "$(value .outcome)" = ok ] && has "KEND-${ID}"; then pass "${name}: the retry read the whole page"; else fail "${name}: the retry read the whole page" "$(summary)"; fi
        fi
    fi
    restore
    serves "${level}" http "${site}" "${name}: afterwards the site is read again"
}

# The proxies are killed and started again while their connections are idle.
idle() { # level site
    local level="$1" site="$2" name="L$1 restarted between two fetches" session='' p scheme
    begin "${name}"
    if [ "${level}" != 0 ]; then
        call POST /v1/sessions "{\"id\":\"idle-${level}\",\"domain\":\"${site}\"}"
        expect 201 "${name}: a session holds the persona"
        session="\"session_id\":\"idle-${level}\""
    fi
    for scheme in http https; do
        next
        fetch "${scheme}://${site}/ok/${ID}" "${level}" "${session}"
        check "${name}: ${scheme} is read before" '.outcome == "ok"'
    done
    SINCE="$(now)"
    for p in "${PROXIES[@]}"; do pctl "${p}" die > /dev/null 2>&1; pctl "${p}" respawn > /dev/null 2>&1; done
    if ! all_died "${SINCE}"; then
        not_met "${name}: the proxies were killed"
    else
        sleep 2
        for scheme in http https; do
            SINCE="$(now)"
            next
            fetch "${scheme}://${site}/ok/${ID}" "${level}" "${session}"
            seen "${name}, ${scheme} after"
            if [ "$(value .outcome)" = ok ] && has "KEND-${ID}"; then pass "${name}: ${scheme} is read after"; else fail "${name}: ${scheme} is read after" "$(summary)"; fi
        done
    fi
    restore
}

# A POST that reached the site when the proxy died. No document says whether
# it is sent again: a note, no check.
posted() { # level site
    local level="$1" site="$2" name="L$1 POST, killed before the answer"
    begin "${name}"
    next
    fetch "http://${site}/got/${ID}" "${level}" '"method":"POST","body":"order=1","headers":{"Content-Type":"application/x-www-form-urlencoded"}'
    seen "${name}"
    [ "${STATUS}" = 200 ] || note "${name}: the answer: ${BODY:0:300}"
    local got
    got="$(served "${site}" | grep --count "GOT POST /got/${ID} ")"
    if [ "${got}" -ge 1 ] && died "${SINCE}"; then
        note "${name}: the site received the POST ${got} times"
    else
        not_met "${name}: the site got the POST and the proxy died"
    fi
    restore
    serves "${level}" http "${site}" "${name}: afterwards the site is read again"
}

# One proxy takes the CONNECT and then says and closes nothing, with the
# shipped timeouts and retries.
hang_one() { # level site
    local level="$1" site="$2" name="L$1 one proxy hangs"
    fresh
    begin "${name}"
    arm "${site}" hang
    next
    fetch "https://${site}/ok/${ID}" "${level}"
    seen "${name}"
    disarm "${site}"
    if ! hung "${SINCE}"; then
        not_met "${name}: a proxy hung"
    else
        equal "${name}: the hung attempt is the proxy's" "$(first_attempt)" provider_error/proxy_failed
        if [ "${level}" = 0 ]; then
            equal "${name}: no other address was asked for the site" "$(proxies_asked "${SINCE}" "CONNECT ${site}:443")" 1
        else
            if [ "$(value .outcome)" = ok ] && has "KEND-${ID}"; then pass "${name}: the retry read the whole page"; else fail "${name}: the retry read the whole page" "$(summary)"; fi
            check "${name}: the retry is another persona's" '(.attempts | length) >= 2 and .attempts[0].persona != .attempts[-1].persona'
        fi
    fi
    for p in "${PROXIES[@]}"; do pctl "${p}" die > /dev/null 2>&1; done
    restore
}

# Every proxy hangs, three fetches of one attempt each: whose failure it was,
# whether the pool probes the proxy, whether the site was paused for it.
hang_all() { # level site
    local level="$1" site="$2" name="L$1 every proxy hangs" i hung_proxy met=no
    serves "${level}" http "${site}" "${name}: the site is read before"
    serves "${level}" https "${site}" "${name}: and over https"
    fresh
    begin "${name}"
    arm "${site}" hangall
    for i in 1 2 3; do
        SINCE="$(now)"
        next
        fetch "https://${site}/ok/${ID}" "${level}" '"max_retries":0'
        seen "${name}, fetch ${i}"
        [ "${i}" = 1 ] || continue
        if ! hung "${SINCE}"; then
            not_met "${name}: a proxy hung"
            continue
        fi
        met=yes
        equal "${name}: the attempt is the proxy's" "$(first_attempt)" provider_error/proxy_failed
        # One attempt, so the caller's wait is its time (`attempts[].total_ms`
        # of a failed http attempt is 0). Level 2 has no bound here: the
        # browser dials again after each 502, up to the attempt's own 60 s.
        if [ "${level}" != 2 ]; then
            check "${name}: it ended before the attempt's own 30 s" "${TOOK} < 29"
        else
            note "${name}: the attempt took $(value '.attempts[0].total_ms') ms"
        fi
        hung_proxy="$(plog "${SINCE}" | awk '$3 == "HANG" { print $1; exit }')"
        # The periodic probe is an hour away: one that comes now was asked for.
        probed() { logged "${SINCE}" "^${hung_proxy} [^ ]+ REQ .* GET http://world.kage.test:8089/ip"; }
        local end=$((SECONDS + 45))
        until probed || [ "${SECONDS}" -ge "${end}" ]; do sleep 1; done
        if probed; then pass "${name}: the pool is told and probes that proxy"; else fail "${name}: the pool is told and probes that proxy" "no probe through ${hung_proxy} in 45 s"; fi
    done
    disarm "${site}"
    next
    fetch "http://${site}/ok/${ID}" "${level}"
    note "${name}: the next fetch: $(summary), ${TOOK} s"
    if [ "${met}" = yes ]; then
        check "${name}: no server-error pause holds the site afterwards (the fetch is read within 20 s)" \
            ".outcome == \"ok\" and ${TOOK} < 20"
    fi
    for p in "${PROXIES[@]}"; do pctl "${p}" die > /dev/null 2>&1; done
    restore
}

# --- the levels --------------------------------------------------------------

for level in 0 1 2; do
    site="${SITES[${level}]}"
    other="${SITES[$((level + 3))]}"
    echo "==> level ${level}, on ${site}"
    serves "${level}" http "${site}" "L${level}: the control, a page over http through the try's proxies"
    serves "${level}" https "${site}" "L${level}: the control, a page over https"
    unasked "${level}" "${site}"
    connected "${level}" "${site}"
    if [ "${level}" = 2 ]; then
        for engine in chromium firefox; do
            broken 2 "${site}" http head "${engine}"
            for scheme in http https; do
                broken 2 "${site}" "${scheme}" len "${engine}"
                broken 2 "${site}" "${scheme}" chunk "${engine}"
            done
        done
    else
        broken "${level}" "${site}" http head
        for scheme in http https; do
            broken "${level}" "${site}" "${scheme}" len
            broken "${level}" "${site}" "${scheme}" chunk
        done
        posted "${level}" "${site}"
    fi
    kept "${level}" "${site}"
    idle "${level}" "${site}"
    hang_one "${level}" "${site}"
    hang_all "${level}" "${other}"
done

echo "==> the provider's password stayed with Kage"
klog kage > "${WORK}/kage.log"
basic="$(printf 'provider-a:e2e-only-a' | base64)"
found=no
[ -s "${WORK}/kage.log" ] && [ -s "${WORK}/answers" ] || found="nothing to search"
for one in e2e-only-a e2e-only-b e2e-only-c "${basic}"; do
    if grep --quiet --fixed-strings -- "${one}" "${WORK}/kage.log" "${WORK}/answers"; then found=yes; fi
done
equal "no log line of Kage and no answer has a provider's password" "${found}" no
for site in "${SITES[@]}"; do served "${site}" > "${OUT}/${site}.log"; done
finish
