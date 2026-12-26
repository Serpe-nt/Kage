#!/usr/bin/env bash
# try: what the alerts are for is caused (a paused site, a sidecar gone, dead proxies, a refused policy, Kage gone); each shows, and ends
# limit: 60m
# needs: image:otel/opentelemetry-collector:0.162.0@sha256:310a800ad69ee430e7c541796852a242c9c7db97aaad4daa5ccf843c525fbdb2 image:jaegertracing/jaeger:2.20.0@sha256:46a886260e04002d8f45e213fc39063fa11a50446048fdaa64786fc0840cb9f8 image:prom/prometheus:v3.13.4-distroless@sha256:f11bbfb615cf24aa9ef28d2cb527ef81e3bcaa1a0ff13c0ec5b11edd9b351bdc image:grafana/grafana:13.2.4@sha256:dbbc38ea21103cefb50396340cd88afec779c7e070b0a7bf5a75b4ce46651d3f
#
# The documents: docs/runbooks/observability.md ("Alerts"), block-report.md, personas.md and
# proxies.md ("Alerts"), spec 7.3, 8.3 and 17. "Ends" means: a rule of Prometheus is inactive
# again; an alert of the store is not raised again and what it stands for is back.
#
# The world: five proxies (tests/qa/infra/pool/five-proxies.yaml, the outage guard needs four or
# more; the sites are pool1.test ... there) and the shipped deploy/compose.observability.yaml.
# Differences from an operator's stack, each because a try has an hour:
#   - webhooks.max_retries 1, so that a delivery fails for good at once;
#   - breaker_threshold 2 and breaker_pause 4m on the site that is blocked;
#   - the bandwidth of the month is written into bandwidth_usage (210 of 250 GB), not fetched;
#   - probes every minute (the end-to-end world's).
# Not here: tests/e2e/observability.sh shows the rules loaded, KageWebhookFailing firing and
# KagePoolUnavailable pending through backoff expiries; qa3 operator 062 shows the refused policy
# files in depth.
set -uo pipefail
source "${QA3}/lib.sh"

scratch="$(mktemp --directory)"
tidy() {
    svc unpause browser-chromium > /dev/null 2>&1
    heal kage postgres > /dev/null 2>&1
    rm -rf "${scratch}"
}
trap tidy EXIT

# --- helpers ---------------------------------------------------------------

DEADLINE=3420 # seconds of this script: no wait goes beyond, so that it ends with its lines
# t <no> <what> <must> <got> <yes|...>
t() {
    local line
    line="$1 $2 | must: $3 | got: $(tr '\n' ' ' <<< "$4" | head -c 700)"
    if [ "$5" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
yes_if() { "$@" > /dev/null 2>&1 && echo yes; }
# wait_for <seconds> <command ...>: 0 as soon as it succeeds, 1 at the limit. Leaves WAITED.
wait_for() {
    local begun="${SECONDS}" end=$((SECONDS + $1))
    shift
    if [ "${end}" -gt "${DEADLINE}" ]; then end="${DEADLINE}"; fi
    while ! "$@" > /dev/null 2>&1; do
        if [ "${SECONDS}" -ge "${end}" ]; then WAITED=$((SECONDS - begun)); return 1; fi
        sleep 3
    done
    WAITED=$((SECONDS - begun))
}

prom() { get "http://prometheus:9090/api/v1/$1" 2> /dev/null; }
q() { prom "query?query=$(jq --raw-output --null-input --arg q "$1" '$q | @uri')"; }
# first value of a query, empty when there is none
qv() { q "$1" | jq --raw-output '.data.result[0].value[1] // empty' 2> /dev/null; }
alerts_now() { prom alerts | jq --compact-output '[.data.alerts[] | [.labels.alertname, .labels.domain // "-", .state]]' 2> /dev/null; }
# state_of <alert>: firing | pending | inactive | unknown (Prometheus did not answer)
state_of() {
    local state
    state="$(prom alerts | jq --raw-output --arg n "$1" 'if .status == "success" then
        ([.data.alerts[] | select(.labels.alertname == $n) | .state] | if index("firing") then "firing" elif index("pending") then "pending" else "inactive" end)
        else "unknown" end' 2> /dev/null)"
    echo "${state:-unknown}"
}
is_state() { [ "$(state_of "$1")" = "$2" ]; }
not_inactive() { case "$(state_of "$1")" in pending | firing) return 0 ;; esac; return 1; }
since_of() { prom alerts | jq --raw-output --arg n "$1" '[.data.alerts[] | select(.labels.alertname == $n) | .activeAt] | sort | first // empty' 2> /dev/null; }
# never <alert> <range>: it was neither pending nor firing in that time
never() { q "count_over_time(ALERTS{alertname=\"$1\"}[$2])" | jq --exit-status '.status == "success" and (.data.result | length) == 0'; }
# fired_at <alert> <first|last>: when it was seen firing in the last hour, as an epoch, empty when never
fired_at() {
    local f=max_over_time
    if [ "$2" = first ]; then f=min_over_time; fi
    qv "${f}(timestamp(ALERTS{alertname=\"$1\",alertstate=\"firing\"})[1h:15s])" | cut -d . -f 1
}

ev() { sql "SELECT count(*) FROM health_events WHERE kind = '$1'" 2> /dev/null; }
ev_min() { [ "$(ev "$1")" -ge "$2" ]; }
ev_last() { sql "SELECT severity || ' ' || details::text FROM health_events WHERE kind = '$1' ORDER BY at DESC, id DESC LIMIT 1"; }

GRAFANA=http://127.0.0.1:3000
# grafana_state <alert>: the state of the rule as Grafana shows it
grafana_state() {
    local path answer
    for path in /api/prometheus/prometheus/api/v1/rules /api/datasources/proxy/uid/prometheus/api/v1/rules; do
        answer="$(curl --silent --max-time 20 --user "admin:${password}" "${GRAFANA}${path}" |
            jq --raw-output --arg n "$1" '[.data.groups[].rules[] | select(.name == $n) | .state] | first // empty' 2> /dev/null)"
        if [ -n "${answer}" ]; then echo "${answer}"; return 0; fi
    done
}
readyz() { call GET /readyz '' ''; echo "HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"; }
ready_personas() { cli persona list --json 2> /dev/null | jq '[.personas[] | select(.ready)] | length'; }

# --- 0. the world and its rules -------------------------------------------

up KAGE__WEBHOOKS__MAX_RETRIES=1 QA_PERSONAS=5 COMPOSE_PROFILES=observability \
    --overlay=/scripts/qa/infra/pool/five-proxies.yaml "--overlay=${QA_REPO}/deploy/compose.observability.yaml" || exit 3
password="$(sed --quiet 's/^KAGE_GRAFANA_ADMIN_PASSWORD=//p' "${QA_REPO}/deploy/.env")"

kage_up() { [ "$(qv 'up{job="kage"}')" = 1 ] && [ -n "$(qv 'sum(kage_webhook_deliveries_total)')" ]; }
wait_for 180 kage_up
t 0.1 "Prometheus scrapes Kage" "up{job=kage} 1" "$(qv 'up{job="kage"}') after ${WAITED} s" "$(yes_if kage_up)"
wanted="KageBandwidthBudget KageBlockRateAboveThreshold KageBreakerOpen KageDown KagePersonaRetired KagePoolUnavailable KageServerLockUnconfirmed KageWebhookFailing"
loaded="$(prom rules | jq --raw-output '[.data.groups[].rules[].name] | sort | join(" ")' 2> /dev/null)"
t 0.2 "the eight rules of the runbook's table are loaded" "${wanted}" "${loaded}" "$(yes_if [ "${loaded}" = "${wanted}" ])"
[ "${loaded}" = "${wanted}" ] || { note "the rest needs Prometheus and its rules"; finish; }
in_grafana="$(grafana_state KageDown)"
t 0.3 "and Grafana shows them" "a state for KageDown" "${in_grafana:-nothing}" "$(yes_if [ -n "${in_grafana}" ])"
sleep 45
quiet="$(alerts_now)"
t 0.4 "on a healthy stack no alert is pending or firing" "[]" "${quiet}" "$(yes_if [ "${quiet}" = '[]' ])"

# --- 1. a paused site ------------------------------------------------------

page '{"path":"/wall","status":403,"body":"<h1>Forbidden</h1><p>Not for you.</p>"}' || exit 3
add_rules <<'Y' > /dev/null
  pool1.test: { breaker_threshold: 2, breaker_pause: 4m, retries: 0 }
  pool2.test: { breaker_threshold: 1, retries: 0 }
Y

fetch http://pool2.test:8091/wall 0 '"max_retries":0'
level0="$(value .outcome)"
blocks=0 paused=''
for _ in 1 2 3 4 5; do
    fetch http://pool1.test:8091/wall 2 '"max_retries":0'
    if grep --quiet domain_paused <<< "${BODY}"; then paused="${BODY}"; break; fi
    if [ "$(value .outcome)" = forbidden ]; then blocks=$((blocks + 1)); else note "attempt on pool1.test: HTTP ${STATUS} $(head -c 300 <<< "${BODY}")"; fi
done
retry_at="$(jq --raw-output '[.. | objects | .retry_at? // empty] | first // empty' <<< "${paused}" 2> /dev/null)"
t 1.1 "as many blocks as breaker_threshold pause the domain, with retry_at" "2 forbidden, then domain_paused with retry_at" \
    "${blocks} forbidden, then HTTP ${STATUS} $(head -c 300 <<< "${BODY}")" "$(yes_if eval '[ "${blocks}" = 2 ] && [ -n "${retry_at}" ]')"

wait_for 120 is_state KageBlockRateAboveThreshold firing
domains="$(prom alerts | jq --raw-output '[.data.alerts[] | select(.labels.alertname == "KageBlockRateAboveThreshold") | .labels.domain] | sort | join(" ")')"
t 1.2 "KageBlockRateAboveThreshold fires for that domain, the first block counting" "firing, pool1.test" \
    "$(state_of KageBlockRateAboveThreshold) '${domains}' after ${WAITED} s" "$(yes_if [ "${domains}" = pool1.test ])"
wait_for 180 is_state KageBreakerOpen firing
open_domains="$(prom alerts | jq --raw-output '[.data.alerts[] | select(.labels.alertname == "KageBreakerOpen") | .labels.domain] | join(" ")')"
t 1.3 "KageBreakerOpen fires after its minute" "firing, pool1.test" "$(state_of KageBreakerOpen) '${open_domains}' after ${WAITED} s more" \
    "$(yes_if eval 'is_state KageBreakerOpen firing && [ "${open_domains}" = pool1.test ]')"
t 1.4 "a block at level 0 raises neither alert (pool2.test, threshold 1)" "outcome forbidden at level 0, no alert names pool2.test" \
    "outcome ${level0}; $(alerts_now)" "$(yes_if eval '[ "${level0}" = forbidden ] && ! grep -q pool2 <<< "$(alerts_now)"')"

# --- 2. a webhook that fails for good, a month's bandwidth -----------------

job "{\"type\":\"batch\",\"urls\":[\"${SITE}/landing\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"qa3-a-secret-the-receiver-refuses\"}}"
[ -z "${JOB}" ] || job_end "${JOB}" 120
wait_for 150 is_state KageWebhookFailing firing
t 2.1 "KageWebhookFailing fires on the first delivery that failed for good" "firing" "$(state_of KageWebhookFailing) after ${WAITED} s" \
    "$(yes_if is_state KageWebhookFailing firing)"

sql "INSERT INTO bandwidth_usage (hour, domain, bytes_down) VALUES (date_trunc('hour', now(), 'UTC'), 'qa3.test', 210000000000)" > /dev/null

# --- 3. a refused policy ---------------------------------------------------

domains_file="$(policies)/domains.yaml"
cp "${domains_file}" "${scratch}/domains.good"
break_it() { printf 'qa3_no_such_key: true\n' >> "${domains_file}"; }
mend_it() { cat "${scratch}/domains.good" > "${domains_file}"; call POST /v1/admin/policies/reload '' "$(admin)"; }
before="$(ev policy_reload_failed)"
break_it
call POST /v1/admin/policies/reload '' "$(admin)"
t 3.1 "a policy file with an unknown key is refused" "HTTP 422" "HTTP ${STATUS} $(head -c 300 <<< "${BODY}")" "$(yes_if [ "${STATUS}" = 422 ])"
wait_for 40 ev_min policy_reload_failed $((before + 1))
said="$(ev_last policy_reload_failed)"
t 3.2 "it raises policy_reload_failed, stored and logged" "an event, critical, and a line of Kage with the kind" \
    "$(($(ev policy_reload_failed) - before)) events, ${said:0:250}; $(klog kage | grep -c policy_reload_failed) lines" \
    "$(yes_if eval 'ev_min policy_reload_failed $((before + 1)) && [[ "${said}" == critical* ]] && [ "$(klog kage | grep -c policy_reload_failed)" -ge 1 ]')"
note "Prometheus during the refusal: $(alerts_now)"
mend_it
mended="${STATUS}"
sleep 15
standing="$(ev policy_reload_failed)"
sleep 20
t 3.3 "with the file right again it is taken and nothing more is raised" "HTTP 200, no further event" \
    "HTTP ${mended}, $(($(ev policy_reload_failed) - standing)) further events in 20 s" \
    "$(yes_if eval '[ "${mended}" = 200 ] && [ "$(ev policy_reload_failed)" = "${standing}" ]')"
break_it
wait_for 40 ev_min policy_reload_failed $((standing + 1))
t 3.4 "a later bad file raises it again" "one event more at least" "$(($(ev policy_reload_failed) - standing)) more" \
    "$(yes_if ev_min policy_reload_failed $((standing + 1)))"
mend_it

# --- 4. a sidecar gone -----------------------------------------------------

events_before="$(sql 'SELECT count(*) FROM health_events')"
svc pause browser-chromium > /dev/null 2>&1
sleep 90
lowest="$(qv 'min_over_time(up{job="kage"}[2m])')"
t 4.1 "a sidecar that hangs does not make Kage unscrapable: no KageDown" "up 1 throughout, KageDown never pending" \
    "lowest up ${lowest}; longest scrape $(qv 'max_over_time(scrape_duration_seconds{job="kage"}[2m])') s; $(alerts_now)" \
    "$(yes_if eval '[ "${lowest}" = 1 ] && never KageDown 3m')"
note "90 s with the Chromium sidecar hung: alerts $(alerts_now); health events since: $(($(sql 'SELECT count(*) FROM health_events') - events_before)) ($(sql 'SELECT string_agg(DISTINCT kind, $$,$$) FROM health_events WHERE at > now() - interval $$100 seconds$$')); $(readyz)"
svc unpause browser-chromium > /dev/null 2>&1

# Both, so that the replacement's engine cannot be the one that is there.
svc stop browser-chromium browser-firefox > /dev/null 2>&1
listed="$(cli persona list --json 2> /dev/null)"
victim="$(jq --raw-output '.personas[0].id' <<< "${listed}")"
victim_proxy="$(jq --raw-output '.personas[0].proxy_id' <<< "${listed}")"
failed_before="$(ev persona_generation_failed)"
made_before="$(ev persona_generated)"
cli persona retire "${victim}" > "${scratch}/retire" 2>&1
code=$?
t 4.2 "a persona is retired while the sidecars are gone" "exit 0" "exit ${code} $(tail -n 3 "${scratch}/retire")" "$(yes_if [ "${code}" = 0 ])"
wait_for 90 is_state KagePersonaRetired firing
t 4.3 "KagePersonaRetired fires" "firing" "$(state_of KagePersonaRetired) after ${WAITED} s" "$(yes_if is_state KagePersonaRetired firing)"
wait_for 300 ev_min persona_generation_failed $((failed_before + 1))
said="$(ev_last persona_generation_failed)"
t 4.4 "the proxy without a persona raises persona_generation_failed on the third failure" "critical, failures 3" \
    "after ${WAITED} s more: ${said:0:400}" "$(yes_if eval '[[ "${said}" == critical* ]] && grep -Eq "\"failures\": ?3[^0-9]" <<< "${said}"')"
sleep 130
t 4.5 "once per episode, over two more sweeps" "1 event" "$(($(ev persona_generation_failed) - failed_before)) events" \
    "$(yes_if [ "$(ev persona_generation_failed)" = $((failed_before + 1)) ])"
note "with no sidecar: $(readyz); alerts $(alerts_now)"
t 4.6 "Kage is scraped all along: no KageDown" "never pending" "$(state_of KageDown)" "$(yes_if never KageDown 10m)"
svc start browser-chromium browser-firefox > /dev/null 2>&1
replaced() { [ "$(cli persona list --json | jq --arg p "${victim_proxy}" '[.personas[] | select(.proxy_id == $p and .ready)] | length')" = 1 ]; }
wait_for 240 replaced
t 4.7 "with the sidecars back the persona is made and nothing more is raised" "a ready persona on that proxy, persona_generated, 1 failure event" \
    "ready: $(yes_if replaced || echo no) after ${WAITED} s; $(($(ev persona_generated) - made_before)) generated; $(($(ev persona_generation_failed) - failed_before)) failure events" \
    "$(yes_if eval 'replaced && ev_min persona_generated $((made_before + 1)) && [ "$(ev persona_generation_failed)" = $((failed_before + 1)) ]')"

# --- 1 and 2, their ends ---------------------------------------------------

retry_epoch="$(date --date "${retry_at:-now}" +%s)"
left=$((retry_epoch + 45 - $(date +%s)))
if [ "${left}" -gt 0 ]; then sleep "${left}"; fi
wait_for 60 is_state KageBreakerOpen inactive
last="$(fired_at KageBreakerOpen last)"
gauge="$(qv 'kage_breaker_open{domain="pool1.test"}')"
t 1.5 "KageBreakerOpen ends when the pause ends, with no request after it" "inactive, last firing within 60 s of retry_at, gauge 0" \
    "$(state_of KageBreakerOpen), last firing $((${last:-0} - retry_epoch)) s from retry_at, gauge ${gauge:-none}" \
    "$(yes_if eval 'is_state KageBreakerOpen inactive && [ -n "${last}" ] && [ $((last - retry_epoch)) -le 60 ] && [ $((retry_epoch - last)) -le 60 ] && [ "${gauge}" = 0 ]')"

wait_for 480 is_state KageBandwidthBudget firing
t 2.2 "KageBandwidthBudget fires at 84 % of the cap, and the store has bandwidth_budget_warning once" "firing, 1 event" \
    "$(state_of KageBandwidthBudget), ratio $(qv kage_bandwidth_budget_ratio), $(ev bandwidth_budget_warning) events" \
    "$(yes_if eval 'is_state KageBandwidthBudget firing && [ "$(ev bandwidth_budget_warning)" = 1 ]')"
setting KAGE__BANDWIDTH__MONTHLY_CAP_GB=1000
recreate kage > /dev/null 2>&1
ready 240 5
wait_for 150 is_state KageBandwidthBudget inactive
t 2.3 "it ends with a larger cap" "inactive" "$(state_of KageBandwidthBudget), ratio $(qv kage_bandwidth_budget_ratio) after ${WAITED} s" \
    "$(yes_if is_state KageBandwidthBudget inactive)"
sleep 30
t 2.4 "a restart of Kage does not end the alerts of the last 30 minutes" "KageWebhookFailing and KagePersonaRetired firing" \
    "$(state_of KageWebhookFailing) $(state_of KagePersonaRetired)" \
    "$(yes_if eval 'is_state KageWebhookFailing firing && is_state KagePersonaRetired firing')"
note "KageBlockRateAboveThreshold after that restart: $(state_of KageBlockRateAboveThreshold) (the counters begin at zero)"
skip "1.6 KageBlockRateAboveThreshold ending by itself: the blocks have to be an hour old, the try has an hour (deploy/prometheus/alerts.test.yml has the rule)"

# --- 5. dead proxies -------------------------------------------------------

events_before="$(sql 'SELECT count(*) FROM health_events')"
svc pause proxy-a proxy-b > /dev/null 2>&1
wait_for 480 ev_min pool_capacity_low 1
said="$(ev_last pool_capacity_low)"
t 5.1 "two of five proxies dead raise pool_capacity_low, and neither outage alert" "warning, no pool_outage_suspected, KagePoolUnavailable inactive" \
    "after ${WAITED} s: ${said:0:200}; outage events $(ev pool_outage_suspected); $(state_of KagePoolUnavailable)" \
    "$(yes_if eval '[[ "${said}" == warning* ]] && [ "$(ev pool_outage_suspected)" = 0 ] && is_state KagePoolUnavailable inactive')"
# Two stay dead while their backoffs (1 m, then 2 m) run out: one episode still.
raised="$(ev pool_capacity_low)"
sleep 200
now_raised="$(ev pool_capacity_low)"
expired="$(klog kage | grep -c '"cause":"backoff_expired"')"
t 5.2 "the two still dead, their backoffs run out and they go back: pool_capacity_low is not raised again" "1 event (raised once per episode, not once per check)" \
    "${raised} at first, ${now_raised} after 200 s more, ${expired} backoff_expired lines" "$(yes_if [ "${now_raised}" = 1 ])"
capacity="$(ev pool_capacity_low)"
svc pause proxy-c proxy-d proxy-e > /dev/null 2>&1
wait_for 180 ev_min pool_outage_suspected 1
said="$(ev_last pool_outage_suspected)"
t 5.3 "all dead raise pool_outage_suspected" "critical" "after ${WAITED} s: ${said:0:200}" "$(yes_if eval '[[ "${said}" == critical* ]]')"
wait_for 240 not_inactive KagePoolUnavailable
active="$(since_of KagePoolUnavailable)"
t 5.4 "KagePoolUnavailable is pending" "pending" "$(state_of KagePoolUnavailable) since ${active:-never} after ${WAITED} s" \
    "$(yes_if not_inactive KagePoolUnavailable)"
wait_for 780 is_state KagePoolUnavailable firing
t 5.5 "and fires after ten minutes, held through every backoff expiry" "firing, active since the same moment" \
    "$(state_of KagePoolUnavailable) since $(since_of KagePoolUnavailable) (was ${active})" \
    "$(yes_if eval 'is_state KagePoolUnavailable firing && [ "$(since_of KagePoolUnavailable)" = "${active}" ]')"
shown="$(grafana_state KagePoolUnavailable)"
t 5.6 "Grafana shows it firing" "firing" "${shown:-nothing}" "$(yes_if [ "${shown}" = firing ])"
t 5.7 "pool_outage_suspected was raised once, however many probes failed since" "1 event" \
    "$(ev pool_outage_suspected)" "$(yes_if eval '[ "$(ev pool_outage_suspected)" = 1 ]')"
klog kage | grep -E 'pool_capacity_low|pool_outage_suspected' > "${scratch}/lines" || true
named="$(grep -v '"level":"DEBUG"' "${scratch}/lines" | grep -cE 'proxy-[a-e]|e2e-only')"
t 5.8 "both are logged, naming no proxy's address" "lines, none with a host" "$(wc -l < "${scratch}/lines") lines, ${named} with a host" \
    "$(yes_if eval '[ -s "${scratch}/lines" ] && [ "${named}" = 0 ]')"
note "with every proxy dead: $(readyz); alerts $(alerts_now); kinds since: $(sql 'SELECT string_agg(DISTINCT kind, $$,$$) FROM health_events WHERE at > now() - interval $$20 minutes$$')"

svc unpause proxy-a proxy-b proxy-c proxy-d proxy-e > /dev/null 2>&1
wait_for 480 is_state KagePoolUnavailable inactive
t 5.9 "it ends when the proxies are back" "inactive" "$(state_of KagePoolUnavailable) after ${WAITED} s" \
    "$(yes_if is_state KagePoolUnavailable inactive)"
healthy_proxies() { cli proxy list --json | jq '[.proxies[] | select(.state == "healthy")] | length'; }
whole() { [ "$(healthy_proxies)" = 5 ] && [ "$(ready_personas)" -ge 5 ]; }
wait_for 420 whole
sleep 20
t 5.10 "the pool is whole, the outage is noted as cleared, nothing was raised again" "5 healthy, 5 ready, pool_outage_cleared 1, outage 1, capacity no more than before the outage (${capacity})" \
    "$(healthy_proxies) healthy, $(ready_personas) ready, cleared $(ev pool_outage_cleared), capacity $(ev pool_capacity_low), outage $(ev pool_outage_suspected)" \
    "$(yes_if eval 'whole && [ "$(ev pool_outage_cleared)" = 1 ] && [ "$(ev pool_capacity_low)" = "${capacity}" ] && [ "$(ev pool_outage_suspected)" = 1 ]')"

# --- 6. Kage gone, Kage cut off from its database --------------------------

stopped="$(date +%s)"
svc stop kage > /dev/null 2>&1
wait_for 300 is_state KageDown firing
took=$(($(date +%s) - stopped))
t 6.1 "KageDown fires when Kage is not scraped for 2 minutes" "firing after about 2 to 3 minutes" "$(state_of KageDown) after ${took} s" \
    "$(yes_if eval 'is_state KageDown firing && [ "${took}" -ge 115 ] && [ "${took}" -le 240 ]')"
svc start kage > /dev/null 2>&1
ready 240 5
wait_for 120 is_state KageDown inactive
t 6.2 "and ends when it is scraped again" "inactive" "$(state_of KageDown)" "$(yes_if is_state KageDown inactive)"

restarted_before="$(restarts kage)"
cut_off kage postgres > /dev/null 2>&1
sleep 75
heal kage postgres > /dev/null 2>&1
ready 240 5
seen="$(q 'count_over_time(ALERTS{alertname="KageServerLockUnconfirmed",alertstate="firing"}[5m])' | jq --raw-output '.data.result[0].value[1] // empty')"
t 6.3 "Kage cut off from its database: KageServerLockUnconfirmed fires before the server stops itself" "fired, and Kage was started again" \
    "firing samples: ${seen:-none}; restarts ${restarted_before} -> $(restarts kage)" \
    "$(yes_if eval '[ -n "${seen}" ] && [ "$(restarts kage)" -gt "${restarted_before}" ]')"
wait_for 150 is_state KageServerLockUnconfirmed inactive
t 6.4 "and ends" "inactive" "$(state_of KageServerLockUnconfirmed)" "$(yes_if is_state KageServerLockUnconfirmed inactive)"

# --- 7. the ends of the alerts that hold for 30 minutes --------------------

lasted() {
    local first last
    first="$(fired_at "$1" first)"
    last="$(fired_at "$1" last)"
    echo $((${last:-0} - ${first:-0}))
}
wait_for 1900 is_state KagePersonaRetired inactive
span="$(lasted KagePersonaRetired)"
t 7.1 "KagePersonaRetired ends 30 minutes after the retirement" "inactive, after firing about 30 minutes" \
    "$(state_of KagePersonaRetired), fired for ${span} s; retired personas now $(cli persona list --all --json | jq '[.personas[] | select(.state == "retired")] | length')" \
    "$(yes_if eval 'is_state KagePersonaRetired inactive && [ "${span}" -ge 1680 ] && [ "${span}" -le 1980 ]')"
wait_for 900 is_state KageWebhookFailing inactive
span="$(lasted KageWebhookFailing)"
t 7.2 "KageWebhookFailing ends 30 minutes after the failure" "inactive, after firing about 30 minutes" \
    "$(state_of KageWebhookFailing), fired for ${span} s" \
    "$(yes_if eval 'is_state KageWebhookFailing inactive && [ "${span}" -ge 1680 ] && [ "${span}" -le 1980 ]')"
none() { [ "$(alerts_now)" = '[]' ]; }
wait_for 150 none
t 7.3 "after all of it, with everything back, nothing is pending or firing" "[]" "$(alerts_now)" "$(yes_if none)"

skip "8.1 an Alertmanager that sends them: the operator's own, the runbook ships none"
skip "8.2 the runbook's own up line with --profile observability: the bench starts the shipped overlay in its world (qa3 operator 051 types it)"
skip "8.3 the alerts of the provider, of reputation and of the geo lookup: outside services, not in this world"
finish
