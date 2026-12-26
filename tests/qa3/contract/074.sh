#!/usr/bin/env bash
# try: everything asked for of 204, 304, 404, empty 403, redirects, empty 200, text, JSON, image and PDF, at levels 0, 1 and 3; each field against the others
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

SENT="${OUT}/sent"
mkdir -p "${SENT}"
WORK="$(mktemp --directory)"
trap 'rm -rf "${WORK}"' EXIT

# --- the bodies ------------------------------------------------------------

html() { # <title> <heading>
    printf '<!doctype html><html><head><meta charset="utf-8"><title>%s</title></head><body><h1>%s</h1><p>%s</p><p>%s</p></body></html>' \
        "$1" "$2" 'The shop opens at nine in the morning and closes at six, from Monday to Friday, and a little earlier on Saturday.' \
        'On Sunday it stays shut. Orders that came in by then are packed on Monday and leave the house the same afternoon.'
}
html 'An ordinary page' 'Ordinary' > "${SENT}/page"
html 'Nothing lives here' 'Not here' > "${SENT}/missing-page"
html 'At the end of the way' 'Landed' > "${SENT}/redirects"
printf 'A plain note, with Grüße and a <b>tag</b> that is none.\nIts second line.\n' > "${SENT}/text"
printf '{"name":"small","items":[1,2,3],"markup":"<h1>no page</h1>"}' > "${SENT}/json"
base64 --decode <<< 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==' > "${SENT}/image"

# A PDF of one page, its cross-reference table counted as it is written.
pdf="${SENT}/pdf"
stream='BT /F1 18 Tf 20 100 Td (A small report) Tj ET'
objects=(
    '<< /Type /Catalog /Pages 2 0 R >>'
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>'
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>'
    "<< /Length ${#stream} >>"$'\nstream\n'"${stream}"$'\nendstream'
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'
)
printf '%%PDF-1.4\n%%\342\343\317\323\n' > "${pdf}"
offsets=()
for i in "${!objects[@]}"; do
    offsets+=("$(stat --format %s "${pdf}")")
    printf '%d 0 obj\n%s\nendobj\n' "$((i + 1))" "${objects[$i]}" >> "${pdf}"
done
xref="$(stat --format %s "${pdf}")"
{
    printf 'xref\n0 %d\n0000000000 65535 f \n' "$((${#objects[@]} + 1))"
    for offset in "${offsets[@]}"; do printf '%010d 00000 n \n' "${offset}"; done
    printf 'trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n' "$((${#objects[@]} + 1))" "${xref}"
} >> "${pdf}"
cp "${pdf}" "${SENT}/attachment"

# --- the site --------------------------------------------------------------

# route <path> <x-case> <status> <content type, '' for none> <file, '' for empty> [more headers]
route() {
    local body='' extra="${6:-}"
    [ -n "${extra}" ] || extra='{}'
    if [ -n "$5" ]; then body="$(base64 --wrap 0 "$5")"; fi
    page "$(jq --null-input --compact-output --arg path "$1" --arg case "$2" --argjson status "$3" --arg type "$4" \
        --arg body "${body}" --argjson extra "${extra}" \
        '{path: $path, status: $status, body: $body, base64: true,
          headers: ({"x-case": $case} + (if $type == "" then {} else {"content-type": $type} end) + $extra)}')" || exit 3
}

# A site of its own for every answer that is a block, so that no persona is
# still cooling there for the next run of the same engine. Level 0 has its own.
site() { # <run> <case>
    case "$1:$2" in
    l0:*) echo page-a.test ;;
    l1:refused | cr:refused) echo page-b.test ;;
    l1:hollow | cr:hollow) echo page-c.test ;;
    ff:refused) echo page-d.test ;;
    ff:hollow) echo page-e.test ;;
    *) echo page-f.test ;;
    esac
}

program() { # <run> <case>
    local p="/c074/$1/$2" host html_type='text/html; charset=utf-8' none='{"content-length":"0"}'
    host="$(site "$1" "$2")"
    case "$2" in
    page) route "$p" "$2" 200 "${html_type}" "${SENT}/page" ;;
    nocontent) route "$p" "$2" 204 '' '' ;;
    missing-page) route "$p" "$2" 404 "${html_type}" "${SENT}/missing-page" ;;
    notmodified) route "$p" "$2" 304 '' '' '{"etag":"\"n1\""}' ;;
    refused) route "$p" "$2" 403 "${html_type}" '' "${none}" ;;
    redirects)
        route "$p" hop 302 '' '' "{\"location\":\"http://${host}:8091${p}-2\",\"content-length\":\"0\"}"
        route "$p-2" hop 301 '' '' "{\"location\":\"http://${host}:8091${p}-3\",\"content-length\":\"0\"}"
        route "$p-3" hop 307 '' '' "{\"location\":\"http://${host}:8091${p}-end\",\"content-length\":\"0\"}"
        route "$p-end" redirects-end 200 "${html_type}" "${SENT}/redirects"
        ;;
    missing-empty) route "$p" "$2" 404 "${html_type}" '' "${none}" ;;
    text) route "$p" "$2" 200 'text/plain; charset=utf-8' "${SENT}/text" ;;
    hollow) route "$p" "$2" 200 "${html_type}" '' "${none}" ;;
    json) route "$p" "$2" 200 'application/json' "${SENT}/json" ;;
    untyped) route "$p" "$2" 200 '' '' "${none}" ;;
    image) route "$p" "$2" 200 'image/png' "${SENT}/image" ;;
    pdf) route "$p" "$2" 200 'application/pdf' "${SENT}/pdf" ;;
    attachment) route "$p" "$2" 200 'application/pdf' "${SENT}/attachment" '{"content-disposition":"attachment; filename=\"report.pdf\""}' ;;
    esac
}

# The answer, with what is long cut short: what a failed check prints.
brief() {
    jq --compact-output '{outcome, reason, status, final_url, redirects, level, state, block, download, missing, capture_notes,
        artifacts, side_effects, truncated, retry_at,
        dom_html: (if .dom_html == null then null else .dom_html[0:120] end),
        raw_body: (if .raw_body == null then null else .raw_body[0:80] end),
        extract: (if .extract == null then null else {title: .extract.title} end),
        xhr: (if .xhr == null then null else {responses: [.xhr.responses[] | {url, status}], dropped: .xhr.dropped} end),
        console: (if .console == null then null else (.console | length) end),
        headers, persona, attempts}' <<< "${BODY}" 2> /dev/null || head -c 2000 <<< "${BODY}"
}

# --- one fetch and what its answer must say --------------------------------

one() { # <run> <case>
    local run="$1" name="$2" level engine='' host path url who request
    case "${run}" in
    l0) level=0 ;;
    l1) level=1 engine=firefox ;;
    ff) level=3 engine=firefox ;;
    cr) level=3 engine=chromium ;;
    esac
    host="$(site "${run}" "${name}")"
    path="/c074/${run}/${name}"
    url="http://${host}:8091${path}"
    who="level ${level}${engine:+ ${engine}}, ${name}"
    program "${run}" "${name}"
    request="$(jq --null-input --compact-output --arg url "${url}" --argjson level "${level}" --arg engine "${engine}" '
        {url: $url, level: $level, max_retries: 0}
        + (if $level == 3
           then {include: ["dom", "raw", "headers", "extract", "xhr", "screenshot", "pdf", "console"],
                 behavior: {scroll_depth: 0.5, dwell_ms: 2000}, timeout_ms: 30000}
           else {include: ["raw", "headers", "extract"]} end)
        + (if $level > 0 then {persona: {engines: [$engine]}} else {} end)')"

    local failed_before="${_failed}"
    echo "==> ${who}"
    call POST /v1/fetch "${request}"
    printf '%s' "${BODY}" > "${WORK}/answer"
    expect 200 "${who}: the fetch is answered"
    if [ "${STATUS}" != 200 ]; then return; fi
    local short id
    short="$(brief)"
    id="$(value .id)"

    local status=200 outcome=ok reason=null final="${url}" redirects='[]' browser=0 xcase="${name}"
    if [ "${level}" = 3 ]; then browser=1; fi
    case "${name}" in
    nocontent) status=204 ;;
    notmodified) status=304 ;;
    missing-page) status=404 ;;
    missing-empty)
        status=404
        if [ "${browser}" = 1 ]; then outcome=provider_error reason=navigation_failed; fi
        ;;
    refused)
        status=403 outcome=forbidden
        if [ "${browser}" = 1 ]; then outcome=provider_error reason=navigation_failed; fi
        ;;
    hollow) outcome=soft_block ;;
    redirects)
        final="${url}-end" xcase=redirects-end
        redirects="[\"${url}\",\"${url}-2\",\"${url}-3\"]"
        ;;
    attachment) if [ "${browser}" = 1 ]; then reason=download; fi ;;
    pdf)
        # No document says whether a PDF a browser is shown is a page or a file.
        if [ "${browser}" = 1 ]; then
            if [ "$(value .reason)" = download ]; then reason=download; fi
            note "the inline PDF was taken as: reason $(value .reason), download $(value '.download | tostring'), dom_html $(value '.dom_html != null')"
        fi
        ;;
    esac

    equal "${who}: outcome, reason, status" "$(value '"\(.outcome) \(.reason) \(.status)"')" "${outcome} ${reason} ${status}"
    equal "${who}: final_url and redirects" "$(jq --compact-output '[.final_url, .redirects]' <<< "${BODY}")" "[\"${final}\",${redirects}]"
    check "${who}: finished, at the level asked, not truncated, nothing to retry at" \
        ".state == \"finished\" and .level == ${level} and .truncated == false and .retry_at == null" "${short}"
    check "${who}: one attempt, which says what the result says" \
        '(.attempts | length) == 1 and .attempts[0].outcome == .outcome and .attempts[0].status == .status' "${short}"
    if [ "${level}" = 0 ]; then
        check "${who}: no persona, left from the pool" \
            '.persona == null and .attempts[0].persona == null and .attempts[0].engine == null and .attempts[0].exit == "pool"' "${short}"
    else
        check "${who}: a persona of the engine asked" \
            ".persona.engine == \"${engine}\" and .attempts[0].engine == \"${engine}\" and .attempts[0].exit == null" "${short}"
    fi

    case "${outcome}:${name}" in
    soft_block:*)
        if [ "${browser}" = 1 ]; then
            check "${who}: a block that says which" '.block.type == "empty_body" or .block.type == "blank_page"' "${short}"
        else
            check "${who}: a block that says which" '.block.type == "empty_body"' "${short}"
        fi
        ;;
    forbidden:*) check "${who}: a block that says which" '.block.type == "http_403"' "${short}" ;;
    *) check "${who}: no block" '.block == null' "${short}" ;;
    esac

    local asked_parts='["raw_body"]'
    if [ "${browser}" = 1 ]; then asked_parts='["dom_html","raw_body","screenshot","pdf"]'; fi
    check "${who}: missing names only parts asked, each once, with a documented reason" \
        "([.missing[].what] | length == (unique | length)) and all(.missing[];
            (.what as \$w | ${asked_parts} | index(\$w) != null)
            and (.reason as \$r | [\"no_document\",\"unreadable\",\"not_kept\",\"print_unavailable\",\"timeout\",\"download_held\"] | index(\$r) != null))" "${short}"
    if [ "${outcome}" = ok ] || [ "${outcome}" = soft_block ]; then
        check "${who}: every part asked for is there or in missing, never both or neither" \
            "def there(\$p): if \$p == \"dom_html\" then .dom_html != null
                elif \$p == \"raw_body\" then .raw_body != null or .artifacts.raw_body != null
                else .artifacts[\$p] != null end;
             . as \$a | [${asked_parts}[] | . as \$p | (\$a | there(\$p)) != ([\$a.missing[].what] | index(\$p) != null)] | all" "${short}"
    else
        check "${who}: a fetch that failed lists nothing as missing" '.missing == []' "${short}"
    fi
    check "${who}: artifacts are parts that were asked, the document inline and as an artifact or neither" \
        "((.artifacts | keys) - ${asked_parts}) == [] and ((.dom_html != null) == (.artifacts.dom_html != null))" "${short}"
    check "${who}: every capture note agrees with the artifacts and missing" \
        '. as $a | all(.capture_notes[]; .capture as $c | ($c == "screenshot" or $c == "pdf")
            and (if .kind == "not_taken" then $a.artifacts[$c] == null and ([$a.missing[].what] | index($c) != null)
                 else (.kind == "cut" or .kind == "options_ignored") and $a.artifacts[$c] != null end))' "${short}"
    check "${who}: only known side effects" '(.side_effects - ["resize", "beforeprint", "afterprint"]) == []' "${short}"
    if [ "${reason}" = download ]; then
        check "${who}: a saved file, and no page of it" \
            '.download != null and .artifacts.raw_body != null and .dom_html == null and .extract == null
             and ([.missing[] | select(.reason == "no_document") | .what] | sort) == ["dom_html", "pdf", "screenshot"]' "${short}"
        if [ "${name}" = attachment ]; then check "${who}: the file has its name" '.download.file_name == "report.pdf"' "${short}"; fi
    else
        check "${who}: no download" '.download == null' "${short}"
    fi

    # No page came: a 204, and on Chrome a 304 it had kept nothing for.
    if [ "${browser}" = 1 ] && { [ "${name}" = nocontent ] || [ "${run}:${name}" = cr:notmodified ]; }; then
        check "${who}: nothing to read, picture or print, and said so" \
            '.dom_html == null and .artifacts.screenshot == null and .artifacts.pdf == null
             and ([.missing[] | select(.reason == "no_document") | .what] | contains(["dom_html", "pdf", "screenshot"]))' "${short}"
    fi
    # An empty error answer a browser shows its own page for.
    if [ "${outcome}" = provider_error ]; then
        check "${who}: nothing of the browser's own page" \
            '.dom_html == null and (.raw_body // "") == "" and .artifacts.dom_html == null and .artifacts.screenshot == null
             and .artifacts.pdf == null and .extract == null and (.headers // []) == []' "${short}"
    else
        check "${who}: the headers are the answer's" \
            "any(.headers[]?; (.name | ascii_downcase) == \"x-case\" and .value == \"${xcase}\")" "${short}"
    fi

    case "${name}" in
    page | missing-page | redirects)
        check "${who}: what the page says was extracted" '.extract != null' "${short}"
        ;;
    nocontent | refused | hollow | text | json | image | pdf | attachment)
        check "${who}: nothing extracted of what is no page" '.extract == null' "${short}"
        ;;
    esac
    case "${name}" in
    page | missing-page | redirects | text | json | image)
        check "${who}: a document came, so nothing is missing" '.missing == []' "${short}"
        if [ "${browser}" = 1 ]; then
            check "${who}: the log and the scripts' answers are there, none for a page without scripts" \
                '.console != null and .xhr != null and (.xhr.responses | length) == 0' "${short}"
        fi
        ;;
    nocontent | notmodified)
        check "${who}: no script's answer of a page that did not come" '(.xhr.responses // []) == []' "${short}"
        ;;
    esac

    # The bytes that were sent.
    case "${name}" in
    page | missing-page | redirects | text | json)
        jq --join-output '.raw_body // ""' "${WORK}/answer" > "${WORK}/inline"
        equal "${who}: raw_body is the text that was sent" \
            "$(cmp --silent "${WORK}/inline" "${SENT}/${name}" && echo same || echo "other: $(head -c 200 "${WORK}/inline")")" same
        ;;
    image) check "${who}: raw_body is null for what is no text" '.raw_body == null' "${short}" ;;
    esac
    case "${name}" in
    page | missing-page | redirects | text | json | image | pdf | attachment)
        local artifact got
        artifact="$(value '.artifacts.raw_body // empty')"
        : > "${WORK}/artifact"
        got=''
        if [ -n "${artifact}" ]; then
            got="$(curl --silent --max-time 30 --header "Authorization: Bearer $(client)" --output "${WORK}/artifact" \
                --write-out '%{http_code}' "$(base)/v1/artifacts/${artifact}")"
        fi
        equal "${who}: the raw_body artifact is the bytes that were sent" \
            "${got:-no artifact} $(cmp --silent "${WORK}/artifact" "${SENT}/${name}" && echo same || echo "$(stat --format %s "${WORK}/artifact") bytes")" \
            '200 same'
        ;;
    esac

    # The stored result.
    call GET "/v1/results/${id}"
    printf '%s' "${BODY}" > "${WORK}/stored"
    equal "${who}: the stored result says what the answer said (members that differ)" \
        "${STATUS} $(jq --null-input --compact-output --slurpfile a "${WORK}/answer" --slurpfile b "${WORK}/stored" \
            '[$a[0] | keys[] | select(. != "advisories") | select($a[0][.] != $b[0][.])]')" '200 []'

    # The site's side.
    local seen paths=("${path}") p counts='' wanted=''
    seen="$(pages_seen)"
    if [ "${name}" = redirects ]; then paths=("${path}" "${path}-2" "${path}-3" "${path}-end"); fi
    for p in "${paths[@]}"; do
        counts+="$(asked "${p}" "${seen}") "
        wanted+='1 '
    done
    equal "${who}: the site was asked once for each address" "${counts}" "${wanted}"
    local agents
    agents="$(jq --compact-output --arg path "${path}" '[.[] | select(.url | startswith($path)) | .headers["user-agent"]] | unique' <<< "${seen}")"
    if [ "${level}" = 0 ]; then
        check "${who}: asked by Kage under its own name" 'length == 1 and (.[0] | startswith("kage/"))' "${agents}"
    else
        check "${who}: asked by a persona, not under Kage's name" 'length == 1 and (.[0] | ascii_downcase | contains("kage") | not)' "${agents}"
    fi

    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "the answer: $(head -c 2500 <<< "${short}")"
        note "asked: $(jq --compact-output --arg path "${path}" '[.[] | select(.url | startswith($path)) | {at, method, url}]' <<< "${seen}")"
    fi
}

for run in l0 l1 ff cr; do
    echo "===== run ${run}"
    one "${run}" page
    if [ "$(value .outcome "$(cat "${WORK}/answer")")" != ok ]; then
        fail "run ${run}: the ordinary page is read, without which the rest says nothing" "$(head -c 2000 "${WORK}/answer")"
        continue
    fi
    for name in nocontent missing-page notmodified refused redirects missing-empty text hollow json untyped image pdf attachment; do
        one "${run}" "${name}"
    done
done

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "===== the last lines of ${service}"
        klog "${service}" | grep --invert-match --ignore-case --extended-regexp 'authorization|token|password|secret' | tail -n 60
    done
fi
finish
