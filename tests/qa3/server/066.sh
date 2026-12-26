#!/usr/bin/env bash
# try: a crawl cancelled before its sitemaps, at a sitemap under way, put off and second, on the first, a later and the last page, between pages, at a waiting retry, and before a stop or a kill
# limit: 30m
#
# The numbers in the checks are those of "Expected" in agents/066.md. Each
# phase is a crawl of its own on the programmable site; the site's log is the
# witness of what was asked and when. The moment of a cancel inside a slow
# answer is drawn from the seed below (QA3_SEED=n draws it again). Phase A
# (before its sitemaps) runs last: it needs jobs.max_running of 1.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__JOBS__LEASE=8s || exit 3
add_rules <<'Y' > /dev/null
  page-d.test: { pacing: fast, active_hours: ignore, min_dwell: 500ms, breaker_threshold: 1, breaker_pause: 10m }
  page-e.test: { pacing: fast, active_hours: ignore, min_dwell: 500ms, breaker_threshold: 1, breaker_pause: 10m }
Y

port=8091
u() { echo "http://page-$1.test:${port}$2"; }
now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
hook="\"webhook\":{\"url\":\"${HOOKS}/066\",\"secret\":\"${HOOK_SECRET}\"}"
JOBS=()   # "phase id"

# html <host letter> <path> <delay ms> <status> <links ...>
html() {
    local h="$1" path="$2" delay="$3" status="$4" links='' one
    shift 4
    for one in "$@"; do links+="<p><a href=\"${one}\">Read ${one} of site ${h}</a></p>"; done
    page "$(jq -cn --arg host "page-${h}.test" --arg path "${path}" --argjson delay "${delay}" --argjson status "${status}" \
        --arg body "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>${h} ${path}</title></head><body><h1>Page ${path}</h1><p>This is ${path} of site ${h}. The ferry left the harbour of ${path} before noon, and ${h} stayed on the pier with a letter about ${path}.</p>${links}</body></html>" \
        '{host:$host, path:$path, delay_ms:$delay, status:$status, body:$body}')"
}
# xml <host letter> <path> <delay ms> <urlset|sitemapindex> <paths ...>
xml() {
    local h="$1" path="$2" delay="$3" kind="$4" inner='' one tag=url
    shift 4
    if [ "${kind}" = sitemapindex ]; then tag=sitemap; fi
    for one in "$@"; do inner+="<${tag}><loc>$(u "${h}" "${one}")</loc></${tag}>"; done
    page "$(jq -cn --arg host "page-${h}.test" --arg path "${path}" --argjson delay "${delay}" \
        --arg body "<?xml version=\"1.0\" encoding=\"UTF-8\"?><${kind} xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">${inner}</${kind}>" \
        '{host:$host, path:$path, delay_ms:$delay, headers:{"content-type":"application/xml"}, body:$body}')"
}

# since <host letter>: what that site was asked since the phase began, as
# [{at, path}], without the browser's icon.
since() {
    pages_seen | jq -c --arg h "page-$1.test" --argjson m "${MARK}" \
        '[.[$m:][] | select(.host == $h) | {at, path: (.url | sub("^https?://[^/]+"; ""))} | select(.path | test("favicon") | not)]'
}
was_asked() { [ "$(since "$1" | jq --arg p "$2" '[.[] | select(.path == $p)] | length')" -ge 1 ]; }
begin() {
    PHASE="$1"
    MARK="$(pages_seen | jq length)" BEGAN_AT="$(now)"
    note "==== phase ${PHASE}: $2"
}
# crawl <host letter> <path> <defaults members> [more members]: starts one.
crawl() {
    job "{\"type\":\"crawl\",\"seeds\":[\"$(u "$1" "$2")\"],\"defaults\":{$3},${hook}${4:+,$4}}"
    if [ -z "${JOB}" ]; then fail "${PHASE}: the crawl was accepted" "HTTP ${STATUS} ${BODY}"; return 1; fi
    JOBS+=("${PHASE} ${JOB}")
}
show() { call GET "/v1/jobs/${JOB}"; }
brief() { jq -c '{state, cancel_requested, error, paused, items, crawl: (.crawl | {ended, discovered, waiting, fetching, fetched, failed, pages, sitemaps: [(.sitemaps // [])[] | [(.url | sub("^https?://[^/]+"; "")), .state, .urls]]})}' <<< "${BODY}"; }
is_paused() { show; [ "$(value .state)" = paused ]; }
jitter() { local t="$((RANDOM % 25 / 10)).$((RANDOM % 10))"; note "cancel ${t} s into it"; sleep "${t}"; }

cancel_now() {
    call POST "/v1/jobs/${JOB}/cancel"
    CANCEL_AT="$(now)" CANCEL_S="${SECONDS}"
    note "cancelled at ${CANCEL_AT}: HTTP ${STATUS} $(brief)"
    if [ "${STATUS}" = 200 ] && [ "$(value .cancel_requested)" = true ]; then pass "1 (${PHASE}): the cancel is answered 200 with cancel_requested";
    else fail "1 (${PHASE}): the cancel is answered 200 with cancel_requested" "HTTP ${STATUS} ${BODY}"; fi
}

# ended_within <seconds>: waits for the job's end; leaves JOB's end in BODY.
ended_within() {
    local end=$((SECONDS + $1)) early=''
    while :; do
        show
        case "$(value .state)" in
        succeeded | partial | failed | cancelled)
            pass "2 (${PHASE}): the job ends within $1 s of the cancel (took about $((SECONDS - CANCEL_S)) s)"
            break
            ;;
        esac
        if [ "$(value '.crawl.ended // "null"')" != null ]; then early="$(brief)"; fi
        if [ "${SECONDS}" -ge "${end}" ]; then
            fail "2 (${PHASE}): the job ends within $1 s of the cancel" "$(brief)"
            break
        fi
        sleep 1
    done
    if [ -n "${early}" ]; then fail "3 (${PHASE}): crawl.ended is null until the job has ended" "${early}"; fi
    note "end: $(brief)"
}

# at_end <host letter>: what every phase owes once its job has ended. FINAL is
# the job then, ITEMS its items.
at_end() {
    local h="$1"
    sleep 4 # a window in which anything further would reach the site
    show; FINAL="${BODY}"
    call GET "/v1/jobs/${JOB}/items?limit=100"; ITEMS="${BODY}"
    BODY="${FINAL}"
    local log after
    log="$(since "${h}")"
    note "site: $(jq -c 'map([.at[11:23], .path])' <<< "${log}")"
    note "items: $(jq -c '[.items[] | [.seq, (.url | sub("^https?://[^/]+"; "")), .state, .outcome, .error]]' <<< "${ITEMS}")"
    after="$(jq -c --arg t "${CANCEL_AT}" '[.[] | select(.at > $t)]' <<< "${log}")"
    equal "7 (${PHASE}): the site is asked nothing after the cancel" "${after}" '[]'
    equal "4 (${PHASE}): no sitemap is left waiting" "$(jq '[(.crawl.sitemaps // [])[] | select(.state == "waiting")] | length' <<< "${FINAL}")" 0
    local open
    open="$(sql "SELECT id, url, created_at FROM requests WHERE finished_at IS NULL AND (job_id = '${JOB}' OR url LIKE 'http://page-${h}.test:%')" 2>&1)"
    if [ -z "${open}" ]; then pass "5 (${PHASE}): no request of the crawl is open"; else fail "5 (${PHASE}): no request of the crawl is open" "${open}"; fi
    note "requests: $(sql "SELECT substr(r.url, position('.test' in r.url) + 10), r.outcome, s.reason FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE 'http://page-${h}.test:%' AND r.created_at > now() - interval '3 minutes' ORDER BY r.created_at" | tr '\n' ' ')"
    equal "8 (${PHASE}): items.pending is 0" "$(jq .items.pending <<< "${FINAL}")" 0
    if [ "${2:-}" != killed ]; then
        equal "8 (${PHASE}): crawl.fetching is 0" "$(jq .crawl.fetching <<< "${FINAL}")" 0
    fi
    equal "8 (${PHASE}): crawl.fetched is the number of items read" \
        "$(jq .crawl.fetched <<< "${FINAL}")" "$(jq '[.items[] | select(.state == "succeeded")] | length' <<< "${ITEMS}")"
    local never
    never="$(jq -c --argjson log "$(pages_seen)" '[.items[] | . as $i | select([$log[] | .url | sub("^https?://[^/]+"; "")] | index($i.url | sub("^https?://[^/]+"; "")) | not) | [.url, .state, .error]]' <<< "${ITEMS}")"
    equal "8 (${PHASE}): no item for a page the site was never asked for (S 4910)" "${never}" '[]'
    local before again
    before="$(jq -cS '{state, finished_at, items, crawl}' <<< "${FINAL}")"
    call POST "/v1/jobs/${JOB}/cancel"
    again="$(jq -cS '{state, finished_at, items, crawl}' <<< "${BODY}")"
    if [ "${STATUS}" = 200 ] && [ "${again}" = "${before}" ]; then pass "10 (${PHASE}): a cancel of the ended job answers it as it stands";
    else fail "10 (${PHASE}): a cancel of the ended job answers it as it stands" "HTTP ${STATUS} ${again}"$'\n'"was ${before}"; fi
    BODY="${FINAL}"
}
is_cancelled() {
    equal "2 (${PHASE}): the job is cancelled" "$(jq -r .state <<< "${FINAL}")" cancelled
    equal "3 (${PHASE}): crawl.ended is cancelled" "$(jq -r .crawl.ended <<< "${FINAL}")" cancelled
}
# kept <path> <links>: the page under way is read, its result and links are there.
kept() {
    local item rid
    item="$(jq -c --arg p "$1" '[.items[] | select(.url | endswith($p))][0]' <<< "${ITEMS}")"
    equal "6 (${PHASE}): the page under way is finished and succeeded" "$(jq -r .state <<< "${item}")" succeeded
    equal "6 (${PHASE}): its links are counted on the item" "$(jq -r .crawl.links.found <<< "${item}")" "$2"
    rid="$(jq -r .request_id <<< "${item}")"
    call GET "/v1/results/${rid}"
    equal "6 (${PHASE}): its result is read, 200 and ok" "${STATUS} $(value .outcome)" "200 ok"
}
state_of() { jq -r --arg p "$1" '[.crawl.sitemaps[] | select(.url | endswith($p)) | .state][0] // "not listed"' <<< "${FINAL}"; }

# ===========================================================================
# B: the first sitemap under way (browser)
xml b /sitemap.xml 8000 urlset /b/s1 /b/s2
html b /b/ 0 200 /b/l1
for p in /b/l1 /b/s1 /b/s2; do html b "${p}" 0 200; done
begin B "a cancel while the first sitemap is under way, level 2"
if crawl b /b/ '"level":2' '"use_sitemaps":true'; then
    until_true 90 "${PHASE}: /sitemap.xml is under way" was_asked b /sitemap.xml
    if [ "${HELD}" = true ]; then
        jitter; show; equal "3 (B): crawl.ended is null while it runs" "$(value '.crawl.ended // "null"')" null
        cancel_now; ended_within 45; at_end b; is_cancelled
        equal "7 (B): the site was asked for the sitemap alone, once" "$(since b | jq -c 'map(.path)')" '["/sitemap.xml"]'
        equal "8 (B): a crawl with no page asked has no item" "$(jq '.items | length' <<< "${ITEMS}")" 0
        note "4 (B): the sitemap under way at the cancel says: $(state_of /sitemap.xml) (the documents do not say which)"
    fi
fi

# C: the second file of an index under way, level 0
xml c /sitemap.xml 0 sitemapindex /c/one.xml /c/two.xml
xml c /c/one.xml 8000 urlset /c/s1
xml c /c/two.xml 0 urlset /c/s2
html c /c/ 0 200
html c /c/s1 0 200
html c /c/s2 0 200
begin C "a cancel while the second sitemap file is under way, level 0"
if crawl c /c/ '"level":0' '"use_sitemaps":true'; then
    until_true 90 "${PHASE}: /c/one.xml is under way" was_asked c /c/one.xml
    if [ "${HELD}" = true ]; then
        jitter; cancel_now; ended_within 45; at_end c; is_cancelled
        equal "4 (C): the index says index" "$(state_of /sitemap.xml)" index
        equal "4 (C): the file never asked for says not_read" "$(state_of /c/two.xml)" not_read
        note "4 (C): the file under way says: $(state_of /c/one.xml)"
        equal "7 (C): the second index file was never asked for" "$(since c | jq '[.[] | select(.path == "/c/two.xml")] | length')" 0
    fi
fi

# D: the sitemap put off (the site is paused before the crawl)
html d /d/wall 0 403
html d /d/ 0 200
xml d /sitemap.xml 0 urlset /d/s1
begin D "a cancel while the sitemap is put off"
fetch "$(u d /d/wall)" 2
note "the fetch that pauses the site: HTTP ${STATUS} $(value '[.outcome, .reason] | tostring')"
MARK="$(pages_seen | jq length)"
if crawl d /d/ '"level":2' '"use_sitemaps":true'; then
    until_true 60 "${PHASE}: the crawl is paused with its sitemap put off" is_paused
    if [ "${HELD}" = true ]; then
        note "paused: $(brief)"
        equal "4 (D): the put-off sitemap says waiting" "$(jq -r '.crawl.sitemaps[0].state' <<< "${BODY}")" waiting
        cancel_now; ended_within 20; at_end d; is_cancelled
        equal "4 (D): the sitemap says not_read" "$(state_of /sitemap.xml)" not_read
        equal "7 (D): the site was not asked at all" "$(since d | jq length)" 0
        equal "5 (D): the sitemap's request ended with the reason cancelled" \
            "$(sql "SELECT COALESCE(s.outcome, 'none') || ' ' || COALESCE(s.reason, 'none') FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE 'http://page-d.test:%/sitemap.xml' AND r.finished_at IS NOT NULL")" \
            "provider_error cancelled"
    fi
fi

# E: a retry that waits (the page is blocked, which pauses the site)
html e /e/ 0 200 /e/wall /e/other
html e /e/wall 0 403
html e /e/other 0 200
begin E "a cancel while a page's retry waits"
if crawl e /e/ '"level":2'; then
    until_true 90 "${PHASE}: the crawl is paused after the block" is_paused
    if [ "${HELD}" = true ]; then
        note "paused: $(brief)"
        cancel_now; ended_within 20; at_end e; is_cancelled
        item="$(jq -c '[.items[] | select(.url | endswith("/e/wall"))][0]' <<< "${ITEMS}")"
        equal "9 (E): the page whose retry waited is cancelled" "$(jq -c '[.state, .error]' <<< "${item}")" '["cancelled","cancelled"]'
        call GET "/v1/results/$(jq -r .request_id <<< "${item}")"
        equal "9 (E): its request answers provider_error cancelled" "${STATUS} $(value .outcome) $(value .reason)" "200 provider_error cancelled"
        equal "9 (E): the blocked page was asked once" "$(since e | jq '[.[] | select(.path == "/e/wall")] | length')" 1
    fi
fi

# F: the first page under way (level 3, a person's read)
html f /f/ 8000 200 /f/x /f/y
html f /f/x 0 200
html f /f/y 0 200
begin F "a cancel while the first page is under way, level 3"
if crawl f /f/ '"level":3'; then
    until_true 90 "${PHASE}: the first page is under way" was_asked f /f/
    if [ "${HELD}" = true ]; then
        jitter; cancel_now; ended_within 90; at_end f; is_cancelled
        kept /f/ 2
        equal "6 (F): discovered is the seed and its two links" "$(jq .crawl.discovered <<< "${FINAL}")" 3
        equal "8 (F): one item, the two links wait unread" "$(jq -c '[.items.total, .crawl.waiting]' <<< "${FINAL}")" '[1,2]'
    fi
fi

# G: a later page under way (level 2)
html b /g/ 0 200 /g/1
html b /g/1 8000 200 /g/2 /g/3
html b /g/2 0 200
html b /g/3 0 200
begin G "a cancel while the second page is under way, level 2"
if crawl b /g/ '"level":2'; then
    until_true 90 "${PHASE}: the second page is under way" was_asked b /g/1
    if [ "${HELD}" = true ]; then
        jitter
        # The two witnesses of 5 and 7 see something while there is something.
        equal "control (G): the query of 5 sees the page's open request" \
            "$(sql "SELECT count(*) FROM requests WHERE finished_at IS NULL AND job_id = '${JOB}'")" 1
        equal "control (G): the filter of 7 sees what was asked since a moment" \
            "$(since b | jq --arg t "${BEGAN_AT}" '[.[] | select(.at > $t)] | length')" 2
        cancel_now
        equal "3 (G): crawl.ended is null in the cancel's answer while a page is under way" "$(value '.crawl.ended // "null"')" null
        ended_within 60; at_end b; is_cancelled
        kept /g/1 2
        equal "6 (G): discovered is the two pages and two links" "$(jq .crawl.discovered <<< "${FINAL}")" 4
    fi
fi

# H: between pages (a gap of 45 s before the second page)
html a /h/ 0 200 /h/1 /h/2
html a /h/1 0 200
html a /h/2 0 200
gap='"pacing":{"custom":{"gap_ms":{"dist":"uniform","min":45000,"max":45001},"burst_pages":{"min":50,"max":50},"burst_break_ms":{"dist":"uniform","min":0,"max":0},"daily_cap_per_persona_per_domain":5000,"domain_concurrency":1,"domain_rpm":300}}'
first_read() { show; [ "$(value .items.succeeded)" -ge 1 ]; }
begin H "a cancel between the first page and the second, level 3"
if crawl a /h/ "\"level\":3,${gap}"; then
    until_true 120 "${PHASE}: the first page is read" first_read
    if [ "${HELD}" = true ]; then
        sleep 3
        show; note "between: $(brief)"
        if [ "$(since a | jq '[.[] | select(.path == "/h/1" or .path == "/h/2")] | length')" != 0 ]; then
            not_met "H: the second page had not been asked at the cancel"
        else
            cancel_now; ended_within 20; at_end a; is_cancelled
            equal "7 (H): the site was asked for the first page alone" "$(since a | jq -c 'map(.path)')" '["/h/"]'
        fi
    fi
fi

# I: the last page under way, nothing left to read
html f /i/ 0 200 /i/last
html f /i/last 8000 200
begin I "a cancel while the last page is under way"
if crawl f /i/ '"level":2'; then
    until_true 90 "${PHASE}: the last page is under way" was_asked f /i/last
    if [ "${HELD}" = true ]; then
        jitter; cancel_now; ended_within 60; at_end f
        kept /i/last 0
        note "last page: state $(jq -r .state <<< "${FINAL}"), crawl.ended $(jq -r .crawl.ended <<< "${FINAL}"), cancel_requested $(jq -r .cancel_requested <<< "${FINAL}")"
        check "2/3 (I): state and crawl.ended agree (cancelled/cancelled or succeeded/completed)" \
            '(.state == "cancelled" and .crawl.ended == "cancelled") or (.state == "succeeded" and .crawl.ended == "completed")' "${FINAL}"
    fi
fi

# J: cancel, then the server is killed while the page is under way
html c /j/ 0 200 /j/1
html c /j/1 15000 200 /j/2
html c /j/2 0 200
up_again() { [ "$(curl --silent --output /dev/null --write-out '%{http_code}' --max-time 3 "$(base)/readyz")" = 200 ]; }
begin J "a cancel and at once the server's death, a page under way"
if crawl c /j/ '"level":2'; then
    until_true 90 "${PHASE}: the second page is under way" was_asked c /j/1
    if [ "${HELD}" = true ]; then
        cancel_now; svc kill kage > /dev/null 2>&1; svc start kage > /dev/null 2>&1
        until_true 120 "the server is ready again" up_again
        CANCEL_S="${SECONDS}"; ended_within 90; at_end c killed; is_cancelled
        equal "12 (J): the page under way was asked once in all" "$(since c | jq '[.[] | select(.path == "/j/1")] | length')" 1
    fi
fi

# K: the same with a sitemap under way
xml f /sitemap.xml 15000 urlset /k/s1
html f /k/ 0 200
html f /k/s1 0 200
begin K "a cancel and at once the server's death, the sitemap under way"
if crawl f /k/ '"level":2' '"use_sitemaps":true'; then
    until_true 90 "${PHASE}: /sitemap.xml is under way" was_asked f /sitemap.xml
    if [ "${HELD}" = true ]; then
        cancel_now; svc kill kage > /dev/null 2>&1; svc start kage > /dev/null 2>&1
        until_true 120 "the server is ready again" up_again
        CANCEL_S="${SECONDS}"; ended_within 90; at_end f killed; is_cancelled
        equal "4 (K): the sitemap says not_read" "$(state_of /sitemap.xml)" not_read
        equal "12 (K): the sitemap was asked once in all and no page" "$(since f | jq -c 'map(.path)')" '["/sitemap.xml"]'
    fi
fi

# L: cancel, then the server is stopped as an operator stops it (level 1)
html a /l/ 0 200 /l/1
html a /l/1 10000 200 /l/2
html a /l/2 0 200
begin L "a cancel and at once a stop of the server, a page under way, level 1"
if crawl a /l/ '"level":1'; then
    until_true 90 "${PHASE}: the second page is under way" was_asked a /l/1
    if [ "${HELD}" = true ]; then
        cancel_now; svc stop kage > /dev/null 2>&1; svc start kage > /dev/null 2>&1
        until_true 120 "the server is ready again" up_again
        CANCEL_S="${SECONDS}"; ended_within 90; at_end a; is_cancelled
        kept /l/1 1
    fi
fi

if klog | grep --quiet -i 'panicked\|a panic'; then fail "books: no panic in the log so far" "$(klog | grep -i -m 5 'panicked\|a panic')"; fi

# A: before its sitemaps: the crawl waits behind jobs.max_running
setting KAGE__JOBS__MAX_RUNNING=1
recreate kage > /dev/null 2>&1
html a /blocker 25000 200
xml b /sitemap.xml 0 urlset /m/s1
html b /m/ 0 200
begin A "a cancel of a crawl that nobody has taken up"
job "{\"type\":\"batch\",\"urls\":[\"$(u a /blocker)\"],\"defaults\":{\"level\":1}}"
blocker="${JOB}"
until_true 90 "the job that fills jobs.max_running is under way" was_asked a /blocker
if [ "${HELD}" = true ] && crawl b /m/ '"level":2' '"use_sitemaps":true'; then
    show; equal "2 (A): the crawl is queued behind the other job" "$(value .state)" queued
    cancel_now; ended_within 15; at_end b; is_cancelled
    equal "7 (A): its site was not asked at all" "$(since b | jq length)" 0
    equal "8 (A): no item" "$(jq '.items | length' <<< "${ITEMS}")" 0
    note "4 (A): sitemaps listed: $(jq -c .crawl.sitemaps <<< "${FINAL}")"
    call GET "/v1/jobs/${blocker}"; note "the other job when the crawl had ended: $(value .state)"
fi
job_end "${blocker}" 90

# 11: one event of each crawl's end, which shows it as it is
all_told() {
    local d one
    d="$(hooks_seen)"
    for one in "${JOBS[@]}"; do
        [ "$(jq --arg id "${one#* }" '[.[] | select(.body.job.id == $id and .event != "job.progress" and .answered == 204)] | length' <<< "${d}")" -ge 1 ] || return 1
    done
}
until_true 90 "every crawl's end was delivered" all_told
deliveries="$(hooks_seen)"
for one in "${JOBS[@]}"; do
    phase="${one% *}" id="${one#* }"
    mine="$(jq -c --arg id "${id}" '[.[] | select(.body.job.id == $id and .event != "job.progress")] | unique_by(.delivery)' <<< "${deliveries}")"
    call GET "/v1/jobs/${id}"
    equal "11 (${phase}): one event of the end" "$(jq length <<< "${mine}")" 1
    equal "11 (${phase}): it shows the job's state and crawl.ended" \
        "$(jq -c '.[0].body.job | [.state, .crawl.ended]' <<< "${mine}")" "$(value '[.state, .crawl.ended] | tostring')"
    note "11 (${phase}): the event is called $(jq -r '.[0].event' <<< "${mine}")"
done

equal "books: /robots.txt was never asked" "$(pages_seen | jq '[.[] | select(.url | test("robots\\.txt"))] | length')" 0
books
finish
