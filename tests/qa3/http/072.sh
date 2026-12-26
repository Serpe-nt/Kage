#!/usr/bin/env bash
# try: a batch of 20 pages at level 1, the visitor's proxy killed under page 6 and brought back: accounting, takeover, recovery
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# Level 1 is Firefox only, so every persona is Firefox: with the world's own mix
# there may be one persona that can read at level 1, and nothing to take over.
# The e2e world's own settings that matter here, unchanged: a probe every 1m
# (shipped 5m), a webhook's first retry after 2s. Both only shorten waits.
up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3

PRE="/r$(head -c 4 /dev/urandom | od -An -tx1 | tr -d ' \n')"
PAGE='<h1>Page</h1><p>A page with some words to read on it.</p>'
page "{\"host\":\"page-a.test\",\"path\":\"*\",\"body\":\"${PAGE}\"}"
# Page 6: the first answer comes after 20 s (the proxy dies meanwhile), any later one at once.
page "{\"host\":\"page-a.test\",\"path\":\"${PRE}/p06\",\"times\":[{\"body\":\"<h1>Six</h1><p>answer-one, a page with some words.</p>\",\"delay_ms\":20000},{\"body\":\"<h1>Six</h1><p>answer-two, a page with some words.</p>\"}]}"
# Pages 12 to 20 take 8 s each, so that the batch is still running when the proxy is back.
for n in $(seq 12 20); do page "{\"host\":\"page-a.test\",\"path\":\"${PRE}/p${n}\",\"body\":\"${PAGE}\",\"delay_ms\":8000}"; done
page "{\"host\":\"page-b.test\",\"path\":\"*\",\"body\":\"${PAGE}\"}"

# --- who is who, by the site's word -----------------------------------------

PROXIES=(proxy-a proxy-b proxy-c)
declare -A PROXY_AT
# addresses: which proxy has which address now.
addresses() {
    local p ip
    for p in "$@"; do
        for ip in $(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "${p}")"); do
            PROXY_AT[${ip}]="${p}"
        done
    done
}
# alive <proxy>: it answers a plain request with its counters.
alive() { [ -n "$(get "http://$1:3128/" 2> /dev/null)" ]; }
# log_of <host>: what that site was asked under this run's prefix.
log_of() {
    pages_seen | jq --compact-output --arg h "$1" --arg p "${PRE}/" \
        '[.[] | select(.host == $h and (.url | startswith($p))) | {page: (.url | ltrimstr($p)), from, at: (.at | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601)}]'
}
six_asked() { [ "$(log_of page-a.test | jq '[.[] | select(.page == "p06")] | length')" -ge 1 ]; }
# health <proxy>: "state failures", as the admin API says it; leaves HEALTH.
health() {
    call GET /v1/admin/proxies '' "$(admin)"
    HEALTH="$(value ".proxies[] | select(.host == \"$1\") | \"\(.state) \(.consecutive_failures)\"")"
}
proxy_id() {
    call GET /v1/admin/proxies '' "$(admin)"
    value ".proxies[] | select(.host == \"$1\") | .id"
}

addresses "${PROXIES[@]}"

# --- the batch ----------------------------------------------------------------

URLS="$(for n in $(seq -w 1 20); do echo "http://page-a.test:8091${PRE}/p${n}"; done | jq --raw-input . | jq --slurp --compact-output .)"
job "{\"type\":\"batch\",\"urls\":${URLS},\"defaults\":{\"level\":1},\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}}"
must expect 201 "the batch is accepted"

must until_true 120 "the site has been asked for page 6" six_asked
LOG="$(log_of page-a.test)"
SIX_AT="$(jq '[.[] | select(.page == "p06")][0].at' <<< "${LOG}")"
VICTIM_IP="$(jq --raw-output '[.[] | select(.page == "p01")][0].from' <<< "${LOG}")"
VICTIM="${PROXY_AT[${VICTIM_IP}]:-}"
must equal "control: page 1 came through one of the three proxies" "$([ -n "${VICTIM}" ] && echo yes)" yes
equal "one visitor: pages 1 to 6 were asked from one address" \
    "$(jq '[.[] | select(.page <= "p06") | .from] | unique | length' <<< "${LOG}")" 1
five() { call GET "/v1/jobs/${JOB}"; [ "$(value .items.succeeded)" = 5 ]; }
must until_true 8 "control: five pages have succeeded, the sixth is on its way" five
pass "control: five pages have succeeded, the sixth is on its way"
must equal "control: the visitor's proxy answers before it is killed" "$(alive "${VICTIM}" && echo yes)" yes
health "${VICTIM}"
equal "control: the pool has it healthy, with no failure" "${HEALTH}" "healthy 0"

svc kill "${VICTIM}" > /dev/null 2>&1
KILLED="$(date +%s)"
note "killed ${VICTIM}, $((KILLED - SIX_AT)) s after page 6 reached the site (its answer comes after 20 s)"
if [ $((KILLED - SIX_AT)) -ge 19 ]; then
    not_met "the kill came too late: page 6 may have been answered before it"
    finish
fi
pass "control: the kill came before page 6 was answered"
must equal "control: the proxy is dead" "$(docker inspect --format '{{.State.Running}}' "$(_container "${VICTIM}")") $(alive "${VICTIM}" && echo answers || echo silent)" "false silent"

# Kage's own word that it noticed, then the proxy comes back.
noticed() { health "${VICTIM}"; [ "${HEALTH##* }" -ge 1 ]; }
END=$((SECONDS + 120))
until noticed || [ "${SECONDS}" -ge "${END}" ]; do sleep 2; done
HIT=no
noticed && HIT=yes
equal "the pool has a failed probe of the dead proxy (probe every 1m)" "${HIT}" yes
note "while dead the pool says: ${HEALTH} (state, failures in a row), $(($(date +%s) - KILLED)) s after the kill"
call GET "/v1/jobs/${JOB}"
note "the job when the proxy is started again: $(value '"\(.state), \(.items.succeeded) succeeded"')"
svc start "${VICTIM}" > /dev/null 2>&1
addresses "${VICTIM}"
must until_true 30 "the proxy answers again" alive "${VICTIM}"
RESTORED="$(date +%s)"

job_end "${JOB}" 300
call GET "/v1/jobs/${JOB}"
FINAL="${BODY}"

# --- accounting -----------------------------------------------------------------

call GET "/v1/jobs/${JOB}/items?limit=200&results=true"
ITEMS="${BODY}"
echo "${ITEMS}" > "${OUT}/items.json"
LOG="$(log_of page-a.test)"
echo "${LOG}" > "${OUT}/site.json"

equal "the job ended succeeded" "$(value .state "${FINAL}")" succeeded
equal "the job counts total, succeeded, failed, cancelled, pending" \
    "$(value '.items | "\(.total) \(.succeeded) \(.failed) \(.cancelled) \(.pending)"' "${FINAL}")" "20 20 0 0 0"
check "20 items, seq 0 to 19, the urls in the order given, on one page of the list" \
    ".next_cursor == null and ([.items[].seq] == [range(20)]) and ([.items[].url] == ${URLS})" "${ITEMS}"
check "every item succeeded: ok, status 200, no error, an end" \
    '[.items[] | select((.state == "succeeded" and .outcome == "ok" and .error == null and .finished_at != null and .result.status == 200) | not) | {seq, state, outcome, error}] == []' "${ITEMS}"
check "20 different requests" '([.items[].request_id] | unique | length) == 20' "${ITEMS}"
equal "database: 20 requests of this job, not one more" "$(sql "SELECT count(*) FROM requests WHERE job_id = '${JOB}'")" 20
equal "database: each request has exactly one attempt that ended ok" \
    "$(sql "SELECT count(*) FROM requests r WHERE r.job_id = '${JOB}' AND (SELECT count(*) FROM attempts a WHERE a.request_id = r.id AND a.outcome = 'ok') <> 1")" 0

equal "site: 20 pages asked for, none lost" "$(jq '[.[].page] | unique | length' <<< "${LOG}")" 20
equal "site: every page but the sixth was asked for once" \
    "$(jq --compact-output '[group_by(.page)[] | select(.[0].page != "p06" and length != 1) | {page: .[0].page, asked: length}]' <<< "${LOG}")" "[]"
equal "site: page 6 was asked twice, first by the proxy that died, then by another" \
    "$(jq --raw-output --arg v "${VICTIM_IP}" '[.[] | select(.page == "p06")] | "\(length) \(.[0].from == $v) \(.[1].from != $v)"' <<< "${LOG}")" "2 true true"
# No page asked for after its item had ended.
equal "no page was asked for after it was read" \
    "$(jq --compact-output --slurpfile items "${OUT}/items.json" \
        '[.[] as $r | $items[0].items[] | select((.url | endswith("/" + $r.page)) and .state == "succeeded" and $r.at > (.finished_at | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601) + 1) | $r.page]' <<< "${LOG}")" "[]"
RID="$(value '.items[5].request_id' "${ITEMS}")"
call GET "/v1/results/${RID}"
equal "page 6's result is the second answer, not what died on the way" \
    "$(value '.raw_body // "" | "\(contains("answer-two")) \(contains("answer-one"))"')" "true false"

# --- the takeover ---------------------------------------------------------------

equal "takeover: pages 7 to 20 were asked from one address, one visitor" \
    "$(jq '[.[] | select(.page >= "p07") | .from] | unique | length' <<< "${LOG}")" 1
# Its addresses, before and after the start (a restarted container may get another).
VICTIM_IPS="$(for ip in "${!PROXY_AT[@]}"; do [ "${PROXY_AT[${ip}]}" != "${VICTIM}" ] || echo "${ip}"; done | jq --raw-input . | jq --slurp --compact-output .)"
LATE="$(jq --argjson t "${RESTORED}" '[.[] | select(.at > $t)] | length' <<< "${LOG}")"
if [ "${LATE}" -ge 1 ]; then
    equal "takeover: the ${LATE} pages asked after the proxy was back did not go back to it" \
        "$(jq --argjson v "${VICTIM_IPS}" --argjson t "${RESTORED}" '[.[] | select(.at > $t and (.from | IN($v[])))] | length' <<< "${LOG}")" 0
else
    skip "takeover: no page was asked after the proxy was back"
fi
equal "order: pages 1 to 5 and 7 to 20 were asked in the order given" \
    "$(jq --compact-output '[.[] | select(.page != "p06") | .page] | . == sort' <<< "${LOG}")" true
note "order of asking: $(jq --raw-output '[.[].page] | join(" ")' <<< "${LOG}")"
FIRST="$(value '.items[0].result.persona.id' "${ITEMS}")"
check "takeover: pages 1 to 5 are one persona's, 7 to 20 another one's" \
    '([.items[0:5][].result.persona.id] | unique | length) == 1 and ([.items[6:][].result.persona.id] | unique | length) == 1 and .items[0].result.persona.id != .items[6].result.persona.id' "${ITEMS}"
check "page 6: at least two attempts, the first by the old visitor and not ok, the last ok by another" \
    '.items[5].result.attempts as $a | ($a | length) >= 2 and $a[0].persona == .items[0].result.persona.id and $a[0].outcome != "ok" and $a[-1].outcome == "ok" and $a[-1].persona != $a[0].persona' "${ITEMS}"
# The reason of the attempt the proxy died under is a known low (`connection_failed`
# on plain http): noted. A request made after the death must say proxy_failed.
FAILED_ATTEMPTS="$(jq --compact-output '[.items[] as $i | $i.result.attempts[] | select(.outcome != "ok") | {seq: $i.seq, outcome, reason, persona}]' <<< "${ITEMS}")"
note "attempts that did not end ok: $(jq --raw-output '[.[] | "item \(.seq) \(.outcome) \(.reason)"] | join(", ")' <<< "${FAILED_ATTEMPTS}")"
equal "every failed attempt was the old visitor's" \
    "$(jq --arg p "${FIRST}" '[.[] | select(.persona != $p)] | length' <<< "${FAILED_ATTEMPTS}")" 0
equal "the dead proxy cost one or two attempts, not one for each page" \
    "$(jq 'length >= 1 and length <= 2' <<< "${FAILED_ATTEMPTS}")" true
if [ "$(jq length <<< "${FAILED_ATTEMPTS}")" -ge 2 ]; then
    equal "a failed attempt after the first says proxy_failed" \
        "$(jq '[.[1:][] | select(.reason != "proxy_failed")] | length' <<< "${FAILED_ATTEMPTS}")" 0
else
    skip "there was one failed attempt only: none was made after the proxy was known dead"
fi

# --- told once --------------------------------------------------------------------

deliveries() { hooks_seen | jq --compact-output --arg j "${JOB}" '[.[] | select(.event == "job.completed" and .body.job.id == $j)]'; }
taken() { [ "$(deliveries | jq '[.[] | select(.answered == 204)] | length')" -ge 1 ]; }
until_true 90 "the receiver has taken job.completed" taken
SENT="$(deliveries)"
check "one job.completed, signed, with 20 succeeded" \
    '([.[].delivery] | unique | length) == 1 and ([.[] | select(.answered == 204)] | length) == 1 and all(.[]; .verified) and .[0].body.job.items.succeeded == 20' "${SENT}"
equal "no job.failed for it" "$(hooks_seen | jq --arg j "${JOB}" '[.[] | select(.event == "job.failed" and .body.job.id == $j)] | length')" 0
call GET /metrics '' "$(admin)"
equal "metrics: 20 items of a batch at level 1 succeeded" \
    "$(grep '^kage_job_items_total{' <<< "${BODY}" | grep 'job_type="batch"' | grep 'state="succeeded"' | grep 'level="1"' | awk '{s += $NF} END {print s + 0}')" 20

# --- the proxy serves again ---------------------------------------------------------

recovered() { health "${VICTIM}"; [ "${HEALTH}" = "healthy 0" ]; }
# Kage's own probe (every 1m; after a backoff of at most some minutes), nobody asks for one.
END=$((SECONDS + 420))
until recovered || [ "${SECONDS}" -ge "${END}" ]; do sleep 3; done
must equal "the restored proxy is healthy again by its own probe" "${HEALTH}" "healthy 0"
note "healthy $(($(date +%s) - RESTORED)) s after the start at the latest"

# Spec 8.2: the persona is set aside for 5 minutes, whatever a probe says, for
# another one that could start in that time. Nothing can be asked for: waited out.
LEFT=$((KILLED + 330 - $(date +%s)))
if [ "${LEFT}" -gt 0 ]; then
    note "waiting ${LEFT} s for the 5 minutes of setting aside to be over"
    sleep "${LEFT}"
fi

# The other two proxies die and three probes each put them into backoff, so
# that only the restored one may carry a page.
OTHERS=()
for p in "${PROXIES[@]}"; do [ "${p}" = "${VICTIM}" ] || OTHERS+=("${p}"); done
ID_1="$(proxy_id "${OTHERS[0]}")"
ID_2="$(proxy_id "${OTHERS[1]}")"
svc stop "${OTHERS[@]}" > /dev/null 2>&1
must equal "control: the other two are dead" \
    "$(alive "${OTHERS[0]}" && echo answers || echo silent) $(alive "${OTHERS[1]}" && echo answers || echo silent)" "silent silent"
ADMIN="$(admin)"
for _ in 1 2 3; do
    ( call POST "/v1/admin/proxies/${ID_1}/health" '' "${ADMIN}" ) &
    ( call POST "/v1/admin/proxies/${ID_2}/health" '' "${ADMIN}" ) &
    wait
done
# Both others in backoff for 10 s or more, the restored one healthy. A backoff
# ends and begins again with each probe: waited for.
alone() {
    call GET /v1/admin/proxies '' "${ADMIN}"
    check_of='[.proxies[] | select(.host != $v and .state == "backoff" and .backoff_until != null and (.backoff_until | sub("\\.[0-9]+"; "") | sub("\\+00:00$"; "Z") | fromdateiso8601) - now > 10)] | length == 2'
    [ "$(jq --arg v "${VICTIM}" "${check_of}" <<< "${BODY}")" = true ] \
        && [ "$(value ".proxies[] | select(.host == \"${VICTIM}\") | .state")" = healthy ]
}
END=$((SECONDS + 240))
until alone || [ "${SECONDS}" -ge "${END}" ]; do sleep 2; done
if ! alone; then
    not_met "serves again: the others are not both in backoff beside a healthy restored one: $(value '[.proxies[] | "\(.host) \(.state) \(.backoff_until)"] | join(", ")')"
    finish
fi
CALL_LIMIT=100 fetch "http://page-b.test:8091${PRE}/back" 1
expect 200 "a fetch on a new site is answered"
equal "it is ok, by the persona of the restored proxy" \
    "$(value .outcome) $([ "$(value .persona.id)" = "${FIRST}" ] && echo same || echo other)" "ok same"
equal "in one attempt" "$(value '.attempts | length')" 1
BACK="$(log_of page-b.test)"
addresses "${VICTIM}"
equal "site: the page came once, through the restored proxy" \
    "$(jq 'length' <<< "${BACK}") ${PROXY_AT[$(jq --raw-output '.[0].from // "none"' <<< "${BACK}")]:-unknown}" "1 ${VICTIM}"
finish
