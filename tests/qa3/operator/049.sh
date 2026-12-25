#!/usr/bin/env bash
# try: an upgrade to 3.0.0 leaves a sidecar at 2.2.1: one, the other, both, and on the new database
# needs: 2.2.1
# limit: 40m
#
# The images of 2.2.1 are put under the compose files of 3.0.0, which is what
# an operator has who did not build or point one of them anew. The runbook's
# own commands are taken out of docs/runbooks/fetching.md ("Upgrading Kage").
#
# Where this differs from the documents, and why:
#  - `docker compose --file deploy/compose.yaml` is the world's `dc` (its
#    overlays), with `--wait-timeout`; port 8080 is the world's port.
#  - Step 1 (checkout, build) has no way out: the images are built already, so
#    "building" is pointing the variable back at the :dev image.
#  - personas.sweep_interval is 5s (shipped: 1m), so that the log and the
#    healing do not take minutes.
#  - The empty database of 3.0.0 is made by removing the volumes, not by the
#    steps of "Upgrading from 2.x".
#  - Warm-up is off in this world.
#
# Left to the tests that show it already, with sidecars of their own making:
# that the log says it once and not at every sweep (kage-persona
# tests/contexts.rs), that nothing is asked of such a sidecar (kage-browser
# tests/client.rs, kage-scheduler tests/paths.rs). This try is the images.
set -uo pipefail
source "${QA3}/lib.sh"

OTHER_LINE='speaks another contract than Kage'
AGAIN_LINE="speaks Kage's contract again"

# t <no> <what> <must> <got> <0 = it held>
t() {
    local line="$1 $2 | must: $3 | got: $(tr '\n' ' ' <<< "$4" | head -c 400)"
    if [ "$5" -eq 0 ]; then pass "${line}"; else fail "${line}"; fi
}
is() { if [ "$4" = "$3" ]; then t "$1" "$2" "$3" "$4" 0; else t "$1" "$2" "$3" "$4" 1; fi; }

# The fenced block of the runbook's section "Upgrading Kage" that holds a text.
block() {
    awk -v want="$1" '
        /^## Upgrading Kage$/ { inside = 1; next }
        /^## / || /^### / { inside = 0 }
        inside && /^ *```/ { if (fence) { fence = 0; if (index(text, want)) { printf "%s", text; exit } } else { fence = 1; text = "" }; next }
        inside && fence { sub(/^ +/, ""); text = text $0 "\n" }
    ' "${QA_REPO}/docs/runbooks/fetching.md"
}
runbook_up() {
    local text
    text="$(block 'up --detach --wait')"
    case "${text}" in
    'docker compose --file deploy/compose.yaml up --detach --wait'*) ;;
    *) fail "0 the runbook's step 3 is where it was | must: a block with 'up --detach --wait' | got: ${text}"; return 1 ;;
    esac
    dc ${text#docker compose --file deploy/compose.yaml } --wait-timeout 300 >> "${OUT}/up.log" 2>&1
}
runbook_curl() {
    local text
    text="$(block '/readyz')"
    text="${text//http:\/\/127.0.0.1:8080/$(base)}"
    case "${text}" in
    'curl '*) BODY="$(eval "${text}")" ;;
    *) BODY="no curl block in the runbook" ;;
    esac
}

readyz() { call GET /readyz ''; }
# engines named in mismatched_sidecars, in order, as one word
named() { value '[.mismatched_sidecars[].engine] | sort | join("+")'; }
names() { readyz; [ "$(value 'has("mismatched_sidecars")')" = true ] && [ "$(named)" = "$1" ]; }
wait_names() { until_true 60 "/readyz names '$1'" names "$1"; }

got() { echo "HTTP ${STATUS} $(value '"outcome=\(.outcome // .code // "-") reason=\(.reason // "-") engine=\(.persona.engine // "-") attempts=\([.attempts[]? | "\(.engine // "-"):\(.reason // .outcome)"] | join(","))"')"; }

# A page of its own for every fetch: page-a to page-e by turns for the levels
# of a persona, page-f for level 0 alone (its address is a site's scout).
N=0 URL='' PATHNAME=''
mk() {
    N=$((N + 1))
    local hosts=(a b c d e) host
    host="${hosts[$((N % 5))]}"
    if [ "$1" -eq 0 ]; then host=f; fi
    PATHNAME="/049/${N}"
    page "{\"path\":\"${PATHNAME}\",\"body\":\"<html><head><title>Page ${N}</title></head><body><h1>Page ${N}</h1><p>A page with some words to read, number ${N}.</p></body></html>\"}"
    URL="http://page-${host}.test:8091${PATHNAME}"
}
engines() { [ -z "$1" ] || printf '"persona":{"engines":["%s"]}' "$1"; }
# served_ok <no> <what> <level> [engine]
served_ok() {
    mk "$3"
    fetch "${URL}" "$3" "$(engines "${4:-}")"
    local ok=1
    [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && ok=0
    t "$1" "$2" "200 outcome ok${4:+ by $4}" "$(got)" "${ok}"
}
# refused_other <no> <what> <level> <engine>: M6 and M9
refused_other() {
    mk "$3"
    fetch "${URL}" "$3" "$(engines "$4")"
    local ok=1
    [ "$(value .outcome)" = provider_error ] && [ "$(value .reason)" = other_contract ] && ok=0
    t "$1" "$2" "provider_error other_contract" "$(got)" "${ok}"
    is "$1b" "$2: the site was not asked (M9)" 0 "$(asked "${PATHNAME}")"
}

image_of() { docker inspect --format '{{.Config.Image}}' "$(_container "$1")"; }
started_of() { docker inspect --format '{{.State.StartedAt}}' "$(_container "$1")"; }
var_of() { case "$1" in chromium) echo KAGE_BROWSER_CHROMIUM_IMAGE ;; firefox) echo KAGE_BROWSER_FIREFOX_IMAGE ;; esac; }
# log_count <text> <engine>: lines of Kage's log
log_count() { klog | grep -F "$1" | grep -cE "engine.{0,4}$2" || true; }
log_at_least() { [ "$(log_count "$1" "$2")" -ge "$3" ]; }
personas() { cli persona list --json; }
live() { personas | jq "[.personas[] | select(.retired_at == null and .engine == \"$1\")] | length"; }
persona_of() { personas | jq -r "[.personas[] | select(.retired_at == null and .ready and .engine == \"$1\")][0].id // empty"; }

declare -A BEFORE_OTHER
# leave <engine>: its sidecar is that of 2.2.1
leave() {
    BEFORE_OTHER[$1]="$(log_count "${OTHER_LINE}" "$1")"
    setting "$(var_of "$1")=kage-browser-$1:2.2.1"
    if ! recreate "browser-$1" > "${OUT}/leave-$1.log" 2>&1; then
        tail -n 20 "${OUT}/leave-$1.log"
        fail "0 the sidecar of 2.2.1 starts under the compose file of 3.0.0 | must: healthy | got: it did not"
        finish
    fi
    must equal "0 browser-$1 is the image of 2.2.1" "$(image_of "browser-$1")" "kage-browser-$1:2.2.1"
}
build() { setting "$(var_of "$1")=kage-browser-$1:dev"; }
# entry <engine>: what mismatched_sidecars has to say of it
entry() { echo "{\"engine\":\"$1\",\"sidecar_contract\":\"${OLD_CONTRACT}\",\"kage_contract\":\"${NEW_CONTRACT}\"}"; }
listed() { value ".mismatched_sidecars | sort_by(.engine) == [$1]"; }

# log_says <no> <engine>: M4
log_says() {
    until_true 60 "the log names the $2 sidecar" log_at_least "${OTHER_LINE}" "$2" $((BEFORE_OTHER[$2] + 1))
    local line='' ok=1
    if log_at_least "${OTHER_LINE}" "$2" $((BEFORE_OTHER[$2] + 1)); then
        line="$(klog | grep -F "${OTHER_LINE}" | grep -E "engine.{0,4}$2" | tail -n 1)"
    fi
    grep -qF "${OLD_CONTRACT}" <<< "${line}" && grep -qF "${NEW_CONTRACT}" <<< "${line}" && ok=0
    t "$1" "the log says it of $2 with both versions (M4, M8)" "${OTHER_LINE}: ${OLD_CONTRACT} and ${NEW_CONTRACT}" "${line:-no such line}" "${ok}"
}

# admin_asks <no> <engine>: M8
admin_self() { call POST "/v1/admin/personas/$1/selftest" '{}' "$(admin)"; [ "${STATUS}" != 409 ]; }
admin_asks() {
    local id ok=1
    id="$(persona_of "$2")"
    if [ -z "${id}" ]; then skip "$1 an admin request names both versions: no ready $2 persona"; return; fi
    until_true 90 "the persona is free for a self-test" admin_self "${id}"
    [ "${STATUS}" = 503 ] && grep -qF "${OLD_CONTRACT}" <<< "${BODY}" && grep -qF "${NEW_CONTRACT}" <<< "${BODY}" && ok=0
    t "$1" "an admin's self-test of a $2 persona names both versions (M8)" "503, ${OLD_CONTRACT} and ${NEW_CONTRACT}" "HTTP ${STATUS} ${BODY}" "${ok}"
}

# heal_them <no> <engines...>: M10, M11
heal_them() {
    local no="$1" engine kage_before
    shift
    declare -A again
    for engine in "$@"; do
        again[${engine}]="$(log_count "${AGAIN_LINE}" "${engine}")"
        build "${engine}"
    done
    kage_before="$(started_of kage)"
    keep_logs
    runbook_up
    is "${no}a" "the runbook's 'up --detach --wait' succeeds" 0 "$?"
    wait_names ""
    runbook_curl
    is "${no}b" "the runbook's curl shows the upgrade complete (M10, M11)" '[]' "$(jq -c .mismatched_sidecars <<< "${BODY}" 2> /dev/null)"
    readyz
    is "${no}c" "/readyz is ready again (M10)" "200 ready" "${STATUS} $(value .status)"
    is "${no}d" "Kage was not restarted for it (M10)" "${kage_before}" "$(started_of kage)"
    for engine in "$@"; do
        until_true 60 "the log says that ${engine} is right again" log_at_least "${AGAIN_LINE}" "${engine}" $((again[${engine}] + 1))
        is "${no}e" "the log says that ${engine} speaks the contract again (M4)" yes \
            "$(log_at_least "${AGAIN_LINE}" "${engine}" $((again[${engine}] + 1)) && echo yes || echo no)"
    done
    ready 120 # a persona that had to wait for its sidecar is generated by the next sweep
    for engine in "$@"; do
        served_ok "${no}f" "level 2 by ${engine} again (M10)" 2 "${engine}"
        served_ok "${no}g" "level 3 by ${engine} again (M10)" 3 "${engine}"
    done
}

up KAGE__PERSONAS__SWEEP_INTERVAL=5s || exit 3
OLD_CONTRACT="$(jq -r .info.version "${OLD}/sidecar/packages/contract/openapi.json")"
NEW_CONTRACT="$(jq -r .info.version "${QA_REPO}/sidecar/packages/contract/openapi.json")"
note "contract of 2.2.1: ${OLD_CONTRACT}, of this Kage: ${NEW_CONTRACT}"
note "live personas: chromium $(live chromium), firefox $(live firefox)"
must equal "0 the world has personas of both engines" "$([ "$(live chromium)" -ge 1 ] && [ "$(live firefox)" -ge 1 ] && echo yes)" yes

echo "==> before: everything is right"
served_ok 1a "level 0" 0
served_ok 1b "level 1" 1 firefox
served_ok 1c "level 3 by chromium (its context stays open)" 3 chromium
served_ok 1d "level 3 by firefox (its context stays open)" 3 firefox

# one_left <no> <left engine> <right engine>
one_left() {
    local no="$1" old="$2" right="$3"
    echo "==> ${old} is left at 2.2.1"
    leave "${old}"
    wait_names "${old}"
    is "${no}.1" "/readyz stays ready (M1)" "200 ready" "${STATUS} $(value .status)"
    is "${no}.2" "it names ${old} alone, with both versions (M2)" true "$(listed "$(entry "${old}")")"
    note "${BODY}"
    served_ok "${no}.3" "level 0 goes on (M5)" 0
    served_ok "${no}.4" "level 1 goes on (M5)" 1 firefox
    refused_other "${no}.5" "level 2 by ${old} (M6)" 2 "${old}"
    refused_other "${no}.6" "level 3 by ${old} (M6)" 3 "${old}"
    served_ok "${no}.7" "level 2 by ${right}" 2 "${right}"
    served_ok "${no}.8" "level 3 by ${right}" 3 "${right}"
    local i
    for i in 1 2 3 4; do served_ok "${no}.9-${i}" "level 3 naming no engine (M7)" 3; done
    log_says "${no}.10" "${old}"
    admin_asks "${no}.11" "${old}"
}

one_left 2 chromium firefox

# Beyond the Must: a request that is refused should have changed nothing.
id="$(persona_of chromium)"
if [ -n "${id}" ]; then
    call POST "/v1/admin/personas/${id}/regenerate" '' "$(admin)"
    note "regenerate with its sidecar left behind: HTTP ${STATUS} ${BODY}"
    if [ "${STATUS}" = 503 ]; then
        is 2.13 "a regenerate answered 503 leaves the persona as it was (beyond the Must)" "not retired" \
            "$(personas | jq -r ".personas[] | select(.id == \"${id}\") | if .retired_at == null then \"not retired\" else \"retired: \(.retire_reason)\" end")"
    else
        skip "2.13 the regenerate was not refused (it drew the other engine)"
    fi
fi

heal_them 2.14 chromium

one_left 3 firefox chromium
heal_them 3.14 firefox

echo "==> both are left at 2.2.1"
leave chromium
leave firefox
wait_names "chromium+firefox"
is 4.1 "/readyz is 503 not_ready (M3)" "503 not_ready" "${STATUS} $(value .status)"
is 4.2 "only the sidecar check fails (M3)" '{"database":true,"persona":true,"sidecar":false}' "$(jq -cS .checks <<< "${BODY}")"
is 4.3 "both are named with both versions (M2, M3)" true "$(listed "$(entry chromium),$(entry firefox)")"
runbook_curl
is 4.4 "the runbook's curl names both (M11)" 2 "$(value '.mismatched_sidecars | length')"
served_ok 4.5 "level 0 goes on (M5)" 0
served_ok 4.6 "level 1 goes on (M5)" 1 firefox
served_ok 4.7 "level 1 naming no engine goes on (M5)" 1
refused_other 4.8 "level 2 by chromium (M6)" 2 chromium
refused_other 4.9 "level 3 by firefox (M6)" 3 firefox
refused_other 4.10 "level 3 naming no engine (M6)" 3 ""
log_says 4.11 chromium
log_says 4.12 firefox
admin_asks 4.13 chromium

echo "==> Kage started anew beside both"
keep_logs
dc up --detach --no-deps --force-recreate --wait --wait-timeout 300 kage >> "${OUT}/up.log" 2>&1
is 4.16 "Kage starts beside two sidecars of 2.2.1" 0 "$?"
wait_names "chromium+firefox"
is 4.17 "/readyz is 503 (M3)" 503 "${STATUS}"
served_ok 4.18 "level 0 goes on (M5)" 0
served_ok 4.19 "level 1 goes on (M5)" 1 firefox
refused_other 4.20 "level 3 by chromium (M6)" 3 chromium

# The log of the new Kage starts at nothing.
heal_them 4.21 chromium firefox

echo "==> the upgrade from 2.x: an empty database, and the Firefox image was not built"
setting "$(var_of firefox)=kage-browser-firefox:2.2.1"
keep_logs
dc down > /dev/null 2>&1
docker volume rm "qa-${WORLD}_pgdata" "qa-${WORLD}_personas" "qa-${WORLD}_artifacts" > /dev/null
runbook_up
is 5.1 "the runbook's 'up --detach --wait' starts the stack" 0 "$?"
admin_key
client_key
reload
a_persona() { [ "$(personas | jq '[.personas[] | select(.ready)] | length')" -ge 1 ]; }
must until_true 150 "a persona is ready" a_persona
sleep 45 # nine sweeps: whatever can be generated has been
note "live personas after 45 s, with three proxies: chromium $(live chromium), firefox $(live firefox)"
is 5.2 "no persona is generated for the Firefox sidecar (M9)" 0 "$(live firefox)"
wait_names firefox
is 5.3 "/readyz is ready (M1)" "200 ready" "${STATUS} $(value .status)"
served_ok 5.4 "level 0 goes on (M5)" 0
served_ok 5.5 "level 1 goes on (M5)" 1
served_ok 5.6 "level 2 by chromium" 2 chromium
served_ok 5.7 "level 3 naming no engine (M7)" 3
mk 3
fetch "${URL}" 3 "$(engines firefox)"
note "level 3 asked of firefox, which has no persona: $(got)"
mk 1
fetch "${URL}" 1 "$(engines firefox)"
note "level 1 asked of firefox, which has no persona: $(got)"
build firefox
keep_logs
runbook_up
is 5.8 "the runbook's 'up --detach --wait' after the build" 0 "$?"
must ready 180
wait_names ""
is 5.9 "it heals: personas of firefox are generated by themselves (M10)" yes "$([ "$(live firefox)" -ge 1 ] && echo yes)"
served_ok 5.10 "level 1 again (M10)" 1
served_ok 5.11 "level 3 by firefox again (M10)" 3 firefox

skip "6.1 step 1's 'git checkout' and 'docker compose build': the world has no way out, the images are built before it"
skip "6.2 'no warm-up visit' of a sidecar left behind (M9): warm-up is off in this world"

finish
