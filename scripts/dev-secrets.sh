#!/usr/bin/env bash
# Creates deploy/.env with random local secrets. Existing values are kept, so
# the script is safe to run again; it only adds keys that are missing and
# fills those that have no value, as in a copy of deploy/.env.example.
#
# deploy/.env is ignored by git. Production secrets are provisioned by the
# operator, never by this script.
set -euo pipefail
cd "$(dirname "$0")/.."

env_file="deploy/.env"
umask 077
touch "${env_file}"
# A last line without its newline (as an editor may leave it) would have the
# first key added glued onto it, spoiling both. A command substitution drops
# a newline: anything left is another byte.
if [ -n "$(tail -c 1 "${env_file}")" ]; then
    printf '\n' >> "${env_file}"
fi

# Hex keeps the value safe inside URLs and shell words.
random_hex() {
    head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'
}

ensure() {
    local key="$1" bytes="$2" line filled
    # Of several lines Compose takes the last.
    line="$(grep "^${key}=" "${env_file}" | tail -n 1 | tr -d '[:space:]' || true)"
    case "${line}" in
        "${key}="?*) return ;;
        "${key}=")
            # The script comes from a pipe: no secret among the arguments.
            filled="$(sed -f <(printf 's/^%s=[[:space:]]*$/%s=%s/\n' "${key}" "${key}" "$(random_hex "${bytes}")") "${env_file}")"
            printf '%s\n' "${filled}" > "${env_file}"
            ;;
        *) printf '%s=%s\n' "${key}" "$(random_hex "${bytes}")" >> "${env_file}" ;;
    esac
    echo "generated ${key} in ${env_file}"
}

ensure KAGE_POSTGRES_PASSWORD 24
# Shared secret between kage and the browser sidecars (X-Kage-Sidecar-Token).
ensure KAGE_SIDECAR_TOKEN 32
# Key that encrypts proxy credentials at rest: 32 random bytes, hex-encoded.
ensure KAGE_MASTER_KEY 32
# The Grafana admin of the observability profile (deploy/compose.observability.yaml).
ensure KAGE_GRAFANA_ADMIN_PASSWORD 16
