#!/usr/bin/env bash
# tree.sh COMMIT DIRECTORY: another commit beside this one, with the hooks, its sidecar ready to run.
set -euo pipefail
cd "$(dirname "$0")/../.."
git fetch --quiet --depth 1 origin "$1"
git worktree add --detach "$2" "$1"
node tests/measure/hooks.mjs "$2"
cd "$2/sidecar"
pnpm install --frozen-lockfile
pnpm run build
