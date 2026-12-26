#!/usr/bin/env bash
# try: a batch of 30 items on 3 sites at levels 0 to 3, defaults that items override, two cache hits, a 404, a refused name, a webhook with progress, items read page by page while it runs
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA_SEED:-${RANDOM}}"
RANDOM="${SEED}"
TAG="t${SEED}"
note "seed ${SEED}"

up || exit 3

A=http://page-a.test:8091
B=http://page-b.test:8091
C=http://page-c.test:8091
SECRET="${HOOK_SECRET}"

# The floor that one of the probes runs into.
add_rules <<< '  "page-d.test": { min_level: 3 }'

# --- the plan: one line for each item, in the order of the job -------------
# kind (urls or items), site, page, what the item sets itself
L3='"level":3,"headers":{},"behavior":{"dwell_ms":2000,"scroll_depth":0.3}'
FOX='"persona":{"engines":["firefox"]}'
DOM='"include":["dom","headers","extract"]'
plan() {
    local s n
    for n in u1 u2 u3; do echo "urls a a${n} {}"; echo "urls c c${n} {}"; done
    cat <<EOF
items b b1 {${L3},${DOM}}
items a al3 {${L3},${DOM}}
items c c1a {"level":1,"headers":{},${FOX}}
items b bshot {${L3},"include":["dom","headers","screenshot"]}
items a akept {}
items c c2 {"level":2,"headers":{},${FOX},${DOM}}
items b bkept {${L3},${DOM}}
items a akept {"cache_ttl_s":0}
items c cref {"level":1,"headers":{"Referer":"${C}/${TAG}/from"},${FOX}}
items b b404 {${L3},"include":["dom","headers"]}
items a akept {"headers":{"X-Item":"own-akept"}}
items c cx {"headers":{"X-Item":"own-cx"}}
items b bkept {${L3},${DOM},"cache_ttl_s":0}
items a ahead {"include":["headers"]}
items c c3 {${L3},${DOM},${FOX}}
items b bnolinks {${L3},${DOM},"extract":{"links":false}}
items a amoved {}
items c c1b {"level":1,"headers":{},${FOX}}
items b bnoex {${L3},"include":["dom","headers"]}
items a al2 {"level":2,"headers":{},${DOM}}
items c cplain {}
items b b7 {${L3},${DOM}}
items a anomd {"extract":{"markdown":false}}
items b b8 {${L3},${DOM}}
EOF
}
DEFAULTS='{"level":0,"headers":{"X-Batch":"default"},"include":["raw","headers","extract"],"cache_ttl_s":600}'
# E: what each item has to get, by seq.
E="$(plan | while read -r kind site name own; do
    jq -nc --arg kind "${kind}" --arg site "${site}" --arg name "${name}" --argjson own "${own}" '{kind: $kind, site: $site, name: $name, own: $own}'
done | jq -sc --arg tag "${TAG}" --argjson d "${DEFAULTS}" --arg A "${A}" --arg B "${B}" --arg C "${C}" --arg seed "${SEED}" '
    to_entries | map(.key as $seq | .value
        | (.own.include // $d.include) as $inc
        | {seq: $seq, kind, site, name, own,
           path: "/\($tag)/\(.name)",
           url: "\({a: $A, b: $B, c: $C}[.site])/\($tag)/\(.name)",
           mark: "Mark\($seed)x\(.name)",
           level: (.own.level // $d.level),
           headers: (.own.headers // $d.headers),
           inc: $inc,
           md: (if .own.extract.markdown == false then false else true end),
           links: (if .own.extract.links == false then false else true end),
           cached: ((.name == "akept" and .own == {}) or (.name == "bkept" and (.own | has("cache_ttl_s") | not))),
           status: (if .name == "b404" then 404 else 200 end),
           state: (if .name == "amoved" then "failed" else "succeeded" end),
           outcome: (if .name == "amoved" then "ssrf_denied" else "ok" end)})')"
must equal "the plan has 30 items, 2 of them from the cache" "$(jq -c '[length, (map(select(.cached)) | length)]' <<< "${E}")" '[30,2]'
MAIN="$(jq -c --argjson d "${DEFAULTS}" --arg hooks "${HOOKS}" --arg secret "${SECRET}" '
    {type: "batch",
     urls: [.[] | select(.kind == "urls") | .url],
     items: [.[] | select(.kind == "items") | {url} + .own],
     defaults: $d,
     webhook: {url: "\($hooks)/050/main", secret: $secret, progress_every: 7}}' <<< "${E}")"

# --- the pages -------------------------------------------------------------
filler='The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them. Nobody had opened the window since the night before, and the clock in the hall went on as if the house were full.'
body_of() { # <mark> <heading>
    printf '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>%s</title></head><body><main><h1>%s</h1><p>This page is %s and no other. %s</p><p>%s A second paragraph of %s.</p><p>%s</p><p><a href="/%s/elsewhere">Another page of this site</a></p></main></body></html>' \
        "$2" "$2" "$1" "${filler}" "${filler}" "$1" "${filler}" "${TAG}"
}
programmed=' '
while IFS='|' read -r host path name mark status <&3; do
    case "${programmed}" in *" ${host}${path} "*) continue ;; esac
    programmed+="${host}${path} "
    delay=$((200 + RANDOM % 1600))
    case "${name}" in
    amoved)
        page "$(jq -nc --arg host "${host}" --arg path "${path}" --argjson delay "${delay}" '{host: $host, path: $path, delay_ms: $delay, status: 302, headers: {location: "http://intranet.internal/inside", "content-type": "text/html"}, body: ""}')" || exit 3
        ;;
    *)
        page "$(jq -nc --arg host "${host}" --arg path "${path}" --argjson delay "${delay}" --argjson status "${status}" --arg body "$(body_of "${mark}" "Page ${name}")" '{host: $host, path: $path, delay_ms: $delay, status: $status, body: $body}')" || exit 3
        ;;
    esac
done 3<<< "$(jq -r '.[] | [(.url | split("/")[2] | split(":")[0]), .path, .name, .mark, .status] | join("|")' <<< "${E}")"

# tagged: the site's log, only what asked for a page of this try.
tagged() { pages_seen | jq -c --arg tag "/${TAG}/" '[.[] | select(.url | startswith($tag))]'; }

# --- 1 to 4: refused whole -------------------------------------------------
# refused <n> <what> <code> <body>: 422 with that code; a job that was taken is cancelled.
refused() {
    call POST /v1/jobs "$4"
    problem 422 "$3" "$1: $2"
    note "$1: item=$(value .item) field=$(value .field)"
    if [ "${STATUS}" = 201 ]; then call POST "/v1/jobs/$(value .id)/cancel"; fi
}
with_item() { jq -c --argjson x "$1" '.webhook.url |= sub("/main$"; "/refused") | .items |= (.[:2] + [$x] + .[2:])' <<< "${MAIN}"; }
refused 1 "an item below its site's floor refuses the batch" level_below_policy "$(with_item "{\"url\":\"http://page-d.test:8091/${TAG}/floor\"}")"
check "1: the problem names the item (counted with urls: 8, among items: 2)" '.item == 8 or .item == 2'
refused 2 "an item whose name never names a public site refuses the batch" ssrf_denied "$(with_item "{\"url\":\"http://intranet.internal/${TAG}/inside\"}")"
check "2: the problem names the item" '.item == 8 or .item == 2'
refused 3 "a default header that reaches a level 2 item refuses the batch" level_needs_http "$(with_item "{\"url\":\"${A}/${TAG}/l2\",\"level\":2,\"include\":[\"dom\",\"headers\"]}")"
call POST /v1/jobs "{\"type\":\"batch\",\"defaults\":{\"level\":0,\"include\":[\"raw\",\"extract\"],\"extract\":{\"links\":false}},\"items\":[{\"url\":\"${A}/${TAG}/noextract\",\"include\":[\"raw\",\"headers\"]}]}"
note "4: HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"
expect 422 "4: a default extract that reaches an item without include extract refuses the batch"
if [ "${STATUS}" = 201 ]; then call POST "/v1/jobs/$(value .id)/cancel"; job_end "$(value .id)" 60; fi
equal "1: nothing is stored for a refused batch (jobs, requests of a key)" "$(sql "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM requests WHERE api_key_id IS NOT NULL)")" '0|0'
equal "1: and no page was asked for" "$(tagged | jq -c 'map(.url)')" '[]'

# --- the receiver's first answer is a 503: spent on a job of its own -------
page "{\"host\":\"page-e.test\",\"path\":\"/warm\",\"body\":\"<p>${filler}</p>\"}" || exit 3
job "{\"type\":\"batch\",\"urls\":[\"http://page-e.test:8091/warm\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${HOOKS}/050/warm\",\"secret\":\"${SECRET}\"}}"
must expect 201 "the job that goes first is taken"
warmed() { [ "$(hooks_seen | jq '[.[] | select(.path == "/050/warm" and .answered < 300)] | length')" -ge 1 ]; }
must until_true 120 "the receiver has taken a delivery, its first 503 behind it" warmed

# --- what fills the cache --------------------------------------------------
# prime <name>: a fetch with the very fields its item will have.
prime() {
    local request
    request="$(jq -c --arg name "$1" --argjson d "${DEFAULTS}" 'map(select(.name == $name and .cached)) | .[0] | $d + .own + {url}' <<< "${E}")"
    call POST /v1/fetch "${request}"
    must check "9: the fetch that fills the cache for $1 is ok and no hit" '.outcome == "ok" and .cached == false'
}
prime akept
PRIME_A="${BODY}"
prime bkept
PRIME_B="${BODY}"
ASKED_BEFORE="$(pages_seen | jq length)"

# --- the job, read while it runs -------------------------------------------
job "${MAIN}"
must expect 201 "5: the batch of 30 is taken"
JOB_ID="${JOB}"
note "accepted: $(jq -c '{state, items, visitors, advisories}' <<< "${BODY}")"
check "5: 30 items, all pending, one visitor" '.items == {total: 30, succeeded: 0, failed: 0, cancelled: 0, pending: 30} and .visitors == 1'

# walk [query]: every page of the items, 7 at a time, into WALKED (an array)
# and BROKEN (what was wrong with the paging itself).
walk() {
    local cursor='' pages=0 all='[]'
    BROKEN=''
    while :; do
        call GET "/v1/jobs/${JOB_ID}/items?limit=7${1:-}${cursor:+&cursor=${cursor}}"
        if [ "${STATUS}" != 200 ]; then BROKEN="HTTP ${STATUS} ${BODY:0:300}"; break; fi
        pages=$((pages + 1))
        # A result is kept here as "there is one": thirty of them are too long for an argument.
        all="$(jq -c --argjson more "${BODY}" '. + ($more.items | map(.result |= (if . == null then null else true end)))' <<< "${all}")"
        cursor="$(value '.next_cursor // empty')"
        [ -n "${cursor}" ] || break
        [ "${pages}" -lt 12 ] || { BROKEN="more than 12 pages of 7 for 30 items"; break; }
    done
    WALKED="${all}"
    if [ -z "${BROKEN}" ] && [ "${pages}" != 5 ]; then BROKEN="${pages} pages of 7, not 5"; fi
}
# walk_faults <walk> <walk before> <job before> <job after>: a line per fault.
walk_faults() {
    jq -rn --argjson now "$1" --argjson was "$2" --argjson j0 "$3" --argjson j1 "$4" --argjson e "${E}" '
        def over: .state == "succeeded" or .state == "failed" or .state == "cancelled";
        (if ($now | map(.seq)) != [range(30)] then "16: seq \($now | map(.seq) | tostring)" else empty end),
        (if ($now | map(.url)) != ($e | map(.url)) then "5: the urls are not the plan: \($now | map(.url) | tostring)" else empty end),
        ($was[] as $old | $now[] | select(.seq == $old.seq and ($old | over) and .state != $old.state) | "17: item \(.seq) went from \($old.state) to \(.state)"),
        ($now[] | select(over and .finished_at == null) | "17: item \(.seq) is \(.state) without finished_at"),
        ($now[] | select((over | not) and .finished_at != null) | "17: item \(.seq) is \(.state) with finished_at"),
        ($now[] | select(.state == "succeeded" and .result == null) | "17: item \(.seq) succeeded and has no result"),
        ((["succeeded", "failed"][]) as $s | ($now | map(select(.state == $s)) | length) as $n
            | select($n < $j0.items[$s] or $n > $j1.items[$s]) | "17: \($n) items \($s), the job said \($j0.items[$s]) before and \($j1.items[$s]) after")'
}
# The checker must see a fault that is there.
fake="$(jq -c 'map({seq, url, state: "succeeded", finished_at: null, result: null})' <<< "${E}")"
fake_job='{"items":{"succeeded":0,"failed":0}}'
equal "(the walk's checker sees made-up faults)" "$([ "$(walk_faults "$(jq -c 'reverse' <<< "${fake}")" '[]' "${fake_job}" "${fake_job}" | wc -l)" -ge 30 ] && echo yes)" yes

walks=0 mid=0 before='[]' faults='' end=$((SECONDS + 900))
while :; do
    call GET "/v1/jobs/${JOB_ID}"
    j0="${BODY}"
    state="$(value .state)"
    walk
    walks=$((walks + 1))
    # Each fault begins with the number of its expectation.
    [ -z "${BROKEN}" ] || faults+="16: [walk ${walks}] ${BROKEN}"$'\n'
    call GET "/v1/jobs/${JOB_ID}"
    j1="${BODY}"
    found="$(walk_faults "${WALKED}" "${before}" "${j0}" "${j1}" 2>&1)"
    [ -z "${found}" ] || faults+="$(sed "s/\$/ [walk ${walks}]/" <<< "${found}")"$'\n'
    before="${WALKED}"
    over="$(jq 'map(select(.state != "queued" and .state != "running")) | length' <<< "${WALKED}")"
    if [ "${over}" -gt 0 ] && [ "${over}" -lt 30 ]; then
        mid=$((mid + 1))
        note "walk ${walks} (${SECONDS} s): $(jq -c 'group_by(.state) | map({(.[0].state): length}) | add' <<< "${WALKED}")"
        if [ $((mid % 5)) = 1 ]; then
            call GET "/v1/jobs/${JOB_ID}/items?limit=200&results=false"
            [ "$(jq '(.items | length) == 30 and (.items | all(.result == null)) and .next_cursor == null' <<< "${BODY}")" = true ] \
                || faults+="18: [walk ${walks}] results=false: ${BODY:0:400}"$'\n'
        fi
    fi
    case "${state}" in succeeded | partial | failed | cancelled) break ;; esac
    if [ "${SECONDS}" -ge "${end}" ]; then
        fail "15: the job ended within 900 s" "$(head -c 1500 <<< "${j1}")"
        break
    fi
    sleep 2
done
note "${walks} walks, ${mid} of them with the job half way"
[ "${mid}" -ge 2 ] || not_met "16: fewer than two walks met the job half way"
for n in 16 17 18 5; do
    equal "${n}: nothing wrong in ${walks} walks while it ran" "$(grep "^${n}: " <<< "${faults}" | head -n 12)" ''
done
# Anything else in there is the checker's own complaint.
equal "(the walk's checker ran every time)" "$(grep -v -e '^[0-9]*: ' -e '^$' <<< "${faults}" | head -n 5)" ''

# --- what each item got ----------------------------------------------------
call GET "/v1/jobs/${JOB_ID}"
FINAL="${BODY}"
note "the job: $(jq -c '{state, items, error, paused, started_at, finished_at}' <<< "${FINAL}")"
call GET "/v1/jobs/${JOB_ID}/items?limit=200"
ITEMS="${OUT}/items.json" # a file: thirty results are too long for an argument
jq -c .items <<< "${BODY}" > "${ITEMS}"
jq -r --argjson e "${E}" '.[] | . as $i | $e[$i.seq] as $x
    | "     \($i.seq) \($x.name) L\($x.level) \($i.state) \($i.outcome) \($i.error) status=\($i.result.status) cached=\($i.result.cached) \($i.result.persona.engine) \($i.result.persona.id) attempts=\($i.result.attempts | length) \($i.result.reason)"' "${ITEMS}"

# item_faults <plan>: "<expectation>: item n ...".
item_faults() {
    jq -rn --slurpfile i "${ITEMS}" --argjson e "$1" '
        $i[0] as $items | $e[] as $x | ($items[$x.seq] // {}) as $i | ($i.result // {}) as $r | "item \($x.seq) (\($x.name), L\($x.level))" as $who
        | (if $i.url != $x.url then "5: \($who): url \($i.url)" else empty end),
          (if $i.state != $x.state or $i.outcome != $x.outcome then "\(if $x.name == "amoved" then 11 elif $x.name == "b404" then 10 else 15 end): \($who): \($i.state) \($i.outcome) \($i.error), expected \($x.state) \($x.outcome)" else empty end),
          (if $r.level != $x.level then "8: \($who): result.level \($r.level)" else empty end),
          (if $x.cached then
              (if $r.cached != true or ($r.attempts | length) != 0 or $r.pacing.waited_ms != 0 then "9: \($who): cached \($r.cached), \($r.attempts | length) attempts, pacing \($r.pacing | tostring)" else empty end)
           else
              (if $r.cached != false then "9: \($who): cached \($r.cached), expected a visit" else empty end),
              (if ($r.attempts | length) != 1 then "12: \($who): attempts \($r.attempts | tostring)" else empty end)
           end),
          (if $x.level == 0 and $r.persona != null then "8: \($who): a persona at level 0: \($r.persona | tostring)"
           elif $x.level > 0 and $r.persona == null then "8: \($who): no persona"
           elif $x.level > 0 and ($x.own.persona.engines != null) and $r.persona.engine != $x.own.persona.engines[0] then "8: \($who): engine \($r.persona.engine)"
           else empty end),
          (if $x.state == "succeeded" then
              (if $r.status != $x.status then "\(if $x.name == "b404" then 10 else 6 end): \($who): status \($r.status)" else empty end),
              ([$r.artifacts // {} | to_entries[] | select(.value != null) | .key] | sort) as $got
              | ([if $x.inc | index("raw") then "raw_body" else empty end, if $x.inc | index("dom") then "dom_html" else empty end, if $x.inc | index("screenshot") then "screenshot" else empty end] | sort) as $want
              | (if $got != $want then "6: \($who): artifacts \($got | tostring), asked for \($want | tostring)" else empty end),
                (if ($x.inc | index("headers")) and (($r.headers // []) | length) == 0 then "6: \($who): no headers" else empty end),
                (if ($x.inc | index("extract") | not) then (if $r.extract != null then "6: \($who): an extract nobody asked for" else empty end)
                 elif $r.extract == null then "6: \($who): no extract"
                 else (if $x.md then (if ($r.extract.markdown // "" | contains($x.mark)) then empty else "6: \($who): markdown without its mark: \($r.extract.markdown // "" | .[0:200])" end)
                       elif $r.extract.markdown != null then "6: \($who): markdown it left out" else empty end),
                      (if $x.links and $r.extract.links == null then "6: \($who): no links" elif ($x.links | not) and $r.extract.links != null then "6: \($who): links it left out" else empty end)
                 end)
           else empty end)'
}
# Seen to fail: two items that swapped their pages.
swapped="$(jq -c '(.[0].mark) as $a | (.[1].mark) as $b | .[0].mark = $b | .[1].mark = $a' <<< "${E}")"
equal "(the items' checker sees two swapped marks)" "$(item_faults "${swapped}" | grep -c 'item [01] .*markdown without its mark')" 2
faults="$(item_faults "${E}" 2>&1)"
equal "(the items' checker ran to its end)" "$(grep -v -e '^[0-9]*: ' -e '^$' <<< "${faults}" | head -n 5)" ''
for n in 5 6 8 9 10 11 12 15; do
    equal "${n}: every item has what it asked for (checks of expectation ${n})" "$(grep "^${n}: " <<< "${faults}" | head -n 12)" ''
done
equal "8: the persona items of each site, hits aside, were read by one persona" \
    "$(jq -rn --slurpfile i "${ITEMS}" --argjson e "${E}" '$i[0] as $items | [$e[] | select(.level > 0 and (.cached | not)) | {site, p: $items[.seq].result.persona.id}] | group_by(.site) | map(select((map(.p) | unique | length) != 1) | "\(.[0].site): \(map(.p) | unique | tostring)") | .[]')" ''

# Each item's kept bytes carry its own page's mark.
wrong='' read=0
while IFS='|' read -r seq mark kind id <&3; do
    [ -n "${id}" ] || continue
    call GET "/v1/artifacts/${id}"
    read=$((read + 1))
    if [ "${STATUS}" != 200 ] || ! grep --quiet --fixed-strings "${mark}" <<< "${BODY}"; then
        wrong+="item ${seq} ${kind} ${id}: HTTP ${STATUS}, not ${mark}: ${BODY:0:120}"$'\n'
    fi
done 3<<< "$(jq -rn --slurpfile i "${ITEMS}" --argjson e "${E}" '$i[0] as $items | $e[] as $x | $items[$x.seq].result.artifacts // {} | to_entries[] | select(.value != null and (.key == "raw_body" or .key == "dom_html")) | "\($x.seq)|\($x.mark)|\(.key)|\(.value)"')"
note "${read} artifacts read"
[ "${read}" -ge 25 ] || fail "6: the artifacts of the items were there to read" "only ${read}"
equal "6: each artifact holds its own item's page" "${wrong}" ''
equal "9: a hit's artifacts are its own, not the ones of the fetch that filled the cache" \
    "$(jq -rn --slurpfile i "${ITEMS}" --argjson e "${E}" --argjson pa "${PRIME_A}" --argjson pb "${PRIME_B}" '
        $i[0] as $items | [$pa, $pb | .artifacts[]] as $primed | $e[] | select(.cached) | $items[.seq].result.artifacts | to_entries[] | select(.value as $v | $primed | index($v)) | "\(.key) \(.value)"')" ''

# --- what the site saw -----------------------------------------------------
all="$(pages_seen)"
during="$(jq -c --argjson from "${ASKED_BEFORE}" --arg tag "/${TAG}/" '[.[$from:][] | select(.url | startswith($tag))]' <<< "${all}")"
# Each request of the job, with the item it was for.
arrivals="$(jq -nc --argjson log "${during}" --argjson e "${E}" '
    [$log[] | . as $q | ($q.host | split(".")[0] | ltrimstr("page-")) as $site | $q.headers["x-item"] as $own
     | [$e[] | select(.site == $site and .path == $q.url and (.cached | not) and .headers["X-Item"] == $own)] as $m
     | {at: $q.at, site: $site, url: $q.url, method: $q.method, seq: (if ($m | length) == 1 then $m[0].seq else null end),
        batch: $q.headers["x-batch"], own: $own, ua: $q.headers["user-agent"], referer: $q.headers.referer}]')"
jq -r '.[] | "     \(.at | .[11:23]) \(.site) \(.url) seq=\(.seq) x-batch=\(.batch) x-item=\(.own) ref=\(.referer) ua=\(.ua | .[0:40])"' <<< "${arrivals}"
equal "12: every item that is visited was asked for once, and nothing else of the job" \
    "$(jq -c 'map(.seq) | sort_by(. // -1)' <<< "${arrivals}")" "$(jq -c '[.[] | select(.cached | not) | .seq]' <<< "${E}")"
equal "9: the page of each hit was asked for only by the fetch that filled it and by the neighbours that may not have it" \
    "$(jq -rn --argjson all "${all}" --arg a "/${TAG}/akept" --arg b "/${TAG}/bkept" '[$a, $b] | map(. as $p | [$all[] | select(.url == $p)] | length) | join(" ")')" '3 2'
equal "7: each request brings the headers of its own item and no other's" "$(jq -rn --argjson got "${arrivals}" --argjson e "${E}" '
    $got[] | select(.seq != null) | . as $q | $e[$q.seq] as $x
    | select($q.batch != $x.headers["X-Batch"] or $q.own != $x.headers["X-Item"]
             or ($x.headers.Referer != null and $q.referer != $x.headers.Referer)
             or ($x.level == 0 and (($q.ua // "" | startswith("kage/")) | not))
             or ($x.level > 0 and ($q.ua // "" | startswith("kage/"))))
    | "item \($x.seq) (\($x.name), L\($x.level)): \($q | tostring)"')" ''
# order <jq filter on a plan entry>: the sites whose requests came out of order.
order() {
    jq -rn --argjson got "${arrivals}" --argjson e "${E}" "[\$got[] | select(.seq != null) | . as \$q | \$e[\$q.seq] | select($1) | {site, seq}]
        | group_by(.site) | map(select(map(.seq) != (map(.seq) | sort)) | \"\(.[0].site): \(map(.seq) | tostring)\") | .[]"
}
equal "13: each site's persona items came in the order given" "$(order '.level > 0')" ''
equal "13: each site's level 0 items came in the order given" "$(order '.level == 0')" ''
equal "14: each site's pages came in the job's order, across levels too" "$(order true)" ''
equal "12: /robots.txt was never asked for" "$(jq '[.[] | select(.url | test("robots.txt"))] | length' <<< "${all}")" 0
equal "11: nothing was asked of the refused name" "$(jq '[.[] | select(.host == "intranet.internal")] | length' <<< "${all}")" 0

# --- the counts ------------------------------------------------------------
equal "15: the job ends partial: 29 succeeded, 1 failed" "$(jq -c '[.state, .items]' <<< "${FINAL}")" \
    '["partial",{"total":30,"succeeded":29,"failed":1,"cancelled":0,"pending":0}]'
equal "15: and its items say the same" "$(jq -c 'group_by(.state) | map([.[0].state, length])' "${ITEMS}")" '[["failed",1],["succeeded",29]]'
call GET '/v1/jobs?limit=50'
equal "15: and the list of jobs says the same" \
    "$(jq -c --arg id "${JOB_ID}" '.items // .jobs | map(select(.id == $id)) | .[0] | [.state, .items]' <<< "${BODY}")" "$(jq -c '[.state, .items]' <<< "${FINAL}")"

# --- the webhook -----------------------------------------------------------
told() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id = '${JOB_ID}' AND state NOT IN ('delivered','superseded')")" = 0 ]; }
until_true 120 "20: every event of the job is delivered or superseded" told
rows="$(sql "SELECT event, state, attempts, id FROM webhook_deliveries WHERE job_id = '${JOB_ID}' ORDER BY created_at, id")"
note "events stored:"
sed 's/^/     | /' <<< "${rows}"
progress="$(grep -c '^job\.progress|' <<< "${rows}")"
equal "19: between 1 and 4 progress events" "$([ "${progress}" -ge 1 ] && [ "${progress}" -le 4 ] && echo yes || echo "${progress}")" yes
equal "20: one end event, job.completed" "$(grep -v '^job\.progress|' <<< "${rows}" | cut -d '|' -f 1)" 'job.completed'
got="$(hooks_seen | jq -c '[.[] | select(.path == "/050/main")]')"
jq -r '.[] | "     \(.event) answered=\(.answered) verified=\(.verified) \(.delivery) \(.body.job.state) \(.body.job.items | tostring)"' <<< "${got}"
taken="$(jq -c 'reduce (.[] | select(.answered < 300)) as $d ([]; if any(.delivery == $d.delivery) then . else . + [$d] end)' <<< "${got}")"
check "20: every delivery is signed" 'length >= 1 and all(.verified)' "${got}"
check "19: each body's counters add up to 30" 'all(.body.job.items | .total == 30 and .succeeded + .failed + .cancelled + .pending == 30)' "${taken}"
check "19: the k-th progress event shows at least 7k items over, and more than the one before" \
    '[.[] | select(.event == "job.progress") | .body.job.items | 30 - .pending] as $n | ($n | length) >= 1 and all(range($n | length); $n[.] >= 7 * (. + 1) and (. == 0 or $n[.] > $n[. - 1]))' "${taken}"
check "20: the end event came once, and last" '([.[] | select(.event == "job.completed")] | length) == 1 and .[-1].event == "job.completed"' "${taken}"
check "20: its body shows the job as it ended" '.[-1].body.job | .state == "partial" and .items.succeeded == 29 and .items.failed == 1' "${taken}"
equal "20: no body names a page, a site or a persona" "$(jq -c '[.[] | .body | tostring | select(test("page-[abc]|/'"${TAG}"'/|\"p_"))] | length' <<< "${got}")" 0
equal "1: a refused batch sent no event" "$(hooks_seen | jq '[.[] | select(.path == "/050/refused")] | length')" 0

# --- the 404 is not kept ----------------------------------------------------
request="$(jq -c --argjson d "${DEFAULTS}" 'map(select(.name == "b404")) | .[0] | $d + .own + {url}' <<< "${E}")"
call POST /v1/fetch "${request}"
check "10: the same request again is a visit, not a hit" '.outcome == "ok" and .status == 404 and .cached == false'
equal "10: and the site was asked a second time" "$(pages_seen | jq --arg p "/${TAG}/b404" '[.[] | select(.url == $p)] | length')" 2

echo "     --- the server's WARN and ERROR lines"
klog | grep '"level":"\(WARN\|ERROR\)"' | cut -c 1-500 | tail -n 30 | sed 's/^/     | /'

books
finish
