#!/usr/bin/env bash
# try: a proxy that stalls, after F517: https at levels 0, 1, 2 (Firefox, Chromium): reason, time, who is charged, pool told, next fetch; late CONNECTs; one of three; config check
# limit: 55m
set -uo pipefail
source "${QA3}/lib.sh"

# The three proxies of the world are the try's own. They serve the sites
# themselves, https behind their CONNECT for any name sNN.test, and their mode
# can be switched while they run:
#   silent         takes the connection, reads the request and never answers
#   half           sends part of a response head and then nothing
#   hangup         drops the connection
#   late10, late18 answers, 10 or 18 s late (within forwarder.connect_timeout, 20 s)
# and "unreachable", which is no mode of theirs: no packet between kage and the
# proxy, so no connection is made at all.
#
# What is not as shipped (the connect timeouts are):
#   timeout_ms 30000 in the requests (the http path's default; a browser's is 60000)
#   proxies.health.interval 30m: a probe seen after an attempt is one it asked for
#   scheduler.server_errors: after 1 (shipped 3) and pause 150s (shipped 30s), so
#     that ONE attempt charged to a site shows, and the pause outlasts the wait
#     for the probe. A control shows that a charged attempt is seen.
# A plain http:// page and a timeout_ms below 25 s still end as the site's
# timeout (F569, open): printed, never checked.

TMP="$(mktemp --directory /tmp/qa3-070.XXXXXX)"
trap 'rm -rf "${TMP}"' EXIT

# --- an authority and one certificate for the sites (never printed) ---------
(
    cd "${TMP}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Kage QA 070 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=s01.test" &&
        {
            printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName='
            printf 'DNS:s%02d.test,' $(seq 1 98)
            printf 'DNS:s99.test\n'
        } > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext
) > /dev/null 2>&1 || { echo "BROKEN no certificate could be made"; exit 3; }

cat > "${TMP}/proxy.mjs" << 'EOF'
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';

const [user, pass] = process.argv.slice(2);
const expected = `Basic ${Buffer.from(`${user}:${pass}`).toString('base64')}`;
let mode = 'ok';

const HTML =
  '<!doctype html><html><head><title>A page</title><link rel="icon" href="data:,"></head><body><h1>A page</h1><p>An ordinary page with a few words of plain text, so that it reads as a page and as nothing else.</p></body></html>';
function site(req, res) {
  const path = new URL(req.url, 'http://site.invalid').pathname;
  if (path !== '/p' && path !== '/after' && path !== '/five') {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(path === '/five' ? 500 : 200, { 'content-type': 'text/html; charset=utf-8' });
  res.end(HTML);
}
https
  .createServer({ key: fs.readFileSync('/try/leaf.key'), cert: fs.readFileSync('/try/leaf.pem') }, (req, res) => {
    console.log(`SERVED ${req.headers.host}${req.url}`);
    site(req, res);
  })
  .on('tlsClientError', () => {})
  .listen(9443, '127.0.0.1');

// The world's own echo, for the probes, and the fixture, for the self-tests.
const relayed = ['world.kage.test:8089', 'fixture.kage.test:8088'];
const held = (socket, what) => {
  const since = Date.now();
  socket.once('close', () => console.log(`CLOSED ${what} after ${Math.round((Date.now() - since) / 1000)} s`));
};

function plain(req, res) {
  if (req.socket.destroyed) return;
  const url = new URL(req.url);
  if (req.headers['proxy-authorization'] !== expected) {
    res.writeHead(407, { 'proxy-authenticate': 'Basic realm="provider"', connection: 'close' }).end();
    return;
  }
  if (/^s\d\d\.test$/.test(url.hostname)) return site(req, res);
  if (!relayed.includes(`${url.hostname}:${url.port || '80'}`)) {
    res.writeHead(403, { connection: 'close' }).end();
    return;
  }
  const headers = { ...req.headers };
  delete headers['proxy-authorization'];
  delete headers['proxy-connection'];
  const upstream = http.request(
    { host: url.hostname, port: Number(url.port || 80), method: req.method, path: url.pathname + url.search, headers },
    (answer) => {
      res.writeHead(answer.statusCode ?? 502, answer.rawHeaders);
      answer.pipe(res);
    },
  );
  upstream.on('error', () => {
    if (!res.headersSent) res.writeHead(502);
    res.end();
  });
  req.pipe(upstream);
}

function open(req, socket, head) {
  if (socket.destroyed || socket.writableEnded) return;
  if (req.headers['proxy-authorization'] !== expected) {
    socket.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="provider"\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  if (!/^s\d\d\.test:443$/.test(req.url)) {
    socket.end('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  const upstream = net.connect(9443, '127.0.0.1', () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on('error', () => socket.destroy());
  socket.on('close', () => upstream.destroy());
}

const server = http.createServer((req, res) => {
  if (req.url.startsWith('/')) {
    const asked = req.url.match(/^\/__mode\/(ok|silent|half|hangup|late10|late18)$/);
    if (asked) mode = asked[1];
    res.writeHead(200).end(mode);
    return;
  }
  console.log(`SAW ${req.method} ${req.url} mode=${mode}`);
  if (mode === 'ok') return plain(req, res);
  if (mode === 'hangup') return void req.socket.destroy();
  held(req.socket, req.url);
  if (mode === 'silent') return;
  if (mode === 'half') return void req.socket.write('HTTP/1.1 200 OK\r\nContent-Type: text/ht');
  setTimeout(() => plain(req, res), Number(mode.slice(4)) * 1000);
});
server.on('connect', (req, socket, head) => {
  socket.on('error', () => {});
  console.log(`SAW CONNECT ${req.url} mode=${mode}`);
  if (mode === 'ok') return open(req, socket, head);
  if (mode === 'hangup') return void socket.destroy();
  if (mode.startsWith('late')) return void setTimeout(() => open(req, socket, head), Number(mode.slice(4)) * 1000);
  held(socket, req.url);
  // Read, so that Kage hanging up is seen.
  socket.on('end', () => socket.end());
  socket.resume();
  if (mode === 'half') socket.write('HTTP/1.1 200 Connection Established\r\n');
});
server.on('clientError', (error, socket) => socket.destroy());
server.listen(3128, '0.0.0.0');
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
EOF
# The folder is outside OUT and goes with the try; the containers run as users of their own.
chmod 755 "${TMP}"
chmod 644 "${TMP}/proxy.mjs" "${TMP}/ca.pem" "${TMP}/leaf.pem" "${TMP}/leaf.key"

ALIASES="$(printf 's%02d.test, ' $(seq 1 99))"
{
    echo "services:"
    echo "  kage:"
    echo "    environment:"
    echo "      KAGE__HTTP__CA_FILE: /run/qa/ca.pem"
    echo "    volumes:"
    echo "      - ${TMP}/ca.pem:/run/qa/ca.pem:ro"
    echo "  responder:"
    echo "    networks:"
    echo "      default:"
    echo "        aliases: [${ALIASES%, }]"
    for x in a b c; do
        echo "  proxy-${x}:"
        echo "    volumes:"
        echo "      - ${TMP}:/try:ro"
        echo "    command: [/try/proxy.mjs, provider-${x}, e2e-only-${x}]"
    done
} > "${TMP}/overlay.yaml"

FIREFOX='[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]'
CHROMIUM='[{engine="chromium",os="linux",weight=100}]'

# --- the proxies ------------------------------------------------------------

CUT=''
# stall <mode> <a|b|c ...>
stall() {
    local mode="$1" x
    shift
    for x in "$@"; do
        if [ "${mode}" = unreachable ]; then
            cut_off kage "proxy-${x}"
            CUT="${CUT} ${x}"
        elif [ "$(get "http://proxy-${x}:3128/__mode/${mode}")" != "${mode}" ]; then
            _bench "proxy-${x} did not take the mode ${mode}"
        fi
    done
}
normal() {
    local x
    for x in a b c; do get "http://proxy-${x}:3128/__mode/ok" > /dev/null; done
    for x in ${CUT}; do heal kage "proxy-${x}"; done
    if [ -n "${CUT}" ]; then
        CUT=''
        # The documented memory of a proxy that could not be reached (F159).
        sleep 16
    fi
}
_usable() {
    cli proxy health > /dev/null 2>&1
    [ "$(sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL AND state IN ('healthy','degraded') AND last_health->>'reachable' = 'true'")" = 3 ]
}
restore() {
    normal
    until_true 180 "all three proxies answer a probe again" _usable
}
proxy_rows() {
    sql "SELECT host, state, consecutive_failures, last_health->>'reachable', last_health->>'failure' FROM proxies WHERE retired_at IS NULL ORDER BY host"
}

# --- the requests -----------------------------------------------------------

N=0
S=''
new_site() {
    N=$((N + 1))
    S="$(printf 's%02d' "${N}")"
}
# ask <url> <level> <retries> [timeout_ms]: and, when the fetch became a job, its result.
ask() {
    CALL_LIMIT=200 fetch "$1" "$2" "\"max_retries\":$3,\"timeout_ms\":${4:-30000}"
    if [ "${STATUS}" = 202 ]; then
        local id
        id="$(value .id)"
        _finished() { call GET "/v1/results/${id}" && [ "$(value '.outcome // empty')" != '' ]; }
        until_true 300 "the carried fetch ended" _finished
    fi
}
said_of() { echo "$(value .outcome) $(value '.reason // "-"')"; }
# rows: of every attempt for this site's /p: proxy|outcome|reason|seconds. At
# level 0 there is no persona: the proxy is the site's plain exit, which in this
# world (no exit of the pool's own) is its scout's.
rows() {
    sql "SELECT coalesce(p.host, x.host, y.host, '-'), a.outcome, coalesce(a.reason, '-'), round(extract(epoch FROM a.finished_at - a.started_at))
         FROM attempts a JOIN requests r ON r.id = a.request_id
         LEFT JOIN personas pe ON pe.id = a.persona_id LEFT JOIN proxies p ON p.id = pe.proxy_id
         LEFT JOIN site_exits e ON e.site = r.domain AND a.persona_id IS NULL LEFT JOIN proxies x ON x.id = e.proxy_id
         LEFT JOIN site_scouts c ON c.site = r.domain AND a.persona_id IS NULL LEFT JOIN personas q ON q.id = c.persona_id
         LEFT JOIN proxies y ON y.id = q.proxy_id
         WHERE r.url LIKE '%//${S}.test/p' ORDER BY r.created_at, a.n"
}
# gap <path before>: seconds from the end of the last attempt for that path to
# the start of the first one for /after; "none" when /after made no attempt.
gap() {
    sql "SELECT coalesce(round(extract(epoch FROM
           (SELECT min(a.started_at) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%//${S}.test/after')
         - (SELECT max(a.finished_at) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%//${S}.test$1')))::text, 'none')"
}
# saw: the proxies that were asked for this site, by their own logs.
saw() {
    local x got=''
    for x in a b c; do
        if [ "$(klog "proxy-${x}" | grep -c "^SAW .*${S}\.test")" -gt 0 ]; then got="${got}${x}"; fi
    done
    echo "${got}"
}
hung_up() {
    local x
    for x in a b c; do klog "proxy-${x}" | grep "^CLOSED ${S}\.test" | sed "s/^/     proxy-${x}: kage let go: /"; done
}
# late_in_the_day: nothing new is begun when the limit is near.
late_in_the_day() { [ "${SECONDS}" -gt 2950 ]; }

# one <mode> <level> <seconds an attempt may take> [a word for the label]:
# all three proxies stall.
one() {
    local mode="$1" level="$2" bound="$3"
    local label="${1} L${2}${4:+ ($4)}"
    if late_in_the_day; then skip "${label}: no time left"; return; fi
    restore
    [ "${HELD}" = true ] || return
    new_site
    local since got used attempts distinct longest list count apart
    since="$(sql 'SELECT now()')"
    stall "${mode}" a b c
    ask "https://${S}.test/p" "${level}" 1
    got="$(rows)"
    attempts="$(grep -c . <<< "${got}")"
    used="$(cut -d '|' -f 1 <<< "${got}" | grep '^proxy-' | sort -u | tr '\n' ' ')"
    distinct="$(wc -w <<< "${used}")"
    longest="$(cut -d '|' -f 4 <<< "${got}" | sort -n | tail -n 1)"
    note "${label}: ${S}, HTTP ${STATUS} after ${TOOK} s: $(said_of); attempts (proxy|outcome|reason|seconds): $(tr '\n' ' ' <<< "${got}")"
    hung_up
    # The control: an attempt was made, and the stalling proxy is the one that
    # was asked (or, with no packet between, the one that never heard).
    if [ "${attempts}" -eq 0 ]; then
        not_met "${label}: no attempt was made"
        return
    fi
    if [ "${mode}" = unreachable ]; then
        if [ -n "$(saw)" ]; then not_met "${label}: the request reached a proxy though it was cut off"; return; fi
    elif [ -z "$(saw)" ]; then
        not_met "${label}: no proxy was asked for ${S}.test"
        return
    fi
    equal "${label}: ends provider_error, proxy_failed" "$(said_of)" "provider_error proxy_failed"
    equal "${label}: every attempt is the proxy's, none the site's" \
        "$(cut -d '|' -f 3 <<< "${got}" | sort -u | tr '\n' ' ')" "proxy_failed "
    equal "${label}: each attempt ends within ${bound} s (longest ${longest} s)" "$([ "${longest:-999}" -le "${bound}" ] && echo yes)" yes
    if [ "${level}" = 0 ]; then
        equal "${label}: tried twice, from the site's one exit" "${attempts} ${distinct}" "2 1"
        if [ "${mode}" != unreachable ]; then
            equal "${label}: by the proxies' own logs, only that exit was asked" "proxy-$(saw) " "${used}"
        fi
    else
        equal "${label}: tried again by another persona, on another proxy" "${attempts} ${distinct}" "2 2"
    fi
    list="$(sed 's/[^ ][^ ]*/'\''&'\''/g; s/ $//; s/ /,/g' <<< "${used}")"
    count="${distinct}"
    _told() {
        [ "$(sql "SELECT count(*) FROM proxies WHERE host IN (${list:-''}) AND state <> 'healthy' AND last_health->>'reachable' = 'false' AND (last_health->>'checked_at')::timestamptz > '${since}'")" = "${count}" ]
    }
    local end=$((SECONDS + 90))
    while ! _told && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
    equal "${label}: the pool is told: ${used}probed since, found dead, no longer healthy" "$([ "${count}" -gt 0 ] && _told && echo yes)" yes
    note "proxies (host|state|failures|reachable|failure): $(proxy_rows | tr '\n' ' ')"
    restore
    ask "https://${S}.test/after" "${level}" 0
    apart="$(gap /p)"
    note "${label}: the next fetch of the site: $(said_of), ${TOOK} s, begun ${apart} s after the failed attempt (a paused site: 150 s or more)"
    equal "${label}: its next fetch through a proxy that answers is ok" "$(value .outcome)" ok
    if [ "${PAUSE_SEEN}" = true ]; then
        equal "${label}: the site was not paused" "$([ "${apart}" != none ] && [ "${apart}" -lt 140 ] && echo yes)" yes
    else
        not_met "${label}: the site was not paused (the control did not see a pause)"
    fi
}

# late <mode> <delay s> <level> [word]: every CONNECT is answered late, in time.
late() {
    local mode="$1" delay="$2" level="$3"
    local label="${1} L${3}${4:+ ($4)}"
    if late_in_the_day; then skip "${label}: no time left"; return; fi
    restore
    [ "${HELD}" = true ] || return
    new_site
    stall "${mode}" a b c
    ask "https://${S}.test/p" "${level}" 0
    local got seconds
    got="$(rows)"
    seconds="$(cut -d '|' -f 4 <<< "${got}" | head -n 1)"
    note "${label}: ${S}, ${TOOK} s: $(said_of); $(tr '\n' ' ' <<< "${got}")"
    if [ -z "$(saw)" ] || [ "${seconds:-0}" -lt $((delay - 1)) ]; then
        # An attempt that ended before the delay was over is a failure too.
        if [ "$(value .outcome)" = ok ]; then not_met "${label}: the CONNECT was not held for ${delay} s"; return; fi
    fi
    equal "${label}: the page is read" "$(said_of)" "ok -"
    equal "${label}: no proxy is marked for it" \
        "$(sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL AND (consecutive_failures > 0 OR last_health->>'reachable' = 'false')")" 0
}

fresh_kage() {
    restore
    svc restart kage > /dev/null 2>&1
    ready 180 3
}

# next_waits <level> [word]: proxy-a alone says nothing. Requests for new sites
# until one has met it, then four more.
next_waits() {
    local level="$1"
    local label="one of three silent, L${1}${2:+ ($2)}"
    if late_in_the_day; then skip "${label}: no time left"; return; fi
    fresh_kage
    stall silent a
    local i hit='' got said='' again=0 others=''
    for i in $(seq 1 10); do
        new_site
        ask "https://${S}.test/p" "${level}" 2
        got="$(rows)"
        note "${label}: request ${i}, ${TOOK} s: $(said_of); $(tr '\n' ' ' <<< "${got}")"
        if grep -q "^proxy-a|" <<< "${got}"; then
            hit="$(grep "^proxy-a|" <<< "${got}" | head -n 1)"
            said="$(said_of)"
            break
        fi
    done
    if [ -z "${hit}" ]; then
        not_met "${label}: no request of ten was sent to the silent proxy"
        return
    fi
    equal "${label}: the attempt on the silent proxy is proxy_failed" "$(cut -d '|' -f 3 <<< "${hit}")" proxy_failed
    equal "${label}: that request is answered by another persona" "${said}" "ok -"
    for i in 1 2 3 4; do
        new_site
        ask "https://${S}.test/p" "${level}" 2
        got="$(rows)"
        note "${label}: next ${i}, ${TOOK} s: $(said_of); $(tr '\n' ' ' <<< "${got}")"
        if grep -q "^proxy-a|" <<< "${got}"; then again=$((again + 1)); fi
        others="${others}$(value .outcome) "
    done
    equal "${label}: none of the next four goes to the silent proxy" "${again}" 0
    equal "${label}: the next four are ok" "${others}" "ok ok ok ok "
}

# start_world <mix>: and the browsers trust the sites' authority.
start_world() {
    up "--overlay=${TMP}/overlay.yaml" "KAGE__PERSONAS__MIX=$1" KAGE__PROXIES__HEALTH__INTERVAL=30m \
        KAGE__SCHEDULER__SERVER_ERRORS__AFTER=1 KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=150s || exit 3
    sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${TMP}/ca.pem" 2>&1 | sed 's/^/     /'
    svc restart browser-chromium browser-firefox > /dev/null 2>&1
    both_healthy() { healthy browser-chromium && healthy browser-firefox; }
    until_true 180 "both sidecars are healthy again" both_healthy
    ready 180 3
}
# control <level>: with the proxies answering, an https page is read through one.
control() {
    new_site
    ask "https://${S}.test/p" "$1" 0
    must equal "control L$1: with the proxies answering an https page is read" "$(said_of) $([ -n "$(saw)" ] && echo through-a-proxy)" "ok - through-a-proxy"
}

# --- Firefox personas -------------------------------------------------------

start_world "${FIREFOX}"

# --- part 4: the configuration ----------------------------------------------

# check_config [value of http.connect_timeout]: `kage config check` beside the
# server, with the world's own configuration; leaves CODE and SAID.
check_config() {
    if [ -n "${1:-}" ]; then
        SAID="$(dc exec -T --env "KAGE__HTTP__CONNECT_TIMEOUT=$1" kage /usr/local/bin/kage config check 2>&1 < /dev/null)"
    else
        SAID="$(cli config check 2> /dev/null < /dev/null)"
    fi
    CODE=$?
}
refused_naming() {
    echo "$([ "${CODE}" -ne 0 ] && echo refused) $(grep --quiet 'http\.connect_timeout .*longer than forwarder\.connect_timeout' <<< "${SAID}" && echo named)"
}
check_config
equal "config check: the defaults pass" "${CODE}" 0
equal "config check: the default http.connect_timeout is 25s" "$(jq --raw-output .config.http.connect_timeout <<< "${SAID}")" 25s
for short in 15s 20s; do
    check_config "${short}"
    equal "config check: http.connect_timeout ${short} is refused and both fields are named" "$(refused_naming)" "refused named"
    note "$(grep -m 1 'connect_timeout' <<< "${SAID}" | head -c 300)"
done
check_config 21s
equal "config check: http.connect_timeout 21s passes" "${CODE}" 0

for level in 0 1 2; do control "${level}"; done

# The control of "not paused": an attempt that IS charged to a site shows.
new_site
ask "https://${S}.test/five" 0 0
note "control of the pause: the site's own 500: $(said_of), status $(value .status)"
ask "https://${S}.test/after" 0 0
apart="$(gap /five)"
PAUSE_SEEN=false
if { [ "${apart}" != none ] && [ "${apart}" -ge 149 ]; } || [ "$(said_of)" = "provider_error server_errors" ]; then
    PAUSE_SEEN=true
    pass "control: after one attempt charged to a site its next fetch is held or refused (began ${apart} s after)"
else
    not_met "control: no pause was seen after a site's own 500: $(said_of), begun ${apart} s after"
fi

# part 3
next_waits 1
next_waits 2

# part 1
fresh_kage
#   mode        level bound
one silent      0 24
one silent      1 24
one silent      2 35
one hangup      0 10
one hangup      1 10
one hangup      2 15
one unreachable 0 12
one unreachable 2 25
one half        0 24
one half        2 35

# part 2
late late10 10 0
late late10 10 2
late late18 18 0
late late18 18 1
late late18 18 2

# Printed, not checked: once every persona has asked a site, nobody may be its
# scout, and level 0 of that site has no exit (spec §25). The first run of this
# try read that as a pause: here is the reason as it is given.
if ! late_in_the_day; then
    restore
    new_site
    stall silent a b c
    ask "https://${S}.test/p" 2 2
    note "three personas at L2, silent: $(said_of); $(rows | tr '\n' ' ')"
    restore
    ask "https://${S}.test/after" 0 0
    note "then L0 of the same site: $(said_of), retry_at $(value '.retry_at // "-"')"
fi

# --- Chromium ---------------------------------------------------------------

if late_in_the_day; then
    skip "chromium: no time left"
else
    normal
    stack down "${WORLD}" > /dev/null 2>&1
    WORLD=x
    start_world "${CHROMIUM}"
    control 2
    one silent 2 35 chromium
    one hangup 2 15 chromium
    one unreachable 2 25 chromium
    one half 2 35 chromium
    late late18 18 2 chromium
    next_waits 2 chromium
fi

# --- F569, open: printed, not checked ---------------------------------------

if ! late_in_the_day; then
    restore
    new_site
    stall silent a b c
    ask "http://${S}.test/p" 0 0
    note "F569, not a check: plain http, silent proxy, L0: $(said_of), ${TOOK} s"
    new_site
    ask "https://${S}.test/p" 0 0 15000
    note "F569, not a check: https, silent proxy, L0, timeout_ms 15000: $(said_of), ${TOOK} s"
fi
normal
finish
