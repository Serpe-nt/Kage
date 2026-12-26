#!/usr/bin/env bash
# try: the response cache at its edges: lifetimes, two keys, a shared site, two at once, hang-ups, the day's budget, a restart
# limit: 18m
#
# The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

add_rules <<'Y' > /dev/null
  page-b.test: { cache: { ttl: 30s, max_ttl: 40s } }
  page-c.test: { cache: { shared: true } }
Y
call GET /v1/policies/domains/page-b.test
note "page-b.test: $(jq -c '[.. | objects | select(has("max_ttl"))]' <<< "${BODY}")"
call GET /v1/policies/domains/page-c.test
must check "the rule that shares page-c.test's pages is in force" '[.. | .shared? // empty] | any(. == true)'

# program <path>: an article under that path, on every name of the responder. [delay ms]
program() {
    page "{\"path\":\"$1\",\"delay_ms\":${2:-0},\"body\":\"<html><head><title>T</title></head><body><h1>Cached $1</h1><p>A page with a number of words to read, so that nobody calls it thin, and then a few words more.</p></body></html>\"}" || exit 3
}
# How often the sites were asked for an address that begins so.
seen() { jq --arg p "$1" '[.[] | select(.url | startswith($p))] | length' <<< "$(pages_seen)"; }
asked_once_or_more() { [ "$(seen "$1")" -ge 1 ]; }
said() { note "$1: HTTP ${STATUS} in ${TOOK} s $(jq -c '{id, outcome, reason, status, cached, cached_at, created_at, attempts: (.attempts | length?), persona: .persona.id?, code}' <<< "${BODY}" 2> /dev/null)"; }
visit() { check "$1" '.outcome == "ok" and .cached == false and .cached_at == null and (.attempts | length) >= 1'; }
hit() { check "$1" '.outcome == "ok" and .cached == true and .cached_at != null and (.attempts | length) == 0'; }
# The status alone of a GET with a token (an artifact's bytes stay unread).
status_of() { curl --silent --max-time 30 --output /dev/null --write-out '%{http_code}' --header "Authorization: Bearer $1" "$(base)$2"; }
joined() { curl --silent --max-time 10 --header "Authorization: Bearer $(admin)" "$(base)/metrics" | awk '/^kage_cache_requests_total\{.*result="joined"/ { n += $NF } END { print n + 0 }'; }
# true (t) when two moments are the same to 10 ms.
near() { sql "SELECT abs(extract(epoch FROM '$1'::timestamptz - '$2'::timestamptz)) < 0.01"; }
rows() {
    note "stored for $1: created|level|outcome|reason|cached|cached_at|finished"
    sql "SELECT to_char(r.created_at, 'HH24:MI:SS.MS'), r.level, s.outcome, s.reason, s.cached, to_char(s.cached_at, 'HH24:MI:SS.MS'), to_char(r.finished_at, 'HH24:MI:SS.MS')
        FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.url LIKE '%$1%' ORDER BY r.created_at" | sed 's/^/     | /'
}
# new_key <name> [more members]: prints its token; nobody else prints it.
new_key() { stack key "${WORLD}" "$1" fetch,jobs "\"requests_per_minute\":6000,\"max_concurrent\":32${2:+,$2}"; }
# ask <token> <url> <level> [more members]
ask() { call POST /v1/fetch "{\"url\":\"$2\",\"level\":$3${4:+,$4}}" "$1"; }

echo
echo "==> 1, 2: a visit, then the cache"
program /c72-one
T0="$(sql "SELECT now()")"
fetch "${PAGES}/c72-one" 0 '"cache_ttl_s":600'
T1="$(sql "SELECT now()")"
said "first"
must visit "1. the first request that names a lifetime is a visit"
first_id="$(value .id)" first_body="$(value .raw_body)" first_at="$(value .created_at)"
fetch "${PAGES}/c72-one" 0 '"cache_ttl_s":600'
said "second"
hit "1. the same request again is answered from the cache, with no attempt"
equal "1. it has an id of its own" "$([ "$(value .id)" != "${first_id}" ] && echo yes)" yes
equal "1. and the same page" "$([ -n "${first_body}" ] && [ "$(value .raw_body)" = "${first_body}" ] && echo yes)" yes
check "1. it waited for nobody (level 0: pacing absent or waited_ms 0)" '.pacing == null or .pacing.waited_ms == 0'
hit_id="$(value .id)" hit_at="$(value .cached_at)"
equal "1. the site was asked once" "$(seen /c72-one)" 1
equal "2. cached_at lies inside the first call (${T0} .. ${T1})" "$(sql "SELECT '${hit_at}'::timestamptz BETWEEN '${T0}' AND '${T1}'")" t
equal "2. and is when that page was read (created_at of the first answer ${first_at}, cached_at ${hit_at})" "$(near "${hit_at}" "${first_at}")" t
sleep 2
fetch "${PAGES}/c72-one" 0 '"cache_ttl_s":600'
equal "2. a later hit says the same cached_at" "$(value .cached_at)" "${hit_at}"
call GET "/v1/results/${hit_id}"
said "the first hit, read again"
check "2. the stored result of the hit says cached" '.cached == true'
equal "2. with the same cached_at" "$(value .cached_at)" "${hit_at}"

echo
echo "==> 3: never, and the policy's own lifetime"
program /c72-none
fetch "http://page-a.test:8091/c72-none" 0
fetch "http://page-a.test:8091/c72-none" 0
visit "3. without cache_ttl_s and without a policy's ttl the second is a visit"
equal "3. the site was asked twice" "$(seen /c72-none)" 2
program /c72-pol
fetch "http://page-b.test:8091/c72-pol" 0
said "page-b first"
pol_at="$(value .created_at)"
fetch "http://page-b.test:8091/c72-pol" 0
said "page-b second"
hit "3. with cache.ttl in the policy a request that names none is served from the cache"
equal "3. the site was asked once" "$(seen /c72-pol)" 1
fetch "http://page-b.test:8091/c72-pol" 0 '"cache_ttl_s":0'
said "page-b with 0"
visit "3. cache_ttl_s 0 is a visit though the policy has a ttl and an entry is there"
equal "3. the site was asked again" "$(seen /c72-pol)" 2
fetch "http://page-b.test:8091/c72-pol" 0
said "page-b after the 0 (not said by the texts: which page it is now; the first was read ${pol_at})"
note "after the 0: cached $(value .cached), cached_at $(value .cached_at), asked $(seen /c72-pol) times"

echo
echo "==> 4: the longest lifetime"
program /c72-max
before="$(seen /c72-max)"
fetch "http://page-b.test:8091/c72-max" 0 '"cache_ttl_s":41'
said "41 of 40"
problem 422 cache_ttl_too_long "4. a second over the policy's max_ttl (40 s) is refused"
check "4. and says the most" '.maximum_s == 40'
fetch "${PAGES}/c72-max" 0 '"cache_ttl_s":86401'
problem 422 cache_ttl_too_long "4. a second over a day is refused where no policy says less"
check "4. and says the most" '.maximum_s == 86400'
fetch "${PAGES}/c72-max" 0 '"cache_ttl_s":-1'
note "a negative lifetime: HTTP ${STATUS} ${BODY:0:300}"
equal "4. a negative lifetime is refused" "$([ "${STATUS}" = 400 ] || [ "${STATUS}" = 422 ] && echo refused || echo "${STATUS}")" refused
equal "4. nothing was asked for any of the three" "$(($(seen /c72-max) - before))" 0
fetch "http://page-b.test:8091/c72-max" 0 '"cache_ttl_s":40'
said "40 of 40"
visit "4. exactly max_ttl is taken"
fetch "${PAGES}/c72-max" 0 '"cache_ttl_s":86400'
said "a day"
visit "4. exactly a day is taken"

echo
echo "==> 5: the reader's own age"
program /c72-age
fetch "${PAGES}/c72-age" 0 '"cache_ttl_s":600'
must visit "5. the writer's visit"
written="$(value .created_at)"
older_than() { [ "$(sql "SELECT count(*) > 0 AND bool_and(now() - cached_at > interval '$2 seconds') FROM response_cache WHERE url_key LIKE '%$1'")" = t ]; }
must until_true 30 "the entry of /c72-age is older than 4 s" older_than /c72-age 4
fetch "${PAGES}/c72-age" 0 '"cache_ttl_s":600'
hit "5. a reader who accepts 600 s is served"
# The next two follow each other at once: what the first of them writes may live 3 s only.
fetch "${PAGES}/c72-age" 0 '"cache_ttl_s":3'
short="${BODY}"
fetch "${PAGES}/c72-age" 0 '"cache_ttl_s":600'
long="${BODY}"
note "a reader of 3 s: $(jq -c '{cached, cached_at, created_at}' <<< "${short}")"
note "a reader of 600 s right after (the writer of 600 s was at ${written}): $(jq -c '{cached, cached_at}' <<< "${long}")"
check "5. a reader who accepts 3 s is not served a page over 4 s old" '.outcome == "ok" and .cached == false' "${short}"
check "5. and the next reader of 600 s is served" '.cached == true' "${long}"
equal "5. the site was asked twice" "$(seen /c72-age)" 2
# The 3 s entry may be swept by now: a plain wait for its age, which also ends when the row is gone.
for _ in $(seq 1 20); do
    if [ "$(sql "SELECT count(*) FROM response_cache WHERE url_key LIKE '%/c72-age' AND now() - cached_at <= interval '4 seconds'")" = 0 ]; then break; fi
    sleep 1
done
fetch "${PAGES}/c72-age" 0 '"cache_ttl_s":600'
said "a reader of 600 s, over 4 s later (not said by the texts: what the 3 s visit left of the 600 s entry)"
note "the site was asked $(seen /c72-age) times for /c72-age"

echo
echo "==> 6: an entry that expires"
program /c72-exp
fetch "${PAGES}/c72-exp" 0 '"cache_ttl_s":5'
must visit "6. the writer's visit (5 s)"
fetch "${PAGES}/c72-exp" 0 '"cache_ttl_s":600'
said "at once"
hit "6. inside its 5 s it is served"
old_at="$(value .cached_at)"
expired() { [ "$(sql "SELECT count(*) FROM response_cache WHERE url_key LIKE '%$1' AND expires_at > now()")" = 0 ]; }
must until_true 30 "the entry of /c72-exp has expired" expired /c72-exp
fetch "${PAGES}/c72-exp" 0 '"cache_ttl_s":600'
said "after its end"
visit "6. after its 5 s even a reader of 600 s is a visit"
fetch "${PAGES}/c72-exp" 0 '"cache_ttl_s":600'
hit "6. which fills the entry again"
equal "6. with a new cached_at (was ${old_at}, is $(value .cached_at))" "$([ "$(value .cached_at)" != "${old_at}" ] && echo yes)" yes
equal "6. the site was asked twice" "$(seen /c72-exp)" 2

echo
echo "==> 7: what is the same request"
program /c72-same
base_url="${PAGES}/c72-same"
fetch "${base_url}?b=2&a=1" 0 '"cache_ttl_s":600,"include":["raw","headers"]'
must visit "7. the first"
# same <what> <url> <level> <members>: a hit, and the site not asked.
same() {
    local before
    before="$(seen /c72-same)"
    fetch "$2" "$3" "$4"
    said "$1"
    equal "7. the same: $1 (cached, times asked anew)" "$(value .cached) $(($(seen /c72-same) - before))" "true 0"
}
other() {
    local before
    before="$(seen /c72-same)"
    fetch "$2" "$3" "$4"
    said "$1"
    equal "7. another entry: $1 (cached, times asked anew)" "$(value .cached) $(($(seen /c72-same) - before))" "false 1"
}
M='"cache_ttl_s":600,"include":["raw","headers"]'
same "the query in another order" "${base_url}?a=1&b=2" 0 "${M}"
same "with a tracking parameter and a fragment" "${base_url}?a=1&b=2&utm_source=news#part" 0 "${M}"
same "include in another order" "${base_url}?a=1&b=2" 0 '"cache_ttl_s":600,"include":["headers","raw"]'
same "another timeout, retries and lifetime" "${base_url}?a=1&b=2" 0 '"cache_ttl_s":900,"include":["raw","headers"],"timeout_ms":45000,"max_retries":0'
other "fewer parts" "${base_url}?a=1&b=2" 0 '"cache_ttl_s":600,"include":["raw"]'
other "another value in the query" "${base_url}?a=1&b=3" 0 "${M}"
other "another level (1)" "${base_url}?a=1&b=2" 1 "${M}"
# Level 0 takes no pacing of a request's own.
same "another pacing (level 1)" "${base_url}?a=1&b=2" 1 "${M},\"pacing\":{\"profile\":\"fast\"}"
other "a header of the caller's" "${base_url}?a=1&b=2" 0 '"cache_ttl_s":600,"include":["raw","headers"],"headers":{"Accept":"text/plain"}'

echo
echo "==> 8: two keys"
program /c72-keys
second_key="$(new_key second72)"
[ -n "${second_key}" ] && [ "${second_key}" != null ] || { echo "BROKEN no second key" >&2; exit 3; }
fetch "${PAGES}/c72-keys" 0 '"cache_ttl_s":600'
ask "${second_key}" "${PAGES}/c72-keys" 0 '"cache_ttl_s":600'
said "the second key"
visit "8. another key's identical request is a visit"
equal "8. the site was asked twice" "$(seen /c72-keys)" 2

echo
echo "==> 9: a site that shows everybody the same"
program /c72-shared
filler="$(new_key filler72)"
[ -n "${filler}" ] && [ "${filler}" != null ] || { echo "BROKEN no filling key" >&2; exit 3; }
SHARED='"cache_ttl_s":600,"include":["dom","screenshot"],"persona":{"engines":["chromium"]}'
ask "${filler}" "http://page-c.test:8091/c72-shared" 2 "${SHARED}"
said "the filling key"
must visit "9. the filling key's visit"
full_id="$(value .id)" full_shot="$(value '.artifacts.screenshot // empty')" full_persona="$(value '.persona.id // empty')"
ask "${filler}" "http://page-c.test:8091/c72-shared" 2 "${SHARED}"
said "the filling key again"
hit "9. the filling key's own hit"
equal "9. which says the persona that read it" "$(value '.persona.id // empty')" "${full_persona}"
ask "${second_key}" "http://page-c.test:8091/c72-shared" 2 "${SHARED}"
said "the other key"
hit "9. another key is answered from the same entry"
check "9. and is told no persona" '.persona == null'
check "9. with the document" '.dom_html != null and (.dom_html | contains("Cached /c72-shared"))'
other_id="$(value .id)" other_shot="$(value '.artifacts.screenshot // empty')" other_at="$(value .cached_at)"
equal "9. the site was asked once" "$(seen /c72-shared)" 1
note "screenshots: filling ${full_shot:-none}, other key ${other_shot:-none}"
equal "9. the hit's screenshot is an artifact of its own" "$([ -n "${other_shot}" ] && [ "${other_shot}" != "${full_shot}" ] && echo yes)" yes
equal "9. the other key reads its result, its screenshot" "$(status_of "${second_key}" "/v1/results/${other_id}") $(status_of "${second_key}" "/v1/artifacts/${other_shot}")" "200 200"
equal "9. and not the filling key's result, nor its screenshot" "$(status_of "${second_key}" "/v1/results/${full_id}") $(status_of "${second_key}" "/v1/artifacts/${full_shot}")" "404 404"
equal "9. the filling key reads not the other's" "$(status_of "${filler}" "/v1/results/${other_id}") $(status_of "${filler}" "/v1/artifacts/${other_shot}")" "404 404"
call GET /v1/admin/keys '' "$(admin)"
filler_key_id="$(value '.keys[] | select(.name == "filler72") | .id')"
call POST /v1/admin/purge "{\"key_id\":\"${filler_key_id}\"}" "$(admin)"
note "purge of the filling key: HTTP ${STATUS} ${BODY}"
expect 200 "17. the filling key is purged"
equal "17. the purged key's result is gone" "$(status_of "${filler}" "/v1/results/${full_id}")" 404
equal "17. the other key keeps its result and screenshot" "$(status_of "${second_key}" "/v1/results/${other_id}") $(status_of "${second_key}" "/v1/artifacts/${other_shot}")" "200 200"
call GET "/v1/results/${other_id}" '' "${second_key}"
equal "17. still cached, at the same moment" "$(value .cached) $(value .cached_at)" "true ${other_at}"
ask "${second_key}" "http://page-c.test:8091/c72-shared" 2 "${SHARED}"
said "the other key after the purge (the entry's page is deleted)"
visit "17. and after the purge it is a visit"

echo
echo "==> 10: two equal requests at once"
program /c72-two 7000
before="$(joined)"
( fetch "${PAGES}/c72-two" 0 '"cache_ttl_s":600'; printf '%s' "${BODY}" > "${OUT}/two-first" ) &
must until_true 30 "the first is at the site" asked_once_or_more /c72-two
fetch "${PAGES}/c72-two" 0 '"cache_ttl_s":600'
said "the second"
wait
equal "10. the second joined the first (metric)" "$(($(joined) - before))" 1
hit "10. the second is answered from what the first stored"
second_at="$(value .cached_at)" second_id="$(value .id)"
BODY="$(cat "${OUT}/two-first")"
said "the first"
visit "10. the first made the visit"
equal "10. the ids differ" "$([ "$(value .id)" != "${second_id}" ] && echo yes)" yes
equal "10. cached_at of the second is the first's page (${second_at} against $(value .created_at))" "$(near "${second_at}" "$(value .created_at)")" t
equal "10. one visit" "$(seen /c72-two)" 1

echo
echo "==> 11: the one who fetches hangs up"
program /c72-hl 20000
before="$(joined)"
( CALL_LIMIT=9 fetch "${PAGES}/c72-hl" 0 '"cache_ttl_s":600'; echo "${STATUS}" > "${OUT}/hl-first" ) &
must until_true 8 "the first is at the site" asked_once_or_more /c72-hl
CALL_LIMIT=90 fetch "${PAGES}/c72-hl" 0 '"cache_ttl_s":600'
said "the waiting second"
wait
if [ "$(($(joined) - before))" != 1 ] || [ "$(cat "${OUT}/hl-first")" != 000 ]; then
    not_met "11. the first hung up (HTTP $(cat "${OUT}/hl-first")) while the second was waiting for it (joined $(($(joined) - before)))"
else
    hit "11. the second is answered from the page of the one who hung up"
    equal "11. one visit" "$(seen /c72-hl)" 1
    equal "11. the page of the one who hung up is stored, ok" "$(sql "SELECT count(*) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.url LIKE '%/c72-hl' AND s.outcome = 'ok' AND NOT s.cached")" 1
fi
rows /c72-hl

echo
echo "==> 12: the one who waits hangs up"
program /c72-hw 15000
before="$(joined)"
( CALL_LIMIT=90 fetch "${PAGES}/c72-hw" 0 '"cache_ttl_s":600'; printf '%s' "${BODY}" > "${OUT}/hw-first" ) &
must until_true 8 "the first is at the site" asked_once_or_more /c72-hw
CALL_LIMIT=4 fetch "${PAGES}/c72-hw" 0 '"cache_ttl_s":600'
note "the waiting second: HTTP ${STATUS} after ${TOOK} s"
gone="${STATUS}"
cancelled_one() { [ "$(sql "SELECT count(*) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.url LIKE '%/c72-hw' AND s.outcome = 'provider_error' AND s.reason = 'cancelled'")" = 1 ]; }
if [ "${gone}" != 000 ] || [ "$(($(joined) - before))" != 1 ]; then
    wait
    not_met "12. the second hung up (HTTP ${gone}) while it waited (joined $(($(joined) - before)))"
else
    for _ in 1 2 3 4 5 6; do
        if cancelled_one; then break; fi
        sleep 1
    done
    equal "12. the request of the one gone ends provider_error, cancelled" "$(cancelled_one && echo yes)" yes
    note "pages of /c72-hw stored as read by then: $(sql "SELECT count(*) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.url LIKE '%/c72-hw' AND s.outcome = 'ok'")"
    wait
    BODY="$(cat "${OUT}/hw-first")"
    said "the first"
    visit "12. the one who fetches is not touched"
    equal "12. one visit" "$(seen /c72-hw)" 1
    fetch "${PAGES}/c72-hw" 0 '"cache_ttl_s":600'
    hit "12. and its page is in the cache"
fi
rows /c72-hw

echo
echo "==> 14: the day's budget of a key"
program /c72-bud-a 7000
for one in b c d e; do program "/c72-bud-${one}"; done
day="$(date -u +%F)"
budget="$(new_key budget72 '"daily_page_budget":3')"
[ -n "${budget}" ] && [ "${budget}" != null ] || { echo "BROKEN no key with a budget" >&2; exit 3; }
( ask "${budget}" "${PAGES}/c72-bud-a" 0 '"cache_ttl_s":600'; echo "${STATUS}" > "${OUT}/bud-first" ) &
must until_true 30 "the first is at the site" asked_once_or_more /c72-bud-a
ask "${budget}" "${PAGES}/c72-bud-a" 0 '"cache_ttl_s":600'
said "the equal second"
wait
equal "14. page 1: the first of the two equal requests" "$(cat "${OUT}/bud-first")" 200
hit "14. the second joined it"
for n in 1 2 3; do
    ask "${budget}" "${PAGES}/c72-bud-a" 0 '"cache_ttl_s":600'
    said "hit ${n}"
    hit "14. hit ${n} of the key"
done
ask "${budget}" "${PAGES}/c72-bud-b" 0
said "page 2 of 3"
expect 200 "14. page 2 of 3 is read"
ask "${budget}" "${PAGES}/c72-bud-c" 0
said "page 3 of 3"
expect 200 "14. page 3 of 3 is read: one request joined and three hits cost none"
ask "${budget}" "${PAGES}/c72-bud-d" 0
said "page 4 of 3"
problem 429 budget_exhausted "14. page 4 of 3 is refused"
ask "${budget}" "${PAGES}/c72-bud-a" 0 '"cache_ttl_s":600'
said "a hit with the budget spent"
hit "14. a hit is answered with the budget spent"
note "the sites were asked: a $(seen /c72-bud-a), b $(seen /c72-bud-b), c $(seen /c72-bud-c), d $(seen /c72-bud-d)"
rows /c72-bud

echo
echo "==> 13, 14: after a restart"
program /c72-re
fetch "${PAGES}/c72-re" 0 '"cache_ttl_s":600'
fetch "${PAGES}/c72-re" 0 '"cache_ttl_s":600'
hit "13. a hit before the restart"
re_at="$(value .cached_at)"
svc restart kage > /dev/null 2>&1
must ready 180
fetch "${PAGES}/c72-re" 0 '"cache_ttl_s":600'
said "after the restart"
hit "13. the entry is served after a restart"
equal "13. with the same cached_at" "$(value .cached_at)" "${re_at}"
equal "13. and no visit" "$(seen /c72-re)" 1
if [ "$(date -u +%F)" != "${day}" ]; then
    not_met "14. the budget's day (UTC) is the same after the restart"
else
    ask "${budget}" "${PAGES}/c72-bud-e" 0
    said "one more page after the restart"
    problem 429 budget_exhausted "14. a further page is refused after the restart as it was before it"
    ask "${budget}" "${PAGES}/c72-bud-a" 0 '"cache_ttl_s":600'
    hit "14. and a hit is still answered"
    rows /c72-bud
fi

echo
echo "==> 15, 16: what is not kept, and a session"
fetch "${PAGES}/c72-missing" 0 '"cache_ttl_s":600'
said "a page that is not there"
fetch "${PAGES}/c72-missing" 0 '"cache_ttl_s":600'
said "again"
check "15. a 404 is not served from the cache" '.cached == false'
equal "15. the site was asked twice" "$(seen /c72-missing)" 2
program /c72-ses
call POST /v1/sessions '{"id":"c72","domain":"qa.kage.test"}'
note "a session: HTTP ${STATUS}"
fetch "${PAGES}/c72-ses" 1 '"session_id":"c72","cache_ttl_s":60'
said "a session that names a lifetime"
problem 422 validation_failed "16. a request in a session that names cache_ttl_s is refused"
equal "16. and nothing was asked" "$(seen /c72-ses)" 0

note "warnings and errors of kage:"
klog kage | grep -E '"level":"(warn|error)"| WARN | ERROR ' | tail -n 15 | cut -c 1-300 | sed 's/^/     | /'
finish
