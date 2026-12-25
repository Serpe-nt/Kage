#!/usr/bin/env bash
# try: a lock holds the write that lets a flow click, 5 s (one POST, one attempt) and 12 s (flow_not_permitted, run again, one POST in all)
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# program <prefix> <gate: shut|open>: a form that POSTs "q=lamp", and the page that
# answers it. The form page asks /<prefix>/gate every second and shows #go once that
# says "open": the flow waits for #go, so its click comes when the try says so.
program() {
    gate "$1" "$2"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/form", body: ("<!doctype html><title>Order</title><h1>Order a lamp</h1><p>One lamp is in your basket. Send the order with the button below once you are told that you may.</p><form method=\"post\" action=\"/" + $p + "/sent\"><input type=\"hidden\" name=\"q\" value=\"lamp\"><p><button id=\"send\" type=\"submit\">Send the order</button></p></form><script>var t=setInterval(function(){fetch(\"/" + $p + "/gate\",{cache:\"no-store\"}).then(function(r){return r.text()}).then(function(s){if(s===\"open\"&&!document.getElementById(\"go\")){clearInterval(t);var n=document.createElement(\"p\");n.id=\"go\";n.textContent=\"You may send it now.\";document.body.appendChild(n)}})},1000)</script>")}')"
    page "$(jq -nc --arg p "$1" '{path: "/\($p)/sent", body: "<!doctype html><title>Sent</title><h1 id=\"done\">Your order has arrived</h1><p>Thank you. We have written it down and will answer in a few days.</p>"}')"
}
gate() { page "$(jq -nc --arg p "$1" --arg s "$2" '{path: "/\($p)/gate", body: $s, headers: {"content-type": "text/plain"}}')"; }

# hits <METHOD> <path>: how often the responder was asked so.
hits() { jq --arg m "$1" --arg p "$2" '[.[] | select(.method == $m and .url == $p)] | length' <<< "$(pages_seen)"; }
seen() { [ "$(hits "$1" "$2")" -ge 1 ]; }
# visits <prefix>: the form and what was sent, in the order the site was asked.
visits() { jq -r --arg f "/$1/form" --arg s "/$1/sent" '[.[] | select(.url == $f or .url == $s) | "\(.method) \(.url | split("/") | last)"] | join(", ")' <<< "$(pages_seen)"; }

# flow_json <site> <prefix> <engine or ''>
flow_json() {
    jq -nc --arg url "$1/$2/form" --arg engine "$3" '
      {type: "flow", level: 3, behavior: {dwell_ms: 2000}, timeout_ms: 180000,
       actions: [{action: "goto", url: $url},
                 {action: "wait_for", selector: "#go", timeout_ms: 90000},
                 {action: "click", selector: "#send", timeout_ms: 60000},
                 {action: "wait_for", selector: "#done", timeout_ms: 60000}]}
      + (if $engine == "" then {} else {persona: {engines: [$engine]}} end)'
}

ITEMS=''
items_of() { call GET "/v1/jobs/$1/items"; ITEMS="${BODY}"; }
attempts() { jq -c '[.items[-1].result.attempts[]? | {n, engine, persona: (.persona != null), outcome, reason}]' <<< "${ITEMS}" 2> /dev/null; }

dump() {
    echo "----- items"; head -c 5000 <<< "${ITEMS}"; echo
    echo "----- the site was asked"; jq -r '.[] | select(.url | endswith("/gate") | not) | "\(.at) \(.method) \(.host)\(.url)"' <<< "$(pages_seen)" | tail -n 30
    echo "----- kage"; klog kage | grep -E 'WARN|ERROR|flow' | tail -n 30 | cut -c 1-600
    echo "----- browser-chromium"; klog browser-chromium | tail -n 15 | cut -c 1-500
    echo "----- browser-firefox"; klog browser-firefox | tail -n 15 | cut -c 1-500
}

# the statement that lets a flow act, while it waits for a lock
WRITER="wait_event_type = 'Lock' AND query LIKE '%SET acted_at = \$2%'"
HOLDER="wait_event = 'PgSleep' AND query LIKE '%qa050_hold%'"
writing() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE ${WRITER}")" -ge 1 ]; }
holding() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE ${HOLDER}")" -ge 1 ]; }
# release: ends the holder's connection; says how long the write had waited then ("gone": it no longer did).
release() { sql "SELECT coalesce((SELECT round(extract(epoch FROM clock_timestamp() - query_start), 1)::text FROM pg_stat_activity WHERE ${WRITER} LIMIT 1), 'gone'), pg_terminate_backend(pid) FROM pg_stat_activity WHERE ${HOLDER}"; }

# --- 1. the ordinary case -------------------------------------------------

for one in chromium:page-a.test firefox:page-b.test; do
    engine="${one%%:*}"
    echo "==> the form flow, nothing held (${engine})"
    program "o-${engine}" open
    job "$(flow_json "http://${one#*:}:8091" "o-${engine}" "${engine}")"
    must expect 201 "${engine}: the flow is taken"
    job_end "${JOB}" 220
    items_of "${JOB}"
    [ "$(value '.items[-1].result.outcome' "${ITEMS}")" = ok ] || dump
    must check "${engine}: the flow goes through, all five items" '(.items | length) == 5 and all(.items[]; .state == "succeeded")' "${ITEMS}"
    must equal "${engine}: the site saw the form, then one POST" "$(visits "o-${engine}")" "GET form, POST sent"
done

# --- 2. and 3. the write is held ------------------------------------------

# held <name> <site> <prefix> <engine or ''> <seconds>
held() {
    local name="$1" p="$3" seconds="$5" id holder told age failed_before="${_failed}"
    echo "==> ${name}: the flow's row is locked before the click, for ${seconds} s from when Kage's write waits"
    program "${p}" shut
    job "$(flow_json "$2" "${p}" "$4")"
    expect 201 "${name}: the flow is taken"
    [ -n "${JOB}" ] || return
    id="${JOB}"
    until_true 120 "${name}: the form page is open and waits" seen GET "/${p}/gate"
    [ "${HELD}" = true ] || { items_of "${id}"; dump; return; }
    if [ "$(sql "SELECT count(*) FROM requests WHERE job_id = '${id}' AND acted_at IS NULL")" != 1 ]; then
        not_met "${name}: there is not one request row without a mark to lock"
        return
    fi
    sql "BEGIN; SELECT id FROM requests WHERE job_id = '${id}' FOR NO KEY UPDATE; SELECT pg_sleep(150) AS qa050_hold; COMMIT;" > "${OUT}/holder-${p}.log" 2>&1 &
    holder=$!
    until_true 30 "${name}: the row is locked" holding
    [ "${HELD}" = true ] || { note "$(head -c 500 "${OUT}/holder-${p}.log")"; kill "${holder}" 2> /dev/null; return; }
    equal "${name}: no POST when the lock is taken" "$(hits POST "/${p}/sent")" 0
    gate "${p}" open
    until_true 90 "${name}: Kage's write that lets the flow act waits for the lock" writing
    if [ "${HELD}" != true ]; then
        release > /dev/null
        wait "${holder}"
        items_of "${id}"
        dump
        return
    fi
    sql "SELECT pg_sleep(greatest(0, ${seconds} - extract(epoch FROM clock_timestamp() - query_start))::double precision) FROM pg_stat_activity WHERE ${WRITER}" > /dev/null
    equal "${name}: no POST while the write is held" "$(hits POST "/${p}/sent")" 0
    told="$(release)"
    wait "${holder}"
    age="${told%%|*}"
    note "${name}: released; the write had waited ${age} s"
    if [ -z "${told}" ] || [ "${age}" = gone ]; then
        not_met "${name}: the write was not held up to the release ('${told}')"
        job_end "${id}" 300
        items_of "${id}"
        dump
        return
    elif [ "${seconds}" -lt 10 ] && [ "$(awk -v a="${age}" 'BEGIN { print (a >= 9) }')" = 1 ]; then
        not_met "${name}: the machine was too slow, the write was held ${age} s, too near the sidecar's 10 s"
        return
    fi

    job_end "${id}" 300
    items_of "${id}"
    note "${name}: attempts $(attempts)"
    check "${name}: the job succeeded, all five items" '(.items | length) == 5 and all(.items[]; .state == "succeeded")' "${ITEMS}"
    if [ "${seconds}" -gt 10 ]; then
        check "${name}: the first run was not let act: flow_not_permitted" '.items[-1].result.attempts[0].reason == "flow_not_permitted"' "${ITEMS}"
        check "${name}: it was run again, and that run is ok" '(.items[-1].result.attempts | length) == 2 and .items[-1].result.attempts[1].outcome == "ok"' "${ITEMS}"
        equal "${name}: the site saw two runs and one POST, of the second" "$(visits "${p}")" "GET form, GET form, POST sent"
    else
        check "${name}: one attempt, ok" '(.items[-1].result.attempts | length) == 1 and .items[-1].result.outcome == "ok"' "${ITEMS}"
        check "${name}: nothing says flow_not_permitted" 'tostring | contains("flow_not_permitted") | not' "${ITEMS}"
        equal "${name}: the site saw the form, then one POST" "$(visits "${p}")" "GET form, POST sent"
    fi
    equal "${name}: one POST in all" "$(hits POST "/${p}/sent")" 1
    equal "${name}: it carried what the form holds" "$(jq -r --arg u "/${p}/sent" '[.[] | select(.method == "POST" and .url == $u) | .body] | first' <<< "$(pages_seen)")" "q=lamp"
    equal "${name}: one request, marked as one that acted" "$(sql "SELECT count(*) || '/' || count(acted_at) FROM requests WHERE job_id = '${id}'")" "1/1"
    if [ "${_failed}" -gt "${failed_before}" ]; then dump; fi
}

held "5 s, chromium" http://page-c.test:8091 s-chromium chromium 5
held "5 s, firefox" http://page-d.test:8091 s-firefox firefox 5
# No engine here: the run again is another persona's, which may have the other browser.
held "12 s" http://page-e.test:8091 long '' 12
finish
