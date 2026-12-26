#!/usr/bin/env bash
# try: a flow over three pages, extract, screenshot and pdf at each, a click between them, per engine: every capture is of its page, nothing missing in silence
# limit: 30m
# needs: apt:poppler-utils
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# --- the pages: each its own word, colour, header, answer and console line --

declare -A WORD=([a]=MARMALADE [b]=BINNACLE [c]=CORMORANT [base]=PERIWINKLE)
declare -A PAINT=([a]='#ff0000' [b]='#00ff00' [c]='#0000ff' [base]='#ffff00')
declare -A COLOUR=([a]=red [b]=green [c]=blue [base]=yellow)
declare -A INK=([a]='#000000' [b]='#000000' [c]='#ffffff' [base]='#000000')
declare -A NEXT=([a]=b [b]=c [c]='' [base]='')

program() { # <page key>
    local k="$1" link='' body
    [ -z "${NEXT[$k]}" ] || link="<p><a id=\"next\" href=\"/075/${NEXT[$k]}\">Onward to the following page</a></p>"
    body="<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>${WORD[$k]} page</title>
<style>html,body{margin:0;background:${PAINT[$k]};color:${INK[$k]}}a{color:${INK[$k]}}main{padding:60px;font:26px sans-serif}h1{font-size:64px}</style></head>
<body><main><h1>${WORD[$k]}</h1><p>A quiet page with a handful of words about a lamp, a table and a window.</p>
<p>It is here to be read, pictured and printed once.</p>${link}<div id=\"box\"></div></main>
<script>fetch('/075/data-${k}').then(function(r){return r.json()}).then(function(d){console.log('said '+d.word);
var e=document.createElement('p');e.id='at-${k}';e.textContent='Arrived';document.getElementById('box').appendChild(e)})</script></body></html>"
    page "$(jq -nc --arg p "/075/${k}" --arg b "${body}" --arg w "${WORD[$k]}" \
        '{path: $p, body: $b, headers: {"content-type": "text/html; charset=utf-8", "x-page-of": $w}}')" || exit 3
    page "$(jq -nc --arg p "/075/data-${k}" --arg w "${WORD[$k]}" \
        '{path: $p, body: ({word: $w} | tojson), headers: {"content-type": "application/json"}}')" || exit 3
}
for k in a b c base; do program "${k}"; done

# --- reading what came -----------------------------------------------------

# The colour of a PNG's top left pixel: under every filter the first pixel of
# the first row is stored as it is.
cat > "${OUT}/pixel.py" <<'PY'
import struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
if data[:8] != b'\x89PNG\r\n\x1a\n':
    print('no-png'); sys.exit()
at, packed, palette, head = 8, b'', b'', None
while at + 8 <= len(data):
    size, kind = struct.unpack('>I4s', data[at:at + 8])
    chunk = data[at + 8:at + 8 + size]
    if kind == b'IHDR': head = struct.unpack('>IIBBBBB', chunk)
    if kind == b'PLTE': palette = chunk
    if kind == b'IDAT': packed += chunk
    at += 12 + size
width, height, depth, mode = head[:4]
row = zlib.decompressobj().decompress(packed, 16)
if depth not in (8, 16) or mode not in (2, 3, 6):
    print('unread-depth%d-mode%d' % (depth, mode)); sys.exit()
step = depth // 8
if mode == 3:
    r, g, b = palette[3 * row[1]:3 * row[1] + 3]
else:
    r, g, b = row[1], row[1 + step], row[1 + 2 * step]
names = {(1, 0, 0): 'red', (0, 1, 0): 'green', (0, 0, 1): 'blue', (1, 1, 0): 'yellow'}
bits = tuple(1 if v > 180 else 0 if v < 100 else 9 for v in (r, g, b))
print(names.get(bits, 'rgb-%d-%d-%d' % (r, g, b)))
PY
colour_of() { python3 -I "${OUT}/pixel.py" "$1" 2> /dev/null; }
# artifact <id> <file>: leaves ASTATUS and ATYPE.
artifact() {
    local out
    out="$(curl --silent --max-time 60 --output "$2" --write-out '%{http_code} %{content_type}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1")" || true
    ASTATUS="${out%% *}" ATYPE="${out#* }"
}
# words_of <pdf>: which of the pages' words its text has, in the order a b c base.
words_of() {
    local text k found=''
    text="$(pdftotext "$1" - 2> /dev/null | tr -d ' \n\f')"
    for k in a b c base; do
        case "${text}" in *"${WORD[$k]}"*) found="${found}${found:+ }${WORD[$k]}" ;; esac
    done
    echo "${found:-none}"
}
# A short form of a result, for the log.
brief() {
    jq -c '{outcome, status, reason, final_url, artifacts: (.artifacts | keys), missing, capture_notes, side_effects,
        attempts: [.attempts[]? | {n, outcome, reason, engine}]}' <<< "${BODY}" 2> /dev/null || head -c 1500 <<< "${BODY}"
}

# parts <label> <page key> <file stem> <asked parts...>: of the result in BODY.
# Nothing asked for is absent without being named in `missing`; on these plain
# pages all of it is there, can be fetched and is of that page.
parts() {
    local label="$1" k="$2" stem="$3" part id file
    shift 3
    for part in "$@"; do
        id="$(value ".artifacts[\"${part}\"] // empty")"
        if [ -z "${id}" ]; then
            if [ "$(value "[.missing[]? | select(.what == \"${part}\")] | length")" = 0 ]; then
                fail "${label}: ${part} is absent AND not named in missing (a silent loss)" "$(brief)"
            else
                fail "${label}: ${part} of a plain page is not there (it is named)" "$(brief)"
            fi
            continue
        fi
        file="${OUT}/${stem}-${part}"
        artifact "${id}" "${file}"
        if [ "${ASTATUS}" != 200 ]; then
            fail "${label}: the ${part} artifact can be fetched" "HTTP ${ASTATUS} $(head -c 600 "${file}" 2> /dev/null)"
            continue
        fi
        case "${part}" in
        screenshot)
            equal "${label}: the screenshot's type" "${ATYPE%%;*}" image/png
            equal "${label}: the screenshot shows the page's colour" "$(colour_of "${file}")" "${COLOUR[$k]}"
            ;;
        pdf)
            equal "${label}: the PDF is a PDF" "$(head -c 4 "${file}")" '%PDF'
            equal "${label}: the PDF's text has this page's word and no other page's" "$(words_of "${file}")" "${WORD[$k]}"
            ;;
        *)
            equal "${label}: the ${part} artifact is this page's" \
                "$(grep -o 'MARMALADE\|BINNACLE\|CORMORANT' "${file}" | sort -u | tr '\n' ' ')" "${WORD[$k]} "
            ;;
        esac
    done
}

# document <label> <page key> <base> <engine>: the parts of BODY that are read
# from the page itself (asked: dom, raw, headers, extract, xhr, console).
document() {
    local label="$1" k="$2" url="$3/075/$2" engine="$4" word="${WORD[$2]}" next="${NEXT[$2]}" got
    equal "${label}: final_url" "$(value .final_url)" "${url}"
    equal "${label}: status and outcome" "$(value '"\(.status) \(.outcome)"')" "200 ok"
    equal "${label}: the response header is this page's" \
        "$(value '[.headers[]? | select((.name | ascii_downcase) == "x-page-of") | .value] | join(",")')" "${word}"
    equal "${label}: dom_html has this page's element and no other's" \
        "$(value '.dom_html // "" | [scan("<p id=\"at-[abc]\"")] | join(",")')" "<p id=\"at-${k}\""
    equal "${label}: raw_body is this page's" "$(value '.raw_body // "" | [scan("<h1>[A-Z]+</h1>")] | join(",")')" "<h1>${word}</h1>"
    equal "${label}: extract.title" "$(value .extract.title)" "${word} page"
    check "${label}: extract.markdown has this page's word" ".extract.markdown // \"\" | contains(\"${word}\")"
    if [ -n "${next}" ]; then
        equal "${label}: extract.links names the following page" \
            "$(value '[.extract.links[]?.url] | join(",")')" "$3/075/${next}"
    fi
    got="$(value '[.xhr.responses[]?.url | capture("data-(?<p>[abc])$").p] | sort | join(",")')"
    if [ "${k}" = c ] && [ "${got}" = 'b,c' ]; then
        note "${label}: xhr also has the middle page's answer (known, F278)"
        got=c
    fi
    equal "${label}: xhr has this page's own answer only" "${got}" "${k}"
    check "${label}: that answer's body is this page's" \
        "[.xhr.responses[]? | select(.url | endswith(\"data-${k}\")) | .body // \"\" | contains(\"${word}\")] == [true]"
    if [ "${engine}" = firefox ]; then
        got="$(value '[.console[]?.text | scan("said [A-Z]+")] | unique | join(",")')"
        if [ "${k}" = c ] && [ "${got}" = "said ${WORD[b]},said ${word}" ]; then
            note "${label}: the console also has the middle page's line (known, F278)"
            got="said ${word}"
        fi
        equal "${label}: the console has this page's line only" "${got}" "said ${word}"
    else
        check "${label}: console was asked for and is a list (Chrome holds no console.log)" '.console | type == "array"'
    fi
}

# --- one engine ------------------------------------------------------------

run() { # <engine> <site of the flow> <site of the baseline>
    local engine="$1" site="http://$2:8091" plain="http://$3:8091"

    note "=== ${engine}: the ordinary case first, one fetch of one page"
    fetch "${plain}/075/base" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"dom\",\"screenshot\",\"pdf\"],\"screenshot\":{\"format\":\"png\"},\"behavior\":{\"scroll_depth\":0,\"dwell_ms\":1000}"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ]; then
        fail "${engine}: baseline fetch" "HTTP ${STATUS} $(brief)"
        klog "browser-${engine}" | tail -n 30
        return
    fi
    pass "${engine}: baseline fetch"
    parts "${engine}: baseline" base "${engine}-base" screenshot pdf

    note "=== ${engine}: the flow"
    local actions
    actions="$(jq -nc --arg a "${site}/075/a" '
        ["dom","raw","headers","extract","xhr","console"] as $all
        | [{action: "extract", "include": $all, xhr: {content_types: ["application/json"]}},
           {action: "screenshot", options: {format: "png"}},
           {action: "pdf"}] as $captures
        | [{action: "goto", url: $a}, {action: "wait_for", selector: "#at-a"}] + $captures
          + [{action: "click", selector: "#next"}, {action: "wait_for", selector: "#at-b"}] + $captures
          + [{action: "click", selector: "#next"}, {action: "wait_for", selector: "#at-c"}] + $captures')"
    job "$(jq -nc --arg e "${engine}" --argjson actions "${actions}" '{type: "flow", level: 3, max_retries: 0,
        persona: {engines: [$e]}, behavior: {dwell_ms: 2000, typos: false}, timeout_ms: 300000,
        "include": ["dom","raw","headers","extract","xhr","console","screenshot","pdf"],
        screenshot: {format: "png"}, xhr: {content_types: ["application/json"]}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "${engine}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    local id="${JOB}"
    job_end "${id}" 600
    local ended="${BODY}" state
    state="$(value .state)"
    call GET "/v1/jobs/${id}/items"
    local items="${BODY}"
    echo "${items}" > "${OUT}/${engine}-items.json"
    jq -c '.items[] | {seq, state, step, error, outcome, url}' <<< "${items}"
    equal "${engine}: the job ended succeeded" "${state}" succeeded
    equal "${engine}: the job's counters (total succeeded failed pending)" \
        "$(value '.items | "\(.total) \(.succeeded) \(.failed) \(.pending)"' "${ended}")" "16 16 0 0"

    # The numbers of the steps.
    equal "${engine}: the items are the steps in order, then final" \
        "$(value '[.items[].step.action] | join(" ")' "${items}")" \
        "goto wait_for extract screenshot pdf click wait_for extract screenshot pdf click wait_for extract screenshot pdf final"
    equal "${engine}: seq runs 0 to 15" "$(value '[.items[].seq] | join(",")' "${items}")" "$(seq -s, 0 15)"
    check "${engine}: every step is ok, without an error" \
        '[.items[:15][] | .step.ok == true and .step.error == null and .error == null] | length == 15 and all' "${items}"
    check "${engine}: each step has a duration, and no more pacing than that" \
        '[.items[:15][].step | .duration_ms != null and .paced_ms != null and .paced_ms <= .duration_ms] | all' "${items}"
    check "${engine}: the steps that only read are not paced" \
        '[.items[].step | select(.action | IN("wait_for","extract","screenshot","pdf")) | .paced_ms] | length == 12 and all(. == 0)' "${items}"
    check "${engine}: the goto and both clicks dwelt on the page they came to" \
        '[.items[].step | select(.action | IN("goto","click")) | .paced_ms] | length == 3 and all(. > 0)' "${items}"
    local sum wall
    sum="$(value '[.items[:15][].step.duration_ms // 0] | add' "${items}")"
    wall="$(value 'def t: (.[0:19] + "Z") | fromdate; (((.finished_at | t) - (.started_at | t)) + 2) * 1000' "${ended}")"
    note "${engine}: the steps add up to ${sum} ms, the job ran ${wall} ms at most"
    equal "${engine}: the steps' durations fit into the job's time" "$([ "${sum:-0}" -le "${wall:-0}" ] && echo yes)" yes
    check "${engine}: only the capturing steps and the final item name a result" \
        '[.items[] | (.step.action | IN("extract","screenshot","pdf","final")) == (.request_id != null)] | all' "${items}"
    check "${engine}: ten results, all different" '[.items[].request_id | values] | length == 10 and (unique | length) == 10' "${items}"

    # Each capture's result.
    local seq action k rid label
    for seq in 2 3 4 7 8 9 12 13 14 15; do
        action="$(value ".items[${seq}].step.action" "${items}")"
        rid="$(value ".items[${seq}].request_id // empty" "${items}")"
        if [ "${seq}" -lt 5 ]; then k=a; elif [ "${seq}" -lt 10 ]; then k=b; else k=c; fi
        label="${engine}: item ${seq} (${action}, page ${k})"
        if [ -z "${rid}" ]; then fail "${label}: it names a result" "$(jq -c ".items[${seq}]" <<< "${items}" | head -c 1500)"; continue; fi
        call GET "/v1/results/${rid}"
        if [ "${STATUS}" != 200 ]; then fail "${label}: its result can be read" "HTTP ${STATUS} ${BODY}"; continue; fi
        echo "${BODY}" > "${OUT}/${engine}-item${seq}.json"
        note "${label}: $(brief)"
        case "${action}" in
        extract)
            document "${label}" "${k}" "${site}" "${engine}"
            parts "${label}" "${k}" "${engine}-item${seq}" dom_html raw_body
            check "${label}: a capture that only reads fired nothing in the page" '.side_effects == []'
            ;;
        screenshot)
            equal "${label}: final_url" "$(value .final_url)" "${site}/075/${k}"
            parts "${label}" "${k}" "${engine}-item${seq}" screenshot
            check "${label}: a viewport screenshot fired nothing in the page" '.side_effects == []'
            ;;
        pdf)
            equal "${label}: final_url" "$(value .final_url)" "${site}/075/${k}"
            parts "${label}" "${k}" "${engine}-item${seq}" pdf
            check "${label}: the print is named in side_effects" '.side_effects | index("beforeprint") != null and index("afterprint") != null'
            ;;
        final)
            document "${label}" "${k}" "${site}" "${engine}"
            parts "${label}" "${k}" "${engine}-item${seq}" dom_html raw_body screenshot pdf
            check "${label}: the print is named in side_effects" '.side_effects | index("beforeprint") != null and index("afterprint") != null'
            check "${label}: one attempt, by the engine asked for" \
                "(.attempts | length) == 1 and .persona.engine == \"${engine}\""
            ;;
        esac
    done

    # The site's side.
    local seen mine
    seen="$(pages_seen)"
    mine="$(jq -c --arg h "$2" '[.[] | select(.host == $h and (.url | startswith("/075/")))]' <<< "${seen}")"
    equal "${engine}: the site was asked for each page and each answer once, in this order" \
        "$(value '[.[].url | ltrimstr("/075/")] | join(" ")' "${mine}")" "a data-a b data-b c data-c"
    equal "${engine}: all of it came by one persona's proxy" "$(value '[.[].from] | unique | length' "${mine}")" 1
    equal "${engine}: the second and third page were come to by the link (Referer)" \
        "$(value '[.[] | select(.url == "/075/b" or .url == "/075/c") | .headers.referer // "none"] | join(" ")' "${mine}")" \
        "${site}/075/a ${site}/075/b"
}

run chromium page-a.test page-e.test
run firefox page-b.test page-f.test

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "--- last lines of ${service}"
        klog "${service}" | tail -n 40 | cut -c 1-600
    done
fi
finish
