#!/usr/bin/env bash
# Fails unless an image in a registry has the very layers of an image on this
# machine: the release signs what it pushed only when that is what Trivy
# scanned (.github/workflows/release.yaml, F58).
#
#   scripts/check-pushed-layers.sh <name@sha256:digest> <local image>
#
# It reads the pushed image's configuration from the registry and pulls
# nothing, so it needs no disk for a second copy itself (F284). The list there
# is what the image declares its layers to be; docker holds every layer to it
# when somebody pulls the image. No answer, and one without a list of layers,
# is an error, never "the same". Needs docker with buildx, and jq.
set -euo pipefail

pushed_ref="${1:?usage: check-pushed-layers.sh <name@digest> <local image>}"
local_ref="${2:?usage: check-pushed-layers.sh <name@digest> <local image>}"

# A digest names one image; with its provenance beside it, it is an index,
# whose one runnable image buildx shows by itself. More than one platform
# would be a map of them, and is nothing the release builds.
layers='if type != "array" or length == 0 or any(.[]; type != "string" or (startswith("sha256:") | not))
    then error("no list of layers") else . end'
local_layers="$(docker image inspect --format '{{json .RootFS.Layers}}' "${local_ref}" | jq --exit-status --compact-output "${layers}")"
pushed_layers="$(docker buildx imagetools inspect --format '{{json .Image}}' "${pushed_ref}" \
    | jq --exit-status --compact-output ".rootfs.diff_ids | ${layers}")"

if [ -z "${local_layers}" ] || [ -z "${pushed_layers}" ]; then
    echo "::error::no list of layers for ${pushed_ref} or ${local_ref}"
    exit 1
fi
if [ "${local_layers}" != "${pushed_layers}" ]; then
    echo "::error::${pushed_ref} has other layers than ${local_ref}, which Trivy passed"
    echo "scanned: ${local_layers}"
    echo "pushed:  ${pushed_layers}"
    exit 1
fi
echo "${pushed_ref} has the $(jq length <<< "${local_layers}") layers of ${local_ref}"
