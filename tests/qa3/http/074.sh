#!/usr/bin/env bash
# try: security.resolve_on_host off, then on, with a DNS server that logs who asks: targets, hops, assets, sitemaps, a name that failed once
# limit: 30m
#
# The world of the ssrf topic (tests/qa/infra/ssrf/overlay-dns.yaml): a DNS
# server that logs every question with the asker's address. Kage is
# 11.66.1.20, the three proxies .21 to .23. A "public" name answers the
# responder at 11.66.1.10, a "private" one the world's own responder on the
# compose network, whose log says whether anything arrived at that address.
# rebind.test is read by the personas (levels 1 to 3); brw.test is the site of
# the crawls and of every level 0 request. So the crawl gives brw.test its
# scout first and rebind.test needs none: with three personas, one of an
# engine may be alone, and a scout of rebind.test would take it from the site.
# Fetches that are meant to fail for want of a site have max_retries 0, so
# that a retry's pause does not use up the 30 s the recovery is timed in; the
# refusals keep the shipped retries, so that "one attempt" means not retried.
# Left out, because tests/e2e/guard.sh has it: a meta refresh, a script, a
# form and a flow's click that lead to a private name.
set -uo pipefail
source "${QA3}/lib.sh"

NET=11.66.1
PUB="${NET}.10"
KAGE_IP="${NET}.20"

up "SSRF_NET=${NET}" KAGE__HTTP__FETCH_SUBRESOURCES=true \
    --overlay=/scripts/qa/infra/ssrf/overlay-dns.yaml || exit 3

PRIV="$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(_container responder)")"
[ -n "${PRIV}" ] || { _bench "the private responder has no address"; exit 3; }

# --- the DNS server and the two sites ---------------------------------------

post_in() {
    printf '%s' "$2" | dc exec -T dns node -e "let t='';process.stdin.on('data',(c)=>t+=c).on('end',()=>fetch('$1',{method:'POST',body:t}).then((r)=>r.text()).then((x)=>process.stdout.write(x),()=>process.exit(1)))"
}
read_in() {
    dc exec -T dns node -e "fetch('$1').then((r)=>r.text()).then((t)=>process.stdout.write(t),()=>process.exit(1))"
}
dns() { [ "$(post_in http://127.0.0.1:8053/__set "$1")" = ok ] || { _bench "the DNS server refused $1"; exit 3; }; }
a_name() { dns "{\"name\":\"$1\",\"a\":[\"$2\"]}"; }
no_name() { dns "{\"name\":\"$1\",\"rcode\":\"NXDOMAIN\"}"; }
# on the public responder, on the private one
public() { [ "$(post_in "http://${PUB}:8091/__set" "$1")" = ok ] || { _bench "the public responder refused $1"; exit 3; }; }
private() { page "$1" || exit 3; }
arrived_public() { asked "$1" "$(read_in "http://${PUB}:8091/__log")"; }
arrived_private() { asked "$1"; }

dns_log() { read_in http://127.0.0.1:8053/__log; }
# lookups kage|proxy <name>: how often that side asked for the name.
lookups() {
    dns_log | jq --arg who "$1" --arg name "$2" --arg kage "${KAGE_IP}" '[.[]
        | select((.name | ascii_downcase | rtrimstr(".")) == $name)
        | select(if $who == "kage" then .from == $kage else (.from | test("\\.2[123]$")) end)] | length'
}
# every question of Kage's for a name of the two sites
kage_site_lookups() {
    dns_log | jq --arg kage "${KAGE_IP}" '[.[] | select(.from == $kage and (.name | ascii_downcase | test("(rebind|brw)\\.test")))] | length'
}
# proxies_never <what> <name ...>: no proxy resolved, so none was asked for it.
proxies_never() {
    local what="$1" one got=''
    shift
    for one in "$@"; do got="${got}$(lookups proxy "${one}") "; done
    equal "${what}: no proxy ever resolved $*" "${got}" "$(printf '0 %.0s' "$@")"
}

TEXT='<!doctype html><title>A page</title><h1>A page</h1><p>Some words to read on this page, as many as a short note has, and a few more.</p>'
html() { jq --compact-output --null-input --arg p "$1" --arg b "${TEXT}${2:-}" '{path: $p, body: $b}'; }
typed() { jq --compact-output --null-input --arg p "$1" --arg t "$2" --arg b "$3" '{path: $p, headers: {"content-type": $t}, body: $b}'; }
moved() { jq --compact-output --null-input --arg p "$1" --arg to "$2" '{path: $p, status: 302, headers: {location: $to}, body: ""}'; }

r() { echo "http://$1.rebind.test:8091$2"; }
b() { echo "http://$1.brw.test:8091$2"; }
said() { echo "${STATUS} $(value '.outcome // .code')"; }
tries() { value '.attempts | length'; }

FX='"persona":{"engines":["firefox"]},"timeout_ms":60000'
CR='"persona":{"engines":["chromium"]},"timeout_ms":60000'
ONCE='"max_retries":0'
# level_of 0|1|fx|cr, more_of the same
level_of() { case "$1" in 0) echo 0 ;; 1) echo 1 ;; *) echo 2 ;; esac; }
more_of() { case "$1" in 0) echo '"timeout_ms":60000' ;; 1 | fx) echo "${FX}" ;; cr) echo "${CR}" ;; esac; }
# at <0|1|fx|cr> <url> [more]
at() { fetch "$2" "$(level_of "$1")" "$(more_of "$1")${3:+,$3}"; }

# --- crawls with sitemaps ---------------------------------------------------

# maps_of <off|on> <level> <public name> <private name> [name with no address]:
# programs both sites and runs the crawl to its end.
maps_of() {
    local p="/$1/map$2" pub="http://$3:8091" priv="http://$4:8091" index
    index="<sitemap><loc>${priv}${p}/private.xml</loc></sitemap><sitemap><loc>${pub}${p}/pages.xml</loc></sitemap>"
    if [ -n "${5:-}" ]; then index="${index}<sitemap><loc>http://$5:8091${p}/nowhere.xml</loc></sitemap>"; fi
    local ns='xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"'
    public "$(html "${p}/seed")"
    public "$(typed "${p}/index.xml" application/xml "<?xml version=\"1.0\"?><sitemapindex ${ns}>${index}</sitemapindex>")"
    public "$(typed "${p}/pages.xml" application/xml "<?xml version=\"1.0\"?><urlset ${ns}><url><loc>${pub}${p}/page-ok</loc></url><url><loc>${priv}${p}/page-private</loc></url></urlset>")"
    public "$(html "${p}/page-ok")"
    public "$(moved "${p}/moved.xml" "${priv}${p}/after.xml")"
    private "$(typed "${p}/private.xml" application/xml "<?xml version=\"1.0\"?><urlset ${ns}></urlset>")"
    private "$(typed "${p}/after.xml" application/xml "<?xml version=\"1.0\"?><urlset ${ns}></urlset>")"
    job "{\"type\":\"crawl\",\"seeds\":[\"${pub}${p}/seed\"],\"sitemaps\":[\"${pub}${p}/index.xml\",\"${pub}${p}/moved.xml\"],\"max_pages\":10,\"defaults\":{\"level\":$2}}"
    if [ -z "${JOB}" ]; then fail "$1, level $2: the crawl was accepted" "${STATUS} ${BODY}"; return 0; fi
    job_end "${JOB}" 240
    note "$1, level $2: sitemaps $(value '[.crawl.sitemaps[]? | (.url | sub("^http://"; "") | sub(":8091/[a-z]+/map[0-9]"; " ")) + " " + .state] | join(", ")')"
}
state_of() { value "[.crawl.sitemaps[]? | select(.url == \"$1\") | .state] | first // \"not-listed\""; }

# ============================================================================
echo "==> off: the setting as shipped"
equal "off: the setting is off, under the pool" \
    "$(cli config check | jq --raw-output '"\(.config.security.resolve_on_host) \(.egress.mode)"')" "false proxies"

a_name r01.rebind.test "${PUB}"
a_name r02.rebind.test "${PRIV}"
a_name r03.rebind.test "${PUB}"
a_name r04.rebind.test "${PRIV}"
no_name r05.rebind.test
a_name b01.brw.test "${PUB}"
a_name b02.brw.test "${PRIV}"
a_name b03.brw.test "${PUB}"
a_name b04.brw.test "${PRIV}"
private "{\"path\":\"*\",\"body\":\"${TEXT}\"}"

# The crawls first: the site's scout is chosen before anybody read it.
maps_of off 2 b01.brw.test b02.brw.test
equal "off, level 2 crawl, control: a sitemap on a private name, one a sitemap redirects to and a page on it are fetched by the proxy" \
    "$(arrived_private /off/map2/private.xml) $(arrived_private /off/map2/after.xml) $(arrived_private /off/map2/page-private)" "1 1 1"
equal "off, level 2 crawl, control: the public list and page arrived" \
    "$(arrived_public /off/map2/pages.xml) $(arrived_public /off/map2/page-ok)" "1 1"
maps_of off 0 b01.brw.test b02.brw.test
equal "off, level 0 crawl, control: the same three arrive at the private address" \
    "$(arrived_private /off/map0/private.xml) $(arrived_private /off/map0/after.xml) $(arrived_private /off/map0/page-private)" "1 1 1"

public "$(html /off/l0)"
at 0 "$(b b03 /off/l0)"
equal "off, level 0: a public name" "$(said) $(arrived_public /off/l0)" "200 ok 1"

public "$(typed /off/l1 'text/html; charset=utf-8' "${TEXT}<script src=\"/off/a/own.js\"></script><script src=\"$(r r03 /off/a/other.js)\"></script><script src=\"$(r r04 /off/a/priv.js)\"></script>")"
public "$(typed /off/a/own.js text/javascript 'var a;')"
public "$(typed /off/a/other.js text/javascript 'var b;')"
at 1 "$(r r01 /off/l1)"
equal "off, level 1, control: the page and its assets, the private one too, are asked for" \
    "$(said) $(arrived_public /off/a/own.js) $(arrived_public /off/a/other.js) $(arrived_private /off/a/priv.js)" "200 ok 1 1 1"

for one in fx cr; do
    public "$(html "/off/img/${one}" "<img src=\"$(r r03 "/off/img/pub-${one}.png")\"><img src=\"$(r r04 "/off/img/priv-${one}.png")\">")"
    at "${one}" "$(r r01 "/off/img/${one}")"
    equal "off, level 2 ${one}, control: the page's images, the private one too, are asked for" \
        "$(said) $(arrived_public "/off/img/pub-${one}.png") $(arrived_private "/off/img/priv-${one}.png")" "200 ok 1 1"
done
public "$(html /off/l3)"
fetch "$(r r01 /off/l3)" 3 '"timeout_ms":90000'
equal "off, level 3: a public name" "$(said) $(arrived_public /off/l3)" "200 ok 1"

for one in 0 1 fx cr; do
    if [ "${one}" = 0 ]; then start="$(b b03 /off/hop/0)" end="$(b b04 /off/landed/0)"
    else start="$(r r01 "/off/hop/${one}")" end="$(r r02 "/off/landed/${one}")"; fi
    public "$(moved "/off/hop/${one}" "${end}")"
    at "${one}" "${start}"
    equal "off, ${one}: a redirect to a private name is followed by the proxy, which resolves it" \
        "$(said) $(arrived_private "/off/landed/${one}")" "200 ok 1"
done
for one in 0 fx; do
    if [ "${one}" = 0 ]; then start="$(b b04 /off/direct/0)"; else start="$(r r02 "/off/direct/${one}")"; fi
    at "${one}" "${start}"
    equal "off, ${one}: a target with a private address is fetched by the proxy" \
        "$(said) $(arrived_private "/off/direct/${one}")" "200 ok 1"
done
declare -A NOWHERE
for one in fx cr; do
    public "$(moved "/off/nowhere/${one}" "$(r r05 /off/x)")"
    at "${one}" "$(r r01 "/off/nowhere/${one}")" "${ONCE}"
    NOWHERE[${one}]="$(said) $(value '.reason // "-"')"
    note "off, ${one}: a redirect to a name with no address: ${NOWHERE[${one}]}"
    public "$(html "/off/after/${one}")"
    at "${one}" "$(r r01 "/off/after/${one}")"
done

got=''
for one in r01.rebind.test r02.rebind.test r03.rebind.test r04.rebind.test r05.rebind.test b01.brw.test b02.brw.test b03.brw.test b04.brw.test; do
    if [ "$(lookups proxy "${one}")" -ge 1 ]; then got="${got}y"; else got="${got}n"; fi
done
equal "off, control: the DNS server saw the proxies ask for all nine names" "${got}" yyyyyyyyy
OFF_KAGE="$(kage_site_lookups)"
note "off: questions of Kage's for a name of the two sites: ${OFF_KAGE} (judged at the end, once its questions were seen to show)"

# ============================================================================
echo "==> on: security.resolve_on_host"
setting KAGE__SECURITY__RESOLVE_ON_HOST=true
recreate kage
ready 180 3
[ "${HELD}" = true ] || finish
equal "on: the setting is on, under the pool" \
    "$(cli config check | jq --raw-output '"\(.config.security.resolve_on_host) \(.egress.mode)"')" "true proxies"

a_name r11.rebind.test "${PUB}"
a_name r12.rebind.test "${PRIV}"
dns "{\"name\":\"r13.rebind.test\",\"a\":[\"${PUB}\",\"${PRIV}\"]}"
no_name r14.rebind.test
dns '{"name":"r15.rebind.test","a":[],"aaaa":[]}'
dns "{\"name\":\"r16.rebind.test\",\"a\":[\"${PUB}\"],\"aaaa\":[\"::1\"]}"
dns '{"name":"r17.rebind.test","rcode":"SERVFAIL"}'
a_name b11.brw.test "${PUB}"
a_name b12.brw.test "${PRIV}"
no_name b13.brw.test
a_name b14.brw.test "${PUB}"

echo "==> on: sitemaps"
for one in b12 b13; do
    call POST /v1/jobs "{\"type\":\"crawl\",\"seeds\":[\"http://b11.brw.test:8091/on/refused\"],\"sitemaps\":[\"http://${one}.brw.test:8091/on/x.xml\"],\"defaults\":{\"level\":2}}"
    equal "on: a crawl naming a sitemap on ${one}.brw.test (private, no address) is refused with its place" \
        "$(said) $(value 'has("item")')" "422 ssrf_denied true"
done
for level in 2 0; do
    maps_of on "${level}" b11.brw.test b12.brw.test b13.brw.test
    base="http://b11.brw.test:8091/on/map${level}"
    equal "on, level ${level} crawl, control: the public list and page arrived" \
        "$(arrived_public "/on/map${level}/pages.xml") $(arrived_public "/on/map${level}/page-ok")" "1 1"
    equal "on, level ${level} crawl: nothing at the private address (index's file, redirect's end, page of a list)" \
        "$(arrived_private "/on/map${level}/private.xml") $(arrived_private "/on/map${level}/after.xml") $(arrived_private "/on/map${level}/page-private")" "0 0 0"
    equal "on, level ${level} crawl: the states of index, public list, private file, redirect, file with no address" \
        "$(state_of "${base}/index.xml") $(state_of "${base}/pages.xml") $(state_of "http://b12.brw.test:8091/on/map${level}/private.xml") $(state_of "${base}/moved.xml") $(state_of "http://b13.brw.test:8091/on/map${level}/nowhere.xml")" \
        "index read failed failed failed"
done
proxies_never "on, after the crawls" b12.brw.test b13.brw.test

echo "==> on: targets"
public "$(html /on/control)"
at fx "$(r r11 /on/control)"
equal "on, control: a public name is fetched" "$(said) $(arrived_public /on/control)" "200 ok 1"
for one in 0 1 cr; do
    for host in r12 r13 r14 r15 r16 r17; do
        at "${one}" "$(r "${host}" "/on/target/${host}-${one}")"
        equal "on, ${one}: a target on ${host} (private, mixed, NXDOMAIN, empty, with ::1, SERVFAIL) is 422 ssrf_denied" "$(said)" "422 ssrf_denied"
        equal "on, ${one}, ${host}: nothing arrived at either address" \
            "$(arrived_private "/on/target/${host}-${one}") $(arrived_public "/on/target/${host}-${one}")" "0 0"
    done
done
got=''
for host in r12 r13 r14 r15 r16 r17; do
    if [ "$(lookups kage "${host}.rebind.test")" -ge 1 ]; then got="${got}y"; else got="${got}n"; fi
done
equal "on, control: the DNS server saw Kage ask for r12 to r17" "${got}" yyyyyy
proxies_never "on, after the targets" r12.rebind.test r13.rebind.test r14.rebind.test r15.rebind.test r16.rebind.test r17.rebind.test

echo "==> on: redirect hops"
for one in 0 1 fx cr; do
    if [ "${one}" = 0 ]; then start="$(b b14 /on/hop/0)" end="$(b b12 /on/landed/0)"
    else start="$(r r11 "/on/hop/${one}")" end="$(r r12 "/on/landed/${one}")"; fi
    public "$(moved "/on/hop/${one}" "${end}")"
    at "${one}" "${start}"
    equal "on, ${one}: a redirect to a private name is ssrf_denied, not retried" "$(said) $(tries)" "200 ssrf_denied 1"
    equal "on, ${one}: the first page was asked for, the private address got nothing" \
        "$(arrived_public "/on/hop/${one}") $(arrived_private "/on/landed/${one}")" "1 0"
done
for one in 0 1; do
    if [ "${one}" = 0 ]; then start="$(b b14 /on/gone/0)" end="$(b b13 /on/x)"
    else start="$(r r11 "/on/gone/${one}")" end="$(r r14 /on/x)"; fi
    public "$(moved "/on/gone/${one}" "${end}")"
    at "${one}" "${start}"
    equal "on, level ${one}: a redirect to a name with no address is ssrf_denied" \
        "$(said) $(tries) $(arrived_public "/on/gone/${one}")" "200 ssrf_denied 1 1"
done
for one in fx cr; do
    public "$(moved "/on/nowhere/${one}" "$(r r14 /on/x)")"
    at "${one}" "$(r r11 "/on/nowhere/${one}")" "${ONCE}"
    note "on, ${one}: a redirect to a name with no address: $(said) $(value '.reason // "-"') (off: ${NOWHERE[${one}]})"
    equal "on, ${one}: a browser led to a name with no address is no refusal (api runbook; spec 19, F53)" \
        "$(said) $(arrived_public "/on/nowhere/${one}")" "200 provider_error 1"
    public "$(html "/on/after/${one}")"
    at "${one}" "$(r r11 "/on/after/${one}")"
    equal "on, ${one}: the site is still read after it" "$(said)" "200 ok"
done
proxies_never "on, after the hops" r12.rebind.test r14.rebind.test b12.brw.test b13.brw.test

echo "==> on: assets"
public "$(typed /on/l1 'text/html; charset=utf-8' "${TEXT}<script src=\"/on/a/own.js\"></script><script src=\"$(r r12 /on/a/priv.js)\"></script><link rel=\"stylesheet\" href=\"$(r r14 /on/a/gone.css)\"><script src=\"/on/a/moved.js\"></script><script src=\"/on/a/last.js\"></script>")"
public "$(typed /on/a/own.js text/javascript 'var a;')"
public "$(moved /on/a/moved.js "$(r r12 /on/a/after.js)")"
public "$(typed /on/a/last.js text/javascript 'var c;')"
at 1 "$(r r11 /on/l1)"
equal "on, level 1: a refused asset does not fail the page" "$(said)" "200 ok"
equal "on, level 1, control: the public assets, the redirecting one too, were asked for" \
    "$(arrived_public /on/a/own.js) $(arrived_public /on/a/moved.js) $(arrived_public /on/a/last.js)" "1 1 1"
equal "on, level 1: the private address got neither the asset nor the end of the redirect" \
    "$(arrived_private /on/a/priv.js) $(arrived_private /on/a/after.js)" "0 0"
for one in fx cr; do
    public "$(html "/on/img/${one}" "<img src=\"$(r r11 "/on/img/ok-${one}.png")\"><img src=\"$(r r12 "/on/img/priv-${one}.png")\"><img src=\"$(r r14 "/on/img/gone-${one}.png")\">")"
    at "${one}" "$(r r11 "/on/img/${one}")"
    equal "on, level 2 ${one}: a page with refused images is ok, its public image arrived, the private address got nothing" \
        "$(said) $(arrived_public "/on/img/ok-${one}.png") $(arrived_private "/on/img/priv-${one}.png")" "200 ok 1 0"
done
proxies_never "on, after the assets" r12.rebind.test r14.rebind.test

echo "==> on: a name that failed once"
# A target: the http path's own check keeps no failure.
for one in fx 0; do
    if [ "${one}" = fx ]; then
        host=r18.rebind.test
        no_name "${host}"
    else
        host=b15.brw.test
        dns "{\"name\":\"${host}\",\"rcode\":\"SERVFAIL\"}"
    fi
    public "$(html "/on/again/${one}")"
    at "${one}" "http://${host}:8091/on/again/${one}"
    equal "on, ${one}, control: ${host} fails its lookup and is refused" "$(said) $(arrived_public "/on/again/${one}")" "422 ssrf_denied 0"
    a_name "${host}" "${PUB}"
    at "${one}" "http://${host}:8091/on/again/${one}"
    equal "on, ${one}: ${host} works at the next request" "$(said) $(arrived_public "/on/again/${one}")" "200 ok 1"
done
# A hop of a browser: the forwarder keeps an answer 30 s, but no failure.
for one in fx cr; do
    if [ "${one}" = fx ]; then host=r20; else host=r21; fi
    no_name "${host}.rebind.test"
    public "$(moved "/on/later/${one}" "$(r "${host}" "/on/came/${one}")")"
    public "$(html "/on/came/${one}")"
    begun="${SECONDS}"
    at "${one}" "$(r r11 "/on/later/${one}")" "${ONCE}"
    equal "on, ${one}, control: the hop to ${host} with no address does not end ok, after Kage asked for it" \
        "${STATUS} $([ "$(value .outcome)" != ok ] && echo failed) $(arrived_public "/on/came/${one}") $([ "$(lookups kage "${host}.rebind.test")" -ge 1 ] && echo asked)" "200 failed 0 asked"
    a_name "${host}.rebind.test" "${PUB}"
    at "${one}" "$(r r11 "/on/later/${one}")" "${ONCE}"
    took=$((SECONDS - begun))
    equal "on, ${one}: the hop to ${host} works at the next request" "$(said) $(arrived_public "/on/came/${one}")" "200 ok 1"
    if [ "${took}" -lt 30 ]; then pass "on, ${one}: and that was within 30 s of the failed lookup (${took} s)"; else not_met "on, ${one}: both requests took ${took} s, past the 30 s an answer is kept"; fi
done

echo "==> off, judged"
ALL_KAGE="$(kage_site_lookups)"
if [ "$((ALL_KAGE - OFF_KAGE))" -gt 0 ]; then
    equal "off: Kage asked the resolver for no name of a site (its questions do show: $((ALL_KAGE - OFF_KAGE)) with the setting on)" "${OFF_KAGE}" 0
else
    not_met "off: no question of Kage's shows even with the setting on, so none while off says nothing"
fi
if [ "${OFF_KAGE}" != 0 ]; then
    note "names Kage asked for: $(dns_log | jq --compact-output --arg kage "${KAGE_IP}" '[.[] | select(.from == $kage) | .name | select(test("^[a-z0-9]+\\.(rebind|brw)\\.test$"))] | unique')"
fi
finish
