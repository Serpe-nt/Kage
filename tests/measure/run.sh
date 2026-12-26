#!/usr/bin/env bash
# run.sh with: the tests of F515 and their neighbours.
# run.sh without COMMIT: the tests of F515 with the sources of COMMIT; says
# whether those that have to fail then do.
set -euo pipefail
cd "$(dirname "$0")/../.."
tests=(
    packages/engine-chromium/src/chrome-affinity.test.ts
    packages/engine-chromium/src/browser-process.test.ts
    packages/server/src/context-manager.test.ts
    packages/server/src/app.test.ts
    packages/server/src/stop.integration.test.ts
)
if [ "$1" = with ]; then
    cd sidecar
    pnpm run build
    exec pnpm exec vitest run --project rest --reporter=verbose "${tests[@]}" \
        packages/server/src/main.test.ts \
        packages/server/src/e2e.integration.test.ts \
        packages/engine-chromium/src/crash.integration.test.ts \
        packages/engine-chromium/src/engine.integration.test.ts \
        packages/engine-firefox/src/closed-tab.integration.test.ts \
        packages/engine-firefox/src/touch.integration.test.ts
fi
git fetch --quiet --depth 1 origin "$2"
mapfile -t sources < <(git diff --name-only --diff-filter=M "$2" HEAD -- sidecar/packages | grep -v '\.test\.ts$')
echo "as in $2:"
printf '  %s\n' "${sources[@]}"
git checkout --quiet "$2" -- "${sources[@]}"
mkdir -p measured
(cd sidecar && pnpm run build && pnpm exec vitest run --project rest "${tests[@]}" \
    --reporter=verbose --reporter=json --outputFile.json=../measured/without.json) || true
node tests/measure/without.mjs measured/without.json
