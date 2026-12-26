#!/usr/bin/env bash
# try: one proxy answers a tunnel and a plain request with 407, 403, 451, 502, 503 and 302, at levels 0, 1 and 2
# limit: 40m
#
# What is expected is in the report's list, from the documents. The three
# proxies run proxy069.mjs (below). proxy-a keeps the rules and one log for
# all of them: for a site with a rule, the FIRST proxy asked for it is the one
# that refuses it (at level 0 that is the site's exit), the other two relay.
# So "one persona's proxy only", whichever persona the scheduler chose.
# An https target has no TLS site behind it: what matters is the refusal of
# the CONNECT, and which proxy is asked next. A plain target is the responder.
# (A proxy that cannot reach proxy-a relays, as at the start of the world.)
# Left out, because tests/e2e/fetch.sh (F204) has it: a 403 at level 2.
set -uo pipefail
source "${QA3}/lib.sh"

# --- the proxy -----------------------------------------------------------

cat > "${OUT}/proxy069.mjs" <<'JS'
import http from 'node:http';
import net from 'node:net';

const [name, user, pass] = process.argv.slice(2);
const expected = `Basic ${Buffer.from(`${user}:${pass}`).toString('base64')}`;
const rules = new Map();
const log = [];

function decide(who, kind, host, path) {
  const rule = rules.get(host);
  if (!rule || rule.off) return 0;
  // A plain request for anything but the page asked for (a favicon, the
  // address a 302 named) is relayed.
  if (kind === 'plain' && path !== '/p') {
    log.push({ who, kind, host, path, code: 0 });
    return 0;
  }
  if (rule.who === 'first') rule.winner ??= who;
  const code = rule.who === 'all' || rule.winner === who ? rule.code : 0;
  log.push({ who, kind, host, path, code });
  return code;
}
const ask = async (kind, host, path) => {
  if (name === 'proxy-a') return decide(name, kind, host, path);
  const query = new URLSearchParams({ who: name, kind, host, path });
  const answer = await fetch(`http://proxy-a:3128/__ask?${query}`);
  return (await answer.json()).code;
};
const extra = (code, location) => ({
  ...(code === 407 ? { 'proxy-authenticate': 'Basic realm="provider"' } : {}),
  ...(code === 302 ? { location } : {}),
});

const server = http.createServer(async (req, res) => {
  if ((req.url ?? '').startsWith('/')) {
    const at = new URL(req.url, 'http://proxy.invalid');
    const q = at.searchParams;
    let answer = {};
    if (at.pathname === '/__rule') {
      rules.set(q.get('host'), { code: Number(q.get('code')), who: q.get('who') });
      answer = 'ok';
    } else if (at.pathname === '/__off') {
      const rule = rules.get(q.get('host'));
      if (rule) rule.off = true;
      answer = 'ok';
    } else if (at.pathname === '/__ask') {
      answer = { code: decide(q.get('who'), q.get('kind'), q.get('host'), q.get('path')) };
    } else if (at.pathname === '/__log') {
      answer = log;
    }
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(typeof answer === 'string' ? answer : JSON.stringify(answer));
    return;
  }
  const url = new URL(req.url);
  if (req.headers['proxy-authorization'] !== expected) {
    res.writeHead(407, { ...extra(407), 'content-length': '0', connection: 'close' }).end();
    return;
  }
  const code = await ask('plain', url.hostname, url.pathname).catch(() => 0);
  if (code) {
    const location = `http://${url.host}/moved`;
    res.writeHead(code, { ...extra(code, location), 'content-length': '0', connection: 'close' }).end();
    return;
  }
  const headers = { ...req.headers };
  delete headers['proxy-authorization'];
  delete headers['proxy-connection'];
  const upstream = http.request(
    { host: url.hostname, port: Number(url.port || 80), method: req.method, path: url.pathname + url.search, headers },
    (answer) => {
      res.writeHead(answer.statusCode ?? 502, answer.rawHeaders);
      answer.pipe(res);
    },
  );
  upstream.on('error', () => (res.headersSent ? res.destroy() : res.writeHead(502).end()));
  req.pipe(upstream);
});

server.on('connect', async (req, socket, head) => {
  const [host, port] = (req.url ?? '').split(':');
  const refuse = (code) => {
    const lines = Object.entries(extra(code, `http://${host}:8091/moved`)).map(([k, v]) => `${k}: ${v}\r\n`);
    socket.end(`HTTP/1.1 ${code} Refused\r\n${lines.join('')}Content-Length: 0\r\nConnection: close\r\n\r\n`);
  };
  if (req.headers['proxy-authorization'] !== expected) return refuse(407);
  const code = await ask('tunnel', host, '').catch(() => 0);
  if (code) return refuse(code);
  const upstream = net.connect(port === '8443' ? 8091 : Number(port), host, () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on('error', () => socket.end());
  socket.on('error', () => upstream.destroy());
  socket.on('close', () => upstream.destroy());
});

server.on('connection', (socket) => socket.on('error', () => {}));
server.listen(3128, '0.0.0.0');
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
JS
chmod a+rx "${OUT}"
chmod a+r "${OUT}/proxy069.mjs"

# --- the cells and the world ---------------------------------------------

# kind (s: tunnel, p: plain), code, level. Level 2 with 407 comes first: a
# page is only given back there while the persona has no other connection.
CELLS=("s 407 2" "p 407 2")
for code in 407 403 451 502 503 302; do
    for kind in s p; do
        for level in 0 1 2; do
            if [ "${level}" = 2 ] && { [ "${code}" = 403 ] || [ "${code}" = 407 ]; }; then continue; fi
            CELLS+=("${kind} ${code} ${level}")
        done
    done
done
NAMES=()
for cell in "${CELLS[@]}"; do
    read -r kind code level <<< "${cell}"
    NAMES+=("r${code}${kind}${level}.test")
done
for code in 403 502 407 302; do NAMES+=("r${code}all.test"); done
ALIASES="$(IFS=,; echo "${NAMES[*]}")"

{
    echo "services:"
    echo "  responder:"
    echo "    networks:"
    echo "      default:"
    echo "        aliases: [${ALIASES}]"
    for one in a b c; do
        echo "  proxy-${one}:"
        echo "    volumes:"
        echo "      - $(realpath "${OUT}/proxy069.mjs"):/try/proxy.mjs:ro"
        echo "    command: [/try/proxy.mjs, proxy-${one}, provider-${one}, e2e-only-${one}]"
    done
} > "${OUT}/overlay069.yaml"

up "--overlay=${OUT}/overlay069.yaml" || exit 3

WORDS='This page is read through a proxy of the test world. It has a few sentences of ordinary text, so that nothing about it looks empty or like a wall. A reader would see a heading and a paragraph.'
page "{\"path\":\"/p\",\"body\":\"<html><head><title>Page</title></head><body><h1>The page</h1><p>${WORDS}</p></body></html>\"}" || exit 3
page "{\"path\":\"/moved\",\"body\":\"<html><head><title>Moved</title></head><body><h1>Moved here</h1><p>${WORDS}</p></body></html>\"}" || exit 3

HEALTHY='proxy-a:healthy proxy-b:healthy proxy-c:healthy'
states() { sql "SELECT string_agg(host || ':' || state, ' ' ORDER BY host) FROM proxies WHERE retired_at IS NULL"; }
all_healthy() { [ "$(states)" = "${HEALTHY}" ]; }
must until_true 90 "all three proxies are healthy before the first cell" all_healthy

rule() { [ "$(get "http://proxy-a:3128/__rule?host=$1&code=$2&who=$3")" = ok ] || { _bench "no rule for $1"; return 1; }; }
rule_off() { [ "$(get "http://proxy-a:3128/__off?host=$1")" = ok ] || _bench "the rule for $1 stays"; }
proxy_log() { get http://proxy-a:3128/__log; }
booked_cooling() { sql "SELECT count(*) FROM persona_domain_state WHERE domain = '$1' AND cooldown_until > now()"; }
breaker() { sql "SELECT coalesce((SELECT block_count_1h FROM domain_breakers WHERE domain = '$1'), 0) || '|' || coalesce((SELECT paused_until > now() FROM domain_breakers WHERE domain = '$1'), false)"; }
day_of() { sql "SELECT coalesce(sum(s.requests_today), 0) FROM persona_domain_state s JOIN personas pe ON pe.id = s.persona_id JOIN proxies p ON p.id = pe.proxy_id WHERE s.domain = '$1' AND p.host = '$2'"; }
summary() { value '{outcome, status, reason, final_url, block: .block.type, attempts: [.attempts[]? | {outcome, reason, status, engine, exit}]} | tojson'; }

# --- part 1: one proxy refuses -------------------------------------------

cell() { # kind code level
    local kind="$1" code="$2" level="$3" host url name log refuser asked_of first n
    host="r${code}${kind}${level}.test"
    if [ "${kind}" = s ]; then url="https://${host}:8443/p"; name="L${level} tunnel ${code}"; else url="http://${host}:8091/p"; name="L${level} plain ${code}"; fi

    # What the documents say (the report's list).
    local again=yes cools=0 blocks='0|false'
    local first_want=''
    local day=''
    local final=''
    local status_want=''
    case "${kind}${code}" in
    s407) first_want=provider_error/proxy_failed day=0 ;;
    s302) first_want=provider_error/proxy_failed day=1 ;;
    s403 | s451) first_want=provider_error/proxy_refused again=no final=refused ;;
    s502 | s503)
        first_want=provider_error/connection_failed day=1
        if [ "${level}" = 2 ]; then first_want=provider_error/navigation_failed; fi
        ;;
    p407) first_want=provider_error/proxy_failed day=1 final=ok ;;
    p403 | p451)
        day=1 status_want="${code}"
        if [ "${level}" = 2 ]; then
            first_want=provider_error/navigation_failed final=ok
        elif [ "${code}" = 451 ]; then
            first_want=ok again=no
        else
            first_want=forbidden
            if [ "${level}" = 0 ]; then again=no; else final=ok cools=1 blocks='1|false'; fi
        fi
        ;;
    p502 | p503)
        first_want=provider_error day=1 status_want="${code}" final=ok
        if [ "${level}" = 2 ]; then first_want=provider_error/navigation_failed; fi
        ;;
    p302) first_want=ok again=no final=moved ;;
    esac

    rule "${host}" "${code}" first || return 0
    fetch "${url}" "${level}" '"max_retries":1'
    log="$(proxy_log)"
    refuser="$(jq -r --arg h "${host}" '[.[] | select(.host == $h and .code != 0)][0].who // empty' <<< "${log}")"
    asked_of="$(jq -r --arg h "${host}" '[.[] | select(.host == $h) | .who] | unique | length' <<< "${log}")"
    echo "---- ${name}: ${host}, refused by ${refuser:-nobody}, proxies asked: ${asked_of}, took ${TOOK}s"
    note "HTTP ${STATUS} $(summary)"
    note "proxy log: $(jq -c --arg h "${host}" '[.[] | select(.host == $h) | "\(.who) \(.kind) \(.path) \(.code)"]' <<< "${log}")"
    if [ -z "${refuser}" ]; then
        not_met "${name}: a proxy was asked for the page and refused it"
        return 0
    fi
    pass "${name}: a proxy was asked for the page and refused it"
    equal "${name}: the request is answered" "${STATUS}" 200

    first="$(value '.attempts[0] | "\(.outcome)/\(.reason)"')"
    case "${first_want}" in
    */*) equal "${name}: the first attempt" "${first}" "${first_want}" ;;
    *) equal "${name}: the first attempt's outcome" "${first%%/*}" "${first_want}" ;;
    esac
    if [ -n "${status_want}" ]; then equal "${name}: the first attempt's status" "$(value '.attempts[0].status')" "${status_want}"; fi

    n="$(value '.attempts | length')"
    if [ "${level}" = 0 ]; then
        equal "${name}: no other address was asked for this site" "${asked_of}" 1
        case "${kind}${code}" in
        s407 | s302 | p407) note "attempts at level 0 for a proxy's own failure (the documents say nothing): ${n}" ;;
        *) equal "${name}: attempts" "${n}" "$([ "${again}" = yes ] && echo 2 || echo 1)" ;;
        esac
    else
        equal "${name}: attempts" "${n}" "$([ "${again}" = yes ] && echo 2 || echo 1)"
        equal "${name}: proxies asked for this site" "${asked_of}" "$([ "${again}" = yes ] && echo 2 || echo 1)"
        if [ "${again}" = yes ]; then check "${name}: the retry is another persona's" '.attempts | length > 1 and .[0].persona != .[1].persona'; fi
    fi

    case "${final}" in
    refused)
        equal "${name}: the caller is told proxy_refused, and no block" "$(value '"\(.outcome)/\(.reason)/\(.block)"')" provider_error/proxy_refused/null
        ;;
    ok)
        if [ "${level}" != 0 ]; then
            equal "${name}: the retry read the page" "$(value '"\(.outcome) \(.status)"')" "ok 200"
        fi
        ;;
    moved)
        equal "${name}: followed like the site's own redirect" "$(value '"\(.outcome) \(.status) \(.final_url)"')" "ok 200 http://${host}:8091/moved"
        ;;
    esac

    equal "${name}: personas cooling for the site" "$(booked_cooling "${host}")" "${cools}"
    equal "${name}: the site's breaker (blocks|paused)" "$(breaker "${host}")" "${blocks}"
    if [ "${level}" != 0 ]; then
        if [ -n "${day}" ]; then
            equal "${name}: pages of the day of the persona behind ${refuser}" "$(day_of "${host}" "${refuser}")" "${day}"
        else
            note "pages of the day of the persona behind ${refuser} (the documents say nothing): $(day_of "${host}" "${refuser}")"
        fi
    fi
    equal "${name}: the proxies' states" "$(states)" "${HEALTHY}"
    rule_off "${host}"
}

for one in "${CELLS[@]}"; do
    # shellcheck disable=SC2086
    cell ${one}
done

# --- part 2: every proxy refuses, three attempts, and the site's pause -----

# Then the rule goes and the same site is read over plain http: a pause of
# 30 s is waited out by the fetch, or refuses it.
not_paused_or_paused() { # name
    if [ "$(value .reason)" = server_errors ] || awk -v t="${TOOK}" 'BEGIN { exit !(t >= 20) }'; then
        echo paused
    elif [ "$(value .outcome)" = ok ]; then
        echo "not paused"
    else
        echo "no answer from the site"
    fi
}
after() { # code paused-wanted
    local host="r$1all.test"
    rule_off "${host}"
    fetch "http://${host}:8091/p" 1 '"max_retries":0'
    note "afterwards: HTTP ${STATUS}, took ${TOOK}s, $(summary)"
    equal "three times $1: the site afterwards" "$(not_paused_or_paused)" "$2"
    equal "three times $1: no persona cools for the site" "$(booked_cooling "${host}")" 0
    equal "three times $1: the site's breaker (blocks|paused)" "$(breaker "${host}")" "0|false"
}
refused_thrice() { # code
    local host="r$1all.test"
    proxy_log | jq -r --arg h "${host}" '[.[] | select(.host == $h and .code != 0)] | length'
}

# 502 first as the control that a pause can be seen here at all.
for code in 502 407 302; do
    host="r${code}all.test"
    rule "${host}" "${code}" all || continue
    fetch "https://${host}:8443/p" 1 '"max_retries":2'
    echo "---- every proxy answers ${code} to the tunnel, level 1"
    note "HTTP ${STATUS} $(summary)"
    case "${code}" in
    502) want=provider_error/connection_failed ;;
    *) want=provider_error/proxy_failed ;;
    esac
    equal "three times ${code}: three attempts, each ${want}" "$(value '[.attempts[] | "\(.outcome)/\(.reason)"] | "\(length) \(unique | join(","))"')" "3 ${want}"
    equal "three times ${code}: the proxies refused three times at least" "$([ "$(refused_thrice "${code}")" -ge 3 ] && echo yes)" yes
    if [ "${code}" = 502 ]; then after 502 paused; else after "${code}" "not paused"; fi
done

host=r403all.test
if rule "${host}" 403 all; then
    echo "---- every proxy answers 403 to the tunnel, three requests at level 1"
    for turn in 1 2 3; do
        fetch "https://${host}:8443/p" 1
        note "HTTP ${STATUS} $(summary)"
        equal "403, request ${turn}: one attempt, proxy_refused" "$(value '"\(.attempts | length) \(.outcome)/\(.reason)"')" "1 provider_error/proxy_refused"
    done
    equal "three times 403: the proxies refused three times at least" "$([ "$(refused_thrice 403)" -ge 3 ] && echo yes)" yes
    after 403 "not paused"
fi

equal "at the end all three proxies are healthy" "$(states)" "${HEALTHY}"
note "kage's lines about proxies and pauses, the last 40:"
klog kage | grep -i -E 'proxy|paus' | tail -n 40 | cut -c 1-400 | sed 's/^/     | /'
finish
