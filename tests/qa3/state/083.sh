#!/usr/bin/env bash
# try: the first day: three proxies, no persona, the sidecars late, warm-up on: what a fetch, a job and /readyz say
# limit: 30m
# needs: apt:libnss3-tools
#
# Both sidecars are away when the server starts, so that there is a moment with
# no persona at all. Then Chromium comes (Firefox not yet), then Firefox. A
# "sidecar that is away" is its container running nothing. Warm-up is on, two
# visits a persona, on https pages of the world, whose certificate authority is
# written into each persona's profile as soon as the persona exists.
# The numbers of the checks are the sentences of the try's notes.
set -uo pipefail
source "${QA3}/lib.sh"

OTHER=http://other.qa.test:8091
work="$(mktemp --directory)"
chmod 0755 "${work}"
bash /scripts/qa/infra/tls/mkcerts.sh > /dev/null || { _bench "no certificates"; exit 3; }

# --- the overlays ---------------------------------------------------------

allow='fixture.kage.test:8088,world.kage.test:8089,qa.kage.test:8091,other.qa.test:8091,tls.kage.test:443,tls2.kage.test:443'
cat > "${work}/world.yaml" <<YAML
services:
  tlsworld:
    image: kage-browser-chromium:dev
    entrypoint: [node]
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    cpus: 1
    pids_limit: 128
    sysctls:
      net.ipv4.ip_unprivileged_port_start: "0"
    volumes:
      - /scripts/qa/infra/tls:/qa/infra/tls:ro
    command: [/qa/infra/tls/tlsworld.mjs, --certs, /qa/infra/tls/certs, --https-port, "443", --http-port, "80", --fixture, "fixture:8088"]
    networks:
      default:
        aliases: [tls.kage.test, tls2.kage.test]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:80/__log').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 3s
      timeout: 3s
      retries: 10
  kage:
    depends_on:
      tlsworld:
        condition: service_healthy
    environment:
      KAGE__PERSONAS__SWEEP_INTERVAL: 15s
      KAGE__PERSONAS__WARMUP__SITES: '[{url="https://tls.kage.test/warm/a/{language}"},{url="https://tls2.kage.test/warm/b"}]'
      KAGE__PERSONAS__WARMUP__MIN_VISITS: "2"
      KAGE__PERSONAS__WARMUP__VISITS: '{min=2,max=2}'
      KAGE__PERSONAS__WARMUP__FIRST_VISIT_AFTER: '{min="40s",max="50s"}'
      KAGE__PERSONAS__WARMUP__GAP: '{median="5s",p95="10s"}'
      KAGE__PERSONAS__WARMUP__ACTIVE_HOURS: '{from="00:00",until="23:59"}'
      KAGE__PERSONAS__WARMUP__MAX_WAIT: 30m
  proxy-a:
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-a, --pass, e2e-only-a, --allow, "${allow}"]
  proxy-b:
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-b, --pass, e2e-only-b, --allow, "${allow}"]
  proxy-c:
    command: [/qa/proxy.mjs, --port, "3128", --user, provider-c, --pass, e2e-only-c, --allow, "${allow}"]
YAML
for engine in chromium firefox; do
    cat > "${work}/away-${engine}.yaml" <<YAML
# qa3-083-away-${engine}
services:
  browser-${engine}:
    entrypoint: [node]
    command: [-e, "setInterval(() => {}, 1000)"]
    healthcheck:
      test: [CMD, node, -e, "0"]
      interval: 2s
YAML
done
chmod a+r "${work}"/*.yaml

up QA_PERSONAS=0 KAGE_PERSONAS_WARMUP=true \
    KAGE_E2E_PATIENCE_MIN=2s KAGE_E2E_PATIENCE_MEDIAN=4s KAGE_E2E_PATIENCE_P95=6s KAGE_E2E_PATIENCE_MAX=8s \
    "--overlay=${work}/world.yaml" "--overlay=${work}/away-chromium.yaml" "--overlay=${work}/away-firefox.yaml" || exit 3

# --- the pages ------------------------------------------------------------

words='Some words of an ordinary page, enough to be read by somebody, and a second sentence so that it is not taken for an empty answer.'
for path in /s1 /s2 /s3 /s4 /s5 /s6 /j1 /j2 /j3 /j4 /f1 /f2; do
    page "{\"path\":\"${path}\",\"body\":\"<!doctype html><title>Page ${path}</title><h1>Page ${path}</h1><p>${words}</p>\"}" || exit 3
done
warm="<!doctype html><html lang=\"de\"><title>Warm-up page</title><h1>Ein Artikel</h1><p>${words}</p><p>${words}</p>"
set_tls="$(jq --null-input --arg body "${warm}" '{path: "*", status: 200, body: $body}' | dc exec -T world node -e \
    "let t='';process.stdin.on('data',(c)=>t+=c).on('end',()=>fetch('http://tls.kage.test:80/__set',{method:'POST',body:t}).then((r)=>r.text()).then(console.log,(e)=>{console.error(String(e));process.exit(1)}))")"
[ "${set_tls}" = ok ] || { _bench "the https world refused its page"; exit 3; }

# --- in the background: trust, and a watch on the two probes ---------------

volume="$(docker volume inspect "qa-${WORLD}_personas" --format '{{.Mountpoint}}')" || { _bench "no personas volume"; exit 3; }
trusted="$(mktemp --directory)"
trust_all() {
    local rows engine folder database mark
    while :; do
        rows="$(sql "SELECT engine, profile_dir FROM personas WHERE retired_at IS NULL" 2> /dev/null)"
        while IFS='|' read -r engine folder; do
            [ -n "${folder}" ] || continue
            mark="${trusted}/${folder//\//_}"
            [ -e "${mark}" ] && continue
            database="${volume}/${folder}/user-data"
            if [ "${engine}" = chromium ]; then database="${volume}/${folder}/home/.pki/nssdb"; fi
            sudo mkdir -p "${database}"
            sudo test -f "${database}/cert9.db" || sudo certutil -d "sql:${database}" -N --empty-password < /dev/null
            sudo certutil -d "sql:${database}" -A -t C,, -n qa3-world -i /scripts/qa/infra/tls/certs/ca.pem < /dev/null \
                && sudo chown --recursive 65532:65532 "${volume}/${engine}" \
                && sudo chmod 700 "${database}" && : > "${mark}" && echo "$(date +%T) trusted: ${folder}"
        done <<< "${rows}"
        sleep 1
    done
}
trust_all > "${OUT}/trust.log" 2>&1 &
trust_pid=$!
watch_probes() {
    local health ready
    while :; do
        health="$(curl --silent --output /dev/null --max-time 5 --write-out '%{http_code}' "$(base)/healthz")"
        ready="$(curl --silent --output /dev/null --max-time 8 --write-out '%{http_code}' "$(base)/readyz")"
        echo "$(date +%s) ${health} ${ready}"
        sleep 2
    done
}
watch_probes > "${OUT}/probes.log" 2>&1 &
watch_pid=$!

# --- helpers --------------------------------------------------------------

live() { sql "SELECT count(*) FROM personas WHERE retired_at IS NULL"; }
live_of() { sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND engine = '$1'"; }
warmed() { sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND warmed_at IS NOT NULL AND engine = '$1'"; }
has_live() { [ "$(live)" -ge "$1" ]; }
has_engine() { [ "$(live_of "$1")" -ge 1 ]; }
has_warm() { [ "$(warmed "$1")" -ge 1 ]; }
proxies_healthy() { [ "$(sql "SELECT count(*) FROM proxies WHERE state = 'healthy'")" = 3 ]; }
readyz() { call GET /readyz '' ''; }
is_ready() { readyz; [ "${STATUS}" = 200 ]; }
readiness() { readyz; echo "${STATUS} $(value '"\(.checks.database) \(.checks.persona) \(.checks.sidecar)"')"; }
away_no_more() {
    rm "$(grep --files-with-matches "qa3-083-away-$1" "$(run_dir)"/overlay-*.yaml)" || { _bench "no overlay to remove for $1"; finish; }
    recreate "browser-$1" || { _bench "the $1 sidecar did not come"; exit 3; }
}
pids=()
# ask <name> <path> [more members]: a level-2 fetch, in the background.
ask() {
    ( fetch "${PAGES}$2" 2 "${3:-}"; printf '%s %s\n%s\n' "${STATUS}" "${TOOK}" "${BODY}" > "${work}/$1" ) &
    pids+=("$!")
}
asked_all() { wait "${pids[@]}"; pids=(); }
answer() {
    read -r STATUS TOOK < "${work}/$1"
    BODY="$(tail -n +2 "${work}/$1")"
    note "$1: HTTP ${STATUS} after ${TOOK} s: $(value '"outcome=\(.outcome) reason=\(.reason) retry_at=\(.retry_at) id=\(.request_id // .id)"')"
}
# refused_for_now <number> <name> <path>: the answer of a fetch nobody can serve yet.
refused_for_now() {
    answer "$2"
    equal "$1: fetch $2 is answered no_persona" "${STATUS} $(value '"\(.outcome) \(.reason)"')" "200 provider_error no_persona"
    check "$1: fetch $2 is told when to ask again (retry_at)" '.retry_at != null'
    equal "$1: fetch $2 is answered at once (under 30 s; took ${TOOK} s)" "$(awk -v t="${TOOK}" 'BEGIN { print (t < 30) ? "yes" : "no" }')" yes
    equal "$1: no page was asked of the site for fetch $2" "$(asked "$3")" 0
}
settled() {
    call GET "/v1/jobs/$1"
    case "$(value .state)" in paused | succeeded | partial | failed | cancelled) return 0 ;; esac
    return 1
}
items_of() {
    call GET "/v1/jobs/$1/items"
    note "items: $(value '[.items[] | {seq, state, outcome, error, not_before}] | tojson')"
}
# waiting <number> <name> <id>: the job waits for a persona.
waiting() {
    until_true 30 "job $2 is paused or over" settled "$3"
    note "job $2 ($3): $(value '{state, paused, items, error} | tojson')"
    equal "$1: job $2 waits with no_persona" "$(value '"\(.state) \(.paused.reason // "-")"')" "paused no_persona"
    check "$1: job $2 says when it looks again" '.paused.until != null'
    equal "$1: no item of job $2 has failed" "$(value .items.failed)" 0
    items_of "$3"
}
start_job() { # <name> <path 1> <path 2> [persona members]
    job "{\"type\":\"batch\",\"urls\":[\"${PAGES}$2\",\"${OTHER}$3\"],\"defaults\":{\"level\":2${4:+,$4}}}"
    note "job $1: HTTP ${STATUS}, id ${JOB:-none}"
    if [ -z "${JOB}" ]; then fail "4: job $1 is accepted" "HTTP ${STATUS} ${BODY}"; JOB=00000000-0000-0000-0000-000000000000; fi
}
# done_well <number> <name> <id> <path 1> <path 2>
done_well() {
    job_end "$3" 200
    note "job $2: $(value '{state, paused, items, error} | tojson')"
    equal "$1: job $2 ends with both items read, none sent again" "$(value '"\(.state) \(.items.succeeded)/\(.items.total)"')" "succeeded 2/2"
    items_of "$3"
    equal "$1: each page of job $2 was asked once" "$(asked "$4") $(asked "$5")" "1 1"
}
FIREFOX_ONLY='"persona":{"engines":["firefox"]}'

# --- A: three proxies, no persona, no sidecar -----------------------------

must until_true 90 "the three proxies are healthy" proxies_healthy
must equal "0: there is no persona yet" "$(live)" 0
equal "2: /readyz with no persona and no sidecar (status, database, persona, sidecar)" "$(readiness)" "503 true false false"
ask A1 /s1
start_job A /j1 /j2
JOB_A="${JOB}"
waiting 4 A "${JOB_A}"
asked_all
refused_for_now 3 A1 /s1
equal "4: the site was not asked for job A's pages" "$(asked /j1) $(asked /j2)" "0 0"
equal "0: still no persona after the requests of this phase" "$(live)" 0

# --- B: Chromium comes, Firefox is still away ------------------------------

away_no_more chromium
chromium_at="${SECONDS}"
until_true 150 "a chromium persona exists" has_engine chromium
equal "5: the sidecar that is up is enough for a persona of its engine" "$(has_engine chromium && echo yes)" yes
if ! has_engine chromium; then finish; fi
note "persona list: $(cli persona list)"
equal "7: persona list says warming up for each live persona" "$(cli persona list | grep --count 'warming up')" "$(live)"
equal "7: /readyz while the persona warms up (status, database, persona, sidecar)" "$(readiness)" "503 true false true"
ask B1 /s2
ask B2 /s3 "${FIREFOX_ONLY}"
start_job B /j3 /j4
JOB_B="${JOB}"
start_job F /f1 /f2 "${FIREFOX_ONLY}"
JOB_F="${JOB}"
waiting 11 F "${JOB_F}"
call GET "/v1/jobs/${JOB_B}"
note "job B at once: $(value '{state, paused, items} | tojson')"
if [ "$(warmed chromium)" = 0 ]; then waiting 4 B "${JOB_B}"; else not_met "4: job B waits (the persona was warmed already)"; fi
asked_all
answer B1
if [ "$(value .reason)" = no_persona ] || [ "$(warmed chromium)" = 0 ]; then
    refused_for_now 7 B1 /s2
else
    not_met "7: a fetch while the persona warms up (it was warmed $((SECONDS - chromium_at)) s after the sidecar came)"
fi
refused_for_now 11 B2 /s3

# --- warm-up makes it ready, Firefox still away ----------------------------

until_true 240 "/readyz answers 200" is_ready
note "/readyz: HTTP ${STATUS} ${BODY}"
ask B3 /s4
asked_all
answer B3
equal "9: a fetch right after the first 200 of /readyz gets the page" "${STATUS} $(value .outcome)" "200 ok"
equal "8: /readyz is 200 with firefox still away (status, database, persona, sidecar)" "$(readiness)" "200 true true true"
equal "8: the chromium persona is warmed" "$(warmed chromium)" 1
equal "8: it made two warm-up visits" "$(sql "SELECT warmup_visits FROM personas WHERE engine = 'chromium' AND retired_at IS NULL")" 2
note "warm-up visits (persona|site|outcome|status): $(sql "SELECT subject_id, details->>'domain', details->>'outcome', details->>'status' FROM health_events WHERE kind = 'persona_warmup_visit' ORDER BY at")"
exit_host="$(sql "SELECT x.host FROM personas p JOIN proxies x ON x.id = p.proxy_id WHERE p.engine = 'chromium' AND p.retired_at IS NULL")"
exit_ip="$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "${exit_host}")")"
visits="$(get http://tls.kage.test:80/__log | jq --compact-output '[.[] | select(.url | startswith("/warm/")) | {url, from, at}]')"
note "the https world saw: ${visits}; the persona's proxy is ${exit_host} at ${exit_ip}"
if [ "$(jq length <<< "${visits}")" = 0 ]; then
    not_met "8: the visits came through the persona's proxy (none reached the site: $(get http://tls.kage.test:80/__handshakes | head -c 600))"
else
    equal "8: the visits came through the persona's own proxy" "$(jq --arg ips "${exit_ip}" '[.[] | select(.from as $f | ($ips | split(" ") | map(. == $f or "::ffff:" + . == $f) | any))] | length >= 2' <<< "${visits}")" true
fi
ask B4 /s5 "${FIREFOX_ONLY}"
asked_all
refused_for_now 11 B4 /s5

done_well 10 A "${JOB_A}" /j1 /j2
done_well 10 B "${JOB_B}" /j3 /j4
call GET "/v1/jobs/${JOB_F}"
note "job F with firefox still away: $(value '{state, paused, items, error} | tojson')"
equal "11: job F still waits, no item failed" "$(value '"\(.state) \(.items.failed)"')" "paused 0"
note "live personas with firefox still away (which engine a proxy waits for is not said by the texts): $(live)"
note "failed generations in the log: $(klog | grep --count 'cannot generate a persona')"
note "events of generation: $(sql "SELECT kind, count(*) FROM health_events WHERE subject_kind IN ('persona', 'proxy') GROUP BY kind ORDER BY kind")"

# --- C: Firefox comes -----------------------------------------------------

away_no_more firefox
firefox_at="${SECONDS}"
until_true 150 "three personas" has_live 3
note "the third persona after $((SECONDS - firefox_at)) s"
equal "6: live personas, proxies covered, personas retired" "$(sql "SELECT count(*) FILTER (WHERE retired_at IS NULL), count(DISTINCT proxy_id) FILTER (WHERE retired_at IS NULL), count(*) FILTER (WHERE retired_at IS NOT NULL) FROM personas")" "3|3|0"
until_true 240 "a firefox persona is warmed" has_warm firefox
ask C1 /s6 "${FIREFOX_ONLY}"
asked_all
answer C1
equal "11: the firefox-only fetch is served once its persona is warmed" "${STATUS} $(value .outcome)" "200 ok"
done_well 11 F "${JOB_F}" /f1 /f2
all_warm() { [ "$(sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND warmed_at IS NOT NULL")" = 3 ]; }
until_true 240 "all three personas are warmed" all_warm
note "persona list: $(cli persona list)"
equal "6: still three personas, one a proxy, none retired" "$(sql "SELECT count(*), count(DISTINCT proxy_id), count(*) FILTER (WHERE retired_at IS NOT NULL) FROM personas")" "3|3|0"
note "warm-up visits (persona|site|outcome): $(sql "SELECT subject_id, details->>'domain', details->>'outcome' FROM health_events WHERE kind = 'persona_warmup_visit' ORDER BY at")"

# --- over the whole run ---------------------------------------------------

kill "${trust_pid}" "${watch_pid}" 2> /dev/null
note "the probes, where they changed (time, /healthz, /readyz): $(awk '{ k = $2 " " $3 } k != last { print; last = k }' "${OUT}/probes.log")"
equal "1: /healthz never answered other than 200" "$(awk '$2 != 200' "${OUT}/probes.log" | wc -l)" 0
first_ready="$(awk '$3 == 200 { print $1; exit }' "${OUT}/probes.log")"
first_warm="$(sql "SELECT floor(extract(epoch FROM min(warmed_at)))::bigint FROM personas")"
note "first 200 of /readyz at ${first_ready:-never}, first persona warmed at ${first_warm:-never}"
equal "2: /readyz never said 200 before a persona was warmed" "$([ -n "${first_ready}" ] && [ -n "${first_warm}" ] && [ "${first_ready}" -ge "$((first_warm - 1))" ] && echo yes)" yes
finish
