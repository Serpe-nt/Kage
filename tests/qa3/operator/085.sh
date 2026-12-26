#!/usr/bin/env bash
# try: the example as the whole configuration; every YAML and env snippet of README and runbooks (the kage image)
# limit: 20m
#
# Kind K: no world. The image is run by a function of the try's own, since
# `kage_alone` sets a proxy list of its own. The snippets are cut out of the
# documents by this script, so a block that is new is tried too, or named.
# The numbers [M n] are the steps under "Must" of the notes of agent 085.
#
# Where this differs from what an operator does, and why:
#   - a kage.yaml snippet is the whole file: pasted under the example it would
#     repeat a top key, which is refused;
#   - a placeholder is replaced, after the block was tried as it stands: "..."
#     in a source's URL, <gid of the host's render group>, <key>, <path>;
#   - compose runs in a copy of deploy/ and scripts/ and only answers `config`;
#     nothing of the stack is started. What it would give `kage` is handed to
#     the image's `config check`;
#   - `kage serve` runs on a Postgres of its own, without sidecars and proxies.
#   - list and source files are mode 644, not chown 65532 and 0400 (proxies.md);
#   - `policies/domains.yaml` is a copy of the shipped folder, given by
#     KAGE__POLICIES__DIR.
# Shown elsewhere, and left out: the example key by key against the defaults
# (kage-core `the_example_file_lists_every_key_at_its_default`; try 057), the
# 2.2.1 names that are gone (try 058).
set -uo pipefail
source "${QA3}/lib.sh"

IMAGE="${KAGE_IMAGE:-kage:dev}"
EXAMPLE="${QA_REPO}/deploy/kage.example.yaml"
DOCS=("${QA_REPO}/README.md" "${QA_REPO}"/docs/runbooks/*.md)

work="$(mktemp --directory)" # what the containers read (/cfg)
priv="$(mktemp --directory)" # what they said
copy="$(mktemp --directory)" # deploy/ and scripts/, with a deploy/.env
chmod 755 "${work}" "${copy}"
NET=qa3-085

cleanup() {
    local left
    left="$(docker ps --all --quiet --filter label=qa3-085 2> /dev/null)"
    if [ -n "${left}" ]; then docker rm --force --volumes ${left} > /dev/null 2>&1; fi
    docker network rm "${NET}" > /dev/null 2>&1
    rm -rf "${work}" "${priv}" "${copy}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

hex() { head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }
DBPASS="$(hex 16)"
TOKEN="$(hex 24)"
MASTER="$(hex 32)"
OPT="$(hex 16)" # stands in the optional secrets
# What must show nowhere: ours, and the passwords and links of the snippets.
HIDDEN=("${DBPASS}" "${TOKEN}" "${MASTER}" "${OPT}" 'pa:ss' 'pa%3Ass' 'download?token=')

# clean <text>: without any of them.
clean() {
    local text="$1" secret
    for secret in "${HIDDEN[@]}"; do
        [ -n "${secret}" ] && text="${text//"${secret}"/[hidden]}"
    done
    printf '%s' "${text}"
}

NO=0
# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(clean "${NO} $1 | must: $2 | got: $3" | tr '\n' ' ' | head -c 900)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
say() { note "$(clean "$*" | tr '\n' ' ' | head -c 600)"; }
passed_over() {
    NO=$((NO + 1))
    skip "$(clean "${NO} $*")"
}

# kage [NAME=value ...] -- <arguments>: the image by itself, as it ships (its
# own ENV stays), with no network. Leaves RC, SOUT, SERR. MOUNTS: more mounts;
# WD: the working directory.
MOUNTS=()
WD=/
RC=0 SOUT='' SERR=''
PRINTED=()
kage() {
    local envs=()
    while [ "$1" != -- ]; do
        envs+=(--env "$1")
        shift
    done
    shift
    RC=0
    timeout 60 docker run --rm --label qa3-085 --network none --workdir "${WD}" \
        --volume "${work}:/cfg:ro" "${MOUNTS[@]}" "${envs[@]}" "${IMAGE}" "$@" > "${priv}/out" 2> "${priv}/err" || RC=$?
    SOUT="$(cat "${priv}/out")" SERR="$(cat "${priv}/err")"
    if [ "$(clean "${SOUT}${SERR}")" != "${SOUT}${SERR}" ]; then PRINTED+=("check $((NO + 1))"); fi
}
said() { if [ "${RC}" = 0 ]; then echo "exit 0"; else echo "exit ${RC}: $(tr '\n' ' ' <<< "${SERR}" | tail -c 500)"; fi; }
refused_naming() { [ "${RC}" != 0 ] && [ "${RC}" != 124 ] && grep --quiet --fixed-strings -- "$1" <<< "${SERR}" && echo yes; }
# The report of `config check`, without where the file was.
report() { jq --sort-keys --compact-output 'del(.config_file)' <<< "${SOUT}" 2> /dev/null; }
# flat <json>: {"a.b.c": value}; a list is one value.
FLAT='def flat($p): if type == "object" and length > 0
    then reduce to_entries[] as $e ({}; . + ($e.value | flat(if $p == "" then $e.key else $p + "." + $e.key end)))
    else {($p): .} end;'
flat() { jq --compact-output "${FLAT} flat(\"\")" <<< "$1" 2> /dev/null; }
# differs <report> <report>: the dotted keys that are not the same.
differs() {
    jq --null-input --compact-output --argjson a "$1" --argjson b "$2" \
        "${FLAT}"' ($a | flat("")) as $x | ($b | flat("")) as $y
        | [($x + $y) | keys[] | select($x[.] != $y[.] or ($x | has(.)) != ($y | has(.)))]' 2> /dev/null
}
# at <dotted> : that value of the last report.
at() { jq --compact-output --arg p "$1" 'getpath($p | split("."))' <<< "${SOUT}" 2> /dev/null; }
# holds <jq expression>: the last run passed and the report says so.
holds() { [ "${RC}" = 0 ] && [ "$(jq "$1" <<< "${SOUT}" 2> /dev/null)" = true ] && echo yes; }
# yaml_json <file>
yaml_json() {
    if command -v yq > /dev/null 2>&1 && yq -o=json '.' "$1" 2> /dev/null; then return 0; fi
    python3 -I -c 'import json,sys,yaml; print(json.dumps(yaml.safe_load(open(sys.argv[1]))))' "$1" 2> /dev/null
}
readable() { chmod -R a+rX "${work}"; }

THREE=("KAGE__DATABASE__URL=postgres://kage:${DBPASS}@db.invalid:5432/kage" "KAGE__SIDECAR__TOKEN=${TOKEN}"
    "KAGE__SECRETS__MASTER_KEY=${MASTER}")

echo "==> 1 the example as the whole configuration [M1 M2 M3]"
tr -d '\r' < "${EXAMPLE}" > "${work}/full.yaml"
mkdir "${work}/wd"
cp "${work}/full.yaml" "${work}/wd/kage.yaml"
readable
kage "${THREE[@]}" -- config check
BASE="$(report)"
must chk "config check with no file at all" "accepted" "$(said)" "$([ "${RC}" = 0 ] && [ -n "${BASE}" ] && echo yes)"
# way <what> <working directory> <config_file it must name> [NAME=value ...] -- <arguments>
way() {
    local what="$1" wd="$2" named="$3" got
    shift 3
    WD="${wd}"
    kage "$@"
    WD=/
    got="$(said)"
    [ "${RC}" != 0 ] || got="config_file $(jq --raw-output .config_file <<< "${SOUT}"), keys that differ from no file: $(differs "$(report)" "${BASE}")"
    chk "the example ${what}" "accepted, config_file ${named}, the whole report that of no file" "${got}" \
        "$([ "${RC}" = 0 ] && [ "$(report)" = "${BASE}" ] && [ "$(jq --raw-output .config_file <<< "${SOUT}")" = "${named}" ] && echo yes)"
}
way "given by --config" / /cfg/full.yaml "${THREE[@]}" -- config check --config /cfg/full.yaml
way "given by KAGE_CONFIG" / /cfg/full.yaml "${THREE[@]}" KAGE_CONFIG=/cfg/full.yaml -- config check
way "as ./kage.yaml of the working directory" /cfg/wd kage.yaml "${THREE[@]}" -- config check
# the file is really read: one value changed shows
sed 's/^  requests_per_minute: 600$/  requests_per_minute: 599/' "${work}/full.yaml" > "${work}/changed.yaml"
readable
kage "${THREE[@]}" -- config check --config /cfg/changed.yaml
chk "control: the example with one value changed" "only server.requests_per_minute differs" "$(said) $(differs "$(report)" "${BASE}")" \
    "$([ "$(differs "$(report)" "${BASE}")" = '["config.server.requests_per_minute"]' ] && echo yes)"

say "commented-out settings in the example: $(grep --count --extended-regexp '^ *# *(- )?[a-z_]+:( [^ ]+)? *$' "${work}/full.yaml")"

sed '/^http:/,/^selftest:/ s/^  connect_timeout: 25s$/  connect_timeout: 15s/' "${work}/full.yaml" > "${work}/short.yaml"
if cmp --silent "${work}/full.yaml" "${work}/short.yaml"; then
    passed_over "the 15 s of 2.2.1: the example has no 'connect_timeout: 25s' under http to change"
else
    readable
    kage "${THREE[@]}" -- config check --config /cfg/short.yaml
    chk "the example with http.connect_timeout 15s, as 2.2.1's copy has it [M5]" "refused naming http.connect_timeout (CHANGELOG)" \
        "$(said)" "$(refused_naming http.connect_timeout)"
fi
if git -C "${QA_REPO}" show v2.2.1:deploy/kage.example.yaml > "${work}/old.yaml" 2> /dev/null; then
    # the three edits the documents name: no robots section, no cross-OS key,
    # no connect_timeout under http
    awk '/^[a-z_]+:/ { top = $1 } top == "robots:" { next } /^ +allow_cross_os_claims:/ { next }
         top == "http:" && /^  connect_timeout:/ { next } { print }' "${work}/old.yaml" > "${work}/old-edited.yaml"
    readable
    kage "${THREE[@]}" -- config check --config /cfg/old-edited.yaml
    chk "2.2.1's example after the three edits the documents name [M5]" "accepted" "$(said)" "$([ "${RC}" = 0 ] && echo yes)"
    [ "${RC}" != 0 ] || say "what that copy still sets otherwise than no file does: $(differs "$(report)" "${BASE}")"
else
    passed_over "a copy of 2.2.1's example: the tag v2.2.1 is not in this clone"
fi

echo "==> 2 the YAML blocks of README and the runbooks [M6 to M9]"
mkdir "${work}/snips" "${priv}/at"
awk -v out="${work}/snips" -v at="${priv}/at" '
    FNR == 1 { inside = 0 }
    { sub(/\r$/, "") }
    !inside && /^ *```(yaml|yml)[ \t]*$/ {
        inside = 1; pad = index($0, "`") - 1; n++
        name = FILENAME; sub(/.*\//, "", name)
        print name ":" FNR > (at "/" n); close(at "/" n)
        printf "" > (out "/" n); next }
    inside && /^ *```[ \t]*$/ { inside = 0; close(out "/" n); next }
    inside { print substr($0, pad + 1) > (out "/" n) }
' "${DOCS[@]}"
readable
count="$(ls "${work}/snips" | wc -l)"
must chk "the YAML blocks found" "at least 10" "${count}" "$([ "${count}" -ge 10 ] && echo yes)"

cp "${QA_REPO}/policies/domains.yaml" "${priv}/shipped-domains.yaml"
SHIPPED_DOMAINS="$(yaml_json "${priv}/shipped-domains.yaml" | jq '.domains | length')"
DOMAIN_ENTRIES=() LIST_YAML='' SOURCES='' OVERRIDE='' CA_SNIP=''

# The certificate that http.ca_file and its snippet name.
if openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 -subj /CN=qa3-085 \
    -keyout "${priv}/ca.key" -out "${work}/ca.pem" > /dev/null 2>&1; then
    chmod 644 "${work}/ca.pem"
    HAVE_CA=1
else
    HAVE_CA=0
fi

# config_snippet <file> <where>: alone as kage.yaml.
config_snippet() {
    local n where="$2" named wrong got
    n="$(basename "$1")"
    named="$(yaml_json "$1")"
    named="$(flat "${named}")"
    if [ -z "${named}" ]; then passed_over "${where}: no YAML reader on this machine"; return; fi
    MOUNTS=()
    if grep --quiet 'ca_file: /etc/kage/private-ca.pem' "$1"; then
        CA_SNIP="$1"
        if [ "${HAVE_CA}" = 0 ]; then passed_over "${where}: no certificate could be made"; return; fi
        MOUNTS=(--volume "${work}/ca.pem:/etc/kage/private-ca.pem:ro")
    fi
    kage "${THREE[@]}" -- config check --config "/cfg/snips/${n}"
    MOUNTS=()
    got="$(said)" wrong=''
    if [ "${RC}" = 0 ] && [ -n "${named}" ]; then
        wrong="$(jq --null-input --compact-output --argjson s "${named}" --argjson e "$(flat "$(jq .config <<< "${SOUT}")")" \
            --argjson b "$(flat "$(jq .config <<< "${BASE}")")" \
            '{not_in_force: [$s | keys[] | select($e[.] != $s[.])],
              changed_unnamed: [($e + $b) | keys[] | select($e[.] != $b[.]) | select(. as $k | $s | has($k) | not)]}')"
        got="accepted; ${wrong}"
    fi
    chk "${where}: the block as kage.yaml" "accepted, every key it names in force, no other changed" "${got}" \
        "$([ "${wrong}" = '{"not_in_force":[],"changed_unnamed":[]}' ] && echo yes)"
}
# policy_snippet <file> <where>: as the whole domains.yaml, and its domains
# put among the shipped ones.
policy_snippet() {
    local n where="$2" wanted
    n="$(basename "$1")"
    wanted="$(yaml_json "$1" | jq '.domains | length')"
    if [ -z "${wanted}" ]; then passed_over "${where}: no YAML reader on this machine"; return; fi
    cp --recursive "${QA_REPO}/policies" "${work}/pol${n}"
    cp "$1" "${work}/pol${n}/domains.yaml"
    readable
    kage "${THREE[@]}" "KAGE__POLICIES__DIR=/cfg/pol${n}" -- config check
    chk "${where}: the block as policies/domains.yaml" "accepted, ${wanted} domain(s)" "$(said), domains $(at policies.domains)" \
        "$([ "${RC}" = 0 ] && [ "$(at policies.domains)" = "${wanted}" ] && echo yes)"
    awk 'on { print } /^domains:/ { on = 1 }' "$1" > "${priv}/entries${n}"
    DOMAIN_ENTRIES+=("${priv}/entries${n}")
    awk -v add="${priv}/entries${n}" '{ print } /^domains:/ { while ((getline line < add) > 0) print line }' \
        "${priv}/shipped-domains.yaml" > "${work}/pol${n}/domains.yaml"
    readable
    kage "${THREE[@]}" "KAGE__POLICIES__DIR=/cfg/pol${n}" -- config check
    chk "${where}: its domains put into the shipped domains.yaml" "accepted, ${SHIPPED_DOMAINS} + ${wanted} domains" \
        "$(said), domains $(at policies.domains)" \
        "$([ "${RC}" = 0 ] && [ "$(at policies.domains)" = "$((SHIPPED_DOMAINS + wanted))" ] && echo yes)"
}

for n in $(ls "${work}/snips" | sort -n); do
    snip="${work}/snips/${n}"
    where="$(cat "${priv}/at/${n}")"
    top="$(grep --invert-match --extended-regexp '^ *(#.*)?$' "${snip}" | head -n 1 | sed 's/:.*//')"
    case "${top}" in
    domains | defaults) policy_snippet "${snip}" "${where}" ;;
    sources) SOURCES="${snip}" ;;
    services) OVERRIDE="${snip}" ;;
    proxies)
        if grep --quiet --extended-regexp '^ *- ' "${snip}"; then LIST_YAML="${snip}"; else config_snippet "${snip}" "${where}"; fi
        ;;
    *)
        if [ "$(jq --arg k "${top}" '.config | has($k)' <<< "${BASE}")" = true ]; then
            config_snippet "${snip}" "${where}"
        else
            chk "${where}: a YAML block that begins with '${top}:'" "a section kage.yaml has, or a file this try knows" \
                "neither" no
        fi
        ;;
    esac
done

# without the certificate the ca_file snippet is refused (levels-and-egress.md)
if [ -n "${CA_SNIP}" ]; then
    kage "${THREE[@]}" -- config check --config "/cfg/snips/$(basename "${CA_SNIP}")"
    chk "the ca_file block with no file at that path" "refused naming http.ca_file (levels-and-egress.md)" "$(said)" \
        "$(refused_naming http.ca_file)"
fi

# The declared list, YAML and line form (proxies.md).
awk '/^ *```text[ \t]*\r?$/ { on = 1; held = ""; next } /^ *```[ \t]*\r?$/ { if (on && held ~ /^[0-9.]+:[0-9]+/) { printf "%s", held; exit } on = 0; next }
     on { sub(/\r$/, ""); held = held $0 "\n" }' "${QA_REPO}/docs/runbooks/proxies.md" > "${work}/list.txt"
[ -z "${LIST_YAML}" ] || cp "${LIST_YAML}" "${work}/list.yaml"
readable
# list_check <what> <file> <entries> <plain exits>
list_check() {
    kage "${THREE[@]}" "KAGE__PROXIES__STATIC_LIST_FILE=/cfg/$2" -- config check
    chk "$1" "accepted: provider static, $3 proxies, $4 of them plain exits, no password shown" \
        "$(said), $(jq --compact-output '.proxies | {provider, static_proxies, plain_exits}' <<< "${SOUT}" 2> /dev/null)" \
        "$(holds ".proxies.provider == \"static\" and .proxies.static_proxies == $3 and (.proxies.plain_exits | length) == $4")"
}
if [ -n "${LIST_YAML}" ]; then
    list_check "proxies.md: the YAML form of the list" list.yaml 2 0
else
    chk "the YAML form of the proxy list is in proxies.md" "found" "no such block" no
fi
if [ -s "${work}/list.txt" ]; then
    list_check "proxies.md: the line form of the list" list.txt 5 2
else
    chk "the line form of the proxy list is in proxies.md" "found" "no such block" no
fi

# The sources of lists at a URL (proxies.md).
if [ -n "${SOURCES}" ]; then
    cp "${SOURCES}" "${work}/sources-asis.yaml"
    sed "s/token=…/token=${OPT}/" "${SOURCES}" > "${work}/sources.yaml"
    readable
    kage "${THREE[@]}" KAGE__LIST_URL__SOURCES_FILE=/cfg/sources-asis.yaml -- config check
    say "the sources block with its '…' left in: $(said)"
    kage "${THREE[@]}" KAGE__LIST_URL__SOURCES_FILE=/cfg/sources.yaml -- config check
    chk "proxies.md: the sources of a list at a URL" "accepted: provider list_url, sources vienna (AT) and exits, no URL shown" \
        "$(said), $(jq --compact-output '.proxies | {provider, list_sources}' <<< "${SOUT}" 2> /dev/null)" \
        "$(holds '.proxies.provider == "list_url" and ([.proxies.list_sources[].name] == ["vienna", "exits"]) and .proxies.list_sources[0].country == "AT"')"
else
    chk "the sources of a list at a URL are in proxies.md" "found" "no such block" no
fi

echo "==> 3 compose: the override block, and the lines for deploy/.env [M9 M10]"
cp --recursive "${QA_REPO}/deploy" "${QA_REPO}/scripts" "${copy}/"
rm -f "${copy}/deploy/.env" "${copy}/deploy/compose.override.yaml"
UNSET=()
for name in $(compgen -e | grep --extended-regexp '^(KAGE_|COMPOSE_|SIDECAR_|LOG_LEVEL$|RUST_LOG$)'); do UNSET+=(-u "${name}"); done
# compose [--in <folder of the copy>] <arguments>. Its output holds secrets:
# only single fields of it are ever printed.
compose() {
    local in=.
    if [ "$1" = --in ]; then in="$2"; shift 2; fi
    (cd "${copy}/${in}" && env "${UNSET[@]}" timeout 60 docker compose "$@")
}
(cd "${copy}" && env "${UNSET[@]}" timeout 60 bash scripts/dev-secrets.sh > /dev/null 2>&1)
while IFS='=' read -r _ value; do HIDDEN+=("${value}"); done < "${copy}/deploy/.env"
cp "${copy}/deploy/.env" "${priv}/env.made"
must chk "compose config after scripts/dev-secrets.sh" "accepted" "exit $(compose --file deploy/compose.yaml config --quiet > /dev/null 2>&1; echo $?)" \
    "$(compose --file deploy/compose.yaml config --quiet > /dev/null 2>&1 && echo yes)"

if [ -n "${OVERRIDE}" ]; then
    gid="$(getent group render | cut -d : -f 3)"
    gid="${gid:-109}"
    cp "${OVERRIDE}" "${copy}/deploy/compose.override.yaml"
    say "the override with its <gid ...> left in: compose config exit $(compose --in deploy config --quiet > /dev/null 2>&1; echo $?)"
    sed "s/<gid of the host's render group>/${gid}/" "${OVERRIDE}" > "${copy}/deploy/compose.override.yaml"
    sidecar_of() { jq --compact-output '.services["browser-chromium"] | {gl: .environment.SIDECAR_GL, devices: [(.devices // [])[] | if type == "object" then .source else split(":")[0] end], group_add, others: (.environment | has("SIDECAR_TOKEN") and has("SIDECAR_MAX_CONTEXTS"))}' 2> /dev/null; }
    wanted="{\"gl\":\"host\",\"devices\":[\"/dev/dri\"],\"group_add\":[\"${gid}\"],\"others\":true}"
    got="$(compose --in deploy config --format json 2> /dev/null | sidecar_of)"
    chk "engine-chromium.md: the override, found by compose itself (in deploy/)" "${wanted}" "${got:-compose refused it}" \
        "$([ "${got}" = "${wanted}" ] && echo yes)"
    got="$(compose --file deploy/compose.yaml --file deploy/compose.override.yaml config --format json 2> /dev/null | sidecar_of)"
    chk "engine-chromium.md: the override, both files named" "${wanted}" "${got:-compose refused it}" \
        "$([ "${got}" = "${wanted}" ] && echo yes)"
    got="$(compose --file deploy/compose.yaml config --format json 2> /dev/null | sidecar_of)"
    chk "engine-chromium.md: compose.yaml alone named" "as shipped, without the override (the runbook's warning)" "${got}" \
        "$([ "$(jq --raw-output .gl <<< "${got}")" = llvmpipe ] && echo yes)"
    rm -f "${copy}/deploy/compose.override.yaml"
    passed_over "starting the sidecar with a GPU: this machine has no /dev/dri to map"
else
    chk "the compose override block is in engine-chromium.md" "found" "no such block" no
fi

# as_compose <more compose files ...>: the image's `config check` with what the
# compose files give the service kage, its mounted lists included.
as_compose() {
    local files=(--file deploy/compose.yaml) file json envs=() line source target
    for file in "$@"; do files+=(--file "${file}"); done
    if ! json="$(compose "${files[@]}" config --format json 2> "${priv}/compose.err")"; then
        RC=99 SOUT='' SERR="compose: $(tail -c 300 "${priv}/compose.err")"
        return
    fi
    while IFS= read -r line; do envs+=("${line}"); done < <(jq --raw-output '.services.kage.environment | to_entries[] | select(.key | startswith("KAGE")) | "\(.key)=\(.value // "")"' <<< "${json}")
    MOUNTS=()
    while IFS=' ' read -r source target; do
        MOUNTS+=(--volume "${source}:${target}:ro")
    done < <(jq --raw-output '.services.kage.volumes[] | select((.target | startswith("/run/kage")) and .source != "/dev/null") | "\(.source) \(.target)"' <<< "${json}")
    kage "${envs[@]}" -- config check
    MOUNTS=()
}

[ -s "${work}/list.txt" ] && cp "${work}/list.txt" "${copy}/deploy/my-proxies.txt"
[ -s "${work}/sources.yaml" ] && cp "${work}/sources.yaml" "${copy}/deploy/my-sources.yaml"
chmod 644 "${copy}"/deploy/my-* 2> /dev/null
grep --only-matching --no-filename --extended-regexp "(echo '|\`)KAGE_[A-Z][A-Z_]*=[^'\`]+" "${DOCS[@]}" |
    sed -E "s/^(echo '|\`)//" | grep --invert-match --extended-regexp '^KAGE_(LIVE|RECORD|CAMOUFOX)' | sort --unique > "${priv}/envlines"
must chk "the lines for deploy/.env found in the documents" "at least 5" "$(tr '\n' ' ' < "${priv}/envlines")" \
    "$([ "$(wc -l < "${priv}/envlines")" -ge 5 ] && echo yes)"
# env_line <line as typed> <what must hold of the report> <in words>
env_line() {
    cp "${priv}/env.made" "${copy}/deploy/.env"
    echo "$1" >> "${copy}/deploy/.env"
    as_compose
    chk "deploy/.env with $1" "kage is given it: $3" "$(said)" "$(holds "$2")"
}
while IFS= read -r line <&3; do
    name="${line%%=*}"
    case "${line}" in
    KAGE_EGRESS_MODE=direct) env_line "${line}" '.config.egress.mode == "direct"' "egress.mode direct" ;;
    KAGE_PERSONAS_WARMUP=false) env_line "${line}" '.config.personas.warmup.enabled == false' "no warm-up" ;;
    KAGE_FIREFOX_GENERATOR=camoufox) env_line "${line}" '.config.engines.firefox.generator == "camoufox"' "that generator" ;;
    KAGE_WEBSHARE_API_KEY=*) env_line "${name}=${OPT}" '.proxies.provider == "webshare"' "the Webshare provider" ;;
    KAGE_STATIC_LIST_FILE=*)
        env_line "${name}=${copy}/deploy/my-proxies.txt" '.proxies.provider == "static" and .proxies.static_proxies == 5' "the list, by an absolute path"
        env_line "${name}=my-proxies.txt" '.proxies.provider == "static" and .proxies.static_proxies == 5' "the list, by a path relative to deploy/"
        ;;
    KAGE_LIST_SOURCES_FILE=*)
        env_line "${name}=${copy}/deploy/my-sources.yaml" '.proxies.provider == "list_url"' "the sources, by an absolute path"
        env_line "${name}=my-sources.yaml" '.proxies.provider == "list_url"' "the sources, by a path relative to deploy/"
        ;;
    *) passed_over "deploy/.env with ${name}: a line this try has no expectation for" ;;
    esac
done 3< "${priv}/envlines"

# levels-and-egress.md: the mode in deploy/.env, the rest in an override
cp "${priv}/env.made" "${copy}/deploy/.env"
echo 'KAGE_EGRESS_MODE=direct' >> "${copy}/deploy/.env"
printf 'services:\n  kage:\n    environment:\n      KAGE__EGRESS__DIRECT__COUNTRY: AT\n' > "${copy}/deploy/compose.override.yaml"
as_compose deploy/compose.override.yaml
chk "levels-and-egress.md: mode in deploy/.env, country in an override" "direct, country AT" "$(said)" \
    "$(holds '.config.egress.mode == "direct" and .config.egress.direct.country == "AT"')"
rm -f "${copy}/deploy/compose.override.yaml"
cp "${priv}/env.made" "${copy}/deploy/.env"
as_compose deploy/compose.observability.yaml
chk "observability.md: what the observability file gives kage" "accepted, the collector's endpoint and the metrics listener" "$(said)" \
    "$(holds '.config.telemetry.otlp_endpoint != null and .config.server.metrics_bind == "0.0.0.0:9464"')"

# Every KAGE_ name the documents use: something reads it, and what compose
# reads changes what compose does.
unread='' unchanged=''
for name in $(grep --only-matching --no-filename --word-regexp --extended-regexp 'KAGE_[A-Z][A-Z0-9_]*[A-Z0-9]' "${DOCS[@]}" |
    grep --invert-match --extended-regexp '^KAGE_(LIVE|RECORD|KEY$)' | sort --unique); do
    if ! grep --recursive --quiet --word-regexp --exclude=.env --exclude-dir=node_modules --exclude-dir=qa3 -- "${name}" \
        "${QA_REPO}/deploy" "${QA_REPO}/scripts" "${QA_REPO}/crates" "${QA_REPO}/.github" "${QA_REPO}/sidecar/packages" "${QA_REPO}/justfile"; then
        unread="${unread} ${name}"
        continue
    fi
    grep --quiet --extended-regexp "\\\$\{${name}[:}]" "${copy}"/deploy/compose.yaml "${copy}"/deploy/compose.observability.yaml || continue
    grep --invert-match "^${name}=" "${priv}/env.made" > "${copy}/deploy/.env"
    case "${name}" in
    *_ADDR) mark=127.0.0.199 ;;
    *_DIR | *_FILE) mark=/tmp/m31999 ;;
    *) mark=31999 ;;
    esac
    echo "${name}=${mark}" >> "${copy}/deploy/.env"
    compose --file deploy/compose.yaml --file deploy/compose.observability.yaml --profile observability --profile echo \
        config --format json 2> /dev/null | grep --quiet --fixed-strings -- "${mark}" || unchanged="${unchanged} ${name}"
done
cp "${priv}/env.made" "${copy}/deploy/.env"
chk "every KAGE_ variable the documents name is read by something" "none unread" "unread:${unread:- none}" "$([ -z "${unread}" ] && echo yes)"
chk "each of them that a compose file takes shows in what compose would run" "all" "without effect:${unchanged:- none}" \
    "$([ -z "${unchanged}" ] && echo yes)"

echo "==> 4 every KAGE__ variable the documents name [M11 M12]"
[ -s "${work}/sources.yaml" ] || printf 'sources:\n  - name: a\n    url: https://vendor.invalid/l\n' > "${work}/sources.yaml"
[ -s "${work}/list.txt" ] || echo 'proxy.invalid:3128:::DE' > "${work}/list.txt"
readable
# var <NAME=value> <what must hold of the report> [more NAME=value]
var() {
    local pair="$1" want="$2"
    shift 2
    kage "${THREE[@]}" "${pair}" "$@" -- config check
    chk "config check with ${pair%%=*}" "accepted, ${want}" "$(said)" "$(holds "${want}")"
}
for name in $(grep --only-matching --no-filename --extended-regexp 'KAGE__[A-Z0-9_]+' "${DOCS[@]}" |
    grep --invert-match --extended-regexp '^KAGE__(SECTION__KEY$|ROBOTS)' | sed 's/_*$//' | sort --unique); do
    case "${name}" in
    KAGE__EGRESS__DIRECT__COUNTRY) var "${name}=AT" '.config.egress.direct.country == "AT"' ;;
    KAGE__FORWARDER__ADVERTISE) var "${name}=http://host.docker.internal:8899" '.config.forwarder.advertise == "http://host.docker.internal:8899"' ;;
    KAGE__FORWARDER__BIND)
        var "${name}=172.17.0.1:8899" '.config.forwarder.bind == "172.17.0.1:8899"'
        kage "${THREE[@]}" "${name}=172.17.0.1" -- config check
        say "the same with the bare address of the bridge, as 'set it to the address' may be read: $(said)"
        ;;
    KAGE__HTTP__CA_FILE)
        if [ "${HAVE_CA}" = 1 ]; then
            MOUNTS=(--volume "${work}/ca.pem:/etc/kage/private-ca.pem:ro")
            var "${name}=/etc/kage/private-ca.pem" '.config.http.ca_file == "/etc/kage/private-ca.pem"'
            MOUNTS=()
        else passed_over "${name}: no certificate could be made"; fi
        ;;
    KAGE__LIST_URL__SOURCES)
        var "${name}=$(cat "${work}/sources.yaml")" '.proxies.provider == "list_url" and .config.list_url.sources == "[redacted]"'
        ;;
    KAGE__PROXIES__REPLACEMENTS_PER_MONTH) var "${name}=6" '.config.proxies.replacements_per_month == 6' ;;
    KAGE__PROXIES__STATIC_LIST)
        var "${name}=$(cat "${work}/list.txt")" '.proxies.provider == "static" and .config.proxies.static_list == "[redacted]"'
        ;;
    KAGE__PROXIES__STATIC_LIST_FILE) var "${name}=/cfg/list.txt" '.proxies.provider == "static"' ;;
    KAGE__REPUTATION__ABUSEIPDB_KEY) var "${name}=${OPT}" '.proxies.reputation == true' ;;
    KAGE__SECRETS__MASTER_KEY) var "${name}=${MASTER}" '.config.secrets.master_key == "[redacted]"' ;;
    KAGE__SELFTEST__HTTP__ECHO_URL) var "${name}=https://echo.example.org:8443/" '.config.selftest.http.echo_url == "https://echo.example.org:8443/"' ;;
    KAGE__SERVER__METRICS_BIND) var "${name}=0.0.0.0:9464" '.config.server.metrics_bind == "0.0.0.0:9464"' ;;
    KAGE__SIDECAR__CHROMIUM_URL) var "${name}=http://127.0.0.1:8091" '.config.sidecar.chromium_url | startswith("http://127.0.0.1:8091")' ;;
    KAGE__TELEMETRY__OTLP_ENDPOINT)
        var "${name}=http://otel-collector:4318/v1/traces" '.config.telemetry.otlp_endpoint == "http://otel-collector:4318/v1/traces"'
        ;;
    KAGE__WEBSHARE__API_KEY) var "${name}=${OPT}" '.proxies.provider == "webshare" and .config.webshare.api_key == "[redacted]"' ;;
    KAGE__WEBSHARE__API_KEY_FILE)
        echo "${OPT}" > "${work}/ws.key"
        readable
        var "${name}=/cfg/ws.key" '.proxies.provider == "webshare"'
        ;;
    *) passed_over "${name}: a variable this try has no value for" ;;
    esac
done

echo "==> 5 the settings the documents name with a value [M13]"
grep --only-matching --no-filename --extended-regexp '`[a-z_]+(\.[a-z_0-9]+)+(: |=)[^`]+`' "${DOCS[@]}" | tr -d '`' | sort --unique > "${priv}/dotted"
tried=0
while IFS= read -r line <&3; do
    key="${line%%[:=]*}" value="${line#*[:=]}"
    value="${value# }" value="${value#\"}" value="${value%\"}"
    [ "$(jq --arg s "${key%%.*}" '.config | has($s)' <<< "${BASE}")" = true ] || continue
    # a field of a result, not a setting
    [ "${key}" != extract.truncated ] || continue
    name="KAGE__$(tr '[:lower:]' '[:upper:]' <<< "${key//./__}")"
    more=()
    case "${line}" in
    'egress.plain: host')
        kage "${THREE[@]}" "${name}=host" -- config check
        chk "egress.plain: host under proxies" "refused naming egress.plain (spec §17)" "$(said)" "$(refused_naming egress.plain)"
        more=(KAGE__EGRESS__MODE=direct)
        ;;
    'proxies.provider: list_url') more=("KAGE__LIST_URL__SOURCES=$(cat "${work}/sources.yaml")") ;;
    esac
    tried=$((tried + 1))
    kage "${THREE[@]}" "${name}=${value}" "${more[@]}" -- config check
    got="$(said)" ok=''
    if [ "${RC}" = 0 ]; then
        now="$(at "config.${key}")"
        other="$(differs "$(report)" "${BASE}")"
        got="${key} = ${now}"
        if [ "$(jq --raw-output 'tostring' <<< "${now}")" = "${value}" ] || [ "${other}" = "[\"config.${key}\"]" ]; then ok=yes; fi
    fi
    chk "'${line}' as ${name}" "accepted and in force" "${got}" "${ok}"
done 3< "${priv}/dotted"
chk "settings with a value found in the documents" "at least 8" "${tried}" "$([ "${tried}" -ge 8 ] && echo yes)"

chk "no config check printed a secret of this try or of a snippet" "none" "${PRINTED[*]:-none}" "$([ "${#PRINTED[@]}" = 0 ] && echo yes)"

echo "==> 6 kage serve takes the example, and the policy blocks are in force [M2 M7]"
serve_part() {
    local image
    image="$(compose --file deploy/compose.yaml config --format json 2> /dev/null | jq --raw-output .services.postgres.image)"
    if ! docker network create "${NET}" > /dev/null 2>&1 ||
        ! docker run --detach --label qa3-085 --name qa3-085-pg --network "${NET}" \
            --env POSTGRES_USER=kage --env POSTGRES_DB=kage --env "POSTGRES_PASSWORD=${DBPASS}" "${image}" > /dev/null 2> "${priv}/err"; then
        passed_over "kage serve: no Postgres of its own could be started"
        return
    fi
    until_true 60 "Postgres answers" docker exec qa3-085-pg pg_isready --host 127.0.0.1 --username kage
    [ "${HELD}" = true ] || return
    ENVS=(--env "KAGE__DATABASE__URL=postgres://kage:${DBPASS}@qa3-085-pg:5432/kage" --env "KAGE__SIDECAR__TOKEN=${TOKEN}"
        --env "KAGE__SECRETS__MASTER_KEY=${MASTER}")
    if ! timeout 90 docker run --rm --label qa3-085 --network "${NET}" --volume "${work}:/cfg:ro" "${ENVS[@]}" \
        --env KAGE_CONFIG=/cfg/full.yaml "${IMAGE}" migrate > "${priv}/out" 2>&1; then
        chk "kage migrate with the example as the file" "passes" "$(tail -n 5 "${priv}/out")" no
        return
    fi
    chk "kage migrate with the example as the file" "passes" "passed" yes
    # start <what> [docker run arguments]: a server; 0 once /healthz is 200.
    start() {
        local what="$1"
        shift
        docker rm --force qa3-085-kage > /dev/null 2>&1
        docker run --detach --label qa3-085 --name qa3-085-kage --network "${NET}" --publish 127.0.0.1:18085:8080 \
            --volume "${work}:/cfg:ro" "${ENVS[@]}" "$@" "${IMAGE}" serve > /dev/null 2> "${priv}/err" || return 1
        for _ in $(seq 1 60); do
            curl --silent --fail --max-time 2 http://127.0.0.1:18085/healthz > /dev/null && return 0
            [ "$(docker inspect --format '{{.State.Running}}' qa3-085-kage)" = true ] || break
            sleep 1
        done
        say "${what}: $(docker logs qa3-085-kage 2>&1 | tail -n 4)"
        return 1
    }
    if ! start "serve with no file"; then
        passed_over "kage serve: it does not come up here even with no file"
        return
    fi
    if start "serve with the example" --env KAGE_CONFIG=/cfg/full.yaml; then
        chk "kage serve with the example as the whole file" "/healthz answers, as with no file" "it does" yes
    else
        chk "kage serve with the example as the whole file" "/healthz answers, as with no file" "$(docker logs qa3-085-kage 2>&1 | tail -n 4)" no
        return
    fi
    # the domains of the README's and fetching.md's blocks, among the shipped ones
    cp --recursive "${QA_REPO}/policies" "${work}/served"
    cat "${DOMAIN_ENTRIES[@]}" < /dev/null > "${priv}/all-entries"
    awk '/^  [^ #]/ { seen = ($1 in have); have[$1] = 1 } !seen' "${priv}/all-entries" > "${priv}/entries-once"
    awk -v add="${priv}/entries-once" '{ print } /^domains:/ { while ((getline line < add) > 0) print line }' \
        "${priv}/shipped-domains.yaml" > "${work}/served/domains.yaml"
    readable
    if ! start "serve with the blocks' domains" --env KAGE_CONFIG=/cfg/full.yaml --env KAGE__POLICIES__DIR=/cfg/served; then
        chk "kage serve with the domains of the policy blocks" "starts" "$(docker logs qa3-085-kage 2>&1 | tail -n 4)" no
        return
    fi
    local key answer
    key="$(docker exec qa3-085-kage /usr/local/bin/kage key create --name qa3-085 --scope admin --scope fetch --json 2> /dev/null | jq --raw-output .token)"
    HIDDEN+=("${key}")
    # policy <domain> <member> <value> <whose block>
    policy() {
        answer="$(curl --silent --max-time 10 --header "Authorization: Bearer ${key}" "http://127.0.0.1:18085/v1/policies/domains/$1")"
        chk "$4: the policy in force for $1" "$2 $3" "$(head -c 400 <<< "${answer}")" \
            "$([ "$(jq --arg m "$2" --arg v "$3" '[.. | objects | .[$m] // empty | tostring] | any(. == $v)' <<< "${answer}" 2> /dev/null)" = true ] && echo yes)"
    }
    policy shop.example.org min_level 3 "README.md and levels-and-egress.md"
    policy news.example consent accept "fetching.md"
    policy other.example min_level 0 "control, no block"
    policy other.example consent reject "control, no block"
}
serve_part
finish
