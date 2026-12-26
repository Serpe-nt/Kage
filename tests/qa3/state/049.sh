#!/usr/bin/env bash
# try: kage migrate, and in other runs Postgres, killed at five moments: the database is empty or whole, and migrate runs again
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# The moment is held by the database itself: a trigger of the try's, in a
# schema of its own (bench), sleeps once where the kill is to land. The schema
# is removed before what is left is looked at.
#   ledger  while the table of versions is made, before anything of Kage's
#   first   after the first table of the schema
#   middle  after job_items, half way through the file
#   commit  everything made and recorded, the COMMIT under way
#   after   committed, the program not done yet (it still notes the time taken)
HOLD=8

up || exit 3

work="$(mktemp --directory)"
kid="$(_container kage)"
url="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${kid}" | sed -n 's/^KAGE__DATABASE__URL=//p')"
url="${url%/*}"
[ -n "${url}" ] || { _bench "the server has no database address to copy"; exit 3; }
svc stop kage > /dev/null 2>&1

redact() { sed -E 's#postgres://[^@" ]*@#postgres://...@#g'; }
# db_sql <database> <sql>; psql_in <database>: SQL from stdin.
db_sql() { dc exec -T postgres psql --username kage --dbname "$1" --no-align --tuples-only --quiet --set ON_ERROR_STOP=1 --command "$2" < /dev/null 2>&1; }
psql_in() { dc exec -T postgres psql --username kage --dbname "$1" --quiet --set ON_ERROR_STOP=1 --file - 2>&1; }
schema_of() {
    dc exec -T postgres pg_dump --username kage --dbname "$1" --schema-only --schema public --no-owner < /dev/null |
        grep -v -E '^(--|\\(un)?restrict |$)'
}
ledger_of() { db_sql "$1" "SELECT version, description, success, encode(checksum, 'hex') FROM _sqlx_migrations ORDER BY version"; }

CODE=0 SAID='' RAN=0 OLDER=''
# mig_start <name> <database> [arguments]: the compose service `migrate` on
# that database, detached. Without arguments it runs `kage migrate`.
mig_start() {
    local name="qa3-049-$1" db="$2"
    shift 2
    docker rm --force "${name}" > /dev/null 2>&1
    RAN=${SECONDS}
    dc run --detach --no-deps -T --name "${name}" -e "KAGE__DATABASE__URL=${url}/${db}" migrate "$@" < /dev/null > "${work}/run" 2>&1 ||
        { _bench "no container ${name}: $(redact < "${work}/run" | tail -n 3)"; return 1; }
}
# mig_end <name> <seconds>: waits for its end. Leaves CODE (124: it did not
# end in time), SAID and RAN (seconds since its start).
mig_end() {
    local name="qa3-049-$1" end=$((SECONDS + $2))
    CODE=124
    while [ "${SECONDS}" -lt "${end}" ]; do
        if [ "$(docker inspect --format '{{.State.Status}}' "${name}" 2> /dev/null)" = exited ]; then
            CODE="$(docker inspect --format '{{.State.ExitCode}}' "${name}")"
            break
        fi
        sleep 0.3
    done
    RAN=$((SECONDS - RAN))
    SAID="$(docker logs "${name}" 2>&1 | redact)"
    if [ "${CODE}" = 124 ]; then docker kill "${name}" > /dev/null 2>&1; fi
    if grep --quiet 'before 3\.0\.0' <<< "${SAID}"; then OLDER+="${name}; "; fi
}
# words: what it said, without the log's lines, or the last of the log.
words() {
    local plain
    plain="$(grep -v '^{' <<< "${SAID}" | sed '/^$/d')"
    tail -n 4 <<< "${plain:-${SAID}}" | cut -c 1-500
}
show() { note "$1 -> exit ${CODE} after ${RAN} s"; words | sed 's/^/       | /'; }

# make_db <database> <moment>: a new one, with the hold of that moment in it.
make_db() {
    local said object=''
    said="$(sql "CREATE DATABASE $1" 2>&1)" || { _bench "no database $1: ${said}"; return 1; }
    case "$2" in
    none) return 0 ;;
    ledger) object=public._sqlx_migrations ;;
    first) object=public.proxies ;;
    middle) object=public.job_items ;;
    esac
    if [ -n "${object}" ]; then
        said="$(sed -e "s/@OBJECT@/${object}/" -e "s/@HOLD@/${HOLD}/" << 'SQL' | psql_in "$1"
CREATE SCHEMA bench;
CREATE SEQUENCE bench.once;
CREATE FUNCTION bench.hold_ddl() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_event_trigger_ddl_commands() WHERE object_identity = '@OBJECT@') THEN
        IF nextval('bench.once') = 1 THEN PERFORM pg_sleep(@HOLD@); END IF;
    END IF;
END $$;
CREATE EVENT TRIGGER bench_hold ON ddl_command_end EXECUTE FUNCTION bench.hold_ddl();
SQL
        )" || { _bench "no hold in $1: ${said}"; return 1; }
        return 0
    fi
    # The table of versions as sqlx makes it, empty, with a trigger on it.
    local when
    case "$2" in
    commit) when='CREATE CONSTRAINT TRIGGER bench_hold AFTER INSERT ON public._sqlx_migrations DEFERRABLE INITIALLY DEFERRED' ;;
    after) when='CREATE TRIGGER bench_hold BEFORE UPDATE ON public._sqlx_migrations' ;;
    esac
    said="$(sed -e "s/@WHEN@/${when}/" -e "s/@HOLD@/${HOLD}/" << 'SQL' | psql_in "$1"
CREATE TABLE public._sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(), success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL, execution_time BIGINT NOT NULL);
CREATE SCHEMA bench;
CREATE SEQUENCE bench.once;
CREATE FUNCTION bench.hold_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF nextval('bench.once') = 1 THEN PERFORM pg_sleep(@HOLD@); END IF;
    RETURN NEW;
END $$;
@WHEN@ FOR EACH ROW EXECUTE FUNCTION bench.hold_row();
SQL
    )" || { _bench "no hold in $1: ${said}"; return 1; }
}
disarm() {
    local said
    said="$(db_sql "$1" 'DROP SCHEMA IF EXISTS bench CASCADE')" || note "the hold of $1 was not removed: ${said}"
}
held_at() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE datname = '$1' AND wait_event = 'PgSleep'")" = 1 ]; }
gone() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE datname = '$1' AND backend_type = 'client backend'")" = 0 ]; }
pg_back() { [ "$(restarts postgres)" -gt "$1" ] && [ "$(sql 'SELECT 1')" = 1 ]; }

# state_of <database>: empty (no relation of Kage's, no version recorded),
# whole (schema and record of an undisturbed run), else half.
state_of() {
    local relations rows=0 table
    relations="$(db_sql "$1" "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'public' AND c.relname NOT LIKE '\_sqlx\_migrations%'")"
    table="$(db_sql "$1" "SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")"
    if [ "${table}" = t ]; then rows="$(db_sql "$1" 'SELECT count(*) FROM _sqlx_migrations')"; fi
    if [ "${relations}" = 0 ] && [ "${rows}" = 0 ] && { [ "${table}" = t ] || [ "${table}" = f ]; }; then
        echo empty
    elif [ "$(schema_of "$1")" = "${REF_SCHEMA}" ] && [ "$(ledger_of "$1")" = "${REF_LEDGER}" ]; then
        echo whole
    else
        echo "half (relations: ${relations}, versions recorded: ${rows})"
    fi
}
# what_differs <database>: for the judge, when a database is half.
what_differs() {
    note "schema against an undisturbed run:"
    diff <(echo "${REF_SCHEMA}") <(schema_of "$1") | head -n 30 | sed 's/^/       | /'
    note "record: $(ledger_of "$1" | cut -c 1-80)"
}

echo "==> an undisturbed migrate, the measure for the others"
make_db ref none || exit 3
mig_start ref ref || exit 3
mig_end ref 90
show "kage migrate on ref"
must equal "setup: an undisturbed migrate ends with 0" "${CODE}" 0
must equal "setup: it makes the 26 tables of spec 18" \
    "$(db_sql ref "SELECT count(*) FROM pg_tables WHERE schemaname = 'public' AND tablename <> '_sqlx_migrations'")" 26
REF_SCHEMA="$(schema_of ref)"
REF_LEDGER="$(ledger_of ref)"
note "its record: $(cut -c 1-60 <<< "${REF_LEDGER}")"
must equal "5: one record, version 37, successful" "$(db_sql ref 'SELECT version, success FROM _sqlx_migrations')" "37|t"

# one <migrate|postgres|atonce> <moment> <database>
# migrate, postgres: who is killed. atonce: migrate is killed and the next one
# starts at once, while the session of the killed one still works in Postgres.
one() {
    local kind="$1" moment="$2" db="$3" label state before killed number
    case "${kind}" in
    migrate) label="migrate killed (${moment})" number=1 ;;
    postgres) label="Postgres killed (${moment})" number=2 ;;
    atonce) label="migrate killed and run again at once (${moment})" number=1 ;;
    esac
    echo "==> ${label}"
    OLDER=''
    make_db "${db}" "${moment}" || return
    mig_start "${db}" "${db}" || return
    until_true 60 "${label}: migrate is at that moment" held_at "${db}"
    if [ "${HELD}" = false ]; then
        mig_end "${db}" 30
        show "it was not held"
        return
    fi
    note "held: $(sql "SELECT state || ', ' || left(regexp_replace(query, '\s+', ' ', 'g'), 60) FROM pg_stat_activity WHERE datname = '${db}' AND wait_event = 'PgSleep'")"

    if [ "${kind}" = postgres ]; then
        before="$(restarts postgres)"
        killed=${SECONDS}
        crash postgres
        mig_end "${db}" 60
        note "migrate ended $((SECONDS - killed)) s after the kill of Postgres, exit ${CODE}"
        words | sed 's/^/       | /'
        equal "3: ${label}: migrate ends by itself within 60 s" "$([ "${CODE}" -ne 124 ] && echo yes)" yes
        # After the commit both a success and an error would be true.
        if [ "${moment}" != after ]; then
            equal "3: ${label}: and says that it failed" "$([ "${CODE}" -ne 0 ] && echo failed || echo "exit 0")" failed
        fi
        must until_true 90 "Postgres is back" pg_back "${before}"
    else
        docker kill --signal KILL "qa3-049-${db}" > /dev/null
        mig_end "${db}" 30
        equal "setup: ${label}: the program was killed" "${CODE}" 137
    fi

    # A session that stays is left to the next run, as with atonce.
    if [ "${kind}" != atonce ]; then
        until_true 120 "${label}: the killed run's session is gone from Postgres" gone "${db}"
        if [ "${HELD}" = false ]; then
            note "sessions: $(sql "SELECT state || ' ' || coalesce(wait_event, '-') FROM pg_stat_activity WHERE datname = '${db}'")"
            kind=atonce
        fi
    fi

    if [ "${kind}" != atonce ]; then
        disarm "${db}"
        state="$(state_of "${db}")"
        note "what is left: ${state}"
        case "${state}" in
        empty | whole) pass "${number}: ${label}: the database is empty or whole (${state})" ;;
        *)
            fail "${number}: ${label}: the database is empty or whole" "seen: ${state}"
            what_differs "${db}"
            ;;
        esac

        mig_start "${db}-check" "${db}" migrate --check || return
        mig_end "${db}-check" 60
        show "kage migrate --check"
        if [ "${state}" = empty ]; then
            equal "7: ${label}: --check says that migration 37 is pending" \
                "$([ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && grep --quiet 'pending migrations \[37\]' <<< "${SAID}" && echo yes)" yes
            mig_start "${db}-serve" "${db}" serve --bind 127.0.0.1:18080 || return
            mig_end "${db}-serve" 60
            show "kage serve"
            equal "8: ${label}: kage serve does not start on the empty database and says why" \
                "$([ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && grep --quiet 'pending migrations' <<< "${SAID}" && echo yes)" yes
        elif [ "${state}" = whole ]; then
            equal "7: ${label}: --check says the schema is up to date" "${CODE}" 0
        fi
    fi

    mig_start "${db}-again" "${db}" || return
    mig_end "${db}-again" 180
    show "the next kage migrate"
    equal "4: ${label}: the next migrate ends with 0, no step by hand" "${CODE}" 0
    equal "4: ${label}: and within 90 s (seen: ${RAN} s)" "$([ "${CODE}" -ne 124 ] && [ "${RAN}" -le 90 ] && echo yes)" yes

    if [ "${kind}" = atonce ]; then
        until_true 120 "${label}: no session is left" gone "${db}"
        disarm "${db}"
    fi
    state="$(state_of "${db}")"
    if [ "${state}" = whole ]; then
        pass "5: ${label}: then the schema and the record are those of an undisturbed run"
    else
        fail "5: ${label}: then the schema and the record are those of an undisturbed run" "seen: ${state}"
        what_differs "${db}"
    fi
    equal "6: ${label}: no run took it for a database of before 3.0.0" "${OLDER}" ""
}

for moment in ledger first middle commit after; do
    one migrate "${moment}" "m_${moment}"
    one postgres "${moment}" "p_${moment}"
done
for moment in ledger middle commit; do
    one atonce "${moment}" "a_${moment}"
done

echo "==> the server on a database that was killed half way and then migrated"
setting "KAGE__DATABASE__URL=${url}/p_middle"
if recreate kage > /dev/null 2>&1; then
    pass "8: kage serve starts on the database the second run made"
    if admin_key && client_key; then
        quick
        must ready 240
        fetch "${SITE}/landing" 0
        expect 200 "8: and it reads a page"
        check "8: with the outcome ok" '.outcome == "ok"'
    else
        fail "8: a key can be made on that database"
    fi
else
    fail "8: kage serve starts on the database the second run made" "$(klog kage | redact | tail -n 8)"
fi
finish
