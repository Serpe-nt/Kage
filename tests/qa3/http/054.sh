#!/usr/bin/env bash
# try: cookies a level-2 page set by header and by script go with level 1, lost and changed ones too, UTF-8 names, F326
# limit: 25m
# needs: apt:libnss3-tools
set -uo pipefail
source "${QA3}/lib.sh"

# The keys of the https part: a private authority for this run, outside OUT.
keys="$(mktemp --directory)"
chmod 755 "${keys}"
tidy() {
    [ -z "${session_a:-}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${session_a}" > /dev/null 2>&1
    [ -z "${session_b:-}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${session_b}" > /dev/null 2>&1
    rm -rf "${keys}"
}
trap tidy EXIT

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 054 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || { echo "BROKEN no authority"; exit 3; }
openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf.key" -out "${keys}/leaf.csr" -subj "/CN=try-b.test" > /dev/null 2>&1
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-b.test\n' > "${keys}/leaf.ext"
openssl x509 -req -in "${keys}/leaf.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
    -out "${keys}/leaf.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || { echo "BROKEN no certificate"; exit 3; }
chmod 644 "${keys}/ca.pem"
cat > "${keys}/ca.yaml" <<Y
services:
  kage:
    volumes:
      - ${keys}/ca.pem:/run/qa/ca.pem:ro
Y

# The site. It logs one line per request, with the cookies as the bytes on the
# wire read as UTF-8: a name encoded twice reads differently from the right one.
{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.pem")"
    cat <<'JS'
import http from 'node:http';
import https from 'node:https';

// Node writes a header a byte per character: this gives it the UTF-8 bytes.
const u = (s) => Buffer.from(s, 'utf8').toString('latin1');
const wire = (s) => Buffer.from(s, 'latin1').toString('utf8');
const L = '; Path=/; Max-Age=3600';
const S = L + '; Secure';
const GONE = '=; Path=/; Max-Age=0';
const l = '; path=/; max-age=3600';
const s = l + '; secure';
const gone = '=; path=/; max-age=0';

const pages = {
  // Part A, plain http.
  '/set': {
    cookies: [
      'h_keep=h-keep' + L, 'h_chg=h-old' + L, 'h_lose=h-lost' + L, 'h_only=h-only' + L + '; HttpOnly',
      'h_sess=h-sess; Path=/', 'h_deep=h-deep; Path=/deep; Max-Age=3600',
      u('müsli=m-old') + L, u('über=u-lost') + L, u('h_val=zürich') + L,
    ],
    script: ['s_keep=s-keep' + l, 's_chg=s-old' + l, 's_lose=s-lost' + l, 'größe=g-old' + l, 's_sess=s-sess; path=/'],
    beacon: '/beacon1',
  },
  '/change': {
    cookies: ['h_lose' + GONE, u('über') + GONE, 'h_chg=h-new' + L, u('müsli=m-new') + L],
    script: ['s_lose' + gone, 's_chg=s-new' + l, 'größe=g-new' + l],
    beacon: '/beacon2',
  },
  // A name a site wrote in Latin-1 (the one byte E4), on a page of its own.
  '/latin': { cookies: ['k\u00e4se=latin' + L], script: [], beacon: '/beacon3' },
  // Part B, https behind an http page.
  '/got1': {
    cookies: ['sh_keep=sh-keep' + S, 'sh_chg=sh-old' + S, 'sh_lose=sh-lost' + S, 'plain_h=p-head' + L],
    script: ['ss_keep=ss-keep' + s, 'ss_chg=ss-old' + s, 'ss_lose=ss-lost' + s, 'schlüssel=key-utf8' + s, 'plain_s=p-script' + l],
    beacon: '/beacon1',
  },
  '/got2': {
    cookies: ['sh_lose' + GONE + '; Secure', 'sh_chg=sh-new' + S],
    script: ['ss_lose' + gone + '; secure', 'ss_chg=ss-new' + s],
    beacon: '/beacon2',
  },
};
const redirects = { '/behind1': '/got1', '/behind2': '/got2' };

const answer = (scheme) => (req, res) => {
  const path = new URL(req.url, 'http://site.invalid').pathname;
  const cookie = req.headers.cookie ?? '';
  console.log('REQ ' + JSON.stringify({ scheme, path, pairs: cookie === '' ? [] : cookie.split('; ').map(wire) }));
  if (redirects[path]) {
    res.writeHead(302, { location: 'https://try-b.test' + redirects[path], 'cache-control': 'no-store' });
    res.end();
    return;
  }
  const page = pages[path];
  const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
  if (page) headers['set-cookie'] = page.cookies;
  // The beacon is asked for by the script itself and before it ends, so it
  // carries what the browser holds once the page has set its cookies.
  const script = page
    ? '<script>' + page.script.map((c) => 'document.cookie = ' + JSON.stringify(c) + ';').join('') +
      "var x = new XMLHttpRequest(); x.open('GET', " + JSON.stringify(page.beacon) + ', false); x.send();</script>'
    : '';
  res.writeHead(200, headers);
  res.end(Buffer.from('<!doctype html><meta charset="utf-8"><title>Cookies</title><h1>Cookies</h1>' +
    '<p>A page of the try with some words to read, so that it is a page like any other one.</p>' + script, 'utf8'));
};

// With `tls` as its argument it listens on 443 too.
http.createServer(answer('http')).listen(80, '0.0.0.0', () => {
  if (!process.argv.includes('tls')) return console.log('listening');
  https.createServer({ key: KEY, cert: CERT }, answer('https')).listen(443, '0.0.0.0', () => console.log('listening'));
});
JS
} > "${keys}/site.mjs"

up KAGE__HTTP__CA_FILE=/run/qa/ca.pem "--overlay=${keys}/ca.yaml" || exit 3
serve try-a.test "${keys}/site.mjs" || exit 3
serve try-b.test "${keys}/site.mjs" tls || exit 3

# --- what the site and Kage say -------------------------------------------

reqs() { served "$1" | sed --quiet 's/^REQ //p' | jq --compact-output --slurp --arg p "$2" '[.[] | select(.path == $p)]'; }
# The cookies of the last request for a path: sorted, and in the order sent.
sent() { reqs "$1" "$2" | jq --raw-output 'if length == 0 then "<no request>" else .[-1].pairs | sort | join("; ") end'; }
ordered() { reqs "$1" "$2" | jq --raw-output 'if length == 0 then "<no request>" else .[-1].pairs | join("; ") end'; }
# The same, with another word for no request: two that are missing do not match.
of_browser() { reqs "$1" "$2" | jq --raw-output 'if length == 0 then "<no request of the browser>" else .[-1].pairs | join("; ") end'; }
want() { printf '%s\n' "$@" | jq --raw-input . | jq --raw-output --slurp 'sort | join("; ")'; }
# session <id> <host>: a session of a Firefox persona, the end of the try
# without one; leaves PERSONA.
session() {
    call POST /v1/sessions "{\"id\":\"$1\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"$2\"}"
    must expect 201 "a session of a Firefox persona for $2"
    PERSONA="$(value '.persona.id // empty')"
}
# ask <session> <level> <url> <what>: read by the session's persona at that level.
ask() {
    fetch "$3" "$2" "\"session_id\":\"$1\",\"timeout_ms\":60000"
    check "$4" "${STATUS} == 200 and .outcome == \"ok\" and .level == $2 and .persona.id == \"${PERSONA}\""
}
jar() { note "the jar for $1:"; cli cookies list --domain "$1" --show-values 2>&1 | head -n 40; }

# --- A: header and script, lost and changed, UTF-8 names ------------------

echo "==> A: a level-2 page sets cookies, level 1 asks"
session ck-a try-a.test
session_a=ck-a

ask ck-a 2 http://try-a.test/set "A1 the level-2 page that sets the cookies was read"
equal "A2 control: the browser itself holds all of them" "$(sent try-a.test /beacon1)" "$(want \
    h_keep=h-keep h_chg=h-old h_lose=h-lost h_only=h-only h_sess=h-sess 'müsli=m-old' 'über=u-lost' 'h_val=zürich' \
    s_keep=s-keep s_chg=s-old s_lose=s-lost 'größe=g-old' s_sess=s-sess)"

ask ck-a 1 http://try-a.test/read1 "A3 level 1 read a page as the same persona"
equal "A4 the site was asked once at level 1" "$(reqs try-a.test /read1 | jq length)" 1
equal "A5 level 1 sends what header and script set, names and values byte for byte, without the /deep one" \
    "$(sent try-a.test /read1)" "$(want \
    h_keep=h-keep h_chg=h-old h_lose=h-lost h_only=h-only h_sess=h-sess 'müsli=m-old' 'über=u-lost' 'h_val=zürich' \
    s_keep=s-keep s_chg=s-old s_lose=s-lost 'größe=g-old' s_sess=s-sess)"
equal "A6 level 1 sends them in the browser's order" "$(ordered try-a.test /read1)" "$(of_browser try-a.test /beacon1)"

ask ck-a 1 http://try-a.test/deep/read1 "A8 level 1 read a page below /deep"
equal "A9 the cookie of /deep goes there, first" "$(reqs try-a.test /deep/read1 | jq --raw-output '.[-1].pairs[0] // "<no request>"')" h_deep=h-deep
equal "A10 and only one more than at /" "$(reqs try-a.test /deep/read1 | jq '.[-1].pairs | length')" 14

echo "==> A: the browser loses cookies and changes others, level 1 asks again"
ask ck-a 2 http://try-a.test/change "A11 the level-2 page that loses and changes cookies was read"
equal "A12 control: the browser holds the new state" "$(sent try-a.test /beacon2)" "$(want \
    h_keep=h-keep h_chg=h-new h_only=h-only h_sess=h-sess 'müsli=m-new' 'h_val=zürich' \
    s_keep=s-keep s_chg=s-new 'größe=g-new' s_sess=s-sess)"
ask ck-a 1 http://try-a.test/read2 "A13 level 1 read a page again"
equal "A14 level 1 has lost what the browser lost and has the new values, by header and by script" \
    "$(sent try-a.test /read2)" "$(want \
    h_keep=h-keep h_chg=h-new h_only=h-only h_sess=h-sess 'müsli=m-new' 'h_val=zürich' \
    s_keep=s-keep s_chg=s-new 'größe=g-new' s_sess=s-sess)"
equal "A15 still in the browser's order" "$(ordered try-a.test /read2)" "$(of_browser try-a.test /beacon2)"

echo "==> A: a name written in Latin-1 stays with the browser, the others still move"
counted() { klog browser-firefox | grep --count 'the browser keeps cookies no export can carry'; }
before="$(counted)"
ask ck-a 2 http://try-a.test/latin "A16 the level-2 page that sets the Latin-1 name was read"
check "A17 control: the browser holds it" 'any(.[-1].pairs[]; . == "k\ufffdse=latin")' "$(reqs try-a.test /beacon3)"
ask ck-a 1 http://try-a.test/read3 "A18 level 1 read a page"
equal "A19 level 1 sends every other one and not that one" "$(sent try-a.test /read3)" "$(want \
    h_keep=h-keep h_chg=h-new h_only=h-only h_sess=h-sess 'müsli=m-new' 'h_val=zürich' \
    s_keep=s-keep s_chg=s-new 'größe=g-new' s_sess=s-sess)"
after="$(counted)"
equal "A20 the log counts the cookie that was left out" "$([ "${after}" -gt "${before}" ] && echo counted || echo "silent (${before}, ${after})")" counted
[ "${_failed}" -eq 0 ] || jar try-a.test
CALL_LIMIT=15 call DELETE /v1/sessions/ck-a
session_a=''

# --- B: Secure cookies got behind an http page (F326) ---------------------

echo "==> B: the browsers trust this run's authority"
svc stop browser-firefox > /dev/null 2>&1
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${keys}/ca.pem" 2>&1 | sed 's/^/     /'
svc start browser-firefox > /dev/null 2>&1
must until_true 120 "the Firefox sidecar is healthy again" healthy browser-firefox
must ready 120

session ck-b try-b.test
session_b=ck-b
hello() { fetch https://try-b.test/hello 2 '"session_id":"ck-b","timeout_ms":60000'; [ "$(value .outcome)" = ok ]; }
must until_true 90 "B1 control: the browser reads an https page of the try" hello
[ "${STATUS}" = 200 ] && pass "B1 control: the browser trusts the try's authority"
ask ck-b 1 https://try-b.test/hello1 "B2 control: level 1 reads an https page of the try"

# Every level-2 page that sets a cookie here is asked for over http.
ask ck-b 2 http://try-b.test/behind1 "B3 the http page that leads to https was read at level 2"
check "B4 it ended at the https page" '.final_url == "https://try-b.test/got1"'
note "asked for /behind1 as: $(reqs try-b.test /behind1 | jq --raw-output '[.[].scheme] | join(",")')"
equal "B5 control: the browser holds the Secure cookies" "$(sent try-b.test /beacon1)" "$(want \
    sh_keep=sh-keep sh_chg=sh-old sh_lose=sh-lost plain_h=p-head ss_keep=ss-keep ss_chg=ss-old ss_lose=ss-lost 'schlüssel=key-utf8' plain_s=p-script)"
ask ck-b 1 https://try-b.test/read1 "B6 level 1 read over https"
equal "B7 level 1 sends over https the Secure cookies got behind the http page" "$(sent try-b.test /read1)" "$(want \
    sh_keep=sh-keep sh_chg=sh-old sh_lose=sh-lost plain_h=p-head ss_keep=ss-keep ss_chg=ss-old ss_lose=ss-lost 'schlüssel=key-utf8' plain_s=p-script)"
ask ck-b 1 http://try-b.test/plain1 "B8 level 1 read over http"
equal "B9 and none of them over http" "$(sent try-b.test /plain1)" "$(want plain_h=p-head plain_s=p-script)"

ask ck-b 2 http://try-b.test/behind2 "B10 a second http page that leads to https was read at level 2"
check "B11 it ended at the https page" '.final_url == "https://try-b.test/got2"'
equal "B12 control: the browser holds the new state" "$(sent try-b.test /beacon2)" "$(want \
    sh_keep=sh-keep sh_chg=sh-new plain_h=p-head ss_keep=ss-keep ss_chg=ss-new 'schlüssel=key-utf8' plain_s=p-script)"
ask ck-b 1 https://try-b.test/read2 "B13 level 1 read over https again"
equal "B14 level 1 has lost and changed the Secure ones with the browser" "$(sent try-b.test /read2)" "$(want \
    sh_keep=sh-keep sh_chg=sh-new plain_h=p-head ss_keep=ss-keep ss_chg=ss-new 'schlüssel=key-utf8' plain_s=p-script)"
ask ck-b 1 http://try-b.test/plain2 "B15 level 1 read over http again"
equal "B16 and still none of the Secure ones over http" "$(sent try-b.test /plain2)" "$(want plain_h=p-head plain_s=p-script)"

note "kage's lines on a handoff that failed: $(klog kage | grep --count 'cookies could not be handed to the http path')"
[ "${_failed}" -eq 0 ] || { jar try-a.test; jar try-b.test; }
finish
