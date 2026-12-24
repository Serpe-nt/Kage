#!/usr/bin/env bash
# Level 0 over https, end to end (F191, F170, F171): a stack
# of its own with the tls world and `http.ca_file` naming the world's
# private CA (compose.tls-level0.yaml), then
#
#   1. a page under the private CA is read at level 0 (`ok`, 200, its body);
#   2. a certificate the CA did not sign (unknown CA, self-signed) is the
#      site's answer: `connection_failed`, never `proxy_failed`, the proxies
#      stay healthy (tls-01);
#   3. a site's own 407 inside TLS is the site's answer: `ok` with 407.
#
#   bash /scripts/qa/infra/tls/level0.sh [STACK]     (default l0tls; brings it up and down)
#
# Ends with ALL-PASSED, or FAILED and the number of failed checks.
set -uo pipefail
S="${1:-l0tls}"
H=/scripts/qa/stack.sh
T=/scripts/qa/infra/tls
bash "$T/mkcerts.sh" > /dev/null
bash "$H" up "$S" "--overlay=$T/compose.tls.yaml" "--overlay=$T/compose.tls-level0.yaml" > "/tmp/$S-up.log" 2>&1 || {
    tail -n 20 "/tmp/$S-up.log"
    echo FAILED setup
    exit 1
}
bash "$H" fast "$S" > /dev/null
bash "$H" add-domains "$S" < "$T/level0-domains.yaml" > /dev/null
# shellcheck source=/dev/null
source "$T/lib.sh" "$S"
KEY="$(bash "$H" key "$S" "level0-tls-$RANDOM" fetch,jobs)"
failed=0
check() { # name condition-exit-status
    if [ "$2" = 0 ]; then echo "PASS $1"; else
        echo "FAIL $1"
        failed=$((failed + 1))
    fi
}
field() { echo "$1" | jq -r "$2"; }
tls_reset > /dev/null

echo "== 1. a page under the private CA, at level 0"
tls_set '{"host":"www.tlsf1.test","path":"/l0ok","status":200,"headers":{"content-type":"text/html"},"body":"<html><head><title>level zero over https</title></head><body><p>read at level 0</p></body></html>"}' > /dev/null
r="$(fetch "$KEY" '{"url":"https://www.tlsf1.test/l0ok","level":0,"max_retries":0,"include":["raw","extract"]}')"
echo "$r" | jq -c '{outcome,status,reason,title:.extract.title,exit:[.attempts[]|.exit]}'
[ "$(field "$r" .outcome)" = ok ] && [ "$(field "$r" .status)" = 200 ] && field "$r" .raw_body | grep -q 'level zero over https'
check "level 0 reads https://www.tlsf1.test/l0ok under the private CA" $?
tls_log | jq -c '.[]|select(.url=="/l0ok")|{scheme,sni,tls,ua:.headers["user-agent"]}'

echo "== 2. certificates the client refuses are the site's answer"
for host in unknownca.kage.test selfsigned.kage.test; do
    r="$(fetch "$KEY" "{\"url\":\"https://${host}/l0bad\",\"level\":0,\"max_retries\":0}")"
    echo "$host: $(echo "$r" | jq -c '{outcome,reason,attempts:[.attempts[]|.reason]}')"
    [ "$(field "$r" .outcome)" = provider_error ] && [ "$(field "$r" .reason)" = connection_failed ]
    check "level 0 https://${host}/ is connection_failed" $?
done
tls_handshakes | jq -c '.[]|{sni,error}' | sort | uniq -c
bash "$H" dc "$S" logs --no-color kage 2> /dev/null | grep '"an http attempt failed"' | sed 's/^[^|]*| //' | jq -rc '.fields.error' | sort | uniq -c
states="$(bash "$H" cli "$S" proxy list --json 2> /dev/null | jq -c '[.proxies[]|.state]')"
echo "proxies: $states"
[ "$(echo "$states" | jq '[.[]|select(.!="healthy")]|length')" = 0 ]
check "every proxy stays healthy" $?

echo "== 3. a site's own 407 inside TLS"
tls_set '{"host":"www.tlsf2.test","path":"/p407","status":407,"headers":{"proxy-authenticate":"Basic realm=\"site\"","content-type":"text/html"},"body":"<html><body>the site asks</body></html>"}' > /dev/null
r="$(fetch "$KEY" '{"url":"https://www.tlsf2.test/p407","level":0,"max_retries":0}')"
echo "$r" | jq -c '{outcome,status,reason}'
[ "$(field "$r" .outcome)" = ok ] && [ "$(field "$r" .status)" = 407 ]
check "level 0 https 407 is ok with the status" $?

echo "== firewall"
bash "$H" fw | head -n 6
bash "$H" down "$S" > /dev/null
if [ "$failed" = 0 ]; then echo ALL-PASSED; exit 0; fi
echo "FAILED ${failed}"
exit 1
