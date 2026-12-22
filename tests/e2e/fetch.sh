#!/usr/bin/env bash
# End-to-end test of the fetch pipeline (spec §3.2, §8, §11, §12): the
# compose stack with real browsers, real personas on a static proxy list,
# and a world of its own to fetch from (deploy/compose.e2e.yaml). Nothing
# here needs or reaches the internet.
#
# It shows, with `kage fetch` as the one way in:
#   - a page of the fixture site fetched in a persona's browser on both
#     engines at level 3, with the behavior of a person asked for and
#     performed, at the pace of the domain's policy, through the forwarder
#     and the persona's own proxy;
#   - the same page at every level (spec §25), with what the site saw of
#     each: a person at 3, a browser that loads the page and does nothing
#     at 2, a plain client that says it is Kage at 0, from the site's
#     scout's address; at 1 a Firefox persona's own http client (Kage's
#     profile `firefox_156`, ADR 0017): one request with the browser's
#     identity and no page behaviour, refused where only Chrome personas
#     may serve (no Chrome 155 profile); a request without a level
#     refused, and a site's floor kept;
#   - the cookie handoff with a real persona (F30): the cookie the
#     persona's browser got last is sent by its http client, and the one
#     its http client got is sent by its browser at the next visit;
#   - a challenge that resolves by itself waited for; one that does not is
#     a block: the persona cools, another one tries, and the domain's
#     breaker opens and answers the next request at once;
#   - a page in ISO-8859-1 (by its header, by its <meta>) and one in
#     Shift_JIS read at level 0 as a browser reads them, and the decoding
#     edges (a <meta> in a script, a late <meta>, undeclared UTF-8 and
#     Shift_JIS, a link's legacy query; F160, F161, F172); a host with the
#     DNS root's dot asked for without it, and one with two dots refused
#     before anything is sent (F100, F104);
#   - a target the proxies refuse (F189): a plain one, whose empty 403
#     the browser replaces with its own page, is `navigation_failed` at
#     once and nobody's block (both engines report the 403 they saw,
#     F204); a refused tunnel is `proxy_refused`, logged with the proxy
#     and the host;
#   - every byte counted: what Kage wrote to the store is what the proxies
#     carried for it.
# It also measures what the forwarder adds to a connection.
#
# Nothing escalates from level 1 to a browser (D50): a block at level 1
# is another persona's turn, proven one layer down
# (crates/kage-api/tests/fetch.rs).
#
# It uses its own compose project name and host port.
set -euo pipefail
cd "$(dirname "$0")/../.."

scripts/dev-secrets.sh

export KAGE_PUBLISH_PORT="${KAGE_E2E_FETCH_PORT:-18081}"
# No provider API, no reputation lookups, no warm-up visits: the shell wins
# over the env file.
export KAGE_WEBSHARE_API_KEY=
export KAGE_ABUSEIPDB_KEY=
export KAGE_PERSONAS_WARMUP=false

# The shipped policies, with no persona asleep (policies.sh), and the
# domain rules of this test.
policies="$(mktemp -d)"
export KAGE_E2E_POLICIES="${policies}"
tests/e2e/policies.sh "${policies}"
# The rules are entries of the shipped file's `domains` mapping, its last
# key: a second `domains:` would be a duplicate key, which the loader
# refuses.
if grep --quiet '^domains: {}$' "${policies}/domains.yaml"; then
    sed 's/^domains: {}$/domains:/' "${policies}/domains.yaml" > "${policies}/domains.tmp"
    mv "${policies}/domains.tmp" "${policies}/domains.yaml"
fi
[ "$(grep '^[a-z_]*:' "${policies}/domains.yaml" | tail -n 1)" = 'domains:' ] \
    || { echo "FAIL: the shipped domains.yaml does not end with its domains mapping" >&2; exit 1; }
cat >> "${policies}/domains.yaml" << 'EOF'
  # Added by tests/e2e/fetch.sh.
  # Only a person is shown this one (spec §25): the floor.
  lenient.kage.test:
    min_level: 3
  # Two blocks pause the site. It is read under the shipped default
  # profile, which the suite's defaults leave (policies.sh, F347): each
  # `kage fetch` is a process with a scheduler of its own, so every page
  # here is the first of its persona's pacing and waits for no gap or break.
  fixture.kage.test:
    pacing: human
    breaker_threshold: 2
    breaker_pause: 30m
EOF
chmod --recursive a+rX "${policies}"

compose=(docker compose --file deploy/compose.yaml --file deploy/compose.e2e.yaml
    --project-name "${KAGE_E2E_FETCH_PROJECT:-kage-e2e-fetch}")

cleanup() {
    local status=$?
    if [ "${status}" -ne 0 ]; then
        echo "--- fetch test failed: service state and logs ---" >&2
        "${compose[@]}" ps --all >&2 || true
        "${compose[@]}" logs --no-color --tail 120 migrate kage browser-chromium browser-firefox >&2 || true
    fi
    "${compose[@]}" down --volumes --remove-orphans > /dev/null 2>&1 || true
    rm -rf "${policies}"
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

# A helper's node reads JSON, so the host needs no JSON tool (a sidecar
# cannot be the helper: it reaches nothing but kage).
# value <json> <expression over d>: prints the expression's value.
value() {
    printf '%s' "$1" | "${compose[@]}" exec -T world node -e \
        "let t = ''; process.stdin.on('data', (c) => (t += c)).on('end', () => { const d = JSON.parse(t); const v = ($2); console.log(typeof v === 'string' ? v : JSON.stringify(v)); });"
}
# check <what> <json> <expression over d>: fails unless the expression holds.
check() {
    [ "$(value "$2" "Boolean($3)")" = true ] || fail "$1: $(printf '%s' "$2" | head -c 3000)"
}
# got <url>: the JSON a helper serves, asked from inside the network.
got() {
    "${compose[@]}" exec -T world node -e \
        "fetch('$1').then((r) => r.text()).then((t) => console.log(t), (e) => { console.error(String(e)); process.exit(1); })"
}
kage() {
    "${compose[@]}" exec -T kage /usr/local/bin/kage "$@"
}
# fetch_json <arguments>: the JSON report of `kage fetch`, whether or not
# the page was fetched; the exit status is left in ${fetch_status}.
fetch_json() {
    fetch_status=0
    report="$(kage fetch "$@" --json 2> /dev/null)" || fetch_status=$?
}
psql() {
    "${compose[@]}" exec -T postgres psql --username kage --dbname kage \
        --no-align --tuples-only --command "$1"
}

echo "==> starting the stack with a world of its own"
"${compose[@]}" up --detach --wait --wait-timeout 300

echo "==> the pool adopts the static list, the probes pass, and a persona is generated for every proxy"
personas=''
for _ in $(seq 1 60); do
    personas="$(kage persona list --json 2> /dev/null || true)"
    if [ -n "${personas}" ] && [ "$(value "${personas}" "d.personas.filter((p) => p.ready).length")" = 3 ]; then
        break
    fi
    sleep 3
done
check "three ready personas" "${personas}" "d.personas.length === 3 && d.personas.every((p) => p.ready && p.state === 'active')"
check "both engines have a persona" "${personas}" "['chromium', 'firefox'].every((e) => d.personas.some((p) => p.engine === e))"
# Firefox 156 has Kage's own profile, Chrome 155 none (ADR 0017).
check "every Firefox persona has the http profile firefox_156, no Chrome persona one" "${personas}" \
    "d.personas.every((p) => p.wreq_profile === (p.engine === 'firefox' ? 'firefox_156' : null))"
echo "    $(value "${personas}" "d.personas.map((p) => p.engine + ' ' + p.browser_major + '/' + p.claimed_os).join(', ')")"

for engine in chromium firefox; do
    echo "==> a page of the fixture site, in the browser of a ${engine} persona"
    got "http://fixture:8088/__kage/reset" > /dev/null
    fetch_json "http://fixture.kage.test:8088/" --level 3 --engine "${engine}" --timeout 30s
    [ "${fetch_status}" -eq 0 ] || fail "kage fetch failed for ${engine}: ${report}"
    check "the page was fetched in the browser" "${report}" \
        "d.outcome === 'ok' && d.status === 200 && d.attempts.length === 1 && d.attempts[0].render === 'browser' && d.attempts[0].engine === '${engine}' && d.title === 'Fixture home'"
    # The behavior of a person was asked for with the attempt's own seed,
    # and the browser reports having performed it. The dwell is the
    # persona's own draw, never below the hand's 600 ms (a request's
    # `dwell_ms` is what `min_dwell` bounds); 1000 failed on GitHub for a
    # draw of 932 ms.
    check "human behavior, from the attempt's seed" "${report}" \
        "d.behavior !== null && d.behavior.seed === d.attempts[0].seed && d.behavior.dwell_ms >= 600 && d.behavior.entry.strategy === 'direct' && d.behavior.positions > 0"
    check "the policy's pacing applied" "${report}" "d.pacing.applied === 'human' && d.pacing.request_ignored === false"
    check "bytes were relayed and counted" "${report}" "d.relayed_bytes.down > d.document_bytes && d.relayed_bytes.up > 0"
    # The site saw a browser: the document, its script, and what the
    # script loaded, all with the persona's User-Agent.
    seen="$(got "http://fixture:8088/__kage/requests")"
    case "${engine}" in
        chromium) agent='Chrome/' ;;
        firefox) agent='Firefox/' ;;
    esac
    check "the site saw the ${engine} persona load the page and what it loads" "${seen}" \
        "['/', '/app.js', '/api/items?source=fetch'].every((path) => d.some((r) => r.path === path && r.host === 'fixture.kage.test:8088' && r.headers.some(([name, value]) => name.toLowerCase() === 'user-agent' && value.includes('${agent}'))))"
    echo "    $(value "${report}" "'dwelt ' + d.behavior.dwell_ms + ' ms, ' + d.behavior.moves + ' moves, document ' + d.document_bytes + ' B, relayed ' + d.relayed_bytes.up + ' B up and ' + d.relayed_bytes.down + ' B down'")"
    # The site gave this persona's browser its first visit's cookie: the
    # document came without one, and what the page loaded after it sent
    # the one the document set.
    check "the ${engine} persona's browser got the site's cookie" "${seen}" \
        "d.length > 1 && d[0].path === '/' && !d[0].headers.some(([n]) => n.toLowerCase() === 'cookie') && d.slice(1).some((r) => r.headers.some(([n, v]) => n.toLowerCase() === 'cookie' && /(^|; )visits=1(;|$)/.test(v)))"
    if [ "${engine}" = chromium ]; then
        chromium_persona="$(value "${report}" "d.attempts[0].persona_id")"
    fi
    if [ "${engine}" = firefox ]; then
        firefox_persona="$(value "${report}" "d.attempts[0].persona_id")"
        # What this browser sent for the document, to hold its http client
        # to below.
        firefox_document="$(value "${seen}" "JSON.stringify(d[0].headers)")"
    fi
done

# seen_summary: what the fixture site saw since its last reset, in one
# line: the requests, their paths, and the User-Agent they came with.
seen_summary() {
    value "$(got "http://fixture:8088/__kage/requests")" \
        "d.length + ' requests (' + d.map((r) => r.path).join(' ') + '), User-Agent ' + ((d[0] && d[0].headers.find(([n]) => n.toLowerCase() === 'user-agent')) || [, '-'])[1].slice(0, 60)"
}

echo "==> the same page at every level, and what the site saw of each (spec §25)"
# 0 first: a plain client that says it is Kage, nobody's, from the site's
# scout's address: the one persona that reads none of the site's pages (the
# third of this pool; the two above read the site, and the browser levels
# below never take the scout).
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 0
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 failed: ${report}"
check "level 0: a plain client, no persona, through the pool" "${report}" \
    "d.outcome === 'ok' && d.status === 200 && d.persona === null && d.attempts.length === 1 && d.attempts[0].render === 'http' && d.attempts[0].exit === 'pool' && d.attempts[0].persona_id === null && d.attempts[0].engine === null"
seen="$(got "http://fixture:8088/__kage/requests")"
check "level 0: the site saw one request, from a client named kage" "${seen}" \
    "d.length === 1 && d[0].path === '/' && d[0].headers.some(([n, v]) => n.toLowerCase() === 'user-agent' && v.startsWith('kage/')) && !d[0].headers.some(([n]) => n.toLowerCase() === 'accept-language')"
echo "    level 0: $(seen_summary)"
scout="$(psql "SELECT persona_id FROM site_scouts WHERE site LIKE '%kage.test' LIMIT 1")"
[ -n "${scout}" ] || fail "the site has no scout after a plain fetch"
readers="$(psql "SELECT count(*) FROM attempts WHERE persona_id = '${scout}'")"
[ "${readers}" -eq 0 ] || fail "the site's plain exit is the address of a persona that read it"
echo "    the plain exit is the scout's proxy; the scout read none of the site's pages"

echo "==> level 0 reads a page in a legacy encoding as a browser does, and one site has one name (F100, F104)"
# By its header and by its <meta> only: the title, the text and the link
# are what the page says (until F100 they were replacement characters).
for legacy in latin1 latin1-meta; do
    fetch_json "http://fixture.kage.test:8088/legacy/${legacy}" --level 0 --extract
    [ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/${legacy} failed: ${report}"
    check "level 0: a page in ISO-8859-1 (${legacy}) says what it says" "${report}" \
        "d.outcome === 'ok' && d.extract.title === 'Café' && d.extract.text.startsWith('Café Müller') && d.extract.text.includes('Straße München') && !JSON.stringify(d.extract).includes(String.fromCharCode(0xfffd)) && d.extract.links[0].url === 'http://fixture.kage.test:8088/legacy/f%C3%BCr'"
done
fetch_json "http://fixture.kage.test:8088/legacy/sjis" --level 0 --extract
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/sjis failed: ${report}"
check "level 0: a page in Shift_JIS by its <meta> says what it says" "${report}" \
    "d.outcome === 'ok' && d.extract.title === '日本語' && !JSON.stringify(d.extract).includes(String.fromCharCode(0xfffd))"
echo "    level 0: $(value "${report}" "'title ' + d.extract.title + ', ' + d.extract.word_count + ' words'")"
# The decoding edges (F160, F161, F172): a <meta> inside a script is not the
# page's, a late <meta> in a long head is, an undeclared page reads as the
# browsers read it (UTF-8 as windows-1252, Shift_JIS by the detector), and
# a link's query is written in the page's encoding.
for legacy in scripted late-meta; do
    fetch_json "http://fixture.kage.test:8088/legacy/${legacy}" --level 0 --extract
    [ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/${legacy} failed: ${report}"
    check "level 0: a page whose <meta> stands after a script (${legacy}) is read in it" "${report}" \
        "d.outcome === 'ok' && d.extract.title === 'Café' && d.extract.text.startsWith('Café Müller') && !JSON.stringify(d.extract).includes(String.fromCharCode(0xfffd))"
done
fetch_json "http://fixture.kage.test:8088/legacy/undeclared-utf8" --level 0 --extract
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/undeclared-utf8 failed: ${report}"
check "level 0: an undeclared UTF-8 page reads as both browsers read it" "${report}" \
    "d.outcome === 'ok' && d.extract.title === 'CafÃ©'"
fetch_json "http://fixture.kage.test:8088/legacy/undeclared-sjis" --level 0 --extract
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/undeclared-sjis failed: ${report}"
check "level 0: an undeclared Shift_JIS page is named by the detector" "${report}" \
    "d.outcome === 'ok' && d.extract.title === '日本語' && !JSON.stringify(d.extract).includes(String.fromCharCode(0xfffd))"
fetch_json "http://fixture.kage.test:8088/legacy/query" --level 0 --extract
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of /legacy/query failed: ${report}"
check "level 0: a link's query is written in its page's encoding" "${report}" \
    "d.outcome === 'ok' && d.extract.links.some((link) => link.url === 'http://fixture.kage.test:8088/legacy/suche?q=f%FCr')"
# The host with the dot of the DNS root is the site's own name: asked for
# without the dot, from the site's one exit.
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test.:8088/legacy/sjis" --level 0
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 0 of a dotted host failed: ${report}"
check "level 0: a host with a trailing dot is the site, asked for without the dot" "${report}" \
    "d.outcome === 'ok' && d.final_url === 'http://fixture.kage.test:8088/legacy/sjis' && d.attempts.length === 1 && d.attempts[0].exit === 'pool'"
# Two dots name no host: refused before anything is sent.
for refused in "http://localhost../" "http://127.0.0.1../" "http://fixture.kage.test..:8088/"; do
    fetch_json "${refused}" --level 0
    check "level 0: ${refused} is refused before anything is sent" "${report}" \
        "d.outcome === 'ssrf_denied' && d.attempts.length === 0"
done
seen="$(got "http://fixture:8088/__kage/requests")"
check "the site saw its own name once, and nothing of the refused ones" "${seen}" \
    "d.length === 1 && d[0].host === 'fixture.kage.test:8088' && d[0].path === '/legacy/sjis'"
echo "    the dotted name was asked for as fixture.kage.test; three names with two dots were refused"
# 3: a person, in a browser, as above.
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 3 --timeout 30s
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 3 failed: ${report}"
check "level 3: a person in a browser" "${report}" \
    "d.outcome === 'ok' && d.attempts.length === 1 && d.attempts[0].render === 'browser' && d.behavior.positions > 0"
echo "    level 3: $(seen_summary)"
# 2: the same browser, which loads the page, does nothing on it, and leaves
# after the policy's own dwell drawn upward.
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 2 --timeout 30s
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 2 failed: ${report}"
check "level 2: a still visit in a browser" "${report}" \
    "d.outcome === 'ok' && d.attempts.length === 1 && d.attempts[0].render === 'browser' && d.behavior !== null && d.behavior.positions === 0 && d.behavior.moves === 0 && d.behavior.notches === 0 && d.behavior.dwell_ms >= 2000 && d.behavior.entry.strategy === 'direct'"
seen="$(got "http://fixture:8088/__kage/requests")"
# The page's script asks for its items: a browser ran the page (its script
# file itself may come from the browser's cache by now).
check "level 2: the site saw a browser load the page and run its script" "${seen}" \
    "['/', '/api/items?source=fetch'].every((path) => d.some((r) => r.path === path && r.headers.some(([n, v]) => n.toLowerCase() === 'user-agent' && v.includes('Mozilla/'))))"
echo "    level 2: $(seen_summary); dwelt $(value "${report}" "d.behavior.dwell_ms") ms, no input"
# 1: a persona's http client, which Firefox personas have. The persona
# whose browser read the site above: what its browser was given, its http
# client sends (the browser-to-http handoff, F30).
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 1 --persona "${firefox_persona}" --timeout 30s
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 1 failed: ${report}"
check "level 1: the Firefox persona's own http client" "${report}" \
    "d.outcome === 'ok' && d.status === 200 && d.behavior === null && d.attempts.length === 1 && d.attempts[0].render === 'http' && d.attempts[0].engine === 'firefox' && d.attempts[0].persona_id === '${firefox_persona}'"
seen="$(got "http://fixture:8088/__kage/requests")"
header='(r, name) => (r.headers.find(([n]) => n.toLowerCase() === name) || [, null])[1]'
# Over plain http to a site that is not local, Firefox sends no
# `Sec-Fetch-*`, and neither does its http client.
# Header for header, in order and with its values, what the same
# persona's browser sent for the same document over plain http; only the
# cookie, which the browser had none of then, is left out.
check "level 1: the http client sent what the persona's browser sent for the document" "${seen}" \
    "JSON.stringify(d[0].headers.filter(([n]) => n.toLowerCase() !== 'cookie')) === JSON.stringify(${firefox_document})"
check "level 1: the site saw one request with Firefox 156's identity and nothing a page loads" "${seen}" \
    "d.length === 1 && d[0].path === '/' && (${header})(d[0], 'user-agent').includes('rv:156.0) Gecko/20100101 Firefox/156.0') && (${header})(d[0], 'accept-language') === 'de,en-US;q=0.9,en;q=0.8' && (${header})(d[0], 'upgrade-insecure-requests') === '1' && (${header})(d[0], 'sec-fetch-mode') === null"
# The site counts a visitor's visits in a cookie: the count the persona's
# browser was given last, its http client sends (browser to http).
visits="$(value "${seen}" "Number((((${header})(d[0], 'cookie') || '').match(/(?:^|; )visits=(\\d+)/) || [])[1] || 0)")"
[ "${visits}" -ge 1 ] || fail "level 1: the http client sent no visits cookie of the persona's browser: ${seen}"
echo "    level 1: $(seen_summary); cookie visits=${visits}, the browser's"
# The persona's browser, at its next visit, sends the count the http
# client was given (one more): the http-to-browser handoff.
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 3 --persona "${firefox_persona}" --timeout 30s
[ "${fetch_status}" -eq 0 ] || fail "kage fetch --level 3 after level 1 failed: ${report}"
seen="$(got "http://fixture:8088/__kage/requests")"
check "level 3 after 1: the browser sent the cookie the http client got (http to browser)" "${seen}" \
    "d.length > 0 && d[0].path === '/' && new RegExp('(^|; )visits=' + (${visits} + 1) + '(;|$)').test((${header})(d[0], 'cookie') || '')"
echo "    level 3 after 1: cookie $(value "${seen}" "(${header})(d[0], 'cookie')")"
# Chrome 155 has no http profile: a level-1 request only a Chrome persona
# may serve is refused before anything starts.
refused="$(kage fetch "http://fixture.kage.test:8088/" --level 1 --engine chromium 2>&1)" \
    && fail "level 1 on a Chrome persona was not refused: ${refused}"
case "${refused}" in
    *"only firefox personas"*level_unavailable*) ;;
    *) fail "level 1 on a Chrome persona was refused for another reason: ${refused}" ;;
esac
# Named by its id, the Chrome persona is had, and nobody else may serve:
# the request ends with level_unavailable, not no_persona, and the site
# sees nothing.
got "http://fixture:8088/__kage/reset" > /dev/null
fetch_json "http://fixture.kage.test:8088/" --level 1 --persona "${chromium_persona}" --timeout 30s
check "level 1 pinned to a Chrome persona ends with level_unavailable" "${report}" \
    "d.outcome === 'provider_error' && d.reason === 'level_unavailable' && d.attempts.length === 0"
seen="$(got "http://fixture:8088/__kage/requests")"
check "level 1 pinned to a Chrome persona: the site saw nothing" "${seen}" "d.length === 0"
echo "    level 1 on a Chrome persona: refused, level_unavailable (Chrome 155 has no http profile)"
# No level: nothing is decided for the caller.
missing="$(kage fetch "http://fixture.kage.test:8088/" 2>&1)" && fail "a fetch without a level ran: ${missing}"
case "${missing}" in
    *--level*) ;;
    *) fail "a fetch without a level was refused for another reason: ${missing}" ;;
esac
echo "    no level: refused before anything starts"

echo "==> a site's floor: below it a request is refused, never raised"
refused="$(kage fetch "http://lenient.kage.test:8088/landing" --level 2 2>&1)" \
    && fail "a request below the floor ran: ${refused}"
case "${refused}" in
    *level_below_policy*) ;;
    *) fail "a request below the floor was refused for another reason: ${refused}" ;;
esac
fetch_json "http://lenient.kage.test:8088/landing" --level 3 --timeout 30s
[ "${fetch_status}" -eq 0 ] || fail "kage fetch failed: ${report}"
check "at the floor: one attempt, a person in a browser" "${report}" \
    "d.outcome === 'ok' && d.attempts.length === 1 && d.attempts[0].render === 'browser' && d.title === 'Landing'"
echo "    level 2 refused (level_below_policy), level 3 by $(value "${report}" "d.attempts[0].engine")"

echo "==> a challenge that resolves by itself is waited for"
fetch_json "http://fixture.kage.test:8088/challenge" --level 3 --timeout 40s
[ "${fetch_status}" -eq 0 ] || fail "the challenge was not passed: ${report}"
check "challenge_passed, with the page behind it" "${report}" \
    "d.outcome === 'challenge_passed' && d.attempts.length === 1 && d.challenge.interstitial === true && d.challenge.resolved === true && d.title === 'Behind the challenge'"
echo "    $(value "${report}" "d.outcome + ' after ' + d.challenge.waited_ms + ' ms'")"

echo "==> a target the proxies refuse is nobody's block, and a refused tunnel is the proxy's refusal (F189)"
# The world's proxies relay only what they allow: refused.kage.test gets an
# empty 403 to a plain request and a 403 to a CONNECT, as a provider's
# blocklist answers. Nothing reaches a site.
for engine in chromium firefox; do
    # Both browsers saw the empty 403 they replaced: Firefox's driver says
    # so, Chrome's debugger (F204).
    seen_status=403
    fetch_json "http://refused.kage.test:8088/${engine}" --level 2 --engine "${engine}" --timeout 20s --retries 0
    [ "${fetch_status}" -ne 0 ] || fail "a refused plain target was reported as fetched: ${report}"
    # At once, not at the timeout; the browser's own page is no document.
    check "${engine}: a refused plain target is navigation_failed, nobody's block" "${report}" \
        "d.outcome === 'provider_error' && d.reason === 'navigation_failed' && d.block === null && d.attempts.length === 1 && d.attempts[0].reason === 'navigation_failed' && d.attempts[0].status === ${seen_status} && d.attempts[0].total_ms < 10000 && d.title === null && d.document_bytes === 0"
    echo "    plain, ${engine}: $(value "${report}" "d.reason + ', status ' + d.attempts[0].status + ', ' + d.attempts[0].total_ms + ' ms'")"
    # `kage fetch` runs a pipeline and a forwarder of its own: its log is
    # its standard error, kept here for the forwarder's line.
    fetch_status=0
    report="$(kage fetch "https://refused.kage.test/${engine}" --level 2 --engine "${engine}" --timeout 20s --retries 0 --json 2>> "${policies}/fetch-stderr.log")" || fetch_status=$?
    [ "${fetch_status}" -ne 0 ] || fail "a refused tunnel was reported as fetched: ${report}"
    check "${engine}: a refused tunnel is proxy_refused" "${report}" \
        "d.outcome === 'provider_error' && d.reason === 'proxy_refused' && d.block === null && d.attempts.length === 1 && d.attempts[0].reason === 'proxy_refused' && d.attempts[0].status === null"
    echo "    tunnel, ${engine}: $(value "${report}" "d.reason + ', ' + d.attempts[0].total_ms + ' ms'")"
done
booked="$(psql "SELECT count(*) FROM persona_domain_state WHERE domain = 'refused.kage.test' AND (cooldown_until IS NOT NULL OR block_count_24h > 0)")"
[ "${booked}" -eq 0 ] || fail "${booked} personas are booked a block or a cooldown for refused.kage.test"
breakers="$(psql "SELECT count(*) FROM domain_breakers WHERE domain = 'refused.kage.test' AND block_count_1h > 0")"
[ "${breakers}" -eq 0 ] || fail "the breaker of refused.kage.test counted a block"
refusals="$(grep 'the proxy refused a tunnel to the target' "${policies}/fetch-stderr.log" | grep -c 'refused.kage.test' || true)"
[ "${refusals}" -ge 2 ] || fail "${refusals} refusals of refused.kage.test are logged, expected one per engine at least"
echo "    nothing booked to the site, nothing against a proxy; ${refusals} refusals logged at info with the proxy and the host"

echo "==> a challenge that does not resolve is a block: the persona cools, another one tries, the breaker opens"
fetch_json "http://fixture.kage.test:8088/challenge/stuck" --level 3 --timeout 45s --retries 1
[ "${fetch_status}" -ne 0 ] || fail "a stuck challenge was reported as fetched: ${report}"
check "two attempts by two personas, both blocked" "${report}" \
    "d.outcome === 'challenge_failed' && d.attempts.length === 2 && d.attempts.every((a) => a.outcome === 'challenge_failed' && a.block !== null) && d.attempts[0].persona_id !== d.attempts[1].persona_id && d.block.vendor === 'cloudflare'"
cooling="$(psql "SELECT count(*) FROM persona_domain_state WHERE domain = 'fixture.kage.test' AND cooldown_until > now() + interval '20 hours'")"
[ "${cooling}" -eq 2 ] || fail "${cooling} personas cool for the site, expected 2"
breaker="$(psql "SELECT state || ' ' || trips || ' ' || (paused_until > now() + interval '25 minutes') FROM domain_breakers WHERE domain = 'fixture.kage.test'")"
[ "${breaker}" = 'open 1 true' ] || fail "the breaker of the site is: ${breaker}"
fetch_json "http://fixture.kage.test:8088/" --level 3
[ "${fetch_status}" -ne 0 ] || fail "a paused domain was fetched: ${report}"
check "the paused domain is answered at once" "${report}" \
    "d.outcome === 'provider_error' && d.reason === 'domain_paused' && d.attempts.length === 0 && d.retry_at !== null"
echo "    two personas cool, the breaker is ${breaker%% *}, the next request: $(value "${report}" "d.reason")"
alerted="$(psql "SELECT count(*) FROM health_events WHERE kind = 'domain_paused'")"
[ "${alerted}" -eq 1 ] || fail "${alerted} domain_paused events are stored, expected 1"

echo "==> every byte is counted: what Kage wrote to the store is what the proxies carried for it"
# A browser's keep-alive tunnel may carry its last bytes after Kage's latest
# write to the store, so the two counts are compared until they agree, for
# at most 30 s; a count that never agrees is a byte Kage did not book.
carried_counts() {
    carried_up=0
    carried_down=0
    for proxy in proxy-a proxy-b proxy-c; do
        stats="$(got "http://${proxy}:3128/__stats")"
        check "${proxy} refused no credential: the forwarder added the provider's" "${stats}" "d.refused_credentials === 0"
        # Everything but the health probes, which do not pass the forwarder,
        # and this very question.
        up="$(value "${stats}" "Object.entries(d.targets).filter(([t]) => t !== 'world.kage.test:8089' && t !== '(stats)').reduce((sum, [, e]) => sum + e.bytes_in, 0)")"
        down="$(value "${stats}" "Object.entries(d.targets).filter(([t]) => t !== 'world.kage.test:8089' && t !== '(stats)').reduce((sum, [, e]) => sum + e.bytes_out, 0)")"
        carried_up=$((carried_up + up))
        carried_down=$((carried_down + down))
    done
}
settled=''
for second in $(seq 1 30); do
    sleep 1
    counted="$(psql "SELECT COALESCE(SUM(bytes_up), 0) || ' ' || COALESCE(SUM(bytes_down), 0) FROM bandwidth_usage")"
    carried_counts
    if [ "${counted}" = "${carried_up} ${carried_down}" ]; then
        settled="${second}"
        break
    fi
done
echo "    kage counted (up down): ${counted}; the proxies carried: ${carried_up} ${carried_down}${settled:+ (agreed after ${settled} s)}"
[ -n "${settled}" ] || fail "the counts differ after 30 s"
by_domain="$(psql "SELECT domain || '=' || SUM(bytes_up + bytes_down) FROM bandwidth_usage GROUP BY domain ORDER BY domain" | tr '\n' ' ')"
echo "    by domain: ${by_domain}"
case "${by_domain}" in
    *'fixture.kage.test='*'lenient.kage.test='*) ;;
    *) fail "the bytes are not counted toward the sites that were fetched: ${by_domain}" ;;
esac

echo "==> a browser's container reaches neither the fixture site nor a proxy itself, only kage"
for target in http://fixture:8088/__kage/requests http://proxy-a:3128/__stats http://world:8089/ip; do
    reached="$("${compose[@]}" exec -T browser-chromium node -e \
        "fetch('${target}').then(() => console.log('reached'), () => console.log('unreachable'))")"
    [ "${reached}" = unreachable ] || fail "browser-chromium reached ${target} by itself"
done
echo "    the fixture site, proxy-a and the world echo are out of a sidecar's reach"

echo "==> what the forwarder adds to a connection across the compose bridge"
# shellcheck disable=SC1091
. deploy/.env
# As a plain client whose exit is proxy-a, the proxy it is compared with:
# the server relays no browser whose context it does not own (F241).
exit_a="$(value "$(kage proxy list --json)" "d.proxies.find((p) => p.host === 'proxy-a').id")"
latency="$("${compose[@]}" exec -T \
    --env "MASTER_KEY=${KAGE_MASTER_KEY}" --env "EXIT=${exit_a}" \
    --env FORWARDER=kage:8899 --env PROXY=proxy-a:3128 \
    --env PROXY_USER=provider-a --env PROXY_PASS=e2e-only-a \
    --env TARGET=http://world.kage.test:8089/ip --env SAMPLES=40 \
    world node --input-type=module - < tests/e2e/latency.mjs)" \
    || fail "the latency measurement failed"
echo "    ${latency}"
check "the forwarder adds little" "${latency}" "d.added_median_ms < 50"

echo "==> the server's forwarder is reachable on the compose network only"
container="$("${compose[@]}" ps --quiet kage)"
bindings="$(docker inspect --format '{{json .HostConfig.PortBindings}}' "${container}")"
case "${bindings}" in
    *8899*) fail "the forwarder is published on the host: ${bindings}" ;;
esac
echo "    ${bindings}"

echo "fetch test passed"
