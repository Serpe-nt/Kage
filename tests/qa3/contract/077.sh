#!/usr/bin/env bash
# try: notes on a cut picture, ignored print options and a print not taken, read from a fetch, its stored result, the cache, a job's item and a flow's step
# limit: 30m
# needs: apt:poppler-utils
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

A=http://page-a.test:8091 B=http://page-b.test:8091 C=http://page-c.test:8091
D=http://page-d.test:8091 E=http://page-e.test:8091 F=http://page-f.test:8091
OTHER=http://other.qa.test:8091

PNG_FULL='{"full_page":true,"format":"png"}'
PAPER='{"format":"letter","landscape":true,"print_background":false}'

# --- the pages --------------------------------------------------------------

TALL='<!doctype html><html lang="en"><head><meta charset="utf-8"><title>A tall page</title></head><body style="margin:0"><div style="height:40000px;position:relative;overflow:hidden"><h1 style="margin:0">A tall page</h1><p>It has a few words at its top, then a long empty run, and one line near its end.</p><p style="position:absolute;top:39900px">The end of the tall page.</p></div></body></html>'
SHORT='<!doctype html><html lang="en"><head><meta charset="utf-8"><title>A short page</title></head><body><h1>A short page</h1><p>It has a few words and ends soon after them. Nothing of it is long.</p></body></html>'

serve_page() { page "$(jq -cn --arg p "$1" --arg b "$2" '{path: $p, body: $b}')" || exit 3; }
# keeper <path>: a page that keeps the print shortcut from the browser, and tells the site that it did.
keeper() {
    local script='addEventListener("keydown",(e)=>{if((e.ctrlKey||e.metaKey)&&e.key==="p"){e.preventDefault();fetch("HEARD")}},true)'
    serve_page "$1" "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>No printing</title></head><body><h1>Not to be printed</h1><p>This page keeps the keys that would print it.</p><script>${script/HEARD/$1-heard}</script></body></html>"
}

# --- helpers of this try ----------------------------------------------------

# settle: a fetch that was carried on as a job is waited for.
settle() {
    [ "${STATUS}" = 202 ] || return 0
    local path end=$((SECONDS + 300))
    path="$(value .result)"
    while [ "${STATUS}" = 202 ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; call GET "${path}"; done
}
post() { call POST /v1/fetch "$1"; settle; }
# wanted <url> <engine>: the request with the full-page picture and the print of the slice.
wanted() {
    printf '{"url":"%s","level":2,"include":["screenshot","pdf"],"persona":{"engines":["%s"]},"screenshot":%s,"pdf":%s,"cache_ttl_s":600,"timeout_ms":120000,"max_retries":0}' \
        "$1" "$2" "${PNG_FULL}" "${PAPER}"
}
shape() { jq -c '[.capture_notes[] | [.capture, .kind]]' <<< "$1" 2> /dev/null; }
said() { jq -c '{capture_notes, missing}' <<< "$1" 2> /dev/null; }
brief() { jq -c '{outcome, reason, status, cached, persona, artifacts, missing, capture_notes, side_effects, attempts: [.attempts[]? | {outcome, reason}]}' <<< "$1" 2> /dev/null || echo "${1:0:600}"; }

# judge <where> <result> <notes as [[capture,kind]]> <missing> <artifact kinds>
judge() {
    note "$1: $(brief "$2")"
    equal "$1: capture_notes, by capture and kind" "$(shape "$2")" "$3"
    check "$1: every note says why" 'all(.capture_notes[]; (.message | type) == "string" and (.message | length) > 0)' "$2"
    equal "$1: missing" "$(jq -c '[.missing[] | {what, reason}]' <<< "$2" 2> /dev/null)" "$4"
    equal "$1: the artifacts beside them" "$(jq -c '.artifacts | keys' <<< "$2" 2> /dev/null)" "$5"
}
# alike <where> <first result> <this result> <captures, a regex>: another visit,
# the same words. Another persona may have another screen: then but for numbers.
alike() {
    local pick='[.capture_notes[] | select(.capture | test($c))]' first this
    if [ "$(jq -r '.persona.id' <<< "$2")" != "$(jq -r '.persona.id' <<< "$3")" ]; then
        note "$1: another persona than the fetch's: numbers in the words are not compared"
        pick="${pick} | map(.message |= gsub(\"[0-9]+\"; \"N\"))"
    fi
    first="$(jq -cS --arg c "$4" "${pick}" <<< "$2" 2> /dev/null)"
    this="$(jq -cS --arg c "$4" "${pick}" <<< "$3" 2> /dev/null)"
    equal "$1: the same words as the fetch's" "${this}" "${first}"
}

# download <artifact id> <file>: leaves CTYPE.
download() {
    CTYPE=''
    curl --silent --max-time 180 --header "Authorization: Bearer $(client)" --dump-header "$2.head" --output "$2" "$(base)/v1/artifacts/$1" || true
    CTYPE="$(tr -d '\r' < "$2.head" 2> /dev/null | awk 'tolower($1) == "content-type:" { print $2 }')"
    rm -f "$2.head"
}
# dims <file>: leaves PKIND, PW, PH (PNG and WebP).
dims() {
    local b
    read -r -a b <<< "$(od -An -v -tu1 -N32 "$1" 2> /dev/null | tr '\n' ' ')"
    PKIND=other PW=0 PH=0
    if [ "${b[1]:-0}" = 80 ] && [ "${b[2]:-0}" = 78 ] && [ "${b[3]:-0}" = 71 ]; then
        PKIND=png
        PW=$(((b[16] << 24) | (b[17] << 16) | (b[18] << 8) | b[19]))
        PH=$(((b[20] << 24) | (b[21] << 16) | (b[22] << 8) | b[23]))
    elif [ "${b[0]:-0}" = 82 ] && [ "${b[8]:-0}" = 87 ] && [ "${b[9]:-0}" = 69 ]; then
        PKIND=webp
        case "${b[15]:-0}" in
        32) PW=$(((b[26] | (b[27] << 8)) & 16383)) PH=$(((b[28] | (b[29] << 8)) & 16383)) ;;
        88) PW=$(((b[24] | (b[25] << 8) | (b[26] << 16)) + 1)) PH=$(((b[27] | (b[28] << 8) | (b[29] << 16)) + 1)) ;;
        76)
            local v=$((b[21] | (b[22] << 8) | (b[23] << 16) | (b[24] << 24)))
            PW=$(((v & 16383) + 1)) PH=$((((v >> 14) & 16383) + 1))
            ;;
        esac
    fi
}
# picture_of <where> <result> <engine>: the file bears out the note.
picture_of() {
    local id file="${OUT}/picture.bin"
    id="$(jq -r '.artifacts.screenshot // empty' <<< "$2")"
    [ -n "${id}" ] || return 0
    download "${id}" "${file}"
    dims "${file}"
    note "$1: the picture is ${CTYPE}, ${PKIND} ${PW} x ${PH}, $(wc -c < "${file}") bytes"
    if [ "$3" = firefox ]; then
        equal "$1: the cut picture holds the first part, within what Firefox draws" \
            "$([ "${PH}" -gt 0 ] && [ "${PH}" -lt 40000 ] && [ "${PH}" -le 32767 ] && [ "${PW}" -le 32767 ] && [ $((PW * PH)) -le 48000000 ] && echo yes || echo "${PW}x${PH}")" yes
    else
        equal "$1: Chrome's picture, which has no note, holds the whole page" "$([ "${PH}" -ge 40000 ] && echo yes || echo "${PW}x${PH}")" yes
    fi
    rm -f "${file}"
}
# paper_of <where> <result> <engine>: the file bears out the note on the print.
paper_of() {
    local id file="${OUT}/print.pdf" w h way
    id="$(jq -r '.artifacts.pdf // empty' <<< "$2")"
    [ -n "${id}" ] || return 0
    download "${id}" "${file}"
    read -r w h <<< "$(pdfinfo "${file}" 2> /dev/null | awk '/^Page size:/ { printf "%d %d\n", $3 + 0.5, $5 + 0.5 }')"
    way="$([ "${w:-0}" -gt "${h:-0}" ] && echo landscape || echo upright)"
    note "$1: the PDF is ${w:-?} x ${h:-?} pt"
    if [ "$3" = firefox ]; then equal "$1: Firefox printed upright, as its note says" "${way}" upright
    else equal "$1: Chrome printed landscape, as asked" "${way}" landscape; fi
    rm -f "${file}"
}
items_of() { call GET "/v1/jobs/$1/items"; ITEMS="${BODY}"; }
# item_stored <where> <item>: GET /v1/results/{id} of a job's item says what the item says.
item_stored() {
    local id item
    id="$(jq -r '.request_id // empty' <<< "$2")"
    item="$(jq -c '.result' <<< "$2")"
    if [ -z "${id}" ]; then fail "$1: the item names its stored result" "$2"; return 0; fi
    call GET "/v1/results/${id}"
    equal "$1: GET /v1/results/{id} says the same notes and missing as the item" "$(said "${BODY}")" "$(said "${item}")"
}
logs_if_failed() {
    [ "${_failed}" -gt 0 ] || return 0
    local one
    for one in kage browser-firefox browser-chromium; do
        echo "--- ${one}, last lines"
        klog "${one}" | tail -n 30 | cut -c 1-600
    done
}

# --- the ordinary case, and nothing to say ----------------------------------

echo "==> a short page: nothing is cut, nothing ignored"
for engine in firefox chromium; do
    serve_page "/short-${engine}" "${SHORT}"
    pdf='{"format":"letter"}'
    if [ "${engine}" = chromium ]; then pdf="${PAPER}"; fi
    post "{\"url\":\"${OTHER}/short-${engine}\",\"level\":2,\"include\":[\"screenshot\",\"pdf\"],\"persona\":{\"engines\":[\"${engine}\"]},\"screenshot\":${PNG_FULL},\"pdf\":${pdf},\"timeout_ms\":90000}"
    answer="${BODY}"
    must check "short ${engine}: the page, a picture and a print are had" '.outcome == "ok" and (.artifacts | keys) == ["pdf", "screenshot"]' "${answer}"
    note "short ${engine}: claimed OS $(value .persona.claimed_os "${answer}"), pdf asked ${pdf}"
    # Firefox, asked for the paper it prints on (claimed Windows or macOS), upright, with backgrounds: spec 10.3 gives no note.
    if [ "${engine}" = chromium ] || [ "$(value .persona.claimed_os "${answer}")" != linux ]; then
        judge "short ${engine}" "${answer}" '[]' '[]' '["pdf","screenshot"]'
    else
        skip "short firefox: a persona claiming linux has its paper by its country"
    fi
done

# --- the tall page, in the four ways ----------------------------------------

# tall <engine> <site of the fetch> <site of the batch> <site of the flow> <notes> <notes of the picture> <notes of the print>
tall() {
    local engine="$1" one="$2" two="$3" three="$4" notes="$5" shot_notes="$6" pdf_notes="$7"
    local both='["pdf","screenshot"]' request first first_id hit hit_id item fresh kept step final

    echo "==> ${engine}: a tall page, as a fetch"
    serve_page "/tall-${engine}" "${TALL}"
    serve_page "/tall-${engine}-job" "${TALL}"
    serve_page "/tall-${engine}-flow" "${TALL}"
    request="$(wanted "${one}/tall-${engine}" "${engine}")"
    post "${request}"
    first="${BODY}"
    first_id="$(value .id "${first}")"
    expect 200 "${engine} fetch: answered"
    check "${engine} fetch: the page was had" '.outcome == "ok" and .status == 200 and .cached == false' "${first}"
    if [ "${HELD}" != true ]; then note "${engine}: the rest of this part needs the fetch"; return 0; fi
    judge "${engine} fetch" "${first}" "${notes}" '[]' "${both}"
    picture_of "${engine} fetch" "${first}" "${engine}"
    paper_of "${engine} fetch" "${first}" "${engine}"

    call GET "/v1/results/${first_id}"
    equal "${engine} stored result: the same notes and missing" "$(said "${BODY}")" "$(said "${first}")"

    echo "==> ${engine}: the same again, from the cache"
    if [ "$(jq -c .missing <<< "${first}")" != '[]' ]; then
        not_met "${engine}: a result that lacks a part is not kept, so there is no cache hit to read"
    else
        post "${request}"
        hit="${BODY}"
        hit_id="$(value .id "${hit}")"
        check "${engine} cache hit: it is one" '.cached == true and .attempts == []' "${hit}"
        equal "${engine} cache hit: the site was asked once" "$(asked "/tall-${engine}")" 1
        equal "${engine} cache hit: the same notes and missing, word for word" "$(said "${hit}")" "$(said "${first}")"
        equal "${engine} cache hit: the same parts beside them" "$(jq -c '.artifacts | keys' <<< "${hit}")" "${both}"
        call GET "/v1/results/${hit_id}"
        equal "${engine} cache hit, read again by its id: the same" "$(said "${BODY}")" "$(said "${first}")"
    fi

    echo "==> ${engine}: a batch: one item visited, one from the cache"
    job "{\"type\":\"batch\",\"items\":[$(wanted "${two}/tall-${engine}-job" "${engine}"),${request}]}"
    if [ -z "${JOB}" ]; then
        fail "${engine} batch: accepted" "HTTP ${STATUS} ${BODY}"
    else
        job_end "${JOB}" 420
        check "${engine} batch: succeeded" '.state == "succeeded"'
        items_of "${JOB}"
        fresh="$(jq -c --arg u "${two}/tall-${engine}-job" '.items[] | select(.url == $u)' <<< "${ITEMS}")"
        kept="$(jq -c --arg u "${one}/tall-${engine}" '.items[] | select(.url == $u)' <<< "${ITEMS}")"
        item="$(jq -c '.result' <<< "${fresh}")"
        judge "${engine} batch item" "${item}" "${notes}" '[]' "${both}"
        alike "${engine} batch item" "${first}" "${item}" '.'
        item_stored "${engine} batch item" "${fresh}"
        item="$(jq -c '.result' <<< "${kept}")"
        check "${engine} batch item from the cache: it is one" '.cached == true' "${item}"
        equal "${engine} batch item from the cache: the same notes and missing" "$(said "${item}")" "$(said "${first}")"
        item_stored "${engine} batch item from the cache" "${kept}"
        equal "${engine} batch: the fetched page was still asked for once" "$(asked "/tall-${engine}")" 1
    fi

    echo "==> ${engine}: a flow with a screenshot step and a pdf step"
    job "{\"type\":\"flow\",\"level\":2,\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"screenshot\",\"pdf\"],\"screenshot\":${PNG_FULL},\"pdf\":${PAPER},\"timeout_ms\":300000,\"max_retries\":0,\"actions\":[{\"action\":\"goto\",\"url\":\"${three}/tall-${engine}-flow\",\"timeout_ms\":60000},{\"action\":\"screenshot\",\"options\":${PNG_FULL},\"timeout_ms\":90000},{\"action\":\"pdf\",\"options\":${PAPER},\"timeout_ms\":90000}]}"
    if [ -z "${JOB}" ]; then
        fail "${engine} flow: accepted" "HTTP ${STATUS} ${BODY}"
        return 0
    fi
    job_end "${JOB}" 420
    check "${engine} flow: succeeded" '.state == "succeeded"'
    items_of "${JOB}"
    note "${engine} flow: steps $(jq -c '[.items[] | [.step.action, .step.ok, .step.error]]' <<< "${ITEMS}")"
    step="$(jq -c '.items[] | select(.step.action == "screenshot")' <<< "${ITEMS}")"
    item="$(jq -c '.result' <<< "${step}")"
    judge "${engine} flow's screenshot step" "${item}" "${shot_notes}" '[]' '["screenshot"]'
    alike "${engine} flow's screenshot step" "${first}" "${item}" '^screenshot$'
    item_stored "${engine} flow's screenshot step" "${step}"
    step="$(jq -c '.items[] | select(.step.action == "pdf")' <<< "${ITEMS}")"
    item="$(jq -c '.result' <<< "${step}")"
    judge "${engine} flow's pdf step" "${item}" "${pdf_notes}" '[]' '["pdf"]'
    alike "${engine} flow's pdf step" "${first}" "${item}" '^pdf$'
    item_stored "${engine} flow's pdf step" "${step}"
    final="$(jq -c '.items[] | select(.step.action == "final")' <<< "${ITEMS}")"
    item="$(jq -c '.result' <<< "${final}")"
    judge "${engine} flow's last page" "${item}" "${notes}" '[]' "${both}"
    alike "${engine} flow's last page" "${first}" "${item}" '.'
    item_stored "${engine} flow's last page" "${final}"
}

tall firefox "${A}" "${C}" "${E}" '[["screenshot","cut"],["pdf","options_ignored"]]' '[["screenshot","cut"]]' '[["pdf","options_ignored"]]'
tall chromium "${B}" "${D}" "${F}" '[]' '[]' '[]'

# --- a print that is not taken: notes and missing side by side --------------

echo "==> firefox: a page that keeps the print shortcut: fetch, again, a batch item, a flow's last page"
keeper /keeper
keeper /keeper-job
keeper /keeper-flow
NONE='[["pdf","not_taken"]]'
LACKS='[{"what":"pdf","reason":"print_unavailable"}]'
keeping() {
    printf '{"url":"%s","level":2,"include":["dom","pdf"],"persona":{"engines":["firefox"]},"pdf":%s,"cache_ttl_s":600,"timeout_ms":90000,"max_retries":0}' "$1" "${PAPER}"
}
post "$(keeping "${PAGES}/keeper")"
first="${BODY}"
first_id="$(value .id "${first}")"
check "keeper fetch: the page was had" '.outcome == "ok" and .status == 200' "${first}"
note "keeper fetch: the page heard the shortcut $(asked /keeper-heard) time(s)"
if [ "$(value '.artifacts.pdf // empty' "${first}")" != '' ] && [ "$(asked /keeper-heard)" = 0 ]; then
    not_met "keeper fetch: the page never heard the print shortcut, so it kept nothing from the browser"
else
    judge "keeper fetch" "${first}" "${NONE}" "${LACKS}" '["dom_html"]'
    call GET "/v1/results/${first_id}"
    equal "keeper stored result: the same notes and missing" "$(said "${BODY}")" "$(said "${first}")"

    post "$(keeping "${PAGES}/keeper")"
    second="${BODY}"
    check "keeper again: a result that lacks its print is not served from the cache" '.cached == false' "${second}"
    equal "keeper again: the site was asked a second time" "$(asked /keeper)" 2
    judge "keeper again" "${second}" "${NONE}" "${LACKS}" '["dom_html"]'
    alike "keeper again" "${first}" "${second}" '.'

    job "{\"type\":\"batch\",\"items\":[$(keeping "${PAGES}/keeper-job")]}"
    if [ -z "${JOB}" ]; then
        fail "keeper batch: accepted" "HTTP ${STATUS} ${BODY}"
    else
        job_end "${JOB}" 300
        items_of "${JOB}"
        one_item="$(jq -c '.items[0]' <<< "${ITEMS}")"
        item="$(jq -c '.result' <<< "${one_item}")"
        judge "keeper batch item" "${item}" "${NONE}" "${LACKS}" '["dom_html"]'
        alike "keeper batch item" "${first}" "${item}" '.'
        item_stored "keeper batch item" "${one_item}"
    fi

    # The click gives the page the keyboard.
    job "{\"type\":\"flow\",\"level\":2,\"persona\":{\"engines\":[\"firefox\"]},\"include\":[\"dom\",\"pdf\"],\"pdf\":${PAPER},\"timeout_ms\":180000,\"max_retries\":0,\"actions\":[{\"action\":\"goto\",\"url\":\"${PAGES}/keeper-flow\"},{\"action\":\"click\",\"selector\":\"h1\"}]}"
    if [ -z "${JOB}" ]; then
        fail "keeper flow: accepted" "HTTP ${STATUS} ${BODY}"
    else
        job_end "${JOB}" 300
        check "keeper flow: succeeded though its last page has no PDF" '.state == "succeeded"'
        items_of "${JOB}"
        final="$(jq -c '.items[] | select(.step.action == "final")' <<< "${ITEMS}")"
        item="$(jq -c '.result' <<< "${final}")"
        if [ "$(value '.artifacts.pdf // empty' "${item}")" != '' ] && [ "$(asked /keeper-flow-heard)" = 0 ]; then
            not_met "keeper flow: the page never heard the print shortcut"
        else
            judge "keeper flow's last page" "${item}" "${NONE}" "${LACKS}" '["dom_html"]'
            alike "keeper flow's last page" "${first}" "${item}" '.'
            item_stored "keeper flow's last page" "${final}"
        fi
    fi
fi

# --- the picture in the format nobody names, last: it may cost a browser ----

# default_picture <engine> <url>
default_request() {
    printf '{"url":"%s","level":2,"include":["screenshot"],"persona":{"engines":["%s"]},"screenshot":{"full_page":true},"timeout_ms":120000,"max_retries":0}' "$2" "$1"
}
echo "==> the tall page with a full-page screenshot and no format named (WebP unless said)"
for engine in firefox chromium; do
    serve_page "/default-short-${engine}" "${SHORT}"
    serve_page "/default-tall-${engine}" "${TALL}"
    post "$(default_request "${engine}" "${OTHER}/default-short-${engine}")"
    check "default format, short ${engine}: a picture, and nothing to say" '.outcome == "ok" and .artifacts.screenshot != null and .capture_notes == [] and .missing == []'
    post "$(default_request "${engine}" "${OTHER}/default-tall-${engine}")"
    answer="${BODY}"
    note "default format, tall ${engine}: $(brief "${answer}")"
    check "default format, tall ${engine}: the page was had" '.outcome == "ok" and .status == 200' "${answer}"
    check "default format, tall ${engine}: a picture, or missing and a note that say there is none" \
        '(.artifacts.screenshot != null) or (any(.missing[]; .what == "screenshot") and any(.capture_notes[]; .capture == "screenshot" and .kind == "not_taken"))' "${answer}"
    id="$(value '.artifacts.screenshot // empty' "${answer}")"
    [ -n "${id}" ] || continue
    download "${id}" "${OUT}/picture.bin"
    dims "${OUT}/picture.bin"
    note "default format, tall ${engine}: ${CTYPE}, ${PKIND} ${PW} x ${PH}, $(wc -c < "${OUT}/picture.bin") bytes"
    rm -f "${OUT}/picture.bin"
    if [ "${engine}" = firefox ]; then
        equal "default format, tall firefox: the note says it was cut" "$(shape "${answer}")" '[["screenshot","cut"]]'
    else
        equal "default format, tall chromium: the picture holds the whole page, or a note says it does not" \
            "$([ "${PH}" -ge 40000 ] || [ "$(jq '[.capture_notes[] | select(.capture == "screenshot")] | length' <<< "${answer}")" -gt 0 ] && echo yes || echo "${PW}x${PH} and no note")" yes
    fi
done

logs_if_failed
finish
