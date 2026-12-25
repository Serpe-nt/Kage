#!/usr/bin/env bash
# try: a caller's ordinary mistakes at /v1/fetch and /v1/jobs: refused as documented, nothing stored, asked or counted
# limit: 15m
#
# The numbers in the checks are those of "Expected" in agents/047.md. That the
# checks can fail: the same key, site log and tables show the one good fetch
# after the refusals, and the second one is refused for the day's budget.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up KAGE__SERVER__REQUESTS_PER_MINUTE=6000 || exit 3
serve try-a.test "${HERE}/site.mjs" || exit 3
add_rules <<'Y' > /dev/null
  page-a.test: { min_level: 2 }
Y
call GET /v1/policies/domains/page-a.test
must check "set up: page-a.test takes level 2 and above" '.min_level == 2'
# One page a day: whatever a refusal counted would leave none.
client_key fetch,jobs,crawl,sessions '"requests_per_minute":6000,"max_concurrent":32,"daily_page_budget":1' || exit 3

U='http://try-a.test/r'
SENT='' ENVELOPE='' REFUSALS=0

# Of the last answer: a whole problem document (1).
envelope() {
    local rid why=''
    REFUSALS=$((REFUSALS + 1))
    grep --quiet --ignore-case '^content-type: application/problem+json' <<< "${HEADERS}" || why+=' content-type'
    rid="$(grep --ignore-case '^x-request-id:' <<< "${HEADERS}" | head -n 1 | awk '{print $2}')"
    [ "$(jq --arg s "${STATUS}" --arg r "${rid}" \
        '(.status == ($s | tonumber)) and (.request_id == $r) and ($r != "") and ([.type, .title, .detail, .code] | all(type == "string"))' \
        <<< "${BODY}" 2> /dev/null)" = true ] || why+=' members'
    [ -z "${why}" ] || ENVELOPE+="$1:${why}: HTTP ${STATUS} ${BODY:0:300}"$'\n'
}
# verdict <what> <status> <code, or - for any> [jq of the members]
verdict() {
    envelope "$1"
    if [ "${STATUS}" = "$2" ] && { [ "$3" = - ] || [ "$(value .code)" = "$3" ]; } \
        && { [ -z "${4:-}" ] || [ "$(jq "$4" <<< "${BODY}" 2> /dev/null)" = true ]; }; then
        pass "$1"
    else
        fail "$1" "sent: ${SENT:0:700}"$'\n'"expected: HTTP $2 $3 ${4:-}"$'\n'"got: HTTP ${STATUS} ${BODY:0:900}"
    fi
}
f() { SENT="$2"; call POST /v1/fetch "$2"; verdict "$1" "$3" "$4" "${5:-}"; }
j() { SENT="$2"; call POST /v1/jobs "$2"; verdict "$1" "$3" "$4" "${5:-}"; }
# vf <f|j> <what> <body> <field> [jq of more members]: 422 validation_failed naming it.
vf() { "$1" "$2" "$3" 422 validation_failed ".field == \"$4\"${5:+ and ($5)}"; }
# jf <what> <body> <code> <jq of item/seed, or true> <field as written>: the code
# and the place by the expectation in <what>, the field's spelling by 23.
jf() {
    j "$1" "$2" 422 "$3" "$4"
    if [ "$(value .field)" = "$5" ]; then pass "23 ($1): field is $5"; else fail "23 ($1): field is $5" "got: HTTP ${STATUS} ${BODY:0:600}"; fi
}
# raw <path> <curl arguments...>: with headers of my own.
raw() {
    local folder path="$1"
    shift
    folder="$(mktemp --directory)"
    STATUS="$(curl --silent --max-time 60 --request POST --dump-header "${folder}/h" --output "${folder}/b" \
        --write-out '%{http_code}' "$@" "$(base)${path}")" || true
    BODY="$(cat "${folder}/b" 2> /dev/null)"
    HEADERS="$(tr -d '\r' < "${folder}/h" 2> /dev/null)"
    rm -rf "${folder}"
}
batch() { echo "{\"type\":\"batch\",$1}"; }
flow() { echo "{\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"},$1]}"; }
crawl() { echo "{\"type\":\"crawl\",\"seeds\":[\"${U}\"],\"defaults\":{$1}}"; }
ok0="{\"url\":\"${U}\",\"level\":0}"
JSON='Content-Type: application/json'
AUTH="Authorization: Bearer $(client)"

echo "==> 2, 3: the media type and the JSON"
for type in 'Content-Type: text/plain' 'Content-Type:' 'Content-Type: application/vnd.x+json'; do
    for path in /v1/fetch /v1/jobs; do
        SENT="${type}"
        raw "${path}" --header "${AUTH}" --header "${type}" --data-binary "${ok0}"
        verdict "2: ${path} with '${type}' is 415" 415 unsupported_media_type
    done
done
SENT='charset'
raw /v1/fetch --header "${AUTH}" --header 'Content-Type: application/json; charset=utf-8' --data-binary "{\"url\":\"${U}\"}"
verdict "2: a charset parameter is read (level_required, not 415)" 422 level_required
for body in "{\"url\":\"${U}\",\"level\":0" "{\"url\":\"${U}\",\"level\":0,}" "" "${ok0}{}" "{'url':'${U}','level':0}" "url=${U}&level=0"; do
    for path in /v1/fetch /v1/jobs; do
        SENT="${body}"
        raw "${path}" --header "${AUTH}" --header "${JSON}" --data-binary "${body}"
        verdict "3: ${path} with no JSON (${body:0:40}) is 400" 400 invalid_request
    done
done

echo "==> 4: a member misspelled"
vf f "4: fetch timout_ms" "{\"url\":\"${U}\",\"level\":0,\"timout_ms\":5000}" timout_ms
vf f "4: fetch levl" "{\"url\":\"${U}\",\"levl\":0}" levl
vf f "4: fetch behavior.scroll_dept" "{\"url\":\"${U}\",\"level\":3,\"behavior\":{\"scroll_dept\":0.5}}" behavior.scroll_dept
vf f "4: fetch screenshot.fullpage" "{\"url\":\"${U}\",\"level\":3,\"include\":[\"screenshot\"],\"screenshot\":{\"fullpage\":true}}" screenshot.fullpage
vf f "4: fetch persona.countrys" "{\"url\":\"${U}\",\"level\":3,\"persona\":{\"countrys\":[\"DE\"]}}" persona.countrys
vf j "4: batch urlz" "$(batch "\"urlz\":[\"${U}\"],\"defaults\":{\"level\":0}")" urlz
vf j "4: items[1].timout_ms" "$(batch "\"items\":[${ok0},{\"url\":\"${U}\",\"level\":0,\"timout_ms\":1}]")" 'items[1].timout_ms' '.item == 1'
vf j "4: defaults.leve" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0,\"leve\":1}")" defaults.leve '.item == 0'
vf j "4: a flow's actons" "{\"type\":\"flow\",\"level\":2,\"actons\":[]}" actons
vf j "4: actions[1].humen" "$(flow '{"action":"click","selector":"a","humen":true}')" 'actions[1].humen' '.step == 1'
vf j "4: webhook.secrt" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${HOOKS}/a\",\"secrt\":\"a secret of sixteen bytes\"}")" webhook.secrt
vf j "4: a crawl's max_page" "{\"type\":\"crawl\",\"seeds\":[\"${U}\"],\"defaults\":{\"level\":0},\"max_page\":3}" max_page
vf j "4: a crawl's defaults.timout_ms" "$(crawl '"level":0,"timout_ms":5000')" defaults.timout_ms
vf j "4: a crawl's defaults.behavior.scroll_dept" "$(crawl '"level":3,"behavior":{"scroll_dept":1}')" defaults.behavior.scroll_dept

echo "==> 5: a wrong type, a null, a name outside its list"
while IFS='|' read -r member field; do
    vf f "5: fetch ${member}" "{\"url\":\"${U}\",\"level\":3,${member}}" "${field}"
done <<'E'
"timeout_ms":"60000"|timeout_ms
"timeout_ms":-1|timeout_ms
"timeout_ms":1.5|timeout_ms
"max_retries":"2"|max_retries
"include":"dom"|include
"include":["html"]|include[0]
"persona":{"engines":["chrome"]}|persona.engines[0]
"persona":{"countries":"DE"}|persona.countries
"wait":{"until":"idle"}|wait.until
"wait":"load"|wait
"request_kind":null|request_kind
E
vf f "5: level as a string" "{\"url\":\"${U}\",\"level\":\"3\"}" level
vf f "5: level 4" "{\"url\":\"${U}\",\"level\":4}" level
vf f "5: url as a number" '{"url":5,"level":0}' url
vf f "5: url null" '{"url":null,"level":0}' url
vf f "5: a header's value a number" "{\"url\":\"${U}\",\"level\":0,\"headers\":{\"X-A\":1}}" headers.X-A
vf f "5: method PATCH" "{\"url\":\"${U}\",\"level\":0,\"method\":\"PATCH\"}" method
vf j "5: items[1].timeout_ms a string" "$(batch "\"items\":[${ok0},{\"url\":\"${U}\",\"level\":0,\"timeout_ms\":\"x\"}]")" 'items[1].timeout_ms' '.item == 1'
vf j "5: items[0].include[0]" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":3,\"include\":[\"html\"]}]")" 'items[0].include[0]' '.item == 0'
vf j "5: urls[1] a number, with its item" "$(batch "\"urls\":[\"${U}\",5],\"defaults\":{\"level\":0}")" 'urls[1]' '.item == 1'
vf j "5: items[1] a string, with its item" "$(batch "\"items\":[${ok0},\"${U}\"]")" 'items[1]' '.item == 1'
vf j "5: an item with a session_id of its own" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":3,\"session_id\":\"s\"}]")" 'items[0].session_id' '.item == 0'
vf j "5: defaults an array" "$(batch "\"urls\":[\"${U}\"],\"defaults\":[]")" defaults
vf j "5: defaults.level a string" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":\"0\"}")" defaults.level '.item == 0'
vf j "5: visitors a string" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3},\"visitors\":\"2\"")" visitors
vf j "5: type batsch" "{\"type\":\"batsch\",\"urls\":[\"${U}\"]}" type
vf j "5: no type" "{\"urls\":[\"${U}\"],\"defaults\":{\"level\":0}}" type
vf j "5: actions[1].timeout_ms a string" "$(flow '{"action":"click","selector":"a","timeout_ms":"x"}')" 'actions[1].timeout_ms' '.step == 1'
vf j "5: actions[1].action clik" "$(flow '{"action":"clik","selector":"a"}')" 'actions[1].action' '.step == 1'
j "5: a step without its selector" "$(flow '{"action":"click"}')" 422 validation_failed '.step == 1'
vf j "5: a crawl's seeds[0] a number, with its item" '{"type":"crawl","seeds":[5],"defaults":{"level":0}}' 'seeds[0]' '.item == 0'
vf j "5: a crawl's max_pages a string" "{\"type\":\"crawl\",\"seeds\":[\"${U}\"],\"defaults\":{\"level\":0},\"max_pages\":\"3\"}" max_pages
vf j "5: a crawl's defaults.timeout_ms a string" "$(crawl '"level":0,"timeout_ms":"x"')" defaults.timeout_ms
vf j "5: a crawl's defaults.level a string" "$(crawl '"level":"0"')" defaults.level

echo "==> 6, 7, 8: twice, NUL, arrays"
vf f "6: level twice" "{\"url\":\"${U}\",\"level\":3,\"level\":0}" level
vf f "6: a header twice in headers" "{\"url\":\"${U}\",\"level\":0,\"headers\":{\"X-A\":\"1\",\"X-A\":\"2\"}}" headers.X-A
vf j "6: items[0].level twice" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":3,\"level\":0}]")" 'items[0].level'
check "6: and names the item" '.item == 0'
vf j "6: actions[1].selector twice" "$(flow '{"action":"click","selector":"a","selector":"b"}')" 'actions[1].selector'
check "6: and names the step" '.step == 1'
vf f "7: a NUL in the url" "{\"url\":\"${U}\\u0000\",\"level\":0}" url
vf j "7: a NUL in items[0].url" "$(batch "\"items\":[{\"url\":\"${U}\\u0000\",\"level\":0}]")" 'items[0].url'
check "7: and names the item" '.item == 0'
f "8: a fetch sent as an array" "[\"${U}\",0]" 422 validation_failed
vf f "8: wait as an array" "{\"url\":\"${U}\",\"level\":3,\"wait\":[\"load\"]}" wait

echo "==> 9: the names that went"
for pair in 'robots:"ignore"' 'robots:false' 'referer_strategy:"direct"' 'render:"browser"' 'escalate:true'; do
    name="${pair%%:*}" set="\"${pair%%:*}\":${pair#*:}"
    vf f "9: fetch ${set}" "{\"url\":\"${U}\",\"level\":3,${set}}" "${name}"
    vf j "9: items[0] ${set}" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":3,${set}}]")" "items[0].${name}" '.item == 0'
    vf j "9: defaults ${set}" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3,${set}}")" "defaults.${name}" '.item == 0'
    vf j "9: a flow's ${set}" "{\"type\":\"flow\",\"level\":2,${set},\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" "${name}"
    vf j "9: a step's ${set}" "$(flow "{\"action\":\"click\",\"selector\":\"a\",${set}}")" "actions[1].${name}" '.step == 1'
    vf j "9: a crawl's ${set}" "{\"type\":\"crawl\",\"seeds\":[\"${U}\"],\"defaults\":{\"level\":3},${set}}" "${name}"
    vf j "9: a crawl's defaults ${set}" "$(crawl "\"level\":3,${set}")" "defaults.${name}"
done
BR='"behavior":{"referer_strategy":"search_engine"}'
vf f "9: fetch behavior.referer_strategy" "{\"url\":\"${U}\",\"level\":3,${BR}}" behavior.referer_strategy
vf j "9: items[0].behavior.referer_strategy" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":3,${BR}}]")" 'items[0].behavior.referer_strategy'
vf j "9: defaults.behavior.referer_strategy" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3,${BR}}")" defaults.behavior.referer_strategy
vf j "9: a flow's behavior.referer_strategy" "{\"type\":\"flow\",\"level\":3,${BR},\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" behavior.referer_strategy
vf j "9: a crawl's defaults.behavior.referer_strategy" "$(crawl "\"level\":3,${BR}")" defaults.behavior.referer_strategy

echo "==> 10: no level"
f "10: fetch without level" "{\"url\":\"${U}\"}" 422 level_required
f "10: fetch with level null" "{\"url\":\"${U}\",\"level\":null}" 422 -
j "10: a batch without defaults.level" "$(batch "\"urls\":[\"${U}\"]")" 422 level_required '.item == 0'
j "10: the second item without level" "$(batch "\"items\":[${ok0},{\"url\":\"${U}\"}]")" 422 level_required '.item == 1'
j "10: a crawl without defaults" "{\"type\":\"crawl\",\"seeds\":[\"${U}\"]}" 422 level_required
j "10: a crawl's defaults without level" "$(crawl '"timeout_ms":5000')" 422 level_required
j "10: a flow without level" "{\"type\":\"flow\",\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" 422 -

echo "==> 11, 12, 13: what a level does not take, in a fetch, an item, defaults and a crawl"
# level | members | code | field
while IFS='|' read -r level members code field; do
    f "11: level ${level} ${members}" "{\"url\":\"${U}\",\"level\":${level},${members}}" 422 "${code}" \
        "$([ "${code}" = validation_failed ] && echo ".field == \"${field}\"" || echo true)"
    jf "11: items[1] level ${level} ${members}" \
        "$(batch "\"items\":[${ok0},{\"url\":\"${U}\",\"level\":${level},${members}}]")" "${code}" '.item == 1' "items[1].${field}"
    jf "11: defaults level ${level} ${members}" \
        "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":${level},${members}}")" "${code}" '.item == 0' "defaults.${field}"
done <<'E'
2|"method":"POST"|level_needs_http|method
3|"body":"a"|level_needs_http|body
3|"headers":{"X-A":"1"}|level_needs_http|headers
0|"request_kind":"fetch"|level_kind_conflict|request_kind
3|"request_kind":"xhr"|level_kind_conflict|request_kind
0|"persona":{}|validation_failed|persona
0|"pacing":{"profile":"fast"}|validation_failed|pacing
0|"wait":{"until":"load"}|validation_failed|wait
1|"wait":{"until":"load"}|validation_failed|wait
0|"behavior":{"scroll_depth":0}|validation_failed|behavior
2|"behavior":{"scroll_depth":0}|validation_failed|behavior
0|"include":["dom"]|level_include_conflict|include
1|"include":["screenshot"]|level_include_conflict|include
E
f "11: level 1 behavior" "{\"url\":\"${U}\",\"level\":1,\"behavior\":{}}" 422 validation_failed '.field == "behavior"'
f "11: level 2 request_kind fetch" "{\"url\":\"${U}\",\"level\":2,\"request_kind\":\"fetch\"}" 422 level_kind_conflict
for part in xhr pdf console; do
    f "11: level 0 include ${part}" "{\"url\":\"${U}\",\"level\":0,\"include\":[\"${part}\"]}" 422 level_include_conflict
done
f "11: level 0 session_id" "{\"url\":\"${U}\",\"level\":0,\"session_id\":\"s\"}" 422 session_needs_persona
j "11: a batch's session at level 0" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0},\"session_id\":\"s\"")" 422 -
j "11: a crawl's defaults method" "$(crawl '"level":0,"method":"POST"')" 422 validation_failed '.field == "defaults.method"'
jf "11: a crawl at level 2 with headers" "$(crawl '"level":2,"headers":{"X-A":"1"}')" level_needs_http true defaults.headers
jf "11: a crawl at level 0 with a persona" "$(crawl '"level":0,"persona":{}')" validation_failed true defaults.persona
f "12: a script's request without its page" "{\"url\":\"${U}\",\"level\":1,\"request_kind\":\"fetch\"}" 422 request_kind_needs_referer
j "12: the same as an item" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":1,\"request_kind\":\"xhr\"}]")" 422 request_kind_needs_referer '.item == 0'

for one in '0 999 1000' '1 1 1000' '2 5000 15000' '3 14999 15000'; do
    read -r level given least <<< "${one}"
    f "13: level ${level} timeout_ms ${given}" "{\"url\":\"${U}\",\"level\":${level},\"timeout_ms\":${given}}" 422 timeout_too_short ".minimum_ms == ${least}"
done
jf "13: items[1].timeout_ms too short" "$(batch "\"items\":[${ok0},{\"url\":\"${U}\",\"level\":3,\"timeout_ms\":5000}]")" timeout_too_short '.item == 1 and .minimum_ms == 15000' 'items[1].timeout_ms'
jf "13: defaults.timeout_ms too short" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3,\"timeout_ms\":5000}")" timeout_too_short '.item == 0' defaults.timeout_ms
jf "13: a crawl's defaults.timeout_ms too short" "$(crawl '"level":3,"timeout_ms":5000')" timeout_too_short true defaults.timeout_ms
f "13: timeout_ms 300001" "{\"url\":\"${U}\",\"level\":0,\"timeout_ms\":300001}" 422 - '.field == "timeout_ms"'
j "13: a flow's timeout_ms 5000" "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":5000,\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" 422 timeout_too_short

echo "==> 14: headers"
for one in '0 Host' '0 Proxy-Authorization' '0 X-Forwarded-For' '0 Accept-Encoding' '1 User-Agent' '1 Cookie' '1 Authorization'; do
    read -r level header <<< "${one}"
    f "14: level ${level} ${header}" "{\"url\":\"${U}\",\"level\":${level},\"headers\":{\"${header}\":\"x\"}}" 422 header_denied ".header == \"${header}\""
done
j "14: an item with Authorization" "$(batch "\"items\":[{\"url\":\"${U}\",\"level\":0,\"headers\":{\"Authorization\":\"x\"}}]")" 422 header_denied '.item == 0 and .header == "Authorization"'
j "14: defaults with a cookie" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0,\"headers\":{\"cookie\":\"x\"}}")" 422 header_denied '.item == 0'
j "14: a crawl with a cookie" "$(crawl '"level":0,"headers":{"Cookie":"x"}')" 422 header_denied '.header == "Cookie"'
many="$(jq --null-input --compact-output '[range(33) | {key: "X-\(.)", value: "1"}] | from_entries')"
f "14: 33 headers" "{\"url\":\"${U}\",\"level\":0,\"headers\":${many}}" 422 -
f "14: a line break in a value" "{\"url\":\"${U}\",\"level\":0,\"headers\":{\"X-A\":\"a\\r\\nb: c\"}}" 422 header_invalid
f "14: a Referer that is none" "{\"url\":\"${U}\",\"level\":1,\"headers\":{\"Referer\":\"home\"}}" 422 header_invalid

echo "==> 15: targets"
for url in 'try-a.test/r' 'ftp://try-a.test/r' 'http://127.0.0.1/' 'http://localhost/' ''; do
    f "15: url '${url}'" "{\"url\":\"${url}\",\"level\":0}" 422 - '.code == "invalid_url" or .code == "ssrf_denied"'
done
j "15: urls[1] private" "$(batch "\"urls\":[\"${U}\",\"http://10.0.0.1/\"],\"defaults\":{\"level\":0}")" 422 ssrf_denied '.item == 1'
j "15: items[0] with no scheme" "$(batch "\"items\":[{\"url\":\"try-a.test\",\"level\":0}]")" 422 invalid_url '.item == 0'
j "15: a goto to a private address" "$(flow '{"action":"goto","url":"http://192.168.0.1/"}')" 422 ssrf_denied '.step == 1'
j "15: a private seed" '{"type":"crawl","seeds":["http://localhost/"],"defaults":{"level":0}}' 422 ssrf_denied '.item == 0'
j "15: a seed with no scheme" '{"type":"crawl","seeds":["try-a.test"],"defaults":{"level":0}}' 422 invalid_url '.item == 0'

echo "==> 16 and the site's floor"
f "16: cache_ttl_s too long" "{\"url\":\"${U}\",\"level\":0,\"cache_ttl_s\":100000000}" 422 cache_ttl_too_long '.maximum_s > 0'
f "16: a pacing profile there is none of" "{\"url\":\"${U}\",\"level\":3,\"pacing\":{\"profile\":\"slowly\"}}" 422 invalid_pacing
j "16: the same in defaults" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3,\"pacing\":{\"profile\":\"slowly\"}}")" 422 invalid_pacing '.item == 0'
f "16: a session that is not open" "{\"url\":\"${U}\",\"level\":3,\"session_id\":\"nobody\"}" 404 session_not_found
j "16: a batch in a session that is not open" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3},\"session_id\":\"nobody\"")" 404 session_not_found
call POST /v1/sessions '{"id":"qa3-047"}'
expect 201 "set up: a session"
f "16: cache_ttl_s in a session" "{\"url\":\"${U}\",\"level\":3,\"session_id\":\"qa3-047\",\"cache_ttl_s\":60}" 422 -
f "11 (floor): level 0 below page-a.test's" '{"url":"http://page-a.test:8091/floor","level":0}' 422 level_below_policy
j "11 (floor): an item below it" "$(batch "\"items\":[${ok0},{\"url\":\"http://page-a.test:8091/floor\",\"level\":0}]")" 422 level_below_policy '.item == 1'
j "11 (floor): a flow's goto" "{\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"},{\"action\":\"goto\",\"url\":\"http://page-a.test:8091/floor\"}]}" 422 - '.step == 1'
f "11 (level 1): on chromium only" "{\"url\":\"${U}\",\"level\":1,\"persona\":{\"engines\":[\"chromium\"]}}" 422 level_unavailable
j "15: a webhook nobody listed" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"http://try-a.test/hook\",\"secret\":\"a secret of sixteen bytes\"}")" 422 webhook_origin_not_allowed

echo "==> 17: flows"
for level in 0 1; do
    vf j "17: a flow at level ${level}" "{\"type\":\"flow\",\"level\":${level},\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" level
done
vf j "17: a level-2 flow with behavior" "{\"type\":\"flow\",\"level\":2,\"behavior\":{},\"actions\":[{\"action\":\"goto\",\"url\":\"${U}\"}]}" behavior
j "17: the first step is no goto" '{"type":"flow","level":2,"actions":[{"action":"click","selector":"a"}]}' 422 validation_failed '.step == 0'
j "17: no steps" '{"type":"flow","level":2,"actions":[]}' 422 validation_failed
for step in '{"action":"wait_for","ms":1,"human":true}' '{"action":"assert","selector":"a","human":false}' '{"action":"screenshot","human":true}'; do
    vf j "17: human on ${step}" "$(flow "${step}")" 'actions[1].human' '.step == 1'
done
vf j "17: press F1" "$(flow '{"action":"press","key":"F1"}')" 'actions[1].key' '.step == 1'
j "17: human false where the site has no driver_input" "$(flow '{"action":"click","selector":"a","human":false}')" 422 driver_input_denied '.step == 1'

echo "==> 18: what is no default, and too many visitors"
for member in '"url":"http://try-a.test/d"' '"session_id":"qa3-047"'; do
    name="${member%%:*}"; name="${name//\"/}"
    vf j "18: defaults.${name}" "$(batch "\"items\":[${ok0}],\"defaults\":{\"level\":0,${member}}")" "defaults.${name}"
done
for member in '"url":"http://try-a.test/d"' '"session_id":"qa3-047"' '"method":"GET"' '"body":"a"' '"request_kind":"navigation"'; do
    name="${member%%:*}"; name="${name//\"/}"
    vf j "18: a crawl's defaults.${name}" "$(crawl "\"level\":0,${member}")" "defaults.${name}"
done
vf j "18: visitors 50" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":3},\"visitors\":50")" visitors
vf j "18: visitors at level 0" "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0},\"visitors\":2")" visitors
vf j "18: a crawl's visitors at level 0" "{\"type\":\"crawl\",\"seeds\":[\"${U}\"],\"defaults\":{\"level\":0},\"visitors\":1}" visitors
j "22: a batch with no page at all" '{"type":"batch","urls":[],"defaults":{"level":0}}' 422 -
j "22: a crawl with no seed" '{"type":"crawl","seeds":[],"defaults":{"level":0}}' 422 -

echo "==> 19: keys"
call POST /v1/fetch "${ok0}" ''
envelope 19; problem 401 missing_key "19: no token"
call POST /v1/jobs "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0}")" "$(client)x"
envelope 19; problem 401 invalid_key "19: a wrong token"
only_fetch="$(stack key "${WORLD}" "f-$(date +%s%N)" fetch '"requests_per_minute":6000')"
only_jobs="$(stack key "${WORLD}" "j-$(date +%s%N)" jobs '"requests_per_minute":6000')"
call POST /v1/jobs "$(batch "\"urls\":[\"${U}\"],\"defaults\":{\"level\":0}")" "${only_fetch}"
verdict "19: a job without the jobs scope" 403 scope_missing '.scope == "jobs"'
call POST /v1/jobs "$(crawl '"level":0')" "${only_jobs}"
verdict "19: a crawl without the crawl scope" 403 scope_missing '.scope == "crawl"'
call POST /v1/fetch "${ok0}" "${only_jobs}"
verdict "19: a fetch without the fetch scope" 403 scope_missing '.scope == "fetch"'

note "${REFUSALS} wrong requests"
if [ -z "${ENVELOPE}" ]; then pass "1: every refusal was a whole problem document"; else fail "1: every refusal was a whole problem document" "${ENVELOPE}"; fi

echo "==> 21: nothing stored, asked or counted"
for table in jobs job_items; do
    equal "21: no row in ${table}" "$(sql "SELECT count(*) FROM ${table}")" 0
done
# Kage's own visits, if it has made one by now, are nobody's.
equal "21: no row in requests" "$(sql 'SELECT count(*) FROM requests WHERE api_key_id IS NOT NULL')" 0
equal "21: no row in results" "$(sql 'SELECT count(*) FROM results s JOIN requests r ON r.id = s.request_id WHERE r.api_key_id IS NOT NULL')" 0
equal "21: the site was asked for nothing" "$(get http://try-a.test/__log | jq length)" 0
equal "21: nor page-a.test" "$(asked /floor)" 0
call POST /v1/fetch "{\"url\":\"http://try-a.test/page/1\",\"level\":0}"
expect 200 "21: the day's one page is still there"
check "21: and was read" '.outcome == "ok"'
equal "control: the site's log sees a page" "$(get http://try-a.test/__log | jq length)" 1
equal "control: the table sees a request" "$(sql 'SELECT count(*) FROM requests WHERE api_key_id IS NOT NULL')" 1
call POST /v1/fetch "{\"url\":\"http://try-a.test/page/2\",\"level\":0}"
problem 429 budget_exhausted "control: the budget of one page is in force"

echo "==> 21: a refused job leaves its Idempotency-Key free; 20: keys that are none"
client_key || exit 3
AUTH="Authorization: Bearer $(client)"
job_ok="$(batch "\"urls\":[\"http://try-a.test/page/3\"],\"defaults\":{\"level\":0}")"
raw /v1/jobs --header "${AUTH}" --header "${JSON}" --header 'Idempotency-Key: qa3-mended' --data-binary "$(batch "\"urls\":[\"http://try-a.test/page/3\"],\"defaults\":{\"level\":0,\"timeout_ms\":1}")"
SENT=refused; verdict "21: the job is refused" 422 timeout_too_short
raw /v1/jobs --header "${AUTH}" --header "${JSON}" --header 'Idempotency-Key: qa3-mended' --data-binary "${job_ok}"
expect 201 "21: mended, under the same Idempotency-Key, it is a new job"
JOB="$(value '.id // empty')"; [ -z "${JOB}" ] || job_end "${JOB}" 120
long="$(printf 'k%.0s' $(seq 1 256))"
for one in 'Idempotency-Key;' "Idempotency-Key: ${long}" 'Idempotency-Key: a b' 'Idempotency-Key: ключ'; do
    SENT="${one:0:60}"
    raw /v1/jobs --header "${AUTH}" --header "${JSON}" --header "${one}" --data-binary "${job_ok}"
    verdict "20: '${one:0:40}' is refused" 422 -
    JOB="$(value '.id // empty')"; [ -z "${JOB}" ] || job_end "${JOB}" 120
done

echo "==> what may be accepted by mistake"
# 5: a default of the wrong type that every item replaces is still wrong.
SENT=overridden
call POST /v1/jobs "$(batch "\"items\":[{\"url\":\"http://try-a.test/page/4\",\"level\":0,\"timeout_ms\":5000}],\"defaults\":{\"timeout_ms\":\"soon\"}")"
verdict "5: a defaults.timeout_ms of the wrong type, replaced by the item's" 422 validation_failed '.field == "defaults.timeout_ms"'
JOB="$(value '.id // empty')"; [ -z "${JOB}" ] || job_end "${JOB}" 120
# 14: a credential in defaults that every item's own headers replace. The value
# is made up here; only counts of it are printed.
mark="qa3-made-up-${RANDOM}${RANDOM}"
for header in Authorization Cookie; do
    SENT="defaults.headers.${header}, the item has headers of its own"
    call POST /v1/jobs "$(batch "\"items\":[{\"url\":\"http://try-a.test/page/5\",\"level\":0,\"headers\":{}}],\"defaults\":{\"headers\":{\"${header}\":\"${mark}-${header}\"}}")"
    verdict "14: a job is not given ${header} in defaults, replaced or not" 422 header_denied
    JOB="$(value '.id // empty')"; [ -z "${JOB}" ] || job_end "${JOB}" 120
    equal "14: ${header} is in no job's stored request" "$(sql "SELECT count(*) FROM jobs WHERE spec::text LIKE '%${mark}-${header}%'")" 0
    equal "14: nor in an item's" "$(sql "SELECT count(*) FROM job_items WHERE input::text LIKE '%${mark}-${header}%'")" 0
done
# 22: two names that differ in case, and a header of the request itself twice.
# The documents say nothing.
f "22: Accept and accept in headers is refused" "{\"url\":\"${U}\",\"level\":0,\"headers\":{\"Accept\":\"a/b\",\"accept\":\"c/d\"}}" 422 -
f "22: the same at level 1" "{\"url\":\"${U}\",\"level\":1,\"headers\":{\"Accept\":\"a/b\",\"accept\":\"c/d\"}}" 422 -
twice() { # <what> <curl arguments...>
    local what="$1"
    shift
    raw /v1/jobs "$@" --data-binary "${job_ok}"
    note "${what}: HTTP ${STATUS} ${BODY:0:200}"
    equal "22: ${what} is refused (4xx)" "${STATUS:0:1}" 4
    JOB="$(value '.id // empty')"; [ -z "${JOB}" ] || job_end "${JOB}" 120
}
twice "two Idempotency-Keys" --header "${AUTH}" --header "${JSON}" --header 'Idempotency-Key: qa3-one' --header 'Idempotency-Key: qa3-two'
twice "two Content-Types" --header "${AUTH}" --header "${JSON}" --header 'Content-Type: text/plain'
twice "a good token and a wrong one" --header "${AUTH}" --header 'Authorization: Bearer nonsense' --header "${JSON}"

equal "no page of /robots.txt" "$(get http://try-a.test/__log | jq '[.[] | select(.url == "/robots.txt")] | length')" 0
call DELETE /v1/sessions/qa3-047
books
finish
