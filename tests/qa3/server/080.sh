#!/usr/bin/env bash
# try: each engine's sidecar, then only its browser, dies under a batch page, a flow before and after its click, a sitemap and a session's page
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/080.md. Ten
# personas, five of each engine. Four rounds: firefox sidecar, firefox
# browsers, chromium sidecar, chromium browsers. In each, five works of the
# engine that dies are under way at once, each held by a page that answers
# late the first time, beside a batch of the other engine. A killed sidecar is
# started again after 20 s. A crawl's scout is made a persona of the engine
# that dies by a rule that gives its site's pages to the other engine. After
# each round all five personas of the engine must be at work at once again;
# the first of these looks also shows that the measure sees a sixth wait.
# The moment of each kill is drawn from the seed below (QA3_SEED=n). No round
# is begun after 30 minutes: what is left out is named.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

# --- a world of ten proxies ------------------------------------------------
ALLOW="$(sed -n 's/.*--allow, "\([^"]*\)".*/\1/p' "${QA3}/world.yaml" | head -n 1)"
{
    echo 'services:'
    echo '  kage:'
    echo '    depends_on:'
    for p in d e f g h i j; do echo "      proxy-${p}:"; echo '        condition: service_healthy'; done
    echo '    environment:'
    echo '      KAGE__PROXIES__STATIC_LIST: |'
    for p in a b c d e f g h i j; do echo "        proxy-${p}:3128:provider-${p}:e2e-only-${p}:DE"; done
    for p in d e f g h i j; do
        cat <<Y
  proxy-${p}:
    image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
    entrypoint: [node]
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    pids_limit: 128
    volumes:
      - /scripts/qa:/qa:ro
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-${p}, --pass, e2e-only-${p}, --allow, "${ALLOW}"]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:3128/__stats').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
Y
    done
} > "${OUT}/ten.yaml"

up "--overlay=${OUT}/ten.yaml" QA_PERSONAS=10 \
    'KAGE__PERSONAS__MIX=[{engine="chromium",os="linux",weight=50},{engine="firefox",os="windows",weight=50}]' \
    KAGE_SIDECAR_MAX_CONTEXTS=6 KAGE__SCHEDULER__MAX_CONTEXTS_PER_ENGINE=6 KAGE__SCHEDULER__MAX_BROWSER_SESSIONS=12 || exit 3

engines="$(sql "SELECT engine || ':' || count(*) FROM personas WHERE retired_at IS NULL GROUP BY engine ORDER BY engine" | tr '\n' ' ')"
note "personas: ${engines}"
must equal "setup: five personas of each engine" "${engines}" "chromium:5 firefox:5 "

add_rules <<'Y' > /dev/null
  page-c.test: { engines: [chromium] }
  page-d.test: { engines: [chromium] }
  page-e.test: { engines: [firefox] }
  page-f.test: { engines: [firefox] }
Y

HOOK="\"webhook\":{\"url\":\"${HOOKS}/080\",\"secret\":\"${HOOK_SECRET}\"}"
P=8091

# --- helpers of this try ---------------------------------------------------
words='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'
html() { echo "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>$1</title></head><body><h1>$1</h1>$2${words}</body></html>"; }
# prog <path> <body> <ms of the first answer> <ms of the later ones> [host] [content type]
prog() {
    page "$(jq --compact-output --null-input --arg path "$1" --arg body "$2" --argjson first "$3" --argjson later "$4" \
        --arg host "${5:-}" --arg type "${6:-text/html; charset=utf-8}" '
        def answer(ms): {body: $body, delay_ms: ms, headers: {"content-type": $type}};
        {path: $path, times: [answer($first), answer($later)]} + (if $host == "" then {} else {host: $host} end)')"
}
seen() { asked "$1"; }
posted() { jq --arg path "$1" '[.[] | select(.url == $path and .method == "POST")] | length' <<< "$(pages_seen)"; }
sitemap_asked() { jq --arg host "$1" '[.[] | select(.host == $host and .url == "/sitemap.xml")] | length' <<< "$(pages_seen)"; }
has() { [ "$(seen "$1")" -ge 1 ]; }
has_post() { [ "$(posted "$1")" -ge 1 ]; }
has_sitemap() { [ "$(sitemap_asked "$1")" -ge 1 ]; }
# the request of a page, and of a flow (the one of the job's requests with attempts)
rq() { sql "SELECT id FROM requests WHERE url = '$1' ORDER BY created_at LIMIT 1"; }
rq_job() { sql "SELECT r.id FROM requests r WHERE r.job_id = '$1' AND EXISTS (SELECT 1 FROM attempts a WHERE a.request_id = r.id) ORDER BY r.created_at LIMIT 1"; }
# attempts <request>: n|engine|persona|outcome|reason|pause before it in seconds
attempts() {
    sql "SELECT n, engine, persona_id, outcome, coalesce(reason,''), coalesce(round(extract(epoch FROM started_at - lag(finished_at) OVER (ORDER BY n))::numeric, 1)::text, '') FROM attempts WHERE request_id = '$1' ORDER BY n"
}
rows() { grep -c '|' <<< "$1"; }
first_cut() { local out; out="$(head -n 1 <<< "$1" | cut -d '|' -f 4)"; [ -n "${out}" ] && [ "${out}" != ok ]; }
show() { note "$1:"; sed 's/^\([0-9]*|[a-z]*|\)[0-9a-f-]*\(......\)|/\1..\2|/; s/^/     | /' <<< "$2"; }
result() { call GET "/v1/results/$1"; }
# ended <what> <request> <mark>: the request has one end, with a reason when it
# is not ok, and an ok one holds the page's words.
ended() {
    result "$2"
    local outcome reason state
    outcome="$(value '.outcome // ""')" reason="$(value '.reason // ""')" state="$(value '.state // ""')"
    note "$1: HTTP ${STATUS} state=${state} outcome=${outcome} reason=${reason}"
    if [ "${STATUS}" != 200 ] || [ "${state}" = running ] || [ -z "${outcome}" ]; then
        fail "2: $1 ended" "HTTP ${STATUS} $(head -c 600 <<< "${BODY}")"
    elif [ "${outcome}" = ok ]; then
        if grep -q "$3" <<< "${BODY}"; then pass "2: $1 ended ok and holds its page"; else fail "2: $1 is ok and holds its page" "$(head -c 900 <<< "${BODY}")"; fi
    elif [ -n "${reason}" ]; then
        pass "2: $1 ended ${outcome} with a reason (${reason})"
    else
        fail "2: $1 ended with a reason" "outcome ${outcome}, no reason"
    fi
    OUTCOME="${outcome}" REASON="${reason}"
}
at_most() { if [ "$2" -le "$3" ]; then pass "$1 ($2)"; else fail "$1" "came $2 times, at most $3"; fi; }

kill_browsers() {
    local pids
    pids="$(docker top "$(_container "browser-$1")" -eo pid,args | awk '/\/opt\/(google\/chrome|camoufox)\// && !/ node / { print $1 }')"
    KILLED="$(wc -w <<< "${pids}")"
    # shellcheck disable=SC2086
    if [ "${KILLED}" -gt 0 ]; then sudo kill -KILL ${pids} 2> /dev/null; fi
    note "killed ${KILLED} processes of the ${1} browsers"
}

# at_once <tag> <engine> <how many>: that many fetches at the same time, each
# held 20 s. Leaves SPREAD (seconds between the first and the last request the
# sites got), OKS and WHO (personas, different ones).
at_once() {
    local tag="$1" engine="$2" many="$3" k hosts
    # Six sites that the engine may read and whose scout none of its personas is.
    local fifth=page-e.test
    if [ "${engine}" = chromium ]; then fifth=page-c.test; fi
    hosts=(page-a.test page-b.test qa.kage.test other.qa.test "${fifth}" page-f.test)
    for k in $(seq 1 "${many}"); do prog "/${tag}/at${k}" "$(html "Once ${k}" "<p>MARK-${tag}-${k}</p>")" 20000 20000; done
    for k in $(seq 1 "${many}"); do
        (CALL_LIMIT=120 fetch "http://${hosts[k - 1]}:${P}/${tag}/at${k}" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"max_retries\":0"
            echo "${STATUS} $(value '.outcome // ""') $(value '.reason // ""')" > "${OUT}/${tag}.at${k}") &
    done
    wait
    SPREAD="$(jq --arg prefix "/${tag}/at" '[.[] | select(.url | startswith($prefix)) | .at | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601] | if length == 0 then -1 else max - min end' <<< "$(pages_seen)")"
    OKS="$(cat "${OUT}/${tag}".at* | grep -c '^200 ok')"
    WHO="$(sql "SELECT count(DISTINCT a.persona_id) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%/${tag}/at%'")"
    note "${tag}: ${many} at once: ${OKS} ok, ${WHO} personas, ${SPREAD} s between first and last: $(cat "${OUT}/${tag}".at* | tr '\n' ';')"
}

# --- a round ---------------------------------------------------------------
# round <n> <engine that dies> <other> sidecar|browser <the sitemap's site>
round() {
    local n="$1" E="$2" O="$3" K="$4" S="$5" w="w$1" i sid='' sp='' scout scout_engine
    local T="round ${n} (${E} ${K})"
    echo "==> ${T}"

    prog "/${w}/batch" "$(html Batch "<p>MARK-${w}-batch</p>")" 40000 1000
    prog "/${w}/next" "$(html Next "<p>MARK-${w}-next</p>")" 500 500
    prog "/${w}/beside" "$(html Beside "<p>MARK-${w}-beside</p>")" 40000 1000
    prog "/${w}/beside2" "$(html Beside2 "<p>MARK-${w}-beside2</p>")" 500 500
    prog "/${w}/session" "$(html Session "<p>MARK-${w}-session</p>")" 45000 1000
    prog "/${w}/after" "$(html After "<p>MARK-${w}-after</p>")" 500 500
    prog "/${w}/fb-form" "$(html Form "<form method=\"post\" action=\"/${w}/fb-send\"><input id=\"name\" name=\"name\"> <button id=\"send\">Send</button></form>")" 40000 500
    prog "/${w}/fb-send" "$(html Sent "<p id=\"sent\">MARK-${w}-fb</p>")" 500 500
    prog "/${w}/fa-form" "$(html Form "<form method=\"post\" action=\"/${w}/fa-send\"><input id=\"name\" name=\"name\"> <button id=\"send\">Send</button></form>")" 200 200
    prog "/${w}/fa-send" "$(html Sent "<p id=\"sent\">MARK-${w}-fa</p>")" 45000 500
    prog /sitemap.xml "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>http://${S}:${P}/${w}/listed</loc></url></urlset>" 45000 500 "${S}" application/xml
    prog "/${w}/seed" "$(html Seed "<p>MARK-${w}-seed</p>")" 300 300
    prog "/${w}/listed" "$(html Listed "<p>MARK-${w}-listed</p>")" 300 300

    # the sitemap first, so that its scout is free; then a session whose
    # persona is not that scout; then the rest, on whoever is free
    job "{\"type\":\"crawl\",\"seeds\":[\"http://${S}:${P}/${w}/seed\"],\"use_sitemaps\":true,\"max_pages\":3,\"max_depth\":1,\"defaults\":{\"level\":3,\"include\":[\"dom\"]},${HOOK}}"
    local crawl="${JOB}"
    until_true 40 "${T}: the sitemap is under way" has_sitemap "${S}"
    scout="$(sql "SELECT persona_id FROM site_scouts WHERE site = '${S}'")"
    scout_engine="$(sql "SELECT engine FROM personas WHERE id = '${scout}'")"
    if [ "${scout_engine}" = "${E}" ]; then pass "setup: ${T}: the scout of ${S} is of the engine that dies"; else not_met "${T}: the scout of ${S} is '${scout_engine}'"; fi

    for i in 1 2 3 4 5 6 7 8; do
        sid="${w}-s${i}"
        call POST /v1/sessions "{\"id\":\"${sid}\",\"domain\":\"other.qa.test\",\"persona\":{\"engines\":[\"${E}\"]}}"
        sp="$(sql "SELECT persona_id FROM sessions WHERE id = '${sid}'")"
        if [ -n "${sp}" ] && [ "${sp}" != "${scout}" ]; then break; fi
        if [ "${i}" = 8 ]; then break; fi
        note "session ${sid}: HTTP ${STATUS}, on the scout or on nobody: another one"
        call DELETE "/v1/sessions/${sid}"
    done
    rm -f "${OUT}/${w}.session.status"
    (CALL_LIMIT=250 fetch "http://other.qa.test:${P}/${w}/session" 3 "\"session_id\":\"${sid}\",\"include\":[\"dom\"]"
        printf '%s' "${BODY}" > "${OUT}/${w}.session.body"
        echo "${STATUS}" > "${OUT}/${w}.session.status") &
    until_true 30 "${T}: the session's page is under way" has "/${w}/session"

    job "{\"type\":\"batch\",\"urls\":[\"http://page-a.test:${P}/${w}/batch\",\"http://page-a.test:${P}/${w}/next\"],\"defaults\":{\"level\":3,\"include\":[\"dom\"],\"persona\":{\"engines\":[\"${E}\"]}},${HOOK}}"
    local batch="${JOB}"
    job "{\"type\":\"batch\",\"urls\":[\"http://page-b.test:${P}/${w}/beside\",\"http://page-b.test:${P}/${w}/beside2\"],\"defaults\":{\"level\":3,\"include\":[\"dom\"],\"persona\":{\"engines\":[\"${O}\"]}},${HOOK}}"
    local beside="${JOB}" before after
    flow() {
        echo "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"${E}\"]},\"behavior\":{\"dwell_ms\":500},\"timeout_ms\":90000,\"include\":[\"dom\"],${HOOK},\"actions\":[
            {\"action\":\"goto\",\"url\":\"$1\"},{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"lamp\"},{\"action\":\"click\",\"selector\":\"#send\"},
            {\"action\":\"wait_for\",\"selector\":\"#sent\",\"timeout_ms\":60000},{\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    }
    job "$(flow "http://page-b.test:${P}/${w}/fb-form")"
    before="${JOB}"
    job "$(flow "http://qa.kage.test:${P}/${w}/fa-form")"
    after="${JOB}"

    until_true 30 "${T}: the batch's page is under way" has "/${w}/batch"
    until_true 30 "${T}: the page beside is under way" has "/${w}/beside"
    until_true 30 "${T}: the flow before its click is under way" has "/${w}/fb-form"
    until_true 30 "${T}: the flow has sent its form" has_post "/${w}/fa-send"
    sleep "$((RANDOM % 4))"
    equal "setup: ${T}: nothing of the five had gone further at the kill" "$(seen "/${w}/next") $(posted "/${w}/fb-send") $(cat "${OUT}/${w}.session.status" 2> /dev/null)" "0 0 "

    # the death
    note "kill at $(date -u +%H:%M:%S)"
    if [ "${K}" = sidecar ]; then
        local died="${SECONDS}"
        svc kill "browser-${E}" > /dev/null 2>&1
        sleep 4
        CALL_LIMIT=8 call GET /readyz '' ''
        equal "13: ${T}: ready while that sidecar is down" "${STATUS}" 200
        CALL_LIMIT=14 fetch "http://qa.kage.test:${P}/${w}/after" 3 "\"persona\":{\"engines\":[\"${O}\"]},\"max_retries\":0"
        check "12: ${T}: the other engine reads while that sidecar is down" '.outcome == "ok"'
        while [ $((SECONDS - died)) -lt 20 ]; do sleep 1; done
        svc start "browser-${E}" > /dev/null 2>&1
        note "started again at $(date -u +%H:%M:%S), $((SECONDS - died)) s after the kill"
    else
        kill_browsers "${E}"
        if [ "${KILLED}" -eq 0 ]; then not_met "${T}: there was a browser to kill"; fi
    fi

    local one
    for one in "${batch}" "${beside}" "${before}" "${after}" "${crawl}"; do job_end "${one}" 150; done
    until_true 200 "${T}: the session's caller has an answer" test -f "${OUT}/${w}.session.status"
    wait

    # what became of each
    local a id mark
    for one in batch next; do
        id="$(rq "http://page-a.test:${P}/${w}/${one}")"
        a="$(attempts "${id}")"
        show "${T}: ${one}'s attempts" "${a}"
        ended "${T}: the batch's page '${one}'" "${id}" "MARK-${w}-${one}"
        at_most "3: ${T}: '${one}' asked at most three times" "$(seen "/${w}/${one}")" 3
        if [ "${one}" = batch ]; then
            if first_cut "${a}"; then
                pass "setup: ${T}: the batch's page was cut"
                if [ "$(rows "${a}")" -ge 2 ]; then pass "1: ${T}: the batch's page was tried again"; else fail "1: ${T}: the batch's page was tried again" "${a}"; fi
                if [ "${K}" = browser ]; then equal "2: ${T}: with the sidecar there the batch's page ends ok" "${OUTCOME}" ok; fi
            else
                not_met "${T}: the batch's page was cut"
            fi
        fi
    done

    for one in beside beside2; do
        id="$(rq "http://page-b.test:${P}/${w}/${one}")"
        a="$(attempts "${id}")"
        ended "${T}: the page '${one}' of the other engine" "${id}" "MARK-${w}-${one}"
        equal "12: ${T}: '${one}' of the other engine: ok, one attempt, asked once" "${OUTCOME} $(rows "${a}") $(seen "/${w}/${one}")" "ok 1 1"
    done

    local body code
    code="$(cat "${OUT}/${w}.session.status" 2> /dev/null)"
    body="$(cat "${OUT}/${w}.session.body" 2> /dev/null)"
    note "${T}: the session's caller: HTTP ${code} $(jq -c '{outcome, reason, state, job_id, code, detail}' <<< "${body}" 2> /dev/null)"
    if [ "${code}" = 202 ]; then job_end "$(value .job_id "${body}")" 120; fi
    id="$(rq "http://other.qa.test:${P}/${w}/session")"
    a="$(attempts "${id}")"
    show "${T}: the session page's attempts" "${a}"
    ended "${T}: the session's page" "${id}" "MARK-${w}-session"
    at_most "3: ${T}: the session's page asked at most three times" "$(seen "/${w}/session")" 3
    if first_cut "${a}"; then
        if [ "$(rows "${a}")" -ge 2 ]; then pass "1: ${T}: the session's page was tried again"; else fail "1: ${T}: the session's page was tried again" "${a}"; fi
        equal "5: ${T}: every attempt of the session's page is its persona's" "$(cut -d '|' -f 3 <<< "${a}" | sort -u)" "${sp}"
        if [ "${K}" = browser ]; then equal "2: ${T}: with the sidecar there the session's page ends ok" "${OUTCOME}" ok; fi
    else
        not_met "${T}: the session's page was cut"
    fi

    # the flow before its click
    id="$(rq_job "${before}")"
    a="$(attempts "${id}")"
    show "${T}: the attempts of the flow before its click" "${a}"
    ended "${T}: the flow before its click" "${id}" "MARK-${w}-fb"
    if first_cut "${a}"; then
        if [ "$(rows "${a}")" -ge 2 ]; then pass "6: ${T}: the flow that had not clicked was run again"; else fail "6: ${T}: the flow that had not clicked was run again" "${a}"; fi
        if [ "${REASON}" != flow_acted ]; then pass "6: ${T}: it does not say flow_acted"; else fail "6: ${T}: it does not say flow_acted" "${a}"; fi
        if [ "${K}" = browser ]; then equal "2: ${T}: with the sidecar there that flow ends ok" "${OUTCOME}" ok; fi
    else
        not_met "${T}: the flow before its click was cut"
    fi
    if [ "${OUTCOME}" = ok ]; then
        equal "6: ${T}: its form came once" "$(posted "/${w}/fb-send")" 1
    else
        at_most "6: ${T}: its form came at most once" "$(posted "/${w}/fb-send")" 1
    fi
    at_most "3: ${T}: its first page asked at most three times" "$(seen "/${w}/fb-form")" 3

    # the flow after its click
    id="$(rq_job "${after}")"
    a="$(attempts "${id}")"
    show "${T}: the attempts of the flow after its click" "${a}"
    ended "${T}: the flow after its click" "${id}" "MARK-${w}-fa"
    equal "7: ${T}: the flow that had clicked: one attempt, flow_acted" "$(rows "${a}") ${REASON}" "1 flow_acted"
    equal "7: ${T}: its form came once, its page was asked once" "$(posted "/${w}/fa-send") $(seen "/${w}/fa-form")" "1 1"
    call GET "/v1/jobs/${after}/items"
    local steps
    steps="$(value '.items[] | select(.step != null) | "\(.seq) \(.step.action) ok=\(.step.ok) state=\(.state) error=\(.error // .step.error // "")"')"
    show "${T}: its steps" "${steps}"
    if [ "${K}" = browser ]; then
        # the first step that did not succeed is the one the browser left
        local undone='[.items[] | select(.step != null)] | sort_by(.seq) | map(select(.step.ok != true))'
        check "8: ${T}: the cut step says the browser ended" "${undone}"' | .[0] | (.step.error // .error // "") | startswith("browser_ended")'
        check "8: ${T}: the steps after it are not_run" "${undone}"' | .[1:] | length >= 1 and all((.step.error // .error // "") + " " + (.error // "") | test("not_run"))'
    fi

    # the sitemap
    id="$(rq "http://${S}:${P}/sitemap.xml")"
    a="$(attempts "${id}")"
    show "${T}: the sitemap's attempts" "${a}"
    call GET "/v1/results/${id}"
    note "${T}: the sitemap's request: HTTP ${STATUS} $(jq -c '{outcome, reason, state}' <<< "${BODY}" 2> /dev/null)"
    call GET "/v1/jobs/${crawl}"
    local maps
    maps="$(value '[.crawl.sitemaps[] | "\(.state):\(.urls)"] | join(",")')"
    note "${T}: the crawl: $(value .state), sitemaps ${maps}, $(jq -c '.crawl | {fetched, failed, ended}' <<< "${BODY}" 2> /dev/null)"
    check "9: ${T}: the crawl ended and says what became of its sitemap" '(.state == "succeeded" or .state == "partial") and ([.crawl.sitemaps[].state] | length == 1 and all(. != "waiting"))'
    id="$(rq "http://${S}:${P}/${w}/seed")"
    ended "${T}: the crawl's seed" "${id}" "MARK-${w}-seed"
    equal "9: ${T}: the crawl's seed was read" "${OUTCOME}" ok
    at_most "9: ${T}: the sitemap asked at most three times" "$(sitemap_asked "${S}")" 3
    equal "10: ${T}: only the scout asked for the sitemap" "$(cut -d '|' -f 3 <<< "${a}" | sort -u)" "${scout}"
    equal "10: ${T}: the scout read no page of its site" "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE 'http://${S}:%' AND r.url NOT LIKE '%/sitemap.xml' AND a.persona_id = '${scout}'")" 0

    # after: nothing stays taken
    until_true 90 "${T}: the sidecar is healthy" healthy "browser-${E}"
    CALL_LIMIT=90 fetch "http://other.qa.test:${P}/${w}/after" 3 "\"session_id\":\"${sid}\""
    check "11: ${T}: the session's next fetch is ok" '.outcome == "ok"'
    equal "11: ${T}: by the session's persona" "$(sql "SELECT DISTINCT a.persona_id FROM attempts a WHERE a.request_id = '$(value .id)'")" "${sp}"
    call DELETE "/v1/sessions/${sid}"
    at_once "${w}x" "${E}" 5
    equal "14: ${T}: five fetches of ${E} at once all end ok, on five personas" "${OKS} ${WHO}" "5 5"
    if [ "${SPREAD}" -ge 0 ] && [ "${SPREAD}" -lt 19 ]; then pass "14: ${T}: all five were at work at once"; else fail "14: ${T}: all five were at work at once" "${SPREAD} s between the first and the last request"; fi
    if [ "${n}" = 1 ]; then
        at_once "${w}y" "${E}" 6
        if [ "${SPREAD}" -ge 19 ]; then pass "14: control: a sixth fetch of five personas is seen to wait"; else fail "14: control: a sixth fetch of five personas is seen to wait" "${SPREAD} s"; fi
    fi
    prog "/${w}/ff-page" "$(html Flow "<p id=\"here\">MARK-${w}-ff</p>")" 200 200
    job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"${E}\"]},\"behavior\":{\"dwell_ms\":500},\"actions\":[{\"action\":\"goto\",\"url\":\"http://page-a.test:${P}/${w}/ff-page\"},{\"action\":\"wait_for\",\"selector\":\"#here\"}]}"
    job_end "${JOB}" 90
    equal "14: ${T}: a new flow of ${E} succeeds" "$(value .state)" succeeded

    # nobody's block
    equal "15: ${T}: no persona cools on a site" "$(sql "SELECT persona_id, domain, last_outcome FROM persona_domain_state WHERE cooldown_until > now()")" ""
    equal "15: ${T}: no breaker is open" "$(sql "SELECT domain, state FROM domain_breakers WHERE state <> 'closed' OR block_count_1h > 0")" ""
    equal "15: ${T}: no site was held as paused" "$(sql "SELECT count(*) FROM attempts WHERE reason IN ('server_errors', 'domain_paused')") $(sql "SELECT count(*) FROM results r JOIN requests q ON q.id = r.request_id WHERE q.url LIKE '%/${w}%' AND r::text ~ 'server_errors|domain_paused'")" "0 0"
    note "${T}: personas not active: $(sql "SELECT engine, state FROM personas WHERE retired_at IS NULL AND state <> 'active'" | tr '\n' ' ')"
    note "${T}: the server's last warnings:"
    klog | grep '"level":"\(WARN\|ERROR\)"' | tail -n 8 | cut -c 1-320 | sed 's/^/     | /'
}

n=0
for plan in "firefox chromium sidecar page-c.test" "firefox chromium browser page-d.test" \
    "chromium firefox sidecar page-e.test" "chromium firefox browser page-f.test"; do
    n=$((n + 1))
    if [ "${SECONDS}" -gt 1800 ]; then
        not_met "round ${n} (${plan}) was not begun: ${SECONDS} s gone"
        continue
    fi
    # shellcheck disable=SC2086
    round "${n}" ${plan}
done

equal "16: nobody asked for /robots.txt" "$(seen /robots.txt)" 0
books 150
finish
