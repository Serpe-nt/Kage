#!/usr/bin/env bash
# try: one fetch with every include at level 3 and level 2, each engine; then a file and a 204 with every include
# limit: 25m
# needs: apt:poppler-utils
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

FILE_TEXT='a file of text, saved by the browser'

# --- the site: a page that has all of it, served by four servers of the try's own

{
    cat <<'HTML'
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Everything at once</title>
<meta name="description" content="A page that has all of it">
<link rel="canonical" href="/page">
<script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","headline":"Everything at once"}</script>
<style>.gone{display:none} p{min-height:56px;margin:0;padding:8px 0}</style>
<script src="/gone.js"></script>
</head>
<body>
<main>
<h1>Everything at once</h1>
<p id="written">waiting</p>
<p id="size">waiting</p>
HTML
    for n in $(seq 1 45); do
        echo "<p>Paragraph ${n}: the quick reader goes on down the page, line after line, until the very end of it.</p>"
    done
    cat <<'HTML'
<p><a href="/next">The next page</a> <a class="gone" href="/hidden">Nobody sees this</a></p>
<p>ENDWORD closes the page.</p>
</main>
<script>
for (const name of ['beforeprint', 'afterprint', 'resize']) addEventListener(name, () => navigator.sendBeacon('/ev/' + name));
console.log('kage-console-' + 'log');
const json = (path) => fetch(path).then((r) => r.json());
const viaXhr = new Promise((done) => {
  const x = new XMLHttpRequest();
  x.open('GET', '/api/xhr');
  x.onload = () => done(JSON.parse(x.responseText));
  x.send();
});
Promise.all([json('/api/items'), viaXhr, json('/api/big'), fetch('/api/text').then((r) => r.text())]).then(([a, b, c, d]) => {
  document.getElementById('written').textContent = 'SCRIPT' + 'WRITTEN ' + a.word + ' ' + b.word + ' ' + c.big.length + ' ' + d;
  const size = document.getElementById('size');
  size.textContent = 'measured';
  size.dataset.w = innerWidth;
  size.dataset.h = document.documentElement.scrollHeight;
  const done = document.createElement('p');
  done.id = 'done';
  done.textContent = 'ready';
  document.querySelector('main').append(done);
});
</script>
</body>
</html>
HTML
} > "${OUT}/page.html"

{ printf '{"big":"'; head -c 300000 /dev/zero | tr '\0' x; printf '"}'; } > "${OUT}/big.json"

{
    echo "import http from 'node:http';"
    printf 'const PAGE = %s;\n' "$(jq --raw-input --slurp . "${OUT}/page.html")"
    printf 'const FILE = %s;\n' "$(jq --null-input --arg text "${FILE_TEXT}" '$text')"
    cat <<'JS'
const BIG = '{"big":"' + 'x'.repeat(300000) + '"}';
const json = { 'content-type': 'application/json' };
http.createServer((req, res) => {
  console.log(JSON.stringify({ m: req.method, url: req.url, ua: req.headers['user-agent'] ?? '' }));
  const path = req.url.split('?')[0];
  const send = (status, headers, body) => { res.writeHead(status, headers); res.end(body); };
  req.resume();
  if (path === '/page') return send(200, { 'content-type': 'text/html; charset=utf-8', 'x-try': 'everything' }, PAGE);
  if (path === '/api/items') return send(200, json, '{"word":"alpha"}');
  if (path === '/api/xhr') return send(200, json, '{"word":"bravo"}');
  if (path === '/api/big') return send(200, json, BIG);
  if (path === '/api/text') return send(200, { 'content-type': 'text/plain' }, 'charlie');
  if (path.startsWith('/ev/') || path === '/empty') return send(204, {}, undefined);
  if (path === '/file.bin') return send(200, { 'content-type': 'text/plain', 'content-disposition': 'attachment; filename="everything.bin"' }, FILE);
  send(404, { 'content-type': 'text/plain' }, 'no such thing');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
} > "${OUT}/site.mjs"

for name in try-a.test try-b.test try-c.test try-d.test; do
    serve "${name}" "${OUT}/site.mjs" || exit 3
done

# --- helpers of this try

seen() { served "$1" | grep '^{' | jq --slurp --compact-output .; }
# hits <host> <path>: how often that server was asked for exactly that.
hits() { jq --arg u "$2" '[.[] | select(.url == $u)] | length' <<< "$(seen "$1")"; }
# settle: a fetch that was carried on (202) is waited for.
settle() {
    [ "${STATUS}" = 202 ] || return 0
    local path
    path="$(value .result)"
    note "answered 202, asking ${path}"
    for _ in $(seq 1 100); do
        sleep 3
        call GET "${path}"
        [ "${STATUS}" = 202 ] || return 0
    done
    not_met "the carried fetch ended"
}
header_of() { tr -d '\r' < "$1" | sed -n "s/^$2: *//Ip" | head -n 1; }
get_artifact() {
    curl --silent --max-time 60 --dump-header "$2.headers" --output "$2" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1"
}
sha() { sha256sum "$1" | cut -d' ' -f1; }
# artifact <what> <id> <file>: fetches it, and checks it against itself and against what Kage recorded.
artifact() {
    local file="${OUT}/$3" row hash size type status length tag
    status="$(get_artifact "$2" "${file}")"
    equal "$1: GET of the artifact" "${status}" 200
    [ "${HELD}" = true ] || return 1
    row="$(sql "SELECT content_hash, size_bytes, content_type FROM artifacts WHERE id = '${2#art_}'")"
    IFS='|' read -r hash size type <<< "${row}"
    equal "$1: size and SHA-256 of the bytes are the recorded ones" "$(stat -c %s "${file}") $(sha "${file}")" "${size} ${hash}"
    equal "$1: Content-Type is the recorded one" "$(header_of "${file}.headers" content-type)" "${type}"
    equal "$1: nosniff" "$(header_of "${file}.headers" x-content-type-options)" nosniff
    equal "$1: a sandboxing CSP" "$(header_of "${file}.headers" content-security-policy | grep --count sandbox)" 1
    length="$(header_of "${file}.headers" content-length)"
    tag="$(header_of "${file}.headers" etag | tr -d '"')"
    note "$1 is ${size} bytes of ${type}; headers tell Content-Length '${length}', ETag '${tag}'"
    [ -z "${length}" ] || equal "$1: the Content-Length told is the size" "${length}" "${size}"
    [ -z "${tag}" ] || equal "$1: the ETag told is the SHA-256" "${tag}" "${hash}"
    status="$(get_artifact "$2" "${file}.again")"
    equal "$1: a second GET brings the same bytes" "${status} $(sha "${file}.again")" "200 $(sha "${file}")"
    rm -f "${file}.again"
}
# dims <file>: "<type by its first bytes> <width> <height>"
dims() {
    python3 -I - "$1" <<'PY'
import struct, sys
d = open(sys.argv[1], 'rb').read()
if d[:8] == b'\x89PNG\r\n\x1a\n':
    print('image/png', *struct.unpack('>II', d[16:24]))
elif d[:4] == b'RIFF' and d[8:12] == b'WEBP':
    kind, w, h = d[12:16], 0, 0
    if kind == b'VP8X':
        w, h = 1 + int.from_bytes(d[24:27], 'little'), 1 + int.from_bytes(d[27:30], 'little')
    elif kind == b'VP8L':
        bits = int.from_bytes(d[21:25], 'little')
        w, h = (bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1
    elif kind == b'VP8 ':
        w, h = int.from_bytes(d[26:28], 'little') & 0x3fff, int.from_bytes(d[28:30], 'little') & 0x3fff
    print('image/webp', w, h)
else:
    print('unknown', 0, 0)
PY
}
# Each of the four parts that can be missing is there or named, never both and never neither.
PARTS='. as $r | [("dom_html", "raw_body", "screenshot", "pdf") as $p
    | select((($r.artifacts[$p] != null) or (($p == "dom_html" or $p == "raw_body") and $r[$p] != null))
        == any($r.missing[]; .what == $p))] == []'
# same_stored <name>: the result by its id says what the answer said.
same_stored() {
    local answer="${OUT}/$1.json" id different
    id="$(jq -r .id "${answer}")"
    call GET "/v1/results/${id}"
    expect 200 "$1: the stored result can be read"
    printf '%s' "${BODY}" > "${OUT}/$1.stored.json"
    different="$(jq -r --slurpfile now "${answer}" '. as $stored | $now[0] as $now
        | ["outcome", "level", "status", "final_url", "headers", "dom_html", "raw_body", "extract", "xhr", "artifacts",
           "missing", "capture_notes", "side_effects", "console", "download", "truncated", "reason", "persona", "behavior"][]
        | select($stored[.] != $now[.])' "${OUT}/$1.stored.json" | tr '\n' ' ')"
    equal "$1: the stored result differs from the answer in no member" "${different}" ''
}

EVERY='"include":["dom","raw","headers","extract","xhr","screenshot","pdf","console"],"screenshot":{"full_page":true},"pdf":{},"xhr":{"content_types":["application/json"],"max_bytes":2000000},"extract":{"markdown":true,"links":true},"timeout_ms":60000,"max_retries":0'

echo "==> the ordinary case: each engine reads a plain page"
for engine in chromium firefox; do
    CALL_LIMIT=240 fetch "${SITE}/landing" 2 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":60000"
    settle
    must check "${engine} reads a page at all" ".outcome == \"ok\" and .persona.engine == \"${engine}\""
done

# --- one page, every part

# everything <host> <engine> <level>
everything() {
    local host="$1" engine="$2" level="$3" name="$2-l$3" behavior='' answer
    [ "${level}" != 3 ] || behavior=',"behavior":{"scroll_depth":0.3,"dwell_ms":3000}'
    echo "==> ${engine}, level ${level}: every part of one page"
    CALL_LIMIT=240 fetch "http://${host}/page" "${level}" \
        "\"persona\":{\"engines\":[\"${engine}\"]},${EVERY},\"wait\":{\"until\":\"network_idle\",\"selector\":\"#done\",\"extra_ms\":500}${behavior}"
    settle
    answer="${OUT}/${name}.json"
    printf '%s' "${BODY}" > "${answer}"
    expect 200 "${name}: the fetch was answered"
    [ "${HELD}" = true ] || return 0
    check "${name}: the page was had, at this level and by this engine, in one attempt" \
        ".outcome == \"ok\" and .status == 200 and .level == ${level} and .persona.engine == \"${engine}\" and (.attempts | length) == 1 and .final_url == \"http://${host}/page\""
    [ "${HELD}" = true ] || return 0
    note "${name}: claimed OS $(value .persona.claimed_os), country $(value .persona.country); took ${TOOK} s"
    note "${name}: missing $(value '.missing | tojson'); notes $(value '.capture_notes | tojson'); side effects $(value '.side_effects | tojson')"

    check "${name}: each part is there or named in missing, not both" "${PARTS}"
    check "${name}: an ordinary page lacks nothing" '.missing == [] and (.artifacts | keys) == ["dom_html", "pdf", "raw_body", "screenshot"]'

    check "${name}: the document is the one after the scripts ran" '.dom_html | contains("SCRIPTWRITTEN alpha bravo 300000 charlie")'
    jq -j '.raw_body // empty' "${answer}" > "${OUT}/${name}.raw"
    equal "${name}: raw_body is byte for byte what the site sent" "$(sha "${OUT}/${name}.raw")" "$(sha "${OUT}/page.html")"
    check "${name}: the headers are the site's" 'any(.headers[]; (.name | ascii_downcase) == "x-try" and .value == "everything")'

    check "${name}: extract says title, description, language, canonical" \
        ".extract.title == \"Everything at once\" and .extract.description == \"A page that has all of it\" and .extract.lang == \"en\" and (.extract.canonical // \"\" | endswith(\"/page\"))"
    check "${name}: extract has the text the scripts wrote and the end of the page" \
        '(.extract.text | contains("SCRIPTWRITTEN alpha bravo 300000 charlie") and contains("ENDWORD")) and (.extract.markdown | contains("SCRIPTWRITTEN"))'
    check "${name}: extract has the headline in headings" 'any(.extract.headings[]; .text == "Everything at once")'
    check "${name}: extract counts the page as a full one, not cut" '.extract.thin_content == false and .extract.word_count > 80 and .extract.truncated == null'
    check "${name}: extract has the link a reader sees and not the hidden one" \
        "any(.extract.links[]; .url == \"http://${host}/next\") and (any(.extract.links[]; .url == \"http://${host}/hidden\") | not)"
    check "${name}: extract has the JSON-LD" '(.extract.jsonld | length) == 1'

    check "${name}: xhr holds the three JSON answers, once each, and dropped none" \
        "([.xhr.responses[].url] | sort) == [\"http://${host}/api/big\", \"http://${host}/api/items\", \"http://${host}/api/xhr\"] and .xhr.dropped == 0 and all(.xhr.responses[]; .status == 200)"
    check "${name}: the small bodies are inline and are what the site sent" \
        '([.xhr.responses[] | select(.url | endswith("/api/items")) | .body] == ["{\"word\":\"alpha\"}"]) and ([.xhr.responses[] | select(.url | endswith("/api/xhr")) | .body] == ["{\"word\":\"bravo\"}"])'
    local big
    big="$(value '[.xhr.responses[] | select(.url | endswith("/api/big")) | .body_artifact // empty][0] // empty')"
    note "${name}: the big response: $(value '[.xhr.responses[] | select(.url | endswith("/api/big")) | del(.body)] | tojson')"
    if [ -z "${big}" ]; then
        fail "${name}: a body over 256 kB of text is an artifact (body_artifact)"
    elif artifact "${name} big xhr body" "${big}" "${name}.big.json"; then
        equal "${name}: the big body is byte for byte what the site sent" "$(sha "${OUT}/${name}.big.json")" "$(sha "${OUT}/big.json")"
        rm -f "${OUT}/${name}.big.json"
    fi

    if [ "${engine}" = chromium ]; then
        check "${name}: the console is the browser's log: the script that was not there, and no console.log" \
            'any(.console[]; ((.url // "") + " " + .text) | contains("gone.js")) and (any(.console[]; .text | contains("kage-console-log")) | not)'
    else
        check "${name}: the console holds the page's own console.log" 'any(.console[]; .text | contains("kage-console-log"))'
    fi

    local answered="${BODY}" picture kind width height vw vh
    # the document
    if artifact "${name} dom_html" "$(value .artifacts.dom_html "${answered}")" "${name}.dom.html"; then
        jq -j .dom_html "${answer}" > "${OUT}/${name}.inline.html"
        equal "${name}: the dom_html artifact is the inline document" "$(sha "${OUT}/${name}.dom.html")" "$(sha "${OUT}/${name}.inline.html")"
    fi
    if artifact "${name} raw_body" "$(value .artifacts.raw_body "${answered}")" "${name}.raw.artifact"; then
        equal "${name}: the raw_body artifact is what the site sent" "$(sha "${OUT}/${name}.raw.artifact")" "$(sha "${OUT}/page.html")"
    fi
    # the picture
    if artifact "${name} screenshot" "$(value .artifacts.screenshot "${answered}")" "${name}.shot"; then
        picture="$(dims "${OUT}/${name}.shot")"
        read -r kind width height <<< "${picture}"
        vw="$(jq -r .dom_html "${answer}" | grep -o 'data-w="[0-9]*"' | head -n 1 | tr -cd '0-9')"
        vh="$(jq -r .dom_html "${answer}" | grep -o 'data-h="[0-9]*"' | head -n 1 | tr -cd '0-9')"
        note "${name}: picture ${picture}; the page measured itself ${vw} wide, ${vh} high"
        equal "${name}: the picture's first bytes are of its Content-Type" "${kind}" "$(header_of "${OUT}/${name}.shot.headers" content-type)"
        if [ "${engine}" = chromium ]; then
            equal "${name}: WebP unless said otherwise" "${kind}" image/webp
        else
            equal "${name}: a firefox persona's WebP is a PNG" "${kind}" image/png
        fi
        equal "${name}: the picture holds the whole page (its height to width, against the page's own)" \
            "$(awk -v w="${width:-0}" -v h="${height:-0}" -v vw="${vw:-0}" -v vh="${vh:-0}" \
                'BEGIN { print (w > 0 && vw > 0 && vh > 0 && h / w >= 0.9 * vh / vw) ? "whole" : "not: " w "x" h " of " vw "x" vh }')" whole
    fi
    # the print
    if artifact "${name} pdf" "$(value .artifacts.pdf "${answered}")" "${name}.pdf"; then
        local text pages paper_w paper_h paper os
        equal "${name}: it is a PDF" "$(head -c 5 "${OUT}/${name}.pdf")" '%PDF-'
        text="$(pdftotext "${OUT}/${name}.pdf" - 2>&1)"
        equal "${name}: the PDF has the text the scripts wrote and the end of the page" \
            "$(grep -q SCRIPTWRITTEN <<< "${text}" && grep -q ENDWORD <<< "${text}" && echo both || echo "not both")" both
        pages="$(pdfinfo "${OUT}/${name}.pdf" | awk '/^Pages:/ { print $2 }')"
        read -r paper_w paper_h <<< "$(pdfinfo "${OUT}/${name}.pdf" | awk '/^Page size:/ { printf "%d %d\n", $3 + 0.5, $5 + 0.5 }')"
        note "${name}: PDF of ${pages} pages, ${paper_w} x ${paper_h} pt"
        equal "${name}: a long page is printed on more than one sheet" "$([ "${pages:-0}" -ge 2 ] && echo yes)" yes
        paper=other
        case "${paper_w}" in 594 | 595 | 596) paper=a4 ;; 611 | 612 | 613) paper=letter ;; esac
        os="$(value .persona.claimed_os "${answered}")"
        if [ "${engine}" = chromium ]; then
            equal "${name}: A4 unless said otherwise" "${paper}" a4
        elif [ "${os}" = windows ] || [ "${os}" = macos ]; then
            equal "${name}: a firefox persona claiming ${os} prints on US Letter" "${paper}" letter
        else
            equal "${name}: a firefox persona prints on A4 or US Letter" "$([ "${paper}" != other ] && echo yes)" yes
        fi
        BODY="${answered}"
        if [ "${engine}" = firefox ] && [ "${paper}" != a4 ]; then
            check "${name}: it says that the paper is not the one asked for (A4 by default)" \
                'any(.capture_notes[]; .capture == "pdf" and .kind == "options_ignored")'
        fi
    fi

    BODY="${answered}"
    if [ "${engine}" = chromium ]; then
        check "${name}: no capture note on a page Chrome takes whole, on its own paper" '.capture_notes == []'
        check "${name}: side effects are the full-page picture's and the print's" '(.side_effects | sort) == ["afterprint", "beforeprint", "resize"]'
    else
        check "${name}: the only notes are of options the print cannot follow" 'all(.capture_notes[]; .capture == "pdf" and .kind == "options_ignored")'
        check "${name}: side effects are the print's" '(.side_effects | sort) == ["afterprint", "beforeprint"]'
    fi

    same_stored "${name}"

    # the site's side
    for _ in $(seq 1 15); do
        [ "$(hits "${host}" /ev/beforeprint)" -ge 1 ] && [ "$(hits "${host}" /ev/afterprint)" -ge 1 ] && break
        sleep 1
    done
    equal "${name}: the page heard beforeprint and afterprint, as the side effects say" \
        "$([ "$(hits "${host}" /ev/beforeprint)" -ge 1 ] && echo heard) $([ "$(hits "${host}" /ev/afterprint)" -ge 1 ] && echo heard)" "heard heard"
    note "${name}: the page heard resize $(hits "${host}" /ev/resize) times"
    local path
    for path in /page /api/items /api/xhr /api/big /api/text /gone.js; do
        equal "${name}: the site was asked once for ${path}" "$(hits "${host}" "${path}")" 1
    done
    local family=Chrome/
    [ "${engine}" = chromium ] || family=Firefox/
    equal "${name}: every request for the page and its data came from a ${engine}" \
        "$(jq --arg f "${family}" '[.[] | select((.url | startswith("/api/")) or .url == "/page") | select(.ua | contains($f) | not)] | length' <<< "$(seen "${host}")")" 0
}

everything try-a.test chromium 3
everything try-b.test firefox 3
everything try-c.test chromium 2
everything try-d.test firefox 2

# --- where a part cannot be had: a file, and an answer with no content

# unpaged <host> <engine> <level>
unpaged() {
    local host="$1" engine="$2" level="$3" name
    name="file-${engine}-l${level}"
    echo "==> ${engine}, level ${level}: every include, and the answer is a file"
    CALL_LIMIT=240 fetch "http://${host}/file.bin?l=${level}" "${level}" "\"persona\":{\"engines\":[\"${engine}\"]},${EVERY}"
    settle
    printf '%s' "${BODY}" > "${OUT}/${name}.json"
    expect 200 "${name}: the fetch was answered"
    if [ "${HELD}" = true ]; then
        note "${name}: $(value '{outcome, reason, status, missing, capture_notes, side_effects, artifacts, xhr, console} | tojson')"
        check "${name}: the file is the result" '.outcome == "ok" and .status == 200 and .reason == "download" and .download.file_name == "everything.bin"'
        check "${name}: each part is there or named in missing, not both" "${PARTS}"
        check "${name}: the file is raw_body; no document, picture or print, each named no_document" \
            ".raw_body == \"${FILE_TEXT}\" and .dom_html == null and .extract == null and (.artifacts | keys) == [\"raw_body\"] and ([.missing[].what] | sort) == [\"dom_html\", \"pdf\", \"screenshot\"] and all(.missing[]; .reason == \"no_document\")"
        local id
        id="$(value '.artifacts.raw_body // empty')"
        if [ -n "${id}" ] && artifact "${name} raw_body" "${id}" "${name}.raw"; then
            equal "${name}: the artifact is the file" "$(cat "${OUT}/${name}.raw")" "${FILE_TEXT}"
        fi
        same_stored "${name}"
        equal "${name}: the site was asked for the file once" "$(hits "${host}" "/file.bin?l=${level}")" 1
    fi

    name="empty-${engine}-l${level}"
    echo "==> ${engine}, level ${level}: every include, and the answer is a 204"
    CALL_LIMIT=240 fetch "http://${host}/empty?l=${level}" "${level}" "\"persona\":{\"engines\":[\"${engine}\"]},${EVERY}"
    settle
    printf '%s' "${BODY}" > "${OUT}/${name}.json"
    expect 200 "${name}: the fetch was answered"
    if [ "${HELD}" = true ]; then
        note "${name}: $(value '{outcome, reason, status, final_url, raw_body, missing, capture_notes, artifacts, extract, xhr} | tojson')"
        check "${name}: ok with its status, at its address" ".outcome == \"ok\" and .status == 204 and .final_url == \"http://${host}/empty?l=${level}\""
        check "${name}: each part is there or named in missing, not both" "${PARTS}"
        check "${name}: no document, picture or print of another page, each named no_document" \
            '.dom_html == null and .extract == null and .artifacts.dom_html == null and .artifacts.screenshot == null and .artifacts.pdf == null and ([.missing[].what] | contains(["dom_html", "pdf", "screenshot"])) and all(.missing[]; .reason == "no_document")'
        same_stored "${name}"
        equal "${name}: the site was asked once" "$(hits "${host}" "/empty?l=${level}")" 1
    fi
}

unpaged try-a.test chromium 3
unpaged try-b.test firefox 3
unpaged try-c.test chromium 2
unpaged try-d.test firefox 2

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "==> the last lines of ${service}"
        klog "${service}" | tail -n 30 | cut -c 1-400
    done
fi
finish
