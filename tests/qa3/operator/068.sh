#!/usr/bin/env bash
# try: kage cookies list and clear, beside the server and with it stopped, and what the sites are sent after
# limit: 25m
#
# personas.md, "Cookie jars". Three Firefox personas (level 1 has no other
# engine), each in a session of its own, get a cookie from four sites and
# remember a stylesheet of each. The commands of the runbook's block are taken
# out of it by the script; `<id>` and `example.org` are filled in. Where this
# differs from an operator:
#   - `kage ...` is `docker compose exec -T kage kage ...` beside the server
#     and, with the server stopped, `docker compose run --rm --no-deps kage
#     ...`: the section says "stop the server, clear" and names no form of the
#     command for that (fetching.md has this one for `job end-flows`);
#   - the clear lines run in another order (both, domain, proxy), so that
#     each has something left to delete;
#   - the personas are all Firefox, the pace is that of the QA world, sessions
#     are kept for an hour, and the values of the cookies are the try's own
#     words (qa3v-...), no secret.
set -uo pipefail
source "${QA3}/lib.sh"

DOC=docs/runbooks/personas.md
HOSTS=(page-a.test page-b.test page-c.test other.qa.test)
NAMES=(a b c q)
SUFFIX=('' 1 22 333) # per persona, so that value_bytes differ
TMP="$(mktemp --directory)"
trap 'rm -rf "${TMP}"; docker rm --force "qa3-${WORLD}-cookies" > /dev/null 2>&1' EXIT
NO=0 TAG=0 MODE=beside RC=0 SAID='' ERR=''
SENT='' INM='' GOT='' RAN=''

# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 700 <<< "$3")" | tr '\n' ' ')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <what> <wanted> <got>
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }
has() { grep -qF -- "$2" <<< "$1" && echo yes; }

# --- the command line, beside the server or alone --------------------------

# k <arguments of kage>: leaves RC, SAID (stdout) and ERR (stderr).
k() {
    local how=(exec -T kage /usr/local/bin/kage)
    if [ "${MODE}" = alone ]; then how=(run --rm --no-deps -T --name "qa3-${WORLD}-cookies" kage); fi
    timeout --kill-after=10s 120 bash /scripts/qa/stack.sh dc "${WORLD}" "${how[@]}" "$@" \
        < /dev/null > "${TMP}/out" 2> "${TMP}/err"
    RC=$?
    SAID="$(tr -d '\r' < "${TMP}/out")"
    ERR="$(tr -d '\r' < "${TMP}/err")"
    if [ "${MODE}" = alone ]; then docker rm --force "qa3-${WORLD}-cookies" > /dev/null 2>&1; fi
    if [ "${RC}" -ne 0 ]; then note "kage $*: exit ${RC}: $(tail -n 3 <<< "${ERR}" | head -c 500 | tr '\n' ' ')"; fi
}
# entries <jq filter over .cookies> [arguments of list]: of `list --json`.
entries() {
    local filter="$1"
    shift
    k cookies list --json "$@"
    jq --raw-output ".cookies | ${filter}" <<< "${SAID}" 2> /dev/null
}

BLOCK="$(block "${DOC}" 'kage cookies list')" || { _bench "the runbook has no block of kage cookies"; exit 3; }
# typed <a line of the block, as a pattern> <proxy> <domain>
typed() {
    local line words
    line="$(sed 's/ *#.*$//; s/ *$//' <<< "${BLOCK}" | grep -x -- "$1" | head -n 1)"
    if [ -z "${line}" ]; then
        chk "the runbook's block has the command" "$1" "no such line" no
        RC=127 SAID='' ERR=''
        return
    fi
    line="${line//<id>/$2}"
    line="${line//example.org/$3}"
    read -ra words <<< "${line}"
    note "typed (${MODE}): ${line}"
    k "${words[@]:1}"
}
L_ALL='kage cookies list'
L_ONE='kage cookies list --proxy <id> --domain example.org --json'
L_SHOW='kage cookies list --domain example.org --show-values'
C_PROXY='kage cookies clear --proxy <id>'
C_DOMAIN='kage cookies clear --domain example.org'
C_BOTH='kage cookies clear --proxy <id> --domain example.org'

# --- the sites -------------------------------------------------------------

HTML='<!doctype html><html><head><title>qa3</title><link rel="stylesheet" href="/style.css"></head><body><h1>A page</h1><p>Some words of a page, enough to be read as one, and a few more besides.</p></body></html>'
# route <path> <host or ''> [set-cookie]
route() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg host "$2" --arg cookie "${3:-}" --arg body "${HTML}" \
        '{path: $path, body: $body, headers: ({"content-type": "text/html; charset=utf-8"}
            + (if $cookie == "" then {} else {"set-cookie": $cookie} end))}
         + (if $host == "" then {} else {host: $host} end)')" || exit 3
}
# visit <session> <host> <path> [level]: one fetch in that session. Leaves
# GOT (outcome), RAN (persona), SENT (the cookies the site was sent, sorted)
# and INM (If-None-Match of the stylesheet asked for with it).
visit() {
    local host="$2" path="$3" before log
    TAG=$((TAG + 1))
    before="$(jq --arg h "${host}" '[.[] | select(.host == $h and .url == "/style.css")] | length' <<< "$(pages_seen)")"
    fetch "http://${host}:8091${path}?t=${TAG}" "${4:-1}" "\"session_id\":\"s$1\""
    GOT="$(value .outcome)"
    RAN="$(value '.persona.id // empty')"
    if [ "${GOT}" != ok ]; then note "fetch of ${host}${path} in s$1: HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"; fi
    log="$(pages_seen)"
    SENT="$(jq --raw-output --arg h "${host}" --arg u "${path}?t=${TAG}" \
        '[.[] | select(.host == $h and .url == $u)]
         | if length == 0 then "not asked" else (.[-1].headers.cookie // "none" | split("; ") | sort | join("; ")) end' <<< "${log}")"
    INM="$(jq --raw-output --arg h "${host}" --argjson n "${before:-0}" \
        '[.[] | select(.host == $h and .url == "/style.css")][$n:]
         | if length == 0 then "not-asked" else (.[0].headers["if-none-match"] // "none" | gsub("\""; "")) end' <<< "${log}")"
}
# round <persona>: looks at all four sites. Leaves COOKIES, VALIDATORS, WHO.
round() {
    local j
    COOKIES='' VALIDATORS='' WHO=same
    for j in 0 1 2 3; do
        visit "$1" "${HOSTS[j]}" /look
        COOKIES+="${NAMES[j]}:${SENT} "
        VALIDATORS+="${NAMES[j]}:${INM} "
        if [ "${RAN}" != "${PID[$1]}" ]; then WHO="${RAN:-none}"; fi
    done
}
# kept <persona> <name ...>: what round's COOKIES is when those are left.
kept() {
    local i="$1" n out=''
    shift
    for n in "${NAMES[@]}"; do
        if [[ " $* " == *" ${n} "* ]]; then out+="${n}:${n}=qa3v-${n}-${SUFFIX[i]} "; else out+="${n}:none "; fi
    done
    echo "${out}"
}
# remembered <name ...>: what VALIDATORS is when those assets are remembered.
remembered() {
    local n out=''
    for n in "${NAMES[@]}"; do
        if [[ " $* " == *" ${n} "* ]]; then out+="${n}:css-1 "; else out+="${n}:none "; fi
    done
    echo "${out}"
}
# assets <condition on p (personas) and a (http_assets)>
assets() { sql "SELECT count(*) FROM http_assets a JOIN personas p ON p.id = a.persona_id WHERE $1"; }
clears() { sql "SELECT count(*) FROM audit_events WHERE action = 'cookies.clear'"; }

stop_server() {
    svc stop kage > "${TMP}/stop" 2>&1 || note "stop: $(tail -c 300 "${TMP}/stop")"
    local health
    health="$(curl --silent --output /dev/null --max-time 3 --write-out '%{http_code}' "$(base)/healthz")"
    is "docker compose stop kage stops the server" 000 "${health}"
    MODE=alone
}
start_server() {
    MODE=beside
    svc start kage > "${TMP}/start" 2>&1 || note "start: $(tail -c 300 "${TMP}/start")"
    must ready 180
}

# --- the world -------------------------------------------------------------

up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=100}]' KAGE__HTTP__FETCH_SUBRESOURCES=true \
    KAGE__SESSIONS__IDLE_TTL=1h || exit 3
# An admin's key that may also fetch: its answers name personas by their id.
client_key 'admin,fetch,jobs,sessions' || exit 3
page '{"path":"/style.css","headers":{"content-type":"text/css","cache-control":"no-cache","etag":"\"css-1\""},"body":"h1 { color: #123456 }"}' || exit 3
route /look ''
for i in 1 2 3; do
    for j in 0 1 2 3; do
        route "/set${i}" "${HOSTS[j]}" "${NAMES[j]}=qa3v-${NAMES[j]}-${SUFFIX[i]}; Max-Age=86400; Path=/"
    done
done
route /set-d page-d.test 'd=qa3v-d-333; Max-Age=86400; Path=/'

PID=('' '' '' '')
for i in 1 2 3; do
    call POST /v1/sessions "{\"id\":\"s${i}\"}"
    PID[i]="$(value '.persona.id // empty')"
    [[ "${PID[i]}" =~ ^[0-9a-f-]{36}$ ]] || { _bench "no session s${i}: HTTP ${STATUS} ${BODY}"; exit 3; }
done
[ "$(printf '%s\n' "${PID[@]:1}" | sort -u | wc -l)" = 3 ] || { _bench "the three sessions do not have three personas"; exit 3; }

# --- 1: the jars fill and are sent -----------------------------------------
read_ok=0
for i in 1 2 3; do
    for j in 0 1 2 3; do
        visit "${i}" "${HOSTS[j]}" "/set${i}"
        if [ "${GOT}" = ok ] && [ "${RAN}" = "${PID[i]}" ]; then read_ok=$((read_ok + 1)); fi
    done
done
is "each persona reads each site at level 1" 12 "${read_ok}"
[ "${read_ok}" = 12 ] || finish
for i in 1 2 3; do
    round "${i}"
    is "persona ${i} is sent back its own cookie on each site" "$(kept "${i}" a b c q)" "${COOKIES}"
    is "persona ${i} revalidates the stylesheet it remembers" "$(remembered a b c q)" "${VALIDATORS}"
done

# --- 2: list beside the server ----------------------------------------------
PROXY=('' '' '' '')
for i in 1 2 3; do
    PROXY[i]="$(entries "[.[] | select(.persona == \"${PID[i]}\") | .proxy] | unique | join(\",\")")"
    [[ "${PROXY[i]}" =~ ^[0-9a-f-]{36}$ ]] || { chk "the jar of persona ${i} is that of one proxy" "one proxy id" "'${PROXY[i]}' (exit ${RC}) $(head -c 300 <<< "${ERR}")" no; finish; }
done
all="$(entries '"\(length) entries, \([.[] | select(has("value"))] | length) with a value, bytes \([.[].value_bytes] | sort | unique | tostring)"')"
is "list --json beside the server: every jar, no value, value_bytes" "12 entries, 0 with a value, bytes [8,9,10]" "${all}"

typed "${L_ALL}" '' ''
rows="$(grep -c 'bytes, --show-values)' <<< "${SAID}")"
chk "the table of list hides the values and shows their length" "exit 0, 12 rows with (8|9|10 bytes, --show-values), no value" \
    "exit ${RC}, ${rows} rows, values seen: $(grep -c 'qa3v-' <<< "${SAID}${ERR}")" \
    "$([ "${RC}" = 0 ] && [ "${rows}" = 12 ] && ! grep -q 'qa3v-' <<< "${SAID}${ERR}" && [[ "${SAID}" == PROXY\ * ]] && echo yes)"

typed "${L_ONE}" "${PROXY[1]}" page-a.test
one="$(jq --raw-output '.cookies | map("\(.proxy) \(.domain) \(.name) \(.value_bytes) \(has("value"))") | join(",")' <<< "${SAID}" 2> /dev/null)"
is "list --proxy --domain --json is that one cookie" "${PROXY[1]} page-a.test a 8 false" "${one}"

typed "${L_SHOW}" '' page-b.test
shown="$(grep -o 'qa3v-b-[0-9]*' <<< "${SAID}" | sort | tr '\n' ' ')"
is "list --show-values prints the values of that domain" "qa3v-b-1 qa3v-b-22 qa3v-b-333 " "${shown}"
event="$(sql "SELECT details->>'domain', details->>'cookies' FROM audit_events WHERE action = 'cookies.show_values'")"
is "one audit event cookies.show_values: the filter and how many" "page-b.test|3" "${event}"

sub="$(entries 'map(.domain) | join(" ")' --domain .QA.Test)"
is "--domain .QA.Test takes the subdomain, in any case, with a leading dot" "other.qa.test other.qa.test other.qa.test" "${sub}"

# --- 3: clear beside the server ---------------------------------------------
typed "${C_PROXY}" "${PROXY[1]}" ''
chk "clear beside the server is refused" "exit not 0, 'a kage server is running on this database'" \
    "exit ${RC}: $(tail -n 2 <<< "${ERR}" | head -c 300) ${SAID:0:200}" \
    "$([ "${RC}" != 0 ] && [ "${RC}" != 124 ] && [ "$(has "${ERR}" 'a kage server is running on this database')" = yes ] && echo yes)"
is "the refused clear deleted nothing and wrote no event" "12 entries, 0 events" "$(entries length) entries, $(clears) events"
visit 1 page-a.test /look
is "the site is still sent the cookie after the refused clear" "a=qa3v-a-1" "${SENT}"

# --- 4: the server stopped: list and clear ----------------------------------
chk "the runbook says how the server is stopped" "docker compose stop kage" "see ${DOC}" \
    "$(grep -qF 'docker compose stop kage' "${QA_REPO}/${DOC}" && echo yes)"
stop_server
is "list without a server shows the jars as saved" "12" "$(entries length)"

n="$(assets "p.proxy_id = '${PROXY[1]}' AND a.host = 'page-a.test'")"
typed "${C_BOTH}" "${PROXY[1]}" page-a.test
chk "clear --proxy --domain: one cookie, and the asset of the same scope" \
    "exit 0, deleted 1 cookie of page-a.test in the jar of proxy, forgot ${n} remembered asset, none left" \
    "exit ${RC}: ${SAID} / left: $(assets "p.proxy_id = '${PROXY[1]}' AND a.host = 'page-a.test'")" \
    "$([ "${RC}" = 0 ] && [ "${n}" = 1 ] && [ "${SAID}" = "deleted 1 cookie of page-a.test in the jar of proxy ${PROXY[1]}"$'\n'"forgot 1 remembered asset of the same scope" ] && [ "$(assets "p.proxy_id = '${PROXY[1]}' AND a.host = 'page-a.test'")" = 0 ] && echo yes)"

n="$(assets "a.host = 'page-b.test'")"
typed "${C_DOMAIN}" '' page-b.test
chk "clear --domain: the site in every jar" "exit 0, deleted 3 cookies of page-b.test in every jar, forgot 3 remembered assets, none left" \
    "exit ${RC}: ${SAID} / assets before ${n}, left $(assets "a.host = 'page-b.test'")" \
    "$([ "${RC}" = 0 ] && [ "${SAID}" = "deleted 3 cookies of page-b.test in every jar"$'\n'"forgot 3 remembered assets of the same scope" ] && [ "$(assets "a.host = 'page-b.test'")" = 0 ] && echo yes)"

n="$(assets "p.proxy_id = '${PROXY[2]}'")"
typed "${C_PROXY}" "${PROXY[2]}" ''
chk "clear --proxy: one proxy's whole jar" "exit 0, deleted 3 cookies in the jar of proxy, forgot ${n} remembered assets, none left" \
    "exit ${RC}: ${SAID} / left $(assets "p.proxy_id = '${PROXY[2]}'")" \
    "$([ "${RC}" = 0 ] && [ "${n}" = 3 ] && [ "${SAID}" = "deleted 3 cookies in the jar of proxy ${PROXY[2]}"$'\n'"forgot 3 remembered assets of the same scope" ] && [ "$(assets "p.proxy_id = '${PROXY[2]}'")" = 0 ] && echo yes)"

n="$(assets "a.host = 'other.qa.test'")"
k cookies clear --domain .QA.Test --json
report="$(jq --raw-output '"\(.domain) \(.deleted) \(.assets_deleted)"' <<< "${SAID}" 2> /dev/null)"
chk "clear --domain .QA.Test --json takes the subdomain and counts" "exit 0, qa.test 2 ${n} (two assets), none left" \
    "exit ${RC}: ${report} / left $(assets "a.host = 'other.qa.test'")" \
    "$([ "${RC}" = 0 ] && [ "${n}" = 2 ] && [ "${report}" = 'qa.test 2 2' ] && [ "$(assets "a.host = 'other.qa.test'")" = 0 ] && echo yes)"

left="$(entries 'map("\(.persona) \(.name)") | sort | join(",")')"
wanted="$(printf '%s\n' "${PID[1]} c" "${PID[3]} a" "${PID[3]} c" | sort | paste --serial --delimiters=,)"
is "what was not cleared is still in the jars" "${wanted}" "${left}"
events="$(sql "SELECT COALESCE(target, '-'), COALESCE(details->>'domain', '-'), details->>'deleted', details->>'assets_deleted' FROM audit_events WHERE action = 'cookies.clear' ORDER BY at")"
wanted="${PROXY[1]}|page-a.test|1|1"$'\n'"-|page-b.test|3|3"$'\n'"${PROXY[2]}|-|3|3"$'\n'"-|qa.test|2|2"
is "each clear wrote cookies.clear: proxy as target, domain, counts" "$(tr '\n' ' ' <<< "${wanted}")" "$(tr '\n' ' ' <<< "${events}")"
is "no audit event holds a value" 0 "$(sql "SELECT count(*) FROM audit_events WHERE details::text LIKE '%qa3v-%'")"

# --- 5: the server again: what the sites are sent ----------------------------
start_server
wanted_cookies=('' "$(kept 1 c)" "$(kept 2)" "$(kept 3 a c)")
wanted_assets=('' "$(remembered c)" "$(remembered)" "$(remembered a c)")
for i in 1 2 3; do
    round "${i}"
    is "after the start, persona ${i} is the session's still" same "${WHO}"
    is "after the start, persona ${i} is sent only the cookies that were kept" "${wanted_cookies[i]}" "${COOKIES}"
    is "after the start, persona ${i} shows a validator only where the asset was kept" "${wanted_assets[i]}" "${VALIDATORS}"
done

# --- 6: a browser's cookies are not these commands' ---------------------------
visit 3 page-d.test /set-d 2
is "persona 3's browser reads a page that sets a cookie" ok "${GOT}"
jar() { entries 'map("\(.persona) \(.name)") | join(",")' --domain page-d.test; }
is "after a page in the browser the jar holds what the profile holds" "${PID[3]} d" "$(jar)"
stop_server
typed "${C_DOMAIN}" '' page-d.test
chk "clear of the site the browser visited" "exit 0, deleted 1 cookie of page-d.test in every jar" "exit ${RC}: ${SAID}" \
    "$([ "${RC}" = 0 ] && [ "$(head -n 1 <<< "${SAID}")" = 'deleted 1 cookie of page-d.test in every jar' ] && echo yes)"
start_server
visit 3 page-d.test /look 1
is "level 1, before any page in the browser: the cleared cookie is not sent" none "${SENT}"
visit 3 page-d.test /look 2
is "the browser still sends its own cookie (not cleared, as documented)" "d=qa3v-d-333" "${SENT}"
visit 3 page-d.test /look 1
is "level 1 after that page sends what the profile holds" "d=qa3v-d-333" "${SENT}"
is "and the jar holds it again" "${PID[3]} d" "$(jar)"

is "the server's log holds no cookie value" 0 "$(klog kage | grep -c 'qa3v-')"
finish
