#!/usr/bin/env bash
# try: five personas, three places: five level 3 fetches at once and again in another order, per engine; what each caller gets, what is closed, each page asked once
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# Every page answers after DELAY, so that three places are taken while two
# callers wait; the responder's own log proves it (three pages asked within
# DELAY of each other). Lines that start with "F525" are the known refusal of
# one of two browsers that start at once (context_limit), kept apart from the
# rest.

sed "s#/target/qa/kage/#${QA_REPO}/#" "${HERE}/../../qa/infra/pool/five-proxies.yaml" > "${OUT}/five.yaml"
ROLES="A B C D E"
declare -A HOST=([A]=qa.kage.test [B]=other.qa.test [C]=pool1.test [D]=pool2.test [E]=pool3.test)
declare -A SID PID
ENGINE=''
DELAY=8000
F525=0

# program <path> <cookie value or ''> [delay]: one page that says its own path.
program() {
    local headers='"content-type":"text/html; charset=utf-8"'
    if [ -n "$2" ]; then headers+=",\"set-cookie\":\"k072=$2; Max-Age=3600; Path=/\""; fi
    page "{\"path\":\"$1\",\"headers\":{${headers}},\"delay_ms\":${3:-${DELAY}},\"body\":\"<h1>Page $1.</h1><p>A page with some words to read, and a few more after them, so that it is a page like any other.</p>\"}" || exit 3
}

# one <folder> <role> <path> <session or ''>: a level 3 fetch; into files.
one() {
    local session=''
    if [ -n "$4" ]; then session=",\"session_id\":\"$4\""; fi
    CALL_LIMIT=230 call POST /v1/fetch "{\"url\":\"http://${HOST[$2]}:8091$3\",\"level\":3,\"include\":[\"dom\"]${session}}"
    printf '%s' "${STATUS}" > "$1/$2.first"
    printf '%s' "${STATUS}" > "$1/$2.status"
    printf '%s' "${BODY}" > "$1/$2.body"
}

# settle <folder> <role>: a 202 is waited for; its result takes its place.
settle() {
    local id end
    if [ "$(cat "$1/$2.first")" != 202 ]; then return 0; fi
    id="$(jq -r .id "$1/$2.body")"
    end=$((SECONDS + 240))
    while :; do
        call GET "/v1/results/${id}"
        if [ "${STATUS}" = 200 ] || [ "${SECONDS}" -ge "${end}" ]; then break; fi
        sleep 2
    done
    printf '%s' "${STATUS}" > "$1/$2.status"
    printf '%s' "${BODY}" > "$1/$2.body"
}

# metric <name> [label]: the sum of /metrics' lines of this engine.
metric() {
    call GET /metrics '' "$(admin)"
    awk -v name="$1" -v engine="engine=\"${ENGINE}\"" -v other="${2:-}" \
        'index($0, name "{") == 1 && index($0, engine) && (other == "" || index($0, other)) { s += $NF } END { print s + 0 }' <<< "${BODY}"
}
# The ids of the personas whose browser Kage says is open.
open_personas() {
    call GET /v1/admin/personas '' "$(admin)"
    value '.personas[] | select(.browser_open) | .id'
}
# The roles whose session's persona has its browser open, as "A C D".
open_roles() {
    local open role held=''
    open="$(open_personas)"
    for role in ${ROLES}; do
        if grep --quiet --line-regexp -- "${PID[${role}]}" <<< "${open}"; then held+="${role} "; fi
    done
    echo "${held% }"
}
three_open() {
    local kage sidecar
    kage="$(open_personas | grep -c .)"
    sidecar="$(metric sidecar_contexts_open)"
    equal "$1: three browsers stay open (Kage's personas, the sidecar's count)" "${kage} ${sidecar}" "3 3"
}
# cookie_of <path>: the Cookie the site got with that page.
cookie_of() { jq -r --arg p "$1" '[.[] | select(.url == $p)][0].headers.cookie // ""' <<< "$(pages_seen)"; }

evidence() {
    echo "     --- kage, warnings and errors:"
    klog kage | grep -E '"level": ?"(WARN|ERROR)"' | tail -n 15 | cut -c 1-600 | sed 's/^/     /'
    echo "     --- browser-${ENGINE}, warnings, errors and refusals:"
    klog "browser-${ENGINE}" | grep -E '"level": ?"(WARN|ERROR)"|"statusCode": ?(409|500)' | tail -n 15 | cut -c 1-600 | sed 's/^/     /'
}

# judge <label> <folder> <wave>: of the five callers of a wave.
judge() {
    local label="$1" folder="$2" wave="$3" role status body path n pages refused=0 before="${_failed}"
    local known='' other='' attempts_bad='' asked_wrong='' wrong_page='' all_ok=yes
    pages="$(pages_seen)"
    for role in ${ROLES}; do
        path="/072-${ENGINE}-${wave}-${role}"
        status="$(cat "${folder}/${role}.status")"
        body="$(cat "${folder}/${role}.body")"
        note "${label} ${role}: HTTP $(cat "${folder}/${role}.first") then ${status}; $(jq -r '"outcome \(.outcome), reason \(.reason), code \(.code); attempts " + ([.attempts[]? | "\(.n):\(.outcome):\(.reason):\(.total_ms)ms"] | join(" "))' <<< "${body}" 2> /dev/null)"
        n="$(jq '[.attempts[]? | select(.reason == "context_limit")] | length' <<< "${body}" 2> /dev/null)"
        refused=$((refused + ${n:-0}))
        n="$(jq -r '[.attempts[]? | select(.outcome != "ok" and .reason != "context_limit") | "\(.outcome):\(.reason)"] | join(" ")' <<< "${body}" 2> /dev/null)"
        if [ -n "${n}" ]; then attempts_bad+="${role}(${n}) "; fi
        n="$(asked "${path}" "${pages}")"
        if [ "${status}" = 200 ] && [ "$(jq -r .outcome <<< "${body}" 2> /dev/null)" = ok ]; then
            if [ "${n}" != 1 ]; then asked_wrong+="${role}: ok, asked ${n} times; "; fi
            if ! jq -e --arg m "Page ${path}." '(.dom_html // "") | contains($m)' <<< "${body}" > /dev/null 2>&1; then wrong_page+="${role} "; fi
        else
            all_ok=no
            if [ "${n}" -gt 1 ]; then asked_wrong+="${role}: not ok, asked ${n} times; "; fi
            if [ "$(jq -r .reason <<< "${body}" 2> /dev/null)" = context_limit ]; then known+="${role} "; else other+="${role} "; fi
        fi
    done
    F525=$((F525 + refused))
    if [ "${refused}" -gt 0 ]; then note "F525 (known) ${label}: ${refused} attempt(s) refused context_limit"; fi
    if [ -n "${known}" ]; then fail "F525 (known) ${label}: callers ${known}END with context_limit and no page"; fi
    equal "${label}: no caller ends without its page for another reason (callers that do)" "${other}" ""
    equal "${label}: no attempt failed for anything but context_limit (those that did)" "${attempts_bad}" ""
    equal "${label}: each caller that is ok has its own page (those that have not)" "${wrong_page}" ""
    equal "${label}: each page is asked of its site once (those that were not)" "${asked_wrong}" ""

    # The site's side: when each page was first asked for.
    local times order t i four=no
    local under='def ms: (.at | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601) * 1000 + (.at | capture("\\.(?<m>[0-9]+)Z$") | .m | tonumber);
        [.[] | select(.url | startswith($p))] | group_by(.url) | map({url: .[0].url, at: (map(ms) | min)}) | sort_by(.at)'
    times="$(jq -r --arg p "/072-${ENGINE}-${wave}-" "${under} | map(.at | tostring) | join(\" \")" <<< "${pages}")"
    order="$(jq -r --arg p "/072-${ENGINE}-${wave}-" "${under} | map(.url | split(\"-\") | last) | join(\" \")" <<< "${pages}")"
    read -r -a t <<< "${times}"
    note "${label}: the sites were asked in the order ${order}, at ms after the first: $(for i in "${t[@]}"; do printf '%s ' "$((i - t[0]))"; done)"
    if [ "${#t[@]}" -lt 4 ]; then
        not_met "${label}: fewer than four pages reached their sites, the three places were not tried"
    else
        for ((i = 0; i + 3 < ${#t[@]}; i++)); do
            if ((t[i + 3] - t[i] < DELAY - 500)); then four=yes; fi
        done
        equal "${label}: never four pages under way at once" "${four}" no
        if ((t[2] - t[0] < DELAY)); then
            pass "${label}: three pages were under way together while the other two callers waited"
        else
            not_met "${label}: the first three pages were not under way together"
        fi
    fi

    # Nothing needs room after the last two, so their browsers are open.
    if [ "${all_ok}" = yes ] && [ "${refused}" -eq 0 ] && [ "${#t[@]}" -eq 5 ]; then
        local open shut=''
        open="$(open_personas)"
        for role in $(tr ' ' '\n' <<< "${order}" | tail -n 2); do
            if ! grep --quiet --line-regexp -- "$(jq -r .persona.id "${folder}/${role}.body")" <<< "${open}"; then shut+="${role} "; fi
        done
        equal "${label}: the browsers of the two pages asked last are open (those that are not)" "${shut}" ""
    fi
    three_open "${label}"
    equal "${label}: no close of a browser failed" "$(metric sidecar_context_closes_total 'reason="failed"')" 0
    if [ "${_failed}" -gt "${before}" ]; then evidence; fi
}

# together <wave> <bound: yes|no> <role ...>: the five, sent in that order.
together() {
    local wave="$1" bound="$2" role cookie session
    shift 2
    local folder="${OUT}/${ENGINE}-${wave}" label="${ENGINE} ${wave}"
    mkdir -p "${folder}"
    for role in "$@"; do
        cookie=''
        if [ "${bound}" = yes ]; then cookie="${role}"; fi
        program "/072-${ENGINE}-${wave}-${role}" "${cookie}"
    done
    echo "==> ${label}: sent in the order $*"
    for role in "$@"; do
        session=''
        if [ "${bound}" = yes ]; then session="${SID[${role}]}"; fi
        one "${folder}" "${role}" "/072-${ENGINE}-${wave}-${role}" "${session}" &
        sleep 0.1
    done
    wait
    for role in ${ROLES}; do settle "${folder}" "${role}"; done
}

# own_persona <wave>: each session's caller was served by its own persona.
own_persona() {
    local role wrong=''
    for role in ${ROLES}; do
        if [ "$(jq -r '.persona.id // ""' "${OUT}/${ENGINE}-$1/${role}.body" 2> /dev/null)" != "${PID[${role}]}" ]; then wrong+="${role} "; fi
    done
    equal "${ENGINE} $1: each session's caller is served by its session's persona (those that are not)" "${wrong}" ""
}

# alone <step> <role>: one fetch in the role's session, nothing beside it.
alone() {
    local folder="${OUT}/${ENGINE}-alone$1" path="/072-${ENGINE}-alone$1-$2" role="$2"
    mkdir -p "${folder}"
    program "${path}" "${role}" 0
    one "${folder}" "${role}" "${path}" "${SID[${role}]}"
    settle "${folder}" "${role}"
    equal "${ENGINE} alone, step $1: ${role}'s fetch is ok" "$(jq -r .outcome "${folder}/${role}.body" 2> /dev/null)" ok
    equal "${ENGINE} alone, step $1: its page was asked once" "$(asked "${path}")" 1
    equal "${ENGINE} alone, step $1: ${role}'s browser brought its own cookie back" "$(cookie_of "${path}" | grep -c "k072=${role}")" 1
}

# Five sessions with five personas, each for its site.
sessions() {
    local role tries=0 id persona
    local -A taken=()
    SID=() PID=()
    for role in ${ROLES}; do
        while :; do
            tries=$((tries + 1))
            call POST /v1/sessions "{\"domain\":\"${HOST[${role}]}\"}"
            must expect 201 "${ENGINE}: a session for ${role}"
            id="$(value .id)" persona="$(value .persona.id)"
            if [ -z "${taken[${persona}]:-}" ]; then break; fi
            call DELETE "/v1/sessions/${id}"
            if [ "${tries}" -ge 60 ]; then
                not_met "${ENGINE}: sessions did not come to five different personas in ${tries} tries"
                finish
            fi
        done
        taken[${persona}]=1
        SID[${role}]="${id}"
        PID[${role}]="${persona}"
    done
    note "${ENGINE}: five sessions on five personas after ${tries} tries"
}

# engine <world> <engine> <os of the mix>
engine() {
    local role closed_first open_first before requested order
    WORLD="$1" ENGINE="$2"
    echo "===> ${ENGINE}: five personas, three places"
    up QA_PERSONAS=5 "--overlay=${OUT}/five.yaml" \
        "KAGE__PERSONAS__MIX=[{engine=\"${ENGINE}\",os=\"$3\",weight=100}]" \
        'KAGE_E2E_SELFTEST_PAGES=[]' \
        KAGE_E2E_PATIENCE_MIN=1s KAGE_E2E_PATIENCE_MEDIAN=2s KAGE_E2E_PATIENCE_P95=4s KAGE_E2E_PATIENCE_MAX=5s || exit 3
    # A caller without the admin scope reads a persona by a name of its key's own;
    # to hold a session's persona beside /v1/admin/personas the key has that scope.
    client_key fetch,jobs,crawl,sessions,admin || exit 3

    # The ordinary case: one fetch by itself, on a sixth site.
    page '{"host":"pool4.test","path":"/072-ordinary","body":"<h1>Ordinary</h1><p>A page with some words to read, and a few more after them.</p>"}' || exit 3
    fetch "http://pool4.test:8091/072-ordinary" 3 '"include":["dom"]'
    must check "${ENGINE}: the ordinary fetch is ok" '.outcome == "ok"'
    must equal "${ENGINE}: and its page was asked once" "$(asked /072-ordinary)" 1

    # 1 and 2: without sessions, as a caller would ask.
    together plain1 no A B C D E
    judge "${ENGINE} plain1" "${OUT}/${ENGINE}-plain1" plain1
    together plain2 no E D C B A
    judge "${ENGINE} plain2" "${OUT}/${ENGINE}-plain2" plain2

    # 3 and 4: five personas for certain.
    sessions
    together bound1 yes A B C D E
    judge "${ENGINE} bound1" "${OUT}/${ENGINE}-bound1" bound1
    own_persona bound1

    # Again, those whose browser is closed first.
    open_first="$(open_roles)" closed_first=''
    for role in ${ROLES}; do
        if [[ " ${open_first} " != *" ${role} "* ]]; then closed_first+="${role} "; fi
    done
    note "${ENGINE}: closed before the second round: ${closed_first}; open: ${open_first}"
    equal "${ENGINE}: two of the five have no browser before the second round" "$(wc -w <<< "${closed_first}")" 2
    order="${closed_first}${open_first}"
    # shellcheck disable=SC2086
    together bound2 yes ${order}
    judge "${ENGINE} bound2" "${OUT}/${ENGINE}-bound2" bound2
    own_persona bound2
    for role in ${ROLES}; do
        equal "${ENGINE} bound2: ${role}'s browser, closed in between or not, brought its cookie back" \
            "$(cookie_of "/072-${ENGINE}-bound2-${role}" | grep -c "k072=${role}")" 1
    done

    # 5: one after the other: the browser used longest ago makes room.
    echo "==> ${ENGINE}: one after the other"
    alone 1 A
    alone 2 B
    alone 3 C
    alone 4 D
    alone 5 E
    equal "${ENGINE}: after A B C D E the last three are open" "$(open_roles)" "C D E"
    before="$(metric sidecar_context_closes_total 'reason="requested"')"
    alone 6 A
    equal "${ENGINE}: A again closes C, used longest ago" "$(open_roles)" "A D E"
    alone 7 D
    equal "${ENGINE}: D, open, closes nothing" "$(open_roles)" "A D E"
    alone 8 B
    equal "${ENGINE}: B closes E, not D that was used since" "$(open_roles)" "A B D"
    requested="$(($(metric sidecar_context_closes_total 'reason="requested"') - before))"
    equal "${ENGINE}: two browsers were closed for room in steps 6 to 8" "${requested}" 2

    # 6: a wall time that the two who wait cannot keep: 202, then the page.
    echo "==> ${ENGINE}: with a wall time of 12 s"
    setting KAGE_E2E_SYNC_WALL_TIME=12s
    recreate kage > /dev/null 2>&1
    must ready 180 5
    equal "${ENGINE}: after Kage's restart no browser of before holds a place" "$(metric sidecar_contexts_open)" 0
    together carried yes D B E A C
    local accepted=0
    for role in ${ROLES}; do
        case "$(cat "${OUT}/${ENGINE}-carried/${role}.first")" in
        202) accepted=$((accepted + 1)) ;;
        200) ;;
        *) fail "${ENGINE} carried: ${role} is answered 200 or 202" "$(cat "${OUT}/${ENGINE}-carried/${role}.first") $(head -c 800 "${OUT}/${ENGINE}-carried/${role}.body")" ;;
        esac
    done
    if [ "${accepted}" -ge 2 ]; then
        pass "${ENGINE} carried: ${accepted} of the five were answered 202, the two that waited among them"
    else
        not_met "${ENGINE} carried: only ${accepted} of the five outlasted the wall time"
    fi
    judge "${ENGINE} carried" "${OUT}/${ENGINE}-carried" carried
    own_persona carried
}

engine c chromium linux
keep_logs
stack down c > /dev/null 2>&1
engine f firefox windows
note "F525 (known): ${F525} attempt(s) refused context_limit in all"
finish
