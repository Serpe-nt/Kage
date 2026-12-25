#!/usr/bin/env bash
# try: level 0 redirects by scheme, port and www., each way and back: which headers arrive, final_url, the log, the store
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# Two servers of the try's own, try-a.test and www.try-a.test, one site of two
# names: plain http on 80 and 8080, https on 443. They print, and the public
# logs so hold, only hashes of what they were sent.
keys="$(mktemp --directory /tmp/qa3-047.XXXXXX)"
chmod 755 "${keys}"
tidy() {
    local one
    for one in try-a.test www.try-a.test; do
        docker logs "qa3-${WORLD}-${one}" > "${OUT}/${one}.log" 2>&1
        docker rm --force "qa3-${WORLD}-${one}" > /dev/null 2>&1
    done
    rm -rf "${keys}"
}
trap tidy EXIT

broken() { echo "BROKEN $1"; exit 3; }
openssl req -x509 -newkey rsa:2048 -nodes -keyout "${keys}/ca.key" -out "${keys}/ca.pem" -days 2 \
    -subj "/CN=Kage QA try 047 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || broken "no authority"
openssl req -newkey rsa:2048 -nodes -keyout "${keys}/leaf.key" -out "${keys}/leaf.csr" -subj "/CN=try-a.test" \
    > /dev/null 2>&1 || broken "no request for a certificate"
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test,DNS:www.try-a.test\n' > "${keys}/leaf.ext"
openssl x509 -req -in "${keys}/leaf.csr" -CA "${keys}/ca.pem" -CAkey "${keys}/ca.key" -CAcreateserial \
    -out "${keys}/leaf.pem" -days 2 -sha256 -extfile "${keys}/leaf.ext" > /dev/null 2>&1 || broken "no certificate"
chmod 644 "${keys}/ca.pem"

# The proxies of the round relay try-a.test; the www. name is added to their
# lists, and Kage is given the authority.
# Only the proxies of world.yaml: a list of aliases given twice does not merge.
{
    echo 'services:'
    sed 's/\r$//' "${QA3}/world.yaml" | sed --quiet '/^  proxy-a:/,$p' |
        sed 's/try-a\.test:443,/try-a.test:443,www.try-a.test:80,www.try-a.test:443,/'
} > "${keys}/over.yaml"
[ "$(grep --count 'www\.try-a\.test:443' "${keys}/over.yaml")" = 3 ] || broken "the proxies' lists did not take the www. name"
printf '\n  kage:\n    volumes:\n      - %s/ca.pem:/run/qa/ca.pem:ro\n' "${keys}" >> "${keys}/over.yaml"

{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${keys}/leaf.pem")"
    cat <<'JS'
import http from 'node:http';
import http2 from 'node:http2';
import { createHash } from 'node:crypto';

const name = process.argv[2];
const sha = (v) => createHash('sha256').update(v).digest('hex').slice(0, 16);
const words = (text) => [...new Set(text.match(/qaw[0-9a-f]{18}/g) ?? [])].map(sha);

// /go/... and /hop/... lead where `next` says, /land/... is the page.
const answer = (scheme, port) => (req, res) => {
  const url = new URL(req.url, 'http://site.invalid');
  const headers = {};
  for (const [k, v] of Object.entries(req.headers)) if (!k.startsWith(':')) headers[k] = sha(String(v));
  const cookie = req.headers.cookie ?? '';
  console.log('REQ ' + JSON.stringify({
    name, scheme, port, path: url.pathname, headers,
    words: words([req.url, ...Object.values(req.headers)].join('\n')),
    cookie_words: words(cookie),
    chain: /(^|; *)chain=1($|;)/.test(cookie),
    ua_kage: (req.headers['user-agent'] ?? '').startsWith('kage/'),
  }));
  const next = url.searchParams.get('next');
  if (next) {
    const out = { location: next, 'cache-control': 'no-store' };
    if (url.searchParams.has('chain')) out['set-cookie'] = 'chain=1; Path=/';
    res.writeHead(302, out);
    res.end();
    return;
  }
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end('<!doctype html><meta charset="utf-8"><title>Landed</title><h1>Landed</h1>' +
    '<p>A page of the try with enough words to read, so that it is a page like any other one.</p>');
};

let open = 0;
const up = () => { if (++open === 3) console.log('listening'); };
http.createServer(answer('http', 80)).listen(80, '0.0.0.0', up);
http.createServer(answer('http', 8080)).listen(8080, '0.0.0.0', up);
http2.createSecureServer({ key: KEY, cert: CERT, allowHTTP1: true }, answer('https', 443)).listen(443, '0.0.0.0', up);
JS
} > "${keys}/site.mjs"

up KAGE__HTTP__CA_FILE=/run/qa/ca.pem "--overlay=${keys}/over.yaml" || exit 3
serve try-a.test "${keys}/site.mjs" try-a.test || exit 3
serve www.try-a.test "${keys}/site.mjs" www.try-a.test || exit 3

# --- the caller's headers ---------------------------------------------------

# The first ten go on to another origin (spec 16.4), the other five stay.
NAMES=(Accept Accept-Language Cache-Control Content-Language Content-Type DNT Pragma Range User-Agent X-Requested-With
    Cookie Authorization X-Api-Key X-Trace Referer)
CROSS=10
declare -A VAL W
SECRET_WORDS=() KEY_WORDS=()

word() { echo "qaw$(od -An -N9 -tx1 /dev/urandom | tr -d ' \n')"; }
sha() { printf '%s' "$1" | sha256sum | cut -c 1-16; }
scrub() { sed -E 's/qaw[0-9a-f]{18}/<secret>/g' <<< "$1" | head -c 600; }
# new_caller <tag>: the fifteen headers, with five words that nobody else has.
new_caller() {
    local one
    for one in cookie auth key trace ref; do W[${one}]="$(word)"; done
    SECRET_WORDS+=("${W[cookie]}" "${W[auth]}")
    KEY_WORDS+=("${W[key]}")
    VAL=([Accept]="application/x-qa+json" [Accept-Language]="fr-CA" [Cache-Control]="max-age=7"
        [Content-Language]="de" [Content-Type]="text/x-qa" [DNT]="1" [Pragma]="no-cache" [Range]="bytes=0-99"
        [User-Agent]="qa-tool/$1" [X-Requested-With]="qa-try"
        [Cookie]="session=${W[cookie]}" [Authorization]="Bearer ${W[auth]}" [X-Api-Key]="${W[key]}"
        [X-Trace]="${W[trace]}" [Referer]="http://ref.test/list?q=${W[ref]}")
}
headers_json() {
    local one
    for one in "${NAMES[@]}"; do printf '%s\t%s\n' "${one}" "${VAL[${one}]}"; done |
        jq --raw-input --slurp --compact-output 'split("\n") | map(select(. != "") | split("\t") | {(.[0]): .[1]}) | add'
}

# --- a fetch, and what came of it -------------------------------------------

downgrades() { klog kage | grep --count 'downgraded https to http'; }
DOWNGRADES=0
# read_at_0 <what> <url> <headers json> <final_url> <redirects json> <downgrade lines>
read_at_0() {
    local before now json
    before="$(downgrades)"
    json="$(jq --null-input --compact-output --arg url "$2" --argjson headers "$3" \
        '{url: $url, level: 0, headers: $headers, max_retries: 0, timeout_ms: 20000, cache_ttl_s: 0}')"
    CALL_LIMIT=60 call POST /v1/fetch "${json}"
    equal "$1: the page was read" "${STATUS} $(value '"\(.outcome) \(.status)"')" "200 ok 200"
    [ "${HELD}" = true ] || note "answer: $(scrub "${BODY}")"
    equal "$1: final_url" "$(value .final_url)" "$4"
    equal "$1: redirects" "$(value '.redirects | tojson')" "$5"
    for _ in 1 2 3 4 5 6 7 8; do
        now="$(downgrades)"
        [ $((now - before)) -ge "$6" ] && break
        sleep 1
    done
    DOWNGRADES=$((DOWNGRADES + $6))
    equal "$1: lines of the log about a downgrade" "$((now - before))" "$6"
}

hits() {
    { served try-a.test; served www.try-a.test; } | sed --quiet 's/^REQ //p' |
        jq --compact-output --slurp --arg p "$1" '[.[] | select(.path == $p)]'
}
# where <origin>: the server, scheme and port that answer for it.
where() {
    local scheme="${1%%://*}" rest="${1#*://}" port
    case "${rest}" in
    *:*) port="${rest##*:}" ;;
    *) if [ "${scheme}" = https ]; then port=443; else port=80; fi ;;
    esac
    echo "${rest%%:*} ${scheme} ${port}"
}
# arrived <what> <path> <origin> <home|away|back> <requests so far>
# home: the origin asked, all fifteen. away: another one, ten. back: the origin
# asked again after another one, all fifteen.
arrived() {
    local records got='' wanted='' one low hash state i=0
    records="$(hits "$2")"
    equal "$1: the request arrived there (control)" \
        "$(jq --raw-output '"\(length): \(.[-1].name) \(.[-1].scheme) \(.[-1].port)"' <<< "${records}")" \
        "$5: $(where "$3")"
    [ "${HELD}" = true ] || return 0
    for one in "${NAMES[@]}"; do
        low="${one,,}"
        hash="$(jq --raw-output --arg k "${low}" '.[-1].headers[$k] // "absent"' <<< "${records}")"
        if [ "${hash}" = absent ]; then state=absent
        elif [ "${hash}" = "$(sha "${VAL[${one}]}")" ]; then state=same
        else state=other; fi
        if [ "${one}" = Cookie ]; then
            # The site's own cookie of the chain is not the caller's header.
            if [ "$4" = away ] && [ "${hash}" = "$(sha chain=1)" ]; then state=absent; fi
            # On the way back it may stand beside the caller's.
            if [ "$4" = back ] && jq --exit-status --arg h "$(sha "${W[cookie]}")" '.[-1].cookie_words | index($h) != null' <<< "${records}" > /dev/null; then state=same; fi
        fi
        got+="${one}=${state} "
        if [ "$4" = away ] && [ "${i}" -ge "${CROSS}" ]; then wanted+="${one}=absent "; else wanted+="${one}=same "; fi
        i=$((i + 1))
    done
    equal "$1: which of the caller's headers arrived" "${got}" "${wanted}"
    if [ "$4" = away ]; then
        equal "$1: none of the caller's five words is anywhere in the request" "$(jq '.[-1].words | length' <<< "${records}")" 0
    else
        equal "$1: all five words arrived (control of the search)" "$(jq '.[-1].words | length' <<< "${records}")" 5
    fi
}
enc() { jq --null-input --raw-output --arg u "$1" '$u | @uri'; }

# --- six redirects, each alone and each with its way back -------------------

A80=http://try-a.test
S=https://try-a.test
P=http://try-a.test:8080
WWW=https://www.try-a.test
while read -r -u 3 name from to down_one down_back; do
    echo "==> ${name}: ${from} -> ${to}"
    new_caller "${name}-single"
    headers="$(headers_json)"
    start="${from}/go/${name}-single?next=$(enc "${to}/land/${name}-single")"
    read_at_0 "${name}" "${start}" "${headers}" "${to}/land/${name}-single" "$(jq --null-input --compact-output --arg a "${start}" '[$a]')" "${down_one}"
    final="$(value '.final_url // empty')"
    arrived "${name}, the origin asked" "/go/${name}-single" "${from}" home 1
    arrived "${name}, the other origin" "/land/${name}-single" "${to}" away 1

    # What the changelog tells a caller to do: ask for final_url itself.
    if [ -n "${final}" ]; then
        read_at_0 "${name}, final_url asked for" "${final}" "${headers}" "${final}" '[]' 0
        arrived "${name}, final_url asked for" "/land/${name}-single" "${to}" home 2
    else
        fail "${name}: there is a final_url to ask for"
    fi

    new_caller "${name}-back"
    hop="${to}/hop/${name}-back?next=$(enc "${from}/land/${name}-back")"
    start="${from}/go/${name}-back?chain=1&next=$(enc "${hop}")"
    read_at_0 "${name} and back" "${start}" "$(headers_json)" "${from}/land/${name}-back" \
        "$(jq --null-input --compact-output --arg a "${start}" --arg b "${hop}" '[$a, $b]')" "${down_back}"
    arrived "${name} and back, first" "/go/${name}-back" "${from}" home 1
    arrived "${name} and back, away" "/hop/${name}-back" "${to}" away 1
    arrived "${name} and back, home again" "/land/${name}-back" "${from}" back 1
    note "the site's chain cookie: away $(hits "/hop/${name}-back" | jq '.[-1].chain'), home $(hits "/land/${name}-back" | jq '.[-1].chain')"
done 3<<CASES
http-to-https ${A80} ${S} 0 1
https-to-http ${S} ${A80} 1 1
to-port-8080 ${A80} ${P} 0 0
from-port-8080 ${P} ${A80} 0 0
to-www ${S} ${WWW} 0 0
from-www ${WWW} ${S} 0 0
CASES

# --- a caller that names no User-Agent --------------------------------------

echo "==> no User-Agent of the caller's"
hop="${WWW}/hop/noua?next=$(enc "${S}/land/noua")"
start="${S}/go/noua?next=$(enc "${hop}")"
read_at_0 "no User-Agent" "${start}" '{}' "${S}/land/noua" "$(jq --null-input --compact-output --arg a "${start}" --arg b "${hop}" '[$a, $b]')" 0
for path in /go/noua /hop/noua /land/noua; do
    equal "no User-Agent: ${path} has Kage's own" "$(hits "${path}" | jq --raw-output '"\(length) \(.[-1].ua_kage)"')" "1 true"
done

# --- the log and the store --------------------------------------------------

echo "==> the log and the store"
klog kage > "${keys}/kage.log"
dc exec -T postgres pg_dump --username kage --dbname kage --data-only --inserts > "${keys}/dump.sql" 2> /dev/null
# found <file> <word...>: how many of the words are in the file.
found() {
    local file="$1" one n=0
    shift
    for one in "$@"; do if grep --quiet --fixed-strings "${one}" "${file}"; then n=$((n + 1)); fi; done
    echo "${n}"
}
lines="$(grep 'downgraded https to http' "${keys}/kage.log")"
equal "downgrade lines in all" "$(grep --count 'downgraded' <<< "${lines}")" "${DOWNGRADES}"
equal "each names the hosts and the hop, at info" \
    "$(grep 'try-a\.test' <<< "${lines}" | grep 'hop' | grep --count --ignore-case 'info')" "${DOWNGRADES}"
equal "none holds an address of the chain" "$(grep --count --extended-regexp '/(go|hop|land)/|://' <<< "${lines}")" 0
equal "of ${#SECRET_WORDS[@]} Cookie and Authorization words, in Kage's log" "$(found "${keys}/kage.log" "${SECRET_WORDS[@]}")" 0
equal "the store holds the requests (control: their X-Api-Key, kept readable)" \
    "$(found "${keys}/dump.sql" "${KEY_WORDS[@]}")" "${#KEY_WORDS[@]}"
equal "of ${#SECRET_WORDS[@]} Cookie and Authorization words, in the store" "$(found "${keys}/dump.sql" "${SECRET_WORDS[@]}")" 0
equal "the store has [redacted] in their place" "$(grep --quiet --fixed-strings '[redacted]' "${keys}/dump.sql" && echo yes)" yes
finish
