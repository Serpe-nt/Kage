#!/usr/bin/env bash
# jiff through sqlx's macros, on Kage's schema.
source measure/common.sh
start_postgres
psql_in postgres --command 'CREATE DATABASE trial'
TRIAL_DATABASE_URL="$(url trial)"
export TRIAL_DATABASE_URL
sqlx migrate run --database-url "${TRIAL_DATABASE_URL}" --source crates/kage-store/migrations
cd measure/jiff

echo "==> the query data, with the sqlx-cli Kage pins (no feature sqlx-toml)"
DATABASE_URL="${TRIAL_DATABASE_URL}" cargo sqlx prepare --workspace
ls .sqlx | sed 's/^/    /'
echo "==> and checked"
DATABASE_URL="${TRIAL_DATABASE_URL}" cargo sqlx prepare --workspace --check

echo "==> built from the query data alone, and run"
SQLX_OFFLINE=true cargo run --package trial-store

wrong=0
for refused in bare-parameter bare-nullable; do
    echo "==> ${refused}: must not compile"
    if DATABASE_URL="${TRIAL_DATABASE_URL}" cargo check --package trial-store --features "${refused}" \
        > "${out}/${refused}.txt" 2>&1; then
        echo "    it compiles: the wrapper is not needed there"
        wrong=1
    fi
    grep -A14 '^error' "${out}/${refused}.txt" | head -40 | sed 's/^/    /' || true
done

echo "==> without the overrides"
mv store/sqlx.toml "${out}/sqlx.toml"
touch store/src/main.rs
DATABASE_URL="${TRIAL_DATABASE_URL}" cargo check --package trial-store > "${out}/no-overrides.txt" 2>&1 \
    && { echo "    it compiles without them"; wrong=1; }
grep '^error' "${out}/no-overrides.txt" | sort | uniq -c | sed 's/^/    /' || true
[ "${wrong}" -eq 0 ] || fail "a form that was thought refused is taken"
echo "ok"
