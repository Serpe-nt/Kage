#!/usr/bin/env bash
# apt on a machine whose mirrors may stall and whose other package sources
# may be down: sourced by the setup scripts and the setup-rust action, or run
# as `scripts/apt.sh <package...>` to install packages.
#
#   apt_update              reads the package lists
#   apt_install <args...>   installs packages; fails when they are not there.
#                           APT_INSTALL_LIMIT bounds each try (default 10m):
#                           three have to fit into the step that calls it
#
# Every call is bounded and tried three times (F207: `apt-get update` once
# stalled on a mirror until a job's limit). A list that cannot be read is no
# reason to stop: a runner has sources of others (packages.microsoft.com
# answered 403 and failed a job that wanted nothing from it, F284), and apt
# keeps the lists it could read. What is needed is judged by apt_install.

bounded_apt() {
    local limit="$1" try sudo=()
    shift
    if [ "$(id -u)" -ne 0 ]; then sudo=(sudo); fi
    for try in 1 2 3; do
        if "${sudo[@]}" timeout --kill-after=10s "${limit}" env DEBIAN_FRONTEND=noninteractive apt-get \
            -o Acquire::Retries=3 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30 "$@"; then
            return 0
        fi
        echo "::warning::apt-get $1 failed or stalled (try ${try} of 3)" >&2
        "${sudo[@]}" dpkg --configure -a || true
    done
    return 1
}

apt_update() {
    bounded_apt 4m update --quiet ||
        echo "::warning::some package lists could not be read; going on with those that could" >&2
}

apt_install() {
    bounded_apt "${APT_INSTALL_LIMIT:-10m}" install --yes --no-install-recommends "$@"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    set -euo pipefail
    [ "$#" -gt 0 ] || { echo "usage: scripts/apt.sh <package...>" >&2; exit 2; }
    apt_update
    apt_install "$@"
fi
