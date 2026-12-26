#!/usr/bin/env bash
# try: a key disabled while its batch, flow (before and after its click), crawl (sitemap, page) and carried fetch are queued, paused, waiting, under way, and while the server is down
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/068.md. A check
# whose text begins "F519:" is about a job that RUNS, or one the fix of F519
# has to reach, and fails until that fix is in; every other check has to hold
# already. The sites' own logs are the witnesses of what was asked. Six rounds:
# (1) queued behind jobs.max_running=1; (2) paused and waiting; (3a) two flows
# and a carried fetch under way; (3b) a batch, a page Kage would retry and a
# crawl under way; (3c) a crawl's sitemap under way, beside a rotated key;
# (4) disabled by the command line while the server is killed.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

# A spent daily budget frees itself at midnight UTC: not in the middle of the try.
left=$((86400 - $(date -u +%s) % 86400))
if [ "${left}" -lt 900 ]; then
    note "midnight UTC is ${left} s away: waiting for the new day"
    sleep $((left + 30))
fi

up KAGE__JOBS__MAX_RUNNING=1 KAGE__JOBS__LEASE=15s KAGE__SCHEDULER__SYNC_WALL_TIME=5s \
    KAGE__SERVER__REQUESTS_PER_MINUTE=0 || exit 3
for h in a b c d e f; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done

WORDS='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'
declare -A ID
HOOKED=() VICTIMS=()

# --- keys ---------------------------------------------------------------------
# mk <name> <scopes, json> [more members]: a key; leaves KID and KT, never printed.
mk() {
    call POST /v1/admin/keys "{\"name\":\"$1\",\"scopes\":$2,\"requests_per_minute\":6000,\"max_concurrent\":16${3:+,$3}}" "$(admin)"
    KID="$(value '.key.id // empty')" KT="$(value '.token // empty')" BODY=''
    [ -n "${KT}" ] || { _bench "no key $1: HTTP ${STATUS}"; exit 3; }
}
victim() { mk "$1" '["fetch","jobs","crawl"]' "${2:-}"; VKID="${KID}" VT="${KT}"; }
mk operator068 '["admin","jobs","fetch"]'
OPS="${KT}"

# --- jobs ----------------------------------------------------------------------
hook() { echo "\"webhook\":{\"url\":\"${HOOKS}/068/$1\",\"secret\":\"${HOOK_SECRET}\"}"; }
# submit <tag> <token> <the job's members>
submit() {
    call POST /v1/jobs "{$3,$(hook "$1")}" "$2"
    ID[$1]="$(value '.id // empty')"
    must equal "setup: $1 was accepted (HTTP ${STATUS} $(value '.code // empty'))" "${STATUS}" 201
    HOOKED+=("$1")
    VICTIMS+=("$1")
}
# carried <tag> <token> <url>: a fetch that outlasts the wall time of 5 s.
carried() {
    call POST /v1/fetch "{\"url\":\"$3\",\"level\":2,\"max_retries\":0,\"timeout_ms\":100000}" "$2"
    ID[$1]="$(value '.job_id // empty')"
    must equal "setup: $1 is carried on (HTTP ${STATUS} $(value '.outcome // .code // empty'))" "${STATUS}" 202
    VICTIMS+=("$1")
}
done_row() { [ -n "$(sql "SELECT 1 FROM jobs WHERE id = '${ID[$1]}' AND finished_at IS NOT NULL")" ]; }
state_of() { sql "SELECT state FROM jobs WHERE id = '${ID[$1]}'"; }
all_done() { local t; for t in "$@"; do done_row "$t" || return 1; done; }
# rest <seconds> <tags...>: waits that long at most for their ends; says nothing.
rest() {
    local end=$((SECONDS + $1))
    shift
    until all_done "$@" || [ "${SECONDS}" -ge "${end}" ]; do sleep 1; done
}
row() { sql "SELECT state, coalesce(error,'-'), coalesce(paused_reason,'-'), items_total, items_succeeded, items_failed, items_cancelled FROM jobs WHERE id = '${ID[$1]}'"; }
items() { sql "SELECT coalesce(string_agg(state || ':' || coalesce(error,'-'), ' ' ORDER BY seq), '') FROM job_items WHERE job_id = '${ID[$1]}'"; }
show() { local t; for t in "$@"; do note "$t: [$(row "$t")] items: $(items "$t")"; done; }
# ended <text> <tag> <states, a regex>: the job ended, with key_disabled.
ended() {
    local got
    got="$(sql "SELECT state || ' ' || coalesce(error,'-') FROM jobs WHERE id = '${ID[$2]}' AND finished_at IS NOT NULL")"
    equal "$1: $2 has ended $3 with key_disabled (${got:-not ended: $(row "$2")})" \
        "$([[ "${got}" =~ ^($3)\ key_disabled$ ]] && echo yes)" yes
}

# revoke <key id>: by an admin, as DELETE /v1/admin/keys/{id}.
revoke() {
    call DELETE "/v1/admin/keys/$1" '' "$(admin)"
    equal "1: the key is disabled" "${STATUS}" 200
    BODY=''
}
# refused <token> <tag>: what the disabled key may no longer do.
refused() {
    call POST /v1/fetch '{"url":"http://try-f.test/page/999","level":0}' "$1"
    problem 401 key_disabled "1: its fetch is refused"
    call POST /v1/jobs '{"type":"batch","urls":["http://try-f.test/page/999"],"defaults":{"level":0}}' "$1"
    problem 401 key_disabled "1: its new job is refused"
    call GET "/v1/jobs/${ID[$2]}" '' "$1"
    problem 401 key_disabled "1: it cannot read its job"
    call POST "/v1/jobs/${ID[$2]}/cancel" '' "$1"
    problem 401 key_disabled "1: it cannot cancel its job"
}
# cancel_left <tags...>: an operator ends what did not, so that the rest can run.
cancel_left() {
    local t
    for t in "$@"; do
        done_row "$t" && continue
        call POST "/v1/jobs/${ID[$t]}/cancel" '' "${OPS}"
        note "the operator cancels $t, which had not ended: HTTP ${STATUS}"
    done
    rest 90 "$@"
}

# --- the sites' word ------------------------------------------------------------
# n <a..f> <method> <regex on the url>: how often that site of ours was asked.
n() { get "http://try-$1.test/__log" | jq --arg m "$2" --arg re "$3" '[.[] | select(.method == $m and (.url | test($re)))] | length'; }
ge() { [ "$("${@:2}")" -ge "$1" ]; } # ge <least> <command that prints a count>
slow() { page "{\"host\":\"$1\",\"path\":\"$2\",\"delay_ms\":$3${5:+,$5},\"body\":\"<h1>Page $2</h1>${WORDS}${4:-}\"}" || exit 3; }

# === 1: queued ==================================================================
note "=== round 1: queued behind jobs.max_running=1"
victim v1
job '{"type":"batch","urls":["http://try-a.test/page/1?ms=20000","http://try-a.test/page/2?ms=20000","http://try-a.test/page/3?ms=20000"],"defaults":{"level":2}}'
ID[blocker]="${JOB}"
must until_true 60 "the running job of another key holds the only slot" ge 1 n a GET '^/page/1\?'
submit qbatch "${VT}" '"type":"batch","urls":["http://try-b.test/page/1","http://try-b.test/page/2"],"defaults":{"level":2}'
submit qflow "${VT}" '"type":"flow","level":2,"actions":[{"action":"goto","url":"http://try-b.test/page/3"}]'
submit qcrawl "${VT}" '"type":"crawl","seeds":["http://try-b.test/page/4"],"use_sitemaps":true,"defaults":{"level":2}'
for t in qbatch qflow qcrawl; do equal "setup: $t is queued" "$(state_of "$t")" queued; done
revoke "${VKID}"
refused "${VT}" qbatch
call DELETE "/v1/admin/keys/${VKID}" '' "$(admin)"
expect 200 "1: disabling it again is answered, and changes nothing"
BODY=''
rest 30 qbatch qflow qcrawl
if done_row blocker; then
    not_met "2: the slot was still held 30 s after the key was disabled"
else
    for t in qbatch qflow qcrawl; do ended "F519: 2: queued, while another job holds the slot" "$t" failed; done
fi
rest 120 blocker
equal "15: the other key's job beside it succeeds" "$(state_of blocker)" succeeded
rest 60 qbatch qflow qcrawl
show qbatch qflow qcrawl
for t in qbatch qflow qcrawl; do ended "2: queued, once the slot is free" "$t" failed; done
equal "2: nothing of the queued jobs was asked of their site" "$(n b GET '^/(page|sitemap)')" 0

# === 2: paused and waiting =======================================================
note "=== round 2: paused (the key's budget, the persona's next page 900 s away) and waiting (90 s away)"
setting KAGE__JOBS__MAX_RUNNING=16
recreate kage > /dev/null 2>&1
must ready 180
cat >> "$(policies)/pacing-profiles.yaml" <<'Y'

held:
  gap_ms: { dist: uniform, min: 90000, max: 90000 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 300
  visit_bursts: { min: 50, max: 50 }
  visit_break_ms: { dist: uniform, min: 0, max: 0 }

parked:
  gap_ms: { dist: uniform, min: 900000, max: 900000 }
  burst_pages: { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 1
  domain_rpm: 300
  visit_bursts: { min: 50, max: 50 }
  visit_break_ms: { dist: uniform, min: 0, max: 0 }
Y
add_rules <<'Y' > /dev/null
  try-c.test: { pacing: held, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: parked, min_dwell: 500ms, active_hours: ignore }
Y
call GET /v1/policies/domains/try-d.test
must check "setup: the slow pacing is in force" '[.. | strings] | any(. == "parked")'
# The key with a budget of one page: its batch spends it, then all three pause.
victim v2budget '"daily_page_budget":1'
BKID="${VKID}" BT="${VT}"
submit bbatch "${BT}" '"type":"batch","urls":["http://try-e.test/page/1","http://try-e.test/page/2"],"defaults":{"level":2}'
is_paused() { [ "$(state_of "$1")" = paused ]; }
must until_true 90 "the budget's batch is paused" is_paused bbatch
submit bflow "${BT}" '"type":"flow","level":2,"actions":[{"action":"goto","url":"http://try-e.test/page/3"}]'
submit bcrawl "${BT}" '"type":"crawl","seeds":["http://try-e.test/page/4"],"defaults":{"level":2}'

# One page of each slow site first, so that it has its visitor.
prime() {
    fetch "http://$1/page/100" 2
    [ "${STATUS}" != 202 ] || until_true 60 "the first page of $1 is read" primed "$(value .id)"
    must check "setup: $1 has its visitor" '.outcome == "ok"'
}
primed() { call GET "/v1/results/$1"; [ "$(value .state)" = finished ]; }
prime try-c.test
C_PRIMED="${SECONDS}"
prime try-d.test
victim v2
WKID="${VKID}" WT="${VT}"
for set in w:try-c.test p:try-d.test; do
    l="${set%%:*}" host="${set#*:}"
    submit "${l}batch" "${WT}" "\"type\":\"batch\",\"urls\":[\"http://${host}/page/1\",\"http://${host}/page/2\"],\"defaults\":{\"level\":2}"
    submit "${l}flow" "${WT}" "\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"http://${host}/page/3\"}]"
    submit "${l}crawl" "${WT}" "\"type\":\"crawl\",\"seeds\":[\"http://${host}/page/4\"],\"defaults\":{\"level\":2}"
    carried "${l}fetch" "${WT}" "http://${host}/page/5"
done
for t in bbatch bflow bcrawl pbatch pflow pcrawl pfetch; do until_true 30 "setup: $t is paused" is_paused "$t"; done
for t in wbatch wflow wcrawl wfetch; do equal "setup: $t waits in the scheduler, not paused" "$(state_of "$t")" running; done
show bbatch bflow bcrawl wbatch wflow wcrawl wfetch pbatch pflow pcrawl pfetch
equal "setup: the slow sites were asked for their first page only" "$(n c GET '^/page/') $(n d GET '^/page/')" "1 1"
if [ $((SECONDS - C_PRIMED)) -lt 80 ]; then pass "setup: the next page of try-c.test is not due yet"; else not_met "the next page of try-c.test was due before the key was disabled ($((SECONDS - C_PRIMED)) s)"; fi
revoke "${BKID}"
revoke "${WKID}"
refused "${WT}" wbatch
PAUSED=(bbatch bflow bcrawl pbatch pflow pcrawl pfetch)
WAITING=(wbatch wflow wcrawl wfetch)
rest 45 "${PAUSED[@]}" "${WAITING[@]}"
note "45 s after the key was disabled:"
show "${PAUSED[@]}" "${WAITING[@]}"
for t in "${PAUSED[@]}"; do ended "F519: 3: paused ends within 45 s" "$t" 'failed|partial'; done
for t in "${WAITING[@]}"; do ended "F519: 3: waiting in the scheduler ends within 45 s" "$t" 'failed|cancelled'; done
# Past the moment the next page of try-c.test was due.
while [ $((SECONDS - C_PRIMED)) -lt 115 ]; do sleep 2; done
equal "F519: 3: no page of the held site is asked when it falls due after the key was disabled" "$(n c GET '^/page/[1-5]$')" 0
equal "3: nothing more was asked of the parked site" "$(n d GET '^/page/[1-5]$')" 0
equal "3: the budget's site was asked for its one page" "$(n e GET '^/page/')" 1
cancel_left "${PAUSED[@]}" "${WAITING[@]}"
show "${PAUSED[@]}" "${WAITING[@]}"
# A paused job is claimed for that cancel: a claim anew of a disabled key's job.
for t in "${PAUSED[@]}"; do ended "3: claimed anew (at the latest for the cancel)" "$t" 'failed|partial'; done

# === 3a: two flows and a carried fetch under way =================================
note "=== round 3a: a flow before its click, a flow after its click, a carried fetch"
flow_on() { # <try-x.test> <query of the form> <the page after>
    echo "\"type\":\"flow\",\"level\":2,\"max_retries\":0,\"timeout_ms\":250000,\"actions\":[{\"action\":\"goto\",\"url\":\"http://$1/form?$2\",\"timeout_ms\":100000},{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"harbour\"},{\"action\":\"click\",\"selector\":\"#send\",\"timeout_ms\":100000},{\"action\":\"wait_for\",\"selector\":\"#sent\",\"timeout_ms\":100000},{\"action\":\"goto\",\"url\":\"http://$1/page/$3\"}]"
}
victim v3a
AKID="${VKID}" AT="${VT}"
slow page-b.test /f 35000
submit aflow "${AT}" "$(flow_on try-b.test sent=40000 7)"
until_true 90 "the flow after its click: the form is sent and not yet answered" ge 1 n b POST '^/send'
submit bfore "${AT}" "$(flow_on try-a.test ms=30000 8)"
carried ufetch "${AT}" http://page-b.test:8091/f
until_true 30 "the flow before its click: its first page is on its way" ge 1 n a GET '^/form'
until_true 30 "the carried fetch: its page is on its way" ge 1 asked /f
equal "setup: nothing of the flow before its click was sent yet" "$(n a POST '^/send')" 0
revoke "${AKID}"
rest 150 aflow bfore ufetch
show aflow bfore ufetch
equal "F519: 6: the flow before its click does not click: no form" "$(n a POST '^/send')" 0
equal "F519: 6: and goes to no further page" "$(n a GET '^/page/8')" 0
equal "7: the flow after its click sent the form once" "$(n b POST '^/send')" 1
equal "F519: 7: and does no later step" "$(n b GET '^/page/7')" 0
equal "7: its first page was asked once: it is not run again" "$(n b GET '^/form')" 1
ended "F519: 6" bfore 'failed|cancelled'
ended "F519: 7" aflow 'failed|cancelled'
equal "10: the carried fetch's page was asked once" "$(asked /f)" 1
equal "10: its job has ended" "$(done_row ufetch && echo yes)" yes
UREQ="$(sql "SELECT request_id FROM job_items WHERE job_id = '${ID[ufetch]}'")"
call GET "/v1/results/${UREQ}" '' "${OPS}"
check "10: the page under way is finished and kept (an operator reads it)" '.state == "finished" and .outcome == "ok"'
cancel_left aflow bfore ufetch

# === 3b: a batch, a page to be retried and a crawl under way ======================
note "=== round 3b: a batch, a page that fails with a 503, a crawl"
victim v3b
DKID="${VKID}" DT="${VT}"
slow page-a.test /k1 25000
slow page-a.test /k2 0
slow page-c.test /r503 25000 '' '"status":503'
slow page-f.test /s1 25000 '<p><a href=/s2>the second page of this site</a></p>'
slow page-f.test /s2 0
submit ubatch "${DT}" '"type":"batch","urls":["http://page-a.test:8091/k1","http://page-a.test:8091/k2"],"defaults":{"level":2,"max_retries":0,"timeout_ms":100000}'
submit uretry "${DT}" '"type":"batch","urls":["http://page-c.test:8091/r503"],"defaults":{"level":2,"max_retries":2,"timeout_ms":100000}'
submit ucrawl "${DT}" '"type":"crawl","seeds":["http://page-f.test:8091/s1"],"defaults":{"level":2,"max_retries":0,"timeout_ms":100000}'
three_asked() { [ "$(asked /k1)" -ge 1 ] && [ "$(asked /r503)" -ge 1 ] && [ "$(asked /s1)" -ge 1 ]; }
until_true 60 "three pages are under way" three_asked
revoke "${DKID}"
rest 150 ubatch uretry ucrawl
show ubatch uretry ucrawl
equal "4: the batch's page under way was asked once" "$(asked /k1)" 1
equal "F519: 4: and no other page of the batch" "$(asked /k2)" 0
equal "F519: 5: a page that failed with a 503 after the key was disabled is not asked again" "$(asked /r503)" 1
equal "9: the crawl's page under way was asked once" "$(asked /s1)" 1
equal "F519: 9: and no other page of the crawl" "$(asked /s2)" 0
ended "F519: 4" ubatch 'partial|failed|cancelled'
ended "F519: 5" uretry 'failed|cancelled'
ended "F519: 9" ucrawl 'partial|failed|cancelled'
K1="$(sql "SELECT request_id FROM job_items WHERE job_id = '${ID[ubatch]}' AND seq = 0")"
call GET "/v1/results/${K1}" '' "${OPS}"
check "4: the page under way is finished and kept" '.state == "finished" and .outcome == "ok"'
call GET "/v1/jobs/${ID[ucrawl]}" '' "${OPS}"
check "F519: 9: the crawl says it failed to go on" '.crawl.ended == "failed"'
cancel_left ubatch uretry ucrawl

# === 3c: a sitemap under way, beside a control and a rotated key ==================
note "=== round 3c: a crawl's sitemap; the same 503 for another key; a key that is rotated"
victim v3c
SKID="${VKID}" ST="${VT}"
for m in 1 2 3; do
    page "{\"host\":\"other.qa.test\",\"path\":\"/map${m}.xml\",\"delay_ms\":20000,\"headers\":{\"content-type\":\"application/xml\"},\"body\":\"<?xml version='1.0' encoding='UTF-8'?><urlset xmlns='http://www.sitemaps.org/schemas/sitemap/0.9'><url><loc>http://other.qa.test:8091/m${m}</loc></url></urlset>\"}" || exit 3
done
slow page-d.test /c503 15000 '' '"status":503'
slow page-e.test /t1 15000
slow page-e.test /t2 0
submit umap "${ST}" '"type":"crawl","seeds":["http://other.qa.test:8091/start"],"sitemaps":["http://other.qa.test:8091/map1.xml","http://other.qa.test:8091/map2.xml","http://other.qa.test:8091/map3.xml"],"defaults":{"level":2,"max_retries":0,"timeout_ms":100000}'
job '{"type":"batch","urls":["http://page-d.test:8091/c503"],"defaults":{"level":2,"max_retries":2,"timeout_ms":100000}}'
ID[control]="${JOB}"
mk rotated '["fetch","jobs"]'
RKID="${KID}" RT="${KT}"
call POST /v1/jobs '{"type":"batch","urls":["http://page-e.test:8091/t1","http://page-e.test:8091/t2"],"defaults":{"level":2,"timeout_ms":100000}}' "${RT}"
ID[rotated]="$(value '.id // empty')"
until_true 60 "the first sitemap is on its way" ge 1 asked /map1.xml
until_true 60 "the rotated key's first page is on its way" ge 1 asked /t1
revoke "${SKID}"
call POST "/v1/admin/keys/${RKID}/rotate" '' "$(admin)"
expect 200 "15: the other key is rotated"
BODY=''
rest 150 umap control rotated
show umap control rotated
equal "8: the sitemap under way was asked once" "$(asked /map1.xml)" 1
equal "F519: 8: no further sitemap is asked for" "$(($(asked /map2.xml) + $(asked /map3.xml)))" 0
equal "F519: 8: and no page" "$(($(asked /start) + $(asked /m1) + $(asked /m2) + $(asked /m3)))" 0
ended "F519: 8" umap 'failed|cancelled'
call GET "/v1/jobs/${ID[umap]}" '' "${OPS}"
check "F519: 8: the crawl says it failed to go on" '.crawl.ended == "failed"'
equal "control of 5: the same 503 for a key in force is asked again ($(asked /c503) times)" "$([ "$(asked /c503)" -ge 2 ] && echo yes)" yes
equal "15: the rotated key's job succeeds" "$(state_of rotated) $(asked /t1) $(asked /t2)" "succeeded 1 1"
cancel_left umap control rotated

# === 4: disabled while the server is down =========================================
note "=== round 4: the server killed, then the keys disabled at the command line"
victim v4
KKID="${VKID}" KV="${VT}"
victim v4budget '"daily_page_budget":1'
LKID="${VKID}" LV="${VT}"
submit lbatch "${LV}" '"type":"batch","urls":["http://try-e.test/page/21","http://try-e.test/page/22"],"defaults":{"level":2}'
until_true 90 "the budget's batch is paused" is_paused lbatch
submit lcrawl "${LV}" '"type":"crawl","seeds":["http://try-e.test/page/23"],"defaults":{"level":2}'
until_true 60 "the budget's crawl is paused" is_paused lcrawl
slow page-a.test /u1 30000
slow page-a.test /u2 0
slow page-b.test /u3 40000
submit kflow "${KV}" "$(flow_on try-f.test sent=40000 7)"
until_true 90 "the flow after its click: the form is sent and not yet answered" ge 1 n f POST '^/send'
submit kbatch "${KV}" '"type":"batch","urls":["http://page-a.test:8091/u1","http://page-a.test:8091/u2"],"defaults":{"level":2,"max_retries":0,"timeout_ms":100000}'
carried kfetch "${KV}" http://page-b.test:8091/u3
both_asked() { [ "$(asked /u1)" -ge 1 ] && [ "$(asked /u3)" -ge 1 ]; }
until_true 30 "a batch's page and a carried fetch's are under way" both_asked
svc kill kage > /dev/null 2>&1
show lbatch lcrawl kflow kbatch kfetch
# `kage key revoke` needs no running server (runbooks/api.md, S 16.3).
for k in "${KKID}" "${LKID}"; do
    said="$(dc run --rm --no-deps -T --entrypoint /usr/local/bin/kage kage key revoke "${k}" 2>&1)" || note "revoke: ${said:0:400}"
    equal "11: the key is disabled with the server down" "$(sql "SELECT disabled_at IS NOT NULL FROM api_keys WHERE id = '${k}'")" t
done
sleep 2
svc start kage > /dev/null 2>&1
must until_true 120 "the server answers again" curl --silent --fail --max-time 2 "$(base)/readyz"
rest 90 kflow kbatch kfetch lbatch lcrawl
note "after the start:"
show lbatch lcrawl kflow kbatch kfetch
for t in kflow kbatch kfetch; do ended "11: under way at the kill" "$t" 'failed|partial'; done
for t in lbatch lcrawl; do ended "F519: 11: paused since before the server went" "$t" 'failed|partial'; done
equal "11: the pages under way at the kill are not asked again" "$(asked /u1) $(asked /u3)" "1 1"
equal "11: nor is the next of the batch" "$(asked /u2)" 0
equal "11: the form came once" "$(n f POST '^/send')" 1
equal "11: the flow is not run again, and does no later step" "$(n f GET '^/form') $(n f GET '^/page/7')" "1 0"
equal "11: nothing more was asked of the paused jobs' site" "$(n e GET '^/page/2[1-9]')" 1
cancel_left kflow kbatch kfetch lbatch lcrawl
for t in lbatch lcrawl; do ended "11: claimed anew (at the latest for the cancel)" "$t" 'failed|partial'; done

# === what an operator reads, and what was told ====================================
note "=== webhooks, what an operator reads, what another key may not"
all_told() {
    local seen t
    seen="$(hooks_seen)"
    for t in "${HOOKED[@]}"; do
        jq --exit-status --arg p "/068/$t" 'any(.[]; .path == $p and .event != "job.progress")' <<< "${seen}" > /dev/null || return 1
    done
}
until_true 90 "every job with a webhook has told its end" all_told
told="$(hooks_seen)"
wrong='' other=''
for t in "${HOOKED[@]}"; do
    one="$(jq -c --arg p "/068/$t" '[.[] | select(.path == $p and .event != "job.progress") | {event, verified, id: .body.job.id, error: .body.job.error, state: .body.job.state}]' <<< "${told}")"
    if [ "$(jq --arg id "${ID[$t]}" 'length == 1 and .[0].verified and .[0].id == $id and (.[0].event == "job.failed" or .[0].event == "job.completed")' <<< "${one}")" != true ]; then
        wrong+="$t: ${one}"$'\n'
    fi
    # What the event says is what the job says (its end was checked above).
    if [ "$(jq -r '.[0].error // "-"' <<< "${one}")" != "$(sql "SELECT coalesce(error,'-') FROM jobs WHERE id = '${ID[$t]}'")" ]; then
        other+="$t: ${one} beside [$(row "$t")]"$'\n'
    fi
done
equal "12: each of ${#HOOKED[@]} jobs with a webhook sent exactly one end event, signed" "${wrong}" ''
equal "12: and each event says the error its job says" "${other}" ''
unread=''
for t in "${VICTIMS[@]}"; do
    call GET "/v1/jobs/${ID[$t]}" '' "${OPS}"
    a="${STATUS}"
    call GET "/v1/jobs/${ID[$t]}/items" '' "${OPS}"
    [ "${a} ${STATUS}" = "200 200" ] || unread+="$t: job ${a}, items ${STATUS}"$'\n'
done
equal "13: an operator reads all ${#VICTIMS[@]} jobs and their items (their results: see the books)" "${unread}" ''
call GET "/v1/jobs/${ID[ubatch]}"
problem 404 job_not_found "13: another key without admin does not read such a job"
call GET "/v1/results/${K1}"
expect 404 "13: nor its result"

# === 14: nothing twice, and the books =============================================
asked_all="$( (pages_seen | jq -r '.[] | "\(.host // "responder") \(.url)"'; for h in a b c d e f; do served "try-${h}.test" | awk -v h="try-${h}.test" '$2 == "GET" || $2 == "POST" {print h, $2, $3}'; done) )"
equal "14: no site was asked for /robots.txt" "$(grep -c '/robots.txt' <<< "${asked_all}")" 0
equal "14: no page was asked for twice (but the two that answer 503)" \
    "$(grep -v 'favicon\|503\|/__' <<< "${asked_all}" | sort | uniq -d | tr '\n' ';')" ''
books_as "${OPS}"
note "Kage's own warnings about these jobs:"
klog | grep -E '"level":"(WARN|ERROR)"' | cut -c 1-300 | tail -n 25 | sed 's/^/     | /'
finish
