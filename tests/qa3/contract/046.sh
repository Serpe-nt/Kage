#!/usr/bin/env bash
# try: a sidecar is killed while a level 3 page loads, then the same address again; both engines
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

WORDS='<h1>Slow</h1><p>A page with some words to read, and a few more after them.</p>'

attempts_line() { value '[.attempts[]? | "\(.n): \(.persona) \(.engine) \(.outcome) \(.reason) \(.total_ms) ms"] | join(" | ")'; }
last_logs() {
    echo "--- kage, its last lines"
    klog kage | tail -n 40 | cut -c 1-600
    echo "--- browser-$1, its last lines"
    klog "browser-$1" | tail -n 25 | cut -c 1-600
}
proxy_addresses() {
    local one
    for one in proxy-a proxy-b proxy-c; do
        docker inspect --format '{{range .NetworkSettings.Networks}}{{println .IPAddress}}{{end}}' "$(_container "${one}")"
    done | grep . | jq --raw-input . | jq --slurp --compact-output .
}

# part <engine> <os> <what its User-Agent says>: a world whose three personas
# are all of that engine, so that another one is there to take a retry.
part() {
    local engine="$1" os="$2" family="$3"
    local ok="/ok-${engine}" slow="/slow-${engine}" session="s046-${engine}"
    local read_it="http://page-a.test:8091/slow-${engine}" mine="http://page-c.test:8091/ok-${engine}"
    local pinned="\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"dom\"]"
    local failed_before="${_failed}" sticky first_persona asked_first asked_then killed addresses back_after

    WORLD="${engine}"
    echo "==> ${engine}"
    up "KAGE__PERSONAS__MIX=[{engine=\"${engine}\",os=\"${os}\",weight=100}]" || exit 3

    page "{\"path\":\"${ok}\",\"body\":\"${WORDS}\"}" || exit 3
    page "{\"path\":\"${slow}\",\"times\":[{\"body\":\"${WORDS}\",\"delay_ms\":40000},{\"body\":\"${WORDS}\"}]}" || exit 3

    # The ordinary case, and a session whose persona has a context open when
    # its sidecar dies.
    fetch "http://page-a.test:8091${ok}" 3 "${pinned}"
    must check "${engine}: the ordinary fetch works before anything is killed" '.outcome == "ok" and (.dom_html | contains("some words"))'
    call POST /v1/sessions "{\"id\":\"${session}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"page-c.test\"}"
    must expect 201 "${engine}: a session is opened"
    sticky="$(value .persona.id)"
    fetch "${mine}" 3 "\"session_id\":\"${session}\",\"include\":[\"dom\"]"
    must check "${engine}: the session's persona reads its page" '.outcome == "ok"'

    # The page that is on its way when the sidecar dies.
    (
        fetch "${read_it}" 3 "${pinned}"
        printf '%s' "${BODY}" > "${OUT}/body-${engine}.json"
        printf '%s %s\n' "${STATUS}" "${TOOK}" > "${OUT}/status-${engine}"
    ) &
    local caller=$!
    under_way() { [ "$(asked "${slow}")" -ge 1 ]; }
    until_true 90 "${engine}: the site has the request for the slow page" under_way
    if [ "${HELD}" != true ]; then
        wait "${caller}"
        note "the answer was: $(head -c 1500 "${OUT}/body-${engine}.json")"
        last_logs "${engine}"
        finish
    fi
    if [ -e "${OUT}/status-${engine}" ]; then
        not_met "${engine}: the caller had its answer before the sidecar was killed"
        finish
    fi
    crash "browser-${engine}"
    killed="${SECONDS}"
    wait "${caller}"
    read -r STATUS TOOK < "${OUT}/status-${engine}"
    BODY="$(cat "${OUT}/body-${engine}.json")"
    note "the answer came $((SECONDS - killed)) s after the kill, ${TOOK} s after the request: HTTP ${STATUS}"
    note "outcome $(value .outcome), reason $(value .reason); attempts: $(attempts_line)"

    died() { [ "$(restarts "browser-${engine}")" -ge 1 ]; }
    until_true 30 "${engine}: Docker saw the sidecar die and started it again" died
    if [ "${HELD}" != true ]; then finish; fi

    expect 200 "${engine}: the caller of the broken load has a result"
    if [ "$(value '.attempts[0].outcome')" = ok ]; then
        not_met "${engine}: the first attempt ended ok, so the kill did not meet its load"
    else
        check "${engine}: the first attempt failed as provider_error or timeout" \
            '.attempts[0].outcome == "provider_error" or .attempts[0].outcome == "timeout"'
        check "${engine}: it ended with the browser's death, before the page was due (40 s)" '.attempts[0].total_ms < 40000'
        check "${engine}: the fetch ended ok by a retry" \
            '.outcome == "ok" and (.attempts | length) >= 2 and (.dom_html | contains("some words"))'
        check "${engine}: at most three attempts, all on the engine asked for" \
            "(.attempts | length) <= 3 and ([.attempts[].engine] | all(. == \"${engine}\"))"
        first_persona="$(value '.attempts[0].persona')"
        if [ "$(value "[.attempts[1:][].persona] | any(. != \"${first_persona}\")")" = true ]; then
            note "another persona took a retry"
        else
            note "no other persona took a retry"
        fi
    fi
    asked_first="$(asked "${slow}")"
    note "the site was asked ${asked_first} time(s) for the slow page by that fetch"
    equal "${engine}: the site was asked no more often than attempts were made" \
        "$(jq --argjson asked "${asked_first}" '(.attempts | length) as $n | $asked >= 1 and $asked <= $n' <<< "${BODY}")" true
    if [ "$(value .outcome)" = ok ] && [ "$(value '.attempts | length')" -ge 2 ]; then
        equal "${engine}: the first attempt and the one that succeeded both asked the site" \
            "$([ "${asked_first}" -ge 2 ] && echo yes || echo "no: ${asked_first}")" yes
    fi

    # Nothing is touched: the restart policy does what it does.
    back() { died && healthy "browser-${engine}"; }
    back_after="${SECONDS}"
    until_true 150 "${engine}: the sidecar is healthy again" back
    if [ "${HELD}" != true ]; then
        fail "${engine}: the killed sidecar came back by itself" "$(klog "browser-${engine}" | tail -n 20)"
        finish
    fi
    note "healthy $((SECONDS - killed)) s after the kill (waited $((SECONDS - back_after)) s more)"

    fetch "${read_it}" 3 "${pinned}"
    note "the same address again: HTTP ${STATUS} after ${TOOK} s; attempts: $(attempts_line)"
    check "${engine}: the same address is read again" '.outcome == "ok" and (.dom_html | contains("some words"))'
    check "${engine}: at its first attempt" '(.attempts | length) == 1'
    asked_then="$(asked "${slow}")"
    equal "${engine}: the site was asked once for it, and by nothing else since the first answer" \
        "$((asked_then - asked_first))" 1

    fetch "${mine}" 3 "\"session_id\":\"${session}\",\"include\":[\"dom\"]"
    note "the session again: HTTP ${STATUS} after ${TOOK} s; attempts: $(attempts_line)"
    check "${engine}: the session's persona, whose open browser died, reads again at once" \
        ".outcome == \"ok\" and .persona.id == \"${sticky}\" and (.attempts | length) == 1"

    equal "${engine}: all three personas are ready" \
        "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3
    call GET /readyz '' ''
    expect 200 "${engine}: the server is ready"

    addresses="$(proxy_addresses)"
    check "${engine}: every request for these pages came through a proxy" \
        "[.[] | select(.url == \"${ok}\" or .url == \"${slow}\") | .from] | length > 0 and all(. as \$f | ${addresses} | index(\$f) != null)" \
        "$(pages_seen)"
    check "${engine}: and every one from a browser of that engine" \
        "[.[] | select(.url == \"${ok}\" or .url == \"${slow}\") | .headers[\"user-agent\"]] | all(contains(\"${family}\"))" \
        "$(pages_seen)"

    if [ "${_failed}" -gt "${failed_before}" ]; then last_logs "${engine}"; fi
    # Its containers and logs stay; only the room is given to the next world.
    svc stop > /dev/null 2>&1
}

part chromium linux 'Chrome/'
part firefox windows 'Firefox/'
finish
