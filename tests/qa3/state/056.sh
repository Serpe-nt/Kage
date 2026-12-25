#!/usr/bin/env bash
# try: a server frozen and cut off past jobs.lease while another serves the database, then woken
# limit: 25m
#
# A (`kage`) works a batch and has two callers waiting. It is frozen, then also
# out of reach of Postgres, as a host that sleeps. B (`kage2`) takes over. A
# wakes while B works a second batch. A should ask no site, write nothing and
# end by itself; B's work should be whole. The numbers are the sentences of the
# try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

# A stays ended, so that its exit code can be read.
printf 'services:\n  kage:\n    restart: "no"\n' > "${OUT}/norestart.yaml"
# The wall time of a fetch is shorter than the sleep.
up "--overlay=${OUT}/norestart.yaml" KAGE__JOBS__LEASE=10s KAGE__SCHEDULER__SYNC_WALL_TIME=60s || exit 3

# await <seconds> <command ...>: true once the command succeeds.
await() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
# What the responder was asked for, as host and path, one line a request.
keys() { pages_seen | jq --raw-output '.[] | .host + .url'; }
# How often the first batch's pages and the callers' pages were asked for.
asked_a() { keys | grep -E '/(p[12]|sync-[12])$' | sort | uniq -c; }
asked_count() { keys | grep -c -E "$1"; }
key_of() { sed -e 's~^http://~~' -e 's~:8091~~'; }
batch() { # batch <path> <path> [more members]
    local urls="" site path
    for site in a b c d e f; do
        for path in "$1" "$2"; do urls="${urls:+${urls},}\"http://page-${site}.test:8091${path}\""; done
    done
    echo "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2}${3:+,$3}}"
}

for path in p1 p2 q1 q2 sync-1 sync-2; do
    page "{\"path\":\"/${path}\",\"body\":\"<h1>Page ${path}</h1><p>A page with some words to read, and a few more.</p>\",\"delay_ms\":5000}"
done
page '{"path":"/after-chromium","body":"<h1>After</h1><p>A page read once all is over.</p>"}'
page '{"path":"/after-firefox","body":"<h1>After</h1><p>A page read once all is over.</p>"}'

echo "==> A at work: a batch of 12 pages, and two callers who wait"
job "$(batch /p1 /p2 "\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}")"
must expect 201 "the first batch is taken"
J1="${JOB}"
A_APP="$(sql "SELECT application_name FROM pg_stat_activity WHERE datname = current_database() AND application_name LIKE 'kage %' LIMIT 1")"
[ -n "${A_APP}" ] || { fail "A's sessions are found by their name"; finish; }
three_under_way() { [ "$(asked_count '/p[12]$')" -ge 3 ]; }
must until_true 90 "three pages of the batch were asked for" three_under_way
( CALL_LIMIT=400 fetch http://other.qa.test:8091/sync-1 2; echo "${STATUS} $(printf '%s' "${BODY}" | head -c 600)" > "${OUT}/sync-1" ) &
S1=$!
( CALL_LIMIT=400 fetch http://page-a.test:8091/sync-2 2; echo "${STATUS} $(printf '%s' "${BODY}" | head -c 600)" > "${OUT}/sync-2" ) &
S2=$!
callers_stored() { [ "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/sync-%'")" = 2 ]; }
await 4 callers_stored || note "the callers' requests were not both stored when A was frozen"
svc pause kage > /dev/null 2>&1
FROZEN="${SECONDS}"
asked_at_freeze="$(keys | grep -E '/p[12]$' | sort -u)"
done_at_freeze="$(sql "SELECT r.url FROM job_items i JOIN requests r ON r.id = i.request_id WHERE i.job_id = '${J1}' AND i.state = 'succeeded'" | key_of | sort)"
under_way="$(comm -23 <(printf '%s\n' "${asked_at_freeze}") <(printf '%s\n' "${done_at_freeze}"))"
note "items at the freeze: $(sql "SELECT state, count(*) FROM job_items WHERE job_id = '${J1}' GROUP BY state ORDER BY state" | tr '\n' ' ')"
note "asked and not done at the freeze: $(echo ${under_way})"
callers_asked="$(asked_count '/sync-[12]$')"
note "callers' pages asked for before the freeze: ${callers_asked} of 2"
[ "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J1}' AND state IN ('queued', 'running')")" -ge 4 ] \
    || { not_met "A was frozen with work left to do"; svc unpause kage > /dev/null 2>&1; finish; }

echo "==> 1. frozen only: the database still has A's sessions"
lease_over() { [ "$(sql "SELECT lease_until < now() FROM jobs WHERE id = '${J1}'")" = t ]; }
must until_true 60 "the lease of A's job ran out" lease_over
second define
second start
refused() { [[ "$(klog kage2)" == *'another kage server is running on this database'* ]]; }
if await 60 refused; then pass "1. B is refused while A is only frozen, past the lease"; else fail "1. B is refused while A is only frozen, past the lease" "$(klog kage2 | tail -n 8)"; fi
equal "1. the job is still running, A's" "$(sql "SELECT state FROM jobs WHERE id = '${J1}'")" running

echo "==> 2. out of reach as well"
cut_off kage postgres
CUT="${SECONDS}"
lock_free() {
    [ "$(sql "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted AND objsubid = 1 AND ((classid::bigint << 32) | objid::bigint) = x'6b61676573657276'::bigint")" = 0 ]
}
if await 150 lock_free; then
    pass "2. Postgres let A's lock go, $((SECONDS - CUT)) s after the cut"
else
    fail "2. Postgres lets A's lock go about a minute after it last answered" "still held $((SECONDS - CUT)) s after the cut"
    finish
fi
a_gone() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE application_name = '${A_APP}'")" = 0 ]; }
if await 60 a_gone; then pass "2. and no session of A's is left, $((SECONDS - CUT)) s after the cut"; else fail "2. no session of A's is left" "$(sql "SELECT state, wait_event, left(query, 100) FROM pg_stat_activity WHERE application_name = '${A_APP}'")"; fi

echo "==> 3, 4, 5. B takes over"
second start
if second wait; then pass "3. B starts and is ready"; else fail "3. B starts and is ready" "$(klog kage2 | tail -n 20)"; finish; fi
SERVER=2 job_end "${J1}" 300
check "4. B finished A's batch, all 12 items" '.state == "succeeded" and .items.succeeded == 12'
equal "4. every item ended ok" "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J1}' AND state = 'succeeded' AND outcome = 'ok'")" 12
equal "4. no request of the batch is left open" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${J1}' AND finished_at IS NULL")" 0
note "attempts of the first batch that were not ok: $(sql "SELECT r.url, a.n, a.outcome, a.reason FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J1}' AND a.outcome <> 'ok' ORDER BY r.url, a.n" | tr '\n' ' ')"
completed() { hooks_seen | jq --arg id "${J1}" "[.[] | select(.body.job.id == \$id and .event == \"job.completed\" and .answered == 204)] | length"; }
told() { [ "$(completed)" -ge 1 ]; }
await 60 told || note "no webhook yet"
equal "4. one job.completed was taken by the receiver" "$(completed)" 1
twice="$(keys | grep -E '/p[12]$' | sort | uniq -c | awk '$1 > 1 { print $2 }')"
note "pages asked more than once: $(echo ${twice})"
equal "5. only pages under way at the freeze were asked again" "$(echo $(comm -23 <(printf '%s\n' "${twice}") <(printf '%s\n' "${under_way}")))" ""
equal "5. no page was asked three times" "$(keys | grep -E '/p[12]$' | sort | uniq -c | awk '$1 > 2' | wc -l | tr -d ' ')" 0

echo "==> B works a second batch, and A wakes"
SERVER=2 job "$(batch /q1 /q2)"
must expect 201 "the second batch is taken by B"
J2="${JOB}"
second_under_way() { [ "$(asked_count '/q[12]$')" -ge 2 ]; }
must until_true 90 "B has pages of the second batch under way" second_under_way

# Every statement, without its values, so that what A sends is seen by its name.
sql "ALTER SYSTEM SET log_parameter_max_length = 0" > /dev/null
sql "ALTER SYSTEM SET log_line_prefix = '%m [%p] <%a> '" > /dev/null
sql "ALTER SYSTEM SET log_statement = 'all'" > /dev/null
sql "SELECT pg_reload_conf()" > /dev/null
must equal "the database logs statements" "$(sql "SHOW log_statement")" all

# The rows of the first batch and of the callers' requests, each as a digest.
MINE="(r.job_id = '${J1}' OR r.url LIKE '%/sync-%')"
rows() {
    sql "SELECT 'jobs ' || j.id || ' ' || md5(j::text) FROM jobs j WHERE j.id = '${J1}' OR j.origin = 'sync_overflow'
        UNION ALL SELECT 'job_items ' || i.id || ' ' || md5(i::text) FROM job_items i WHERE i.job_id = '${J1}'
        UNION ALL SELECT 'requests ' || r.id || ' ' || md5(r::text) FROM requests r WHERE ${MINE}
        UNION ALL SELECT 'attempts ' || a.id || ' ' || md5(a::text) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE ${MINE}
        UNION ALL SELECT 'results ' || s.id || ' ' || md5(s::text) FROM results s JOIN requests r ON r.id = s.request_id WHERE ${MINE}
        UNION ALL SELECT 'webhook_deliveries ' || w.id || ' ' || md5(w::text) FROM webhook_deliveries w WHERE w.job_id = '${J1}'
        ORDER BY 1"
}
rows_before="$(rows)"
asks_before="$(asked_a)"
site_before="$(site_seen | jq length)"
heal kage postgres
svc unpause kage > /dev/null 2>&1
WOKE="${SECONDS}"
note "A slept $((WOKE - FROZEN)) s"

a_ended() { [ "$(docker inspect --format '{{.State.Status}}' "$(_container kage)")" = exited ]; }
if await 60 a_ended; then
    took=$((SECONDS - WOKE))
    if [ "${took}" -le 30 ]; then pass "9. A ended by itself, ${took} s after it woke"; else fail "9. A ends within 20 s of its decision" "${took} s after it woke"; fi
    equal "9. with exit code 1: another server holds the lock" "$(exit_code kage)" 1
else
    fail "9. A ends by itself" "still running 60 s after it woke: $(klog kage | tail -n 15)"
fi

echo "==> 11. the callers who waited at A"
wait "${S1}" "${S2}"
note "the callers had their answers at the latest $((SECONDS - WOKE)) s after A woke"
for n in 1 2; do
    answer="$(cat "${OUT}/sync-${n}")"
    note "caller ${n}: ${answer}"
    if [ "${callers_asked}" -ge 2 ]; then
        skip "11. caller ${n}: both pages were asked for before the freeze"
    elif [ "${answer%% *}" != 000 ]; then
        pass "11. caller ${n} got an HTTP answer (${answer%% *})"
    else
        fail "11. caller ${n} got an HTTP answer" "the connection ended without one"
    fi
done

sql "ALTER SYSTEM RESET log_statement" > /dev/null
sql "SELECT pg_reload_conf()" > /dev/null

echo "==> 10. what A said"
a_log="$(klog kage)"
tail -n 25 <<< "${a_log}"
if grep -q 'another kage server took this database' <<< "${a_log}" && grep -q 'another kage server is running on this database.*stopped writing' <<< "${a_log}"; then
    pass "10. A says that another server took the lock and that it stopped writing"
else
    fail "10. A says that another server took the lock and that it stopped writing"
fi
equal "10. and it did not panic" "$(grep -c 'panicked' <<< "${a_log}")" 0

echo "==> 12. B after it"
SERVER=2 job_end "${J2}" 300
check "12. the batch under way at A's waking ended whole" '.state == "succeeded" and .items.succeeded == 12'
equal "12. each of its pages was asked for once" "$(keys | grep -E '/q[12]$' | sort | uniq -c | awk '$1 == 1' | wc -l | tr -d ' ')" 12
note "attempts of the second batch that were not ok: $(sql "SELECT r.url, a.n, a.outcome, a.reason FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J2}' AND a.outcome <> 'ok' ORDER BY r.url, a.n" | tr '\n' ' ')"
SERVER=2 call GET /readyz '' ''
expect 200 "12. B is ready"
for engine in chromium firefox; do
    SERVER=2 fetch "${PAGES}/after-${engine}" 2 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":40000"
    check "12. B reads a page with ${engine} at the first attempt" '.outcome == "ok" and (.attempts | length) == 1'
done

# After B's work, so that a page asked for late is seen as well.
echo "==> 6. what was asked of the sites since A woke"
asks_after="$(asked_a)"
equal "6. no page of A's job or callers was asked for since A woke" "$(echo ${asks_after})" "$(echo ${asks_before})"
note "requests to the fixture site since then (self-tests would show here): $(($(site_seen | jq length) - site_before))"

echo "==> 7. the rows"
rows_after="$(rows)"
changed="$(diff <(printf '%s\n' "${rows_before}") <(printf '%s\n' "${rows_after}") | grep '^[<>]')"
if [ -z "${changed}" ]; then
    pass "7. nothing of the first batch or of the callers' requests changed"
else
    fail "7. nothing of the first batch or of the callers' requests changed" "${changed}"
    note "jobs: $(sql "SELECT id, origin, state, created_at, finished_at FROM jobs WHERE id = '${J1}' OR origin = 'sync_overflow'" | tr '\n' ' ')"
fi
note "the callers' requests: $(sql "SELECT r.url, r.job_id, r.created_at, r.finished_at, r.outcome, s.reason FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%/sync-%' ORDER BY r.url" | tr '\n' ' ')"
equal "7. still one job.completed" "$(completed)" 1

echo "==> 8. what A sent to the database once awake"
# A statement of many lines is one record.
a_sent="$(klog postgres | awk '/^[0-9][0-9][0-9][0-9]-/ { if (rec != "") print rec; rec = $0; next } { rec = rec " " $0 } END { if (rec != "") print rec }' \
    | tr -s '\t ' ' ' | grep -F "<${A_APP}>" | grep -E 'LOG: (statement|execute [^:]+): ' | sed -E 's/^.*LOG: (statement|execute [^:]+): //')"
if [ -z "${a_sent}" ]; then
    not_met "8. the database's log shows what A sent once awake"
else
    note "A's statements once awake, how often and how they begin:"
    printf '%s\n' "${a_sent}" | cut -c 1-140 | sort | uniq -c | sort -rn | head -n 40
    writes="$(printf '%s\n' "${a_sent}" | grep -E '(INSERT INTO|DELETE FROM|TRUNCATE |UPDATE [a-z_]+( (AS )?[a-z_]+)? SET)')"
    if [ -z "${writes}" ]; then
        pass "8. A sent no statement that writes"
    else
        fail "8. A sends no statement that writes" "$(printf '%s\n' "${writes}" | cut -c 1-220 | sort | uniq -c)"
    fi
fi
finish
