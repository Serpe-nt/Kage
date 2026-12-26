#!/usr/bin/env bash
# try: Postgres stopped, frozen, killed and restarted, and tables locked, under every kind of API call
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/079.md.
#
#   0  the calls with the database left alone: what each answers then
#   1  Postgres stopped: every call is sent while nothing listens
#   2  Postgres frozen (paused) for 22 s: every call is sent into the silence
#   3  Postgres restarted while calls WAIT in it (a table is locked, so that
#      each is known to be inside a statement): a) sessions, webhook
#      deliveries, scouts; b) jobs and the audit trail; c) no restart, the
#      lock is held past the time limits
#   4  Postgres stopped after a fetch's site was asked
#   5  Postgres killed three times while a client keeps calling
#   6  Postgres away for 75 s: the server gives up its lock and comes back
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__DATABASE__MAX_CONNECTIONS=30 KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE__JOBS__MAX_OPEN_PER_KEY=100 || exit 3
for h in a b c d e; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done
ready 180
BASE="$(base)"
# The world's admin key may have 4 calls in flight and 60 a minute: too few here.
ADMIN="$(stack key "${WORLD}" a079 admin '"requests_per_minute":6000,"max_concurrent":64')"
CLIENT="$(client)"
TIGHT="$(stack key "${WORLD}" tight fetch,jobs,sessions '"requests_per_minute":6000,"max_concurrent":2')"
W="$(mktemp --directory)"
trap 'svc unpause postgres > /dev/null 2>&1; rm -rf "${W}"' EXIT

# --- calls ---------------------------------------------------------------------
# ask <name> <method> <path> [body] [token] [idempotency key]: one call; its
# status, time, headers and body are kept under its name. Token '' = client's.
ask() {
    local name="$1" method="$2" path="$3" body="${4:-}" token="${5:-}" key="${6:-}"
    local args=(--silent --max-time "${LIMIT:-90}" --request "${method}" --dump-header "${W}/${name}.h"
        --output "${W}/${name}.b" --write-out '%{http_code} %{time_total}'
        --header "Authorization: Bearer ${token:-${CLIENT}}")
    if [ -n "${body}" ]; then args+=(--header 'Content-Type: application/json' --data-binary "${body}"); fi
    if [ -n "${key}" ]; then args+=(--header "Idempotency-Key: ${key}"); fi
    rm -f "${W}/${name}.s" "${W}/${name}.h" "${W}/${name}.b"
    curl "${args[@]}" "${BASE}${path}" > "${W}/${name}.s"
    true
}
st() { cut -d' ' -f1 "${W}/$1.s" 2> /dev/null; }
took() { cut -d' ' -f2 "${W}/$1.s" 2> /dev/null; }
code() { jq --raw-output '.code // empty' "${W}/$1.b" 2> /dev/null; }
field() { jq --raw-output "$2" "${W}/$1.b" 2> /dev/null; }
# say <name>: one line. A success's body is never printed (a key's token may be in it).
say() {
    local detail=''
    case "$(st "$1")" in 2*) ;; *) detail="$(field "$1" '.detail // empty' | head -c 200)" ;; esac
    note "$1: HTTP $(st "$1") $(code "$1") after $(took "$1") s ${detail}"
}
WITH_RA=0 WITHOUT_RA=0
# retry_after <name>: 12, of every 503.
retry_after() {
    [ "$(st "$1")" = 503 ] || return 0
    local value
    value="$(tr -d '\r' < "${W}/$1.h" | sed --quiet 's/^[Rr]etry-[Aa]fter: *//p')"
    if [ -z "${value}" ]; then WITHOUT_RA=$((WITHOUT_RA + 1)); return 0; fi
    WITH_RA=$((WITH_RA + 1))
    case "${value}" in *[!0-9]*) fail "12: a Retry-After is a number of seconds" "$1: ${value}" ;; esac
}
# verdict <class> <status> <code>: of a call the outage cut. R = may be sent
# again, nothing done: 503 or 408 only. W = a job's insert or an admin's
# non-GET: the documents allow 500 too.
verdict() {
    case "$2 $3" in
    "503 unavailable" | "408 request_timeout") echo good ;;
    "500 internal") if [ "$1" = W ]; then echo good; else echo bad; fi ;;
    *) echo bad ;;
    esac
}
equal "0: the judge refuses a 500 for a read (the check can fail)" "$(verdict R 500 internal) $(verdict R 200 '') $(verdict W 500 internal)" "bad bad good"

# --- the list of calls ---------------------------------------------------------
# NAMES in order; per name: class, expectation, method, path, body, token, key.
declare -A CLASS NUM METHOD PATHS BODY TOKEN KEY
NAMES=()
def() { NAMES+=("$1"); CLASS[$1]="$2"; NUM[$1]="$3"; METHOD[$1]="$4"; PATHS[$1]="$5"; BODY[$1]="${6:-}"; TOKEN[$1]="${7:-}"; KEY[$1]="${8:-}"; }
send() { ask "$1" "${METHOD[$1]}" "${PATHS[$1]}" "${BODY[$1]}" "${TOKEN[$1]}" "${KEY[$1]}"; }
# send_all <name ...>: all at once, in the background; PIDS holds them.
PIDS=()
send_all() { local n; PIDS=(); for n in "$@"; do send "${n}" & PIDS+=($!); done; }
wait_all() { local p; for p in "${PIDS[@]}"; do wait "${p}"; done; }

level0() { echo "{\"url\":\"$1\",\"level\":0,\"timeout_ms\":60000${2:+,$2}}"; }
batch() { # <url ...>
    jq --null-input --compact-output --arg hook "${HOOKS}/079" --arg secret "${HOOK_SECRET}" \
        '{type:"batch", items:[$ARGS.positional[]|{url:.}], defaults:{level:0, timeout_ms:90000}, webhook:{url:$hook, secret:$secret}}' --args "$@"
}
site() { echo "http://try-$1.test"; }
asked_site() { get "http://try-$1.test/__log" | jq --arg p "$2" '[.[] | select(.url | split("?")[0] == $p)] | length'; }
_asked() { [ "$(asked_site "$1" "$2")" -ge 1 ]; }
jobs_of_key() { sql "SELECT count(*) FROM jobs WHERE idempotency_key = '$1'"; }
_pg() { [ "$(sql 'SELECT 1')" = 1 ]; }
_ready_again() { curl --silent --fail --max-time 5 "${BASE}/readyz"; }
pg_back() { svc start postgres > /dev/null 2>&1; until_true 90 "Postgres answers again" _pg; until_true "${1:-90}" "Kage is ready again" _ready_again; }

# --- 0: what there is, and what each call answers when nothing is wrong ---------
echo "== 0: the database left alone =="
J1BODY="$(batch "$(site a)/page/1")"
ask j1 POST /v1/jobs "${J1BODY}" '' k079-1
equal "0: the job with a key is made" "$(st j1)" 201
J1="$(field j1 .id)"
job_end "${J1}" 120
R1="$(sql "SELECT request_id FROM job_items WHERE job_id = '${J1}' LIMIT 1")"
ask f0 POST /v1/fetch "$(level0 "$(site a)/page/2" '"include":["raw"]')"
equal "0: a fetch at level 0 works" "$(st f0) $(field f0 .outcome)" "200 ok"
A1="$(sql "SELECT id FROM artifacts LIMIT 1")"
equal "0: there is a result and an artifact to read" "$([ -n "${R1}" ] && [ -n "${A1}" ] && echo yes)" yes
for s in s079a s079b s079c; do
    ask "open-${s}" POST /v1/sessions "{\"id\":\"${s}\"}"
    equal "0: session ${s} is opened" "$(st "open-${s}")" 201
done
ask ps GET '/v1/admin/personas' '' "${ADMIN}"
P1="$(field ps '.personas[0].id')"
ask px GET '/v1/admin/proxies' '' "${ADMIN}"
X1="$(field px '.proxies[0].id')"
TIGHT_ID="$(sql "SELECT id FROM api_keys WHERE name = 'tight'")"
NOBODY=01900000-0000-7000-8000-000000000000

# Reads (R), and the calls that change something.
def jobs R 1 GET /v1/jobs
def job R 1 GET "/v1/jobs/${J1}"
def items R 1 GET "/v1/jobs/${J1}/items"
def result R 1 GET "/v1/results/${R1}"
def artifact R 1 GET "/v1/artifacts/${A1}"
def session R 1 GET /v1/sessions/s079a
def policy R 1 GET /v1/policies/domains/try-a.test
def personas R 1 GET /v1/admin/personas '' "${ADMIN}"
def persona R 1 GET "/v1/admin/personas/${P1}" '' "${ADMIN}"
def proxies R 1 GET /v1/admin/proxies '' "${ADMIN}"
def pool R 1 GET /v1/admin/pool '' "${ADMIN}"
def keys R 1 GET /v1/admin/keys '' "${ADMIN}"
def audit R 1 GET /v1/admin/audit '' "${ADMIN}"
def metrics R 4 GET /metrics '' "${ADMIN}"
def cancel R 2 POST "/v1/jobs/${J1}/cancel"
def fetch R 5 POST /v1/fetch "$(level0 "$(site a)/page/10")"
def newjob W 6 POST /v1/jobs "$(batch "$(site a)/page/11")" '' k079-2
def opens R 7 POST /v1/sessions '{"id":"s079new"}'
def ends R 3 DELETE /v1/sessions/s079b
def mkkey W 3 POST /v1/admin/keys '{"name":"k079made","scopes":["fetch"]}' "${ADMIN}"
def rmkey W 3 DELETE "/v1/admin/keys/${NOBODY}" '' "${ADMIN}"
def purge W 3 POST /v1/admin/purge "{\"key_id\":\"${TIGHT_ID}\",\"before\":\"2001-01-01T00:00:00Z\"}" "${ADMIN}"
def reload_ W 3 POST /v1/admin/policies/reload '' "${ADMIN}"
def retire W 3 POST "/v1/admin/personas/${NOBODY}/retire" '' "${ADMIN}"
def probe W 3 POST "/v1/admin/proxies/${NOBODY}/health" '' "${ADMIN}"

send_all "${NAMES[@]}"
wait_all
for n in "${NAMES[@]}"; do
    case "$(st "$n")" in 2* | 404) ;; *) fail "0: ${n} answers when nothing is wrong" "HTTP $(st "$n") $(head -c 300 "${W}/$n.b")" ;; esac
done
note "with the database there: $(for n in "${NAMES[@]}"; do printf '%s=%s ' "$n" "$(st "$n")"; done)"
# Put back what the control round used up, so that every round starts alike.
reset_world() {
    ask reopen POST /v1/sessions '{"id":"s079b"}'
    sql "DELETE FROM sessions WHERE id = 's079new'" > /dev/null
}
reset_world
job_end "$(field newjob .id)" 120

# --- 1: stopped ----------------------------------------------------------------
echo "== 1: Postgres stopped =="
# Other words for what changes something, so that "nothing was done" can be seen.
BODY[fetch]="$(level0 "$(site a)/page/20")"
BODY[newjob]="$(batch "$(site a)/page/21")"
KEY[newjob]=k079-3
BODY[mkkey]='{"name":"k079p1","scopes":["fetch"]}'
R0="$(restarts kage)"
svc stop postgres > /dev/null 2>&1
STOPPED="${SECONDS}"
send_all "${NAMES[@]}"
ask healthz GET /healthz
LIMIT=40 ask readyz GET /readyz
wait_all
note "the calls took $((SECONDS - STOPPED)) s"
for n in "${NAMES[@]}"; do
    say "$n"
    retry_after "$n"
    equal "3: ${n} with Postgres stopped is 503 unavailable" "$(st "$n") $(code "$n")" "503 unavailable"
done
equal "13: /healthz answers" "$(st healthz)" 200
equal "13: /readyz is 503 and says why" "$(st readyz) $(field readyz 'has("checks")')" "503 true"
pg_back
equal "14: Kage was not restarted by a short cut" "$(restarts kage)" "${R0}"
equal "3: nothing was done: no key, no session, s079b still open, no job of the key" \
    "$(sql "SELECT (SELECT count(*) FROM api_keys WHERE name = 'k079p1'), (SELECT count(*) FROM sessions WHERE id = 's079new'), (SELECT count(*) FROM sessions WHERE id = 's079b'), (SELECT count(*) FROM jobs WHERE idempotency_key = 'k079-3')")" "0|0|1|0"
equal "5: the site was not asked" "$(asked_site a /page/20) $(asked_site a /page/21)" "0 0"
send_all "${NAMES[@]}"
wait_all
for n in "${NAMES[@]}"; do
    case "$(st "$n")" in 2* | 404) pass "3: ${n} sent again does what it asks" ;; *) fail "3: ${n} sent again does what it asks" "HTTP $(st "$n") $(head -c 300 "${W}/$n.b")" ;; esac
done
equal "5: the fetch sent again asked its page once" "$(asked_site a /page/20)" 1
equal "6: the job sent again with its key exists once" "$(jobs_of_key k079-3)" 1
job_end "$(field newjob .id)" 120
reset_world

# --- 2: frozen -----------------------------------------------------------------
echo "== 2: Postgres frozen for 22 s =="
BODY[fetch]="$(level0 "$(site a)/page/30")"
BODY[newjob]="$(batch "$(site a)/page/31")"
KEY[newjob]=k079-4
BODY[mkkey]='{"name":"k079p2","scopes":["fetch"]}'
R0="$(restarts kage)"
svc pause postgres > /dev/null 2>&1
send_all "${NAMES[@]}"
ask healthz GET /healthz
LIMIT=40 ask readyz GET /readyz &
READYZ=$!
sleep 22
svc unpause postgres > /dev/null 2>&1
wait_all
wait "${READYZ}"
for n in "${NAMES[@]}" readyz; do say "$n"; done
equal "13: /healthz answers while the database is frozen" "$(st healthz)" 200
for n in "${NAMES[@]}"; do
    retry_after "$n"
    case "$(st "$n") $(code "$n")" in
    2*" " | "404 "* | "503 unavailable" | "408 request_timeout") pass "${NUM[$n]}: ${n} into a frozen database is answered properly" ;;
    "500 internal") if [ "${CLASS[$n]}" = W ] || [ "$n" = fetch ]; then pass "${NUM[$n]}: ${n}: a documented 500"; else fail "${NUM[$n]}: ${n} into a frozen database is no 500" "$(cat "${W}/$n.b")"; fi ;;
    *) fail "${NUM[$n]}: ${n} into a frozen database is answered properly" "HTTP $(st "$n") after $(took "$n") s $(head -c 300 "${W}/$n.b")" ;;
    esac
    [ "$n" = fetch ] || equal "11: ${n} was answered within 35 s" "$(awk -v t="$(took "$n")" 'BEGIN { print (t <= 35) ? "yes" : t }')" yes
done
until_true 60 "Kage is ready again" _ready_again
equal "14: Kage was not restarted by a 22 s freeze" "$(restarts kage)" "${R0}"
ask newjob2 POST /v1/jobs "${BODY[newjob]}" '' k079-4
case "$(st newjob2)" in 200 | 201) pass "6: the job sent again after the freeze is taken" ;; *) fail "6: the job sent again after the freeze is taken" "HTTP $(st newjob2) $(cat "${W}/newjob2.b")" ;; esac
equal "6: and exists once" "$(jobs_of_key k079-4)" 1
job_end "$(field newjob2 .id)" 120
equal "6: its page was asked once" "$(asked_site a /page/31)" 1
reset_world

# --- 3: restarted while calls wait inside it -----------------------------------
HOLD=
hold() { # <tables> <mode> <seconds>
    dc exec -T -e PGAPPNAME=try079 postgres psql --username kage --dbname kage --command \
        "BEGIN; LOCK TABLE $1 IN $2 MODE; SELECT pg_sleep($3); COMMIT;" > "${OUT}/hold.log" 2>&1 &
    HOLD=$!
    until_true 30 "the lock on $1 is held" _held_lock
}
_held_lock() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE application_name = 'try079' AND wait_event = 'PgSleep'")" = 1 ]; }
unhold() { sql "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'try079'" > /dev/null; wait "${HOLD}"; }
blocked() { sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND application_name LIKE 'kage%'"; }
_blocked() { [ "$(blocked)" -ge "$1" ]; }
waiting_statements() { sql "SELECT left(regexp_replace(query, '\s+', ' ', 'g'), 110) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND application_name LIKE 'kage%'" | sed 's/^/     | waits: /'; }
# unanswered <name ...>: how many have no answer yet.
unanswered() { local n c=0; for n in "$@"; do [ -s "${W}/$n.s" ] || c=$((c + 1)); done; echo "${c}"; }
judge_cut() { # <name ...>
    local n
    for n in "$@"; do
        say "$n"
        retry_after "$n"
        equal "${NUM[$n]}: ${n}, cut inside the database, is $([ "${CLASS[$n]}" = W ] && echo '503, 408 or a documented 500' || echo '503 or 408') (got $(st "$n") $(code "$n"))" \
            "$(verdict "${CLASS[$n]}" "$(st "$n")" "$(code "$n")")" good
    done
}

echo "== 3a: restarted while sessions, webhook deliveries and scouts are locked =="
def s_get R 1 GET /v1/sessions/s079a
def s_new R 7 POST /v1/sessions '{}'
def s_open R 7 POST /v1/sessions '{"id":"s079a"}'
def s_domain R 7 POST /v1/sessions '{"id":"s079d","domain":"try-a.test"}'
def s_end R 3 DELETE /v1/sessions/s079b
def s_fetch R 5 POST /v1/fetch "{\"url\":\"$(site e)/page/40\",\"level\":2,\"session_id\":\"s079a\"}"
def n_fetch R 5 POST /v1/fetch "$(level0 "$(site c)/page/41")"
def w_job R 1 GET "/v1/jobs/${J1}"
def replay R 6 POST /v1/jobs "${J1BODY}" '' k079-1
A=(s_get s_new s_open s_domain s_end s_fetch n_fetch w_job replay)
SESSIONS0="$(sql 'SELECT count(*) FROM sessions')"
R0="$(restarts kage)"
hold "sessions, webhook_deliveries, site_scouts" "ACCESS EXCLUSIVE" 60
send_all "${A[@]}"
until_true 15 "the calls wait in the database" _blocked "${#A[@]}"
sleep 2
waiting_statements
equal "3a: the phase: no call has been answered before the restart" "$(unanswered "${A[@]}")" "${#A[@]}"
svc stop postgres > /dev/null 2>&1
svc start postgres > /dev/null 2>&1
wait "${HOLD}"
wait_all
pg_back
judge_cut "${A[@]}"
equal "14: Kage was not restarted by the restart of Postgres" "$(restarts kage)" "${R0}"
equal "7: no session was opened or ended" "$(sql 'SELECT count(*) FROM sessions')" "${SESSIONS0}"
equal "5: the cut fetches asked no site" "$(asked_site e /page/40) $(asked_site c /page/41)" "0 0"
send_all "${A[@]}"
wait_all
for n in "${A[@]}"; do
    case "$(st "$n")" in 2*) pass "7: ${n} sent again does what it asks" ;; *) fail "7: ${n} sent again does what it asks" "HTTP $(st "$n") $(head -c 300 "${W}/$n.b")" ;; esac
done
equal "6: the replayed job exists once" "$(jobs_of_key k079-1)" 1

echo "== 3b: restarted while jobs and the audit trail take no writes; pages under way =="
ask run POST /v1/jobs "$(batch "$(site b)/page/50?ms=14000" "$(site d)/page/51?ms=14000")" '' k079-run
ask live POST /v1/jobs "$(batch "$(site c)/page/52?ms=25000" "$(site c)/page/53")" '' k079-live
RUN="$(field run .id)" LIVE="$(field live .id)"
until_true 60 "the pages of the two jobs are under way" _asked c /page/52
until_true 60 "the pages of the first job are under way" _asked b /page/50
def x_cancel R 2 POST "/v1/jobs/${LIVE}/cancel"
def x_again R 2 POST "/v1/jobs/${J1}/cancel"
def x_job W 6 POST /v1/jobs "$(batch "$(site a)/page/54")" '' k079-5
def x_keys R 1 GET /v1/admin/keys '' "${ADMIN}"
def x_mkkey W 8 POST /v1/admin/keys '{"name":"k079cut","scopes":["fetch"]}' "${ADMIN}"
def x_purge W 8 POST /v1/admin/purge "{\"key_id\":\"${TIGHT_ID}\",\"before\":\"2001-01-01T00:00:00Z\"}" "${ADMIN}"
B=(x_cancel x_again x_job x_keys x_mkkey x_purge)
hold "jobs, audit_events" "EXCLUSIVE" 60
send_all "${B[@]}"
until_true 15 "the calls wait in the database" _blocked "${#B[@]}"
sleep 2
waiting_statements
equal "3b: the phase: no call has been answered before the restart" "$(unanswered "${B[@]}")" "${#B[@]}"
svc stop postgres > /dev/null 2>&1
sleep 6
svc start postgres > /dev/null 2>&1
wait "${HOLD}"
wait_all
pg_back
judge_cut "${B[@]}"
note "jobs under k079-5 after the cut: $(jobs_of_key k079-5); keys named k079cut: $(sql "SELECT count(*) FROM api_keys WHERE name = 'k079cut'")"
ask x_cancel POST "/v1/jobs/${LIVE}/cancel"
equal "2: the cancel sent again is taken" "$(st x_cancel)" 200
send x_job
case "$(st x_job)" in 200 | 201) pass "6: the job sent again with its key is taken" ;; *) fail "6: the job sent again with its key is taken" "HTTP $(st x_job) $(cat "${W}/x_job.b")" ;; esac
equal "6: and exists once" "$(jobs_of_key k079-5)" 1
job_end "$(field x_job .id)" 150
job_end "${LIVE}" 200
equal "2: the cancelled job ends cancelled" "$(value .state)" cancelled
job_end "${RUN}" 250
equal "10: the job under way over the restart succeeds" "$(value '.state + " " + (.items.succeeded|tostring)')" "succeeded 2"
for p in "b /page/50" "d /page/51" "c /page/52"; do
    # shellcheck disable=SC2086
    n="$(asked_site ${p})"
    note "asked ${p}: ${n}"
    equal "10: ${p} was asked once or twice" "$([ "${n}" -ge 1 ] && [ "${n}" -le 2 ] && echo yes)" yes
done

echo "== 3c: a lock held past every time limit, no restart =="
ask j079h POST /v1/sessions '{"id":"s079b"}'
def t_get R 15 GET /v1/sessions/s079a
def t_new R 15 POST /v1/sessions '{}'
def t_end R 15 DELETE /v1/sessions/s079c
def t_job R 15 GET "/v1/jobs/${J1}"
def t_replay R 15 POST /v1/jobs "${J1BODY}" '' k079-1
def t_fetch R 15 POST /v1/fetch "{\"url\":\"$(site e)/page/60\",\"level\":2,\"session_id\":\"s079a\"}"
# The tight key: two at once, its whole allowance in flight.
def t_tight1 R 15 GET /v1/sessions/nobody1 '' "${TIGHT}"
def t_tight2 R 15 GET /v1/sessions/nobody2 '' "${TIGHT}"
C=(t_get t_new t_end t_job t_replay t_fetch t_tight1 t_tight2)
hold "sessions, webhook_deliveries" "ACCESS EXCLUSIVE" 120
send_all "${C[@]}"
wait_all
unhold
judge_cut "${C[@]}"
for n in "${C[@]}"; do
    equal "11: ${n} was answered within 36 s" "$(awk -v t="$(took "$n")" 'BEGIN { print (t <= 36) ? "yes" : t }')" yes
done
equal "5: the fetch behind the lock asked no site" "$(asked_site e /page/60)" 0
sleep 2
ask k1 POST /v1/fetch "$(level0 "$(site a)/page/61?ms=2000")" "${TIGHT}" &
T1=$!
ask k2 POST /v1/fetch "$(level0 "$(site b)/page/62?ms=2000")" "${TIGHT}"
wait "${T1}"
say k1
say k2
equal "16: the key has both its slots back" "$(st k1) $(st k2)" "200 200"

# --- 4: gone after the site was asked ------------------------------------------
echo "== 4: Postgres stopped after a fetch's site was asked =="
ask after POST /v1/fetch "$(level0 "$(site a)/page/70?ms=8000")" &
F4=$!
until_true 60 "the site has been asked" _asked a /page/70
svc stop postgres > /dev/null 2>&1
STOPPED="${SECONDS}"
while [ $((SECONDS - STOPPED)) -lt 13 ]; do sleep 1; done
svc start postgres > /dev/null 2>&1
wait "${F4}"
pg_back
say after
retry_after after
case "$(st after)" in 200 | 500) pass "9: the fetch is 200 or a 500 once its site was asked" ;; *) fail "9: the fetch is 200 or a 500 once its site was asked" "HTTP $(st after) $(head -c 300 "${W}/after.b")" ;; esac
RID="$(tr -d '\r' < "${W}/after.h" | sed --quiet 's/^[Xx]-[Rr]equest-[Ii]d: *//p')"
_no_202() { ask later GET "/v1/results/${RID}"; [ "$(st later)" != 202 ]; }
until_true 60 "the request of that fetch has an end" _no_202
say later
equal "9: its request does not stay open" "$([ "$(st later)" != 202 ] && echo ended)" ended
if [ "$(st after)" = 200 ]; then equal "9: a fetch answered 200 has its result stored" "$(st later)" 200; fi
equal "9: the site was asked once" "$(asked_site a /page/70)" 1

# --- 5: killed, and calling all the while --------------------------------------
echo "== 5: Postgres killed three times under a client that keeps calling =="
def h_list R 1 GET /v1/jobs
def h_job R 1 GET "/v1/jobs/${J1}"
def h_items R 1 GET "/v1/jobs/${J1}/items"
def h_result R 1 GET "/v1/results/${R1}"
def h_artifact R 1 GET "/v1/artifacts/${A1}"
def h_session R 1 GET /v1/sessions/s079a
def h_pool R 1 GET /v1/admin/pool '' "${ADMIN}"
def h_persona R 1 GET "/v1/admin/personas/${P1}" '' "${ADMIN}"
def h_audit R 1 GET /v1/admin/audit '' "${ADMIN}"
def h_cancel R 2 POST "/v1/jobs/${J1}/cancel"
def h_open R 7 POST /v1/sessions '{"id":"s079a"}'
def h_replay R 6 POST /v1/jobs "${J1BODY}" '' k079-1
def h_newjob W 6 POST /v1/jobs "$(batch "$(site a)/page/80")" '' k079-6
H=(h_list h_job h_items h_result h_artifact h_session h_pool h_persona h_audit h_cancel h_open h_replay h_newjob)
: > "${OUT}/hammer.tsv"
: > "${W}/hammer.on"
hammer() { # <name ...>: in turn, until the flag goes
    local n
    while [ -e "${W}/hammer.on" ]; do
        for n in "$@"; do
            LIMIT=40 send "$n"
            echo "$(date +%T.%N | cut -c 1-12) $n $(st "$n") $(code "$n")" >> "${OUT}/hammer.tsv"
            sleep 0.2 # far under the keys' allowance of a minute
        done
    done
}
hammer "${H[@]:0:5}" &
M1=$!
hammer "${H[@]:5:4}" &
M2=$!
hammer "${H[@]:9}" &
M3=$!
sleep 2
for _ in 1 2 3; do
    svc kill postgres > /dev/null 2>&1
    sleep $((RANDOM % 3))
    svc start postgres > /dev/null 2>&1
    sleep $((3 + RANDOM % 4))
done
rm -f "${W}/hammer.on"
wait "${M1}" "${M2}" "${M3}"
pg_back
note "what the calls met ($(wc -l < "${OUT}/hammer.tsv") calls), by name, status and code:"
awk '{ print $2, $3, $4 }' "${OUT}/hammer.tsv" | sort | uniq -c | sed 's/^/     | /'
equal "5: the phase: some calls met the database away" "$([ "$(awk '$3 == 503' "${OUT}/hammer.tsv" | wc -l)" -ge 1 ] && echo yes)" yes
for n in "${H[@]}"; do
    bad="$(awk -v n="$n" -v class="${CLASS[$n]}" '$2 == n && $3 !~ /^(200|201|408|503)$/ && !(class == "W" && $3 == 500)' "${OUT}/hammer.tsv")"
    if [ -z "${bad}" ]; then pass "${NUM[$n]}: ${n} never met a 500 or worse over the restarts"; else fail "${NUM[$n]}: ${n} never met a 500 or worse over the restarts" "$(head -n 8 <<< "${bad}")"; fi
done
send h_newjob
equal "6: the hammered job exists once" "$(jobs_of_key k079-6)" 1
job_end "$(field h_newjob .id)" 150
equal "6: its page was asked once or twice" "$([ "$(asked_site a /page/80)" -le 2 ] && [ "$(asked_site a /page/80)" -ge 1 ] && echo yes)" yes

# --- 6: away for longer than the server holds its lock --------------------------
echo "== 6: Postgres away for 75 s =="
ask long POST /v1/jobs "$(batch "$(site b)/page/90?ms=20000" "$(site b)/page/91")" '' k079-long
LONG="$(field long .id)"
until_true 60 "its page is under way" _asked b /page/90
R0="$(restarts kage)"
svc stop postgres > /dev/null 2>&1
STOPPED="${SECONDS}"
: > "${OUT}/long.tsv"
while [ $((SECONDS - STOPPED)) -lt 75 ]; do
    LIMIT=40 ask during GET "/v1/jobs/${LONG}"
    echo "$((SECONDS - STOPPED))s read $(st during) $(code during)" >> "${OUT}/long.tsv"
    LIMIT=40 ask during POST /v1/fetch "$(level0 "$(site a)/page/92")"
    echo "$((SECONDS - STOPPED))s fetch $(st during) $(code during)" >> "${OUT}/long.tsv"
    sleep 5
done
sed 's/^/     | /' "${OUT}/long.tsv"
equal "1: no 500 while the database was away for long" "$(awk '$3 != 503 && $3 != 408 && $3 != "000"' "${OUT}/long.tsv")" ""
pg_back 180
note "Kage was started again $(($(restarts kage) - R0)) time(s); ready $((SECONDS - STOPPED)) s after the stop"
equal "14: the server gave up and compose started it again" "$([ "$(restarts kage)" -gt "${R0}" ] && echo yes)" yes
equal "14: it said why" "$([ "$(klog | grep -c 'could not confirm')" -ge 1 ] && echo yes)" yes
BASE="$(base)"
job_end "${LONG}" 200
equal "10: the job under way over the long outage succeeds" "$(value '.state + " " + (.items.succeeded|tostring)')" "succeeded 2"
equal "10: its first page was asked twice at most" "$([ "$(asked_site b /page/90)" -le 2 ] && echo yes)" yes
equal "5: the fetches sent while it was away asked no site" "$(asked_site a /page/92)" 0
ask fine POST /v1/fetch "$(level0 "$(site a)/page/93")"
equal "14: and the new process serves" "$(st fine) $(field fine .outcome)" "200 ok"

# --- the end --------------------------------------------------------------------
note "12: of the 503 answers looked at, ${WITH_RA} had a Retry-After and ${WITHOUT_RA} had none"
for h in a b c d e; do
    equal "17: try-${h} was never asked for /robots.txt" "$(asked_site "${h}" /robots.txt)" 0
done
note "the server's own words for its 500s:"
klog | grep 'an API request failed inside' | cut -c 1-420 | head -n 20 | sed 's/^/     | /'
books
finish
