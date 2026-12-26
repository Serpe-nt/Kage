#!/usr/bin/env bash
# try: each engine's sidecar is killed in the middle of a download and of a flow; the caller's answer, the persona's next pages, its cookies, what the directories hold
# limit: 20m
# needs: apt:libnss3-tools
#
# The site is https with a CA of the try's own, which the personas' profiles
# are told to trust: over plain http Chrome may hold a file for a person to
# allow (`download_held`, spec §10.2), and that is not what this asks about.
set -uo pipefail
source "${QA3}/lib.sh"

SHOP=https://try-a.test
export CALL_LIMIT=200
tmp="$(mktemp --directory)" # keys stay here, never in OUT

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
# https on 443: the shop. http on 80: the try's own look at the record.
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat << 'JS'
import http from 'node:http';
import https from 'node:https';
import crypto from 'node:crypto';

const archive = Buffer.from(Array.from({ length: 6000 }, (_, i) => `row ${String(i).padStart(5, '0')} ledger\n`).join('').slice(0, 60 * 2048));
const log = [];
const head = `<!doctype html><html lang="en"><head><meta charset="utf-8"><link rel="stylesheet" href="/style.css">`;
const tail = `<ol id="record"></ol><script src="/page.js"></script></body></html>`;
const form = (title, text, e) => `${head}<title>${title}</title></head><body><h1>${title}</h1><p>${text}</p>
<form method="post" action="/send?e=${e}"><label for="note">Your note</label>
<input id="note" name="note" type="text" autocomplete="off" size="80"> <button type="submit">Send</button></form>
${tail}`;
const script = `
const record = document.getElementById('record');
function heard(what) {
  const line = document.createElement('li');
  line.textContent = what;
  record.append(line);
  fetch('/heard' + location.search, { method: 'POST', body: what, keepalive: true }).catch(() => {});
}
const note = document.getElementById('note');
if (note) {
  note.addEventListener('input', () => heard('input ' + note.value.length));
  note.form.addEventListener('submit', () => heard('submit'));
}
heard('loaded ' + location.pathname);`;

const serveShop = (req, res) => {
  const url = new URL(req.url, 'https://try-a.test');
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    const file = url.pathname.match(/^\/files\/(chromium|firefox)\/archive\.bin$/);
    const e = file ? file[1] : (url.searchParams.get('e') ?? '');
    log.push({
      method: req.method,
      path: url.pathname,
      e,
      cookie: req.headers.cookie ?? '',
      range: req.headers.range ?? null,
      body: Buffer.concat(chunks).toString('utf8').slice(0, 600),
    });
    const send = (type, body, extra = {}) => {
      res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store', ...extra });
      res.end(body);
    };
    const html = 'text/html; charset=utf-8';
    const lasting = (name) => `${name}_${e}=1; Max-Age=86400; Path=/; Secure`;
    if (url.pathname === '/visit')
      return send(html, `${head}<title>The reading room</title></head><body><h1>The reading room</h1><p>The lamps are lit and the long table is free for anyone who wants to sit and read.</p>${tail}`,
        { 'set-cookie': [lasting('kept'), `passing_${e}=1; Path=/; Secure`] });
    if (url.pathname === '/page')
      return send(html, `${head}<title>A quiet page</title></head><body><h1>A quiet page</h1><p>The garden is calm today and the gate stands open for anyone who passes.</p>${tail}`);
    if (url.pathname === '/form')
      return send(html, form('Leave a note', 'Write a few words about the weather and send them.', e), { 'set-cookie': lasting('formed') });
    if (url.pathname === '/again') return send(html, form('Another note', 'One more short note, if you like.', e));
    if (url.pathname === '/send')
      return send(html, `${head}<title>Kept</title></head><body><p id="thanks">Thank you, your note was kept.</p></body></html>`);
    if (url.pathname === '/page.js') return send('text/javascript', script);
    if (url.pathname === '/style.css') return send('text/css', 'body { font-family: sans-serif; max-width: 48rem; margin: 2rem auto } input { padding: .4rem; max-width: 100% }');
    if (url.pathname === '/heard' || url.pathname === '/favicon.ico') return res.writeHead(204).end();
    if (file) {
      // 120 kB in 60 pieces, two a second: half a minute.
      res.writeHead(200, {
        'content-type': 'application/octet-stream',
        'content-disposition': 'attachment; filename="archive.bin"',
        'content-length': archive.length,
        'cache-control': 'no-store',
      });
      let piece = 0;
      const next = () => {
        res.write(archive.subarray(piece * 2048, (piece + 1) * 2048));
        piece += 1;
        if (piece === 10) log.push({ method: 'UNDERWAY', path: url.pathname, e });
        if (piece === 60) {
          clearInterval(timer);
          res.end();
        }
      };
      const timer = setInterval(next, 500);
      res.on('close', () => clearInterval(timer));
      return next();
    }
    res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
  });
};

const shop = https.createServer({ key: KEY, cert: CERT }, serveShop);
const look = http.createServer((req, res) => {
  res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(log));
});
look.listen(80, '0.0.0.0', () =>
  shop.listen(443, '0.0.0.0', () => console.log(`listening archive=${crypto.createHash('sha256').update(archive).digest('hex')}`)));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
# Kage closes an idle browser after 45 s (not 5 min), so that "nothing is left
# once all is closed" can be asked within the try.
up KAGE__SCHEDULER__CONTEXT_IDLE=45s || exit 3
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
SHA="$(served try-a.test | sed --quiet 's/^listening archive=\([0-9a-f]*\).*/\1/p' | head -n 1)"

# --- the site's record ----------------------------------------------------
record() { get "http://try-a.test/record"; }
# count <engine> <method> <path>
count() { record | jq --arg e "$1" --arg m "$2" --arg p "$3" '[.[] | select(.e == $e and .method == $m and .path == $p)] | length'; }
# cookies_at <engine> <path>: the Cookie header of the last request for it.
cookies_at() { record | jq -r --arg e "$1" --arg p "$2" '[.[] | select(.e == $e and .method == "GET" and .path == $p) | .cookie] | last // "(not asked)"'; }
underway() { [ "$(count "$1" UNDERWAY "/files/$1/archive.bin")" -ge 1 ]; }
heard_most() { record | jq --arg e "$1" '[.[] | select(.e == $e and .path == "/heard" and (.body | startswith("input "))) | .body[6:] | tonumber] | max // 0'; }
typed_at_least() { [ "$(heard_most "$1")" -ge "$2" ]; }
site_record() { record | jq -c --arg e "$1" '[.[] | select(.e == $e and (.body // "" | startswith("input ") | not) and .path != "/style.css") | {method, path, cookie, range}]'; }

# --- inside the sidecar's container, seen from outside ----------------------
procs() { docker top "$(_container "browser-$1")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
browsers() { procs "$1" | grep -E '/opt/(google/chrome|camoufox)/|chrome_crashpad|Xvfb|<defunct>'; }
brief() { cut -c 1-170; }
inside() { docker exec "$(_container "browser-$1")" sh -c "$2" 2> /dev/null; }
ours_in_tmp() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1; find /tmp/.X11-unix -mindepth 1' | grep -E '/kage-downloads-|/kage-print-|/playwright|/\.X[0-9]+-lock$|/\.X11-unix/X' | sort; }
locks() { inside "$1" 'find /var/lib/kage/personas \( -path "*/user-data/Singleton*" -o -path "*/user-data/lock" \)'; }
# The files the sidecars wrote for Kage and Kage has not taken (spec §10.2).
handed() { inside "$1" 'find /var/lib/kage/artifacts/sidecar -type f' | sort; }
# on_disk <engine>: the lasting cookie of the visit is in the profile's file.
on_disk() { inside "$1" "find /var/lib/kage/personas \\( -name Cookies -o -name 'cookies.sqlite*' \\) -exec grep -l -a kept_$1 {} +" | grep -q .; }
gone_within() {
    local end=$((SECONDS + $1))
    shift
    while [ -n "$("$@")" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
slim() { jq -c 'del(.raw_body, .dom_html)' <<< "$1" 2> /dev/null || head -c 600 <<< "$1"; }
came_back() { [ "$(restarts "browser-$1")" -ge "$2" ]; }

# kill_sidecar <engine>: from outside, as the system would; compose starts it again.
kill_sidecar() {
    local e="$1" before
    before="$(restarts "browser-${e}")"
    crash "browser-${e}" || { _bench "the ${e} sidecar could not be killed"; finish; }
    KILLED="${SECONDS}"
    must until_true 60 "${e}: compose started the killed sidecar again" came_back "${e}" $((before + 1))
}

# next_page <engine> <label>: the persona's next request, a plain page.
next_page() {
    local e="$1" label="$1: $2"
    note "${label}: asked $((SECONDS - KILLED)) s after the kill, with the sidecar healthy"
    fetch "${SHOP}/page?e=${e}" 3 "\"session_id\":\"${SESSION}\""
    note "${label}: HTTP ${STATUS} after ${TOOK} s, $(value '"\(.outcome) \(.reason), \(.attempts | length) attempts: \([.attempts[].reason])"')"
    expect 200 "${label}: the persona's next request is answered"
    check "${label}: ok, by the same persona and engine, at its first attempt" \
        ".outcome == \"ok\" and .persona.id == \"${PERSONA}\" and (.attempts | length) == 1 and .attempts[0].engine == \"${e}\"" "$(slim "${BODY}")"
    check "${label}: it holds the page, and the page's script ran" '.dom_html // "" | contains("A quiet page") and contains("loaded /page")'
    case "$(cookies_at "${e}" /page)" in
    *"kept_${e}=1"*) pass "${label}: the lasting cookie set before the kill was sent" ;;
    *) fail "${label}: the lasting cookie set before the kill was sent" "expected: kept_${e}=1"$'\n'"got: $(cookies_at "${e}" /page)" ;;
    esac
    note "${label}: cookies sent: $(cookies_at "${e}" /page) (passing_: a session cookie; formed_: set seconds before a kill)"
}

# --- the download -----------------------------------------------------------
the_download() {
    local e="$1" path="/files/$1/archive.bin" answer status body asked_times id got
    answer="$(mktemp --directory)"
    (
        fetch "${SHOP}${path}" 3 "\"session_id\":\"${SESSION}\",\"include\":[\"raw\",\"headers\"],\"timeout_ms\":90000"
        printf '%s' "${BODY}" > "${answer}/body"
        echo "${STATUS} ${TOOK}" > "${answer}/meta"
    ) &
    must until_true 90 "${e}: the file is on its way (a fifth of it was sent)" underway "${e}"
    note "${e}: download directories before the kill: $(inside "${e}" 'find /tmp -path "/tmp/kage-downloads-*"' | tr '\n' ' ')"
    if [ -e "${answer}/meta" ]; then not_met "${e}: the download was answered before the kill"; fi
    kill_sidecar "${e}"
    wait
    note "${e}: the download's answer came $((SECONDS - KILLED)) s after the kill or sooner"
    status="$(cut -d ' ' -f 1 "${answer}/meta")"
    body="$(cat "${answer}/body")"
    equal "${e}: the download's caller is answered 200" "${status}" 200
    note "${e}: $(jq -c '{outcome, reason, status, final_url, download, truncated, attempts: [.attempts[]? | {engine, outcome, reason}]}' <<< "${body}" 2> /dev/null)"
    check "${e}: the download is ok, or provider_error" '.outcome == "ok" or .outcome == "provider_error"' "$(slim "${body}")"
    check "${e}: every attempt was made by ${e}, by the session's persona" \
        "(.attempts | length) >= 1 and (.attempts | length) <= 3 and ([.attempts[].engine] | unique) == [\"${e}\"] and .persona.id == \"${PERSONA}\"" "$(slim "${body}")"
    asked_times="$(count "${e}" GET "${path}")"
    equal "${e}: the site was asked for the file at most three times" "$([ "${asked_times}" -ge 1 ] && [ "${asked_times}" -le 3 ] && echo yes || echo "${asked_times}")" yes
    equal "${e}: and never for a part of it (no Range)" "$(record | jq -c --arg p "${path}" '[.[] | select(.path == $p and .method == "GET" and .range != null) | .range]')" "[]"
    if [ "$(jq -r .outcome <<< "${body}" 2> /dev/null)" = ok ]; then
        check "${e}: it is the file, named and not cut" '.reason == "download" and .download.file_name == "archive.bin" and .truncated == false' "$(slim "${body}")"
        equal "${e}: the site was asked again after the kill" "$([ "${asked_times}" -ge 2 ] && echo yes || echo "${asked_times}")" yes
        id="$(jq -r '.artifacts.raw_body // empty' <<< "${body}")"
        if [ -z "${id}" ]; then
            fail "${e}: there is a raw_body artifact" "$(slim "${body}")"
        else
            got="$(curl --silent --max-time 60 --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}" | sha256sum | cut -d ' ' -f 1)"
            equal "${e}: the artifact holds the site's bytes, all of them" "${got}" "${SHA}"
        fi
    else
        check "${e}: a failed download returns no part of the file" \
            '.download == null and .raw_body == null and .artifacts.raw_body == null' "${body}"
        note "${e}: the download was not made up for: reason $(jq -r .reason <<< "${body}")"
    fi
    rm -rf "${answer}"
}

# --- the flow ---------------------------------------------------------------
# flow_of <path> <text>: the six steps of a note.
flow_of() {
    echo "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"timeout_ms\":240000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SHOP}$1\"},
      {\"action\":\"screenshot\"},
      {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"$2\",\"timeout_ms\":150000},
      {\"action\":\"press\",\"key\":\"Enter\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
}
TEXT='The river was quiet this morning and the boats went slowly past the old stone bridge while the light came up over the fields. A few birds went back to their nests along the bank and somebody on the far side was mending a fence. By noon the wind had turned and the clouds gathered over the hills, so we packed up and walked home again.'

the_flow() {
    local e="$1" items took heard shot
    job "$(flow_of "/form?e=${e}" "${TEXT}")"
    must expect 201 "${e}: the flow is accepted"
    must until_true 200 "${e}: the page heard 100 characters of the note" typed_at_least "${e}" 100
    note "${e}: files handed to Kage and not yet taken, at the kill: $(handed "${e}" | tr '\n' ' ')"
    kill_sidecar "${e}"
    job_end "${JOB}" 240
    took=$((SECONDS - KILLED))
    heard="$(heard_most "${e}")"
    note "${e}: the job ended ${took} s after the kill or sooner; the page had heard ${heard} of ${#TEXT} characters"
    if [ "${heard}" -ge "${#TEXT}" ]; then not_met "${e}: the sidecar was killed in the middle of the text"; fi
    equal "${e}: the job ended within 60 s of the kill" "$([ "${took}" -le 60 ] && echo yes || echo "${took} s")" yes
    check "${e}: the job did not succeed" '.state == "partial" or .state == "failed"'

    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    note "${e}: items: $(jq -c '[.items[] | [.state, .error, .step.ok]]' <<< "${items}")"
    check "${e}: there are seven items, six steps and the last page" '.items | length == 7' "${items}"
    check "${e}: the goto, which succeeded, is not told as failed by itself" '(.items | length == 7) and .items[0].step.ok != false' "${items}"
    check "${e}: no step from the typing on says ok" '(.items | length == 7) and ([.items[2, 3, 4, 5] | .step.ok == true] | any | not)' "${items}"
    check "${e}: the flow ended provider_error, flow_acted" '.items[6].result | .outcome == "provider_error" and .reason == "flow_acted"' "${items}"
    check "${e}: one attempt, of that engine" "(.items[6].result.attempts | length) == 1 and .items[6].result.attempts[0].engine == \"${e}\"" "${items}"
    note "${e}: the attempt's reason: $(jq -r '.items[6].result.attempts[0].reason' <<< "${items}")"
    # A step that says ok and names a result: that result is there.
    if [ "$(jq -r '.items[1].step.ok' <<< "${items}")" = true ]; then
        shot="$(jq -r '.items[1].request_id // empty' <<< "${items}")"
        call GET "/v1/results/${shot}"
        check "${e}: the screenshot step says ok, and its picture is there" '.artifacts.screenshot != null'
    fi
    equal "${e}: the flow's page was asked for once" "$(count "${e}" GET /form)" 1
    equal "${e}: the form was not sent" "$(count "${e}" POST /send)" 0
}

second_flow() {
    local e="$1" items dom
    job "$(flow_of "/again?e=${e}" 'back again')"
    must expect 201 "${e}: a second flow is accepted"
    job_end "${JOB}" 240
    check "${e}: the second flow succeeded" '.state == "succeeded"'
    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    check "${e}: all six steps of it are ok, by ${e}" \
        "([.items[0, 1, 2, 3, 4, 5] | .step.ok] | all(. == true)) and ([.items[6].result.attempts[].engine] | unique) == [\"${e}\"]" "${items}"
    call GET "/v1/results/$(jq -r '.items[5].request_id // empty' <<< "${items}")"
    dom="$(value '.dom_html // ""')"
    equal "${e}: the last step's document is that of the thanks page" "$(grep -c 'your note was kept' <<< "${dom}")" 1
    equal "${e}: the page heard one submit, this flow's" \
        "$(record | jq --arg e "${e}" '[.[] | select(.e == $e and .path == "/heard" and .body == "submit")] | length')" 1
    equal "${e}: its form was sent once, with what was typed; the killed flow's never" \
        "$(record | jq -c --arg e "${e}" '[.[] | select(.e == $e and .path == "/send") | .body]')" '["note=back+again"]'
    equal "${e}: the killed flow's page was not asked for again" "$(count "${e}" GET /form)" 1
}

# --- one engine -------------------------------------------------------------
one() {
    local e="$1" handed_before
    echo "==> ${e}"
    SESSION="try082-${e}"
    equal "${e}: the sidecars' part of the artifacts is there to be looked at" "$(inside "${e}" 'test -d /var/lib/kage/artifacts/sidecar && echo yes')" yes
    handed_before="$(handed "${e}")"

    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${e}\"]}}"
    must expect 201 "${e}: a session is opened, so that every page is the same persona's"
    PERSONA="$(value .persona.id)"
    equal "${e}: the session's persona is of that engine" "$(value .persona.engine)" "${e}"

    fetch "${SHOP}/visit?e=${e}" 3 "\"session_id\":\"${SESSION}\""
    must check "${e}: the first visit came, by ${e}" \
        ".outcome == \"ok\" and (.dom_html // \"\" | contains(\"The reading room\")) and .attempts[0].engine == \"${e}\"" "$(jq -c . <<< "${BODY}")"
    must until_true 90 "${e}: the lasting cookie is in the profile's file" on_disk "${e}"

    echo "--> ${e}: killed during a download"
    the_download "${e}"
    must until_true 90 "${e}: the sidecar is healthy again" healthy "browser-${e}"
    next_page "${e}" "after the download"

    echo "--> ${e}: killed during a flow"
    the_flow "${e}"
    must until_true 90 "${e}: the sidecar is healthy again" healthy "browser-${e}"
    next_page "${e}" "after the flow"
    second_flow "${e}"

    echo "--> ${e}: what is left"
    # Kage closes the idle browser: then nothing of any of them is left.
    if gone_within 150 browsers "${e}"; then pass "${e}: after the idle close no browser and no display runs"; else
        fail "${e}: after the idle close no browser and no display runs" "$(browsers "${e}" | brief)"
    fi
    gone_within 20 ours_in_tmp "${e}" || true
    equal "${e}: no download or print directory, no display file is left in /tmp" "$(ours_in_tmp "${e}" | tr '\n' ' ')" ""
    equal "${e}: no profile is locked" "$(locks "${e}" | sed 's~.*/~~' | tr '\n' ' ')" ""
    equal "${e}: no file that a sidecar wrote for Kage is left behind (screenshots of the flows)" \
        "$(comm -13 <(echo "${handed_before}") <(handed "${e}") | grep . | tr '\n' ' ')" ""
    note "${e}: the site's record: $(site_record "${e}" | head -c 2000)"
    note "${e}: Kage's warnings about it: $(klog kage | grep -E '"level":"(WARN|ERROR)"' | jq -r -R 'fromjson? | .fields.message' 2> /dev/null | sort | uniq -c | tr '\n' ';' | head -c 900)"
}

one chromium
one firefox
finish
