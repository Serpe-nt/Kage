#!/usr/bin/env bash
# try: a domain's visitor on its break there and on a page elsewhere (F618), and a night in which one persona's proxy has just failed (F619)
# limit: 40m
#
# F618. A session makes V. V reads D (bursts of one page, a ten minute break),
# then, with the session, a slow page on another site. A fetch of D without the
# session has to be read by another persona at once, not when V's page ends.
# Control: the same with V idle. Each D is a site of its own.
# F619. A second world in which now is night for everybody. The proxy of one
# persona fails one fetch; none of ten fetches for new sites may go to it.
# The slow pages' lengths and the pauses come from the seed (QA3_SEED=n).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

WORK="$(mktemp --directory)"
PORT=8091
BODY_HTML='<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Page</title></head><body><h1>Page</h1><p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>'

route() { page "$(jq -cn --arg path "$1" --arg body "${BODY_HTML}" --argjson ms "${2:-0}" '{path: $path, body: $body, delay_ms: $ms}')"; }
url() { echo "http://$1:${PORT}$2"; }
now_ms() { date +%s%3N; }
ms_of() { date -d "$1" +%s%3N; }
secs() { awk -v ms="$1" 'BEGIN { printf "%.1f", ms / 1000 }'; }
# entry <host> <path>: the first time the responder was asked for it, as JSON.
entry() { pages_seen | jq -c --arg h "$1" --arg p "$2" '[.[] | select(.host == $h and .url != null and (.url | endswith($p)))][0] // empty'; }
was_asked() { [ -n "$(entry "$1" "$2")" ]; }
times_asked() { pages_seen | jq --arg h "$1" --arg p "$2" '[.[] | select(.host == $h and (.url | endswith($p)))] | length'; }
# read_page_of <url> [session] [more members]: a fetch at level 1, one attempt.
read_page_of() {
    call POST /v1/fetch "{\"url\":\"$1\",\"level\":1,\"max_retries\":0${2:+,\"session_id\":\"$2\"}${3:+,$3}}"
}
# in_background <name> <read_page_of arguments>: the answer goes to files.
in_background() {
    local name="$1"
    shift
    rm -f "${WORK}/${name}.status" "${WORK}/${name}.body"
    (
        read_page_of "$@"
        printf '%s' "${BODY}" > "${WORK}/${name}.body"
        echo "${STATUS} ${TOOK}" > "${WORK}/${name}.status"
    ) &
}
of() { jq --raw-output "$2 // empty" "${WORK}/$1.body" 2> /dev/null; }

# =========================================================================
note "==== F618"
up || exit 3
cat >> "$(policies)/pacing-profiles.yaml" <<'Y'

onepage:
  gap_ms: { dist: uniform, min: 10, max: 20 }
  burst_pages: { min: 1, max: 1 }
  burst_break_ms: { dist: uniform, min: 600000, max: 600000 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 300
  visit_bursts: { min: 50, max: 50 }
  visit_break_ms: { dist: uniform, min: 0, max: 0 }

easy:
  gap_ms: { dist: uniform, min: 10, max: 20 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 300
  visit_bursts: { min: 50, max: 50 }
  visit_break_ms: { dist: uniform, min: 0, max: 0 }
Y
add_rules <<'Y' > /dev/null
  page-a.test: { pacing: onepage, min_dwell: 500ms, active_hours: ignore }
  page-b.test: { pacing: onepage, min_dwell: 500ms, active_hours: ignore }
  page-c.test: { pacing: onepage, min_dwell: 500ms, active_hours: ignore }
  page-d.test: { pacing: onepage, min_dwell: 500ms, active_hours: ignore }
  page-e.test: { pacing: easy, min_dwell: 500ms, active_hours: ignore }
Y
reload
must expect 200 "F618: the policies with the one-page profile are in force"

call POST /v1/sessions '{"id":"qa3-088"}'
note "session: HTTP ${STATUS} $(value '.persona | tostring')"
V="$(value .persona.id)"
must equal "F618: a session is open and names its persona" "$([ -n "${V}" ] && echo yes)" yes

# visit <label> <host>: V reads D with the session and goes on its break there.
# Leaves V_ADDR, the address the site saw.
visit() {
    route /v || exit 3
    read_page_of "$(url "$2" /v)" qa3-088
    must equal "F618: $1: V reads D" "${STATUS} $(value .outcome) $(value .persona.id)" "200 ok ${V}"
    V_ADDR="$(value .from "$(entry "$2" /v)")"
    must equal "F618: $1: the site saw an address of V" "$([ -n "${V_ADDR}" ] && echo yes)" yes
}

# The control: V idle, on its break at D and at work nowhere.
visit control page-d.test
route /w || exit 3
sleep "$((1 + RANDOM % 3))"
SENT="$(now_ms)"
CALL_LIMIT=60 read_page_of "$(url page-d.test /w)"
W="$(entry page-d.test /w)"
note "control: HTTP ${STATUS} $(value .outcome) persona $(value .persona.id) (V ${V}); took ${TOOK} s"
must equal "F618: control: another persona reads D" \
    "${STATUS} $(value .outcome) $([ "$(value .persona.id)" != "${V}" ] && echo other) $([ "$(value .from "${W}")" != "${V_ADDR}" ] && echo address)" \
    "200 ok other address"
waited=$(($(ms_of "$(value .at "${W}")") - SENT))
must equal "F618: control: D is asked within 10 s (after $(secs "${waited}") s)" "$([ "${waited}" -le 10000 ] && echo yes)" yes

WAITS=()
# round <number> <host of D> <seconds of V's slow page>
round() {
    local n="$1" host="$2" length="$3" slow w sent slow_at slow_end asked_at before_send after_send
    note "---- round ${n}: V's slow page takes ${length} s"
    visit "round ${n}" "${host}"
    route "/slow-${n}" "$((length * 1000))" || exit 3
    route /w || exit 3
    in_background slow "$(url page-e.test "/slow-${n}")" qa3-088 '"timeout_ms":90000'
    until_true 20 "F618: round ${n}: V's slow page is under way" was_asked page-e.test "/slow-${n}"
    if [ "${HELD}" = false ]; then wait; return; fi
    slow="$(entry page-e.test "/slow-${n}")"
    slow_at="$(ms_of "$(value .at "${slow}")")"
    slow_end=$((slow_at + length * 1000))
    if [ "$(value .from "${slow}")" != "${V_ADDR}" ]; then
        not_met "F618: round ${n}: the slow page was asked by V's address"
        wait
        return
    fi
    sleep "$((1 + RANDOM % 4))"
    before_send="$([ ! -e "${WORK}/slow.status" ] && echo under-way || echo ended)"
    sent="$(now_ms)"
    CALL_LIMIT=150 in_background d "$(url "${host}" /w)"
    sleep 2
    after_send="$([ ! -e "${WORK}/slow.status" ] && echo under-way || echo ended)"
    wait
    w="$(entry "${host}" /w)"
    if [ "${before_send} ${after_send}" = "under-way under-way" ] && [ $((slow_end - sent)) -gt 12000 ]; then
        pass "F618: round ${n}: V was on its slow page before and after the fetch for D was sent"
    else
        not_met "F618: round ${n}: V's page was ${before_send} before and ${after_send} after the send"
    fi
    equal "F618: round ${n}: V's slow page was V's and went well" \
        "$(cut -d ' ' -f 1 "${WORK}/slow.status") $(of slow .outcome) $(of slow .persona.id)" "200 ok ${V}"
    note "D's answer: HTTP $(cat "${WORK}/d.status") s, $(of d .outcome) $(of d .reason), persona $(of d .persona.id) (V ${V})"
    if [ -z "${w}" ]; then
        fail "F618: round ${n}: D is asked at all" "$(head -c 800 "${WORK}/d.body")"
        return
    fi
    asked_at="$(ms_of "$(value .at "${w}")")"
    WAITS+=("round ${n}: slow page ${length} s; fetch sent $(secs $((sent - slow_at))) s into it; D asked $(secs $((asked_at - sent))) s after the send, $(secs $((asked_at - slow_end))) s after V's page was answered")
    note "${WAITS[-1]}"
    equal "F618: round ${n}: D is asked within 10 s of the fetch (took $(secs $((asked_at - sent))) s)" \
        "$([ $((asked_at - sent)) -le 10000 ] && echo yes || echo no)" yes
    equal "F618: round ${n}: D is asked while V's slow page is still under way" \
        "$([ "${asked_at}" -lt "${slow_end}" ] && echo yes || echo no)" yes
    equal "F618: round ${n}: another persona reads D" \
        "$(of d .outcome) $([ "$(of d .persona.id)" != "${V}" ] && echo other) $([ "$(value .from "${w}")" != "${V_ADDR}" ] && echo address)" \
        "ok other address"
}

round 1 page-a.test $((22 + RANDOM % 4))
round 2 page-b.test $((32 + RANDOM % 4))
round 3 page-c.test $((42 + RANDOM % 4))

note "the three waits:"
for one in "${WAITS[@]:-none}"; do note "  ${one}"; done
asked_often=''
for one in a b c d; do
    host="page-${one}.test"
    asked_often+="$(times_asked "${host}" /v)$(times_asked "${host}" /w) "
done
equal "F618: each page of a D was asked for once" "${asked_often}" "11 11 11 11 "
equal "F618: nobody asked for /robots.txt" "$(pages_seen | jq '[.[] | select(.url | endswith("/robots.txt"))] | length')" 0
books

# =========================================================================
note "==== F619"
WORLD=night
up || finish
TZ_OF="$(cli persona list --json | jq --raw-output '.personas[0].timezone')"
note "time zones of the personas: $(cli persona list --json | jq -c '[.personas[].timezone]')"
# Everyone gets up in three hours and goes to bed six hours later.
UP_AT="$(TZ="${TZ_OF}" date -d '+3 hours' +%H:%M)"
BED_AT="$(TZ="${TZ_OF}" date -d '+9 hours' +%H:%M)"
note "it is $(TZ="${TZ_OF}" date +%H:%M) in ${TZ_OF}; the day from now on: ${UP_AT} to ${BED_AT}"
setting "KAGE__SCHEDULER__ACTIVE_HOURS__UP__FROM=${UP_AT}" "KAGE__SCHEDULER__ACTIVE_HOURS__UP__UNTIL=${UP_AT}" \
    "KAGE__SCHEDULER__ACTIVE_HOURS__TO_BED__FROM=${BED_AT}" "KAGE__SCHEDULER__ACTIVE_HOURS__TO_BED__UNTIL=${BED_AT}" \
    KAGE__SCHEDULER__ACTIVE_HOURS__DRIFT=1m
recreate kage > /dev/null 2>&1
ready 180
if [ "${HELD}" = false ]; then
    klog | tail -n 20 | cut -c 1-400
    finish
fi
# quick() had switched the hours off.
sed --in-place 's/^  active_hours: ignore$/  active_hours: prefer/' "$(policies)/domains.yaml"
reload
must expect 200 "F619: the policies that look at the hour are in force"

route /night || exit 3
route /map || exit 3
route /night-job || exit 3
for one in a b c d; do serve "try-${one}.test" "${HERE}/site.mjs" || finish; done

# Night for everybody: a job never wakes a sleeper, so it waits.
job "{\"type\":\"batch\",\"urls\":[\"$(url other.qa.test /night-job)\"],\"defaults\":{\"level\":1}}"
job_waits() { call GET "/v1/jobs/${JOB}"; [ "$(value .state)" = paused ]; }
until_true 40 "F619: it is night for everybody: a job waits" job_waits
if [ "${HELD}" = false ] || [ "$(asked /night-job)" != 0 ]; then
    not_met "F619: the night (job: $(value .state), its page asked $(asked /night-job) times)"
    finish
fi
note "the job waits: $(value '.paused | tostring')"
call POST "/v1/jobs/${JOB}/cancel"
expect 200 "F619: the waiting job is cancelled"

call POST /v1/sessions '{"id":"qa3-088-night"}'
P="$(value .persona.id)"
must equal "F619: a session is open and names its persona" "$([ -n "${P}" ] && echo yes)" yes
read_page_of "$(url qa.kage.test /map)" qa3-088-night
must equal "F619: the persona reads a page with its proxy up" "${STATUS} $(value .outcome) $(value .persona.id)" "200 ok ${P}"
P_ADDR="$(value .from "$(entry qa.kage.test /map)")"
PROXY=''
for one in proxy-a proxy-b proxy-c; do
    addresses=" $(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "${one}")") "
    if [[ "${addresses}" == *" ${P_ADDR} "* ]]; then PROXY="${one}"; fi
done
must equal "F619: the persona's proxy is one of the three (address ${P_ADDR})" "$([ -n "${PROXY}" ] && echo yes)" yes
note "persona ${P} leaves by ${PROXY}"

svc stop "${PROXY}" > /dev/null 2>&1
read_page_of "$(url qa.kage.test /fails)" qa3-088-night
FAILED_AT="${SECONDS}"
note "with ${PROXY} stopped: HTTP ${STATUS} $(value .outcome) $(value .reason) persona $(value .persona.id)"
failure="$(value .outcome)/$(value .reason)"
svc start "${PROXY}" > /dev/null 2>&1
case "${failure}" in
provider_error/proxy_failed | provider_error/proxy_not_usable) pass "F619: the persona's proxy failed one fetch" ;;
*)
    not_met "F619: the fetch failed at the proxy (got ${failure}: ${BODY:0:600})"
    finish
    ;;
esac
note "proxies after it: $(cli proxy list --json | jq -c '[.proxies[] | {host, state, consecutive_failures}]')"
must equal "F619: all three personas are still ready" "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3

SITES=("$(url page-a.test /night)" "$(url page-b.test /night)" "$(url page-c.test /night)" "$(url page-d.test /night)"
    "$(url page-e.test /night)" "$(url page-f.test /night)" http://try-a.test/page/1 http://try-b.test/page/1
    http://try-c.test/page/1 http://try-d.test/page/1)
to_suspect=0 went_well=0 order='' n=0
declare -A OTHERS=()
for one in "${SITES[@]}"; do
    n=$((n + 1))
    CALL_LIMIT=60 read_page_of "${one}"
    who="$(value .persona.id)"
    note "fetch ${n} ${one}: HTTP ${STATUS} $(value .outcome) $(value .reason) persona ${who}, $((SECONDS - FAILED_AT)) s after the failure"
    if [ "${STATUS} $(value .outcome)" = "200 ok" ]; then went_well=$((went_well + 1)); fi
    if [ "${who}" = "${P}" ]; then
        to_suspect=$((to_suspect + 1))
        order+="${n} "
    elif [ -n "${who}" ]; then
        OTHERS["${who}"]=1
    fi
done
if [ $((SECONDS - FAILED_AT)) -ge 280 ]; then not_met "F619: the ten fetches fell within the 5 minutes of the suspicion"; fi
equal "F619: all ten fetches went well" "${went_well}" 10
equal "F619: healthy personas took fetches (how many of the two)" "${#OTHERS[@]}" 2
equal "F619: none of the ten goes to the persona whose proxy just failed (went to it: fetches ${order:-none})" "${to_suspect}" 0
books
finish
