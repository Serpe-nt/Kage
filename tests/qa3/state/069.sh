#!/usr/bin/env bash
# try: two pages a day and persona, two personas in two zones: the hand-over, the refusal, a session, a job that pauses, a restart
# limit: 15m
#
# page-a.test and page-c.test have a pacing of their own: two pages a day and
# persona, one visitor. The two personas live in two time zones, so their
# days end at two moments: the pool may read again at the first, a session at
# the midnight of its own persona. page-b.test keeps the pace of the world.
# Not waited for: the midnight itself.
# The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

# Two zones whose midnights are not within the try's time: another one of the
# same kind where one of them is near.
to_midnight() {
    local h m s
    read -r h m s <<< "$(TZ="$1" date '+%H %M %S')"
    echo $((86400 - 10#$h * 3600 - 10#$m * 60 - 10#$s))
}
US_ZONE=America/New_York US_CITY='New York' US_AT='40.7128,-74.0060'
if [ "$(to_midnight "${US_ZONE}")" -lt 1500 ]; then
    US_ZONE=America/Anchorage US_CITY=Anchorage US_AT='61.2181,-149.9003'
fi
EU=RO EU_LOCALE=ro-RO EU_ZONE=Europe/Bucharest EU_CITY=Bucharest EU_AT='44.4268,26.1025'
if [ "$(to_midnight "${EU_ZONE}")" -lt 1500 ]; then
    EU=PT EU_LOCALE=pt-PT EU_ZONE=Atlantic/Azores EU_CITY='Ponta Delgada' EU_AT='37.7412,-25.6756'
fi

# The pool is a declared list of two entries, and the world's lookup places
# each proxy where its entry says it is.
zones="$(mktemp)"
cat > "${zones}" <<YAML
services:
  kage:
    environment:
      KAGE__PROXIES__STATIC_LIST: |
        proxies:
          - {id: west, host: proxy-a, port: 3128, username: provider-a, password: e2e-only-a, country: US, locale: en-US, timezone: ${US_ZONE}}
          - {id: east, host: proxy-b, port: 3128, username: provider-b, password: e2e-only-b, country: ${EU}, locale: ${EU_LOCALE}, timezone: ${EU_ZONE}}
  world:
    command: [/e2e/world.mjs, echo, --port, "8089", --places, "proxy-a|US|${US_CITY}|${US_ZONE}|${US_AT};proxy-b|${EU}|${EU_CITY}|${EU_ZONE}|${EU_AT}"]
YAML
chmod a+r "${zones}"

up QA_PERSONAS=2 "--overlay=${zones}" || exit 3

people="$(cli persona list --json | jq --raw-output '[.personas[] | select(.ready) | "\(.country) \(.timezone)"] | sort | join(", ")')"
note "the personas: ${people}"
wanted="$(printf '%s\n' "US ${US_ZONE}" "${EU} ${EU_ZONE}" | sort | paste --serial --delimiters=, | sed 's/,/, /')"
if [ "${people}" != "${wanted}" ]; then
    not_met "two personas in the two declared zones (wanted ${wanted}, got ${people})"
    finish
fi

cat >> "$(policies)/pacing-profiles.yaml" <<'YAML'

two:
  gap_ms: { dist: uniform, min: 300, max: 1200 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 2
  domain_concurrency: 1
  domain_rpm: 300
YAML
add_rules <<'YAML'
  page-a.test: { pacing: two, min_dwell: 500ms }
  page-c.test: { pacing: two, min_dwell: 500ms }
YAML
for host in page-a.test page-b.test page-c.test; do
    page "{\"host\":\"${host}\",\"path\":\"/robots.txt\",\"status\":404,\"body\":\"none\"}" || exit 3
    page "{\"host\":\"${host}\",\"path\":\"/favicon.ico\",\"status\":404,\"body\":\"none\"}" || exit 3
    page "{\"host\":\"${host}\",\"path\":\"*\",\"status\":200,\"body\":\"<h1>A page</h1><p>A page with some words to read, and a few more of them.</p>\"}" || exit 3
done

# The next midnight of a zone, in seconds since 1970, by the database's clock.
midnight() {
    sql "SELECT floor(extract(epoch FROM ((date_trunc('day', now() AT TIME ZONE '$1') + interval '1 day') AT TIME ZONE '$1')))::bigint"
}
US_MIDNIGHT="$(midnight "${US_ZONE}")"
EU_MIDNIGHT="$(midnight "${EU_ZONE}")"
FIRST="${US_MIDNIGHT}"
if [ "${EU_MIDNIGHT}" -lt "${FIRST}" ]; then FIRST="${EU_MIDNIGHT}"; fi
iso() { date --utc --date="@$1" +%Y-%m-%dT%H:%M:%SZ; }
note "next midnight of ${US_ZONE}: $(iso "${US_MIDNIGHT}"), of ${EU_ZONE}: $(iso "${EU_MIDNIGHT}"); now $(date --utc +%Y-%m-%dT%H:%M:%SZ)"
# <a time of the API> <seconds since 1970>: "yes" when they are within 5 s.
same_moment() {
    local got
    if [ -z "$1" ] || [ "$1" = null ]; then echo "no time"; return; fi
    got="$(date --date="$1" +%s)"
    if [ $((got - $2)) -ge -5 ] && [ $((got - $2)) -le 5 ]; then echo yes; else echo "no: $1, not $(iso "$2")"; fi
}

SUMMARY='"\(.outcome) reason=\(.reason) status=\(.status) retry_at=\(.retry_at) attempts=\(.attempts | length) persona=\(.persona.country?) pacing=\(.pacing.applied?) advisories=\(.advisories // [] | tojson)"'
# <host> <path> [more members]: one page at level 2, and its line in the log.
read_page() {
    fetch "http://$1:8091/$2" 2 "${3:-}"
    note "$1 /$2: HTTP ${STATUS} in ${TOOK} s: $(value "${SUMMARY}")"
}
# <host>: country|zone|count|the day counted|that zone's day now, one line each.
counts() {
    sql "SELECT p.country, p.timezone, s.requests_today, s.counter_day, (now() AT TIME ZONE p.timezone)::date FROM persona_domain_state s JOIN personas p ON p.id = s.persona_id WHERE s.domain = '$1' ORDER BY p.country"
}
# What counts() of a spent host says, the day aside: two for each.
spent="$(printf '%s\n' "US|${US_ZONE}|2" "${EU}|${EU_ZONE}|2" | sort)"

# --- four pages: two by each -----------------------------------------------
day_utc="$(date --utc +%F)"
readers=''
for n in 1 2 3 4; do
    read_page page-a.test "a${n}"
    if [ "${n}" = 1 ]; then must check "the pacing of two pages a day is in force" '.pacing.applied == "two"'; fi
    check "1. page /a${n} is read" '.outcome == "ok"'
    readers="${readers}$(value .persona.country) "
    case "${n}" in
    1 | 2) check "3. page /a${n} is within two a day: no advisory" '.advisories == null' ;;
    3)
        if [ "$(date --utc +%F)" != "${day_utc}" ]; then
            not_met "3. midnight UTC passed, the key's count of the day began again"
        else
            check "3. the third page says it is over one visitor's day: days >= 2, 2 a day, 2 read today" \
                '[.advisories[]? | select(.code == "volume_over_a_day") | .sites[] | select(.site == "page-a.test")]
                 | length == 1 and .[0].days >= 2 and .[0].pages_per_visitor_per_day == 2 and .[0].read_today == 2'
        fi
        ;;
    esac
done
equal "1. the four pages were read two by each persona (countries of the readers)" \
    "$(tr ' ' '\n' <<< "${readers}" | sed '/^$/d' | sort | uniq --count | awk '{ print $2 "=" $1 }' | paste --serial --delimiters=' ')" \
    "$(printf '%s\n' "US=2" "${EU}=2" | sort | paste --serial --delimiters=' ')"
# The control for every "nothing reached the site" below.
equal "1. the site's log has the page that was read" "$([ "$(asked /a1)" -ge 1 ] && echo yes || echo no)" yes
rows="$(counts page-a.test)"
note "page-a.test (country|zone|requests_today|counter_day|today there):"$'\n'"${rows}"
equal "1. the database counts two for each persona, no more" "$(cut -d '|' -f 1-3 <<< "${rows}" | sort)" "${spent}"
equal "2. counter_day is the day of the persona's own zone" \
    "$(awk -F '|' '$4 == $5 { n++ } END { print n + 0 }' <<< "${rows}")" 2

# --- both spent: refused at once --------------------------------------------
for n in 5 6; do
    read_page page-a.test "a${n}"
    check "4. /a${n} is refused as no_persona, with no attempt" \
        '.outcome == "provider_error" and .reason == "no_persona" and (.attempts | length) == 0'
    equal "4. /a${n} is answered at once (took ${TOOK} s, within 10)" "$(awk -v t="${TOOK}" 'BEGIN { print (t < 10) ? "yes" : "no" }')" yes
    equal "4. nothing of /a${n} reached the site" "$(asked "/a${n}")" 0
    equal "5. /a${n}: retry_at is the first of the two midnights" "$(same_moment "$(value .retry_at)" "${FIRST}")" yes
done

# --- the cap is the host's --------------------------------------------------
read_page page-b.test b1
check "6. another host is read by personas that are spent on page-a.test" '.outcome == "ok"'

# --- a session waits for its own persona ------------------------------------
seen=''
for n in 1 2; do
    call POST /v1/sessions '{}'
    note "session ${n}: HTTP ${STATUS} $(value '"\(.id) persona=\(.persona.country)"')"
    session="$(value '.id // empty')"
    country="$(value '.persona.country // empty')"
    seen="${seen}${country} "
    if [ -z "${session}" ]; then fail "7. a session is opened" "HTTP ${STATUS} ${BODY}"; continue; fi
    own="${EU_MIDNIGHT}"
    if [ "${country}" = US ]; then own="${US_MIDNIGHT}"; fi
    read_page page-a.test "s${n}" "\"session_id\":\"${session}\""
    check "7. the session of the ${country} persona is refused as no_persona, with no attempt" \
        '.outcome == "provider_error" and .reason == "no_persona" and (.attempts | length) == 0'
    equal "7. nothing of it reached the site" "$(asked "/s${n}")" 0
    equal "7. its retry_at is the midnight of its own persona (${country}, $(iso "${own}"))" "$(same_moment "$(value .retry_at)" "${own}")" yes
done
equal "7. the two sessions had the two personas" \
    "$(tr ' ' '\n' <<< "${seen}" | sed '/^$/d' | sort | paste --serial --delimiters=' ')" \
    "$(printf '%s\n' US "${EU}" | sort | paste --serial --delimiters=' ')"

# --- jobs ---------------------------------------------------------------------
# <id> <seconds>: until the job is paused or has ended. Leaves it in BODY.
settled() {
    local end=$((SECONDS + $2))
    while :; do
        call GET "/v1/jobs/$1"
        case "$(value .state)" in
        paused | succeeded | partial | failed | cancelled) return 0 ;;
        esac
        [ "${SECONDS}" -lt "${end}" ] || return 0
        sleep 1
    done
}
items_of() {
    call GET "/v1/jobs/$1/items"
    note "items (seq state not_before error outcome):"$'\n'"$(value '.items[] | "\(.seq) \(.state) \(.not_before) \(.error) \(.outcome)"')"
}

job '{"type":"batch","defaults":{"level":2},"urls":["http://page-a.test:8091/j1","http://page-a.test:8091/j2"]}'
SPENT_JOB="${JOB}"
if [ -n "${SPENT_JOB}" ]; then
    settled "${SPENT_JOB}" 60
    note "job on the spent host: $(value '"\(.state) paused=\(.paused | tojson) items=\(.items | tojson)"')"
    check "8. the job on the spent host is paused as no_persona" '.state == "paused" and .paused.reason == "no_persona"'
    check "8. none of its items failed" '.items.failed == 0 and .items.pending == 2'
    equal "8. paused.until is the first midnight" "$(same_moment "$(value .paused.until)" "${FIRST}")" yes
    equal "8. nothing of it reached the site" "$(($(asked /j1) + $(asked /j2)))" 0
    items_of "${SPENT_JOB}"
else
    fail "8. a job on the spent host is accepted" "HTTP ${STATUS} ${BODY}"
fi

urls=''
for n in 1 2 3 4 5 6; do urls="${urls:+${urls},}\"http://page-c.test:8091/c${n}\""; done
job "{\"type\":\"batch\",\"defaults\":{\"level\":2},\"urls\":[${urls}]}"
LONG_JOB="${JOB}"
if [ -n "${LONG_JOB}" ]; then
    note "as accepted: $(value '.advisories // [] | tojson')"
    settled "${LONG_JOB}" 120
    note "job of six pages: $(value '"\(.state) paused=\(.paused | tojson) items=\(.items | tojson)"')"
    check "9. it read four pages, two are left, none failed" '.items.succeeded == 4 and .items.pending == 2 and .items.failed == 0'
    check "9. it is paused as no_persona" '.state == "paused" and .paused.reason == "no_persona"'
    equal "9. paused.until is the first midnight" "$(same_moment "$(value .paused.until)" "${FIRST}")" yes
    check "10. the job keeps its advisory: six pages at two a day and one visitor are 3 days" \
        '[.advisories[]? | select(.code == "volume_over_a_day") | .sites[] | select(.site == "page-c.test")]
         | length == 1 and .[0].days == 3 and .[0].pages == 6 and .[0].visitors == 1 and .[0].pages_per_visitor_per_day == 2'
    items_of "${LONG_JOB}"
    rows="$(counts page-c.test)"
    note "page-c.test (country|zone|requests_today|counter_day|today there):"$'\n'"${rows}"
    equal "9. two pages by each persona" "$(cut -d '|' -f 1-3 <<< "${rows}" | sort)" "${spent}"
    equal "9. the pages left were not asked of the site" "$(($(asked /c5) + $(asked /c6)))" 0
else
    fail "9. a job of six pages is accepted" "HTTP ${STATUS} ${BODY}"
fi

# --- the count is kept over a restart ----------------------------------------
svc restart kage
must ready 180 2
read_page page-a.test r1
check "11. after a restart the fetch is refused as before" \
    '.outcome == "provider_error" and .reason == "no_persona" and (.attempts | length) == 0'
equal "11. nothing of it reached the site" "$(asked /r1)" 0
equal "11. retry_at is still the first midnight" "$(same_moment "$(value .retry_at)" "${FIRST}")" yes
for id in "${SPENT_JOB}" "${LONG_JOB}"; do
    if [ -z "${id}" ]; then continue; fi
    call GET "/v1/jobs/${id}"
    note "job ${id} after the restart: $(value '"\(.state) paused=\(.paused | tojson) items=\(.items | tojson)"')"
    check "11. the job is still paused, nothing failed" '.state == "paused" and .items.failed == 0 and .items.pending == 2'
    equal "11. and until the first midnight" "$(same_moment "$(value .paused.until)" "${FIRST}")" yes
done
equal "11. nothing of the jobs' pages left has reached the sites" "$(($(asked /j1) + $(asked /j2) + $(asked /c5) + $(asked /c6)))" 0

finish
