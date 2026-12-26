#!/usr/bin/env bash
# try: a site slow at each point (silent, half a head, no body, a byte a second, slow redirect, mute TLS) at levels 0 and 1
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

keys="$(mktemp --directory)"
chmod 755 "${keys}"
HOSTS=(try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test)
cleanup() {
    local h
    for h in "${HOSTS[@]}"; do docker rm --force "qa3-${WORLD}-${h}" > /dev/null 2>&1; done
    rm -rf "${keys}"
}
trap cleanup EXIT

# --- an authority of the try's own and one certificate for the sites ----------
openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 068 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || { echo "BROKEN no authority"; exit 3; }
openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf.key" -out "${keys}/leaf.csr" -subj "/CN=try-a.test" > /dev/null 2>&1
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test,DNS:try-b.test,DNS:try-c.test,DNS:try-d.test,DNS:try-e.test,DNS:try-f.test\n' > "${keys}/leaf.ext"
openssl x509 -req -in "${keys}/leaf.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
    -out "${keys}/leaf.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || { echo "BROKEN no certificate"; exit 3; }
chmod 644 "${keys}/ca.pem"
cat > "${keys}/ca.yaml" <<Y
services:
  kage:
    volumes:
      - ${keys}/ca.pem:/run/qa3/ca.pem:ro
Y

# --- the raw server: it writes the bytes itself --------------------------------
# Port 443 (TLS) and 80. With "mute", port 443 takes connections and never says
# a word, not even for TLS. A line per request and per connection that ended.
{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.pem")"
    cat <<'JS'
import net from 'node:net';
import tls from 'node:tls';

const say = (event) => console.log('LOG ' + JSON.stringify({ at: Date.now(), ...event }));
const page = '<!doctype html><html><head><title>A page</title></head><body><h1>A page</h1>' +
  '<p>A page of the try, with some words to read on it, so that it is a page like any other one.</p></body></html>';
const type = 'Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n';
const whole = (socket) => socket.end(`HTTP/1.1 200 OK\r\n${type}Content-Length: ${page.length}\r\nConnection: close\r\n\r\n${page}`);
const moved = (socket, to) => socket.end(`HTTP/1.1 302 Found\r\nLocation: ${to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n`);
let count = 0;

const serve = (scheme) => (socket) => {
  const id = ++count;
  const from = socket.remoteAddress;
  let got = '';
  let path = '';
  const timers = [];
  const later = (ms, what) => timers.push(setTimeout(what, ms));
  socket.on('error', () => {});
  socket.on('close', () => {
    timers.forEach(clearTimeout);
    say({ ev: 'closed', id, path, scheme });
  });
  socket.on('data', (chunk) => {
    if (path) return;
    got += chunk.toString('latin1');
    if (!got.includes('\r\n\r\n')) return;
    path = got.split(' ')[1];
    say({ ev: 'req', id, path, scheme, from });
    const [name, query] = path.split('?');
    const rest = query ? `?${query}` : '';
    if (name === '/fast') whole(socket);
    else if (name === '/silent') return;
    else if (name === '/halfhead') socket.write('HTTP/1.1 200 OK\r\nContent-Type: text/ht');
    else if (name === '/nobody') socket.write(`HTTP/1.1 200 OK\r\n${type}Content-Length: 4000\r\n\r\n`);
    else if (name === '/drip') {
      socket.write(`HTTP/1.1 200 OK\r\n${type}Content-Length: 100000\r\n\r\n`);
      const drip = setInterval(() => socket.write('.'), 1000);
      timers.push(drip);
      // "For ever" as far as a 3 s limit goes; the server itself ends it after 90 s.
      later(90000, () => socket.destroy());
    } else if (name === '/hop') later(2000, () => moved(socket, `/late${rest}`));
    else if (name === '/late') later(2000, () => whole(socket));
    else if (name === '/hop-quick') later(500, () => moved(socket, `/late-quick${rest}`));
    else if (name === '/late-quick') later(500, () => whole(socket));
    else socket.end('HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
  });
};

const mute = (socket) => {
  const id = ++count;
  let bytes = 0;
  socket.on('error', () => {});
  socket.on('data', (chunk) => (bytes += chunk.length));
  socket.on('close', () => say({ ev: 'closed', id, path: '/mute', scheme: 'tls', bytes }));
  say({ ev: 'req', id, path: '/mute', scheme: 'tls', from: socket.remoteAddress });
};

const secure = process.argv.includes('mute')
  ? net.createServer(mute)
  : tls.createServer({ key: KEY, cert: CERT }, serve('https'));
secure.on('tlsClientError', () => say({ ev: 'tlserror' }));
net.createServer(serve('http')).listen(80, '0.0.0.0', () => secure.listen(443, '0.0.0.0', () => console.log('listening')));
JS
} > "${keys}/site.mjs"

# Every persona Firefox: level 1 is Firefox's alone, and a retry is "another persona".
up KAGE__HTTP__CA_FILE=/run/qa3/ca.pem "--overlay=${keys}/ca.yaml" \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3
for h in try-a.test try-b.test try-c.test try-d.test try-e.test; do serve "${h}" "${keys}/site.mjs" || exit 3; done
serve try-f.test "${keys}/site.mjs" mute || exit 3
page '{"path":"/free","body":"<h1>Free</h1><p>A page with some words to read on it.</p>"}' || exit 3

# --- what the sites say ---------------------------------------------------------
site_log() { served "$1" | sed --quiet 's/^LOG //p' | jq --compact-output --slurp .; }
# arrivals <host> <path> [skip]: the requests (or mute connections) for a path.
arrivals() { site_log "$1" | jq --compact-output --arg p "$2" --argjson s "${3:-0}" '[.[] | select(.ev == "req" and .path == $p)] | .[$s:]'; }
# held <host> <arrivals>: for each, how many ms later the connection ended (null: not yet).
held() { site_log "$1" | jq --compact-output --argjson a "$2" '. as $l | [$a[] | . as $r | ([$l[] | select(.ev == "closed" and .id == $r.id)] | first | if . == null then null else .at - $r.at end)]'; }

# --- controls: the sites answer at both levels, the redirect is followed --------
for level in 0 1; do
    CALL_LIMIT=90 fetch "https://try-a.test/fast?k=c${level}" "${level}" '"timeout_ms":10000,"max_retries":0'
    must equal "control level ${level}: an https page of a site of the try is read" "${STATUS} $(value .outcome)" "200 ok"
    CALL_LIMIT=90 fetch "https://try-e.test/hop-quick?k=c${level}" "${level}" '"timeout_ms":3000,"max_retries":0'
    must equal "control level ${level}: a redirect of 0.5 s and a page of 0.5 s are read within 3 s" \
        "${STATUS} $(value .outcome) $(value .final_url)" "200 ok https://try-e.test/late-quick?k=c${level}"
done

# --- a session per persona, to ask each of them afterwards -----------------------
declare -A SESSION_OF
PROBE_SITES=(page-a.test page-b.test page-c.test)
PERSONAS=()
for n in $(seq 1 15); do
    call POST /v1/sessions "{\"id\":\"p068-${n}\",\"persona\":{\"engines\":[\"firefox\"]}}"
    [ "${STATUS}" = 201 ] || { note "session: HTTP ${STATUS} ${BODY}"; continue; }
    id="$(value .persona.id)"
    if [ -z "${SESSION_OF[${id}]:-}" ]; then SESSION_OF[${id}]="p068-${n}"; PERSONAS+=("${id}"); fi
    [ "${#PERSONAS[@]}" -lt 3 ] || break
done
equal "control: a session for each of the three personas" "${#PERSONAS[@]}" 3
# free <what>: each persona serves a request of its session, soon.
free() {
    local what="$1" i persona
    for i in "${!PERSONAS[@]}"; do
        persona="${PERSONAS[${i}]}"
        CALL_LIMIT=60 fetch "http://${PROBE_SITES[${i}]}:8091/free" 1 "\"session_id\":\"${SESSION_OF[${persona}]}\",\"max_retries\":0,\"timeout_ms\":10000"
        equal "${what}: persona $((i + 1)) serves its next request" "${STATUS} $(value .outcome) $(value .persona.id)" "200 ok ${persona}"
        equal "${what}: persona $((i + 1)) does so within 25 s" "$(awk -v t="${TOOK}" 'BEGIN { print (t < 25) ? "yes" : "no: " t " s" }')" yes
    done
}
free "control before any slow site"
# keep: a session ends after ten idle minutes, and level 0 uses none of them.
keep() {
    local i
    for i in "${!PERSONAS[@]}"; do
        CALL_LIMIT=60 fetch "http://${PROBE_SITES[${i}]}:8091/free" 1 "\"session_id\":\"${SESSION_OF[${PERSONAS[${i}]}]}\",\"max_retries\":0,\"timeout_ms\":10000"
    done
}

# --- one slow fetch and what follows it ------------------------------------------
# slow <label> <host> <level> <url> <path that arrives> <path whose connection Kage must end, or ''> <follow-up url>
slow() {
    local label="$1" host="$2" level="$3" url="$4" path="$5" hang="$6" after="$7"
    local skip hang_skip=0 got result id since i ends
    # Of the three personas one is the site's scout and reads none of its
    # pages: at level 1 a retry finds one other persona, so two attempts.
    local n=3
    if [ "${level}" = 1 ]; then n=2; fi
    echo "==> ${label}, level ${level}"
    skip="$(arrivals "${host}" "${path}" | jq length)"
    [ -z "${hang}" ] || hang_skip="$(arrivals "${host}" "${hang}" | jq length)"
    CALL_LIMIT=170 fetch "${url}" "${level}" '"timeout_ms":3000'
    since="${SECONDS}"
    result="${BODY}"
    id="$(value .id)"
    got="$(arrivals "${host}" "${path}" "${skip}")"
    note "took ${TOOK} s; attempts: $(jq --compact-output '[.attempts[]? | [.outcome, .reason, .status, .total_ms]]' <<< "${result}" 2> /dev/null)"
    note "outcome $(value .outcome "${result}"), reason $(value .reason "${result}"); gaps at the site, ms: $(jq --compact-output '[range(1; length) as $i | .[$i].at - .[$i - 1].at]' <<< "${got}")"
    equal "${label} L${level}: answered, finished, timeout" "${STATUS} $(value .state) $(value .outcome)" "200 finished timeout"
    check "${label} L${level}: ${n} attempts, each a timeout" "[.attempts[].outcome] == ([range(${n})] | map(\"timeout\"))" "${result}"
    check "${label} L${level}: each attempt took 3 s, at most 5" '(.attempts | length) > 0 and all(.attempts[]; .total_ms >= 2900 and .total_ms <= 5000)' "${result}"
    equal "${label} L${level}: the whole request took 8 to 75 s" "$(awk -v t="${TOOK}" 'BEGIN { print (t >= 8 && t <= 75) ? "yes" : "no: " t " s" }')" yes
    equal "${label} L${level}: control, the site got ${n} requests" "$(jq length <<< "${got}")" "${n}"
    check "${label} L${level}: at least 2 s of pause after each 3 s attempt" 'length >= 2 and ([range(1; length) as $i | .[$i].at - .[$i - 1].at] | all(. >= 4500))' "${got}"
    if [ "${level}" = 0 ]; then
        check "${label} L0: no persona, the pool's exit each time" 'all(.attempts[]; .persona == null and .exit == "pool")' "${result}"
        equal "${label} L0: the site saw one address three times" "$(jq '[.[].from] | unique | length' <<< "${got}")" 1
    else
        check "${label} L1: each retry is another persona than the one before" '[.attempts[].persona] as $p | ($p | length) == 2 and all($p[]; . != null) and $p[0] != $p[1]' "${result}"
        check "${label} L1: the site saw another address at each retry" 'length == 2 and .[0].from != .[1].from' "${got}"
    fi
    if [ -n "${hang}" ]; then
        for i in $(seq 1 10); do
            ends="$(held "${host}" "$(arrivals "${host}" "${hang}" "${hang_skip}")")"
            jq --exit-status --argjson n "${n}" 'length == $n and all(. != null)' <<< "${ends}" > /dev/null && break
            sleep 1
        done
        check "${label} L${level}: Kage ended each of the ${n} connections within 6 s" "length == ${n} and all(. != null and . <= 6000)" "${ends}"
    fi
    call GET "/v1/results/${id}"
    equal "${label} L${level}: the stored result says the same" "${STATUS} $(value .outcome) $(value '.attempts | length')" "200 timeout ${n}"

    if [ "${level}" = 1 ]; then free "${label} L1, afterwards"; else keep; fi

    # The site paused itself. After the pause it is asked again and answers.
    local before
    before="$(site_log "${host}" | jq '[.[] | select(.ev == "req" and (.path | startswith("/fast")))] | length')"
    CALL_LIMIT=170 fetch "${after}" "${level}" '"timeout_ms":10000,"max_retries":0'
    if [ "$(value .reason)" = server_errors ]; then
        local until_at wait_s
        until_at="$(value .retry_at)"
        wait_s=$(($(date -d "${until_at}" +%s 2> /dev/null || echo 0) - $(date +%s)))
        note "refused server_errors, retry_at in ${wait_s} s"
        equal "${label} L${level}: the refusal's retry_at is at most 31 s ahead" "$([ "${wait_s}" -le 31 ] && [ "${wait_s}" -ge -1 ] && echo yes)" yes
        if [ "${wait_s}" -gt 0 ] && [ "${wait_s}" -le 60 ]; then sleep $((wait_s + 1)); fi
        CALL_LIMIT=170 fetch "${after}" "${level}" '"timeout_ms":10000,"max_retries":0'
    fi
    equal "${label} L${level}: after the pause the site is read" "${STATUS} $(value .outcome) $(value .reason)" "200 ok null"
    note "read $((SECONDS - since)) s after the last timeout"
    # Three timeouts in a row pause a site; the two of level 1 need not.
    if [ "${level}" = 0 ]; then
        equal "${label} L0: not before 27 s, not after 75 s" "$([ $((SECONDS - since)) -ge 27 ] && [ $((SECONDS - since)) -le 75 ] && echo yes)" yes
    else
        equal "${label} L1: not after 75 s" "$([ $((SECONDS - since)) -le 75 ] && echo yes)" yes
    fi
    equal "${label} L${level}: control, the follow-up reached the site once" \
        "$(($(site_log "${host}" | jq '[.[] | select(.ev == "req" and (.path | startswith("/fast")))] | length') - before))" 1
}

for level in 0 1; do
    slow "silent" try-a.test "${level}" "https://try-a.test/silent?k=${level}" "/silent?k=${level}" "/silent?k=${level}" "https://try-a.test/fast?k=silent${level}"
    slow "half a head" try-b.test "${level}" "https://try-b.test/halfhead?k=${level}" "/halfhead?k=${level}" "/halfhead?k=${level}" "https://try-b.test/fast?k=half${level}"
    slow "head, no body" try-c.test "${level}" "https://try-c.test/nobody?k=${level}" "/nobody?k=${level}" "/nobody?k=${level}" "https://try-c.test/fast?k=nobody${level}"
    slow "a byte a second" try-d.test "${level}" "https://try-d.test/drip?k=${level}" "/drip?k=${level}" "/drip?k=${level}" "https://try-d.test/fast?k=drip${level}"
    slow "slow redirect, slow page" try-e.test "${level}" "https://try-e.test/hop?k=${level}" "/hop?k=${level}" "/late?k=${level}" "https://try-e.test/fast?k=hop${level}"
    slow "TLS never answered" try-f.test "${level}" "https://try-f.test/x?k=${level}" "/mute" "/mute" "http://try-f.test/fast?k=mute${level}"
    # Over plain http the bench's proxy does not pass a hang-up on, so that is not asked.
    slow "silent, plain http" try-a.test "${level}" "http://try-a.test/silent?k=p${level}" "/silent?k=p${level}" "" "http://try-a.test/fast?k=plain${level}"
done

# --- a slow site is nobody's fault but its own ------------------------------------
equal "control: the personas' rows for the slow sites are there" "$([ "$(sql "SELECT count(*) FROM persona_domain_state WHERE domain LIKE 'try-%'")" -ge 1 ] && echo yes)" yes
equal "no persona cools on any site" "$(sql "SELECT count(*) FROM persona_domain_state WHERE cooldown_until IS NOT NULL")" 0
equal "no breaker counted anything or opened" "$(sql "SELECT count(*) FROM domain_breakers WHERE state <> 'closed' OR block_count_1h > 0")" 0
proxies="$(cli proxy list --json)"
equal "all three proxies are still healthy" "$(jq --compact-output '[.proxies[].state]' <<< "${proxies}")" '["healthy","healthy","healthy"]'

finish
