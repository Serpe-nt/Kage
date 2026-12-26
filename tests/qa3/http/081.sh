#!/usr/bin/env bash
# try: what POST /v1/fetch takes at levels 0 and 1, cell by cell of spec 16.4, with the header lists, the limits and the site's own log
# limit: 30m
#
# From the documents (spec 16.1 to 16.4 and 9, levels-and-egress.md, openapi):
# a cell of the table is taken and asked of the site as it is, or refused with
# its code and the named member; what is refused never reaches a site and is
# not stored; what is taken never ends as an internal error.
#
# Every request has a path of its own: /r/<n> for one that must be refused,
# /a/<n> for one that must be taken. Secrets are random words made here and
# are never printed; a find names the header only.
set -uo pipefail
source "${QA3}/lib.sh"

up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    KAGE__SERVER__REQUESTS_PER_MINUTE=6000 || exit 3
page '{"path":"*","body":"<html><head><title>Ok</title></head><body><h1>Ok</h1><p>A page with some words to read, and a few more so that it is a page.</p></body></html>"}' || exit 3

N=0
SEEN=0 # accepted cells seen to reach the site (the control of "nothing refused arrived")
: > "${OUT}/bad.txt"

word() { echo "w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
# watch <what>: no answer, a 5xx or a reason "internal" is noted for the end.
watch() {
    case "${STATUS}" in
    000 | 5*) echo "$1: HTTP ${STATUS} $(value .code)" >> "${OUT}/bad.txt" ;;
    esac
    if [ "$(value '.reason // ""')" = internal ]; then echo "$1: reason internal" >> "${OUT}/bad.txt"; fi
}
# send <what> <level> <url> [members]
send() {
    CALL_LIMIT=240 call POST /v1/fetch "{\"url\":\"$3\",\"level\":$2${4:+,$4}}"
    watch "$1"
}
short() { echo "HTTP ${STATUS} code=$(value '.code // "-"') field=$(value '.field // "-"') header=$(value '.header // "-"') outcome=$(value '.outcome // "-"') reason=$(value '.reason // "-"')"; }

# refused <what> <level> <members> <code> [jq of the problem]
refused() {
    N=$((N + 1))
    send "$1" "$2" "${PAGES}/r/${N}" "$3"
    if [ "${STATUS}" = 422 ] || { [ "$4" = session_not_found ] && [ "${STATUS}" = 404 ]; } || { [ "$4" = scope_missing ] && [ "${STATUS}" = 403 ]; }; then
        if { [ "$4" = any ] || [ "$(value .code)" = "$4" ]; } && [ "$(jq "${5:-true}" <<< "${BODY}" 2> /dev/null)" = true ]; then
            pass "$1"
            return
        fi
    fi
    fail "$1" "expected: refused with $4 ${5:-}"$'\n'"got: $(short)"
}
field() { echo "(.field // \"\" | startswith(\"$1\"))"; }

# from_site <path> <jq of the one entry>
from_site() { jq --raw-output --arg path "$1" "[.[] | select(.url == \$path)] | if length == 0 then \"\" else (.[0] | $2) end" <<< "$(pages_seen)"; }

# taken <what> <level> <members> [host]: 200, ok, and the site was asked once.
# Leaves AT, the path.
taken() {
    N=$((N + 1))
    AT="/a/${N}"
    send "$1" "$2" "http://${4:-qa.kage.test:8091}${AT}" "$3"
    local times
    times="$(asked "${AT}")"
    if [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "${times}" = 1 ]; then
        pass "$1"
        SEEN=$((SEEN + 1))
    else
        fail "$1" "expected: HTTP 200, outcome ok, the site asked once"$'\n'"got: $(short), asked ${times} times"
    fi
}

# arrived <what> <level> <members> <host>: as `taken`, but the outcome is only
# told: no document says how a cut or an empty page is judged.
arrived() {
    N=$((N + 1))
    AT="/a/${N}"
    send "$1" "$2" "http://$4${AT}" "$3"
    local times
    times="$(asked "${AT}")"
    if [ "${STATUS}" = 200 ] && [ "${times}" -ge 1 ]; then
        pass "$1 is taken and reaches the site"
        SEEN=$((SEEN + 1))
    else
        fail "$1 is taken and reaches the site" "expected: HTTP 200, the site asked"$'\n'"got: $(short), asked ${times} times"
    fi
    note "$1 ended $(short)"
}

echo "==> controls: a page at each level"
must taken "a plain page at level 0" 0 ''
must taken "a plain page at level 1" 1 ''

echo "==> the level itself"
N=$((N + 1))
call POST /v1/fetch "{\"url\":\"${PAGES}/r/${N}\"}"
watch "no level"
problem 422 level_required "no level is level_required"
refused "level 4 is refused" 4 '' validation_failed "$(field level)"
refused "level as a string is refused" '"1"' '' validation_failed "$(field level)"
refused "level 1.5 is refused" 1.5 '' validation_failed "$(field level)"
refused "level null is refused" null '' any "$(field level)"

PACE='"pacing":{"profile":"fast"}'
CUSTOM='"pacing":{"custom":{"gap_ms":{"dist":"uniform","min":300,"max":1200},"burst_pages":{"min":50,"max":50},"burst_break_ms":{"dist":"uniform","min":0,"max":0},"daily_cap_per_persona_per_domain":5000,"domain_concurrency":10,"domain_rpm":300}}'

echo "==> the table: what is refused"
for l in 0 1; do
    refused "level ${l}: behavior is refused" "$l" '"behavior":{"dwell_ms":3000}' validation_failed "$(field behavior)"
    refused "level ${l}: wait is refused" "$l" '"wait":{"until":"load"}' validation_failed "$(field wait)"
    for part in dom xhr screenshot pdf console; do
        refused "level ${l}: include ${part} is level_include_conflict" "$l" "\"include\":[\"raw\",\"${part}\"]" level_include_conflict ".include == \"${part}\""
    done
    refused "level ${l}: extract settings without include extract are refused" "$l" '"extract":{"links":false}' validation_failed "$(field extract)"
done
refused "level 0: persona is refused" 0 '"persona":{"countries":["DE"]}' validation_failed "$(field persona)"
refused "level 0: an empty persona is refused" 0 '"persona":{}' validation_failed "$(field persona)"
refused "level 0: pacing is refused" 0 "${PACE}" validation_failed "$(field pacing)"
refused "level 0: a session is session_needs_persona" 0 '"session_id":"never-opened"' session_needs_persona
for kind in fetch xhr; do
    refused "level 0: request_kind ${kind} is level_kind_conflict" 0 "\"request_kind\":\"${kind}\",\"headers\":{\"Referer\":\"${PAGES}/from\"}" level_kind_conflict
    refused "level 1: request_kind ${kind} without a Referer" 1 "\"request_kind\":\"${kind}\"" request_kind_needs_referer
done
refused "level 1: an https page asking http is mixed_content" 1 '"request_kind":"fetch","headers":{"Referer":"https://page-b.test/x"}' mixed_content
refused "level 1: DNT on a script's request is header_not_placeable" 1 "\"request_kind\":\"fetch\",\"headers\":{\"Referer\":\"${PAGES}/from\",\"DNT\":\"1\"}" header_not_placeable
refused "level 1: only Chrome personas is level_unavailable" 1 '"persona":{"engines":["chromium"]}' level_unavailable '.level_one_engines == ["firefox"]'

echo "==> the table: what is taken"
NULLS='"behavior":null,"wait":null,"persona":null,"pacing":null,"include":null,"extract":null,"cache_ttl_s":null,"session_id":null,"headers":{},"body":null'
taken "level 0: members given as null count as left out" 0 "${NULLS}"
taken "level 1: members given as null count as left out" 1 "${NULLS}"
taken "level 1: persona hints by engine" 1 '"persona":{"engines":["firefox"]}'
taken "level 1: a country no persona has is a preference" 1 '"persona":{"countries":["AQ"]}'
taken "level 1: a pacing profile by name" 1 "${PACE}"
taken "level 1: a pacing profile of the request's own" 1 "${CUSTOM}"
for l in 0 1; do
    taken "level ${l}: request_kind navigation" "$l" '"request_kind":"navigation"'
    taken "level ${l}: include raw, headers, extract" "$l" '"include":["raw","headers","extract"],"extract":{"markdown":false,"links":false}'
    check "level ${l}: extract came with it" '.extract != null'
    taken "level ${l}: an empty include" "$l" '"include":[]'
    taken "level ${l}: max_retries 0" "$l" '"max_retries":0'
    taken "level ${l}: max_retries 10" "$l" '"max_retries":10'
    arrived "level ${l}: max_body_bytes 1" "$l" '"max_body_bytes":1,"include":["raw","extract"]' page-b.test:8091
    taken "level ${l}: max_body_bytes 100000000" "$l" '"max_body_bytes":100000000'
    taken "level ${l}: cache_ttl_s 0" "$l" '"cache_ttl_s":0'
    taken "level ${l}: cache_ttl_s 86400" "$l" '"cache_ttl_s":86400,"include":["headers"]'
    refused "level ${l}: cache_ttl_s 86401 is cache_ttl_too_long" "$l" '"cache_ttl_s":86401' cache_ttl_too_long
    taken "level ${l}: cache_ttl_s 60, the visit" "$l" '"cache_ttl_s":60'
    send "level ${l}: cached" "$l" "http://qa.kage.test:8091${AT}" '"cache_ttl_s":60'
    check "level ${l}: cache_ttl_s 60 again is served from the cache" '.cached == true'
    equal "level ${l}: and the site was asked once" "$(asked "${AT}")" 1
done

echo "==> method and body"
for l in 0 1; do
    arrived "level ${l}: HEAD" "$l" '"method":"HEAD","include":["raw","headers","extract"]' page-c.test:8091
    equal "level ${l}: the site got a HEAD" "$(from_site "${AT}" .method)" HEAD
    taken "level ${l}: POST with a body" "$l" '"method":"POST","body":"a=1&b=2","headers":{"Content-Type":"application/x-www-form-urlencoded"}'
    equal "level ${l}: the site got the POST and its body" "$(from_site "${AT}" '.method + " " + .body')" "POST a=1&b=2"
    taken "level ${l}: POST with an empty body" "$l" '"method":"POST","body":"","headers":{"Content-Type":"text/plain"}'
    taken "level ${l}: POST without a body" "$l" '"method":"POST"'
    refused "level ${l}: a body with GET is refused" "$l" '"body":"a=1","headers":{"Content-Type":"text/plain"}' any
    refused "level ${l}: a body with HEAD is refused" "$l" '"method":"HEAD","body":"a=1","headers":{"Content-Type":"text/plain"}' any
    refused "level ${l}: a body without Content-Type is refused" "$l" '"method":"POST","body":"a=1"' any
    refused "level ${l}: method PUT is refused" "$l" '"method":"PUT"' validation_failed "$(field method)"
    N=$((N + 1))
    send "level ${l}: method get" "$l" "${PAGES}/a/${N}" '"method":"get"'
    note "level ${l}: method \"get\" in lower case (no document says): $(short)"
done
taken "level 1: a script's POST of JSON to its own origin" 1 "\"request_kind\":\"fetch\",\"method\":\"POST\",\"body\":\"{}\",\"headers\":{\"Referer\":\"${PAGES}/from\",\"Content-Type\":\"application/json\"}"
equal "level 1: it arrived as a POST" "$(from_site "${AT}" .method)" POST
taken "level 1: a script's xhr" 1 "\"request_kind\":\"xhr\",\"headers\":{\"Referer\":\"${PAGES}/from\"}"

echo "==> wrong types and names"
for l in 0 1; do
    refused "level ${l}: an unknown member" "$l" '"render":"http"' validation_failed "$(field render)"
    refused "level ${l}: headers as an array" "$l" '"headers":["a"]' validation_failed "$(field headers)"
    refused "level ${l}: a header value that is a number" "$l" '"headers":{"X-A":1}' validation_failed "$(field headers)"
    refused "level ${l}: a member given twice" "$l" '"method":"GET","method":"GET"' validation_failed "$(field method)"
    refused "level ${l}: a NUL in a header value" "$l" '"headers":{"X-A":"a\u0000b"}' validation_failed "$(field headers)"
    refused "level ${l}: include html" "$l" '"include":["html"]' validation_failed "$(field include)"
    refused "level ${l}: request_kind beacon" "$l" '"request_kind":"beacon"' validation_failed "$(field request_kind)"
    refused "level ${l}: cache_ttl_s -1" "$l" '"cache_ttl_s":-1' validation_failed "$(field cache_ttl_s)"
    refused "level ${l}: max_retries 11" "$l" '"max_retries":11' validation_failed "$(field max_retries)"
    refused "level ${l}: max_body_bytes 0" "$l" '"max_body_bytes":0' validation_failed "$(field max_body_bytes)"
    refused "level ${l}: max_body_bytes 100000001" "$l" '"max_body_bytes":100000001' validation_failed "$(field max_body_bytes)"
done
refused "level 1: an engine that does not exist" 1 '"persona":{"engines":["webkit"]}' validation_failed "$(field persona)"
refused "level 1: a pacing profile that does not exist" 1 '"pacing":{"profile":"warp"}' invalid_pacing
refused "level 1: pacing with neither profile nor custom" 1 '"pacing":{}' any
for l in 0 1; do
    for part in '"screenshot":{"format":"png"}' '"pdf":{"landscape":true}' '"xhr":{"content_types":["application/json"]}'; do
        N=$((N + 1))
        send "level ${l}: ${part}" "$l" "${PAGES}/a/${N}" "${part}"
        note "level ${l}: ${part} without its include part (no document says): $(short), site asked $(asked "/a/${N}")"
    done
done

echo "==> timeout_ms"
for l in 0 1; do
    for t in 0 999; do
        refused "level ${l}: timeout_ms ${t} is timeout_too_short" "$l" "\"timeout_ms\":${t}" timeout_too_short '.minimum_ms == 1000'
    done
    N=$((N + 1))
    send "level ${l}: timeout_ms 1000" "$l" "${PAGES}/a/${N}" '"timeout_ms":1000'
    equal "level ${l}: timeout_ms 1000 is taken" "${STATUS}" 200
    note "level ${l}: timeout_ms 1000 ended $(short)"
    taken "level ${l}: timeout_ms 14999" "$l" '"timeout_ms":14999'
    taken "level ${l}: timeout_ms 300000" "$l" '"timeout_ms":300000'
    refused "level ${l}: timeout_ms 300001 is refused" "$l" '"timeout_ms":300001' any "$(field timeout_ms)"
done

# --- headers ---------------------------------------------------------------

title() {
    local out='' part parts
    IFS=- read -ra parts <<< "$1"
    for part in "${parts[@]}"; do out+="${out:+-}${part^}"; done
    echo "${out}"
}
# denied <level> <name ...>: each name, lower, upper and title case, is header_denied.
denied() {
    local l="$1" name spelled wrong
    shift
    for name in "$@"; do
        wrong=''
        for spelled in "${name}" "${name^^}" "$(title "${name}")"; do
            N=$((N + 1))
            send "level ${l}: ${spelled}" "$l" "${PAGES}/r/${N}" "\"headers\":{\"${spelled}\":\"x\"}"
            if [ "${STATUS}" != 422 ] || [ "$(value .code)" != header_denied ] || [ "$(value '.header // "" | ascii_downcase')" != "${name}" ]; then
                wrong+="${spelled}: $(short)"$'\n'
            fi
        done
        if [ -z "${wrong}" ]; then pass "level ${l} refuses ${name} in three spellings"; else fail "level ${l} refuses ${name} in three spellings" "${wrong}"; fi
    done
}
echo "==> headers refused"
BOTH=(host content-length transfer-encoding connection keep-alive te trailer upgrade
    proxy-authorization proxy-connection proxy-qa
    x-forwarded-for x-forwarded-host x-forwarded-qa forwarded x-real-ip true-client-ip x-client-ip
    cf-connecting-ip x-originating-ip x-cluster-client-ip fastly-client-ip accept-encoding)
denied 0 "${BOTH[@]}"
denied 1 "${BOTH[@]}" user-agent accept-language cookie authorization origin sec-fetch-site sec-ch-ua sec-qa \
    access-control-request-method upgrade-insecure-requests priority

echo "==> headers taken"
# arrives <level> <headers as JSON>: all of them reach the site with their values.
arrives() {
    local l="$1" given="$2" lost
    taken "level ${l}: these headers are taken: $(jq --raw-output 'if length > 16 then "\(length) of them" else keys_unsorted | join(", ") end' <<< "${given}")" "$l" "\"headers\":${given}"
    lost="$(jq --raw-output --arg path "${AT}" --argjson given "${given}" '
        ([.[] | select(.url == $path)][0].headers // {}) as $got
        | $given | to_entries | map(select($got[.key | ascii_downcase] != .value) | .key) | join(", ")' <<< "$(pages_seen)")"
    equal "level ${l}: each arrived with its value" "${lost}" ''
}
ZERO="$(jq --compact-output --null-input --arg a "qa081/$(word)" --arg c "c=$(word)" --arg z "Bearer $(word)" --arg k "$(word)" --arg from "${PAGES}/from" '{
    "USER-AGENT": $a, "cookie": $c, "Authorization": $z, "accept-LANGUAGE": "fi", "Origin": "http://page-b.test",
    "Sec-Fetch-Site": "none", "SEC-CH-UA": "\"q\";v=\"1\"", "Sec-Qa": "1", "priority": "u=4", "Upgrade-Insecure-Requests": "1",
    "Access-Control-Request-Method": "PUT", "Referer": $from, "DNT": "1", "X-API-KEY": $k}')"
arrives 0 "${ZERO}"
ONE="$(jq --compact-output --null-input --arg k "$(word)" --arg from "${PAGES}/from" '{
    "REFERER": $from, "x-api-key": $k, "X-Qa-Note": "n", "ACCEPT": "text/x-qa", "cache-control": "no-cache",
    "Content-Language": "fi", "content-TYPE": "text/plain", "Dnt": "1", "Pragma": "no-cache", "range": "bytes=0-9",
    "X-Requested-With": "qa"}')"
arrives 1 "${ONE}"

echo "==> 32 headers and 33"
many() { jq --compact-output --null-input --argjson n "$1" '[range(1; $n + 1) | {key: "x-qa-\(.)", value: "v\(.)"}] | from_entries'; }
for l in 0 1; do
    arrives "$l" "$(many 32)"
    taken "level ${l}: POST with 32 headers, Content-Type among them" "$l" "\"method\":\"POST\",\"body\":\"a\",\"headers\":$(many 31 | jq --compact-output '. + {"Content-Type":"text/plain"}')"
    equal "level ${l}: all 31 and the type arrived" "$(from_site "${AT}" '([.headers | keys[] | select(startswith("x-qa-"))] | length | tostring) + " " + (.headers["content-type"] // "-")')" "31 text/plain"
    refused "level ${l}: 33 headers are refused" "$l" "\"headers\":$(many 33)" any
    note "level ${l}: 33 headers: $(short)"
done

echo "==> one name in two spellings, and odd values"
for l in 0 1; do
    N=$((N + 1))
    send "level ${l}: two spellings" "$l" "${PAGES}/a/${N}" '"headers":{"X-Qa-Dup":"first","x-qa-dup":"second"}'
    got="$(from_site "/a/${N}" '.headers["x-qa-dup"] // ""')"
    if { [ "${STATUS}" = 422 ] && [ "$(asked "/a/${N}")" = 0 ]; } || { [ "${STATUS}" = 200 ] && [[ ${got} == *first* && ${got} == *second* ]]; }; then
        pass "level ${l}: one name twice is refused or both values are sent"
    else
        fail "level ${l}: one name twice is refused or both values are sent" "$(short), the site got: ${got}"
    fi
    note "level ${l}: one name twice: $(short)"
    refused "level ${l}: a line break in a header value" "$l" '"headers":{"X-A":"a\nb: c"}' header_invalid
    for name in 'bad name' '' 'a:b'; do
        refused "level ${l}: the header name '${name}'" "$l" "\"headers\":{\"${name}\":\"x\"}" header_invalid
    done
    for value in '' 'café' 'a\tb'; do
        N=$((N + 1))
        send "level ${l}: value '${value}'" "$l" "${PAGES}/a/${N}" "\"headers\":{\"X-A\":\"${value}\"}"
        if { [ "${STATUS}" = 200 ] && [ "$(asked "/a/${N}")" = 1 ]; } || { [ "${STATUS}" = 422 ] && [ "$(asked "/a/${N}")" = 0 ]; }; then
            pass "level ${l}: the header value '${value}' is taken and sent, or refused"
        else
            fail "level ${l}: the header value '${value}' is taken and sent, or refused" "$(short), asked $(asked "/a/${N}")"
        fi
        note "level ${l}: value '${value}': $(short)"
    done
done

# --- the address -----------------------------------------------------------

# Random, so that nothing that keeps it can make it small by compressing it.
letters() { tr -dc 'a-z0-9' < /dev/urandom | head -c "$1"; }
# long <bytes> <host> <a|r>: makes URL of that length, leaves URL and AT.
long() {
    N=$((N + 1))
    local begin="http://$2/$3/${N}?q="
    URL="${begin}$(letters $(($1 - ${#begin})))"
    AT="/${URL#http://*/}"
}
# whole <what> <level> [members]: the address of URL and AT is read and asked for whole.
whole() {
    send "$1" "$2" "${URL}" "${3:-}"
    local times
    times="$(asked "${AT}")"
    if [ "${#URL}" = 8192 ] && [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "${times}" = 1 ]; then
        pass "$1"
        SEEN=$((SEEN + 1))
    else
        fail "$1" "expected: ${#URL} bytes, HTTP 200, outcome ok, asked once whole"$'\n'"got: $(short), asked ${times} times"
    fi
}
echo "==> an address of 8 KB"
for l in 0 1; do
    long 8192 qa.kage.test:8091 a
    whole "level ${l}: an address of 8192 bytes" "$l" '"cache_ttl_s":60,"include":["raw","headers","extract"]'
    equal "level ${l}: final_url is the whole address" "$(value '.final_url | length')" 8192
    id="$(value .id)"
    call GET "/v1/results/${id}"
    watch "level ${l}: the result of the long address"
    expect 200 "level ${l}: its result is read back"
    send "level ${l}: long, cached" "$l" "${URL}" '"cache_ttl_s":60,"include":["raw","headers","extract"]'
    check "level ${l}: and it is served from the cache" '.cached == true'
    long 8193 qa.kage.test:8091 r
    send "level ${l}: 8193 bytes" "$l" "${URL}"
    if [ "${STATUS}" = 422 ] && [ "$(value .field)" = url ]; then pass "level ${l}: 8193 bytes are refused, naming url"; else fail "level ${l}: 8193 bytes are refused, naming url" "$(short)"; fi
    N=$((N + 1))
    umlauts="$(printf 'ä%.0s' $(seq 2000))"
    send "level ${l}: 2000 umlauts" "$l" "${PAGES}/a/${N}?q=${umlauts}"
    equal "level ${l}: 4000 bytes of umlauts (12000 once encoded) are taken or refused" "$(case "${STATUS}" in 200 | 422) echo yes ;; *) echo "${STATUS}" ;; esac)" yes
    note "level ${l}: umlauts: $(short), status of the page $(value '.status // "-"')"
done

echo "==> a session at level 1, on a site level 0 never read"
call POST /v1/sessions '{"id":"s081","domain":"page-a.test"}'
watch "open a session"
must expect 201 "a session is opened"
taken "level 1: in an open session" 1 '"session_id":"s081"' page-a.test:8091
long 8192 page-a.test:8091 a
whole "level 1: an address of 8192 bytes in a session" 1 '"session_id":"s081"'
taken "level 1: the page after it in the same session" 1 '"session_id":"s081"' page-a.test:8091
refused "level 1: cache_ttl_s in a session is refused" 1 '"session_id":"s081","cache_ttl_s":60' validation_failed "$(field cache_ttl_s)"
refused "level 1: a session that was never opened" 1 '"session_id":"never-opened"' session_not_found
refused "level 1: a session id with a space" 1 '"session_id":"a b"' invalid_session_id
client_key fetch || { fail "a key with the scope fetch alone"; finish; }
refused "level 1: a session without the scope sessions" 1 '"session_id":"s081"' scope_missing

# --- what the others say ---------------------------------------------------

echo "==> the site, the database and the log"
seen="$(pages_seen)"
equal "control: the site's log has the taken requests" "$([ "$(jq '[.[] | select(.url | startswith("/a/"))] | length' <<< "${seen}")" -ge "${SEEN}" ] && [ "${SEEN}" -ge 40 ] && echo yes)" yes
equal "nothing refused reached a site" "$(jq --raw-output '[.[] | select(.url | startswith("/r/")) | .url[0:40]] | join(" ")' <<< "${seen}")" ''
equal "control: what was taken is stored" "$([ "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%/a/%'")" -ge 1 ] && echo yes)" yes
equal "nothing refused is stored" "$(sql "SELECT count(*) FROM requests WHERE url LIKE '%.test:8091/r/%'")" 0
equal "no call ended without an answer, as a 5xx or as internal" "$(head -c 1500 "${OUT}/bad.txt")" ''
equal "control: Kage's log was read" "$([ "$(grep --count '"level":' <<< "$(klog kage)")" -ge 1 ] && echo yes)" yes
equal "Kage's log has no panic" "$(grep --count --ignore-case 'panicked' <<< "$(klog kage)")" 0
note "lines of level ERROR in Kage's log: $(grep --count '"level":"ERROR"' <<< "$(klog kage)")"
note "${N} requests with a path of their own, ${SEEN} of them seen to be taken and read"
finish
