#!/usr/bin/env bash
# try: cut 404/410 and a redirect to a cut page are no page and are booked to that page's site; whole empty and odd pages are no cut ones
# limit: 40m
# needs: apt:libnss3-tools
#
# Both engines. Six servers of the try's own that write every answer byte for
# byte: https for what has to reach the browser as written (the bench's proxy
# passes a tunnel on as it is), plain http for the redirect to another host.
# The documents (spec 10.2, 8.3; CHANGELOG F516):
#   a page whose connection ends before all of it came is provider_error,
#   navigation_failed, with its status and address and no part of the page;
#   what says neither length nor chunks ends with its connection and is whole;
#   an empty page with a whole, ordinary head is an empty page;
#   a failed navigation counts toward the site's server-error pause.
set -uo pipefail
source "${QA3}/lib.sh"

SITES="try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test"
tmp="$(mktemp --directory)" # keys stay here, never in OUT
cleanup() {
    local one
    for one in ${SITES}; do docker rm --force "qa3-${WORLD}-${one}" > /dev/null 2>&1; done
    rm -rf "${tmp}"
}
trap cleanup EXIT

# --- a CA and one certificate for the six names (never printed) -------------
(
    cd "${tmp}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try 094 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' \
            "$(printf 'DNS:%s,' ${SITES} | sed 's/,$//')" > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext &&
        chmod 644 ca.pem
) > /dev/null 2>&1 || { echo "BENCH the certificates were not made"; exit 3; }

# --- the site ----------------------------------------------------------------
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat << 'JS'
import net from 'node:net';
import tls from 'node:tls';
import zlib from 'node:zlib';

const HTML = 'Content-Type: text/html; charset=utf-8';
const TEXT = 'Content-Type: text/plain; charset=utf-8';
const CLOSE = 'Connection: close';
const COOKIES = ['Set-Cookie: first=1; Path=/', 'Set-Cookie: second=2; Path=/'];
const VARY = ['Vary: Accept-Encoding', 'Vary: Cookie'];
const OK = 'HTTP/1.1 200 OK';
const head = (...rows) => [...rows, '', ''].join('\r\n');
const words = [
  'The corner shop opens at eight and closes at six, except on Friday, when it stays open late.',
  'Bread comes from the bakery across the road, and the eggs from a farm beyond the hill.',
  'On Saturday the pavement is full of crates, and somebody always stops to talk about the weather.',
];
// PART- stands early, END- at the end: a cut answer has the first and not the second.
const page = (k) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>The shop</title></head><body><h1>PART-${k}</h1>` +
  `${words.map((line) => `<p>${line}</p>`).join('')}${words.map((line) => `<p>${line}</p>`).join('')}<h2>END-${k}</h2></body></html>`;

function answer(kind, cut, k) {
  const body = Buffer.from(page(k));
  const half = body.subarray(0, body.length >> 1);
  const sent = cut ? half : body;
  const line = kind.startsWith('s410') ? 'HTTP/1.1 410 Gone' : 'HTTP/1.1 404 Not Found';
  switch (kind) {
    case 's404len':
    case 's410len':
      return [head(line, HTML, `Content-Length: ${body.length}`), sent];
    case 's404chunk':
    case 's410chunk':
      return [head(line, HTML, 'Transfer-Encoding: chunked'), `${sent.length.toString(16)}\r\n`, sent, '\r\n', cut ? '' : '0\r\n\r\n'];
    case 'half':
      return [head(OK, HTML, `Content-Length: ${body.length}`), sent];
    case 'eplain':
      return [head(OK, TEXT, CLOSE)];
    case 'ecookies':
      return [head(OK, TEXT, ...COOKIES, CLOSE)];
    case 'evary':
      return [head(OK, TEXT, ...VARY, CLOSE)];
    case 'lplain':
      return [head(OK, TEXT, 'Content-Length: 0', CLOSE)];
    case 'lcookies':
      return [head(OK, TEXT, ...COOKIES, 'Content-Length: 0', CLOSE)];
    case 'lvary':
      return [head(OK, TEXT, ...VARY, 'Content-Length: 0', CLOSE)];
    case 'ehtml':
      return [head(OK, HTML, CLOSE)];
    case 'len':
      return [head(OK, HTML, `Content-Length: ${body.length}`, CLOSE), body];
    case 'close':
      return [head(OK, HTML, CLOSE), body];
    case 'gzip': {
      const packed = zlib.gzipSync(body);
      return [head(OK, HTML, 'Content-Encoding: gzip', `Content-Length: ${packed.length}`, CLOSE), packed];
    }
    case 'old':
      return [head('HTTP/1.0 200 OK', HTML), body];
    default:
      return [head('HTTP/1.1 404 Not Found', 'Content-Length: 0', CLOSE)];
  }
}

const talk = (scheme) => (socket) => {
  socket.on('error', () => {});
  let got = '';
  const read = (chunk) => {
    got += chunk.toString('latin1');
    if (!got.includes('\r\n\r\n')) return;
    socket.off('data', read);
    const [first, ...rows] = got.split('\r\n\r\n')[0].split('\r\n');
    const url = new URL(first.split(' ')[1], 'http://site.invalid');
    const agent = rows.find((row) => row.toLowerCase().startsWith('user-agent:'))?.slice(11).trim() ?? '';
    const k = url.searchParams.get('k') ?? '';
    const [, kind, one, two] = url.pathname.split('/');
    let parts;
    let cut = false;
    if (kind === 'go') {
      // /go/<host>/<cut|whole>: to the page of that other host, over plain http.
      parts = [head('HTTP/1.1 302 Found', `Location: http://${one}/half/${two}?k=${k}`, 'Content-Length: 0', CLOSE)];
    } else {
      cut = one === 'cut';
      parts = answer(kind, cut, k);
    }
    socket.write(Buffer.concat(parts.map((part) => Buffer.from(part))));
    if (k) console.log(JSON.stringify({ k, scheme, path: url.pathname, cut, from: (socket.remoteAddress ?? '').replace(/^::ffff:/, ''), agent }));
    // In good order, and not at once: what was written is on its way first.
    setTimeout(() => socket.end(), 300);
  };
  socket.on('data', read);
};

const secure = tls.createServer({ key: KEY, cert: CERT, ALPNProtocols: ['http/1.1'] }, talk('https'));
secure.on('tlsClientError', (error) => console.log(`TLSERR ${error.code ?? error.message}`));
net.createServer(talk('http')).listen(80, '0.0.0.0', () => secure.listen(443, '0.0.0.0', () => console.log('listening')));
JS
} > "${tmp}/site.mjs"

# --- the world ---------------------------------------------------------------
up || exit 3
for one in ${SITES}; do serve "${one}" "${tmp}/site.mjs" || exit 3; done
if ! sudo env "QA_REPO=${QA_REPO}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${tmp}/ca.pem" > "${OUT}/trust.log" 2>&1 ||
    ! grep --quiet '^chromium .*: 1 CA entry' "${OUT}/trust.log" || ! grep --quiet '^firefox .*: 1 CA entry' "${OUT}/trust.log"; then
    _bench "the personas were not told the CA: $(tail -n 5 "${OUT}/trust.log")"
    exit 3
fi
# A browser that runs already may not read the profile's database again.
svc restart browser-chromium browser-firefox > /dev/null 2>&1
both_healthy() { healthy browser-chromium && healthy browser-firefox; }
must until_true 120 "the sidecars are healthy again" both_healthy
must ready 180
PROXIES=" $(for one in proxy-a proxy-b proxy-c; do docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "${one}")"; done | tr '\n' ' ') "

# --- helpers ------------------------------------------------------------------
ENGINE='' MAIN='' N=0 K='' URL='' WHAT='' LEVEL=3 O='-' R='-' S='-' U='-' D='-' A='-' BEFORE=0
declare -a ROWS=()

records() { served "$1" | grep '^{' | jq -c --arg k "$2" 'select(.k == $k)' 2> /dev/null; } # <host> <k>
hits() { records "$1" "$2" | grep -c .; }                                                  # <host> <k>

# ask <part> <case> <level> <url without k>: one visit. Leaves K, URL, BODY and O R S U D A.
ask() {
    N=$((N + 1))
    K="${ENGINE:0:2}${N}x"
    LEVEL="$3"
    URL="$4?k=${K}"
    WHAT="${ENGINE} L${LEVEL} $1 $2"
    BEFORE="${_failed}"
    local more="\"max_retries\":0,\"timeout_ms\":30000,\"include\":[\"dom\",\"raw\",\"headers\"],\"persona\":{\"engines\":[\"${ENGINE}\"]}"
    if [ "${LEVEL}" = 3 ]; then more="${more},\"behavior\":{\"dwell_ms\":2000}"; fi
    fetch "${URL}" "${LEVEL}" "${more}"
    O="$(value '.outcome // "-"')" R="$(value '.reason // "-"')" S="$(value '.status // "-"')" U="$(value '.final_url // "-"')"
    D="$(value 'if .dom_html == null then "no" else "yes" end')"
    A="$(value '[.attempts[]? | "\(.outcome)/\(.reason // "-")/\(.status // "-")/\(.total_ms)ms"] | join(",")')"
    note "${WHAT}: HTTP ${STATUS}, ${O}, reason ${R}, status ${S}, document ${D}, final_url ${U}, attempts ${A:-none}"
}
# table <part> <case> <host>: a line for the table at the end.
table() {
    ROWS+=("$(printf '%-8s L%s %-5s %-16s %-14s %-18s %-4s %-3s %-5s %-44s %s' "${ENGINE}" "${LEVEL}" "$1" "$2" "${O}" "${R}" "${S}" "${D}" "$(hits "$3" "${K}")" "${A:-none}" "${U}")")
}
# met <host>: the site served this visit. Not met where it did not, or where Kage held it back.
met() {
    case "${R}" in
    server_errors | domain_paused | no_persona)
        not_met "${WHAT}: held back (${R}), the page was not asked for"
        return 1
        ;;
    esac
    if [ "$(hits "$1" "${K}")" -ge 1 ]; then return 0; fi
    not_met "${WHAT}: the site was not asked (HTTP ${STATUS}, ${O} ${R}); $(served "$1" | grep '^TLSERR' | tail -n 2)"
    return 1
}
# site_side <host>: asked once, by a browser of that engine, through a proxy.
site_side() {
    local record agent from token=Chrome/ right=no through=no
    [ "${ENGINE}" = firefox ] && token=Firefox/
    record="$(records "$1" "${K}" | head -n 1)"
    agent="$(jq -r .agent <<< "${record}")"
    from="$(jq -r .from <<< "${record}")"
    [[ "${agent}" == *"${token}"* ]] && right=yes
    [[ "${PROXIES}" == *" ${from} "* ]] && through=yes
    equal "${WHAT}: $1 was asked once, by a ${ENGINE} browser, through a proxy" "$(hits "$1" "${K}") ${right} ${through}" "1 yes yes"
}
# shown: the text of the document, without the head, the tags and white space.
shown() { value '.dom_html // ""' | tr -d '\n' | sed 's~<head[ >].*</head>~~; s~<[^>]*>~~g' | tr -d '[:space:]'; }
# evidence: after a failed check of this visit, the whole answer but the bulk.
evidence() {
    [ "${_failed}" -gt "${BEFORE}" ] || return 0
    note "${WHAT}: answer: $(jq -c 'if .dom_html then .dom_html |= .[0:300] else . end' <<< "${BODY}" 2> /dev/null | head -c 2000)"
}

# is_whole <status> <final url>: a page that came whole.
is_whole() {
    equal "${WHAT}: ok, its status, its address, a document, one attempt" \
        "${STATUS} ${O} ${S} ${U} ${D} $(value '.attempts | length')" "200 ok $1 $2 yes 1"
    check "${WHAT}: the document is the whole page" ".dom_html // \"\" | contains(\"END-${K}\")"
}
# is_cut <status> <final url>: a page that broke off.
is_cut() {
    equal "${WHAT}: provider_error, navigation_failed, its status, its address" \
        "${STATUS} ${O} ${R} ${S} ${U}" "200 provider_error navigation_failed $1 $2"
    check "${WHAT}: no part of the page came" \
        ".dom_html == null and .raw_body == null and .artifacts.dom_html == null and .artifacts.raw_body == null and (tostring | contains(\"PART-${K}\") | not)"
    check "${WHAT}: one attempt, navigation_failed with the status, soon" \
        "(.attempts | length) == 1 and .attempts[0].reason == \"navigation_failed\" and .attempts[0].status == $1 and .attempts[0].total_ms < 20000"
}
# is_empty: a whole, empty 200.
is_empty() {
    equal "${WHAT}: ok, 200, its address, a document, one attempt" \
        "${STATUS} ${O} ${S} ${U} ${D} $(value '.attempts | length')" "200 ok 200 ${URL} yes 1"
    equal "${WHAT}: the document shows nothing" "$(shown)" ""
}

# one <part> <case> <level> <path> <is_whole|is_cut|is_empty> [status]: on MAIN over https.
one() {
    ask "$1" "$2" "$3" "https://${MAIN}$4"
    if met "${MAIN}"; then
        case "$5" in
        is_empty) is_empty ;;
        *) "$5" "$6" "${URL}" ;;
        esac
        site_side "${MAIN}"
        evidence
    fi
    table "$1" "$2" "${MAIN}"
}

# --- first: the ordinary case works with both engines ------------------------
for ENGINE in chromium firefox; do
    MAIN=try-a.test
    [ "${ENGINE}" = firefox ] && MAIN=try-c.test
    ask 0 control 3 "https://${MAIN}/len/whole"
    must equal "${WHAT}: an ordinary https page at level 3 is read on this stack" "${STATUS} ${O} ${S}" "200 ok 200"
    must check "${WHAT}: whole" ".dom_html // \"\" | contains(\"END-${K}\")"
    must equal "${WHAT}: by that engine" "$(value '[.attempts[].engine] | unique | join(",")')" "${ENGINE}"
done

for ENGINE in chromium firefox; do
    if [ "${ENGINE}" = chromium ]; then
        MAIN=try-a.test A_HOST=try-b.test B_HOST=try-e.test
    else
        MAIN=try-c.test A_HOST=try-d.test B_HOST=try-f.test
    fi

    echo "==> ${ENGINE} 1: a 404 and a 410 that break off, each after the same whole"
    for level in 3 2; do
        for kind in s404len s404chunk s410len s410chunk; do
            status="${kind:1:3}"
            one 1 "${kind}-whole" "${level}" "/${kind}/whole" is_whole "${status}"
            one 1 "${kind}-cut" "${level}" "/${kind}/cut" is_cut "${status}"
        done
    done

    echo "==> ${ENGINE} 2: a 302 on ${A_HOST} to a page on ${B_HOST}"
    ask 2 redirect-whole 3 "http://${A_HOST}/go/${B_HOST}/whole"
    target="http://${B_HOST}/half/whole?k=${K}"
    if met "${B_HOST}"; then
        is_whole 200 "${target}"
        site_side "${A_HOST}"
        site_side "${B_HOST}"
        equal "${WHAT}: the page was asked for over plain http" "$(records "${B_HOST}" "${K}" | head -n 1 | jq -r .scheme)" http
        evidence
    fi
    table 2 redirect-whole "${B_HOST}"

    # Three in a row, and nothing between: the site they are booked to is paused.
    broken=0
    for i in 1 2 3; do
        ask 2 "redirect-cut-${i}" 3 "http://${A_HOST}/go/${B_HOST}/cut"
        target="http://${B_HOST}/half/cut?k=${K}"
        if met "${B_HOST}"; then
            is_cut 200 "${target}"
            site_side "${A_HOST}"
            site_side "${B_HOST}"
            note "${WHAT}: redirects: $(value '.redirects | tostring')"
            evidence
            if [ "${O} ${R}" = "provider_error navigation_failed" ]; then broken=$((broken + 1)); fi
        fi
        table 2 "redirect-cut-${i}" "${B_HOST}"
    done
    third="${SECONDS}"
    if [ "${broken}" -ne 3 ]; then
        not_met "${ENGINE}: which site is booked (only ${broken} of 3 visits ended as a failed navigation)"
    else
        # The redirecting site first: a wait at the paused one would outlast a pause.
        ask 2 probe-redirector 2 "http://${A_HOST}/len/whole"
        late=$((SECONDS - third))
        equal "${WHAT}: the site that only redirected is read" "${STATUS} ${O} ${R} $(hits "${A_HOST}" "${K}")" "200 ok - 1"
        equal "${WHAT}: and at once, not after a pause (${late} s after the third)" "$([ "${late}" -lt 20 ] && echo yes || echo no)" yes
        evidence
        table 2 probe-redirector "${A_HOST}"

        ask 2 probe-page-site 2 "http://${B_HOST}/len/whole"
        since=$((SECONDS - third))
        # The documents allow both: refused at once (spec 8.3), or waited out
        # where the pause ends within the request's own wait (fetching.md).
        if [ "${STATUS} ${O} ${R} $(hits "${B_HOST}" "${K}")" = "200 provider_error server_errors 0" ]; then
            pass "${WHAT}: after 3 broken pages the page's own site is paused (refused)"
        elif [ "${STATUS} ${O}" = "200 ok" ] && [ "${since}" -ge 27 ]; then
            pass "${WHAT}: after 3 broken pages the page's own site is paused (waited, read ${since} s after the third)"
        elif [ "${late}" -ge 20 ]; then
            not_met "${WHAT}: asked too late to see a 30 s pause"
        else
            fail "${WHAT}: after 3 broken pages the page's own site is paused" \
                "expected: provider_error server_errors and not asked, or read only once 30 s were over"$'\n'"got: HTTP ${STATUS} ${O} ${R}, ${since} s after the third"
        fi
        evidence
        table 2 probe-page-site "${B_HOST}"
    fi
    for host in "${A_HOST}" "${B_HOST}"; do
        call GET "/v1/policies/domains/${host}"
        note "${ENGINE}: the policy preview of ${host}: HTTP ${STATUS}, paused_until $(value .paused_until)"
    done

    echo "==> ${ENGINE} 3: empty pages, the same head with Content-Length: 0 first"
    for head in plain cookies vary; do
        one 3 "length0-${head}" 3 "/l${head}/whole" is_empty
        one 3 "close-${head}" 3 "/e${head}/whole" is_empty
    done

    echo "==> ${ENGINE} 4: whole pages in odd but common shapes"
    for kind in len close gzip old; do
        one 4 "${kind}" 3 "/${kind}/whole" is_whole 200
    done

    # Last on this site: the documents allow a soft block here, and it cools the persona.
    ask 3 close-empty-html 3 "https://${MAIN}/ehtml/whole"
    if met "${MAIN}"; then
        check "${WHAT}: ok or soft_block, 200, and no failed navigation" \
            '(.outcome == "ok" or .outcome == "soft_block") and .status == 200 and .reason != "navigation_failed" and (.attempts | length) == 1 and .attempts[0].reason != "navigation_failed"'
        note "${WHAT}: block: $(value '.block | tostring')"
        site_side "${MAIN}"
        evidence
    fi
    table 3 close-empty-html "${MAIN}"
done

# --- the tables ----------------------------------------------------------------
for engine in chromium firefox; do
    echo "==> table, ${engine}"
    printf '%-8s L  %-5s %-16s %-14s %-18s %-4s %-3s %-5s %-44s %s\n' engine part case outcome reason st doc asked 'attempts (outcome/reason/status/time)' final_url
    printf '%s\n' "${ROWS[@]}" | grep "^${engine} "
done

if [ "${_failed}" -gt 0 ]; then
    echo "----- kage"
    klog kage | grep -E 'WARN|ERROR' | tail -n 30
    for one in browser-chromium browser-firefox; do
        echo "----- ${one}"
        klog "${one}" | tail -n 30
    done
fi
finish
