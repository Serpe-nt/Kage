#!/usr/bin/env bash
# try: kage is killed under a flow that only reads and started again, once and twice over, per engine: run again, one result, no doubled steps, request and job closed
# limit: 60m
set -uo pipefail
source "${QA3}/lib.sh"

# The page of a name: tall enough to scroll, with the element the flow waits for.
document() {
    printf '<!doctype html><meta charset="utf-8"><title>%s</title><h1>%s</h1>' "$1" "$1"
    local i
    for i in $(seq 1 60); do printf '<p>Line %s of a page that is there to be read and scrolled through.</p>' "$i"; done
    printf '<p id="end">the end</p>'
}
# visits <path> <name>: every request for the path gets a page with the next number.
visits() {
    local n
    page "$(for n in 1 2 3 4 5 6 7 8; do jq --null-input --arg body "$(document "$2 visit-$n")" '{body: $body}'; done |
        jq --slurp --compact-output --arg path "$1" '{path: $path, times: .}')"
}
programme() { # <prefix>
    visits "/$1-one" page-one && visits "/$1-two" page-two && visits "/$1-hold" page-hold && visits "/$1-tail" page-tail
}
# flow <engine> <site> <prefix> <how long the third page is held, ms>
# Nothing in it acts: it opens, scrolls, goes back, waits and captures.
flow() {
    jq --null-input --compact-output --arg engine "$1" --arg base "$2" --arg p "$3" --argjson ms "$4" \
        --arg hook "${HOOKS}/qa3-055" --arg secret "${HOOK_SECRET}" '{
        type: "flow", level: 3, timeout_ms: 150000, persona: {engines: [$engine]}, behavior: {dwell_ms: 3000},
        webhook: {url: $hook, secret: $secret},
        actions: [
            {action: "goto", url: "\($base)/\($p)-one"},
            {action: "scroll", depth: 0.6},
            {action: "extract"},
            {action: "goto", url: "\($base)/\($p)-two"},
            {action: "back"},
            {action: "wait_for", url: "**/\($p)-one"},
            {action: "goto", url: "\($base)/\($p)-hold"},
            {action: "wait_for", ms: $ms},
            {action: "wait_for", selector: "#end"},
            {action: "extract"},
            {action: "goto", url: "\($base)/\($p)-tail"},
            {action: "extract"}
        ]}'
}
brief_items() { jq --compact-output '.items[] | {seq, state, action: .step.action, ok: .step.ok, step_error: .step.error, error, request_id}' <<< "$1" 2> /dev/null; }
brief_attempts() { jq --compact-output '.attempts[] | {n, engine, persona, outcome, reason, status, total_ms}' <<< "$1" 2> /dev/null; }
# number <query>: what the database counts.
number() { sql "$1" | tr -d '[:space:]'; }
# within <seconds> <command ...>: true as soon as the command is. What it waits
# for is checked afterwards: nothing is judged here.
within() {
    local end=$((SECONDS + $1))
    shift
    while ! "$@" > /dev/null 2>&1; do
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 1
    done
}
serving() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
# The deliveries of one job's events, as the receiver recorded them.
deliveries_of() { hooks_seen | jq --compact-output --arg job "$1" '[.[] | select(.body.job.id == $job)]'; }
told() { [ "$(deliveries_of "${JOB}" | jq '[.[] | select(.answered == 204 and .event != "job.progress")] | length')" -ge 1 ]; }

# What one needs to judge a part that did not hold.
evidence() { # <engine>
    echo "     ----- evidence, $1 -----"
    if [ -n "${JOB:-}" ]; then
        call GET "/v1/jobs/${JOB}"
        note "job: ${BODY:0:2000}"
        call GET "/v1/jobs/${JOB}/items?results=false"
        brief_items "${BODY}" | sed 's/^/     | /'
        sql "SELECT state, lost_leases, finished_at FROM jobs WHERE id = '${JOB}'" | sed 's/^/     | job row: /'
        sql "SELECT a.n, a.engine, a.outcome, a.reason, a.started_at, a.finished_at FROM attempts a JOIN requests q ON q.id = a.request_id WHERE q.job_id = '${JOB}' ORDER BY a.started_at" | sed 's/^/     | attempt: /'
    fi
    echo "     ----- kage, warnings and errors"
    klog kage | grep --extended-regexp 'WARN|ERROR|"warn"|"error"' | tail -n 30 | cut -c 1-600
    echo "     ----- browser-$1, the last lines"
    klog "browser-$1" | tail -n 30 | cut -c 1-600
}

# The ordinary case: nothing dies. It shows that the bench and the flow work.
ordinary() { # <engine> <site>
    local engine="$1" site="$2" p="$1-plain"
    JOB=''
    programme "${p}" || return
    echo "==> ${engine}: the ordinary case, nothing dies"
    job "$(flow "${engine}" "${site}" "${p}" 1000)"
    if [ -z "${JOB}" ]; then fail "${engine}: the ordinary flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 400
    [ "${HELD}" = true ] || return
    check "${engine}: the ordinary flow ends well, 13 of 13 items" '.state == "succeeded" and .items.total == 13 and .items.succeeded == 13'
    [ "${HELD}" = true ] || return
    equal "${engine}: the ordinary flow asked each later page once" "$(asked "/${p}-two") $(asked "/${p}-hold") $(asked "/${p}-tail")" "1 1 1"
}

# one <engine> <site> <site of the page afterwards> <prefix> <kills>
one() {
    local engine="$1" site="$2" later="$3" p="$4" kills="$5" n log hold tail state code open begun warned
    local job_body items final result first second third id deliveries before_items
    local name="$1, killed ${kills}x"
    JOB=''
    programme "${p}" || return
    echo "==> ${name}"
    job "$(flow "${engine}" "${site}" "${p}" 25000)"
    if [ -z "${JOB}" ]; then fail "${name}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return; fi

    begun="${SECONDS}"
    for n in $(seq 1 "${kills}"); do
        # --- the middle: run n has asked for the held page and waits on it
        held_page() {
            [ "$(asked "/${p}-hold")" -ge "${n}" ] && return 0
            call GET "/v1/jobs/${JOB}"
            case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac
            return 1
        }
        within 300 held_page
        hold="$(asked "/${p}-hold")"
        tail="$(asked "/${p}-tail")"
        call GET "/v1/jobs/${JOB}"
        state="$(value .state)"
        note "${name}: kill ${n}, $((SECONDS - begun)) s after the job was made: state ${state}, held page asked ${hold}x, tail ${tail}x"
        if [ "${hold}" != "${n}" ] || [ "${tail}" != 0 ] || [ "${state}" != running ]; then
            if [ "${n}" = 1 ] && [ "${hold}" -ge 1 ]; then
                not_met "${name}: run 1 was waiting on the held page at the kill"
            else
                fail "${name}: run ${n} of the flow comes to the held page" "${BODY}"
            fi
            return
        fi

        svc kill kage > "${OUT}/kill.log" 2>&1
        code="$(exit_code kage)"
        open="$(number "SELECT count(*) FROM jobs WHERE id = '${JOB}' AND finished_at IS NULL")"
        svc start kage > "${OUT}/start.log" 2>&1
        if ! within 180 serving; then
            fail "${name}: kage serves again after kill ${n}" "$(cat "${OUT}/start.log"; klog kage | tail -n 20 | cut -c 1-600)"
            return
        fi
        if [ "${code}" != 137 ] || [ "${open}" != 1 ]; then
            not_met "${name}: kill ${n} met kage with the job open (exit ${code}, open jobs ${open})"
            return
        fi
        pass "${name}: kill ${n} met the flow on its held page, and kage serves again"
    done

    job_end "${JOB}" 600
    [ "${HELD}" = true ] || return
    job_body="${BODY}"
    note "${name}: the job ended $((SECONDS - begun)) s after it was made"
    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    final="$(value '.items[-1].request_id // empty' "${items}")"

    # --- the job
    check "${name}: the job succeeded, 13 of 13 items, closed" \
        '.state == "succeeded" and .items.total == 13 and .items.succeeded == 13 and .items.failed == 0 and .items.pending == 0 and .finished_at != null and .paused == null and .error == null' "${job_body}"

    # --- one run's steps, not two or three
    check "${name}: the items are the twelve steps in order and one final, each once" \
        '[.items[].seq] == [range(13)] and [.items[].step.action] == ["goto","scroll","extract","goto","back","wait_for","goto","wait_for","wait_for","extract","goto","extract","final"] and .next_cursor == null' "${items}"
    check "${name}: every step ran and succeeded" \
        '[.items[0:12][] | .step.ok] == [range(12) | true] and all(.items[]; .state == "succeeded" and .error == null)' "${items}"
    check "${name}: the three captures and the final item name a result, each its own" \
        '[.items[] | select(.request_id != null) | .seq] == [2, 9, 11, 12] and ([.items[].request_id | values] | unique | length) == 4' "${items}"

    # --- the requests are closed and there is one result of the flow
    if [ -z "${final}" ]; then
        fail "${name}: the last item names the flow's request" "$(brief_items "${items}")"
        return
    fi
    for id in $(value '.items[] | .request_id // empty' "${items}"); do
        call GET "/v1/results/${id}"
        equal "${name}: result ${id} is there, finished, ok, no reason" \
            "${STATUS} $(value '"\(.state) \(.outcome) \(.reason)"')" "200 finished ok null"
    done
    call GET "/v1/results/${final}"
    result="${BODY}"
    brief_attempts "${result}" | sed "s/^/     ${name}, attempt: /"
    check "${name}: the last attempt is ok, and any before it only waited for the killed server's context" \
        '(.attempts | length) >= 1 and .attempts[-1].outcome == "ok" and all(.attempts[:-1][]; .reason == "context_busy" or .reason == "context_conflict")' "${result}"

    # --- what was captured is of the run that ended
    first="$(value '.items[2].request_id // empty' "${items}")"
    second="$(value '.items[9].request_id // empty' "${items}")"
    third="$(value '.items[11].request_id // empty' "${items}")"
    call GET "/v1/results/${first}"
    check "${name}: the first capture is page one of a later visit than the first run's" \
        '(.dom_html | contains("page-one visit-")) and (.dom_html | contains("page-one visit-1<") | not)'
    call GET "/v1/results/${second}"
    check "${name}: the second capture is the held page as run $((kills + 1)) got it" \
        ".dom_html | contains(\"page-hold visit-$((kills + 1))<\")"
    call GET "/v1/results/${third}"
    check "${name}: the third capture is the tail page, asked for the first time" '.dom_html | contains("page-tail visit-1<")'
    check "${name}: the flow's own result is of the tail page" \
        "(.final_url | endswith(\"/${p}-tail\")) and (.dom_html | contains(\"page-tail visit-1<\"))" "${result}"

    # --- the site's side
    log="$(pages_seen)"
    jq --raw-output --arg start "/${p}-" '.[] | select(.url | startswith($start)) | "\(.at) \(.url) from \(.from)"' <<< "${log}" | sed 's/^/     site: /'
    equal "${name}: page two was asked once by each of the $((kills + 1)) runs" "$(asked "/${p}-two" "${log}")" "$((kills + 1))"
    equal "${name}: the held page was asked once by each run" "$(asked "/${p}-hold" "${log}")" "$((kills + 1))"
    equal "${name}: the step after the kill was done by one run only" "$(asked "/${p}-tail" "${log}")" 1
    check "${name}: page one was asked once or twice by each run (back may ask)" \
        "([.[] | select(.url == \"/${p}-one\")] | length) as \$n | \$n >= $((kills + 1)) and \$n <= $((2 * (kills + 1)))" "${log}"

    # --- the store: nothing left open, nothing twice
    equal "${name}: the job has four requests (the flow and three captures)" \
        "$(number "SELECT count(*) FROM requests WHERE job_id = '${JOB}'")" 4
    equal "${name}: none of them is open" \
        "$(number "SELECT count(*) FROM requests WHERE job_id = '${JOB}' AND finished_at IS NULL")" 0
    equal "${name}: and four results" \
        "$(number "SELECT count(*) FROM results r JOIN requests q ON q.id = r.request_id WHERE q.job_id = '${JOB}'")" 4
    equal "${name}: none is marked as acted" \
        "$(number "SELECT count(*) FROM requests WHERE job_id = '${JOB}' AND acted_at IS NOT NULL")" 0

    # --- the log says each time that a worker was lost
    warned="$(klog kage | grep --fixed-strings "${JOB}" | grep --count --fixed-strings 'a job is taken up that lost its worker and has ended no item since')"
    klog kage | grep --fixed-strings "${JOB}" | grep --extended-regexp 'WARN|ERROR' | tail -n 8 | cut -c 1-500 | sed 's/^/     log: /'
    equal "${name}: a warning names the job each time it was taken up after a lost worker" "${warned}" "${kills}"

    # --- its end is told once
    within 90 told
    deliveries="$(deliveries_of "${JOB}")"
    check "${name}: one event of the job's end, job.completed, verified and taken" \
        "([.[] | select(.event != \"job.progress\")]) as \$end | (\$end | map(.delivery) | unique | length) == 1 and (\$end | all(.[]; .event == \"job.completed\" and .verified and .body.job.state == \"succeeded\" and .body.job.items.succeeded == 13)) and (\$end | any(.[]; .answered == 204))" "${deliveries}"

    # --- the persona serves again, and nothing runs the flow once more
    before_items="$(jq --compact-output --sort-keys '[.items[] | {seq, state, request_id}]' <<< "${items}")"
    page "$(jq --null-input --compact-output --arg path "/${p}-after" --arg body "$(document after)" '{path: $path, body: $body}')"
    fetch "${later}/${p}-after" 3 "\"persona\":{\"engines\":[\"${engine}\"]}"
    check "${name}: a page is read afterwards" '.outcome == "ok"'
    equal "${name}: and the held page and the tail were not asked again" "$(asked "/${p}-hold") $(asked "/${p}-tail")" "$((kills + 1)) 1"
    call GET "/v1/jobs/${JOB}/items"
    equal "${name}: and the items are as they were" "$(jq --compact-output --sort-keys '[.items[] | {seq, state, request_id}]' <<< "${BODY}")" "${before_items}"
}

run_one() {
    local had=$((_failed + _unmet))
    one "$@"
    if [ $((_failed + _unmet)) -gt "${had}" ]; then evidence "$1"; fi
}

# A world of one engine each: three personas, so that another of the same
# engine is there should one be needed. The bench's lease is 10 s: the new
# server takes the job up while the browser may still be at the killed one's flow.
# Then the same with the lease as shipped (1 min), killed in two runs.
rounds() { # <engine>
    local had=$((_failed + _unmet))
    ordinary "$1" http://page-c.test:8091
    if [ $((_failed + _unmet)) -gt "${had}" ]; then evidence "$1"; return; fi
    run_one "$1" http://page-a.test:8091 http://page-d.test:8091 "$1-once" 1
    setting KAGE__JOBS__LEASE=60s
    if ! recreate kage > "${OUT}/recreate-$1.log" 2>&1 || ! within 180 serving || ! within 120 _ready 3; then
        fail "$1: kage starts again with a lease of 1 min" "$(tail -n 20 "${OUT}/recreate-$1.log")"
        return
    fi
    run_one "$1" http://page-b.test:8091 http://page-e.test:8091 "$1-twice" 2
}

WORLD=c
up 'KAGE__PERSONAS__MIX=[{engine="chromium",os="linux",weight=100}]' || exit 3
rounds chromium
stack down "${WORLD}" > /dev/null 2>&1

WORLD=f
up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3
rounds firefox

finish
