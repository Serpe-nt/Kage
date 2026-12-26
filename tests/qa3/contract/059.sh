#!/usr/bin/env bash
# try: a flow cancelled in a type, a scroll, a wait, a dwell and before its first click: no later step, the persona free
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

TEXT='the old lamp on the table by the window gave a warm light and the cat slept under it while the rain ran down the glass and nobody said a word for long'
LEN=${#TEXT}

# The page keeps its own record in localStorage (every key, button, wheel
# notch, input and a beat a second), and tells the site once a second where it
# stands. The record is read afterwards by the same persona, in its session.
cat > "${OUT}/form.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>Notes</title>
<button id="after" style="position:fixed;right:20px;top:20px;width:160px;height:50px">Send it</button>
<h1>A page for notes</h1><p>Write what you would like to keep.</p>
<p><textarea id="f" rows="8" cols="60"></textarea></p>
<div style="height:500000px"><p>The rest of the page is long.</p></div>
<script>
var P = "__P__", rec = [], n = 0, f = document.getElementById("f");
function say(u) { fetch(P + u, { cache: "no-store", keepalive: true }).catch(function () {}); }
function keep(k, v) { rec.push([k, Date.now(), v]); localStorage.setItem("rec:" + P, JSON.stringify(rec)); }
addEventListener("keydown", function (e) { keep("kd", e.key); }, true);
addEventListener("mousedown", function (e) { keep("md", e.target.id || e.target.tagName); }, true);
addEventListener("wheel", function () { keep("wh", Math.round(scrollY)); }, { capture: true, passive: true });
f.addEventListener("input", function () { keep("in", f.value.length); });
document.getElementById("after").addEventListener("click", function () { say("/after"); });
keep("load", 0);
setInterval(function () { n += 1; keep("beat", n); say("/beat?n=" + n + "&len=" + f.value.length + "&y=" + Math.round(scrollY)); }, 1000);
</script>
HTML
cat > "${OUT}/record.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>Record</title><h1>What the page kept</h1><pre id="r"></pre>
<script>document.getElementById("r").textContent = localStorage.getItem("rec:__P__") || "[]";</script>
HTML

now() { date +%s%3N; }

# program <path> <delay of the form in ms>
program() {
    local name delay
    for name in form record next after beat; do
        delay=0
        [ "${name}" != form ] || delay="$2"
        case "${name}" in
        form | record) sed "s#__P__#$1#g" "${OUT}/${name}.html" > "${OUT}/body.html" ;;
        *) echo '<!doctype html><title>Next</title><h1>The next page</h1><p>Nothing more to do here.</p>' > "${OUT}/body.html" ;;
        esac
        page "$(jq -nc --arg path "$1/${name}" --rawfile body "${OUT}/body.html" --argjson d "${delay}" '{path: $path, body: $body, delay_ms: $d}')"
    done
}

# The site's own word: asked_at <url>, ms of the first request for it.
asked_at() { jq -r --arg u "$1" '[.[] | select(.url == $u) | (((.at[0:19] + "Z") | fromdate) * 1000 + (.at[20:23] | tonumber))] | first // 0' <<< "$(pages_seen)"; }
# beat_reached <path> <n|len|y> <at least>
beat_reached() {
    jq -e --arg p "$1/beat?" --arg re "[?&]$2=(?<v>[0-9]+)" --argjson min "$3" \
        'any(.[]; (.url | startswith($p)) and ((.url | capture($re) | .v | tonumber) >= $min))' <<< "$(pages_seen)"
}
form_asked() { [ "$(asked "$1/form")" -ge 1 ]; }
# rec <jq over the record> [--argjson ...]
rec() { local q="$1"; shift; jq -r "$@" "${q}" <<< "${REC}" 2> /dev/null; }

# read_record <session> <site> <path>: a fetch at level 3 in the session, at
# once. Leaves BODY (its result) and REC (the old page's record).
read_record() {
    local rid jid
    CALL_LIMIT=200 fetch "$2$3/record" 3 "\"session_id\":\"$1\",\"timeout_ms\":120000,\"behavior\":{\"scroll_depth\":0,\"dwell_ms\":2000}"
    if [ "${STATUS}" = 202 ]; then
        note "the fetch after the cancel was carried on as a job (202)"
        rid="$(value .id)" jid="$(value .job_id)"
        job_end "${jid}" 200
        call GET "/v1/results/${rid}"
    fi
    REC="$(value '.dom_html | capture("<pre id=\"r\">(?<r>[^<]*)</pre>") | .r')"
    [ -n "${REC}" ] || REC='null'
}

# session <id> <engine>
session() {
    call POST /v1/sessions "{\"id\":\"$1\",\"persona\":{\"engines\":[\"$2\"]}}"
    expect 201 "$1: a session on $2"
}
# flow <session> <dwell ms> <actions json>
flow() {
    job "$(jq -nc --arg s "$1" --argjson d "$2" --argjson a "$3" \
        '{type: "flow", level: 3, session_id: $s, max_retries: 0, timeout_ms: 90000, behavior: {dwell_ms: $d, typos: false}, actions: $a}')"
}
# actions <url> <the step under test, or ''>: goto, that step, a click, a goto.
actions() {
    jq -nc --arg u "$1" --argjson s "${2:-null}" \
        '[{action: "goto", url: "\($u)/form"}] + (if $s == null then [] else [$s] end)
         + [{action: "click", selector: "#after"}, {action: "goto", url: "\($u)/next"}]'
}

dump() { # <engine>
    echo "----- record (end)"; tail -c 1500 <<< "${REC}"; echo
    echo "----- the site was asked (but the beats)"; jq -r '.[] | select(.url | contains("/beat?") | not) | "\(.at) \(.method) \(.host)\(.url)"' <<< "$(pages_seen)" | tail -n 15
    echo "----- kage"; klog kage | grep -E '"(WARN|ERROR)"| WARN | ERROR |cancel|context_busy' | tail -n 20
    echo "----- browser-$1"; klog "browser-$1" | tail -n 20
}

# --- the ordinary case ----------------------------------------------------

ordinary() { # <engine>
    local e="$1" p="/059/$1/ok" site=http://page-f.test:8091 sid="s059-$1-ok" a
    echo "==> ${e}: the flow with every kind of step, not cancelled"
    program "${p}" 0
    session "${sid}" "${e}"
    a="$(jq -nc --arg u "${site}${p}" '[{action: "goto", url: "\($u)/form"},
        {action: "type", selector: "#f", text: "a short note"},
        {action: "scroll", depth: 0.002},
        {action: "wait_for", ms: 500},
        {action: "click", selector: "#after"},
        {action: "goto", url: "\($u)/next"}]')"
    flow "${sid}" 2000 "${a}"
    must expect 201 "${e} ordinary: the flow is taken"
    job_end "${JOB}" 250
    must check "${e} ordinary: it succeeded" '.state == "succeeded"'
    equal "${e} ordinary: the click reached the site" "$(asked "${p}/after")" 1
    equal "${e} ordinary: the page after it was asked for" "$(asked "${p}/next")" 1
    read_record "${sid}" "${site}" "${p}"
    must check "${e} ordinary: a fetch in the session reads the record" '.outcome == "ok"'
    must equal "${e} ordinary: the record has the text and the click" \
        "$(rec '[any(.[]; .[0] == "in" and .[2] == 12), any(.[]; .[0] == "md" and .[2] == "after")] | all')" true
    call DELETE "/v1/sessions/${sid}"
}

# --- a cancel -------------------------------------------------------------

# cancel_in <engine> <part> <site> <dwell ms> <step or ''> <page delay ms> <free within s>
cancel_in() {
    local e="$1" part="$2" site="$3" dwell="$4" step="$5" delay="$6" within="$7"
    local p="/059/$1/$2" sid="s059-$1-$2" what="$1 $2" failed_before="${_failed}"
    local t_cancel took_ms id free_at met=0 met_why last
    REC='null'
    echo "==> ${what}: cancelled"
    program "${p}" "${delay}"
    session "${sid}" "${e}"
    flow "${sid}" "${dwell}" "$(actions "${site}${p}" "${step}")"
    expect 201 "${what}: the flow is taken"
    [ -n "${JOB}" ] || return
    id="${JOB}"

    case "${part}" in
    type) until_true 120 "${what}: ten letters are typed" beat_reached "${p}" len 10 ;;
    scroll) until_true 120 "${what}: the page is scrolled 1000 px" beat_reached "${p}" y 1000 ;;
    wait) until_true 120 "${what}: the page has been open 10 s" beat_reached "${p}" n 10 ;;
    dwell) until_true 120 "${what}: the page has been open 4 s" beat_reached "${p}" n 4 ;;
    first) until_true 120 "${what}: the first page is on its way" form_asked "${p}" ;;
    esac
    if [ "${HELD}" != true ]; then
        call GET "/v1/jobs/${id}"; echo "${BODY:0:1500}"
        call POST "/v1/jobs/${id}/cancel"
        dump "${e}"
        return
    fi
    call GET "/v1/jobs/${id}"
    if [ "$(value .state)" != running ]; then
        not_met "${what}: the job was not running at the cancel (${BODY:0:600})"
        dump "${e}"
        return
    fi

    t_cancel="$(now)"
    call POST "/v1/jobs/${id}/cancel"
    expect 200 "${what}: the cancel is taken"
    check "${what}: the answer says a cancel was asked for" '.cancel_requested == true'
    job_end "${id}" 150
    took_ms=$(($(now) - t_cancel))
    local ended="${BODY}"
    # At once, while the step under way may still run.
    read_record "${sid}" "${site}" "${p}"
    local after="${BODY}"
    free_at="$(asked_at "${p}/record")"

    # Was the middle met?
    case "${part}" in
    type)
        last="$(rec '[.[] | select(.[0] == "in" and .[1] <= $t) | .[2]] | last // 0' --argjson t "${t_cancel}")"
        met_why="${last:-?} of ${LEN} letters stood there at the cancel"
        if [ "${last:-0}" -gt 0 ] && [ "${last:-0}" -lt "${LEN}" ]; then met=1; fi
        ;;
    scroll)
        last="$(rec '[.[] | select(.[0] == "wh" and .[1] <= $t)] | (last // [0, 0, 0]) | .[1]' --argjson t "${t_cancel}")"
        met_why="the last wheel notch before the cancel came $((t_cancel - ${last:-0})) ms before it"
        if [ "${last:-0}" -gt 0 ] && [ $((t_cancel - last)) -lt 8000 ]; then met=1; fi
        ;;
    wait)
        last="$(rec '[.[] | select(.[0] == "load") | .[1]] | first // 0')"
        met_why="the cancel came $((t_cancel - ${last:-0})) ms after the load, the wait is 30 s"
        if [ "${last:-0}" -gt 0 ] && [ $((t_cancel - last)) -lt 28000 ]; then met=1; fi
        ;;
    dwell)
        last="$(rec '[.[] | select(.[0] == "md" and .[1] <= $t)] | length' --argjson t "${t_cancel}")"
        met_why="${last:-?} buttons were pressed before the cancel"
        if [ "${last}" = 0 ] && [ "$(rec 'any(.[]; .[0] == "load")')" = true ]; then met=1; fi
        ;;
    first)
        last="$(asked_at "${p}/form")"
        met_why="the cancel came $((t_cancel - last)) ms after the site was asked, it answers after ${delay} ms"
        if [ "${last}" -gt 0 ] && [ $((t_cancel - last)) -lt "${delay}" ]; then met=1; fi
        ;;
    esac
    note "${what}: ${met_why}"

    # The persona.
    check "${what}: the fetch of the same persona right after is read, in one attempt" \
        '.outcome == "ok" and (.attempts | length) == 1' "${after}"
    check "${what}: and the record came with it" 'type == "array"' "${REC}"
    note "${what}: the job ended $((took_ms)) ms after the cancel (to a second), the next page was asked $((free_at - t_cancel)) ms after it"

    if [ "${met}" -ne 1 ]; then
        not_met "${what}: the step was not under way at the cancel (${met_why})"
    else
        check "${what}: the job is cancelled" '.state == "cancelled"' "${ended}"
        equal "${what}: without waiting for the step (within 12 s)" "$([ "${took_ms}" -le 12000 ] && echo yes || echo "${took_ms} ms")" yes
        equal "${what}: the persona is free once the step is over (within ${within} s)" \
            "$([ "${free_at}" -gt 0 ] && [ $((free_at - t_cancel)) -le $((within * 1000)) ] && echo yes || echo "$((free_at - t_cancel)) ms")" yes

        # No later step: neither on the page nor at the site.
        equal "${what}: the button of the next step was never pressed (the page's record)" "$(rec '[.[] | select(.[0] == "md" and .[2] == "after")] | length')" 0
        equal "${what}: no button at all went down after the cancel" "$(rec '[.[] | select(.[0] == "md" and .[1] > $t)] | length' --argjson t "${t_cancel}")" 0
        equal "${what}: the click's request never came" "$(asked "${p}/after")" 0
        equal "${what}: the next page was never asked for" "$(asked "${p}/next")" 0
        equal "${what}: the first page was asked for once" "$(asked "${p}/form")" 1
        equal "${what}: nothing was done on the old page once the persona had its next one" \
            "$(rec '[.[] | select((.[0] == "kd" or .[0] == "md" or .[0] == "wh" or .[0] == "in") and .[1] > $f)] | length' --argjson f "${free_at}")" 0
        equal "${what}: the old page's script stopped too (no beat 5 s after the next page)" \
            "$(jq --arg p "${p}/beat?" --argjson f "${free_at}" '[.[] | select((.url | startswith($p)) and ((((.at[0:19] + "Z") | fromdate) * 1000) > $f + 5000))] | length' <<< "$(pages_seen)")" 0

        # The step under way is finished.
        case "${part}" in
        type)
            equal "${what}: the step under way is finished: the whole text stands there" \
                "$(rec '[.[] | select(.[0] == "in") | .[2]] | last // 0')" "${LEN}"
            equal "${what}: and no key beyond it" "$(rec '[.[] | select(.[0] == "kd" and (.[2] | length) == 1)] | length')" "${LEN}"
            ;;
        scroll)
            note "${what}: $(rec '[.[] | select(.[0] == "wh" and .[1] > $t)] | "\(length) wheel notches after the cancel, the last \(if length > 0 then (last[1] - $t) else 0 end) ms after it"' --argjson t "${t_cancel}")"
            equal "${what}: the step under way is finished: the wheel turned on after the cancel" \
                "$(rec 'any(.[]; .[0] == "wh" and .[1] > $t)' --argjson t "${t_cancel}")" true
            ;;
        *)
            note "${what}: the old page's last beat came $(rec '([.[] | select(.[0] == "beat") | .[1]] | max // $t) - $t' --argjson t "${t_cancel}") ms after the cancel"
            ;;
        esac

        # The job, its items, its request.
        call GET "/v1/jobs/${id}/items"
        local items="${BODY}" rid end
        check "${what}: every item is cancelled" '(.items | length) > 0 and all(.items[]; .state == "cancelled")' "${items}"
        check "${what}: no step is reported as run" 'all(.items[]; .step.ok != true)' "${items}"
        rid="$(sql "SELECT id FROM requests WHERE job_id = '${id}'" | head -n 1)"
        end=$((SECONDS + 150))
        while call GET "/v1/results/${rid}" && [ "${STATUS}" = 202 ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
        expect 200 "${what}: the flow's request has ended"
        check "${what}: it says provider_error, cancelled, with its one attempt" \
            '.outcome == "provider_error" and .reason == "cancelled" and (.attempts | length) == 1'
        equal "${what}: the database has one attempt of the job" \
            "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${id}'")" 1
        if [ "${part}" = type ]; then
            call POST "/v1/jobs/${id}/cancel"
            expect 200 "${what}: a second cancel is taken"
            check "${what}: and changes nothing" '.state == "cancelled" and .finished_at == (.was | fromjson | .finished_at)' \
                "$(jq -c --arg was "${ended}" '. + {was: $was}' <<< "${BODY}" 2> /dev/null)"
        fi
    fi
    if [ "${_failed}" -gt "${failed_before}" ]; then
        echo "----- the job"; head -c 1500 <<< "${ended}"; echo
        echo "----- the fetch after"; jq -c 'del(.dom_html)' <<< "${after}" 2> /dev/null | head -c 2500; echo
        call GET "/v1/jobs/${id}/items"; echo "----- items"; head -c 2500 <<< "${BODY}"; echo
        dump "${e}"
    fi
    call DELETE "/v1/sessions/${sid}"
}

for engine in chromium firefox; do
    ordinary "${engine}"
    cancel_in "${engine}" type http://page-a.test:8091 2000 "$(jq -nc --arg t "${TEXT}" '{action: "type", selector: "#f", text: $t, timeout_ms: 80000}')" 0 60
    cancel_in "${engine}" scroll http://page-b.test:8091 2000 '{"action":"scroll","depth":1,"timeout_ms":30000}' 0 55
    cancel_in "${engine}" wait http://page-c.test:8091 2000 '{"action":"wait_for","ms":30000,"timeout_ms":40000}' 0 55
    cancel_in "${engine}" dwell http://page-d.test:8091 30000 '' 0 80
    cancel_in "${engine}" first http://page-e.test:8091 2000 '' 10000 45
done
finish
