#!/usr/bin/env bash
# try: files saved behind clicks (form POST, `download` link, Blob) while a flow goes on; the same files by /v1/fetch: name, bytes, type
# limit: 15m
# needs: apt:libnss3-tools
#
# The site is https with a CA of the try's own, which the personas' profiles
# are told to trust: over plain http Chrome may hold a file for a person to
# allow (`download_held`, spec §10.2), and that is not what this asks about.
set -uo pipefail
source "${QA3}/lib.sh"

SHOP=https://try-a.test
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

printf 'services:\n  kage:\n    environment:\n      KAGE__HTTP__CA_FILE: /run/qa/ca.pem\n    volumes:\n      - %s/ca.pem:/run/qa/ca.pem:ro\n' "${tmp}" > "${tmp}/ca.yaml"

# --- the site -------------------------------------------------------------
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat << 'JS'
import https from 'node:https';
import crypto from 'node:crypto';

const rows = (mark) => Array.from({ length: 400 }, (_, i) => `${i},${mark},café ${i * 7}`).join('\n');
const report = Buffer.from(`id,mark,place\n${rows('REPORT-MARK')}\n`, 'utf8');
const exported = Buffer.from(`id,mark,place\n${rows('EXPORT-MARK')}\n`, 'utf8');
const data = Buffer.from(Uint8Array.from({ length: 300000 }, (_, i) => (i * 7 + (i >> 8)) & 255));
const sha = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');

const page = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Your orders</title><link rel="stylesheet" href="/shop.css"></head>
<body><main>
<h1>Your orders</h1>
<p>Three orders were sent in March. The list can be saved as a file, and a short summary can be made of it.</p>
<form id="export" method="post" action="/export">
  <input type="hidden" name="report" value="march">
  <label>Your reference <input id="ref" name="ref" autocomplete="off"></label>
  <button id="export-btn" type="submit">Export the orders</button>
</form>
<p><label>After the export <input id="after" autocomplete="off"></label></p>
<p><a id="dl" class="button" href="/files/report.csv" download>Download the report</a></p>
<p><label>Notes <input id="notes" autocomplete="off"></label></p>
<p><button id="make" type="button">Build a summary</button></p>
<p><label>Anything else <input id="last" autocomplete="off"></label></p>
<p><button id="done" type="button">Done</button></p>
<ol id="heard"></ol>
</main><script src="/shop.js"></script></body></html>`;

const css = `body{font:16px sans-serif;margin:2rem}main{max-width:40rem}input,button,.button{font-size:1rem;padding:.4rem .7rem}
.button{display:inline-block;border:1px solid #444;text-decoration:none}#heard{color:#555;font-size:.8rem}`;

const js = `(() => {
  const list = document.getElementById('heard');
  const heard = (text) => { const li = document.createElement('li'); li.textContent = text; list.append(li); };
  const v = (id) => document.getElementById(id).value;
  document.addEventListener('click', (e) => {
    const hit = e.target.closest('button[id],a[id]');
    if (hit) heard('click ' + hit.id + ' trusted=' + e.isTrusted + ' ref=' + v('ref') + ' after=' + v('after') + ' notes=' + v('notes') + ' last=' + v('last'));
  }, true);
  document.getElementById('export').addEventListener('submit', () => heard('submit'));
  addEventListener('beforeunload', () => heard('beforeunload'));
  addEventListener('pagehide', () => heard('pagehide'));
  document.getElementById('make').addEventListener('click', () => {
    const url = URL.createObjectURL(new Blob(['summary of march\\n' + v('ref') + '\\n'], { type: 'text/plain' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = 'summary.txt';
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    heard('summary made');
  });
})();`;

const send = (res, status, headers, body) => {
  res.writeHead(status, { 'cache-control': 'no-store', 'content-length': Buffer.byteLength(body), ...headers });
  res.end(body);
};
const file = (res, type, disposition, bytes) => send(res, 200, { 'content-type': type, 'content-disposition': disposition }, bytes);

const server = https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const chunks = [];
  req.on('data', (chunk) => chunks.push(chunk));
  req.on('end', () => {
    const body = Buffer.concat(chunks).toString('utf8');
    const cookie = /(^|; )sid=visit-1/.test(req.headers.cookie ?? '') ? 'yes' : 'no';
    console.log(`REQ ${req.method} ${req.url} cookie=${cookie} type=${req.headers['content-type'] ?? '-'} body=${body.slice(0, 200)}`);
    if (req.method === 'GET' && req.url === '/orders') {
      send(res, 200, { 'content-type': 'text/html; charset=utf-8', 'set-cookie': 'sid=visit-1; Path=/; Secure; HttpOnly' }, page);
    } else if (req.method === 'GET' && req.url === '/shop.css') {
      send(res, 200, { 'content-type': 'text/css' }, css);
    } else if (req.method === 'GET' && req.url === '/shop.js') {
      send(res, 200, { 'content-type': 'text/javascript; charset=utf-8' }, js);
    } else if (req.method === 'POST' && req.url === '/export') {
      file(res, 'text/csv; charset=utf-8', 'attachment; filename="export-march.csv"', exported);
    } else if (req.method === 'GET' && req.url === '/files/report.csv') {
      file(res, 'text/csv; charset=utf-8', 'attachment; filename="report-march.csv"', report);
    } else if (req.method === 'GET' && req.url === '/files/data') {
      file(res, 'application/octet-stream', `attachment; filename="resume.bin"; filename*=UTF-8''r%C3%A9sum%C3%A9.bin`, data);
    } else {
      send(res, 404, { 'content-type': 'text/plain' }, 'nothing here');
    }
  });
});
server.on('tlsClientError', (error) => console.log(`TLSERR ${error.code ?? error.message}`));
server.listen(443, '0.0.0.0', () => console.log(`listening report=${sha(report)} data=${sha(data)} export=${sha(exported)}`));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
up "--overlay=${tmp}/ca.yaml" || exit 3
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
SHA_REPORT="$(sha_of report)" SHA_DATA="$(sha_of data)" SHA_EXPORT="$(sha_of export)"
# seen <method> <path>: how often the site was asked so.
seen() { served try-a.test | grep --count "^REQ $1 $2 " || true; }
# artifact <id> <file>: the artifact's bytes into the file, its head beside it.
artifact() {
    curl --silent --max-time 60 --dump-header "$2.head" --output "$2" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1"
}
sha_file() { sha256sum "$1" 2> /dev/null | cut -d ' ' -f 1; }
type_of() { tr -d '\r' < "$1" | sed --quiet 's/^[Cc]ontent-[Tt]ype: *//p' | head -n 1; }

# --- the flow -------------------------------------------------------------
flow() {
    local engine="$1" before_page before_post before_link items page record failed_before="${_failed}"
    echo "==> a flow, ${engine}"
    before_page="$(seen GET /orders)" before_post="$(seen POST /export)" before_link="$(seen GET /files/report.csv)"
    job "$(jq --null-input --compact-output --arg engine "${engine}" --arg url "${SHOP}/orders" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 240000, persona: {engines: [$engine]}, include: ["dom", "headers"],
        actions: [
            {action: "goto", url: $url},
            {action: "type", selector: "#ref", text: "QR-4417"},
            {action: "click", selector: "#export-btn"},
            {action: "type", selector: "#after", text: "march done"},
            {action: "click", selector: "#dl"},
            {action: "type", selector: "#notes", text: "two files"},
            {action: "click", selector: "#make"},
            {action: "type", selector: "#last", text: "three"},
            {action: "click", selector: "#done"},
            {action: "extract", include: ["dom"]}
        ]}')"
    if [ -z "${JOB}" ]; then fail "${engine}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 300
    note "the job: $(head -c 800 <<< "${BODY}")"
    call GET "/v1/jobs/${JOB}/items?limit=100"
    items="${BODY}"
    printf '%s' "${items}" > "${OUT}/${engine}-items.json"
    if [ "$(value '.items[0].step.ok')" != true ]; then
        if served try-a.test | grep --quiet '^TLSERR' && [ "$(seen GET /orders)" = "${before_page}" ]; then
            not_met "${engine}: the persona did not take the try's certificate ($(served try-a.test | grep '^TLSERR' | tail -n 1))"
        else
            fail "${engine}: the flow's goto came to the page" "$(head -c 2500 <<< "${items}")"
        fi
        return
    fi
    pass "${engine}: the flow's goto came to the page"
    check "${engine}: all ten steps are ok" '[.items[] | select(.step != null and .step.action != "final") | .step.ok] | length == 10 and all(. == true)'
    check "${engine}: no step opened a tab" '[.items[] | select(.step != null) | .step.opened_tabs[]] == []'
    check "${engine}: the last item is the page: ok, 200, no reason, no file" \
        '.items[-1].result | .outcome == "ok" and .status == 200 and .reason == null and .download == null'
    check "${engine}: and it is at the page's address" ".items[-1].result.final_url == \"${SHOP}/orders\""
    check "${engine}: the asked engine did it" \
        "(.items[-1].result | (.attempts | length) >= 1 and ([.attempts[].engine] | all(. == \"${engine}\")))"
    check "${engine}: a flow returns no file" 'tostring | (contains("EXPORT-MARK") or contains("REPORT-MARK")) | not'

    # The list of items never carries a document: the page's own result does.
    call GET "/v1/results/$(value '.items[-1].request_id // ""')"
    page="$(value '.dom_html // ""')"
    record="$(grep --only-matching '<li>[^<]*</li>' <<< "${page}" | sed 's/<li>//; s/<\/li>//')"
    if [ -z "${record}" ]; then
        fail "${engine}: the page's record is there" "$(head -c 2000 <<< "${page}")"
    else
        pass "${engine}: the page's record is there"
        heard() { if grep --quiet --line-regexp --fixed-strings "$2" <<< "${record}"; then pass "${engine}: $1"; else fail "${engine}: $1" "wanted: $2"$'\n'"${record}"; fi; }
        heard "the export button was clicked by a hand, with the reference typed" "click export-btn trusted=true ref=QR-4417 after= notes= last="
        heard "the form was submitted" "submit"
        heard "typing went on after the export" "click dl trusted=true ref=QR-4417 after=march done notes= last="
        heard "typing went on after the download link" "click make trusted=true ref=QR-4417 after=march done notes=two files last="
        heard "the summary was made" "summary made"
        heard "typing and clicking went on after the made file" "click done trusted=true ref=QR-4417 after=march done notes=two files last=three"
        equal "${engine}: the page heard each of the four clicks once" \
            "$(grep --count '^click \(export-btn\|dl\|make\|done\) ' <<< "${record}")" 4
        equal "${engine}: the page was never left" "$(grep --count '^pagehide$' <<< "${record}")" 0
    fi
    equal "${engine}: the page was asked for once" "$(($(seen GET /orders) - before_page))" 1
    equal "${engine}: the export was posted once" "$(($(seen POST /export) - before_post))" 1
    equal "${engine}: the linked file was asked for once" "$(($(seen GET /files/report.csv) - before_link))" 1
    equal "${engine}: the post carried the form and the page's cookie" \
        "$(served try-a.test | grep '^REQ POST /export ' | tail -n 1)" \
        "REQ POST /export cookie=yes type=application/x-www-form-urlencoded body=report=march&ref=QR-4417"
    equal "${engine}: the linked file was asked with the page's cookie" \
        "$(served try-a.test | grep '^REQ GET /files/report.csv ' | tail -n 1 | grep --only-matching 'cookie=[a-z]*')" "cookie=yes"
    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "the items: $(head -c 4000 "${OUT}/${engine}-items.json")"
        note "the page's record:"; printf '%s\n' "${record}" | sed 's/^/     | /'
        note "the site's record:"; served try-a.test | sed 's/^/     | /' | tail -n 40
    fi
}

# --- the same files by POST /v1/fetch -------------------------------------
# of_file <label> <path> <level> <engine> <name> <sha> <type> <include json or ''>
of_file() {
    local label="$1" path="$2" level="$3" engine="$4" name="$5" wanted="$6" type="$7" include="$8"
    local before id failed_before="${_failed}" kept="${tmp}/${engine}-${level}"
    before="$(seen GET "${path}")"
    fetch "${SHOP}${path}" "${level}" "\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]}${include:+,\"include\":${include}}"
    expect 200 "${label}: the fetch answers"
    check "${label}: ok, reason download, status 200" '.outcome == "ok" and .reason == "download" and .status == 200'
    check "${label}: at the file's address" ".final_url == \"${SHOP}${path}\""
    check "${label}: download names it ${name}" ".download.file_name == \"${name}\""
    check "${label}: whole" '.truncated == false'
    check "${label}: no document" '.dom_html == null'
    check "${label}: the head says ${type}" "[.headers[] | select((.name | ascii_downcase) == \"content-type\") | .value] == [\"${type}\"]"
    check "${label}: the asked engine did it, in one attempt" "(.attempts | length) == 1 and .attempts[0].engine == \"${engine}\""
    equal "${label}: the site was asked once" "$(($(seen GET "${path}") - before))" 1
    id="$(value '.artifacts.raw_body // empty')"
    if [ -z "${id}" ]; then
        fail "${label}: there is a raw_body artifact" "${BODY:0:2500}"
    else
        artifact "${id}" "${kept}"
        equal "${label}: the artifact holds the file's bytes" "$(sha_file "${kept}")" "${wanted}"
        equal "${label}: and is served as the site's type" "$(type_of "${kept}.head")" "${type}"
    fi
    if [ "${_failed}" -gt "${failed_before}" ]; then note "the answer: ${BODY:0:3000}"; fi
}

for engine in chromium firefox; do
    flow "${engine}"
done

for engine in chromium firefox; do
    echo "==> fetch, ${engine}"
    of_file "${engine}: the text file" /files/report.csv 2 "${engine}" report-march.csv "${SHA_REPORT}" 'text/csv; charset=utf-8' ''
    check "${engine}: the text file: missing says there is no document" '.missing == [{"what":"dom_html","reason":"no_document"}]'
    equal "${engine}: the text file: raw_body is the file" "$(jq --join-output '.raw_body // ""' <<< "${BODY}" | sha256sum | cut -d ' ' -f 1)" "${SHA_REPORT}"
    of_file "${engine}: the binary file" /files/data 3 "${engine}" 'résumé.bin' "${SHA_DATA}" 'application/octet-stream' '["raw","headers"]'
    check "${engine}: the binary file: no text body, and nothing missing" '.raw_body == null and .missing == []'
done

echo "==> the export itself, posted by the http path"
before="$(seen POST /export)"
fetch "${SHOP}/export" 0 '"max_retries":0,"method":"POST","body":"report=march&ref=QR-4417","headers":{"Content-Type":"application/x-www-form-urlencoded"},"include":["raw","headers"]'
expect 200 "level 0 POST: the fetch answers"
check "level 0 POST: ok, 200, no download member" '.outcome == "ok" and .status == 200 and .download == null'
equal "level 0 POST: raw_body is the file" "$(jq --join-output '.raw_body // ""' <<< "${BODY}" | sha256sum | cut -d ' ' -f 1)" "${SHA_EXPORT}"
check "level 0 POST: the head names the file" \
    '[.headers[] | select((.name | ascii_downcase) == "content-disposition") | .value] == ["attachment; filename=\"export-march.csv\""]'
equal "level 0 POST: posted once" "$(($(seen POST /export) - before))" 1
id="$(value '.artifacts.raw_body // empty')"
if [ -z "${id}" ]; then
    fail "level 0 POST: there is a raw_body artifact" "${BODY:0:2500}"
else
    artifact "${id}" "${tmp}/posted"
    equal "level 0 POST: the artifact holds the file's bytes" "$(sha_file "${tmp}/posted")" "${SHA_EXPORT}"
fi

finish
