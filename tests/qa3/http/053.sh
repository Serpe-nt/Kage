#!/usr/bin/env bash
# try: cookies set at level 1 (session, lasting, HttpOnly, Path, Domain, Strict) in the browser, then changed and deleted
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

QA=qa.kage.test
session=''
tidy() { [ -z "${session}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${session}" > /dev/null 2>&1; }
trap tidy EXIT

up || exit 3

# --- the site -------------------------------------------------------------

WORDS='<h1>Cookies</h1><p>A page of the try with some words to read, so that it is a page like any other.</p>'
# prog <path> <JSON list of Set-Cookie lines> [script]
prog() {
    local body="<!doctype html><meta charset=\"utf-8\"><title>Cookies</title>${WORDS}${3:+<script>$3</script>}"
    page "$(jq --null-input --compact-output --arg path "$1" --argjson cookies "$2" --arg body "${body}" \
        '{path: $path, body: $body, headers: ({"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}
          + (if ($cookies | length) > 0 then {"set-cookie": $cookies} else {} end))}')" || exit 3
}
# The script of a page the browser opens: what document.cookie shows goes back
# to the site before the page has loaded.
shows() { echo "var x = new XMLHttpRequest(); x.open('GET', '/k053-dc?at=$1&c=' + document.cookie.split('; ').join(','), false); x.send();"; }
lines() { printf '%s\n' "$@" | jq --raw-input . | jq --slurp --compact-output .; }

LATER="$(date -u -d '+2 hours' '+%a, %d %b %Y %H:%M:%S GMT')"
H='; Path=/; Max-Age=3600'
# Neither by name nor backwards: the order can only be the order of setting.
prog /k053-set "$(lines 'm_sess=s1; Path=/' "z_last=l1${H}" "a_http=h1${H}; HttpOnly" "q_dom=d1; Domain=kage.test${H}" \
    "c_strict=t1${H}; SameSite=Strict" 'k_deep=p1; Path=/deep; Max-Age=3600' "b_exp=e1; Path=/; Expires=${LATER}")"
prog /k053-change1 "$(lines "z_last=l2${H}" 'm_sess=; Path=/; Max-Age=0' 'k_deep=; Path=/deep; Max-Age=0' \
    "q_dom=d2; Domain=kage.test${H}" "b_exp=e2; Path=/; Expires=${LATER}; HttpOnly" 'a_http=; Path=/; Max-Age=0')"
prog /k053-change2 "$(lines "a_http=h2${H}; HttpOnly" "n_new=n1${H}")"
prog /k053-setb "$(lines "b_one=1${H}" "b_dom=2; Domain=kage.test${H}" "b_two=3${H}")"
for path in /k053-ref /deep/k053-ref /k053-ref2 /k053-refb /k053-refb2; do prog "${path}" '[]'; done
# x_seen is the browser's own cookie: once level 1 has it, the export came.
prog /k053-see1 "$(lines 'x_seen=1; Path=/')" "$(shows see1)"
prog /deep/k053-see1 '[]' "$(shows deep1)"
prog /k053-see2 '[]' "$(shows see2)"
prog /deep/k053-see2 '[]' "$(shows deep2)"
prog /k053-seeb '[]' "$(shows seeb)"
prog /k053-dc '[]'

# --- what the sites say ---------------------------------------------------

seen() { pages_seen | jq --arg p "$1" '[.[] | select(.url == $p)] | length'; }
# The Cookie header of the last request for a path, as sent, without x_*.
sent() {
    pages_seen | jq --raw-output --arg p "$1" '[.[] | select(.url == $p)] | if length == 0 then "<no request>"
        else (.[-1].headers.cookie // "") | split("; ") | map(select(startswith("x_") | not)) | join("; ") end'
}
# header <what> <path> <wanted>: the site was asked once, with that header.
header() {
    if [ "$(seen "$2")" != 1 ]; then not_met "$1 (the site was asked $(seen "$2") times for $2)"; return 0; fi
    equal "$1" "$(sent "$2")" "$3"
}
# script <what> <tag> <wanted>: what document.cookie showed to that page.
script() {
    local got
    got="$(pages_seen | jq --raw-output --arg p "/k053-dc?at=$2&c=" '[.[] | select(.url | startswith($p))] |
        if length != 1 then "<\(length) reports>" else .[0].url | ltrimstr($p) | split(",") | map(select(startswith("x_") | not)) | join("; ") end')"
    if [[ "${got}" = '<'* ]]; then not_met "$1 (${got} of the page's script)"; return 0; fi
    equal "$1" "${got}" "$3"
}
# ask <level> <url> <what>: read by the session's persona.
ask() {
    fetch "$2" "$1" "\"session_id\":\"${session}\",\"timeout_ms\":60000"
    check "$3" "${STATUS} == 200 and .outcome == \"ok\" and .level == $1 and .persona.id == \"${PERSONA}\""
}
# The jar's rows of Part A, as the database has them.
rows() {
    local out
    out="$(sql "SELECT coalesce(json_agg(json_build_object('name', name, 'value', value, 'domain', domain, 'path', path,
        'host_only', host_only, 'secure', secure, 'http_only', http_only, 'same_site', same_site,
        'expires', extract(epoch FROM expires_at)::bigint) ORDER BY name), '[]') FROM http_cookies
        WHERE name IN ('m_sess','z_last','a_http','q_dom','c_strict','k_deep','b_exp','n_new')")"
    jq --compact-output . <<< "${out}"
}

# --- A: what level 1 got, in the browser ----------------------------------

call POST /v1/sessions "{\"id\":\"k053\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"${QA}\"}"
must expect 201 "a session of a Firefox persona"
session=k053
PERSONA="$(value '.persona.id // empty')"

ALL='m_sess=s1; z_last=l1; a_http=h1; q_dom=d1; c_strict=t1; b_exp=e1'
DEEP="k_deep=p1; ${ALL}"

ask 1 "${PAGES}/k053-set" "A1 level 1 read the page that sets the cookies"
ask 1 "${PAGES}/k053-ref" "A2 level 1 read a second page"
must header "A3 control: level 1 sends every cookie of / in the order they were set" /k053-ref "${ALL}"
ask 1 "${PAGES}/deep/k053-ref" "A4 level 1 read a page below /deep"
must header "A5 control: level 1 sends the /deep cookie there, first" /deep/k053-ref "${DEEP}"

before="$(rows)"
check "A6 control: the jar has the seven before the browser came" 'length == 7' "${before}"

ask 2 "${PAGES}/k053-see1" "A7 the browser read a page as the same persona"
header "A8 the browser sends what level 1 got, in level 1's order, without the /deep one" /k053-see1 "${ALL}"
script "A9 document.cookie shows the same without the HttpOnly one" see1 'm_sess=s1; z_last=l1; q_dom=d1; c_strict=t1; b_exp=e1'

exported() { [ "$(sql "SELECT count(*) FROM http_cookies WHERE name = 'x_seen'")" = 1 ]; }
if exported; then pass "A10 control: the browser's export reached the jar (x_seen)"; else fail "A10 control: the browser's export reached the jar (x_seen)" "$(rows)"; fi
after="$(rows)"
note "jar before the browser: ${before}"
note "jar after it:           ${after}"
# Without the export the rows would be the same for no reason.
if exported && [ "$(jq length <<< "${before}")" = 7 ]; then
equal "A11 names, values, domain, path, host-only, Secure and HttpOnly are as they were" \
    "$(jq --compact-output 'map(del(.same_site, .expires))' <<< "${after}")" "$(jq --compact-output 'map(del(.same_site, .expires))' <<< "${before}")"
equal "A12 session cookies stay ones, lasting ones keep their expiry (2 s)" \
    "$(jq --null-input --argjson a "${before}" --argjson b "${after}" \
        '[$a[] as $x | ($b[] | select(.name == $x.name)) as $y
          | select((($x.expires == null) != ($y.expires == null)) or ($x.expires != null and (($x.expires - $y.expires) | fabs) > 2))
          | $x.name] | join(",")' --raw-output)" ""
equal "A13 SameSite=Strict is still strict" "$(jq --raw-output '.[] | select(.name == "c_strict") | .same_site' <<< "${after}")" strict
note "SameSite of those set without one, before/after: $(jq --raw-output 'map(select(.name != "c_strict") | .same_site // "-") | join(",")' <<< "${before}") / $(jq --raw-output 'map(select(.name != "c_strict") | .same_site // "-") | join(",")' <<< "${after}")"
else not_met "A11 to A13: the rows were not written by an export"; fi

ask 2 "${PAGES}/deep/k053-see1" "A14 the browser read a page below /deep"
header "A15 the /deep cookie goes there, first" /deep/k053-see1 "${DEEP}"
script "A16 document.cookie there has it, first, and not the HttpOnly one" deep1 'k_deep=p1; m_sess=s1; z_last=l1; q_dom=d1; c_strict=t1; b_exp=e1'

# --- A again: level 1 renews, deletes, sets again; the browser comes again

NOW='z_last=l2; q_dom=d2; c_strict=t1; b_exp=e2; a_http=h2; n_new=n1'
ask 1 "${PAGES}/k053-change1" "B1 level 1 read the page that renews and deletes"
ask 1 "${PAGES}/k053-change2" "B2 level 1 read the page that sets a deleted one again"
ask 1 "${PAGES}/k053-ref2" "B3 level 1 read a page after them"
must header "B4 control: level 1 has the new state: renewed in place, deleted gone, the set-again one behind" /k053-ref2 "${NOW}"
check "B5 control: level 1 sends the browser's own x_seen" 'any(.[]; .url == "/k053-ref2" and ((.headers.cookie // "") | test("(^|; )x_seen=1($|;)")))' "$(pages_seen)"

ask 2 "${PAGES}/k053-see2" "B6 the browser came again"
header "B7 the browser has the new state in level 1's order" /k053-see2 "${NOW}"
script "B8 the cookie made HttpOnly is hidden from the script now" see2 'z_last=l2; q_dom=d2; c_strict=t1; n_new=n1'
ask 2 "${PAGES}/deep/k053-see2" "B9 the browser came again below /deep"
header "B10 the deleted /deep cookie is gone there too" /deep/k053-see2 "${NOW}"
later="$(rows)"
note "jar after that: ${later}"
equal "B11 the jar has no deleted cookie back" "$(jq --raw-output 'map(.name) | join(",")' <<< "${later}")" a_http,b_exp,c_strict,n_new,q_dom,z_last
equal "B12 and both HttpOnly ones are HttpOnly" "$(jq --raw-output 'map(select(.http_only) | .name) | join(",")' <<< "${later}")" a_http,b_exp
note "changes not yet given to a browser: $(sql 'SELECT count(*) FROM http_cookie_changes')"

# --- C: a Domain cookie, and the browser at another host first ------------

OTHER=http://fixture.kage.test:8088/landing?at=k053
ask 1 "${PAGES}/k053-setb" "C1 level 1 read a page with a cookie, a Domain cookie and a cookie"
ask 1 "${PAGES}/k053-refb" "C2 level 1 read a second page"
bees() { sent "$1" | jq --raw-input --raw-output 'split("; ") | map(select(startswith("b_one=") or startswith("b_dom=") or startswith("b_two="))) | join("; ")'; }
order() {
    if [ "$(seen "$2")" != 1 ]; then not_met "$1 (the site was asked $(seen "$2") times for $2)"; return 0; fi
    equal "$1" "$(bees "$2")" 'b_one=1; b_dom=2; b_two=3'
}
must order "C3 control: level 1 sends the three in the order they were set" /k053-refb

ask 2 "${OTHER}" "C4 the browser read a page of another host of the domain"
# This site's log has the headers as pairs.
other="$(site_seen | jq --raw-output '[.[] | select(.path == "/landing?at=k053")] | if length != 1 then "<\(length) requests>"
    else [.[0].headers[] | select((.[0] | ascii_downcase) == "cookie") | .[1]] | join("; ") | split("; ")
         | map(select(test("^(m_sess|z_last|a_http|q_dom|c_strict|k_deep|b_exp|n_new|b_one|b_dom|b_two|x_seen)="))) | join("; ") end')"
if [[ "${other}" = '<'* ]]; then not_met "C5 the other host (${other})"; else
    equal "C5 it gets the two Domain cookies and no host-only one" "${other}" 'q_dom=d2; b_dom=2'
fi
ask 1 "${PAGES}/k053-refb2" "C6 level 1 read the first host again"
order "C7 level 1 still sends the three in their order" /k053-refb2
ask 2 "${PAGES}/k053-seeb" "C8 the browser read the first host"
order "C9 the browser sends the three in the order they were set" /k053-seeb
note "the whole header there: $(sent /k053-seeb)"
note "changes not yet given to a browser: $(sql 'SELECT count(*) FROM http_cookie_changes')"

finish
