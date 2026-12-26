#!/usr/bin/env bash
# try: a site closes kept connections, ends HTTP/2 after one stream, restarts with a new certificate and keys, or falls to HTTP/1.1; levels 0 and 1, a POST never twice
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# One site program on try-a.test .. try-f.test, a part each, https on 443. A
# relay in front of its TLS servers sees every connection: its number, whether
# the ClientHello offered a session ticket (pre_shared_key), what was
# negotiated. On 8080 (from inside the world only) it says what came
# (/__log), closes every connection it holds (/__close) and "restarts"
# (/__renew: a new server, certificate 1 or 2, HTTP/2 or HTTP/1.1 only).
#
#   try-a  level 1: closed while idle, between two requests
#   try-b  level 1: the HTTP/2 connection ends after one stream (two ways)
#   try-c  level 1: restart with another certificate and new ticket keys
#   try-d  level 1: HTTP/1.1 only after HTTP/2, and back
#   try-e  level 1: the site reads a request on a kept connection, then closes
#   try-f  level 0: the same; a kept connection there lives within one fetch,
#          over a redirect (a plain client is made for each attempt)

keys="$(mktemp --directory)"
chmod 755 "${keys}"
SITES=(try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test)
SESSIONS=()
tidy() {
    local one
    for one in "${SESSIONS[@]:-}"; do
        [ -z "${one}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${one}" > /dev/null 2>&1
    done
    for one in "${SITES[@]}"; do
        served "${one}" > "${OUT}/${one}.log" 2> /dev/null
        docker rm --force "qa3-${WORLD}-${one}" > /dev/null 2>&1
    done
    rm -rf "${keys}"
}
trap tidy EXIT

# --- certificates: one authority, two leaves for the same names -------------

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 084 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || { echo "BROKEN no authority"; exit 3; }
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' \
    "$(printf 'DNS:%s,' "${SITES[@]}" | sed 's/,$//')" > "${keys}/leaf.ext"
for n in 1 2; do
    openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf${n}.key" -out "${keys}/leaf${n}.csr" -subj "/CN=try-a.test" > /dev/null 2>&1
    openssl x509 -req -in "${keys}/leaf${n}.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
        -out "${keys}/leaf${n}.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || { echo "BROKEN no certificate"; exit 3; }
done
chmod 644 "${keys}/ca.pem"
cat > "${keys}/ca.yaml" <<Y
services:
  kage:
    volumes:
      - ${keys}/ca.pem:/run/qa/ca.pem:ro
Y

# --- the site ---------------------------------------------------------------

{
    printf 'const CERTS = [[%s, %s], [%s, %s]];\n' \
        "$(jq --raw-input --slurp . < "${keys}/leaf1.key")" "$(jq --raw-input --slurp . < "${keys}/leaf1.pem")" \
        "$(jq --raw-input --slurp . < "${keys}/leaf2.key")" "$(jq --raw-input --slurp . < "${keys}/leaf2.pem")"
    cat <<'JS'
import crypto from 'node:crypto';
import http from 'node:http';
import http2 from 'node:http2';
import https from 'node:https';
import net from 'node:net';

const log = [];
const note = (entry) => { log.push(entry); console.log(JSON.stringify(entry)); };
const byPort = new Map(); // the relay's own port -> {conn, offered, socket, kqa}
const live = new Map(); // conn -> the TLS socket
const seen = new Map(); // path -> arrivals
const TICKETS = crypto.randomBytes(48); // for every server with certificate 1
let conns = 0;
let current = 0; // the port of the server that is "running"

// Whether a ClientHello (one whole TLS record) has pre_shared_key (41).
const offers = (hello) => {
  try {
    let at = 5 + 4 + 2 + 32;
    at += 1 + hello[at];
    at += 2 + hello.readUInt16BE(at);
    at += 1 + hello[at];
    const end = at + 2 + hello.readUInt16BE(at);
    for (at += 2; at + 4 <= end; at += 4 + hello.readUInt16BE(at + 2)) {
      if (hello.readUInt16BE(at) === 41) return true;
    }
    return false;
  } catch {
    return null;
  }
};

const page = (path) =>
  `<!doctype html><html><head><meta charset="utf-8"><title>Harbour notes</title></head><body><h1>Harbour notes</h1>` +
  `<p>The harbour opens at seven, the first boat leaves a quarter of an hour later, and the ticket office keeps its own hours through the winter months.</p>`.repeat(4) +
  `<p>MARK:${path}:END</p></body></html>`;

const handle = (request, response) => {
  const port = request.socket.remotePort;
  const from = byPort.get(port);
  const conn = from.conn;
  const socket = from.socket; // the TLS socket, also after the site closed it
  const stream = request.stream;
  const session = stream?.session;
  const id = stream?.id;
  let size = 0;
  request.on('error', () => {});
  response.on('error', () => {});
  request.on('data', (chunk) => { size += chunk.length; });
  request.on('end', () => {
    const url = new URL(request.url, 'https://site.invalid');
    const path = url.pathname;
    const to = url.searchParams.get('to');
    if (path === '/robots.txt' || path === '/favicon.ico') { response.writeHead(404, { 'content-length': '0' }); response.end(); return; }
    const key = to === null ? path : `${path}>${to}`;
    const nth = (seen.get(key) ?? 0) + 1;
    seen.set(key, nth);
    note({ t: 'req', conn, ver: request.httpVersion, method: request.method, path: key, size, nth, ...from.kqa });
    // The whole request is read, then the connection ends without an answer:
    // the first time only, as a restart or an idle limit that ran out does.
    if (path.startsWith('/race/') && nth === 1) {
      note({ t: 'unanswered', conn, path });
      socket.end();
      setTimeout(() => socket.destroy(), 500);
      return;
    }
    if (path === '/hop' || path === '/hop-one') {
      response.writeHead(307, { location: to, 'content-length': '0' });
      response.end();
    } else {
      const body = page(path);
      const headers = { 'content-type': 'text/html; charset=utf-8', 'content-length': String(Buffer.byteLength(body)), 'cache-control': 'no-store' };
      if (session === undefined && path.startsWith('/one/')) headers.connection = 'close';
      response.writeHead(200, headers);
      response.end(body);
    }
    if (session !== undefined && (path.startsWith('/one/') || path === '/hop-one')) {
      note({ t: 'goaway', conn, how: 'close' });
      setImmediate(() => session.close());
    }
    if (session !== undefined && path.startsWith('/goaway/')) {
      note({ t: 'goaway', conn, how: 'goaway, the socket left open' });
      setImmediate(() => { if (!session.destroyed) session.goaway(0, id); });
    }
  });
};

const restart = (kind, cert) => new Promise((done) => {
  const options = { key: CERTS[cert - 1][0], cert: CERTS[cert - 1][1] };
  const server = kind === 'h2'
    ? http2.createSecureServer({ ...options, allowHTTP1: true }, handle)
    : https.createServer({ ...options, ALPNProtocols: ['http/1.1'] }, handle);
  if (cert === 1) server.setTicketKeys(TICKETS);
  server.keepAliveTimeout = 180000;
  server.on('secureConnection', (socket) => {
    const from = byPort.get(socket.remotePort);
    from.kqa = { cert, alpn: socket.alpnProtocol, resumed: socket.isSessionReused(), offered: from.offered };
    from.socket = socket;
    live.set(from.conn, socket);
    socket.on('error', () => {});
    socket.on('close', () => live.delete(from.conn));
    note({ t: 'tls', conn: from.conn, ...from.kqa });
  });
  server.on('tlsClientError', (error) => note({ t: 'tls_error', error: error.code ?? error.message }));
  server.on('sessionError', () => {});
  server.listen(0, '127.0.0.1', () => { current = server.address().port; done(); });
});

const closeAll = () => {
  const ids = [...live.keys()];
  for (const conn of ids) {
    const socket = live.get(conn);
    note({ t: 'closed_by_site', conn });
    socket.end();
    setTimeout(() => socket.destroy(), 500);
    live.delete(conn);
  }
  return ids.length;
};

const front = net.createServer((down) => {
  const conn = ++conns;
  let held = Buffer.alloc(0);
  down.on('error', () => {});
  down.on('end', () => note({ t: 'client_closed', conn }));
  const first = (chunk) => {
    held = Buffer.concat([held, chunk]);
    if (held.length < 5 || held.length < 5 + held.readUInt16BE(3)) return;
    down.off('data', first);
    down.pause();
    const up = net.connect(current, '127.0.0.1', () => {
      byPort.set(up.localPort, { conn, offered: offers(held) });
      up.write(held);
      down.pipe(up);
      up.pipe(down);
    });
    up.on('error', () => down.destroy());
    down.on('error', () => up.destroy());
    down.on('close', () => up.destroy());
  };
  down.on('data', first);
});

const control = http.createServer(async (request, response) => {
  const url = new URL(request.url, 'http://site.invalid');
  if (url.pathname === '/__log') return response.end(JSON.stringify(log));
  if (url.pathname === '/__close') return response.end(`closed ${closeAll()}`);
  if (url.pathname === '/__renew') {
    const kind = url.searchParams.get('kind');
    const cert = Number(url.searchParams.get('cert'));
    await restart(kind, cert);
    const closed = closeAll();
    note({ t: 'renewed', kind, cert });
    return response.end(`ok, closed ${closed}`);
  }
  response.writeHead(404);
  return response.end();
});

await restart('h2', 1);
front.listen(443, '0.0.0.0', () => control.listen(8080, '0.0.0.0', () => console.log('listening')));
JS
} > "${keys}/site.mjs"

# Firefox personas only: a Chrome persona has no level 1.
up KAGE__HTTP__CA_FILE=/run/qa/ca.pem \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    "--overlay=${keys}/ca.yaml" || exit 3
for site in "${SITES[@]}"; do serve "${site}" "${keys}/site.mjs" || exit 3; done

# --- helpers ----------------------------------------------------------------

slog() { get "http://$1:8080/__log"; }
# n_of <host> <path>: how often the site got that path, whatever the method.
n_of() { jq --arg p "$2" '[.[] | select(.t == "req" and .path == $p)] | length' <<< "$(slog "$1")"; }
# of <host> <path> <jq>: of the first time that path came.
of() { jq --raw-output --arg p "$2" "[.[] | select(.t == \"req\" and .path == \$p)] | first | $3" <<< "$(slog "$1")"; }
brief() {
    value '"outcome=\(.outcome) reason=\(.reason) status=\(.status) connect_ms=\(.timing.connect_ms) tls_ms=\(.timing.tls_ms) attempts=["
        + ([.attempts[]? | "\(.outcome)/\(.reason) \(.persona // "plain")"] | join("; ")) + "]"'
}
# ask <level> <host> <path> [members]
ask() {
    fetch "https://$2$3" "$1" "\"timeout_ms\":30000${4:+,$4}"
    note "level $1 https://$2$3: HTTP ${STATUS}, $(brief), ${TOOK} s"
}
whole() { if [[ "$(value '.raw_body // ""')" == *"MARK:$1:END"* ]]; then echo whole; else echo not-whole; fi; }
# clean <what> <host> <path at the site> [path of the page]: the caller noticed
# nothing, and the site got the request once.
clean() {
    local first
    equal "$1: the caller has the whole page at the first attempt" \
        "${STATUS} $(value .outcome) $(value '.attempts | length') $(whole "${4:-$3}")" "200 ok 1 whole"
    first="${HELD}"
    equal "$1: the site got the request once" "$(n_of "$2" "$3")" 1
    [ "${first}" = true ] || HELD=false
}
# kept <what> <host> <path> <path>: control: both came on one connection.
kept() {
    local a b
    a="$(of "$2" "$3" .conn)"
    b="$(of "$2" "$4" .conn)"
    if [ "${a}" != null ] && [ "${a}" = "${b}" ]; then pass "control: $1: both requests came on connection ${a}"
    else not_met "$1: no kept connection (connections ${a} and ${b})"; fi
}
# other <what> <host> <path> <path>: control: the second came on a new one.
other() {
    local a b
    a="$(of "$2" "$3" .conn)"
    b="$(of "$2" "$4" .conn)"
    if [ "${a}" != null ] && [ "${b}" != null ] && [ "${a}" != "${b}" ]; then pass "control: $1: a new connection (${a}, then ${b})"
    else not_met "$1: not a new connection (${a}, then ${b})"; fi
}
# close_now <host>: the site closes what it holds. Kage says nothing of what it
# keeps, so there is nothing to ask: 2 s for the end to travel back to it.
close_now() {
    local said
    said="$(get "http://$1:8080/__close")"
    note "$1: ${said}"
    if [ "${said}" = "closed 0" ]; then not_met "$1 held no connection to close"; fi
    sleep 2
}
# renew <host> <h2|h1> <certificate>
renew() {
    local said
    said="$(get "http://$1:8080/__renew?kind=$2&cert=$3")"
    note "$1 restarted ($2, certificate $3): ${said}"
    [[ "${said}" == ok* ]] || fail "$1 restarted" "${said}"
    sleep 2
}
# session <host>: of a Firefox persona for that site; leaves S.
session() {
    local id="s084-${1%.test}"
    call POST /v1/sessions "{\"id\":\"${id}\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"$1\"}"
    must expect 201 "a session of a Firefox persona for $1"
    SESSIONS+=("${id}")
    S="\"session_id\":\"${id}\""
}
ONE='"max_retries":0'
POST='"method":"POST","body":"note=harbour","headers":{"Content-Type":"application/x-www-form-urlencoded"}'

# --- A: closed while idle, level 1 ------------------------------------------

echo "==> A: level 1, the site closes the kept connection between two requests"
h=try-a.test
session "${h}"
ask 1 "${h}" /a1 "${S},${ONE}"
must clean "A1 the first page" "${h}" /a1
ask 1 "${h}" /a2 "${S},${ONE}"
clean "A2 a second page" "${h}" /a2
kept "A2" "${h}" /a1 /a2
equal "A2: a reused connection has no connect_ms and no tls_ms (spec 9)" "$(value '"\(.timing.connect_ms) \(.timing.tls_ms)"')" "null null"
close_now "${h}"
ask 1 "${h}" /a3 "${S},${ONE}"
clean "A3 the page after the close" "${h}" /a3
other "A3" "${h}" /a2 /a3
note "A3's handshake: offered a ticket $(of "${h}" /a3 .offered), resumed $(of "${h}" /a3 .resumed)"
close_now "${h}"
ask 1 "${h}" /a4 "${S},${ONE},${POST}"
clean "A4 a POST after the close" "${h}" /a4
other "A4" "${h}" /a3 /a4

# --- B: HTTP/2 ends after one stream, level 1 -------------------------------

echo "==> B: level 1, the HTTP/2 connection ends after one stream"
h=try-b.test
session "${h}"
ask 1 "${h}" /one/1 "${S},${ONE}"
must clean "B1 the first page" "${h}" /one/1
equal "control: B1 came over HTTP/2" "$(of "${h}" /one/1 .ver)" 2.0
ask 1 "${h}" /one/2 "${S},${ONE}"
clean "B2 the next page" "${h}" /one/2
other "B2" "${h}" /one/1 /one/2
ask 1 "${h}" /one/post "${S},${ONE},${POST}"
clean "B3 a POST after that" "${h}" /one/post
ask 1 "${h}" /goaway/1 "${S},${ONE}"
clean "B4 a page, then GOAWAY with the socket left open" "${h}" /goaway/1
ask 1 "${h}" /goaway/2 "${S},${ONE}"
clean "B5 the next page" "${h}" /goaway/2
other "B5" "${h}" /goaway/1 /goaway/2
ask 1 "${h}" /goaway/post "${S},${ONE},${POST}"
clean "B6 a POST after that GOAWAY" "${h}" /goaway/post

# --- C: restart with another certificate and new keys, level 1 --------------

echo "==> C: level 1, the site restarts with another certificate and new ticket keys"
h=try-c.test
session "${h}"
ask 1 "${h}" /c1 "${S},${ONE}"
must clean "C1 the first page" "${h}" /c1
equal "control: C1 was served with certificate 1" "$(of "${h}" /c1 .cert)" 1
renew "${h}" h2 2
ask 1 "${h}" /c2 "${S},${ONE}"
clean "C2 the page after the restart" "${h}" /c2
equal "control: C2 was served with certificate 2" "$(of "${h}" /c2 .cert)" 2
if [ "$(of "${h}" /c2 .offered)" = true ]; then
    equal "control: C2 offered a ticket of the old keys, and it was refused" "$(of "${h}" /c2 .resumed)" false
else
    not_met "C2 offered no ticket: the new keys were not put to it"
fi
renew "${h}" h2 1
ask 1 "${h}" /c3 "${S},${ONE},${POST}"
clean "C3 a POST right after another restart" "${h}" /c3
note "C3's handshake: offered $(of "${h}" /c3 .offered), resumed $(of "${h}" /c3 .resumed), certificate $(of "${h}" /c3 .cert)"

# --- D: HTTP/1.1 after HTTP/2, level 1 --------------------------------------

echo "==> D: level 1, the site offers HTTP/1.1 only after HTTP/2"
h=try-d.test
session "${h}"
ask 1 "${h}" /d1 "${S},${ONE}"
must clean "D1 the first page" "${h}" /d1
equal "control: D1 came over HTTP/2" "$(of "${h}" /d1 .ver)" 2.0
renew "${h}" h1 1
ask 1 "${h}" /d2 "${S},${ONE}"
clean "D2 the page after the change" "${h}" /d2
equal "control: D2 came over HTTP/1.1" "$(of "${h}" /d2 .ver)" 1.1
note "D2's handshake: offered $(of "${h}" /d2 .offered), resumed $(of "${h}" /d2 .resumed)"
ask 1 "${h}" /d3 "${S},${ONE}"
clean "D3 another page" "${h}" /d3
kept "D3" "${h}" /d2 /d3
close_now "${h}"
ask 1 "${h}" /d4 "${S},${ONE},${POST}"
clean "D4 a POST after the HTTP/1.1 connection was closed" "${h}" /d4
other "D4" "${h}" /d3 /d4
renew "${h}" h2 1
ask 1 "${h}" /d5 "${S},${ONE}"
clean "D5 HTTP/2 again" "${h}" /d5
equal "control: D5 came over HTTP/2" "$(of "${h}" /d5 .ver)" 2.0
renew "${h}" h1 1
ask 1 "${h}" /d6 "${S},${ONE},${POST}"
clean "D6 a POST right after the change to HTTP/1.1" "${h}" /d6
ask 1 "${h}" /d7 "${S},${ONE}"
clean "D7 a page over HTTP/1.1" "${h}" /d7
ask 1 "${h}" /race/d8 "${S},${ONE},${POST}"
kept "D8" "${h}" /d7 /race/d8
equal "D8 HTTP/1.1, a POST read and not answered, max_retries 0: the site got it once (no resend below the attempts)" "$(n_of "${h}" /race/d8)" 1

# --- E: read, then closed, level 1 ------------------------------------------

echo "==> E: level 1, the site reads a request on a kept connection and closes without an answer"
h=try-e.test
session "${h}"
ask 1 "${h}" /e0 "${S},${ONE}"
must clean "E0 the first page" "${h}" /e0
ask 1 "${h}" /race/get-once "${S},${ONE}"
kept "E1" "${h}" /e0 /race/get-once
note "E1 (the documents are silent): a GET with max_retries 0: $(value .outcome)/$(value .reason), the site got it $(n_of "${h}" /race/get-once) time(s)"

ask 1 "${h}" /e2 "${S},${ONE}"
ask 1 "${h}" /race/post-once "${S},${ONE},${POST}"
kept "E3" "${h}" /e2 /race/post-once
equal "E3 a POST read and not answered, max_retries 0: the site got it once (no resend below the attempts)" "$(n_of "${h}" /race/post-once)" 1
equal "E3: the caller is told (fetching.md: connection_failed)" "$(value '"\(.outcome) \(.reason) \(.attempts | length)"')" "provider_error connection_failed 1"

ask 1 "${h}" /e4 "${S},${ONE}"
ask 1 "${h}" /race/post-default "${S},${POST}"
kept "E5" "${h}" /e4 /race/post-default
equal "E5 level 1, session, the default retries: the site got the POST once" "$(n_of "${h}" /race/post-default)" 1

ask 1 "${h}" /e6 "${S},${ONE}"
ask 1 "${h}" /race/get-default "${S}"
kept "E7" "${h}" /e6 /race/get-default
equal "E7 a GET, the default retries: the page is read" "${STATUS} $(value .outcome) $(whole /race/get-default)" "200 ok whole"
note "E7: the site got the GET $(n_of "${h}" /race/get-default) time(s)"

ask 1 "${h}" /race/post-nosession "${POST},\"persona\":{\"engines\":[\"firefox\"]}"
equal "control: E8 the POST reached the site" "$([ "$(n_of "${h}" /race/post-nosession)" -ge 1 ] && echo yes || echo no)" yes
equal "E8 level 1, no session, the default retries: the site got the POST once" "$(n_of "${h}" /race/post-nosession)" 1
note "E8: personas that sent it: $(value '[.attempts[].persona] | unique | join(" ")')"

# --- F: level 0 -------------------------------------------------------------

echo "==> F: level 0"
h=try-f.test
ask 0 "${h}" /f1 "${ONE}"
must clean "F1 the first page" "${h}" /f1
close_note="$(get "http://${h}:8080/__close")"
note "F: after F1 the site had ${close_note} (a plain client is made for each attempt)"
ask 0 "${h}" /f2 "${ONE}"
clean "F2 the next fetch" "${h}" /f2
other "F2" "${h}" /f1 /f2
ask 0 "${h}" /f3 "${ONE},${POST}"
clean "F3 a POST" "${h}" /f3
renew "${h}" h2 2
ask 0 "${h}" /f4 "${ONE}"
clean "F4 after a restart with another certificate" "${h}" /f4
equal "control: F4 was served with certificate 2" "$(of "${h}" /f4 .cert)" 2
renew "${h}" h1 1
ask 0 "${h}" /f5 "${ONE},${POST}"
clean "F5 a POST after the change to HTTP/1.1" "${h}" /f5
equal "control: F5 came over HTTP/1.1" "$(of "${h}" /f5 .ver)" 1.1
renew "${h}" h2 1

ask 0 "${h}" '/hop-one?to=/f6' "${ONE},${POST}"
note "F6: the redirect came on connection $(of "${h}" '/hop-one>/f6' .conn) over HTTP/$(of "${h}" '/hop-one>/f6' .ver), the page on $(of "${h}" /f6 .conn)"
clean "F6 a POST over a 307 whose connection then ends (one HTTP/2 stream)" "${h}" /f6 /f6
equal "F6: the redirect itself was asked once" "$(n_of "${h}" '/hop-one>/f6')" 1

ask 0 "${h}" '/hop?to=/race/f7' "${ONE},${POST}"
kept "F7" "${h}" '/hop>/race/f7' /race/f7
equal "F7 a POST over a 307, read and not answered, max_retries 0: the page got it once" "$(n_of "${h}" /race/f7)" 1
equal "F7: the caller is told (fetching.md: connection_failed)" "$(value '"\(.outcome) \(.reason) \(.attempts | length)"')" "provider_error connection_failed 1"
ask 0 "${h}" /f8 "${ONE}"
ask 0 "${h}" '/hop?to=/race/f9'
kept "F9" "${h}" '/hop>/race/f9' /race/f9
equal "F9 a GET, the default retries: the page is read" "${STATUS} $(value .outcome) $(whole /race/f9)" "200 ok whole"
ask 0 "${h}" /f10 "${ONE}"
ask 0 "${h}" '/hop?to=/race/f11' "${POST}"
kept "F11" "${h}" '/hop>/race/f11' /race/f11
equal "F11 level 0, a POST over a 307, the default retries: the page got it once" "$(n_of "${h}" /race/f11)" 1
note "F11: the redirect got the POST $(n_of "${h}" '/hop>/race/f11') time(s)"

echo "==> what Kage said of failed attempts"
klog kage | grep 'http attempt failed' | cut -c1-500 | head -n 12 | sed 's/^/     /'
finish
