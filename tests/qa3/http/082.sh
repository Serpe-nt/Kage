#!/usr/bin/env bash
# try: the pool, then egress.mode direct on the same database, back, and direct again: addresses, personas, cookies, kage proxy, a private name
# limit: 30m
#
# What is expected is in the report's list, from the documents. One site,
# page-a.test (the responder), read at levels 0, 1 and 2 in every stretch,
# and at levels 1 and 2 also through a session opened under the pool. The
# site's own log says which container each request came from and which of the
# run's cookies it brought. Under direct a server nas.home.arpa of the try's
# own stands in the world, listed in egress.direct.private_names.
# Left out, because tests/e2e/direct.sh has it: the host persona's place, its
# self-test, a meta refresh to an unlisted name, the bytes counted as `host`.
# sessions.idle_ttl is 2h (shipped 10m), so that the session outlives the
# stretch under direct; scheduler.sync_wall_time is 60s (shipped 180s), which
# only bounds how long a request that cannot be served is waited for.
set -uo pipefail
source "${QA3}/lib.sh"

TMP="$(mktemp --directory /tmp/qa3-082.XXXXXX)"
chmod 755 "${TMP}"
cleanup() {
    docker logs "qa3-${WORLD}-nas.home.arpa" > "${OUT}/nas.log" 2>&1
    docker rm --force "qa3-${WORLD}-nas.home.arpa" > /dev/null 2>&1
    rm -rf "${TMP}"
}
trap cleanup EXIT

word() { echo "w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
# The cookies of the run: k1 and k2 the pool's session gets, h1 and h2 the
# host persona gets. Their values are never printed.
declare -A V=([k1]="$(word)" [k2]="$(word)" [h1]="$(word)" [h2]="$(word)")

A=http://page-a.test:8091
TEXT='<!doctype html><title>A page</title><h1>A page</h1><p>Some words to read on this page, as many as a short note has, and a few more.</p>'
# set_page <path> <cookie>: a page that sets that cookie, for a day.
set_page() {
    page "{\"path\":\"$1\",\"headers\":{\"content-type\":\"text/html; charset=utf-8\",\"set-cookie\":\"$2=${V[$2]}; Path=/; Max-Age=86400\"},\"body\":\"${TEXT}\"}"
}

# --- who came, and with what ------------------------------------------------

ips_of() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")"; }
# who <address>: which container has it now.
who() {
    local one
    [ -n "$1" ] || { echo not-asked; return; }
    for one in kage proxy-a proxy-b proxy-c; do
        case " $(ips_of "${one}")" in *" $1 "*) echo "${one}"; return ;; esac
    done
    echo somebody-else
}
entry() { pages_seen | jq --compact-output --arg path "$1" '[.[] | select(.url == $path)] | last // empty'; }
from_of() { who "$(jq --raw-output '.from // empty' <<< "$(entry "$1")")"; }
agent_of() { jq --raw-output '.headers["user-agent"] // empty' <<< "$(entry "$1")"; }
# had <path>: the names of the run's cookies the request brought, or `none`;
# `not-asked` when the site did not get it at all.
had() {
    local one cookies name found=''
    one="$(entry "$1")"
    [ -n "${one}" ] || { echo not-asked; return; }
    cookies="; $(jq --raw-output '.headers.cookie // ""' <<< "${one}");"
    for name in k1 k2 h1 h2; do
        case "${cookies}" in *"; ${name}=${V[${name}]};"*) found="${found}${name} " ;; esac
    done
    found="${found% }"
    echo "${found:-none}"
}
# brought <what> <path> <names that must be there> <names that must not be>
brought() {
    local got name bad=''
    got=" $(had "$2") "
    if [ "${got}" = " not-asked " ]; then fail "$1" "the site was not asked for $2"; return; fi
    for name in $3; do case "${got}" in *" ${name} "*) ;; *) bad="${bad} missing:${name}" ;; esac; done
    for name in $4; do case "${got}" in *" ${name} "*) bad="${bad} must-not:${name}" ;; esac; done
    if [ -z "${bad}" ]; then pass "$1"; else fail "$1" "the request brought:${got}(${bad# })"; fi
}
# callers <regex of paths>: every container the site got such a request from.
callers() {
    local address
    for address in $(pages_seen | jq --raw-output --arg re "$1" '[.[] | select(.url | test($re)) | .from] | unique | .[]'); do
        who "${address}"
    done | sort --unique | tr '\n' ' ' | sed 's/ $//'
}
summary() { jq --compact-output '{outcome, reason, code, state, detail}' <<< "${BODY}" 2> /dev/null || echo "(no JSON)"; }

# --- what Kage and the proxies say ------------------------------------------

live_personas() { cli persona list --json | jq --compact-output '[.personas[].id] | sort'; }
# jar <cookie name>: in whose level-1 jar Kage has it.
jar() { cli cookies list --json | jq --compact-output --arg name "$1" '[.cookies[] | select(.name == $name) | {proxy, persona}]'; }
# carried: per proxy, the connections that asked for a target, and refusals.
carried() {
    local one
    for one in proxy-a proxy-b proxy-c; do
        get "http://${one}:3128/__stats" | jq --raw-output --arg proxy "${one}" \
            '"\($proxy) connections=\([.targets | to_entries[] | select(.key != "(stats)") | .value.connections] | add // 0) refused=\(.refused_credentials + .refused_targets)"'
    done
}
connections() { awk -F '[ =]' '{ sum += $3 } END { print sum + 0 }' <<< "$(carried)"; }
probes() {
    local one
    for one in proxy-a proxy-b proxy-c; do
        get "http://${one}:3128/__stats" | jq '.targets["world.kage.test:8089"].connections // 0'
    done | awk '{ sum += $1 } END { print sum + 0 }'
}

# restarted <mode> <what>: the same database, Kage made anew under that mode.
restarted() {
    setting "KAGE__EGRESS__MODE=$1"
    if recreate kage; then
        pass "$2: Kage starts under $1 on the same database"
    else
        fail "$2: Kage starts under $1 on the same database" "$(klog kage | tail -n 25)"
        finish
    fi
}
host_row() { cli proxy list --json | jq --raw-output '[.proxies[] | select(.provider == "host")][0].id // empty'; }
host_ready() {
    HOST_ROW="$(host_row)"
    [ -n "${HOST_ROW}" ] || return 1
    HOST_PERSONA="$(cli persona list --json | jq --raw-output --arg row "${HOST_ROW}" '[.personas[] | select(.proxy_id == $row and .ready)][0].id // empty')"
    [ -n "${HOST_PERSONA}" ]
}

# host_persona_comes <what>: a failure of Kage when it does not, and the end.
host_persona_comes() {
    until_true 180 "$1" host_ready
    if [ "${HELD}" = true ]; then pass "$1"; else fail "$1" "$(klog kage | tail -n 12)"; finish; fi
}

# reads <level> <path> [more members]
reads() { fetch "${A}$2" "$1" "${3:-}"; }
IN_SESSION='"session_id":"s1"'
# answered <what>: the last fetch read its page.
answered() { check "$1: the answer is ok" '.outcome == "ok"'; }

# ===========================================================================
echo "== A: the pool"
up KAGE__SESSIONS__IDLE_TTL=2h KAGE__SCHEDULER__SYNC_WALL_TIME=60s || exit 3
page "{\"path\":\"*\",\"body\":\"${TEXT}\"}"
set_page /a-set1 k1
set_page /a-set2 k2
set_page /b-set1 h1
set_page /b-set2 h2

# The session before level 0, so that its persona is not made the site's scout.
call POST /v1/sessions '{"id":"s1","domain":"page-a.test","persona":{"engines":["firefox"]}}'
must expect 201 "A: a session with a Firefox persona of the pool"

reads 1 /a-set1 "${IN_SESSION}"
must answered "A: level 1 in the session"
reads 1 /a-chk1 "${IN_SESSION}"
answered "A: level 1 in the session, again"
must brought "A: at level 1 the persona has its cookie (control)" /a-chk1 "k1" "h1 h2"
reads 2 /a-set2 "${IN_SESSION}"
must answered "A: level 2 in the session"
reads 2 /a-chk2 "${IN_SESSION}"
answered "A: level 2 in the session, again"
must brought "A: at level 2 the persona has its cookie (control)" /a-chk2 "k2" "h1 h2"
reads 0 /a-l0
answered "A: level 0"
check "A: level 0 left through the pool, with no persona" '.attempts[-1].exit == "pool" and .persona == null'
brought "A: level 0 brought no cookie" /a-l0 "" "k1 k2 h1 h2"
equal "A: level 0 names itself kage" "$(agent_of /a-l0 | cut -c 1-5)" "kage/"

HOME_PROXY="$(from_of /a-chk1)"
EXIT_PROXY="$(from_of /a-l0)"
note "A: the session's persona reads from ${HOME_PROXY}, level 0 leaves by ${EXIT_PROXY}"
equal "A: level 1 came from a proxy" "${HOME_PROXY%-*}" proxy
equal "A: level 2 came from the same proxy" "$(from_of /a-chk2)" "${HOME_PROXY}"
equal "A: level 0 came from a proxy" "${EXIT_PROXY%-*}" proxy
equal "A: and not from the one that reads the site as a person" \
    "$([ "${EXIT_PROXY}" != "${HOME_PROXY}" ] && echo another || echo the-same)" another

POOL="$(live_personas)"
equal "A: three personas" "$(jq length <<< "${POOL}")" 3
K1_JAR="$(jar k1)"
must check "A: the level-1 jar holds the cookie (control)" 'length == 1' "${K1_JAR}"
must equal "A: the proxies carried the reads (control)" "$([ "$(connections)" -gt 0 ] && echo yes || echo no)" yes

# ===========================================================================
echo "== B: direct, the same database"
setting 'KAGE__EGRESS__DIRECT__ENGINES=["firefox"]' \
    'KAGE__EGRESS__DIRECT__PRIVATE_NAMES=["page-a.test","nas.home.arpa","qa.kage.test","fixture.kage.test"]'
restarted direct B
BEGUN="${SECONDS}"
IDLE_BEFORE="$(carried)"
equal "B: the three proxies' counters are read (control)" "$(grep --count 'connections=' <<< "${IDLE_BEFORE}")" 3
host_persona_comes "B: a host persona is made and ready on the pool's database"
HOST1="${HOST_PERSONA}"
ROW1="${HOST_ROW}"

CONFIG="$(cli config check)"
check "B: config check: direct, level 0 from the host, one host persona" \
    '.egress.mode == "direct" and .egress.plain == "host" and .egress.host_personas == 1' "${CONFIG}"
check "B: config check warns that the pool is idle" \
    '[.egress.warnings[] | select(contains("the pool is idle"))] | length == 1' "${CONFIG}"
check "B: config check warns of the private names" \
    '[.egress.warnings[] | select(contains("nas.home.arpa"))] | length == 1' "${CONFIG}"

LIST="$(cli proxy list --json)"
check "B: proxy list: one host row, host-1 at host.invalid, healthy" \
    '[.proxies[] | select(.provider == "host")] | length == 1 and .[0].provider_ref == "host-1" and .[0].host == "host.invalid" and .[0].state == "healthy"' "${LIST}"
check "B: proxy list: the pool's three rows are kept beside it" \
    '[.proxies[] | select(.provider == "static" and .retired_at == null)] | length == 3' "${LIST}"

LIVE="$(live_personas)"
equal "B: the pool's personas are all still there" "$(jq --compact-output --argjson pool "${POOL}" '$pool - .' <<< "${LIVE}")" "[]"
equal "B: and one more, the host's" "$(jq length <<< "${LIVE}")" 4
check "B: the host persona is on the declared engine" \
    "[.personas[] | select(.id == \"${HOST1}\")][0].engine == \"firefox\"" "$(cli persona list --json)"

SAID="$(cli proxy health 2>&1)"
RC=$?
note "B: kage proxy health: exit ${RC}"
equal "B: kage proxy health refuses, the pool is idle" \
    "$([ "${RC}" -ne 0 ] && grep --quiet 'the pool is idle under egress.mode direct' <<< "${SAID}" && echo yes)" yes
POOL_PROXY="$(sql "SELECT id FROM proxies WHERE provider = 'static' ORDER BY id LIMIT 1")"
call POST "/v1/admin/proxies/${POOL_PROXY}/health" '' "$(admin)"
problem 409 conflict "B: the admin probe of a pool proxy is refused"
check "B: and says pool_idle" '[.. | strings] | index("pool_idle") != null'
call POST "/v1/admin/proxies/${ROW1}/health" '' "$(admin)"
problem 409 conflict "B: the admin probe of the host row is refused"

# What a sync by hand does under direct is not said by any command's document:
# only that it harms neither the host's row nor the pool's is checked.
SYNCED="$(cli proxy list --sync --json)"
note "B: kage proxy list --sync: exit $?, sync: $(jq --compact-output '.sync' <<< "${SYNCED}" 2> /dev/null)"
equal "B: after a sync by hand the host row is the same one" "$(host_row)" "${ROW1}"
check "B: after it the pool's three rows are still there" \
    '[.proxies[] | select(.provider == "static" and .retired_at == null)] | length == 3' "$(cli proxy list --json)"

# The session of a pool persona: its persona is not scheduled under direct.
call GET /v1/sessions/s1
note "B: GET of the pool persona's session: HTTP ${STATUS}"
for level in 1 2; do
    reads "${level}" "/b-ses${level}" "${IN_SESSION}"
    note "B: level ${level} in the pool persona's session: HTTP ${STATUS} $(summary)"
    equal "B: level ${level} in that session: Kage answered" "$([ "${STATUS}" != 000 ] && echo yes || echo no)" yes
    equal "B: level ${level} in that session: no page is read for it" \
        "$([ "$(value .outcome)" = ok ] && echo a-page || echo no-page)" no-page
    equal "B: level ${level} in that session: the site is not asked" "$(asked "/b-ses${level}")" 0
done

reads 0 /b-l0
answered "B: level 0"
check "B: level 0 left from the host, with no persona" '.attempts[-1].exit == "host" and .persona == null'
equal "B: level 0 came from Kage's own address" "$(from_of /b-l0)" kage
equal "B: level 0 names itself kage" "$(agent_of /b-l0 | cut -c 1-5)" "kage/"
brought "B: level 0 brought no cookie" /b-l0 "" "k1 k2 h1 h2"

reads 1 /b-set1
must answered "B: level 1, after level 0 from the same address"
equal "B: level 1 came from Kage's own address" "$(from_of /b-set1)" kage
equal "B: level 1 is the Firefox of a persona" "$(grep --count 'Firefox/' <<< "$(agent_of /b-set1)")" 1
brought "B: the host persona knows none of the pool's cookies (level 1, first visit)" /b-set1 "" "k1 k2 h1 h2"
reads 1 /b-chk1
answered "B: level 1, again"
brought "B: it has its own cookie at level 1" /b-chk1 "h1" "k1 k2"
reads 2 /b-set2
answered "B: level 2"
equal "B: level 2 came from Kage's own address" "$(from_of /b-set2)" kage
brought "B: the host persona's browser knows none of the pool's cookies" /b-set2 "" "k1 k2"
reads 2 /b-chk2
answered "B: level 2, again"
brought "B: it has its own cookie at level 2" /b-chk2 "h2" "k1 k2"

check "B: the host's jar holds its cookie (control)" \
    "length == 1 and .[0].proxy == \"${ROW1}\"" "$(jar h1)"
equal "B: the pool persona's jar is kept as it was" "$(jar k1)" "${K1_JAR}"

# A private name of the operator's own, at levels 0, 1 and 2.
cat > "${TMP}/nas.mjs" << EOF
import http from 'node:http';
http.createServer((req, res) => {
  console.log('SAW ' + req.url + ' from=' + (req.socket.remoteAddress ?? '').replace(/^::ffff:/, ''));
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end('${TEXT}');
}).listen(8080, '0.0.0.0', () => console.log('listening'));
EOF
if serve nas.home.arpa "${TMP}/nas.mjs"; then
    for level in 0 1 2; do
        fetch "http://nas.home.arpa:8080/level${level}" "${level}"
        note "B: nas.home.arpa at level ${level}: HTTP ${STATUS} $(summary)"
        check "B: a listed private name is read at level ${level}" '.outcome == "ok" and .status == 200'
        seen="$(sed --quiet "s|^SAW /level${level} from=||p" <<< "$(served nas.home.arpa)" | tail -n 1)"
        equal "B: and its server got the level ${level} request from Kage" "$(who "${seen}")" kage
    done
else
    fail "B: the server nas.home.arpa starts"
fi
fetch http://page-c.test:8091/b-unlisted 0
check "B: a private name that is not listed is ssrf_denied (control)" '.outcome == "ssrf_denied"'
equal "B: and its server is not asked" "$(asked /b-unlisted)" 0

equal "B: every request the site got under direct came from Kage" "$(callers '^/b-(l0|set|chk)')" kage

# Longer than proxies.health.interval (1m in this world): a probe of the idle
# pool would have come. There is nothing to ask for that, so the time is let pass.
rest=$((BEGUN + 80 - SECONDS))
if [ "${rest}" -gt 0 ]; then sleep "${rest}"; fi
equal "B: no proxy carried anything under direct, health probes included" "$(carried)" "${IDLE_BEFORE}"

# ===========================================================================
echo "== C: back to the pool"
restarted proxies C
PROBES_BEFORE="$(probes)"
host_gone() {
    [ "$(cli proxy list --json | jq '[.proxies[] | select(.provider == "host")] | length')" = 0 ] &&
        [ "$(cli persona list --json | jq --arg id "${HOST1}" '[.personas[] | select(.id == $id)] | length')" = 0 ]
}
until_true 120 "C: the host's row and persona are gone from the lists" host_gone
check "C: proxy list --all: the host row is there, retired" \
    '[.proxies[] | select(.provider == "host")] | length == 1 and .[0].retired_at != null' "$(cli proxy list --all --json)"
ALL="$(cli persona list --all --json)"
check "C: persona list --all: the host persona is retired" \
    "[.personas[] | select(.id == \"${HOST1}\")] | length == 1 and .[0].retired_at != null" "${ALL}"
note "C: its retire_reason: $(jq --raw-output --arg id "${HOST1}" '.personas[] | select(.id == $id) | .retire_reason' <<< "${ALL}")"
equal "C: the personas are the pool's three of before, none new" "$(live_personas)" "${POOL}"
check "C: config check: the pool again, nothing about an idle one" \
    '.egress.mode == "proxies" and .egress.plain == "pool" and ([.egress.warnings[] | select(contains("the pool is idle"))] | length == 0)' "$(cli config check)"
equal "C: the host persona's jar is deleted" "$(jar h1)" "[]"
equal "C: the pool persona's jar is kept as it was" "$(jar k1)" "${K1_JAR}"

reads 1 /c-l1 "${IN_SESSION}"
note "C: level 1 in the session: HTTP ${STATUS} $(summary)"
answered "C: level 1 in the session opened before direct"
equal "C: from the same proxy as before" "$(from_of /c-l1)" "${HOME_PROXY}"
brought "C: with its cookie, and none of the host's" /c-l1 "k1" "h1 h2"
reads 2 /c-l2 "${IN_SESSION}"
note "C: level 2 in the session: HTTP ${STATUS} $(summary)"
answered "C: level 2 in the session"
equal "C: level 2 from the same proxy as before" "$(from_of /c-l2)" "${HOME_PROXY}"
brought "C: level 2 with its cookie, and none of the host's" /c-l2 "k2" "h1 h2"
reads 0 /c-l0
answered "C: level 0"
check "C: level 0 left through the pool" '.attempts[-1].exit == "pool"'
equal "C: by the site's same exit as before direct" "$(from_of /c-l0)" "${EXIT_PROXY}"
equal "C: nothing of this stretch came from Kage's own address" \
    "$(callers '^/c-' | grep --count --word-regexp kage)" 0

probed_again() { [ "$(probes)" -gt "${PROBES_BEFORE}" ]; }
until_true 150 "C: the health probes go through the proxies again" probed_again
SAID="$(cli proxy health 2>&1)"
RC=$?
equal "C: kage proxy health probes the three" \
    "$([ "${RC}" -eq 0 ] && grep --quiet '3 checked: 3 live, 0 dead' <<< "${SAID}" && echo yes)" yes
call POST "/v1/admin/proxies/${POOL_PROXY}/health" '' "$(admin)"
expect 200 "C: the admin probe of a pool proxy works again"

# ===========================================================================
echo "== D: direct once more"
restarted direct D
host_persona_comes "D: a host persona is made and ready again"
equal "D: it is a new one, not the retired one" "$([ "${HOST_PERSONA}" != "${HOST1}" ] && echo new || echo the-old)" new
equal "D: the pool's personas and this one, no more" \
    "$(live_personas)" "$(jq --compact-output --arg id "${HOST_PERSONA}" '. + [$id] | sort' <<< "${POOL}")"
reads 1 /d-l1
note "D: level 1: HTTP ${STATUS} $(summary)"
answered "D: level 1, on a site that had level 0 from this host before"
equal "D: level 1 from Kage's own address" "$(from_of /d-l1)" kage
brought "D: the new host persona knows nothing of the old one or the pool (level 1)" /d-l1 "" "k1 k2 h1 h2"
reads 2 /d-l2
note "D: level 2: HTTP ${STATUS} $(summary)"
answered "D: level 2"
equal "D: level 2 from Kage's own address" "$(from_of /d-l2)" kage
brought "D: nor does its browser" /d-l2 "" "k1 k2 h1 h2"
reads 0 /d-l0
answered "D: level 0"
check "D: level 0 left from the host" '.attempts[-1].exit == "host"'
equal "D: the pool persona's jar is still kept" "$(jar k1)" "${K1_JAR}"

finish
