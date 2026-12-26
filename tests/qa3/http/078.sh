#!/usr/bin/env bash
# try: proxies.provider goes from webshare to a declared list and Kage restarts: who keeps row, persona, session and cookie, then `kage proxy retire`
# limit: 30m
#
# The fake Webshare lists proxy-a, -b and -c. The declared list that comes after
# it names proxy-a (at the address Webshare gave it, with its login) and
# proxy-d, which is new. So: a is in both, b and c only in the former one, d
# only in the new one.
#
# Not repeated here: the refusals of `kage proxy retire` for a wrong number of
# one's own, an unknown or retired id, an empty or unreadable list
# (crates/kage/tests/proxy_cli.rs) and which proxy counts as the same one
# (crates/kage-proxy/tests/unlisted.rs).
#
# Shortened: personas.sweep_interval (1m shipped) to 15s, the time within which
# a running server ends a persona whose proxy was retired; proxies.sync_interval
# (10m) to 15s by the overlay webshare.yaml. sessions.idle_ttl (10m) is
# lengthened to 30m so that no session ends by waiting.
set -uo pipefail
source "${QA3}/lib.sh"

# The list holds logins and so lies outside OUT. Its folder is mounted, so that
# a file renamed into place is seen.
TMP="$(mktemp --directory /tmp/qa3-078.XXXXXX)"
mkdir "${TMP}/list"
chmod 755 "${TMP}" "${TMP}/list"
trap 'rm -rf "${TMP}"' EXIT

cat > "${TMP}/overlay.yaml" << EOF
services:
  kage:
    volumes:
      - ${TMP}/list:/etc/kage/list:ro
  # A container whose health check is disabled ends \`up --wait\` on the runner.
  webshare:
    healthcheck:
      disable: false
      test: [CMD, node, -e, "require('node:net').connect(9480, '127.0.0.1').on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 10
  proxy-d:
    image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
    entrypoint: [node]
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    volumes:
      - /scripts/qa:/qa:ro
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-d, --pass, e2e-only-d, --allow, "world.kage.test:8089,page-a.test:8091,page-b.test:8091,page-c.test:8091,page-d.test:8091,page-e.test:8091,page-f.test:8091"]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:3128/__stats').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
EOF

up --overlay=/scripts/qa/infra/pool/webshare.yaml "--overlay=${TMP}/overlay.yaml" \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    KAGE__PERSONAS__SWEEP_INTERVAL=15s \
    KAGE__SESSIONS__IDLE_TTL=30m \
    RUST_LOG=info,kage_proxy=debug || exit 3

word() { head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
address() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(_container "$1")"; }
# row <host>: "id provider" of every live row at that host.
row() { sql "SELECT id || ' ' || provider FROM proxies WHERE retired_at IS NULL AND host = '$1'"; }
row_id() { sql "SELECT id FROM proxies WHERE retired_at IS NULL AND host = '$1'"; }
persona_of() { sql "SELECT coalesce(string_agg(id::text, ','), '') FROM personas WHERE proxy_id = '$1' AND retired_at IS NULL"; }
persona_state() { sql "SELECT state || ' ' || coalesce(retire_reason, '-') FROM personas WHERE id = '$1'"; }
cookies_of() { sql "SELECT count(*) FROM http_cookies WHERE proxy_id = '$1'"; }
audits() { sql "SELECT count(*) FROM audit_events WHERE action = 'proxy.retire'"; }
# snapshot: every live row with its persona.
snapshot() { sql "SELECT string_agg(p.id::text || ':' || coalesce(pe.id::text, '-'), ',' ORDER BY p.id) FROM proxies p LEFT JOIN personas pe ON pe.proxy_id = p.id AND pe.retired_at IS NULL WHERE p.retired_at IS NULL"; }
syncs() { klog kage | grep -c 'proxy pool synced with the provider'; }
five_syncs() { [ "$(syncs)" -ge 5 ]; }
warned() { klog kage | grep -c 'proxies of a provider that is no longer configured'; }
# sent <path> <word>: did the site get that cookie with the last request for the path?
sent() {
    jq -r --arg p "$1" --arg c "jar=$2" '[.[] | select(.url == $p)] | if length == 0 then "not-asked"
        elif (last.headers.cookie // "" | contains($c)) then "yes" else "no" end' <<< "$(pages_seen)"
}
came_from() { jq -r --arg p "$1" '[.[] | select(.url == $p)] | last.from // "not-asked"' <<< "$(pages_seen)"; }
# visit <a..f> <path>: a page of page-<x>.test, read by the session s-<x>.
visit() {
    page "{\"path\":\"$2\",\"body\":\"<h1>Page</h1><p>A page with some words.</p>\",\"headers\":{\"content-type\":\"text/html\"}}" || exit 3
    fetch "http://page-$1.test:8091$2" 1 "\"session_id\":\"s-$1\""
}
# kc <arguments>: `kage ...` beside the server; leaves SAID, ERRORS and CODE.
kc() {
    SAID="$(cli "$@" 2> "${TMP}/err")"
    CODE=$?
    ERRORS="$(cat "${TMP}/err")"
}
yes_if() { if "$@"; then echo yes; else echo no; fi; }
has() { grep --quiet --fixed-strings -- "$2" <<< "$1"; }

# --- before: the pool of the fake Webshare ------------------------------------

declare -A IP=() PROXY=() PERSONA=() SITE=() WORD=() HANDLE=()
for x in a b c; do
    IP[$x]="$(address "proxy-$x")"
    PROXY[$x]="$(row_id "${IP[$x]}")"
    PERSONA[$x]="$(persona_of "${PROXY[$x]}")"
done
must equal "control: three live rows, all of the provider webshare" \
    "$(sql "SELECT count(*) || ' ' || count(*) FILTER (WHERE provider = 'webshare') FROM proxies WHERE retired_at IS NULL")" "3 3"
must equal "control: each of a, b and c has its row and one persona" \
    "$(yes_if test ${#PROXY[a]} -eq 36 -a ${#PROXY[b]} -eq 36 -a ${#PROXY[c]} -eq 36 -a ${#PERSONA[a]} -eq 36 -a ${#PERSONA[b]} -eq 36 -a ${#PERSONA[c]} -eq 36)" yes

# One session on site after site until each persona holds a cookie of one.
for s in a b c d e f; do
    w="$(word)"
    page "{\"path\":\"/set-$s\",\"body\":\"<h1>Set</h1><p>A page with some words.</p>\",\"headers\":{\"content-type\":\"text/html\",\"set-cookie\":\"jar=$w; Path=/; Max-Age=86400\"}}" || exit 3
    call POST /v1/sessions "{\"id\":\"s-$s\",\"domain\":\"page-$s.test\"}"
    if [ "${STATUS}" != 201 ]; then note "no session for page-$s.test: HTTP ${STATUS} $(value .code)"; continue; fi
    handle="$(value .persona.id)"
    fetch "http://page-$s.test:8091/set-$s" 1 "\"session_id\":\"s-$s\""
    note "session s-$s: HTTP ${STATUS} $(value .outcome) $(value .reason)"
    holder=''
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        holder="$(sql "SELECT DISTINCT proxy_id FROM http_cookies WHERE domain = 'page-$s.test' AND name = 'jar'")"
        [ -n "${holder}" ] && break
        sleep 0.5
    done
    for x in a b c; do
        if [ "${holder}" = "${PROXY[$x]}" ] && [ -z "${SITE[$x]:-}" ]; then
            SITE[$x]=$s
            WORD[$x]=$w
            HANDLE[$x]=${handle}
        fi
    done
    [ "${#SITE[@]}" -ge 3 ] && break
done
if [ "${#SITE[@]}" -lt 3 ]; then
    not_met "each of the three personas holds a cookie of a site (only ${#SITE[@]} of them)"
    finish
fi
for x in a b c; do
    visit "${SITE[$x]}" "/before-$x"
    must equal "control, before: $x's session sends its cookie from $x's address" \
        "${STATUS} $(value .outcome) $(sent "/before-$x" "${WORD[$x]}") $(came_from "/before-$x")" "200 ok yes ${IP[$x]}"
done
kc proxy retire --json
must equal "control, before: with Webshare's list in force retire offers nothing" \
    "${CODE} $(jq '.proxies | length' <<< "${SAID}")" "0 0"

# --- the change ---------------------------------------------------------------

cat > "${TMP}/list/.new" << EOF
proxies:
  - {host: ${IP[a]}, port: 3128, username: provider-a, password: e2e-only-a, country: DE}
  - {host: proxy-d, port: 3128, username: provider-d, password: e2e-only-d, country: DE}
EOF
chmod 644 "${TMP}/list/.new"
mv "${TMP}/list/.new" "${TMP}/list/proxies.txt"
# The fake shares kage's network and goes with it; nobody asks it from here on.
svc rm --stop --force webshare > /dev/null 2>&1
setting \
    KAGE__PROXIES__PROVIDER=static \
    KAGE__PROXIES__STATIC_LIST_FILE=/etc/kage/list/proxies.txt
setting \
    KAGE__PROXIES__STATIC_LIST=
if ! recreate kage > "${OUT}/recreate.log" 2>&1; then
    fail "Kage starts with the declared list as its provider" "$(klog kage | tail -n 15)"
    finish
fi
must ready 240 4
must until_true 120 "five syncs of the new provider's list (proxies.missing_syncs is 3)" five_syncs

PROXY[d]="$(row_id proxy-d)"
PERSONA[d]="$(persona_of "${PROXY[d]}")"
equal "a, named by both: one row at its address, the same id, now of the list" "$(row "${IP[a]}")" "${PROXY[a]} static"
equal "a: the same persona, still active" "$(persona_of "${PROXY[a]}") $(persona_state "${PERSONA[a]}")" "${PERSONA[a]} active -"
equal "a: one event proxy_provider_changed" \
    "$(sql "SELECT count(*) FROM health_events WHERE kind = 'proxy_provider_changed' AND subject_id = '${PROXY[a]}'")" 1
equal "no other proxy went over" "$(sql "SELECT count(*) FROM health_events WHERE kind = 'proxy_provider_changed'")" 1
for x in b c; do
    equal "$x, only the former one's: same row, still of webshare and live, after five syncs" "$(row "${IP[$x]}")" "${PROXY[$x]} webshare"
    equal "$x: the same persona, still active" "$(persona_of "${PROXY[$x]}") $(persona_state "${PERSONA[$x]}")" "${PERSONA[$x]} active -"
done
equal "d, only the new one's: one row of the list with a persona" \
    "$(row proxy-d) $(yes_if test ${#PERSONA[d]} -eq 36)" "${PROXY[d]} static yes"
equal "no persona was retired by the change" "$(sql "SELECT count(*) FROM personas WHERE retired_at IS NOT NULL")" 0
equal "four live rows" "$(sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL")" 4

for x in a b c; do
    call GET "/v1/sessions/s-${SITE[$x]}"
    equal "after: $x's session is open with the persona it had" "${STATUS} $(value .persona.id)" "200 ${HANDLE[$x]}"
    visit "${SITE[$x]}" "/after-$x"
    equal "after: $x's session sends its cookie from $x's address" \
        "${STATUS} $(value .outcome) $(sent "/after-$x" "${WORD[$x]}") $(came_from "/after-$x")" "200 ok yes ${IP[$x]}"
done

# former <number> <when>: what the list command and the admin API say.
former() {
    kc proxy list --json
    equal "$2: former_provider in kage proxy list" "$(jq -r .summary.former_provider <<< "${SAID}")" "$1"
    call GET /v1/admin/pool '' "$(admin)"
    equal "$2: former_provider in GET /v1/admin/pool" "${STATUS} $(value .proxies.former_provider)" "200 $1"
    kc proxy list
    if [ "$1" -gt 0 ]; then
        equal "$2: the table of kage proxy list says it" "$(yes_if has "${SAID}" "$1 of a provider that is no longer configured")" yes
    else
        equal "$2: the table of kage proxy list names no former provider" "$(yes_if has "${SAID}" "a provider that is no longer configured")" no
    fi
}
former 2 "after the change"
equal "the log at start says how many, once" \
    "$(warned) $(klog kage | grep 'proxies of a provider that is no longer configured' | tail -n 1 | jq -r '(.fields // .).proxies')" "1 2"
call GET /v1/admin/proxies '' "$(admin)"
equal "GET /v1/admin/proxies names each row's provider" \
    "$(value "[.proxies[] | select(.state != \"retired\")] | map({key: .id, value: .provider}) | from_entries | [.[\"${PROXY[a]}\"], .[\"${PROXY[b]}\"], .[\"${PROXY[c]}\"], .[\"${PROXY[d]}\"]] | join(\" \")")" \
    "static webshare webshare static"

# --- kage proxy retire, beside the running server -----------------------------

SNAP="$(snapshot)"
# unchanged <what>
unchanged() {
    equal "$1: rows and personas as before, no audit event" "$(snapshot) $(audits)" "${SNAP} 0"
}
kc proxy retire --json
equal "dry run: offers b and c, as former_provider, and retires nothing" \
    "${CODE} $(jq -r '"\(.provider) \([.proxies[].why] | unique | join(",")) \(.retired) \([.proxies[].id] | sort | join(","))"' <<< "${SAID}")" \
    "0 static former_provider null $(printf '%s\n%s\n' "${PROXY[b]}" "${PROXY[c]}" | sort | paste -sd,)"
equal "dry run: with the personas of b and c" \
    "$(jq -r '[.proxies[].persona] | sort | join(",")' <<< "${SAID}")" "$(printf '%s\n%s\n' "${PERSONA[b]}" "${PERSONA[c]}" | sort | paste -sd,)"
note "dry run: plain_exit_of says $(jq -c '[.proxies[].plain_exit_of]' <<< "${SAID}") (not checked)"
kc proxy retire
note "the table's last line: $(tail -n 1 <<< "${SAID}")"
equal "dry run: the last line is the command that retires what it showed" \
    "$(yes_if has "$(tail -n 1 <<< "${SAID}")" "kage proxy retire --confirm 2")" yes
unchanged "dry run"

kc proxy retire --confirm 3
equal "--confirm 3, the number of the former one's three rows before: refused" \
    "$(yes_if test "${CODE}" -ne 0) $(yes_if has "${ERRORS}" "2 proxies would be retired, not 3")" "yes yes"
unchanged "--confirm 3"

kc proxy retire "${PROXY[a]}" --confirm 1
equal "the id of a, which went over and is listed now: refused" \
    "$(yes_if test "${CODE}" -ne 0) $(yes_if has "${ERRORS}" "the list names")" "yes yes"
unchanged "a listed id"

kc proxy retire "${PROXY[b]}"
equal "b's id alone: shows b, not c, and the command to retire it" \
    "${CODE} $(yes_if has "${SAID}" "kage proxy retire ${PROXY[b]} --confirm 1") $(yes_if has "${SAID}" "${PROXY[c]}")" "0 yes no"
unchanged "b's id without --confirm"

sessions_of_b="$(sql "SELECT count(*) FROM sessions WHERE persona_id = '${PERSONA[b]}'")"
must equal "control: b's persona has a cookie and a session before" \
    "$(yes_if test "$(cookies_of "${PROXY[b]}")" -ge 1) $(yes_if test "${sessions_of_b}" -ge 1)" "yes yes"
kc proxy retire "${PROXY[b]}" --confirm 1 --json
equal "b's id with --confirm 1: says that b went" \
    "${CODE} $(jq -r '.retired | join(",")' <<< "${SAID}")" "0 ${PROXY[b]}"
equal "b's row is retired, c's is not" \
    "$(sql "SELECT state FROM proxies WHERE id = '${PROXY[b]}'") $(row "${IP[c]}")" "retired ${PROXY[c]} webshare"
b_ended() { [ "$(persona_state "${PERSONA[b]}")" = "retired proxy_retired" ]; }
until_true 90 "the running server ends b's persona (sweep every 15 s)" b_ended
equal "b's cookies are gone" "$(cookies_of "${PROXY[b]}")" 0
equal "the event persona_retired says what went with it" \
    "$(sql "SELECT (details->>'sessions_ended')::int >= 1 AND (details->>'http_cookies_deleted')::int >= 1 FROM health_events WHERE kind = 'persona_retired' AND subject_id = '${PERSONA[b]}'")" t
call GET "/v1/sessions/s-${SITE[b]}"
equal "b's session has ended" "${STATUS}" 404
equal "one audit event proxy.retire, of the CLI, naming b" \
    "$(audits) $(sql "SELECT actor || ' ' || outcome || ' ' || (details->'retired')::text FROM audit_events WHERE action = 'proxy.retire'")" \
    "1 cli success [\"${PROXY[b]}\"]"
equal "a and c keep their personas" \
    "$(persona_of "${PROXY[a]}") $(persona_of "${PROXY[c]}")" "${PERSONA[a]} ${PERSONA[c]}"
former 1 "after b"

# The session's id names a new session now, on the site b's persona read.
call POST /v1/sessions "{\"id\":\"s-${SITE[b]}\",\"domain\":\"page-${SITE[b]}.test\"}"
equal "b's session id opens a new session" "${STATUS}" 201
visit "${SITE[b]}" /gone-b
equal "b's site is read, without b's cookie" "${STATUS} $(value .outcome) $(sent /gone-b "${WORD[b]}")" "200 ok no"
equal "b's site is not read from b's address" "$(yes_if test "$(came_from /gone-b)" = "${IP[b]}")" no

# --- kage proxy retire while the server is down --------------------------------

warnings="$(warned)"
svc stop kage > /dev/null 2>&1
call GET /healthz '' ''
must equal "control: the server is down" "${STATUS}" 000
SAID="$(dc run --rm --no-deps -T kage proxy retire --confirm 1 --json 2> "${TMP}/err")"
CODE=$?
equal "server down: --confirm 1 retires c" "${CODE} $(sql "SELECT state FROM proxies WHERE id = '${PROXY[c]}'")" "0 retired"
[ "${CODE}" -eq 0 ] || note "it said: $(head -c 600 "${TMP}/err")"
equal "server down: c's persona has nobody to end it yet" "$(persona_state "${PERSONA[c]}")" "active -"
equal "two audit events proxy.retire" "$(audits)" 2
svc start kage > /dev/null 2>&1
answers() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
must until_true 180 "Kage answers again" answers
c_ended() { [ "$(persona_state "${PERSONA[c]}")" = "retired proxy_retired" ]; }
until_true 90 "the server that was down ends c's persona when it starts" c_ended
equal "c's cookies are gone" "$(cookies_of "${PROXY[c]}")" 0
call GET "/v1/sessions/s-${SITE[c]}"
equal "c's session has ended" "${STATUS}" 404
former 0 "after c"
equal "no former provider is left, and the new start does not warn of one" "$(warned)" "${warnings}"
kc proxy retire
equal "retire has nothing left" "${CODE} $(yes_if has "${SAID}" "nothing to retire")" "0 yes"
kc proxy list --all --json
equal "kage proxy list --all keeps b and c as retired rows of webshare" \
    "$(jq -r '[.proxies[] | select(.state == "retired") | "\(.id) \(.provider)"] | sort | join(",")' <<< "${SAID}")" \
    "$(printf '%s webshare\n%s webshare\n' "${PROXY[b]}" "${PROXY[c]}" | sort | paste -sd,)"

visit "${SITE[a]}" /end-a
equal "at the end a's session still sends its cookie from a's address" \
    "${STATUS} $(value .outcome) $(sent /end-a "${WORD[a]}") $(came_from /end-a)" "200 ok yes ${IP[a]}"
equal "at the end a and d have the personas they had" \
    "$(persona_of "${PROXY[a]}") $(persona_of "${PROXY[d]}")" "${PERSONA[a]} ${PERSONA[d]}"
finish
