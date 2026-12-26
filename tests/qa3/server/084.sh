#!/usr/bin/env bash
# try: a key purged while its batch, crawl, flow (with captures) and webhook are under way, and a day's retention moved past jobs that ended, pause, run and are listed
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/084.md.
#
# One world. `victim` is the key that is purged; the client's key is the one
# that nobody touches (`books` reads with it). Both retentions are one day and
# the sweep runs every 3 s. The sites' own logs say what was asked (site.mjs on
# try-a to try-d), a slow receiver of its own (try-f) says what was delivered:
#   A  purge with `before`
#   B  finished work, a paused job, then a batch, a crawl, a flow, a fetch and
#      a webhook under way: purge, everything read meanwhile
#   C  a flow with many captures, purged again and again while it ends
#   D  cancel, purge: nothing is left, nobody goes on asking
#   E  the artifact files on disk
#   F  retention: jobs moved past the day's limit while they are read
# Time is moved by SQL on created_at, started_at, finished_at and expires_at of
# one job's rows together, never on a pause, a deadline or a lease.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

cat > "${OUT}/receiver.mjs" <<'JS'
import http from 'node:http';
const log = [];
http.createServer((req, res) => {
  if (req.url === '/__log') { res.end(JSON.stringify(log)); return; }
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    let body = {};
    try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch {}
    const one = { n: log.length + 1, at: Date.now(), path: req.url, job: body.job?.id ?? null, delivery: req.headers['x-kage-delivery'] ?? null, answered: null };
    log.push(one);
    console.log(one.at, one.path, one.job);
    // The purged key's receiver is slow and fails; the other key's takes it at once.
    const slow = req.url.includes('victim');
    setTimeout(() => { res.writeHead(slow ? 500 : 204); res.end(); one.answered = Date.now(); }, slow ? 40000 : 0);
  });
}).listen(8080, '0.0.0.0', () => console.log('listening'));
JS

R=http://try-f.test:8080
up "KAGE__ARTIFACTS__SWEEP_INTERVAL=3s" "KAGE__JOBS__RETENTION_DAYS=1" "KAGE__ARTIFACTS__RETENTION_DAYS=1" \
    "KAGE__SERVER__REQUESTS_PER_MINUTE=0" "KAGE__WEBHOOKS__TIMEOUT=60s" "KAGE__JOBS__MAX_RUNNING=16" \
    "KAGE__WEBHOOKS__ALLOWED_ORIGINS=[\"${R}\"]" "KAGE__WEBHOOKS__PRIVATE_ORIGINS=[\"${R}\"]" || exit 3
for h in a b c d; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done
serve try-f.test "${OUT}/receiver.mjs" || exit 3

# --- keys ----------------------------------------------------------------------
new_key() { # <name> <scopes json>: leaves KTOKEN, KID
    call POST /v1/admin/keys "{\"name\":\"$1\",\"scopes\":$2,\"requests_per_minute\":6000,\"max_concurrent\":32}" "$(admin)"
    KTOKEN="$(value '.token // empty')" KID="$(value '.key.id // empty')"
}
new_key victim '["fetch","jobs","crawl","sessions"]'
V="${KTOKEN}" VID="${KID}"
new_key sweeper '["admin"]'
ADM="${KTOKEN}"
must equal "0: the two keys of the try are there" "$([ -n "${V}" ] && [ -n "${ADM}" ] && [ -n "${VID}" ] && echo yes)" yes

# --- helpers -------------------------------------------------------------------
purge() { # [before]: leaves STATUS, BODY
    local body="{\"key_id\":\"${VID}\"}"
    if [ -n "${1:-}" ]; then body="{\"key_id\":\"${VID}\",\"before\":\"$1\"}"; fi
    call POST /v1/admin/purge "${body}" "${ADM}"
}
submit() { # <token> <label> <json>: leaves ID
    call POST /v1/jobs "$3" "$1"
    ID="$(value '.id // empty')"
    [ -n "${ID}" ] || fail "0: the job $2 was taken" "HTTP ${STATUS} ${BODY}"
}
batch_json() { # <level> <webhook path or ''> <url ...>
    local level="$1" hook="$2"
    shift 2
    jq --null-input --compact-output --argjson level "${level}" --arg hook "${hook}" --arg r "${R}" --arg secret "${HOOK_SECRET}" \
        '{type: "batch", items: [$ARGS.positional[] | {url: .}], defaults: {level: $level, include: ["raw"], timeout_ms: 90000}}
         + (if $hook == "" then {} else {webhook: {url: ($r + $hook), secret: $secret}} end)' --args "$@"
}
crawl_json() { # <max_pages> <webhook path or ''> <seed ...>
    local pages="$1" hook="$2"
    shift 2
    jq --null-input --compact-output --argjson pages "${pages}" --arg hook "${hook}" --arg r "${R}" --arg secret "${HOOK_SECRET}" \
        '{type: "crawl", seeds: $ARGS.positional, max_pages: $pages, max_depth: 3, use_sitemaps: false, defaults: {level: 0, include: ["raw"], timeout_ms: 90000}}
         + (if $hook == "" then {} else {webhook: {url: ($r + $hook), secret: $secret}} end)' --args "$@"
}
flow_json() { # <first page> <form url> <name> <webhook path or ''>
    jq --null-input --compact-output --arg first "$1" --arg form "$2" --arg name "$3" --arg hook "$4" --arg r "${R}" --arg secret "${HOOK_SECRET}" \
        '{type: "flow", level: 2, timeout_ms: 90000, actions: [{action: "goto", url: $first}, {action: "screenshot"}, {action: "goto", url: $form},
          {action: "type", selector: "#name", text: $name}, {action: "click", selector: "#send"}, {action: "wait_for", selector: "#sent", timeout_ms: 60000}, {action: "extract"}]}
         + (if $hook == "" then {} else {webhook: {url: ($r + $hook), secret: $secret}} end)'
}
vfetch() { # <token> <url> <level> [more members]: leaves STATUS, BODY
    call POST /v1/fetch "{\"url\":\"$2\",\"level\":$3${4:+,$4}}" "$1"
}
_ended() { call GET "/v1/jobs/$2" '' "$1"; case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac; return 1; }
ends() { # <token> <id> <label> [seconds]
    until_true "${4:-180}" "$3 has ended" _ended "$1" "$2"
    note "$3: $(value '{state, items, error} | tostring')"
}
state_of() { sql "SELECT state FROM jobs WHERE id = '$1'"; }
_state_is() { [ "$(state_of "$1")" = "$2" ]; }
log_of() { get "http://try-$1.test/__log"; }
seen() { log_of "$1" | jq --arg re "$2" '[.[] | select(.url | test($re))] | length'; }
_seen() { [ "$(seen "$1" "$2")" -ge 1 ]; }
posts() { log_of "$1" | jq --arg n "name=$2&" '[.[] | select(.method == "POST" and (.body | startswith($n)))] | length'; }
_posted() { [ "$(posts "$1" "$2")" -ge 1 ]; }
hooks_log() { get "${R}/__log"; }
came() { hooks_log | jq --arg job "$1" '[.[] | select(.job == $job)] | length'; }
_in_flight() { [ "$(hooks_log | jq --arg job "$1" '[.[] | select(.job == $job and .answered == null)] | length')" -ge 1 ]; }
_came() { [ "$(came "$1")" -ge 1 ]; }

# The reader: every path of a list, again and again, while ${OUT}/reading-<tag> is there.
reader() { # <tag> <token> <path ...>
    local tag="$1" token="$2" path
    shift 2
    : > "${OUT}/reads-${tag}"
    touch "${OUT}/reading-${tag}"
    (
        while [ -f "${OUT}/reading-${tag}" ]; do
            for path in "$@"; do
                CALL_LIMIT=30 call GET "${path}" '' "${token}"
                echo "$(date +%s) ${STATUS} ${path}" >> "${OUT}/reads-${tag}"
                case "${STATUS}" in 200 | 202 | 404) ;; *) echo "${STATUS} ${path} $(head -c 300 <<< "${BODY}")" >> "${OUT}/reads-bad-${tag}" ;; esac
            done
            sleep 0.3
        done
    ) &
    READER=$!
}
read_end() { # <tag> <label>
    rm -f "${OUT}/reading-$1"
    wait "${READER}"
    note "$2: $(wc -l < "${OUT}/reads-$1") reads: $(cut -d' ' -f2 "${OUT}/reads-$1" | sort | uniq -c | tr -s ' \n' ' ')"
    if [ "$(wc -l < "${OUT}/reads-$1")" -lt 10 ]; then not_met "11: $2: reads were made meanwhile"; fi
    if [ -s "${OUT}/reads-bad-$1" ]; then fail "11: $2: every read answers 200, 202 or 404" "$(head -n 12 "${OUT}/reads-bad-$1")"; else pass "11: $2: every read answers 200, 202 or 404"; fi
}
# read_paths <token> <job id>: the paths of a job and of everything its items name.
read_paths() {
    local token="$1" job="$2"
    call GET "/v1/jobs/${job}/items" '' "${token}"
    echo "/v1/jobs/${job}"
    echo "/v1/jobs/${job}/items"
    value '.items[] | select(.request_id != null) | "/v1/results/\(.request_id)"'
    value '.items[] | (.result.artifacts // {})[] | "/v1/artifacts/\(.)"'
}

inlist() { local l; l="$(sed '/^$/d' <<< "$1" | sed "s/.*/'&'/" | paste -sd, -)"; echo "${l:-'00000000-0000-0000-0000-000000000000'}"; }
# snapshot: the ids of what the victim has now that is finished (jobs) or all (rest).
snapshot() { # <job filter>
    SJ="$(sql "SELECT id FROM jobs WHERE api_key_id = '${VID}' AND $1")"
    SR="$(sql "SELECT id FROM requests WHERE api_key_id = '${VID}' AND (job_id IS NULL AND finished_at IS NOT NULL OR job_id IN ($(inlist "${SJ}")))")"
    SA="$(sql "SELECT id FROM artifacts WHERE request_id IN ($(inlist "${SR}"))")"
    SD="$(sql "SELECT id FROM webhook_deliveries WHERE job_id IN ($(inlist "${SJ}"))")"
    SRES="$(sql "SELECT id FROM results WHERE request_id IN ($(inlist "${SR}"))")"
}
left_of_snapshot() { # prints `table=count` for every table that still holds a row of the snapshot
    local j r a d s
    j="$(inlist "${SJ}")" r="$(inlist "${SR}")" a="$(inlist "${SA}")" d="$(inlist "${SD}")" s="$(inlist "${SRES}")"
    sql "SELECT t || '=' || n FROM (
        SELECT 'jobs' t, count(*) n FROM jobs WHERE id IN (${j})
        UNION ALL SELECT 'job_items', count(*) FROM job_items WHERE job_id IN (${j})
        UNION ALL SELECT 'requests', count(*) FROM requests WHERE id IN (${r})
        UNION ALL SELECT 'results', count(*) FROM results WHERE request_id IN (${r})
        UNION ALL SELECT 'attempts', count(*) FROM attempts WHERE request_id IN (${r})
        UNION ALL SELECT 'artifacts', count(*) FROM artifacts WHERE id IN (${a})
        UNION ALL SELECT 'crawl_frontier', count(*) FROM crawl_frontier WHERE job_id IN (${j})
        UNION ALL SELECT 'webhook_deliveries', count(*) FROM webhook_deliveries WHERE job_id IN (${j})
        UNION ALL SELECT 'webhook_attempts', count(*) FROM webhook_attempts WHERE delivery_id IN (${d})
        UNION ALL SELECT 'response_cache', count(*) FROM response_cache WHERE result_id IN (${s})
    ) x WHERE n > 0 ORDER BY t" | tr '\n' ' '
}
: > "${OUT}/victim-hashes"
keep_hashes() { sql "SELECT DISTINCT a.content_hash FROM artifacts a JOIN requests r ON r.id = a.request_id WHERE r.api_key_id = '${VID}'" >> "${OUT}/victim-hashes"; }

# ==========================================================================
echo "== A: purge with before =="
vfetch "${V}" "http://try-d.test/page/510" 0 '"include":["raw"]'
OLD_F="$(value '.id // empty')"
submit "${V}" "before T" "$(batch_json 0 '' http://try-d.test/page/512)"
OLD_J="${ID}"
ends "${V}" "${OLD_J}" "the job before T" 60
T="$(sql "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")"
sleep 1
vfetch "${V}" "http://try-d.test/page/511" 0 '"include":["raw"]'
NEW_F="$(value '.id // empty')"
submit "${V}" "after T" "$(batch_json 0 '' http://try-d.test/page/513)"
NEW_J="${ID}"
ends "${V}" "${NEW_J}" "the job after T" 60
keep_hashes
purge "${T}"
expect 200 "18: the purge with before is answered"
note "18: ${BODY}"
call GET "/v1/results/${OLD_F}" '' "${V}"
problem 404 result_not_found "18: the fetch before T is gone"
call GET "/v1/jobs/${OLD_J}" '' "${V}"
problem 404 job_not_found "18: the job that ended before T is gone"
call GET "/v1/results/${NEW_F}" '' "${V}"
expect 200 "18: the fetch after T stays"
call GET "/v1/jobs/${NEW_J}" '' "${V}"
expect 200 "18: the job after T stays"

# ==========================================================================
echo "== B: finished work, a paused job, work under way =="
add_rules <<'Y' > /dev/null
  page-e.test: { breaker_threshold: 1, breaker_pause: 2h }
Y
page '{"host":"page-e.test","path":"/block","status":429,"body":"slow down"}'
page '{"host":"page-e.test","path":"*","body":"<h1>Back</h1><p>A page with some words for whoever reads it.</p>"}'
# The other key's work, which no purge may touch.
vfetch "$(client)" "http://try-d.test/page/500" 0 '"include":["raw"]'
THEIR_F="$(value '.id // empty')" THEIR_A="$(value '.artifacts.raw_body // empty')"
must equal "0: the other key's fetch has a stored body" "$([ -n "${THEIR_A}" ] && echo yes)" yes
# The victim's: the same page (one stored body for both), a cached page, a page in a browser, a session, a crawl, a paused job.
vfetch "${V}" "http://try-d.test/page/500" 0 '"include":["raw"]'
V_SHARED_A="$(value '.artifacts.raw_body // empty')"
vfetch "${V}" "http://try-d.test/page/502" 0 '"include":["raw"],"cache_ttl_s":600'
vfetch "${V}" "http://try-d.test/page/502" 0 '"include":["raw"],"cache_ttl_s":600'
check "16: before the purge the same fetch is a cache hit" '.cached == true' "$(value '{cached, outcome} | tostring')"
vfetch "${V}" "http://try-d.test/page/503" 2 '"include":["dom","screenshot"]'
V_SHOT="$(value '.artifacts.screenshot // empty')"
note "the page in a browser: $(value '{outcome, artifacts} | tostring')"
call POST /v1/sessions '{"domain":"try-d.test"}' "${V}"
SESSION="$(value '.id // empty')"
vfetch "${V}" "http://try-d.test/page/520" 1 "\"session_id\":\"${SESSION}\""
note "a fetch in the session before the purge: HTTP ${STATUS} $(value .outcome)"
submit "${V}" crawl-done "$(crawl_json 2 '' http://try-d.test/page/600)"
C1="${ID}"
ends "${V}" "${C1}" "the finished crawl" 90
vfetch "${V}" "http://page-e.test:8091/block" 1 '"max_retries":0'
note "the fetch that pauses page-e: $(value '{outcome, reason} | tostring')"
submit "${V}" paused "$(batch_json 1 '' http://try-d.test/page/504 http://page-e.test:8091/wait)"
P1="${ID}"
until_true 90 "the victim's second job is paused, one page read" _state_is "${P1}" paused
call GET "/v1/jobs/${P1}" '' "${V}"
note "paused: $(value '{state, paused, items} | tostring')"

# Under way.
submit "${V}" batch "$(batch_json 0 '' http://try-a.test/page/10 'http://try-a.test/page/11?ms=70000' http://try-a.test/page/12)"
RB="${ID}"
submit "${V}" crawl "$(crawl_json 4 '' http://try-b.test/page/20 'http://try-b.test/page/30?ms=70000')"
RC="${ID}"
(
    CALL_LIMIT=150 vfetch "${V}" 'http://try-d.test/page/50?ms=70000' 0 '"include":["raw"],"timeout_ms":90000'
    echo "${STATUS}" > "${OUT}/rs.status"
    echo "${BODY}" > "${OUT}/rs.body"
) &
RS=$!
until_true 90 "the batch's slow page is under way" _seen a '^/page/11[?]'
until_true 90 "the crawl's slow page is under way" _seen b '^/page/30[?]'
until_true 90 "the fetch is under way" _seen d '^/page/50[?]'
submit "${V}" flow "$(flow_json http://try-c.test/page/40 'http://try-c.test/form?sent=25000' PurgeA '')"
RF="${ID}"
submit "${V}" hooked "$(batch_json 0 /victim http://try-d.test/page/530)"
H1="${ID}"
until_true 30 "its webhook is being sent" _in_flight "${H1}"
submit "${V}" hooked-queued "$(batch_json 0 /victim http://try-d.test/page/531)"
H2="${ID}"
submit "$(client)" theirs "$(batch_json 0 /other http://try-d.test/page/500 http://try-d.test/page/700)"
O1="${ID}"
ends "${V}" "${H2}" "the second job with a webhook" 30
ends "$(client)" "${O1}" "the other key's job with a webhook" 30
until_true 60 "the flow's form is sent and waits for its answer" _posted c PurgeA

call GET "/v1/jobs/${O1}/items" '' "$(client)"
THEIR_ITEMS="$(value '[.items[] | [.state, .outcome, (.result.artifacts // {})]] | tostring')"
call GET "/v1/jobs/${C1}/items" '' "${V}"
C1_REQ="$(value '[.items[].request_id | select(. != null)][0] // empty')"
C1_ART="$(value '[.items[] | (.result.artifacts // {})[]][0] // empty')"
paths=()
while read -r line; do paths+=("${line}"); done < <(read_paths "${V}" "${C1}"; read_paths "${V}" "${RB}"; read_paths "${V}" "${P1}")
call GET "/v1/jobs?limit=2" '' "${V}"
paths+=("/v1/jobs/${RC}" "/v1/jobs/${RC}/items" "/v1/jobs/${RF}" "/v1/jobs/${RF}/items" "/v1/jobs?limit=2" "/v1/jobs?limit=2&cursor=$(value '.next_cursor // empty')")

keep_hashes
snapshot "finished_at IS NOT NULL"
before_left="$(left_of_snapshot)"
note "0: the victim's finished work before the purge: ${before_left}"
equal "0: the leftover query does find rows before the purge" "$([ -n "${before_left}" ] && grep -q artifacts= <<< "${before_left}" && echo yes)" yes
finished_jobs="$(sql "SELECT count(*) FROM jobs WHERE api_key_id = '${VID}' AND finished_at IS NOT NULL")"
single="$(sql "SELECT count(*) FROM requests WHERE api_key_id = '${VID}' AND job_id IS NULL AND finished_at IS NOT NULL")"
all_done="$(sql "SELECT count(*) FROM requests r WHERE api_key_id = '${VID}' AND finished_at IS NOT NULL AND NOT EXISTS (SELECT 1 FROM job_items i WHERE i.request_id = r.id AND i.state IN ('queued','running'))")"
states_before="$(for one in "${RB}" "${RC}" "${RF}" "${P1}"; do state_of "${one}"; done | tr '\n' ' ')"

reader B "${V}" "${paths[@]}"
sleep 2
_in_flight "${H1}" || not_met "10: the webhook was still being sent at the purge"
purged_at="$(date +%s%3N)"
purge
purged_body="${BODY}"
expect 200 "1: the purge while work runs is answered"
states_after="$(for one in "${RB}" "${RC}" "${RF}" "${P1}"; do state_of "${one}"; done | tr '\n' ' ')"
note "batch crawl flow paused: before '${states_before}', after '${states_after}'; the purge: ${purged_body}"
if [[ "${states_before}" =~ ^((queued|running|paused)\ ){3}paused\ $ ]]; then
    pass "1: batch, crawl and flow were under way and one job paused at the purge"
else
    not_met "1: batch, crawl and flow under way and one job paused at the purge (${states_before})"
fi
equal "1: and the purge changed the state of none of them" "${states_after}" "${states_before}"
check "5: jobs counts the finished jobs (${finished_jobs})" ".jobs == ${finished_jobs}" "${purged_body}"
check "5: requests counts the fetches that were no job's (${single}), as openapi.json says; all finished requests were ${all_done}" ".requests == ${single}" "${purged_body}"
check "5: artifacts counts some" '.artifacts > 0' "${purged_body}"
equal "3: no row of the finished jobs and fetches is left" "$(left_of_snapshot)" ''
for one in "${NEW_J}" "${C1}" "${H1}" "${H2}"; do
    call GET "/v1/jobs/${one}" '' "${V}"
    problem 404 job_not_found "3: a finished job is gone"
    call GET "/v1/jobs/${one}/items" '' "${V}"
    problem 404 job_not_found "3: and its items"
done
call GET "/v1/results/${C1_REQ}" '' "${V}"
problem 404 result_not_found "3: a result of the finished crawl is gone"
call GET "/v1/artifacts/${C1_ART}" '' "${V}"
problem 404 artifact_not_found "3: and its artifact"
call GET "/v1/artifacts/${V_SHOT}" '' "${V}"
problem 404 artifact_not_found "3: the screenshot of a fetch too"
call GET "/v1/artifacts/${V_SHARED_A}" '' "${V}"
problem 404 artifact_not_found "3: and the victim's own artifact of the shared page"
for one in "${RB}" "${RC}" "${RF}"; do
    call GET "/v1/jobs/${one}" '' "${V}"
    expect 200 "1: a running job is left and read"
done
call GET "/v1/jobs/${P1}" '' "${V}"
check "2: the paused job is left, paused, one page read and one waiting" '.state == "paused" and .items.succeeded == 1 and .items.pending == 1' "$(value '{state, items, paused} | tostring')"
call GET "/v1/jobs/${RB}/items" '' "${V}"
note "1: the running batch's items after the purge: $(value '[.items[] | {state, has_result: (.result != null)}] | tostring')"
check "1: the running batch keeps the result of its read page (openapi.json: a job still being worked is left alone; S 4557 deletes 'every other result')" \
    '.items[0].state == "succeeded" and .items[0].result != null' "$(value '{items: [.items[] | {state, result: (.result != null)}]} | tostring')"
call GET "/v1/jobs/${O1}/items" '' "$(client)"
equal "9: the other key's job reads as before" "$(value '[.items[] | [.state, .outcome, (.result.artifacts // {})]] | tostring')" "${THEIR_ITEMS}"
call GET "/v1/results/${THEIR_F}" '' "$(client)"
expect 200 "9: the other key's result stays"
call GET "/v1/artifacts/${THEIR_A}" '' "$(client)"
expect 200 "9: and its artifact of the page both fetched"
vfetch "${V}" "http://try-d.test/page/502" 0 '"include":["raw"],"cache_ttl_s":600'
check "16: after the purge the same fetch is a visit again" '.cached == false and .outcome == "ok"' "$(value '{cached, outcome} | tostring')"
equal "16: and the site was asked twice for the page in all" "$(seen d '^/page/502$')" 2
call GET "/v1/sessions/${SESSION}" '' "${V}"
expect 200 "17: the session stays"
vfetch "${V}" "http://try-d.test/page/521" 1 "\"session_id\":\"${SESSION}\""
check "17: and serves" '.outcome == "ok"' "$(value '{outcome, reason, code} | tostring')"

wait "${RS}"
equal "4: the fetch under way at the purge is answered" "$(cat "${OUT}/rs.status")" 200
check "4: with its page" '.outcome == "ok"' "$(jq -c '{outcome, reason, state}' "${OUT}/rs.body")"
call GET "/v1/results/$(jq -r '.id // empty' "${OUT}/rs.body")" '' "${V}"
expect 200 "4: and its result can be read afterwards"
for one in "${RB} batch" "${RC} crawl" "${RF} flow"; do
    ends "${V}" "${one% *}" "the ${one#* } that was under way" 150
    check "1: the ${one#* } that was under way goes on to success" '.state == "succeeded"' "$(value '{state, items, error} | tostring')"
done
read_end B "the purge"
equal "1: the flow's form came once" "$(posts c PurgeA)" 1
equal "1: the batch's pages were each asked once" "$(seen a '^/page/1[012]([?]|$)')" 3

# The webhook.
_theirs_came() { [ "$(came "${O1}")" -ge 1 ]; }
until_true 120 "9: the other key's event reaches the same receiver" _theirs_came
[ "${HELD}" = false ] || pass "9: the other key's event reached the receiver"
waited() { [ "$(($(date +%s%3N) - purged_at))" -ge 60000 ]; }
until_true 70 "a minute has passed since the purge" waited
note "deliveries: $(hooks_log | jq -c --arg at "${purged_at}" '[.[] | {job: .job[-6:], path, ms_from_purge: (.at - ($at | tonumber))}]')"
equal "10: no attempt for a purged job begins after the purge answered" \
    "$(hooks_log | jq --arg at "${purged_at}" --arg a "${H1}" --arg b "${H2}" '[.[] | select((.job == $a or .job == $b) and .at > (($at | tonumber) + 1000))] | length')" 0
equal "10: and the queued one of the second job never began" "$(came "${H2}")" 0
note "webhook warnings: $(klog | grep -c 'could not be recorded' || true)"

# ==========================================================================
echo "== C: a flow with captures, purged while it ends =="
purge
expect 200 "0: the victim's finished work is cleared before C"
note "cleared: ${BODY}"
CAPTURES='{"type":"flow","level":2,"timeout_ms":90000,"actions":[{"action":"goto","url":"http://try-c.test/page/800"}'
for i in $(seq 1 16); do CAPTURES+=',{"action":"screenshot"}'; done
CAPTURES+=',{"action":"extract"}]}'
for round in 1 2; do
    purge
    submit "${V}" "captures ${round}" "${CAPTURES}"
    FC="${ID}"
    : > "${OUT}/flow-${round}"
    under=0 purges=0 end=$((SECONDS + 90))
    while [ "${SECONDS}" -lt "${end}" ]; do
        call GET "/v1/jobs/${FC}" '' "${V}"
        st="$(value '.state // empty')"
        case "${st}" in succeeded | partial | failed | cancelled) break ;; esac
        if [ "${STATUS}" = 404 ]; then break; fi
        purge
        purges=$((purges + 1))
        if [ "${STATUS}" != 200 ]; then echo "HTTP ${STATUS} ${BODY}" >> "${OUT}/flow-bad"; fi
        if [ "$(value '.requests')" != 0 ]; then
            echo "${st} ${BODY}" >> "${OUT}/flow-${round}"
            # `jobs` 0: the flow had not ended when this purge took its rows.
            if [ "$(value '.jobs')" = 0 ]; then under=$((under + $(value '.requests'))); fi
        fi
    done
    note "round ${round}: ${purges} purges; requests taken from the flow while it was not over: ${under}; $(head -n 6 "${OUT}/flow-${round}" | tr '\n' ' ')"
    if [ "${purges}" -lt 3 ]; then not_met "1: purges landed while the flow ran (round ${round})"; fi
    equal "1: no purge took a capture of the flow while it was not over (round ${round})" "${under}" 0
    call GET "/v1/jobs/${FC}" '' "${V}"
    if [ "${STATUS}" = 404 ]; then
        note "round ${round}: the last purge came after the flow's end and took it: its end is not read here"
    else
        ends "${V}" "${FC}" "the flow of captures, round ${round}" 200
        check "1: the flow purged under way succeeded (round ${round})" '.state == "succeeded"' "$(value '{state, items, error} | tostring')"
        call GET "/v1/jobs/${FC}/items" '' "${V}"
        check "1: every step that captured has its result (round ${round})" \
            '[.items[] | select(.request_id != null and .result == null)] | length == 0' \
            "$(value '{items: [.items[] | {seq, state, error, request_id: (.request_id != null), result: (.result != null)}]} | tostring')"
    fi
    equal "1: the flow's page was asked once (round ${round})" "$(seen c '^/page/800$')" "${round}"
done
[ ! -s "${OUT}/flow-bad" ] && pass "11: every purge of C was answered 200" || fail "11: every purge of C was answered 200" "$(head -n 8 "${OUT}/flow-bad")"
# A webhook attempt that was in flight at a purge has no row left to be written to: that one is known (10).
refused="$(klog | grep -i -E 'foreign key|violates' | grep -v 'webhook attempt could not be recorded' || true)"
if [ -z "${refused}" ]; then pass "19: no write was refused because a purge had deleted its row"; else
    fail "19: no write was refused because a purge had deleted its row" "$(cut -c 1-600 <<< "${refused}" | head -n 6)"
fi

# ==========================================================================
echo "== D: cancel, purge: nothing is left =="
purge
submit "${V}" cancel-batch "$(batch_json 0 /victim 'http://try-a.test/page/60?ms=12000' 'http://try-a.test/page/61?ms=12000' http://try-a.test/page/62)"
CB="${ID}"
submit "${V}" cancel-crawl "$(crawl_json 3 /victim 'http://try-b.test/page/70?ms=12000')"
CC="${ID}"
submit "${V}" cancel-flow "$(flow_json http://try-c.test/page/80 'http://try-c.test/form?sent=12000' PurgeD /victim)"
CF="${ID}"
vfetch "${V}" "http://try-d.test/page/540" 0 '"include":["raw"],"cache_ttl_s":600'
until_true 90 "the batch's first page is under way" _seen a '^/page/60[?]'
until_true 90 "the crawl's seed is under way" _seen b '^/page/70[?]'
until_true 90 "the flow's form is sent" _posted c PurgeD
for one in "${CB}" "${CC}" "${CF}" "${P1}"; do
    call POST "/v1/jobs/${one}/cancel" '' "${V}"
    expect 200 "6: a job of the victim is cancelled"
done
for one in "${CB}" "${CC}" "${CF}" "${P1}"; do ends "${V}" "${one}" "a cancelled job" 90; done
keep_hashes
snapshot "true"
note "0: before the last purge: $(left_of_snapshot)"
equal "0: there is something to delete" "$([ -n "$(left_of_snapshot)" ] && echo yes)" yes
asked_before="$(for h in a b c d; do log_of "${h}" | jq length; done | tr '\n' ' ')"
purge
expect 200 "6: the last purge"
note "6: ${BODY}"
equal "6: no row of any job or request of the key is left" "$(left_of_snapshot)" ''
equal "6: no job, request or cache entry names the key" \
    "$(sql "SELECT (SELECT count(*) FROM jobs WHERE api_key_id = '${VID}'), (SELECT count(*) FROM requests WHERE api_key_id = '${VID}'), (SELECT count(*) FROM response_cache WHERE api_key_id = '${VID}')")" '0|0|0'
equal "6: its session stays" "$(sql "SELECT count(*) FROM sessions WHERE api_key_id = '${VID}'")" 1
equal "6: and the purges are on the audit trail" "$([ "$(sql "SELECT count(*) FROM audit_events WHERE action = 'admin.data.purge'")" -ge 4 ] && echo yes)" yes
call GET /v1/jobs '' "${V}"
check "6: the key's list is empty" '.jobs == []'
after="$(date +%s)"
quiet() { [ "$(($(date +%s) - after))" -ge 30 ]; }
until_true 40 "half a minute has passed since the last purge" quiet
equal "8: no site was asked anything after the purge of the cancelled jobs" "$(for h in a b c d; do log_of "${h}" | jq length; done | tr '\n' ' ')" "${asked_before}"
equal "8: the flow's form came once" "$(posts c PurgeD)" 1
call GET "/v1/jobs/${O1}" '' "$(client)"
check "9: the other key's job is still there" '.state == "succeeded"' "$(value '{state} | tostring')"

# ==========================================================================
echo "== E: the files on disk =="
mount="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/var/lib/kage/artifacts"}}{{.Source}}{{end}}{{end}}' "$(_container kage)")"
theirs_hashes="$(sql "SELECT DISTINCT content_hash FROM artifacts" | sort -u)"
unshared="$(sort -u "${OUT}/victim-hashes" | sed '/^$/d' | comm -23 - <(echo "${theirs_hashes}"))"
shared="$(sort -u "${OUT}/victim-hashes" | sed '/^$/d' | comm -12 - <(echo "${theirs_hashes}"))"
files_of() { local h n=0; for h in $1; do n=$((n + $(sudo find "${mount}" -type f -name "${h}*" 2> /dev/null | wc -l))); done; echo "${n}"; }
note "stored bodies of the victim alone: $(wc -w <<< "${unshared}"), shared with the other key: $(wc -w <<< "${shared}")"
if [ -z "${mount}" ] || [ "$(wc -w <<< "${unshared}")" -lt 3 ] || [ "$(wc -w <<< "${shared}")" -lt 1 ]; then
    not_met "7: files of the victim alone and a shared one to look at"
else
    # The last purge was more than 30 s ago: ten sweeps of 3 s.
    left="$(files_of "${unshared}")"
    equal "7: the files of the deleted artifacts are gone after the next sweeps (api.md: with the next sweep)" "${left}" 0
    if [ "${left}" != 0 ]; then
        for h in ${unshared} ${shared}; do sudo find "${mount}" -type f -name "${h}*" -exec touch -d '3 hours ago' {} +; done
        none_left() { [ "$(files_of "${unshared}")" = 0 ]; }
        until_true 40 "7: files that are three hours old are swept" none_left
        note "7: after ageing the files: $(files_of "${unshared}") left of the victim's alone"
        equal "7: an hour-old file of a deleted artifact does go" "$(files_of "${unshared}")" 0
    fi
    equal "7: the file both keys name stays" "$([ "$(files_of "${shared}")" -ge 1 ] && echo yes)" yes
    call GET "/v1/artifacts/${THEIR_A}" '' "$(client)"
    expect 200 "9: and the other key still reads it"
fi

# ==========================================================================
echo "== F: a day's retention =="
mk() { submit "$(client)" "$1" "$2"; }
mk old "$(batch_json 0 '' http://try-a.test/page/900 http://try-a.test/page/901)"
J_OLD="${ID}"
mk mid "$(batch_json 0 '' http://try-a.test/page/910)"
J_MID="${ID}"
mk new "$(batch_json 0 '' http://try-a.test/page/920)"
J_NEW="${ID}"
ends "$(client)" "${J_OLD}" "old" 60
ends "$(client)" "${J_MID}" "mid" 60
ends "$(client)" "${J_NEW}" "new" 60
vfetch "$(client)" "http://try-a.test/page/930" 0 '"include":["raw"]'
F_OLD="$(value '.id // empty')" F_OLD_A="$(value '.artifacts.raw_body // empty')"
vfetch "$(client)" "http://try-a.test/page/931" 0 '"include":["raw"]'
F_NEW="$(value '.id // empty')"
mk paused "$(batch_json 1 '' http://try-a.test/page/940 http://page-e.test:8091/wait2)"
J_PAUSED="${ID}"
until_true 90 "F: a job is paused" _state_is "${J_PAUSED}" paused
mk running "$(batch_json 0 '' 'http://try-b.test/page/950?ms=40000')"
J_RUN="${ID}"
until_true 60 "F: a job is running" _seen b '^/page/950'

# age <job> <hours the job's own times go back> <hours its pages go back>
age_pages() { # <job> <hours>
    sql "UPDATE requests SET created_at = created_at - interval '$2 hours', finished_at = finished_at - interval '$2 hours' WHERE job_id = '$1';
         UPDATE results SET created_at = created_at - interval '$2 hours' WHERE request_id IN (SELECT id FROM requests WHERE job_id = '$1');
         UPDATE artifacts SET created_at = created_at - interval '$2 hours', expires_at = expires_at - interval '$2 hours' WHERE request_id IN (SELECT id FROM requests WHERE job_id = '$1')" > /dev/null
}
# First only when they were made, so that nothing is due yet and a cursor can be taken.
sql "UPDATE jobs SET created_at = created_at - interval '72 hours', started_at = started_at - interval '72 hours' WHERE id = '${J_PAUSED}';
     UPDATE jobs SET created_at = created_at - interval '48 hours', started_at = started_at - interval '48 hours' WHERE id = '${J_OLD}'" > /dev/null
call GET "/v1/jobs?limit=200" '' "$(client)"
place="$(value "[.jobs[].id] | index(\"${J_OLD}\") + 1")"
call GET "/v1/jobs?limit=${place}" '' "$(client)"
CURSOR="$(value '.next_cursor // empty')"
must equal "12: a cursor that names the old job" "$([ "$(value '.jobs[-1].id')" = "${J_OLD}" ] && [ -n "${CURSOR}" ] && echo yes)" yes
paths=()
while read -r line; do paths+=("${line}"); done < <(read_paths "$(client)" "${J_OLD}"; read_paths "$(client)" "${J_MID}"; read_paths "$(client)" "${J_PAUSED}")
call GET "/v1/jobs/${J_OLD}/items" '' "$(client)"
OLD_REQ="$(value '.items[0].request_id')" OLD_ART="$(value '.items[0].result.artifacts.raw_body')"
call GET "/v1/jobs/${J_MID}/items" '' "$(client)"
MID_REQ="$(value '.items[0].request_id')" MID_ART="$(value '.items[0].result.artifacts.raw_body')"
call GET "/v1/artifacts/${MID_ART}" '' "$(client)"
expect 200 "0: the artifact of the job that ran long is there before time moves"
call GET "/v1/results/${F_OLD}" '' "$(client)"
expect 200 "0: and the fetch that will be old"
paths+=("/v1/results/${F_OLD}" "/v1/artifacts/${F_OLD_A}" "/v1/jobs?limit=2" "/v1/jobs?limit=3&cursor=${CURSOR}" "/v1/jobs/${J_RUN}" "/v1/jobs/${J_RUN}/items")
reader F "$(client)" "${paths[@]}"
sleep 2

# Paused: everything two days old. Old: it ended two days ago. Mid: its pages are 25 h old, its end 23 h.
age_pages "${J_PAUSED}" 48
age_pages "${J_MID}" 25
sql "UPDATE jobs SET created_at = created_at - interval '25 hours', started_at = started_at - interval '25 hours', finished_at = finished_at - interval '23 hours' WHERE id = '${J_MID}'" > /dev/null
sql "UPDATE requests SET created_at = created_at - interval '48 hours', finished_at = finished_at - interval '48 hours' WHERE id = '${F_OLD}';
     UPDATE results SET created_at = created_at - interval '48 hours' WHERE request_id = '${F_OLD}';
     UPDATE artifacts SET created_at = created_at - interval '48 hours', expires_at = expires_at - interval '48 hours' WHERE request_id = '${F_OLD}'" > /dev/null
age_pages "${J_OLD}" 48
sql "UPDATE jobs SET finished_at = finished_at - interval '48 hours' WHERE id = '${J_OLD}'" > /dev/null
gone() { [ "$(sql "SELECT (SELECT count(*) FROM jobs WHERE id = '${J_OLD}') + (SELECT count(*) FROM requests WHERE id = '${F_OLD}')")" = 0 ]; }
until_true 60 "13, 14: the sweep has taken what is past the day" gone
sleep 8
call GET "/v1/jobs/${J_OLD}" '' "$(client)"
problem 404 job_not_found "13: the job that ended two days ago is gone"
call GET "/v1/results/${OLD_REQ}" '' "$(client)"
problem 404 result_not_found "13: with its results"
call GET "/v1/artifacts/${OLD_ART}" '' "$(client)"
problem 404 artifact_not_found "13: and artifacts"
equal "13: no row of it is left" "$(sql "SELECT (SELECT count(*) FROM job_items WHERE job_id = '${J_OLD}'), (SELECT count(*) FROM requests WHERE job_id = '${J_OLD}'), (SELECT count(*) FROM artifacts WHERE request_id = '${OLD_REQ}')")" '0|0|0'
call GET "/v1/jobs/${J_NEW}" '' "$(client)"
expect 200 "13: the job that ended now stays"
call GET "/v1/jobs/${J_MID}" '' "$(client)"
expect 200 "13: the job that ended 23 hours ago stays"
call GET "/v1/results/${MID_REQ}" '' "$(client)"
expect 200 "13: with its result"
call GET "/v1/artifacts/${MID_ART}" '' "$(client)"
expect 200 "15: and its artifact, for as long as the job (S 5397, api.md: a job's artifacts go with the job)"
note "15: the result names artifacts: $(call GET "/v1/results/${MID_REQ}" '' "$(client)"; value '.artifacts | tostring')"
call GET "/v1/jobs/${J_PAUSED}" '' "$(client)"
check "13: the paused job made three days ago stays, paused" '.state == "paused" and .items.succeeded == 1 and .items.pending == 1' "$(value '{state, items} | tostring')"
call GET "/v1/jobs/${J_PAUSED}/items" '' "$(client)"
check "13: with the result of its read page" '.items[0].result != null' "$(value '{items: [.items[] | {state, result: (.result != null)}]} | tostring')"
note "15: the paused job's artifact: $(a="$(value '.items[0].result.artifacts.raw_body')"; call GET "/v1/artifacts/${a}" '' "$(client)"; echo "HTTP ${STATUS}")"
call GET "/v1/results/${F_OLD}" '' "$(client)"
problem 404 result_not_found "14: the fetch of two days ago is gone"
call GET "/v1/results/${F_NEW}" '' "$(client)"
expect 200 "14: the fetch of now stays"
call GET "/v1/jobs?limit=3&cursor=${CURSOR}" '' "$(client)"
expect 200 "12: the cursor of the deleted job is answered"
check "12: and goes on with what is older" "[.jobs[].id] | index(\"${J_PAUSED}\") != null" "$(value '{jobs: [.jobs[].id]} | tostring')"
ends "$(client)" "${J_RUN}" "the job that ran through the sweep" 90
check "13: the job that ran through the sweeps succeeded" '.state == "succeeded"' "$(value '{state, items} | tostring')"
read_end F "retention"
call POST "/v1/jobs/${J_PAUSED}/cancel" '' "$(client)"
ends "$(client)" "${J_PAUSED}" "the paused job" 60

# ==========================================================================
echo "== the end =="
equal "19: the server is healthy and was not started again" "$(healthy kage && restarts kage)" 0
equal "nobody was asked for /robots.txt" "$(for h in a b c d; do seen "${h}" '^/robots.txt'; done | tr '\n' ' ')" '0 0 0 0 '
note "sweep and ERROR lines: $(klog | grep -c 'past their retention' || true) sweeps that deleted"
klog | grep -E '"level":"(ERROR|WARN)"' | cut -c 1-400 | sort -u -t: -k 4 | head -n 15 | sed 's/^/     | /'
books 120
finish
