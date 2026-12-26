#!/usr/bin/env bash
# try: level 1, the caller hangs up (page waits, redirect, mid-body, 503); then stops with level 1, level 0 and a job under way
# limit: 25m
#
# Not repeated here: a caller that hangs up while its fetch waits in the queue
# (crates/kage-scheduler/tests/jobs.rs), a carried fetch over a stop
# (crates/kage-api/tests/jobs.rs, tests/e2e/jobs.sh), 503 to what arrives after
# the signal (crates/kage-api/tests/conformance.rs), shutting_down to what waits
# (crates/kage-scheduler/tests/pipeline.rs).
#
# One shipped value is shortened, in part C only: jobs.wind_down (150s) to 4s,
# so that a page is still under way when the wait is over. What is done with a
# cut page does not hang on how long the wait was.
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
trap 'kill $(jobs -p) > /dev/null 2>&1; rm -rf "${WORK}"' EXIT

H=8091
word() { echo "w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
TEXT='A page with enough words to be read as a page of its own, with a few more of them after that.'
html() { echo "<h1>$1</h1><p>${TEXT}</p><p>END-$1</p>"; }

# route <host> <path> <status> <delay_ms> <body> [cookie name=value] [location]
route() {
    page "$(jq --null-input --compact-output --arg h "$1" --arg p "$2" --argjson s "$3" --argjson d "$4" --arg b "$5" --arg c "${6:-}" --arg l "${7:-}" \
        '{host:$h, path:$p, status:$s, delay_ms:$d, body:$b,
          headers: ({"content-type":"text/html; charset=utf-8"}
            + (if $c != "" then {"set-cookie": ($c + "; Path=/; Max-Age=3600")} else {} end)
            + (if $l != "" then {location:$l} else {} end))}')"
}
# drip <host> <path> <name> <seconds> [cookie]: a body that comes in pieces for that long
drip() {
    local body every
    body="$(html "$3")"
    every=$(($4 * 1000 * 2 / ${#body}))
    page "$(jq --null-input --compact-output --arg h "$1" --arg p "$2" --arg b "${body}" --argjson e "${every}" --arg c "${5:-}" \
        '{host:$h, path:$p, body:$b, drip:{bytes:2, every_ms:$e},
          headers: ({"content-type":"text/html; charset=utf-8"}
            + (if $c != "" then {"set-cookie": ($c + "; Path=/; Max-Age=3600")} else {} end))}')"
}

# The sites' word. count <host> <path>; sent <host> <path> <name=value>: how
# many of those requests carried the cookie; at <host> <path>: when the first came.
count() { jq --arg h "$1" --arg u "$2" '[.[] | select(.host == $h and .url == $u)] | length' <<< "$(pages_seen)"; }
sent() { jq --arg h "$1" --arg u "$2" --arg c "$3" '[.[] | select(.host == $h and .url == $u) | select((.headers.cookie // "") | split("; ") | index($c))] | length' <<< "$(pages_seen)"; }
at() {
    local when
    when="$(jq --raw-output --arg h "$1" --arg u "$2" 'first(.[] | select(.host == $h and .url == $u) | .at) // empty' <<< "$(pages_seen)")"
    [ -n "${when}" ] && date -d "${when}" +%s.%N
}
arrived() { [ "$(count "$1" "$2")" -ge 1 ]; }

# brief <json>: a result without its headers and body, which hold the cookies.
brief() { jq --compact-output '{state, outcome, reason, status, final_url, attempts: [.attempts[]? | {n, outcome, reason}]}' <<< "$1" 2> /dev/null || echo 'no JSON'; }
# result <what> <jq expression> <json>: as `check`, but shows only the brief.
result() {
    if [ "$(jq "$2" <<< "$3" 2> /dev/null | tail -n 1)" = true ]; then pass "$1"; else fail "$1" "expected: $2"$'\n'"got: $(brief "$3")"; fi
}
whole() { echo ".state == \"finished\" and .outcome == \"ok\" and .status == 200 and ((.raw_body // \"\") | contains(\"END-$1\"))"; }

# hold <name> <url> <level> [more members]: a fetch whose caller this script
# is. Leaves HELD_PID; its answer lands in ${WORK}/<name>.body and .code.
hold() {
    : > "${WORK}/$1.body"
    curl --silent --max-time 200 --header "Authorization: Bearer $(client)" --header 'Content-Type: application/json' \
        --data-binary "{\"url\":\"$2\",\"level\":$3,\"include\":[\"raw\"]${4:+,$4}}" \
        --output "${WORK}/$1.body" --write-out '%{http_code}' "$(base)/v1/fetch" > "${WORK}/$1.code" &
    HELD_PID=$!
}
waiting() { kill -0 "$1" 2> /dev/null && [ ! -s "${WORK}/$2.body" ]; }
answer() { cat "${WORK}/$1.body" 2> /dev/null; }
code() { cat "${WORK}/$1.code" 2> /dev/null; }

rid_of() { sql "SELECT id FROM requests WHERE url LIKE '%$1'" | tr -d ' \r'; }
ended() { call GET "/v1/results/${RID}"; [ "${STATUS}" = 200 ]; }
# The same from the database, which takes no slot of the key.
finished() { [ "$(sql "SELECT count(*) FROM requests WHERE id = '${RID}' AND finished_at IS NOT NULL" | tr -d ' \r')" = 1 ]; }
session() { # <id> <host>
    call POST /v1/sessions "{\"id\":\"$1\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"$2\"}"
    must expect 201 "a session $1 for $2"
}

up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3

# ==========================================================================
echo "==> A: the caller hangs up (a key that may have one fetch at a time)"
client_key "fetch,jobs,crawl,sessions" '"requests_per_minute":6000,"max_concurrent":1' || exit 3

# hangup <name> <host> <first path> <path that ends the page> <seconds the page takes> <seconds before the hang-up> <cookie pairs...>
# The routes are programmed by the caller of this.
hangup() {
    local name="$1" host="$2" first="$3" last="$4" takes="$5" after="$6" first_pid next_pid pair gap
    shift 6
    local url="http://${host}:${H}"
    session "${name}" "${host}"
    route "${host}" "/k085-${name}-next" 200 0 "$(html "next-${name}")"
    hold "${name}" "${url}${first}" 1 "\"session_id\":\"${name}\""
    first_pid="${HELD_PID}"
    until_true 30 "${name}: the site has the request" arrived "${host}" "${first}"
    [ "${HELD}" = true ] || { kill "${first_pid}" 2> /dev/null; return; }
    sleep "${after}"
    if ! waiting "${first_pid}" "${name}"; then
        not_met "${name}: the fetch was over before the caller could hang up"
        return
    fi
    if [ "${name}" = wait ]; then
        fetch "${url}/k085-${name}-next?limit" 1 "\"session_id\":\"${name}\""
        problem 429 concurrency_limited "wait: control: the key's one slot is taken while the caller waits"
    fi
    kill "${first_pid}"
    wait "${first_pid}" 2> /dev/null
    sleep 1
    RID="$(rid_of "${host}:${H}${first}")"
    call GET "/v1/results/${RID}"
    equal "${name}: control: the page is still on its way after the hang-up (202)" "${STATUS}" 202
    # The same session again at once: the slot must be free, the persona after the page.
    hold "${name}-next" "${url}/k085-${name}-next" 1 "\"session_id\":\"${name}\""
    next_pid="${HELD_PID}"
    until_true 60 "${name}: the abandoned fetch has ended" finished
    wait "${next_pid}" 2> /dev/null
    call GET "/v1/results/${RID}"
    result "${name}: the abandoned fetch kept its whole page" "$(whole "${name}") and (.attempts | length) == 1" "${BODY}"
    result "${name}: its final address is where the page ended" ".final_url == \"${url}${last}\"" "${BODY}"
    equal "${name}: the next fetch of the session, sent right after the hang-up, is answered (the slot was free)" "$(code "${name}-next")" 200
    result "${name}: and it read its page" "$(whole "next-${name}")" "$(answer "${name}-next")"
    equal "${name}: the abandoned page was asked for once" "$(count "${host}" "${first}")" 1
    if [ "${first}" != "${last}" ]; then equal "${name}: the redirect was followed once" "$(count "${host}" "${last}")" 1; fi
    for pair in "$@"; do
        equal "${name}: the next fetch carries the ${pair%%=*} cookie the abandoned one got" "$(sent "${host}" "/k085-${name}-next" "${pair}")" 1
    done
    gap="$(awk -v a="$(at "${host}" "${first}")" -v b="$(at "${host}" "/k085-${name}-next")" 'BEGIN { if (a == "" || b == "") print "none"; else printf "%.1f", b - a }')"
    note "${name}: the next page of the session was asked for ${gap} s after the abandoned one, which took ${takes} s"
    equal "${name}: the persona read one page at a time: the next one only after the abandoned one had its answer" \
        "$(awk -v g="${gap}" -v t="${takes}" 'BEGIN { print (g != "none" && g >= t - 0.5) ? "yes" : "no" }')" yes
    equal "${name}: and it was free within 10 s of that page's end" \
        "$(awk -v g="${gap}" -v t="${takes}" 'BEGIN { print (g != "none" && g <= t + 10) ? "yes" : "no" }')" yes
}

WAIT_C="a=$(word)"
route page-a.test /k085-wait 200 8000 "$(html wait)" "${WAIT_C}"
hangup wait page-a.test /k085-wait /k085-wait 8 1 "${WAIT_C}"

HOP_C="hop=$(word)"
FIN_C="fin=$(word)"
route page-b.test /k085-redir 302 8000 "" "${HOP_C}" "http://page-b.test:${H}/k085-redir-end"
route page-b.test /k085-redir-end 200 0 "$(html redir)" "${FIN_C}"
hangup redir page-b.test /k085-redir /k085-redir-end 8 1 "${HOP_C}" "${FIN_C}"

BODY_C="b=$(word)"
drip page-c.test /k085-body body 12 "${BODY_C}"
hangup body page-c.test /k085-body /k085-body 12 3 "${BODY_C}"

echo "==> A4: the caller hangs up and the page then answers 503"
route page-d.test /k085-503 503 6000 "Service unavailable"
route page-e.test /k085-503 503 1000 "Service unavailable"
fetch "http://page-e.test:${H}/k085-503" 1
equal "503: control: for a caller that waits, such a page is asked for again" "$([ "$(count page-e.test /k085-503)" -ge 2 ] && echo yes || echo no)" yes
hold gone "http://page-d.test:${H}/k085-503" 1
GONE="${HELD_PID}"
until_true 30 "503: the site has the request" arrived page-d.test /k085-503
if [ "${HELD}" = true ] && waiting "${GONE}" gone; then
    kill "${GONE}"
    wait "${GONE}" 2> /dev/null
    RID="$(rid_of "page-d.test:${H}/k085-503")"
    until_true 90 "503: the abandoned fetch has ended" ended
    if [ "${HELD}" = true ]; then
        result "503: it ended provider_error" '.state == "finished" and .outcome == "provider_error"' "${BODY}"
        note "503: $(brief "${BODY}")"
    fi
    equal "503: nothing more was asked of the site for a fetch nobody waits for" "$(count page-d.test /k085-503)" 1
else
    not_met "503: the fetch was over before the caller could hang up"
fi

# ==========================================================================
echo "==> B: the server is told to stop with three pages under way, each for 60 s"
client_key || exit 3
session stop page-f.test
SHOP_C="shop=$(word)"
END_C="sfin=$(word)"
route page-f.test /k085-s1 302 60000 "" "${SHOP_C}" "http://page-f.test:${H}/k085-s2"
route page-f.test /k085-s2 200 0 "$(html s1)" "${END_C}"
route page-f.test /k085-s3 200 0 "$(html s3)"
drip page-a.test /k085-s0 s0 60
route qa.kage.test /k085-j1 200 60000 "$(html j1)"
route qa.kage.test /k085-j2 200 0 "$(html j2)"

hold s1 "http://page-f.test:${H}/k085-s1" 1 '"session_id":"stop","timeout_ms":120000'
S1="${HELD_PID}"
hold s0 "http://page-a.test:${H}/k085-s0" 0 '"timeout_ms":120000'
S0="${HELD_PID}"
job "{\"type\":\"batch\",\"urls\":[\"http://qa.kage.test:${H}/k085-j1\",\"http://qa.kage.test:${H}/k085-j2\"],\"defaults\":{\"level\":1,\"timeout_ms\":120000}}"
JOB_B="${JOB}"
all_b() { arrived page-f.test /k085-s1 && arrived page-a.test /k085-s0 && arrived qa.kage.test /k085-j1; }
until_true 30 "stop: the sites have all three requests" all_b
if [ "${HELD}" = true ] && waiting "${S1}" s1 && waiting "${S0}" s0; then
    BEGUN="${SECONDS}"
    svc stop kage > /dev/null 2>&1 &
    STOP=$!
    stopping() { call GET /readyz '' ''; [ "${STATUS}" = 503 ] && [ "$(value .status)" = stopping ]; }
    until_true 20 "stop: control: the server says it is stopping" stopping
    wait "${STOP}"
    TOOK_STOP=$((SECONDS - BEGUN))
    wait "${S1}" "${S0}" 2> /dev/null
    note "the stop took ${TOOK_STOP} s"
    if [ "${TOOK_STOP}" -gt 31 ]; then
        pass "stop: control: the pages ended later than server.shutdown_grace (30 s) after the signal"
    elif [ "$(code s1)" = 200 ] && [ "$(value .outcome "$(answer s1)")" = ok ]; then
        not_met "stop: the pages ended within server.shutdown_grace of the signal"
    fi
    equal "stop: the server ended by itself (exit code)" "$(exit_code kage)" 0
    equal "stop: the level 1 caller got its answer" "$(code s1)" 200
    result "stop: level 1, the redirect under way was followed to the whole page" "$(whole s1) and (.attempts | length) == 1" "$(answer s1)"
    equal "stop: the level 0 caller got its answer" "$(code s0)" 200
    result "stop: level 0, the body under way was read whole" "$(whole s0) and (.attempts | length) == 1" "$(answer s0)"
    equal "stop: the job's next page was not asked for by the server that stopped" "$(count qa.kage.test /k085-j2)" 0

    svc start kage > /dev/null 2>&1
    must ready 180
    for one in s1 s0; do
        RID="$(value '.id // empty' "$(answer "${one}")")"
        call GET "/v1/results/${RID}"
        result "stop: ${one}: the result is there after the restart, whole" "$(whole "${one}")" "${BODY}"
    done
    job_end "${JOB_B}" 240
    check "stop: the job went on and succeeded" '.state == "succeeded"'
    equal "stop: asked once each: level 1, its redirect, level 0, the job's two pages" \
        "$(count page-f.test /k085-s1) $(count page-f.test /k085-s2) $(count page-a.test /k085-s0) $(count qa.kage.test /k085-j1) $(count qa.kage.test /k085-j2)" "1 1 1 1 1"
    fetch "http://page-f.test:${H}/k085-s3" 1 '"session_id":"stop","include":["raw"]'
    result "stop: the session's persona reads again after the restart" "$(whole s3)" "${BODY}"
    equal "stop: and was not held up (under 30 s)" "$(awk -v t="${TOOK}" 'BEGIN { print (t < 30) ? "yes" : "no" }')" yes
    equal "stop: it carries the cookie of the redirect got during the stop" "$(sent page-f.test /k085-s3 "${SHOP_C}")" 1
    equal "stop: and the cookie of the page it led to" "$(sent page-f.test /k085-s3 "${END_C}")" 1
else
    not_met "stop: the three fetches were not all under way"
    kill "${S1}" "${S0}" 2> /dev/null
fi

# ==========================================================================
echo "==> C: the same with jobs.wind_down 4s: the pages are cut"
setting KAGE__JOBS__WIND_DOWN=4s
recreate kage > /dev/null 2>&1
must ready 180
session cut page-d.test
EARLY_C="early=$(word)"
CUT_C="cuthop=$(word)"
route page-d.test /k085-c0 200 0 "$(html c0)" "${EARLY_C}"
route page-d.test /k085-c1 302 0 "" "${CUT_C}" "http://page-d.test:${H}/k085-c2"
route page-d.test /k085-c2 200 60000 "$(html c2)"
route page-d.test /k085-c4 200 0 "$(html c4)"
route page-a.test /k085-c3 200 60000 "$(html c3)"
page "$(jq --null-input --compact-output --arg b "$(html cj)" \
    '{host:"other.qa.test", path:"/k085-cj", times:[{delay_ms:60000, body:$b}, {body:$b}]}')"

fetch "http://page-d.test:${H}/k085-c0" 1 '"session_id":"cut","include":["raw"]'
result "cut: control: a first page of the session, which sets a cookie" "$(whole c0)" "${BODY}"
hold c1 "http://page-d.test:${H}/k085-c1" 1 '"session_id":"cut","timeout_ms":90000'
C1="${HELD_PID}"
hold c3 "http://page-a.test:${H}/k085-c3" 0 '"timeout_ms":90000'
C3="${HELD_PID}"
job "{\"type\":\"batch\",\"urls\":[\"http://other.qa.test:${H}/k085-cj\"],\"defaults\":{\"level\":1,\"timeout_ms\":90000}}"
JOB_C="${JOB}"
all_c() { arrived page-d.test /k085-c2 && arrived page-a.test /k085-c3 && arrived other.qa.test /k085-cj; }
until_true 30 "cut: the sites have all three requests" all_c
if [ "${HELD}" = true ] && waiting "${C1}" c1 && waiting "${C3}" c3; then
    equal "cut: control: Kage got the redirect's cookie before the stop (it sent it on)" "$(sent page-d.test /k085-c2 "${CUT_C}")" 1
    cooled() { sql "SELECT (SELECT count(*) FROM personas WHERE state = 'cooling'), (SELECT count(*) FROM persona_domain_state WHERE cooldown_until IS NOT NULL)" | tr -d ' \r'; }
    COOLED="$(cooled)"
    BEGUN="${SECONDS}"
    svc stop kage > /dev/null 2>&1
    TOOK_STOP=$((SECONDS - BEGUN))
    wait "${C1}" "${C3}" 2> /dev/null
    note "the stop took ${TOOK_STOP} s"
    equal "cut: the stop did not wait for the pages (under 40 s)" "$([ "${TOOK_STOP}" -lt 40 ] && echo yes || echo no)" yes
    equal "cut: the server ended by itself (exit code)" "$(exit_code kage)" 0
    for one in c1 c3; do
        equal "cut: ${one}: the waiting caller got an answer" "$(code "${one}")" 200
        result "cut: ${one}: provider_error, interrupted, one attempt" \
            '.outcome == "provider_error" and .reason == "interrupted" and (.attempts | length) == 1' "$(answer "${one}")"
    done
    svc start kage > /dev/null 2>&1
    must ready 180
    for one in c1 c3; do
        RID="$(value '.id // empty' "$(answer "${one}")")"
        call GET "/v1/results/${RID}"
        result "cut: ${one}: the result says the same after the restart" '.state == "finished" and .outcome == "provider_error" and .reason == "interrupted"' "${BODY}"
    done
    job_end "${JOB_C}" 240
    check "cut: the job was taken up again and succeeded" '.state == "succeeded"'
    equal "cut: the job's page was asked for twice" "$(count other.qa.test /k085-cj)" 2
    equal "cut: the job's request has the cut attempt and the good one" \
        "$(sql "SELECT a.n, a.outcome, coalesce(a.reason, '-') FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%/k085-cj' ORDER BY a.n" | tr -d ' \r' | grep . | paste -sd ' ' -)" \
        "1|provider_error|interrupted 2|ok|-"
    equal "cut: the fetches whose callers waited were not asked for again" \
        "$(count page-d.test /k085-c1) $(count page-d.test /k085-c2) $(count page-a.test /k085-c3)" "1 1 1"
    equal "cut: nobody is cooled for it (personas cooling|sites with a cooldown, as before the stop)" "$(cooled)" "${COOLED}"
    fetch "http://page-d.test:${H}/k085-c4" 1 '"session_id":"cut","include":["raw"]'
    result "cut: the session's persona reads again after the restart" "$(whole c4)" "${BODY}"
    equal "cut: and was not held up (under 30 s)" "$(awk -v t="${TOOK}" 'BEGIN { print (t < 30) ? "yes" : "no" }')" yes
    equal "cut: control: it carries the cookie of the session's first page" "$(sent page-d.test /k085-c4 "${EARLY_C}")" 1
    equal "cut: it carries the cookie the redirect gave before the cut" "$(sent page-d.test /k085-c4 "${CUT_C}")" 1
else
    not_met "cut: the three fetches were not all under way"
    kill "${C1}" "${C3}" 2> /dev/null
fi

finish
