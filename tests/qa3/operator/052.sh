#!/usr/bin/env bash
# try: a declared list in a file, first unreadable to the container, then as the runbook says; personas, level 0, later edits
# limit: 30m
#
# What the operator does is in docs/runbooks/first-start.md, "Where requests
# leave from", and proxies.md, "A declared list". The command that sets the
# rights is taken out of first-start.md and typed. Where this differs:
#   - the list names the three proxies of the closed world (YAML form), and the
#     world's echo places them in Vienna, Chicago and Berlin;
#   - KAGE_STATIC_LIST_FILE is in the shell's environment, not in deploy/.env;
#     the path is relative to deploy/, without "./";
#   - the world's own list in the variable is emptied;
#   - proxies.sync_interval is 1 min (shipped: 10), to see the server's sync;
#   - persona warm-up is off and the policies have the pace of the QA world.
# tests/e2e/declared.sh shows personas of a list given in the variable; here the
# list is a mounted file, with a declared zone against the lookup's and an
# entry without a country.
set -uo pipefail
source "${QA3}/lib.sh"

NAME=qa3-052-list.yaml
LIST="${QA_REPO}/deploy/${NAME}"
NO=0

cleanup() { sudo rm -f "${LIST}" 2> /dev/null; }
trap cleanup EXIT
trap 'exit 143' TERM INT

# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 700 <<< "$3")" | tr '\n' ' ')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }
has() { grep --quiet --ignore-case -- "$2" <<< "$1" && echo yes; }
passwords_in() { grep --count --extended-regexp 'e2e-only-[abc]([^a-z]|$)' <<< "$1"; }
address_of() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(_container "$1")"; }

# --- the documented examples, as they stand --------------------------------

block() { awk -v fence="\`\`\`$1" '/^### The entry/{s=1;next} s&&/^### /{exit} b&&/^```/{exit} b{print} s&&$0==fence{b=1}' "${QA_REPO}/docs/runbooks/proxies.md"; }
for form in yaml text; do
    example="$(block "${form}")"
    if [ -z "${example}" ]; then
        skip "the ${form} example of proxies.md was not found"
        continue
    fi
    report="$(KAGE__PROXIES__STATIC_LIST="${example}" kage_alone config check 2> "${OUT}/example-${form}.err")"
    got="$(jq --compact-output '[.proxies.provider, .proxies.static_proxies, .proxies.plain_exits]' <<< "${report}" 2> /dev/null)"
    if [ "${form}" = yaml ]; then wanted='["static",2,[]]'; else wanted='["static",5,["198.51.100.10:8080","198.51.100.13:8080"]]'; fi
    is "the ${form} example of proxies.md loads" "${wanted}" "${got:-$(tail -n 3 "${OUT}/example-${form}.err")}"
done

# --- the list, with the rights a careful operator gives it first ------------

# Only the operator may read it: it holds passwords.
(umask 077; cat > "${LIST}") <<'EOF'
proxies:
  - {id: vienna, url: "http://provider-a:e2e-only-a@proxy-a:3128", country: AT, locale: de-AT}
  - {id: denver, host: proxy-b, port: 3128, username: provider-b, password: e2e-only-b, country: US, timezone: America/Denver}
  - {id: plain, host: proxy-c, port: 3128, username: provider-c, password: e2e-only-c}
EOF
note "the list: mode $(stat -c '%a' "${LIST}"), owner uid $(stat -c '%u' "${LIST}")"

cat > "${OUT}/places.yaml" <<'EOF'
services:
  world:
    command:
      - /e2e/world.mjs
      - echo
      - --port
      - "8089"
      - --places
      - "proxy-a|AT|Vienna|Europe/Vienna|48.2082,16.3738;proxy-b|US|Chicago|America/Chicago|41.8781,-87.6298;proxy-c|DE|Berlin|Europe/Berlin|52.5200,13.4050"
EOF

if QA_PERSONAS=2 QA_REPO="${QA_REPO}" stack up "${WORLD}" "--overlay=${QA3}/world.yaml" "--overlay=${OUT}/places.yaml" \
    KAGE__PROXIES__STATIC_LIST= KAGE__PROXIES__SYNC_INTERVAL=1m "KAGE_STATIC_LIST_FILE=${NAME}" QA_PERSONAS=2 \
    > "${OUT}/up-wrong.log" 2>&1; then
    came_up=yes
else
    came_up=no
fi
is "with a list the container's user cannot read, the stack does not come up" no "${came_up}"
said="$(klog kage)"
note "kage says: $(grep -i -m 1 'static' <<< "${said}")"
chk "the log says the list file cannot be read, and why" "'cannot read' and 'permission denied'" "$(tail -n 4 <<< "${said}")" \
    "$([ "$(has "${said}" 'cannot read')" = yes ] && has "${said}" 'permission denied')"
chk "it says which file" "the variable or the file the operator named (…STATIC_LIST…)" "$(grep -m 1 -i 'cannot read' <<< "${said}")" \
    "$(has "$(grep -i 'cannot read' <<< "${said}")" 'STATIC_LIST')"
is "no password of the list is in the log" 0 "$(passwords_in "${said}")"
is "no proxy was taken into the pool" 0 "$(sql 'SELECT count(*) FROM proxies')"
checked="$(dc run --rm --no-deps -T kage config check 2>&1)"
status=$?
chk "kage config check refuses it the same way" "exit not 0, 'cannot read'" "exit ${status}: $(tail -n 3 <<< "${checked}")" \
    "$([ "${status}" -ne 0 ] && has "${checked}" 'cannot read')"

# --- as told ---------------------------------------------------------------

told="$(sed -n 's/.*`\(sudo chown [^`]*<file>[^`]*<file>\)`.*/\1/p' "${QA_REPO}/docs/runbooks/first-start.md" | head -n 1)"
if [ -z "${told}" ]; then
    fail "0 the command of first-start.md was not found"
    finish
fi
note "typed: ${told//<file>/deploy/${NAME}}"
(cd "${QA_REPO}" && bash -c "${told//<file>/deploy/${NAME}}")
is "the documented command leaves the list with these rights" "65532 400" "$(stat -c '%u %a' "${LIST}")"
dc up --detach --wait --wait-timeout 300 > "${OUT}/up-told.log" 2>&1
status=$?
chk "after it, up --wait succeeds" "exit 0" "exit ${status}: $(tail -n 3 "${OUT}/up-told.log")" "$([ "${status}" -eq 0 ] && echo yes)"
admin_key
client_key || { fail "0 no client key could be made after the rights were put right" "$(klog kage | tail -n 5)"; finish; }
quick
must ready 240 2

checked="$(cli config check 2> /dev/null)"
is "config check: a declared list of three, one plain exit" '["static",3,["plain"]]' \
    "$(jq --compact-output '[.proxies.provider, .proxies.static_proxies, .proxies.plain_exits]' <<< "${checked}")"
chk "config check warns of the entry without a country" "a warning naming 'plain'" "$(jq --compact-output '.proxies.warnings' <<< "${checked}")" \
    "$(jq --raw-output 'if any(.proxies.warnings[]; test("name no country") and test("plain")) then "yes" else "no" end' <<< "${checked}")"
warned="$(klog kage | grep -m 1 'name no country')"
chk "kage serve warns of it at start" "a WARN line naming 'plain'" "${warned}" "$([ "$(has "${warned}" 'WARN')" = yes ] && has "${warned}" 'plain')"

proxies="$(cli proxy list --json 2> /dev/null)"
personas="$(cli persona list --json 2> /dev/null)"
both="$(jq --null-input --argjson p "${personas:-null}" --argjson x "${proxies:-null}" '{personas: $p.personas, proxies: $x.proxies}')"
# of <entry>: the personas behind it, as "country locale zone [languages]".
of() {
    jq --raw-output --arg ref "$1" '(.proxies[] | select(.provider_ref == $ref).id) as $id
        | [.personas[] | select(.proxy_id == $id) | "\(.country) \(.locale) \(.timezone) \(.engine) [\(.languages | join(","))]"] | join(" + ")' <<< "${both}"
}
vienna="$(of vienna)"
denver="$(of denver)"
chk "Vienna: one persona, AT, the declared de-AT, the lookup's zone" "AT de-AT Europe/Vienna, one persona" "${vienna}" \
    "$(grep --quiet --extended-regexp '^AT de-AT Europe/Vienna (chromium \[de-DE,de,en-US,en\]|firefox \[de,en-US,en\])$' <<< "${vienna}" && echo yes)"
chk "Denver: one persona, US, the table's en-US, the declared zone and not the lookup's" "US en-US America/Denver, one persona" "${denver}" \
    "$(grep --quiet --extended-regexp '^US en-US America/Denver (chromium|firefox) \[en-US,en\]$' <<< "${denver}" && echo yes)"
is "the entry without a country has no persona" "" "$(of plain)"
is "and the pool says so (carries_persona, plain_exit, country)" '[false,true,null]' \
    "$(jq --compact-output '.proxies[] | select(.provider_ref == "plain") | [.carries_persona, .plain_exit, .country]' <<< "${proxies}")"

# --- level 0 by the plain exit, levels 1 to 3 never --------------------------

a="$(address_of proxy-a)" b="$(address_of proxy-b)" c="$(address_of proxy-c)"
from() { jq --raw-output --arg url "$1" '[.[] | select(.url == $url) | .from] | unique | join(",")' <<< "$(pages_seen)"; }
language() { jq --raw-output --arg url "$1" '[.[] | select(.url == $url) | .headers["accept-language"] // ""] | first // ""' <<< "$(pages_seen)"; }
words='<h1>A page</h1><p>Some words to read, a few more of them, and then an end.</p>'
for site in a b c; do
    path="/l0-${site}"
    page "{\"path\":\"${path}\",\"body\":\"${words}\"}"
    fetch "http://page-${site}.test:8091${path}" 0
    got="HTTP ${STATUS} $(value '[.outcome, .persona, ([.attempts[].exit] | unique)] | @json') from $(from "${path}")"
    is "level 0 on page-${site}.test leaves by the plain exit, no persona" "HTTP 200 [\"ok\",null,[\"pool\"]] from ${c}" "${got}"
done
for level in 1 2 3; do
    for country in AT US; do
        path="/l${level}-${country}"
        page "{\"path\":\"${path}\",\"body\":\"${words}\"}"
        fetch "http://page-d.test:8091${path}" "${level}" "\"persona\":{\"countries\":[\"${country}\"]}"
        where="$(from "${path}")"
        spoke="$(language "${path}")"
        case "${where}" in
        "${a}") told_ok="$([[ "${spoke}" == de* ]] && echo yes)" ;;
        "${b}") told_ok="$([[ "${spoke}" == en-US* ]] && echo yes)" ;;
        *) told_ok=no ;;
        esac
        chk "level ${level}, ${country} preferred: a persona's proxy, never the plain exit, its language" \
            "200 ok from ${a} (de…) or ${b} (en-US…)" "HTTP ${STATUS} $(value .outcome) from ${where}, accept-language ${spoke}" \
            "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && echo "${told_ok}")"
    done
done

answered="$(call GET /v1/admin/proxies '' "$(admin)"; echo "${BODY}")"
is "no password of the list in the logs, config check, proxy list or the admin API" 0 \
    "$(passwords_in "$(klog kage)${checked}${proxies}${answered}")"

# --- later: the operator edits the list ---------------------------------------

listed() { cli proxy list --sync --json 2> "${OUT}/sync.err" | jq '.sync.listed' 2> /dev/null; }
entry() { echo "  - {id: $1, host: $1.kage.test, port: 3128, username: u, password: p, country: DE}"; }

# Written into the same file.
entry extra-1 | sudo tee --append "${LIST}" > /dev/null
is "an entry written into the file is read at once by proxy list --sync" 4 "$(listed)"

# The rights go wrong while the server runs.
before="$(sql 'SELECT count(*) FROM proxies')"
sudo chown "$(id -u)" "${LIST}" && sudo chmod 0600 "${LIST}"
out="$(cli proxy list --sync 2>&1)"
status=$?
chk "rights taken away: proxy list --sync says the file cannot be read" "exit not 0, 'cannot read', 'permission denied'" \
    "exit ${status}: $(tail -n 3 <<< "${out}")" \
    "$([ "${status}" -ne 0 ] && [ "$(has "${out}" 'cannot read')" = yes ] && has "${out}" 'permission denied')"
alert=''
for _ in $(seq 1 100); do
    alert="$(klog kage | grep -m 1 'static_list_invalid')"
    [ -z "${alert}" ] || break
    sleep 1
done
chk "the running server raises static_list_invalid and says it cannot be read" "a line with 'cannot be read' within 100 s" "${alert}" \
    "$(has "${alert}" 'cannot be read')"
chk "and does not say that the file does not parse" "no 'does not parse' for a file nobody could read" "${alert}" \
    "$([ -n "${alert}" ] && [ "$(has "${alert}" 'does not parse')" != yes ] && echo yes)"
is "the pool keeps what it had" "${before}" "$(sql 'SELECT count(*) FROM proxies')"
sudo chown 65532 "${LIST}" && sudo chmod 0400 "${LIST}"
is "rights put back: the next sync reads it again" 4 "$(listed)"

# Edited the way `sed -i` and many editors save: a new file in the old one's place.
inode="$(stat -c '%i' "${LIST}")"
sudo sed --in-place "\$a\\$(entry extra-2)" "${LIST}"
note "after sed -i: inode ${inode} -> $(stat -c '%i' "${LIST}"), $(stat -c '%u %a' "${LIST}"), $(sudo grep -c '^  - ' "${LIST}") entries on the host"
is "the file on the host now has five entries" 5 "$(sudo grep -c '^  - ' "${LIST}")"
is "an entry added with sed -i is read by proxy list --sync (proxies.md: read again at every sync)" 5 "$(listed)"
keep_logs
dc restart kage > "${OUT}/restart.log" 2>&1
for _ in $(seq 1 120); do
    healthy kage && break
    sleep 1
done
is "after docker compose restart kage the new entry is there" 5 "$(listed)"
finish
