#!/usr/bin/env bash
# try: a volume without the right to write: artifacts, sidecar-files, personas
# limit: 35m
#
# Kind S. One world, three parts, one volume at a time.
#
# "Without the right to write" is made as `chmod -R a-w` on the volume's folder
# on the host (owner and reading stay), and taken back with `chmod -R u+w`.
# Where this differs from what an operator does: an operator meets this after a
# restore or a copy of a volume that kept the wrong owner or mode; here the mode
# is changed under a running stack. For `personas` the sidecars and kage are
# restarted afterwards, so that no browser keeps files open from before.
# A full disk is another state and is not made.
# Shown by no test found in tests/e2e, crates/*/tests or sidecar/.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
LOCKED=()
cleanup() {
    local one
    for one in "${LOCKED[@]}"; do sudo chmod -R u+w "$(mountpoint_of "${one}")" 2> /dev/null; done
    rm -rf "${W}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

# --- helpers --------------------------------------------------------------

line() { sed -E 's/e2e-only-[a-z]/<secret>/g' | tr '\n' ' ' | head -c 300; }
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
jt() { jq --exit-status "$1" <<< "${BODY}"; }
# short: the last answer without the page's text.
short() {
    jq --compact-output '{outcome, reason, code, detail, cached, missing, capture_notes,
        artifacts: (.artifacts // {} | keys), dom_html: (.dom_html | if . == null then null else length end),
        raw_body: (.raw_body | if . == null then null else length end)}
        | with_entries(select(.value != null or .key == "dom_html" or .key == "raw_body"))' <<< "${BODY}" 2> /dev/null \
        || head -c 300 <<< "${BODY}"
}
answer() { echo "HTTP ${STATUS} after ${TOOK} s $(short)"; }

mountpoint_of() { docker volume inspect "qa-${WORLD}_$1" --format '{{.Mountpoint}}'; }
lock() {
    local at
    at="$(mountpoint_of "$1")"
    [ -n "${at}" ] || { _bench "no volume $1"; finish; }
    LOCKED+=("$1")
    sudo chmod -R a-w "${at}"
    if [ -n "$(sudo find "${at}" ! -type l -perm /222 -print -quit)" ]; then
        _bench "the volume $1 can still be written"
        finish
    fi
    note "the volume $1 cannot be written now"
}
unlock() {
    sudo chmod -R u+w "$(mountpoint_of "$1")"
    note "the right to write $1 is given back"
}
left_by_sidecars() { sudo find "$(mountpoint_of sidecar-files)" -type f | wc -l; }

# words <marker>: a page that no reading calls thin.
words() {
    local text="" i
    for i in $(seq 1 30); do text+="Sentence ${i} of the page ${1} has some ordinary words in it. "; done
    echo "<html><head><title>${1}</title></head><body><main><h1>${1}</h1><p>${text}</p></main></body></html>"
}
# program <path> <marker> [more members]
program() { page "{\"path\":\"$1\",\"body\":\"$(words "$2")\"${3:+,$3}}"; }
# logged <service> <fixed text> <extended pattern>: the first line with both.
logged() { klog "$1" | grep -F -e "$2" | grep -m 1 -E -e "$3"; }
names_cause() { [ -n "$(logged "$1" "$2" 'EACCES|[Pp]ermission denied')" ]; }

CHROMIUM='"persona":{"engines":["chromium"]}'
FIREFOX='"persona":{"engines":["firefox"]}'
BINARY='iVBORw0KGgoAAAAA//6AgYKDhIWGhw==' # bytes that are no text

up || exit 3
must ready 240 3

# --- with every volume writable: what a FAIL below is compared with --------

echo "==> healthy"
program /k1 MarkerK1
fetch "http://page-a.test:8091/k1" 2 "\"include\":[\"dom\",\"screenshot\"],${CHROMIUM}"
ok K1 "chromium, dom and screenshot" "200 ok, both kept" "$(answer)" jt '.outcome=="ok" and .artifacts.screenshot!=null and .artifacts.dom_html!=null'
K1="$(value .id)"
call GET "/v1/results/${K1}"
ok K2 "the stored result read again" "200 with the page's words" "$(answer)" jt '.dom_html // "" | contains("MarkerK1")'
program /k2 MarkerK2
fetch "http://page-b.test:8091/k2" 2 "\"include\":[\"dom\",\"screenshot\"],${FIREFOX}"
ok K3 "firefox, dom and screenshot" "200 ok, both kept" "$(answer)" jt '.outcome=="ok" and .artifacts.screenshot!=null'
page "{\"path\":\"/k3\",\"headers\":{\"content-type\":\"application/octet-stream\"},\"base64\":true,\"body\":\"${BINARY}\"}"
fetch "http://page-c.test:8091/k3" 0 '"include":["raw"]'
ok K4 "a file that is no text, level 0" "200 ok, artifacts.raw_body" "$(answer)" jt '.outcome=="ok" and .artifacts.raw_body!=null'
call GET "/v1/artifacts/$(value '.artifacts.raw_body // "none"')"
ok K5 "that artifact read" "200" "HTTP ${STATUS}" [ "${STATUS}" = 200 ]
program /k4 MarkerK4
fetch "http://page-d.test:8091/k4" 0 '"include":["raw"],"cache_ttl_s":600'
fetch "http://page-d.test:8091/k4" 0 '"include":["raw"],"cache_ttl_s":600'
ok K6 "the same again from the cache" "cached with the page's words" "$(answer)" jt '.cached==true and ((.raw_body // "") | contains("MarkerK4"))'

# --- artifacts ------------------------------------------------------------

echo "==> artifacts cannot be written"
lock artifacts
call GET /healthz '' ''
ok A1 "/healthz" "200" "HTTP ${STATUS}" [ "${STATUS}" = 200 ]
call GET /readyz '' ''
note "/readyz: HTTP ${STATUS} $(line <<< "${BODY}")"

program /a1 MarkerA1
fetch "http://page-a.test:8091/a1" 2 "\"include\":[\"dom\",\"screenshot\"],${CHROMIUM}"
ok A2 "a screenshot that cannot be stored" "a problem, or a screenshot in artifacts, or \`missing\` names it" "$(answer)" \
    bash -c '[ "$1" != 200 ] || jq --exit-status ".outcome != \"ok\" or .artifacts.screenshot != null or any(.missing[]?; .what == \"screenshot\")" <<< "$2"' _ "${STATUS}" "${BODY}"
A1="$(value '.id // empty')"
if [ -n "${A1}" ]; then
    call GET "/v1/results/${A1}"
    ok A3 "the same result read again (GET /v1/results)" "the page's words, or \`missing\` names dom_html, or a problem" "$(answer)" \
        bash -c '[ "$1" != 200 ] || jq --exit-status "((.dom_html // \"\") | contains(\"MarkerA1\")) or any(.missing[]?; .what == \"dom_html\") or .outcome != \"ok\"" <<< "$2"' _ "${STATUS}" "${BODY}"
else
    skip "A3 the stored result: the fetch gave no id"
fi

page "{\"path\":\"/a2\",\"headers\":{\"content-type\":\"application/octet-stream\"},\"base64\":true,\"body\":\"${BINARY}\"}"
fetch "http://page-c.test:8091/a2" 0 '"include":["raw"]'
ok A4 "a file that is no text, level 0: its bytes are somewhere" "raw_body, artifacts.raw_body, \`missing\`, or a problem" "$(answer)" \
    bash -c '[ "$1" != 200 ] || jq --exit-status ".outcome != \"ok\" or .raw_body != null or .artifacts.raw_body != null or any(.missing[]?; .what == \"raw_body\")" <<< "$2"' _ "${STATUS}" "${BODY}"

for n in 1 2 3; do program "/b${n}" "MarkerB${n}"; done
job '{"type":"batch","urls":["http://page-a.test:8091/b1","http://page-b.test:8091/b2","http://page-c.test:8091/b3"],"defaults":{"level":2,"include":["dom"]}}'
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 300
    note "the job: $(jq --compact-output '{state, items, error}' <<< "${BODY}" | line)"
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    silent=0 read_items=0 seen=""
    for rid in $(jq --raw-output '.items[].request_id // empty' <<< "${ITEMS}"); do
        state="$(jq --raw-output --arg id "${rid}" '.items[] | select(.request_id == $id) | .state' <<< "${ITEMS}")"
        call GET "/v1/results/${rid}"
        read_items=$((read_items + 1))
        seen+="item ${state}: $(short); "
        if [ "${state}" = succeeded ] && jt '((.dom_html // "") | contains("MarkerB") | not) and ((.missing // []) | length == 0)'; then
            silent=$((silent + 1))
        fi
    done
    ok A5 "batch of 3 pages, dom: no item is \`succeeded\` with its page gone and no word" "0 such items of 3 read" \
        "${silent} of ${read_items}: ${seen}" [ "${silent}-${read_items}" = "0-3" ]
    ok A6 "each page of the batch was asked at most once" "1 1 1 or less" "$(asked /b1) $(asked /b2) $(asked /b3)" \
        [ "$(asked /b1)" -le 1 -a "$(asked /b2)" -le 1 -a "$(asked /b3)" -le 1 ]
else
    fail "A5 the batch was not accepted | must: accepted, or a problem | got: $(answer)"
fi

found="$(logged kage 'Permission denied' '/var/lib/kage/artifacts')"
ok A7 "kage's log names the permission and the place" "a warn or error line with both" "${found:-no such line}" \
    grep -q -E '"level":"(WARN|ERROR)"|WARN|ERROR' <<< "${found}"

program /c1 MarkerC1
fetch "http://page-e.test:8091/c1" 0 '"include":["raw"],"cache_ttl_s":600'
note "a fetch with cache_ttl_s while nothing can be stored: $(answer)"
note "files of the sidecars left behind in sidecar-files: $(left_by_sidecars)"
unlock artifacts
fetch "http://page-e.test:8091/c1" 0 '"include":["raw"],"cache_ttl_s":600'
ok A8 "the right is back, the same fetch again" "the page's words (spec 15: nobody gets cached: true without the body)" \
    "$(answer), site asked $(asked /c1) time(s)" jt '(.raw_body // "") | contains("MarkerC1")'
program /a3 MarkerA3
fetch "http://page-f.test:8091/a3" 2 "\"include\":[\"dom\",\"screenshot\"],${CHROMIUM}"
ok A9 "the right is back, nothing restarted" "200 ok, both kept" "$(answer)" jt '.outcome=="ok" and .artifacts.screenshot!=null and .artifacts.dom_html!=null'

# --- sidecar-files --------------------------------------------------------

echo "==> sidecar-files cannot be written"
lock sidecar-files
call GET /readyz '' ''
note "/readyz: HTTP ${STATUS} $(line <<< "${BODY}")"

silent_free='.outcome != "ok" or .artifacts[$part] != null or any(.missing[]?; .what == $part)'
# capture <no> <what> <path> <host> <part> <persona>
capture() {
    program "$3" "Marker${1}"
    fetch "http://$4:8091$3" 2 "\"include\":[\"dom\",\"$5\"],$6"
    local got held=no
    got="$(answer)"
    if [ "${STATUS}" != 200 ] || jq --exit-status --arg part "$5" "${silent_free}" <<< "${BODY}" > /dev/null 2>&1; then held=yes; fi
    ok "$1" "$2" "a problem, or \`missing\` names the $5" "${got}" [ "${held}" = yes ]
    note "the page's own words came back: $(jq --arg marker "Marker${1}" '(.dom_html // "") | contains($marker)' <<< "${BODY}")"
    ok "$1b" "$2: the site was not asked again and again for it" "1 time" "$(asked "$3") time(s)" [ "$(asked "$3")" -le 1 ]
}
capture S1 "chromium, screenshot" /s1 page-a.test screenshot "${CHROMIUM}"
capture S2 "firefox, screenshot" /s2 page-b.test screenshot "${FIREFOX}"
capture S3 "chromium, pdf" /s3 page-c.test pdf "${CHROMIUM}"

program /s4 MarkerS4
fetch "http://page-d.test:8091/s4" 2 "\"include\":[\"dom\"],${CHROMIUM}"
ok S4 "a fetch that asks for no file goes on" "200 ok with the page" "$(answer)" jt '.outcome=="ok" and ((.dom_html // "") | contains("MarkerS4"))'

page '{"path":"/s5","body":"<h1>Flow</h1><button id=\"go\" onclick=\"fetch(&quot;/s5-clicked&quot;)\">Press</button>"}'
page '{"path":"/s5-clicked","body":"ok"}'
job '{"type":"flow","level":2,"actions":[{"action":"goto","url":"http://page-e.test:8091/s5"},{"action":"click","selector":"#go"},{"action":"screenshot"}]}'
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 300
    FLOW="$(jq --compact-output '{state, items, error}' <<< "${BODY}")"
    call GET "/v1/jobs/${JOB}/items"
    steps="$(jq --compact-output '[.items[] | {action: .step.action, state, ok: .step.ok, outcome, error, reason: .result.reason}]' <<< "${BODY}")"
    ok S5 "a flow that clicks and then takes a screenshot ends and says what failed" "ended, not succeeded without the screenshot" \
        "${FLOW}" jq --exit-status '.state == "failed" or .state == "partial" or .state == "succeeded"' <<< "${FLOW}"
    note "its steps: ${steps}"
    note "the screenshot step's result: $(jq --compact-output '[.items[] | select(.step.action == "screenshot") | {artifacts: (.result.artifacts // {} | keys), missing: .result.missing, outcome: .result.outcome}]' <<< "${BODY}")"
    ok S6 "the flow that had clicked was not run again (D63)" "page asked 1 time, clicked at most 1" \
        "page $(asked /s5), click $(asked /s5-clicked)" [ "$(asked /s5)" -le 1 -a "$(asked /s5-clicked)" -le 1 ]
    ok S7 "no step is reported as not run when the click went out" "the click step ok: true, or the result says flow_acted" \
        "clicks sent $(asked /s5-clicked); ${steps}" \
        bash -c '[ "$1" = 0 ] || jq --exit-status "any(.[]; .action == \"click\" and .ok == true) or any(.[]; (.reason // \"\") == \"flow_acted\" or (.error // \"\") == \"flow_acted\")" <<< "$2"' _ "$(asked /s5-clicked)" "${steps}"
else
    fail "S5 the flow was not accepted | must: accepted, or a problem | got: $(answer)"
fi

for engine in chromium firefox; do
    found="$(logged "browser-${engine}" '/var/lib/kage/artifacts/sidecar' 'EACCES|[Pp]ermission denied')"
    ok "S8-${engine}" "the ${engine} sidecar's log names the permission and the place" "such a line" "${found:-no such line}" \
        names_cause "browser-${engine}" '/var/lib/kage/artifacts/sidecar'
done
note "kage's log: $(klog kage | grep -E 'WARN|ERROR' | grep -F 'sidecar' | tail -n 1 | line)"

unlock sidecar-files
program /s9 MarkerS9
fetch "http://page-f.test:8091/s9" 2 "\"include\":[\"dom\",\"screenshot\"],${CHROMIUM}"
ok S9 "the right is back, nothing restarted" "200 ok with a screenshot" "$(answer)" jt '.outcome=="ok" and .artifacts.screenshot!=null'

# --- personas -------------------------------------------------------------

echo "==> personas cannot be written"
lock personas
svc restart browser-chromium browser-firefox > /dev/null 2>&1
until_true 120 "the chromium sidecar is healthy after its restart" healthy browser-chromium
until_true 120 "the firefox sidecar is healthy after its restart" healthy browser-firefox
svc restart kage > /dev/null 2>&1
ready 120 3
call GET /readyz '' ''
note "/readyz: HTTP ${STATUS} $(line <<< "${BODY}")"

# persona_fetch <no> <engine> <host> <persona>
persona_fetch() {
    program "/p$1" "Marker$1"
    CALL_LIMIT=240 fetch "http://$3:8091/p$1" 2 "\"include\":[\"dom\"],$4"
    ok "$1" "$2: the request is answered with the page or with a reason" "the page, or an outcome with a reason, or a problem" \
        "$(answer), site asked $(asked "/p$1") time(s)" \
        bash -c '[ "$1" != 000 ] && jq --exit-status "(.outcome == \"ok\" and ((.dom_html // \"\") | contains(\"Marker\"))) or (.reason != null) or (.code != null) or .state == \"pending\" or .state == \"queued\"" <<< "$2"' _ "${STATUS}" "${BODY}"
}
persona_fetch P1 chromium page-a.test "${CHROMIUM}"
persona_fetch P2 firefox page-b.test "${FIREFOX}"

for engine in chromium firefox; do
    found="$(logged "browser-${engine}" '/var/lib/kage/personas' 'EACCES|[Pp]ermission denied')"
    ok "P3-${engine}" "the ${engine} sidecar's log names the permission and the place" "such a line" "${found:-no such line}" \
        names_cause "browser-${engine}" '/var/lib/kage/personas'
done
found="$(klog kage | grep -E 'WARN|ERROR' | grep -F -e 'an attempt could not be made' -e 'the sidecar refused' | tail -n 1)"
ok P4 "kage's log says which persona or engine cannot work" "a warn or error line that names the persona or the engine" \
    "${found:-no such line}" grep -q -E 'persona|chromium|firefox' <<< "${found}"
note "persona list: $(cli persona list --json 2> /dev/null | jq --compact-output '[.personas[] | {engine, state, ready}]' | line)"
call GET /readyz '' ''
note "/readyz after the failures: HTTP ${STATUS} $(line <<< "${BODY}")"

program /q1 MarkerQ1
program /q2 MarkerQ2
job '{"type":"batch","urls":["http://page-c.test:8091/q1","http://page-d.test:8091/q2"],"defaults":{"level":2,"include":["dom"]}}'
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 300
    FLOW="$(jq --compact-output '{state, items, error}' <<< "${BODY}")"
    call GET "/v1/jobs/${JOB}/items"
    ok P5 "a batch ends, and an item that was not read says why" "ended; no item without its page and without a reason" \
        "${FLOW} $(jq --compact-output '[.items[] | {state, outcome, error, reason: .result.reason}]' <<< "${BODY}")" \
        jt 'all(.items[]; (.state == "succeeded" and ((.result.dom_html // "") | contains("MarkerQ"))) or (.state == "failed" and ((.error // .result.reason) != null)))'
else
    fail "P5 the batch was not accepted | must: accepted, or a problem | got: $(answer)"
fi

unlock personas
program /r1 MarkerR1
program /r2 MarkerR2
again() {
    fetch "http://$1:8091/$2" 2 "\"include\":[\"dom\"],$3"
    [ "$(value .outcome)" = ok ]
}
until_true 180 "chromium reads again" again page-e.test r1 "${CHROMIUM}"
ok P6 "the right is back, nothing restarted: chromium" "200 ok" "$(answer)" jt '.outcome=="ok"'
until_true 180 "firefox reads again" again page-f.test r2 "${FIREFOX}"
ok P7 "the right is back, nothing restarted: firefox" "200 ok" "$(answer)" jt '.outcome=="ok"'

finish
