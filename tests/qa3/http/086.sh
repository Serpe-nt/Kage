#!/usr/bin/env bash
# try: level 2 in Firefox and Chrome, http and https: answers cut early are no page, ordinary ones that end by closing are whole
# limit: 60m
# needs: apt:libnss3-tools
#
# A raw server of the try's own writes every answer byte for byte. The world's
# proxies are replaced by one of the try's own that relays plain http bytes as
# they come too (the usual one reads and writes them anew), and whose answer to
# a CONNECT is short ("200 OK") for the names that begin with `short-`.
# A world of Firefox personas first, then one of Chrome personas.
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
chmod 755 "${WORK}"
cleanup() {
    docker rm --force qa3-f-try-a.test qa3-c-try-a.test > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# Every case has a site of its own, so that no failure of one pauses another.
CUTS=(short reset chunkhalf nolast headline headtwo status headonly twolength)
GOODS=(close11 close10 lower nospace barelf longbody gzclose empty0 empty0nospace empty0barelf emptyclose
    emptycookies emptyvary p404len p404chunk p404close redircut subcut framecut nochunkend)
HOSTS=()
for kind in whole "${CUTS[@]}" "${GOODS[@]}" again; do
    HOSTS+=("${kind}-h-086.test" "${kind}-s-086.test")
done
HOSTS+=(short-emptyclose-s-086.test short-close11-s-086.test kept-s-086.test reval-s-086.test resume-s-086.test ranged-s-086.test)

# --- a CA and one certificate for the names (never printed) ------------------
(
    cd "${WORK}" || exit 1
    sans="$(printf 'DNS:%s,' "${HOSTS[@]}")"
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Kage QA 086 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' "${sans%,}" > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext
) > /dev/null 2>&1 || { echo "BROKEN no certificate could be made"; exit 3; }
chmod 644 "${WORK}/ca.pem"

# --- the site ----------------------------------------------------------------
{
    echo "const KEY = \`$(cat "${WORK}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${WORK}/leaf.pem")\`;"
    cat << 'JS'
import net from 'node:net';
import tls from 'node:tls';
import zlib from 'node:zlib';

const context = tls.createSecureContext({ key: KEY, cert: CERT });
const mended = new Set();
let connections = 0;

const lines = [
  'The harbour wakes before the town does, and two boats come in with the early tide.',
  'By nine the market has filled; a woman sells smoked fish from a blue table.',
  'In the afternoon the wind turns to the west and the nets are spread to dry.',
  'When evening comes the lamps go on along the pier and the last ferry leaves.',
];
const prose = Array.from({ length: 24 }, (_, i) => `<p>${i + 1}. ${lines[i % 4]}</p>`).join('\n');
const page = (extra = '') =>
  Buffer.from(
    `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>The harbour</title></head><body><main><h1>OPENING-MARKER</h1>\n${prose}\n${extra}<h2>CLOSING-MARKER</h2></main></body></html>`,
  );

const TYPE = 'Content-Type: text/html; charset=utf-8';
const CLOSE = 'Connection: close';
const length = (n) => `Content-Length: ${n}`;
const head = (status, ...headers) => `HTTP/1.1 ${status}\r\n${headers.map((h) => `${h}\r\n`).join('')}\r\n`;
const bytes = (...parts) => Buffer.concat(parts.map((p) => Buffer.from(p)));
const chunk = (part) => bytes(`${part.length.toString(16)}\r\n`, part, '\r\n');

// `socket` takes the bytes (TLS or plain), `raw` is the TCP socket under it.
function answer(socket, raw, host, path, asked) {
  const body = page();
  const half = body.subarray(0, body.length >> 1);
  const keep = (...parts) => socket.write(bytes(...parts));
  const end = (...parts) => socket.end(bytes(...parts));
  const whole = () => keep(head('200 OK', TYPE, length(body.length)), body);
  const cut = path.slice(1);
  if (mended.has(host) && ['short', 'reset', 'chunkhalf', 'nolast', 'headline', 'headtwo', 'status', 'headonly', 'twolength', 'resume'].includes(cut)) {
    return whole();
  }
  switch (path) {
    case '/whole':
    case '/target':
    case '/k1':
    case '/k2':
    case '/k4':
      return whole();
    // cut: the connection ends before all of it came
    case '/short':
    case '/k3':
      return end(head('200 OK', TYPE, length(body.length)), half);
    case '/reset':
      socket.write(bytes(head('200 OK', TYPE, length(body.length)), half));
      setTimeout(() => {
        try {
          raw.resetAndDestroy();
          console.log(`RESET ${host}`);
        } catch (error) {
          console.log(`RESETFAILED ${error.code}`);
        }
      }, 700);
      return undefined;
    case '/chunkhalf':
      return end(head('200 OK', TYPE, 'Transfer-Encoding: chunked'), `${body.length.toString(16)}\r\n`, half);
    case '/nolast':
      return end(head('200 OK', TYPE, 'Transfer-Encoding: chunked'), chunk(half));
    case '/headline':
      return end(`HTTP/1.1 200 OK\r\n${TYPE}\r\nX-Request-Tr`);
    case '/headtwo':
      return end(`HTTP/1.1 200 OK\r\n${TYPE}\r\nSe`);
    case '/status':
      return end('HTTP/1.1 200 OK\r\n');
    case '/headonly':
      return end(head('200 OK', TYPE, length(body.length)));
    case '/twolength':
      return end(head('200 OK', TYPE, length(body.length), length(body.length)), half);
    // whole, in the ways an answer may be written
    case '/close11':
      return end(head('200 OK', TYPE, CLOSE), body);
    case '/close10':
      return end(`HTTP/1.0 200 OK\r\n${TYPE}\r\n\r\n`, body);
    case '/lower':
      return end(`HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncOnTeNt-LeNgTh: ${body.length}\r\nconnection: close\r\n\r\n`, body);
    case '/nospace':
      return end('HTTP/1.1 200 OK\r\nContent-Type:text/html; charset=utf-8\r\nConnection:close\r\n\r\n', body);
    case '/barelf':
      return end('HTTP/1.1 200 OK\nContent-Type: text/html; charset=utf-8\nConnection: close\n\n', body);
    case '/longbody':
      return end(head('200 OK', TYPE, length(body.length), CLOSE), body, `<p>EXTRA-MARKER</p>${' '.repeat(300)}`);
    case '/gzclose':
      return end(head('200 OK', TYPE, 'Content-Encoding: gzip', CLOSE), zlib.gzipSync(body));
    case '/empty0':
      return end(head('200 OK', TYPE, 'Content-Length: 0', CLOSE));
    case '/empty0nospace':
      return end('HTTP/1.1 200 OK\r\nContent-Type:text/html\r\nContent-Length:0\r\nConnection:close\r\n\r\n');
    case '/empty0barelf':
      return end('HTTP/1.1 200 OK\nContent-Type: text/html\nContent-Length: 0\nConnection: close\n\n');
    case '/emptyclose':
      return end(head('200 OK', TYPE, CLOSE));
    case '/emptycookies':
      return end(head('200 OK', TYPE, 'Set-Cookie: first=1; Path=/', 'Set-Cookie: second=2; Path=/', CLOSE));
    case '/emptyvary':
      return end(head('200 OK', TYPE, 'Vary: Accept-Encoding', 'Vary: Cookie', CLOSE));
    case '/p404len':
      return keep(head('404 Not Found', TYPE, length(body.length)), body);
    case '/p404chunk':
      return keep(head('404 Not Found', TYPE, 'Transfer-Encoding: chunked'), chunk(body), '0\r\n\r\n');
    case '/p404close':
      return end(head('404 Not Found', TYPE, CLOSE), body);
    case '/redircut':
      return end(head('302 Found', 'Location: /target', TYPE, 'Content-Length: 500'), 'Moved, o');
    case '/subcut': {
      const made = page('<script src="/cut.js"></script><img src="/cut.png" alt="a boat">\n');
      return keep(head('200 OK', TYPE, length(made.length)), made);
    }
    case '/framecut': {
      const made = page('<iframe src="/cut.frame" title="a note"></iframe>\n');
      return keep(head('200 OK', TYPE, length(made.length)), made);
    }
    case '/cut.js':
      return end(head('200 OK', 'Content-Type: application/javascript', 'Content-Length: 500'), 'var tide = 1;');
    case '/cut.png':
      return end(head('200 OK', 'Content-Type: image/png', 'Content-Length: 500'), Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]));
    case '/cut.frame':
      return end(head('200 OK', TYPE, 'Content-Length: 500'), '<p>part</p>');
    case '/nochunkend':
      return end(head('200 OK', TYPE, 'Transfer-Encoding: chunked'), chunk(body), '0\r\n');
    // a page the browser keeps and asks about again
    case '/reval':
      if (asked['if-none-match'] !== undefined) {
        console.log(`UNCHANGED ${host}`);
        return keep(head('304 Not Modified', 'ETag: "v1"', 'Cache-Control: no-cache'));
      }
      return keep(head('200 OK', TYPE, length(body.length), 'ETag: "v1"', 'Cache-Control: no-cache'), body);
    // a page the browser may keep, cut the first time
    case '/resume':
      return end(head('200 OK', TYPE, length(body.length), 'Cache-Control: max-age=600'), half);
    // the same with what a browser needs to ask for the rest only
    case '/ranged': {
      const kept = ['Cache-Control: max-age=600', 'ETag: "r1"', 'Accept-Ranges: bytes'];
      if (!mended.has(host)) {
        return end(head('200 OK', TYPE, length(body.length), ...kept), half);
      }
      const from = /^bytes=(\d+)-$/.exec(asked.range ?? '');
      if (from !== null && Number(from[1]) < body.length) {
        const rest = body.subarray(Number(from[1]));
        console.log(`RANGE ${host} from ${from[1]}`);
        return keep(head('206 Partial Content', TYPE, length(rest.length), `Content-Range: bytes ${from[1]}-${body.length - 1}/${body.length}`, ...kept), rest);
      }
      return keep(head('200 OK', TYPE, length(body.length), ...kept), body);
    }
    default:
      return keep(head('404 Not Found', 'Content-Length: 0'));
  }
}

function talk(socket, raw, scheme) {
  connections += 1;
  const connection = connections;
  let count = 0;
  let held = '';
  socket.on('error', () => {});
  socket.on('data', (data) => {
    held += data.toString('latin1');
    for (let at = held.indexOf('\r\n\r\n'); at >= 0 && !socket.writableEnded; at = held.indexOf('\r\n\r\n')) {
      const [first, ...rows] = held.slice(0, at).split('\r\n');
      held = held.slice(at + 4);
      const asked = Object.fromEntries(rows.map((row) => [row.slice(0, row.indexOf(':')).toLowerCase(), row.slice(row.indexOf(':') + 1).trim()]));
      const [method, target] = first.split(' ');
      const path = target.split('?')[0];
      const host = (asked.host ?? '').split(':')[0];
      if (path === '/__mend') {
        mended.add(host);
        socket.write(head('200 OK', 'Content-Length: 0'));
        continue;
      }
      count += 1;
      console.log(`REQ ${JSON.stringify({ c: connection, n: count, scheme, host, method, path })}`);
      answer(socket, raw, host, path, asked);
    }
  });
}

let listening = 0;
const up = () => {
  listening += 1;
  if (listening === 2) console.log('listening');
};
net.createServer((raw) => talk(raw, raw, 'http')).listen(8080, '0.0.0.0', up);
net
  .createServer((raw) => {
    raw.on('error', () => {});
    talk(new tls.TLSSocket(raw, { isServer: true, secureContext: context }), raw, 'https');
  })
  .listen(443, '0.0.0.0', up);
JS
} > "${WORK}/sites.mjs"

# --- the proxy: relays bytes, both ways, as they come ------------------------
mkdir -p "${WORK}/proxy"
cat > "${WORK}/proxy/proxy.mjs" << 'JS'
import net from 'node:net';

const args = process.argv.slice(2);
const option = (name) => args[args.indexOf(`--${name}`) + 1];
const expected = `Basic ${Buffer.from(`${option('user')}:${option('pass')}`).toString('base64')}`;
const allowed = new Set(option('allow').split(',').filter(Boolean));
const may = (target) => allowed.has(target) || /^[a-z0-9-]+-086\.test:(443|8080)$/.test(target);
const refuse = (client, status, extra = '') => client.end(`HTTP/1.1 ${status}\r\n${extra}Content-Length: 0\r\nConnection: close\r\n\r\n`);

net
  .createServer((client) => {
    client.on('error', () => {});
    let held = Buffer.alloc(0);
    let body = 0; // bytes of a request's body still to pass on
    let upstream = null;
    let current = '';
    const onData = (data) => {
      held = Buffer.concat([held, data]);
      for (;;) {
        if (body > 0) {
          const part = held.subarray(0, body);
          upstream.write(part);
          body -= part.length;
          held = held.subarray(part.length);
          if (body > 0) return;
        }
        const at = held.indexOf('\r\n\r\n');
        if (at < 0) return;
        const [first, ...rows] = held.subarray(0, at).toString('latin1').split('\r\n');
        held = held.subarray(at + 4);
        const [method, target, version] = first.split(' ');
        const value = (name) => rows.find((row) => row.toLowerCase().startsWith(`${name}:`))?.slice(name.length + 1).trim();
        if (target.startsWith('/')) {
          client.end('HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}');
          return;
        }
        if (value('proxy-authorization') !== expected) {
          refuse(client, '407 Proxy Authentication Required', 'Proxy-Authenticate: Basic realm="provider"\r\n');
          return;
        }
        if (method === 'CONNECT') {
          if (!may(target)) {
            refuse(client, '403 Forbidden');
            return;
          }
          const [host, port] = target.split(':');
          client.removeListener('data', onData);
          client.pause();
          const tunnel = net.connect(Number(port), host, () => {
            const short = host.startsWith('short-');
            console.log(`CONNECT ${target} ${short ? 'short' : 'usual'}`);
            client.write(short ? 'HTTP/1.1 200 OK\r\n\r\n' : 'HTTP/1.1 200 Connection Established\r\n\r\n');
            tunnel.write(held);
            tunnel.pipe(client);
            client.pipe(tunnel);
          });
          tunnel.on('error', () => client.end());
          client.on('close', () => tunnel.destroy());
          return;
        }
        const url = new URL(target);
        const name = `${url.hostname}:${url.port || '80'}`;
        if (!may(name)) {
          refuse(client, '403 Forbidden');
          return;
        }
        if (upstream === null || upstream.destroyed || name !== current) {
          upstream?.destroy();
          current = name;
          const made = net.connect(Number(url.port || 80), url.hostname);
          upstream = made;
          made.on('data', (chunk) => client.write(chunk));
          made.on('end', () => made === upstream && client.end());
          made.on('error', (error) => {
            if (made !== upstream) return;
            if (error.code === 'ECONNRESET') client.resetAndDestroy();
            else client.end();
          });
        }
        const kept = rows.filter((row) => !/^proxy-(authorization|connection):/i.test(row));
        upstream.write(`${[`${method} ${url.pathname}${url.search} ${version}`, ...kept].join('\r\n')}\r\n\r\n`, 'latin1');
        body = Number(value('content-length') ?? 0);
      }
    };
    client.on('data', onData);
    client.on('close', () => upstream?.destroy());
  })
  .listen(Number(option('port')), '0.0.0.0');
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
JS
chmod 755 "${WORK}/proxy"
chmod 644 "${WORK}/proxy/proxy.mjs"

ALLOW="$(sed -n 's/.*--pass, e2e-only-a, --allow, "\([^"]*\)".*/\1/p' "${QA3}/world.yaml")"
[ -n "${ALLOW}" ] || { echo "BROKEN world.yaml has no allow list"; exit 3; }
{
    echo "services:"
    for p in a b c; do
        echo "  proxy-${p}:"
        echo "    volumes:"
        echo "      - ${WORK}/proxy:/try086:ro"
        echo "    command: [/try086/proxy.mjs, --port, \"3128\", --user, provider-${p}, --pass, e2e-only-${p}, --allow, \"${ALLOW}\"]"
    done
} > "${WORK}/overlay.yaml"

# --- helpers -----------------------------------------------------------------
ENGINE='' DEADLINE=0 LATE=0

requests() { served try-a.test | sed -n 's/^REQ //p' | jq --compact-output --slurp .; }
# asked_for <host> <path>: how often the site was asked.
asked_for() { requests | jq --arg h "$1" --arg p "$2" '[.[] | select(.host == $h and .path == $p)] | length'; }
said() { grep --count -- "$1" <<< "$(served try-a.test)"; }
# address <h|s> <host> <path>
address() { if [ "$1" = h ]; then echo "http://$2:8080$3"; else echo "https://$2$3"; fi; }
mend() { get "http://$1:8080/__mend" > /dev/null || note "the site was not mended: $1"; }
_ended() { call GET "/v1/results/$1"; [ "$(value .state)" = finished ]; }
# ask <url> [more members]: a fetch at level 2, waited for to its end.
ask() {
    CALL_LIMIT=150 call POST /v1/fetch "{\"url\":\"$1\",\"level\":2,\"timeout_ms\":30000,\"include\":[\"dom\",\"raw\",\"headers\"]${2:+,$2}}"
    if [ "${STATUS}" = 202 ]; then
        local id
        id="$(value .id)"
        until_true 200 "request ${id} ended" _ended "${id}"
    fi
}
tell() {
    note "HTTP ${STATUS} in ${TOOK} s: $(jq --compact-output '{outcome, reason, status, cached, dom: (.dom_html // "" | length), attempts: [.attempts[]? | [.outcome, .reason, .status, .total_ms]], code}' <<< "${BODY}" 2> /dev/null)"
}
in_time() {
    if [ "${SECONDS}" -lt "${DEADLINE}" ]; then return 0; fi
    if [ "${LATE}" -eq 0 ]; then not_met "${ENGINE}: its time is up, the cases from here on are left out"; fi
    LATE=1
    return 1
}
WHOLE='(.dom_html // "" | contains("OPENING-MARKER") and contains("CLOSING-MARKER"))'
FAILED='.outcome == "provider_error" and .reason == "navigation_failed"'

# cut_cell <h|s> <kind>
cut_cell() {
    in_time || return 0
    local scheme="$1" kind="$2" host url what asked
    host="${kind}-${scheme}-086.test"
    url="$(address "${scheme}" "${host}" "/${kind}")"
    what="${ENGINE} ${url%%:*} ${kind}"
    echo "== ${what}"
    ask "${url}" '"max_retries":0,"cache_ttl_s":600'
    tell
    asked="$(asked_for "${host}" "/${kind}")"
    if [ "${asked:-0}" -lt 1 ]; then
        not_met "${what}: the site was not asked"
        return 0
    fi
    note "the site was asked ${asked} times"
    check "${what}: navigation_failed, soon, total_ms above 0" \
        "${FAILED} and (.attempts | length) >= 1 and all(.attempts[]; .total_ms > 0 and .total_ms < 15000)"
    case "${kind}" in
    short | reset | chunkhalf | nolast | headonly | twolength)
        check "${what}: no part of the page, but its status and address" \
            ".dom_html == null and .raw_body == null and .artifacts.dom_html == null and .artifacts.raw_body == null and .status == 200 and .final_url == \"${url}\""
        ;;
    *)
        check "${what}: no page of any kind is returned" \
            '.outcome != null and .dom_html == null and .raw_body == null and .artifacts.dom_html == null and .artifacts.raw_body == null'
        ;;
    esac
    mend "${host}"
    ask "${url}" '"max_retries":0,"cache_ttl_s":600'
    tell
    check "${what}: then the mended page is read, whole, not from the cache" \
        ".outcome == \"ok\" and .cached != true and ${WHOLE} and $(asked_for "${host}" "/${kind}") > ${asked}"
}

# good_cell <h|s> <kind>
good_cell() {
    in_time || return 0
    local scheme="$1" kind="$2" host url what asked expression
    host="${kind}-${scheme}-086.test"
    url="$(address "${scheme}" "${host}" "/${kind}")"
    what="${ENGINE} ${url%%:*} ${kind}"
    echo "== ${what}"
    ask "${url}" '"max_retries":0'
    tell
    asked="$(asked_for "${host}" "/${kind}")"
    if [ "${asked:-0}" -lt 1 ]; then
        not_met "${what}: the site was not asked"
        return 0
    fi
    case "${kind}" in
    empty*)
        # A page, not a failed load; the classifier may call an empty 200 a soft block.
        expression='.status == 200 and .reason != "navigation_failed" and (.outcome == "ok" or .outcome == "soft_block")'
        ;;
    p404*) expression=".outcome == \"ok\" and .status == 404 and ${WHOLE}" ;;
    redircut) expression=".outcome == \"ok\" and (.final_url | endswith(\"/target\")) and ${WHOLE}" ;;
    *) expression=".outcome == \"ok\" and .status == 200 and ${WHOLE}" ;;
    esac
    case "${kind}" in
    nochunkend)
        note "${what} (no document says it, compare the engines): $(value '"\(.outcome) \(.reason) \(.status) dom \(.dom_html // "" | length)"')"
        return 0
        ;;
    subcut)
        if [ "$(asked_for "${host}" /cut.js)" -lt 1 ] || [ "$(asked_for "${host}" /cut.png)" -lt 1 ]; then
            not_met "${what}: the browser did not ask for the script and the picture"
        fi
        ;;
    framecut)
        if [ "$(asked_for "${host}" /cut.frame)" -lt 1 ]; then not_met "${what}: the browser did not ask for the frame"; fi
        ;;
    longbody)
        note "${what}: the bytes past the length are in the document: $([[ "${BODY}" == *EXTRA-MARKER* ]] && echo yes || echo no)"
        ;;
    esac
    check "${what}: a page, asked once" "${expression} and ${asked} == 1"
}

# has <h|s>: whether the pages of that scheme were read (run's `secure`).
has() { [[ " ${secure[*]} " == *" $1 "* ]]; }

# open_session <host>: leaves SESSION.
open_session() {
    call POST /v1/sessions "{\"domain\":\"$1\"}"
    SESSION="$(value '.id // empty')"
    [ -n "${SESSION}" ] || note "no session: HTTP ${STATUS} ${BODY}"
}
# in_session <url>
in_session() {
    ask "$1" "\"max_retries\":0,\"session_id\":\"${SESSION}\""
    tell
}

sessions_part() {
    has s || return 0
    in_time || return 0
    local host path first who

    echo "== ${ENGINE}: one persona, one kept connection: good, good, cut, good"
    host=kept-s-086.test
    open_session "${host}"
    if [ -n "${SESSION}" ]; then
        in_session "https://${host}/k1"
        check "${ENGINE} kept: the first page" ".outcome == \"ok\" and ${WHOLE}"
        who="$(value .persona.id)"
        in_session "https://${host}/k2"
        check "${ENGINE} kept: the second page of the same persona, asked once" \
            ".outcome == \"ok\" and ${WHOLE} and .persona.id == \"${who}\" and $(asked_for "${host}" /k2) == 1"
        if [ "$(requests | jq --arg h "${host}" '[.[] | select(.host == $h and (.path == "/k1" or .path == "/k2")) | .c] | unique | length')" = 1 ]; then
            note "${ENGINE} kept: both came on one connection"
        else
            not_met "${ENGINE} kept: the second page did not come on the first one's connection"
        fi
        in_session "https://${host}/k3"
        check "${ENGINE} kept: a cut page after them is navigation_failed" "${FAILED} and .dom_html == null and .raw_body == null"
        note "connections and requests: $(requests | jq --compact-output --arg h "${host}" '[.[] | select(.host == $h) | [.path, .c, .n]]')"
        in_session "https://${host}/k4"
        check "${ENGINE} kept: and the next good page is read" ".outcome == \"ok\" and ${WHOLE}"
    else
        not_met "${ENGINE} kept: no session"
    fi

    echo "== ${ENGINE}: a page the browser asks about again (304)"
    host=reval-s-086.test
    open_session "${host}"
    if [ -n "${SESSION}" ]; then
        in_session "https://${host}/reval"
        check "${ENGINE} reval: the first visit" ".outcome == \"ok\" and ${WHOLE}"
        in_session "https://${host}/reval"
        if [ "$(said "^UNCHANGED ${host}")" -ge 1 ]; then
            check "${ENGINE} reval: the page the site called unchanged is a whole page" ".outcome == \"ok\" and ${WHOLE}"
        else
            not_met "${ENGINE} reval: the browser did not ask whether its page had changed"
        fi
    else
        not_met "${ENGINE} reval: no session"
    fi

    for path in resume ranged; do
        in_time || return 0
        echo "== ${ENGINE}: a cut page the browser may keep, and the same persona comes back (${path})"
        host="${path}-s-086.test"
        open_session "${host}"
        if [ -z "${SESSION}" ]; then
            not_met "${ENGINE} ${path}: no session"
            continue
        fi
        in_session "https://${host}/${path}"
        check "${ENGINE} ${path}: the cut page is navigation_failed" "${FAILED} and .dom_html == null and .raw_body == null"
        first="$(asked_for "${host}" "/${path}")"
        who="$(value .persona.id)"
        mend "${host}"
        in_session "https://${host}/${path}"
        note "asked ${first} then $(asked_for "${host}" "/${path}") times; rest asked for: $(said "^RANGE ${host}")"
        check "${ENGINE} ${path}: the same persona then gets the whole page, not the half it may have kept" \
            ".outcome == \"ok\" and .persona.id == \"${who}\" and ${WHOLE}"
    done
}

retries_part() {
    local scheme host url attempts begun took
    for scheme in "${secure[@]}"; do
        in_time || return 0
        host="again-${scheme}-086.test"
        url="$(address "${scheme}" "${host}" /short)"
        echo "== ${ENGINE} ${scheme}: a cut page with the retries of the policy"
        ask "${url}"
        tell
        attempts="$(value '.attempts | length')"
        note "attempts ${attempts}, the site was asked $(asked_for "${host}" /short) times"
        check "${ENGINE} ${scheme} retries: two or three attempts, all navigation_failed, each with its time, two personas" \
            "${FAILED} and (.attempts | length) >= 2 and (.attempts | length) <= 3 and all(.attempts[]; ${FAILED} and .total_ms > 0) and ([.attempts[].persona] | unique | length) >= 2"
        mend "${host}"
        begun="${SECONDS}"
        ask "${url}"
        took=$((SECONDS - begun))
        tell
        note "the next fetch took ${took} s"
        if [ "${attempts:-0}" -lt 3 ]; then
            check "${ENGINE} ${scheme} retries: the next good page of the site is read at once" \
                ".outcome == \"ok\" and ${WHOLE} and (.attempts | length) == 1 and ${took} < 25"
        else
            note "three failures in a row pause the site for 30 s (spec §8.3): 'at once' is not asked"
            check "${ENGINE} ${scheme} retries: the next good page of the site is read" ".outcome == \"ok\" and ${WHOLE}"
        fi
    done
}

# An empty page without a length, behind a proxy that says "200 OK" to a CONNECT.
connect_part() {
    has s || return 0
    in_time || return 0
    local host
    echo "== ${ENGINE}: the proxy's answer to a CONNECT"
    good_cell s emptyclose
    host=short-close11-s-086.test
    ask "https://${host}/close11" '"max_retries":0'
    tell
    check "${ENGINE} short CONNECT answer: control, a page with a body is read" ".outcome == \"ok\" and ${WHOLE}"
    host=short-emptyclose-s-086.test
    ask "https://${host}/emptyclose" '"max_retries":0'
    tell
    if [ "$(grep --count "CONNECT ${host}:443 short" <<< "$(dc logs --no-color proxy-a proxy-b proxy-c 2>&1)")" -lt 1 ]; then
        not_met "${ENGINE} short CONNECT answer: no proxy gave the short answer"
        return 0
    fi
    check "${ENGINE} short CONNECT answer: the same empty page is a page, not a failed load" \
        ".status == 200 and .reason != \"navigation_failed\" and (.outcome == \"ok\" or .outcome == \"soft_block\") and $(asked_for "${host}" /emptyclose) == 1"
}

# --- one world per engine ----------------------------------------------------
# run <world> <engine's name> <mix> <until, in seconds of the try>
run() {
    WORLD="$1" ENGINE="$2" DEADLINE="$4" LATE=0
    echo "######## ${ENGINE}"
    if ! up "--overlay=${WORK}/overlay.yaml" "KAGE__PERSONAS__MIX=$3"; then
        fail "${ENGINE}: the world came up"
        return 0
    fi
    sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${WORK}/ca.pem" > /dev/null 2>&1 ||
        note "the CA did not get into the profiles: the https control will say"
    svc restart browser-chromium browser-firefox > /dev/null 2>&1
    both_healthy() { healthy browser-chromium && healthy browser-firefox; }
    until_true 180 "${ENGINE}: both sidecars are healthy again" both_healthy
    ready 180 3

    serve try-a.test "${WORK}/sites.mjs" || { fail "${ENGINE}: the site started"; return 0; }
    local aliases=(--alias try-a.test) host network="qa-${WORLD}_default"
    for host in "${HOSTS[@]}"; do aliases+=(--alias "${host}"); done
    docker network disconnect "${network}" "qa3-${WORLD}-try-a.test" > /dev/null &&
        docker network connect "${aliases[@]}" "${network}" "qa3-${WORLD}-try-a.test" > /dev/null ||
        { _bench "the site got no names"; return 0; }
    until_true 30 "${ENGINE}: the names answer in the world" get http://whole-h-086.test:8080/ping

    local scheme secure=() kind
    for scheme in h s; do
        ask "$(address "${scheme}" "whole-${scheme}-086.test" /whole)" '"max_retries":0,"cache_ttl_s":600'
        tell
        if [ "$(jq ".outcome == \"ok\" and ${WHOLE}" <<< "${BODY}" 2> /dev/null)" = true ]; then
            pass "${ENGINE} ${scheme}: control, a whole page of the try's site is read"
            secure+=("${scheme}")
        else
            not_met "${ENGINE} ${scheme}: a whole page of the try's site is not read; its cases are left out"
        fi
    done
    if [ "${#secure[@]}" -gt 0 ]; then
        scheme="${secure[0]}"
        ask "$(address "${scheme}" "whole-${scheme}-086.test" /whole)" '"max_retries":0,"cache_ttl_s":600'
        check "${ENGINE}: control, the cache is on (the whole page comes from it)" '.cached == true'
    fi

    for scheme in "${secure[@]}"; do
        for kind in "${CUTS[@]}"; do cut_cell "${scheme}" "${kind}"; done
    done
    note "resets the site could not make: $(said RESETFAILED)"
    retries_part
    sessions_part
    connect_part
    for scheme in "${secure[@]}"; do
        for kind in "${GOODS[@]}"; do
            if [ "${scheme} ${kind}" != "s emptyclose" ]; then good_cell "${scheme}" "${kind}"; fi
        done
    done
    requests > "${OUT}/requests-${WORLD}.json" 2> /dev/null
}

run f Firefox '[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' 1700
docker rm --force qa3-f-try-a.test > /dev/null 2>&1
stack down f > /dev/null 2>&1
run c Chrome '[{engine="chromium",os="linux",weight=100}]' 3300
finish
