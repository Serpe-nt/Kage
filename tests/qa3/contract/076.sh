#!/usr/bin/env bash
# try: a page that goes on by itself (meta refresh, location.replace, a move in the dwell), every capture asked: one page in all fields
# limit: 35m
# needs: apt:poppler-utils
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# --- the site

HTML='content-type: text/html; charset=utf-8'

# route <path> <status> <body file> [header: value ...]
route() {
    local path="$1" status="$2" file="$3" headers='{}' one
    shift 3
    for one in "$@"; do
        headers="$(jq -c --arg k "${one%%: *}" --arg v "${one#*: }" '. + {($k): $v}' <<< "${headers}")"
    done
    page "$(jq -nc --arg p "${path}" --argjson s "${status}" --rawfile b "${file}" --argjson h "${headers}" \
        '{path: $p, status: $s, headers: $h, body: $b}')" || exit 3
}

# first_page <prefix> <head> <script>: red, short, and it goes on.
first_page() {
    cat > "${OUT}$1-first.html" <<HTML
<!doctype html>
<html lang="de"><head><meta charset="utf-8"><title>First page</title>
<meta name="description" content="the one that is left">
<link rel="canonical" href="$1/first">
<style>html,body{margin:0;background:#ff0000;color:#fff}</style>
$2
</head><body><h1>First page</h1>
<p>DEPARTEDWORD. This page is only passed through, it sends the reader on to another one after a while.</p>
<p><a href="$1/first-link">a link of the first page</a></p>
<script>console.log('log-of-the-first'); fetch('$1/api1').then((r) => r.text());</script>
$3
</body></html>
HTML
}

# last_page <prefix>: blue, 1800 px high; where every case ends.
last_page() {
    {
        cat <<HTML
<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Second page</title>
<meta name="description" content="the one that stays">
<link rel="canonical" href="$1/second">
<style>html,body{margin:0;background:#0000ff;color:#fff} main{min-height:1800px}</style>
<script src="$1/gone2.js"></script>
</head><body><main><h1>Second page</h1>
HTML
        for n in $(seq 1 12); do
            echo "<p>ARRIVEDWORD paragraph ${n}: here the reader stays and reads on, line after line, to its end.</p>"
        done
        cat <<HTML
<p><a href="$1/second-link">a link of the second page</a></p>
</main>
<script>console.log('log-of-the-second'); fetch('$1/api2').then((r) => r.text());</script>
</body></html>
HTML
    } > "${OUT}$1-second.html"
}

# site <prefix>: the pages every case has.
site() {
    last_page "$1"
    route "$1/second" 203 "${OUT}$1-second.html" "${HTML}" 'x-page: second'
    printf '{"of":"first"}' > "${OUT}$1-api1.json"
    printf '{"of":"second"}' > "${OUT}$1-api2.json"
    route "$1/api1" 200 "${OUT}$1-api1.json" 'content-type: application/json'
    route "$1/api2" 200 "${OUT}$1-api2.json" 'content-type: application/json'
}

# --- reading what came

EVERY='"include":["dom","raw","headers","extract","xhr","screenshot","pdf","console"],"screenshot":{"full_page":true,"format":"png"},"pdf":{},"xhr":{"content_types":["application/json"],"max_bytes":100000},"extract":{"markdown":true,"links":true},"timeout_ms":60000,"max_retries":0'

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
}
get_artifact() {
    curl --silent --max-time 60 --output "$2" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1"
}
# picture <png file>: "<width> <height> <share blue> <share red>"
picture() {
    timeout 240 python3 -I - "$1" <<'PY'
import struct, sys, zlib
d = open(sys.argv[1], 'rb').read()
if d[:8] != b'\x89PNG\r\n\x1a\n':
    sys.exit('not a PNG')
at, idat = 8, []
while at < len(d):
    n = struct.unpack('>I', d[at:at + 4])[0]
    kind = d[at + 4:at + 8]
    if kind == b'IHDR':
        w, h, depth, colour, _, _, lace = struct.unpack('>IIBBBBB', d[at + 8:at + 21])
    elif kind == b'IDAT':
        idat.append(d[at + 8:at + 8 + n])
    at += 12 + n
if depth != 8 or colour not in (2, 6) or lace:
    sys.exit('a PNG of a kind this does not read: %d %d %d' % (depth, colour, lace))
bpp = 3 if colour == 2 else 4
raw = zlib.decompress(b''.join(idat))
stride = w * bpp
prev = bytearray(stride)
blue = red = seen = 0
for y in range(h):
    start = y * (stride + 1)
    f = raw[start]
    line = bytearray(raw[start + 1:start + 1 + stride])
    if f == 2 and line.count(0) == stride:
        line = prev
    elif f == 1:
        for i in range(bpp, stride):
            line[i] = (line[i] + line[i - bpp]) & 255
    elif f == 2:
        line = bytearray((a + b) & 255 for a, b in zip(line, prev))
    elif f == 3:
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            line[i] = (line[i] + ((a + prev[i]) >> 1)) & 255
    elif f == 4:
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
    prev = line
    if y % 4 == 0:
        for x in range(0, w, 4):
            r, g, b = line[x * bpp:x * bpp + 3]
            seen += 1
            blue += b > 180 and r < 90 and g < 90
            red += r > 180 and g < 90 and b < 90
print(w, h, '%.3f' % (blue / seen), '%.3f' % (red / seen))
PY
}

# seen <prefix>: what the site was asked below it.
seen() { jq -c --arg p "$1/" '[.[] | select(.url | startswith($p))]' <<< "$(pages_seen)"; }
# gap <log> <path a> <path b>: milliseconds from the first request of a to that of b; empty without one.
gap() {
    python3 -I -c '
import datetime, json, sys
log = json.loads(sys.argv[1])
def when(u):
    for e in log:
        if e["url"] == u:
            return datetime.datetime.fromisoformat(e["at"].replace("Z", "+00:00"))
a, b = when(sys.argv[2]), when(sys.argv[3])
if a and b:
    print(int((b - a).total_seconds() * 1000))
' "$1" "$2" "$3"
}

# parts <name> <host> <prefix>: every part of the answer in BODY is of the second page.
parts() {
    local name="$1" base="http://$2:8091$3" prefix="$3" answer="${OUT}/$1.json" id status shot text
    check "${name}: ok, one attempt" '.outcome == "ok" and (.attempts | length) == 1'
    equal "${name}: final_url is the page the tab went on to" "$(value .final_url)" "${base}/second"
    equal "${name}: status is that page's" "$(value .status)" 203
    check "${name}: headers are that page's" 'any(.headers[]; (.name | ascii_downcase) == "x-page" and .value == "second") and (any(.headers[]; (.name | ascii_downcase) == "location") | not)'
    check "${name}: dom_html is that page's and nothing of the one left" '.dom_html | (contains("ARRIVEDWORD") and contains("<title>Second page</title>") and (contains("DEPARTEDWORD") | not))'
    jq -j '.raw_body // empty' "${answer}" > "${OUT}/${name}.raw"
    equal "${name}: raw_body is byte for byte that page as the site sent it" \
        "$(sha256sum "${OUT}/${name}.raw" | cut -d' ' -f1)" "$(sha256sum "${OUT}${prefix}-second.html" | cut -d' ' -f1)"
    check "${name}: extract title, description, language, canonical are that page's" \
        ".extract.title == \"Second page\" and .extract.description == \"the one that stays\" and .extract.lang == \"en\" and .extract.canonical == \"${base}/second\""
    check "${name}: extract text, markdown, headings, links are that page's" \
        "(.extract.text | contains(\"ARRIVEDWORD\") and (contains(\"DEPARTEDWORD\") | not)) and (.extract.markdown | contains(\"ARRIVEDWORD\") and (contains(\"DEPARTEDWORD\") | not)) and ([.extract.headings[].text] == [\"Second page\"]) and ([.extract.links[].url] == [\"${base}/second-link\"])"
    check "${name}: nothing is missing" '.missing == [] and (.artifacts | keys) == ["dom_html", "pdf", "raw_body", "screenshot"]'
    check "${name}: xhr has the last page's answer" "any(.xhr.responses[]; .url == \"${base}/api2\" and .body == \"{\\\"of\\\":\\\"second\\\"}\")"
    note "${name}: redirects $(value '.redirects | tojson')"
    note "${name}: xhr $(value '[.xhr.responses[].url] | tojson')"
    note "${name}: console $(value '[.console[].text[0:120]] | tojson')"

    local answered="${BODY}"
    id="$(value '.artifacts.screenshot // empty' "${answered}")"
    if [ -n "${id}" ]; then
        status="$(get_artifact "${id}" "${OUT}/${name}.png")"
        equal "${name}: the screenshot can be fetched" "${status}" 200
        shot="$(picture "${OUT}/${name}.png" 2>&1)"
        note "${name}: picture (width height blue red): ${shot}"
        equal "${name}: the picture is of that page: blue, no red, its whole height" \
            "$(awk '{ print ($2 >= 1700 && $3 > 0.8 && $4 < 0.01) ? "second" : "not the second page" }' <<< "${shot}")" second
    fi
    id="$(value '.artifacts.pdf // empty' "${answered}")"
    if [ -n "${id}" ]; then
        status="$(get_artifact "${id}" "${OUT}/${name}.pdf")"
        equal "${name}: the PDF can be fetched" "${status}" 200
        text="$(pdftotext "${OUT}/${name}.pdf" - 2>&1)"
        equal "${name}: the PDF is of that page and not of the one left" \
            "$(grep -c ARRIVEDWORD <<< "${text}" | awk '{ print ($1 > 0) ? "has" : "lacks" }') $(grep -q DEPARTEDWORD <<< "${text}" && echo both || echo alone)" "has alone"
    fi

    BODY="${answered}"
    id="$(value .id)"
    call GET "/v1/results/${id}"
    expect 200 "${name}: the stored result can be read"
    printf '%s' "${BODY}" > "${OUT}/${name}.stored.json"
    equal "${name}: the stored result differs in no member" "$(jq -r --slurpfile now "${answer}" '. as $s | $now[0] as $n
        | ["outcome", "status", "final_url", "redirects", "headers", "dom_html", "raw_body", "extract", "xhr", "artifacts", "missing", "console"][]
        | select($s[.] != $n[.])' "${OUT}/${name}.stored.json" | tr '\n' ' ')" ''
    BODY="${answered}"
}

# ask <name> <url> <level> <engine> [dwell_ms]: the fetch, kept in OUT/<name>.json.
ask() {
    local behavior=''
    [ -z "${5:-}" ] || behavior=",\"behavior\":{\"dwell_ms\":$5}"
    CALL_LIMIT=240 fetch "$2" "$3" "\"persona\":{\"engines\":[\"$4\"]},${EVERY}${behavior}"
    settle
    printf '%s' "${BODY}" > "${OUT}/$1.json"
}
shown() { note "$1: $(value 'del(.dom_html, .raw_body, .extract) | tojson' | cut -c 1-2500)"; }

echo "==> the ordinary case: each engine reads the last page itself, with every capture"
for engine in chromium firefox; do
    prefix="/ctl-${engine}"
    site "${prefix}"
    ask "control-${engine}" "http://qa.kage.test:8091${prefix}/second" 3 "${engine}" 3000
    must expect 200 "control-${engine}: answered"
    before="${_failed}"
    parts "control-${engine}" qa.kage.test "${prefix}"
    if [ "${_failed}" -gt "${before}" ]; then
        shown "control-${engine}"
        note "the ordinary case does not hold on this bench: what follows cannot be judged by it"
        finish
    fi
done

# case_of <kind: m r d z> <engine> <host>
case_of() {
    local kind="$1" engine="$2" host="$3" name="$1-$2" prefix="/$1-$2" base level=3 dwell=10000 asked_path to log moved
    local before="${_failed}" allowed ms spent family
    base="http://${host}:8091${prefix}"
    asked_path="${prefix}/first"
    to="${prefix}/second"
    site "${prefix}"
    : > "${OUT}/empty"
    case "${kind}" in
    m)
        echo "==> ${engine}: a meta refresh after 1 s, to an address that redirects (302) to the page"
        first_page "${prefix}" "<meta http-equiv=\"refresh\" content=\"1;url=${prefix}/hop\">" ''
        route "${prefix}/hop" 302 "${OUT}/empty" "location: ${prefix}/second"
        to="${prefix}/hop"
        allowed="[[\"${base}/hop\"], [\"${base}/first\", \"${base}/hop\"]]"
        ;;
    r)
        echo "==> ${engine}: location.replace 1 s after the load"
        first_page "${prefix}" '' "<script>addEventListener('load', () => setTimeout(() => location.replace('${prefix}/second'), 1000));</script>"
        allowed="[[], [\"${base}/first\"]]"
        ;;
    d)
        echo "==> ${engine}: behind a 302, a page that goes on 6 s later, in the dwell"
        first_page "${prefix}" "<meta http-equiv=\"refresh\" content=\"6;url=${prefix}/second\">" ''
        route "${prefix}/start" 302 "${OUT}/empty" "location: ${prefix}/first"
        asked_path="${prefix}/start"
        dwell=30000
        allowed="[[\"${base}/start\"], [\"${base}/start\", \"${base}/first\"]]"
        ;;
    z)
        echo "==> ${engine}: level 2, a meta refresh at once"
        first_page "${prefix}" "<meta http-equiv=\"refresh\" content=\"0;url=${prefix}/second\">" ''
        level=2
        dwell=''
        allowed="[[], [\"${base}/first\"]]"
        ;;
    esac
    route "${prefix}/first" 200 "${OUT}${prefix}-first.html" "${HTML}" 'x-page: first'

    ask "${name}" "http://${host}:8091${asked_path}" "${level}" "${engine}" "${dwell}"
    expect 200 "${name}: the fetch was answered"
    [ "${HELD}" = true ] || return 0
    local answered="${BODY}"
    log="$(seen "${prefix}")"
    ms="$(gap "${log}" "${prefix}/first" "${to}")"
    spent="$(value '.behavior.dwell_ms // 0')"
    note "${name}: the site was asked for the next page ${ms:-never} ms after the first; dwell_ms ${spent}; final_url $(value .final_url); took ${TOOK} s"

    moved=no
    [ "$(value .final_url)" = "${base}/second" ] && moved=yes
    [ -n "${ms}" ] && [ $((ms + 500)) -le "${spent}" ] && moved=yes
    if [ "${moved}" = no ]; then
        if [ -z "${ms}" ] && [ "${spent}" -ge 12000 ]; then
            fail "${name}: the page went on while the persona was on it" "never asked for ${to}, though dwell_ms is ${spent}"
        else
            not_met "${name}: the move did not come before the capture (gap ${ms:-none} ms, dwell ${spent} ms)"
        fi
        check "${name}: then all is of the first page" '.final_url != null and (.final_url | endswith("/first")) and .extract.title == "First page" and (.dom_html | contains("ARRIVEDWORD") | not)'
        shown "${name}"
        return 0
    fi
    [ -z "${ms}" ] || pass "${name}: the move came during the visit (${ms} ms after the first page, dwell ${spent} ms)"

    parts "${name}" "${host}" "${prefix}"
    BODY="${answered}"
    check "${name}: redirects holds the HTTP hops, and at most the page that was left beside them" ".redirects as \$r | ${allowed} | any(. == \$r)"
    if [ "${kind}" = m ]; then
        # Spec §10.6: where the last page came through a redirect it has its own requests and log only.
        check "${name}: the last page came through a redirect: xhr has nothing of the page before" "any(.xhr.responses[]; .url == \"${base}/api1\") | not"
        check "${name}: and neither has console" 'any(.console[]?; .text | contains("log-of-the-first")) | not'
    fi

    log="$(seen "${prefix}")"
    local path paths=("${asked_path}" "${prefix}/first" "${to}" "${prefix}/second" "${prefix}/api2")
    [ "${kind}" = z ] || paths+=("${prefix}/api1")
    for path in $(printf '%s\n' "${paths[@]}" | sort -u); do
        equal "${name}: the site was asked once for ${path}" "$(asked "${path}" "${log}")" 1
    done
    family=Chrome/
    [ "${engine}" = chromium ] || family=Firefox/
    equal "${name}: one browser of ${engine} asked for all of it" \
        "$(jq -r --arg f "${family}" '[.[].headers["user-agent"]] | unique | "\(length) \(all(.[]; contains($f)))"' <<< "${log}")" "1 true"

    if [ "${_failed}" -gt "${before}" ]; then
        BODY="${answered}"
        shown "${name}"
        note "${name}: dom_html begins: $(value '.dom_html // "" | .[0:300]')"
        note "${name}: the site: $(jq -c '[.[] | [.at, .url]]' <<< "${log}")"
    fi
}

case_of m chromium page-a.test
case_of m firefox page-b.test
case_of r chromium page-c.test
case_of r firefox page-d.test
case_of d chromium page-e.test
case_of d firefox page-f.test
case_of z chromium page-a.test
case_of z firefox page-c.test

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "==> the last lines of ${service}"
        klog "${service}" | tail -n 30 | cut -c 1-400
    done
fi
finish
