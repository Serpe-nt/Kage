#!/usr/bin/env bash
# try: a server killed or stopped at 15 moments of a flow that sends a form, with a flow that only reads beside it
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/070.md. Round 0
# is not stopped: it shows that the witness sees a form that came and reads 0
# for one that did not. The moments hang on what the fixture site has been
# asked, plus a time drawn from the seed below (QA3_SEED=n draws them again).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
KIND_FLIP=$((RANDOM % 2))
ENGINE_FLIP=$((RANDOM % 2))
note "seed ${SEED}"

up KAGE__JOBS__LEASE=8s KAGE__JOBS__WIND_DOWN=3s || exit 3
serve try-a.test "${HERE}/site.mjs" || exit 3
serve try-b.test "${HERE}/site.mjs" || exit 3
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

A=http://try-a.test
B=http://try-b.test
now() { date -u "${@}" +%Y-%m-%dT%H:%M:%S.%3NZ; }
hook="\"webhook\":{\"url\":\"${HOOKS}/070\",\"secret\":\"${HOOK_SECRET}\"}"

# acting <round> <engine>: ten steps, the sixth of which sends the form.
acting() {
    cat <<J
{"type":"flow","level":2,"persona":{"engines":["$2"]},${hook},"actions":[
{"action":"goto","url":"${A}/page/1?ms=2000&r=$1"},
{"action":"wait_for","selector":"#here"},
{"action":"goto","url":"${A}/form?ms=2000&sent=5000&r=$1"},
{"action":"type","selector":"#name","text":"mk$1z"},
{"action":"select","selector":"#kind","value":"b"},
{"action":"click","selector":"#send"},
{"action":"wait_for","selector":"#sent"},
{"action":"goto","url":"${A}/page/2?ms=2000&r=$1"},
{"action":"extract"},
{"action":"wait_for","ms":1000}]}
J
}
# reading <round> <engine>: eight steps, none of which acts.
reading() {
    cat <<J
{"type":"flow","level":2,"persona":{"engines":["$2"]},${hook},"actions":[
{"action":"goto","url":"${B}/page/1?ms=2500&r=$1"},
{"action":"wait_for","selector":"#here"},
{"action":"goto","url":"${B}/page/2?ms=2500&r=$1"},
{"action":"scroll","depth":1},
{"action":"extract"},
{"action":"goto","url":"${B}/page/3?ms=2500&r=$1"},
{"action":"wait_for","ms":1500},
{"action":"screenshot"}]}
J
}

# seen <name> <regex>: how many lines of that site's own log match.
seen() { served "$1" | grep -c -E -- "$2"; }
# wait_seen <regex> <more than> : until try-a's log has more such lines.
wait_seen() {
    local end=$((SECONDS + 90))
    while [ "$(seen try-a.test "$1")" -le "$2" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 0.2
    done
}
forms_of() { jq --arg m "name=mk$2z&" '[.[] | select(.method == "POST" and (.body | startswith($m)))] | length' <<< "$1"; }
# most <log> <round>: how often the most asked page of that round was asked.
most() { jq --arg r "r=$2" '[.[] | select(.url | endswith("&" + $r)) | .url] | group_by(.) | map(length) | max // 0' <<< "$1"; }
# meanwhile <log> <round> <from> <to>: pages of that round asked in between.
meanwhile() {
    jq -c --arg r "r=$2" --arg from "$3" --arg to "$4" \
        '[.[] | select((.url | endswith("&" + $r)) and .at > $from and .at < $to) | [.at, .method, .url]]' <<< "$1"
}
# look <job>: leaves J (the job), I (its items), R (the last item's result).
look() {
    call GET "/v1/jobs/$1"; J="${BODY}"
    call GET "/v1/jobs/$1/items?limit=50"; I="${BODY}"
    local rid
    rid="$(jq -r '.items[-1].request_id // empty' <<< "${I}")"
    R='{}'
    if [ -n "${rid}" ]; then call GET "/v1/results/${rid}"; R="${BODY}"; fi
}
told() { jq -c '.items | map([.seq, .state, .step.action, .step.ok, .outcome, .error, (.request_id != null)])' <<< "${I}"; }
attempts() { jq -c '[(.attempts // [])[] | [.n, .outcome, .reason]]' <<< "${R}"; }

# --- round 0: not stopped ---------------------------------------------------

echo "==> round 0: both flows, the server left alone"
r=89
for engine in chromium firefox; do
    r=$((r + 1))
    job "$(acting "${r}" "${engine}")"; first="${JOB}"
    job "$(reading "${r}" "$([ "${engine}" = chromium ] && echo firefox || echo chromium)")"; second="${JOB}"
    job_end "${first}" 240
    look "${first}"
    note "acting (${engine}): $(told)"
    equal "3 (round 0, ${engine}): the flow that acts succeeds" "$(jq -r .state <<< "${J}")" succeeded
    equal "3 (round 0, ${engine}): all 11 of its items succeeded" "$(jq '.items | length == 11 and all(.state == "succeeded")' <<< "${I}")" true
    log="$(get "${A}/__log")"
    equal "1 (round 0, ${engine}): the witness saw its form once" "$(forms_of "${log}" "${r}")" 1
    equal "1 (round 0, ${engine}): the form carried what was typed and chosen" \
        "$(jq -r --arg m "name=mk${r}z&" '[.[] | select(.method == "POST" and (.body | startswith($m))) | .body] | join(" ")' <<< "${log}")" "name=mk${r}z&kind=b"
    job_end "${second}" 240
    look "${second}"
    equal "4 (round 0, ${engine}): the flow that reads succeeds" "$(jq -r .state <<< "${J}")" succeeded
done
equal "1 (round 0): the witness reads 0 for a form nobody sent" "$(forms_of "$(get "${A}/__log")" 999)" 0

# --- the fifteen moments ------------------------------------------------------

# what the acting flow has been asked for, then a time between two, in ms
MOMENTS=(
    'job 0 1000' 'page1 0 1800' 'page1 2200 4500' 'form 0 1800' 'form 2100 3500'
    'form 4000 6000' 'form 6000 8000' 'post 0 200' 'post 800 4500' 'post 5200 7000'
    'page2 0 1800' 'page2 2100 4000' 'form 2500 9000' 'post 0 7000' 'page1 0 20000'
)
cut_unanswered=0 cut_unacted=0 cut_reading=0 rounds=()

n=0
for moment in "${MOMENTS[@]}"; do
    n=$((n + 1))
    read -r trigger lo hi <<< "${moment}"
    offset=$((lo + RANDOM % (hi - lo + 1)))
    if (((n + KIND_FLIP) % 2 == 0)); then kind=kill; else kind=stop; fi
    if (((n + ENGINE_FLIP) % 2 == 0)); then engine=chromium other=firefox; else engine=firefox other=chromium; fi
    w="m${n} ${kind} ${trigger}+${offset}ms ${engine}"
    echo "==> ${w}"

    posts_before="$(seen try-a.test ' POST /send')"
    job "$(acting "${n}" "${engine}")"; first="${JOB}"
    job "$(reading "${n}" "${other}")"; second="${JOB}"
    if [ -z "${first}" ] || [ -z "${second}" ]; then fail "9 (${w}): both jobs were taken" "${STATUS} ${BODY}"; continue; fi
    rounds+=("${n}")

    came=0
    case "${trigger}" in
    job) ;;
    page1) wait_seen "GET /page/1\?ms=2000&r=${n}\$" 0 || came=1 ;;
    form) wait_seen "GET /form\?ms=2000&sent=5000&r=${n}\$" 0 || came=1 ;;
    post) wait_seen ' POST /send' "${posts_before}" || came=1 ;;
    page2) wait_seen "GET /page/2\?ms=2000&r=${n}\$" 0 || came=1 ;;
    esac
    [ "${came}" = 0 ] || not_met "${w}: the site was never asked for what the moment hangs on"
    sleep "$((offset / 1000)).$(printf '%03d' $((offset % 1000)))"

    call GET "/v1/jobs/${first}"
    state_at="$(value .state)"
    t0="$(now)"
    svc "${kind}" kage > /dev/null 2>&1
    gone="$(now)" edge="$(now -d '1 second')" answered_by="$(now -d '2 seconds ago')"
    # A window in which nothing may begin a step: watched, not waited for.
    sleep 4
    back="$(now)"
    svc start kage > /dev/null 2>&1
    until_true 120 "${w}: ready again" curl --silent --fail --max-time 3 "$(base)/readyz"

    job_end "${first}" 240
    job_end "${second}" 240
    loga="$(get "${A}/__log")"
    logb="$(get "${B}/__log")"

    # --- the flow that acts
    look "${first}"
    state="$(jq -r .state <<< "${J}")"
    reason="$(jq -r '.reason // "-"' <<< "${R}")"
    outcome="$(jq -r '.outcome // "-"' <<< "${R}")"
    forms="$(forms_of "${loga}" "${n}")"
    posted="$(jq --arg m "name=mk${n}z&" --arg t "${gone}" '[.[] | select(.method == "POST" and (.body | startswith($m)) and .at < $t)] | length' <<< "${loga}")"
    # A form page asked less than 2 s before the server was gone had not been answered.
    shown="$(jq --arg r "&r=${n}" --arg t "${answered_by}" '[.[] | select((.url | startswith("/form?")) and (.url | endswith($r)) and .at <= $t)] | length' <<< "${loga}")"
    pages="$(most "${loga}" "${n}")"
    note "stopped ${t0} .. ${gone}, job was ${state_at}; started ${back}"
    note "acting: ${state} ${outcome} ${reason}; forms ${forms} (${posted} before the server was gone); most asked page ${pages}; attempts $(attempts)"

    failed_before="${_failed}"
    equal "1 (${w}): the form came at most once" "$([ "${forms}" -le 1 ] && echo yes || echo "${forms}")" yes
    if [ "${state}" = succeeded ]; then
        equal "3 (${w}): a flow that succeeded sent its form exactly once" "${forms}" 1
        equal "3 (${w}): and all 11 of its items succeeded" "$(jq '.items | length == 11 and all(.state == "succeeded")' <<< "${I}")" true
        if [ "${pages}" -ge 2 ]; then cut_unacted=$((cut_unacted + 1)); fi
        equal "7 (${w}): no page was asked more than twice" "$([ "${pages}" -le 2 ] && echo yes || echo "${pages}")" yes
    elif [ "${reason}" = flow_acted ]; then
        if [ "${posted}" -ge 1 ]; then cut_unanswered=$((cut_unanswered + 1)); fi
        equal "3 (${w}): it had been shown the form, so it can have acted" "$([ "${shown}" -ge 1 ] && echo yes || echo no)" yes
        equal "2 (${w}): flow_acted goes with provider_error" "${outcome}" provider_error
        equal "2 (${w}): the job did not succeed and is over" "$(jq -r '.state | . == "failed" or . == "partial"' <<< "${J}")" true
        equal "2 (${w}): the last item says flow_acted" "$(jq -r '.items[-1].error' <<< "${I}")" flow_acted
        check "5 (${w}): no step is open, claimed ok or names a result" \
            '(.items | length) == 11 and (.items[:-1] | all(.state == "failed" and .step.ok != true and .request_id == null and .result == null))' "${I}"
        equal "7 (${w}): a flow that was not run again asked each page at most once" "$([ "${pages}" -le 1 ] && echo yes || echo "${pages}")" yes
    else
        fail "$([ "${shown}" -ge 1 ] && echo 2 || echo 3) (${w}): the flow ends succeeded or flow_acted" \
            "job ${J:0:600}"$'\n'"items $(told)"$'\n'"result ${R:0:900}"
    fi
    if [ "${kind}" = kill ]; then
        equal "6 (${w}): a killed server wrote no attempt as interrupted" "$(jq '[(.attempts // [])[] | select(.reason == "interrupted")] | length' <<< "${R}")" 0
    elif [ "${reason}" = flow_acted ]; then
        check "6 (${w}): a stopped server wrote the cut attempt" '[.attempts[] | select(.reason == "interrupted" and .outcome == "provider_error")] | length == 1' "${R}"
    fi
    begun="$(meanwhile "${loga}" "${n}" "${edge}" "${back}")"
    equal "8 (${w}): no page was asked while the server was gone (acting)" "${begun}" '[]'

    # --- the flow that reads
    look "${second}"
    rstate="$(jq -r .state <<< "${J}")"
    rpages="$(most "${logb}" "${n}")"
    note "reading: ${rstate} $(jq -r '.outcome // "-"' <<< "${R}") $(jq -r '.reason // "-"' <<< "${R}"); most asked page ${rpages}; attempts $(attempts)"
    equal "4 (${w}): the flow that reads succeeded" "${rstate}" succeeded
    check "4 (${w}): all 9 of its items succeeded" '(.items | length) == 9 and (.items | all(.state == "succeeded"))' "${I}"
    equal "4 (${w}): it never says flow_acted" "$(jq -r '.reason // "-"' <<< "${R}")" -
    equal "7 (${w}): no page was asked more than twice (reading)" "$([ "${rpages}" -le 2 ] && echo yes || echo "${rpages}")" yes
    equal "8 (${w}): no page was asked while the server was gone (reading)" "$(meanwhile "${logb}" "${n}" "${edge}" "${back}")" '[]'
    if [ "${rpages}" -ge 2 ] || [ "$(jq '[(.attempts // [])[] | select(.reason == "interrupted")] | length' <<< "${R}")" -ge 1 ]; then
        cut_reading=$((cut_reading + 1))
    fi

    if [ "${_failed}" -gt "${failed_before}" ] || [ "${rstate}" != succeeded ]; then
        note "items of the acting flow: $(look "${first}" && told)"
        note "items of the reading flow: $(look "${second}" && told)"
        note "Kage on these two jobs:"
        klog | grep -E "${first}|${second}|\"level\":\"(WARN|ERROR)\"" | tail -n 30 | cut -c 1-500 | sed 's/^/     | /'
    fi
done

# --- after everything --------------------------------------------------------

echo "==> what has to hold at the end"
books 600
loga="$(get "${A}/__log")"
late=''
for r in "${rounds[@]}"; do
    f="$(forms_of "${loga}" "${r}")"
    [ "${f}" -le 1 ] || late+="round ${r}: ${f} forms"$'\n'
done
equal "1: after everything came to rest, no form of any flow came twice" "${late}" ''
equal "7: /robots.txt was never asked" "$(($(seen try-a.test 'robots\.txt') + $(seen try-b.test 'robots\.txt')))" 0

note "caught: ${cut_unanswered} acting flows cut with the form sent, ${cut_unacted} run again before they acted, ${cut_reading} reading flows cut"
[ "${cut_unanswered}" -ge 1 ] || not_met "no flow was cut after its form had come"
[ "${cut_unacted}" -ge 1 ] || not_met "no flow that had not acted was cut and run again"
[ "${cut_reading}" -ge 1 ] || not_met "no flow that reads was cut"
finish
