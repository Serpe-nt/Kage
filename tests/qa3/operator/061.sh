#!/usr/bin/env bash
# try: each policy file edited rightly while Kage runs: in force by itself, logged, answered by reload; a page under way untouched
# needs: outside
# limit: 40m
#
# Kind S. Parts A to G run in the bench's world, whose policy directory is a
# folder of the host mounted over /etc/kage/policies. Part H types README.md's
# install (the shipped compose file) and edits policies/domains.yaml of the
# clone, as docs/runbooks/block-report.md says it is done.
#
# No document names a time: 30 s is the try's own limit, and each check prints
# what it took. The edits are saved in the ways editors save: appended and
# written in place, a temporary file renamed over, the original moved away
# first (vim).
#
# Left out, shown already: an invalid or emptied file (crates/kage-api/tests/admin.rs,
# unit tests of crates/kage-core/src/policy/store.rs); a domain added and read
# back through POST reload (tests/e2e/api.sh).
#
# Where part H differs from the documents: the tag is v3.0.0; the bench leaves
# out building and pulling; the edit is made with `>>`, not an editor.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
trap 'jobs -p | xargs -r kill 2> /dev/null; rm -rf "${W}"' EXIT
trap 'exit 143' TERM INT

LIMIT=30
T0=0
now() { date +%s.%N; }
since() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.1f", b - a }'; }

# is <no> <what> <got> <wanted> [detail]
is() {
    if [ "$3" = "$4" ]; then pass "$1 $2 | must: $4 | got: $3"; else fail "$1 $2 | must: $4 | got: $3" "${5:-}"; fi
}
answer() { echo "HTTP ${STATUS} $(value '.code // .outcome // empty')"; }

reload_lines() { klog kage | grep --count 'policies reloaded'; }
last_reload() { klog kage | grep 'policies reloaded' | tail -n 1; }
# logged <lines before> <key> <value> ...: a new reload line with those numbers.
logged() {
    local before="$1" line
    shift
    [ "$(reload_lines)" -gt "${before}" ] || return 1
    line="$(last_reload)"
    while [ "$#" -ge 2 ]; do
        grep --quiet --extended-regexp "\"?$1\"?[=:] ?$2([^0-9]|\$)" <<< "${line}" || return 1
        shift 2
    done
}
# preview <host> <jq expression>: true of the policy preview.
preview() {
    call GET "/v1/policies/domains/$1"
    [ "${STATUS}" = 200 ] && [ "$(jq "$2" <<< "${BODY}" 2> /dev/null)" = true ]
}
# soon <no> <what> <command ...>: true within LIMIT seconds of T0's edit.
soon() {
    local no="$1" what="$2" end=$((SECONDS + LIMIT))
    shift 2
    until "$@" > /dev/null 2>&1; do
        if [ "${SECONDS}" -ge "${end}" ]; then
            fail "${no} ${what} | must: within ${LIMIT} s | got: not after ${LIMIT} s" "last reload line: $(last_reload)"$'\n'"last answer: ${STATUS} ${BODY:0:600}"
            return 1
        fi
        sleep 0.3
    done
    pass "${no} ${what} | must: within ${LIMIT} s | got: after $(since "${T0}") s"
}
# read3 <url>: a level 3 fetch, followed to its result when carried on as a job.
read3() {
    fetch "$1" 3 '"timeout_ms":90000,"max_retries":0'
    if [ "${STATUS}" = 202 ]; then
        local id job
        id="$(value '.id // empty')"
        job="$(value '.job_id // empty')"
        job_end "${job}" 300 > /dev/null
        call GET "/v1/results/${id}"
    fi
}

# --- the world --------------------------------------------------------------

up || exit 3
P="$(policies)"
for file in domains.yaml pacing-profiles.yaml block-signatures.yaml consent-dialogs.yaml; do
    cp "${P}/${file}" "${W}/${file}.orig" || exit 3
done
started="$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage)")"

echo "==> A0: the reload call, its answer and who may make it"
call POST /v1/admin/policies/reload '' "$(admin)"
D0="$(value .domains)" P0="$(value .pacing_profiles)" S0="$(value .signature_rules)" C0="$(value .consent_platforms)"
is A0a "the reload's status" "${STATUS}" 200
is A0b "domains, as the file has entries" "${D0}" "$(grep --count --extended-regexp '^  [a-z0-9.-]+: \{' "${P}/domains.yaml")"
is A0c "pacing_profiles, as the file has" "${P0}" "$(grep --count --extended-regexp '^[a-z_]+:$' "${P}/pacing-profiles.yaml")"
is A0d "signature_rules, as the file has" "${S0}" "$(grep --count --extended-regexp '^  - id: ' "${P}/block-signatures.yaml")"
is A0e "consent_platforms, as the file has" "${C0}" "$(grep --count --extended-regexp '^  - (\{ *)?id: ' "${P}/consent-dialogs.yaml")"
call POST /v1/admin/policies/reload '' ''
is A0f "reload without a key" "${STATUS}" 401
call POST /v1/admin/policies/reload ''
is A0g "reload with a key that is no admin's" "${STATUS}" 403

page '{"path":"/a","body":"<h1>Page A</h1><p>A page with a few plain words to read, nothing more.</p>"}'

echo "==> A: a floor appended to domains.yaml"
fetch http://page-a.test:8091/a 0
is A1 "before the edit" "$(answer)" "HTTP 200 ok"
lines="$(reload_lines)"
T0="$(now)"
printf '  page-a.test: { min_level: 2 }\n' >> "${P}/domains.yaml"
soon A2 "in force without a call (preview: floor 2)" preview page-a.test '.min_level == 2'
soon A3 "the reload is logged, with domains $((D0 + 1))" logged "${lines}" domains "$((D0 + 1))" consent_platforms "${C0}"
asked_before="$(asked /a)"
fetch http://page-a.test:8091/a 0
is A4 "a request below the floor" "$(answer)" "HTTP 422 level_below_policy"
is A5 "the site was not asked for it" "$(asked /a)" "${asked_before}"

echo "==> B: the floor taken out again, by a temporary file renamed over"
lines="$(reload_lines)"
T0="$(now)"
grep --invert-match '^  page-a\.test:' "${P}/domains.yaml" > "${P}/.domains.yaml.tmp"
chmod a+r "${P}/.domains.yaml.tmp"
mv "${P}/.domains.yaml.tmp" "${P}/domains.yaml"
soon B1 "in force (preview: floor 0)" preview page-a.test '.min_level == 0'
soon B2 "logged, with domains ${D0}" logged "${lines}" domains "${D0}"
fetch http://page-a.test:8091/a 0
is B3 "the request passes again" "$(answer)" "HTTP 200 ok"

echo "==> C: a new pacing profile, then a site that names it"
lines="$(reload_lines)"
T0="$(now)"
mv "${P}/pacing-profiles.yaml" "${P}/pacing-profiles.yaml~"
{
    cat "${W}/pacing-profiles.yaml.orig"
    printf '\nqa3:\n  gap_ms: { dist: uniform, min: 300, max: 900 }\n  burst_pages: { min: 50, max: 50 }\n'
    printf '  burst_break_ms: { dist: uniform, min: 0, max: 0 }\n  daily_cap_per_persona_per_domain: 500\n'
    printf '  domain_concurrency: 4\n  domain_rpm: 123\n'
} > "${P}/pacing-profiles.yaml"
chmod a+r "${P}/pacing-profiles.yaml"
rm -f "${P}/pacing-profiles.yaml~"
soon C1 "the profile file is in force (logged, pacing_profiles $((P0 + 1)))" logged "${lines}" pacing_profiles "$((P0 + 1))"
T0="$(now)"
printf '  page-b.test: { pacing: qa3 }\n' >> "${P}/domains.yaml"
soon C2 "the site has the profile (preview: qa3, domain_rpm 123)" preview page-b.test '.policy.pacing == "qa3" and .pacing_profile.domain_rpm == 123'
lines="$(reload_lines)"
T0="$(now)"
sed 's/^  domain_rpm: 123$/  domain_rpm: 77/' "${P}/pacing-profiles.yaml" > "${W}/pacing.new"
cat "${W}/pacing.new" > "${P}/pacing-profiles.yaml"
soon C3 "a number of the profile changed (preview: domain_rpm 77)" preview page-b.test '.pacing_profile.domain_rpm == 77'
fetch http://page-b.test:8091/a 0
is C4 "a fetch of the site" "$(answer)" "HTTP 200 ok"
is C5 "its pacing.applied" "$(value .pacing.applied)" qa3
skip "C6 that a domain the reload added gets a metrics label: while there is room every domain asked for has one, so it shows nothing here"

echo "==> D: a block signature added (saved as vim saves), and taken out"
page '{"path":"/wall","body":"<h1>Members</h1><p id=\"qa3-shut-door\">The door is shut.</p>"}'
cat > "${W}/rule.yaml" << 'Y'
  - id: qa3-shut-door
    vendor: generic
    type: login_wall
    outcome: soft_block
    confidence: 0.7
    priority: 60
    retryable: false
    cooldown: none
    description: A wall of the try's own.
    when:
      all:
        - status: 200
        - body: 'qa3-shut-door'
        - visible_text: { max_chars: 300 }
Y
sed "/^rules:\$/r ${W}/rule.yaml" "${W}/block-signatures.yaml.orig" > "${W}/signatures.new"
add_rule() {
    mv "${P}/block-signatures.yaml" "${P}/block-signatures.yaml~"
    cat "${W}/signatures.new" > "${P}/block-signatures.yaml"
    chmod a+r "${P}/block-signatures.yaml"
    rm -f "${P}/block-signatures.yaml~"
}
fetch http://page-c.test:8091/wall 0 '"max_retries":0'
is D1 "before the rule" "$(answer)" "HTTP 200 ok"
lines="$(reload_lines)"
T0="$(now)"
add_rule
soon D2 "logged, with signature_rules $((S0 + 1))" logged "${lines}" signature_rules "$((S0 + 1))"
fetch http://page-c.test:8091/wall 0 '"max_retries":0'
is D3 "the next page is judged by the new rule" "$(answer)" "HTTP 200 soft_block" "${BODY:0:600}"
is D4 "its block" "$(value '.block.vendor + " " + .block.type')" "generic login_wall"
lines="$(reload_lines)"
T0="$(now)"
cat "${W}/block-signatures.yaml.orig" > "${P}/block-signatures.yaml"
soon D5 "the rule taken out (logged, signature_rules ${S0})" logged "${lines}" signature_rules "${S0}"
fetch http://page-c.test:8091/wall 0 '"max_retries":0'
is D6 "the page is judged without it" "$(answer)" "HTTP 200 ok"

echo "==> E: a consent platform added, answers turned off, recognisers cleared"
dialog='<!doctype html><title>Door</title><h1>A page with a dialog</h1><p>Some words to read on this page, a few of them, and no more than that.</p><div id="qa3-banner" style="position:fixed;left:0;right:0;bottom:0;height:140px;background:#eee;z-index:9"><p>We use cookies.</p><button id="qa3-no" style="font-size:20px;padding:12px 24px" onclick="document.getElementById(&#39;qa3-banner&#39;).remove()">Reject all</button> <button id="qa3-yes" style="font-size:20px;padding:12px 24px" onclick="document.getElementById(&#39;qa3-banner&#39;).remove()">Accept all</button></div>'
page "$(jq --null-input --compact-output --arg body "${dialog}" '{path: "/dialog", body: $body}')"
printf '  - id: qa3\n    marker: ["#qa3-banner"]\n    dialog: ["#qa3-banner"]\n    reject: ["#qa3-no"]\n    accept: ["#qa3-yes"]\n' > "${W}/platform.yaml"
sed "/^platforms:\$/r ${W}/platform.yaml" "${W}/consent-dialogs.yaml.orig" > "${W}/consent.new"
read3 http://page-e.test:8091/dialog
is E1 "before the platform is added, no platform qa3" "$(value '.outcome + " " + (.behavior.consent.platform // "none")')" "ok none" "${BODY:0:900}"
lines="$(reload_lines)"
T0="$(now)"
cat "${W}/consent.new" > "${P}/consent-dialogs.yaml"
soon E2 "logged, with consent_platforms $((C0 + 1))" logged "${lines}" consent_platforms "$((C0 + 1))"
read3 http://page-e.test:8091/dialog
is E3 "the next level 3 visit answers by the new platform" "$(value '.outcome + " " + (.behavior.consent.platform // "none") + " " + (.behavior.consent.answered // "none")')" "ok qa3 reject" "${BODY:0:900}"

T0="$(now)"
sed 's/^  consent: reject$/  consent: leave/' "${P}/domains.yaml" > "${W}/domains.new"
cat "${W}/domains.new" > "${P}/domains.yaml"
soon E4 "consent: leave under defaults is in force (preview)" preview page-e.test '.policy.consent == "leave"'
read3 http://page-e.test:8091/dialog
is E5 "answers are off" "$(value '.outcome + " " + (.behavior.consent.answered // "none")')" "ok none" "${BODY:0:900}"
T0="$(now)"
sed 's/^  consent: leave$/  consent: reject/' "${P}/domains.yaml" > "${W}/domains.new"
cat "${W}/domains.new" > "${P}/domains.yaml"
soon E6 "consent: reject again (preview)" preview page-e.test '.policy.consent == "reject"'

echo "==> F: edits while pages are on their way"
page '{"path":"/under0","body":"<h1>Late</h1><p>A page that took its time on the way.</p>","delay_ms":20000}'
page '{"path":"/latewall","body":"<h1>Members</h1><p id=\"qa3-shut-door\">The door is shut.</p>","delay_ms":20000}'
page "$(jq --null-input --compact-output --arg body "${dialog}" '{path: "/under3", body: $body, delay_ms: 20000}')"
(
    read3 http://page-f.test:8091/under3
    echo "$(answer) $(value '.behavior.consent.platform // "none"')" > "${W}/under3"
) &
under3_asked() { [ "$(asked /under3)" -ge 1 ]; }
until_true 90 "the level 3 page is under way" under3_asked
(
    fetch http://page-d.test:8091/under0 0 '"timeout_ms":60000,"max_retries":0'
    answer > "${W}/under0"
) &
(
    fetch http://page-c.test:8091/latewall 0 '"timeout_ms":60000,"max_retries":0'
    answer > "${W}/latewall"
) &
both_asked() { [ "$(asked /under0)" -ge 1 ] && [ "$(asked /latewall)" -ge 1 ]; }
until_true 30 "both level 0 pages are under way" both_asked
lines="$(reload_lines)"
T0="$(now)"
printf '  page-d.test: { min_level: 3 }\n' >> "${P}/domains.yaml"
add_rule
printf '{}\n' > "${P}/consent-dialogs.yaml"
all_in_force() { logged "${lines}" domains "$((D0 + 2))" signature_rules "$((S0 + 1))" consent_platforms 0; }
soon F1 "three files edited at once are in force, {} clears the recognisers" all_in_force
if [ -f "${W}/under0" ] || [ -f "${W}/latewall" ] || [ -f "${W}/under3" ]; then
    not_met "F the pages were still on their way when the edits were in force"
fi
wait
is F2 "a level 0 page under way, its site's floor raised to 3" "$(cat "${W}/under0")" "HTTP 200 ok"
is F3 "a level 3 page under way, the recognisers cleared" "$(cat "${W}/under3")" "HTTP 200 ok qa3"
is F4 "a page under way, a rule added that matches it: judged as when it began" "$(cat "${W}/latewall")" "HTTP 200 ok"
fetch http://page-d.test:8091/a 0
is F5 "the next request of that site meets the new floor" "$(answer)" "HTTP 422 level_below_policy"
fetch http://page-c.test:8091/wall 0 '"max_retries":0'
is F6 "the next page meets the new rule" "$(answer)" "HTTP 200 soft_block"

echo "==> G: what all the edits left"
cat "${W}/consent.new" > "${P}/consent-dialogs.yaml"
call POST /v1/admin/policies/reload '' "$(admin)"
is G1 "the reload answers what the four files hold now" \
    "${STATUS} $(value '[.domains, .pacing_profiles, .signature_rules, .consent_platforms] | join(" ")')" \
    "200 $((D0 + 2)) $((P0 + 1)) $((S0 + 1)) $((C0 + 1))"
is G2 "an earlier edit still holds" "$(preview page-b.test '.policy.pacing == "qa3"' && echo yes || echo no)" yes
is G3 "no right edit raised an alert" "$(klog kage | grep --count --extended-regexp 'policy_reload_failed|a policy file is invalid|policy reload failed')" 0 \
    "$(klog kage | grep --extended-regexp 'policy_reload_failed|a policy file is invalid|policy reload failed' | head -n 4)"
is G4 "kage was not started again" "$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage)")" "${started}"

# --- H: the shipped stack, as README.md types it ------------------------------

echo "==> H: README.md's install, then the floor set in policies/domains.yaml (block-report.md)"
keep_logs > /dev/null 2>&1
stack down "${WORLD}" > /dev/null 2>&1
outside || { skip "H the typed stack could not be set up"; finish; }
block README.md 'git clone' | sed 's/v2\.2\.1/v3.0.0/' > install.sh
timeout 900 bash -ex install.sh
installed=$?
is H0 "README's first block runs to its end" "${installed}" 0
if [ "${installed}" -ne 0 ] || ! cd kage; then
    skip "H the rest needs the installed stack"
    finish
fi
block README.md 'kage key create' > ../second.sh
# The token goes into no log.
token="$(bash <(sed '/^$/,$d' ../second.sh) 2> "${W}/key.err" | grep --only-matching 'kage_[A-Za-z0-9_-]*' | tail -n 1)"
if [ -z "${token}" ]; then
    fail "H1 README's key block | must: a key | got: none" "$(tail -n 5 "${W}/key.err")"
    finish
fi
typed_floor() {
    curl --silent --max-time 10 --header "Authorization: Bearer ${token}" \
        http://127.0.0.1:8080/v1/policies/domains/example.org | jq '.min_level'
}
typed_reload() {
    curl --silent --max-time 10 --request POST --header "Authorization: Bearer ${token}" \
        http://127.0.0.1:8080/v1/admin/policies/reload
}
is H1 "example.org's floor before the edit" "$(typed_floor)" 0
printf '  example.org: { min_level: 3 }\n' >> policies/domains.yaml
T0="$(now)"
end=$((SECONDS + LIMIT))
while [ "$(typed_floor)" != 3 ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 1; done
is H2 "policies/domains.yaml of the clone edited: the floor in force within ${LIMIT} s" "$(typed_floor)" 3
note "POST /v1/admin/policies/reload answers: $(typed_reload)"
is H3 "the floor after the reload call" "$(typed_floor)" 3
kage_id="$(docker compose --file deploy/compose.yaml ps --quiet kage)"
note "mounted into the shipped stack's kage: $(docker inspect --format '{{range .Mounts}}{{.Destination}} {{end}}' "${kage_id}")"
finish
