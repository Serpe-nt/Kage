#!/usr/bin/env bash
# try: half-made and strange databases shown to 3.0.0: each refused in words that help, and left as it was
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# The migrations of before the one initial schema: 0001 to 0036, of which
# 2.2.1 had 0001 to 0024.
OLD_REF='58ead5ec5^'
MIGRATIONS=crates/kage-store/migrations
OLD_WORDS='the database is of a release before 3.0.0, which this one does not take over, and nothing in it was changed: start with an empty database (docs/runbooks/fetching.md, "Upgrading from 2.x")'
SOME_ID=0199c2f0-0000-7000-8000-000000000001
LEDGER='CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(), success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL, execution_time BIGINT NOT NULL);'
work="$(mktemp --directory)"
repo_git() { git -c safe.directory='*' -C "${QA_REPO}" "$@"; }
files="$(repo_git ls-tree --name-only "${OLD_REF}" "${MIGRATIONS}/")"
[ "$(wc -l <<< "${files}")" -eq 36 ] || { _bench "not 36 old migrations in the history: ${files}"; exit 3; }

# psql_in <database>: SQL from stdin, the first error ends it.
psql_in() { dc exec -T postgres psql --username kage --dbname "$1" --no-align --tuples-only --quiet --set ON_ERROR_STOP=1 --file - 2>&1; }
# old_sql <last version>: the old migrations up to it, each recorded as sqlx does.
old_sql() {
    local path name number sum description
    echo "${LEDGER}"
    for path in ${files}; do
        name="${path##*/}"
        number=$((10#${name%%_*}))
        [ "${number}" -le "$1" ] || break
        repo_git show "${OLD_REF}:${path}" > "${work}/migration.sql"
        sum="$(sha384sum < "${work}/migration.sql" | cut -d ' ' -f 1)"
        description="${name#*_}"
        description="${description%.sql}"
        cat "${work}/migration.sql"
        printf '\n;\n'
        echo "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (${number}, '${description//_/ }', true, decode('${sum}', 'hex'), 0);"
    done
}
# database <name>: a new one, filled with the SQL on stdin.
database() {
    local said
    said="$(psql_in kage <<< "CREATE DATABASE $1;")" || { _bench "no database $1: ${said}"; exit 3; }
    said="$(psql_in "$1")" || { _bench "the database $1 was not made: $(tail -n 5 <<< "${said}")"; exit 3; }
}
# shot <database>: every schema, relation, column, constraint and row of it.
shot() {
    psql_in "$1" << 'SQL'
SELECT 'schema ' || nspname FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' ORDER BY 1;
SELECT 'extension ' || extname FROM pg_extension ORDER BY 1;
SELECT 'relation ' || c.relkind::text || ' ' || n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' ORDER BY 1;
SELECT 'column ' || table_name || '.' || column_name || ' ' || data_type || ' ' || is_nullable || ' ' || coalesce(column_default, '-')
    FROM information_schema.columns WHERE table_schema = 'public' ORDER BY table_name, column_name;
SELECT 'constraint ' || conrelid::regclass::text || ' ' || conname || ' ' || pg_get_constraintdef(oid)
    FROM pg_constraint WHERE connamespace = 'public'::regnamespace ORDER BY 1;
SELECT format('SELECT %L || count(*) || '' '' || md5(coalesce(string_agg(whole::text, '';'' ORDER BY whole::text), '''')) FROM %I AS whole',
    'rows ' || tablename || ' ', tablename) FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename
\gexec
SQL
}
# unchanged <what> <before> <after>
unchanged() {
    local differs
    differs="$(diff <(echo "$2") <(echo "$3"))"
    if [ -z "${differs}" ]; then pass "$1"; else fail "$1" "${differs}"; fi
}

kid="$(_container kage)"
url="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${kid}" | sed -n 's/^KAGE__DATABASE__URL=//p')"
url="${url%/*}"
CODE=0 SAID=''
# kage_on <database> <arguments>: `kage` beside the server, on that database.
# Leaves CODE (124: it did not end within 60 s) and SAID.
kage_on() {
    local db="$1"
    shift
    KAGE__DATABASE__URL="${url}/${db}" timeout 60 docker exec -e KAGE__DATABASE__URL "${kid}" /usr/local/bin/kage "$@" > "${work}/said" 2>&1
    CODE=$?
    SAID="$(sed -E 's#postgres://[^@" ]*@#postgres://...@#g' "${work}/said")"
}
# words: what it said, without the log's lines.
words() {
    local plain
    plain="$(grep -v '^{' <<< "${SAID}" | sed '/^$/d')"
    tail -n 5 <<< "${plain:-${SAID}}" | cut -c 1-600
}
show() { note "$1 \$ kage ${*:2} -> exit ${CODE}"; words | sed 's/^/       | /'; }

# Every command that reads the database.
READERS=(
    "migrate --check"
    "serve --bind 127.0.0.1:18080"
    "key list"
    "key create --name half --scope admin"
    "key revoke ${SOME_ID}"
    "key rotate ${SOME_ID}"
    "job list"
    "job end-flows --dry-run"
    "cookies list"
    "cookies clear --domain half.kage.test"
    "persona list"
    "persona show ${SOME_ID}"
    "persona retire ${SOME_ID}"
    "persona regenerate ${SOME_ID}"
    "persona selftest ${SOME_ID}"
    "proxy list"
    "proxy list --sync"
    "proxy health"
    "proxy replace ${SOME_ID} --no-wait"
    "proxy retire"
    "proxy egress"
    "fetch ${PAGES}/half --level 0"
    "selftest http --proxy ${SOME_ID} --profile chrome_149"
    "selftest browser --proxy ${SOME_ID}"
)
# all_refuse <what> <database> <extended regexp>: every reader ends with an
# error whose words match.
all_refuse() {
    local what="$1" db="$2" wanted="$3" command bad='' said
    for command in "${READERS[@]}"; do
        # shellcheck disable=SC2086
        kage_on "${db}" ${command}
        if [ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && grep --quiet --extended-regexp -- "${wanted}" <<< "${SAID}"; then
            case "${command}" in serve*) show "${db}" ${command} ;; esac
            continue
        fi
        # A key that was made after all is not shown: the log is public.
        said="$(words)"
        case "${CODE} ${command}" in "0 key create"* | "0 key rotate"*) said='(not shown)' ;; esac
        bad+="kage ${command} -> exit ${CODE}: ${said}"$'\n'
    done
    if [ -z "${bad}" ]; then pass "${what}"; else fail "${what}" "${bad}"; fi
}

kage_on kage migrate --check
[ -n "${url}" ] && [ "${CODE}" -eq 0 ] || { _bench "kage does not reach the world's own database: $(words)"; exit 3; }
kage_on no_such_database migrate --check
[ "${CODE}" -ne 0 ] || { _bench "kage does not take the database it is given"; exit 3; }

# --- 1 to 5: databases of before 3.0.0 ------------------------------------

database h_partial < <(old_sql 10)
database h_failed < <(
    old_sql 24
    echo 'UPDATE _sqlx_migrations SET success = false WHERE version = 24;'
)
database h_main < <(old_sql 36)

# older <database> <number for migrate> <number for the others> <number for unchanged> <which>
older() {
    local db="$1" before words_re
    words_re="$(sed 's/[].[^$*+?(){}|\\]/\\&/g' <<< "${OLD_WORDS}")"
    before="$(shot "${db}")"
    note "${db}: $(psql_in "${db}" <<< "SELECT count(*) || ' versions, last ' || max(version) || ', not successful: ' || count(*) FILTER (WHERE NOT success) FROM _sqlx_migrations;"), $(grep -c '^relation r ' <<< "${before}") tables"
    must equal "setup: ${db} can be read" "$(grep --quiet '^rows _sqlx_migrations ' <<< "${before}" && echo yes)" yes
    kage_on "${db}" migrate
    show "${db}" migrate
    equal "$2: $5: migrate is refused with the runbook's words" \
        "$([ "${CODE}" -ne 0 ] && grep --quiet --fixed-strings -- "${OLD_WORDS}" <<< "${SAID}" && echo yes)" yes
    all_refuse "$3: $5: serve and every command that reads the database refuse it with the same words" "${db}" "${words_re}"
    unchanged "$4: $5: the database is as it was" "${before}" "$(shot "${db}")"
}
older h_partial 1 2 3 "2.2.1 made up to 0010"
older h_failed 4 4 4 "2.2.1 whose last row has success = false"
older h_main 5 5 5 "main between the releases (0036)"

# --- 6: the table of versions, empty, and nothing else ----------------------

database h_empty <<< "${LEDGER}"
kage_on h_empty migrate
show h_empty migrate
equal "6: an empty _sqlx_migrations and nothing else: migrate brings it up" "${CODE}" 0
kage_on h_empty key list
show h_empty key list
equal "6: and a command then works" "${CODE}" 0
equal "6: with version 37 recorded" "$(psql_in h_empty <<< "SELECT string_agg(version || ':' || success, ',') FROM _sqlx_migrations;")" "37:true"

# --- 7, 8, 9: neither empty nor known by its number --------------------------

database h_emptied < <(
    old_sql 24
    echo 'DELETE FROM _sqlx_migrations;'
)
database h_untracked < <(
    old_sql 24
    echo 'DROP TABLE _sqlx_migrations;'
)
database h_foreign << 'SQL'
CREATE TABLE jobs (name text PRIMARY KEY, every text NOT NULL);
INSERT INTO jobs VALUES ('nightly-backup', '1d'), ('weekly-report', '7d');
SQL

# strange <database> <number> <which>
strange() {
    local db="$1" before after command advised=''
    before="$(shot "${db}")"
    must equal "setup: ${db} can be read" "$(grep --quiet '^relation r public\.jobs$' <<< "${before}" && echo yes)" yes
    kage_on "${db}" migrate
    show "${db}" migrate
    equal "$2: $3: migrate is refused" "$([ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && echo yes)" yes
    equal "$2: $3: and its words tell to take an empty database" "$(grep --quiet -i 'empty database' <<< "${SAID}" && echo yes)" yes
    after="$(shot "${db}")"
    unchanged "$2: $3: migrate left the database as it was" "${before}" "${after}"
    for command in "serve --bind 127.0.0.1:18080" "key list"; do
        # shellcheck disable=SC2086
        kage_on "${db}" ${command}
        show "${db}" ${command}
        equal "$2: $3: kage ${command} is refused" "$([ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && echo yes)" yes
        if grep --quiet 'run `kage migrate`' <<< "${SAID}"; then advised+="kage ${command}; "; fi
    done
    equal "$2: $3: no command advises the migrate that was just refused" "${advised}" ""
}
strange h_emptied 7 "2.2.1's tables with an empty _sqlx_migrations"
strange h_untracked 8 "2.2.1's tables without _sqlx_migrations"

jobs_before="$(psql_in h_foreign <<< 'SELECT name, every FROM jobs ORDER BY name;')"
before="$(shot h_foreign)"
kage_on h_foreign migrate
show h_foreign migrate
equal "9: a foreign table jobs: migrate is refused" "$([ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && echo yes)" yes
equal "9: and names what stands in the way" "$(grep --quiet '"jobs"' <<< "${SAID}" && echo yes)" yes
equal "9: the table and its rows stay" "$(psql_in h_foreign <<< 'SELECT name, every FROM jobs ORDER BY name;')" "${jobs_before}"
equal "9: none of Kage's tables is left behind" \
    "$(psql_in h_foreign <<< "SELECT count(*) FROM pg_tables WHERE schemaname = 'public' AND tablename NOT IN ('jobs', '_sqlx_migrations');")" 0
unchanged "9: nothing at all was changed" "${before}" "$(shot h_foreign)"
kage_on h_foreign serve --bind 127.0.0.1:18080
show h_foreign serve

# --- 10: a later version -------------------------------------------------------

database h_later <<< 'SELECT 1;'
kage_on h_later migrate
must equal "setup: h_later is a 3.0.0 database" "${CODE}" 0
said="$(psql_in h_later <<< "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (38, 'of a later release', true, decode(repeat('ab', 48), 'hex'), 0);")" ||
    { _bench "no later version: ${said}"; exit 3; }
before="$(shot h_later)"
kage_on h_later migrate
show h_later migrate
equal "10: a later version: migrate is refused and names it" \
    "$([ "${CODE}" -ne 0 ] && grep --quiet -E 'migration 38 was previously applied but is missing|\[38\].*newer version' <<< "${SAID}" && echo yes)" yes
all_refuse "10: a later version: serve and every command refuse it and say a newer version migrated it" h_later '\[38\].*newer version|migration 38 was previously applied but is missing'
unchanged "10: the database is as it was" "${before}" "$(shot h_later)"

finish
