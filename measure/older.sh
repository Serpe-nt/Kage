#!/usr/bin/env bash
# A database of 2.2.1 against this build: refused, with nothing changed.
source measure/common.sh
start_postgres
psql_in postgres --command 'CREATE DATABASE two' --command 'CREATE DATABASE empty'
old="$(migrations_of v2.2.1 v2.2.1)"
echo "==> 2.2.1: $(ls "${old}"/*.sql | wc -l) migrations"
sqlx migrate run --database-url "$(url two)" --source "${old}"
psql_in two <<'SQL'
INSERT INTO api_keys (id, name, secret_hash, scopes, requests_per_minute, max_concurrent, created_at)
VALUES (gen_random_uuid(), 'measure', sha256('measure'), '{fetch}', 60, 4, now());
SQL
dump two --inserts > "${out}/two.before.sql"
grep -q "'measure'" "${out}/two.before.sql" || fail "the row is not in the dump"

export KAGE__SIDECAR__TOKEN=measure
KAGE__SECRETS__MASTER_KEY="$(printf '0f%.0s' $(seq 1 32))"
export KAGE__SECRETS__MASTER_KEY
export KAGE__POLICIES__DIR="${PWD}/policies"
export RUST_LOG=info
kage=target/debug/kage

KAGE__DATABASE__URL="$(url two)"
export KAGE__DATABASE__URL
wrong=0
for command in "migrate" "migrate --check" "key list" "job list" "proxy list" "serve"; do
    code=0
    # shellcheck disable=SC2086
    timeout 60 "${kage}" ${command} > "${out}/said" 2>&1 || code=$?
    echo "==> kage ${command}: exit ${code}"
    sed 's/^/    /' "${out}/said"
    [ "${code}" -eq 1 ] || { echo "error: not exit 1"; wrong=1; }
    grep -q 'before 3.0.0.*start with an empty database' "${out}/said" \
        || { echo "error: the sentence is missing"; wrong=1; }
    dump two --inserts > "${out}/two.after.sql"
    diff --unified "${out}/two.before.sql" "${out}/two.after.sql" \
        || { echo "error: the database was changed"; wrong=1; }
done

echo "==> an empty database is taken"
KAGE__DATABASE__URL="$(url empty)"
"${kage}" migrate
"${kage}" migrate --check
"${kage}" key list
[ "${wrong}" -eq 0 ] || fail "2.2.1's database was not refused as it should be"
echo "ok: refused six times, and nothing in it changed"
