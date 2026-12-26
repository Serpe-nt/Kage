#!/usr/bin/env bash
# notes.sh list|keys|tab-N: runs the measuring tests in Firefox and prints what they noted.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "${root}/measured"
cd "${root}/sidecar"
case "$1" in
    list) pattern='notes what a click in an open list does' ;;
    keys) pattern='notes what a shortcut does' ;;
    tab-*) pattern="notes what keeps a page behind a tab, ${1#tab-}" ;;
esac
export KAGE_PARITY_NOTES="${root}/measured/$1.jsonl"
status=0
./node_modules/.bin/vitest run --reporter=default --project 'parity-firefox-*' --testNamePattern "${pattern}" || status=$?
echo '== notes'
cat "${KAGE_PARITY_NOTES}"
exit "${status}"
