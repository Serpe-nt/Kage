#!/usr/bin/env bash
# try: configurations at the edge, each through `config check` and through `serve`: both say the same
# limit: 40m
#
# Kind K + Postgres. One world is brought up for its images, networks, volumes,
# Postgres and sidecars; its `kage` is stopped. Every case then runs twice as
# one-off containers of the compose service `kage`, with the same variables and
# mounts: `kage config check`, and `kage serve` on a database of its own.
#   full  a clone of the world's database (three proxies, their personas)
#   new   a database that was only migrated, and no proxy provider: an install
#         before its provider is set
# "taken" by serve: it logs `kage listening`, is still running 6 s later
# without a panic, and `kage healthcheck` in it succeeds.
#
# Where this differs from what an operator does:
#   - `docker compose run` of the service, not `up`: no restart policy and no
#     published port, so that a start that fails is seen once;
#   - settings are given as variables, policy folders as a mount of their own
#     named by KAGE__POLICIES__DIR.
# Shown by tests already and left out: that an invalid domains.yaml stops
# `serve` (crates/kage/tests/cli.rs), and what `config check` alone refuses
# (unit tests of crates/kage/src/config_cmd.rs, tries 056 to 058).
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

NAME="qa3-060-${WORLD}"
E="$(run_dir)/e060"
W="$(mktemp --directory)"
trap 'docker rm --force "${NAME}" > /dev/null 2>&1; rm -rf "${W}"' EXIT
trap 'exit 143' TERM INT
mkdir -p "${E}" && chmod 755 "${E}"

env_of_kage="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container kage)")"
value_of() { sed -n "s/^$1=//p" <<< "${env_of_kage}" | head -n 1; }
DB_WORLD="$(value_of KAGE__DATABASE__URL)"
TOKEN_WORLD="$(value_of KAGE__SIDECAR__TOKEN)"
MASTER_WORLD="$(value_of KAGE__SECRETS__MASTER_KEY)"
PW_WORLD="$(sed -E 's#^[a-z]+://[^:]+:([^@]+)@.*#\1#' <<< "${DB_WORLD}")"
[ -n "${PW_WORLD}" ] && [ -n "${TOKEN_WORLD}" ] && [ -n "${MASTER_WORLD}" ] || { _bench "the secrets of the world's kage cannot be read"; exit 3; }
DB_BASE="${DB_WORLD%/*}"
PW_MARK=Qa3pw060 KEY_MARK=qa3webshare060
SECRETS_SHOWN=''

redact() {
    local text="$1" secret
    for secret in "${DB_WORLD}" "${PW_WORLD}" "${TOKEN_WORLD}" "${MASTER_WORLD}" "${PW_MARK}" "${KEY_MARK}"; do
        text="${text//"${secret}"/<secret>}"
    done
    printf '%s' "${text}"
}

pg() { dc exec -T postgres psql --username kage --dbname postgres --no-align --tuples-only --set ON_ERROR_STOP=1 --command "$1" < /dev/null; }
fresh_db() { # fresh_db <template>
    pg 'DROP DATABASE IF EXISTS e060 WITH (FORCE)' > /dev/null 2>&1
    pg "CREATE DATABASE e060 TEMPLATE $1" > /dev/null 2> "${W}/pg.err" || { _bench "no database from $1: $(head -c 300 "${W}/pg.err")"; exit 3; }
}

dc stop kage > /dev/null 2>&1
pg 'CREATE DATABASE t_full TEMPLATE kage' > /dev/null || { _bench "the world's database cannot be cloned"; exit 3; }
pg 'CREATE DATABASE t_new' > /dev/null || { _bench "no empty database"; exit 3; }
timeout 180 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T -e "KAGE__DATABASE__URL=${DB_BASE}/t_new" kage migrate \
    < /dev/null > "${W}/migrate" 2>&1 || { _bench "the empty database is not migrated: $(redact "$(tail -c 500 "${W}/migrate")")"; exit 3; }

# --- the two sides --------------------------------------------------------

ARGS=()
CV='' CSAID='' SV='' SSAID=''

# said <file>: the error of a run on one line, without compose's own lines.
said_of() {
    local text
    text="$(sed -n '/^Error:/,$p' "$1")"
    [ -n "${text}" ] || text="$(grep -v -E '^ *(Container|Network|Volume) |^\[\+\]' "$1" | grep -E '"level":"(ERROR|WARN)"|panicked|rror' | tail -n 4)"
    [ -n "${text}" ] || text="$(tail -n 3 "$1")"
    redact "$(tr '\n' ' ' <<< "${text}" | tr -s ' ')"
}
leaked() { grep --quiet --fixed-strings -e "${PW_WORLD}" -e "${TOKEN_WORLD}" -e "${MASTER_WORLD}" -e "${PW_MARK}" -e "${KEY_MARK}" "$@"; }

run_check() {
    local code=0
    timeout 180 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T "${ARGS[@]}" kage config check \
        < /dev/null > "${W}/check.out" 2> "${W}/check.err" || code=$?
    if [ "${code}" = 0 ] && jq --exit-status .config "${W}/check.out" > /dev/null 2>&1; then
        CV=taken
    elif [ "${code}" != 0 ] && grep --quiet '^Error:' "${W}/check.err"; then
        CV=refused
    else
        CV="no verdict (exit ${code})"
    fi
    CSAID="$(said_of "${W}/check.err")"
    if leaked "${W}/check.out" "${W}/check.err"; then SECRETS_SHOWN="${SECRETS_SHOWN} config-check:${N}"; fi
}

run_serve() {
    local end state listening=0
    docker rm --force "${NAME}" > /dev/null 2>&1
    : > "${W}/serve.log"
    if ! timeout 180 bash /scripts/qa/stack.sh dc "${WORLD}" run --detach --no-deps --use-aliases --name "${NAME}" "${ARGS[@]}" kage serve \
        < /dev/null > "${W}/start" 2>&1; then
        SV='no verdict (not started)' SSAID="$(redact "$(tail -n 3 "${W}/start" | tr '\n' ' ')")"
        return
    fi
    docker update --restart=no "${NAME}" > /dev/null 2>&1
    end=$((SECONDS + 60))
    while :; do
        state="$(docker inspect --format '{{.State.Status}} {{.RestartCount}}' "${NAME}" 2> /dev/null)"
        docker logs "${NAME}" > "${W}/serve.log" 2>&1
        if grep --quiet '"message":"kage listening"' "${W}/serve.log"; then listening=1; break; fi
        if [ "${state}" != 'running 0' ] || [ "${SECONDS}" -ge "${end}" ]; then break; fi
        sleep 1
    done
    if [ "${listening}" = 1 ]; then
        sleep 6
        state="$(docker inspect --format '{{.State.Status}} {{.RestartCount}}' "${NAME}" 2> /dev/null)"
        local healthy_now=no
        timeout 20 docker exec "${NAME}" /usr/local/bin/kage healthcheck > /dev/null 2>&1 && healthy_now=yes
        docker logs "${NAME}" > "${W}/serve.log" 2>&1
        if grep --quiet 'panicked at' "${W}/serve.log"; then
            SV='started, then panicked'
        elif [ "${state}" != 'running 0' ]; then
            SV='started, then ended'
        elif [ "${healthy_now}" != yes ]; then
            SV='listening, but healthcheck fails'
        else
            SV=taken
        fi
    else
        docker logs "${NAME}" > "${W}/serve.log" 2>&1
        if [ "${state}" = 'running 0' ]; then
            SV='no verdict (neither listening nor ended within 60 s)'
        elif grep --quiet 'panicked at' "${W}/serve.log"; then
            SV='panicked at the start'
        else
            SV=refused
        fi
    fi
    SSAID="$(said_of "${W}/serve.log")"
    if leaked "${W}/serve.log"; then SECRETS_SHOWN="${SECRETS_SHOWN} serve:${N}"; fi
    docker rm --force "${NAME}" > /dev/null 2>&1
}

# --- one case -------------------------------------------------------------

N=0
# one <refused|taken|same> <key regex|-> <full|new> <what> [compose run arguments ...]
one() {
    local want="$1" key="$2" kind="$3" what="$4" url must ok=0 got named=''
    shift 4
    N=$((N + 1))
    url="${DB_BASE}/e060"
    ARGS=(-e "KAGE__DATABASE__URL=${url}")
    if [ "${kind}" = new ]; then ARGS+=(-e KAGE__PROXIES__STATIC_LIST=); fi
    ARGS+=("$@")
    fresh_db "t_${kind}"
    run_check
    run_serve
    case "${want}" in
    refused)
        local shown="${key//\\/}"
        must="config check and serve both refuse, naming ${shown//|/ or }"
        if [ "${CV}" = refused ] && [ "${SV}" = refused ]; then
            grep --quiet --ignore-case --extended-regexp -- "${key}" <<< "${CSAID}" || named="${named} config check does not name it;"
            grep --quiet --ignore-case --extended-regexp -- "${key}" <<< "${SSAID}" || named="${named} serve does not name it;"
            [ -n "${named}" ] || ok=1
        fi
        ;;
    taken)
        must="config check takes it and serve starts with it"
        if [ "${CV}" = taken ] && [ "${SV}" = taken ]; then ok=1; fi
        ;;
    same)
        must="config check and serve say the same"
        if [ "${CV}" = "${SV}" ] && { [ "${CV}" = taken ] || [ "${CV}" = refused ]; }; then ok=1; fi
        ;;
    esac
    got="config check: ${CV}; serve: ${SV};${named}"
    if [ "${ok}" = 1 ]; then
        pass "${N} [${kind}] ${what} | must: ${must} | got: ${got}"
    else
        if [ "${CV}" != taken ]; then got="${got} check says: ${CSAID:0:300}"; fi
        if [ "${SV}" != taken ]; then got="${got} serve says: ${SSAID:0:300}"; fi
        fail "${N} [${kind}] ${what} | must: ${must} | got: ${got}"
        redact "$(cat "${W}/serve.log")" > "${OUT}/serve-case-${N}.log"
    fi
}
# also <ok:0|1> <what> <must> <got>: a further line of the last case.
also() {
    if [ "$1" = 1 ]; then pass "${N} $2 | must: $3 | got: $4"; else fail "${N} $2 | must: $3 | got: $4"; fi
}
started() { jq -R --raw-output "fromjson? | .fields | select(.message == \"$1\") | $2" "${W}/serve.log" 2> /dev/null | head -n 1; }
serve_logged() { grep --quiet --fixed-strings -- "$1" "${W}/serve.log"; }
warned() { jq --raw-output "$1 | join(\" / \")" "${W}/check.out" 2> /dev/null; }

echo "==> 0 nothing changed: without this, a refusal could be for another reason"
one taken - full "nothing changed"
[ "${HELD}" = true ] || { echo "     the rest needs this control: ending here"; finish; }
one taken - new "nothing changed"
[ "${HELD}" = true ] || { echo "     the rest needs this control: ending here"; finish; }

echo "==> A what needs more than loading the file"
for kind in full new; do
    one refused 'engines\.chromium\.browser_major|KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR' "${kind}" \
        "chromium major 156, an engine upgraded past the profiles" -e KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR=156
    one refused 'engines\.firefox\.browser_major|KAGE__ENGINES__FIREFOX__BROWSER_MAJOR' "${kind}" \
        "firefox major 150, one that has no profile any more" -e KAGE__ENGINES__FIREFOX__BROWSER_MAJOR=150
    one refused 'chrome_148' "${kind}" "probe profile chrome_148, removed in 3.0.0" -e KAGE__PROXIES__HEALTH__PROFILE=chrome_148
    one refused 'http\.ca_file' "${kind}" "http.ca_file names no file" -e KAGE__HTTP__CA_FILE=/nonexistent/ca.pem
    one refused 'http\.ca_file' "${kind}" "http.ca_file holds no certificate" -e KAGE__HTTP__CA_FILE=/etc/kage/policies/domains.yaml
    one refused 'echo_ca_file' "${kind}" "selftest.http.echo_ca_file names no file" -e KAGE__SELFTEST__HTTP__ECHO_CA_FILE=/nonexistent/ca.pem
    one refused 'echo_ca_file' "${kind}" "selftest.http.echo_ca_file holds no certificate" \
        -e KAGE__SELFTEST__HTTP__ECHO_CA_FILE=/etc/kage/policies/domains.yaml
done

echo "==> B what loading refuses, for serve too"
one refused 'database\.max_connections' full "database.max_connections 0" -e KAGE__DATABASE__MAX_CONNECTIONS=0
one refused 'server\.metrics_bind' full "metrics_bind equal to the API's address" -e KAGE__SERVER__METRICS_BIND=0.0.0.0:8080
one refused 'egress\.plain' full "egress.plain host under proxies" -e KAGE__EGRESS__PLAIN=host
one refused 'mix' new "personas.mix empty" -e 'KAGE__PERSONAS__MIX=[]'
one refused 'XX|static|country' new "a declared entry no persona can be made from" -e KAGE__PROXIES__STATIC_LIST=proxy-a:3128:u:p:XX
one refused 'nothing\.yaml' full "KAGE_CONFIG names no file" -e KAGE_CONFIG=/nonexistent/nothing.yaml

echo "==> C the edges of numbers and durations"
# group <what> <"NAME=value ..."> ...: all members at once; one by one when
# that does not hold.
group() {
    local what="$1" member pair all=()
    shift
    for member in "$@"; do for pair in ${member}; do all+=(-e "${pair}"); done; done
    one taken - full "${what}, all at once" "${all[@]}"
    [ "${HELD}" = false ] || return 0
    for member in "$@"; do
        all=()
        for pair in ${member}; do all+=(-e "${pair}"); done
        one taken - full "${what}: ${member}" "${all[@]}"
    done
}
group "lowest values" \
    "KAGE__ARTIFACTS__RETENTION_DAYS=1 KAGE__CACHE__MAX_TTL=1d" \
    "KAGE__ARTIFACTS__SWEEP_INTERVAL=1s" \
    "KAGE__PERSONAS__SWEEP_INTERVAL=1s" \
    "KAGE__PERSONAS__ARCHIVE_AFTER=0s" \
    "KAGE__PERSONAS__RETENTION_DAYS=1" \
    "KAGE__SESSIONS__IDLE_TTL=1s KAGE__SESSIONS__MAX_LIFETIME=1s KAGE__SESSIONS__SWEEP_INTERVAL=1s KAGE__SESSIONS__MAX_OPEN_PER_KEY=1" \
    "KAGE__PROXIES__SYNC_INTERVAL=1s" \
    "KAGE__PROXIES__HEALTH__INTERVAL=1s KAGE__PROXIES__HEALTH__MAX_CONCURRENT=1 KAGE__PROXIES__HEALTH__STARTUP_SPREAD=0s KAGE__PROXIES__HEALTH__JITTER=0" \
    "KAGE__PROXIES__HEALTH__GEO_INTERVAL=1m" \
    "KAGE__JOBS__LEASE=1s KAGE__JOBS__POLL_INTERVAL=10ms" \
    "KAGE__JOBS__MAX_RUNNING=1 KAGE__JOBS__MAX_ITEMS_IN_FLIGHT=1 KAGE__JOBS__WIND_DOWN=0s" \
    "KAGE__WEBHOOKS__POLL_INTERVAL=10ms KAGE__WEBHOOKS__TIMEOUT=100ms" \
    "KAGE__BANDWIDTH__FLUSH_INTERVAL=1s KAGE__BANDWIDTH__MONTHLY_CAP_GB=1" \
    "KAGE__SCHEDULER__MAX_BROWSER_SESSIONS=1 KAGE__SCHEDULER__MAX_HTTP_INFLIGHT=1 KAGE__SCHEDULER__MAX_CONTEXTS_PER_ENGINE=1 KAGE__SCHEDULER__CONTEXT_IDLE=1s" \
    "KAGE__SERVER__MAX_CONNECTIONS=1 KAGE__FORWARDER__MAX_CONNECTIONS=1 KAGE__SERVER__REQUEST_TIMEOUT=1s KAGE__SERVER__MAX_BODY_BYTES=1 KAGE__SERVER__METRICS_MAX_DOMAINS=0 KAGE__SERVER__SHUTDOWN_GRACE=0s"
one taken - full "database.max_connections 1" -e KAGE__DATABASE__MAX_CONNECTIONS=1
one taken - full "database.max_connections 2" -e KAGE__DATABASE__MAX_CONNECTIONS=2
group "highest values" \
    "KAGE__ARTIFACTS__RETENTION_DAYS=3650 KAGE__CACHE__MAX_TTL=3650d" \
    "KAGE__JOBS__RETENTION_DAYS=3650 KAGE__SERVER__AUDIT_RETENTION_DAYS=3650" \
    "KAGE__PERSONAS__RETENTION_DAYS=3650 KAGE__PERSONAS__ARCHIVE_AFTER=3650d KAGE__PERSONAS__UPGRADE_BACKUP_DAYS=3650" \
    "KAGE__ARTIFACTS__SWEEP_INTERVAL=3650d KAGE__PERSONAS__SWEEP_INTERVAL=3650d KAGE__SESSIONS__SWEEP_INTERVAL=3650d" \
    "KAGE__PROXIES__SYNC_INTERVAL=3650d KAGE__PROXIES__HEALTH__GEO_INTERVAL=3650d KAGE__PROXIES__HEALTH__HOST_IP_REFRESH=3650d KAGE__PROXIES__HEALTH__TIMEOUT=3650d KAGE__PROXIES__HEALTH__STARTUP_SPREAD=3650d KAGE__PROXIES__HEALTH__INTERVAL=1d" \
    "KAGE__SESSIONS__IDLE_TTL=3650d KAGE__SESSIONS__MAX_LIFETIME=3650d" \
    "KAGE__JOBS__LEASE=3650d KAGE__JOBS__MAX_AGE=3650d KAGE__JOBS__IDEMPOTENCY_TTL=3650d KAGE__JOBS__POLL_INTERVAL=1d" \
    "KAGE__WEBHOOKS__TIMEOUT=3650d KAGE__WEBHOOKS__FIRST_RETRY=3650d KAGE__WEBHOOKS__MAX_RETRY_AFTER=3650d KAGE__WEBHOOKS__POLL_INTERVAL=3650d KAGE__WEBHOOKS__MAX_RETRIES=10 KAGE__WEBHOOKS__BACKOFF_FACTOR=10" \
    "KAGE__SERVER__MAX_CONNECTIONS=4294967295 KAGE__SERVER__REQUESTS_PER_MINUTE=4294967295 KAGE__SERVER__REQUEST_TIMEOUT=3650d KAGE__SERVER__SHUTDOWN_GRACE=3650d" \
    "KAGE__JOBS__MAX_RUNNING=4294967295 KAGE__JOBS__MAX_ITEMS_IN_FLIGHT=4294967295 KAGE__JOBS__MAX_OPEN_PER_KEY=4294967295 KAGE__SESSIONS__MAX_OPEN_PER_KEY=4294967295" \
    "KAGE__SCHEDULER__MAX_BROWSER_SESSIONS=1000 KAGE__SCHEDULER__MAX_HTTP_INFLIGHT=1000 KAGE__SCHEDULER__MAX_CONTEXTS_PER_ENGINE=1000 KAGE__FORWARDER__MAX_CONNECTIONS=1000000 KAGE__DATABASE__MAX_CONNECTIONS=1000" \
    "KAGE__SCHEDULER__SYNC_WALL_TIME=3650d KAGE__SCHEDULER__CONTEXT_IDLE=3650d KAGE__BANDWIDTH__FLUSH_INTERVAL=3650d KAGE__DATABASE__CONNECT_TIMEOUT=3650d KAGE__SIDECAR__TIMEOUT=3650d KAGE__SIDECAR__CONNECT_TIMEOUT=3650d KAGE__HTTP__TIMEOUT=3650d" \
    "KAGE__SELFTEST__HTTP__INTERVAL=3650d KAGE__SELFTEST__BROWSER__INTERVAL=3650d KAGE__PERSONAS__WARMUP__MAX_WAIT=3650d"

echo "==> D addresses that meet each other (the image's API is 0.0.0.0:8080, the compose file's forwarder 0.0.0.0:8899)"
one same - full "metrics_bind 0.0.0.0:9464, the runbook's" -e KAGE__SERVER__METRICS_BIND=0.0.0.0:9464
one same - full "metrics_bind 127.0.0.1:8080 beside an API on 0.0.0.0:8080" -e KAGE__SERVER__METRICS_BIND=127.0.0.1:8080
one same - full "metrics_bind on the forwarder's address" -e KAGE__SERVER__METRICS_BIND=0.0.0.0:8899
one same - full "server.bind on the forwarder's address" -e KAGE__SERVER__BIND=0.0.0.0:8899

echo "==> E a database URL and a provider's key at their edges"
one same - full "database.url ends in ?sslmode=disable" -e "KAGE__DATABASE__URL=${DB_BASE}/e060?sslmode=disable"
one same - full "database.url with sslmode misspelt (requier)" -e "KAGE__DATABASE__URL=${DB_BASE}/e060?sslmode=requier"
one same - full "database.url with a password that holds a '#' as it is" \
    -e "KAGE__DATABASE__URL=postgres://kage:${PW_MARK}#x@postgres:5432/e060"
mkdir -p "${E}/ws"
printf '%s\n' "${KEY_MARK}" > "${E}/ws/key"
printf '%s\n\n' "${KEY_MARK}" > "${E}/ws/key-and-an-empty-line"
chmod -R a+rX "${E}/ws"
webshare=(-v "${E}/ws:/e060:ro" -e KAGE__WEBSHARE__BASE_URL=https://qa.kage.test:8443/api/)
one taken - new "a Webshare key from a file" "${webshare[@]}" -e KAGE__WEBSHARE__API_KEY_FILE=/e060/key
if [ "${CV}" = taken ] && [ "${SV}" = taken ]; then
    a="$(jq --raw-output .proxies.provider "${W}/check.out")" b="$(started 'proxy pool configured' .provider)"
    also "$([ "${a}" = "${b}" ] && echo 1 || echo 0)" "the provider in force" "serve has the one config check names" "config check: ${a}; serve: ${b:-nothing}"
fi
one same - new "the same key, the file ending in an empty line" "${webshare[@]}" -e KAGE__WEBSHARE__API_KEY_FILE=/e060/key-and-an-empty-line

echo "==> F policy folders at their edges"
P="${E}/p"
policies_new() {
    rm -rf "${P}"
    mkdir -p "${P}"
    cp "${QA_REPO}"/policies/*.yaml "${P}/"
}
# policy <refused|taken> <key|-> <what>: of the folder ${P} as it is now.
policy() {
    local want="$1" key="$2" what="$3" a b
    chmod -R a+rX "${P}"
    one "${want}" "${key}" full "${what}" -v "${P}:/e060:ro" -e KAGE__POLICIES__DIR=/e060
    if [ "${want}" = taken ] && [ "${CV}" = taken ] && [ "${SV}" = taken ]; then
        a="$(jq --raw-output '.policies | "\(.domains) \(.pacing_profiles | length) \(.signature_rules) \(.consent_platforms)"' "${W}/check.out")"
        b="$(started 'policies loaded' '"\(.domains) \(.pacing_profiles) \(.signature_rules) \(.consent_platforms)"')"
        also "$([ "${a}" = "${b}" ] && echo 1 || echo 0)" "${what}: domains, profiles, signatures, consent platforms" \
            "the start's log counts what config check counts" "config check: ${a}; serve: ${b:-nothing}"
    fi
}
policies_new; policy taken - "the shipped folder"
policies_new; : > "${P}/domains.yaml"; policy taken - "domains.yaml empty"
policies_new; printf '# nothing yet\n---\nnull\n' > "${P}/domains.yaml"; policy taken - "domains.yaml a comment, a marker and null"
policies_new; : > "${P}/pacing-profiles.yaml"; policy refused 'pacing-profiles' "pacing-profiles.yaml empty"
policies_new; : > "${P}/block-signatures.yaml"; policy refused 'block-signatures' "block-signatures.yaml empty"
policies_new; : > "${P}/consent-dialogs.yaml"; policy taken - "consent-dialogs.yaml empty"
policies_new; rm "${P}/consent-dialogs.yaml"; policy taken - "consent-dialogs.yaml absent"
policies_new; printf 'domains:\n  page-a.test: { cache: { max_ttl: 25h } }\n' > "${P}/domains.yaml"
policy refused 'max_ttl' "a domain's cache.max_ttl past the configuration's 1d"
policies_new; printf 'domains:\n  page-a.test: { pacing: nosuchprofile }\n' > "${P}/domains.yaml"
policy refused 'nosuchprofile' "a domain names a pacing profile there is not"
policies_new; printf 'domains:\n  page-a.test: { cooldowns: { rate_limited: 3651d } }\n' > "${P}/domains.yaml"
policy refused 'domains\.yaml' "a cooldown of 3651d"
one refused 'nowhere|domains\.yaml' full "policies.dir names no folder" -e KAGE__POLICIES__DIR=/nowhere

echo "==> G what config check warns of, and what the start says"
both_warn() { # both_warn <what> <text in config check's warnings> <jq of the warnings> <text in serve's log>
    local in_check=0 in_serve=0
    grep --quiet --fixed-strings -- "$2" <<< "$(warned "$3")" && in_check=1
    serve_logged "$4" && in_serve=1
    also "$([ "${in_check}${in_serve}" = 11 ] && echo 1 || echo 0)" "$1" "config check warns and the start says it" \
        "config check warns: ${in_check}; the start says it: ${in_serve}"
}
list=$'proxy-a:3128:provider-a:e2e-only-a:DE\nproxy-b:3128:provider-b:e2e-only-b'
one taken - full "a declared list with an entry without a country" -e "KAGE__PROXIES__STATIC_LIST=${list}"
both_warn "the plain exit" "name no country" .proxies.warnings "entries of the declared proxy list name no country"
one taken - full "egress.mode direct with a provider configured" -e KAGE__EGRESS__MODE=direct
both_warn "the idle pool" "the pool is idle" .egress.warnings "the pool is idle"
one taken - new "a list at a URL without a country" \
    -e $'KAGE__LIST_URL__SOURCES=sources:\n  - {name: exits, url: "https://qa.kage.test:8443/list"}\n'
both_warn "the source without a country" "list_url.sources without a country" .proxies.warnings "sources of list_url.sources name no country"
a="$(jq --raw-output .proxies.provider "${W}/check.out" 2> /dev/null)" b="$(started 'proxy pool configured' .provider)"
also "$([ "${a}" = "${b}" ] && echo 1 || echo 0)" "the provider in force" "serve has the one config check names" "config check: ${a}; serve: ${b:-nothing}"
one taken - new "egress.mode direct with neither a country nor a lookup" \
    -e KAGE__EGRESS__MODE=direct -e KAGE__PROXIES__HEALTH__GEO_URL=null
both_warn "no host persona" "no host persona can be made" .egress.warnings "host's place could not be looked up"

echo "==> no secret on either side"
also "$([ -z "${SECRETS_SHOWN}" ] && echo 1 || echo 0)" "over all ${N} cases" "neither side prints a secret" "cases that did:${SECRETS_SHOWN:- none}"
note "cases: ${N}"
finish
