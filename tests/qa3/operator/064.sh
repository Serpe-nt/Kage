#!/usr/bin/env bash
# try: every `kage proxy` command and flag beside the running server, and what the server does then
# limit: 40m
#
# Kind S. Two worlds, one after the other: `w` with the bench's declared list of
# three proxies, `ws` with the fake Webshare of tests/qa/infra/pool (so that a
# replacement really replaces).
#
# Where this differs from what an operator does:
#   - `kage ...` is `docker compose exec -T kage /usr/local/bin/kage ...`;
#   - a leak is made by giving ONE `kage proxy health` another
#     proxies.health.host_ip_url (`exec -e`), a page of the world that answers
#     with the proxy's own exit address. The server keeps its setting;
#   - the fake Webshare gets a third proxy in reserve (proxy-a again);
#   - the browsers' patience is raised, so that no persona leaves the slow page
#     of its own accord while the commands run.
# Shown by tests already and left out (crates/kage/tests/proxy_cli.rs,
# crates/kage-proxy/tests/health.rs, tests/e2e/declared.sh, direct.sh): the
# refusal of `health` under direct, a host row refused by `retire`, a proxy
# without a login, former providers, `list --sync` of a shortened list, a used-up
# budget, what a probe presents to the echo (F488), a dead proxy in `health`,
# no backoff cycle from a look (F129), an audit event that cannot be written.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
trap 'rm -rf "${W}"' EXIT
trap 'exit 143' TERM INT

# --- helpers --------------------------------------------------------------

redact() { sed -E 's/e2e-only-[a-z]/<secret>/g'; }
line() { redact | tr '\n' ' ' | head -c 300; }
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
# k [-e VAR=value ...] <arguments of kage>: beside the server. Leaves RC, and
# stdout and stderr in ${W}/so and ${W}/se. Shows what was typed and printed.
k() {
    local env=()
    while [ "${1:-}" = -e ]; do env+=(-e "$2"); shift 2; done
    timeout 420 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T "${env[@]}" kage /usr/local/bin/kage "$@" \
        < /dev/null > "${W}/so" 2> "${W}/se"
    RC=$?
    echo "     \$ kage $*  (exit ${RC})"
    redact < "${W}/so" | head -n 25 | sed 's/^/     > /'
    if [ "${RC}" != 0 ]; then redact < "${W}/se" | tail -n 4 | cut -c 1-400 | sed 's/^/     ! /'; fi
}
so() { redact < "${W}/so"; }
both() { cat "${W}/so" "${W}/se" | redact; }
j() { jq --raw-output "$1" "${W}/so" 2> /dev/null; }
has() { grep --quiet --fixed-strings -e "$1" "${W}/so"; }
says() { cat "${W}/so" "${W}/se" | grep --quiet --fixed-strings -e "$1"; }
one_doc() { jq --exit-status --slurp 'length == 1 and (.[0] | type == "object")' "${W}/so"; }
jt() { jq --exit-status "$1" "${W}/so"; }
is() { [ "$1" = "$2" ]; }
rc_has() { [ "${RC}" = "$1" ] && says "$2"; }
refused() { [ "${RC}" != 0 ] && says "$1"; }
audits() { sql "SELECT count(*) FROM audit_events WHERE actor = 'cli' AND action = '$1'${2:+ AND outcome = '$2'}"; }
no_password() { ! grep --quiet -E 'e2e-only-[a-z]' "$@"; }
NOBODY=0199c2f0-0000-7000-8000-000000000001

up KAGE__BROWSER__PATIENCE__MIN=100s KAGE__BROWSER__PATIENCE__MEDIAN=110s \
    KAGE__BROWSER__PATIENCE__P95=120s KAGE__BROWSER__PATIENCE__MAX=4m || exit 3
must ready 240 3

echo "==> the flags"
for pair in 'list --state --all --sync --reveal-username --json' 'health --id --no-sync --json' \
    'replace --no-wait --wait-timeout --json' 'retire --confirm --json' 'egress --clear --json'; do
    read -r -a words <<< "${pair}"
    k proxy "${words[0]}" --help
    missing=''
    for flag in "${words[@]:1}"; do has "${flag}" || missing+="${flag} "; done
    ok 1 "proxy ${words[0]} --help names its flags" "exit 0, ${words[*]:1}" "exit ${RC}, missing: ${missing:-none}" is "${RC}-${missing}" "0-"
done

echo "==> list"
k proxy list
PROVIDER_LINE='provider: static (lists only; replacement, replaced_log, account and stats unsupported)'
ok 2 "list: a table of three proxies" "exit 0, header, three rows" "exit ${RC}, $(grep -c -E '^[0-9a-f]{8}-' "${W}/so") rows" \
    is "${RC} $(grep -c -E '^[0-9a-f]{8}-' "${W}/so") $(head -n 1 "${W}/so" | cut -c 1-2)" "0 3 ID"
ok 3 "list ends with the provider line" "${PROVIDER_LINE}" "$(tail -n 1 "${W}/so")" is "$(tail -n 1 "${W}/so")" "${PROVIDER_LINE}"
ok 4 "list of a declared list has no account line" "no 'provider plan'" "$(grep -c 'provider plan' "${W}/so") such lines" \
    is "$(grep -c 'provider plan' "${W}/so")" 0
ok 5 "list shows no credential" "no user name, no password" "$(grep -c 'provider-[abc]' "${W}/so") lines with a user name" \
    is "$(cat "${W}/so" "${W}/se" | grep -c -E 'provider-[abc]|e2e-only')" 0

k proxy list --json
ok 6 "list --json is one document on stdout" "exit 0, one JSON document" "exit ${RC}" one_doc
ok 7 "list --json rows have the fields of the changelog" "locale, timezone, declared, carries_persona, plain_exit" \
    "$(j '.proxies[0] | keys | join(",")')" \
    jt '(.proxies | length) == 3 and all(.proxies[]; has("locale") and has("timezone") and has("declared") and has("carries_persona") and has("plain_exit"))'
ok 8 "list --json: static, no account, no sync, no user name" "kind static, account null, sync null, no username key" \
    "$(j '[.provider.kind, .account, .sync, ([.proxies[] | has("username")] | any)] | tostring')" \
    jt '.provider.kind == "static" and .account == null and .sync == null and ([.proxies[] | has("username") or has("password")] | any | not)'
A="$(j '.proxies[] | select(.host == "proxy-a") | .id')"
B="$(j '.proxies[] | select(.host == "proxy-b") | .id')"
C="$(j '.proxies[] | select(.host == "proxy-c") | .id')"
[ -n "${A}" ] && [ -n "${B}" ] && [ -n "${C}" ] || { _bench "the three proxies have no ids"; exit 3; }

before="$(audits proxy.reveal_username)"
k proxy list --reveal-username
ok 9 "list --reveal-username shows the user names" "USERNAME column, provider-a, exit 0" "exit ${RC}; $(head -n 1 "${W}/so")" \
    eval '[ "${RC}" = 0 ] && has USERNAME && has provider-a'
ok 10 "list --reveal-username shows no password" "none" "stdout and stderr searched" no_password "${W}/so" "${W}/se"
k proxy list --reveal-username --json
ok 11 "list --reveal-username --json" "usernames provider-a, -b, -c, no password key" "$(j '[.proxies[].username] | sort | join(",")')" \
    jt '([.proxies[].username] | sort) == ["provider-a","provider-b","provider-c"] and ([.proxies[] | has("password")] | any | not)'
ok 12 "each reveal is an audit event" "two more proxy.reveal_username" "${before} -> $(audits proxy.reveal_username)" \
    is "$(($(audits proxy.reveal_username) - before))" 2

for state in 'healthy 3' 'backoff 0' 'retired 0'; do
    read -r name wanted <<< "${state}"
    k proxy list --state "${name}" --json
    ok 13 "list --state ${name}" "exit 0, ${wanted} proxies" "exit ${RC}, $(j '.proxies | length')" is "${RC} $(j '.proxies | length')" "0 ${wanted}"
done
k proxy list --all --json
ok 14 "list --all" "exit 0, 3 proxies" "exit ${RC}, $(j '.proxies | length')" is "${RC} $(j '.proxies | length')" "0 3"
k proxy list --state zombie
ok 15 "list --state of no state is refused" "exit not 0, says which value" "exit ${RC}" refused zombie

before="$(audits proxy.sync)"
k proxy list --sync
ok 16 "list --sync says what the sync did" "synced: 3 listed, 0 added, 0 updated, 0 retired" "$(grep '^synced' "${W}/so")" \
    eval '[ "${RC}" = 0 ] && has "synced: 3 listed, 0 added, 0 updated, 0 retired"'
k proxy list --sync --json
ok 17 "list --sync --json has the sync object" "listed 3, gone 0, retired 0" "$(j '.sync | tostring')" \
    jt '.sync.listed == 3 and .sync.gone == 0 and .sync.retired == 0'
ok 18 "each sync by hand is an audit event" "two more proxy.sync" "${before} -> $(audits proxy.sync)" is "$(($(audits proxy.sync) - before))" 2

echo "==> health"
before="$(audits proxy.health)"
k proxy health
ok 19 "health: the columns" "RESULT LATENCY TUNNEL TLS EXIT IP COUNTRY STATE, exit 0" "exit ${RC}; $(head -n 1 "${W}/so")" \
    eval '[ "${RC}" = 0 ] && head -n 1 "${W}/so" | grep -E "RESULT +LATENCY +TUNNEL +TLS +EXIT IP +COUNTRY +STATE"'
ok 20 "health ends with the counts, the pool and the provider" "3 checked: 3 live, 0 dead; pool: 3 live, 3 usable; ${PROVIDER_LINE}" \
    "$(tail -n 4 "${W}/so")" \
    eval 'grep -x "3 checked: 3 live, 0 dead" "${W}/so" && grep "^pool: 3 live, 3 usable" "${W}/so" && grep -x -F "${PROVIDER_LINE}" "${W}/so"'
k proxy health --json
ok 21 "health --json is one document" "one JSON document, exit 0" "exit ${RC}" eval '[ "${RC}" = 0 ] && one_doc'
ok 22 "health --json: the results" "live 3, dead 0; each ok, probed_as, exit address" \
    "$(j '[.live, .dead, [.results[] | [.verdict, .probed_as]]] | tostring')" \
    jt '.live == 3 and .dead == 0 and (.results | length) == 3 and all(.results[]; .verdict == "ok" and (.probed_as == "persona" or .probed_as == "profile") and .last_health.exit_ip != null)'
k proxy health --id "${A}" --json
A_IP="$(j '.results[0].last_health.exit_ip')"
ok 23 "health --id probes that one" "one result, proxy A, exit 0" "exit ${RC}, $(j '.results | length') results" \
    is "${RC} $(j '[.results[].id] | join(",")')" "0 ${A}"
k proxy health --id "${A}" --id "${B}" --json
ok 24 "health --id twice" "two results" "$(j '.results | length')" is "${RC} $(j '.results | length')" "0 2"
k proxy health --no-sync
ok 25 "health --no-sync" "3 checked, exit 0" "exit ${RC}" eval '[ "${RC}" = 0 ] && has "3 checked: 3 live, 0 dead"'
k proxy health --id "${NOBODY}"
ok 26 "health --id of no proxy" "exit not 0, there is no proxy" "exit ${RC}" refused "there is no proxy"
k proxy health --id seven
ok 27 "health --id of no id" "exit not 0" "exit ${RC}" eval '[ "${RC}" != 0 ]'
ok 28 "a probe by hand is an audit event" "more proxy.health rows than before" "${before} -> $(audits proxy.health)" \
    eval '[ "$(audits proxy.health)" -gt "${before}" ]'

echo "==> egress, with nothing on record"
k proxy egress
ok 29 "egress on a clean pool" "egress: safe, exit 0" "$(so)" eval '[ "${RC}" = 0 ] && has "egress: safe, no leak is on record"'
k proxy egress --json
ok 30 "egress --json on a clean pool" "egress_unsafe false, nothing leaking or cleared" "$(j 'tostring')" \
    jt '.egress_unsafe == false and .leaking == [] and .cleared == []'
before="$(audits proxy.egress_clear)"
k proxy egress --clear
ok 31 "egress --clear with nothing to clear" "exit 0, one audit event" "exit ${RC}, audit ${before} -> $(audits proxy.egress_clear)" \
    is "${RC} $(($(audits proxy.egress_clear) - before))" "0 1"

echo "==> replace and retire on a declared list"
before="$(audits proxy.replace denied)"
k proxy replace "${A}"
ok 32 "replace on a declared list" "exit not 0, the provider does not offer replacement" "exit ${RC}: $(so)" \
    refused "refused: the provider does not offer replacement"
ok 33 "and says on stderr that nothing was replaced" "the proxy was not replaced" "$(tail -n 1 "${W}/se")" says "the proxy was not replaced"
k proxy replace "${A}" --json
ok 34 "replace --json of a refusal" "one document, requested false, exit not 0" "exit ${RC}: $(j '[.requested, .finished, .message] | tostring')" \
    eval '[ "${RC}" != 0 ] && one_doc && jt ".requested == false and .finished == false"'
k proxy replace "${A}" --no-wait
ok 35 "replace --no-wait of a refusal" "exit not 0, refused" "exit ${RC}" refused "does not offer replacement"
k proxy replace "${NOBODY}"
ok 36 "replace of no proxy" "exit not 0, there is no proxy" "exit ${RC}" refused "there is no proxy"
ok 37 "each refused replacement is an audit event" "three more proxy.replace denied" "${before} -> $(audits proxy.replace denied)" \
    is "$(($(audits proxy.replace denied) - before))" 3
k proxy retire
ok 38 "retire with every proxy listed" "nothing to retire, exit 0" "exit ${RC}: $(so)" eval '[ "${RC}" = 0 ] && has "nothing to retire"'
k proxy retire --json
ok 39 "retire --json with every proxy listed" "proxies [], retired null" "$(j 'tostring')" jt '.proxies == [] and .retired == null'
k proxy retire "${A}"
ok 40 "retire refuses a listed proxy" "exit not 0, the list names" "exit ${RC}: $(tail -n 1 "${W}/se")" refused "the list names"
k proxy retire --confirm 3
ok 41 "retire --confirm with another number" "exit not 0, nothing was changed" "exit ${RC}: $(tail -n 1 "${W}/se")" refused "nothing was changed"

echo "==> the commands while pages are under way"
for one in a b c; do
    page "{\"path\":\"/slow-${one}\",\"body\":\"<h1>Slow ${one}</h1><p>A page with some words, late.</p>\",\"delay_ms\":45000}" || exit 3
done
slow() { # slow <letter> <level>
    fetch "http://page-$1.test:8091/slow-$1" "$2" '"timeout_ms":150000,"max_retries":0'
    printf '%s\n' "${STATUS}" > "${W}/status-$1"
    printf '%s' "${BODY}" > "${W}/answer-$1"
}
slow a 2 &
slow b 3 &
slow c 0 &
all_asked() { local log; log="$(pages_seen)"; [ "$(asked /slow-a "${log}")" -ge 1 ] && [ "$(asked /slow-b "${log}")" -ge 1 ] && [ "$(asked /slow-c "${log}")" -ge 1 ]; }
until_true 120 "the three pages are under way (levels 2, 3, 0)" all_asked
under="${HELD}"
codes=''
started="${SECONDS}"
for command in 'health' 'health --json' 'health --no-sync' 'list --sync' 'egress --clear' 'retire'; do
    read -r -a words <<< "${command}"
    k proxy "${words[@]}"
    codes+="${RC} "
done
answered="$(find "${W}" -name 'status-*' | wc -l)"
note "six commands took $((SECONDS - started)) s; pages answered meanwhile: ${answered}"
ok 42 "the commands beside pages under way end well" "six times exit 0" "${codes}" is "${codes}" "0 0 0 0 0 0 "
if [ "${under}" != true ] || [ "${answered}" != 0 ]; then not_met "the pages were still under way when the commands ended"; fi
wait
n=43
for one in a b c; do
    got="HTTP $(cat "${W}/status-${one}" 2> /dev/null), outcome $(jq -r '.outcome // "-"' "${W}/answer-${one}" 2> /dev/null), site asked $(asked "/slow-${one}") times"
    ok "${n}" "health disturbs no page under way (page ${one})" "HTTP 200, outcome ok, site asked once" "${got}" \
        is "${got}" "HTTP 200, outcome ok, site asked 1 times"
    if [ "${got}" != "HTTP 200, outcome ok, site asked 1 times" ]; then note "$(head -c 500 "${W}/answer-${one}" | redact)"; fi
    n=$((n + 1))
done
k proxy list --json
ok 46 "and the pool is as before" "three healthy proxies" "$(j '[.proxies[].state] | join(",")')" jt '[.proxies[].state] == ["healthy","healthy","healthy"]'

echo "==> a leak found by hand, as the running server sees it"
page "{\"path\":\"/hostip\",\"body\":\"${A_IP}\",\"headers\":{\"content-type\":\"text/plain\"}}" || exit 3
page '{"path":"/after","body":"<h1>After</h1><p>A page with some words.</p>"}' || exit 3
LEAK=KAGE__PROXIES__HEALTH__HOST_IP_URL=http://qa.kage.test:8091/hostip
read_after() { CALL_LIMIT=150 fetch 'http://page-d.test:8091/after' 2 '"timeout_ms":100000'; }
k -e "${LEAK}" proxy health --id "${A}"
ok 47 "health finds the leak" "LEAK, backoff, egress: UNSAFE, exit 0" "exit ${RC}: $(so)" \
    eval '[ "${RC}" = 0 ] && has LEAK && has backoff && has "egress: UNSAFE"'
cp "${W}/se" "${W}/se-leak"
asked_before="$(asked /after)"
read_after
ok 48 "while the flag is set the server fetches nothing" "provider_error, reason egress_unsafe, the site not asked" \
    "HTTP ${STATUS} $(head -c 200 <<< "${BODY}"); site asked $(($(asked /after) - asked_before)) times" \
    eval 'jq -e "([.. | .reason? // empty] | index(\"egress_unsafe\")) != null" <<< "${BODY}" && [ "$(asked /after)" = "${asked_before}" ]'
k proxy egress
ok 49 "egress shows the leak" "leak on record: proxy A, egress: UNSAFE, exit 0" "exit ${RC}: $(so)" \
    eval '[ "${RC}" = 0 ] && has "leak on record: proxy ${A}" && has "egress: UNSAFE"'
k proxy egress --json
ok 50 "egress --json shows the leak" "egress_unsafe true, leaking [A]" "$(j 'tostring')" \
    jt ".egress_unsafe == true and .leaking == [\"${A}\"] and .cleared == []"
k proxy egress --clear --json
ok 51 "egress --clear clears it" "egress_unsafe false, cleared [A]" "$(j 'tostring')" jt ".egress_unsafe == false and .cleared == [\"${A}\"]"
read_after
ok 52 "after the clear the server fetches again" "outcome ok" "HTTP ${STATUS} $(head -c 200 <<< "${BODY}")" \
    eval 'jq -e ".outcome == \"ok\"" <<< "${BODY}"'
k -e "${LEAK}" proxy health --id "${A}"
ok 53 "a second leak" "egress: UNSAFE" "$(so)" has "egress: UNSAFE"
k proxy health --id "${A}" --json
ok 54 "a probe by hand that passes ends the backoff" "verdict ok, state healthy" "$(j '.results[0] | [.verdict, .state] | tostring')" \
    jt '.results[0].verdict == "ok" and .results[0].state == "healthy"'
k proxy egress --json
ok 55 "and clears the flag (runbook, A leak)" "egress_unsafe false" "$(j 'tostring')" jt '.egress_unsafe == false'
read_after
ok 56 "and the server fetches" "outcome ok" "HTTP ${STATUS} $(head -c 200 <<< "${BODY}")" eval 'jq -e ".outcome == \"ok\"" <<< "${BODY}"'
ok 57 "the log of the leak does not give the proxy's address (runbook, Alerts)" "no ${A_IP} in the command's stderr" \
    "$(grep -c -F "${A_IP}" "${W}/se-leak") lines with it" eval '[ -n "${A_IP}" ] && ! grep -q -F "${A_IP}" "${W}/se-leak"'

echo "==> retire, beside a server whose list lost a proxy"
setting "KAGE__PROXIES__STATIC_LIST=proxy-a:3128:provider-a:e2e-only-a:DE
proxy-b:3128:provider-b:e2e-only-b:DE
"
recreate kage > /dev/null 2>&1 || { _bench "kage did not come up with the shorter list"; exit 3; }
must ready 240 2
k proxy retire
ok 58 "retire shows the proxy no list names" "proxy C, not listed, exit 0" "exit ${RC}: $(so)" \
    eval '[ "${RC}" = 0 ] && grep "^${C} .*not listed" "${W}/so"'
command="$(sed -n 's/^.*To retire them: kage //p' "${W}/so" | tail -n 1)"
ok 59 "its last line is the command that retires it" "... kage proxy retire --confirm 1" "$(tail -n 1 "${W}/so")" \
    is "${command}" "proxy retire --confirm 1"
k proxy retire --json
ok 60 "retire --json without --confirm" "one proxy, its persona, retired null" "$(j 'tostring')" \
    jt ".retired == null and (.proxies | length) == 1 and .proxies[0].id == \"${C}\" and .proxies[0].why == \"not_listed\" and .proxies[0].persona != null and (.proxies[0].plain_exit_of | type) == \"number\""
k proxy retire --confirm 2
ok 61 "retire --confirm 2 when one would go" "exit not 0, nothing was changed" "exit ${RC}: $(tail -n 1 "${W}/se")" refused "nothing was changed"
k proxy retire "${A}" --confirm 1
ok 62 "retire of a listed id" "exit not 0, the list names" "exit ${RC}" refused "the list names"
k proxy retire "${NOBODY}"
ok 63 "retire of no proxy" "exit not 0, there is no proxy" "exit ${RC}" refused "there is no proxy"
k proxy list --json
ok 64 "nothing changed so far" "three live proxies" "$(j '.proxies | length')" is "$(j '.proxies | length')" 3
before="$(audits proxy.retire)"
# The command the table printed, as it stands, with --json.
read -r -a words <<< "${command:-proxy retire ${C} --confirm 1}"
k "${words[@]}" --json
ok 65 "the printed command retires it" "retired [C], exit 0" "exit ${RC}: $(j '.retired | tostring')" \
    eval '[ "${RC}" = 0 ] && jt ".retired == [\"${C}\"]"'
ok 66 "it is an audit event" "one more proxy.retire" "${before} -> $(audits proxy.retire)" is "$(($(audits proxy.retire) - before))" 1
k proxy list --state retired --json
ok 67 "list --state retired shows it" "C, with retired_at" "$(j '[.proxies[] | [.id, .retired_at]] | tostring')" \
    jt "(.proxies | length) == 1 and .proxies[0].id == \"${C}\" and .proxies[0].retired_at != null"
persona_gone() { [ "$(sql "SELECT count(*) FROM personas WHERE proxy_id = '${C}' AND state <> 'retired'")" = 0 ]; }
for _ in $(seq 1 90); do persona_gone && break; sleep 2; done
ok "65b" "a running server ends the persona of a retired proxy" "within 180 s, no persona of C that is not retired" \
    "$(sql "SELECT state FROM personas WHERE proxy_id = '${C}'")" persona_gone
k proxy retire "${C}"
ok 68 "retire of a retired proxy" "exit not 0, retired already" "exit ${RC}" refused "is retired already"
k proxy health
ok 69 "health after it" "2 checked: 2 live, 0 dead" "exit ${RC}: $(grep checked "${W}/so")" has "2 checked: 2 live, 0 dead"
k proxy health --id "${C}"
ok 70 "health --id of a retired proxy says why it is not probed (the admin probe: 409 not_probed)" \
    "names the proxy or the reason" "exit ${RC}: $(so)" eval 'says "is retired" || says "not probed" || has "${C}"'
read_after
ok 71 "the server goes on" "outcome ok" "HTTP ${STATUS} $(head -c 200 <<< "${BODY}")" eval 'jq -e ".outcome == \"ok\"" <<< "${BODY}"'
klog kage > "${W}/klog"
ok 72 "no proxy password in the server's log" "none" "$(grep -c -E 'e2e-only-[a-z]' "${W}/klog") lines" \
    eval '[ -s "${W}/klog" ] && no_password "${W}/klog"'

echo "==> replace, at the fake Webshare"
stack down "${WORLD}" > /dev/null 2>&1
WORLD=ws
cat > "${W}/reserve.yaml" <<'Y'
services:
  webshare:
    healthcheck:
      disable: false
      test: [CMD, node, -e, "require('node:net').connect({port: 9480, host: '127.0.0.1'}).on('connect', () => process.exit(0)).on('error', () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 30
    command: [/pool/webshare.mjs, --port, "9480",
      --active, "proxy-a:3128:provider-a:e2e-only-a,proxy-b:3128:provider-b:e2e-only-b,proxy-c:3128:provider-c:e2e-only-c",
      --reserve, "proxy-d:3128:provider-d:e2e-only-d,proxy-e:3128:provider-e:e2e-only-e,proxy-a:3128:provider-a:e2e-only-a"]
Y
up --overlay=/scripts/qa/infra/pool/five-proxies.yaml --overlay=/scripts/qa/infra/pool/webshare.yaml \
    "--overlay=${W}/reserve.yaml" || exit 3
must ready 240 3
k proxy list
ok 73 "list at Webshare: the account and the term" "provider plan: 10 replacements left; replacements this term (since ...; provider: webshare" \
    "$(tail -n 4 "${W}/so")" \
    eval 'has "provider plan: 10 replacements left" && has "replacements this term (since " && [ "$(tail -n 1 "${W}/so")" = "provider: webshare" ]'
k proxy list --json
mapfile -t P < <(j '.proxies[].id')
[ "${#P[@]}" = 3 ] || { _bench "not three proxies at the fake"; exit 3; }
state_of() { sql "SELECT state FROM proxies WHERE id = '$1'"; }
live() { sql "SELECT count(*) FROM proxies WHERE state <> 'retired'"; }
done_and_three() { [ "$(state_of "$1")" = retired ] && [ "$(live)" = 3 ]; }

successes="$(audits proxy.replace success)"
denials="$(audits proxy.replace denied)"
k proxy replace "${P[0]}" --json
ok 74 "replace waits until it is done" "exit 0, requested, finished, the old one retired" \
    "exit ${RC}: $(j '[.requested, .finished, .message, .proxy.state] | tostring')" \
    eval '[ "${RC}" = 0 ] && one_doc && jt ".requested == true and .finished == true and .proxy.state == \"retired\" and .proxy.replacement.reason == \"operator\""'
k proxy list --json
ok 75 "and then the new address is in the pool, as it says" "three live proxies, one of them new" "$(j '[.proxies[].id] | length')" \
    jt "(.proxies | length) == 3 and ([.proxies[].id] | index(\"${P[0]}\")) == null"
k proxy replace "${P[0]}"
ok 76 "replace of a retired proxy" "exit not 0, refused: the proxy is retired" "exit ${RC}: $(so)" refused "refused: the proxy is retired"

k proxy replace "${P[1]}" --no-wait
ok 77 "replace --no-wait returns at once" "exit 0, requested, the server follows it up" "exit ${RC}: $(so)" \
    eval '[ "${RC}" = 0 ] && has "replacement requested" && has "the server follows it up"'
k proxy replace "${P[1]}"
ok 78 "replace of a proxy being replaced" "exit not 0, refused: the proxy is replacing (or retired)" "exit ${RC}: $(so)" \
    eval '[ "${RC}" != 0 ] && grep -E "refused: the proxy is (replacing|retired)" "${W}/so"'
state="$(state_of "${P[1]}")"
if [ "${state}" = replacing ]; then
    k proxy health --id "${P[1]}"
    ok 79 "health --id of a proxy being replaced says why it is not probed" "names the proxy or the reason" \
        "exit ${RC}: $(so)" eval 'says "is replacing" || says "not probed" || has "${P[1]}"'
else
    skip "79 health --id of a proxy being replaced: it was ${state} already"
fi
until_true 120 "the server followed the replacement to its end" done_and_three "${P[1]}"

k proxy replace "${P[2]}" --wait-timeout 1s --json
ok 80 "replace --wait-timeout that runs out" "exit 0, requested, not finished, the server follows it up" \
    "exit ${RC}: $(j '[.requested, .finished, .message] | tostring')" \
    eval '[ "${RC}" = 0 ] && jt ".requested == true and .finished == false and (.message | contains(\"the server follows it up\"))"'
until_true 120 "the server followed that one too" done_and_three "${P[2]}"

k proxy list --json
D="$(j '.proxies[0].id')"
k proxy replace "${D}"
ok 81 "replace when the provider has no proxy of the country" "exit not 0, no proxy to offer in DE" "exit ${RC}: $(so)" \
    refused "refused: the provider has no proxy to offer in DE"
ok 82 "and that proxy stays" "not retired, not replacing" "$(state_of "${D}")" \
    eval '[ "$(state_of "${D}")" != retired ] && [ "$(state_of "${D}")" != replacing ]'
ok 83 "the audit trail has each request" "3 more success, 3 more denied" \
    "success ${successes} -> $(audits proxy.replace success), denied ${denials} -> $(audits proxy.replace denied)" \
    is "$(($(audits proxy.replace success) - successes)) $(($(audits proxy.replace denied) - denials))" "3 3"
k proxy list --all
ok 84 "list --all keeps the replaced ones" "six rows: three live, three retired" "$(grep -c -E '^[0-9a-f]{8}-' "${W}/so") rows" \
    is "$(grep -c -E '^[0-9a-f]{8}-' "${W}/so") $(grep -c -E '^[0-9a-f]{8}-.* retired ' "${W}/so")" "6 3"
three_ready() { [ "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" -ge 3 ]; }
until_true 300 "three personas are ready on the pool that is left" three_ready
read_after_ws() { page '{"path":"/after","body":"<h1>After</h1><p>A page with some words.</p>"}' && CALL_LIMIT=150 fetch 'http://pool1.test:8091/after' 2 '"timeout_ms":100000'; }
read_after_ws
ok 85 "and the server reads a page" "outcome ok" "HTTP ${STATUS} $(head -c 200 <<< "${BODY}")" eval 'jq -e ".outcome == \"ok\"" <<< "${BODY}"'
finish
