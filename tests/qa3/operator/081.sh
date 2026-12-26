#!/usr/bin/env bash
# try: egress.mode from the pool to the host's connection and back on a living stack, then the runbook's "Checking a deployment"
# limit: 40m
#
# The sites of this try are the responder's names, and what it logs is the
# witness: the address each request came from is one of the three proxies'
# ("pool") or one of the kage container's ("host").
#
# Where it differs from the documents:
#  - KAGE_EGRESS_MODE in deploy/.env is the world's KAGE_E2E_EGRESS_MODE, and
#    `kage` alone is recreated by the bench's `recreate`.
#  - The sites of the world resolve to private addresses, so under `direct`
#    they are listed in egress.direct.private_names.
#  - Host personas are drawn from firefox alone, so that level 1 can be asked.
#  - sessions.idle_ttl is 2h, so that the session opened before the first
#    switch is still open after the last check of it.
#  - The four sites of the batches that are under way at a switch are paced
#    `patient` (one request at a time), so that pages are still waiting then.
#  - The runbook's block is typed with `dc exec -T` for `docker compose
#    --file deploy/compose.yaml exec`, and a page of the world for
#    https://example.org/.
#
# A fresh start under `direct` is tests/e2e/direct.sh's: not repeated here.
set -uo pipefail
source "${QA3}/lib.sh"

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

A=http://page-a.test:8091
E=http://page-e.test:8091
F=http://page-f.test:8091
Q="${PAGES}"
RUNBOOK=docs/runbooks/levels-and-egress.md
PRIVATE='["fixture.kage.test","world.kage.test","qa.kage.test","page-a.test","page-b.test","page-c.test","page-d.test","page-e.test","page-f.test"]'
GEO=http://world.kage.test:8089/geo

# --- helpers ----------------------------------------------------------------

one_line() { tr '\n' ' ' | cut -c "1-${1:-300}"; }
# chk <no> <what> <must> <got> <yes when it holds>
chk() {
    local said
    said="$(printf '%s' "$4" | one_line 400)"
    if [ "$5" = yes ]; then pass "$1 $2 | must: $3 | got: ${said}"; else fail "$1 $2 | must: $3 | got: ${said}"; fi
}
addresses() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")"; }
mark() { pages_seen | jq 'length'; }
# sides <from> [path prefix]: who asked the sites since then, in order, repeats folded.
sides() {
    pages_seen | jq --raw-output --argjson from "$1" --arg prefix "${2:-/}" --arg pool "${POOL}" --arg host "${HOSTS}" '
        ($pool | split(" ") | map(select(length > 0))) as $p
        | ($host | split(" ") | map(select(length > 0))) as $h
        | [.[$from:][] | select(.url | startswith($prefix)) | .from as $f
           | if any($p[]; . == $f) then "pool" elif any($h[]; . == $f) then "host" else "other" end]
        | reduce .[] as $s ([]; if .[-1] == $s then . else . + [$s] end)
        | if length == 0 then "nobody" else join(" ") end'
}
checked() { cli config check 2> "${work}/check.err"; }
warns() { jq --exit-status --arg text "$2" '.egress.warnings | any(contains($text))' <<< "$1" > /dev/null 2>&1; }
egress_of() { jq --compact-output '.egress' <<< "$1" 2> /dev/null; }
pool_personas() { sql "SELECT p.id FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.provider <> 'host' AND p.retired_at IS NULL ORDER BY 1"; }
host_personas() { sql "SELECT p.id FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.provider = 'host' AND p.retired_at IS NULL ORDER BY 1"; }
host_rows() { sql "SELECT count(*) FROM proxies WHERE provider = 'host' AND retired_at IS NULL"; }
host_ready() {
    [ "$(sql "SELECT count(*) FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.provider = 'host' AND p.retired_at IS NULL AND p.state = 'active' AND p.warmed_at IS NOT NULL")" = 1 ]
}
host_personas_gone() { [ -z "$(host_personas)" ]; }
# provider_of <session>: the provider of the row its persona lives on.
provider_of() { sql "SELECT x.provider FROM sessions s JOIN personas p ON p.id = s.persona_id JOIN proxies x ON x.id = p.proxy_id WHERE s.id = '$1'"; }
outcome() { value '[.outcome, .reason, .code] | map(select(. != null)) | join(" ")'; }
answer() { echo "HTTP ${STATUS} $(outcome)"; }
up_again() { curl --silent --fail --max-time 3 "$(base)/healthz"; }
# switch <setting ...>: the settings, then `kage` made anew.
switch() {
    setting "$@"
    if ! recreate kage >> "${OUT}/recreate.log" 2>&1; then
        fail "0 kage is recreated | must: up again | got: $(tail -n 5 "${OUT}/recreate.log" | one_line 600)"
        finish
    fi
    HOSTS="${HOSTS} $(addresses kage)"
    until_true 90 "kage answers again" up_again
}
# level_ok <no> <what> <level> <url> <pool|host> [more members]
level_ok() {
    local from got
    from="$(mark)"
    fetch "$4" "$3" "${6:-}"
    got="$(answer), asked by $(sides "${from}")"
    chk "$1" "$2" "200 ok, asked by $5 alone" "${got}" \
        "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "$(sides "${from}")" = "$5" ] && echo yes)"
}
# typed <level> <url>: the runbook's block, with that level and page. Leaves SAID and RC.
typed() {
    sed "s#--level 0#--level $1#; s#https://example.org/#$2#" "${work}/block.sh" > "${work}/one.sh"
    SAID="$(source "${work}/one.sh" 2> "${work}/cli.err")"
    RC=$?
}
# typed_ok <no> <level> <url> <pool|host> <attempt line, a regex>
typed_ok() {
    local from line
    from="$(mark)"
    typed "$2" "$3"
    line="$(grep --extended-regexp '^  1  ' <<< "${SAID}" | head -n 1)"
    chk "$1" "[C7] the runbook's fetch at level $2, its first lines" "exit 0, 'ok  200  $3', 'request .. result ..', 'attempts:'" \
        "exit ${RC}: $(head -n 3 <<< "${SAID}" | one_line 300)" \
        "$([ "${RC}" = 0 ] && grep --quiet --fixed-strings --line-regexp "ok  200  $3" <<< "${SAID}" \
            && grep --quiet --extended-regexp '^request .+  result .+' <<< "${SAID}" \
            && grep --quiet --line-regexp 'attempts:' <<< "${SAID}" && echo yes)"
    chk "$1" "[C7 C8] its attempt line, with no address, asked by $4" "$5" "${line:-no attempt line}, asked by $(sides "${from}")" \
        "$(grep --quiet --extended-regexp "$5" <<< "${line}" \
            && ! grep --quiet --extended-regexp '([0-9]{1,3}\.){3}[0-9]{1,3}' <<< "${line}" \
            && [ "$(sides "${from}")" = "$4" ] && echo yes)"
}
# refused_cli <no> <what> <text it must name> <kage fetch arguments ...>
refused_cli() {
    local no="$1" what="$2" text="$3" said rc from
    shift 3
    from="$(mark)"
    said="$(cli fetch "$@" 2>&1)"
    rc=$?
    chk "${no}" "${what}" "refused, naming ${text}, nothing asked" "exit ${rc}, asked by $(sides "${from}"): $(tail -n 2 <<< "${said}" | one_line 260)" \
        "$([ "${rc}" -ne 0 ] && grep --quiet --fixed-strings -- "${text}" <<< "${said}" && [ "$(sides "${from}")" = nobody ] && echo yes)"
}
# crossing <no> <plain>: config check with the other mode's exit for level 0.
crossing() {
    local said rc
    said="$(dc exec -T -e "KAGE__EGRESS__PLAIN=$2" kage /usr/local/bin/kage config check 2>&1)"
    rc=$?
    chk "$1" "[C2] config check with a crossing of the modes (egress.plain: $2)" "refused, naming egress.plain" \
        "exit ${rc}: $(tail -n 3 <<< "${said}" | one_line 300)" \
        "$([ "${rc}" -ne 0 ] && grep --quiet --fixed-strings 'egress.plain' <<< "${said}" && echo yes)"
}
# job_across <no> <name>: a batch of level 0 pages on four sites; leaves JOB, FROM.
job_across() {
    local urls='' site n
    for site in a b c d; do
        for n in 1 2 3 4 5 6; do urls="${urls}\"http://page-${site}.test:8091/$2/${site}${n}\","; done
    done
    FROM="$(mark)"
    job "{\"type\":\"batch\",\"urls\":[${urls%,}],\"defaults\":{\"level\":0}}"
    [ -n "${JOB}" ] || { fail "$1 a job to switch under | must: accepted | got: $(answer)"; finish; }
    PREFIX="/$2/"
    until_true 90 "the job has asked two pages" two_asked
}
two_asked() { [ "$(pages_seen | jq --arg p "${PREFIX}" '[.[] | select(.url | startswith($p))] | length')" -ge 2 ]; }
# job_checked <no> <order>: the job ended, each page asked once, one side after the other.
job_checked() {
    local twice asked_pages before
    before="$(sides "${FROM}" "${PREFIX}")"
    job_end "${JOB}" 480
    chk "$1" "[M1] the job that was under way at the switch" "state succeeded" "state $(value .state)" \
        "$([ "$(value .state)" = succeeded ] && echo yes)"
    asked_pages="$(pages_seen | jq --arg p "${PREFIX}" '[.[] | select(.url | startswith($p)) | .url] | unique | length')"
    twice="$(pages_seen | jq --arg p "${PREFIX}" '[.[] | select(.url | startswith($p)) | .url] | group_by(.) | map(select(length > 1)) | length')"
    chk "$1" "[M1] its pages across the recreate" "24 pages, none asked twice" "${asked_pages} pages, ${twice} asked twice" \
        "$([ "${asked_pages}" = 24 ] && [ "${twice}" = 0 ] && echo yes)"
    local got
    got="$(sides "${FROM}" "${PREFIX}")"
    if [ "${got}" = "${2%% *}" ] || [ "${got}" = "${2##* }" ]; then
        not_met "$1 [M7] the job did not straddle the switch: all its pages from ${got}"
    else
        chk "$1" "[M7] no site sees both addresses at one time (in order of arrival)" "$2" "${got} (before the end: ${before})" \
            "$([ "${got}" = "$2" ] && echo yes)"
    fi
}

# --- the pool -----------------------------------------------------------------

up KAGE__SESSIONS__IDLE_TTL=2h || exit 3
POOL="$(addresses proxy-a) $(addresses proxy-b) $(addresses proxy-c)"
HOSTS="$(addresses kage)"
page '{"path":"*","body":"<h1>Page</h1><p>A page of the world, with a few words to read.</p>"}' || exit 3
for site in a b c d; do
    page "{\"host\":\"page-${site}.test\",\"path\":\"*\",\"body\":\"<h1>Slow</h1><p>Words.</p>\",\"delay_ms\":3000}" || exit 3
done
for site in a b c d; do echo "  page-${site}.test: { pacing: patient }"; done > "${work}/rules"
add_rules < "${work}/rules"
if ! block "${RUNBOOK}" 'kage fetch' > "${work}/raw.sh"; then fail "0 the runbook's block is there"; finish; fi
sed 's#docker compose --file deploy/compose.yaml exec kage#dc exec -T kage#' "${work}/raw.sh" > "${work}/block.sh"
version="$(cli --version | awk '{print $2}')"

echo "==> A: under the pool"
config="$(checked)"
note "config check: $(egress_of "${config}" | one_line 600)"
chk A1 "[C3] config check under the pool" "mode proxies, plain pool, plain_user_agent kage/${version}, host_personas, level_one, warnings; no warning of direct" \
    "$(egress_of "${config}")" \
    "$(jq --exit-status --arg ua "kage/${version}" '.egress | .mode == "proxies" and .plain == "pool" and .plain_user_agent == $ua
        and has("host_personas") and (.level_one | type) == "boolean" and (.warnings | type) == "array"
        and ([.warnings[] | select(contains("egress.mode is direct"))] | length) == 0' <<< "${config}" > /dev/null && echo yes)"
first_pool="$(pool_personas)"
level_ok A2 "[M6] level 0 under the pool" 0 "${Q}/a/zero" pool
level_ok A3 "[M6] level 2 under the pool" 2 "${Q}/a/two" pool
level_ok A4 "[M6] level 3 under the pool" 3 "${Q}/a/three" pool
typed_ok A5 0 "${Q}/a/typed" pool '^  1  http +plain +exit pool +ok +200 +[0-9]+ ms$'
call POST /v1/sessions '{"id":"before","domain":"page-e.test"}'
chk A6 "a session opened under the pool" "201" "HTTP ${STATUS} $(value .code)" "$([ "${STATUS}" = 201 ] && echo yes)"
level_ok A7 "a fetch in that session" 2 "${E}/a/session" pool '"session_id":"before"'

echo "==> B: to direct, on a host whose place nothing finds (the runbook's warning: only level 0 works)"
job_across B0 job-out
switch KAGE_E2E_EGRESS_MODE=direct "KAGE_E2E_PRIVATE_NAMES=${PRIVATE}" \
    'KAGE__EGRESS__DIRECT__ENGINES=["firefox"]' KAGE__PROXIES__HEALTH__GEO_URL=null
config="$(checked)"
note "config check: $(egress_of "${config}" | one_line 900)"
chk B1 "[C4] direct with a provider configured" "the warning 'the pool is idle'" "$(egress_of "${config}")" \
    "$(warns "${config}" 'the pool is idle' && echo yes)"
chk B2 "[C5] neither a declared country nor geo_url" "the warning 'only level 0 works'" "$(egress_of "${config}")" \
    "$(warns "${config}" 'only level 0 works' && echo yes)"
chk B3 "[C6] private names listed" "the warning naming egress.direct.private_names" "$(egress_of "${config}")" \
    "$(warns "${config}" 'egress.direct.private_names' && echo yes)"
chk B4 "[M3 C5] no host persona can be made" "none, and no host row in the pool that has one" \
    "host rows $(host_rows), host personas $(host_personas | grep --count .)" "$([ -z "$(host_personas)" ] && echo yes)"
from="$(mark)"
CALL_LIMIT=60 fetch "${Q}/b/two" 2
got="$(answer), asked by $(sides "${from}")"
chk B5 "[C5 M4] level 2 with no host persona" "not served: nothing asked of the site" "${got}" \
    "$([ "$(sides "${from}")" = nobody ] && [ "$(value .outcome)" != ok ] && echo yes)"
sleep 6 # /readyz keeps its answer for a few seconds
call GET /readyz '' ''
chk B6 "/readyz when no persona can serve (openapi: 200 is 'Kage can fetch'; README: ready once a persona is; the pool's wait unused)" \
    "checks.persona false" "HTTP ${STATUS} $(one_line 300 <<< "${BODY}")" "$([ "$(value .checks.persona)" = false ] && echo yes)"
call POST /v1/sessions '{"id":"nobody-yet"}'
chk B7 "[M4] a new session while no persona may be scheduled" "refused" "HTTP ${STATUS} $(value .code) on a row of provider '$(provider_of nobody-yet)'" \
    "$([ "${STATUS}" != 201 ] && echo yes)"
call DELETE /v1/sessions/nobody-yet
level_ok B8 "[C5] level 0 works all the same" 0 "${Q}/b/zero" host
job_checked B9 "pool host"

echo "==> C: direct, the host placed by the lookup"
switch "KAGE__PROXIES__HEALTH__GEO_URL=${GEO}"
until_true 240 "the host's persona is ready" host_ready
must chk C0 "[M3] the host persona is made and ready" "one, ready" "host rows $(host_rows), host personas $(host_personas | grep --count .)" \
    "$(host_ready && echo yes)"
first_host="$(host_personas)"
connections() {
    local proxy total=0 n
    for proxy in proxy-a proxy-b proxy-c; do
        n="$(get "http://${proxy}:3128/__stats" | jq '[.targets | to_entries[] | select(.key != "(stats)") | .value.connections] | add // 0')"
        total=$((total + ${n:-0}))
    done
    echo "${total}"
}
carried="$(connections)"
config="$(checked)"
note "config check: $(egress_of "${config}" | one_line 900)"
chk C1 "[C3] config check under direct" "mode direct, plain host, plain_user_agent kage/${version}, host_personas 1" "$(egress_of "${config}")" \
    "$(jq --exit-status --arg ua "kage/${version}" '.egress | .mode == "direct" and .plain == "host" and .plain_user_agent == $ua and .host_personas == 1' <<< "${config}" > /dev/null && echo yes)"
chk C2 "[C4 C5 C6] its warnings" "the pool idle and the private names; not 'only level 0 works'" "$(egress_of "${config}")" \
    "$(warns "${config}" 'the pool is idle' && warns "${config}" 'egress.direct.private_names' && ! warns "${config}" 'only level 0 works' && echo yes)"
sleep 6
call GET /readyz '' ''
chk C3 "/readyz with the host persona ready" "200" "HTTP ${STATUS} $(one_line 300 <<< "${BODY}")" "$([ "${STATUS}" = 200 ] && echo yes)"
rows="$(cli proxy list --json 2> /dev/null)"
people="$(cli persona list --json 2> /dev/null)"
got="$(jq --compact-output '[.proxies[] | select(.provider == "host") | [.provider_ref, .host, .state]]' <<< "${rows}")"
chk C4 "[C13 M3] kage proxy list shows the host's row" '[["host-1","host.invalid","healthy"]]' "${got}" \
    "$([ "${got}" = '[["host-1","host.invalid","healthy"]]' ] && echo yes)"
row="$(jq --raw-output '.proxies[] | select(.provider == "host") | .id' <<< "${rows}")"
got="$(jq --compact-output --arg row "${row}" '[.personas[] | select(.proxy_id == $row) | [.engine, .ready]]' <<< "${people}")"
chk C5 "[C13] kage persona list shows its persona" '[["firefox",true]]' "${got}" "$([ "${got}" = '[["firefox",true]]' ] && echo yes)"
skip "C6a a fresh start under direct (levels 0 and 3 from one address, self-test, unlisted private names): tests/e2e/direct.sh shows it"
skip "C6 [M5] kage proxy health and the admin probe refusing under direct: crates/kage/tests/proxy_cli.rs shows it"

level_ok C7 "[M2 C12] level 0 under direct" 0 "${Q}/c/zero" host
level_ok C8 "[M2 C12] level 1 under direct" 1 "${E}/c/one" host '"persona":{"engines":["firefox"]}'
level_ok C9 "[M2 C12] level 2 under direct" 2 "${Q}/c/two" host
level_ok C10 "[M2 C12] level 3 under direct" 3 "${Q}/c/three" host
skip "C11 the runbook's https://example.org/: the world has no way there; a page of the world stands for it"
typed_ok C12 0 "${Q}/c/typed" host '^  1  http +plain +exit host +ok +200 +[0-9]+ ms$'
typed_ok C13 2 "${Q}/c/typed-two" host '^  1  browser +firefox +persona [0-9a-f-]+ +ok +200 +[0-9]+ ms$'

add_rules <<< '  page-f.test: { min_level: 2 }'
refused_cli C14 "[C9] --persona at level 0" --persona "${Q}/c/refused" --level 0 --persona "$(head -n 1 <<< "${first_host}")"
refused_cli C15 "[C9] --engine at level 0" --engine "${Q}/c/refused" --level 0 --engine firefox
refused_cli C16 "[C9] --pacing at level 0" --pacing "${Q}/c/refused" --level 0 --pacing fast
refused_cli C17 "[C10] below the site's floor" level_below_policy "${F}/c/refused" --level 0
refused_cli C18 "[C11] level 1 with engines that lack it" level_unavailable "${Q}/c/refused" --level 1 --engine chromium
from="$(mark)"
fetch "${F}/c/api" 0
chk C19 "[C10] the same by the API" "422 level_below_policy" "HTTP ${STATUS} $(value .code)" \
    "$([ "${STATUS}" = 422 ] && [ "$(value .code)" = level_below_policy ] && echo yes)"
chk C19 "[C10] and nothing asked of the site" "nobody" "$(sides "${from}")" "$([ "$(sides "${from}")" = nobody ] && echo yes)"
crossing C20 pool
cp "$(policies)/domains.yaml" "${work}/domains.keep"
printf '  try-a.test: { min_levle: 2 }\n' >> "$(policies)/domains.yaml"
said="$(cli config check 2>&1)"
rc=$?
cat "${work}/domains.keep" > "$(policies)/domains.yaml"
chk C21 "[C1] config check on a policy file with a key Kage does not know" "refused, naming min_levle" \
    "exit ${rc}: $(tail -n 3 <<< "${said}" | one_line 300)" "$([ "${rc}" -ne 0 ] && grep --quiet min_levle <<< "${said}" && echo yes)"

from="$(mark)"
CALL_LIMIT=60 fetch "${E}/c/session" 2 '"session_id":"before"'
chk C22 "[M4 M7] the session of a pool persona, used under direct" "nothing asked of the site" "$(answer), asked by $(sides "${from}")" \
    "$([ "$(sides "${from}")" = nobody ] && echo yes)"

# With the pool's session "before" open, three new ones: the load alone would
# send at most one of them to the host persona if the pool's counted too.
for n in 1 2 3; do
    call POST /v1/sessions "{\"id\":\"direct-${n}\"}"
    chk "C23.${n}" "[M4] new session ${n} under direct is on a persona that may be scheduled" "201, on the host's row" \
        "HTTP ${STATUS} $(value .code), on a row of provider '$(provider_of "direct-${n}")'" \
        "$([ "${STATUS}" = 201 ] && [ "$(provider_of "direct-${n}")" = host ] && echo yes)"
done
host_session=''
for n in 1 2 3; do
    from="$(mark)"
    CALL_LIMIT=120 fetch "${E}/c/direct-${n}" 2 "\"session_id\":\"direct-${n}\""
    chk "C24.${n}" "a fetch in new session ${n} under direct" "200 ok, asked by host" "$(answer), asked by $(sides "${from}")" \
        "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "$(sides "${from}")" = host ] && echo yes)"
    if [ "$(provider_of "direct-${n}")" = host ]; then host_session="direct-${n}"; fi
done
now="$(connections)"
chk C25 "[M2] under direct nothing goes through the pool (connections the proxies have closed)" "${carried}, as when direct began" "${now}" \
    "$([ "${now}" = "${carried}" ] && echo yes)"

echo "==> D: back to the pool"
job_across D0 job-back
switch KAGE_E2E_EGRESS_MODE=proxies
until_true 180 "three personas of the pool are ready" _ready 3
until_true 60 "the host's personas are retired" host_personas_gone
job_checked D1 "host pool"
chk D2 "[M8] the host's rows are retired" "none live" "$(host_rows) live" "$([ "$(host_rows)" = 0 ] && echo yes)"
reasons="$(sql "SELECT count(*) FROM health_events WHERE kind = 'proxy_retired' AND details->>'reason' = 'egress_mode'")"
chk D3 "[M8] for the reason egress_mode" "an event proxy_retired with that reason" "${reasons} such events" "$([ "${reasons}" -ge 1 ] && echo yes)"
chk D4 "[M8] and their personas with them" "none live" "$(host_personas | grep --count .) live" "$(host_personas_gone && echo yes)"
chk D5 "[M8] the pool's personas outlived the stretch" "the same three" "$(pool_personas | one_line 200)" \
    "$([ "$(pool_personas)" = "${first_pool}" ] && echo yes)"
level_ok D6 "[M8] the session opened under the pool works again" 2 "${E}/d/before" pool '"session_id":"before"'
if [ -n "${host_session}" ]; then
    from="$(mark)"
    CALL_LIMIT=60 fetch "${E}/d/gone" 2 "\"session_id\":\"${host_session}\""
    chk D7 "[M8] a session of a retired host persona" "404 session_not_found, nothing asked" "$(answer), asked by $(sides "${from}")" \
        "$([ "${STATUS}" = 404 ] && [ "$(value .code)" = session_not_found ] && [ "$(sides "${from}")" = nobody ] && echo yes)"
else
    skip "D7 no new session was on the host persona"
fi
config="$(checked)"
note "config check: $(egress_of "${config}" | one_line 900)"
chk D8 "[C3 C4] config check back under the pool" "mode proxies, plain pool, no warning of direct" "$(egress_of "${config}")" \
    "$(jq --exit-status '.egress | .mode == "proxies" and .plain == "pool" and ([.warnings[] | select(contains("egress.mode is direct"))] | length) == 0' <<< "${config}" > /dev/null && echo yes)"
warns "${config}" 'private_names' && note "under the pool it still warns of the private names that stayed set, 'on the host's own connection'"
level_ok D9 "[M6] level 0 back under the pool" 0 "${Q}/d/zero" pool
level_ok D10 "[M6] level 2 back under the pool" 2 "${Q}/d/two" pool
level_ok D11 "[M6] level 3 back under the pool" 3 "${Q}/d/three" pool
typed_ok D12 0 "${Q}/d/typed" pool '^  1  http +plain +exit pool +ok +200 +[0-9]+ ms$'
typed_ok D13 2 "${Q}/d/typed-two" pool '^  1  browser +(chromium|firefox) +persona [0-9a-f-]+ +ok +200 +[0-9]+ ms$'
refused_cli D14 "[C10] below the site's floor" level_below_policy "${F}/d/refused" --level 0
crossing D15 host

echo "==> E: and there again"
switch KAGE_E2E_EGRESS_MODE=direct
until_true 240 "a host persona is ready" host_ready
second_host="$(host_personas)"
chk E1 "[M9] new host personas, not the old ones" "one, with another id than ${first_host}" "${second_host:-none}" \
    "$([ -n "${second_host}" ] && [ "${second_host}" != "${first_host}" ] && echo yes)"
level_ok E2 "level 2 there again" 2 "${Q}/e/two" host
finish
