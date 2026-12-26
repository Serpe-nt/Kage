#!/usr/bin/env bash
# try: Postgres frozen, stopped and killed for 5 s, 40 s and 3 minutes under batches and a crawl
# limit: 60m
#
# The numbers in the checks are those of "Expected" in agents/077.md.
#
# Three worlds side by side, one for each way the database goes away:
#   pause  its processes are frozen (no answer, no reset)
#   stop   it is shut down and started again
#   kill   its processes are killed and it is started again (crash recovery)
# Each world has one round per outage: 5 s, 40 s, 180 s. In every round the
# outage comes while these are open, each on a site of its own:
#   under  a page under way that answers after the database is back
#   back   a page whose answer comes while the database is away
#   btw    six pages of one site, one after the other (between two pages)
#   end    a job of one page whose answer comes as the database goes
#   crawl  a crawl of nine pages at level 2 (some moment in the middle)
#   acc    a job sent just before the database goes, and one while it is away
# The moment of the outage hangs on the request of `end` as the site logged
# it, moved by a few hundred ms drawn from the seed (QA3_SEED=n draws them
# again). Whether a phase was met is read from the site's log, never assumed.
# The world of `pause` also runs one round with the database left alone, so
# that a page asked twice can be told from a page a crawl asks twice anyway.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"
RESPONDER=8091

now() { date +%s%3N; }
sleep_until() {
    local d=$(($1 - $(now)))
    if [ "${d}" -gt 0 ]; then sleep "$((d / 1000)).$(printf '%03d' $((d % 1000)))"; fi
}
url_of() { echo "http://page-$1.test:${RESPONDER}$2"; }

# --- the witness -------------------------------------------------------------
# From the responder's log: {"<path>": {n, first (ms), times: [ms]}} for the
# paths of one round.
seen_of() {
    jq --compact-output --arg pre "/r$1/" '
        def ms: ((.[0:19] + "Z" | fromdateiso8601) * 1000) + (.[20:23] | tonumber);
        [ .[] | select(.url | startswith($pre)) ] | group_by(.url)
        | map({(.[0].url): {n: length, first: (map(.at | ms) | min), times: (map(.at | ms) | sort)}}) | add // {}'
}
# The paths asked more often than $1 times.
over() { jq --compact-output --argjson most "$1" '[to_entries[] | select(.value.n > $most) | {path: .key, asked: .value.n}]'; }

# --- the pages of a round ----------------------------------------------------
# program <path> <first delay ms> [body]: slow the first time only.
program() {
    local body="${3:-<html><body><h1>Harbour</h1><p>The harbour was quiet in the morning and the letters lay on the table until somebody came to read them.</p></body></html>}"
    page "$(jq --null-input --compact-output --arg path "$1" --argjson ms "$2" --arg body "${body}" \
        '{path: $path, times: [ {body: $body, delay_ms: $ms, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "max-age=900"}},
                                 {body: $body, delay_ms: 300, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "max-age=900"}} ]}')"
}
delay_under() { if [ "$1" -ge 100 ]; then echo 90000; elif [ "$1" -eq 0 ]; then echo 9000; else echo $(($1 * 1000 + 20000)); fi; }
program_round() { # <r> <outage s>
    local r="$1" n links='' body
    program "/r${r}/under" "$(delay_under "$2")"
    program "/r${r}/back" 9000
    program "/r${r}/end" 6000
    for n in 1 2 3 4 5 6; do program "/r${r}/btw${n}" 2000; done
    for n in 1 2 3 4 5 6 7 8; do links+="<li><a href=\"/r${r}/c${n}\">The letter number ${n}</a></li>"; done
    for n in 0 1 2 3 4 5 6 7 8; do
        body="<html><head><title>Letter ${n}</title></head><body><h1>Letter ${n}</h1><p>The harbour was quiet in the morning and the letters lay on the table until somebody came to read them.</p><ul>${links}</ul></body></html>"
        program "/r${r}/c${n}" 1000 "${body}"
    done
    program "/r${r}/acc1" 300
    program "/r${r}/acc2" 300
}

# --- the jobs ----------------------------------------------------------------
batch_of() { # <url ...>
    jq --null-input --compact-output --arg hook "${HOOKS}/077" --arg secret "${HOOK_SECRET}" \
        '{type: "batch", urls: $ARGS.positional, defaults: {level: 0, timeout_ms: 120000}, webhook: {url: $hook, secret: $secret}}' --args "$@"
}
crawl_of() { # <seed>
    jq --null-input --compact-output --arg seed "$1" --arg hook "${HOOKS}/077" --arg secret "${HOOK_SECRET}" \
        '{type: "crawl", seeds: [$seed], max_pages: 20, max_depth: 3, use_sitemaps: false, defaults: {level: 2, timeout_ms: 120000}, webhook: {url: $hook, secret: $secret}}'
}
# keyed <file> <key> <body>: POST /v1/jobs with an Idempotency-Key; the file
# gets "<status> <ms of the answer> <body>".
keyed() {
    local code
    code="$(curl --silent --max-time 60 --output "$1.body" --write-out '%{http_code}' --request POST \
        --header "Authorization: Bearer $(client)" --header 'Content-Type: application/json' \
        --header "Idempotency-Key: $2" --data-binary "$3" "$(base)/v1/jobs")" || true
    echo "${code} $(now) $(head -c 600 "$1.body" 2> /dev/null)" > "$1"
}
# probe <file> <path> <token>: "<status> <ms of the answer> <took> <body>".
probe() {
    CALL_LIMIT=60 call GET "$2" '' "$3"
    echo "${STATUS} $(now) ${TOOK} $(head -c 600 <<< "${BODY}" | tr '\n' ' ')" > "$1"
}
status_in() { cut -d ' ' -f 1 "$1" 2> /dev/null; }
at_in() { cut -d ' ' -f 2 "$1" 2> /dev/null; }

# told <id ...>: the jobs without an end event under exactly one delivery id.
told() {
    local ids
    ids="$(printf '%s\n' "$@" | jq --raw-input . | jq --slurp --compact-output .)"
    hooks_seen | jq --compact-output --argjson ids "${ids}" '
        . as $d | [ $ids[] as $id
          | [ $d[] | select(.body.job.id == $id and ((.event // "") | test("^job\\.(completed|failed)$"))) ] as $e
          | {job: $id, delivery_ids: ($e | map(.delivery) | unique | length), taken: ($e | map(select(.answered == 204)) | length)}
          | select(.delivery_ids != 1 or .taken < 1) ]'
}
_told() { [ "$(told "$@")" = '[]' ]; }

# --- what goes away ----------------------------------------------------------
away() { # <kind> <container>
    case "$1" in
    pause) docker pause "$2" > /dev/null ;;
    stop) docker stop --time 20 "$2" > /dev/null ;;
    kill) docker kill --signal KILL "$2" > /dev/null ;;
    none) : ;;
    esac
}
restore() { # <kind> <container>
    case "$1" in
    pause) docker unpause "$2" > /dev/null ;;
    stop | kill) docker start "$2" > /dev/null ;;
    none) : ;;
    esac
}

# --- the log of an outage ----------------------------------------------------
log_of_outage() { # <label> <outage s> <cut ms> <restored ms>
    local label="$1" file="${OUT}/log-${WORLD}.tmp" lines rate most
    docker logs --since "$(($3 / 1000)).$(printf '%03d' $(($3 % 1000)))" --until "$(($4 / 1000)).$(printf '%03d' $(($4 % 1000)))" \
        "$(_container kage)" > "${file}" 2>&1
    lines="$(wc -l < "${file}")"
    rate=$((lines / (($4 - $3) / 1000 + 1)))
    note "${label}: ${lines} log lines while the database was away, ${rate} a second; by message:"
    jq --raw-input --raw-output 'fromjson? | "\(.level) \(.fields.message // .message // "-")"' "${file}" 2> /dev/null |
        sort | uniq -c | sort -rn | head -n 12 | cut -c 1-220 | sed 's/^/     | /'
    equal "11 (${label}): no flood, at most 50 lines a second" "$([ "${rate}" -le 50 ] && echo yes)" yes
    most="$(grep "lease could not be renewed\"" "${file}" | grep --only-matching '"job":"[^"]*"' | sort | uniq -c | sort -rn | awk 'NR == 1 { print $1 }')"
    equal "11 (${label}): a lease that cannot be renewed is said once a job (most: ${most:-0})" "$([ "${most:-0}" -le 1 ] && echo yes)" yes
    rm -f "${file}"
}

# --- one round ---------------------------------------------------------------
round() { # <kind> <r> <outage s>
    local kind="$1" r="$2" D="$3" label="$1 $3 s" d="${OUT}/${WORLD}-r$2"
    local pg crawl under btw back end ids=() before t_end jitter cut restored seen snapshot
    mkdir -p "${d}"
    pg="$(_container postgres)"
    echo
    echo "==== ${label} ===="

    job "$(crawl_of "$(url_of e "/r${r}/c0")")"
    crawl="${JOB}"
    _seed_asked() { [ "$(asked "/r${r}/c0")" -ge 1 ]; }
    until_true 90 "${label}: the crawl asked for its seed" _seed_asked
    job "$(batch_of "$(url_of a "/r${r}/under")")"
    under="${JOB}"
    job "$(batch_of "$(url_of c "/r${r}/btw1")" "$(url_of c "/r${r}/btw2")" "$(url_of c "/r${r}/btw3")" \
        "$(url_of c "/r${r}/btw4")" "$(url_of c "/r${r}/btw5")" "$(url_of c "/r${r}/btw6")")"
    btw="${JOB}"
    job "$(batch_of "$(url_of b "/r${r}/back")")"
    back="${JOB}"
    job "$(batch_of "$(url_of d "/r${r}/end")")"
    end="${JOB}"
    if [ -z "${crawl}" ] || [ -z "${under}" ] || [ -z "${btw}" ] || [ -z "${back}" ] || [ -z "${end}" ]; then
        fail "0 (${label}): the five jobs were taken" "HTTP ${STATUS} ${BODY}"
        return
    fi

    t_end=''
    local limit=$((SECONDS + 60))
    while [ -z "${t_end}" ] && [ "${SECONDS}" -lt "${limit}" ]; do
        t_end="$(pages_seen | seen_of "${r}" | jq --raw-output ".\"/r${r}/end\".first // empty")"
        [ -n "${t_end}" ] || sleep 0.2
    done
    if [ -z "${t_end}" ]; then
        not_met "${label}: the page of the job at its end was asked"
        return
    fi
    jitter=$((RANDOM % 500 - 150))
    cut=$((t_end + 6000 + jitter))
    note "${label}: the database goes ${jitter} ms beside the answer of the last page (from the seed)"

    # What is written before the outage is never to be asked for again (7).
    sleep_until $((cut - 2000))
    snapshot="$(sql "SELECT r.url FROM job_items i JOIN requests r ON r.id = i.request_id WHERE i.state = 'succeeded' AND r.url LIKE '%/r${r}/%'")"
    before="$(restarts kage)"
    sleep_until $((cut - 300))
    keyed "${d}/acc1" "077-${r}-1" "$(batch_of "$(url_of f "/r${r}/acc1")")" &
    sleep_until "${cut}"
    cut="$(now)"
    away "${kind}" "${pg}" &

    if [ "${kind}" != none ]; then
        sleep_until $((cut + 1500))
        case "${kind}" in
        pause) equal "0 (${label}): the database is frozen" "$(docker inspect --format '{{.State.Paused}}' "${pg}")" true ;;
        *) until_true 2 "${label}: the database is down" _down "${pg}" ;;
        esac
        keyed "${d}/acc2" "077-${r}-2" "$(batch_of "$(url_of f "/r${r}/acc2")")" &
        probe "${d}/healthz" /healthz '' &
        # A probe that begins after the restore says nothing of the outage.
        # An answer about readiness is reused for 2 s: ask later than that.
        if [ "${D}" -ge 30 ]; then sleep_until $((cut + 5000)); else sleep_until $((cut + 3500)); fi
        probe "${d}/readyz" /readyz '' &
        probe "${d}/get" "/v1/jobs/${under}" "$(client)" &
        sleep_until $((cut + D * 1000))
        restored="$(now)"
        restore "${kind}" "${pg}"
    else
        restored="${cut}"
        keyed "${d}/acc2" "077-${r}-2" "$(batch_of "$(url_of f "/r${r}/acc2")")" &
    fi
    wait

    # --- while it was away ----------------------------------------------------
    if [ "${kind}" != none ]; then
        note "${label}: /healthz    $(cat "${d}/healthz")"
        note "${label}: /readyz     $(cat "${d}/readyz")"
        note "${label}: GET a job   $(cat "${d}/get")"
        note "${label}: job before  $(cat "${d}/acc1")"
        note "${label}: job during  $(cat "${d}/acc2")"
        note "${label}: restored at $((restored - cut)) ms after the cut"
        equal "2 (${label}): /healthz is 200 while the server lives" "$(status_in "${d}/healthz")" 200
        if [ "$(status_in "${d}/readyz")" = 000 ] && [ "$(cut -d ' ' -f 3 "${d}/readyz" | cut -d . -f 1)" -lt 55 ]; then
            # The connection closed: the server went (1) while the probe waited.
            note "${label}: /readyz got no answer, the connection was closed"
        elif [ "$(at_in "${d}/readyz")" -lt "${restored}" ]; then
            equal "2 (${label}): /readyz says 503 and that the database is not there" \
                "$(status_in "${d}/readyz") $(cut -d ' ' -f 4- "${d}/readyz" | jq --raw-output '.checks.database' 2> /dev/null)" "503 false"
        else
            note "${label}: /readyz had no answer before the database was back ($(cut -d ' ' -f 3 "${d}/readyz") s)"
        fi
        case "$(status_in "${d}/get")" in
        503 | 408) pass "3 (${label}): a GET meanwhile is 503 or 408" ;;
        200)
            if [ "$(at_in "${d}/get")" -ge "${restored}" ]; then
                pass "3 (${label}): a GET meanwhile waited and was answered once the database was back"
            else
                fail "3 (${label}): a GET meanwhile is 503 or 408" "$(cat "${d}/get")"
            fi
            ;;
        *) fail "3 (${label}): a GET meanwhile is 503 or 408" "$(cat "${d}/get")" ;;
        esac
    fi
    local one code
    for one in acc1 acc2; do
        code="$(status_in "${d}/${one}")"
        case "${code}" in
        201 | 503 | 500 | 408) pass "4 (${label}): a job sent around the outage (${one}) is answered 201, 503, 500 or 408: ${code}" ;;
        *) fail "4 (${label}): a job sent around the outage (${one}) is answered 201, 503, 500 or 408" "$(cat "${d}/${one}")" ;;
        esac
    done

    # --- when it is back --------------------------------------------------------
    must_ready() { until_true 240 "${label}: the server is ready again by itself" _ready 3; }
    must_ready
    [ "${HELD}" = true ] || fail "5 (${label}): the server is ready again without a hand" "$(klog | tail -n 15)"
    local died
    died="$(docker events --since "$((cut / 1000))" --until "$(date +%s)" --filter "container=$(_container kage)" --filter event=die \
        --format '{{index .Actor.Attributes "exitCode"}}' | tr '\n' ' ')"
    local restarted=$(($(restarts kage) - before))
    note "${label}: the server was restarted ${restarted} times; it exited with: ${died:-never}"
    if [ "${D}" -le 5 ]; then
        equal "1 (${label}): an outage of 5 s does not restart the server" "${restarted}" 0
    elif [ "${D}" -ge 100 ]; then
        equal "1 (${label}): an outage of 3 minutes stops the server, with exit code 75" "${died%% *}" 75
    elif [ "${restarted}" -gt 0 ]; then
        equal "1 (${label}): a server that stopped did it for the lock, with exit code 75" "${died%% *}" 75
    fi

    for one in acc1 acc2; do
        keyed "${d}/${one}.again" "077-${r}-${one: -1}" "$(batch_of "$(url_of f "/r${r}/${one}")")"
        code="$(status_in "${d}/${one}.again")"
        local id
        id="$(cut -d ' ' -f 3- "${d}/${one}.again" | jq --raw-output '.id // empty' 2> /dev/null)"
        case "${code}" in
        200 | 201) pass "4 (${label}): ${one} sent again under its key is taken: ${code}" ;;
        *) fail "4 (${label}): ${one} sent again under its key is taken" "$(cat "${d}/${one}.again")" ;;
        esac
        equal "4 (${label}): and there is exactly one job of ${one}" \
            "$(sql "SELECT count(DISTINCT job_id) FROM job_items WHERE input->>'url' = '$(url_of f "/r${r}/${one}")'")" 1
        [ -n "${id}" ] && ids+=("${id}")
    done
    ids+=("${crawl}" "${under}" "${btw}" "${back}" "${end}")

    # One wait for all of them: a job that stands still does not cost each other its own.
    local by=$((SECONDS + 420)) left
    for one in "${ids[@]}"; do
        left=$((by - SECONDS))
        [ "${left}" -gt 5 ] || left=5
        job_end "${one}" "${left}"
        check "6 (${label}): the job succeeded, nothing of it failed" \
            '.state == "succeeded"' "${BODY}"
    done
    local open
    open="$(sql "SELECT j.kind, i.seq, i.state, i.error, r.url, (SELECT string_agg(a.n || ':' || a.outcome || ':' || coalesce(a.reason, ''), ' ' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id) FROM job_items i JOIN jobs j ON j.id = i.job_id LEFT JOIN requests r ON r.id = i.request_id WHERE i.state <> 'succeeded' AND (i.input->>'url' LIKE '%/r${r}/%' OR r.url LIKE '%/r${r}/%')")"
    equal "6 (${label}): every item succeeded" "${open}" ''
    equal "6 (${label}): the crawl has its nine pages" \
        "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${crawl}' AND state = 'succeeded'")" 9

    seen="$(pages_seen | seen_of "${r}")"
    note "${label}: the pages, asked (ms from the cut):"
    jq --raw-output --argjson cut "${cut}" 'to_entries[] | "\(.key) \(.value.times | map(. - $cut) | join(" "))"' <<< "${seen}" | sed 's/^/     | /'
    note "${label}: what the record says of the pages asked twice:"
    sql "SELECT r.url, a.n, a.outcome, a.reason FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%/r${r}/%' AND (a.n > 1 OR a.outcome <> 'ok') ORDER BY 1, 2" | sed 's/^/     | /'
    klog | grep --fixed-strings -e 'could not be written; it waits' -e 'given back once its pages' -e 'could not be worked' |
        tail -n 8 | cut -c 1-420 | sed 's/^/     | /'

    if [ "${kind}" != none ]; then
        # Was each moment met?
        met() { if [ "$(jq --argjson cut "${cut}" --argjson back "${restored}" "$2" <<< "${seen}")" = true ]; then pass "0 (${label}): met: $1"; else not_met "${label}: $1"; fi; }
        met "a page was under way" ".\"/r${r}/under\".first < \$cut and .\"/r${r}/under\".first + $(delay_under "${D}") > \$cut"
        met "a page's answer came while the database was away" ".\"/r${r}/back\".first + 9000 > \$cut and .\"/r${r}/back\".first + 9000 < \$back"
        met "the batch of six was in the middle" "([to_entries[] | select(.key | test(\"/btw\")) | .value.first] | min < \$cut and max > \$cut)"
        met "a job's last answer came as the database went" "(.\"/r${r}/end\".first + 6000 - \$cut) | fabs <= 1500"
        met "the crawl was in the middle" "([to_entries[] | select(.key | test(\"/c[0-9]\")) | .value.first] | min < \$cut and max > \$cut)"
    fi

    equal "9 (${label}): no page was asked more than twice" "$(over 2 <<< "${seen}")" '[]'
    local again='' path
    while read -r path; do
        [ -n "${path}" ] || continue
        path="${path#http://page-?.test:${RESPONDER}}"
        [ "$(jq ".\"${path}\".n" <<< "${seen}")" = 1 ] || again+="${path} "
    done <<< "${snapshot}"
    note "${label}: $(grep -c . <<< "${snapshot}") pages were written before the outage"
    equal "7 (${label}): a page written before the outage was not asked again" "${again}" ''
    if [ "${kind}" != none ] && [ "${restarted}" = 0 ]; then
        local late
        late="$(jq --compact-output --argjson back "$((restored + 1000))" --argjson under "$(delay_under "${D}")" --arg r "/r${r}/" '
            def delay: if . == $r + "under" then $under elif . == $r + "back" then 9000 elif . == $r + "end" then 6000
                elif test("/btw") then 2000 elif test("/c[0-9]") then 1000 else 300 end;
            [to_entries[] | select(.value.first + (.key | delay) > $back and .value.n > 1) | {path: .key, asked: .value.n}]' <<< "${seen}")"
        equal "8 (${label}): an answer that came after the database was back was asked for once" "${late}" '[]'
    fi
    if [ "${kind}" = pause ] && [ "${D}" -le 5 ]; then
        equal "13 (${label}): a write that only waited has no page asked twice" "$(over 1 <<< "${seen}")" '[]'
    fi
    if [ "${kind}" = none ]; then
        equal "0 (${label}): with the database left alone every page is asked once" "$(over 1 <<< "${seen}")" '[]'
        equal "0 (${label}): and all 20 of them" "$(jq length <<< "${seen}")" 20
    fi

    until_true 120 "${label}: every job's end has arrived" _told "${ids[@]}"
    equal "10 (${label}): each job's end is told, under one delivery id" "$(told "${ids[@]}")" '[]'
    note "${label}: end events taken more than once: $(hooks_seen | jq '[.[] | select(.answered == 204 and (.event | test("^job\\.(completed|failed)$")))] | group_by(.delivery) | map(select(length > 1)) | length')"
    if [ "${kind}" != none ]; then log_of_outage "${label}" "${D}" "${cut}" "${restored}"; fi
}
_down() { [ "$(docker inspect --format '{{.State.Running}}' "$1")" = false ]; }

# --- one world ---------------------------------------------------------------
# run_world <name> <kind>: its rounds; the counts go to a file.
run_world() {
    WORLD="$1"
    local kind="$2" pg r=1 D rounds="5 40 180"
    _held=0 _failed=0 _unmet=0
    RANDOM=$((SEED + ${#2}))
    pg="$(_container postgres)"
    # Never leave a database frozen or down behind.
    trap 'docker unpause "'"${pg}"'" > /dev/null 2>&1; docker start "'"${pg}"'" > /dev/null 2>&1' EXIT
    if [ "${kind}" = pause ]; then
        program_round 0 0
        round none 0 0
    fi
    for D in ${rounds}; do program_round "${r}" "${D}"; r=$((r + 1)); done
    r=1
    for D in ${rounds}; do
        round "${kind}" "${r}" "${D}"
        r=$((r + 1))
    done
    echo
    equal "12: robots.txt was never asked for" "$(pages_seen | jq '[.[] | select(.url | startswith("/robots.txt"))] | length')" 0
    books 300
    klog kage > "${OUT}/kage-${WORLD}.log"
    klog postgres > "${OUT}/postgres-${WORLD}.log"
    echo "${_held} ${_failed} ${_unmet}" > "${OUT}/counts-${WORLD}"
}

# The judge sees a fault when there is one.
FAKE='[{"url":"/r9/a","at":"2026-01-01T00:00:00.100Z"},{"url":"/r9/a","at":"2026-01-01T00:00:01.000Z"},{"url":"/r9/a","at":"2026-01-01T00:00:02.000Z"},{"url":"/r9/b","at":"2026-01-01T00:00:00.000Z"}]'
equal "0: the witness counts a page asked three times" "$(seen_of 9 <<< "${FAKE}" | over 2)" '[{"path":"/r9/a","asked":3}]'
equal "0: and reads its first moment to the millisecond" "$(seen_of 9 <<< "${FAKE}" | jq '."/r9/a".first % 1000')" 100

SETTINGS=(KAGE__JOBS__LEASE=1m KAGE__JOBS__MAX_OPEN_PER_KEY=100 KAGE__JOBS__MAX_RUNNING=16 KAGE__JOBS__MAX_ITEMS_IN_FLIGHT=48)
# The first alone: it makes the secrets the others find.
WORLDS=()
if WORLD=p up "${SETTINGS[@]}"; then WORLDS+=(p:pause); fi
(WORLD=s up "${SETTINGS[@]}") > "${OUT}/up-s.log" 2>&1 &
up_s=$!
(WORLD=k up "${SETTINGS[@]}") > "${OUT}/up-k.log" 2>&1 &
up_k=$!
if wait "${up_s}"; then WORLDS+=(s:stop); fi
if wait "${up_k}"; then WORLDS+=(k:kill); fi
cat "${OUT}/up-s.log" "${OUT}/up-k.log"
if [ "${#WORLDS[@]}" -eq 0 ]; then exit 3; fi

for one in "${WORLDS[@]}"; do
    run_world "${one%%:*}" "${one##*:}" > "${OUT}/world-${one%%:*}.log" 2>&1 &
done
wait

came=0
for one in "${WORLDS[@]}"; do
    echo
    echo "######## the world of: ${one##*:} ########"
    cat "${OUT}/world-${one%%:*}.log"
    if [ -f "${OUT}/counts-${one%%:*}" ]; then
        read -r held failed unmet < "${OUT}/counts-${one%%:*}"
        _held=$((_held + held)) _failed=$((_failed + failed)) _unmet=$((_unmet + unmet))
        came=$((came + 1))
    else
        fail "0: the rounds of ${one##*:} ran to their end"
    fi
done
if [ "${came}" -lt 3 ]; then not_met "all three worlds ran their rounds (${came} of 3)"; fi
finish
