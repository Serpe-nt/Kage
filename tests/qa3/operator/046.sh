#!/usr/bin/env bash
# try: a running 2.2.1 to 3.0.0 and back, the blocks of the runbook typed as they stand
# needs: 2.2.1
# limit: 35m
#
# The blocks of fetching.md, "Upgrading Kage" and "Upgrading from 2.x", are read
# out of the document and typed in its order, in a git clone of this repository
# that starts at v2.2.1. Where this differs from an operator:
#   - `docker compose --file deploy/compose.yaml` gets the files of the closed
#     world appended (what the page says of an override file), and `up --wait`
#     gets a time limit;
#   - <new tag> is a local tag v3.0.0 on the commit under review, <older tag>
#     v2.2.1, <project> kage;
#   - no `build` (no network): the images are the published ones of 2.2.1 and
#     the bench's own of 3.0.0, named in the environment as for published images;
#   - the copies of `personas` and `artifacts`, for which the page has no
#     command, are made and put back with `cp -a` in a helper container;
#   - persona warm-up is off and the policies have the pace of the QA world.
# Not repeated: 3.0.0 refusing the old database (tests/qa3/bench/006.sh).
set -uo pipefail
source "${QA3}/lib.sh"

NEW=fd96b6a5ac7c3ea28ab4a8cca5ee4b63aaaccb13
WALK=/target/qa/046
TREE="${WALK}/kage"
DOC="${QA_REPO}/docs/runbooks/fetching.md"
COPY_P=qa3-046-personas
COPY_A=qa3-046-artifacts
EXTRA=(--file deploy/compose.e2e.yaml --file /scripts/qa/compose.qa.yaml --file "${QA3}/world.yaml")
KEY='' NO=0

# --- one line per check ----------------------------------------------------

# chk <what> <must> <got> <yes|...>
chk() {
    NO=$((NO + 1))
    local line
    line="$(printf '%s' "${NO} $1 | must: $2 | got: $(head -c 700 <<< "$3")" | tr '\n' ' ')"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# is <what> <wanted> <got>
is() { chk "$1" "$2" "$3" "$([ "$3" = "$2" ] && echo yes)"; }

# --- the operator's shell, and what differs from it ------------------------

docker() {
    if [ "${1:-}" = compose ] && [ "${2:-}" = --file ] && [ "${3:-}" = deploy/compose.yaml ]; then
        shift 3
        local args=() one
        for one in "$@"; do
            args+=("${one}")
            if [ "${one}" = --wait ]; then args+=(--wait-timeout 300); fi
        done
        command docker compose --file deploy/compose.yaml "${EXTRA[@]}" "${args[@]}"
    else
        command docker "$@"
    fi
}
compose() { docker compose --file deploy/compose.yaml "$@"; }
# What lib.sh's helpers speak to is this installation, not a world of stack.sh.
cli() { compose exec -T kage /usr/local/bin/kage "$@" < /dev/null; }
base() { echo http://127.0.0.1:8080; }
client() { printf '%s' "${KEY}"; }

images_old() {
    export KAGE_IMAGE=kage:2.2.1 KAGE_BROWSER_CHROMIUM_IMAGE=kage-browser-chromium:2.2.1 \
        KAGE_BROWSER_FIREFOX_IMAGE=kage-browser-firefox:2.2.1
}
images_new() {
    export KAGE_IMAGE=kage:dev KAGE_BROWSER_CHROMIUM_IMAGE=kage-browser-chromium:dev \
        KAGE_BROWSER_FIREFOX_IMAGE=kage-browser-firefox:dev
}
# The shipped policies of the tree that is checked out, at the world's pace.
policies_of_tree() {
    rm -f "${WALK}/policies/"*.yaml
    cp "${TREE}"/policies/*.yaml "${WALK}/policies/"
    sed --in-place 's/^  active_hours: prefer$/  active_hours: ignore/; s/^  pacing: human$/  pacing: fast/' "${WALK}/policies/domains.yaml"
    chmod -R a+rX "${WALK}/policies"
}
keep() { compose logs --no-color > "${OUT}/logs-$1.txt" 2>&1; }

cleanup() {
    if cd "${TREE}" 2> /dev/null; then
        keep at-end
        compose down --volumes --remove-orphans > /dev/null 2>&1
        cd /
    fi
    command docker volume rm --force "${COPY_P}" "${COPY_A}" > /dev/null 2>&1
    rm -rf "${WALK}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

# --- the document's blocks -------------------------------------------------

# type_line <line of a block>: as it stands, the placeholders filled in.
type_line() {
    local line="$1" status=0
    line="${line//<new tag>/v3.0.0}"
    line="${line//<older tag>/v2.2.1}"
    line="${line//<project>/kage}"
    case "${line}" in
    '' | '#'*) return 0 ;;
    'docker compose --file deploy/compose.yaml build' | 'docker compose --file deploy/compose.yaml build browser-firefox')
        skip "not typed (no network to build in; the finished images stand for it): ${line}"
        return 0
        ;;
    esac
    echo "  \$ ${line}"
    (eval "${line}") > "${WALK}/said" 2>&1 < /dev/null || status=$?
    chk "typed: ${line}" "exit 0" "exit ${status}: $(tail -n 3 "${WALK}/said")" "$([ "${status}" -eq 0 ] && echo yes)"
}
# type_block <number>
type_block() {
    local line
    while IFS= read -r line <&3; do type_line "${line}"; done 3< "${WALK}/blocks/$1"
}

# --- volumes ---------------------------------------------------------------

in_volume() {
    local volume="$1"
    shift
    command docker run --rm --network none --entrypoint find --volume "${volume}:/v:ro" "${PG_IMAGE}" /v "$@"
}
copy_volume() {
    command docker run --rm --network none --entrypoint sh --volume "$1:/from:ro" --volume "$2:/to" "${PG_IMAGE}" \
        -c 'find /to -mindepth 1 -delete && cp -a /from/. /to/'
}
created() { command docker volume inspect --format '{{.CreatedAt}}' "$1" 2> /dev/null; }
containers() { command docker ps --all --quiet --filter label=com.docker.compose.project=kage; }
image_of() { command docker inspect --format '{{.Image}}' "$(compose ps --all --quiet "$1" | head -n 1)"; }

# --- setting up: the document, a clone at v2.2.1 ---------------------------

for image in kage:2.2.1 kage-browser-chromium:2.2.1 kage-browser-firefox:2.2.1 kage:dev kage-browser-chromium:dev kage-browser-firefox:dev; do
    command docker image inspect "${image}" > /dev/null 2>&1 || { _bench "no image ${image}"; exit 3; }
done
rm -rf "${WALK}"
mkdir -p "${WALK}/blocks" "${WALK}/policies"
chmod a+rx "${WALK}"

awk -v dir="${WALK}/blocks" '
    /^## Upgrading Kage$/ { on = 1 }
    /^## Pace$/ { on = 0 }
    on && !inside && /^ *```bash$/ { inside = 1; n++; indent = index($0, "`") - 1; next }
    inside && /^ *```$/ { inside = 0; next }
    inside { print substr($0, indent + 1) > (dir "/" n) }
' "${DOC}"
markers=('git checkout <new tag>' 'build browser-firefox' 'pg_dump' 'up --detach --wait' '/readyz' 'COPY audit_events'
    'docker volume rm <project>_pgdata <project>_personas <project>_artifacts' 'pg_restore' 'job end-flows')
found="$(find "${WALK}/blocks" -type f | wc -l)"
matching=0
for i in "${!markers[@]}"; do
    if grep --quiet --fixed-strings -- "${markers[$i]}" "${WALK}/blocks/$((i + 1))" 2> /dev/null; then matching=$((matching + 1)); fi
done
must is "the page has the nine blocks this try knows, in this order" "9 blocks, 9 matching" "${found} blocks, ${matching} matching"
STOP="$(sed --quiet '/^## Stopping the server$/,/^## Upgrading Kage$/p' "${DOC}" | grep --only-matching 'docker compose --file deploy/compose.yaml stop kage' | head -n 1)"
must is "'Stopping the server' names the command that step 2 means" "docker compose --file deploy/compose.yaml stop kage" "${STOP}"

git clone --quiet "${QA_REPO}" "${TREE}" || { _bench "the repository could not be cloned"; exit 3; }
git -C "${TREE}" tag --force v3.0.0 "${NEW}" > /dev/null || { _bench "no commit ${NEW}"; exit 3; }
git -C "${TREE}" checkout --quiet v2.2.1 || { _bench "no tag v2.2.1"; exit 3; }
cd "${TREE}" || exit 3
scripts/dev-secrets.sh > /dev/null || { _bench "dev-secrets.sh of 2.2.1 failed"; exit 3; }
export KAGE_E2E_POLICIES="${WALK}/policies" KAGE_PERSONAS_WARMUP=false
# No key of the machine's own.
export KAGE_WEBSHARE_API_KEY=
export KAGE_ABUSEIPDB_KEY=
policies_of_tree
images_old

# --- the running 2.2.1: keys, a batch, stored pages ------------------------

echo "==> 2.2.1"
compose up --detach --wait > "${OUT}/up-2.2.1.log" 2>&1 || { tail -n 20 "${OUT}/up-2.2.1.log"; _bench "2.2.1 did not come up"; exit 3; }
must ready 300
PG_IMAGE="$(image_of postgres)"
OLD_KEY="$(cli key create --name operator --scope admin --scope fetch --scope jobs --requests-per-minute 6000 --max-concurrent 32 --json | jq --raw-output '.token // empty')"
must is "2.2.1 made a key" yes "$([ -n "${OLD_KEY}" ] && echo yes)"
KEY="${OLD_KEY}"

fetch "${SITE}/landing" 0
must is "2.2.1 reads a page at level 0" ok "$(value .outcome)"
for engine in chromium firefox; do
    fetch "${SITE}/landing?engine=${engine}" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"dom\",\"screenshot\"]"
    must is "2.2.1 reads a page at level 3 with ${engine}" ok "$(value .outcome)"
done
job "{\"type\":\"batch\",\"urls\":[\"${SITE}/landing?batch=1\",\"${SITE}/listing?page=2\",\"${SITE}/landing?batch=3\"],\"defaults\":{\"level\":3,\"include\":[\"dom\",\"screenshot\"]}}"
OLD_JOB="${JOB}"
must is "2.2.1 took a batch" yes "$([ -n "${OLD_JOB}" ] && echo yes)"
must job_end "${OLD_JOB}" 420
is "the batch of 2.2.1 succeeded" succeeded "$(value .state)"
call GET "/v1/jobs/${OLD_JOB}/items"
OLD_RESULT="$(value '.items[0].request_id // empty')"
call GET "/v1/results/${OLD_RESULT}"
OLD_PAGE="$(value '.artifacts.dom_html // empty')"
call GET "/v1/artifacts/${OLD_PAGE}"
must is "a stored page of the batch can be read" 200 "${STATUS}"
old_personas="$(cli persona list --json | jq --raw-output '.personas[].id' | sort)"
old_profiles="$(in_volume kage_personas -mindepth 1 | grep --count --fixed-strings -f <(printf '%s\n' "${old_personas}"))"
is "the old personas have files on the volume 'kage_personas'" yes "$([ "${old_profiles}" -ge 1 ] && echo yes)"
old_blobs="$(in_volume kage_artifacts -type f -not -path '/v/sidecar/*' | sort)"
is "the old pages are files on the volume 'kage_artifacts'" yes "$([ -n "${old_blobs}" ] && echo yes)"

echo "==> before step 2: the audit trail ('Upgrading from 2.x')"
type_block 6
is "audit.csv has a header and the events" "header with 'action', at least 1 event" \
    "header with '$(head -n 1 audit.csv | grep --only-matching action | head -n 1)', $([ "$(wc -l < audit.csv)" -ge 2 ] && echo 'at least 1 event' || echo 'no event')"

echo "==> step 1: check out and build, Kage goes on serving"
old_kage="$(image_of kage)"
type_block 1
is "the checkout is the new release" "${NEW}" "$(git rev-parse HEAD)"
images_new
type_block 2
is "the running kage still has the old image" "${old_kage}" "$(image_of kage)"
fetch "${SITE}/landing?meanwhile=1" 0
is "Kage goes on serving meanwhile" "200 ok" "${STATUS} $(value .outcome)"

echo "==> step 2: stop, back up"
type_line "${STOP}"
is "kage is stopped, with exit code 0" "exited 0" \
    "$(command docker inspect --format '{{.State.Status}} {{.State.ExitCode}}' "$(compose ps --all --quiet kage)")"
type_block 3
listed="$(compose exec -T postgres pg_restore --list < kage-before-upgrade.dump 2> /dev/null | grep --count 'TABLE DATA')"
chk "the backup is a dump that pg_restore reads" "tables with data" "${listed} 'TABLE DATA' entries" "$([ "${listed}" -ge 1 ] && echo yes)"
command docker volume create "${COPY_P}" > /dev/null
command docker volume create "${COPY_A}" > /dev/null
copy_volume kage_personas "${COPY_P}" && copy_volume kage_artifacts "${COPY_A}"
is "personas and artifacts were copied" 0 "$?"
names="$(command docker volume ls --quiet | grep '^kage_' | sort | tr '\n' ' ')"
for volume in kage_pgdata kage_personas kage_artifacts; do
    chk "the volume ${volume} is there under the page's name" "in docker volume ls" "${names}" \
        "$(command docker volume inspect "${volume}" > /dev/null 2>&1 && echo yes)"
done
declare -A old_stamp=()
for volume in ${names}; do old_stamp["${volume}"]="$(created "${volume}")"; done

echo "==> step 3: an empty database, start"
keep before-removal
policies_of_tree
type_block 7
is "no container of the old release is left after 'down'" 0 "$(containers | wc -l)"
is "the three volumes are gone" "" \
    "$(command docker volume ls --quiet | grep --line-regexp -e kage_pgdata -e kage_personas -e kage_artifacts | tr '\n' ' ')"
type_block 4
is "migrate applied the schema and exited 0" 0 \
    "$(command docker inspect --format '{{.State.ExitCode}}' "$(compose ps --all --quiet migrate | head -n 1)")"
type_block 5
is "readyz names no mismatched sidecar (the page's own curl)" "[]" "$(jq --compact-output .mismatched_sidecars < "${WALK}/said" 2> /dev/null)"
ready 300
is "the end is ready" "200 ready" \
    "$(curl --silent --max-time 10 --write-out ' %{http_code}' http://127.0.0.1:8080/readyz | awk '{print $NF}') $(curl --silent --max-time 10 http://127.0.0.1:8080/readyz | jq --raw-output .status)"

echo "==> nothing of the old one is in use"
old_images=''
for image in kage:2.2.1 kage-browser-chromium:2.2.1 kage-browser-firefox:2.2.1; do
    old_images+="$(command docker image inspect --format '{{.Id}}' "${image}")"$'\n'
done
still="$(for id in $(containers); do
    command docker inspect --format '{{.Name}} {{.Image}}' "${id}"
done | while read -r name image; do
    if grep --quiet --line-regexp "${image}" <<< "${old_images}"; then printf '%s ' "${name}"; fi
done)"
is "no container runs an image of 2.2.1" "" "${still}"
mounted="$(for id in $(containers); do
    command docker inspect --format '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}}{{println}}{{end}}{{end}}' "${id}"
done | grep '^kage_' | sort -u)"
reused=''
for volume in ${mounted}; do
    if [ -n "${old_stamp[${volume}]:-}" ] && [ "$(created "${volume}")" = "${old_stamp[${volume}]}" ]; then reused+="${volume} "; fi
done
chk "no volume of the old release is mounted by the new one" "none" "${reused:-none}" "$([ -z "${reused}" ] && echo yes)"
note "the volumes mounted now: $(tr '\n' ' ' <<< "${mounted}")"
note "files in kage_sidecar-files now: $(in_volume kage_sidecar-files -type f | wc -l)"
is "no file of an old persona is on the new personas volume" 0 \
    "$(in_volume kage_personas -mindepth 1 | grep --count --fixed-strings -f <(printf '%s\n' "${old_personas}"))"
is "no stored page of the old release is on the new artifacts volume" 0 \
    "$(comm -12 <(printf '%s\n' "${old_blobs}") <(in_volume kage_artifacts -type f -not -path '/v/sidecar/*' | sort) | grep --count .)"
new_personas="$(cli persona list --json | jq --raw-output '.personas[].id' | sort)"
is "every persona is a new one" "3 personas, 0 of the old" \
    "$(grep --count . <<< "${new_personas}") personas, $(comm -12 <(printf '%s\n' "${old_personas}") <(printf '%s\n' "${new_personas}") | grep --count .) of the old"
call GET /v1/admin/keys '' "${OLD_KEY}"
is "the old key is gone" 401 "${STATUS}"

echo "==> a new key, and work"
KEY="$(cli key create --name operator --scope admin --scope fetch --scope jobs --requests-per-minute 6000 --max-concurrent 32 --json | jq --raw-output '.token // empty')"
is "kage key create makes a new key" yes "$([ -n "${KEY}" ] && echo yes)"
call GET "/v1/jobs/${OLD_JOB}"
is "the old batch is gone" 404 "${STATUS}"
call GET "/v1/results/${OLD_RESULT}"
is "the old result is gone" 404 "${STATUS}"
call GET "/v1/artifacts/${OLD_PAGE}"
is "the old stored page is gone" 404 "${STATUS}"
fetch "${SITE}/landing?new=0" 0
is "3.0.0 reads a page at level 0" "200 ok" "${STATUS} $(value .outcome)"
for engine in chromium firefox; do
    fetch "${SITE}/landing?new=${engine}" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"dom\",\"screenshot\"]"
    is "3.0.0 reads a page at level 3 with ${engine}" "200 ok" "${STATUS} $(value .outcome)"
    shot="$(value '.artifacts.screenshot // empty')"
    call GET "/v1/artifacts/${shot}"
    is "its screenshot is stored and read back (${engine})" 200 "${STATUS}"
done

echo "==> going back: what the page says of the older migrate"
keep after-upgrade
git checkout --quiet v2.2.1
said="$(export KAGE_IMAGE=kage:2.2.1; compose run --rm --no-deps -T migrate 2>&1 < /dev/null)"
status=$?
git checkout --quiet v3.0.0
chk "2.2.1's migrate refuses the new database, with the page's words" \
    "not 0, 'migration 37 was previously applied but is missing in the resolved migrations'" \
    "exit ${status}: $(tail -n 2 <<< "${said}")" \
    "$([ "${status}" -ne 0 ] && grep --quiet 'migration 37 was previously applied but is missing in the resolved migrations' <<< "${said}" && echo yes)"

echo "==> 'end such flows' on 3.0.0, no server running"
type_line "${STOP}"
type_block 9

echo "==> going back to 2.2.1"
# "With the published images, set ... back before the first of these commands."
images_old
while IFS= read -r line <&4; do
    if [ "${line}" = 'docker compose --file deploy/compose.yaml up --detach --wait' ]; then
        # "put the copies back before the last command"
        copy_volume "${COPY_P}" kage_personas && copy_volume "${COPY_A}" kage_artifacts
        is "the copies of personas and artifacts were put back" 0 "$?"
    fi
    type_line "${line}"
    case "${line}" in
    'git checkout <older tag>') policies_of_tree ;;
    esac
done 4< "${WALK}/blocks/8"
ready 300
is "the older release runs again" "$(command docker image inspect --format '{{.Id}}' kage:2.2.1)" "$(image_of kage)"
KEY="${OLD_KEY}"
call GET /v1/admin/keys
is "an old key works again" 200 "${STATUS}"
call GET "/v1/jobs/${OLD_JOB}"
is "the old batch is there again" "200 succeeded" "${STATUS} $(value .state)"
call GET "/v1/results/${OLD_RESULT}"
is "the old result is there again" "200 ok" "${STATUS} $(value .outcome)"
call GET "/v1/artifacts/${OLD_PAGE}"
is "the old stored page is there again" 200 "${STATUS}"
is "the old personas are there again" "${old_personas}" "$(cli persona list --json | jq --raw-output '.personas[].id' | sort)"
fetch "${SITE}/landing?back=1" 3
is "and it reads a page in a browser again" "200 ok" "${STATUS} $(value .outcome)"
finish
