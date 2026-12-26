#!/usr/bin/env bash
# try: one session used by a fetch, a batch, a flow and a crawl, in turn and at once; same id at one instant; ended, expired, reopened or its persona made a scout under jobs
# limit: 50m
#
# The numbers in the checks are those of "Expected" in agents/056.md.
# The witness of who asked is the site's own log: the address a request came
# from is the persona's proxy, and the cookie is what that persona's browser
# (or its http jar) holds. A second session on another persona shows first that
# both witnesses can tell two personas apart.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-${RANDOM}}"
RANDOM="${SEED}"
echo "seed ${SEED}"
WORK="$(mktemp --directory)"

up KAGE__SERVER__REQUESTS_PER_MINUTE=0 || exit 3

cat > "${OUT}/site056.mjs" << 'JS'
import http from 'node:http';
import { randomBytes } from 'node:crypto';
const flaky = new Set();
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const k = url.searchParams.get('k') ?? '';
    req.resume();
    if (!['/p', '/set', '/flaky', '/block'].includes(url.pathname)) {
      res.writeHead(404, { 'content-type': 'text/plain' }).end('not here');
      return;
    }
    const cookie = req.headers.cookie ?? '';
    console.log(`REQ ${JSON.stringify({ t: Date.now(), method: req.method, path: url.pathname, k, cookie,
      from: (req.socket.remoteAddress ?? '').replace(/^::ffff:/, '') })}`);
    const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
    const set = [];
    if (!/(^|; )visit=/.test(cookie)) set.push(`visit=${randomBytes(6).toString('hex')}; Max-Age=86400; Path=/`);
    if (url.pathname === '/set') set.push(`${url.searchParams.get('n')}=${url.searchParams.get('v')}; Max-Age=86400; Path=/`);
    if (set.length) headers['set-cookie'] = set;
    let status = 200;
    if (url.pathname === '/flaky' && !flaky.has(k)) { flaky.add(k); status = 500; }
    if (url.pathname === '/block') status = 429;
    // links=a,b (this site) or host:a (another).
    const links = (url.searchParams.get('links') ?? '').split(',').filter(Boolean).map((one, i) => {
      const [a, b] = one.split(':');
      const href = b === undefined ? `/p?k=${a}&ms=200` : `http://${a}/p?k=${b}&ms=200`;
      return `<p>Then, when this one is read, there is <a href="${href}">the letter number ${i + 1} about ${b ?? a}</a> to read.</p>`;
    }).join('');
    setTimeout(() => {
      res.writeHead(status, headers);
      res.end(`<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Page ${k}</title></head><body><h1>Page ${k}</h1>` +
        '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>' +
        links + '</body></html>');
    }, Number(url.searchParams.get('ms') ?? '0'));
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
sites() { local h; for h in a b c d e f; do serve "try-${h}.test" "${OUT}/site056.mjs" || exit 3; done; }
sites

# --- the sites' word ------------------------------------------------------

reqs() { served "$1" | sed -n 's/^REQ //p'; }
# seen <site> <k>: how often the page was asked for.
seen() { reqs "$1" | jq -s --arg k "$2" '[.[] | select(.k == $k)] | length'; }
# saw <site> <k> <member>: of the requests for that page, joined by a comma.
saw() { reqs "$1" | jq -rs --arg k "$2" "[.[] | select(.k == \$k) | .$3] | join(\",\")"; }
asked_once() { [ "$(seen "$1" "$2")" -ge 1 ]; }
# cookie_of <header> <name>
cookie_of() { tr ';' '\n' <<< "$1" | sed -n "s/^ *$2=//p" | head -n 1; }
u() { echo "http://$1/p?k=$2&ms=${3:-200}${4:-}"; }

# --- sessions and jobs ----------------------------------------------------

# open <id> [more members]: 201; leaves PID, the persona's handle, and ENGINE.
open() {
    call POST /v1/sessions "{\"id\":\"$1\"${2:+,$2}}"
    PID="$(value '.persona.id // empty')" ENGINE="$(value '.persona.engine // empty')"
    note "session $1: HTTP ${STATUS}, persona ${PID} (${ENGINE})"
    [ "${STATUS}" = 201 ] || fail "setup: session $1 opens" "HTTP ${STATUS} ${BODY}"
}
end_session() { local s; for s in "$@"; do call DELETE "/v1/sessions/${s}"; done; }
# carried [seconds]: of a fetch answered 202, waits for its job and leaves the
# result in BODY.
carried() {
    [ "${STATUS}" = 202 ] || return 0
    local id
    id="$(value .id)"
    job_end "$(value .job_id)" "${1:-300}"
    call GET "/v1/results/${id}"
}
items() { call GET "/v1/jobs/$1/items?limit=200"; }
# words: the items of the last `items`, one word each.
words() { value '[.items[] | "\(.state)\(if .error then ":" + .error else "" end)\(if .outcome then "/" + .outcome else "" end)"] | join(" ")'; }
# persona_is <what> <persona> <session>: of the last `items`: every result there
# names that persona, in every attempt, and that session; there is one at least.
persona_is() {
    check "$1" "([.items[] | .result | select(. != null and .persona != null)]) as \$r
        | (\$r | length) > 0 and all(\$r[]; .persona.id == \"$2\" and .session_id == \"$3\" and all(.attempts[]?; .persona == \"$2\"))"
}
# result_is <what> <persona> <session>: of the last fetch.
result_is() {
    check "$1" ".outcome == \"ok\" and .persona.id == \"$2\" and .session_id == \"$3\" and all(.attempts[]; .persona == \"$2\")"
}
# run <what> <json>: a job that is taken, its end awaited, its items in BODY.
run() {
    job "$2"
    if [ -z "${JOB}" ]; then fail "$1: the job is taken" "HTTP ${STATUS} ${BODY}"; return 1; fi
    job_end "${JOB}" "${3:-240}"
    note "$1: $(value '"state=\(.state) session_id=\(.session_id) ok=\(.items_succeeded) failed=\(.items_failed)"')"
    items "${JOB}"
    note "$1: items $(words)"
}
jobs_count() { sql "SELECT count(*) FROM jobs"; }

# ==========================================================================
echo "==== A: one after another (try-a)"
# ==========================================================================
open other '"persona":{"engines":["chromium"]},"domain":"try-a.test"'
OTHER="${PID}"
open A '"persona":{"engines":["firefox"]},"domain":"try-a.test"'
PA="${PID}"
fetch "$(u try-a.test o1)" 2 '"session_id":"other"'
result_is "1: control: the other session's fetch is its persona's" "${OTHER}" other
fetch "$(u try-a.test a1)" 2 '"session_id":"A"'
result_is "1: a fetch at level 2 is the session's persona's" "${PA}" A
FROM_A="$(saw try-a.test a1 from)"
fetch "$(u try-a.test a2)" 1 '"session_id":"A"'
result_is "1: a fetch at level 1 is the session's persona's" "${PA}" A
fetch "$(u try-a.test o2)" 2 '"session_id":"other"'
fetch "$(u try-a.test a3)" 3 '"session_id":"A","timeout_ms":90000'
result_is "1: a fetch at level 3 is the session's persona's" "${PA}" A
# The session's cookie is the one its browser holds.
VISIT="$(cookie_of "$(saw try-a.test a3 cookie)" visit)"
note "control: A from ${FROM_A} with visit=${VISIT}; other from $(saw try-a.test o1 from) with visit=$(cookie_of "$(saw try-a.test o2 cookie)" visit)"
equal "1: control: the site tells the two personas apart (address)" "$([ -n "${FROM_A}" ] && [ "$(saw try-a.test o1 from)" != "${FROM_A}" ] && echo yes)" yes
equal "3: control: and by cookie" "$(o="$(cookie_of "$(saw try-a.test o2 cookie)" visit)"; [ -n "${o}" ] && [ "${o}" != "${VISIT}" ] && echo yes)" yes
equal "3: level 1 sends the cookie the browser got at level 2" "$(cookie_of "$(saw try-a.test a2 cookie)" visit)" "${VISIT:-no cookie at all}"

# A cookie set over http reaches the browser, and one set in the browser the http path.
fetch "http://try-a.test/set?k=s1&n=fromone&v=1a" 1 '"session_id":"A"'
result_is "3: the page that sets a cookie at level 1" "${PA}" A
fetch "$(u try-a.test a4)" 2 '"session_id":"A"'
equal "3: level 2 sends the cookie level 1 got" "$(cookie_of "$(saw try-a.test a4 cookie)" fromone)" 1a
fetch "http://try-a.test/set?k=s2&n=fromtwo&v=2b" 2 '"session_id":"A"'
result_is "3: the page that sets a cookie at level 2" "${PA}" A
fetch "$(u try-a.test a5)" 1 '"session_id":"A"'
equal "3: level 1 sends the cookie level 2 got" "$(cookie_of "$(saw try-a.test a5 cookie)" fromtwo)" 2b
equal "3: and still the one of level 1" "$(cookie_of "$(saw try-a.test a5 cookie)" fromone)" 1a

run "batch" "{\"type\":\"batch\",\"session_id\":\"A\",\"visitors\":2,\"defaults\":{\"level\":2},\"items\":[{\"url\":\"$(u try-a.test b1)\"},{\"url\":\"$(u try-a.test b2)\",\"level\":1},{\"url\":\"$(u try-a.test b3)\",\"level\":3}]}"
check "1: the batch succeeded" '.items | length == 3 and all(.[]; .state == "succeeded")'
persona_is "1,4: every item of the batch (visitors: 2) is the session's persona's" "${PA}" A
call GET "/v1/jobs/${JOB}"
check "1: the job names its session" '.session_id == "A"'
run "flow" "{\"type\":\"flow\",\"session_id\":\"A\",\"level\":3,\"timeout_ms\":90000,\"actions\":[{\"action\":\"goto\",\"url\":\"$(u try-a.test f1)\"},{\"action\":\"wait_for\",\"ms\":500},{\"action\":\"goto\",\"url\":\"$(u try-a.test f2)\"}]}"
check "1: the flow succeeded" 'all(.items[]; .state == "succeeded")'
persona_is "1: the flow is the session's persona's" "${PA}" A
run "crawl" "{\"type\":\"crawl\",\"session_id\":\"A\",\"visitors\":3,\"seeds\":[\"$(u try-a.test w0 200 '&links=w1,w2')\"],\"max_depth\":1,\"max_pages\":3,\"defaults\":{\"level\":2}}"
check "1: the crawl read its three pages" '.items | length == 3 and all(.[]; .state == "succeeded")'
persona_is "1,4: every page of the crawl (visitors: 3) is the session's persona's" "${PA}" A
for k in b1 b2 b3 f1 f2 w0 w1 w2; do
    equal "1: ${k}: asked once, from the session's address" "$(seen try-a.test "${k}") $(saw try-a.test "${k}" from)" "1 ${FROM_A}"
    equal "3: ${k}: with the session's cookies" "$(c="$(saw try-a.test "${k}" cookie)"; echo "$(cookie_of "${c}" visit) $(cookie_of "${c}" fromone) $(cookie_of "${c}" fromtwo)")" "${VISIT} 1a 2b"
done
end_session A other

# ==========================================================================
echo "==== B: at once (try-b)"
# ==========================================================================
open B '"persona":{"engines":["firefox"]},"domain":"try-b.test"'
PB="${PID}"
fetch "$(u try-b.test b0)" 2 '"session_id":"B"'
result_is "2: the first page of the session B" "${PB}" B
FROM_B="$(saw try-b.test b0 from)"
job "{\"type\":\"batch\",\"session_id\":\"B\",\"defaults\":{\"level\":2},\"urls\":[\"$(u try-b.test c1 2500)\",\"$(u try-b.test c2 2500)\",\"$(u try-b.test c3 2500)\"]}"
J_BATCH="${JOB}"
job "{\"type\":\"crawl\",\"session_id\":\"B\",\"seeds\":[\"$(u try-b.test d0 2000 '&links=d1,d2')\"],\"max_depth\":1,\"max_pages\":3,\"defaults\":{\"level\":2}}"
J_CRAWL="${JOB}"
job "{\"type\":\"flow\",\"session_id\":\"B\",\"level\":3,\"timeout_ms\":120000,\"actions\":[{\"action\":\"goto\",\"url\":\"$(u try-b.test e1 2000)\"},{\"action\":\"wait_for\",\"ms\":1500},{\"action\":\"goto\",\"url\":\"$(u try-b.test e2 2000)\"}]}"
J_FLOW="${JOB}"
for one in "g1 1" "g2 2" "g3 3"; do
    read -r k level <<< "${one}"
    (
        CALL_LIMIT=250 fetch "$(u try-b.test "${k}" 2000)" "${level}" '"session_id":"B","timeout_ms":120000'
        printf '%s' "${STATUS}" > "${WORK}/${k}.status"
        printf '%s' "${BODY}" > "${WORK}/${k}.body"
    ) &
done
sleep 1
so_far="$(reqs try-b.test | jq -s length)"
note "one second after all six were sent the site had been asked for ${so_far} pages of 12"
[ "${so_far}" -le 7 ] || not_met "2: all six were under way at once"
wait
for one in "batch ${J_BATCH}" "crawl ${J_CRAWL}" "flow ${J_FLOW}"; do
    read -r what id <<< "${one}"
    if [ -z "${id}" ]; then fail "2: the ${what} is taken while the session is in use"; continue; fi
    job_end "${id}" 300
    items "${id}"
    note "${what}: items $(words)"
    check "2: at once: the ${what} ends with every item read" '(.items | length) > 0 and all(.items[]; .state == "succeeded")'
    persona_is "2: at once: the ${what} is the session's persona's" "${PB}" B
done
for k in g1 g2 g3; do
    STATUS="$(cat "${WORK}/${k}.status")"
    BODY="$(cat "${WORK}/${k}.body")"
    note "${k}: HTTP ${STATUS} $(value '"\(.state) \(.outcome) \(.reason) \(.code)"')"
    carried
    result_is "2: at once: the fetch ${k} is read by the session's persona" "${PB}" B
done
note "try-b.test: $(reqs try-b.test | jq -rs '[.[] | "\(.k)@\(.from)"] | join(" ")')"
note "cookies: $(reqs try-b.test | jq -rs '[.[] | .cookie | capture("visit=(?<v>[0-9a-f]+)").v] | unique | join(" ")')"
equal "2: twelve pages, each asked once" "$(reqs try-b.test | jq -rs '"\(length) \([.[].k] | unique | length)"')" "12 12"
equal "2: all from the session's address" "$(reqs try-b.test | jq -rs '[.[].from] | unique | join(",")')" "${FROM_B}"
equal "3: all but the first with one cookie" "$(reqs try-b.test | jq -rs '[.[1:][] | .cookie | capture("visit=(?<v>[0-9a-f]+)").v] | "\(length) \(unique | length)"')" "11 1"
end_session B

# ==========================================================================
echo "==== C: the cache and a session (try-c, a site whose policy caches)"
# ==========================================================================
add_rules << 'Y' > /dev/null
  try-c.test: { cache: { ttl: 5m } }
Y
C1="$(u try-c.test n1)"
fetch "${C1}" 2
fetch "${C1}" 2
check "14: control: outside a session the second fetch is from the cache" '.cached == true'
equal "14: control: and the site was asked once" "$(seen try-c.test n1)" 1
open C '"domain":"try-c.test"'
PC="${PID}"
fetch "${C1}" 2 '"session_id":"C"'
result_is "14: a fetch in the session of a cached page" "${PC}" C
equal "14: it is not answered from the cache" "$(value .cached) $(seen try-c.test n1)" "false 2"
fetch "$(u try-c.test s1)" 2 '"session_id":"C"'
fetch "$(u try-c.test s1)" 2
equal "14: a session's page does not fill the cache (fetch)" "$(value .cached) $(seen try-c.test s1)" "false 2"
run "batch in C" "{\"type\":\"batch\",\"session_id\":\"C\",\"defaults\":{\"level\":2},\"urls\":[\"${C1}\",\"$(u try-c.test s2)\"]}"
equal "14: a batch in the session is not served the cached page" "$(seen try-c.test n1)" 3
persona_is "14: both items are the session's persona's" "${PC}" C
fetch "$(u try-c.test s2)" 2
equal "14: a session batch's page does not fill the cache" "$(value .cached) $(seen try-c.test s2)" "false 2"
run "crawl in C" "{\"type\":\"crawl\",\"session_id\":\"C\",\"seeds\":[\"$(u try-c.test s3)\"],\"max_pages\":1,\"defaults\":{\"level\":2}}"
fetch "$(u try-c.test s3)" 2
equal "14: a session crawl's page does not fill the cache" "$(value .cached) $(seen try-c.test s3)" "false 2"
run "flow in C" "{\"type\":\"flow\",\"session_id\":\"C\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"${C1}\"}]}"
equal "14: a session flow goes to the site for a cached page" "$(seen try-c.test n1)" 4
before="$(jobs_count)"
fetch "$(u try-c.test v1)" 2 '"session_id":"C","cache_ttl_s":60'
problem 422 validation_failed "14: cache_ttl_s in a session fetch is refused"
call POST /v1/jobs "{\"type\":\"batch\",\"session_id\":\"C\",\"defaults\":{\"level\":2,\"cache_ttl_s\":60},\"urls\":[\"$(u try-c.test v2)\"]}"
problem 422 validation_failed "14: cache_ttl_s in a session batch's defaults is refused"
call POST /v1/jobs "{\"type\":\"batch\",\"session_id\":\"C\",\"items\":[{\"url\":\"$(u try-c.test v3)\",\"level\":2,\"cache_ttl_s\":60}]}"
problem 422 validation_failed "14: cache_ttl_s in a session batch's item is refused"
call POST /v1/jobs "{\"type\":\"crawl\",\"session_id\":\"C\",\"seeds\":[\"$(u try-c.test v4)\"],\"max_pages\":1,\"defaults\":{\"level\":2,\"cache_ttl_s\":60}}"
problem 422 validation_failed "14: cache_ttl_s in a session crawl's defaults is refused"
equal "14: no job was stored for those, the site not asked" "$(jobs_count) $(reqs try-c.test | jq -s '[.[] | select(.k | startswith("v"))] | length')" "${before} 0"
end_session C

# ==========================================================================
echo "==== D: one id at one instant with other conditions; one id for two keys"
# ==========================================================================
CLIENT="$(client)"
both_engines=""
wrong=""
for i in $(seq 1 12); do
    for e in firefox chromium; do
        jitter=$((RANDOM % 10))
        (
            sleep "0.00${jitter}"
            call POST /v1/sessions "{\"id\":\"d${i}\",\"persona\":{\"engines\":[\"${e}\"]}}" "${CLIENT}"
            printf '%s' "${STATUS}" > "${WORK}/${e}.status"
            printf '%s' "${BODY}" > "${WORK}/${e}.body"
        ) &
    done
    wait
    line=""
    for e in firefox chromium; do
        s="$(cat "${WORK}/${e}.status")"
        b="$(cat "${WORK}/${e}.body")"
        line+="${s} "
        case "${s}" in
        201) [ "$(value .persona.engine "${b}")" = "${e}" ] || wrong+="round ${i}: 201 for ${e} is ${b}"$'\n'
             both_engines+="${e} " ;;
        409) [ "$(value .code "${b}")" = session_persona_conflict ] || wrong+="round ${i}: ${e}: ${b}"$'\n' ;;
        *) wrong+="round ${i}: ${e}: HTTP ${s} ${b}"$'\n' ;;
        esac
    done
    case "${line}" in "201 409 " | "409 201 ") ;; *) wrong+="round ${i}: statuses ${line}"$'\n' ;; esac
    rows="$(sql "SELECT count(*) FROM sessions WHERE id = 'd${i}'")"
    [ "${rows}" = 1 ] || wrong+="round ${i}: ${rows} sessions stored"$'\n'
    end_session "d${i}"
done
note "who won: ${both_engines}"
equal "5: twelve pairs: one 201 with what it asked, one 409, one session stored" "${wrong}" ""

FIRST_KEY="${CLIENT}"
client_key
SECOND_KEY="$(client)"
call POST /v1/sessions '{"id":"shared"}' "${FIRST_KEY}"
expect 201 "6: the first key opens the id"
call POST /v1/sessions '{"id":"shared"}' "${SECOND_KEY}"
expect 201 "6: the second key opens the same id, another session"
call POST /v1/sessions '{"id":"only-first"}' "${FIRST_KEY}"
call POST /v1/jobs "{\"type\":\"batch\",\"session_id\":\"only-first\",\"defaults\":{\"level\":2},\"urls\":[\"$(u try-d.test k1)\"]}" "${SECOND_KEY}"
problem 404 session_not_found "6: another key's session is not found by a job"
call DELETE /v1/sessions/shared '' "${SECOND_KEY}"
call GET /v1/sessions/shared '' "${FIRST_KEY}"
expect 200 "6: ending one key's session leaves the other's"
call DELETE /v1/sessions/shared '' "${FIRST_KEY}"
call DELETE /v1/sessions/only-first '' "${FIRST_KEY}"
# books reads the first key's results with the client's token.
echo "${FIRST_KEY}" > "${RUNS}/${WORLD}/client.token"

# ==========================================================================
echo "==== E: a session's persona is not replaced after a failure (try-e)"
# ==========================================================================
open E '"domain":"try-e.test"'
PE="${PID}"
fetch "$(u try-e.test e0)" 2 '"session_id":"E"'
result_is "15: the first page of the session E" "${PE}" E
FROM_E="$(saw try-e.test e0 from)"
fetch "http://try-e.test/flaky?k=e1" 2 '"session_id":"E","timeout_ms":60000'
carried
note "e1: $(value '"\(.outcome) \(.reason) attempts=\([.attempts[] | "\(.persona):\(.outcome)"] | join(","))"')"
result_is "15: after a 500 the retry is the session's persona's" "${PE}" E
equal "15: asked twice, both times from its address" "$(saw try-e.test e1 from)" "${FROM_E},${FROM_E}"
run "flaky batch" "{\"type\":\"batch\",\"session_id\":\"E\",\"defaults\":{\"level\":2},\"urls\":[\"http://try-e.test/flaky?k=e2\",\"$(u try-e.test e3)\"]}"
check "15: the batch with a 500 in it succeeds" 'all(.items[]; .state == "succeeded")'
persona_is "15: every attempt in it is the session's persona's" "${PE}" E
equal "15: from its address" "$(saw try-e.test e2 from),$(saw try-e.test e3 from)" "${FROM_E},${FROM_E},${FROM_E}"
fetch "http://try-e.test/block?k=e4" 2 '"session_id":"E","timeout_ms":60000'
carried
note "e4: HTTP ${STATUS} $(value '"\(.outcome) \(.reason) \(.retry_at) attempts=\([.attempts[]? | "\(.persona):\(.outcome)"] | join(","))"')"
check "15: a block is the result, by nobody but the session's persona" ".outcome != \"ok\" and (.attempts | length) > 0 and all(.attempts[]; .persona == \"${PE}\")"
equal "15: and the site saw no other address" "$(reqs try-e.test | jq -rs '[.[].from] | unique | join(",")')" "${FROM_E}"
CALL_LIMIT=250 fetch "$(u try-e.test e5)" 2 '"session_id":"E"'
note "the next fetch: HTTP ${STATUS} $(value '"\(.state) \(.outcome) \(.reason) \(.retry_at) \(.persona.id)"')"
carried 300
note "and in the end: $(value '"\(.outcome) \(.reason) \(.persona.id)"'); e5 asked $(seen try-e.test e5) time(s)"
equal "15: the next page is asked from no other address" "$(reqs try-e.test | jq -rs '[.[].from] | unique | join(",")')" "${FROM_E}"
end_session E

# ==========================================================================
echo "==== F: ended while a crawl and a flow use it (try-d)"
# ==========================================================================
open F '"domain":"try-d.test"'
PF="${PID}"
job "{\"type\":\"crawl\",\"session_id\":\"F\",\"seeds\":[\"$(u try-d.test h0 12000 '&links=h1,h2')\"],\"max_depth\":1,\"max_pages\":3,\"defaults\":{\"level\":2,\"timeout_ms\":60000}}"
J="${JOB}"
must until_true 90 "the crawl's first page is under way" asked_once try-d.test h0
call DELETE /v1/sessions/F
expect 204 "7: the session ends under its crawl"
job_end "${J}" 200
check "7: the crawl ended" '.state == "partial" or .state == "failed" or .state == "succeeded"'
items "${J}"
note "crawl after DELETE: $(words)"
check "7: what was not read yet fails session_not_found" '(.items | any(.[]; .error == "session_not_found")) and (.items | map(select(.url | contains("k=h0") | not)) | all(.[]; .state == "failed" and .error == "session_not_found"))'
equal "7: and was not asked of the site" "$(seen try-d.test h1) $(seen try-d.test h2)" "0 0"

open G '"domain":"try-d.test"'
PG="${PID}"
job "{\"type\":\"flow\",\"session_id\":\"G\",\"level\":3,\"timeout_ms\":90000,\"actions\":[{\"action\":\"goto\",\"url\":\"$(u try-d.test i0)\"},{\"action\":\"wait_for\",\"ms\":10000},{\"action\":\"goto\",\"url\":\"$(u try-d.test i1)\"}]}"
J="${JOB}"
must until_true 90 "the flow is on its first page" asked_once try-d.test i0
call DELETE /v1/sessions/G
expect 204 "7: the session ends under its flow"
job_end "${J}" 200
items "${J}"
note "flow after DELETE: $(value '[.items[] | "\(.state):\(.error):\(.outcome)"] | join(" ")'); i1 asked $(seen try-d.test i1) time(s) from $(saw try-d.test i1 from), i0 from $(saw try-d.test i0 from)"
# The documents do not say whether a flow under way goes on. It may not go on
# as another persona, nor read a page twice.
equal "7: the flow under way read nothing from another address, nothing twice" "$([ "$(seen try-d.test i1)" = 0 ] || [ "$(seen try-d.test i1) $(saw try-d.test i1 from)" = "1 $(saw try-d.test i0 from)" ] && echo yes)" yes

# ==========================================================================
echo "==== G: ended and opened again under a batch and a crawl (try-a)"
# ==========================================================================
for one in batch crawl; do
    open "R-${one}" '"persona":{"engines":["firefox"]}'
    OLD_P="${PID}"
    if [ "${one}" = batch ]; then
        job "{\"type\":\"batch\",\"session_id\":\"R-${one}\",\"defaults\":{\"level\":2,\"timeout_ms\":60000},\"urls\":[\"$(u try-a.test "${one}-0" 12000)\",\"$(u try-a.test "${one}-1")\",\"$(u try-a.test "${one}-2")\"]}"
    else
        job "{\"type\":\"crawl\",\"session_id\":\"R-${one}\",\"seeds\":[\"$(u try-a.test "${one}-0" 12000 "&links=${one}-1,${one}-2")\"],\"max_depth\":1,\"max_pages\":3,\"defaults\":{\"level\":2,\"timeout_ms\":60000}}"
    fi
    J="${JOB}"
    must until_true 90 "the ${one}'s first page is under way" asked_once try-a.test "${one}-0"
    call DELETE "/v1/sessions/R-${one}"
    expect 204 "8: the session of the ${one} ends"
    open "R-${one}" '"persona":{"engines":["chromium"]}'
    NEW_P="${PID}"
    equal "8: the phase: the id names another persona now, the job's other pages not yet asked" "$([ "${NEW_P}" != "${OLD_P}" ] && echo other) $(seen try-a.test "${one}-1") $(seen try-a.test "${one}-2")" "other 0 0"
    job_end "${J}" 200
    items "${J}"
    note "${one}: items $(words); personas $(value '[.items[] | .result.persona.id // "-"] | join(" ")') (was ${OLD_P}, the new session's ${NEW_P})"
    note "${one}: from $(saw try-a.test "${one}-0" from) | $(saw try-a.test "${one}-1" from) | $(saw try-a.test "${one}-2" from)"
    check "8: ${one}: no page of the job is read by the persona of the new session" "all(.items[]; .result.persona.id != \"${NEW_P}\")"
    equal "8: ${one}: the pages not read when the session ended are not asked of the site" "$(seen try-a.test "${one}-1") $(seen try-a.test "${one}-2")" "0 0"
    end_session "R-${one}"
done

# ==========================================================================
echo "==== H: the session's persona is made the site's scout (try-f, unread)"
# ==========================================================================
equal "setup: no session is open" "$(sql "SELECT count(*) FROM sessions WHERE expires_at > now()")" 0
open S1
P1="${PID}" E1="${ENGINE}"
open S2 '"domain":"try-f.test"'
P2="${PID}"
open S3 '"domain":"try-f.test"'
P3="${PID}"
equal "setup: three sessions, three personas" "$(printf '%s\n' "${P1}" "${P2}" "${P3}" | sort -u | grep -c .)" 3
call POST /v1/admin/sites/try-f.test/scout '' "$(admin)"
note "scout: HTTP ${STATUS} ${BODY}"
equal "12: the scout is the persona of the session opened for no host, the two others are spared" \
    "$(sql "SELECT persona_id FROM site_scouts WHERE site = 'try-f.test'")" "$(sql "SELECT persona_id FROM sessions WHERE id = 'S1'")"
before="$(jobs_count)"
conflict() { problem 409 session_persona_conflict "$1"; check "$1: constraint site.scout" '.constraint == "site.scout"'; }
for level in 2 3; do
    fetch "$(u try-f.test x${level})" "${level}" '"session_id":"S1"'
    conflict "12: a fetch at level ${level}"
done
if [ "${E1}" = firefox ]; then
    fetch "$(u try-f.test x1)" 1 '"session_id":"S1"'
    conflict "12: a fetch at level 1"
fi
call POST /v1/jobs "{\"type\":\"batch\",\"session_id\":\"S1\",\"defaults\":{\"level\":2},\"urls\":[\"$(u try-a.test y0)\",\"$(u try-f.test y1)\"]}"
conflict "12: a batch with one item there"
call POST /v1/jobs "{\"type\":\"flow\",\"session_id\":\"S1\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"$(u try-a.test y2)\"},{\"action\":\"goto\",\"url\":\"$(u try-f.test y3)\"}]}"
conflict "12: a flow whose second goto is the first to reach it"
call POST /v1/jobs "{\"type\":\"crawl\",\"session_id\":\"S1\",\"seeds\":[\"$(u try-f.test y4)\"],\"max_pages\":1,\"defaults\":{\"level\":2}}"
conflict "12: a crawl seeded there"
equal "12: no job was stored, nothing asked of the site" "$(jobs_count) $(reqs try-f.test | jq -s length) $(seen try-a.test y0) $(seen try-a.test y2)" "${before} 0 0 0"
fetch "$(u try-a.test z1)" 2 '"session_id":"S1"'
result_is "12: the session still reads another site" "${P1}" S1
run "crawl that is led there" "{\"type\":\"crawl\",\"session_id\":\"S1\",\"same_site_only\":false,\"seeds\":[\"$(u try-a.test z2 200 '&links=try-f.test:z3')\"],\"max_depth\":1,\"max_pages\":2,\"defaults\":{\"level\":2}}"
check "12: a crawl led there by a link fails that page session_persona_conflict" 'any(.items[]; (.url | contains("try-f.test")) and .state == "failed" and .error == "session_persona_conflict")'
equal "12: and the site is not asked" "$(reqs try-f.test | jq -s length)" 0
fetch "$(u try-f.test x9)" 2 '"session_id":"S2"'
result_is "12: control: another session reads the site" "${P2}" S2
end_session S1 S2 S3
books

# ==========================================================================
echo "==== a second world: one job at a time, sessions of 25 s idle and 150 s in all"
# ==========================================================================
dc stop > /dev/null 2>&1
WORLD=x
up KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE__JOBS__MAX_RUNNING=1 KAGE__SESSIONS__IDLE_TTL=25s \
    KAGE__SESSIONS__MAX_LIFETIME=150s || exit 3
sites
# blocker <tag> <ms>: a job of no session that keeps the one place for jobs.
blocker() {
    job "{\"type\":\"batch\",\"defaults\":{\"level\":2,\"timeout_ms\":90000},\"urls\":[\"$(u try-b.test "$1" "$2")\"]}"
    must until_true 60 "the blocker $1 is under way" asked_once try-b.test "$1"
}
state_of() { call GET "/v1/jobs/$1"; value .state; }
flow_in() { job "{\"type\":\"flow\",\"session_id\":\"$1\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"$(u try-a.test "$2")\"}]}"; }

echo "---- queued flows: the session ended, and ended and opened again"
blocker hold1 10000
open Q1 '"persona":{"engines":["firefox"]}'
flow_in Q1 q1
J1="${JOB}"
open Q2 '"persona":{"engines":["firefox"]}'
OLD_P="${PID}"
flow_in Q2 q2
J2="${JOB}"
equal "7: the phase: both flows wait" "$(state_of "${J1}") $(state_of "${J2}")" "queued queued"
end_session Q1 Q2
open Q2 '"persona":{"engines":["chromium"]}'
NEW_P="${PID}"
job_end "${J1}" 120
items "${J1}"
note "flow of the ended session: $(words)"
check "7: a flow not begun fails session_not_found" 'all(.items[]; .state == "failed") and any(.items[]; .error == "session_not_found")'
equal "7: and the site is not asked" "$(seen try-a.test q1)" 0
job_end "${J2}" 120
items "${J2}"
note "flow of the reopened id: $(words); persona $(value '[.items[] | .result.persona.id // empty] | join(" ")') (was ${OLD_P}, new ${NEW_P})"
equal "8: a flow is not run by the persona of the session opened anew under its id" "$(seen try-a.test q2)" 0
end_session Q2

echo "---- a job worked past idle_ttl (sessions.idle_ttl 25 s, one page of 40 s)"
open U
PU="${PID}"
job "{\"type\":\"batch\",\"session_id\":\"U\",\"defaults\":{\"level\":2,\"timeout_ms\":90000},\"urls\":[\"$(u try-a.test u1 40000)\",\"$(u try-a.test u2)\"]}"
J="${JOB}"
must until_true 60 "the long page is under way" asked_once try-a.test u1
sleep 32
call GET /v1/sessions/U
expect 200 "9: 32 s into the page the session is open"
equal "9: the phase: the second page is not yet asked" "$(seen try-a.test u2)" 0
job_end "${J}" 150
items "${J}"
note "worked job: $(words)"
check "9: both pages are read" 'all(.items[]; .state == "succeeded")'
persona_is "9: by the session's persona" "${PU}" U
end_session U

echo "---- max_lifetime while the job is worked"
urls="$(for i in $(seq 1 24); do printf '"%s",' "$(u try-c.test "m${i}" 7000)"; done)"
opened="$(date +%s%3N)"
open V
PV="${PID}"
job "{\"type\":\"batch\",\"session_id\":\"V\",\"defaults\":{\"level\":2,\"timeout_ms\":60000},\"urls\":[${urls%,}]}"
job_end "${JOB}" 420
items "${JOB}"
note "lifetime job: $(value '[.items[] | if .state == "succeeded" then "ok" else .error // .state end] | group_by(.) | map("\(.[0])x\(length)") | join(" ")')"
last="$(reqs try-c.test | jq -s '[.[].t] | max')"
note "the last page was asked $(((last - opened) / 1000)) s after the session was opened; job $(sql "SELECT state FROM jobs WHERE id = '${JOB}'")"
check "11: some pages were read, the rest fail session_not_found" '([.items[] | select(.state == "succeeded")] | length) >= 3 and ([.items[] | select(.error == "session_not_found")] | length) >= 1 and all(.items[]; .state == "succeeded" or .error == "session_not_found")'
equal "11: nothing is asked after the session's six-hour limit (150 s here)" "$([ $((last - opened)) -le 160000 ] && echo yes)" yes
persona_is "11: what was read, the session's persona read" "${PV}" V
call GET /v1/sessions/V
problem 404 session_not_found "11: the session is gone"

echo "---- a job that waits behind jobs.max_running past idle_ttl"
blocker hold2 45000
open W
job "{\"type\":\"batch\",\"session_id\":\"W\",\"defaults\":{\"level\":2},\"urls\":[\"$(u try-a.test w1)\",\"$(u try-a.test w2)\"]}"
J="${JOB}"
equal "10: the phase: the job is queued" "$(state_of "${J}")" queued
job_end "${J}" 150
items "${J}"
note "queued job: $(words)"
check "10: every item fails session_not_found" '(.items | length) == 2 and all(.items[]; .state == "failed" and .error == "session_not_found")'
equal "10: and nothing is asked of the site" "$(seen try-a.test w1) $(seen try-a.test w2)" "0 0"

echo "---- the persona becomes the scout while the job waits"
open X
P1="${PID}"
open Y1 '"domain":"try-f.test"'
P2="${PID}"
open Y2 '"domain":"try-f.test"'
P3="${PID}"
equal "13: setup: three personas" "$(printf '%s\n' "${P1}" "${P2}" "${P3}" | sort -u | grep -c .)" 3
blocker hold3 10000
job "{\"type\":\"batch\",\"session_id\":\"X\",\"defaults\":{\"level\":2},\"urls\":[\"$(u try-f.test x1)\"]}"
J="${JOB}"
call POST /v1/admin/sites/try-f.test/scout '' "$(admin)"
note "scout: HTTP ${STATUS} ${BODY}"
equal "13: the phase: the job's persona is the scout now, the job still queued" \
    "$(sql "SELECT count(*) FROM site_scouts c JOIN sessions s ON s.persona_id = c.persona_id WHERE c.site = 'try-f.test' AND s.id = 'X'") $(state_of "${J}")" "1 queued"
job_end "${J}" 120
items "${J}"
note "job of the scout's session: $(words)"
check "13: the item fails session_persona_conflict" 'all(.items[]; .state == "failed" and .error == "session_persona_conflict")'
equal "13: nothing is asked of the site" "$(reqs try-f.test | jq -s length)" 0
end_session X Y1 Y2

books
echo "---- a job worked past idle_ttl, under a lease of 3 m"
setting KAGE__JOBS__LEASE=3m
recreate kage > /dev/null 2>&1
must ready 240
open Z
PZ="${PID}"
job "{\"type\":\"batch\",\"session_id\":\"Z\",\"defaults\":{\"level\":2,\"timeout_ms\":90000},\"urls\":[\"$(u try-a.test zz1 40000)\",\"$(u try-a.test zz2)\"]}"
job_end "${JOB}" 180
items "${JOB}"
note "lease 3m: $(words)"
check "9: with jobs.lease 3m too, the session of a worked job stays open: both pages are read" 'all(.items[]; .state == "succeeded")'
equal "9: lease 3m: the second page was asked" "$(seen try-a.test zz2)" 1
books
finish
