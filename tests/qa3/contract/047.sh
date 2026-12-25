#!/usr/bin/env bash
# try: docker stop of a sidecar while its persona scrolls a level 3 page: the answer, the exit, the cookies; both engines
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# A long page, so that the visit is still scrolling and dwelling when the stop comes.
LONG="<h1>Long</h1>$(for i in $(seq 1 150); do printf '<p>Paragraph %s has some words to read, and a few more after them, slowly.</p>' "${i}"; done)"

now_ms() { date +%s%3N; }
# program <path> <cookie or ''> [a script]: a page of the responder, with its Set-Cookie.
program() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg cookie "$2" --arg body "${LONG}${3:-}" \
        '{path: $path, body: $body, headers: ({"content-type": "text/html; charset=utf-8"}
            + (if $cookie == "" then {} else {"set-cookie": ($cookie + "; Max-Age=86400; Path=/")} end))}')"
}
# cookie_of <path>: the Cookie header of the last request the site got for it.
cookie_of() { jq --raw-output --arg path "$1" '[.[] | select(.url == $path)] | last | .headers.cookie // ""' <<< "$(pages_seen)"; }
has_cookie() {
    if grep --quiet --extended-regexp "(^|; )$2(;|\$)" <<< "$1"; then pass "$3"; else fail "$3" "expected a cookie $2, the site got: '$1'"; fi
}
short() { jq --compact-output 'del(.dom_html, .raw_body, .headers)' <<< "${BODY}" 2> /dev/null | head -c 2000; }
last_logs() {
    echo "--- browser-$1, its last lines"
    klog "browser-$1" | tail -n 25 | cut -c 1-500
    echo "--- kage, its last lines"
    klog kage | tail -n 30 | cut -c 1-500
}
# stop_it <engine>: docker stop, as an operator does it; leaves STOP_MS and CODE.
stop_it() {
    local begun id
    id="$(_container "browser-$1")"
    begun="$(now_ms)"
    docker stop "${id}" > /dev/null || _bench "docker stop of browser-$1 failed"
    STOP_MS=$(($(now_ms) - begun))
    CODE="$(exit_code "browser-$1")"
    note "$1: docker stop took ${STOP_MS} ms, exit code ${CODE}"
}

part() {
    local engine="$1" site="$2"
    local at="http://${site}:8091" first="/first-${engine}" cut="/cut-${engine}" seen="/scrolled-${engine}" next="/next-${engine}"
    local session="s047-${engine}" own sticky caller stopped held_cookie sent failed_before="${_failed}"

    echo "==> ${engine}"
    program "${first}" "kfirst=1" || exit 3
    # The page itself says that it was scrolled: the proof that the visit is under way.
    program "${cut}" "kcut=1" "<script>addEventListener('scroll',function f(){removeEventListener('scroll',f);fetch('${seen}')},{passive:true})</script>" || exit 3
    program "${seen}" "" || exit 3
    program "${next}" "" || exit 3

    call POST /v1/sessions "{\"id\":\"${session}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${site}\"}"
    must expect 201 "${engine}: a session is opened"
    sticky="$(value .persona.id)"
    own="\"session_id\":\"${session}\",\"include\":[\"dom\"]"

    fetch "${at}${first}" 3 "${own},\"behavior\":{\"dwell_ms\":3000,\"scroll_depth\":0}"
    note "${engine}: the first visit: $(short)"
    must check "${engine}: the ordinary visit works before anything is stopped" '.outcome == "ok" and (.dom_html | contains("Paragraph 150"))'

    rm -f "${OUT}/status-${engine}"
    (
        fetch "${at}${cut}" 3 "${own},\"behavior\":{\"dwell_ms\":60000,\"scroll_depth\":1}"
        printf '%s' "${BODY}" > "${OUT}/body-${engine}.json"
        printf '%s %s\n' "${STATUS}" "${TOOK}" > "${OUT}/status-${engine}"
    ) &
    caller=$!
    scrolling() { [ -e "${OUT}/status-${engine}" ] || [ "$(asked "${seen}")" -ge 1 ]; }
    until_true 120 "${engine}: the page was scrolled, or the request was answered" scrolling
    if [ "${HELD}" != true ] || [ -e "${OUT}/status-${engine}" ]; then
        wait "${caller}"
        BODY="$(cat "${OUT}/body-${engine}.json")"
        not_met "${engine}: the sidecar was not stopped in the middle of a visit: $(cat "${OUT}/status-${engine}") $(short)"
        last_logs "${engine}"
        return 0
    fi
    held_cookie="$(cookie_of "${seen}")"

    stop_it "${engine}"
    stopped="${SECONDS}"
    pass "${engine}: the middle was met (the page was scrolled and the caller had no answer when the stop came)"
    has_cookie "${held_cookie}" kfirst=1 "${engine}: before the stop the browser held the first visit's cookie"
    has_cookie "${held_cookie}" kcut=1 "${engine}: before the stop the browser held this visit's cookie"
    equal "${engine}: the busy sidecar ended with exit code 0 (137: Docker had to kill it)" "${CODE}" 0
    equal "${engine}: the busy sidecar ended inside Docker's 10 s" "$([ "${STOP_MS}" -lt 9500 ] && echo yes || echo "no: ${STOP_MS} ms")" yes
    echo "--- browser-${engine} after the stop, its last lines"
    klog "browser-${engine}" | tail -n 15 | cut -c 1-500

    wait "${caller}"
    read -r STATUS TOOK < "${OUT}/status-${engine}"
    BODY="$(cat "${OUT}/body-${engine}.json")"
    note "${engine}: the answer came $((SECONDS - stopped)) s after the stop ended, ${TOOK} s after the request: HTTP ${STATUS} $(short)"
    expect 200 "${engine}: the caller of the cut visit has a result"
    check "${engine}: the result is the page, or provider_error with a reason" \
        '(.outcome == "ok" and (.dom_html | contains("Paragraph 150"))) or (.outcome == "provider_error" and .reason != null)'
    check "${engine}: at most three attempts, all by the session's persona" \
        "(.attempts | length) >= 1 and (.attempts | length) <= 3 and ([.attempts[].persona] | all(. == \"${sticky}\"))"
    equal "${engine}: the site was asked once for the page that was cut" "$(asked "${cut}")" 1

    docker start "$(_container "browser-${engine}")" > /dev/null || _bench "docker start of browser-${engine} failed"
    back() { healthy "browser-${engine}"; }
    until_true 150 "${engine}: the started sidecar is healthy" back
    if [ "${HELD}" != true ]; then last_logs "${engine}"; return 0; fi

    fetch "${at}${next}" 3 "${own},\"behavior\":{\"dwell_ms\":3000,\"scroll_depth\":0}"
    note "${engine}: the next visit: HTTP ${STATUS} after ${TOOK} s: $(short)"
    check "${engine}: the session's next visit is ok, by the same persona, at its first attempt" \
        ".outcome == \"ok\" and .persona.id == \"${sticky}\" and (.attempts | length) == 1"
    if [ "$(asked "${next}")" -ge 1 ]; then
        sent="$(cookie_of "${next}")"
        has_cookie "${sent}" kfirst=1 "${engine}: the next visit sends the first visit's cookie"
        has_cookie "${sent}" kcut=1 "${engine}: the next visit sends the cut visit's cookie"
    else
        fail "${engine}: the site was asked for the next page" "$(short)"
    fi
    equal "${engine}: all three personas are ready" "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3

    # For comparison: the same stop with a context open and nothing under way.
    if [ "${_failed}" -gt "${failed_before}" ]; then last_logs "${engine}"; fi
    stop_it "${engine}"
    equal "${engine}: the idle sidecar ended with exit code 0" "${CODE}" 0
    equal "${engine}: the idle sidecar ended inside Docker's 10 s" "$([ "${STOP_MS}" -lt 9500 ] && echo yes || echo "no: ${STOP_MS} ms")" yes
    docker start "$(_container "browser-${engine}")" > /dev/null || _bench "docker start of browser-${engine} failed"
    until_true 150 "${engine}: the sidecar is healthy at the end" back
}

up || exit 3
part chromium page-b.test
part firefox page-d.test
finish
