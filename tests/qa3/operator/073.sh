#!/usr/bin/env bash
# try: `docker compose stop` during a page, a batch and a flow; `stop` again; then `start`
# limit: 30m
#
# Three rounds on one world, one for each kind of work, so that a failure says
# which. In each: the stop while pages are under way, a second `stop` while the
# first still waits, a third once everything is down, then `start`.
#
# Where this differs from what an operator types, and why:
#  - `docker compose stop` names the services of deploy/compose.yaml: the
#    world's sites, proxies and receiver of webhooks are services of the same
#    project and are not the operator's to stop;
#  - compose is the world's `dc` (its compose files and project name);
#  - the personas' patience is 60 s at least, so that none leaves a page that
#    is slow on purpose;
#  - the pages run at the pace `fast`, at any hour.
# Left to the tests that show it already: one `restart kage` during a carried
# fetch with /readyz's 503 (tests/e2e/jobs.sh); the cut after jobs.wind_down, a
# flow that acted and was cut, and a lost lock (crates/kage-scheduler/tests/
# wind_down.rs, crates/kage-api/tests/jobs.rs).
set -uo pipefail
source "${QA3}/lib.sh"

OURS=(kage browser-chromium browser-firefox postgres migrate)
RUNNING=(kage browser-chromium browser-firefox postgres)
WORK="$(mktemp --directory)"
PIDS=()
NO=0
cleanup() {
    local pid
    for pid in "${PIDS[@]:-}"; do
        if [ -n "${pid}" ]; then kill "${pid}" 2> /dev/null; fi
    done
    rm -rf "${WORK}"
}
trap cleanup EXIT

# t <what> <must> <got> <yes|''>
t() {
    NO=$((NO + 1))
    local line
    line="${NO} $1 | must: $2 | got: $(tr '\n' ' ' <<< "$3" | head -c 700)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <what> <wanted> <got>
is() { t "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }
# within <what> <seconds it may take> <seconds it took>
within() { t "$1" "at most $2 s" "$3 s" "$([ "${3:-999999}" -le "$2" ] 2> /dev/null && echo yes)"; }
# count <regular expression> [log]: the requests the responder got for such paths.
count() { jq --arg re "$1" '[.[] | select(.url | test($re))] | length' <<< "${2-$(pages_seen)}"; }
seen_at_least() { [ "$(count "$1")" -ge "$2" ]; }
# (single quotes in the pages: the body stands inside a JSON string)
html() { echo "<!doctype html><html><head><title>$1</title></head><body><h1 id='${2:-h}'>$1</h1><p>A page with a few words to read, and then a few more.</p>${3:-}</body></html>"; }
running() { docker inspect --format '{{.State.Running}}' "$(_container "$1")" 2> /dev/null; }
all_running() { local s out=''; for s in kage browser-chromium browser-firefox postgres; do out="${out}${s}=$(running "${s}") "; done; echo "${out% }"; }
ALL_UP='kage=true browser-chromium=true browser-firefox=true postgres=true'
readyz_now() { curl --silent --max-time 3 --write-out ' %{http_code}' "$(base)/readyz" 2> /dev/null; }
says_stopping() { local a; a="$(readyz_now)"; [[ "${a}" == *'"stopping"'*' 503' ]]; }

# stop_bg <name>: `docker compose stop` in the background; leaves "rc seconds".
stop_bg() {
    (
        begun=${SECONDS}
        dc stop "${OURS[@]}" > "${OUT}/$1.log" 2>&1
        echo "$? $((SECONDS - begun))" > "${WORK}/$1"
    ) &
    PIDS+=("$!")
}

# stop_twice <round>: the stop, a second one while it waits, a third when all
# is down. SEEN is what the sites had been asked once /readyz said stopping.
stop_twice() {
    local r="$1" first second rc took rc2 took2 begun s jobs_before code healthz
    jobs_before="$(sql 'SELECT count(*) FROM jobs')"
    echo "==> ${r}: docker compose stop"
    stop_bg "${r}.stop1"
    first=$!
    until_true 60 "${r}: /readyz says 503 stopping" says_stopping
    SEEN="$(pages_seen)"
    if [ -s "${WORK}/${r}.stop1" ]; then
        not_met "${r}: the stop was over before anything could be asked of the server"
    else
        healthz="$(curl --silent --max-time 3 --output /dev/null --write-out '%{http_code}' "$(base)/healthz")"
        is "${r}: /healthz while it stops" 200 "${healthz}"
        CALL_LIMIT=15 fetch "http://page-e.test:8091/073/refused-${r}-fetch" 0
        is "${r}: a fetch sent while it stops" "503 unavailable" "${STATUS} $(value .code)"
        CALL_LIMIT=15 call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"http://page-e.test:8091/073/refused-${r}-job\"],\"defaults\":{\"level\":0}}"
        is "${r}: a job sent while it stops" "503 unavailable" "${STATUS} $(value .code)"
        is "${r}: jobs stored by it" "${jobs_before}" "$(sql 'SELECT count(*) FROM jobs')"
        is "${r}: requests stored by the two" 0 "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/073/refused-%'")"
    fi
    echo "==> ${r}: docker compose stop, again, while the first waits"
    stop_bg "${r}.stop2"
    second=$!
    sleep 3
    if [ -s "${WORK}/${r}.stop1" ]; then
        not_met "${r}: the first stop was over before the second could be watched"
    else
        is "${r}: after the second stop everything still runs, the page is waited for" "${ALL_UP}" "$(all_running)"
        t "${r}: and /readyz still says stopping" '503 stopping' "$(readyz_now)" "$(says_stopping && echo yes)"
    fi
    wait "${first}" "${second}"
    read -r rc took < "${WORK}/${r}.stop1"
    read -r rc2 took2 < "${WORK}/${r}.stop2"
    note "${r}: the first stop took ${took} s, the second ${took2} s"
    is "${r}: exit code of the first docker compose stop" 0 "${rc}"
    within "${r}: the first stop" 200 "${took}"
    is "${r}: exit code of the second docker compose stop" 0 "${rc2}"
    for s in "${RUNNING[@]}"; do
        code="$(exit_code "${s}")"
        is "${r}: ${s} is stopped, with exit code" "false 0" "$(running "${s}") ${code}"
    done
    for s in kage browser-chromium browser-firefox; do
        note "${s}, the last lines about the stop:"
        klog "${s}" | grep -E 'server stops|shutting down|they were cut|lease|had not|shutdown failed' | tail -n 4 | cut -c 1-300 | sed 's/^/     | /'
    done
    is "${r}: lines that say pages were cut or left behind" 0 "$(klog kage | grep -c -E 'they were cut|could not be written down|some jobs were still being worked')"

    echo "==> ${r}: docker compose stop, with everything down"
    begun=${SECONDS}
    dc stop "${OURS[@]}" > "${OUT}/${r}.stop3.log" 2>&1
    rc=$?
    is "${r}: exit code of a stop of what is stopped" 0 "${rc}"
    within "${r}: a stop of what is stopped" 20 "$((SECONDS - begun))"
}

# start_again <round>: `docker compose start`, then ready.
start_again() {
    local r="$1" rc
    echo "==> ${r}: docker compose start"
    dc start > "${OUT}/${r}.start.log" 2>&1
    rc=$?
    is "${r}: exit code of docker compose start" 0 "${rc}"
    [ "${rc}" -eq 0 ] || tail -n 20 "${OUT}/${r}.start.log"
    must ready 240
    call GET /readyz
    is "${r}: /readyz after the start" 200 "${STATUS}"
}

up KAGE__BROWSER__PATIENCE__MIN=60s KAGE__BROWSER__PATIENCE__MEDIAN=70s || exit 3

# --- 1: a page, with a caller who waits for it and one who waits behind ------

page "{\"path\":\"/073/p1\",\"body\":\"$(html P1)\",\"delay_ms\":45000}"
page "{\"path\":\"/073/p2\",\"body\":\"$(html P2)\"}"
page "{\"path\":\"/073/p3\",\"body\":\"$(html P3)\"}"
call POST /v1/sessions '{"id":"try073","domain":"page-a.test"}'
is "page: a session is opened" 201 "${STATUS}"
(
    CALL_LIMIT=220 fetch "http://page-a.test:8091/073/p1" 2 '"session_id":"try073","timeout_ms":120000'
    printf '%s' "${BODY}" > "${WORK}/a.body"
    echo "${STATUS}" > "${WORK}/a.status"
) &
a=$!
PIDS+=("${a}")
must until_true 90 "the page is under way" seen_at_least '^/073/p1$' 1
(
    CALL_LIMIT=220 fetch "http://page-a.test:8091/073/p2" 2 '"session_id":"try073"'
    printf '%s' "${BODY}" > "${WORK}/b.body"
    echo "${STATUS}" > "${WORK}/b.status"
) &
b=$!
PIDS+=("${b}")
sleep 3
is "page: the second fetch of the session waits behind the first" "no answer yet" "$([ -s "${WORK}/b.status" ] && cat "${WORK}/b.status" "${WORK}/b.body" || echo 'no answer yet')"

stop_twice page

wait "${a}" "${b}"
answer_a="$(cat "${WORK}/a.body")"
answer_b="$(cat "${WORK}/b.body")"
is "page: the caller who waited 45 s, past server.shutdown_grace, has the page" "200 ok" "$(cat "${WORK}/a.status") $(value .outcome "${answer_a}")"
is "page: in one attempt" 1 "$(value '.attempts | length' "${answer_a}")"
is "page: the caller who waited for the persona is told so" "200 provider_error shutting_down" \
    "$(cat "${WORK}/b.status") $(value '"\(.outcome) \(.reason)"' "${answer_b}")"

start_again page
call GET "/v1/results/$(value '.id' "${answer_a}")"
is "page: its result is there after the start" "200 ok" "${STATUS} $(value .outcome)"
CALL_LIMIT=150 fetch "http://page-a.test:8091/073/p3" 2 '"session_id":"try073"'
is "page: the session goes on" "200 ok" "${STATUS} $(value .outcome)"
call DELETE /v1/sessions/try073

# --- 2: a batch ---------------------------------------------------------------

urls=''
i=0
for host in a b c d e f; do
    i=$((i + 1))
    page "{\"path\":\"/073/b${i}\",\"body\":\"$(html "B${i}")\",\"delay_ms\":30000}"
    urls="${urls}${urls:+,}\"http://page-${host}.test:8091/073/b${i}\""
done
job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2,\"timeout_ms\":120000}}"
is "batch: it is accepted" 201 "${STATUS}"
batch="${JOB}"
must until_true 90 "a page of the batch is under way" seen_at_least '^/073/b[0-9]$' 1
# The other personas' pages reach their sites before the stop.
sleep 8

stop_twice batch

at_stopping="$(count '^/073/b[0-9]$' "${SEEN}")"
after_stop="$(count '^/073/b[0-9]$')"
note "batch: ${at_stopping} of 6 pages had been asked for at the stop"
is "batch: nothing new is begun once the server stops (pages asked)" "${at_stopping}" "${after_stop}"

start_again batch
job_end "${batch}" 400
is "batch: the job ends after the start" "succeeded 6" "$(value '"\(.state) \(.items.succeeded)"')"
call GET "/v1/jobs/${batch}/items"
items="${BODY}"
table=''
for id in $(value '.items[].request_id // empty' "${items}"); do
    call GET "/v1/results/${id}"
    table="${table}$(value '"\(.outcome)/\(.attempts | length) "')"
done
is "batch: every page's result, outcome/attempts" "ok/1 ok/1 ok/1 ok/1 ok/1 ok/1 " "${table}"

# --- 3: a flow that clicks, and goes on to another site -------------------------

link="<p><a id='next' href='/073/f2'>the next page</a></p>"
page "{\"path\":\"/073/f1\",\"body\":\"$(html F1 one "${link}")\"}"
page "{\"path\":\"/073/f2\",\"body\":\"$(html F2 done)\",\"delay_ms\":30000}"
page "{\"path\":\"/073/f3\",\"body\":\"$(html F3 last)\"}"
job "{\"type\":\"flow\",\"level\":3,\"max_retries\":1,\"timeout_ms\":180000,\"behavior\":{\"dwell_ms\":500},\"actions\":[{\"action\":\"goto\",\"url\":\"http://page-c.test:8091/073/f1\"},{\"action\":\"click\",\"selector\":\"#next\"},{\"action\":\"wait_for\",\"selector\":\"#done\"},{\"action\":\"goto\",\"url\":\"http://page-d.test:8091/073/f3\"},{\"action\":\"wait_for\",\"selector\":\"#last\"}]}"
is "flow: it is accepted" 201 "${STATUS}"
flow="${JOB}"
must until_true 120 "the flow has clicked and the next page is under way" seen_at_least '^/073/f2$' 1

stop_twice flow

is "flow: it went on to its last page while the server waited" 1 "$(count '^/073/f3$')"

start_again flow
job_end "${flow}" 300
is "flow: the job after the start" succeeded "$(value .state)"
call GET "/v1/jobs/${flow}/items"
t "flow: its items" "all succeeded" "$(value '[.items[].state] | join(" ")')" \
    "$([ "$(value '(.items | length) > 0 and ([.items[].state] | all(. == "succeeded"))')" = true ] && echo yes)"

# --- what the sites were asked, over all of it ----------------------------------

sleep 20
for path in p1 p3 b1 b2 b3 b4 b5 b6 f1 f2 f3; do
    is "the site was asked for /073/${path} once" 1 "$(count "^/073/${path}\$")"
done
is "the page of the caller who was told shutting_down was never asked for" 0 "$(count '^/073/p2$')"
is "what was refused during a stop was never asked for" 0 "$(count '^/073/refused-')"
finish
