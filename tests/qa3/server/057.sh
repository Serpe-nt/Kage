#!/usr/bin/env bash
# try: a key's life while its work runs: what a flow with captures costs of its daily budget, hang-ups, rotation, disabling, the trail
# limit: 45m
# Takes about 15 minutes; more only when it starts in the last 20 minutes of a UTC day.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${SEED:-$(date +%s)}"
RANDOM="${SEED}"
echo "seed ${SEED}"

# The day of a budget is the UTC day: a run that crosses midnight counts anew.
left() { echo $((86400 - $(date -u +%s) % 86400)); }
if [ "$(left)" -lt 1200 ]; then
    note "midnight UTC is $(left) s away: waiting for the new day"
    sleep $(($(left) + 30))
fi

up || exit 3
ready 240
for s in a b c d e f; do serve "try-${s}.test" "${HERE}/site.mjs" || exit 3; done
log_of() { get "http://$1.test/__log"; }
# seen <site letter> <regex on the url>: how often the site was asked.
seen() { log_of "try-$1" | jq --arg re "$2" '[.[] | select(.url | test($re))] | length'; }

SECRETS=()
# mk <name> <scopes, json> [more members]: a key by the admin API; leaves KID
# and KT. Its token is never printed.
mk() {
    call POST /v1/admin/keys "{\"name\":\"$1\",\"scopes\":$2,\"requests_per_minute\":6000${3:+,$3}}" "$(admin)"
    KID="$(value '.key.id // empty')" KT="$(value '.token // empty')" BODY=''
    [ -n "${KT}" ] || note "no key $1: HTTP ${STATUS}"
    SECRETS+=("${KT#kage_*_}")
}
# rows <key id>: the key's requests the store counts for a day (S 4450, 5741).
rows() { sql "SELECT count(*) FROM requests r WHERE r.api_key_id='$1' AND NOT EXISTS (SELECT 1 FROM results s WHERE s.request_id=r.id AND s.cached)"; }
N=0
# probe <token> <most>: level 0 fetches of new pages until one is not served;
# leaves PROBED (how many were) and the last answer.
probe() {
    PROBED=0
    while [ "${PROBED}" -lt "$2" ]; do
        N=$((N + 1))
        call POST /v1/fetch "{\"url\":\"http://try-d.test/page/$((1000 + N))\",\"level\":0}" "$1"
        [ "${STATUS}" = 200 ] || break
        PROBED=$((PROBED + 1))
    done
}
spent_out() { [ "${STATUS}" = 429 ] && [ "$(value .code)" = budget_exhausted ]; }
retry_after() { sed -n 's/^[Rr]etry-[Aa]fter: *//p' <<< "${HEADERS}" | head -n 1; }
job_state() { sql "SELECT state FROM jobs WHERE id='$1'"; }
job_over() { [ -n "$(sql "SELECT 1 FROM jobs WHERE id='$1' AND finished_at IS NOT NULL")" ]; }
job_paused() { [ "$(job_state "$1")" = paused ]; }

# ==========================================================================
echo "==> part 1: what a flow with three captures costs of the key's budget"
BUDGET=12

mk control '["fetch"]' '"daily_page_budget":5'
probe "${KT}" 9
CONTROL_KID="${KID}"
if [ "${PROBED}" = 5 ] && spent_out; then
    pass "control: the meter counts: a budget of 5 serves 5 fetches and refuses the sixth"
else
    fail "control: the meter counts" "served ${PROBED}, then HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
fi
equal "control: the store has one row for each" "$(rows "${CONTROL_KID}")" 5

FLOW='{"type":"flow","level":2,"actions":[
 {"action":"goto","url":"http://try-a.test/page/1"},{"action":"extract"},
 {"action":"goto","url":"http://try-b.test/page/1"},{"action":"screenshot"},
 {"action":"goto","url":"http://try-c.test/page/1"},{"action":"extract"}]}'
declare -A TOK ID FJOB COST
for who in use restart idle; do
    mk "flow-${who}" '["fetch","jobs"]' "\"daily_page_budget\":${BUDGET}"
    TOK[$who]="${KT}" ID[$who]="${KID}"
    probe "${KT}" 1
    [ "${PROBED}" = 1 ] || note "the first fetch of ${who}: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
    call POST /v1/jobs "${FLOW}" "${KT}"
    FJOB[$who]="$(value '.id // empty')"
    [ -n "${FJOB[$who]}" ] || note "no flow for ${who}: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
done
# The key "in use" asks for its job once a second; the two others stay quiet.
flows_over() {
    call GET "/v1/jobs/${FJOB[use]}" '' "${TOK[use]}"
    job_over "${FJOB[use]}" && job_over "${FJOB[restart]}" && job_over "${FJOB[idle]}"
}
until_true 240 "the three flows are over" flows_over
FLOWS_OVER="${SECONDS}"
for who in use restart idle; do
    equal "phase: the flow of ${who} succeeded" "$(job_state "${FJOB[$who]}")" succeeded
    equal "phase: the flow of ${who} has 3 captures and its final page as results" \
        "$(sql "SELECT count(DISTINCT request_id) FROM job_items WHERE job_id='${FJOB[$who]}' AND request_id IS NOT NULL")" 4
    note "rows of the store for ${who} after its flow (1 fetch before it): $(rows "${ID[$who]}")"
done
equal "10: each of the three sites was opened once by each flow" "$(seen a '^/page/1$') $(seen b '^/page/1$') $(seen c '^/page/1$')" "3 3 3"
sql "SELECT url, CASE WHEN job_id IS NULL THEN 'fetch' ELSE 'job' END, created_at, outcome FROM requests WHERE api_key_id='${ID[use]}' ORDER BY created_at"

# cost <state>: the probes of a key tell what its flow cost: budget - 1 fetch
# before the flow - what was still served.
cost() {
    local who="$1"
    probe "${TOK[$who]}" $((BUDGET + 2))
    if spent_out; then
        COST[$who]=$((BUDGET - 1 - PROBED))
        note "COST ${who}: ${COST[$who]} page(s) (budget ${BUDGET}, 1 fetch before the flow, ${PROBED} served after it)"
    else
        COST[$who]='?'
        not_met "the meter of ${who}: served ${PROBED}, then HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
    fi
}
echo "--- while the key is in use"
cost use
echo "--- after the key was idle (no call of its own for over two minutes)"
while [ $((SECONDS - FLOWS_OVER)) -lt 145 ]; do sleep 2; done
cost idle
echo "--- after a restart of the server"
svc restart kage > /dev/null 2>&1
ready 240
cost restart
echo "COST OF ONE FLOW WITH THREE CAPTURES: in use=${COST[use]:-?} idle=${COST[idle]:-?} restarted=${COST[restart]:-?}"
equal "1: a flow costs the same in use, after idling and after a restart" "${COST[use]:-?} ${COST[idle]:-?} ${COST[restart]:-?}" \
    "${COST[use]:-?} ${COST[use]:-?} ${COST[use]:-?}"
equal "2, 10: a flow of three sites costs one page while the key is in use" "${COST[use]:-?}" 1
equal "2: and one page after the key was idle" "${COST[idle]:-?}" 1
equal "2: and one page after a restart" "${COST[restart]:-?}" 1
for who in use idle restart; do
    stored="$(rows "${ID[$who]}")"
    equal "3: the day's count of the store for ${who} is within the budget of ${BUDGET} (it is ${stored})" "$([ "${stored}" -le "${BUDGET}" ] && echo yes)" yes
done
probe "${TOK[use]}" 3
equal "3: a key that was used up stays used up after the restart" "${PROBED}" 0

# ==========================================================================
echo "==> part 2: a batch of 10 on a budget of 5"
mk batch '["fetch","jobs"]' '"daily_page_budget":5'
BT="${KT}" BID="${KID}"
urls="$(for i in $(seq 1 10); do printf '"http://try-e.test/page/%s",' "${i}"; done)"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[${urls%,}],\"defaults\":{\"level\":0}}" "${BT}"
expect 201 "4: the batch is accepted"
BJOB="$(value '.id // empty')"
until_true 90 "the batch is paused" job_paused "${BJOB}"
sleep 5
call GET "/v1/jobs/${BJOB}" '' "${BT}"
BATCH_VIEW="${BODY}"
note "batch: $(jq -c '{state, paused, items, deadline}' <<< "${BODY}")"
check "4: it is paused for the budget" '.state == "paused" and .paused.reason == "budget_exhausted"'
check "4: 5 items succeeded and 5 wait" '.items.succeeded == 5 and .items.pending == 5 and .items.failed == 0'
equal "4: the site was asked for 5 pages" "$(seen e '^/page/')" 5
equal "4: each page once" "$(log_of try-e | jq '[.[].url | select(startswith("/page/"))] | unique | length')" 5
equal "4: and the store counts 5" "$(rows "${BID}")" 5
midnight=$((($(date -u +%s) / 86400 + 1) * 86400))
until_at="$(value '.paused.until // empty' "${BATCH_VIEW}")"
off=$(($(date -u -d "${until_at:-1970-01-01T00:00:00Z}" +%s) - midnight))
equal "5: the job waits for the next midnight UTC (until ${until_at}, off by ${off} s)" "$([ "${off#-}" -le 5 ] && echo yes)" yes
call POST /v1/fetch '{"url":"http://try-d.test/page/2","level":0}' "${BT}"
problem 429 budget_exhausted "6: a fetch of the spent key is refused"
ra="$(retry_after)" to="$(left)"
equal "6: Retry-After (${ra}) is the time to midnight (${to} s)" "$([ -n "${ra}" ] && [ $((ra - to)) -le 10 ] && [ $((to - ra)) -le 10 ] && echo yes)" yes
skip "9: going on after midnight: the bench cannot move the clock"

echo "==> a restart with a deadline of 150 s for the jobs from now on"
setting KAGE__JOBS__MAX_AGE=150s
recreate kage > /dev/null 2>&1
ready 240
sleep 5
equal "4: the paused batch stays paused over a restart" "$(job_state "${BJOB}")" paused
equal "4: and asks nothing more" "$(seen e '^/page/')" 5
call POST "/v1/jobs/${BJOB}/cancel" '' "${BT}"
note "the batch is cancelled, so that the books can close: HTTP ${STATUS}"

# ==========================================================================
echo "==> part 3: a batch of a spent key and a crawl of 10 on a budget of 5, to their deadline"
call POST /v1/jobs '{"type":"batch","urls":["http://try-e.test/page/11","http://try-e.test/page/12"],"defaults":{"level":0}}' "${BT}"
expect 201 "8: a batch of the spent key is accepted"
SJOB="$(value '.id // empty')"
mk crawl '["jobs","crawl"]' '"daily_page_budget":5'
CT="${KT}" CRID="${KID}"
call POST /v1/jobs '{"type":"crawl","seeds":["http://try-f.test/"],"max_pages":10,"max_depth":20,"use_sitemaps":false,"defaults":{"level":0}}' "${CT}"
expect 201 "7: the crawl is accepted"
CJOB="$(value '.id // empty')"
CRAWL_FROM="${SECONDS}"
until_true 90 "the crawl is paused" job_paused "${CJOB}"
call GET "/v1/jobs/${CJOB}" '' "${CT}"
note "crawl: $(jq -c '{state, paused, items, deadline, crawl}' <<< "${BODY}")"
check "7: it is paused for the budget" '.state == "paused" and .paused.reason == "budget_exhausted"'
equal "7: 5 pages of the site were asked for" "$(seen f '.')" 5

# ==========================================================================
echo "==> part 4: 100 clients that hang up, on a key with 4 requests in flight"
mk hangup '["fetch"]' '"daily_page_budget":130,"max_concurrent":4'
HT="${KT}" HID="${KID}"
gone="$(mktemp --directory)"
i=0
for wave in $(seq 1 25); do
    for j in 1 2 3 4; do
        i=$((i + 1))
        level=0
        if [ $((RANDOM % 4)) -eq 0 ]; then level=2; fi
        t="$((RANDOM % 2)).$((3 + RANDOM % 6))"
        (
            CALL_LIMIT="${t}" call POST /v1/fetch "{\"url\":\"http://try-d.test/page/${i}?ms=3000\",\"level\":${level}}" "${HT}"
            echo "${STATUS} $(value .code) level=${level} after=${t}" > "${gone}/${i}"
        ) &
    done
    wait
    sleep 0.3
done
HUNG="$(cat "${gone}"/* | grep -c '^000')"
LIMITED="$(cat "${gone}"/* | grep -c concurrency_limited)"
note "of 100: ${HUNG} hung up, ${LIMITED} refused concurrency_limited; answers: $(cut -d' ' -f1,2 "${gone}"/* | sort | uniq -c | tr '\n' ';')"
note "the site was asked $(seen d '\?ms=3000') times by them"
if [ "${HUNG}" -ge 90 ] && [ "$(seen d '\?ms=3000')" -ge 1 ]; then pass "phase: clients hung up while their pages were asked for"; else not_met "phase: clients hung up (${HUNG})"; fi
equal "11: no wave was refused for the permits of the one before" "${LIMITED}" 0
# The key stays in use meanwhile, so that its day's count stays the one in memory.
nothing_open() {
    call GET /v1/policies/domains/try-d.test '' "${HT}"
    [ "$(sql "SELECT count(*) FROM requests WHERE api_key_id='${HID}' AND finished_at IS NULL")" = 0 ]
}
until_true 90 "what the hung-up clients left is over" nothing_open
for j in 1 2 3 4; do
    (
        call POST /v1/fetch "{\"url\":\"http://try-d.test/page/$((500 + j))?ms=8000\",\"level\":0}" "${HT}"
        echo "${STATUS}" > "${gone}/after-${j}"
    ) &
done
four_under_way() { [ "$(seen d '^/page/50[1-4]')" -ge 4 ]; }
until_true 30 "four requests are at the site at once" four_under_way
call POST /v1/fetch '{"url":"http://try-d.test/page/505","level":0}' "${HT}"
problem 429 concurrency_limited "12: a fifth beside them is refused"
equal "12: with a Retry-After" "$([ -n "$(retry_after)" ] && echo yes)" yes
wait
equal "12: after 100 hang-ups all four permits are there" "$(cat "${gone}"/after-* | tr '\n' ' ')" "200 200 200 200 "
stored="$(rows "${HID}")"
probe "${HT}" 135
if spent_out; then
    equal "13: the key is still served its budget less its ${stored} stored requests" "${PROBED}" "$((130 - stored))"
else
    not_met "13: the meter: served ${PROBED}, then HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
fi

echo "==> the deadlines"
while [ $((SECONDS - CRAWL_FROM)) -lt 150 ]; do sleep 2; done
until_true 90 "the crawl ended at its deadline" job_over "${CJOB}"
call GET "/v1/jobs/${CJOB}" '' "${CT}"
note "crawl: $(jq -c '{state, error, items}' <<< "${BODY}")"
check "8: partial, expired: waiting" '.state == "partial" and .error == "expired: waiting" and .items.succeeded == 5'
call GET "/v1/jobs/${CJOB}/items?limit=50" '' "${CT}"
note "crawl items: $(jq -c '[.items[] | [.url, .state, .error]]' <<< "${BODY}")"
check "8: no item of the crawl failed for anything but the budget" '[.items[] | select(.state == "failed")] | all(.[]; .error == "expired: budget_exhausted")'
until_true 90 "the spent key's batch ended at its deadline" job_over "${SJOB}"
call GET "/v1/jobs/${SJOB}/items?limit=50" '' "${BT}"
note "the spent key's batch: $(job_state "${SJOB}") $(jq -c '[.items[] | [.state, .error]]' <<< "${BODY}")"
check "8: its two items expired for the budget" '[.items[] | [.state, .error]] == [["failed","expired: budget_exhausted"],["failed","expired: budget_exhausted"]]'
equal "8: it failed, and asked the site for nothing" "$(job_state "${SJOB}") $(seen e '^/page/1[12]$')" "failed 0"
equal "7: and no page more was asked for" "$(seen f '.')" 5
equal "7: the store counts 5" "$(rows "${CRID}")" 5
equal "7: no form was sent" "$(get http://try-f.test/__forms)" 0

# ==========================================================================
echo "==> part 5: the key is rotated while its batch and a fetch run"
mk rotate '["fetch","jobs"]' '"daily_page_budget":12'
OLD_T="${KT}" RID="${KID}"
call POST /v1/jobs '{"type":"batch","urls":["http://try-b.test/page/31?ms=4000","http://try-b.test/page/32?ms=4000","http://try-b.test/page/33?ms=4000","http://try-b.test/page/34?ms=4000"],"defaults":{"level":2}}' "${OLD_T}"
RJOB="$(value '.id // empty')"
[ -n "${RJOB}" ] || note "no batch: HTTP ${STATUS} ${BODY}"
first_page() { [ "$(seen b '^/page/31')" -ge 1 ]; }
until_true 90 "the batch's first page is under way" first_page
(
    call POST /v1/fetch '{"url":"http://try-d.test/page/900?ms=10000","level":0}' "${OLD_T}"
    echo "${STATUS} $(value .outcome)" > "${gone}/held"
) &
held_under_way() { [ "$(seen d '^/page/900')" -ge 1 ]; }
until_true 30 "a fetch of the old token is under way" held_under_way
call POST "/v1/admin/keys/${RID}/rotate" '' "$(admin)"
NEW_T="$(value '.token // empty')" BODY=''
SECRETS+=("${NEW_T#kage_*_}")
equal "15: the rotation is answered 200 with a token" "${STATUS} $([ -n "${NEW_T}" ] && echo token)" "200 token"
at_rotation="$(seen b '^/page/3[1-4]')"
call GET "/v1/jobs/${RJOB}" '' "${OLD_T}"
problem 401 invalid_key "15: the old token is dead at once"
call GET "/v1/jobs/${RJOB}" '' "${NEW_T}"
expect 200 "15: the new token reads the job"
if [ "${at_rotation}" -lt 4 ] && ! job_over "${RJOB}"; then pass "phase: the batch had pages to read at the rotation (${at_rotation} of 4 asked)"; else not_met "phase: the batch was over at the rotation"; fi
wait
equal "16: the fetch that was under way is answered to its caller" "$(cat "${gone}/held")" "200 ok"
until_true 150 "the rotated key's batch is over" job_over "${RJOB}"
equal "15: it succeeded" "$(job_state "${RJOB}")" succeeded
equal "15: each page asked once" "$(log_of try-b | jq -c '[.[].url | select(test("^/page/3[1-4]"))] | [length, (unique | length)]')" "[4,4]"
probe "${NEW_T}" 14
if spent_out; then
    equal "17: 12 less 4 of the batch and 1 fetch are left to the new token" "${PROBED}" 7
else
    not_met "17: the meter: served ${PROBED}, then HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
fi

# ==========================================================================
echo "==> part 6: the key is disabled while its batch runs"
mk reader '["admin","fetch","jobs"]'
READER="${KT}"
mk disable '["fetch","jobs"]'
DT="${KT}" DID="${KID}"
call POST /v1/jobs '{"type":"batch","urls":["http://try-c.test/page/41?ms=4000","http://try-c.test/page/42?ms=4000","http://try-c.test/page/43?ms=4000","http://try-c.test/page/44?ms=4000"],"defaults":{"level":2}}' "${DT}"
DJOB="$(value '.id // empty')"
[ -n "${DJOB}" ] || note "no batch: HTTP ${STATUS} ${BODY}"
first_of_disabled() { [ "$(seen c '^/page/41')" -ge 1 ]; }
until_true 90 "the batch's first page is under way" first_of_disabled
call DELETE "/v1/admin/keys/${DID}" '' "$(admin)"
note "disable: HTTP ${STATUS}"
BODY=''
at_disable="$(seen c '^/page/4[1-4]')" disabled_at="${SECONDS}"
call GET "/v1/jobs/${DJOB}" '' "${DT}"
problem 401 key_disabled "18: the disabled key's token is refused"
until_true 150 "the disabled key's job is over" job_over "${DJOB}"
note "it took $((SECONDS - disabled_at)) s; pages asked: ${at_disable} at the disabling, $(seen c '^/page/4[1-4]') in the end"
call GET "/v1/jobs/${DJOB}" '' "${READER}"
note "job: $(jq -c '{state, error, items}' <<< "${BODY}")"
check "18: it ended with key_disabled" '.error == "key_disabled" and (.state == "partial" or .state == "failed")'
equal "18: at most the page that was being begun came after" "$([ "$(seen c '^/page/4[1-4]')" -le $((at_disable + 1)) ] && echo yes)" yes

# ==========================================================================
echo "==> part 7: a Retry-After of the per-minute limit"
call POST /v1/admin/keys '{"name":"six-a-minute","scopes":["jobs"],"requests_per_minute":6}' "$(admin)"
ST="$(value '.token // empty')" BODY=''
SECRETS+=("${ST#kage_*_}")
served=0
for _ in 1 2 3 4 5 6; do
    call GET /v1/jobs '' "${ST}"
    [ "${STATUS}" != 200 ] || served=$((served + 1))
done
equal "14: six of six are served" "${served}" 6
call GET /v1/jobs '' "${ST}"
problem 429 rate_limited "14: the seventh is refused"
check "14: and says which limit" '.limit == "requests_per_minute"'
ra="$(retry_after)"
note "Retry-After: ${ra}"
sleep "${ra:-10}"
call GET /v1/jobs '' "${ST}"
expect 200 "14: after that long the next one is served"

# ==========================================================================
echo "==> part 8: the trail"
call POST /v1/admin/keys '{"name":"two-a-minute","scopes":["admin"],"requests_per_minute":2}' "$(admin)"
AT="$(value '.token // empty')" AID="$(value '.key.id // empty')" BODY=''
SECRETS+=("${AT#kage_*_}")
for _ in 1 2 3; do call GET /v1/admin/keys '' "${AT}"; done
problem 429 rate_limited "20: the third admin call of two a minute is refused"
BODY=''
call GET '/v1/admin/audit?limit=200' '' "$(admin)"
expect 200 "19: the trail is read"
TRAIL="${BODY}"
has() { jq --arg a "$1" --arg t "$2" '[.events[] | select(.action == $a and .target == $t and .outcome == "success" and .actor == "api_key")] | length' <<< "${TRAIL}"; }
equal "19: the making of the rotated key is there" "$(has admin.key.create "${RID}")" 1
equal "19: its rotation" "$(has admin.key.rotate "${RID}")" 1
equal "19: the disabling" "$(has admin.key.revoke "${DID}")" 1
check "19: newest first" '[.events[].at[0:19]] as $at | ($at | length) > 5 and $at == ($at | sort | reverse)' "${TRAIL}"
note "the key events: $(jq -c '[.events[] | select(.action | startswith("admin.key")) | [.action, .target, .outcome]] | .[0:12]' <<< "${TRAIL}")"
leaks=0
for secret in "${SECRETS[@]}"; do
    if [ -n "${secret}" ] && grep --quiet --fixed-strings -- "${secret}" <<< "${TRAIL}"; then leaks=$((leaks + 1)); fi
done
equal "19: none of ${#SECRETS[@]} secrets is in it" "${leaks}" 0
refused="$(jq -c --arg k "${AID}" '[.events[] | select(.api_key_id == $k and .outcome == "denied")]' <<< "${TRAIL}")"
note "the refused call on the trail: ${refused}"
check "20: it is there with status, code and limit" \
    'length == 1 and .[0].details.status == 429 and .[0].details.code == "rate_limited" and .[0].details.limit == "requests_per_minute"' "${refused}"
call GET '/v1/admin/audit?limit=3' '' "$(admin)"
one="${BODY}"
call GET "/v1/admin/audit?limit=3&cursor=$(value .next_cursor)" '' "$(admin)"
two="${BODY}"
# The first of these two reads is an event itself and may head no page: what
# holds is that the second page is older than the first, and nothing twice.
equal "21: the next page is older, and nothing is on both" \
    "$(jq -n --argjson a "${one}" --argjson b "${two}" '($a.events | length) == 3 and ($b.events | length) == 3 and ($b.events[0].id < $a.events[-1].id)')" true

# ==========================================================================
echo "==> the books"
for s in a b c d e f; do
    equal "7: try-${s}.test was never asked for /robots.txt" "$(seen "${s}" '^/robots\.txt')" 0
done
books_as "${READER}"
finish
