#!/usr/bin/env bash
# try: a backup taken while a batch, a crawl and flows that send a form are open, restored by the runbook with end-flows
# limit: 35m
#
# The backup line, the "Going back" block and the end-flows block are read out of
# docs/runbooks/fetching.md and typed. Where this differs from an operator:
#   - `docker compose --file deploy/compose.yaml` is this world's compose (its
#     files are the runbook's "override file"), with a time limit;
#   - the backup is taken while Kage works (the slice: under load), not after
#     the stop of step 2;
#   - the backup is restored under the release that made it: no `git checkout
#     <older tag>` and no `build`, and the volume is that of this world's project;
#   - `end-flows` is first typed with `--dry-run` added;
#   - the sites are containers of the same project here, so `down` takes them
#     too: they are started again before the last `up` and programmed again, and
#     what they were asked before is read before `down`;
#   - the world's jobs.lease is 10 s (1 min shipped), and scheduler.sync_wall_time
#     is set to 10 s here, so that a fetch is carried on as a job while it is short.
# Left out: end-flows beside a running server (067, crates/kage/tests/job_cli.rs),
# going back to 2.2.1 (046, 048), first-start.md's daily pg_dump (051).
set -uo pipefail
source "${QA3}/lib.sh"

T="$(mktemp --directory)" # the dump and outputs that are not for the public
SF_PID=''
cleanup() {
    if [ -n "${SF_PID}" ]; then kill "${SF_PID}" 2> /dev/null; fi
    rm -rf "${T}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

NO=0
# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 700 <<< "$3")" | tr '\n' ' ')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <what> <wanted> <got>
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }
redact() { sed -E 's/kage_[0-9a-f-]{8,}_[A-Za-z0-9_-]+/<token>/g; s#postgres(ql)?://[^ "]*#postgres://<redacted>#g'; }
short() { redact | tr '\n' ' ' | tr -s ' ' | tail -c 500; }
words_of() { tr '\n' ' ' | sed 's/  */ /g; s/ *$//'; }

# --- what the runbook says, taken out of it ----------------------------------
DOC=docs/runbooks/fetching.md
BACKUP="$(block "${DOC}" 'pg_dump')"
BACK="$(block "${DOC}" 'pg_restore')"
FLOWS="$(block "${DOC}" 'job end-flows')"
[ -n "${BACKUP}" ] && [ -n "${BACK}" ] && [ -n "${FLOWS}" ] || { echo "BROKEN ${DOC} has not the three blocks"; exit 3; }
LAST="$(grep -v '^[[:space:]]*$' <<< "${BACK}" | tail -n 1)"
MIGRATE_LINE="$(grep -E ' run .*migrate' <<< "${FLOWS}" | head -n 1)"
END_LINE="$(grep -E 'job end-flows' <<< "${FLOWS}" | head -n 1)"

dcx() { timeout 600 bash /scripts/qa/stack.sh dc "${WORLD}" "$@"; }
# typed <line of the document>: leaves SAID and RC.
typed() {
    local line="$1"
    line="${line//<project>/qa-${WORLD}}"
    line="${line//docker compose --file deploy\/compose.yaml/dcx}"
    echo "+ $1"
    SAID="$({ eval "${line}"; } < /dev/null 2>&1)"
    RC=$?
    if [ "${RC}" -ne 0 ]; then note "exit ${RC}: $(short <<< "${SAID}")"; fi
}

# --- the sites ---------------------------------------------------------------
words='Some words of an ordinary page, enough of them to be read as one.'
html() { # <host> <path> <body> [delay_ms]
    page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --arg body "$3" --argjson delay "${4:-0}" \
        '{host: $host, path: $path, body: $body, delay_ms: $delay}')"
}
sites() {
    local one n next
    for one in a b d e; do
        html "page-${one}.test" "/order-${one}" "<h1>Order</h1><p>${words}</p><form method=\"post\" action=\"/submit-${one}\"><input type=\"hidden\" name=\"item\" value=\"one\"><button id=\"go\" type=\"submit\">Order</button></form>" || return 1
        html "page-${one}.test" "/submit-${one}" "<h1>Thanks</h1><p>Your order is in. ${words}</p>" || return 1
    done
    html page-c.test /read "<h1>Read</h1><p>A page that a flow only reads. ${words}</p>" || return 1
    for n in 1 2 3; do html qa.kage.test "/bg-${n}" "<h1>Page ${n}</h1><p>${words}</p>" 500 || return 1; done
    for n in 4 5 6 7; do html qa.kage.test "/bg-${n}" "<h1>Page ${n}</h1><p>${words}</p>" 20000 || return 1; done
    html qa.kage.test /carried "<h1>Carried</h1><p>${words}</p>" 24000 || return 1
    html qa.kage.test /inflight "<h1>In flight</h1><p>${words}</p>" 8000 || return 1
    html other.qa.test /bp-first "<h1>Taken</h1><p>${words}</p>" || return 1
    html other.qa.test /bp-gate "<h1>Gate</h1><p>${words}</p>" 22000 || return 1
    html other.qa.test /bp-later "<h1>Taken</h1><p>${words}</p>" || return 1
    for n in 0 1 2 3 4 5 6; do
        next=''
        if [ "${n}" -lt 6 ]; then next="<p><a href=\"/c/$((n + 1))\">The next page of this series</a></p>"; fi
        html page-f.test "/c/${n}" "<h1>Chapter ${n}</h1><p>${words}</p>${next}" 5000 || return 1
    done
}

HOOK="${HOOKS}/qa3-070"
# form_flow <letter> <ms before the click> <ms after it>
form_flow() {
    jq --null-input --compact-output --arg url "http://page-$1.test:8091/order-$1" --argjson before "$2" --argjson after "$3" \
        --arg hook "${HOOK}" --arg secret "${HOOK_SECRET}" '{type: "flow", level: 3, timeout_ms: 300000,
        actions: ([{action: "goto", url: $url}]
            + (if $before > 0 then [{action: "wait_for", ms: $before, timeout_ms: ($before + 15000)}] else [] end)
            + [{action: "click", selector: "#go"}, {action: "wait_for", ms: $after, timeout_ms: ($after + 15000)}]),
        webhook: {url: $hook, secret: $secret}}'
}
start() { job "$1"; [ -n "${JOB}" ] || { _bench "a job was not accepted: HTTP ${STATUS} ${BODY}"; exit 3; }; }
# submit <json> <idempotency key>: POST /v1/jobs; leaves STATUS, BODY, HEADERS.
submit() {
    STATUS="$(curl --silent --max-time 60 --dump-header "${T}/headers" --output "${T}/body" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" --header 'Content-Type: application/json' --header "Idempotency-Key: $2" \
        --data-binary "$1" "$(base)/v1/jobs")"
    BODY="$(cat "${T}/body" 2> /dev/null)"
    HEADERS="$(tr -d '\r' < "${T}/headers" 2> /dev/null)"
}
page_asked() { [ "$(asked "$1")" -ge 1 ]; }
# sent <method> <path> <log>: how often.
sent() { jq --arg method "$1" --arg path "$2" '[.[] | select(.method == $method and .url == $path)] | length' <<< "$3"; }
state_of() { call GET "/v1/jobs/$1"; value '"\(.state) \(.error // "-")"'; }
why_of() {
    local head
    call GET "/v1/jobs/$1"
    head="$(value '"\(.state) error=\(.error // "-") paused=\(.paused.reason // "-") items=\(.items | tojson)"')"
    call GET "/v1/jobs/$1/items"
    echo "${head} item errors: $(value '[.items[].error | select(. != null)] | unique | join(", ")')"
}

up KAGE_E2E_SYNC_WALL_TIME=10s || exit 3
sites || exit 3
cd "${T}" || exit 3

# --- a flow that sent its form and ended before the backup ---------------------
start "$(form_flow e 0 1000)"
FE="${JOB}"
must job_end "${FE}" 240
must is "a flow that is over before the backup" "succeeded -" "$(state_of "${FE}")"
must is "it sent its form once" 1 "$(sent POST /submit-e "$(pages_seen)")"

# --- the load ----------------------------------------------------------------
# A: sends its form, and is still open at the backup.
start "$(form_flow a 0 100000)"
FA="${JOB}"
sent_a() { [ "$(sent POST /submit-a "$(pages_seen)")" -ge 1 ]; }
must until_true 120 "flow A has sent its form" sent_a
# B: has its page open at the backup and sends the form after it.
FB_JSON="$(form_flow b 90000 2000)"
submit "${FB_JSON}" qa3-070-b
FB="$(value '.id // empty')"
[ -n "${FB}" ] || { _bench "flow B was not accepted: HTTP ${STATUS} ${BODY}"; exit 3; }
must until_true 90 "flow B has asked for its page" page_asked /order-b
# C: reads only.
start "$(jq --null-input --compact-output --arg url "http://page-c.test:8091/read" --arg hook "${HOOK}" --arg secret "${HOOK_SECRET}" \
    '{type: "flow", level: 3, timeout_ms: 300000, actions: [{action: "goto", url: $url}, {action: "wait_for", ms: 90000, timeout_ms: 105000}],
      webhook: {url: $hook, secret: $secret}}')"
FC="${JOB}"
must until_true 90 "flow C has asked for its page" page_asked /read
# D: the three personas are taken; it waits and sends after the backup.
start "$(form_flow d 0 2000)"
FD="${JOB}"
# A crawl, a batch that posts forms, a batch that reads, a fetch carried on.
start '{"type":"crawl","seeds":["http://page-f.test:8091/c/0"],"max_depth":12,"max_pages":20,"defaults":{"level":0}}'
CR="${JOB}"
start '{"type":"batch","items":[{"url":"http://other.qa.test:8091/bp-first","method":"POST","headers":{"Content-Type":"application/x-www-form-urlencoded"},"body":"order=1"},{"url":"http://other.qa.test:8091/bp-gate"},{"url":"http://other.qa.test:8091/bp-later","method":"POST","headers":{"Content-Type":"application/x-www-form-urlencoded"},"body":"order=2"}],"defaults":{"level":0}}'
BP="${JOB}"
start "$(jq --null-input --compact-output --arg base "${PAGES}" '{type: "batch", urls: [range(1; 8) | "\($base)/bg-\(.)"], defaults: {level: 0}}')"
BG="${JOB}"
fetch "${PAGES}/carried" 0
must is "a fetch that outlasts the wall time is carried on" 202 "${STATUS}"
CF="$(value '.job_id // empty')"
CF_REQUEST="$(value '.id // empty')"
three_read() { call GET "/v1/jobs/${BG}"; [ "$(value '.items.succeeded')" -ge 3 ]; }
two_chapters() { [ "$(asked /c/2)" -ge 1 ]; }
posted_first() { [ "$(sent POST /bp-first "$(pages_seen)")" -ge 1 ]; }
must until_true 40 "three pages of the batch are read" three_read
must until_true 40 "the crawl is at its third page" two_chapters
must until_true 20 "the posting batch has sent its first form" posted_first
# A caller that still waits when the backup is taken.
(
    fetch "${PAGES}/inflight" 0
    printf '%s %s %s\n' "${STATUS}" "$(value .id)" "$(value .outcome)" > "${T}/sf"
) &
SF_PID=$!
must until_true 8 "the page of the waiting caller is asked for" page_asked /inflight

# --- the backup, as the runbook types it, while all of this is under way -------
typed "${BACKUP}"
must is "the backup line of the runbook" 0 "${RC}"
chk "the backup has the tables' rows" "a dump that pg_restore lists" "$(stat --format '%s bytes' kage-before-upgrade.dump)" \
    "$([ "$(dcx exec -T postgres pg_restore --list < kage-before-upgrade.dump 2> /dev/null | grep -c 'TABLE DATA')" -ge 1 ] && echo yes)"

# --- Kage goes on: everything is sent, once -----------------------------------
wait "${SF_PID}"
SF_PID=''
read -r SF_STATUS SF SF_OUTCOME < "${T}/sf"
note "the waiting caller was answered ${SF_STATUS} ${SF_OUTCOME}"
for one in "${FA}" "${FB}" "${FD}" "${FC}" "${CR}" "${BP}" "${BG}" "${CF}"; do job_end "${one}" 400; done
sleep 5
BEFORE="$(pages_seen)"
for one in a b d e; do must is "before the restore: form ${one} was sent once" 1 "$(sent POST "/submit-${one}" "${BEFORE}")"; done
note "before the restore: POST /bp-first $(sent POST /bp-first "${BEFORE}"), /bp-later $(sent POST /bp-later "${BEFORE}")"

# --- the restore, as "Going back" types it ------------------------------------
keep_logs
while IFS= read -r line <&3; do
    case "${line}" in
    '' | '#'* | 'git checkout'* | *' build' | *' build '*) continue ;;
    esac
    if [ "${line}" = "${LAST}" ]; then continue; fi
    typed "${line}"
    must is "'${line}'" 0 "${RC}"
    if grep -q pg_restore <<< "${line}"; then
        chk "pg_restore into the empty database says nothing is wrong" "no error and no warning" "$(short <<< "${SAID:-nothing}")" \
            "$(grep -qi 'pg_restore: ' <<< "${SAID}" || echo yes)"
    fi
done 3<<< "${BACK}"

typed "${MIGRATE_LINE}"
must is "after pg_restore: run --rm migrate" 0 "${RC}"

# What the backup holds, asked of the restored database before anything works on it.
open_jobs() { sql "SELECT count(*) FROM jobs WHERE finished_at IS NULL"; }
is_open() { sql "SELECT count(*) FROM jobs WHERE id = '$1' AND finished_at IS NULL"; }
acted() { sql "SELECT count(*) FROM requests r WHERE r.acted_at IS NOT NULL AND (r.job_id = '$1' OR r.id IN (SELECT request_id FROM job_items WHERE job_id = '$1' AND request_id IS NOT NULL))"; }
moment="open A $(is_open "${FA}") B $(is_open "${FB}") C $(is_open "${FC}") D $(is_open "${FD}") E $(is_open "${FE}") crawl $(is_open "${CR}") posts $(is_open "${BP}") batch $(is_open "${BG}") carried $(is_open "${CF}"); acted A $(acted "${FA}") B $(acted "${FB}") D $(acted "${FD}")"
note "in the backup: ${moment}"
[ "$(is_open "${FA}")$(is_open "${FB}")$(is_open "${FC}")$(is_open "${FD}")$(is_open "${FE}")" = 11110 ] || { not_met "the backup holds the flows A to D open and E over (${moment})"; finish; }
[ "$(acted "${FA}") $(acted "${FB}")" = "1 0" ] || { not_met "at the backup flow A had acted and flow B had not (${moment})"; finish; }
[ "$(is_open "${CR}")$(is_open "${BP}")$(is_open "${BG}")" = 111 ] || { not_met "the backup holds the crawl and both batches open (${moment})"; finish; }
CF_OPEN="$(is_open "${CF}")"
[ "${CF_OPEN}" = 1 ] || note "the carried fetch had ended at the backup"
DONE="$(sql "SELECT regexp_replace(r.url, '^http://[^/]*', '') FROM job_items i JOIN requests r ON r.id = i.request_id WHERE i.state = 'succeeded' AND i.job_id IN ('${CR}', '${BP}', '${BG}')" | tr -d '\r')"
note "pages the backup has as read: $(words_of <<< "${DONE}")"
SF_OPEN="$(sql "SELECT count(*) FROM requests r WHERE r.url LIKE '%/inflight' AND NOT EXISTS (SELECT 1 FROM results x WHERE x.request_id = r.id)")"

open_before="$(open_jobs)"
typed "${END_LINE} --dry-run"
want="$(printf '%s\n' "${FA}" "${FB}" "${FD}" | sort | words_of)"
named="$(tr -d '\r' <<< "${SAID}" | grep -E '^[0-9a-f-]{36}$' | sort | words_of)"
chk "--dry-run names the open flows that can act: A, B and D" "exit 0, would end 3, ${want}" "exit ${RC}: $(short <<< "${SAID}")" \
    "$([ "${RC}" = 0 ] && grep -q 'would end 3 open flows that can act' <<< "${SAID}" && [ "${named}" = "${want}" ] && echo yes)"
is "--dry-run changed nothing: open jobs, audit events" "${open_before} 0" "$(open_jobs) $(sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")"
typed "${END_LINE}"
named="$(tr -d '\r' <<< "${SAID}" | grep -E '^[0-9a-f-]{36}$' | sort | words_of)"
chk "end-flows ends them and says which" "exit 0, ended 3, ${want}" "exit ${RC}: $(short <<< "${SAID}")" \
    "$([ "${RC}" = 0 ] && grep -q 'ended 3 open flows that can act' <<< "${SAID}" && [ "${named}" = "${want}" ] && echo yes)"
is "open after end-flows: C, the crawl, the batches; not A, B, D" "1 1 1 1 0 0 0" \
    "$(is_open "${FC}") $(is_open "${CR}") $(is_open "${BP}") $(is_open "${BG}") $(is_open "${FA}") $(is_open "${FB}") $(is_open "${FD}")"
is "one audit event jobs.end_flows" 1 "$(sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")"

# The world's sites again, then the block's last line.
dcx up --detach --wait world fixture responder hooks proxy-a proxy-b proxy-c < /dev/null > "${T}/helpers" 2>&1 ||
    { _bench "the sites did not come back: $(short < "${T}/helpers")"; exit 3; }
sites || exit 3
typed "${LAST}"
must is "the last line: '${LAST}'" 0 "${RC}"
must ready 240

# --- after the restore ---------------------------------------------------------
for one in "${FC}" "${CR}" "${BP}" "${BG}" "${CF}"; do job_end "${one}" 400; done
told() { jq --arg id "$1" '[.[] | select(.event == "job.failed" and .body.job.id == $id and .body.job.error == "backup_restored" and .answered == 204)] | length' <<< "$(hooks_seen)"; }
all_told() { [ "$(told "${FA}")" -ge 1 ] && [ "$(told "${FB}")" -ge 1 ] && [ "$(told "${FD}")" -ge 1 ]; }
until_true 120 "the webhooks of the ended flows came" all_told
sleep 30
AFTER="$(pages_seen)"

for pair in "A ${FA} a" "B ${FB} b" "D ${FD} d"; do
    read -r name id letter <<< "${pair}"
    is "flow ${name} stays ended and says why" "failed backup_restored" "$(state_of "${id}")"
    is "flow ${name}: its webhook was told backup_restored" yes "$([ "$(told "${id}")" -ge 1 ] && echo yes)"
    is "flow ${name} is not run again: page and form asked after the restore" "0 0" \
        "$(sent GET "/order-${letter}" "${AFTER}") $(sent POST "/submit-${letter}" "${AFTER}")"
    call GET "/v1/jobs/${id}/items"
    request="$(value '[.items[].request_id | select(. != null)] | last // empty')"
    if [ -n "${request}" ]; then
        call GET "/v1/results/${request}"
        is "flow ${name}: its request has a result that says why" "200 backup_restored" "${STATUS} $(value .reason)"
    else
        note "flow ${name} had no request in the backup"
    fi
done
is "flow E stays as it was" "succeeded -" "$(state_of "${FE}")"
is "flow E's form is not sent again" 0 "$(sent POST /submit-e "${AFTER}")"

is "the reading flow goes on and ends" "succeeded -" "$(state_of "${FC}")"
chk "the reading flow reads its page again" "asked at least once after the restore" "$(sent GET /read "${AFTER}")" \
    "$([ "$(sent GET /read "${AFTER}")" -ge 1 ] && echo yes)"
for pair in "crawl ${CR}" "posting-batch ${BP}" "reading-batch ${BG}" "carried-fetch ${CF}"; do
    read -r name id <<< "${pair}"
    chk "the ${name} goes on and ends" "succeeded" "$(why_of "${id}")" "$([ "$(state_of "${id}")" = "succeeded -" ] && echo yes)"
done
for n in 0 1 2 3 4 5 6; do
    [ "$(sent GET "/c/${n}" "${BEFORE}")" -ge 1 ] || note "/c/${n} was not asked before the restore"
done
again=''
while IFS= read -r path; do
    [ -n "${path}" ] || continue
    count="$(jq --arg path "${path}" '[.[] | select(.url == $path)] | length' <<< "${AFTER}")"
    [ "${count}" = 0 ] || again="${again} ${path}x${count}"
done <<< "${DONE}"
is "no page that the backup has as read is asked for again" none "${again:-none}"
is "the form that had gone out and was in the backup as sent is not sent again" 0 "$(sent POST /bp-first "${AFTER}")"
later="$(sent POST /bp-later "${BEFORE}") before and $(sent POST /bp-later "${AFTER}") after"
chk "a batch's form that went out after the backup does not go out again" \
    "sent once over the whole run (the slice: nothing sent twice; end-flows is for flows alone)" "${later}" \
    "$([ "$(($(sent POST /bp-later "${BEFORE}") + $(sent POST /bp-later "${AFTER}")))" = 1 ] && echo yes)"

call GET "/v1/results/${CF_REQUEST}"
is "the caller of the carried fetch gets its page by the id it was given" "200 ok" "${STATUS} $(value .outcome)"
if [ "${SF_OPEN}" = 1 ]; then
    call GET "/v1/results/${SF}"
    chk "a fetch that had no result in the backup is not said to be running" "200 with what ended it (api.md: never 202 for a request nothing runs for)" \
        "HTTP ${STATUS} $(short <<< "${BODY}")" "$([ "${STATUS}" = 200 ] && echo yes)"
else
    not_met "the waiting caller's fetch had no result in the backup (${SF_OPEN})"
fi

submit "${FB_JSON}" qa3-070-b
chk "flow B sent again under its Idempotency-Key is the same job" "200, Idempotency-Replayed: true, id ${FB}, failed" \
    "HTTP ${STATUS} $(grep -i '^idempotency-replayed' <<< "${HEADERS}") $(value '"\(.id) \(.state)"')" \
    "$([ "${STATUS}" = 200 ] && grep -qi '^idempotency-replayed: true' <<< "${HEADERS}" && [ "$(value .id)" = "${FB}" ] && echo yes)"
sleep 10
is "and sends nothing" 0 "$(sent POST /submit-b "$(pages_seen)")"
is "no job is left open" 0 "$(open_jobs)"
finish
