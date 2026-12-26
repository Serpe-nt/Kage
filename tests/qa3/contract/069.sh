#!/usr/bin/env bash
# try: `kage persona selftest` beside a fetch: a fetch for the persona while the command tests it, and the command while the persona reads a page for a fetch
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# What must happen:
#   A. A fetch for the persona that the command is testing: the command ends as
#      at rest, the fetch brings its page (spec §10.1: a busy persona,
#      context_conflict included, is never a failure of the request).
#   B. The command for a persona that reads a page: refused, context_conflict,
#      non-zero (api.md, fetching.md); nothing cooled, the fetch unharmed; the
#      command leaves an audit event (spec §19, personas.md).

HOLD=30 # seconds a page of each part is held by the site
WORK="$(mktemp --directory)"
SERVED=0

# What a command printed can be long, and the log is public.
clean() {
    sed --regexp-extended 's/e2e-only[A-Za-z0-9-]*/***/g; s/kage_[A-Za-z0-9]+_[A-Za-z0-9_-]{16,}/***/g; s#postgres(ql)?://[^ "]*#postgres://***#g' "$@" \
        | cut --characters 1-600
}
printed() { # <name of a run of the command>
    local one
    for one in out err; do
        if [ -s "${WORK}/$1.${one}" ]; then
            echo "     ----- the command ($1), std${one}, its first lines"
            clean "${WORK}/$1.${one}" | head -n 25 | cut --characters 1-300 | sed 's/^/     | /'
        fi
    done
}
evidence() {
    local one
    for one in "${WORK}"/*.code; do
        [ -e "${one}" ] || continue
        one="$(basename "${one}" .code)"
        echo "     ----- the command ($one): exit $(cat "${WORK}/${one}.code") after $(cat "${WORK}/${one}.took") s"
        printed "${one}"
    done
    for one in "${WORK}"/*.body; do
        [ -e "${one}" ] || continue
        echo "     ----- the answer to fetch $(basename "${one}" .body)"
        jq --compact-output 'del(.dom_html, .headers, .raw_body)' "${one}" 2> /dev/null | clean | sed 's/^/     | /'
    done
    if [ "${SERVED}" = 1 ]; then
        echo "     ----- the self-test's site"
        served try-a.test | tail -n 30 | sed 's/^/     | /'
    fi
    echo "     ----- kage, the last lines"
    klog kage | tail -n 40 | clean | sed 's/^/     | /'
    echo "     ----- browser-${engine:-chromium}, the last lines"
    klog "browser-${engine:-chromium}" | tail -n 30 | clean | sed 's/^/     | /'
}
leave() {
    if [ $((_failed + _unmet)) -gt 0 ]; then evidence; fi
    if [ "${SERVED}" = 1 ]; then docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1; fi
    rm -rf "${WORK}"
}

# No self-test pages for the server, so that no scheduled run gets in the way:
# each run of the command names its own.
up 'KAGE_E2E_SELFTEST_PAGES=[]' || exit 3
trap leave EXIT

# The site of the self-test: the fixture's coherence probe, passed on as it is.
# `?hold=N` holds the probe's document for N seconds.
cat > "${OUT}/probe-site.mjs" << 'JS'
import http from 'node:http';
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const from = (req.socket.remoteAddress ?? '').replace(/^::ffff:/, '');
  console.log(`${req.method} ${req.url} from=${from}`);
  const hold = url.pathname === '/probe/' ? Number(url.searchParams.get('hold') ?? 0) : 0;
  setTimeout(() => {
    const options = { host: 'fixture.kage.test', port: 8088, method: req.method, path: req.url, headers: req.rawHeaders };
    const onward = http.request(options, (answer) => {
      res.writeHead(answer.statusCode, answer.rawHeaders);
      answer.pipe(res);
    });
    onward.on('error', () => res.destroy());
    req.pipe(onward);
  }, hold * 1000);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
SERVED=1
serve try-a.test "${OUT}/probe-site.mjs" || exit 3

for one in pre a b c; do
    delay=0
    if [ "${one}" = b ]; then delay=$((HOLD * 1000)); fi
    page "{\"path\":\"/${one}\",\"body\":\"<h1>marker-${one}</h1><p>A page with a few words to read.</p>\",\"delay_ms\":${delay}}" || exit 3
done

# The persona that is tested: the only one of its engine, so that a fetch that
# names the engine can be served by it alone.
listed="$(cli persona list --json)"
engine="$(jq --raw-output '[.personas[] | select(.ready)] | group_by(.engine) | map(select(length == 1)) | .[0][0].engine // empty' <<< "${listed}")"
must equal "one engine has exactly one persona" "$([ -n "${engine}" ] && echo yes)" yes
other=chromium
if [ "${engine}" = chromium ]; then other=firefox; fi
target="$(jq --raw-output --arg e "${engine}" '.personas[] | select(.ready and .engine == $e) | .id' <<< "${listed}")"
proxy_id="$(jq --raw-output --arg id "${target}" '.personas[] | select(.id == $id) | .proxy_id' <<< "${listed}")"
proxy_host="$(cli proxy list --json | jq --raw-output --arg id "${proxy_id}" '.proxies[] | select(.id == $id) | .host')"
must equal "its proxy is one of the world's" "$(grep --count --extended-regexp '^proxy-[abc]$' <<< "${proxy_host}")" 1
exit_address="$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "${proxy_host}")")"
note "the persona under test is the ${engine} one, behind ${proxy_host}"

# from_exit <what> <addresses, one a line>: every one is the persona's proxy.
from_exit() {
    local one bad=""
    [ -n "$2" ] || bad="nobody asked"
    for one in $2; do
        case " ${exit_address} " in *" ${one} "*) ;; *) bad="${bad} ${one}" ;; esac
    done
    equal "$1" "${bad}" ""
}
# self_test <name> <url of the probe>: the command, bounded. Its exit code is
# written last.
self_test() {
    local begun="${SECONDS}" code=0
    timeout 240 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T \
        -e "KAGE__SELFTEST__BROWSER__PAGES=[{id=\"probe\",kind=\"probe\",url=\"$2\"}]" \
        -e KAGE__SELFTEST__BROWSER__PAGE_TIMEOUT=90s \
        kage /usr/local/bin/kage persona selftest "${target}" --json \
        < /dev/null > "${WORK}/$1.out" 2> "${WORK}/$1.err" || code=$?
    echo "$((SECONDS - begun))" > "${WORK}/$1.took"
    echo "${code}" > "${WORK}/$1.code"
}
hits() { served try-a.test | grep --count --fixed-strings "GET $1 "; }
hitters() { served try-a.test | grep --fixed-strings "GET $1 " | sed 's/.* from=//' | sort --unique; }
page_from() { pages_seen | jq --raw-output --arg path "$1" '.[] | select(.url == $path) | .from' | sort --unique; }
state_of_target() { cli persona list --json | jq --raw-output --arg id "${target}" '.personas[] | select(.id == $id) | "\(.state) ready=\(.ready)"'; }
audits() { sql "SELECT count(*) FROM audit_events WHERE action = 'persona.selftest' AND target = '${target}'"; }
keep() { printf '%s' "${BODY}" > "${WORK}/$1.body"; } # for the evidence
said() { note "$1: HTTP ${STATUS} after ${TOOK} s; outcome $(value .outcome), reason $(value .reason), retry_at $(value .retry_at); attempts: $(value '[.attempts[]? | "\(.n) \(.engine) \(.outcome) \(.reason) \(.total_ms) ms"] | join(" | ")')"; }
AS_THE_PERSONA="\"persona\":{\"engines\":[\"${engine}\"]}"

# --- the ordinary case ----------------------------------------------------

# A fetch by another persona, so that the server opens no browser for this one:
# one it holds open cannot be tested by the command.
fetch "${PAGES}/pre" 3 "\"persona\":{\"engines\":[\"${other}\"]}"
keep pre
must expect 200 "an ordinary fetch is answered"
must check "and reads its page" '.outcome == "ok" and (.dom_html | contains("marker-pre"))'
note "an ordinary fetch took ${TOOK} s"

self_test rest "http://try-a.test/probe/?at=rest"
if [ "$(cat "${WORK}/rest.code")" != 0 ]; then
    # To tell this try's site from the persona or the command.
    self_test direct "http://fixture.kage.test:8088/probe/"
    note "the same with the fixture's probe asked directly: exit $(cat "${WORK}/direct.code")"
fi
must equal "at rest the command exits 0" "$(cat "${WORK}/rest.code")" 0
must check "and says passed" '.passed == true and .verdict == "passed" and .browser.verdict == "passed"' "$(cat "${WORK}/rest.out")"
note "at rest the command took $(cat "${WORK}/rest.took") s; http path: $(jq --compact-output '.http' "${WORK}/rest.out" | clean)"
must equal "its probe was asked for once" "$(hits '/probe/?at=rest')" 1

# --- A: a fetch for the persona that is being tested ----------------------

echo "==> A: a fetch for the persona while the command tests it"
self_test tested "http://try-a.test/probe/?hold=${HOLD}" &
command_pid=$!
probe_held() { [ "$(hits "/probe/?hold=${HOLD}")" -ge 1 ] || [ -f "${WORK}/tested.code" ]; }
until_true 120 "the command's page is at the site" probe_held
if [ "${HELD}" = true ] && [ ! -f "${WORK}/tested.code" ]; then
    CALL_LIMIT=230 fetch "http://page-a.test:8091/a" 3 "${AS_THE_PERSONA}"
    keep a
    if [ -f "${WORK}/tested.code" ]; then note "the command had ended when the fetch was answered"; else note "the command still ran when the fetch was answered"; fi
    said "A, the fetch"
    wait "${command_pid}"

    equal "A: the command exits 0, as at rest" "$(cat "${WORK}/tested.code")" 0
    check "A: and says passed" '.passed == true and .verdict == "passed" and .browser.verdict == "passed"' "$(cat "${WORK}/tested.out")"
    note "A: the command took $(cat "${WORK}/tested.took") s"
    equal "A: the site was asked once for the command's page" "$(hits "/probe/?hold=${HOLD}")" 1
    from_exit "A: through the persona's proxy" "$(hitters "/probe/?hold=${HOLD}")"
    expect 200 "A: the fetch is answered"
    check "A: the fetch brought its page" '.outcome == "ok" and ((.dom_html // "") | contains("marker-a"))'
    wanted=0
    if [ "$(value .outcome)" = ok ]; then wanted=1; fi
    equal "A: the site was asked for the fetch's page (once if it was read, else never)" "$(asked /a)" "${wanted}"
    if [ "$(asked /a)" -ge 1 ]; then from_exit "A: through the persona's proxy, too" "$(page_from /a)"; fi
else
    wait "${command_pid}"
    not_met "A: a fetch while the command's page was held (the command ended first, or never asked)"
    printed tested
fi

# --- B: the command for a persona that reads a page -----------------------

echo "==> B: the command while the persona reads a page for a fetch"
audits_before="$(audits)"
(
    CALL_LIMIT=230 fetch "http://page-b.test:8091/b" 3 "${AS_THE_PERSONA}"
    printf '%s' "${BODY}" > "${WORK}/b.body"
    echo "${STATUS} ${TOOK}" > "${WORK}/b.status"
) &
fetch_pid=$!
page_asked() { [ "$(asked /b)" -ge 1 ] || [ -f "${WORK}/b.status" ]; }
until_true 90 "the fetch's page is at the site" page_asked
if [ "${HELD}" = true ] && [ ! -f "${WORK}/b.status" ]; then
    self_test busy "http://try-a.test/probe/?at=busy"
    if [ -f "${WORK}/b.status" ]; then note "the fetch had ended when the command did"; else note "the fetch was still under way when the command ended"; fi
    code="$(cat "${WORK}/busy.code")"
    note "B: the command ended with exit ${code} after $(cat "${WORK}/busy.took") s, and printed:"
    printed busy
    equal "B: the command is refused: it exits non-zero, by itself" "$([ "${code}" != 0 ] && [ "${code}" != 124 ] && echo yes)" yes
    if cat "${WORK}/busy.out" "${WORK}/busy.err" | grep --quiet --fixed-strings context_conflict; then
        pass "B: it says why (context_conflict)"
    else
        fail "B: it says why (context_conflict)" "$(cat "${WORK}/busy.out" "${WORK}/busy.err" | clean | tail -n 10)"
    fi
    note "B: the probe was asked for $(hits '/probe/?at=busy') times by the refused command"
    wait "${fetch_pid}"
    read -r STATUS TOOK < "${WORK}/b.status"
    BODY="$(cat "${WORK}/b.body")"
    said "B, the fetch"
    expect 200 "B: the fetch is answered with its result (no 202)"
    check "B: it read its page in one attempt" '.outcome == "ok" and (.attempts | length) == 1 and ((.dom_html // "") | contains("marker-b"))'
    equal "B: the site was asked once for it" "$(asked /b)" 1
    from_exit "B: through the persona's proxy" "$(page_from /b)"
    equal "B: the command left an audit event" "$(($(audits) - audits_before))" 1
else
    wait "${fetch_pid}"
    read -r STATUS TOOK < "${WORK}/b.status"
    BODY="$(cat "${WORK}/b.body")"
    not_met "B: the command while the fetch's page was on its way (the fetch ended first: HTTP ${STATUS}, $(value .outcome) $(value .reason))"
fi

# --- afterwards -----------------------------------------------------------

echo "==> afterwards"
equal "no self-test run of the persona failed" \
    "$(sql "SELECT count(*) FROM selftest_runs WHERE persona_id = '${target}' AND findings->>'verdict' = 'failed'")" 0
equal "the persona is active" "$(state_of_target)" "active ready=true"
fetch "http://page-c.test:8091/c" 3 "${AS_THE_PERSONA}"
keep c
expect 200 "the persona is asked for one more page"
check "and reads it" '.outcome == "ok" and ((.dom_html // "") | contains("marker-c"))'
note "context_conflict in kage's log: $(klog kage | grep --count --fixed-strings context_conflict) lines, in the sidecar's: $(klog "browser-${engine}" | grep --count --fixed-strings context_conflict)"
finish
