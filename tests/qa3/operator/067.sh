#!/usr/bin/env bash
# try: kage job list over three keys and three pages; job end-flows while the server runs, stops, and is gone
# limit: 30m
#
# Where this differs from an operator:
#   - the jobs are made to be listed (batches at level 0 on the world's sites,
#     one of them cancelled, one fetch carried on as a job, sync_wall_time 5s);
#   - the runbook's `docker compose --file deploy/compose.yaml run ... end-flows`
#     line is read out of fetching.md and typed with this world's compose files,
#     with `-T`, a container name and a time limit;
#   - no backup is restored first (046 types the restore blocks).
# Left out, shown by crates/kage/tests/job_cli.rs: bad --key, --cursor, --limit.
set -uo pipefail
source "${QA3}/lib.sh"

T="$(mktemp --directory)" # outputs with nothing for the public, and tokens in no file
BESIDE="qa3-${WORLD}-ef"
STOPPER=''
cleanup() {
    if [ -n "${STOPPER}" ]; then kill "${STOPPER}" 2> /dev/null; fi
    docker rm --force "${BESIDE}" > /dev/null 2>&1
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
words_of() { tr '\n' ' ' | sed 's/ *$//'; }

LINE="$(tr -d '\r' < "${QA_REPO}/docs/runbooks/fetching.md" | grep -E '^docker compose --file deploy/compose\.yaml run --rm --no-deps kage job end-flows *$' | head -n 1)"
[ -n "${LINE}" ] || { _bench "the runbook's end-flows line was not found"; exit 3; }
read -ra TYPED <<< "${LINE#docker compose --file deploy/compose.yaml run }"

up KAGE_E2E_SYNC_WALL_TIME=5s || exit 3

# --- the sites ---------------------------------------------------------------
for site in a b c d e f; do
    page "{\"host\":\"page-${site}.test\",\"path\":\"/robots.txt\",\"status\":404,\"body\":\"none\"}" || exit 3
    page "{\"host\":\"page-${site}.test\",\"path\":\"*\",\"body\":\"<h1>A page</h1><p>Some words of an ordinary page, enough of them to be read as one.</p>\"}" || exit 3
done
page '{"host":"page-c.test","path":"/qa3-private-gone","status":404,"body":"gone"}' || exit 3
page '{"host":"page-e.test","path":"/qa3-private-slow","body":"<h1>Slow</h1><p>A page that takes its time to come, with a few words.</p>","delay_ms":12000}' || exit 3
for one in 1 2; do
    page "{\"host\":\"page-f.test\",\"path\":\"/qa3-private-long${one}\",\"body\":\"<h1>Long</h1><p>A page that takes a while, with a few words.</p>\",\"delay_ms\":8000}" || exit 3
done

# --- A: three keys, three pages ----------------------------------------------
declare -A ID TOKEN
for k in a b c; do
    call POST /v1/admin/keys "{\"name\":\"qa3-${k}\",\"scopes\":[\"fetch\",\"jobs\"],\"requests_per_minute\":6000,\"max_concurrent\":32}" "$(admin)"
    ID[$k]="$(value '.key.id // empty')"
    TOKEN[$k]="$(value '.token // empty')"
    # the body holds the token: only the status is said
    [ -n "${ID[$k]}" ] && [ -n "${TOKEN[$k]}" ] || { _bench "key ${k} was not made: HTTP ${STATUS}"; exit 3; }
done
BODY=''

is "job list before any job" "no jobs" "$(cli job list < /dev/null | words_of)"

: > "${T}/made" # "<job id> <key letter>", in the order asked for
# batch <url ...> : the request of a batch at level 0
batch() { jq --null-input --compact-output '{type: "batch", urls: $ARGS.positional, defaults: {level: 0}}' --args "$@"; }
# made <key letter> <json>: a job of that key; leaves JOB.
made() {
    call POST /v1/jobs "$2" "${TOKEN[$1]}"
    JOB="$(value '.id // empty')"
    if [ -z "${JOB}" ]; then _bench "a job of key $1 was not accepted: HTTP ${STATUS} ${BODY}"; exit 3; fi
    echo "${JOB} $1" >> "${T}/made"
}
HOOKED="$(batch http://page-a.test:8091/qa3-private-1 http://page-a.test:8091/qa3-private-2 |
    jq --compact-output --arg url "${HOOKS}/qa3-private-hook" --arg secret "${HOOK_SECRET}" '.webhook = {url: $url, secret: $secret}')"
made a "${HOOKED}"
made b "$(batch http://page-b.test:8091/qa3-private-3)"
made c "$(batch http://page-f.test:8091/qa3-private-long1 http://page-f.test:8091/qa3-private-long2)"
call POST "/v1/jobs/${JOB}/cancel" '' "${TOKEN[c]}"
expect 200 "a job of key c is cancelled"
made a "$(batch http://page-b.test:8091/qa3-private-4)"
made b "$(batch http://page-c.test:8091/qa3-private-gone)"
made c "$(batch http://page-d.test:8091/qa3-private-5)"
made a "$(batch http://page-c.test:8091/qa3-private-6)"
made b "$(batch http://page-d.test:8091/qa3-private-7 http://page-d.test:8091/qa3-private-8)"
made c "$(batch http://page-e.test:8091/qa3-private-9)"
made a "$(batch http://page-a.test:8091/qa3-private-10)"
call POST /v1/fetch '{"url":"http://page-e.test:8091/qa3-private-slow","level":0}' "${TOKEN[c]}"
CARRIED="$(value '.job_id // empty')"
chk "a slow fetch of key c is carried on as a job" "202 with job_id" "HTTP ${STATUS} ${CARRIED}" "$([ "${STATUS}" = 202 ] && [ -n "${CARRIED}" ] && echo yes)"
if [ -n "${CARRIED}" ]; then echo "${CARRIED} c" >> "${T}/made"; fi
ALL="$(wc -l < "${T}/made" | tr -d ' ')" # 11: three pages of 4

# every job of the three keys is over, by each key's own list
all_over() {
    local k
    for k in a b c; do
        call GET '/v1/jobs?limit=200' '' "${TOKEN[$k]}"
        [ "${STATUS}" = 200 ] || return 1
        [ "$(value '[.jobs[] | select(.state | IN("succeeded", "partial", "failed", "cancelled") | not)] | length')" = 0 ] || return 1
    done
}
must until_true 240 "every job is over" all_over

: > "${T}/api.jsonl"
for k in a b c; do
    call GET '/v1/jobs?limit=200' '' "${TOKEN[$k]}"
    value '.jobs[] | tojson' >> "${T}/api.jsonl"
    is "GET /v1/jobs of key ${k} holds its own jobs and no other" \
        "$(awk -v k="${k}" '$2 == k { print $1 }' "${T}/made" | sort | words_of)" "$(value '.jobs[].id' | sort | words_of)"
done

# snapshot: what listing must not change
snapshot() {
    sql "SELECT md5(coalesce(string_agg(t::text, ',' ORDER BY t.id), '')) FROM jobs t"
    sql 'SELECT count(*) FROM audit_events'
}
BEFORE="$(snapshot | words_of)"

NEWEST_FIRST="$(tac "${T}/made" | awk '{ print $1 }' | words_of)"

# the text table, three pages, the cursor taken from the line under it
: > "${T}/text.ids"
: > "${T}/text.all"
cursor=''
sizes=''
for n in 1 2 3 4; do
    args=(job list --limit 4)
    if [ -n "${cursor}" ]; then args+=(--cursor "${cursor}"); fi
    table="$(cli "${args[@]}" < /dev/null)" || { chk "text page ${n}" "exit 0" "exit not 0" no; break; }
    printf '%s\n' "${table}" >> "${T}/text.all"
    ids="$(grep -oE '^[0-9a-f]{8}-[0-9a-f-]{27}' <<< "${table}")"
    printf '%s\n' "${ids}" >> "${T}/text.ids"
    sizes="${sizes}$(grep -c . <<< "${ids}") "
    cursor="$(sed -n 's/^there are older jobs: add --cursor //p' <<< "${table}" | tr -d '\r')"
    [ -n "${cursor}" ] || break
done
is "text pages of 4: how many jobs each holds (no cursor after the third)" "4 4 3" "$(words_of <<< "${sizes}")"
is "text pages: each job once, newest first, none missing" "${NEWEST_FIRST}" "$(grep . "${T}/text.ids" | words_of)"
wrong=0
while read -r job k; do
    row="$(grep -E "^${job} " "${T}/text.all" | head -n 1)"
    state="$(jq --raw-output --arg id "${job}" 'select(.id == $id) | .state' "${T}/api.jsonl")"
    case "${row}" in *"qa3-${k} "*"${ID[$k]}"*" ${state} "*) ;; *) wrong=$((wrong + 1)) ;; esac
done < "${T}/made"
is "text rows: rows without their key's name, key id and the job's state" 0 "${wrong}"

# json_pages <file> <limit> [more arguments]: every page into <file> (a job a
# line), PAGE_SIZES, LAST_NEXT (empty when the last page named none).
json_pages() {
    local file="$1" limit="$2" document args n
    shift 2
    : > "${file}"
    PAGE_SIZES='' LAST_NEXT=''
    for n in $(seq 1 12); do
        args=(job list --json --limit "${limit}" "$@")
        if [ -n "${LAST_NEXT}" ]; then args+=(--cursor "${LAST_NEXT}"); fi
        document="$(cli "${args[@]}" < /dev/null)" || { note "page ${n}: exit not 0"; return 1; }
        jq --compact-output '.jobs[]' <<< "${document}" >> "${file}" || return 1
        PAGE_SIZES="${PAGE_SIZES}$(jq '.jobs | length' <<< "${document}") "
        LAST_NEXT="$(jq --raw-output '.next_cursor // empty' <<< "${document}")"
        [ -n "${LAST_NEXT}" ] || break
    done
    PAGE_SIZES="${PAGE_SIZES% }"
}
ids_of() { jq --raw-output .id "$1" | words_of; }

json_pages "${T}/cli.jsonl" 4
is "--json pages of 4: how many jobs each holds" "4 4 3" "${PAGE_SIZES}"
is "--json pages: the last has no next_cursor" "" "${LAST_NEXT}"
is "--json pages: each job once, newest first, none missing" "${NEWEST_FIRST}" "$(ids_of "${T}/cli.jsonl")"
differ="$(jq --null-input --raw-output --slurpfile api "${T}/api.jsonl" --slurpfile cli "${T}/cli.jsonl" '
    def told: [.type, .origin, .state, .items, .cancel_requested, .paused, .error, .created_at, .started_at, .finished_at, .deadline];
    ($api | map({(.id): .}) | add) as $by
    | [$cli[] | . as $c | $by[$c.id] as $w | select($w == null or ($c | told) != ($w | told))
       | "\($c.id): list \($c | told | tojson) api \(if $w == null then "none" else ($w | told | tojson) end)"]
    | join("; ")')"
is "--json: each job's type, origin, state, counters, wait and times are the API's" "" "${differ}"
keyed="$(jq --raw-output '"\(.id) \(.key_id) \(.key_name)"' "${T}/cli.jsonl" | sort | words_of)"
wanted="$(while read -r job k; do echo "${job} ${ID[$k]} qa3-${k}"; done < "${T}/made" | sort | words_of)"
is "--json: each job under its key's id and name" "${wanted}" "${keyed}"
note "states listed: $(jq --raw-output .state "${T}/cli.jsonl" | sort | uniq -c | words_of)"
note "origins listed: $(jq --raw-output .origin "${T}/cli.jsonl" | sort | uniq -c | words_of)"
chk "neither form names a page or a webhook" "no address" \
    "$(cat "${T}/text.all" "${T}/cli.jsonl" | grep -oiE 'qa3-private[a-z0-9-]*|[a-z-]+\.kage\.test|page-[a-f]\.test|https?://' | sort -u | words_of)" \
    "$(cat "${T}/text.all" "${T}/cli.jsonl" | grep -qiE 'qa3-private|kage\.test|page-[a-f]\.test|https?://' || echo yes)"

# one key's, in pages of 2, beside the key's own GET /v1/jobs in pages of 2
for k in a b c; do
    json_pages "${T}/key.jsonl" 2 --key "${ID[$k]}"
    api_ids='' next=''
    for n in $(seq 1 12); do
        call GET "/v1/jobs?limit=2${next:+&cursor=${next}}" '' "${TOKEN[$k]}"
        api_ids="${api_ids}$(value '.jobs[].id' | words_of) "
        next="$(value '.next_cursor // empty')"
        [ -n "${next}" ] || break
    done
    is "--key of ${k} in pages of 2: the key's jobs, each once, newest first" \
        "$(tac "${T}/made" | awk -v k="${k}" '$2 == k { print $1 }' | words_of)" "$(ids_of "${T}/key.jsonl")"
    is "GET /v1/jobs of ${k} in pages of 2 is the same list" "$(ids_of "${T}/key.jsonl")" "$(words_of <<< "${api_ids}")"
done

is "listing changed no job and wrote no audit event" "${BEFORE}" "$(snapshot | words_of)"

# jobs accepted while the pages are read
first="$(cli job list --json --limit 4 < /dev/null)"
c1="$(jq --raw-output '.next_cursor // empty' <<< "${first}")"
made a "$(batch http://page-a.test:8091/qa3-private-new1)"
made b "$(batch http://page-b.test:8091/qa3-private-new2)"
made c "$(batch http://page-d.test:8091/qa3-private-new3)"
second="$(cli job list --json --limit 4 --cursor "${c1}" < /dev/null)"
c2="$(jq --raw-output '.next_cursor // empty' <<< "${second}")"
third="$(cli job list --json --limit 4 --cursor "${c2}" < /dev/null)"
is "three jobs accepted after page 1: pages 2 and 3 hold what they held" \
    "$(words_of <<< "$(tr ' ' '\n' <<< "${NEWEST_FIRST}" | tail -n +5)")" \
    "$(printf '%s\n%s\n' "${second}" "${third}" | jq --raw-output '.jobs[].id' | words_of)"
is "page 3 still has no next_cursor" null "$(jq '.next_cursor' <<< "${third}")"
must until_true 120 "the three new jobs are over" all_over
ALL=$((ALL + 3))
json_pages "${T}/again.jsonl" 4
is "read from the start again: every job once, newest first" \
    "$(tac "${T}/made" | awk '{ print $1 }' | words_of)" "$(ids_of "${T}/again.jsonl")"

# a key that was switched off has its jobs still
cli key revoke "${ID[b]}" < /dev/null > /dev/null 2>&1
is "key b is revoked" 0 "$?"
json_pages "${T}/revoked.jsonl" 200
is "after key b is revoked the list holds every job" "${ALL}" "$(grep -c . "${T}/revoked.jsonl")"
json_pages "${T}/revoked-b.jsonl" 200 --key "${ID[b]}"
is "after key b is revoked --key lists its jobs" \
    "$(tac "${T}/made" | awk '$2 == "b" { print $1 }' | words_of)" "$(ids_of "${T}/revoked-b.jsonl")"

# --- B: end-flows beside a server ---------------------------------------------
# act_page <n>: a page with a button that asks for /clicked<n>. The flows are on
# sites that part A did not ask at level 0, so every persona may read them.
act_page() {
    page "$(jq --null-input --compact-output --arg path "/act$1" \
        --arg body "<h1>Order</h1><p>A page with one button and a few words about it.</p><button id=\"go\" type=\"button\" onclick=\"fetch('/clicked$1')\">Order</button>" \
        '{host: "other.qa.test", path: $path, body: $body}')"
}
# acting <n> <ms>: a flow that waits and then clicks
acting() {
    jq --null-input --compact-output --arg url "http://other.qa.test:8091/act$1" --argjson ms "$2" \
        --arg hook "${HOOKS}/qa3-flows" --arg secret "${HOOK_SECRET}" '{type: "flow", level: 3, timeout_ms: 300000,
        actions: [{action: "goto", url: $url}, {action: "wait_for", ms: $ms, timeout_ms: ($ms + 10000)},
                  {action: "click", selector: "#go"}, {action: "wait_for", ms: 3000}],
        webhook: {url: $hook, secret: $secret}}'
}
# start <json>: a job of the world's client; leaves JOB.
start() { job "$1"; [ -n "${JOB}" ] || { _bench "a job was not accepted: HTTP ${STATUS} ${BODY}"; exit 3; }; }
state_of() { call GET "/v1/jobs/$1"; value '"\(.state) \(.error // "-")"'; }
page_asked() { [ "$(asked "$1")" -ge 1 ]; }
kage_runs() { docker inspect --format '{{.State.Running}}' "$(_container kage)" 2> /dev/null; }
# end_flows [arguments]: the runbook's line in a container of its own; SAID, RC.
end_flows() {
    SAID="$(timeout --kill-after=10s 120 bash /scripts/qa/stack.sh dc "${WORLD}" run -T --name "${BESIDE}" "${TYPED[@]}" "$@" < /dev/null 2>&1)"
    RC=$?
    docker rm --force "${BESIDE}" > /dev/null 2>&1
}
# refused <how> <flow>: the last end_flows was refused, and named no flow.
refused() {
    local ok=no
    if [ "${RC}" -ne 0 ] && [ "${RC}" -ne 124 ] && [ "${RC}" -ne 137 ] &&
        grep -qi 'server is running' <<< "${SAID}" && ! grep -qF -- "$2" <<< "${SAID}" &&
        ! grep -qE '(would end|ended) [0-9]+ open|"jobs"' <<< "${SAID}"; then ok=yes; fi
    chk "end-flows $1 is refused" "exit not 0, says a server is running, ends and names no flow" "exit ${RC}: $(short <<< "${SAID}")" "${ok}"
}
ended_events() { sql "SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'"; }
restored_results() { sql "SELECT count(*) FROM results WHERE reason = 'backup_restored'"; }
# told <job> <event> : deliveries of that event for that job that were taken
told() { jq --arg id "$1" --arg event "$2" '[.[] | select(.event == $event and .body.job.id == $id and .answered == 204)] | length' <<< "$(hooks_seen)"; }
came() { [ "$(told "$1" "$2")" -ge 1 ]; }

for n in 1 2 3; do act_page "${n}" || exit 3; page "{\"host\":\"other.qa.test\",\"path\":\"/clicked${n}\",\"body\":\"ok\"}" || exit 3; done

start "$(acting 1 75000)"
F1="${JOB}"
must until_true 90 "the first flow's page is asked for" page_asked /act1
is "the first flow is open" "running -" "$(state_of "${F1}")"
for how in '' '--dry-run' '--json' '--dry-run --json'; do
    read -ra args <<< "${how}"
    end_flows ${args[@]+"${args[@]}"}
    refused "beside the server (runbook's line${how:+ ${how}})" "${F1}"
done
SAID="$(cli job end-flows < /dev/null 2>&1)"
RC=$?
refused "in the server's own container (exec)" "${F1}"
now="$(state_of "${F1}")"
chk "after the refusals the flow is as it was, or ended by itself" "running - or succeeded -" "${now}" \
    "$(case "${now}" in 'running -' | 'succeeded -') echo yes ;; esac)"
is "after the refusals: audit events jobs.end_flows" 0 "$(ended_events)"
is "after the refusals: results with backup_restored" 0 "$(restored_results)"
must job_end "${F1}" 240
is "the flow that was open goes on to its end" "succeeded -" "$(state_of "${F1}")"
is "it clicked" 1 "$(asked /clicked1)"
must until_true 60 "its webhook came" came "${F1}" job.completed
is "no webhook said it had failed" 0 "$(told "${F1}" job.failed)"

# while the server stops and still works its flow
start "$(acting 2 60000)"
F2="${JOB}"
must until_true 90 "the second flow's page is asked for" page_asked /act2
timeout --kill-after=10s 280 bash /scripts/qa/stack.sh dc "${WORLD}" stop kage > "${T}/stop" 2>&1 < /dev/null &
STOPPER=$!
stopping() { [ "$(curl --silent --output /dev/null --max-time 3 --write-out '%{http_code}' "$(base)/readyz")" = 503 ]; }
until_true 30 "/readyz says 503" stopping
if [ "${HELD}" = true ]; then
    for how in '' '--dry-run'; do
        read -ra args <<< "${how}"
        running_before="$(kage_runs)"
        end_flows ${args[@]+"${args[@]}"}
        if [ "${running_before}" = true ] && [ "$(kage_runs)" = true ]; then
            refused "beside the server that is stopping${how:+ (${how})}" "${F2}"
        else
            not_met "end-flows${how:+ ${how}} beside a stopping server: the server was gone before the command ended (exit ${RC})"
        fi
    done
fi
wait "${STOPPER}"
STOPPER=''
note "docker compose stop: $(short < "${T}/stop")"
svc start kage > /dev/null 2>&1 || { _bench "kage did not start again"; exit 3; }
must ready 240
must job_end "${F2}" 300
is "the flow that was open at the stop ends by itself" "succeeded -" "$(state_of "${F2}")"
is "it clicked once" 1 "$(asked /clicked2)"
is "after the stop: audit events jobs.end_flows" 0 "$(ended_events)"
is "after the stop: results with backup_restored" 0 "$(restored_results)"

# the server is gone: the same line does end what can act, and nothing else
page '{"host":"qa.kage.test","path":"/qa3-read","body":"<h1>Read</h1><p>A page that a flow only reads, with a few words.</p>"}' || exit 3
for n in 1 2 3; do
    page "{\"host\":\"page-c.test\",\"path\":\"/qa3-slow${n}\",\"body\":\"<h1>One</h1><p>A page of a batch, with a few words.</p>\",\"delay_ms\":8000}" || exit 3
done
start "$(acting 3 60000)"
F3="${JOB}"
start "$(jq --null-input --compact-output --arg url "${PAGES}/qa3-read" --arg hook "${HOOKS}/qa3-flows" --arg secret "${HOOK_SECRET}" \
    '{type: "flow", level: 3, actions: [{action: "goto", url: $url}, {action: "wait_for", ms: 20000}, {action: "wait_for", ms: 1000}],
      webhook: {url: $hook, secret: $secret}}')"
F4="${JOB}"
start "$(batch http://page-c.test:8091/qa3-slow1 http://page-c.test:8091/qa3-slow2 http://page-c.test:8091/qa3-slow3)"
B5="${JOB}"
must until_true 90 "the third flow's page is asked for" page_asked /act3
must until_true 90 "the reading flow's page is asked for" page_asked /qa3-read
keep_logs
svc kill kage > /dev/null 2>&1
gone() { [ "$(kage_runs)" = false ]; }
must until_true 30 "the server is gone" gone
open_of() { sql "SELECT count(*) FROM jobs WHERE id = '$1' AND finished_at IS NULL"; }
must is "the acting flow, the reading flow and the batch are open" "1 1 1" "$(open_of "${F3}") $(open_of "${F4}") $(open_of "${B5}")"
end_flows --dry-run
chk "with the server gone --dry-run names the acting flow alone" "exit 0, would end 1 open flow that can act, its id" \
    "exit ${RC}: $(short <<< "${SAID}")" \
    "$([ "${RC}" = 0 ] && grep -q 'would end 1 open flow that can act' <<< "${SAID}" && grep -qF "${F3}" <<< "${SAID}" && ! grep -qF "${F4}" <<< "${SAID}" && echo yes)"
is "--dry-run ended nothing and wrote no audit event" "1 0" "$(open_of "${F3}") $(ended_events)"
end_flows
chk "with the server gone the runbook's line ends it" "exit 0, ended 1 open flow that can act, its id" \
    "exit ${RC}: $(short <<< "${SAID}")" \
    "$([ "${RC}" = 0 ] && grep -q 'ended 1 open flow that can act' <<< "${SAID}" && grep -qF "${F3}" <<< "${SAID}" && ! grep -qF "${F4}" <<< "${SAID}" && echo yes)"
is "the reading flow and the batch are left open" "1 1" "$(open_of "${F4}") $(open_of "${B5}")"
is "one audit event jobs.end_flows" 1 "$(ended_events)"
svc start kage > /dev/null 2>&1 || { _bench "kage did not start again"; exit 3; }
must ready 240
is "the ended flow says why" "failed backup_restored" "$(state_of "${F3}")"
until_true 90 "its webhook came" came "${F3}" job.failed
is "its webhook says backup_restored" backup_restored \
    "$(jq --raw-output --arg id "${F3}" '[.[] | select(.event == "job.failed" and .body.job.id == $id) | .body.job.error] | first // "none"' <<< "$(hooks_seen)")"
must job_end "${F4}" 400
is "the reading flow goes on to its end" "succeeded -" "$(state_of "${F4}")"
must job_end "${B5}" 400
is "the batch goes on to its end" "succeeded -" "$(state_of "${B5}")"
is "the ended flow is not run again and never clicked" "failed backup_restored 1 0" "$(state_of "${F3}") $(asked /act3) $(asked /clicked3)"
finish
