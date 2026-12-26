#!/usr/bin/env bash
# try: a persona is retired or regenerated under a session's fetch, a fetch, two flows and a crawl, and its proxy leaves the declared list under a batch
# limit: 30m
#
# The numbers of the checks are the sentences of the try's notes. The pool is
# a declared list in a file. Timers are short: sweep 5 s, archive after 60 s
# (the sidecar closes an idle browser after 20 s, so before that), sync 15 s.
set -uo pipefail
source "${QA3}/lib.sh"

# Never in OUT.
work="$(mktemp --directory)"
list="${work}/list.txt"
for one in a b c; do echo "proxy-${one}:3128:provider-${one}:e2e-only-${one}:DE"; done > "${list}"
chmod 0755 "${work}"
chmod 0644 "${list}"

up KAGE__PERSONAS__SWEEP_INTERVAL=5s \
    KAGE__PERSONAS__ARCHIVE_AFTER=60s \
    KAGE__PROXIES__SYNC_INTERVAL=15s \
    KAGE__PROXIES__STATIC_LIST= \
    "KAGE_STATIC_LIST_FILE=${list}" \
    KAGE_SIDECAR_CONTEXT_IDLE_MS=20000 || exit 3

H=http://page
P=.test:8091

# --- helpers --------------------------------------------------------------

# <path> <delay ms> <cookie or ''> [html]
a_page() {
    local headers='{"content-type":"text/html; charset=utf-8"}'
    if [ -n "$3" ]; then headers="$(jq --compact-output --arg c "$3=old; Path=/; Max-Age=86400" '. + {"set-cookie": $c}' <<< "${headers}")"; fi
    page "$(jq --compact-output --null-input --arg path "$1" --argjson delay "$2" --argjson headers "${headers}" \
        --arg body "<!doctype html><title>Page $1</title><h1>Page $1</h1><p>Some words of the page $1, enough to be read by somebody.</p>${4:-}" \
        '{path: $path, delay_ms: $delay, headers: $headers, body: $body}')"
}
ip_of() { docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$1")"; }
# The proxy the last request for a path came through.
proxy_of() {
    local from one
    from="$(pages_seen | jq --raw-output --arg p "$1" '[.[] | select(.url == $p)] | last | .from // empty')"
    [ -n "${from}" ] || return 1
    for one in proxy-a proxy-b proxy-c; do
        case " $(ip_of "${one}") " in *" ${from} "*) echo "${one}"; return 0 ;; esac
    done
    return 1
}
live_on() { sql "SELECT p.id FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE x.host = '$1' AND p.state <> 'retired'"; }
host_of() { sql "SELECT x.host FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE p.id = '$1'"; }
holder() { sql "SELECT persona_id FROM sessions WHERE id = '$1'"; }
state_of() { sql "SELECT state || ' ' || coalesce(retire_reason, '-') FROM personas WHERE id = '$1'"; }
cookies_of() { sql "SELECT count(*) FROM http_cookies WHERE persona_id = '$1'"; }
assets_of() { sql "SELECT count(*) FROM http_assets WHERE persona_id = '$1'"; }
under_way() { [ "$(asked "$1")" -ge 1 ]; }
# Puts a cookie (when Kage wrote none) and a remembered asset on a persona, so
# that "they are gone" says something.
seed() {
    local n
    for n in $(seq 1 15); do
        [ "$(cookies_of "$1")" -ge 1 ] && break
        sleep 1
    done
    if [ "$(cookies_of "$1")" -ge 1 ]; then
        note "Kage keeps $(cookies_of "$1") cookie(s) of persona $1"
    else
        sql "INSERT INTO http_cookies (proxy_id, persona_id, domain, host_only, path, name, value, secure, http_only, created_at, last_used_at, ordinal) SELECT proxy_id, id, 'page-a.test', true, '/', 'seeded', 'old', false, false, now(), now(), 900 FROM personas WHERE id = '$1'" > /dev/null
        note "Kage wrote no cookie of persona $1: the try put one in"
    fi
    sql "INSERT INTO http_assets (persona_id, url, host, etag, policy, stored_at) VALUES ('$1', 'http://page-a.test:8091/seeded.css', 'page-a.test', 'seeded', '', now())" > /dev/null
    note "before it goes: $(cookies_of "$1") cookie(s), $(assets_of "$1") remembered asset(s)"
}
gone_of() {
    equal "4. $2: no http cookie of the old persona is kept" "$(cookies_of "$1")" 0
    equal "4. $2: nor a remembered asset" "$(assets_of "$1")" 0
}
# <name> <url> <level> [members]: a fetch beside the script.
bg_fetch() {
    local name="$1"
    shift
    (
        fetch "$@"
        printf '%s' "${BODY}" > "${work}/${name}.body"
        echo "${STATUS} ${TOOK}" > "${work}/${name}.status"
    ) &
}
answered() { [ -s "${work}/$1.status" ]; }
judge() {
    local status took body
    read -r status took < "${work}/$1.status"
    body="$(cat "${work}/$1.body")"
    note "$2: HTTP ${status} after ${took} s: $(jq --compact-output '{outcome, reason, code, constraint, state, job_id, attempts: (.attempts | if type == "array" then map({outcome, reason}) else . end)}' <<< "${body}" 2> /dev/null | head -c 700)"
    if [ "${status}" != 000 ] && [ "${status}" != 500 ] && [ "$(jq '(.outcome // .code // .state // .job_id) != null' <<< "${body}" 2> /dev/null)" = true ]; then
        pass "2. $2: the caller of the page under way has an answer, no 500"
    else
        fail "2. $2: the caller of the page under way has an answer, no 500" "HTTP ${status} ${body}"
    fi
}
# <path> [name of a bg_fetch]: the moment a persona is to go.
moment() {
    until_true 120 "$1 is asked for" under_way "$1"
    [ "${HELD}" = true ] || return 1
    if [ -n "${2:-}" ] && answered "$2"; then
        not_met "$1: the answer was there before the persona could go"
        return 1
    fi
}
# <command> <persona> [--json]: `kage persona <command>`; leaves SAID.
persona_cli() {
    local code=0
    SAID="$(cli persona "$@" 2> "${work}/cli.err")" || code=$?
    note "kage persona $1 $2: exit ${code}: $(head -c 300 <<< "${SAID}" | tr '\n' ' ')"
    [ "${code}" -eq 0 ] || note "$(tail -n 3 "${work}/cli.err")"
    return "${code}"
}
# <persona> <domain>: opens sessions until one is that persona's; leaves SID.
_n=0
session_on() {
    local tried=() id _
    SID=''
    for _ in 1 2 3 4 5 6; do
        _n=$((_n + 1))
        id="on-${_n}"
        call POST /v1/sessions "{\"id\":\"${id}\",\"domain\":\"$2\"}"
        [ "${STATUS}" = 201 ] || break
        if [ "$(holder "${id}")" = "$1" ]; then
            SID="${id}"
            break
        fi
        tried+=("${id}")
    done
    for id in "${tried[@]}"; do call DELETE "/v1/sessions/${id}"; done
    [ -n "${SID}" ] || note "no session came to persona $1: HTTP ${STATUS} ${BODY}"
}
new_on() { [ "$(live_on "$1" | grep --count .)" -eq 1 ] && [ "$(live_on "$1")" != "$2" ]; }
# <path>: the Cookie header of the last request for it.
cookie_sent() { pages_seen | jq --raw-output --arg p "$1" '[.[] | select(.url == $p)] | last | .headers.cookie // ""'; }
items() {
    call GET "/v1/jobs/${JOB}/items?results=true"
    note "items: $(value '[.items[] | {seq, state, error, url: (.url // null), outcome: (.result.outcome // null), reason: (.result.reason // null), step: (.step.ok // null)}] | tostring' | head -c 2500)"
    note "attempts (n|persona|outcome|reason|at): $(sql "SELECT a.n, left(a.persona_id::text, 18), a.outcome, coalesce(a.reason, '-'), to_char(a.started_at, 'MI:SS') FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${JOB}' ORDER BY a.started_at" | tr '\n' ' ')"
}

# --- A: a session's fetch under way, `retire` -----------------------------

echo "==> A: retire under a session's fetch"
a_page /a-first 0 kept
a_page /a-slow 15000 late
a_page /a-after 0 ''
call POST /v1/sessions '{"id":"sa","domain":"page-a.test"}'
must expect 201 "setup: a session is opened"
fetch "${H}-a${P}/a-first" 2 '"session_id":"sa"'
must check "setup: the session's persona reads a page" '.outcome == "ok"'
A="$(holder sa)"
A_HOST="$(host_of "${A}")"
note "A is persona ${A} behind ${A_HOST}"
seed "${A}"
A_SHOWN=0
bg_fetch a "${H}-a${P}/a-slow" 2 '"session_id":"sa","timeout_ms":90000'
if moment /a-slow a; then
    A_SHOWN=1
    persona_cli retire "${A}"
    equal "1. A: retire succeeds while the persona reads" "$?" 0
    equal "1. A: the persona is retired at once" "$(state_of "${A}")" "retired operator"
    fetch "${H}-a${P}/a-first" 2 '"session_id":"sa"'
    problem 404 session_not_found "3. A: a fetch that names the session is told"
    call POST /v1/sessions '{"id":"sa","domain":"page-a.test"}'
    expect 201 "3. A: the same id opens a new session"
    note "the new session is persona $(holder sa)"
    equal "3. A: the new session is not the retired persona's" "$([ "$(holder sa)" != "${A}" ] && echo another)" another
    call DELETE /v1/sessions/sa
    before="$(sql "SELECT retired_at FROM personas WHERE id = '${A}'")"
    persona_cli retire "${A}"
    equal "1. A: retiring a retired persona succeeds" "$?" 0
    equal "1. A: and changes nothing" "$(sql "SELECT retired_at FROM personas WHERE id = '${A}'")" "${before}"
    call POST "/v1/admin/personas/${A}/regenerate" '' "$(admin)"
    problem 409 conflict "1. A: a retired persona cannot be regenerated"
fi
wait
answered a && judge a "A, a session's fetch"
equal "12. A: the session's page under way was not asked for again by another persona" "$(asked /a-slow)" 1
# The rest goes by A being gone.
[ "${A_SHOWN}" = 1 ] || finish
gone_of "${A}" "A, after its page under way ended"
until_true 60 "6. A: a new persona is behind ${A_HOST}, and only one" new_on "${A_HOST}" "${A}"
equal "6. A: one live persona behind ${A_HOST}" "$(live_on "${A_HOST}" | grep --count .)" 1
NEW="$(live_on "${A_HOST}")"
session_on "${NEW}" page-a.test
if [ -n "${SID}" ]; then
    fetch "${H}-a${P}/a-after" 2 "\"session_id\":\"${SID}\""
    check "5. A: the new persona reads the site" '.outcome == "ok"'
    equal "5. A: it came through the same proxy" "$(proxy_of /a-after)" "${A_HOST}"
    note "the new persona sent the cookies: '$(cookie_sent /a-after)'"
    equal "5. A: it does not send the old persona's cookies" "$(cookie_sent /a-after | grep --count -E 'kept=|late=|seeded=')" 0
    call DELETE "/v1/sessions/${SID}"
else
    not_met "5. A: a session of the new persona"
fi

# --- B: a fetch under way, `regenerate` -----------------------------------

echo "==> B: regenerate under a fetch"
a_page /b-slow 15000 lateb
a_page /b-after 0 ''
ready 90
bg_fetch b "${H}-b${P}/b-slow" 2 '"timeout_ms":90000'
B=''
if moment /b-slow b; then
    B_HOST="$(proxy_of /b-slow)"
    B="$(live_on "${B_HOST}")"
    note "B is persona ${B} behind ${B_HOST}"
    persona_cli regenerate "${B}" --json
    equal "1. B: regenerate succeeds while the persona reads" "$?" 0
    NEW="$(jq --raw-output '.id // empty' <<< "${SAID}" 2> /dev/null)"
    equal "1. B: the old persona is retired at once" "$(state_of "${B}")" "retired regenerated"
    equal "6. B: regenerate answers with the one live persona of the proxy, at once" "$(live_on "${B_HOST}")" "${NEW}"
    equal "6. B: which is another one" "$([ -n "${NEW}" ] && [ "${NEW}" != "${B}" ] && echo another)" another
fi
wait
answered b && judge b "B, a fetch"
equal "2. B: the site was asked at most three times (retries: 2)" "$([ "$(asked /b-slow)" -le 3 ] && echo yes)" yes
if [ -n "${B}" ] && [ -n "${NEW}" ]; then
    gone_of "${B}" "B, after its page under way ended"
    # A retry on the new persona itself would have set the cookie rightly.
    if [ "$(sql "SELECT count(*) FROM attempts WHERE persona_id = '${NEW}'")" = 0 ]; then
        equal "5. B: the cookie of the page under way is not in the jar of the proxy" \
            "$(sql "SELECT count(*) FROM http_cookies c JOIN proxies x ON x.id = c.proxy_id WHERE x.host = '${B_HOST}' AND c.name = 'lateb'")" 0
        session_on "${NEW}" page-b.test
        if [ -n "${SID}" ]; then
            fetch "${H}-b${P}/b-after" 2 "\"session_id\":\"${SID}\""
            check "5. B: the new persona reads the site" '.outcome == "ok"'
            note "the new persona sent the cookies: '$(cookie_sent /b-after)'"
            equal "5. B: it does not send the old persona's cookie" "$(cookie_sent /b-after | grep --count 'lateb=')" 0
            call DELETE "/v1/sessions/${SID}"
        else
            not_met "5. B: a session of the new persona"
        fi
    else
        note "B: the new persona took the page over: the check of the jar says nothing here"
    fi
fi

# --- C: a flow that only reads, the admin's retire ------------------------

echo "==> C: retire (API) under a flow that only reads"
a_page /c-start 0 ''
a_page /c-slow 15000 ''
ready 90
job "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":240000,\"actions\":[{\"action\":\"goto\",\"url\":\"${H}-c${P}/c-start\"},{\"action\":\"goto\",\"url\":\"${H}-c${P}/c-slow\",\"timeout_ms\":90000},{\"action\":\"extract\"}]}"
must expect 201 "setup: the reading flow is taken"
C=''
if moment /c-slow; then
    C="$(live_on "$(proxy_of /c-slow)")"
    note "C is persona ${C}"
    call POST "/v1/admin/personas/${C}/retire" '' "$(admin)"
    expect 200 "1. C: the admin's retire succeeds while the persona runs a flow"
    check "1. C: and says retired" '.state == "retired"'
fi
job_end "${JOB}" 300
state="$(value .state)"
items
equal "11. C: no step failed without saying why" "$(value '[.items[] | select(.state == "failed" and ((.error // .result.reason // "") == ""))] | length')" 0
equal "11. C: the reading flow goes on with another persona and succeeds" "${state}" succeeded
note "C: /c-start asked $(asked /c-start) times, /c-slow $(asked /c-slow) times"
equal "11. C: the site was asked at most three times" "$([ "$(asked /c-slow)" -le 3 ] && echo yes)" yes

# --- D: a flow that has clicked, `regenerate` -----------------------------

echo "==> D: regenerate under a flow that has clicked"
a_page /d-form 0 '' '<form method="post" action="/d-sent"><button id="order" style="font-size:24px;padding:20px 40px">Place the order</button></form>'
a_page /d-sent 15000 '' '<p id="done">Ordered, thank you.</p>'
ready 90
job "{\"type\":\"flow\",\"level\":2,\"timeout_ms\":240000,\"actions\":[{\"action\":\"goto\",\"url\":\"${H}-d${P}/d-form\"},{\"action\":\"click\",\"selector\":\"#order\",\"timeout_ms\":90000},{\"action\":\"wait_for\",\"selector\":\"#done\",\"timeout_ms\":90000},{\"action\":\"extract\"}]}"
must expect 201 "setup: the clicking flow is taken"
if moment /d-sent; then
    D="$(live_on "$(proxy_of /d-sent)")"
    note "D is persona ${D}"
    persona_cli regenerate "${D}"
    equal "1. D: regenerate succeeds while the persona runs a flow" "$?" 0
    equal "1. D: the old persona is retired at once" "$(state_of "${D}")" "retired regenerated"
fi
job_end "${JOB}" 300
items
equal "11. D: what the flow had sent arrived once" "$(asked /d-sent)" 1

# --- E: a crawl, `retire` -------------------------------------------------

echo "==> E: retire under a crawl"
a_page /e0 1000 '' '<ul><li><a href="/e1">The first one</a></li><li><a href="/e2">The second one</a></li><li><a href="/e3">The third one</a></li><li><a href="/e4">The fourth one</a></li><li><a href="/e5">The fifth one</a></li></ul>'
for n in 1 2 3 4 5; do a_page "/e${n}" 5000 ''; done
ready 90
job "{\"type\":\"crawl\",\"seeds\":[\"${H}-e${P}/e0\"],\"max_pages\":10,\"max_depth\":1,\"defaults\":{\"level\":2}}"
must expect 201 "setup: the crawl is taken"
E=''
e_second() { [ "$(pages_seen | jq '[.[] | select(.url | test("^/e[1-5]$"))] | length')" -ge 1 ]; }
until_true 120 "the crawl reads its first link" e_second
if [ "${HELD}" = true ]; then
    E="$(live_on "$(proxy_of /e0)")"
    note "E, the visitor, is persona ${E}"
    persona_cli retire "${E}"
    equal "1. E: retire succeeds under a crawl" "$?" 0
fi
job_end "${JOB}" 420
state="$(value .state)"
items
equal "10. E: the crawl ends well" "${state}" succeeded
equal "10. E: with all six pages read" "$(value '[.items[] | select(.state == "succeeded")] | length')" 6
if [ -n "${E}" ]; then
    equal "10. E: another persona read on after the visitor went" \
        "$([ "$(sql "SELECT count(*) FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${JOB}' AND a.persona_id <> '${E}'")" -ge 1 ] && echo yes)" yes
fi

# --- F: the proxy of a batch's visitor leaves the declared list -----------

echo "==> F: the visitor's proxy leaves the declared list"
urls=''
for n in $(seq 1 16); do
    a_page "/f${n}" 6000 "f${n}"
    urls="${urls}${urls:+,}\"${H}-f${P}/f${n}\""
done
ready 90
job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":2}}"
must expect 201 "setup: the batch is taken"
F=''
second_f() { [ "$(pages_seen | jq '[.[] | select(.url | test("^/f[0-9]+$"))] | length')" -ge 2 ]; }
must until_true 120 "the batch reads its second page" second_f
F_HOST="$(proxy_of /f1)"
F="$(live_on "${F_HOST}")"
note "F, the visitor, is persona ${F} behind ${F_HOST}"
session_on "${F}" page-a.test
F_SID="${SID}"
seed "${F}"
grep -v "^${F_HOST}:" "${list}" > "${work}/shorter"
cat "${work}/shorter" > "${list}"
edited="$(date +%s)"
note "the entry of ${F_HOST} is out of the list: $(grep --count . "${list}") entries are left"
synced="$(cli proxy list --sync --json 2> /dev/null)"
note "kage proxy list --sync: $(jq --compact-output .sync <<< "${synced}")"
equal "13. F: the command says one entry is missing and retires none yet" "$(jq --compact-output '[.sync.missing, .sync.retired]' <<< "${synced}")" '[1,0]'
equal "13. F: the proxy is still live after that sync" "$(sql "SELECT state <> 'retired' FROM proxies WHERE host = '${F_HOST}'")" t
f_retired() { [ "$(sql "SELECT state FROM proxies WHERE host = '${F_HOST}'")" = retired ]; }
until_true 150 "the server retires the proxy" f_retired
if [ "${HELD}" = true ]; then
    after=$(($(sql "SELECT floor(extract(epoch FROM retired_at))::bigint FROM proxies WHERE host = '${F_HOST}'") - edited))
    note "retired ${after} s after the edit (syncs every 15 s)"
    equal "13. F: not before the third sync without it" "$([ "${after}" -ge 25 ] && echo yes)" yes
    persona_gone() { [ "$(state_of "${F}")" = "retired proxy_retired" ]; }
    until_true 30 "14. F: its persona is retired" persona_gone
    equal "14. F: its persona is retired with the reason proxy_retired" "$(state_of "${F}")" "retired proxy_retired"
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in
    queued | running) ;;
    *) not_met "14. F: the batch was over before its visitor went ($(value .state))" ;;
    esac
    if [ -n "${F_SID}" ]; then
        fetch "${H}-a${P}/a-after" 2 "\"session_id\":\"${F_SID}\""
        problem 404 session_not_found "14. F: its session is over"
    else
        not_met "14. F: a session of the visitor"
    fi
    gone_of "${F}" "F, its proxy gone"
fi
job_end "${JOB}" 600
state="$(value .state)"
items
equal "14. F: the batch ends well" "${state}" succeeded
equal "14. F: with all sixteen pages read" "$(value '[.items[] | select(.state == "succeeded")] | length')" 16
equal "14. F: no live persona on the proxy that left" "$(live_on "${F_HOST}" | grep --count .)" 0
gone_of "${F}" "F, at the end of the batch"

# --- G: the profiles ------------------------------------------------------

echo "==> G: archive and deletion"
# Both sidecars mount the personas volume; kage's image has no shell.
in_volume() {
    dc exec -T browser-chromium node -e '
        const fs = require("fs"), p = "/var/lib/kage/personas/" + process.argv[1];
        if (!fs.existsSync(p)) console.log("ABSENT");
        else if (fs.statSync(p).isDirectory()) console.log(fs.readdirSync(p).sort().join(" "));
        else console.log(fs.readFileSync(p, "utf8"));' "$1" 2> /dev/null
}
all_archived() { [ "$(sql "SELECT count(*) FROM personas WHERE state = 'retired' AND profile_archived_at IS NULL")" = 0 ]; }
until_true 150 "every retired persona is archived (archive_after 60 s)" all_archived
note "retired (id|reason|archive|seconds to it): $(sql "SELECT left(id::text, 18), retire_reason, coalesce(profile_archive, '-'), floor(extract(epoch FROM profile_archived_at - retired_at)) FROM personas WHERE state = 'retired' ORDER BY retired_at" | tr '\n' ' ')"
equal "7. no archive came before archive_after" "$(sql "SELECT count(*) FROM personas WHERE profile_archived_at < retired_at + interval '60 seconds'")" 0
for row in $(sql "SELECT id || ',' || profile_dir FROM personas WHERE state = 'retired' ORDER BY retired_at"); do
    id="${row%%,*}"
    dir="${row#*,}"
    equal "7. the profile of ${id} is no longer at its place" "$(in_volume "${dir}")" ABSENT
done
equal "7. A's row names its archive" "$(sql "SELECT profile_archive FROM personas WHERE id = '${A}'")" ".archive/${A}"
holds="$(in_volume ".archive/${A}")"
note "A's archive holds: ${holds:0:400}"
equal "7. the archive holds a persona.json" "$(tr ' ' '\n' <<< "${holds}" | grep --count '^persona\.json$')" 1
description="$(in_volume ".archive/${A}/persona.json")"
note "persona.json: $(jq --compact-output . <<< "${description}" 2> /dev/null | head -c 600)"
equal "7. it names the persona" "$(jq --raw-output .persona_id <<< "${description}" 2> /dev/null)" "${A}"
equal "7. and holds no credential of the proxy" "$(grep --count -E 'e2e-only|provider-' <<< "${description}")" 0
equal "7. the row and the fingerprint stay" "$(sql "SELECT count(*) FROM personas WHERE id = '${A}' AND fingerprint IS NOT NULL")" 1
equal "7. and what it did on the site" "$(sql "SELECT count(*) > 0 FROM persona_domain_state WHERE persona_id = '${A}'")" t
# retention_days is 7 and no less than 1: the try dates the archive back.
sql "UPDATE personas SET profile_archived_at = now() - interval '8 days' WHERE id = '${A}'" > /dev/null
deleted() { [ "$(sql "SELECT profile_deleted_at IS NOT NULL FROM personas WHERE id = '${A}'")" = t ]; }
until_true 60 "the archive that is 8 days old (dated back) is deleted" deleted
equal "8. the archive is gone from the volume" "$(in_volume ".archive/${A}")" ABSENT

# --- H: what is on record -------------------------------------------------

echo "==> H: audit and health events, and the whole run"
note "audit: $(sql "SELECT actor, action, outcome, left(coalesce(target, '-'), 60) FROM audit_events WHERE action LIKE '%persona%' ORDER BY at" | tr '\n' ' ')"
note "persona_retired: $(sql "SELECT left(subject_id::text, 18), details->>'reason', details->>'sessions_ended', details->>'http_cookies_deleted', details->>'http_assets_deleted' FROM health_events WHERE kind = 'persona_retired' ORDER BY at" | tr '\n' ' ')"
audited() { sql "SELECT count(*) FROM audit_events WHERE action = '$1' AND outcome = 'success' AND position('$2' IN coalesce(target, '')) > 0"; }
told() { sql "SELECT string_agg(details->>'reason', ' ') FROM health_events WHERE kind = 'persona_retired' AND subject_id = '$1'"; }
equal "9. A: both retires are audited" "$(audited persona.retire "${A}")" 2
equal "9. A: one persona_retired event, reason operator" "$(told "${A}")" operator
equal "9. A: the event counts the one session that ended" \
    "$(sql "SELECT details->>'sessions_ended' FROM health_events WHERE kind = 'persona_retired' AND subject_id = '${A}'")" 1
if [ -n "${B}" ]; then
    equal "9. B: regenerate is audited" "$(audited persona.regenerate "${B}")" 1
    equal "9. B: a persona_retired event, reason regenerated" "$(told "${B}")" regenerated
fi
if [ -n "${C}" ]; then
    equal "9. C: the admin's retire is audited" "$(audited admin.persona.retire "${C}")" 1
    equal "9. C: a persona_retired event, reason operator" "$(told "${C}")" operator
fi
equal "9. F: a persona_retired event, reason proxy_retired" "$(told "${F}")" proxy_retired
equal "3. no attempt began with a persona that was retired already" \
    "$(sql "SELECT count(*) FROM attempts a JOIN personas p ON p.id = a.persona_id WHERE a.started_at > p.retired_at")" 0
equal "4. no cookie of any retired persona came back" \
    "$(sql "SELECT count(*) FROM http_cookies c JOIN personas p ON p.id = c.persona_id WHERE p.state = 'retired'")" 0
equal "4. nor a remembered asset" \
    "$(sql "SELECT count(*) FROM http_assets a JOIN personas p ON p.id = a.persona_id WHERE p.state = 'retired'")" 0
equal "6. never two live personas behind one proxy" \
    "$(sql "SELECT count(*) FROM (SELECT proxy_id FROM personas WHERE state <> 'retired' GROUP BY proxy_id HAVING count(*) > 1) two")" 0
equal "2. the server did not panic" "$(klog | grep --count 'panicked')" 0
note "warnings and errors of the server: $(klog | grep -E '"level":"(WARN|ERROR)"| (WARN|ERROR) ' | tail -n 25 | cut -c 1-300)"
finish
