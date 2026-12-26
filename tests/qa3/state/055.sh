#!/usr/bin/env bash
# try: a second server is refused; the first is killed with a batch and a crawl under way, and the next one ends both
# limit: 20m
#
# A (`kage`) works a batch of 18 pages (three on each of six sites) and a crawl
# of 7 pages. B (`kage2`) is started beside it, then A is killed and B started
# again. Everything is level 0: no browser that A leaves open is in the way of
# B. The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# await <seconds> <command ...>: true once the command succeeds.
await() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
ONES='^(page-[a-f]\.test/(f|s1|s2)|qa\.kage\.test/crawl/[0-6])$'
# The jobs' pages the sites were asked for, host and path, one line a request.
keys() { pages_seen | jq --raw-output '.[] | .host + .url' | grep -E "${ONES}"; }
key_of() { sed -e 's~^http://~~' -e 's~:8091~~'; }
lines() { grep -c . <<< "$1"; }
# The session that holds the server lock: pid and name; nothing when it is free.
holder() {
    sql "SELECT a.pid, a.application_name FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
        WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1
          AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database())
          AND ((l.classid::bigint << 32) | l.objid::bigint) = x'6b61676573657276'::bigint"
}
status_of() { docker inspect --format '{{.State.Status}}' "$(_container "$1")"; }
asked_of() { keys | sort -u | grep -c -E "$1"; }
done_of() { sql "SELECT count(*) FROM requests WHERE job_id = '$1' AND finished_at IS NOT NULL"; }

for path in f s1 s2; do
    delay=20000
    [ "${path}" != f ] || delay=1000
    page "{\"path\":\"/${path}\",\"body\":\"<h1>Page ${path}</h1><p>A page with some words to read.</p>\",\"delay_ms\":${delay}}"
done
links=""
for n in 1 2 3 4 5 6; do
    links="${links}<p><a href='/crawl/${n}'>Chapter ${n}</a></p>"
    page "{\"path\":\"/crawl/${n}\",\"body\":\"<h1>Chapter ${n}</h1><p>This is chapter number ${n}, and no other.</p>\",\"delay_ms\":8000}"
done
page "{\"path\":\"/crawl/0\",\"body\":\"<h1>Contents</h1>${links}\",\"delay_ms\":500}"

echo "==> A at work: a batch and a crawl, each with a webhook"
hook="\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}"
urls=""
for site in a b c d e f; do
    for path in f s1 s2; do urls="${urls:+${urls},}\"http://page-${site}.test:8091/${path}\""; done
done
A_LOCK="$(holder)"
must equal "A holds the server lock" "$([ -n "${A_LOCK}" ] && echo yes)" yes
job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":0},${hook}}"
must expect 201 "the batch is taken"
J1="${JOB}"
job "{\"type\":\"crawl\",\"seeds\":[\"${PAGES}/crawl/0\"],\"defaults\":{\"level\":0},${hook}}"
must expect 201 "the crawl is taken"
J2="${JOB}"
note "batch ${J1}, crawl ${J2}"
begun() { [ "$(keys | wc -l)" -ge 3 ]; }
must until_true 60 "pages of the jobs were asked for" begun

echo "==> 1, 2, 3. B beside A"
second define
second start
b_exited() { [ "$(status_of kage2)" = exited ]; }
if await 90 b_exited; then
    equal "1. the second server ended, with exit code 1" "$(exit_code kage2)" 1
else
    fail "1. the second server ends" "it is $(status_of kage2) 90 s after its start"
fi
b_log="$(klog kage2)"
tail -n 5 <<< "${b_log}"
equal "2. it says that another server runs on this database" \
    "$(grep -q 'another kage server is running on this database' <<< "${b_log}" && echo yes)" yes
equal "1. the lock is still A's session" "$(holder)" "${A_LOCK}"
call GET /readyz '' ''
expect 200 "3. A is still ready"

echo "==> the moment to kill: pages done and pages under way in both jobs"
window() {
    local batch_done crawl_done
    batch_done="$(done_of "${J1}")" crawl_done="$(done_of "${J2}")"
    [ "${batch_done}" -ge 1 ] && [ "${crawl_done}" -ge 2 ] \
        && [ "$(asked_of '^page-')" -gt "${batch_done}" ] && [ "$(asked_of '/crawl/')" -gt "${crawl_done}" ]
}
must until_true 90 "both jobs have pages done and under way" window
equal "3. no page was asked for twice while A ran" "$(keys | sort | uniq -d | wc -l | tr -d ' ')" 0

echo "==> kill -9 of A"
svc kill kage > /dev/null 2>&1
KILLED=$(date +%s)
lock_free() { [ -z "$(holder)" ]; }
if await 30 lock_free; then
    took=$(($(date +%s) - KILLED))
    if [ "${took}" -le 5 ]; then pass "4. the lock was free ${took} s after the kill"; else fail "4. a killed server holds nothing" "the lock was free only ${took} s after the kill"; fi
else
    fail "4. a killed server holds nothing" "the lock is still held 30 s after the kill: $(holder)"
fi
equal "A was killed" "$(exit_code kage)" 137
sleep 2 # what A had sent has reached the sites

asked_at_kill="$(keys | LC_ALL=C sort -u)"
done_at_kill="$(sql "SELECT url FROM requests WHERE job_id IN ('${J1}', '${J2}') AND finished_at IS NOT NULL" | key_of | LC_ALL=C sort -u)"
under_way="$(LC_ALL=C comm -23 <(printf '%s\n' "${asked_at_kill}") <(printf '%s\n' "${done_at_kill}") | grep .)"
note "asked $(lines "${asked_at_kill}"), done $(lines "${done_at_kill}"), under way: $(echo ${under_way})"
if ! grep -q '^page-' <<< "${under_way}" || ! grep -q '/crawl/' <<< "${under_way}"; then
    not_met "A was killed with a page of each job under way"
    finish
fi
L1="$(sql "SELECT floor(extract(epoch FROM lease_until))::bigint FROM jobs WHERE id = '${J1}'")"
L2="$(sql "SELECT floor(extract(epoch FROM lease_until))::bigint FROM jobs WHERE id = '${J2}'")"
note "leases run out $((L1 - KILLED)) s (batch) and $((L2 - KILLED)) s (crawl) after the kill"
equal "5. neither job ended with the kill" "$(sql "SELECT count(*) FROM jobs WHERE id IN ('${J1}', '${J2}') AND state = 'running'")" 2
equal "5. no request has a result and is open" \
    "$(sql "SELECT count(*) FROM requests r JOIN results s ON s.request_id = r.id WHERE r.job_id IN ('${J1}', '${J2}') AND r.finished_at IS NULL")" 0
equal "5. no request is ended without a result" \
    "$(sql "SELECT count(*) FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.job_id IN ('${J1}', '${J2}') AND r.finished_at IS NOT NULL AND s.id IS NULL")" 0

echo "==> 4. B is started again"
started=$(date +%s)
since="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
# What B said since it was started again, without the refused start.
b_new() { docker logs --since "${since}" "$(_container kage2)" 2>&1; }
second start
b_holds() { local now; now="$(holder)"; [ -n "${now}" ] && [ "${now}" != "${A_LOCK}" ]; }
if await 60 b_holds; then
    took=$(($(date +%s) - started))
    if [ "${took}" -le 20 ]; then pass "4. B holds the lock ${took} s after it was started"; else fail "4. B takes the lock at once" "${took} s after its start"; fi
else
    fail "4. B takes the lock" "not 60 s after its start: $(klog kage2 | tail -n 8)"
fi
if second wait; then pass "4. B is ready"; else fail "4. B is ready" "$(klog kage2 | tail -n 20)"; finish; fi
equal "4. and it was not refused this time" \
    "$(b_new | grep -c 'another kage server is running on this database')" 0

SERVER=2 job_end "${J1}" 300
batch_view="${BODY}"
SERVER=2 job_end "${J2}" 300
crawl_view="${BODY}"
note "batch: $(jq -c '{state, error, items}' <<< "${batch_view}")"
note "crawl: $(jq -c '{state, error, items, crawl: (.crawl | {discovered, pages, fetched, failed, ended, reached})}' <<< "${crawl_view}")"

echo "==> 9, 10. how the jobs ended"
check "9. the batch succeeded, all 18 items" '.state == "succeeded" and .items.succeeded == 18 and .items.pending == 0 and .error == null' "${batch_view}"
check "9. the crawl succeeded, all 7 items" '.state == "succeeded" and .items.succeeded == 7 and .items.pending == 0 and .error == null' "${crawl_view}"
check "10. the batch has 18 items" '.items.total == 18' "${batch_view}"
check "10. the crawl has 7 pages, read, and is completed" \
    '.items.total == 7 and .crawl.pages == 7 and .crawl.fetched == 7 and .crawl.failed == 0 and .crawl.ended == "completed"' "${crawl_view}"
for one in "${J1} 18 batch" "${J2} 7 crawl"; do
    read -r id count name <<< "${one}"
    equal "9. ${name}: every item is ok" "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${id}' AND state = 'succeeded' AND outcome = 'ok'")" "${count}"
    equal "10. ${name}: requests, their pages, the items' requests" \
        "$(sql "SELECT count(*), count(DISTINCT url), (SELECT count(DISTINCT request_id) FROM job_items WHERE job_id = '${id}') FROM requests WHERE job_id = '${id}'")" \
        "${count}|${count}|${count}"
    equal "10. ${name}: no request is left open" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${id}' AND finished_at IS NULL")" 0
    equal "11. ${name}: each request has one attempt, and it is ok" \
        "$(sql "SELECT count(*) FROM requests r WHERE r.job_id = '${id}'
            AND (SELECT count(*) FROM attempts a WHERE a.request_id = r.id) = 1
            AND (SELECT count(*) FROM attempts a WHERE a.request_id = r.id AND a.outcome = 'ok') = 1")" "${count}"
done
note "attempts that were not a first and ok one: $(sql "SELECT r.url, a.n, a.outcome, a.reason FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id IN ('${J1}', '${J2}') AND (a.n > 1 OR a.outcome <> 'ok') ORDER BY r.url, a.n" | tr '\n' ' ')"

echo "==> 6, 7, 8. what the sites were asked"
all="$(keys | LC_ALL=C sort)"
twice="$(LC_ALL=C uniq -d <<< "${all}")"
note "asked more than once: $(echo ${twice})"
equal "7. all 25 pages were asked for" "$(LC_ALL=C sort -u <<< "${all}" | grep -c .)" 25
equal "7. no page that was not under way was asked again" \
    "$(echo $(LC_ALL=C comm -23 <(printf '%s\n' "${twice}") <(printf '%s\n' "${under_way}")))" ""
equal "7. every page that was under way was asked again" \
    "$(echo $(LC_ALL=C comm -13 <(printf '%s\n' "${twice}") <(printf '%s\n' "${under_way}")))" ""
equal "8. no page was asked for more than twice" "$(LC_ALL=C uniq -c <<< "${all}" | awk '$1 > 2' | wc -l | tr -d ' ')" 0
log="$(pages_seen)"
# When the first page of a job that was under way was asked for again.
again() { # again <pattern of its pages>
    local key
    for key in $(grep -E "$1" <<< "${under_way}"); do
        jq --arg key "${key}" '[.[] | select(.host + .url == $key) | .at | sub("\\.[0-9]+Z$"; "Z") | fromdate] | .[1] // empty' <<< "${log}"
    done | sort -n | head -n 1
}
for one in "^page- ${L1} batch" "/crawl/ ${L2} crawl"; do
    read -r pattern lease name <<< "${one}"
    at="$(again "${pattern}")"
    if [ -z "${at}" ]; then
        fail "6. ${name}: taken up again once the lease is over" "no page under way was asked for again"
    elif [ "$((at - lease))" -ge -1 ] && [ "$((at - lease))" -le 15 ]; then
        pass "6. ${name}: asked again $((at - lease)) s after the lease ran out, $((at - KILLED)) s after the kill"
    else
        fail "6. ${name}: taken up again once the lease is over" "asked again $((at - lease)) s after the lease ran out, $((at - KILLED)) s after the kill"
    fi
done

echo "==> 12. the results"
for one in "${J1} 18 batch" "${J2} 7 crawl"; do
    read -r id count name <<< "${one}"
    SERVER=2 call GET "/v1/jobs/${id}/items?limit=200&results=false"
    requests="$(value '.items[].request_id')"
    good=0
    for request in ${requests}; do
        SERVER=2 call GET "/v1/results/${request}"
        if [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]; then
            good=$((good + 1))
        else
            note "result ${request}: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
        fi
    done
    equal "12. ${name}: every item's result is there and ok" "${good}" "${count}"
done

echo "==> 13. the webhooks"
# The receiver refuses the first delivery it ever gets; that one is sent again.
completed() { hooks_seen | jq --arg id "$1" '[.[] | select(.body.job.id == $id and .event == "job.completed" and .answered == 204)] | length'; }
told() { [ "$(completed "${J1}")" -ge 1 ] && [ "$(completed "${J2}")" -ge 1 ]; }
await 150 told || note "not both told after 150 s"
equal "13. the batch: one job.completed was taken" "$(completed "${J1}")" 1
equal "13. the crawl: one job.completed was taken" "$(completed "${J2}")" 1
note "deliveries: $(hooks_seen | jq -c '[.[] | {event, answered, job: .body.job.id}]')"

echo "==> 14. what B said"
b_log="$(b_new)"
warned="$(grep 'lost its worker and has ended no item since' <<< "${b_log}")"
note "${warned:-no such warning}"
equal "14. B names the batch as taken up from a lost worker" "$(grep -q "${J1}" <<< "${warned}" && echo yes)" yes
equal "14. and the crawl" "$(grep -q "${J2}" <<< "${warned}" && echo yes)" yes
equal "B did not panic" "$(grep -c 'panicked' <<< "${b_log}")" 0
finish
