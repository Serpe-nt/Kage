#!/usr/bin/env bash
# try: the provider changes from Webshare to a declared list and back; the rest goes by proxies.md, numbers gone stale are refused
# limit: 30m
#
# Kind S. One world: Kage on the fake Webshare of tests/qa/infra/pool with
# three proxies (A, B, C), then on a declared list in a file (A by the address
# and login Webshare had it under, a new one D, and a plain exit E without a
# country), then on Webshare again. docs/runbooks/proxies.md, "Changing the
# provider". E is what the number of sites and their new exit are shown with:
# only an entry without a country is a site's plain exit of the pool's own.
#
# Where this differs from what an operator does:
#   - Webshare is a stand-in in the world, so its key and address are made up;
#   - `kage ...` is `docker compose exec -T kage /usr/local/bin/kage ...`;
#   - `proxies.provider` and the sync interval are set by a compose overlay;
#     the interval is 20 s, not 10 min, so that syncs pass within the try;
#   - the list file is written by the try (in place) from what `kage proxy
#     list` shows of the pool, with the world's own passwords;
#   - of the runbook's two blocks of `kage proxy retire` the first is typed as
#     it stands; the second has a number of its own, so the line the first
#     prints is run instead, as the runbook says.
# Shown by tests already and left out (crates/kage/tests/proxy_cli.rs,
# crates/kage-proxy/tests/unlisted.rs, tries 054 and 064): a list that cannot
# be read, an empty list, the host's row, a number that was never right, a
# list cut by more than half, a list at a URL, a changed password alone,
# gateways, a proxy that is in the pool twice.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
trap 'sudo rm -rf "${W}"' EXIT
trap 'exit 143' TERM INT
LIST="${W}/list.txt"

# --- helpers --------------------------------------------------------------

redact() { sed -E 's/e2e-only-[a-z]/<secret>/g'; }
line() { redact | tr '\n' ' ' | head -c 400; }
# ok <no> <what> <must> <got> <command ...>: holds when the command succeeds.
ok() {
    local no="$1" what="$2" must="$3" got="$4"
    shift 4
    if "$@" > /dev/null 2>&1; then
        pass "${no} ${what} | must: ${must} | got: $(line <<< "${got}")"
    else
        fail "${no} ${what} | must: ${must} | got: $(line <<< "${got}")"
    fi
}
# kage_beside <arguments of kage>: beside the server, with a limit.
kage_beside() {
    timeout 300 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T kage /usr/local/bin/kage "$@" < /dev/null
}
# k <arguments of kage>: that. Leaves RC, ${W}/so and ${W}/se.
k() {
    kage_beside "$@" > "${W}/so" 2> "${W}/se"
    RC=$?
    echo "     \$ kage $*  (exit ${RC})"
    redact < "${W}/so" | head -n 15 | sed 's/^/     > /'
    if [ "${RC}" != 0 ]; then redact < "${W}/se" | tail -n 4 | cut -c 1-400 | sed 's/^/     ! /'; fi
}
so() { redact < "${W}/so"; }
said() { tail -n 1 "${W}/se" | redact; }
nlive() { sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL"; }
row_of() { sql "SELECT provider, CASE WHEN retired_at IS NULL THEN 'live' ELSE 'retired' END FROM proxies WHERE id = '$1'"; }
persona_of() { sql "SELECT id FROM personas WHERE proxy_id = '$1' AND retired_at IS NULL"; }
exits_of() { sql "SELECT count(*) FROM site_exits WHERE proxy_id = '$1'"; }
audits() { sql "SELECT count(*) FROM audit_events WHERE action = 'proxy.retire'${1:+ AND outcome = '$1'}"; }
events() { sql "SELECT count(*) FROM health_events WHERE kind = '$1'"; }
# snapshot: every live proxy with its provider and its persona. Not the retired
# ones: the server's sweep ends their personas when it comes to it.
snapshot() {
    sql "SELECT p.id, p.provider, coalesce(q.id::text, '-')
         FROM proxies p LEFT JOIN personas q ON q.proxy_id = p.id AND q.retired_at IS NULL
         WHERE p.retired_at IS NULL ORDER BY 1, 3"
}
former() {
    call GET /v1/admin/pool '' "$(admin)"
    value '.proxies.former_provider'
}
# entry <host> <a|b|c|d>: a line of the declared list with a country.
entry() { echo "$1:3128:provider-$2:e2e-only-$2:DE"; }
PLAIN='proxy-e:3128:provider-e:e2e-only-e' # no country: a plain exit
# write_list <line ...>: those and the plain exit; in place, since the file is
# mounted alone.
write_list() {
    printf '%s\n' "$@" "${PLAIN}" | sudo tee "${LIST}" > /dev/null
}
# read_sites <tag> <level> <n ...>: each pool<n>.test is read at that level;
# leaves READ (what each answered) and ALL_OK (yes or no).
read_sites() {
    local tag="$1" level="$2" n got
    shift 2
    READ='' ALL_OK=yes
    page "{\"path\":\"/079/${tag}\",\"body\":\"<h1>Page ${tag}</h1><p>A page with a few words in it, to be read.</p>\"}" || exit 3
    for n in "$@"; do
        CALL_LIMIT=150 fetch "http://pool${n}.test:8091/079/${tag}" "${level}" '"timeout_ms":100000'
        got="$(value '(.outcome // .code // "-") + (if .reason then "/" + .reason else "" end)')"
        READ+="pool${n}=${STATUS} ${got}; "
        [ "${STATUS} ${got}" = "200 ok" ] || ALL_OK=no
    done
}
# refused_stale <no> <command words> <would go> <confirmed>: the number that was
# right once is refused, and nothing changes.
refused_stale() {
    local no="$1" typed="$2" would="$3" confirmed="$4" words before rows expected
    read -r -a words <<< "${typed}"
    before="$(snapshot)"
    rows="$(audits success)"
    k "${words[@]}"
    expected="${would} proxies would be retired, not ${confirmed}; nothing was changed"
    if [ "${would}" = 1 ]; then expected="1 proxy would be retired, not ${confirmed}; nothing was changed"; fi
    ok "${no}a" "the number ${confirmed}, gone stale, is refused" "exit not 0, '${expected}'" "exit ${RC}: $(said)" \
        eval '[ "${RC}" != 0 ] && grep -q -F "${expected}" "${W}/se"'
    ok "${no}b" "and nothing changed" "the same proxies and personas, no new proxy.retire success" \
        "live $(nlive), proxy.retire ${rows} -> $(audits success)" \
        eval '[ "$(snapshot)" = "${before}" ] && [ "$(audits success)" = "${rows}" ]'
}
shown() { grep -E '^[0-9a-f]{8}-' "${W}/so" | awk '{print $1}' | sort | tr '\n' ' '; }
ids() { printf '%s\n' "$@" | sort | tr '\n' ' '; }
printed() { sed -n 's/^.*To retire them: kage //p' "${W}/so" | tail -n 1; }
ended() { [ -z "$(persona_of "$1")" ] && [ "$(sql "SELECT retire_reason FROM personas WHERE id = '$2'")" = proxy_retired ]; }

# --- Webshare -------------------------------------------------------------

echo "==> the pool at Webshare (a stand-in): three proxies"
skip "0 the real Webshare API: the world has no way out; the stand-in of tests/qa/infra/pool answers for it"
# `up --wait` refuses a container whose check is switched off, as the stand-in's is.
cat > "${W}/check.yaml" <<'Y'
services:
  webshare:
    healthcheck:
      disable: false
      test: [CMD, node, -e, "require('node:net').connect({port: 9480, host: '127.0.0.1'}).on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 30
Y
up --overlay=/scripts/qa/infra/pool/five-proxies.yaml --overlay=/scripts/qa/infra/pool/webshare.yaml \
    "--overlay=${W}/check.yaml" || exit 3
must ready 240 3

kage_beside proxy list --reveal-username --json > "${W}/list.json" 2> "${W}/se"
# at <user name> <member>: of the pool's row with that login, as `kage proxy
# list` shows it: the address is the one Webshare listed.
at() { jq --raw-output --arg user "$1" ".proxies[] | select(.username == \$user) | $2" "${W}/list.json"; }
IPA="$(at provider-a .host)"
IPB="$(at provider-b .host)"
IPC="$(at provider-c .host)"
A="$(at provider-a .id)"
B="$(at provider-b .id)"
C="$(at provider-c .id)"
if [ -z "${A}" ] || [ -z "${B}" ] || [ -z "${C}" ]; then
    _bench "the pool at the stand-in is not the three proxies"
    exit 3
fi
PA="$(persona_of "${A}")"
PB="$(persona_of "${B}")"
PC="$(persona_of "${C}")"
[ -n "${PA}" ] && [ -n "${PB}" ] && [ -n "${PC}" ] || { _bench "not a persona on each proxy"; exit 3; }

read_sites webshare 0 1 2 3 4 5 6
ok 1 "six sites are read at level 0 on the first provider" "all ok" "${READ}" test "${ALL_OK}" = yes
note "plain exits: $(sql "SELECT site, proxy_id FROM site_exits ORDER BY site" | tr '\n' ' ')"

# --- the change -----------------------------------------------------------

echo "==> proxies.provider: static; the list names proxy A as Webshare did, a new proxy D and a plain exit E"
write_list "$(entry "${IPA}" a)" "$(entry proxy-d d)"
sudo chown 65532 "${LIST}"
sudo chmod 0400 "${LIST}"
setting "KAGE_STATIC_LIST_FILE=${LIST}"
setting KAGE__PROXIES__STATIC_LIST=
setting KAGE__PROXIES__PROVIDER=static
setting KAGE__PROXIES__SYNC_INTERVAL=20s
# The stand-in lives in kage's network namespace: stopped before kage is made anew.
svc stop webshare > /dev/null 2>&1
if ! recreate kage > /dev/null 2>&1; then
    fail "2 kage starts after proxies.provider changed | must: healthy | got: $(klog kage | redact | tail -n 5 | line)"
    finish
fi
must ready 240 4

D="$(sql "SELECT id FROM proxies WHERE host = 'proxy-d' AND retired_at IS NULL")"
PD="$(persona_of "${D}")"
ok 3 "the proxy both providers name keeps its row and goes to the new one" "static|live for the same id" "$(row_of "${A}")" \
    test "$(row_of "${A}")" = "static|live"
ok 4 "and it keeps its persona" "the same persona id, no persona retired" \
    "$(persona_of "${A}") was ${PA}; persona_retired events $(events persona_retired)" \
    eval '[ "$(persona_of "${A}")" = "${PA}" ] && [ "$(events persona_retired)" = 0 ]'
ok 5 "the event proxy_provider_changed says so, once, of that proxy" "1 event, subject ${A}" \
    "$(sql "SELECT count(*), min(subject_id::text) FROM health_events WHERE kind = 'proxy_provider_changed'")" \
    test "$(sql "SELECT count(*), min(subject_id::text) FROM health_events WHERE kind = 'proxy_provider_changed'")" = "1|${A}"
ok 6 "the new proxy is adopted and gets a persona" "one static live row with a persona" "${D:-none}: persona ${PD:-none}" \
    eval '[ -n "${D}" ] && [ -n "${PD}" ] && [ "$(row_of "${D}")" = "static|live" ]'
E="$(sql "SELECT id FROM proxies WHERE host = 'proxy-e' AND retired_at IS NULL")"
ok 6b "the entry without a country is adopted as a plain exit" "one static live row, no persona" \
    "${E:-none}: persona $(persona_of "${E:-${A}}")" eval '[ -n "${E}" ] && [ -z "$(persona_of "${E}")" ] && [ "$(row_of "${E}")" = "static|live" ]'
ok 7 "the former provider's other proxies stay, with their personas" "B and C: webshare|live, the same personas" \
    "B $(row_of "${B}") $(persona_of "${B}"); C $(row_of "${C}") $(persona_of "${C}")" \
    eval '[ "$(row_of "${B}") $(row_of "${C}")" = "webshare|live webshare|live" ] && [ "$(persona_of "${B}") $(persona_of "${C}")" = "${PB} ${PC}" ]'
k proxy list
ok 8 "kage proxy list says how many are a former provider's" "2 of a provider that is no longer configured" \
    "$(grep -m 1 ' live, ' "${W}/so")" grep -q -F '2 of a provider that is no longer configured' "${W}/so"
many="$(former)"
ok 9 "GET /v1/admin/pool says the same" "former_provider 2" "former_provider ${many}" test "${many}" = 2
warned="$(klog kage | grep -F 'pool has proxies of a provider that is no longer configured' | head -n 1)"
ok 10 "the log at start says it, with the number" "one line with proxies 2" "${warned:-no such line}" \
    eval 'sed "s/\x1b\[[0-9;]*m//g" <<< "${warned}" | grep -q -E "proxies[^0-9]{0,12}2([^0-9]|$)"'
note "75 s: more than three syncs of the new provider"
sleep 75
ok 11 "nothing retires the former ones by itself" "5 live proxies, no proxy_retired event" \
    "live $(nlive), proxy_retired $(events proxy_retired)" eval '[ "$(nlive)" = 5 ] && [ "$(events proxy_retired)" = 0 ]'
read_sites static 0 1 2 3 4 5 6
ok 12 "the sites are still read at level 0" "all ok" "${READ}" test "${ALL_OK}" = yes
ok 12b "they take the pool's own plain exit now" "E is the plain exit of the 6 sites or more" "$(exits_of "${E}")" \
    test "$(exits_of "${E}")" -ge 6

# --- retiring what no list names ------------------------------------------

echo "==> kage proxy retire, as the runbook types it"
BLOCK="$(block docs/runbooks/proxies.md 'kage proxy retire')" || { _bench "the runbook has no block of kage proxy retire"; exit 3; }
kage() { k "$@"; }
before="$(snapshot)"
rows="$(audits)"
exits_b="$(exits_of "${B}")"
exits_c="$(exits_of "${C}")"
eval "${BLOCK}"
FIRST="$(printed)"
ok 13 "it shows the former provider's two, and no other" "B and C, former provider, exit 0" "exit ${RC}: $(so)" \
    eval '[ "${RC}" = 0 ] && [ "$(shown)" = "$(ids "${B}" "${C}")" ] && [ "$(grep -c "former provider" "${W}/so")" = 2 ]'
ok 14 "its last line is the command that retires them" "proxy retire --confirm 2" "${FIRST:-none}" \
    test "${FIRST}" = "proxy retire --confirm 2"
ok 15 "it changes nothing" "the same proxies and personas, no proxy.retire" "proxy.retire ${rows} -> $(audits)" \
    eval '[ "$(snapshot)" = "${before}" ] && [ "$(audits)" = "${rows}" ]'
k proxy retire --json
got="$(jq -r '.proxies | map(.id + " " + (.persona // "-") + " " + (.plain_exit_of | tostring)) | sort | join("; ")' "${W}/so")"
wanted="$(printf '%s\n' "${B} ${PB} ${exits_b}" "${C} ${PC} ${exits_c}" | sort | paste -s -d ';' | sed 's/;/; /')"
ok 16 "with each persona and the number of sites whose plain exit it is" "${wanted}" "${got}" test "${got}" = "${wanted}"
k proxy retire "${A}" --confirm 1
ok 17 "the proxy that was carried over is listed, so it is refused by id" "exit not 0, the list names" "exit ${RC}: $(said)" \
    eval '[ "${RC}" != 0 ] && grep -q -F "the list names" "${W}/se" && [ "$(snapshot)" = "${before}" ]'

echo "==> the number shown is 2; D leaves the list, and 3 would go"
write_list "$(entry "${IPA}" a)"
if [ "$(row_of "${D}")" != "static|live" ]; then
    not_met "18 D is still live when the old number is typed"
else
    refused_stale 18 "${FIRST:-proxy retire --confirm 2}" 3 2
    k proxy retire
    SECOND="$(printed)"
    ok 19 "shown again, D is among them as not listed" "B, C, D; --confirm 3" "$(so)" \
        eval '[ "$(shown)" = "$(ids "${B}" "${C}" "${D}")" ] && grep -q "^${D} .*not listed" "${W}/so" && [ "${SECOND}" = "proxy retire --confirm 3" ]'
    echo "==> D is put back, and 2 would go: the 3 is old now"
    write_list "$(entry "${IPA}" a)" "$(entry proxy-d d)"
    refused_stale 20 "${SECOND:-proxy retire --confirm 3}" 2 3
    # At 20 s and three missing syncs the server retires D about 40 s after it
    # left the list.
    if [ "$(row_of "${D}")" != "static|live" ]; then
        not_met "18-20 D stayed live while it was off the list (what failed there is the try's timing)"
    fi
fi
write_list "$(entry "${IPA}" a)" "$(entry proxy-d d)"

echo "==> one by its id"
before_a="$(persona_of "${A}")"
before_d="$(persona_of "${D}")"
k proxy retire "${B}" --confirm 1
ok 21 "retire <id> --confirm 1 retires exactly that one and says which went" "B shown, '1 proxy retired', exit 0" \
    "exit ${RC}: $(so)" eval '[ "${RC}" = 0 ] && [ "$(shown)" = "$(ids "${B}")" ] && grep -q -F "1 proxy retired" "${W}/so"'
ok 22 "the others are untouched" "B retired; A, C, D, E live, the personas as before" \
    "B $(row_of "${B}"), C $(row_of "${C}"), live $(nlive)" \
    eval '[ "$(row_of "${B}")" = "webshare|retired" ] && [ "$(nlive)" = 4 ] && [ "$(persona_of "${A}")" = "${before_a}" ] && [ "$(persona_of "${C}")" = "${PC}" ] && [ "$(persona_of "${D}")" = "${before_d}" ]'
read_sites one-gone 0 1 2 3 4 5 6
ok 23 "right after it every site is read at level 0" "all ok" "${READ}" \
    test "${ALL_OK}" = yes
read_sites one-gone-browser 2 7
ok 24 "and a browser reads a page" "ok" "${READ}" test "${ALL_OK}" = yes
refused_stale 25 "${FIRST:-proxy retire --confirm 2}" 1 2

echo "==> the rest"
k proxy retire
THIRD="$(printed)"
ok 26 "only C is left to retire" "C; --confirm 1" "$(so)" \
    eval '[ "$(shown)" = "$(ids "${C}")" ] && [ "${THIRD}" = "proxy retire --confirm 1" ]'
read -r -a words <<< "${THIRD:-proxy retire --confirm 1}"
k "${words[@]}"
ok 27 "the printed command retires it" "exit 0, C retired" "exit ${RC}, $(row_of "${C}")" \
    eval '[ "${RC}" = 0 ] && [ "$(row_of "${C}")" = "webshare|retired" ]'
ok 28 "each run that retired is an audit event" "2 proxy.retire with outcome success" "$(audits success)" \
    test "$(audits success)" = 2
until_true 180 "the running server ends the personas of B and C" eval 'ended "${B}" "${PB}" && ended "${C}" "${PC}"'
ok 29 "their personas ended with them" "both retired, proxy_retired" \
    "$(sql "SELECT state, retire_reason FROM personas WHERE id IN ('${PB}', '${PC}')" | tr '\n' ' ')" \
    eval 'ended "${B}" "${PB}" && ended "${C}" "${PC}"'
many="$(former)"
ok 30 "no proxy is a former provider's now" "former_provider 0" "${many}" test "${many}" = 0
k proxy retire
ok 31 "retire has nothing left" "nothing to retire" "$(so)" grep -q -F 'nothing to retire' "${W}/so"
read_sites all-gone 0 1 2 3 4 5 6
ok 32 "and the sites are read" "all ok" "${READ}" test "${ALL_OK}" = yes
k proxy list --sync
ok 33 "a sync brings nothing back" "0 added, 3 live" "$(grep -m 1 '^synced' "${W}/so"), live $(nlive)" \
    eval '[ "${RC}" = 0 ] && grep -q "^synced: 3 listed, 0 added" "${W}/so" && [ "$(nlive)" = 3 ]'
recreate kage > /dev/null 2>&1 || { fail "34 kage starts again | must: healthy | got: $(klog kage | redact | tail -n 5 | line)"; finish; }
must ready 240 2
note "25 s: the first sync and pass of the restarted server"
sleep 25
ok 35 "a restarted server neither brings them back nor warns of them" "3 live, no warning of a former provider" \
    "live $(nlive), warnings $(klog kage | grep -c -F 'pool has proxies of a provider that is no longer configured')" \
    eval '[ "$(nlive)" = 3 ] && ! klog kage | grep -q -F "pool has proxies of a provider that is no longer configured"'

# --- and back -------------------------------------------------------------

echo "==> proxies.provider: webshare again (it lists A, B and C)"
PA_now="$(persona_of "${A}")"
setting KAGE__PROXIES__PROVIDER=webshare
if ! recreate kage > /dev/null 2>&1 || ! recreate webshare > /dev/null 2>&1; then
    _bench "kage and the stand-in did not come up again"
    exit 3
fi
must ready 300 4
B2="$(sql "SELECT id FROM proxies WHERE host = '${IPB}' AND retired_at IS NULL")"
C2="$(sql "SELECT id FROM proxies WHERE host = '${IPC}' AND retired_at IS NULL")"
ok 36 "A goes over again with its persona" "webshare|live, persona ${PA_now}" "$(row_of "${A}") $(persona_of "${A}")" \
    eval '[ "$(row_of "${A}")" = "webshare|live" ] && [ "$(persona_of "${A}")" = "${PA_now}" ] && [ "${PA_now}" = "${PA}" ]'
ok 37 "an address that comes back later gets a new persona" "new rows and personas for B's and C's addresses" \
    "B ${B2:-none} $(persona_of "${B2:-${B}}"); C ${C2:-none} $(persona_of "${C2:-${C}}")" \
    eval '[ -n "${B2}" ] && [ -n "${C2}" ] && [ "${B2}" != "${B}" ] && [ "${C2}" != "${C}" ] && [ -n "$(persona_of "${B2}")" ] && [ -n "$(persona_of "${C2}")" ] && [ "$(persona_of "${B2}")" != "${PB}" ] && [ "$(persona_of "${C2}")" != "${PC}" ]'
many="$(former)"
ok 38 "D and E are the former provider's now, and stay" "former_provider 2, both static|live, D with persona ${PD}" \
    "former_provider ${many}, D $(row_of "${D}") $(persona_of "${D}"), E $(row_of "${E}")" \
    eval '[ "${many}" = 2 ] && [ "$(row_of "${D}") $(row_of "${E}")" = "static|live static|live" ] && [ "$(persona_of "${D}")" = "${PD}" ]'
read_sites former-exit 0 1 2 3 4 5 6
exits_e="$(exits_of "${E}")"
ok 38b "a former provider's plain exit stays in use" "all ok, E still the plain exit of its 6 sites or more" "${READ} E: ${exits_e}" \
    eval '[ "${ALL_OK}" = yes ] && [ "${exits_e}" -ge 6 ]'
refused_stale 39 "${THIRD:-proxy retire --confirm 1}" 2 1
k proxy retire
FOURTH="$(printed)"
ok 40 "retire shows D and E, E with its sites" "D, E; E the plain exit of ${exits_e}; --confirm 2" "$(so)" \
    eval '[ "$(shown)" = "$(ids "${D}" "${E}")" ] && grep -q -E "^${E} .* ${exits_e} *$" "${W}/so" && [ "${FOURTH}" = "proxy retire --confirm 2" ]'
read -r -a words <<< "${FOURTH:-proxy retire --confirm 2}"
k "${words[@]}"
ok 41 "and retires them" "exit 0, 3 live" "exit ${RC}, live $(nlive)" eval '[ "${RC}" = 0 ] && [ "$(nlive)" = 3 ]'
read_sites exit-gone 0 1 2 3 4 5 6
ok 42 "right after it the sites whose plain exit went are read" "all ok (Webshare has no plain exit: the scout's)" "${READ}" \
    test "${ALL_OK}" = yes
until_true 180 "the server ends the persona of D" ended "${D}" "${PD}"
ok 43 "D's persona ended with it" "retired, proxy_retired" \
    "$(sql "SELECT state, retire_reason FROM personas WHERE id = '${PD}'")" ended "${D}" "${PD}"
# 42 failing alone: until the sweep; 42 and this one: for good.
read_sites back 0 1 2 3 4 5 6
ok 43b "and after that sweep the sites are read" "all ok" "${READ}" test "${ALL_OK}" = yes
klog kage > "${W}/klog"
ok 44 "no proxy password in the server's log" "none" "$(grep -c -E 'e2e-only-[a-z]' "${W}/klog") lines" \
    eval '[ -s "${W}/klog" ] && ! grep -q -E "e2e-only-[a-z]" "${W}/klog"'
finish
