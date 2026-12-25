#!/usr/bin/env bash
# without.sh COMMIT: the tests of the change with the sources of COMMIT. The
# files the change adds stay, and nothing uses them. Their own unit tests are
# left out: there is nothing before the change to hold them against.
set -euo pipefail
cd "$(dirname "$0")/../.."
git fetch --quiet --depth 1 origin "$1"
mapfile -t sources < <(git diff --name-only --diff-filter=M "$1" HEAD -- 'sidecar/packages/*.ts' | grep -v '\.test\.ts$')
echo "as in $1:"
printf '  %s\n' "${sources[@]}"
trap 'git checkout --quiet HEAD -- "${sources[@]}"' EXIT
git checkout --quiet "$1" -- "${sources[@]}"
mkdir -p measured
(cd sidecar && pnpm exec vitest run --project rest \
    packages/engine-core/src/driver-pipe.test.ts \
    packages/engine-core/src/session.test.ts \
    packages/engine-firefox/src/print.test.ts \
    packages/engine-firefox/src/bounded-body.integration.test.ts \
    --reporter=default --reporter=json --outputFile.json=../measured/without.json) || true
node tests/measure/without.mjs measured/without.json
