#!/usr/bin/env bash
# try: a declared list file edited while Kage runs, one edit after another: who keeps a persona, what alerts, what a fetch does
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# The list's folder is outside OUT: it holds logins. A folder and not a file is
# mounted, so that a file that is removed, or renamed into place, is seen.
TMP="$(mktemp --directory /tmp/qa3-075.XXXXXX)"
LISTS="${TMP}/list"
mkdir "${LISTS}"
chmod 755 "${TMP}" "${LISTS}"
cleanup() {
    # What the vendor's proxy saw holds no password: kept with the log.
    docker logs "qa3-${WORLD}-try-a.test" > "${OUT}/vendor.log" 2>&1
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${TMP}"
}
trap cleanup EXIT

word() { echo "$1$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
# write_list <text>: the file, whole, in one rename.
write_list() {
    printf '%s\n' "$1" > "${LISTS}/.new"
    chmod 644 "${LISTS}/.new"
    mv "${LISTS}/.new" "${LISTS}/proxies.txt"
}

# --- the entries ------------------------------------------------------------

P1="$(word pa)"
P2="$(word pb)"
D_PASS="${P1}"
D_EXTRA=''
world_yaml() {
    local x
    for x in "$@"; do
        echo "  - {host: proxy-${x}, port: 3128, username: provider-${x}, password: e2e-only-${x}, country: DE}"
    done
}
world_lines() {
    local x
    for x in a b c; do echo "proxy-${x}:3128:provider-${x}:e2e-only-${x}:DE"; done
}
d_yaml() { echo "  - {host: try-a.test, port: 8080, username: vendor, password: ${D_PASS}, country: AT${D_EXTRA}}"; }
good() {
    echo "proxies:"
    world_yaml a b c
    d_yaml
}

write_list "$(echo "proxies:"; world_yaml a b c)"

cat > "${TMP}/overlay.yaml" << EOF
services:
  kage:
    environment:
      KAGE__PROXIES__STATIC_LIST: ""
      KAGE__PROXIES__STATIC_LIST_FILE: /etc/kage/list/proxies.txt
    volumes:
      - ${LISTS}:/etc/kage/list:ro
EOF

# The vendor's proxy of the try: its password can be changed while it runs, and
# it says for every request which password came (by its number, never itself).
cat > "${TMP}/proxy.mjs" << 'EOF'
import http from 'node:http';
import net from 'node:net';

const [first, second] = process.argv.slice(2);
const basic = (pass) => `Basic ${Buffer.from(`vendor:${pass}`).toString('base64')}`;
let current = first;
const allowed = new Set(['world.kage.test:8089', 'fixture.kage.test:8088', 'qa.kage.test:8091']);
for (const x of 'abcdef') allowed.add(`page-${x}.test:8091`);
const label = (header) =>
  header === undefined ? 'none' : header === basic(first) ? 'p1' : header === basic(second) ? 'p2' : 'other';
const say = (method, target, header) => console.log(`SAW ${method} ${target} ${label(header)}`);

const server = http.createServer((req, res) => {
  if ((req.url ?? '').startsWith('/')) {
    if (req.url === '/__second') current = second;
    res.writeHead(200).end('ok');
    return;
  }
  const url = new URL(req.url);
  say(req.method, req.url, req.headers['proxy-authorization']);
  if (req.headers['proxy-authorization'] !== basic(current)) {
    res.writeHead(407, { 'proxy-authenticate': 'Basic realm="vendor"', connection: 'close' }).end();
    return;
  }
  if (!allowed.has(`${url.hostname}:${url.port || '80'}`)) {
    res.writeHead(403, { connection: 'close' }).end();
    return;
  }
  const headers = { ...req.headers };
  delete headers['proxy-authorization'];
  delete headers['proxy-connection'];
  const upstream = http.request(
    { host: url.hostname, port: Number(url.port || 80), method: req.method, path: url.pathname + url.search, headers },
    (answer) => {
      res.writeHead(answer.statusCode ?? 502, answer.rawHeaders);
      answer.pipe(res);
    },
  );
  upstream.on('error', () => {
    if (!res.headersSent) res.writeHead(502);
    res.end();
  });
  req.pipe(upstream);
});
server.on('connect', (req, socket, head) => {
  const target = req.url ?? '';
  socket.on('error', () => {});
  say('CONNECT', target, req.headers['proxy-authorization']);
  if (req.headers['proxy-authorization'] !== basic(current)) {
    socket.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="vendor"\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  if (!allowed.has(target)) {
    socket.end('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  const [host, port] = target.split(':');
  const upstream = net.connect(Number(port), host, () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on('error', () => socket.end());
  socket.on('error', () => upstream.destroy());
});
server.listen(8080, '0.0.0.0', () => console.log('listening'));
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
EOF

# --- what is asked ----------------------------------------------------------

ok_syncs() { klog kage | grep -c 'proxy pool synced with the provider'; }
bad_syncs() { klog kage | grep -c 'cannot sync the proxy pool'; }
alerts() { klog kage | grep -c "\"alert\":\"$1\""; }
gone_count() { klog kage | grep -c 'entries are gone from the proxy list'; }
# gone_since <n>: "retired" of every sync that missed entries, after the first n.
gone_since() { klog kage | grep 'entries are gone from the proxy list' | tail -n "+$(($1 + 1))" | jq -r '(.fields // .).retired' | tr '\n' ' '; }
_ge() { [ "$("$1")" -ge "$2" ]; }
more_ok() {
    local want=$(($(ok_syncs) + $1))
    must until_true 180 "$1 more syncs that read the list" _ge ok_syncs "${want}"
}
# read_or_refused <n>: n more syncs, whether they read the file or not.
_either() { echo $(($(ok_syncs) + $(bad_syncs))); }
read_or_refused() {
    local want=$(($(_either) + $1))
    must until_true 180 "$1 more syncs, read or refused" _ge _either "${want}"
}
events() { sql "SELECT count(*) FROM health_events WHERE kind='$1'"; }

snapshot() {
    call GET '/v1/admin/proxies?all=true' '' "$(admin)"
    PX="${BODY}"
    call GET '/v1/admin/personas?all=true' '' "$(admin)"
    PE="${BODY}"
}
# who: every live proxy with its live persona.
who() {
    jq -cn --argjson px "${PX}" --argjson pe "${PE}" '[$px.proxies[] | select(.state != "retired") | . as $p
        | {host: $p.host, proxy: $p.id, persona: ([$pe.personas[] | select(.proxy_id == $p.id and .state != "retired") | .id] | join(","))}] | sort_by(.host)'
}
others() { who | jq -c '[.[] | select(.host != "try-a.test")]'; }
d_proxy() { jq -r '[.proxies[] | select(.host == "try-a.test" and .state != "retired") | .id] | first // ""' <<< "${PX}"; }
d_persona() { jq -r --arg p "$(d_proxy)" '[.personas[] | select(.proxy_id == $p and .state != "retired") | .id] | first // ""' <<< "${PE}"; }
persona() { jq -r --arg id "$1" ".personas[] | select(.id == \$id) | $2" <<< "${PE}"; }
proxy() { jq -r --arg id "$1" ".proxies[] | select(.id == \$id) | $2" <<< "${PX}"; }
# d_ready [not this persona]
d_ready() {
    snapshot
    local p
    p="$(d_persona)"
    [ -n "$p" ] && [ "$p" != "${1:-}" ] && [ "$(persona "$p" .ready)" = true ] && [ "$(persona "$p" .state)" = active ]
}
# The last probe passed and the proxy is usable (a lookup places it in Germany,
# whatever it is declared, so it may be degraded).
d_healthy() {
    snapshot
    [ "$(proxy "$(d_proxy)" '.last_health.reachable == true and (.state == "healthy" or .state == "degraded")')" = true ]
}

HTML='<!doctype html><html><head><title>A page</title></head><body><h1>A page</h1><p>An ordinary page with a few words of plain text, so that it reads as a page and as nothing else.</p></body></html>'
# read_at <path> [cookie the site sets]: level 1 by the one persona of Austria.
read_at() {
    local headers='{"content-type":"text/html; charset=utf-8"}'
    if [ -n "${2:-}" ]; then
        headers="$(jq -cn --arg c "sid=$2; Path=/; Max-Age=3600" '{"content-type":"text/html; charset=utf-8","set-cookie":$c}')"
    fi
    page "$(jq -cn --arg p "$1" --arg b "${HTML}" --argjson h "${headers}" '{host: "page-a.test", path: $p, headers: $h, body: $b}')"
    CALL_LIMIT=90 fetch "http://page-a.test:8091$1" 1 '"persona":{"countries":["AT"]}'
}
# The public API names a persona by a handle of its own, never by the admin
# API's id: H is the handle of the persona now on the added entry, taken from a
# fetch that the vendor's proxy saw.
H=''
answer_of() { value '"\(.outcome) \(.status) \(.persona.id) \(.persona.country)"'; }
read_ok() { equal "$1" "$(answer_of)" "ok 200 ${H} AT"; }
# read_new <what>: the last fetch was answered by a persona of Austria that no
# read before it was.
read_new() {
    local before="${H}"
    H="$(value '.persona.id // ""')"
    equal "$1" "$(value '"\(.outcome) \(.status) \(.persona.country)"') $([ -n "${H}" ] && [ "${H}" != "${before}" ] && echo new || echo not-new)" "ok 200 AT new"
}
# sent <path> <cookie>: did the site get that cookie with that request?
sent() {
    jq -r --arg p "$1" --arg c "sid=$2" '[.[] | select(.url == $p)] | if length == 0 then "not asked"
        elif (last.headers.cookie // "" | contains($c)) then "yes" else "no" end' <<< "$(pages_seen)"
}
# vendor <extended regex>: lines of the try's proxy.
vendor() { served try-a.test | grep -cE "$1"; }
by_vendor() { vendor "^SAW GET http://page-a.test:8091$1 $2\$"; }
_vendor_p2() { vendor ' p2$'; }

# --- 0. the world, on the file ----------------------------------------------

up "--overlay=${TMP}/overlay.yaml" \
    KAGE__PROXIES__SYNC_INTERVAL=15s \
    KAGE__PROXIES__HEALTH__INTERVAL=10s \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' \
    RUST_LOG=info,kage_proxy=debug || exit 3

snapshot
must equal "control: three proxies of the file, each with a persona" \
    "$(who | jq -r '[.[] | select(.persona != "") | .host] | join(" ")')" "proxy-a proxy-b proxy-c"
FIRST="$(who)"
# A request's countries are only a preference (openapi.json, PersonaHints); a
# site's are a condition (spec 8.2). With it, page-a.test is for the added
# entry alone, and nobody else ever reads it.
must equal "control: page-a.test is for personas of Austria only" \
    "$(add_rules <<< '  page-a.test: { countries: [AT] }')" "HTTP 200"

# --- 1. an entry added ------------------------------------------------------

note "1. an entry added"
serve try-a.test "${TMP}/proxy.mjs" "${P1}" "${P2}" || exit 3
write_list "$(good)"
must until_true 180 "the added entry has a healthy proxy and a ready persona" d_ready
must until_true 60 "the added proxy is healthy" d_healthy
DX="$(d_proxy)" DP="$(d_persona)"
equal "added: the other three kept proxy and persona" "$(others)" "${FIRST}"
C1="$(word c1)"
read_at /s1 "${C1}"
read_new "added: a fetch is read by the new persona"
equal "added: the new proxy saw that request, with its password" "$([ "$(by_vendor /s1 p1)" -ge 1 ] && echo yes)" yes
read_at /s1b
must equal "control: the persona keeps the site's cookie and sends it back" "$(sent /s1b "${C1}")" yes
snapshot
FOUR="$(who)"

# --- 2. two entries swapped -------------------------------------------------

note "2. the order of the entries changed"
added="$(events proxy_added)" updated="$(events proxy_updated)" retired="$(events persona_retired)"
write_list "$(echo "proxies:"; d_yaml; world_yaml c b a)"
more_ok 3
snapshot
equal "swapped: every proxy and persona is the same" "$(who)" "${FOUR}"
equal "swapped: no proxy added or updated, no persona retired" \
    "$(events proxy_added) $(events proxy_updated) $(events persona_retired)" "${added} ${updated} ${retired}"
read_at /s2
read_ok "swapped: a fetch is read as before"
equal "swapped: with the cookie" "$(sent /s2 "${C1}")" yes

# --- 3. a password changed --------------------------------------------------

note "3. the vendor changes a password, and the file follows"
must equal "control: the vendor's proxy takes the second password now" "$(get http://try-a.test:8080/__second)" ok
D_PASS="${P2}"
write_list "$(good)"
more_ok 2
must until_true 150 "the proxy with the new password is healthy" d_healthy
must until_true 60 "its persona is ready" d_ready
equal "password: every proxy and persona is the same" "$(who)" "${FOUR}"
equal "password: the change was taken over" "$([ "$(events proxy_updated)" -gt "${updated}" ] && echo yes)" yes
read_at /s3
read_ok "password: a fetch is read through the proxy"
equal "password: that request came with the new password" "$([ "$(by_vendor /s3 p2)" -ge 1 ] && echo yes)" yes
equal "password: with the cookie" "$(sent /s3 "${C1}")" yes
old="$(vendor ' p1$')" new="$(vendor ' p2$')"
more_ok 2
must until_true 30 "control: the proxy is still asked" _ge _vendor_p2 $((new + 1))
equal "password: nothing comes with the old one any more" "$(vendor ' p1$')" "${old}"

# --- 4. another time zone ---------------------------------------------------

note "4. a time zone declared: the persona follows"
geo="$(events persona_geo_updated)"
D_EXTRA=', timezone: Europe/Zurich'
write_list "$(good)"
more_ok 2
_zone() {
    snapshot
    [ "$(persona "${DP}" .timezone)" = Europe/Zurich ]
}
until_true 60 "the persona has the declared zone" _zone
equal "zone: the persona has it" "$(persona "${DP}" .timezone)" Europe/Zurich
equal "zone: the same persona, active, not cooling" "$(who) $(persona "${DP}" .state)" "${FOUR} active"
equal "zone: it was said (persona_geo_updated)" "$([ "$(events persona_geo_updated)" -gt "${geo}" ] && echo yes)" yes
read_at /s4
read_ok "zone: a fetch is read by it"
equal "zone: with the cookie" "$(sent /s4 "${C1}")" yes

# --- 5. another language ----------------------------------------------------

note "5. the locale changed to another language: a new persona"
OLD_DP="${DP}"
D_EXTRA=', timezone: Europe/Zurich, locale: en-AT'
write_list "$(good)"
more_ok 2
must until_true 180 "a new persona is ready on the entry" d_ready "${OLD_DP}"
DP="$(d_persona)"
equal "locale: the proxy is the same one" "$(d_proxy)" "${DX}"
equal "locale: the other three kept proxy and persona" "$(others)" "${FIRST}"
equal "locale: the old persona is retired as declaration_changed" \
    "$(persona "${OLD_DP}" '.state + " " + .retire_reason')" "retired declaration_changed"
equal "locale: the new one speaks it" "$(persona "${DP}" '.locale + " " + .languages[0][0:2]')" "en-AT en"
read_at /s5
read_new "locale: a fetch is read by the new persona"
equal "locale: through the entry's proxy" "$([ "$(by_vendor /s5 p2)" -ge 1 ] && echo yes)" yes
equal "locale: without the old persona's cookie" "$(sent /s5 "${C1}")" no
C2="$(word c2)"
read_at /s5b "${C2}"
read_at /s5c
equal "control: the new persona keeps a cookie of its own" "$(sent /s5c "${C2}")" yes
snapshot
FOUR="$(who)"

# --- 6. the file broken -----------------------------------------------------

note "6. the file broken, in ways an operator breaks it, and mended after each"
# broken <name> <canary> <text>
broken() {
    local name="$1" canary="$2" text="$3" said before refused out code
    before="$(alerts static_list_invalid)" refused="$(bad_syncs)"
    write_list "${text}"
    must until_true 120 "${name}: two syncs refused the file" _ge bad_syncs $((refused + 2))
    snapshot
    equal "${name}: every proxy and persona is the same" "$(who)" "${FOUR}"
    equal "${name}: static_list_invalid was raised once" "$(($(alerts static_list_invalid) - before))" 1
    said="$(klog kage | grep '"alert":"static_list_invalid"' | tail -n 1 | jq -r '(.fields // .).details | fromjson | .error')"
    note "${name}: the alert says: ${said//${canary}/<CANARY>}"
    equal "${name}: the alert names the entry" "$(grep -cE '(line|entry) [0-9]+' <<< "${said}")" 1
    equal "${name}: the server's log never has the content" "$(klog kage | grep -cF "${canary}")" 0
    out="$(cli proxy list --sync 2>&1)" code=$?
    equal "${name}: kage proxy list --sync refuses it" "$([ "${code}" -ne 0 ] && echo yes)" yes
    equal "${name}: and shows none of the content" "$(grep -cF "${canary}" <<< "${out}")" 0
    out="$(cli config check 2>&1)" code=$?
    equal "${name}: kage config check refuses it" "$([ "${code}" -ne 0 ] && echo yes)" yes
    equal "${name}: and shows none of the content" "$(grep -cF "${canary}" <<< "${out}")" 0
    equal "${name}: the server stays healthy" "$(healthy kage && echo yes)" yes
    read_at "/broken-${name}"
    read_ok "${name}: a fetch meanwhile is read as before"
    equal "${name}: with the cookie" "$(sent "/broken-${name}" "${C2}")" yes
    write_list "$(good)"
    more_ok 2
}
K="$(word k1)"
broken half-login "$K" "$(world_lines; echo "try-a.test:8080:${K}")"
K="$(word k2)"
broken colon-in-password "$K" "$(world_lines; echo "try-a.test:8080:vendor:ab:${K}")"
K="$(word k3)"
broken lines-in-yaml "$K" "$(echo "proxies:"; world_yaml a b c; echo "  - try-a.test:8080:vendor:${K}:AT:en-AT")"
K="$(word k4)"
broken port-and-password "$K" "$(echo "proxies:"; world_yaml a b c; echo "  - {host: try-a.test, port: ${K}, username: vendor, password: 8080, country: AT}")"
K="$(word k5)"
broken open-quote "$K" "$(echo "proxies:"; world_yaml a b c; echo "  - {host: try-a.test, port: 8080, username: vendor, password: \"${K}, country: AT}")"
K="$(word k6)"
broken mistyped-key "$K" "$(echo "proxies:"; world_yaml a b c; echo "  - {host: try-a.test, port: 8080, username: vendor, passwrod: ${K}, country: AT}")"
snapshot
equal "mended: every proxy and persona is the same" "$(who)" "${FOUR}"

# --- 7. the file emptied ----------------------------------------------------

note "7. the file emptied: cut to nothing, then only a comment"
# emptied <name> <text>
emptied() {
    local name="$1" out
    if [ -n "$2" ]; then write_list "$2"; else
        : > "${LISTS}/.new"
        chmod 644 "${LISTS}/.new"
        mv "${LISTS}/.new" "${LISTS}/proxies.txt"
    fi
    more_ok 5
    snapshot
    equal "${name}: nothing was retired after five syncs" "$(who)" "${FOUR}"
    read_at "/${name}"
    read_ok "${name}: a fetch meanwhile is read as before"
    out="$(cli config check 2> /dev/null)"
    equal "${name}: kage config check still has a declared list" "$(jq -r .proxies.provider <<< "${out}")" static
    out="$(cli proxy list --sync --json 2> "${TMP}/err")"
    equal "${name}: kage proxy list --sync calls the list suspect" "$(jq -r .sync.suspect <<< "${out}" 2> /dev/null)" true
    note "${name}: proxy list --sync gave .sync = $(jq -c .sync <<< "${out}" 2> /dev/null); stderr: $(grep -v '"DEBUG"' "${TMP}/err" | tail -n 2 | head -c 600)"
    # Looked at only: nothing is confirmed.
    out="$(cli proxy retire --json 2> /dev/null)"
    equal "${name}: kage proxy retire proposes nothing unless ids are named" "$(jq '.proxies | length' <<< "${out}")" 0
    note "${name}: proxy retire says $(jq -c '{provider, proposed: (.proxies | length), with_a_persona: ([.proxies[] | select(.persona != null)] | length), why: ([.proxies[].why] | unique), left_out}' <<< "${out}")"
}
suspect="$(alerts provider_list_suspect)"
emptied cut-to-nothing ''
equal "emptied: provider_list_suspect was raised" "$([ "$(alerts provider_list_suspect)" -gt "${suspect}" ] && echo yes)" yes
emptied only-a-comment '# nothing here'
write_list "$(good)"
more_ok 2

# --- 8. the file removed and put back ---------------------------------------

note "8. the file removed, then put back"
refused="$(bad_syncs)" invalid="$(alerts static_list_invalid)" failed="$(alerts provider_sync_failed)"
rm "${LISTS}/proxies.txt"
must until_true 150 "four syncs without the file" _ge bad_syncs $((refused + 4))
snapshot
equal "removed: every proxy and persona is the same" "$(who)" "${FOUR}"
equal "removed: one alert says so" \
    "$(($(alerts static_list_invalid) - invalid + $(alerts provider_sync_failed) - failed))" 1
note "removed: static_list_invalid +$(($(alerts static_list_invalid) - invalid)), provider_sync_failed +$(($(alerts provider_sync_failed) - failed))"
note "removed: it says: $(klog kage | grep -E '"alert":"(static_list_invalid|provider_sync_failed)"' | tail -n 1 | jq -c '(.fields // .) | {alert, message, details}')"
read_at /removed
read_ok "removed: a fetch meanwhile is read as before"
added="$(events proxy_added)"
write_list "$(good)"
more_ok 2
snapshot
equal "put back: every proxy and persona is the same" "$(who)" "${FOUR}"
equal "put back: nothing was added anew" "$(events proxy_added)" "${added}"

# --- 9. an entry taken out --------------------------------------------------

without_d() { echo "proxies:"; world_yaml a b c; }
note "9a. an entry taken out by mistake and put back before the third sync"
mark="$(gone_count)"
write_list "$(without_d)"
must until_true 90 "a sync missed it" _ge gone_count $((mark + 1))
write_list "$(good)"
if [ "$(gone_count)" -ge $((mark + 3)) ]; then
    not_met "the entry was put back after the third sync without it"
else
    more_ok 4
    snapshot
    equal "by mistake: nothing was retired" "$(who)" "${FOUR}"
fi

note "9b. an entry taken out for good: retired by the third sync without it, not before"
mark="$(gone_count)"
write_list "$(without_d)"
must until_true 90 "a sync missed it" _ge gone_count $((mark + 1))
read_at /waiting
if [ "$(gone_count)" -ge $((mark + 3)) ]; then
    not_met "the fetch outlasted the two syncs that only wait"
else
    read_ok "waiting: a fetch is still read through the entry that is waited for"
    equal "waiting: and its proxy saw it" "$([ "$(by_vendor /waiting p2)" -ge 1 ] && echo yes)" yes
fi
must until_true 90 "a third sync missed it" _ge gone_count $((mark + 3))
equal "taken out: retired by the third sync in a row, the count having started over" \
    "$(gone_since "${mark}" | cut -d ' ' -f 1-3)" "0 0 1"
_gone() {
    snapshot
    [ -z "$(d_proxy)" ] && [ "$(persona "${DP}" .state)" = retired ]
}
until_true 60 "the proxy and its persona are retired" _gone
equal "taken out: the other three kept proxy and persona" "$(who)" "${FIRST}"
equal "taken out: its persona is retired as proxy_retired" \
    "$(persona "${DP}" '.state + " " + .retire_reason')" "retired proxy_retired"
seen="$(vendor 'page-a.test:8091/after ')"
read_at /after
note "taken out: the fetch was answered: $(answer_of)"
equal "taken out: a fetch only it could read is no_persona" "$(value '.reason // .code')" no_persona
equal "taken out: nothing was asked of the site" "$(asked /after)" 0
equal "taken out: and nothing of the proxy that left the list" "$(vendor 'page-a.test:8091/after ')" "${seen}"
page "$(jq -cn --arg b "${HTML}" '{host: "page-b.test", path: "/preference", headers: {"content-type": "text/html; charset=utf-8"}, body: $b}')"
CALL_LIMIT=90 fetch http://page-b.test:8091/preference 1 '"persona":{"countries":["AT"]}'
equal "taken out: on a site without that rule, the request's countries are a preference" \
    "$(value '"\(.outcome) \(.status) \(.persona.country)"')" "ok 200 DE"

# --- 10. the entry put back -------------------------------------------------

note "10. the entry put back after it was retired"
OLD_DP="${DP}" OLD_DX="${DX}"
write_list "$(good)"
must until_true 180 "the entry has a ready persona again" d_ready "${OLD_DP}"
DX="$(d_proxy)" DP="$(d_persona)"
equal "back: a new proxy and a new persona" "$([ "${DX}" != "${OLD_DX}" ] && [ "${DP}" != "${OLD_DP}" ] && echo yes)" yes
equal "back: the other three kept proxy and persona" "$(others)" "${FIRST}"
read_at /back
read_new "back: a fetch is read by it"
equal "back: through the entry's proxy" "$([ "$(by_vendor /back p2)" -ge 1 ] && echo yes)" yes
equal "back: it inherits no cookie" "$(sent /back "${C2}")" no
snapshot
FOUR="$(who)"

# --- 11 and 12. a YAML file as editors write it -----------------------------

# as_written <name> <city> <text>: the file must be read, and the city shows it.
as_written() {
    local name="$1" city="$2" before
    before="$(alerts static_list_invalid)"
    write_list "$3"
    read_or_refused 3
    snapshot
    equal "${name}: the file was read" "$(proxy "${DX}" .city)" "${city}"
    equal "${name}: and not called invalid" "$(($(alerts static_list_invalid) - before))" 0
    note "${name}: $(klog kage | grep '"alert":"static_list_invalid"' | tail -n 1 | jq -r 'if (.fields // .).alert then (.fields // .).details else empty end' 2> /dev/null | head -c 300)"
    equal "${name}: every proxy and persona is the same" "$(who)" "${FOUR}"
    write_list "$(good)"
    more_ok 2
}
BASE_EXTRA="${D_EXTRA}"
note "11. a comment on the first line of the YAML form"
D_EXTRA="${BASE_EXTRA}, city: Graz"
text="$(echo "# the proxies of our vendor"; good)"
D_EXTRA="${BASE_EXTRA}"
as_written comment-on-top Graz "${text}"
note "12. the YAML form saved with a byte order mark"
D_EXTRA="${BASE_EXTRA}, city: Linz"
text="$(printf '\357\273\277'; good)"
D_EXTRA="${BASE_EXTRA}"
as_written yaml-with-a-mark Linz "${text}"

# --- 13. the line form with a byte order mark -------------------------------

note "13. the line form, first as it is, then saved with a byte order mark"
lines="$(world_lines; echo "try-a.test:8080:vendor:${D_PASS}:AT:en-AT")"
write_list "${lines}"
more_ok 3
snapshot
# Without the zone the persona only moves; proxies and personas stay.
must equal "control: the same list in the line form changes no proxy and no persona" "$(who)" "${FOUR}"
invalid="$(alerts static_list_invalid)"
write_list "$(printf '\357\273\277%s' "${lines}")"
read_or_refused 5
snapshot
equal "line form with a mark: the file is not called invalid" "$(($(alerts static_list_invalid) - invalid))" 0
equal "line form with a mark: the same four proxies and personas" "$(who)" "${FOUR}"
equal "line form with a mark: no proxy's host holds the mark" \
    "$(jq '[.proxies[] | select(.host | startswith("\ufeff"))] | length' <<< "${PX}")" 0
note "line form with a mark: the live proxies are $(jq -c '[.proxies[] | select(.state != "retired") | {host: (.host | @json), state}]' <<< "${PX}")"

equal "the server never restarted" "$(restarts kage)" 0
finish
