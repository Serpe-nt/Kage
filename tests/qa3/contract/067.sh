#!/usr/bin/env bash
# try: one session, three POST /v1/fetch at once (levels 3, 3, 2): all served in turn by its persona; both engines, twice
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

DELAY=6000 # ms the site holds every page back: two pages under way at once would show
declare -A LEVEL=([1]=3 [2]=3 [3]=2)

# program <path> <marker>: a page that is slow to come and says which one it is.
program() {
    page "$(jq -nc --arg path "$1" --arg marker "$2" --argjson delay "${DELAY}" \
        '{path: $path, delay_ms: $delay, body: ("<!doctype html><title>\($marker)</title><h1>\($marker)</h1><p>A short page with a few words on it, for one reader at a time.</p>")}')"
}

# events <engine> <lines before>: what the sidecar was asked about contexts
# since then, with when it came in and when it was answered (ms).
events() {
    klog "browser-$1" | tail -n "+$(($2 + 1))" | jq -R -c 'fromjson? // empty' | jq -s -c '
        def ms: (.[0:19] + "Z" | fromdateiso8601) * 1000 + (.[20:23] | tonumber);
        [ .[] | {r: (.request // .fields.request), t: .timestamp, m: .fields.message, q: .fields.req, s: .fields.res.status} | select(.r != null) ]
        | group_by(.r)
        | map(([.[] | select(.m == "incoming request")][0]) as $came
             | ([.[] | select(.m == "request completed")][0]) as $went
             | select($came != null and $went != null and (($came.q.url // "") | startswith("/v1/contexts")))
             | {from: ($came.t | ms), to: ($went.t | ms), method: $came.q.method, url: $came.q.url, status: $went.s})
        | sort_by(.from)'
}

# one <tag> <url> <level> <session>: one fetch, its answer and its times in files.
one() {
    local begun ended
    begun="$(date +%s%3N)"
    fetch "$2" "$3" "\"session_id\":\"$4\""
    ended="$(date +%s%3N)"
    printf '%s' "${BODY}" > "${OUT}/$1.body"
    echo "${STATUS} ${TOOK} ${begun} ${ended}" > "${OUT}/$1.meta"
}

# round <engine> <cold|again> <site> <session> <persona handle>
round() {
    local engine="$1" name="$2" site="$3" session="$4" persona="$5" what="$1 $2"
    local n tag marker status took begun ended last_begun=0 first_ended=0 others mark seen events long
    for n in 1 2 3; do program "/067-${engine}-${name}-${n}" "marker-${engine}-${name}-${n}-end"; done
    mark="$(klog "browser-${engine}" | wc -l)"

    for n in 1 2 3; do
        one "${engine}-${name}-${n}" "${site}/067-${engine}-${name}-${n}" "${LEVEL[${n}]}" "${session}" &
    done
    wait

    for n in 1 2 3; do
        tag="${engine}-${name}-${n}"
        read -r status took begun ended < "${OUT}/${tag}.meta"
        STATUS="${status}" BODY="$(cat "${OUT}/${tag}.body")"
        if [ "${begun}" -gt "${last_begun}" ]; then last_begun="${begun}"; fi
        if [ "${first_ended}" -eq 0 ] || [ "${ended}" -lt "${first_ended}" ]; then first_ended="${ended}"; fi
        note "${what} ${n} (level ${LEVEL[${n}]}): HTTP ${status} after ${took} s; $(value '"outcome \(.outcome), reason \(.reason), code \(.code), attempts \([.attempts[]? | "\(.n) \(.outcome) \(.reason) \(.total_ms) ms"] | join(" | "))"')"
        expect 200 "${what} ${n}: answered 200, not refused and not carried on"
        check "${what} ${n}: outcome ok at its level, in the session, by the session's persona" \
            ".outcome == \"ok\" and .level == ${LEVEL[${n}]} and .session_id == \"${session}\" and .persona.id == \"${persona}\""
        check "${what} ${n}: one attempt, so none refused as busy and retried" \
            '(.attempts | length) == 1 and .attempts[0].outcome == "ok" and .attempts[0].reason == null'
        marker="marker-${engine}-${name}"
        check "${what} ${n}: its own page, and nothing of the other two" \
            "(.final_url | endswith(\"/067-${engine}-${name}-${n}\")) and (.dom_html | contains(\"${marker}-${n}-end\")) and ([.dom_html | scan(\"${marker}-[123]-end\")] | unique) == [\"${marker}-${n}-end\"]"
    done

    if [ "${last_begun}" -lt "$((first_ended - DELAY / 2))" ]; then
        pass "${what}: all three were sent while none was answered (the middle was met)"
    else
        not_met "${what}: the three were not under way together (last sent ${last_begun}, first answered ${first_ended})"
    fi

    seen="$(pages_seen | jq -c --arg p "/067-${engine}-${name}-" '[.[] | select(.url | startswith($p))]')"
    equal "${what}: the site was asked for each page once" \
        "$(jq -r '[.[].url] | sort | join(" ")' <<< "${seen}")" \
        "/067-${engine}-${name}-1 /067-${engine}-${name}-2 /067-${engine}-${name}-3"
    check "${what}: the site saw one address and one User-Agent" \
        '([.[].from] | unique | length) == 1 and ([.[].headers["user-agent"]] | unique | length) == 1' "${seen}"
    others="$(jq -r 'def ms: (.[0:19] + "Z" | fromdateiso8601) * 1000 + (.[20:23] | tonumber);
        [.[].at | ms] | sort | [range(1; length) as $i | .[$i] - .[$i - 1]] | map(tostring) | join(" ")' <<< "${seen}")"
    note "${what}: ms between the requests at the site: ${others}"
    equal "${what}: each page was asked for only after the one before had come (${DELAY} ms apart or more)" \
        "$(awk -v gaps="${others}" -v least="$((DELAY - 10))" 'BEGIN { n = split(gaps, g, " "); ok = n == 2; for (i = 1; i <= n; i++) if (g[i] + 0 < least) ok = 0; print ok ? "yes" : "no: " gaps }')" yes

    events="$(events "${engine}" "${mark}")"
    printf '%s\n' "${events}" > "${OUT}/${engine}-${name}.sidecar.json"
    note "${what}: the sidecar was asked to open a context $(jq '[.[] | select(.method == "POST" and .url == "/v1/contexts")] | length' <<< "${events}") times in this round"
    check "${what}: the sidecar refused nothing as busy (no 409)" '[.[] | select(.status == 409)] == []' "${events}"
    # The navigations that took as long as the site held a page back are ours.
    long="$(jq -c --argjson d "$((DELAY - 500))" '[.[] | select((.url | endswith("/navigate")) and (.to - .from) >= $d)]' <<< "${events}")"
    check "${what}: three navigations of one context, each begun after the one before was answered" \
        'length == 3 and ([.[].url] | unique | length) == 1 and .[1].from >= .[0].to and .[2].from >= .[1].to and all(.[]; .status == 200)' "${long}"
}

echo "==> the ordinary case: one level 3 page, no session"
program /067-ordinary marker-ordinary
fetch http://page-c.test:8091/067-ordinary 3
must check "one fetch alone reads its page" '.outcome == "ok" and (.dom_html | contains("marker-ordinary"))'

for engine in chromium firefox; do
    if [ "${engine}" = chromium ]; then host=page-a.test; else host=page-b.test; fi
    session="s067-${engine}"
    echo "==> ${engine}: a session for ${host}"
    call POST /v1/sessions "{\"id\":\"${session}\",\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"${host}\"}"
    expect 201 "${engine}: the session is opened"
    handle="$(value '.persona.id // empty')"
    if [ -z "${handle}" ]; then fail "${engine}: the session names its persona" "HTTP ${STATUS} ${BODY}"; continue; fi

    round "${engine}" cold "http://${host}:8091" "${session}" "${handle}"
    round "${engine}" again "http://${host}:8091" "${session}" "${handle}"

    equal "${engine}: one address for all six pages of the session" \
        "$(pages_seen | jq --arg p "/067-${engine}-" '[.[] | select(.url | startswith($p)) | .from] | unique | length')" 1
    call GET "/v1/sessions/${session}"
    check "${engine}: the session is still there, with the same persona" ".persona.id == \"${handle}\""
done

note "Kage's log lines with context_busy or context_conflict: $(klog kage | grep --count --extended-regexp 'context_busy|context_conflict')"
if [ "${_failed}" -gt 0 ] || [ "${_unmet}" -gt 0 ]; then
    for body in "${OUT}"/*.body; do echo "----- ${body##*/}"; head -c 1500 "${body}"; echo; done
    echo "----- the site was asked"; pages_seen | jq -r '.[] | "\(.at) \(.from) \(.method) \(.host)\(.url)"' | tail -n 40
    for one_file in "${OUT}"/*.sidecar.json; do echo "----- ${one_file##*/}"; jq -r '.[] | "\(.from) \(.to) \(.method) \(.url) \(.status)"' "${one_file}" | tail -n 30; done
    echo "----- kage"; klog kage | grep -E '"(WARN|ERROR)"| WARN | ERROR |context_busy|context_conflict' | tail -n 30 | cut -c 1-500
    for engine in chromium firefox; do echo "----- browser-${engine}"; klog "browser-${engine}" | tail -n 15 | cut -c 1-500; done
fi
finish
