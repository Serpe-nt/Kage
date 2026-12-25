#!/usr/bin/env bash
# try: a sidecar dies while its page is on the way
# limit: 15m
# expect: passed
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

page '{"path":"/slow","body":"<h1>Slow</h1><p>A page with some words.</p>","delay_ms":8000}'
( fetch "${PAGES}/slow" 3 '"persona":{"engines":["firefox"]}'; echo "${STATUS} ${BODY}" > "${OUT}/answer" ) &
under_way() { [ "$(asked /slow)" -ge 1 ]; }
must until_true 60 "the page is under way" under_way
crash browser-firefox
wait
note "$(head -c 600 "${OUT}/answer")"
equal "the caller has an answer" "$(cut -c 1-3 "${OUT}/answer")" 200
equal "the site was asked at most three times (retries: 2)" "$([ "$(asked /slow)" -le 3 ] && echo yes)" yes
finish
