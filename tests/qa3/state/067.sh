#!/usr/bin/env bash
# try: sixty synchronous fetches whose callers hang up at random moments: what stays open, what the sites were asked, what the days count
# limit: 20m
#
# Eight at a time under a key that may have eight in flight, at the levels 0 to 3, some in two
# sessions. Level 0 reads page-e and page-f only, so that its exit keeps no persona from the sites
# of the levels 1 to 3. The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

SEED="${SEED:-67067}"
RANDOM="${SEED}"
note "seed ${SEED}"

# await <seconds> <command ...>: true once the command succeeds.
await() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
# at_most <a> <b>: a <= b, both decimals.
at_most() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a <= b) }'; }

up || exit 3
client_key fetch,sessions '"requests_per_minute":6000,"max_concurrent":8' || exit 3

words='<title>A page</title><h1>A page</h1><p>Sixtyseven words here, and a few more, so that it reads like a page of a small site.</p><p>A second paragraph says nothing new and is here to be read.</p>'
page "{\"path\":\"/h067/a\",\"body\":\"${words}\"}" || exit 3
page "{\"path\":\"/h067/b\",\"body\":\"${words}\",\"delay_ms\":2500}" || exit 3
page "{\"path\":\"/h067/c\",\"body\":\"${words}\",\"delay_ms\":6000}" || exit 3

for s in a b; do
    call POST /v1/sessions "{\"id\":\"s067${s}\",\"domain\":\"page-${s}.test\"}"
    must expect 201 "the session s067${s} is open"
done

work="$(mktemp --directory)"
: > "${work}/plan"
hosts=(a b c d)
plain_hosts=(e f)
pages=(a b c)
for n in $(seq 1 60); do
    level=$((RANDOM % 4))
    session=-
    if [ "${level}" -eq 0 ]; then host="${plain_hosts[RANDOM % 2]}"; else host="${hosts[RANDOM % 4]}"; fi
    if [ "${level}" -ge 2 ] && [ $((RANDOM % 4)) -eq 0 ]; then
        host="${hosts[RANDOM % 2]}"
        session="s067${host}"
    fi
    path="${pages[RANDOM % 3]}"
    r=$((RANDOM % 10))
    if [ "${r}" -lt 3 ]; then ms=$((20 + RANDOM % 280)); elif [ "${r}" -lt 6 ]; then ms=$((300 + RANDOM % 2700)); else ms=$((3000 + RANDOM % 9000)); fi
    echo "${n} ${level} ${session} http://page-${host}.test:8091/h067/${path}?n=${n} ${ms}" >> "${work}/plan"
done

# body <url> <level> <session or ->
body() {
    local json="{\"url\":\"$1\",\"level\":$2"
    if [ "$3" != - ]; then json+=",\"session_id\":\"$3\""; fi
    if [ "$2" -eq 3 ]; then json+=',"behavior":{"scroll_depth":0,"dwell_ms":2000}'; fi
    echo "${json}}"
}
token="$(client)"
address="$(base)"
# leaver <n> <level> <session> <url> <ms>: a caller that leaves after that long unless it is
# answered before. Writes: HTTP code, curl's exit code, when it was gone.
leaver() {
    local code rc=0 limit
    limit="$((${5} / 1000)).$(printf '%03d' $((${5} % 1000)))"
    code="$(curl --silent --max-time "${limit}" --output "${work}/$1.body" --write-out '%{http_code}' --request POST \
        --header "Authorization: Bearer ${token}" --header 'Content-Type: application/json' \
        --data-binary "$(body "$4" "$2" "$3")" "${address}/v1/fetch")" || rc=$?
    echo "${code} ${rc} $(date +%s.%N)" > "${work}/$1.said"
}
metrics() { call GET /metrics '' "$(admin)"; [ "${STATUS}" = 200 ]; }
# The scrape itself is one request in flight.
callers_gone() {
    metrics || return 1
    local gauge
    gauge="$(awk '$1 == "kage_api_requests_in_flight" { print $2 }' <<< "${BODY}")"
    [ -n "${gauge}" ] && at_most "${gauge}" 1
}

echo "==> sixty callers, eight at a time; the next eight come as soon as the last eight are gone"
stuck=''
for start in 1 9 17 25 33 41 49 57; do
    while read -r n level session url ms; do
        leaver "${n}" "${level}" "${session}" "${url}" "${ms}" &
    done < <(sed -n "${start},$((start + 7))p" "${work}/plan")
    wait
    await 10 callers_gone || stuck+="after the batch from ${start}: $(grep '^kage_api_requests_in_flight ' <<< "${BODY}"); "
done
equal "10 kage_api_requests_in_flight comes down within 10 s of the callers leaving" "${stuck}" ''

refused=''
others=''
for n in $(seq 1 60); do
    read -r code rc at < "${work}/${n}.said"
    if [ "${code}" = 429 ]; then refused+="${n}: $(head -c 300 "${work}/${n}.body"); "; fi
    if [ "${code}" != 200 ] && [ "${code}" != 000 ] && [ "${code}" != 429 ]; then others+="${n}: ${code} $(head -c 300 "${work}/${n}.body"); "; fi
    # 28: curl's own limit ran out. Anything else and the server ended it.
    if [ "${rc}" -ne 0 ] && [ "${rc}" -ne 28 ]; then others+="${n}: curl ${rc}, code ${code}; "; fi
done
equal "8 no fetch was refused (429) for the slots of callers who had left" "${refused}" ''
equal "9 a caller that stayed was not turned away" "${others}" ''

open_now() { sql "SELECT count(*) FROM requests WHERE api_key_id IS NOT NULL AND finished_at IS NULL"; }
all_ended() { [ "$(open_now)" = 0 ]; }
began="${SECONDS}"
await 240 all_ended
note "open requests $((SECONDS - began)) s after the last caller left: $(open_now)"
equal "1 no request is left open within 240 s of the last caller leaving" "$(open_now)" 0

# The sum of the gauges of what waits and what is in flight, and how many lines said it.
busy() {
    metrics || { echo "no metrics"; return; }
    awk '/^kage_(queue_depth|scheduler_in_flight)[{]/ { sum += $NF; lines += 1 } END { if (lines) print sum + 0; else print "no such gauge" }' <<< "${BODY}"
}
idle() { [ "$(busy)" = 0 ]; }
await 60 idle
left_busy="$(busy)"
metrics && grep -E '^kage_(queue_depth|scheduler_in_flight|api_requests_in_flight)' <<< "${BODY}"
equal "10 nothing waits in the scheduler and nothing is in flight" "${left_busy}" 0

echo "==> the next fetches"
# next <what> <level> <session> <url> <seconds at most>
next() {
    CALL_LIMIT=120 call POST /v1/fetch "$(body "$4" "$2" "$3")"
    note "$1: HTTP ${STATUS} $(value '.outcome // .code') $(value '.reason // empty') after ${TOOK} s"
    equal "9 $1: the next fetch brings the page" "${STATUS} $(value .outcome)" "200 ok"
    equal "9 $1: and at once (at most $5 s)" "$(at_most "${TOOK}" "$5" && echo yes || echo "${TOOK} s")" yes
}
next "level 0" 0 - "http://page-e.test:8091/h067/a?n=next0" 15
next "level 1" 1 - "http://page-c.test:8091/h067/a?n=next1" 20
next "level 2" 2 - "http://page-d.test:8091/h067/a?n=next2" 45
next "level 3" 3 - "http://page-c.test:8091/h067/a?n=next3" 60
next "session s067a" 2 s067a "http://page-a.test:8091/h067/a?n=nextsa" 45
next "session s067b" 3 s067b "http://page-b.test:8091/h067/a?n=nextsb" 60
await 60 all_ended

echo "==> what is on record, against what the sites saw"
sql "SELECT r.url, r.id, r.finished_at IS NOT NULL, coalesce(res.outcome, '-'), coalesce(res.reason, '-'), count(a.id),
            coalesce(string_agg(a.outcome || ':' || coalesce(a.reason, '-'), ',' ORDER BY a.n), '-'),
            coalesce(extract(epoch FROM max(a.started_at)), 0), coalesce(extract(epoch FROM max(a.finished_at)), 0)
     FROM requests r LEFT JOIN results res ON res.request_id = r.id LEFT JOIN attempts a ON a.request_id = r.id
     WHERE r.api_key_id IS NOT NULL GROUP BY r.id, res.outcome, res.reason ORDER BY r.created_at" > "${work}/rows"
pages_seen | jq --raw-output '.[] | select(.url | startswith("/h067/")) | "http://\(.host):8091\(.url) \(.at)"' > "${work}/asked"
asks_of() { awk -v url="$1" '$1 == url { n += 1 } END { print n + 0 }' "${work}/asked"; }

waited=0
reading=0
bad1=''
bad2=''
bad3=''
bad4=''
bad5=''
bad6=''
bad9=''
echo "     n level session leaves_after_ms http curl | outcome reason attempts asks last_start_minus_left_s | id"
while IFS='|' read -r url id ended outcome reason attempts each started finished; do
    n="${url##*n=}"
    code=- rc=0 at=0 level=- session=- ms=-
    if [ -f "${work}/${n}.said" ]; then
        read -r code rc at < "${work}/${n}.said"
        read -r _ level session _ ms < <(sed -n "${n}p" "${work}/plan")
    fi
    asks="$(asks_of "${url}")"
    late=-
    if [ "${rc}" -ne 0 ] && [ "${attempts}" -gt 0 ]; then late="$(awk -v a="${started}" -v b="${at}" 'BEGIN { printf "%.2f", a - b }')"; fi
    echo "     ${n} ${level} ${session} ${ms} ${code} ${rc} | ${outcome} ${reason} ${each} ${asks} ${late} | ${id}"
    if [ "${ended}" != t ] || [ "${outcome}" = - ]; then bad1+="${n} (ended ${ended}, result ${outcome}); "; fi
    if [ "${attempts}" -eq 0 ]; then
        if [ "${outcome} ${reason}" != "provider_error cancelled" ] || [ "${asks}" -ne 0 ]; then bad2+="${n}: ${outcome} ${reason}, asked ${asks}, http ${code}; "; fi
        if [ "${rc}" -ne 0 ]; then waited=$((waited + 1)); fi
    else
        if [ "${outcome}" != ok ]; then
            if [ "${rc}" -ne 0 ]; then bad3+="${n}: ${outcome} ${reason} (${each}); "; else bad9+="${n}: ${outcome} ${reason} (${each}); "; fi
        fi
        if [ "${rc}" -ne 0 ] && at_most "${at}" "${finished}"; then reading=$((reading + 1)); fi
    fi
    if [ "${late}" != - ] && ! at_most "${late}" 2; then bad5+="${n}: an attempt began ${late} s after its caller left (${each}); "; fi
    if [ "${asks}" -ne "${attempts}" ]; then bad6+="${n}: attempts ${attempts} (${each}), asked ${asks}; "; fi
    call GET "/v1/results/${id}"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome) $(value '.reason // "-"')" != "${outcome} ${reason}" ]; then
        bad4+="${n}: HTTP ${STATUS} $(value '.outcome // .state // .code') $(value '.reason // "-"'), on record ${outcome} ${reason}; "
    elif [ "${outcome}" = ok ] && ! grep --quiet --fixed-strings 'Sixtyseven words' <<< "${BODY}"; then
        bad4+="${n}: ok, without the page's words; "
    fi
done < "${work}/rows"
# A page that a site was asked for and no request is on record for.
while read -r url; do
    grep --quiet --fixed-strings "${url}|" "${work}/rows" || bad6+="${url}: asked, with no request on record; "
done < <(awk '{ print $1 }' "${work}/asked" | sort -u)

note "requests on record: $(wc -l < "${work}/rows") of 66; callers who left with no attempt made: ${waited}, during an attempt: ${reading}"
[ "${waited}" -gt 0 ] || not_met "no caller left while its fetch waited"
[ "${reading}" -gt 0 ] || not_met "no caller left while its page was being fetched"
equal "1 every request is ended and has a result" "${bad1}" ''
equal "2 a fetch with no attempt ends cancelled and its page was never asked for" "${bad2}" ''
equal "3 a page that was being fetched when its caller left is finished: ok" "${bad3}" ''
equal "4 GET /v1/results/{id} is 200 for each, says what is on record, and has the page" "${bad4}" ''
equal "5 no attempt begins more than 2 s after its caller left" "${bad5}" ''
equal "6 each page was asked for once for each attempt on record" "${bad6}" ''
equal "9 every caller that stayed has the page" "${bad9}" ''

echo "==> the days of the personas ($(date -u +%FT%TZ))"
sql "SELECT domain, persona_id, requests_today, counter_day FROM persona_domain_state WHERE domain LIKE 'page-%.test' ORDER BY domain, persona_id"
for host in a b c d e f; do
    asked_there="$(grep --count "^http://page-${host}.test:8091/" "${work}/asked")"
    counted="$(sql "SELECT coalesce(sum(requests_today), 0) FROM persona_domain_state WHERE domain = 'page-${host}.test'")"
    case "${host}" in
    e | f) equal "7 page-${host} (level 0 only, asked ${asked_there} times): no persona's day counts it" "${counted}" 0 ;;
    *) equal "7 page-${host}: the personas' days count what the site was asked" "${counted}" "${asked_there}" ;;
    esac
done

equal "11 no job was made for a caller who left" "$(sql "SELECT count(*) FROM jobs")" 0
note "server errors in the log: $(klog | grep -c '"level":"ERROR"')"
klog | grep '"level":"ERROR"' | tail -n 8 | cut -c 1-600
rm -rf "${work}"
finish
