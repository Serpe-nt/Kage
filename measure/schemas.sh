#!/usr/bin/env bash
# The 36 migrations of before and the one there is now, each on an empty
# database: the same schema, and the same rows.
source measure/common.sh
start_postgres
psql_in postgres --command 'CREATE DATABASE before' --command 'CREATE DATABASE now'

old="$(migrations_of c100a101356fa7ed15b83e8c8d63cbdb83f288a3 old)"
new="crates/kage-store/migrations"
[ "$(ls "${old}"/*.sql | wc -l)" -eq 36 ] || fail "not the 36 migrations"
[ "$(ls "${new}"/*.sql | wc -l)" -eq 1 ] || fail "not one migration"
echo "==> before: 36 migrations"
sqlx migrate run --database-url "$(url before)" --source "${old}"
echo "==> now: 1 migration"
sqlx migrate run --database-url "$(url now)" --source "${new}"

for database in before now; do
    dump "${database}" --schema-only > "${out}/${database}.schema.sql"
    dump "${database}" --data-only --inserts --exclude-table=_sqlx_migrations \
        > "${out}/${database}.rows.sql"
    echo "    ${database}: $(wc -l < "${out}/${database}.schema.sql") lines of schema," \
        "$(grep -c '^CREATE TABLE' "${out}/${database}.schema.sql") tables," \
        "$(grep -cE '^(CREATE (UNIQUE )?INDEX)' "${out}/${database}.schema.sql") indexes," \
        "$(grep -c '^INSERT' "${out}/${database}.rows.sql" || true) rows"
done

differs=0
echo "==> the schemas"
diff --unified "${out}/before.schema.sql" "${out}/now.schema.sql" || differs=1
echo "==> the rows"
diff --unified "${out}/before.rows.sql" "${out}/now.rows.sql" || differs=1

echo "==> the comparison sees a column more and a row"
psql_in now --command 'ALTER TABLE jobs ADD COLUMN extra int' \
    --command "INSERT INTO domain_breakers (domain, updated_at) VALUES ('shop.example', now())"
dump now --schema-only | diff --brief "${out}/now.schema.sql" - > /dev/null \
    && fail "a column more was not seen"
dump now --data-only --inserts --exclude-table=_sqlx_migrations \
    | diff --brief "${out}/now.rows.sql" - > /dev/null && fail "a row was not seen"

[ "${differs}" -eq 0 ] || fail "the two databases are not the same"
echo "ok: the same schema and the same rows"
