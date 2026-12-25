#!/usr/bin/env bash
# Installs what the Firefox engine's integration tests need on a Debian or
# Ubuntu machine (a CI runner, WSL2, a devcontainer): the pinned Camoufox
# build, Xvfb with setxkbmap, Mesa's software OpenGL and the libraries a
# Firefox links against.
#
# The version, the release and the checksum of the release archive are read
# from deploy/docker/sidecar.Dockerfile, so tests and image run the same
# build. The archive is fetched by its exact address, never through the
# launcher's own download (`camoufox-js fetch`), which installs another
# build. The model of the engine's second generator (ADR 0019) is installed
# the same way, from the same Dockerfile's pins; it needs node. A machine
# that already has the pinned build is left alone; another build in the same
# place is replaced, so that a machine that ran the earlier pin moves to this
# one.
#
# The build then gets Kage's changes of its driver (ADR 0021,
# scripts/patch-camoufox-juggler.mjs): the same bytes the image runs. One
# that has the changes of an earlier Kage is unpacked anew from its release,
# since the changes are made to nothing else; the engine refuses a build that
# has others or none. That step needs `node`.
#
#   KAGE_CAMOUFOX_DIR   where the build is unpacked, /opt/camoufox when not
#                       set. The engine looks there too; tell it about
#                       another place with SIDECAR_CAMOUFOX_DIR.
#   KAGE_FPGEN_MODEL_DIR  where the model is unpacked, /opt/fpgen-model when
#                       not set; the engine's is SIDECAR_FPGEN_MODEL_DIR.
#
# No sound server is installed: the tests run without one
# (SIDECAR_AUDIO=none). Install `pulseaudio` to try SIDECAR_AUDIO=pulse.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/apt.sh

# What a run that fails half way must not leave behind.
leftovers=()
trap 'rm -rf "${leftovers[@]}"' EXIT

dockerfile="deploy/docker/sidecar.Dockerfile"
version="$(sed -n 's/^ARG CAMOUFOX_VERSION=//p' "${dockerfile}")"
release="$(sed -n 's/^ARG CAMOUFOX_RELEASE=//p' "${dockerfile}")"
checksum="$(sed -n 's/^ARG CAMOUFOX_SHA256=//p' "${dockerfile}")"
model_tag="$(sed -n 's/^ARG FPGEN_MODEL_TAG=//p' "${dockerfile}")"
model_checksum="$(sed -n 's/^ARG FPGEN_MODEL_SHA256=//p' "${dockerfile}")"
if [ -z "${version}" ] || [ -z "${release}" ] || [ -z "${checksum}" ] \
    || [ -z "${model_tag}" ] || [ -z "${model_checksum}" ]; then
    echo "error: ${dockerfile} does not name CAMOUFOX_VERSION, CAMOUFOX_RELEASE, CAMOUFOX_SHA256, FPGEN_MODEL_TAG and FPGEN_MODEL_SHA256" >&2
    exit 1
fi
omni="$(sed -n 's/^ARG CAMOUFOX_OMNI_SHA256=//p' "${dockerfile}")"
patched="$(sed -n 's/^ARG CAMOUFOX_OMNI_PATCHED_SHA256=//p' "${dockerfile}")"
if [ -z "${omni}" ] || [ -z "${patched}" ]; then
    echo "error: ${dockerfile} does not name CAMOUFOX_OMNI_SHA256 and CAMOUFOX_OMNI_PATCHED_SHA256" >&2
    exit 1
fi

build="${version}-${release}"
dir="${KAGE_CAMOUFOX_DIR:-/opt/camoufox}"
camoufox="${dir}/camoufox-bin"
# What the engine reads to know which build it runs, and refuses to differ.
stamp="{\"version\":\"${version}\",\"release\":\"${release}\"}"

# What the browser itself says it is; nothing when it cannot start, which is
# what a missing system library looks like.
reported() {
    "${camoufox}" --version 2> /dev/null | sed -E 's/^.* //' || true
}

sudo=""
if [ "$(id -u)" -ne 0 ]; then
    sudo="sudo"
fi

# Whether the build's archive has the changes; says nothing.
changed() {
    node scripts/patch-camoufox-juggler.mjs "${dir}" --to "${patched}" --check > /dev/null 2>&1
}

# Whether it is as the release has it, so that the changes can be made.
released() {
    echo "${omni}  ${dir}/omni.ja" | sha256sum --check --strict --status 2> /dev/null
}

# Makes the changes. The tool refuses an archive that is
# neither the pinned build's nor the changed one. A build that belongs to
# root is changed under sudo, which has a PATH of its own: node goes by its
# path.
change() {
    echo "==> applying Kage's changes of the driver to ${dir}/omni.ja"
    if [ -w "${dir}" ] && [ -w "${dir}/omni.ja" ]; then
        node scripts/patch-camoufox-juggler.mjs "${dir}" --from "${omni}" --to "${patched}"
    else
        ${sudo} "$(command -v node)" scripts/patch-camoufox-juggler.mjs "${dir}" \
            --from "${omni}" --to "${patched}"
    fi
}

if ! command -v node > /dev/null; then
    echo "error: the changes of the driver need node (\`just setup-node\` installs the pinned one)" >&2
    exit 1
fi

# The model of the second generator. `values.dat` is what the generator
# reads, unpacked from the archive's `values.dat.zst`; the engine checks
# every file before it uses one, by the checksums that are read here from
# its source.
model_files() {
    tr '\n' ' ' < sidecar/packages/engine-firefox/src/fpgen-model.ts \
        | grep --only-matching --extended-regexp "'[a-z.-]+': +'[0-9a-f]{64}'" \
        | sed --regexp-extended "s|'([a-z.-]+)': +'([0-9a-f]{64})'|\2  $1/\1|"
}

install_model() {
    local dir="${KAGE_FPGEN_MODEL_DIR:-/opt/fpgen-model}" work
    if [ -r "${dir}/.pinned-model" ] \
        && [ "$(cat "${dir}/.pinned-model")" = "${model_checksum}" ] \
        && model_files "${dir}" | sha256sum --check --strict --status 2> /dev/null; then
        echo "The model ${model_tag} is already installed"
        return
    fi
    echo "==> downloading the model ${model_tag}"
    work="$(mktemp --directory)"
    leftovers+=("${work}")
    curl --fail --silent --show-error --location --retry 3 --output "${work}/model.zip" \
        "https://github.com/scrapfly/fingerprint-generator/releases/download/${model_tag}/model-release.zip"
    echo "${model_checksum}  ${work}/model.zip" | sha256sum --check --strict
    unzip -q "${work}/model.zip" -d "${work}/model"
    node -e 'const fs = require("node:fs"); const dir = process.argv[1];
        fs.writeFileSync(dir + "/values.dat", require("node:zlib").zstdDecompressSync(fs.readFileSync(dir + "/values.dat.zst")))' \
        "${work}/model"
    ${sudo} install --directory --mode 0755 "${dir}"
    printf '%s\n' "${model_checksum}" > "${work}/stamp"
    # The stamp goes first and comes last: a directory with one is whole.
    ${sudo} rm -f "${dir}/.pinned-model"
    ${sudo} install --mode 0644 "${work}/model/"* "${dir}/"
    ${sudo} install --mode 0644 "${work}/stamp" "${dir}/.pinned-model"
    rm -rf "${work}"
}

unpacked=""
if [ -x "${camoufox}" ] && [ -r "${dir}/version.json" ] \
    && [ "$(tr -d '[:space:]' < "${dir}/version.json")" = "${stamp}" ] \
    && { changed || released; }; then
    unpacked=1
fi
if [ -z "${unpacked}" ] && [ -x "${camoufox}" ]; then
    echo "The build in ${dir} is another one, or has other changes of the driver: Camoufox ${build} is unpacked anew"
fi
if [ -n "${unpacked}" ] && [ "$(reported)" = "${build}" ] \
    && command -v Xvfb > /dev/null && command -v setxkbmap > /dev/null; then
    if changed; then
        echo "Camoufox ${build} with Kage's changes of the driver, Xvfb and setxkbmap are already installed"
    else
        # Everything is there but the changes.
        change
    fi
    install_model
    exit 0
fi

if [ "$(uname -s)" != "Linux" ] || ! command -v apt-get > /dev/null; then
    echo "error: the sidecar's browser tests need Linux with apt (a CI runner, WSL2 or a devcontainer)" >&2
    exit 1
fi
if [ -e "${dir}" ] && [ ! -e "${camoufox}" ] && [ ! -e "${dir}/.kage-unpacking" ] && [ -n "$(ls -A "${dir}" 2> /dev/null)" ]; then
    echo "error: ${dir} exists and holds no Camoufox build; it is not replaced. Name another place in KAGE_CAMOUFOX_DIR." >&2
    exit 1
fi

echo "==> installing Xvfb, setxkbmap, Mesa and the libraries Camoufox links against"
apt_update
# What the browser's binaries name as needed: the list of the image. Debian
# 13 and Ubuntu 24.04 carry four of them under a new name (64-bit time).
libraries=(
    libcairo-gobject2 libcairo2 libdbus-1-3 libfontconfig1 libfreetype6 libgdk-pixbuf-2.0-0
    libpango-1.0-0 libpangocairo-1.0-0 libx11-6 libx11-xcb1 libxcb-shm0 libxcb1 libxcomposite1
    libxcursor1 libxdamage1 libxext6 libxfixes3 libxi6 libxrandr2 libxrender1
)
for library in libasound2 libatk1.0-0 libglib2.0-0 libgtk-3-0; do
    if apt-cache show "${library}t64" > /dev/null 2>&1; then
        libraries+=("${library}t64")
    else
        libraries+=("${library}")
    fi
done
apt_install \
    unzip xvfb x11-xkb-utils libgl1-mesa-dri libegl1 "${libraries[@]}"

if [ -z "${unpacked}" ]; then
    # KAGE_CAMOUFOX_ARCHIVE names a place to keep the archive between runs
    # (CI's cache): a copy there is taken when it is the pinned archive, and
    # anything else there is replaced by a fresh download.
    archive="${KAGE_CAMOUFOX_ARCHIVE:-}"
    if [ -z "${archive}" ]; then
        archive="$(mktemp --suffix=.zip)"
        leftovers+=("${archive}")
    fi
    if echo "${checksum}  ${archive}" | sha256sum --check --strict --status 2> /dev/null; then
        echo "==> Camoufox ${build} from ${archive}"
    else
        echo "==> downloading Camoufox ${build} from its GitHub release (1.3 GB; KAGE_CAMOUFOX_ARCHIVE names a copy to use instead)"
        mkdir -p "$(dirname "${archive}")"
        curl --fail --silent --show-error --location --retry 3 --output "${archive}" \
            "https://github.com/daijro/camoufox/releases/download/v${build}/camoufox-${build}-lin.x86_64.zip"
    fi
    echo "${checksum}  ${archive}" | sha256sum --check --strict

    echo "==> unpacking Camoufox ${build} into ${dir}"
    # Another build in the same place goes first: files of two builds must
    # not mix.
    ${sudo} rm -rf "${dir}"
    ${sudo} install --directory "${dir}"
    # A run that is stopped in the middle leaves a folder that is no build:
    # the next one knows it by this for its own.
    ${sudo} touch "${dir}/.kage-unpacking"
    # unzip exits 1 for warnings with every file extracted (Debian's warns
    # that the 156 archive's Hiragino font names differ between the local
    # and the central header, and takes the central one); above 1 is an
    # error.
    ${sudo} unzip -q "${archive}" -d "${dir}" || [ "$?" -eq 1 ]
    ${sudo} chmod -R a+rX,go-w "${dir}"
    printf '%s\n' "${stamp}" | ${sudo} tee "${dir}/version.json" > /dev/null
    ${sudo} rm -f "${dir}/.kage-unpacking"
fi

if ! changed; then
    change
fi

if [ "$(reported)" != "${build}" ]; then
    echo "error: ${camoufox} does not start as Camoufox ${build}; run '${camoufox} --version' to see why" >&2
    exit 1
fi
"${camoufox}" --version
install_model
