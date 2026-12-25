#!/usr/bin/env bash
# try: a file as the answer: each include, cut at max_body_bytes, from the cache, in a batch; asked once, nothing left; a slow file nobody asked for
# limit: 50m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# --- the site: files made by a formula, so that both sides know their bytes

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const make = (kind, n) => {
  const b = Buffer.alloc(n);
  for (let i = 0; i < n; i++) b[i] = kind === 'text' ? (i % 64 === 63 ? 10 : 97 + ((i + Math.floor(i / 64)) % 26)) : (i * 7 + (i >> 8) * 13) & 255;
  return b;
};
const say = (o) => console.log(JSON.stringify(o));
const csv = 'text/csv; charset=utf-8';
const bytes = 'application/octet-stream';
http.createServer((req, res) => {
  const url = req.url.replace(/^http:\/\/[^/]+/, '');
  say({ event: 'asked', url, ua: req.headers['user-agent'] ?? '' });
  const [, part, first] = url.split('/');
  const head = (type, length, name) => res.writeHead(200, {
    'content-type': type, 'content-length': length, 'content-disposition': name ? `attachment; ${name}` : 'attachment' });
  const file = (kind, n, type, name) => { head(type, n, name); res.end(make(kind, n)); };
  if (part === 'page') {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end('<!doctype html><title>Files</title><main><h1>Files</h1><p>A page with some words for a reader to read.</p></main>');
  } else if (part === 'text') file('text', 30000, csv, 'filename="report.csv"');
  else if (part === 'len') file('text', Number(first), csv, 'filename="report.csv"');
  else if (part === 'empty') file('text', 0, csv, 'filename="empty.csv"');
  // "resume" with accents, a space, a control character, a right-to-left override
  else if (part === 'bin') file('bin', 300000, bytes, "filename*=UTF-8''r%C3%A9sum%C3%A9%20%01%E2%80%AEdata.bin");
  else if (part === 'blob') file('bin', Number(first), bytes, 'filename="large.bin"');
  else if (part === 'noname') file('bin', 5000, bytes, '');
  else if (part === 'slow') {
    // 3 000 000 bytes in 50 pieces, one a second
    const whole = make('bin', 3000000);
    head(bytes, whole.length, 'filename="slow.bin"');
    res.flushHeaders();
    let sent = 0;
    const timer = setInterval(() => {
      res.write(whole.subarray(sent, sent + 60000));
      sent += 60000;
      if (sent >= whole.length) { clearInterval(timer); res.end(); }
    }, 1000);
    res.on('close', () => { clearInterval(timer); say({ event: 'end', url, sent, whole: res.writableFinished }); });
  } else res.writeHead(404).end('no');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
serve try-b.test "${OUT}/site.mjs" || exit 3

# --- helpers of this try

HOST=try-a.test ENGINE=chromium FAMILY=Chrome/
use() {
    ENGINE="$1"
    if [ "$1" = chromium ]; then HOST=try-a.test FAMILY=Chrome/; else HOST=try-b.test FAMILY=Firefox/; fi
}
seen() { served "${HOST}" | grep '^{' | jq --slurp --compact-output .; }
hits() { seen | jq --arg u "$1" '[.[] | select(.event == "asked" and .url == $u)] | length'; }
# once <what> <path> [times]: the site's side.
once() {
    equal "$1: the site was asked for the file ${3:-1} time(s)" "$(hits "$2")" "${3:-1}"
    equal "$1: every time by a ${ENGINE} browser" \
        "$(seen | jq --arg u "$2" --arg f "${FAMILY}" '[.[] | select(.event == "asked" and .url == $u and (.ua | contains($f) | not))] | length')" 0
}
sha() { sha256sum "$1" | cut -d' ' -f1; }
# expected <text|bin> <n> <file>: the first n bytes of what the site sends.
expected() {
    python3 -I - "$1" "$2" "$3" <<'PY'
import sys
kind, n = sys.argv[1], int(sys.argv[2])
if kind == 'text':
    data = bytes(10 if i % 64 == 63 else 97 + ((i + i // 64) % 26) for i in range(n))
else:
    data = bytes((i * 7 + (i >> 8) * 13) & 255 for i in range(n))
open(sys.argv[3], 'wb').write(data)
PY
}
# stored_bytes <what> <artifact id> <text|bin> <n>
stored_bytes() {
    local file="${OUT}/artifact.tmp" want="${OUT}/expected.tmp" status
    if [ -z "$2" ]; then fail "$1: there is a raw_body artifact" "${BODY}"; return 0; fi
    : > "${file}"
    status="$(curl --silent --max-time 60 --dump-header "${file}.headers" --output "${file}" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$2")"
    expected "$3" "$4" "${want}"
    equal "$1: the artifact is the file's first $4 bytes (HTTP, size, SHA-256)" \
        "${status} $(stat -c %s "${file}") $(sha "${file}")" "200 $4 $(sha "${want}")"
    equal "$1: the artifact's ETag is the hash of its bytes" \
        "$(tr -d '\r"' < "${file}.headers" | sed -n 's/^etag: *//Ip')" "$(sha "${file}")"
    rm -f "${file}" "${file}.headers" "${want}"
}
settle() {
    [ "${STATUS}" = 202 ] || return 0
    local path
    path="$(value .result)"
    note "answered 202, asking ${path}"
    for _ in $(seq 1 60); do
        sleep 3
        call GET "${path}"
        [ "${STATUS}" = 202 ] || return 0
    done
    not_met "the carried fetch ended"
}
summary() {
    value '{outcome, reason, status, truncated, cached, missing, download, artifacts,
        raw_body: (.raw_body | if . == null then null else length end),
        attempts: [.attempts[]? | {outcome, reason, truncated}], waited_ms: .pacing.waited_ms} | tojson'
}
# got <name> <path> <include> [more members]: one level-2 fetch of this engine.
# The whole answer is kept in OUT/answer-<n>.json. WAITED is the try's own clock,
# which a 202 and the asking after it do not set back.
N=0 WAITED=0
got() {
    echo "==> $1"
    local from
    from="$(date +%s.%N)"
    CALL_LIMIT=240 fetch "http://${HOST}$2" 2 "\"persona\":{\"engines\":[\"${ENGINE}\"]},\"max_retries\":0,\"include\":$3${4:+,$4}"
    settle
    WAITED="$(awk -v from="${from}" -v to="$(date +%s.%N)" 'BEGIN { printf "%.1f", to - from }')"
    N=$((N + 1))
    printf '%s' "${BODY}" > "${OUT}/answer-${N}.json"
    note "$1: HTTP ${STATUS} after ${WAITED} s, answer-${N}.json $(summary)"
}
# file_is <name> <path> <include> <text|bin|none> <bytes kept> <true|false: cut>: the last answer.
file_is() {
    local name="$1" path="$2" include="$3" kind="$4" n="$5" cut="$6" missing='[]' answer="${BODY}"
    case "${include}" in *'"dom"'*) missing='[{"what":"dom_html","reason":"no_document"}]' ;; esac
    expect 200 "${name}: the fetch is answered"
    [ "${HELD}" = true ] || return 1
    check "${name}: ok, 200, reason download, at its address, no document" \
        ".outcome == \"ok\" and .status == 200 and .reason == \"download\" and .final_url == \"http://${HOST}${path}\" and .dom_html == null and .download != null"
    check "${name}: truncated is ${cut}" ".truncated == ${cut}"
    check "${name}: missing is ${missing}" "[.missing[] | {what, reason}] == ${missing}"
    case "${kind}" in
    none) check "${name}: no body and no artifact, as neither was asked for" '.raw_body == null and .artifacts == {}' ;;
    text)
        jq -j '.raw_body // empty' <<< "${answer}" > "${OUT}/inline.tmp"
        expected text "${n}" "${OUT}/expected.tmp"
        equal "${name}: raw_body is the file's first ${n} bytes (size, SHA-256)" \
            "$(stat -c %s "${OUT}/inline.tmp") $(sha "${OUT}/inline.tmp")" "${n} $(sha "${OUT}/expected.tmp")"
        rm -f "${OUT}/inline.tmp" "${OUT}/expected.tmp"
        ;;
    bin) check "${name}: raw_body is null, the file being no text" '.raw_body == null' ;;
    esac
    if [ "${kind}" != none ]; then
        check "${name}: the one artifact is raw_body" '(.artifacts | keys) == ["raw_body"]'
        stored_bytes "${name}" "$(value '.artifacts.raw_body // empty' "${answer}")" "${kind}" "${n}"
    fi
    BODY="${answer}"
}
# one_visit <name> <true|false: cut>: the last answer was a visit of one attempt.
one_visit() {
    check "$1: a visit of one attempt, marked like the result" \
        ".cached == false and (.attempts | length) == 1 and .attempts[0].truncated == $2"
}
# same_stored <name>: the result by its id says what the answer said.
same_stored() {
    local answer="${BODY}" different
    call GET "/v1/results/$(value .id)"
    different="$(jq -r --argjson now "${answer}" '. as $stored
        | ["outcome", "status", "final_url", "dom_html", "raw_body", "artifacts", "missing", "download", "truncated", "reason", "cached"][]
        | select($stored[.] != $now[.])' <<< "${BODY}" | tr '\n' ' ')"
    equal "$1: GET of the result says the same (HTTP, members that differ)" "${STATUS} ${different}" '200 '
    BODY="${answer}"
}
LIST='const fs=require("fs");let dirs=0;const files=[];const walk=(d)=>{let e;try{e=fs.readdirSync(d,{withFileTypes:true})}catch{return}for(const x of e){const p=d+"/"+x.name;if(x.isDirectory())walk(p);else{let s=-1;try{s=fs.statSync(p).size}catch{}files.push(p+" "+s)}}};for(const n of fs.readdirSync("/tmp"))if(n.startsWith("kage-downloads-")){dirs++;walk("/tmp/"+n)}console.log(JSON.stringify({dirs,files}))'
folder() { dc exec -T "browser-${ENGINE}" node -e "${LIST}" 2> /dev/null; }
# nothing_left <when>: the folders the browser saves into hold no file (75 s: a
# file the driver does not report goes only after a minute of standing still).
nothing_left() {
    local now
    for _ in $(seq 1 75); do
        now="$(folder)"
        [ "$(value '.files | length' "${now}")" = 0 ] && break
        sleep 1
    done
    note "${ENGINE}, $1: $(value '{dirs, files} | tojson' "${now}")"
    if [ "$(value '.dirs // 0' "${now}")" -ge 1 ]; then
        equal "${ENGINE}, $1: no file is left in the browser's folder" "$(value '.files | tojson' "${now}")" '[]'
    else
        not_met "${ENGINE}, $1: there is a download folder to look into"
    fi
}

# --- the parts

# variants: a text and a binary file with include raw, dom, both, neither.
variants() {
    local v include kind n path name
    for v in raw dom both neither; do
        case "${v}" in
        raw) include='["raw"]' ;;
        dom) include='["dom"]' ;;
        both) include='["dom","raw"]' ;;
        neither) include='["headers"]' ;;
        esac
        for kind in text bin; do
            name="${ENGINE} ${kind} ${v}" path="/${kind}/${ENGINE}-${v}" n=30000
            [ "${kind}" = text ] || n=300000
            got "${name}" "${path}" "${include}"
            if [ "${v}" = neither ]; then
                file_is "${name}" "${path}" "${include}" none 0 false
            else
                file_is "${name}" "${path}" "${include}" "${kind}" "${n}" false
            fi
            one_visit "${name}" false
            if [ "${kind}" = text ]; then
                check "${name}: the file's name" '.download.file_name == "report.csv"'
            else
                check "${name}: the file's name has its words and no control character" \
                    '.download.file_name as $f | ($f | contains("résumé")) and ($f | endswith("data.bin")) and ($f | test("[\u0001-\u001f\u007f\u202a-\u202e\u2066-\u2069]") | not)'
            fi
            same_stored "${name}"
            once "${name}" "${path}"
        done
    done
}

# limits: exactly max_body_bytes long, one byte more, much more; no name; empty.
limits() {
    local length include path name kept cut
    for length in 1000 1001 3000; do
        include='["raw"]'
        [ "${length}" != 3000 ] || include='["dom"]'
        name="${ENGINE} ${length} bytes at max 1000" path="/len/${length}/${ENGINE}"
        kept=1000 cut=true
        [ "${length}" != 1000 ] || cut=false
        got "${name}" "${path}" "${include}" '"max_body_bytes":1000'
        file_is "${name}" "${path}" "${include}" text "${kept}" "${cut}"
        one_visit "${name}" "${cut}"
        same_stored "${name}"
        once "${name}" "${path}"
    done

    name="${ENGINE} 300000 binary bytes at max 100000" path="/blob/300000/${ENGINE}"
    got "${name}" "${path}" '["raw"]' '"max_body_bytes":100000'
    file_is "${name}" "${path}" '["raw"]' bin 100000 true
    one_visit "${name}" true
    once "${name}" "${path}"

    name="${ENGINE} 4900000 binary bytes" path="/blob/4900000/${ENGINE}-raw"
    got "${name}" "${path}" '["raw"]'
    file_is "${name}" "${path}" '["raw"]' bin 4900000 false
    once "${name}" "${path}"

    name="${ENGINE} no name" path="/noname/${ENGINE}.bin"
    got "${name}" "${path}" '["raw"]'
    file_is "${name}" "${path}" '["raw"]' bin 5000 false
    note "${name}: file_name is $(value '.download.file_name | tojson') (the documents say both 'null when the site named none' and 'the name the browser would save it under')"
    check "${name}: the name is null or the address's last part" ".download.file_name == null or .download.file_name == \"${ENGINE}.bin\""
    once "${name}" "${path}"

    name="${ENGINE} empty file" path="/empty/${ENGINE}"
    got "${name}" "${path}" '["raw"]'
    check "${name}: ok with the reason download" '.outcome == "ok" and .status == 200 and .reason == "download"'
    check "${name}: the body asked for is there (empty) or named in missing" \
        '.raw_body == "" or .artifacts.raw_body != null or any(.missing[]; .what == "raw_body")'
    note "${name}: raw_body $(value '.raw_body | tojson'), artifacts $(value '.artifacts | tojson'), missing $(value '.missing | tojson')"
    local id
    id="$(value '.artifacts.raw_body // empty')"
    [ -z "${id}" ] || stored_bytes "${name}" "${id}" text 0
    once "${name}" "${path}"
}

# twice <name> <path> <include> <text|bin|none> <n>: the same request with cache_ttl_s.
twice() {
    local name="$1" path="$2" include="$3" kind="$4" n="$5" first different
    got "${name}, first" "${path}" "${include}" '"cache_ttl_s":600'
    file_is "${name}, first" "${path}" "${include}" "${kind}" "${n}" false
    one_visit "${name}, first" false
    first="${BODY}"
    got "${name}, again" "${path}" "${include}" '"cache_ttl_s":600'
    check "${name}: the second is from the cache, no attempt" '.cached == true and .cached_at != null and .attempts == []'
    file_is "${name}, again" "${path}" "${include}" "${kind}" "${n}" false
    different="$(jq -r --argjson first "${first:-null}" '. as $again
        | ["outcome", "level", "status", "final_url", "headers", "dom_html", "raw_body", "download", "missing", "truncated", "reason"][]
        | select($again[.] != $first[.])' <<< "${BODY}" | tr '\n' ' ')"
    equal "${name}: from the cache, no member differs from the visit" "${different}" ''
    same_stored "${name}, again"
    once "${name}" "${path}"
}

cache() {
    local path name
    twice "${ENGINE} cache text raw" "/text/${ENGINE}-cache" '["raw"]' text 30000
    twice "${ENGINE} cache text dom" "/text/${ENGINE}-cache-dom" '["dom"]' text 30000
    twice "${ENGINE} cache bin both" "/bin/${ENGINE}-cache" '["dom","raw"]' bin 300000
    twice "${ENGINE} cache neither" "/text/${ENGINE}-cache-none" '["headers"]' none 0

    name="${ENGINE} raw after a cached neither" path="/text/${ENGINE}-cache-none"
    got "${name}" "${path}" '["raw"]' '"cache_ttl_s":600'
    file_is "${name}" "${path}" '["raw"]' text 30000 false
    one_visit "${name}" false
    once "${name}" "${path}" 2

    name="${ENGINE} max 1000 after the whole file was cached" path="/text/${ENGINE}-cache"
    got "${name}" "${path}" '["raw"]' '"cache_ttl_s":600,"max_body_bytes":1000'
    file_is "${name}" "${path}" '["raw"]' text 1000 true
    one_visit "${name}" true
    once "${name}" "${path}" 2

    name="${ENGINE} cut file with cache_ttl_s" path="/len/3000/${ENGINE}-cut"
    for turn in first again; do
        got "${name}, ${turn}" "${path}" '["raw"]' '"cache_ttl_s":600,"max_body_bytes":1000'
        file_is "${name}, ${turn}" "${path}" '["raw"]' text 1000 true
        one_visit "${name}, ${turn}: half a file is not kept" true
    done
    once "${name}" "${path}" 2
}

# item <what> <seq> <path> <text|bin|none> <n> <cut> <include> <cached>: of the items in ITEMS.
item() {
    local what="$1" seq="$2" path="$3" kind="$4" n="$5" cut="$6" include="$7" cached="$8" missing='[]' one id
    case "${include}" in *'"dom"'*) missing='[{"what":"dom_html","reason":"no_document"}]' ;; esac
    one="$(jq --compact-output --argjson s "${seq}" '.items[] | select(.seq == $s)' <<< "${ITEMS}")"
    BODY="${one}"
    note "${what}: $(value '{state, outcome, error, result: (.result | {reason, truncated, cached, missing, download, artifacts})} | tojson')"
    check "${what}: succeeded, a download, cut ${cut}, cached ${cached}, no document and no body in the list" \
        ".state == \"succeeded\" and .outcome == \"ok\" and .result.reason == \"download\" and .result.truncated == ${cut} and .result.cached == ${cached} and .result.raw_body == null and .result.dom_html == null and .result.download != null"
    check "${what}: missing is ${missing}" "[.result.missing[] | {what, reason}] == ${missing}"
    if [ "${kind}" = none ]; then
        check "${what}: no artifact" '.result.artifacts == {}'
    else
        stored_bytes "${what}" "$(value '.result.artifacts.raw_body // empty' "${one}")" "${kind}" "${n}"
    fi
    id="$(jq -r '.request_id // empty' <<< "${one}")"
    call GET "/v1/results/${id}"
    if [ "${kind}" = text ]; then
        jq -j '.raw_body // empty' <<< "${BODY}" > "${OUT}/inline.tmp"
        expected text "${n}" "${OUT}/expected.tmp"
        equal "${what}: /v1/results has the file as raw_body (HTTP, SHA-256)" "${STATUS} $(sha "${OUT}/inline.tmp")" "200 $(sha "${OUT}/expected.tmp")"
        rm -f "${OUT}/inline.tmp" "${OUT}/expected.tmp"
    else
        check "${what}: /v1/results has no raw_body" '.reason == "download" and .raw_body == null'
    fi
}

batch() {
    local u="http://${HOST}" items
    echo "==> ${ENGINE}: files as the items of a batch"
    items="[{\"url\":\"${u}/text/${ENGINE}-job\",\"include\":[\"dom\"]},
        {\"url\":\"${u}/bin/${ENGINE}-job\",\"include\":[\"raw\"]},
        {\"url\":\"${u}/bin/${ENGINE}-job-none\",\"include\":[\"headers\"]},
        {\"url\":\"${u}/len/3000/${ENGINE}-job\",\"include\":[\"raw\"],\"max_body_bytes\":1000},
        {\"url\":\"${u}/text/${ENGINE}-cache\",\"include\":[\"raw\"],\"cache_ttl_s\":600}]"
    job "{\"type\":\"batch\",\"defaults\":{\"level\":2,\"max_retries\":0,\"persona\":{\"engines\":[\"${ENGINE}\"]}},\"items\":${items}}"
    [ -n "${JOB}" ] || { fail "${ENGINE}: the batch is taken" "HTTP ${STATUS} ${BODY}"; return 0; }
    job_end "${JOB}" 300
    check "${ENGINE}: the batch succeeded" '.state == "succeeded"'
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    item "${ENGINE} item text dom" 0 "/text/${ENGINE}-job" text 30000 false '["dom"]' false
    item "${ENGINE} item bin raw" 1 "/bin/${ENGINE}-job" bin 300000 false '["raw"]' false
    item "${ENGINE} item neither" 2 "/bin/${ENGINE}-job-none" none 0 false '["headers"]' false
    item "${ENGINE} item cut" 3 "/len/3000/${ENGINE}-job" text 1000 true '["raw"]' false
    item "${ENGINE} item from the cache" 4 "/text/${ENGINE}-cache" text 30000 false '["raw"]' true
    local path
    for path in "/text/${ENGINE}-job" "/bin/${ENGINE}-job" "/bin/${ENGINE}-job-none" "/len/3000/${ENGINE}-job"; do
        once "${ENGINE} batch ${path}" "${path}"
    done
    # two visits of the cache part; the item itself asked nothing
    equal "${ENGINE}: the item from the cache asked the site nothing" "$(hits "/text/${ENGINE}-cache")" 2
}

ended() { seen | jq --exit-status --arg u "$1" 'any(.[]; .event == "end" and .url == $u)'; }

# slow: a file that takes 50 s to come, and nobody asked for its bytes.
slow() {
    local path="/slow/${ENGINE}" name="${ENGINE} slow file, neither" base_took before now
    got "${ENGINE} small file, neither (the measure)" "/blob/2000/${ENGINE}-measure" '["headers"]'
    file_is "${ENGINE} small file, neither" "/blob/2000/${ENGINE}-measure" '["headers"]' none 0 false
    base_took="${WAITED}"
    got "${ENGINE} large file of 4900000 bytes, neither" "/blob/4900000/${ENGINE}-none" '["headers"]'
    file_is "${ENGINE} large file, neither" "/blob/4900000/${ENGINE}-none" '["headers"]' none 0 false
    note "${ENGINE}: neither took ${base_took} s for 2000 bytes, ${WAITED} s for 4900000 bytes"

    got "${name}" "${path}" '["headers"]' '"timeout_ms":90000'
    if ended "${path}" > /dev/null; then before=after; else before=before; fi
    note "MEASURE ${ENGINE}: answered after ${WAITED} s (small file: ${base_took} s), ${before} the 50 s file had ended"
    if [ "$(hits "${path}")" -lt 1 ]; then
        not_met "${name}: the site was asked for it"
        return 0
    fi
    equal "${name}: the answer waited for none of the file (it came before the file's end, spec 10.2)" "${before}" before
    file_is "${name}" "${path}" '["headers"]' none 0 false
    check "${name}: the file's name is there" '.download.file_name == "slow.bin"'
    if [ "${before}" = before ]; then
        now="$(folder)"
        note "${ENGINE}, while the file comes: $(value '{dirs, files} | tojson' "${now}")"
        if [ "$(value '.files | length' "${now}")" -ge 1 ]; then
            pass "${name}: the file that goes on is seen in the folder this try looks into"
        else
            not_met "${name}: the file that goes on is seen in the browser's folder"
        fi
        got "${ENGINE} a page while the file still comes" "/page" '["dom"]'
        check "${ENGINE}: the persona keeps visiting while the file comes" '.outcome == "ok" and .status == 200'
    fi
    until_true 90 "${name}: the server is done with the file" ended "${path}"
    note "${name}: the server says $(seen | jq --compact-output --arg u "${path}" '[.[] | select(.event == "end" and .url == $u)]')"
    equal "${name}: the browser went on with the file to its end (spec 10.5)" \
        "$(seen | jq --arg u "${path}" '[.[] | select(.event == "end" and .url == $u) | .whole][0]')" true
    once "${name}" "${path}"
    nothing_left "after the slow file"
}

# --- run

for e in chromium firefox; do
    use "${e}"
    got "${e}: the ordinary case, a plain page" "/page" '["dom"]'
    must check "${e} reads a page at all" ".outcome == \"ok\" and .persona.engine == \"${e}\" and (.dom_html | contains(\"for a reader\"))"
done

HOLDS=''
for e in chromium firefox; do
    use "${e}"
    got "${e}: a first small file" "/len/500/${e}-first" '["raw"]'
    if [ "$(value 'any(.missing[]?; .reason == "download_held")')" = true ]; then
        # spec 10.2: a file Chrome holds back over plain http, which it may
        check "${e} held file: ok, reason download, no body, no artifact" \
            '.outcome == "ok" and .status == 200 and .reason == "download" and .raw_body == null and .artifacts == {}'
        check "${e} held file: missing says raw_body, download_held" \
            '[.missing[] | {what, reason}] == [{"what":"raw_body","reason":"download_held"}]'
        once "${e} held file" "/len/500/${e}-first"
        nothing_left "after the held file"
        not_met "${e} holds a file back over plain http (download_held): its bytes were not tried"
        HOLDS="${HOLDS} ${e}"
        continue
    fi
    file_is "${e} first file" "/len/500/${e}-first" '["raw"]' text 500 false
    variants
    nothing_left "after the include variants"
    limits
    nothing_left "after the cut files"
    cache
    batch
    nothing_left "after the cache and the batch"
done

for e in chromium firefox; do
    use "${e}"
    case " ${HOLDS} " in
    *" ${e} "*) skip "${e} slow file: it holds a plain-http file back, so none would begin" ;;
    *) slow ;;
    esac
done

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "==> the last lines of ${service}"
        klog "${service}" | tail -n 40 | cut -c 1-400
    done
    for HOST in try-a.test try-b.test; do
        echo "==> the last lines of ${HOST}"
        served "${HOST}" | tail -n 15 | cut -c 1-200
    done
fi
finish
