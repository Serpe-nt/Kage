#!/usr/bin/env bash
# try: consent dialogs through the whole stack, both engines: level 2 leaves them, level 3 answers once (reject, or accept by policy), none at a second visit nor after the sidecar restarts
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

echo "==> the recognisers are in force, and the two answers of the policy"
add_rules <<'Y' > /dev/null
  lenient.kage.test: { consent: accept }
  wall.field.test: { consent: accept }
Y
call POST /v1/admin/policies/reload '' "$(admin)"
must check "the shipped recognisers are in force" '.consent_platforms >= 3'
for pair in fixture.kage.test=reject rules.kage.test=reject lenient.kage.test=accept wall.field.test=accept; do
    call GET "/v1/policies/domains/${pair%%=*}"
    must equal "the policy of ${pair%%=*}" "$(value .policy.consent)" "${pair#*=}"
done

# consent <outcome> <platform|null> <asked> <answered|null> <layer|null>: what the result has to say
consent() {
    jq --null-input --compact-output --sort-keys --arg o "$1" --arg p "$2" --arg a "$3" --arg d "$4" --argjson l "$5" \
        'def n: if . == "null" then null else . end; {outcome: $o, platform: ($p | n), asked: $a, answered: ($d | n), layer: $l}'
}
of_run() { get "${SITE}/__kage/reports" | jq --compact-output --arg run "$1" '[.[] | select(.page == "consent" and .run == $run)]'; }
# The page reports by beacon, so what it says may come a moment after the answer.
await_reports() { # <clicks wanted>
    local _
    for _ in $(seq 1 10); do
        SAID="$(of_run "${RUN}")"
        if jq --exit-status --argjson want "$1" '([.[] | select(has("shown"))] | length) >= 1 and ([.[] | select(has("clicked"))] | length) >= $want' <<< "${SAID}" > /dev/null 2>&1; then return 0; fi
        sleep 1
    done
}
logs_once() {
    [ "${logged}" = 0 ] || return 0
    logged=1
    echo "     --- kage"; klog kage | tail -n 30
    echo "     --- browser-${engine}"; klog "browser-${engine}" | tail -n 30
}

# visit <what> <host> <page[?query]> <level> <shown true|false> <clicks a,b> <wheels before the first click 0|some|-> <consent JSON|left out>
visit() {
    local what="$1" host="$2" target="$3" level="$4" shown="$5" clicks="$6" wheels="$7" wanted="$8"
    count=$((count + 1))
    RUN="${engine}-${count}"
    local sep='?' more="\"session_id\":\"${session}\"" want_clicks=0
    case "${target}" in *\?*) sep='&' ;; esac
    if [ "${level}" = 3 ]; then
        more="${more},\"behavior\":{\"scroll_depth\":0.3,\"dwell_ms\":3000}"
        asked3=$((asked3 + 1))
        case "${wanted}" in
        *'"outcome":"answered"'*) n_answered=$((n_answered + 1)) ;;
        *'"outcome":"no_control"'*) n_nocontrol=$((n_nocontrol + 1)) ;;
        *'"outcome":"not_seen"'*) n_notseen=$((n_notseen + 1)) ;;
        esac
        case "${wanted}" in *'"layer":2'*) n_layer2=$((n_layer2 + 1)) ;; esac
    fi
    if [ -n "${clicks}" ]; then want_clicks="$(awk -F, '{ print NF }' <<< "${clicks}")"; fi
    fetch "http://${host}:8088/consent/${target}${sep}run=${RUN}&turns" "${level}" "${more}"
    # One that outlasts the server's wall time goes on as a job: its result is read when that has ended.
    if [ "${STATUS}" = 202 ]; then
        local result
        result="$(value .id)"
        job_end "$(value .job_id)" 120
        call GET "/v1/results/${result}"
    fi
    await_reports "${want_clicks}"

    local got_report got_shown got_clicks got_wheels clean requests heard heard_wanted hand=''
    got_report="$(jq --compact-output --sort-keys 'if (.behavior | type) != "object" then "no behavior" elif (.behavior | has("consent")) then .behavior.consent else "left out" end' <<< "${BODY}" 2> /dev/null)"
    [ "${got_report}" != '"left out"' ] || got_report='left out'
    got_shown="$(jq --raw-output '[.[] | select(has("shown")) | .shown | tostring] | join(",")' <<< "${SAID}")"
    got_clicks="$(jq --raw-output '[.[] | select(has("clicked")) | .clicked] | join(",")' <<< "${SAID}")"
    got_wheels="$(jq --raw-output '[.[] | select(has("clicked")) | .wheels] | if length == 0 then "-" elif .[0] == 0 then "0" else "some" end' <<< "${SAID}")"
    # A person's click: trusted, by a mouse that travelled, nothing of the page changed, no choice turned.
    clean="$(jq --raw-output 'if ([.[] | select(has("clicked")) | select((.trusted and .pointer == "mouse" and .moves > 0 and .foreign == 0) | not)] | length) == 0 and ([.[] | select(has("toggled"))] | length) == 0 then "yes" else "no" end' <<< "${SAID}")"
    requests="$(site_seen | jq --arg run "run=${RUN}&" '[.[] | select(.path | contains($run))] | length')"
    if [ "$(value .outcome)" = ok ]; then broken=0; else broken=$((broken + 1)); fi

    # The notice below the first view is answered only where the scrolling brought it into the window.
    case "${target}" in
    footer*)
        if [ "$(value .outcome)" = ok ] && [ -z "${got_clicks}" ] && [ -n "${clicks}" ] && [ "$(value .behavior.consent.outcome)" = not_seen ]; then
            not_met "${engine} ${what}: level ${level} ${host}/${target}: the notice was not seen (scroll_reached $(value .behavior.scroll_reached))"
            footer_missed="${footer_missed} ${host}"
            n_answered=$((n_answered - 1)) n_notseen=$((n_notseen + 1))
            return
        fi
        if [[ "${footer_missed}" == *" ${host}"* ]]; then
            not_met "${engine} ${what}: level ${level} ${host}/${target}: the first visit never answered"
            if [ "$(value .behavior.consent.outcome)" = answered ]; then n_answered=$((n_answered + 1)) n_notseen=$((n_notseen - 1)); fi
            return
        fi
        ;;
    esac

    heard="outcome=$(value .outcome) shown=${got_shown} clicks=[${got_clicks}] wheels_before=${got_wheels} like_a_person=${clean} requests=${requests}"
    heard_wanted="outcome=ok shown=${shown} clicks=[${clicks}] wheels_before=${wheels} like_a_person=yes requests=1"
    if [ "${level}" = 2 ]; then
        hand="$(jq --raw-output '"\(.behavior.moves // 0)/\(.behavior.notches // 0)"' <<< "${BODY}" 2> /dev/null)"
        heard="${heard} moves/notches=${hand} wheel_heard=$(jq '[.[] | select(has("turned"))] | length' <<< "${SAID}")"
        heard_wanted="${heard_wanted} moves/notches=0/0 wheel_heard=0"
    fi
    local all=true
    equal "${engine} ${what}: level ${level} ${host}/${target}, the page heard" "${heard}" "${heard_wanted}"
    [ "${HELD}" = true ] || all=false
    # No `behavior` at all on a still visit leaves the member out as well.
    if [ "${level}" = 2 ] && [ "${got_report}" = '"no behavior"' ]; then
        note "the result has no behavior at all"
        got_report='left out'
    fi
    equal "${engine} ${what}: level ${level} ${host}/${target}, the result says" "${got_report}" "${wanted}"
    [ "${HELD}" = true ] || all=false
    if [ "${all}" = false ]; then
        note "HTTP ${STATUS} after ${TOOK} s; reason $(value .reason); attempts $(value '[.attempts[]? | "\(.outcome):\(.reason)"] | join(",")')"
        note "behavior: $(value '.behavior | tostring')"
        note "the page said: ${SAID}"
        [ "$(value .outcome)" = ok ] || note "the answer: ${BODY:0:2000}"
        logs_once
    fi
}

# counted [pattern]: the sum of kage_consent_dialogs_total of this engine
counted() {
    call GET /metrics '' "$(admin)"
    grep '^kage_consent_dialogs_total{' <<< "${BODY}" | grep "engine=\"${engine}\"" | grep -- "${1:-}" | awk '{ sum += $NF } END { print sum + 0 }'
}

# Three pages in a row that were not read: the rest of this engine says nothing more.
going() { [ "${broken}" -lt 3 ] || { note "${engine}: three visits in a row were not ok: the rest of this engine is left out"; return 1; }; }
back() { healthy "browser-${engine}"; }

one_engine() {
    echo "==> ${engine}"
    session="s082-${engine}" count=0 asked3=0 n_answered=0 n_nocontrol=0 n_notseen=0 n_layer2=0 logged=0 broken=0 footer_missed=''
    call POST /v1/sessions "{\"id\":\"${session}\",\"persona\":{\"engines\":[\"${engine}\"]}}"
    expect 201 "${engine}: a session is opened, so that every visit is one persona's"
    [ "${HELD}" = true ] || return
    equal "${engine}: of that engine" "$(value .persona.engine)" "${engine}"
    local before before_answered before_nocontrol before_notseen before_layer2 kind platform wheels
    before="$(counted)" before_answered="$(counted 'outcome="answered"')" before_nocontrol="$(counted 'outcome="no_control"')"
    before_notseen="$(counted 'outcome="not_seen"')" before_layer2="$(counted 'layer="2"')"

    visit "the ordinary case, a page without a dialog" fixture.kage.test none 3 false '' - "$(consent not_seen null reject null null)"
    [ "${broken}" = 0 ] || { echo "     the rest of ${engine} needs this: leaving it out"; return; }

    echo "==> ${engine}: level 2 touches nothing"
    for kind in onetrust didomi usercentrics text; do
        going || return
        visit "a still visit" fixture.kage.test "${kind}" 2 true '' - 'left out'
    done
    visit "a still visit where the policy accepts" lenient.kage.test onetrust 2 true '' - 'left out'
    equal "${engine}: the still visits are not in the metric" "$(($(counted) - before))" "${asked3}"

    echo "==> ${engine}: refused by default, once; the next visit has no dialog"
    for kind in onetrust didomi usercentrics text footer; do
        going || return
        platform="${kind}" wheels=0
        case "${kind}" in text) platform=text ;; footer) platform=text wheels=some ;; esac
        visit "first visit" fixture.kage.test "${kind}" 3 true reject "${wheels}" "$(consent answered "${platform}" reject reject 1)"
        visit "second visit" fixture.kage.test "${kind}" 3 false '' - "$(consent not_seen null reject null null)"
    done
    going || return
    visit "no refusal to be had" fixture.kage.test accept-only 3 true '' - "$(consent no_control text reject null 1)"
    visit "refusal behind the settings" rules.kage.test settings-only 3 true settings,reject 0 "$(consent answered onetrust reject reject 2)"
    visit "second visit" rules.kage.test settings-only 3 false '' - "$(consent not_seen null reject null null)"
    visit "a save with every choice off" rules.kage.test 'text-settings?layer=save' 3 true settings,save 0 "$(consent answered text reject reject 2)"
    visit "second visit" rules.kage.test 'text-settings?layer=save' 3 false '' - "$(consent not_seen null reject null null)"

    echo "==> ${engine}: accepted where the policy says so"
    for kind in onetrust didomi usercentrics text footer text-settings; do
        going || return
        platform="${kind}" wheels=0
        case "${kind}" in text | text-settings) platform=text ;; footer) platform=text wheels=some ;; esac
        visit "first visit" lenient.kage.test "${kind}" 3 true accept "${wheels}" "$(consent answered "${platform}" accept accept 1)"
        visit "second visit" lenient.kage.test "${kind}" 3 false '' - "$(consent not_seen null accept null null)"
    done
    going || return
    visit "accepting is all there is" lenient.kage.test accept-only 3 true accept 0 "$(consent answered text accept accept 1)"
    # Last, so that the sidecar is stopped soon after this answer was given.
    visit "first visit" wall.field.test settings-only 3 true accept 0 "$(consent answered onetrust accept accept 1)"
    visit "second visit" wall.field.test settings-only 3 false '' - "$(consent not_seen null accept null null)"

    equal "${engine}: the metric counts one per level-3 page, by how it ended" \
        "all=$(($(counted) - before)) answered=$(($(counted 'outcome="answered"') - before_answered)) no_control=$(($(counted 'outcome="no_control"') - before_nocontrol)) not_seen=$(($(counted 'outcome="not_seen"') - before_notseen)) layer2=$(($(counted 'layer="2"') - before_layer2))" \
        "all=${asked3} answered=${n_answered} no_control=${n_nocontrol} not_seen=${n_notseen} layer2=${n_layer2}"
    if [ "${HELD}" != true ]; then
        call GET /metrics '' "$(admin)"
        grep '^kage_consent_dialogs_total' <<< "${BODY}"
    fi

    echo "==> ${engine}: the answer is in the profile, also after its sidecar is restarted"
    going || return
    logged=0
    svc restart "browser-${engine}" > /dev/null 2>&1
    until_true 120 "${engine}: the sidecar is healthy again" back
    [ "${HELD}" = true ] || { logs_once; return; }
    after_restart "after the restart, a cookie given just before" wall.field.test settings-only "$(consent not_seen null accept null null)"
    after_restart "after the restart, a cookie" fixture.kage.test onetrust "$(consent not_seen null reject null null)"
    after_restart "after the restart, local storage" lenient.kage.test usercentrics "$(consent not_seen null accept null null)"
}
after_restart() { # <what> <host> <page> <consent JSON>
    visit "$1" "$2" "$3" 3 false '' - "$4"
    [ "${broken}" = 0 ] || note "browser-${engine}: restarts $(restarts "browser-${engine}"), exit code $(exit_code "browser-${engine}"), $(healthy "browser-${engine}" && echo healthy || echo not healthy)"
}

for engine in chromium firefox; do
    one_engine
    call DELETE "/v1/sessions/s082-${engine}"
done
finish
