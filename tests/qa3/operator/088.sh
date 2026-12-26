#!/usr/bin/env bash
# try: KAGE_SIDECAR_MAX_CONTEXTS lowered in deploy/.env, as .env.example offers it: three personas read one page each, one after another
# limit: 25m
#
# The variable reaches the sidecars alone; Kage books with
# scheduler.max_contexts_per_engine (3). World a sets the variable only, as an
# operator would. World b, the control, sets both, as fetching.md ("Browsers
# stay open") asks. All personas are of one engine, so that they share the
# sidecar's places; each has a session, so that no other persona steps in.
set -uo pipefail
source "${QA3}/lib.sh"

NO=0
# chk <what> <must> <got> <yes when it holds>
chk() {
    NO=$((NO + 1))
    if [ "$4" = yes ]; then pass "${NO} $1 | must: $2 | got: $3"; else fail "${NO} $1 | must: $2 | got: $3"; fi
}
MIX='KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=100}]'

# walk <world>: three sessions, one level 2 page each, then a batch.
walk() {
    local n got begun
    page '{"path":"*","body":"<h1>Page</h1><p>A page with a few words to read, and some more.</p>"}' || exit 3
    must ready 240 3
    note "$1: the sidecar's places: $(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container browser-firefox)" | grep '^SIDECAR_MAX_CONTEXTS='), Kage's: $(cli config check 2> /dev/null | jq '.config.scheduler.max_contexts_per_engine')"
    for n in 1 2 3; do
        call POST /v1/sessions "{\"id\":\"s${n}\"}"
        [ "${STATUS}" = 201 ] || { _bench "no session s${n}: HTTP ${STATUS}"; exit 3; }
    done
    for n in 1 2 3; do
        begun="${SECONDS}"
        CALL_LIMIT=150 fetch "http://page-a.test:8091/$1/${n}" 2 "\"session_id\":\"s${n}\""
        got="HTTP ${STATUS} $(value '[.outcome, .reason, .code] | map(select(. != null)) | join(" ")') after $((SECONDS - begun)) s"
        chk "$1: persona ${n} of 3 reads a page" "200 ok, as with the shipped number" "${got}" \
            "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && echo yes)"
    done
    begun="${SECONDS}"
    job "{\"type\":\"batch\",\"urls\":[\"http://page-b.test:8091/$1/1\",\"http://page-c.test:8091/$1/2\",\"http://page-d.test:8091/$1/3\"],\"defaults\":{\"level\":2}}"
    [ -n "${JOB}" ] || { _bench "no job: HTTP ${STATUS}"; exit 3; }
    job_end "${JOB}" 240
    chk "$1: a batch of three pages" "succeeded, 3 of 3, within 240 s" \
        "$(value '"\(.state) \(.items.succeeded) of \(.items.total)"') after $((SECONDS - begun)) s" \
        "$([ "$(value .state)" = succeeded ] && [ "$(value .items.succeeded)" = 3 ] && echo yes)"
    note "$1: attempts by reason: $(sql "SELECT string_agg(r, ', ') FROM (SELECT coalesce(reason, outcome) || ' ' || count(*) AS r FROM attempts GROUP BY coalesce(reason, outcome)) t")"
}

echo "==> a: the variable alone, as deploy/.env.example offers it"
up KAGE_SIDECAR_MAX_CONTEXTS=1 "${MIX}" || exit 3
walk a
stack down "${WORLD}" > /dev/null 2>&1

echo "==> b: Kage's own number with it"
WORLD=b
up KAGE_SIDECAR_MAX_CONTEXTS=1 KAGE__SCHEDULER__MAX_CONTEXTS_PER_ENGINE=1 "${MIX}" || exit 3
walk b
finish
