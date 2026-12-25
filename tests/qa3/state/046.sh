#!/usr/bin/env bash
# try: the very first start: every command on an empty database, then migrate, serve, a key, a fetch
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

SAYS='run `kage migrate`'
OLDER='before 3.0.0'
ID=01890000-0000-7000-8000-000000000001
ERRORS="$(mktemp)"

# A token never reaches the log, which is public.
redact() { sed --regexp-extended 's/kage_[0-9a-f]{32}_[A-Za-z0-9_-]+/kage_[redacted]/g'; }
# once <arguments>: `kage <arguments>` in a container of its own, with the
# environment of the `migrate` service and no volume of the installation.
# Leaves CODE (124: it did not end within 90 s), OUTPUT and SAID (stderr).
once() {
    OUTPUT="$(timeout 90 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T \
        --name "qa3-${WORLD}-once" migrate "$@" 2> "${ERRORS}" < /dev/null)"
    CODE=$?
    docker rm --force "qa3-${WORLD}-once" > /dev/null 2>&1
    SAID="$(cat "${ERRORS}")"
}
told() { printf '%s\n%s\n' "${OUTPUT}" "${SAID}" | redact | grep --invert-match '^[[:space:]]*$' | tail -n "${1:-3}" | cut -c 1-400 | sed 's/^/     | /'; }
says_migrate() { grep --quiet --fixed-strings "${SAYS}" <<< "${SAID}" && echo yes || echo no; }
# Everything the database holds that a migration could have made.
state() {
    sql "SELECT 'db:' || coalesce(string_agg(x, ' ' ORDER BY x), '') FROM (
        SELECT n.nspname || '.' || c.relname AS x FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
        UNION ALL SELECT 'type ' || t.typname FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
            WHERE n.nspname = 'public' AND t.typtype IN ('e', 'd')
        UNION ALL SELECT 'function ' || p.proname FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
            WHERE n.nspname = 'public'
        UNION ALL SELECT 'extension ' || extname FROM pg_extension WHERE extname <> 'plpgsql'
        UNION ALL SELECT 'schema ' || nspname FROM pg_namespace
            WHERE nspname <> 'public' AND nspname <> 'information_schema' AND nspname !~ '^pg_'
    ) AS s"
}
record() { sql "SELECT version || ' ' || success::text || ' ' || installed_on::text || ' ' || execution_time || ' ' || encode(checksum, 'hex') FROM _sqlx_migrations ORDER BY version"; }

up || exit 3

echo "==> the world's volumes go: an installation that never ran"
dc down --volumes > /dev/null 2>&1
left="$(docker volume ls --quiet --filter "name=qa-${WORLD}_")"
[ -z "${left}" ] || { _bench "volumes are left: ${left}"; exit 3; }
dc up --detach --wait --wait-timeout 120 postgres > "${OUT}/postgres-up.log" 2>&1 \
    || { tail -n 20 "${OUT}/postgres-up.log"; _bench "postgres did not start"; exit 3; }
must until_true 60 "postgres answers over TCP" dc exec -T postgres pg_isready --host 127.0.0.1 --username kage --dbname kage
must equal "0: the database is empty" "$(state)" "db:"

echo "==> what kage can be told"
once --help
known=' serve healthcheck migrate config proxy persona fetch selftest echo key job cookies openapi help '
unknown=''
listed="$(awk '/^Commands:/ { f = 1; next } /^$/ { f = 0 } f && /^  [a-z]/ { print $1 }' <<< "${OUTPUT}")"
for one in ${listed}; do
    [[ "${known}" == *" ${one} "* ]] || unknown+="${one} "
done
equal "0: the try knows every command of kage --help" "$([ -n "${listed}" ] && echo "[${unknown}]")" "[]"

echo "==> commands that read no database"
for command in 'config check' 'openapi'; do
    read -ra words <<< "${command}"
    once "${words[@]}"
    equal "control: ${command} runs before migrate" "${CODE}" 0
    [ "${CODE}" = 0 ] || told 5
done
equal "3: they make no table" "$(state)" "db:"

echo "==> migrate --check on the empty database"
once migrate --check
told
equal "7: before migrate, migrate --check ends with 1" "${CODE}" 1
equal "7: and says to run kage migrate" "$(says_migrate)" yes
equal "7: and changes nothing" "$(state)" "db:"

echo "==> every command that reads the database, before migrate"
commands=(
    'key create --name operator --scope admin --scope fetch'
    'key list'
    "key revoke ${ID}"
    "key rotate ${ID}"
    'job list'
    'job end-flows --dry-run'
    'job end-flows'
    'cookies list'
    'cookies clear --domain example.test'
    'proxy list'
    'proxy list --sync'
    'proxy health'
    'proxy health --no-sync'
    "proxy replace ${ID}"
    'proxy retire'
    'proxy egress'
    'proxy egress --clear'
    'persona list'
    "persona show ${ID}"
    "persona retire ${ID}"
    "persona regenerate ${ID}"
    "persona selftest ${ID}"
    "fetch ${SITE}/landing --level 0"
    "selftest http --proxy ${ID} --profile chrome_149"
    "selftest http --persona ${ID}"
    "selftest browser --proxy ${ID}"
    "selftest browser --persona ${ID}"
)
refused_as_old='' not_told='' made='' tokens=0 last='db:'
for command in "${commands[@]}"; do
    read -ra words <<< "${command}"
    once "${words[@]}"
    now="$(state)"
    note "kage ${command}: exit ${CODE}"
    told 2
    grep --quiet --fixed-strings "${OLDER}" <<< "${OUTPUT}${SAID}" && refused_as_old+="[${command}] "
    { [ "${CODE}" = 1 ] && [ "$(says_migrate)" = yes ]; } || not_told+="[${command}: exit ${CODE}] "
    [ "${now}" = "${last}" ] || made+="[${command}: ${now:0:300}] "
    last="${now}"
    tokens=$((tokens + $(printf '%s\n%s\n' "${OUTPUT}" "${SAID}" | grep --count --extended-regexp 'kage_[0-9a-f]{32}_')))
done
equal "1: no command answers the empty database with the refusal for one of 2.x" "${refused_as_old}" ""
equal "2: each of the ${#commands[@]} commands ends with 1 and says to run kage migrate (these did not)" "${not_told}" ""
equal "3: none of them makes a table (these did)" "${made}" ""
equal "3: the database is still empty" "$(state)" "db:"
equal "2: a key create that failed shows no token" "${tokens}" 0

echo "==> kage serve before migrate"
begun="${SECONDS}"
once serve
note "kage serve: exit ${CODE} after $((SECONDS - begun)) s"
told 6
equal "4: serve ends by itself with 1 (124: it was still running after 90 s)" "${CODE}" 1
equal "4: and says to run kage migrate" "$(says_migrate)" yes
equal "4: and not that the database is of an older release" "$(grep --count --fixed-strings "${OLDER}" <<< "${OUTPUT}${SAID}")" 0
equal "4: and makes no table" "$(state)" "db:"

echo "==> kage migrate"
once migrate
told
must equal "5: migrate ends with 0" "${CODE}" 0
equal "5: the database has one migration, number 37" "$(sql "SELECT version || ':' || success::text FROM _sqlx_migrations ORDER BY version")" "37:true"
tables="$(state)"
note "tables in public, the migration record apart: $(sql "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations'")"
equal "5: and the schema is there" "$(sql "SELECT to_regclass('public.api_keys') IS NOT NULL")" t
first="$(record)"
note "record: ${first}"

echo "==> kage migrate again, and --check"
once migrate
told
equal "6: a second migrate ends with 0" "${CODE}" 0
equal "6: and leaves every table as it was" "$(state)" "${tables}"
equal "6: and the migration record" "$(record)" "${first}"
once migrate --check
told
equal "7: after migrate, migrate --check ends with 0" "${CODE}" 0
equal "7: and changes no table" "$(state)" "${tables}"
equal "7: nor the record" "$(record)" "${first}"

echo "==> the new database, before a server ever ran"
failed=''
for command in 'key list' 'job list' 'persona list' 'cookies list' 'proxy list' 'proxy egress'; do
    read -ra words <<< "${command}"
    once "${words[@]}"
    note "kage ${command}: exit ${CODE}"
    told 2
    [ "${CODE}" = 0 ] || failed+="[${command}: exit ${CODE}] "
done
equal "12: the commands that only read run on a database no server has seen (these did not)" "${failed}" ""

echo "==> the first key"
once key create --name operator --scope admin --scope fetch
equal "10: key create ends with 0" "${CODE}" 0
token="$(grep --line-regexp --extended-regexp 'kage_[0-9a-f]{32}_[A-Za-z0-9_-]{40,}' <<< "${OUTPUT}" | head -n 1)"
printf '%s\n' "${OUTPUT}" | redact | sed 's/^/     | /'
must equal "10: and shows a token of the form kage_<id>_<secret>" "$([ -n "${token}" ] && echo yes || echo no)" yes
equal "10: once, and not in its log" "$(printf '%s\n%s\n' "${OUTPUT}" "${SAID}" | grep --only-matching --fixed-strings -- "${token}" | wc -l)" 1
secret="${token:38}"
encoded="$(tr '_-' '/+' <<< "${secret}")"
while [ $((${#encoded} % 4)) -ne 0 ]; do encoded+='='; done
hashed="$(printf '%s' "${encoded}" | base64 --decode | sha256sum | cut -c 1-64)"
raw="$(printf '%s' "${encoded}" | base64 --decode | od -An -v -tx1 | tr -d ' \n')"
row="$(sql 'SELECT k::text FROM api_keys k')"
equal "10: one key is stored" "$(sql 'SELECT count(*) FROM api_keys')" 1
equal "10: as the hash of its secret" "$([ "$(sql "SELECT encode(secret_hash, 'hex') FROM api_keys")" = "${hashed}" ] && echo yes || echo no)" yes
equal "10: and the row holds the secret in no form" "$([[ "${row}" == *"${secret}"* || "${row}" == *"${raw}"* ]] && echo it-does || echo no)" no
equal "10: the audit trail has it" "$(sql "SELECT actor || ' ' || action || ' ' || outcome FROM audit_events WHERE action = 'key.create'")" "cli key.create success"
printf '%s\n' "${token}" > "$(run_dir)/admin.token"
printf '%s\n' "${token}" > "$(run_dir)/client.token"

echo "==> the first kage serve"
begun="${SECONDS}"
if ! dc up --detach --wait --wait-timeout 300 > "${OUT}/first-up.log" 2>&1; then
    tail -n 20 "${OUT}/first-up.log"
    klog kage | tail -n 20 | redact
    fail "8: after migrate the stack starts and serve is healthy"
    finish
fi
note "up after $((SECONDS - begun)) s"
CALL_LIMIT=10 call GET /healthz '' ''
expect 200 "8: /healthz of the first server"
ready 240
CALL_LIMIT=10 call GET /readyz '' ''
note "readyz: ${STATUS} ${BODY}"
expect 200 "9: /readyz once the personas have built themselves"
check "9: it says ready" '.status == "ready"'

echo "==> the first fetch"
for level in 0 3; do
    fetch "${SITE}/landing" "${level}"
    note "level ${level}: HTTP ${STATUS} after ${TOOK} s, outcome $(value .outcome)"
    expect 200 "11: the first fetch at level ${level} is answered"
    check "11: with the page (level ${level})" '.outcome == "ok"'
done
finish
