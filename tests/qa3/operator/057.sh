#!/usr/bin/env bash
# try: every setting of the example left out once; each secret missing, empty and by _FILE (the image alone)
# limit: 30m
#
# Kind K: no world. `kage_alone` fills empty and missing secrets in, so the
# image is run here by a function of the try's own, with no network.
# The numbers [M n] are the steps under "Must" of the notes of agent 057.
#
# Where this differs from what an operator does, and why:
#   - the image's ENV sets server.bind, policies.dir, artifacts.dir and
#     personas.dir, which would hide the example's values: they are taken out
#     of the container (`--env NAME` with no value anywhere), and the working
#     directory is /etc/kage, so that `policies` is the shipped folder. 1.4
#     names what differs in the image as it is;
#   - a setting is left out by deleting its own lines from the example; a
#     header over it stays, as it would in an editor;
#   - keys inside list entries are not settings (a list is replaced whole);
#   - compose and scripts/dev-secrets.sh (part 6) run in a copy of deploy/ and
#     scripts/; only `docker compose config`, nothing is started. The
#     message's `just setup` is run as what it does for deploy/.env:
#     scripts/dev-secrets.sh.
# Shown by tests already, and left out: a secret written into kage.yaml
# (kage-core `every_secret_is_refused_in_the_configuration_file`).
set -uo pipefail
source "${QA3}/lib.sh"

IMAGE="${KAGE_IMAGE:-kage:dev}"
EXAMPLE="${QA_REPO}/deploy/kage.example.yaml"

work="$(mktemp --directory)" # what the container reads (/cfg)
priv="$(mktemp --directory)" # what it said
copy="$(mktemp --directory)" # part 6; holds a deploy/.env
chmod 755 "${work}"

cleanup() {
    local left
    left="$(docker ps --all --quiet --filter label=qa3-057 2> /dev/null)"
    if [ -n "${left}" ]; then docker rm --force ${left} > /dev/null 2>&1; fi
    rm -rf "${work}" "${priv}" "${copy}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

hex() { head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }
DBPASS="$(hex 16)"
DB="postgres://qa:${DBPASS}@db.invalid:5432/qa"
TOKEN="$(hex 24)"
MASTER="$(hex 32)"
OPT="$(hex 16)" # stands in the optional secrets

# clean <text>: without any secret of this try.
clean() {
    local text="$1" secret
    for secret in "${DB}" "${DBPASS}" "${TOKEN}" "${MASTER}" "${MASTER:1}" "${OPT}"; do text="${text//"${secret}"/[secret]}"; done
    printf '%s' "${text}"
}
leaks() { [ "$(clean "$1")" != "$1" ]; }

NO=0
# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(clean "${NO} $1 | must: $2 | got: $3" | tr '\n' ' ' | head -c 900)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}

# kage [NAME=value ...] -- <arguments>: the image by itself. Leaves RC, SOUT,
# SERR. AS_IMAGE=1 keeps the image's own environment.
AS_IMAGE=0
RC=0 SOUT='' SERR=''
kage() {
    local envs=() unset=()
    while [ "$1" != -- ]; do
        envs+=(--env "$1")
        shift
    done
    shift
    if [ "${AS_IMAGE}" = 0 ]; then
        unset=(--env KAGE__SERVER__BIND --env KAGE__POLICIES__DIR --env KAGE__ARTIFACTS__DIR --env KAGE__PERSONAS__DIR)
    fi
    RC=0
    env -u KAGE__SERVER__BIND -u KAGE__POLICIES__DIR -u KAGE__ARTIFACTS__DIR -u KAGE__PERSONAS__DIR \
        timeout 60 docker run --rm --label qa3-057 --network none --workdir /etc/kage \
        --volume "${work}:/cfg:ro" "${unset[@]}" "${envs[@]}" "${IMAGE}" "$@" > "${priv}/out" 2> "${priv}/err" || RC=$?
    SOUT="$(cat "${priv}/out")" SERR="$(cat "${priv}/err")"
}
effective() { jq --sort-keys --compact-output .config <<< "${SOUT}" 2> /dev/null; }
# differs <json> <json>: the dotted keys that are not the same in both.
differs() {
    jq --null-input --compact-output --argjson a "$1" --argjson b "$2" \
        '[([$a, $b][] | paths(type != "object" and type != "array")), ([$a, $b][] | paths(type == "array"))] | unique
         | map(. as $p | select(($a | try getpath($p) catch "gone") != ($b | try getpath($p) catch "gone")) | map(tostring) | join("."))'
}
said() { if [ "${RC}" = 0 ]; then echo "exit 0"; else echo "exit ${RC}: $(tr '\n' ' ' <<< "${SERR}" | tail -c 500)"; fi; }
# refused_naming <text>: the last run failed and its words have the text.
refused_naming() { [ "${RC}" != 0 ] && [ "${RC}" != 124 ] && grep --quiet --fixed-strings -- "$1" <<< "${SERR}${SOUT}" && ! leaks "${SERR}${SOUT}" && echo yes; }

THREE=("KAGE__DATABASE__URL=${DB}" "KAGE__SIDECAR__TOKEN=${TOKEN}" "KAGE__SECRETS__MASTER_KEY=${MASTER}")

echo "==> 1 the defaults and the example [M1 M2]"
kage "${THREE[@]}" -- config check
DEFAULTS="$(effective)"
must chk "config check with the three required secrets and no file" "accepted" "$(said)" "$([ "${RC}" = 0 ] && [ -n "${DEFAULTS}" ] && echo yes)"
chk "nothing it prints holds a secret" "no secret in stdout or stderr" "$(leaks "${SOUT}${SERR}" && echo 'a secret is printed' || echo none)" "$(leaks "${SOUT}${SERR}" || echo yes)"
must chk "the image's own variables are out of the way" "127.0.0.1:8080 policies" \
    "$(jq --raw-output '.server.bind + " " + .policies.dir' <<< "${DEFAULTS}")" \
    "$([ "$(jq --raw-output '.server.bind + " " + .policies.dir' <<< "${DEFAULTS}")" = "127.0.0.1:8080 policies" ] && echo yes)"
tr -d '\r' < "${EXAMPLE}" > "${work}/full.yaml"
chmod 644 "${work}/full.yaml"
kage "${THREE[@]}" -- config check --config /cfg/full.yaml
FULL="$(effective)"
must chk "the whole example as the file" "accepted" "$(said)" "$([ "${RC}" = 0 ] && [ -n "${FULL}" ] && echo yes)"
chk "the example and no file give the same" "no key differs" "$(differs "${FULL}" "${DEFAULTS}")" "$([ "${FULL}" = "${DEFAULTS}" ] && echo yes)"
AS_IMAGE=1
kage "${THREE[@]}" -- config check --config /cfg/full.yaml
AS_IMAGE=0
note "in the image as it is, these keys of the file are overridden by the image's ENV: $(differs "$(effective)" "${FULL}")"

echo "==> 2 every setting of the example left out once [M3]"
# The settings of the example: first line, last line, kind, key, value.
awk '
    function indent(s) { match(s, /^ */); return RLENGTH }
    { lines[NR] = $0 }
    END {
        list = -1
        for (i = 1; i <= NR; i++) {
            s = lines[i]
            if (s ~ /^ *(#.*)?$/) continue
            d = indent(s)
            if (list >= 0 && d > list) continue
            list = -1
            if (s ~ /^ *- /) { list = d; continue }
            if (s !~ /^ *[a-z0-9_]+:( |$)/) continue
            key = s; sub(/^ */, "", key); value = key
            sub(/:.*/, "", key); sub(/^[a-z0-9_]+: */, "", value); sub(/ +#.*$/, "", value)
            while (depth > 0 && at[depth] >= d) depth--
            depth++; at[depth] = d; name[depth] = key
            path = name[1]
            for (j = 2; j <= depth; j++) path = path "." name[j]
            last = NR; first = ""
            for (k = i + 1; k <= NR; k++) {
                t = lines[k]
                if (t ~ /^ *(#.*)?$/) continue
                if (indent(t) <= d) { last = k - 1; break }
                if (first == "") first = t
            }
            kind = "key"
            if (value == "") { kind = (first ~ /^ *[a-z0-9_]+:( |$)/) ? "section" : "list"; value = "-" }
            print i, last, kind, path, value
        }
    }' "${work}/full.yaml" > "${priv}/settings"
count="$(wc -l < "${priv}/settings")"
must chk "the settings found in the example" "more than 200" "${count}" "$([ "${count}" -gt 200 ] && echo yes)"

emptied=()
while read -r first last kind path value <&3; do
    sed "${first},${last}d" "${work}/full.yaml" > "${work}/without.yaml"
    chmod 644 "${work}/without.yaml"
    kage "${THREE[@]}" -- config check --config /cfg/without.yaml
    ok='' got=''
    if [ "${RC}" = 0 ]; then
        now="$(effective)"
        other="$(differs "${now}" "${FULL}")"
        if [ "${kind}" = key ]; then
            got="$(jq --compact-output --arg p "${path}" 'getpath($p | split("."))' <<< "${now}")"
            # the value the example shows, read as JSON where it is JSON
            same="$(jq --null-input --argjson got "${got}" --arg shown "${value}" \
                '($shown | try fromjson catch $shown) as $w | $got == $w or ($got | tostring) == $shown')"
            if [ "${same}" = true ] && [ "${other}" = "[]" ]; then ok=yes; fi
            if [ "${other}" != "[]" ]; then got="${got}; other keys differ: ${other}"; fi
        else
            got="keys that differ: ${other}"
            if [ "${other}" = "[]" ]; then ok=yes; fi
        fi
    else
        got="$(said)"
        emptied+=("${path}")
        # is it the header that stayed with nothing under it?
        if [[ "${path}" == *.* ]]; then
            range="$(awk -v p="${path%.*}" '$4 == p { print $1 "," $2 }' "${priv}/settings")"
            sed "${range:-\$}d" "${work}/full.yaml" > "${work}/without.yaml"
            kage "${THREE[@]}" -- config check --config /cfg/without.yaml
            if [ -n "${range}" ] && [ "${RC}" = 0 ]; then
                got="${got} (with the header ${path%.*}: taken out too: accepted, differing keys $(differs "$(effective)" "${FULL}"))"
            fi
        fi
    fi
    if [ "${kind}" = key ]; then
        chk "without ${path}" "accepted, ${path} = ${value}, the rest as in the example" "${got}" "${ok}"
    else
        chk "without the whole ${kind} ${path}" "accepted, the same as with it" "${got}" "${ok}"
    fi
done 3< "${priv}/settings"
note "settings whose removal is refused: ${emptied[*]:-none}"

echo "==> 3 what the example says of single settings [M3]"
pairs="$(sed '/^server:/,$d' "${work}/full.yaml" | grep --only-matching --extended-regexp 'KAGE__[A-Z_]+=[a-z0-9]+')"
found="$(grep --count . <<< "${pairs}")"
chk "examples of a variable in the example's head" "at least 3" "${found}" "$([ "${found}" -ge 3 ] && echo yes)"
for pair in ${pairs}; do
    name="${pair%%=*}" value="${pair#*=}"
    key="$(sed 's/^KAGE__//; s/__/./g' <<< "${name}" | tr '[:upper:]' '[:lower:]')"
    kage "${THREE[@]}" "${pair}" -- config check
    ok='' got="$(said)"
    if [ "${RC}" = 0 ]; then
        now="$(effective)"
        got="${key} = $(jq --compact-output --arg p "${key}" 'getpath($p | split("."))' <<< "${now}"), differing keys $(differs "${now}" "${FULL}")"
        [ "$(differs "${now}" "${FULL}")" = "[\"${key}\"]" ] && [ "$(jq --compact-output --arg p "${key}" 'getpath($p | split("."))' <<< "${now}")" = "${value}" ] && ok=yes
    fi
    chk "the head's own example ${pair}, typed" "accepted, ${key} = ${value}, the others keep their default" "${got}" "${ok}"
done
printf 'server:\n  healthcheck_addr: 127.0.0.1:9\n' > "${work}/health.yaml"
chmod 644 "${work}/health.yaml"
kage KAGE_CONFIG=/cfg/health.yaml -- healthcheck
chk "server.healthcheck_addr in the file ('Address kage healthcheck probes'), no secrets [M9]" "probes 127.0.0.1:9" "$(said)" \
    "$(grep --quiet --extended-regexp '127\.0\.0\.1:9([^0-9]|$)' <<< "${SERR}" && echo yes)"
kage KAGE__SERVER__HEALTHCHECK_ADDR=127.0.0.1:9 -- healthcheck
chk "the same by its variable, no secrets [M9]" "probes 127.0.0.1:9 and asks for no secret" "$(said)" \
    "$(grep --quiet --extended-regexp '127\.0\.0\.1:9([^0-9]|$)' <<< "${SERR}" && ! grep --quiet 'missing required' <<< "${SERR}" && echo yes)"

echo "==> 4 each required secret: missing, empty, by _FILE [M4 to M8]"
mkdir "${work}/dir"
chmod 755 "${work}/dir"
# file <name> <printf format> <value>: a file the container can read.
file() {
    printf "$2" "$3" > "${work}/$1"
    chmod 644 "${work}/$1"
}
file empty '%s' ''
file newline_only '%s\n' ''
NAMES=(KAGE__DATABASE__URL KAGE__SIDECAR__TOKEN KAGE__SECRETS__MASTER_KEY)
KEYS=(database.url sidecar.token secrets.master_key)
VALUES=("${DB}" "${TOKEN}" "${MASTER}")
# only_missing <name>: refused, that one listed as missing and no other.
only_missing() {
    [ "$(refused_naming "missing required secret(s): $1")" = yes ] || return
    local other
    for other in "${NAMES[@]}"; do
        if [ "${other}" != "$1" ] && grep --quiet --fixed-strings "${other}" <<< "${SERR}"; then return; fi
    done
    echo yes
}
for i in 0 1 2; do
    s="${NAMES[$i]}" key="${KEYS[$i]}" v="${VALUES[$i]}"
    others=()
    for j in 0 1 2; do [ "$j" = "$i" ] || others+=("${NAMES[$j]}=${VALUES[$j]}"); done

    kage "${others[@]}" -- config check
    chk "${s} not set" "refused, it alone named as missing" "$(said)" "$(only_missing "${s}")"
    kage "${others[@]}" "${s}=" -- config check
    chk "${s} empty" "refused, it alone named as missing" "$(said)" "$(only_missing "${s}")"
    kage "${others[@]}" -- serve
    chk "kage serve without ${s}" "stops, naming it" "$(said)" "$(refused_naming "${s}")"

    for form in '%s\n:ending in a newline' '%s:without a newline' '%s\r\n:ending in CR LF'; do
        file secret "${form%%:*}" "${v}"
        kage "${others[@]}" "${s}_FILE=/cfg/secret" -- config check
        ok=''
        [ "${RC}" = 0 ] && [ "$(jq --raw-output ".config.${key}" <<< "${SOUT}")" = '[redacted]' ] && ! leaks "${SOUT}${SERR}" && ok=yes
        chk "${s}_FILE, a file ${form#*:}" "accepted, shown as [redacted], printed nowhere" "$(said)" "${ok}"
    done
    for name in empty newline_only; do
        kage "${others[@]}" "${s}_FILE=/cfg/${name}" -- config check
        chk "${s}_FILE, a file that is ${name//_/ }" "refused, ${s} named" "$(said)" "$(refused_naming "${s}")"
    done
    kage "${others[@]}" "${s}_FILE=/cfg/nothing" -- config check
    chk "${s}_FILE names no file" "refused, ${s}_FILE named" "$(said)" "$(refused_naming "${s}_FILE")"
    kage "${others[@]}" "${s}_FILE=/cfg/dir" -- config check
    chk "${s}_FILE names a folder (what Docker makes of a missing bind source)" "refused, ${s}_FILE named" "$(said)" "$(refused_naming "${s}_FILE")"
    file locked '%s\n' "${v}"
    chmod 600 "${work}/locked"
    if [ "$(id -u)" = 65532 ]; then
        skip "${s}_FILE not readable: the try runs as the container's user"
    else
        kage "${others[@]}" "${s}_FILE=/cfg/locked" -- config check
        chk "${s}_FILE that uid 65532 may not read" "refused, ${s}_FILE named" "$(said)" "$(refused_naming "${s}_FILE")"
    fi
    rm -f "${work}/locked"
    kage "${others[@]}" "${s}_FILE=" -- config check
    chk "${s}_FILE empty and ${s} not set" "refused, ${s} named" "$(said)" "$(refused_naming "${s}")"
    file secret '%s\n' "${v}"
    kage "${others[@]}" "${s}=${v}" "${s}_FILE=/cfg/secret" -- config check
    chk "${s} and ${s}_FILE both set" "refused as a conflict, both named" "$(said)" "$(refused_naming "${s} and ${s}_FILE are both set")"
    kage "${others[@]}" "${s}=" "${s}_FILE=/cfg/secret" -- config check
    chk "${s} empty beside its _FILE" "accepted" "$(said)" "$([ "${RC}" = 0 ] && echo yes)"
done

kage -- config check
chk "none of the three" "refused, all three named" "$(said)" \
    "$([ "$(refused_naming "${NAMES[0]}")$(refused_naming "${NAMES[1]}")$(refused_naming "${NAMES[2]}")" = yesyesyes ] && echo yes)"
for command in "migrate" "migrate --check" "key list" "proxy list" "persona list" "job list" "cookies list" \
    "fetch http://fixture.kage.test:8088/ --level 0" "selftest http"; do
    kage "${THREE[0]}" "${THREE[1]}" -- ${command}
    chk "kage ${command} without the master key" "refused, KAGE__SECRETS__MASTER_KEY named" "$(said)" "$(refused_naming KAGE__SECRETS__MASTER_KEY)"
done
kage -- openapi
note "kage openapi with no secret at all: exit ${RC} (spec §17 excepts healthcheck only)"

wrong() {
    local what="$1" key="$2"
    shift 2
    kage "$@" -- config check
    chk "${what}" "refused naming ${key}, the value not printed" "$(said)" "$(refused_naming "${key}")"
}
two=("${THREE[0]}" "${THREE[1]}")
wrong "a master key of 63 characters" secrets.master_key "${two[@]}" "KAGE__SECRETS__MASTER_KEY=${MASTER:1}"
wrong "a master key with a letter that is no hex digit" secrets.master_key "${two[@]}" "KAGE__SECRETS__MASTER_KEY=g${MASTER:1}"
file secret '%s\n\n' "${MASTER}"
wrong "a master key file that ends in an empty line" secrets.master_key "${two[@]}" KAGE__SECRETS__MASTER_KEY_FILE=/cfg/secret
wrong "a database URL of another scheme" database.url "KAGE__DATABASE__URL=mysql://qa:${DBPASS}@db.invalid/qa" "${THREE[1]}" "${THREE[2]}"

echo "==> 5 the optional secrets [M11]"
NAMES5=(KAGE__WEBSHARE__API_KEY KAGE__REPUTATION__ABUSEIPDB_KEY KAGE__PROXIES__STATIC_LIST KAGE__LIST_URL__SOURCES)
KEYS5=(webshare.api_key reputation.abuseipdb_key proxies.static_list list_url.sources)
PROVIDER5=(webshare '' static list_url)
printf '%s\n' "${OPT}" > "${work}/opt0"
printf '%s\n' "${OPT}" > "${work}/opt1"
printf 'proxy.invalid:3128:qa:%s:DE\n' "${OPT}" > "${work}/opt2"
printf 'sources:\n  - name: a\n    url: https://vendor.invalid/%s\n    country: DE\n' "${OPT}" > "${work}/opt3"
chmod 644 "${work}"/opt?
for i in 0 1 2 3; do
    s="${NAMES5[$i]}" key="${KEYS5[$i]}"
    # form of the variable : what the key shows
    for form in "${s}=:null" "${s}_FILE=/cfg/empty:null" "${s}_FILE=/cfg/opt${i}:[redacted]"; do
        kage "${THREE[@]}" "${form%:*}" -- config check
        got="$(said)" ok=''
        if [ "${RC}" = 0 ]; then
            got="${key} = $(jq --raw-output ".config.${key}" <<< "${SOUT}")"
            [ "$(jq --raw-output ".config.${key}" <<< "${SOUT}")" = "${form##*:}" ] && ! leaks "${SOUT}${SERR}" && ok=yes
        fi
        chk "optional ${form%:*}" "accepted, ${key} = ${form##*:}" "${got}" "${ok}"
    done
    kage "${THREE[@]}" "${s}_FILE=/cfg/nothing" -- config check
    chk "optional ${s}_FILE names no file" "refused, ${s}_FILE named" "$(said)" "$(refused_naming "${s}_FILE")"
    provider="${PROVIDER5[$i]}"
    [ -n "${provider}" ] || continue
    for form in "" "${s}=" "${s}_FILE=/cfg/empty"; do
        extra=()
        [ -z "${form}" ] || extra=("${form}")
        kage "${THREE[@]}" "KAGE__PROXIES__PROVIDER=${provider}" "${extra[@]}" -- config check
        chk "proxies.provider ${provider} with ${form:-its secret not set}" "refused, ${s} named as missing" "$(said)" \
            "$(refused_naming "missing required secret(s): ${s}")"
    done
done

echo "==> 6 the same three with the shipped compose file and scripts/dev-secrets.sh [M4 M5]"
cp --recursive "${QA_REPO}/deploy" "${QA_REPO}/scripts" "${copy}/"
rm -f "${copy}/deploy/.env"
CRC=0 CSAID=''
compose_says() {
    CRC=0
    CSAID="$(cd "${copy}" && env -u KAGE_POSTGRES_PASSWORD -u KAGE_SIDECAR_TOKEN -u KAGE_MASTER_KEY -u COMPOSE_FILE \
        -u COMPOSE_PROJECT_NAME -u COMPOSE_ENV_FILES timeout 60 docker compose --file deploy/compose.yaml config --quiet 2>&1)" || CRC=$?
    # no line of a public log holds a value of that file
    CSAID="$(sed --regexp-extended 's/[0-9a-f]{32,}/[hex]/g' <<< "${CSAID}" | sed "s|${copy}|<copy>|g" | tr '\n' ' ' | tail -c 400)"
}
remedy() { (cd "${copy}" && env -u KAGE_POSTGRES_PASSWORD -u KAGE_SIDECAR_TOKEN -u KAGE_MASTER_KEY timeout 60 bash scripts/dev-secrets.sh > /dev/null 2>&1); }
remedy
compose_says
must chk "compose after scripts/dev-secrets.sh" "accepted" "exit ${CRC} ${CSAID}" "$([ "${CRC}" = 0 ] && echo yes)"
cp "${copy}/deploy/.env" "${priv}/env.full"
for name in KAGE_POSTGRES_PASSWORD KAGE_SIDECAR_TOKEN KAGE_MASTER_KEY; do
    for state in missing empty; do
        if [ "${state}" = missing ]; then
            sed "/^${name}=/d" "${priv}/env.full" > "${copy}/deploy/.env"
        else
            sed "s/^${name}=.*/${name}=/" "${priv}/env.full" > "${copy}/deploy/.env"
        fi
        compose_says
        chk "compose, ${name} ${state} in deploy/.env" "refused, ${name} named" "exit ${CRC} ${CSAID}" \
            "$([ "${CRC}" != 0 ] && grep --quiet "${name}" <<< "${CSAID}" && echo yes)"
        remedy
        compose_says
        chk "compose, ${name} ${state}, after what the message says to run ('just setup': dev-secrets.sh)" "accepted" \
            "exit ${CRC} ${CSAID}" "$([ "${CRC}" = 0 ] && echo yes)"
    done
done
finish
