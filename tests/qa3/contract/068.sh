#!/usr/bin/env bash
# try: a long flow in a session, a fetch of the same session sent while it runs, then a second key reading with the same persona; both engines
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# The promise. A session is one persona's, and a session's request waits for that persona (spec 11): the
# fetch sent during the flow is made after it, once, and neither is refused or doubled. Every request
# starts in a fresh tab of the persona's window: no page before the one it loads, no history, an empty
# session storage, and nothing a page opened outlives its request (spec 10.5, F96, F184). Cookies and
# local storage are the persona profile's and stay (spec 10.5, D6). Sessions are a key's own (runbook
# api.md), the persona handle differs between keys, Set-Cookie values are [redacted] (spec 16.5).
#
# The middle is met when the fetch is sent after the site got the flow's first page, the job says
# "running" and the flow's last request has not come. The flow's page really had what the fetch's page
# must not have: its own report says so (history, session storage, window.name), and so does the
# popup's (an opener). The second key meets "the same persona" when the site sees its page come from
# the same proxy (one persona per proxy).

dumped() {
    if [ -e "${OUT}/.failed" ] || [ "${_unmet}" -gt 0 ]; then
        echo "==> what the sites were asked (without the beats)"
        pages_seen | jq --compact-output '.[] | select(.url | contains("/beat") | not) | [.at, .from, .method, .host, .url, .headers.cookie, .body]' | tail -n 60 | cut -c 1-300
        echo "==> Kage: warnings and errors"
        klog kage | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-600
        for one in browser-chromium browser-firefox; do
            echo "==> ${one}: warnings and errors"
            klog "${one}" | grep -E '"level":"(warn|error)"|"level":(40|50)' | tail -n 20 | cut -c 1-600
        done
    fi
}
up || exit 3
trap dumped EXIT

other="$(stack key "${WORLD}" "second-$(date +%s%N)" "fetch,sessions" '"requests_per_minute":6000,"max_concurrent":32')"
if [ -z "${other}" ] || [ "${other}" = null ]; then
    _bench "no second key"
    exit 3
fi

WORDS='<p>This is a page that a person reads before going on. It has a few plain sentences, a heading and nothing that asks anyone to stop.</p>'
BIG='display:block;width:280px;height:80px;margin:24px;font-size:20px'

# html <tag> <markup> [script]: a page that reports what its tab holds under that tag, as it loads.
html() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Page $1</title>
<h1>Page $1</h1>${WORDS}
$2
<script>
function post(u, words) { var x = new XMLHttpRequest(); x.open('POST', u, false); x.send(words); }
function beat(who) { setInterval(function () { fetch('${P}/beat?p=' + who, { method: 'POST' }).catch(function () {}); }, 1000); }
post('${P}/report', JSON.stringify({ tag: '$1', hist: history.length, ss: Object.keys(sessionStorage),
  ls: localStorage.getItem('s068ls'), opener: window.opener !== null, name: window.name, ref: document.referrer }));
${3:-}
</script>
HTML
}
# program <path> <body> [Set-Cookie lines as a JSON array]
program() {
    page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" --argjson cookies "${3:-[]}" \
        '{path: $path, body: $body, headers: ({"content-type": "text/html; charset=utf-8"} + (if ($cookies | length) > 0 then {"set-cookie": $cookies} else {} end))}')" || exit 3
}

# reading of the site's log, taken into LOG
reported() { jq --compact-output --arg u "${P}/report" --arg t "$1" '[.[] | select(.url == $u) | .body | fromjson? | select(.tag == $t)] | last // {}' <<< "${LOG}"; }
times_asked() { asked "${P}/$1" "${LOG}"; }
came_from() { jq --raw-output --arg u "${P}/$1" '[.[] | select(.url == $u) | .from] | first // ""' <<< "${LOG}"; }
cookie_of() { jq --raw-output --arg u "${P}/$1" '[.[] | select(.url == $u) | .headers.cookie // ""] | first // ""' <<< "${LOG}"; }
referer_of() { jq --raw-output --arg u "${P}/$1" '[.[] | select(.url == $u) | .headers.referer // ""] | first // ""' <<< "${LOG}"; }
has() { case "$1" in *"$2"*) echo yes ;; *) echo no ;; esac; }
# beats_after <who> <page> <seconds>: the beats of that tab that came later than so long after that page was asked for.
beats_after() {
    jq --arg b "${P}/beat?p=$1" --arg u "${P}/$2" --argjson margin "$3" '
        def t: (.[0:19] + "Z" | fromdateiso8601) + ((.[20:23] | tonumber) / 1000);
        ([.[] | select(.url == $u) | .at | t] | first) as $from
        | if $from == null then "no such page" else [.[] | select(.url == $b) | select((.at | t) > $from + $margin)] | length end' <<< "${LOG}"
}
# clean <report> <what>: the page's tab holds nothing of another request's tab.
clean() {
    check "$2: the tab holds no page before its own (history.length 1)" '.hist == 1' "$1"
    check "$2: its session storage is empty" '.ss == []' "$1"
    check "$2: it has no opener" '.opener == false' "$1"
    check "$2: its window has no name" '.name == ""' "$1"
    check "$2: it has no referrer" '.ref == ""' "$1"
}

part() {
    local engine="$1" host="$2" a="s068-a-$1" url handle_a handle_b from_a base h0 flow_persona rid cookie after_report second state failed_before="${_failed}"
    P="/s068/${engine}"
    url="http://${host}:8091${P}"
    echo "==> ${engine}, at ${host}"

    for one in report beat done; do program "${P}/${one}" 'ok'; done
    program "${P}/base" "$(html base '')"
    program "${P}/one" "$(html one "<a id=\"next\" href=\"${P}/two\" style=\"${BIG}\">Read on</a>" \
        "sessionStorage.setItem('s068ss', 'flow'); localStorage.setItem('s068ls', 'flow'); window.name = 's068flow';")" \
        '["s068sid=flow-sid; Path=/", "s068keep=flow-keep; Path=/; Max-Age=3600", "s068http=flow-http; Path=/; Max-Age=3600; HttpOnly"]'
    program "${P}/two" "$(html two "<button id=\"pop\" style=\"${BIG}\">Open the receipt</button>" \
        "document.getElementById('pop').addEventListener('click', function () { window.open('${P}/popup', 's068pop'); });")"
    program "${P}/popup" "$(html popup '' "beat('pop');")"
    program "${P}/three" "$(html three "<button id=\"done\" style=\"${BIG}\">Finish</button>" \
        "beat('three'); document.getElementById('done').addEventListener('click', function () { post('${P}/done', 'done'); var p = document.createElement('p'); p.id = 'sent'; p.textContent = 'Sent.'; document.body.appendChild(p); });")"
    program "${P}/after" "$(html after '')" '["s068after=after-value; Path=/; Max-Age=3600"]'
    program "${P}/own" "$(html own '')"
    program "${P}/second" "$(html second '')" '["s068second=second-value; Path=/; Max-Age=3600"]'

    # --- the ordinary case
    call POST /v1/sessions "{\"id\":\"${a}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${host}\"}"
    expect 201 "${engine}: a session is opened"
    [ "${HELD}" = true ] || return 0
    handle_a="$(value .persona.id)"
    fetch "${url}/base" 2 "\"session_id\":\"${a}\""
    check "${engine}: the ordinary case: a fetch of the session is ok" '.outcome == "ok"'
    [ "${HELD}" = true ] || return 0
    LOG="$(pages_seen)"
    base="$(reported base)"
    h0="$(value .hist "${base}")"
    from_a="$(came_from base)"
    note "before the flow the tab of a fetch reports: ${base}"
    check "${engine}: before the flow the page reports, and has no local storage of the flow's" '.tag == "base" and .ls == null' "${base}"
    equal "${engine}: before the flow no cookie of it is sent" "$(has "$(cookie_of base)" s068)" no

    # --- the flow, and the fetch of the same session while it runs
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${a}\",\"timeout_ms\":150000,\"behavior\":{\"dwell_ms\":2500},\"actions\":[
        {\"action\":\"goto\",\"url\":\"${url}/one\"},
        {\"action\":\"click\",\"selector\":\"#next\"},
        {\"action\":\"wait_for\",\"selector\":\"#pop\"},
        {\"action\":\"click\",\"selector\":\"#pop\"},
        {\"action\":\"wait_for\",\"ms\":4000},
        {\"action\":\"goto\",\"url\":\"${url}/three\"},
        {\"action\":\"wait_for\",\"ms\":20000},
        {\"action\":\"click\",\"selector\":\"#done\"},
        {\"action\":\"wait_for\",\"selector\":\"#sent\"}]}"
    if [ -z "${JOB}" ]; then
        fail "${engine}: the flow was accepted" "HTTP ${STATUS} ${BODY}"
        return 0
    fi
    first_page() { [ "$(asked "${P}/one")" -ge 1 ]; }
    until_true 180 "${engine}: the flow's first page is asked for" first_page
    [ "${HELD}" = true ] || return 0
    sleep 1
    call GET "/v1/jobs/${JOB}"
    state="$(value .state)"
    if [ "${state}" != running ] || [ "$(asked "${P}/done")" != 0 ]; then
        not_met "${engine}: the flow still runs when the fetch is sent (state ${state})"
        job_end "${JOB}" 240
        return 0
    fi
    CALL_LIMIT=240 fetch "${url}/after" 2 "\"session_id\":\"${a}\",\"include\":[\"headers\"]"
    note "${engine}: the fetch sent during the flow: HTTP ${STATUS} after ${TOOK} s"
    expect 200 "${engine}: the fetch sent during the flow is answered with its result"
    check "${engine}: it is ok, in the session, at its first and only attempt" ".outcome == \"ok\" and .session_id == \"${a}\" and (.attempts | length) == 1"
    check "${engine}: it was read by the session's persona" ".persona.id == \"${handle_a}\""
    check "${engine}: the value of the cookie its page set is redacted, the name kept" \
        '[.headers[]? | select((.name | ascii_downcase) == "set-cookie") | .value] | length >= 1 and all(.[]; contains("s068after") and contains("[redacted]") and (contains("after-value") | not))'

    job_end "${JOB}" 240
    equal "${engine}: the flow succeeded" "$(value .state)" succeeded
    call GET "/v1/jobs/${JOB}/items?results=false"
    check "${engine}: each of its nine steps is ok" '[.items[] | select(.step.action != "final") | .step.ok] | length == 9 and all(.[]; . == true)'
    check "${engine}: the flow's click opened the popup" "[.items[].step.opened_tabs[]?] | any(contains(\"${P}/popup\"))"
    rid="$(value '[.items[].request_id // empty] | last // empty')"
    call GET "/v1/results/${rid}"
    check "${engine}: the flow's result is ok, in the session, one attempt" ".outcome == \"ok\" and .session_id == \"${a}\" and (.attempts | length) == 1"
    flow_persona="$(value .persona.id)"
    equal "${engine}: the flow was run by the session's persona" "${flow_persona}" "${handle_a}"

    sleep 3 # beats of a tab that was left would come by now
    LOG="$(pages_seen)"
    for one in one two popup three "done" after; do
        equal "${engine}: the site was asked once for /${one}" "$(times_asked "${one}")" 1
    done
    equal "${engine}: the site got the fetch's page after the flow's last request" \
        "$(jq --raw-output --arg p "${P}/" '[.[] | select(.url | startswith($p)) | .url | ltrimstr($p) | select(. == "one" or . == "two" or . == "popup" or . == "three" or . == "done" or . == "after")] | join(" ")' <<< "${LOG}")" \
        "one two popup three done after"
    check "${engine}: control: the flow's last page saw its own history and session storage" \
        '.hist >= 2 and (.ss | index("s068ss")) != null' "$(reported three)"
    check "${engine}: control: the flow's second page saw the window name of its first" '.name == "s068flow"' "$(reported two)"
    check "${engine}: control: the popup saw an opener" '.opener == true' "$(reported popup)"
    after_report="$(reported after)"
    note "the tab of the fetch after the flow reports: ${after_report}"
    clean "${after_report}" "${engine}: the fetch after the flow"
    equal "${engine}: its history is as long as before the flow" "$(value .hist "${after_report}")" "${h0}"
    equal "${engine}: its request has no Referer" "$(referer_of after)" ""
    equal "${engine}: the local storage of the flow is still there (the profile's)" "$(value .ls "${after_report}")" flow
    equal "${engine}: the fetch left by the same proxy as the flow" "$(came_from after)" "$(came_from one)"
    cookie="$(cookie_of after)"
    for one in s068sid=flow-sid s068keep=flow-keep s068http=flow-http; do
        equal "${engine}: the fetch sends the cookie ${one%%=*} that the flow got" "$(has "${cookie}" "${one}")" yes
    done
    check "${engine}: control: both tabs that the flow left beat while they lived" \
        "[.[] | select(.url == \"${P}/beat?p=three\" or .url == \"${P}/beat?p=pop\") | .url] | unique | length == 2" "${LOG}"
    equal "${engine}: the flow's popup is closed: no beat of it after the fetch's page was asked for" "$(beats_after pop after 0)" 0
    equal "${engine}: the flow's tab is gone: no beat of it later than 1 s after the fetch's page was asked for" "$(beats_after three after 1)" 0

    # --- a second key
    call POST /v1/fetch "{\"url\":\"${url}/second\",\"level\":2,\"session_id\":\"${a}\"}" "${other}"
    problem 404 session_not_found "${engine}: the second key cannot name the first one's session"
    call POST /v1/sessions "{\"id\":\"${a}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${host}\"}" "${other}"
    expect 201 "${engine}: the same id is a new session of the second key's own"
    [ "${HELD}" = true ] || return 0
    local b="${a}"
    call POST /v1/fetch "{\"url\":\"${url}/own\",\"level\":2,\"session_id\":\"${b}\"}" "${other}"
    check "${engine}: the second key reads in it" '.outcome == "ok"'
    [ "${HELD}" = true ] || return 0
    handle_b="$(value .persona.id)"
    LOG="$(pages_seen)"
    if [ "$(came_from own)" != "${from_a}" ]; then
        # Another persona, as the one with the fewest open sessions is taken. It is another visitor.
        check "${engine}: another persona's page has no local storage of the flow" '.tag == "own" and .ls == null' "$(reported own)"
        equal "${engine}: and no cookie of it" "$(has "$(cookie_of own)" s068)" no
        # The first key ends its session: its persona has none open, the other has one.
        call DELETE "/v1/sessions/${a}"
        expect 204 "${engine}: the first key ends its session"
        b="s068-b2-${engine}"
        call POST /v1/sessions "{\"id\":\"${b}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${host}\"}" "${other}"
        expect 201 "${engine}: the second key opens one more session"
        [ "${HELD}" = true ] || return 0
        handle_b="$(value .persona.id)"
    fi
    call POST /v1/fetch "{\"url\":\"${url}/second\",\"level\":2,\"session_id\":\"${b}\",\"include\":[\"headers\"]}" "${other}"
    check "${engine}: the second key's fetch is ok at its first attempt" '.outcome == "ok" and (.attempts | length) == 1'
    [ "${HELD}" = true ] || return 0
    check "${engine}: its result names its session's persona handle" ".persona.id == \"${handle_b}\""
    check "${engine}: the value of the cookie its page set is redacted" \
        '[.headers[]? | select((.name | ascii_downcase) == "set-cookie") | .value] | length >= 1 and all(.[]; contains("[redacted]") and (contains("second-value") | not))'
    sleep 1
    LOG="$(pages_seen)"
    if [ "$(came_from second)" != "${from_a}" ]; then
        not_met "${engine}: the second key reads with the first one's persona (its page came from $(came_from second), the first's from ${from_a})"
        return 0
    fi
    equal "${engine}: the two keys know that one persona by different handles" "$([ "${handle_b}" != "${handle_a}" ] && echo different || echo same)" different
    second="$(reported second)"
    note "the tab of the second key's fetch reports: ${second}"
    clean "${second}" "${engine}: the second key's fetch"
    # Spec 10.5 and D6: cookies and local storage are the persona profile's and stay, whoever asks next.
    equal "${engine}: the second key's page has the persona's local storage" "$(value .ls "${second}")" flow
    cookie="$(cookie_of second)"
    note "the second key's page was sent the cookies: ${cookie}"
    equal "${engine}: and sends the persona's lasting cookies" "$(has "${cookie}" s068keep=flow-keep)$(has "${cookie}" s068http=flow-http)" yesyes
    note "${engine}: the flow's session cookie sent on the second key's page: $(has "${cookie}" s068sid=flow-sid)"
    call DELETE "/v1/sessions/${b}" '' "${other}"
    call DELETE "/v1/sessions/${a}"
    note "${engine}: $((_failed - failed_before)) checks failed in this part"
}

part chromium page-a.test
part firefox page-b.test
finish
