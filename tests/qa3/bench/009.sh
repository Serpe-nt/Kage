#!/usr/bin/env bash
# try: the README's install, typed, from the clone to a page at level 3
# needs: outside
# limit: 25m
# expect: passed
set -uo pipefail
source "${QA3}/lib.sh"

outside || exit 3

echo "==> the first block, with the tag the release will write into it"
block README.md 'git clone' | sed 's/v2\.2\.1/v3.0.0/' > install.sh
timeout 900 bash -ex install.sh
must equal "it was typed to its end" "$?" 0
cd kage || exit 3
equal "the server is ready" "$(curl --silent --output /dev/null --write-out '%{http_code}' http://127.0.0.1:8080/readyz)" 200
equal "a persona stands for the host" "$(docker compose --file deploy/compose.yaml exec -T kage kage persona list --json | jq '[.personas[] | select(.ready)] | length')" 1

echo "==> the second block: a key, then a page"
trust_browsers || exit 3
block README.md 'kage key create' > ../second.sh
# The token goes into no log.
token="$(bash <(sed '/^$/,$d' ../second.sh) 2> "${OUT}/key.err" | grep --only-matching 'kage_[A-Za-z0-9_-]*' | tail -n 1)"
must equal "the key is shown" "$([ -n "${token}" ] && echo yes)" yes
BODY="$(sed '1,/^$/d' ../second.sh | sed "s/<token>/${token}/" | bash 2> "${OUT}/fetch.err")"
# At night of the persona's place a page can take longer than a caller waits.
job="$(value '.job_id // empty')"
if [ -n "${job}" ]; then
    note "carried on as a job"
    state() { BODY="$(curl --silent --header "Authorization: Bearer ${token}" "http://127.0.0.1:8080/v1/jobs/${job}")"; value .state | grep --quiet --extended-regexp 'succeeded|partial|failed|cancelled'; }
    until_true 600 "the job ended" state
    check "the page was read" '.state == "succeeded"'
else
    check "the page was read" '.outcome == "ok"'
fi
equal "the site was asked by a browser" "$(outside_asked | jq --slurp 'any(.[]; .host == "example.org" and .url == "/" and (.agent // "" | startswith("Mozilla/")))')" true
finish
