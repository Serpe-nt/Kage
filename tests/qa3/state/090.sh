#!/usr/bin/env bash
# try: a site that answers 600, 799 or 999, and a zero character in a page's JSON-LD, title, XHR body and console line
# limit: 40m
#
# Each status on a site of its own at levels 0, 2 and 3, then each place a
# zero character can come from, one request each, then two batches of three
# pages with the odd one in the middle. For every page: the answer, the rows of
# requests, attempts and results, and the server's new warnings and errors. The
# numbers in the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

TEXT='<p>This page can be read like any other, with words enough in it to count as a page.</p>'
SEEN=0
# logs_new: the server's lines at warn and error since the last call.
logs_new() {
    local all count
    all="$(klog | grep -iE '"level":"(warn|error)"' | sed 's/"timestamp":"[^"]*",//')"
    count="$(grep -c . <<< "${all}")"
    if [ "${count}" -gt "${SEEN}" ]; then
        note "$((count - SEEN)) new line(s) at warn or error, the last of them:"
        tail -n "+$((SEEN + 1))" <<< "${all}" | tail -n 6 | cut -c 1-300 | sed 's/^/     log: /'
    fi
    SEEN="${count}"
}
# rows <path>: what the database holds of the page with that path.
rows() {
    note "requests (level|outcome|ended): $(sql "SELECT level, coalesce(outcome, '-'), finished_at IS NOT NULL FROM requests WHERE url LIKE '%$1'" | tr '\n' ';')"
    note "attempts (n|render|outcome|status|reason): $(sql "SELECT a.n, a.render, a.outcome, coalesce(a.status::text, '-'), coalesce(a.reason, '-') FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.url LIKE '%$1' ORDER BY a.n" | tr '\n' ';')"
    note "results (outcome|status|reason): $(sql "SELECT s.outcome, coalesce(s.status::text, '-'), coalesce(s.reason, '-') FROM results s JOIN requests r ON r.id = s.request_id WHERE r.url LIKE '%$1'" | tr '\n' ';')"
}
# said <path>: the last answer in short.
said() {
    note "answer: HTTP ${STATUS} [code, outcome, status, reason, attempts] $(value '[.code, .outcome, .status, .reason, (.attempts | length?)] | @json') asked=$(asked "$1") after ${TOOK} s"
    if [ "${STATUS}" != 200 ]; then note "body: $(head -c 400 <<< "${BODY}")"; fi
}
# probe <url>: the status the site sends, asked past Kage through one proxy of
# the world (its made-up credential stands in the world's own files).
probe() {
    local host="${1#http://}"
    host="${host%%/*}"
    dc exec -T world node -e "require('node:http').get({host:'proxy-a',port:3128,path:'$1',headers:{host:'${host}','proxy-authorization':'Basic '+Buffer.from('provider-a:e2e-only-a').toString('base64')}},(r)=>{console.log(r.statusCode);r.resume()}).on('error',(e)=>console.log(String(e)))" 2>&1 | tail -n 1
}
# program <path> <status> <body>
program() { page "$(jq -nc --arg path "$1" --argjson status "$2" --arg body "$3" '{path: $path, status: $status, body: $body}')"; }
# ordinary <path> <status>: a readable page with that status.
ordinary() { program "$1" "$2" "<html><head><title>Status $2</title></head><body><h1>Status $2</h1>${TEXT}</body></html>"; }

logs_new > /dev/null

echo "==> what a site sends, past Kage"
declare -A SENT HOST=([200]=page-a [404]=page-b [599]=page-c [600]=page-d [799]=page-e [999]=page-f)
for code in 200 404 599 600 799 999; do
    ordinary "/probe${code}" "${code}"
    SENT[${code}]="$(probe "http://${HOST[${code}]}.test:8091/probe${code}")"
    note "programmed ${code}, the proxy relays: ${SENT[${code}]}"
done

echo "==> each status at levels 0, 2 and 3"
for code in 200 404 599 600 799 999; do
    for level in 0 2 3; do
        path="/s${code}-l${level}"
        what="status ${code} at level ${level}"
        echo "--> ${what}"
        # Another number from the proxy: this status cannot reach Kage.
        if [[ "${SENT[${code}]}" =~ ^[0-9]{3}$ ]] && [ "${SENT[${code}]}" != "${code}" ]; then
            not_met "${what}: the proxy relays ${SENT[${code}]} for it"
            continue
        fi
        ordinary "${path}" "${code}"
        CALL_LIMIT=75 fetch "http://${HOST[${code}]}.test:8091${path}" "${level}" '"max_retries":0'
        said "${path}"
        rows "${path}"
        logs_new
        status="$(value .status)" outcome="$(value .outcome)" reason="$(value '.reason // "-"')"
        id="$(value '.id // empty')" tries="$(value '.attempts | length?')" times="$(asked "${path}")"
        if [ "${times}" = 0 ]; then
            not_met "${what}: the site was never asked (HTTP ${STATUS}, reason ${reason})"
            continue
        fi
        equal "1. ${what}: the fetch is answered 200, not with a problem" "${STATUS}" 200
        [ "${STATUS}" = 200 ] || continue
        if [ "${status}" != "${code}" ] && { [ "${reason}" = navigation_failed ] || [ "${reason}" = proxy_failed ]; }; then
            not_met "${what}: the status did not reach Kage (outcome ${outcome}, reason ${reason})"
            continue
        fi
        case "${code}" in
        200 | 404)
            equal "2. ${what}: the status and outcome" "${status} ${outcome}" "${code} ok"
            equal "2. ${what}: one attempt, asked once" "${tries} ${times}" "1 1"
            ;;
        599)
            note "outcome of a 599: ${outcome}"
            equal "3. ${what}: the answer has the site's status, and no ok" "${status} $([ "${outcome}" = ok ] && echo ok || echo not-ok)" "599 not-ok"
            ;;
        *) equal "4. ${what}: the answer has the site's status" "${status}" "${code}" ;;
        esac
        equal "4. ${what}: the attempt and the result are stored with it (attempt|result)" \
            "$(sql "SELECT (SELECT string_agg(coalesce(a.status::text, '-'), ',' ORDER BY a.n) FROM attempts a WHERE a.request_id = r.id), (SELECT s.status FROM results s WHERE s.request_id = r.id) FROM requests r WHERE r.url LIKE '%${path}'")" "${code}|${code}"
        call GET "/v1/results/${id}"
        equal "5. ${what}: read again it says the same (HTTP, status, outcome)" "${STATUS} $(value .status) $(value .outcome)" "200 ${status} ${outcome}"
    done
done

# zero <sentence> <what> <url> <level> <members> <jq: holds> <jq: shown> [path the page's script asks]
zero() {
    local n="$1" what="$2" url="$3" path="/${3##*/}" level="$4" id
    echo "--> ${what}"
    CALL_LIMIT=75 fetch "${url}" "${level}" "\"max_retries\":0,$5"
    said "${path}"
    rows "${path}"
    logs_new
    if [ "$(asked "${path}")" = 0 ]; then
        not_met "${what}: the site was never asked (HTTP ${STATUS} $(value '.reason // .code'))"
        return
    fi
    if [ -n "${8:-}" ]; then
        if [ "$(asked "$8")" = 0 ]; then
            not_met "${what}: the page's script never asked $8"
            return
        fi
    fi
    if [ "${STATUS}" != 200 ]; then
        fail "${n}. ${what}: the fetch is answered 200" "HTTP ${STATUS} ${BODY}"
        return
    fi
    note "the part, as answered: $(jq -c "$7" <<< "${BODY}" 2>&1 | head -c 600)"
    check "${n}. ${what}: the fetch is ok and has the part" ".outcome == \"ok\" and ($6)"
    id="$(value .id)"
    call GET "/v1/results/${id}"
    check "${n}. ${what}: the result is stored and read again with the part" ".outcome == \"ok\" and ($6)"
}

echo "==> a zero character in what a page holds"
# The single quotes keep the six characters of the escape as they are.
LD='<html><head><title>Data</title><script type="application/ld+json">{"name":"a\u0000b"}</script></head><body><h1>Data</h1>'"${TEXT}"'</body></html>'
LD_HOLDS='(.extract.jsonld | length) == 1'
LD_SHOWN='{jsonld: .extract.jsonld, name_code_points: [.extract.jsonld[]?.name | explode]}'
for level in 0 3; do
    program "/ld-l${level}" 200 "${LD}"
    zero 6 "JSON-LD with the escape at level ${level}" "${PAGES}/ld-l${level}" "${level}" '"include":["extract"]' "${LD_HOLDS}" "${LD_SHOWN}"
done

TITLE_HOLDS='(.extract.title // "") | (startswith("a") and endswith("b"))'
TITLE_SHOWN='{title: .extract.title, code_points: (.extract.title // "" | explode)}'
# At level 0 a real zero byte: jq makes it of its own escape, the site sends the byte.
page "$(jq -nc --arg text "${TEXT}" '{path: "/title-l0", body: ("<html><head><title>a\u0000b</title></head><body><h1>Title</h1>" + $text + "</body></html>")}')"
zero 9 "a zero byte in the title at level 0" "${PAGES}/title-l0" 0 '"include":["extract"]' "${TITLE_HOLDS}" "${TITLE_SHOWN}"
program /title-l3 200 '<html><head><title>Plain</title></head><body><h1>Title</h1>'"${TEXT}"'<script>document.title="a\u0000b"</script></body></html>'
zero 9 "a title set by script at level 3" "${PAGES}/title-l3" 3 '"include":["extract","dom"]' "${TITLE_HOLDS}" "${TITLE_SHOWN}"

xhr_page() { program "$1" 200 '<html><head><title>Calls</title></head><body><h1>Calls</h1>'"${TEXT}"'<script>var x = new XMLHttpRequest(); x.open("GET", "'"$2"'"); x.send();</script></body></html>'; }
XHR_SHOWN='[.xhr.responses[]? | {url, status, bytes, body_code_points: (.body // "" | explode)}]'
# The body as asked for: the escape, six characters of JSON.
page "$(jq -nc --arg body '{"name":"a\u0000b"}' '{path: "/data-escape", headers: {"content-type": "application/json"}, body: $body}')"
# And beside it a body with the zero byte itself.
page "$(jq -nc '{path: "/data-byte", headers: {"content-type": "application/json"}, body: "{\"name\":\"a\u0000b\"}"}')"
for kind in escape byte; do
    xhr_page "/xhr-${kind}" "/data-${kind}"
    zero 7 "an XHR whose body holds the ${kind}, at level 3" "${PAGES}/xhr-${kind}" 3 \
        '"include":["xhr"],"xhr":{"content_types":["application/json"]},"wait":{"until":"network_idle"}' \
        "any(.xhr.responses[]?; (.url | endswith(\"/data-${kind}\")) and ((.body // \"\") | contains(\"name\")))" \
        "${XHR_SHOWN}" "/data-${kind}"
done

# A firefox persona: chromium's capture holds no console.* calls. A site of its
# own that no level 0 request reads, so that no firefox persona is its scout.
program /console-l3 200 '<html><head><title>Log</title></head><body><h1>Log</h1>'"${TEXT}"'<script>console.log("a\u0000b")</script></body></html>'
zero 8 "a console line at level 3" "http://other.qa.test:8091/console-l3" 3 '"include":["console"],"persona":{"engines":["firefox"]}' \
    'any(.console[]?; (.text | startswith("a")) and (.text | endswith("b")))' \
    '[.console[]? | {level, source, text, code_points: (.text | explode)}]'

# run_batch <sentence> <what> <host> <prefix> <more defaults> <the odd page must succeed: yes|no>
# No text says that a 999 page succeeds: then the job's state only has to fit its items.
run_batch() {
    local n="$1" what="$2" url="http://$3:8091/$4" items state i wanted=succeeded
    echo "--> ${what}"
    job "{\"type\":\"batch\",\"urls\":[\"${url}-1\",\"${url}-2\",\"${url}-3\"],\"defaults\":{\"level\":2$5}}"
    if [ -z "${JOB}" ]; then
        fail "${n}. ${what}: the batch is taken" "HTTP ${STATUS} ${BODY}"
        return
    fi
    job_end "${JOB}" 200
    state="$(value .state)"
    note "job: [state, error, items] $(value '[.state, .error, .items] | @json')"
    call GET "/v1/jobs/${JOB}/items?results=false"
    items="${BODY}"
    note "items: [seq, state, outcome, error] $(jq -c '[.items[] | [.seq, .state, .outcome, .error]]' <<< "${items}")"
    note "items (seq|claims|waits_for): $(sql "SELECT seq, claims, coalesce(waits_for, '-') FROM job_items WHERE job_id = '${JOB}' ORDER BY seq" | tr '\n' ';')"
    for i in 1 2 3; do
        note "page /$4-${i}: asked $(asked "/$4-${i}")"
        rows "/$4-${i}"
    done
    logs_new
    check "${n}. ${what}: all three items ended" '[.items[] | select(.state == "succeeded" or .state == "failed")] | length == 3' "${items}"
    check "${n}. ${what}: the two ordinary pages succeeded" '[.items[0].state, .items[2].state] == ["succeeded", "succeeded"]' "${items}"
    note "the odd page's item: $(jq -r '.items[1].state' <<< "${items}")"
    if [ "$6" = yes ]; then
        check "${n}. ${what}: the odd page succeeded too" '.items[1].state == "succeeded"' "${items}"
    elif [ "$(jq -r '.items[1].state' <<< "${items}")" != succeeded ]; then
        wanted=partial
    fi
    equal "${n}. ${what}: the job ended, as its items say" "${state}" "${wanted}"
    equal "${n}. ${what}: one attempt for each page" \
        "$(sql "SELECT count(*) FROM attempts a JOIN job_items i ON i.request_id = a.request_id WHERE i.job_id = '${JOB}'")" 3
    case "${state}" in
    succeeded | partial | failed | cancelled) ;;
    *)
        call POST "/v1/jobs/${JOB}/cancel"
        note "cancelled, so that it is not in the way of the next: HTTP ${STATUS}"
        ;;
    esac
}

echo "==> two batches of three pages, the odd one in the middle"
ordinary /b999-1 200
ordinary /b999-2 999
ordinary /b999-3 200
run_batch 10 "a batch with a page of status 999" other.qa.test b999 '' no
ordinary /bld-1 200
program /bld-2 200 "${LD}"
ordinary /bld-3 200
run_batch 11 "a batch with the JSON-LD page" page-a.test bld ',"include":["extract"]' yes

echo "==> after all of it"
open_requests() { sql "SELECT url FROM requests WHERE api_key_id IS NOT NULL AND finished_at IS NULL ORDER BY url"; }
for _ in $(seq 1 30); do
    [ -z "$(open_requests)" ] && break
    sleep 1
done
rows /bld-2
logs_new
note "server log lines: $(klog | grep -c .), of them at warn or error: ${SEEN}"
equal "12. no request is left without an end" "$(open_requests | sed 's~.*/~/~' | tr '\n' ' ')" ""
fetch "${SITE}/landing?after=1" 2
note "answer: HTTP ${STATUS} [outcome, status, reason] $(value '[.outcome, .status, .reason] | @json')"
equal "12. afterwards an ordinary page is still read at level 2" "${STATUS} $(value .outcome)" "200 ok"
equal "12. the server did not restart" "$(restarts kage)" 0
finish
