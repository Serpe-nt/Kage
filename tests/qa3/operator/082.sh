#!/usr/bin/env bash
# try: RUST_LOG=debug and LOG_LEVEL=debug through traffic, errors and wrong keys; no secret, proxy address or whole address in a log line
# limit: 35m
#
# Every secret and address is looked for by a value of its own, in every line
# of kage, both sidecars, postgres, migrate and the CLI's stderr. A hit is told
# by the name of the value, the count, the level, the module and the field,
# never by the value or the line as it stands.
#
# Left to tests/e2e/observability.sh: the same audit at `info` (stack secrets,
# tokens, Proxy-Authorization), proxies by id at INFO, no seed in a span.
# Left to operator 054: the list sources' URL at debug.
# Not judged: the bench's own proxies, sites and webhook receiver (they are
# not Kage's), and the traces (no collector here).
# The proxy's host and port may stand in a DEBUG line (proxies.md, spec 20),
# so only lines at INFO and above, or with no level, fail for them.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
trap 'rm -rf "${W}"' EXIT
NO=0
declare -A N=()

# t <what> <must> <yes or empty> <got> [detail]
t() {
    NO=$((NO + 1))
    if [ "$3" = yes ]; then pass "${NO} $1 | must: $2 | got: $4"; else fail "${NO} $1 | must: $2 | got: $4" "${5:-}"; fi
}
# Every value that is looked for, and any other long token, out of a text.
# It is put after `sort | uniq -c`: it goes through a line at a time.
mask() {
    local line n
    while IFS= read -r line; do
        for n in "${!N[@]}"; do
            if [ "${#N[$n]}" -ge 8 ]; then line="${line//"${N[$n]}"/<$n>}"; fi
        done
        printf '%s\n' "${line}"
    done | sed --regexp-extended 's#[A-Za-z0-9_+/=-]{32,}#<long>#g'
}
# shape: of JSON log lines on stdin, "level target fields-that-hold-$1 message".
shape() {
    jq --raw-input --raw-output --arg n "$1" '
        (try fromjson catch null) as $j
        | if ($j | type) != "object" then "no-JSON - - "
          else "\($j.level // "-") \($j.target // "-") "
            + ([$j | paths(type == "string") as $p | select(getpath($p) | contains($n)) | $p | map(tostring) | join(".")] | join(",") | if . == "" then "-" else . end)
            + " " + ($j.fields.message // "" | tostring | gsub("[\r\n]+"; " "))
          end' 2> /dev/null
}
# where <file> <value>: the kinds of lines that hold it, counted.
where() { grep --fixed-strings -- "$2" "${W}/$1.log" | shape "$2" | sort | uniq -c | head -n 6 | mask | cut -c 1-200 | sed "s/^/$1: /"; }
# absent <what> <must> "<files>" <name ...>: none of those values in those logs.
absent() {
    local what="$1" must="$2" files="$3" n f c got='' detail='' tried=0 word
    shift 3
    for n in "$@"; do
        # A user name is a whole word: `provider-a` is no part of `provider-api`.
        word=()
        if [[ "${n}" == proxy-user-* ]]; then word=(--word-regexp); fi
        if [ "${#N[$n]}" -lt 8 ]; then
            skip "${what}: the value ${n} could not be read"
            continue
        fi
        tried=$((tried + 1))
        for f in ${files}; do
            c="$(grep --count "${word[@]}" --fixed-strings -- "${N[$n]}" "${W}/${f}.log")"
            if [ "${c}" -gt 0 ]; then
                got+="${n} in ${c} lines of ${f}; "
                detail+="$(where "${f}" "${N[$n]}")"$'\n'
            fi
        done
    done
    [ "${tried}" -gt 0 ] || return 0
    t "${what}" "${must}" "$([ -z "${got}" ] && echo yes)" "${got:-in no line}" "${detail}"
}
# tell <label>: what the last call came to (the answer's own words, no body).
tell() { note "$1: HTTP ${STATUS} $(value '[.outcome, .code, .reason, .state] | map(select(. != null)) | join(" ")' | head -n 1)"; }
# f <label> <url> <level> [more members]
f() {
    fetch "$2" "$3" "\"timeout_ms\":60000,\"max_retries\":0${4:+,$4}"
    tell "$1"
}
# ok <label>: the last fetch read its page.
ok() { t "$1 reads its page" "outcome ok" "$([ "$(value .outcome)" = ok ] && echo yes)" "HTTP ${STATUS} $(value '.outcome // .code // empty')"; }
FF='"persona":{"engines":["firefox"]}'
CR='"persona":{"engines":["chromium"]}'

up RUST_LOG=debug LOG_LEVEL=debug KAGE__PROXIES__HEALTH__INTERVAL=10s \
    KAGE__PROXIES__FAILURE_THRESHOLD=2 KAGE__PROXIES__BACKOFF_BASE=20s || exit 3

# --- the values that are looked for -----------------------------------------

RUN="$(head --bytes 5 /dev/urandom | od -An -tx1 | tr -d ' \n')"
mark() { N[$1]="zq$2${RUN}"; }
env_of() { docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container "$1")"; }
in_env() { sed --quiet "s/^$2=//p" <<< "$(env_of "$1")" | head -n 1; }

# The stack's own.
N[master-key]="$(in_env kage KAGE__SECRETS__MASTER_KEY)"
N[sidecar-token]="$(in_env kage KAGE__SIDECAR__TOKEN)"
N[database-password]="$(in_env kage KAGE__DATABASE__URL | sed 's#^[a-z]*://[^:]*:\([^@]*\)@.*#\1#')"
N[webhook-secret]="${HOOK_SECRET}"
for p in a b c; do
    N[proxy-user-$p]="provider-$p"
    N[proxy-password-$p]="e2e-only-$p"
    N[proxy-basic-$p]="$(printf '%s' "provider-$p:e2e-only-$p" | base64)"
done
token="$(client)"
N[admin-key-secret]="$(admin | cut -d _ -f 3-)"
N[client-key-secret]="$(cut -d _ -f 3- <<< "${token}")"
# A key that is revoked.
made="$(cli key create --name "t082-${RUN}" --scope fetch --json 2>> "${W}/cli.log")"
revoked="$(jq --raw-output '.token // empty' <<< "${made}")"
revoked_id="$(jq --raw-output '.id // empty' <<< "${made}")"
N[revoked-key-secret]="$(cut -d _ -f 3- <<< "${revoked}")"
# A caller's, and a wrong one's.
mark caller-cookie cookie
mark caller-authorization bearer
mark caller-api-key xapikey
mark url-password urlpw
N[wrong-key-secret]="zqwrong${RUN}AAAAAAAAAAAAAAAAAAAAAAAAAA"
# A site's cookies.
mark site-cookie setcookie
mark refused-cookie badcookie
# Request bodies.
mark post-body postbody
mark bad-request-body badbody
mark typed-text typed
mark flow-selector flowsel
mark hook-wrong-secret hooksecret
# Addresses: a path and a query each.
mark page-path pagepath
mark page-query pageqry
mark redirect-path redirpath
mark redirect-query redirqry
mark refused-hop-path ssrfpath
mark refused-hop-query ssrfqry
mark refused-subresource-path subpath
mark refused-subresource-query subqry
mark direct-refused-path directpath
mark asset-path assetpath
mark asset-query assetqry
mark xhr-path xhrpath
mark error-path errpath
mark hook-path hookpath
mark hook-query hookqry
mark crawl-path crawlpath
mark crawl-query crawlqry
mark flow-path flowpath
mark flow-query flowqry

P="${N[page-path]}" Q="${N[page-query]}" E="${N[error-path]}"

echo "==> 1: the levels are the ones asked for"
got="kage $(in_env kage RUST_LOG), chromium $(in_env browser-chromium LOG_LEVEL), firefox $(in_env browser-firefox LOG_LEVEL)"
t "RUST_LOG and LOG_LEVEL reach the three services" "debug, debug, debug" \
    "$([ "${got}" = "kage debug, chromium debug, firefox debug" ] && echo yes)" "${got}"

# --- A. pages that are read ---------------------------------------------------

html='{"content-type":"text/html; charset=utf-8"}'
cookies="{\"content-type\":\"text/html; charset=utf-8\",\"set-cookie\":[\"sid=${N[site-cookie]}; Path=/\",\"bad=${N[refused-cookie]}; Domain=elsewhere.test\"]}"
words='<h1>A page</h1><p>This page has a few words for its reader, enough to be read as a page and not as an empty one.</p>'
body="<html><head><title>Page</title><link rel='stylesheet' href='/${N[asset-path]}.css?v=${N[asset-query]}'></head><body>${words}<img src='/${N[asset-path]}.png?v=${N[asset-query]}'><img src='/${N[asset-path]}-gone.png?v=${N[asset-query]}'><script>console.log('c ' + document.cookie); fetch('/${N[xhr-path]}?k=${N[asset-query]}'); setTimeout(function () { throw new Error(location.href); }, 50);</script></body></html>"
page "$(jq --compact-output --null-input --arg p "/${P}" --arg b "${body}" --argjson h "${cookies}" '{path: $p, headers: $h, body: $b}')"
page "{\"path\":\"/${N[asset-path]}.css\",\"headers\":{\"content-type\":\"text/css\",\"etag\":\"\\\"a1\\\"\",\"cache-control\":\"max-age=600\"},\"body\":\"h1{color:#222}\"}"
page "{\"path\":\"/${N[asset-path]}.png\",\"headers\":{\"content-type\":\"image/png\"},\"body\":\"\"}"
page "{\"path\":\"/${N[xhr-path]}\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{}\"}"
U="http://page-a.test:8091/${P}?q=${Q}"
headers="\"headers\":{\"Cookie\":\"own=${N[caller-cookie]}\",\"Authorization\":\"Bearer ${N[caller-authorization]}\",\"X-Api-Key\":\"${N[caller-api-key]}\"}"
echo "==> A: pages at every level"
f "level 0 with the caller's credentials" "${U}" 0 "${headers}"
ok "level 0"
f "level 1" "${U}" 1 "${FF}"
ok "level 1"
f "level 1 again" "${U}" 1 "${FF}"
f "level 1 with a caller's cookie" "${U}" 1 "${headers}"
f "level 2, chromium" "${U}" 2 "${CR},\"include\":[\"dom\",\"console\",\"xhr\",\"headers\"]"
ok "level 2"
f "level 3, chromium" "${U}" 3 "${CR},\"include\":[\"dom\",\"console\",\"xhr\",\"headers\",\"screenshot\"]"
ok "level 3, chromium"
f "level 3, firefox" "${U}" 3 "${FF},\"include\":[\"dom\",\"console\",\"xhr\",\"headers\",\"screenshot\"]"
ok "level 3, firefox"
f "level 3, chromium again" "${U}" 3 "${CR}"
page "{\"path\":\"/post-to\",\"headers\":${html},\"body\":\"${words}\"}"
f "a POST at level 0" "http://page-a.test:8091/post-to" 0 "\"method\":\"POST\",\"headers\":{\"Content-Type\":\"text/plain\"},\"body\":\"field=${N[post-body]}\""
ok "a POST"

# --- B. redirects and hops that are refused ---------------------------------

echo "==> B: redirects, and hops the SSRF guard refuses"
R="http://page-c.test:8091/${N[redirect-path]}?t=${N[redirect-query]}"
page "{\"path\":\"/go\",\"status\":302,\"headers\":{\"location\":\"${R}\"},\"body\":\"\"}"
page "{\"path\":\"/go307\",\"status\":307,\"headers\":{\"location\":\"${R}\"},\"body\":\"\"}"
page "{\"path\":\"/gobad\",\"status\":302,\"headers\":{\"location\":\"http://page-c.test:99999999/${N[redirect-path]}?t=${N[redirect-query]}\"},\"body\":\"\"}"
page "{\"path\":\"/${N[redirect-path]}\",\"headers\":${html},\"body\":\"${words}\"}"
f "redirect, level 0 with credentials" "http://page-b.test:8091/go" 0 "${headers}"
ok "a redirect at level 0"
f "redirect, level 1" "http://page-b.test:8091/go" 1 "${FF}"
f "redirect, level 3 chromium" "http://page-b.test:8091/go" 3 "${CR}"
ok "a redirect at level 3, chromium"
f "redirect, level 3 firefox" "http://page-b.test:8091/go" 3 "${FF}"
f "a POST redirected, level 0" "http://page-b.test:8091/go307" 0 "\"method\":\"POST\",\"headers\":{\"Content-Type\":\"text/plain\"},\"body\":\"field=${N[post-body]}\""
f "a Location that is no address" "http://page-b.test:8091/gobad" 0
f "a Location that is no address, level 3" "http://page-b.test:8091/gobad" 3 "${CR}"
hop="${N[refused-hop-path]}?t=${N[refused-hop-query]}"
page "{\"path\":\"/tossrf\",\"status\":302,\"headers\":{\"location\":\"http://127.0.0.1:9/${hop}\"},\"body\":\"\"}"
page "{\"path\":\"/tossrf2\",\"status\":302,\"headers\":{\"location\":\"http://postgres:5432/${hop}\"},\"body\":\"\"}"
page "{\"path\":\"/meta\",\"headers\":${html},\"body\":\"${words}<meta http-equiv='refresh' content='0;url=http://10.1.2.3/${hop}'>\"}"
sub="${N[refused-subresource-path]}?t=${N[refused-subresource-query]}"
inner="<html><body>${words}<img src='http://127.0.0.1:9/${sub}'><iframe src='http://10.1.2.3/${sub}'></iframe><script>fetch('http://192.168.1.1/${sub}').catch(function () {}); try { new WebSocket('ws://127.0.0.1:9/${sub}'); } catch (e) {}</script></body></html>"
page "$(jq --compact-output --null-input --arg b "${inner}" --argjson h "${html}" '{path: "/inner", headers: $h, body: $b}')"
refused=''
for level in 0 1 3; do
    more=''
    if [ "${level}" = 1 ]; then more="${FF}"; fi
    if [ "${level}" = 3 ]; then more="${CR}"; fi
    f "to 127.0.0.1, level ${level}" "http://page-d.test:8091/tossrf" "${level}" "${more}"
    refused+="$(value '[.outcome, .code, .reason] | map(select(. != null)) | join("/")') "
    f "to postgres, level ${level}" "http://page-e.test:8091/tossrf2" "${level}" "${more}"
done
f "to 127.0.0.1, level 3 firefox" "http://page-d.test:8091/tossrf" 3 "${FF}"
for engine in "${CR}" "${FF}"; do
    f "a page that asks for private addresses" "http://page-f.test:8091/inner" 3 "${engine},\"include\":[\"dom\",\"console\",\"xhr\"]"
    f "a page that sends its reader to one" "http://page-f.test:8091/meta" 3 "${engine}"
done
t "the refused hops were met" "ssrf_denied at least once" "$(grep --quiet ssrf <<< "${refused}" && echo yes)" "${refused}"
f "a private address asked for" "http://127.0.0.1:9/${N[direct-refused-path]}" 0
f "a private address asked for, level 3" "http://10.1.2.3/${N[direct-refused-path]}" 3 "${CR}"
f "a password in the address" "http://user:${N[url-password]}@page-a.test:8091/${P}" 0
f "a password in the address, level 3" "http://user:${N[url-password]}@page-a.test:8091/${P}" 3 "${CR}"

# --- C. errors ----------------------------------------------------------------

echo "==> C: sites that fail"
page "{\"path\":\"/${E}-500\",\"status\":500,\"headers\":${html},\"body\":\"<h1>Broken</h1>\"}"
page "{\"path\":\"/${E}-never\",\"never\":true}"
page "{\"path\":\"/${E}-cut\",\"body\":\"<h1>Cut</h1><p>It breaks off before its end.</p>\",\"cut\":12}"
page "{\"path\":\"/${E}-raw\",\"raw\":\"no answer of HTTP\\r\\n\\r\\n\"}"
page "{\"path\":\"/${E}-head\",\"raw\":\"HTTP/1.1 200 OK\\r\\nbad header\\r\\n\\r\\nx\"}"
f "500" "http://page-a.test:8091/${E}-500?q=${Q}" 0
f "404" "http://page-a.test:8091/${E}-404?q=${Q}" 3 "${CR}"
f "never answered" "http://page-b.test:8091/${E}-never?q=${Q}" 0
fetch "http://page-b.test:8091/${E}-never?q=${Q}" 3 "\"timeout_ms\":15000,\"max_retries\":0,${FF}"
tell "never answered, level 3"
f "broken off" "http://page-c.test:8091/${E}-cut?q=${Q}" 0
f "broken off, level 3" "http://page-c.test:8091/${E}-cut?q=${Q}" 3 "${CR}"
f "no HTTP" "http://page-d.test:8091/${E}-raw?q=${Q}" 0
f "a broken header" "http://page-d.test:8091/${E}-head?q=${Q}" 0
f "a name nobody has" "http://nobody-${RUN}.kage.test:8091/${E}?q=${Q}" 0
f "a port the proxies do not relay" "http://page-e.test:81/${E}?q=${Q}" 3 "${CR}"

# --- D. jobs: a batch with a webhook, a crawl, flows ------------------------

echo "==> D: a batch with webhooks, a crawl, two flows"
hook="${HOOKS}/${N[hook-path]}?token=${N[hook-query]}"
for secret in "${HOOK_SECRET}" "${N[hook-wrong-secret]}"; do
    job "{\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/${P}?q=${Q}\",\"http://page-b.test:8091/go\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${hook}\",\"secret\":\"${secret}\"}}"
    [ -z "${JOB}" ] || job_end "${JOB}" 120
done
job "{\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/${P}\"],\"defaults\":{\"level\":0,\"headers\":{\"X-Api-Key\":\"${N[caller-api-key]}\"}}}"
[ -z "${JOB}" ] || job_end "${JOB}" 120

C="${N[crawl-path]}" CQ="${N[crawl-query]}"
link() { printf '<p><a href="/%s/%s?x=%s">The next page, number %s</a></p>' "${C}" "$1" "${CQ}" "$1"; }
page "$(jq --compact-output --null-input --arg p "/${C}/start" --arg b "${words}$(link a)$(link b)<p><a href='http://127.0.0.1:9/${hop}'>inside</a></p>" --argjson h "${html}" '{path: $p, headers: $h, body: $b}')"
page "{\"path\":\"/${C}/a\",\"status\":302,\"headers\":{\"location\":\"${R}\"},\"body\":\"\"}"
page "{\"path\":\"/${C}/b\",\"status\":500,\"headers\":${html},\"body\":\"<h1>Broken</h1>\"}"
job "{\"type\":\"crawl\",\"seeds\":[\"http://page-e.test:8091/${C}/start?x=${CQ}\"],\"max_depth\":1,\"max_pages\":4,\"same_site_only\":false,\"defaults\":{\"level\":2}}"
[ -z "${JOB}" ] || job_end "${JOB}" 240

F="${N[flow-path]}" FQ="${N[flow-query]}"
page "$(jq --compact-output --null-input --arg p "/${F}" --arg b "${words}<form method='post' action='/${F}-done?x=${FQ}'><input name='q'><button>Send</button></form>" --argjson h "${html}" '{path: $p, headers: $h, body: $b}')"
page "{\"path\":\"/${F}-done\",\"headers\":${html},\"body\":\"${words}\"}"
for engine in "${CR}" "${FF}"; do
    job "{\"type\":\"flow\",\"level\":3,\"timeout_ms\":120000,${engine},\"actions\":[{\"action\":\"goto\",\"url\":\"http://page-f.test:8091/${F}?x=${FQ}\"},{\"action\":\"type\",\"selector\":\"input[name=q]\",\"text\":\"${N[typed-text]}\"},{\"action\":\"press\",\"key\":\"Enter\"},{\"action\":\"wait_for\",\"selector\":\"#${N[flow-selector]}\",\"timeout_ms\":3000}]}"
    [ -z "${JOB}" ] || job_end "${JOB}" 200
    note "flow: $(value '.state // empty')"
    job "{\"type\":\"flow\",\"level\":3,\"timeout_ms\":90000,${engine},\"actions\":[{\"action\":\"goto\",\"url\":\"http://page-f.test:8091/${F}?x=${FQ}\"},{\"action\":\"type\",\"selector\":\"#${N[flow-selector]}\",\"text\":\"${N[typed-text]}\",\"timeout_ms\":3000}]}"
    [ -z "${JOB}" ] || job_end "${JOB}" 200
done

echo "==> D: a webhook receiver that is away"
svc stop hooks > /dev/null 2>&1
job "{\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/${P}\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${hook}\",\"secret\":\"${N[hook-wrong-secret]}\"}}"
[ -z "${JOB}" ] || job_end "${JOB}" 120
sleep 12
# The control: the responder's log says what was sent to the sites.
seen="$(pages_seen)"
svc start hooks > /dev/null 2>&1
sleep 8
seen+="$(hooks_seen)"
missing=''
for n in caller-cookie caller-authorization caller-api-key site-cookie post-body typed-text page-query redirect-query asset-path crawl-query flow-query; do
    grep --quiet --fixed-strings -- "${N[$n]}" <<< "${seen}" || missing+="${n} "
done
t "what is looked for was on its way" "the sites saw each value" "$([ -z "${missing}" ] && echo yes)" "not seen: ${missing:-none}"

# --- E. wrong keys and refused requests -------------------------------------

echo "==> E: wrong keys"
W43="${N[wrong-key-secret]}"
wrong="kage_$(cut -d _ -f 2 <<< "${token}")_${W43}"
statuses=''
ask() { statuses+="$(curl --silent --output /dev/null --max-time 20 --write-out '%{http_code}' "$@") "; }
body="{\"url\":\"${U}\",\"level\":0}"
for header in "Authorization: Bearer ${wrong}" "Authorization: Bearer kage_nobody_${W43}" "Authorization: ${wrong}" \
    "Authorization: Basic $(printf 'x:%s' "${wrong}" | base64 --wrap 0)" "X-Api-Key: ${wrong}" \
    "Authorization: Bearer ${token}-${W43}" "Cookie: key=${wrong}"; do
    ask --header "${header}" --header 'Content-Type: application/json' --data-binary "${body}" "$(base)/v1/fetch"
done
ask "$(base)/v1/jobs?api_key=${wrong}"
ask "$(base)/v1/results/${wrong}"
ask --header "Authorization: Bearer ${wrong}" "$(base)/metrics"
t "wrong keys are refused" "401 (404 for a path or query alone is as good)" \
    "$(grep --quiet --extended-regexp '^((401|404) )+$' <<< "${statuses}" && echo yes)" "${statuses}"
cli key revoke "${revoked_id}" > /dev/null 2>> "${W}/cli.log"
call POST /v1/fetch "${body}" "${revoked}"
tell "a revoked key"
t "a revoked key is refused" "401" "$([ "${STATUS}" = 401 ] && echo yes)" "HTTP ${STATUS}"
call GET /v1/admin/pool
tell "the pool with a client's key"
for bad in "{\"url\":\"${U}\",\"level\":0,\"${N[bad-request-body]}\":1}" "{\"url\":\"${U}\",\"level\":\"${N[bad-request-body]}\"}" \
    "{\"url\": \"${N[bad-request-body]}" "{\"url\":\"${N[bad-request-body]}\",\"level\":0}" \
    "{\"url\":\"${U}\",\"level\":0,\"headers\":{\"Proxy-Authorization\":\"Basic ${N[caller-authorization]}\"}}"; do
    call POST /v1/fetch "${bad}"
    tell "a request that is refused"
done
ask --header "Authorization: Bearer ${token}" --header 'Content-Type: text/plain' --data-binary "${N[bad-request-body]}" "$(base)/v1/fetch"

# --- F. what goes wrong inside ----------------------------------------------

echo "==> F: a sidecar dies, one is away, the database is away"
page "{\"path\":\"/${E}-slow\",\"headers\":${html},\"body\":\"${words}\",\"delay_ms\":15000}"
for engine in chromium firefox; do
    before="$(asked "/${E}-slow?q=${Q}")"
    (fetch "http://page-a.test:8091/${E}-slow?q=${Q}" 3 "\"timeout_ms\":60000,\"persona\":{\"engines\":[\"${engine}\"]}"; echo "${STATUS}" > "${W}/slow") &
    under_way() { [ "$(asked "/${E}-slow?q=${Q}")" -gt "${before}" ]; }
    until_true 90 "the page is under way in ${engine}" under_way
    died="$(restarts "browser-${engine}")"
    crash "browser-${engine}"
    wait
    note "a sidecar that died mid-visit (${engine}): HTTP $(cat "${W}/slow")"
    back() { [ "$(restarts "browser-${engine}")" -gt "${died}" ] && healthy "browser-${engine}"; }
    until_true 120 "browser-${engine} is healthy again" back
done
svc stop browser-firefox > /dev/null 2>&1
f "a sidecar that is away" "${U}" 3 "${FF}"
svc start browser-firefox > /dev/null 2>&1
svc stop postgres > /dev/null 2>&1
CALL_LIMIT=30 fetch "${U}" 0
tell "the database is away"
sleep 10
svc start postgres > /dev/null 2>&1
ready 180 1

echo "==> G: the services stop and start with browsers open"
f "before the restart, chromium" "${U}" 3 "${CR}"
f "before the restart, firefox" "${U}" 3 "${FF}"
svc restart browser-chromium browser-firefox > /dev/null 2>&1
svc restart kage > /dev/null 2>&1
ready 240 1

echo "==> H: a proxy that is away, one that refuses Kage's password"
ips() { for p in a b c; do docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{println}}{{end}}' "$(_container "proxy-$p")"; done | grep .; }
addresses="$(ips)"
cmd="$(docker inspect --format '{{json .Config.Cmd}}' "$(_container proxy-b)")"
jq --null-input --argjson c "${cmd}" '{services: {"proxy-b": {command: ($c | map(if . == "e2e-only-b" then "another-password" else . end))}}}' \
    > "$(run_dir)/overlay-99-proxy-b.yaml"
dc up --detach --no-deps --force-recreate --wait proxy-b > /dev/null 2>&1
addresses+=$'\n'"$(ips)"
alerts() { klog kage | grep --count '"alert":'; }
earlier="$(alerts)"
svc stop proxy-c > /dev/null 2>&1
alerted() { [ "$(alerts)" -gt "${earlier}" ]; }
until_true 120 "a new alert is in the log" alerted
for n in 1 2 3 4; do
    f "through a broken pool, level 0" "http://page-a.test:8091/${P}?n=${n}&q=${Q}" 0
done
f "through a broken pool, level 3" "${U}" 3 "${CR}"
for command in "proxy health" "proxy list" "proxy list --sync" "persona list" "config check" "key list --all"; do
    # shellcheck disable=SC2086
    cli ${command} > /dev/null 2>> "${W}/cli.log"
    note "kage ${command}: exit $?"
done
sleep 30

# --- the logs -----------------------------------------------------------------

echo "==> the logs"
for service in kage browser-chromium browser-firefox postgres migrate; do
    # Without what compose itself says of the project.
    klog "${service}" | grep --invert-match --extended-regexp '^(time="[^"]*" level=|WARN\[)' > "${W}/${service#browser-}.log"
done
ALL="kage chromium firefox postgres migrate cli"
levels() { jq --raw-input --raw-output '(try fromjson catch null) | objects | .level // "-"' "${W}/$1.log" | sort | uniq -c | tr -s ' ' | tr '\n' ' '; }
for s in kage chromium firefox; do
    note "${s}: $(wc -l < "${W}/${s}.log") lines: $(levels "${s}")"
done
debugs="$(grep --count '"level":"DEBUG"' "${W}/kage.log")"
t "the logs that are searched are those of the run" "DEBUG lines of kage, lines of both sidecars" \
    "$([ "${debugs}" -gt 0 ] && grep --quiet '"level":"INFO"' "${W}/chromium.log" && grep --quiet '"level":"INFO"' "${W}/firefox.log" && grep --quiet page-a.test "${W}/kage.log" && echo yes)" \
    "kage ${debugs} DEBUG lines; chromium $(wc -l < "${W}/chromium.log"), firefox $(wc -l < "${W}/firefox.log") lines"

echo "==> 2: the shape of the lines"
for s in kage chromium firefox; do
    jq --raw-input --raw-output '. as $line | (try fromjson catch null) as $j
        | select($line != "" and ((($j | type) == "object" and $j.timestamp and $j.level and $j.fields.message) | not)) | $line' \
        "${W}/${s}.log" > "${W}/odd" 2> /dev/null
    n="$(wc -l < "${W}/odd")"
    t "every line of ${s} is JSON with timestamp, level and fields.message" "0 other lines" "$([ "${n}" = 0 ] && echo yes)" "${n}" \
        "$(mask < "${W}/odd" | cut -c 1-200 | head -n 5)"
done

echo "==> 3: secrets"
absent "no line holds the master key, the sidecar token or the database password" "in no line" "${ALL}" master-key sidecar-token database-password
absent "no line holds the webhook secret" "in no line" "${ALL}" webhook-secret hook-wrong-secret
absent "no line holds a proxy's user, password or header" "in no line" "${ALL}" \
    proxy-user-a proxy-user-b proxy-user-c proxy-password-a proxy-password-b proxy-password-c proxy-basic-a proxy-basic-b proxy-basic-c
absent "no line holds an API key's secret" "in no line" "${ALL}" admin-key-secret client-key-secret revoked-key-secret
echo "==> 4: a caller's and a site's"
absent "no line holds a wrongly sent key" "in no line" "${ALL}" wrong-key-secret
absent "no line holds a caller's Cookie or Authorization" "in no line" "${ALL}" caller-cookie caller-authorization
absent "no line holds a caller's X-Api-Key or an address's password" "in no line" "${ALL}" caller-api-key url-password
absent "no line holds a cookie a site set" "in no line" "${ALL}" site-cookie refused-cookie
echo "==> 5: request bodies"
absent "no line holds a fetch's or a refused request's body" "in no line" "${ALL}" post-body bad-request-body
absent "no line holds what a flow types" "in no line" "${ALL}" typed-text
absent "no line holds a flow step's selector" "in no line" "${ALL}" flow-selector

# patterns <what> <regex> <files>
patterns() {
    local f c got='' detail=''
    for f in $3; do
        c="$(grep --count --ignore-case --extended-regexp -- "$2" "${W}/${f}.log")"
        if [ "${c}" -gt 0 ]; then
            got+="${c} lines of ${f}; "
            detail+="$(grep --ignore-case --extended-regexp -- "$2" "${W}/${f}.log" | shape zq-none | sort | uniq -c | head -n 5 | mask | cut -c 1-200 | sed "s/^/${f}: /")"$'\n'
        fi
    done
    t "$1" "in no line" "$([ -z "${got}" ] && echo yes)" "${got:-in no line}" "${detail}"
}
patterns "no line has a key's token, a bearer token or Proxy-Authorization with a value" \
    'kage_[0-9a-f-]{36}_[A-Za-z0-9_-]{43}|Bearer +[A-Za-z0-9._-]{16,}|Proxy-Authorization[^,}]{0,8}(Basic|Bearer) ' "${ALL}"
patterns "no line has an address with a user and password in it" '[a-z]+://[^/" @]*:[^/" @]+@[A-Za-z0-9[]' "${ALL}"
patterns "no field named like a secret has a value in the clear" \
    '"(password|secret|token|authorization|cookie|api_key|master_key)":"([^["]|\[[^r])' "kage chromium firefox cli"

echo "==> 6: the proxies' addresses at INFO and above"
printf '%s\n' proxy-a proxy-b proxy-c > "${W}/proxies"
sort --unique <<< "${addresses}" >> "${W}/proxies"
for f in kage chromium firefox migrate cli; do
    # Of the CLI's stderr the log lines only: an error it prints is none.
    lines="${W}/${f}.log"
    if [ "${f}" = cli ]; then grep '^{' "${W}/cli.log" > "${W}/cli.json"; lines="${W}/cli.json"; fi
    grep --word-regexp --fixed-strings --file "${W}/proxies" "${lines}" > "${W}/named"
    grep --invert-match --extended-regexp '"level":"(DEBUG|TRACE)"' "${W}/named" > "${W}/loud"
    n="$(wc -l < "${W}/loud")"
    detail=''
    while IFS= read -r address; do
        detail+="$(grep --word-regexp --fixed-strings -- "${address}" "${W}/loud" | shape "${address}" | sort | uniq -c | head -n 3 | mask | cut -c 1-240)"$'\n'
    done < "${W}/proxies"
    note "${f}: $(($(wc -l < "${W}/named") - n)) DEBUG lines name a proxy's address (the documents allow it)"
    t "no line of ${f} at INFO or above names a proxy's host or address" "0 lines" "$([ "${n}" = 0 ] && echo yes)" "${n}" "$(grep . <<< "${detail}" | head -n 12)"
done

echo "==> 7 to 10: whole addresses"
absent "a redirect's target is named by its origin only (server)" "no path, no query" "kage cli" redirect-path redirect-query
absent "a hop the SSRF guard refuses is named by its origin only (server)" "no path, no query" "kage cli" \
    refused-hop-path refused-hop-query refused-subresource-path refused-subresource-query
for s in chromium firefox; do
    re='(https?|wss?)://[^/"[:space:]?#\\]+[/?#]'
    n="$(grep --count --ignore-case --extended-regexp -- "${re}" "${W}/${s}.log")"
    t "every address in a line of the ${s} sidecar is an origin" "0 lines with more" "$([ "${n}" = 0 ] && echo yes)" "${n}" \
        "$(grep --ignore-case --extended-regexp -- "${re}" "${W}/${s}.log" | shape '://' | sort | uniq -c | head -n 8 | mask | cut -c 1-200)"
done
absent "no sidecar line holds a path or query that was asked for" "in no line" "chromium firefox" \
    page-path page-query redirect-path redirect-query refused-hop-path refused-hop-query refused-subresource-path \
    refused-subresource-query direct-refused-path xhr-path error-path crawl-path crawl-query flow-path flow-query
absent "an asset's address is never logged" "in no line" "${ALL}" asset-path asset-query
absent "no line of the server holds a page's path or query" "in no line" "kage cli" page-path page-query xhr-path
absent "no line of the server holds a failing request's path" "in no line" "kage cli" error-path direct-refused-path
absent "no line of the server holds a webhook's path or query" "in no line" "kage cli" hook-path hook-query
absent "no line of the server holds a crawl's or a flow's path or query" "in no line" "kage cli" crawl-path crawl-query flow-path flow-query
absent "no line of postgres holds a path or query" "in no line" "postgres migrate" \
    page-path redirect-path refused-hop-path error-path hook-path crawl-path flow-path
note "lines of kage with an address that has a path, by level and module (internal services too):"
grep --ignore-case --extended-regexp -- '(https?|wss?)://[^/"[:space:]?#\\]+[/?#]' "${W}/kage.log" | shape '://' | sort | uniq -c | sort -rn | head -n 12 | mask | cut -c 1-200
finish
