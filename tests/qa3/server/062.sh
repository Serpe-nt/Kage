#!/usr/bin/env bash
# try: sidecars stop (by `stop`, not a kill), freeze, come back and are stood in for by one of another contract, while batches, flows and a session want the engine; /readyz and /healthz are read every second
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/062.md. 23 was
# added after the code was read (no document promises it). One world with its
# three personas. The stand-in is a small node server on the sidecar's name and
# port that answers /v1/health with a contract of its own and logs what else it
# is asked. A watcher reads /readyz and /healthz once a second for the whole
# run; the checks of a state look at every reading from the first one that
# shows it until eight seconds later.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

P=8091
OURS=2.0.0
up KAGE__PERSONAS__SWEEP_INTERVAL=5s KAGE__SERVER__REQUESTS_PER_MINUTE=0 || exit 3
serve try-a.test "${HERE}/site.mjs" || exit 3

FF="$(sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND engine = 'firefox'")"
CR="$(sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND engine = 'chromium'")"
note "personas: ${FF} firefox, ${CR} chromium"
must equal "setup: a persona of each engine" "$([ "${FF}" -ge 1 ] && [ "${CR}" -ge 1 ] && echo yes)" yes
# the networks of each sidecar, for the stand-ins
NETS_firefox="$(docker inspect --format '{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}' "$(_container browser-firefox)")"
NETS_chromium="$(docker inspect --format '{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}' "$(_container browser-chromium)")"
note "networks of the sidecars: ${NETS_firefox}/ ${NETS_chromium}"

# --- the stand-in ----------------------------------------------------------
cat > "${OUT}/standin.mjs" <<'JS'
import http from 'node:http';
const [version, engine] = process.argv.slice(2);
http
  .createServer((req, res) => {
    req.on('data', () => {});
    req.on('end', () => {
      console.log(new Date().toISOString(), req.method, req.url);
      const send = (status, type, body) => {
        res.writeHead(status, { 'content-type': type });
        res.end(body);
      };
      if (req.url === '/v1/health')
        send(200, 'application/json', JSON.stringify({ contract_version: version, engine, browser_version: '1.0', contexts_in_use: 0, uptime_seconds: 1 }));
      else if (req.url === '/v1/metrics')
        send(200, 'text/plain; version=0.0.4', `# TYPE sidecar_standin_marker gauge\nsidecar_standin_marker{engine="${engine}"} 1\n`);
      else send(404, 'application/json', JSON.stringify({ code: 'context_not_found', message: 'there is no such context' }));
    });
  })
  .listen(8090, '0.0.0.0', () => console.log('listening'));
JS
chmod a+r "${OUT}/standin.mjs"
# standin <engine> <version>: in the place of the (stopped) sidecar
standin() {
    local name="qa3-w-standin-$1" nets one first=''
    nets="NETS_$1"
    for one in ${!nets}; do
        if [ -z "${first}" ]; then
            first="${one}"
            docker run --detach --label qa3 --name "${name}" --network "${one}" --network-alias "browser-$1" \
                --read-only --cap-drop ALL --security-opt no-new-privileges:true --init --memory 256m \
                --volume "$(realpath "${OUT}/standin.mjs"):/standin.mjs:ro" --entrypoint node kage-browser-chromium:dev \
                /standin.mjs "$2" "$1" > /dev/null || { _bench "no stand-in"; return 1; }
        else
            docker network connect --alias "browser-$1" "${one}" "${name}"
        fi
    done
    _standing() { docker logs "${name}" 2>&1 | grep -q listening; }
    until_true 30 "the stand-in for $1 (contract $2) listens" _standing
}
# unstand <engine>: its log is kept, and it goes
unstand() {
    docker logs "qa3-w-standin-$1" >> "${OUT}/standin-$1.log" 2>&1
    docker rm --force "qa3-w-standin-$1" > /dev/null 2>&1
}

# --- the watcher -----------------------------------------------------------
: > "${OUT}/watch.jsonl"
touch "${OUT}/watching"
watcher() {
    local t r h
    while [ -e "${OUT}/watching" ]; do
        t="$(date +%s)"
        rm -f "${OUT}/ready.body"
        r="$(curl --silent --max-time 15 --output "${OUT}/ready.body" --write-out '%{http_code} %{time_total}' "$(base)/readyz")" || true
        h="$(curl --silent --max-time 15 --output /dev/null --write-out '%{http_code} %{time_total}' "$(base)/healthz")" || true
        [ -f "${OUT}/ready.body" ] || : > "${OUT}/ready.body"
        jq --compact-output --null-input --arg t "${t}" --arg c "${r%% *}" --arg s "${r##* }" --arg h "${h%% *}" --arg hs "${h##* }" \
            --slurpfile b "${OUT}/ready.body" \
            '{t: ($t|tonumber), code: $c, took: ($s|tonumber), h: $h, htook: ($hs|tonumber), b: ($b[0] // null)}' >> "${OUT}/watch.jsonl" 2> /dev/null
        sleep 1
    done
}
watcher > /dev/null 2>&1 &
WATCHER=$!
trap 'rm -f "${OUT}/watching"' EXIT

now() { date +%s; }
# steady <what> <code> <jq filter on the body> <since>: from the first reading
# since then that shows it, every reading of the next 8 s shows it too.
steady() {
    local what="$1" code="$2" filter="$3" since="$4" first='' end=$((SECONDS + 45)) wrong count
    local shows="(.code == \"${code}\" and (.b != null) and (.b | ${filter}))"
    while :; do
        first="$(jq --slurp "[.[] | select(.t >= ${since} and ${shows})] | .[0].t // empty" "${OUT}/watch.jsonl" 2> /dev/null)"
        [ -n "${first}" ] && break
        if [ "${SECONDS}" -ge "${end}" ]; then fail "${what}" "never read; the last readings:"$'\n'"$(tail -n 4 "${OUT}/watch.jsonl")"; return 0; fi
        sleep 1
    done
    sleep 8
    wrong="$(jq --compact-output "select(.t >= ${first} and (${shows} | not))" "${OUT}/watch.jsonl" | head -n 5)"
    count="$(jq --slurp "[.[] | select(.t >= ${first})] | length" "${OUT}/watch.jsonl")"
    if [ -z "${wrong}" ]; then pass "${what} (first read $((first - since)) s after; ${count} readings)"; else fail "${what}" "readings that differ:"$'\n'"${wrong}"; fi
}
ALL_UP='.status == "ready" and .checks == {database: true, persona: true, sidecar: true} and .mismatched_sidecars == []'
NONE='.status == "not_ready" and .checks == {database: true, persona: true, sidecar: false} and .mismatched_sidecars == []'
# listed <engine> <version>: the filter of a list with exactly that one
listed() { echo ".mismatched_sidecars == [{engine: \"$1\", sidecar_contract: \"$2\", kage_contract: \"${OURS}\"}]"; }

# --- work ------------------------------------------------------------------
words='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'
html() { echo "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>$1</title></head><body><h1>$1</h1>${words}</body></html>"; }
# prog <path> [ms of the first answer] [ms of the later ones]
prog() {
    page "$(jq --compact-output --null-input --arg path "$1" --arg body "$(html "$1")" --argjson first "${2:-100}" --argjson later "${3:-100}" \
        'def answer(ms): {body: $body, delay_ms: ms, headers: {"content-type": "text/html; charset=utf-8"}};
         {path: $path, times: [answer($first), answer($later)]}')"
}
has() { [ "$(asked "$1")" -ge 1 ]; }
posted() { get "http://try-a.test/__log" | jq --arg url "/send?ms=$1" '[.[] | select(.url == $url and .method == "POST")] | length'; }
has_post() { [ "$(posted "$1")" -ge 1 ]; }
chain() { sql "SELECT coalesce(string_agg(coalesce(engine,'-') || ':' || outcome || ':' || coalesce(reason,''), ', ' ORDER BY n), '') FROM attempts WHERE request_id = '$1'"; }
who() { sql "SELECT coalesce(string_agg(DISTINCT persona_id::text, ','), '') FROM attempts WHERE request_id = '$1'"; }
# ask <path> <host> <level> [members]: one fetch; leaves OUTCOME REASON RID
ask() {
    local path="$1" host="$2" level="$3" members="${4:-}"
    prog "${path}"
    CALL_LIMIT=150 fetch "http://${host}:${P}${path}" "${level}" "${members}"
    if [ "${STATUS}" = 202 ]; then
        local carried end=$((SECONDS + 200))
        carried="$(value .id)"
        note "${path}: answered 202 after ${TOOK} s; waiting for its result"
        while call GET "/v1/results/${carried}" && [ "$(value .state)" = running ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
    fi
    OUTCOME="$(value '.outcome // ""')" REASON="$(value '.reason // ""')" RID="$(value '.id // ""')"
    note "${path} (level ${level} ${members}): HTTP ${STATUS} outcome=${OUTCOME} reason=${REASON} ${TOOK} s; attempts: $([ -n "${RID}" ] && chain "${RID}"); asked $(asked "${path}")"
}
FFOX='"persona":{"engines":["firefox"]}'
CHROME='"persona":{"engines":["chromium"]}'
HOOK="\"webhook\":{\"url\":\"${HOOKS}/062\",\"secret\":\"${HOOK_SECRET}\"}"
# batch <host> <engines as JSON> <path ...>: starts one, leaves JOB
batch() {
    local host="$1" engines="$2" urls='' path
    shift 2
    for path in "$@"; do urls+="${urls:+,}\"http://${host}:${P}${path}\""; done
    job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":3,\"persona\":{\"engines\":${engines}}},${HOOK}}"
}
# flow <engine> <ms of the form's page> <ms of the answer to the form>: starts one, leaves JOB
flow() {
    job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"$1\"]},\"behavior\":{\"dwell_ms\":500},\"timeout_ms\":90000,${HOOK},\"actions\":[
        {\"action\":\"goto\",\"url\":\"http://try-a.test/form?ms=$2&sent=$3\"},{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"lamp\"},
        {\"action\":\"click\",\"selector\":\"#send\"},{\"action\":\"wait_for\",\"selector\":\"#sent\",\"timeout_ms\":60000}]}"
}
# items <job>: what became of each item, one line each
items() {
    sql "SELECT i.seq, i.state, coalesce(i.outcome,''), coalesce((SELECT string_agg(coalesce(a.engine,'-') || ':' || a.outcome || ':' || coalesce(a.reason,''), ', ' ORDER BY a.n) FROM attempts a WHERE a.request_id = i.request_id),'') FROM job_items i WHERE i.job_id = '$1' ORDER BY i.seq"
}
# came <what> <job> [seconds]: the job ends; its items are printed
came() {
    local begun="${SECONDS}"
    job_end "$2" "${3:-240}"
    note "$1: $(value .state) after another $((SECONDS - begun)) s; items: $(items "$2" | tr '\n' ';')"
}
# of_flow <job>: leaves OUTCOME REASON of the flow's request
of_flow() {
    RID="$(sql "SELECT r.id FROM requests r WHERE r.job_id = '$1' ORDER BY EXISTS (SELECT 1 FROM attempts a WHERE a.request_id = r.id) DESC, r.created_at LIMIT 1")"
    call GET "/v1/results/${RID}"
    OUTCOME="$(value '.outcome // ""')" REASON="$(value '.reason // ""')"
    note "flow: HTTP ${STATUS} outcome=${OUTCOME} reason=${REASON}; attempts: $(chain "${RID}")"
}
at_most() { if [ "$2" -le "$3" ]; then pass "$1 ($2)"; else fail "$1" "came $2 times, at most $3"; fi; }
some_reason() { if [ "${OUTCOME}" = provider_error ] && [ -n "${REASON}" ]; then pass "$1 (${REASON})"; else fail "$1" "outcome=${OUTCOME} reason=${REASON} HTTP ${STATUS}"; fi; }
# metrics <what> <engines whose series are there> : /metrics answers in time
metrics() {
    CALL_LIMIT=30 call GET /metrics '' "$(admin)"
    local engines
    engines="$(grep -E '^(sidecar|process|nodejs)_' <<< "${BODY}" | grep -v '^sidecar_standin_marker' | grep -o 'engine="[a-z]*"' | cut -d '"' -f 2 | sort -u | tr '\n' ' ')"
    note "$1: /metrics HTTP ${STATUS} in ${TOOK} s; sidecar series of: ${engines}"
    equal "18: $1: /metrics is 200 within 10 s" "${STATUS} $(awk -v t="${TOOK}" 'BEGIN { print (t <= 10) ? "quick" : "slow" }')" "200 quick"
    equal "18: $1: the sidecar series are those of the sidecars that answer" "${engines}" "$2"
}
said() { klog | grep 'speaks another contract than Kage: nothing is asked' | grep "\"$1\"" | grep -c "\"$2\""; }
# the stand-in was asked to begin something
begun_at() { grep -E 'POST /v1/(contexts|personas/generate|personas/upgrade)$|/selftest$' "$1" 2> /dev/null; }

# --- 0: both sidecars of this release -------------------------------------
echo "==> 0: both of this release"
T0="$(now)"
steady "2: both of this release: 200, all checks, nothing listed" 200 "${ALL_UP}" "${T0}"
equal "control: no reading so far lists a mismatched sidecar" "$(jq --slurp '[.[] | select((.b.mismatched_sidecars // []) != [])] | length' "${OUT}/watch.jsonl")" 0
ask /p0f page-a.test 3 "${FFOX}"
equal "control: a firefox page is read" "${OUTCOME} $(asked /p0f)" "ok 1"
ask /p0c page-b.test 3 "${CHROME}"
equal "control: a chromium page is read" "${OUTCOME} $(asked /p0c)" "ok 1"
ask /p0l1 page-d.test 1
equal "control: a page at level 1 is read" "${OUTCOME}" ok
call POST /v1/sessions "{\"id\":\"s062\",\"domain\":\"page-f.test\",\"persona\":{\"engines\":[\"firefox\"]}}"
SP="$(sql "SELECT persona_id FROM sessions WHERE id = 's062'")"
note "session: HTTP ${STATUS}, persona ${SP}"
ask /p0s page-f.test 3 '"session_id":"s062"'
equal "control: the session reads" "${OUTCOME}" ok
metrics "both of this release" "chromium firefox "

# --- 1: firefox is stopped while a batch and a flow want it ----------------
echo "==> 1: docker stop of the firefox sidecar under a batch page and a flow"
prog /b1a 25000 100
prog /b1b
prog /b1c
batch page-a.test '["firefox"]' /b1a /b1b /b1c
B1="${JOB}"
until_true 40 "17: the batch's first page is under way" has /b1a
flow firefox 25000 25
F1="${JOB}"
sleep 2
begun="${SECONDS}"
svc stop browser-firefox > /dev/null 2>&1
T1="$(now)"
note "docker stop took $((SECONDS - begun)) s"
steady "3: firefox stopped: 200, sidecar true, nothing listed" 200 "${ALL_UP}" "${T1}"
ask /d1f page-a.test 3 "${FFOX}"
some_reason "15: firefox stopped: a firefox page ends provider_error with a reason"
equal "15: firefox stopped: the site is not asked for it" "$(asked /d1f)" 0
for i in 1 2 3 4; do
    ask "/d1e${i}" page-c.test 3
    equal "12: firefox stopped: a page of either engine is read (${i})" "${OUTCOME} $(asked "/d1e${i}")" "ok 1"
done
ask /d1l1 page-d.test 1
equal "13: firefox stopped: level 1 goes on" "${OUTCOME}" ok
ask /d1l0 page-e.test 0
equal "13: firefox stopped: level 0 goes on" "${OUTCOME}" ok
ask /d1s page-f.test 3 '"session_id":"s062"'
some_reason "16: firefox stopped: the session's page ends with a reason"
equal "16: ... and its attempts are its persona's" "$(who "${RID}")" "${SP}"
flow firefox 1 2
came "a flow sent with firefox stopped" "${JOB}"
of_flow "${JOB}"
some_reason "14: firefox stopped: a new flow ends provider_error with a reason"
equal "14: ... its form never came" "$(posted 2)" 0
metrics "firefox stopped" "chromium "
came "the batch of the stop" "${B1}"
for path in /b1a /b1b /b1c; do at_most "17: ${path} asked at most three times" "$(asked "${path}")" 3; done
came "the flow of the stop" "${F1}"
of_flow "${F1}"
if [ "$(posted 25)" = 0 ]; then equal "14: the flow that had not clicked does not say flow_acted" "$([ "${REASON}" = flow_acted ] && echo said)" ""; fi
at_most "14: its form came at most once" "$(posted 25)" 1

# --- 2: one of another contract stands in firefox's place ------------------
echo "==> 2: a stand-in of contract 9.9.9 for firefox"
standin firefox 9.9.9
T2="$(now)"
steady "5: a newer one stands in: 200 and it alone is listed" 200 ".status == \"ready\" and .checks.sidecar and $(listed firefox 9.9.9)" "${T2}"
ask /m1f page-a.test 3 "${FFOX}"
equal "11: a firefox page ends provider_error, other_contract" "${OUTCOME} ${REASON}" "provider_error other_contract"
equal "11: the site is not asked for it" "$(asked /m1f)" 0
for i in 1 2 3 4; do
    ask "/m1e${i}" page-c.test 3
    equal "12: beside the stand-in a page of either engine is read (${i})" "${OUTCOME} $(asked "/m1e${i}")" "ok 1"
done
ask /m1l1 page-d.test 1
equal "13: beside the stand-in level 1 goes on" "${OUTCOME}" ok
ask /m1l0 page-e.test 0
equal "13: beside the stand-in level 0 goes on" "${OUTCOME}" ok
ask /m1s page-f.test 3 '"session_id":"s062"'
equal "16: the session's page ends other_contract" "${OUTCOME} ${REASON}" "provider_error other_contract"
equal "16: ... and its attempts are its persona's" "$(who "${RID}")" "${SP}"
prog /m1b1
prog /m1b2
prog /m1b3
batch page-a.test '["firefox"]' /m1b1 /m1b2 /m1b3
came "a batch for the stand-in's engine" "${JOB}"
equal "11: its three items end other_contract" "$(items "${JOB}" | grep -c 'other_contract$')" 3
equal "17: its pages were never asked for" "$(($(asked /m1b1) + $(asked /m1b2) + $(asked /m1b3)))" 0
flow firefox 1 3
came "a flow for the stand-in's engine" "${JOB}"
of_flow "${JOB}"
equal "14: a flow for the stand-in's engine ends other_contract" "${OUTCOME} ${REASON}" "provider_error other_contract"
equal "14: ... its form never came" "$(posted 3)" 0
FFID="$(sql "SELECT id FROM personas WHERE retired_at IS NULL AND engine = 'firefox' ORDER BY created_at LIMIT 1")"
CALL_LIMIT=150 call POST "/v1/admin/personas/${FFID}/selftest" '{}' "$(admin)"
note "self-test of a firefox persona: HTTP ${STATUS} ${BODY:0:900}"
equal "20: an admin request that needs the stand-in names both versions" "$(grep -q '9\.9\.9' <<< "${BODY}" && grep -q '2\.0\.0' <<< "${BODY}" && echo both)" both
metrics "beside the stand-in" "chromium "
equal "18: the stand-in's series are not in the scrape (S 10.2: nothing is asked of it)" "$(grep -c 'sidecar_standin_marker{' <<< "${BODY}")" 0
equal "19: said once of 9.9.9, not at every sweep" "$(said firefox 9.9.9)" 1

echo "==> 2b: Kage is started again beside the stand-in"
RS="$(now)"
svc restart kage > /dev/null 2>&1
back() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
until_true 120 "19: ready again beside the stand-in" back
R1="$(now)"
steady "5: after a restart beside the stand-in: 200 and listed" 200 ".status == \"ready\" and $(listed firefox 9.9.9)" "${R1}"
equal "19: the new start says it once more" "$(said firefox 9.9.9)" 2
ask /m2f page-a.test 3 "${FFOX}"
equal "11: after the restart a firefox page ends other_contract" "${OUTCOME} ${REASON} $(asked /m2f)" "provider_error other_contract 0"

echo "==> 2c: an older one instead"
unstand firefox
standin firefox 1.12.0
T3="$(now)"
steady "5: an older one stands in: listed with its version" 200 ".status == \"ready\" and $(listed firefox 1.12.0)" "${T3}"
noted() { [ "$(said firefox 1.12.0)" -ge 1 ]; }
until_true 30 "19: the log names 1.12.0" noted
ask /m3f page-a.test 3 "${FFOX}"
sleep 11 # two more sweeps, in which it must not be said again
equal "19: said once of 1.12.0, when it came back with another version" "$(said firefox 1.12.0)" 1
equal "11: beside the older one a firefox page ends other_contract" "${OUTCOME} ${REASON} $(asked /m3f)" "provider_error other_contract 0"

# --- 3: no sidecar of this release ----------------------------------------
echo "==> 3: both stopped, then stand-ins"
unstand firefox
svc stop browser-chromium > /dev/null 2>&1
T4="$(now)"
steady "4: both stopped: 503, sidecar false, database and persona true, nothing listed" 503 "${NONE}" "${T4}"
ask /n1l0 page-e.test 0
equal "13: both stopped: level 0 goes on" "${OUTCOME}" ok
ask /n1l1 page-d.test 1
equal "13: both stopped: level 1 goes on" "${OUTCOME}" ok
ask /n1c page-b.test 3 "${CHROME}"
some_reason "15: both stopped: a chromium page ends provider_error with a reason"
ask /n1e page-c.test 3
some_reason "15: both stopped: a page of either engine ends provider_error with a reason"
equal "15: both stopped: no site is asked" "$(($(asked /n1c) + $(asked /n1e)))" 0
prog /n1b1
prog /n1b2
batch page-c.test '["chromium","firefox"]' /n1b1 /n1b2
came "a batch sent with no sidecar at all" "${JOB}"
equal "15: ... no page of it was asked for" "$(($(asked /n1b1) + $(asked /n1b2)))" 0
flow chromium 1 4
came "a flow sent with no sidecar at all" "${JOB}"
of_flow "${JOB}"
some_reason "14: no sidecar: a flow ends provider_error with a reason"
equal "14: ... its form never came" "$(posted 4)" 0
metrics "both stopped" ""

standin chromium 9.9.9
T5="$(now)"
steady "6: a stand-in beside a stopped one: 503, sidecar false, the stand-in listed" 503 ".status == \"not_ready\" and (.checks.sidecar | not) and $(listed chromium 9.9.9)" "${T5}"
standin firefox 1.0.0
T6="$(now)"
steady "7: stand-ins for both: 503, both listed" 503 \
    "(.checks.sidecar | not) and ([.mismatched_sidecars[] | .engine + \" \" + .sidecar_contract] | sort) == [\"chromium 9.9.9\", \"firefox 1.0.0\"]" "${T6}"
ask /n2e page-c.test 3
equal "11: stand-ins for both: a page ends other_contract, the site not asked" "${OUTCOME} ${REASON} $(asked /n2e)" "provider_error other_contract 0"

# --- 4: this release's sidecars again -------------------------------------
echo "==> 4: back"
unstand chromium
unstand firefox
svc start browser-chromium > /dev/null 2>&1
T7="$(now)"
steady "8: chromium of this release back: 200 and nothing listed" 200 "${ALL_UP}" "${T7}"
svc start browser-firefox > /dev/null 2>&1
until_true 90 "firefox is healthy" healthy browser-firefox
ask /k1f page-a.test 3 "${FFOX}"
equal "8: firefox reads again without a restart of Kage" "${OUTCOME} $(asked /k1f)" "ok 1"
ask /k1c page-b.test 3 "${CHROME}"
equal "8: chromium reads again" "${OUTCOME} $(asked /k1c)" "ok 1"
ask /k1s page-f.test 3 '"session_id":"s062"'
equal "16: the session reads again" "${OUTCOME}" ok
equal "16: ... by its persona" "$(who "${RID}")" "${SP}"
spoke_again() { klog | grep "speaks Kage's contract again" | grep -q '"firefox"'; }
until_true 30 "19: the log says that firefox is Kage's again" spoke_again
if spoke_again; then pass "19: the log says that firefox is Kage's again"; else fail "19: the log says that firefox is Kage's again"; fi

echo "==> 4b: docker stop under a flow that has clicked, and under a page that ends within the grace"
prog /g1 6000 100
batch page-b.test '["chromium"]' /g1
G1="${JOB}"
until_true 40 "17: the chromium page is under way" has /g1
svc stop browser-chromium > /dev/null 2>&1
svc start browser-chromium > /dev/null 2>&1
came "the page that had 6 s left at docker stop" "${G1}"
at_most "17: it was asked at most three times" "$(asked /g1)" 3
flow firefox 1 25000
G2="${JOB}"
until_true 60 "14: the flow has sent its form" has_post 25000
svc stop browser-firefox > /dev/null 2>&1
svc start browser-firefox > /dev/null 2>&1
came "the flow that had clicked at docker stop" "${G2}"
of_flow "${G2}"
equal "14: a flow that had clicked: its form came once" "$(posted 25000)" 1
equal "14: ... and it ends ok or with flow_acted" "$(if [ "${OUTCOME}" = ok ] || [ "${REASON}" = flow_acted ]; then echo yes; fi)" yes

# --- 5: a frozen sidecar ---------------------------------------------------
echo "==> 5: firefox frozen"
until_true 90 "firefox is healthy" healthy browser-firefox
ask /z0 page-a.test 3 "${FFOX}"
svc pause browser-firefox > /dev/null 2>&1
T9="$(now)"
steady "9: firefox frozen: 200 and nothing listed" 200 "${ALL_UP}" "${T9}"
metrics "firefox frozen" "chromium "
ask /z1 page-a.test 3 "${FFOX},\"max_retries\":0,\"timeout_ms\":30000"
some_reason "15: firefox frozen: a firefox page ends provider_error with a reason"
equal "15: ... within 90 s, the site not asked" "$(awk -v t="${TOOK}" 'BEGIN { print (t <= 90) ? "quick" : "slow" }') $(asked /z1)" "quick 0"
svc unpause browser-firefox > /dev/null 2>&1
until_true 90 "firefox is healthy" healthy browser-firefox
ask /z2 page-a.test 3 "${FFOX}"
equal "8: after the freeze firefox reads again" "${OUTCOME}" ok

# what nobody is to blame for, before the last part
equal "21: no persona cools on a site" "$(sql "SELECT persona_id, domain, last_outcome FROM persona_domain_state WHERE cooldown_until > now()")" ""
equal "21: no breaker is open or counts a block" "$(sql "SELECT domain, state, block_count_1h FROM domain_breakers WHERE state <> 'closed' OR block_count_1h > 0")" ""
note "personas not active: $(sql "SELECT engine, state FROM personas WHERE retired_at IS NULL AND state <> 'active'" | tr '\n' ' ')"

# --- 6: regenerate while the stand-in is there -----------------------------
echo "==> 6: regenerate of a firefox persona beside the stand-in"
svc stop browser-firefox > /dev/null 2>&1
standin firefox 9.9.9
T10="$(now)"
steady "5: the stand-in once more: listed" 200 "$(listed firefox 9.9.9)" "${T10}"
FFID="$(sql "SELECT id FROM personas WHERE retired_at IS NULL AND engine = 'firefox' AND id <> '${SP}' ORDER BY created_at LIMIT 1")"
FFID="${FFID:-${SP}}"
CALL_LIMIT=150 call POST "/v1/admin/personas/${FFID}/regenerate" '' "$(admin)"
note "regenerate: HTTP ${STATUS} ${BODY:0:600}"
equal "20: a regenerate that needs the stand-in names both versions" "$(grep -q '9\.9\.9' <<< "${BODY}" && grep -q '2\.0\.0' <<< "${BODY}" && echo both)" both
equal "23: the regenerate that could not be done retired nothing" "$(sql "SELECT coalesce(retired_at::text, 'live') FROM personas WHERE id = '${FFID}'")" live
note "live personas now: $(sql "SELECT engine, count(*) FROM personas WHERE retired_at IS NULL GROUP BY engine" | tr '\n' ' ')"
unstand firefox
svc start browser-firefox > /dev/null 2>&1
whole() { [ "$(sql "SELECT count(*) FROM personas WHERE retired_at IS NULL")" = $((FF + CR)) ]; }
until_true 90 "each proxy has a persona again" whole
note "live personas at the end: $(sql "SELECT engine, count(*) FROM personas WHERE retired_at IS NULL GROUP BY engine" | tr '\n' ' ')"

# --- the whole run ----------------------------------------------------------
echo "==> the whole run"
rm -f "${OUT}/watching"
wait "${WATCHER}"
# the restart of 2b is the one time nobody has to answer
RESTART="(.t >= $((RS - 15)) and .t <= ${R1})"
equal "1: /healthz is 200 at every reading but those of Kage's own restart" \
    "$(jq --compact-output "select(.h != \"200\" and (${RESTART} | not))" "${OUT}/watch.jsonl" | head -n 5)" ""
equal "9: every /readyz and /healthz that was answered, was within 10 s" \
    "$(jq --compact-output 'select(.took > 10 or .htook > 10)' "${OUT}/watch.jsonl" | head -n 5)" ""
note "readings: $(wc -l < "${OUT}/watch.jsonl"); the slowest /readyz: $(jq --slurp '[.[].took] | max' "${OUT}/watch.jsonl") s"
for engine in firefox chromium; do
    note "the stand-in for ${engine} was asked: $(grep -o ' [A-Z]* /v1/.*' "${OUT}/standin-${engine}.log" 2> /dev/null | sed -E 's#/contexts/[^/]+#/contexts/*#' | sort | uniq -c | tr '\n' ';')"
    equal "10: the stand-in for ${engine} was asked to begin nothing" "$(begun_at "${OUT}/standin-${engine}.log" | head -n 5)" ""
done
equal "22: nobody asked for /robots.txt" "$(asked /robots.txt)" 0
call DELETE /v1/sessions/s062
books 200
note "what the server said of its sidecars:"
klog | grep -E 'sidecar' | grep -E '"level":"(WARN|ERROR)"' | cut -c 1-330 | sed 's/"timestamp":"[^"]*",//' | sort | uniq -c | sort -rn | head -n 14 | sed 's/^/     | /'
finish
