#!/usr/bin/env bash
# End-to-end test of the compose profile `echo` (docs/runbooks/
# fingerprint-echo.md; F13): Kage's own fingerprint echo runs as a
# deployment runs it, and `kage selftest browser` reads it and the coherence
# probe of the fixture site with a real browser of each engine, through a
# proxy of the world of deploy/compose.e2e.yaml. Every page is on the compose
# network: nothing here needs or reaches the internet.
#
# It shows, for Chrome and for Firefox:
#   - a browser that does not trust the echo's certificate reads nothing
#     from it, and the run says that it is not complete (a page that cannot
#     be read is no finding against a persona);
#   - one that does is judged `ok` on both pages and passes: the handshake
#     (JA4), the HTTP/2 settings and the order of the headers that arrived
#     are the ones recorded for this browser, at a weight of their own;
#   - the echo was read through the proxy.
#
# The certificate is made for the run by an authority of its own, which the
# test writes into the stand-in's browser profile, where a user's own
# authorities are kept.
#
# Needs docker, curl, openssl and certutil (libnss3-tools). It uses its own compose
# project name and host ports.
set -euo pipefail
cd "$(dirname "$0")/../.."

for tool in curl openssl certutil; do
    command -v "${tool}" > /dev/null || { echo "FAIL: ${tool} is missing (scripts/apt.sh openssl libnss3-tools)" >&2; exit 1; }
done

scripts/dev-secrets.sh

export KAGE_PUBLISH_PORT="${KAGE_E2E_ECHO_PORT:-18092}"
export KAGE_ECHO_PUBLISH_ADDR=127.0.0.1
export KAGE_ECHO_PUBLISH_PORT="${KAGE_E2E_ECHO_TLS_PORT:-18093}"
# No provider API, no reputation lookups, no warm-up visits: the shell wins
# over the env file.
export KAGE_WEBSHARE_API_KEY=
export KAGE_ABUSEIPDB_KEY=
export KAGE_PERSONAS_WARMUP=false
export KAGE_E2E_SELFTEST_PAGES='[{id="echo",kind="echo",url="https://echo.kage.test:8443/"},{id="probe",kind="probe",url="http://fixture.kage.test:8088/probe/"}]'

policies="$(mktemp -d)"
export KAGE_E2E_POLICIES="${policies}"
tests/e2e/policies.sh "${policies}"
chmod --recursive a+rX "${policies}"
scratch="$(mktemp -d)"
certificates="$(mktemp -d)"
export KAGE_ECHO_TLS_DIR="${certificates}"

stack=(docker compose --file deploy/compose.yaml --file deploy/compose.e2e.yaml
    --project-name "${KAGE_E2E_ECHO_PROJECT:-kage-e2e-echo}")
compose=("${stack[@]}" --profile echo)

cleanup() {
    local status=$?
    if [ "${status}" -ne 0 ]; then
        echo "--- echo test failed: service state and logs ---" >&2
        "${compose[@]}" ps --all >&2 || true
        "${compose[@]}" logs --no-color --tail 120 migrate echo kage browser-chromium browser-firefox >&2 || true
    fi
    "${compose[@]}" down --volumes --remove-orphans > /dev/null 2>&1 || true
    rm -rf "${policies}" "${scratch}" "${certificates}"
    exit "${status}"
}
trap cleanup EXIT
# A bound on the script (`just test-e2e`) stops it with TERM: leave through
# the cleanup then too, whatever the script was waiting for.
trap 'exit 143' TERM INT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
# A helper's node reads JSON, so the host needs no JSON tool.
# value <json> <expression over d>: prints the expression's value.
value() {
    printf '%s' "$1" | "${compose[@]}" exec -T world node -e \
        "let t = ''; process.stdin.on('data', (c) => (t += c)).on('end', () => { const d = JSON.parse(t); const v = ($2); console.log(typeof v === 'string' ? v : JSON.stringify(v)); });"
}
# check <what> <json> <expression over d>: fails unless the expression holds.
check() {
    [ "$(value "$2" "Boolean($3)")" = true ] || fail "$1: $(printf '%s' "$2" | head -c 6000)"
}
kage() {
    "${compose[@]}" exec -T kage /usr/local/bin/kage "$@"
}

echo "==> a certificate for echo.kage.test, by an authority of this run"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Kage e2e echo root" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -keyout "${scratch}/ca.key" -out "${scratch}/ca.pem" 2> "${scratch}/openssl.log" || fail "$(cat "${scratch}/openssl.log")"
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:echo.kage.test\n' \
    > "${scratch}/leaf.ext"
{
    openssl req -newkey rsa:2048 -nodes -subj "/CN=echo.kage.test" \
        -keyout "${certificates}/key.pem" -out "${scratch}/leaf.csr" \
        && openssl x509 -req -in "${scratch}/leaf.csr" -CA "${scratch}/ca.pem" -CAkey "${scratch}/ca.key" \
            -CAcreateserial -days 2 -sha256 -extfile "${scratch}/leaf.ext" -out "${certificates}/cert.pem"
} 2> "${scratch}/openssl.log" || fail "$(cat "${scratch}/openssl.log")"
# The container's user (65532) reads both; the key lives as long as the run.
chmod 0755 "${certificates}"
chmod 0644 "${certificates}/cert.pem" "${certificates}/key.pem"
mkdir "${scratch}/trust"
certutil -d "sql:${scratch}/trust" -N --empty-password
certutil -d "sql:${scratch}/trust" -A -t C,, -n kage-e2e-echo -i "${scratch}/ca.pem"

echo "==> starting the stack with the profile echo"
# The echo has no healthcheck, and the Compose of GitHub's runners fails at
# `--wait` over one that is switched off. So it starts by itself and is asked,
# and the others are waited for without its profile.
"${compose[@]}" up --detach echo
"${stack[@]}" up --detach --wait --wait-timeout 300
answered=
for _ in $(seq 30); do
    if curl --silent --show-error --fail --max-time 5 --output /dev/null --cacert "${scratch}/ca.pem" \
        --resolve "echo.kage.test:${KAGE_ECHO_PUBLISH_PORT}:127.0.0.1" \
        "https://echo.kage.test:${KAGE_ECHO_PUBLISH_PORT}/" 2> "${scratch}/curl.log"; then
        answered=yes
        break
    fi
    sleep 1
done
[ -n "${answered}" ] || fail "the echo does not answer on its published port: $(cat "${scratch}/curl.log")"
proxies="$(kage proxy list --json)"
proxy="$(value "${proxies}" "d.proxies.find((p) => p.host === 'proxy-a').id")"
[ -n "${proxy}" ] || fail "proxy-a is not in the pool: ${proxies}"

# selftest <engine>: the command's report is left in ${report}, its exit
# status in ${status}.
selftest() {
    status=0
    report="$(kage selftest browser --proxy "${proxy}" --engine "$1" --json 2> "${scratch}/selftest.log")" || status=$?
    [ -n "${report}" ] || fail "the self-test of $1 printed no report: $(tail -c 3000 "${scratch}/selftest.log")"
}

for engine in chromium firefox; do
    echo "==> ${engine}: an echo whose certificate the browser does not trust is not read"
    selftest "${engine}"
    check "the echo was not read, the probe was, and the run is not complete" "${report}" \
        "d.complete === false && !d.findings.some((f) => f.check.startsWith('echo.')) && d.findings.some((f) => f.page === 'echo' && /CERT_AUTHORITY_INVALID|UNKNOWN_ISSUER/.test(f.observed)) && d.pages.find((p) => p.id === 'echo').status !== 'ok' && d.pages.find((p) => p.id === 'probe').status === 'ok'"

    # Chrome on Linux reads a user's authorities from the NSS database of its
    # home, Firefox from its profile's (the captures' tools write the same).
    case "${engine}" in
    chromium) database="selftest/chromium/${proxy}/home/.pki/nssdb" ;;
    firefox) database="selftest/firefox/${proxy}/user-data" ;;
    esac
    tar --create --directory "${scratch}/trust" cert9.db key4.db \
        | "${compose[@]}" exec -T "browser-${engine}" sh -c \
            'umask 077 && mkdir -p "$1" && tar --extract --no-same-owner --directory "$1"' sh "/var/lib/kage/personas/${database}"

    echo "==> ${engine}: with the authority in its profile, both pages are judged and the run passes"
    selftest "${engine}"
    [ "${status}" -eq 0 ] || fail "the self-test of ${engine} failed (exit ${status}): ${report}"
    check "both pages were read and the run passed" "${report}" \
        "d.verdict === 'passed' && d.passed === true && d.complete === true && d.pages.length === 2 && d.pages.every((p) => p.status === 'ok')"
    # A weight of 0 would mean that there was no capture to compare with.
    check "the handshake, HTTP/2 and the headers are the recorded ones" "${report}" \
        "['echo.http_version', 'echo.ja4', 'echo.akamai', 'echo.header_order', 'echo.user_agent_os', 'echo.user_agent_major'].every((check) => d.findings.some((f) => f.check === check && f.status === 'pass' && f.weight > 0))"
    echo "    ${engine}: $(value "${report}" "d.verdict + ', score ' + d.score + ', ja4 ' + d.findings.find((f) => f.check === 'echo.ja4').observed")"
done

echo "==> the echo was read through the proxy"
tunnels="$("${compose[@]}" exec -T proxy-a node -e "fetch('http://127.0.0.1:3128/__stats').then((r) => r.text()).then((t) => console.log(t))")"
check "proxy-a relayed to the echo" "${tunnels}" "JSON.stringify(d).includes('echo.kage.test:8443')"

echo "echo test passed"
