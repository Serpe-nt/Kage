#!/usr/bin/env bash
# try: retention: what is old goes from the tables and the disk, what is open, young or shared stays
# limit: 15m
#
# Results are kept 2 days, finished jobs 1 day, and the sweeps run every 2 s.
# Nothing waits a day: the rows of one thing are moved into the past. In the
# world: T, a page fetched at level 0; J, a batch (one of its pages has T's
# bytes); F, a flow with captures; S1, a fetch that fills the cache; S2, a hit
# of it; S3, a fetch; O, a batch that is still open. First J, F, S3 and T get 36
# hours old and O 72; then S1 gets 72 and S3 72. The numbers of the checks are
# the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up KAGE__ARTIFACTS__RETENTION_DAYS=2 KAGE__JOBS__RETENTION_DAYS=1 KAGE__ARTIFACTS__SWEEP_INTERVAL=2s || exit 3

work="$(mktemp --directory)"
files="$(docker volume inspect "qa-${WORLD}_artifacts" --format '{{.Mountpoint}}')" || { _bench "no artifacts volume"; exit 3; }
handed="$(docker volume inspect "qa-${WORLD}_sidecar-files" --format '{{.Mountpoint}}')" || { _bench "no volume for the sidecars' files"; exit 3; }

# --- helpers ----------------------------------------------------------------

a_page() { # <path> <delay ms>
    page "$(jq --compact-output --null-input --arg path "$1" --argjson delay "${2:-0}" \
        --arg body "<!doctype html><title>Page $1</title><h1>Page $1</h1><p>The shop on the corner sells bread, milk and fruit every morning of the week.</p><p>Its owner opens the door early and closes it when the last neighbour has left.</p><p>This is the page called $1 and nothing else.</p>" \
        '{path: $path, body: $body, delay_ms: $delay}')"
}
quoted() { grep . | sed "s/.*/'&'/" | paste -sd, -; }
count() { sql "SELECT count(*) FROM $1"; }
# The files of the artifacts directory, by the hash they are named after.
on_disk() { sudo find "${files}" -type f -printf '%f\n' | sed 's/\.gz$//' | sort -u; }
in_db() { sql "SELECT DISTINCT content_hash FROM artifacts" | grep . | sort -u; }
# How many of these hashes (one a line) have a file.
present() { comm -12 <(on_disk) <(grep . <<< "$1" | sort -u) | wc -l | tr -d ' '; }
# The hashes these requests (quoted ids) name and no other row does.
only_theirs() {
    sql "SELECT DISTINCT content_hash FROM artifacts a WHERE a.request_id IN ($1) AND NOT EXISTS (
         SELECT 1 FROM artifacts b WHERE b.content_hash = a.content_hash AND (b.request_id IS NULL OR b.request_id NOT IN ($1)))"
}
handles_of() { sql "SELECT 'art_' || replace(id::text, '-', '') FROM artifacts WHERE request_id IN ($1)"; }
# The rows of requests, results, attempts and artifacts of these requests.
rows_of() {
    echo "requests $(count "requests WHERE id IN ($1)"), results $(count "results WHERE request_id IN ($1)"), attempts $(count "attempts WHERE request_id IN ($1)"), artifacts $(count "artifacts WHERE request_id IN ($1)")"
}
NO_ROWS="requests 0, results 0, attempts 0, artifacts 0"

back() { echo "$1 = $1 - interval '$2 hours'"; }
age_artifacts() { echo "UPDATE artifacts SET $(back created_at "$2"), $(back expires_at "$2") WHERE request_id IN ($1)"; }
# age_request <id> <hours>: one fetch, with its artifacts.
age_request() {
    sql "UPDATE requests SET $(back created_at "$2"), $(back finished_at "$2") WHERE id = '$1'; $(age_artifacts "'$1'" "$2")" > /dev/null
}
# age_job <id> <hours>: a job, its requests and their artifacts.
age_job() {
    sql "UPDATE jobs SET $(back created_at "$2"), $(back started_at "$2"), $(back finished_at "$2") WHERE id = '$1';
         UPDATE requests SET $(back created_at "$2"), $(back finished_at "$2") WHERE job_id = '$1';
         $(age_artifacts "SELECT id FROM requests WHERE job_id = '$1'" "$2")" > /dev/null
}
job_gone() { [ "$(count "jobs WHERE id = '$1'")" = 0 ]; }
request_gone() { [ "$(count "requests WHERE id = '$1'")" = 0 ]; }

# readable <request id> <what>: the result is there, and every artifact of it
# comes with the bytes its row's hash says.
readable() {
    local handle answer want got wrong="" ids
    call GET "/v1/results/$1"
    ids="$(value '.artifacts[]?')"
    if [ "${STATUS}" != 200 ] || [ -z "${ids}" ]; then fail "$2" "GET /v1/results/$1: HTTP ${STATUS} ${BODY}"; return 0; fi
    for handle in ${ids}; do
        answer="$(curl --silent --max-time 30 --output "${work}/body" --write-out '%{http_code} %{content_type}' \
            --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${handle}")"
        want="$(sql "SELECT content_hash FROM artifacts WHERE id = '${handle#art_}'")"
        got="$(sha256sum "${work}/body" | cut -d ' ' -f 1)"
        note "  ${handle}: HTTP ${answer}, $(stat --format %s "${work}/body") bytes"
        if [ "${answer%% *}" != 200 ] || [ "${got}" != "${want}" ]; then
            wrong+="${handle}: HTTP ${answer}, hash ${got}, the row says ${want}"$'\n'
        fi
        rm -f "${work}/body"
    done
    if [ -z "${wrong}" ]; then pass "$2"; else fail "$2" "${wrong}"; fi
}
# results_gone <what> <request ids>: each is 404 result_not_found.
results_gone() {
    local id wrong=""
    for id in $2; do
        call GET "/v1/results/${id}"
        if [ "${STATUS}" != 404 ] || [ "$(value .code)" != result_not_found ]; then wrong+="${id}: HTTP ${STATUS} ${BODY:0:300}"$'\n'; fi
    done
    if [ -n "$2" ] && [ -z "${wrong}" ]; then pass "$1"; else fail "$1" "${wrong:-no id was asked}"; fi
}
# artifacts_gone <what> <handles>: each is 404 artifact_not_found.
artifacts_gone() {
    local handle wrong=""
    for handle in $2; do
        call GET "/v1/artifacts/${handle}"
        if [ "${STATUS}" != 404 ] || [ "$(value .code)" != artifact_not_found ]; then wrong+="${handle}: HTTP ${STATUS}"$'\n'; fi
    done
    if [ -n "$2" ] && [ -z "${wrong}" ]; then pass "$1"; else fail "$1" "${wrong:-no handle was asked}"; fi
}
of_a_fetch() { # <name>: of the last answer, a fetch that must be ok
    must equal "the fetch $1 ended ok" "${STATUS} $(value .outcome)" "200 ok"
}

# --- the world's content -----------------------------------------------------

for path in /062-twin /062-solo /062-single /062-job /062-flow /062-open-quick; do a_page "${path}" || exit 3; done
a_page /062-open-slow 120000 || exit 3

fetch http://page-d.test:8091/062-twin 0 '"include":["raw"]'
of_a_fetch T
T="$(value .id)"

fetch http://page-a.test:8091/062-solo 2 '"include":["dom","screenshot"],"cache_ttl_s":3600'
of_a_fetch S1
S1="$(value .id)"
fetch http://page-a.test:8091/062-solo 2 '"include":["dom","screenshot"],"cache_ttl_s":3600'
of_a_fetch S2
S2="$(value .id)"
must check "12: the same request within its cache lifetime is answered from the cache" '.cached == true'
equal "12: and the site was asked once" "$(asked /062-solo)" 1
readable "${S2}" "12: what the hit names can be read"
call GET "/v1/results/${S2}"
shot="$(value '.artifacts.screenshot // empty')"
shot_type="$(curl --silent --max-time 30 --output /dev/null --write-out '%{content_type}' --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${shot}")"
equal "13: the screenshot is served as an image (got '${shot_type}')" "${shot_type%%/*}" image

fetch http://page-b.test:8091/062-single 2 '"include":["dom","screenshot"]'
of_a_fetch S3
S3="$(value .id)"

job '{"type":"batch","items":[{"url":"http://page-d.test:8091/062-twin","level":0,"include":["raw"]},{"url":"http://page-d.test:8091/062-job","level":2,"include":["dom","screenshot"]}]}'
J="${JOB}"
job_end "${J}" 240
must equal "the batch J succeeded" "$(value .state)" succeeded

job '{"type":"flow","level":2,"actions":[{"action":"goto","url":"http://page-e.test:8091/062-flow"},{"action":"screenshot"},{"action":"extract","include":["dom"]}]}'
F="${JOB}"
job_end "${F}" 240
must equal "the flow F succeeded" "$(value .state)" succeeded
call GET "/v1/jobs/${F}/items"
note "F's items: $(value '[.items[] | {seq, step, state, request_id, artifacts: (.result.artifacts // {} | keys)}] | tostring')"

job '{"type":"batch","items":[{"url":"http://page-c.test:8091/062-open-quick","level":0,"include":["raw"]},{"url":"http://page-c.test:8091/062-open-slow","level":0,"include":["raw"],"timeout_ms":200000}]}'
O="${JOB}"
open_first() { [ "$(sql "SELECT items_succeeded FROM jobs WHERE id = '${O}'")" -ge 1 ]; }
must until_true 90 "the first page of the open batch O is done" open_first
O1="$(sql "SELECT request_id FROM job_items WHERE job_id = '${O}' AND state = 'succeeded' ORDER BY seq LIMIT 1")"

# --- what there is before anything is old -----------------------------------

J_ids="$(sql "SELECT id FROM requests WHERE job_id = '${J}'")"
F_ids="$(sql "SELECT id FROM requests WHERE job_id = '${F}'")"
jobs_q="$(printf '%s\n%s\n' "${J_ids}" "${F_ids}" | quoted)"
jobs_arts="$(handles_of "${jobs_q}")"
F_arts="$(handles_of "$(quoted <<< "${F_ids}")")"
J_arts="$(handles_of "$(quoted <<< "${J_ids}")")"
jobs_only="$(only_theirs "${jobs_q}")"
twin_T="$(sql "SELECT content_hash FROM artifacts WHERE request_id = '${T}' AND kind = 'raw_body'")"
twin_shared="$(count "artifacts WHERE content_hash = '${twin_T}' AND request_id IN (${jobs_q})")"
note "T=${T} S1=${S1} S2=${S2} S3=${S3} J=${J} F=${F} O=${O} O1=${O1}"
note "J's requests: $(echo ${J_ids}); F's: $(echo ${F_ids})"
note "rows of J and F: $(rows_of "${jobs_q}"); hashes only they name: $(grep -c . <<< "${jobs_only}")"
equal "4: the flow's captures are requests of their own with artifacts (2 or more)" \
    "$([ "$(sql "SELECT count(DISTINCT request_id) FROM artifacts WHERE request_id IN ($(quoted <<< "${F_ids}"))")" -ge 2 ] && echo yes)" yes
equal "disk, before: every row has its file, and there is no other file" "$(diff <(on_disk) <(in_db))" ""

# --- first: the jobs are 36 h old (kept 24), the fetches too (kept 48) -------

age_job "${J}" 36
age_job "${F}" 36
age_request "${T}" 36
age_request "${S3}" 36
# The open batch: 72 h, without its artifacts (their own clock is another matter).
sql "UPDATE jobs SET $(back created_at 72), $(back started_at 72) WHERE id = '${O}';
     UPDATE requests SET $(back created_at 72), $(back finished_at 72) WHERE job_id = '${O}'" > /dev/null

must until_true 30 "the sweep took J" job_gone "${J}"
must until_true 30 "the sweep took F" job_gone "${F}"
sleep 10 # five more sweeps, for what has to stay and for the files

equal "1: no row of J or F is left in jobs and job_items" "$(count "jobs WHERE id IN ('${J}','${F}')") $(count "job_items WHERE job_id IN ('${J}','${F}')")" "0 0"
equal "1,4: nor of their requests" "$(rows_of "${jobs_q}")" "${NO_ROWS}"
equal "1: nor a row of their artifacts that only lost its request" "$(count "artifacts WHERE id IN ($(sed 's/^art_//' <<< "${jobs_arts}" | quoted))")" 0
for one in "${J}" "${F}"; do
    call GET "/v1/jobs/${one}"
    problem 404 job_not_found "7: a job that is gone is 404 (${one})"
    call GET "/v1/jobs/${one}/items"
    problem 404 job_not_found "7: and so are its items (${one})"
    call GET "/v1/jobs?limit=200"
    check "7: and it is not in the list (${one})" "[.jobs[].id] | index(\"${one}\") == null"
done
results_gone "5: the results of J are 404 result_not_found" "${J_ids}"
results_gone "4,5: the results of F, its captures among them, are 404 result_not_found" "${F_ids}"
artifacts_gone "6: the artifacts of J are 404 artifact_not_found" "${J_arts}"
artifacts_gone "4,6: the artifacts of F are 404 artifact_not_found" "${F_arts}"

equal "2: the fetches T and S3, 36 h old of 48, have their rows" "$(count "requests WHERE id IN ('${T}','${S3}')")" 2
readable "${S3}" "2: S3 and its artifacts are read"

if [ "${twin_shared}" -ge 1 ]; then
    readable "${T}" "9: T is read though the deleted J named the same bytes"
    equal "9: the file both named is still there" "$(present "${twin_T}")" 1
else
    not_met "9: T and J's page did not store the same bytes"
fi

if [ -n "${jobs_only}" ]; then
    equal "8: the files only the deleted jobs named go with the next sweep (runbooks/api.md, openapi; 2 s apart, 10 s waited): files left" "$(present "${jobs_only}")" 0
    # An hour old and more, as they would be later.
    sudo find "${files}" -type f -exec touch --date '2 hours ago' {} +
    for _ in $(seq 1 30); do [ "$(present "${jobs_only}")" = 0 ] && break; sleep 1; done
    equal "8: they are gone once they are two hours old: files left" "$(present "${jobs_only}")" 0
else
    not_met "8: the jobs named no file of their own"
fi
readable "${T}" "9: T is still read after the sweep of files without a row"

state="$(sql "SELECT state FROM jobs WHERE id = '${O}'")"
if [ "${state}" = running ] || [ "${state}" = queued ] || [ "${state}" = paused ]; then
    equal "3: the open batch, 72 h old, keeps its job, its items and their requests" \
        "$(count "jobs WHERE id = '${O}'") $(count "job_items WHERE job_id = '${O}'") $(count "requests WHERE id = '${O1}'")" "1 2 1"
    readable "${O1}" "3: and its first result is read"
else
    not_met "3: the batch O was ${state} when the sweeps had run"
fi

# --- then: S1 is 72 h old, S3 too; S2, the hit of S1, is young ----------------

S1_arts="$(handles_of "'${S1}'")"
S3_arts="$(handles_of "'${S3}'")"
old_only="$(only_theirs "'${S1}','${S3}'")"
equal "11: before S1 goes, the cache has its one entry" "$(count response_cache)" 1
age_request "${S1}" 72
age_request "${S3}" 36
must until_true 30 "the sweep took S1" request_gone "${S1}"
must until_true 30 "the sweep took S3" request_gone "${S3}"
sleep 10

equal "2: no row of S1 and S3 is left" "$(rows_of "'${S1}','${S3}'")" "${NO_ROWS}"
results_gone "2,5: S1 and S3 are 404 result_not_found" "${S1} ${S3}"
artifacts_gone "2,6: their artifacts are 404 artifact_not_found" "$(echo ${S1_arts} ${S3_arts})"
if [ -n "${old_only}" ]; then
    equal "8: the files only S1 and S3 named are gone: files left" "$(present "${old_only}")" 0
else
    not_met "8: S1 and S3 named no file of their own"
fi
call GET "/v1/results/${S2}"
check "10: the hit S2 is still there and still says cached" '.cached == true and .outcome == "ok"'
readable "${S2}" "10: its artifacts are read after S1 is gone"
equal "11: the cache entry went with S1" "$(count response_cache)" 0
fetch http://page-a.test:8091/062-solo 2 '"include":["dom","screenshot"],"cache_ttl_s":3600'
check "11: the same request is a visit again" '.outcome == "ok" and .cached == false'
equal "11: the site was asked a second time" "$(asked /062-solo)" 2

# --- the open batch ends: it was made 72 h ago and ended now ------------------

job_end "${O}" 240
equal "3: the open batch ends with both pages" "$(value .state)" succeeded
sleep 8
call GET "/v1/jobs/${O}"
expect 200 "1: a job made long ago that ended just now stays"
for one in $(sql "SELECT id FROM requests WHERE job_id = '${O}'"); do
    readable "${one}" "1,3: and its result ${one} is read"
done

# --- the disk, at the end -----------------------------------------------------

sudo find "${files}" -type f -exec touch --date '2 hours ago' {} +
for _ in $(seq 1 30); do [ "$(diff <(on_disk) <(in_db))" = "" ] && break; sleep 1; done
equal "8,9: every row has its file and no other file is left" "$(diff <(on_disk) <(in_db))" ""
equal "14: no file that a sidecar handed over is left" "$(sudo find "${handed}" -type f | wc -l | tr -d ' ')" 0

rm -rf "${work}"
finish
