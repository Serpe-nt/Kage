#!/usr/bin/env bash
# try: level-1 fetches and a level-0 fetch while http_cookies is locked for 15 s and 90 s, and while Postgres is stopped and started
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
HOLDER=""
DB_STOPPED=0
release_lock() {
    sql "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE query LIKE 'BEGIN; LOCK TABLE http_cookies%' AND pid <> pg_backend_pid()" > /dev/null 2>&1
}
cleanup() {
    if [ "${DB_STOPPED}" = 1 ]; then svc start postgres > /dev/null 2>&1; fi
    release_lock
    rm -rf "${WORK}"
}
trap cleanup EXIT

word() { echo "w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
SECRETS=()

# One shipped value is shortened: scheduler.retry_pause (min 2 s, median 6 s,
# p95 20 s), so that the four attempts of an exhausted fetch (4 x 10 s and three
# pauses) surely end inside the 90 s lock. The finding does not rest on it: the
# pause only says when the next attempt comes.
up KAGE__SCHEDULER__RETRY_PAUSE__MIN=1s KAGE__SCHEDULER__RETRY_PAUSE__MEDIAN=2s \
    KAGE__SCHEDULER__RETRY_PAUSE__P95=3s \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3

# --- the sites ------------------------------------------------------------
BODY_HTML='<html><head><title>A page</title></head><body><h1>A page</h1><p>A page of the try, with some words to read on it.</p></body></html>'
# prog <host> <path> <delay_ms> [set-cookie]
prog() {
    page "$(jq --null-input --compact-output --arg h "$1" --arg p "$2" --argjson d "$3" --arg c "${4:-}" --arg b "${BODY_HTML}" \
        '{host: $h, path: $p, delay_ms: $d, body: $b} + (if $c == "" then {} else {headers: {"set-cookie": $c}} end)')" || exit 3
}
url_a() { echo "http://page-a.test:8091$1"; }
url_b() { echo "http://page-b.test:8091$1"; }
url_0() { echo "http://page-f.test:8091$1"; }
# cookie_of <name> <value>
cookie_of() { echo "$1=$2; Path=/; Max-Age=3600"; }

# --- fetches in the background ----------------------------------------------
# side <id> <level> <url> [session]: the answer goes to files; .status is last.
side() {
    rm -f "${WORK}/$1".*
    (
        more='"max_retries":0'
        if [ -n "${4:-}" ]; then more="${more},\"session_id\":\"$4\""; fi
        CALL_LIMIT=150 fetch "$3" "$2" "${more}"
        printf '%s' "${BODY}" > "${WORK}/$1.body"
        printf '%s %s' "${STATUS}" "${TOOK}" > "${WORK}/$1.part"
        mv "${WORK}/$1.part" "${WORK}/$1.status"
    ) &
}
done_() { [ -f "${WORK}/$1.status" ]; }
all_done() { local id; for id in "$@"; do done_ "${id}" || return 1; done; }
status_of() { cut -d ' ' -f 1 "${WORK}/$1.status" 2> /dev/null; }
took_of() { cut -d ' ' -f 2 "${WORK}/$1.status" 2> /dev/null; }
of() { jq --raw-output "$2" "${WORK}/$1.body" 2> /dev/null; }
reasons() { of "$1" '[.attempts[]? | .reason // "-"] | join(",")'; }
shows() {
    note "$1: HTTP $(status_of "$1") after $(took_of "$1") s, outcome $(of "$1" '.outcome // .code // "-"'), reason $(of "$1" '.reason // "-"'), attempts [$(reasons "$1")]"
}
quicker() { awk -v t="$(took_of "$1")" -v l="$2" 'BEGIN { exit !(t != "" && t + 0 < l) }' && echo yes || echo "no: $(took_of "$1") s"; }
wait_answers() {
    local end=$((SECONDS + 170))
    until all_done "$@"; do
        if [ "${SECONDS}" -ge "${end}" ]; then fail "every fetch of $* is answered within its time"; return; fi
        sleep 1
    done
}

# --- the lock and what waits behind it --------------------------------------
held() { sql "SELECT count(*) FROM pg_locks WHERE relation = 'http_cookies'::regclass AND mode = 'AccessExclusiveLock' AND granted" | tr -d ' \r' | tail -n 1; }
# Statements of Kage's that wait for a lock now: a jar's load, a jar's save.
loads_waiting() { sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query ILIKE 'SELECT%FROM http_cookies%'" | tr -d ' \r' | tail -n 1; }
saves_waiting() { sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query ILIKE 'WITH changes AS%DELETE FROM http_cookies%'" | tr -d ' \r' | tail -n 1; }
is_held() { [ "$(held)" = 1 ]; }
# lock <seconds>: ACCESS EXCLUSIVE on http_cookies, held in the background.
lock() {
    sql "BEGIN; LOCK TABLE http_cookies IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep($1); COMMIT;" > "${WORK}/holder.out" 2>&1 &
    HOLDER=$!
    for _ in $(seq 1 40); do
        if is_held; then pass "control: the table is locked for $1 s"; return 0; fi
        sleep 0.25
    done
    fail "control: the table is locked for $1 s" "$(head -c 500 "${WORK}/holder.out")"
    finish
}
unlocked() {
    wait "${HOLDER}" 2> /dev/null
    equal "control: the lock is gone" "$(held)" 0
}

# --- what is stored and what is sent ------------------------------------------
stored() { sql "SELECT count(*) FROM http_cookies WHERE domain = 'page-a.test' AND name = '$1' AND value = '$2'" | tr -d ' \r' | tail -n 1; }
# sent_with <path> <name> <value>: requests for that path that carried it.
sent_with() {
    pages_seen | jq --arg p "$1" --arg c "$2=$3" '[.[] | select(.url == $p) | select((.headers.cookie // "") | split("; ") | index($c))] | length'
}
later_saved() { # <what> <path> <name> <value>: one more fetch that sets nothing
    prog page-a.test "$2" 0
    side later 1 "$(url_a "$2")" s060a
    wait_answers later
    shows later
    equal "$1: the next fetch of the session is ok" "$(status_of later) $(of later .outcome)" "200 ok"
    equal "$1: control, that fetch set no cookie and the site was asked once" "$(asked "$2")" 1
    equal "$1: the next request still carries the cookie set meanwhile" "$(sent_with "$2" "$3" "$4")" 1
    equal "$1: the cookie set meanwhile is in the database now" "$(stored "$3" "$4")" 1
}

# --- the sessions ---------------------------------------------------------
call POST /v1/sessions '{"id":"s060a","domain":"page-a.test","persona":{"engines":["firefox"]}}'
must expect 201 "a session on page-a with a Firefox persona"
PERSONA_A="$(value .persona.id)"
# Level 1 is Firefox only, so all personas are Firefox; the second session is
# drawn again until it has another one than the first.
for _ in $(seq 1 15); do
    call POST /v1/sessions '{"id":"s060b","domain":"page-b.test","persona":{"engines":["firefox"]}}'
    PERSONA_B="$(value .persona.id)"
    [ "${PERSONA_B}" = "${PERSONA_A}" ] || break
    call DELETE /v1/sessions/s060b
done
must equal "control: two personas" "$([ -n "${PERSONA_A}" ] && [ "${PERSONA_A}" != "${PERSONA_B}" ] && echo two)" two

# cold: Kage starts again, so that no client holds a jar and the next fetch has to load it.
cold() {
    svc restart kage > /dev/null 2>&1 || { _bench "kage did not restart"; exit 3; }
    must ready 180 3
}

# ---------------------------------------------------------------------------
# A jar that cannot be LOADED: two level-1 fetches and one level-0 fetch.
# load_part <tag> <lock seconds> <cookie name> <cookie value>
load_part() {
    local tag="$1" secs="$2" id seen=0 held0="" end
    cold
    prog page-a.test "/${tag}a" 0 "$(cookie_of "$3" "$4")"
    prog page-b.test "/${tag}b" 0
    prog page-f.test "/${tag}0" 0
    lock "${secs}"
    side "${tag}a" 1 "$(url_a "/${tag}a")" s060a
    side "${tag}b" 1 "$(url_b "/${tag}b")" s060b
    side "${tag}0" 0 "$(url_0 "/${tag}0")"
    end=$((SECONDS + 160))
    until all_done "${tag}a" "${tag}b" "${tag}0" || [ "${SECONDS}" -ge "${end}" ]; do
        if done_ "${tag}0" && [ -z "${held0}" ]; then held0="$(held)"; fi
        if [ "${seen}" = 0 ] && [ "$(loads_waiting)" -ge 1 ] 2> /dev/null; then seen=1; fi
        sleep 1
    done
    wait_answers "${tag}a" "${tag}b" "${tag}0"
    for id in "${tag}a" "${tag}b" "${tag}0"; do shows "${id}"; done

    LOAD_SEEN="${seen}"
    if [ "${seen}" = 1 ]; then pass "${tag}: control, a jar's load waited behind the lock"; else not_met "${tag}: control, a jar's load waited behind the lock"; fi
    equal "${tag}: level 0 is ok" "$(status_of "${tag}0") $(of "${tag}0" .outcome)" "200 ok"
    equal "${tag}: level 0 asked the site once" "$(asked "/${tag}0")" 1
    equal "${tag}: level 0 is not held up by the lock (under 9 s)" "$(quicker "${tag}0" 9)" yes
    if [ "${held0}" = 1 ]; then pass "${tag}: control, the lock was still held when level 0 had answered"; else not_met "${tag}: control, the lock was still held when level 0 had answered"; fi
}

echo "==> 1. load, 15 s: cold clients"
V1="$(word)"; SECRETS+=("${V1}")
load_part l15 15 c1 "${V1}"
unlocked
for id in a b; do
    path="/l15${id}"
    equal "l15${id}: ok although the jar could not be loaded at first, with max_retries 0" "$(status_of "l15${id}") $(of "l15${id}" .outcome)" "200 ok"
    equal "l15${id}: the site was asked exactly once" "$(asked "${path}")" 1
    equal "l15${id}: every attempt before the last is store_unavailable, the last has no reason" \
        "$(of "l15${id}" '(.attempts | length >= 1) and (.attempts[-1].reason == null) and (.attempts[:-1] | all(.reason == "store_unavailable"))')" true
done
if [ "${LOAD_SEEN}" = 1 ]; then
    equal "l15: at least one attempt was store_unavailable" \
        "$([[ "$(reasons l15a),$(reasons l15b)" == *store_unavailable* ]] && echo yes || echo no)" yes
else
    not_met "l15: an attempt met a jar that could not be loaded"
fi
equal "l15: the cookie of the fetch that had to wait is in the database" "$(stored c1 "${V1}")" 1

# ---------------------------------------------------------------------------
# A jar that cannot be SAVED: the client is warm, the lock comes while the site
# holds its answer back.
# save_part <tag> <lock seconds> <cookie name> <cookie value>
save_part() {
    local tag="$1" secs="$2" seen=0 end answered_at warned_before
    prog page-a.test "/${tag}" 4000 "$(cookie_of "$3" "$4")"
    prog page-f.test "/${tag}0" 0
    warned_before="$(klog | grep -c 'the cookie jar could not be saved')"
    side "${tag}" 1 "$(url_a "/${tag}")" s060a
    end=$((SECONDS + 60))
    until [ "$(asked "/${tag}")" -ge 1 ] || [ "${SECONDS}" -ge "${end}" ]; do sleep 0.3; done
    lock "${secs}"
    if done_ "${tag}"; then not_met "${tag}: control, the lock came before the page was answered"; else pass "${tag}: control, the lock came before the page was answered"; fi
    side "${tag}0" 0 "$(url_0 "/${tag}0")"
    end=$((SECONDS + 160))
    until all_done "${tag}" "${tag}0" || [ "${SECONDS}" -ge "${end}" ]; do
        if [ "${seen}" = 0 ] && [ "$(saves_waiting)" -ge 1 ] 2> /dev/null; then seen=1; fi
        sleep 0.5
    done
    wait_answers "${tag}" "${tag}0"
    answered_at="${SECONDS}"
    local still
    still="$(held)"
    shows "${tag}"
    shows "${tag}0"
    if [ "${seen}" = 1 ]; then pass "${tag}: control, the jar's save waited behind the lock"; else not_met "${tag}: control, the jar's save waited behind the lock"; fi
    equal "${tag}: the page is answered ok although its jar could not be saved in time" "$(status_of "${tag}") $(of "${tag}" .outcome)" "200 ok"
    equal "${tag}: one attempt, without a reason" "$(reasons "${tag}")" "-"
    equal "${tag}: the site was asked exactly once" "$(asked "/${tag}")" 1
    equal "${tag}: the save holds the answer no more than about 10 s (under 30 s in all)" "$(quicker "${tag}" 30)" yes
    equal "${tag}: level 0 is ok beside it" "$(status_of "${tag}0") $(of "${tag}0" .outcome) $(quicker "${tag}0" 9)" "200 ok yes"
    note "${tag}: the lock was $([ "${still}" = 1 ] && echo still held || echo gone) when both had answered; new warnings 'jar could not be saved': $(($(klog | grep -c 'the cookie jar could not be saved') - warned_before))"
    if [ "${secs}" -ge 60 ]; then
        if [ "${still}" != 1 ]; then
            not_met "${tag}: answered while the lock was still held"
        else
            pass "${tag}: answered while the lock was still held"
            while [ "$(saves_waiting)" != 0 ] && [ "${SECONDS}" -lt $((answered_at + 35)) ]; do sleep 1; done
            equal "${tag}: Postgres has ended the given-up save (30 s), the lock still held" "$(saves_waiting) $(held)" "0 1"
        fi
    fi
    unlocked
}

echo "==> 2. save, 15 s: a warm client"
V2="$(word)"; SECRETS+=("${V2}")
save_part s15 15 c2 "${V2}"
note "after the 15 s lock and before the next fetch the database holds the cookie: $(stored c2 "${V2}") (either is allowed)"
later_saved "s15" /s15next c2 "${V2}"

echo "==> 3. load, 90 s: cold clients"
V3="$(word)"; SECRETS+=("${V3}")
load_part l90 90 c3 "${V3}"
STILL="$(held)"
if [ "${STILL}" = 1 ]; then pass "l90: all were answered while the lock was still held"; else not_met "l90: all were answered while the lock was still held"; fi
for id in a b; do
    note "l90${id}: what the caller of an exhausted fetch gets (no document names it): HTTP $(status_of "l90${id}"), outcome $(of "l90${id}" '.outcome // .code'), reason $(of "l90${id}" '.reason // "-"')"
    equal "l90${id}: the fetch has an answer, and it is not ok" \
        "$([ "$(status_of "l90${id}")" != 000 ] && [ "$(of "l90${id}" '.outcome // .code')" != ok ] && echo yes)" yes
    equal "l90${id}: the site was never asked" "$(asked "/l90${id}")" 0
    equal "l90${id}: three attempts that cost no retry and one that counts, all store_unavailable" \
        "$(reasons "l90${id}")" "store_unavailable,store_unavailable,store_unavailable,store_unavailable"
done
unlocked
prog page-a.test /after90a 0
prog page-b.test /after90b 0
side after90a 1 "$(url_a /after90a)" s060a
side after90b 1 "$(url_b /after90b)" s060b
wait_answers after90a after90b
for id in a b; do
    shows "after90${id}"
    equal "after90${id}: once the lock is gone the session fetches at once, no penalty left" \
        "$(status_of "after90${id}") $(of "after90${id}" .outcome) $(reasons "after90${id}")" "200 ok -"
    equal "after90${id}: the site was asked once" "$(asked "/after90${id}")" 1
done

echo "==> 4. save, 90 s: a warm client"
V4="$(word)"; SECRETS+=("${V4}")
save_part s90 90 c4 "${V4}"
equal "s90: control, the given-up save left nothing in the database" "$(stored c4 "${V4}")" 0
later_saved "s90" /s90next c4 "${V4}"

# ---------------------------------------------------------------------------
echo "==> 5. Postgres stopped and started"
V5="$(word)"; SECRETS+=("${V5}")
prog page-a.test /pg1 8000 "$(cookie_of c5 "${V5}")"
prog page-f.test /pg0 8000
prog page-a.test /pgnew1 0
prog page-f.test /pgnew0 0
RESTARTS_BEFORE="$(restarts kage)"
side i1 1 "$(url_a /pg1)" s060a
side i0 0 "$(url_0 /pg0)"
both_asked() { [ "$(asked /pg1)" -ge 1 ] && [ "$(asked /pg0)" -ge 1 ]; }
must until_true 60 "both pages are under way" both_asked
DB_STOPPED=1
STOP_AT="${SECONDS}"
svc stop postgres > /dev/null 2>&1
note "svc stop postgres took $((SECONDS - STOP_AT)) s"
db_answers() { sql "SELECT 1"; }
must equal "control: the database does not answer" "$(db_answers > /dev/null 2>&1 && echo answers || echo away)" away
if done_ i1 || done_ i0; then not_met "control: the database was stopped before the sites had answered"; else pass "control: the database was stopped before the sites had answered"; fi
side n1 1 "$(url_a /pgnew1)" s060a
side n0 0 "$(url_0 /pgnew0)"
CALL_LIMIT=15 call GET /readyz '' ''
equal "with the database away /readyz is 503" "${STATUS}" 503
until all_done i1 i0 n1 n0 || [ "${SECONDS}" -ge $((STOP_AT + 22)) ]; do sleep 1; done
declare -A WHILE_DOWN
for id in i1 i0 n1 n0; do WHILE_DOWN[${id}]="$(done_ "${id}" && echo yes || echo no)"; done
svc start postgres > /dev/null 2>&1 || { _bench "postgres did not start again"; exit 3; }
note "the database was away for about $((SECONDS - STOP_AT)) s"
must until_true 90 "postgres answers again" db_answers
DB_STOPPED=0
wait_answers i1 i0 n1 n0
for id in n1 n0 i1 i0; do shows "${id}"; note "${id}: answered while the database was away: ${WHILE_DOWN[${id}]}"; done

for id in n1 n0; do
    path="/pgnew${id#n}"
    if [ "${WHILE_DOWN[${id}]}" = yes ]; then
        equal "${id}: a request sent while the database is away is 503 unavailable" "$(status_of "${id}") $(of "${id}" .code)" "503 unavailable"
        equal "${id}: the site was not asked" "$(asked "${path}")" 0
    else
        not_met "${id}: answered while the database was away"
    fi
done
for id in i1 i0; do
    if [ "${WHILE_DOWN[${id}]}" = yes ]; then
        equal "${id}: a database lost after the site was asked is 500 internal" "$(status_of "${id}") $(of "${id}" .code)" "500 internal"
    else
        not_met "${id}: answered while the database was away"
    fi
done
C5_BEFORE="$(stored c5 "${V5}")"
if [ "${C5_BEFORE}" = 0 ]; then
    pass "control: the database does not have the cookie set while it was away"
else
    not_met "control: the database does not have the cookie set while it was away (stored: ${C5_BEFORE})"
fi
ready_again() { CALL_LIMIT=10 call GET /readyz '' '' && [ "${STATUS}" = 200 ]; }
must until_true 90 "kage is ready again" ready_again
equal "kage did not restart through the outage" "$(restarts kage)" "${RESTARTS_BEFORE}"
later_saved "after the outage" /pgafter c5 "${V5}"
prog page-f.test /pgafter0 0
side after0 0 "$(url_0 /pgafter0)"
wait_answers after0
shows after0
equal "after the outage: level 0 is ok" "$(status_of after0) $(of after0 .outcome)" "200 ok"
equal "the pages under way at the stop were each asked exactly once, also now" "$(asked /pg1) $(asked /pg0)" "1 1"

# --- logs -------------------------------------------------------------------
LOG="$(klog)"
equal "control: Kage's log has lines" "$([ "$(grep -c . <<< "${LOG}")" -ge 5 ] && echo yes)" yes
FOUND=0
for secret in "${SECRETS[@]}"; do if [[ "${LOG}" == *"${secret}"* ]]; then FOUND=$((FOUND + 1)); fi; done
equal "no cookie value is in Kage's log (values found)" "${FOUND}" 0
finish
