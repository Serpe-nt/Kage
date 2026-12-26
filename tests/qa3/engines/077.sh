#!/usr/bin/env bash
# try: files that break off or crawl (typed fetches and clicks in a flow): result, time, the persona's next request, the same file whole after
# limit: 30m
# needs: apt:libnss3-tools
#
# The site is https with a CA of the try's own, which the personas' profiles
# are told to trust: over plain http Chrome may hold a file for a person to
# allow (`download_held`, spec §10.2), and that is not what this asks about.
# Its server says when it was asked (REQ), when it hung up (HUP) and how each
# file's connection ended (END), with the clock the try reads too. A file is
# broken or whole by a switch on port 80, so that one address is both.
set -uo pipefail
source "${QA3}/lib.sh"

SHOP=https://try-a.test
tmp="$(mktemp --directory)" # keys stay here, never in OUT
export CALL_LIMIT=150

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
import http from 'node:http';
import https from 'node:https';
import crypto from 'node:crypto';

const table = (mark) => Buffer.from('id,mark,note\n' + Array.from({ length: 3000 }, (_, i) => `${i},${mark},row number ${i}`).join('\n') + '\n');
const list = table('LIST');
const again = table('AGAIN');
const tiny = Buffer.from('a tiny list, 1\n');
const sha = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');
const whole = new Set();
const log = (line) => console.log(line);

const page = (e) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Price lists</title><link rel="stylesheet" href="/shop.css"></head>
<body><main>
<h1>Price lists</h1>
<p>The lists of this season can be saved as files. Write what you need below and send it to us.</p>
<p><a id="slow" href="/files/${e}/slow.bin">Archive of last year</a></p>
<p><label>First note <input id="note" autocomplete="off"></label></p>
<p><a id="broken" href="/files/${e}/flow-broken.csv">List of this season</a></p>
<p><label>Second note <input id="more" autocomplete="off"></label></p>
<p><button id="send" type="button">Send the notes</button></p>
<div id="status"></div>
<ol id="heard"></ol>
</main><script src="/shop.js"></script></body></html>`;

const css = `body{font:16px sans-serif;margin:2rem}main{max-width:40rem}input,button{font-size:1rem;padding:.4rem .7rem}
a{display:inline-block;padding:.3rem 0}#heard{color:#555;font-size:.8rem}`;

const js = `(() => {
  const list = document.getElementById('heard');
  const heard = (text) => { const li = document.createElement('li'); li.textContent = text; list.append(li); };
  const v = (id) => document.getElementById(id).value || '-';
  document.addEventListener('click', (e) => {
    const hit = e.target.closest('a[id],button[id]');
    if (hit) heard('click ' + hit.id + ' trusted=' + e.isTrusted + ' note=' + v('note') + ' more=' + v('more'));
  }, true);
  addEventListener('pagehide', () => heard('pagehide'));
  document.getElementById('send').addEventListener('click', async () => {
    const body = new URLSearchParams({ note: v('note'), more: v('more') });
    const answer = await fetch('/send', { method: 'POST', body });
    heard('answer ' + answer.status);
    const done = document.createElement('p');
    done.id = 'sent';
    done.textContent = 'Your notes are sent.';
    document.getElementById('status').append(done);
  });
})();`;

const send = (res, type, body) => {
  res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(body), 'cache-control': 'no-store' });
  res.end(body);
};

// A file's head as a shop's server writes it: with a validator and ranges.
const head = (res, name, length) =>
  res.writeHead(200, {
    'content-type': 'application/octet-stream',
    'content-disposition': `attachment; filename="${name}"`,
    'content-length': length,
    etag: `"${name}-1"`,
    'last-modified': 'Mon, 02 Mar 2026 10:00:00 GMT',
    'accept-ranges': 'bytes',
    'cache-control': 'no-store',
  });

function file(req, res, name) {
  const path = req.url;
  let hung = false;
  let sent = 0;
  res.on('close', () => {
    log(`END ${path} how=${res.writableFinished ? 'whole' : hung ? 'hung-up' : 'let-go'} sent=${sent} at=${Date.now()}`);
  });
  const all = (bytes) => {
    head(res, name, bytes.length);
    sent = bytes.length;
    res.end(bytes);
  };
  // Half of it, and after a while the site hangs up.
  const breaks = (bytes, after) => {
    head(res, name, bytes.length);
    sent = bytes.length >> 1;
    res.write(bytes.subarray(0, sent));
    const timer = setTimeout(() => {
      hung = true;
      log(`HUP ${path} at=${Date.now()}`);
      res.socket.destroy();
    }, after);
    res.on('close', () => clearTimeout(timer));
  };
  // One byte a second.
  const drips = (bytes) => {
    head(res, name, bytes.length);
    const next = () => {
      res.write(bytes.subarray(sent, sent + 1));
      sent += 1;
      if (sent === bytes.length) {
        clearInterval(timer);
        res.end();
      }
    };
    const timer = setInterval(next, 1000);
    res.on('close', () => clearInterval(timer));
    next();
  };
  if (name === 'list.csv') whole.has(path) ? all(list) : breaks(list, 700);
  else if (name === 'again.csv') whole.has(path) ? all(again) : breaks(again, 700);
  else if (name === 'unwanted.csv') breaks(list, 8000);
  else if (name === 'flow-broken.csv') breaks(list, 700);
  else if (name === 'tiny.txt') drips(tiny);
  else if (name === 'slow.bin') drips(Buffer.from('s'.repeat(75)));
  else if (name === 'crawl.bin') drips(Buffer.from('c'.repeat(600)));
  else res.writeHead(404).end();
}

const shop = https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const agent = req.headers['user-agent'] ?? '';
  const ua = agent.includes('Firefox/') ? 'firefox' : agent.includes('Chrome/') ? 'chromium' : 'other';
  log(`REQ ${req.method} ${req.url} range=${req.headers.range ?? '-'} ua=${ua} at=${Date.now()}`);
  const url = new URL(req.url, 'https://try-a.test');
  const found = url.pathname.match(/^\/files\/[a-z]+\/([a-z.-]+)$/);
  if (found) file(req, res, found[1]);
  else if (url.pathname === '/page') send(res, 'text/html; charset=utf-8', page(url.searchParams.get('e') === 'firefox' ? 'firefox' : 'chromium'));
  else if (url.pathname === '/shop.css') send(res, 'text/css', css);
  else if (url.pathname === '/shop.js') send(res, 'text/javascript; charset=utf-8', js);
  else if (url.pathname === '/send' && req.method === 'POST') {
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      log(`BODY ${req.url} ${body.slice(0, 200)}`);
      send(res, 'text/plain', 'thank you');
    });
  } else res.writeHead(404, { 'content-type': 'text/plain' }).end('nothing here');
});
shop.on('tlsClientError', (error) => log(`TLSERR ${error.code ?? error.message}`));

// The try's own switch: from now on that address has the whole file.
const control = http.createServer((req, res) => {
  const path = new URL(req.url, 'http://try-a.test').searchParams.get('whole');
  if (path) whole.add(path);
  res.writeHead(200, { 'content-type': 'text/plain' }).end(path ? 'ok' : 'no');
});

control.listen(80, '0.0.0.0', () => shop.listen(443, '0.0.0.0', () => log(`listening list=${sha(list)} again=${sha(again)} tiny=${sha(tiny)}`)));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
up || exit 3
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

listening="$(served try-a.test | grep '^listening' | head -n 1)"
sha_of() { sed --quiet "s/.* $1=\([0-9a-f]*\).*/\1/p" <<< "${listening}"; }
SHA_LIST="$(sha_of list)" SHA_AGAIN="$(sha_of again)" SHA_TINY="$(sha_of tiny)"

# --- what the site says ---------------------------------------------------
asked_for() { served try-a.test | grep --count "^REQ GET $1 " || true; }
last_line() { served try-a.test | grep "^$1 $2 " | tail -n 1; }
# at_of <kind> <path>: the clock of the last such line, in ms; empty when there is none.
at_of() { last_line "$1" "$2" | sed --quiet 's/.* at=\([0-9]*\).*/\1/p'; }
# ended <path> <n>: the site has seen the end of at least n connections for it.
ended() { [ "$(served try-a.test | grep --count "^END $1 ")" -ge "$2" ]; }
hung_up() { served try-a.test | grep --quiet "^HUP $1 "; }

# --- one fetch of the session's persona -----------------------------------
# ask <path> <timeout_ms> <include>: leaves STATUS, BODY, TOOK and ANSWERED (ms).
ask() {
    fetch "${SHOP}$1" 2 "\"session_id\":\"${SESSION}\",\"max_retries\":0,\"timeout_ms\":$2,\"include\":$3"
    ANSWERED="$(date +%s%3N)"
    note "GET $1: HTTP ${STATUS} after ${TOOK} s, $(value '"\(.outcome) \(.reason) \(.status)"')"
}
# who <label>: the session's persona, its engine, one attempt.
who() {
    check "$1: the session's persona did it, ${ENGINE}, in one attempt" \
        ".persona.id == \"${PERSONA}\" and (.attempts | length) == 1 and .attempts[0].engine == \"${ENGINE}\""
}
# once <label> <path> <count before>: asked once, and for the whole file.
once() {
    equal "$1: the site was asked once" "$(($(asked_for "$2") - $3))" 1
    equal "$1: and for the whole file, with no Range" "$(last_line 'REQ GET' "$2" | grep --only-matching 'range=[^ ]*')" "range=-"
}
# nothing_of_it <label>: no part of a file is returned.
nothing_of_it() {
    check "$1: no part of the file is returned" \
        '.download == null and .raw_body == null and .artifacts.raw_body == null and (tostring | contains("row number") | not)'
}

# breaks_off <label> <path>: the site hangs up half way.
breaks_off() {
    local label="${ENGINE}: $1" path="$2" before hup
    before="$(asked_for "${path}")"
    ask "${path}" 60000 '["raw","headers"]'
    expect 200 "${label}: the fetch answers"
    check "${label}: provider_error, navigation_failed" '.outcome == "provider_error" and .reason == "navigation_failed"'
    nothing_of_it "${label}"
    who "${label}"
    once "${label}" "${path}" "${before}"
    hup="$(at_of HUP "${path}")"
    if [ -z "${hup}" ]; then
        fail "${label}: the site hung up on it" "$(served try-a.test | grep -F " ${path} ")"
    elif [ "$((ANSWERED - hup))" -lt 10000 ]; then
        pass "${label}: answered soon after the site hung up ($((ANSWERED - hup)) ms)"
    else
        fail "${label}: answered soon after the site hung up" "expected: under 10000 ms (the request has 60 s)"$'\n'"got: $((ANSWERED - hup)) ms"
    fi
}

# comes_whole <label> <path> <name> <sha>
comes_whole() {
    local label="${ENGINE}: $1" path="$2" name="$3" wanted="$4" before id got
    before="$(asked_for "${path}")"
    ask "${path}" 60000 '["raw","headers"]'
    expect 200 "${label}: the fetch answers"
    check "${label}: ok, reason download, status 200" '.outcome == "ok" and .reason == "download" and .status == 200'
    check "${label}: download names it ${name}, not cut" ".download.file_name == \"${name}\" and .truncated == false"
    who "${label}"
    once "${label}" "${path}" "${before}"
    id="$(value '.artifacts.raw_body // empty')"
    if [ -z "${id}" ]; then
        fail "${label}: there is a raw_body artifact" "${BODY:0:2500}"
        return
    fi
    got="$(curl --silent --max-time 60 --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}" | sha256sum | cut -d ' ' -f 1)"
    equal "${label}: the artifact holds the site's bytes" "${got}" "${wanted}"
}

# next_page <label>: the persona's next request is as ever.
next_page() {
    local label="${ENGINE}: $1"
    ask "/page?e=${ENGINE}" 30000 '["dom","headers"]'
    expect 200 "${label}: the next request of the persona answers"
    check "${label}: it is the page, ok" '.outcome == "ok" and .status == 200 and ((.dom_html // "") | contains("<h1>Price lists</h1>"))'
    who "${label}"
}

# --- a person on the page: a crawling and a broken file behind clicks -------
the_flow() {
    local items final record files="/files/${ENGINE}"
    echo "==> a flow, ${ENGINE}"
    job "$(jq --null-input --compact-output --arg s "${SESSION}" --arg url "${SHOP}/page?e=${ENGINE}" '{
        type: "flow", level: 3, session_id: $s, max_retries: 0, timeout_ms: 240000, include: ["dom", "headers"],
        actions: [
            {action: "goto", url: $url},
            {action: "click", selector: "#slow"},
            {action: "type", selector: "#note", text: "after the archive"},
            {action: "click", selector: "#broken"},
            {action: "wait_for", ms: 2000},
            {action: "type", selector: "#more", text: "after the list"},
            {action: "click", selector: "#send"},
            {action: "wait_for", selector: "#sent"},
            {action: "extract", include: ["dom"]}
        ]}')"
    if [ -z "${JOB}" ]; then fail "${ENGINE}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 300
    note "the job: $(head -c 600 <<< "${BODY}")"
    call GET "/v1/jobs/${JOB}/items?limit=100"
    items="${BODY}"
    if [ "$(value '.items | sort_by(.seq) | .[0].step.ok')" != true ]; then
        if served try-a.test | grep --quiet '^TLSERR' && [ "$(asked_for "${files}/slow.bin")" = 0 ]; then
            not_met "${ENGINE}: the persona did not take the try's certificate ($(served try-a.test | grep '^TLSERR' | tail -n 1))"
        else
            fail "${ENGINE}: the flow's goto came to the page" "${items:0:2500}"
        fi
        return
    fi
    pass "${ENGINE}: the flow's goto came to the page"
    check "${ENGINE}: all nine steps are ok" \
        '[.items[] | select(.step != null and .step.action != "final") | .step.ok] | length == 9 and all(. == true)'
    final="$(value '.items | sort_by(.seq) | last | .request_id // ""')"
    call GET "/v1/results/${final}"
    check "${ENGINE}: the last page is ok, at the page's address, and no file" \
        ".outcome == \"ok\" and .download == null and .final_url == \"${SHOP}/page?e=${ENGINE}\""
    check "${ENGINE}: a flow returns no file" 'tostring | contains("row number") | not'
    check "${ENGINE}: the session's persona did the flow, ${ENGINE}" \
        ".persona.id == \"${PERSONA}\" and ([.attempts[].engine] | unique) == [\"${ENGINE}\"]"
    record="$(value '.dom_html // ""' | grep --only-matching '<li>[^<]*</li>' | sed 's/<li>//; s/<\/li>//')"
    equal "${ENGINE}: the page heard the hand's three clicks, what was typed between them, and the answer, and was never left" \
        "${record}" \
        "click slow trusted=true note=- more=-
click broken trusted=true note=after the archive more=-
click send trusted=true note=after the archive more=after the list
answer 200"
    equal "${ENGINE}: the server got both notes" "$(served try-a.test | grep '^BODY /send ' | tail -n 1)" \
        "BODY /send note=after+the+archive&more=after+the+list"
    equal "${ENGINE}: the crawling file was asked for once" "$(asked_for "${files}/slow.bin")" 1
    equal "${ENGINE}: the broken file was asked for once" "$(asked_for "${files}/flow-broken.csv")" 1
    # It must be over before what follows: beside a file under way, Firefox
    # may say `timeout` of a broken one (spec §10.2).
    must until_true 100 "${ENGINE}: the flow's crawling file is over" ended "${files}/slow.bin" 1
    note "$(last_line END "${files}/slow.bin")"
}

# --- the two engines ------------------------------------------------------
for ENGINE in chromium firefox; do
    echo "==> ${ENGINE}"
    failed_before="${_failed}"
    files="/files/${ENGINE}"
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${ENGINE}\"]},\"domain\":\"try-a.test\"}"
    SESSION="$(value '.id // empty')" PERSONA="$(value '.persona.id // empty')"
    if [ -z "${SESSION}" ] || [ -z "${PERSONA}" ] || [ "$(value .persona.engine)" != "${ENGINE}" ]; then
        fail "${ENGINE}: a session with a persona of this engine" "HTTP ${STATUS} ${BODY}"
        continue
    fi

    the_flow

    echo "==> ${ENGINE}: a byte a second, past the request's time"
    label="${ENGINE}: a file too slow for its request"
    before="$(asked_for "${files}/crawl.bin")"
    ask "${files}/crawl.bin" 20000 '["raw","headers"]'
    expect 200 "${label}: the fetch answers"
    check "${label}: timeout" '.outcome == "timeout"'
    nothing_of_it "${label}"
    who "${label}"
    once "${label}" "${files}/crawl.bin" "${before}"
    equal "${label}: answered after its 20 s, and within 60 s" "$(awk -v t="${TOOK}" 'BEGIN { print (t >= 18 && t < 60) ? "yes" : "no, " t " s" }')" yes
    until_true 15 "${label}: the site sees the file's connection end" ended "${files}/crawl.bin" 1
    gone="$(at_of END "${files}/crawl.bin")"
    equal "${label}: the browser gave it up" "$(last_line END "${files}/crawl.bin" | grep --only-matching 'how=[a-z-]*')" "how=let-go"
    if [ -n "${gone}" ]; then
        equal "${label}: within 10 s of the answer" "$([ "$((gone - ANSWERED))" -lt 10000 ] && echo yes || echo "no, $((gone - ANSWERED)) ms after")" yes
    fi
    next_page "after the slow file"

    echo "==> ${ENGINE}: the site hangs up half way, twice, then has it whole"
    breaks_off "a broken file" "${files}/list.csv"
    breaks_off "the same broken file again" "${files}/list.csv"
    equal "${ENGINE}: the site's switch" "$(get "http://try-a.test/__mode?whole=${files}/list.csv")" ok
    comes_whole "the same file, whole" "${files}/list.csv" list.csv "${SHA_LIST}"

    echo "==> ${ENGINE}: a byte a second, whole in time"
    comes_whole "a crawling file that ends in time" "${files}/tiny.txt" tiny.txt "${SHA_TINY}"

    # The case of agent 013: a file nobody waits for breaks off.
    echo "==> ${ENGINE}: a file whose bytes nobody asked for, which then breaks off"
    label="${ENGINE}: a file only named"
    before="$(asked_for "${files}/unwanted.csv")"
    ask "${files}/unwanted.csv" 60000 '["headers"]'
    expect 200 "${label}: the fetch answers"
    check "${label}: ok, reason download, named" '.outcome == "ok" and .reason == "download" and .download.file_name == "unwanted.csv"'
    nothing="$(value '.raw_body == null and .artifacts.raw_body == null')"
    equal "${label}: no bytes of it" "${nothing}" true
    who "${label}"
    once "${label}" "${files}/unwanted.csv" "${before}"
    hup="$(at_of HUP "${files}/unwanted.csv")"
    equal "${label}: answered without waiting for the file" \
        "$([ -z "${hup}" ] || [ "${ANSWERED}" -lt "${hup}" ] && echo yes || echo "no, $((ANSWERED - hup)) ms after the site hung up, 8 s into the file")" yes
    until_true 30 "${label}: its connection ends" ended "${files}/unwanted.csv" 1
    if hung_up "${files}/unwanted.csv"; then
        note "it broke off under the browser"
    else
        not_met "${label}: the browser let the file go before the site hung up: $(last_line END "${files}/unwanted.csv")"
    fi
    next_page "after that file broke off"
    breaks_off "a broken file, after one nobody waited for broke off" "${files}/again.csv"
    equal "${ENGINE}: the site's switch again" "$(get "http://try-a.test/__mode?whole=${files}/again.csv")" ok
    comes_whole "that file, whole" "${files}/again.csv" again.csv "${SHA_AGAIN}"

    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "the site's record of ${ENGINE}:"
        served try-a.test | grep -E "/files/${ENGINE}/|/page\?e=${ENGINE}|^BODY|^TLSERR" | tail -n 60 | sed 's/^/     | /'
        note "the sidecar's warnings:"
        klog "browser-${ENGINE}" | grep -E '"level":(40|50|"warn"|"error")' | tail -n 15 | cut -c 1-400 | sed 's/^/     | /'
    fi
    call DELETE "/v1/sessions/${SESSION}"
done

finish
