#!/usr/bin/env bash
# try: every helper for what goes wrong, once
# limit: 25m
# expect: passed
set -uo pipefail
source "${QA3}/lib.sh"

up KAGE__JOBS__LEASE=15s || exit 3

echo "==> a page that answers late, never, in pieces, or breaks off"
page '{"path":"/late","body":"<h1>Late</h1><p>It took its time.</p>","delay_ms":4000}'
page '{"path":"/never","never":true}'
page '{"path":"/drip","body":"<h1>Drip</h1><p>It came in pieces, word by word.</p>","drip":{"bytes":10,"every_ms":200}}'
page '{"path":"/cut","body":"<h1>Cut</h1><p>It breaks off before its end.</p>","cut":12}'
fetch "${PAGES}/late" 0
check "the late page was read" '.outcome == "ok" and (.raw_body | contains("took its time"))'
equal "and it was late" "$(awk -v took="${TOOK}" 'BEGIN { print (took >= 4) }')" 1
fetch "${PAGES}/drip" 0
check "the page in pieces was read whole" '.outcome == "ok" and (.raw_body | contains("word by word"))'
fetch "${PAGES}/never" 0 '"timeout_ms":3000,"max_retries":0'
check "the page that never answers is no page" '.outcome != "ok"'
equal "and the site was asked for it" "$(asked /never)" 1
fetch "${PAGES}/cut" 0 '"max_retries":0'
check "nor is the one that broke off" '.outcome != "ok"'
equal "and that is known at once" "$(awk -v took="${TOOK}" 'BEGIN { print (took < 15) }')" 1

echo "==> a server of my own, by a name of its own"
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
http.createServer((req, res) => {
  console.log(req.method, req.url);
  res.writeHead(200, { 'content-type': 'text/html' });
  res.end('<h1>Own</h1><p>A server of the try itself.</p>');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
fetch http://try-a.test/own 0
check "it was read" '.outcome == "ok" and (.raw_body | contains("the try itself"))'
equal "it saw the request" "$(served try-a.test | grep --count '^GET /own$')" 1

echo "==> a sidecar whose process dies comes back by itself"
crash browser-firefox
back() { [ "$(restarts browser-firefox)" -ge 1 ] && healthy browser-firefox; }
must until_true 120 "it is healthy again" back
fetch "${SITE}/landing" 3 '"persona":{"engines":["firefox"]},"timeout_ms":60000'
check "and reads a page" '.outcome == "ok"'

echo "==> a proxy that dies, one that stalls"
svc kill proxy-a > /dev/null 2>&1
equal "it is gone" "$(exit_code proxy-a)" 137
svc start proxy-a > /dev/null 2>&1
svc pause proxy-b > /dev/null 2>&1
svc unpause proxy-b > /dev/null 2>&1
must until_true 60 "both are there" healthy proxy-a

echo "==> a setting that changes"
setting KAGE__SCHEDULER__SYNC_WALL_TIME=5s
recreate kage > /dev/null 2>&1
must ready 180
page '{"path":"/slow","body":"<h1>Slow</h1><p>Slower than the wall time.</p>","delay_ms":12000}'
fetch "${PAGES}/slow" 0
expect 202 "a fetch longer than the new wall time is carried on"
job_end "$(value .job_id)" 60
check "to its end" '.state == "succeeded"'

echo "==> a policy that changes"
add_rules <<'Y' > /dev/null
  page-a.test: { min_level: 2 }
Y
call GET /v1/policies/domains/page-a.test
expect 200 "the policy of a site"
check "the rule is in force" '[.. | .min_level? // empty] | any(. == 2)'

echo "==> the database out of reach, and back"
cut_off kage postgres
CALL_LIMIT=10 call GET /readyz '' ''
equal "the server is not ready" "$([ "${STATUS}" = 200 ] && echo ready || echo not)" not
heal kage postgres
must ready 120

echo "==> a second server on the database"
second define
second start
refused() { klog kage2 | grep --quiet 'another kage server'; }
until_true 60 "the second says why it does not start" refused
[ "${HELD}" = false ] || pass "it is refused while the first runs"
svc kill kage > /dev/null 2>&1
second start
if second wait; then pass "it serves once the first is gone"; else fail "it serves once the first is gone" "$(klog kage2 | tail -n 5)"; fi
SERVER=2 call GET /readyz '' ''
expect 200 "and answers by itself"
finish
