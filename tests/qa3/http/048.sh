#!/usr/bin/env bash
# try: level 1, a caller's headers and the persona's jar over A, B, A (SameSite, Secure, Domain, Referer)
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
cleanup() {
    # What each hop saw (values already replaced by names), kept before the sites go.
    if declare -F hops > /dev/null; then hops > "${OUT}/hops.json" 2> /dev/null; fi
    docker rm --force "qa3-${WORLD}-try-a.test" "qa3-${WORLD}-try-b.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# One random word per cookie and per header value. The sites' logs and every
# line printed here have the word's name in its place.
A_SEED=(a_host a_domain a_strict a_lax a_none a_secure)
B_SEED=(b_plain b_strict b_lax b_none b_secure)
SET_LATER=(a1_lax a1_strict b1_strict a2_strict a2_plain)
CALLER=(xtra xrw refpath refq)
declare -A S
WORDS=()
for name in "${A_SEED[@]}" "${B_SEED[@]}" "${SET_LATER[@]}" "${CALLER[@]}"; do
    S[${name}]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
    WORDS+=("${name}=${S[${name}]}")
done
scrub() { local text="$1" name; for name in "${!S[@]}"; do text="${text//${S[${name}]}/<${name}>}"; done; printf '%s' "${text}"; }

# --- a CA of the try's own, so that A and B are https -----------------------
(
    cd "${WORK}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try048 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test,DNS:sub.try-a.test,DNS:try-b.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext
) > "${WORK}/openssl.log" 2>&1 || { echo "BROKEN no certificates"; exit 3; }
cp "${WORK}/ca.pem" "${OUT}/ca.pem"
chmod a+r "${OUT}/ca.pem"

# --- the world: trusts that CA, and its proxies relay sub.try-a.test too ----
ALLOW="$(sed -n 's/.*--pass, e2e-only-a, --allow, "\([^"]*\)".*/\1/p' "${QA3}/world.yaml")"
[ -n "${ALLOW}" ] || { echo "BROKEN world.yaml has no allow list"; exit 3; }
ALLOW="${ALLOW},sub.try-a.test:80,sub.try-a.test:443"
{
    echo "services:"
    echo "  kage:"
    echo "    environment:"
    echo "      KAGE__HTTP__CA_FILE: /run/qa3/ca.pem"
    echo "    volumes:"
    echo "      - ${OUT}/ca.pem:/run/qa3/ca.pem:ro"
    for p in a b c; do
        echo "  proxy-${p}:"
        echo "    command: [/qa/proxy.mjs, --port, \"3128\", --user, provider-${p}, --pass, e2e-only-${p}, --allow, \"${ALLOW}\"]"
    done
} > "${WORK}/overlay.yaml"
up "--overlay=${WORK}/overlay.yaml" || exit 3

# --- the two sites ----------------------------------------------------------
cat > "${OUT}/sites.mjs" <<'JS'
import http from 'node:http';
import https from 'node:https';
const [cert, key, ...pairs] = process.argv.slice(2);
const w = Object.fromEntries(pairs.map((p) => p.split('=')));
const scrub = (text) => Object.entries(w).reduce((t, [name, word]) => t.split(word).join(`<${name}>`), text);
const set = (name, more = '') => `${name}=${w[name]}; Path=/${more}`;
const seeds = {
  'try-a.test': [
    set('a_host'),
    set('a_domain', '; Domain=try-a.test'),
    set('a_strict', '; SameSite=Strict'),
    set('a_lax', '; SameSite=Lax'),
    set('a_none', '; SameSite=None; Secure'),
    set('a_secure', '; Secure'),
  ],
  'try-b.test': [
    set('b_plain'),
    set('b_strict', '; SameSite=Strict'),
    set('b_lax', '; SameSite=Lax'),
    set('b_none', '; SameSite=None; Secure'),
    set('b_secure', '; Secure'),
  ],
};
const handle = (scheme) => (req, res) => {
  const at = Number(process.hrtime.bigint() / 1000n);
  const host = (req.headers.host ?? '').replace(/:\d+$/, '');
  console.log('REQ ' + scrub(JSON.stringify({ at, host, scheme, url: req.url, headers: req.headers })));
  const path = req.url.split('?')[0];
  if (path === '/chain/a1') {
    res.writeHead(302, {
      location: 'https://try-b.test/chain/b',
      'set-cookie': [set('a1_lax', '; SameSite=Lax'), set('a1_strict', '; SameSite=Strict')],
    });
    return res.end();
  }
  if (path === '/chain/b') {
    res.writeHead(302, { location: 'https://try-a.test/chain/a2', 'set-cookie': set('b1_strict', '; SameSite=Strict') });
    return res.end();
  }
  if (path === '/same/1') {
    res.writeHead(302, { location: '/same/2' });
    return res.end();
  }
  const more = {};
  if (path === '/seed') more['set-cookie'] = seeds[host] ?? [];
  if (path === '/chain/a2') more['set-cookie'] = [set('a2_strict', '; SameSite=Strict'), set('a2_plain')];
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', ...more });
  res.end('<html><head><title>A page</title></head><body><h1>A page</h1><p>A page of the try, with some words to read on it.</p></body></html>');
};
let listening = 0;
const up = () => { listening += 1; if (listening === 2) console.log('listening'); };
http.createServer(handle('http')).listen(80, '0.0.0.0', up);
https.createServer({ cert, key }, handle('https')).listen(443, '0.0.0.0', up);
JS
for name in try-a.test try-b.test; do
    serve "${name}" "${OUT}/sites.mjs" "$(cat "${WORK}/leaf.pem")" "$(cat "${WORK}/leaf.key")" "${WORDS[@]}" || exit 3
    listens() { served "$1" | grep --quiet --line-regexp listening; }
    must until_true 20 "${name} listens on 80 and 443" listens "${name}"
done
# The same container under a second name, for the Domain cookie.
NET="qa-${WORLD}_default"
docker network disconnect "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null &&
    docker network connect --alias try-a.test --alias sub.try-a.test "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null ||
    { _bench "try-a.test got no second name"; exit 3; }

hops() { { served try-a.test; served try-b.test; } | sed -n 's/^REQ //p' | jq --compact-output --slurp 'sort_by(.at)'; }
hop_count() { hops | jq length; }
by_both_names() { get http://try-a.test/ping && get http://sub.try-a.test/ping; }
must until_true 30 "both names of try-a.test answer in the world" by_both_names

# --- what is asked and read --------------------------------------------------
# ask <what> <url> <hops expected> [headers]: a level-1 fetch in the session.
# Leaves H, the hops it made at the sites.
ask() {
    local what="$1" url="$2" count="$3" headers="${4:-}" from
    from="$(hop_count)"
    fetch "${url}" 1 "\"session_id\":\"try048\",\"max_retries\":0${headers:+,\"headers\":${headers}}"
    equal "${what}: answered, ok, level 1" "${STATUS} $(value .outcome) $(value .level)" "200 ok 1"
    [ "${HELD}" = true ] || note "$(scrub "${BODY}" | head -c 800)"
    for _ in $(seq 1 20); do
        [ "$(hop_count)" -ge $((from + count)) ] && break
        sleep 0.5
    done
    H="$(hops | jq --compact-output ".[${from}:]")"
}
order() { jq --raw-output '[.[] | "\(.scheme) \(.host) \(.url | split("?")[0])"] | join(", ")' <<< "${H}"; }
# cookies <hop>: the names that came, sorted; a wrong value is said.
cookies() {
    jq --raw-output --argjson i "$1" '.[$i].headers.cookie // "" | if . == "" then "none" else split("; ")
        | map(split("=") as $p | if $p[1] == "<" + $p[0] + ">" then $p[0] else $p[0] + "(another value)" end) | sort | join(",") end' <<< "${H}"
}
names() { jq --null-input --raw-output '$ARGS.positional | sort | join(",")' --args "$@"; }
hdr() { jq --raw-output --argjson i "$1" --arg h "$2" '.[$i].headers[$h] // "absent"' <<< "${H}"; }
# hop <what> <index> <cookie names> <unknown header> <referer> <sec-fetch-site>
hop() {
    equal "$1: cookies" "$(cookies "$2")" "$3"
    equal "$1: the header Kage does not know" "$(hdr "$2" x-kage-try048)" "$4"
    equal "$1: X-Requested-With" "$(hdr "$2" x-requested-with)" "<xrw>"
    equal "$1: Referer" "$(hdr "$2" referer)" "$5"
    equal "$1: Sec-Fetch-Site" "$(hdr "$2" sec-fetch-site)" "$6"
}

# jar: one line per cookie of the two sites, values replaced by their names.
jar_json() { scrub "$(cli cookies list --show-values --json)"; }
jar() {
    jar_json | jq --raw-output '[.cookies[] | (.domain | ltrimstr(".")) as $d | select($d | test("try-[ab]\\.test$"))
        | (.name | IN("a_host", "a_domain", "a_secure", "b_plain", "b_secure", "a2_plain")) as $unsaid
        | "\($d) \(if .host_only then "host-only" else "domain" end) \(.name) \(.path) \(if .secure then "secure" else "plain" end) "
          + "\(if $unsaid and (.same_site == null or .same_site == "lax") then "default" else (.same_site // "unsaid") end) "
          + "\(if .value == "<" + .name + ">" then "value-ok" else "another-value" end)"] | sort | join("\n")'
}
jar_has() { [ "$(jar | grep --count .)" -ge "$1" ]; }
line() { echo "$1 $2 $3 / $4 $5 value-ok"; }
lines() { jq --raw-input --slurp --raw-output 'split("\n") | map(select(. != "")) | sort | join("\n")'; }
SEEDED="$(
    line try-a.test host-only a_host plain default
    line try-a.test domain a_domain plain default
    line try-a.test host-only a_strict plain strict
    line try-a.test host-only a_lax plain lax
    line try-a.test host-only a_none secure none
    line try-a.test host-only a_secure secure default
    line try-b.test host-only b_plain plain default
    line try-b.test host-only b_strict plain strict
    line try-b.test host-only b_lax plain lax
    line try-b.test host-only b_none secure none
    line try-b.test host-only b_secure secure default
)"
LATER="$(
    line try-a.test host-only a1_lax plain lax
    line try-a.test host-only a1_strict plain strict
    line try-b.test host-only b1_strict plain strict
    line try-a.test host-only a2_strict plain strict
    line try-a.test host-only a2_plain plain default
)"
answer_is_clean() {
    local text name out=""
    text="$(scrub "${BODY}")"
    for name in "${!S[@]}"; do [[ "${text}" == *"<${name}>"* ]] && out="${out}${name} "; done
    equal "$1: the answer holds no cookie value and no header value of the caller's" "${out}" ""
}

# --- the session and its jar -------------------------------------------------
call POST /v1/sessions '{"id":"try048","persona":{"engines":["firefox"]}}'
must expect 201 "a session with a Firefox persona"
PERSONA="$(value .persona.id)"

echo "==> 1. the cookies are set, and a typed request shows that they are there"
ask "seed A" https://try-a.test/seed 1
equal "seed A: made by the session's persona" "$(value .persona.id)" "${PERSONA}"
ask "seed B" https://try-b.test/seed 1
must until_true 20 "the jar has the eleven cookies" jar_has 11
equal "the jar after the seeds" "$(jar)" "$(lines <<< "${SEEDED}")"
ask "typed, A" https://try-a.test/probe 1
equal "typed, A: the site was asked" "$(order)" "https try-a.test /probe"
equal "control: every cookie of A goes on a typed request" "$(cookies 0)" "$(names "${A_SEED[@]}")"
ask "typed, B" https://try-b.test/probe 1
equal "typed, B: the site was asked" "$(order)" "https try-b.test /probe"
equal "control: every cookie of B goes on a typed request" "$(cookies 0)" "$(names "${B_SEED[@]}")"

headers_from() {
    jq --null-input --compact-output --arg x "${S[xtra]}" --arg r "${S[xrw]}" \
        --arg f "https://$1/from/${S[refpath]}?q=${S[refq]}" '{"X-Kage-Try048": $x, "X-Requested-With": $r, Referer: $f}'
}
FULL="https://try-a.test/from/<refpath>?q=<refq>"

echo "==> 2. A, B, A with a Referer on A"
ask "chain" https://try-a.test/chain/a1 3 "$(headers_from try-a.test)"
equal "chain: made by the session's persona" "$(value .persona.id)" "${PERSONA}"
equal "chain: final URL and number of redirects" "$(value .final_url) $(value '.redirects | length')" "https://try-a.test/chain/a2 2"
equal "chain: the answer has two Set-Cookie headers, both redacted" \
    "$(value '[.headers[] | select(.name | ascii_downcase == "set-cookie") | .value | contains("[redacted]")] | "\(length) \(all)"')" "2 true"
answer_is_clean "chain"
equal "chain: the hops, in order" "$(order)" "https try-a.test /chain/a1, https try-b.test /chain/b, https try-a.test /chain/a2"
if [ "${HELD}" = true ]; then
    hop "A1" 0 "$(names "${A_SEED[@]}")" "<xtra>" "${FULL}" same-origin
    hop "B" 1 "$(names b_plain b_lax b_none b_secure)" absent "https://try-a.test/" cross-site
    hop "A2" 2 "$(names a_host a_domain a_lax a_none a_secure a1_lax)" absent "https://try-a.test/" cross-site
    equal "B and A2: no word of the unknown header or of the Referer's path anywhere in the request" \
        "$(jq '[.[1,2] | tostring | test("<(xtra|refpath|refq)>")] | any' <<< "${H}")" false
fi
must until_true 20 "the jar has sixteen cookies" jar_has 16
equal "the jar after the chain" "$(jar)" "$(lines <<< "${SEEDED}
${LATER}")"
equal "the two sites' cookies are in one persona's jar" \
    "$(jar_json | jq '[.cookies[] | select(.domain | test("try-[ab]\\.test$")) | .persona] | unique | length')" 1

echo "==> 3. control: a chain that stays on A"
ALL_A=("${A_SEED[@]}" a1_lax a1_strict a2_strict a2_plain)
ask "same site" https://try-a.test/same/1 2 "$(headers_from try-a.test)"
equal "same site: the hops, in order" "$(order)" "https try-a.test /same/1, https try-a.test /same/2"
if [ "${HELD}" = true ]; then
    for i in 0 1; do hop "same site, hop $((i + 1))" "${i}" "$(names "${ALL_A[@]}")" "<xtra>" "${FULL}" same-origin; done
fi

echo "==> 4. A, B, A with a Referer on B"
ask "from B" https://try-a.test/chain/a1 3 "$(headers_from try-b.test)"
equal "from B: the hops, in order" "$(order)" "https try-a.test /chain/a1, https try-b.test /chain/b, https try-a.test /chain/a2"
if [ "${HELD}" = true ]; then
    NOT_STRICT=(a_host a_domain a_lax a_none a_secure a1_lax a2_plain)
    hop "from B, A1" 0 "$(names "${NOT_STRICT[@]}")" "<xtra>" "https://try-b.test/" cross-site
    hop "from B, A2" 2 "$(names "${NOT_STRICT[@]}")" absent "https://try-b.test/" cross-site
fi
answer_is_clean "from B"

echo "==> 5. plain http: no Secure cookie"
ask "plain" http://try-a.test/plain 1
equal "plain: the site was asked over http" "$(order)" "http try-a.test /plain"
equal "plain: every cookie but the Secure ones" "$(cookies 0)" "$(names a_host a_domain a_strict a_lax a1_lax a1_strict a2_strict a2_plain)"
equal "plain: no fetch metadata and no client hints" "$(jq '[.[0].headers | keys[] | select(startswith("sec-fetch-") or startswith("sec-ch-"))] | length' <<< "${H}")" 0

echo "==> 6. a subdomain: the Domain cookie alone"
ask "subdomain" https://sub.try-a.test/sub 1
equal "subdomain: the site was asked" "$(order)" "https sub.try-a.test /sub"
equal "subdomain: cookies" "$(cookies 0)" "a_domain"

echo "==> 7. the jar at the end"
equal "the jar holds the same sixteen cookies, and nothing of the caller's headers" "$(jar)" "$(lines <<< "${SEEDED}
${LATER}")"
equal "no value of a caller's header is anywhere in the jar's list" \
    "$(jar_json | grep --count --extended-regexp '<(xtra|xrw|refpath|refq)>')" 0
finish
