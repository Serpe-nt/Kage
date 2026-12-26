#!/usr/bin/env bash
# try: timeout_ms 15 s against pages that load in 13 s, 16 s and never (the document, or only its picture), with screenshot and PDF; as fetches and flows, both engines
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

PNG=iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==
SUMMARY='{outcome, reason, status, attempt_ms: [.attempts[]?.total_ms], waited_ms: .pacing.waited_ms, artifacts: (.artifacts // {} | keys), missing, capture_notes, dom_chars: (.dom_html // "" | length)}'

last_logs() {
    [ -f "${OUT}/.failed" ] || return 0
    for service in kage browser-chromium browser-firefox; do
        echo "---- the last lines of ${service}"
        klog "${service}" | tail -n 30 | cut -c 1-600
    done
}
under() { awk -v a="$1" -v b="$2" 'BEGIN { print (a <= b) ? "yes" : "no: " a " s" }'; }
over() { awk -v a="$1" -v b="$2" 'BEGIN { print (a >= b) ? "yes" : "no: " a " s" }'; }

# program <path> <marker> <delay_ms|never>: the document itself is late.
program() {
    local when="\"delay_ms\":$3"
    [ "$3" != never ] || when='"never":true'
    page "{\"path\":\"$1\",\"body\":\"<html><head><title>$2</title></head><body><h1>$2</h1><p>A page with some words on it.</p></body></html>\",${when}}" || exit 3
}
# pictured <path> <marker> <delay_ms|never>: the document comes at once, its picture (so its load) late.
pictured() {
    local when="\"delay_ms\":$3"
    [ "$3" != never ] || when='"never":true'
    page "{\"path\":\"$1\",\"body\":\"<html><head><title>$2</title></head><body><h1>$2</h1><p>A page with a picture.</p><img src='$1.png' alt='' width='40' height='40'></body></html>\"}" || exit 3
    page "{\"path\":\"$1.png\",\"headers\":{\"content-type\":\"image/png\",\"cache-control\":\"max-age=600\"},\"base64\":true,\"body\":\"${PNG}\",${when}}" || exit 3
}

# stream <what> <kind> <artifact id> <marker>: the artifact can be read and is what its kind says.
stream() {
    local file meta code size magic good=no
    file="$(mktemp)"
    meta="$(curl --silent --max-time 30 --output "${file}" --write-out '%{http_code} %{content_type}' --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$3")" || true
    code="${meta%% *}"
    size="$(stat -c %s "${file}")"
    magic="$(head -c 4 "${file}" | od -An -tx1 | tr -d ' \n')"
    case "$2" in
    pdf) [ "${magic}" = 25504446 ] && good=yes ;;
    screenshot) case "${magic}" in 89504e47 | 52494646 | ffd8ff*) good=yes ;; esac ;;
    dom_html) grep --quiet --fixed-strings "$4" "${file}" && good=yes ;;
    *) good=yes ;;
    esac
    rm -f "${file}"
    equal "$1: the kept $2 can be fetched and is one" "${code} ${good} $([ "${size}" -gt 0 ] && echo filled || echo empty)" "200 yes filled"
    [ "${code} ${good}" = "200 yes" ] || note "content type ${meta#* }, ${size} bytes, first bytes ${magic}"
}
# stream_all <what> <marker> <result json>
stream_all() {
    local kind id
    while read -r kind id; do
        [ -z "${kind}" ] || stream "$1" "${kind}" "${id}" "$2"
    done < <(jq -r '.artifacts // {} | to_entries[] | "\(.key) \(.value)"' <<< "$3" | tr -d '\r')
}

# ask <host> <path>: a level 2 fetch in the engine's session, against 15 s.
ask() {
    fetch "http://$1:8091$2" 2 "\"session_id\":\"${SESSION}\",\"timeout_ms\":15000,\"max_retries\":0,\"wait\":{\"until\":\"load\"},\"include\":[\"dom\",\"screenshot\",\"pdf\"]"
}
# free <what> <host> <path>: the same persona takes the next page at once, on the same site.
free() {
    ask "$2" "$3"
    check "$1: the persona is free: the next page of the session is ok, by the same persona" \
        ".outcome == \"ok\" and .persona.id == \"${PERSONA}\""
    equal "$1: and it did not wait for the page before (answer within 45 s)" "$(under "${TOOK}" 45)" yes
    equal "$1: the site was asked for that next page once" "$(asked "$3")" 1
    note "next page: took ${TOOK} s; $(jq -c "${SUMMARY}" <<< "${BODY}")"
}

# whole <what> <host> <path> <marker> [pic]: loads in 13 s, all three parts are there.
whole() {
    local result id kept
    ask "$2" "$3"
    result="${BODY}"
    note "$1: took ${TOOK} s; $(jq -c "${SUMMARY}" <<< "${result}")"
    expect 200 "$1: answered"
    check "$1: ok, in one attempt, with the page's own document" \
        ".outcome == \"ok\" and (.attempts | length) == 1 and (.dom_html // \"\" | contains(\"$4\"))"
    check "$1: screenshot, PDF and document are all kept" '.artifacts | has("dom_html") and has("screenshot") and has("pdf")'
    equal "$1: the page was really slow (13 s or more)" "$(over "${TOOK}" 13)" yes
    equal "$1: within 15 s plus the margin of 30 s and the persona's own time (60 s)" "$(under "${TOOK}" 60)" yes
    equal "$1: the site was asked for the page once" "$(asked "$3")" 1
    [ -z "${5:-}" ] || note "$1: the picture was asked for $(asked "$3.png") time(s)"
    stream_all "$1" "$4" "${result}"
    id="$(jq -r '.id // empty' <<< "${result}")"
    kept="$(jq -cS '[.outcome, .artifacts]' <<< "${result}")"
    call GET "/v1/results/${id}"
    equal "$1: the stored result says the same and names the same artifacts" "$(jq -cS '[.outcome, .artifacts]' <<< "${BODY}")" "${kept}"
}

# late <what> <host> <path> <marker> <doc|pic>: loads in 16 s or never.
late() {
    local result watched="$3" id kept
    [ "$5" = doc ] || watched="$3.png"
    ask "$2" "$3"
    result="${BODY}"
    note "$1: took ${TOOK} s; $(jq -c "${SUMMARY}" <<< "${result}")"
    if [ "$(asked "${watched}")" -eq 0 ]; then
        not_met "$1: the site was never asked for ${watched}, so nothing was held"
        return
    fi
    expect 200 "$1: answered"
    check "$1: timeout, in one attempt" '.outcome == "timeout" and (.attempts | length) == 1'
    check "$1: the attempt was neither given up before 14 s nor lasted over 45 s (15 + the margin of 30)" \
        '.attempts[0].total_ms >= 14000 and .attempts[0].total_ms <= 45000'
    equal "$1: the whole call is bounded (60 s)" "$(under "${TOOK}" 60)" yes
    equal "$1: the site was asked for the page once" "$(asked "$3")" 1
    if [ "$5" = pic ]; then
        note "$1: the picture was asked for $(asked "${watched}") time(s)"
        check "$1: the document that had arrived is kept" \
            "(.dom_html // \"\" | contains(\"$4\")) or (.artifacts | has(\"dom_html\"))"
    else
        check "$1: of a page that did not come in time nothing is reported: no document, no artifact" \
            '(.dom_html // "") == "" and (.artifacts // {} | length) == 0'
    fi
    stream_all "$1" "$4" "${result}"
    id="$(jq -r '.id // empty' <<< "${result}")"
    kept="$(jq -cS '[.outcome, .artifacts]' <<< "${result}")"
    call GET "/v1/results/${id}"
    equal "$1: the stored result says the same and names the same artifacts" "$(jq -cS '[.outcome, .artifacts]' <<< "${BODY}")" "${kept}"
}

# flow_run <host> <path> <goto timeout_ms or null> <flow timeout_ms>: leaves JOB, ITEMS, ENDED and SPENT.
flow_run() {
    local body begun="${SECONDS}"
    body="$(jq -nc --arg s "${SESSION}" --arg u "http://$1:8091$2" --argjson step "$3" --argjson whole "$4" \
        '{type: "flow", level: 2, session_id: $s, max_retries: 0, timeout_ms: $whole, include: ["dom", "screenshot", "pdf"],
          actions: [({action: "goto", url: $u} + (if $step == null then {} else {timeout_ms: $step} end)), {action: "screenshot"}, {action: "pdf"}]}')"
    ITEMS='{}' ENDED='{}' SPENT=0
    job "${body}"
    [ -n "${JOB}" ] || { fail "a flow is accepted" "HTTP ${STATUS} ${BODY}"; return 1; }
    job_end "${JOB}" 180
    ENDED="${BODY}"
    SPENT=$((SECONDS - begun))
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    note "job after ${SPENT} s: $(jq -c '{state, error, items}' <<< "${ENDED}")"
    note "items: $(jq -c '[.items[] | {action: .step.action, ok: .step.ok, ms: .step.duration_ms, error: (.step.error // .error), outcome, artifacts: (.result.artifacts // {} | keys), missing: .result.missing, notes: .result.capture_notes}]' <<< "${ITEMS}")"
}
# part <action>: the result of that item of the last flow.
part() { jq -c --arg a "$1" '[.items[] | select(.step.action == $a) | .result // {}][0] // {}' <<< "${ITEMS}"; }
# every_part <what> <marker>: what any item lists can be fetched.
every_part() {
    local action
    for action in screenshot pdf final; do stream_all "$1 (${action})" "$2" "$(part "${action}")"; done
}
flow_whole() { # <what> <host> <path> <marker> [pic]
    flow_run "$2" "$3" 15000 120000 || return
    check "$1: the flow succeeded, every step of it" '.state == "succeeded"' "${ENDED}"
    check "$1: goto, screenshot and pdf are ok" '[.items[] | select(.step.action != "final") | .step.ok] == [true, true, true]' "${ITEMS}"
    check "$1: the screenshot step kept a screenshot" '.artifacts | has("screenshot")' "$(part screenshot)"
    check "$1: the pdf step kept a PDF" '.artifacts | has("pdf")' "$(part pdf)"
    check "$1: the last page kept its document, screenshot and PDF" '.artifacts | has("dom_html") and has("screenshot") and has("pdf")' "$(part final)"
    equal "$1: the site was asked for the page once" "$(asked "$3")" 1
    [ -z "${5:-}" ] || note "$1: the picture was asked for $(asked "$3.png") time(s)"
    every_part "$1" "$4"
}
flow_late() { # <what> <host> <path> <marker> <doc|pic> <goto timeout_ms|null> <flow timeout_ms>
    local watched="$3"
    [ "$5" = doc ] || watched="$3.png"
    flow_run "$2" "$3" "$6" "$7" || return
    if [ "$(asked "${watched}")" -eq 0 ]; then
        not_met "$1: the site was never asked for ${watched}, so nothing was held"
        return
    fi
    check "$1: the job ended as not succeeded" '.state == "failed" or .state == "partial"' "${ENDED}"
    check "$1: goto failed with a timeout" '.items[0].step.ok == false and (.items[0].step.error // "" | startswith("timeout"))' "${ITEMS}"
    check "$1: the steps after it did not run" '[.items[1, 2].step.ok] == [null, null]' "${ITEMS}"
    equal "$1: the job is bounded (75 s)" "$([ "${SPENT}" -le 75 ] && echo yes || echo "no: ${SPENT} s")" yes
    equal "$1: the site was asked for the page once" "$(asked "$3")" 1
    if [ "$5" = pic ]; then
        note "$1: the picture was asked for $(asked "${watched}") time(s)"
        check "$1: the document the flow ended on is kept" '.artifacts | has("dom_html")' "$(part final)"
    else
        check "$1: of a page that did not come in time no document is kept" '.artifacts // {} | has("dom_html") | not' "$(part final)"
    fi
    every_part "$1" "$4"
}

up || exit 3
must ready 180

echo "==> the ordinary case first"
program /r/ok retries-ok-mark 0
fetch "${PAGES}/r/ok" 2 '"timeout_ms":15000,"wait":{"until":"load"},"include":["dom","screenshot","pdf"]'
must check "a quick page is ok, with screenshot and PDF" '.outcome == "ok" and (.artifacts | has("screenshot") and has("pdf"))'

echo "==> never, with the default retries: three attempts, bounded"
program /r/never retries-never never
fetch "${PAGES}/r/never" 2 '"timeout_ms":15000,"wait":{"until":"load"},"include":["dom","screenshot","pdf"]'
note "took ${TOOK} s; $(jq -c "${SUMMARY}" <<< "${BODY}")"
expect 200 "retries: answered within the wall time, not carried on as a job"
check "retries: timeout after three attempts" '.outcome == "timeout" and (.attempts | length) == 3'
check "retries: no attempt ended before 14 s or lasted over 45 s" '[.attempts[].total_ms | . >= 14000 and . <= 45000] | all'
equal "retries: the whole call is bounded (170 s)" "$(under "${TOOK}" 170)" yes
equal "retries: the site was asked three times" "$(asked /r/never)" 3

for engine in chromium firefox; do
    echo "==> ${engine}: a session, and the ordinary case"
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${engine}\"]}}"
    SESSION="$(value '.id // empty')" PERSONA="$(value '.persona.id // empty')"
    if [ -z "${SESSION}" ]; then fail "${engine}: a session opens" "HTTP ${STATUS} ${BODY}"; continue; fi
    p="/${engine}"
    program "${p}/ok" ordinary-mark 0
    ask page-a.test "${p}/ok"
    if [ "$(value .outcome)" != ok ] || [ "$(jq '.artifacts | has("screenshot") and has("pdf")' <<< "${BODY}")" != true ]; then
        fail "${engine}: the ordinary case: a quick page with screenshot and PDF" "HTTP ${STATUS} $(jq -c "${SUMMARY}" <<< "${BODY}")"
        continue
    fi
    pass "${engine}: the ordinary case: a quick page with screenshot and PDF"

    program "${p}/doc13" doc13-mark 13000
    program "${p}/doc16" doc16-mark 16000
    program "${p}/docnever" docnever-mark never
    pictured "${p}/img13" img13-mark 13000
    pictured "${p}/img16" img16-mark 16000
    pictured "${p}/imgnever" imgnever-mark never

    echo "==> ${engine}: fetches"
    whole "${engine} fetch, document after 13 s" page-a.test "${p}/doc13" doc13-mark
    late "${engine} fetch, document after 16 s" page-a.test "${p}/doc16" doc16-mark doc
    free "${engine} after document 16 s" page-a.test "${p}/ok?after=doc16"
    late "${engine} fetch, document never" page-b.test "${p}/docnever" docnever-mark doc
    free "${engine} after document never" page-b.test "${p}/ok?after=docnever"
    whole "${engine} fetch, picture after 13 s" page-c.test "${p}/img13" img13-mark pic
    late "${engine} fetch, picture after 16 s" page-c.test "${p}/img16" img16-mark pic
    free "${engine} after picture 16 s" page-c.test "${p}/ok?after=img16"
    late "${engine} fetch, picture never" page-d.test "${p}/imgnever" imgnever-mark pic
    free "${engine} after picture never" page-d.test "${p}/ok?after=imgnever"

    program "${p}/f-doc13" f-doc13-mark 13000
    program "${p}/f-doc16" f-doc16-mark 16000
    program "${p}/f-docnever" f-docnever-mark never
    program "${p}/f-budget" f-budget-mark never
    pictured "${p}/f-img13" f-img13-mark 13000
    pictured "${p}/f-img16" f-img16-mark 16000
    pictured "${p}/f-imgnever" f-imgnever-mark never

    echo "==> ${engine}: the same as flows, the goto with 15 s"
    flow_whole "${engine} flow, document after 13 s" page-e.test "${p}/f-doc13" f-doc13-mark
    flow_late "${engine} flow, document after 16 s" page-e.test "${p}/f-doc16" f-doc16-mark doc 15000 120000
    free "${engine} after flow document 16 s" page-e.test "${p}/ok?after=f-doc16"
    flow_late "${engine} flow, document never" page-f.test "${p}/f-docnever" f-docnever-mark doc 15000 120000
    free "${engine} after flow document never" page-f.test "${p}/ok?after=f-docnever"
    flow_whole "${engine} flow, picture after 13 s" page-a.test "${p}/f-img13" f-img13-mark pic
    flow_late "${engine} flow, picture after 16 s" page-b.test "${p}/f-img16" f-img16-mark pic 15000 120000
    free "${engine} after flow picture 16 s" page-b.test "${p}/ok?after=f-img16"
    flow_late "${engine} flow, picture never" page-c.test "${p}/f-imgnever" f-imgnever-mark pic 15000 120000
    free "${engine} after flow picture never" page-c.test "${p}/ok?after=f-imgnever"
    echo "==> ${engine}: the flow's own timeout_ms of 15 s"
    flow_late "${engine} flow of 15 s, document never" page-d.test "${p}/f-budget" f-budget-mark doc null 15000
    free "${engine} after the flow of 15 s" page-d.test "${p}/ok?after=f-budget"
done

last_logs
finish
