#!/usr/bin/env bash
# try: the declared list is edited while the server runs: add, remove, cut by more than half, give and take a country; in place and by rename
# limit: 50m
#
# What the operator does is in docs/runbooks/proxies.md, "A declared list"
# (and its "Plain exits"). The documents give no commands to type for an edit:
# the list is a file, and the server reads it. Where this world differs:
#   - five proxies of the closed world, placed by the world's echo;
#   - KAGE_STATIC_LIST_FILE is in the shell's environment, not in deploy/.env;
#   - proxies.sync_interval is 30 s (shipped: 10 min), proxies.missing_syncs
#     is as shipped (3); warm-up is off, the policies have the QA world's pace.
#
# Shown elsewhere, and not again here: the pool's counting of a cut and of an
# emptied list (crates/kage-proxy/tests/pool.rs), what the commands print
# (crates/kage/tests/proxy_cli.rs), declarations and personas, warm-up visits
# (crates/kage-persona/tests/lifecycle.rs), egress.plain_exit and kept_from
# over rows put into the database (crates/kage-api/tests/sessions.rs,
# admin.rs), the file's rights (052). Here it is one running stack, the real
# level 0 requests, and the sites' own word for who came.
set -uo pipefail
source "${QA3}/lib.sh"

SYNC=30
NAME=qa3-080-list.yaml
LIST="${QA_REPO}/deploy/${NAME}"
NO=0
WORDS='<h1>A page</h1><p>Some words to read, a few more of them, and then an end.</p>'
declare -A NAME_AT

cleanup() { sudo rm -f "${LIST}" "${LIST}.new" 2> /dev/null; }
trap cleanup EXIT
trap 'exit 143' TERM INT

# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 700 <<< "$3")" | tr '\n' ' ')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }

# --- the list ---------------------------------------------------------------

# entry <name>: one line of the YAML form. `third` has no country, `third_fr`
# is the same entry with one; `denver_none` is Denver without its country.
entry() {
    case "$1" in
    vienna) echo '  - {id: vienna, host: proxy-a, port: 3128, username: provider-a, password: e2e-only-a, country: AT}' ;;
    denver) echo '  - {id: denver, host: proxy-b, port: 3128, username: provider-b, password: e2e-only-b, country: US}' ;;
    denver_none) echo '  - {id: denver, host: proxy-b, port: 3128, username: provider-b, password: e2e-only-b}' ;;
    third) echo '  - {id: third, host: proxy-c, port: 3128, username: provider-c, password: e2e-only-c}' ;;
    third_fr) echo '  - {id: third, host: proxy-c, port: 3128, username: provider-c, password: e2e-only-c, country: FR}' ;;
    berlin) echo '  - {id: berlin, host: proxy-d, port: 3128, username: provider-d, password: e2e-only-d, country: DE}' ;;
    zurich) echo '  - {id: zurich, host: proxy-e, port: 3128, username: provider-e, password: e2e-only-e, country: CH}' ;;
    esac
}
list_of() {
    echo 'proxies:'
    local one
    for one in "$@"; do entry "${one}"; done
}
# write <names>: in place, as `cat new > list` does: the same file, its owner
# and mode kept.
write() { list_of "$@" | sudo tee "${LIST}" > /dev/null; }
# swap <names>: a new file with the same owner and mode, renamed over the old
# one, as `mv new list` does.
swap() {
    list_of "$@" | sudo tee "${LIST}.new" > /dev/null
    sudo chown 65532 "${LIST}.new" && sudo chmod 0400 "${LIST}.new" && sudo mv --force "${LIST}.new" "${LIST}"
}

# --- what the database, the log and the sites say ---------------------------

live() { sql 'SELECT count(*) FROM proxies WHERE retired_at IS NULL'; }
proxy_of() { sql "SELECT id FROM proxies WHERE provider_ref = '$1' AND retired_at IS NULL"; }
persona_of() { sql "SELECT p.id FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.provider_ref = '$1' AND x.retired_at IS NULL AND p.retired_at IS NULL"; }
reason_of() { sql "SELECT coalesce(retire_reason, 'live') FROM personas WHERE id = '$1'"; }
is_live() { [ -n "$(proxy_of "$1")" ]; }
is_retired() { [ "$(sql "SELECT count(*) FROM proxies WHERE id = '$1' AND retired_at IS NOT NULL")" = 1 ]; }
persona_gone() { [ "$(reason_of "$1")" != live ]; }
is_ready() {
    local proxy
    proxy="$(proxy_of "$1")"
    [ -n "${proxy}" ] && [ "$(cli persona list --json 2> /dev/null | jq --arg p "${proxy}" '[.personas[] | select(.proxy_id == $p and .ready)] | length')" = 1 ]
}
said() { klog kage | sed 's/\x1b\[[0-9;]*m//g'; }
# The server's syncs that miss an entry: one line each (a command's own go to
# its own stderr).
gone_lines() { said | grep -c 'entries are gone from the proxy list'; }
more_gone() { [ "$(gone_lines)" -gt "$1" ]; }
synced() { cli proxy list --sync --json 2> "${OUT}/sync.err" | jq --compact-output '.sync'; }
listed() { synced | jq '.listed'; }

# froms <path>: which proxies the site saw ask for it.
froms() {
    local address out=''
    for address in $(pages_seen | jq --raw-output --arg url "$1" '[.[] | select(.url == $url) | .from] | unique[]'); do
        out="${out}${out:+ }${NAME_AT[${address}]:-unknown}"
    done
    echo "${out:-nobody}"
}
# visit <site a..f> <name> <level> [more members]: leaves STATUS, BODY, FROM, GOT.
visit() {
    page "{\"path\":\"/$2\",\"body\":\"${WORDS}\"}"
    fetch "http://page-$1.test:8091/$2" "$3" "${4:-}"
    FROM="$(froms "/$2")"
    GOT="HTTP ${STATUS} $(value '.outcome // .code // empty') $(value '.reason // .constraint // empty') from ${FROM}"
}
ok_from() { [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "${FROM}" = "$1" ] && echo yes; }
ok_not_from() { [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && [ "${FROM}" != nobody ] && [[ " ${FROM} " != *" $1 "* ]] && echo yes; }

# --- the world --------------------------------------------------------------

allow="$(grep --max-count=1 --only-matching '"fixture\.kage\.test:8088[^"]*"' "${QA3}/world.yaml")"
[ -n "${allow}" ] || { _bench "no list of allowed targets in world.yaml"; exit 3; }
{
    echo 'x-proxy: &proxy'
    cat <<'EOF'
  image: ${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
  entrypoint: [node]
  read_only: true
  cap_drop: [ALL]
  security_opt: ["no-new-privileges:true"]
  restart: "no"
  init: true
  mem_limit: 256m
  cpus: 1
  pids_limit: 128
  volumes:
    - /scripts/qa:/qa:ro
  healthcheck:
    test: [CMD, node, -e, "fetch('http://127.0.0.1:3128/__stats').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
    interval: 3s
    timeout: 3s
    retries: 10
services:
  world:
    command:
      - /e2e/world.mjs
      - echo
      - --port
      - "8089"
      - --places
      - "proxy-a|AT|Vienna|Europe/Vienna|48.2082,16.3738;proxy-b|US|New York|America/New_York|40.7128,-74.0060;proxy-c|FR|Paris|Europe/Paris|48.8566,2.3522;proxy-d|DE|Berlin|Europe/Berlin|52.5200,13.4050;proxy-e|CH|Zurich|Europe/Zurich|47.3769,8.5417"
EOF
    for one in d e; do
        echo "  proxy-${one}:"
        echo '    <<: *proxy'
        echo "    command: [/qa/proxy.mjs, --port, \"3128\", --user, provider-${one}, --pass, e2e-only-${one}, --allow, ${allow}]"
    done
} > "${OUT}/080-world.yaml"

(umask 077; list_of vienna denver third > "${LIST}")
sudo chown 65532 "${LIST}" && sudo chmod 0400 "${LIST}"
export QA_PERSONAS=2
up "--overlay=${OUT}/080-world.yaml" \
    KAGE__PROXIES__STATIC_LIST= \
    "KAGE__PROXIES__SYNC_INTERVAL=${SYNC}s" "KAGE_STATIC_LIST_FILE=${NAME}" QA_PERSONAS=2 || exit 3
for one in a b c d e; do
    NAME_AT["$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(_container "proxy-${one}")")"]="proxy-${one}"
done
must ready 240 2
is "three entries in the pool, none with a persona for the one without a country" "3|" "$(live)|$(persona_of third)"

# --- level 0 through the plain exit, one page by Denver's persona -----------

for site in a b; do
    visit "${site}" "before-${site}" 0
    chk "level 0 of page-${site}.test leaves by the plain exit" "200 ok from proxy-c" "${GOT}" "$(ok_from proxy-c)"
done
# A session, since a fetch's countries are only preferred.
call POST /v1/sessions '{"id":"us","persona":{"countries":["US"]}}'
visit d before-denver 2 '"session_id":"us"'
DENVER_READ="$([ "${FROM}" = proxy-b ] && echo yes)"
chk "page-d.test is read once by Denver's persona" "200 ok from proxy-b" "${GOT}" "$(ok_from proxy-b)"
call DELETE /v1/sessions/us

# --- add --------------------------------------------------------------------

vienna_was="$(persona_of vienna)"
denver_was="$(persona_of denver)"
begun="${SECONDS}"
write vienna denver third berlin zurich
until_true $((SYNC * 4)) "the server's own sync adopts the two new entries" is_live zurich
chk "two entries added in place are adopted by the server's next sync" "5 live proxies within ${SYNC} s or so" "$(live) after $((SECONDS - begun)) s" \
    "$([ "$(live)" = 5 ] && [ $((SECONDS - begun)) -le $((SYNC + 20)) ] && echo yes)"
until_true 300 "Berlin's persona is ready" is_ready berlin
until_true 300 "Zurich's persona is ready" is_ready zurich
made="$(sql "SELECT x.provider_ref, p.country, p.locale, p.timezone FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.provider_ref IN ('berlin','zurich') AND p.retired_at IS NULL ORDER BY 1")"
is "each new entry gets a persona of its declaration" "berlin|DE|de-DE|Europe/Berlin zurich|CH|de-CH|Europe/Zurich" "$(tr '\n' ' ' <<< "${made}" | sed 's/ $//')"
is "the older personas are the same" "${vienna_was} ${denver_was}" "$(persona_of vienna) $(persona_of denver)"

# --- remove, and put back before the third sync -----------------------------

proxy_was="$(proxy_of berlin)"
persona_was="$(persona_of berlin)"
before="$(gone_lines)"
write vienna denver third zurich
until_true $((SYNC * 3)) "a sync of the server misses Berlin" more_gone "${before}"
write vienna denver third berlin zurich
note "waiting $((SYNC * 4)) s, four of the server's syncs, after putting Berlin back"
sleep $((SYNC * 4))
is "put back before the third sync: the same proxy and persona after four more syncs" "${proxy_was} ${persona_was}" "$(proxy_of berlin) $(persona_of berlin)"

# --- remove for good --------------------------------------------------------

call POST /v1/sessions '{"id":"de","persona":{"countries":["DE"]}}'
chk "a session on Berlin's persona" "201" "HTTP ${STATUS}" "$([ "${STATUS}" = 201 ] && echo yes)"
before="$(gone_lines)"
begun="${SECONDS}"
write vienna denver third zurich
counts=''
for _ in 1 2 3; do counts="${counts} $(synced | jq --raw-output '"gone=\(.gone),retired=\(.retired)"')"; done
is "three proxy list --sync in a row do not retire it (a command counts its own one sync)" " gone=1,retired=0 gone=1,retired=0 gone=1,retired=0" "${counts}"
until_true $((SYNC * 6)) "the server retires Berlin" is_retired "${proxy_was}"
sleep 2
missed=$(($(gone_lines) - before))
chk "the server retires it at its third sync without it, not before" "3 syncs that missed it, about $((SYNC * 2))-$((SYNC * 3)) s" \
    "${missed} such syncs, $((SECONDS - begun)) s" "$([ "${missed}" = 3 ] && is_retired "${proxy_was}" && echo yes)"
until_true 90 "its persona is retired" persona_gone "${persona_was}"
is "its persona is retired with it" proxy_retired "$(reason_of "${persona_was}")"
call GET /v1/sessions/de
chk "its session has ended" "404 session_not_found" "HTTP ${STATUS} $(value .code)" "$([ "$(value .code)" = session_not_found ] && echo yes)"
visit f after-berlin 2 '"session_id":"de"'
chk "a fetch in that session asks the site nothing" "404 session_not_found, nobody" "${GOT}" \
    "$([ "${STATUS}" = 404 ] && [ "${FROM}" = nobody ] && echo yes)"

# --- a country given to the plain exit --------------------------------------

is "the database knows the two sites the exit served" "page-a.test page-b.test" \
    "$(sql "SELECT site FROM plain_exit_sites ORDER BY 1" | tr '\n' ' ' | sed 's/ $//')"
begun="${SECONDS}"
write vienna denver third_fr zurich
until_true 300 "the former plain exit has a persona that is ready" is_ready third
note "a country given in place: a ready persona after $((SECONDS - begun)) s"
french="$(persona_of third)"
is "the event plain_exit_released says two sites chose another exit" 2 \
    "$(sql "SELECT details->>'sites' FROM health_events WHERE kind = 'plain_exit_released'")"
call GET /v1/admin/proxies '' "$(admin)"
is "kept_from of the proxy in GET /v1/admin/proxies" '["page-a.test","page-b.test"]' \
    "$(value '[.proxies[] | select(.host == "proxy-c") | .kept_from] | first | tostring')"
is "kage persona show names the sites" '["page-a.test","page-b.test"]' "$(cli persona show "${french}" --json 2> /dev/null | jq --compact-output '.kept_from')"

# Level 0 first: its scout is chosen before anybody else reads the site.
visit a given-l0 0
chk "level 0 of page-a.test takes another exit" "200 ok, not from proxy-c" "${GOT}" "$(ok_not_from proxy-c)"
for turn in 1 2; do
    visit a "given-l2-${turn}" 2 '"persona":{"countries":["FR"]}'
    chk "page-a.test, FR preferred, turn ${turn}: another persona reads it" "200 ok, not from proxy-c" "${GOT}" "$(ok_not_from proxy-c)"
done

call POST /v1/sessions '{"id":"fr","persona":{"countries":["FR"]}}'
chk "a session on the new persona" "201" "HTTP ${STATUS}" "$([ "${STATUS}" = 201 ] && echo yes)"
visit c given-unserved 2 '"session_id":"fr"'
chk "a site the exit never served is read by the new persona as usual" "200 ok from proxy-c" "${GOT}" "$(ok_from proxy-c)"
visit a given-session 2 '"session_id":"fr"'
chk "that session at page-a.test" "409 session_persona_conflict, egress.plain_exit, nobody" "${GOT}" \
    "$([ "${STATUS}" = 409 ] && [ "$(value .code)" = session_persona_conflict ] && [ "$(value .constraint)" = egress.plain_exit ] && [ "${FROM}" = nobody ] && echo yes)"
call POST /v1/sessions '{"id":"fr-a","persona":{"countries":["FR"]},"domain":"page-a.test"}'
chk "a new session for page-a.test on FR" "409 no_matching_persona" "HTTP ${STATUS} $(value .code)" \
    "$([ "${STATUS}" = 409 ] && [ "$(value .code)" = no_matching_persona ] && echo yes)"
printf '  page-b.test: { countries: ["FR"] }\n' | add_rules > /dev/null
visit b given-nobody-else 2
chk "page-b.test, where only the new persona may read by policy" "known_as_plain_exit, nobody" "${GOT}" \
    "$([ "$(value .reason)" = known_as_plain_exit ] && [ "${FROM}" = nobody ] && echo yes)"

# --- taken out and put back -------------------------------------------------

exit_was="$(proxy_of third)"
write vienna denver zurich
until_true $((SYNC * 6)) "the server retires the former exit" is_retired "${exit_was}"
write vienna denver third_fr zurich
until_true 300 "the entry, put back, has a ready persona" is_ready third
again="$(persona_of third)"
chk "put back after its retirement: a new proxy and a new persona" "other ids" "proxy ${exit_was} -> $(proxy_of third), persona ${french} -> ${again}" \
    "$([ -n "${again}" ] && [ "${again}" != "${french}" ] && [ "$(proxy_of third)" != "${exit_was}" ] && echo yes)"
is "the new persona is kept from the same sites" '["page-a.test","page-b.test"]' "$(cli persona show "${again}" --json 2> /dev/null | jq --compact-output '.kept_from')"
visit b back-nobody-else 2
chk "and page-b.test is still never read from that address" "known_as_plain_exit, nobody" "${GOT}" \
    "$([ "$(value .reason)" = known_as_plain_exit ] && [ "${FROM}" = nobody ] && echo yes)"

# --- a country taken away ---------------------------------------------------

denver_was="$(persona_of denver)"
denver_proxy="$(proxy_of denver)"
begun="${SECONDS}"
write vienna denver_none third_fr zurich
until_true $((SYNC * 4)) "Denver's persona is retired" persona_gone "${denver_was}"
note "a country taken away in place: the persona went after $((SECONDS - begun)) s"
is "a country taken away retires the persona as undeclared" undeclared "$(reason_of "${denver_was}")"
is "the proxy is the same, without a country or a persona" "${denver_proxy}||1" "$(proxy_of denver)|$(persona_of denver)|$(sql "SELECT count(*) FROM proxies WHERE id = '${denver_proxy}' AND retired_at IS NULL AND country IS NULL")"
if [ "${DENVER_READ}" = yes ]; then
    for turn in 1 2; do
        visit d "taken-read-${turn}" 0
        chk "level 0 of page-d.test, which that persona read, turn ${turn}" "200 ok, not from proxy-b" "${GOT}" "$(ok_not_from proxy-b)"
    done
else
    not_met "Denver's persona never read page-d.test"
fi
visit e taken-unread 0
chk "level 0 of page-e.test, which nobody read, goes by the pool's one plain exit" "200 ok from proxy-b" "${GOT}" "$(ok_from proxy-b)"

# --- cut by more than half --------------------------------------------------

vienna_was="$(persona_of vienna)"
four="$(live)"
before="$(gone_lines)"
write vienna
report="$(synced)"
is "cut from four to one, proxy list --sync believes it and counts" '[4,1,3,0,false]' \
    "$(jq --compact-output --argjson had "${four:-0}" '[$had, .listed, .gone, .retired, .suspect]' <<< "${report}")"
one_left() { [ "$(live)" = 1 ]; }
until_true $((SYNC * 6)) "the server retires the three" one_left
sleep 2
missed=$(($(gone_lines) - before))
is "the server retires the three at its third sync, one left" "3 syncs, 1 live" "${missed} syncs, $(live) live"
last="$(said | grep 'entries are gone from the proxy list' | tail -n 1)"
chk "the log says how many went and how many were retired" "a line with gone 3 and retired 3" "${last}" \
    "$(grep --quiet --extended-regexp 'gone"?[=:] *3([^0-9]|$)' <<< "${last}" && grep --quiet --extended-regexp 'retired"?[=:] *3([^0-9]|$)' <<< "${last}" && echo yes)"
is "no provider_list_suspect for the operator's own cut" 0 "$(said | grep -c 'provider_list_suspect')"
one_persona() { [ "$(sql 'SELECT count(*) FROM personas WHERE retired_at IS NULL')" = 1 ]; }
until_true 90 "one persona is left" one_persona
is "Vienna's persona stays" "${vienna_was}" "$(persona_of vienna)"

# --- emptied ----------------------------------------------------------------

sudo truncate --size=0 "${LIST}"
is "an empty list: proxy list --sync calls it suspect and retires nothing" '[0,0,true]' \
    "$(synced | jq --compact-output '[.listed, .retired, .suspect]')"
note "waiting $((SYNC * 5)) s, five of the server's syncs, on the empty list"
sleep $((SYNC * 5))
chk "after five of the server's syncs the proxy and persona are there, and the alert was raised" "1 live, ${vienna_was}, provider_list_suspect" \
    "$(live) live, $(persona_of vienna), $(said | grep -c 'provider_list_suspect') line(s)" \
    "$([ "$(live)" = 1 ] && [ "$(persona_of vienna)" = "${vienna_was}" ] && [ "$(said | grep -c 'provider_list_suspect')" -ge 1 ] && echo yes)"

# --- in place against rename ------------------------------------------------

write vienna
is "the list written again is read" 1 "$(listed)"

# In place: the server's own sync first, then the command.
begun="${SECONDS}"
write vienna berlin
until_true $((SYNC * 4)) "in place: the server's sync adopts the entry" is_live berlin
chk "cat new > list: the server's next sync sees it" "seen within ${SYNC} s or so" "$(live) live after $((SECONDS - begun)) s" \
    "$([ "$(live)" = 2 ] && [ $((SECONDS - begun)) -le $((SYNC + 20)) ] && echo yes)"
write vienna berlin zurich
is "cat new > list: proxy list --sync sees it at once" 3 "$(listed)"

# Renamed over the old one. proxies.md: a file is read again at every sync.
# [known] in a check: the round has "sed -i on a file mounted alone" already;
# what is measured here is when each road sees it.
inode="$(sudo stat --format=%i "${LIST}")"
swap vienna berlin zurich denver
note "mv new list: inode ${inode} -> $(sudo stat --format=%i "${LIST}"), $(sudo stat --format='%u %a' "${LIST}"), $(sudo grep -c '^  - ' "${LIST}") entries on the host"
note "waiting $((SYNC * 4)) s for the server's syncs to read the renamed list"
sleep $((SYNC * 4))
is "[known] mv new list: the server's next sync sees it (four intervals waited)" 4 "$(live)"
is "[known] mv new list: proxy list --sync sees it" 4 "$(listed)"
note "the file as the container has it: $(sudo grep -c '^  - ' "/proc/$(_pid kage)/root/run/kage/static-list") entries"
note "the server's log on the file since: $(said | grep -E 'static_list|proxy list is' | tail -n 2 | head -c 400)"
dc up --detach --wait --wait-timeout 300 > "${OUT}/up-again.log" 2>&1
is "[known] mv new list: docker compose up --wait brings it" 4 "$(listed)"
keep_logs
dc restart kage > "${OUT}/restart.log" 2>&1
until_true 120 "kage is healthy again" healthy kage
is "mv new list: after docker compose restart kage it is there" 4 "$(listed)"

# The other direction: an entry the operator takes out by rename.
zurich_was="$(proxy_of zurich)"
swap vienna berlin denver
note "waiting $((SYNC * 5)) s for the server to retire the entry removed by rename"
sleep $((SYNC * 5))
chk "[known] an entry removed by mv new list is retired by the server's third sync" "zurich retired (five intervals waited)" \
    "zurich live: $(sql "SELECT state FROM proxies WHERE id = '${zurich_was}'")" "$(is_retired "${zurich_was}" && echo yes)"
keep_logs
dc restart kage > "${OUT}/restart-2.log" 2>&1
until_true $((SYNC * 6 + 120)) "after a restart the server retires it" is_retired "${zurich_was}"
chk "after docker compose restart kage it is retired by the server's syncs" "retired" \
    "$(sql "SELECT state FROM proxies WHERE id = '${zurich_was}'")" "$(is_retired "${zurich_was}" && echo yes)"
finish
