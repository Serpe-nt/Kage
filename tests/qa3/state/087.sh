#!/usr/bin/env bash
# try: batches of 20 pages while one table takes no writes for 45 s, and while the database is stopped for 20 s
# limit: 25m
#
# 1. persona_domain_state is locked (reads go on) while two pages are under way,
#    then a batch of 20 comes, so that a persona's turn is booked behind the lock.
# 2. The same lock on domain_breakers, taken while a batch is under way.
# 3. The database is stopped for 20 s while a batch is under way.
# No page should fail for any of it, least of all one its site was never asked
# for. The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# <path> <delay in ms>: what the responder says to it, on any host; * is every other.
says() { page "{\"path\":\"$1\",\"body\":\"<h1>A page</h1><p>A page with some words to read, and a few more.</p>\",\"delay_ms\":$2}"; }
# <prefix>: a batch of 20 pages, /<prefix>-1 to -20, over page-a.test to page-f.test.
batch() {
    local sites=(a b c d e f) urls="" n
    for n in $(seq 1 20); do
        urls="${urls:+${urls},}\"http://page-${sites[$(((n - 1) % 6))]}.test:8091/$1-${n}\""
    done
    echo "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2}}"
}
# <table>: locks it against writes for 45 s, from a session of its own.
hold() {
    sql "BEGIN; LOCK TABLE $1 IN EXCLUSIVE MODE; SELECT pg_sleep(45); COMMIT;" > "${OUT}/lock-$1.txt" 2>&1 &
    LOCK_PID=$!
}
held() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE relation = '$1'::regclass AND mode = 'ExclusiveLock' AND granted")" = 1 ]; }
gone() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE relation = '$1'::regclass AND mode = 'ExclusiveLock' AND granted")" = 0 ]; }
# How many of Kage's sessions wait for the table.
waiters() { sql "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid WHERE l.relation = '$1'::regclass AND NOT l.granted AND a.application_name LIKE 'kage %'"; }
waited_for() { [ "$(waiters "$1")" -ge 1 ]; }
show_waiters() {
    note "waiting for $1 at $(date -u +%T): $(sql "SELECT round(extract(epoch FROM now() - a.query_start)) || ' s ' || regexp_replace(left(a.query, 70), '\s+', ' ', 'g') FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid WHERE l.relation = '$1'::regclass AND NOT l.granted" | tr '\n' ';')"
}
# <job>: its items, one row each.
table() {
    sql "SELECT i.seq, coalesce(r.url, i.input->>'url'), i.state, coalesce(i.error, '-'), coalesce(i.outcome, '-'),
            coalesce(i.waits_for, '-'), i.claims, count(a.id),
            coalesce(string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason, '-'), ' ' ORDER BY a.n), '-'),
            coalesce(to_char(i.started_at, 'HH24:MI:SS'), '-'), coalesce(to_char(i.finished_at, 'HH24:MI:SS'), '-')
        FROM job_items i LEFT JOIN requests r ON r.id = i.request_id LEFT JOIN attempts a ON a.request_id = r.id
        WHERE i.job_id = '$1' GROUP BY i.id, r.url ORDER BY i.seq"
}
# <job>: prints its table with what the sites were asked, and leaves ROWS (how
# many), FAILED (items that failed) and UNASKED (those of them never asked for).
read_items() {
    local seen seq url state rest path times
    ROWS=0 FAILED="" UNASKED=""
    seen="$(pages_seen)"
    note "job $1: seq|url|state|error|outcome|waits_for|claims|attempts|n:outcome:reason|started|finished|asked"
    while IFS='|' read -r seq url state rest; do
        [ -n "${seq}" ] || continue
        ROWS=$((ROWS + 1))
        path="/${url##*/}"
        times="$(asked "${path}" "${seen}")"
        note "${seq}|${url}|${state}|${rest}|${times}"
        if [ "${state}" = failed ]; then
            FAILED="${FAILED:+${FAILED} }${path}"
            if [ "${times}" = 0 ]; then UNASKED="${UNASKED:+${UNASKED} }${path}"; fi
        fi
    done <<< "$(table "$1")"
}
# <pattern>: the paths that match it and were asked more than once.
twice() { pages_seen | jq --raw-output '.[].url' | grep -E "$1" | sort | uniq -d | tr '\n' ' '; }
under_way() { [ "$(pages_seen | jq --arg p "/$1-" '[.[] | select(.url | startswith($p))] | length')" -ge "$2" ]; }
# <number>: the server answers /readyz.
readyz_is() { CALL_LIMIT=10 call GET /readyz '' ''; expect 200 "$1"; }
RESTARTS="$(restarts kage)"

echo "==> round 1: persona_domain_state takes no writes"
says '*' 1000
says /warm-1 20000
says /warm-2 20000
job '{"type":"batch","urls":["http://page-e.test:8091/warm-1","http://page-f.test:8091/warm-2"],"defaults":{"level":2}}'
must expect 201 "the warm batch is taken"
J_WARM="${JOB}"
warm_asked() { [ "$(pages_seen | jq '[.[] | select(.url | startswith("/warm-"))] | length')" -ge 2 ]; }
must until_true 90 "two pages are under way" warm_asked
hold persona_domain_state
must until_true 15 "the lock on persona_domain_state is held" held persona_domain_state
note "locked at $(date -u +%T)"
job "$(batch r1)"
must expect 201 "2. round 1: a batch is accepted while persona_domain_state is locked"
J1="${JOB}"
until_true 15 "a turn waits behind the lock" waited_for persona_domain_state
turn="${HELD}"
# Nothing of the two warm pages is written yet, so what waits is no answer of theirs.
warm_written="$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J_WARM}'")"
show_waiters persona_domain_state
if [ "${turn}" = true ] && [ "${warm_written}" = 0 ]; then
    pass "round 1: a turn was given while the lock was held"
else
    not_met "round 1: a turn was given while the lock was held (waiter seen: ${turn}, warm attempts written: ${warm_written})"
fi
readyz_is "1. round 1: /readyz answers 200 under the lock"
call GET "/v1/jobs/${J1}"
expect 200 "2. round 1: the job is read under the lock"
# Past the store's 30 s for a statement, and past the two warm answers.
sleep 33
held persona_domain_state && note "still locked at $(date -u +%T)"
show_waiters persona_domain_state
note "items before the lock goes: $(sql "SELECT state, coalesce(error, '-'), coalesce(waits_for, '-'), count(*) FROM job_items WHERE job_id = '${J1}' GROUP BY 1, 2, 3" | tr '\n' ' ')"
must until_true 60 "the lock is gone" gone persona_domain_state
wait "${LOCK_PID}"
note "unlocked at $(date -u +%T); psql said: $(tr '\n' ' ' < "${OUT}/lock-persona_domain_state.txt")"
job_end "${J1}" 400
note "$(head -c 600 <<< "${BODY}")"
check "6. round 1: the job succeeded with all 20 pages" '.state == "succeeded" and .items.succeeded == 20'
job_end "${J_WARM}" 120
check "6. round 1: so did the two pages that were under way" '.state == "succeeded" and .items.succeeded == 2'
read_items "${J1}"
equal "round 1: the table has the 20 items" "${ROWS}" 20
equal "3. round 1: no page failed for the lock" "${FAILED}" ""
equal "4. round 1: no page failed without its site having been asked" "${UNASKED}" ""
read_items "${J_WARM}"
equal "5. round 1: no page was asked for twice" "$(twice '^/(r1|warm)-')" ""

echo "==> round 2: domain_breakers takes no writes"
says '*' 3000
job "$(batch r2)"
must expect 201 "the second batch is taken"
J2="${JOB}"
must until_true 90 "three pages of it were asked for" under_way r2 3
hold domain_breakers
must until_true 15 "the lock on domain_breakers is held" held domain_breakers
note "locked at $(date -u +%T)"
until_true 25 "a write waits behind the lock on domain_breakers" waited_for domain_breakers
show_waiters domain_breakers
readyz_is "1. round 2: /readyz answers 200 under the lock"
call GET "/v1/jobs/${J2}"
expect 200 "2. round 2: the job is read under the lock"
sleep 30
show_waiters domain_breakers
must until_true 60 "the lock is gone" gone domain_breakers
wait "${LOCK_PID}"
note "unlocked at $(date -u +%T)"
job_end "${J2}" 400
check "6. round 2: the job succeeded with all 20 pages" '.state == "succeeded" and .items.succeeded == 20'
read_items "${J2}"
equal "round 2: the table has the 20 items" "${ROWS}" 20
equal "3. round 2: no page failed for the lock" "${FAILED}" ""
equal "4. round 2: no page failed without its site having been asked" "${UNASKED}" ""
equal "5. round 2: no page was asked for twice" "$(twice '^/r2-')" ""

echo "==> round 3: the database is stopped for 20 s"
says '*' 5000
job "$(batch r3)"
must expect 201 "the third batch is taken"
J3="${JOB}"
must until_true 90 "three pages of it were asked for" under_way r3 3
open="$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J3}' AND state IN ('queued', 'running')")"
if [ "${open}" -ge 4 ]; then pass "round 3: the database stops with ${open} items open"; else not_met "round 3: the database stops with work left (${open} open)"; fi
svc stop postgres > /dev/null 2>&1
note "stopped at $(date -u +%T)"
# The 20 s are the outage that is tried.
sleep 20
note "asked meanwhile: $(pages_seen | jq '[.[] | select(.url | startswith("/r3-"))] | length') requests of the third batch so far"
svc start postgres > /dev/null 2>&1
note "started at $(date -u +%T)"
database_back() { [ "$(sql "SELECT 1")" = 1 ]; }
must until_true 90 "the database answers again" database_back
server_ready() { CALL_LIMIT=5 call GET /readyz '' ''; [ "${STATUS}" = 200 ]; }
until_true 90 "the server is ready again" server_ready
equal "7. the server is ready after the 20 s stop" "${HELD}" true
equal "7. and it did not exit meanwhile" "$(restarts kage)" "${RESTARTS}"
note "items once the database is back: $(sql "SELECT state, coalesce(error, '-'), coalesce(waits_for, '-'), count(*) FROM job_items WHERE job_id = '${J3}' GROUP BY 1, 2, 3" | tr '\n' ' ')"
job_end "${J3}" 400
check "8. round 3: the job succeeded with all 20 pages" '.state == "succeeded" and .items.succeeded == 20'
read_items "${J3}"
equal "round 3: the table has the 20 items" "${ROWS}" 20
equal "8. round 3: no page failed for the stop" "${FAILED}" ""
equal "9. round 3: no page failed without its site having been asked" "${UNASKED}" ""
note "pages of round 3 asked for more than once (allowed where the answer could not be stored): $(twice '^/r3-')"

echo "==> what the server said"
log="$(klog kage)"
note "lines 'an attempt could not be counted': $(grep -c 'an attempt could not be counted' <<< "${log}")"
grep 'an attempt could not be counted' <<< "${log}" | head -n 10 | cut -c 1-500
note "lines 'could not be written; it waits': $(grep -c 'could not be written; it waits' <<< "${log}")"
note "lines 'what sites answered waits to be written': $(grep -c 'what sites answered waits to be written' <<< "${log}")"
note "lines 'a scheduler pass failed': $(grep -c 'a scheduler pass failed' <<< "${log}")"
equal "the server did not panic" "$(grep -c 'panicked' <<< "${log}")" 0
finish
