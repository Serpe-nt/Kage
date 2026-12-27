#!/usr/bin/env bash
# Fails unless a release tag's commit is on main, or on the branch of its own
# X.Y, `release/X.Y`, where fixes of a version go that main is past
# (ADR 0025). Prints which tags of the images the version may take:
# `latest=true` where no version tag is higher, `minor=true` where none of
# its own X.Y is, and `false` else. A fix of an older version leaves
# `latest` where it is, and a release that is run again after a newer one
# takes neither back: whoever moves a tag asks right before.
#
#   scripts/check-release-tag.sh <vX.Y.Z> <commit>
#
# It asks `origin` for both branches and for the tags, as they are now. What
# it cannot read is an error, never a yes. Errors go to stderr: the release
# writes stdout into its steps' outputs (.github/workflows/release.yaml).
set -euo pipefail

usage="usage: check-release-tag.sh <vX.Y.Z> <commit>"
tag="${1:?${usage}}"
commit="${2:?${usage}}"

if ! [[ "${tag}" =~ ^v([0-9]+\.[0-9]+)\.[0-9]+$ ]]; then
    echo "::error::${tag} is no version tag (vX.Y.Z)" >&2
    exit 1
fi
own="release/${BASH_REMATCH[1]}"

git fetch --quiet --no-tags origin "+refs/heads/main:refs/remotes/origin/main"
if ! git merge-base --is-ancestor "${commit}" refs/remotes/origin/main; then
    if ! git fetch --quiet --no-tags origin "+refs/heads/${own}:refs/remotes/origin/${own}" \
        || ! git merge-base --is-ancestor "${commit}" "refs/remotes/origin/${own}"; then
        echo "::error::${tag} points at a commit that is neither on main nor on ${own}" >&2
        exit 1
    fi
fi

tags="$(git ls-remote --tags --refs origin)"
versions="$(sed -nE 's|^.*[[:space:]]refs/tags/(v[0-9]+\.[0-9]+\.[0-9]+)$|\1|p' <<< "${tags}" | sort -V)"
highest="$(tail -n 1 <<< "${versions}")"
if [ -z "${highest}" ]; then
    echo "::error::origin has no version tag, not even ${tag}" >&2
    exit 1
fi
highest_of_own="$(sed -nE "/^${tag%.*}\\.[0-9]+\$/p" <<< "${versions}" | tail -n 1)"
if [ "${highest}" = "${tag}" ]; then echo "latest=true"; else echo "latest=false"; fi
if [ "${highest_of_own}" = "${tag}" ]; then echo "minor=true"; else echo "minor=false"; fi
