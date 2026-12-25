#!/usr/bin/env bash
# try: every setting once wrong (type, below, above, an unknown neighbour), by file and by env: refused, the key named, no secret shown
# limit: 40m
#
# `kage config check` of the image alone, one run a case. The settings are not
# copied by hand: they are the keys of the effective configuration that a run
# with nothing set prints (spec 17: every key at its default).
#   type      a value of another kind (a number: abc; a flag: yes; a text: [1];
#             a list: abc; a section: abc, and a list)
#   below     -1, -1s, -0.5; only numbers and durations have one
#   above     99999999999999999999, 3651d, 1.5
#   neighbour an unknown key beside it, once for each section and nested object
#             (and for each kind of list entry)
#   Then the bounds spec 17 names (taken at it, refused past it), values of the
#   right kind that the documents refuse, and settings that hold a secret.
# A refusal is exit code 1, the key (or its variable) in what is said, and no
# marker of a secret on either stream. Zero is tried for every number and
# duration and only noted: the documents name no floor for most.
# Left out, shown by crates/kage/tests/cli.rs and the loader's tests: a missing
# secret, a secret key in the file, a secret set twice, a member set alone,
# null in the environment, and the cases of F133, F136 and F137.
set -uo pipefail
source "${QA3}/lib.sh"

K4=/scripts/qa/cli/k4.sh
JOBS=6
for name in $(compgen -e); do
    case "${name}" in KAGE__* | KAGE_CONFIG) unset "${name}" ;; esac
done
cd / || exit 3

W="$(mktemp --directory /tmp/qa3-056.XXXXXX)" || exit 3
trap 'rm -rf "${W}"' EXIT
chmod 755 "${W}"
mkdir "${W}/c"
chmod 755 "${W}/c"

# Markers, not secrets: every one holds Zq7, the master key repeats feedc0de.
M_MASTER="$(printf 'feedc0de%.0s' 1 2 3 4 5 6 7 8)"
export KAGE__DATABASE__URL='postgres://qa:Zq7database@db.invalid/qa'
export KAGE__SIDECAR__TOKEN='Zq7sidecartoken056'
export KAGE__SECRETS__MASTER_KEY="${M_MASTER}"
export KAGE__PROXIES__STATIC_LIST='proxy.invalid:3128:user:Zq7proxylist:DE'

redact() { sed -E "s/Zq7[A-Za-z0-9]*/<secret>/g; s/(feedc0de){2,}[0-9a-f]*/<master-key>/g; s#${W}/c/[0-9]+#<dir>#g"; }
leaks() { grep --quiet --fixed-strings -e Zq7 -e feedc0defeedc0de "$@"; }

# run <dir>: its env file is exported, its kage.yaml named by KAGE_CONFIG.
run() {
    local line code=0
    (
        while IFS= read -r line; do export "${line%%=*}=${line#*=}"; done < "$1/env"
        if [ -f "$1/kage.yaml" ]; then export KAGE_CONFIG="$1/kage.yaml"; fi
        timeout 120 bash "${K4}" config check < /dev/null > "$1/out" 2> "$1/err"
    ) || code=$?
    echo "${code}" > "$1/code"
}

# --- the baseline: without it every refusal could be for another reason -----

mkdir "${W}/base"
chmod 755 "${W}/base"
: > "${W}/base/env"
run "${W}/base"
CONFIG="${W}/base/out"
if [ "$(cat "${W}/base/code")" = 0 ] && jq --exit-status .config "${CONFIG}" > /dev/null 2>&1; then
    pass "0 nothing wrong | must: exit 0 and the effective configuration as JSON | got: exit 0"
else
    fail "0 nothing wrong | must: exit 0 and the effective configuration as JSON | got: exit $(cat "${W}/base/code")" \
        "$(head -c 1500 "${W}/base/err" | redact)"
    finish
fi
if leaks "${CONFIG}" "${W}/base/err"; then
    fail "0 nothing wrong | must: no secret shown | got: a marker on a stream"
else
    pass "0 nothing wrong | must: no secret shown | got: no marker"
fi

# --- the cases ------------------------------------------------------------

N=0
declare -a KIND LABEL WANT EXPR
# new <refuse|taken|note> <what> <key[|key...]> [jq of a taken one]
new() {
    N=$((N + 1))
    D="${W}/c/${N}"
    mkdir "${D}"
    chmod 755 "${D}"
    : > "${D}/env"
    KIND[N]="$1" LABEL[N]="$2" WANT[N]="$3" EXPR[N]="${4:-}"
}
envname() {
    local p="${1//./__}"
    echo "KAGE__${p^^}"
}
# yaml_at <dotted.path> <value as YAML>
yaml_at() {
    local parts i indent=''
    IFS=. read -r -a parts <<< "$1"
    for ((i = 0; i < ${#parts[@]} - 1; i++)); do
        printf '%s%s:\n' "${indent}" "${parts[i]}"
        indent+='  '
    done
    printf '%s%s: %s\n' "${indent}" "${parts[-1]}" "$2"
}
yaml_is() {
    printf '%s\n' "$1" > "${D}/kage.yaml"
    chmod 644 "${D}/kage.yaml"
}
# by_env <path> <value> <class> [what is to be named instead of the key or its variable]
by_env() {
    local name
    name="$(envname "$1")"
    new refuse "env $3: ${name}=$2" "${4:-$1|${name}}"
    printf '%s=%s\n' "${name}" "$2" > "${D}/env"
}
# The image sets the variables of these four (deploy/docker/kage.Dockerfile), and a
# variable wins over the file: a wrong value in the file is never read. Noted only.
IMAGE_SET=' server.bind policies.dir artifacts.dir personas.dir '
by_file() {
    if [[ "${IMAGE_SET}" == *" $1 "* ]]; then
        new note "file, under the image's own variable: $1: $2" ''
    else
        new refuse "file $3: $1: $2" "${4:-$1}"
    fi
    yaml_is "$(yaml_at "$1" "$2")"
}
both() {
    by_env "$@"
    by_file "$@"
}
# envs <what> <key[|key]> <NAME=value ...>: refused
envs() {
    new refuse "env $1: ${*:3}" "$2"
    printf '%s\n' "${@:3}" > "${D}/env"
}
# file <what> <key> <text of kage.yaml> [NAME=value ...]: refused
file() {
    new refuse "file $1: ${3//$'\n'/ / }" "$2"
    yaml_is "$3"
    if [ "$#" -gt 3 ]; then printf '%s\n' "${@:4}" > "${D}/env"; fi
}
# taken <what> <jq expression> <NAME=value ...>: accepted and in force
taken() {
    new taken "$1: ${*:3}" '' "$2"
    printf '%s\n' "${@:3}" > "${D}/env"
}

FLOATS=' proxies.health.jitter scheduler.cooldown_jitter browser.scroll_depth.min browser.scroll_depth.max bandwidth.warn_at webhooks.jitter '
NULL_NUMBERS=' webshare.plan_id engines.chromium.browser_major engines.firefox.browser_major jobs.max_queued_items_per_key '
NULL_LISTS=' egress.direct.engines '
SECRET_KEYS=' database.url sidecar.token secrets.master_key webshare.api_key reputation.abuseipdb_key proxies.static_list list_url.sources '
HUGE=99999999999999999999

# Every leaf of the effective configuration; a list is one setting.
jq --raw-output '.config as $c | $c | paths(type != "object") | select(all(.[]; type == "string")) | . as $p
    | ($c | getpath($p)) as $v
    | "\($p | join(".")) \($v | type) \(if ($v | type) == "string" and ($v | test("^[0-9]+(ms|s|m|h|d)$")) then "duration" else "-" end)"' \
    "${CONFIG}" > "${W}/leaves"
# And every section and nested object.
jq --raw-output '.config | paths(type == "object") | select(all(.[]; type == "string")) | join(".")' "${CONFIG}" > "${W}/objects"

settings=0
while read -r path type kind; do
    if [[ "${SECRET_KEYS}" == *" ${path} "* ]]; then continue; fi
    settings=$((settings + 1))
    if [ "${kind}" = duration ]; then
        type=duration
    elif [[ "${FLOATS}" == *" ${path} "* ]]; then
        type=float
    elif [ "${type}" = null ]; then
        type=string
        if [[ "${NULL_NUMBERS}" == *" ${path} "* ]]; then type=number; fi
        if [[ "${NULL_LISTS}" == *" ${path} "* ]]; then type=array; fi
    fi
    case "${type}" in
    number)
        both "${path}" abc type
        both "${path}" -1 below
        both "${path}" "${HUGE}" above
        new note "${path}=0" ''
        echo "$(envname "${path}")=0" > "${D}/env"
        ;;
    float)
        both "${path}" abc type
        both "${path}" -0.5 below
        both "${path}" 1.5 above
        ;;
    duration)
        both "${path}" abc type
        both "${path}" -1s below
        both "${path}" 3651d above
        new note "${path}=0s" ''
        echo "$(envname "${path}")=0s" > "${D}/env"
        ;;
    boolean) both "${path}" yes type ;;
    string) both "${path}" '[1]' type ;;
    array) both "${path}" abc type ;;
    *) fail "0 ${path} | must: a kind of value this try knows | got: ${type}" ;;
    esac
done < "${W}/leaves"
note "settings tried: ${settings}, sections and objects: $(wc -l < "${W}/objects")"
if [ "${settings}" -lt 150 ]; then
    fail "0 the settings | must: the effective configuration lists them all (over 150) | got: ${settings}"
fi

while read -r object; do
    both "${object}" abc 'type of a section'
    by_file "${object}" '[abc]' 'a list for a section'
    both "${object}.zz_neighbour" 1 'unknown neighbour' zz_neighbour
done < "${W}/objects"
both nosuchsection.key 1 'unknown section' nosuchsection

# A misspelt key right beside a real one, and a stray dash under a section.
file 'misspelt key' max_hedaers $'server:\n  max_hedaers: 64'
envs 'misspelt key' 'max_hedaers|KAGE__SERVER__MAX_HEDAERS' KAGE__SERVER__MAX_HEDAERS=64
file 'a stray dash' database $'database:\n  - max_connections: 5'
file 'a stray dash' sidecar $'sidecar:\n  - connect_retries: 1'
file 'a stray dash' proxies $'proxies:\n  - failure_threshold: 9'

# Entries of lists.
by_env personas.mix '[{engine="firefox",os="windows",weight=1,weight_x=1}]' 'unknown neighbour in an entry' weight_x
file 'unknown neighbour in an entry' weight_x 'personas: {mix: [{engine: firefox, os: windows, weight: 1, weight_x: 1}]}'
file 'weight of another kind' personas.mix 'personas: {mix: [{engine: firefox, os: windows, weight: abc}]}'
file 'weight below' personas.mix 'personas: {mix: [{engine: firefox, os: windows, weight: -1}]}'
file 'weight above' personas.mix "personas: {mix: [{engine: firefox, os: windows, weight: ${HUGE}}]}"
file 'unknown neighbour in an entry' url_x 'personas: {warmup: {sites: [{url: "https://example.org/", countries: [], url_x: 1}]}}'
for list in pages third_party_pages; do
    file 'unknown neighbour in an entry' url_x \
        "selftest: {browser: {${list}: [{id: a, kind: sannysoft, url: \"https://page.invalid/\", url_x: 1}]}}"
done

# The bounds spec 17 names: taken at it, refused past it.
for key in artifacts.retention_days jobs.retention_days personas.upgrade_backup_days personas.retention_days; do
    taken 'at the bound' ".config.${key} == 3650" "$(envname "${key}")=3650"
    both "${key}" 3651 'past the bound'
    both "${key}" 0 'no days'
done
taken 'at the bound' '.config.personas.archive_after == "3650d"' KAGE__PERSONAS__ARCHIVE_AFTER=3650d
taken 'at the bound' '.config.database.max_connections == 1000' KAGE__DATABASE__MAX_CONNECTIONS=1000
both database.max_connections 1001 'past the bound'
both database.max_connections 0 'under the floor'
taken 'at the bound' '.config.proxies.health.interval == "1d"' KAGE__PROXIES__HEALTH__INTERVAL=1d
both proxies.health.interval 86401s 'past the bound'
taken 'at the bound' '.config.server.metrics_max_domains == 10000' KAGE__SERVER__METRICS_MAX_DOMAINS=10000
both server.metrics_max_domains 10001 'past the bound'
taken 'at the floor' '.config.server.audit_retention_days == 1' KAGE__SERVER__AUDIT_RETENTION_DAYS=1
taken 'at the bound' '.config.server.audit_retention_days == 3650' KAGE__SERVER__AUDIT_RETENTION_DAYS=3650
both server.audit_retention_days 0 'under the floor'
both server.audit_retention_days 3651 'past the bound'
for key in sessions.max_open_per_key jobs.max_open_per_key jobs.max_open_carried_per_key; do
    taken 'at the floor' ".config.${key} == 1" "$(envname "${key}")=1"
    both "${key}" 0 'under the floor'
done
taken 'at the bound' '.config.jobs.wind_down == "15m"' KAGE__JOBS__WIND_DOWN=15m
both jobs.wind_down 901s 'past the bound'
taken 'at the bound' '.config.egress.direct.personas == 4' KAGE__EGRESS__DIRECT__PERSONAS=4
both egress.direct.personas 5 'past the bound'
both egress.direct.personas 0 'no persona'
AGENT="$(printf 'a%.0s' $(seq 1 256))"
taken 'at the bound' '.config.egress.plain_user_agent | length == 256' "KAGE__EGRESS__PLAIN_USER_AGENT=${AGENT}"
both egress.plain_user_agent "${AGENT}a" 'past the bound'
taken 'at the bound' '.config.cache.max_ttl == "1d"' KAGE__ARTIFACTS__RETENTION_DAYS=1 KAGE__CACHE__MAX_TTL=1d
envs 'past the retention' 'cache.max_ttl' KAGE__ARTIFACTS__RETENTION_DAYS=1 KAGE__CACHE__MAX_TTL=25h
file 'past the retention' cache.max_ttl $'artifacts: {retention_days: 1}\ncache: {max_ttl: 25h}'

# Of the right kind, and still wrong.
for key in server.bind server.healthcheck_addr server.metrics_bind forwarder.bind forwarder.advertise \
    proxies.provider proxies.health.platform egress.mode egress.plain egress.direct.country \
    engines.firefox.generator urls.trailing_slash http.subresources.scope sidecar.chromium_url \
    sidecar.firefox_url webshare.base_url reputation.base_url proxies.health.echo_url \
    proxies.health.confirm_url proxies.health.geo_url proxies.health.host_ip_url \
    selftest.http.echo_url selftest.http.third_party_url telemetry.otlp_endpoint; do
    both "${key}" abc 'value'
done
both proxies.health.profile abc value
both egress.direct.locale '"!!"' value
both egress.direct.timezone Nowhere/Nothing value
both telemetry.service_name '"a b"' value
both http.ca_file /nonexistent/ca.pem value
both selftest.http.echo_ca_file /nonexistent/ca.pem value
for key in personas.warmup.active_hours.from personas.warmup.active_hours.until \
    scheduler.active_hours.up.from scheduler.active_hours.up.until \
    scheduler.active_hours.to_bed.from scheduler.active_hours.to_bed.until; do
    both "${key}" 25:00 value
done
for key in policies.dir artifacts.dir personas.dir; do both "${key}" '""' 'empty'; done
for key in server.cors_allowed_origins webhooks.allowed_origins webhooks.private_origins \
    webshare.accepted_auto_replace egress.direct.engines; do
    both "${key}" '[abc]' 'item'
done
both crawl.skipped_extensions '[".pdf"]' item
both egress.direct.private_names '["*.example.invalid"]' item

# M8, M11, M12, M13.
envs 'the crossing' 'egress.plain' KAGE__EGRESS__MODE=proxies KAGE__EGRESS__PLAIN=host
envs 'the crossing' 'egress.plain' KAGE__EGRESS__MODE=direct KAGE__EGRESS__PLAIN=pool
file 'the crossing' egress.plain 'egress: {mode: proxies, plain: host}'
file 'the crossing' egress.plain 'egress: {mode: direct, plain: pool}'
both server.cors_allowed_origins '["HTTPS://Console.Example.ORG:443"]' 'not as a browser writes it'
envs 'and says the form to write' 'write https://console.example.org' \
    'KAGE__SERVER__CORS_ALLOWED_ORIGINS=["HTTPS://Console.Example.ORG:443"]'
file 'camoufox generator, firefox on linux' engines.firefox.generator \
    'engines: {firefox: {generator: camoufox}}
personas: {mix: [{engine: firefox, os: linux, weight: 1}]}'
envs 'camoufox generator, firefox on linux' engines.firefox.generator \
    KAGE__ENGINES__FIREFOX__GENERATOR=camoufox 'KAGE__PERSONAS__MIX=[{engine="firefox",os="linux",weight=1}]'
both engines.chromium.browser_major 148 'a major no profile serves'
both engines.firefox.browser_major 150 'a major no profile serves'
both proxies.health.profile chrome_148 'a removed profile'
both proxies.health.profile firefox_150 'a removed profile'
file 'chromium on windows' personas.mix 'personas: {mix: [{engine: chromium, os: windows, weight: 1}]}'
both engines.chromium.allow_cross_os_claims false 'removed since 2.2.1' allow_cross_os_claims
both robots.ttl 1d 'removed since 2.2.1' robots

# M4, M5, M6.
file 'a repeated key' line $'server:\n  docs: true\n  docs: false'
file 'a merge key' line $'server: &s\n  docs: true\nsecurity:\n  <<: *s'
both server.docs 1 'only true and false'
both server.docs on 'only true and false'
file 'a number for a text' telemetry.service_name 'telemetry: {service_name: 123}'

# Secrets in settings that are wrong. Refused, the key named, the marker unseen.
file 'a secret where a section belongs' webshare 'webshare: Zq7webshare'
file 'a secret where a section belongs' reputation 'reputation: Zq7abuse'
file 'a secret where a section belongs' list_url 'list_url: https://vendor.invalid/Zq7sources'
file 'a secret where a section belongs' database 'database: postgres://qa:Zq7filedb@db.invalid/qa'
file 'a secret where a section belongs' sidecar 'sidecar: Zq7filetoken'
file 'a secret where a section belongs' secrets 'secrets: Zq7filemaster'
file 'a secret under a misspelt key' apikey $'webshare:\n  apikey: Zq7misspelt'
file 'a secret under a misspelt key' urll $'database:\n  urll: postgres://qa:Zq7misspelt@db.invalid/qa'
envs 'a secret under a misspelt variable' 'apikey|KAGE__WEBSHARE__APIKEY' KAGE__WEBSHARE__APIKEY=Zq7misspelt
envs 'a secret under a misspelt variable' 'uri|KAGE__DATABASE__URI' \
    KAGE__DATABASE__URI=postgres://qa:Zq7misspelt@db.invalid/qa
envs 'the secret itself in its _FILE variable' 'KAGE__WEBSHARE__API_KEY_FILE' KAGE__WEBSHARE__API_KEY_FILE=Zq7asfile
envs 'the secret itself in its _FILE variable' 'KAGE__REPUTATION__ABUSEIPDB_KEY_FILE' \
    KAGE__REPUTATION__ABUSEIPDB_KEY_FILE=Zq7asfile
envs 'the secret itself in its _FILE variable' 'KAGE__LIST_URL__SOURCES_FILE' \
    KAGE__LIST_URL__SOURCES_FILE=https://vendor.invalid/Zq7asfile
for key in webhooks.allowed_origins webhooks.private_origins server.cors_allowed_origins; do
    both "${key}" 'https://user:Zq7origin@hooks.example.invalid' 'a URL with a password, not a list'
done
both personas.warmup.sites '["https://user:Zq7site@site.example.invalid/"]' 'a URL with a password, not an entry'
both selftest.browser.pages '["https://user:Zq7page@page.invalid/"]' 'a URL with a password, not an entry'
file 'a URL with a password and a port too large' selftest.browser.pages \
    'selftest: {browser: {pages: [{id: a, kind: sannysoft, url: "https://user:Zq7port@page.invalid:99999/"}]}}'

# The controls: a right setting by each road is taken and in force.
taken 'control, by env' '.config.artifacts.retention_days == 8 and .config.cache.max_ttl == "1d"' \
    KAGE__ARTIFACTS__RETENTION_DAYS=8
new taken 'control, by file: artifacts.retention_days: 9' '' '.config.artifacts.retention_days == 9'
yaml_is 'artifacts: {retention_days: 9}'

# --- run, then judge ------------------------------------------------------

note "cases: ${N}, ${JOBS} at a time"
for ((i = 1; i <= N; i++)); do
    while [ "$(jobs -rp | wc -l)" -ge "${JOBS}" ]; do wait -n; done
    run "${W}/c/${i}" &
done
wait
note "all ran after ${SECONDS} s"

: > "${W}/failed"
: > "${W}/noted"
broken=0
for ((i = 1; i <= N; i++)); do
    D="${W}/c/${i}"
    code="$(cat "${D}/code" 2> /dev/null || echo 127)"
    label="$(printf '%s' "${LABEL[i]}" | redact | cut -c 1-170)"
    case "${code}" in
    125 | 126 | 127)
        broken=$((broken + 1))
        [ "${broken}" -gt 5 ] || echo "BROKEN case ${i} ${label}: exit ${code}: $(head -c 300 "${D}/err" | redact)"
        continue
        ;;
    esac
    said="$(tr '\n' ' ' < "${D}/err" | sed -E 's/^Error: (configuration is invalid|policies are invalid) +Caused by: +//' | redact)"
    shown=no
    if leaks "${D}/out" "${D}/err"; then shown=yes; fi
    case "${KIND[i]}" in
    note)
        if [ "${code}" = 0 ]; then echo "     accepted: ${label}" >> "${W}/noted"; fi
        if [ "${shown}" = yes ]; then echo "FAIL ${i} ${label} | must: no secret shown | got: a marker" >> "${W}/failed"; fi
        ;;
    taken)
        if [ "${code}" = 0 ] && jq --exit-status "${EXPR[i]}" "${D}/out" > /dev/null 2>&1 && [ "${shown}" = no ]; then
            pass "${i} ${label} | must: taken and in force | got: exit 0, in force"
        else
            echo "FAIL ${i} ${label} | must: exit 0, in force, no secret | got: exit ${code}, secret shown: ${shown}: ${said:0:260}" >> "${W}/failed"
        fi
        ;;
    refuse)
        IFS='|' read -r -a keys <<< "${WANT[i]}"
        patterns=()
        for key in "${keys[@]}"; do patterns+=(-e "${key}"); done
        named=no
        if grep --quiet --ignore-case --fixed-strings "${patterns[@]}" "${D}/err"; then named=yes; fi
        if [ "${code}" = 1 ] && [ "${named}" = yes ] && [ "${shown}" = no ]; then
            pass "${i} ${label} | must: refused, ${keys[0]} named, no secret | got: exit 1, named"
        else
            echo "FAIL ${i} ${label} | must: exit 1, ${keys[0]} named, no secret | got: exit ${code}, named: ${named}, secret shown: ${shown}: ${said:0:260}" >> "${W}/failed"
        fi
        ;;
    esac
done
if [ "${broken}" -gt 0 ]; then
    touch "${OUT}/.broken"
    echo "BROKEN ${broken} of ${N} cases did not run"
    exit 3
fi

# The failures last, where the run's page shows them.
note "accepted and only noted (zero; a file value under the image's own variable):"
cat "${W}/noted"
while IFS= read -r line; do fail "${line#FAIL }"; done < "${W}/failed"
finish
