#!/usr/bin/env bash
# try: a script's request to another origin at level 1: what each answer to its preflight makes of it, what is remembered, a preflight body that never ends
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# Firefox only: a Chrome persona has no level 1. Three proxies, three personas.
up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3

# --- the other origins ------------------------------------------------------
# try-a: what ends well. try-b: refused by cors. try-c: 403. try-d: 429.
# try-e: 500 to the OPTIONS. try-f: 500 to the request itself (the control).
# The path says what is answered; the server logs every request with its time.

TMP="$(mktemp --directory /tmp/qa3-080.XXXXXX)"
chmod 755 "${TMP}"
cat > "${TMP}/site.mjs" <<'JS'
import http from 'node:http';
const seen = {};
http.createServer((req, res) => {
  req.on('error', () => {});
  res.on('error', () => {});
  const path = req.url.replace(/^https?:\/\/[^/]+/, '');
  const method = req.method;
  const k = `${method} ${path}`;
  seen[k] = (seen[k] ?? 0) + 1;
  const asked = req.headers['access-control-request-headers'] ?? '';
  const origin = req.headers.origin ?? '*';
  console.log(JSON.stringify({ method, path, t: Date.now(), asked, origin }));
  const grant = (more = {}) => ({ 'access-control-allow-origin': origin, 'access-control-allow-headers': asked, ...more });
  const empty = (status, headers = {}) => { res.writeHead(status, { 'content-length': '0', ...headers }); res.end(); };
  const json = (status) => {
    res.writeHead(status, { 'content-type': 'application/json', 'access-control-allow-origin': origin });
    res.end('{"ok":true,"words":"the answer of the other origin to the request itself"}');
  };
  if (method !== 'OPTIONS') {
    json(path === '/get500' ? 500 : 200);
    return;
  }
  switch (path) {
    case '/refused': empty(204); return;
    case '/one-of-two': empty(204, grant({ 'access-control-allow-headers': 'x-requested-with' })); return;
    case '/redirect': empty(302, grant({ location: '/moved' })); return;
    case '/forbidden': empty(403); return;
    case '/busy': empty(429); return;
    case '/options500': json(500); return;
    case '/later': empty(204, seen[k] === 1 ? {} : grant({ 'access-control-max-age': '600' })); return;
    case '/age-600': case '/two-remembered': empty(204, grant({ 'access-control-max-age': '600' })); return;
    case '/age-3': empty(204, grant({ 'access-control-max-age': '3' })); return;
    case '/slow': setTimeout(() => empty(204, grant()), 4000); return;
    case '/late-body':
    case '/endless': {
      // Chunked: the headers grant, some bytes, then silence. /late-body ends
      // after 2 s, /endless only long after the fetch's time limit.
      res.writeHead(200, grant({ 'content-type': 'text/plain' }));
      res.write('some bytes');
      const timer = setTimeout(() => res.end(), path === '/endless' ? 90000 : 2000);
      res.on('close', () => {
        clearTimeout(timer);
        console.log(JSON.stringify({ method: 'CLOSED', path, t: Date.now(), ended: res.writableEnded }));
      });
      return;
    }
    default: empty(204, grant());
  }
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS

session=''
cleanup() {
    local s
    [ -z "${session}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${session}" > /dev/null 2>&1
    for s in a b c d e f; do
        served "try-${s}.test" > "${OUT}/try-${s}.log" 2>&1
        docker rm --force "qa3-${WORLD}-try-${s}.test" > /dev/null 2>&1
    done
    rm -rf "${TMP}"
}
trap cleanup EXIT
for s in a b c d e f; do serve "try-${s}.test" "${TMP}/site.mjs" || exit 3; done

# log <letter>: what that site was asked, as a JSON array.
log() { served "try-$1.test" | { grep '^{' || true; } | jq --slurp --compact-output .; }
# n <letter> <path> <method>: how often.
n() { log "$1" | jq --arg p "$2" --arg m "$3" '[.[] | select(.path == $p and .method == $m)] | length'; }
# at <letter> <path> <method> [which]: the site's own time of the last (or the nth, from 0) of them, ms.
at() { log "$1" | jq --arg p "$2" --arg m "$3" --argjson i "${4:--1}" '[.[] | select(.path == $p and .method == $m)] | .[$i].t // 0'; }
# asked_for <letter> <path>: the names the last OPTIONS asked about, sorted.
asked_for() {
    log "$1" | jq --raw-output --arg p "$2" '[.[] | select(.path == $p and .method == "OPTIONS")] | last | .asked // ""
        | ascii_downcase | gsub(" "; "") | split(",") | sort | join(",")'
}

# The page whose script asks: another site than every try-x, over plain http.
PAGE="http://page-a.test:8091/list"
ORIGIN="http://page-a.test:8091"
ONE='"X-Requested-With":"XMLHttpRequest"'
TWO="\"X-Requested-With\":\"XMLHttpRequest\",\"X-CSRF-Token\":\"t$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')\""

# ask <letter> <path> <fetch|xhr> <headers members> [more members]
ask() {
    fetch "http://try-$1.test$2" 1 "\"request_kind\":\"$3\",\"headers\":{\"Referer\":\"${PAGE}\",$4}${5:+,$5}"
    note "$2: HTTP ${STATUS}, ${TOOK} s, $(value '{outcome, reason, status, block: (.block != null), attempts: [.attempts[] | {outcome, reason, status}]} | tojson')"
}
# counted <what> <letter> <path> <OPTIONS> <real requests>: the site's word.
counted() {
    local options real
    options="$(n "$2" "$3" OPTIONS)" real="$(n "$2" "$3" GET)"
    if [ "${options}" = 0 ] && [ "$4" != 0 ]; then
        not_met "$1: the preflight never reached the site (real requests: ${real})"
        return
    fi
    equal "$1: OPTIONS and real requests at the site" "${options}/${real}" "$4/$5"
}
ended() { check "$1: the caller is told $2 ${3:-}" ".outcome == \"$2\" and (.reason // \"\") == \"${3:-}\""; }
tried() { equal "$1: attempts" "$(value '.attempts | length')" "$2"; }

# --- 1, 2: granted ----------------------------------------------------------

for kind in fetch xhr; do
    ask a "/granted-${kind}" "${kind}" "${ONE}"
    ended "granted, ${kind}" ok
    counted "granted, ${kind}" a "/granted-${kind}" 1 1
    equal "granted, ${kind}: the preflight names the header" "$(asked_for a "/granted-${kind}")" x-requested-with
    equal "granted, ${kind}: it names the page's origin" \
        "$(log a | jq --raw-output --arg p "/granted-${kind}" '[.[] | select(.path == $p and .method == "OPTIONS")] | last | .origin')" "${ORIGIN}"
    equal "granted, ${kind}: the preflight came first" \
        "$(log a | jq --raw-output --arg p "/granted-${kind}" '[.[] | select(.path == $p)] | first | .method // "nothing"')" OPTIONS
done

# --- 3, 4, 7: refused. The default max_retries (2) holds, so one attempt means not retried

ask b /refused fetch "${ONE}"
ended "nothing granted" provider_error cors_refused
tried "nothing granted" 1
counted "nothing granted" b /refused 1 0

ask b /one-of-two xhr "${TWO}"
equal "control: two headers were asked about" "$(asked_for b /one-of-two)" x-csrf-token,x-requested-with
ended "one header of two granted" provider_error cors_refused
tried "one header of two granted" 1
counted "one header of two granted" b /one-of-two 1 0

ask b /redirect fetch "${ONE}"
ended "a redirect to the preflight" provider_error cors_refused
tried "a redirect to the preflight" 1
counted "a redirect to the preflight" b /redirect 1 0
equal "a redirect to the preflight: it is not followed" "$(($(n b /moved OPTIONS) + $(n b /moved GET)))" 0

ask c /forbidden xhr "${ONE}"
ended "403 naming no vendor" provider_error cors_refused
tried "403 naming no vendor" 1
counted "403 naming no vendor" c /forbidden 1 0

# --- 5: 429 -----------------------------------------------------------------

ask d /busy fetch "${ONE}"
check "429: the outcome is rate_limited" '.outcome == "rate_limited"'
tried "429" 3
counted "429" d /busy 3 0
equal "429: three different personas" "$(value '[.attempts[].persona] | unique | length')" 3

# --- 6: 500, beside a 500 to the request itself -----------------------------

ask f /get500 fetch "${ONE}"
control="$(value '{outcome, reason, attempts: (.attempts | length), block: (.block != null)} | tojson')"
control_options="$(n f /get500 OPTIONS)" control_real="$(n f /get500 GET)"
note "500 to the request itself: ${control}, at the site ${control_options} OPTIONS and ${control_real} requests"
ask e /options500 fetch "${ONE}"
if [ "${control_real}" -ge 1 ]; then
    equal "500 to the OPTIONS: outcome, reason, attempts and block as for a 500 to the request" \
        "$(value '{outcome, reason, attempts: (.attempts | length), block: (.block != null)} | tojson')" "${control}"
    counted "500 to the OPTIONS" e /options500 "${control_real}" 0
else
    not_met "500: the control's request never reached its site"
fi

# --- 8: slow, and slower than the time limit --------------------------------

ask a /slow xhr "${ONE}"
ended "OPTIONS answered after 4 s" ok
counted "OPTIONS answered after 4 s" a /slow 1 1
check "OPTIONS answered after 4 s: the fetch's own time holds it (timing.total_ms)" '.timing.total_ms >= 3900'

# The responder holds every method; its log says which came. timeout_ms 5000 (shipped 30 s).
page '{"host":"page-b.test","path":"/too-slow","delay_ms":30000,"body":"late"}' || exit 3
fetch "http://page-b.test:8091/too-slow" 1 "\"request_kind\":\"fetch\",\"headers\":{\"Referer\":\"${PAGE}\",${ONE}},\"timeout_ms\":5000"
note "/too-slow: HTTP ${STATUS}, ${TOOK} s, $(value '{outcome, reason, attempts: [.attempts[] | {outcome, reason}]} | tojson')"
# m <method>: how often the responder was asked for /too-slow.
m() { pages_seen | jq --arg m "$1" '[.[] | select(.host == "page-b.test" and .url == "/too-slow" and .method == $m)] | length'; }
check "OPTIONS slower than timeout_ms: the outcome is timeout" '.outcome == "timeout"'
tried "OPTIONS slower than timeout_ms" 3
if [ "$(m OPTIONS)" -ge 1 ]; then
    equal "OPTIONS slower than timeout_ms: OPTIONS and real requests at the site" "$(m OPTIONS)/$(m GET)" 3/0
else
    not_met "OPTIONS slower than timeout_ms: the preflight never reached the site (real requests: $(m GET))"
fi

# --- 12: a preflight whose body ends late, and one whose body never ends ----

ask a /late-body fetch "${ONE}" '"max_retries":0,"timeout_ms":25000'
ended "control: a chunked preflight body that ends after 2 s" ok
counted "control: a chunked preflight body that ends after 2 s" a /late-body 1 1
note "/late-body: the request came $(($(at a /late-body GET) - $(at a /late-body OPTIONS))) ms after the OPTIONS"

ask a /endless fetch "${ONE}" '"max_retries":0,"timeout_ms":25000'
note "/endless: attempt total_ms $(value '.attempts[0].total_ms') (0 at level 1 is known, F552); the fetch took ${TOOK} s"
note "/endless: $(log a | jq --raw-output '[.[] | select(.path == "/endless")] as $l | ($l[0].t) as $t0 | [$l[] | "\(.method) +\(.t - $t0) ms\(if .method == "CLOSED" then " (body ended by the site: \(.ended))" else "" end)"] | join(", ")')"
ended "a preflight body that never ends" ok
counted "a preflight body that never ends" a /endless 1 1
if [ "$(n a /endless OPTIONS)" -ge 1 ]; then
    equal "a preflight body that never ends: the request does not wait for it (under 15 s of 25)" \
        "$(jq --null-input --arg t "${TOOK}" '($t | tonumber) < 15')" true
    equal "control: the site had not ended the body by then" \
        "$(log a | jq '[.[] | select(.path == "/endless" and .method == "CLOSED" and .ended)] | length')" 0
else
    not_met "a preflight body that never ends: the OPTIONS never came"
fi

# --- 9, 10, 11: what is remembered, in one session, so by one persona -------

call POST /v1/sessions '{"id":"s080","persona":{"engines":["firefox"]}}'
expect 201 "the session is opened"
if [ "${STATUS}" = 201 ]; then
session=s080
S='"session_id":"s080"'
PERSONAS=()
# still_across <path>: every real request of that path came from the page's origin,
# so a preflight was due for it (a session goes on from the page it read last).
still_across() {
    [ "$(log a | jq --arg p "$1" --arg o "${ORIGIN}" '[.[] | select(.path == $p and .method == "GET")] | length > 0 and all(.origin == $o)')" = true ]
}
# in_session <path> <headers members>
in_session() {
    ask a "$1" fetch "$2" "${S}"
    PERSONAS+=("$(value '.persona.id // empty')")
}

in_session /age-600 "${ONE}"
ended "Max-Age 600, first request" ok
in_session /age-600 "${ONE}"
ended "Max-Age 600, second request" ok
if still_across /age-600; then
    counted "Max-Age 600: the second request asks nothing" a /age-600 1 2
else
    not_met "/age-600: a real request did not come from the page's origin, so nothing was due"
fi

in_session /age-3 "${ONE}"
ended "Max-Age 3, first request" ok
sleep 6 # the lifetime itself is what is waited for
in_session /age-3 "${ONE}"
ended "Max-Age 3, a request after it" ok
counted "Max-Age 3: asked again after it" a /age-3 2 2

in_session /age-none "${ONE}"
ended "no Max-Age, first request" ok
in_session /age-none "${ONE}"
ended "no Max-Age, a request at once" ok
gap=$(($(at a /age-none GET 1) - $(at a /age-none OPTIONS 0)))
if [ "${gap}" -lt 4000 ]; then
    if still_across /age-none; then
        counted "no Max-Age: a request ${gap} ms later asks nothing" a /age-none 1 2
    else
        not_met "/age-none: a real request did not come from the page's origin, so nothing was due"
    fi
else
    not_met "no Max-Age, within: the second request came ${gap} ms after the preflight"
fi
before="$(n a /age-none OPTIONS)"
sleep 7 # the 5 seconds of an answer without one
in_session /age-none "${ONE}"
ended "no Max-Age, a request after 7 s" ok
equal "no Max-Age: asked again after 7 s (new OPTIONS, all real requests)" \
    "$(($(n a /age-none OPTIONS) - before))/$(n a /age-none GET)" 1/3

in_session /two-remembered "${ONE}"
ended "one header, granted" ok
counted "one header, granted" a /two-remembered 1 1
in_session /two-remembered "${TWO}"
ended "then two headers" ok
counted "then two headers: asked again" a /two-remembered 2 2
equal "then two headers: both are asked about" "$(asked_for a /two-remembered)" x-csrf-token,x-requested-with

in_session /later "${ONE}"
ended "refused the first time" provider_error cors_refused
counted "refused the first time" a /later 1 0
in_session /later "${ONE}"
ended "granted the second time" ok
counted "a refusal is not held against the next request" a /later 2 1

one_persona="$(printf '%s\n' "${PERSONAS[@]}" | sort -u | grep --count .)"
if [ "${one_persona}" = 1 ]; then pass "control: the session's requests were one persona's"; else not_met "the session's requests were of ${one_persona} personas"; fi
else
    not_met "what is remembered, and a refusal asked again: no session to hold to one persona"
fi

finish
