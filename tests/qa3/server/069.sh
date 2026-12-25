#!/usr/bin/env bash
# try: batches of 12 pages (levels 0, 1, 3) with the server stopped and started at 15 moments, then once with a wind_down too short
# limit: 30m
#
# The numbers in the checks are those of "Expected" in agents/069.md. The
# main rounds keep the shipped wind_down (150 s) and grace period (200 s): a
# batch of 12 pages, stopped up to six times, and a new one until 15 stops
# have fallen on an unfinished batch. The moments hang on what the sites have
# been asked, plus a time drawn from the seed below (QA3_SEED=n draws them
# again). The last round has a wind_down of 2 s and pages of 25 s.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up || exit 3
for s in a b c d; do serve "try-${s}.test" "${HERE}/site.mjs" || exit 3; done
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-c.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

hook="\"webhook\":{\"url\":\"${HOOKS}/069\",\"secret\":\"${HOOK_SECRET}\"}"
now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
# level_of <site letter>
level_of() { case "$1" in a | b) echo 3 ;; c) echo 1 ;; *) echo 0 ;; esac; }
# item <site> <page> <ms> <round>
item() { echo "{\"url\":\"http://try-$1.test/page/$2?ms=$3&r=$4\",\"level\":$(level_of "$1")}"; }

# --- the witness: the sites' own logs ---------------------------------------
all_log() { for s in a b c d; do served "try-${s}.test" | grep -E '^[0-9]{4}-' | sed "s/^/${s} /"; done; }
log_json() { all_log | jq -R -s '[split("\n")[] | select(length > 0) | split(" ") | {site: .[0], at: .[1], method: .[2], url: .[3]}]'; }
# asks <round>: how many pages of that round's batch the sites have been asked for.
asks() { all_log | grep -c -E " GET /page/[0-9]+\?ms=[0-9]+&r=$1\$"; }

# --- what the server says ---------------------------------------------------
lines() { klog | grep -c -- "$1"; }
job_state() { sql "SELECT state FROM jobs WHERE id = '$1'"; }
ended() { case "$(job_state "$1")" in succeeded | partial | failed | cancelled) return 0 ;; *) return 1 ;; esac; }
is_ready() { curl --silent --fail --max-time 3 "$(base)/readyz"; }

STOPS=0 UNDER=0 STOPPING_SEEN=0 REFUSED_SEEN=0
BAD_STOP='' BAD_IDLE='' BAD_HELD='' BAD_LOST='' BAD_READY=''

# watch_stop <pid>: while the server stops, what it says to others.
watch_stop() {
    while kill -0 "$1" 2> /dev/null; do
        CALL_LIMIT=3 call GET /readyz '' ''
        if [ "${STATUS}" = 503 ] && [ "$(value .status)" = stopping ]; then
            STOPPING_SEEN=$((STOPPING_SEEN + 1))
            if [ "${REFUSED_SEEN}" -lt 1 ]; then
                CALL_LIMIT=3 call POST /v1/jobs '{"type":"batch","urls":["http://try-d.test/page/77?ms=0&r=77"],"defaults":{"level":0}}'
                if [ "${STATUS}" != 000 ]; then
                    REFUSED_SEEN=1
                    problem 503 unavailable "2: a job sent while the server stops is refused as unavailable"
                fi
            fi
        elif [ "${STATUS}" != 000 ] && [ "${STOPPING_SEEN}" -eq 0 ]; then
            note "while stopping, before any 'stopping': readyz HTTP ${STATUS} $(head -c 120 <<< "${BODY}")"
        fi
        sleep 0.2
    done
}
# stop_server: stops it and says how that went. Leaves T (the signal, about),
# TOOK_MS, WAITED (how many pages the log says it waited for).
stop_server() {
    local before after begun pid code
    before="$(lines 'the server stops: the pages that are being read')"
    T="$(now)"
    begun="$(date +%s%3N)"
    svc stop kage > /dev/null 2>&1 &
    pid=$!
    watch_stop "${pid}"
    wait "${pid}"
    TOOK_MS=$(($(date +%s%3N) - begun))
    code="$(exit_code kage)"
    after="$(lines 'the server stops: the pages that are being read')"
    WAITED=0
    if [ "${after}" -gt "${before}" ]; then
        WAITED="$(klog | grep 'the server stops: the pages that are being read' | tail -n 1 | jq -r '.attempts // .fields.attempts // 1')"
    fi
    note "signal ${T}: stopped after ${TOOK_MS} ms, exit ${code}, pages waited for: ${WAITED}"
    if [ "${code}" = 137 ] || [ "${TOOK_MS}" -gt 200000 ]; then BAD_STOP+="stop at ${T}: ${TOOK_MS} ms, exit ${code}"$'\n'; fi
    if [ "${WAITED}" = 0 ] && [ "${TOOK_MS}" -gt 30000 ]; then BAD_IDLE+="stop at ${T}: ${TOOK_MS} ms with no page said to be under way"$'\n'; fi
    local held lost
    held="$(sql "SELECT id, state, lost_leases FROM jobs WHERE worker IS NOT NULL AND state IN ('queued','running','paused')")"
    if [ -n "${held}" ]; then BAD_HELD+="after the stop at ${T}: ${held}"$'\n'; fi
    lost="$(sql "SELECT id, state, lost_leases FROM jobs WHERE lost_leases > 0")"
    if [ -n "${lost}" ]; then BAD_LOST+="after the stop at ${T}: ${lost}"$'\n'; fi
}
start_server() {
    local begun="${SECONDS}"
    svc start kage > /dev/null 2>&1
    until is_ready > /dev/null 2>&1; do
        if [ $((SECONDS - begun)) -ge 90 ]; then BAD_READY+="not ready 90 s after the start at $(now)"$'\n'; return 0; fi
        sleep 0.5
    done
    note "ready again after $((SECONDS - begun)) s"
}

# rows <items json> <log json>: one object per item.
rows() {
    jq -c -n --argjson items "$1" --argjson log "$2" '
        [ $items.items[]
          | (.url | capture("^http://try-(?<s>[a-d])\\.test(?<p>/.*)$")) as $u
          | (.result.attempts // []) as $a
          | { seq, s: $u.s, path: $u.p, state, outcome, error,
              asks: ([$log[] | select(.site == $u.s and .url == $u.p)] | length),
              recorded: ([$a[] | select((.reason // "") as $r | ["context_busy", "context_conflict", "store_unavailable"] | index($r) | not)] | length),
              attempts: [$a[] | "\(.outcome)/\(.reason // "-")"],
              personas: [$a[] | .persona | select(. != null)] } ]'
}
show_rows() { jq -r '.[] | "     \(.seq) try-\(.s)\(.path) \(.state) asks=\(.asks) \(.attempts | join(" ")) \([.personas[] | .[-6:]] | join(" "))"' <<< "$1"; }
none_of() { jq -c "[.[] | select($2)]" <<< "$1"; }

errors_of_this_log() {
    equal "10: no ERROR line in the server's log ($1)" "$(klog | grep -c '"level":"ERROR"')" 0
    klog | grep '"level":"ERROR"' | head -n 15 | cut -c 1-600 | sed 's/^/     | /'
    equal "6: no warning that a job lost its worker ($1)" "$(lines 'lost its worker')" 0
}

# --- the main rounds ---------------------------------------------------------
MS=(0 1500 3000 5000 6500)
round=0
while [ "${STOPS}" -lt 15 ] && [ "${round}" -lt 6 ] && [ "${SECONDS}" -lt 600 ]; do
    round=$((round + 1))
    list=()
    for n in 1 2 3; do
        for s in a b c d; do
            ms="${MS[$((RANDOM % 5))]}"
            list+=("$(item "${s}" "${n}" "${ms}" "${round}")")
        done
    done
    echo "==> round ${round}: a batch of 12 pages"
    job "{\"type\":\"batch\",\"items\":[$(IFS=,; echo "${list[*]}")],${hook}}"
    must expect 201 "round ${round}: the batch is accepted"
    batch="${JOB}"
    base_asks=0 stops_here=0
    while [ "${stops_here}" -lt 6 ] && [ "${STOPS}" -lt 15 ] && [ "${SECONDS}" -lt 600 ]; do
        # The next page of the batch to be asked for, or 30 s of none.
        limit=$((SECONDS + 30))
        until [ "$(asks "${round}")" -gt "${base_asks}" ] || ended "${batch}" || [ "${SECONDS}" -ge "${limit}" ]; do sleep 0.2; done
        offset=$((RANDOM % 4500))
        sleep "$(awk -v ms="${offset}" 'BEGIN { printf "%.3f", ms / 1000 }')"
        if ended "${batch}"; then break; fi
        STOPS=$((STOPS + 1)) stops_here=$((stops_here + 1))
        note "stop ${STOPS} (round ${round}): ${offset} ms after page $((base_asks + 1)) or later was asked; $(asks "${round}") asked so far; job $(job_state "${batch}")"
        stop_server
        if [ "${WAITED}" != 0 ]; then UNDER=$((UNDER + 1)); fi
        base_asks="$(asks "${round}")"
        start_server
    done
    job_end "${batch}" 300
    check "4: round ${round}: the job succeeded, 12 of 12" '.state == "succeeded" and .items.total == 12 and .items.succeeded == 12'
    call GET "/v1/jobs/${batch}/items?limit=100"
    items="${BODY}"
    log="$(log_json)"
    table="$(rows "${items}" "${log}")"
    show_rows "${table}"
    equal "5: round ${round}: one item per page" "$(jq 'length' <<< "${table}")" 12
    equal "5: round ${round}: twelve requests in the store, each an item's own" \
        "$(sql "SELECT count(*), count(DISTINCT i.request_id) FROM requests r JOIN job_items i ON i.request_id = r.id WHERE r.job_id = '${batch}'")|$(sql "SELECT count(*) FROM requests WHERE job_id = '${batch}'")" "12|12|12"
    equal "3, 4: round ${round}: every page asked for once" "$(none_of "${table}" '.asks != 1')" "[]"
    # A browser that says it is still busy asked the site nothing (S 8.3).
    note "refusals that asked nothing: $(none_of "${table}" '.attempts | any(test("context_|store_unavailable"))')"
    equal "3, 4: round ${round}: every item has one attempt that asked, ok, none interrupted" \
        "$(none_of "${table}" '[.attempts[] | select(test("context_busy|context_conflict|store_unavailable") | not)] != ["ok/-"]')" "[]"
    equal "5: round ${round}: every ask is on the record" "$(none_of "${table}" '.asks != .recorded')" "[]"
    for s in a b c; do
        equal "9: round ${round}: try-${s} (level $(level_of "${s}")) was read by one persona across the restarts" \
            "$(jq --arg s "${s}" '[.[] | select(.s == $s) | .personas[]] | unique | length' <<< "${table}")" 1
        equal "9: round ${round}: try-${s}'s pages were first asked in the order given" \
            "$(jq -r --arg s "${s}" --arg r "&r=${round}" '[.[] | select(.site == $s and (.url | endswith($r))) | .url | capture("^/page/(?<n>[0-9]+)").n] | reduce .[] as $n ([]; if index([$n]) then . else . + [$n] end) | join(",")' <<< "${log}")" "1,2,3"
    done
done

echo "==> the stops of the main rounds: ${STOPS} on an unfinished batch, ${UNDER} with a page under way, in ${round} batches"
if [ "${STOPS}" -ge 15 ]; then pass "the run: 15 stops fell on an unfinished batch"; else not_met "only ${STOPS} stops fell on an unfinished batch"; fi
if [ "${UNDER}" -ge 5 ]; then pass "the run: at least 5 stops found a page under way (${UNDER})"; else not_met "only ${UNDER} stops found a page under way"; fi
equal "1: every stop ended by itself within the grace period" "${BAD_STOP}" ""
equal "1: a stop with nothing under way took no 30 s" "${BAD_IDLE}" ""
equal "6: after a stop no job is left in a worker's hands" "${BAD_HELD}" ""
equal "6: no job counted a lost worker" "${BAD_LOST}" ""
equal "11: the server was ready after every start" "${BAD_READY}" ""
if [ "${STOPPING_SEEN}" -gt 0 ]; then pass "2: /readyz said 503 stopping while pages were waited for (${STOPPING_SEEN} times)"; else not_met "2: /readyz was never caught during a stop"; fi
[ "${REFUSED_SEEN}" -gt 0 ] || not_met "2: no job could be sent during a stop"
equal "3: the shipped wind_down cut nothing" "$(lines 'pages were still being read when the wait was over')" 0
errors_of_this_log "main rounds"

# --- a wind_down too short -----------------------------------------------------
echo "==> wind_down 2 s, pages of 25 s under way at the stop"
setting KAGE__JOBS__WIND_DOWN=2s
recreate kage > /dev/null 2>&1
must ready 120
r=90
job "{\"type\":\"batch\",\"items\":[$(item a 1 25000 ${r}),$(item c 1 25000 ${r}),$(item d 1 25000 ${r}),$(item a 2 500 ${r}),$(item a 3 500 ${r}),$(item b 1 500 ${r})],${hook}}"
must expect 201 "7: the batch of the cut is accepted"
batch="${JOB}"
slow_asked() { [ "$(all_log | grep -c -E " /page/1\?ms=25000&r=${r}\$")" -ge "$1" ]; }
must until_true 60 "a slow page is under way" slow_asked 1
# The other two, if they come within 12 s: the first answer is due after 25.
limit=$((SECONDS + 12))
until slow_asked 3 || [ "${SECONDS}" -ge "${limit}" ]; do sleep 0.3; done
sleep "1.$((RANDOM % 9))"
stop_server
# The server is gone and the sites' logs are complete: every slow page asked
# for by now was cut, if its answer was not due for 4 s more at the signal.
under="$(jq -c -n --argjson log "$(log_json)" --arg t "${T}" '
    def secs: (.[0:19] + "Z" | fromdate) + ((.[20:23] | tonumber) / 1000);
    [$log[] | select((.url | endswith("ms=25000&r=90")) and (.at | secs) + 21 > ($t | secs)) | .site] | unique')"
note "under way at the signal: ${under}"
if [ "${under}" = "[]" ]; then not_met "7: no slow page was under way at the signal"; finish; fi
note "7: the stop with wind_down 2 s took ${TOOK_MS} ms and waited for ${WAITED}"
equal "7: the stop took wind_down and no more than the 50 s beside it" "$([ "${TOOK_MS}" -le 52000 ] && echo yes || echo "no, ${TOOK_MS} ms")" yes
equal "1: and it ended by itself" "$([ "$(exit_code kage)" != 137 ] && echo yes || echo killed)" yes
equal "7: the log says that pages were cut" "$([ "$(lines 'pages were still being read when the wait was over')" -ge 1 ] && echo yes || echo no)" yes
BAD_READY=''
start_server
equal "11: it is ready again" "${BAD_READY}" ""
begun="${SECONDS}"
job_end "${batch}" 300
note "the job ended $((SECONDS - begun)) s after the restart"
check "7, 11: the job of the cut pages succeeded, 6 of 6" '.state == "succeeded" and .items.succeeded == 6'
call GET "/v1/jobs/${batch}/items?limit=100"
table="$(rows "${BODY}" "$(log_json)")"
show_rows "${table}"
cut_rows="$(jq -c --argjson under "${under}" '[.[] | select(.path == "/page/1?ms=25000&r=90") | select(.s as $s | $under | index([$s]))]' <<< "${table}")"
rest_rows="$(jq -c --argjson under "${under}" '[.[] | select((.path == "/page/1?ms=25000&r=90" and (.s as $s | $under | index([$s]))) | not)]' <<< "${table}")"
equal "7: each cut page was asked for twice" "$(none_of "${cut_rows}" '.asks != 2')" "[]"
equal "7: its record says interrupted, then ok" "$(none_of "${cut_rows}" '.attempts != ["provider_error/interrupted", "ok/-"]')" "[]"
equal "7: a page not under way was asked for once, one attempt" "$(none_of "${rest_rows}" '.asks != 1 or .attempts != ["ok/-"]')" "[]"
equal "5: every ask of the cut round is on the record" "$(none_of "${table}" '.asks != .recorded')" "[]"
first="$(jq -r '.[] | select(.s == "a" and (.path | startswith("/page/1?"))) | .personas[0]' <<< "${table}")"
later="$(jq -r '[.[] | select(.s == "a" and (.path | startswith("/page/1?") | not)) | .personas[]] | unique | join(",")' <<< "${table}")"
note "try-a: the cut page's personas $(jq -c '[.[] | select(.s == "a" and (.path | startswith("/page/1?"))) | .personas[]]' <<< "${table}"), the later pages' ${later}"
equal "9: try-a's later pages are read by the persona that was its visitor before the stop" "${later}" "${first}"
equal "8: the cut cooled no persona for a site" "$(sql "SELECT persona_id, domain, cooldown_until, last_outcome FROM persona_domain_state WHERE cooldown_until > now()")" ""
equal "8: and no persona is out of work" "$(sql "SELECT id, state, cooling_reason FROM personas WHERE retired_at IS NULL AND state <> 'active'")" ""
equal "6: no job counted a lost worker" "${BAD_LOST}$(sql "SELECT id, lost_leases FROM jobs WHERE lost_leases > 0")" ""
equal "6: no job was left in a worker's hands" "${BAD_HELD}" ""
errors_of_this_log "wind_down 2 s"

# --- the end --------------------------------------------------------------------
log="$(log_json)"
equal "12: no robots.txt was asked for" "$(jq '[.[] | select(.url == "/robots.txt")] | length' <<< "${log}")" 0
equal "12: no form was sent" "$(jq '[.[] | select(.method != "GET")] | length' <<< "${log}")" 0
note "requests that are no page of a batch: $(jq -c '[.[] | select(.url | test("^/page/[0-9]+\\?ms=") | not) | "\(.site)\(.url)"] | group_by(.) | map({(.[0]): length}) | add' <<< "${log}")"
# A witness that could not see would pass the checks above: it does see.
equal "the witness reads 0 for a page nobody sent" "$(jq '[.[] | select(.url == "/page/9?ms=0&r=1")] | length' <<< "${log}")" 0
equal "and 1 or more for one that was" "$(jq '[.[] | select(.url | startswith("/page/1?"))] | length > 0' <<< "${log}")" true
books
klog | grep '"level":"WARN"' | cut -c 1-300 | head -n 20 | sed 's/^/     | /'
finish
