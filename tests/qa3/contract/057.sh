#!/usr/bin/env bash
# try: one sidecar is exchanged for 2.2.1's under a level 3 batch, and back two minutes later; kage is not touched
# needs: 2.2.1
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

SOFT='"behavior":{"scroll_depth":0.2,"dwell_ms":3000}'
OTHER_SAID='the sidecar speaks another contract than Kage'
AGAIN_SAID="the sidecar speaks Kage's contract again"

up || exit 3
# Every page of every name takes 8 s to come, so that there is a middle to meet.
page '{"path":"*","body":"<h1>Page</h1><p>A page with some words to read, and a few more after them.</p>","delay_ms":8000}' || exit 3

personas="$(cli persona list --json)"
count_of() { jq --arg e "$1" '[.personas[] | select(.ready and .engine == $e)] | length' <<< "${personas}"; }
# The engine with two of the three personas goes away: the harder case.
if [ "$(count_of firefox)" -ge 2 ]; then
    SWAP=firefox OTHER=chromium FAMILY='Firefox/' VAR=KAGE_BROWSER_FIREFOX_IMAGE
else
    SWAP=chromium OTHER=firefox FAMILY='Chrome/' VAR=KAGE_BROWSER_CHROMIUM_IMAGE
fi
must equal "two personas of ${SWAP} and one of ${OTHER}" "$(count_of "${SWAP}") $(count_of "${OTHER}")" "2 1"

attempts_line() { value '[.attempts[]? | "\(.n): \(.persona) \(.engine) \(.outcome) \(.reason) \(.total_ms) ms"] | join(" | ")'; }
answered() { note "$1: HTTP ${STATUS} after ${TOOK} s, $(value .outcome) $(value .reason); $(attempts_line)"; }
# said <message begins with>: how many lines of Kage's log say it.
said() { klog kage | jq --raw-input --compact-output --arg s "$1" 'fromjson? | select((.fields.message? // "") | startswith($s))' | jq --slurp length; }
said_lines() { klog kage | grep -F "$1" | cut -c 1-600; }
now() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
# from_swapped <path begins> [after] [before]: requests the site had from the exchanged engine. Not
# robots.txt and the level 0 page: Kage's own http client asks those, with an engine's name.
from_swapped() {
    pages_seen | jq --arg f "${FAMILY}" --arg p "$1" --arg a "${2:-0}" --arg b "${3:-9}" \
        '[.[] | select((.url | startswith($p)) and .url != "/robots.txt" and .url != "/plain" and ((.headers["user-agent"] // "") | contains($f)) and .at > ($a[0:23]) and .at < ($b[0:23]))] | length'
}
pending() { call GET "/v1/jobs/${JOB}"; value .items.pending; }
job_counts() { call GET "/v1/jobs/${JOB}"; note "the job: $(value '"\(.state) \(.items) paused \(.paused)"')"; }
image_of() { docker inspect --format '{{.Config.Image}}' "$(_container "$1")"; }
# exchange <tag>: the one sidecar is made anew from that image; nothing else is touched.
exchange() {
    setting "${VAR}=kage-browser-${SWAP}:$1"
    dc up --detach --no-deps --force-recreate --wait --wait-timeout 150 "browser-${SWAP}" >> "${OUT}/exchange.log" 2>&1 \
        || { note "compose up of browser-${SWAP}:$1 ended $?"; tail -n 15 "${OUT}/exchange.log"; }
}
cooling() { sql "SELECT p.engine, s.domain, s.last_outcome, s.cooldown_until FROM persona_domain_state s JOIN personas p ON p.id = s.persona_id WHERE s.cooldown_until > now()"; }
last_logs() {
    local one
    for one in kage "browser-${SWAP}" "browser-${OTHER}"; do
        echo "--- ${one}, its last lines"
        klog "${one}" | tail -n 40 | cut -c 1-600
    done
}

echo "==> before: the ordinary case on both engines, and a session on ${SWAP}"
for engine in "${SWAP}" "${OTHER}"; do
    fetch "http://page-f.test:8091/warm-${engine}" 3 "\"persona\":{\"engines\":[\"${engine}\"]},${SOFT}"
    answered "${engine}"
    if [ "$(value .outcome)" != ok ]; then last_logs; fi
    must check "before: a level 3 page with ${engine} is read at its first attempt" \
        ".outcome == \"ok\" and .persona.engine == \"${engine}\" and (.attempts | length) == 1"
done
call POST /v1/sessions "{\"id\":\"s057\",\"persona\":{\"engines\":[\"${SWAP}\"]},\"domain\":\"page-f.test\"}"
must expect 201 "before: a session is opened on ${SWAP}"
sticky="$(value .persona.id)"
fetch "http://page-f.test:8091/session-before" 3 "\"session_id\":\"s057\",${SOFT}"
must check "before: the session's persona reads its page" '.outcome == "ok"'
call GET /readyz '' ''
must check "before: ready, no sidecar of another contract" '.status == "ready" and .mismatched_sidecars == []'
kage_container="$(_container kage)"
other_container="$(_container "browser-${OTHER}")"

echo "==> the batch: 5 sites, 7 pages each, level 3"
urls="$(for s in a b c d e; do for n in 1 2 3 4 5 6 7; do echo "http://page-${s}.test:8091/b-${s}-${n}"; done; done | jq --raw-input . | jq --slurp --compact-output .)"
job "{\"type\":\"batch\",\"urls\":${urls},\"defaults\":{\"level\":3,${SOFT}}}"
must equal "the batch is accepted" "$([ -n "${JOB}" ] && echo yes)" yes

under_way() { [ "$(from_swapped /b-)" -ge 1 ]; }
until_true 240 "a page of the batch is asked of its site by a ${SWAP} persona" under_way
if [ "${HELD}" != true ]; then job_counts; last_logs; finish; fi
klog "browser-${SWAP}" > "${OUT}/sidecar-before-exchange.log"
cut_path="$(pages_seen | jq --raw-output --arg f "${FAMILY}" '[.[] | select((.url | startswith("/b-")) and ((.headers["user-agent"] // "") | contains($f)))] | last | .url')"
left="$(pending)"
must equal "the batch is under way when the sidecar is exchanged (pages left: ${left})" "$([ "${left}" -ge 1 ] && echo yes)" yes

echo "==> ${SWAP}: 2.2.1's sidecar in place of 3.0.0's, while ${cut_path} is on its way"
out_at="${SECONDS}"
exchange 2.2.1
must equal "the sidecar in place is 2.2.1's" "$(image_of "browser-${SWAP}")" "kage-browser-${SWAP}:2.2.1"
old_since="$(docker inspect --format '{{.State.StartedAt}}' "$(_container "browser-${SWAP}")")"

said_other() { [ "$(said "${OTHER_SAID}")" -ge 1 ]; }
until_true 100 "kage's log says that the sidecar speaks another contract" said_other
listed() { call GET /readyz '' ''; [ "$(value '.mismatched_sidecars | length')" = 1 ]; }
until_true 60 "/readyz lists the sidecar" listed
expect 200 "with 2.2.1's ${SWAP}: the server is still ready"
check "with 2.2.1's ${SWAP}: /readyz names it with both versions" \
    ".mismatched_sidecars == [{engine: \"${SWAP}\", sidecar_contract: \"1.11.0\", kage_contract: \"2.0.0\"}] and .checks.sidecar == true"

fetch "http://page-f.test:8091/gone" 3 "\"persona\":{\"engines\":[\"${SWAP}\"]},${SOFT}"
answered "a ${SWAP} page meanwhile"
check "a ${SWAP} page meanwhile ends provider_error other_contract" '.outcome == "provider_error" and .reason == "other_contract"'
fetch "http://page-f.test:8091/gone-session" 3 "\"session_id\":\"s057\",${SOFT}"
answered "the session's page meanwhile"
check "the session's page meanwhile ends provider_error other_contract" '.outcome == "provider_error" and .reason == "other_contract"'
equal "the site was asked for neither" "$(asked /gone) $(asked /gone-session)" "0 0"
fetch "http://page-f.test:8091/plain" 0
answered "a level 0 page meanwhile"
check "level 0 goes on meanwhile" '.outcome == "ok"'
note "cooling now: $(cooling)"
job_counts

# The slice: two minutes later, back again.
rest=$((120 - (SECONDS - out_at)))
if [ "${rest}" -gt 0 ]; then sleep "${rest}"; fi
job_counts
left="$(pending)"
if [ "${left}" -ge 1 ]; then pass "the batch is still under way when 3.0.0's sidecar comes back (pages left: ${left})"; else not_met "the batch was over before the sidecar came back"; fi

echo "==> ${SWAP}: 3.0.0's sidecar again"
klog "browser-${SWAP}" > "${OUT}/sidecar-2.2.1.log"
back_from="$(now)"
equal "2.2.1's sidecar made no browser ask a site anything" "$(from_swapped / "${old_since}" "${back_from}")" 0
exchange dev
must equal "the sidecar in place is 3.0.0's" "$(image_of "browser-${SWAP}")" "kage-browser-${SWAP}:dev"
said_again() { [ "$(said "${AGAIN_SAID}")" -ge 1 ]; }
until_true 100 "kage's log says that the sidecar speaks its contract again" said_again
cleared() { call GET /readyz '' ''; [ "$(value '.mismatched_sidecars | length')" = 0 ]; }
until_true 60 "/readyz lists no sidecar any more" cleared
check "back: ready, no sidecar of another contract" '.status == "ready" and .mismatched_sidecars == []'
note "cooling now: $(cooling)"

fetch "http://page-f.test:8091/back-session" 3 "\"session_id\":\"s057\",${SOFT}"
answered "the session, at once after the sidecar is back"
check "back: the session's persona reads again at its first attempt" \
    ".outcome == \"ok\" and .persona.id == \"${sticky}\" and (.attempts | length) == 1"

echo "==> the batch ends"
job_end "${JOB}" 1500
job_counts
check "the batch ended succeeded, all 35 pages" '.state == "succeeded" and .items.total == 35 and .items.succeeded == 35'

call GET "/v1/jobs/${JOB}/items?limit=200"
printf '%s' "${BODY}" > "${OUT}/items.json"
pages_seen > "${OUT}/site.json"
rows="$(jq --compact-output --slurpfile seen "${OUT}/site.json" --arg swap "${SWAP}" '[.items[] | (.url | sub("^http://[^/]+"; "")) as $path | (.result.attempts // []) as $a | {
        path: $path, state, outcome, error,
        asked: ([$seen[0][] | select(.url == $path)] | length),
        n: ($a | length),
        ok: ([$a[] | select(.outcome == "ok")] | length),
        sent: ([$a[] | select(.reason != "other_contract")] | length),
        cut: ([$a[] | select(.engine == $swap and .outcome != "ok" and .reason != "other_contract")] | length),
        trail: ([$a[] | "\(.engine) \(.persona) \(.outcome) \(.reason)"] | join(" > "))}]' "${OUT}/items.json")"
list() { jq --raw-output ".[] | select($1) | \"\(.path) \(.state) \(.error) asked \(.asked): \(.trail)\"" <<< "${rows}"; }
note "pages that took more than one attempt or request:"
list '.n != 1 or .asked != 1'
equal "there is an item for every page" "$(jq 'length' <<< "${rows}")" 35
equal "no page is lost: every item succeeded" "$(list '.state != "succeeded"')" ""
equal "every item was read once: one ok attempt, and its site was asked" "$(list '.ok != 1 or .asked < 1')" ""
equal "no site was asked oftener than the attempts that could send" "$(list '.asked > .sent')" ""
equal "a page was asked twice only where the exchange broke an attempt off" "$(list '.asked > 1 and .cut == 0')" ""
equal "no more pages were asked twice than two personas could have under way" "$(jq '[.[] | select(.asked > 1)] | length <= 2' <<< "${rows}")" true
equal "no item took more than three attempts" "$(list '.n > 3')" ""
equal "one request per page is stored" "$(sql "SELECT count(*), count(DISTINCT url) FROM requests WHERE job_id = '${JOB}'")" "35|35"
note "attempts that met the other contract: $(jq '[.[] | .trail | scan("other_contract")] | length' <<< "${rows}")"
note "the page on its way at the exchange: $(list ".path == \"${cut_path}\"")"

echo "==> after: both personas of ${SWAP}, at once"
for one in 1 2; do
    (
        site=a
        [ "${one}" = 2 ] && site=b
        fetch "http://page-${site}.test:8091/after-${one}" 3 "\"persona\":{\"engines\":[\"${SWAP}\"]},${SOFT}"
        printf '%s' "${BODY}" > "${OUT}/after-${one}.json"
    ) &
done
wait
for one in 1 2; do
    BODY="$(cat "${OUT}/after-${one}.json")"
    note "after ${one}: $(value .outcome) $(value .reason); $(attempts_line)"
    check "after: ${SWAP} page ${one} is read at its first attempt" ".outcome == \"ok\" and .persona.engine == \"${SWAP}\" and (.attempts | length) == 1"
done
if [ "$(value .persona.id "$(cat "${OUT}/after-1.json")")" != "$(value .persona.id "$(cat "${OUT}/after-2.json")")" ]; then
    pass "after: the two pages were read by the two personas of ${SWAP}"
else
    not_met "after: one persona read both pages, so the other was not tried"
fi
equal "after: no persona stays away from a site" "$(cooling)" ""
equal "after: all three personas are ready" "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" 3

equal "the log says once that the sidecar speaks another contract" "$(said "${OTHER_SAID}")" 1
equal "and once that it speaks Kage's again" "$(said "${AGAIN_SAID}")" 1
equal "the first names the engine and both versions" \
    "$(klog kage | jq --raw-input --compact-output --arg s "${OTHER_SAID}" 'fromjson? | select((.fields.message? // "") | startswith($s)) | .fields | [.engine, .sidecar_contract, .kage_contract]' | head -n 1)" \
    "[\"${SWAP}\",\"1.11.0\",\"2.0.0\"]"
said_lines 'the sidecar speaks'
equal "kage and the other sidecar were not touched" "$(_container kage) $(_container "browser-${OTHER}") $(restarts kage)" "${kage_container} ${other_container} 0"

if [ "${_failed}" -gt 0 ]; then last_logs; fi
finish
