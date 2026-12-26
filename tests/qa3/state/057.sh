#!/usr/bin/env bash
# try: Postgres restarts three times (a restart, a kill, a stop) while a batch of 40 pages is read
# limit: 22m
#
# All 40 pages should end with a result, the job's counters should be right, no
# request should stay open, and no page should be asked for again but one that
# was under way at a restart. The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

page '{"path":"*","body":"<h1>A page</h1><p>A page with some words to read, and a few more.</p>","delay_ms":5000}'

urls=""
sites=(a b c d e f)
for n in $(seq 1 40); do
    urls="${urls:+${urls},}\"http://page-${sites[$(((n - 1) % 6))]}.test:8091/p-${n}\""
done

now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
started() { docker inspect --format '{{.State.StartedAt}}' "$(_container "$1")"; }
database_back() { [ "$(sql "SELECT 1")" = 1 ]; }
# The server's lock on its database: an advisory lock of a session of Kage's.
locked() { [ "$(sql "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid WHERE l.locktype = 'advisory' AND l.granted AND a.application_name LIKE 'kage %'")" = 1 ]; }
server_ready() { CALL_LIMIT=12 call GET /readyz '' ''; [ "${STATUS}" = 200 ]; }
job_read() { CALL_LIMIT=12 call GET "/v1/jobs/${J}"; [ "${STATUS}" = 200 ]; }
asked_paths() { pages_seen | jq --raw-output '.[].url | select(startswith("/p-"))' | sort -u; }
ended_count() { sql "SELECT count(*) FROM job_items WHERE job_id = '${J}' AND state IN ('succeeded', 'failed', 'cancelled')"; }
ended_paths() {
    sql "SELECT regexp_replace(coalesce(r.url, i.input->>'url'), '^.*/', '/') FROM job_items i LEFT JOIN requests r ON r.id = i.request_id
        WHERE i.job_id = '${J}' AND i.state IN ('succeeded', 'failed', 'cancelled')" | sort -u
}
# Asked of its site, and its item not ended.
under_way() { comm -23 <(asked_paths) <(ended_paths); }
# <n>: that many items have ended and a page is on its way, or too few are left to wait for.
ripe() {
    local over
    over="$(ended_count)"
    if [ "${over:-0}" -gt 36 ]; then return 0; fi
    [ "${over:-0}" -ge "$1" ] && [ "$(under_way | grep -c .)" -ge 1 ]
}

job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2},\"webhook\":{\"url\":\"${HOOKS}/057\",\"secret\":\"${HOOK_SECRET}\"}}"
must expect 201 "the batch of 40 pages is taken"
J="${JOB}"
RESTARTS="$(restarts kage)"
STARTED="$(started kage)"
note "job ${J}; kage started at ${STARTED}, ${RESTARTS} restarts"
: > "${OUT}/windows.jsonl"

# <n> <items ended before it> <restart|kill|stop>
round() {
    local n="$1" how="$3" over open ended flying stop back before began
    echo "==> restart ${n} of Postgres: ${how}"
    until_true 240 "restart ${n}: $2 pages have ended and one is under way" ripe "$2"
    over="$(ended_count)"
    open=$((40 - over))
    ended="$(ended_paths)"
    flying="$(under_way | tr '\n' ' ')"
    if [ "${open}" -ge 4 ] && [ -n "${flying}" ]; then
        pass "restart ${n}: it comes with ${open} items open and pages under way"
    else
        not_met "restart ${n}: it comes with work left and a page under way (${open} open, under way: ${flying:-none})"
    fi
    note "ended: ${over}; under way: ${flying:-none}"
    before="$(started postgres)"
    stop="$(now)"
    began="${SECONDS}"
    case "${how}" in
    restart) svc restart postgres > /dev/null 2>&1 ;;
    kill)
        local count
        count="$(restarts postgres)"
        crash postgres
        killed() { [ "$(restarts postgres)" -gt "${count}" ]; }
        must until_true 60 "restart ${n}: the database is started again" killed
        ;;
    stop)
        svc stop postgres > /dev/null 2>&1
        # Both at once: the server stops by itself when its lock is unconfirmed for 40 s.
        (CALL_LIMIT=14 call GET "/v1/jobs/${J}"; echo "${STATUS}|$(value .code)|${TOOK}" > "${OUT}/down-job") &
        (CALL_LIMIT=14 call GET /readyz '' ''; echo "${STATUS}|${TOOK}" > "${OUT}/down-ready") &
        wait
        svc start postgres > /dev/null 2>&1
        ;;
    esac
    must until_true 90 "restart ${n}: the database answers again" database_back
    back="$(date -u -d '+5 seconds' +%Y-%m-%dT%H:%M:%S.%3NZ)"
    note "stopped at ${stop}, answering again after $((SECONDS - began)) s"
    if [ "$(started postgres)" != "${before}" ]; then pass "restart ${n}: Postgres was started anew"; else not_met "restart ${n}: Postgres was started anew"; fi
    jq --null-input --compact-output --arg stop "${stop}" --arg back "${back}" --arg ended "${ended}" \
        '{stop: $stop, back: $back, ended: ($ended | split("\n"))}' >> "${OUT}/windows.jsonl"
    if [ "${how}" = stop ]; then
        local status code took
        IFS='|' read -r status code took < "${OUT}/down-job"
        note "with the database stopped: GET the job: HTTP ${status} ${code} after ${took} s; /readyz (status|seconds): $(cat "${OUT}/down-ready")"
        if [ "${status}" = 000 ]; then
            not_met "3. GET of the job with the database stopped was answered within 14 s"
        else
            case "${status} ${code}" in
            "503 unavailable" | "408 request_timeout") pass "3. GET of the job with the database stopped is ${status} ${code}" ;;
            *) fail "3. GET of the job with the database stopped is 503 unavailable or 408 request_timeout" "got: HTTP ${status} ${code}" ;;
            esac
        fi
    fi
    until_true 60 "restart ${n}: the server holds its lock again" locked
    equal "2. restart ${n}: the server holds its database lock again" "${HELD}" true
    until_true 90 "restart ${n}: /readyz is 200" server_ready
    equal "2. restart ${n}: /readyz answers 200 again" "${HELD}" true
    until_true 30 "restart ${n}: the job is read" job_read
    equal "3. restart ${n}: the job can be read again" "${HELD}" true
    note "job: $(jq --compact-output '{state, error, items}' <<< "${BODY}" 2> /dev/null)"
    note "items: $(sql "SELECT state, coalesce(error, '-'), coalesce(waits_for, '-'), count(*) FROM job_items WHERE job_id = '${J}' GROUP BY 1, 2, 3" | tr '\n' ' ')"
    equal "1. restart ${n}: Kage did not exit and was not started again (start, restarts)" "$(started kage), $(restarts kage)" "${STARTED}, ${RESTARTS}"
    AFTER="$(ended_count)"
}

# <wanted> : the threshold of the next round, three pages past the last at least.
threshold() { if [ "$((AFTER + 3))" -gt "$1" ]; then echo $((AFTER + 3)); else echo "$1"; fi; }

round 1 4 restart
round 2 "$(threshold 14)" kill
round 3 "$(threshold 24)" stop

echo "==> the end of the job"
job_end "${J}" 600
note "$(jq --compact-output '{state, error, items, started_at, finished_at, paused}' <<< "${BODY}" 2> /dev/null)"
JOB_BODY="${BODY}"
row="$(sql "SELECT state, coalesce(error, '-'), items_total, items_succeeded, items_failed, items_cancelled, lost_leases FROM jobs WHERE id = '${J}'")"
note "jobs row (state|error|total|succeeded|failed|cancelled|lost_leases): ${row}"
check "9. the job did not end as failed, and names no error such as worker_lost" '(.state == "succeeded" or .state == "partial") and .error == null' "${JOB_BODY}"

echo "==> every page"
seen="$(pages_seen)"
printf '%s\n' "${seen}" | jq '[.[] | select(.url | startswith("/p-")) | {at, host, url}]' > "${OUT}/asked.json"
BAD="" KNOWN="" ROWS=0 KNOWN_N=0
note "seq|path|item|error|outcome|reason|waits_for|claims|n:outcome:reason of attempts|asked"
while IFS='|' read -r seq path state error outcome reason rest; do
    [ -n "${seq}" ] || continue
    ROWS=$((ROWS + 1))
    times="$(asked "${path}" "${seen}")"
    note "${seq}|${path}|${state}|${error}|${outcome}|${reason}|${rest}|${times}"
    if [ "${state}" = succeeded ] && [ "${outcome}" = ok ]; then continue; fi
    if [ "${times}" = 0 ] && [[ "${error} ${reason}" == *no_persona* ]]; then
        KNOWN="${KNOWN:+${KNOWN} }${path}"
        KNOWN_N=$((KNOWN_N + 1))
    else
        BAD="${BAD:+${BAD} }${path}(${state},${outcome},${reason},asked=${times})"
    fi
done <<< "$(sql "SELECT i.seq, regexp_replace(coalesce(r.url, i.input->>'url'), '^.*/', '/'), i.state, coalesce(i.error, '-'),
        coalesce(s.outcome, '-'), coalesce(s.reason, '-'), coalesce(i.waits_for, '-'), i.claims,
        coalesce((SELECT string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason, '-'), ' ' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id), '-')
    FROM job_items i LEFT JOIN requests r ON r.id = i.request_id LEFT JOIN results s ON s.request_id = r.id
    WHERE i.job_id = '${J}' ORDER BY i.seq")"
equal "4. the job has its 40 items" "${ROWS}" 40
equal "4. every page was read (but for turns the database did not book, see the next check)" "${BAD}" ""
equal "4. no page failed as no_persona unasked (known: a turn the database did not book)" "${KNOWN}" ""

echo "==> the counters and the webhook"
items="$(sql "SELECT count(*), count(*) FILTER (WHERE state = 'succeeded'), count(*) FILTER (WHERE state = 'failed'),
        count(*) FILTER (WHERE state = 'cancelled'), count(*) FILTER (WHERE state IN ('queued', 'running'))
    FROM job_items WHERE job_id = '${J}'")"
equal "5. the job's counters are its items' states (total|succeeded|failed|cancelled|pending)" \
    "$(value '.items | "\(.total)|\(.succeeded)|\(.failed)|\(.cancelled)|\(.pending)"' "${JOB_BODY}")" "${items}"
if [ "${KNOWN_N}" = 0 ]; then
    check "5. the job succeeded with 40 of 40" \
        '.state == "succeeded" and .items == {total: 40, succeeded: 40, failed: 0, cancelled: 0, pending: 0}' "${JOB_BODY}"
else
    skip "5. the job succeeded with 40 of 40: not judged, ${KNOWN_N} turns the database did not book (known)"
fi
call GET "/v1/jobs/${J}/items?limit=200"
check "5. the list of items has 40, all over and each with its result" \
    '(.items | length) == 40 and .next_cursor == null and ([.items[] | select((.state == "queued" or .state == "running") or .result == null)] | length) == 0'
delivered() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id = '${J}' AND event <> 'job.progress' AND state = 'delivered'")" -ge 1 ]; }
until_true 90 "the job's end reached its receiver" delivered
events="$(sql "SELECT event, state, attempts FROM webhook_deliveries WHERE job_id = '${J}' ORDER BY created_at" | tr '\n' ' ')"
note "deliveries (event|state|attempts): ${events}"
hooks="$(hooks_seen)"
note "received: $(jq --compact-output '[.[] | {event, delivery, answered, verified}]' <<< "${hooks}")"
equal "5. one job.completed was made for the job" "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id = '${J}' AND event = 'job.completed'")" 1
equal "5. one job.completed came to the receiver (by its delivery id)" \
    "$(jq '[.[] | select(.event == "job.completed") | .delivery] | unique | length' <<< "${hooks}")" 1

echo "==> requests and results"
equal "6. 40 items name 40 requests" "$(sql "SELECT count(request_id), count(DISTINCT request_id) FROM job_items WHERE job_id = '${J}'")" "40|40"
equal "6. no page of the job has two requests" "$(sql "SELECT url, count(*) FROM requests WHERE job_id = '${J}' GROUP BY url HAVING count(*) > 1" | tr '\n' ' ')" ""
note "requests of the job: $(sql "SELECT count(*) FROM requests WHERE job_id = '${J}'")"
MISSING="" read_ok=0
for id in $(sql "SELECT request_id FROM job_items WHERE job_id = '${J}' AND request_id IS NOT NULL ORDER BY seq"); do
    call GET "/v1/results/${id}"
    if [ "${STATUS}" = 200 ]; then read_ok=$((read_ok + 1)); else MISSING="${MISSING} ${id}:${STATUS}:$(value .code)"; fi
done
equal "6. every one of the 40 results can be read" "${read_ok}${MISSING}" 40
none_open() { [ "$(sql "SELECT count(*) FROM requests WHERE finished_at IS NULL")" = 0 ]; }
for _ in $(seq 1 60); do
    if none_open; then break; fi
    sleep 1
done
equal "7. no request row stays open (job|url|created)" \
    "$(sql "SELECT coalesce(job_id::text, '-'), url, created_at FROM requests WHERE finished_at IS NULL ORDER BY created_at")" ""

echo "==> what was asked for twice"
seen="$(pages_seen)"
note "restarts (stop, back + 5 s, items ended before): $(jq --compact-output '{stop, back, ended: (.ended | length)}' "${OUT}/windows.jsonl" | tr '\n' ' ')"
note "asked more than once: $(jq --compact-output '[.[] | select(.url | startswith("/p-"))] | group_by(.url) | map(select(length > 1) | {url: .[0].url, at: map(.at)})' <<< "${seen}")"
# Allowed: asked by the time the database answered again, not ended at the stop, asked again after it.
stray="$(jq --raw-output --slurpfile w "${OUT}/windows.jsonl" '
    [.[] | select(.url | startswith("/p-"))] | group_by(.url)[] | select(length > 1) | .[0].url as $u | (map(.at) | sort) as $at
    | range(1; $at | length) as $i
    | select([$w[] | select($at[$i - 1] <= .back and $at[$i] >= .stop and (.ended | index($u) | not))] | length == 0)
    | "\($u) asked at \($at[$i - 1]) and again at \($at[$i])"' <<< "${seen}")"
equal "8. no page was asked for again but one under way at a restart" "${stray}" ""
stored="$(jq --raw-output --slurpfile w "${OUT}/windows.jsonl" '
    . as $log | $w[] as $x | $x.ended[] as $u | $log[] | select(.url == $u and .at > $x.stop)
    | "\($u): ended before the stop at \($x.stop), asked at \(.at)"' <<< "${seen}")"
equal "8. no page that had ended before a restart was asked for after it" "${stored}" ""
equal "8. every page was asked for (but the known turns not booked)" "$(($(asked_paths | grep -c .) + KNOWN_N))" 40

echo "==> what the server said"
log="$(klog kage)"
note "warnings and errors, by message:"
jq --raw-input --raw-output 'fromjson? | select(.level == "WARN" or .level == "ERROR") | "\(.level) \(.fields.message // .message)"' <<< "${log}" \
    | sort | uniq -c | sort -rn | head -n 30
equal "1. the server did not panic" "$(grep -c 'panicked' <<< "${log}")" 0
finish
