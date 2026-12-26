#!/usr/bin/env bash
# try: level 1 and an open page change the same cookies; prefix cookies ended at level 1; Secure taken off at level 1
# limit: 25m
# needs: apt:libnss3-tools
set -uo pipefail
source "${QA3}/lib.sh"

# The keys of the site: a private authority for this run, outside OUT.
keys="$(mktemp --directory)"
chmod 755 "${keys}"
SID=try055
tidy() {
    served try-a.test 2> /dev/null | sed --quiet 's/^REQ //p' > "${OUT}/requests.jsonl"
    CALL_LIMIT=15 call DELETE "/v1/sessions/${SID}" > /dev/null 2>&1
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${keys}"
}
trap tidy EXIT

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 055 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || { echo "BROKEN no authority"; exit 3; }
openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf.key" -out "${keys}/leaf.csr" -subj "/CN=try-a.test" > /dev/null 2>&1
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test\n' > "${keys}/leaf.ext"
openssl x509 -req -in "${keys}/leaf.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
    -out "${keys}/leaf.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || { echo "BROKEN no certificate"; exit 3; }
chmod 644 "${keys}/ca.pem"
cat > "${keys}/ca.yaml" <<Y
services:
  kage:
    volumes:
      - ${keys}/ca.pem:/run/qa/ca.pem:ro
Y

# The site, on 80 and 443. It logs one line per request with the cookies that
# came. What a path sets is fixed; /poll sets its cookies only after /ctl/on.
{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.pem")"
    cat <<'JS'
import http from 'node:http';
import https from 'node:https';

const P = '; Path=/; Max-Age=86400';          // no Secure
const S = P + '; Secure';
const H = S + '; HttpOnly';
const END = '=; Path=/; Max-Age=0; Secure';
const ENDH = END + '; HttpOnly';
const ENDED = ['__Http-sid', '__Host-Http-sid', 'p_plain', '__Host-p', '__Secure-p'];

const sets = {
  // Part R: what the browser's page sets, then what level 1 does to it.
  '/r1': ['r_both=v1' + S, 'r_del=v1' + S, 'r_renew=v1' + S, 'r_only=v1' + S, 'b_only=v1' + S,
    'r_slide=v1' + S, '__Host-Http-r=v1' + H],
  '/r-l1': ['r_both=l1' + S, 'r_del' + END, 'r_renew=l1' + S, 'r_only=l1' + S, 'r_new=l1' + S,
    'r_script=l1' + S, 'r_slide' + END, '__Host-Http-r' + ENDH],
  // Part P.
  '/p1': ['__Http-sid=v1' + H, '__Host-Http-sid=v1' + H, 'p_plain=v1' + H, '__Host-p=v1' + S,
    '__Secure-p=v1' + S, 'p_keep=v1' + H],
  '/p-end': ENDED.map((name) => name + ENDH),
  // Part S: https sets a Secure cookie anew without Secure.
  '/s1': ['s_flip=v1' + S],
  '/s-set': ['s_flip=v2' + P],
  '/t1': ['s_two=v1' + S],
  '/t-set': ['s_two=v2' + P],
};
// What the open page is answered with in the background after /ctl/on.
const news = ['r_both=br' + S, 'r_del=br' + S, 'r_renew' + END, 'b_only=br' + S, 'r_new=br' + S,
  'r_slide=v1' + S, '__Host-Http-r=br' + H];
const script = `<script>
  document.cookie = 'r_script=v1; path=/; max-age=86400; secure';
  let done = false;
  setInterval(() => {
    fetch('/poll', { cache: 'no-store' }).then((r) => r.text()).then((t) => {
      if (t === 'go' && !done) {
        done = true;
        document.cookie = 'r_script=br; path=/; max-age=86400; secure';
      }
    }).catch(() => {});
  }, 500);
</script>`;
let on = false;

const answer = (scheme) => (req, res) => {
  const path = req.url.split('?')[0];
  if (path === '/ctl/on') { on = true; res.writeHead(200); return res.end('on'); }
  const cookie = req.headers.cookie ?? '';
  console.log('REQ ' + JSON.stringify({ scheme, path, pairs: cookie === '' ? [] : cookie.split('; ') }));
  if (path === '/poll') {
    const headers = { 'content-type': 'text/plain', 'cache-control': 'no-store' };
    if (on) headers['set-cookie'] = news;
    res.writeHead(200, headers);
    return res.end(on ? 'go' : 'wait');
  }
  const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
  if (sets[path]) headers['set-cookie'] = sets[path];
  res.writeHead(200, headers);
  res.end('<!doctype html><meta charset="utf-8"><title>Cookies</title><h1>Cookies</h1>' +
    '<p>A page of the try with some words to read, so that it is a page like any other one.</p>' +
    (path === '/r1' ? script : ''));
};

let listening = 0;
const up = () => { listening += 1; if (listening === 2) console.log('listening'); };
http.createServer(answer('http')).listen(80, '0.0.0.0', up);
https.createServer({ key: KEY, cert: CERT }, answer('https')).listen(443, '0.0.0.0', up);
JS
} > "${keys}/site.mjs"

up KAGE__HTTP__CA_FILE=/run/qa/ca.pem "--overlay=${keys}/ca.yaml" || exit 3
serve try-a.test "${keys}/site.mjs" || exit 3

echo "==> the Firefox browser is told to trust this run's authority"
svc stop browser-firefox > /dev/null 2>&1
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${keys}/ca.pem" 2>&1 | sed 's/^/     /'
svc start browser-firefox > /dev/null 2>&1
must until_true 120 "the Firefox sidecar is healthy again" healthy browser-firefox
must ready 120

# --- what the site and Kage say -------------------------------------------

reqs() { served try-a.test | sed --quiet 's/^REQ //p' | jq --compact-output --slurp --arg p "$1" '[.[] | select(.path == $p)]'; }
# got <path> <name...>: "name=value name=- ..." of the last request for the
# path. A name that came twice reads "v1,v2"; one that did not come "-".
got() {
    local path="$1"
    shift
    reqs "${path}" | jq --raw-output '
        if length == 0 then "<no request>" else .[-1].pairs as $p
        | [$ARGS.positional[] as $n
            | "\($n)=" + ([$p[] | select(startswith($n + "=")) | .[($n | length) + 1:]]
                | if length == 0 then "-" else join(",") end)]
        | join(" ") end' --args "$@"
}
scheme_of() { reqs "$1" | jq --raw-output 'if length == 0 then "<no request>" else .[-1].scheme end'; }
# ask <level> <url> <what>: read by the session's persona at that level.
ask() {
    fetch "$2" "$1" "\"session_id\":\"${SID}\",\"timeout_ms\":60000,\"max_retries\":0"
    check "$3" "${STATUS} == 200 and .outcome == \"ok\" and .level == $1 and .persona.id == \"${PERSONA}\""
    [ "${HELD}" = true ] || note "$(head -c 800 <<< "${BODY}")"
}
set_cookie_headers() { value '[.headers[] | select((.name | ascii_downcase) == "set-cookie")] | length'; }
jar() { sql "SELECT name, value, secure, host_only FROM http_cookies WHERE domain = 'try-a.test' AND name = ANY(string_to_array('$1', ',')) ORDER BY name COLLATE \"C\""; }
refusals() { klog kage | grep --count 'the sidecar refused cookies of the http path'; }

call POST /v1/sessions "{\"id\":\"${SID}\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"try-a.test\"}"
must expect 201 "a session of a Firefox persona"
PERSONA="$(value '.persona.id // empty')"

# --- R: both change the same cookie ---------------------------------------

echo "==> R: a level-2 page sets cookies and stays open, level 1 changes them, then the page does"
R=(r_both r_del r_renew r_only b_only r_new r_script r_slide __Host-Http-r)
ask 2 https://try-a.test/r1 "R1 the level-2 page that sets the cookies was read"
first=${SECONDS}
ends() { sql "SELECT floor(extract(epoch FROM expires_at))::bigint FROM http_cookies WHERE domain = 'try-a.test' AND name = 'r_slide'"; }
slide="$(ends)"
ask 1 https://try-a.test/r-l1 "R2 level 1 read a page whose answer changes them"
equal "R3 control: level 1 had the browser's cookies before its own changes" "$(got /r-l1 "${R[@]}")" \
    "r_both=v1 r_del=v1 r_renew=v1 r_only=v1 b_only=v1 r_new=- r_script=v1 r_slide=v1 __Host-Http-r=v1"
equal "R4 control: the answer had the eight Set-Cookie headers" "$(set_cookie_headers)" 8
ask 1 https://try-a.test/r-check "R5 level 1 read another page"
equal "R6 control: level 1 holds its own changes" "$(got /r-check "${R[@]}")" \
    "r_both=l1 r_del=- r_renew=l1 r_only=l1 b_only=v1 r_new=l1 r_script=l1 r_slide=- __Host-Http-r=-"

polls="$(reqs /poll | jq length)"
more_polls() { [ "$(reqs /poll | jq length)" -ge "$1" ]; }
until_true 30 "control: the level-2 page is still open and asks" more_polls "$((polls + 2))"
equal "R7 control: the open browser has been given none of level 1's changes yet" "$(got /poll "${R[@]}")" \
    "r_both=v1 r_del=v1 r_renew=v1 r_only=v1 b_only=v1 r_new=- r_script=v1 r_slide=v1 __Host-Http-r=v1"

# A renewal with the same value shows only in the expiry, which Kage compares
# to 2 s: the new one is to be at least that much later.
apart() { [ $((SECONDS - first)) -ge 6 ]; }
until_true 30 "six seconds since the cookies were set" apart
get http://try-a.test/ctl/on > /dev/null
AFTER_NEWS="r_both=br r_del=br r_renew=- r_only=v1 b_only=br r_new=br r_script=br r_slide=v1 __Host-Http-r=br"
news_applied() { [ "$(got /poll "${R[@]}")" = "${AFTER_NEWS}" ]; }
until_true 30 "control: the open page and its script have changed the browser's cookies" news_applied

# Without a browser that moved on there is nothing to judge: P and S still run.
if [ "${HELD}" = true ]; then
    WANT="r_both=br r_del=br r_renew=- r_only=l1 b_only=br r_new=br r_script=br r_slide=v1 __Host-Http-r=br"
    ask 2 https://try-a.test/r2 "R8 the browser's next page was read"
    equal "R9 the browser's own stands where both changed one, and level 1's goes in where only level 1 did (r_only)" \
    "$(got /r2 "${R[@]}")" "${WANT}"
    renewed="$(ends)"
    equal "R9a control: the r_slide the browser holds now ends later than the one level 1 deleted" \
    "$([ -n "${slide}" ] && [ -n "${renewed}" ] && [ $((renewed - slide)) -gt 2 ] && echo later || echo "${slide} then ${renewed}")" later
    ask 1 https://try-a.test/r3 "R10 level 1 read a page"
    equal "R11 level 1 has the same" "$(got /r3 "${R[@]}")" "${WANT}"
    ask 2 https://try-a.test/r4 "R12 the browser read one more page"
    equal "R13 no old value came back to the browser" "$(got /r4 "${R[@]}")" "${WANT}"
    ask 1 https://try-a.test/r5 "R14 level 1 read one more page"
    equal "R15 nor to level 1" "$(got /r5 "${R[@]}")" "${WANT}"
fi

# --- P: cookies with a prefix, ended at level 1 ----------------------------

echo "==> P: a level-1 answer ends __Http-sid and __Host-Http-sid"
P=(__Http-sid __Host-Http-sid p_plain __Host-p __Secure-p p_keep)
ALL="__Http-sid=v1 __Host-Http-sid=v1 p_plain=v1 __Host-p=v1 __Secure-p=v1 p_keep=v1"
NONE="__Http-sid=- __Host-Http-sid=- p_plain=- __Host-p=- __Secure-p=- p_keep=v1"
NAMES="__Http-sid,__Host-Http-sid,p_plain,__Host-p,__Secure-p"
ask 2 https://try-a.test/p1 "P1 the level-2 page that sets them was read"
ask 2 https://try-a.test/p1-check "P2 the browser read another page"
equal "P3 control: the browser holds them all" "$(got /p1-check "${P[@]}")" "${ALL}"
ask 1 https://try-a.test/p1-l1 "P4 level 1 read a page"
equal "P5 control: level 1 sends them all" "$(got /p1-l1 "${P[@]}")" "${ALL}"
equal "P6 control: the jar holds the five that are to end" "$(jar "${NAMES}" | grep --count .)" 5
before="$(refusals)"
ask 1 https://try-a.test/p-end "P7 level 1 read the page whose answer ends them"
equal "P8 control: the answer had the five Set-Cookie headers" "$(set_cookie_headers)" 5
equal "P9 control: the jar no longer holds them" "$(jar "${NAMES}")" ""
ask 2 https://try-a.test/p2 "P10 the browser's next page was read"
equal "P11 the browser sends none of the ended cookies" "$(got /p2 "${P[@]}")" "${NONE}"
ask 1 https://try-a.test/p3 "P12 level 1 read a page"
equal "P13 level 1 sends none of them" "$(got /p3 "${P[@]}")" "${NONE}"
ask 2 https://try-a.test/p4 "P14 the browser read one more page"
equal "P15 they did not come back to the browser" "$(got /p4 "${P[@]}")" "${NONE}"
ask 1 https://try-a.test/p5 "P16 level 1 read one more page"
equal "P17 nor to level 1" "$(got /p5 "${P[@]}")" "${NONE}"
equal "P18 Kage's log tells of no cookie the sidecar refused" "$(($(refusals) - before))" 0

# --- S: Secure taken off at level 1 ----------------------------------------

echo "==> S: a level-1 https answer sets a host-only Secure cookie anew without Secure"
ask 2 https://try-a.test/s1 "S1 the level-2 page that sets it was read"
ask 1 https://try-a.test/s-set "S2 level 1 read the page that sets it anew"
equal "S3 control: level 1 sent the old one with that request" "$(got /s-set s_flip)" "s_flip=v1"
equal "S4 control: the jar holds the new one, host-only, without Secure" "$(jar s_flip)" "s_flip|v2|f|t"
ask 2 https://try-a.test/s2 "S5 the browser's next page was read"
equal "S6 the browser sends the new value, once" "$(got /s2 s_flip)" "s_flip=v2"
ask 1 https://try-a.test/s3 "S7 level 1 read a page"
equal "S8 level 1 sends the new value, once" "$(got /s3 s_flip)" "s_flip=v2"
equal "S9 the jar, after the browser was asked, still has it without Secure" "$(jar s_flip)" "s_flip|v2|f|t"
ask 2 http://try-a.test/s4 "S10 the browser read a page over plain http"
equal "S11 control: the request came over http" "$(scheme_of /s4)" http
equal "S12 the browser's cookie is no longer Secure: it goes over http" "$(got /s4 s_flip)" "s_flip=v2"
ask 1 http://try-a.test/s5 "S13 level 1 read a page over plain http"
equal "S14 level 1 sends it over http too" "$(got /s5 s_flip)" "s_flip=v2"

echo "==> S: the same, with the browser's next page over http (F326)"
ask 2 https://try-a.test/t1 "T1 the level-2 page that sets the second one was read"
ask 2 http://try-a.test/t1-plain "T2 the browser read a page over plain http"
equal "T3 control: over http, and the Secure cookie stays at home" "$(scheme_of /t1-plain) $(got /t1-plain s_two)" "http s_two=-"
ask 1 https://try-a.test/t-set "T4 level 1 read the https page that sets it anew without Secure"
equal "T5 control: level 1 sent the old one with that request" "$(got /t-set s_two)" "s_two=v1"
ask 2 http://try-a.test/t2 "T6 the browser's next page, over http, was read"
equal "T7 it reached the browser before that page" "$(scheme_of /t2) $(got /t2 s_two)" "http s_two=v2"
ask 1 http://try-a.test/t3 "T8 level 1 read a page over http"
equal "T9 level 1 sends it" "$(got /t3 s_two)" "s_two=v2"
ask 2 https://try-a.test/t4 "T10 the browser read a page over https"
equal "T11 the browser has the new one alone" "$(got /t4 s_two)" "s_two=v2"

# --- Chromium: there is no level 1 to do any of this -----------------------

echo "==> C: a Chrome persona has no level 1"
equal "C1 control: the world has a Chrome persona" \
    "$(cli persona list --json | jq 'any(.personas[]; .engine == "chromium")')" true
fetch https://try-a.test/chrome 1 '"persona":{"engines":["chromium"]}'
problem 422 level_unavailable "C2 level 1 is refused where only Chrome personas may serve"
equal "C3 and nothing reached the site" "$(reqs /chrome | jq length)" 0
finish
