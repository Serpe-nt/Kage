#!/usr/bin/env bash
# try: 2.2.1 upgraded to 3.0.0 with the empty database forgotten: what refuses, what changes, what comes back
# needs: 2.2.1
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

DOC="${QA_REPO}/docs/runbooks/fetching.md"
KEPT="$(mktemp --directory)" # dumps and outputs that are not for the public
trap 'rm -rf "${KEPT}"; docker rm --force "qa3-${WORLD}-run" > /dev/null 2>&1' EXIT

redact() { sed -E 's/kage_[0-9a-f-]{8,}_[A-Za-z0-9_-]+/<token>/g; s#postgres(ql)?://[^ "]*#postgres://<redacted>#g'; }
short() { redact | tr '\n' ' ' | tr -s ' ' | tail -c 400; }
# line <no> <what> <must> <got> <yes when it holds>
line() { if [ "$5" = yes ]; then pass "$1 $2 | must: $3 | got: $4"; else fail "$1 $2 | must: $3 | got: $4"; fi; }
yes_if() { if "$@" > /dev/null 2>&1; then echo yes; else echo no; fi; }

# --- what the runbook says, taken out of it --------------------------------
TEXT="$(tr -d '\r' < "${DOC}" | awk '/^### Upgrading from 2.x/ { s = 1; next } s && /^```/ { if (f) exit; f = 1; next } f')"
upgrade_part() { tr -d '\r' < "${DOC}" | awk '/^## Upgrading Kage/ { u = 1 } u'; }
DUMP_LINE="$(upgrade_part | grep -E '^ *docker compose --file deploy/compose\.yaml exec -T postgres pg_dump ' | head -n 1 | sed 's/^ *//')"
UP_LINE="$(upgrade_part | grep -E '^ *docker compose --file deploy/compose\.yaml up --detach --wait *$' | head -n 1 | sed 's/^ *//; s/ *$//')"
STOP_LINE="$(tr -d '\r' < "${DOC}" | grep -o 'docker compose --file deploy/compose\.yaml stop kage' | head -n 1)"
for one in "${TEXT}" "${DUMP_LINE}" "${UP_LINE}" "${STOP_LINE}"; do
    [ -n "${one}" ] || { _bench "a block was not found in the runbook"; exit 3; }
done
note "the runbook's text: ${TEXT}"
# typed <a line of the runbook>: with this world's compose files in the place
# of `--file deploy/compose.yaml`.
typed() {
    local words
    read -ra words <<< "${1#docker compose --file deploy/compose.yaml }"
    dc "${words[@]}"
}

skip "0.1 git checkout <new tag> / <older tag> | no network: the finished images and trees of both releases stand in (release new|old)"
skip "0.2 docker compose build, or the published digests | no network and nothing is published: the images are loaded already"

# --- helpers of this try ---------------------------------------------------
# the shipped pace would take minutes a page; `release` copies the shipped policies anew
pace() { sed --in-place 's/^  active_hours: prefer$/  active_hours: ignore/; s/^  pacing: human$/  pacing: fast/' "$(policies)/domains.yaml"; }
# The responder is made anew with each change of release and forgets its pages.
program() {
    page '{"path":"/cookie","headers":{"content-type":"text/html; charset=utf-8","set-cookie":"qa3=kept; Max-Age=86400; Path=/"},"body":"<h1>Cookie</h1><p>This page gives its visitor a cookie to keep for a day, and says a few words besides.</p>"}' || exit 3
    page '{"path":"/again","body":"<h1>Again</h1><p>The same site, another page, with some words of its own.</p>"}' || exit 3
    page '{"host":"page-a.test","path":"/robots.txt","status":404,"body":"none"}' || exit 3
    page '{"host":"page-a.test","path":"*","body":"<h1>One of many</h1><p>A page of the job that is open across the try.</p>","delay_ms":4000}' || exit 3
}
job_paths() { pages_seen | jq '[.[] | select(.host == "page-a.test" and (.url | test("^/j[0-9]+$"))) | .url]'; }
job_asked() { [ "$(job_paths | jq length)" -ge 1 ]; }
kage_now() {
    docker ps --all --filter "label=com.docker.compose.project=qa-${WORLD}" \
        --filter label=com.docker.compose.service=kage --format '{{.State}} {{.Image}}' | tr '\n' ';'
}
healthz() { curl --silent --output /dev/null --max-time 5 --write-out '%{http_code}' "$(base)/healthz" || true; }
personas() { cli persona list --json 2> /dev/null | jq -r '.personas[].id' | sort | tr '\n' ' '; }

# go_back <no>: the operator checks out 2.2.1 again and starts it on the same volumes.
go_back() {
    keep_logs
    release old
    pace
    dc up --detach --wait world responder > "${KEPT}/back.log" 2>&1 || { _bench "the fake sites did not start"; exit 3; }
    program
    typed "${UP_LINE} --wait-timeout 300" >> "${KEPT}/back.log" 2>&1
    local rc=$?
    line "$1.a" "2.2.1 starts again on the same database" "up exits 0" "exit ${rc}" "$([ ${rc} -eq 0 ] && echo yes)"
    if [ "${rc}" -ne 0 ]; then
        note "$(short < "${KEPT}/back.log")"
        note "migrate: $(klog migrate | short)"
        note "kage: $(klog kage | short)"
        finish
    fi
    local now
    now="$(kage_now)"
    line "$1.b" "it is the old release that runs" "running kage:2.2.1" "${now}" "$([ "${now}" = 'running kage:2.2.1;' ] && echo yes)"
    ready 240
}

# --- 1: a 2.2.1 with something in it ---------------------------------------
up --old || exit 3
version="$(cli --version)"
line 1.1 "the server is 2.2.1" "kage 2.2.1" "${version}" "$([ "${version}" = 'kage 2.2.1' ] && echo yes)"
program
fetch "${PAGES}/cookie" 2
line 1.2 "2.2.1 reads a page with a persona's browser" "outcome ok" "HTTP ${STATUS} $(value .outcome)" "$([ "$(value .outcome)" = ok ] && echo yes)"
FIRST_PERSONA="$(value '.persona.id // empty')"

# --- 2: up of 3.0.0 with neither the stop nor the empty database ------------
echo "==> 2: up of 3.0.0 while 2.2.1 serves"
keep_logs
release new
pace
since="$(date +%s)"
typed "${UP_LINE} --wait-timeout 120" > "${KEPT}/up-running.log" 2>&1
rc=$?
until_now="$(($(date +%s) + 1))"
note "up: $(short < "${KEPT}/up-running.log")"
line 2.1 "up of 3.0.0 does not come up" "non-zero exit" "exit ${rc}" "$([ ${rc} -ne 0 ] && echo yes)"
said="$(klog migrate)"
line 2.2 "migrate says the runbook's text" "the text" "$(printf '%s' "${said}" | short)" "$(yes_if grep -qF -- "${TEXT}" <<< "${said}")"
docker events --since "${since}" --until "${until_now}" --filter "label=com.docker.compose.project=qa-${WORLD}" \
    --filter event=start --filter event=die \
    --format '{{.TimeNano}} {{index .Actor.Attributes "com.docker.compose.service"}} {{.Action}} {{.Actor.Attributes.image}}' |
    sort -n > "${KEPT}/events"
note "events of the up (ns, service, what, image):"
grep -E ' (kage|migrate) ' "${KEPT}/events" | sed 's/^/     | /'
died="$(awk '$2 == "kage" && $3 == "die" { print $1; exit }' "${KEPT}/events")"
migrated="$(awk '$2 == "migrate" && $3 == "die" { print $1; exit }' "${KEPT}/events")"
if [ -z "${migrated}" ]; then
    not_met "2.3 no end of migrate in docker's events"
else
    if [ -z "${died}" ]; then
        before="not stopped"
        held=yes
    elif [ "${died}" -gt "${migrated}" ]; then
        before="stopped after migrate ended"
        held=yes
    else
        before="stopped $(((migrated - died) / 1000000)) ms before migrate ended"
        held=no
    fi
    line 2.3 "the old kage serves while migrate runs (fetching.md, A migration)" "not stopped before migrate ends" "${before}" "${held}"
fi
now="$(kage_now)"
health="$(healthz)"
line 2.4 "after the refused migrate the old kage still runs (Compose replaces kage only once migrate has ended)" \
    "running kage:2.2.1, /healthz 200" "${now} /healthz ${health}" \
    "$([ "${now}" = 'running kage:2.2.1;' ] && [ "${health}" = 200 ] && echo yes)"
call GET /readyz '' ''
note "readyz then: HTTP ${STATUS} $(printf '%s' "${BODY}" | short)"

go_back 2

# --- 3: data, ids, and a job that is open when the operator stops ----------
echo "==> 3: a job that is still open at the upgrade"
urls="$(for i in $(seq 1 20); do printf '"http://page-a.test:8091/j%s",' "${i}"; done)"
job "{\"type\":\"batch\",\"urls\":[${urls%,}],\"defaults\":{\"level\":0}}"
[ -n "${JOB}" ] || { fail "3.1 2.2.1 takes a job | must: an id | got: HTTP ${STATUS}"; finish; }
OPEN_JOB="${JOB}"
KEY_ID="$(cli key list --json 2> /dev/null | jq -r '.keys[0].id')"
PERSONA_ID="$(cli persona list --json 2> /dev/null | jq -r '.personas[0].id')"
PROXY_ID="$(cli proxy list --json 2> /dev/null | jq -r '.proxies[0].id')"
PERSONAS_BEFORE="$(personas)"
for one in "${KEY_ID}" "${PERSONA_ID}" "${PROXY_ID}"; do
    [[ "${one}" =~ ^[0-9a-f-]{36}$ ]] || { _bench "no id of 2.2.1 for the commands"; exit 3; }
done
until_true 90 "the job's first page is asked" job_asked

# --- 4: the documented upgrade, without the empty database -------------------
echo "==> 4: stop, back up, up of 3.0.0 on the old volumes"
typed "${STOP_LINE}" > "${KEPT}/stop.log" 2>&1
line 4.1 "the runbook's stop" "no kage running" "$(kage_now)" "$([[ "$(kage_now)" != *running* ]] && echo yes)"
job_paths > "${KEPT}/asked-before.json"
asked_before="$(jq length "${KEPT}/asked-before.json")"
if [ "${asked_before:-20}" -lt 20 ]; then
    note "the job is open: ${asked_before} of 20 pages asked"
else
    not_met "4.1 the job ended before the stop (${asked_before} of 20 asked)"
fi
typed "${DUMP_LINE%% >*}" > "${KEPT}/kage-before-upgrade.dump" 2> "${KEPT}/dump.log"
rc=$?
size="$(stat --format %s "${KEPT}/kage-before-upgrade.dump")"
line 4.2 "the runbook's backup" "exit 0, a dump" "exit ${rc}, ${size} bytes" "$([ ${rc} -eq 0 ] && [ "${size}" -gt 1000 ] && echo yes)"
# A plain dump to compare. The \restrict lines carry a random word per run.
plain() { dc exec -T postgres pg_dump --username kage kage 2> "${KEPT}/plain.log" | grep -v -E '^\\(un)?restrict ' > "$1"; }
plain "${KEPT}/before.sql"
for table in api_keys personas proxies jobs results _sqlx_migrations; do
    grep -q "^COPY public.${table} " "${KEPT}/before.sql" || { _bench "the dump before has no table ${table}"; exit 3; }
done

keep_logs
release new
pace
typed "${UP_LINE} --wait-timeout 120" > "${KEPT}/up.log" 2>&1
rc=$?
note "up: $(short < "${KEPT}/up.log")"
line 4.3 "up of 3.0.0 after the backup does not come up" "non-zero exit" "exit ${rc}" "$([ ${rc} -ne 0 ] && echo yes)"
said="$(klog migrate)"
line 4.4 "migrate says the runbook's text" "the text" "$(printf '%s' "${said}" | short)" "$(yes_if grep -qF -- "${TEXT}" <<< "${said}")"
code="$(exit_code migrate)"
line 4.5 "migrate ends as a failure" "exit code not 0" "${code}" "$([ -n "${code}" ] && [ "${code}" != 0 ] && echo yes)"
now="$(kage_now)"
health="$(healthz)"
line 4.6 "kage does not start" "no kage running, no /healthz" "${now} /healthz ${health}" \
    "$([[ "${now}" != *running* ]] && [ "${health}" != 200 ] && echo yes)"

# beside <service> [args]: a container of 3.0.0 of its own, as the runbook's
# `docker compose run --rm --no-deps kage ...`.
beside() {
    timeout --kill-after=10s 90 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T \
        --name "qa3-${WORLD}-run" "$@" < /dev/null 2>&1
    local rc=$?
    docker rm --force "qa3-${WORLD}-run" > /dev/null 2>&1
    return "${rc}"
}
n=0
# refuses <args of kage>
refuses() {
    local out rc got held=no
    n=$((n + 1))
    out="$(beside kage "$@")"
    rc=$?
    if grep -qF -- "${TEXT}" <<< "${out}"; then
        got="exit ${rc}, the text"
        if [ "${rc}" -ne 0 ] && [ "${rc}" -ne 124 ]; then held=yes; fi
    else
        got="exit ${rc}, instead: $(printf '%s' "${out}" | short)"
    fi
    if [ "$1" = serve ] && [ "${rc}" -ne 1 ]; then held=no; fi
    line "5.${n}" "kage $*" "the runbook's text, exit $([ "$1" = serve ] && echo 1 || echo 'not 0')" "${got}" "${held}"
}
echo "==> 5: the commands of 3.0.0 on that database"
note "the image beside: $(beside kage --version | tail -n 1)"
refuses migrate
refuses migrate --check
refuses serve
refuses key create --name qa3-new --scope admin
refuses key list
refuses key rotate "${KEY_ID}"
refuses key revoke "${KEY_ID}"
refuses persona list
refuses persona show "${PERSONA_ID}"
refuses persona selftest "${PERSONA_ID}"
refuses persona regenerate "${PERSONA_ID}"
refuses persona retire "${PERSONA_ID}"
refuses proxy list
refuses proxy list --sync
refuses proxy health
refuses proxy replace "${PROXY_ID}" --no-wait
refuses proxy retire
refuses proxy retire --confirm 1
refuses proxy egress
refuses proxy egress --clear
refuses job list
refuses job end-flows --dry-run
refuses job end-flows
refuses cookies list
refuses cookies clear --proxy "${PROXY_ID}"
refuses cookies clear --domain qa.kage.test
refuses fetch "${PAGES}/refused" --level 0
refuses selftest http --persona "${PERSONA_ID}"
refuses selftest http --proxy "${PROXY_ID}" --profile chrome_149
refuses selftest browser --persona "${PERSONA_ID}"
refuses selftest browser --proxy "${PROXY_ID}"
# The migrate service itself, as `docker compose run --rm migrate`.
out="$(beside migrate)"
rc=$?
line 5.90 "docker compose run --rm migrate" "the runbook's text, exit not 0" "exit ${rc}: $(printf '%s' "${out}" | short)" \
    "$(grep -qF -- "${TEXT}" <<< "${out}" && [ ${rc} -ne 0 ] && echo yes)"
# What reads no database goes on. Their output is not printed: only the end.
beside kage config check > /dev/null
rc=$?
line 5.91 "kage config check reads no database" "exit 0" "exit ${rc}" "$([ ${rc} -eq 0 ] && echo yes)"
beside kage openapi > /dev/null
rc=$?
line 5.92 "kage openapi reads no database" "exit 0" "exit ${rc}" "$([ ${rc} -eq 0 ] && echo yes)"
if log="$(pages_seen)" && seen="$(jq '[.[] | select(.url == "/refused")] | length' <<< "${log}")" && [ -n "${seen}" ]; then
    line 5.93 "the refused fetch asks the site nothing" "0 requests" "${seen}" "$([ "${seen}" = 0 ] && echo yes)"
else
    skip "5.93 the refused fetch asks the site nothing | the fake site's log could not be read"
fi

# --- 6: nothing changed ------------------------------------------------------
plain "${KEPT}/after.sql"
per_table() {
    awk '/^COPY public\./ { t = $2 } { print (t == "" ? "(outside-the-rows)" : t) " " $0 } /^\\\.$/ { t = "" }' "$1"
}
if cmp --silent "${KEPT}/before.sql" "${KEPT}/after.sql"; then
    line 6.1 "a dump before and after is the same" "identical" "identical, $(wc -l < "${KEPT}/before.sql") lines" yes
else
    differs="$(diff <(per_table "${KEPT}/before.sql") <(per_table "${KEPT}/after.sql") | awk '/^[<>]/ { print $2 }' | sort | uniq -c | tr '\n' ' ')"
    line 6.1 "a dump before and after is the same" "identical" "lines differ in (count, table): ${differs}; after has $(wc -l < "${KEPT}/after.sql") lines" no
fi

# --- 7: 2.2.1 again --------------------------------------------------------------
echo "==> 7: 2.2.1 again"
go_back 7
said="$(klog migrate)"
line 7.1 "the old migrate has nothing against the database" "no error" "$(printf '%s' "${said}" | short)" \
    "$(grep -qiE 'error|previously applied' <<< "${said}" || echo yes)"
call GET "/v1/jobs/${OPEN_JOB}"
line 7.2 "the key of before works and the job is there" "HTTP 200" "HTTP ${STATUS}" "$([ "${STATUS}" = 200 ] && echo yes)"
job_end "${OPEN_JOB}" 300
line 7.3 "the job that was open goes on to its end" "succeeded, 20 of 20" "$(value '"\(.state), \(.items.succeeded) of \(.items.total)"')" \
    "$([ "$(value .state)" = succeeded ] && [ "$(value .items.succeeded)" = 20 ] && echo yes)"
job_paths > "${KEPT}/asked-after.json"
counted="$(jq --slurp --raw-output 'add | group_by(.) | "\(length) pages, at most \(map(length) | max) times each"' "${KEPT}/asked-before.json" "${KEPT}/asked-after.json")"
line 7.4 "no page of the job is lost or asked twice" "20 pages, at most 1 times each" "${counted}" "$([ "${counted}" = '20 pages, at most 1 times each' ] && echo yes)"
after="$(personas)"
line 7.5 "the personas are those of before" "${PERSONAS_BEFORE}" "${after}" "$([ "${after}" = "${PERSONAS_BEFORE}" ] && echo yes)"
fetch "${PAGES}/again" 2
line 7.6 "a persona's browser reads again" "outcome ok" "HTTP ${STATUS} $(value .outcome)" "$([ "$(value .outcome)" = ok ] && echo yes)"
second="$(value '.persona.id // empty')"
if [ -n "${FIRST_PERSONA}" ] && [ "${second}" = "${FIRST_PERSONA}" ]; then
    cookie="$(pages_seen | jq -r '[.[] | select(.url == "/again")][0].headers.cookie // "none"')"
    line 7.7 "that persona still has the site's cookie of before the upgrade" "qa3=kept" "${cookie}" "$([[ "${cookie}" == *qa3=kept* ]] && echo yes)"
else
    skip "7.7 the cookie of before | another persona read the page"
fi
finish
