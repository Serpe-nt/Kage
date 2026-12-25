#!/usr/bin/env bash
# try: two other personas' browsers start at once while every place of the engine holds an open, idle browser
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"

# Five personas of one engine, three places (the default). A, B and C read a
# page each, so that their browsers stay open and idle; then D and E send a
# level 3 fetch each at the same moment (a session each binds the persona).
# The middle is met when, in the sidecar's own log, the second POST
# /v1/contexts came in before the first one was answered.

ROUNDS=8          # per engine, max_retries 0 and the default in turn
ROUNDS_BUDGET=600 # seconds; no round is begun after that
# The overlay of round two mounts a checkout that this machine has elsewhere.
sed "s#/target/qa/kage/#${QA_REPO}/#" "${HERE}/../../qa/infra/pool/five-proxies.yaml" > "${OUT}/five.yaml"
declare -A HOST=([A]=qa.kage.test [B]=other.qa.test [C]=pool1.test [D]=pool2.test [E]=pool3.test)
declare -A SID PID CTX
ENGINE='' METRICS='' EVENTS=''

# one <role> <path> <level> <folder> [more members]: a fetch in the role's
# session; the answer goes to files, so that it can run in the background.
one() {
    CALL_LIMIT=200 call POST /v1/fetch "{\"url\":\"http://${HOST[$1]}:8091$2\",\"level\":$3,\"session_id\":\"${SID[$1]}\",\"include\":[\"dom\"]${5:+,$5}}"
    printf '%s %s' "${STATUS}" "${TOOK}" > "$4/$1.status"
    printf '%s' "${BODY}" > "$4/$1.body"
}
answer() { jq -r "$2" "$1" 2> /dev/null; } # answer <file> <jq>
said() {                                   # said <folder> <role>
    local status
    status="$(cat "$1/$2.status")"
    echo "$2: HTTP ${status% *} after ${status#* } s; $(answer "$1/$2.body" '"outcome \(.outcome), reason \(.reason), state \(.state), code \(.code); attempts: " + ([.attempts[]? | "\(.n) \(.outcome) \(.reason) status \(.status) \(.total_ms) ms"] | join(" | "))')"
}

marked() { klog "$1" | wc -l; }
# events <first line>: the sidecar's requests about contexts since then, one a
# line: came-in answered method path status
events() {
    EVENTS="$(klog "browser-${ENGINE}" | tail -n "+$(($1 + 1))" | jq -R -c 'fromjson? // empty' | jq -s -r '
        [ .[] | {r: (.request // .fields.request), t: .timestamp, m: .fields.message, q: .fields.req, s: .fields.res.status} | select(.r != null) ]
        | group_by(.r)
        | map( ([.[] | select(.m == "incoming request")][0]) as $came
             | ([.[] | select(.m == "request completed")][0]) as $went
             | select($came != null and (($came.q.url // "") | startswith("/v1/contexts")))
             | {from: $came.t, to: ($went.t // "-"), method: $came.q.method, url: $came.q.url, status: ($went.s // "-")} )
        | sort_by(.from) | .[] | "\(.from) \(.to) \(.method) \(.url) \(.status)"')"
}
opens() { awk '$3 == "POST" && $4 == "/v1/contexts"' <<< "${EVENTS}"; }
role_of() { # role_of <context id>
    local role
    for role in A B C D E; do
        if [ "${CTX[${role}]:-}" = "$1" ]; then echo "${role}"; return; fi
    done
    echo '?'
}
# The roles whose browsers were closed with success, sorted, each once.
closed_roles() {
    local id
    awk '$3 == "DELETE" && $5 ~ /^2/ { split($4, p, "/"); print p[4] }' <<< "${EVENTS}" | sort -u |
        while read -r id; do role_of "${id}"; done | sort | tr '\n' ' ' | sed 's/ $//'
}
# The log with A, B, C for the context ids that are known.
timeline() {
    local role text="${EVENTS}"
    for role in A B C; do
        if [ -n "${CTX[${role}]:-}" ]; then text="${text//${CTX[${role}]}/<${role}>}"; fi
    done
    sed 's/^/     sidecar /' <<< "${text}"
}

scrape() { CALL_LIMIT=30 call GET /metrics '' "$(admin)"; METRICS="${BODY}"; }
# series <name> <label> [label]: the sum of the last scrape's lines that have them.
series() {
    awk -v name="$1" -v first="$2" -v second="${3:-}" \
        'index($0, name "{") == 1 && index($0, first) && (second == "" || index($0, second)) { s += $NF } END { print s + 0 }' <<< "${METRICS}"
}
opened_total() { series sidecar_context_opens_total "engine=\"${ENGINE}\"" "result=\"$1\""; }

last_logs() {
    echo "     --- kage, warnings and errors since the pair was sent:"
    klog kage | tail -n "+$(($1 + 1))" | grep -E '"level": ?"(WARN|ERROR)"' | head -n 12 | cut -c 1-500 | sed 's/^/     /'
    echo "     --- browser-${ENGINE}, warnings and errors:"
    klog "browser-${ENGINE}" | grep -E '"level": ?"(WARN|ERROR)"' | tail -n 8 | cut -c 1-500 | sed 's/^/     /'
}

# warm <name>: A, B and C read a page each, one after the other. Leaves CTX.
warm() {
    local role mark path folder
    CTX=()
    for role in A B C; do
        path="/086-${ENGINE}-$1-${role}"
        page "{\"path\":\"${path}\",\"body\":\"<h1>Page of ${role}</h1><p>A page with some words to read, and a few more after them, so that it is a page like any other.</p>\"}" || exit 3
        folder="${OUT}/${ENGINE}-$1"
        mkdir -p "${folder}"
        mark="$(marked "browser-${ENGINE}")"
        one "${role}" "${path}" 2 "${folder}"
        if [ "$(answer "${folder}/${role}.body" .outcome)" != ok ]; then
            fail "${ENGINE} $1: ${role}'s ordinary read, alone, is ok" "$(said "${folder}" "${role}")"$'\n'"$(answer "${folder}/${role}.body" 'del(.dom_html)')"
            return 1
        fi
        events "${mark}"
        CTX[${role}]="$(awk '$4 ~ /\/navigate$/ { split($4, p, "/"); id = p[4] } END { print id }' <<< "${EVENTS}")"
    done
}

# pair_pages <name>: the two pages D and E are going to ask for.
pair_pages() {
    local role
    for role in D E; do
        page "{\"path\":\"/086-${ENGINE}-$1-${role}\",\"body\":\"<h1>Page of ${role}</h1><p>A page with some words to read, and a few more after them, so that it is a page like any other.</p>\"}" || exit 3
    done
}

# ordinary: the same two fetches one after the other. Everything else needs it.
ordinary() {
    local folder="${OUT}/${ENGINE}-ordinary" role mark
    warm ordinary || finish
    pair_pages ordinary
    scrape
    must equal "${ENGINE} ordinary: three browsers are open after A, B and C read" "$(series sidecar_contexts_open "engine=\"${ENGINE}\"")" 3
    mark="$(marked "browser-${ENGINE}")"
    for role in D E; do
        one "${role}" "/086-${ENGINE}-ordinary-${role}" 3 "${folder}" '"max_retries":0'
        note "$(said "${folder}" "${role}")"
    done
    events "${mark}"
    timeline
    for role in D E; do
        must equal "${ENGINE} ordinary: ${role}, one after the other, is ok at its one attempt" \
            "$(answer "${folder}/${role}.body" '"\(.outcome) \(.attempts | length)"')" "ok 1"
    done
    must equal "${ENGINE} ordinary: the sidecar's log shows the two opens" "$(opens | grep -c ' 2[0-9][0-9]$')" 2
    equal "${ENGINE} ordinary: room was made by closing A and B, the two used longest ago" "$(closed_roles)" "A B"
}

# together <name> <zero|default>
together() {
    local name="$1" variant="$2" folder="${OUT}/${ENGINE}-$1" extra='' label role
    local mark kmark reused refused open n_opens first_end second_begin met=no bad=0 lost=0 want
    label="${ENGINE} ${name} (max_retries ${variant})"
    if [ "${variant}" = zero ]; then extra='"max_retries":0'; fi
    echo "==> ${label}"
    warm "${name}" || return 0
    pair_pages "${name}"
    scrape
    open="$(series sidecar_contexts_open "engine=\"${ENGINE}\"")"
    if [ "${open}" != 3 ]; then
        note "${label}: not usable, ${open} browsers open instead of 3"
        return 0
    fi
    reused="$(opened_total reused)" refused="$(opened_total refused)"
    mark="$(marked "browser-${ENGINE}")" kmark="$(marked kage)"
    one D "/086-${ENGINE}-${name}-D" 3 "${folder}" "${extra}" &
    one E "/086-${ENGINE}-${name}-E" 3 "${folder}" "${extra}" &
    wait
    events "${mark}"
    scrape
    reused="$(($(opened_total reused) - reused))" refused="$(($(opened_total refused) - refused))"
    for role in D E; do note "$(said "${folder}" "${role}")"; done
    timeline

    n_opens="$(opens | grep -c .)"
    if [ "${n_opens}" -ge 2 ]; then
        first_end="$(opens | sed -n 1p | awk '{ print $2 }')"
        second_begin="$(opens | sed -n 2p | awk '{ print $1 }')"
        if [[ "${second_begin}" < "${first_end}" ]]; then met=yes; fi
    fi
    note "opens: ${n_opens}, of them refused by the sidecar: ${refused}, already open: ${reused}; closed for room: $(closed_roles); second start before the first browser was there: ${met} (second came in ${second_begin:--}, first answered ${first_end:--})"
    ran[${variant}]=$((ran[${variant}] + 1))
    if [ "${met}" = yes ]; then met_rounds[${variant}]=$((met_rounds[${variant}] + 1)); fi

    for role in D E; do
        if [ "$(answer "${folder}/${role}.body" '.attempts[0].outcome')" != ok ]; then bad=$((bad + 1)); fi
        if [ "$(answer "${folder}/${role}.body" .outcome)" != ok ]; then lost=$((lost + 1)); fi
    done
    not_first=$((not_first + bad))
    not_ok=$((not_ok + lost))

    if [ "${bad}" -gt 0 ]; then
        fail "${label}: both fetches are ok at their first attempt" \
            "expected: two times ok at attempt 1 (three idle browsers, two places needed; spec 10.6)"$'\n'"got: $(said "${folder}" D)"$'\n'"     $(said "${folder}" E)"$'\n'"the second start began before the first browser was there: ${met}"
    elif [ "${met}" = yes ]; then
        pass "${label}: both fetches are ok at their first attempt, the two starts overlapping"
        equal "${label}: room was made by closing A and B, C stays" "$(closed_roles)" "A B"
        equal "${label}: the sidecar refused no open" "${refused}" 0
    else
        note "${label}: all ok, but the starts did not overlap: this round says nothing"
    fi

    if [ "${met}" = yes ] || [ "${bad}" -gt 0 ]; then
        pages="$(pages_seen)"
        for role in D E; do
            want=1
            if [ "$(answer "${folder}/${role}.body" .outcome)" != ok ]; then
                want=0
                fail "${label}: ${role}'s request ends ok" "$(said "${folder}" "${role}")"$'\n'"$(answer "${folder}/${role}.body" 'del(.dom_html)')"
            fi
            equal "${label}: the site was asked for ${role}'s page ${want} time(s)" "$(asked "/086-${ENGINE}-${name}-${role}" "${pages}")" "${want}"
        done
    fi
    if [ "${bad}" -gt 0 ]; then last_logs "${kmark}"; fi
}

# engine <world> <engine> <os of the mix>
engine() {
    local role number variant begun
    WORLD="$1" ENGINE="$2"
    echo "===> ${ENGINE}: five personas, three places"
    up QA_PERSONAS=5 "--overlay=${OUT}/five.yaml" \
        "KAGE__PERSONAS__MIX=[{engine=\"${ENGINE}\",os=\"$3\",weight=100}]" \
        KAGE_E2E_PATIENCE_MIN=1s KAGE_E2E_PATIENCE_MEDIAN=2s KAGE_E2E_PATIENCE_P95=4s KAGE_E2E_PATIENCE_MAX=5s || exit 3
    SID=() PID=()
    for role in A B C D E; do
        call POST /v1/sessions "{\"persona\":{\"engines\":[\"${ENGINE}\"]}}"
        must expect 201 "${ENGINE}: a session for ${role}"
        SID[${role}]="$(value .id)"
        PID[${role}]="$(value .persona.id)"
    done
    must equal "${ENGINE}: the five sessions have five personas" "$(printf '%s\n' "${PID[@]}" | sort -u | grep -c .)" 5

    ordinary

    declare -A ran=([zero]=0 [default]=0) met_rounds=([zero]=0 [default]=0)
    local not_first=0 not_ok=0 pages=''
    begun="${SECONDS}"
    for number in $(seq 1 "${ROUNDS}"); do
        if [ $((SECONDS - begun)) -ge "${ROUNDS_BUDGET}" ]; then note "the time for ${ENGINE}'s rounds is used up before round ${number}"; break; fi
        variant=default
        if [ $((number % 2)) -eq 1 ]; then variant=zero; fi
        together "round${number}" "${variant}"
    done

    echo "==> ${ENGINE}, in all: rounds ${ran[zero]} (max_retries 0) and ${ran[default]} (default), with overlapping starts ${met_rounds[zero]} and ${met_rounds[default]}; of $(((ran[zero] + ran[default]) * 2)) fetches sent in pairs, not ok at the first attempt: ${not_first}, not ok in the end: ${not_ok}"
    for variant in zero default; do
        # Nothing failed and no round overlapped: the question stayed open.
        if [ "${met_rounds[${variant}]}" -eq 0 ] && [ "${not_first}" -eq 0 ]; then
            not_met "${ENGINE}, max_retries ${variant}: no round in which the second start began before the first browser was there"
        fi
    done
}

engine c chromium linux
keep_logs
stack down c > /dev/null 2>&1
engine f firefox windows
finish
