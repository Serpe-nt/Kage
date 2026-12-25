#!/usr/bin/env bash
# try: three flow jobs cancelled while their persona's browser starts, then pages by other personas, at once and 7 min later
# limit: 55m
set -uo pipefail
source "${QA3}/lib.sh"

# Per engine two worlds of five personas of that engine, three contexts a sidecar (the default):
#   <engine> ordinary   three flows in sessions, not cancelled, then pages of two more personas
#   <engine> cancel     the same flows, each cancelled after the sidecar was asked to open the browser
#                       and before it had it open; then two more personas and the first one read,
#                       at once and again 7 minutes later
# About 4 x 2 min of `up`, 2 x 3 min of work and 2 x 7 min of waiting: 35 minutes.
export CALL_LIMIT=240

WORDS='<p>These are the words of a page that a person reads. There are enough of them to be a page, and nothing on it asks anyone to stop.</p>'
HOSTS=(none page-a.test page-b.test page-c.test page-d.test page-e.test)

# --- a world of five: two proxies more --------------------------------------

ALLOW='fixture.kage.test:8088,world.kage.test:8089,qa.kage.test:8091,page-a.test:8091,page-b.test:8091,page-c.test:8091,page-d.test:8091,page-e.test:8091,page-f.test:8091'
# more_proxy <letter>
more_proxy() {
    cat <<YAML
  proxy-$1:
    image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
    entrypoint: [node]
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-$1, --pass, e2e-only-$1, --allow, "${ALLOW}"]
    volumes:
      - /scripts/qa:/qa:ro
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    cpus: 1
    pids_limit: 128
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:3128/__stats').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
YAML
}
{
    cat <<'YAML'
services:
  kage:
    depends_on:
      proxy-d:
        condition: service_healthy
      proxy-e:
        condition: service_healthy
    environment:
      KAGE__PROXIES__STATIC_LIST: |
        proxy-a:3128:provider-a:e2e-only-a:DE
        proxy-b:3128:provider-b:e2e-only-b:DE
        proxy-c:3128:provider-c:e2e-only-c:DE
        proxy-d:3128:provider-d:e2e-only-d:DE
        proxy-e:3128:provider-e:e2e-only-e:DE
YAML
    more_proxy d
    more_proxy e
} > "${OUT}/five.yaml"

# --- what runs, and what Kage believes runs ---------------------------------

# open_contexts <engine>: the sidecar's own metric, through Kage's /metrics.
open_contexts() {
    call GET /metrics '' "$(admin)"
    awk -v e="engine=\"$1\"" 'index($1, "sidecar_contexts_open{") == 1 && index($1, e) { print $2 + 0 }' <<< "${BODY}"
}
kage_open() {
    call GET /v1/admin/personas '' "$(admin)"
    value '[.personas[] | select(.browser_open)] | length'
}
# browsers <engine>: browser main processes in the sidecar's container (for the reader, no check).
browsers() {
    local all
    all="$(docker top "${SIDECAR}" -eo pid,args 2> /dev/null)"
    if [ "$1" = chromium ]; then
        grep -- '--user-data-dir=' <<< "${all}" | grep -vc -- '--type='
    else
        grep -- '-juggler-pipe' <<< "${all}" | grep -vc -- '-contentproc'
    fi
}
context_metrics() {
    call GET /metrics '' "$(admin)"
    grep -E '^sidecar_context(s_open|_opens_total|_closes_total)' <<< "${BODY}" | sed 's/^/     /'
}
state_of_browsers() {
    note "$2: sidecar_contexts_open $(open_contexts "$1"), personas with browser_open $(kage_open), browser processes $(browsers "$1")"
    context_metrics
}
# since <time> <text>: the first line of the sidecar's log since then that has the text.
since() { docker logs --since "$1" "${SIDECAR}" 2>&1 | grep -F "$2" | head -n 1; }
now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }

# --- sessions, pages, flows -------------------------------------------------

# five <engine>: five sessions, each with a persona of its own and a site of its own.
five() {
    local i try id persona taken=' '
    SESSION=(none) PERSONA=(none)
    for i in 1 2 3 4 5; do
        for try in $(seq 1 15); do
            id="s087-${i}-${try}"
            call POST /v1/sessions "{\"id\":\"${id}\",\"domain\":\"${HOSTS[$i]}\",\"persona\":{\"engines\":[\"$1\"]}}"
            [ "${STATUS}" = 201 ] || { note "session ${id}: HTTP ${STATUS} ${BODY}"; return 1; }
            persona="$(value .persona.id)"
            case "${taken}" in
            *" ${persona} "*) ;;
            *)
                SESSION[i]="${id}" PERSONA[i]="${persona}"
                taken="${taken}${persona} "
                break
                ;;
            esac
        done
        [ -n "${SESSION[i]:-}" ] || { note "no fifth distinct persona: ${taken}"; return 1; }
    done
}
# whole: a 202 is followed to the stored result, which is left in BODY.
whole() {
    [ "${STATUS}" = 202 ] || return 0
    local id job_id
    id="$(value .id)" job_id="$(value .job_id)"
    note "answered 202, following job ${job_id}"
    job_end "${job_id}" 420
    call GET "/v1/results/${id}"
}
# reads <n> <path> <what>: a level 3 page in session n, no retries: ok, first attempt, by its persona.
reads() {
    page "{\"path\":\"$2\",\"body\":\"<h1>A page</h1>${WORDS}\"}" || exit 3
    fetch "http://${HOSTS[$1]}:8091$2" 3 "\"session_id\":\"${SESSION[$1]}\",\"max_retries\":0"
    local took="${TOOK}"
    whole
    note "$3: HTTP ${STATUS} after ${took} s: $(value '{outcome, reason, attempts: [.attempts[]? | {outcome, reason}]} | tostring')"
    check "$3: ok in one attempt (max_retries 0)" '.outcome == "ok" and (.attempts | length) == 1'
    equal "$3: by the session's persona" "$(value '.attempts[0].persona // "none"')" "${PERSONA[$1]}"
}
# start_flow <n> <path>: a level 3 flow in session n; leaves JOB.
start_flow() {
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION[$1]}\",\"actions\":[
        {\"action\":\"goto\",\"url\":\"http://${HOSTS[$1]}:8091$2\"},
        {\"action\":\"assert\",\"selector\":\"h1\"}]}"
    [ -n "${JOB}" ] || { fail "flow $1 was accepted" "HTTP ${STATUS} ${BODY}"; finish; }
}
# items_of: the job's items in BODY, and RID the request that carried them out.
items_of() {
    call GET "/v1/jobs/${JOB}/items?results=true"
    RID="$(value '[.items[].request_id // empty] | first // empty')"
}

# cancelled_flow <engine> <n>: the flow of session n, cancelled while its browser starts.
cancelled_flow() {
    local n="$2" path="/$1-flow$2" mark line='' asked_at='' cancelled_at opened_at='' opened_for='' end what="$1 flow $2"
    page "{\"path\":\"${path}\",\"body\":\"<h1>A flow's page</h1>${WORDS}\"}" || exit 3
    mark="$(now)"
    start_flow "${n}" "${path}"
    end=$((SECONDS + 90))
    while [ -z "${line}" ] && [ "${SECONDS}" -lt "${end}" ]; do
        line="$(since "${mark}" '"method":"POST","url":"/v1/contexts"}')"
        [ -n "${line}" ] || sleep 0.05
    done
    [ -n "${line}" ] || not_met "${what}: the sidecar was asked to open a browser within 90 s"
    asked_at="$(value .timestamp "${line}")"
    call POST "/v1/jobs/${JOB}/cancel"
    cancelled_at="$(now)"
    expect 200 "${what}: the cancel is answered"
    job_end "${JOB}" 120
    check "${what}: the job is cancelled" '.state == "cancelled" and .cancel_requested == true'
    items_of
    check "${what}: every item is cancelled" '(.items | length) >= 1 and all(.items[]; .state == "cancelled")'
    # The browser's start goes on by itself: its end, however it comes.
    end=$((SECONDS + 100))
    line=''
    while [ -z "${line}" ] && [ "${SECONDS}" -lt "${end}" ]; do
        line="$(since "${mark}" '"message":"context opened"')"
        [ -n "${line}" ] || sleep 1
    done
    if [ -n "${line}" ]; then
        opened_at="$(value .timestamp "${line}")" opened_for="$(value .fields.persona_id "${line}")"
    fi
    note "${what}: open asked ${asked_at}, cancel answered ${cancelled_at}, browser open ${opened_at:-never (no line within 100 s)}"
    # An open that never says it ended is met too: the cancel came after it began.
    if [ -n "${asked_at}" ] && [[ "${asked_at}" < "${cancelled_at}" ]] && { [ -z "${opened_at}" ] || [[ "${cancelled_at}" < "${opened_at}" ]]; }; then
        pass "${what}: the cancel came while the browser was being started"
        MET=$((MET + 1))
        [ -z "${opened_for}" ] || equal "${what}: it was the session's persona's browser" "${opened_for}" "${PERSONA[$n]}"
        if [ -n "${RID}" ]; then
            call GET "/v1/results/${RID}"
            check "${what}: its request ended provider_error, cancelled, with the cut attempt" \
                '.outcome == "provider_error" and .reason == "cancelled" and (.attempts | length) == 1'
        else
            note "${what}: no item names a request"
            call GET "/v1/jobs/${JOB}/items?results=true"
            note "${BODY:0:800}"
        fi
        equal "${what}: the site was never asked for its page" "$(asked "${path}")" 0
    else
        not_met "${what}: the cancel did not fall between the start and the end of the browser's start"
    fi
}

dump() {
    echo "==> what the site was asked"
    pages_seen | jq --compact-output '.[] | [.at, .method, .host, .url]' | tail -n 40
    echo "==> the sidecar: opens, closes, errors"
    docker logs "${SIDECAR}" 2>&1 | grep -E '"url":"/v1/contexts"|context opened|clos|browser|"level":"(WARN|ERROR|FATAL)"|"status":(4|5)[0-9][0-9]' | tail -n 60 | cut -c 1-500
    echo "==> Kage: warnings, errors, attempts, contexts"
    klog kage | grep -E '"level":"(WARN|ERROR)"|context|cancel' | tail -n 60 | cut -c 1-600
}

# world <name> <engine>: up, five personas, five sessions. Fails only the bench's way.
world() {
    local mix='[{engine="chromium",os="linux",weight=100}]'
    if [ "$2" = firefox ]; then mix='[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]'; fi
    WORLD="$1"
    up "KAGE__PERSONAS__MIX=${mix}" "--overlay=${OUT}/five.yaml" QA_PERSONAS=5 'KAGE_E2E_SELFTEST_PAGES=[]' KAGE__SESSIONS__IDLE_TTL=30m || exit 3
    must ready 180 5
    SIDECAR="$(_container "browser-$2")"
    if ! five "$2"; then
        _bench "no five sessions with five personas in $1"
        exit 3
    fi
    equal "$2 $1: no browser is open before the flows" "$(open_contexts "$2")" 0
}
done_with() {
    if [ "${_failed}" -gt "$1" ]; then dump; fi
    stack down "${WORLD}" > /dev/null 2>&1
}

# --- the ordinary case ------------------------------------------------------

ordinary() {
    local engine="$1" before="${_failed}" n
    echo "==> ${engine}: the same without a cancel"
    world "o-${engine}" "${engine}"
    for n in 1 2 3; do
        page "{\"path\":\"/${engine}-plain${n}\",\"body\":\"<h1>A flow's page</h1>${WORDS}\"}" || exit 3
        start_flow "${n}" "/${engine}-plain${n}"
        job_end "${JOB}" 240
        must equal "${engine} ordinary flow ${n} succeeds" "$(value .state)" succeeded
        equal "${engine} ordinary flow ${n}: its page was asked for once" "$(asked "/${engine}-plain${n}")" 1
    done
    state_of_browsers "${engine}" "${engine} ordinary, after the flows"
    reads 4 "/${engine}-plain4" "${engine} ordinary: a fourth persona reads"
    reads 5 "/${engine}-plain5" "${engine} ordinary: a fifth persona reads"
    reads 1 "/${engine}-plain6" "${engine} ordinary: the first persona reads again"
    state_of_browsers "${engine}" "${engine} ordinary, at the end"
    done_with "${before}"
}

# --- the cancels ------------------------------------------------------------

cancels() {
    local engine="$1" before="${_failed}" n from quiet_since gone=''
    echo "==> ${engine}: three flows cancelled while their browser starts"
    world "c-${engine}" "${engine}"
    MET=0
    for n in 1 2 3; do cancelled_flow "${engine}" "${n}"; done
    note "${engine}: the middle was met for ${MET} of 3 flows"
    state_of_browsers "${engine}" "${engine}, after the three cancels"
    equal "${engine}: Kage knows of as many open browsers as the sidecar runs" "$(kage_open)" "$(open_contexts "${engine}")"

    echo "==> ${engine}: at once, two more personas, then a cancelled flow's own"
    reads 4 "/${engine}-now4" "${engine} at once: a fourth persona reads"
    reads 5 "/${engine}-now5" "${engine} at once: a fifth persona reads"
    reads 1 "/${engine}-now1" "${engine} at once: the first cancelled flow's persona reads again"
    quiet_since="${SECONDS}"
    state_of_browsers "${engine}" "${engine}, after those pages"

    echo "==> ${engine}: 7 minutes of nothing (context_idle is 5 min, the sidecar's own limit 6)"
    from="${SECONDS}"
    while [ $((SECONDS - quiet_since)) -lt 420 ]; do
        sleep 20
        if [ -z "${gone}" ] && [ "$(open_contexts "${engine}")" = 0 ]; then
            gone=$((SECONDS - from))
            note "${engine}: no context open any more after ${gone} s"
        fi
    done
    state_of_browsers "${engine}" "${engine}, 7 minutes later"
    equal "${engine} 7 min later: the sidecar has no context open" "$(open_contexts "${engine}")" 0
    equal "${engine} 7 min later: Kage shows no browser open" "$(kage_open)" 0
    reads 4 "/${engine}-later4" "${engine} 7 min later: the fourth persona reads"
    reads 5 "/${engine}-later5" "${engine} 7 min later: the fifth persona reads"
    reads 1 "/${engine}-later1" "${engine} 7 min later: the first cancelled flow's persona reads"
    for n in 1 2 3; do
        equal "${engine}: the cancelled flow ${n}'s page was never asked for, to the end" "$(asked "/${engine}-flow${n}")" 0
    done
    context_metrics
    done_with "${before}"
}

ordinary chromium
cancels chromium
ordinary firefox
cancels firefox
finish
