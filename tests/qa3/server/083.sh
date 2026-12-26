#!/usr/bin/env bash
# try: a dump taken while a batch, a crawl and flows are under way, restored after they ended: end-flows, then the start
# limit: 50m
#
# The numbers in the checks are those of "Expected" in agents/083.md, with the
# flow each one is about. The flows, by the name in the checks:
#   done         ended before the dump
#   stored       its result is stored, its job is open (a trigger of the try
#                refuses the write that ends its items)
#   clicked      had clicked: its form is at the site, the answer is not back
#   reads        only reads, its page on the way
#   before       will click: its first page is on the way
#   paused       will click: its key's daily page budget is spent
#   queuedclick, select, press, type   wait for a persona or a place; each
#                acts with one of click, select, press, type
#   looks        goto, back, hover, scroll: nothing of it acts
# The batch and the crawl read at level 0 on the responder, so that the three
# personas are the flows'. The witness of every form is the sites' own log.
# At the end the same dump is restored once more and started WITHOUT the
# command: the forms of the flows that had not clicked come again, so the
# check of 10 can fail.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

WORK="$(mktemp --directory)" # the dump: key hashes and sealed secrets, never in OUT

up || exit 3
for s in a b c d e f; do serve "try-${s}.test" "${HERE}/site.mjs" || exit 3; done
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-c.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-e.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-f.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y
WORDS='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'
for p in b1 b2 c1 spend; do page "{\"path\":\"/${p}\",\"body\":\"<h1>Page ${p}</h1>${WORDS}\"}"; done
for p in b3 b4 c2 c3; do page "{\"path\":\"/${p}\",\"body\":\"<h1>Page ${p}</h1>${WORDS}\",\"delay_ms\":40000}"; done

# --- the witnesses ---------------------------------------------------------

sites() { local s; for s in a b c d e f; do get "http://try-${s}.test/__log"; done | jq --slurp 'add'; }
# posts <tag> <log>: how often the form that posts to /send?ms=<tag> came.
posts() { jq --arg u "/send?ms=$1" '[.[] | select(.method == "POST" and .url == $u)] | length' <<< "$2"; }
# gets <url> <log>
gets() { jq --arg u "$1" '[.[] | select(.method == "GET" and .url == $u)] | length' <<< "$2"; }
# seen_line <site> <method> <url>
seen_line() { served "try-$1.test" | grep --quiet --fixed-strings -- " $2 $3"; }

# --- the jobs --------------------------------------------------------------

declare -A ID NAME
hook() { echo "\"webhook\":{\"url\":\"${HOOKS}/083/$1\",\"secret\":\"${HOOK_SECRET}\"}"; }
goto() { echo "{\"action\":\"goto\",\"url\":\"$1\",\"timeout_ms\":90000}"; }
CLICK='{"action":"click","selector":"#send"}'
SENT='{"action":"wait_for","selector":"#sent","timeout_ms":120000}'
HERE_IS='{"action":"wait_for","selector":"#here","timeout_ms":90000}'
EXTRACT='{"action":"extract"}'
flow() { echo "{\"type\":\"flow\",\"level\":3,\"behavior\":{\"dwell_ms\":1000},\"timeout_ms\":250000,$(hook "$1"),\"actions\":[$2]}"; }
# took <name>: notes the id of the job just asked for.
took() {
    local got
    got="$(value '.id // empty')"
    if [ -z "${got}" ]; then fail "set up ($1): the job was taken" "HTTP ${STATUS} ${BODY}"; finish; fi
    ID[$1]="${got}"
    NAME[${got}]="$1"
}
start() { job "$(flow "$1" "$2")"; took "$1"; }

# row <name>: state|ended|marked requests|results of its items|attempts|requests|lost workers|items succeeded
row() {
    sql "SELECT j.state, j.finished_at IS NOT NULL,
      (SELECT count(*) FROM requests r WHERE r.job_id = j.id AND r.acted_at IS NOT NULL),
      (SELECT count(*) FROM job_items i JOIN results s ON s.request_id = i.request_id WHERE i.job_id = j.id),
      (SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = j.id),
      (SELECT count(*) FROM requests r WHERE r.job_id = j.id),
      j.lost_leases,
      (SELECT count(*) FROM job_items i WHERE i.job_id = j.id AND i.state = 'succeeded')
      FROM jobs j WHERE j.id = '${ID[$1]}'"
}
field() { cut -d '|' -f "$2" <<< "$1"; }
# job_print <name>: everything stored of the job, its items and their results, as one hash.
job_print() {
    sql "SELECT md5(j::text),
      (SELECT md5(coalesce(string_agg(i::text, ';' ORDER BY i.id), '')) FROM job_items i WHERE i.job_id = j.id),
      (SELECT md5(coalesce(string_agg(s::text, ';' ORDER BY s.id), '')) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.job_id = j.id)
      FROM jobs j WHERE j.id = '${ID[$1]}'"
}
# tables [also]: a hash of every table the command may write.
tables() {
    local t query=''
    for t in jobs job_items requests results attempts webhook_deliveries "$@"; do
        query+="${query:+ UNION ALL }SELECT '${t}', count(*), md5(coalesce(string_agg(t::text, ';' ORDER BY t.id), '')) FROM ${t} t"
    done
    sql "${query}"
}
names_of() { local one; for one in $1; do echo "${NAME[${one}]:-unknown:${one}}"; done | sort | tr '\n' ' '; }
uuids() { grep --only-matching --extended-regexp '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' <<< "$1" | sort; }

# phase <what> <got> <wanted>: the moment the dump was after; a miss is no failure.
phase() { if [ "$2" = "$3" ]; then pass "$1"; else not_met "$1: wanted $3, got $2"; fi; }
unended() { local list='' n; for n in "$@"; do list+="${list:+,}'${ID[${n}]}'"; done; echo "id IN (${list}) AND finished_at IS NULL"; }
_over() { [ "$(sql "SELECT count(*) FROM jobs WHERE $(unended "$@")")" = 0 ]; }
# over <seconds> <what> <names ...>: one limit for all of them.
over() {
    local limit="$1" what="$2"
    shift 2
    until_true "${limit}" "${what}" _over "$@"
    [ "${HELD}" = true ] || fail "${what}" "$(sql "SELECT id, kind, state, paused_reason, paused_until, lost_leases FROM jobs WHERE $(unended "$@")")"
}

echo "==> the witness can say two, and none"
dc exec -T world node -e "const send=()=>fetch('http://try-a.test/send?ms=9',{method:'POST',body:'x'}).then((a)=>a.text());send().then(send)" > /dev/null 2>&1
log="$(sites)"
must equal "10 (witness): a form posted twice reads 2" "$(posts 9 "${log}")" 2
must equal "10 (witness): one nobody posted reads 0" "$(posts 8 "${log}")" 0

echo "==> the flow that ends before the dump"
start "done" "$(goto 'http://try-e.test/form?sent=11'),${CLICK},${SENT}"
job_end "${ID[done]}" 180
must check "set up (done): it succeeded" '.state == "succeeded"'
told_done() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id = '${ID[done]}' AND state = 'delivered'")" = 1 ]; }
must until_true 90 "set up (done): its event is delivered" told_done

echo "==> the key with one page a day, made before the dump"
BKEY="$(stack key "${WORLD}" budget083 jobs,fetch '"requests_per_minute":600,"daily_page_budget":1')"
[ -n "${BKEY}" ] && [ "${BKEY}" != null ] || { fail "set up: the second key"; finish; }

echo "==> the flow whose result gets stored while its job stays open"
start stored "$(goto 'http://try-e.test/form?ms=3000&sent=12'),${CLICK},${SENT},${EXTRACT}"
sql "CREATE FUNCTION qa083_hold() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN IF NEW.state IN (''succeeded'', ''failed'') THEN RAISE EXCEPTION ''qa083 holds this write''; END IF; RETURN NEW; END'; CREATE TRIGGER qa083_hold BEFORE UPDATE ON job_items FOR EACH ROW WHEN (NEW.job_id = '${ID[stored]}'::uuid) EXECUTE FUNCTION qa083_hold()" > /dev/null
result_stored() { [ "$(field "$(row stored)" 4)" -ge 1 ]; }
must until_true 150 "set up (stored): its result is stored, its items are not" result_stored
note "stored: $(row stored)"

echo "==> a batch, a crawl, and the three flows that get the personas"
job "{\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/b1\",\"http://page-a.test:8091/b2\",\"http://page-a.test:8091/b3\",\"http://page-a.test:8091/b4\"],\"defaults\":{\"level\":0,\"timeout_ms\":90000},$(hook batch)}"
took batch
job "{\"type\":\"crawl\",\"seeds\":[\"http://page-b.test:8091/c1\",\"http://page-b.test:8091/c2\",\"http://page-b.test:8091/c3\"],\"max_pages\":10,\"defaults\":{\"level\":0,\"timeout_ms\":90000},$(hook crawl)}"
took crawl
start clicked "$(goto 'http://try-a.test/form?sent=40000'),${CLICK},${SENT},${EXTRACT}"
start reads "$(goto 'http://try-b.test/page/1?ms=40000'),${HERE_IS},${EXTRACT}"
start before "$(goto 'http://try-c.test/form?ms=40000&sent=13'),${CLICK},${SENT}"
under_way() {
    seen_line a POST '/send?ms=40000' && seen_line b GET '/page/1?ms=40000' && seen_line c GET '/form?ms=40000&sent=13' \
        && [ "$(sql "SELECT count(*) FROM job_items WHERE job_id IN ('${ID[batch]}', '${ID[crawl]}') AND state = 'succeeded'")" -ge 3 ]
}
must until_true 90 "set up: the form is sent, two pages are on the way, the quick pages are done" under_way

echo "==> the flow that pauses, then those that wait"
call POST /v1/fetch '{"url":"http://page-c.test:8091/spend","level":0}' "${BKEY}"
expect 200 "set up (paused): the key's one page of the day is spent"
call POST /v1/jobs "$(flow paused "$(goto 'http://try-f.test/form?sent=17'),${CLICK},${SENT}")" "${BKEY}"
took paused
is_paused() { [ "$(field "$(row paused)" 1)" = paused ]; }
until_true 20 "set up (paused): the job is paused" is_paused
start queuedclick "$(goto 'http://try-d.test/form?sent=14'),${CLICK},${SENT}"
start select "$(goto 'http://try-d.test/form?sent=15'),{\"action\":\"select\",\"selector\":\"#kind\",\"value\":\"b\"}"
start looks "$(goto 'http://try-f.test/page/7'),$(goto 'http://try-f.test/page/8'),{\"action\":\"back\"},{\"action\":\"hover\",\"selector\":\"#next\"},{\"action\":\"scroll\",\"depth\":0.5},${HERE_IS},${EXTRACT}"
start press "$(goto 'http://try-d.test/form?sent=18'),{\"action\":\"press\",\"key\":\"Tab\"}"
start type "$(goto 'http://try-d.test/form?sent=19'),{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"Ada\"}"

echo "==> the dump, as the runbook takes it, while the server works"
dc exec -T postgres pg_dump --username kage --format custom kage > "${WORK}/kage.dump" 2> "${WORK}/dump.err"
must equal "set up: pg_dump ended well" "$?" 0
DUMP_LOG="$(sites)"
note "dump of $(stat --format %s "${WORK}/kage.dump") bytes"

echo "==> 3: beside the running server"
for flags in --dry-run ''; do
    # shellcheck disable=SC2086
    said="$(cli job end-flows ${flags} 2>&1)"
    rc=$?
    note "end-flows ${flags:-(for real)} beside the server: exit ${rc}: $(tail -n 3 <<< "${said}" | cut -c 1-300)"
    equal "3 (${flags:-for real}): refused while a server runs" "$([ "${rc}" -ne 0 ] && echo refused || echo "exit 0")" refused
done
equal "3: and no job was ended by it" "$(sql "SELECT count(*) FROM jobs WHERE error = 'backup_restored'")" 0

echo "==> they end in this first life"
sql "DROP TRIGGER qa083_hold ON job_items; DROP FUNCTION qa083_hold()" > /dev/null
call POST "/v1/jobs/${ID[paused]}/cancel" '' "${BKEY}"
note "paused, cancelled: HTTP ${STATUS}"
over 300 "set up: they all end in the first life" stored batch crawl clicked reads before queuedclick select looks press "type"
all_told() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE state = 'pending'")" = 0 ]; }
until_true 120 "the first life's events are all sent" all_told
LOG1="$(sites)"
for tag in 11 12 40000 13 14; do equal "set up: the form ${tag} came once in the first life" "$(posts "${tag}" "${LOG1}")" 1; done
equal "set up: the paused flow's form never came" "$(posts 17 "${LOG1}")" 0

# restore: the runbook's steps, into a database that is new.
restore() {
    local said
    dc stop kage browser-chromium browser-firefox > /dev/null 2>&1
    dc exec -T postgres dropdb --username kage --force kage || return 1
    dc exec -T postgres createdb --username kage --owner kage kage || return 1
    dc exec -T postgres pg_restore --username kage --dbname kage --clean --if-exists < "${WORK}/kage.dump" || return 1
    said="$(dc run --rm -T migrate < /dev/null 2>&1)" || { echo "${said}" | tail -n 8; return 1; }
    # The dump holds the try's trigger; the fault it stands for is over.
    sql "DROP TRIGGER IF EXISTS qa083_hold ON job_items; DROP FUNCTION IF EXISTS qa083_hold()" > /dev/null
}
# end_flows [flags]: the runbook's command, with no server. Leaves OUTPUT, RC.
end_flows() {
    dc run --rm --no-deps -T kage job end-flows "$@" < /dev/null > "${WORK}/out" 2> "${WORK}/err"
    RC=$?
    OUTPUT="$(cat "${WORK}/out")"
    note "kage job end-flows $*: exit ${RC}"
    sed 's/^/     | /' <<< "${OUTPUT:0:2000}"
    grep -v -E '^ *(Container|Network|Volume) ' "${WORK}/err" | tail -n 5 | sed 's#postgres://[^ "]*#postgres://...#g' | cut -c 1-300 | sed 's/^/     err| /'
}
# start_again: the server and the sidecars on what was restored.
start_again() {
    dc start browser-chromium browser-firefox kage > /dev/null 2>&1
    ready 240
    [ "${HELD}" = true ] && return 0
    fail "the server is ready again on the restored database" "$(klog | tail -n 15 | cut -c 1-500)"
    finish
}

echo "==> restore"
restore || { fail "set up: the dump was restored into a fresh database"; finish; }

echo "==> what the backup holds"
ALL=(done stored clicked reads before paused queuedclick select looks press "type")
for n in "${ALL[@]}" batch crawl; do note "${n}: state|ended|marked|item results|attempts|requests|lost|succeeded = $(row "${n}")"; done
phase "set up (done): ended in the backup" "$(field "$(row done)" 2)" t
r="$(row stored)"
phase "set up (stored): open, with its result, in the backup" "$(field "${r}" 2)$([ "$(field "${r}" 4)" -ge 1 ] && echo +result)" f+result
phase "set up (stored): not near the fifth lost worker" "$([ "$(field "${r}" 7)" -le 3 ] && echo yes || echo "$(field "${r}" 7)")" yes
r="$(row clicked)"
phase "set up (clicked): open and marked in the backup" "$(field "${r}" 2)$(field "${r}" 3)" f1
r="$(row before)"
phase "set up (before): open and not marked in the backup" "$(field "${r}" 2)$(field "${r}" 3)" f0
phase "set up (reads): open in the backup" "$(field "$(row reads)" 2)" f
[ "$(field "$(row paused)" 1)" = paused ] && pass "set up (paused): paused in the backup" || not_met "set up (paused): it was not paused when the dump was taken: $(row paused)"
never=''
for n in queuedclick select press "type"; do
    case "${n}" in queuedclick) tag=14 ;; select) tag=15 ;; press) tag=18 ;; type) tag=19 ;; esac
    r="$(row "${n}")"
    phase "set up (${n}): open in the backup" "$(field "${r}" 2)" f
    if [ "$(field "${r}" 5)" = 0 ] && [ "$(gets "/form?sent=${tag}" "${DUMP_LOG}")" = 0 ]; then never+="${n} "; fi
done
if [ -n "${never}" ]; then pass "set up: never started when the dump was taken: ${never}"; else not_met "set up: every queued flow had started by the dump"; fi

r="$(row batch)"
phase "set up (batch): open in the backup with its two quick pages done" "$(field "${r}" 2)$(field "${r}" 8)" f2
r="$(row crawl)"
phase "set up (crawl): open in the backup with its quick page done" "$(field "${r}" 2)$(field "${r}" 8)" f1

WANT_NAMES=(clicked before paused queuedclick select press "type")
KEPT=(done stored reads looks batch crawl)
want=''
for n in "${WANT_NAMES[@]}"; do want+="${ID[${n}]} "; done
want="$(names_of "${want}")"

echo "==> 1, 2: the dry run"
before="$(tables audit_events)"
end_flows --dry-run
equal "1: the dry run exits 0" "${RC}" 0
listed="$(uuids "${OUTPUT}")"
equal "1: it names exactly the open flows that can act" "$(names_of "${listed}")" "${want}"
for n in "${WANT_NAMES[@]}"; do equal "1 (${n}): named" "$(grep --count --fixed-strings "${ID[${n}]}" <<< "${listed}")" 1; done
for n in "${KEPT[@]}"; do equal "1 (${n}): not named" "$(grep --count --fixed-strings "${ID[${n}]}" <<< "${listed}")" 0; done
end_flows --dry-run --json
equal "1: and the same as JSON" "$(names_of "$(jq -r '.jobs[]' <<< "${OUTPUT}" 2> /dev/null)")" "${want}"
equal "2: two dry runs changed no row" "$(tables audit_events)" "${before}"

echo "==> 4, 6, 7, 8: the command"
declare -A PRINT
for n in "${KEPT[@]}"; do PRINT[${n}]="$(job_print "${n}")"; done
end_flows
equal "4: the command exits 0" "${RC}" 0
equal "4: it prints the set the dry run named" "$(names_of "$(uuids "${OUTPUT}")")" "${want}"
equal "4: and says how many" "$(head -n 1 <<< "${OUTPUT}" | grep --count -w "${#WANT_NAMES[@]}")" 1
for n in "${WANT_NAMES[@]}"; do
    got="$(sql "SELECT state, finished_at IS NOT NULL, coalesce(error, ''), items_failed = items_total,
      (SELECT count(*) FROM job_items i WHERE i.job_id = j.id AND i.state IN ('queued', 'running')),
      (SELECT count(*) FROM requests r WHERE r.job_id = j.id AND r.finished_at IS NULL)
      FROM jobs j WHERE id = '${ID[${n}]}'")"
    equal "6 (${n}): failed, ended, backup_restored, every item failed, no item and no request open" "${got}" 'failed|t|backup_restored|t|0|0'
    equal "7 (${n}): one event of its end is stored, job.failed" \
        "$(sql "SELECT string_agg(event, ',') FROM webhook_deliveries WHERE job_id = '${ID[${n}]}'")" job.failed
done
for n in "${KEPT[@]}"; do equal "4 (${n}): the job, its items and results are as they were" "$(job_print "${n}")" "${PRINT[${n}]}"; done
equal "8: the audit event jobs.end_flows is written" "$(sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")" 1

echo "==> 9: once more"
before="$(tables)"
end_flows --json
equal "9: the second run exits 0" "${RC}" 0
equal "9: and ends nothing" "$(jq -c '.jobs' <<< "${OUTPUT}" 2> /dev/null)" '[]'
equal "9: and changes no row of jobs, items, requests, results, attempts or events" "$(tables)" "${before}"

echo "==> the start"
HN="$(hooks_seen | jq length)"
start_again
over 300 "11: what was left open ends after the start" stored reads looks batch crawl
until_true 180 "the second life's events are all sent" all_told
LOG2="$(sites)"

echo "==> 5: what a caller reads of the ended flows"
for n in "${WANT_NAMES[@]}"; do
    token="$(client)"
    [ "${n}" != paused ] || token="${BKEY}"
    call GET "/v1/jobs/${ID[${n}]}" '' "${token}"
    check "6 (${n}): the API shows it failed, with backup_restored" '.state == "failed" and .error == "backup_restored"'
    rid="$(sql "SELECT id FROM requests WHERE job_id = '${ID[${n}]}' ORDER BY created_at LIMIT 1")"
    if [ -n "${rid}" ]; then
        call GET "/v1/results/${rid}" '' "${token}"
        expect 200 "5 (${n}): its result can be read"
        check "5 (${n}): and says backup_restored" '.reason == "backup_restored" and .state == "finished"'
        note "${n}: outcome $(value .outcome), attempts $(value '[(.attempts // [])[] | [.outcome, .reason]] | tostring')"
    else
        call GET "/v1/jobs/${ID[${n}]}/items" '' "${token}"
        check "5 (${n}): no request was begun, so no result; its items say backup_restored" '(.items | length) >= 2 and (.items | all(.error == "backup_restored"))'
    fi
done

echo "==> 7: the events"
new="$(hooks_seen | jq --argjson from "${HN}" '[.[$from:][] | select(.answered < 300 and .event != "job.progress")]')"
for n in "${WANT_NAMES[@]}"; do
    equal "7 (${n}): one event of its end arrives after the start, job.failed" \
        "$(jq -r --arg p "/083/${n}" '[.[] | select(.path == $p) | .event] | join(",")' <<< "${new}")" job.failed
done
equal "12 (done): one event in all, both lives" \
    "$(hooks_seen | jq '[.[] | select(.path == "/083/done" and .answered < 300 and .event != "job.progress")] | length')" 1

echo "==> 10: no form again"
for pair in done:11 stored:12 clicked:40000 before:13 queuedclick:14 select:15 paused:17 press:18 type:19; do
    n="${pair%:*}" tag="${pair#*:}"
    equal "10 (${n}): as many forms at the site as before the restore" "$(posts "${tag}" "${LOG2}")" "$(posts "${tag}" "${LOG1}")"
done

echo "==> 11: the rest goes on"
for n in reads looks batch crawl; do
    call GET "/v1/jobs/${ID[${n}]}"
    check "11 (${n}): succeeded" '.state == "succeeded"'
    [ "${HELD}" = true ] || { call GET "/v1/jobs/${ID[${n}]}/items"; note "${n} items: $(head -c 900 <<< "${BODY}")"; }
done
SEEN="$(pages_seen)"
for p in b1 b2 c1; do equal "11 (/${p}, read before the dump): asked once in all" "$(asked "/${p}" "${SEEN}")" 1; done
for p in b3 b4 c2 c3; do equal "11 (/${p}, still to do at the dump): asked once in each life" "$(asked "/${p}" "${SEEN}")" 2; done
equal "11 (reads): its page was asked once in each life" "$(gets '/page/1?ms=40000' "${LOG2}")" 2
equal "12 (done): its page was asked once in all" "$(gets '/form?sent=11' "${LOG2}")" 1

echo "==> 12, 13"
equal "12 (done): job, items and results as they were" "$(job_print "done")" "${PRINT[done]}"
call GET "/v1/jobs/${ID[stored]}/items"
check "13 (stored): its last item succeeded" '.items[-1].state == "succeeded" and .items[-1].outcome == "ok"'
note "stored: items $(value '[.items[] | [.state, .outcome, .error]] | tostring')"
rid="$(value '.items[-1].request_id // empty')"
call GET "/v1/results/${rid}"
check "13 (stored): it ends by the result it had" '.outcome == "ok" and .reason == null'
call GET "/v1/jobs/${ID[stored]}"
note "stored: the job is $(value .state)"
equal "13 (stored): its page was asked once in all" "$(gets '/form?ms=3000&sent=12' "${LOG2}")" 1

echo "==> 14"
# The paused flow's key is not the client's: its job is left out of the results read with that.
BOOKS_ONLY="AND j.id <> '${ID[paused]}'"
books 300
equal "14: no site was asked for /robots.txt" \
    "$(gets /robots.txt "$(sites)")$(asked /robots.txt)" 00
note "Kage on the ended flows:"
klog | grep -E "${ID[clicked]}|${ID[before]}|backup_restored" | tail -n 12 | cut -c 1-400 | sed 's/^/     | /'

echo "==> control: the same dump without the command"
LOG2="$(sites)"
restore || { fail "control: the dump was restored again"; finish; }
start_again
over 300 "control: the flows end" before queuedclick clicked
LOG3="$(sites)"
equal "10 (control, before): without the command its form comes again" "$(posts 13 "${LOG3}")" "$(($(posts 13 "${LOG2}") + 1))"
equal "10 (control, queuedclick): and so does the queued flow's" "$(posts 14 "${LOG3}")" "$(($(posts 14 "${LOG2}") + 1))"
equal "10 (control, clicked): the marked flow is not run again even so (D63)" "$(posts 40000 "${LOG3}")" "$(posts 40000 "${LOG2}")"
call GET "/v1/jobs/${ID[clicked]}/items"
note "control, clicked: $(value '[.items[] | [.state, .outcome, .error]] | tostring')"
finish
