#!/usr/bin/env bash
# try: an operator who chooses nothing: the first start typed without the egress line, then up, readyz, config check, a fetch at each level
# limit: 20m
#
# The blocks of docs/runbooks/first-start.md are read out of the document and
# typed in its order, in a clone of this repository. The line of step 2
# (KAGE_EGRESS_MODE=direct) and the warm-up line are NOT typed: nothing is
# chosen. Where this differs from an operator:
#   - `git clone` takes this checkout instead of GitHub, and `git checkout
#     v2.2.1` is left out: the commit under review is what is installed;
#   - `up` without `--build` (no network; the images are the bench's, built
#     from this commit) and with a limit on `--wait`;
#   - `docker compose ... exec` gets -T, `curl` a limit and a line with the
#     status, the loop on /readyz is stopped after 60 s;
#   - the fetches name a .test name of the world instead of example.org, and
#     levels 1 and 2 are the level-0 command with another number;
#   - `config check` and `kage fetch` are README's lines, run in the container.
# Not repeated: hardening, sidecar tokens, published ports (tests/e2e/smoke.sh).
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
SECRETS="${WORK}/secrets"
: > "${SECRETS}"
chmod 600 "${SECRETS}"
TREE='' NO=0 TOKEN=''
SITE_URL=http://page-a.test:8091/

unset KAGE_IMAGE KAGE_BROWSER_CHROMIUM_IMAGE KAGE_BROWSER_FIREFOX_IMAGE KAGE_EGRESS_MODE KAGE_PERSONAS_WARMUP \
    KAGE_WEBSHARE_API_KEY KAGE_ABUSEIPDB_KEY KAGE_STATIC_LIST_FILE KAGE_LIST_SOURCES_FILE KAGE_PUBLISH_PORT \
    KAGE_PUBLISH_ADDR COMPOSE_FILE COMPOSE_PROJECT_NAME

# --- one line per check ----------------------------------------------------

# Every secret of this installation is taken out of what is printed or kept.
scrub() {
    local expression=() secret
    while IFS= read -r secret; do
        [ -z "${secret}" ] || expression+=(--expression "s|${secret}|[secret]|g")
    done < "${SECRETS}"
    if [ "${#expression[@]}" -gt 0 ]; then sed "${expression[@]}"; else cat; fi
}
one_line() { scrub | tr '\n' ' ' | head -c "${1:-600}"; }
# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="${NO} $1 | must: $2 | got: $(one_line 700 <<< "$3")"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
holds() { jq --exit-status "$1" <<< "$2" > /dev/null 2>&1 && echo yes; } # <expression> <json>

# --- the operator's shell, and what differs from it ------------------------

docker() {
    if [ "${1:-} ${2:-} ${3:-}" = "compose --file deploy/compose.yaml" ]; then
        shift 3
        local args=() one
        for one in "$@"; do
            case "${one}" in
            --build) ;;
            --wait) args+=(--wait --wait-timeout 300) ;;
            exec) args+=(exec -T) ;;
            *) args+=("${one}") ;;
            esac
        done
        timeout 420 docker compose --file deploy/compose.yaml "${args[@]}"
    else
        command docker "$@"
    fi
}
compose() { docker compose --file deploy/compose.yaml "$@"; }
curl() { command curl --silent --show-error --max-time 30 --write-out '\nHTTP %{http_code} after %{time_total} s\n' "$@"; }
# typed_curl <command>: types it; leaves STATUS, BODY and TOOK.
typed_curl() {
    local answer last
    answer="$(eval "$1" < /dev/null 2>&1)"
    last="$(tail -n 1 <<< "${answer}")"
    STATUS="$(awk '{ print $2 }' <<< "${last}")"
    TOOK="$(awk '{ print $4 }' <<< "${last}")"
    BODY="$(sed '$d' <<< "${answer}")"
}
# doc_block <file> <text>: the first bash block of the document that holds it.
doc_block() {
    awk -v needle="$2" '
        /^ *```bash *$/ { inside = 1; text = ""; next }
        inside && /^ *``` *$/ { inside = 0; if (index(text, needle)) { printf "%s", text; exit } next }
        inside { line = $0; sub(/\r$/, "", line); text = text line "\n" }' "${QA_REPO}/$1"
}
FIRST=docs/runbooks/first-start.md
# need_block <variable> <file> <text>
need_block() {
    local found
    found="$(doc_block "$2" "$3")"
    if [ -z "${found}" ]; then
        chk "the block with '$3' is in $2" "a bash block to type" "none" no
        finish
    fi
    printf -v "$1" '%s' "${found}"
}

clean_up() {
    if [ -n "${TREE}" ] && cd "${TREE}" 2> /dev/null; then
        compose logs --no-color 2>&1 | scrub > "${OUT}/compose.log"
        compose down --volumes --remove-orphans --timeout 30 > /dev/null 2>&1
    fi
    cd /
    rm -rf "${WORK}"
}
trap clean_up EXIT

# --- step 1: the code and the secrets --------------------------------------

skip "git clone from GitHub and git checkout of a tag: no network, and 3.0.0 has no tag; this checkout is cloned"
need_block block "${FIRST}" 'git clone'
block="$(sed -e "s|https://github.com/Serpe-nt/Kage.git|'${QA_REPO}'|" -e '/^git checkout /d' <<< "${block}")"
cd "${WORK}" || exit 3
eval "timeout 120 ${block}" < /dev/null > "${WORK}/step1.log" 2>&1
status=$?
# `timeout` runs git alone; the `&& cd kage` and the script are this shell's.
[ -d "${WORK}/kage/deploy" ] && TREE="${WORK}/kage"
if [ -z "${TREE}" ] || [ ! -f "${TREE}/deploy/.env" ]; then
    chk "step 1 writes deploy/.env" "a clone and deploy/.env" "exit ${status}: $(tail -n 5 "${WORK}/step1.log")" no
    finish
fi
cd "${TREE}" || exit 3
sed -n 's/^KAGE_[A-Z_]*=//p' deploy/.env >> "${SECRETS}"
keys="$(sed -n 's/^\(KAGE_[A-Z_]*\)=.*/\1/p' deploy/.env | tr '\n' ' ')"
mode="$(stat --format '%a' deploy/.env)"
chk "dev-secrets.sh writes deploy/.env" "mode 600, random secrets, no choice of egress or provider" \
    "exit ${status}, mode ${mode}, keys: ${keys}" \
    "$([ "${status}" = 0 ] && [ "${mode}" = 600 ] && ! grep -qE 'EGRESS|WEBSHARE|STATIC|LIST_SOURCES|WARMUP' deploy/.env && echo yes)"
before="$(sha256sum deploy/.env)"
scripts/dev-secrets.sh > /dev/null 2>&1
status=$?
chk "running it again keeps what is there" "the same file, exit 0" "exit ${status}" \
    "$([ "${status}" = 0 ] && [ "$(sha256sum deploy/.env)" = "${before}" ] && echo yes)"

# --- step 3: the stack -----------------------------------------------------

skip "up --build: nothing can be fetched in this world; the images of this commit are there already"
need_block block "${FIRST}" 'up --build --detach --wait'
up_line="$(grep -m 1 'up --build' <<< "${block}")"
begun="${SECONDS}"
eval "${up_line}" < /dev/null > "${OUT}/up.log" 2>&1
status=$?
states="$(compose ps --all --format '{{.Service}}={{.State}}/{{.Health}}/{{.ExitCode}}' 2>&1 | sort | tr '\n' ' ')"
chk "up --wait with nothing chosen" "exit 0, migrate ended 0, kage, both sidecars and postgres healthy" \
    "exit ${status} after $((SECONDS - begun)) s; ${states}; $(tail -n 3 "${OUT}/up.log")" \
    "$([ "${status}" = 0 ] && [[ "${states}" == *'migrate=exited//0'* ]] && [[ "${states}" == *'kage=running/healthy'* ]] \
        && [[ "${states}" == *'browser-chromium=running/healthy'* ]] && [[ "${states}" == *'browser-firefox=running/healthy'* ]] \
        && [[ "${states}" == *'postgres=running/healthy'* ]] && echo yes)"
if [ "${status}" != 0 ]; then finish; fi

typed_curl "$(grep -m 1 '/healthz' <<< "${block}")"
chk "/healthz without a key" '200 {"status":"ok"}' "HTTP ${STATUS} ${BODY}" \
    "$([ "${STATUS}" = 200 ] && holds '.status == "ok"' "${BODY}")"

typed_curl "$(grep -m 1 '/readyz' <<< "${block}")"
ready_status="${STATUS}" ready_body="${BODY}"
chk "/readyz with an empty pool" "503 not_ready, database true, persona false, mismatched_sidecars []" \
    "HTTP ${ready_status} ${ready_body}" \
    "$([ "${ready_status}" = 503 ] && holds '.status == "not_ready" and .checks.database and (.checks.persona | not) and .mismatched_sidecars == []' "${ready_body}")"
sidecars=''
for engine in chromium firefox; do
    sidecars+="browser-${engine}: $(compose exec "browser-${engine}" node dist/healthcheck.js < /dev/null 2>&1 | tail -n 1) "
done
note "$(one_line <<< "${sidecars}")"
chk "/readyz checks.sidecar" "true: it says whether a sidecar of this release answers (openapi Checks), and both do" \
    "$(jq --compact-output .checks <<< "${ready_body}" 2> /dev/null) while ${sidecars}" \
    "$(holds '.checks.sidecar == true' "${ready_body}")"

need_block block "${FIRST}" 'until curl'
begun="${SECONDS}"
timeout 60 bash -c "${block}" < /dev/null > /dev/null 2>&1
status=$?
chk "step 3's loop that waits for /readyz" "it does not end: with no pool no persona will ever be ready (stopped after 60 s)" \
    "exit ${status} after $((SECONDS - begun)) s" "$([ "${status}" = 124 ] && echo yes)"

# --- config check ----------------------------------------------------------

config="$(compose exec kage kage config check < /dev/null 2> "${WORK}/config.err")"
status=$?
leaked="$(grep --count --fixed-strings --file "${SECRETS}" <<< "${config}")"
chk "config check" "exit 0, one JSON document, no secret of deploy/.env in it" \
    "exit ${status}, lines with a secret: ${leaked}; $(tail -n 3 "${WORK}/config.err")" \
    "$([ "${status}" = 0 ] && [ "${leaked}" = 0 ] && holds '.egress and .proxies' "${config}")"
scrub <<< "${config}" > "${OUT}/config-check.json"
said="$(jq --compact-output '{egress: {mode: .egress.mode, plain: .egress.plain, host_personas: .egress.host_personas, warnings: .egress.warnings},
    proxies: {provider: .proxies.provider, capabilities: .proxies.capabilities, unsupported: .proxies.unsupported, warnings: .proxies.warnings}}' <<< "${config}" 2>&1)"
note "config check says: $(one_line 900 <<< "${said}")"
chk "config check says which way out and which provider" "egress.mode proxies, plain pool, proxies.provider none" "${said}" \
    "$(holds '.egress.mode == "proxies" and .egress.plain == "pool" and .proxies.provider == "none"' "${config}")"
levels="$(jq --compact-output '{level_one: .egress.level_one, engines: .egress.level_one_engines, chromium: .http.engines.chromium.level_one, firefox: .http.engines.firefox.level_one}' <<< "${config}" 2>&1)"
chk "config check says which engines have level 1" "firefox, not chromium" "${levels}" \
    "$(holds '.level_one == true and .engines == ["firefox"] and .chromium == false and .firefox == true' "${levels}")"
warned="$(compose logs --no-color --no-log-prefix kage 2>&1 | grep -m 1 'no proxy provider is configured' | scrub)"
chk "the log or config check says why nothing will be fetched" "a line that names the missing provider" \
    "log: ${warned:-none}; config check warnings: $(jq --compact-output '[.proxies.warnings, .egress.warnings]' <<< "${config}" 2>&1)" \
    "$([ -n "${warned}" ] && echo yes)"

# --- the pool and the personas ----------------------------------------------

need_block block "${FIRST}" 'kage proxy list'
listed="$(eval "${block}" < /dev/null 2>&1)"
status=$?
note "$(one_line <<< "${listed}")"
proxies="$(compose exec kage kage proxy list --json < /dev/null 2> /dev/null)"
personas="$(compose exec kage kage persona list --json < /dev/null 2> /dev/null)"
chk "proxy list and persona list" "both work and show nothing" \
    "exit ${status}; proxies $(jq '.proxies | length' <<< "${proxies}" 2>&1), personas $(jq '.personas | length' <<< "${personas}" 2>&1); ${listed}" \
    "$([ "${status}" = 0 ] && holds '.proxies == []' "${proxies}" > /dev/null && holds '.personas == []' "${personas}")"

# --- step 4: the key and the first page -------------------------------------

need_block block "${FIRST}" 'kage key create'
created="$(eval "${block}" < /dev/null 2> "${WORK}/key.err")"
status=$?
TOKEN="$(grep --only-matching 'kage_[A-Za-z0-9_-]*' <<< "${created}" | tail -n 1)"
[ -z "${TOKEN}" ] || echo "${TOKEN}" >> "${SECRETS}"
chk "key create with nothing chosen" "exit 0 and a token" \
    "exit ${status}, token $([ -n "${TOKEN}" ] && echo shown || echo missing); $([ "${status}" = 0 ] || tail -n 3 "${WORK}/key.err")" \
    "$([ "${status}" = 0 ] && [ -n "${TOKEN}" ] && echo yes)"
if [ -z "${TOKEN}" ]; then finish; fi

need_block level_zero "${FIRST}" '"level": 0'
need_block level_three "${FIRST}" '"level": 3'
answers='' as_results=yes
for level in 0 1 2 3; do
    block="${level_zero}"
    if [ "${level}" = 3 ]; then block="${level_three}"; fi
    typed_curl "$(sed -e "s|<token>|${TOKEN}|" -e "s|https://example.org/|${SITE_URL}|" -e "s|\"level\": 0|\"level\": ${level}|" <<< "${block}")"
    answers+="level ${level}: HTTP ${STATUS} $(jq --raw-output '.code // "\(.outcome)/\(.reason)"' <<< "${BODY}" 2>&1); "
    refused="$([ "${STATUS}" = 503 ] && holds '.code == "unavailable"' "${BODY}")"
    result="$([ "${STATUS}" = 200 ] && holds '.outcome == "provider_error" and .attempts == []' "${BODY}")"
    at_once="$(awk -v took="${TOOK}" 'BEGIN { if (took < 10) print "yes" }')"
    chk "fetch at level ${level} (API)" "answered at once without an attempt (first-start.md 2; openapi: 503 unavailable, no proxy pool)" \
        "HTTP ${STATUS} after ${TOOK} s: ${BODY}" \
        "$([ "${refused}${result}" = yes ] && [ "${at_once}" = yes ] && echo yes)"
    chk "the answer at level ${level} names the cause" "that there is no proxy pool, or no persona" "${BODY}" \
        "$(holds '((.detail // "") | test("no proxy pool")) or (.reason // "" | test("no_persona|plain_exit_unavailable"))' "${BODY}")"
    [ "${result}" = yes ] && [ "$(jq --raw-output .level <<< "${BODY}")" = "${level}" ] || as_results=no
done
chk "the shape of those four answers" \
    "200 with a result, provider_error, a reason, no attempts (first-start.md 2 with fetching.md 'nothing was attempted')" \
    "${answers}" "${as_results}"
rows="$(compose exec postgres psql --username kage --dbname kage --no-align --tuples-only --command 'SELECT (SELECT count(*) FROM requests), (SELECT count(*) FROM attempts)' < /dev/null 2>&1)"
chk "nothing was attempted by those fetches" "no attempt stored" "requests|attempts = ${rows}" \
    "$([[ "${rows}" == *'|0' ]] && echo yes)"

without="$(command curl --silent --max-time 30 --write-out '\n%{http_code}' http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer ${TOKEN}" --header 'Content-Type: application/json' \
    --data "{\"url\":\"${SITE_URL}\"}")"
status="$(tail -n 1 <<< "${without}")"
chk "a request without a level" "refused level_required (README Levels)" "HTTP ${status} $(sed '$d' <<< "${without}")" \
    "$([ "${status}" = 422 ] && holds '.code == "level_required"' "$(sed '$d' <<< "${without}")")"

# --- `kage fetch`, README "Configuration and the command line" ---------------

for level in 0 1 2 3; do
    shown="$(timeout 120 docker compose --file deploy/compose.yaml exec -T kage kage fetch "${SITE_URL}" --level "${level}" < /dev/null 2> "${WORK}/cli.err")"
    status=$?
    scrub < "${WORK}/cli.err" > "${OUT}/fetch-level-${level}.err"
    reason="$(sed -n 's/^reason: \([a-z_]*\).*/\1/p' <<< "${shown}")"
    chk "kage fetch at level ${level}" "exit 1, provider_error, no persona (at 0: or no plain exit), no attempts" \
        "exit ${status}: ${shown}; stderr ends: $(tail -n 2 "${WORK}/cli.err")" \
        "$([ "${status}" = 1 ] && [[ "${shown}" == provider_error* ]] && [[ "${shown}" != *'attempts:'* ]] \
            && { [ "${reason}" = no_persona ] || { [ "${level}" = 0 ] && [ "${reason}" = plain_exit_unavailable ]; }; } && echo yes)"
done

# --- and afterwards ----------------------------------------------------------

typed_curl 'curl http://127.0.0.1:8080/readyz'
chk "/readyz has not changed after all that" "HTTP ${ready_status} ${ready_body}" "HTTP ${STATUS} ${BODY}" \
    "$([ "${STATUS}" = "${ready_status}" ] && [ "${BODY}" = "${ready_body}" ] && echo yes)"
if counters="$(sudo iptables --list DOCKER-USER --verbose --numeric --exact 2> /dev/null)"; then
    wanted_out="$(awk '$3 == "DROP" || $3 == "REJECT" { sum += $1 } END { print sum + 0 }' <<< "${counters}")"
    chk "nothing of the stack tried to leave" "0 packets of containers that wanted out, lookups included" "${wanted_out}" \
        "$([ "${wanted_out}" = 0 ] && echo yes)"
else
    skip "what wanted out: the firewall's counters could not be read"
fi
finish
