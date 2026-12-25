#!/usr/bin/env bash
# earlier-firefox.sh TREE: the browser of that commit, in a directory of its own beside this commit's.
set -euo pipefail
export KAGE_CAMOUFOX_DIR="${HOME}/camoufox-before"
"$1/scripts/setup-camoufox.sh"
