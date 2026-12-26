#!/usr/bin/env bash
# try: two servers on one database: a second refused, a takeover after a kill and after a stop, a frozen one that loses the lock and wakes, a stall nobody takes over
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/081.md.
#
# Five phases in one world, on four small sites (site.mjs, try-a to try-d):
#   A  a second server is started while pages are under way: refused
#   B  SIGKILL with 10 batches, 10 crawls, 10 flows and 10 carried fetches
#      open; the second server takes over
#   C  the second is stopped (SIGTERM) with pages under way; the first is
#      started meanwhile (refused), and takes over
#   D  the first is frozen past its lease; a second is refused; the frozen
#      one's sessions in the database are ended; the second takes over; new
#      jobs come; the first wakes
#   E  the second stalls past its lease with nobody to take over, and wakes
# The sites' own logs say what was asked. The moments hang on what was asked,
# plus a few seconds drawn from the seed (QA3_SEED=n draws them again).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"
jitter() { local s=$((RANDOM % 4)); note "and ${s} s more (from the seed)"; sleep "${s}"; }

up KAGE__JOBS__MAX_OPEN_PER_KEY=100 KAGE__JOBS__MAX_RUNNING=32 KAGE__JOBS__MAX_ITEMS_IN_FLIGHT=64 \
    KAGE_E2E_SYNC_WALL_TIME=5s || exit 3
for h in a b c d; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done
second define

HOSTS=(a b c d)
site() { echo "http://try-${HOSTS[$(($1 % 4))]}.test"; }

# --- the witness: the sites' own logs ----------------------------------------
sitelog() {
    local h
    for h in a b c d; do get "http://try-${h}.test/__log" | jq --arg h "${h}" 'map(. + {host: $h})'; done | jq --slurp --compact-output 'add'
}
# A page's name: "GET a/page/1000", "GET a/form j=F1", "POST a/send name=F1".
counts() {
    sitelog | jq --compact-output '
        [ .[] | (.url | split("?")) as $u | select($u[0] != "/favicon.ico")
          | if .method == "POST" then "POST \(.host)\($u[0]) \(.body | split("&")[0])"
            elif $u[0] == "/form" then "GET \(.host)/form \(($u[1] // "") | split("&") | map(select(startswith("j="))) | join(""))"
            else "\(.method) \(.host)\($u[0])" end ]
        | group_by(.) | map({(.[0]): length}) | add // {}'
}
# url_names: the names of the URLs on stdin, one a line, as a JSON list.
url_names() {
    jq --raw-input --slurp --compact-output '
        split("\n") | map(select(startswith("http://try-"))
          | capture("^http://try-(?<h>[a-f])\\.test(?<p>[^?]*)(\\?(?<q>.*))?$")
          | if .p == "/form" then "GET \(.h)/form \((.q // "") | split("&") | map(select(startswith("j="))) | join(""))"
            else "GET \(.h)\(.p)" end)'
}
list() { if [ "$#" -eq 0 ]; then echo '[]'; else printf '%s\n' "$@" | jq --raw-input . | jq --slurp --compact-output .; fi; }
# judge <may be twice> <wanted> [at most once]: the pages asked otherwise than
# allowed: a wanted one never, or three times, or twice without having been
# under way; one of the third list more than once.
judge() {
    jq --null-input --compact-output --argjson c "$(counts)" --argjson u "$1" --argjson w "$2" --argjson m "${3:-[]}" '
        [ $w[] as $k | ($c[$k] // 0) as $n | (($u | index($k)) != null) as $under
          | select($n == 0 or $n > 2 or ($n == 2 and ($under | not))) | {page: $k, asked: $n, was_under_way: $under} ]
        + [ $m[] as $k | ($c[$k] // 0) as $n | select($n > 1) | {page: $k, asked: $n, its_flow_had_acted: true} ]'
}
# The requests that have no end, of jobs and fetches.
unfinished() { sql "SELECT url FROM requests WHERE finished_at IS NULL AND api_key_id IS NOT NULL" | url_names; }
# under_way <names json>: those of them the sites have been asked for.
asked_of() { jq --null-input --compact-output --argjson c "$(counts)" --argjson u "$1" '[ $u[] | select(($c[.] // 0) >= 1) ]'; }

# --- the jobs ----------------------------------------------------------------
IDS=()
submit() {
    job "$1"
    if [ -n "${JOB}" ]; then IDS+=("${JOB}"); else fail "0: a job of the try was taken" "HTTP ${STATUS} ${BODY}"; fi
}
batch() { # <url ...>
    submit "$(jq --null-input --compact-output --arg hook "${HOOKS}/081" --arg secret "${HOOK_SECRET}" \
        '{type: "batch", items: [$ARGS.positional[] | {url: .}], defaults: {level: 0, timeout_ms: 90000}, webhook: {url: $hook, secret: $secret}}' --args "$@")"
}
crawl() { # <seed>
    submit "$(jq --null-input --compact-output --arg seed "$1" --arg hook "${HOOKS}/081" --arg secret "${HOOK_SECRET}" \
        '{type: "crawl", seeds: [$seed], max_pages: 3, max_depth: 3, use_sitemaps: false, defaults: {level: 0, timeout_ms: 90000}, webhook: {url: $hook, secret: $secret}}')"
}
flow() { # <form url> <name>
    submit "$(jq --null-input --compact-output --arg url "$1" --arg name "$2" --arg hook "${HOOKS}/081" --arg secret "${HOOK_SECRET}" \
        '{type: "flow", level: 2, actions: [{action: "goto", url: $url}, {action: "type", selector: "#name", text: $name}, {action: "click", selector: "#send"}, {action: "wait_for", selector: "#sent", timeout_ms: 60000}], webhook: {url: $hook, secret: $secret}}')"
}
# carried <tag> <url>: a fetch that outlasts the wall time of 5 s, in the background.
carried() { (fetch "$2" 0 '"timeout_ms":90000'; echo "${STATUS} ${BODY}" > "${OUT}/carried-$1") & }
_answered() { [ "$(find "${OUT}" -name "carried-$1-*" -size +0 | wc -l)" -ge "$2" ]; }
# carried_ids <tag> <number>: waits for the 202s and keeps their jobs.
carried_ids() {
    local one code
    until_true 60 "$2 fetches were answered" _answered "$1" "$2"
    code="$(cut -c 1-3 "${OUT}/carried-$1-"* | sort | uniq -c | tr -s ' \n' ' ')"
    equal "$1: the fetches that outlast the wall time are carried on as jobs" "${code}" " $2 202 "
    for one in "${OUT}/carried-$1-"*; do CARRIED+=("$(cut -c 5- "${one}" | jq --raw-output '.job_id // empty')"); done
}
ids_sql() { local IFS=,; local quoted=() one; for one in "$@"; do quoted+=("'${one}'"); done; echo "${quoted[*]}"; }
states() { sql "SELECT kind, state, coalesce(error,''), count(*) FROM jobs WHERE id IN ($(ids_sql "$@")) GROUP BY 1,2,3 ORDER BY 1,2,3" | tr '\n' ' '; }
not_succeeded() { # <id ...>
    sql "SELECT j.kind, j.state, i.seq, i.state, i.error, r.url, (SELECT string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason,''), ' ' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id) FROM jobs j LEFT JOIN job_items i ON i.job_id = j.id AND i.state <> 'succeeded' LEFT JOIN requests r ON r.id = i.request_id WHERE j.id IN ($(ids_sql "$@")) AND j.state <> 'succeeded' ORDER BY j.created_at, i.seq LIMIT 30" 2>&1
}
# told <id ...>: the jobs without exactly one end event, under one delivery id,
# taken once.
told() {
    hooks_seen | jq --compact-output --argjson ids "$(list "$@")" '
        . as $d | [ $ids[] as $id
          | [ $d[] | select(.body.job.id == $id and ((.event // "") | test("^job\\.(completed|failed)$"))) ] as $e
          | {job: $id, delivery_ids: ($e | map(.delivery) | unique | length), taken: ($e | map(select(.answered == 204)) | length)}
          | select(.delivery_ids != 1 or .taken != 1) ]'
}
_told() { [ "$(told "$@")" = '[]' ]; }
events() { # <label> <id ...>
    local label="$1"; shift
    until_true 90 "${label}: every job's end has arrived" _told "$@"
    equal "8 (${label}): each job's end is told once, under one delivery id" "$(told "$@")" '[]'
}
refusals() { klog "$1" | grep --count 'another kage server is running' || true; }
_refused() { [ "$(refusals "$1")" -gt "$2" ]; }
running() { [ "$(docker inspect --format '{{.State.Running}}' "$(_container "$1")" 2> /dev/null)" = true ]; }
_gone() { ! running "$1"; }
_leases_over() { [ "$(sql "SELECT count(*) FROM jobs WHERE state IN ('queued','running','paused') AND lease_until > now()")" = 0 ]; }
_posts() { [ "$(sitelog | jq --arg p "$1" '[.[] | select(.method == "POST" and (.body | startswith("name=" + $p)))] | length')" -ge 1 ]; }
_seen() { [ "$(sitelog | jq --arg from "$1" --arg to "$2" '[.[] | select(.url | split("?")[0] | startswith("/page/")) | (.url | split("?")[0] | ltrimstr("/page/") | tonumber) | select(. >= ($from | tonumber) and . < ($to | tonumber))] | length')" -ge "$3" ]; }
rest() { until_true "${2:-300}" "$1: every job and fetch has ended" _rest; }
quiet_log() { # <label> <service>
    if klog "$2" | grep --quiet -i 'panicked\|a panic'; then fail "$1: no panic in the log of $2" "$(klog "$2" | grep -i -m 5 'panicked\|a panic')"; else pass "$1: no panic in the log of $2"; fi
}
log_of() { # <service> <number>: the last lines that are no debug
    note "the last lines of $1:"
    klog "$1" | grep -v '"level":"DEBUG"' | tail -n "${2:-15}" | cut -c 1-300 | sed 's/^/     | /'
}

# --- 0: the witness can fail -------------------------------------------------
fetch "http://try-a.test/page/9999" 0
fetch "http://try-a.test/page/9999" 0
equal "0: the witness reports a page that was asked twice and was not under way" \
    "$(judge '[]' '["GET a/page/9999"]' | jq 'length')" 1
equal "0: and one that was never asked" "$(judge '[]' '["GET a/page/424242"]' | jq 'length')" 1

# ============================================================================
echo "== A, B: a second server, then a kill =="
IDS=() CARRIED=() WANT=()
for i in $(seq 0 9); do
    flow "$(site "$i")/form?j=F${i}&sent=9000" "F${i}"
    WANT+=("GET ${HOSTS[$((i % 4))]}/form j=F${i}" "POST ${HOSTS[$((i % 4))]}/send name=F${i}")
done
FLOWS=("${IDS[@]}")
until_true 90 "B: a form has been sent and waits for its answer" _posts F
for i in $(seq 0 9); do
    h="${HOSTS[$((i % 4))]}"
    batch "$(site "$i")/page/$((1000 + i * 10))" "$(site "$i")/page/$((1001 + i * 10))?ms=25000" "$(site "$i")/page/$((1002 + i * 10))"
    crawl "$(site "$i")/page/$((2000 + i * 10))?ms=20000"
    carried "B-${i}" "$(site "$i")/page/$((3000 + i))?ms=30000"
    for n in 0 1 2; do WANT+=("GET ${h}/page/$((1000 + i * 10 + n))" "GET ${h}/page/$((2000 + i * 10 + n))"); done
    WANT+=("GET ${h}/page/$((3000 + i))")
done
carried_ids B 10
ALL_B=("${IDS[@]}" "${CARRIED[@]}")
equal "B: there are 40 jobs" "${#ALL_B[@]}" 40

note "A: a second server is started while the first works"
before="$(refusals kage2)"
second start
until_true 40 "A: the second says why it does not start" _refused kage2 "${before}"
[ "${HELD}" = false ] || pass "1 (pages under way): the second is refused and says another server runs"
until_true 30 "A: the second has exited" _gone kage2
equal "1: and it exited, not with 0" "$([ "$(exit_code kage2)" != 0 ] && echo not-0)" not-0
CALL_LIMIT=10 call GET /readyz '' ''
expect 200 "2: the first is ready after the second was refused"

jitter
note "B: SIGKILL"
svc kill kage > /dev/null 2>&1
asked_at_kill="$(counts)"
open_requests="$(unfinished)"
may_twice="$(asked_of "${open_requests}")"
acted="$(sql "SELECT id, url FROM requests WHERE acted_at IS NOT NULL AND finished_at IS NULL")"
open_by_kind="$(sql "SELECT j.kind, count(*) FROM requests r JOIN jobs j ON j.id = r.job_id WHERE r.finished_at IS NULL GROUP BY 1 ORDER BY 1" | tr '\n' ' ')"
note "at the kill: $(states "${ALL_B[@]}")"
note "requests under way by kind of job: ${open_by_kind}"
note "pages asked at the kill: $(jq 'length' <<< "${asked_at_kill}"); under way and asked: $(jq 'length' <<< "${may_twice}"); flows that had acted: $(grep -c . <<< "${acted}")"
for kind in batch crawl flow; do
    if grep --quiet "${kind}|" <<< "${open_by_kind}"; then pass "B: a page of a ${kind} was under way at the kill"; else not_met "B: a page of a ${kind} under way at the kill"; fi
done
if [ -n "${acted}" ]; then pass "B: a flow had acted and was under way at the kill"; else not_met "B: a flow that had acted under way at the kill"; fi

# The pages of a flow that had acted: at most once each.
once=() wanted=("${WANT[@]}")
while IFS='|' read -r id url; do
    [ -n "${id}" ] || continue
    name="$(sed --quiet 's/.*j=\(F[0-9]*\).*/\1/p' <<< "${url}")"
    h="$(sed --quiet 's|http://try-\([a-d]\)\.test.*|\1|p' <<< "${url}")"
    once+=("GET ${h}/form j=${name}" "POST ${h}/send name=${name}")
    kept=()
    for one in "${wanted[@]}"; do
        if [ "${one}" != "GET ${h}/form j=${name}" ] && [ "${one}" != "POST ${h}/send name=${name}" ]; then kept+=("${one}"); fi
    done
    wanted=("${kept[@]}")
done <<< "${acted}"

begun="${SECONDS}"
second start
if second wait; then pass "3: the next server serves after the kill"; else fail "3: the next server serves after the kill" "$(klog kage2 | tail -n 5)"; fi
note "it served $((SECONDS - begun)) s after it was started"
equal "3: and was not refused" "$(refusals kage2)" "$((before + 1))"
SERVER=2
rest B 1000 # a killed server's browsers are closed after six minutes (F523)
note "at the end: $(states "${ALL_B[@]}")"
bad="$(judge "${may_twice}" "$(list "${wanted[@]}")" "$(list "${once[@]+"${once[@]}"}")")"
equal "4, 5, 7: after the kill only a page under way was asked again, none three times, none lost, a form that was sent not again" "${bad}" '[]'
note "pages asked twice: $(counts | jq --compact-output '[to_entries[] | select(.value > 1 and .key != "GET a/page/9999") | .key]')"
NOFLOW=()
for one in "${ALL_B[@]}"; do [[ " ${FLOWS[*]} " == *" ${one} "* ]] || NOFLOW+=("${one}"); done
rows="$(not_succeeded "${NOFLOW[@]}")"
if [ -z "${rows}" ]; then pass "6: every batch, crawl and carried fetch succeeded after the takeover"; else fail "6: every batch, crawl and carried fetch succeeded after the takeover" "${rows}"; fi
equal "6: every crawl has its three pages" \
    "$(sql "SELECT count(*) FROM jobs WHERE id IN ($(ids_sql "${ALL_B[@]}")) AND kind = 'crawl' AND items_succeeded <> 3")" 0
acted_ids=()
while IFS='|' read -r id url; do
    [ -n "${id}" ] || continue
    acted_ids+=("'${id}'")
    call GET "/v1/results/${id}"
    check "7: a flow that had acted ends flow_acted" '.reason == "flow_acted" and .outcome != "ok"' "$(jq --compact-output '{outcome, reason, state}' <<< "${BODY}")"
done <<< "${acted}"
others="$(IFS=,; echo "${acted_ids[*]+"${acted_ids[*]}"}")"
rows="$(sql "SELECT j.state, i.seq, i.error, r.url, (SELECT string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason,''), ' ' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id) FROM jobs j JOIN job_items i ON i.job_id = j.id LEFT JOIN requests r ON r.id = i.request_id WHERE j.id IN ($(ids_sql "${FLOWS[@]}")) AND j.state <> 'succeeded' AND r.url IS NOT NULL AND r.id NOT IN (${others:-'00000000-0000-0000-0000-000000000000'}) ORDER BY j.created_at, i.seq LIMIT 20" 2>&1)"
if [ -z "${rows}" ]; then pass "7: every flow that had not acted succeeded"; else fail "7: every flow that had not acted succeeded" "${rows}"; fi
equal "8: no job ended worker_lost" "$(sql "SELECT count(*) FROM jobs WHERE error = 'worker_lost'")" 0
events B "${IDS[@]}"
quiet_log B kage2
rm -f "${OUT}"/carried-B-*

# ============================================================================
echo "== C: a stop with pages under way, the first started meanwhile =="
IDS=() CARRIED=() WANT=()
for i in $(seq 0 3); do
    flow "$(site "$i")/form?j=G${i}&sent=9000" "G${i}"
    WANT+=("GET ${HOSTS[$((i % 4))]}/form j=G${i}" "POST ${HOSTS[$((i % 4))]}/send name=G${i}")
done
until_true 90 "C: a form has been sent and waits for its answer" _posts G
for i in $(seq 0 3); do
    h="${HOSTS[$((i % 4))]}"
    batch "$(site "$i")/page/$((4000 + i * 10))?ms=15000" "$(site "$i")/page/$((4001 + i * 10))"
    crawl "$(site "$i")/page/$((5000 + i * 10))?ms=15000"
    carried "C-${i}" "$(site "$i")/page/$((6000 + i))?ms=18000"
    WANT+=("GET ${h}/page/$((4000 + i * 10))" "GET ${h}/page/$((4001 + i * 10))" "GET ${h}/page/$((6000 + i))")
    for n in 0 1 2; do WANT+=("GET ${h}/page/$((5000 + i * 10 + n))"); done
done
carried_ids C 4
ALL_C=("${IDS[@]}" "${CARRIED[@]}")
jitter
open_requests="$(unfinished)"
if [ "$(jq 'length' <<< "${open_requests}")" -ge 1 ]; then pass "C: pages were under way at the stop ($(jq 'length' <<< "${open_requests}"))"; else not_met "C: pages under way at the stop"; fi
before="$(refusals kage)"
begun="${SECONDS}"
svc stop kage2 > /dev/null 2>&1 &
stopping=$!
sleep 1
svc start kage > /dev/null 2>&1
until_true 30 "C: the first, started during the wind-down, says why it does not start" _refused kage "${before}"
if [ "${HELD}" = true ]; then
    if running kage2; then pass "1 (a winding down server): it is refused while the other stops"; else not_met "C: the refusal seen while the stopping server still ran"; fi
fi
wait "${stopping}"
note "the stop took $((SECONDS - begun)) s"
equal "9: the stopped server exited with 0" "$(exit_code kage2)" 0
log_of kage2 8
svc restart kage > /dev/null 2>&1
SERVER=1
must ready 180
rest C 300
note "at the end: $(states "${ALL_C[@]}")"
equal "9: across the stop and the takeover no page was asked twice, none lost, each form once" "$(judge '[]' "$(list "${WANT[@]}")")" '[]'
rows="$(not_succeeded "${ALL_C[@]}")"
if [ -z "${rows}" ]; then pass "9: every job succeeded, flows included"; else fail "9: every job succeeded, flows included" "${rows}"; fi
events C "${IDS[@]}"
quiet_log C kage
quiet_log C kage2
rm -f "${OUT}"/carried-C-*

# ============================================================================
echo "== D: frozen past its lease, the lock taken, then awake =="
keep_logs > /dev/null 2>&1
# Made anew with the next start, so its log begins again.
dc rm --force --stop kage2 > /dev/null 2>&1
# The second works five jobs at once here, so that new ones are still unclaimed
# when the first wakes: two claims meet the same rows.
extra="$(run_dir)/extra.yaml"
jq '.services.kage2.environment.KAGE__JOBS__MAX_RUNNING = "5"' "${extra}" > "${OUT}/extra.tmp" && cat "${OUT}/extra.tmp" > "${extra}"
rm -f "${OUT}/extra.tmp"
IDS=() CARRIED=() WANT=()
for i in $(seq 0 4); do
    h="${HOSTS[$((i % 4))]}"
    batch "$(site "$i")/page/$((7000 + i * 10))?ms=20000" "$(site "$i")/page/$((7001 + i * 10))" "$(site "$i")/page/$((7002 + i * 10))?ms=20000"
    crawl "$(site "$i")/page/$((8000 + i * 10))?ms=20000"
    carried "D-${i}" "$(site "$i")/page/$((9000 + i))?ms=25000"
    WANT+=("GET ${h}/page/$((9000 + i))")
    for n in 0 1 2; do WANT+=("GET ${h}/page/$((7000 + i * 10 + n))" "GET ${h}/page/$((8000 + i * 10 + n))"); done
done
carried_ids D 5
ALL_D=("${IDS[@]}" "${CARRIED[@]}")
until_true 60 "D: the crawls' seeds are under way" _seen 8000 8100 5
jitter
note "D: the first is frozen"
svc pause kage > /dev/null 2>&1
frozen="${SECONDS}"
open_requests="$(unfinished)"
may_twice="$(asked_of "${open_requests}")"
if [ "$(jq 'length' <<< "${may_twice}")" -ge 3 ]; then pass "D: pages were under way at the freeze ($(jq 'length' <<< "${may_twice}"))"; else not_met "D: pages under way at the freeze"; fi
until_true 60 "D: every lease has run out" _leases_over
before="$(refusals kage2)"
second start
until_true 40 "D: the second is refused while the first is frozen" _refused kage2 "${before}"
if [ "${HELD}" = true ]; then pass "1 (a frozen server): the second is refused"; until_true 20 "D: it has exited" _gone kage2; else log_of kage2; fi
ended="$(sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE datname = current_database() AND application_name LIKE 'kage %'")"
note "sessions of the frozen server that the database ended: ${ended}"
check "D: the frozen server had sessions to end" '. >= 1' "${ended:-0}"
second start
if second wait; then pass "D: the second serves once the frozen one's sessions are gone"; else fail "D: the second serves once the frozen one's sessions are gone" "$(klog kage2 | tail -n 5)"; fi
SERVER=2
NEW=()
for i in $(seq 0 7); do
    batch "$(site "$i")/page/$((9500 + i))?ms=3000"
    NEW+=("${JOB}")
    WANT+=("GET ${HOSTS[$((i % 4))]}/page/$((9500 + i))")
done
note "new jobs that nobody has claimed yet: $(sql "SELECT count(*) FROM jobs WHERE id IN ($(ids_sql "${NEW[@]}")) AND worker IS NULL AND finished_at IS NULL")"
restarts_before="$(restarts kage)"
took_before="$(klog kage | grep --count "took this database's lock" || true)"
woke_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
note "D: the first wakes at ${woke_at}, frozen for $((SECONDS - frozen)) s"
svc unpause kage > /dev/null 2>&1
woke="${SECONDS}"
_left() { [ "$(restarts kage)" -gt "${restarts_before}" ]; }
until_true 70 "D: the woken server has exited" _left
after=$((SECONDS - woke))
equal "10: the woken server is gone within 40 s" "$([ "${HELD}" = true ] && [ "${after}" -le 40 ] && echo yes || echo "no, ${after} s, gone=${HELD}")" yes
equal "10: and said that another server holds the lock" \
    "$([ "$(klog kage | grep --count "took this database's lock" || true)" -gt "${took_before}" ] && echo yes)" yes
note "what the woken server said from ${woke_at} on, until it was gone or started again:"
dc logs --no-color --no-log-prefix --since "${woke_at}" kage 2>&1 | grep -v '"level":"DEBUG"' | head -n 40 | cut -c 1-330 | sed 's/^/     | /'
svc stop kage > /dev/null 2>&1
rest D 300
note "at the end: $(states "${ALL_D[@]}" "${NEW[@]}")"
bad="$(judge "${may_twice}" "$(list "${WANT[@]}")")"
equal "5, 11: only a page under way at the freeze was asked again, none three times, none lost" "${bad}" '[]'
rows="$(not_succeeded "${ALL_D[@]}" "${NEW[@]}")"
if [ -z "${rows}" ]; then pass "6, 11: every job succeeded"; else fail "6, 11: every job succeeded" "${rows}"; fi
events D "${IDS[@]}"
quiet_log D kage
quiet_log D kage2
rm -f "${OUT}"/carried-D-*

# ============================================================================
echo "== E: a stall longer than the lease, nobody to take over =="
IDS=() CARRIED=() WANT=()
for i in $(seq 0 2); do
    h="${HOSTS[$((i % 4))]}"
    batch "$(site "$i")/page/$((9600 + i))?ms=20000" "$(site "$i")/page/$((9610 + i))"
    crawl "$(site "$i")/page/$((9700 + i * 10))?ms=20000"
    WANT+=("GET ${h}/page/$((9600 + i))" "GET ${h}/page/$((9610 + i))")
    for n in 0 1 2; do WANT+=("GET ${h}/page/$((9700 + i * 10 + n))"); done
done
until_true 60 "E: the slow pages are under way" _seen 9700 9800 3
jitter
started_before="$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage2)")"
svc pause kage2 > /dev/null 2>&1
if [ "$(jq 'length' <<< "$(asked_of "$(unfinished)")")" -ge 1 ]; then pass "E: pages were under way at the stall"; else not_met "E: pages under way at the stall"; fi
until_true 60 "E: every lease has run out" _leases_over
svc unpause kage2 > /dev/null 2>&1
rest E 200
note "at the end: $(states "${IDS[@]}")"
equal "12: after the stall no page was asked twice, none lost" "$(judge '[]' "$(list "${WANT[@]}")")" '[]'
rows="$(not_succeeded "${IDS[@]}")"
if [ -z "${rows}" ]; then pass "12: every job succeeded"; else fail "12: every job succeeded" "${rows}"; fi
equal "12: the server went on, it was not started again" "$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage2)")" "${started_before}"
events E "${IDS[@]}"
quiet_log E kage2

# ============================================================================
echo "== the end =="
equal "7: no form came twice" "$(counts | jq --compact-output '[to_entries[] | select((.key | startswith("POST ")) and .value > 1)]')" '[]'
equal "nobody was asked for /robots.txt" "$(sitelog | jq '[.[] | select(.url | startswith("/robots.txt"))] | length')" 0
equal "8: no job ended worker_lost, at the end too" "$(sql "SELECT count(*) FROM jobs WHERE error = 'worker_lost'")" 0
note "jobs in all, by kind and state: $(sql "SELECT kind, state, count(*) FROM jobs GROUP BY 1,2 ORDER BY 1,2" | tr '\n' ' ')"
log_of kage2 12
# 13: the server that took over answers for every job, the killed one's too.
BOOKS_ONLY='' books 200
note "ERROR lines of the second server: $(klog kage2 | grep --count '"level":"ERROR"' || true)"
klog kage2 | grep '"level":"ERROR"' | cut -c 1-400 | sort -u -t: -k 4 | head -n 8 | sed 's/^/     | /'
finish
