#!/usr/bin/env bash
# try: 2.2.1 with keys, jobs and pages, upgraded to 3.0.0, then back by "Going back"
# needs: 2.2.1
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"

doc="${QA_REPO}/docs/runbooks/fetching.md"
project="qa-${WORLD}"
work="$(mktemp --directory)"
trap 'rm -rf "${work}"' EXIT
cd "${work}" || exit 3

# The document's lines are run as typed. `docker compose --file
# deploy/compose.yaml` is this world's compose (its files are the "override
# file" of the runbook); every other `docker` is docker.
docker() {
    if [ "${1:-} ${2:-} ${3:-}" = "compose --file deploy/compose.yaml" ]; then
        shift 3
        timeout 600 bash /scripts/qa/stack.sh dc "${WORLD}" "$@"
    else
        command docker "$@"
    fi
}
# block <regex of the line to start after> <text the block holds>: that bash block
block() {
    awk -v start="$1" -v needle="$2" '
        !on && $0 ~ start { on = 1 }
        !on { next }
        /^ *```bash *$/ { inside = 1; text = ""; next }
        inside && /^ *``` *$/ { inside = 0; if (index(text, needle)) { printf "%s", text; exit } next }
        inside { line = $0; sub(/^ +/, "", line); text = text line "\n" }' "${doc}"
}
# verdict <no> <what> <must> <got> <held: 0|1>
verdict() {
    if [ "$5" -eq 0 ]; then pass "$1 $2 | must: $3 | got: $4"; else fail "$1 $2 | must: $3 | got: $4"; fi
}
is() { verdict "$1" "$2" "$4" "$3" "$([ "$3" = "$4" ] && echo 0 || echo 1)"; } # <no> <what> <got> <must>
# typed <no> <what> <line>: a line of the document, which must end with 0
typed() {
    local status=0
    echo "+ $3" >> "${OUT}/going-back.log"
    eval "$3" < /dev/null >> "${OUT}/going-back.log" 2>&1 || status=$?
    is "$1" "$2" "exit ${status}" "exit 0"
    if [ "${status}" -ne 0 ]; then tail -n 15 "${OUT}/going-back.log"; fi
}
pace() { sed --in-place 's/^  active_hours: prefer$/  active_hours: ignore/; s/^  pacing: human$/  pacing: fast/' "$(policies)/domains.yaml"; }
sites() {
    page '{"host":"page-a.test","path":"/stored","body":"<h1>Stored before the upgrade</h1><p>A page with a few words of its own.</p>"}'
    page '{"host":"page-a.test","path":"/one","body":"<h1>One</h1><p>The first page of a batch.</p>"}'
    page '{"host":"page-a.test","path":"/two","body":"<h1>Two</h1><p>The second page of a batch.</p>"}'
    for n in 1 2 3 4; do
        page "{\"host\":\"page-b.test\",\"path\":\"/open-${n}\",\"body\":\"<h1>Open ${n}</h1><p>A page of a job that is still open.</p>\",\"delay_ms\":15000}"
    done
    page '{"host":"page-c.test","path":"/set","headers":{"content-type":"text/html","set-cookie":"kageqa=before-upgrade; Max-Age=86400; Path=/"},"body":"<h1>Welcome</h1><p>This page leaves a cookie.</p>"}'
    page '{"host":"page-c.test","path":"/have-before","body":"<h1>Again</h1><p>A second visit.</p>"}'
    page '{"host":"page-c.test","path":"/have-after","body":"<h1>Once more</h1><p>A visit after going back.</p>"}'
}
cookie_at() { pages_seen | jq --raw-output --arg url "$1" '[.[] | select(.host == "page-c.test" and .url == $url)] | last | .headers.cookie // ""'; }
personas() { cli persona list --json | jq --compact-output '[.personas[] | select(.retired_at == null) | {id, engine, browser_major, profile_dir}] | sort_by(.id)'; }
artifact_sum() { # <artifact id> <token>: the status and the checksum of its bytes
    local status
    status="$(curl --silent --max-time 60 --output "${work}/artifact" --write-out '%{http_code}' --header "Authorization: Bearer $2" "$(base)/v1/artifacts/$1")"
    echo "${status} $(sha256sum < "${work}/artifact" | cut -c 1-64)"
}

echo "==> the blocks of the runbook"
backup_block="$(block '^## Upgrading Kage' 'pg_dump')"
empty_block="$(block '^### Upgrading from 2[.]x' 'docker volume rm')"
start_block="$(block '^3[.] From a release before 3[.]0[.]0' 'up --detach --wait')"
back_block="$(block '^[*][*]Going back[.][*][*]' 'pg_restore')"
is 0 "the runbook has the four blocks" "$([ -n "${backup_block}" ] && [ -n "${empty_block}" ] && [ -n "${start_block}" ] && [ -n "${back_block}" ] && echo yes || echo no)" yes
[ "${_failed}" -eq 0 ] || finish
printf '%s\n' "${backup_block}" "---" "${empty_block}" "---" "${start_block}" "---" "${back_block}" > "${OUT}/blocks.txt"

echo "==> 2.2.1, with keys, jobs and pages"
# A session outlives the upgrade and the way back.
up --old KAGE__SESSIONS__IDLE_TTL=3h || exit 3
must is 1 "the server is the old release" "$(cli --version)" "kage 2.2.1"
sites
old_admin="$(admin)"
old_client="$(client)"

fetch "http://page-a.test:8091/stored" 3 '"include":["dom","screenshot"]'
must is 2 "a page is read and stored" "${STATUS} $(value .outcome)" "200 ok"
stored_id="$(value .id)"
artifacts="$(value '.artifacts | to_entries[] | select(.value | type == "string") | "\(.key) \(.value)"')"
call GET "/v1/results/${stored_id}"
stored_result="$(jq --sort-keys --compact-output . <<< "${BODY}")"
declare -A sums
while read -r kind id; do
    [ -n "${id}" ] || continue
    sums["${id}"]="$(artifact_sum "${id}" "${old_client}")"
    note "artifact ${kind}: ${sums[${id}]%% *}"
done <<< "${artifacts}"
served=0
for id in "${!sums[@]}"; do [ "${sums[${id}]%% *}" = 200 ] && served=$((served + 1)); done
must is 3 "its stored pages are served (document and screenshot)" "$([ "${served}" -ge 2 ] && echo yes || echo "no: ${served}")" yes

job '{"type":"batch","urls":["http://page-a.test:8091/one","http://page-a.test:8091/two"],"defaults":{"level":2}}'
done_job="${JOB}"
job_end "${done_job}" 240
must is 4 "a job ends before the upgrade" "$(value '"\(.state) \(.items.succeeded)"')" "succeeded 2"
call GET "/v1/jobs/${done_job}/items"
done_items="$(jq --sort-keys --compact-output . <<< "${BODY}")"

call POST /v1/sessions '{"domain":"page-c.test"}'
session="$(value '.id // empty')"
note "a session: HTTP ${STATUS}"
fetch "http://page-c.test:8091/set" 3 "\"session_id\":\"${session}\""
note "the page that sets a cookie: HTTP ${STATUS} $(value .outcome)"
fetch "http://page-c.test:8091/have-before" 3 "\"session_id\":\"${session}\""
must is 5 "the persona keeps a site's cookie before the upgrade" "$(cookie_at /have-before)" "kageqa=before-upgrade"

# A job that is still open when the backup is taken: "A job that was open
# then goes on from there".
job "{\"type\":\"batch\",\"urls\":[\"http://page-b.test:8091/open-1\",\"http://page-b.test:8091/open-2\",\"http://page-b.test:8091/open-3\",\"http://page-b.test:8091/open-4\"],\"defaults\":{\"level\":2},\"webhook\":{\"url\":\"${HOOKS}/going-back\",\"secret\":\"${HOOK_SECRET}\"}}"
open_job="${JOB}"
first_open() { [ "$(pages_seen | jq '[.[] | select(.url == "/open-1")] | length')" -ge 1 ]; }
must until_true 120 "the open job's first page is under way" first_open
personas_before="$(personas)"
note "personas before: $(jq --compact-output '[.[].engine]' <<< "${personas_before}")"

echo "==> the upgrade, by the book: stop Kage, back up, copy the volumes"
# "Stop Kage (above)": the command of "Stopping the server".
typed 6 "kage is stopped" "docker compose --file deploy/compose.yaml stop kage"
at_backup="$(sql "SELECT state FROM jobs WHERE id = '${open_job}'")"
left="$(sql "SELECT count(*) FROM job_items WHERE job_id = '${open_job}' AND state NOT IN ('succeeded', 'failed', 'cancelled')")"
note "the open job at the backup: ${at_backup}, items left: ${left:-unknown}"
[ "${left:-0}" -ge 1 ] || not_met "a job was still open when the backup was taken"
typed 7 "the database is backed up" "${backup_block}"
is 8 "the backup is not empty" "$([ -s kage-before-upgrade.dump ] && echo yes || echo no)" yes
audit_before="$(sql 'SELECT count(*) FROM audit_events')"
# The runbook says to copy the volumes and names no command: this one is ours.
image="$(command docker inspect --format '{{.Config.Image}}' "$(_container postgres)")"
for volume in personas artifacts; do
    status=0
    command docker run --rm --network none --volume "${project}_${volume}:/v:ro" --volume "${work}:/copy" \
        --entrypoint tar "${image}" -C /v -cpf "/copy/${volume}.tar" . >> "${OUT}/going-back.log" 2>&1 || status=$?
    is 9 "a copy of the volume ${volume}" "exit ${status}" "exit 0"
done

echo "==> the empty volumes, and 3.0.0"
keep_logs
mapfile -t lines <<< "${empty_block}"
for line in "${lines[@]}"; do
    [ -n "${line}" ] || continue
    typed 10 "upgrade: ${line}" "${line//<project>/${project}}"
done
release new
pace
typed 11 "3.0.0 starts on the empty database" "${start_block}"
is 12 "the server is the new release" "$([ "$(cli --version)" != "kage 2.2.1" ] && echo yes || cli --version)" yes
admin_key
client_key
new_client="$(client)"
must ready 300
fetch "${SITE}/landing" 0
must is 13 "3.0.0 reads a page with a key of its own" "${STATUS} $(value .outcome)" "200 ok"
new_result="$(value .id)"

echo "==> the older release on the newer database"
release old
pace
status=0
timeout 600 bash /scripts/qa/stack.sh dc "${WORLD}" up --detach --wait > "${OUT}/refused.log" 2>&1 < /dev/null || status=$?
is 14 "the older stack does not start on 3.0.0's database" "$([ "${status}" -ne 0 ] && echo refused || echo started)" refused
log="$(klog migrate)"
want="migration 37 was previously applied but is missing in the resolved migrations"
is 15 "its migrate says why, as the runbook has it" "$(grep --quiet --fixed-strings "${want}" <<< "${log}" && echo "${want}" || tail -n 3 <<< "${log}" | cut -c 1-600)" "${want}"
stack dc "${WORLD}" up --detach --wait postgres >> "${OUT}/refused.log" 2>&1 < /dev/null
log="$(timeout 120 bash /scripts/qa/stack.sh dc "${WORLD}" run --rm --no-deps -T kage serve 2>&1 < /dev/null)"
want="the database has migrations [37] that this version of kage does not know; it was migrated by a newer version"
is 16 "its serve says why, as the runbook has it" "$(grep --quiet --fixed-strings "${want}" <<< "${log}" && echo "${want}" || tail -n 3 <<< "${log}" | cut -c 1-600)" "${want}"
note "all that serve says: $(grep --fixed-strings 'the database' <<< "${log}" | tail -n 1 | cut -c 1-900)"
release new

echo "==> Going back"
skip "17 'First take out of your own files what the older release does not know': this world's settings are those 2.2.1 ran with, and its policies are the shipped ones"
keep_logs
mapfile -t lines <<< "${back_block}"
last=$((${#lines[@]} - 1))
for i in "${!lines[@]}"; do
    line="${lines[$i]//<project>/${project}}"
    [ -n "${line}" ] || continue
    case "${line}" in
    'git checkout '*)
        # The "published images" path: the older tag's files and images.
        release old
        pace
        note "not typed: ${line} (this world switches its compose files, images and shipped policies to 2.2.1)"
        ;;
    *' build')
        skip "18 ${line}: nothing can be built in a closed world; the images of 2.2.1 are the published kage and browser-chromium, browser-firefox built from the tag, as the runbook says for published images"
        ;;
    *)
        if [ "${i}" -eq "${last}" ]; then
            # "put the copies back before the last command": no command is
            # named for that either. The volumes are emptied first.
            for volume in personas artifacts; do
                status=0
                command docker run --rm --network none --volume "${project}_${volume}:/v" --volume "${work}:/copy:ro" \
                    --entrypoint sh "${image}" -c "find /v -mindepth 1 -delete && tar -C /v -xpf /copy/${volume}.tar" \
                    >> "${OUT}/going-back.log" 2>&1 || status=$?
                is 19 "the copy of ${volume} is put back" "exit ${status}" "exit 0"
            done
            # The sites of this world are containers of the same project: they
            # have to know their pages again before Kage asks for them.
            stack dc "${WORLD}" up --detach --wait world responder hooks >> "${OUT}/going-back.log" 2>&1 < /dev/null
            sites
        fi
        typed 20 "going back: ${line}" "${line}"
        ;;
    esac
done
skip "21 'set KAGE_IMAGE and KAGE_BROWSER_CHROMIUM_IMAGE to the older digests': the images are local tags here"

echo "==> what the older release serves"
echo "${old_admin}" > "${RUNS}/${WORLD}/admin.token"
echo "${old_client}" > "${RUNS}/${WORLD}/client.token"
must is 22 "the server is 2.2.1 again" "$(cli --version)" "kage 2.2.1"
must ready 300
call GET /readyz
is 23 "/readyz" "${STATUS}" 200

call GET /v1/admin/keys '' "${old_admin}"
is 24 "the admin's key of before works" "${STATUS}" 200
# 2.2.1 has no list of jobs (`GET /v1/jobs` is new in 3.0.0): each by its id.
call GET "/v1/jobs/${done_job}"
is 25 "the client's key of before works" "${STATUS}" 200
call GET "/v1/jobs/${open_job}"
is 26 "the job that was open is known too" "${STATUS}" 200
call GET "/v1/jobs/${done_job}" '' "${new_client}"
is 27 "a key made by 3.0.0 is unknown" "${STATUS} $(value .code)" "401 invalid_key"

call GET "/v1/jobs/${done_job}"
is 28 "the ended job is as it was" "$(value '"\(.state) \(.items.succeeded)"')" "succeeded 2"
call GET "/v1/jobs/${done_job}/items"
is 29 "and its items" "$([ "$(jq --sort-keys --compact-output . <<< "${BODY}")" = "${done_items}" ] && echo same || echo "HTTP ${STATUS} $(head -c 600 <<< "${BODY}")")" same
call GET "/v1/results/${stored_id}"
is 30 "the stored result is as it was" "$([ "$(jq --sort-keys --compact-output . <<< "${BODY}")" = "${stored_result}" ] && echo same || echo "HTTP ${STATUS} $(head -c 600 <<< "${BODY}")")" same
for id in "${!sums[@]}"; do
    now="$(artifact_sum "${id}" "${old_client}")"
    is 31 "a stored page is served with the same bytes" "${now}" "${sums[${id}]}"
done
call GET "/v1/results/${new_result}"
is 32 "what 3.0.0 fetched is not there" "${STATUS} $(value .code)" "404 result_not_found"
is 33 "the personas are the same, with their profiles' places" "$(personas)" "${personas_before}"
is 34 "the audit trail of before is there" "$([ "$(sql 'SELECT count(*) FROM audit_events')" -ge "${audit_before}" ] && echo yes || echo no)" yes

echo "==> the job that was open"
job_end "${open_job}" 300
is 35 "a job that was open at the backup goes on to its end" "$(value '"\(.state) \(.items.succeeded)"')" "succeeded 4"
note "asked of page-b since going back: $(pages_seen | jq --compact-output '[.[] | select(.host == "page-b.test" and (.url | startswith("/open-"))) | .url]')"
done_hook() { [ "$(hooks_seen | jq --arg id "${open_job}" '[.[] | select(.event == "job.completed" and .answered == 204 and .body.job.id == $id)] | length')" -ge 1 ]; }
until_true 90 "its webhook came" done_hook
is 36 "its webhook is sent" "$(done_hook && echo yes || echo no)" yes
skip "37 'cancel a flow that would click once the release is up': no flow was left open; a cancel is the same call for every job"

echo "==> new work, and the profile"
fetch "http://page-c.test:8091/have-after" 3 "\"session_id\":\"${session}\""
is 38 "the session of before reads a page" "${STATUS} $(value .outcome)" "200 ok"
is 39 "the persona's profile is that of the copy: it still has the site's cookie" "$(cookie_at /have-after)" "kageqa=before-upgrade"
fetch "http://page-a.test:8091/stored" 3
is 40 "a new page at level 3" "${STATUS} $(value .outcome)" "200 ok"
fetch "${SITE}/landing" 0
is 41 "a new page at level 0" "${STATUS} $(value .outcome)" "200 ok"
job '{"type":"batch","urls":["http://page-a.test:8091/one","http://page-a.test:8091/two"],"defaults":{"level":2}}'
job_end "${JOB}" 240
is 42 "a new job runs" "$(value '"\(.state) \(.items.succeeded)"')" "succeeded 2"
finish
