#!/usr/bin/env bash
# try: jobs.max_age of a minute: batch, flow, crawl (with sitemaps) and carried fetch at their deadline while queued, paused, waiting, under way, and with the server stopped or killed
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/067.md. Five
# rounds in one world: (1) queued behind jobs.max_running=1, the running job
# and a carried fetch with a page under way; (2) paused (the persona's next
# page of the site 900 s away) and waiting in the scheduler (210 s away);
# (3) a flow, a crawl and a crawl's sitemap under way; (4) the server stopped
# over the deadline; (5) the server killed over it.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up KAGE__JOBS__MAX_AGE=1m KAGE__JOBS__LEASE=15s KAGE__JOBS__MAX_RUNNING=1 KAGE__SCHEDULER__SYNC_WALL_TIME=5s || exit 3

for h in a b c d e f; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done

# `held`: the persona's next page of a site comes 210 s after the last, less
# than the five minutes a job's page waits. `parked`: 900 s, more than that.
cat >> "$(policies)/pacing-profiles.yaml" <<'Y'

held:
  gap_ms: { dist: uniform, min: 210000, max: 210000 }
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
  try-a.test: { pacing: held, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: parked, min_dwell: 500ms, active_hours: ignore }
  try-c.test: { pacing: held, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: parked, min_dwell: 500ms, active_hours: ignore }
  try-e.test: { pacing: held, min_dwell: 500ms, active_hours: ignore }
  try-f.test: { pacing: parked, min_dwell: 500ms, active_hours: ignore }
Y
call GET /v1/policies/domains/try-b.test
must check "setup: the slow pacing is in force" '[.. | strings] | any(. == "parked")'

# --- helpers of this try -----------------------------------------------------

declare -A ID REQ
HOOK="\"webhook\":{\"url\":\"${HOOKS}/q067\",\"secret\":\"${HOOK_SECRET}\"}"
HOOKED=()
WORDS='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p>'

ms() { date -u -d "$1" +%s%3N; }
now_ms() { date -u +%s%3N; }
# slow <host> <path> <ms> [more of the body]
slow() { page "{\"host\":\"$1\",\"path\":\"$2\",\"delay_ms\":$3,\"body\":\"<h1>Page $2</h1>${WORDS//\"/}${4:-}\"}"; }
# submit <name> <the job without its webhook and braces>
submit() {
    job "{$2,${HOOK}}"
    must equal "setup: $1 was accepted" "${STATUS}" 201
    ID[$1]="${JOB}"
    HOOKED+=("$1")
    note "$1 = job ${JOB}"
}
# carried <name> <url> [more members]: a fetch that outlasts the wall time.
carried() {
    fetch "$2" 2 "${3:-}"
    equal "setup: $1 is carried on (202)" "${STATUS} $(value .outcome) $(value .reason)" "202 null null"
    REQ[$1]="$(value .id)"
    ID[$1]="$(value .job_id)"
    note "$1 = job ${ID[$1]}, request ${REQ[$1]}"
}
view() { call GET "/v1/jobs/${ID[$1]}"; }
of() { view "$1"; value "$2"; }
items_of() { call GET "/v1/jobs/${ID[$1]}/items"; value '[.items[] | "\(.state):\(.error // "-")"] | join(" | ")'; }
is_state() { [ "$(of "$1" .state)" = "$2" ]; }
show() {
    view "$1"
    note "$1: $(value '{state, error, deadline, finished_at, paused, items, ended: .crawl.ended, sitemaps: .crawl.sitemaps} | tojson')"
    note "$1 items: $(items_of "$1")"
}
# wait_end <name>: to its end; then expectation 1, the deadline it said.
wait_end() {
    job_end "${ID[$1]}" 120
    local span
    span=$(($(ms "$(value .deadline)") - $(ms "$(value .created_at)")))
    equal "1: $1 has a deadline of created_at + 1 min (${span} ms)" "$([ "${span}" -ge 59000 ] && [ "${span}" -le 61000 ] && echo yes)" yes
    show "$1"
}
# within <what> <got> <low> <high>
within() { equal "$1 (${2} ms; allowed $3 to $4)" "$([ "$2" -ge "$3" ] && [ "$2" -le "$4" ] && echo yes)" yes; }
lag() { view "$1"; echo $(($(ms "$(value .finished_at)") - $(ms "$(value .deadline)"))); }
# arrived <path>: when the responder was first asked for it, in ms.
arrived() { local at; at="$(pages_seen | jq -r --arg p "$1" 'map(select(.url == $p)) | .[0].at // empty')"; [ -n "${at}" ] && ms "${at}" || echo 0; }
# caught <what> <name> <path> <delay ms>: the page was under way at the deadline.
caught() {
    local at deadline
    at="$(arrived "$3")"
    view "$2"
    deadline="$(ms "$(value .deadline)")"
    if [ "${at}" -gt 0 ] && [ "${at}" -lt "${deadline}" ] && [ $((at + $4)) -gt "${deadline}" ]; then
        pass "$1: $3 was under way at the deadline (asked $((deadline - at)) ms before it)"
    else
        not_met "$1: $3 under way at the deadline (asked at ${at}, deadline ${deadline})"
    fi
}
# after_page <name> <path> <delay ms>: finished_at minus the page's answer.
after_page() { view "$1"; echo $(($(ms "$(value .finished_at)") - $(arrived "$2") - $3)); }
result_of() { call GET "/v1/results/${REQ[$1]}"; }
# expired_result <n> <name> <what it waited for, a regex>
expired_result() {
    result_of "$2"
    expect 200 "$1: the result of $2 is there"
    check "$1: $2's result is provider_error, ${3}" ".outcome == \"provider_error\" and ((.reason // \"\") | test(\"^expired: (${3})\$\"))"
}
# host_pages <try-x.test>: requests for its pages, as its own log has them.
host_pages() { served "$1" | grep -c ' GET /page/'; }
# witness of expectation 12, at the end of each round
hooks_done() {
    view "$1"
    value '[.webhook.deliveries[] | select(.state == "pending")] | length' | grep -qx 0 && [ "$(value '[.webhook.deliveries[] | select(.type != "job.progress")] | length')" -ge 1 ]
}

# === 1: queued, and under way beside it ======================================
note "=== round 1: queued behind max_running=1; a batch and a carried fetch under way"
slow page-a.test /k1 40000
slow page-a.test /k2 40000
slow page-a.test /k3 0
slow page-b.test /f 74000
UW='"level":2,"max_retries":0,"timeout_ms":100000'
submit block "\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/k1\",\"http://page-a.test:8091/k2\",\"http://page-a.test:8091/k3\"],\"defaults\":{${UW}}"
k1() { [ "$(asked /k1)" -ge 1 ]; }
must until_true 30 "the first page of the running batch is under way" k1
carried ufetch http://page-b.test:8091/f '"max_retries":0,"timeout_ms":120000'
submit qbatch '"type":"batch","urls":["http://page-c.test:8091/q1","http://page-c.test:8091/q2"],"defaults":{"level":2}'
submit qflow '"type":"flow","level":2,"actions":[{"action":"goto","url":"http://page-c.test:8091/q3"}]'
submit qcrawl '"type":"crawl","seeds":["http://page-d.test:8091/q4"],"use_sitemaps":true,"defaults":{"level":2}'
for n in qbatch qflow qcrawl; do equal "2: $n is queued behind the running job" "$(of "$n" .state)" queued; done

for n in qbatch qflow qcrawl; do
    wait_end "$n"
    within "2: $n ends within seconds of its deadline" "$(lag "$n")" 0 10000
done
equal "2: and the running job was still running then" "$(of block .state)" running
for n in block ufetch; do wait_end "$n"; done
blocked="$(ms "$(of block .finished_at)")"
for n in qbatch qflow qcrawl; do
    equal "2: $n ended before the job that held the slot" "$([ "$(ms "$(of "$n" .finished_at)")" -lt "${blocked}" ] && echo yes)" yes
done
equal "3: nothing of the queued jobs was asked of a site" "$(pages_seen | jq -c '[.[] | select(.host == "page-c.test" or .host == "page-d.test") | .url]')" '[]'
equal "4: the queued batch failed" "$(of qbatch '"\(.state) \(.items.total) \(.items.failed) \(.items.pending) \(.items.cancelled)"')" "failed 2 2 0 0"
equal "4: its items" "$(items_of qbatch)" "failed:expired: waiting | failed:expired: waiting"
equal "4: the queued flow failed" "$(of qflow .state)" failed
equal "4: its items" "$(items_of qflow)" "failed:expired: waiting | failed:expired: waiting"
equal "4: the queued crawl" "$(of qcrawl '"\(.state) \(.error) \(.crawl.ended) \(.items.total)"')" "failed expired: waiting expired 0"

caught 7 block /k2 40000
equal "7: the batch under way is partial" "$(of block .state)" partial
equal "7: its page under way was finished, the next not begun" "$(items_of block)" "succeeded:- | succeeded:- | failed:expired: waiting"
within "7: it ends within seconds of that page" "$(after_page block /k2 40000)" 0 15000
equal "7: /k3 was not asked" "$(asked /k3)" 0
call GET "/v1/jobs/${ID[block]}/items"
second="$(value '.items[1].request_id')"
call GET "/v1/results/${second}"
check "7: the result of the page under way holds the page" '.outcome == "ok" and (((.raw_body // "") + (.dom_html // "")) | contains("Page /k2"))'
caught 7 ufetch /f 74000
equal "7: the carried fetch under way succeeded" "$(of ufetch .state)" succeeded
within "7: its job ends within seconds of the page" "$(after_page ufetch /f 74000)" 0 15000
result_of ufetch
check "7: and its result holds the page" '.outcome == "ok" and (((.raw_body // "") + (.dom_html // "")) | contains("Page /f"))'
equal "7: k1, k2 and /f were asked once each" "$(asked /k1) $(asked /k2) $(asked /f)" "1 1 1"

# === 2: paused, and waiting in the scheduler =================================
note "=== round 2: paused and waiting"
setting KAGE__JOBS__MAX_RUNNING=8
recreate kage > /dev/null 2>&1
must ready 180

has_ended() { call GET "/v1/results/$1"; [ "$(value .state)" = finished ]; }
# prime <host>: one page, so that the site has its visitor and the next is far.
prime() {
    fetch "http://$1/page/100" 2
    # A browser that has to start can take longer than the wall time of 5 s.
    if [ "${STATUS}" = 202 ]; then
        primed="$(value .id)"
        until_true 45 "the first page of $1 is read" has_ended "${primed}"
        call GET "/v1/results/${primed}"
    fi
    must check "setup: $1 has its visitor" '.outcome == "ok"'
    equal "setup: the log of $1 sees a request" "$(host_pages "$1")" 1
}
# held_and_parked <prefix> <held host> <parked host>: a batch, a flow, a crawl
# with its sitemap and a carried fetch on each.
held_and_parked() {
    local prefix host
    prime "$2"
    prime "$3"
    for prefix in "$1w:$2" "$1p:$3"; do
        host="${prefix#*:}"
        prefix="${prefix%%:*}"
        submit "${prefix}batch" "\"type\":\"batch\",\"urls\":[\"http://${host}/page/1\",\"http://${host}/page/2\"],\"defaults\":{\"level\":2}"
        submit "${prefix}flow" "\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"http://${host}/page/3\"}]"
        submit "${prefix}crawl" "\"type\":\"crawl\",\"seeds\":[\"http://${host}/page/4\"],\"use_sitemaps\":true,\"defaults\":{\"level\":2}"
        carried "${prefix}fetch" "http://${host}/page/5"
    done
}
# phases <prefix>: waits until the parked ones are paused, and says where all stand.
phases() {
    local n
    for n in batch flow crawl fetch; do
        view "$1w${n}"
        if [ "$(value .state)" = running ]; then pass "setup: $1w${n} is waiting, not paused"; else not_met "$1w${n} waiting in the scheduler (it is $(value '"\(.state) \(.paused | tojson)"'))"; fi
    done
    for n in batch flow crawl fetch; do
        until_true 8 "$1p${n} is paused" is_state "$1p${n}" paused
        show "$1w${n}"
        show "$1p${n}"
    done
}
# judge <prefix> <n of the waiting> <n of the paused> <waited-for of the waiting, a regex>
# The jobs have ended. What each says.
judge() {
    local kind letter want n said
    for letter in w p; do
        if [ "${letter}" = w ]; then n="$2" want="$4"; else n="$3" want=no_persona; fi
        for kind in batch flow; do
            equal "$n: $1${letter}${kind} failed" "$(of "$1${letter}${kind}" .state)" failed
            said="$(items_of "$1${letter}${kind}")"
            equal "$n: $1${letter}${kind}: two items, failed, expired: ${want} (${said})" \
                "$([[ "${said}" =~ ^failed:expired:\ (${want})\ \|\ failed:expired:\ (${want})$ ]] && echo yes)" yes
        done
        equal "$n: $1${letter}crawl failed, expired" "$(of "$1${letter}crawl" '"\(.state) \(.error) \(.crawl.ended)"')" "failed expired: waiting expired"
        said="$(items_of "$1${letter}crawl")"
        equal "$n: every item of $1${letter}crawl says expired (${said})" \
            "$(view "$1${letter}crawl" > /dev/null; call GET "/v1/jobs/${ID[$1${letter}crawl]}/items"; value 'all(.items[]; .state == "failed" and ((.error // "") | startswith("expired: ")))')" true
        equal "$n: $1${letter}fetch failed" "$(of "$1${letter}fetch" .state)" failed
        expired_result "$n" "$1${letter}fetch" "${want}"
    done
}
held_and_parked r try-a.test try-b.test
phases r
for n in rwbatch rwflow rwcrawl rwfetch; do
    wait_end "$n"
    within "6: $n ends within seconds of its deadline" "$(lag "$n")" 0 10000
done
for n in rpbatch rpflow rpcrawl rpfetch; do
    wait_end "$n"
    within "5: $n ends within seconds of its deadline" "$(lag "$n")" 0 10000
done
judge r 6 5 waiting
equal "6: no page of the held site was asked but the first" "$(host_pages try-a.test)" 1
equal "5: nor of the parked one" "$(host_pages try-b.test)" 1
note "try-a: $(served try-a.test | grep ' GET ' | cut -d' ' -f2-3 | tr '\n' ' ')"
note "try-b: $(served try-b.test | grep ' GET ' | cut -d' ' -f2-3 | tr '\n' ' ')"

# === 3: a flow, a crawl and a sitemap under way ===============================
note "=== round 3: under way"
slow page-e.test /g1 40000
slow page-e.test /g2 40000
slow page-f.test /s1 40000 '<a href=/s2>the second page of this site</a>'
slow page-f.test /s2 40000 '<a href=/s3>the third page of this site</a>'
slow page-f.test /s3 0
for n in 1 2 3; do
    page "{\"host\":\"other.qa.test\",\"path\":\"/map${n}.xml\",\"delay_ms\":35000,\"headers\":{\"content-type\":\"application/xml\"},\"body\":\"<?xml version='1.0' encoding='UTF-8'?><urlset xmlns='http://www.sitemaps.org/schemas/sitemap/0.9'><url><loc>http://other.qa.test:8091/m${n}</loc></url></urlset>\"}"
done
submit umap "\"type\":\"crawl\",\"seeds\":[\"http://other.qa.test:8091/start\"],\"sitemaps\":[\"http://other.qa.test:8091/map1.xml\",\"http://other.qa.test:8091/map2.xml\",\"http://other.qa.test:8091/map3.xml\"],\"defaults\":{${UW}}"
submit uflow '"type":"flow","level":2,"max_retries":0,"timeout_ms":250000,"actions":[{"action":"goto","url":"http://page-e.test:8091/g1","timeout_ms":100000},{"action":"goto","url":"http://page-e.test:8091/g2","timeout_ms":100000}]'
submit ucrawl "\"type\":\"crawl\",\"seeds\":[\"http://page-f.test:8091/s1\"],\"defaults\":{${UW}}"
for n in uflow ucrawl umap; do wait_end "$n"; done
note "asked: $(pages_seen | jq -c '[.[] | select(.host == "page-e.test" or .host == "page-f.test" or .host == "other.qa.test") | [.at[11:19], .host, .url]]')"

caught 7 uflow /g2 40000
equal "7: the flow under way succeeded" "$(of uflow .state)" succeeded
equal "7: all its items" "$(items_of uflow)" "succeeded:- | succeeded:- | succeeded:-"
within "7: it ends within seconds of the page" "$(after_page uflow /g2 40000)" 0 15000
caught 8 ucrawl /s2 40000
equal "8: the crawl under way" "$(of ucrawl '"\(.state) \(.error) \(.crawl.ended)"')" "partial expired: waiting expired"
equal "8: what it read is kept, and no other item" "$(items_of ucrawl)" "succeeded:- | succeeded:-"
equal "8: the page its last one linked was not asked" "$(asked /s3)" 0
within "8: it ends within seconds of the page" "$(after_page ucrawl /s2 40000)" 0 15000
caught 9 umap /map2.xml 35000
equal "9: the crawl with its sitemap under way" "$(of umap '"\(.state) \(.error) \(.crawl.ended) \(.items.total)"')" "failed expired: waiting expired 0"
equal "9: map1, map2 once, map3 never" "$(asked /map1.xml) $(asked /map2.xml) $(asked /map3.xml)" "1 1 0"
equal "9: no page asked" "$(asked /m1) $(asked /m2) $(asked /start)" "0 0 0"
within "9: it ends within seconds of the sitemap" "$(after_page umap /map2.xml 35000)" 0 15000

# down_and_up <names...>: wait past every deadline with the server down, start
# it, and measure from when it answers.
down_and_up() {
    local last=0 n d
    for n in "$@"; do
        d="$(sql "SELECT (extract(epoch FROM deadline) * 1000)::bigint FROM jobs WHERE id = '${ID[$n]}'")"
        if [ "${d}" -gt "${last}" ]; then last="${d}"; fi
        equal "setup: $n has not ended when the server is gone" "$(sql "SELECT finished_at IS NULL FROM jobs WHERE id = '${ID[$n]}'")" t
    done
    until_true 120 "every deadline is past" past "$((last + 3000))"
    svc start kage > /dev/null 2>&1
    until_true 120 "the server answers again" curl --silent --fail --max-time 2 "$(base)/readyz"
    READY_AT="$(now_ms)"
}
past() { [ "$(now_ms)" -ge "$1" ]; }
after_ready() { view "$1"; echo $(($(ms "$(value .finished_at)") - READY_AT)); }

# === 4: stopped over the deadline ============================================
note "=== round 4: the server stopped over the deadline"
held_and_parked s try-c.test try-d.test
phases s
SET=(swbatch swflow swcrawl swfetch spbatch spflow spcrawl spfetch)
svc stop kage > /dev/null 2>&1
note "kage exited with $(exit_code kage)"
down_and_up "${SET[@]}"
for n in "${SET[@]}"; do
    wait_end "$n"
    within "11: $n ends within seconds of the restart" "$(after_ready "$n")" -10000 12000
done
judge s 11 11 'waiting|shutting_down'
equal "11: no page of the stopped server's held site but the first" "$(host_pages try-c.test)" 1
equal "11: nor of the parked one" "$(host_pages try-d.test)" 1

# === 5: killed over the deadline =============================================
note "=== round 5: the server killed over the deadline"
held_and_parked k try-e.test try-f.test
slow page-a.test /u1 40000
slow page-a.test /u2 0
slow page-b.test /u3 40000
slow page-c.test /u4 40000
submit kbatch "\"type\":\"batch\",\"urls\":[\"http://page-a.test:8091/u1\",\"http://page-a.test:8091/u2\"],\"defaults\":{${UW}}"
submit kflow '"type":"flow","level":2,"max_retries":0,"actions":[{"action":"goto","url":"http://page-b.test:8091/u3","timeout_ms":100000}]'
carried kfetch http://page-c.test:8091/u4 '"max_retries":0,"timeout_ms":100000'
phases k
all_under_way() { [ "$(asked /u1)" -ge 1 ] && [ "$(asked /u3)" -ge 1 ] && [ "$(asked /u4)" -ge 1 ]; }
must until_true 25 "three pages are under way" all_under_way
SET=(kwbatch kwflow kwcrawl kwfetch kpbatch kpflow kpcrawl kpfetch kbatch kflow kfetch)
svc kill kage > /dev/null 2>&1
note "at the kill: $(sql "SELECT j.id, j.state, i.seq, i.state FROM jobs j JOIN job_items i ON i.job_id = j.id WHERE j.id IN ('${ID[kbatch]}','${ID[kflow]}','${ID[kfetch]}') ORDER BY 1, 3" | tr '\n' ' ')"
down_and_up "${SET[@]}"
for n in "${SET[@]}"; do
    wait_end "$n"
    within "11: $n ends within seconds of the restart" "$(after_ready "$n")" -10000 12000
done
judge k 11 11 waiting
equal "11: the killed batch failed" "$(of kbatch .state) $(items_of kbatch)" "failed failed:expired: waiting | failed:expired: waiting"
equal "11: the killed flow failed" "$(of kflow .state) $(items_of kflow)" "failed failed:expired: waiting | failed:expired: waiting"
equal "11: the killed fetch failed" "$(of kfetch .state) $(items_of kfetch)" "failed failed:expired: waiting"
expired_result 11 kfetch waiting
equal "11: nothing was asked again after the restart" "$(asked /u1) $(asked /u2) $(asked /u3) $(asked /u4)" "1 0 1 1"
equal "11: no page of the killed server's held site but the first" "$(host_pages try-e.test)" 1
equal "11: nor of the parked one" "$(host_pages try-f.test)" 1

# === 12 and 13 ===============================================================
note "=== webhooks and books"
for n in "${HOOKED[@]}"; do
    until_true 60 "the end event of $n is delivered or given up" hooks_done "$n"
    view "$n"
    state="$(value .state)"
    events="$(value '[.webhook.deliveries[] | select(.type != "job.progress") | .type] | join(",")')"
    case "${state}" in
    failed) equal "12: $n (failed) sent one end event" "${events}" job.failed ;;
    succeeded) equal "12: $n (succeeded) sent one end event" "${events}" job.completed ;;
    *) note "12: $n is ${state} and sent: ${events}" ;;
    esac
done
equal "13: no site was asked for /robots.txt" "$( (pages_seen | jq -r '.[].url'; for h in a b c d e f; do served "try-${h}.test"; done) | grep -c '/robots.txt')" 0
books
finish
