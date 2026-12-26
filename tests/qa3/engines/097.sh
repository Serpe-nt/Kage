#!/usr/bin/env bash
# try: a slow file nobody asked the bytes of is named at once; after a named file broke off, a broken file asked for whole fails soon
# limit: 45m
# needs: apt:libnss3-tools
#
# Both engines. The site is https with a CA of the try's own, which the
# personas' profiles are told to trust: over plain http Chrome may hold a file
# for a person to allow (`download_held`, spec §10.2). Its server says when it
# was asked (REQ), when it hung up (HUP) and how each file's connection ended
# (END), by the clock the try reads too. Every visit of a file has an address
# of its own. Kage closes an idle browser after 120 s (longer than the longest
# file here), so that the same can be asked of a new one.
set -uo pipefail
source "${QA3}/lib.sh"

SHOP=https://try-a.test
tmp="$(mktemp --directory)" # keys stay here, never in OUT
export CALL_LIMIT=120

ROWS=()
# The table, however the try ends.
table() {
    local row engine what path outcome reason took answered req end how over
    echo
    printf '%-8s | %-52s | %-14s | %-18s | %7s | %s\n' engine case outcome reason seconds "when the site's file was over"
    for row in "${ROWS[@]}"; do
        IFS='|' read -r engine what path outcome reason took answered <<< "${row}"
        req="$(at_of 'REQ GET' "${path}")" end="$(at_of END "${path}")"
        how="$(last_line END "${path}" | sed --quiet 's/.* how=\([a-z-]*\).*/\1/p')"
        if [ -z "${req}" ]; then
            over="the site was not asked"
        elif [ -z "${end}" ]; then
            over="not over when the try ended"
        else
            over="$(awk -v e="$((end - req))" -v d="$((end - answered))" -v how="${how}" \
                'BEGIN { printf "%.1f s after it was asked (%s), %.1f s %s the answer", e / 1000, how, (d < 0 ? -d : d) / 1000, (d < 0 ? "before" : "after") }')"
        fi
        printf '%-8s | %-52s | %-14s | %-18s | %7s | %s\n' "${engine}" "${what}" "${outcome}" "${reason}" "${took}" "${over}"
    done
}

# --- a CA and a certificate for try-a.test --------------------------------
(
    cd "${tmp}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext &&
        chmod 644 ca.pem
) > /dev/null 2>&1 || { echo "BENCH the certificates were not made"; exit 3; }

# --- the site -------------------------------------------------------------
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat << 'JS'
import https from 'node:https';

const list = Buffer.from('id,mark,note\n' + Array.from({ length: 200 }, (_, i) => `${i},LIST,row number ${i}`).join('\n') + '\n');
const log = (line) => console.log(line);

const page = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Price lists</title><link rel="stylesheet" href="/shop.css"></head>
<body><main>
<h1>Price lists</h1>
<p>The lists of this season can be saved as files. Ask at the desk for the one you need.</p>
<ol id="heard"></ol>
</main><script src="/shop.js"></script></body></html>`;
const css = 'body{font:16px sans-serif;margin:2rem}main{max-width:40rem}#heard{color:#555;font-size:.8rem}';
const js = `const li = document.createElement('li'); li.textContent = 'page ran'; document.getElementById('heard').append(li);`;

const send = (res, type, body) => {
  res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(body), 'cache-control': 'no-store' });
  res.end(body);
};

function file(req, res, name) {
  const path = req.url;
  let hung = false;
  let sent = 0;
  res.on('close', () => {
    log(`END ${path} how=${res.writableFinished ? 'whole' : hung ? 'hung-up' : 'let-go'} sent=${sent} at=${Date.now()}`);
  });
  const head = (length) =>
    res.writeHead(200, {
      'content-type': 'application/octet-stream',
      'content-disposition': `attachment; filename="${name}"`,
      'content-length': length,
      'cache-control': 'no-store',
    });
  // Half of it, and after a while the site hangs up.
  const breaks = (after) => {
    head(list.length);
    sent = list.length >> 1;
    res.write(list.subarray(0, sent));
    const timer = setTimeout(() => {
      hung = true;
      log(`HUP ${path} at=${Date.now()}`);
      res.socket.destroy();
    }, after);
    res.on('close', () => clearTimeout(timer));
  };
  // One byte a second, the first at once: `bytes` of them take bytes - 1 seconds.
  const drips = (bytes) => {
    head(bytes);
    let timer;
    const next = () => {
      res.write('s');
      sent += 1;
      if (sent === bytes) {
        clearInterval(timer);
        res.end();
      }
    };
    next();
    timer = setInterval(next, 1000);
    res.on('close', () => clearInterval(timer));
  };
  if (name === 'slow.bin') drips(91);
  else if (name === 'short.bin') drips(6);
  else if (name === 'named.bin') breaks(2000);
  else if (name === 'broken.bin') breaks(700);
  else res.writeHead(404).end();
}

const shop = https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const agent = req.headers['user-agent'] ?? '';
  const ua = agent.includes('Firefox/') ? 'firefox' : agent.includes('Chrome/') ? 'chromium' : 'other';
  log(`REQ ${req.method} ${req.url} range=${req.headers.range ?? '-'} ua=${ua} at=${Date.now()}`);
  const url = new URL(req.url, 'https://try-a.test');
  const found = url.pathname.match(/^\/files\/[a-z]+\/[a-z0-9-]+\/([a-z]+\.bin)$/);
  if (found) file(req, res, found[1]);
  else if (url.pathname === '/page') send(res, 'text/html; charset=utf-8', page);
  else if (url.pathname === '/shop.css') send(res, 'text/css', css);
  else if (url.pathname === '/shop.js') send(res, 'text/javascript; charset=utf-8', js);
  else res.writeHead(404, { 'content-type': 'text/plain' }).end('nothing here');
});
shop.on('tlsClientError', (error) => log(`TLSERR ${error.code ?? error.message}`));
shop.listen(443, '0.0.0.0', () => log('listening'));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
up KAGE__SCHEDULER__CONTEXT_IDLE=120s KAGE__SESSIONS__IDLE_TTL=30m || exit 3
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

# --- what the site says ---------------------------------------------------
asked_for() { served try-a.test | grep --count "^REQ GET $1 " || true; }
last_line() { served try-a.test | grep "^$1 $2 " | tail -n 1; }
# at_of <kind> <path>: the clock of the last such line, in ms; empty when there is none.
at_of() { last_line "$1" "$2" | sed --quiet 's/.* at=\([0-9]*\).*/\1/p'; }
ended() { served try-a.test | grep --quiet "^END $1 "; }
hung_up() { served try-a.test | grep --quiet "^HUP $1 "; }
how_ended() { last_line END "$1" | grep --only-matching 'how=[a-z-]*'; }
trap table EXIT

# --- one fetch of the engine's session -------------------------------------
# ask <path> <include>: leaves STATUS, BODY, TOOK and ANSWERED (ms).
ask() {
    fetch "${SHOP}$1" 2 "\"session_id\":\"${SESSION[${ENGINE}]}\",\"max_retries\":0,\"timeout_ms\":30000,\"include\":$2"
    ANSWERED="$(date +%s%3N)"
    note "GET $1: HTTP ${STATUS} after ${TOOK} s, $(value '"\(.outcome) \(.reason) \(.status)"')"
}
# row <case> <path>: of the last fetch, for the table.
row() { ROWS+=("${ENGINE}|$1|$2|$(value '.outcome // .code // "-"')|$(value '.reason // "-"')|${TOOK}|${ANSWERED}"); }
# came_through <label>: not met where Kage kept the request from the site.
came_through() {
    if [ "$(value '.reason // .code // empty')" = server_errors ] || [ "${STATUS}" = 202 ] ||
        { [ "${STATUS}" = 200 ] && [ "$(value '(.attempts // []) | length')" = 0 ]; }; then
        not_met "$1: Kage did not ask the site: HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"
        return 1
    fi
}
who() {
    check "$1: the session's persona did it, ${ENGINE}, in one attempt" \
        ".persona.id == \"${PERSONA[${ENGINE}]}\" and (.attempts | length) == 1 and .attempts[0].engine == \"${ENGINE}\""
}
# once <label> <path>: asked once, by this engine's browser, for the whole file.
once() {
    equal "$1: the site was asked once" "$(asked_for "$2")" 1
    equal "$1: by ${ENGINE}, for the whole file" "$(last_line 'REQ GET' "$2" | grep --only-matching 'range=[^ ]* ua=[^ ]*')" "range=- ua=${ENGINE}"
}
# site_record <path>: the server's record of it, after a case that failed.
site_record() { served try-a.test | grep -F " $1 " | sed 's/^/     | site: /'; }

# next_page <label>: the persona's next request is as ever. It also ends any
# row of broken answers, which would pause the site.
NEXT=0
next_page() {
    local label="${ENGINE}: $1: the next page" failed="${_failed}"
    NEXT=$((NEXT + 1))
    ask "/page?e=${ENGINE}&n=${NEXT}" '["dom","headers"]'
    came_through "${label}" || return 0
    expect 200 "${label} answers"
    check "${label} is there, ok, and its script ran" \
        '.outcome == "ok" and .status == 200 and ((.dom_html // "") | (contains("<h1>Price lists</h1>") and contains("<li>page ran</li>")))'
    who "${label}"
    if [ "${_failed}" -gt "${failed}" ]; then site_record "/page?e=${ENGINE}&n=${NEXT}"; fi
}

# broken_whole <case> <path>: a file whose bytes are asked for breaks off.
broken_whole() {
    local what="$1" path="$2" label="${ENGINE}: $1" hup failed="${_failed}"
    ask "${path}" '["raw","headers"]'
    row "${what}" "${path}"
    came_through "${label}" || return 0
    expect 200 "${label}: the fetch answers"
    check "${label}: provider_error, navigation_failed" '.outcome == "provider_error" and .reason == "navigation_failed"'
    check "${label}: no part of the file is returned" \
        '.download == null and .raw_body == null and .artifacts.raw_body == null and (tostring | contains("row number") | not)'
    who "${label}"
    once "${label}" "${path}"
    hup="$(at_of HUP "${path}")"
    if [ -z "${hup}" ]; then
        fail "${label}: the site hung up on it" "expected: a HUP line; the request was given up first"
    elif [ "$((ANSWERED - hup))" -lt 10000 ]; then
        pass "${label}: answered soon after the site hung up ($((ANSWERED - hup)) ms)"
    else
        fail "${label}: answered soon after the site hung up" "expected: under 10000 ms (the request has 30 s)"$'\n'"got: $((ANSWERED - hup)) ms"
    fi
    if [ "${_failed}" -gt "${failed}" ]; then site_record "${path}"; fi
    next_page "after ${what}"
}

# names_it <case> <path> <name>: asked for its headers alone; the file is named.
# Leaves CAME=no where the site was not asked.
names_it() {
    local label="${ENGINE}: $1" path="$2" name="$3"
    CAME=no
    ask "${path}" '["headers"]'
    row "$1" "${path}"
    came_through "${label}" || return 0
    CAME=yes
    expect 200 "${label}: the fetch answers"
    check "${label}: ok, reason download, status 200, named ${name} (no timeout)" \
        ".outcome == \"ok\" and .reason == \"download\" and .status == 200 and .download.file_name == \"${name}\""
    check "${label}: none of its bytes, and nothing missing" \
        '.raw_body == null and .artifacts.raw_body == null and ((.missing // []) == []) and (tostring | contains("row number") | not)'
    check "${label}: the headers asked for came, with the file's name" \
        "(.headers // []) | any(((.name | ascii_downcase) == \"content-disposition\") and (.value | contains(\"${name}\")))"
    who "${label}"
    once "${label}" "${path}"
}

# named_breaks <case> <path>: a file that was only named breaks off.
named_breaks() {
    local label="${ENGINE}: $1" path="$2" req failed="${_failed}"
    names_it "$1" "${path}" named.bin
    [ "${CAME}" = yes ] || return 0
    req="$(at_of 'REQ GET' "${path}")"
    if [ -n "${req}" ]; then note "${label}: answered $((ANSWERED - req)) ms after the site was asked; it hangs up after 2000 ms"; fi
    until_true 30 "${label}: the site hangs up half way" hung_up "${path}"
    if [ "${HELD}" = true ]; then
        until_true 10 "${label}: its connection is over" ended "${path}"
        equal "${label}: it broke off under the browser" "$(how_ended "${path}")" "how=hung-up"
    fi
    if [ "${_failed}" -gt "${failed}" ]; then site_record "${path}"; fi
    next_page "after $1 broke off"
}

# goes_on <case> <path> <seconds to wait>: a file nobody waits for comes to its end.
goes_on() {
    local label="${ENGINE}: $1" path="$2"
    until_true "$3" "${label}: the file's connection is over" ended "${path}"
    if [ "${HELD}" = true ]; then
        equal "${label}: the file nobody waited for went on to its end" "$(how_ended "${path}")" "how=whole"
    fi
}

# --- a session, and so one persona, of each engine --------------------------
declare -A SESSION PERSONA
ENGINES=()
for ENGINE in chromium firefox; do
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${ENGINE}\"]},\"domain\":\"try-a.test\"}"
    SESSION[${ENGINE}]="$(value '.id // empty')" PERSONA[${ENGINE}]="$(value '.persona.id // empty')"
    if [ -z "${SESSION[${ENGINE}]}" ] || [ -z "${PERSONA[${ENGINE}]}" ] || [ "$(value .persona.engine)" != "${ENGINE}" ]; then
        fail "${ENGINE}: a session with a persona of this engine" "HTTP ${STATUS} ${BODY}"
    else
        ENGINES+=("${ENGINE}")
    fi
done

warnings() {
    note "the sidecar's warnings (${ENGINE}):"
    klog "browser-${ENGINE}" | grep -E '"level":(40|50|"warn"|"error")' | tail -n 12 | cut -c 1-400 | sed 's/^/     | /'
}

# --- first: controls, then a named file that breaks off before each -----------
for ENGINE in "${ENGINES[@]}"; do
    echo "==> ${ENGINE}: broken files asked for whole, no file named before"
    failed_before="${_failed}"
    files="/files/${ENGINE}"
    next_page "at the start"
    for i in 1 2 3; do
        broken_whole "control ${i}, nothing named before" "${files}/control-${i}/broken.bin"
    done
    for i in 1 2 3; do
        echo "==> ${ENGINE}: a named file breaks off, then a broken file asked for whole (${i})"
        named_breaks "named file ${i}" "${files}/pair-${i}/named.bin"
        broken_whole "broken file ${i}, after a named one broke off" "${files}/pair-${i}/broken.bin"
        if [ "${i}" = 1 ]; then
            broken_whole "once more, none named in between" "${files}/again/broken.bin"
        fi
    done
    if [ "${_failed}" -gt "${failed_before}" ]; then warnings; fi
done

# --- the idle browsers are closed -----------------------------------------
echo "==> Kage closes the idle browsers"
closed() {
    call GET /metrics '' "$(admin)"
    [ "${STATUS}" = 200 ] &&
        grep -Eq '^sidecar_contexts_open\{[^}]*engine="chromium"[^}]*\} 0$' <<< "${BODY}" &&
        grep -Eq '^sidecar_contexts_open\{[^}]*engine="firefox"[^}]*\} 0$' <<< "${BODY}"
}
until_true 300 "no browser context is open in either engine" closed
IDLE="${HELD}"
call GET /metrics '' "$(admin)"
grep -E '^sidecar_(contexts_open|context_closes_total|browser_recycles_total)' <<< "${BODY}" | grep -v ' 0$' | sed 's/^/     | /'

# --- then: the same in a new browser, and the slow files --------------------
for ENGINE in "${ENGINES[@]}"; do
    failed_before="${_failed}"
    files="/files/${ENGINE}"
    if [ "${IDLE}" = true ]; then
        echo "==> ${ENGINE}: after the idle close"
        next_page "after the idle close"
        broken_whole "after idle close: nothing named before" "${files}/after-control/broken.bin"
        named_breaks "after idle close: named file" "${files}/after-pair/named.bin"
        broken_whole "after idle close: broken, after a named one" "${files}/after-pair/broken.bin"
    else
        not_met "${ENGINE}: the same after the idle browser was closed (it was not closed)"
    fi

    echo "==> ${ENGINE}: a file of 90 s whose bytes nobody asked for, timeout_ms 30000"
    what="named file that takes 90 s"
    path="${files}/slow/slow.bin"
    names_it "${what}" "${path}" slow.bin
    if [ "${CAME}" = yes ]; then
        req="$(at_of 'REQ GET' "${path}")"
        if [ -z "${req}" ]; then
            fail "${ENGINE}: ${what}: the site was asked for it" "$(served try-a.test | tail -n 5)"
        else
            if [ "$((ANSWERED - req))" -lt 8000 ]; then
                pass "${ENGINE}: ${what}: named at once ($((ANSWERED - req)) ms after the site was asked)"
            else
                fail "${ENGINE}: ${what}: named at once" "expected: under 8000 ms after the site was asked (the answer waits for none of the file)"$'\n'"got: $((ANSWERED - req)) ms"
            fi
            next_page "while the 90 s file is still coming"
            goes_on "${what}" "${path}" 120
        fi
    fi

    echo "==> ${ENGINE}: a file of 5 s whose bytes nobody asked for"
    what="named file that takes 5 s"
    path="${files}/short/short.bin"
    names_it "${what}" "${path}" short.bin
    if [ "${CAME}" = yes ]; then
        answered="${ANSWERED}"
        goes_on "${what}" "${path}" 30
        req="$(at_of 'REQ GET' "${path}")" end="$(at_of END "${path}")"
        if [ -z "${req}" ] || [ -z "${end}" ]; then
            fail "${ENGINE}: ${what}: the site was asked and finished with it" "$(site_record "${path}")"
        elif [ "$((end - answered))" -gt 500 ]; then
            pass "${ENGINE}: ${what}: named before the file was over ($((answered - req)) ms after the site was asked)"
        else
            fail "${ENGINE}: ${what}: named before the file was over" "expected: the answer before the last byte, which came $((end - req)) ms after the site was asked"$'\n'"got: the answer $((answered - req)) ms after the site was asked"
        fi
        next_page "after the 5 s file"
    fi
    if [ "${_failed}" -gt "${failed_before}" ]; then warnings; fi
done

call GET /metrics '' "$(admin)"
note "browsers replaced: $(grep '^sidecar_browser_recycles_total' <<< "${BODY}" | paste -sd ' ' || true)"
for ENGINE in "${ENGINES[@]}"; do call DELETE "/v1/sessions/${SESSION[${ENGINE}]}"; done
if served try-a.test | grep --quiet '^TLSERR'; then
    note "the site saw TLS errors: $(served try-a.test | grep '^TLSERR' | tail -n 3 | paste -sd ' ')"
fi

finish
