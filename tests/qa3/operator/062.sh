#!/usr/bin/env bash
# try: each of the four policy files broken while Kage runs (bad YAML, unknown key, cut, empty, deleted, by rename)
# limit: 30m
#
# Must (README "Per-site behaviour is data", spec 17, runbooks, CHANGELOG F127 and F311):
# a broken file keeps the last good policy and raises `policy_reload_failed`, once per
# breakage; requests go on; POST /v1/admin/policies/reload answers 422; the good file is
# taken again with no restart and no further alert. A deleted consent-dialogs.yaml is
# no fault: no dialog is recognised and nothing is raised.
# "The last good one holds" is shown by what each file does, not by a count:
#   domains.yaml          a floor of level 2 for page-a.test
#   pacing-profiles.yaml  a profile of the try's own with a daily cap of 4321 (page-b.test)
#   block-signatures.yaml a rule of the try's own that calls one page a soft block (page-c.test)
#   consent-dialogs.yaml  the shipped onetrust recogniser answering a dialog at level 3 (page-d.test)
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3
P="$(policies)"
WORK="$(mktemp --directory)"
trap 'rm -rf "${WORK}"' EXIT

# --- what is said ----------------------------------------------------------
# verdict <no> <what> <must> <got> <1 when it held>
verdict() {
    if [ "$5" = 1 ]; then pass "$1 $2 | must: $3 | got: $4"; else fail "$1 $2 | must: $3 | got: $4"; fi
}
yes_if() { if "$@"; then echo 1; else echo 0; fi; }
# wait_for <seconds> <command ...>: quiet; fails when it never succeeds.
wait_for() {
    local end=$((SECONDS + $1))
    shift
    while ! "$@"; do
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 1
    done
}

# --- what Kage says of itself ----------------------------------------------
alerts() { sql "SELECT count(*) FROM health_events WHERE kind = 'policy_reload_failed'"; }
more_alerts_than() { [ "$(alerts)" -gt "$1" ]; }
last_alert() {
    sql "SELECT severity || ' ' || (details->'details'->>'file') || ' ' || replace(details->'details'->>'error', chr(10), ' ') FROM health_events WHERE kind = 'policy_reload_failed' ORDER BY at DESC, id DESC LIMIT 1"
}
reloads() { klog kage | grep -c 'policies reloaded'; }
more_reloads_than() { [ "$(reloads)" -gt "$1" ]; }

# --- what each file does ---------------------------------------------------
# Each probe leaves GOT and succeeds when what it saw is what it was asked for.
floor_is() { # floor_is <level>
    call GET /v1/policies/domains/page-a.test
    GOT="min_level $(value .min_level) (HTTP ${STATUS})"
    [ "$(value .min_level)" = "$1" ]
}
below_floor_refused() {
    fetch http://page-a.test:8091/ok 0
    GOT="${GOT}; a level 0 fetch: HTTP ${STATUS} $(value '.code // .outcome')"
    [ "${STATUS}" = 422 ] && [ "$(value .code)" = level_below_policy ]
}
cap_is() { # cap_is <pages a day>
    call GET /v1/policies/domains/page-b.test
    GOT="daily cap $(value .pacing_profile.daily_cap_per_persona_per_domain) (HTTP ${STATUS})"
    [ "$(value .pacing_profile.daily_cap_per_persona_per_domain)" = "$1" ]
}
wall_is() { # wall_is <block type>
    fetch http://page-c.test:8091/wall 0
    GOT="HTTP ${STATUS} outcome $(value .outcome) block $(value '.block.type')"
    [ "$(value .outcome)" = soft_block ] && [ "$(value .block.type)" = "$1" ]
}
dialog_is() { # dialog_is <platform>, or `none`: no dialog answered
    fetch http://page-d.test:8091/consent 3 '"persona":{"engines":["chromium"]}'
    GOT="HTTP ${STATUS} outcome $(value .outcome) consent $(value '.behavior.consent | if . == null then "null" else "\(.outcome) \(.platform)" end')"
    [ "$(value .outcome)" = ok ] || return 1
    if [ "$1" = none ]; then
        [ "$(value '.behavior.consent.platform // "null"')" = null ]
    else
        [ "$(value .behavior.consent.platform)" = "$1" ] && [ "$(value .behavior.consent.outcome)" = answered ]
    fi
}
# holds <file>: the good content of that file is what is in force.
holds() {
    case "$1" in
    domains) floor_is 2 && below_floor_refused ;;
    pacing-profiles) cap_is 4321 ;;
    block-signatures) wall_is qa3_wall ;;
    consent-dialogs) dialog_is onetrust ;;
    esac
}
must_hold_text() {
    case "$1" in
    domains) echo "floor 2 for page-a.test, a level 0 fetch refused level_below_policy" ;;
    pacing-profiles) echo "page-b.test keeps the daily cap 4321" ;;
    block-signatures) echo "the wall page is soft_block qa3_wall" ;;
    consent-dialogs) echo "the onetrust dialog is answered at level 3" ;;
    esac
}
goes_on() { # goes_on <level>
    fetch http://page-e.test:8091/ok "$1"
    GOT="HTTP ${STATUS} outcome $(value .outcome) after ${TOOK} s"
    [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]
}

# --- how a file is broken and put back --------------------------------------
# by_rename <content file> <policy name>: written aside, moved over.
by_rename() {
    cp "$1" "${P}/.qa3-staged"
    chmod a+r "${P}/.qa3-staged"
    mv --force "${P}/.qa3-staged" "${P}/$2.yaml"
}
in_place() { # in_place <content file> <policy name>
    cat "$1" > "${P}/$2.yaml"
    chmod a+r "${P}/$2.yaml"
}
# cut_of <file> <literal>: the good content up to the end of the last <literal>.
cut_of() {
    local offset
    offset="$(grep --byte-offset --only-matching --fixed-strings -- "$2" "$1" | tail -n 1 | cut -d: -f1)"
    [ -n "${offset}" ] || { _bench "no place to cut $(basename "$1")"; return 1; }
    head -c $((offset + ${#2})) "$1"
}
bad_yaml() { cat "$1"; printf '\n}{ [\n'; }
unknown_key() { # unknown_key <good file> <policy name>
    if [ "$2" = pacing-profiles ]; then
        sed '/^human:$/a\  zz_qa3: 1' "$1"
    else
        cat "$1"
        printf '\nzz_qa3: 1\n'
    fi
}
cut_short() { # cut_short <good file> <policy name>: ends inside a `{` or a `[`
    case "$2" in
    domains) cut_of "$1" '.test: { breaker_' ;;
    pacing-profiles) cut_of "$1" 'gap_ms: { dist' ;;
    block-signatures) cut_of "$1" 'header: { name' ;;
    consent-dialogs) cut_of "$1" 'marker: ["#' ;;
    esac
}
break_it() { # break_it <policy name> <how>
    local good="${WORK}/good/$1.yaml" bad="${WORK}/bad.yaml"
    case "$2" in
    bad-yaml) bad_yaml "${good}" > "${bad}" ; in_place "${bad}" "$1" ;;
    unknown-key) unknown_key "${good}" "$1" > "${bad}" ; in_place "${bad}" "$1" ;;
    cut) cut_short "${good}" "$1" > "${bad}" ; in_place "${bad}" "$1" ;;
    empty) : > "${P}/$1.yaml" ;;
    deleted) rm --force "${P}/$1.yaml" ;;
    renamed-bad) bad_yaml "${good}" > "${bad}" ; by_rename "${bad}" "$1" ;;
    esac
}

# --- the good set -------------------------------------------------------------
page '{"path":"/ok","body":"<h1>Fine</h1><p>A page with enough words to be read by anybody who comes by.</p>"}'
page '{"path":"/wall","body":"<h1>Hello</h1><p>qa3-wall-marker stands on this page.</p>"}'
page '{"path":"/consent","body":"<h1>News</h1><p>A page with some words about the day.</p><div id=\"onetrust-banner-sdk\" style=\"position:fixed;bottom:0;left:0;right:0;padding:24px;background:#ddd\">We use cookies. <button id=\"onetrust-reject-all-handler\" onclick=\"this.parentNode.remove()\">Reject All</button> <button id=\"onetrust-accept-btn-handler\" onclick=\"this.parentNode.remove()\">Accept All</button></div>"}'

printf '\nqa3:\n  gap_ms: { dist: uniform, min: 300, max: 1200 }\n  burst_pages: { min: 50, max: 50 }\n  burst_break_ms: { dist: uniform, min: 0, max: 0 }\n  daily_cap_per_persona_per_domain: 4321\n  domain_concurrency: 10\n  domain_rpm: 300\n' >> "${P}/pacing-profiles.yaml"
sed --in-place '/^rules:$/a\  - { id: qa3-wall, vendor: generic, type: qa3_wall, outcome: soft_block, confidence: 0.99, priority: 1000, cooldown: none, retryable: false, when: { body: qa3-wall-marker } }' "${P}/block-signatures.yaml"
printf '  page-a.test: { min_level: 2 }\n  page-b.test: { pacing: qa3 }\n  page-c.test: { breaker_threshold: 1000 }\n' | add_rules
reload
expect 200 "0a the good set of the try is taken | must: 200 | got: HTTP ${STATUS}"
[ "${HELD}" = true ] || finish
mkdir -p "${WORK}/good"
cp "${P}"/*.yaml "${WORK}/good/"
platforms="$(value .consent_platforms)"

number=0
for file in domains pacing-profiles block-signatures consent-dialogs; do
    number=$((number + 1))
    holds "${file}"
    held=$?
    verdict "${number}0" "${file}: before anything is broken" "$(must_hold_text "${file}")" "${GOT}" "$([ "${held}" = 0 ] && echo 1 || echo 0)"
    if [ "${held}" != 0 ]; then
        skip "${number} ${file}: its breakages, as what shows the last good one does not show it while all is well"
        continue
    fi

    for how in bad-yaml unknown-key cut empty deleted renamed-bad; do
        id="${number}.${how}."
        note "--- ${file}.yaml: ${how}"
        before="$(alerts)"
        reloaded="$(reloads)"
        break_it "${file}" "${how}"

        if [ "${file}" = consent-dialogs ] && [ "${how}" = deleted ]; then
            wait_for 30 more_reloads_than "${reloaded}"
            sleep 4
            raised=$(($(alerts) - before))
            verdict "${id}a" "no alert for the file that may be absent" "0 events" "${raised} events" "$(yes_if [ "${raised}" -eq 0 ])"
            dialog_is none && ok=1 || ok=0
            verdict "${id}b" "no dialog is recognised, requests go on" "outcome ok, no dialog answered" "${GOT}" "${ok}"
            reload
            verdict "${id}c" "a forced reload takes it" "200, consent_platforms 0" "HTTP ${STATUS}, consent_platforms $(value .consent_platforms)" \
                "$(yes_if [ "${STATUS} $(value .consent_platforms)" = "200 0" ])"
        else
            wait_for 30 more_alerts_than "${before}"
            sleep 5
            raised=$(($(alerts) - before))
            verdict "${id}a" "the alert is raised, once" "1 event of policy_reload_failed" "${raised} events" "$(yes_if [ "${raised}" -eq 1 ])"
            if [ "${raised}" -ge 1 ]; then
                said="$(last_alert)"
                ok=0
                if [[ "${said}" == "critical /etc/kage/policies/${file}.yaml "* ]]; then ok=1; fi
                case "${how}" in
                bad-yaml | cut | renamed-bad) grep -q 'line [0-9]' <<< "${said}" || ok=0 ;;
                unknown-key) grep -q 'zz_qa3' <<< "${said#* * }" || ok=0 ;;
                esac
                verdict "${id}b" "the alert says what is wrong" "critical, ${file}.yaml, the line of what is not YAML or the unknown key" "${said:0:400}" "${ok}"
            fi
            holds "${file}" && ok=1 || ok=0
            verdict "${id}c" "the last good one holds" "$(must_hold_text "${file}")" "${GOT}" "${ok}"
            goes_on 0 && ok=1 || ok=0
            verdict "${id}d" "requests go on" "200 ok" "${GOT}" "${ok}"
            if [ "${how}" = bad-yaml ]; then
                goes_on 2 && ok=1 || ok=0
                verdict "${id}e" "requests go on in a browser" "200 ok" "${GOT}" "${ok}"
            fi
            call POST /v1/admin/policies/reload '' "$(admin)"
            ok=0
            if [ "${STATUS} $(value .code)" = "422 validation_failed" ] && grep -q "${file}.yaml" <<< "$(value .detail)"; then ok=1; fi
            verdict "${id}f" "a forced reload is refused" "422 validation_failed naming ${file}.yaml" "HTTP ${STATUS} $(value .code): $(value .detail | head -c 300)" "${ok}"
        fi

        # The good content again, without a reload of the try's own: the watcher
        # takes it. Where the file was broken by a rename or removed, by a rename.
        sleep 2
        standing="$(alerts)"
        reloaded="$(reloads)"
        case "${how}" in
        deleted | renamed-bad) by_rename "${WORK}/good/${file}.yaml" "${file}" ;;
        *) in_place "${WORK}/good/${file}.yaml" "${file}" ;;
        esac
        wait_for 30 more_reloads_than "${reloaded}" && ok=1 || ok=0
        verdict "${id}g" "the good file is taken again with no restart" "a new line 'policies reloaded' within 30 s" "$([ "${ok}" = 1 ] && echo "one came" || echo "none came")" "${ok}"
        holds "${file}" && ok=1 || ok=0
        verdict "${id}h" "it is in force" "$(must_hold_text "${file}")" "${GOT}" "${ok}"
        sleep 4
        after="$(alerts)"
        verdict "${id}i" "the alert is over" "no further event" "$((after - standing)) further events" "$(yes_if [ "${after}" -eq "${standing}" ])"
    done

    # A valid change that arrives by a rename, as an editor or a tool saves.
    case "${file}" in
    domains) sed 's/page-a\.test: { min_level: 2 }/page-a.test: { min_level: 3 }/' "${WORK}/good/${file}.yaml" > "${WORK}/changed.yaml" ; probe=(floor_is 3) ;;
    pacing-profiles) sed 's/daily_cap_per_persona_per_domain: 4321/daily_cap_per_persona_per_domain: 4322/' "${WORK}/good/${file}.yaml" > "${WORK}/changed.yaml" ; probe=(cap_is 4322) ;;
    block-signatures) sed 's/type: qa3_wall,/type: qa3_wall_two,/' "${WORK}/good/${file}.yaml" > "${WORK}/changed.yaml" ; probe=(wall_is qa3_wall_two) ;;
    consent-dialogs) sed 's/^  - id: onetrust$/  - id: onetrust_two/' "${WORK}/good/${file}.yaml" > "${WORK}/changed.yaml" ; probe=(dialog_is onetrust_two) ;;
    esac
    before="$(alerts)"
    reloaded="$(reloads)"
    by_rename "${WORK}/changed.yaml" "${file}"
    wait_for 30 more_reloads_than "${reloaded}"
    "${probe[@]}" && ok=1 || ok=0
    verdict "${number}7" "${file}: a valid change by rename is taken" "${probe[*]}" "${GOT}" "${ok}"
    by_rename "${WORK}/good/${file}.yaml" "${file}"
    sleep 3
    verdict "${number}8" "${file}: and raises nothing" "no new event" "$(($(alerts) - before)) new events" "$(yes_if [ "$(alerts)" -eq "${before}" ])"
done

# The end: every file is good again, nothing was restarted, nothing more comes.
standing="$(alerts)"
sleep 20
verdict 90 "nothing more is raised once all files are good" "no new event in 20 s" "$(($(alerts) - standing)) new events" "$(yes_if [ "$(alerts)" -eq "${standing}" ])"
reload
verdict 91 "the set is whole again" "200, ${platforms} consent platforms" "HTTP ${STATUS}, $(value .consent_platforms) consent platforms" \
    "$(yes_if [ "${STATUS} $(value .consent_platforms)" = "200 ${platforms}" ])"
logged="$(klog kage | grep -c 'policy_reload_failed')"
verdict 92 "the alerts are in the log too" "at least ${standing} lines with policy_reload_failed" "${logged} lines" "$(yes_if [ "${logged}" -ge "${standing}" ])"
verdict 93 "kage ran through all of it" "0 restarts" "$(restarts kage) restarts" "$(yes_if [ "$(restarts kage)" = 0 ])"
skip "94 an invalid file at start is refused: crates/kage/tests/cli.rs shows it"
skip "95 a cut at a line boundary that leaves a valid file: the documents promise nothing for it"
skip "96 the recogniser list cleared by {} and the entries by domains: {}: crates/kage-core/src/policy/store.rs shows it"
finish
