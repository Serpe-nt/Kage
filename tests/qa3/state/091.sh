#!/usr/bin/env bash
# try: the server is killed, stopped, made anew or replaced while its browsers are open: does the batch end whole?
# limit: 50m
#
# Four rounds, each in a world of its own, each a batch of 12 pages at level 2.
#   1  kill -9, the same container started again
#   2  an orderly stop and a start
#   3  kill -9, the container made anew, with another address behind its name
#   4  kill -9, a second server at another address once the sidecars have
#      closed the idle browsers
# The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

# await <seconds> <command ...>: true once the command succeeds.
await() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}

# What a sidecar counts of itself (its own secret stays inside its container).
metrics_of() {
    dc exec -T "$1" node --input-type=module -e "const { METRICS_PATH, TOKEN_HEADER } = await import('@kage/contract'); const { loadConfig } = await import('./dist/config.js'); const c = loadConfig(process.env); const r = await fetch('http://127.0.0.1:' + c.port + METRICS_PATH, { headers: { [TOKEN_HEADER]: c.token } }); process.stdout.write(await r.text());" 2> /dev/null
}
contexts_lines() {
    local engine
    for engine in chromium firefox; do
        metrics_of "browser-${engine}" | grep -E '^sidecar_context(s_open|_opens_total|_closes_total)'
    done
}
open_contexts() { contexts_lines | awk '/^sidecar_contexts_open/ { n += $NF } END { print n + 0 }'; }
refused_opens() { contexts_lines | awk '/^sidecar_context_opens_total.*result="refused"/ { n += $NF } END { print n + 0 }'; }

# The pages of the batch as host and path: what the sites were asked, and what ended well.
keys() { pages_seen | jq --raw-output '.[] | .host + .url' | grep -E '/p[12]$'; }
asked_pages() { keys | sort -u; }
done_pages() {
    sql "SELECT r.url FROM job_items i JOIN requests r ON r.id = i.request_id WHERE i.job_id = '${J}' AND i.state = 'succeeded'" \
        | sed -e 's~^http://~~' -e 's~:8091~~' | sort
}
not_done() { comm -23 <(asked_pages) <(done_pages); }
done_count() { sql "SELECT count(*) FROM job_items WHERE job_id = '${J}' AND state = 'succeeded'"; }
# The moment to take the server away: three browsers, two pages ended, two on the way.
ripe() { [ "$(done_count)" -ge 2 ] && [ "$(open_contexts)" -ge 3 ] && [ "$(not_done | grep -c .)" -ge 2 ]; }

batch() {
    local urls="" site path
    for site in a b c d e f; do
        for path in p1 p2; do urls="${urls:+${urls},}\"http://page-${site}.test:8091/${path}\""; done
    done
    echo "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2}}"
}

# begin <world> <title> [arguments of up]: a world with a batch at work, ripe.
# False when the moment did not come.
begin() {
    WORLD="$1" SERVER=1
    echo
    echo "==> $2"
    shift 2
    up KAGE__JOBS__LEASE=1m "$@" || exit 3
    if [ -z "$(contexts_lines)" ]; then
        dc exec -T browser-chromium node --input-type=module -e "await import('@kage/contract'); await import('./dist/config.js');" 2>&1 | tail -n 5
        echo "BROKEN what the sidecars count cannot be read" >&2
        exit 3
    fi
    local path
    for path in p1 p2; do
        page "{\"path\":\"/${path}\",\"body\":\"<h1>Page ${path}</h1><p>A page with some words to read, and a few more.</p>\",\"delay_ms\":8000}"
    done
    for path in after-chromium after-firefox; do
        page "{\"path\":\"/${path}\",\"body\":\"<h1>After</h1><p>A page read right after the start, with a few words.</p>\"}"
    done
    job "$(batch)"
    must expect 201 "the batch is taken (${WORLD})"
    J="${JOB}"
    if await 150 ripe; then
        note "ripe: $(done_count) pages ended, $(open_contexts) browsers open, on the way: $(echo $(not_done))"
    elif [ "$(open_contexts)" -ge 1 ] && [ "$(not_done | grep -c .)" -ge 1 ]; then
        note "not quite ripe after 150 s: $(done_count) ended, $(open_contexts) browsers open, on the way: $(echo $(not_done))"
    else
        not_met "${WORLD}: a browser is open and a page is on the way when the server goes ($(open_contexts) open)"
        return 1
    fi
    REFUSED_BEFORE="$(refused_opens)"
    note "the sidecars before: $(contexts_lines | tr '\n' ' ')"
}

# What stood when the server was gone: what the sites saw, what had ended.
taken_away() {
    UNDER_WAY="$(not_done)"
    note "at $(sql "SELECT to_char(now(), 'HH24:MI:SS')"): $(done_count) items ended; asked and not ended: $(echo ${UNDER_WAY})"
    note "items: $(sql "SELECT state, count(*) FROM job_items WHERE job_id = '${J}' GROUP BY state ORDER BY state" | tr '\n' ' ')"
    note "browsers open now: $(open_contexts)"
}

ready_now() { [ "$(curl --silent --output /dev/null --max-time 3 --write-out '%{http_code}' "$(base)/readyz")" = 200 ]; }

# The same address, two fetches at once, before the job's lease has run out.
fetches_at_once() { # <number>
    local engine
    for engine in chromium firefox; do
        CALL_LIMIT=150 fetch "${PAGES}/after-${engine}" 2 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":40000"
        note "fetch with ${engine}: HTTP ${STATUS}, ${TOOK} s: $(value '{outcome, reason, attempts: [.attempts[]? | {outcome, reason}]}' | tr -d '\n ')"
        check "$1. a fetch with ${engine} right after the start is read at its first attempt" '.outcome == "ok" and (.attempts | length) == 1'
    done
}

# Every item, its attempts and times, and what the sites were asked.
show() {
    echo "     seq|url|state|outcome|claims|waits|reason|error|begun|ended|attempts"
    sql "SELECT i.seq, coalesce(r.url, i.input::text), i.state, i.outcome, i.claims, i.waits_for, s.reason, i.error,
            to_char(i.started_at, 'HH24:MI:SS'), to_char(i.finished_at, 'HH24:MI:SS'),
            (SELECT string_agg(a.n || ':' || a.outcome || coalesce('/' || a.reason, '') || ' ' || to_char(a.started_at, 'HH24:MI:SS') || '-' || to_char(a.finished_at, 'HH24:MI:SS'), ', ' ORDER BY a.n)
               FROM attempts a WHERE a.request_id = i.request_id)
        FROM job_items i LEFT JOIN requests r ON r.id = i.request_id LEFT JOIN results s ON s.request_id = i.request_id
        WHERE i.job_id = '${J}' ORDER BY i.seq" | sed 's/^/     /'
    note "the sites were asked (time, page): $(pages_seen | jq --raw-output '.[] | select(.url | test("^/p[12]$")) | "\(.at[11:19]) \(.host)\(.url);"' | tr '\n' ' ')"
    note "the sidecars now: $(contexts_lines | tr '\n' ' ')"
}

whole() { # <number>: the batch ends with all 12 succeeded.
    job_end "${J}" 420
    call GET "/v1/jobs/${J}"
    check "$1. the job succeeded with all 12 items" '.state == "succeeded" and .items.succeeded == 12'
}
no_conflict() { # <number>
    equal "$1. no attempt ended context_conflict" "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J}' AND a.reason = 'context_conflict'")" 0
    equal "$1. no sidecar refused an open" "$(($(refused_opens) - REFUSED_BEFORE))" 0
}
one_ok_each() { # <number>
    equal "$1. each item has one attempt, and it is ok" "$(sql "SELECT count(*) FROM job_items i WHERE i.job_id = '${J}'
        AND (SELECT count(*) FROM attempts a WHERE a.request_id = i.request_id) = 1
        AND (SELECT count(*) FROM attempts a WHERE a.request_id = i.request_id AND a.outcome = 'ok') = 1")" 12
}
asks() { # <number>: only what was on the way is asked twice, nothing three times.
    local counts twice
    counts="$(keys | sort | uniq -c)"
    twice="$(awk '$1 > 1 { print $2 }' <<< "${counts}")"
    note "pages asked more than once: $(echo ${twice})"
    equal "$1. all 12 pages were asked" "$(grep -c . <<< "${counts}")" 12
    equal "$1. only pages on the way when the server went were asked again" "$(echo $(comm -23 <(printf '%s\n' "${twice}" | sort) <(printf '%s\n' "${UNDER_WAY}" | sort)))" ""
    equal "$1. no page was asked three times" "$(awk '$1 > 2' <<< "${counts}" | grep -c .)" 0
}
first_done_after() { # <moment of the database>: seconds to the first item ended after it
    sql "SELECT coalesce(round(extract(epoch FROM min(finished_at) - '$1'::timestamptz))::text, 'none') FROM job_items WHERE job_id = '${J}' AND finished_at > '$1'"
}
what_kage_said() { # [service]
    note "warnings and errors of ${1:-kage}, and the forwarder's refusals:"
    klog "${1:-kage}" | grep -E 'WARN|ERROR|"level":"(warn|error)"|forwarder refused' | tail -n 25 | cut -c 1-400 | sed 's/^/     | /'
}
end_world() {
    what_kage_said "${1:-kage}"
    stack down "${WORLD}" > /dev/null 2>&1 || note "the world ${WORLD} was not removed"
}

# --- 1: killed, started again ----------------------------------------------
if begin r1 "round 1: kill -9, the same container started again"; then
    svc kill kage > /dev/null 2>&1
    must equal "r1: the server was killed" "$(exit_code kage)" 137
    taken_away
    T="$(sql "SELECT now()")"
    svc start kage > /dev/null 2>&1
    if await 90 ready_now; then pass "1. the server started again is ready"; else fail "1. the server started again is ready" "$(klog kage | tail -n 10)"; fi
    equal "1. and was never refused for another server" "$(klog kage | grep -c 'another kage server is running')" 0
    fetches_at_once 4
    whole 2
    show
    asks 3
    no_conflict 4
    one_ok_each 5
    first="$(first_done_after "${T}")"
    note "the first item ended ${first} s after the start"
    equal "6. within the lease (60 s) and 60 s more" "$([ "${first}" != none ] && [ "${first}" -le 120 ] && echo yes || echo "${first}")" yes
fi
end_world

# --- 2: stopped in order, started again ------------------------------------
if begin r2 "round 2: docker stop, then start"; then
    begun="${SECONDS}"
    svc stop kage > /dev/null 2>&1
    note "the stop took $((SECONDS - begun)) s"
    equal "7. the server ended with code 0" "$(exit_code kage)" 0
    taken_away
    equal "7. every page that was on the way was finished and stored" "$(echo ${UNDER_WAY})" ""
    equal "7. and no item has a second attempt or one that is not ok" "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J}' AND (a.n > 1 OR a.outcome <> 'ok')")" 0
    note "the server said: $(klog kage | grep -E 'the server stops|cut' | cut -c 1-300 | tr '\n' ' ')"
    equal "9. the stop left no browser open" "$(open_contexts)" 0
    note "the job: $(sql "SELECT state, worker IS NOT NULL, lease_until, lost_leases FROM jobs WHERE id = '${J}'")"
    T="$(sql "SELECT now()")"
    svc start kage > /dev/null 2>&1
    if await 90 ready_now; then pass "8. the server started again is ready"; else fail "8. the server started again is ready" "$(klog kage | tail -n 10)"; fi
    whole 8
    show
    note "the first item ended $(first_done_after "${T}") s after the start"
    equal "8. each of the 12 pages was asked once" "$(keys | sort | uniq -c | awk '$1 == 1' | grep -c .)" 12
    no_conflict 9
    equal "9. no attempt ended context_busy" "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J}' AND a.reason = 'context_busy'")" 0
    one_ok_each 8
fi
end_world

# --- 3: killed, made anew at another address -------------------------------
if begin r3 "round 3: kill -9, the container made anew"; then
    network="qa-${WORLD}_browsers"
    address() { docker inspect --format "{{with index .NetworkSettings.Networks \"${network}\"}}{{.IPAddress}}{{end}}" "$(_container kage)"; }
    old="$(address)"
    svc kill kage > /dev/null 2>&1
    must equal "r3: the server was killed" "$(exit_code kage)" 137
    taken_away
    keep_logs
    svc rm --force kage > /dev/null 2>&1
    # Something else takes a place on the network, so that the new server cannot have the old one's.
    docker run --detach --label qa3 --name "qa3-${WORLD}-squat" --network "${network}" --read-only --cap-drop ALL \
        --memory 128m --entrypoint node kage-browser-chromium:dev -e 'setInterval(() => {}, 60000)' > /dev/null \
        || _bench "the placeholder did not start"
    T="$(sql "SELECT now()")"
    dc up --detach --no-deps --wait --wait-timeout 200 kage > /dev/null 2>&1 || note "compose up of kage did not end well"
    new="$(address)"
    note "the server's address beside the sidecars: ${old:-unknown} before, ${new:-unknown} now"
    if [ -z "${old}" ] || [ -z "${new}" ] || [ "${old}" = "${new}" ]; then
        not_met "r3: the new container has another address"
    fi
    if await 90 ready_now; then pass "10. the new container is ready"; else fail "10. the new container is ready" "$(klog kage | tail -n 10)"; fi
    fetches_at_once 10
    whole 10
    show
    asks 10
    no_conflict 10
    one_ok_each 10
    note "the first item ended $(first_done_after "${T}") s after the start"
    docker rm --force "qa3-${WORLD}-squat" > /dev/null 2>&1
fi
end_world

# --- 4: killed; another server once the idle browsers are closed -----------
if begin r4 "round 4: kill -9, a second server 150 s later" KAGE_SIDECAR_CONTEXT_IDLE_MS=120000; then
    svc kill kage > /dev/null 2>&1
    GONE="${SECONDS}"
    must equal "r4: the server was killed" "$(exit_code kage)" 137
    taken_away
    none_open() { [ "$(open_contexts)" = 0 ]; }
    if await 200 none_open; then
        note "the sidecars had closed every browser $((SECONDS - GONE)) s after the kill"
        while [ $((SECONDS - GONE)) -lt 150 ]; do sleep 1; done
        REFUSED_BEFORE="$(refused_opens)"
        second define
        T="$(sql "SELECT now()")"
        second start
        if second wait; then pass "11. the second server starts and is ready"; else fail "11. the second server starts and is ready" "$(klog kage2 | tail -n 15)"; fi
        SERVER=2
        whole 11
        show
        note "the first item ended $(first_done_after "${T}") s after the second server's start"
        asks 11
        no_conflict 11
        equal "11. no attempt of the batch is other than ok" "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${J}' AND a.outcome <> 'ok'")" 0
        SERVER=1
    else
        not_met "r4: the sidecars close their idle browsers within 200 s ($(open_contexts) open)"
    fi
fi
end_world kage2

finish
