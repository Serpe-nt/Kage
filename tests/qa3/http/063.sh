#!/usr/bin/env bash
# try: a body that breaks off at levels 0, 1 and 2: never a whole one, never kept, asked how often
# limit: 30m
# needs: apt:libnss3-tools
#
# A raw https server of the try's own (three names, one for each level):
#   whole   the whole body with its Content-Length           (control)
#   closed  no length, the whole body, a clean close         (allowed)
#   short   Content-Length of the whole body, half, a clean close
#   chunk   chunked, half, a clean close, no last chunk
#   reset   Content-Length of the whole body, half, a TCP reset (the world's
#           proxy passes that on as stray bytes and a close)
# https, because the world's proxy re-frames a plain http answer and leaves a
# broken one open: over CONNECT it relays the bytes.
set -uo pipefail
source "${QA3}/lib.sh"

work="$(mktemp --directory)"
trap 'rm -rf "${work}"' EXIT

# --- a CA and one certificate for the three names (never printed) ----------
(
    cd "${work}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Kage QA 063 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test,DNS:try-b.test,DNS:try-c.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext
) > /dev/null 2>&1 || { echo "BROKEN no certificate could be made"; exit 3; }
chmod 755 "${work}"
chmod 644 "${work}/ca.pem"

{
    echo "const KEY = \`$(cat "${work}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${work}/leaf.pem")\`;"
    cat << 'JS'
import net from 'node:net';
import tls from 'node:tls';

const context = tls.createSecureContext({ key: KEY, cert: CERT });
const lines = [];
for (let i = 1; i <= 60; i += 1) lines.push(`<p>Line ${i}: the shop lists apples, pears and plums at a fair price today.</p>`);
const page = Buffer.from(
  `<!DOCTYPE html><html><head><meta charset="utf-8"><title>Price list</title></head><body><h1>OPENING-MARKER</h1>${lines.join('\n')}<h2>CLOSING-MARKER</h2></body></html>`,
);
const half = page.subarray(0, Math.floor(page.length / 2));
const head = (extra) => `HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n${extra}Connection: close\r\n\r\n`;

const answer = (secure, raw, path) => {
  const kind = path.split('/')[1];
  const sent = (part) => () => console.log(`SENT ${path} ${part.length} of ${page.length}`);
  const send = (top, part, then) => secure.write(Buffer.concat([Buffer.from(top), part]), then);
  const whole = `Content-Length: ${page.length}\r\n`;
  if (kind === 'whole') {
    send(head(whole), page, sent(page));
    secure.end();
  } else if (kind === 'closed') {
    send(head(''), page, sent(page));
    secure.end();
  } else if (kind === 'short') {
    send(head(whole), half, sent(half));
    secure.end();
  } else if (kind === 'chunk') {
    const chunk = Buffer.concat([Buffer.from(`${half.length.toString(16)}\r\n`), half, Buffer.from('\r\n')]);
    send(head('Transfer-Encoding: chunked\r\n'), chunk, sent(half));
    secure.end();
  } else if (kind === 'reset') {
    send(head(whole), half, () => {
      sent(half)();
      setTimeout(() => {
        try {
          raw.resetAndDestroy();
          console.log(`RESET ${path}`);
        } catch (error) {
          console.log(`RESETFAILED ${error.code}`);
        }
      }, 700);
    });
  } else {
    secure.end('HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
  }
};

net
  .createServer((raw) => {
    raw.on('error', () => {});
    const secure = new tls.TLSSocket(raw, { isServer: true, secureContext: context });
    secure.on('error', () => {});
    let asked = '';
    let done = false;
    secure.on('data', (data) => {
      if (done) return;
      asked += data.toString('latin1');
      if (!asked.includes('\r\n\r\n')) return;
      done = true;
      const [method, target] = asked.split(' ');
      const path = target.split('?')[0];
      console.log(`ASK ${path} ${method}`);
      answer(secure, raw, path);
    });
  })
  .listen(8080, '0.0.0.0', () => console.log('listening'));
JS
} > "${work}/site.mjs"

cat > "${work}/ca.yaml" << YAML
services:
  kage:
    environment:
      RUST_LOG: info,kage_scheduler=debug,kage_http=debug
      KAGE__HTTP__CA_FILE: /run/qa/ca.pem
    volumes:
      - ${work}/ca.pem:/run/qa/ca.pem:ro
YAML

# The pause after three server errors would hide how often a site is asked, so
# it is put out of reach. One chromium persona and two firefox ones.
up "--overlay=${work}/ca.yaml" \
    KAGE__SCHEDULER__SERVER_ERRORS__AFTER=1000 \
    'KAGE__PERSONAS__MIX=[{engine="chromium",os="linux",weight=34},{engine="firefox",os="windows",weight=33},{engine="firefox",os="macos",weight=33}]' || exit 3

# The browsers trust the CA too, then start again.
trusted=1
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${work}/ca.pem" || trusted=0
svc restart browser-chromium browser-firefox > /dev/null 2>&1
both_healthy() { healthy browser-chromium && healthy browser-firefox; }
until_true 180 "both sidecars are healthy again" both_healthy
ready 180 3

for name in try-a.test try-b.test try-c.test; do
    serve "${name}" "${work}/site.mjs" || exit 3
done

firefoxes="$(cli persona list --json | jq '[.personas[] | select(.ready and .engine == "firefox")] | length')"
note "ready firefox personas: ${firefoxes}"

# --- helpers ----------------------------------------------------------------

hits() { served "$1" | grep --count "^ASK $2 "; }
sent_line() { served "$1" | grep "^SENT $2 " | head -n 1; }
_ended() { call GET "/v1/results/$1"; [ "${STATUS}" = 200 ]; }
# ask <url> <level> <members>: a fetch, waited for to its end.
ask() {
    call POST /v1/fetch "{\"url\":\"$1\",\"level\":$2,\"timeout_ms\":45000,\"cache_ttl_s\":600,$3}"
    if [ "${STATUS}" = 202 ]; then
        local id
        id="$(value .id)"
        until_true 400 "request ${id} ended" _ended "${id}"
    fi
}
tell() {
    note "HTTP ${STATUS}: $(value '{outcome, reason, status, truncated, cached, raw: (.raw_body // "" | length), dom: (.dom_html // "" | length), attempts: [.attempts[]? | [.outcome, .reason, .status]]}' | tr -d '\n ')"
}
personas_of() { value '[.attempts[]?.persona] | unique | length'; }
FAILURE='(.outcome == "provider_error" or .outcome == "timeout")'

# --- levels 0 and 1 ----------------------------------------------------------

plain_level() {
    local level="$1" host="$2" raw='"include":["raw"]' kind path asked_before asked url

    echo "== level ${level}: the control, a whole body"
    path="/whole/${level}"
    ask "https://${host}:8080${path}" "${level}" "${raw}"
    tell
    check "L${level} whole: ok, not cut, both markers" \
        '.outcome == "ok" and .truncated == false and (.raw_body | contains("OPENING-MARKER") and contains("CLOSING-MARKER"))'
    if [ "${HELD}" != true ]; then note "without the control the cases of level ${level} say nothing: left out"; return; fi
    equal "L${level} whole: the site was asked once" "$(hits "${host}" "${path}")" 1
    ask "https://${host}:8080${path}" "${level}" "${raw}"
    tell
    check "L${level} whole: the second time it comes from the cache (so the cache is on)" '.cached == true'
    equal "L${level} whole: the site was not asked again" "$(hits "${host}" "${path}")" 1

    echo "== level ${level}: a body that ends by closing"
    path="/closed/${level}"
    ask "https://${host}:8080${path}" "${level}" "${raw}"
    tell
    check "L${level} closed: ok, not cut, all of it" \
        '.outcome == "ok" and .truncated == false and (.raw_body | contains("OPENING-MARKER") and contains("CLOSING-MARKER"))'
    equal "L${level} closed: the site was asked once" "$(hits "${host}" "${path}")" 1

    for kind in short chunk reset; do
        echo "== level ${level}: ${kind}"
        path="/${kind}/${level}"
        url="https://${host}:8080${path}"
        ask "${url}" "${level}" "${raw}"
        tell
        note "site: $(sent_line "${host}" "${path}")"
        asked="$(hits "${host}" "${path}")"
        note "asked ${asked} times, attempts $(value '.attempts | length'), personas $(personas_of)"
        check "L${level} ${kind}: the request ends as a failure" "${FAILURE}"
        check "L${level} ${kind}: the reason is the site's (connection_failed or navigation_failed)" \
            '.reason == "connection_failed" or .reason == "navigation_failed"'
        equal "L${level} ${kind}: no part of the body is returned" "$(grep --count 'OPENING-MARKER' <<< "${BODY}")" 0
        equal "L${level} ${kind}: each attempt asked the site once" "${asked}" "$(value '.attempts | length')"
        if [ "${level}" = 0 ]; then
            equal "L0 ${kind}: asked three times (max_retries 2)" "${asked}" 3
        else
            local least=$((firefoxes < 3 ? firefoxes : 3))
            equal "L1 ${kind}: retried, at least ${least} and at most 3 attempts" \
                "$([ "${asked}" -ge "${least}" ] && [ "${asked}" -le 3 ] && echo yes || echo "${asked}")" yes
        fi
        asked_before="${asked}"
        ask "${url}" "${level}" "${raw},\"max_retries\":0"
        tell
        check "L${level} ${kind} again: not from the cache" '.cached != true'
        check "L${level} ${kind} again: a failure, no page" "${FAILURE} and .raw_body == null"
        equal "L${level} ${kind} again, max_retries 0: the site was asked once more" \
            "$(($(hits "${host}" "${path}") - asked_before))" 1
    done

    echo "== level ${level}: cut at max_body_bytes before the site breaks off"
    path="/short/long${level}"
    url="https://${host}:8080${path}"
    ask "${url}" "${level}" "${raw},\"max_body_bytes\":1000"
    tell
    check "L${level} cut: ok, truncated, the first 1000 bytes" \
        '.outcome == "ok" and .truncated == true and (.raw_body | length) == 1000 and (.raw_body | contains("OPENING-MARKER"))'
    asked_before="$(hits "${host}" "${path}")"
    ask "${url}" "${level}" "${raw},\"max_body_bytes\":1000"
    tell
    check "L${level} cut again: not from the cache" '.cached != true'
    equal "L${level} cut again: the site was asked again" "$(($(hits "${host}" "${path}") > asked_before ? 1 : 0))" 1
}

plain_level 0 try-a.test
if [ "${firefoxes}" -ge 1 ]; then plain_level 1 try-b.test; else not_met "level 1: no firefox persona is ready"; fi

# --- level 2 -----------------------------------------------------------------

browser_level() {
    local engine="$1" host=try-c.test kind path url asked_before asked half
    local members="\"include\":[\"dom\"],\"persona\":{\"engines\":[\"${engine}\"]}"

    echo "== level 2, ${engine}: the control, a whole page"
    path="/whole/${engine}"
    url="https://${host}:8080${path}"
    ask "${url}" 2 "${members}"
    tell
    if [ "$(jq '.outcome == "ok" and (.dom_html | contains("CLOSING-MARKER"))' <<< "${BODY}" 2> /dev/null)" != true ]; then
        not_met "level 2 ${engine}: a whole page over https was not read (trust.sh ok: ${trusted}); its cases are left out"
        return
    fi
    pass "L2 ${engine} whole: ok, the whole page"
    ask "${url}" 2 "${members}"
    tell
    check "L2 ${engine} whole: the second time it comes from the cache" '.cached == true'

    echo "== level 2, ${engine}: a page that ends by closing"
    path="/closed/${engine}"
    ask "https://${host}:8080${path}" 2 "${members}"
    tell
    check "L2 ${engine} closed: ok, not cut, the whole page" \
        '.outcome == "ok" and .truncated == false and (.dom_html | contains("CLOSING-MARKER"))'

    for kind in short chunk reset; do
        echo "== level 2, ${engine}: ${kind}"
        path="/${kind}/${engine}"
        url="https://${host}:8080${path}"
        ask "${url}" 2 "${members}"
        tell
        note "site: $(sent_line "${host}" "${path}")"
        asked="$(hits "${host}" "${path}")"
        note "asked ${asked} times, attempts $(value '.attempts | length'), personas $(personas_of)"
        equal "L2 ${engine} ${kind}: the control, the site was asked and sent only a part" \
            "$([ "${asked}" -ge 1 ] && [ -n "$(sent_line "${host}" "${path}")" ] && echo yes)" yes
        check "L2 ${engine} ${kind}: the request has an outcome" '.outcome != null'
        # Half a page: ok, not said to be cut, the start of it there and not its end.
        half="$(jq '.outcome == "ok" and .truncated != true and (.dom_html // "" | contains("OPENING-MARKER") and (contains("CLOSING-MARKER") | not))' <<< "${BODY}" 2> /dev/null)"
        equal "L2 ${engine} ${kind}: half a page is not given as a whole one" "${half}" false
        asked_before="${asked}"
        ask "${url}" 2 "${members},\"max_retries\":0"
        tell
        check "L2 ${engine} ${kind} again: not from the cache" '.cached != true'
        equal "L2 ${engine} ${kind} again: the site was asked again" "$(($(hits "${host}" "${path}") > asked_before ? 1 : 0))" 1
    done
}

browser_level chromium
browser_level firefox

equal "the control: every reset the site meant to make was made" "$(for n in try-a.test try-b.test try-c.test; do served "$n"; done | grep --count RESETFAILED)" 0
note "kage's words for the failed http attempts:"
klog | grep -o '\(the response body could not be read\|the request failed\|the TLS handshake with the target failed\): [a-z ]*' | sort | uniq -c | sed 's/^/     /'
note "body errors in kage's log: $(klog | grep --count 'response body could not be read')"
finish
