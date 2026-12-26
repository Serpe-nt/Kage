#!/usr/bin/env bash
# try: the scout: sitemaps then fetches, another one by the admin, retired, a pool of one
# limit: 30m
#
# page-a.test: a crawl with sitemaps, then fetches at every level and in
# sessions. page-b.test: the admin's call gives it another scout. page-c.test:
# the scout is retired while the crawl reads the sitemaps. page-d.test: the
# scout of the site's level 0 exit is retired. Then a world with one persona.
# No site is asked for robots.txt. Who asked is told by the address the
# responder saw: each persona has a proxy of its own.
# The numbers in the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

TEXT='A page with some words to read, and a few more so that it counts as a page.'
MAP='(.url | endswith(".xml"))'
PAGE='((.url | startswith("/start")) or (.url | startswith("/p/")) or (.url | startswith("/f/")))'

url() { echo "http://$1:8091$2"; }
# html <host> <path>
html() {
    page "$(jq -nc --arg h "$1" --arg p "$2" \
        --arg b "<html><head><title>$1 $2</title></head><body><h1>$1 $2</h1><p>${TEXT} It is $2 of $1.</p></body></html>" \
        '{host: $h, path: $p, body: $b}')" || exit 3
}
# xml <host> <path> <document> [delay in ms]
xml() {
    page "$(jq -nc --arg h "$1" --arg p "$2" --arg b "<?xml version=\"1.0\" encoding=\"UTF-8\"?>$3" --argjson d "${4:-0}" \
        '{host: $h, path: $p, body: $b, delay_ms: $d, headers: {"content-type": "application/xml"}}')" || exit 3
}
# urlset <host> <path ...>, sitemaps <host> <path ...> (an index)
urlset() {
    local host="$1" path
    shift
    printf '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
    for path in "$@"; do printf '<url><loc>%s</loc></url>' "$(url "${host}" "${path}")"; done
    printf '</urlset>'
}
sitemaps() {
    local host="$1" path
    shift
    printf '<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
    for path in "$@"; do printf '<sitemap><loc>%s</loc></sitemap>' "$(url "${host}" "${path}")"; done
    printf '</sitemapindex>'
}
# seen <host>: what the site was asked, in order, favicons aside.
seen() { pages_seen | jq -c --arg h "$1" '[.[] | select(.host == $h and .url != "/favicon.ico")]'; }
# from <log> <condition>: the addresses that made those requests, once each.
from() { jq --raw-output "[.[] | select($2) | .from] | unique | join(\" \")" <<< "$1"; }
show() { jq --raw-output '.[] | "     \(.at) \(.from) \(.method) \(.url)"' <<< "$1"; }
asks() { seen "$1" | jq --arg u "$2" '[.[] | select(.url == $u)] | length'; }

scout_of() { sql "SELECT persona_id FROM site_scouts WHERE site = '$1'"; }
# address <persona id>: the address its proxy leaves by.
address() {
    local service
    service="$(sql "SELECT x.host FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE p.id = '$1'")"
    if [ -z "${service}" ]; then echo "no-persona"; return 0; fi
    docker inspect --format "{{(index .NetworkSettings.Networks \"qa-${WORLD}_default\").IPAddress}}" "$(_container "${service}")"
}
personas() {
    note "personas (id|proxy|engine|state): $(sql "SELECT p.id, x.host, p.engine, p.state FROM personas p JOIN proxies x ON x.id = p.proxy_id ORDER BY x.host, p.created_at" | tr '\n' ';')"
    note "addresses: proxy-a $(_address_of proxy-a), proxy-b $(_address_of proxy-b), proxy-c $(_address_of proxy-c)"
}
_address_of() { docker inspect --format "{{(index .NetworkSettings.Networks \"qa-${WORLD}_default\").IPAddress}}" "$(_container "$1")"; }

# crawl <host> <seed path> [more members]: starts a crawl with sitemaps.
crawl() {
    job "{\"type\":\"crawl\",\"seeds\":[\"$(url "$1" "$2")\"],\"use_sitemaps\":true,\"max_depth\":0,\"max_pages\":10,\"defaults\":{\"level\":2}${3:+,$3}}"
    [ -n "${JOB}" ] || { fail "a crawl of $1 was accepted" "HTTP ${STATUS} ${BODY}"; finish; }
}
# crawled: waits for the crawl's end and says how it went; leaves it in BODY.
crawled() {
    job_end "${JOB}" 300
    note "$(value '"\(.state) ended=\(.crawl.ended) pages=\(.crawl.pages) sitemaps=\([.crawl.sitemaps[]? | "\(.url) \(.state) \(.urls)"])"')"
}
# file_state <path>: of the crawl in BODY.
file_state() { value ".crawl.sitemaps[] | select(.url | endswith(\":8091$1\")) | .state"; }

# at <url> <level> [more]: one fetch, said in one line.
at() {
    fetch "$@"
    note "level $2 $1: HTTP ${STATUS} $(value '"\(.outcome) reason=\(.reason) retry_at=\(.retry_at) code=\(.code) constraint=\(.constraint)"') in ${TOOK} s"
}

SESSIONS=()
# open_session <json>: leaves SID and HOLDER (its persona's id).
open_session() {
    call POST /v1/sessions "$1"
    SID="$(value '.id // empty')" HOLDER=''
    if [ -z "${SID}" ]; then note "no session: HTTP ${STATUS} ${BODY}"; return 0; fi
    SESSIONS+=("${SID}")
    HOLDER="$(sql "SELECT persona_id FROM sessions WHERE id = '${SID}'")"
}
# session_of <persona>: opens sessions for no host until one is that persona's.
session_of() {
    local i
    for i in 1 2 3 4 5 6; do
        open_session '{}'
        if [ "${HOLDER}" = "$1" ]; then return 0; fi
    done
    return 1
}
end_sessions() {
    local one
    for one in "${SESSIONS[@]}"; do call DELETE "/v1/sessions/${one}"; done
    SESSIONS=()
}
no_robots() {
    equal "19: no site was asked for /robots.txt (world ${WORLD})" \
        "$(pages_seen | jq '[.[] | select(.url | startswith("/robots.txt"))] | length')" 0
}

personas

echo "==> page-a.test: a crawl with a named sitemap, an index, and a file the index names that is not there"
A=page-a.test
for path in /start /start2 /p/named /p/one /p/two; do html "${A}" "${path}"; done
xml "${A}" /named.xml "$(urlset "${A}" /p/named)"
xml "${A}" /sitemap.xml "$(sitemaps "${A}" /map-1.xml /map-gone.xml)"
xml "${A}" /map-1.xml "$(urlset "${A}" /p/one /p/two)"
crawl "${A}" /start "\"sitemaps\":[\"$(url "${A}" /named.xml)\"]"
crawled
log="$(seen "${A}")"
show "${log}"
S="$(scout_of "${A}")"
SA="$(address "${S}")"
note "scout of ${A}: ${S} at ${SA}; sitemaps asked by: $(from "${log}" "${MAP}"); pages by: $(from "${log}" "${PAGE}")"
check "1: the four sitemap files were asked before the first of the four pages" \
    "[to_entries[] | select(.value | ${MAP}) | .key] as \$m | [to_entries[] | select(.value | ${PAGE}) | .key] as \$p | (\$m | length) == 4 and (\$p | length) == 4 and (\$m | max) < (\$p | min)" "${log}"
equal "2: all sitemap files were asked from the scout's address" "$(from "${log}" "${MAP}")" "${SA}"
check "2: and that address asked for no page" "[.[] | select((.from == \"${SA}\") and ${PAGE})] == []" "${log}"
check "3: the named file was asked before /sitemap.xml" \
    '(map(.url) | index("/named.xml")) < (map(.url) | index("/sitemap.xml"))' "${log}"
equal "4: the crawl succeeded" "$(value .state)" succeeded
equal "4: the files: named, /sitemap.xml, map-1, map-gone" \
    "$(file_state /named.xml) $(file_state /sitemap.xml) $(file_state /map-1.xml) $(file_state /map-gone.xml)" "read index read missing"
call GET "/v1/jobs/${JOB}/items"
check "4: three items say that a sitemap named them" '[.items[] | select(.crawl.found_by == "sitemap")] | length == 3'

echo "==> fetches of the same site at levels 1, 2 and 3"
mark="$(jq length <<< "$(seen "${A}")")"
for level in 1 2 3; do
    for n in 1 2 3; do
        html "${A}" "/f/l${level}-${n}"
        at "$(url "${A}" "/f/l${level}-${n}")" "${level}"
        check "5: the fetch /f/l${level}-${n} was answered" '.outcome == "ok"'
    done
done
after="$(seen "${A}" | jq -c ".[${mark}:]")"
show "${after}"
check "5: none of the fetches at levels 1 to 3 left by the scout's address" \
    "([.[] | select(.url | startswith(\"/f/\"))] | length) >= 9 and ([.[] | select(.from == \"${SA}\" and (.url | startswith(\"/f/\")))] | length) == 0" "${after}"

echo "==> and at level 0"
html "${A}" /f/plain
at "$(url "${A}" /f/plain)" 0
check "6: the level 0 fetch was answered" '.outcome == "ok"'
equal "6: it left by the scout's address" "$(from "$(seen "${A}")" '.url == "/f/plain"')" "${SA}"

echo "==> sessions opened for the site"
for n in 1 2 3 4; do
    open_session "{\"domain\":\"${A}\"}"
    html "${A}" "/f/s${n}"
    at "$(url "${A}" "/f/s${n}")" 2 "\"session_id\":\"${SID}\""
    by="$(from "$(seen "${A}")" ".url == \"/f/s${n}\"")"
    note "session ${n} (${SID}): persona ${HOLDER}, asked by ${by}"
    check "7: the fetch of session ${n} was answered" '.outcome == "ok"'
    equal "7: session ${n} is not the scout's, and its fetch did not leave by the scout's address" \
        "$([ -n "${HOLDER}" ] && [ "${HOLDER}" != "${S}" ] && [ -n "${by}" ] && [ "${by}" != "${SA}" ] && echo yes)" yes
done

echo "==> a session for no host that holds the scout"
if session_of "${S}"; then
    html "${A}" /f/own
    at "$(url "${A}" /f/own)" 2 "\"session_id\":\"${SID}\""
    problem 409 session_persona_conflict "8: a fetch of the site in the scout's session is refused"
    equal "8: the refusal names the constraint" "$(value .constraint)" site.scout
    equal "8: and the site was not asked" "$(asks "${A}" /f/own)" 0
else
    not_met "8: no session came to hold the scout ${S}"
fi
end_sessions

echo "==> a second crawl of the site"
mark="$(jq length <<< "$(seen "${A}")")"
crawl "${A}" /start2
crawled
after="$(seen "${A}" | jq -c ".[${mark}:]")"
show "${after}"
equal "9: the site's scout is the same" "$(scout_of "${A}")" "${S}"
equal "9: the second crawl's sitemaps came from the same address" "$(from "${after}" "${MAP}")" "${SA}"

echo "==> page-b.test: the admin gives the site another scout"
B=page-b.test
for path in /start /p/one /f/prev /f/plain; do html "${B}" "${path}"; done
xml "${B}" /sitemap.xml "$(urlset "${B}" /p/one)"
crawl "${B}" /start
crawled
log="$(seen "${B}")"
show "${log}"
OLD_SCOUT="$(scout_of "${B}")"
OLD_AT="$(address "${OLD_SCOUT}")"
READER_AT="$(from "${log}" "${PAGE}")"
note "scout of ${B}: ${OLD_SCOUT} at ${OLD_AT}; its pages were read by ${READER_AT}"
call POST "/v1/admin/sites/www.${B}/scout" '' "$(admin)"
note "the admin's call: HTTP ${STATUS} ${BODY}"
expect 200 "10: the admin's call by a host of the site"
equal "10: it names the site" "$(value .site)" "${B}"
equal "10: and the scout before" "$(value .previous)" "${OLD_SCOUT}"
NEW="$(value .scout)"
NEW_AT="$(address "${NEW}")"
equal "10: the new scout is another persona, not the one that read the site" \
    "$([ "${NEW}" != "${OLD_SCOUT}" ] && [ "${NEW_AT}" != "${READER_AT}" ] && [ "${NEW_AT}" != no-persona ] && echo yes)" yes
audited() { sql "SELECT target, outcome, details FROM audit_events WHERE action = 'admin.site.scout'" | grep --quiet "^${B}|success|"; }
until_true 20 "10: the audit trail has the call" audited
[ "${HELD}" = false ] || pass "10: the audit trail has the call"
note "audit: $(sql "SELECT target, outcome, details FROM audit_events WHERE action = 'admin.site.scout'" | tr '\n' ';')"

mark="$(jq length <<< "$(seen "${B}")")"
crawl "${B}" /start
crawled
at "$(url "${B}" /f/plain)" 0
after="$(seen "${B}" | jq -c ".[${mark}:]")"
show "${after}"
equal "11: the next sitemaps came from the new scout's address" "$(from "${after}" "${MAP}")" "${NEW_AT}"
check "11: which asked for no page of the crawl" "[.[] | select(.from == \"${NEW_AT}\" and ((.url == \"/start\") or (.url | startswith(\"/p/\"))))] == []" "${after}"
equal "11: level 0 leaves by the new scout's address" "$(from "${after}" '.url == "/f/plain"')" "${NEW_AT}"

if session_of "${OLD_SCOUT}"; then
    at "$(url "${B}" /f/prev)" 2 "\"session_id\":\"${SID}\""
    check "12: the scout before reads the site in its session" '.outcome == "ok"'
    equal "12: from its own address" "$(from "$(seen "${B}")" '.url == "/f/prev"')" "${OLD_AT}"
    call POST "/v1/admin/sites/${B}/scout" '' "$(admin)"
    note "the admin's call when both others have read the site: HTTP ${STATUS} ${BODY}"
    problem 409 no_matching_persona "13: nobody else may ask"
    equal "13: the site keeps its scout" "$(scout_of "${B}")" "${NEW}"
else
    not_met "12, 13: no session came to hold the scout before, ${OLD_SCOUT}"
fi
end_sessions

echo "==> page-c.test: the scout is retired while the crawl reads the sitemaps"
C=page-c.test
for path in /start /p/c1 /p/c2 /p/c3; do html "${C}" "${path}"; done
xml "${C}" /sitemap.xml "$(sitemaps "${C}" /map-1.xml /map-2.xml /map-3.xml)"
xml "${C}" /map-1.xml "$(urlset "${C}" /p/c1)" 8000
xml "${C}" /map-2.xml "$(urlset "${C}" /p/c2)"
xml "${C}" /map-3.xml "$(urlset "${C}" /p/c3)"
crawl "${C}" /start
under_way() { [ "$(asks "${C}" /map-1.xml)" -ge 1 ]; }
until_true 90 "the first file of the index is under way" under_way
GONE="$(scout_of "${C}")"
GONE_AT="$(address "${GONE}")"
note "scout of ${C}: ${GONE} at ${GONE_AT}; retiring it"
note "$(cli persona retire "${GONE}" 2>&1 | tail -n 3)"
equal "14: the scout is retired" "$(sql "SELECT state FROM personas WHERE id = '${GONE}'")" retired
mark="$(jq length <<< "$(seen "${C}")")"
in_time=yes
if [ "$(asks "${C}" /map-2.xml)" != 0 ]; then in_time=no; not_met "14, 15: the retirement came after the second file was asked for"; fi
crawled
log="$(seen "${C}")"
show "${log}"
personas
note "scout of ${C} now: $(scout_of "${C}")"
equal "14: the crawl succeeded" "$(value .state)" succeeded
check "14: no file stays waiting" '[.crawl.sitemaps[] | select(.state == "waiting")] == []'
check "14: every page was asked once" \
    "[.[] | select(${PAGE}) | .url] | (length >= 1) and (length == (unique | length))" "${log}"
if [ "${in_time}" = yes ]; then
    states="$(file_state /map-2.xml) $(file_state /map-3.xml)"
    by="$(from "$(jq -c ".[${mark}:]" <<< "${log}")" "${MAP}")"
    note "the files asked after the retirement: ${states}, by: ${by:-nobody}"
    equal "15: with a persona to spare the other files are read, not given up" "${states}" "read read"
    if [ -n "${by}" ]; then
        equal "15: they were asked from one address" "$(wc -w <<< "${by}" | tr -d ' ')" 1
        check "15: which asked for no page of the site" "[.[] | select(.from == \"${by%% *}\" and ${PAGE})] == []" "${log}"
    fi
    check "15: the pages the read files name were read" \
        '[.[] | .url] | (index("/p/c2") != null) and (index("/p/c3") != null)' "${log}"
fi

echo "==> page-d.test: the scout whose proxy is the level 0 exit is retired"
ready 200 3
D=page-d.test
for path in /f/a /f/b /f/c; do html "${D}" "${path}"; done
at "$(url "${D}" /f/a)" 0
check "20: a level 0 fetch of a new site is answered" '.outcome == "ok"'
GONE="$(scout_of "${D}")"
note "scout of ${D}: ${GONE} at $(address "${GONE}"); retiring it"
note "$(cli persona retire "${GONE}" 2>&1 | tail -n 3)"
retired="${SECONDS}"
at "$(url "${D}" /f/b)" 0
note "$((SECONDS - retired)) s after the retirement; site_scouts says $(scout_of "${D}")"
check "20: the first level 0 fetch after the retirement is answered, by a new scout" '.outcome == "ok"'
again() { fetch "$(url "${D}" /f/c)" 0 && [ "$(value .outcome)" = ok ]; }
until_true 90 "a level 0 fetch of the site is answered after the retirement" again
now_scout="$(scout_of "${D}")"
note "$((SECONDS - retired)) s after the retirement: HTTP ${STATUS} $(value '"\(.outcome) \(.reason)"'), scout ${now_scout}, asked by $(from "$(seen "${D}")" '.url == "/f/c"')"
equal "20: in the end level 0 leaves by the address of the scout the site has" \
    "$(from "$(seen "${D}")" '.url == "/f/c"')" "$(address "${now_scout}")"
no_robots

echo "==> one persona alone"
WORLD=one
if ! up KAGE__PROXIES__STATIC_LIST=proxy-a:3128:provider-a:e2e-only-a:DE QA_PERSONAS=1; then
    not_met "16 to 18: the world with one persona did not come up"
    finish
fi
personas
must equal "there is one persona" "$(sql "SELECT count(*) FROM personas WHERE retired_at IS NULL")" 1
html "${A}" /start
xml "${A}" /named.xml "$(urlset "${A}" /p/named)"
xml "${A}" /sitemap.xml "$(urlset "${A}" /p/one)"
crawl "${A}" /start "\"sitemaps\":[\"$(url "${A}" /named.xml)\"]"
crawled
log="$(seen "${A}")"
show "${log}"
equal "16: the crawl succeeded" "$(value .state)" succeeded
check "16: both files say no_scout" '[.crawl.sitemaps[].state] == ["no_scout", "no_scout"]'
check "16: none was asked for" "[.[] | select(${MAP})] == []" "${log}"
equal "16: and the page was read" "$(asks "${A}" /start)" 1

html "${B}" /f/plain
at "$(url "${B}" /f/plain)" 0
note "scout of ${B}: $(scout_of "${B}")"
check "17: level 0 of a site ends provider_error, plain_exit_unavailable" \
    '.outcome == "provider_error" and .reason == "plain_exit_unavailable"'
equal "17: and the site was not asked" "$(asks "${B}" /f/plain)" 0

call POST "/v1/admin/sites/${C}/scout" '' "$(admin)"
note "the admin's call with one persona: HTTP ${STATUS} ${BODY}"
problem 409 no_matching_persona "18: nobody may be made the scout"
no_robots
finish
