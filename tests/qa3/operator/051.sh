#!/usr/bin/env bash
# try: an install by first-start.md, `direct`, to its last section; the backup at its end is restored
# limit: 30m
# needs: image:otel/opentelemetry-collector:0.162.0@sha256:310a800ad69ee430e7c541796852a242c9c7db97aaad4daa5ccf843c525fbdb2 image:jaegertracing/jaeger:2.20.0@sha256:46a886260e04002d8f45e213fc39063fa11a50446048fdaa64786fc0840cb9f8 image:prom/prometheus:v3.13.4-distroless@sha256:f11bbfb615cf24aa9ef28d2cb527ef81e3bcaa1a0ff13c0ec5b11edd9b351bdc image:grafana/grafana:13.2.4@sha256:dbbc38ea21103cefb50396340cd88afec779c7e070b0a7bf5a75b4ce46651d3f
#
# The stack is the shipped deploy/compose.yaml alone, project `kage`, ports 8080
# and 3000; the commands are taken out of docs/runbooks/first-start.md.
# First as it stands, in the closed world; then with a stand-in for the lookup
# and the sites, added the document's own way (deploy/compose.override.yaml).
#
# Where this differs from the document, and why:
#  - `git clone` takes the checkout under test, not GitHub (no way out), and
#    there is no `git checkout v2.2.1` (this is the tree of 3.0.0).
#  - `up` has no `--build` (no way out; the images were built from this tree)
#    and has `--wait-timeout`.
#  - KAGE_PERSONAS_WARMUP=false is written as README.md's quick start has it.
#  - curl gets `--max-time`, and its status and time are read; `until` gets a
#    time limit.
#  - <token> is the key made here. In the second half https://example.org/ is
#    a page of the fixture site (the world has no https name and no way out).
#  - In the second half every command that could recreate a service names the
#    override file too, as the document says.
#  - The backup command is run under a terminal (`script`) as an operator types
#    it, with `> kage-backup.sql` added: without it the dump goes to the screen.
#  - The restore is not a command of first-start.md: the dump is plain SQL, so
#    it is fed to `psql` on an empty database.
#
# Left to the tests that show it already: the site seeing one address at level
# 0 and level 3, the SSRF guard and the persona's self-test under `direct`
# (tests/e2e/direct.sh); traces, scrape targets, alert rules, dashboards and the
# log audit (tests/e2e/observability.sh); `level_below_policy` (the fetch tests);
# the second server and the server lock (tests/e2e, bench 005).
set -uo pipefail
source "${QA3}/lib.sh"

# The operator's shell has no setting of Kage's or of compose's.
for name in $(compgen -e | grep -E '^(KAGE_|COMPOSE_)'); do unset "${name}"; done
umask 022

KEPT="$(mktemp --directory)" # the clone, the dump, outputs with tokens: not public
REPO="${KEPT}/kage"
DOC="${REPO}/docs/runbooks/first-start.md"
BASE=http://127.0.0.1:8080
FILES=(--file deploy/compose.yaml)
WORLD_FILES=(--file deploy/compose.yaml --file deploy/compose.override.yaml)
TOKEN=''

# Nothing of deploy/.env and no token goes into a log.
red() {
    local value expression='s/kage_[A-Za-z0-9-]{8,}_[A-Za-z0-9_-]+/<token>/g'
    if [ -f "${REPO}/deploy/.env" ]; then
        for value in $(sed -nE 's/^KAGE_[A-Z_]*(PASSWORD|TOKEN|KEY)=(.+)$/\2/p' "${REPO}/deploy/.env"); do
            expression+=";s/${value}/<secret>/g"
        done
    fi
    sed -E "${expression}" | sed "s#${KEPT}#<kept>#g"
}
short() { red | tr '\n' ' ' | tr -s ' ' | head -c "${1:-500}"; }
tail_of() { red < "$1" | tr '\n' ' ' | tr -s ' ' | tail -c 700; }
# in_repo <command line>: typed in the clone's root. Nothing is waited for
# longer than ten minutes (exit 124).
in_repo() { (cd "${REPO}" && timeout 600 bash -c "$1" < /dev/null); }
compose() { (cd "${REPO}" && timeout 600 docker compose "$@" < /dev/null); }
all() { compose "${WORLD_FILES[@]}" --file deploy/compose.observability.yaml --profile observability "$@"; }

cleanup() {
    local service
    if [ -f "${REPO}/deploy/compose.yaml" ]; then
        if [ ! -f "${REPO}/deploy/compose.override.yaml" ]; then WORLD_FILES=(--file deploy/compose.yaml); fi
        for service in migrate kage browser-chromium browser-firefox postgres grafana; do
            all logs --no-color --tail 600 "${service}" 2> /dev/null | red > "${OUT}/${service}.log"
        done
        all down --volumes --remove-orphans > /dev/null 2>&1
    fi
    rm -rf "${KEPT}"
}
trap cleanup EXIT

# t <no> <what> <must> <got> <yes when it holds>
t() {
    local line
    line="$1 $2 | must: $3 | got: $(short 600 <<< "$4")"
    if [ "$5" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
yes_if() { if "$@" > /dev/null 2>&1; then echo yes; else echo no; fi; }
is() { t "$1" "$2" "$3" "$4" "$([ "$4" = "$3" ] && echo yes)"; }

# block <text it holds>: the first fenced block of first-start.md with that text.
block() {
    tr -d '\r' < "${DOC}" | awk -v want="$1" '
        /^```/ { if (fence) { fence = 0; if (index(text, want)) { printf "%s", text; exit } } else { fence = 1; text = "" }; next }
        fence { text = text $0 "\n" }'
}

for image in kage:dev kage-browser-chromium:dev kage-browser-firefox:dev; do
    docker image inspect "${image}" > /dev/null 2>&1 || { _bench "the image ${image} is not there"; exit 3; }
done

echo "==> 1. the code and the secrets"
skip "1.0 git clone from GitHub and git checkout v2.2.1: no way out, and the tree under test is 3.0.0"
git clone --quiet "${QA_REPO}" "${REPO}" 2> "${KEPT}/clone.log" || { _bench "the local clone failed: $(short < "${KEPT}/clone.log")"; exit 3; }
B_SECRETS="$(block 'git clone' | grep -F 'scripts/dev-secrets.sh')"
B_DIRECT="$(block 'KAGE_EGRESS_MODE=direct')"
B_UP="$(block 'up --build')"
B_UNTIL="$(block 'until curl')"
B_LIST="$(block 'kage persona list')"
B_KEY="$(block 'key create')"
B_C0="$(block '"level": 0')"
B_C3="$(block '"level": 3')"
B_OBS="$(block '--profile observability')"
DUMP_LINE="$(tr -d '\r' < "${DOC}" | tr '\n' ' ' | grep -o 'docker compose --file *deploy/compose\.yaml exec postgres pg_dump[^`]*' | head -n 1 | tr -s ' ')"
B_WARM="$(tr -d '\r' < "${REPO}/README.md" | grep -E "^echo 'KAGE_PERSONAS_WARMUP=false' >> deploy/\.env" | head -n 1)"
for one in B_SECRETS B_DIRECT B_UP B_UNTIL B_LIST B_KEY B_C0 B_C3 B_OBS DUMP_LINE B_WARM; do
    [ -n "${!one}" ] || { _bench "the block ${one} was not found in the documents"; exit 3; }
done

in_repo "${B_SECRETS}" > "${KEPT}/secrets.log" 2>&1
is 1.1 "scripts/dev-secrets.sh succeeds" 0 "$?"
is 1.2 "deploy/.env has mode 600" 600 "$(stat -c %a "${REPO}/deploy/.env" 2> /dev/null)"
is 1.3 "git ignores deploy/.env" yes "$(yes_if git -C "${REPO}" check-ignore -q deploy/.env)"
is 1.4 "database password, sidecar secret, master key, Grafana password" 4 \
    "$(grep -cE '^KAGE_(POSTGRES_PASSWORD|SIDECAR_TOKEN|MASTER_KEY|GRAFANA_ADMIN_PASSWORD)=.+' "${REPO}/deploy/.env")"
before="$(sha256sum < "${REPO}/deploy/.env")"
in_repo "${B_SECRETS}" > /dev/null 2>&1
is 1.5 "running it again keeps what is there" "${before}" "$(sha256sum < "${REPO}/deploy/.env")"

echo "==> 2. where requests leave from"
in_repo "${B_DIRECT}"
in_repo "${B_WARM}"
is 2.1 "deploy/.env says direct" KAGE_EGRESS_MODE=direct "$(grep '^KAGE_EGRESS_MODE=' "${REPO}/deploy/.env")"

echo "==> 3. the stack, as it stands, without a way out"
skip "3.0 --build: no way out; the images of this tree are there already"
up_line="$(sed -n '1p' <<< "${B_UP}")"
up_line="${up_line/ --build/} --wait-timeout 300"
begun="${SECONDS}"
in_repo "${up_line}" > "${KEPT}/up.log" 2>&1
code=$?
t 3.1 "up --detach --wait succeeds with no lookup to be had" "exit 0" "exit ${code} after $((SECONDS - begun)) s: $([ "${code}" -eq 0 ] || tail_of "${KEPT}/up.log")" "$([ "${code}" -eq 0 ] && echo yes)"
[ "${code}" -eq 0 ] || finish
is 3.2 "migrate applied the schema and exited" "exited 0" \
    "$(docker inspect --format '{{.State.Status}} {{.State.ExitCode}}' "$(compose "${FILES[@]}" ps --all --quiet migrate)")"
is 3.3 "the API is published on loopback only" "127.0.0.1:8080" "$(compose "${FILES[@]}" port kage 8080)"
health="$(sed -n '2p' <<< "${B_UP}")"
readiness="$(sed -n '3p' <<< "${B_UP}")"
got="$(in_repo "curl --silent --max-time 20 --write-out ' %{http_code}' ${health#curl }" 2>&1)"
t 3.4 "curl /healthz answers 200" "... 200" "${got}" "$([ "${got##* }" = 200 ] && echo yes)"
got="$(in_repo "curl --silent --max-time 20 --write-out ' %{http_code}' ${readiness#curl }" 2>&1)"
t 3.5 "curl /readyz: no persona yet, the database and a sidecar are there" "503, database and sidecar true, persona false" "${got}" \
    "$([ "${got##* }" = 503 ] && jq -e '.checks.database and .checks.sidecar and (.checks.persona | not)' <<< "${got% *}" > /dev/null && echo yes)"
got="$(in_repo "timeout 30 bash -c '$(tr -d '\n' <<< "${B_UNTIL}")'" 2>&1; echo "exit $?")"
note "the until loop as it stands, 30 s without a lookup: ${got}"
skip "3.6 the until loop ends: it needs the lookup of the host's address, an outside service (see w.2)"

listed="$(in_repo "${B_LIST}" 2>&1)"
code=$?
note "$(short 700 <<< "${listed}")"
is 3.7 "kage proxy list and kage persona list succeed" 0 "${code}"
t 3.8 "the host's row: host-1, host.invalid, healthy" "host-1 ... host.invalid ... healthy" "$(grep -E 'host' <<< "${listed}")" \
    "$(grep -q 'host\.invalid' <<< "${listed}" && grep -q 'healthy' <<< "${listed}" && echo yes)"
is 3.9 "no persona without a lookup and without a declared country" 0 \
    "$(compose "${FILES[@]}" exec -T kage /usr/local/bin/kage persona list --json 2> /dev/null | jq '.personas | length')"
config="$(compose "${FILES[@]}" exec -T kage /usr/local/bin/kage config check 2> /dev/null)"
is 3.10 "kage config check says where requests leave from" "direct host" "$(jq -r '"\(.egress.mode) \(.egress.plain)"' <<< "${config}" 2> /dev/null)"
note "why there is no persona, as the log has it: $(compose "${FILES[@]}" logs --no-color --no-log-prefix kage 2> /dev/null | grep -E '"level":"(WARN|ERROR)"' | tail -n 3 | short 700)"

echo "==> 4. the first key and the first page, as it stands"
in_repo "${B_KEY}" > "${KEPT}/key.log" 2>&1
code=$?
TOKEN="$(grep -oE 'kage_[A-Za-z0-9-]+_[A-Za-z0-9_-]+' "${KEPT}/key.log" | head -n 1)"
t 4.1 "kage key create prints a token once" "exit 0, one token kage_<id>_<secret>" \
    "exit ${code}, $(grep -cE '^kage_[A-Za-z0-9-]+_[A-Za-z0-9_-]+' "${KEPT}/key.log") token line(s): $([ -n "${TOKEN}" ] || short < "${KEPT}/key.log")" \
    "$([ "${code}" -eq 0 ] && [ "$(grep -cE '^kage_[A-Za-z0-9-]+_[A-Za-z0-9_-]+' "${KEPT}/key.log")" = 1 ] && echo yes)"
[ -n "${TOKEN}" ] || finish

# curl_block <block> [url]: the document's curl with the token (and a url);
# leaves STATUS, TOOK and BODY.
curl_block() {
    local line="$1" answer
    line="${line//<token>/${TOKEN}}"
    [ -z "${2:-}" ] || line="${line//https:\/\/example.org\//$2}"
    line="curl --silent --show-error --max-time 240 --output '${KEPT}/body' --write-out '%{http_code} %{time_total}' ${line#curl }"
    rm -f "${KEPT}/body"
    answer="$(in_repo "${line}" 2> "${KEPT}/curl.log")"
    STATUS="${answer%% *}" TOOK="${answer##* }"
    BODY="$(cat "${KEPT}/body" 2> /dev/null)"
}
told() { echo "HTTP ${STATUS} after ${TOOK} s: $(jq -c '{level, outcome, status, code, reason, job_id, persona: (.persona.id // .persona), attempts: [.attempts[]? | {exit, outcome, reason}]}' <<< "${BODY}" 2> /dev/null || short 300 <<< "${BODY}")"; }

curl_block "${B_C0}"
t 4.2 "level 0 of the document's page is answered with a result (no way out: not ok)" "200 with level 0, or 202; never ok" "$(told)" \
    "$({ [ "${STATUS}" = 202 ] || { [ "${STATUS}" = 200 ] && jq -e '.level == 0 and .outcome != "ok"' <<< "${BODY}" > /dev/null; }; } && echo yes)"
curl_block "${B_C3}"
t 4.3 "level 3 with no persona is answered without an attempt, not carried on" "an answer, not 202, no attempt" "$(told)" \
    "$([ "${STATUS}" != 000 ] && [ "${STATUS}" != 202 ] && jq -e '((.attempts // []) | length) == 0 and .outcome != "ok"' <<< "${BODY}" > /dev/null && echo yes)"

echo "==> w. the bench's world, added as the document says: deploy/compose.override.yaml"
cat > "${REPO}/deploy/compose.override.yaml" <<'YAML'
x-helper: &helper
  image: kage-browser-chromium:dev
  entrypoint: [node]
  read_only: true
  cap_drop: [ALL]
  security_opt: ["no-new-privileges:true"]
  restart: "no"
  init: true
  volumes:
    - ../tests/e2e:/e2e:ro
    - ../tests/fixtures/site:/fixtures/site:ro
services:
  world:
    <<: *helper
    command: [/e2e/world.mjs, echo, --port, "8089"]
    networks:
      default:
        aliases: [world.kage.test]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:8089/ip').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
  fixture:
    <<: *helper
    command: [/fixtures/site/server.mjs, --host, 0.0.0.0, --port, "8088"]
    networks:
      default:
        aliases: [fixture.kage.test]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:8088/__kage/requests').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
  kage:
    depends_on:
      world:
        condition: service_healthy
      fixture:
        condition: service_healthy
    environment:
      KAGE__PROXIES__HEALTH__HOST_IP_URL: http://world.kage.test:8089/ip
      KAGE__PROXIES__HEALTH__GEO_URL: http://world.kage.test:8089/geo
      KAGE__EGRESS__DIRECT__PRIVATE_NAMES: '["fixture.kage.test","world.kage.test"]'
YAML
both() {
    local one='--file deploy/compose.yaml' two='--file deploy/compose.yaml --file deploy/compose.override.yaml'
    echo "${1/"${one}"/${two}}"
}
in_repo "$(both "${up_line}")" > "${KEPT}/up.log" 2>&1
code=$?
t w.1 "up with the override file succeeds" "exit 0" "exit ${code}: $([ "${code}" -eq 0 ] || tail_of "${KEPT}/up.log")" "$([ "${code}" -eq 0 ] && echo yes)"
[ "${code}" -eq 0 ] || finish
begun="${SECONDS}"
in_repo "timeout 240 bash -c '$(tr -d '\n' <<< "${B_UNTIL}")'"
code=$?
t w.2 "the document's until loop ends: /readyz 200 once the lookup has placed the host" "exit 0" \
    "exit ${code} after $((SECONDS - begun)) s; $(curl --silent --max-time 10 "${BASE}/readyz")" "$([ "${code}" -eq 0 ] && echo yes)"
[ "${code}" -eq 0 ] || finish
kage() { compose "${WORLD_FILES[@]}" exec -T kage /usr/local/bin/kage "$@" 2> /dev/null; }
listed="$(in_repo "$(sed 's#--file deploy/compose.yaml#--file deploy/compose.yaml --file deploy/compose.override.yaml#' <<< "${B_LIST}")" 2>&1)"
note "$(short 700 <<< "${listed}")"
persona="$(kage persona list --json | jq -c '[.personas[] | {id, ready, state, engine, country, timezone}]')"
t w.3 "one ready persona, placed by the lookup" "one, ready, DE, Europe/Berlin" "${persona}" \
    "$(jq -e 'length == 1 and .[0].ready and .[0].country == "DE" and .[0].timezone == "Europe/Berlin"' <<< "${persona}" > /dev/null && echo yes)"
PERSONA="$(jq -r '.[0].id' <<< "${persona}")"
is w.4 "one row of the pool, the host's" "1 host healthy" \
    "$(kage proxy list --json | jq -r '"\(.proxies | length) \(.proxies[0].provider) \(.proxies[0].state)"')"

PAGE=http://fixture.kage.test:8088/landing
curl_block "${B_C0}" "${PAGE}"
took0="${TOOK}"
t w.5 "the document's level 0 request: ok, the page's status and headers, the body, no persona, exit host" "200, ok" "$(told)" \
    "$([ "${STATUS}" = 200 ] && jq -e '.outcome == "ok" and .level == 0 and .status == 200 and (.headers | length) > 0 and ((.raw_body // .dom_html // "") | length) > 0 and .persona == null and .attempts[0].exit == "host"' <<< "${BODY}" > /dev/null && echo yes)"
curl_block "${B_C3}" "${PAGE}"
t w.6 "the document's level 3 request: ok, by the persona's browser, with how the visit went" "200, ok" "$(told)" \
    "$([ "${STATUS}" = 200 ] && jq -e --arg id "${PERSONA}" '.outcome == "ok" and .level == 3 and .status == 200 and (.headers | length) > 0 and ((.dom_html // .raw_body // "") | length) > 0 and (.persona.id // .attempts[0].persona_id) == $id and .behavior != null' <<< "${BODY}" > /dev/null && echo yes)"
is w.7 "level 3 takes longer than level 0, which answers at once (under 10 s)" yes \
    "$(awk -v a="${took0}" -v b="${TOOK}" 'BEGIN { if (a < 10 && b > a) print "yes"; else print "level 0 " a " s, level 3 " b " s" }')"

echo "==> 5. watching it"
obs_line="$(tr '\n' ' ' <<< "${B_OBS}" | sed 's/\\ */ /g' | tr -s ' ')"
obs_line="$(both "${obs_line}") --wait-timeout 420"
begun="${SECONDS}"
in_repo "${obs_line}" > "${KEPT}/obs.log" 2>&1
code=$?
t 5.1 "the observability line succeeds" "exit 0" "exit ${code} after $((SECONDS - begun)) s: $([ "${code}" -eq 0 ] || tail_of "${KEPT}/obs.log")" "$([ "${code}" -eq 0 ] && echo yes)"
is 5.2 "Grafana is published on 127.0.0.1:3000" "127.0.0.1:3000" "$(all port grafana 3000 2>&1)"
is 5.3 "nothing of the stack is published beyond loopback" "" \
    "$(docker ps --filter label=com.docker.compose.project=kage --format '{{.Names}} {{.Ports}}' | grep -E '(0\.0\.0\.0|\[::\]|:::)[^ ]*->' || true)"
password="$(sed -n 's/^KAGE_GRAFANA_ADMIN_PASSWORD=//p' "${REPO}/deploy/.env")"
is 5.4 "Grafana takes admin and the password of deploy/.env" 200 \
    "$(curl --silent --max-time 20 --output /dev/null --write-out '%{http_code}' --user "admin:${password}" http://127.0.0.1:3000/api/org)"
is 5.5 "and nobody without it" 401 \
    "$(curl --silent --max-time 20 --output /dev/null --write-out '%{http_code}' http://127.0.0.1:3000/api/org)"
ready_again() { curl --silent --fail --max-time 5 "${BASE}/readyz"; }
until_true 180 "ready again after the observability line recreated kage" ready_again
is 5.6 "the persona is the one it was" "${PERSONA}" "$(kage persona list --json | jq -r '[.personas[].id] | join(",")')"

echo "==> 7. every day after: the backup"
is 7.1 "the volumes pgdata, artifacts and personas are there" "kage_artifacts kage_personas kage_pgdata" \
    "$(docker volume ls --quiet | grep -xE 'kage_(pgdata|artifacts|personas)' | sort | tr '\n' ' ' | sed 's/ $//')"
is 7.2 "a policy directory has four files" 4 "$(find "${REPO}/policies" -maxdepth 1 -name '*.yaml' | wc -l)"
counts() {
    compose "${WORLD_FILES[@]}" exec -T postgres psql --username kage --dbname kage --no-align --tuples-only --command \
        "SELECT concat_ws(' ', 'keys', (SELECT count(*) FROM api_keys), 'personas', (SELECT count(*) FROM personas), 'proxies', (SELECT count(*) FROM proxies), 'requests', (SELECT count(*) FROM requests), 'attempts', (SELECT count(*) FROM attempts), 'results', (SELECT count(*) FROM results))" 2>&1
}
had="$(counts)"
note "in the database before the backup: ${had}"
note "the command, as it stands: ${DUMP_LINE}"
(cd "${REPO}" && timeout 300 script --quiet --return --command "${DUMP_LINE% } > '${KEPT}/kage-backup.sql' 2> '${KEPT}/dump.log'" /dev/null < <(sleep 60) > "${KEPT}/terminal.log" 2>&1)
code=$?
t 7.3 "the backup command succeeds" "exit 0" "exit ${code}: $(short < "${KEPT}/dump.log") $(short < "${KEPT}/terminal.log")" "$([ "${code}" -eq 0 ] && echo yes)"
touch "${KEPT}/kage-backup.sql"
is 7.4 "the file is a whole dump (its last comment is there)" 1 "$(grep -c 'PostgreSQL database dump complete' "${KEPT}/kage-backup.sql")"
is 7.5 "no carriage return in it (no terminal's line ends)" 0 "$(grep -c $'\r' "${KEPT}/kage-backup.sql")"
leaks=0
for value in $(sed -nE 's/^KAGE_[A-Z_]*(PASSWORD|TOKEN|KEY)=(.+)$/\2/p' "${REPO}/deploy/.env") "${TOKEN#kage_*_}"; do
    if grep -qF -- "${value}" "${KEPT}/kage-backup.sql"; then leaks=$((leaks + 1)); fi
done
is 7.6 "no secret of deploy/.env and no key's secret is in the dump" 0 "${leaks}"
got="$(cd "${REPO}" && timeout 120 docker compose "${WORLD_FILES[@]}" exec -T postgres pg_restore --list < "${KEPT}/kage-backup.sql" 2>&1 | head -n 3)"
note "pg_restore, which fetching.md's way back uses, on this dump: $(short 300 <<< "${got}")"

echo "==> 8. the dump restores: a new, empty database, the dump into it, the stack on it"
all down > "${KEPT}/down.log" 2>&1
is 8.1 "the old database volume is gone" kage_pgdata "$(docker volume rm kage_pgdata 2>&1)"
compose "${WORLD_FILES[@]}" up --detach --wait --wait-timeout 180 postgres > "${KEPT}/up.log" 2>&1
is 8.2 "Postgres alone is up, on an empty volume" 0 "$?"
(cd "${REPO}" && timeout 300 docker compose "${WORLD_FILES[@]}" exec -T postgres psql --username kage --dbname kage --set ON_ERROR_STOP=1 --quiet \
    < "${KEPT}/kage-backup.sql" > "${KEPT}/restore.log" 2>&1)
code=$?
t 8.3 "psql takes the whole dump without an error" "exit 0" "exit ${code}: $(grep -m 3 -E 'ERROR' "${KEPT}/restore.log" | short)" "$([ "${code}" -eq 0 ] && echo yes)"
in_repo "$(both "${up_line}")" > "${KEPT}/up.log" 2>&1
code=$?
t 8.4 "the stack starts on the restored database" "exit 0" "exit ${code}: $([ "${code}" -eq 0 ] || tail_of "${KEPT}/up.log")" "$([ "${code}" -eq 0 ] && echo yes)"
[ "${code}" -eq 0 ] || finish
is 8.5 "it holds what it held" "${had}" "$(counts)"
until_true 180 "ready on the restored database" ready_again
is 8.6 "the persona is the one it was" "${PERSONA}" "$(kage persona list --json | jq -r '[.personas[].id] | join(",")')"
curl_block "${B_C0}" "${PAGE}"
t 8.7 "the key made before the backup is taken, level 0 reads" "200, ok" "$(told)" \
    "$([ "${STATUS}" = 200 ] && jq -e '.outcome == "ok"' <<< "${BODY}" > /dev/null && echo yes)"
curl_block "${B_C3}" "${PAGE}"
t 8.8 "and level 3, with the persona's profile of before" "200, ok" "$(told)" \
    "$([ "${STATUS}" = 200 ] && jq -e --arg id "${PERSONA}" '.outcome == "ok" and (.persona.id // .attempts[0].persona_id) == $id' <<< "${BODY}" > /dev/null && echo yes)"
finish
