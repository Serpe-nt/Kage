#!/usr/bin/env bash
# try: the observability profile on a running stack: every metric the documents name, every panel's query, traces, alerts
# limit: 35m
# needs: image:otel/opentelemetry-collector:0.162.0@sha256:310a800ad69ee430e7c541796852a242c9c7db97aaad4daa5ccf843c525fbdb2 image:jaegertracing/jaeger:2.20.0@sha256:46a886260e04002d8f45e213fc39063fa11a50446048fdaa64786fc0840cb9f8 image:prom/prometheus:v3.13.4-distroless@sha256:f11bbfb615cf24aa9ef28d2cb527ef81e3bcaa1a0ff13c0ec5b11edd9b351bdc image:grafana/grafana:13.2.4@sha256:dbbc38ea21103cefb50396340cd88afec779c7e070b0a7bf5a75b4ce46651d3f
#
# The stack is the bench's world (three proxies, three personas, both engines).
# On it, running, the block of first-start.md 5 is typed, taken out of the
# document; after traffic, everything the documents name is looked for; last,
# the block of observability.md "Logs" is typed, taken out of the document,
# while the profile runs.
#
# Where this differs from the documents, and why:
#  - `docker compose --file deploy/compose.yaml` is the world's `dc`: the same
#    file plus the closed world's (what first-start.md says of files beside the
#    shipped ones: every command names them), project `qa-w`.
#  - the first `up` gets `--wait-timeout`.
#  - the policies have the QA world's pace, and page-a.test a breaker
#    threshold of 2, so that three personas can reach it.
#  - names of metrics, labels, dashboards and alerts are read out of spec 20
#    and observability.md by the script; panels are read out of Grafana.
#
# Left to the tests that show it already (tests/e2e/observability.sh): Grafana
# alone published and on loopback, targets up, counters at zero from the start,
# KageWebhookFailing and KagePoolUnavailable, the redaction audit, the search
# by the service `kage`, the data sources' health. The metrics listener serving
# nothing else: crates/kage-api/tests/metrics.rs.
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
OBS=(--file deploy/compose.observability.yaml --profile observability)
GRAFANA=http://127.0.0.1:3000
PW='' NO=0

# t <what> <must> <yes or empty> <got>
t() {
    NO=$((NO + 1))
    if [ "$3" = yes ]; then pass "${NO} $1 | must: $2 | got: $4"; else fail "${NO} $1 | must: $2 | got: $4"; fi
}
odc() { dc "${OBS[@]}" "$@"; }
redact() { if [ -n "${PW}" ]; then sed "s/${PW}/<secret>/g"; else cat; fi; }
short() { redact | tr '\n' ' ' | tr -s ' ' | tail -c "${1:-500}"; }
graf() { curl --silent --max-time 60 --user "admin:${PW}" "$@" < /dev/null; }
prom() { get "http://prometheus:9090/api/v1/query?query=$(jq --raw-output --null-input --arg q "$1" '$q|@uri')" < /dev/null; }
rules() { get http://prometheus:9090/api/v1/rules < /dev/null; }
rule_state() { rules | jq --raw-output --arg n "$1" '.data.groups[].rules[] | select(.name == $n) | .state'; }
# wait_firing <alert> <seconds>
wait_firing() {
    local end=$((SECONDS + $2)) state=''
    while :; do
        state="$(rule_state "$1")"
        if [ "${state}" = firing ] || [ "${SECONDS}" -ge "${end}" ]; then break; fi
        sleep 5
    done
    echo "${state:-no such rule}"
}
# typed <document> <text of the block>: its block as one line.
typed() { block "$1" "$2" | tr '\n' ' ' | sed 's/\\ */ /g' | tr -s ' '; }

cleanup() {
    if [ -n "${PW}" ]; then
        odc logs --no-color --tail 400 otel-collector jaeger prometheus grafana 2>&1 | redact > "${OUT}/observability-services.log"
        odc rm --stop --force otel-collector jaeger prometheus grafana > /dev/null 2>&1
    fi
    rm -rf "${W}"
}
trap cleanup EXIT

up || exit 3
PW="$(sed --quiet 's/^KAGE_GRAFANA_ADMIN_PASSWORD=//p' "${QA_REPO}/deploy/.env")"
[ -n "${PW}" ] || { _bench "deploy/.env has no Grafana password"; exit 3; }
add_rules <<'EOF'
  page-a.test: { breaker_threshold: 2 }
EOF

echo "==> 1. first-start.md 5, typed on the running stack"
line="$(typed docs/runbooks/first-start.md 'compose.observability.yaml')"
case "${line}" in
"docker compose --file deploy/compose.yaml "*) ;;
*) touch "${OUT}/.broken"; echo "BROKEN the block is not what was read: ${line}"; exit 3 ;;
esac
note "typed: ${line}"
read -r -a args <<< "${line#docker compose --file deploy/compose.yaml }"
dc "${args[@]}" --wait-timeout 420 > "${W}/up.log" 2>&1 < /dev/null
code=$?
t "the profile's line on a running stack" "exit 0" "$([ "${code}" -eq 0 ] && echo yes)" "exit ${code} $([ "${code}" -eq 0 ] || short 900 < "${W}/up.log")"
[ "${code}" -eq 0 ] || finish
for service in otel-collector jaeger prometheus grafana; do
    state="$(docker inspect --format '{{.State.Status}}{{if .State.Health}} {{.State.Health.Status}}{{end}}' "$(odc ps --all --quiet "${service}" | head -n 1)" 2>&1)"
    case "${state}" in "running" | "running healthy") ok=yes ;; *) ok='' ;; esac
    t "${service}" "running, healthy where it has a check" "${ok}" "${state}"
done
ready 180

echo "==> 2. traffic, in two rounds with scrapes between"
T0="$(date --utc +%Y-%m-%dT%H:%M:%SZ)"
T0_US=$(($(date +%s) * 1000000))
words='<p>Some words to read on this page, and a few more of them, so that there is a document to read.</p>'
for path in /obs-mark-7f3a /obs-mark-cached; do
    page "{\"path\":\"${path}\",\"headers\":{\"content-type\":\"text/html; charset=utf-8\"},\"body\":\"<html><head><title>Observed</title></head><body><h1>Observed</h1>${words}</body></html>\"}" || exit 3
done
page '{"host":"page-a.test","path":"/obs-blocked","status":403,"headers":{"content-type":"text/html"},"body":"<html><body><h1>Forbidden</h1></body></html>"}' || exit 3
UNSERVED='' BATCH=''
# served <what>: of the last fetch.
served() {
    local outcome
    outcome="$(value '.outcome // .code // .state // empty')"
    note "$1: HTTP ${STATUS} ${outcome}"
    [ "${outcome}" = ok ] || UNSERVED+=" [$1: HTTP ${STATUS} ${outcome}]"
}
ended() {
    local state
    state="$(value '.state // empty')"
    [ "${state}" = succeeded ] || UNSERVED+=" [$1: ${state}]"
}
traffic() {
    local round="$1" engine ids=() id
    fetch "${PAGES}/obs-mark-7f3a?word=obsquerymark&r=${round}" 0
    served "round ${round} level 0"
    for engine in chromium firefox; do
        fetch "${PAGES}/obs-mark-7f3a?r=${round}-two-${engine}" 2 "\"persona\":{\"engines\":[\"${engine}\"]}"
        served "round ${round} level 2 ${engine}"
        fetch "${SITE}/landing?obs=${round}-${engine}" 3 "\"persona\":{\"engines\":[\"${engine}\"]}"
        served "round ${round} level 3 ${engine}"
    done
    fetch "${PAGES}/obs-mark-7f3a?r=${round}-one" 1 '"persona":{"engines":["firefox"]}'
    note "round ${round} level 1: HTTP ${STATUS} $(value '.outcome // .code // empty')"
    for _ in 1 2; do
        fetch "${PAGES}/obs-mark-cached" 0 '"cache_ttl_s":600'
        served "round ${round} cached"
    done
    fetch "http://page-a.test:8091/obs-blocked?r=${round}" 2 '"max_retries":0'
    note "round ${round} the page that blocks: HTTP ${STATUS} $(value '.outcome // .code // empty')"
    call GET /v1/admin/pool
    call GET /v1/jobs '' ''
    job "{\"type\":\"batch\",\"urls\":[\"${SITE}/listing?page=9${round}1\",\"${SITE}/listing?page=9${round}2\"],\"defaults\":{\"level\":2},\"webhook\":{\"url\":\"${HOOKS}/obs-mark-hook\",\"secret\":\"${HOOK_SECRET}\"}}"
    BATCH="${JOB}"
    ids+=("${JOB}")
    job "{\"type\":\"crawl\",\"seeds\":[\"${SITE}/site/\"],\"max_depth\":1,\"max_pages\":4,\"defaults\":{\"level\":0}}"
    ids+=("${JOB}")
    for engine in chromium firefox; do
        job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500},\"max_retries\":0,\"actions\":[{\"action\":\"goto\",\"url\":\"${SITE}/landing?flow=${round}-${engine}\"},{\"action\":\"wait_for\",\"ms\":500}]}"
        ids+=("${JOB}")
    done
    for id in "${ids[@]}"; do
        if [ -z "${id}" ]; then UNSERVED+=" [round ${round}: a job was not accepted]"; continue; fi
        job_end "${id}" 240
        ended "round ${round} $(value '.type // "job"')"
    done
}
traffic 1
note "waiting 40 s: two scrapes, so that the second round is a change"
sleep 40
traffic 2
t "the traffic the checks below rest on" "every page ok, every job succeeded" "$([ -z "${UNSERVED}" ] && echo yes)" "${UNSERVED:- all served}"

call GET /v1/admin/personas '' "$(admin)"
for id in $(value '.personas[].id // empty'); do
    CALL_LIMIT=240 call POST "/v1/admin/personas/${id}/selftest" '{}' "$(admin)"
    note "self-test: HTTP ${STATUS} passed=$(value '.passed')"
done
note "waiting 40 s: the last scrapes"
sleep 40

echo "==> 3. every metric the documents name, after the traffic"
get http://kage:9464/metrics < /dev/null > "${W}/expo"
get 'http://prometheus:9090/api/v1/label/__name__/values' < /dev/null | jq --raw-output '.data[]' > "${W}/prom-names"
cp "${W}/expo" "${OUT}/metrics-after-traffic.txt"
{
    sed -n '/^## 20\. /,/^## 21\. /p' "${QA_REPO}/docs/01-spec.md"
    cat "${QA_REPO}/docs/runbooks/observability.md"
} > "${W}/docs"
names="$(grep -oE '\b(kage|sidecar)_[a-z0-9_]+' "${W}/docs" | grep -vx 'kage_scheduler' | sort -u)"
[ "$(wc -l <<< "${names}")" -ge 30 ] || { touch "${OUT}/.broken"; echo "BROKEN the documents' metric names were not read"; exit 3; }
for name in ${names}; do
    a="$(grep -cE "^${name}(_bucket|_sum|_count)?[{ ]" "${W}/expo")"
    b="$(grep -cxE "${name}(_bucket|_sum|_count)?" "${W}/prom-names")"
    t "${name}" "in Kage's exposition and in Prometheus" "$([ "${a}" -gt 0 ] && [ "${b}" -gt 0 ] && echo yes)" "${a} samples in /metrics, ${b} names in Prometheus"
done
for family in process nodejs; do
    for engine in chromium firefox; do
        a="$(grep -cE "^${family}_[a-z0-9_]+\{[^}]*engine=\"${engine}\"" "${W}/expo")"
        t "${family}_* of the ${engine} sidecar" "there, under its engine" "$([ "${a}" -gt 0 ] && echo yes)" "${a} samples"
    done
done
wrong=''
while IFS= read -r one; do
    name="${one%%\{*}"
    labels="${one#*\{}"
    labels="${labels%\}}"
    samples="$(grep -E "^${name}(_count)?[{ ]" "${W}/expo")"
    [ -n "${samples}" ] || continue
    for label in ${labels//,/ }; do
        if grep -vqE "[{,]${label}=\"" <<< "${samples}"; then wrong+=" ${name} lacks ${label};"; fi
    done
done < <(tr '\n' ' ' < "${W}/docs" | grep -oE '(kage|sidecar)_[a-z0-9_]+\{[a-z_]+(, *[a-z_]+)*\}' | sort -u)
t "the labels the documents give each family" "on every sample of it" "$([ -z "${wrong}" ] && echo yes)" "${wrong:- all there}"

echo "==> 4. the dashboards, and every panel's query through Grafana"
code="$(graf --output /dev/null --write-out '%{http_code}' "${GRAFANA}/api/org")"
t "Grafana takes admin and the password of deploy/.env" "200" "$([ "${code}" = 200 ] && echo yes)" "HTTP ${code}"
graf "${GRAFANA}/api/search?type=dash-db&limit=100" > "${W}/boards"
wanted="$(sed -n '/^## Dashboards/,/^## Alerts/p' "${QA_REPO}/docs/runbooks/observability.md" | sed -n 's/^| \(Kage · [^|]*\)|.*/\1/p' | sed 's/ *$//' | sort | paste -sd ';')"
there="$(jq --raw-output '.[] | select(.folderTitle == "Kage") | .title' "${W}/boards" | sort | paste -sd ';')"
t "the dashboards in the folder Kage" "${wanted}" "$([ -n "${wanted}" ] && [ "${there}" = "${wanted}" ] && echo yes)" "${there}"
: > "${W}/targets"
for uid in $(jq --raw-output '.[] | select(.folderTitle == "Kage") | .uid' "${W}/boards"); do
    graf "${GRAFANA}/api/dashboards/uid/${uid}" |
        jq --compact-output '.dashboard | .title as $d | .panels[] | .title as $p | .targets[] | {d: $d, p: $p, r: .refId, e: .expr, i: (.instant // false)}' >> "${W}/targets"
done
count="$(wc -l < "${W}/targets")"
t "the panels' queries were read from Grafana" "at least 40" "$([ "${count}" -ge 40 ] && echo yes)" "${count}"
now="$(date +%s)"
while IFS= read -r one <&3; do
    body="$(jq --compact-output --argjson from $(((now - 900) * 1000)) --argjson to $((now * 1000)) \
        '{queries: [{refId: "A", datasource: {type: "prometheus", uid: "prometheus"}, expr: .e, instant: .i, range: (.i | not), intervalMs: 15000, maxDataPoints: 100}], from: ($from | tostring), to: ($to | tostring)}' <<< "${one}")"
    answer="$(graf --header 'Content-Type: application/json' --data-binary "${body}" --write-out '\n%{http_code}' "${GRAFANA}/api/ds/query")"
    status="${answer##*$'\n'}"
    json="${answer%$'\n'*}"
    error="$(jq --raw-output '.results.A.error // empty' <<< "${json}" 2> /dev/null)"
    points="$(jq '[.results.A.frames[]? | .data.values[1:][]?[]? | select(. != null)] | length' <<< "${json}" 2> /dev/null)"
    ok="$([ "${status}" = 200 ] && [ -z "${error}" ] && [ "${points:-0}" -gt 0 ] && echo yes)"
    got="HTTP ${status}, ${points:-0} values ${error}"
    [ "${ok}" = yes ] || got+=" query: $(jq --raw-output '.e' <<< "${one}")"
    t "panel '$(jq --raw-output '.d + " / " + .p + " " + .r' <<< "${one}")'" "the query runs and draws a value" "${ok}" "${got}"
done 3< "${W}/targets"

echo "==> 5. traces"
services="$(get http://jaeger:16686/api/services < /dev/null | jq --raw-output '.data[]?' | sort | paste -sd ' ')"
for service in kage kage-sidecar-chromium kage-sidecar-firefox; do
    t "Jaeger's service ${service}" "there" "$([[ " ${services} " == *" ${service} "* ]] && echo yes)" "${services}"
done
operations="$(get http://jaeger:16686/api/services/kage/operations < /dev/null | jq --raw-output '.data[]?')"
for operation in api.request pipeline.fetch scheduler.wait attempt sidecar.navigate sidecar.flow job.item webhook.deliver; do
    t "Kage's span ${operation}" "in Jaeger" "$(grep -qx -- "${operation}" <<< "${operations}" && echo yes)" "$(grep -cx -- "${operation}" <<< "${operations}") of that name"
done
# search <service> [more]
search() { get "http://jaeger:16686/api/traces?service=$1&limit=1500&start=${T0_US}&end=$((($(date +%s) + 60) * 1000000))${2:-}" < /dev/null; }
for service in kage kage-sidecar-chromium kage-sidecar-firefox; do search "${service}" > "${W}/t-${service}"; done
for operation in sidecar.navigate sidecar.flow; do
    search kage "&operation=${operation}" > "${W}/joined"
    for engine in chromium firefox; do
        # The trace ids where the sidecar's span is the child of Kage's.
        jq --raw-output --arg s "kage-sidecar-${engine}" --arg o "${operation}" \
            '.data[] | . as $t | .spans[] | select($t.processes[.processID].serviceName == $s and .operationName == $o) | .references[]? | select(.refType == "CHILD_OF") | .spanID as $p | $t.spans[] | select(.spanID == $p and .operationName == $o and $t.processes[.processID].serviceName == "kage") | $t.traceID' \
            "${W}/joined" > "${W}/ids"
        n="$(wc -l < "${W}/ids")"
        t "${operation} on ${engine}" "one trace, the sidecar's span the child of Kage's" "$([ "${n}" -gt 0 ] && echo yes)" "${n} such pairs"
        trace="$(tail -n 1 "${W}/ids")"
        [ -n "${trace}" ] || continue
        a="$(klog kage | grep -c "\"trace_id\":\"${trace}\"")"
        b="$(klog "browser-${engine}" | grep -c "\"trace_id\":\"${trace}\"")"
        t "that trace's id in the logs (${operation}, ${engine})" "in Kage's lines and in the sidecar's" "$([ "${a}" -gt 0 ] && [ "${b}" -gt 0 ] && echo yes)" "${a} lines of kage, ${b} of the sidecar"
    done
done
for operation in job.item webhook.deliver; do
    n="$(search kage "&operation=${operation}" | jq --arg o "${operation}" --arg j "${BATCH##*_}" '[.data[].spans[] | select(.operationName == $o) | .tags[] | select($j != "" and (.value | tostring | contains($j)))] | length')"
    t "${operation} names its job" "the batch's id on the span" "$([ "${n:-0}" -gt 0 ] && echo yes)" "${n:-0} tags with it"
done
leaks="$(cat "${W}"/t-* | jq --raw-output '.data[] | . as $t | .spans[] | . as $s | ((.tags[]?), (.logs[]?.fields[]?)) | select(.value | tostring | test("obs-mark|obsquerymark|obs-blocked|/landing|/listing|/site/")) | "\($t.processes[$s.processID].serviceName) \($s.operationName) \(.key)"' | sort | uniq -c | head -n 8 | paste -sd ';')"
traces="$(cat "${W}"/t-* | jq --slurp '[.[].data[].traceID] | unique | length')"
t "no span holds a URL's path or query (${traces} traces)" "none of the paths asked for" "$([ -z "${leaks}" ] && [ "${traces}" -gt 0 ] && echo yes)" "${leaks:- none}"
failed="$(dc logs --no-color --no-log-prefix --since "${T0}" kage browser-chromium browser-firefox 2>&1 |
    jq --raw-input --raw-output 'fromjson? | select((.level == "WARN" or .level == "ERROR" or .level == "FATAL") and (tostring | test("(?i)otlp|opentelemetry|export|traces could not"))) | "\(.level) \(.fields.message)"' | sort | uniq -c | head -n 5 | paste -sd ';')"
t "the export of traces while the traffic ran" "no warning of a failed export" "$([ -z "${failed}" ] && echo yes)" "${failed:- none}"

echo "==> 6. the alerts"
in_prom="$(rules | jq --raw-output '.data.groups[].rules[].name')"
graf "${GRAFANA}/api/prometheus/prometheus/api/v1/rules" > "${W}/grafana-rules"
in_graf="$(jq --raw-output '.data.groups[].rules[].name' "${W}/grafana-rules" 2> /dev/null)"
alerts="$(sed -n '/^## Alerts/,/^## Metrics/p' "${QA_REPO}/docs/runbooks/observability.md" | sed -n 's/^| \(Kage[A-Za-z]*\) .*/\1/p')"
for alert in ${alerts}; do
    a="$(grep -cx -- "${alert}" <<< "${in_prom}")"
    b="$(grep -cx -- "${alert}" <<< "${in_graf}")"
    t "${alert}" "loaded in Prometheus and shown by Grafana" "$([ "${a}" -gt 0 ] && [ "${b}" -gt 0 ] && echo yes)" "Prometheus ${a}, Grafana ${b}"
done
open="$(prom 'kage_breaker_open{domain="page-a.test"}' | jq --raw-output '.data.result[0].value[1] // "no series"')"
t "the site that blocked twice is paused" "kage_breaker_open is 1" "$([ "${open}" = 1 ] && echo yes)" "${open}"
for alert in KageBreakerOpen KageBlockRateAboveThreshold; do
    state="$(wait_firing "${alert}" 150)"
    t "${alert} after the breaker opened" "firing" "$([ "${state}" = firing ] && echo yes)" "${state}"
done
call GET /v1/admin/personas '' "$(admin)"
retire="$(value '[.personas[] | select(.engine == "chromium" and .state != "retired")][0].id // [.personas[] | select(.state != "retired")][0].id')"
cli persona retire "${retire}" < /dev/null > "${W}/retire" 2>&1
note "persona retire: exit $?"
state="$(wait_firing KagePersonaRetired 120)"
t "KagePersonaRetired after a persona was retired" "firing" "$([ "${state}" = firing ] && echo yes)" "${state}"
state="$(graf "${GRAFANA}/api/prometheus/prometheus/api/v1/rules" | jq --raw-output '.data.groups[].rules[] | select(.name == "KagePersonaRetired") | .state')"
t "Grafana shows it" "firing" "$([ "${state}" = firing ] && echo yes)" "${state:-nothing}"
others="$(rules | jq --raw-output '.data.groups[].rules[] | select(.state == "firing") | .name' | grep -vxE 'KageBreakerOpen|KageBlockRateAboveThreshold|KagePersonaRetired' | paste -sd ' ')"
t "no other alert" "none fires on a healthy stack" "$([ -z "${others}" ] && echo yes)" "${others:- none}"

echo "==> 7. observability.md, Logs: its command, typed while the profile runs"
line="$(typed docs/runbooks/observability.md 'RUST_LOG=kage_scheduler=debug')"
case "${line}" in
*"docker compose --file deploy/compose.yaml up "*) ;;
*) touch "${OUT}/.broken"; echo "BROKEN the block is not what was read: ${line}"; exit 3 ;;
esac
note "typed: ${line}"
read -r -a settings <<< "${line%%docker compose*}"
read -r -a args <<< "${line#*--file deploy/compose.yaml }"
(export "${settings[@]}" && dc "${args[@]}") > "${W}/log.log" 2>&1 < /dev/null
code=$?
t "the command" "exit 0" "$([ "${code}" -eq 0 ] && echo yes)" "exit ${code} $([ "${code}" -eq 0 ] || short 600 < "${W}/log.log")"
ready 180 2
# has <service> <NAME=>: how many variables of its container begin so (no value is printed).
has() { docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container "$1")" | grep -c "^$2"; }
t "the level it sets reaches kage" "RUST_LOG=kage_scheduler=debug" "$([ "$(has kage 'RUST_LOG=kage_scheduler=debug')" = 1 ] && echo yes)" "$(has kage 'RUST_LOG=kage_scheduler=debug') such variable"
note "waiting 45 s: three scrapes"
sleep 45
scraped="$(prom 'up{job="kage"}' | jq --raw-output '.data.result[0].value[1] // "no series"')"
metrics="$(has kage 'KAGE__SERVER__METRICS_BIND=')"
traced="$(has kage 'KAGE__TELEMETRY__OTLP_ENDPOINT=')"
sidecar="$(has browser-chromium 'SIDECAR_OTLP_ENDPOINT=')"
down="$(rule_state KageDown)"
if [ "${scraped}" != 1 ]; then down="$(wait_firing KageDown 200)"; fi
t "the profile's monitoring after the runbook's own command" "Prometheus still scrapes kage, kage and the sidecar still send traces" \
    "$([ "${scraped}" = 1 ] && [ "${metrics}" = 1 ] && [ "${traced}" = 1 ] && [ "${sidecar}" = 1 ] && echo yes)" \
    "up{job=kage}=${scraped}, metrics listener set: ${metrics}, kage's collector set: ${traced}, sidecar's: ${sidecar}, KageDown: ${down}"
finish
