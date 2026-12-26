#!/usr/bin/env bash
# try: a small artifacts volume is full and then has room again: what callers, jobs, the cache and the log say
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
MP=''
# Removed only once MP is known to be the small tmpfs.
end() { if [ -n "${MP}" ]; then sudo rm -f "${MP}/qa3-filler" "${MP}/qa3-probe"; fi; rm -rf "${W}"; }
trap end EXIT

# chk <no> <what> <must> <got>
chk() {
    if [ "$3" = "$4" ]; then pass "$1 $2 | must: $3 | got: $4"; else fail "$1 $2 | must: $3 | got: $4"; fi
}

cat > "${OUT}/small-artifacts.yaml" << 'EOF'
volumes:
  artifacts:
    driver: local
    driver_opts:
      type: tmpfs
      device: tmpfs
      o: size=8m,uid=65532,gid=65532,mode=0750
EOF
# The sweep every 5 s instead of every hour: the last part waits for it.
up KAGE__ARTIFACTS__SWEEP_INTERVAL=5s "--overlay=${OUT}/small-artifacts.yaml" || exit 3

mount="$(docker volume inspect "qa-${WORLD}_artifacts" --format '{{.Mountpoint}}')"
side="$(docker volume inspect "qa-${WORLD}_sidecar-files" --format '{{.Mountpoint}}')"
kind="$(sudo findmnt --noheadings --output FSTYPE --mountpoint "${mount}")"
size="$(sudo df --block-size=1 --output=size "${mount}" | tail -n 1 | tr -d ' ')"
# Never fill anything but the small volume.
if [ "${kind}" != tmpfs ] || [ "${size:-999999999}" -gt 16777216 ]; then
    _bench "the artifacts volume is not the small one (${kind:-no mount}, ${size:-?} bytes)"
    exit 3
fi
MP="${mount}"

made() { page "{\"path\":\"$1\",\"body\":\"<html><head><title>Page</title></head><body><h1>$2</h1><p>A page with a few words to read, and then a few more of them.</p></body></html>\"}" || exit 3; }
left_of_sidecars() { sudo find "${side}" -type f | wc -l | tr -d ' '; }
shape() { value '"outcome=\(.outcome) artifacts=\(.artifacts // {} | keys | join(",")) missing=\([.missing[]? | "\(.what):\(.reason)"] | join(",")) raw=\(.raw_body != null) dom=\(.dom_html != null) cached=\(.cached)"'; }
# unsaid <parts inline or stored...>: what was asked for, is not there and is
# not named in `missing`. Of the last answer.
unsaid() {
    jq --raw-output --arg want "$*" '. as $r | [($want | split(" "))[]
        | . as $k
        | select(($r.artifacts[$k] // null) == null and ($r[$k] // null) == null
                 and ([$r.missing[]?.what] | index($k) | not))] | join(",")' <<< "${BODY}"
}
# art <id>: the status and the length of the artifact's bytes; they are in ${W}/art.
art() {
    local status
    rm -f "${W}/art"
    status="$(curl --silent --max-time 30 --output "${W}/art" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1")"
    echo "${status} $(stat --format=%s "${W}/art" 2> /dev/null || echo 0)"
}
# named_and_not_served: of the last answer's artifacts, those that do not come.
named_and_not_served() {
    local id got bad=''
    for id in $(value '.artifacts // {} | .[]'); do
        got="$(art "${id}")"
        if [ "${got%% *}" != 200 ] || [ "${got##* }" -eq 0 ]; then bad+="${id}(${got}) "; fi
    done
    echo "${bad}"
}
BROWSER='"include":["dom","screenshot"],"max_retries":0'

# --- with room --------------------------------------------------------------

made /before marker-before
fetch "http://page-a.test:8091/before" 2 "${BROWSER}"
chk 1 "with room: a fetch at level 2 is answered" 200 "${STATUS}"
chk 2 "with room: dom_html and screenshot are stored" "dom_html,screenshot" "$(value '.artifacts // {} | keys | join(",")')"
chk 3 "with room: every artifact named is served" "" "$(named_and_not_served)"
old_shot="$(value '.artifacts.screenshot // "none"')"
chk 4 "with room: the sidecars' volume holds no file afterwards" 0 "$(left_of_sidecars)"

made /cache-before marker-cache-before
cache_before='{"url":"http://page-b.test:8091/cache-before","level":0,"include":["raw"],"cache_ttl_s":600}'
call POST /v1/fetch "${cache_before}"
call POST /v1/fetch "${cache_before}"
chk 5 "with room: a second fetch with cache_ttl_s comes from the cache with its body" "cached=true raw=true" \
    "$(value '"cached=\(.cached) raw=\(.raw_body != null)"')"

# --- full -------------------------------------------------------------------

sudo dd if=/dev/zero of="${MP}/qa3-filler" bs=4096 count=4096 2> /dev/null || true
if sudo sh -c "head -c 1 /dev/zero > '${MP}/qa3-probe'" 2> /dev/null; then
    not_met "the volume did not fill"
    finish
fi
sudo rm -f "${MP}/qa3-probe"
note "the volume is full: $(sudo df --block-size=1 --output=used,avail "${MP}" | tail -n 1)"

got="$(art "${old_shot}")"
chk 6 "full: an artifact stored before is still served" 200 "${got%% *}"

made /full marker-full
fetch "http://page-c.test:8091/full" 2 "${BROWSER}"
full_status="${STATUS}"
full_id="$(value '.id // .request_id // "none"')"
note "full, level 2: HTTP ${STATUS} $(shape)"
if [ "${STATUS}" = 200 ]; then
    chk 7 "full: the caller has an answer" answer answer
    chk 8 "full: what was asked for is there or named in missing (the answer of the fetch)" "" "$(unsaid dom_html screenshot)"
    chk 9 "full: every artifact the answer names is served" "" "$(named_and_not_served)"
    line="$(klog kage | grep -F 'a body could not be stored' | grep -F "${full_id}" | head -n 2)"
    chk 10 "full: the log says why, under the request's id" said "$([ -n "${line}" ] && echo said || echo "no line for ${full_id}")"
    note "$(head -c 900 <<< "${line}")"
    call GET "/v1/results/${full_id}"
    note "full, the stored result: HTTP ${STATUS} $(shape)"
    chk 11 "full: what was asked for is there or named in missing (GET /v1/results)" "200 " "${STATUS} $(unsaid dom_html screenshot)"
else
    chk 7 "full: the caller has an answer (a result, or 500 internal)" "500 internal" "${full_status} $(value '.code // "-"')"
    skip "8 to 11: the fetch was answered with a problem"
fi

# The cache: filled while the volume is full.
made /cache-full marker-cache-full
cache_full='{"url":"http://page-d.test:8091/cache-full","level":0,"include":["raw"],"cache_ttl_s":600}'
call POST /v1/fetch "${cache_full}"
note "full, first fetch with cache_ttl_s: HTTP ${STATUS} $(shape)"
call POST /v1/fetch "${cache_full}"
note "full, second: HTTP ${STATUS} $(shape); the site was asked $(asked /cache-full) times"
chk 12 "full: nobody gets cached: true without the body asked for (docs/runbooks/api.md)" fine \
    "$(value 'if .cached == true and .raw_body == null then "cached without raw_body" else "fine" end')"

# A job.
made /job-full-1 marker-job-one
made /job-full-2 marker-job-two
job '{"type":"batch","urls":["http://page-e.test:8091/job-full-1","http://page-f.test:8091/job-full-2"],"defaults":{"level":0,"include":["raw"]}}'
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 240
    note "full, the job: $(value '"state=\(.state) items=\(.items | tojson) error=\(.error)"')"
    call GET "/v1/jobs/${JOB}/items"
    note "full, its items: $(value '[.items[] | "\(.state) outcome=\(.outcome) error=\(.error) artifacts=\(.result.artifacts // {} | keys | join(",")) missing=\([.result.missing[]?.what] | join(","))"] | join("; ")')"
    chk 13 "full: no item that succeeded lacks the body without missing saying so (GET items)" 0 \
        "$(value '[.items[] | select(.state == "succeeded") | select((.result.artifacts.raw_body // null) == null and ([.result.missing[]?.what] | index("raw_body") | not))] | length')"
    first="$(value '[.items[] | select(.state == "succeeded") | .request_id][0] // empty')"
    if [ -n "${first}" ]; then
        call GET "/v1/results/${first}"
        chk 14 "full: the job's page can be read, or its result says it is missing" "200 " "${STATUS} $(unsaid raw_body)"
    else
        skip "14: no item succeeded"
    fi
else
    fail "13 full: a job is taken | must: 202 with an id | got: HTTP ${STATUS} ${BODY}"
fi

call GET /healthz '' ''
chk 15 "full: the server is up (/healthz)" 200 "${STATUS}"
call GET /readyz '' ''
note "full, /readyz: HTTP ${STATUS} ${BODY}"

# --- room again -------------------------------------------------------------

sudo rm -f "${MP}/qa3-filler"

made /after marker-after
fetch "http://page-a.test:8091/after" 2 "${BROWSER}"
chk 16 "room again: a fetch stores what was asked for, without a restart" "200 dom_html,screenshot" \
    "${STATUS} $(value '.artifacts // {} | keys | join(",")')"
chk 17 "room again: every artifact named is served" "" "$(named_and_not_served)"

made /job-after marker-job-after
job '{"type":"batch","urls":["http://page-e.test:8091/job-after"],"defaults":{"level":0,"include":["raw"]}}'
if [ -n "${JOB}" ]; then
    job_end "${JOB}" 240
    call GET "/v1/jobs/${JOB}/items"
    chk 18 "room again: a job's page is stored" "succeeded raw_body" \
        "$(value '.items[0] | "\(.state) \(.result.artifacts // {} | keys | join(","))"')"
else
    fail "18 room again: a job is taken | must: 202 with an id | got: HTTP ${STATUS} ${BODY}"
fi

call POST /v1/fetch "${cache_full}"
note "room again, the address whose cache entry was filled while full: HTTP ${STATUS} $(shape); the site was asked $(asked /cache-full) times"
chk 19 "room again: that fetch gives the body asked for" "200 raw=true" "${STATUS} raw=$(value '.raw_body != null')"

chk 20 "kage was not started again" 0 "$(restarts kage)"
chk 21 "no half-written file is left on the artifacts volume" 0 "$(sudo find "${MP}" -type f -name '*.tmp' | wc -l | tr -d ' ')"
left="$(left_of_sidecars)"
chk 22 "the sidecars' volume holds no file (compose.yaml: kage takes each into its store and removes it)" 0 "${left}"
if [ "${left}" != 0 ]; then note "left there, bytes and age in s: $(sudo find "${side}" -type f -printf '%s ' -exec sh -c 'echo $(($(date +%s) - $(stat -c %Y "$1")))' _ {} \; | head -n 5 | tr '\n' ';')"; fi

# --- making room by the purge ----------------------------------------------

# Blobs on the volume that no row names any more.
orphans() {
    local known count=0 file hash
    known="$(sql 'SELECT DISTINCT content_hash FROM artifacts')"
    while read -r file; do
        [ -n "${file}" ] || continue
        hash="$(basename "${file}" .gz)"
        grep --quiet --fixed-strings "${hash}" <<< "${known}" || count=$((count + 1))
    done <<< "$(sudo find "${MP}" -type f -regextype posix-extended -regex '.*/[0-9a-f]{64}(\.gz)?')"
    echo "${count}"
}
key="$(sql 'SELECT api_key_id FROM requests WHERE api_key_id IS NOT NULL ORDER BY created_at DESC LIMIT 1')"
note "before the purge: $(orphans) files without a row"
call POST /v1/admin/purge "{\"key_id\":\"${key}\"}" "$(admin)"
chk 23 "the purge is done" 200 "${STATUS}"
note "purged: ${BODY}; files without a row now: $(orphans)"
# Four sweeps and more.
sleep 25
chk 24 "after the purge the files go with the next sweep (docs/runbooks/api.md, Retention and the purge)" 0 "$(orphans)"
# The same files, made two hours old.
sudo find "${MP}" -type f -exec touch -d '2 hours ago' {} +
sleep 15
note "the same files, their time set two hours back: $(orphans) without a row are left"

finish
