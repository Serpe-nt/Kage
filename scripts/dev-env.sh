#!/usr/bin/env bash
# Exports the configuration that `kage` needs to run natively against the
# development stack (deploy/compose.dev.yaml publishes Postgres on loopback).
# Source it; do not execute it:
#
#   source scripts/dev-env.sh && cargo run --package kage -- serve
#
# The values come from deploy/.env, which `just setup` creates.

_kage_env_file="$(dirname "${BASH_SOURCE[0]}")/../deploy/.env"
if [ ! -f "${_kage_env_file}" ]; then
    echo "error: ${_kage_env_file} is missing; run 'just setup-env'" >&2
    return 1 2> /dev/null || exit 1
fi

set -a
# shellcheck disable=SC1090
. "${_kage_env_file}"
set +a

# Hands kage a setting of deploy/.env under kage's own name for it, only when
# the file has it, so a value exported in the shell stays in force.
_kage_hand_on() {
    if [ -n "$2" ]; then export "$1=$2"; fi
}
# The same for a file, which compose mounts into its container: here kage
# opens it itself. A path that is not absolute is relative to deploy/, as
# compose reads it, wherever kage is started.
_kage_hand_on_file() {
    case "$2" in
        "" | /*) _kage_hand_on "$1" "$2" ;;
        *) _kage_hand_on "$1" "$(cd "$(dirname "${_kage_env_file}")" && pwd)/${2#./}" ;;
    esac
}

export KAGE__DATABASE__URL="postgres://kage:${KAGE_POSTGRES_PASSWORD}@127.0.0.1:5432/kage"
export KAGE__SIDECAR__TOKEN="${KAGE_SIDECAR_TOKEN}"
export KAGE__SECRETS__MASTER_KEY="${KAGE_MASTER_KEY}"
# What else deploy/compose.yaml gives its kage service from the file
# (scripts/dev-env.test.mjs compares the two). Where requests leave from
# first: with `direct` in the file kage must not run with the pool.
_kage_hand_on KAGE__EGRESS__MODE "${KAGE_EGRESS_MODE:-}"
_kage_hand_on KAGE__WEBSHARE__API_KEY "${KAGE_WEBSHARE_API_KEY:-}"
_kage_hand_on_file KAGE__PROXIES__STATIC_LIST_FILE "${KAGE_STATIC_LIST_FILE:-}"
_kage_hand_on_file KAGE__LIST_URL__SOURCES_FILE "${KAGE_LIST_SOURCES_FILE:-}"
_kage_hand_on KAGE__REPUTATION__ABUSEIPDB_KEY "${KAGE_ABUSEIPDB_KEY:-}"
_kage_hand_on KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR "${KAGE_CHROMIUM_BROWSER_MAJOR:-}"
_kage_hand_on KAGE__ENGINES__FIREFOX__BROWSER_MAJOR "${KAGE_FIREFOX_BROWSER_MAJOR:-}"
_kage_hand_on KAGE__ENGINES__FIREFOX__GENERATOR "${KAGE_FIREFOX_GENERATOR:-}"
unset _kage_env_file
unset -f _kage_hand_on _kage_hand_on_file
# The sidecars run in containers and kage on the host: they reach kage's
# forwarder by the name deploy/compose.dev.yaml gives the host
# (docs/runbooks/fetching.md).
export KAGE__FORWARDER__ADVERTISE="${KAGE_FORWARDER_ADVERTISE:-http://host.docker.internal:8899}"
# A development server does not send new personas to real sites unless it
# is told to (docs/runbooks/personas.md): KAGE_PERSONAS_WARMUP=true.
export KAGE__PERSONAS__WARMUP__ENABLED="${KAGE_PERSONAS_WARMUP:-false}"
