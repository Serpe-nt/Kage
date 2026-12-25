#!/usr/bin/env bash
# try: a flow with six captures on a key of 10 pages a day: what is left at once, after a restart, after 150 quiet seconds
# limit: 25m
#
# One key for each moment, so that none of them is asked before its own. What
# is left is counted by plain fetches of that key until one is refused. The
# numbers in the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

# The count is that of one UTC day.
to_midnight() { echo $((86400 - $(date -u +%s) % 86400)); }
if [ "$(to_midnight)" -lt 720 ]; then
    note "waiting for the UTC day to turn"
    sleep $(($(to_midnight) + 5))
fi

up || exit 3

declare -A TOKEN ID LEFT
# make_key <name>: a key of 10 pages a day. Its token is never printed.
make_key() {
    local made
    made="$(cli key create --name "try-$1" --scope fetch --scope jobs --daily-page-budget 10 --requests-per-minute 6000 --json)"
    TOKEN[$1]="$(jq --raw-output '.token // empty' <<< "${made}")"
    ID[$1]="$(jq --raw-output '.id // empty' <<< "${made}")"
    [ -n "${TOKEN[$1]}" ] && [ -n "${ID[$1]}" ] || { fail "a key of 10 pages a day is made ($1)"; finish; }
    note "key $1: ${ID[$1]}"
}
# use <name>: the helpers speak with this key from here on.
use() { printf '%s\n' "${TOKEN[$1]}" > "$(run_dir)/client.token"; }
# counted <name>: its stored requests whose result is not from the cache (spec, "counts requests").
counted() { sql "SELECT count(*) FROM requests r WHERE r.api_key_id = '${ID[$1]}' AND NOT EXISTS (SELECT 1 FROM results s WHERE s.request_id = r.id AND s.cached)"; }
rows() {
    note "requests of key $1 (id | url | level | created_at | spec has flow | step's action | outcome):"
    sql "SELECT id, url, level, created_at, spec ? 'flow', spec->>'action', outcome FROM requests WHERE api_key_id = '${ID[$1]}' ORDER BY created_at, id" | sed 's/^/     /'
}

page '{"path":"/captured","body":"<h1>Captured</h1><p>A page with some words to read, and a few more after them, so that there is something to keep.</p>"}'
capture='{"action":"extract"},{"action":"screenshot"}'
FLOW="{\"type\":\"flow\",\"level\":2,\"max_retries\":0,\"timeout_ms\":180000,\"actions\":[{\"action\":\"goto\",\"url\":\"${PAGES}/captured\"},${capture},${capture},${capture}]}"

run_flow() {
    use "$1"
    job "${FLOW}"
    must expect 201 "2. the flow of key $1 is taken"
    job_end "${JOB}" 240
    must check "2. the flow of key $1 succeeded with all its steps" '.state == "succeeded" and .items.succeeded == 8'
    note "captures stored for key $1: $(sql "SELECT count(*) FROM requests WHERE api_key_id = '${ID[$1]}' AND spec ? 'action'")"
}

# spend <name>: plain fetches of the key, not from the cache, until one is
# refused. LEFT[name] is how many passed.
spend() {
    local name="$1" n before until_day wait_s
    use "${name}"
    LEFT[$name]=0
    for n in $(seq 1 12); do
        fetch "${SITE}/landing?probe=${name}-${n}" 0 '"max_retries":0'
        note "key ${name}, fetch ${n}: HTTP ${STATUS} $(value '.code // .outcome') cached=$(value '.cached // false')"
        [ "${STATUS}" = 200 ] || break
        LEFT[$name]=$((LEFT[$name] + 1))
    done
    until_day="$(to_midnight)"
    wait_s="$(sed --quiet 's/^[Rr]etry-[Aa]fter: *//p' <<< "${HEADERS}" | head -n 1)"
    note "key ${name}: ${LEFT[$name]} pages were left; refused with limit=$(value .limit), Retry-After ${wait_s:-none}, ${until_day} s to midnight UTC"
    problem 429 budget_exhausted "1. key ${name}: the fetch past its day is 429 budget_exhausted"
    equal "1. key ${name}: Retry-After is the time to midnight UTC (within 60 s)" \
        "$([ -n "${wait_s}" ] && [ $((wait_s - until_day)) -ge -60 ] && [ $((wait_s - until_day)) -le 60 ] && echo yes)" yes
    before="$(counted "${name}")"
    equal "6. key ${name}: when it is refused, 10 of its stored requests count against its day" "${before}" 10
    fetch "${SITE}/landing?probe=${name}-again" 0 '"max_retries":0'
    problem 429 budget_exhausted "5. key ${name}: a second fetch is refused as well"
    equal "5. key ${name}: a refused fetch leaves no counted request" "$(counted "${name}")" "${before}"
    rows "${name}"
}

make_key control
make_key quiet
make_key once
make_key restart

echo "==> the flow of the key that is then left alone for 150 s"
run_flow quiet
quiet_from="${SECONDS}"

echo "==> a key without a flow: the way of counting"
spend control
equal "1. a key of 10 with no flow gets 10 plain fetches" "${LEFT[control]}" 10

echo "==> counted at once after its flow"
run_flow once
spend once

echo "==> the flow of the key that is counted after a restart"
run_flow restart

echo "==> counted after 150 s without a call of the key"
while [ $((SECONDS - quiet_from)) -lt 150 ]; do sleep 1; done
note "key quiet: no call for $((SECONDS - quiet_from)) s"
spend quiet

echo "==> counted after a restart of the server"
recreate kage > /dev/null 2>&1
must ready 180
spend restart

echo "==> the three numbers"
note "pages left of 10 after one flow with six captures: at once ${LEFT[once]}, after a restart ${LEFT[restart]}, after 150 quiet seconds ${LEFT[quiet]}"
note "so the flow cost: at once $((10 - LEFT[once])), after a restart $((10 - LEFT[restart])), after the quiet $((10 - LEFT[quiet]))"
equal "3. after a restart as many are left as right after the flow" "${LEFT[restart]}" "${LEFT[once]}"
equal "4. after 150 quiet seconds as many are left as right after the flow" "${LEFT[quiet]}" "${LEFT[once]}"
equal "7. the number does not depend on when it is asked" "${LEFT[once]} ${LEFT[restart]} ${LEFT[quiet]}" "${LEFT[once]} ${LEFT[once]} ${LEFT[once]}"
finish
