#!/usr/bin/env bash
# try: each secret of docs/runbooks/rotating-keys.md rotated as its row says; what works after each step
# limit: 55m
# needs: image:grafana/grafana:13.2.4@sha256:dbbc38ea21103cefb50396340cd88afec779c7e070b0a7bf5a75b4ce46651d3f
#
# The commands are taken out of the document by this script: the head's `up`
# and the commands in the cells of its table.
#
# Where it differs from an operator, and why:
#  - `docker compose --file deploy/compose.yaml` is run as this world's compose
#    (its files and project name), with a time limit; `exec` gets -T (no
#    terminal here);
#  - "the new value in deploy/.env" goes to the shell, which compose puts
#    before that file: the file is shared by every try of the job;
#  - "at the provider" (the proxies' passwords) is the world's three proxies
#    started again with another --pass;
#  - the world's own list is in KAGE__PROXIES__STATIC_LIST, set by an overlay;
#    for the file form it is emptied and KAGE_STATIC_LIST_FILE names the file;
#  - the world's webhooks.first_retry is 2 s (30 s), so every wait for a receiver
#    is a fifteenth of an operator's;
#  - reputation.base_url names a host of the world that answers nobody;
#  - Grafana is started alone (--no-deps): no Prometheus, no Jaeger;
#  - Webshare is a fake (tests/qa/infra/level0/webshare0.mjs) behind https,
#    in a second world, taking the keys a file names; its CA is http.ca_file.
#
# Left to what shows it already: a revoked key's 401 and a rotation through the
# API (crates/kage-api/tests/admin.rs), a rotation at the command line beside a
# server (crates/kage/tests/key_cli.rs, tests/qa3/operator/063.sh), the URL of
# a served list (tests/qa3/operator/054.sh), a webhook's own secret signing its
# job's deliveries (crates/kage-api/tests/jobs.rs).
set -uo pipefail
source "${QA3}/lib.sh"

DOC="${QA_REPO}/docs/runbooks/rotating-keys.md"
work="$(mktemp --directory)"
chmod 755 "${work}"
trap 'sudo rm -rf "${work}"' EXIT

# --- what is said, never with a secret ------------------------------------

: > "${work}/secrets"
printf '%s\n' 's|kage_[A-Za-z0-9_-]\{20,\}|kage_<token>|g' > "${work}/scrub.sed"
keep_secret() {
    [ -n "$1" ] || return 0
    printf '%s\n' "$1" >> "${work}/secrets"
    printf 's|%s|<secret>|g\n' "$1" >> "${work}/scrub.sed"
}
# A token is kage_, 32 hex digits, _ and the secret.
keep_token() { keep_secret "$1"; keep_secret "${1:38}"; }
scrub() { sed --file="${work}/scrub.sed"; }
one_line() { scrub | tr '\n' ' ' | tr -s ' ' | head -c 500; }
# t <no> <what> <must> <got> <yes when it holds>
t() {
    local line
    line="$1 $2 | must: $3 | got: $(printf '%s' "$4" | one_line)"
    if [ "$5" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <no> <what> <must, in words> <got> <wanted>
is() { t "$1" "$2" "$3" "$4" "$([ "$4" = "$5" ] && echo yes)"; }
yes_if() { if "$@" > /dev/null 2>&1; then echo yes; else echo no; fi; }
new_hex() { head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }
env_of() { sed --quiet "s/^$1=//p" "${QA_REPO}/deploy/.env" | tail -n 1; }
# waited <seconds> <command ...>: asks until the command succeeds.
waited() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 2
    done
}

# --- the document ---------------------------------------------------------

row() { grep --max-count=1 "^| $1" "${DOC}"; }
# span <text> <start>: the first code span of the text that starts so, as a
# shell reads it (in a table a pipe is written \|).
span() { grep --only-matching "\`$2[^\`]*\`" <<< "$1" | head -n 1 | sed 's/^`//; s/`$//; s/\\|/|/g'; }
need() {
    [ -n "$2" ] && return 0
    touch "${OUT}/.broken"
    echo "BROKEN rotating-keys.md has no $1"
    exit 2
}
UP_LINE="$(span "$(cat "${DOC}")" 'docker compose --file deploy/compose.yaml up')"
ROTATE_LINE="$(span "$(row 'An API key |')" 'kage key rotate')"
TOKEN_LINE="$(span "$(row 'The sidecar token')" 'head -c 32')"
DB_LINE="$(span "$(row 'The database password')" 'docker compose')"
GRAFANA_LINE="$(span "$(row 'The Grafana admin')" 'docker compose')"
need "up command" "${UP_LINE}"
need "key rotate command" "${ROTATE_LINE}"
need "sidecar token command" "${TOKEN_LINE}"
need "database command" "${DB_LINE}"
need "Grafana command" "${GRAFANA_LINE}"

# typed <the document's command>: as this world's compose.
typed() {
    local from='docker compose --file deploy/compose.yaml' line
    line="${1/"${from}"/"timeout 600 bash /scripts/qa/stack.sh dc ${WORLD}"}"
    eval "${line}" < /dev/null
}

cid() { _container "$1" < /dev/null; }
snapshot() {
    local s
    for s in kage browser-chromium browser-firefox postgres; do echo "$s=$(cid "$s")"; done
}
# anew <snapshot file>: the services whose container is another one now.
anew() {
    local s was out=''
    while IFS='=' read -r s was; do
        [ "$(cid "$s")" = "${was}" ] || out="${out}${s} "
    done < "$1"
    echo "${out:-nothing}" | sed 's/ $//'
}
ANEW=''
# up_typed <no> <row>: the head's command; ANEW says what it made anew.
up_typed() {
    local rc ready
    keep_logs > /dev/null 2>&1
    snapshot > "${work}/before"
    typed "${UP_LINE}" > "${work}/up.log" 2>&1
    rc=$?
    ANEW="$(anew "${work}/before")"
    t "$1" "$2: the head's up succeeds" "exit 0" "exit ${rc}, made anew: ${ANEW} $([ "${rc}" = 0 ] || tail -n 6 "${work}/up.log")" "$([ "${rc}" = 0 ] && echo yes)"
    ready="$(yes_if waited 240 _ready 3)"
    t "$1r" "$2: ready with three personas" "/readyz 200" "$([ "${ready}" = yes ] && echo ready || echo 'not within 240 s')" "${ready}"
}

told() { echo "HTTP ${STATUS} $(value '[.outcome, .reason, .code] | map(select(. != null)) | join(" ")')"; }
ok_page() { [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]; }
read_l2() { fetch "${SITE}/landing" 2 "\"cache_ttl_s\":0,\"persona\":{\"engines\":[\"$1\"]}"; }
read_l0() { fetch "$1" 0 '"cache_ttl_s":0'; }
proxy_ids() { cli proxy list --json < /dev/null 2> /dev/null | jq --raw-output '[.proxies[] | select(.state != "retired") | .id] | sort | join(" ")'; }
persona_ids() { cli persona list --json < /dev/null 2> /dev/null | jq --raw-output '[.personas[].id] | sort | join(" ")'; }
# live_dead: what `kage proxy health --no-sync` says now.
live_dead() { cli proxy health --no-sync --json < /dev/null 2> /dev/null | jq --raw-output '"live \(.live), dead \(.dead)"'; }
job_of() { call GET "/v1/jobs/$1" '' "${2:-$(client)}"; }
job_state() { job_of "$1" "${2:-$(client)}"; value .state; }
ended() { job_state "$1" "${2:-$(client)}" | grep --quiet --extended-regexp '^(succeeded|partial|failed|cancelled)$'; }
deliveries() { job_of "$1"; value '[.webhook.deliveries[] | "\(.state) attempts=\(.attempts) error=\(.last_error) next=\(.next_attempt_at)"] | join("; ")'; }

up || exit 3
keep_secret "$(env_of KAGE_SIDECAR_TOKEN)"
keep_secret "$(env_of KAGE_MASTER_KEY)"
keep_secret "$(env_of KAGE_POSTGRES_PASSWORD)"
keep_secret "${HOOK_SECRET}"
keep_token "$(admin)"
keep_token "$(client)"

page '{"path":"/quick","body":"<h1>Quick</h1><p>A page with a few words on it.</p>"}'
page '{"path":"/idem","body":"<h1>Once</h1><p>Asked for under one Idempotency-Key.</p>"}'
page '{"path":"/slow","body":"<h1>Slow</h1><p>A page that takes its time.</p>","delay_ms":15000}'

# =========================================================================
echo "==> rows 1 and 2: an API key"
cli key create --name qa078-rotated --scope fetch --scope jobs --json < /dev/null > "${work}/key.json" 2> "${work}/key.err"
K_ID="$(jq --raw-output '.id // empty' "${work}/key.json")"
K_OLD="$(jq --raw-output '.token // empty' "${work}/key.json")"
keep_token "${K_OLD}"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${PAGES}/quick?k=1\"],\"defaults\":{\"level\":0}}" "${K_OLD}"
K_JOB="$(value '.id // empty')"
waited 60 ended "${K_JOB}" "${K_OLD}"
is 1.0 "before: the key starts a job" "succeeded" "$(job_state "${K_JOB}" "${K_OLD}")" succeeded

line="${ROTATE_LINE/"<id>"/"${K_ID}"}"
eval "cli ${line#kage }" < /dev/null > "${work}/rotated" 2> "${work}/rotate.err"
rc=$?
K_NEW="$(grep --only-matching 'kage_[A-Za-z0-9_-]*' "${work}/rotated" | tail -n 1)"
keep_token "${K_NEW}"
t 1.1 "the row's command gives a token of the same key" "exit 0, another token, the same key id" \
    "exit ${rc}, $([ -n "${K_NEW}" ] && [ "${K_NEW}" != "${K_OLD}" ] && echo 'another token' || echo 'no new token'); $(head -n 1 "${work}/rotated")" \
    "$([ "${rc}" = 0 ] && [ -n "${K_NEW}" ] && [ "${K_NEW}" != "${K_OLD}" ] && [ "${K_NEW:0:38}" = "${K_OLD:0:38}" ] && echo yes)"
job_of "${K_JOB}" "${K_OLD}"
is 1.2 "the old token is dead at once" "401 invalid_key" "${STATUS} $(value .code)" "401 invalid_key"
job_of "${K_JOB}" "${K_NEW}"
is 1.3 "the holder of the new one still has the key's job" "200, the job" "${STATUS} $(value .id)" "200 ${K_JOB}"
rows="$(sql "SELECT count(*) FROM requests WHERE api_key_id = '${K_ID}'")"
t 2.1 "what a key did is read in the requests table by api_key_id" "at least one row" "${rows} rows" "$([ "${rows:-0}" -ge 1 ] 2> /dev/null && echo yes)"
call GET /v1/admin/audit '' "$(admin)"
t 2.2 "the rotation is in GET /v1/admin/audit" "an event key.rotate of this key" \
    "HTTP ${STATUS}" "$(jq --arg id "${K_ID}" '[.. | objects | select(.action? == "key.rotate" and .target? == $id)] | length > 0' <<< "${BODY}" 2> /dev/null | sed 's/true/yes/')"
skip "2 a revoked key's 401 key_disabled: crates/kage-api/tests/admin.rs"

# =========================================================================
echo "==> row 4: the master key"
HOOK="{\"url\":\"${HOOKS}/qa078\",\"secret\":\"${HOOK_SECRET}\"}"
hook_job() { # <urls as json>
    call POST /v1/jobs "{\"type\":\"batch\",\"urls\":$1,\"defaults\":{\"level\":0},\"webhook\":${HOOK}}"
    JOB="$(value '.id // empty')"
    [ -n "${JOB}" ] || note "no job: $(told)"
}
delivered() { hooks_seen | jq --exit-status --arg id "$1" 'any(.[]; .verified and .answered == 204 and .body.job.id == $id)'; }

hook_job "[\"${PAGES}/quick?w=0\"]"
W0="${JOB}"
waited 90 delivered "${W0}"
t 4.0 "before: a job's webhook is delivered (the receiver's first answer is a 503)" "delivered" "$(deliveries "${W0}")" "$(yes_if delivered "${W0}")"

IDEM_BODY="{\"type\":\"batch\",\"urls\":[\"${PAGES}/idem\"],\"defaults\":{\"level\":0}}"
REPLAYED=''
idem() {
    STATUS="$(curl --silent --max-time 30 --request POST --dump-header "${work}/idem.h" --output "${work}/idem.b" \
        --write-out '%{http_code}' --header "Authorization: Bearer $(client)" --header 'Content-Type: application/json' \
        --header 'Idempotency-Key: qa078-across-the-rotation' --data-binary "${IDEM_BODY}" "$(base)/v1/jobs")"
    BODY="$(cat "${work}/idem.b" 2> /dev/null)"
    REPLAYED="$(tr -d '\r' < "${work}/idem.h" | sed --quiet 's/^[Ii]dempotency-[Rr]eplayed: //p')"
}
idem
IDEM_JOB="$(value '.id // empty')"
waited 60 ended "${IDEM_JOB}"
idem
is 4.1 "before: the same submission under the same Idempotency-Key is the same job" "200, replayed, the same id" \
    "${STATUS} replayed=${REPLAYED} $(value '.id // .code')" "200 replayed=true ${IDEM_JOB}"

call POST /v1/sessions '{"persona":{"engines":["firefox"]},"domain":"page-f.test"}'
SID="$(value '.id // empty')"
HANDLE="$(value '.persona.id // empty')"
note "a session of the client's key: ${STATUS}, persona ${HANDLE}"
for engine in chromium firefox; do
    read_l2 "${engine}"
    t "4.2-${engine}" "before: a page at level 2, which opens the persona's browser" "ok" "$(told)" "$(yes_if ok_page)"
done
PROXIES0="$(proxy_ids)"
PERSONAS0="$(persona_ids)"

# Five jobs with a webhook each, on a site each, still open when the key changes.
OPEN_JOBS=()
for site in a b c d e; do
    urls="$(jq --null-input --compact-output --arg base "http://page-${site}.test:8091/slow?n=" '[range(1;7) | $base + tostring]')"
    hook_job "${urls}"
    OPEN_JOBS+=("${JOB}")
done

NEW_MASTER="$(new_hex 32)"
keep_secret "${NEW_MASTER}"
setting "KAGE_MASTER_KEY=${NEW_MASTER}"
up_typed 4.3 "master key"

still=0
for id in "${OPEN_JOBS[@]}"; do ended "${id}" || still=$((still + 1)); done
note "${still} of the five jobs with a webhook were still open after the restart"
[ "${still}" -ge 3 ] || not_met "4: jobs still open across the restart (${still} of 5)"

# Asked first: a session ends after ten idle minutes.
call GET "/v1/sessions/${SID}"
is 4.10 "the key's name for its session's persona (spec, results: persona.id is stable for one key)" "${HANDLE}" \
    "$(value '.persona.id // .code')" "${HANDLE}"
for engine in chromium firefox; do
    begun="${SECONDS}"
    read_l2 "${engine}"
    first="$(told)"
    holds="$(yes_if ok_page)"
    t "4.4-${engine}" "right after: a persona's browser reads a page at level 2" "ok" "${first}" "${holds}"
    if [ "${holds}" != yes ]; then
        again() { read_l2 "${engine}"; ok_page; }
        if waited 420 again; then note "${engine}: it works again after $((SECONDS - begun)) s"; else note "${engine}: not within 420 s: $(told)"; fi
    fi
done
opened="$(cli proxy list --reveal-username --json < /dev/null 2> /dev/null | jq --raw-output '[.proxies[].username] | sort | join(" ")')"
is 4.5 "the list is the source: every stored credential opens under the new key" "three user names" "${opened}" "provider-a provider-b provider-c"
is 4.6 "every proxy is probed and usable" "live 3, dead 0" "$(live_dead)" "live 3, dead 0"
for n in 1 2 3; do
    read_l0 "http://page-f.test:8091/quick?after-master=${n}"
    t "4.7-${n}" "a page at level 0 through the pool" "ok" "$(told)" "$(yes_if ok_page)"
done
is 4.8 "the same proxies" "as before" "$(proxy_ids)" "${PROXIES0}"
is 4.9 "the same personas" "as before" "$(persona_ids)" "${PERSONAS0}"
idem
is 4.11 "the submission sent again with its Idempotency-Key (api.md: 200 with the job it made)" "200, replayed, ${IDEM_JOB}" \
    "${STATUS} replayed=${REPLAYED} $(value '.id // .code')" "200 replayed=true ${IDEM_JOB}"

states=''
good=0
for id in "${OPEN_JOBS[@]}"; do
    waited 400 ended "${id}"
    state="$(job_state "${id}")"
    states="${states}${state} "
    [ "${state}" = succeeded ] && good=$((good + 1))
done
is 4.12 "the jobs open at the change run to their end" "5 succeeded" "${states}" "succeeded succeeded succeeded succeeded succeeded "
sleep 5
log=''
unreadable=0
pending=0
for id in "${OPEN_JOBS[@]}"; do
    one="$(deliveries "${id}")"
    log="${log}[${one}] "
    grep --quiet 'error=secret_unreadable' <<< "${one}" && unreadable=$((unreadable + 1))
    grep --quiet '^pending' <<< "${one}" && pending=$((pending + 1))
done
t 4.13 "the table: the deliveries of jobs open at the change fail" "at least one failed, secret_unreadable" \
    "${unreadable} unreadable, ${pending} still pending: ${log}" "$([ "${unreadable}" -ge 1 ] && echo yes)"

# "or create those jobs again": the same receiver, a job made under the new key.
hook_job "[\"${PAGES}/quick?w=again\"]"
AGAIN="${JOB}"
waited 90 ended "${AGAIN}"
begun="${SECONDS}"
waited 90 delivered "${AGAIN}"
arrived="$(yes_if delivered "${AGAIN}")"
t 4.14 "the table: a job created again is delivered to the receiver, which is well" "delivered within 90 s of its end" \
    "after $((SECONDS - begun)) s: $(deliveries "${AGAIN}")" "${arrived}"
note "webhook attempts of the server's log after the change:"
klog kage | grep --fixed-strings 'webhook attempt' | jq --raw-input --raw-output 'fromjson? | (.fields // .) | "\(.event) attempt=\(.attempt) status=\(.status) error=\(.error) \(.result)"' 2> /dev/null | tail -n 12 | scrub | sed 's/^/     | /'

# =========================================================================
echo "==> row 9: the database password"
OLD_DB="$(env_of KAGE_POSTGRES_PASSWORD)"
NEW_DB="$(new_hex 24)"
keep_secret "${NEW_DB}"
line="${DB_LINE/"<new>"/"${NEW_DB}"}"
line="${line/" exec "/" exec -T "}"
typed "${line}" > "${work}/alter" 2>&1
rc=$?
t 9.1 "the row's ALTER USER command works as written" "exit 0, ALTER ROLE" "exit ${rc}: $(cat "${work}/alter")" \
    "$([ "${rc}" = 0 ] && grep --quiet 'ALTER ROLE' "${work}/alter" && echo yes)"
setting "KAGE_POSTGRES_PASSWORD=${NEW_DB}"
up_typed 9.2 "database password"
t 9.3 "kage is recreated" "kage made anew" "${ANEW}" "$(grep --quiet '^kage\b' <<< "${ANEW}" && echo yes)"
job_of "${W0}"
is 9.4 "the data is there: a key and a job of before" "200, the job" "${STATUS} $(value .id)" "200 ${W0}"
is 9.5 "the same personas" "as before" "$(persona_ids)" "${PERSONAS0}"
read_l0 "http://page-f.test:8091/quick?after-db=1"
t 9.6 "a page is read and stored" "ok" "$(told)" "$(yes_if ok_page)"
over_tcp() { # <password>
    dc exec -T -e "PGPASSWORD=$1" postgres psql --host postgres --username kage --dbname kage --no-align --tuples-only --command 'select 1' < /dev/null 2> /dev/null
}
is 9.7 "Postgres takes the new password and not the old one" "new: 1, old: nothing" "new: $(over_tcp "${NEW_DB}"), old: $(over_tcp "${OLD_DB}")" "new: 1, old: "

# =========================================================================
echo "==> row 6: the static proxy list"
PA='' PB='' PC=''
passwords() {
    PA="$(new_hex 12)" PB="$(new_hex 12)" PC="$(new_hex 12)"
    keep_secret "${PA}"
    keep_secret "${PB}"
    keep_secret "${PC}"
}
the_list() { printf 'proxy-a:3128:provider-a:%s:DE\nproxy-b:3128:provider-b:%s:DE\nproxy-c:3128:provider-c:%s:DE\n' "${PA}" "${PB}" "${PC}"; }
command_of() { # <proxy> <new password>: its command with that password
    docker inspect --format '{{json .Config.Cmd}}' "$(cid "$1")" | jq --compact-output --arg pw "$2" '(index("--pass") + 1) as $i | .[$i] = $pw'
}
at_the_provider() {
    local a b c
    a="$(command_of proxy-a "${PA}")" b="$(command_of proxy-b "${PB}")" c="$(command_of proxy-c "${PC}")"
    jq --null-input --argjson a "${a}" --argjson b "${b}" --argjson c "${c}" \
        '{services: {"proxy-a": {command: $a}, "proxy-b": {command: $b}, "proxy-c": {command: $c}}}' > "$(run_dir)/overlay-94-proxies.yaml"
    timeout 200 bash /scripts/qa/stack.sh dc "${WORLD}" up --detach --no-deps --wait proxy-a proxy-b proxy-c > "${work}/proxies.log" 2>&1 \
        || not_met "6: the proxies with new passwords did not come up"
}

echo "--- the list in KAGE__PROXIES__STATIC_LIST"
passwords
at_the_provider
setting "KAGE__PROXIES__STATIC_LIST=$(the_list)"
up_typed 6.1 "list in the variable"
is 6.2 "each proxy is probed with its new credential" "live 3, dead 0" "$(live_dead)" "live 3, dead 0"
read_l0 "http://page-d.test:8091/quick?list=variable"
t 6.3 "a page at level 0 through the pool" "ok" "$(told)" "$(yes_if ok_page)"
is 6.4 "the same proxies" "as before" "$(proxy_ids)" "${PROXIES0}"
is 6.5 "the same personas" "as before" "$(persona_ids)" "${PERSONAS0}"

echo "--- the list in a file (KAGE_STATIC_LIST_FILE, as proxies.md has it)"
the_list > "${work}/list"
sudo chown 65532 "${work}/list"
sudo chmod 0400 "${work}/list"
setting KAGE__PROXIES__STATIC_LIST=
setting "KAGE_STATIC_LIST_FILE=${work}/list"
up_typed 6.6 "switch to the file"
is 6.7 "before: the pool from the file" "live 3, dead 0" "$(live_dead)" "live 3, dead 0"
passwords
at_the_provider
# Written in place: the same file for the mount.
the_list | sudo tee "${work}/list" > /dev/null
up_typed 6.8 "list in a file"
note "after the row's three steps, up made anew: ${ANEW}"
read_l0 "http://page-a.test:8091/quick?list=file"
t 6.9 "after up: a page at level 0 through the pool" "ok" "$(told)" "$(yes_if ok_page)"
is 6.10 "after up: each proxy is probed with its new credential and works" "live 3, dead 0" "$(live_dead)" "live 3, dead 0"
cli proxy list --sync < /dev/null > "${work}/sync" 2>&1
note "kage proxy list --sync, which the row does not name: $(tail -n 2 "${work}/sync" | one_line)"
is 6.11 "after a sync by hand: each proxy works" "live 3, dead 0" "$(live_dead)" "live 3, dead 0"
sleep 16
read_l0 "http://page-b.test:8091/quick?list=synced"
t 6.12 "after a sync by hand: a page at level 0" "ok" "$(told)" "$(yes_if ok_page)"
is 6.13 "the same proxies" "as before" "$(proxy_ids)" "${PROXIES0}"
is 6.14 "the same personas" "as before" "$(persona_ids)" "${PERSONAS0}"

# =========================================================================
echo "==> row 11: the AbuseIPDB key"
setting KAGE__REPUTATION__BASE_URL=https://try-b.test/
ABUSE_OLD="$(new_hex 40)"
keep_secret "${ABUSE_OLD}"
setting "KAGE_ABUSEIPDB_KEY=${ABUSE_OLD}"
up_typed 11.0 "a first AbuseIPDB key"
ABUSE_NEW="$(new_hex 40)"
keep_secret "${ABUSE_NEW}"
setting "KAGE_ABUSEIPDB_KEY=${ABUSE_NEW}"
up_typed 11.1 "AbuseIPDB key"
has_env() { docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(cid kage)" | grep --quiet --fixed-strings --line-regexp "$1"; }
t 11.2 "up recreates kage with the new key" "the new key in kage's environment" "made anew: ${ANEW}" "$(yes_if has_env "KAGE__REPUTATION__ABUSEIPDB_KEY=${ABUSE_NEW}")"
skip "11 a new key made at AbuseIPDB and a lookup with it: no way out"

# =========================================================================
echo "==> row 10: the Grafana admin"
GF=(--file deploy/compose.observability.yaml --profile observability)
gf_up() { timeout 600 bash /scripts/qa/stack.sh dc "${WORLD}" "${GF[@]}" up --detach --no-deps --wait --wait-timeout 500 grafana > "${work}/grafana.log" 2>&1; }
signs_in() { curl --silent --max-time 20 --output /dev/null --write-out '%{http_code}' --user "admin:$1" http://127.0.0.1:3000/api/org; }
takes() { [ "$(signs_in "$1")" = 200 ]; }
G_OLD="$(env_of KAGE_GRAFANA_ADMIN_PASSWORD)"
keep_secret "${G_OLD}"
gf_up || not_met "10: Grafana did not come up: $(tail -n 5 "${work}/grafana.log" | one_line)"
waited 180 takes "${G_OLD}"
is 10.0 "before: Grafana takes the password of deploy/.env" "200" "$(signs_in "${G_OLD}")" 200
G_NEW="$(new_hex 16)"
keep_secret "${G_NEW}"
line="${GRAFANA_LINE/"<new>"/"${G_NEW}"}"
line="${line/" exec "/" exec -T "}"
typed "${line}" > "${work}/grafana.cli" 2>&1
rc=$?
t 10.1 "the row's reset-admin-password command works as written" "exit 0" "exit ${rc}: $(tail -n 4 "${work}/grafana.cli")" "$([ "${rc}" = 0 ] && echo yes)"
is 10.2 "the new password signs in" "200" "$(signs_in "${G_NEW}")" 200
is 10.3 "the old one does not" "401" "$(signs_in "${G_OLD}")" 401
setting "KAGE_GRAFANA_ADMIN_PASSWORD=${G_NEW}"
gf_up || note "grafana's second up: $(tail -n 5 "${work}/grafana.log" | one_line)"
waited 180 takes "${G_NEW}"
is 10.4 "after up with the observability file: the new password still signs in" "200" "$(signs_in "${G_NEW}")" 200

# =========================================================================
echo "==> row 3: the sidecar token"
page '{"path":"/set","headers":{"content-type":"text/html; charset=utf-8","set-cookie":"kept=yes; Max-Age=86400; Path=/"},"body":"<h1>Set</h1><p>This page sets a cookie for a day.</p>"}'
page '{"path":"/back-c","body":"<h1>Back</h1><p>The same visitor again.</p>"}'
page '{"path":"/back-f","body":"<h1>Back</h1><p>The same visitor again.</p>"}'
page '{"path":"/again-c","body":"<h1>Again</h1><p>After the token changed.</p>"}'
page '{"path":"/again-f","body":"<h1>Again</h1><p>After the token changed.</p>"}'
page '{"path":"/slow4","body":"<h1>Slow</h1><p>A page that takes a moment.</p>","delay_ms":4000}'
cookie_came() { pages_seen | jq --exit-status --arg url "$1" 'any(.[]; .url == $url and ((.headers.cookie // "") | contains("kept=yes")))'; }
visit() { fetch "$1" 2 "\"session_id\":\"$2\""; }

declare -A SITE_OF=([chromium]=page-a [firefox]=page-b) SESSION
for engine in chromium firefox; do
    e="${engine:0:1}"
    host="http://${SITE_OF[$engine]}.test:8091"
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${SITE_OF[$engine]}.test\"}"
    SESSION[$engine]="$(value '.id // empty')"
    visit "${host}/set" "${SESSION[$engine]}"
    set_told="$(told)"
    visit "${host}/back-${e}" "${SESSION[$engine]}"
    t "3.0-${engine}" "before: the persona's browser keeps a cookie" "ok, the cookie sent back" "${set_told}, then $(told)" "$(yes_if cookie_came "/back-${e}")"
done
urls="$(jq --null-input --compact-output '[range(1;7) | "http://page-c.test:8091/slow4?n=" + tostring]')"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":${urls},\"defaults\":{\"level\":2}}"
ACROSS="$(value '.id // empty')"
page_c_asked() { [ "$(pages_seen | jq '[.[] | select(.url | startswith("/slow4"))] | length')" -ge 1 ]; }
waited 60 page_c_asked || not_met "3: the job's first page was not asked for"

OLD_SIDE="$(env_of KAGE_SIDECAR_TOKEN)"
NEW_SIDE="$(eval "${TOKEN_LINE}")"
keep_secret "${NEW_SIDE}"
t 3.1 "the row's command makes a value" "64 hex digits" "${#NEW_SIDE} characters" "$(grep --quiet --extended-regexp '^[0-9a-f]{64}$' <<< "${NEW_SIDE}" && echo yes)"
setting "KAGE_SIDECAR_TOKEN=${NEW_SIDE}"
up_typed 3.2 "sidecar token"
t 3.3 "kage and both sidecars are recreated together" "kage browser-chromium browser-firefox" "${ANEW}" \
    "$(grep --quiet '^kage browser-chromium browser-firefox' <<< "${ANEW}" && echo yes)"
side_status() { # <sidecar> <token>: what its /v1/health answers to it
    dc exec -T -e "T=$2" "$1" node -e "fetch('http://127.0.0.1:8090/v1/health',{headers:{'x-kage-sidecar-token':process.env.T}}).then((r)=>console.log(r.status),()=>console.log('no answer'))" < /dev/null 2> /dev/null
}
for engine in chromium firefox; do
    is "3.4-${engine}" "the sidecar takes the new token and not the old one" "new 200, old 401" \
        "new $(side_status "browser-${engine}" "${NEW_SIDE}"), old $(side_status "browser-${engine}" "${OLD_SIDE}")" "new 200, old 401"
done
# Firefox first: its session is not left idle while the other one is tried twice.
for engine in firefox chromium; do
    e="${engine:0:1}"
    host="http://${SITE_OF[$engine]}.test:8091"
    visit "${host}/again-${e}" "${SESSION[$engine]}"
    holds="$(yes_if ok_page)"
    got="$(told)"
    if [ "${holds}" != yes ]; then
        sleep 45
        visit "${host}/again-${e}" "${SESSION[$engine]}"
        got="${got}; 45 s later $(told); 'SingletonLock' lines in the sidecar's log: $(klog "browser-${engine}" | grep --count SingletonLock) (F515 when not 0)"
    fi
    t "3.5-${engine}" "the persona's context opens again at its next page" "ok" "${got}" "${holds}"
    t "3.6-${engine}" "from its profile: the cookie of before is sent" "the cookie sent" "$(told)" "$(yes_if cookie_came "/again-${e}")"
done
waited 600 ended "${ACROSS}"
state="$(job_state "${ACROSS}")"
call GET "/v1/jobs/${ACROSS}/items"
items="$(value '[.items[] | "\(.state):\(.result.outcome // .error // "-"):\(.result.reason // "-")"] | join(" ")')"
is 3.7 "a job that was reading when the token changed reads all its pages" "succeeded" "${state}" succeeded
note "its items: $(one_line <<< "${items}")"
for engine in chromium firefox; do
    read_l2 "${engine}"
    t "3.8-${engine}" "a page at level 2 by this engine" "ok" "$(told)" "$(yes_if ok_page)"
done

# =========================================================================
echo "==> the foot of the document: no secret in a log, config check redacts"
leaks() { # <world>: lines of the server's, sidecars' and database's logs that hold one
    local files=() f
    stack logs "$1" > /dev/null 2>&1
    for f in /out/qa/logs/"$1"/{kage,migrate,browser-chromium,browser-firefox,postgres}.log \
        "${OUT}"/logs-before-*-"$1"/{kage,migrate,browser-chromium,browser-firefox,postgres}.log; do
        [ -f "${f}" ] && files+=("${f}")
    done
    [ "${#files[@]}" -gt 0 ] || { echo "no log"; return; }
    cat "${files[@]}" | grep --count --fixed-strings --file="${work}/secrets"
}
is 0.1 "no secret, old or new, in a log of kage, a sidecar or Postgres" "0 lines" "$(leaks "${WORLD}") lines" "0 lines"
call GET /metrics '' "$(admin)"
is 0.2 "nor in a metric" "200, 0 lines" "${STATUS}, $(grep --count --fixed-strings --file="${work}/secrets" <<< "${BODY}") lines" "200, 0 lines"
cli config check < /dev/null > "${work}/check" 2> "${work}/check.err"
shown="$(jq --raw-output '[.config.database.url, .config.sidecar.token, .config.secrets.master_key, .config.reputation.abuseipdb_key, .config.proxies.static_list] | map(tostring) | join(" ")' "${work}/check" 2> /dev/null)"
t 0.3 "kage config check shows every secret as [redacted]" "no value of a secret" \
    "$(grep --count --fixed-strings --file="${work}/secrets" "${work}/check") lines with one; database, sidecar, master, abuseipdb, list: ${shown}" \
    "$([ -s "${work}/check" ] && ! grep --quiet --fixed-strings --file="${work}/secrets" "${work}/check" && [ "$(grep --only-matching '\[redacted\]' <<< "${shown}" | wc -l)" -ge 4 ] && echo yes)"

skip "7 the URL of a served list: tests/qa3/operator/054.sh"
skip "8 a webhook's secret of its own job: crates/kage-api/tests/jobs.rs"

# =========================================================================
echo "==> row 5: the Webshare key, in a world of its own"
skip "5 a new key made in Webshare's dashboard and revoked there: no way out; the bench's fake stands in"
stack down "${WORLD}" > /dev/null 2>&1
WORLD=ws
openssl req -x509 -newkey rsa:2048 -nodes -keyout "${work}/ca.key" -out "${work}/ca.pem" -days 30 \
    -subj "/CN=Kage try 078 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" 2> /dev/null
openssl req -newkey rsa:2048 -nodes -keyout "${work}/leaf.key" -out "${work}/leaf.csr" -subj "/CN=vendor.kage.test" 2> /dev/null
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:vendor.kage.test\n' > "${work}/leaf.ext"
openssl x509 -req -in "${work}/leaf.csr" -CA "${work}/ca.pem" -CAkey "${work}/ca.key" -CAcreateserial \
    -out "${work}/leaf.pem" -days 30 -sha256 -extfile "${work}/leaf.ext" 2> /dev/null
cat > "${work}/front.mjs" << 'JS'
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import http from 'node:http';
import https from 'node:https';

// The fake behind https, taking the keys /vendor/accepted names and no other.
const cert = readFileSync('/vendor/leaf.pem');
const key = readFileSync('/vendor/leaf.key');
http.createServer = (handler) =>
  https.createServer({ cert, key }, (req, res) => {
    const given = (req.headers.authorization ?? '').replace(/^Token /, '');
    const taken = readFileSync('/vendor/accepted', 'utf8').split('\n').includes(given);
    console.log('asked', req.url.split('?')[0], createHash('sha256').update(given).digest('hex'), taken ? 'taken' : 'refused');
    if (!taken) {
      res.writeHead(401, { 'content-type': 'application/json' });
      res.end('{"detail":"Invalid token."}');
      return;
    }
    handler(req, res);
  });
JS
WS_OLD="$(new_hex 20)"
WS_NEW="$(new_hex 20)"
keep_secret "${WS_OLD}"
keep_secret "${WS_NEW}"
printf '%s\n' "${WS_OLD}" > "${work}/accepted"
chmod 644 "${work}"/ca.pem "${work}"/leaf.pem "${work}"/leaf.key "${work}"/front.mjs "${work}"/accepted
cat > "${work}/vendor.yaml" << YAML
services:
  vendor:
    image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
    entrypoint: [node]
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    healthcheck:
      test: [CMD, node, -e, "require('node:net').connect({port: 9480, host: '127.0.0.1'}).on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 30
    volumes:
      - /scripts/qa/infra/level0:/level0:ro
      - ${work}:/vendor:ro
    command: [--import, /vendor/front.mjs, /level0/webshare0.mjs, --port, "9480",
      --active, "proxy-a:3128:provider-a:e2e-only-a,proxy-b:3128:provider-b:e2e-only-b,proxy-c:3128:provider-c:e2e-only-c",
      --reserve, ""]
    networks:
      default:
        aliases: [vendor.kage.test]
  kage:
    depends_on:
      vendor:
        condition: service_started
    environment:
      KAGE__PROXIES__PROVIDER: webshare
      KAGE__WEBSHARE__BASE_URL: https://vendor.kage.test:9480/api/
      KAGE__PROXIES__SYNC_INTERVAL: 15s
      KAGE__HTTP__CA_FILE: /run/try/ca.pem
    volumes:
      - ${work}/ca.pem:/run/try/ca.pem:ro
YAML
if up "--overlay=${work}/vendor.yaml" "KAGE_WEBSHARE_API_KEY=${WS_OLD}"; then
    keep_token "$(admin)"
    keep_token "$(client)"
    WS_PROXIES="$(proxy_ids)"
    WS_PERSONAS="$(persona_ids)"
    # "a new key in Webshare's dashboard, then up, then revoke the old one there"
    printf '%s\n%s\n' "${WS_OLD}" "${WS_NEW}" > "${work}/accepted"
    setting "KAGE_WEBSHARE_API_KEY=${WS_NEW}"
    up_typed 5.1 "Webshare key"
    t 5.2 "up recreates kage with the new key" "the new key in kage's environment" "made anew: ${ANEW}" "$(yes_if has_env "KAGE__WEBSHARE__API_KEY=${WS_NEW}")"
    printf '%s\n' "${WS_NEW}" > "${work}/accepted"
    sleep 2
    refused_before="$(klog vendor | grep --count ' refused$')"
    cli proxy list --sync --json < /dev/null > "${work}/sync.json" 2> "${work}/sync.err"
    rc=$?
    is 5.3 "after the old key is revoked: a sync works and changes nothing" "exit 0, listed 3, added 0, retired 0" \
        "exit ${rc} $(jq --compact-output '.sync | [.listed, .added, .retired]' "${work}/sync.json" 2> /dev/null)" "exit 0 [3,0,0]"
    sleep 20
    is 5.4 "and nothing asks with the old key any more" "no refused request" "$(($(klog vendor | grep --count ' refused$') - refused_before)) refused" "0 refused"
    is 5.5 "the same proxies" "as before" "$(proxy_ids)" "${WS_PROXIES}"
    is 5.6 "the same personas" "as before" "$(persona_ids)" "${WS_PERSONAS}"
    read_l2 firefox
    t 5.7 "a page at level 2" "ok" "$(told)" "$(yes_if ok_page)"
    is 0.4 "no secret in a log of the second world" "0 lines" "$(leaks "${WORLD}") lines" "0 lines"
else
    # What held before stays the verdict: this is the fake's world, not Kage's.
    rm -f "${OUT}/.bench"
    not_met "5: the world with the fake Webshare did not come up"
    klog kage | tail -n 15 | scrub | sed 's/^/     | /'
fi

finish
