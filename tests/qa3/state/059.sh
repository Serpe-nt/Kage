#!/usr/bin/env bash
# try: each of five tables is locked for 60 s while pages are under way, with new fetches, a new job, a cancel and reads meanwhile
# limit: 25m
#
# One table after the other is taken in ACCESS EXCLUSIVE mode: attempts,
# results, jobs, persona_domain_state, domain_breakers. Before the lock a fetch
# (level 1), a batch of one page and a batch of three (the one to be cancelled)
# are under way; their sites answer while the table is locked. During the lock
# come a cancel, reads, a new fetch and a new job. No page may be asked for
# twice, nothing may be lost, and what needs no locked table goes on. The
# numbers of the checks are the sentences of the try's notes.
#
# F522 (known): a long lock fails a page that was never asked for. Such a page
# is named and skipped, not failed.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

T="$(mktemp --directory)"
RESTARTS="$(restarts kage)"
PIDS=()

# <path> <delay in ms>: what the responder says to it, on any host; * is every other.
says() { page "{\"path\":\"$1\",\"body\":\"<h1>A page</h1><p>A page with some words to read, and a few more.</p>\",\"delay_ms\":$2}"; }
# <pattern of a whole path>: the responder was asked for such a page.
seen() { pages_seen | jq --exit-status --arg p "^$1\$" 'any(.[]; .url | test($p))'; }

# --- the lock --------------------------------------------------------------

hold() {
    sql "BEGIN; LOCK TABLE $1 IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(60); COMMIT;" > "${OUT}/lock-$1.txt" 2>&1 &
    LOCK_PID=$!
}
held() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE relation = '$1'::regclass AND mode = 'AccessExclusiveLock' AND granted")" = 1 ]; }
# <table>: the statements of Kage's that wait for it now, one a line.
waiting() {
    sql "SELECT regexp_replace(left(a.query, 90), '\s+', ' ', 'g') FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid WHERE l.relation = '$1'::regclass AND NOT l.granted AND a.application_name LIKE 'kage %'"
}
none_waits() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock'")" = 0 ]; }

# --- calls in the background -----------------------------------------------

# <name> <method> <path> [json] [token]: a call whose answer goes to files.
later() {
    local name="$1"
    shift
    (
        CALL_LIMIT=200 call "$@"
        echo "${STATUS} ${TOOK}" > "${T}/${name}"
        printf '%s' "${BODY}" > "${T}/${name}.body"
    ) &
    PIDS+=($!)
}
# <name> <idempotency key> <json>: POST /v1/jobs under that key, to the same files.
keyed() {
    local answer
    answer="$(curl --silent --max-time 100 --output "${T}/$1.body" --write-out '%{http_code} %{time_total}' \
        --header "Authorization: Bearer $(client)" --header "Idempotency-Key: $2" \
        --header 'Content-Type: application/json' --data-binary "$3" "$(base)/v1/jobs")" || true
    echo "${answer}" > "${T}/$1"
}
status_of() { cut -d ' ' -f 1 "${T}/$1"; }
took_of() { cut -d ' ' -f 2 "${T}/$1"; }
body_of() { cat "${T}/$1.body" 2> /dev/null; }
# <name> <jq expression>: of that answer's body.
of() { value "$2" "$(body_of "$1")"; }
# <name>: the answer in a few words.
said() {
    echo "HTTP $(status_of "$1") after $(took_of "$1") s $(of "$1" '{code, state, outcome, reason, id} | del(.[] | nulls)' | tr -d '\n ')"
}
# <name>: refused as a database that cannot answer now is.
refused() {
    case "$(status_of "$1") $(of "$1" .code)" in
    "503 unavailable" | "408 request_timeout") return 0 ;;
    esac
    return 1
}
# <name> <what>: 200 within 10 s, the lock notwithstanding.
at_once() {
    local took
    took="$(took_of "$1")"
    if [ "$(status_of "$1")" = 200 ] && [ "${took%.*}" -lt 10 ]; then pass "$2"; else fail "$2" "$(said "$1")"; fi
}
# <name> <what>: answered, or refused so that it may be sent again.
answered_or_refused() {
    if [ "$(status_of "$1")" = 200 ] || refused "$1"; then pass "$2"; else fail "$2" "$(said "$1") $(body_of "$1" | head -c 400)"; fi
}

# --- what is stored ----------------------------------------------------------

# <prefix>: url|results|attempts that asked|outcome|finished|every attempt, one row a
# request of the phase. An attempt that ends store_unavailable asked nothing.
stored() {
    sql "SELECT r.url, (SELECT count(*) FROM results s WHERE s.request_id = r.id),
            (SELECT count(*) FROM attempts a WHERE a.request_id = r.id AND a.reason IS DISTINCT FROM 'store_unavailable'),
            coalesce(r.outcome, '-'), r.finished_at IS NOT NULL,
            (SELECT string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason, '-'), ' ' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id)
        FROM requests r WHERE r.url LIKE '%/$1-%' ORDER BY r.url, r.created_at"
}
# <job>: path|state|error, one row an item.
items_of() {
    sql "SELECT regexp_replace(i.input->>'url', '^.*/', '/'), i.state, coalesce(i.error, '-') FROM job_items i WHERE i.job_id = '$1' ORDER BY i.seq"
}

# --- one table ---------------------------------------------------------------

# <table> <prefix of its pages>
phase() {
    local table="$1" p="$2" n k c j first again before_lock new_while_held=no deadline entries k_seen f_seen
    local path state error times rows bad lost all answered_pages
    echo "==> ${table}"
    PIDS=()
    # Within the attempt's own limits: 30 s on the http path, 60 s in a browser.
    says "/${p}-f" 25000
    for n in k c1 c2 c3; do says "/${p}-${n}" 35000; done

    # The browser's page first: a new context takes longer than the http path.
    job "{\"type\":\"batch\",\"urls\":[\"http://page-b.test:8091/${p}-k\"],\"defaults\":{\"level\":2}}"
    must expect 201 "${p}: the batch of one page is taken"
    k="${JOB}"
    must until_true 90 "${p}: its page is under way" seen "/${p}-k"
    k_seen="${SECONDS}"
    later "${p}-f" POST /v1/fetch "{\"url\":\"http://page-a.test:8091/${p}-f\",\"level\":1}"
    must until_true 60 "${p}: the fetch's page is under way" seen "/${p}-f"
    f_seen="${SECONDS}"
    job "{\"type\":\"batch\",\"urls\":[\"http://page-c.test:8091/${p}-c1\",\"http://page-d.test:8091/${p}-c2\",\"http://page-e.test:8091/${p}-c3\"],\"defaults\":{\"level\":2}}"
    must expect 201 "${p}: the batch of three pages is taken"
    c="${JOB}"
    until_true 90 "${p}: a page of the batch to be cancelled is under way" seen "/${p}-c[1-3]"
    before_lock="$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%/${p}-%'")"
    note "${p}: jobs ${k} (one page) and ${c} (to be cancelled)"

    hold "${table}"
    must until_true 20 "the lock on ${table} is held" held "${table}"
    note "locked at $(date -u +%T), with ${before_lock} attempts of this phase written before"
    if [ "${before_lock}" != 0 ] || [ $((SECONDS - k_seen)) -ge 33 ] || [ $((SECONDS - f_seen)) -ge 23 ]; then
        not_met "${p}: the lock came before the sites answered (${before_lock} attempts written; $((SECONDS - k_seen)) s and $((SECONDS - f_seen)) s after the pages were asked)"
    fi

    later "${p}-health" GET /healthz '' ''
    later "${p}-ready" GET /readyz '' ''
    later "${p}-cancel" POST "/v1/jobs/${c}/cancel"
    later "${p}-job" GET "/v1/jobs/${k}"
    later "${p}-items" GET "/v1/jobs/${k}/items"
    later "${p}-result" GET "/v1/results/${WARM}"
    later "${p}-n" POST /v1/fetch "{\"url\":\"http://page-f.test:8091/${p}-n\",\"level\":1}"
    j="{\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/${p}-j\"],\"defaults\":{\"level\":2}}"
    keyed "${p}-j1" "t059-${p}" "${j}" &
    PIDS+=($!)

    : > "${T}/${p}-waiting"
    deadline=$((SECONDS + 150))
    while held "${table}" && [ "${SECONDS}" -lt "${deadline}" ]; do
        waiting "${table}" >> "${T}/${p}-waiting"
        if [ "${new_while_held}" = no ] && seen "/${p}-n" > /dev/null && held "${table}"; then new_while_held=yes; fi
        sleep 2
    done
    wait "${LOCK_PID}"
    note "unlocked at $(date -u +%T); psql said: $(tr '\n' ' ' < "${OUT}/lock-${table}.txt")"
    note "statements of Kage's seen waiting for ${table} (times seen, statement):"
    grep . "${T}/${p}-waiting" | sort | uniq -c | head -n 20 | sed 's/^/     | /'
    if grep --quiet . "${T}/${p}-waiting"; then pass "${p}: something of Kage's met the lock"; else not_met "${p}: something of Kage's met the lock on ${table}"; fi

    # The cancel is sent again at once: what is left to cancel is still there.
    CALL_LIMIT=60 call POST "/v1/jobs/${c}/cancel"
    expect 200 "5. ${table}: the cancel sent again after the lock is answered 200"
    check "5. ${table}: and the job has the cancel" '.cancel_requested == true or .state == "cancelled"'
    wait "${PIDS[@]}"

    note "${p} under the lock: healthz $(said "${p}-health"); readyz $(said "${p}-ready")"
    note "  cancel $(said "${p}-cancel")"
    note "  job $(said "${p}-job"); items $(said "${p}-items"); an older result $(said "${p}-result")"
    note "  the fetch under way $(said "${p}-f")"
    note "  a new fetch $(said "${p}-n"); a new job $(said "${p}-j1")"
    note "  the new fetch's page was asked while the lock was held: ${new_while_held}"

    at_once "${p}-health" "8. ${table}: /healthz answers 200 under the lock"
    at_once "${p}-ready" "8. ${table}: /readyz answers 200 under the lock"
    case "${table}" in
    jobs)
        answered_or_refused "${p}-cancel" "5. ${table}: the cancel under the lock is answered, or 503/408"
        answered_or_refused "${p}-job" "7. ${table}: the read of a job is answered, or 503/408"
        answered_or_refused "${p}-items" "7. ${table}: the read of its items is answered, or 503/408"
        answered_or_refused "${p}-result" "7. ${table}: the read of a result is answered, or 503/408"
        ;;
    attempts | results)
        at_once "${p}-cancel" "8. ${table}: a cancel is answered at once"
        at_once "${p}-job" "8. ${table}: the read of a job is answered at once"
        answered_or_refused "${p}-items" "7. ${table}: the read of a job's items is answered, or 503/408"
        answered_or_refused "${p}-result" "7. ${table}: the read of a result is answered, or 503/408"
        ;;
    *)
        at_once "${p}-cancel" "8. ${table}: a cancel is answered at once"
        at_once "${p}-job" "8. ${table}: the read of a job is answered at once"
        at_once "${p}-items" "8. ${table}: the read of a job's items is answered at once"
        at_once "${p}-result" "8. ${table}: the read of a result is answered at once"
        ;;
    esac

    # The fetch that was under way.
    if [ "$(status_of "${p}-f")" = 200 ] && [ "$(of "${p}-f" .outcome)" = ok ]; then
        pass "3. ${table}: the fetch under way ends 200 ok"
        CALL_LIMIT=20 call GET "/v1/results/$(of "${p}-f" .id)"
        if [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]; then
            pass "3. ${table}: and its result can be read"
        else
            fail "3. ${table}: and its result can be read" "HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"
        fi
    else
        fail "3. ${table}: the fetch under way ends 200 ok" "$(said "${p}-f") $(body_of "${p}-f" | head -c 600)"
    fi

    # The new fetch: done and asked once, or refused and not asked.
    times="$(asked "/${p}-n")"
    if [ "$(status_of "${p}-n")" = 200 ] && [ "$(of "${p}-n" .outcome)" = ok ] && [ "${times}" = 1 ]; then
        pass "9. ${table}: the new fetch was made, its page asked once"
    elif refused "${p}-n" && [ "${times}" = 0 ]; then
        pass "9. ${table}: the new fetch was refused, its site not asked"
    elif [ "$(status_of "${p}-n")" = 200 ] && [ "$(of "${p}-n" .outcome)" = provider_error ] && [ "${times}" = 0 ]; then
        skip "9. ${table}: the new fetch failed, never asked for: F522 (reason $(of "${p}-n" .reason))"
    else
        fail "9. ${table}: the new fetch is made once or refused unasked (asked 0 times may be F522)" "$(said "${p}-n"), site asked ${times} times"
    fi
    if refused "${p}-n"; then
        equal "9. ${table}: nothing is stored of the refused fetch" \
            "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/${p}-n'")" 0
    fi
    case "${table}" in
    attempts | results)
        equal "8. ${table}: a new page is asked while the table is still locked" "${new_while_held}" yes
        ;;
    esac

    # The new job: the same request again after the lock is one job.
    first="$(status_of "${p}-j1")"
    if [ "${table}" != jobs ]; then
        if [ "${first}" = 201 ] && [ "$(took_of "${p}-j1" | cut -d . -f 1)" -lt 10 ]; then
            pass "8. ${table}: a job is accepted at once under the lock"
        else
            fail "8. ${table}: a job is accepted at once under the lock" "$(said "${p}-j1")"
        fi
    elif [ "${first}" = 201 ] || refused "${p}-j1"; then
        pass "9. ${table}: a job sent under the lock is accepted, or 503/408"
    else
        fail "9. ${table}: a job sent under the lock is accepted, or 503/408" "$(said "${p}-j1") $(body_of "${p}-j1" | head -c 400)"
    fi
    keyed "${p}-j2" "t059-${p}" "${j}"
    again="$(status_of "${p}-j2")"
    note "  the same job again: $(said "${p}-j2")"
    case "${first} ${again}" in
    "201 200")
        equal "9. ${table}: the same key again gives the same job" "$(of "${p}-j2" .id)" "$(of "${p}-j1" .id)"
        ;;
    "503 201" | "408 201" | "408 200") pass "9. ${table}: the same key again after a refusal is answered ${again}" ;;
    *) fail "9. ${table}: the same key again after the lock" "first ${first}, then ${again}: $(body_of "${p}-j2" | head -c 400)" ;;
    esac
    j="$(of "${p}-j2" .id)"
    equal "9. ${table}: there is one job under that key" "$(sql "SELECT count(*) FROM jobs WHERE idempotency_key = 't059-${p}'")" 1

    job_end "${k}" 300
    check "4. ${table}: the batch of one page succeeded" '.state == "succeeded" and .items.succeeded == 1'
    job_end "${c}" 300
    check "6. ${table}: the cancelled batch ends cancelled" '.state == "cancelled"'
    if [ -n "${j}" ]; then
        job_end "${j}" 300
        state="$(value .state)"
    else
        state="none: no job was made"
    fi
    if [ "${state}" = succeeded ]; then
        pass "4. ${table}: the job sent during the lock succeeded"
    elif [ "$(asked "/${p}-j")" = 0 ] && [ "${state}" = failed ]; then
        skip "4. ${table}: the job sent during the lock failed, its page never asked for: F522 ($(items_of "${j}"))"
    else
        fail "4. ${table}: the job sent during the lock succeeded" "state ${state}, page asked $(asked "/${p}-j") times, items: $(items_of "${j}")"
    fi

    # Every item of the cancelled batch: finished and asked once, or cancelled unasked.
    bad=""
    # Read once: asking the responder inside the loop would take the loop's input.
    all="$(pages_seen)"
    entries="$(items_of "${c}")"
    while IFS='|' read -r path state error; do
        [ -n "${path}" ] || continue
        times="$(asked "${path}" "${all}")"
        note "  item of the cancelled batch ${path}: ${state} ${error}, asked ${times}"
        case "${state} ${times}" in
        "succeeded 1" | "cancelled 0") ;;
        "failed 0") note "  ${path} failed without being asked: F522" ;;
        *) bad="${bad} ${path}:${state}:${error}:asked-${times}" ;;
        esac
    done <<< "${entries}"
    equal "6. ${table}: each page of the cancelled batch is finished and asked once, or cancelled and not asked" "${bad}" ""

    # Nothing is lost: every page a site was asked for has its one result.
    rows="$(stored "${p}")"
    note "stored (url|results|attempts that asked|outcome|finished|every attempt):"
    sed 's/^/     | /' <<< "${rows}"
    lost=""
    answered_pages="$(jq --raw-output '.[] | "\(.host):8091\(.url)"' <<< "${all}" | grep "/${p}-" | sort --unique)"
    while read -r path; do
        [ -n "${path}" ] || continue
        if ! grep --quiet --fixed-strings "http://${path}|1|1|ok|t|" <<< "${rows}"; then lost="${lost} ${path}"; fi
    done <<< "${answered_pages}"
    equal "10. ${table}: every page its site was asked for is stored ok, with one attempt and one result" "${lost}" ""
    equal "4. ${table}: no request of the phase stays open" \
        "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/${p}-%' AND finished_at IS NULL")" 0
    equal "2. ${table}: no page of the phase was asked for twice" \
        "$(pages_seen | jq --raw-output '.[].url' | grep "^/${p}-" | sort | uniq -d | tr '\n' ' ')" ""
    for n in f k; do
        equal "1. ${table}: the page /${p}-${n}, under way as the lock came, was asked once" "$(asked "/${p}-${n}")" 1
    done

    # Reads once the lock is gone.
    CALL_LIMIT=20 call GET "/v1/jobs/${k}"
    expect 200 "7. ${table}: after the lock the job is read"
    CALL_LIMIT=20 call GET "/v1/jobs/${k}/items"
    expect 200 "7. ${table}: after the lock its items are read"
    CALL_LIMIT=20 call GET "/v1/results/${WARM}"
    expect 200 "7. ${table}: after the lock the older result is read"
    until_true 60 "${p}: nothing of Kage's waits for a lock any more" none_waits
}

says '*' 1000
fetch http://page-b.test:8091/warm-1 1
must expect 200 "a fetch before the first lock"
must check "it is ok" '.outcome == "ok"'
WARM="$(value .id)"

phase attempts att
phase results res
phase jobs job
phase persona_domain_state pds
phase domain_breakers brk

echo "==> afterwards"
equal "2. no page was asked for twice in the whole run" \
    "$(pages_seen | jq --raw-output '.[].url' | grep -E '^/(warm|att|res|job|pds|brk)-' | sort | uniq -d | tr '\n' ' ')" ""
equal "no request of a key stays open" \
    "$(sql "SELECT id, url FROM requests WHERE finished_at IS NULL AND api_key_id IS NOT NULL" | tr '\n' ' ')" ""
equal "no job stays open" "$(sql "SELECT id, state FROM jobs WHERE finished_at IS NULL" | tr '\n' ' ')" ""
equal "the server did not exit meanwhile" "$(restarts kage)" "${RESTARTS}"
log="$(klog kage)"
equal "the server did not panic" "$(grep -c 'panicked' <<< "${log}")" 0
note "statements Postgres ended at its limit (with what follows them in its log):"
klog postgres | grep -A 3 'canceling statement' | head -n 80 | cut -c 1-220 | sed 's/^/     | /'
note "the server's warnings and errors, first 30:"
grep -E '"level":"(WARN|ERROR)"| (WARN|ERROR) ' <<< "${log}" | head -n 30 | cut -c 1-400 | sed 's/^/     | /'
finish
