#!/usr/bin/env bash
# try: level-1 pages whose assets hang, break off, redirect away or in a circle, are 500/403/429, too large or refused by the proxy: the page, its time, its cookie, the persona after
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

CERTS=/scripts/qa/infra/tls/certs
HAD_CERTS=no
[ -d "${CERTS}" ] && HAD_CERTS=yes
cleanup() { rm -f /tmp/qa3-062-health.yaml; [ "${HAD_CERTS}" = yes ] || rm -rf "${CERTS}"; }
trap cleanup EXIT

# Firefox personas only: level 1 has no other. MAX_BYTES_EACH is shipped as
# 2 MB; it is lowered so that an asset over the limit is a small one.
SETTINGS=(KAGE__HTTP__FETCH_SUBRESOURCES=true KAGE__HTTP__SUBRESOURCES__MAX_BYTES_EACH=20000
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]')
up "${SETTINGS[@]}" || exit 3

word() { head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
declare -A COOKIE BODY_OF

css() { printf '<link rel="stylesheet" href="%s">' "$1"; }
js() { printf '<script src="%s"></script>' "$1"; }
# html <tag> <head markup>
html() {
    printf '<!doctype html><html><head><title>%s</title>%s</head><body><h1>%s</h1><p>A page of the try, with some words to read on it, more than only a few of them.</p><p>the-end-of-%s</p></body></html>' "$1" "$2" "$1" "$1"
}
# route <host> <path> <more members as json>
route() { page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --argjson more "$3" '{host: $host, path: $path} + $more')"; }
# asset <host> <path> [bytes]: a small healthy one.
asset() {
    local type=text/css body
    [[ "$2" == *.js ]] && type=text/javascript
    body="$(printf '/*%*s*/' "${3:-20}" '')"
    route "$1" "$2" "$(jq --null-input --compact-output --arg t "${type}" --arg b "${body}" '{headers: {"content-type": $t}, body: $b}')"
}
# document <host> <path> <tag> <head markup>: a page that sets the site's cookie.
document() {
    local body
    body="$(html "$3" "$4")"
    BODY_OF[$2]="${body}"
    [ -n "${COOKIE[$1]:-}" ] || COOKIE[$1]="w$(word)"
    route "$1" "$2" "$(jq --null-input --compact-output --arg b "${body}" --arg c "pc=${COOKIE[$1]}; Path=/; Max-Age=3600" \
        '{headers: {"content-type": "text/html; charset=utf-8", "set-cookie": $c, "cache-control": "no-store"}, body: $b}')"
}
# after_page <host>: the page without assets that is read right after.
after_page() {
    BODY_OF[/after-$1]="$(html after '')"
    route "$1" "/after-$1" "$(jq --null-input --compact-output --arg b "${BODY_OF[/after-$1]}" \
        '{headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}, body: $b}')"
}
# hits <path>: how often the responder was asked for it, by any host.
hits() { pages_seen | jq --arg p "$1" '[.[] | select(.url == $p)] | length'; }
# at_least_once <path> <what>: the control that the fault was in fact met.
at_least_once() {
    if [ "$(hits "$1")" -ge 1 ]; then pass "control: $2"; else not_met "control: $2"; fi
}

# visit <url> [more members]: at level 1, in the one session.
visit() { fetch "$1" 1 "\"session_id\":\"${SESSION}\",\"max_retries\":0,\"include\":[\"raw\"]${2:+,$2}"; }
# whole <what> <path>: the last answer is that page, ok, whole, in one attempt,
# by the session's persona.
whole() {
    equal "$1: 200, outcome ok, level 1, one attempt, not truncated" \
        "${STATUS} $(value .outcome) $(value .level) $(value '.attempts | length') $(value .truncated)" "200 ok 1 1 false"
    [ "${STATUS}" = 200 ] || note "$1: $(value '[.code, .detail, .state] | join(" ")')"
    equal "$1: the body is the whole page" "$([ "$(value .raw_body)" = "${BODY_OF[$2]}" ] && echo yes || echo no)" yes
    equal "$1: by the session's persona" "$(value .persona.id)" "${PERSONA}"
}
# saved_and_goes_on <what> <host> <base url>: at once another page of the same
# site, by the same persona; the site gets the cookie, and the store has it.
saved_and_goes_on() {
    local what="$1" host="$2" sent
    visit "$3/after-${host}"
    note "${what}: the next page of the site came after ${TOOK} s (control: ${CTL_AFTER} s)"
    whole "${what}, the next page at once" "/after-${host}"
    equal "${what}, the next page: no more than 5 s slower than after healthy assets" \
        "$(jq --null-input "${TOOK} <= ${CTL_AFTER} + 5")" true
    equal "${what}: the page's cookie is in http_cookies" \
        "$(sql "SELECT count(*) > 0 FROM http_cookies WHERE domain = '${host}' AND name = 'pc' AND value = '${COOKIE[${host}]}'")" t
    sent="$(if [[ "$3" == https:* ]]; then get "http://tls.kage.test/__log"; else pages_seen; fi |
        jq --arg u "/after-${host}" --arg c "pc=${COOKIE[${host}]}" '[.[] | select(.url == $u)] | last | (.headers.cookie // "") | split("; ") | any(. == $c)')"
    equal "${what}: the site gets the page's cookie with the next page" "${sent}" true
}
open_session() {
    SESSION="$1"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"persona\":{\"engines\":[\"firefox\"]}}"
    must expect 201 "control: a session of a Firefox persona"
    PERSONA="$(value .persona.id)"
}

open_session s62
P=:8091

echo "==> 0. control: healthy assets"
H=qa.kage.test
asset "${H}" /ok.css
asset "${H}" /ok.js
document "${H}" /p-ctl control "$(css /ok.css)$(js /ok.js)"
after_page "${H}"
visit "http://${H}${P}/p-ctl"
CTL="${TOOK}"
must whole "control page" /p-ctl
must equal "control: level 1 asked for the page's stylesheet and script (emulation is on)" "$(hits /ok.css) $(hits /ok.js)" "1 1"
visit "http://${H}${P}/after-${H}"
CTL_AFTER="${TOOK}"
must whole "control, next page" "/after-${H}"
note "control: the page with healthy assets ${CTL} s, the next page ${CTL_AFTER} s"

# within <what> <seconds>: the last answer came in less.
within() { equal "$1: answered within $2 s" "$(jq --null-input "${TOOK} < $2")" true; }

echo "==> 1. assets that never answer, or never end"
H=page-a.test
links="$(js /drip.js)"
for i in 1 2 3 4 5 6 7; do
    route "${H}" "/never${i}.css" '{"never":true}'
    links="${links}$(css "/never${i}.css")"
done
route "${H}" /drip.js "$(jq --null-input --compact-output '{headers: {"content-type": "text/javascript"}, body: ("x" * 200), drip: {bytes: 1, every_ms: 5000}}')"
route "${H}" /never-print.css '{"never":true}'
links="${links}<link rel=\"stylesheet\" media=\"print\" href=\"/never-print.css\">"
document "${H}" /p-hang hang "${links}"
after_page "${H}"
visit "http://${H}${P}/p-hang"
note "hang: the page came after ${TOOK} s, with healthy assets after ${CTL} s"
at_least_once /never1.css "a stylesheet that never answers was asked for"
at_least_once /drip.js "a script that never ends was asked for"
whole "hang" /p-hang
# §8.4: 30 s per attempt of the http path.
within "hang (timeout_ms 30 000 by default)" 36
equal "hang: the page was asked for once" "$(hits /p-hang)" 1
saved_and_goes_on "hang" "${H}" "http://${H}${P}"

echo "==> 2. the same with timeout_ms 8000"
document "${H}" /p-hang-short hang-short "${links}"
before="$(hits /never1.css)"
visit "http://${H}${P}/p-hang-short" '"timeout_ms":8000'
note "hang, timeout_ms 8000: the page came after ${TOOK} s"
if [ "$(hits /never1.css)" -gt "${before}" ]; then pass "control: the hanging stylesheet was asked for again"; else not_met "control: the hanging stylesheet was asked for again"; fi
whole "hang, timeout_ms 8000" /p-hang-short
within "hang, timeout_ms 8000" 14

echo "==> 3. assets that break off, or are no HTTP"
H=page-b.test
links=""
for i in 1 2 3; do
    route "${H}" "/cut${i}.css" "$(jq --null-input --compact-output '{headers: {"content-type": "text/css"}, body: ("x" * 5000), cut: 100}')"
    links="${links}$(css "/cut${i}.css")"
done
route "${H}" /junk.js '{"raw":"this is no HTTP at all\r\n\r\n"}'
document "${H}" /p-cut cut "${links}$(js /junk.js)"
after_page "${H}"
visit "http://${H}${P}/p-cut"
note "cut: the page came after ${TOOK} s"
at_least_once /cut1.css "a stylesheet that breaks off was asked for"
at_least_once /junk.js "a script that answers no HTTP was asked for"
whole "cut" /p-cut
within "cut" 30
saved_and_goes_on "cut" "${H}" "http://${H}${P}"

echo "==> 4. assets that redirect to another site"
H=page-c.test
route "${H}" /away.css '{"status":302,"headers":{"location":"http://page-d.test:8091/landed-away.css"}}'
route "${H}" /moved.css '{"status":302,"headers":{"location":"/landed-here.css"}}'
asset "${H}" /landed-here.css
asset page-d.test /landed-away.css
document "${H}" /p-away away "$(css /away.css)$(css /moved.css)"
after_page "${H}"
visit "http://${H}${P}/p-away"
note "redirect away: the page came after ${TOOK} s"
at_least_once /away.css "the stylesheet that redirects to another site was asked for"
at_least_once /landed-here.css "a redirect inside the site is followed"
whole "redirect away" /p-away
within "redirect away" 30
equal "redirect away: the other site was not asked (§9: never another site's)" "$(hits /landed-away.css)" 0
saved_and_goes_on "redirect away" "${H}" "http://${H}${P}"

echo "==> 5. assets that redirect in a circle"
H=page-e.test
route "${H}" /loop-a.css '{"status":302,"headers":{"location":"/loop-b.css"}}'
route "${H}" /loop-b.css '{"status":302,"headers":{"location":"/loop-a.css"}}'
route "${H}" /self.js '{"status":302,"headers":{"location":"/self.js"}}'
asset "${H}" /after-loops.js
document "${H}" /p-loop loop "$(css /loop-a.css)$(js /self.js)$(js /after-loops.js)"
after_page "${H}"
visit "http://${H}${P}/p-loop"
note "circle: the page came after ${TOOK} s; asked: $(hits /loop-a.css)+$(hits /loop-b.css) for the two, $(hits /self.js) for the one to itself"
at_least_once /loop-b.css "the circle of two was walked"
at_least_once /self.js "the redirect to itself was asked for"
whole "circle" /p-loop
within "circle" 30
equal "circle of two: ends (no more requests than a page's 10 redirects make)" "$(($(hits /loop-a.css) + $(hits /loop-b.css) <= 11))" 1
equal "redirect to itself: ends" "$(($(hits /self.js) <= 11))" 1
equal "circle: the asset after them was asked for" "$(hits /after-loops.js)" 1
saved_and_goes_on "circle" "${H}" "http://${H}${P}"

echo "==> 6. assets answered 500, 403, 429, and one over the byte limit"
H=page-f.test
for i in 1 2 3; do route "${H}" "/err${i}.css" '{"status":500,"body":"no"}'; done
route "${H}" /forbidden.js '{"status":403,"body":"no"}'
route "${H}" /many.js '{"status":429,"headers":{"retry-after":"3600"},"body":"no"}'
asset "${H}" /big.css 50000
document "${H}" /p-err errors "$(css /err1.css)$(css /err2.css)$(css /err3.css)$(js /forbidden.js)$(js /many.js)$(css /big.css)"
after_page "${H}"
visit "http://${H}${P}/p-err"
note "errors: the page came after ${TOOK} s"
for path in /err1.css /err2.css /err3.css /forbidden.js /many.js /big.css; do at_least_once "${path}" "${path} was asked for"; done
whole "errors" /p-err
within "errors" 30
saved_and_goes_on "errors (no pause of the site for an asset's 500s or 429)" "${H}" "http://${H}${P}"

echo "==> 7. assets on a host of the site that the proxies refuse (plain http)"
refused() {
    local p n total=0
    for p in a b c; do
        n="$(get "http://proxy-${p}:3128/__stats" | jq .refused_targets)"
        total=$((total + ${n:-0}))
    done
    echo "${total}"
}
H=other.qa.test
asset "${H}" /ok-r.css
document "${H}" /p-ref refused "$(css http://refused.qa.test:8091/r1.css)$(js http://refused.qa.test:8091/r2.js)$(css /ok-r.css)"
after_page "${H}"
before="$(refused)"
visit "http://${H}${P}/p-ref"
note "refused: the page came after ${TOOK} s; the proxies refused $(($(refused) - before)) requests"
if [ "$(refused)" -gt "${before}" ]; then pass "control: a proxy refused an asset's host"; else not_met "control: a proxy refused an asset's host"; fi
whole "refused" /p-ref
within "refused" 30
saved_and_goes_on "refused" "${H}" "http://${H}${P}"

equal "after all of it: the three personas are ready" "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3
equal "kage's log has no panic" "$(klog kage | grep --count 'panicked')" 0

echo "==> 8. https: the proxy refuses the CONNECT to an asset's host"
bash /scripts/qa/infra/tls/mkcerts.sh > /dev/null || { not_met "the https world's certificates were made"; finish; }
WORLD=tls
# A container whose health check is disabled ends `up --wait` on the runner.
printf 'services:\n  echo-tls:\n    healthcheck:\n      disable: false\n      test: [CMD, /usr/local/bin/kage, --version]\n      interval: 2s\n      timeout: 3s\n      retries: 10\n' > "/tmp/qa3-062-health.yaml"
up "--overlay=/scripts/qa/infra/tls/compose.tls.yaml" "--overlay=/scripts/qa/infra/tls/compose.tls-level0.yaml" --overlay=/tmp/qa3-062-health.yaml "${SETTINGS[@]}" ||
    { rm -f "${OUT}/.bench"; not_met "the https world came up"; finish; }
# tls_route <path> <more members as json>: the https world's own responder.
tls_route() {
    local answer
    answer="$(jq --null-input --compact-output --arg path "$1" --argjson more "$2" '{host: "tls.kage.test", path: $path} + $more' |
        dc exec -T world node -e "let t='';process.stdin.on('data',(c)=>t+=c).on('end',()=>fetch('http://tls.kage.test:80/__set',{method:'POST',body:t}).then((r)=>r.text()).then(console.log,()=>process.exit(1)))")"
    [ "${answer}" = ok ] || { _bench "the https world refused a route"; return 1; }
}
tls_asked() { get "http://tls.kage.test/__log" | jq --arg u "$1" '[.[] | select(.url == $u)] | length'; }
H=tls.kage.test
COOKIE[${H}]="w$(word)"
open_session s62tls
tls_document() { # path tag head-markup set-cookie(yes|no)
    local cookie=''
    BODY_OF[$1]="$(html "$2" "$3")"
    [ "$4" = yes ] && cookie="pc=${COOKIE[${H}]}; Path=/; Max-Age=3600; Secure"
    tls_route "$1" "$(jq --null-input --compact-output --arg b "${BODY_OF[$1]}" --arg c "${cookie}" \
        '{headers: ({"content-type": "text/html; charset=utf-8", "cache-control": "no-store"} + (if $c == "" then {} else {"set-cookie": $c} end)), body: $b}')"
}
tls_route /ok-t.css '{"headers":{"content-type":"text/css"},"body":"/* a few bytes */"}'
tls_document /p-tls-ctl control "$(css /ok-t.css)" no
tls_document /p-tls refused-tls "$(css https://refused.kage.test/r1.css)$(js https://refused.kage.test/r2.js)$(css /ok-t.css?again)" yes
tls_document "/after-${H}" after '' no
visit "https://${H}/p-tls-ctl"
must whole "https control page" /p-tls-ctl
must equal "control: the https page's stylesheet was asked for" "$(tls_asked /ok-t.css)" 1
visit "https://${H}/after-${H}"
CTL_AFTER="${TOOK}"
must whole "https control, next page" "/after-${H}"
before="$(refused)"
visit "https://${H}/p-tls"
note "https refused: the page came after ${TOOK} s; the proxies refused $(($(refused) - before)) tunnels"
if [ "$(refused)" -gt "${before}" ]; then pass "control: a proxy refused the tunnel to an asset's host"; else not_met "control: a proxy refused the tunnel to an asset's host"; fi
whole "https refused" /p-tls
within "https refused" 30
saved_and_goes_on "https refused" "${H}" "https://${H}"
equal "https world: the three personas are ready" "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3

finish
