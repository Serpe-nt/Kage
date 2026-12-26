#!/usr/bin/env bash
# try: whole empty pages with no length and no chunks (ordinary, repeated header lines, unusual spacing) over http and https, by a level 2 fetch and a flow's goto, Firefox with Chrome beside it; their cookies; short bodies; one head that breaks off (F612, F516)
# limit: 55m
set -uo pipefail
source "${QA3}/lib.sh"

# Expected (spec, at "A page whose connection ends before all of it came";
# CHANGELOG 3.0.0 "A page whose connection ends half way is no page"):
#   - an empty page whose head is whole and written as servers write it is
#     `ok`, 200, empty (2.2.1 gave it so), repeated lines included, and both
#     cookies come with the persona's next request;
#   - a head written in an unusual way (no space after a colon, a space at a
#     value's end) "ends as a failed load too": `ok` or `navigation_failed`
#     passes, but Chrome over https has no such check and is expected `ok`;
#   - the same heads with a short body are `ok` with the body;
#   - a head that broke off is `navigation_failed` and no part of a page.
# The type is text/plain: an empty text/html answer is `soft_block` by the
# shipped signature soft-empty-body, whatever the browser did with it.
#
# The bench's proxy (tests/qa/proxy.mjs) writes a plain http answer's head
# anew with node, which sends such an answer on in chunks: no browser would be
# sent a page without a length. So this try puts a proxy of its own in the
# three places, which hands the answer on byte for byte, and prints it.

tmp="$(mktemp --directory)" # keys stay here, never in OUT

# --- a CA and a certificate for try-a.test --------------------------------
(
    cd "${tmp}" &&
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext &&
        chmod 644 ca.pem
) > /dev/null 2>&1 || { echo "BENCH the certificates were not made"; exit 3; }

# --- the proxy: the bytes of an answer go on as they came -----------------
cat > "${tmp}/proxy.mjs" <<'JS'
import net from 'node:net';

const say = (what) => console.log(JSON.stringify(what));
const refuse = (socket, status) => socket.end(`HTTP/1.1 ${status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n`);

net.createServer((client) => {
  client.on('error', () => {});
  let got = Buffer.alloc(0);
  const read = (chunk) => {
    got = Buffer.concat([got, chunk]);
    const end = got.indexOf('\r\n\r\n');
    if (end < 0) return;
    client.off('data', read);
    client.pause();
    const [first, ...lines] = got.subarray(0, end).toString('latin1').split('\r\n');
    const rest = got.subarray(end + 4);
    const [method, target] = first.split(' ');
    // The healthcheck of the compose file.
    if (target.startsWith('/')) return client.end('HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}');
    const url = new URL(method === 'CONNECT' ? `http://${target}` : target);
    if (!url.hostname.endsWith('.test')) return refuse(client, '403 Forbidden');
    const port = method === 'CONNECT' ? Number(target.slice(target.lastIndexOf(':') + 1)) : Number(url.port || 80);
    let open = false;
    const upstream = net.connect(port, url.hostname, () => {
      open = true;
      if (method === 'CONNECT') {
        client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
      } else {
        const kept = lines.filter((line) => !/^(proxy-authorization|proxy-connection|connection):/i.test(line));
        upstream.write(`${method} ${url.pathname}${url.search} HTTP/1.1\r\n${[...kept, 'Connection: close'].join('\r\n')}\r\n\r\n`, 'latin1');
        if (url.hostname.startsWith('try-')) {
          let answer = Buffer.alloc(0);
          upstream.on('data', (part) => {
            if (answer.length < 4000) answer = Buffer.concat([answer, part]);
          });
          upstream.on('end', () => say({ what: 'relayed', url: target, answer: answer.toString('latin1') }));
        }
      }
      upstream.write(rest);
      upstream.pipe(client);
      client.pipe(upstream);
    });
    upstream.on('error', () => (open ? client.destroy() : refuse(client, '502 Bad Gateway')));
    client.on('close', () => upstream.destroy());
  };
  client.on('data', read);
}).listen(3128, '0.0.0.0');

for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
JS
chmod 644 "${tmp}/proxy.mjs"
{
    echo "services:"
    for one in proxy-a proxy-b proxy-c; do
        printf '  %s:\n    volumes:\n      - %s/proxy.mjs:/try-proxy.mjs:ro\n    command: [/try-proxy.mjs]\n' "${one}" "${tmp}"
    done
} > "${tmp}/proxies.yaml"

# --- the site: http on 8080, https on 443, every byte its own --------------
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat <<'JS'
import net from 'node:net';
import tls from 'node:tls';

const say = (what) => console.log(JSON.stringify(what));
const TYPE = 'Content-Type: text/plain; charset=utf-8';
const cookie = (name) => `Set-Cookie: ${name}; Path=/; Max-Age=3600`;
const HEADS = {
  plain: () => [TYPE],
  cookies: (k) => [TYPE, cookie(`a_${k}=1`), cookie(`b_${k}=2`)],
  vary: () => [TYPE, 'Vary: Accept-Encoding', 'Vary: Cookie'],
  nospace: () => [TYPE, 'Cache-Control:no-store'],
  trail: () => [TYPE, 'Cache-Control: no-store '],
  mixed: (k) => [TYPE, 'Vary: Accept-Encoding', 'Vary: Cookie', 'Cache-Control: no-store', 'Cache-Control: max-age=0', cookie(`a_${k}=1`)],
};

const answer = (scheme) => (socket) => {
  socket.on('error', () => {});
  let got = '';
  const read = (chunk) => {
    got += chunk.toString('latin1');
    if (!got.includes('\r\n\r\n')) return;
    socket.off('data', read);
    const [first, ...lines] = got.split('\r\n\r\n')[0].split('\r\n');
    const url = new URL(first.split(' ')[1], 'http://x');
    const k = url.searchParams.get('k');
    const jar = lines.filter((line) => /^cookie:/i.test(line)).map((line) => line.slice(7).trim()).join('; ');
    const date = `Date: ${new Date().toUTCString()}`;
    let head;
    let body = '';
    if (url.pathname === '/p') {
      const name = url.searchParams.get('h');
      if (name === 'cut') {
        // The connection ends inside a header line.
        head = `HTTP/1.1 200 OK\r\n${date}\r\n${TYPE}\r\nConnection: clo`;
      } else {
        if (url.searchParams.get('b') === 'short') body = `Marker-${k}. The corner shop is closed on Sunday.`;
        head = ['HTTP/1.1 200 OK', date, ...HEADS[name](k), 'Connection: close', '', ''].join('\r\n');
      }
    } else if (url.pathname === '/next') {
      body = 'The next page of the corner shop.';
      head = ['HTTP/1.1 200 OK', date, TYPE, `Content-Length: ${body.length}`, 'Connection: close', '', ''].join('\r\n');
    } else {
      head = 'HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n';
    }
    if (k) say({ what: 'sent', k, scheme, path: url.pathname, cookie: jar, head, body });
    socket.end(head + body, 'latin1');
  };
  socket.on('data', read);
};

const secure = tls.createServer({ key: KEY, cert: CERT, ALPNProtocols: ['http/1.1'] }, answer('https'));
secure.on('tlsClientError', (error) => console.log(`TLSERR ${error.code ?? error.message}`));
net.createServer(answer('http')).listen(8080, '0.0.0.0', () => secure.listen(443, '0.0.0.0', () => console.log('listening')));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
up "--overlay=${tmp}/proxies.yaml" || exit 3
serve try-a.test "${tmp}/site.mjs" || exit 3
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

HEADS="plain cookies vary nospace trail mixed"
ENGINE='' SCHEME='' BASE='' SESSION='' MORE='' K='' O='-' R='-' S='-' D=no T='' COOKIE='' CAME='-' ITEMS='' FINAL='{}'
ROWS=()

# row <via> <head> <body>: a line of the table at the end, from O R S CAME.
row() { ROWS+=("$(printf '%-9s %-6s %-6s %-8s %-6s %-16s %-19s %-7s %s' "${ENGINE}" "${SCHEME}" "$1" "$2" "$3" "${O}" "${R}" "${S}" "${CAME}")"); }
sent() { served try-a.test | grep '^{' | jq -c --arg k "$1" 'select(.what == "sent" and .k == $k)' 2> /dev/null; }
relayed() {
    local one
    for one in proxy-a proxy-b proxy-c; do klog "${one}"; done | grep '^{' |
        jq -c --arg k "$1" 'select(.what == "relayed" and (.url | endswith("k=" + $k)))' 2> /dev/null
}
# wire <k>: prints what went out for that visit, and over plain http what the
# browser's side of the proxy was handed.
wire() {
    local record first got
    record="$(sent "$1")"
    if [ -z "${record}" ]; then
        fail "$1: the site was asked" "expected: a request at the site"$'\n'"got: none; $(served try-a.test | grep '^TLSERR' | tail -n 2)"
        return
    fi
    first="$(head -n 1 <<< "${record}" | jq -c '.head + .body')"
    note "$1: the site was asked $(grep -c . <<< "${record}") time(s) and sent: ${first}"
    if [ "${SCHEME}" = http ]; then
        got="$(relayed "$1" | head -n 1 | jq -c '.answer')"
        note "$1: the proxy handed on: ${got:-nothing}"
        equal "$1: the browser was sent the answer byte for byte as the site wrote it" "${got}" "${first}"
    fi
}
# text_of <result>: what its document shows, without white space.
text_of() { jq -r '.dom_html // empty' <<< "$1" 2> /dev/null | tr -d '\n' | sed 's~<head[ >].*</head>~~; s~<[^>]*>~~g' | tr -d '[:space:]'; }
document_of_result() {
    # "unknown": no result at all, which shows neither a page nor the lack of one.
    D="$(jq -r 'if .dom_html != null then "yes" elif has("outcome") then "no" else "unknown" end' <<< "$1" 2> /dev/null)"
    T="$(text_of "$1")"
}
verdict_of_result() {
    O="$(value '.outcome // "-"' "$1")"
    R="$(value '.reason // .attempts[-1].reason // "-"' "$1")"
    S="$(value '.status // "-"' "$1")"
}
got_words() { echo "outcome ${O}, reason ${R}, status ${S}, document ${D}, its text '${T:0:80}'"; }
# may_refuse <head>: whether the documents allow a failed load for that head.
may_refuse() {
    case "$1" in
    nospace | trail) [ "${ENGINE}" = firefox ] || [ "${SCHEME}" = http ] ;;
    *) return 1 ;;
    esac
}
# judge <what> <head> <empty|short>: of O, R, S, D, T and K.
judge() {
    local whole=no refused=no
    if [ "$2" = cut ]; then
        if [ "${O}" = provider_error ] && [ "${R}" = navigation_failed ] && [ "${D}" = no ]; then
            pass "$1: a head that broke off is navigation_failed and no page"
        else
            fail "$1: a head that broke off is navigation_failed and no page" "expected: provider_error, navigation_failed, no document"$'\n'"got: $(got_words)"
        fi
    elif [ "$3" = short ]; then
        if [ "${O}" = ok ] && [ "${S}" = 200 ] && grep -q -F "Marker-${K}" <<< "${T}"; then
            pass "$1: ok with its short body"
        else
            fail "$1: ok with its short body" "expected: ok, 200, the text with Marker-${K}"$'\n'"got: $(got_words)"
        fi
    else
        if [ "${O}" = ok ] && [ "${S}" = 200 ] && [ "${D}" = yes ] && [ -z "${T}" ]; then whole=yes; fi
        if [ "${O}" = provider_error ] && [ "${R}" = navigation_failed ] && [ "${D}" = no ]; then refused=yes; fi
        if may_refuse "$2"; then
            if [ "${whole}" = yes ] || [ "${refused}" = yes ]; then
                pass "$1: an empty page or a failed load, both documented for this head (came: ${O} ${R})"
            else
                fail "$1: an empty page or a failed load" "expected: ok, 200, an empty document; or provider_error, navigation_failed"$'\n'"got: $(got_words)"
            fi
        elif [ "${whole}" = yes ]; then
            pass "$1: a whole empty page is ok and empty"
        else
            fail "$1: a whole empty page is ok and empty" "expected: ok, 200, an empty document"$'\n'"got: $(got_words)"
        fi
    fi
}
# next_visit <k>: the persona's next request, an ordinary page (which also ends
# a row of failed visits, so the site is never paused). Leaves COOKIE.
next_visit() {
    local k="$1-next"
    fetch "${BASE}/next?k=${k}" 2 "${MORE}"
    equal "${k}: the persona's next request is ok" "${STATUS} $(value .outcome)" "200 ok"
    COOKIE="$(sent "${k}" | head -n 1 | jq -r '.cookie')"
}
# cookies_after <head> <outcome of the visit>: of the visit K, by the next request.
cookies_after() {
    local names="a_${K}=1" one missing=''
    [ "$1" = cookies ] && names="a_${K}=1 b_${K}=2"
    next_visit "${K}"
    CAME=''
    for one in ${names}; do
        if grep -q -F "${one}" <<< "${COOKIE}"; then CAME="${CAME}${one%%_*}+"; else CAME="${CAME}${one%%_*}-"; missing="${missing} ${one}"; fi
    done
    if [ "$2" != ok ]; then
        skip "${K}: the cookies of a page that failed (the documents say nothing): missing:${missing:- none}"
    elif [ -z "${missing}" ]; then
        pass "${K}: the page's cookies came with the next request"
    else
        fail "${K}: the page's cookies came with the next request" "expected: ${names}"$'\n'"got: ${COOKIE:-no cookie}"
    fi
}

# fetch_visit <head> <empty|short>
fetch_visit() {
    local result before="${_failed}" outcome
    K="${ENGINE}-${SCHEME}-$1-$2-f"
    O='-' R='-' S='-' D=no T='' CAME='-'
    fetch "${BASE}/p?h=$1&b=$2&k=${K}" 2 "${MORE}"
    result="${BODY}"
    if [ "${STATUS}" != 200 ]; then
        O="HTTP${STATUS}"
        fail "${K}: the fetch is answered" "expected: HTTP 200"$'\n'"got: HTTP ${STATUS} ${result}"
        row fetch "$1" "$2"
        return
    fi
    verdict_of_result "${result}"
    document_of_result "${result}"
    note "${K}: $(got_words)"
    equal "${K}: fetched by ${ENGINE}" "$(value '[.attempts[]?.engine] | unique | join(",")' "${result}")" "${ENGINE}"
    wire "${K}"
    judge "${K}" "$1" "$2"
    [ "${_failed}" -gt "${before}" ] && note "${K}: result: $(jq -c . <<< "${result}" | head -c 1500)"
    outcome="${O}"
    if [ "$2" = empty ] && { [ "$1" = cookies ] || [ "$1" = mixed ]; }; then cookies_after "$1" "${outcome}"; fi
    row fetch "$1" "$2"
}

# run_flow <actions>: a level 3 flow of the session's persona. Leaves ITEMS and FINAL.
run_flow() {
    ITEMS='{"items":[]}' FINAL='{}'
    job "$(jq -nc --arg session "${SESSION}" --argjson actions "$1" \
        '{type: "flow", level: 3, session_id: $session, max_retries: 0, timeout_ms: 200000, behavior: {dwell_ms: 1000}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "${K}: the flow is taken" "expected: a job"$'\n'"got: HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" 260
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
    FINAL="$(jq -c '.items[-1].result // {}' <<< "${ITEMS}" 2> /dev/null)"
}
step() { jq -r ".items[$1].step.$2 | if . == null then \"\" else tostring end" <<< "${ITEMS}" 2> /dev/null; }
step_error() { jq -r ".items[$1] | .step.error // .error // \"\" | tostring" <<< "${ITEMS}" 2> /dev/null; }
# result_of <item>: the stored result of that item, or {}.
result_of() {
    local id
    id="$(jq -r ".items[$1].request_id // empty" <<< "${ITEMS}" 2> /dev/null)"
    [ -n "${id}" ] || { echo '{}'; return; }
    call GET "/v1/results/${id}"
    if [ "${STATUS}" = 200 ]; then echo "${BODY}"; else echo '{}'; fi
}
actions_to() { jq -nc --arg url "$1" '[{action: "goto", url: $url}, {action: "extract", include: ["dom"]}]'; }

# empty_flow <head>: a goto to the empty page, and an extract.
empty_flow() {
    local url result before="${_failed}" outcome
    K="${ENGINE}-${SCHEME}-$1-empty-g"
    O='-' R='-' S='-' D=no T='' CAME='-'
    url="${BASE}/p?h=$1&b=empty&k=${K}"
    run_flow "$(actions_to "${url}")" || { row flow "$1" empty; return; }
    verdict_of_result "${FINAL}"
    if [ "$(step 0 ok)" = true ]; then result="$(result_of 1)"; else result="$(result_of -1)"; fi
    document_of_result "${result}"
    note "${K}: goto ok=$(step 0 ok) '$(step_error 0 | head -c 200)'; $(got_words)"
    equal "${K}: run by ${ENGINE}" "$(value '[.attempts[]?.engine] | unique | join(",")' "${FINAL}")" "${ENGINE}"
    wire "${K}"
    judge "${K}" "$1" empty
    if [ "${O}" = ok ]; then
        equal "${K}: the goto and the extract are ok, on the page asked for" "$(step 0 ok) $(step 1 ok) $(value .final_url "${FINAL}")" "true true ${url}"
    else
        equal "${K}: a flow that failed there says so at its goto" "$(step 0 ok) $(step_error 0 | cut -c 1-17)" "false navigation_failed"
    fi
    [ "${_failed}" -gt "${before}" ] && note "${K}: items: ${ITEMS:0:2000}"
    outcome="${O}"
    if [ "$1" = cookies ] || [ "$1" = mixed ]; then cookies_after "$1" "${outcome}"; elif [ "${outcome}" != ok ]; then next_visit "${K}"; fi
    row flow "$1" empty
}

# shorts_flow: one flow through the six short pages, then into the head that breaks off.
shorts_flow() {
    local actions='[]' head i=0 url result
    for head in ${HEADS}; do
        url="${BASE}/p?h=${head}&b=short&k=${ENGINE}-${SCHEME}-${head}-short-g"
        actions="$(jq -c --argjson more "$(actions_to "${url}")" '. + $more' <<< "${actions}")"
    done
    K="${ENGINE}-${SCHEME}-cut-empty-g"
    actions="$(jq -c --argjson more "$(actions_to "${BASE}/p?h=cut&b=empty&k=${K}")" '. + $more' <<< "${actions}")"
    CAME='-'
    run_flow "${actions}" || return
    for head in ${HEADS}; do
        K="${ENGINE}-${SCHEME}-${head}-short-g"
        result="$(result_of $((i + 1)))"
        verdict_of_result "${result}"
        document_of_result "${result}"
        note "${K}: goto ok=$(step "${i}" ok) '$(step_error "${i}" | head -c 200)'; $(got_words)"
        wire "${K}"
        if [ "$(step "${i}" ok)" = true ] && grep -q -F "Marker-${K}" <<< "${T}"; then
            pass "${K}: the flow's goto is ok with the short body"
        else
            fail "${K}: the flow's goto is ok with the short body" "expected: step ok, a document with Marker-${K}"$'\n'"got: step ok=$(step "${i}" ok) $(step_error "${i}"); $(got_words)"
        fi
        row flow "${head}" short
        i=$((i + 2))
    done
    K="${ENGINE}-${SCHEME}-cut-empty-g"
    if [ "$(step $((i - 2)) ok)" != true ]; then
        not_met "${K}: the flow did not come to the head that breaks off"
        return
    fi
    verdict_of_result "${FINAL}"
    document_of_result "$(result_of -1)"
    note "${K}: goto ok=$(step "${i}" ok) '$(step_error "${i}" | head -c 200)'; $(got_words)"
    equal "${K}: run by ${ENGINE}" "$(value '[.attempts[]?.engine] | unique | join(",")' "${FINAL}")" "${ENGINE}"
    wire "${K}"
    equal "${K}: the goto to the head that breaks off failed as navigation_failed" "$(step "${i}" ok) $(step_error "${i}" | cut -c 1-17)" "false navigation_failed"
    judge "${K}" cut empty
    row flow cut empty
}

for ENGINE in firefox chromium; do
    echo "==> ${ENGINE}"
    SESSION="try096-${ENGINE}"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${ENGINE}\"]}}"
    expect 201 "${ENGINE}: a session is opened, so that every visit is the same persona's"
    [ "${HELD}" = true ] || continue
    equal "${ENGINE}: the session's persona is of that engine" "$(value .persona.engine)" "${ENGINE}"
    MORE="\"session_id\":\"${SESSION}\",\"max_retries\":0,\"timeout_ms\":60000,\"include\":[\"dom\",\"headers\"]"
    for SCHEME in http https; do
        BASE=http://try-a.test:8080
        [ "${SCHEME}" = https ] && BASE=https://try-a.test
        echo "--> ${ENGINE}, ${SCHEME}"
        for head in ${HEADS}; do
            fetch_visit "${head}" empty
            fetch_visit "${head}" short
        done
        fetch_visit cut empty
        for head in ${HEADS}; do empty_flow "${head}"; done
        shorts_flow
    done
done

echo
printf '%-9s %-6s %-6s %-8s %-6s %-16s %-19s %-7s %s\n' engine scheme via head body outcome reason status cookies
printf '%s\n' "${ROWS[@]}"
finish
