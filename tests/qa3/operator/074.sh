#!/usr/bin/env bash
# try: Postgres away for 10, 40 and 70 s (stopped, then cut off) with a batch and fetches under way
# limit: 50m
#
# What runbooks/first-start.md says of the server's lock, with the stack. Six
# outages, one after the other, in one world: Postgres stopped and started
# again (connections end and are refused), then no packet in or out of
# Postgres (silent; the packets are dropped in Postgres's own network, so that
# the rule holds when `kage` gets a new one at a restart).
#
# Differs from a shipped stack: the pace of the QA world, warm-up off, a
# metrics listener (server.metrics_bind) to read the lock's gauge, and
# jobs.lease at its default of 1 min (the e2e files set 10 s).
# Not tried: a `docker compose stop` of a server that loses the lock meanwhile
# (crates/kage/src/serve.rs has that in its own tests).
set -uo pipefail
source "${QA3}/lib.sh"

NO=0
EVENTS="${OUT}/kage-events.txt"
EVENTS_PID='' AWAY=''
# The background requests of a round. A bare `wait` would wait for
# `docker events` as well, which never ends.
PIDS=()

# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 900 <<< "$3")" | tr '\n' ' ' | sed 's#postgres://[^ "]*#postgres://...#g')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
yes_if() { if "$@"; then echo yes; else echo no; fi; }

# --- Postgres away and back ------------------------------------------------

_packets() {
    local pid
    pid="$(_pid postgres)"
    sudo nsenter --target "${pid}" --net iptables "$1" INPUT ! --in-interface lo --jump DROP
    sudo nsenter --target "${pid}" --net iptables "$1" OUTPUT ! --out-interface lo --jump DROP
}
away() {
    AWAY="$1"
    if [ "$1" = stop ]; then svc stop postgres > /dev/null 2>&1; else _packets --insert; fi
}
back() {
    if [ "${AWAY}" = stop ]; then svc start postgres > /dev/null 2>&1; fi
    if [ "${AWAY}" = cut ]; then _packets --delete; fi
    AWAY=''
}
cleanup() {
    [ -z "${AWAY}" ] || back
    [ -z "${EVENTS_PID}" ] || kill "${EVENTS_PID}" 2> /dev/null
}
trap cleanup EXIT

# --- what is looked at ------------------------------------------------------

# within <seconds> <command ...>: true as soon as it is, false after the time.
within() {
    local end=$((SECONDS + $1))
    shift
    while ! "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
serving() { CALL_LIMIT=15 call GET /readyz '' ''; [ "${STATUS}" = 200 ]; }
gauge() { timeout 10 bash /scripts/qa/stack.sh get "${WORLD}" http://kage:9090/metrics 2> /dev/null | awk '$1 ~ /^kage_server_lock_held($|\{)/ { print $2; exit }'; }
held_again() { [ "$(gauge)" = 1 ]; }
# dies <since epoch>: "epoch code" for every end of kage's process since then.
dies() { awk -v since="$1" '$2 == "die" && $1 >= since { print $1, $3 }' "${EVENTS}"; }
# log_since <epoch>: kage's log from then on, each line with Docker's time.
log_since() {
    local from
    from="$(date -u -d "@$1" +%Y-%m-%dT%H:%M:%S)"
    dc logs --no-color --no-log-prefix --timestamps kage 2> /dev/null | awk -v from="${from}" '$1 >= from'
}
# seen <path> <log>: how often the site was asked for it.
seen() { asked "$1" "$2"; }
# batch_begun <round>: the site was asked for a page of the round's batch.
batch_begun() { [ "$(pages_seen | jq --arg p "/$1-j" '[.[] | select(.url | startswith($p))] | length')" -ge 1 ]; }
under_way() { # <round> <long: 0|1>
    local log
    log="$(pages_seen)"
    [ "$(seen "/$1-sync" "${log}")" -ge 1 ] && { [ "$2" = 0 ] || [ "$(seen "/$1-long" "${log}")" -ge 1 ]; }
}
# fetch_aside <file> <body> <limit>: a fetch in the background; the file gets
# "epoch status outcome-or-code reason".
fetch_aside() {
    (
        CALL_LIMIT="$3" call POST /v1/fetch "$2"
        echo "$(date +%s) ${STATUS} $(value '"\(.outcome // .code // "-") \(.reason // "-")"')" > "$1"
    ) &
    PIDS+=($!)
}
# waited: every background request of the round has ended (each has its limit).
waited() {
    [ "${#PIDS[@]}" -eq 0 ] || wait "${PIDS[@]}"
    PIDS=()
}

# --- one outage --------------------------------------------------------------

# round <name> <stop|cut> <seconds>
round() {
    local r="$1" mode="$2" secs="$3" long=0 i urls='' one t back_at before job_id
    local what="${mode} ${secs} s"
    echo "==> ${r}: Postgres ${mode}, ${secs} s"
    if [ "${secs}" -ge 70 ]; then long=1; fi

    within 180 serving || { chk "${what}: the server is ready before the outage" "200" "HTTP ${STATUS} ${BODY}" no; finish; }
    for i in 1 2 3 4 5 6; do
        local site
        site="page-$(echo abcdef | cut -c "${i}").test"
        page "{\"path\":\"/${r}-j${i}\",\"body\":\"<h1>Page ${i}</h1><p>A page of the batch, with a few words to read.</p>\",\"delay_ms\":8000}"
        urls="${urls}${urls:+,}\"http://${site}:8091/${r}-j${i}\""
    done
    page "{\"path\":\"/${r}-sync\",\"body\":\"<h1>Sync</h1><p>A page a caller waits for.</p>\",\"delay_ms\":8000}"
    page "{\"path\":\"/${r}-long\",\"body\":\"<h1>Long</h1><p>A page that takes very long.</p>\",\"delay_ms\":95000}"
    page "{\"path\":\"/${r}-during\",\"body\":\"<h1>During</h1><p>Asked for while the database is away.</p>\"}"
    page "{\"path\":\"/${r}-after\",\"body\":\"<h1>After</h1><p>The server works again.</p>\"}"

    job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2}}"
    job_id="${JOB}"
    [ -n "${job_id}" ] || { chk "${what}: a batch starts" "202 with an id" "HTTP ${STATUS} ${BODY}" no; return; }
    # The batch first: a browser takes longer to start than a level 0 fetch,
    # which would be over before the outage.
    if ! within 90 batch_begun "${r}"; then
        not_met "${what}: a page of the batch is under way (waited 90 s)"
        return
    fi
    fetch_aside "${OUT}/${r}-sync" "{\"url\":\"http://other.qa.test:8091/${r}-sync\",\"level\":0,\"timeout_ms\":60000,\"max_retries\":0}" 200
    if [ "${long}" = 1 ]; then
        fetch_aside "${OUT}/${r}-long" "{\"url\":\"${PAGES}/${r}-long\",\"level\":0,\"timeout_ms\":150000,\"max_retries\":0}" 200
    fi
    if ! within 60 under_way "${r}" "${long}"; then
        not_met "${what}: the pages are under way before the outage (waited 60 s)"
        waited
        return
    fi

    before="$(restarts kage)"
    t="$(date +%s)"
    away "${mode}"

    # While it is away.
    CALL_LIMIT=8 call GET /healthz '' ''
    chk "${what}: liveness while the database is away (M1)" "200" "HTTP ${STATUS}" "$(yes_if [ "${STATUS}" = 200 ])"
    if [ "${secs}" -ge 40 ]; then
        (
            CALL_LIMIT=20 call GET /readyz '' ''
            echo "${STATUS} $(value .checks.database) ${BODY}" > "${OUT}/${r}-ready"
        ) &
        PIDS+=($!)
        (
            CALL_LIMIT=45 call POST /v1/fetch "{\"url\":\"${PAGES}/${r}-during\",\"level\":0}"
            echo "${STATUS} $(value '.code // .outcome // "-"')" > "${OUT}/${r}-during"
        ) &
        PIDS+=($!)
        (
            CALL_LIMIT=45 call GET /v1/jobs
            echo "${STATUS} $(value '.code // "-"')" > "${OUT}/${r}-list"
        ) &
        PIDS+=($!)
        if [ "${mode}" = cut ]; then
            (
                CALL_LIMIT=45 call GET /metrics '' "$(admin)"
                echo "${STATUS}" > "${OUT}/${r}-metrics"
            ) &
            PIDS+=($!)
        fi
        local zero=never
        while [ $(($(date +%s) - t)) -lt 26 ]; do
            if [ "$(gauge)" = 0 ]; then
                zero=$(($(date +%s) - t))
                break
            fi
            sleep 1
        done
        chk "${what}: the lock's gauge on the metrics listener (M4)" "0 within 20 s (26 with the poll)" "0 after ${zero} s" \
            "$(yes_if [ "${zero}" != never ])"
    fi
    while [ $(($(date +%s) - t)) -lt "${secs}" ]; do sleep 1; done
    back
    back_at="$(date +%s)"
    note "Postgres is back after $((back_at - t)) s (command times included)"

    # After it: back by itself (M5, M9).
    local ready_after=never
    if within 200 serving; then ready_after=$(($(date +%s) - back_at)); fi
    chk "${what}: ready again, nobody did anything (M5, M9)" "readyz 200 within 200 s" \
        "after ${ready_after} s; last: HTTP ${STATUS} ${BODY}" "$(yes_if [ "${ready_after}" != never ])"
    chk "${what}: the lock is held again" "kage_server_lock_held 1 within 60 s" "$(within 60 held_again; echo "gauge: $(gauge)")" \
        "$(yes_if held_again)"

    # Whether and how the server ended (M5, M6, M7, M8).
    local ends first_at first_code log decided said elapsed
    ends="$(dies "${t}")"
    first_at="$(awk 'NR == 1 { print $1 }' <<< "${ends}")"
    first_code="$(awk 'NR == 1 { print $2 }' <<< "${ends}")"
    log="$(log_since "${t}")"
    said="$(grep -E "server lock|server's lock|another kage server|sessions in the database" <<< "${log}" | cut -c 1-420 | head -n 12)"
    note "ends of the process (epoch - ${t}, code): $(awk -v t="${t}" '{ printf "%d:%s ", $1 - t, $2 }' <<< "${ends}")"
    note "restarts: ${before} -> $(restarts kage)"
    sed 's#postgres://[^ "]*#postgres://...#g; s/^/     | /' <<< "${said}"
    case "${secs}" in
    10)
        chk "${what}: the server never stops (M5)" "no end of the process, no restart" \
            "ends: ${ends:-none}; restarts ${before} -> $(restarts kage)" \
            "$([ -z "${ends}" ] && [ "$(restarts kage)" = "${before}" ] && echo yes)"
        ;;
    40)
        if [ -z "${ends}" ]; then
            chk "${what}: it stays (M6)" "no restart" "restarts ${before} -> $(restarts kage)" "$(yes_if [ "$(restarts kage)" = "${before}" ])"
        else
            chk "${what}: it ends for the lock, with 75 (M6)" "first end: code 75; later ones (starts without a database) 1" \
                "$(tr '\n' ';' <<< "${ends}")" "$(yes_if [ "${first_code}" = 75 ])"
        fi
        ;;
    *)
        chk "${what}: the server ends with code 75 (M7)" "first end: code 75" "$(tr '\n' ';' <<< "${ends:-none}")" \
            "$(yes_if [ "${first_code}" = 75 ])"
        elapsed=none
        [ -z "${first_at}" ] || elapsed=$((first_at - t))
        chk "${what}: when it ends (M7)" "45 to 50 s after the last answer, then within 20 s: 28 to 75 s after the database went" \
            "${elapsed} s" "$([ "${elapsed}" != none ] && [ "${elapsed}" -ge 28 ] && [ "${elapsed}" -le 75 ] && echo yes)"
        decided="$(awk '/Postgres may give the lock to another server soon/ { print $1; exit }' <<< "${log}")"
        local span=none
        if [ -n "${decided}" ] && [ -n "${first_at}" ]; then span=$((first_at - $(date -u -d "${decided}" +%s))); fi
        chk "${what}: from the decision to the end (M7)" "at most 20 s (22 with rounding)" "${span} s" \
            "$([ "${span}" != none ] && [ "${span}" -le 22 ] && echo yes)"
        local age
        age="$(grep -oE 'could not confirm for [0-9]+ s' <<< "${log}" | head -n 1 | grep -oE '[0-9]+')"
        chk "${what}: how long without an answer when it decided (M7)" "40 to 50 s, in the words of first-start.md" \
            "${age:-no such message} $(grep -c "could not confirm that it holds the database's server lock\|could not confirm for" <<< "${log}") lines" \
            "$([ -n "${age}" ] && [ "${age}" -ge 40 ] && [ "${age}" -le 50 ] && echo yes)"
        ;;
    esac
    if [ -n "${ends}" ] && [ "${first_code}" = 75 ]; then
        chk "${what}: the exit message says what became of its sessions (M8)" "ended on the way out, or why not" \
            "$(grep -oE 'holds the lock no more|could not be reached on the way out|could not be ended on the way out' <<< "${log}" | sort -u | tr '\n' ';')" \
            "$(yes_if grep -qE 'holds the lock no more|could not be reached on the way out|could not be ended on the way out' <<< "${log}")"
    fi

    # The work that was under way (M10, M11).
    waited
    if [ "${secs}" -ge 40 ]; then
        local ready_said
        ready_said="$(cat "${OUT}/${r}-ready" 2> /dev/null)"
        chk "${what}: readiness while the database is away (M2)" "503 with checks.database false" "${ready_said:-none}" \
            "$(yes_if grep -q '^503 false ' <<< "${ready_said}")"
    fi
    local sync_answer
    sync_answer="$(cat "${OUT}/${r}-sync" 2> /dev/null)"
    chk "${what}: the caller of the page under way has an answer (M10)" "200, or 500 internal" "${sync_answer:-none}" \
        "$(yes_if grep -qE '^[0-9]+ (200 |500 internal)' <<< "${sync_answer}")"
    if [ "${long}" = 1 ]; then
        local long_answer long_at
        long_answer="$(cat "${OUT}/${r}-long" 2> /dev/null)"
        long_at="${long_answer%% *}"
        note "the caller of the cut page: ${long_answer#* } after $((${long_at:-t} - t)) s"
        chk "${what}: the page being read is cut and its caller let go by the time the server is gone (M7, M10)" \
            "an answer or a closed connection no later than the process ends" \
            "let go after $((${long_at:-t} - t)) s, the process ended after $((${first_at:-t} - t)) s: ${long_answer#* }" \
            "$([ -n "${long_at}" ] && [ -n "${first_at}" ] && [ "${long_at}" -le $((first_at + 3)) ] && echo yes)"
    fi
    if [ "${secs}" -ge 40 ]; then
        local during list
        during="$(cat "${OUT}/${r}-during" 2> /dev/null)"
        list="$(cat "${OUT}/${r}-list" 2> /dev/null)"
        chk "${what}: a fetch sent while the database is away (M3)" "503 unavailable" "${during}" \
            "$(yes_if [ "${during}" = "503 unavailable" ])"
        chk "${what}: a GET under /v1 sent while the database is away (M3)" "503 unavailable, or 408" "${list}" \
            "$(yes_if grep -qE '^(503 unavailable|408 request_timeout)' <<< "${list}")"
        if [ "${mode}" = cut ]; then
            local api_metrics
            api_metrics="$(cat "${OUT}/${r}-metrics" 2> /dev/null)"
            chk "${what}: the API's /metrics during a cut (M3)" "500, as runbooks/api.md says" "${api_metrics}" \
                "$(yes_if [ "${api_metrics}" = 500 ])"
        fi
    fi

    JOB="${job_id}"
    job_end "${job_id}" 420
    chk "${what}: the batch ends with all its pages (M11)" "succeeded, 6 of 6" \
        "$(value '"\(.state), \(.items.succeeded) of \(.items.total); \(.items)"') ${job_id}" \
        "$(yes_if [ "$(value '"\(.state) \(.items.succeeded) \(.items.total)"')" = "succeeded 6 6" ])"
    call GET "/v1/jobs/${job_id}/items"
    chk "${what}: its items, none lost and none twice (M11)" "6 rows, 6 different pages" \
        "$(value '[.items[] | "\(.seq):\(.state):\(.outcome // "-"):\(.error | tostring)"] | join(" ")')" \
        "$(yes_if [ "$(value '"\(.items | length) \([.items[].url] | unique | length)"')" = "6 6" ])"

    local sites counts='' n over=0
    sites="$(pages_seen)"
    for i in 1 2 3 4 5 6; do
        n="$(seen "/${r}-j${i}" "${sites}")"
        counts="${counts} j${i}=${n}"
        if [ "${n}" -lt 1 ] || [ "${n}" -gt 2 ]; then over=1; fi
    done
    chk "${what}: how often the batch's pages were asked for (M11)" "once each; twice only for a page cut or a write lost" \
        "${counts}" "$(yes_if [ "${over}" = 0 ])"
    one="$(seen "/${r}-sync" "${sites}")"
    chk "${what}: the fetched page is not asked for again (M10)" "1" "${one}" "$(yes_if [ "${one}" = 1 ])"
    if [ "${long}" = 1 ]; then
        one="$(seen "/${r}-long" "${sites}")"
        chk "${what}: nor is the cut one (M10)" "1" "${one}" "$(yes_if [ "${one}" = 1 ])"
    fi
    if [ "${secs}" -ge 40 ]; then
        one="$(seen "/${r}-during" "${sites}")"
        chk "${what}: nothing was done for the fetch that was refused (M3)" "0" "${one}" "$(yes_if [ "${one}" = 0 ])"
    fi

    fetch "http://other.qa.test:8091/${r}-after" 2
    chk "${what}: a new page afterwards (M12)" "200 ok" "HTTP ${STATUS} $(value '"\(.outcome // .code) \(.reason // "")"')" \
        "$(yes_if [ "${STATUS} $(value .outcome)" = "200 ok" ])"
}

up KAGE__SERVER__METRICS_BIND=0.0.0.0:9090 KAGE__JOBS__LEASE=1m || exit 3
docker events --filter "container=$(_container kage)" --filter event=die \
    --format '{{.Time}} {{.Action}} {{.Actor.Attributes.exitCode}}' > "${EVENTS}" &
EVENTS_PID=$!
must until_true 30 "the metrics listener says the lock is held" held_again

round s10 stop 10
round c10 cut 10
round s40 stop 40
round c40 cut 40
round s70 stop 70
round c70 cut 70
finish
