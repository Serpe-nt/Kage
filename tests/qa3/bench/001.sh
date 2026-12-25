#!/usr/bin/env bash
# try: a try that fails on purpose, and the one after it runs all the same
# limit: 10m
# expect: failed
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3
fetch "${SITE}/landing" 0
expect 200 "a page at level 0"
expect 418 "this one is wrong on purpose"
note "a failed check does not end the try"
check "the page was read" '.outcome == "ok"'
finish
