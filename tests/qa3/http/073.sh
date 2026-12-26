#!/usr/bin/env bash
# try: every kind of request Kage makes, watched on the kage container's own network: sites see proxies only, Kage connects to no site and looks none up
# needs: apt:tcpdump
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

# http.fetch_subresources is shipped off; on here, so that level 1 asks for assets too.
up KAGE__HTTP__FETCH_SUBRESOURCES=true || exit 3

# --- the sites --------------------------------------------------------------
# Each kind has sites of its own: an address that was a site's plain exit or
# scout never reads it, and there are three personas.
A=http://page-a.test:8091 B=http://page-b.test:8091 C=http://page-c.test:8091
D=http://page-d.test:8091 E=http://page-e.test:8091 F=http://page-f.test:8091
O=http://other.qa.test:8091
WORDS='<p>A page with some words on it, enough of them to be read as a page and not as an empty one.</p>'

# prog <host> <path> <body> [status] [headers json]
prog() {
    local headers="${5:-}"
    [ -n "${headers}" ] || headers='{"content-type":"text/html; charset=utf-8"}'
    page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --arg body "$3" --argjson status "${4:-200}" \
        --argjson headers "${headers}" '{host: $host, path: $path, body: $body, status: $status, headers: $headers}')" || exit 3
}
moved() { prog "$1" "$2" '' 302 "{\"location\":\"$3\"}"; }
html() { echo "<!doctype html><html><head><title>$1</title>${3:-}</head><body><h1>$1</h1>${WORDS}${2:-}</body></html>"; }

# level 0: a redirect to another site
moved page-a.test /r0 "${B}/landed0"
prog page-b.test /landed0 "$(html Landed0)"
# levels 1 to 3: a redirect to another site, assets of the site and a script of a third
for l in 1 2 3; do
    moved page-c.test "/r${l}" "${D}/landed${l}"
    prog page-d.test "/landed${l}" "$(html "Landed${l}" "<script src=\"${E}/third${l}.js\"></script>" "<link rel=\"stylesheet\" href=\"/own${l}.css\"><script src=\"/own${l}.js\"></script>")"
    prog page-d.test "/own${l}.css" 'h1{color:#222}' 200 '{"content-type":"text/css"}'
    prog page-d.test "/own${l}.js" 'window.own=1;' 200 '{"content-type":"application/javascript"}'
    prog page-e.test "/third${l}.js" 'window.third=1;' 200 '{"content-type":"application/javascript"}'
done
# a preflight: of the http path (level 1) and of a page's script (levels 2 and 3)
CORS='{"content-type":"application/json","access-control-allow-origin":"*","access-control-allow-headers":"x-requested-with, x-try"}'
prog page-f.test /api1 '{"ok":true}' 200 "${CORS}"
for l in 2 3; do
    prog page-f.test "/api${l}" '{"ok":true}' 200 "${CORS}"
    prog page-c.test "/pre${l}" "$(html "Pre${l}" "<script>fetch('${F}/api${l}', {headers: {'X-Try': '1'}});</script>")"
done
# crawls with sitemaps: an index, a file of it that moved to another site
sitemaps() { # <host> <base> <the other site's base> <tag>
    prog "$1" /sitemap.xml "<?xml version=\"1.0\"?><sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><sitemap><loc>$2/sm-moved.xml</loc></sitemap></sitemapindex>" 200 '{"content-type":"application/xml"}'
    moved "$1" /sm-moved.xml "$3/sm-$4.xml"
    local host="${3#http://}"
    prog "${host%:*}" "/sm-$4.xml" "<?xml version=\"1.0\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>$2/crawl/two</loc></url></urlset>" 200 '{"content-type":"application/xml"}'
    prog "$1" /crawl/ "$(html Index '<a href="/crawl/one">the first article of this site</a>')"
    prog "$1" /crawl/one "$(html One)"
    prog "$1" /crawl/two "$(html Two)"
}
sitemaps page-a.test "${A}" "${B}" a
sitemaps other.qa.test "${O}" "${E}" o
# a flow that clicks its way to another site
prog page-c.test /flow "$(html Flow "<p><a id=\"next\" href=\"${D}/flow-landed\">on to the next site</a></p>")"
prog page-d.test /flow-landed "$(html Arrived '<p id="arrived">arrived</p>')"

# warm-up sites: they only take the connection, say from where, and close it
cat > "${OUT}/tcp.mjs" <<'JS'
import net from 'node:net';
net.createServer((socket) => {
  console.log(JSON.stringify({ from: (socket.remoteAddress ?? '').replace(/^::ffff:/, '') }));
  socket.on('error', () => {});
  socket.destroy();
}).listen(443, '0.0.0.0', () => console.log('listening'));
JS
for s in d e f; do serve "try-${s}.test" "${OUT}/tcp.mjs" || exit 3; done
warm_log() { for s in d e f; do served "try-${s}.test"; done | { grep '^{' || true; } | jq --slurp --compact-output .; }

# --- who has which address -------------------------------------------------

ips() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")"; }
declare -A NAME_AT
for s in kage postgres browser-chromium browser-firefox proxy-a proxy-b proxy-c hooks world responder fixture; do
    for ip in $(ips "${s}"); do NAME_AT[${ip}]="${s}"; done
done
PROXY_IPS="$(for s in proxy-a proxy-b proxy-c; do ips "${s}"; done | tr ' ' '\n' | jq --raw-input . | jq --slurp --compact-output 'map(select(. != ""))')"
must equal "control: the three proxies have an address each" "$(jq length <<< "${PROXY_IPS}")" 3

# --- the watch on kage's network --------------------------------------------

CAPTURES=()
# capture <name> <tcpdump arguments>: in kage's network namespace. Through a
# pipe, so that no profile of tcpdump's stands in the way of the file.
capture() {
    local name="$1"
    shift
    sudo bash -c 'echo $$ > "$0"; exec nsenter --target "$1" --net tcpdump -Z root -i any -nn -l "${@:2}"' \
        "${OUT}/${name}.pid" "${KPID}" "$@" 2>&1 < /dev/null | cat > "${OUT}/${name}.txt" &
    CAPTURES+=("${name}")
}
listening() { grep --quiet 'listening on' "${OUT}/$1.txt"; }
watch() { # <round>
    KPID="$(_pid kage)"
    capture "syn-$1" -Q out 'tcp[tcpflags] & (tcp-syn|tcp-ack) == tcp-syn'
    capture "dns-$1" -T domain 'udp and host 127.0.0.11'
    capture "udp-$1" -Q out 'udp and not host 127.0.0.11'
    for one in syn dns udp; do must until_true 30 "control: the capture ${one}-$1 listens" listening "${one}-$1"; done
}
unwatch() {
    local name
    sleep 2 # the last packets to the file
    for name in "${CAPTURES[@]}"; do
        if [ -s "${OUT}/${name}.pid" ]; then sudo kill -INT "$(cat "${OUT}/${name}.pid")" 2> /dev/null; fi
    done
    CAPTURES=()
    wait 2> /dev/null
}
trap 'unwatch' EXIT
watch 1

# --- what is asked of the sites' logs ---------------------------------------

# n <host> <path> [method]: how often the responder was asked.
n() {
    pages_seen | jq --arg h "$1" --arg p "$2" --arg m "${3:-GET}" '[.[] | select(.host == $h and .url == $p and .method == $m)] | length'
}
# came <what> <host> <path> [method]: that kind of request did arrive.
came() {
    if _arrived "${@:2}"; then pass "$1"; return; fi
    local end=$((SECONDS + 20))
    while [ "${SECONDS}" -lt "${end}" ]; do sleep 1; if _arrived "${@:2}"; then pass "$1"; return; fi; done
    fail "$1" "no ${3:-GET} $2 on $1 within 20 s"
}
_arrived() { [ "$(n "$@")" -ge 1 ]; }

# --- fetches at every level, redirects, subresources ------------------------

fetch "${A}/r0" 0
check "level 0: a fetch that is redirected to another site" '.outcome == "ok" and (.raw_body | contains("Landed0"))'
came "level 0: the first site was asked" page-a.test /r0
came "level 0: the other site was asked" page-b.test /landed0

fetch "${C}/r1" 1 '"persona":{"engines":["firefox"]},"timeout_ms":60000'
check "level 1: a fetch that is redirected to another site" '.outcome == "ok" and (.raw_body | contains("Landed1"))'
came "level 1: the other site was asked" page-d.test /landed1
came "level 1: the stylesheet of the page's site was asked for" page-d.test /own1.css
came "level 1: the script of the page's site was asked for" page-d.test /own1.js
equal "level 1: the script of a third site was not asked for" "$(n page-e.test /third1.js)" 0

for l in 2 3; do
    fetch "${C}/r${l}" "${l}" '"timeout_ms":90000'
    check "level ${l}: a fetch that is redirected to another site" '.outcome == "ok"'
    came "level ${l}: the other site was asked" page-d.test "/landed${l}"
    came "level ${l}: the script of a third site was asked for" page-e.test "/third${l}.js"
done

# --- preflights -------------------------------------------------------------

fetch "${F}/api1" 1 "\"request_kind\":\"xhr\",\"headers\":{\"Referer\":\"${C}/page\",\"X-Requested-With\":\"XMLHttpRequest\"},\"persona\":{\"engines\":[\"firefox\"]}"
check "level 1: a request that needs a preflight" '.outcome == "ok"'
came "level 1: the preflight reached the site" page-f.test /api1 OPTIONS
for l in 2 3; do
    fetch "${C}/pre${l}" "${l}" '"timeout_ms":90000,"wait":{"until":"network_idle","extra_ms":1000}'
    check "level ${l}: a page whose script asks another site" '.outcome == "ok"'
    came "level ${l}: its preflight reached that site" page-f.test "/api${l}" OPTIONS
    came "level ${l}: and then the request" page-f.test "/api${l}"
done

# --- a batch with a webhook -------------------------------------------------

job "{\"type\":\"batch\",\"urls\":[\"${A}/r0\",\"${B}/landed0\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}}"
must expect 201 "the batch is accepted"
job_end "${JOB}" 240
check "the batch succeeded" '.state == "succeeded"'
hooked() { [ "$(hooks_seen | jq 'length')" -ge 1 ]; }
must until_true 60 "control: the webhook arrived" hooked
HOOK_FROM="$(hooks_seen | jq --raw-output '.[0].from')"
equal "control: the webhook came straight from kage (a listed way out)" "${NAME_AT[${HOOK_FROM}]:-unknown}" kage

# --- crawls with sitemaps ---------------------------------------------------

for one in "0 ${A} page-a.test page-b.test a" "3 ${O} other.qa.test page-e.test o"; do
    read -r level base host other tag <<< "${one}"
    job "{\"type\":\"crawl\",\"seeds\":[\"${base}/crawl/\"],\"use_sitemaps\":true,\"max_pages\":4,\"max_depth\":2,\"defaults\":{\"level\":${level}}}"
    expect 201 "level ${level}: the crawl with sitemaps is accepted"
    if [ "${STATUS}" = 201 ]; then
        job_end "${JOB}" 420
        check "level ${level}: the crawl ended well" '.state == "succeeded" or .state == "partial"'
        note "level ${level}: $(value '.crawl.sitemaps // [] | map(.state + " " + .url) | join("; ")')"
    fi
    came "level ${level}: the sitemap was asked for" "${host}" /sitemap.xml
    came "level ${level}: the file that moved was asked for" "${host}" /sm-moved.xml
    came "level ${level}: and where it moved to, on another site" "${other}" "/sm-${tag}.xml"
    came "level ${level}: a page of the crawl was asked for" "${host}" /crawl/
done

# --- a flow -----------------------------------------------------------------

job "{\"type\":\"flow\",\"level\":3,\"actions\":[{\"action\":\"goto\",\"url\":\"${C}/flow\"},{\"action\":\"click\",\"selector\":\"#next\"},{\"action\":\"wait_for\",\"selector\":\"#arrived\"}]}"
must expect 201 "the flow is accepted"
job_end "${JOB}" 300
check "the flow succeeded" '.state == "succeeded"'
came "the flow's click reached the other site" page-d.test /flow-landed

# --- the command line, which has a forwarder of its own ----------------------

before0="$(n page-a.test /crawl/one)"
cli fetch "${A}/crawl/one" --level 0 --retries 0 --json > "${OUT}/cli-0.log" 2>&1
note "kage fetch at level 0: exit $?"
equal "kage fetch at level 0: the site was asked" "$([ "$(n page-a.test /crawl/one)" -gt "${before0}" ] && echo yes)" yes
prog page-c.test /by-cli "$(html ByCli)"
cli fetch "${C}/by-cli" --level 3 --timeout 90s --retries 0 --json > "${OUT}/cli-3.log" 2>&1
note "kage fetch at level 3: exit $?; $(tail -n 3 "${OUT}/cli-3.log" | head -c 300)"
came "kage fetch at level 3: the site was asked" page-c.test /by-cli

# --- health probes and self-tests --------------------------------------------

call GET /v1/admin/proxies '' "$(admin)"
mapfile -t PROXY_IDS < <(value '.proxies[].id')
equal "control: the pool has three proxies" "${#PROXY_IDS[@]}" 3
for id in "${PROXY_IDS[@]}"; do
    call POST "/v1/admin/proxies/${id}/health" '' "$(admin)"
    expect 200 "a health probe asked for by hand"
done

probed() { site_seen | jq '[.[] | select(.path | startswith("/probe"))] | length'; }
for engine in firefox chromium; do
    call GET /v1/admin/personas '' "$(admin)"
    persona="$(value "[.personas[] | select(.retired_at == null and .engine == \"${engine}\")][0].id // empty")"
    if [ -z "${persona}" ]; then not_met "no ${engine} persona to test"; continue; fi
    before="$(probed)"
    CALL_LIMIT=200 call POST "/v1/admin/personas/${persona}/selftest" '{}' "$(admin)"
    expect 200 "the self-test of a ${engine} persona"
    equal "the self-test of a ${engine} persona read the operator's page" "$([ "$(probed)" -gt "${before}" ] && echo yes)" yes
done
before="$(probed)"
cli selftest browser --proxy "${PROXY_IDS[0]}" --engine chromium --json > "${OUT}/standin.log" 2>&1
note "kage selftest browser --proxy: exit $?"
equal "the stand-in self-test of a proxy read the operator's page" "$([ "$(probed)" -gt "${before}" ] && echo yes)" yes

equal "control: kage is the same process the capture watched" "$(_pid kage)" "${KPID}"
unwatch

# --- warm-up visits ----------------------------------------------------------

setting KAGE_PERSONAS_WARMUP=true \
    'KAGE__PERSONAS__WARMUP__SITES=[{url="https://try-d.test/"},{url="https://try-e.test/"},{url="https://try-f.test/"}]' \
    'KAGE__PERSONAS__WARMUP__VISITS={min=4,max=4}' KAGE__PERSONAS__WARMUP__MIN_VISITS=1 KAGE__PERSONAS__WARMUP__MAX_WAIT=1s \
    'KAGE__PERSONAS__WARMUP__FIRST_VISIT_AFTER={min="1s",max="2s"}' 'KAGE__PERSONAS__WARMUP__GAP={median="20s",p95="25s"}' \
    'KAGE__PERSONAS__WARMUP__ACTIVE_HOURS={from="00:00",until="23:59"}' KAGE__PERSONAS__SWEEP_INTERVAL=5s
recreate kage > "${OUT}/recreate.log" 2>&1
up_again() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
must until_true 180 "control: kage serves again, with warm-up on" up_again
for ip in $(ips kage); do NAME_AT[${ip}]=kage; done
watch 2
before="$(warm_log | jq length)"
call GET /v1/admin/personas '' "$(admin)"
persona="$(value '[.personas[] | select(.retired_at == null)][0].id')"
call POST "/v1/admin/personas/${persona}/regenerate" '' "$(admin)"
expect 200 "a new persona, which has to warm up"
warmed_more() { [ "$(warm_log | jq length)" -gt "${before}" ]; }
must until_true 180 "control: a warm-up visit reached a site while kage was watched" warmed_more
sleep 45 # the rest of the new persona's visits, 20 s apart

# --- the verdicts -----------------------------------------------------------

# only_proxies <what> <json array with .from>
only_proxies() {
    local count strangers="" from
    count="$(jq length <<< "$2")"
    if [ "${count:-0}" -lt 1 ]; then not_met "$1: saw no request"; return; fi
    for from in $(jq --raw-output --argjson p "${PROXY_IPS}" '[.[] | .from | sub("^::ffff:"; "") | select(. as $f | $p | index($f) | not)] | unique | .[]' <<< "$2"); do
        strangers="${strangers} ${from}(${NAME_AT[${from}]:-unknown})"
    done
    equal "$1: all ${count} requests came from a proxy" "${strangers}" ""
}
only_proxies "the programmable sites" "$(pages_seen)"
only_proxies "the fixture site (self-test pages)" "$(site_seen)"
only_proxies "the warm-up sites" "$(warm_log)"
note "by site and proxy: $(pages_seen | jq --compact-output 'group_by(.host) | map({(.[0].host): (map(.from | sub("^::ffff:"; "")) | group_by(.) | map({(.[0]): length}) | add)}) | add')"

sleep 2
syns() { cat "${OUT}"/syn-*.txt | sed --quiet --regexp-extended 's/.* > ([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)\.([0-9]+): Flags \[S\].*/\1 \2/p' | sort | uniq -c; }
STRAY="" SEEN=""
while read -r count ip port; do
    [ -n "${ip}" ] || continue
    who="${NAME_AT[${ip}]:-unknown}"
    case "${ip}" in 127.*) who=loopback ;; esac
    SEEN="${SEEN}${who}:${port}x${count} "
    case "${who}:${port}" in
    proxy-a:3128 | proxy-b:3128 | proxy-c:3128 | postgres:5432 | browser-chromium:* | browser-firefox:* | hooks:8090 | world:8089 | loopback:* | kage:*) ;;
    *) STRAY="${STRAY}${who}(${ip}):${port}x${count} " ;;
    esac
done <<< "$(syns)"
note "connections kage opened: ${SEEN}"
equal "control: the capture saw kage connect to a proxy" "$(grep --count 'proxy-[abc]:3128' <<< "${SEEN}")" 1
equal "control: the capture saw kage connect to the webhook receiver" "$(grep --count 'hooks:8090' <<< "${SEEN}")" 1
equal "kage opened no connection outside the proxies, its own services and the closed list" "${STRAY}" ""

NAMES="$(cat "${OUT}"/dns-*.txt | sed --quiet --regexp-extended 's/.* [A-Za-z0-9]+\? ([^ ]+)\. .*/\1/p' | sort -u)"
note "names kage asked for: $(tr '\n' ' ' <<< "${NAMES}")"
equal "control: the capture saw the lookup of the webhook receiver" "$(grep --count --line-regexp 'hooks.kage.test' <<< "${NAMES}")" 1
equal "kage looked up no name but its services', the proxies' and the closed list's" \
    "$({ grep --invert-match --line-regexp --extended-regexp 'proxy-[abc]|postgres|browser-chromium|browser-firefox|hooks\.kage\.test|world|kage|localhost' <<< "${NAMES}" || true; } | tr '\n' ' ' | sed 's/ *$//')" ""
equal "kage sent no other datagram" "$(cat "${OUT}"/udp-*.txt | { grep --extended-regexp ' IP6? .* > ' || true; } | head -n 5)" ""

# The watch can fail: a connection made on purpose from kage's network, past
# the proxies, is seen by the site and by the capture.
responder_ip="$(ips responder)"
responder_ip="${responder_ip%% *}"
sudo nsenter --target "${KPID}" --net curl --silent --max-time 10 --header 'Host: page-a.test:8091' "http://${responder_ip}:8091/canary" > /dev/null
canary_from="$(pages_seen | jq --raw-output '[.[] | select(.url == "/canary")][0].from // empty | sub("^::ffff:"; "")')"
equal "control: the site tells a request past the proxies by its address" "${NAME_AT[${canary_from:-none}]:-unknown}" kage
canary_seen() { grep --quiet --fixed-strings "> ${responder_ip}.8091: Flags [S]" "${OUT}/syn-2.txt"; }
until_true 15 "control: the capture sees a connection past the proxies" canary_seen
[ "${HELD}" = false ] || pass "control: the capture sees a connection past the proxies"
finish
