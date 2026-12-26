#!/usr/bin/env bash
# try: a caller hangs up on a level 3 fetch while the page loads, while the persona reads, and before a 403 that would be retried
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

B=http://page-b.test:8091
E=http://page-e.test:8091
WORDS='<h1>Page</h1><p>A page with some words to read, and a few more after them.</p>'
CALLER=''
ENGINE=''

last_logs() {
    echo "--- kage, its last lines"
    klog kage | tail -n 60 | cut -c 1-600
    local one
    for one in chromium firefox; do
        echo "--- browser-${one}, its last lines"
        klog "browser-${one}" | tail -n 20 | cut -c 1-600
    done
}
done_here() {
    if [ "${_failed}" -gt 0 ] || [ "${_unmet}" -gt 0 ]; then last_logs; fi
    finish
}
trap '[ -z "${CALLER}" ] || hang_up' EXIT
need() { "$@"; [ "${HELD}" = true ] || { echo "     the rest needs this: ending here"; done_here; }; }

# program <path> <body> [delay_ms] [status]
program() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" --argjson delay "${3:-0}" --argjson status "${4:-200}" \
        '{path: $path, body: $body, delay_ms: $delay, status: $status}')" || exit 3
}
# start_caller <name> <json> <token>: a POST /v1/fetch in the background, whose
# connection the try can close. CALLER is its process.
start_caller() {
    curl --silent --max-time 200 --output "${OUT}/$1.body" --write-out '%{http_code}' \
        --header "Authorization: Bearer $3" --header 'Content-Type: application/json' \
        --data-binary "$2" "$(base)/v1/fetch" > "${OUT}/$1.status" &
    CALLER=$!
}
caller_waits() { kill -0 "${CALLER}" 2> /dev/null; }
hang_up() { kill "${CALLER}" 2> /dev/null; wait "${CALLER}" 2> /dev/null; true; }
# unanswered <name>: the caller was killed before any answer came to it (curl
# writes its status only at the end).
unanswered() { [ ! -s "${OUT}/$1.status" ]; }
# from <path>: the addresses the site saw asking for it (a proxy's each).
from() { jq --raw-output --arg path "$1" '[.[] | select(.url == $path) | .from] | unique | join(" ")' <<< "$(pages_seen)"; }
open_rows() { sql "SELECT count(*) FROM requests WHERE url LIKE '%$1' AND finished_at IS NULL"; }
request_id() { sql "SELECT id FROM requests WHERE url LIKE '%$1'"; }
ended() { [ "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%$1' AND finished_at IS NOT NULL")" = 1 ]; }
ended_at() { sql "SELECT extract(epoch FROM finished_at) FROM requests WHERE url LIKE '%$1'"; }
# asked_at <path>: when the site first had a request for it, in seconds.
asked_at() {
    local at
    at="$(jq --raw-output --arg path "$1" '[.[] | select(.url == $path)][0].at // empty' <<< "$(pages_seen)")"
    [ -n "${at}" ] && date --date "${at}" +%s.%N
}
minus() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.1f", a - b }'; }
holds() { awk "BEGIN { print (($1) ? \"yes\" : \"no\") }"; }
in_flight() {
    call GET /metrics '' "$(admin)"
    grep '^kage_api_requests_in_flight ' <<< "${BODY}" | awk '{ print $2 }'
}
asked_once_or_more() { [ "$(asked "$1")" -ge 1 ]; }

up || exit 3

# Pin the persona: the engine that only one of the three has. Every fetch that
# names it can be served by that persona alone.
ENGINE="$(cli persona list --json | jq --raw-output '[.personas[] | select(.ready)] | group_by(.engine) | map(select(length == 1)) | .[0][0].engine // empty')"
PERSONA="$(cli persona list --json | jq --raw-output --arg engine "${ENGINE}" '[.personas[] | select(.ready and .engine == $engine)][0].id // empty')"
need equal "one engine has exactly one persona" "$([ -n "${ENGINE}" ] && [ -n "${PERSONA}" ] && echo yes || echo no)" yes
PINNED="\"persona\":{\"engines\":[\"${ENGINE}\"]},\"include\":[\"dom\"]"
note "the pinned persona is the only ${ENGINE} one"

program /warm "${WORDS}"
fetch http://page-a.test:8091/warm 3 "${PINNED}"
need check "the ordinary level 3 fetch works" '.outcome == "ok" and (.dom_html | contains("some words"))'
note "an ordinary page of this persona took ${TOOK} s"

program /a-probe "${WORDS}"
PROBE='{"url":"http://page-f.test:8091/a-probe","level":0}'
call POST /v1/fetch "${PROBE}"
need check "the ordinary level 0 fetch works" '.outcome == "ok" and .status == 200'

echo "==> A: the caller hangs up while the page loads"
# A key with one request at a time and three pages a day.
LIMITED="$(stack key "${WORLD}" "limited-$(date +%s%N)" fetch '"requests_per_minute":6000,"max_concurrent":1,"daily_page_budget":3')"
need equal "a key with one slot and three pages a day was made" "$([ -n "${LIMITED}" ] && [ "${LIMITED}" != null ] && echo yes || echo no)" yes
program /a-loading "${WORDS}" 30000
program /a-next "${WORDS}"
program /a-fourth "${WORDS}"
SHORT='"behavior":{"scroll_depth":0,"dwell_ms":3000}'

start_caller a "{\"url\":\"${B}/a-loading\",\"level\":3,${PINNED},${SHORT}}" "${LIMITED}"
need until_true 90 "the site has the request and has not answered it" asked_once_or_more /a-loading
call POST /v1/fetch "${PROBE}" "${LIMITED}"
problem 429 concurrency_limited "A: while its caller waits, the fetch holds the key's one slot"
if ! caller_waits || [ "$(open_rows /a-loading)" != 1 ]; then
    not_met "A: the fetch was still under way when the caller was to hang up"
    done_here
fi
hang_up
HUNG="$(date +%s.%N)"
if ! unanswered a; then
    not_met "A: the caller was gone before it had an answer"
    done_here
fi
pass "A: the caller hung up while the page was loading"

slot_answered() { call POST /v1/fetch "${PROBE}" "${LIMITED}"; [ "${STATUS}" != 429 ]; }
for _ in 1 2 3 4 5 6 7 8; do
    if slot_answered; then break; fi
    sleep 1
done
if [ "${STATUS}" = 429 ]; then
    fail "A: the key's slot is free after the hang-up" "HTTP ${STATUS} ${BODY}; requests in flight by /metrics (the scrape is one): $(in_flight)"
elif [ "$(open_rows /a-loading)" != 1 ]; then
    not_met "A: the abandoned page was still under way when the slot was tried"
else
    expect 200 "A: the key's slot is free while the abandoned page is still being fetched"
fi
ID="$(request_id /a-loading)"
call GET "/v1/results/${ID}" '' "${LIMITED}"
if ended /a-loading; then
    note "the abandoned page had ended before its result was first asked for"
else
    expect 202 "A: the abandoned fetch reads as running while its page is finished"
fi

call POST /v1/fetch "{\"url\":\"${B}/a-next\",\"level\":3,${PINNED},${SHORT}}" "${LIMITED}"
NEXT_STATUS="${STATUS}" NEXT_BODY="${BODY}" NEXT_TOOK="${TOOK}"
note "the next fetch of that persona took ${NEXT_TOOK} s; its answer came $(minus "$(date +%s.%N)" "${HUNG}") s after the hang-up"
expect 200 "A: the next fetch is answered 200, not 202, as the third page of the key's three (200: the try's own expectation)"
check "A: and reads its page on that engine" ".outcome == \"ok\" and .persona.engine == \"${ENGINE}\" and (.dom_html | contains(\"some words\"))" "${NEXT_BODY}"
check "A: in one attempt" '(.attempts | length) == 1' "${NEXT_BODY}"

until_true 120 "the abandoned request has ended" ended /a-loading
if [ "${HELD}" = true ]; then
    END_A="$(ended_at /a-loading)"
    NEXT_AT="$(asked_at /a-next)"
    if [ -n "${NEXT_AT}" ]; then
        note "the abandoned page ended $(minus "${END_A}" "${HUNG}") s after the hang-up; the next page was asked of the site $(minus "${NEXT_AT}" "${END_A}") s after that end"
        equal "A: the persona was not sent to the next page before the abandoned one ended (2 s of slack)" "$(holds "${NEXT_AT} >= ${END_A} - 2")" yes
        equal "A: and it was free within 30 s of that end (the try's own bound)" "$(holds "${NEXT_AT} <= ${END_A} + 30")" yes
    else
        fail "A: the site had the request for the next page" "it had none"
    fi
    call GET "/v1/results/${ID}" '' "${LIMITED}"
    expect 200 "A: the abandoned fetch has its result"
    check "A: the page was finished and kept, as ok, with its document" \
        '.state == "finished" and .outcome == "ok" and .status == 200 and (.dom_html | contains("some words")) and (.artifacts | has("dom_html"))'
    check "A: in one attempt" '(.attempts | length) == 1'
    equal "A: the next page was read by the persona of the abandoned one (the key's name for it)" "$(value '.persona.id' "${NEXT_BODY}")" "$(value '.persona.id')"
    equal "A: and the site saw both come from one address" "$(from /a-next)" "$(from /a-loading)"
fi
equal "A: the site was asked for the abandoned page once" "$(asked /a-loading)" 1
call POST /v1/fetch '{"url":"http://page-f.test:8091/a-fourth","level":0}' "${LIMITED}"
problem 429 budget_exhausted "A: the abandoned fetch was one page of the key's day: the fourth of three is refused"

echo "==> B: the caller hangs up while the persona reads"
program /b-reading "${WORDS}<script>addEventListener('load', () => setTimeout(() => fetch('/b-still-here'), 3000));</script>"
program /b-still-here "ok"
program /b-next "${WORDS}"
start_caller b "{\"url\":\"${E}/b-reading\",\"level\":3,${PINNED},\"behavior\":{\"scroll_depth\":0,\"dwell_ms\":45000}}" "$(client)"
until_true 90 "the page, loaded 3 s ago, is still on the persona's screen" asked_once_or_more /b-still-here
if [ "${HELD}" != true ] || ! caller_waits || [ "$(open_rows /b-reading)" != 1 ]; then
    not_met "B: the caller hung up while the persona was reading"
    note "the caller's answer, if any: $(cat "${OUT}/b.status" 2> /dev/null) $(head -c 1500 "${OUT}/b.body" 2> /dev/null)"
    hang_up
else
    hang_up
    HUNG="$(date +%s.%N)"
    need equal "B: the caller was gone before it had an answer" "$(unanswered b && echo yes || echo no)" yes
    pass "B: the caller hung up while the persona was reading"
    fetch "${E}/b-next" 3 "${PINNED}"
    note "the next fetch of that persona took ${TOOK} s"
    expect 200 "B: the next fetch is answered 200, not 202 (the try's own expectation)"
    check "B: and reads its page on that engine" ".outcome == \"ok\" and .persona.engine == \"${ENGINE}\""
    NEXT_WHO="$(value '.persona.id')"
    until_true 120 "the abandoned request has ended" ended /b-reading
    if [ "${HELD}" = true ]; then
        ID="$(request_id /b-reading)"
        END_B="$(ended_at /b-reading)"
        READ_AT="$(asked_at /b-reading)"
        NEXT_AT="$(asked_at /b-next)"
        call GET "/v1/results/${ID}"
        expect 200 "B: the abandoned fetch has its result"
        check "B: the page was kept, as ok, with its document, in one attempt" \
            '.state == "finished" and .outcome == "ok" and (.dom_html | contains("some words")) and (.attempts | length) == 1'
        equal "B: the next page was read by the persona of the abandoned one (the key's name for it)" "${NEXT_WHO}" "$(value '.persona.id')"
        equal "B: and the site saw both come from one address" "$(from /b-next)" "$(from /b-reading)"
        DWELL="$(value '.behavior.dwell_ms // empty')"
        note "it dwelt ${DWELL} ms by its result; the page was asked for $(minus "${END_B}" "${READ_AT}") s before the request ended, which was $(minus "${END_B}" "${HUNG}") s after the hang-up"
        if [ -n "${DWELL}" ]; then
            equal "B: the visit was not cut short: it lasted as long as the dwell it says" "$(holds "${END_B} - ${READ_AT} >= ${DWELL} / 1000 - 1")" yes
        else
            fail "B: the result says how long the persona dwelt" "${BODY}"
        fi
        if [ -n "${NEXT_AT}" ]; then
            note "the next page was asked of the site $(minus "${NEXT_AT}" "${END_B}") s after the abandoned visit ended"
            equal "B: the persona was not sent to the next page before the abandoned visit ended (2 s of slack)" "$(holds "${NEXT_AT} >= ${END_B} - 2")" yes
            equal "B: and it was free within 30 s of that end (the try's own bound)" "$(holds "${NEXT_AT} <= ${END_B} + 30")" yes
        else
            fail "B: the site had the request for the next page" "it had none"
        fi
    fi
    equal "B: the site was asked for the abandoned page once" "$(asked /b-reading)" 1
fi

call GET "/v1/admin/personas/${PERSONA}" '' "$(admin)"
check "after A and B the persona has no cooldown" '(.cooldowns // []) | length == 0'

echo "==> C: the caller hangs up while a page loads that then answers 403"
program /c-control '<h1>Forbidden</h1><p>No.</p>' 0 403
program /c-wall '<h1>Forbidden</h1><p>No.</p>' 12000 403
fetch http://page-d.test:8091/c-control 3
note "a caller who waits for a 403: outcome $(value .outcome), reason $(value .reason), asked $(asked /c-control) times"
if [ "$(asked /c-control)" -lt 2 ]; then
    not_met "C: in this world a 403 is retried for a caller who waits"
    done_here
fi
pass "C: in this world a 403 is retried for a caller who waits"
start_caller c "{\"url\":\"http://page-c.test:8091/c-wall\",\"level\":3}" "$(client)"
until_true 90 "the site has the request and has not answered it" asked_once_or_more /c-wall
if [ "${HELD}" != true ] || ! caller_waits || [ "$(open_rows /c-wall)" != 1 ]; then
    not_met "C: the caller hung up while the page was loading"
    hang_up
    done_here
fi
hang_up
if ! unanswered c; then
    not_met "C: the caller was gone before it had an answer"
    done_here
fi
pass "C: the caller hung up while the page was loading"
until_true 150 "the abandoned request has ended" ended /c-wall
if [ "${HELD}" = true ]; then
    equal "C: nothing was asked of the site again for a fetch nobody waits for" "$(asked /c-wall)" 1
    ID="$(request_id /c-wall)"
    call GET "/v1/results/${ID}"
    expect 200 "C: the abandoned fetch has its result"
    note "C: it ended with outcome $(value .outcome), reason $(value .reason) (the documents name neither)"
    check "C: it is finished, not ok, after one attempt" '.state == "finished" and .outcome != "ok" and (.attempts | length) == 1'
else
    note "the site was asked $(asked /c-wall) times so far"
fi

equal "Kage did not restart" "$(restarts kage)" 0
equal "nor did it panic" "$(klog kage | grep --count 'panicked')" 0
done_here
