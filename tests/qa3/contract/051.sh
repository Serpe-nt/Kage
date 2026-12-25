#!/usr/bin/env bash
# try: both sidecars stopped, /readyz and fetches at levels 3, 1 and 0, then both started again without touching Kage
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

WORDS='<h1>Still here</h1><p>A page with some words to read, and a few more after them.</p>'
FIREFOX='"persona":{"engines":["firefox"]}'
CHROMIUM='"persona":{"engines":["chromium"]}'

attempts_line() { value '[.attempts[]? | "\(.n): \(.engine) \(.render) \(.outcome) \(.reason) status \(.status) \(.total_ms) ms"] | join(" | ")'; }
said() { note "$1: HTTP ${STATUS} after ${TOOK} s; outcome $(value .outcome), reason $(value .reason), retry_at $(value .retry_at); attempts: $(attempts_line)"; }
# wait_for <seconds> <command ...>: once a second until it succeeds; 1 when it never did. Counts nothing.
wait_for() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
readyz() { CALL_LIMIT=10 call GET /readyz '' ''; }
is_ready() { readyz; [ "${STATUS}" = 200 ]; }
is_not_ready() { readyz; [ "${STATUS}" = 503 ]; }
running() { docker inspect --format '{{.State.Running}}' "$(_container "$1")"; }
started_at() { docker inspect --format '{{.State.StartedAt}}' "$(_container kage)"; }
both_healthy() { healthy browser-chromium && healthy browser-firefox; }
last_logs() {
    local one
    for one in kage browser-chromium browser-firefox; do
        echo "--- ${one}, its last lines"
        klog "${one}" | tail -n 40 | cut -c 1-600
    done
}

# read_page_at <what> <path> <url> <level> [members]: an ok fetch that asked the site once.
read_page_at() {
    local what="$1" path="$2" before
    before="$(asked "${path}")"
    if [ "$4" -ge 2 ]; then
        fetch "$3" "$4" "${5:+$5,}\"include\":[\"dom\"]"
        said "${what}"
        check "${what}: ok, with the page" '.outcome == "ok" and (.dom_html // "" | contains("some words"))'
    else
        fetch "$3" "$4" "${5:+$5,}\"include\":[\"raw\"]"
        said "${what}"
        check "${what}: ok, with the page" '.outcome == "ok" and (.raw_body // "" | contains("some words"))'
    fi
    equal "${what}: the site was asked once" "$(($(asked "${path}") - before))" 1
}

# no_browser <what> <path> <url> [members]: a level 3 fetch while no sidecar runs.
no_browser() {
    local what="$1" path="$2" before
    before="$(asked "${path}")"
    fetch "$3" 3 "${4:-}"
    said "${what}"
    expect 200 "${what}: answered within the wall time, not carried on as a job"
    check "${what}: provider_error with a reason" '.outcome == "provider_error" and (.reason | type) == "string"'
    check "${what}: the reason blames neither the site, the proxy nor the personas" \
        '.reason as $r | ["proxy_failed","proxy_refused","forwarder_refused","timeout","domain_paused","server_errors","no_persona"] | index($r) == null'
    check "${what}: one to three browser attempts, no status and no block" \
        '(.attempts | length) >= 1 and (.attempts | length) <= 3 and ([.attempts[] | .render == "browser" and .status == null] | all) and .status == null and .block == null'
    equal "${what}: the site was not asked" "$(($(asked "${path}") - before))" 0
}

up || exit 3
for one in c3 f3 f1 any3 p0 new0 new1; do
    page "{\"path\":\"/${one}\",\"body\":\"${WORDS}\"}" || exit 3
done

echo "==> before: everything runs"
readyz
must check "before: /readyz is ready, every check true" \
    '.status == "ready" and .checks == {database: true, persona: true, sidecar: true} and .mismatched_sidecars == []'
read_page_at "before, level 3 chromium" /c3 http://page-a.test:8091/c3 3 "${CHROMIUM}"
must check "before: the ordinary level 3 fetch works (chromium)" '.outcome == "ok"'
read_page_at "before, level 3 firefox" /f3 http://page-b.test:8091/f3 3 "${FIREFOX}"
must check "before: the ordinary level 3 fetch works (firefox)" '.outcome == "ok"'
read_page_at "before, level 1" /f1 http://page-b.test:8091/f1 1 "${FIREFOX}"
must check "before: the ordinary level 1 fetch works" '.outcome == "ok"'
read_page_at "before, level 0" /p0 http://page-d.test:8091/p0 0
must check "before: the ordinary level 0 fetch works" '.outcome == "ok"'

kage_started="$(started_at)"
call GET /v1/admin/personas '' "$(admin)"
open="$(value '[.personas[] | select(.engine == "firefox" and .browser_open)] | length')"
note "firefox personas with an open browser as the sidecars are stopped: ${open}"

echo "==> both sidecars stopped"
svc stop browser-chromium browser-firefox > /dev/null 2>&1
stopped="${SECONDS}"
must equal "neither sidecar runs" "$(running browser-chromium) $(running browser-firefox)" "false false"

# First, while Kage may still hold the Firefox persona's browser for open.
if [ "${open:-0}" -ge 1 ]; then
    read_page_at "meanwhile, level 1 before anything else met the outage" /f1 http://page-b.test:8091/f1 1 "${FIREFOX}"
else
    not_met "no firefox browser was open as the sidecars stopped"
fi

wait_for 30 is_not_ready
note "/readyz $((SECONDS - stopped)) s after the stop: HTTP ${STATUS} ${BODY}"
expect 503 "meanwhile: /readyz is 503 within 30 s"
check "meanwhile: not_ready, and only the sidecar check is false" \
    '.status == "not_ready" and .checks == {database: true, persona: true, sidecar: false} and .mismatched_sidecars == []'
CALL_LIMIT=10 call GET /healthz '' ''
expect 200 "meanwhile: /healthz is still 200"

no_browser "meanwhile, level 3 chromium" /c3 http://page-a.test:8091/c3 "${CHROMIUM}"
no_browser "meanwhile, level 3 firefox" /f3 http://page-b.test:8091/f3 "${FIREFOX}"
no_browser "meanwhile, level 3, any engine, a new site" /any3 http://page-f.test:8091/any3

read_page_at "meanwhile, level 1, the same address" /f1 http://page-b.test:8091/f1 1 "${FIREFOX}"
check "meanwhile, level 1: a firefox persona, at the first attempt, by its http client" \
    '.persona.engine == "firefox" and (.attempts | length) == 1 and .attempts[0].render == "http"'
read_page_at "meanwhile, level 1, a new site" /new1 http://page-c.test:8091/new1 1 "${FIREFOX}"
read_page_at "meanwhile, level 0, the same address" /p0 http://page-d.test:8091/p0 0
check "meanwhile, level 0: no persona" '.persona == null'
read_page_at "meanwhile, level 0, a site with no scout yet" /new0 http://page-e.test:8091/new0 0
check "level 1 came as Firefox, level 0 as Kage" \
    '([.[] | select(.url == "/f1" or .url == "/new1") | .headers["user-agent"]] | length > 0 and all(contains("Firefox/")))
     and ([.[] | select(.url == "/p0" or .url == "/new0") | .headers["user-agent"]] | length > 0 and all(startswith("kage/")))' \
    "$(pages_seen)"
equal "the sidecars were down all that while" "$(running browser-chromium) $(running browser-firefox)" "false false"

echo "==> both sidecars started again, Kage untouched"
note "the outage lasted $((SECONDS - stopped)) s"
begun="${SECONDS}"
svc start browser-chromium browser-firefox > /dev/null 2>&1
wait_for 120 is_ready
note "/readyz $((SECONDS - begun)) s after the start: HTTP ${STATUS} ${BODY}"
expect 200 "after: /readyz is 200 again within 120 s"
if [ "${STATUS}" != 200 ]; then last_logs; finish; fi
check "after: ready, every check true" \
    '.status == "ready" and .checks == {database: true, persona: true, sidecar: true} and .mismatched_sidecars == []'

# The moment /readyz says ready, on the site that was refused during the outage.
read_page_at "after, level 3 as soon as /readyz is 200" /any3 http://page-f.test:8091/any3 3
note "level 3 read a page again $((SECONDS - begun)) s after the start of the sidecars"

wait_for 120 both_healthy
must equal "after: both sidecars are healthy" "$(both_healthy && echo yes)" yes
note "both healthy $((SECONDS - begun)) s after the start"
read_page_at "after, level 3 chromium, the address of before" /c3 http://page-a.test:8091/c3 3 "${CHROMIUM}"
check "after, level 3 chromium: at its first attempt" '(.attempts | length) == 1 and .persona.engine == "chromium"'
read_page_at "after, level 3 firefox, the address of before" /f3 http://page-b.test:8091/f3 3 "${FIREFOX}"
check "after, level 3 firefox: at its first attempt" '(.attempts | length) == 1 and .persona.engine == "firefox"'
read_page_at "after, level 1" /f1 http://page-b.test:8091/f1 1 "${FIREFOX}"
read_page_at "after, level 0" /p0 http://page-d.test:8091/p0 0

call GET /v1/admin/personas '' "$(admin)"
check "after: all three personas are ready" '[.personas[] | select(.ready)] | length == 3'
for id in $(value '.personas[].id'); do
    call GET "/v1/admin/personas/${id}" '' "$(admin)"
    check "after: a persona cools nowhere for the outage" '.id != null and (.cooldowns // []) == []'
done
call GET /v1/admin/proxies '' "$(admin)"
check "after: every proxy is healthy" '(.proxies | length) == 3 and ([.proxies[].state] | all(. == "healthy"))'
call GET /v1/policies/domains/page-f.test
check "after: the site refused during the outage is not paused" '.paused_until == null'
equal "Kage was not restarted" "$(started_at) $(restarts kage)" "${kage_started} 0"

[ "${_failed}" -eq 0 ] || last_logs
finish
