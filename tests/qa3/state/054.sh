#!/usr/bin/env bash
# try: a dump taken while flows and a batch are open, more work, a restore as the runbook types it, end-flows, start
# limit: 25m
#
# The dump is taken while the server works. In it: F0, a flow that is over; F1,
# an open flow that has not clicked yet (it clicks after the dump); F2, an open
# flow that has clicked; F3, a flow that clicks and waits for a persona; R, an
# open flow that only reads; B, a batch of 12 pages that is part done. All of
# them then go on to their end. After the restore no click may be made again,
# and everything else goes on. The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3
work="$(mktemp --directory)" # the dumps stay here: OUT is public

# A page whose button comes <ms> after it is loaded and posts /pressed-<name>.
# <more> is run once the post is answered.
button_page() {
    local name="$1" after="$2" more="${3:-}" html
    html="<!doctype html><title>Order ${name}</title><h1>An order</h1><p>A page with some words to read, and a few more after them, where something can be ordered.</p><div id=\"box\"></div>
<script>
const add = (tag, id, text) => { const e = document.createElement(tag); e.id = id; e.textContent = text; document.getElementById('box').appendChild(e); return e; };
setTimeout(() => {
  const b = add('button', 'order', 'Place the order');
  b.style.cssText = 'font-size:24px;padding:20px 40px';
  b.onclick = () => fetch('/pressed-${name}', { method: 'POST' }).then(() => { add('p', 'done', 'Ordered'); ${more} });
}, ${after});
</script>"
    page "$(jq --compact-output --null-input --arg path "/${name}" --arg body "${html}" '{path: $path, body: $body}')"
    page "{\"path\":\"/pressed-${name}\",\"body\":\"ok\"}"
}
button_page f0 100
button_page f1 75000
button_page f2 100 "setTimeout(() => add('p', 'later', 'Delivered'), 100000);"
button_page f3 100
button_page new 100
page "$(jq --compact-output --null-input --arg body '<!doctype html><h1>Read</h1><p>A page with some words to read, and a few more.</p><div id="box"></div><script>setTimeout(() => { const e = document.createElement("p"); e.id = "later"; e.textContent = "Here"; document.getElementById("box").appendChild(e); }, 100000);</script>' '{path: "/r", body: $body}')"
for one in done after-dump after-restore; do
    page "{\"path\":\"/${one}\",\"body\":\"<h1>${one}</h1><p>A page with some words to read, and a few more.</p>\"}"
done
urls=""
sites=(d e f)
# The first four answer at once, the others late: the batch is part done for a while.
for n in $(seq 1 12); do
    late=25000
    [ "${n}" -gt 4 ] || late=500
    page "{\"path\":\"/b-${n}\",\"body\":\"<h1>Page ${n}</h1><p>A page with some words to read, and a few more.</p>\",\"delay_ms\":${late}}"
    urls="${urls:+${urls},}\"http://page-${sites[$(((n - 1) % 3))]}.test:8091/b-${n}\""
done

hook="\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}"
goto() { echo "{\"action\":\"goto\",\"url\":\"$1\"}"; }
# waits <selector>: a wait_for step with time enough.
waits() { echo "{\"action\":\"wait_for\",\"selector\":\"$1\",\"timeout_ms\":150000}"; }
CLICK='{"action":"click","selector":"#order"}'
# flow <steps> [more members]
flow() { echo "{\"type\":\"flow\",\"level\":2,\"max_retries\":0,\"timeout_ms\":280000,\"actions\":[$1]${2:+,$2}}"; }
# keyed <idempotency key> <json>: a job with that key; leaves STATUS, BODY, HEADERS, JOB.
keyed() {
    local folder
    folder="$(mktemp --directory)"
    STATUS="$(curl --silent --max-time 60 --dump-header "${folder}/h" --output "${folder}/b" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" --header 'Content-Type: application/json' --header "Idempotency-Key: $1" \
        --data-binary "$2" "$(base)/v1/jobs")"
    BODY="$(cat "${folder}/b")"
    HEADERS="$(tr -d '\r' < "${folder}/h")"
    rm -rf "${folder}"
    JOB="$(value '.id // empty')"
}
asked_ge() { [ "$(asked "$1")" -ge "$2" ]; }
# <job>: whether a request of it was let act (t or f).
acted() { sql "SELECT coalesce(bool_or(acted_at IS NOT NULL), false) FROM requests WHERE job_id = '$1'"; }
# <job>: state|open|error
row() { sql "SELECT state, finished_at IS NULL, coalesce(error, '-') FROM jobs WHERE id = '$1'"; }
open_in_db() { [ "$(sql "SELECT finished_at IS NULL FROM jobs WHERE id = '$1'")" = t ]; }
# new_key <name>: leaves KEY_ID and KEY_TOKEN, which is never printed.
new_key() {
    local made
    made="$(cli key create --name "$1" --scope fetch --scope jobs --json)"
    KEY_ID="$(jq --raw-output '.id // empty' <<< "${made}")"
    KEY_TOKEN="$(jq --raw-output '.token // empty' <<< "${made}")"
    [ -n "${KEY_TOKEN}" ] || { _bench "no key $1"; exit 3; }
}

echo "==> finished work"
FINISHED="$(flow "$(goto http://other.qa.test:8091/f0),${CLICK},$(waits '#done'),{\"action\":\"screenshot\"},{\"action\":\"extract\"}")"
keyed try054-finished "${FINISHED}"
must expect 201 "the flow F0 is taken"
F0="${JOB}"
job_end "${F0}" 240
must check "F0 succeeded before the dump" '.state == "succeeded"'
fetch http://page-d.test:8091/done 0 '"include":["raw"]'
must check "a fetch before the dump is done" '.outcome == "ok"'
DONE="$(value .id)"
new_key victim
VICTIM_ID="${KEY_ID}" VICTIM="${KEY_TOKEN}"
# <file>: what the API says of the finished work, one document after another.
shot_done() {
    local path artifact
    : > "$1"
    for path in "/v1/jobs/${F0}" "/v1/jobs/${F0}/items" "/v1/results/${DONE}"; do
        call GET "${path}"
        { echo "${path} ${STATUS}"; jq --sort-keys . <<< "${BODY}"; } >> "$1"
    done
    call GET "/v1/jobs/${F0}/items"
    for artifact in $(value '[.items[].result.artifacts // {} | to_entries[] | .value] | unique[]'); do
        echo "artifact ${artifact} $(curl --silent --max-time 30 --write-out ' %{http_code} %{size_download}' --output "${work}/artifact" \
            --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${artifact}") $(sha256sum < "${work}/artifact" | cut -c 1-16)" >> "$1"
    done
}
shot_done "${work}/done-before"
note "artifacts of the finished work: $(grep '^artifact' "${work}/done-before" | tr '\n' ';')"

echo "==> open work"
job "$(flow "$(goto http://page-a.test:8091/f1),$(waits '#order'),${CLICK},$(waits '#done')" "${hook}")"
must expect 201 "the flow F1 is taken"
F1="${JOB}"
job "$(flow "$(goto http://page-b.test:8091/f2),${CLICK},$(waits '#done'),$(waits '#later')" "${hook}")"
must expect 201 "the flow F2 is taken"
F2="${JOB}"
job "$(flow "$(goto http://page-c.test:8091/r),$(waits '#later'),{\"action\":\"extract\"}" "${hook}")"
must expect 201 "the flow R, which only reads, is taken"
R="${JOB}"
three_under_way() { asked_ge /f1 1 && asked_ge /f2 1 && asked_ge /r 1; }
must until_true 120 "F1, F2 and R are under way" three_under_way
job "$(flow "$(goto http://page-a.test:8091/f3),${CLICK},$(waits '#done')" "${hook}")"
must expect 201 "the flow F3 is taken"
F3="${JOB}"
must until_true 90 "F2 has clicked" asked_ge /pressed-f2 1
job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":0},${hook}}"
must expect 201 "the batch B is taken"
B="${JOB}"
batch_part() { [ "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${B}' AND state = 'succeeded'")" -ge 3 ]; }
must until_true 60 "three pages of the batch are done" batch_part

echo "==> the dump, while the server works (and a plain one, as first-start.md makes its backup)"
dc exec -T postgres pg_dump --username kage --format custom kage > "${work}/kage.dump" || { _bench "pg_dump failed"; exit 3; }
dc exec -T postgres pg_dump --username kage kage > "${work}/plain.sql" || { _bench "plain pg_dump failed"; exit 3; }
note "dumped at $(date -u +%T), $(stat -c %s "${work}/kage.dump") bytes; asked then: /pressed-f1 $(asked /pressed-f1), /pressed-f2 $(asked /pressed-f2), /f3 $(asked /f3)"

echo "==> 4. end-flows beside a running server"
cli job end-flows > "${work}/beside.out" 2> "${work}/beside.err"
code=$?
equal "4. end-flows beside a server does not end with 0" "$([ "${code}" -ne 0 ] && echo yes)" yes
equal "4. and says that a server runs" "$(grep --quiet 'a kage server is running' "${work}/beside.err" && echo yes)" yes
equal "4. and ended no flow" "$(sql "SELECT count(*) FROM jobs WHERE error = 'backup_restored'")" 0

echo "==> more work, which the backup does not have"
new_key after-the-dump
LATE="${KEY_TOKEN}"
cli key revoke "${VICTIM_ID}" > /dev/null 2>&1
call GET "/v1/jobs" '' "${VICTIM}"
note "the key revoked after the dump, before the restore: HTTP ${STATUS}"
call GET "/v1/jobs" '' "${LATE}"
expect 200 "17. the key made after the dump works before the restore"
fetch http://page-d.test:8091/after-dump 0
LATE_RESULT="$(value .id)"
job '{"type":"batch","urls":["http://page-d.test:8091/after-dump?job"],"defaults":{"level":0}}'
LATE_JOB="${JOB}"
for one in "${F1}" "${F2}" "${F3}" "${R}" "${B}" "${LATE_JOB}"; do job_end "${one}" 320; done
for one in F1:"${F1}" F2:"${F2}" F3:"${F3}" R:"${R}" B:"${B}"; do
    note "${one%%:*} before the restore: $(row "${one#*:}")"
done
for one in f1 f2 f3; do equal "10. ${one} had clicked once before the restore" "$(asked "/pressed-${one}")" 1; done

echo "==> the restore, as docs/runbooks/fetching.md types it"
keep_logs
dc rm --stop --force kage migrate postgres browser-chromium browser-firefox > "${OUT}/restore.log" 2>&1
docker volume rm "qa-${WORLD}_pgdata" >> "${OUT}/restore.log" 2>&1 || { _bench "the database's volume was not removed"; exit 3; }
dc up --detach --wait --wait-timeout 180 postgres >> "${OUT}/restore.log" 2>&1 || { _bench "no new postgres"; exit 3; }
db_up() { dc exec -T postgres pg_isready --host 127.0.0.1 --username kage --dbname kage; }
must until_true 90 "the new database takes connections" db_up
equal "the new database is empty" "$(sql "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")" 0
dc exec -T postgres pg_restore --username kage --dbname kage --clean --if-exists < "${work}/kage.dump" > "${work}/restore.out" 2>&1
code=$?
equal "1. pg_restore into the new database ends with 0" "${code}" 0
[ "${code}" = 0 ] || tail -n 20 "${work}/restore.out"
dc run --rm -T migrate > "${work}/migrate.out" 2>&1
code=$?
equal "2. migrate on the restored database ends with 0" "${code}" 0
[ "${code}" = 0 ] || tail -n 10 "${work}/migrate.out"

echo "==> what the backup holds"
for one in F0:"${F0}" F1:"${F1}" F2:"${F2}" F3:"${F3}" R:"${R}" B:"${B}"; do
    note "${one%%:*} ${one#*:}: state|open|error $(row "${one#*:}"), let act: $(acted "${one#*:}")"
done
if open_in_db "${F1}" && [ "$(acted "${F1}")" = f ]; then pass "the dump holds F1 open and before its click"; else not_met "the dump holds F1 open and before its click"; fi
if open_in_db "${F2}" && [ "$(acted "${F2}")" = t ]; then pass "the dump holds F2 open and after its click"; else not_met "the dump holds F2 open and after its click"; fi
if open_in_db "${F3}"; then pass "the dump holds F3 open"; else not_met "the dump holds F3 open"; fi
if open_in_db "${R}"; then pass "the dump holds R open"; else not_met "the dump holds R open"; fi
items="$(sql "SELECT regexp_replace(i.input->>'url', '^.*/', '/'), (i.state = 'succeeded' OR EXISTS (SELECT 1 FROM results s WHERE s.request_id = i.request_id)), i.state FROM job_items i WHERE i.job_id = '${B}' ORDER BY i.seq")"
note "the batch's items in the backup (path|has its page|state): $(tr '\n' ' ' <<< "${items}")"
if open_in_db "${B}" && grep --quiet '|t|' <<< "${items}" && grep --quiet '|f|' <<< "${items}"; then pass "the dump holds the batch part done"; else not_met "the dump holds the batch part done"; fi

echo "==> 3, 5 to 8. end-flows"
# end_flows [--dry-run]: as typed; leaves CODE and the file said.
end_flows() {
    dc run --rm --no-deps -T kage job end-flows "$@" > "${work}/said" 2> "${work}/said.err"
    CODE=$?
    note "kage job end-flows $* -> ${CODE}: $(tr '\n' ' ' < "${work}/said")"
    [ "${CODE}" = 0 ] || tail -n 5 "${work}/said.err"
}
wanted="$(printf '%s\n' "${F1}" "${F2}" "${F3}" | sort)"
end_flows --dry-run
equal "3. the dry run ends with 0" "${CODE}" 0
equal "3. it counts three flows" "$(head -n 1 "${work}/said")" "would end 3 open flows that can act"
equal "3. it names F1, F2 and F3 and no other" "$(tail -n +2 "${work}/said" | sort)" "${wanted}"
cp "${work}/said" "${work}/dry"
end_flows --dry-run
equal "3. a second dry run says the same" "$(cat "${work}/said")" "$(cat "${work}/dry")"
equal "8. a dry run writes no audit event" "$(sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")" 0
end_flows
equal "5. end-flows ends with 0" "${CODE}" 0
equal "5. it counts three flows" "$(head -n 1 "${work}/said")" "ended 3 open flows that can act"
equal "5. it names F1, F2 and F3 and no other" "$(tail -n +2 "${work}/said" | sort)" "${wanted}"
for one in F1:"${F1}" F2:"${F2}" F3:"${F3}"; do
    equal "6. ${one%%:*} is over in the database: failed, with backup_restored" "$(row "${one#*:}")" "failed|f|backup_restored"
done
equal "8. the audit event jobs.end_flows is written once" "$(sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")" 1
note "$(sql "SELECT row_to_json(a) FROM audit_events a WHERE action = 'jobs.end_flows'")"
end_flows
equal "7. a second end-flows finds none" "$(cat "${work}/said")" "ended 0 open flows that can act"

echo "==> the server again"
seen_before="$(pages_seen)"
hooks_before="$(hooks_seen | jq 'length')"
begun="${SECONDS}"
dc up --detach --wait --wait-timeout 300 >> "${OUT}/restore.log" 2>&1
equal "9. the stack comes up" "$?" 0
is_ready() { CALL_LIMIT=5 call GET /readyz '' ''; [ "${STATUS}" = 200 ]; }
until_true 120 "the server is ready" is_ready
equal "9. the server is ready, $((SECONDS - begun)) s after the start was typed" "${HELD}" true
must ready 240

echo "==> 17, 18, 16, 15 on the restored server"
call GET "/v1/jobs/${F0}"
expect 200 "17. the client's key of before the dump works"
call GET /v1/admin/pool '' "$(admin)"
expect 200 "17. the admin's key of before the dump works"
call GET /v1/jobs '' "${LATE}"
expect 401 "17. the key made after the dump is unknown"
call GET /v1/jobs '' "${VICTIM}"
note "the key revoked after the dump, after the restore: HTTP ${STATUS}"
keyed try054-finished "${FINISHED}"
expect 200 "18. the Idempotency-Key of F0 is answered, not a new job made"
equal "18. with the job it made" "${JOB}" "${F0}"
call GET "/v1/jobs/${LATE_JOB}"
problem 404 job_not_found "16. the job made after the dump is not there"
call GET "/v1/results/${LATE_RESULT}"
expect 404 "16. the result made after the dump is not there"
shot_done "${work}/done-after"
differs="$(diff "${work}/done-before" "${work}/done-after")"
if [ -z "${differs}" ]; then pass "15. the finished job, items, result and artifacts read as before"; else fail "15. the finished job, items, result and artifacts read as before" "${differs}"; fi

echo "==> 6, 10. the ended flows as their caller sees them"
for one in F1:"${F1}" F2:"${F2}" F3:"${F3}"; do
    name="${one%%:*}" id="${one#*:}"
    call GET "/v1/jobs/${id}"
    note "${name}: $(value '{state, error, items}' | tr -d '\n ')"
    check "6. ${name}: the job is failed with backup_restored" '.state == "failed" and .error == "backup_restored"'
    call GET "/v1/jobs/${id}/items"
    note "${name}'s items (action, state, error, result's outcome and reason): $(value '.items[] | "\(.step.action) \(.state) \(.error) \(.result.outcome) \(.result.reason);"' | tr '\n' ' ')"
    check "6. ${name}: every item has the error backup_restored" '(.items | length > 0) and all(.items[]; .state == "failed" and .error == "backup_restored")'
    if [ "${name}" != F3 ]; then check "6. ${name}: its result has the reason backup_restored" '.items[-1].result.reason == "backup_restored"'; fi
done

echo "==> 12, 13. what goes on"
job_end "${R}" 320
check "12. R goes on and succeeds" '.state == "succeeded" and .error == null'
job_end "${B}" 320
check "13. the batch ends succeeded with its 12 pages" '.state == "succeeded" and .items.succeeded == 12'

echo "==> 19. new work"
job "$(flow "$(goto http://page-b.test:8091/new),${CLICK},$(waits '#done')")"
expect 201 "19. a new flow that clicks is taken"
job_end "${JOB}" 240
check "19. and succeeds" '.state == "succeeded"'
equal "19. and clicked once" "$(asked /pressed-new)" 1
fetch http://page-d.test:8091/after-restore 0
check "19. a new fetch reads its page" '.outcome == "ok"'

echo "==> 10, 12, 13. what the sites saw"
seen="$(pages_seen)"
more() { echo $(($(asked "$1" "${seen}") - $(asked "$1" "${seen_before}"))); }
for one in f0 f1 f2 f3; do
    note "/${one}: $(asked "/${one}" "${seen_before}") before the start, $(more "/${one}") after; /pressed-${one}: $(asked "/pressed-${one}" "${seen_before}") before, $(more "/pressed-${one}") after"
    equal "10. ${one}: its page is not asked again" "$(more "/${one}")" 0
    equal "10. ${one}: nothing is clicked again" "$(more "/pressed-${one}")" 0
done
equal "12. R's page is read once more" "$(more /r)" 1
wrong=""
while IFS='|' read -r path had state; do
    extra="$(more "${path}")"
    note "${path}: in the backup ${state} (has its page: ${had}), asked ${extra} more"
    if [ "${had}" = t ] && [ "${extra}" != 0 ]; then wrong+="${path} had its page and was asked again. "; fi
    if [ "${had}" = f ] && [ "${extra}" -lt 1 ]; then wrong+="${path} had no page and was not asked. "; fi
done <<< "${items}"
equal "13. only the pages the backup did not have are asked for again" "${wrong}" ""

echo "==> 11, 14. the webhooks of after the start"
# told <job> <event>: how many such events came after the start.
told() { hooks_seen | jq --argjson from "${hooks_before}" --arg job "$1" --arg event "$2" '[.[$from:][] | select(.body.job.id == $job and .event == $event and .verified)] | length'; }
told_ge() { [ "$(told "$1" "$2")" -ge 1 ]; }
for one in F1:"${F1}" F2:"${F2}" F3:"${F3}"; do
    until_true 60 "${one%%:*}'s webhook is told that it failed" told_ge "${one#*:}" job.failed
    equal "11. ${one%%:*}: its webhook is told job.failed" "${HELD}" true
done
until_true 60 "the batch's webhook is told again" told_ge "${B}" job.completed
equal "14. the batch's webhook is told of its end again" "${HELD}" true
note "events (job, event, state, error, answered) after the start: $(hooks_seen | jq --raw-output --argjson from "${hooks_before}" '.[$from:][] | "\(.body.job.id) \(.event) \(.body.job.state) \(.body.job.error) \(.answered);"' | tr '\n' ' ')"

echo "==> 20. the restored server's log"
log="$(klog kage)"
grep '"level":"ERROR"' <<< "${log}" | head -n 15 | cut -c 1-500
equal "20. no error in the log" "$(grep --count '"level":"ERROR"' <<< "${log}")" 0
equal "20. and no panic" "$(grep --count 'panicked' <<< "${log}")" 0
note "warnings: $(grep --count '"level":"WARN"' <<< "${log}")"
grep '"level":"WARN"' <<< "${log}" | head -n 10 | cut -c 1-400

echo "==> not a check: the plain dump of first-start.md, given to the one restore command a runbook has"
sql "CREATE DATABASE plain_try" > /dev/null
dc exec -T postgres pg_restore --username kage --dbname plain_try --clean --if-exists < "${work}/plain.sql" > "${work}/plain.out" 2>&1
note "pg_restore of the plain dump: exit $?: $(head -n 3 "${work}/plain.out" | tr '\n' ' ')"
finish
