#!/usr/bin/env bash
# try: a world of 2.2.1, its database shown to 3.0.0, then a new one
# needs: 2.2.1
# limit: 25m
# expect: passed
set -uo pipefail
source "${QA3}/lib.sh"

up --old || exit 3
equal "the server is the old one" "$(cli --version)" "kage 2.2.1"
fetch "${SITE}/landing" 0
check "it reads a page" '.outcome == "ok"'
rows="$(sql 'SELECT count(*) FROM requests')"
equal "and has it in its database" "$([ "${rows}" -ge 1 ] && echo yes)" yes

echo "==> 3.0.0 on that database"
release new
keep_logs
dc up --detach --wait --wait-timeout 120 > "${OUT}/upgrade.log" 2>&1
equal "does not come up" "$([ $? -ne 0 ] && echo no)" no
klog migrate | tail -n 5
equal "and says why" "$(klog migrate | grep --quiet 'of a release before 3.0.0' && echo yes)" yes
equal "nothing in it was changed" "$(sql 'SELECT count(*) FROM requests')" "${rows}"

echo "==> 3.0.0 on an empty one"
dc down > /dev/null 2>&1
docker volume rm "qa-${WORLD}_pgdata" "qa-${WORLD}_personas" "qa-${WORLD}_artifacts" > /dev/null
dc up --detach --wait --wait-timeout 300 >> "${OUT}/upgrade.log" 2>&1 || { tail -n 20 "${OUT}/upgrade.log"; fail "it comes up"; finish; }
admin_key
client_key
quick
must ready 240
fetch "${SITE}/landing" 0
expect 200 "it reads a page with a new key"
finish
