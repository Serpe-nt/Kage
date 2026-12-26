#!/usr/bin/env bash
# try: the released 2.2.1 Chromium sidecar in place of this one, beside personas that exist and beside an empty database, and back
# needs: image:ghcr.io/serpe-nt/kage-browser-chromium@sha256:76567e4d7be52f4232878c9429d523962ca13ab712dd8509750b8ce4af1e3c51
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

OLD_IMAGE=ghcr.io/serpe-nt/kage-browser-chromium@sha256:76567e4d7be52f4232878c9429d523962ca13ab712dd8509750b8ce4af1e3c51
OLD_CONTRACT=1.11.0 # CONTRACT_SEMVER at the tag v2.2.1
NEW_CONTRACT=2.0.0
MISMATCH="[{\"engine\":\"chromium\",\"sidecar_contract\":\"${OLD_CONTRACT}\",\"kage_contract\":\"${NEW_CONTRACT}\"}]"
WORDS='<h1>Still here</h1><p>A page with some words to read, and a few more after them.</p>'
CHROMIUM='"persona":{"engines":["chromium"]}'
FIREFOX='"persona":{"engines":["firefox"]}'

pages() {
    local one
    for one in b-c b-f p-c p-f n1 n2 n3 n4 n5 l0 h-c f-c f-f f-n r-c; do
        page "{\"path\":\"/${one}\",\"body\":\"${WORDS}\"}" || exit 3
    done
}
wait_for() { # <seconds> <command ...>: 0 once it succeeds, 1 when it never did. Counts nothing.
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
attempts_line() { value '[.attempts[]? | "\(.n): \(.engine) \(.outcome) \(.reason) status \(.status) \(.total_ms) ms"] | join(" | ")'; }
said() { note "$1: HTTP ${STATUS} after ${TOOK} s; outcome $(value .outcome), reason $(value .reason), code $(value .code), retry_at $(value .retry_at); attempts: $(attempts_line)"; }
readyz() { CALL_LIMIT=10 call GET /readyz '' ''; }
names_mismatch() { readyz; [ "$(value '.mismatched_sidecars | length')" = 1 ]; }
names_none() { readyz; [ "$(value '.mismatched_sidecars | length')" = 0 ]; }
# (no pipe into grep --quiet: with pipefail the writer's broken pipe would read as "not said")
kage_says() { grep --quiet --fixed-strings "$1" <<< "$(klog kage)"; }
image_of() { docker inspect --format '{{.Config.Image}}' "$(_container browser-chromium)"; }
old_overlay() { printf 'services:\n  browser-chromium:\n    image: %s\n' "${OLD_IMAGE}" > "$(run_dir)/overlay-99-old-chromium.yaml"; }
sidecar_old() { old_overlay; recreate browser-chromium > "${OUT}/swap.log" 2>&1 || tail -n 20 "${OUT}/swap.log"; }
sidecar_new() { rm -f "$(run_dir)/overlay-99-old-chromium.yaml"; recreate browser-chromium > "${OUT}/swap.log" 2>&1 || tail -n 20 "${OUT}/swap.log"; }
# every request the sidecar that runs now logged, one "METHOD /path" a line
sidecar_was_asked() { klog browser-chromium | jq --raw-input --raw-output 'fromjson? | .fields.req? // empty | "\(.method) \(.url)"'; }
personas() { call GET /v1/admin/personas '' "$(admin)"; }
ready_of() { cli persona list --json | jq --arg engine "$1" '[.personas[] | select(.ready and (.engine == $engine or $engine == ""))] | length'; }
last_logs() {
    local one
    for one in kage browser-chromium browser-firefox; do
        echo "--- ${one}, its last lines"
        klog "${one}" | grep --invert-match --fixed-strings '/v1/health' | tail -n 40 | cut -c 1-600
    done
}
# read_page_by <what> <path> <url> <engine> [members]: ok at level 3 by that engine, first attempt, the site asked once.
read_page_by() {
    local what="$1" path="$2" before
    before="$(asked "${path}")"
    fetch "$3" 3 "${5:-}"
    said "${what}"
    check "${what}: ok, by a $4 persona, at the first attempt" ".outcome == \"ok\" and .persona.engine == \"$4\" and (.attempts | length) == 1"
    equal "${what}: the site was asked once" "$(($(asked "${path}") - before))" 1
}

up || exit 3
pages

echo "==> 1. everything of this release: the ordinary case"
must ready 240
read_page_by "before, pinned chromium" /b-c http://page-a.test:8091/b-c chromium "${CHROMIUM}"
must check "before: chromium reads a page" '.outcome == "ok"'
read_page_by "before, pinned firefox" /b-f http://page-b.test:8091/b-f firefox "${FIREFOX}"
must check "before: firefox reads a page" '.outcome == "ok"'
note "ready personas: $(ready_of chromium) chromium, $(ready_of firefox) firefox"

echo "==> 2. the chromium sidecar replaced by 2.2.1's while Kage runs"
sidecar_old
must equal "the container runs the released 2.2.1 image" "$(image_of)" "${OLD_IMAGE}"
must equal "and is healthy by its own check" "$(healthy browser-chromium && echo yes)" yes

wait_for 60 names_mismatch
note "/readyz: HTTP ${STATUS} ${BODY}"
expect 200 "/readyz stays 200: the firefox sidecar is of this release"
check "/readyz: ready, every check true, the chromium sidecar named with both versions" \
    ".status == \"ready\" and .checks == {database: true, persona: true, sidecar: true} and .mismatched_sidecars == ${MISMATCH}"
wait_for 150 kage_says 'speaks another contract than Kage'
line="$(klog kage | grep --fixed-strings 'speaks another contract than Kage' | head -n 1)"
equal "the log says so, with engine and both versions" \
    "$([[ "${line}" == *chromium* && "${line}" == *"${OLD_CONTRACT}"* && "${line}" == *"${NEW_CONTRACT}"* ]] && echo yes || echo "${line:-no such line}")" yes

before="$(asked /p-c)"
fetch http://page-a.test:8091/p-c 3 "${CHROMIUM}"
said "pinned chromium, the old sidecar"
expect 200 "pinned chromium: answered, not carried on as a job"
check "pinned chromium: provider_error, other_contract" '.outcome == "provider_error" and .reason == "other_contract"'
check "pinned chromium: one to three attempts, all chromium and other_contract, none saw a status" \
    '(.attempts | length) >= 1 and (.attempts | length) <= 3 and ([.attempts[] | .engine == "chromium" and .reason == "other_contract" and .status == null] | all) and .block == null'
equal "pinned chromium: the site was not asked" "$(($(asked /p-c) - before))" 0

read_page_by "pinned firefox, the old chromium beside it" /p-f http://page-b.test:8091/p-f firefox "${FIREFOX}"

# No engine named. Which persona is drawn first is chance: up to five new
# sites, until one of them was given to a chromium persona first.
met=0 n=0
for site in page-c page-d page-e page-f page-a; do
    n=$((n + 1))
    before="$(asked "/n${n}")"
    fetch "http://${site}.test:8091/n${n}" 3
    said "no engine named, site ${n}"
    check "no engine, site ${n}: ok by firefox, at most three attempts, those before it chromium other_contract" \
        '.outcome == "ok" and .persona.engine == "firefox" and (.attempts | length) <= 3 and .attempts[-1].engine == "firefox" and ([.attempts[:-1][] | .engine == "chromium" and .reason == "other_contract"] | all)'
    equal "no engine, site ${n}: the site was asked once" "$(($(asked "/n${n}") - before))" 1
    if [ "$(value '[.attempts[]? | select(.reason == "other_contract")] | length')" -ge 1 ]; then met=$((met + 1)); fi
    if [ "${met}" -ge 1 ] && [ "${n}" -ge 3 ]; then break; fi
done
if [ "${met}" -ge 1 ]; then pass "an unpinned fetch met the old sidecar first (${met} of ${n})"; else not_met "no unpinned fetch was given to a chromium persona first"; fi

before="$(asked /l0)"
fetch http://page-b.test:8091/l0 0
said "level 0"
check "level 0 goes on" '.outcome == "ok"'
equal "level 0: the site was asked once" "$(($(asked /l0) - before))" 1
check "no page of this part was asked for by a Chrome" \
    '[.[] | select(.url | test("^/(p-c|p-f|n[1-5]|l0)$")) | .headers["user-agent"] // "" | contains("Chrome/")] | any | not' "$(pages_seen)"

# Nothing of it is held against anybody.
personas
check "the chromium personas are as before: active, not cooling, not retired" \
    '[.personas[] | select(.engine == "chromium")] | length >= 1 and all(.state == "active" and .cooling_reason == null and .retired_at == null)'
old_one="$(value '[.personas[] | select(.engine == "chromium" and .retired_at == null)][0].id // empty')"
for id in $(value '.personas[] | select(.engine == "chromium") | .id'); do
    call GET "/v1/admin/personas/${id}" '' "$(admin)"
    check "a chromium persona cools on no site for it" '.id != null and (.cooldowns // []) == []'
done
call GET /v1/admin/proxies '' "$(admin)"
check "every proxy is healthy" '(.proxies | length) == 3 and ([.proxies[].state] | all(. == "healthy"))'
call GET /v1/policies/domains/page-a.test
check "the site is not paused" '.paused_until == null'

echo "==> an administrator's requests for a chromium persona"
CALL_LIMIT=200 call POST "/v1/admin/personas/${old_one}/selftest" '{}' "$(admin)"
note "selftest: HTTP ${STATUS} $(head -c 700 <<< "${BODY}")"
call GET "/v1/admin/personas/${old_one}" '' "$(admin)"
check "after the self-test that could not run, the persona does not cool" '.state == "active" and .cooling_reason == null'

call POST "/v1/admin/personas/${old_one}/regenerate" '' "$(admin)"
note "regenerate: HTTP ${STATUS} $(head -c 700 <<< "${BODY}")"
if [ "${STATUS}" = 200 ]; then
    not_met "regenerate was not refused: the new persona was drawn as $(value .engine)"
else
    problem 503 unavailable "regenerate is refused"
    check "it says why: other_contract, with both versions" \
        ".reason == \"other_contract\" and (tostring | contains(\"${OLD_CONTRACT}\") and contains(\"${NEW_CONTRACT}\"))"
    call GET "/v1/admin/personas/${old_one}" '' "$(admin)"
    check "a regenerate that was refused leaves the persona as it was (not retired)" '.retired_at == null'
fi

asked_of_old="$(sidecar_was_asked)"
note "what the old sidecar was asked:"; sort <<< "${asked_of_old}" | uniq --count
if grep --quiet --fixed-strings '/v1/health' <<< "${asked_of_old}"; then
    equal "the old sidecar was asked to make or upgrade no persona, to open no context, and for no visit" \
        "$(grep --extended-regexp '^POST /v1/(personas/.*|contexts)$|/(navigate|flow|selftest)$' <<< "${asked_of_old}" | head -n 5)" ""
else
    not_met "the old sidecar's log names no request at all, so it proves nothing"
fi

echo "==> this release's sidecar again, Kage untouched"
sidecar_new
must equal "the container runs this release's image again" "$([ "$(image_of)" != "${OLD_IMAGE}" ] && echo yes)" yes
wait_for 60 names_none
check "/readyz names no sidecar any more" '.status == "ready" and .mismatched_sidecars == []'
wait_for 150 kage_says "speaks Kage's contract again"
equal "the log says it is Kage's again" "$(kage_says "speaks Kage's contract again" && echo yes)" yes
must ready 240
read_page_by "healed, pinned chromium" /h-c http://page-c.test:8091/h-c chromium "${CHROMIUM}"
equal "Kage was not restarted" "$(restarts kage)" 0
[ "${_failed}" -eq 0 ] || last_logs

echo "==> 3. an empty database beside the 2.2.1 sidecar, as an upgrade from 2.x that left it behind"
keep_logs
dc down > /dev/null 2>&1
docker volume rm "qa-${WORLD}_pgdata" "qa-${WORLD}_personas" "qa-${WORLD}_artifacts" > /dev/null
old_overlay
dc up --detach --wait --wait-timeout 300 > "${OUT}/fresh.log" 2>&1 || { tail -n 30 "${OUT}/fresh.log"; fail "Kage comes up on an empty database beside the old sidecar"; last_logs; finish; }
admin_key
client_key || exit 3
quick
pages
must equal "the container runs the released 2.2.1 image" "$(image_of)" "${OLD_IMAGE}"
must equal "the database is a new one" "$(sql 'SELECT count(*) FROM requests')" 0

# every proxy has a ready persona, or was refused one
failed_proxies() { klog kage | grep --fixed-strings 'cannot generate a persona' | jq --raw-input --raw-output 'fromjson? | .fields.proxy' | sort -u | grep -c .; }
settled() { [ $(($(ready_of "") + $(failed_proxies))) -ge 3 ]; }
until_true 240 "each of the three proxies has a ready persona or was refused one" settled
# Every sweep draws anew for a proxy without one, so a refused address can get a firefox persona later.
has_firefox() { [ "$(ready_of firefox)" -ge 1 ]; }
wait_for 200 has_firefox
firefox="$(ready_of firefox)"
note "ready personas: $(ready_of chromium) chromium, ${firefox} firefox; proxies refused a persona: $(failed_proxies)"
equal "no chromium persona was made by the old sidecar" "$(cli persona list --json | jq '[.personas[] | select(.engine == "chromium")] | length')" 0

wait_for 60 names_mismatch
note "/readyz: HTTP ${STATUS} ${BODY}"
check "/readyz names the chromium sidecar with both versions" ".mismatched_sidecars == ${MISMATCH} and .checks.sidecar == true"
if [ "${firefox}" -ge 1 ]; then expect 200 "with a firefox persona Kage is ready"; else
    expect 503 "with no persona at all Kage is not ready"
fi
wait_for 150 kage_says 'speaks another contract than Kage'
equal "the log says so" "$(kage_says 'speaks another contract than Kage' && echo yes)" yes

without=$((3 - $(ready_of "")))
if [ "${without}" -ge 1 ]; then
    told="SELECT count(DISTINCT subject_id) FROM health_events WHERE kind = 'persona_generation_failed' AND details->>'message' LIKE '%${OLD_CONTRACT}%' AND details->>'message' LIKE '%${NEW_CONTRACT}%'"
    all_told() { [ "$(sql "${told}")" -ge "${without}" ]; }
    wait_for 90 all_told
    alerted="$(sql "${told}")"
    note "proxies without a persona: ${without}; proxies with such an alert: ${alerted}"
    equal "the proxies without a persona have an alert that names both versions" "$([ "${alerted}" -ge "${without}" ] && echo yes)" yes
else
    not_met "no proxy was left without a persona"
fi

before="$(asked /f-c)"
fetch http://page-a.test:8091/f-c 3 "${CHROMIUM}"
said "empty database, pinned chromium"
expect 200 "pinned chromium: answered, not carried on as a job"
check "pinned chromium: provider_error, no_persona or other_contract" \
    '.outcome == "provider_error" and (.reason == "no_persona" or .reason == "other_contract")'
equal "pinned chromium: the site was not asked" "$(($(asked /f-c) - before))" 0

if [ "${firefox}" -ge 1 ]; then
    read_page_by "empty database, pinned firefox" /f-f http://page-b.test:8091/f-f firefox "${FIREFOX}"
    before="$(asked /f-n)"
    fetch http://page-c.test:8091/f-n 3
    said "empty database, no engine named"
    check "no engine named: ok, by firefox" '.outcome == "ok" and .persona.engine == "firefox"'
    equal "no engine named: the site was asked once" "$(($(asked /f-n) - before))" 1
else
    not_met "the empty database drew no firefox persona, so nothing could be read at level 3"
fi

asked_of_old="$(sidecar_was_asked)"
note "what the old sidecar was asked:"; sort <<< "${asked_of_old}" | uniq --count
if grep --quiet --fixed-strings '/v1/health' <<< "${asked_of_old}"; then
    equal "the old sidecar was asked for its health and its metrics and nothing else" \
        "$(grep --invert-match --extended-regexp '^GET /v1/(health|metrics)$|^$' <<< "${asked_of_old}" | head -n 5)" ""
else
    not_met "the old sidecar's log names no request at all, so it proves nothing"
fi

echo "==> 4. this release's sidecar on that database, Kage untouched"
sidecar_new
wait_for 60 names_none
check "/readyz names no sidecar any more" '.mismatched_sidecars == []'
must ready 300
equal "a chromium persona was made now" "$([ "$(ready_of chromium)" -ge 1 ] && echo yes)" yes
read_page_by "empty database healed, pinned chromium" /r-c http://page-e.test:8091/r-c chromium "${CHROMIUM}"

[ "${_failed}" -eq 0 ] || last_logs
finish
