#!/usr/bin/env bash
# try: the list of jobs of two keys, read page by page while jobs come, end and are purged
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

# The numbers in the checks are those of the list of what is promised.
# Jobs of level 0, so that no browser is needed for the list.

WORK="$(mktemp --directory)" # answers with keys near them stay out of OUT

up KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE__JOBS__MAX_OPEN_PER_KEY=1000 \
    KAGE__SCHEDULER__SYNC_WALL_TIME=5s || exit 3
serve try-a.test "${HERE}/site.mjs" || exit 3
page '{"host":"page-b.test","path":"/quick","body":"<h1>Quick</h1><p>A page with some words on it.</p>"}'
page '{"host":"page-c.test","path":"/held","body":"<h1>Held</h1><p>A page with some words on it.</p>","delay_ms":20000}'
page '{"host":"page-d.test","path":"/long","body":"<h1>Long</h1><p>A page with some words on it.</p>","delay_ms":15000}'

MINE="$(client)"
OTHER="$(stack key "${WORLD}" "other-$(date +%s%N)" jobs '"requests_per_minute":6000,"max_concurrent":32')"
[ -n "${OTHER}" ] || { _bench "no second key"; exit 3; }
BASE="$(base)"

# --- what can be wrong with a list, and the proof that it is seen ----------

ids() { jq -r .id "$1"; }                                    # of a file of jobs, one a line
twice() { sort "$1" | uniq -d; }                             # ids met more than once
lacking() { comm -23 <(sort -u "$1") <(sort -u "$2"); }      # in $1, not in $2
both() { comm -12 <(sort -u "$1") <(sort -u "$2"); }         # in both
# a time as a text that sorts as the time does: nine digits of a second
NORM='def norm: capture("^(?<s>[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2})(\\.(?<f>[0-9]{1,9}))?Z$") | .s + "." + (((.f // "") + "000000000")[0:9]);'
grows() { # of a file of jobs: places where created_at grows down the list
    jq -rs "${NORM}"' map(.created_at | norm) as $t | [range(1; $t|length) | select($t[.] > $t[. - 1])] | length' "$1"
}
bad_times() { # of a file of jobs: times that are none, or out of their order
    jq -r "${NORM}"' . as $j
      | ([.created_at, .started_at, .finished_at, .deadline, .paused.until?] | map(select(. != null))
         | map(select([norm?] | length == 0)) | map("\($j.id): no time: \(.)")),
        (try ([.created_at, .started_at, .finished_at] | map(select(. != null) | norm) as $t
              | if $t != ($t | sort) then ["\($j.id): created, started, finished out of order: \([$j.created_at, $j.started_at, $j.finished_at])"] else [] end) catch []),
        (if .created_at == null then ["\($j.id): no created_at"] else [] end)
      | .[]' "$1"
}

printf '%s\n' a b a > "${WORK}/bad.ids"
printf '%s\n' '{"id":"1","created_at":"2026-01-01T00:00:00Z"}' '{"id":"2","created_at":"2026-01-01T00:00:00.5Z"}' \
    '{"id":"3","created_at":"yesterday","started_at":null}' > "${WORK}/bad.jobs"
head -n 2 "${WORK}/bad.jobs" > "${WORK}/grow.jobs"
must equal "0: a doubled id is seen" "$(twice "${WORK}/bad.ids")" a
must equal "0: a time that grows down a list is seen" "$(grows "${WORK}/grow.jobs")" 1
must equal "0: a text that is no time is seen" "$(bad_times "${WORK}/bad.jobs" | grep -c 'no time')" 1

# --- making jobs ----------------------------------------------------------

batch() { echo "{\"type\":\"batch\",\"urls\":[\"$1\"],\"defaults\":{\"level\":0}${2:+,$2}}"; }
# post <file> <token> <body>: one POST /v1/jobs; its answer in <file>, its status in <file>.s
post() {
    curl --silent --max-time 90 --output "$1" --write-out '%{http_code}' --request POST \
        --header "Authorization: Bearer $2" --header 'Content-Type: application/json' \
        --data-binary "$3" "${BASE}/v1/jobs" > "$1.s"
}
# made <token> <body> <list>: posts one job and writes its id into the list; leaves ID
made() {
    call POST /v1/jobs "$2" "$1"
    ID="$(value '.id // empty')"
    if [ "${STATUS}" = 201 ] && [ -n "${ID}" ]; then
        echo "${ID}" >> "$3"
        jq -c . <<< "${BODY}" >> "${WORK}/posted.jsonl"
    else
        fail "a job is accepted" "HTTP ${STATUS} ${BODY}"
    fi
}
: > "${WORK}/k.ids"
: > "${WORK}/o.ids"
: > "${WORK}/posted.jsonl"

# --- walking --------------------------------------------------------------

BETWEEN=true
# walk <token> <limit> <file> [cursor to begin at]: every page until next_cursor is null
walk() {
    local token="$1" limit="$2" file="$3" cursor="${4:-}"
    : > "${file}"
    : > "${file}.sizes"
    NPAGES=0
    while :; do
        call GET "/v1/jobs?limit=${limit}${cursor:+&cursor=${cursor}}" '' "${token}"
        if [ "${STATUS}" != 200 ]; then fail "1: page $((NPAGES + 1)) of a walk is answered" "HTTP ${STATUS} ${BODY}"; return 1; fi
        NPAGES=$((NPAGES + 1))
        jq -c '.jobs[]' <<< "${BODY}" >> "${file}"
        value '.jobs | length' >> "${file}.sizes"
        cursor="$(value '.next_cursor // empty')"
        [ -n "${cursor}" ] || break
        if [ "${NPAGES}" -ge 400 ]; then fail "7: a walk ends" "400 pages and still a next_cursor"; return 1; fi
        ${BETWEEN} "${NPAGES}" "$(jq -r '.jobs[-1].id' <<< "${BODY}")"
    done
}
ended_of_themselves() { sql "SELECT count(*) FROM jobs WHERE finished_at IS NOT NULL AND state <> 'cancelled'"; }

# --- the purged job -------------------------------------------------------

echo "==> two jobs that are held, one that ends, the purge of that one"
made "${MINE}" "$(batch "http://try-a.test/page/1?ms=20000" "\"webhook\":{\"url\":\"${HOOKS}/054\",\"secret\":\"${HOOK_SECRET}\"}")" "${WORK}/k.ids"
A1="${ID}"
made "${MINE}" "$(batch "http://page-c.test:8091/held")" "${WORK}/k.ids"
A2="${ID}"
both_asked() { [ "$(served try-a.test | grep -c ' GET /page/1?ms=20000$')" -ge 1 ] && [ "$(asked /held)" -ge 1 ]; }
must until_true 60 "both held pages are on the way" both_asked
call POST /v1/jobs "$(batch "http://page-b.test:8091/quick")"
GONE="$(value '.id // empty')"
must equal "the job to purge is accepted" "${STATUS}" 201
job_end "${GONE}" 60
call GET "/v1/jobs?limit=1"
equal "2: the job asked for last is the first of the list" "$(value '.jobs[0].id')" "${GONE}"
CG="$(value '.next_cursor // empty')"
must equal "a cursor that names the job to purge was given" "$([ -n "${CG}" ] && echo yes)" yes
KID="$(sql "SELECT api_key_id FROM jobs WHERE id = '${A1}'")"
call POST /v1/admin/purge "{\"key_id\":\"${KID}\"}" "$(admin)"
expect 200 "11: the purge is answered"
check "11: it took the one job that had ended" '.jobs == 1'
must equal "11: the two held jobs were still open at the purge" \
    "$(sql "SELECT count(*) FROM jobs WHERE id IN ('${A1}','${A2}') AND finished_at IS NULL")" 2
call GET "/v1/jobs/${GONE}"
problem 404 job_not_found "11: the purged job is gone"
call GET "/v1/jobs"
equal "11: and in no list; the held ones are" "$(value '[.jobs[].id] | join(" ")')" "${A2} ${A1}"
call GET "/v1/jobs?cursor=${CG}"
expect 200 "10: the cursor whose job is gone is answered"
equal "10: with the jobs after its place" "$(value '[.jobs[].id] | join(" ")')" "${A2} ${A1}"

# --- a fetch that is carried on -------------------------------------------

echo "==> a fetch that outlasts the wall time"
call POST /v1/fetch '{"url":"http://page-d.test:8091/long","level":0}'
expect 202 "14: a long fetch is carried on"
CARRIED="$(value '.job_id // empty')"
must equal "14: and names its job" "$([ -n "${CARRIED}" ] && echo yes)" yes
echo "${CARRIED}" >> "${WORK}/k.ids"
call GET "/v1/jobs?limit=1"
equal "14: it is in the list" "$(value '.jobs[0].id')" "${CARRIED}"
equal "14: with origin sync_overflow" "$(value '.jobs[0].origin')" sync_overflow

# --- many jobs ------------------------------------------------------------

echo "==> many jobs of two keys, sixteen at a time"
made "${MINE}" '{"type":"crawl","seeds":["http://try-a.test/page/900?ms=1000"],"max_pages":1,"defaults":{"level":0}}' "${WORK}/k.ids"
made "${MINE}" '{"type":"crawl","seeds":["http://try-a.test/page/902?ms=1000"],"max_pages":1,"defaults":{"level":0}}' "${WORK}/k.ids"
begun="${SECONDS}"
running=()
for n in $(seq 1 236); do
    if [ $((n % 8)) = 0 ]; then token="${OTHER}" who=o; else token="${MINE}" who=k; fi
    post "${WORK}/post-${who}-${n}" "${token}" "$(batch "http://try-a.test/page/$((n + 1000))?ms=1000")" &
    running+=($!)
    if [ "${#running[@]}" -ge 16 ]; then wait "${running[@]}"; running=(); fi
done
[ "${#running[@]}" = 0 ] || wait "${running[@]}"
refused=0
for file in "${WORK}"/post-*; do
    case "${file}" in *.s) continue ;; esac
    if [ "$(cat "${file}.s")" = 201 ]; then
        who="$(basename "${file}" | cut -d- -f2)"
        jq -r .id "${file}" >> "${WORK}/${who}.ids"
        jq -c . "${file}" >> "${WORK}/posted.jsonl"
    else
        refused=$((refused + 1))
        note "refused: $(cat "${file}.s") $(head -c 300 "${file}")"
    fi
done
must equal "every one of the 236 was accepted" "${refused}" 0
note "posted in $((SECONDS - begun)) s; mine $(wc -l < "${WORK}/k.ids"), the other's $(wc -l < "${WORK}/o.ids")"
OID="$(sql "SELECT api_key_id FROM jobs WHERE id = '$(head -n 1 "${WORK}/o.ids")'")"

echo "==> nine of mine of one moment, across a page's end"
equal "nine jobs were given one moment" "$(sql "WITH nine AS (SELECT id FROM jobs WHERE api_key_id = '${KID}' ORDER BY created_at DESC, id DESC OFFSET 17 LIMIT 9), moved AS (UPDATE jobs SET created_at = (SELECT max(created_at) FROM jobs WHERE id IN (SELECT id FROM nine)) WHERE id IN (SELECT id FROM nine) RETURNING id) SELECT count(*) FROM moved")" 9
sql "SELECT id FROM jobs WHERE api_key_id = '${KID}' AND created_at IN (SELECT created_at FROM jobs WHERE api_key_id = '${KID}' GROUP BY created_at HAVING count(*) > 1)" > "${WORK}/tied.ids"

# --- the walk while jobs come and go --------------------------------------

echo "==> a walk of my list, seven a page, while jobs are made, end and are cancelled"
some_end() { [ "$(ended_of_themselves)" -gt 3 ]; }
must until_true 120 "some jobs have ended and others wait" some_end
equal "there are jobs still open as the walk begins" "$([ "$(sql "SELECT count(*) FROM jobs WHERE finished_at IS NULL")" -gt 50 ] && echo yes)" yes
cp "${WORK}/k.ids" "${WORK}/before.ids"
: > "${WORK}/during.ids"
: > "${WORK}/cancelled.ids"
ENDED_BEFORE="$(ended_of_themselves)"
grown() { [ "$(ended_of_themselves)" -gt "$1" ]; }
meanwhile() { # <page number> <id of its last job>
    local at unread
    made "${MINE}" "$(batch "http://try-a.test/page/$((2000 + $1))?ms=1000")" "${WORK}/during.ids"
    made "${OTHER}" "$(batch "http://try-a.test/page/$((3000 + $1))?ms=1000")" "${WORK}/o.ids"
    # the job the cursor names ends now, and one that is still to be read
    at="$2"
    [ "${at}" = "${A1}" ] || [ "${at}" = "${A2}" ] || { call POST "/v1/jobs/${at}/cancel" && echo "${at}" >> "${WORK}/cancelled.ids"; }
    unread="$(sql "SELECT id FROM jobs WHERE api_key_id = '${KID}' AND finished_at IS NULL AND id NOT IN ('${A1}','${A2}','${CARRIED}') ORDER BY created_at, id LIMIT 1")"
    [ -z "${unread}" ] || { call POST "/v1/jobs/${unread}/cancel" && echo "${unread}" >> "${WORK}/cancelled.ids"; }
    if [ "$1" -le 4 ]; then until_true 60 "a job ends by itself between two pages" grown "$(ended_of_themselves)"; fi
}
BETWEEN=meanwhile
walk "${MINE}" 7 "${WORK}/walk.jobs"
BETWEEN=true
ids "${WORK}/walk.jobs" > "${WORK}/walk.ids"
note "${NPAGES} pages; $(wc -l < "${WORK}/walk.ids") jobs met; made meanwhile $(wc -l < "${WORK}/during.ids"); cancelled meanwhile $(wc -l < "${WORK}/cancelled.ids"); ended by themselves meanwhile $(($(ended_of_themselves) - ENDED_BEFORE))"
must equal "jobs ended by themselves while the walk went on" "$([ "$(ended_of_themselves)" -gt "${ENDED_BEFORE}" ] && echo yes)" yes
equal "1: no job was met twice" "$(twice "${WORK}/walk.ids" | head)" ""
equal "1: every job there was as the walk began was met" "$(lacking "${WORK}/before.ids" "${WORK}/walk.ids" | head)" ""
equal "2: created_at never grows down the list" "$(grows "${WORK}/walk.jobs")" 0
equal "3: no job of the other key was met" "$(both "${WORK}/walk.ids" "${WORK}/o.ids" | head)" ""
equal "4: no job asked for after the first page was met" "$(both "${WORK}/walk.ids" "${WORK}/during.ids" | head)" ""
equal "5: every job cancelled meanwhile kept its one place" "$(lacking "${WORK}/cancelled.ids" "${WORK}/walk.ids" | head)" ""
equal "1: the nine of one moment were each met" "$(lacking "${WORK}/tied.ids" "${WORK}/walk.ids" | head)" ""
equal "6: every page but the last holds seven" "$(head -n -1 "${WORK}/walk.jobs.sizes" | grep -vc '^7$')" 0
cat "${WORK}/during.ids" >> "${WORK}/k.ids"

# --- the bounds -----------------------------------------------------------

echo "==> limit at and past its bounds"
call GET "/v1/jobs"
check "6: 50 a page unless said" '(.jobs | length) == 50 and .next_cursor != null'
call GET "/v1/jobs?limit=1"
check "6: limit 1 gives one" '(.jobs | length) == 1 and .next_cursor != null'
walk "${MINE}" 200 "${WORK}/two.jobs"
equal "6: limit 200 gives 200 and the rest" "$(paste -sd' ' "${WORK}/two.jobs.sizes")" "200 $(($(wc -l < "${WORK}/k.ids") - 200))"
ids "${WORK}/two.jobs" > "${WORK}/two.ids"
equal "4: a walk from the start shows the jobs made meanwhile, and every other" \
    "$(lacking "${WORK}/k.ids" "${WORK}/two.ids" | head)$(lacking "${WORK}/two.ids" "${WORK}/k.ids" | head)$(twice "${WORK}/two.ids" | head)" ""
for bad in 0 201 -1 abc 1.5 '' 4294967296 99999999999999999999; do
    call GET "/v1/jobs?limit=${bad}"
    if [ "${STATUS}" = 422 ] && [ -n "$(value '.code // empty')" ] && grep -qi 'application/problem+json' <<< "${HEADERS}"; then
        pass "6: limit '${bad}' is refused with $(value .code)"
    else fail "6: limit '${bad}' is refused" "HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"; fi
done

echo "==> cursors: broken ones, another key's"
for bad in abc 1 _ 12_job '' "-1_${A1}" "99999999999999999999_${A1}" "9223372036854775807_${A1}" "${CG}x" "${CG}_1"; do
    call GET "/v1/jobs?cursor=${bad}"
    if [ "${STATUS}" = 422 ] && [ -n "$(value '.code // empty')" ] && grep -qi 'application/problem+json' <<< "${HEADERS}"; then
        pass "8: cursor '${bad}' is refused with $(value .code)"
    else fail "8: cursor '${bad}' is refused" "HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"; fi
done
call GET "/v1/jobs?limit=3" '' "${OTHER}"
CO="$(value '.next_cursor // empty')"
walk "${MINE}" 200 "${WORK}/foreign.jobs" "${CO}"
ids "${WORK}/foreign.jobs" > "${WORK}/foreign.ids"
equal "9: the other key's cursor shows me nothing of its list" "$(both "${WORK}/foreign.ids" "${WORK}/o.ids" | head)$(lacking "${WORK}/foreign.ids" "${WORK}/k.ids" | head)" ""
call GET "/v1/jobs?cursor=${CG}" '' "${OTHER}"
equal "9: mine shows it none of my jobs" "$(value '.jobs[].id' | grep -cxF -f "${WORK}/k.ids")" 0
call GET "/v1/jobs?cursor=${CG}"
equal "10: the cursor of the purged job still holds after all that came" "$(value '[.jobs[].id] | join(" ")')" "${A2} ${A1}"

# --- at rest: the list against each job, its times, and the command --------

echo "==> what is still open is cancelled"
running=()
for id in $(sql "SELECT id FROM jobs WHERE state IN ('queued','running','paused') AND id NOT IN ('${A1}','${A2}','${CARRIED}')"); do
    owner="${MINE}"
    if grep -qxF "${id}" "${WORK}/o.ids"; then owner="${OTHER}"; fi
    curl --silent --output /dev/null --max-time 90 --request POST --header "Authorization: Bearer ${owner}" "${BASE}/v1/jobs/${id}/cancel" &
    running+=($!)
    if [ "${#running[@]}" -ge 16 ]; then wait "${running[@]}"; running=(); fi
done
[ "${#running[@]}" = 0 ] || wait "${running[@]}"
rest() { [ "$(sql "SELECT count(*) FROM jobs WHERE finished_at IS NULL")" = 0 ]; }
must until_true 240 "every job has ended" rest
delivered() {
    call GET "/v1/jobs/${A1}"
    [ "$(value '[.webhook.deliveries[] | select(.state == "delivered")] | length')" -ge 1 ]
}
until_true 60 "the webhook of the held job was delivered" delivered

walk "${MINE}" 200 "${WORK}/mine.jobs"
walk "${OTHER}" 200 "${WORK}/theirs.jobs"
ids "${WORK}/mine.jobs" > "${WORK}/mine.ids"
ids "${WORK}/theirs.jobs" > "${WORK}/theirs.ids"
equal "1: my list at rest is my jobs, each once" \
    "$(lacking "${WORK}/k.ids" "${WORK}/mine.ids" | head)$(lacking "${WORK}/mine.ids" "${WORK}/k.ids" | head)$(twice "${WORK}/mine.ids" | head)" ""
equal "3: and the other's is its own" \
    "$(lacking "${WORK}/o.ids" "${WORK}/theirs.ids" | head)$(lacking "${WORK}/theirs.ids" "${WORK}/o.ids" | head)$(twice "${WORK}/theirs.ids" | head)" ""
equal "2: created_at never grows down mine" "$(grows "${WORK}/mine.jobs")" 0
equal "2: nor down the other's" "$(grows "${WORK}/theirs.jobs")" 0
note "states of mine: $(jq -r .state "${WORK}/mine.jobs" | sort | uniq -c | tr '\n' ' ')"

N="$(wc -l < "${WORK}/theirs.ids")"
call GET "/v1/jobs?limit=${N}" '' "${OTHER}"
check "7: a page that holds the last job names no next one" "(.jobs | length) == ${N} and .next_cursor == null"
walk "${OTHER}" $((N - 1)) "${WORK}/edge.jobs"
equal "7: one short of all, and the last page holds one" "$(paste -sd' ' "${WORK}/edge.jobs.sizes")" "$((N - 1)) 1"

cat "${WORK}/mine.jobs" "${WORK}/theirs.jobs" > "${WORK}/all.jobs"
equal "13: every time is a time, in its order" "$(bad_times "${WORK}/all.jobs" | head)" ""
times="$(jq -r '[.created_at, .started_at, .finished_at, .deadline][] | select(. != null)' "${WORK}/all.jobs")"
equal "13: and date(1) reads each" "$(date --utc --file - +%s <<< "${times}" 2> /dev/null | wc -l)" "$(wc -l <<< "${times}")"
jq -r .created_at "${WORK}/mine.jobs" | head -n 3 | sed 's/^/     created_at: /'

echo "==> the 201 and the list say the same moment"
tied="$(jq -R . "${WORK}/tied.ids" | jq -sc .)"
equal "13: created_at of the 201 is that of the list" "$(jq -rn --slurpfile posted "${WORK}/posted.jsonl" --slurpfile listed "${WORK}/all.jobs" --argjson tied "${tied}" '
    ($listed | map({(.id): .created_at}) | add) as $l
    | [$posted[] | select(.id as $i | ($tied | index($i)) == null) | select($l[.id] != null and $l[.id] != .created_at) | "\(.id): 201 \(.created_at), list \($l[.id])"] | .[:5][]')" ""

echo "==> each job as it is listed and as it is read"
differ=''
while read -r line; do
    id="$(jq -r .id <<< "${line}")"
    owner="${MINE}"
    if grep -qxF "${id}" "${WORK}/theirs.ids"; then owner="${OTHER}"; fi
    call GET "/v1/jobs/${id}" '' "${owner}"
    if ! jq -en --argjson a "${line}" --argjson b "${BODY:-null}" '$a == ($b | if .webhook then .webhook.deliveries = [] else . end)' > /dev/null; then
        differ+="list: ${line}"$'\n'"read: ${BODY}"$'\n'
        break
    fi
done < "${WORK}/all.jobs"
equal "12: every job is listed as it is read" "${differ}" ""
call GET "/v1/jobs/${A1}"
check "12: the held job's read shows a delivery" '(.webhook.deliveries | length) >= 1'
equal "12: its entry in the list shows none" "$(jq -c "select(.id == \"${A1}\") | .webhook.deliveries" "${WORK}/mine.jobs")" "[]"

echo "==> kage job list"
# cli_walk <file> <limit> [--key id]: every page of the command, as JSON
cli_walk() {
    local file="$1" limit="$2" cursor='' out n=0
    shift 2
    : > "${file}"
    while :; do
        out="$(cli job list --json --limit "${limit}" "$@" ${cursor:+--cursor "${cursor}"})" || { fail "15: the command answers" "${out}"; return 1; }
        jq -c '.jobs[]' <<< "${out}" >> "${file}"
        cursor="$(jq -r '.next_cursor // empty' <<< "${out}")"
        n=$((n + 1))
        [ -n "${cursor}" ] && [ "${n}" -lt 100 ] || break
    done
}
cli_walk "${WORK}/cli-k.jobs" 37 --key "${KID}"
cli_walk "${WORK}/cli-o.jobs" 200 --key "${OID}"
cli_walk "${WORK}/cli-all.jobs" 200
ids "${WORK}/cli-k.jobs" > "${WORK}/cli-k.ids"
ids "${WORK}/cli-o.jobs" > "${WORK}/cli-o.ids"
ids "${WORK}/cli-all.jobs" > "${WORK}/cli-all.ids"
equal "15: the command's list of my key is the API's, in its order" "$(diff "${WORK}/mine.ids" "${WORK}/cli-k.ids" | head)" ""
equal "15: and of the other key" "$(diff "${WORK}/theirs.ids" "${WORK}/cli-o.ids" | head)" ""
sort "${WORK}/mine.ids" "${WORK}/theirs.ids" > "${WORK}/union.ids"
equal "15: without --key every key's jobs, each once" "$(diff "${WORK}/union.ids" <(sort "${WORK}/cli-all.ids") | head)" ""
equal "15: newest first" "$(grows "${WORK}/cli-all.jobs")" 0
# what the command shows of a job, against what the API shows
SHOWN='{id, type, origin, state, items, cancel_requested, paused, error, created_at, started_at, finished_at, deadline}'
equal "15: each says of a job what the API says" \
    "$(diff <(jq -cS "${SHOWN}" "${WORK}/mine.jobs") <(jq -cS "${SHOWN}" "${WORK}/cli-k.jobs") | head -n 8)" ""
equal "15: each job of the command names my key" "$(jq -r .key_id "${WORK}/cli-k.jobs" | sort -u)" "${KID}"

table="$(cli job list --key "${KID}" --limit 200)"
head -n 4 <<< "${table}" | sed 's/^/     | /'
rows() { grep -E '^[0-9a-f]{8}-[0-9a-f]{4}-' <<< "$1"; }
equal "15: the table holds the first 200, in order" "$(diff <(head -n 200 "${WORK}/mine.ids") <(rows "${table}" | awk '{print $1}') | head)" ""
next="$(sed -n 's/^there are older jobs: add --cursor //p' <<< "${table}")"
equal "15: it names the cursor to go on with" "$([ -n "${next}" ] && echo yes)" yes
rest_table="$(cli job list --key "${KID}" --limit 200 --cursor "${next}")"
equal "15: with it the table holds the rest" "$(diff <(tail -n +201 "${WORK}/mine.ids") <(rows "${rest_table}" | awk '{print $1}') | head)" ""
equal "15: and names no further one" "$(grep -c 'older jobs' <<< "${rest_table}")" 0
table_times="$( (rows "${table}"; rows "${rest_table}") | grep -oE '^[0-9a-f-]{36}|[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}' | awk 'length($0) == 36 {id=$0; n=0; next} {n++; if (n==1) print id" "$0}')"
equal "13: the table's CREATED is the API's moment" \
    "$(diff <(jq -r '"\(.id) \(.created_at[0:10]) \(.created_at[11:16])"' "${WORK}/mine.jobs") <(echo "${table_times}") | head -n 8)" ""
equal "15: no address of a page or a webhook, table and JSON" \
    "$( (echo "${table}"; echo "${rest_table}"; cat "${WORK}/cli-all.jobs") | grep -cE 'https?://|\.test|/page/')" 0
# the documents say nothing of these: told, not judged
for args in '--limit 0' '--limit 201' '--cursor nonsense'; do
    # shellcheck disable=SC2086
    said="$(cli job list ${args} 2>&1)"
    note "kage job list ${args}: exit $?: $(head -c 200 <<< "${said}" | tr '\n' ' ')"
done

echo "==> what the sites saw"
seen="$(served try-a.test | grep -E ' (GET|POST) ')"
equal "16: no page of the small site was asked for twice" "$(awk '{print $3}' <<< "${seen}" | sort | uniq -d | head)" ""
equal "16: nor any robots.txt" "$(grep -c robots.txt <<< "${seen}")$(pages_seen | grep -c robots.txt)" "00"
equal "16: the three held or quick pages once each" "$(asked /quick) $(asked /held) $(asked /long)" "1 1 1"

BOOKS_ONLY="AND j.api_key_id = '${KID}'"
books
finish
