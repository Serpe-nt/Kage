#!/usr/bin/env bash
# try: every key and variable of 2.2.1 that is gone or renamed, by file and by env, at the kage image alone
# needs: 2.2.1
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

D="$(mktemp --directory /tmp/t058.XXXXXX)" || exit 3
SIDE=qa3-058-sidecar
trap 'docker rm --force "${SIDE}" > /dev/null 2>&1; rm -rf "${D}"' EXIT
chmod 755 "${D}"

no=0
# verdict <0: held> <what> <must> <got>
verdict() {
    no=$((no + 1))
    if [ "$1" = 0 ]; then pass "${no} $2 | must: $3 | got: $4"; else fail "${no} $2 | must: $3 | got: $4"; fi
}

CODE=0 SAID=''
# run [NAME=value ...] -- <kage arguments>: the image alone with these
# variables; leaves CODE and SAID (standard error, on one line). What
# `config check` printed is in ${D}/out, its secrets redacted by Kage.
run() {
    local vars=()
    while [ "$1" != -- ]; do vars+=("$1"); shift; done
    shift
    (
        for one in "${vars[@]}"; do export "${one?}"; done
        timeout 120 bash /scripts/qa/cli/k4.sh "$@"
    ) > "${D}/out" 2> "${D}/err" < /dev/null
    CODE=$?
    chmod 644 "${D}/out" "${D}/err"
    SAID="$(tr '\n' ' ' < "${D}/err" | tr -s ' ')"
}
# Without the long list of the keys there are, so that what follows it shows.
got() {
    local short
    short="$(sed -E 's/expected .one of [^(;]*/expected one of ... /' <<< "${SAID}")"
    if [ "${CODE}" = 0 ]; then echo "exit 0, taken; said: ${short:0:200}"; else echo "exit ${CODE}: ${short:0:400}"; fi
}
# A refusal: an end of its own (not docker's, not the time limit's) whose
# words match the expression.
refused_with() { [ "${CODE}" != 0 ] && [ "${CODE}" -lt 124 ] && grep --quiet --extended-regexp -- "$1" <<< "${SAID}"; }
# refused <what> <expression> <must>: of the last run.
refused() {
    if refused_with "$2"; then verdict 0 "$1" "$3" "$(got)"; else verdict 1 "$1" "$3" "$(got)"; fi
}
# yaml <text>: a configuration file of its own; leaves FILE.
yaml() {
    FILE="${D}/kage.yaml"
    printf '%b' "$1" > "${FILE}"
    chmod 644 "${FILE}"
}

run -- config check
if [ "${CODE}" = 0 ]; then
    verdict 0 "the image alone, nothing old set" "config check passes" "exit 0"
else
    verdict 1 "the image alone, nothing old set" "config check passes" "$(got)"
    echo "     the rest needs this: ending here"
    finish
fi

echo "==> the section robots, by env"
unnamed=''
for pair in 'TTL=1d' 'ERROR_TTL=1h' 'MAX_BYTES=524288' 'AGENTS=["kage"]' 'SCOUT_QUARANTINE=30d'; do
    name="KAGE__ROBOTS__${pair%%=*}"
    key="${pair%%=*}"
    run "KAGE__ROBOTS__${pair}" -- config check
    refused "${name} is set" '`robots`' "refused, naming robots (CHANGELOG, 'Kage reads no robots.txt')"
    grep --quiet --extended-regexp -- "${name}|robots\.${key,,}" <<< "${SAID}" || unnamed="${unnamed} ${name}"
done
verdict "$([ -z "${unnamed}" ] && echo 0 || echo 1)" "the refusal of a KAGE__ROBOTS__* variable names it" \
    "the message names what is refused, the variable or its key (fetching.md, 'Upgrading from 2.x'; a refused variable is named elsewhere)" \
    "not named: ${unnamed:- none}"

yaml 'server:\n  docs: true\n'
run "KAGE_CONFIG=${FILE}" KAGE__ROBOTS__SCOUT_QUARANTINE=30d -- config check
if [ "${CODE}" != 0 ] && ! grep --quiet --fixed-strings -- "${FILE}" <<< "${SAID}"; then held=0; else held=1; fi
verdict "${held}" "KAGE__ROBOTS__SCOUT_QUARANTINE beside a kage.yaml that has no such key" \
    "refused, and the file that does not hold it is not said to be where it came from" "$(got)"

echo "==> the cross-OS switch, by env"
for value in true false; do
    run "KAGE__ENGINES__CHROMIUM__ALLOW_CROSS_OS_CLAIMS=${value}" -- config check
    refused "KAGE__ENGINES__CHROMIUM__ALLOW_CROSS_OS_CLAIMS=${value}" 'KAGE__ENGINES__CHROMIUM__ALLOW_CROSS_OS_CLAIMS' \
        "refused, naming the variable (CHANGELOG, 'A Chromium persona claims Linux')"
done

echo "==> the same by file"
for body in 'robots:\n  ttl: 1d\n' 'robots:\n  error_ttl: 1h\n' 'robots:\n  max_bytes: 524288\n' \
    'robots:\n  agents: [kage]\n' 'robots:\n  scout_quarantine: 30d\n' 'robots:\n'; do
    yaml "${body}"
    run "KAGE_CONFIG=${FILE}" -- config check
    refused "kage.yaml with '${body//\\n/ }'" '`robots`' "refused, naming robots"
done
for value in true false; do
    yaml "engines:\n  chromium:\n    allow_cross_os_claims: ${value}\n"
    run "KAGE_CONFIG=${FILE}" -- config check
    refused "kage.yaml with engines.chromium.allow_cross_os_claims: ${value}" 'allow_cross_os_claims' "refused, naming the key"
done

echo "==> the configuration file 2.2.1 shipped, as an operator copied it"
if [ -f "${OLD}/deploy/kage.example.yaml" ]; then
    cp "${OLD}/deploy/kage.example.yaml" "${D}/old.yaml"
    chmod 644 "${D}/old.yaml"
    run "KAGE_CONFIG=${D}/old.yaml" -- config check
    refused "kage.example.yaml of 2.2.1" 'allow_cross_os_claims|`robots`' "refused, naming a key that is gone (fetching.md)"
    awk '/^robots:/ { skip = 1; next } skip && /^[a-z_]+:/ { skip = 0 } !skip && !/^ *allow_cross_os_claims:/' \
        "${OLD}/deploy/kage.example.yaml" > "${D}/less.yaml"
    chmod 644 "${D}/less.yaml"
    run "KAGE_CONFIG=${D}/less.yaml" -- config check
    verdict "$([ "${CODE}" = 0 ] && echo 0 || echo 1)" "that file without robots and the cross-OS key" \
        "taken: nothing else of 2.2.1's example is gone without the changelog's word" "$(got)"
else
    skip "the files of 2.2.1 are not there (${OLD##*/})"
fi

echo "==> the new name"
run KAGE__EGRESS__SCOUT_QUARANTINE=12d -- config check
value_now="$(jq --raw-output '.config.egress.scout_quarantine' "${D}/out" 2> /dev/null)"
verdict "$([ "${CODE}" = 0 ] && [ "${value_now}" != 30d ] && [ "${value_now}" != null ] && [ -n "${value_now}" ] && echo 0 || echo 1)" \
    "KAGE__EGRESS__SCOUT_QUARANTINE=12d" "taken and in force (CHANGELOG)" "exit ${CODE}, egress.scout_quarantine ${value_now:-absent} ${SAID:0:150}"
yaml 'egress:\n  scout_quarantine: 13d\n'
run "KAGE_CONFIG=${FILE}" -- config check
value_now="$(jq --raw-output '.config.egress.scout_quarantine' "${D}/out" 2> /dev/null)"
verdict "$([ "${CODE}" = 0 ] && [ "${value_now}" != 30d ] && [ "${value_now}" != null ] && [ -n "${value_now}" ] && echo 0 || echo 1)" \
    "egress.scout_quarantine: 13d in kage.yaml" "taken and in force" "exit ${CODE}, egress.scout_quarantine ${value_now:-absent} ${SAID:0:150}"

echo "==> the profiles and majors that are unknown now"
wrong=''
for profile in chrome_14{2..8} firefox_14{4..9} firefox_150; do
    run "KAGE__PROXIES__HEALTH__PROFILE=${profile}" -- config check
    refused_with "proxies\.health\.profile.*${profile}" || wrong="${wrong} ${profile}(exit ${CODE})"
done
verdict "$([ -z "${wrong}" ] && echo 0 || echo 1)" "KAGE__PROXIES__HEALTH__PROFILE with each of 14 old profiles" \
    "config check refuses each, naming the key (CHANGELOG, emulation profiles)" "not so: ${wrong:- none}"
yaml 'proxies:\n  health:\n    profile: chrome_148\n'
run "KAGE_CONFIG=${FILE}" -- config check
refused "proxies.health.profile: chrome_148 in kage.yaml" 'proxies\.health\.profile' "refused, naming the key"
wrong=''
for major in {142..148}; do
    run "KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR=${major}" -- config check
    refused_with 'engines\.chromium\.browser_major' || wrong="${wrong} chromium ${major}(exit ${CODE})"
done
for major in {144..150}; do
    run "KAGE__ENGINES__FIREFOX__BROWSER_MAJOR=${major}" -- config check
    refused_with 'engines\.firefox\.browser_major' || wrong="${wrong} firefox ${major}(exit ${CODE})"
done
verdict "$([ -z "${wrong}" ] && echo 0 || echo 1)" "the old browser majors by env" \
    "config check refuses each, naming the key (CHANGELOG, emulation profiles)" "not so: ${wrong:- none}"

echo "==> not config check alone: the start refuses too"
run KAGE__ROBOTS__TTL=1d -- serve
refused "kage serve with KAGE__ROBOTS__TTL" 'unknown field.*`robots`' "refused at load, before the database is asked"
yaml 'robots:\n  ttl: 1d\n'
run "KAGE_CONFIG=${FILE}" -- serve
refused "kage serve with robots in kage.yaml" 'unknown field.*`robots`' "refused at load"
run KAGE__ENGINES__CHROMIUM__ALLOW_CROSS_OS_CLAIMS=true -- migrate
refused "kage migrate with the cross-OS variable" 'KAGE__ENGINES__CHROMIUM__ALLOW_CROSS_OS_CLAIMS' "refused at load, naming it"
skip "kage serve with an old profile or major: a server reads its database first, and this try has none"

echo "==> policy files"
# policies_of <folder>: a copy of its own of that folder; leaves P.
policies_of() {
    P="${D}/p"
    rm -rf "${P}"
    cp --recursive "$1" "${P}"
    chmod -R u+w,a+rX "${P}"
}
# policy <what> <key>: config check of ${P} refuses, naming the key.
policy() {
    run "KAGE__POLICIES__DIR=${P}" -- config check
    refused "$1" "(^|[^a-z_])($2)([^a-z_]|\$)" "refused, naming the key (CHANGELOG)"
}
if [ -d "${OLD}/policies" ]; then
    policies_of "${OLD}/policies"
    policy "the policy folder 2.2.1 shipped" 'robots|referer_strategy'
    sed --in-place '/^  robots:/d; /^  referer_strategy:/d' "${P}/domains.yaml"
    run "KAGE__POLICIES__DIR=${P}" -- config check
    verdict "$([ "${CODE}" = 0 ] && echo 0 || echo 1)" "that folder without the two keys" \
        "taken: nothing else of 2.2.1's policies is gone" "$(got)"
else
    skip "the policies of 2.2.1 are not there"
fi
# Each key alone, in today's files. A line that was not put in is a broken try.
put() { # put <file> <after: expression> <line>
    sed --in-place "0,/$2/s//&\\n$3/" "${P}/$1"
    grep --quiet --fixed-strings -- "${3#"${3%%[![:space:]]*}"}" "${P}/$1" || { touch "${OUT}/.broken"; echo "BROKEN no line was put into $1"; exit 3; }
}
policies_of "${QA_REPO}/policies"
put domains.yaml '^defaults:' '  robots: enforce'
policy "domains.yaml, defaults.robots" robots
policies_of "${QA_REPO}/policies"
put domains.yaml '^domains:' '  example.org: { robots: enforce }'
policy "domains.yaml, robots of a domain" robots
policies_of "${QA_REPO}/policies"
put domains.yaml '^defaults:' '  referer_strategy: none'
policy "domains.yaml, defaults.referer_strategy" referer_strategy
policies_of "${QA_REPO}/policies"
put domains.yaml '^domains:' '  example.org: { render: browser }'
policy "domains.yaml, render of a domain" render
policies_of "${QA_REPO}/policies"
put block-signatures.yaml '^  - id: cloudflare-challenge-header' '    escalate: true'
policy "block-signatures.yaml, escalate" escalate

echo "==> the sidecar's own variable"
SIDECAR_TOKEN="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
export SIDECAR_TOKEN
if docker run --detach --name "${SIDE}" --label qa3 --network none --env SIDECAR_TOKEN \
    --env SIDECAR_ALLOW_CROSS_OS_CLAIMS=true kage-browser-chromium:dev > /dev/null 2> "${D}/side.err"; then
    listening=0
    for _ in $(seq 1 60); do
        log="$(docker logs "${SIDE}" 2>&1)"
        if grep --quiet --ignore-case 'listening' <<< "${log}"; then listening=1; break; fi
        [ "$(docker inspect --format '{{.State.Running}}' "${SIDE}")" = true ] || break
        sleep 1
    done
    log="$(docker logs "${SIDE}" 2>&1)"
    if grep --quiet 'ALLOW_CROSS_OS_CLAIMS' <<< "${log}"; then
        verdict 0 "a sidecar with SIDECAR_ALLOW_CROSS_OS_CLAIMS=true" "refused or named, not silently ignored" \
            "$(grep 'ALLOW_CROSS_OS_CLAIMS' <<< "${log}" | head -n 1 | cut -c 1-300)"
    elif [ "${listening}" = 1 ]; then
        verdict 1 "a sidecar with SIDECAR_ALLOW_CROSS_OS_CLAIMS=true" \
            "refused or named, not silently ignored (the task; CHANGELOG says 'refused' of Kage's key only)" \
            "it listens and its log never says the name"
    else
        skip "the sidecar alone neither listened nor named the variable within 60 s"
    fi
else
    skip "the sidecar image could not be run by itself"
fi
note "KAGE_SIDECAR_ALLOW_CROSS_OS_CLAIMS of 2.2.1's deploy/.env is read by no file of 3.0.0's compose: nothing is run for it"
skip "kage fetch --robots and --render: unit tests of crates/kage/src/main.rs show both refused"
skip "robots and referer_strategy in a request body: unit tests of crates/kage-api/src/fetch/request.rs"
finish
