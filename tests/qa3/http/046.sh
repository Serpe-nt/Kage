#!/usr/bin/env bash
# try: level 0, a caller's secrets over a chain of hosts (hops, answer, database, log, carried fetch)
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
cleanup() {
    docker rm --force "qa3-${WORLD}-try-a.test" "qa3-${WORLD}-try-b.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# One random word for each thing that could leak, so that a find says which.
declare -A S
for name in cookie auth apikey referer agent xrw trace chain_a chain_b final location body; do
    S[${name}]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
done
# scrub <text>: the text with every word replaced by its name (the log of a try is public).
scrub() { local text="$1" name; for name in "${!S[@]}"; do text="${text//${S[${name}]}/<${name}>}"; done; printf '%s' "${text}"; }

# --- two sites of the try's own --------------------------------------------
# try-a.test on 80 and 8080 (two origins of one host), try-b.test (another site).
cat > "${OUT}/chain.mjs" <<'JS'
import http from 'node:http';
const [chainA, chainB, final, loc] = process.argv.slice(2);
const to = (status, location, more = {}) => [status, { location, ...more }];
const routes = {
  '/c/start': to(302, '/c/inside', { 'set-cookie': `chain_a=${chainA}; Path=/` }),
  '/c/inside': to(302, 'http://try-a.test:8080/c/port'),
  '/c/port': to(302, 'http://try-b.test/c/far'),
  '/c/far': to(307, '/c/farther', { 'set-cookie': `chain_b=${chainB}; Path=/` }),
  '/c/farther': to(302, `http://try-a.test/c/back/${loc}-path?q=${loc}-query`),
  '/p303/start': to(303, 'http://try-b.test/p303/far'),
  '/p303/far': to(302, 'http://try-a.test/p303/back'),
  '/p307/start': to(307, 'http://try-b.test/p307/far'),
  '/p307/far': to(307, 'http://try-a.test/p307/back'),
  '/s/start': to(302, 'http://try-b.test/s/slow'),
  '/s/slow': to(302, 'http://try-a.test/s/back'),
};
let listening = 0;
for (const port of [80, 8080]) {
  http
    .createServer((req, res) => {
      const at = Number(process.hrtime.bigint() / 1000n);
      const chunks = [];
      req.on('data', (chunk) => chunks.push(chunk));
      req.on('end', () => {
        const host = (req.headers.host ?? '').replace(/:\d+$/, '');
        const body = Buffer.concat(chunks).toString('utf8');
        console.log('REQ ' + JSON.stringify({ at, host, port, method: req.method, url: req.url, headers: req.headers, body }));
        const path = req.url.split('?')[0];
        const route = routes[path];
        const answer = () => {
          if (route) {
            res.writeHead(route[0], route[1]);
            res.end();
            return;
          }
          const more = path.startsWith('/c/back/') ? { 'set-cookie': `final=${final}; Path=/; HttpOnly` } : {};
          res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', ...more });
          res.end('<html><head><title>Done</title></head><body><h1>Done</h1><p>The end of the chain, a page with some words.</p></body></html>');
        };
        setTimeout(answer, path === '/s/slow' ? 9000 : 0);
      });
    })
    .listen(port, '0.0.0.0', () => {
      listening += 1;
      if (listening === 2) console.log('listening');
    });
}
JS

# RUST_LOG=trace: "never logged" has no level beside it. Set for the server only,
# after the world is up: the CLI of `up` would write its own lines into this log.
up || exit 3
setting RUST_LOG=trace
recreate kage > /dev/null 2>&1
must ready 180
serve try-a.test "${OUT}/chain.mjs" "${S[chain_a]}" "${S[chain_b]}" "${S[final]}" "${S[location]}" || exit 3
serve try-b.test "${OUT}/chain.mjs" "${S[chain_a]}" "${S[chain_b]}" "${S[final]}" "${S[location]}" || exit 3

# What the two sites were asked, in the order it came.
hops() { { served try-a.test; served try-b.test; } | sed -n 's/^REQ //p' | jq --compact-output --slurp 'sort_by(.at)'; }
hops_from() { hops | jq --compact-output ".[$1:]"; }
hop_count() { hops | jq length; }
# order <hops>: host:port, method and path of each (the location word cut away).
order() { jq --raw-output '[.[] | "\(.host):\(.port) \(.method) \(.url | split("?")[0] | sub("/c/back/.*"; "/c/back"))"] | join(", ")' <<< "$1"; }
CHAIN="try-a.test:80 GET /c/start, try-a.test:80 GET /c/inside, try-a.test:8080 GET /c/port, try-b.test:80 GET /c/far, try-b.test:80 GET /c/farther, try-a.test:80 GET /c/back"
# has <hops> <index> <word>: true when the word is anywhere in that request.
has() { jq --arg w "$3" ".[$2] | tostring | contains(\$w)" <<< "$1"; }
# is <hops> <index> <header> <value>
is() { jq --arg v "$4" ".[$2].headers[\"$3\"] == \$v" <<< "$1"; }
# found_in <word>: the tables of the database that have it in any column.
found_in() {
    sql "SELECT coalesce(string_agg(tablename, ',' ORDER BY tablename), '') FROM pg_tables WHERE schemaname = 'public' AND (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I x WHERE position(%L in x::text) > 0', tablename, '$1'), false, true, '')))[1]::text::int > 0"
}
# words_in <text> <name ...>: the names whose word the text holds.
words_in() {
    local text="$1" name out=""
    shift
    for name in "$@"; do [[ "${text}" == *"${S[${name}]}"* ]] && out="${out}${name} "; done
    printf '%s' "${out}"
}

# The caller's headers: all of them for the chain.
AGENT="try046/${S[agent]}"
REFERER="http://try-a.test/${S[referer]}?q=1"
ALL="$(jq --null-input --compact-output \
    --arg c "s=${S[cookie]}" --arg a "Bearer ${S[auth]}" --arg k "${S[apikey]}" --arg r "${REFERER}" \
    --arg u "${AGENT}" --arg x "${S[xrw]}" --arg t "${S[trace]}" \
    '{Cookie: $c, Authorization: $a, "X-Api-Key": $k, Referer: $r, "User-Agent": $u, "X-Requested-With": $x, "X-Trace-Me": $t, Accept: "application/json"}')"

# origin_hop <hops> <index>: every header the caller gave is there, as given.
origin_hop() {
    local missing=""
    [ "$(jq --arg v "s=${S[cookie]}" "(.[$2].headers.cookie // \"\") | contains(\$v)" <<< "$1")" = true ] || missing+="Cookie "
    [ "$(is "$1" "$2" authorization "Bearer ${S[auth]}")" = true ] || missing+="Authorization "
    [ "$(is "$1" "$2" x-api-key "${S[apikey]}")" = true ] || missing+="X-Api-Key "
    [ "$(is "$1" "$2" referer "${REFERER}")" = true ] || missing+="Referer "
    [ "$(is "$1" "$2" user-agent "${AGENT}")" = true ] || missing+="User-Agent "
    [ "$(is "$1" "$2" x-requested-with "${S[xrw]}")" = true ] || missing+="X-Requested-With "
    [ "$(is "$1" "$2" x-trace-me "${S[trace]}")" = true ] || missing+="X-Trace-Me "
    [ "$(is "$1" "$2" accept application/json)" = true ] || missing+="Accept "
    equal "hop $(($2 + 1)), the request's origin: none of the caller's headers is missing" "${missing}" ""
}
# other_hop <hops> <index>: nothing that could be a credential, the listed ones go on.
other_hop() {
    local leaked="" missing="" name
    for name in cookie auth apikey referer trace; do
        [ "$(has "$1" "$2" "${S[${name}]}")" = false ] || leaked+="${name} "
    done
    [ "$(is "$1" "$2" user-agent "${AGENT}")" = true ] || missing+="User-Agent "
    [ "$(is "$1" "$2" x-requested-with "${S[xrw]}")" = true ] || missing+="X-Requested-With "
    [ "$(is "$1" "$2" accept application/json)" = true ] || missing+="Accept "
    equal "hop $(($2 + 1)), another origin: no secret header arrives" "${leaked}" ""
    equal "hop $(($2 + 1)), another origin: the listed headers go on" "${missing}" ""
}

echo "==> 1. a chain with all of a caller's headers"
fetch http://try-a.test/c/start 0 "\"headers\":${ALL}"
equal "the fetch is answered" "${STATUS}" 200
ANSWER="${BODY}"
RID="$(value .id)"
H="$(hops_from 0)"
equal "the sites saw the six hops in order" "$(order "${H}")" "${CHAIN}"
if [ "${HELD}" = true ]; then
    for i in 0 1 5; do origin_hop "${H}" "${i}"; done
    for i in 2 3 4; do other_hop "${H}" "${i}"; done
fi
note "documents silent: hop 2 has the chain's cookie beside the caller's own Cookie: $(has "${H}" 1 "${S[chain_a]}")"
note "hop 6 has the chain's cookie beside the caller's own Cookie: $(has "${H}" 5 "${S[chain_a]}")"

check "outcome ok, level 0, no persona, five redirects" \
    '.outcome == "ok" and .level == 0 and .persona == null and .status == 200 and (.redirects | length) == 5 and (.final_url | startswith("http://try-a.test/c/back/"))' \
    "$(scrub "${ANSWER}")"
equal "the answer holds none of the caller's secrets" "$(words_in "${ANSWER}" cookie auth apikey referer trace)" ""
equal "the answer holds none of the cookie values the sites set" "$(words_in "${ANSWER}" chain_a chain_b final)" ""
equal "the final Set-Cookie reads redacted" \
    "$(jq --raw-output '[.headers[] | select(.name | ascii_downcase == "set-cookie") | .value | startswith("final=[redacted]")] | join(",")' <<< "${ANSWER}")" true
call GET "/v1/results/${RID}"
equal "the stored result is read" "${STATUS}" 200
equal "the stored result holds none of the secrets or cookie values" "$(words_in "${BODY}" cookie auth apikey referer trace chain_a chain_b final)" ""

equal "control: the finder finds X-Api-Key, in the stored request and nowhere else" "$(found_in "${S[apikey]}")" requests
equal "the stored request keeps Cookie and Authorization as [redacted]" \
    "$(sql "SELECT spec->'headers'->>'Cookie', spec->'headers'->>'Authorization' FROM requests WHERE id = '${RID}'")" "[redacted]|[redacted]"
note "the Referer word is in: $(found_in "${S[referer]}")"

echo "==> 2. the same chain with no header of the caller's"
FROM="$(hop_count)"
fetch http://try-a.test/c/start 0
equal "the fetch is answered" "${STATUS}" 200
H="$(hops_from "${FROM}")"
equal "the sites saw the six hops in order" "$(order "${H}")" "${CHAIN}"
equal "every hop has Kage's own User-Agent" "$(jq '[.[] | .headers["user-agent"] // "" | startswith("kage/")] | all' <<< "${H}")" true
equal "no hop has a Referer, Authorization or X-Api-Key" \
    "$(jq '[.[] | .headers | has("referer") or has("authorization") or has("x-api-key")] | any' <<< "${H}")" false
equal "nothing is kept from the fetch before: the first hop has no Cookie" "$(jq '.[0].headers | has("cookie")' <<< "${H}")" false
equal "the cookie of hop 1 goes to hop 2" "$(has "${H}" 1 "chain_a=${S[chain_a]}")" true
equal "and to the same host after the other site (hop 6)" "$(has "${H}" 5 "chain_a=${S[chain_a]}")" true
equal "it never goes to the other host" "$(has "${H}" 3 "${S[chain_a]}")$(has "${H}" 4 "${S[chain_a]}")" falsefalse
equal "the other host's cookie goes to its own next hop" "$(has "${H}" 4 "chain_b=${S[chain_b]}")" true
equal "and not to the first host" "$(has "${H}" 5 "${S[chain_b]}")" false

echo "==> 3. a POST over 303 and over 307"
# shape <hops>: method, body, the body's headers and the credentials of each hop.
shape() {
    jq --raw-output --arg b "field=${S[body]}" --arg a "${S[auth]}" --arg k "${S[apikey]}" \
        '[.[] | "\(.method) body=\(if .body == $b then "whole" elif .body == "" then "none" else "other" end) ct=\(.headers | has("content-type")) cl=\(.headers | has("content-language")) auth=\(tostring | contains($a)) key=\(tostring | contains($k))"] | join(" / ")' <<< "$1"
}
POSTED="\"method\":\"POST\",\"body\":\"field=${S[body]}\",\"headers\":{\"Content-Type\":\"application/x-www-form-urlencoded\",\"Content-Language\":\"de\",\"Authorization\":\"Bearer ${S[auth]}\",\"X-Api-Key\":\"${S[apikey]}\"}"
FIRST="POST body=whole ct=true cl=true auth=true key=true"
FROM="$(hop_count)"
fetch http://try-a.test/p303/start 0 "${POSTED}"
equal "the POST with a 303 is answered" "${STATUS}" 200
H="$(hops_from "${FROM}")"
equal "three hops" "$(jq length <<< "${H}")" 3
equal "303: a GET without body and its headers, which do not come back with the caller's others" "$(shape "${H}")" \
    "${FIRST} / GET body=none ct=false cl=false auth=false key=false / GET body=none ct=false cl=false auth=true key=true"
FROM="$(hop_count)"
fetch http://try-a.test/p307/start 0 "${POSTED}"
equal "the POST with a 307 is answered" "${STATUS}" 200
H="$(hops_from "${FROM}")"
equal "three hops" "$(jq length <<< "${H}")" 3
equal "307: method and body go on, the credentials only at the origin" "$(shape "${H}")" \
    "${FIRST} / POST body=whole ct=true cl=true auth=false key=false / ${FIRST}"

echo "==> 4. a job over the chain (a job takes no Cookie or Authorization)"
JOBHEADERS="$(jq --compact-output 'del(.Cookie, .Authorization)' <<< "${ALL}")"
FROM="$(hop_count)"
job "{\"type\":\"batch\",\"urls\":[\"http://try-a.test/c/start\"],\"defaults\":{\"level\":0,\"headers\":${JOBHEADERS}}}"
expect 201 "the batch is taken"
job_end "${JOB}" 120
equal "the job read its page" "$(value .state)" succeeded
H="$(hops_from "${FROM}")"
equal "the sites saw the six hops in order" "$(order "${H}")" "${CHAIN}"
equal "X-Api-Key, hop by hop: only at the origin" \
    "$(jq --compact-output --arg k "${S[apikey]}" '[.[] | tostring | contains($k)]' <<< "${H}")" "[true,true,false,false,false,true]"
equal "Referer and the unknown header, hop by hop: only at the origin" \
    "$(jq --compact-output --arg r "${S[referer]}" --arg t "${S[trace]}" '[.[] | tostring | (contains($r) or contains($t))]' <<< "${H}")" "[true,true,false,false,false,true]"

echo "==> 5. a fetch with a credential, carried on as a job"
# The log of this container goes with it: keep it first.
klog kage > "${WORK}/kage.log"
# Two shipped values are changed from here on. scheduler.sync_wall_time (180s) is
# shortened to 5s, so that a page of 9 s outlasts it. scheduler.server_errors.pause
# (30s) is raised to 7m for part 6: a carried fetch waits up to five minutes in the
# queue by itself and is put off only by a longer wait. The finding would be the
# same as shipped: the pause doubles with every further error, up to 10m (spec 8.3).
setting KAGE__SCHEDULER__SYNC_WALL_TIME=5s KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=7m
recreate kage > /dev/null 2>&1
must ready 180
FROM="$(hop_count)"
fetch http://try-a.test/s/start 0 "\"headers\":{\"Authorization\":\"Bearer ${S[auth]}\",\"Cookie\":\"s=${S[cookie]}\"}"
expect 202 "the fetch outlasts the wall time and is carried on"
CARRIED="$(value .job_id)"
CARRIED_RID="$(value .id)"
equal "while it runs, no table holds the Authorization" "$(found_in "${S[auth]}")" ""
equal "while it runs, no table holds the Cookie" "$(found_in "${S[cookie]}")" ""
equal "control: the carried job and its request are stored" \
    "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${CARRIED}' AND request_id = '${CARRIED_RID}'")" 1
job_end "${CARRIED}" 90
equal "the carried fetch read its page" "$(value .state)" succeeded
H="$(hops_from "${FROM}")"
equal "each hop was asked once" "$(order "${H}")" "try-a.test:80 GET /s/start, try-b.test:80 GET /s/slow, try-a.test:80 GET /s/back"
equal "the hop after the 202 has the caller's Authorization and Cookie again" \
    "$(is "${H}" 2 authorization "Bearer ${S[auth]}")$(is "${H}" 2 cookie "s=${S[cookie]}")" truetrue
equal "the other site had neither" "$(has "${H}" 1 "${S[auth]}")$(has "${H}" 1 "${S[cookie]}")" falsefalse

echo "==> 6. a carried fetch that has to wait longer than five minutes for its site, on a server that keeps running"
declare -A JOB_OF RID_OF
# seen <host>: what that site was asked for /wait.
seen() { pages_seen | jq --compact-output --arg h "$1" '[.[] | select(.host == $h and .url == "/wait")]'; }
put_off_or_over() { call GET "/v1/jobs/$1"; [ "$(value '.state | IN("paused", "succeeded", "partial", "failed", "cancelled")')" = true ]; }
# put_off <host> <headers or empty>: two 503s of the site, then a fetch whose
# first answer is the third, after the wall time: the site pauses for 7 minutes
# and the fetch, carried on, is put off (spec 8.3, 8.4).
put_off() {
    local host="$1" headers="$2" n
    JOB_OF[${host}]=""
    RID_OF[${host}]=""
    page "{\"host\":\"${host}\",\"path\":\"/boom\",\"status\":503,\"body\":\"Service unavailable\"}"
    page "{\"host\":\"${host}\",\"path\":\"/wait\",\"times\":[{\"status\":503,\"body\":\"Service unavailable\",\"delay_ms\":9000},{\"status\":200,\"body\":\"<h1>Back</h1><p>The site is there again, with words to read.</p>\"}]}"
    for n in 1 2; do
        fetch "http://${host}:8091/boom" 0 '"max_retries":0'
        equal "${host}: 503 number ${n}" "$(value .status)" 503
    done
    fetch "http://${host}:8091/wait" 0 "${headers:+\"headers\":${headers}}"
    expect 202 "${host}: the fetch is carried on"
    [ "${HELD}" = true ] || return 0
    JOB_OF[${host}]="$(value .job_id)"
    RID_OF[${host}]="$(value .id)"
    until_true 90 "${host}: the job is put off or over" put_off_or_over "${JOB_OF[${host}]}"
    equal "${host}: control: the site was asked once so far" "$(seen "${host}" | jq length)" 1
    # Kage keeps no credential: such a fetch ends at once with what it would
    # have waited for (F536).
    [ -z "${headers}" ] || return 0
    call GET "/v1/jobs/${JOB_OF[${host}]}"
    equal "${host}: control: the job is put off for the site's pause" "$(value '"\(.state) \(.paused.reason)"')" "paused server_errors"
    equal "${host}: control: the pause ends more than five minutes from now" \
        "$(value '(.paused.until | sub("\\.[0-9]+"; "") | fromdateiso8601) - now > 300')" true
    equal "${host}: control: its item is queued in the database" \
        "$(sql "SELECT state FROM job_items WHERE job_id = '${JOB_OF[${host}]}'")" queued
}
# after_the_pause <host>: the end of its job; leaves WAITED and SEEN.
after_the_pause() {
    local host="$1"
    WAITED="not carried on" SEEN="$(seen "${host}")"
    [ -n "${JOB_OF[${host}]}" ] || return 0
    job_end "${JOB_OF[${host}]}" 600
    call GET "/v1/results/${RID_OF[${host}]}"
    WAITED="$(value '"\(.outcome) \(.status) \(.reason)"')"
    SEEN="$(seen "${host}")"
}
# Both are put off first, so that their pauses run side by side.
put_off page-d.test ""
put_off page-c.test "{\"Authorization\":\"Bearer ${S[auth]}\"}"
after_the_pause page-d.test
equal "control, no credential: the fetch is made after the pause" "${WAITED}" "ok 200 null"
equal "control, no credential: the site was asked twice" "$(jq length <<< "${SEEN}")" 2
equal "control, no credential: the second request came more than five minutes after the first" \
    "$(jq '[.[].at | sub("\\.[0-9]+"; "") | fromdateiso8601] | .[1] - .[0] > 300' <<< "${SEEN}")" true
after_the_pause page-c.test
note "with a credential: ${WAITED}, retry_at $(value .retry_at)"
equal "with a credential: it ended, with the reason it would have waited for (F536)" "$(value '"\(.outcome == "ok") \(.reason)"')" "false server_errors"
equal "with a credential: retry_at says when, more than a minute after the first answer" \
    "$(value '(.retry_at // "1970-01-01T00:00:00Z" | sub("\\.[0-9]+"; "") | fromdateiso8601) > ((.created_at | sub("\\.[0-9]+"; "") | fromdateiso8601) + 60)')" true
equal "with a credential: the site was asked once, nobody asks again without it" "$(jq length <<< "${SEEN}")" 1
equal "with a credential: every request the site had carried it, none a placeholder" \
    "$(jq --compact-output --arg a "Bearer ${S[auth]}" '[.[] | .headers.authorization == $a] | all' <<< "${SEEN}")" true

echo "==> 7. the database, after everything"
for name in cookie auth chain_a chain_b final; do
    equal "no table holds the ${name} value" "$(found_in "${S[${name}]}")" ""
done
TABLES="$(found_in "${S[apikey]}")"
equal "X-Api-Key is in the job and its items" "$(tr ',' '\n' <<< "${TABLES}" | grep --count --line-regexp 'job_items')" 1
equal "X-Api-Key is nowhere but in requests, jobs and job_items" \
    "$(tr ',' '\n' <<< "${TABLES}" | grep --invert-match --line-regexp --extended-regexp 'requests|jobs|job_items' | tr '\n' ' ')" ""

echo "==> 8. Kage's log, at trace"
klog kage >> "${WORK}/kage.log"
note "lines: $(wc -l < "${WORK}/kage.log")"
equal "control: the log has lines below info" \
    "$([ "$(grep --count --extended-regexp '"level": ?"(DEBUG|TRACE)"' "${WORK}/kage.log")" -gt 0 ] && echo yes || echo no)" yes
equal "control: the log speaks of these fetches" \
    "$([ "$(grep --count --extended-regexp "${RID}|try-a\.test" "${WORK}/kage.log")" -gt 0 ] && echo yes || echo no)" yes
# not_logged <what> <word>: of the lines that have it, only level and target are printed.
not_logged() {
    local count
    count="$(grep --count --fixed-strings -- "$2" "${WORK}/kage.log")"
    if [ "${count}" = 0 ]; then
        pass "not in the log: $1"
    else
        fail "not in the log: $1" "in ${count} lines; level and target: $(grep --fixed-strings -- "$2" "${WORK}/kage.log" | jq --raw-input --raw-output 'fromjson? | "\(.level) \(.target)"' | sort | uniq --count | tr '\n' ';')"
    fi
}
not_logged "the caller's Cookie" "${S[cookie]}"
not_logged "the caller's Authorization" "${S[auth]}"
not_logged "the X-Api-Key" "${S[apikey]}"
not_logged "the cookie a first hop set" "${S[chain_a]}"
not_logged "the cookie another site set" "${S[chain_b]}"
not_logged "the final cookie" "${S[final]}"
not_logged "the path or query of a redirect's target" "${S[location]}"
not_logged "the request body" "${S[body]}"
not_logged "the caller's API key of Kage" "$(client)"
note "lines with the Referer word: $(grep --count --fixed-strings -- "${S[referer]}" "${WORK}/kage.log")"
finish
