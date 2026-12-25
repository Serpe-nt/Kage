#!/usr/bin/env bash
# try: odd redirect answers, a loop and the redirect limit, at levels 0, 1 and 2 (both engines): outcome, final_url, hops
# limit: 60m
set -uo pipefail
source "${QA3}/lib.sh"

# http.max_redirects is 4 here (the shipped 10 is tests/e2e/guard.sh's): the
# setting has to hold at every level, a chain of 4 and one of 5.
MAX=4
up "KAGE__HTTP__MAX_REDIRECTS=${MAX}" || exit 3
must ready 180
# Without this a chain that is followed past the limit could be a misspelt name.
equal "control: http.max_redirects is ${MAX} in this world" "$(cli config check | jq -r .config.http.max_redirects)" "${MAX}"

# Four ways to ask, each on a site of its own: level 0, whose site gets a scout
# that must not read it at level 1; level 1; level 2 in either engine.
WHOS=(L0 L1 CR FF)
declare -A SITE_OF=([L0]=page-a.test [L1]=page-b.test [CR]=page-c.test [FF]=page-d.test)
declare -A LEVEL_OF=([L0]=0 [L1]=1 [CR]=2 [FF]=2)
declare -A MEMBERS_OF=(
    [L0]=''
    [L1]='"persona":{"engines":["firefox"]},'
    [CR]='"persona":{"engines":["chromium"]},'
    [FF]='"persona":{"engines":["firefox"]},'
)

words='A page of the try with enough words to read, so that it is a page like any other. It tells of a garden in spring, of the beds along the wall and of the work that waits there. Whoever reads it to the end has seen a few sentences and nothing more.'
LANDING="<!doctype html><meta charset=\"utf-8\"><title>Landed</title><h1>Landed</h1><p>${words}</p>"
MOVED="<!doctype html><meta charset=\"utf-8\"><title>Moved</title><h1>The page of the answer itself</h1><p>${words}</p>"

# Every address that has no answer of its own is a page, so that where a hop
# went is read from the site's log, not guessed from a 404.
page "$(jq -nc --arg b "${LANDING}" '{path: "*", status: 200, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $b}')" || exit 3

# redirect <path> <status> <location>
redirect() {
    page "$(jq -nc --arg p "$1" --argjson s "$2" --arg l "$3" --arg b "${MOVED}" \
        '{path: $p, status: $s, headers: {location: $l, "content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $b}')"
}
# answer <path> <status>: that status, no Location.
answer() {
    page "$(jq -nc --arg p "$1" --argjson s "$2" --arg b "$([ "$2" = 304 ] || echo "${MOVED}")" \
        '{path: $p, status: $s, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $b}')"
}
# bytes <path> <location with \x escapes>: a 302 whose Location is exactly these bytes.
bytes() {
    local raw
    raw="$(printf 'HTTP/1.1 302 Found\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nLocation: %b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n' "$2" | base64 --wrap=0)"
    page "$(jq -nc --arg p "$1" --arg r "${raw}" '{path: $p, raw: $r, base64: true}')"
}

# program <case> <base> <hostport>: the site's answers. Sets START (the path
# asked for) and FRAGMENT (what the caller's URL ends with).
program() {
    local kind="$1" base="$2" hostport="$3" i last
    START="${base}/start" FRAGMENT=''
    case "${kind}" in
    relative) redirect "${START}" 302 "land" ;;
    dots) START="${base}/x/start"; redirect "${START}" 302 "../land" ;;
    query)
        page "$(jq -nc --arg p "${START}" --arg m "${MOVED}" --arg l "${LANDING}" \
            '{path: $p, times: [{status: 302, headers: {location: "?step=2", "cache-control": "no-store"}, body: $m},
                                {status: 200, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $l}]}')"
        ;;
    netpath) redirect "${START}" 302 "//${hostport}${base}/land" ;;
    fragment) redirect "${START}" 302 "${base}/land#part" ;;
    asked-fragment) FRAGMENT='#asked'; redirect "${START}" 302 "${base}/land" ;;
    space) redirect "${START}" 302 "${base}/land page" ;;
    utf8) bytes "${START}" "${base}/land-\\xc3\\xbc" ;;
    latin1) bytes "${START}" "${base}/land-\\xfc" ;;
    twice)
        page "$(jq -nc --arg p "${START}" --arg a "${base}/first" --arg b "${base}/second" --arg m "${MOVED}" \
            '{path: $p, status: 302, headers: {location: [$a, $b], "content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $m}')"
        ;;
    empty) redirect "${START}" 302 "" ;;
    missing) answer "${START}" 302 ;;
    s300) redirect "${START}" 300 "${base}/land" ;;
    s304) answer "${START}" 304 ;;
    r304) redirect "${START}" 302 "${base}/unchanged" && answer "${base}/unchanged" 304 ;;
    loop) redirect "${START}" 302 "${START}" ;;
    max | over)
        last="${MAX}"
        [ "${kind}" = over ] && last=$((MAX + 1))
        redirect "${START}" 302 "${base}/h1"
        for ((i = 1; i < last; i++)); do redirect "${base}/h${i}" 302 "${base}/h$((i + 1))"; done
        ;;
    esac
}

declare -A OK SIG TARGETS ALL_ASKED ANSWER

# targets <base> <host>: the request targets the site was asked under <base>/, in turn.
targets() {
    pages_seen | jq -r --arg p "$1/" --arg h "$2" \
        '.[] | select(.url | startswith($p)) | if .host == $h then .url else "\(.host)\(.url)" end'
}

# run <case> <who>
run() {
    local kind="$1" who="$2" host="${SITE_OF[$2]}" base="/r050/$1/$2" hostport asked_all reason once
    hostport="${host}:8091"
    local key="${kind}|${who}"
    program "${kind}" "${base}" "${hostport}" || { not_met "${kind} ${who}: the site did not take its answers"; return 0; }
    for once in 1 2; do
        fetch "http://${hostport}${START}${FRAGMENT}" "${LEVEL_OF[${who}]}" "${MEMBERS_OF[${who}]}\"include\":[\"raw\",\"headers\"],\"timeout_ms\":60000"
        reason="$(value '.reason // ""')"
        # Paused before anything was asked: by an earlier case's answers.
        [ "${reason}" = domain_paused ] && [ "${once}" = 1 ] && [ -z "$(targets "${base}" "${host}")" ] || break
        sleep 35 # a site's pause after broken answers: 30 s, nothing to ask for it
    done
    asked_all="$(targets "${base}" "${host}")"
    ALL_ASKED[${key}]="${asked_all}"
    ANSWER[${key}]="${BODY}"
    TARGETS[${key}]="$(awk 'NF && !seen[$0]++' <<< "${asked_all}" | sed "s#/r050/${kind}/${who}#~#g" | paste -sd ' ')"
    SIG[${key}]="$(jq -r --arg o "http://${hostport}" 'def p: ltrimstr($o);
        "outcome=\(.outcome // .code) reason=\(.reason // "-") status=\(.status // "-") final=\((.final_url // "-") | p) hops=[\([.redirects[]? | p] | join(" "))] attempts=\(.attempts // [] | length)"' <<< "${BODY}" 2> /dev/null \
        | sed "s#/r050/${kind}/${who}#~#g")"
    note "${kind} ${who}: HTTP ${STATUS} ${SIG[${key}]} asked=[${TARGETS[${key}]}] (${TOOK} s)"
    if [ -z "${asked_all}" ]; then
        not_met "${kind} ${who}: the site was never asked: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
        return 0
    fi
    equal "${kind} ${who}: the caller has a result" "${STATUS}" 200
    [ "${HELD}" = true ] || return 0
    # Two empty signatures would "agree".
    case "${SIG[${key}]}" in
    outcome=*) OK[${key}]=1 ;;
    *) fail "${kind} ${who}: the answer could not be read" "$(head -c 500 <<< "${BODY}")" ;;
    esac
}

# of <case> <who> <jq>: a part of that answer.
of() { jq -r "$3" <<< "${ANSWER[$1|$2]}" 2> /dev/null; }
# times_asked <case> <who> <path under the case's base>
times_asked() { grep -c -x -F "/r050/$1/$2/$3" <<< "${ALL_ASKED[$1|$2]}"; }

# followed <case> <who>: a redirect was followed to a page (spec 9; OpenAPI
# `redirects`: every URL before `final_url`; `final_url`: the URL after them).
followed() {
    local kind="$1" who="$2" start last final
    [ -n "${OK[${kind}|${who}]:-}" ] || return 0
    start="http://${SITE_OF[${who}]}:8091/r050/${kind}/${who}/start"
    [ "${kind}" = dots ] && start="http://${SITE_OF[${who}]}:8091/r050/${kind}/${who}/x/start"
    equal "${kind} ${who}: followed to a page, the one hop is the address asked" \
        "$(of "${kind}" "${who}" '"\(.outcome) \(.status) \(.redirects | length) \(.redirects[0] // "-" | split("#")[0])"')" \
        "ok 200 1 ${start}"
    final="$(of "${kind}" "${who}" '.final_url // "-" | split("#")[0]')"
    last="$(tail -n 1 <<< "${ALL_ASKED[${kind}|${who}]}")"
    equal "${kind} ${who}: final_url is the address the site was asked last" "${final}" "http://${SITE_OF[${who}]}:8091${last}"
}

# as_is <case> <who> <status>: the answer itself is the result, nothing followed.
as_is() {
    local kind="$1" who="$2"
    [ -n "${OK[${kind}|${who}]:-}" ] || return 0
    equal "${kind} ${who}: the answer itself, ok with its status, no hop (documented)" \
        "${SIG[${kind}|${who}]% attempts=*}" "outcome=ok reason=- status=$3 final=~/start hops=[]"
    equal "${kind} ${who}: nothing else was asked" "${TARGETS[${kind}|${who}]}" "~/start"
}

# too_long <case> <who> (spec 9 and 19, runbooks/fetching.md)
too_long() {
    local kind="$1" who="$2"
    [ -n "${OK[${kind}|${who}]:-}" ] || return 0
    equal "${kind} ${who}: provider_error too_many_redirects, one attempt" \
        "$(of "${kind}" "${who}" '"\(.outcome) \(.reason) \(.attempts | length)"')" "provider_error too_many_redirects 1"
    equal "${kind} ${who}: nothing of it kept" \
        "$(of "${kind}" "${who}" '[.dom_html, .raw_body, .raw_body_artifact] | all(. == null)')" true
}

# agree <case> [no-targets]: levels 1 and 2 answer as level 0 does.
agree() {
    local kind="$1" who with="${2:-}" mine theirs
    if [ -z "${OK[${kind}|L0]:-}" ]; then not_met "${kind}: no answer at level 0 to hold the others against"; return 0; fi
    theirs="${SIG[${kind}|L0]}"
    [ -n "${with}" ] || theirs="${theirs} asked=[${TARGETS[${kind}|L0]}]"
    for who in L1 CR FF; do
        [ -n "${OK[${kind}|${who}]:-}" ] || continue
        mine="${SIG[${kind}|${who}]}"
        [ -n "${with}" ] || mine="${mine} asked=[${TARGETS[${kind}|${who}]}]"
        equal "${kind}: ${who} answers as L0" "${mine}" "${theirs}"
    done
}

echo "==> controls: a plain page each way, and two Location lines do pass the proxies"
for who in "${WHOS[@]}"; do
    fetch "http://${SITE_OF[${who}]}:8091/r050/control/${who}/page" "${LEVEL_OF[${who}]}" "${MEMBERS_OF[${who}]}\"include\":[\"raw\"],\"timeout_ms\":60000"
    equal "control ${who}: a page without a redirect" "$(value '"\(.outcome) \(.status) \(.redirects | length)"')" "ok 200 0"
    # or "nothing of it kept" would say nothing further down
    equal "control ${who}: its raw body is there when asked for" "$(value '[.raw_body, .raw_body_artifact] | any(. != null)')" true
    [ "${HELD}" = true ] || note "answer: $(head -c 500 <<< "${BODY}")"
done
page "$(jq -nc --arg b "${LANDING}" '{path: "/r050/control/two", status: 200, headers: {location: ["/a", "/b"], "content-type": "text/html; charset=utf-8"}, body: $b}')"
fetch "http://page-a.test:8091/r050/control/two" 0 '"include":["headers"]'
equal "control: both Location lines reach Kage" \
    "$(value '[.headers[] | select((.name | ascii_downcase) == "location") | .value] | join(" ")')" "/a /b"
TWO_LINES="${HELD}"
# The same way the non-ASCII cases are sent: bytes of ours, through a proxy.
page "$(jq -nc --arg r "$(printf 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nX-Bytes: \xc3\xbc\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s' "${#LANDING}" "${LANDING}" | base64 --wrap=0)" '{path: "/r050/control/bytes", raw: $r, base64: true}')"
fetch "http://page-a.test:8091/r050/control/bytes" 0 '"include":["headers"]'
equal "control: the two bytes of a UTF-8 letter reach Kage as they were sent" \
    "$(value '.headers[] | select((.name | ascii_downcase) == "x-bytes") | .value')" "$(printf '\xc3\xbc')"

# No two cases that end in an error stand next to each other: a site pauses
# after three broken answers in a row.
CASES=(relative loop dots over query twice netpath s304 fragment latin1 asked-fragment empty space missing utf8 s300 max r304)
for kind in "${CASES[@]}"; do
    echo "==> ${kind}"
    for who in "${WHOS[@]}"; do run "${kind}" "${who}"; done

    case "${kind}" in
    relative | dots | query | netpath | fragment | asked-fragment | space | utf8 | latin1)
        for who in "${WHOS[@]}"; do followed "${kind}" "${who}"; done
        agree "${kind}"
        ;;
    s300)
        as_is s300 CR 300
        as_is s300 FF 300
        agree s300
        ;;
    empty)
        as_is empty CR 302
        agree empty
        ;;
    s304)
        as_is s304 CR 304
        as_is s304 FF 304
        agree s304
        ;;
    r304)
        for who in CR FF; do
            [ -n "${OK[r304|${who}]:-}" ] || continue
            equal "r304 ${who}: ok with 304 behind the redirect (spec 10.2)" "${SIG[r304|${who}]% attempts=*}" \
                "outcome=ok reason=- status=304 final=~/unchanged hops=[~/start]"
        done
        agree r304
        ;;
    loop)
        for who in "${WHOS[@]}"; do too_long loop "${who}"; done
        for who in L0 L1; do
            [ -n "${OK[loop|${who}]:-}" ] || continue
            equal "loop ${who}: the address was asked ${MAX} redirects and once, no more" "$(times_asked loop "${who}" start)" "$((MAX + 1))"
        done
        for who in CR FF; do note "loop ${who}: the browser asked $(times_asked loop "${who}" start) times"; done
        agree loop
        ;;
    max)
        for who in "${WHOS[@]}"; do
            [ -n "${OK[max|${who}]:-}" ] || continue
            equal "max ${who}: exactly ${MAX} redirects are followed" \
                "$(of max "${who}" '"\(.outcome) \(.status) \(.redirects | length)"') $(times_asked max "${who}" "h${MAX}")" "ok 200 ${MAX} 1"
        done
        agree max
        ;;
    over)
        for who in "${WHOS[@]}"; do too_long over "${who}"; done
        for who in L0 L1; do
            [ -n "${OK[over|${who}]:-}" ] || continue
            equal "over ${who}: the last hop before the limit was asked, the one past it never" \
                "$(times_asked over "${who}" "h${MAX}") $(times_asked over "${who}" "h$((MAX + 1))")" "1 0"
        done
        agree over no-targets
        ;;
    missing)
        agree missing
        ;;
    twice)
        if [ "${TWO_LINES}" = true ]; then agree twice; else not_met "twice: the two lines do not reach Kage"; fi
        ;;
    esac
done

echo "==> what each way of asking got"
for kind in "${CASES[@]}"; do
    for who in "${WHOS[@]}"; do note "${kind} ${who}: ${SIG[${kind}|${who}]:--} asked=[${TARGETS[${kind}|${who}]:-}]"; done
done
finish
