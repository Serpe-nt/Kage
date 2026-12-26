#!/usr/bin/env bash
# try: carried-over fetches, with and without a caller's credential, waiting and under way, against a cancel, a disabled key, a kill, a database outage and the deadline
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/076.md.
#
# Six rounds: none (the control), cancel, disable, kill, db, deadline. Each
# has seven carried fetches at level 0, a plain one and one with the caller's
# Authorization and Cookie (of this script's own making) in three states:
#   qc qp  wait for their site's one slot, which `blk` holds (page-a)
#   pc pp  got a 503, the site paused itself: their job waits (page-b, -c)
#   uc up  their page is under way (page-d, -e)
# What the responder was asked, and with which headers, is the witness.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up KAGE__SCHEDULER__SYNC_WALL_TIME=5s KAGE__JOBS__LEASE=15s KAGE__SERVER__REQUESTS_PER_MINUTE=0 \
    KAGE__SCHEDULER__SERVER_ERRORS__AFTER=1 KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=40s \
    KAGE__SCHEDULER__SERVER_ERRORS__MAX_PAUSE=40s KAGE__SCHEDULER__RETRY_PAUSE__MIN=500ms \
    KAGE__SCHEDULER__RETRY_PAUSE__MEDIAN=1s KAGE__SCHEDULER__RETRY_PAUSE__P95=2s || exit 3

cat >> "$(policies)/pacing-profiles.yaml" <<'Y'

one:
  gap_ms: { dist: uniform, min: 10, max: 20 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 300
  visit_bursts: { min: 50, max: 50 }
  visit_break_ms: { dist: uniform, min: 0, max: 0 }
Y
add_rules <<'Y' > /dev/null
  page-a.test: { pacing: one, min_dwell: 500ms, active_hours: ignore }
  page-b.test: { pacing: one, min_dwell: 500ms, active_hours: ignore }
  page-c.test: { pacing: one, min_dwell: 500ms, active_hours: ignore }
  page-d.test: { pacing: one, min_dwell: 500ms, active_hours: ignore }
  page-e.test: { pacing: one, min_dwell: 500ms, active_hours: ignore }
Y

WORK="$(mktemp --directory)"
READER="$(stack key "${WORLD}" reader-076 "fetch,jobs,admin" '"requests_per_minute":6000')"
SECRET="qa3-076-dummy-${RANDOM}${RANDOM}${RANDOM}" # a test value, never printed
GOOD='<!doctype html><title>Page</title><h1>Page</h1><p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'
NAMES="blk qc qp pc pp uc up"
declare -A SITE_OF=([blk]=page-a [qc]=page-a [qp]=page-a [pc]=page-b [pp]=page-c [uc]=page-d [up]=page-e)
PIDS=()
PAUSE_END=0
: > "${WORK}/ledger" # round name path asks "outcome:reason" request

route() { page "$(jq --null-input --compact-output --arg path "$1" --arg body "${GOOD}" --argjson more "$2" \
    'if $more.times then {path: $path, times: [$more.times[] | . + {body: $body}]} else {path: $path, body: $body} + $more end')"; }

# start <name> [cred]: a fetch in the background; its answer goes to files.
start() {
    local name="$1" headers=''
    if [ -n "${2:-}" ]; then headers=",\"headers\":{\"Authorization\":\"Bearer ${SECRET}\",\"Cookie\":\"qa3=${SECRET}\"}"; fi
    (
        call POST /v1/fetch "{\"url\":\"http://${SITE_OF[$name]}.test:8091/r${R}-${name}\",\"level\":0,\"timeout_ms\":150000${headers}}"
        echo "${STATUS}" > "${WORK}/${name}.status"
        printf '%s' "${BODY}" > "${WORK}/${name}.body"
        printf '%s' "${HEADERS}" > "${WORK}/${name}.headers"
    ) &
    PIDS+=("$!")
}
field() { jq --raw-output "$2 // empty" "${WORK}/$1.body" 2> /dev/null; }
blocker_asked() { [ "$(asked "/r${R}-blk")" -ge 1 ]; }
job_state() { call GET "/v1/jobs/$(field "$1" .job_id)" '' "${READER}"; value .state; }
# A wait that ends within five minutes is waited out in a `running` job (S 5045).
both_paused() { [ "$(asked "/r${R}-pc")" = 1 ] && [ "$(asked "/r${R}-pp")" = 1 ] && [ "${SECONDS}" -ge "${REFUSED_BY}" ]; }
all_ended() {
    local name
    for name in ${NAMES}; do
        case "$(job_state "${name}")" in succeeded | partial | failed | cancelled) ;; *) return 1 ;; esac
    done
}
with_cred() { jq --arg path "$1" --arg s "${SECRET}" '[.[] | select(.url == $path and .headers.authorization == ("Bearer " + $s) and ((.headers.cookie // "") | contains($s)))] | length' <<< "$2"; }
started_again() { [ "$(restarts kage)" -ge 1 ] && healthy kage; }

# round <number> <event> <blocker ms> <under-way ms> <pc/pp answers>
round() {
    R="$1"
    local event="$2" blk_ms="$3" u_ms="$4" p_answers="$5" name log gone='' back=''
    while [ "${SECONDS}" -lt "${PAUSE_END}" ]; do sleep 1; done # the last round's pause of page-b and -c
    echo "=== round ${R}: ${event}"
    client_key || { fail "0: r${R} a new key"; return; }
    route "/r${R}-blk" "{\"delay_ms\":${blk_ms}}"
    for name in qc qp; do route "/r${R}-${name}" '{}'; done
    for name in pc pp; do route "/r${R}-${name}" "${p_answers}"; done
    for name in uc up; do route "/r${R}-${name}" "{\"delay_ms\":${u_ms}}"; done
    rm -f "${WORK}"/*.body "${WORK}"/*.status "${WORK}"/*.headers
    PIDS=()
    start blk
    must until_true 30 "r${R}: the blocker holds page-a" blocker_asked
    start qc cred; start qp; start pc cred; start pp; start uc cred; start up
    REFUSED_BY=$((SECONDS + 10)) # their 503 takes 7 s
    wait "${PIDS[@]}"
    for name in ${NAMES}; do
        equal "1: r${R} ${name} is answered 202, running, with its job, Location and Retry-After" \
            "$(cat "${WORK}/${name}.status") $(field "${name}" .state) $([ -n "$(field "${name}" .job_id)" ] && echo job) $(grep -c -i -E '^(location|retry-after):' "${WORK}/${name}.headers")" \
            "202 running job 2"
    done

    # What phase the event meets.
    until_true 30 "r${R}: pc and pp were refused once and wait for their site" both_paused
    PAUSE_END=$((SECONDS + 42))
    call GET "/v1/jobs/$(field pc .job_id)" '' "${READER}"
    note "pc's job waits: $(value '.paused | tostring')"
    log="$(pages_seen)"
    equal "3: r${R} at the event qc and qp were not asked for, uc and up are under way (asks qc qp uc up)" \
        "$(asked "/r${R}-qc" "${log}") $(asked "/r${R}-qp" "${log}") $(asked "/r${R}-uc" "${log}") $(asked "/r${R}-up" "${log}")" "0 0 1 1"
    call GET "/v1/results/$(field uc .id)" '' "${READER}"
    equal "1: r${R} the result of a fetch under way is 202" "${STATUS}" 202

    case "${event}" in
    none) ;;
    cancel)
        for name in qc qp pc pp uc up; do
            call POST "/v1/jobs/$(field "${name}" .job_id)/cancel"
            expect 200 "4: r${R} the cancel of ${name} is answered"
        done
        ;;
    disable)
        local token hex
        token="$(client)"
        hex="${token#kage_}" hex="${hex%%_*}"
        cli key revoke "${hex:0:8}-${hex:8:4}-${hex:12:4}-${hex:16:4}-${hex:20}" > /dev/null 2>&1
        call GET "/v1/results/$(field uc .id)"
        problem 401 key_disabled "8: r${R} the disabled key is refused"
        ;;
    kill)
        crash kage
        must until_true 90 "r${R}: the server is started again" started_again
        ready 180
        ;;
    db)
        svc stop postgres > /dev/null 2>&1
        gone="$(date +%s)"
        sleep 14 # the length of the outage, which is under the server lock's 40 s
        back="$(date +%s)"
        svc start postgres > /dev/null 2>&1
        must until_true 60 "r${R}: the database is back" healthy postgres
        local at answered
        at="$(pages_seen | jq --raw-output --arg path "/r${R}-uc" '[.[] | select(.url == $path)][0].at')"
        answered=$(($(date -d "${at}" +%s) + u_ms / 1000))
        if [ "${answered}" -ge "${gone}" ] && [ "${answered}" -le "${back}" ]; then
            pass "10: r${R} the page under way came while the database was away"
        else
            not_met "10: r${R} the page came at ${answered}, the database was away from ${gone} to ${back}"
        fi
        ;;
    deadline) ;;
    esac

    until_true 180 "r${R}: all seven jobs have ended" all_ended
    if [ "${HELD}" = false ]; then
        fail "15: r${R} every job ends" "$(sql "SELECT id, state, paused_reason, paused_until, lost_leases FROM jobs WHERE state IN ('queued','running','paused')")"
    fi
    if [ "${event}" = db ]; then equal "9: r${R} the server stayed up through the outage" "$(restarts kage)" "${RESTARTS_BEFORE}"; fi

    log="$(pages_seen)"
    for name in ${NAMES}; do
        local id job jstate istate ierr ireq rstatus rstate outcome reason asks cred
        id="$(field "${name}" .id)" job="$(field "${name}" .job_id)"
        call GET "/v1/jobs/${job}" '' "${READER}"
        jstate="$(value .state)"
        equal "1: r${R} ${name}: its job is the carried fetch's (origin, items)" "$(value .origin) $(value .items.total)" "sync_overflow 1"
        call GET "/v1/jobs/${job}/items" '' "${READER}"
        istate="$(value '.items[0].state')" ierr="$(value '.items[0].error | tostring')" ireq="$(value '.items[0].request_id')"
        call GET "/v1/results/${id}" '' "${READER}"
        rstatus="${STATUS}" rstate="$(value .state)" outcome="$(value .outcome)" reason="$(value '.reason | tostring')"
        if grep -q -- "${SECRET}" <<< "${BODY}"; then fail "13: r${R} ${name}: the result repeats the credential"; fi
        asks="$(asked "/r${R}-${name}" "${log}")" cred="$(with_cred "/r${R}-${name}" "${log}")"
        SEEN[${name}]="${outcome}:${reason} ${asks}/${cred}"
        note "r${R} ${name}: job ${jstate}, item ${istate} ${ierr}, result HTTP ${rstatus} ${rstate} ${outcome} ${reason}, asked ${asks} (with the credential ${cred}), attempts $(value '[.attempts[]? | "\(.outcome)/\(.reason)"] | join(",")')"
        equal "2: r${R} ${name}: one story (result 200 finished; the item is its request; succeeded exactly when ok)" \
            "${rstatus} ${rstate} $([ "${ireq}" = "${id}" ] && echo same) $([ "${istate}" = succeeded ] && echo ok || echo not)" \
            "200 finished same $([ "${outcome}" = ok ] && echo ok || echo not)"
        echo "${R} ${name} /r${R}-${name} ${asks} ${outcome}:${reason} ${id}" >> "${WORK}/ledger"
    done
}

# cell <expectation> <name> <pattern of "outcome:reason asks/with-credential">
cell() {
    if [[ "${SEEN[$2]:-}" =~ ^($3)$ ]]; then
        pass "$1: r${R} $2 came to ${SEEN[$2]:-}"
    else
        fail "$1: r${R} $2" "expected: $3"$'\n'"got: ${SEEN[$2]:-}"
    fi
}
declare -A SEEN

TWICE='{"times":[{"status":503,"delay_ms":7000},{}]}'

round 0 none 18000 20000 "${TWICE}"
cell 2 blk 'ok:null 1/0'
cell 2 qc 'ok:null 1/1'
cell 2 qp 'ok:null 1/0'
cell 12 pc 'ok:null 2/2' # paused, resumed, nothing restarted: made with its credential
cell 2 pp 'ok:null 2/0'
cell 2 uc 'ok:null 1/1'
cell 2 up 'ok:null 1/0'

round 1 cancel 22000 22000 "${TWICE}"
cell 4 qc 'provider_error:cancelled 0/0'
cell 4 qp 'provider_error:cancelled 0/0'
cell 4 pc 'provider_error:cancelled 1/1'
cell 4 pp 'provider_error:cancelled 1/0'
cell 5 uc 'ok:null 1/1'
cell 5 up 'ok:null 1/0'

round 2 disable 22000 22000 "${TWICE}"
# The documents do not say when a disabled key's jobs end (F519): only that
# they end once, tell one story and ask for no page twice.
cell 8 qc '.* (0/0|1/1)'
cell 8 qp '.* (0|1)/0'
cell 8 pc '.* (1/1|2/2)'
cell 8 pp '.* (1|2)/0'
cell 8 uc 'ok:null 1/1'
cell 8 up 'ok:null 1/0'

round 3 kill 25000 25000 "${TWICE}"
cell 11 blk 'ok:null 2/0'
cell 12 qc 'provider_error:interrupted 0/0'
cell 11 qp 'ok:null 1/0'
cell 12 pc 'provider_error:interrupted 1/1'
cell 11 pp 'ok:null 2/0'
cell 12 uc 'provider_error:interrupted 1/1'
cell 11 up 'ok:null 2/0'

RESTARTS_BEFORE="$(restarts kage)"
round 4 db 20000 20000 "${TWICE}"
cell 9 qc 'ok:null 1/1'
cell 9 qp 'ok:null 1/0'
cell 12 pc 'ok:null 2/2'
cell 9 pp 'ok:null 2/0'
cell 10 uc 'ok:null 1/1'
cell 10 up 'ok:null 1/0'

# The deadline: jobs.max_age of its minimum, and a site pause that outlasts it.
equal "13: no line of the log has the credential (before the server is made anew)" "$(klog | grep -c -- "${SECRET}")" 0
setting KAGE__JOBS__MAX_AGE=1m KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=3m KAGE__SCHEDULER__SERVER_ERRORS__MAX_PAUSE=3m
recreate kage > /dev/null 2>&1
ready 180
PAUSE_END=0
round 5 deadline 80000 80000 "${TWICE}"
cell 7 blk 'ok:null 1/0'
cell 6 qc 'provider_error:expired.* 0/0'
cell 6 qp 'provider_error:expired.* 0/0'
cell 6 pc 'provider_error:expired.* 1/1'
cell 6 pp 'provider_error:expired.* 1/0'
cell 7 uc 'ok:null 1/1'
cell 7 up 'ok:null 1/0'

# Nothing came later: each result and each count stands as its round saw it.
log="$(pages_seen)"
late=''
while read -r r name path asks seen id; do
    call GET "/v1/results/${id}" '' "${READER}"
    now="$(value .outcome):$(value '.reason | tostring')"
    if [ "$(asked "${path}" "${log}")" != "${asks}" ] || [ "${now}" != "${seen}" ]; then
        late+="r${r} ${name}: asked ${asks} then $(asked "${path}" "${log}"), result ${seen} then ${now}"$'\n'
    fi
done < "${WORK}/ledger"
equal "3: no page was asked for, and no result changed, after its round" "${late}" ""
equal "3: nobody asked for /robots.txt" "$(asked /robots.txt "${log}")" 0

dc exec -T postgres pg_dump --username kage kage > "${WORK}/dump.sql" 2> /dev/null
must equal "13: the dump of the database is one that holds the requests" "$([ "$(grep -c -- '/r0-qc' "${WORK}/dump.sql")" -ge 1 ] && echo yes)" yes
equal "13: no table of the database has the credential" "$(grep -c -- "${SECRET}" "${WORK}/dump.sql")" 0
equal "13: no line of the log has the credential" "$(klog | grep -c -- "${SECRET}")" 0
rm -f "${WORK}/dump.sql"
note "the warnings of the server about carried fetches:"
klog | grep -i -E 'carried|interrupted|lease' | grep -E '"level":"(WARN|ERROR)"' | sed "s/${SECRET}/[the test value]/g" | cut -c 1-400 | head -n 20 | sed 's/^/     | /'

books_as "${READER}"
finish
