# Sourced by the two measurements: one throwaway Postgres, its databases and
# their dumps. Never merged.
set -euo pipefail
image="$(sed -n 's/^image="\(.*\)"$/\1/p' scripts/check-migrations.sh)"
container="kage-measure"
out="${PWD}/measure-out"
mkdir -p "${out}"

fail() { echo "error: $*" >&2; exit 1; }

start_postgres() {
    echo "==> ${image}"
    docker rm --force "${container}" > /dev/null 2>&1 || true
    docker run --detach --name "${container}" \
        --env POSTGRES_PASSWORD=measure --publish 127.0.0.1::5432 "${image}" > /dev/null
    port="$(docker port "${container}" 5432/tcp | head -n 1 | sed 's/.*://')"
    for _ in $(seq 1 60); do
        docker exec "${container}" pg_isready --host 127.0.0.1 --username postgres \
            > /dev/null 2>&1 && return
        sleep 1
    done
    fail "Postgres did not become ready"
}

url() { echo "postgres://postgres:measure@127.0.0.1:${port}/$1"; }

psql_in() { docker exec --interactive "${container}" psql --username postgres --dbname "$1" \
    --no-psqlrc --set ON_ERROR_STOP=1 --quiet --tuples-only --no-align "${@:2}"; }

# pg_dump writes `\restrict` lines with a random key.
dump() {
    docker exec "${container}" pg_dump --username postgres --dbname "$1" "${@:2}" \
        | sed -E '/^\\(un)?restrict /d'
}

# The migrations of a commit or tag, in a directory of their own.
migrations_of() {
    mkdir -p "${out}/$2"
    git archive "$1" crates/kage-store/migrations | tar --extract --directory "${out}/$2"
    echo "${out}/$2/crates/kage-store/migrations"
}
