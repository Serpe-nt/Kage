#!/usr/bin/env bash
# try: a 40,000 px article with pictures that load as scrolled to and a sticky head: full-page screenshot and PDF, in a flow after a scroll and in a level 2 fetch; the files are read back
# limit: 25m
# needs: apt:poppler-utils
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation (spec 10.5, 10.6 "F333"; runbooks/api.md; openapi ScreenshotField, PdfField):
#   the scroll to depth 1 is ok and ends at the bottom, or runs out of its own time;
#   Chrome's full-page picture is the whole page, without a note; Firefox's is the first
#   part, at most 32767 a side and 48,000,000 pixels in all, with the note "cut" and both sizes;
#   each part of the article is in its place in the picture, its loaded picture too;
#   the PDF has the whole article, in order (no limit of a picture's applies to it);
#   Firefox says options_ignored exactly where its paper is not the A4 asked for by default;
#   Not said by the documents, expected as a caller would: a capture does not move the page.

command -v python3 > /dev/null || { echo "BENCH no python3"; exit 3; }
command -v pdftotext > /dev/null || { echo "BENCH no pdftotext"; exit 3; }
up || exit 3

work="$(mktemp --directory)"

# --- the site ---------------------------------------------------------------
# 40 parts of 1000 px under a head of 80 px: 40,080 px. Each part has a stripe
# of its own colour (0..200), a heading (220), a lazy picture of its own colour
# (300..700, 600 wide). The page keeps a record in #record.
cat > "${OUT}/site.mjs" << 'JS'
import http from 'node:http';
import zlib from 'node:zlib';

const band = (i) => [40 + 50 * (i % 5), 40 + 50 * (Math.floor(i / 5) % 5), 40 + 50 * (Math.floor(i / 25) % 5)];
const table = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc = (b) => {
  let c = 0xffffffff;
  for (const x of b) c = table[(c ^ x) & 255] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const body = Buffer.concat([Buffer.from(type), data]);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(data.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE(crc(body), body.length + 4);
  return out;
};
const picture = ([r, g, b]) => {
  const head = Buffer.alloc(13);
  head.writeUInt32BE(60, 0);
  head.writeUInt32BE(40, 4);
  head[8] = 8;
  head[9] = 2;
  const row = Buffer.concat([Buffer.from([0]), Buffer.from(Array.from({ length: 60 }, () => [r, g, b]).flat())]);
  const all = Buffer.concat(Array.from({ length: 40 }, () => row));
  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(all)), chunk('IEND', Buffer.alloc(0))]);
};

const two = (i) => String(i).padStart(2, '0');
const page = (run) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Long read</title><link rel="stylesheet" href="/style.css"></head>
<body><header>The Orchard Gazette</header><article>${Array.from({ length: 40 }, (_, i) => `
<section><div class="band" style="background:rgb(${band(i).join(',')})"></div><h2>Chapter MARK${two(i)}Q</h2>
<img loading="lazy" width="600" height="400" alt="" src="/pic/${i}?run=${run}"></section>`).join('')}
</article><pre id="record" hidden></pre><script src="/read.js"></script></body></html>`;

const style = `body{margin:0;background:#fff;color:#222;font:18px sans-serif}
header{position:sticky;top:0;z-index:2;height:80px;line-height:80px;padding-left:40px;background:rgb(250,0,250)}
section{height:1000px}
.band{height:200px}
h2{box-sizing:border-box;height:100px;margin:0;padding:20px 0 0 40px;font-size:24px;line-height:40px}
img{display:block;width:600px;height:400px}`;

const script = `(() => {
  const out = document.getElementById('record');
  const rec = { loaded: [], atFirstScroll: null, scrolls: 0, maxY: 0, resize: 0, beforeprint: 0, afterprint: 0 };
  let quiet;
  const write = () => {
    const root = document.documentElement;
    Object.assign(rec, { y: Math.round(scrollY), h: root.scrollHeight, w: root.clientWidth, vh: root.clientHeight, iw: innerWidth, dpr: devicePixelRatio });
    out.textContent = JSON.stringify(rec);
  };
  const settle = (how) => { document.body.dataset.ready = how; };
  const look = () => {
    if (rec.loaded.length === 40 && scrollY + document.documentElement.clientHeight >= document.documentElement.scrollHeight - 8) settle('all');
  };
  const wait = () => {
    clearTimeout(quiet);
    quiet = setTimeout(() => settle('quiet'), 12000);
  };
  document.querySelectorAll('img').forEach((img, i) => {
    const done = () => {
      if (img.naturalWidth > 0 && !rec.loaded.includes(i)) rec.loaded.push(i);
      write();
      look();
    };
    img.addEventListener('load', done);
    if (img.complete) done();
  });
  addEventListener('scroll', () => {
    if (rec.atFirstScroll === null) rec.atFirstScroll = rec.loaded.length;
    rec.scrolls += 1;
    rec.maxY = Math.max(rec.maxY, Math.round(scrollY));
    delete document.body.dataset.ready;
    write();
    look();
    wait();
  });
  addEventListener('resize', () => { rec.resize += 1; write(); });
  addEventListener('beforeprint', () => { rec.beforeprint += 1; write(); });
  addEventListener('afterprint', () => { rec.afterprint += 1; write(); });
  write();
  wait();
  setInterval(write, 500);
})();`;

http
  .createServer((req, res) => {
    console.log(`REQ ${req.url}`);
    const url = new URL(req.url, 'http://try-a.test');
    const send = (status, type, body, cache = 'no-store') => {
      res.writeHead(status, { 'content-type': type, 'cache-control': cache, 'content-length': Buffer.byteLength(body) });
      res.end(body);
    };
    const pic = url.pathname.match(/^\/pic\/(\d+)$/);
    if (pic) return send(200, 'image/png', picture(band(Number(pic[1])).map((c) => 255 - c)), 'max-age=3600');
    if (url.pathname === '/article') return send(200, 'text/html; charset=utf-8', page(url.searchParams.get('run') ?? ''));
    if (url.pathname === '/style.css') return send(200, 'text/css', style);
    if (url.pathname === '/read.js') return send(200, 'text/javascript; charset=utf-8', script);
    return send(404, 'text/plain', 'nothing here');
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# --- reading a picture ------------------------------------------------------
# Only the first columns of each row are undone: a PNG filter looks left and up.
cat > "${work}/png.py" << 'PY'
import json, struct, sys, zlib

def column(path, css_width, css_x=10):
    data = open(path, 'rb').read()
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        raise SystemExit('not a PNG')
    at, parts = 8, []
    while at < len(data):
        n = struct.unpack('>I', data[at:at + 4])[0]
        kind, body = data[at + 4:at + 8], data[at + 8:at + 8 + n]
        if kind == b'IHDR':
            w, h, depth, color = struct.unpack('>IIBB', body[:10])
            if depth != 8 or color not in (2, 6) or body[12] != 0:
                raise SystemExit('a PNG this cannot read')
        if kind == b'IDAT':
            parts.append(body)
        at += 12 + n
    bpp = 3 if color == 2 else 4
    scale = w / css_width
    x = min(w - 1, int(css_x * scale))
    need, stride = (x + 1) * bpp, 1 + w * bpp
    before, out = bytearray(need), []
    dec, buf = zlib.decompressobj(), bytearray()
    for piece in parts:
        while True:
            got = dec.decompress(piece, 1 << 20)
            piece = dec.unconsumed_tail
            buf += got
            start = 0
            while len(buf) - start >= stride:
                f = buf[start]
                line = bytearray(buf[start + 1:start + 1 + need])
                for i in range(need):
                    a = line[i - bpp] if i >= bpp else 0
                    b = before[i]
                    c = before[i - bpp] if i >= bpp else 0
                    if f == 1:
                        line[i] = (line[i] + a) & 255
                    elif f == 2:
                        line[i] = (line[i] + b) & 255
                    elif f == 3:
                        line[i] = (line[i] + (a + b) // 2) & 255
                    elif f == 4:
                        p = a + b - c
                        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                        line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
                before = line
                out.append(tuple(line[x * bpp:x * bpp + 3]))
                start += stride
            del buf[:start]
            if not piece and len(got) < (1 << 20):
                break
    if len(out) != h:
        raise SystemExit('a PNG with %d rows of %d' % (len(out), h))
    return w, h, scale, out

def near(a, b):
    return all(abs(x - y) <= 12 for x, y in zip(a, b))

HEAD = (250, 0, 250)

def band(i):
    return (40 + 50 * (i % 5), 40 + 50 * (i // 5 % 5), 40 + 50 * (i // 25 % 5))

mode = sys.argv[1]
if mode == 'judge':
    w, h, s, col = column(sys.argv[2], int(sys.argv[3]))
    res = {'width': w, 'height': h, 'scale': s}
    for name, offset, want in (('stripes', 100, band), ('pics', 500, lambda i: tuple(255 - c for c in band(i)))):
        seen, bad, under = 0, [], []
        for i in range(40):
            y = int((80 + 1000 * i + offset) * s)
            if y >= h:
                continue
            seen += 1
            if near(col[y], want(i)):
                continue
            if near(col[y], HEAD):
                under.append(i)
            else:
                bad.append({'i': i, 'row': y, 'want': want(i), 'got': col[y]})
        res[name + '_seen'], res[name + '_bad'], res[name + '_under_head'] = seen, bad, under
    runs = []
    for y, c in enumerate(col):
        if near(c, HEAD):
            if runs and runs[-1][1] == y - 1:
                runs[-1][1] = y
            else:
                runs.append([y, y])
    res['head_rows'] = runs[:8]
    print(json.dumps(res))
elif mode == 'view':
    # two pictures of the screen: the rows that differ, and the head at the top
    a = column(sys.argv[2], int(sys.argv[4]))
    b = column(sys.argv[3], int(sys.argv[4]))
    rows = [y for y in range(min(a[1], b[1])) if not near(a[3][y], b[3][y])]
    print(json.dumps({'first': [a[0], a[1]], 'second': [b[0], b[1]], 'differ': len(rows), 'from': rows[:3],
                      'head_first': near(a[3][int(40 * a[2])], HEAD), 'head_second': near(b[3][int(40 * b[2])], HEAD)}))
PY

# artifact <id> <file>
artifact() {
    curl --silent --fail --max-time 90 --output "$2" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1"
}
record_of() { jq -r '.dom_html // "" | capture("<pre id=\"record\"[^>]*>(?<r>[^<]*)</pre>").r' <<< "$1" 2> /dev/null; }
asked_pic() { served try-a.test | grep --count --fixed-strings --line-regexp "REQ /pic/$2?run=$1" || true; }

# judge_picture <tag> <engine> <result JSON> <page record> <least pictures loaded>
judge_picture() {
    local tag="$1" engine="$2" result="$3" record="$4" least="$5" id file="${OUT}/$1-full.png" seen w h kept
    id="$(jq -r '.artifacts.screenshot // empty' <<< "${result}")"
    if [ -z "${id}" ] || ! artifact "${id}" "${file}"; then
        fail "${tag}: the full-page screenshot is there to be read" "expected: artifacts.screenshot"$'\n'"got: $(jq -c '{artifacts, missing, capture_notes, error}' <<< "${result}")"
        return
    fi
    w="$(jq -r .w <<< "${record}")" h="$(jq -r .h <<< "${record}")"
    seen="$(python3 -I "${work}/png.py" judge "${file}" "${w}" 2>&1)"
    if ! jq -e .width <<< "${seen}" > /dev/null 2>&1; then fail "${tag}: the full-page screenshot is a PNG" "${seen}"; return; fi
    note "${tag}: picture $(jq -c '{width, height, head_rows, stripes_under_head, pics_under_head}' <<< "${seen}"), page ${w} by ${h}, dpr $(jq .dpr <<< "${record}"), file $(stat -c %s "${file}") bytes"
    check "${tag}: the picture is as wide as the page (in CSS or in screen pixels)" \
        "((.width - ${w}) | fabs) <= 2 or ((.width - ${w} * $(jq .dpr <<< "${record}")) | fabs) <= 2" "${seen}"
    if [ "${engine}" = chromium ]; then
        check "${tag}: Chrome's picture is the whole page (${h} px)" "((.height - ${h} * .scale) | fabs) <= 3" "${seen}"
        equal "${tag}: and no note on it" "$(jq -c '[.capture_notes[] | select(.capture == "screenshot")]' <<< "${result}")" '[]'
    else
        kept=$((48000000 / w))
        if [ "${kept}" -gt 32767 ]; then kept=32767; fi
        equal "${tag}: Firefox's picture is the first ${kept} rows" "$(jq .height <<< "${seen}")" "${kept}"
        check "${tag}: the note says cut, once, with the page's size and the picture's" \
            "[.capture_notes[] | select(.capture == \"screenshot\")] | length == 1 and .[0].kind == \"cut\" and (.[0].message | contains(\"${w} by ${h} \") and contains(\"${w} by ${kept}\"))" "${result}"
    fi
    check "${tag}: every part's stripe is in its place in the picture" \
        '.stripes_seen >= 20 and (.stripes_bad | length) == 0' "${seen}"
    check "${tag}: every picture the page had loaded is in its place in the screenshot" \
        "($(jq -c .loaded <<< "${record}")) as \$loaded | .pics_seen >= 20 and (\$loaded | length) >= ${least} and ([.pics_bad[] | select(.i as \$i | \$loaded | index(\$i))] | length) == 0" "${seen}"
}

# judge_pdf <tag> <engine> <result JSON> <pictures wanted in it, or 0>
judge_pdf() {
    local tag="$1" engine="$2" result="$3" wanted="$4" id file="${OUT}/$1.pdf" marks every paper ignored pictures
    id="$(jq -r '.artifacts.pdf // empty' <<< "${result}")"
    if [ -z "${id}" ] || ! artifact "${id}" "${file}"; then
        fail "${tag}: the PDF is there to be read" "expected: artifacts.pdf"$'\n'"got: $(jq -c '{artifacts, missing, capture_notes, error}' <<< "${result}")"
        return
    fi
    paper="$(pdfinfo "${file}" 2>&1)"
    pdftotext "${file}" "${work}/text" 2> /dev/null
    note "${tag}: PDF $(grep -E '^(Pages|Page size)' <<< "${paper}" | tr -s ' ' | tr '\n' ';') $(stat -c %s "${file}") bytes, the head in the text $(grep -c 'Orchard Gazette' "${work}/text") times"
    marks="$(grep -o 'MARK[0-9][0-9]Q' "${work}/text" | tr '\n' ' ')"
    every="$(for i in $(seq 0 39); do printf 'MARK%02dQ ' "${i}"; done)"
    equal "${tag}: the PDF has all 40 parts, each once, in order" "${marks}" "${every}"
    pictures="$(pdfimages -list "${file}" 2> /dev/null | awk 'NR > 2 && $3 == "image" { print ($11 ~ /inline/) ? "row" NR : $11 }' | sort -u | wc -l)"
    if [ "${wanted}" -gt 0 ]; then
        equal "${tag}: the PDF has the ${wanted} pictures the page had loaded" "$([ "${pictures}" -ge "${wanted}" ] && echo "${wanted}" || echo "${pictures}")" "${wanted}"
    else
        note "${tag}: pictures in the PDF: ${pictures}"
    fi
    ignored="$(jq '[.capture_notes[] | select(.capture == "pdf" and .kind == "options_ignored")] | length' <<< "${result}")"
    if [ "${engine}" = chromium ]; then
        check "${tag}: Chrome printed, without a note" '[.capture_notes[] | select(.capture == "pdf")] == []' "${result}"
        equal "${tag}: on A4" "$(awk '/^Page size/ { print ($3 > 590 && $3 < 600) ? "a4" : $3 " x " $5 }' <<< "${paper}")" a4
    else
        equal "${tag}: Firefox says options_ignored exactly where the paper is not A4" \
            "${ignored}" "$(awk '/^Page size/ { print ($3 > 590 && $3 < 600) ? 0 : 1 }' <<< "${paper}")"
        check "${tag}: and no other note on the PDF" '[.capture_notes[] | select(.capture == "pdf" and .kind != "options_ignored")] == []' "${result}"
    fi
}

# --- the flow: read to the end, then the captures ---------------------------
flow() {
    local engine="$1" tag="flow-$1" state items final before after full printed view n id i loaded twice ms
    echo "==> ${tag}"
    job "$(jq -cn --arg engine "${engine}" --arg url "http://try-a.test/article?run=${tag}" \
        '{type:"flow", level:3, timeout_ms:300000, persona:{engines:[$engine]}, behavior:{dwell_ms:2000},
          include:["dom","screenshot"], screenshot:{full_page:false, format:"png"},
          actions:[{action:"goto", url:$url},
                   {action:"scroll", depth:1, timeout_ms:230000},
                   {action:"wait_for", selector:"body[data-ready]", timeout_ms:30000},
                   {action:"extract"},
                   {action:"screenshot", options:{full_page:false, format:"png"}},
                   {action:"screenshot", options:{full_page:true, format:"png"}},
                   {action:"pdf"},
                   {action:"wait_for", ms:1500},
                   {action:"extract"}]}')"
    if [ -z "${JOB}" ]; then fail "${tag}: the flow was accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 360
    state="${BODY}"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="${BODY}"
    echo "${items}" > "${OUT}/${tag}-items.json"
    note "$(jq -c '[.items[] | {a: .step.action, ok: .step.ok, ms: .step.duration_ms, error: (.step.error // .error)}]' <<< "${items}")"
    check "${tag}: all 9 steps are ok" \
        '[.items[] | select(.step.action != "final")] | length == 9 and all(.step.ok == true)' "${items}"
    # part <seq>: the stored result of that item, empty where there is none
    part() {
        local request
        request="$(jq -r --argjson n "$1" '.items[] | select(.seq == $n) | .request_id // empty' <<< "${items}")"
        [ -n "${request}" ] || return 0
        call GET "/v1/results/${request}"
        if [ "${STATUS}" = 200 ]; then printf '%s' "${BODY}"; fi
    }
    before="$(part 3)" view="$(part 4)" full="$(part 5)" printed="$(part 6)" after="$(part 8)" final="$(part 9)"
    if [ -z "${final}" ]; then fail "${tag}: the flow has its last page" "${state:0:1500}"; else
        equal "${tag}: the browser asked for did it" "$(jq -c '[.attempts[].engine] | unique' <<< "${final}")" "[\"${engine}\"]"
    fi

    local rec
    rec="$(record_of "${before}")"
    if ! jq -e '.h and .loaded' <<< "${rec}" > /dev/null 2>&1; then
        fail "${tag}: the page came with its record before the captures" "$(jq -c '.items[:4]' <<< "${items}")"
        return
    fi
    note "${tag}: the page before the captures: $(jq -c '.loaded |= length' <<< "${rec}")"
    equal "${tag}: the page is as long as it was built" "$(jq .h <<< "${rec}")" 40080

    # the scroll, and the pictures that load on the way
    ms="$(jq '.items[] | select(.seq == 1) | .step.duration_ms // 0' <<< "${items}")"
    loaded="$(jq '.loaded | length' <<< "${rec}")"
    if jq -e '.maxY + .vh >= .h - 8' <<< "${rec}" > /dev/null; then
        pass "${tag}: the scroll to depth 1 came to the bottom"
        equal "${tag}: all 40 pictures loaded on the way" "${loaded}" 40
    elif [ "${ms:-0}" -ge 224000 ]; then
        not_met "${tag}: the hand came to $(jq '.maxY + .vh' <<< "${rec}") of 40080 px in ${ms} ms (documented: as far as the time allows)"
    else
        fail "${tag}: the scroll to depth 1 came to the bottom" "expected: the bottom, or a step that used its 230 s"$'\n'"got: ok after ${ms} ms at $(jq '.maxY + .vh' <<< "${rec}") of 40080 px; record $(jq -c '.loaded |= length' <<< "${rec}")"
    fi
    twice='' n=0
    local came=0 times
    for i in $(seq 0 39); do
        times="$(asked_pic "${tag}" "${i}")"
        if [ "${times}" -ge 1 ]; then came=$((came + 1)); fi
        if [ "${times}" -gt 1 ]; then twice="${twice} ${i}:${times}"; fi
    done
    check "${tag}: the site's record has the pictures the page loaded" "${came} >= ${loaded} and ${came} > 0" '{}'
    note "${tag}: ${came} pictures asked of the site, ${loaded} loaded, $(jq .atFirstScroll <<< "${rec}") loaded at the first scroll"
    equal "${tag}: no picture was asked of the site twice, the captures included" "${twice}" ''

    if [ -n "${full}" ]; then
        judge_picture "${tag}" "${engine}" "${full}" "${rec}" 1
        if [ "${engine}" = chromium ]; then
            check "${tag}: the full-page step names resize" '.side_effects | index("resize") != null' "${full}"
        else
            equal "${tag}: the full-page step names no side effect" "$(jq -c .side_effects <<< "${full}")" '[]'
        fi
    else
        fail "${tag}: the full-page step has a result" "$(jq -c '.items[] | select(.seq == 5)' <<< "${items}")"
    fi
    if [ -n "${printed}" ]; then
        judge_pdf "${tag}" "${engine}" "${printed}" "${loaded}"
        equal "${tag}: the pdf step names the print's events" "$(jq -c '.side_effects | sort' <<< "${printed}")" '["afterprint","beforeprint"]'
    else
        fail "${tag}: the pdf step has a result" "$(jq -c '.items[] | select(.seq == 6)' <<< "${items}")"
    fi

    # what the captures did to the page
    local later
    later="$(record_of "${after}")"
    if ! jq -e '.h' <<< "${later}" > /dev/null 2>&1; then
        fail "${tag}: the page came with its record after the captures" "$(jq -c '.items[] | select(.seq == 8)' <<< "${items}")"
        return
    fi
    note "${tag}: the page after the captures: $(jq -c '.loaded |= length' <<< "${later}")"
    equal "${tag}: the page heard one print" "$(jq -c '[.beforeprint, .afterprint]' <<< "${later}")" '[1,1]'
    if [ "${engine}" = firefox ]; then
        equal "${tag}: Firefox's page heard no resize from the captures" "$(jq .resize <<< "${later}")" "$(jq .resize <<< "${rec}")"
    fi
    equal "${tag}: the page stands where it stood before the captures (not said by the documents)" \
        "$(jq -c '[.y, .h, .w, .vh]' <<< "${later}")" "$(jq -c '[.y, .h, .w, .vh]' <<< "${rec}")"

    # the screen before the captures and after them
    local seen
    id="$(jq -r '.artifacts.screenshot // empty' <<< "${view}")"
    n="$(jq -r '.artifacts.screenshot // empty' <<< "${final}")"
    if [ -n "${id}" ] && [ -n "${n}" ] && artifact "${id}" "${OUT}/${tag}-view.png" && artifact "${n}" "${OUT}/${tag}-view-after.png"; then
        seen="$(python3 -I "${work}/png.py" view "${OUT}/${tag}-view.png" "${OUT}/${tag}-view-after.png" "$(jq .iw <<< "${rec}")" 2>&1)"
        check "${tag}: the screen shows the same before and after the captures, the head at its top" \
            '.first == .second and .differ <= (.first[1] / 100) and .head_first and .head_second' "${seen}"
    else
        fail "${tag}: both pictures of the screen are there" "step: $(jq -c '{artifacts, missing}' <<< "${view}")"$'\n'"final: $(jq -c '{artifacts, missing}' <<< "${final}")"
    fi
}

# --- a fetch at level 2: no scroll, both files of one visit -----------------
plain() {
    local engine="$1" tag="fetch-$1" result rec
    echo "==> ${tag}"
    fetch "http://try-a.test/article?run=${tag}" 2 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":90000,\"include\":[\"dom\",\"screenshot\",\"pdf\"],\"screenshot\":{\"full_page\":true,\"format\":\"png\"}"
    result="${BODY}"
    echo "${result}" > "${OUT}/${tag}.json"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ]; then
        fail "${tag}: the page came" "expected: HTTP 200, outcome ok"$'\n'"got: HTTP ${STATUS} $(head -c 1500 <<< "${result}")"
        return
    fi
    pass "${tag}: the page came"
    equal "${tag}: the browser asked for did it" "$(value '[.attempts[].engine] | unique | tojson')" "[\"${engine}\"]"
    note "${tag}: $(value '{missing, side_effects, capture_notes, truncated, artifacts: (.artifacts | keys)} | tojson')"
    check "${tag}: the picture and the PDF are named, nothing is missing" \
        '(.artifacts.screenshot != null) and (.artifacts.pdf != null) and .missing == []' "${result}"
    if [ "${engine}" = chromium ]; then
        check "${tag}: side effects of both captures" '.side_effects | index("resize") != null and index("beforeprint") != null and index("afterprint") != null' "${result}"
    else
        equal "${tag}: side effects of the print alone" "$(value '.side_effects | sort | tojson')" '["afterprint","beforeprint"]'
    fi
    rec="$(record_of "${result}")"
    if ! jq -e '.h and .loaded' <<< "${rec}" > /dev/null 2>&1; then
        fail "${tag}: the document has the page's record" "$(value .dom_html | head -c 800)"
        return
    fi
    note "${tag}: the page as its document was read: $(jq -c . <<< "${rec}")"
    judge_picture "${tag}" "${engine}" "${result}" "${rec}" 0
    # Pictures far down need not be there: no input was sent. Only noted.
    judge_pdf "${tag}" "${engine}" "${result}" 0
}

for engine in chromium firefox; do
    plain "${engine}"
    flow "${engine}"
done
finish
