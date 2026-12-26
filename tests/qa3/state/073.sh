#!/usr/bin/env bash
# try: the server is killed before a flow's first click, right after it, and after its last step, under a clicking and a reading flow
# limit: 25m
#
# Each round starts two flows side by side, one that sends a form (K) and one
# that only reads (R), and kills the server at one moment: (1) before the first
# click, (2) right after it, (3) after the last step with no result written,
# (4) with the result written and the items not. Rounds 3 and 4 hold the moment
# open with a lock on the table that is written next. The numbers of the checks
# are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# --- the pages ------------------------------------------------------------

BUTTON='<button id="order" style="font-size:24px;padding:20px 40px">Place the order</button>'
DONE_P='<p id="done">Ordered, thank you.</p>'
LATE_P='<p id="late">Here it is, at last.</p>'

# <path> <ms> <html>: a page with some words, where the html appears after ms.
body_of() {
    echo "<!doctype html><title>An order</title><h1>An order</h1><p>A page with some words to read, and a few more after them, where something can be ordered.</p><form method=\"post\" action=\"$1-sent\"><input type=\"hidden\" name=\"item\" value=\"lamp\"><div id=\"box\"></div></form><script>setTimeout(() => { document.getElementById('box').innerHTML = '$3'; }, $2);</script>"
}
# <path> <ms the first time it is asked> <ms from then on> <html>
appears() {
    page "$(jq --compact-output --null-input --arg path "$1" --arg one "$(body_of "$1" "$2" "$4")" \
        --arg two "$(body_of "$1" "$3" "$4")" '{path: $path, times: [{body: $one}, {body: $two}]}')"
}
appears /k1 25000 100 "${BUTTON}"
appears /k1-sent 100 100 "${DONE_P}"
appears /r1 25000 100 "${LATE_P}"
appears /k2 100 100 "${BUTTON}"
appears /k2-sent 20000 100 "${DONE_P}"
appears /r2 40000 100 "${LATE_P}"
appears /k3 100 100 "${BUTTON}"
appears /k3-sent 100 100 "${DONE_P}"
appears /r3 100 100 "${LATE_P}"
# Round 4 locks a table once both pages are asked for: the flows end well after.
appears /k4 15000 15000 "${BUTTON}"
appears /k4-sent 100 100 "${DONE_P}"
appears /r4 15000 15000 "${LATE_P}"

# --- the flows ------------------------------------------------------------

flow() { echo "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":280000,\"actions\":[$1]}"; }
goto() { echo "{\"action\":\"goto\",\"url\":\"$1\"}"; }
waits() { echo "{\"action\":\"wait_for\",\"selector\":\"$1\",\"timeout_ms\":90000}"; }
CLICK='{"action":"click","selector":"#order","timeout_ms":90000}'
# <host K> <host R> <round>: starts both; leaves K and R, their jobs.
start_both() {
    job "$(flow "$(goto "http://$1:8091/k$3"),${CLICK},$(waits '#done')")"
    must expect 201 "round $3: the clicking flow is taken"
    K="${JOB}"
    job "$(flow "$(goto "http://$2:8091/r$3"),$(waits '#late')")"
    must expect 201 "round $3: the reading flow is taken"
    R="${JOB}"
    note "round $3: clicking job ${K}, reading job ${R}"
}

# --- what the database holds ----------------------------------------------

acted_of() { sql "SELECT count(*) FROM requests WHERE job_id = '$1' AND acted_at IS NOT NULL"; }
attempts_of() { sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '$1'"; }
results_of() { sql "SELECT count(*) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.job_id = '$1'"; }
open_items_of() { sql "SELECT count(*) FROM job_items WHERE job_id = '$1' AND finished_at IS NULL"; }
# <job>: what is stored of it, printed.
stored() {
    note "job $1 (state|held|lost leases): $(sql "SELECT state, worker IS NOT NULL, lost_leases FROM jobs WHERE id = '$1'")"
    note "  items (seq|state|request): $(sql "SELECT seq, state, coalesce(request_id::text, '-') FROM job_items WHERE job_id = '$1' ORDER BY seq" | tr '\n' ' ')"
    note "  requests (id|acted|finished|outcome|has a result): $(sql "SELECT r.id, r.acted_at IS NOT NULL, r.finished_at IS NOT NULL, coalesce(r.outcome, '-'), s.id IS NOT NULL FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.job_id = '$1'" | tr '\n' ' ')"
    note "  attempts (n|outcome|reason|is_final): $(sql "SELECT a.n, a.outcome, coalesce(a.reason, '-'), a.is_final FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '$1' ORDER BY a.n" | tr '\n' ' ')"
}

# --- the kill, the lock, the start ----------------------------------------

# <round>
kill_kage() {
    svc kill kage > /dev/null 2>&1
    must equal "round $1: the server was killed" "$(exit_code kage)" 137
    note "round $1: killed at $(date -u +%T)"
}
start_kage() {
    svc start kage > /dev/null 2>&1
    ready 120 3
    [ "${HELD}" = true ] || { klog kage | tail -n 15 | cut -c 1-400; finish; }
}
LOCKER=''
# <table>: holds off every write to it, reads pass, until `unlock`.
lock() {
    sql "BEGIN; LOCK TABLE $1 IN EXCLUSIVE MODE; SELECT pg_sleep(600); COMMIT;" > "${OUT}/lock-$1.txt" 2>&1 &
    LOCKER=$!
}
locked() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE relation = '$1'::regclass AND mode = 'ExclusiveLock' AND granted")" = 1 ]; }
unlock() {
    sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE query LIKE 'BEGIN; LOCK TABLE%' AND pid <> pg_backend_pid()" > /dev/null
    wait "${LOCKER}" 2> /dev/null
}
# The sessions of the killed server still wait for the lock and would write
# once it is let go: they end first.
end_sessions() {
    note "sessions of the killed server ended: $(sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name LIKE 'kage %'")"
}
# <text of the statement>: how many of the server's statements wait for a lock.
waiting() { sql "SELECT count(*) FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock' AND query ILIKE '%$1%'"; }
activity() { sql "SELECT application_name, state, wait_event_type, left(query, 120) FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND state <> 'idle'" | head -n 12; }

# --- how a flow ended -----------------------------------------------------

# <job>: waits for its end; leaves ENDED, ITEMS, RESULT_STATUS and RESULT.
ended() {
    local request
    job_end "$1" 400
    ENDED="$(value .state)"
    call GET "/v1/jobs/$1/items?limit=50"
    ITEMS="${BODY}"
    request="$(value '.items[-1].request_id // empty')"
    note "items (seq action state outcome error step.ok step.error):"
    value '.items[] | "\(.seq) \(.step.action) \(.state) \(.outcome) \(.error) \(.step.ok) \(.step.error)"' "${ITEMS}" | sed 's/^/     | /'
    stored "$1"
    call GET "/v1/results/${request}"
    RESULT_STATUS="${STATUS}" RESULT="${BODY}"
    note "GET /v1/results/${request}: HTTP ${STATUS} $(value '{outcome, reason, final_url}' | tr -d '\n')"
}
# <sentence> <job> <round>: a flow that had acted and has no result.
ended_acted() {
    ended "$2"
    equal "$1. the clicking flow's job ends failed" "${ENDED}" failed
    check "$1. its last item is failed, provider_error, flow_acted" \
        '.items[-1] | .state == "failed" and .outcome == "provider_error" and .error == "flow_acted"' "${ITEMS}"
    check "$1. no step claims to have been done or not" \
        '[.items[:-1][] | .step.ok] | length == 3 and all(. == null)' "${ITEMS}"
    equal "$1. GET of its result answers" "${RESULT_STATUS}" 200
    check "$1. with provider_error and the reason flow_acted" \
        '.outcome == "provider_error" and .reason == "flow_acted"' "${RESULT}"
    equal "$1. the site got the form once" "$(asked "/k$3-sent")" 1
    equal "$1. and its first page was asked for once" "$(asked "/k$3")" 1
}
# <sentence> <job> <path> <what>: a flow that was run again from its start.
ended_again() {
    ended "$2"
    equal "$1. the $4 flow's job succeeded" "${ENDED}" succeeded
    check "$1. every step and the final page succeeded" '[.items[].state] | length >= 3 and all(. == "succeeded")' "${ITEMS}"
    equal "$1. GET of its result answers" "${RESULT_STATUS}" 200
    check "$1. with ok and no reason" '.outcome == "ok" and .reason == null' "${RESULT}"
    equal "$1. it was run again: its first page was asked for twice" "$(asked "$3")" 2
}
# <sentence> <job> <path> <what>: a flow whose result was stored already.
ended_by_result() {
    ended "$2"
    equal "$1. the $4 flow's job ends partial (its steps are not known)" "${ENDED}" partial
    check "$1. its last item succeeded with ok" '.items[-1] | .state == "succeeded" and .outcome == "ok"' "${ITEMS}"
    check "$1. no step claims to have been done or not" '[.items[:-1][] | .step.ok] | all(. == null)' "${ITEMS}"
    check "$1. its result stays ok, without a reason" '.outcome == "ok" and .reason == null' "${RESULT}"
    equal "$1. it was not run again: its first page was asked for once" "$(asked "$3")" 1
}

# --- 1: killed before the first click -------------------------------------

echo "==> round 1: killed before the first click"
start_both page-a.test page-b.test 1
both_asked_1() { [ "$(asked /k1)" -ge 1 ] && [ "$(asked /r1)" -ge 1 ]; }
must until_true 150 "both first pages were asked for" both_asked_1
kill_kage 1
stored "${K}"
stored "${R}"
if [ "$(acted_of "${K}") $(attempts_of "${K}") $(attempts_of "${R}") $(asked /k1-sent)" = "0 0 0 0" ]; then
    pass "1. at the kill nothing was clicked, marked or recorded"
    start_kage
    ended_again 1 "${K}" /k1 clicking
    equal "1. the site got the form once" "$(asked /k1-sent)" 1
    ended_again 2 "${R}" /r1 reading
else
    not_met "1. the server was killed before the first click and before either flow ended"
    start_kage
    job_end "${K}" 400
    job_end "${R}" 400
fi

# --- 2: killed right after the first click --------------------------------

echo "==> round 2: killed right after the first click"
start_both page-c.test page-d.test 2
sent_2() { [ "$(asked /k2-sent)" -ge 1 ] && [ "$(asked /r2)" -ge 1 ]; }
must until_true 150 "the form arrived and the reading flow's page was asked for" sent_2
equal "3. as the form is at the site, the flow is written down as having acted" "$(acted_of "${K}")" 1
kill_kage 2
stored "${K}"
stored "${R}"
if [ "$(attempts_of "${K}") $(results_of "${K}") $(attempts_of "${R}") $(results_of "${R}")" = "0 0 0 0" ]; then
    pass "4. at the kill both flows were under way"
    start_kage
    ended_acted "4, 5" "${K}" 2
    ended_again 6 "${R}" /r2 reading
else
    not_met "4. the server was killed while both flows were under way"
    start_kage
    job_end "${K}" 400
    job_end "${R}" 400
fi

# --- 3: killed after the last step, no result written ---------------------

echo "==> round 3: killed after the last step, before the result is written"
lock results
must until_true 60 "the table of results is locked" locked results
start_both page-e.test page-f.test 3
both_at_result() {
    [ "$(attempts_of "${K}")" = 1 ] && [ "$(attempts_of "${R}")" = 1 ] && [ "$(waiting 'INSERT INTO results')" -ge 2 ]
}
until_true 200 "both flows ran their steps and wait to write their result" both_at_result
AT_MOMENT="${HELD}"
[ "${AT_MOMENT}" = true ] || { activity; stored "${K}"; stored "${R}"; }
kill_kage 3
end_sessions
unlock
stored "${K}"
stored "${R}"
if [ "${AT_MOMENT}" = true ] && [ "$(results_of "${K}") $(results_of "${R}")" = "0 0" ]; then
    pass "7. at the kill the attempts were written and no result was"
    start_kage
    ended_acted 7 "${K}" 3
    ended_again 8 "${R}" /r3 reading
else
    not_met "7. the server was killed between the attempt and the result"
    start_kage
    job_end "${K}" 400
    job_end "${R}" 400
fi

# --- 4: killed after the result, before the items -------------------------

echo "==> round 4: killed with the result written and the items not"
start_both qa.kage.test other.qa.test 4
asked_4() { [ "$(asked /k4)" -ge 1 ] && [ "$(asked /r4)" -ge 1 ]; }
must until_true 150 "both first pages were asked for" asked_4
lock job_items
must until_true 60 "the table of items is locked" locked job_items
both_at_items() {
    [ "$(results_of "${K}")" = 1 ] && [ "$(results_of "${R}")" = 1 ] && [ "$(waiting 'job_items')" -ge 2 ]
}
until_true 200 "both flows wrote their result and wait to write their items" both_at_items
AT_MOMENT="${HELD}"
[ "${AT_MOMENT}" = true ] || { activity; stored "${K}"; stored "${R}"; }
kill_kage 4
end_sessions
unlock
stored "${K}"
stored "${R}"
if [ "${AT_MOMENT}" = true ] && [ "$(open_items_of "${K}") $(open_items_of "${R}")" = "4 3" ]; then
    pass "10. at the kill both results were written and no item was"
    start_kage
    ended_by_result 10 "${K}" /k4 clicking
    equal "10. the site got the form once" "$(asked /k4-sent)" 1
    ended_by_result 10 "${R}" /r4 reading
else
    not_met "10. the server was killed between the results and the items"
    start_kage
    job_end "${K}" 400
    job_end "${R}" 400
fi

# --- afterwards -----------------------------------------------------------

echo "==> afterwards"
for n in 1 2 3 4; do
    equal "9. at the end the form of round ${n} is at the site once" "$(asked "/k${n}-sent")" 1
done
equal "9. no request of a job stays open" \
    "$(sql "SELECT id, job_id, url FROM requests WHERE job_id IS NOT NULL AND finished_at IS NULL" | tr '\n' ' ')" ""
equal "9. no job stays open" "$(sql "SELECT id, state FROM jobs WHERE finished_at IS NULL" | tr '\n' ' ')" ""
equal "9. the server did not panic" "$(klog kage | grep -c 'panicked')" 0
finish
