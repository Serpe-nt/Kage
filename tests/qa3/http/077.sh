#!/usr/bin/env bash
# try: a proxy list at an https URL has bad days: the pool keeps what it has, and the URL's secrets show nowhere
# limit: 25m
#
# From spec 7.1 and 7.3, the runbook docs/runbooks/proxies.md ("A list at a
# URL") and CHANGELOG.md. A vendor of the try's own serves two sources over
# https under a CA of the try's own (http.ca_file): `residential` (country DE,
# proxy-a/b/c, so three personas) and `exits` (no country, three plain exits on
# ports where nothing listens). Part A meets each bad answer with one command,
# `kage proxy list --sync`. Part B lets the server's own sync meet them.
#
# Nothing made at run time is printed. What could repeat a secret goes to a
# private folder, never to OUT, and is searched there.
set -uo pipefail
source "${QA3}/lib.sh"

word() { echo "w$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
PD="$(word)" TD="$(word)" PX="$(word)" TX="$(word)"
PA="$(word)" PB="$(word)" PC="$(word)" OTHER="$(word)"
SECRETS=("${PD}" "${TD}" "${PX}" "${TX}" "${PA}" "${PB}" "${PC}" "${OTHER}")
LABELS=(path-of-residential token-of-residential path-of-exits token-of-exits password-a password-b password-c password-other)
scrub() {
    local text="$1" one
    for one in "${SECRETS[@]}"; do text="${text//${one}/[SECRET]}"; done
    printf '%s' "${text}"
}

# --- the vendor, its certificate and the sources, all outside OUT ----------

D="$(mktemp --directory)"
mkdir "${D}/vendor"
chmod 755 "${D}" "${D}/vendor"
(
    cd "${D}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj "/CN=try 077 CA" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout vendor/leaf.key -out leaf.csr -subj "/CN=vendor.kage.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:vendor.kage.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out vendor/leaf.pem -days 2 -sha256 -extfile leaf.ext
) > "${D}/openssl.log" 2>&1 || { echo "BENCH no certificate could be made" >&2; exit 3; }

jq --null-input --arg pd "${PD}" --arg td "${TD}" --arg px "${PX}" --arg tx "${TX}" \
    --arg pa "${PA}" --arg pb "${PB}" --arg pc "${PC}" --arg other "${OTHER}" \
    '{pd: $pd, td: $td, px: $px, tx: $tx, pa: $pa, pb: $pb, pc: $pc, other: $other}' > "${D}/vendor/words.json"

cat > "${D}/vendor/vendor.mjs" <<'JS'
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';

const w = JSON.parse(fs.readFileSync('/vendor/words.json', 'utf8'));
const res3 = ['proxy-a:3128:provider-a:e2e-only-a', 'proxy-b:3128:provider-b:e2e-only-b', 'proxy-c:3128:provider-c:e2e-only-c'];
const exits3 = [`proxy-a:3999:u:${w.pa}`, `proxy-b:3999:u:${w.pb}`, `proxy-c:3999:u:${w.pc}`];
const lines = (list) => list.map((one) => `${one}\n`).join('');

// The state of each source; `id` counts the changes of it.
let id = 0;
let mode = { residential: 'good', exits: 'good' };
let seen = { residential: 0, exits: 0 };

function residential(i) {
  switch (mode.residential) {
    case 'marked': return [`proxy-a:3128:provider-a:${w.other}`, res3[1], res3[2]];
    case 'short': return [res3[0]];
    case 'half': return [res3[0], res3[1]];
    case 'row': return i === 3 ? [res3[0]] : res3;
    default: return res3;
  }
}
function exits(i) {
  switch (mode.exits) {
    case 'short':
    case 'half': return [exits3[0]];
    // proxy-c:3999 is left out of syncs 1, 2 and 4, and named by the short sync 3.
    case 'row': return i === 3 ? [exits3[2]] : [1, 2, 4].includes(i) ? [exits3[0], exits3[1]] : exits3;
    default: return exits3;
  }
}

function list(res, text) {
  res.writeHead(200, { 'content-type': 'text/plain', 'content-length': Buffer.byteLength(text) });
  res.end(text);
}
// Bytes of the server's own on the socket, then the end of the connection.
function raw(res, head, body, abrupt) {
  const bytes = `HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\nconnection: close\r\n${head}\r\n${body}`;
  const socket = res.socket;
  if (abrupt) socket.write(bytes, () => socket.destroy());
  else socket.end(bytes);
}

function serve(req, res) {
  const source = req.url === `/list/${w.pd}?token=${w.td}` ? 'residential'
    : req.url === `/list/${w.px}?token=${w.tx}` ? 'exits' : 'elsewhere';
  if (source !== 'elsewhere') seen[source] += 1;
  const now = mode[source] ?? '';
  // Never the URL: this log is public.
  console.log(JSON.stringify({ id, source, mode: now, ms: Date.now(), method: req.method,
    ua: req.headers['user-agent'] ?? '', ae: req.headers['accept-encoding'] ?? '' }));
  if (source === 'elsewhere') return list(res, lines(exits3));
  if (source === 'residential') return list(res, lines(residential(seen.residential)));

  const url = `https://vendor.kage.test${req.url}`;
  const whole = lines(exits3);
  // Two whole lines and the third cut in the middle of its password.
  const cut = whole.slice(0, -Math.floor(w.pc.length / 2) - 1);
  const first = seen.exits === 1;
  const limited = (after) => {
    res.writeHead(429, { 'retry-after': after, 'content-length': '0' });
    res.end();
  };
  switch (now) {
    case '500':
      res.writeHead(500, { 'content-type': 'text/plain' });
      return res.end(`internal error while serving ${url}`);
    case 'redirect':
      res.writeHead(302, { location: `https://vendor.kage.test/moved${req.url}`, 'content-length': '0' });
      return res.end();
    case 'html':
      res.writeHead(200, { 'content-type': 'text/html' });
      return res.end(`<!doctype html>\n<html><body>Please sign in to open ${url}</body></html>\n`);
    case 'empty':
      return list(res, '');
    case 'cut-clean':
      return raw(res, '', cut, false);
    case 'cut-abrupt':
      return raw(res, '', cut, true);
    case 'cut-length':
      return raw(res, `content-length: ${Buffer.byteLength(whole)}\r\n`, cut, false);
    case 'cut-chunked':
      return raw(res, 'transfer-encoding: chunked\r\n', `${Buffer.byteLength(cut).toString(16)}\r\n${cut}\r\n`, false);
    case '429-long':
      if (first) return limited('35');
      break;
    case '429-short':
      if (first) return limited('4');
      break;
    case '429-date':
      if (first) return limited(new Date(Date.now() + 6000).toUTCString());
      break;
    default:
  }
  return list(res, lines(exits(seen.residential)));
}

const control = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://vendor');
  if (url.pathname === '/set') {
    id += 1;
    mode = { residential: url.searchParams.get('residential'), exits: url.searchParams.get('exits') };
    seen = { residential: 0, exits: 0 };
  }
  res.writeHead(200);
  res.end(String(id));
});
const tls = https.createServer({ key: fs.readFileSync('/vendor/leaf.key'), cert: fs.readFileSync('/vendor/leaf.pem') }, serve);
tls.listen(443, '0.0.0.0', () => control.listen(8099, '0.0.0.0', () => console.log('listening')));
JS

cat > "${D}/sources.yaml" <<YAML
sources:
  - name: residential
    url: https://vendor.kage.test/list/${PD}?token=${TD}
    country: DE
  - name: exits
    url: https://vendor.kage.test/list/${PX}?token=${TX}
YAML

cat > "${D}/vendor.yaml" <<YAML
services:
  vendor:
    image: \${KAGE_BROWSER_CHROMIUM_IMAGE:-kage-browser-chromium:dev}
    entrypoint: [node]
    command: [/vendor/vendor.mjs]
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    restart: "no"
    init: true
    mem_limit: 256m
    volumes:
      - ${D}/vendor:/vendor:ro
    networks:
      default:
        aliases: [vendor.kage.test]
    healthcheck:
      test: [CMD, node, -e, "fetch('http://127.0.0.1:8099/ping').then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]
      interval: 2s
      timeout: 3s
      retries: 20
  kage:
    depends_on:
      vendor:
        condition: service_healthy
    environment:
      KAGE__HTTP__CA_FILE: /run/qa/ca.pem
      # Empty is not set: \`auto\` has to pick the lists at a URL by itself.
      KAGE__PROXIES__STATIC_LIST: ""
      RUST_LOG: info,kage=debug,kage_proxy=trace,wreq=trace,wreq_proto=trace
    volumes:
      - ${D}/ca.pem:/run/qa/ca.pem:ro
YAML
chmod 644 "${D}/ca.pem" "${D}/sources.yaml" "${D}/vendor.yaml" "${D}"/vendor/*

# --- what is asked of the vendor, the database and the command -------------

# Part A wants no sync of the server's own between its commands:
# proxies.sync_interval 10m to 1h (the sync at the start still runs).
if ! up "--overlay=${D}/vendor.yaml" "KAGE_LIST_SOURCES_FILE=${D}/sources.yaml" KAGE__PROXIES__SYNC_INTERVAL=1h; then
    note "what Kage said of the list:"
    scrub "$(klog kage | grep --extended-regexp 'proxy list|proxy pool|ca_file' | tail -n 8)"
    echo
    exit 3
fi

set_mode() { get "http://vendor.kage.test:8099/set?residential=$1&exits=$2" | tail -n 1; }
vlog() { dc logs --no-color --no-log-prefix vendor 2> /dev/null | grep '^{'; }
# asks <id> <source>: how often that source was asked in that state.
asks() { vlog | jq --slurp --argjson id "$1" --arg s "$2" '[.[] | select(.id == $id and .source == $s)] | length'; }
# gap <id>: milliseconds between the first two requests for `exits`.
gap() { vlog | jq --slurp --argjson id "$1" '[.[] | select(.id == $id and .source == "exits") | .ms] | if length > 1 then .[1] - .[0] else -1 end'; }
asked_at_least() { [ "$(asks "$1" "$2")" -ge "$3" ]; }
snap() {
    sql "SELECT string_agg(concat_ws(' ', id::text, provider, provider_ref, coalesce(retired_at::text, 'live'), md5(username), md5(password), coalesce(country, '-')), ';' ORDER BY provider_ref, id) FROM proxies"
}
people() { sql "SELECT string_agg(concat_ws(' ', id::text, proxy_id::text, coalesce(retired_at::text, 'live')), ';' ORDER BY id) FROM personas"; }
events() { sql "SELECT count(*) FROM health_events WHERE kind = '$1'"; }
last_failure() { sql "SELECT details->'details'->>'error' FROM health_events WHERE kind = 'provider_sync_failed' ORDER BY at DESC, id DESC LIMIT 1"; }
live() { sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL AND provider = 'list_url'"; }
has() { if grep --quiet --extended-regexp -- "$2" <<< "$1"; then echo yes; else echo no; fi; }
# run_sync: one `kage proxy list --sync`. CLI_EXIT, CLI_SAID (what is no log line), CLI_TOOK.
run_sync() {
    local out begun="${SECONDS}"
    out="$(cli proxy list --sync 2>&1)"
    CLI_EXIT=$?
    CLI_TOOK=$((SECONDS - begun))
    printf '%s\n' "${out}" >> "${D}/cli.txt"
    CLI_SAID="$(grep --invert-match '^{' <<< "${out}")"
}
failed_cli() { if [ "${CLI_EXIT}" -ne 0 ]; then echo yes; else echo no; fi; }

# --- the start --------------------------------------------------------------

echo "==> what the first sync made"
CONFIG="$(cli config check 2> "${D}/config.err")"
printf '%s\n' "${CONFIG}" > "${D}/answers.txt"
cat "${D}/config.err" >> "${D}/answers.txt"
equal "auto picks the lists at a URL (no key, no declared list)" "$(value '.proxies.provider' "${CONFIG}")" list_url
equal "config check names the sources" "$(value '[.proxies.list_sources[].name] | sort | join(",")' "${CONFIG}")" "exits,residential"
must equal "control: six live proxies of list_url" "$(live)" 6
equal "the three with a country have a persona" "$(sql "SELECT count(*) FROM personas pe JOIN proxies p ON p.id = pe.proxy_id WHERE p.port = 3128 AND pe.retired_at IS NULL")" 3
equal "the plain exits have none" "$(sql "SELECT count(*) FROM personas pe JOIN proxies p ON p.id = pe.proxy_id WHERE p.port = 3999")" 0
must equal "control: the vendor got one GET with the token for each source" "$(vlog | jq --slurp --raw-output '[.[] | select(.method == "GET") | .source] | unique | join(",")')" "exits,residential"
equal "Kage names itself to the vendor" "$(vlog | jq --slurp '[.[] | .ua | startswith("kage/")] | all')" true
equal "and asks for no compression" "$(vlog | jq --slurp '[.[] | .ae | . == "" or . == "identity"] | all')" true

echo "==> control: a change in the first list is taken when the sync works"
id="$(set_mode marked good)"
before="$(events proxy_updated)"
run_sync
equal "the command works" "${CLI_EXIT}" 0
must equal "control: the changed password was taken over" "$(($(events proxy_updated) - before))" 1
set_mode good good > /dev/null
run_sync
equal "and the old one again" "$(($(events proxy_updated) - before))" 2
BASE="$(snap)" PEOPLE="$(people)"

# --- part A: each bad answer, met by one command ----------------------------

# bad <mode> <requests expected, or any> <what the message must have>
# The first list changes a password meanwhile: a sync applied in part shows.
bad() {
    local mode="$1" wanted="$2" pattern="$3" id before got said
    echo "==> a command meets: ${mode}"
    id="$(set_mode marked "${mode}")"
    before="$(events provider_sync_failed)"
    run_sync
    got="$(asks "${id}" exits)"
    must equal "${mode}: control, the vendor was asked by both sources" "$([ "${got}" -ge 1 ] && asked_at_least "${id}" residential 1 && echo yes)" yes
    note "${mode}: exit ${CLI_EXIT} after ${CLI_TOOK} s, ${got} request(s) for the bad source"
    said="$(scrub "$(tr '\n' ' ' <<< "${CLI_SAID}")")"
    note "${said:0:400}"
    equal "${mode}: the command says it failed" "$(failed_cli)" yes
    equal "${mode}: it names the source" "$(has "${CLI_SAID}" 'list exits')" yes
    equal "${mode}: and the kind of failure" "$(has "${CLI_SAID}" "${pattern}")" yes
    if [ "${wanted}" != any ]; then equal "${mode}: requests for the bad source" "${got}" "${wanted}"; fi
    equal "${mode}: the proxies are as they were" "$(snap)" "${BASE}"
    equal "${mode}: the personas are as they were" "$(people)" "${PEOPLE}"
    equal "${mode}: provider_sync_failed is stored" "$(($(events provider_sync_failed) - before))" 1
    equal "${mode}: the alert names the source" "$(has "$(last_failure)" 'list exits')" yes
}
bad 500 3 '500'
bad redirect any '302|redirect'
equal "redirect: its target was never asked" "$(vlog | jq --slurp '[.[] | select(.source == "elsewhere")] | length')" 0
bad html any 'line 1|not|no list'
bad empty any 'no proxy|empty'
bad cut-clean any 'cut'
bad cut-abrupt any 'cut|failed|connection|closed'
bad cut-length any 'cut|failed|connection|closed|incomplete'
bad cut-chunked any 'cut|failed|connection|closed|incomplete'

echo "==> a command meets a 429 that asks for 35 s"
id="$(set_mode marked 429-long)"
before="$(events provider_sync_failed)"
run_sync
must equal "429 long: control, the vendor was asked" "$([ "$(asks "${id}" exits)" -ge 1 ] && echo yes)" yes
equal "429 long: the sync ends" "$(failed_cli)" yes
equal "429 long: without waiting it out (under 30 s)" "$([ "${CLI_TOOK}" -lt 30 ] && echo yes)" yes
equal "429 long: and without asking again" "$(asks "${id}" exits)" 1
equal "429 long: names the source" "$(has "${CLI_SAID}" 'list exits')" yes
equal "429 long: the proxies are as they were" "$(snap)" "${BASE}"
equal "429 long: provider_sync_failed is stored" "$(($(events provider_sync_failed) - before))" 1

echo "==> a command meets a 429 that asks for 4 s"
id="$(set_mode good 429-short)"
before="$(events provider_sync_failed)"
run_sync
must equal "429 short: control, the vendor was asked" "$([ "$(asks "${id}" exits)" -ge 1 ] && echo yes)" yes
equal "429 short: the sync works" "${CLI_EXIT}" 0
equal "429 short: asked a second time" "$(asks "${id}" exits)" 2
waited="$(gap "${id}")"
note "429 short: ${waited} ms between the two requests"
equal "429 short: not before the 4 s it asked for" "$([ "${waited}" -ge 4000 ] && echo yes)" yes
equal "429 short: no alert" "$(($(events provider_sync_failed) - before))" 0

echo "==> a command meets a 429 whose Retry-After is an HTTP date 6 s ahead"
id="$(set_mode good 429-date)"
run_sync
must equal "429 date: control, the vendor was asked" "$([ "$(asks "${id}" exits)" -ge 1 ] && echo yes)" yes
note "429 date: exit ${CLI_EXIT}; $(scrub "$(tr '\n' ' ' <<< "${CLI_SAID}" | grep --only-matching --extended-regexp 'rate limiting[^"]{0,30}' | head -n 1)")"
equal "429 date: a wait of under 30 s is waited out" "${CLI_EXIT}" 0

echo "==> good again, by command"
set_mode good good > /dev/null
run_sync
equal "good again: the command works" "${CLI_EXIT}" 0
equal "good again: nothing added, changed or retired" "$(has "${CLI_SAID}" '6 listed, 0 added, 0 updated, 0 retired')" yes
equal "good again: the same proxies" "$(snap)" "${BASE}"

# --- part B: the server's own sync ------------------------------------------

# The server starts while a source is bad. Shortened: proxies.sync_interval
# 10m to 5s; list_url.requests_per_minute 6 to 60, so that three tries a sync
# are not held back by Kage's own bucket.
echo "==> the server starts on a bad day, and syncs through it"
klog kage > "${D}/kage.log"
id="$(set_mode marked 500)"
before="$(events provider_sync_failed)"
setting KAGE__PROXIES__SYNC_INTERVAL=5s KAGE__LIST_URL__REQUESTS_PER_MINUTE=60
dc up --detach --no-deps --force-recreate --wait --wait-timeout 300 kage > "${D}/recreate.log" 2>&1 || { echo "BENCH kage was not made anew" >&2; exit 3; }
must ready 180
# Five requests for the good source: four syncs are over, more than missing_syncs (3).
must until_true 120 "five server syncs on a 500" asked_at_least "${id}" residential 5
equal "server, 500: the bad source was tried three times a sync" "$([ "$(asks "${id}" exits)" -ge 12 ] && echo yes)" yes
equal "server, 500: the proxies are as they were after more than three syncs" "$(snap)" "${BASE}"
equal "server, 500: the personas too" "$(people)" "${PEOPLE}"
equal "server, 500: one alert for the episode" "$(($(events provider_sync_failed) - before))" 1
must equal "control: the server logged the failed sync" "$(has "$(klog kage)" 'cannot sync the proxy pool')" yes

# settle: both lists good for three syncs: alerts settle, counters start anew.
settle() {
    local id
    id="$(set_mode good good)"
    must until_true 90 "three good server syncs" asked_at_least "${id}" residential 3
}
settle

echo "==> the server meets a 429 that asks for 35 s, and comes back by itself"
id="$(set_mode good 429-long)"
before="$(events provider_sync_failed)"
must until_true 150 "the bad source is asked again" asked_at_least "${id}" exits 2
waited="$(gap "${id}")"
note "server, 429: ${waited} ms between the two requests; the other source was asked $(asks "${id}" residential) times meanwhile"
equal "server, 429: not asked before its time" "$([ "${waited}" -ge 35000 ] && echo yes)" yes
equal "server, 429: one alert" "$(($(events provider_sync_failed) - before))" 1
equal "server, 429: the alert names the source" "$(has "$(last_failure)" 'list exits')" yes
equal "server, 429: the proxies are as they were" "$(snap)" "${BASE}"
settle

echo "==> less than half: 2 of 6 listed, for more syncs than missing_syncs"
id="$(set_mode short short)"
before="$(events provider_list_suspect)"
must until_true 120 "six server syncs of the short lists" asked_at_least "${id}" residential 6
equal "short: nothing retired" "$(live)" 6
equal "short: the proxies are as they were" "$(snap)" "${BASE}"
equal "short: the personas too" "$(people)" "${PEOPLE}"
equal "short: provider_list_suspect, once" "$(($(events provider_list_suspect) - before))" 1
settle
equal "good again after the short lists: the same proxies" "$(snap)" "${BASE}"

echo "==> missing twice, then a short list that names it, then missing once"
# proxy-c:3999 is missing from syncs 1, 2 and 4; sync 3 (2 of 6, not believed)
# names it; from 5 on everything is listed. It was never missing three times
# in a row (spec 7.3).
gone_lines() { klog kage | grep --count --fixed-strings 'entries are gone from the proxy list'; }
target() { sql "SELECT id FROM proxies WHERE provider_ref = 'proxy-c:3999' AND retired_at IS NULL"; }
TARGET="$(target)"
lines_before="$(gone_lines)"
suspects="$(events provider_list_suspect)"
id="$(set_mode row row)"
must until_true 120 "seven server syncs of the sequence" asked_at_least "${id}" residential 7
must equal "control: the pool saw it missing in three believed syncs" "$([ "$(($(gone_lines) - lines_before))" -ge 3 ] && echo yes)" yes
must equal "control: the third list was not believed" "$(($(events provider_list_suspect) - suspects))" 1
equal "row: a proxy never missing three times in a row is not retired" "$(sql "SELECT count(*) FROM proxies WHERE id = '${TARGET}' AND retired_at IS NULL")" 1
settle
BASE="$(snap)" PEOPLE="$(people)"

echo "==> a restart in the middle of a bad day"
id="$(set_mode marked 500)"
dc restart kage > "${D}/restart.log" 2>&1
must ready 180
must until_true 120 "four server syncs after the restart" asked_at_least "${id}" residential 4
equal "restart: the proxies are as they were" "$(snap)" "${BASE}"
equal "restart: the personas too" "$(people)" "${PEOPLE}"

echo "==> good again, in the server"
id="$(set_mode good good)"
must until_true 90 "four good server syncs" asked_at_least "${id}" residential 4
equal "good again: the same proxies" "$(snap)" "${BASE}"
equal "good again: the same personas" "$(people)" "${PEOPLE}"
fetch "${SITE}/landing" 1
check "good again: a persona reads a page" '.outcome == "ok"'

echo "==> control: exactly half (3 of 6) is believed, and the missing are retired"
id="$(set_mode half half)"
half_done() { [ "$(live)" = 3 ]; }
must until_true 120 "three proxies are left" half_done
equal "control: not before the third sync" "$([ "$(asks "${id}" residential)" -ge 3 ] && echo yes)" yes
equal "control: the listed ones stayed" "$(sql "SELECT string_agg(provider_ref, ',' ORDER BY provider_ref) FROM proxies WHERE retired_at IS NULL")" "proxy-a:3128,proxy-a:3999,proxy-b:3128"

# --- the secrets ------------------------------------------------------------

echo "==> the URLs, their tokens and the lists' passwords show nowhere"
klog kage >> "${D}/kage.log"
{
    cli proxy list --all
    cli proxy list --all --json
} >> "${D}/cli.txt" 2>&1
for path in /v1/admin/pool "/v1/admin/proxies" /v1/admin/audit /metrics; do
    call GET "${path}" '' "$(admin)"
    equal "control: ${path} answers" "${STATUS}" 200
    printf '%s\n%s\n' "${path}" "${BODY}" >> "${D}/answers.txt"
done
found_in() {
    sql "SELECT coalesce(string_agg(tablename, ',' ORDER BY tablename), '') FROM pg_tables WHERE schemaname = 'public' AND (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I x WHERE position(%L in x::text) > 0', tablename, '$1'), false, true, '')))[1]::text::int > 0"
}
must equal "control: the log has the failures and the detail asked for" "$([ "$(grep --count --fixed-strings 'list exits' "${D}/kage.log")" -ge 1 ] && [ "$(grep --count --extended-regexp '"level":"(DEBUG|TRACE)"' "${D}/kage.log")" -ge 1 ] && echo yes)" yes
must equal "control: the commands' output has them" "$([ "$(grep --count --fixed-strings 'list exits' "${D}/cli.txt")" -ge 1 ] && echo yes)" yes
must equal "control: the finder of the tables finds the source's name" "$(has "$(found_in 'list exits')" 'health_events')" yes
note "the vendor's host name stands in $(grep --count --fixed-strings 'vendor.kage.test' "${D}/kage.log") line(s) of the log (not judged: the host alone opens nothing)"
for i in "${!SECRETS[@]}"; do
    one="${SECRETS[$i]}" label="${LABELS[$i]}"
    equal "${label}: in no line of Kage's log" "$(grep --count --fixed-strings -- "${one}" "${D}/kage.log")" 0
    equal "${label}: in no output of a command" "$(grep --count --fixed-strings -- "${one}" "${D}/cli.txt")" 0
    equal "${label}: in no admin answer, metric or config check" "$(grep --count --fixed-strings -- "${one}" "${D}/answers.txt")" 0
    equal "${label}: in no table as text" "$(found_in "${one}")" ""
done
found="$(scrub "$(grep --fixed-strings -e "${PD}" -e "${TD}" -e "${PX}" -e "${TX}" "${D}/kage.log" "${D}/cli.txt" | head -n 3)")"
if [ -n "${found}" ]; then note "where a URL's secret stands: ${found:0:900}"; fi
finish
