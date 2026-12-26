#!/usr/bin/env bash
# try: the operator chooses Webshare (a mock of its API): the key, the pool, a persona each, config check
# limit: 35m
#
# The documents' way is one line, KAGE_WEBSHARE_API_KEY, and `proxies.provider`
# left at `auto` (first-start.md §2, proxies.md "Webshare").
#
# Where this differs from the documents, and why:
#  - the key is a shell variable of the compose call, not a line of deploy/.env
#    (the bench's env exports the name empty, which would win over the file);
#  - the stack is the closed world's: a declared list of three proxies is set
#    beside the key all along (so `auto` has to prefer Webshare), the echo and
#    geo lookups are the world's, the personas' warm-up is off;
#  - Webshare is a mock (tests/qa/infra/pool/webshare.mjs, made here to check
#    the key and to list one proxy more on request) in kage's own network
#    namespace: plain http to loopback is the only unencrypted webshare.base_url;
#  - sync_interval 15s, health.interval 20s, health.geo_interval 1m, so that
#    two geo lookups come within the try.
# With the key alone and no stand-in, the pool cannot be synced here: that world
# goes as far as it goes, with Webshare's names resolving to loopback.
# Left to the tests that show it already (crates/kage-proxy/tests/pool.rs,
# crates/kage/tests/proxy_cli.rs): paging, the replacement and its budget, a
# swap by the provider, the alerts on the account's other settings.
set -uo pipefail
source "${QA3}/lib.sh"

RIGHT="ws053$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
WRONG="ws053typo$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
TMPD="$(mktemp --directory /tmp/qa3-053.XXXXXX)"
chmod 755 "${TMPD}"
trap 'rm -rf "${TMPD}"' EXIT
NO=0

# chk <what> <must> <got> <yes|...>: one line; a key never gets into it.
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $3" | sed "s/${RIGHT}/<the key>/g; s/${WRONG}/<the wrong key>/g" | tr '\n' ' ' | head -c 900)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <what> <wanted> <got>
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }
# has <what> <text> <in>: the text is in there.
has() { chk "$1" "\"$2\"" "$(tail -c 500 <<< "$3")" "$(grep -qF -- "$2" <<< "$3" && echo yes)"; }
# keyless <what> <text>: neither key is anywhere in it. Only the count is said.
keyless() {
    local n
    n="$(grep -cF -e "${RIGHT}" -e "${WRONG}" <<< "$2")"
    chk "the key is not in $1" "0 lines with it" "${n} lines, of $(wc -c <<< "$2") bytes" \
        "$([ "${n}" = 0 ] && echo yes)"
}
# within <seconds> <command ...>: until it succeeds; 1 when it never does.
within() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 2
    done
}
log_says() { klog kage | grep -qiF -- "$1"; }
ip_of() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")" | awk '{print $1}'; }
personas_json() { cli persona list --json 2> /dev/null; }
personas_ready() { [ "$(personas_json | jq '[.personas[] | select(.ready)] | length')" = "$1" ]; }
events() { sql "SELECT count(*) FROM health_events WHERE kind = '$1'"; }
events_at_least() { [ "$(events "$1")" -ge "$2" ]; }
# mock <path>: asks the mock of Webshare, which listens on kage's loopback.
mock() { dc exec -T webshare node -e "fetch('http://127.0.0.1:9480$1').then((r) => r.text()).then((t) => console.log(t))"; }

# --- 1. what the key alone says, without a network or a world ---------------

report="$( (export KAGE__WEBSHARE__API_KEY="${RIGHT}"; kage_alone config check) 2> "${TMPD}/err")"
rc=$?
is "config check with the key set (a declared list beside it)" 0 "${rc}"
[ "${rc}" -eq 0 ] || note "$(tail -c 600 "${TMPD}/err" | sed "s/${RIGHT}/<the key>/g")"
is "the provider it names" webshare "$(value .proxies.provider "${report}")"
is "proxies.provider in the config stays" auto "$(value .config.proxies.provider "${report}")"
is "what the provider can do" "true true true true https://ipv4.webshare.io/" \
    "$(value '.proxies.capabilities | "\(.replacement) \(.replaced_log) \(.account) \(.stats) \(.echo)"' "${report}")"
is "what it cannot do" "[]" "$(value '.proxies.unsupported | tojson' "${report}")"
is "the echo and the host lookup are Webshare's" "https://ipv4.webshare.io/ https://ipv4.webshare.io/" \
    "$(value '.proxies.health_endpoints | "\(.echo) \(.host_ip)"' "${report}")"
is "the API root" "https://proxy.webshare.io/api/" "$(value .config.webshare.base_url "${report}")"
keyless "config check's output" "${report}$(cat "${TMPD}/err")"

printf '%s\n' "${RIGHT}" > "${TMPD}/key"
chmod 644 "${TMPD}/key"
report="$( (export KAGE__WEBSHARE__API_KEY_FILE="${TMPD}/key"; kage_alone config check) 2> "${TMPD}/err")"
is "config check with the key in a file (_FILE)" "0 webshare" "$? $(value .proxies.provider "${report}")"
keyless "config check's output with _FILE" "${report}$(cat "${TMPD}/err")"

# --- 2. the key and nothing else, as far as a closed world lets it ----------

cat > "${TMPD}/nowhere.yaml" << 'YAML'
services:
  kage:
    extra_hosts:
      - "proxy.webshare.io:127.0.0.1"
      - "ipv4.webshare.io:127.0.0.1"
      - "ipinfo.io:127.0.0.1"
YAML
WORLD=doc
export QA_PERSONAS=0
up "KAGE_WEBSHARE_API_KEY=${RIGHT}" "--overlay=${TMPD}/nowhere.yaml" || exit 3
call GET /healthz '' ''
is "the stack starts with the key alone: /healthz" 200 "${STATUS}"
is "the running server's provider, with a declared list beside the key" webshare \
    "$(cli config check 2> /dev/null | jq --raw-output .proxies.provider)"
chk "the log says why there is no pool" "the provider API could not be reached" \
    "$(klog kage | grep -F 'cannot sync the proxy pool' | tail -n 1 | tail -c 400)" \
    "$(within 90 log_says 'the provider API could not be reached' && echo yes)"
is "the pool stays empty (the declared list is not used instead)" 0 "$(cli proxy list --json 2> /dev/null | jq '.proxies | length')"
call GET /readyz '' ''
is "/readyz without a persona" 503 "${STATUS}"
for level in 0 2; do
    fetch "${PAGES}/no-pool-${level}" "${level}"
    is "a fetch at level ${level} with an empty pool: answered, without an attempt" "200 0" "${STATUS} $(value '.attempts | length')"
    is "and the site is not asked from anywhere (level ${level})" 0 "$(asked "/no-pool-${level}")"
done
keyless "kage's log (key alone)" "$(klog kage)"
skip "the pool and the personas from a key alone: the closed world has no stand-in for proxy.webshare.io"
stack down "${WORLD}" > /dev/null

# --- 3. the bench's world, with Webshare a mock of it -----------------------

WORLD=w
mkdir -p "${TMPD}/mock"
sed -e "s/if (!.*) return json(res, 401/if (auth !== 'Token ' + process.env.WS_KEY) return json(res, 401/" \
    -e "/path === '\/__fail'/i\\      if (path === '/__add') { const more = reserve.shift(); active.push(more); return json(res, 200, { added: more.name }); }" \
    "${QA_REPO}/tests/qa/infra/pool/webshare.mjs" > "${TMPD}/mock/webshare.mjs"
if [ "$(grep -c -e 'process.env.WS_KEY' -e "'/__add'" "${TMPD}/mock/webshare.mjs")" != 2 ]; then
    echo "the mock of Webshare could not be adapted" >&2
    exit 3
fi
chmod -R a+rX "${TMPD}/mock"
# Webshare states AT for the first address; the world's geo lookup places every
# address in Berlin, DE. proxy-d is not listed until it is "bought".
cat > "${TMPD}/webshare.yaml" << YAML
x-helper: &helper
  image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
  entrypoint: [node]
  read_only: true
  cap_drop: [ALL]
  security_opt: ["no-new-privileges:true"]
  restart: "no"
  init: true
  mem_limit: 256m
services:
  webshare:
    <<: *helper
    network_mode: "service:kage"
    healthcheck:
      test: [CMD, node, -e, "require('node:net').connect({port: 9480, host: '127.0.0.1'}).on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 30
    environment:
      WS_KEY: ${RIGHT}
    volumes:
      - ${TMPD}/mock:/pool:ro
    command: [/pool/webshare.mjs, --port, "9480", --active, "proxy-a:3128:provider-a:e2e-only-a:AT,proxy-b:3128:provider-b:e2e-only-b,proxy-c:3128:provider-c:e2e-only-c", --reserve, "proxy-d:3128:provider-d:e2e-only-d"]
  proxy-d:
    <<: *helper
    healthcheck:
      test: [CMD, node, -e, "require('node:net').connect({port: 3128, host: '127.0.0.1'}).on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 30
    volumes:
      - ${QA_REPO}/tests/e2e:/e2e:ro
    command: [/e2e/world.mjs, proxy, --port, "3128", --user, provider-d, --pass, e2e-only-d, --allow, "fixture.kage.test:8088,world.kage.test:8089,qa.kage.test:8091"]
  kage:
    environment:
      KAGE__WEBSHARE__BASE_URL: http://127.0.0.1:9480/api/
      KAGE__PROXIES__SYNC_INTERVAL: 15s
      KAGE__PROXIES__HEALTH__INTERVAL: 20s
      KAGE__PROXIES__HEALTH__GEO_INTERVAL: 1m
YAML

# First with a key mistyped, as it happens.
up "KAGE_WEBSHARE_API_KEY=${WRONG}" "--overlay=${TMPD}/webshare.yaml" || exit 3
chk "a wrong key: the log says why" "the provider API refused the API key (HTTP 401)" \
    "$(klog kage | grep -F 'cannot sync the proxy pool' | tail -n 1 | tail -c 400)" \
    "$(within 90 log_says 'refused the API key (HTTP 401)' && echo yes)"
out="$(cli proxy list --sync 2>&1)"
rc=$?
chk "a wrong key: kage proxy list --sync fails and says why" "exit not 0, refused the API key" "exit ${rc}: $(tail -c 300 <<< "${out}")" \
    "$([ "${rc}" -ne 0 ] && grep -qF 'refused the API key' <<< "${out}" && echo yes)"
keyless "that answer" "${out}"
chk "a wrong key: the alert of a list that cannot be read (proxies.md, Alerts)" "provider_sync_failed >= 1" "$(events provider_sync_failed)" \
    "$(within 30 events_at_least provider_sync_failed 1 && echo yes)"
is "a wrong key: nothing in the pool" 0 "$(cli proxy list --json 2> /dev/null | jq '.proxies | length')"
keyless "kage's log (wrong key)" "$(klog kage)"

# The operator corrects the line and starts again.
export QA_PERSONAS=3
svc stop webshare > /dev/null 2>&1
setting "KAGE_WEBSHARE_API_KEY=${RIGHT}"
recreate kage > /dev/null 2>&1 || { _bench "kage was not made anew"; exit 3; }
recreate webshare > /dev/null 2>&1 || { _bench "the mock of Webshare was not made anew"; exit 3; }
must chk "the corrected key: three ready personas within minutes" "3 ready within 240 s" \
    "$(within 240 personas_ready 3 && echo 'in time' || personas_json | jq -c '[.personas[] | {state, ready}]')" \
    "$(personas_ready 3 && echo yes)"
call GET /readyz '' ''
is "/readyz once a persona is ready" 200 "${STATUS}"

# --- the pool ---------------------------------------------------------------

list="$(cli proxy list --json 2> /dev/null)"
is "the pool is the account's three addresses, not the declared list's names" \
    "$(printf '%s\n' "$(ip_of proxy-a)" "$(ip_of proxy-b)" "$(ip_of proxy-c)" | sort | xargs)" \
    "$(value '.proxies[].host' "${list}" | sort | xargs)"
is "every one is Webshare's" "webshare" "$(value '[.proxies[].provider] | unique | join(" ")' "${list}")"
is "every one is usable" 3 "$(value .summary.usable "${list}")"
is "the country Webshare states is stored" "AT DE DE" "$(value '.proxies[].country' "${list}" | sort | xargs)"
is "the lookup places all of them in DE" "DE DE DE" "$(value '.proxies[].observed_country' "${list}" | xargs)"
chk "the list holds no credential" "no password, no user name" "$(grep -cE 'e2e-only-|provider-[a-d]' <<< "${list}") lines with one" \
    "$([ -n "${list}" ] && ! grep -qE 'e2e-only-|provider-[a-d]' <<< "${list}" && echo yes)"

table="$(cli proxy list 2> /dev/null)"
note "kage proxy list:"
sed 's/^/     | /' <<< "${table}" | tail -n 6
is "kage proxy list ends with the provider" "provider: webshare" "$(tail -n 1 <<< "${table}")"
has "kage proxy list has the account line (proxies.md)" "provider plan: 10 replacements left" "${table}"
has "kage proxy list counts the budget over the term (proxies.md, Replacing a proxy)" "replacements this term (since " "${table}"
synced="$(cli proxy list --sync 2> /dev/null)"
has "with --sync: the account line" "provider plan: 10 replacements left" "${synced}"
has "with --sync: the term" "replacements this term (since " "${synced}"
has "with --sync: the accepted auto replacement is named" "as accepted in webshare.accepted_auto_replace" "${synced}"
out="$(cli proxy health 2> /dev/null)"
has "kage proxy health: all three answer" "3 checked: 3 live, 0 dead" "${out}"
has "kage proxy health names the provider" "provider: webshare" "${out}"

# --- the personas -----------------------------------------------------------

personas="$(personas_json)"
is "one persona per proxy" "$(value '.proxies[].id' "${list}" | sort | xargs)" "$(value '.personas[].proxy_id' "${personas}" | sort | xargs)"
is "each placed where the lookup found its address" "DE Europe/Berlin" \
    "$(value '[.personas[] | "\(.country) \(.timezone)"] | unique | join("; ")' "${personas}")"
stated="$(value '.proxies[] | select(.country == "AT") | .id' "${list}")"
is "the one Webshare calls AT follows the lookup, not Webshare" "DE Europe/Berlin" \
    "$(value ".personas[] | select(.proxy_id == \"${stated}\") | \"\\(.country) \\(.timezone)\"" "${personas}")"
note "personas: $(value '[.personas[] | "\(.engine)/\(.claimed_os) \(.locale)"] | join(", ")' "${personas}")"

# --- config check and the admin API -----------------------------------------

report="$(cli config check 2> /dev/null)"
is "config check beside the server names Webshare, though a declared list is set" "webshare 3" \
    "$(value '"\(.proxies.provider) \(.proxies.static_proxies)"' "${report}")"
keyless "config check beside the server" "${report}"
call GET /v1/admin/pool '' "$(admin)"
is "GET /v1/admin/pool: the provider" "200 webshare []" "${STATUS} $(value '"\(.provider.kind) \(.provider.unsupported | tojson)"')"
is "its counts and budget window" "3 3 term" "$(value '"\(.proxies.usable) \(.personas.ready) \(.proxies.budget_window)"')"
pool_body="${BODY}"
call GET /v1/admin/proxies '' "$(admin)"
is "GET /v1/admin/proxies: every row's provider" "200 3 webshare" \
    "${STATUS} $(value '"\(.proxies | length) \([.proxies[].provider] | unique | join(" "))"')"
keyless "the admin API's answers" "${pool_body}${BODY}"
chk "no proxy password in the admin API" "none" "$(grep -c 'e2e-only-' <<< "${BODY}") lines" "$(! grep -q 'e2e-only-' <<< "${BODY}" && echo yes)"

# --- pages leave by the pool ------------------------------------------------

exits="$(printf '%s\n' "$(ip_of proxy-a)" "$(ip_of proxy-b)" "$(ip_of proxy-c)")"
for level in 0 2; do
    fetch "${PAGES}/via-webshare-${level}" "${level}"
    is "a page at level ${level}" "200 ok" "${STATUS} $(value .outcome)"
    from="$(pages_seen | jq --raw-output --arg url "/via-webshare-${level}" '[.[] | select(.url == $url) | .from] | unique | join(" ")')"
    chk "the site is asked from a proxy of the account (level ${level})" "one of $(xargs <<< "${exits}")" "${from}" \
        "$([ -n "${from}" ] && grep -qxF -- "${from}" <<< "${exits}" && echo yes)"
done

# --- what Kage asked the provider -------------------------------------------

state="$(mock /__state)"
is "Webshare was only read, nothing changed there" 0 "$(value '[.calls[] | select(.method != "GET")] | length' "${state}")"
is "the list is read with mode=direct" "true" \
    "$(value '[.calls[] | select(.path == "/api/v2/proxy/list/") | .query | contains("mode=direct")] | length > 0 and all' "${state}")"
is "as kage/<version>" "true" "$(value '[.calls[].user_agent | startswith("kage/")] | length > 0 and all' "${state}")"
chk "the accepted setting is noted at info, not alerted" "provider_auto_replace_accepted >= 1, provider_auto_replace_enabled 0" \
    "accepted $(events provider_auto_replace_accepted), enabled $(events provider_auto_replace_enabled)" \
    "$([ "$(events provider_auto_replace_accepted)" -ge 1 ] && [ "$(events provider_auto_replace_enabled)" = 0 ] && echo yes)"

# --- a proxy bought later ---------------------------------------------------

note "$(mock /__add)"
cli proxy list --sync > /dev/null 2>&1
chk "a proxy bought later gets a persona of its own" "4 ready personas within 240 s" \
    "$(within 240 personas_ready 4 && echo 'in time' || personas_json | jq -c '[.personas[] | {state, ready}]')" \
    "$(personas_ready 4 && echo yes)"
is "on four different proxies" 4 "$(personas_json | jq '[.personas[].proxy_id] | unique | length')"

# --- Webshare says AT, the lookup says DE, twice ----------------------------

chk "two lookups against Webshare's country raise proxy_geo_mismatch" "the event within 240 s" \
    "$(within 240 events_at_least proxy_geo_mismatch 1 && echo 'there' || echo 'none')" \
    "$(events_at_least proxy_geo_mismatch 1 && echo yes)"
list="$(cli proxy list --json 2> /dev/null)"
is "that proxy stays usable, degraded" "degraded" "$(value ".proxies[] | select(.id == \"${stated}\") | .state" "${list}")"
is "and its persona goes on by the lookup, ready" "DE true" \
    "$(personas_json | jq --raw-output --arg id "${stated}" '.personas[] | select(.proxy_id == $id) | "\(.country) \(.ready)"')"

# --- the key, everywhere it could have got to -------------------------------

for service in kage browser-chromium browser-firefox migrate; do
    keyless "the log of ${service}" "$(klog "${service}")"
done
call GET /metrics '' "$(admin)"
keyless "/metrics" "${BODY}"
keyless "the audit trail and the health events" \
    "$(sql 'SELECT row_to_json(a) FROM audit_events a'; sql 'SELECT row_to_json(h) FROM health_events h')"
finish
