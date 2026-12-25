#!/usr/bin/env bash
# try: the README's install, egress direct, from a clone to a level-3 page; then on a host that restricts user namespaces
# limit: 30m
#
# Three parts, one stack at a time:
#   A  the blocks of README.md "Quick start", taken out of the clone by this
#      script and run on the shipped deploy/compose.yaml, as far as a world
#      without a way out lets them go;
#   B  the same clone and its deploy/.env in the bench's world (a site, and a
#      lookup that places the host): the README's and first-start.md's curl;
#   C  that stack with kernel.apparmor_restrict_unprivileged_userns=1, as
#      Ubuntu 24.04 ships it, and the Chromium sidecar made anew.
# The numbers [M n] are the steps under "Must" of the notes of agent 050.
#
# Where this differs from the text, and why (each is a SKIP line too):
#   - git clone: from the checkout under test, not from GitHub (no way out);
#   - git checkout v2.2.1: the commit under test is checked out instead;
#   - up --build: up --no-build --pull never (a build needs registries, and
#     the machine's Docker must not fetch anything);
#   - the wait for /readyz has a limit;
#   - <token> is the token just made; https://example.org/ is never asked
#     for, the world's fixture site is, and in B the port is the world's;
#   - B: one persona is drawn for the host on Chromium only
#     (egress.direct.engines), so that C has a Chromium persona.
set -uo pipefail
source "${QA3}/lib.sh"

SETTING=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
ORIG="${QA_REPO}"
work="$(mktemp --directory)" # never below OUT: the clone holds deploy/.env
clone="${work}/kage"
sysctl_was=''
own_stack=0

# No secret reaches a line that is printed or kept.
echo 's/kage_[0-9a-f]{32}_[A-Za-z0-9_-]+/kage_[token]/g' > "${work}/scrub.sed"
scrub() { sed --regexp-extended --file="${work}/scrub.sed"; }

own() { (cd "${clone}" && docker compose --file deploy/compose.yaml "$@"); }
cleanup() {
    if [ -n "${sysctl_was}" ]; then
        sudo sysctl --write "kernel.apparmor_restrict_unprivileged_userns=${sysctl_was}" > /dev/null 2>&1
    fi
    if [ "${own_stack}" = 1 ]; then own down --volumes --remove-orphans > /dev/null 2>&1; fi
    rm -rf "${work}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

# fences <file> <"## heading">: the lines of the bash blocks of that section.
fences() {
    tr -d '\r' < "$1" | awk -v head="$2" '
        /^## / { on = ($0 == head) }
        on && /^```bash$/ { f = 1; next }
        f && /^```$/ { f = 0; print ""; next }
        f { print }'
}
# commands <file> <heading>: fills COMMANDS, one per command, as typed.
commands() {
    local line cur=''
    COMMANDS=()
    while IFS= read -r line; do
        cur="${cur:+${cur}$'\n'}${line}"
        case "${line}" in *\\) continue ;; esac
        if [ -n "${cur}" ]; then COMMANDS+=("${cur}"); fi
        cur=''
    done < <(fences "$1" "$2")
}
# swap <command> <old> <new>: the command with old replaced; fails when the
# document no longer has it.
swap() {
    local old="$2"
    case "$1" in
    *"${old}"*) printf '%s' "${1//"${old}"/"$3"}" ;;
    *) return 1 ;;
    esac
}
# typed <seconds> <command>: in the clone, as typed; leaves RC, OUTPUT, ERRORS, TOOK.
typed() {
    local begun="${SECONDS}"
    RC=0
    (cd "${clone}" && timeout --kill-after=10s "$1" bash -c "$2" < /dev/null) > "${work}/out" 2> "${work}/err" || RC=$?
    TOOK=$((SECONDS - begun))
    OUTPUT="$(cat "${work}/out")"
    ERRORS="$(cat "${work}/err")"
}
tail_of() { printf '%s\n' "$1" | tail -n "${2:-15}" | cut -c 1-300 | scrub; }
brief() {
    jq --compact-output '{outcome, level, status, reason, code, detail,
        persona: (.persona | if . then {engine, country} else null end),
        attempts: [.attempts[]? | {render, outcome, status, reason, engine, total_ms}],
        dom_chars: ((.dom_html // "") | length), headers: ((.headers // []) | length)}' <<< "${BODY}" 2> /dev/null |
        head -c 900 | scrub
}

note "machine: $(nproc) cores, $(free --mebi | awk '/^Mem:/ {print $2}') MiB; $(docker version --format 'Docker {{.Server.Version}}'), Compose $(docker compose version --short); git $(git --version | awk '{print $3}')"

# --- the blocks of the README ---------------------------------------------

commands "${ORIG}/README.md" '## Quick start'
c_clone='' c_checkout='' c_secrets='' c_up='' c_wait='' c_key='' c_fetch=''
c_echo=()
for command in "${COMMANDS[@]}"; do
    case "${command}" in
    'git clone '*) c_clone="${command}" ;;
    'git checkout '*) c_checkout="${command}" ;;
    'scripts/dev-secrets.sh'*) c_secrets="${command}" ;;
    'echo '*) c_echo+=("${command}") ;;
    'docker compose '*' up '*) c_up="${command}" ;;
    'until '*) c_wait="${command}" ;;
    'docker compose '*'key create'*) c_key="${command}" ;;
    'curl '*) c_fetch="${command}" ;;
    *) fail "0 the Quick start has a command this try does not know | must: the seven of the install and the two of the first page | got: ${command}" ;;
    esac
done
for one in c_clone c_checkout c_secrets c_up c_wait c_key c_fetch; do
    if [ -z "${!one}" ]; then
        fail "0 the Quick start was read | must: a command for ${one#c_} | got: none"
        finish
    fi
done

commands "${ORIG}/docs/runbooks/first-start.md" '## 4. The first key and the first page'
c_fetch0=''
for command in "${COMMANDS[@]}"; do
    case "${command}" in 'curl '*'"level": 0'*) c_fetch0="${command}" ;; esac
done

# --- A: the README as typed ------------------------------------------------

skip "A git clone from GitHub: no way out of this world; the checkout under test is cloned instead"
git clone --quiet "${ORIG}" "${clone}" || { fail "A a clone of the checkout | must: exit 0 | got: an error"; finish; }
skip "A '${c_checkout}': it would check out the release before; $(git -C "${ORIG}" rev-parse --short HEAD) is checked out"
git -C "${clone}" checkout --quiet "$(git -C "${ORIG}" rev-parse HEAD)" || { fail "A the commit in the clone | must: checked out | got: an error"; finish; }

typed 60 "${c_secrets}"
note "dev-secrets: exit ${RC}; $(tail_of "${OUTPUT} ${ERRORS}" 6 | tr '\n' ' ')"
if [ -f "${clone}/deploy/.env" ]; then
    sed --quiet --regexp-extended 's/^KAGE_(POSTGRES_PASSWORD|SIDECAR_TOKEN|MASTER_KEY|GRAFANA_ADMIN_PASSWORD)=([0-9a-f]{16,})$/s\/\2\/[secret]\/g/p' \
        "${clone}/deploy/.env" >> "${work}/scrub.sed"
fi
got="exit ${RC}, mode $(stat --format=%a "${clone}/deploy/.env" 2> /dev/null || echo none), ignored $(git -C "${clone}" check-ignore --quiet deploy/.env && echo yes || echo no), git status $(git -C "${clone}" status --porcelain | wc -l) lines"
what="1 [M3] scripts/dev-secrets.sh in a fresh clone | must: exit 0, mode 600, ignored, git status 0 lines | got: ${got}"
if [ "${got}" = 'exit 0, mode 600, ignored yes, git status 0 lines' ]; then pass "${what}"; else fail "${what}"; fi

for command in "${c_echo[@]}"; do
    typed 30 "${command}"
    [ "${RC}" = 0 ] || note "echo line: exit ${RC}"
done

if curl --silent --max-time 3 --output /dev/null http://127.0.0.1:8080/; then
    not_met "A port 8080 is taken on this machine before the install"
    up_command=''
else
    skip "A '--build' of the up command: the base images and packages come from registries"
    up_command="$(swap "${c_up}" '--build' '--no-build --pull never')" ||
        { fail "A the up command | must: has --build | got: ${c_up}"; up_command=''; }
fi

if [ -n "${up_command}" ]; then
    own_stack=1
    typed 330 "${up_command}"
    migrate="$(docker inspect --format '{{.State.ExitCode}}' "$(own ps --all --quiet migrate 2> /dev/null | head -n 1)" 2> /dev/null || echo none)"
    what="3 [M5] up --detach --wait on the shipped compose file | must: exit 0, migrate exited 0 | got: exit ${RC} after ${TOOK} s, migrate ${migrate}"
    if [ "${RC}" = 0 ] && [ "${migrate}" = 0 ]; then pass "${what}"; else fail "${what}" "$(tail_of "${ERRORS}" 20)"; fi

    checked="$(own exec -T kage /usr/local/bin/kage config check 2> /dev/null)"
    got="egress.mode $(value .egress.mode "${checked}"), warmup $(value .config.personas.warmup.enabled "${checked}")"
    what="2 [M4] the two echo lines took effect (kage config check) | must: egress.mode direct, warmup false | got: ${got}"
    if [ "${got}" = 'egress.mode direct, warmup false' ]; then pass "${what}"; else fail "${what}"; fi

    published="$(own port kage 8080 2> /dev/null)"
    what="4 [M5] where the API listens | must: 127.0.0.1:8080 | got: ${published:-nothing}"
    if [ "${published}" = 127.0.0.1:8080 ]; then pass "${what}"; else fail "${what}"; fi

    # The README's wait for /readyz. There is no lookup of the host's address
    # and place here, so it is not expected to end.
    typed 60 "${c_wait}"
    ready_is="$(curl --silent --max-time 5 --write-out ' HTTP %{http_code}' http://127.0.0.1:8080/readyz | scrub)"
    if [ "${RC}" = 0 ]; then
        note "the README's wait ended after ${TOOK} s though nothing can place the host: ${ready_is}"
    else
        skip "A the README's wait for /readyz did not end in ${TOOK} s (no lookup answers here): ${ready_is}"
    fi
    said="$(own logs --no-color --no-log-prefix kage 2>&1 | grep --only-matching --extended-regexp "egress\.mode is direct and the host's place could not be looked up[^\"]{0,200}" | head -n 1 | scrub)"
    if [ "${RC}" = 0 ]; then
        note "no line about the host's place is looked for: the server is ready"
    else
        what="5 [M6] kage not ready: its log says why and what declares the place | must: names egress.direct.country | got: ${said:-no such line}"
        case "${said}" in *egress.direct.country*) pass "${what}" ;; *) fail "${what}" ;; esac
    fi

    typed 60 "${c_key}"
    if [ "${RC}" != 0 ] && grep --quiet --ignore-case 'tty' <<< "${ERRORS}"; then
        note "exec asked for a terminal, which this try has none of: again with -T"
        typed 60 "${c_key/exec kage/exec -T kage}"
    fi
    tokens="$(grep --only-matching --extended-regexp 'kage_[0-9a-f]{32}_[A-Za-z0-9_-]+' <<< "${OUTPUT}" | wc -l)"
    what="6 [M8] the README's key create | must: exit 0 and one token kage_<id>_<secret> | got: exit ${RC}, ${tokens} token(s)"
    if [ "${RC}" = 0 ] && [ "${tokens}" = 1 ]; then pass "${what}"; else fail "${what}" "$(tail_of "${ERRORS}" 10)"; fi
    OUTPUT=''

    skip "A the README's curl of https://example.org/ is not sent: no real site; it is sent in B, to the fixture site"
    mkdir -p "${OUT}/as-typed"
    for service in kage migrate browser-chromium browser-firefox postgres; do
        own logs --no-color "${service}" 2>&1 | scrub > "${OUT}/as-typed/${service}.log"
    done
    own down --volumes --remove-orphans > /dev/null 2>&1 || note "down of the first stack failed"
    own_stack=0
fi

# --- B: the rest, in the bench's world -------------------------------------

# What a try of the bench has in its own checkout too: the runner collects the
# world's logs from there.
"${ORIG}/scripts/dev-secrets.sh" > /dev/null 2>&1
# From here on the world is made of the clone: its compose files, its policies
# and the deploy/.env of the steps above.
chmod -R a+rX "${clone}/tests" "${clone}/policies" "${clone}/deploy/seccomp"
chmod a+rx "${work}" "${clone}" "${clone}/deploy"
export QA_REPO="${clone}"
up KAGE_E2E_EGRESS_MODE=direct QA_PERSONAS=1 \
    'KAGE_E2E_PRIVATE_NAMES=["fixture.kage.test","world.kage.test","qa.kage.test"]' \
    'KAGE__EGRESS__DIRECT__ENGINES=["chromium"]' || exit 3

call GET /readyz '' ''
what="7 [M6] /readyz under direct, with a lookup that places the host | must: HTTP 200 | got: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
if [ "${STATUS}" = 200 ]; then pass "${what}"; else fail "${what}"; fi

personas="$(cli persona list --json 2> /dev/null)"
proxies="$(cli proxy list --json 2> /dev/null)"
cli persona list > /dev/null 2>&1
a=$?
cli proxy list > /dev/null 2>&1
b=$?
got="exit ${a} and ${b}; personas $(value '.personas | length' "${personas}"), ready $(value '[.personas[] | select(.ready)] | length' "${personas}"), engine $(value '.personas[0].engine' "${personas}"); rows $(value '[.proxies[].provider] | join(",")' "${proxies}")"
what="8 [M7] persona list and proxy list | must: exit 0 and 0; one ready persona of the host | got: ${got}"
if [ "${got}" = 'exit 0 and 0; personas 1, ready 1, engine chromium; rows host' ]; then pass "${what}"; else fail "${what}"; fi

token="$(cli key create --name operator --scope admin --scope fetch 2> /dev/null | grep --only-matching --extended-regexp 'kage_[0-9a-f]{32}_[A-Za-z0-9_-]+' | head -n 1)"
[ -n "${token}" ] || { fail "B a key for the curl | must: a token | got: none"; finish; }

# aimed <command of a document>: its token, port and site put in.
aimed() {
    local c="$1"
    c="$(swap "${c}" '<token>' "${token}")" || return 1
    c="$(swap "${c}" 'http://127.0.0.1:8080' "$(base)")" || return 1
    swap "${c}" 'https://example.org/' "${SITE}/"
}

if command="$(aimed "${c_fetch0}")"; then
    typed 210 "${command}"
    BODY="${OUTPUT}"
    note "level 0: exit ${RC}, ${TOOK} s: $(brief)"
    good="$(jq '.outcome == "ok" and .level == 0 and .persona == null and .status == 200' <<< "${BODY}" 2> /dev/null)"
    what="9 [M9] first-start.md's level-0 curl | must: at once, outcome ok, level 0, no persona | got: outcome $(value .outcome) level $(value .level) status $(value .status) after ${TOOK} s"
    if [ "${good}" = true ] && [ "${TOOK}" -le 15 ]; then pass "${what}"; else fail "${what}" "$(brief)"; fi
else
    fail "9 [M9] first-start.md's level-0 curl | must: a curl with <token>, 127.0.0.1:8080 and example.org | got: not found"
fi

if command="$(aimed "${c_fetch}")"; then
    typed 230 "${command}"
    BODY="${OUTPUT}"
    note "level 3: exit ${RC}, ${TOOK} s: $(brief)"
    good="$(jq '.outcome == "ok" and .level == 3 and ((.dom_html // "") | length > 0) and ((.headers // []) | length > 0) and .persona != null' <<< "${BODY}" 2> /dev/null)"
    what="10 [M9] the README's level-3 curl | must: outcome ok, level 3, dom_html, headers, a persona, within 180 s | got: outcome $(value .outcome) level $(value .level) after ${TOOK} s"
    if [ "${good}" = true ]; then pass "${what}"; else fail "${what}" "$(brief)"; fi
    before="${good}"
else
    fail "10 [M9] the README's level-3 curl | must: a curl with <token>, 127.0.0.1:8080 and example.org | got: not found"
    before=''
fi

# --- C: a host that restricts user namespaces ------------------------------

if [ ! -e "${SETTING}" ]; then
    not_met "C this kernel has no kernel.apparmor_restrict_unprivileged_userns"
    finish
fi
if [ "${before}" != true ]; then
    not_met "C there was no level-3 page before the restriction: nothing to compare with"
    finish
fi
note "the sidecar's AppArmor profile: $(docker inspect --format '{{.AppArmorProfile}}' "$(_container browser-chromium)")"
sysctl_was="$(cat "${SETTING}")"
note "the setting was ${sysctl_was}"
sudo sysctl --write kernel.apparmor_restrict_unprivileged_userns=1 > /dev/null
if [ "$(cat "${SETTING}")" != 1 ]; then
    not_met "C the setting could not be set to 1"
    finish
fi
recreate browser-chromium > "${work}/recreate" 2>&1 || note "up --wait of the new sidecar failed: $(tail -n 3 "${work}/recreate" | cut -c 1-300 | scrub | tr '\n' ' ')"
note "the new Chromium sidecar is healthy: $(healthy browser-chromium && echo yes || echo no)"
stamp="$(date --utc +%Y-%m-%dT%H:%M:%SZ)"
CALL_LIMIT=240 fetch "${SITE}/landing" 3 '"persona":{"engines":["chromium"]}'
note "level 3 under the restriction: HTTP ${STATUS}, ${TOOK} s: $(brief)"
first="$(brief)"
first_body="${BODY}"
call GET /readyz '' ''
note "/readyz under the restriction: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"
fetch "${SITE}/landing" 3 '"persona":{"engines":["chromium"]}'
second="$(brief)"
note "a second level-3 request: HTTP ${STATUS}: ${second}"
# Either of the two may be the one with the page, or with the words.
page_ok=''
page_engine=''
for answer in "${first_body}" "${BODY}"; do
    if [ "$(jq '.outcome == "ok" and ((.dom_html // "") | length > 0)' <<< "${answer}" 2> /dev/null)" = true ]; then
        page_ok=true
        page_engine="$(value .persona.engine "${answer}")"
    fi
done
answers="${first_body}"$'\n'"${BODY}"
kage_log="$(dc logs --no-color --no-log-prefix --since "${stamp}" kage 2>&1)"
chrome_log="$(klog browser-chromium)"
sudo sysctl --write "kernel.apparmor_restrict_unprivileged_userns=${sysctl_was}" > /dev/null
note "the setting is $(cat "${SETTING}") again"
sysctl_was=''

# What tells an operator what to change. "Chrome did not start" alone does not.
HINT='user ?namespaces?|userns|apparmor|no usable sandbox|engine-chromium\.md'
hint() { grep --only-matching --ignore-case --extended-regexp ".{0,80}(${HINT}).{0,200}" <<< "$1" | head -n "${2:-2}" | scrub | tr '\n' ' '; }
started="$(grep --only-matching --extended-regexp 'Chrome did not start[^"\\]{0,200}' <<< "${chrome_log}" | head -n 1 | scrub)"
note "the sidecar's own words: ${started:-none}"
if [ "${page_ok}" = true ]; then
    pass "11 [M10] a level-3 page of a Chromium persona with the restriction on | must: a page, or what to do | got: a page, engine ${page_engine}"
else
    found="$(hint "${answers}")"
    what="11 [M10] no page with the restriction on: the answer says what to do | must: names user namespaces, AppArmor, the sandbox or the runbook | got: ${found:-nothing of it}"
    if [ -n "${found}" ]; then pass "${what}"; else fail "${what}" "${first}"$'\n'"${second}"; fi
    found="$(hint "${kage_log}")"
    what="12 [M10] ... kage's log says what to do | must: the same | got: ${found:-nothing of it}"
    if [ -n "${found}" ]; then pass "${what}"; else fail "${what}" "$(grep --ignore-case --extended-regexp '"(warn|error)"|WARN|ERROR' <<< "${kage_log}" | tail -n 4 | cut -c 1-400 | scrub)"; fi
    found="$(hint "${chrome_log}" 3)"
    what="13 [M10] ... the Chromium sidecar's log says what to do | must: the same | got: ${found:-nothing of it}"
    if [ -n "${found}" ]; then pass "${what}"; else fail "${what}" "$(tail -n 4 <<< "${chrome_log}" | cut -c 1-400 | scrub)"; fi
fi
finish
