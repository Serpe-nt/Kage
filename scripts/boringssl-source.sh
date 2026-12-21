#!/usr/bin/env bash
# Derives the BoringSSL source tree Kage builds (ADR 0022): the tree inside
# the crates.io tarball of the btls-sys version Cargo.lock pins, checked
# against the lockfile's sha256, with the patches btls-sys itself applies (in
# the order its build script applies them) and Kage's own patches from
# patches/boringssl/. `.cargo/config.toml` points btls-sys at the result
# (BORING_BSSL_SOURCE_PATH, BORING_BSSL_ASSUME_PATCHED), so that nothing
# builds stock BoringSSL; kage-http's build script refuses a missing or stale
# tree.
#
#   scripts/boringssl-source.sh             derive the tree unless it is there
#                                           and current; print its path
#   scripts/boringssl-source.sh --path      print the path only
#   scripts/boringssl-source.sh --verify    derive afresh in a temporary
#                                           directory, check that btls-sys has
#                                           no feature that adds a patch, and
#                                           fail when a tree in use differs
#                                           from the fresh one in any file
#
# The tree's directory is named after the btls-sys version and the hash of
# this script and Kage's patches, so a change to any of them is a new path,
# to be set in .cargo/config.toml, which btls-sys sees as a changed
# environment variable and rebuilds for. Needs bash, git, tar, sha256sum,
# flock and, when the tarball is not in cargo's cache yet, cargo.
set -euo pipefail
# The patches in byte order, as kage-http's build script sorts them.
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${root}"

# The patches btls-sys 0.5.6 applies to a tree it copies (build/main.rs,
# `ensure_patches_applied`) with its default features, in its order. A
# feature that adds one (`underscore-wildcards`) is refused by --verify, and a btls-sys bump must check this list again.
readonly UPSTREAM_PATCHES=(boring-pq.patch boringssl.patch boringssl-loongarch.patch boringssl-windows.patch)
readonly KAGE_PATCHES_DIR="patches/boringssl"

# The version and checksum of btls-sys in Cargo.lock.
lock_field() {
    awk -v field="$1" '
        $0 == "name = \"btls-sys\"" { found = 1; next }
        found && $1 == field { gsub(/"/, "", $3); print $3; exit }
        found && $0 == "" { exit }
    ' Cargo.lock
}
version="$(lock_field version)"
checksum="$(lock_field checksum)"
if [ -z "${version}" ] || [ -z "${checksum}" ]; then
    echo "boringssl-source: btls-sys is not in Cargo.lock" >&2
    exit 1
fi

kage_patches=("${KAGE_PATCHES_DIR}"/*.patch)
recipe_hash="$(cat scripts/boringssl-source.sh "${kage_patches[@]}" | sha256sum | cut -c1-64)"
tree=".boringssl/btls-sys-${version}-${recipe_hash:0:16}"
stamp="btls-sys ${version} ${checksum} recipe ${recipe_hash}"

if [ "${1:-}" = "--path" ]; then
    echo "${tree}"
    exit 0
fi

# The pinned tarball in cargo's cache, if it is there.
cached_crate() {
    local cache="${CARGO_HOME:-${HOME}/.cargo}/registry/cache"
    [ ! -d "${cache}" ] || find "${cache}" -name "btls-sys-${version}.crate" -print -quit
}

# Applies the patch $2 to the tree $1 with the options after it, and says
# which one failed and why.
apply_patch() {
    local source="$1" patch="$2" output
    shift 2
    if ! output="$(git -C "${source}" apply "$@" "${patch}" 2>&1)"; then
        echo "boringssl-source: ${patch##*/} does not apply to btls-sys ${version}:" >&2
        echo "${output}" >&2
        return 1
    fi
}

# Derives the tree into $1, which must not exist, in the directory ${work}.
derive() {
    local into="$1" crate source patch
    crate="$(cached_crate)"
    if [ -z "${crate}" ]; then
        cargo fetch --locked >&2
        crate="$(cached_crate)"
    fi
    if [ -z "${crate}" ]; then
        echo "boringssl-source: cargo fetch left no btls-sys-${version}.crate in cargo's cache" >&2
        return 1
    fi
    if [ "$(sha256sum "${crate}" | cut -c1-64)" != "${checksum}" ]; then
        echo "boringssl-source: ${crate} is not the btls-sys ${version} Cargo.lock pins (sha256 ${checksum})" >&2
        return 1
    fi
    tar -xzf "${crate}" -C "${work}" \
        "btls-sys-${version}/deps/boringssl" "btls-sys-${version}/patches" "btls-sys-${version}/LICENSE-MIT"
    source="${work}/btls-sys-${version}/deps/boringssl"
    # As btls-sys does: a git repository for `git apply`, its patches with
    # its whitespace fixing, then Kage's.
    git -C "${source}" init --quiet
    for patch in "${UPSTREAM_PATCHES[@]}"; do
        apply_patch "${source}" "${work}/btls-sys-${version}/patches/${patch}" --whitespace=fix
    done
    for patch in "${kage_patches[@]}"; do
        apply_patch "${source}" "${root}/${patch}"
    done
    rm -rf "${source}/.git"
    # BoringSSL's licence is the tree's own LICENSE; btls-sys's goes with it.
    cp "${work}/btls-sys-${version}/LICENSE-MIT" "${source}/LICENSE-btls-sys"
    echo "${stamp}" > "${source}/.kage-stamp"
    mv -T "${source}" "${into}"
}

# One derivation at a time: a second one waits and finds the tree there.
mkdir -p .boringssl
exec 9> .boringssl/lock
flock 9
work="$(mktemp -d "${root}/.boringssl/work.XXXXXX")"
trap 'rm -rf "${work}"' EXIT

if [ "${1:-}" = "--verify" ]; then
    features="$(cargo tree --locked --workspace --all-features -e features -i "btls-sys@${version}" --prefix none \
        | sed -n 's/^btls-sys feature "\([^"]*\)".*/\1/p' | sort -u)"
    if [ "${features}" != "default" ]; then
        echo "boringssl-source: btls-sys is built with features $(echo "${features}" | tr '\n' ' ')- only \"default\" applies no patch of its own beyond ${UPSTREAM_PATCHES[*]}" >&2
        exit 1
    fi
    derive "${work}/tree"
    used="no tree in use here to compare"
    if [ -d "${tree}" ]; then
        used="the tree in use is the same"
    fi
    if [ -d "${tree}" ] && ! diff -r --brief "${work}/tree" "${tree}"; then
        echo "boringssl-source: ${tree} differs from the tree derived from btls-sys ${version} and ${KAGE_PATCHES_DIR}" >&2
        exit 1
    fi
    echo "boringssl-source: btls-sys ${version} (sha256 ${checksum}) with ${#UPSTREAM_PATCHES[@]} upstream and ${#kage_patches[@]} Kage patches derives ${tree}; ${used}"
    exit 0
fi

if [ -f "${tree}/.kage-stamp" ] && [ "$(cat "${tree}/.kage-stamp")" = "${stamp}" ]; then
    echo "${tree}"
    exit 0
fi
rm -rf "${tree}"
derive "${tree}"
echo "${tree}"
