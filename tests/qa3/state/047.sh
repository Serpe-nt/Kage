#!/usr/bin/env bash
# try: a used database of 2.2.1 shown to serve, migrate and every command of 3.0.0 that reads it: refused, and not a byte changed
# needs: 2.2.1
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

WORDS='the database is of a release before 3.0.0, which this one does not take over, and nothing in it was changed: start with an empty database (docs/runbooks/fetching.md, "Upgrading from 2.x")'
# Never in OUT: a dump holds every row, and OUT is public.
work="$(mktemp --directory)"

# --- a world of 2.2.1, used -----------------------------------------------

up --old || exit 3
must equal "setup: the server is 2.2.1" "$(cli --version)" "kage 2.2.1"

fetch "${SITE}/landing" 0
must check "setup: 2.2.1 reads a page" '.outcome == "ok"'
fetch "${SITE}/landing" 2
note "setup: a page through a persona's browser: HTTP ${STATUS}, outcome $(value .outcome)"

job "{\"type\":\"batch\",\"urls\":[\"${SITE}/landing\"],\"defaults\":{\"level\":0}}"
DONE="${JOB}"
job_end "${DONE}" 120
must equal "setup: a job of 2.2.1 has ended well" "$(value .state)" succeeded
call GET "/v1/jobs/${DONE}/items?results=true"
must equal "setup: and has its result" "$(value '[.items[] | select(.result != null)] | length')" 1
ITEMS="$(jq --sort-keys .items <<< "${BODY}")"

# A job that stays open: its pages are never answered.
page '{"path":"/open/1","never":true}'
page '{"path":"/open/2","never":true}'
job '{"type":"batch","urls":["http://page-a.test:8091/open/1","http://page-a.test:8091/open/2"],"defaults":{"level":0}}'
OPEN="${JOB}"
under_way() { [ "$(asked /open/1)" -ge 1 ]; }
must until_true 90 "the open job has asked for its first page" under_way
call GET "/v1/jobs/${OPEN}"
note "setup: the open job ${OPEN} is $(value .state)"

counts="$(sql "SELECT (SELECT count(*) FROM api_keys), (SELECT count(*) FROM proxies), (SELECT count(*) FROM personas), (SELECT count(*) FROM jobs), (SELECT count(*) FROM requests), (SELECT count(*) FROM results), (SELECT count(*) FROM _sqlx_migrations), (SELECT max(version) FROM _sqlx_migrations)")"
note "setup: keys|proxies|personas|jobs|requests|results|migrations|last: ${counts}"
must equal "setup: a key, a proxy, a persona, a job, a request and a result are there" \
    "$(awk -F '|' '$1 > 0 && $2 > 0 && $3 > 0 && $4 > 1 && $5 > 0 && $6 > 0 { print "yes" }' <<< "${counts}")" yes
KEY="$(sql 'SELECT id FROM api_keys ORDER BY id DESC LIMIT 1')"
PROXY="$(sql 'SELECT id FROM proxies ORDER BY id LIMIT 1')"
PERSONA="$(sql 'SELECT id FROM personas ORDER BY id LIMIT 1')"
note "setup: key ${KEY}, proxy ${PROXY}, persona ${PERSONA}"

# The old server dies in the middle of its open job, as the database is left.
svc kill kage > /dev/null 2>&1
alone() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE datname = 'kage' AND backend_type = 'client backend' AND pid <> pg_backend_pid()")" = 0 ]; }
must until_true 90 "the killed server's sessions are gone" alone

# --- what "as it was" is ----------------------------------------------------

# dump <file>: pg_dump as text, without the two lines of it that are random each time.
dump() {
    dc exec -T postgres pg_dump --username kage kage > "${work}/raw" || { _bench "pg_dump failed"; exit 3; }
    grep --text --invert-match --extended-regexp '^\\(un)?restrict ' "${work}/raw" > "$1"
}
# table_sums: each table with its count and a hash of its rows, to name what differs.
table_sums() {
    dc exec -T postgres psql --username kage --dbname kage --no-align --tuples-only --quiet --file - << 'SQL'
SELECT format('SELECT %L || count(*) || '' '' || md5(coalesce(string_agg(whole::text, '';'' ORDER BY whole::text), '''')) FROM %I AS whole',
    tablename || ' ', tablename) FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename
\gexec
SQL
}
# unchanged <what>: the dump of now is the one of before, byte for byte.
unchanged() {
    dump "${work}/now.sql"
    if cmp --silent "${work}/before.sql" "${work}/now.sql"; then
        pass "$1"
    else
        table_sums > "${work}/now.sums"
        fail "$1" "lines of the dump that differ: $(diff "${work}/before.sql" "${work}/now.sql" | grep -c '^[<>]')
tables whose rows differ (< before, > now: name, count, hash):
$(diff "${work}/before.sums" "${work}/now.sums")"
    fi
}
dump "${work}/before.sql"
table_sums > "${work}/before.sums"
dump "${work}/again.sql"
must equal "control: two dumps of the resting database are the same" \
    "$(cmp --silent "${work}/before.sql" "${work}/again.sql" && echo yes)" yes
must equal "control: the dump holds the results" "$(grep --quiet '^COPY public\.results ' "${work}/before.sql" && echo yes)" yes
note "the dump has $(wc -l < "${work}/before.sql") lines, $(wc -c < "${work}/before.sql") bytes"

# --- 3.0.0, one command at a time -------------------------------------------

release new
RUN=0 CODE=0 SAID='' SPENT=0
# kage_new <arguments>: `docker compose run --rm --no-deps kage ...` of 3.0.0
# on the old database. Leaves CODE (124: not ended within 90 s), SAID, SPENT.
kage_new() {
    RUN=$((RUN + 1))
    local name="qa3-047-${RUN}" begun="${SECONDS}"
    timeout --kill-after=15s 90 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T --name "${name}" kage "$@" \
        > "${work}/said" 2>&1 < /dev/null
    CODE=$?
    docker rm --force "${name}" > /dev/null 2>&1
    SPENT=$((SECONDS - begun))
    SAID="$(sed -E 's/kage_[A-Za-z0-9_-]{20,}/(a token)/g; s#postgres://[^@" ]*@#postgres://...@#g' "${work}/said")"
}
# words: what it said, without the log's JSON lines.
words() {
    local plain
    plain="$(grep -v '^{' <<< "${SAID}" | sed '/^$/d')"
    tail -n 6 <<< "${plain:-${SAID}}" | cut -c 1-600
}
show() { note "\$ kage $* -> exit ${CODE} after ${SPENT} s"; words | sed 's/^/       | /'; }
refused() { [ "${CODE}" -ne 0 ] && [ "${CODE}" -ne 124 ] && [ "${CODE}" -ne 137 ]; }
says_it() { grep --quiet --fixed-strings -- "${WORDS}" <<< "${SAID}"; }

kage_new --version
note "the image that is run says: $(grep -m 1 '^kage ' <<< "${SAID}")"
kage_new config check
note "control: kage config check, which reads no database, run the same way ends with ${CODE}"

kage_new migrate
show migrate
equal "1: kage migrate on the database of 2.2.1 ends with an error" "$(refused && echo yes)" yes
equal "2: in the runbook's words, whole" "$(says_it && echo yes)" yes

asked_before="$(asked /open/1)"
kage_new serve
show serve
equal "3: kage serve ends by itself with exit code 1" "${CODE}" 1
equal "3: in the same words" "$(says_it && echo yes)" yes
equal "3: and soon (under 60 s; it took ${SPENT} s)" "$([ "${SPENT}" -lt 60 ] && echo yes)" yes
equal "4: the open job's page was not asked for again" "$(asked /open/1)" "${asked_before}"
unchanged "4: serve took no work and wrote nothing"

READERS=(
    "migrate --check"
    "key list"
    "key create --name t047 --scope admin"
    "key rotate ${KEY}"
    "key revoke ${KEY}"
    "job list"
    "job end-flows --dry-run"
    "job end-flows"
    "cookies list"
    "cookies clear --domain fixture.kage.test"
    "persona list"
    "persona show ${PERSONA}"
    "persona selftest ${PERSONA}"
    "persona regenerate ${PERSONA}"
    "persona retire ${PERSONA}"
    "proxy list"
    "proxy list --sync"
    "proxy health"
    "proxy replace ${PROXY} --no-wait"
    "proxy retire"
    "proxy retire ${PROXY} --confirm 1"
    "proxy egress"
    "proxy egress --clear"
    "fetch ${PAGES}/t047 --level 0"
    "fetch ${PAGES}/t047 --level 3"
    "selftest http --persona ${PERSONA}"
    "selftest http --proxy ${PROXY} --profile chrome_149"
    "selftest browser --persona ${PERSONA}"
    "selftest browser --proxy ${PROXY}"
)
bad='' tokens=''
for command in "${READERS[@]}"; do
    # shellcheck disable=SC2086
    kage_new ${command}
    if grep --quiet -E 'kage_[A-Za-z0-9_-]{30,}' "${work}/said"; then tokens+="kage ${command}; "; fi
    if refused && says_it; then
        note "refused: kage ${command} (exit ${CODE}, ${SPENT} s)"
        continue
    fi
    note "NOT as said: kage ${command} (exit ${CODE}, ${SPENT} s)"
    bad+="kage ${command} -> exit ${CODE}: $(words)"$'\n'
done
equal "5: each of the ${#READERS[@]} other commands that read the database is refused in the same words" "${bad}" ""
equal "6: none of them printed a key's token" "${tokens}" ""
equal "6: the page that kage fetch named was not asked for" "$(asked /t047)" 0
unchanged "7: after serve, migrate and every command, pg_dump is byte for byte what it was"

# --- the stack, with step 3's empty database left out ------------------------

keep_logs
dc up --detach --wait --wait-timeout 120 > "${OUT}/up-refused.log" 2>&1
up_code=$?
tail -n 8 "${OUT}/up-refused.log"
dc ps --all --format '{{.Service}} {{.Image}} {{.State}}'
equal "8: up of 3.0.0 over the old volume fails (exit ${up_code})" "$([ "${up_code}" -ne 0 ] && echo yes)" yes
note "migrate ended with $(exit_code migrate)"
equal "8: migrate ended with an error" "$([ "$(exit_code migrate)" != 0 ] && echo yes)" yes
equal "8: and its log says the words" "$(klog migrate | grep --quiet --fixed-strings -- "${WORDS}" && echo yes)" yes
CALL_LIMIT=5 call GET /healthz '' ''
equal "8: no server of 3.0.0 answers" "${STATUS}" 000

# The server alone, with its restart policy, as after a restart of the machine.
asked_before="$(asked /open/1)"
dc up --detach --no-deps --force-recreate kage >> "${OUT}/up-refused.log" 2>&1
looping() { [ "$(restarts kage)" -ge 3 ]; }
until_true 120 "the server has been started again three times" looping
if [ "${HELD}" = true ]; then
    again="$(restarts kage)"
    log="$(klog kage)"
    starts="$(grep -c 'kage starting' <<< "${log}")"
    told="$(grep -c --fixed-strings -- "${WORDS}" <<< "${log}")"
    note "restarts ${again}, starts in the log ${starts}, of them with the words ${told}, state $(docker inspect --format '{{.State.Status}}' "$(_container kage)")"
    tail -n 8 <<< "${log}" | cut -c 1-400 | sed 's/^/       | /'
    equal "9: every start of the loop says why (restarts ${again}, starts ${starts}, told ${told})" \
        "$([ "${told}" -ge "${again}" ] && [ $((starts - told)) -le 1 ] && echo yes)" yes
    CALL_LIMIT=5 call GET /healthz '' ''
    equal "9: it answers no request" "${STATUS}" 000
    equal "9: and takes no work" "$(asked /open/1)" "${asked_before}"
fi
svc stop kage > /dev/null 2>&1
unchanged "7: after up and the restart loop, pg_dump is still byte for byte the same"

# --- and back ---------------------------------------------------------------

release old
keep_logs
dc up --detach --wait --wait-timeout 300 > "${OUT}/back.log" 2>&1
back=$?
[ "${back}" -eq 0 ] || tail -n 12 "${OUT}/back.log"
equal "10: 2.2.1 starts again on the database" "${back}" 0
equal "10: and it is 2.2.1" "$(cli --version)" "kage 2.2.1"
call GET "/v1/jobs/${DONE}/items?results=true"
expect 200 "10: the old key is taken and the job is there"
equal "10: with the result it had" "$(jq --sort-keys .items <<< "${BODY}")" "${ITEMS}"

# --- not said by the texts: up of 3.0.0 while 2.2.1 still serves --------------
# (no step 2 of the runbook). No check here: what is seen is for the judge.

if [ "${back}" -eq 0 ]; then
    release new
    keep_logs
    dc up --detach --wait --wait-timeout 120 > "${OUT}/no-step-2.log" 2>&1
    note "up of 3.0.0 beside a serving 2.2.1: exit $?"
    dc ps --all --format '{{.Service}} {{.Image}} {{.State}}'
    CALL_LIMIT=5 call GET /healthz '' ''
    note "afterwards GET /healthz: HTTP ${STATUS}"
    fetch "${SITE}/landing?after=0" 0
    note "afterwards a level 0 fetch: HTTP ${STATUS}, outcome $(value .outcome)"
    fetch "${SITE}/landing?after=2" 2
    note "afterwards a level 2 fetch: HTTP ${STATUS}, outcome $(value .outcome), reason $(value .reason)"
    CALL_LIMIT=10 call GET /readyz '' ''
    note "afterwards GET /readyz: HTTP ${STATUS} $(head -c 600 <<< "${BODY}")"
fi

finish
