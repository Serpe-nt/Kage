#!/usr/bin/env bash
# try: an operator's self-tests with the compose profile `echo`: verdicts and exit codes, also with no page to read
# limit: 25m
#
# By docs/runbooks/fingerprint-echo.md (the echo, `selftest http`),
# engine-chromium.md ("Checking a persona", `selftest browser`) and
# personas.md (the persona's roads and the exit status).
#
# Where this differs from the runbooks, and why:
#  - compose gets the bench's files and project name beside deploy/compose.yaml,
#    and the settings of the runbook as variables, not as a YAML file;
#  - the echo is echo.kage.test of the closed world, published on loopback, with
#    a certificate of an authority made for this run. kage trusts it for the
#    http path (selftest.http.echo_ca_file); no browser does, so the echo page
#    is one that no browser can read, while the probe page is read;
#  - `kage ...` is `docker compose exec -T` (personas.md says to use -T).
# Left to the tests that show it already, and so not here:
#  - `openapi`, also with no settings and against /openapi.json: key_cli.rs;
#  - `healthcheck` against a server, a closed port, a 503, without secrets:
#    healthcheck.rs and proxy_cli.rs;
#  - missing and broken PEM files of the echo: echo_cmd.rs;
#  - `selftest http` against an echo in the test process, its JSON, its refusals
#    and a differing fingerprint: selftest_cli.rs;
#  - a passing browser run through the echo, both engines: tests/e2e/echo.sh;
#  - a persona's and a chromium stand-in's browser run that read no page:
#    tests/e2e/api.sh.
set -uo pipefail
source "${QA3}/lib.sh"

TMPD="$(mktemp --directory /tmp/qa3-069.XXXXXX)"
chmod 755 "${TMPD}"
cleanup() {
    docker rm --force qa3-069-echo-bad > /dev/null 2>&1
    sudo rm -rf "${TMPD}"
}
trap cleanup EXIT

ECHO_URL=https://echo.kage.test:8443/
ECHO_PORT=18469
NO=0
RC=0 SOUT='' SERR=''

# chk <what> <must> <got> <yes|...>: one line of the form the lane asks for.
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $3" | tr '\n' ' ' | head -c 900)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
yes_if() { if "$@" > /dev/null 2>&1; then echo yes; else echo no; fi; }
# has <text> <in>
has() { grep -qF -- "$1" <<< "$2"; }
jqs() { jq --raw-output "$1" <<< "$2" 2> /dev/null; }
last_line() { grep -v '^[[:space:]]*$' <<< "$1" | tail -n 1; }
# why: the command's own words about its failure, not its log lines.
why() { sed --quiet '/^Error:/,$p' <<< "${SERR}" | tr '\n' ' ' | head -c 400; }

# run <kage arguments>: leaves RC, SOUT, SERR. Variables for that one command
# go in EXTRA, as `-e` options of compose exec. A persona's browser that the
# server's own schedule holds at that moment is waited for.
EXTRA=()
run() {
    local try
    for try in 1 2 3 4; do
        dc exec -T "${EXTRA[@]}" kage /usr/local/bin/kage "$@" > "${TMPD}/out" 2> "${TMPD}/err"
        RC=$?
        SOUT="$(cat "${TMPD}/out")"
        SERR="$(cat "${TMPD}/err")"
        if [ "${RC}" -ne 0 ] && grep -q context_conflict "${TMPD}/err" && [ "${try}" -lt 4 ]; then
            note "the persona's browser is held by another process; again in 45 s"
            sleep 45
            continue
        fi
        break
    done
}
echo_dc() { dc --profile echo "$@"; }
# ask <curl arguments> <path>: the echo on its published port.
ask() {
    local path="${*: -1}"
    curl --silent --show-error --fail --max-time 10 --cacert "${TMPD}/tls/ca.pem" \
        --resolve "echo.kage.test:${ECHO_PORT}:127.0.0.1" "${@:1:$#-1}" "https://echo.kage.test:${ECHO_PORT}${path}" 2> "${TMPD}/curl.err"
}

# --- the certificate --------------------------------------------------------

mkdir -p "${TMPD}/ca" "${TMPD}/tls" "${TMPD}/unreadable" "${TMPD}/foreign"
chmod 700 "${TMPD}/ca"
chmod 755 "${TMPD}/tls" "${TMPD}/unreadable" "${TMPD}/foreign"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Kage qa3 069 root" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -keyout "${TMPD}/ca/ca.key" -out "${TMPD}/tls/ca.pem" 2> "${TMPD}/openssl.log" || exit 3
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:echo.kage.test\n' \
    > "${TMPD}/ca/leaf.ext"
openssl req -newkey rsa:2048 -nodes -subj "/CN=echo.kage.test" \
    -keyout "${TMPD}/tls/key.pem" -out "${TMPD}/ca/leaf.csr" 2> "${TMPD}/openssl.log" || exit 3
openssl x509 -req -in "${TMPD}/ca/leaf.csr" -CA "${TMPD}/tls/ca.pem" -CAkey "${TMPD}/ca/ca.key" \
    -CAcreateserial -days 2 -sha256 -extfile "${TMPD}/ca/leaf.ext" -out "${TMPD}/tls/cert.pem" 2> "${TMPD}/openssl.log" || exit 3
cp "${TMPD}/tls/cert.pem" "${TMPD}/unreadable/cert.pem"
cp "${TMPD}/tls/cert.pem" "${TMPD}/foreign/cert.pem"
# A key that only its owner reads, who is not the container's user.
cp "${TMPD}/tls/key.pem" "${TMPD}/unreadable/key.pem"
chmod 600 "${TMPD}/unreadable/key.pem"
# A key that is another certificate's.
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "${TMPD}/foreign/key.pem" 2> "${TMPD}/openssl.log" || exit 3
chmod 444 "${TMPD}/tls/ca.pem" "${TMPD}/tls/cert.pem" "${TMPD}/unreadable/cert.pem" "${TMPD}/foreign/cert.pem" "${TMPD}/foreign/key.pem"
# "Readable by the container's user, uid 65532, and nobody else."
sudo chown 65532:65532 "${TMPD}/tls/key.pem" || exit 3
sudo chmod 400 "${TMPD}/tls/key.pem" || exit 3

printf 'services:\n  kage:\n    volumes:\n      - %s:/run/qa3/ca.pem:ro\n' "${TMPD}/tls/ca.pem" > "${TMPD}/overlay.yaml"

up "--overlay=${TMPD}/overlay.yaml" \
    "KAGE__SELFTEST__HTTP__ECHO_URL=${ECHO_URL}" \
    KAGE__SELFTEST__HTTP__ECHO_CA_FILE=/run/qa3/ca.pem \
    "KAGE_E2E_SELFTEST_PAGES=[{id=\"echo\",kind=\"echo\",url=\"${ECHO_URL}\"},{id=\"probe\",kind=\"probe\",url=\"http://fixture.kage.test:8088/probe/\"}]" \
    "KAGE_ECHO_TLS_DIR=${TMPD}/tls" \
    KAGE_ECHO_PUBLISH_ADDR=127.0.0.1 \
    "KAGE_ECHO_PUBLISH_PORT=${ECHO_PORT}" || exit 3

# --- echo serve -------------------------------------------------------------

echo "==> an echo that cannot use its files says so and ends"
for files in unreadable foreign; do
    docker rm --force qa3-069-echo-bad > /dev/null 2>&1
    timeout 30 docker run --name qa3-069-echo-bad --label qa3 --network none --read-only --cap-drop ALL \
        --volume "${TMPD}/${files}:/run/kage-echo:ro" \
        --env KAGE_ECHO_BIND=0.0.0.0:8443 --env KAGE_ECHO_CERT=/run/kage-echo/cert.pem \
        --env KAGE_ECHO_KEY=/run/kage-echo/key.pem kage:dev echo serve > "${TMPD}/bad.log" 2>&1
    rc=$?
    said="$(sed --quiet '/^Error:/,$p' "${TMPD}/bad.log" | tr '\n' ' ' | head -c 400)"
    if [ "${files}" = unreadable ]; then
        chk "echo serve with a key its user cannot read" "exit not 0, names the private key" "exit ${rc}: ${said}" \
            "$([ "${rc}" -ne 0 ] && [ "${rc}" -ne 124 ] && has "private key" "${said}" && echo yes)"
    else
        chk "echo serve with the key of another certificate" "exit not 0 at the start, with a reason" \
            "exit ${rc} (124: it was still serving after 30 s): ${said:-$(tail -c 300 "${TMPD}/bad.log")}" \
            "$([ "${rc}" -ne 0 ] && [ "${rc}" -ne 124 ] && [ -n "${said}" ] && echo yes)"
    fi
done
docker rm --force qa3-069-echo-bad > /dev/null 2>&1

echo "==> the compose profile, as the runbook starts it"
echo_dc up --detach echo > "${TMPD}/up.log" 2>&1
rc=$?
chk "docker compose --profile echo up --detach echo" "exit 0" "exit ${rc}: $(tail -n 3 "${TMPD}/up.log")" "$([ "${rc}" -eq 0 ] && echo yes)"
echo_answers() { ask /ready > /dev/null; }
must until_true 60 "the echo answers on its published port" echo_answers
# The documents end every change with `up --detach --wait`; with the profile on, the echo is part of it.
echo_dc up --detach --wait > "${TMPD}/wait.log" 2>&1
rc=$?
chk "up --detach --wait with the echo profile on" "exit 0" "exit ${rc}: $(tail -n 3 "${TMPD}/wait.log")" "$([ "${rc}" -eq 0 ] && echo yes)"
two="$(ask /some/path)"
one="$(ask --http1.1 --data 'a=1' /posted)"
chk "a GET over HTTP/2 is echoed" "kage-echo, version, peer, method, path, http_version, tls.ja4, http2" \
    "$(jqs '"\(.echo) \(.version) \(.method) \(.path) \(.http_version) ja4=\(.tls.ja4) http2=\(.http2 != null)"' "${two}")" \
    "$(yes_if jq -e '.echo=="kage-echo" and .version!=null and .peer!=null and .method=="GET" and .path=="/some/path" and .http_version!=null and .tls.ja4!=null and .http2!=null' <<< "${two}")"
chk "a POST over HTTP/1.1 is echoed" "kage-echo, POST, /posted, http1" \
    "$(jqs '"\(.echo) \(.method) \(.path) \(.http_version) http1=\(.http1 != null)"' "${one}")" \
    "$(yes_if jq -e '.echo=="kage-echo" and .method=="POST" and .path=="/posted" and .http1!=null' <<< "${one}")"

# --- who is tested ----------------------------------------------------------

proxies="$(cli proxy list --json 2> /dev/null)"
PA="$(jqs '.proxies[] | select(.host=="proxy-a") | .id' "${proxies}")"
personas="$(cli persona list --json 2> /dev/null)"
FF="$(jqs '[.personas[] | select(.engine=="firefox")][0].id // empty' "${personas}")"
CH="$(jqs '[.personas[] | select(.engine=="chromium")][0].id // empty' "${personas}")"
[ -n "${PA}" ] && [ -n "${FF}" ] && [ -n "${CH}" ] || { not_met "proxy-a and a persona of each engine are there"; finish; }
address_a="$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container proxy-a)" | awk '{print $1}')"

# --- selftest http, the echo there ------------------------------------------

echo "==> selftest http through the operator's own echo"
run selftest http --proxy "${PA}" --profile chrome_149
chk "selftest http --proxy" "exit 0; line 1 names the echo and selftest.http.echo_url; the echo saw proxy-a; passed" \
    "exit ${RC}: $(head -n 1 <<< "${SOUT}") ... $(tail -n 2 <<< "${SOUT}") $(why)" \
    "$([ "${RC}" -eq 0 ] && has "asked ${ECHO_URL} (selftest.http.echo_url)" "$(head -n 1 <<< "${SOUT}")" \
        && has "the echo saw the request come from ${address_a}" "${SOUT}" \
        && has "passed: the fingerprint is the recorded one" "$(last_line "${SOUT}")" && echo yes)"

run selftest http --persona "${FF}" --json
chk "selftest http --persona (firefox)" "exit 0, http.verdict passed, verdict passed, passed true" \
    "exit ${RC}: $(jqs '"http=\(.http.verdict // .http.skipped) verdict=\(.verdict) passed=\(.passed)"' "${SOUT}") $(why)" \
    "$([ "${RC}" -eq 0 ] && jq -e '.http.verdict=="passed" and .verdict=="passed" and .passed==true' <<< "${SOUT}" > /dev/null && echo yes)"

echo "==> selftest http for a persona without an http path: nothing is tested"
run selftest http --persona "${CH}"
chk "selftest http --persona (chromium), table" "exit not 0; 'http: not run (why)'; says nothing was tested" \
    "exit ${RC}: $(grep '^http' <<< "${SOUT}") / $(why)" \
    "$([ "${RC}" -ne 0 ] && has "http: not run (" "${SOUT}" && has "nothing was tested" "${SOUT} ${SERR}" && echo yes)"
run selftest http --persona "${CH}" --json
chk "selftest http --persona (chromium), JSON" "exit not 0, http.skipped says why, passed false" \
    "exit ${RC}: $(jqs '"skipped=\(.http.skipped) verdict=\(.verdict) passed=\(.passed)"' "${SOUT}")" \
    "$([ "${RC}" -ne 0 ] && jq -e '(.http.skipped|length)>0 and .passed==false' <<< "${SOUT}" > /dev/null && echo yes)"

# --- selftest browser: one page read, one not ------------------------------

echo "==> selftest browser with an echo page no browser can read, beside the probe"
partly='.complete==false and ([.pages[] | select(.id=="probe")][0].status=="ok") and ([.pages[] | select(.id=="echo")][0].status!="ok")'
pages_line='"verdict=\(.verdict) passed=\(.passed) complete=\(.complete) score=\(.score) pages=\([.pages[] | "\(.id):\(.status):\(.attempts)"] | join(","))"'

run selftest browser --proxy "${PA}" --engine chromium --json
if jq -e "${partly}" <<< "${SOUT}" > /dev/null 2>&1; then
    chk "selftest browser --proxy (chromium), one page not read" "exit not 0, verdict inconclusive, passed false" \
        "exit ${RC}: $(jqs "${pages_line}" "${SOUT}")" \
        "$([ "${RC}" -ne 0 ] && jq -e '.verdict=="inconclusive" and .passed==false' <<< "${SOUT}" > /dev/null && echo yes)"
else
    not_met "chromium stand-in: the probe read and the echo not (exit ${RC}: $(jqs "${pages_line}" "${SOUT}") $(why))"
fi

run selftest browser --proxy "${PA}" --engine firefox
if has "incomplete: a page could not be read" "${SOUT}" && grep -q '^page echo: ' <<< "${SOUT}" && ! grep -qE '^page probe: (unreachable|unparsed)' <<< "${SOUT}"; then
    chk "selftest browser --proxy (firefox), one page not read, table" "exit not 0, the last line does not say passed" \
        "exit ${RC}: $(grep -E '^page |threshold' <<< "${SOUT}" | tr '\n' ';') last: $(last_line "${SOUT}")" \
        "$([ "${RC}" -ne 0 ] && [ "$(last_line "${SOUT}" | cut -c 1-6)" != passed ] && echo yes)"
else
    not_met "firefox stand-in: the probe read and the echo not (exit ${RC}: $(tail -n 4 <<< "${SOUT}" | tr '\n' ' ') $(why))"
fi

run selftest browser --persona "${CH}" --json
if jq -e ".browser.report | ${partly}" <<< "${SOUT}" > /dev/null 2>&1; then
    chk "selftest browser --persona (chromium), one page not read" "exit not 0, verdict inconclusive, passed false" \
        "exit ${RC}: verdict=$(jqs .verdict "${SOUT}") passed=$(jqs .passed "${SOUT}") browser=$(jqs .browser.verdict "${SOUT}")" \
        "$([ "${RC}" -ne 0 ] && jq -e '.verdict=="inconclusive" and .passed==false' <<< "${SOUT}" > /dev/null && echo yes)"
else
    not_met "persona: the probe read and the echo not (exit ${RC}: $(why))"
fi

runs="$(sql "SELECT count(*) FROM audit_events WHERE action = 'selftest.browser'")"
chk "each stand-in browser run is an audit event" "2 rows selftest.browser" "${runs}" "$([ "${runs}" = 2 ] && echo yes)"

# --- the echo stopped -------------------------------------------------------

echo "==> the echo is stopped"
begun="${SECONDS}"
echo_dc stop echo > /dev/null 2>&1
took=$((SECONDS - begun))
code="$(docker inspect --format '{{.State.ExitCode}}' "$(echo_dc ps --all --quiet echo | head -n 1)" 2> /dev/null)"
chk "the echo ends on docker compose stop" "exit code 0, without being killed (under 10 s)" \
    "exit code ${code}, after ${took} s" "$([ "${code}" = 0 ] && [ "${took}" -lt 10 ] && echo yes)"

run selftest http --proxy "${PA}" --profile chrome_149
chk "selftest http --proxy, no echo to read" "exit not 0, 'could not be judged', no 'passed'" \
    "exit ${RC}: $(why) stdout: $(head -c 200 <<< "${SOUT}")" \
    "$([ "${RC}" -ne 0 ] && has "could not be judged" "${SERR}" && ! has "passed" "${SOUT}" && echo yes)"

run selftest http --persona "${FF}"
chk "selftest http --persona, no echo to read, table" "exit not 0; 'http: inconclusive'; a line 'INCONCLUSIVE:'; the persona stays active" \
    "exit ${RC}: $(grep -E '^http|^INCONCLUSIVE|^the persona' <<< "${SOUT}" | tr '\n' ';') $(why)" \
    "$([ "${RC}" -ne 0 ] && has "http: inconclusive" "${SOUT}" && grep -q '^INCONCLUSIVE:' <<< "${SOUT}" \
        && grep -q '^the persona is active$' <<< "${SOUT}" && echo yes)"
run selftest http --persona "${FF}" --json
chk "selftest http --persona, no echo to read, JSON" "exit not 0, verdict inconclusive, passed false" \
    "exit ${RC}: $(jqs '"http=\(.http.verdict) verdict=\(.verdict) passed=\(.passed)"' "${SOUT}")" \
    "$([ "${RC}" -ne 0 ] && jq -e '.verdict=="inconclusive" and .passed==false' <<< "${SOUT}" > /dev/null && echo yes)"

echo "==> and the fixture site too: no page is left to read"
svc stop fixture > /dev/null 2>&1
run selftest browser --proxy "${PA}" --engine firefox
chk "selftest browser --proxy (firefox), no page to read" \
    "exit not 0; 'no score'; each page named; last line 'INCONCLUSIVE: no page could be read, so nothing was tested'" \
    "exit ${RC}: $(grep -E '^page |score|^INCONCLUSIVE' <<< "${SOUT}" | tr '\n' ';') $(why)" \
    "$([ "${RC}" -ne 0 ] && has "no score" "${SOUT}" && grep -q '^page echo: ' <<< "${SOUT}" && grep -q '^page probe: ' <<< "${SOUT}" \
        && has "INCONCLUSIVE: no page could be read, so nothing was tested" "$(last_line "${SOUT}")" && echo yes)"

echo "==> no page configured, and a persona without an http path"
EXTRA=(--env 'KAGE__SELFTEST__BROWSER__PAGES=[]')
run persona selftest "${CH}"
EXTRA=()
chk "persona selftest with no part to run" "exit not 0; both parts 'not run (why)'; says nothing was tested" \
    "exit ${RC}: $(grep -E '^(http|browser)' <<< "${SOUT}" | tr '\n' ';') $(why)" \
    "$([ "${RC}" -ne 0 ] && has "http: not run (" "${SOUT}" && has "browser: not run (" "${SOUT}" \
        && has "nothing was tested" "${SOUT} ${SERR}" && echo yes)"

# --- healthcheck against a server that does not answer ----------------------

echo "==> healthcheck against a frozen server"
address="$(docker inspect --format "{{(index .NetworkSettings.Networks \"qa-${WORLD}_default\").IPAddress}}" "$(_container kage)")"
probe() { timeout 30 docker run --rm --label qa3 --network "qa-${WORLD}_default" kage:dev healthcheck --addr "${address}:8080" > "${TMPD}/probe.log" 2>&1; }
probe
rc=$?
if [ "${rc}" -eq 0 ]; then
    svc pause kage > /dev/null 2>&1
    probe
    rc=$?
    svc unpause kage > /dev/null 2>&1
    chk "healthcheck against a server that takes the connection and says nothing" "exit not 0, 'no answer'" \
        "exit ${rc}: $(sed --quiet '/^Error:/,$p' "${TMPD}/probe.log" | tr '\n' ' ' | head -c 300)" \
        "$([ "${rc}" -ne 0 ] && [ "${rc}" -ne 124 ] && grep -q 'no answer from' "${TMPD}/probe.log" && echo yes)"
else
    not_met "healthcheck reaches the running server from beside it (exit ${rc}: $(tail -c 300 "${TMPD}/probe.log"))"
fi

skip "--third-party and the default third-party echo (tls.peet.ws, bot.sannysoft.com, CreepJS): real sites, and the world has no way out"
finish
