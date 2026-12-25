#!/usr/bin/env bash
# Derives the http2 crate Kage builds (ADR 0022): the crates.io tarball of the
# version Cargo.lock pins, checked against the lockfile's sha256, with Kage's
# patches from patches/http2/. `paths` in `.cargo/config.toml` puts the result
# in the place of the published crate, and cargo fails without it. Cargo.lock
# keeps naming the published crate and its checksum.
#
#   scripts/http2-source.sh             derive the crate unless it is there and
#                                       current; print its path
#   scripts/http2-source.sh --path      print the path only
#   scripts/http2-source.sh --verify    derive afresh in a temporary directory,
#                                       and fail when a crate in use differs
#                                       from the fresh one in any file or cargo
#                                       does not build it
#
# The directory is named after the version and the hash of this script and
# Kage's patches, so a change to any of them is a new path, to be set in
# .cargo/config.toml. Needs bash, git, tar, sha256sum, flock and, when the
# tarball is not in cargo's cache yet, cargo.
set -euo pipefail
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${root}"

# The version and checksum of http2 in Cargo.lock.
lock_field() {
    awk -v field="$1" '
        $0 == "name = \"http2\"" { found = 1; next }
        found && $1 == field { gsub(/"/, "", $3); print $3; exit }
        found && $0 == "" { exit }
    ' Cargo.lock
}
version="$(lock_field version)"
checksum="$(lock_field checksum)"
if [ -z "${version}" ] || [ -z "${checksum}" ]; then
    echo "http2-source: http2 is not in Cargo.lock as crates.io ships it" >&2
    exit 1
fi

patches=(patches/http2/*.patch)
recipe_hash="$(cat scripts/http2-source.sh "${patches[@]}" | sha256sum | cut -c1-64)"
tree=".http2/http2-${version}-${recipe_hash:0:16}"
stamp="http2 ${version} ${checksum} recipe ${recipe_hash}"

if [ "${1:-}" = "--path" ]; then
    echo "${tree}"
    exit 0
fi

# The pinned tarball in cargo's cache, if it is there.
cached_crate() {
    local cache="${CARGO_HOME:-${HOME}/.cargo}/registry/cache"
    [ ! -d "${cache}" ] || find "${cache}" -name "http2-${version}.crate" -print -quit
}

# Derives the crate into $1, which must not exist, in the directory ${work}.
derive() {
    local into="$1" crate source patch
    crate="$(cached_crate)"
    if [ -z "${crate}" ]; then
        # Resolves nothing anew, so it does not need the crate this derives.
        cargo fetch --locked >&2
        crate="$(cached_crate)"
    fi
    if [ -z "${crate}" ]; then
        echo "http2-source: cargo fetch left no http2-${version}.crate in cargo's cache" >&2
        return 1
    fi
    if [ "$(sha256sum "${crate}" | cut -c1-64)" != "${checksum}" ]; then
        echo "http2-source: ${crate} is not the http2 ${version} Cargo.lock pins (sha256 ${checksum})" >&2
        return 1
    fi
    tar -xzf "${crate}" -C "${work}"
    source="${work}/http2-${version}"
    # A git repository of its own, or `git apply` would skip what is ignored.
    git -C "${source}" init --quiet
    for patch in "${patches[@]}"; do
        if ! git -C "${source}" -c core.autocrlf=false apply "${root}/${patch}"; then
            echo "http2-source: ${patch} does not apply to http2 ${version}" >&2
            return 1
        fi
    done
    rm -rf "${source}/.git"
    echo "${stamp}" > "${source}/.kage-stamp"
    # Cargo builds a crate anew whose files are newer than its last build:
    # one derived again is the same.
    find "${source}" -exec touch -d '2006-07-24T01:21:28Z' {} +
    mv -T "${source}" "${into}"
}

# One derivation at a time: a second one waits and finds the crate there.
mkdir -p .http2
exec 9> .http2/lock
flock 9
work="$(mktemp -d "${root}/.http2/work.XXXXXX")"
trap 'rm -rf "${work}"' EXIT

if [ "${1:-}" = "--verify" ]; then
    derive "${work}/tree"
    if [ ! -d "${tree}" ] || ! diff -r --brief "${work}/tree" "${tree}"; then
        echo "http2-source: ${tree} is not what http2 ${version} and patches/http2 derive" >&2
        exit 1
    fi
    built="$(cargo tree --locked --workspace --all-features -i "http2@${version}" --depth 0)"
    if [ "${built}" != "http2 v${version} (${root}/${tree})" ]; then
        echo "http2-source: cargo builds ${built}, not ${tree}" >&2
        exit 1
    fi
    echo "http2-source: http2 ${version} (sha256 ${checksum}) with ${#patches[@]} Kage patch(es) derives ${tree}, which cargo builds"
    exit 0
fi

if [ -f "${tree}/.kage-stamp" ] && [ "$(cat "${tree}/.kage-stamp")" = "${stamp}" ]; then
    echo "${tree}"
    exit 0
fi
rm -rf "${tree}"
derive "${tree}"
echo "${tree}"
