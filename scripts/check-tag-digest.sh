#!/usr/bin/env bash
# Fails unless a tag in a registry names the very image it was given: the
# release checks each tag it moved against the digest it signed
# (.github/workflows/release.yaml).
#
#   scripts/check-tag-digest.sh <name:tag> <sha256:digest>
#
# A registry may take a moment to show a tag that was just moved: it is not
# found, or still names the image before it. So any answer but the digest is
# asked for again, for a minute, and what was seen last is the error. Only the
# digest itself passes. Needs docker with buildx.
set -euo pipefail

tag="${1:?usage: check-tag-digest.sh <name:tag> <sha256:digest>}"
digest="${2:?usage: check-tag-digest.sh <name:tag> <sha256:digest>}"
looks=13
pause=5

if [[ ! "${digest}" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "::error::${digest} is no digest to hold ${tag} against"
    exit 1
fi

errors="$(mktemp)"
trap 'rm -f "${errors}"' EXIT

for ((look = 1; look <= looks; look++)); do
    if [ "${look}" -gt 1 ]; then sleep "${pause}"; fi
    # Its input is closed: the caller may be reading its tags from there.
    if seen="$(docker buildx imagetools inspect "${tag}" --format '{{json .Manifest.Digest}}' < /dev/null 2> "${errors}")"; then
        if [ "${seen}" = "\"${digest}\"" ]; then
            echo "${tag} names ${digest} (look ${look})"
            exit 0
        fi
        last="it names ${seen:-nothing}"
    else
        last="no answer: $(tail -n 1 "${errors}")"
    fi
    echo "look ${look} of ${looks} at ${tag}: ${last}" >&2
done

echo "::error::${tag} does not name the signed ${digest} after ${looks} looks; at the last one ${last}"
exit 1
