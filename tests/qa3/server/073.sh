#!/usr/bin/env bash
# try: docker kill at 31 moments of batches of 12 fast and 3 slow pages (levels 0 to 3) with a second job beside, then five kills of two jobs with a page each
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/073.md. The
# witness of what was asked are the sites' own logs; what was stored is read
# from the database. Part 1 holds a table of Kage's with a lock of the try's
# own, so that a kill falls between two writes that are known. Part 2 draws its
# moments from the seed (QA3_SEED=n draws them again). Part 3 is the job that
# loses five workers, with another beside it (F434, F449). About 15 minutes.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__JOBS__LEASE=5s || exit 3
for s in a b c d; do serve "try-${s}.test" "${HERE}/site.mjs" || exit 3; done
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-c.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

KAGE="$(_container kage)"
PG="$(_container postgres)"
HOOK="\"webhook\":{\"url\":\"${HOOKS}/073\",\"secret\":\"${HOOK_SECRET}\"}"
KILLS='[]' # [{b, e}]: the milliseconds around each kill
KILLED=0 WITH_UNDER=0 WITH_STORED=0 UNDER=0 NOT_DEAD='' NOT_READY=''
HOOKED=() # the jobs with a webhook

ms_now() { date +%s%3N; }
nap() { sleep "$(($1 / 1000)).$(printf '%03d' $(($1 % 1000)))"; }
is_ready() { curl --silent --fail --max-time 3 "$(base)/readyz"; }

# --- the witness ------------------------------------------------------------
# log_json: [{site, at (ms), method, url}] of all four sites.
log_json() {
    local s
    for s in a b c d; do served "try-${s}.test" | grep -E '^[0-9]{4}-' | sed "s/^/${s} /"; done |
        jq -c -R -s '[split("\n")[] | select(length > 0) | split(" ")
            | {site: .[0], at: ((.[1][0:19] + "Z" | fromdate) * 1000 + (.[1][20:23] | tonumber)), method: .[2], url: .[3]}]'
}
# asked_of <site> <path and query>: how often.
asked_of() { served "try-$1.test" | awk -v url="$2" '$3 == url' | wc -l | tr -d ' '; }
# done_json <job ids, quoted, comma separated>: {"a /page/..": ms} of the
# pages whose item succeeded, by the end of the item's own request.
done_json() {
    sql "SELECT r.url, (extract(epoch FROM r.finished_at) * 1000)::bigint FROM job_items i
         JOIN requests r ON r.id = i.request_id WHERE i.state = 'succeeded' AND r.finished_at IS NOT NULL AND i.job_id IN ($1)" |
        jq -c -R -s '[split("\n")[] | select(length > 0) | split("|")
            | (.[0] | capture("^http://try-(?<s>[a-d])\\.test(:80)?(?<p>/.*)$")) as $u
            | {key: "\($u.s) \($u.p)", value: (.[1] | tonumber)}] | from_entries'
}
# judge <log> <done> <kills>: the two rules on what a site was asked.
#   after_result     asked after the page's result was stored           (2)
#   no_kill_between  asked twice with no kill between the two            (3)
judge() {
    jq -c -n --argjson log "$1" --argjson done "$2" --argjson kills "$3" '
        [ $log[] | select(.url | startswith("/page/")) ] | group_by("\(.site) \(.url)")
        | map({key: "\(.[0].site) \(.[0].url)", at: (map(.at) | sort)}) as $pages
        | { after_result: [ $pages[] | . as $p | select($done[$p.key] != null)
                            | ($p.at | map(select(. > $done[$p.key] + 200))) as $late | select($late != [])
                            | {page: $p.key, stored: $done[$p.key], asked: $p.at} ],
            no_kill_between: [ $pages[] | . as $p | range(1; ($p.at | length)) as $i
                               | $p.at[$i - 1] as $first | $p.at[$i] as $next
                               | select([$kills[] | select($first <= .e and $next >= .b)] == [])
                               | {page: $p.key, asked: $p.at} ] }'
}

# The judge is tried on a log that breaks both rules, and on one that does not.
made='[{"site":"a","url":"/page/1","at":1000},{"site":"a","url":"/page/1","at":3000}]'
equal "the witness sees a page asked twice by one server" "$(judge "${made}" '{}' '[]' | jq '.no_kill_between | length')" 1
equal "and lets one that a kill lies between" "$(judge "${made}" '{}' '[{"b":2000,"e":2100}]' | jq '.no_kill_between | length')" 0
equal "and sees a page asked after its result was stored" \
    "$(judge "${made}" '{"a /page/1":2000}' '[{"b":2000,"e":2100}]' | jq '.after_result | length')" 1

# --- the kill and the start ---------------------------------------------------
# kill_server <jobs, quoted>: docker kill; says what was stored and under way.
kill_server() {
    local b e log stored asked open
    b="$(ms_now)"
    docker kill "${KAGE}" > /dev/null
    e="$(ms_now)"
    KILLS="$(jq -c --argjson b "${b}" --argjson e "${e}" '. + [{b: $b, e: $e}]' <<< "${KILLS}")"
    KILLED=$((KILLED + 1))
    [ "$(docker inspect --format '{{.State.Running}}' "${KAGE}")" = false ] || NOT_DEAD+="kill ${KILLED}"$'\n'
    log="$(log_json)"
    stored="$(sql "SELECT r.url FROM requests r WHERE r.finished_at IS NOT NULL AND r.job_id IN ($1)" |
        jq -c -R -s '[split("\n")[] | select(length > 0) | capture("^http://try-(?<s>[a-d])\\.test(:80)?(?<p>/.*)$") | "\(.s) \(.p)"]')"
    asked="$(sql "SELECT r.url FROM requests r WHERE r.job_id IN ($1)" |
        jq -c -R -s '[split("\n")[] | select(length > 0) | capture("^http://try-(?<s>[a-d])\\.test(:80)?(?<p>/.*)$") | "\(.s) \(.p)"]')"
    open="$(jq -n --argjson log "${log}" --argjson stored "${stored}" --argjson mine "${asked}" \
        '[$log[] | "\(.site) \(.url)"] | unique | map(select(. as $k | ($mine | index([$k])) and ($stored | index([$k]) | not))) | length')"
    UNDER="${open}"
    if [ "${open}" -gt 0 ]; then WITH_UNDER=$((WITH_UNDER + 1)); fi
    if [ "$(jq 'length' <<< "${stored}")" -gt 0 ]; then WITH_STORED=$((WITH_STORED + 1)); fi
    note "kill ${KILLED} at ${b}: $(jq 'length' <<< "${stored}") results stored, ${open} pages asked and not stored"
}
start_server() {
    local begun="${SECONDS}"
    docker start "${KAGE}" > /dev/null
    until is_ready > /dev/null 2>&1; do
        if [ $((SECONDS - begun)) -ge 90 ]; then NOT_READY+="not ready 90 s after the start following kill ${KILLED}"$'\n'; return 0; fi
        sleep 0.3
    done
    note "ready again after $((SECONDS - begun)) s"
}

# --- the jobs -----------------------------------------------------------------
# batch_items <level> <tag> <slow ms>: sets ITEMS: on three sites four fast
# pages and then a slow one. RANDOM is drawn here, not in a subshell.
batch_items() {
    local s n list=() ms
    for s in a b c; do
        for n in 1 2 3 4 5; do
            ms=$((RANDOM % 300))
            if [ "${n}" = 5 ]; then ms="$3"; fi
            list+=("{\"url\":\"http://try-${s}.test/page/${n}?ms=${ms}&r=$2\",\"level\":$1}")
        done
    done
    ITEMS="[$(IFS=,; echo "${list[*]}")]"
}
batch_body() { echo "{\"type\":\"batch\",\"items\":${ITEMS},${HOOK}}"; }
# post <key> <body>: POST /v1/jobs under an Idempotency-Key: STATUS, BODY.
post() {
    local file answer
    file="$(mktemp)"
    answer="$(curl --silent --max-time 60 --output "${file}" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" --header "Idempotency-Key: $1" \
        --header 'Content-Type: application/json' --data-binary "$2" "$(base)/v1/jobs")" || true
    STATUS="${answer}" BODY="$(cat "${file}")"
    rm -f "${file}"
}
keyed() { sql "SELECT count(*) FROM jobs WHERE idempotency_key = '$1'"; }

# settle <job> <items> <what>: the job ends; 4, 5 and the items listed.
settle() {
    local begun="${SECONDS}"
    job_end "$1" 240
    note "$3: ended $((SECONDS - begun)) s after the try began to wait"
    equal "1: $3: ended within 150 s of the last start" "$([ $((SECONDS - begun)) -le 150 ] && echo yes || echo "no, $((SECONDS - begun)) s")" yes
    check "4, 5: $3: succeeded, $2 of $2 and none pending" \
        ".state == \"succeeded\" and .items.total == $2 and .items.succeeded == $2 and .items.failed == 0 and .items.cancelled == 0 and .items.pending == 0"
    call GET "/v1/jobs/$1/items?limit=100"
    check "5: $3: the items listed are $2 succeeded ones" "(.items | length) == $2 and ([.items[] | select(.state == \"succeeded\")] | length) == $2"
    if [ "$(value "[.items[] | select(.state != \"succeeded\")] | length")" != 0 ]; then
        value '.items[] | select(.state != "succeeded") | "     \(.url) \(.state) \(.error)"'
    fi
}
# record <batch job> <what>: 7, and what the record says of the attempts.
record() {
    equal "7: $2: one request per item, each an item's own" \
        "$(sql "SELECT count(*) FROM requests WHERE job_id = '$1'")|$(sql "SELECT count(DISTINCT r.id) FROM requests r JOIN job_items i ON i.request_id = r.id AND i.job_id = '$1' WHERE r.job_id = '$1'")" "15|15"
    local odd
    odd="$(sql "SELECT r.url, a.n, a.outcome, a.reason FROM attempts a JOIN requests r ON r.id = a.request_id
                WHERE r.job_id = '$1' AND a.outcome <> 'ok' ORDER BY r.url, a.n")"
    if [ -n "${odd}" ]; then note "$2: attempts that are not ok:"; sed 's/^/     | /' <<< "${odd}"; fi
    equal "4: $2: no attempt failed a page (a wait for the old browser aside)" \
        "$(grep -v -E '\|(context_busy|context_conflict|store_unavailable)$' <<< "${odd}" | grep -c .)" 0
}
# asks_hold <jobs, quoted> <what>: 2 and 3 on the whole log.
asks_hold() {
    local verdict
    verdict="$(judge "$(log_json)" "$(done_json "$1")" "${KILLS}")"
    equal "2: $2: no page was asked after its result was stored" "$(jq -c '.after_result' <<< "${verdict}")" "[]"
    equal "3: $2: no page was asked twice without a kill between" "$(jq -c '.no_kill_between' <<< "${verdict}")" "[]"
}
# slow_asks <tag> <slow ms> <times>: each of the three slow pages that often.
slow_asks() { local s out=''; for s in a b c; do out+="$(asked_of "${s}" "/page/5?ms=$2&r=$1") "; done; echo "${out% }"; }
slow_under() { [ "$(slow_asks "$1" "$2")" = "1 1 1" ]; }

# --- a lock of the try's own ----------------------------------------------------
db_wait() {
    docker exec "${PG}" psql --username kage --dbname kage --quiet --set ON_ERROR_STOP=1 --command \
        "DO \$do\$ DECLARE began timestamptz := clock_timestamp(); BEGIN LOOP PERFORM pg_stat_clear_snapshot();
         IF EXISTS ($1) THEN RETURN; END IF;
         IF clock_timestamp() - began > interval '${2:-60} seconds' THEN RAISE EXCEPTION 'never'; END IF;
         PERFORM pg_sleep(0.05); END LOOP; END \$do\$;" > /dev/null 2>&1
}
hold() {
    docker exec --env PGAPPNAME=qa073 "${PG}" psql --username kage --dbname kage --quiet \
        --command "BEGIN; LOCK TABLE $1 IN EXCLUSIVE MODE; SELECT pg_sleep(120); COMMIT;" > /dev/null 2>&1 &
    db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name = 'qa073' AND wait_event = 'PgSleep'" 20 || not_met "the try's lock on $1"
}
# let_go: the dead server's sessions are ended before the lock is, so that
# nothing it had sent is carried out afterwards.
let_go() {
    sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name LIKE 'kage %'" > /dev/null
    sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name = 'qa073'" > /dev/null
    wait
}

# ============================ part 1: known moments =============================
echo "==> 1a: killed while the job is being taken: nothing of it is stored yet"
batch_items 0 1a 500
body="$(batch_body)"
hold job_items
( post key-073-1a "${body}"; echo "${STATUS}" > "${OUT}/first-1a" ) &
poster=$!
db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock'" 30 ||
    not_met "9: the acceptance was never found waiting for the lock"
equal "9: 1a: the job was not stored at the kill" "$(keyed key-073-1a)" 0
kill_server "'00000000-0000-0000-0000-000000000000'"
wait "${poster}"
let_go
equal "9: 1a: the caller of the cut POST got no 201" "$([ "$(cat "${OUT}/first-1a")" = 201 ] && echo 201 || echo none)" none
equal "9: 1a: nothing of it is stored" "$(keyed key-073-1a)|$(sql "SELECT count(*) FROM job_items")" "0|0"
start_server
post key-073-1a "${body}"
equal "9: 1a: the same POST again is 201" "${STATUS}" 201
J="$(value .id)"
HOOKED+=("${J}")
equal "9: 1a: one job of the key, with 15 items" "$(keyed key-073-1a)|$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J}'")" "1|15"
settle "${J}" 15 "1a"
record "${J}" "1a"
asks_hold "'${J}'" "1a"

echo "==> 1b: killed as soon as the 201 is there"
batch_items 0 1b 3000
body="$(batch_body)"
post key-073-1b "${body}"
equal "9: 1b: accepted" "${STATUS}" 201
J="$(value .id)"
HOOKED+=("${J}")
kill_server "'${J}'"
start_server
post key-073-1b "${body}"
equal "9: 1b: the same POST again names the same job" "$(value .id)" "${J}"
equal "9: 1b: one job of the key" "$(keyed key-073-1b)" 1
settle "${J}" 15 "1b"
record "${J}" "1b"
asks_hold "'${J}'" "1b"

# 1c and 1d: the twelve fast pages are over, the three slow ones under way.
# at_slow <tag> <table>: posts the batch and takes the lock then.
at_slow() {
    batch_items 0 "$1" 9000
    job "$(batch_body)"
    must expect 201 "$1: accepted"
    J="${JOB}"
    HOOKED+=("${J}")
    fast_done() { [ "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J}' AND state = 'succeeded'")" = 12 ] && slow_under "$1" 9000; }
    until_true 60 "$1: 12 items ended, the slow three under way" fast_done "$1"
    hold "$2"
}

echo "==> 1c: killed with the attempts stored and the results not"
at_slow 1c results
db_wait "SELECT 1 FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J}' HAVING count(*) >= 15" 40 ||
    not_met "1c: the three slow attempts were not stored"
equal "1c: the moment: 15 attempts, 12 results" \
    "$(sql "SELECT count(*), count(*) FILTER (WHERE r.finished_at IS NOT NULL) FROM requests r JOIN attempts a ON a.request_id = r.id WHERE r.job_id = '${J}'")" "15|12"
kill_server "'${J}'"
let_go
start_server
settle "${J}" 15 "1c"
record "${J}" "1c"
equal "3: 1c: a page read whose result was lost is asked once more, not twice" "$(slow_asks 1c 9000)" "2 2 2"
asks_hold "'${J}'" "1c"

echo "==> 1d: killed with the results stored and the items not ended"
at_slow 1d job_items
db_wait "SELECT 1 FROM requests WHERE job_id = '${J}' AND finished_at IS NOT NULL HAVING count(*) >= 15" 40 ||
    not_met "1d: the three slow results were not stored"
equal "1d: the moment: 15 results, 12 items ended" \
    "$(sql "SELECT count(*) FROM requests WHERE job_id = '${J}' AND finished_at IS NOT NULL")|$(sql "SELECT count(*) FROM job_items WHERE job_id = '${J}' AND state = 'succeeded'")" "15|12"
kill_server "'${J}'"
let_go
start_server
settle "${J}" 15 "1d"
record "${J}" "1d"
equal "2: 1d: a page whose result was stored is not asked again" "$(slow_asks 1d 9000)" "1 1 1"
asks_hold "'${J}'" "1d"

echo "==> 1e: killed with every item ended and the job's end not stored"
hold webhook_deliveries
batch_items 0 1e 1000
job "$(batch_body)"
must expect 201 "1e: accepted"
J="${JOB}"
HOOKED+=("${J}")
db_wait "SELECT 1 FROM job_items WHERE job_id = '${J}' AND state = 'succeeded' HAVING count(*) = 15" 60 ||
    not_met "1e: the 15 items never ended"
equal "1e: the moment: the job has not ended" "$(sql "SELECT count(*) FROM jobs WHERE id = '${J}' AND finished_at IS NULL")" 1
kill_server "'${J}'"
let_go
start_server
settle "${J}" 15 "1e"
record "${J}" "1e"
equal "2: 1e: the slow pages were asked once" "$(slow_asks 1e 1000)" "1 1 1"
asks_hold "'${J}'" "1e"

echo "==> 1f: killed after the job has ended"
kill_server "'${J}'"
start_server
sleep 12
call GET "/v1/jobs/${J}"
check "5: 1f: the ended job is as it was" '.state == "succeeded" and .items.succeeded == 15'
equal "2: 1f: nothing of it is asked again" "$(slow_asks 1e 1000)" "1 1 1"
asks_hold "'${J}'" "1f"

# ============================ part 2: drawn moments =============================
# Each round: a batch, a second job beside it, two kills: one at a drawn time
# after the first page was asked, one in the 9 s after the server is back.
LEVELS=(0 2 0 3 1 2 0 3 2 0)
SPAN=(5000 7000 9000 22000) # per level: how far into the batch the first kill may fall
r=0
for level in "${LEVELS[@]}"; do
    r=$((r + 1))
    if [ "${SECONDS}" -ge 780 ]; then note "time: round ${r} and the later ones are left out"; break; fi
    echo "==> 2.${r}: level ${level}"
    batch_items "${level}" "2x${r}" $((3000 + RANDOM % 3000))
    job "$(batch_body)"
    must expect 201 "2.${r}: the batch is accepted"
    J="${JOB}"
    HOOKED+=("${J}")
    if [ $((r % 2)) = 0 ]; then
        kind=crawl besides=4
        job "{\"type\":\"crawl\",\"seeds\":[\"http://try-d.test/page/${r}01?ms=4000\"],\"max_pages\":4,\"use_sitemaps\":false,\"defaults\":{\"level\":0},${HOOK}}"
    else
        kind=batch besides=4
        list=''
        for n in 1 2 3 4; do list+="\"http://try-d.test/page/${n}?ms=$((2000 + RANDOM % 3000))&r=b${r}\","; done
        job "{\"type\":\"batch\",\"urls\":[${list%,}],\"defaults\":{\"level\":0},${HOOK}}"
    fi
    must expect 201 "2.${r}: the ${kind} beside it is accepted"
    B="${JOB}"
    HOOKED+=("${B}")
    first_asked() { [ "$( { served try-a.test; served try-b.test; served try-c.test; } | grep -c "r=2x${r}\$")" -ge 1 ]; }
    until_true 90 "2.${r}: a page of the batch was asked" first_asked
    offset=$((RANDOM % SPAN[level]))
    note "2.${r}: first kill ${offset} ms later"
    nap "${offset}"
    kill_server "'${J}','${B}'"
    start_server
    offset=$((RANDOM % 9000))
    note "2.${r}: second kill ${offset} ms after the server is back"
    nap "${offset}"
    kill_server "'${J}','${B}'"
    start_server
    settle "${J}" 15 "2.${r}"
    record "${J}" "2.${r}"
    settle "${B}" "${besides}" "8: 2.${r} the ${kind} beside it"
    if [ "${kind}" = crawl ]; then
        equal "7: 2.${r}: a crawl's requests that are no item's ended interrupted" \
            "$(sql "SELECT r.url, s.outcome, s.reason FROM requests r LEFT JOIN results s ON s.request_id = r.id
                    WHERE r.job_id = '${B}' AND r.id NOT IN (SELECT request_id FROM job_items WHERE job_id = '${B}' AND request_id IS NOT NULL)
                      AND (s.outcome IS DISTINCT FROM 'provider_error' OR s.reason IS DISTINCT FROM 'interrupted')")" ""
    else
        equal "7: 2.${r}: the batch beside has four requests" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${B}'")" 4
    fi
    asks_hold "'${J}','${B}'" "2.${r}"
done

note "kills so far: ${KILLED}; with a page asked and its result not stored: ${WITH_UNDER}; with results already stored: ${WITH_STORED}"
if [ "${KILLED}" -ge 25 ]; then pass "the run: 25 kills or more (${KILLED})"; else not_met "the run: only ${KILLED} kills before the time was up"; fi
if [ "${WITH_UNDER}" -ge 12 ]; then pass "the run: 12 kills or more found a page asked and not stored (${WITH_UNDER})"; else not_met "only ${WITH_UNDER} kills found a page asked and not stored"; fi

# ============== part 3: the job that loses five workers, and the one beside ======
echo "==> 3: two jobs with one page of 25 s each, killed five times"
# one <site> <tag>: posts a batch of that one page: JOB.
one() {
    job "{\"type\":\"batch\",\"urls\":[\"http://try-$1.test/page/9?ms=25000&r=$2\"],\"defaults\":{\"level\":0},${HOOK}}"
}
asks_a() { asked_of c "/page/9?ms=25000&r=A"; }
asks_b() { asked_of d "/page/9?ms=25000&r=B"; }
both_asked() { [ "$(asks_a)" -ge "$1" ] && [ "$(asks_b)" -ge "$1" ]; }
one c A
must expect 201 "3: A is accepted"
A="${JOB}"
one d B
must expect 201 "3: B is accepted"
BB="${JOB}"
HOOKED+=("${A}" "${BB}")
for k in 1 2 3 4; do
    until_true 60 "3: both pages are under way (time ${k})" both_asked "${k}"
    if [ "${HELD}" = false ]; then note "A $(asks_a), B $(asks_b); $(sql "SELECT id, state, lost_leases, worker IS NOT NULL FROM jobs WHERE id IN ('${A}','${BB}')")"; break; fi
    sleep 1
    kill_server "'${A}','${BB}'"
    start_server
done
nine() { [ $(($(asks_a) + $(asks_b))) -ge 9 ]; }
until_true 60 "3: one of the two is taken up after the fourth kill" nine
asked_at="$(ms_now)"
sleep 8
na="$(asks_a)" nb="$(asks_b)"
note "3: after the fourth kill: A asked ${na} times, B ${nb}; $(sql "SELECT id, state, lost_leases FROM jobs WHERE id IN ('${A}','${BB}') ORDER BY created_at")"
equal "11: two jobs that lost four workers are worked apart: one page is under way, not two" $((na + nb)) 9
if [ $((na + nb)) != 9 ]; then
    not_met "11: the two were not apart, so the fifth kill cannot spare one"
else
    if [ "${na}" = 5 ]; then WORKED="${A}" SPARED="${BB}" W=A S=B; else WORKED="${BB}" SPARED="${A}" W=B S=A; fi
    note "3: ${W} is worked, ${S} waits"
    echo "     the log's word for who waits:"
    klog | grep -i 'wait' | grep -F "${WORKED}" | tail -n 2 | cut -c 1-400 | sed 's/^/     | /'
    list='"http://try-a.test/page/1?ms=0&r=C","http://try-a.test/page/2?ms=0&r=C","http://try-b.test/page/1?ms=0&r=C"'
    job "{\"type\":\"batch\",\"urls\":[${list}],\"defaults\":{\"level\":0},${HOOK}}"
    must expect 201 "3: C, which lost no worker, is accepted"
    C="${JOB}"
    HOOKED+=("${C}")
    job_end "${C}" 12
    check "11: a job that lost no worker runs as always beside them" '.state == "succeeded" and .items.succeeded == 3'
    if [ $(($(ms_now) - asked_at)) -ge 23000 ]; then not_met "11: ${W}'s page may have ended before the fifth kill"; fi
    kill_server "'${A}','${BB}'"
    equal "11: the fifth kill found ${W}'s page under way: its request is open" \
        "$(sql "SELECT count(*) FROM requests WHERE job_id = '${WORKED}' AND finished_at IS NULL")" 1
    start_server
    job_end "${SPARED}" 120
    check "8, 11: ${S}, not worked at the fifth kill, is not ended for it: succeeded" '.state == "succeeded" and .items.succeeded == 1 and .error == null'
    job_end "${WORKED}" 60
    check "11: ${W}, worked at the five kills, failed with worker_lost" \
        '.state == "failed" and .error == "worker_lost" and .items.failed == 1 and .items.pending == 0'
    call GET "/v1/jobs/${WORKED}/items"
    rid="$(value '.items[0].request_id')"
    check "11: its item says worker_lost" '.items[0].error == "worker_lost"'
    call GET "/v1/results/${rid}"
    expect 200 "6: the result of the request nobody ran to its end can be read"
    check "11: and it says worker_lost" '.state == "finished" and .outcome == "provider_error" and .reason == "worker_lost"'
    sleep 8
    equal "11: the two pages were asked five times each, none after the end" "$(asks_a) $(asks_b)" "5 5"
    asks_hold "'${A}','${BB}','${C}'" "3"
fi

# --- the end ------------------------------------------------------------------
equal "12: every kill stopped the server" "${NOT_DEAD}" ""
equal "12: the server was ready after every start" "${NOT_READY}" ""

# Deliveries may still be waiting: the receiver refuses the first, which is
# tried again after 30 s, and the others wait behind it.
all_heard() {
    local ids
    ids="$(printf '%s\n' "${HOOKED[@]}" | jq -c -R -s 'split("\n") | map(select(length > 0))')"
    [ "$(hooks_seen | jq --argjson ids "${ids}" '[.[] | select(.verified and .answered == 204) | .body.job.id] | unique | map(select(. as $j | $ids | index([$j]))) | length')" -ge "${#HOOKED[@]}" ]
}
until_true 240 "every job's end reached the receiver" all_heard
equal "10: every job's end reached the receiver" "${HELD}" true
heard="$(hooks_seen)"
equal "10: no job's end came under two delivery ids" \
    "$(jq -c '[.[] | select(.path == "/073" and .event != "job.progress")] | group_by(.body.job.id) | map(select((map(.delivery) | unique | length) > 1) | {job: .[0].body.job.id, ids: (map(.delivery) | unique)})' <<< "${heard}")" "[]"
log="$(log_json)"
equal "no robots.txt was asked for" "$(jq '[.[] | select(.url == "/robots.txt")] | length' <<< "${log}")" 0
equal "no form was sent" "$(jq '[.[] | select(.method != "GET")] | length' <<< "${log}")" 0
equal "the witness reads 0 for a page nobody sent" "$(asked_of a '/page/77?ms=0&r=77')" 0
note "requests that are no page: $(jq -c '[.[] | select(.url | startswith("/page/") | not) | "\(.site)\(.url)"] | group_by(.) | map({(.[0]): length}) | add' <<< "${log}")"
books
echo "     the warnings of the server, one of each:"
klog | grep '"level":"WARN"' | cut -c 1-400 | sort -u -t: -k 4 | head -n 20 | sed 's/^/     | /'
finish
