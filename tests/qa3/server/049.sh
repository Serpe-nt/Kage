#!/usr/bin/env bash
# try: what a result names, read later: by another key, from the cache (XHR bodies too), past the retention of a fetch and of a job, after a purge, with the files gone, and against the sweep
# limit: 40m
# The numbers in the checks are those of agents/049.md, "Expected". Reading each
# kind with and without gzip with its own key is try 046's; here is what comes
# after. Time is moved by SQL on every time of a request's or a job's rows at
# once, and on its files. A sweep is witnessed by an orphan of the try's own.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up "KAGE__ARTIFACTS__SWEEP_INTERVAL=3s" "KAGE__ARTIFACTS__RETENTION_DAYS=1" "KAGE__JOBS__RETENTION_DAYS=10" || exit 3
mkdir -p "${OUT}/art"

printf '  page-b.test: { cache: { shared: true, max_ttl: 1h } }\n' | add_rules > /dev/null
call GET /v1/policies/domains/page-b.test
must check "setup: page-b.test shares its cache between keys" '[.. | objects | .shared? // empty] | any'

# --- keys ----------------------------------------------------------------------
# A is the bench's client key (job_end and books read with it).
new_key() { # <name> <scopes json>: leaves KTOKEN, KID
    call POST /v1/admin/keys "{\"name\":\"$1\",\"scopes\":$2,\"requests_per_minute\":6000,\"max_concurrent\":32}" "$(admin)"
    KTOKEN="$(value '.token // empty')" KID="$(value '.key.id // empty')"
}
A="$(client)"
new_key other '["fetch","jobs"]'
B="${KTOKEN}"
new_key purged '["fetch","jobs"]'
P="${KTOKEN}" PID_="${KID}"
new_key reader '["admin","fetch"]'
AD="${KTOKEN}"
must equal "setup: the three keys are there" "$([ -n "${B}" ] && [ -n "${P}" ] && [ -n "${PID_}" ] && [ -n "${AD}" ] && echo yes)" yes

# --- helpers -------------------------------------------------------------------
ROOT="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/var/lib/kage/artifacts"}}{{.Source}}{{end}}{{end}}' "$(_container kage)")"
must equal "setup: the artifacts volume is found" "$([ -n "${ROOT}" ] && sudo test -d "${ROOT}" && echo yes)" yes
OWNER="$(sudo stat -c '%u:%g' "${ROOT}")"

header() { grep -i -m 1 "^$1:" <<< "$2" | sed 's/^[^:]*: *//' | tr -d '\r'; }
f() { # <token> <url> <level> [more members]
    call POST /v1/fetch "{\"url\":\"$2\",\"level\":$3${4:+,$4}}" "$1"
    note "fetch $2 level $3: HTTP ${STATUS} in ${TOOK} s: $(value '[.outcome, .reason, .cached, .id] | @json')"
}
# art <id> <token> <name> [curl arguments]: leaves ART (the file), AS, AH
art() {
    local id="$1" token="$2" name="$3"
    shift 3
    ART="${OUT}/art/${name}"
    rm -f "${ART}" "${ART}.head"
    local auth=()
    if [ -n "${token}" ]; then auth=(--header "Authorization: Bearer ${token}"); fi
    AS="$(curl --silent --max-time 60 "${auth[@]}" "$@" --dump-header "${ART}.head" --output "${ART}" --write-out '%{http_code}' "$(base)/v1/artifacts/${id}")"
    AH="$(tr -d '\r' < "${ART}.head" 2> /dev/null)"
}
art_code() { jq -r '.code // empty' "${ART}" 2> /dev/null; }
# said <id> <token>: "200" or "404 artifact_not_found"
said() {
    art "$1" "$2" said
    if [ "${AS}" = 200 ]; then echo 200; else echo "${AS} $(art_code)"; fi
}
# named <fetch result json>: "kind id" for every artifact it names
named() { jq -r '(.artifacts // {} | to_entries[] | "\(.key) \(.value)"), (.xhr.responses[]? | select(.body_artifact) | "xhr_body \(.body_artifact)")' <<< "$1"; }
# reads <what> <result json> <token> <wanted>: each named artifact answers so
reads() {
    local kind id got n=0
    while read -r kind id; do
        [ -n "${id}" ] || continue
        n=$((n + 1))
        got="$(said "${id}" "$3")"
        equal "$1 (${kind})" "${got}" "$4"
    done <<< "$(named "$2")"
    if [ "${n}" -eq 0 ]; then fail "$1: the result names no artifact at all" "$2"; fi
}
inlist() { local out='' one; for one in "$@"; do out+="${out:+,}'${one}'"; done; echo "${out}"; }
# blobs <request ids, quoted list>: the files their artifacts point at
blobs() {
    sql "SELECT DISTINCT '${ROOT}/' || substr(content_hash,1,2) || '/' || substr(content_hash,3,2) || '/' || content_hash || CASE WHEN encoding = 'gzip' THEN '.gz' ELSE '' END FROM artifacts WHERE request_id IN ($1)"
}
there() { # <files, one a line>: how many of them are on the volume
    local file n=0
    while read -r file; do
        if [ -n "${file}" ] && sudo test -f "${file}"; then n=$((n + 1)); fi
    done <<< "$1"
    echo "${n}"
}
count() { grep -c . <<< "$1"; }
age_files() { # <hours> <files, one a line>
    local file
    while read -r file; do
        if [ -n "${file}" ]; then sudo touch -c -d "@$(($(date +%s) - $1 * 3600))" "${file}"; fi
    done <<< "$2"
}
# age_requests <ids, quoted list> <hours>: files first, then every time of the rows
age_requests() {
    local by="interval '$2 hours'"
    age_files "$2" "$(blobs "$1")"
    sql "BEGIN;
      UPDATE requests SET created_at = created_at - ${by}, finished_at = finished_at - ${by} WHERE id IN ($1);
      UPDATE attempts SET started_at = started_at - ${by}, finished_at = finished_at - ${by} WHERE request_id IN ($1);
      UPDATE response_cache SET cached_at = cached_at - ${by}, expires_at = expires_at - ${by} WHERE result_id IN (SELECT id FROM results WHERE request_id IN ($1));
      UPDATE results SET created_at = created_at - ${by}, cached_at = cached_at - ${by} WHERE request_id IN ($1);
      UPDATE artifacts SET created_at = created_at - ${by}, expires_at = expires_at - ${by} WHERE request_id IN ($1);
      COMMIT;" > /dev/null
}
age_job() { # <job> <hours for its pages> <hours for its end>
    local ids by="interval '$2 hours'"
    ids="$(sql "SELECT coalesce(string_agg(quote_literal(id::text), ','), 'NULL') FROM requests WHERE job_id = '$1'")"
    age_requests "${ids}" "$2"
    sql "BEGIN;
      UPDATE job_items SET created_at = created_at - ${by}, started_at = started_at - ${by}, finished_at = finished_at - ${by} WHERE job_id = '$1';
      UPDATE jobs SET created_at = created_at - ${by}, started_at = started_at - ${by}, finished_at = finished_at - interval '$3 hours' WHERE id = '$1';
      COMMIT;" > /dev/null
}
# swept: two whole orphan sweeps have run from now on. Each round makes an old
# file that no row names and waits until the sweep has taken it.
ORPHANS=0
_no_file() { ! sudo test -f "$1"; }
swept() {
    local round file
    for round in 1 2; do
        ORPHANS=$((ORPHANS + 1))
        file="${ROOT}/ff/ff/ffff$(printf '%060d' "${ORPHANS}")"
        sudo mkdir -p "${ROOT}/ff/ff"
        sudo touch -d '3 hours ago' "${file}"
        sudo chown "${OWNER}" "${ROOT}/ff" "${ROOT}/ff/ff" "${file}"
        until_true 60 "orphan sweep ${round} has run" _no_file "${file}"
        if [ "${HELD}" != true ]; then return 1; fi
    done
}

# --- the pages -----------------------------------------------------------------
text_page() { # <title>: a page of some kilobytes
    local n out="<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>$1</title></head><body><h1>$1</h1>"
    for n in $(seq 1 20); do
        out+="<p>Entry ${n} of $1. The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp.</p>"
    done
    printf '%s' "${out}</body></html>"
}
put_page() { # <path> <body> [delay ms]
    page "$(jq -nc --arg path "$1" --arg body "$2" --argjson delay "${3:-0}" \
        '{path:$path,body:$body,delay_ms:$delay,headers:{"content-type":"text/html; charset=utf-8"}}')"
}
program() { # a route from stdin: a body too long for an argument
    dc exec -T world node -e "let t='';process.stdin.on('data',(c)=>t+=c).on('end',()=>fetch('http://qa.kage.test:8091/__set',{method:'POST',body:t}).then((r)=>r.text()).then(console.log,(e)=>{console.error(String(e));process.exit(1)}))"
}
must equal "setup: the big XHR answer is programmed" \
    "$(jq -nc '{path:"/api/big",body:({pad:("x"*300000)}|tostring),headers:{"content-type":"application/json","cache-control":"no-store"}}' | program)" ok
XHR_PAGE="$(text_page 'Ledger with a script' | sed 's#</body></html>##')"
XHR_PAGE+='<div id="late">waiting</div><script>fetch("/api/big").then((r) => r.text()).then((t) => { document.getElementById("late").setAttribute("data-big", String(t.length)); });</script></body></html>'
for path in /x1 /x2 /px /gone; do put_page "${path}" "${XHR_PAGE}" || exit 3; done
for path in /old-own /old-shared /j1 /j2 /k1 /k2 /p-raw /p-j1 /p-j2 /lock; do put_page "${path}" "$(text_page "The page at ${path}")" || exit 3; done
put_page /p-slow "$(text_page 'The slow page')" 15000 || exit 3
BROWSE='"persona":{"engines":["chromium"]},"include":["dom","xhr","screenshot"],"wait":{"until":"load","selector":"#late[data-big]"},"cache_ttl_s":3600'
RAW='"include":["raw"],"cache_ttl_s":3600'

# --- 1 to 7: a fetch and who reads what it names -------------------------------
echo "==> A: a page in a browser, and who may read it"
f "${A}" http://page-a.test:8091/x1 2 "${BROWSE}"
X1="${BODY}" R1="$(value .id)"
must check "setup: a document, a screenshot and an XHR body as an artifact" \
    '.outcome == "ok" and (.artifacts.dom_html != null) and (.artifacts.screenshot != null) and ([.xhr.responses[] | select(.body_artifact)] | length) == 1'
DOM1="$(value .artifacts.dom_html)" SHOT1="$(value .artifacts.screenshot)"
XB1="$(value '[.xhr.responses[].body_artifact // empty][0]')"

art "${DOM1}" "${A}" dom1
equal "1: the document is streamed" "${AS}" 200
PLAIN_TAG="$(header etag "${AH}")"
equal "2: it is HTML" "$(header content-type "${AH}" | cut -d';' -f1)" text/html
equal "3: nosniff and a sandboxing CSP" "$(header x-content-type-options "${AH}") $(header content-security-policy "${AH}" | grep -o sandbox)" "nosniff sandbox"
if jq -j .dom_html <<< "${X1}" | cmp -s - "${ART}"; then pass "4: the artifact is the inline document"; else fail "4: the artifact is the inline document"; fi
cp "${ART}" "${OUT}/art/dom1.plain"
art "${XB1}" "${A}" xb1
equal "1, 4: the XHR body is streamed whole" "${AS} $(jq -r '.pad | length' "${ART}" 2> /dev/null)" "200 300000"
art "${SHOT1}" "${A}" shot1
equal "1, 2: the screenshot is WebP and says so" "${AS} $(header content-type "${AH}") $(head -c 12 "${ART}" | tail -c 4)" "200 image/webp WEBP"

echo "==> what each Accept-Encoding gets of the document"
for row in "gzip|gzip" "x-gzip|gzip" "*|gzip" "br, GZIP;q=0.5|gzip" "gzip;q=0.001|gzip" "gzip;q=0|" "gzip; q=0.000|" \
    "*;q=0|" "*, gzip;q=0|" "*;q=0, gzip|gzip" "identity|" "br|"; do
    asks="${row%|*}" want="${row##*|}"
    art "${DOM1}" "${A}" enc --header "Accept-Encoding: ${asks}"
    got="$(header content-encoding "${AH}")" tag="$(header etag "${AH}")"
    if [ "${got}" = gzip ]; then gunzip -c < "${ART}" > "${OUT}/art/enc.unpacked" 2> /dev/null; else cp "${ART}" "${OUT}/art/enc.unpacked"; fi
    same="$(cmp -s "${OUT}/art/enc.unpacked" "${OUT}/art/dom1.plain" && echo same || echo different)"
    wanted_tag="${PLAIN_TAG}"
    if [ "${want}" = gzip ]; then wanted_tag="${PLAIN_TAG%\"}-gzip\""; fi
    equal "5, 6: Accept-Encoding '${asks}': status, coding, bytes, ETag" "${AS} '${got}' ${same} ${tag}" "200 '${want}' same ${wanted_tag}"
done
art "${DOM1}" "${A}" enc --header 'Accept-Encoding: identity;q=0, gzip;q=0'
note "nothing promised: both refused: HTTP ${AS}, coding '$(header content-encoding "${AH}")'"
art "${DOM1}" "${A}" enc --header "If-None-Match: ${PLAIN_TAG}"
note "nothing promised: If-None-Match with its own ETag: HTTP ${AS}, $(stat -c %s "${ART}") bytes; Vary: $(header vary "${AH}"); Cache-Control: $(header cache-control "${AH}")"

echo "==> ids that are nobody's, and other keys"
equal "7: an id nobody has" "$(said art_00000000000070008000000000000000 "${A}")" "404 artifact_not_found"
equal "7: a text that is no id" "$(said art_zz "${A}")" "404 artifact_not_found"
equal "7: no token" "$(said "${DOM1}" '' | cut -c 1-3)" 401
reads "7: another key does not read it" "${X1}" "${B}" "404 artifact_not_found"
call GET "/v1/results/${R1}" '' "${B}"
problem 404 result_not_found "7: another key does not read the result"
reads "7: a key with admin and fetch reads it" "${X1}" "${AD}" 200
call GET "/v1/results/${R1}" '' "${AD}"
expect 200 "7: a key with admin and fetch reads the result"
equal "7: a key with admin alone has no fetch scope" "$(said "${DOM1}" "$(admin)")" "403 scope_missing"

# --- 8: from the cache ---------------------------------------------------------
echo "==> the same request again: from A's cache"
f "${A}" http://page-a.test:8091/x1 2 "${BROWSE}"
H1="${BODY}" RH1="$(value .id)"
must check "setup: the second came from the cache" '.cached == true'
equal "setup: the site was asked for /x1 once" "$(asked /x1)" 1
equal "8: artifact ids of its own, none of the visit's" \
    "$(comm -12 <(named "${X1}" | sort) <(named "${H1}" | sort) | awk '{print $1}' | tr '\n' ' ')" ""
reads "8: the hit's artifacts read" "${H1}" "${A}" 200

echo "==> a site whose cache is shared: A visits, B is answered from the cache"
f "${A}" http://page-b.test:8091/x2 2 "${BROWSE}"
V="${BODY}"
must check "setup: A's visit of page-b" '.outcome == "ok" and .cached == false'
f "${B}" http://page-b.test:8091/x2 2 "${BROWSE}"
H2="${BODY}" RH2="$(value .id)"
check "setup: B was answered from the cache" '.cached == true'
note "8: the visit names $(named "${V}" | tr '\n' ' ')"
note "8: B's hit names $(named "${H2}" | tr '\n' ' ')"
note "B's hit has these rows: $(sql "SELECT kind || ' art_' || replace(id::text,'-','') FROM artifacts WHERE request_id = '${RH2}' ORDER BY kind" | tr '\n' ' ')"
reads "8: B reads what its own result names" "${H2}" "${B}" 200
call GET "/v1/results/${RH2}" '' "${B}"
H2_GET="${BODY}"
reads "8: B reads what the result names when read again" "${H2_GET}" "${B}" 200

# --- 11: the visit ages past its retention, the later hit does not --------------
echo "==> the visit of /x1 passes its retention; the hit made after it stays"
age_requests "$(inlist "${R1}")" 25
visit_gone() { [ "$(sql "SELECT (SELECT count(*) FROM requests WHERE id = '${R1}') + (SELECT count(*) FROM artifacts WHERE request_id = '${R1}')")" = 0 ]; }
until_true 60 "the sweep has taken the visit" visit_gone
if [ "${HELD}" = true ]; then
    call GET "/v1/results/${R1}" '' "${A}"
    problem 404 result_not_found "9: the old result is gone"
    reads "9: the old result's artifacts are gone" "${X1}" "${A}" "404 artifact_not_found"
    call GET "/v1/results/${RH1}" '' "${A}"
    expect 200 "11: the hit's result still reads"
    reads "11: what the hit's result names still reads" "${BODY}" "${A}" 200
fi

# --- 9, 11: plain fetches past their retention, and the same bytes elsewhere ----
echo "==> retention of a fetch; another key holds the same bytes"
f "${A}" http://page-c.test:8091/old-own 0 '"include":["raw"]'
O1="${BODY}" RO1="$(value .id)"
f "${A}" http://page-c.test:8091/old-shared 0 '"include":["raw"]'
O2="${BODY}" RO2="$(value .id)"
f "${B}" http://page-c.test:8091/old-shared 0 '"include":["raw"]'
O3="${BODY}" RO3="$(value .id)"
OWN_FILE="$(blobs "$(inlist "${RO1}")")"
SHARED_FILE="$(blobs "$(inlist "${RO2}")")"
must equal "setup: two files, the shared one B's too" "$(there "${OWN_FILE}") $(there "${SHARED_FILE}") $([ "${SHARED_FILE}" = "$(blobs "$(inlist "${RO3}")")" ] && echo same)" "1 1 same"
age_requests "$(inlist "${RO1}" "${RO2}")" 25
age_files 25 "${SHARED_FILE}"
old_gone() { [ "$(sql "SELECT (SELECT count(*) FROM requests WHERE id IN ($(inlist "${RO1}" "${RO2}"))) + (SELECT count(*) FROM artifacts WHERE request_id IN ($(inlist "${RO1}" "${RO2}")))")" = 0 ]; }
until_true 60 "the sweep has taken A's two old fetches" old_gone
if [ "${HELD}" = true ]; then
    swept || finish
    for id in "${RO1}" "${RO2}"; do
        call GET "/v1/results/${id}" '' "${A}"
        problem 404 result_not_found "9: an old result is gone"
    done
    reads "9: an old artifact is gone" "${O1}" "${A}" "404 artifact_not_found"
    reads "9: an old artifact is gone (shared bytes)" "${O2}" "${A}" "404 artifact_not_found"
    equal "9: the file nobody else names is gone" "$(there "${OWN_FILE}")" 0
    equal "11: the file B's artifact names stays" "$(there "${SHARED_FILE}")" 1
    reads "11: B still reads its own" "${O3}" "${B}" 200
fi

# --- 10: a job's artifacts live as long as the job -----------------------------
job_of() { # <token> <urls...>: a batch at level 0; leaves JOB
    local token="$1"
    shift
    call POST /v1/jobs "{\"type\":\"batch\",\"urls\":$(jq -nc '$ARGS.positional' --args "$@"),\"defaults\":{\"level\":0,\"include\":[\"raw\"]}}" "${token}"
    JOB="$(value '.id // empty')"
    note "job: HTTP ${STATUS} ${JOB}"
}
# job_reads <job> <what number>: the job is there; its items' results and artifacts read
job_reads() {
    local job="$1" n="$2" items id art_id
    call GET "/v1/jobs/${job}" '' "${A}"
    expect 200 "${n}: the job is still there"
    call GET "/v1/jobs/${job}/items" '' "${A}"
    expect 200 "${n}: its items list"
    items="${BODY}"
    note "${n}: items: $(value '[.items[] | [.state, .result.artifacts]] | @json' "${items}")"
    while read -r id art_id; do
        call GET "/v1/results/${id}" '' "${A}"
        check "${n}: an item's result reads with its body" '.raw_body != null and (.raw_body | contains("The harbour was quiet"))'
        equal "${n}: an item's artifact reads" "$(said "${art_id}" "${A}")" 200
    done <<< "$(value '.items[] | "\(.result.id) \(.result.artifacts.raw_body)"' "${items}")"
}
echo "==> a job that ended is 30 h old: artifacts.retention_days is 1, jobs.retention_days 10"
job_of "${A}" http://page-c.test:8091/j1 http://page-c.test:8091/j2
J1="${JOB}"
job_end "${J1}" 120
must check "setup: both pages of the job came" '.state == "succeeded"'
call GET "/v1/jobs/${J1}/items"
must check "setup: each item names its body" '[.items[].result.artifacts.raw_body // empty] | length == 2'
age_job "${J1}" 30 30
swept || finish
job_reads "${J1}" "10"

# --- 12 to 16: the purge -------------------------------------------------------
echo "==> what P has: a fetch, a browser's fetch, a job, a fetch under way; B holds some of the same bytes"
f "${P}" http://page-c.test:8091/p-raw 0 "${RAW}"
P1="${BODY}" RP1="$(value .id)"
must check "setup: P's plain fetch" '.outcome == "ok" and .artifacts.raw_body != null'
f "${P}" http://page-a.test:8091/px 2 "${BROWSE}"
P2="${BODY}" RP2="$(value .id)"
must check "setup: P's fetch in a browser" '.outcome == "ok" and .artifacts.dom_html != null'
job_of "${P}" http://page-c.test:8091/p-j1 http://page-c.test:8091/p-j2
PJ="${JOB}"
job_done() { call GET "/v1/jobs/$1" '' "$2"; [ "$(value .state)" = succeeded ]; }
must until_true 120 "P's job has ended" job_done "${PJ}" "${P}"
call GET "/v1/jobs/${PJ}/items" '' "${P}"
PITEMS="${BODY}"
f "${B}" http://page-c.test:8091/p-raw 0 "${RAW}"
BR="${BODY}" RBR="$(value .id)"
must check "setup: B's own visit of the same page" '.outcome == "ok" and .cached == false'

call POST /v1/admin/purge "{\"key_id\":\"${PID_}\",\"before\":\"2999-01-01T00:00:00Z\"}" "$(admin)"
problem 422 validation_failed "14: a before in the future"
call POST /v1/admin/purge "{\"key_id\":\"01990000-0000-7000-8000-000000000000\"}" "$(admin)"
problem 404 key_not_found "14: nobody's key"
call POST /v1/admin/purge "{\"key_id\":\"${PID_}\",\"before\":\"2001-01-01T00:00:00Z\"}" "$(admin)"
equal "14: nothing is older than 2001" "${STATUS} $(value '[.requests, .jobs, .artifacts] | @json')" "200 [0,0,0]"
reads "14: and everything still reads" "${P1}" "${P}" 200

(
    call POST /v1/fetch '{"url":"http://page-d.test:8091/p-slow","level":0,"include":["raw"]}' "${P}"
    echo "${STATUS}" > "${OUT}/slow.status"
    printf '%s' "${BODY}" > "${OUT}/slow.body"
) &
SLOW=$!
slow_open() { [ "$(asked /p-slow)" -ge 1 ] && [ "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/p-slow' AND finished_at IS NULL")" = 1 ]; }
must until_true 60 "the slow page is under way" slow_open

P_IDS="$( (
    named "${P1}"
    named "${P2}"
    value '.items[].result.artifacts | to_entries[] | "\(.key) \(.value)"' "${PITEMS}"
) | awk '{print $2}' | sort -u)"
P_REQUESTS="$(sql "SELECT string_agg(quote_literal(id::text), ',') FROM requests WHERE api_key_id = '${PID_}' AND finished_at IS NOT NULL")"
P_FILES="$(blobs "${P_REQUESTS}")"
note "P before the purge: $(count "${P_IDS}") artifacts named, $(count "${P_FILES}") files"
call POST /v1/admin/purge "{\"key_id\":\"${PID_}\"}" "$(admin)"
note "purge: HTTP ${STATUS} ${BODY}"
equal "12: the purge is answered, with 1 job" "${STATUS} $(value .jobs)" "200 1"
equal "12: and every artifact" "$(value .artifacts)" "$(count "${P_IDS}")"
equal "12: requests: the fetches that were not part of a job (openapi Purged)" "$(value .requests)" 2
equal "16: the slow page was still under way after the purge" "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/p-slow' AND finished_at IS NULL")" 1
for id in "${RP1}" "${RP2}" $(value '.items[].result.id' "${PITEMS}"); do
    call GET "/v1/results/${id}" '' "${P}"
    problem 404 result_not_found "12: a purged result is gone"
done
for id in ${P_IDS}; do
    equal "12: a purged artifact is gone" "$(said "${id}" "${P}")" "404 artifact_not_found"
done
call GET "/v1/jobs/${PJ}" '' "${P}"
problem 404 job_not_found "12: the purged job is gone"
call GET "/v1/admin/audit?limit=20" '' "$(admin)"
check "12: the purge is on the audit log" '[.. | objects | select(.action? == "admin.data.purge")] | length >= 1'
wait "${SLOW}"
equal "16: the fetch under way ended well" "$(cat "${OUT}/slow.status") $(jq -r .outcome "${OUT}/slow.body")" "200 ok"
reads "16: and what it names reads" "$(cat "${OUT}/slow.body")" "${P}" 200

echo "==> the files of what was purged"
ONLY_P=''
while read -r file; do
    [ -n "${file}" ] || continue
    name="$(basename "${file}" .gz)"
    if [ "$(sql "SELECT count(*) FROM artifacts WHERE content_hash = '${name}'" < /dev/null)" = 0 ]; then ONLY_P+="${file}"$'\n'; fi
done <<< "${P_FILES}"
must equal "setup: there are files that were P's alone" "$([ "$(count "${ONLY_P}")" -ge 1 ] && echo yes)" yes
swept || finish
equal "13: the files that were P's alone went with the next sweep (of $(count "${ONLY_P}"))" "$(there "${ONLY_P}") left" "0 left"
age_files 2 "${P_FILES}"
swept || finish
equal "13: once two hours old they are gone" "$(there "${ONLY_P}")" 0
equal "13: the file B's artifact names stays, as old as it is" "$(there "$(blobs "$(inlist "${RBR}")")")" 1
reads "13: B still reads its own" "${BR}" "${B}" 200

echo "==> after the purge"
f "${P}" http://page-c.test:8091/p-raw 0 "${RAW}"
check "15: the purged page is visited again, not served from the cache" '.outcome == "ok" and .cached == false'
equal "15: the site was asked for it again (P, B, P)" "$(asked /p-raw)" 3
reads "12: the key goes on working" "${BODY}" "${P}" 200

# --- 10 again, with the same number of days for both -----------------------------
echo "==> jobs.retention_days 1, as artifacts.retention_days: a job that took 20 h"
setting KAGE__JOBS__RETENTION_DAYS=1
recreate kage > /dev/null 2>&1
must equal "setup: both retentions are one day" \
    "$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container kage)" | grep -E '^KAGE__(JOBS|ARTIFACTS)__RETENTION_DAYS=' | sort | tr '\n' ' ')" \
    "KAGE__ARTIFACTS__RETENTION_DAYS=1 KAGE__JOBS__RETENTION_DAYS=1 "
must ready 180 3
job_of "${A}" http://page-c.test:8091/k1 http://page-c.test:8091/k2
J2="${JOB}"
job_end "${J2}" 120
must check "setup: both pages of the second job came" '.state == "succeeded"'
call GET "/v1/jobs/${J2}/items"
J2_ITEMS="${BODY}"
# Its pages were fetched 30 h ago and it ended 10 h ago: 14 h of its day are left.
age_job "${J2}" 30 10
swept || finish
job_reads "${J2}" "10"
sql "UPDATE jobs SET finished_at = finished_at - interval '20 hours' WHERE id = '${J2}'" > /dev/null
job_gone() { [ "$(sql "SELECT count(*) FROM jobs WHERE id = '${J2}'")" = 0 ]; }
until_true 60 "the sweep has taken the job" job_gone
if [ "${HELD}" = true ]; then
    call GET "/v1/jobs/${J2}" '' "${A}"
    problem 404 job_not_found "10: past its day the job is gone"
    while read -r id art_id; do
        call GET "/v1/results/${id}" '' "${A}"
        problem 404 result_not_found "10: and its result"
        equal "10: and its artifact" "$(said "${art_id}" "${A}")" "404 artifact_not_found"
    done <<< "$(value '.items[] | "\(.result.id) \(.result.artifacts.raw_body)"' "${J2_ITEMS}")"
fi

# --- 17 to 19: the files are gone from the volume -------------------------------
echo "==> a fetch, then its files are removed by hand"
f "${A}" http://page-a.test:8091/gone 2 "${BROWSE}"
G="${BODY}" RG="$(value .id)"
must check "setup: the page to lose" '.outcome == "ok" and .cached == false and .artifacts.dom_html != null'
G_FILES="$(blobs "$(inlist "${RG}")")"
while read -r file; do
    if [ -n "${file}" ]; then sudo rm -f "${file}"; fi
done <<< "${G_FILES}"
must equal "setup: none of its $(count "${G_FILES}") files is left" "$(there "${G_FILES}")" 0
while read -r kind id; do
    for coding in identity gzip; do
        art "${id}" "${A}" gone --header "Accept-Encoding: ${coding}"
        note "18 (${kind}, ${coding}): HTTP ${AS} $(art_code)"
        equal "18: a ${kind} whose file is gone, ${coding}: a problem with a code" \
            "$([ "${AS}" != 200 ] && [ -n "$(art_code)" ] && header content-type "${AH}" | cut -d';' -f1)" application/problem+json
    done
done <<< "$(named "${G}")"
call GET "/v1/results/${RG}" '' "${A}"
expect 200 "17: the result still reads"
note "17: it says: dom_html null: $(value '.dom_html == null'), artifacts $(value '.artifacts | keys | @json'), missing $(value '.missing | @json')"
f "${A}" http://page-a.test:8091/gone 2 "${BROWSE}"
check "19: the cache does not answer with a body that is gone" '.cached == false and (.dom_html | contains("Ledger with a script"))'
equal "19: the site was asked again" "$(asked /gone)" 2
reads "19: the new result's artifacts read" "${BODY}" "${A}" 200
f "${A}" http://page-a.test:8091/gone 2 "${BROWSE}"
check "19: and the entry is filled again" '.cached == true'
equal "19: the site was not asked a third time" "$(asked /gone)" 2
reads "19: the hit's artifacts read" "${BODY}" "${A}" 200
note "the old result's artifacts after the new visit: $(while read -r kind id; do printf '%s %s; ' "${kind}" "$(said "${id}" "${A}")"; done <<< "$(named "${G}")")"

# --- 20: a page stored while the sweep takes the file of the same bytes ----------
echo "==> the sweep and a write of the same bytes, both held at the file's lock"
f "${P}" http://page-c.test:8091/lock 0 '"include":["raw"]'
RL="$(value .id)"
LOCK_FILE="$(blobs "$(inlist "${RL}")")"
HASH="$(basename "${LOCK_FILE}" .gz)"
must equal "setup: the file to race over" "$(there "${LOCK_FILE}")" 1
sql "BEGIN; SELECT pg_advisory_xact_lock(hashtextextended('${HASH}', 0)); SELECT pg_sleep(25); COMMIT;" > "${OUT}/lock.log" 2>&1 &
HOLDER=$!
# the advisory lock of that one file: a bigint's halves are classid and objid
at_lock() { sql "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objsubid = 1 AND ((classid::bigint << 32) | objid::bigint) = hashtextextended('${HASH}', 0) AND $1"; }
held() { [ "$(at_lock granted)" = 1 ]; }
must until_true 20 "the lock of that file is held" held
waiting() { [ "$(at_lock 'NOT granted')" -ge "$1" ]; }
call POST /v1/admin/purge "{\"key_id\":\"${PID_}\"}" "$(admin)"
expect 200 "20: a purge while the file's lock is held"
age_files 3 "${LOCK_FILE}"
must until_true 12 "the sweep waits to take the file" waiting 1
(
    call POST /v1/fetch '{"url":"http://page-c.test:8091/lock","level":0,"include":["raw"]}' "${P}"
    echo "${STATUS}" > "${OUT}/lock.status"
    printf '%s' "${BODY}" > "${OUT}/lock.body"
) &
WRITER=$!
until_true 15 "the write of the same bytes waits too" waiting 2
wait "${HOLDER}" "${WRITER}"
equal "20: the fetch ended well" "$(cat "${OUT}/lock.status") $(jq -r .outcome "${OUT}/lock.body")" "200 ok"
swept || finish
reads "20: what it stored reads after the sweep" "$(cat "${OUT}/lock.body")" "${P}" 200

# --- at the end ----------------------------------------------------------------
equal "books: /robots.txt was never asked" "$(asked /robots.txt)" 0
# Each page as often as the steps above ask for it, and /api/big once a visit.
equal "books: no page was asked more often than the try asked for it" \
    "$(pages_seen | jq -cS '[.[].url] | group_by(.) | map({key: .[0], value: length}) | from_entries | del(."/api/big", ."/favicon.ico")')" \
    "$(jq -ncS '{"/gone":2,"/j1":1,"/j2":1,"/k1":1,"/k2":1,"/lock":2,"/old-own":1,"/old-shared":2,"/p-j1":1,"/p-j2":1,"/p-raw":3,"/p-slow":1,"/px":1,"/x1":1,"/x2":1}')"
note "warnings about files: $(klog | grep -c 'blob is gone\|gone from the disk\|sweep failed')"
klog | grep -i 'sweep failed' | cut -c 1-300 | head -n 5 | sed 's/^/     | /'
books
finish
