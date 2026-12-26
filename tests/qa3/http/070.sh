#!/usr/bin/env bash
# try: a proxy that stalls (no answer, half a head, an answer after 22 s, no connection): levels 0, 1, 2, http and https: how long, which reason, who is blamed, kage proxy list
# limit: 60m
set -uo pipefail
source "${QA3}/lib.sh"

# The three proxies of the world are the try's own, with a mode that can be
# switched while they run:
#   silent  takes the connection, reads the request and never answers
#   half    sends part of a response head and then nothing
#   late    does everything, 22 s late (past forwarder.connect_timeout, 20 s)
# and "drop", which is no mode of theirs: no packet between kage and the proxy,
# so no connection is made at all.
#
# One thing is not as shipped in every request: timeout_ms is 30000 (the http
# path's default; a browser attempt's is 60000). It bounds the time to reach the
# page; http.connect_timeout (15 s) and forwarder.connect_timeout (20 s), which
# the expectations are about, stay as shipped. proxies.health.interval is 30m, so
# that a probe seen after an attempt is one the attempt asked for.

TMP="$(mktemp --directory /tmp/qa3-070.XXXXXX)"
chmod 755 "${TMP}"
trap 'rm -rf "${TMP}"' EXIT

cat > "${TMP}/proxy.mjs" << 'EOF'
import http from 'node:http';
import net from 'node:net';

const [user, pass] = process.argv.slice(2);
const expected = `Basic ${Buffer.from(`${user}:${pass}`).toString('base64')}`;
const LATE_MS = 22000;
let mode = 'ok';
// The fixture's pages too: a persona's self-test reads them through its proxy.
const others = ['world.kage.test:8089', 'fixture.kage.test:8088', 'echo.kage.test:8443'];
const allowed = (t) => others.includes(t) || /^s\d\d\.test:(8091|8443)$/.test(t);
const held = (socket, what) => {
  const since = Date.now();
  socket.once('close', () => console.log(`CLOSED ${what} after ${Math.round((Date.now() - since) / 1000)} s`));
};

function relay(req, res) {
  if (req.socket.destroyed) return;
  const url = new URL(req.url);
  if (req.headers['proxy-authorization'] !== expected) {
    res.writeHead(407, { 'proxy-authenticate': 'Basic realm="provider"', connection: 'close' }).end();
    return;
  }
  if (!allowed(`${url.hostname}:${url.port || '80'}`)) {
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
  if (socket.destroyed) return;
  if (req.headers['proxy-authorization'] !== expected) {
    socket.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="provider"\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  if (!allowed(req.url)) {
    socket.end('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  const [host, port] = req.url.split(':');
  const upstream = net.connect(Number(port), host, () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on('error', () => socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n'));
  socket.on('close', () => upstream.destroy());
}

const server = http.createServer((req, res) => {
  if (req.url.startsWith('/')) {
    const asked = req.url.match(/^\/__mode\/(ok|silent|half|late)$/);
    if (asked) mode = asked[1];
    res.writeHead(200).end(mode);
    return;
  }
  console.log(`SAW ${req.method} ${req.url} mode=${mode}`);
  if (mode === 'ok') return relay(req, res);
  held(req.socket, req.url);
  if (mode === 'silent') return;
  if (mode === 'half') return void req.socket.write('HTTP/1.1 200 OK\r\nContent-Type: text/ht');
  setTimeout(() => relay(req, res), LATE_MS);
});
server.on('connect', (req, socket, head) => {
  socket.on('error', () => {});
  console.log(`SAW CONNECT ${req.url} mode=${mode}`);
  if (mode === 'ok') return open(req, socket, head);
  held(socket, req.url);
  // Read, so that Kage hanging up is seen.
  socket.on('end', () => socket.end());
  socket.resume();
  if (mode === 'silent') return;
  if (mode === 'half') return void socket.write('HTTP/1.1 200 Connection Established\r\n');
  setTimeout(() => open(req, socket, head), LATE_MS);
});
server.on('clientError', (error, socket) => socket.destroy());
server.listen(3128, '0.0.0.0');
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
EOF
chmod 644 "${TMP}/proxy.mjs"

# Sites of their own, all the responder's: a new one for every request, so
# that nothing kept from the one before (a connection, a pause) is in the way.
ALIASES="$(printf 's%02d.test, ' $(seq 1 99))"
{
    echo "services:"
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

FIREFOX='[{engine="firefox",os="windows",weight=50},{engine="firefox",os="macos",weight=50}]'
CHROMIUM='[{engine="chromium",os="linux",weight=100}]'

HTML='<!doctype html><html><head><title>A page</title></head><body><h1>A page</h1><p>An ordinary page with a few words of plain text, so that it reads as a page and as nothing else.</p></body></html>'
pages() {
    local path
    for path in /p /after; do
        page "$(jq -cn --arg p "${path}" --arg b "${HTML}" '{path: $p, headers: {"content-type": "text/html; charset=utf-8"}, body: $b}')"
    done
}

# --- the proxies ------------------------------------------------------------

CUT=''
# stall <mode> <a|b|c ...>
stall() {
    local mode="$1" x
    shift
    for x in "$@"; do
        if [ "${mode}" = drop ]; then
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
url_of() { if [ "$1" = https ]; then echo "https://${S}.test:8443/p"; else echo "http://${S}.test:8091/p"; fi; }
# ask <url> <level> <retries>: and, when the fetch became a job, its result.
ask() {
    CALL_LIMIT=200 fetch "$1" "$2" "\"max_retries\":$3,\"timeout_ms\":30000"
    if [ "${STATUS}" = 202 ]; then
        local id
        id="$(value .id)"
        _finished() { call GET "/v1/results/${id}" && [ "$(value '.outcome // empty')" != '' ]; }
        until_true 300 "the carried fetch ended" _finished
    fi
}
# rows: of every attempt for this site's /p: proxy|outcome|reason|seconds.
rows() {
    sql "SELECT coalesce(p.host, x.host, '-'), a.outcome, coalesce(a.reason, '-'), round(extract(epoch FROM a.finished_at - a.started_at))
         FROM attempts a JOIN requests r ON r.id = a.request_id
         LEFT JOIN personas pe ON pe.id = a.persona_id LEFT JOIN proxies p ON p.id = pe.proxy_id
         LEFT JOIN site_exits e ON e.site = r.domain AND a.persona_id IS NULL LEFT JOIN proxies x ON x.id = e.proxy_id
         WHERE r.url LIKE '%//${S}.test:%/p' ORDER BY r.created_at, a.n"
}
# saw: the proxies that were asked for this site, by their own logs.
saw() {
    local x got=''
    for x in a b c; do
        if [ "$(klog "proxy-${x}" | grep -c "^SAW .*${S}\.test:")" -gt 0 ]; then got="${got}${x}"; fi
    done
    echo "${got}"
}
hung_up() {
    local x
    for x in a b c; do klog "proxy-${x}" | grep "^CLOSED .*${S}\.test:" | sed "s/^/     proxy-${x}: kage let go: /"; done
}
# late_in_the_day: nothing new is begun when the limit is near.
late_in_the_day() { [ "${SECONDS}" -gt 3150 ]; }

# one <mode> <http|https> <level> <retries> <ok|fail> <seconds an attempt may
# take> <after: told|pause|none> [a word for the label]
one() {
    local mode="$1" scheme="$2" level="$3" retries="$4" want="$5" bound="$6" after="$7"
    local label="${1} ${2} L${3}${8:+ ($8)}"
    if late_in_the_day; then skip "${label}: no time left"; return; fi
    restore
    [ "${HELD}" = true ] || return
    new_site
    local since got used attempts distinct longest
    since="$(sql 'SELECT now()')"
    stall "${mode}" a b c
    ask "$(url_of "${scheme}")" "${level}" "${retries}"
    got="$(rows)"
    attempts="$(grep -c . <<< "${got}")"
    used="$(cut -d '|' -f 1 <<< "${got}" | sort -u | grep . | tr '\n' ' ')"
    distinct="$(wc -w <<< "${used}")"
    longest="$(cut -d '|' -f 4 <<< "${got}" | sort -n | tail -n 1)"
    note "${label}: ${S}, HTTP ${STATUS} after ${TOOK} s: $(value .outcome) $(value '.reason // "-"'); attempts (proxy|outcome|reason|seconds): $(tr '\n' ' ' <<< "${got}")"
    hung_up
    # The control: the attempt was made, and the proxy that was to stall is the
    # one that was asked (or, with no packet between, the one that never heard).
    if [ "${attempts}" -eq 0 ]; then
        not_met "${label}: no attempt was made"
        return
    fi
    if [ "${mode}" = drop ]; then
        if [ -n "$(saw)" ]; then not_met "${label}: the request reached a proxy though it was cut off"; return; fi
    elif [ -z "$(saw)" ]; then
        not_met "${label}: no proxy was asked for ${S}.test"
        return
    fi
    if [ "${want}" = ok ]; then
        equal "${label}: an answer within the limits is taken: the page is read" "$(value .outcome)" ok
    else
        equal "${label}: ends provider_error, proxy_failed" "$(value .outcome) $(value '.reason // "-"')" "provider_error proxy_failed"
        equal "${label}: no attempt is one the site is charged with (all proxy_failed)" \
            "$(cut -d '|' -f 3 <<< "${got}" | sort -u | tr '\n' ' ')" "proxy_failed "
        equal "${label}: each attempt ends within ${bound} s (longest ${longest} s)" "$([ "${longest:-999}" -le "${bound}" ] && echo yes)" yes
        if [ "${level}" = 0 ]; then
            equal "${label}: level 0 is tried $((retries + 1)) times, from one exit" "${attempts} ${distinct}" "$((retries + 1)) 1"
        else
            equal "${label}: each retry is another persona's, on another proxy" "${attempts} ${distinct}" "$((retries + 1)) $((retries + 1))"
        fi
    fi
    case "${after}" in
    told)
        local list count
        list="$(sed 's/[^ ][^ ]*/'\''&'\''/g; s/ $//; s/ /,/g' <<< "${used}")"
        count="${distinct}"
        _told() {
            [ "$(sql "SELECT count(*) FROM proxies WHERE host IN (${list}) AND last_health->>'reachable' = 'false' AND (last_health->>'checked_at')::timestamptz > '${since}'")" = "${count}" ]
        }
        local end=$((SECONDS + 100))
        while ! _told && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
        equal "${label}: the pool is told: the server probes ${used}and finds it dead" "$(_told && echo yes)" yes
        note "proxies (host|state|failures|reachable|failure): $(proxy_rows | tr '\n' ' ')"
        ;;
    pause)
        normal
        local before="${S}"
        ask "http://${before}.test:8091/after" 0 0
        equal "${label}: the site is not paused: its next fetch is read at once (took ${TOOK} s)" \
            "$(value .outcome) $(awk -v t="${TOOK}" 'BEGIN { if (t < 10) print "quick"; else print "slow" }')" "ok quick"
        ;;
    esac
}

# --- part 0 and B: one stalled proxy of three -------------------------------

start_world() {
    up "--overlay=${TMP}/overlay.yaml" "KAGE__PERSONAS__MIX=$1" KAGE__PROXIES__HEALTH__INTERVAL=30m || exit 3
    pages
}
start_world "${FIREFOX}"

# The control of everything after: with the proxies answering, a page is read at
# each level over http, and an https request goes to a proxy as a CONNECT.
for level in 0 1 2; do
    new_site
    ask "$(url_of http)" "${level}" 0
    must equal "control L${level}: with the proxies answering the page is read" "$(value .outcome) $([ -n "$(saw)" ] && echo through-a-proxy)" "ok through-a-proxy"
done
new_site
ask "$(url_of https)" 1 0
must equal "control: https goes to a proxy as a CONNECT" \
    "$(for x in a b c; do klog "proxy-${x}" | grep "^SAW CONNECT ${S}\.test:8443"; done | head -n 1 | cut -d ' ' -f 1,2)" "SAW CONNECT"

fresh_kage() {
    restore
    svc restart kage > /dev/null 2>&1
    ready 180 3
}

# next_waits <mode> <proxy letter> <http|https> <level> <retries> <seconds a
# request that meets no stall may take> [word]: one proxy stalls; requests for
# new sites until one has met it, then four more.
next_waits() {
    local mode="$1" x="$2" scheme="$3" level="$4" retries="$5" quick="$6"
    local label="one of three: ${1} ${3} L${4}${7:+ ($7)}"
    if late_in_the_day; then skip "${label}: no time left"; return; fi
    fresh_kage
    stall "${mode}" "${x}"
    local i hit='' got outcomes='' again=0 slow=0
    for i in $(seq 1 10); do
        new_site
        ask "$(url_of "${scheme}")" "${level}" "${retries}"
        got="$(rows)"
        note "${label}: request ${i}, ${TOOK} s: $(value .outcome) $(value '.reason // "-"'); $(tr '\n' ' ' <<< "${got}")"
        if [ "${scheme}" = http ]; then outcomes="${outcomes}$(value .outcome) "; fi
        if grep -q "^proxy-${x}|" <<< "${got}"; then
            hit="$(grep "^proxy-${x}|" <<< "${got}" | head -n 1)"
            break
        fi
    done
    if [ -z "${hit}" ]; then
        not_met "${label}: no request of ten was sent to the stalled proxy"
        return
    fi
    equal "${label}: the attempt on the stalled proxy is proxy_failed" "$(cut -d '|' -f 3 <<< "${hit}")" proxy_failed
    for i in 1 2 3 4; do
        new_site
        ask "$(url_of "${scheme}")" "${level}" "${retries}"
        got="$(rows)"
        note "${label}: next ${i}, ${TOOK} s: $(value .outcome) $(value '.reason // "-"'); $(tr '\n' ' ' <<< "${got}")"
        if [ "${scheme}" = http ]; then outcomes="${outcomes}$(value .outcome) "; fi
        if grep -q "^proxy-${x}|" <<< "${got}"; then again=$((again + 1)); fi
        if awk -v t="${TOOK}" -v q="${quick}" 'BEGIN { exit !(t >= q) }'; then slow=$((slow + 1)); fi
    done
    equal "${label}: none of the next four goes to the stalled proxy or waits ${quick} s" "${again} ${slow}" "0 0"
    if [ "${scheme}" = http ]; then
        equal "${label}: every request ended ok, by another persona where need be" "$(tr ' ' '\n' <<< "${outcomes}" | grep . | sort -u | tr '\n' ' ')" "ok "
    fi
}
# https: a healthy proxy's request fails fast (nothing listens at the target).
next_waits silent a https 2 0 17
next_waits silent c https 1 0 10 "F517"
next_waits drop b http 2 2 25

# --- part A: all three stalled ----------------------------------------------

restore
svc restart kage > /dev/null 2>&1
ready 180 3

#   mode   scheme level retries want bound after
one silent https 2 2 fail 35 told
one silent https 0 2 fail 25 told "F517"
one silent https 1 2 fail 25 pause "F517"
one drop https 0 2 fail 12 pause
one drop https 1 2 fail 12 pause
one drop https 2 2 fail 25 told
one half https 2 2 fail 35 told
one half https 0 2 fail 25 pause "F517"
one late https 2 2 fail 35 pause
one late https 0 2 fail 25 pause "F517"
# Plain http has no CONNECT (F205): what a silent proxy is booked as is asked.
one silent http 0 2 fail 35 pause "plain http, cf. F205"
one silent http 1 1 fail 35 told "plain http, cf. F205"
one silent http 2 1 fail 75 none "plain http, cf. F205"
one half http 0 2 fail 35 pause "plain http, cf. F205"
one drop http 0 2 fail 12 pause
one drop http 2 2 fail 25 pause
# 22 s is past the limits of a CONNECT and within the 30 s of a whole attempt.
one late http 0 0 ok 30 none
one late http 1 0 ok 30 none
one late http 2 0 ok 45 none

# A proxy that could not be reached is not waited for twice (F159).
if ! late_in_the_day; then
    restore
    stall drop a b c
    new_site
    ask "$(url_of https)" 0 2
    first="${TOOK}"
    ask "$(url_of https)" 0 0
    note "drop: the first request ${first} s, the next at once ${TOOK} s: $(value .outcome) $(value '.reason // "-"')"
    equal "drop: the next request to a site whose proxy is cut off ends within 9 s (5 s to connect at most), proxy_failed" \
        "$(value '.reason // "-"') $(awk -v t="${TOOK}" 'BEGIN { if (t < 9) print "quick"; else print "slow" }')" "proxy_failed quick"
fi

# --- part P: what `kage proxy list` says after the next probe ----------------

for mode in silent half late drop; do
    if late_in_the_day; then skip "proxy list, ${mode}: no time left"; continue; fi
    restore
    stall "${mode}" a b c
    said="$(cli proxy health 2>&1)"
    note "kage proxy health, ${mode}: $(grep 'checked:' <<< "${said}" | head -n 1)"
    cli proxy list 2>&1 | head -n 12 | sed 's/^/     | /'
    equal "proxy list, ${mode}: the probe finds all three dead" "$(grep -o '3 checked: 0 live, 3 dead' <<< "${said}" | head -n 1)" "3 checked: 0 live, 3 dead"
    equal "proxy list, ${mode}: none is listed healthy, each with a failed check" \
        "$(sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL AND state IN ('degraded','backoff') AND last_health->>'reachable' = 'false'")" 3
    note "proxies (host|state|failures|reachable|failure): $(proxy_rows | tr '\n' ' ')"
done

# --- part C: Chromium's browser ---------------------------------------------

if late_in_the_day; then
    skip "chromium: no time left"
else
    normal
    stack down "${WORLD}" > /dev/null 2>&1
    WORLD=x
    start_world "${CHROMIUM}"
    new_site
    ask "$(url_of http)" 2 0
    must equal "control, chromium L2: with the proxies answering the page is read" "$(value .outcome)" ok
    one silent https 2 2 fail 45 pause chromium
    one half https 2 2 fail 45 told chromium
    one drop https 2 2 fail 25 pause chromium
    one silent http 2 1 fail 75 none "chromium, plain http, cf. F205"
fi
normal
finish
