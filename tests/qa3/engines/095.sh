#!/usr/bin/env bash
# try: full-page screenshots of pages 16,000, 16,500 and 33,000 px tall as png, jpeg and webp, by a fetch and by a flow's step, in both engines; the rows of every picture are read back (F578)
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# Expectation (spec 10.2 "F266", 10.6 "F333"; runbooks/api.md "include"; openapi
# ScreenshotField, ScreenshotFormatField, CaptureNoteView, MissingView):
#   a full-page screenshot is the whole page; a firefox persona's webp is a PNG
#   and its Content-Type says so;
#   Chrome takes it whole; Firefox draws at most 32767 a side, of a taller page
#   the first part, with the note "cut";
#   a picture the browser cannot draw: "not_taken", and `missing` lists it.
# Right here: the whole page in its rows without a note; or the first part (at
# least 16,000 rows), its rows the page's, with one "cut" note.
# Not said by the documents: WebP holds 16,383 a side. Expected as a caller
# would: "cut", or "not_taken" and `missing`; never ok with an empty file.

command -v python3 > /dev/null || { echo "BENCH no python3"; exit 3; }

work="$(mktemp --directory)"
chmod 755 "${work}"
rows="${work}/rows"
: > "${rows}"

# --- the pages and the reading of a picture ---------------------------------
# A page of H px is H/250 bands, each a flat colour that no other band has
# (6 levels a channel, 40 apart, none near white), the last one cyan. The text
# begins 300 px from the left: the pixel columns 10 and 120 are plain.
cat > "${work}/read.py" << 'PY'
import json, struct, sys, zlib

LEVELS = (10, 50, 90, 130, 170, 210)
END = (0, 255, 255)
BAND = 250
COLUMNS = (10, 120)

def colour(i):
    return (LEVELS[i % 6], LEVELS[i // 6 % 6], LEVELS[i // 36 % 6])

def near(a, b):
    return all(abs(x - y) <= 16 for x, y in zip(a, b))

def page(height):
    n = height // BAND
    bands = ''.join(
        '<div class="band" style="background:rgb(%d,%d,%d)">Band %d of a tall page of plain colours.</div>\n'
        % ((END if i == n - 1 else colour(i)) + (i,)) for i in range(n))
    html = ('<!doctype html>\n<html lang="en"><head><meta charset="utf-8"><title>Plain colours %d</title>'
            '<link rel="stylesheet" href="/rows.css"></head>\n<body><main>%s</main><pre id="record" hidden></pre>'
            '<script src="/rows.js"></script></body></html>\n') % (height, bands)
    return {'path': '/rows%d' % height, 'headers': {'content-type': 'text/html; charset=utf-8'}, 'body': html}

def control(path, width, height):
    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body) & 0xffffffff)
    n = height // BAND
    packer, parts = zlib.compressobj(), []
    for i in range(n):
        row = b'\x00' + bytes(END if i == n - 1 else colour(i)) * width
        parts.append(packer.compress(row * BAND))
    parts.append(packer.flush())
    head = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
    with open(path, 'wb') as out:
        out.write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', head) + chunk(b'IDAT', b''.join(parts)) + chunk(b'IEND', b''))

# Two columns of a PNG, as runs [first row, r, g, b]. Only the pixels left of
# the second column are undone: a PNG filter looks left and up.
def png(path):
    data = open(path, 'rb').read()
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        raise ValueError('not a PNG')
    at, parts, head = 8, [], None
    while at + 8 <= len(data):
        n = struct.unpack('>I', data[at:at + 4])[0]
        kind, body = data[at + 4:at + 8], data[at + 8:at + 8 + n]
        if kind == b'IHDR':
            head = struct.unpack('>IIBBBBB', body)
        if kind == b'IDAT':
            parts.append(body)
        at += 12 + n
    w, h, depth, color, _, _, interlace = head
    if depth != 8 or color not in (2, 6) or interlace != 0:
        raise ValueError('a PNG of a form this reader does not know: depth %d, colour type %d' % (depth, color))
    bpp = 3 if color == 2 else 4
    xs = [min(w - 1, x) for x in COLUMNS]
    need, stride = (max(xs) + 1) * bpp, 1 + w * bpp
    before, runs, y = bytearray(need), [[] for _ in xs], 0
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
                if f:
                    for i in range(need):
                        a = line[i - bpp] if i >= bpp else 0
                        b = before[i]
                        if f == 1:
                            line[i] = (line[i] + a) & 255
                        elif f == 2:
                            line[i] = (line[i] + b) & 255
                        elif f == 3:
                            line[i] = (line[i] + (a + b) // 2) & 255
                        else:
                            c = before[i - bpp] if i >= bpp else 0
                            p = a + b - c
                            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                            line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
                before = line
                for k, x in enumerate(xs):
                    px = list(line[x * bpp:x * bpp + 3])
                    if not runs[k] or runs[k][-1][1:] != px:
                        runs[k].append([y] + px)
                y += 1
                start += stride
            del buf[:start]
            if not piece and len(got) < (1 << 20):
                break
    if y != h:
        raise ValueError('the PNG says %d rows and holds %d' % (h, y))
    return {'width': w, 'height': h, 'columns': runs}

# Every row away from a band's edges against the page. w_css 0: the scale is dpr.
def measure(read, height, w_css, dpr):
    w, h = read['width'], read['height']
    if not w_css or abs(w - w_css * dpr) <= 20 * dpr:
        scale = dpr
    elif abs(w - w_css) <= 20:
        scale = 1.0
    else:
        scale = w / w_css
    n, bad = height // BAND, {}
    for k, runs in enumerate(read['columns']):
        for j, (first, *got) in enumerate(runs):
            last = runs[j + 1][0] if j + 1 < len(runs) else h
            for y in range(first, last):
                css = (y + 0.5) / scale
                if css >= height:
                    if css < height + 3:
                        continue
                else:
                    i = int(css // BAND)
                    off = css - i * BAND
                    if off < 16 or off > BAND - 16:
                        continue
                    if near(got, END if i == n - 1 else colour(i)):
                        continue
                bad.setdefault(y, (k, got))
    wrong = None
    if bad:
        y = min(bad)
        k, got = bad[y]
        if got[0] < 0:
            there = 'nothing'
        elif all(c >= 235 for c in got):
            there = 'white'
        elif near(got, END):
            there = "the page's last band"
        else:
            there = 'rgb(%d,%d,%d)' % tuple(got)
            for i in range(n - 1):
                if near(got, colour(i)):
                    there = "the page's band of CSS y %d" % (i * BAND)
                    break
        wrong = {'row': y, 'css_y': int((y + 0.5) / scale), 'column': COLUMNS[k], 'there': there}
    return {'width': w, 'height': h, 'scale': scale, 'full': round(height * scale), 'first_wrong': wrong, 'wrong_rows': len(bad)}

mode = sys.argv[1]
try:
    if mode == 'page':
        print(json.dumps(page(int(sys.argv[2]))))
    elif mode == 'control':
        control(sys.argv[2], 1920, 33000)
    elif mode == 'png':
        print(json.dumps(png(sys.argv[2])))
    elif mode == 'measure':
        with open(sys.argv[2]) as f:
            read = json.load(f)
        print(json.dumps(measure(read, int(sys.argv[3]), float(sys.argv[4]), float(sys.argv[5]))))
except Exception as e:
    print(json.dumps({'error': '%s: %s' % (type(e).__name__, e)}))
    sys.exit(1)
PY

# JPEG and WebP (and the control) by the Chrome of the chromium sidecar image:
# an <img> of the bytes, drawn to a canvas one column and 4096 rows at a time.
cat > "${work}/decode.cjs" << 'JS'
const fs = require('node:fs');
const { createRequire } = require('node:module');
const { chromium } = createRequire('/app/sidecar/packages/engine-chromium/package.json')('patchright');

const read = async ({ data, asJpeg }) => {
  const load = async (blob) => {
    const img = new Image();
    await new Promise((ok, no) => {
      img.onload = ok;
      img.onerror = () => no(new Error('the browser cannot decode it'));
      img.src = URL.createObjectURL(blob);
    });
    return img;
  };
  const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
  const type = bytes[0] === 0x89 ? 'image/png' : bytes[0] === 0xff ? 'image/jpeg' : 'image/webp';
  let img = await load(new Blob([bytes], { type }));
  if (asJpeg) {
    const whole = new OffscreenCanvas(img.naturalWidth, img.naturalHeight);
    whole.getContext('2d').drawImage(img, 0, 0);
    img = await load(await whole.convertToBlob({ type: 'image/jpeg', quality: 0.8 }));
  }
  const width = img.naturalWidth;
  const height = img.naturalHeight;
  const canvas = document.createElement('canvas');
  canvas.width = 1;
  canvas.height = 4096;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  ctx.imageSmoothingEnabled = false;
  const columns = [10, 120].map((at) => {
    const x = Math.min(width - 1, at);
    const runs = [];
    let last = '';
    for (let top = 0; top < height; top += 4096) {
      const n = Math.min(4096, height - top);
      ctx.clearRect(0, 0, 1, 4096);
      ctx.drawImage(img, x, top, 1, n, 0, 0, 1, n);
      const px = ctx.getImageData(0, 0, 1, n).data;
      for (let i = 0; i < n; i += 1) {
        const rgb = px[4 * i + 3] === 0 ? [-1, -1, -1] : [px[4 * i], px[4 * i + 1], px[4 * i + 2]];
        const key = rgb.join();
        if (key !== last) runs.push([top + i, ...rgb]);
        last = key;
      }
    }
    return runs;
  });
  return { width, height, columns };
};

setTimeout(() => {
  console.log(JSON.stringify({ error: 'the reader took more than 150 s' }));
  process.exit(3);
}, 150000);

(async () => {
  const data = fs.readFileSync(process.argv[2]).toString('base64');
  const browser = await chromium.launch({
    executablePath: '/opt/google/chrome/chrome',
    headless: true,
    args: ['--disable-gpu'],
  });
  try {
    const page = await browser.newPage();
    console.log(JSON.stringify(await page.evaluate(read, { data, asJpeg: process.argv[3] === 'jpeg' })));
  } finally {
    await browser.close();
  }
  process.exit(0);
})().catch((error) => {
  console.log(JSON.stringify({ error: String(error && error.message).slice(0, 600) }));
  process.exit(1);
});
JS

# in_browser <file in work> [jpeg]: the reader's JSON
in_browser() {
    local out
    out="$(docker run --rm --label qa3 --network none --memory 4g --shm-size 1g --env HOME=/tmp \
        --volume "${work}:/work:ro" --entrypoint node kage-browser-chromium:dev /work/decode.cjs "/work/$1" ${2:-} 2> "${work}/decode.log" | tail -n 1)"
    if ! jq -e . <<< "${out}" > /dev/null 2>&1; then
        out="$(jq -cn --arg log "$(tail -c 600 "${work}/decode.log")" '{error: ("no answer of the reader: " + $log)}')"
    fi
    printf '%s' "${out}"
}

# The control: both readers read a PNG of 33,000 rows whose content is known.
# Where they cannot, a FAIL below would be the try's own: it ends as broken.
python3 -I "${work}/read.py" control "${work}/control.png" || { echo "BROKEN no control picture"; exit 3; }
chmod a+r "${work}/control.png" "${work}/decode.cjs"
python3 -I "${work}/read.py" png "${work}/control.png" > "${work}/control-py.json"
in_browser control.png > "${work}/control-browser.json"
for reader in py browser; do
    seen="$(python3 -I "${work}/read.py" measure "${work}/control-${reader}.json" 33000 1920 1)"
    if ! jq -e '.height == 33000 and .width == 1920 and .first_wrong == null' <<< "${seen}" > /dev/null 2>&1; then
        echo "BROKEN the reader '${reader}' does not read the control picture: ${seen} $(head -c 600 "${work}/control-${reader}.json")"
        exit 3
    fi
    note "control: the reader '${reader}' reads a PNG of 33,000 rows"
done
in_browser control.png jpeg > "${work}/control-jpeg.json"
note "control: the browser's reading of a JPEG of 33,000 rows: $(python3 -I "${work}/read.py" measure "${work}/control-jpeg.json" 33000 1920 1 | head -c 600)"

up || exit 3

for height in 16000 16500 33000; do
    page "$(python3 -I "${work}/read.py" page "${height}")" || exit 3
done
page "$(jq -cn --arg body 'body{margin:0;font:18px sans-serif;color:#fff}
.band{box-sizing:border-box;height:250px;padding:20px 0 0 300px;white-space:nowrap;overflow:hidden}' \
    '{path:"/rows.css", headers:{"content-type":"text/css"}, body:$body}')" || exit 3
page "$(jq -cn --arg body '(() => {
  const out = document.getElementById("record");
  let resize = 0;
  const write = () => {
    const root = document.documentElement;
    out.textContent = JSON.stringify({ h: root.scrollHeight, w: root.clientWidth, dpr: devicePixelRatio, resize });
  };
  addEventListener("resize", () => { resize += 1; write(); });
  write();
})();' '{path:"/rows.js", headers:{"content-type":"text/javascript"}, body:$body}')" || exit 3

# --- judging one picture ----------------------------------------------------

record_of() { jq -r '.dom_html // "" | capture("<pre id=\"record\"[^>]*>(?<r>[^<]*)</pre>").r' <<< "$1" 2> /dev/null; }
magic() {
    case "$(head -c 12 "$1" | od -An -tx1 | tr -d ' \n')" in
    89504e470d0a1a0a*) echo image/png ;;
    ffd8ff*) echo image/jpeg ;;
    52494646????????57454250) echo image/webp ;;
    *) echo unknown ;;
    esac
}
# row <engine> <way> <format> <page px> <outcome> <missing> <notes> <picture> <bytes> <first wrong row> <verdict>
row() { printf '%-8s %-5s %-6s %-6s %-14s %-26s %-12s %-12s %-9s %-10s %s\n' "$@" >> "${rows}"; }

# judge <engine> <way> <format> <page px> <result JSON> <page record>
judge() {
    local engine="$1" way="$2" format="$3" height="$4" result="$5" record="$6"
    local tag="$2-$1-$4-$3" why=() outcome missing notes id picture='-' bytes='-' wrong='-' verdict=WRONG kind=''
    local file got_type want_type real read seen h w full limit dpr wcss reason
    outcome="$(jq -r '.outcome // "none"' <<< "${result}" 2> /dev/null)"
    missing="$(jq -c '[.missing[]? | "\(.what):\(.reason)"]' <<< "${result}" 2> /dev/null)"
    notes="$(jq -c '[.capture_notes[]? | select(.capture == "screenshot") | .kind]' <<< "${result}" 2> /dev/null)"
    [ "${outcome:-none}" = ok ] || why+=("expected: outcome ok; got: ${outcome:-no result}")
    if [ "${way}" = fetch ] && [ "$(jq -c '[.attempts[]?.engine] | unique' <<< "${result}" 2> /dev/null)" != "[\"${engine}\"]" ]; then
        why+=("expected: the ${engine} engine did it; got: $(jq -c '[.attempts[]?.engine]' <<< "${result}" 2> /dev/null)")
    fi
    if jq -e '.h and .dpr' <<< "${record}" > /dev/null 2>&1; then
        dpr="$(jq .dpr <<< "${record}")" wcss="$(jq '.w // 0' <<< "${record}")"
        [ "$(jq .h <<< "${record}")" = "${height}" ] || why+=("expected: a page ${height} px tall; got: ${record}")
    else
        dpr=1 wcss=0
        why+=("expected: the page's own record in its document; got none")
    fi
    full="$(jq -n "${height} * ${dpr} | round")"
    id="$(jq -r '.artifacts.screenshot // empty' <<< "${result}" 2> /dev/null)"

    if [ -z "${id}" ]; then
        # WebP cannot hold more than 16,383 rows: saying so is honest.
        if [ "${engine}" = chromium ] && [ "${format}" = webp ] && [ "${full}" -gt 16383 ] && [ "${notes}" = '["not_taken"]' ] &&
            jq -e 'any(.missing[]?; .what == "screenshot")' <<< "${result}" > /dev/null 2>&1; then
            kind=not_taken
        else
            why+=("expected: a picture; got none, missing ${missing}, screenshot notes ${notes}")
        fi
    else
        if jq -e 'any(.missing[]?; .what == "screenshot")' <<< "${result}" > /dev/null 2>&1; then
            why+=("expected: a picture that is there is not in missing; got: ${missing}")
        fi
        file="${work}/${tag}.bin"
        : > "${file}"
        if ! curl --silent --fail --max-time 90 --dump-header "${work}/${tag}.headers" --output "${file}" \
            --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}"; then
            why+=("expected: the artifact can be read; got: no answer or an error")
        else
            chmod a+r "${file}"
            bytes="$(stat -c %s "${file}")"
            got_type="$(tr -d '\r' < "${work}/${tag}.headers" | awk -F': *' 'tolower($1) == "content-type" { print $2; exit }')"
            want_type="image/${format}"
            if [ "${engine}" = firefox ] && [ "${format}" = webp ]; then want_type=image/png; fi
            [ "${got_type}" = "${want_type}" ] || why+=("expected: Content-Type ${want_type}; got: ${got_type}")
            if [ "${bytes}" -eq 0 ]; then
                why+=("expected: a picture, or not_taken and missing; got: an empty file, missing ${missing}, screenshot notes ${notes}")
            else
                real="$(magic "${file}")"
                [ "${real}" = "${got_type}" ] || why+=("expected: the bytes are what Content-Type says (${got_type}); got: ${real}")
                if [ "${real}" = image/png ]; then
                    read="$(python3 -I "${work}/read.py" png "${file}")"
                else
                    read="$(in_browser "${tag}.bin")"
                fi
                printf '%s' "${read}" > "${work}/${tag}.read"
                if ! jq -e '.width and .columns' <<< "${read}" > /dev/null 2>&1; then
                    why+=("expected: a picture that decodes; got: $(jq -r '.error // .' <<< "${read}" 2> /dev/null | head -c 500)")
                else
                    seen="$(python3 -I "${work}/read.py" measure "${work}/${tag}.read" "${height}" "${wcss}" "${dpr}")"
                    w="$(jq .width <<< "${seen}")" h="$(jq .height <<< "${seen}")" full="$(jq .full <<< "${seen}")"
                    picture="${w}x${h}" wrong=none
                    if [ "$(jq '.first_wrong != null' <<< "${seen}")" = true ]; then
                        wrong="$(jq .first_wrong.row <<< "${seen}")"
                        why+=("expected: every row of the picture is the page's; got: $(jq -r '"from picture row \(.first_wrong.row) (CSS y \(.first_wrong.css_y)) there is \(.first_wrong.there); \(.wrong_rows) rows wrong"' <<< "${seen}")")
                    fi
                    limit=16383
                    if [ "${engine}" = firefox ]; then limit=32767; fi
                    if [ "${h}" -ge $((full - 3)) ] && [ "${h}" -le $((full + 3)) ]; then
                        kind=whole
                        [ "${notes}" = '[]' ] || why+=("expected: no note on a whole picture; got: $(jq -c .capture_notes <<< "${result}")")
                    elif [ "${h}" -lt "${full}" ]; then
                        kind=cut
                        [ "${notes}" = '["cut"]' ] || why+=("expected: ${full} rows, or fewer with one note cut; got: ${h} rows, screenshot notes ${notes}")
                        [ "${full}" -gt "${limit}" ] || why+=("expected: the whole picture, ${full} rows fit one; got: ${h} rows")
                        [ "${h}" -ge 16000 ] || why+=("expected: a first part of at least 16,000 rows; got: ${h}")
                    else
                        why+=("expected: ${full} rows at most; got: ${h}")
                    fi
                fi
                # kept for a look where it is wrong
                if [ "${#why[@]}" -gt 0 ]; then cp "${file}" "${OUT}/${tag}.${real##*/}"; fi
            fi
        fi
    fi

    if [ "${#why[@]}" -eq 0 ]; then
        verdict="right (${kind})"
        pass "${tag}: the picture is right (${kind}${picture:+, ${picture}})"
    else
        reason="$(printf '%s\n' "${why[@]}")"
        reason+=$'\n'"answer: $(jq -c '{outcome, reason, error, missing, capture_notes, side_effects, artifacts}' <<< "${result}" 2> /dev/null || head -c 800 <<< "${result}")"
        reason+=$'\n'"the page's record: ${record:-none}"
        fail "${tag}: the picture is right" "${reason}"
    fi
    note "${tag}: side_effects $(jq -c .side_effects <<< "${result}" 2> /dev/null), bytes ${bytes}"
    row "${engine}" "${way}" "${format}" "${height}" "${outcome:-none}" "${missing:--}" "${notes:--}" "${picture}" "${bytes}" "${wrong}" "${verdict}"
}

# --- the visits -------------------------------------------------------------

# A page's record of the last visit of an engine that had one: its dpr serves
# where a flow has no last page.
declare -A KNOWN=()

# plain <engine> <page px> <host> <format>
plain() {
    local engine="$1" height="$2" host="$3" format="$4" id end record
    echo "==> fetch ${engine} ${height} ${format}"
    fetch "http://${host}:8091/rows${height}?v=${engine}-fetch-${format}" 2 \
        "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":120000,\"include\":[\"dom\",\"screenshot\"],\"screenshot\":{\"full_page\":true,\"format\":\"${format}\"}"
    if [ "${STATUS}" = 202 ]; then
        id="$(value '.id // empty')" end=$((SECONDS + 240))
        note "answered 202: waiting for its result"
        while [ "${STATUS}" = 202 ] && [ "${SECONDS}" -lt "${end}" ]; do
            sleep 3
            call GET "/v1/results/${id}"
        done
    fi
    if [ "${STATUS}" != 200 ]; then
        fail "fetch-${engine}-${height}-${format}: the fetch was answered" "expected: HTTP 200"$'\n'"got: HTTP ${STATUS} $(head -c 1500 <<< "${BODY}")"$'\n'"the site was asked $(asked "/rows${height}?v=${engine}-fetch-${format}") times"
        row "${engine}" fetch "${format}" "${height}" "HTTP ${STATUS}" - - - - - "no answer"
        return
    fi
    record="$(record_of "${BODY}")"
    if [ -n "${record}" ]; then KNOWN[${engine}]="${record}"; fi
    judge "${engine}" fetch "${format}" "${height}" "${BODY}" "${record}"
}

# flow <engine> <page px> <host>: one visit, three full-page screenshot steps
flow() {
    local engine="$1" height="$2" host="$3" items final record request result k format item ok
    local tag="step-$1-$2" formats=(png jpeg webp)
    echo "==> flow ${engine} ${height}"
    job "$(jq -cn --arg engine "${engine}" --arg url "http://${host}:8091/rows${height}?v=${engine}-flow" \
        'def shot($f): {action:"screenshot", options:{full_page:true, format:$f}, timeout_ms:90000};
         {type:"flow", level:2, timeout_ms:300000, persona:{engines:[$engine]}, include:["dom"],
          actions:[{action:"goto", url:$url}, shot("png"), shot("jpeg"), shot("webp")]}')"
    if [ -z "${JOB}" ]; then
        fail "${tag}: the flow was accepted" "HTTP ${STATUS} ${BODY}"
        for format in "${formats[@]}"; do row "${engine}" step "${format}" "${height}" "not accepted" - - - - - "no flow"; done
        return
    fi
    job_end "${JOB}" 360
    note "$(value '{state, error} | tojson')"
    call GET "/v1/jobs/${JOB}/items?limit=50"
    items="${BODY}"
    note "$(jq -c '[.items[] | {a: .step.action, ok: .step.ok, ms: .step.duration_ms, error: (.step.error // .error)}]' <<< "${items}" 2> /dev/null)"
    # result_of <request id>: the stored result, empty where there is none
    result_of() {
        [ -n "$1" ] || return 0
        call GET "/v1/results/$1"
        if [ "${STATUS}" = 200 ]; then printf '%s' "${BODY}"; fi
    }
    request="$(jq -r 'first(.items[] | select(.step.action == "final") | .request_id) // empty' <<< "${items}" 2> /dev/null)"
    final="$(result_of "${request}")"
    record="$(record_of "${final}")"
    if [ -z "${record}" ]; then
        fail "${tag}: the flow has its last page with the page's record" "expected: an item final with a document"$'\n'"got: $(head -c 1500 <<< "${items}")"
        record="$(jq -c '.w = 0' <<< "${KNOWN[${engine}]:-}" 2> /dev/null)"
    else
        equal "${tag}: the browser asked for did it" "$(jq -c '[.attempts[].engine] | unique' <<< "${final}")" "[\"${engine}\"]"
    fi
    for k in 0 1 2; do
        format="${formats[${k}]}"
        item="$(jq -c --argjson k "${k}" '[.items[] | select(.step.action == "screenshot")] | sort_by(.seq) | .[$k] // empty' <<< "${items}" 2> /dev/null)"
        ok="$(jq -r '.step.ok' <<< "${item}" 2> /dev/null)"
        if [ "${ok}" = false ]; then
            fail "${tag}-${format}: the screenshot step is ok" "expected: ok"$'\n'"got: $(jq -c '{step, error}' <<< "${item}")"
            row "${engine}" step "${format}" "${height}" "step failed" - - - - - WRONG
        elif [ "${ok}" != true ]; then
            skip "${tag}-${format}: the step did not run (an earlier step failed, or the flow did not end)"
            row "${engine}" step "${format}" "${height}" "not run" - - - - - "not judged"
        else
            result="$(result_of "$(jq -r '.request_id // empty' <<< "${item}")")"
            if [ -z "${result}" ]; then
                fail "${tag}-${format}: the step has its result" "expected: a stored result"$'\n'"got: ${item}"
                row "${engine}" step "${format}" "${height}" "no result" - - - - - WRONG
            else
                judge "${engine}" step "${format}" "${height}" "${result}" "${record}"
            fi
        fi
    done
}

# A site for each height: a page's failures pause no other's.
for pair in 16000:page-a.test 16500:page-b.test 33000:page-c.test; do
    height="${pair%%:*}" host="${pair#*:}"
    for engine in chromium firefox; do
        for format in png jpeg webp; do
            plain "${engine}" "${height}" "${host}" "${format}"
        done
        flow "${engine}" "${height}" "${host}"
    done
done

echo
echo "what each picture was:"
mv "${rows}" "${rows}.body"
row engine way format page outcome missing notes picture bytes wrong-row verdict
cat "${rows}" "${rows}.body" | tee "${OUT}/table.txt"
echo
note "the site's record, visits of each address: $(pages_seen | jq -c '[.[] | select(.url | startswith("/rows")) | select(.url | contains("?v=")) | "\(.host) \(.url)"] | group_by(.) | map({(.[0]): length}) | add')"
finish
