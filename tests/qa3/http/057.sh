#!/usr/bin/env bash
# try: odd Set-Cookie headers, read by level 1 and by Firefox: the same Cookie header at both, each way round
# limit: 25m
# needs: apt:libnss3-tools
set -uo pipefail
source "${QA3}/lib.sh"

# One Firefox persona, two sites of one program, https both (over CONNECT the
# world's proxy relays the header bytes as they are):
#   try-b.test  the BROWSER (level 2) gets the Set-Cookie headers; level 1 asks after
#   try-a.test  LEVEL 1 gets them; the browser asks after, and level 1 again
# What each jar reader makes of one header is compared across the two sites,
# and what moves from one level to the other within each. Every cookie here is
# a made-up word, so the sites may log them. In their log a byte outside
# printable ASCII reads \xHH, and the long name reads n*3000.

keys="$(mktemp --directory)"
chmod 755 "${keys}"
tidy() {
    local one
    for one in try-a.test try-b.test; do served "${one}" > "${OUT}/${one}.log" 2> /dev/null; done
    [ -z "${session:-}" ] || CALL_LIMIT=15 call DELETE "/v1/sessions/${session}" > /dev/null 2>&1
    for one in try-a.test try-b.test; do docker rm --force "qa3-${WORLD}-${one}" > /dev/null 2>&1; done
    rm -rf "${keys}"
}
trap tidy EXIT

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 057 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || { echo "BROKEN no authority"; exit 3; }
openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf.key" -out "${keys}/leaf.csr" -subj "/CN=try-a.test" > /dev/null 2>&1
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test,DNS:try-b.test\n' > "${keys}/leaf.ext"
openssl x509 -req -in "${keys}/leaf.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
    -out "${keys}/leaf.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || { echo "BROKEN no certificate"; exit 3; }
chmod 644 "${keys}/ca.pem"
cat > "${keys}/ca.yaml" <<Y
services:
  kage:
    volumes:
      - ${keys}/ca.pem:/run/qa/ca.pem:ro
Y

{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.pem")"
    cat <<'JS'
import https from 'node:https';

// Node writes and reads a header a byte per character, so '\xf6' below is that
// one byte and '\xc2\xa0' is a no-break space in UTF-8.
const L = '; Max-Age=3600';
const S = '; Secure';
const SH = '; Secure; HttpOnly';
const EPOCH = 'Thu, 01 Jan 1970 00:00:00 GMT';
const old = (name) => name + '=old' + L;

const rounds = {
  // Odd shapes. Without a Path each is for the directory /c.
  set1: [
    'lonex', '=eqx',
    'tabv=a\tb', 'ta\tbn=1', 'tabp=1; Path=/c\tx', 'taba=1; Comment=a\tb',
    'nbv=v\xc2\xa0',
    'latv=z\xf6z', 'na\xf6me=lat', 'latpath=1; Path=/c\xf6',
    old('mazero'), old('mtab'), old('nbsp'), old('nbsl'),
    old('past1'), old('past2'), old('past3'),
    ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => old('bad' + n)),
    'two=root; Path=/', 'two=deep; Path=/c', 'duo=root; Path=/', 'duo=deep; Path=/c',
    '__Host-ok=1; Path=/' + S, '__Host-nosecure=1; Path=/', '__Host-nopath=1' + S,
    '__Host-domain=1; Path=/; Domain={host}' + S, '__host-small=1; Path=/',
    '__Http-ok=1' + SH, '__Http-nohttponly=1' + S, '__Http-nosecure=1; HttpOnly',
    '__Host-Http-ok=1; Path=/' + SH, '__Host-Http-nopath=1' + SH, '__Host-Http-nohttponly=1; Path=/' + S,
  ],
  // Endings, and what only looks like one.
  set2: [
    'lonex; Max-Age=0',
    'mazero=new; Max-Age=0',
    'mtab=new;\tMax-Age=0\t',
    'nbsp=new; Max-Age=0\xc2\xa0',
    'nbsl=new; Max-Age=0\xa0',
    'past1=new; Expires=' + EPOCH,
    'past2=new; Expires=01-Jan-70 00:00:00 GMT',
    'past3=new; Expires=00:00:00 1 January 1970',
    'bad1=new; Expires=never',
    'bad2=new; Expires=Thu, 32 Jan 1970 00:00:00 GMT',
    'bad3=new; Expires=Thu, 01 Jan 1970',
    'bad4=new; Expires=1970-01-01T00:00:00Z',
    'bad5=new; Expires=Thu, 01 Jan 1970 00:00 GMT',
    'bad6=new; Expires=Thu, 01 Jan 1600 00:00:00 GMT',
    'bad7=new; Expires=01/01/1970 00:00:00',
    'bad8=new; Expires=Thu, 01 Foo 1970 00:00:00 GMT',
    'bad9=new; Expires=Thu, 01 Jan 70000 00:00:00 GMT',
    'two=; Max-Age=0; Path=/c',
    'duo=; Max-Age=0; Path=/',
  ],
  // A name of 3000 bytes, in a round of its own: what it breaks is its own.
  set3: ['n'.repeat(3000) + '=long', 'after=1'],
};

const shown = (text) => text
  .replace(/n{100,}/g, (run) => 'n*' + run.length)
  .replace(/[^\x20-\x7e]/g, (c) => '\\x' + c.charCodeAt(0).toString(16).padStart(2, '0'));

https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const path = new URL(req.url, 'https://site.invalid').pathname;
  const cookie = req.headers.cookie ?? '';
  const host = (req.headers.host ?? '').replace(/:\d+$/, '');
  const set = path.startsWith('/c/') ? rounds[path.slice(3)] : undefined;
  console.log('REQ ' + JSON.stringify({ path, pairs: cookie === '' ? [] : cookie.split('; ').map(shown), set: set?.length ?? 0 }));
  const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
  if (set) headers['set-cookie'] = set.map((c) => c.replace('{host}', host));
  res.writeHead(200, headers);
  res.end(Buffer.from('<!doctype html><meta charset="utf-8"><title>Cookies</title><h1>Cookies</h1>' +
    '<p>A page of the try with some words to read, so that it is a page like any other one.</p>', 'utf8'));
}).listen(443, '0.0.0.0', () => console.log('listening'));
JS
} > "${keys}/site.mjs"

up KAGE__HTTP__CA_FILE=/run/qa/ca.pem "--overlay=${keys}/ca.yaml" || exit 3
serve try-a.test "${keys}/site.mjs" || exit 3
serve try-b.test "${keys}/site.mjs" || exit 3

svc stop browser-firefox > /dev/null 2>&1
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${keys}/ca.pem" 2>&1 | sed 's/^/     /'
svc start browser-firefox > /dev/null 2>&1
must until_true 120 "the Firefox sidecar is healthy again" healthy browser-firefox
must ready 120

# --- what the sites say ----------------------------------------------------

reqs() { served "$1" | sed --quiet 's/^REQ //p' | jq --compact-output --slurp --arg p "/c/$2" '[.[] | select(.path == $p)]'; }
# The cookies of one name in the last request for a step, in the order sent.
of() {
    reqs "$1" "$2" | jq --raw-output --arg n "$3" 'if length == 0 then "<no request>" else
        [.[-1].pairs[] | select((split("=")[0]) == $n)] | if length == 0 then "-" else join(",") end end'
}
# The whole header of the last request for a step, without the one cookie
# spec 6.4 excepts for Firefox (a name that is no UTF-8).
header() {
    reqs "$1" "$2" | jq --raw-output 'if length == 0 then "<no request: " + input_filename + ">" else
        [.[-1].pairs[] | select(startswith("na\\xf6me=") | not)] | join(" | ") end'
}
sorted() { tr '|' '\n' <<< "$1" | sed 's/^ //; s/ $//' | LC_ALL=C sort | tr '\n' '|'; }

# session <id> <host>: of a Firefox persona; leaves PERSONA.
open_session() {
    call POST /v1/sessions "{\"id\":\"$1\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"$2\"}"
    must expect 201 "a session of a Firefox persona for $2"
    session="$1"
    PERSONA="$(value '.persona.id // empty')"
}
# ask <level> <host> <step>: says something only when the page was not read.
ask() {
    fetch "https://$2/c/$3" "$1" "\"session_id\":\"${session}\",\"timeout_ms\":60000"
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ] || [ "$(value .level)" != "$1" ] || [ "$(value .persona.id)" != "${PERSONA}" ]; then
        fail "level $1 reads https://$2/c/$3 as the session's persona" "HTTP ${STATUS} ${BODY}"
    fi
}
# moved <what> <host> <from step> <to step>: the same header, then and there.
moved() {
    local from to
    from="$(header "$2" "$3")"
    to="$(header "$2" "$4")"
    case "${from}${to}" in *"<no request"*) fail "$1: both requests arrived" "${from} // ${to}"; return ;; esac
    equal "$1: the same cookies" "$(sorted "${to}")" "$(sorted "${from}")"
    equal "$1: in the same order" "${to}" "${from}"
}
B=try-b.test L=try-a.test

counted_sidecar() { klog browser-firefox | grep --count 'the browser keeps cookies no export can carry'; }
counted_kage() { klog kage | grep 'left out cookies whose name or value is not UTF-8' | grep --count "$L"; }
sidecar_before="$(counted_sidecar)"

# --- the browser reads, level 1 takes over ---------------------------------

echo "==> $B: the browser gets the headers"
open_session ck-browser "$B"
hello() { fetch "https://$B/hello" 2 "\"session_id\":\"${session}\",\"timeout_ms\":60000"; [ "$(value .outcome)" = ok ]; }
must until_true 90 "the browser reads an https page of the try" hello
for round in 1 2 3; do
    ask 2 "$B" "set${round}"
    ask 2 "$B" "look${round}-own"
    ask 1 "$B" "look${round}-after"
done
CALL_LIMIT=15 call DELETE "/v1/sessions/${session}"
session=''

# --- level 1 reads, the browser takes over ---------------------------------

echo "==> $L: level 1 gets the same headers"
open_session ck-level1 "$L"
for round in 1 2 3; do
    ask 1 "$L" "set${round}"
    ask 1 "$L" "look${round}-own"
    ask 2 "$L" "look${round}-after"
    ask 1 "$L" "look${round}-again"
done

# --- what has to hold ------------------------------------------------------

echo "==> controls"
for site in "$B" "$L"; do
    equal "control: $site sent each round of headers once" \
        "$(for round in 1 2 3; do reqs "$site" "set${round}" | jq '[.[] | select(.set > 0)] | length'; done | tr '\n' ' ')" "1 1 1 "
done

# both <what> <step> <name> <expected>: the browser's own reading and level 1's.
both() {
    equal "$1" "browser=$(of "$B" "$2" "$3") level1=$(of "$L" "$2" "$3")" "browser=$4 level1=$4"
}
echo "==> round 1: odd shapes, each reader by itself"
both "x without = is a name, sent as x=" look1-own lonex 'lonex='
equal "=x is taken by neither" \
    "browser=$(reqs "$B" look1-own | jq 'if length == 0 then "none" else [.[-1].pairs[] | select(contains("eqx"))] | length end') level1=$(reqs "$L" look1-own | jq 'if length == 0 then "none" else [.[-1].pairs[] | select(contains("eqx"))] | length end')" \
    "browser=0 level1=0"
both "a tab inside a value stays" look1-own tabv 'tabv=a\x09b'
both "a tab inside a name stays" look1-own 'ta\x09bn' 'ta\x09bn=1'
both "a tab inside the Path refuses the header" look1-own tabp '-'
both "a tab inside another attribute does not" look1-own taba 'taba=1'
both "a no-break space at the end of a value is part of it" look1-own nbv 'nbv=v\xc2\xa0'
both "a Latin-1 byte in a value becomes U+FFFD" look1-own latv 'latv=z\xef\xbf\xbdz'
equal "a Latin-1 byte in a name: the browser sends it as it is, level 1 not at all" \
    "browser=$(of "$B" look1-own 'na\xf6me') level1=$(of "$L" look1-own 'na\xf6me') level1-after-browser=$(of "$B" look1-after 'na\xf6me')" \
    'browser=na\xf6me=lat level1=- level1-after-browser=-'
both "a Latin-1 byte in the Path: sent to no page" look1-own latpath '-'
for prefixed in __Host-ok __Http-ok __Host-Http-ok; do
    both "${prefixed} is taken" look1-own "${prefixed}" "${prefixed}=1"
done
for prefixed in __Host-nosecure __Host-nopath __Host-domain __host-small __Http-nohttponly __Http-nosecure __Host-Http-nopath __Host-Http-nohttponly; do
    both "${prefixed} is refused" look1-own "${prefixed}" '-'
done
both "two of one name, the longer path first" look1-own two 'two=deep,two=root'
both "two of another name likewise" look1-own duo 'duo=deep,duo=root'

for name in mazero mtab nbsp nbsl past1 past2 past3 bad1 bad2 bad3 bad4 bad5 bad6 bad7 bad8 bad9; do
    both "control: ${name} is there before round 2" look1-own "${name}" "${name}=old"
done

echo "==> round 2: endings"
both "x without = and Max-Age=0 ends the name x" look2-own lonex '-'
both "Max-Age=0 ends a cookie (control of the two no-break spaces)" look2-own mazero '-'
both "Max-Age=0 with tabs around it ends one too" look2-own mtab '-'
both "Max-Age=0 and a no-break space in UTF-8 deletes nothing" look2-own nbsp 'nbsp=new'
both "Max-Age=0 and a no-break space in Latin-1 deletes nothing" look2-own nbsl 'nbsl=new'
for n in 1 2 3; do
    both "past${n}, a date in the past, ends the cookie" look2-own "past${n}" '-'
done
both "Expires=never is no date: the cookie stays" look2-own bad1 'bad1=new'
for n in 2 3 4 5 6 7 8 9; do
    theirs="$(of "$B" look2-own "bad${n}")"
    case "${theirs}" in
    "<no request>") fail "bad${n}: the browser's request arrived" ;;
    *)
        note "bad${n}: the browser sends: ${theirs}"
        equal "bad${n}, a badly written date: level 1 reads it as the browser does" "$(of "$L" look2-own "bad${n}")" "${theirs}"
        ;;
    esac
done
both "ending the one of /c leaves the one of /" look2-own two 'two=root'
both "ending the one of / leaves the one of /c" look2-own duo 'duo=deep'

echo "==> round 3: a name of 3000 bytes"
both "the name of 3000 bytes is sent" look3-own 'n*3000' 'n*3000=long'
both "and the cookie set beside it" look3-own after 'after=1'

echo "==> the whole header: level 1's reading beside the browser's"
for round in 1 2 3; do
    theirs="$(header "$B" "look${round}-own")"
    ours="$(header "$L" "look${round}-own")"
    case "${theirs}${ours}" in *"<no request"*) fail "round ${round}: both readers asked" "${theirs} // ${ours}"; continue ;; esac
    equal "round ${round}: level 1 reads the headers to the browser's cookies" "$(sorted "${ours}")" "$(sorted "${theirs}")"
    equal "round ${round}: and sends them in the browser's order" "${ours}" "${theirs}"
done

echo "==> the handover"
for round in 1 2 3; do
    moved "round ${round}, browser to level 1" "$B" "look${round}-own" "look${round}-after"
    moved "round ${round}, level 1 to browser" "$L" "look${round}-own" "look${round}-after"
    moved "round ${round}, level 1 again after the browser's page" "$L" "look${round}-after" "look${round}-again"
done

echo "==> what the logs count (spec 6.4)"
equal "kage counts the cookie of a Latin-1 name that level 1 left out" "$([ "$(counted_kage)" -ge 1 ] && echo counted || echo silent)" counted
sidecar_after="$(counted_sidecar)"
equal "the sidecar counts the one the browser keeps" "$([ "${sidecar_after}" -gt "${sidecar_before}" ] && echo counted || echo "silent (${sidecar_before}, ${sidecar_after})")" counted

note "kage's lines on a handover that failed: $(klog kage | grep --count 'cookies could not be handed to the http path')"
if [ "${_failed}" -gt 0 ]; then
    for site in "$B" "$L"; do
        note "the jar for ${site}:"
        cli cookies list --domain "$site" --show-values 2>&1 | sed 's/n\{100,\}/n*/g' | head -n 60
    done
    klog kage | grep -i 'cookie' | sed 's/n\{100,\}/n*/g' | tail -n 20
    klog browser-firefox | grep -i 'cookie' | sed 's/n\{100,\}/n*/g' | tail -n 20
fi
finish
