#!/usr/bin/env bash
# try: fetches around the server's wall time (202), a session's waiting fetches across a restart and a DELETE, hang-ups
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

# The numbers in the checks (S1..S7, 1..14) are those of the list of what is
# promised in agents/061.md. The session part comes first and says what it saw
# before anything else begins.

W=10 # scheduler.sync_wall_time, in seconds
SEED="${QA3_SEED:-${RANDOM}}"
RANDOM="${SEED}"
echo "seed ${SEED}, wall time ${W} s"
WORK="$(mktemp --directory)"
# The caller's own credential of the level 0 fetches. Never printed.
CRED="try061-$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')"

up "KAGE__SCHEDULER__SYNC_WALL_TIME=${W}s" KAGE__SERVER__REQUESTS_PER_MINUTE=0 \
    KAGE__JOBS__MAX_OPEN_CARRIED_PER_KEY=200 || exit 3

# --- the sites: they say who asked, with what, and set one cookie -----------

cat > "${OUT}/site061.mjs" << 'JS'
import http from 'node:http';
import { randomBytes } from 'node:crypto';
const credential = `Bearer ${process.argv[2]}`;
let n = 0;
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const cookie = /(?:^|; )visit=([0-9a-f]+)/.exec(req.headers.cookie ?? '')?.[1] ?? '';
    const auth = req.headers.authorization === undefined ? 'none' : req.headers.authorization === credential ? 'the caller\'s' : 'another';
    const k = url.searchParams.get('k') ?? '';
    const entry = { n: ++n, at: new Date().toISOString(), method: req.method, path: url.pathname, k, cookie, auth,
      from: (req.socket.remoteAddress ?? '').replace(/^::ffff:/, ''), ua: req.headers['user-agent'] ?? '' };
    console.log(`REQ ${JSON.stringify(entry)}`);
    req.resume();
    if (url.pathname !== '/p') {
      res.writeHead(404, { 'content-type': 'text/plain' }).end('not here');
      return;
    }
    const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
    if (!cookie) headers['set-cookie'] = `visit=${randomBytes(6).toString('hex')}; Max-Age=86400; Path=/`;
    const timer = setTimeout(() => {
      res.writeHead(Number(url.searchParams.get('status') ?? '200'), headers);
      res.end(`<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Page ${k}</title></head><body><h1>Page ${k}</h1>` +
        '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>');
      console.log(`END ${n} ${k}`);
    }, Number(url.searchParams.get('ms') ?? '0'));
    res.on('close', () => { if (!res.writableEnded) { clearTimeout(timer); console.log(`GONE ${entry.n} ${k}`); } });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
SITES="try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test"
for one in ${SITES}; do serve "${one}" "${OUT}/site061.mjs" "${CRED}" || exit 3; done

# The sites' own word. reqs <site>: one JSON line a request.
reqs() { served "$1" | sed -n 's/^REQ //p'; }
# seen <site> <k>: how often the page was asked for.
seen() { reqs "$1" | jq -s --arg k "$2" '[.[] | select(.k == $k)] | length'; }
# saw <site> <k> <member>: of the requests for that page, joined by a comma.
saw() { reqs "$1" | jq -rs --arg k "$2" "[.[] | select(.k == \$k) | .$3] | join(\",\")"; }
is_asked() { [ "$(seen "$1" "$2")" -ge 1 ]; }
url() { echo "http://$1/p?k=$2&ms=$3${4:-}"; }
in_session() { echo "\"session_id\":\"$1\""; }

# --- fetches that run beside the script ---------------------------------------

declare -A PID
# start <name> <level> <url> <client's limit, s> [more members]
start() {
    local name="$1"
    (
        CALL_LIMIT="$4"
        fetch "$3" "$2" "${5:-}"
        printf '%s' "${STATUS}" > "${WORK}/${name}.status"
        printf '%s' "${TOOK}" > "${WORK}/${name}.took"
        printf '%s' "${BODY}" > "${WORK}/${name}.body"
        printf '%s\n' "${HEADERS}" > "${WORK}/${name}.headers"
    ) &
    PID[${name}]=$!
}
had() { cat "${WORK}/$1.$2" 2> /dev/null; }
answered() { [ -f "${WORK}/$1.headers" ]; }
header() { had "$1" headers | grep -i "^$2:" | head -n 1 | sed 's/^[^:]*: *//'; }
client_gone() { wait "${PID[$1]}" 2> /dev/null; }
# said <name>: what its caller got.
said() { note "$1: HTTP $(had "$1" status) after $(had "$1" took) s $(had "$1" body | jq -c '{id,state,job_id,outcome,reason,code}' 2> /dev/null)"; }
# rid <k>: the request's id, from the store (a caller that left has none).
rid() { sql "SELECT id FROM requests WHERE url LIKE '%k=$1&%' AND api_key_id IS NOT NULL ORDER BY created_at LIMIT 1"; }
rows() { sql "SELECT count(*) FROM requests WHERE url LIKE '%k=$1&%' AND api_key_id IS NOT NULL"; }
jobs_of() { sql "SELECT count(DISTINCT job_id) FROM job_items WHERE request_id = '$1'"; }
job_of() { sql "SELECT job_id FROM job_items WHERE request_id = '$1' LIMIT 1"; }
_over() { call GET "/v1/results/$1" && [ "${STATUS}" = 200 ] && [ "$(value .state)" != running ]; }
# result_of <id> [seconds]: leaves the finished result in BODY.
result_of() {
    until_true "${2:-120}" "the result of $1 is there" _over "$1"
    if [ "${HELD}" = false ]; then note "GET /v1/results/$1: HTTP ${STATUS} $(head -c 600 <<< "${BODY}")"; fi
}
_job_over() { case "$(sql "SELECT state FROM jobs WHERE id = '$1'")" in succeeded | partial | failed | cancelled) return 0 ;; esac; return 1; }
job_row() { sql "SELECT kind, origin, state, items_total, items_succeeded, items_failed, items_cancelled, error, paused_reason FROM jobs WHERE id = '$1'"; }
log_of() { klog | grep -F "$1" | grep -v '"level":"DEBUG"' | cut -c 1-500 | tail -n "${2:-6}" | sed 's/^/     | /'; }

# accepted <name>: the 202 as the documents say it (1, 2, 3).
accepted() {
    local n="$1" body id job
    body="$(had "$n" body)"
    id="$(value .id "${body}")"
    job="$(value .job_id "${body}")"
    equal "1: $n is answered 202" "$(had "$n" status)" 202
    equal "1: $n: the 202 comes at the wall time, not before and not long after ($(had "$n" took) s)" \
        "$(awk -v t="$(had "$n" took)" -v w="${W}" 'BEGIN { print (t >= w - 0.1 && t <= w + 3) ? "yes" : "no" }')" yes
    check "2: $n: state running, a job_id, the result's path" \
        '.state == "running" and ((.job_id // "") | test("^[0-9a-f-]{36}$")) and .result == "/v1/results/" + .id' "${body}"
    equal "2: $n: X-Request-Id is the id" "$(header "$n" x-request-id)" "${id}"
    equal "2: $n: Location is the result's path" "$(header "$n" location)" "/v1/results/${id}"
    equal "2: $n: Retry-After is a number of seconds" "$([[ "$(header "$n" retry-after)" =~ ^[0-9]+$ ]] && echo yes)" yes
    call GET "/v1/results/${id}"
    if [ "${STATUS}" = 202 ]; then
        check "3: $n: the result while it runs: 202, running, its id" ".state == \"running\" and .id == \"${id}\""
        note "3: $n: job_id while it runs: $(value .job_id) (the 202 said ${job}); Retry-After: $(grep -i '^retry-after:' <<< "${HEADERS}" | cut -d' ' -f2)"
        equal "3: $n: GET of a running result has Retry-After" "$(grep -ci '^retry-after:' <<< "${HEADERS}")" 1
    else
        equal "3: $n: GET of the result is 202 or 200" "${STATUS}" 200
    fi
    call GET "/v1/jobs/${job}"
    check "6: $n: its job while it runs: batch, sync_overflow, one item, not ended well before its page" \
        '.type == "batch" and .origin == "sync_overflow" and .items.total == 1 and (.state | IN("queued","running","paused","succeeded","cancelled","failed"))'
    note "$n: the job's session_id: $(value .session_id), state $(value .state)"
}
# carried_to_success <name> <id>: the job of a 202'd fetch, after its end (6).
carried_to_success() {
    local n="$1" id="$2" job
    job="$(job_of "${id}")"
    equal "6: $n: one job carries it" "$(jobs_of "${id}")" 1
    until_true 60 "the job of $n ended" _job_over "${job}"
    call GET "/v1/jobs/${job}"
    check "6: $n: the job is a batch, sync_overflow, succeeded, one item" \
        '.type == "batch" and .origin == "sync_overflow" and .state == "succeeded" and .items.total == 1 and .items.succeeded == 1'
    call GET "/v1/jobs/${job}/items"
    check "6: $n: its one item is that request, succeeded and ok" \
        "(.items | length) == 1 and .items[0].request_id == \"${id}\" and .items[0].state == \"succeeded\" and .items[0].result.id == \"${id}\""
}

# --- a session's pages --------------------------------------------------------

declare -A PERSONA COOKIE ENGINE SITE_OF_SESSION
# open <id> <site>
open() {
    call POST /v1/sessions "{\"id\":\"$1\",\"domain\":\"$2\"}"
    expect 201 "the session $1 opens"
}
# first_page <session> <site> <k>: reads one page, and keeps who read it and the cookie the site gave.
first_page() {
    fetch "$(url "$2" "$3" 0)" 2 "$(in_session "$1")"
    if [ "${STATUS}" = 202 ]; then result_of "$(value .id)"; fi
    check "the session $1 reads its first page" '.outcome == "ok"'
    PERSONA[$1]="$(value .persona.id)"
    ENGINE[$1]="$(value .persona.engine)"
    SITE_OF_SESSION[$1]="$2"
    fetch "$(url "$2" "$3b" 0)" 2 "$(in_session "$1")"
    if [ "${STATUS}" = 202 ]; then result_of "$(value .id)"; fi
    COOKIE[$1]="$(saw "$2" "$3b" cookie)"
    equal "S2: control: the second page of $1 comes with the cookie of the first" "$([ -n "${COOKIE[$1]}" ] && echo yes)" yes
    note "session $1: persona ${PERSONA[$1]} ($(value .persona.engine)), cookie ${COOKIE[$1]}"
}
# who <session> <site> <k>: one line of the answer the slice asks for.
who() {
    local id result
    id="$(rid "$3")"
    call GET "/v1/results/${id:-00000000-0000-7000-8000-000000000000}"
    result="$(value '"\(.state) \(.outcome) \(.reason) persona=\(.persona.id) \(.persona.engine) session_id=\(.session_id) attempts=\(.attempts | length)"')"
    note "WHO $3 (session $1: persona ${PERSONA[$1]}, cookie ${COOKIE[$1]}): asked $(seen "$2" "$3") time(s); cookie sent [$(saw "$2" "$3" cookie)]; from [$(saw "$2" "$3" from)]; result HTTP ${STATUS} ${result}; job: $(job_row "$(job_of "${id}")")"
}
# read_by_its_session <number> <session> <site> <k>
read_by_its_session() {
    local n="$1" s="$2" site="$3" k="$4" id
    id="$(rid "$k")"
    result_of "${id}"
    check "$n: $k: ok, under its id" ".outcome == \"ok\" and .id == \"${id}\""
    equal "$n: $k: asked of the site once" "$(seen "${site}" "$k")" 1
    equal "S1: $k: read by the persona of its session $s" "$(value .persona.id)" "${PERSONA[$s]}"
    equal "S2: $k: with the cookie of its session $s" "$(saw "${site}" "$k" cookie)" "${COOKIE[$s]}"
}

# ===========================================================================
echo "==================== part 1: left alone, and DELETE in between"
# ===========================================================================
open sd try-a.test
first_page sd try-a.test d0
open sa try-b.test
first_page sa try-b.test a0
equal "control: two sessions are two personas with two cookies (the comparisons can fail)" \
    "$([ "${PERSONA[sd]}" != "${PERSONA[sa]}" ] && [ "${COOKIE[sd]}" != "${COOKIE[sa]}" ] && echo yes)" yes

start d1 2 "$(url try-a.test d1 30000)" 100 "$(in_session sd)"
start a1 2 "$(url try-b.test a1 30000)" 100 "$(in_session sa)"
until_true 40 "the slow page of sd is under way" is_asked try-a.test d1
until_true 40 "the slow page of sa is under way" is_asked try-b.test a1
start dB 2 "$(url try-a.test dB 500)" 100 "$(in_session sd)"
start aB 2 "$(url try-b.test aB 500)" 100 "$(in_session sa)"
until_true 40 "dB is answered" answered dB
until_true 40 "aB is answered" answered aB
said d1
said a1
said dB
said aB
accepted dB
accepted aB
equal "S3: the phase: dB was not asked of the site when it was answered" "$(seen try-a.test dB)" 0
equal "S3: the phase: aB was not asked of the site when it was answered" "$(seen try-b.test aB)" 0
equal "S3: the phase: the slow page of sd is still under way" "$(served try-a.test | grep -c '^END .* d1$')" 0

call DELETE /v1/sessions/sd
expect 204 "DELETE of the session sd while dB waits in it"
call GET /v1/sessions/sd
problem 404 session_not_found "the session sd is gone"

for k in d1 a1 dB aB; do result_of "$(rid "$k")" 120; done
echo "---- part 1, what was seen"
who sd try-a.test d1
who sd try-a.test dB
who sa try-b.test a1
who sa try-b.test aB

# left alone
read_by_its_session S4 sa try-b.test a1
read_by_its_session S4 sa try-b.test aB
carried_to_success aB "$(rid aB)"
# ended in between
result_of "$(rid d1)"
check "S6: d1, under way at the DELETE, is finished and kept" '.outcome == "ok"'
result_of "$(rid dB)"
check "S6: dB, waiting at the DELETE, ends session_not_found" '.outcome == "provider_error" and .reason == "session_not_found"'
equal "S6: dB is not asked of the site after its session was ended" "$(seen try-a.test dB)" 0
if [ "$(seen try-a.test dB)" != 0 ]; then
    note "dB was read although its session had ended; its job: $(job_row "$(job_of "$(rid dB)")")"
    log_of "$(rid dB)"
fi

# ===========================================================================
echo "==================== part 2: the server is restarted before their turn"
# ===========================================================================
call DELETE /v1/sessions/sa
expect 204 "the session sa is ended"
open sr try-c.test
first_page sr try-c.test r0
open sx try-d.test
first_page sx try-d.test x0

start r1 2 "$(url try-c.test r1 30000)" 100 "$(in_session sr)"
start x1 2 "$(url try-d.test x1 30000)" 100 "$(in_session sx)"
until_true 40 "the slow page of sr is under way" is_asked try-c.test r1
until_true 40 "the slow page of sx is under way" is_asked try-d.test x1
# Three wait in sr: were one of them not pinned after the restart, three at once would spread.
for k in rB1 rB2 rB3; do start "$k" 2 "$(url try-c.test "$k" 3000)" 100 "$(in_session sr)"; done
start xB 2 "$(url try-d.test xB 500)" 100 "$(in_session sx)"
# 13: a level 0 fetch with the caller's Authorization, whose retry waits at the restart.
start au2 0 "$(url try-f.test au2 16000 '&status=500')" 100 "\"headers\":{\"Authorization\":\"Bearer ${CRED}\"}"
for k in rB1 rB2 rB3 xB au2; do until_true 40 "$k is answered" answered "$k"; done
for k in r1 x1 rB1 rB2 rB3 xB au2; do said "$k"; done
accepted rB1
accepted xB
accepted au2
for k in rB1 rB2 rB3; do equal "S5: the phase: $k is not yet asked of the site" "$(seen try-c.test "$k")" 0; done
equal "S7: the phase: xB is not yet asked of the site" "$(seen try-d.test xB)" 0
equal "13: the phase: au2 is under way at the site" "$(seen try-f.test au2)/$(served try-f.test | grep -c '^END .* au2$')" "1/0"

# S7: the id of sx names another persona's session before the turn of xB comes.
call DELETE /v1/sessions/sx
expect 204 "DELETE of the session sx while xB waits in it"
taken=''
NEW_SX=''
for i in $(seq 1 8); do
    call POST /v1/sessions '{"id":"sx","domain":"try-d.test"}'
    expect 201 "sx is opened again under the same id"
    NEW_SX="$(value .persona.id)"
    if [ "${NEW_SX}" != "${PERSONA[sx]}" ]; then break; fi
    call DELETE /v1/sessions/sx
    # One more session on the old persona, so that the next sx goes elsewhere.
    for j in $(seq 1 10); do
        call POST /v1/sessions "{\"id\":\"dummy${i}-${j}\",\"domain\":\"try-d.test\"}"
        if [ "$(value .persona.id)" = "${PERSONA[sx]}" ]; then taken+=" dummy${i}-${j}"; break; fi
        call DELETE "/v1/sessions/dummy${i}-${j}"
    done
done
note "sx was persona ${PERSONA[sx]}, the new sx is persona ${NEW_SX}"
equal "S7: the phase: the new sx is another persona" "$([ "${NEW_SX}" != "${PERSONA[sx]}" ] && echo yes)" yes
equal "S7: the phase: xB still waits when the new sx is there" "$(seen try-d.test xB)" 0

before="${SECONDS}"
svc restart kage > "${OUT}/restart.log" 2>&1 || fail "the restart of the server failed" "$(cat "${OUT}/restart.log")"
note "the restart took $((SECONDS - before)) s (it waits for the pages under way)"
ready 240
for k in r1 x1 rB1 rB2 rB3 xB au2; do result_of "$(rid "$k")" 150; done
echo "---- part 2, what was seen"
who sr try-c.test r1
for k in rB1 rB2 rB3; do who sr try-c.test "$k"; done
who sx try-d.test x1
who sx try-d.test xB

result_of "$(rid r1)"
check "S5: r1, under way at the stop, is finished and kept" '.outcome == "ok"'
equal "S5: r1 is asked once" "$(seen try-c.test r1)" 1
for k in rB1 rB2 rB3; do
    read_by_its_session S5 sr try-c.test "$k"
    carried_to_success "$k" "$(rid "$k")"
done
result_of "$(rid xB)"
equal "S7: xB is not read by the persona of the new sx" \
    "$([ "$(seen try-d.test xB)" != 0 ] && [ "$(value .persona.id)" = "${NEW_SX}" ] && echo "read by the new one" || echo no)" no
equal "S6: xB, whose session was ended, is not asked of the site" "$(seen try-d.test xB)" 0
equal "S1: xB is read by nobody but the persona it was pinned to" \
    "$([ "$(seen try-d.test xB)" = 0 ] || [ "$(value .persona.id)" = "${PERSONA[sx]}" ] && echo yes || echo "persona $(value .persona.id)")" yes
# 13
result_of "$(rid au2)"
check "13: au2 ends interrupted" '.outcome == "provider_error" and .reason == "interrupted"'
note "au2: $(value '"\(.outcome) \(.reason) attempts=\(.attempts | length)"'); job: $(job_row "$(job_of "$(rid au2)")")"
equal "13: au2 is asked once in all" "$(seen try-f.test au2)" 1
equal "13: and that once with the caller's Authorization" "$(saw try-f.test au2 auth)" "the caller's"
for k in rB1 rB2 rB3 xB; do note "the server's log of $k:"; log_of "$(rid "$k")" 4; done

# ===========================================================================
echo "==================== part 3: twenty fetches around the wall time"
# ===========================================================================
for s in sr sx ${taken}; do call DELETE "/v1/sessions/${s}"; done
open sc try-e.test
first_page sc try-e.test c0

# Drawn in this shell, so that the seed gives the same moments again.
# near <from ms> <range>: NEAR, a page's time about the wall time.
near() { NEAR=$((W * 1000 + $1 + RANDOM % $2)); }
# at <from ms> <range>: AT, a client's limit about the wall time, in seconds.
at() {
    local ms=$((W * 1000 + $1 + RANDOM % $2))
    printf -v AT '%d.%03d' $((ms / 1000)) $((ms % 1000))
}

# Level 1 needs a firefox persona that is not the site's scout: a site whose session had one.
L1SITE=try-e.test
for s in sd sa sr sx; do
    if [ "${ENGINE[$s]}" = firefox ]; then L1SITE="${SITE_OF_SESSION[$s]}"; fi
done
note "level 1 goes to ${L1SITE}"

declare -A SITE_OF
waited=''
# one <name> <level> <site> <page after, ms> <client waits, s> [more members]
one() {
    SITE_OF[$1]="$3"
    note "$1: level $2 at $3, the page after $4 ms, the client waits $5 s"
    start "$1" "$2" "$(url "$3" "$1" "$4")" "$5" "${6:-}"
}
# waits <name> <level> <site> <page after, ms> [more]: one whose client stays.
waits() {
    one "$1" "$2" "$3" "$4" 100 "${5:-}"
    waited+=" $1"
    sleep 1.3 # apart from each other: a site's pace must not move them across the wall time
}
waits f01 0 try-f.test 5000
near -1200 300; waits f02 0 try-f.test "${NEAR}"
near -350 100; waits f03 0 try-f.test "${NEAR}"
near -90 60; waits f04 0 try-f.test "${NEAR}"
near -30 60; waits f05 0 try-f.test "${NEAR}"
near 300 300; waits f06 0 try-f.test "${NEAR}"
waits f07 0 try-f.test 13000
near -900 500; waits f08 1 "${L1SITE}" "${NEAR}"
near 100 500; waits f09 1 "${L1SITE}" "${NEAR}"
waits f10 2 try-e.test 2000
near -3000 2000; waits f11 2 try-e.test "${NEAR}"
waits f12 2 try-e.test 16000
waits f13 0 try-f.test 13000 "\"headers\":{\"Authorization\":\"Bearer ${CRED}\"}"
# hang-ups while the page is under way: before, at (two), after
one f14 0 try-f.test 8000 4
at -60 60; one f15 0 try-f.test 15000 "${AT}"
at 0 80; one f16 0 try-f.test 15000 "${AT}"
one f17 0 try-f.test 15000 $((W + 3))
for k in f14 f15 f16 f17; do client_gone "$k"; done
for k in ${waited}; do client_gone "$k"; done
# hang-ups while waiting for the session's persona: before, at, after
start c1 2 "$(url try-e.test c1 22000)" 100 "$(in_session sc)"
until_true 60 "the slow page of sc is under way" is_asked try-e.test c1
one c18 2 try-e.test 300 5 "$(in_session sc)"
at -30 90; one c19 2 try-e.test 300 "${AT}" "$(in_session sc)"
one c20 2 try-e.test 300 $((W + 3)) "$(in_session sc)"
for k in c18 c19 c20 c1; do client_gone "$k"; done
equal "9: the phase: the slow page of sc was still under way when their clients left" "$(served try-e.test | grep -c '^END .* c1$')" 0
for k in f14 f15 f16 f17 c18 c19 c20 c1 ${waited}; do said "$k"; done
for k in f14 f15 f16 f17 c18 c19 c20 c1 ${waited}; do result_of "$(rid "$k")" 120; done

# one result under one id
for k in f14 f15 f16 f17 c18 c19 c20 c1 ${waited}; do equal "4: $k has one request in the store" "$(rows "$k")" 1; done

# a client that waits
for k in ${waited}; do
    site="${SITE_OF[$k]}"
    id="$(rid "$k")"
    equal "5: $k is asked of the site once" "$(seen "${site}" "$k")" 1
    case "$(had "$k" status)" in
    200)
        check "1: $k: 200 with a finished ok result under its id" ".state == \"finished\" and .outcome == \"ok\" and .id == \"${id}\"" "$(had "$k" body)"
        equal "1: $k: a 200 does not come after the wall time ($(had "$k" took) s)" \
            "$(awk -v t="$(had "$k" took)" -v w="${W}" 'BEGIN { print (t <= w + 1) ? "yes" : "no" }')" yes
        equal "6: $k: a fetch answered 200 has no job" "$(jobs_of "${id}")" 0
        ;;
    202)
        accepted "$k"
        carried_to_success "$k" "${id}"
        ;;
    *) fail "1: $k is answered 200 or 202" "HTTP $(had "$k" status) $(had "$k" body)" ;;
    esac
    result_of "${id}"
    check "4: $k: its result is ok, status 200" '.outcome == "ok" and .status == 200'
    case "$k" in
    f01 | f10) equal "1: $k, far inside the wall time, is 200" "$(had "$k" status)" 200 ;;
    f07 | f12 | f13) equal "1: $k, far beyond the wall time, is 202" "$(had "$k" status)" 202 ;;
    esac
done

# caller_or_job <number> <name>: a caller that left has its fetch ended as its own, or one job has it.
left_at_the_wall() {
    local n="$1" k="$2" site="${SITE_OF[$2]}" id jobs
    id="$(rid "$k")"
    jobs="$(jobs_of "${id}")"
    result_of "${id}"
    note "$n: $k: client HTTP $(had "$k" status) after $(had "$k" took) s; jobs ${jobs}; asked $(seen "${site}" "$k"); $(value '"\(.outcome) \(.reason)"'); $(job_row "$(job_of "${id}")")"
    if [ "${jobs}" = 0 ]; then
        equal "$n: $k (the caller's, no job): the client had no 202" "$(had "$k" status)" 000
        if [ "$(seen "${site}" "$k")" = 0 ]; then
            check "$n: $k never asked: cancelled" '.outcome == "provider_error" and .reason == "cancelled"'
        else
            check "$n: $k under way: finished and kept" '.outcome == "ok"'
        fi
    else
        check "$n: $k (a job's): it ran to its end" '.outcome == "ok"'
        equal "$n: $k (a job's): asked once" "$(seen "${site}" "$k")" 1
        carried_to_success "$k" "${id}"
    fi
    equal "$n: $k is asked at most once" "$([ "$(seen "${site}" "$k")" -le 1 ] && echo yes)" yes
}

id="$(rid f14)"
result_of "${id}"
check "8: f14, left before the wall time with its page under way, is finished and kept" '.outcome == "ok"'
note "8: f14: $(value '"\(.outcome) \(.reason) attempts=\(.attempts | length)"'), the client: HTTP $(had f14 status) after $(had f14 took) s"
equal "8: f14 is asked once" "$(seen try-f.test f14)" 1
equal "8: f14 has no job" "$(jobs_of "${id}")" 0
left_at_the_wall 10 f15
left_at_the_wall 10 f16
equal "10: f17, left after its 202: one job" "$(jobs_of "$(rid f17)")" 1
left_at_the_wall 10 f17

id="$(rid c18)"
result_of "${id}"
check "9: c18, left while it waited, ends cancelled" '.outcome == "provider_error" and .reason == "cancelled"'
equal "9: c18 is never asked of the site" "$(seen try-e.test c18)" 0
equal "9: c18 has no job" "$(jobs_of "${id}")" 0
left_at_the_wall 10 c19
result_of "$(rid c20)"
check "10: c20, waiting and left after its 202, is read for its job" '.outcome == "ok"'
equal "10: c20 is asked once" "$(seen try-e.test c20)" 1
equal "S1: c20: read by the persona of its session" "$(value .persona.id)" "${PERSONA[sc]}"
carried_to_success c20 "$(rid c20)"
result_of "$(rid c1)"
check "4: c1, the slow page of sc, is ok" '.outcome == "ok"'

result_of "$(rid f13)"
equal "12: f13: the site got the caller's Authorization once" "$(saw try-f.test f13 auth)" "the caller's"
check "12: f13 is ok" '.outcome == "ok"'

# ===========================================================================
echo "==================== part 4: the caller leaves while the job is being written"
# ===========================================================================
_locked() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE relation = 'jobs'::regclass AND mode = 'ExclusiveLock' AND granted")" -ge 1 ]; }
_writing() { sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query ILIKE 'INSERT INTO jobs%'"; }
start c5 2 "$(url try-e.test c5 24000)" 100 "$(in_session sc)"
until_true 60 "the slow page of sc is under way again" is_asked try-e.test c5
SITE_OF[g1]=try-f.test SITE_OF[g2]=try-e.test
start g1 0 "$(url try-f.test g1 24000)" $((W + 3))
start g2 2 "$(url try-e.test g2 300)" $((W + 3)) "$(in_session sc)"
until_true 40 "g1 is under way" is_asked try-f.test g1
# From before the wall time of g1 and g2 until after their clients left, no job can be written.
sql "BEGIN; LOCK TABLE jobs IN EXCLUSIVE MODE; SELECT pg_sleep(16); COMMIT;" > "${OUT}/lock.log" 2>&1 &
locker=$!
until_true 8 "the table of jobs is held" _locked
client_gone g1
client_gone g2
early="$(jobs_of "$(rid g1)")/$(jobs_of "$(rid g2)")"
note "g1: client HTTP $(had g1 status) after $(had g1 took) s; g2: client HTTP $(had g2 status) after $(had g2 took) s; jobs of them then: ${early}; job writes waiting for the table: $(_writing)"
equal "11: the phase: past the wall time, no job written yet, the table held, when their clients left" \
    "$([ "$(had g1 status)/$(had g2 status)" = 000/000 ] && [ "${early}" = 0/0 ] && [ "$(_writing)" -ge 1 ] && _locked && echo yes)" yes
wait "${locker}"
client_gone c5
for k in g1 g2 c5; do result_of "$(rid "$k")" 120; done
for k in g1 g2; do
    id="$(rid "$k")"
    equal "11: $k is one job's" "$(jobs_of "${id}")" 1
    result_of "${id}"
    note "11: $k: $(value '"\(.outcome) \(.reason) attempts=\(.attempts | length)"'); job: $(job_row "$(job_of "${id}")")"
    check "11: $k runs to its end as its job's" '.outcome == "ok"'
    equal "11: $k is asked once" "$(seen "${SITE_OF[$k]}" "$k")" 1
    carried_to_success "$k" "${id}"
done

# ===========================================================================
echo "==================== at the end"
# ===========================================================================
books 240
none "7: no job is left queued, running or paused" "SELECT id, state, paused_reason FROM jobs WHERE state IN ('queued','running','paused')"
none "7: no request is left open" "SELECT id, url FROM requests WHERE api_key_id IS NOT NULL AND finished_at IS NULL"
none "4: no page was begun as two requests" "SELECT url, count(*) FROM requests WHERE api_key_id IS NOT NULL GROUP BY url HAVING count(*) > 1"
none "6: no fetch is in two jobs" "SELECT request_id, count(DISTINCT job_id) FROM job_items WHERE request_id IS NOT NULL GROUP BY request_id HAVING count(DISTINCT job_id) > 1"
none "7: every request with a key has one result" "SELECT r.id, r.url, count(s.request_id) FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.api_key_id IS NOT NULL GROUP BY r.id HAVING count(s.request_id) <> 1"
for site in ${SITES}; do
    twice="$(reqs "${site}" | jq -rs '[.[] | select(.path == "/p")] | group_by(.k)[] | select(length > 1) | "\(.[0].k) x\(length)"')"
    equal "5: ${site}: no page is asked twice" "${twice}" ""
    equal "14: ${site}: /robots.txt is never asked" "$(reqs "${site}" | jq -s '[.[] | select(.path == "/robots.txt")] | length')" 0
    note "${site}: $(reqs "${site}" | jq -rs '[.[] | "\(.path)?\(.k)"] | join(" ")')"
done

# 12: the credential is in no log, no row, no job view
dc exec -T postgres pg_dump --username kage --data-only kage > "${WORK}/dump.sql" 2> "${OUT}/dump.err"
equal "12: control: the dump holds the redacted header" "$([ "$(grep -c '\[redacted\]' "${WORK}/dump.sql")" -ge 1 ] && echo yes)" yes
equal "12: the credential is in no row of the database" "$(grep -c -F "${CRED}" "${WORK}/dump.sql")" 0
equal "12: the credential is in no log of the server" "$(klog | grep -c -F "${CRED}")" 0
views=''
for k in f13 au2; do
    id="$(rid "$k")"
    call GET "/v1/results/${id}"
    views+="${BODY}"
    call GET "/v1/jobs/$(job_of "${id}")/items"
    views+="${BODY}"
done
equal "12: the credential is in no result and no job view" "$(grep -c -F "${CRED}" <<< "${views}")" 0
call GET '/v1/jobs?limit=200'
listed="$(value '[.jobs[] | select(.origin == "sync_overflow") | .id] | sort | join(" ")')"
equal "6: the list of jobs has every carried fetch" "${listed}" \
    "$(sql "SELECT id FROM jobs WHERE origin = 'sync_overflow'" | LC_ALL=C sort | tr '\n' ' ' | sed 's/ $//')"
finish
