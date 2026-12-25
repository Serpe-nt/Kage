#!/usr/bin/env bash
# try: a proxy list at a URL is chosen; the source fails, comes back, is cut; the URL is in no log and no answer
# limit: 35m
#
# What it does as docs/runbooks/proxies.md has it: a sources file named by
# KAGE_LIST_SOURCES_FILE, owned by uid 65532 and 0400, `kage config check`,
# `kage proxy list --sync`, `kage proxy health`, `docker compose restart kage`
# for a new link, `kage proxy retire` for a source taken out.
#
# Left to crates/kage-proxy/tests/list_url.rs: the other forms that are no list
# (404, another country per line, over max_bytes, bytes), a server error and a
# 429 that pass with another try, the sources file's own rules (also in
# config/list_url.rs). The failures tried here are one per kind of error, for
# what the operator reads and what reaches a log.
#
# Where it differs from an operator, and why:
#  - the vendor is a server of the try's own (try-a.test, https), and its
#    certificate authority is named in http.ca_file: the world has no way out;
#  - the world comes up with its declared list emptied, so that `auto` comes to
#    the lists at a URL; the two settings go to the shell, not to deploy/.env;
#  - list_url.timeout is 5 s (30 s), so that a silent source is over soon;
#  - proxies.sync_interval is 1 h while the try syncs by hand (the counts of
#    requests are then its own) and 20 s where the server is watched (10 min);
#  - RUST_LOG=debug, so that "in no log line" is tried with more than `info`.
set -uo pipefail
source "${QA3}/lib.sh"

work="$(mktemp --directory)"
chmod 755 "${work}"
vendor="qa3-${WORLD}-try-a.test"
tidy() {
    docker rm --force "${vendor}" > /dev/null 2>&1
    rm -rf "${work}"
}
trap tidy EXIT

# Made up for this try, and never printed: what opens the lists.
path_one=pathopener054one query_one=queryopener054one
path_two=pathopener054two query_two=queryopener054two
hide() { sed -e "s/${path_one}/<link>/g; s/${path_two}/<link>/g; s/${query_one}/<link>/g; s/${query_two}/<link>/g"; }

number=0
# ck <what> <must> <got> <command ...>
ck() {
    # Its own names, so that the command it evals sees the caller's.
    local _what="$1" _must="$2" _got _line
    _got="$(printf '%s' "$3" | hide | tr '\n' ' ' | head -c 400)"
    shift 3
    number=$((number + 1))
    _line="$(printf '%02d' "${number}") ${_what} | must: ${_must} | got: ${_got}"
    if "$@"; then pass "${_line}"; else fail "${_line}"; fi
}
has() { grep --quiet --extended-regexp --ignore-case -- "$2" <<< "$1"; }
lacks() { ! has "$1" "$2"; }

# --- the vendor -----------------------------------------------------------

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${work}/ca.key" -out "${work}/ca.pem" -days 30 \
    -subj "/CN=Kage try 054 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" 2> /dev/null
openssl req -newkey rsa:2048 -nodes -keyout "${work}/leaf.key" -out "${work}/leaf.csr" -subj "/CN=try-a.test" 2> /dev/null
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test\n' > "${work}/leaf.ext"
openssl x509 -req -in "${work}/leaf.csr" -CA "${work}/ca.pem" -CAkey "${work}/ca.key" -CAcreateserial \
    -out "${work}/leaf.pem" -days 30 -sha256 -extfile "${work}/leaf.ext" 2> /dev/null
chmod 644 "${work}/ca.pem"
[ -s "${work}/leaf.pem" ] || { echo "no certificate was made"; exit 3; }

{
    printf 'const CERT = `'
    cat "${work}/leaf.pem"
    printf '`;\nconst KEY = `'
    cat "${work}/leaf.key"
    printf '`;\n'
    cat << 'JS'
import http from 'node:http';
import https from 'node:https';

// Two lists, /<path>/first/list?t=<query> and .../second/...; how each
// answers is set at http://try-a.test:8080/__mode?first=..&second=..&old=..
// and what was asked is at /__log, never with a URL.
const [pathOne, queryOne, pathTwo, queryTwo] = process.argv.slice(2);
const line = (n) => `proxy-${n}:3128:provider-${n}:e2e-only-${n}`;
const full = { first: [line('a'), line('b')], second: [line('c')] };
let mode = { first: 'ok', second: 'ok', old: 'ok' };
let asked = [];
let counts = {};

function text(res, body, status = 200, headers = {}) {
  res.writeHead(status, { 'content-type': 'text/plain', 'content-length': Buffer.byteLength(body), ...headers });
  res.end(body);
}

function list(req, res) {
  const url = new URL(req.url, 'https://try-a.test');
  const [, path, source] = url.pathname.split('/');
  const token = url.searchParams.get('t');
  const link = path === pathOne && token === queryOne ? 'one' : path === pathTwo && token === queryTwo ? 'two' : 'other';
  asked.push({ source, link, agent: req.headers['user-agent'] ?? '', referer: req.headers.referer ?? null });
  if (link === 'other' || !(source in full)) return text(res, 'no such list\n', 404);
  if (link === 'one' && mode.old !== 'ok') return text(res, 'that link has ended\n', 403);
  counts[source] = (counts[source] ?? 0) + 1;
  const good = `${full[source].join('\n')}\n`;
  const half = good.slice(0, -7);
  const kind = mode[source];
  switch (kind) {
    case 'ok': return text(res, good);
    case 'a': return text(res, `${line('a')}\n`);
    case 'more': return text(res, `${good}nobody.kage.test:3128:nobody:nothing\n`);
    // The server's words repeat the link: none of them may reach a log.
    case '500': case '403': return text(res, `no: ${req.url}\n`, Number(kind));
    case 'redirect': return text(res, '', 302, { location: req.url.replace(`/${source}/`, '/elsewhere/') });
    case 'reset': return req.socket.destroy();
    case 'hang': return undefined;
    case 'html': return text(res, `<html><body>Maintenance. You asked for ${req.url}</body></html>\n`);
    case 'empty': return text(res, '');
    case '429long': return text(res, 'slow down\n', 429, { 'retry-after': '600' });
    // No length, and the connection's end in the middle of a password.
    case 'cutnone': return req.socket.end(`HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n${half}`);
    // A length that the answer does not reach.
    case 'cutlen': return req.socket.end(`HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: ${good.length}\r\nConnection: close\r\n\r\n${half}`);
    default: return text(res, 'no such mode\n', 500);
  }
}

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  if (url.pathname === '/__mode') {
    mode = { first: 'ok', second: 'ok', old: 'ok', ...Object.fromEntries(url.searchParams) };
    asked = [];
    counts = {};
    return text(res, 'ok');
  }
  return text(res, JSON.stringify(asked));
}).listen(8080, () => https.createServer({ cert: CERT, key: KEY }, list).listen(443, () => console.log('listening')));
JS
} > "${work}/site.mjs"

set_mode() { [ "$(get "http://try-a.test:8080/__mode?$1")" = ok ] || { _bench "the list server took no mode"; finish; }; }
vendor_log() { get "http://try-a.test:8080/__log"; }
times_asked() { vendor_log | jq --arg source "$1" '[.[] | select(.source == $source)] | length'; }

# write_sources <path token> <query token> <name ...>: in place, so that the
# mounted file is the same one.
write_sources() {
    local path="$1" query="$2" name
    shift 2
    {
        echo "sources:"
        for name in "$@"; do
            printf '  - name: %s\n    url: https://try-a.test/%s/%s/list?t=%s\n    country: DE\n' "${name}" "${path}" "${name}" "${query}"
        done
    } | sudo tee "${work}/sources.yaml" > /dev/null
}

# --- what Kage says -------------------------------------------------------

admin_get() {
    call GET "$1" '' "$(admin)"
    printf '%s\n' "${BODY}" >> "${work}/all-api.txt"
}
ids() { admin_get /v1/admin/proxies; value '[.proxies[].id] | sort | join(" ")'; }
live() { admin_get /v1/admin/proxies; value '.proxies | length'; }
live_is() { [ "$(live)" = "$1" ]; }
personas() { cli persona list --json < /dev/null 2> /dev/null | jq --raw-output '[.personas[].id] | sort | join(" ")'; }
RC=0
# run_cli <args ...>: leaves RC, cli.out and cli.err.
run_cli() {
    cli "$@" < /dev/null > "${work}/cli.out" 2> "${work}/cli.err"
    RC=$?
    cat "${work}/cli.out" "${work}/cli.err" >> "${work}/all-cli.txt"
}
said() { sed --quiet '/^Error/,$p' "${work}/cli.err" | tr '\n' ' ' | tr -s ' '; }
out() { jq --compact-output "$1" "${work}/cli.out" 2> /dev/null; }
failed_rows() { sql "SELECT count(*) FROM health_events WHERE kind='provider_sync_failed'"; }
suspect_rows() { sql "SELECT count(*) FROM health_events WHERE kind='provider_list_suspect'"; }
last_failed() { sql "SELECT severity, details FROM health_events WHERE kind='provider_sync_failed' ORDER BY at DESC LIMIT 1"; }
read_page() { # <level> <when>
    fetch "${SITE}/landing" "$1"
    printf '%s\n' "${BODY}" >> "${work}/all-api.txt"
    ck "a page is read at level $1 ${2}" "outcome ok" "HTTP ${STATUS} $(value '.outcome + " " + (.code // "")')" test "$(value .outcome)" = ok
}

# --- A. the list is chosen ------------------------------------------------

echo "==> A: a list at a URL is chosen"
up QA_PERSONAS=0 KAGE__PROXIES__STATIC_LIST= || exit 3
start="$(live)"
ck "without a list the pool is empty" 0 "${start}" test "${start}" = 0

serve try-a.test "${work}/site.mjs" "${path_one}" "${query_one}" "${path_two}" "${query_two}" || exit 3
write_sources "${path_one}" "${query_one}" first second
sudo chown 65532 "${work}/sources.yaml"
sudo chmod 0400 "${work}/sources.yaml"
jq --null-input --arg ca "${work}/ca.pem" \
    '{services: {kage: {environment: {KAGE__HTTP__CA_FILE: "/run/try/ca.pem"}, volumes: [$ca + ":/run/try/ca.pem:ro"]}}}' \
    > "$(run_dir)/overlay-95-ca.yaml"
setting "KAGE_LIST_SOURCES_FILE=${work}/sources.yaml" RUST_LOG=debug KAGE__LIST_URL__TIMEOUT=5s KAGE__PROXIES__SYNC_INTERVAL=1h
recreate kage || { fail "00 kage starts with the sources file as the runbook has it"; klog kage | hide | tail -n 30; finish; }
must ready 240 3

admin_get /v1/admin/proxies
view="${BODY}"
got="$(value '[.proxies[] | {provider, host, declared, country, state}]')"
ck "the three proxies of the two lists are in the pool" "3, provider list_url, declared, DE" "${got}" \
    test "$(value '[.proxies[] | select(.provider == "list_url" and .declared and .country == "DE")] | length')" = 3
ck "the answer has no user name and no password" "neither" "$(grep --only-matching --extended-regexp 'provider-[abc]|e2e-only-[abc]' <<< "${view}" | head -n 3)" \
    lacks "${view}" 'provider-[abc]|e2e-only-[abc]'
asked_first="$(times_asked first)" asked_second="$(times_asked second)"
ck "each source was asked at the start" "once each" "first ${asked_first}, second ${asked_second}" \
    test "${asked_first},${asked_second}" = "1,1"
got="$(vendor_log | jq --compact-output '[.[] | {agent, referer}] | unique')"
ck "the client names itself and sends no referer" "kage/..., no referer" "${got}" \
    test "$(vendor_log | jq 'length > 0 and all(.[]; (.agent | startswith("kage/")) and .referer == null)')" = true
read_page 0 "after the choice"
read_page 2 "after the choice"

run_cli config check
text="$(cat "${work}/cli.out")"
ck "config check exits 0" 0 "${RC} $(said)" test "${RC}" = 0
ck "config check says list_url is in force" "proxies.provider list_url" "$(out .proxies.provider)" test "$(out .proxies.provider)" = '"list_url"'
ck "config check names both sources and what they declare" "first and second, DE" "$(out .proxies.list_sources)" \
    test "$(out '[.proxies.list_sources[] | .name + " " + .country]')" = '["first DE","second DE"]'
ck "config check shows no URL" "no try-a.test, no link" "$(grep -i -m 3 'try-a\|opener' <<< "${text}")" lacks "${text}" 'try-a\.test|opener054'

run_cli proxy list
text="$(cat "${work}/cli.out")"
ck "proxy list ends with the provider" "provider: list_url (lists only; ...)" "$(tail -n 2 <<< "${text}")" has "${text}" 'provider: list_url \(lists only'
run_cli proxy list --sync --json
ck "proxy list --sync finds nothing new" "listed 3, added 0, updated 0, retired 0" "rc ${RC} $(out .sync) $(said)" \
    test "$(out '.sync | [.listed, .added, .updated, .retired]')" = '[3,0,0,0]'
run_cli proxy health --json
ck "proxy health finds them live" "3 live, 0 dead" "rc ${RC} $(out '{live, dead}') $(said)" test "$(out '[.live, .dead]')" = '[3,0]'

ids0="$(ids)"
personas0="$(personas)"

# --- B. the source fails, and is cut --------------------------------------

echo "==> B: the source fails, syncs by hand"
# fails <source> <mode> <what the error must say> <requests> <what>
fails() {
    local source="$1" how="$2" kind="$3" times="$4" what="$5" error asked now
    # The other list offers one proxy more: nothing of it may be taken while
    # this one fails.
    if [ "${source}" = second ]; then set_mode "second=${how}&first=more"; else set_mode "first=${how}"; fi
    run_cli proxy list --sync
    error="$(said)"
    asked="$(times_asked "${source}")"
    now="$(ids)"
    ck "${what}: the sync fails and names source and kind" "exit not 0, 'list ${source}', ${kind}" "rc ${RC}: ${error}" \
        eval "[ ${RC} != 0 ] && has \"\${error}\" 'list ${source}' && has \"\${error}\" '${kind}'"
    ck "${what}: requests to the source" "${times}" "${asked}" test "${asked}" = "${times}"
    ck "${what}: the pool keeps what it has, and takes nothing" "the same 3 ids" "$(wc -w <<< "${now}") ids" test "${now}" = "${ids0}"
}
before="$(failed_rows)"
fails second 500 '500' 3 "a server error"
got="$(last_failed)"
ck "the failure is a health event" "one more provider_sync_failed, warning, names the list second" "$(failed_rows) rows (was ${before}): ${got}" \
    eval "[ \"\$(failed_rows)\" = $((before + 1)) ] && has \"\${got}\" '^warning.*list second'"
read_page 0 "while a source fails"
fails second 403 '403' 1 "a link that is refused"
fails second redirect 'redirect' 1 "a redirect"
got="$(times_asked elsewhere)"
ck "the redirect was not followed" 0 "${got}" test "${got}" = 0
fails second reset 'request failed|connection' 3 "a connection that breaks"
fails second hang 'timeout' 3 "a silent source"
fails second 429long 'rate limit' 1 "a 429 that asks for 10 minutes"
fails second html 'line 1' 1 "a web page instead of a list"
fails second empty 'no proxy' 1 "an empty list"
got="$(sql "SELECT kind FROM health_events WHERE kind LIKE 'provider%' ORDER BY at DESC LIMIT 1")"
ck "an empty answer of a source is a failed source" "provider_sync_failed (spec 7.1)" "${got}" test "${got}" = provider_sync_failed
fails first cutnone 'may be cut' 1 "cut, no length, no line break"
fails first cutlen 'cut|request failed|connection' 3 "cut short of its length"
run_cli proxy health --no-sync --json
ck "no half password was taken" "3 live, 0 dead" "$(out '{live, dead}')" test "$(out '[.live, .dead]')" = '[3,0]'

set_mode "second=500"
run_cli proxy list
ck "proxy list without a sync still answers while a source fails" "exit 0, 3 proxies" "rc ${RC}: $(tail -n 4 "${work}/cli.out")" \
    eval "[ ${RC} = 0 ] && has \"\$(cat '${work}/cli.out')\" 'provider: list_url'"
run_cli proxy retire
ck "nothing can be retired while a list cannot be read" "says so, no URL" "rc ${RC}: $(cat "${work}/cli.out") $(said)" \
    eval "has \"\$(cat '${work}/cli.out' '${work}/cli.err')\" 'cannot be read'"

# --- C. it comes back -----------------------------------------------------

echo "==> C: the source comes back"
set_mode "first=ok&second=ok"
run_cli proxy list --sync --json
ck "the next sync succeeds and changes nothing" "listed 3, added 0, updated 0, retired 0, not suspect" "rc ${RC} $(out .sync) $(said)" \
    test "$(out '.sync | [.listed, .added, .updated, .retired, .suspect]')" = '[3,0,0,0,false]'
now="$(ids)"
ck "the same proxies" "the ids of before" "$(wc -w <<< "${now}") ids" test "${now}" = "${ids0}"
now="$(personas)"
ck "the same personas" "the ids of before" "$(wc -w <<< "${now}") ids" test "${now}" = "${personas0}"

# --- D. a new link --------------------------------------------------------

echo "==> D: the vendor gives a new link"
write_sources "${path_two}" "${query_two}" first second
set_mode "old=ended"
svc restart kage > /dev/null 2>&1
new_link_asked() { [ "$(vendor_log | jq '[.[] | select(.link == "two")] | length')" -ge 2 ]; }
until_true 120 "the restarted server asked both new links" new_link_asked
got="$(vendor_log | jq --compact-output '[.[] | {source, link}] | unique')"
ck "after the restart only the new link is asked" "link two only" "${got}" \
    test "$(vendor_log | jq '[.[] | select(.link != "two")] | length')" = 0
must ready 240 3
run_cli proxy list --sync --json
now="$(ids)"
ck "the new link loses nothing" "listed 3, retired 0, the same ids" "rc ${RC} $(out .sync) $(said)" \
    eval "[ '$(out '.sync | [.listed, .added, .retired]')' = '[3,0,0]' ] && [ '${now}' = '${ids0}' ]"

# --- F. the server's own syncs, the source away across a restart ----------

echo "==> F: the source is away, the server restarts and goes on"
docker stop "${vendor}" > /dev/null
before="$(failed_rows)"
setting KAGE__PROXIES__SYNC_INTERVAL=20s
recreate kage || { fail "kage starts while its source is away"; klog kage | hide | tail -n 30; finish; }
must ready 240 3
sync_failures() { klog kage | grep --count 'cannot sync the proxy pool'; }
failures_at_least() { [ "$(sync_failures)" -ge "$1" ]; }
until_true 400 "four syncs of the server failed" failures_at_least 4
now="$(ids)"
ck "after four failed syncs and a restart the pool is whole" "the same 3 ids" "$(sync_failures) failed syncs, $(wc -w <<< "${now}") ids" test "${now}" = "${ids0}"
now="$(personas)"
ck "and so are the personas" "the ids of before" "$(wc -w <<< "${now}") ids" test "${now}" = "${personas0}"
rows="$(failed_rows)"
got="$(last_failed)"
ck "the server tells the episode once" "one new provider_sync_failed" "$((rows - before)) new: ${got}" test "${rows}" = "$((before + 1))"
ck "the event names the source and the kind" "'list first', connection failed" "${got}" has "${got}" 'list first.*connection failed'
got="$(klog kage | grep -m 1 'cannot sync the proxy pool')"
ck "the log says which source" "'list first'" "${got}" has "${got}" 'list first'
read_page 0 "while the source is away"
read_page 2 "while the source is away"

docker start "${vendor}" > /dev/null
both_asked() { [ "$(times_asked first)" -ge 1 ] && [ "$(times_asked second)" -ge 1 ]; }
until_true 200 "the server read both lists again" both_asked
sleep 5
now="$(ids)"
ck "it comes back and nothing changed" "the same 3 ids" "$(wc -w <<< "${now}") ids" test "${now}" = "${ids0}"
set_mode "second=500"
second_episode() { [ "$(failed_rows)" -ge "$((before + 2))" ]; }
until_true 200 "a second failure is told" second_episode
rows="$(failed_rows)"
ck "a later failure is a new episode" "a second provider_sync_failed" "$((rows - before)) new since the stop" test "${rows}" = "$((before + 2))"

echo "==> F: a list shorter by less than half"
set_mode "first=a"
first_asked() { [ "$(times_asked first)" -ge "$1" ]; }
until_true 100 "one sync saw the shorter list" first_asked 1
sleep 3
asked="$(times_asked first)" count="$(live)"
ck "the first sync without it retires nothing" "3 live after sync 1" "${count} live after ${asked}" test "${count}" = 3
until_true 200 "the proxy that went is retired" live_is 2
asked="$(times_asked first)"
admin_get '/v1/admin/proxies?all=true'
got="$(value '[.proxies[] | select(.retired_at != null) | .host]')"
ck "after three syncs the one that went is retired" "proxy-b retired after 3 syncs" "${got} after ${asked} syncs" \
    eval "[ '$(value '[.proxies[] | select(.retired_at != null) | .host] | join(",")')' = proxy-b ] && [ ${asked} -ge 3 ]"
set_mode "first=ok"
until_true 200 "it is adopted again" live_is 3
must ready 240 3

# --- E. a source is taken out ---------------------------------------------

echo "==> E: a source is taken out: what is left is less than half"
ids1="$(ids)"
before="$(suspect_rows)"
write_sources "${path_two}" "${query_two}" second
set_mode "second=ok"
setting KAGE__PROXIES__SYNC_INTERVAL=1h
recreate kage || { fail "kage starts with one source taken out"; finish; }
suspected() { [ "$(suspect_rows)" -gt "${before}" ]; }
until_true 150 "the shorter list is doubted" suspected
now="$(ids)"
got="$(sql "SELECT severity, details FROM health_events WHERE kind='provider_list_suspect' ORDER BY at DESC LIMIT 1")"
ck "1 of 3 listed is not believed" "provider_list_suspect critical, the same 3 ids" "${got}; $(wc -w <<< "${now}") ids" \
    eval "has \"\${got}\" '^critical' && [ '${now}' = '${ids1}' ]"
run_cli proxy list --sync --json
ck "proxy list --sync says it retired nothing" "suspect, gone 2, retired 0" "rc ${RC} $(out .sync) $(said)" \
    test "$(out '.sync | [.suspect, .gone, .retired]')" = '[true,2,0]'
run_cli proxy retire --json
ck "proxy retire shows the two and changes nothing" "2 shown, 3 live" "rc ${RC} $(out '[.proxies[].host]') $(said)" \
    test "$(out '.proxies | length'),$(live)" = "2,3"
run_cli proxy retire --confirm 1
count="$(live)"
ck "a wrong number is refused" "exit not 0, 3 live" "rc ${RC}, ${count} live: $(said)" eval "[ ${RC} != 0 ] && [ ${count} = 3 ]"
run_cli proxy retire --confirm 2
count="$(live)"
ck "the right number retires them" "exit 0, 1 live" "rc ${RC}, ${count} live: $(said)" test "${RC},${count}" = "0,1"
run_cli proxy list --sync --json
ck "the next sync believes the list" "not suspect, listed 1" "rc ${RC} $(out .sync) $(said)" test "$(out '.sync | [.suspect, .listed]')" = '[false,1]'

# --- H. the URL is nowhere ------------------------------------------------

echo "==> H: the URL in no log and no answer"
for path in '/v1/admin/proxies?all=true' /v1/admin/pool /v1/admin/personas /v1/admin/audit /readyz /metrics; do
    admin_get "${path}"
done
for service in kage migrate browser-chromium browser-firefox proxy-a proxy-b proxy-c postgres fixture responder world; do
    echo "== ${service}"
    klog "${service}"
done > "${work}/all-logs.txt"
dc exec -T postgres pg_dump --username kage --data-only kage < /dev/null > "${work}/database.sql" 2> /dev/null

ck "the logs searched are kage's, at debug" "the pool's line and DEBUG lines" "$(grep -c DEBUG "${work}/all-logs.txt") DEBUG lines" \
    eval "grep --quiet 'proxy pool configured' '${work}/all-logs.txt' && grep --quiet DEBUG '${work}/all-logs.txt'"
ck "the database was read" "health_events in the dump" "$(wc -l < "${work}/database.sql") lines" grep --quiet health_events "${work}/database.sql"
# clean <what> <file or folder ...>: none of the four parts of the links.
clean_of_links() {
    local what="$1" found
    shift
    found="$(grep --recursive --no-filename --fixed-strings -e "${path_one}" -e "${path_two}" -e "${query_one}" -e "${query_two}" "$@" 2> /dev/null)"
    ck "${what}" "no line with a part of a link" "$(grep -c . <<< "${found}") lines; first: ${found:0:2000}" test -z "${found}"
}
clean_of_links "no log of any service has the URL" "${work}/all-logs.txt"
clean_of_links "no log kept from a container before has it" "${OUT}"
clean_of_links "no output of a command has it" "${work}/all-cli.txt"
clean_of_links "no answer of the API has it" "${work}/all-api.txt"
clean_of_links "the database does not hold it" "${work}/database.sql"
note "lines that name the vendor's host: logs $(grep -c 'try-a\.test' "${work}/all-logs.txt"), commands $(grep -c 'try-a\.test' "${work}/all-cli.txt"), answers $(grep -c 'try-a\.test' "${work}/all-api.txt"), database $(grep -c 'try-a\.test' "${work}/database.sql")"
grep -h 'try-a\.test' "${work}/all-logs.txt" "${work}/all-cli.txt" "${work}/all-api.txt" "${work}/database.sql" | hide | head -n 5 | cut -c 1-300
finish
