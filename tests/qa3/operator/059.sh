#!/usr/bin/env bash
# try: the policy directory of 2.2.1 on 3.0.0, then each removed key alone: config check, start, reload
# needs: 2.2.1
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# `config check` is the image by itself and comes first: it needs no world.
work="$(mktemp --directory /tmp/qa3-059.XXXXXX)"
alone="qa3-${WORLD}-serve"
cleanup() {
    docker rm --force "${alone}" > /dev/null 2>&1
    rm -rf "${work}"
}
trap cleanup EXIT
chmod 755 "${work}"

no=0
# verdict <holds: 0|1> <what> <must> <got>
verdict() {
    no=$((no + 1))
    local got
    got="$(tr '\n' ' ' <<< "$4" | cut -c 1-400)"
    if [ "$1" -eq 0 ]; then pass "${no} $2 | must: $3 | got: ${got}"; else fail "${no} $2 | must: $3 | got: ${got}"; fi
}
plain() { sed 's/\x1b\[[0-9;]*m//g' <<< "$1"; }
# why <output>: the line that says what is wrong, else the last three.
why() {
    local line
    line="$(plain "$1" | grep -m 1 'unknown field')"
    [ -n "${line}" ] || line="$(plain "$1" | grep -m 1 'invalid')"
    [ -n "${line}" ] || line="$(plain "$1" | tail -n 3)"
    echo "${line}"
}
# names <key> <output>: the line that says why has the key as a word.
names() { why "$2" | grep --quiet --word-regexp -- "$1"; }

# checked <dir> [image]: `config check` on it. Leaves RC, SAID (stderr), REPORT.
checked() {
    chmod -R a+rX "$1"
    (
        export KAGE__POLICIES__DIR="$1"
        if [ -n "${2:-}" ]; then export KAGE_IMAGE="$2"; fi
        kage_alone config check
    ) > "${work}/out" 2> "${work}/err" < /dev/null
    RC=$?
    SAID="$(cat "${work}/err")"
    REPORT="$(cat "${work}/out")"
}
# put <dir>: its files are the server's policy directory from now on. Each is
# moved into place whole, domains.yaml last: a watcher never reads half a file.
put() {
    local name to
    to="$(policies)"
    for name in pacing-profiles block-signatures consent-dialogs domains; do
        cp "$1/${name}.yaml" "${to}/.next"
        chmod a+r "${to}/.next"
        mv "${to}/.next" "${to}/${name}.yaml"
    done
}
# served_once: a server by itself on the directory in force. A refusal ends
# it; one that is still there after 60 s was not refused. Leaves RC, SAID.
served_once() {
    local pid end=$((SECONDS + 60)) alive=0
    dc run --rm --no-deps -T --name "${alone}" kage serve > "${work}/serve" 2>&1 < /dev/null &
    pid=$!
    while kill -0 "${pid}" 2> /dev/null; do
        if [ "${SECONDS}" -ge "${end}" ]; then
            alive=1
            docker rm --force "${alone}" > /dev/null 2>&1
            break
        fi
        sleep 1
    done
    wait "${pid}"
    RC=$?
    if [ "${alive}" -eq 1 ]; then RC="still serving after 60 s"; fi
    SAID="$(cat "${work}/serve")"
}
# start_kage: as an operator starts it. Leaves RC.
start_kage() {
    keep_logs > /dev/null 2>&1
    dc up --detach --no-deps --force-recreate --wait --wait-timeout 90 kage > "${work}/up" 2>&1
    RC=$?
}
ready_now() {
    call GET /readyz '' ''
    [ "${STATUS}" = 200 ]
}

echo "==> the directory of 2.2.1, as it is"
mkdir "${work}/asis"
cp "${OLD}"/policies/*.yaml "${work}/asis/"
note "its files: $(cd "${work}/asis" && echo *.yaml)"

checked "${work}/asis" kage:2.2.1
verdict "$([ "${RC}" -eq 0 ]; echo $?)" "2.2.1 takes its own directory" "exit 0" "exit ${RC} $([ "${RC}" -eq 0 ] || why "${SAID}")"

checked "${work}/asis"
verdict "$([ "${RC}" -eq 1 ]; echo $?)" "3.0.0 config check refuses it" "exit 1" "exit ${RC}"
verdict "$(names robots "${SAID}" || names referer_strategy "${SAID}"; echo $?)" \
    "and the message names a removed key" "robots or referer_strategy" "$(why "${SAID}")"
note "$(why "${SAID}" | cut -c 1-600)"

echo "==> the operator takes out what each refusal names, until it is taken"
cp --recursive "${work}/asis" "${work}/followed"
taken=""
for _ in 1 2 3 4 5 6; do
    checked "${work}/followed"
    [ "${RC}" -eq 0 ] && break
    key="$(why "${SAID}" | sed -n 's/.*unknown field[^`]*`\([A-Za-z_]*\)`.*/\1/p')"
    if [ -z "${key}" ]; then
        note "no key to take out: $(why "${SAID}")"
        break
    fi
    note "taken out, as the message said: ${key}"
    taken="${taken}${key} "
    sed --in-place "/^ *${key}:/d" "${work}"/followed/*.yaml
done
verdict "$([ "${RC}" -eq 0 ]; echo $?)" "then the directory is accepted" "exit 0" "exit ${RC} $([ "${RC}" -eq 0 ] || why "${SAID}")"
got="$(tr ' ' '\n' <<< "${taken}" | sed '/^$/d' | sort | tr '\n' ' ')"
verdict "$([ "${got}" = "referer_strategy robots " ]; echo $?)" \
    "and no other key had to go" "referer_strategy robots" "${got}"
platforms="$(jq '.policies.consent_platforms' <<< "${REPORT}" 2> /dev/null)"
verdict "$([ "${platforms:-0}" -gt 0 ] 2> /dev/null; echo $?)" \
    "config check says the consent platforms" "consent_platforms above 0" "${platforms:-nothing}"

# The same by hand, so that the single keys do not hang on the messages above.
cp --recursive "${work}/asis" "${work}/clean"
sed --in-place '/^  robots: ignore$/d; /^  referer_strategy: direct$/d' "${work}/clean/domains.yaml"
checked "${work}/clean"
must verdict "$([ "${RC}" -eq 0 ]; echo $?)" "the directory without its two removed lines is accepted" "exit 0" "exit ${RC} $([ "${RC}" -eq 0 ] || why "${SAID}")"

# One removed key each, in the otherwise accepted directory. The neutral folder
# names keep a path in a message from passing for the key.
keys=(robots robots referer_strategy referer_strategy render escalate)
where=("in defaults" "in a domain's entry" "in defaults" "in a domain's entry" "in a domain's entry" "in a block signature")
for i in "${!keys[@]}"; do
    dir="${work}/v$((i + 1))"
    cp --recursive "${work}/clean" "${dir}"
    case "$i" in
    0) sed --in-place '/^defaults:$/a\  robots: enforce' "${dir}/domains.yaml" ;;
    1) printf '  page-b.test: { robots: enforce }\n' >> "${dir}/domains.yaml" ;;
    2) sed --in-place '/^defaults:$/a\  referer_strategy: none' "${dir}/domains.yaml" ;;
    3) printf '  page-b.test: { referer_strategy: search_engine }\n' >> "${dir}/domains.yaml" ;;
    4) printf '  page-b.test: { render: browser }\n' >> "${dir}/domains.yaml" ;;
    5) sed --in-place '0,/^  - id:/s/^  - id:.*/&\n    escalate: true/' "${dir}/block-signatures.yaml" ;;
    esac
    if ! grep --quiet "[ {]${keys[$i]}:" <(cat "${dir}/domains.yaml" "${dir}/block-signatures.yaml" | grep -v '^ *#'); then
        echo "BROKEN the key ${keys[$i]} did not get into v$((i + 1))"
        exit 2
    fi
done

echo "==> what 2.2.1 said of each"
for i in "${!keys[@]}"; do
    checked "${work}/v$((i + 1))" kage:2.2.1
    case "${keys[$i]}" in
    robots | referer_strategy) wanted=0 ;;
    *) wanted=1 ;;
    esac
    verdict "$([ "${RC}" -eq "${wanted}" ]; echo $?)" "2.2.1, ${keys[$i]} ${where[$i]}" "exit ${wanted}" \
        "exit ${RC} $([ "${RC}" -eq 0 ] || why "${SAID}")"
done

echo "==> each alone: config check"
for i in "${!keys[@]}"; do
    checked "${work}/v$((i + 1))"
    verdict "$([ "${RC}" -eq 1 ] && names "${keys[$i]}" "${SAID}"; echo $?)" \
        "config check, ${keys[$i]} ${where[$i]}" "exit 1, names ${keys[$i]}" "exit ${RC}: $(why "${SAID}")"
done

# The starts and the reload need a database: the world's.
up || exit 3

echo "==> the start and the running server: the directory as it is"
put "${work}/asis"
start_kage
verdict "$([ "${RC}" -ne 0 ]; echo $?)" "docker compose up does not bring kage up with it" "up fails" "up exit ${RC}"
CALL_LIMIT=10 ready_now
verdict "$([ "${STATUS}" != 200 ]; echo $?)" "and nothing serves" "no 200 of /readyz" "HTTP ${STATUS}"
SAID="$(klog kage)"
verdict "$(names robots "${SAID}" || names referer_strategy "${SAID}"; echo $?)" \
    "and its log names a removed key" "robots or referer_strategy" "$(why "${SAID}")"
keep_logs > /dev/null 2>&1
svc stop kage > /dev/null 2>&1

echo "==> without its removed lines: the start"
put "${work}/clean"
start_kage
verdict "$([ "${RC}" -eq 0 ]; echo $?)" "kage starts with it" "up succeeds" "up exit ${RC}"
must ready 180
line="$(plain "$(klog kage)" | grep -m 1 'policies loaded')"
platforms="$(sed -n 's/.*consent_platforms[^0-9]*\([0-9][0-9]*\).*/\1/p' <<< "${line}")"
verdict "$([ "${platforms:-0}" -gt 0 ]; echo $?)" \
    "the line policies loaded says the consent platforms" "consent_platforms above 0" "${platforms:-no such line}"

echo "==> each alone: the reload of a running server"
cp --recursive "${work}/clean" "${work}/good"
printf '  page-a.test: { min_level: 2 }\n' >> "${work}/good/domains.yaml"
for i in "${!keys[@]}"; do
    put "${work}/good"
    call POST /v1/admin/policies/reload '' "$(admin)"
    before="${STATUS}"
    call GET /v1/policies/domains/page-a.test
    level="$(value .min_level)"
    if [ "${before}" != 200 ] || [ "${level}" != 2 ]; then
        verdict 1 "the good directory is in force before ${keys[$i]}" "reload 200, min_level 2" "reload ${before}, min_level ${level}"
        continue
    fi
    # The bad file also says 3 for page-a.test: it must not be taken.
    cp --recursive "${work}/v$((i + 1))" "${work}/r$((i + 1))"
    printf '  page-a.test: { min_level: 3 }\n' >> "${work}/r$((i + 1))/domains.yaml"
    put "${work}/r$((i + 1))"
    call POST /v1/admin/policies/reload '' "$(admin)"
    said="$(value '.detail // .title // empty')"
    ok=1
    if [ "${STATUS}" = 422 ] && [ "$(value .code)" = validation_failed ] && grep --quiet --word-regexp -- "${keys[$i]}" <<< "${said}"; then ok=0; fi
    verdict "${ok}" "reload, ${keys[$i]} ${where[$i]}" "422 validation_failed, names ${keys[$i]}" "HTTP ${STATUS} $(value .code): ${said}"
    call GET /v1/policies/domains/page-a.test
    level="$(value .min_level)"
    verdict "$([ "${level}" = 2 ]; echo $?)" "the policies in force stay (${keys[$i]} ${where[$i]})" "min_level 2" "min_level ${level}"
done

echo "==> each alone: the start"
put "${work}/clean"
svc stop kage > /dev/null 2>&1
for i in "${!keys[@]}"; do
    put "${work}/v$((i + 1))"
    served_once
    ok=1
    if [ "${RC}" = 1 ] && names "${keys[$i]}" "${SAID}"; then ok=0; fi
    verdict "${ok}" "kage serve, ${keys[$i]} ${where[$i]}" "exit 1, names ${keys[$i]}" "exit ${RC}: $(why "${SAID}")"
done
finish
