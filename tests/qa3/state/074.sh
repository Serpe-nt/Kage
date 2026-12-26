#!/usr/bin/env bash
# try: SIGTERM with ten pages, two flows, a crawl's sitemap and two fetches under way, once inside the wait and once past it
# limit: 25m
#
# Twice the same load. Under way: ten pages of two batches at level 0, a flow
# that only reads, a flow that has clicked, a crawl's sitemap and a fetch whose
# caller waits. Waiting: a fetch and a batch item for a persona (all three are
# busy), and a second page of a site behind its first.
#   s1  jobs.wind_down as shipped (150 s): every page ends inside the wait
#   s2  jobs.wind_down 5 s: every page is cut
# The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

LOAD_SITES="a b c d e f"

# The crawl's site, a server of the try's own: the first ask of an address
# that carries ?d=N is answered after N ms, a sitemap lists one page.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const seen = new Set();
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const wait = seen.has(req.url) ? 0 : Number(url.searchParams.get('d') ?? 0);
  seen.add(req.url);
  console.log('ASK', req.url, new Date().toISOString());
  setTimeout(() => {
    if (url.pathname.endsWith('.xml')) {
      const listed = 'http://try-a.test' + url.pathname.replace('map.xml', 'from-map');
      res.writeHead(200, { 'content-type': 'application/xml' });
      res.end(`<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><url><loc>${listed}</loc></url></urlset>`);
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(`<h1>Page ${url.pathname}</h1><p>The page at ${url.pathname} has some words of its own to read.</p>`);
  }, wait);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS

# A page may be slow for 90 s here: the browser is given 150 s to reach one (60 s as shipped, which the sitemap of a crawl
# cannot be told otherwise), the plain client 70 s (30 s).
up KAGE__HTTP__TIMEOUT=70s KAGE__BROWSER__TIMEOUT=150s || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

# --- helpers ----------------------------------------------------------------

# program <host> <path> <ms> [more html]: slow at the first ask, then at once.
program() {
    local body="<h1>Page $2</h1><p>A page with some words to read, and a few more.</p>${4:-}"
    page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --arg body "${body}" --argjson ms "$3" \
        '{host: $host, path: $path, times: [{body: $body, delay_ms: $ms}, {body: $body}]}')" || exit 3
}
# hits <host> <path> [log]: how often the responder was asked.
hits() { jq --arg host "$1" --arg url "$2" '[.[] | select(.host == $host and .url == $url)] | length' <<< "${3-$(pages_seen)}"; }
# own <path with query>: how often the try's own server was asked.
own() { served try-a.test | awk -v url="$1" '$1 == "ASK" && $2 == url { n++ } END { print n + 0 }'; }
map_asked() { [ "$(own "/$1-map.xml?d=90000")" -ge 1 ]; }
flow_asked() { local log; log="$(pages_seen)"; [ "$(hits qa.kage.test "/$1-r2" "${log}")" -ge 1 ] && [ "$(hits other.qa.test "/$1-a2" "${log}")" -ge 1 ]; }
# The ten pages of the batches and the page of the waiting caller, as asked.
ten_asked() { # <phase> [log]
    local log="${2-$(pages_seen)}" site n=0
    for site in ${LOAD_SITES}; do n=$((n + $(hits "page-${site}.test" "/$1-x" "${log}"))); done
    for site in a b c d; do n=$((n + $(hits "page-${site}.test" "/$1-y" "${log}"))); done
    echo "${n}"
}
all_asked() { local log; log="$(pages_seen)"; [ "$(ten_asked "$1" "${log}")" -ge 10 ] && [ "$(hits page-e.test "/$1-w" "${log}")" -ge 1 ]; }

batch_of() { # <level> <timeout_ms> <url ...>
    local level="$1" timeout="$2"
    shift 2
    jq --null-input --compact-output --argjson level "${level}" --argjson timeout "${timeout}" \
        '{type: "batch", urls: $ARGS.positional, defaults: {level: $level, timeout_ms: $timeout}}' --args "$@"
}

# load <phase>: starts it all and waits until it is under way. Leaves J_*,
# the pids of the two fetches; false when the moment did not come.
load() {
    local ph="$1" site urls=()
    for site in ${LOAD_SITES}; do program "page-${site}.test" "/${ph}-x" 30000; done
    for site in a b c d; do program "page-${site}.test" "/${ph}-y" 30000; done
    program page-a.test "/${ph}-x2" 0
    program page-e.test "/${ph}-w" 45000
    program qa.kage.test "/${ph}-r1" 0
    program qa.kage.test "/${ph}-r2" 60000
    program other.qa.test "/${ph}-a1" 0 '<button id="b" type="button">Go on</button>'
    program other.qa.test "/${ph}-a2" 60000
    program qa.kage.test "/${ph}-q" 0
    program qa.kage.test "/${ph}-c" 0

    # The crawl first, so that its scout is free; then the flows.
    job "{\"type\":\"crawl\",\"seeds\":[\"http://try-a.test/${ph}-start\"],\"sitemaps\":[\"http://try-a.test/${ph}-map.xml?d=90000\"],\"max_pages\":3,\"defaults\":{\"level\":2,\"timeout_ms\":150000}}"
    J_CRAWL="${JOB}"
    must expect 201 "${ph}: the crawl is taken"
    until_true 90 "${ph}: the sitemap is asked for" map_asked "${ph}"
    [ "${HELD}" = true ] || return 1
    MAP_AT="$(date +%s)"
    job "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":240000,\"actions\":[{\"action\":\"goto\",\"url\":\"${PAGES}/${ph}-r1\"},{\"action\":\"goto\",\"url\":\"${PAGES}/${ph}-r2\",\"timeout_ms\":150000}]}"
    J_READ="${JOB}"
    must expect 201 "${ph}: the flow that reads is taken"
    job "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":240000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://other.qa.test:8091/${ph}-a1\"},{\"action\":\"click\",\"selector\":\"#b\"},{\"action\":\"goto\",\"url\":\"http://other.qa.test:8091/${ph}-a2\",\"timeout_ms\":150000}]}"
    J_ACT="${JOB}"
    must expect 201 "${ph}: the flow that clicks is taken"
    until_true 60 "${ph}: both flows are on their second page" flow_asked "${ph}"
    [ "${HELD}" = true ] || { note "jobs: $(sql "SELECT kind, state, error FROM jobs ORDER BY created_at DESC LIMIT 3" | tr '\n' ' ')"; return 1; }
    FLOWS_AT="$(date +%s)"

    # All three personas are busy now: these two wait for one.
    rm -f "${OUT}/${ph}-q".* "${OUT}/${ph}-w".*
    (
        CALL_LIMIT=200 fetch "${PAGES}/${ph}-q" 2 '"timeout_ms":90000'
        date +%s > "${OUT}/${ph}-q.at"; echo "${STATUS}" > "${OUT}/${ph}-q.status"; echo "${BODY}" > "${OUT}/${ph}-q.body"
    ) &
    Q_PID=$!
    job "$(batch_of 2 90000 "${PAGES}/${ph}-c")"
    J_C="${JOB}"
    must expect 201 "${ph}: the batch that needs a persona is taken"

    for site in ${LOAD_SITES}; do urls+=("http://page-${site}.test:8091/${ph}-x"); done
    job "$(batch_of 0 60000 "${urls[@]}" "http://page-a.test:8091/${ph}-x2")"
    J_A="${JOB}"
    must expect 201 "${ph}: the batch of seven is taken"
    urls=()
    for site in a b c d; do urls+=("http://page-${site}.test:8091/${ph}-y"); done
    job "$(batch_of 0 60000 "${urls[@]}")"
    J_B="${JOB}"
    must expect 201 "${ph}: the batch of four is taken"
    (
        CALL_LIMIT=200 fetch "http://page-e.test:8091/${ph}-w" 0 '"timeout_ms":60000'
        date +%s > "${OUT}/${ph}-w.at"; echo "${STATUS}" > "${OUT}/${ph}-w.status"; echo "${BODY}" > "${OUT}/${ph}-w.body"
    ) &
    W_PID=$!
    until_true 20 "${ph}: the ten pages and the caller's page are asked for" all_asked "${ph}"
    if [ "${HELD}" != true ]; then
        note "of the ten asked: $(ten_asked "${ph}")"
        return 1
    fi
    sleep 2
    local log
    log="$(pages_seen)"
    if [ -f "${OUT}/${ph}-q.status" ]; then not_met "${ph}: the second fetch still waits (it is answered: $(head -c 300 "${OUT}/${ph}-q.body"))"; fi
    equal "${ph}: what waits was not asked for (fetch, item, second page)" \
        "$(hits qa.kage.test "/${ph}-q" "${log}") $(hits qa.kage.test "/${ph}-c" "${log}") $(hits page-a.test "/${ph}-x2" "${log}")" "0 0 0"
}

stopping() { CALL_LIMIT=3 call GET /readyz '' ''; [ "${STATUS}" = 503 ] && [ "$(value .status)" = stopping ]; }

# stop_under_load <phase>: docker stop (SIGTERM), and what is asked meanwhile.
# Leaves SIGNAL_AT, TOOK_STOP.
stop_under_load() {
    local ph="$1" now jobs_before
    now="$(date +%s)"
    note "${ph}: SIGTERM $((now - MAP_AT)) s after the sitemap was asked, $((now - FLOWS_AT)) s after the flows' second pages"
    if [ $((now - MAP_AT)) -ge 80 ] || [ $((now - FLOWS_AT)) -ge 50 ]; then
        not_met "${ph}: the slow pages are still unanswered at the signal"
        return 1
    fi
    jobs_before="$(sql "SELECT count(*) FROM jobs")"
    rm -f "${OUT}/${ph}-stopped" "${OUT}/${ph}-readyz"
    SIGNAL_AT="${now}"
    ( svc stop kage > /dev/null 2>&1; date +%s > "${OUT}/${ph}-stopped" ) &
    local stopper=$!
    (
        while [ ! -f "${OUT}/${ph}-stopped" ]; do
            answer="$(curl --silent --max-time 2 --write-out ' %{http_code}' "$(base)/readyz" 2> /dev/null)"
            echo "$(date +%s) ${answer##* } $(jq --raw-output '.status // "none"' <<< "${answer% *}" 2> /dev/null)"
            sleep 1
        done > "${OUT}/${ph}-readyz"
    ) &
    local prober=$!
    until_true 15 "${ph}: 1. /readyz says 503 stopping" stopping
    if [ "${HELD}" = true ]; then pass "1. ${ph}: /readyz says 503 stopping after the signal"; fi
    CALL_LIMIT=10 fetch "${PAGES}/${ph}-late" 0
    problem 503 unavailable "2. ${ph}: a fetch sent after the signal is 503 unavailable"
    CALL_LIMIT=10 call POST /v1/jobs "$(batch_of 0 60000 "${PAGES}/${ph}-late-job")"
    problem 503 unavailable "3. ${ph}: a job sent after the signal is 503 unavailable"
    equal "2. ${ph}: no request is kept of what was refused" "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/${ph}-late%'")" 0
    equal "3. ${ph}: no job is kept of what was refused" "$(sql "SELECT count(*) FROM jobs")" "${jobs_before}"
    wait "${stopper}" "${prober}"
    wait "${Q_PID}" "${W_PID}"
    TOOK_STOP=$(($(cat "${OUT}/${ph}-stopped") - SIGNAL_AT))
    note "${ph}: the stop took ${TOOK_STOP} s; the server ended with code $(exit_code kage)"
    note "${ph}: /readyz meanwhile (times seen, code, status): $(awk '{ print $2, $3 }' "${OUT}/${ph}-readyz" | sort | uniq -c | tr '\n' ';')"
    equal "1. ${ph}: /readyz was never 200 after the signal" "$(awk -v from="$((SIGNAL_AT + 2))" '$1 >= from && $2 == 200' "${OUT}/${ph}-readyz" | wc -l | tr -d ' ')" 0
    local last gap
    last="$(awk '$2 == 503 && $3 == "stopping" { at = $1 } END { print at + 0 }' "${OUT}/${ph}-readyz")"
    gap=$(($(cat "${OUT}/${ph}-stopped") - last))
    equal "1. ${ph}: it answered 503 stopping until the end (last one ${gap} s before the process was gone)" "$([ "${gap}" -le 15 ] && echo yes)" yes
    equal "7. ${ph}: the server ended by itself with code 0 (the texts name no code for a clean stop)" "$(exit_code kage)" 0
}

# The fetch that waited for a persona, and what the log said.
waited() { # <phase>
    local ph="$1" body after
    body="$(cat "${OUT}/$1-q.body")"
    after=$(($(cat "${OUT}/$1-q.at") - SIGNAL_AT))
    if [ "${after}" -lt 0 ]; then note "${ph}: the second fetch was answered before the signal: nothing to judge of sentence 4"; return 0; fi
    note "${ph}: the waiting fetch: HTTP $(cat "${OUT}/${ph}-q.status") ${after} s after the signal: $(jq --compact-output '{outcome, reason, attempts: (.attempts | length?), code}' <<< "${body}" 2> /dev/null)"
    check "4. ${ph}: the fetch that waited for a persona is provider_error, shutting_down" '.outcome == "provider_error" and .reason == "shutting_down"' "${body}"
    equal "4. ${ph}: and was answered at once, not after the wait" "$([ "${after}" -le 10 ] && echo yes || echo "${after} s")" yes
}
said() { klog kage | grep -F "$1" | tail -n 1; }
number() { grep -oE "\b$1\"?[=:] ?[0-9]+" <<< "$2" | head -n 1 | grep -oE '[0-9]+$'; }

jobs_of() { echo "'${J_A}','${J_B}','${J_C}','${J_READ}','${J_ACT}','${J_CRAWL}'"; }
show() { # <phase> <when>
    note "$1, $2: jobs (kind, state, has a worker, error):"
    sql "SELECT kind, state, worker IS NOT NULL, error FROM jobs WHERE id IN ($(jobs_of)) ORDER BY created_at" | sed 's/^/     /'
    note "$1, $2: requests (url, ended, outcome, reason, acted, attempts):"
    sql "SELECT r.url, to_char(r.finished_at, 'HH24:MI:SS'), s.outcome, s.reason, r.acted_at IS NOT NULL,
            (SELECT string_agg(a.n || ':' || a.outcome || coalesce('/' || a.reason, '') || ' ' || to_char(a.started_at, 'HH24:MI:SS') || '-' || to_char(a.finished_at, 'HH24:MI:SS'), ', ' ORDER BY a.n)
               FROM attempts a WHERE a.request_id = r.id)
        FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%/$1-%' ORDER BY r.created_at" | sed 's/^/     /'
    note "$1, $2: items by job kind and state: $(sql "SELECT j.kind, i.state, count(*) FROM job_items i JOIN jobs j ON j.id = i.job_id WHERE j.id IN ($(jobs_of)) GROUP BY 1, 2 ORDER BY 1, 2" | tr '\n' ' ')"
}
no_cooling() { # <phase>
    equal "8. $1: no persona cools for a site" "$(sql "SELECT count(*) FROM persona_domain_state WHERE cooldown_until > now()")" 0
    equal "8. $1: no breaker counted or opened" "$(sql "SELECT count(*) FROM domain_breakers WHERE state = 'open' OR block_count_1h > 0 OR paused_until > now()")" 0
}
nothing_open() { # <phase>
    equal "13. $1: no job is open" "$(sql "SELECT count(*) FROM jobs WHERE state IN ('queued', 'running', 'paused')")" 0
    equal "13. $1: no item is waiting or running" "$(sql "SELECT count(*) FROM job_items WHERE state IN ('queued', 'running')")" 0
    equal "13. $1: no request is without an end" "$(sql "SELECT count(*) FROM requests WHERE api_key_id IS NOT NULL AND finished_at IS NULL")" 0
    equal "13. $1: no address of a crawl is waiting or being fetched" "$(sql "SELECT count(*) FROM crawl_frontier WHERE state IN ('queued', 'fetching')")" 0
    note "$1: requests without a result row: $(sql "SELECT r.url FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.api_key_id IS NOT NULL AND s.id IS NULL" | tr '\n' ' ')"
}
start_again() { # <phase>
    svc start kage > /dev/null 2>&1
    must ready 180
    local id
    for id in "${J_A}" "${J_B}" "${J_C}" "${J_READ}" "${J_ACT}" "${J_CRAWL}"; do job_end "${id}" 300; done
}
state_of() { call GET "/v1/jobs/$1"; value .state; }
finish_phase_jobs() { # <phase> <number>: the jobs that must have succeeded
    equal "$2. $1: the two batches, the batch that waited, the reading flow and the crawl succeeded" \
        "$(state_of "${J_A}") $(state_of "${J_B}") $(state_of "${J_C}") $(state_of "${J_READ}") $(state_of "${J_CRAWL}")" \
        "succeeded succeeded succeeded succeeded succeeded"
}
asked_ten() { # <phase> <times> <log>
    local site n=0
    for site in ${LOAD_SITES}; do [ "$(hits "page-${site}.test" "/$1-x" "$3")" = "$2" ] && n=$((n + 1)); done
    for site in a b c d; do [ "$(hits "page-${site}.test" "/$1-y" "$3")" = "$2" ] && n=$((n + 1)); done
    echo "${n}"
}
asked_other() { # <phase> <log>: what waited, and what was never to be asked
    echo "$(hits qa.kage.test "/$1-c" "$2") $(hits page-a.test "/$1-x2" "$2") $(hits qa.kage.test "/$1-q" "$2") $(hits qa.kage.test "/$1-late" "$2") $(hits qa.kage.test "/$1-late-job" "$2")"
}
asked_flows() { # <phase> <log>: r1 r2 a1 a2
    echo "$(hits qa.kage.test "/$1-r1" "$2") $(hits qa.kage.test "/$1-r2" "$2") $(hits other.qa.test "/$1-a1" "$2") $(hits other.qa.test "/$1-a2" "$2")"
}
asked_crawl() { echo "$(own "/$1-map.xml?d=90000") $(own "/$1-from-map") $(own "/$1-start")"; }

# --- s1: every page ends inside the wait -----------------------------------

echo "==> s1: SIGTERM, jobs.wind_down as shipped"
if load s1 && stop_under_load s1; then
    waited s1
    line="$(said 'the server stops: the pages that are being read')"
    note "s1: the log: ${line:0:400}"
    equal "15. s1: the log names the pages under way (ten, the caller's, two flows, the sitemap)" "$(number attempts "${line}")" 14
    equal "15. s1: and no warning of a cut page" "$(said 'they were cut' | grep -c .)" 0
    remaining=$((MAP_AT + 90 - SIGNAL_AT))
    if [ $((FLOWS_AT + 60 - SIGNAL_AT)) -gt "${remaining}" ]; then remaining=$((FLOWS_AT + 60 - SIGNAL_AT)); fi
    note "s1: the longest page had about ${remaining} s left"
    equal "7. s1: the stop took as long as the longest page, not the 150 s of the wait" \
        "$([ "${TOOK_STOP}" -le $((remaining + 45)) ] && [ "${TOOK_STOP}" -ge $((remaining - 10)) ] && echo yes || echo "${TOOK_STOP} s for ${remaining} s")" yes
    show s1 "while the server is gone"
    body="$(cat "${OUT}/s1-w.body")"
    note "s1: the waiting caller: HTTP $(cat "${OUT}/s1-w.status") $(($(cat "${OUT}/s1-w.at") - SIGNAL_AT)) s after the signal"
    check "6. s1: the caller whose page was under way has it (45 s page, shutdown_grace is 30 s)" '.outcome == "ok" and (.attempts | length) == 1' "${body}"
    equal "6. s1: no attempt is anything but ok" "$(sql "SELECT count(*) FROM attempts WHERE outcome <> 'ok'")" 0
    equal "6. s1: the ten pages are stored as succeeded items before the restart" \
        "$(sql "SELECT count(*) FROM job_items WHERE job_id IN ('${J_A}', '${J_B}') AND state = 'succeeded'")" 10
    equal "6. s1: the two flows succeeded before the restart" "$(sql "SELECT count(*) FROM jobs WHERE id IN ('${J_READ}', '${J_ACT}') AND state = 'succeeded'")" 2
    equal "6. s1: the sitemap's request ended ok before the restart" \
        "$(sql "SELECT s.outcome FROM requests r JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%/s1-map.xml%'" | tr '\n' ' ')" "ok "
    equal "5. s1: the item that waited for a persona and the second page are queued, not asked" \
        "$(sql "SELECT count(*) FROM job_items WHERE job_id IN ('${J_A}', '${J_C}') AND state = 'queued'") $(hits qa.kage.test /s1-c) $(hits page-a.test /s1-x2)" "2 0 0"
    no_cooling s1
    start_again s1
    finish_phase_jobs s1 13
    equal "6. s1: the flow that clicked succeeded" "$(state_of "${J_ACT}")" succeeded
    show s1 "after the restart"
    log="$(pages_seen)"
    equal "14. s1: each of the ten pages was asked once" "$(asked_ten s1 1 "${log}")" 10
    equal "14. s1: the caller's page was asked once" "$(hits page-e.test /s1-w "${log}")" 1
    equal "5. s1: c and x2 asked once after the restart; q and the refused never" "$(asked_other s1 "${log}")" "1 1 0 0 0"
    equal "14. s1: the flows' pages (r1 r2 a1 a2) were asked once each" "$(asked_flows s1 "${log}")" "1 1 1 1"
    equal "14. s1: the sitemap, the page it lists and the seed were asked once each" "$(asked_crawl s1)" "1 1 1"
    nothing_open s1
fi
wait

# --- s2: the wait is over before the pages are ------------------------------

echo
echo "==> s2: the same load, jobs.wind_down 5s"
setting KAGE__JOBS__WIND_DOWN=5s
recreate kage > /dev/null 2>&1
must ready 180
attempts_before="$(sql "SELECT count(*) FROM attempts WHERE reason = 'interrupted'")"
if load s2 && stop_under_load s2; then
    waited s2
    line="$(said 'they were cut')"
    note "s2: the log: ${line:0:400}"
    equal "15. s2: the log warns of the pages cut (ten, the caller's, two flows, the sitemap)" "$(number cut "${line}")" 14
    equal "7. s2: a stop that waits 5 s is done within 45 s" "$([ "${TOOK_STOP}" -le 45 ] && echo yes || echo "${TOOK_STOP} s")" yes
    show s2 "while the server is gone"
    equal "8. s2: 14 attempts are written down as provider_error, interrupted" \
        "$(($(sql "SELECT count(*) FROM attempts WHERE reason = 'interrupted' AND outcome = 'provider_error'") - attempts_before))" 14
    body="$(cat "${OUT}/s2-w.body")"
    note "s2: the waiting caller: HTTP $(cat "${OUT}/s2-w.status") $(($(cat "${OUT}/s2-w.at") - SIGNAL_AT)) s after the signal: $(jq --compact-output '{outcome, reason, attempts: [.attempts[]? | {outcome, reason}]}' <<< "${body}" 2> /dev/null)"
    check "10. s2: the caller who still waited is answered with the cut" '.outcome == "provider_error" and .reason == "interrupted"' "${body}"
    equal "10. s2: and its request is ended" "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/s2-w' AND finished_at IS NOT NULL")" 1
    no_cooling s2
    start_again s2
    finish_phase_jobs s2 9
    show s2 "after the restart"
    call GET "/v1/jobs/${J_CRAWL}"
    note "s2: the crawl's sitemaps: $(value '.crawl.sitemaps' | tr -d '\n ')"
    log="$(pages_seen)"
    equal "9. s2: each of the ten cut pages was asked twice" "$(asked_ten s2 2 "${log}")" 10
    equal "9. s2: and counts the cut attempt: interrupted, then ok, under one request" \
        "$(sql "SELECT count(*) FROM job_items i WHERE i.job_id IN ('${J_A}', '${J_B}') AND
            (SELECT string_agg(coalesce(a.reason, a.outcome), ',' ORDER BY a.n) FROM attempts a WHERE a.request_id = i.request_id) = 'interrupted,ok'")" 10
    equal "10. s2: the caller's page was not asked again" "$(hits page-e.test /s2-w "${log}")" 1
    equal "5. s2: c and x2 asked once after the restart; q and the refused never" "$(asked_other s2 "${log}")" "1 1 0 0 0"
    equal "11. s2: the reading flow ran again from its first step, the other not (r1 r2 a1 a2)" "$(asked_flows s2 "${log}")" "2 2 1 1"
    call GET "/v1/jobs/${J_ACT}"
    note "s2: the flow that had clicked: ${BODY:0:600}"
    equal "11. s2: it ended with the reason flow_acted" \
        "$(sql "SELECT string_agg(DISTINCT s.reason, ',') FROM requests r JOIN results s ON s.request_id = r.id WHERE r.job_id = '${J_ACT}'")" flow_acted
    equal "12. s2: the sitemap was asked again; the page it lists and the seed once" "$(asked_crawl s2)" "2 1 1"
    equal "12. s2: its cut request ended interrupted, the new one ok" \
        "$(sql "SELECT coalesce(s.reason, s.outcome) FROM requests r JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%/s2-map.xml%' ORDER BY r.created_at, r.id" | tr '\n' ' ')" "interrupted ok "
    nothing_open s2
fi
wait
note "warnings and errors of the last server:"
klog kage | grep -E 'WARN|ERROR|"level":"(warn|error)"' | tail -n 20 | cut -c 1-400 | sed 's/^/     | /'
finish
