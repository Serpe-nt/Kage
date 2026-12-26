#!/usr/bin/env bash
# try: how often a caller's POST reaches the site when its answer is an error, a refusal or comes too late, levels 0 and 1
# limit: 25m
#
# landing.rs says "a POST is sent once, by its caller (F53)" of one redirect.
# The documents say of `max_retries` (2 by default) nothing about the method.
# So the count is the question: it is printed for each case, and a check fails
# where one request of the caller became more than one at the site, so that the
# table names it. A GET beside each shows that the retry is on.
set -uo pipefail
source "${QA3}/lib.sh"

# All Firefox: level 1 is Firefox's alone. Every case has a path of its own;
# the sites are taken in turn, so the pause after three server errors (30s as
# shipped) is shortened to 1s. A browser (levels 2, 3) sends no POST of a caller.
up 'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    KAGE__SCHEDULER__SERVER_ERRORS__PAUSE=1s || exit 3

WORDS='<h1>Notes</h1><p>An ordinary page with a few words of plain text, so that it reads as a page and as nothing else.</p>'
SITES=(page-a.test page-b.test page-c.test page-d.test page-e.test page-f.test qa.kage.test other.qa.test)
N=0
# way <what> <level> <members of the page as json> <members of the request>
way() {
    local what="$1" level="$2" answer="$3" more="$4" method host path sent
    for method in GET POST; do
        host="${SITES[$((N % ${#SITES[@]}))]}"
        N=$((N + 1))
        path="/w${N}"
        page "$(jq --null-input --compact-output --arg h "${host}" --arg p "${path}" --arg b "${WORDS}" --argjson a "${answer}" \
            '{host: $h, path: $p, body: $b, headers: {"content-type": "text/html"}} + $a')" || exit 3
        sent="\"method\":\"${method}\""
        if [ "${method}" = POST ]; then sent="${sent},\"body\":\"order=${N}\",\"headers\":{\"Content-Type\":\"application/x-www-form-urlencoded\"}"; fi
        CALL_LIMIT=240 fetch "http://${host}:8091${path}" "${level}" "${sent}${more:+,${more}}"
        if [ "${STATUS}" = 202 ]; then
            local id
            id="$(value .id)"
            _ended() { call GET "/v1/results/${id}" && [ "$(value .state)" = finished ]; }
            until_true 300 "request ${id} ended" _ended
        fi
        # An answer that came too late may still be on its way.
        sleep 1
        local times
        times="$(pages_seen | jq --arg h "${host}" --arg p "${path}" --arg m "${method}" '[.[] | select(.host == $h and .url == $p and .method == $m)] | length')"
        note "L${level} ${what}, ${method}: HTTP ${STATUS} $(value '.outcome // .code') $(value '.reason // "-"'), attempts $(value '.attempts // [] | length'), the site got it ${times} times"
        if [ "${times:-0}" -lt 1 ]; then
            not_met "L${level} ${what}, ${method}: the site was asked"
        elif [ "${method}" = POST ]; then
            equal "L${level} ${what}: one POST of the caller is one at the site" "${times}" 1
        fi
    done
}

for level in 0 1; do
    way "a good answer" "${level}" '{}' ''
    way "503" "${level}" '{"status":503}' ''
    way "500" "${level}" '{"status":500}' ''
    way "an answer after the request's time" "${level}" '{"delay_ms":9000}' '"timeout_ms":4000'
    way "503, max_retries 0" "${level}" '{"status":503}' '"max_retries":0'
done
# Last, since a persona stays away from a site that refused it.
for level in 0 1; do
    way "429" "${level}" '{"status":429}' ''
    way "403" "${level}" '{"status":403}' ''
done
finish
