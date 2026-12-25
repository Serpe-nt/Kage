#!/usr/bin/env bash
# try: a crawl of a 12-page site with one very long link: 1500, 2600, 6000, 30000 characters, and none
# limit: 40m
#
# Each length has a site of its own. A page in the middle of the site has the
# long link between two plain ones; its address is random letters and digits
# from a printed seed, so that no index can shorten it. Also one address of
# 6000 characters to /v1/fetch and to a batch. The numbers in the checks are
# the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

SEED="${SEED:-$(($(date +%s) % 1000000))}"
note "seed ${SEED}"

up || exit 3
add_rules <<'Y'
  page-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-c.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-d.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-e.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  page-f.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

# random_chars <seed> <n>: letters and digits.
random_chars() {
    awk -v seed="$1" -v n="$2" 'BEGIN { srand(seed)
        c = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
        for (i = 0; i < n; i++) printf "%s", substr(c, 1 + int(rand() * 62), 1) }'
}
# words <seed> <n>: n made-up words, so that no two pages say the same.
words() {
    awk -v seed="$1" -v n="$2" 'BEGIN { srand(seed)
        for (i = 0; i < n; i++) {
            len = 3 + int(rand() * 6); w = ""
            for (j = 0; j < len; j++) w = w substr("abcdefghijklmnopqrstuvwxyz", 1 + int(rand() * 26), 1)
            printf "%s%s", (i ? " " : ""), w } }'
}
# put <path> <number> [href ...]: a page with words of its own and these links.
put() {
    local path="$1" n=$((SEED + $2 * 20)) body href i=3
    shift 2
    body="<html><head><title>$(words "${n}" 3)</title></head><body><h1>$(words $((n + 1)) 4)</h1><p>$(words $((n + 2)) 45).</p>"
    for href in "$@"; do
        body+="<p><a href=\"${href}\">$(words $((n + i)) 3)</a></p>"
        i=$((i + 1))
    done
    body+="</body></html>"
    page "$(jq --null-input --compact-output --arg path "${path}" --arg body "${body}" '{path: $path, body: $body}')" || exit 3
}
# long_path <site's address> <path's start> <length of the whole address> <seed>
long_path() { echo "$2$(random_chars "$4" $(($3 - ${#1} - ${#2})))"; }

declare -A HOST=([0]=page-a.test [1500]=page-b.test [2600]=page-c.test [6000]=page-d.test [30000]=page-e.test)
declare -A LONG
LENGTHS=(0 1500 2600 6000 30000)
NORMAL=('' p01 p02 p03 p04 p05 p06 p07 p08 p09 p10 p11) # the 12 pages; '' is the seed

# site <length> <number>: the 12 pages under /s<length>/, and the long one.
site() {
    local b="/s$1" k=$(($2 * 100)) long=''
    if [ "$1" -gt 0 ]; then
        long="$(long_path "http://${HOST[$1]}:8091" "${b}/" "$1" $((SEED + $1)))"
        put "${long}" $((k + 50))
    fi
    LONG[$1]="${long}"
    put "${b}/" $((k + 0)) "${b}/p01" "${b}/p02" "${b}/p03" "${b}/p04" "${b}/p05"
    put "${b}/p01" $((k + 1)) "${b}/p06" "${b}/p07"
    put "${b}/p02" $((k + 2)) "${b}/p08"
    put "${b}/p03" $((k + 3)) "${b}/p09" ${long:+"${long}"} "${b}/p10"
    put "${b}/p04" $((k + 4)) "${b}/p11"
    local n
    for n in 05 06 07 08 09 10 11; do put "${b}/p${n}" $((k + 10#${n})); done
}

# counts <length> <log>: how often each of the 12 pages was asked for.
counts() {
    local one out=''
    for one in "${NORMAL[@]}"; do out+="$(asked "/s$1/${one}" "$2") "; done
    echo "${out% }"
}
ONCE='1 1 1 1 1 1 1 1 1 1 1 1'

echo "==> one address of 6000 characters: /v1/fetch at level 0 and 2, and a batch"
LONG_HOST=http://page-f.test:8091
F0="$(long_path "${LONG_HOST}" /f0/ 6000 $((SEED + 1)))"
F2="$(long_path "${LONG_HOST}" /f2/ 6000 $((SEED + 2)))"
FB="$(long_path "${LONG_HOST}" /fb/ 6000 $((SEED + 3)))"
put "${F0}" 900
put "${F2}" 901
put "${FB}" 902
note "lengths of the addresses: $((${#LONG_HOST} + ${#F0})) $((${#LONG_HOST} + ${#F2})) $((${#LONG_HOST} + ${#FB}))"
for one in "0 ${F0}" "2 ${F2}"; do
    level="${one%% *}" path="${one#* }"
    fetch "${LONG_HOST}${path}" "${level}"
    note "level ${level}: HTTP ${STATUS} after ${TOOK} s, outcome $(value .outcome), code $(value .code), length of final_url $(value '.final_url // "" | length')"
    expect 200 "8. level ${level}: the fetch of 6000 characters is answered"
    check "8. level ${level}: with the page" '.outcome == "ok"'
    equal "8. level ${level}: the site was asked for it once" "$(asked "${path}")" 1
done
job "{\"type\":\"batch\",\"urls\":[\"${LONG_HOST}${FB}\"],\"defaults\":{\"level\":2}}"
expect 201 "9. a batch with an address of 6000 characters is accepted"
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 180
    note "batch ${JOB}: $(jq --compact-output '{state, error, items}' <<< "${BODY}")"
    check "9. the batch succeeded with its item" '.state == "succeeded" and .items.succeeded == 1'
    equal "9. the site was asked for it once" "$(asked "${FB}")" 1
fi

over() { case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac; return 1; }
gave_back() { klog kage | grep --fixed-strings "$1" | grep --count --fixed-strings 'a job could not be worked'; }
warnings() {
    klog kage | jq --raw-input --raw-output 'fromjson? | select(.level == "WARN" or .level == "ERROR")
        | "\(.level) \(.target) \(.fields.message) job=\(.fields.job // "-") error=\(.fields.error // "-")"'
}
# waited <id> <seconds>: until the crawl is over, or the server has given it
# back three times, or the time is up. Leaves the job in BODY.
waited() {
    local end=$((SECONDS + $2))
    while :; do
        call GET "/v1/jobs/$1"
        if over; then return 0; fi
        if [ "$(gave_back "$1")" -ge 3 ] || [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 5
    done
}
# shown <id> <length>: everything a judge needs of one crawl.
shown() {
    local id="$1"
    call GET "/v1/jobs/${id}"
    note "job: $(jq --compact-output '{state, error, paused, items, crawl: (.crawl | {ended, discovered, waiting, fetching, fetched, failed, skipped, pages, duplicates, near_duplicates, depth_reached, reached})}' <<< "${BODY}")"
    note "row (state | lost_leases | paused_reason | cancel_requested | error):"
    sql "SELECT state, lost_leases, paused_reason, cancel_requested, left(error, 200) FROM jobs WHERE id = '${id}'" | sed 's/^/       /'
    note "attempts of the job: $(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${id}'")"
    note "frontier (state | skip_reason | link | rows):"
    sql "SELECT state, skip_reason, CASE WHEN length(url) > 1000 THEN 'long' ELSE 'plain' END AS link, count(*) FROM crawl_frontier WHERE job_id = '${id}' GROUP BY 1, 2, 3 ORDER BY 1, 2, 3" | sed 's/^/       /'
    call GET "/v1/jobs/${id}/items?limit=200"
    note "items by state: $(jq --compact-output '[.items[].state] | group_by(.) | map({(.[0]): length}) | add' <<< "${BODY}")"
    jq --raw-output '.items[] | "\(.seq) \(.state) outcome=\(.outcome) error=\(.error) length=\(.url // "" | length) \(.url // "" | .[0:60])"' <<< "${BODY}" | sed 's/^/       /'
}

number=0
for length in "${LENGTHS[@]}"; do
    number=$((number + 1)) # also the sentence of the notes: 1 to 5
    host="${HOST[${length}]}"
    echo "==> sentence ${number}: ${host}, a long link of ${length} characters (0: none)"
    site "${length}" "${number}"
    long="${LONG[${length}]}"
    [ -z "${long}" ] || note "the long address has $((${#host} + 12 + ${#long})) characters"
    before="$(warnings | wc -l)"
    job "{\"type\":\"crawl\",\"seeds\":[\"http://${host}:8091/s${length}/\"],\"max_pages\":40,\"max_depth\":4,\"defaults\":{\"level\":2}}"
    expect 201 "${number}. the crawl of ${length} is accepted"
    [ -n "${JOB}" ] || continue
    id="${JOB}"
    begun="${SECONDS}"
    note "crawl ${id}"
    if waited "${id}" 300; then
        pass "7. crawl of ${length}: it ended by itself after $((SECONDS - begun)) s, as $(value .state)"
    else
        fail "7. crawl of ${length}: it ends by itself" "after $((SECONDS - begun)) s it is $(value .state), paused $(value '.paused | tojson'), given back $(gave_back "${id}") times"
    fi
    shown "${id}" "${length}"
    call GET "/v1/jobs/${id}"
    if [ "$(value .state)" = failed ]; then
        check "7. crawl of ${length}: a crawl that could not go on says so and why" '.crawl.ended == "failed" and .error != null'
    fi
    log="$(pages_seen)"
    got="$(counts "${length}" "${log}")"
    note "asked, seed then p01 to p11: ${got}"
    equal "6. crawl of ${length}: each of the 12 pages was asked for once" "${got}" "${ONCE}"
    call GET "/v1/jobs/${id}"
    check "${number}. crawl of ${length}: succeeded and completed, nothing failed" '.state == "succeeded" and .crawl.ended == "completed" and .crawl.failed == 0'
    case "${length}" in
    0)
        check "1. without a long link: 12 pages and 12 items" '.crawl.pages == 12 and .items.total == 12 and .items.succeeded == 12'
        ;;
    30000)
        check "5. the link of 30000 is skipped as invalid_url and costs no page" '.crawl.skipped.invalid_url == 1 and .crawl.pages == 12 and .items.total == 12'
        equal "5. no request was made for an address over 8192 bytes" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${id}' AND length(url) > 8192")" 0
        ;;
    *)
        check "${number}. the link of ${length} is a page: 13 pages, 13 items succeeded" '.crawl.pages == 13 and .items.total == 13 and .items.succeeded == 13'
        equal "${number}. the page of ${length} was asked for once" "$(asked "${long}" "${log}")" 1
        ;;
    esac
    note "warnings and errors of the server since this crawl began (count, line):"
    warnings | tail -n "+$((before + 1))" | cut -c 1-300 | sort | uniq --count | head -n 30 | sed 's/^/       /'

    call GET "/v1/jobs/${id}"
    if ! over; then
        call POST "/v1/jobs/${id}/cancel"
        note "cancel: HTTP ${STATUS} state $(value .state)"
        cancelled_at="${SECONDS}"
        end=$((SECONDS + 90))
        while call GET "/v1/jobs/${id}" && ! over && [ "${SECONDS}" -lt "${end}" ]; do sleep 3; done
        if over; then
            pass "10. crawl of ${length}: a cancel ends it ($(value .state) after $((SECONDS - cancelled_at)) s)"
        else
            fail "10. crawl of ${length}: a cancel ends it" "90 s after the cancel it is $(value .state), cancel_requested $(value .cancel_requested)"
        fi
        shown "${id}" "${length}"
        note "asked after the cancel: $(counts "${length}" "$(pages_seen)")"
    fi
done

echo "==> at the end: was a page asked for again later?"
log="$(pages_seen)"
for length in "${LENGTHS[@]}"; do
    got="$(counts "${length}" "${log}")"
    again=0
    for one in ${got}; do [ "${one}" -le 1 ] || again=1; done
    note "crawl of ${length}: ${got}; the long page: $([ -n "${LONG[${length}]:-}" ] && asked "${LONG[${length}]}" "${log}" || echo -)"
    equal "6. crawl of ${length}: no page was asked for twice, to the end of the try" "${again}" 0
done
finish
