#!/usr/bin/env bash
# try: Postgres away for two minutes under a waiting fetch, a batch and a flow that has clicked, with new requests coming in
# limit: 20m
#
# A flow that has followed a link, a synchronous fetch and a batch are under way
# when the database is stopped for 120 s. A server cut off from its database
# stops for its lock (exit 75) and Compose starts it again; nobody else does
# anything. The numbers are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

# The product's lease; the end-to-end world has 10 s.
up KAGE__JOBS__LEASE=1m || exit 3

KAGE_ID="$(_container kage)"
RESTARTS="$(restarts kage)"
HOOK="\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}"

# <path> <delay in ms> [more html]
says() { page "{\"path\":\"$1\",\"body\":\"<h1>A page</h1><p>A page with some words to read, and a few more.</p>${3:-}\",\"delay_ms\":$2}"; }
says /flow-start 0 '<p><a id=\"go\" href=\"/after-click\">Read on</a></p>'
says /after-click 90000 '<p id=\"done\">Done, with a few words more.</p>'
says /sync 18000
for n in 1 2 3 4; do says "/b-${n}" 8000; done
says /after-chromium 0
says /after-firefox 0

# <prefix>: how often the sites were asked for paths that begin so.
asked_like() { pages_seen | jq --arg p "$1" '[.[] | select(.url | startswith($p))] | length'; }

echo "==> under way: a flow that has clicked"
job "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":240000,${HOOK},\"actions\":[{\"action\":\"goto\",\"url\":\"http://page-c.test:8091/flow-start\"},{\"action\":\"click\",\"selector\":\"#go\",\"timeout_ms\":120000},{\"action\":\"wait_for\",\"selector\":\"#done\",\"timeout_ms\":120000},{\"action\":\"extract\"}]}"
must expect 201 "the flow is taken"
J_FLOW="${JOB}"
clicked() { [ "$(asked /after-click)" -ge 1 ]; }
must until_true 120 "the flow has clicked: the page behind its link was asked for" clicked
FLOW_REQUEST="$(sql "SELECT id FROM requests WHERE job_id = '${J_FLOW}' AND acted_at IS NOT NULL")"
must equal "the flow is written down as having acted" "$([ -n "${FLOW_REQUEST}" ] && echo yes)" yes
note "the flow's request: ${FLOW_REQUEST}"

echo "==> under way: a synchronous fetch"
(
    CALL_LIMIT=300 fetch http://page-a.test:8091/sync 2
    printf '%s\n' "${HEADERS}" > "${OUT}/sync.headers"
    printf '%s' "${BODY}" | head -c 2000 > "${OUT}/sync.body"
    printf '%s %s %s\n' "${STATUS}" "$(date +%s)" "${TOOK}" > "${OUT}/sync.head"
) &
SYNC=$!
sync_asked() { [ "$(asked /sync)" -ge 1 ]; }
must until_true 90 "the site was asked for the fetch's page" sync_asked

echo "==> under way: a batch of 4 pages"
job "{\"type\":\"batch\",\"urls\":[\"http://page-b.test:8091/b-1\",\"http://page-d.test:8091/b-2\",\"http://page-e.test:8091/b-3\",\"http://page-f.test:8091/b-4\"],\"defaults\":{\"level\":2},${HOOK}}"
must expect 201 "the batch is taken"
J_BATCH="${JOB}"
batch_asked() { [ "$(asked_like /b-)" -ge 1 ]; }
must until_true 90 "a page of the batch is under way" batch_asked

# A stream, begun now: the daemon keeps too few old events to ask later.
docker events --filter "container=${KAGE_ID}" --filter event=die \
    --format '{{.Time}} {{index .Actor.Attributes "exitCode"}}' > "${OUT}/deaths.txt" 2>&1 &
EVENTS=$!
sleep 1

note "at the stop, items of the batch: $(sql "SELECT state, count(*) FROM job_items WHERE job_id = '${J_BATCH}' GROUP BY state" | tr '\n' ' ')"
[ ! -f "${OUT}/sync.head" ] || not_met "6. the synchronous fetch is still under way when the database stops"

echo "==> the database is stopped"
T0="$(date +%s)"
S0="${SECONDS}"
svc stop postgres > /dev/null 2>&1
note "stopped at $(date -u +%T)"
must equal "the database is stopped" "$(docker inspect --format '{{.State.Status}}' "$(_container postgres)")" exited

# Asked at once and together, so that the server is still there for all of them.
PROBES=()
# probe <name> <call's arguments ...>
probe() {
    local name="$1"
    shift
    (
        CALL_LIMIT=45 call "$@"
        printf '%s' "${BODY}" | head -c 800 > "${OUT}/probe-${name}.body"
        printf '%s %s %s %s\n' "${STATUS}" "$(value '.code // .status // "-"')" "${TOOK}" "$((SECONDS - S0))" > "${OUT}/probe-${name}"
    ) &
    PROBES+=($!)
}
probe fetch POST /v1/fetch '{"url":"http://page-d.test:8091/during-fetch","level":2}'
probe job POST /v1/jobs '{"type":"batch","urls":["http://page-d.test:8091/during-job"],"defaults":{"level":2}}'
probe read GET "/v1/jobs/${J_BATCH}"
probe result GET "/v1/results/${FLOW_REQUEST}"
probe healthz GET /healthz '' ''
probe readyz GET /readyz '' ''
wait "${PROBES[@]}"
for name in fetch job read result healthz readyz; do
    note "${name} while the database is away: status code took s-after-stop: $(cat "${OUT}/probe-${name}"); $(head -c 300 "${OUT}/probe-${name}.body")"
done
# <name>: the status and the code of a probe.
said() { cut -d ' ' -f 1,2 "${OUT}/probe-$1"; }
equal "1. a new fetch while the database is away" "$(said fetch)" "503 unavailable"
equal "2. a new job while the database is away" "$(said job)" "503 unavailable"
for name in read result; do
    case "$(said "${name}")" in
    "503 unavailable" | "408 request_timeout") pass "3. the GET (${name}) is 503 unavailable or 408 request_timeout" ;;
    *) fail "3. the GET (${name}) is 503 unavailable or 408 request_timeout" "got: $(said "${name}") $(cat "${OUT}/probe-${name}.body")" ;;
    esac
done
equal "4. /healthz while the database is away" "$(cut -d ' ' -f 1 "${OUT}/probe-healthz")" 200
equal "4. /readyz while the database is away" "$(cut -d ' ' -f 1 "${OUT}/probe-readyz")" 503
check "4. and it names the database" '.checks.database == false' "$(cat "${OUT}/probe-readyz.body")"

echo "==> new fetches go on until the 120 s are over"
: > "${OUT}/during.txt"
n=0
while [ $((SECONDS - S0)) -lt 120 ]; do
    n=$((n + 1))
    CALL_LIMIT=15 call POST /v1/fetch "{\"url\":\"http://page-d.test:8091/during-${n}\",\"level\":2}"
    echo "$((SECONDS - S0)) ${STATUS} $(value '.code // "-"')" >> "${OUT}/during.txt"
    # The two minutes are the outage that is tried.
    sleep 5
done
note "seconds after the stop, status, code:"
sed 's/^/     /' "${OUT}/during.txt"
equal "1. every one of them is 503 unavailable, or has no answer while the server is away" \
    "$(awk '!($2 == "000" || ($2 == "503" && $3 == "unavailable"))' "${OUT}/during.txt" | head -n 10 | tr '\n' ';')" ""

echo "==> 7. what became of the server meanwhile"
note "ends of the server's process (time, exit code), stop at ${T0}:"
sed 's/^/     /' "${OUT}/deaths.txt"
read -r DIED CODE < "${OUT}/deaths.txt" || true
if [ -z "${DIED:-}" ]; then
    fail "7. the server stops by itself while the database is away" "no end of its process in $((SECONDS - S0)) s"
else
    after=$((DIED - T0))
    equal "7. it stops with exit code 75" "${CODE}" 75
    equal "7. 30 to 80 s after the database stopped (${after} s)" "$([ "${after}" -ge 28 ] && [ "${after}" -le 80 ] && echo yes)" yes
    equal "7. the starts that failed after that exit 1" "$(tail -n +2 "${OUT}/deaths.txt" | awk '$2 != 1' | tr '\n' ';')" ""
fi
lock_said="$(klog kage | grep -c 'could not confirm')"
equal "7. it says that it could not confirm its lock" "$([ "${lock_said}" -ge 1 ] && echo yes)" yes
klog kage | grep -E "could not confirm|database's server lock" | head -n 8 | cut -c 1-400

echo "==> the database is started again; nothing else is done"
svc start postgres > /dev/null 2>&1
S1="${SECONDS}"
note "started at $(date -u +%T), $((S1 - S0)) s after the stop"
database_back() { [ "$(sql "SELECT 1")" = 1 ]; }
must until_true 90 "the database answers again" database_back
server_ready() { CALL_LIMIT=5 call GET /readyz '' ''; [ "${STATUS}" = 200 ]; }
until_true 180 "the server is ready again" server_ready
if [ "${HELD}" = true ]; then
    pass "8. the server serves again by itself, $((SECONDS - S1)) s after the database was started"
else
    fail "8. the server serves again by itself" "$(klog kage | tail -n 15 | cut -c 1-400)"
    finish
fi
equal "8. Compose had started it again" "$([ "$(restarts kage)" -gt "${RESTARTS}" ] && echo yes)" yes
note "restarts of kage: $(restarts kage) (before: ${RESTARTS})"

echo "==> 9. the batch"
job_end "${J_BATCH}" 420
note "$(head -c 600 <<< "${BODY}")"
check "9. the batch succeeded with all 4 pages" '.state == "succeeded" and .items.succeeded == 4'
note "items (seq|state|error|claims): $(sql "SELECT seq, state, coalesce(error, '-'), claims FROM job_items WHERE job_id = '${J_BATCH}' ORDER BY seq" | tr '\n' ' ')"
times="$(for n in 1 2 3 4; do echo "b-${n}:$(asked "/b-${n}")"; done | tr '\n' ' ')"
note "asked: ${times}"
equal "9. no page of the batch was asked for more than twice, and none never" "$(tr ' ' '\n' <<< "${times}" | grep -v -E '^(b-[1-4]:[12])?$' | tr '\n' ' ')" ""

echo "==> 10, 11. the flow"
job_end "${J_FLOW}" 300
note "$(head -c 600 <<< "${BODY}")"
check "11. the flow's job ended, not as succeeded" '.state == "failed" or .state == "partial"'
equal "10. the flow's first page was asked for once" "$(asked /flow-start)" 1
equal "10. the page it clicked to was asked for once" "$(asked /after-click)" 1
note "items (seq|state|error|outcome): $(sql "SELECT seq, state, coalesce(error, '-'), coalesce(outcome, '-') FROM job_items WHERE job_id = '${J_FLOW}' ORDER BY seq" | tr '\n' ' ')"
note "attempts of the flow: $(sql "SELECT n, outcome, coalesce(reason, '-'), is_final FROM attempts WHERE request_id = '${FLOW_REQUEST}' ORDER BY n" | tr '\n' ' ')"
call GET "/v1/results/${FLOW_REQUEST}"
note "the flow's result: HTTP ${STATUS} $(value '{state, outcome, reason}' | tr -d '\n')"
check "11. the flow's request ends with the reason flow_acted" '.reason == "flow_acted"'
# <job>: how many of its end's webhooks were taken.
ends() { hooks_seen | jq --arg id "$1" '[.[] | select(.body.job.id == $id and .answered == 204 and (.event == "job.completed" or .event == "job.failed"))] | length'; }
both_told() { [ "$(ends "${J_BATCH}")" -ge 1 ] && [ "$(ends "${J_FLOW}")" -ge 1 ]; }
until_true 90 "both jobs' webhooks came" both_told
equal "11. one webhook for the batch's end" "$(ends "${J_BATCH}")" 1
equal "11. one webhook for the flow's end" "$(ends "${J_FLOW}")" 1

echo "==> 6, 12. the caller who was waiting"
wait "${SYNC}"
read -r SYNC_STATUS SYNC_AT SYNC_TOOK < "${OUT}/sync.head"
SYNC_ID="$(sed -n 's/^[Xx]-[Rr]equest-[Ii][Dd]: *//p' "${OUT}/sync.headers" | head -n 1)"
note "answered ${SYNC_STATUS}, $((SYNC_AT - T0)) s after the stop, after ${SYNC_TOOK} s, X-Request-Id ${SYNC_ID:-none}: $(head -c 500 "${OUT}/sync.body")"
equal "6. the waiting fetch is answered 500 internal" "${SYNC_STATUS} $(jq --raw-output '.code // .outcome // "-"' "${OUT}/sync.body" 2> /dev/null)" "500 internal"
equal "6. and its page was asked for once" "$(asked /sync)" 1
note "its request (id|finished|outcome|result's reason): $(sql "SELECT r.id, r.finished_at IS NOT NULL, coalesce(r.outcome, '-'), coalesce(s.reason, '-') FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%/sync'" | tr '\n' ' ')"
if [ -n "${SYNC_ID}" ]; then
    call GET "/v1/results/${SYNC_ID}"
    note "GET its result: HTTP ${STATUS} $(head -c 500 <<< "${BODY}")"
    case "${STATUS}" in
    200 | 404) pass "12. its result no longer says that it runs (HTTP ${STATUS})" ;;
    *) fail "12. its result no longer says that it runs" "got: HTTP ${STATUS} ${BODY:0:600}"$'\n'"the server that ran it is gone" ;;
    esac
else
    not_met "12. the waiting fetch had an X-Request-Id to ask for"
fi

echo "==> 5. what the refused requests left"
equal "5. no request is stored for a refused fetch or job" "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/during-%'")" 0
equal "5. no job is stored for the refused one" "$(sql "SELECT count(*) FROM jobs WHERE spec::text LIKE '%/during-%'")" 0
equal "5. and no site was asked for their pages" "$(asked_like /during-)" 0

echo "==> 13, 14. afterwards"
for engine in chromium firefox; do
    fetch "${PAGES}/after-${engine}" 2 "\"persona\":{\"engines\":[\"${engine}\"]}"
    note "${engine}: HTTP ${STATUS}, $(value '.attempts | length') attempts, $(value '.code // .outcome') $(value '.reason // ""')"
    check "13. a fetch with ${engine} reads its page" '.outcome == "ok"'
done
CALL_LIMIT=10 call GET /readyz '' ''
expect 200 "13. /readyz afterwards"
note "personas ready: $(cli persona list --json | jq '[.personas[] | select(.ready)] | length') of 3"
equal "14. the server did not panic" "$(klog kage | grep -c 'panicked')" 0
kill "${EVENTS}" 2> /dev/null
finish
