#!/usr/bin/env bash
# without.sh ENGINE: the browser test of a Tab that leaves the page has to
# fail once the hand does not go back. Changes the sources, so it comes last.
set -euo pipefail
cd "$(dirname "$0")/../../sidecar"
hand=packages/engine-core/src/behavior/human.ts
sed -i 's|^    const listen = () => Promise.resolve();$|    if (Date.now() > 0) return;\n&|' "${hand}"
if git diff --quiet -- "${hand}"; then
    echo "error: the way back is not where it was in ${hand}" >&2
    exit 1
fi
said="$(mktemp)"
if pnpm exec vitest run --project "parity-$1-*" \
    --testNamePattern "a Tab leaves the page" 2>&1 | tee "${said}"; then
    echo "error: the test passes without the way back" >&2
    exit 1
fi
# It failed itself, and not the run around it.
sed 's/\x1b\[[0-9;]*m//g' "${said}" | grep --quiet "× types no more of a text where a Tab leaves the page"
echo "the test fails without the way back, as it has to"
