#!/usr/bin/env bash
# try: every `kage persona` command while a page of that persona is on the way; retire and regenerate during a page
# limit: 35m
#
# Kind S. The held pages come from a server of this try (site.mjs), which
# answers only when told to: the commands run while the page is under way.
# The commands are taken from the blocks of docs/runbooks/personas.md.
# Numbers M1 to M13 are those of "Must" in agents/065.md.
#
# Where this differs from what an operator types:
#   - `docker compose --file deploy/compose.yaml` is this world's compose, and
#     `kage ...` runs as `compose exec -T kage /usr/local/bin/kage ...`;
#   - `<id>` is filled in; `[--third-party]` is run without and with it;
#   - `retire` and `regenerate` are typed only during a page, further down;
#   - the echo and the pages of others are addresses of the world (no real
#     site): the echo has no listener, and so has the page (its address has to be https);
#   - the browsers' patience is raised, so that a held page is not left.
# Shown by tests already against a stand-in sidecar, with no server beside, and
# not asserted field by field here: crates/kage/tests/persona_cli.rs,
# crates/kage-api/tests/admin.rs, crates/kage-persona/tests/lifecycle.rs.
set -uo pipefail
source "${QA3}/lib.sh"

up KAGE_E2E_PATIENCE_MIN=90s KAGE_E2E_PATIENCE_MEDIAN=100s KAGE_E2E_PATIENCE_P95=150s \
    'KAGE__SELFTEST__HTTP__THIRD_PARTY_URL=https://echo.kage.test:8443/' \
    'KAGE__SELFTEST__BROWSER__THIRD_PARTY_PAGES=[{id="third",kind="probe",url="https://echo.kage.test:8443/probe/"}]' || exit 3
# An admin's key that may also fetch: its answers name personas by their id.
client_key 'admin,fetch,jobs,sessions' || exit 3

W="$(mktemp --directory)"
trap 'rm -rf "${W}"' EXIT
trap 'exit 143' TERM INT

# --- helpers ---------------------------------------------------------------

holds() { # holds <no> <what> <must> <got> <command ...>
    local no="$1" what="$2" must="$3" got="$4"
    shift 4
    if "$@"; then pass "${no} ${what} | must: ${must} | got: ${got}"; else fail "${no} ${what} | must: ${must} | got: ${got}"; fi
}
is() { holds "$1" "$2" "$4" "$3" test "$3" = "$4"; } # is <no> <what> <got> <must>
q() { sql "$1" | tr -d '\r'; }
kc() { # kc <kage arguments>: beside the server; leaves RC, $W/out, $W/err
    RC=0
    timeout 150 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T kage /usr/local/bin/kage "$@" \
        < /dev/null > "${W}/out" 2> "${W}/err" || RC=$?
}
said() { # the error of the last command, one line
    local text
    text="$(sed -n '/^Error/,$p' "${W}/err" | tr '\n' ' ' | tr -s ' ')"
    printf '%s' "${text:0:300}"
}
now_ms() { date +%s%3N; }

# The commands of the runbook, one a line, comments off.
block docs/runbooks/personas.md 'kage persona list' | grep -E '^kage ' | sed -E 's/[[:space:]]+#.*$//; s/[[:space:]]+$//' > "${W}/commands"
[ -s "${W}/commands" ] || exit 3
reading() { grep -E '^kage persona (list|show)' "${W}/commands"; }
testing() {
    grep -E 'selftest' "${W}/commands" | while IFS= read -r line; do
        case "${line}" in
        *' [--third-party]') echo "${line% \[--third-party\]}"; echo "${line% \[--third-party\]} --third-party" ;;
        *) echo "${line}" ;;
        esac
    done
}
typed() { # typed <line of the block> <persona>
    local line="${1//<id>/$2}"
    local -a words
    read -r -a words <<< "${line}"
    kc "${words[@]:1}"
}
audited() { q "SELECT count(*) FROM audit_events WHERE actor = 'cli' AND action = '$1' AND target = '$2'"; }
selftests_recorded() { q "SELECT count(*) FROM audit_events WHERE actor = 'cli' AND action LIKE '%selftest%' AND target = '$1'"; }
state_of() { q "SELECT state || ' ' || coalesce(retire_reason, cooling_reason, '-') FROM personas WHERE id = '$1'"; }
proxy_of() { q "SELECT proxy_id FROM personas WHERE id = '$1'"; }
living_on() { q "SELECT id FROM personas WHERE proxy_id = '$1' AND retired_at IS NULL"; }
cookies_of() { q "SELECT count(*) FROM http_cookies WHERE persona_id = '$1'"; }
of_engine() { kc persona list --json; jq -r --arg e "$1" '[.personas[] | select(.ready and .engine == $e)][0].id // empty' "${W}/out"; }

# --- the site that answers when it is told to ------------------------------

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const freed = new Set();
const held = new Map();
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://site.invalid');
  const [kind, key] = url.pathname.split('/').filter(Boolean);
  console.log(Date.now(), req.method, url.pathname);
  if (kind === 'release') {
    freed.add(key);
    for (const go of held.get(key) ?? []) go();
    held.delete(key);
    return res.end('ok');
  }
  if (kind === 'poll') {
    res.writeHead(200, { 'content-type': 'text/plain' });
    return res.end('ok');
  }
  if (kind !== 'hold' && kind !== 'hop') return res.writeHead(404).end();
  const go = () => {
    if (kind === 'hop') {
      res.writeHead(302, { location: `http://page-a.test:8091/landed-${key}`, 'set-cookie': `hop=${key}; Path=/` });
      return res.end();
    }
    res.writeHead(200, { 'content-type': 'text/html', 'set-cookie': `seen=${key}; Path=/; Max-Age=3600` });
    res.end(`<!doctype html><html><head><title>Held ${key}</title></head><body>
<h1>Held page ${key}</h1><p id="p">The words of the page that was held.</p>
<a id="next" href="http://page-d.test:8091/next-${key}">The next page</a>
<script src="http://page-c.test:8091/late-${key}.js"></script>
<script>setInterval(() => { fetch('/poll/${key}?' + Date.now()).catch(() => {}); }, 2000);</script>
</body></html>`);
  };
  if (freed.has(key)) return go();
  if (!held.has(key)) held.set(key, []);
  held.get(key).push(go);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
for host in try-a.test try-b.test try-c.test try-d.test; do serve "${host}" "${OUT}/site.mjs" || exit 3; done
for key in A S B B2 C E; do
    page "{\"host\":\"page-c.test\",\"path\":\"/late-${key}.js\",\"headers\":{\"content-type\":\"application/javascript\"},\"body\":\"document.getElementById('p').append(' The late words arrived.');\"}" || exit 3
done
page '{"host":"page-a.test","path":"/landed-D","body":"<h1>Landed</h1><p>The page after the hop.</p>"}' || exit 3
page '{"host":"page-d.test","path":"/next-E","body":"<h1>Next</h1><p>The page after the click.</p>"}' || exit 3

hits() { served "$1" | grep -c " $2\$"; }                       # hits <host> "GET /path"
reached() { [ "$(hits "$1" "GET $2")" -ge 1 ]; }
let_go() { get "http://$1/release/$2" > /dev/null; }
polls_since() { served "$1" | awk -v since="$3" -v path="/poll/$2" '$1 > since && $3 == path' | grep -c .; }

behind() { # behind <name> <json>: a fetch in the background
    ( call POST /v1/fetch "$2"; printf '%s' "${BODY}" > "${W}/$1.body"; echo "${STATUS} ${TOOK}" > "${W}/$1.status"; : > "${W}/$1.done" ) &
}
done_is() { [ -e "${W}/$1.done" ]; }
answer_of() { # answer_of <name> <seconds>: leaves STATUS, BODY, TOOK
    until_true "$2" "an answer for fetch $1" done_is "$1"
    STATUS=000 TOOK=0 BODY=''
    if done_is "$1"; then read -r STATUS TOOK < "${W}/$1.status"; BODY="$(cat "${W}/$1.body")"; fi
    if [ "${STATUS}" = 202 ]; then
        job_end "$(value .job_id)" 200
        note "fetch $1 was carried on as a job, which ended $(value .state)"
    fi
}
brief() { jq -c '{state, outcome, reason, code, status, attempts: [.attempts[]? | {n, render, outcome, reason}]}' <<< "${BODY}" 2> /dev/null | head -c 600; }
words_there() { jq -e '((.dom_html // .raw_body) // "") | contains("The late words arrived.")' <<< "${BODY}" > /dev/null 2>&1; }
# ended <no> <name>: the page under way has an end, and it is no half page told as ok.
ended() {
    holds "$1" "the page under way ($2) has an end" "an answer within the limit" "HTTP ${STATUS} after ${TOOK} s, $(brief)" test "${STATUS}" != 000
    local half=no
    if [ "$(value .outcome)" = ok ] && ! words_there; then half=yes; fi
    is "$1" "the answer ($2) is not ok with a page whose script never arrived (asked of the site: $(asked "/late-$2.js"))" "${half}" no
}
session_on() { # session_on <engine>: leaves P, SID, HOST
    local host
    P='' SID='' HOST=''
    for host in try-a.test try-d.test; do
        call POST /v1/sessions "{\"persona\":{\"engines\":[\"$1\"]},\"domain\":\"${host}\"}"
        SID="$(value '.id // empty')" P="$(value '.persona.id // empty')"
        if [ -n "${P}" ]; then HOST="${host}"; return 0; fi
    done
    not_met "no session on a $1 persona: HTTP ${STATUS} $(brief)"
    return 1
}

# --- 0: every command on a persona nobody uses ------------------------------

echo "==> 0: the runbook's commands, on personas with no page"
C0="$(of_engine chromium)"
F0="$(of_engine firefox)"
[ -n "${C0}" ] && [ -n "${F0}" ] || { _bench "not a persona of each engine"; exit 3; }
for pair in "chromium:${C0}" "firefox:${F0}"; do
    engine="${pair%%:*}" id="${pair#*:}"
    while IFS= read -r line <&3; do
        typed "${line}" "${id}"
        is M3 "idle ${engine}: \`${line}\` exits 0 and answers" "${RC} $([ -s "${W}/out" ] && echo answer || echo nothing) $(said)" "0 answer "
    done 3< <(reading)
    while IFS= read -r line <&3; do
        typed "${line}" "${id}"
        if [ "${RC}" != 0 ] && grep -qiE 'busy|held|conflict|in use' "${W}/err"; then
            note "the persona was held (a scheduled self-test?): $(said); once more"
            sleep 30
            typed "${line}" "${id}"
        fi
        verdict_line="$(grep -E '^INCONCLUSIVE|not run \(|nothing was tested' "${W}/out" | head -n 3 | tr '\n' ' ' | cut -c 1-260)"
        case "${engine}:${line}" in
        *'selftest http '*)
            holds M5 "idle ${engine}: \`${line}\` with no echo tested nothing and says why" "non-zero, the reason named" \
                "exit ${RC}; ${verdict_line} $(said)" test "${RC}" != 0 -a -n "${verdict_line}$(said)"
            ;;
        *'--third-party')
            holds M5 "idle ${engine}: \`${line}\` with an echo and a page that are not there is inconclusive" "non-zero, INCONCLUSIVE" \
                "exit ${RC}; ${verdict_line} $(said)" test "${RC}" != 0 -a "$(grep -c '^INCONCLUSIVE' "${W}/out")" -ge 1
            ;;
        *)
            holds M5 "idle ${engine}: \`${line}\` passes on the world's probe" "exit 0" "exit ${RC}; ${verdict_line} $(said)" test "${RC}" = 0
            ;;
        esac
    done 3< <(testing)
    is M5 "idle ${engine}: the persona is as before after its self-tests" "$(state_of "${id}")" "active -"
done
skip "the echo and the detection pages that others run (--third-party): no way out; addresses of the world stood in"

documented="$(block docs/runbooks/personas.md 'exec -T kage kage persona list' | head -n 1)"
documented="${documented/docker compose --file deploy\/compose.yaml/dc}"
eval "${documented}" < /dev/null > "${W}/piped" || true
holds M2 "the runbook's piped line gives the JSON alone" "JSON with personas" "$(head -c 40 "${W}/piped" | tr '\n' ' ')" \
    test "$(jq '.personas | length' "${W}/piped" 2> /dev/null)" = 3

# --- A: the reading and testing commands during a page ----------------------

echo "==> A: every command during a page (chromium, level 3)"
ready 150
if session_on chromium; then
    PA="${P}"
    behind A "{\"url\":\"http://${HOST}/hold/A\",\"level\":3,\"session_id\":\"${SID}\",\"timeout_ms\":120000}"
    until_true 60 "page A is under way" reached "${HOST}" /hold/A
    before="$(selftests_recorded "${PA}")"
    ran=0
    while IFS= read -r line <&3; do
        typed "${line}" "${PA}"
        is M3 "during the page: \`${line}\` exits 0" "${RC} $(said)" "0 "
    done 3< <(reading)
    kc persona show "${PA}" --json
    is M4 "show during the page has the session and the site" \
        "$(jq -r --arg h "${HOST}" '"\(.state) sessions=\(.open_sessions) site=\([.domains[].domain | select(contains($h))] | length > 0)"' "${W}/out")" \
        "active sessions=1 site=true"
    while IFS= read -r line <&3; do
        typed "${line}" "${PA}"
        ran=$((ran + 1))
        holds M6 "during the page: \`${line}\` is refused or inconclusive" "non-zero with a reason" \
            "exit ${RC}; $(said) $(grep -E '^INCONCLUSIVE' "${W}/out" | head -c 200)" test "${RC}" != 0
    done 3< <(testing)
    is M6 "no self-test during the page judged the persona failed" \
        "$(q "SELECT count(*) FROM selftest_runs WHERE persona_id = '${PA}' AND findings->>'verdict' = 'failed'") $(state_of "${PA}")" "0 active -"
    is M11 "every self-test command, the refused ones too, left an audit event" "$(($(selftests_recorded "${PA}") - before))" "${ran}"
    sleep 3
    let_go "${HOST}" A
    answer_of A 180
    ended M13 A
    is M6 "the page that was under way while the commands ran is not harmed" "$(value '"\(.outcome) \(.persona.id)"')" "ok ${PA}"
fi

# --- B: retire during a page, with a second one waiting behind it -----------

echo "==> B: retire during a page (firefox, level 2), another request of the session waiting"
ready 150
PB='' PB_AT=0
if session_on firefox; then
    PB="${P}"
    PROXY="$(proxy_of "${PB}")"
    # A first page, so that the persona has something a retirement deletes.
    let_go "${HOST}" S
    fetch "http://${HOST}/hold/S" 2 "\"session_id\":\"${SID}\",\"timeout_ms\":90000"
    check "the session's first page was read" '.outcome == "ok"'
    note "http cookies of the persona after it: $(cookies_of "${PB}")"
    behind B "{\"url\":\"http://${HOST}/hold/B\",\"level\":2,\"session_id\":\"${SID}\",\"timeout_ms\":120000}"
    until_true 60 "page B is under way" reached "${HOST}" /hold/B
    let_go "${HOST}" B2
    behind B2 "{\"url\":\"http://${HOST}/hold/B2\",\"level\":2,\"session_id\":\"${SID}\",\"timeout_ms\":120000}"
    sleep 4
    note "the second request has reached the site $(hits "${HOST}" 'GET /hold/B2') times before the retire"
    typed "$(grep -E '^kage persona retire' "${W}/commands")" "${PB}"
    PB_AT="${SECONDS}"
    is M8 "retire during the page exits 0 and says so" "${RC} $(grep -c 'is retired (operator)' "${W}/out") $(said)" "0 1 "
    is M8 "the persona is retired by the operator" "$(state_of "${PB}")" "retired operator"
    is M8 "its sessions have ended and its http cookies are deleted, at once" \
        "$(q "SELECT count(*) FROM sessions WHERE persona_id = '${PB}'") $(cookies_of "${PB}")" "0 0"
    is M12 "the event says why and how many sessions went" \
        "$(q "SELECT (details->>'reason') || ' ' || (details->>'sessions_ended') FROM health_events WHERE kind = 'persona_retired' AND subject_id = '${PB}'")" "operator 1"
    while IFS= read -r line <&3; do
        typed "${line}" "${PB}"
        is M3 "retired, page still under way: \`${line}\` exits 0" "${RC} $(said)" "0 "
    done 3< <(reading)
    before="$(selftests_recorded "${PB}")"
    typed 'kage persona selftest <id>' "${PB}"
    holds M5 "selftest of the retired persona is refused" "non-zero, says retired" "exit ${RC}; $(said)" \
        test "${RC}" != 0 -a "$(grep -ci retired "${W}/err")" -ge 1
    is M11 "the refused selftest left an audit event" "$(($(selftests_recorded "${PB}") - before))" 1
    typed 'kage persona retire <id>' "${PB}"
    is M8 "retiring a retired persona changes nothing and is no error" "${RC} $(state_of "${PB}")" "0 retired operator"
    typed 'kage persona regenerate <id>' "${PB}"
    holds M10 "regenerate of a retired persona is refused" "non-zero, says retired" "exit ${RC}; $(said)" \
        test "${RC}" != 0 -a "$(grep -ci retired "${W}/err")" -ge 1
    is M11 "retire (twice) and the refused regenerate are in the audit trail" \
        "$(audited persona.retire "${PB}") $(audited persona.regenerate "${PB}")" "2 1"
    sleep 6
    let_go "${HOST}" B
    answer_of B 180
    ended M13 B
    answer_of B2 90
    holds M13 "the request that waited behind it has an end" "an answer" "HTTP ${STATUS}, $(brief)" test "${STATUS}" != 000
    is M13 "nothing later is given to the retired persona" \
        "$(hits "${HOST}" 'GET /hold/B2') $(q "SELECT count(*) FROM attempts a JOIN personas p ON p.id = a.persona_id WHERE p.id = '${PB}' AND a.started_at > p.retired_at")" "0 0"
    is M8 "no http cookie of the retired persona came back with the page's end" "$(cookies_of "${PB}")" 0
    is M13 "the retirement counted nothing against the proxy" "$(q "SELECT state FROM proxies WHERE id = '${PROXY}'")" healthy
    fetch "http://${HOST}/hold/B" 2 "\"session_id\":\"${SID}\""
    problem 404 session_not_found "M9 a fetch that names the ended session"
    sleep 4
    since="$(now_ms)"
    sleep 22
    note "polls of page B that reached the site at all: $(hits "${HOST}" 'GET /poll/B')"
    is M13 "the retired persona's browser reaches the site no more (polls in the 22 s from 4 s after its page ended)" \
        "$(polls_since "${HOST}" B "${since}")" 0
    new_one() { NEW="$(living_on "${PROXY}")"; [ -n "${NEW}" ]; }
    NEW=''
    until_true "$((PB_AT + 100 > SECONDS ? PB_AT + 100 - SECONDS : 1))" "the proxy has a new persona, within a sweep of the retire" new_one
    if [ -n "${NEW}" ]; then
        is M8 "the new persona is another one and inherits nothing (cookies, sessions)" \
            "$([ "${NEW}" != "${PB}" ] && echo other) $(cookies_of "${NEW}") $(q "SELECT count(*) FROM sessions WHERE persona_id = '${NEW}'")" "other 0 0"
    fi
fi

# --- C: regenerate during a page --------------------------------------------

echo "==> C: regenerate during a page (chromium, level 3)"
ready 150
PC=''
if session_on chromium; then
    PC="${P}"
    PROXY="$(proxy_of "${PC}")"
    behind C "{\"url\":\"http://${HOST}/hold/C\",\"level\":3,\"session_id\":\"${SID}\",\"timeout_ms\":120000}"
    until_true 60 "page C is under way" reached "${HOST}" /hold/C
    typed "$(grep -E '^kage persona regenerate' "${W}/commands")" "${PC}"
    NEW="$(living_on "${PROXY}")"
    is M10 "regenerate during the page exits 0 and names the successor" "${RC} $(grep -c "now has persona ${NEW:-none}" "${W}/out") $(said)" "0 1 "
    is M10 "old retired as regenerated, one other persona on the proxy at once" \
        "$(state_of "${PC}"); $([ -n "${NEW}" ] && [ "${NEW}" != "${PC}" ] && echo other)" "retired regenerated; other"
    is M10 "the sessions of the old one ended; the new one has nothing of it" \
        "$(q "SELECT count(*) FROM sessions WHERE persona_id IN ('${PC}', '${NEW}')") $(cookies_of "${PC}") $(cookies_of "${NEW}")" "0 0 0"
    is M11 "regenerate is in the audit trail" "$(audited persona.regenerate "${PC}")" 1
    sleep 6
    let_go "${HOST}" C
    answer_of C 180
    ended M13 C
    sleep 4
    since="$(now_ms)"
    sleep 22
    note "polls of page C that reached the site at all: $(hits "${HOST}" 'GET /poll/C')"
    is M13 "the replaced persona's browser reaches the site no more, beside its successor on the same address" \
        "$(polls_since "${HOST}" C "${since}")" 0
    is M13 "nothing later is given to the replaced persona" \
        "$(q "SELECT count(*) FROM attempts a JOIN personas p ON p.id = a.persona_id WHERE p.id = '${PC}' AND a.started_at > p.retired_at")" 0
fi

# --- D: retire during a level-1 page that then redirects --------------------

echo "==> D: retire during a level-1 request whose site then redirects (firefox)"
ready 150
behind D '{"url":"http://try-b.test/hop/D","level":1,"persona":{"engines":["firefox"]},"timeout_ms":60000}'
until_true 45 "request D is under way" reached try-b.test /hop/D
if reached try-b.test /hop/D; then
    PD="$(q "SELECT persona_id FROM persona_domain_state WHERE domain LIKE '%try-b.test' ORDER BY last_request_at DESC NULLS LAST LIMIT 1")"
    kc persona retire "${PD}"
    is M8 "retire during the level-1 request exits 0" "${RC} $(said)" "0 "
    sleep 7
    let_go try-b.test D
    answer_of D 150
    holds M13 "the level-1 request has an end" "an answer" "HTTP ${STATUS} after ${TOOK} s, $(brief)" test "${STATUS}" != 000
    rows="$(q "SELECT string_agg((persona_id = '${PD}')::text || ':' || outcome || ':' || coalesce(reason, '-'), ' ' ORDER BY n) FROM attempts WHERE request_id::text = '$(value '.id // empty')'")"
    holds M13 "the retirement is not held against the site (attempts: of the retired one?, outcome, reason)" \
        "no navigation_failed, connection_failed or timeout" "${rows:-no attempt recorded}" \
        test -n "${rows}" -a -z "$(grep -oE 'navigation_failed|connection_failed|:timeout' <<< "${rows}")"
    is M8 "no http cookie of the retired persona is left after its request" "$(cookies_of "${PD}")" 0
else
    answer_of D 90
    note "the request never reached the site: HTTP ${STATUS} $(brief)"
fi

# --- E: retire during a flow -------------------------------------------------

echo "==> E: retire while a flow is on its first page (chromium, level 3)"
ready 150
job '{"type":"flow","level":3,"persona":{"engines":["chromium"]},"actions":[{"action":"goto","url":"http://try-c.test/hold/E","timeout_ms":90000},{"action":"click","selector":"#next"},{"action":"wait_for","ms":3000}]}'
if [ -n "${JOB}" ]; then
    until_true 90 "the flow is on its first page" reached try-c.test /hold/E
    if reached try-c.test /hold/E; then
        PE="$(q "SELECT persona_id FROM persona_domain_state WHERE domain LIKE '%try-c.test' ORDER BY last_request_at DESC NULLS LAST LIMIT 1")"
        kc persona retire "${PE}"
        is M8 "retire during the flow exits 0" "${RC} $(said)" "0 "
        sleep 7
        let_go try-c.test E
        job_end "${JOB}" 300
        state="$(value .state)"
        call GET "/v1/jobs/${JOB}/items"
        note "flow ended ${state}: $(jq -c '[.items[] | {state, outcome, error}]' <<< "${BODY}" 2> /dev/null | head -c 500)"
        rows="$(q "SELECT string_agg(outcome || ':' || coalesce(reason, '-'), ' ') FROM attempts WHERE persona_id = '${PE}'")"
        holds M13 "the flow's attempt is not held against the site" "no navigation_failed, connection_failed or timeout" "${rows:-none}" \
            test -z "$(grep -oE 'navigation_failed|connection_failed|timeout:' <<< "${rows}")"
        clicks="$(asked /next-E)"
        holds M13 "a flow told as succeeded did its click, and no step was done twice" "next page asked once if succeeded, never twice" \
            "${state}, asked ${clicks} times" test "${clicks}" -le 1 -a \( "${state}" != succeeded -o "${clicks}" = 1 \)
    else
        note "the flow never reached its first page"
        job_end "${JOB}" 200
    fi
fi

# --- after: the profile of the retired, and the pool -------------------------

echo "==> the archive, ten minutes after the retire of B"
if [ -n "${PB}" ] && [ "${PB_AT}" != 0 ]; then
    archived() { [ -n "$(q "SELECT profile_archived_at FROM personas WHERE id = '${PB}' AND profile_archived_at IS NOT NULL")" ]; }
    until_true "$((PB_AT + 780 > SECONDS ? PB_AT + 780 - SECONDS : 60))" "the retired persona's profile is archived" archived
    if archived; then
        volume="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/var/lib/kage/personas"}}{{.Source}}{{end}}{{end}}' "$(_container kage)")"
        profile="$(q "SELECT profile_dir FROM personas WHERE id = '${PB}'")"
        is M12 "the archive is under .archive/<id> and no earlier than 10 min after" \
            "$(q "SELECT profile_archive || ' ' || (profile_archived_at - retired_at >= interval '10 minutes')::text FROM personas WHERE id = '${PB}'")" ".archive/${PB} true"
        is M12 "the profile is there with its persona.json, and gone from where it was" \
            "$(sudo test -f "${volume}/.archive/${PB}/persona.json" && echo there) $(sudo test -e "${volume}/${profile}" && echo still || echo gone)" "there gone"
        is M12 "lines of persona.json with a proxy's user or password" \
            "$(sudo grep -cE 'e2e-only|provider-[abc]' "${volume}/.archive/${PB}/persona.json")" 0
        is M12 "the archive event" "$(q "SELECT count(*) FROM health_events WHERE kind = 'persona_profile_archived' AND subject_id = '${PB}'")" 1
        kc persona show "${PB}"
        is M4 "show of the retired persona says retired and archived" "${RC} $(grep -cE '^retired .*operator.*profile archived [0-9]' "${W}/out")" "0 1"
    fi
fi
ready 150
kc persona list
is M3 "three live personas at the end" "${RC} $(grep -c '^3 live:' "${W}/out")" "0 1"
fetch "${SITE}/landing" 2
check "M13 a page is read after all of it" '.outcome == "ok"'
note "kage panics: $(klog kage | grep -c 'panicked at')"
is M13 "kage did not panic" "$(klog kage | grep -c 'panicked at')" 0
finish
