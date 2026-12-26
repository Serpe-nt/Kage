#!/usr/bin/env bash
# try: a plain exit is given a country, loses it, is taken out and put back under another id: who reads, by which address level 0 goes
# limit: 35m
#
# The list has proxy-a and proxy-b with a country and proxy-c, "X", without one.
# The site's word decides: the responder says from which proxy's address every
# request came. F74, docs/01-spec.md 25, docs/runbooks/proxies.md "Plain exits".
set -uo pipefail
source "${QA3}/lib.sh"

# The list's folder is outside OUT (it holds logins). A folder is mounted, not
# a file, so that a file renamed into place is seen.
TMP="$(mktemp --directory /tmp/qa3-076.XXXXXX)"
mkdir "${TMP}/list"
chmod 755 "${TMP}" "${TMP}/list"
trap 'rm -rf "${TMP}"' EXIT

entry() { echo "  - {host: proxy-$1, port: 3128, username: provider-$1, password: e2e-only-$1$2}"; }
# write_list <X's further members, or 'gone'>: the whole file, in one rename.
# X is declared AT when it has a country, so that a request can ask for it.
write_list() {
    {
        echo "proxies:"
        entry a ", country: DE"
        entry b ", country: DE"
        if [ "$1" != gone ]; then entry c "$1"; fi
    } > "${TMP}/list/.new"
    chmod 644 "${TMP}/list/.new"
    mv "${TMP}/list/.new" "${TMP}/list/proxies.txt"
}
write_list ""
cat > "${TMP}/overlay.yaml" << EOF
services:
  kage:
    environment:
      KAGE__PROXIES__STATIC_LIST: ""
      KAGE__PROXIES__STATIC_LIST_FILE: /etc/kage/list/proxies.txt
    volumes:
      - ${TMP}/list:/etc/kage/list:ro
EOF

# Shorter than shipped, only so that an edit of the file is taken in seconds:
# sync 10 min, probe 5 min, persona sweep 1 min. missing_syncs stays at 3.
# Firefox personas only: Chrome ones have no level 1.
up "--overlay=${TMP}/overlay.yaml" QA_PERSONAS=2 \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    KAGE__PROXIES__SYNC_INTERVAL=15s \
    KAGE__PROXIES__HEALTH__INTERVAL=10s \
    KAGE__PERSONAS__SWEEP_INTERVAL=15s || exit 3

address() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(_container "$1")"; }
IP_A="$(address proxy-a)" IP_B="$(address proxy-b)" IP_X="$(address proxy-c)"
must equal "control: the three proxies have three addresses" \
    "$(printf '%s\n' "${IP_A}" "${IP_B}" "${IP_X}" | grep . | sort -u | grep -c .)" 3

# One answer for every path of every name of the responder.
page '{"path":"*","headers":{"content-type":"text/html; charset=utf-8"},"body":"<!doctype html><html><head><title>A page</title></head><body><h1>A page</h1><p>An ordinary page with a few words of plain text, so that it reads as a page and as nothing else.</p></body></html>"}' || exit 3

# --- what is asked ----------------------------------------------------------

AT='"persona":{"countries":["AT"]}'
N=0 P='' UA=''
# ask <site> <level> [more members]: one fetch of a path nothing asked before.
ask() {
    N=$((N + 1))
    P="/p${N}"
    CALL_LIMIT=150 fetch "http://$1:8091${P}" "$2" "${3:-}"
    ANSWER="$(value '"\(.outcome // .code)"')"
    WHY="$(value '"\(.reason // .code) \(.retry_at)"')"
    local seen
    seen="$(pages_seen)"
    local ip
    WHO=""
    for ip in $(jq -r --arg h "$1" --arg p "${P}" '[.[] | select(.host == $h and .url == $p) | .from] | unique | .[]' <<< "${seen}"); do
        case "${ip}" in
        "${IP_A}") WHO="${WHO:+${WHO},}A" ;;
        "${IP_B}") WHO="${WHO:+${WHO},}B" ;;
        "${IP_X}") WHO="${WHO:+${WHO},}X" ;;
        *) WHO="${WHO:+${WHO},}unknown" ;;
        esac
    done
    WHO="${WHO:-nobody}"
    UA="$(jq -r --arg h "$1" --arg p "${P}" '[.[] | select(.host == $h and .url == $p) | .headers["user-agent"] // ""] | if length == 0 then "none" elif all(startswith("kage/")) then "kage" else "other" end' <<< "${seen}")"
    note "level $2 $1${P}: ${ANSWER}, came from ${WHO} (client: ${UA}) ${WHY}"
}
# level0 <what> <site> <expected address: X, A, B or AorB>
level0() {
    ask "$2" 0
    local got="${WHO}"
    if [ "$3" = AorB ] && { [ "${got}" = A ] || [ "${got}" = B ]; }; then got=AorB; fi
    equal "$1: level 0 of $2" "${ANSWER}, from ${got}, as ${UA}" "ok, from $3, as kage"
}
# reads <what> <site> <level> <expected> [more members]: a persona's read.
reads() {
    ask "$2" "$3" "${5:-}"
    local got="${WHO}"
    if [ "$4" = AorB ] && { [ "${got}" = A ] || [ "${got}" = B ]; }; then got=AorB; fi
    equal "$1: level $3 of $2" "${ANSWER}, from ${got}" "ok, from $4"
}

snapshot() {
    call GET '/v1/admin/proxies?all=true' '' "$(admin)"
    PX="${BODY}"
    call GET '/v1/admin/personas?all=true' '' "$(admin)"
    PE="${BODY}"
}
# x <jq>: of X's live proxy row.
x() { jq -r "[.proxies[] | select(.host == \"proxy-c\" and .state != \"retired\")] | first // {} | $1" <<< "${PX}"; }
x_persona() { jq -r --arg p "$(x '.id // ""')" '[.personas[] | select(.proxy_id == $p and .state != "retired") | .id] | first // ""' <<< "${PE}"; }
persona() { jq -r --arg id "$1" ".personas[] | select(.id == \$id) | $2" <<< "${PE}"; }
x_plain() {
    snapshot
    [ "$(x '.plain_exit == true and .carries_persona == false and .last_health.reachable == true')" = true ]
}
# x_carries [not this persona]
x_carries() {
    snapshot
    local p
    p="$(x_persona)"
    [ -n "$p" ] && [ "$p" != "${1:-}" ] && [ "$(persona "$p" '.ready == true and .state == "active"')" = true ]
}
_retired() {
    snapshot
    [ "$(persona "$1" .state)" = retired ]
}
# kept <what> <persona> <expected JSON list>: the proxy view and persona show.
kept() {
    snapshot
    equal "$1: kept_from of X in the proxy view, and its count" \
        "$(x '"\(.kept_from | sort | tojson) \(.kept_from_count)"')" "$3 $(jq length <<< "$3")"
    equal "$1: the other proxies are kept from nothing" \
        "$(jq -c '[.proxies[] | select(.host != "proxy-c") | .kept_from_count]' <<< "${PX}")" "[0,0]"
    equal "$1: kage persona show --json names them" \
        "$(cli persona show "$2" --json 2> /dev/null | jq -c '.kept_from | sort')" "$3"
    local sheet site missing=""
    sheet="$(cli persona show "$2" 2> /dev/null)"
    for site in $(jq -r '.[]' <<< "$3"); do
        grep --quiet -F "${site}" <<< "${sheet}" || missing="${missing} ${site}"
    done
    equal "$1: kage persona show as text names them" "${missing:- none missing}" " none missing"
}
# session <json>: opens one; leaves SID (empty when refused).
session() {
    call POST /v1/sessions "$1"
    SID="$(value '.id // ""')"
}
close_session() { [ -z "$1" ] || call DELETE "/v1/sessions/$1"; }

# --- 1. X without a country --------------------------------------------------

note "1. X has no country"
must until_true 120 "X is a healthy plain exit" x_plain
equal "X carries no persona" "$(x_persona)" ""
level0 "no country" page-a.test X
level0 "no country" page-b.test X

# A session each, so that one persona alone reads each site at both levels.
session '{"domain":"page-a.test"}'
SA="${SID}"
session '{"domain":"page-b.test"}'
SB="${SID}"
must equal "control: two sessions are open" "$([ -n "${SA}" ] && [ -n "${SB}" ] && echo yes)" yes
reads "no country" page-a.test 1 AorB "\"session_id\":\"${SA}\""
RA="${WHO}"
reads "no country" page-a.test 2 "${RA}" "\"session_id\":\"${SA}\""
reads "no country" page-b.test 1 AorB "\"session_id\":\"${SB}\""
RB="${WHO}"
reads "no country" page-b.test 2 "${RB}" "\"session_id\":\"${SB}\""
close_session "${SA}"
close_session "${SB}"
must equal "control: each site has one reader, A or B" \
    "$([[ "${RA}${RB}" =~ ^[AB][AB]$ ]] && echo yes)" yes
other() { if [ "$1" = A ]; then echo B; else echo A; fi; }
snapshot
note "while X has no country the proxy view says kept_from = $(x '.kept_from | tojson') (the documents do not say)"

# --- 2. X is given a country -------------------------------------------------

note "2. X is given a country"
X1="$(x .id)"
write_list ", country: AT"
must until_true 240 "X carries a ready persona" x_carries
PY1="$(x_persona)"
equal "given: it is the same proxy row" "$(x .id)" "${X1}"
equal "given: one plain_exit_released event, for two sites" \
    "$(sql "SELECT string_agg(details->>'sites', ',') FROM health_events WHERE kind='plain_exit_released' AND subject_id='${X1}'")" 2

# Level 0 leaves by the scout: the one of A and B that did not read the site.
level0 "given" page-a.test "$(other "${RA}")"
level0 "given, again" page-a.test "$(other "${RA}")"
level0 "given" page-b.test "$(other "${RB}")"
level0 "given, again" page-b.test "$(other "${RB}")"
equal "given: the two sites have a scout, and it is not X's persona" \
    "$(sql "SELECT count(*) || ' ' || count(*) FILTER (WHERE persona_id='${PY1}') FROM site_scouts WHERE site IN ('page-a.test','page-b.test')")" "2 0"

# The control comes first: a request that would rather have AT does get X's
# persona on a site X never served.
reads "given, control" page-c.test 1 X "${AT}"
must equal "control: the preference AT brings X's persona" "${WHO}" X
reads "given, control" page-c.test 2 X "${AT}"
reads "given, AT preferred" page-a.test 1 "${RA}" "${AT}"
reads "given, AT preferred" page-a.test 2 "${RA}" "${AT}"
reads "given, AT preferred" page-b.test 1 "${RB}" "${AT}"
reads "given, AT preferred" page-b.test 2 "${RB}" "${AT}"

# In a session the countries are a condition: only X's persona is AT.
session "{\"domain\":\"page-a.test\",${AT}}"
equal "given: a session in AT for a served site is refused" "${STATUS} $(value .code)" "409 no_matching_persona"
close_session "${SID}"
session "{\"domain\":\"page-d.test\",${AT}}"
equal "given, control: a session in AT for another site is opened" "${STATUS}" 201
close_session "${SID}"
session "{${AT}}"
SX="${SID}"
must equal "control: a session in AT for no site is opened" "$([ -n "${SX}" ] && echo yes)" yes
reads "given, control, X's session" page-d.test 1 X "\"session_id\":\"${SX}\""
ask page-b.test 1 "\"session_id\":\"${SX}\""
equal "given: X's session on a served site is refused, and the site not asked" \
    "${STATUS} $(value .code) $(value .constraint) ${WHO}" "409 session_persona_conflict egress.plain_exit nobody"
close_session "${SX}"

# A site rule makes AT a condition of a fetch too.
cp "$(policies)/domains.yaml" "${TMP}/domains.yaml"
must equal "control: the site rule is loaded" \
    "$(add_rules <<< $'  page-a.test: { countries: [AT] }\n  page-d.test: { countries: [AT] }')" "HTTP 200"
reads "given, control, rule AT" page-d.test 1 X
for level in 1 2; do
    ask page-a.test "${level}"
    equal "given: a level ${level} fetch only X's persona could make ends with the reason, no retry_at, nothing asked" \
        "${WHY} ${WHO}" "known_as_plain_exit null nobody"
done
cp "${TMP}/domains.yaml" "$(policies)/domains.yaml"
reload

kept "given" "${PY1}" '["page-a.test","page-b.test"]'

# --- 3. X loses the country --------------------------------------------------

note "3. X loses the country"
write_list ""
must until_true 180 "X's persona is retired" _retired "${PY1}"
equal "lost: retired as undeclared" "$(persona "${PY1}" .retire_reason)" undeclared
must until_true 120 "X is a plain exit again" x_plain
equal "lost: it is the same proxy row" "$(x .id)" "${X1}"
level0 "lost, control: a new site" page-e.test X
level0 "lost: served by X before" page-a.test X
level0 "lost: served by X before" page-b.test X
level0 "lost: read by X's persona" page-c.test AorB
level0 "lost: read by X's persona" page-d.test AorB

# --- 4. taken out, put back under another id ---------------------------------

note "4. X is taken out, and put back under another id with a country"
write_list gone
_x_gone() {
    snapshot
    [ "$(jq -r --arg id "${X1}" '.proxies[] | select(.id == $id) | .state' <<< "${PX}")" = retired ]
}
must until_true 180 "the row is retired" _x_gone
write_list ", country: AT, id: returned"
must until_true 300 "the entry put back carries a ready persona" x_carries "${PY1}"
PY2="$(x_persona)"
X2="$(x .id)"
must equal "control: a new row and a new persona, at the same address" \
    "$([ "${X2}" != "${X1}" ] && [ "${PY2}" != "${PY1}" ] && [ "$(address proxy-c)" = "${IP_X}" ] && echo yes)" yes

kept "put back" "${PY2}" '["page-a.test","page-b.test","page-e.test"]'

# Level 0 first: page-e gets its scout before anybody reads it.
level0 "put back" page-a.test AorB
level0 "put back" page-b.test AorB
level0 "put back" page-e.test AorB
reads "put back, control" page-f.test 1 X "${AT}"
must equal "control: the preference AT brings the new persona" "${WHO}" X
reads "put back, control" page-f.test 2 X "${AT}"
for site in page-a.test page-b.test page-e.test; do
    reads "put back, AT preferred" "${site}" 1 AorB "${AT}"
    reads "put back, AT preferred" "${site}" 2 AorB "${AT}"
    session "{\"domain\":\"${site}\",${AT}}"
    equal "put back: a session in AT for ${site} is refused" "${STATUS} $(value .code)" "409 no_matching_persona"
    close_session "${SID}"
done

# --- 5. and loses the country again ------------------------------------------

note "5. the entry put back loses its country"
write_list ", id: returned"
must until_true 180 "the second persona is retired" _retired "${PY2}"
must until_true 120 "it is a plain exit" x_plain
level0 "lost again, control: a new site" other.qa.test X
level0 "lost again: read by this row's persona" page-f.test AorB
level0 "lost again: read by the old row's persona, same address" page-c.test AorB
level0 "lost again: read by the old row's persona, same address" page-d.test AorB
level0 "lost again: served by the address, read by others only" page-e.test X
level0 "lost again: served by the address, read by others only" page-a.test X

equal "the server never restarted" "$(restarts kage)" 0
finish
