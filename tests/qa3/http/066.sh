#!/usr/bin/env bash
# try: coded bodies, right and wrong (gzip, br, zstd, deflate, odd labels, cut, mislabelled, over the limit, HEAD) at levels 0, 1 and 2
# limit: 50m
# needs: apt:libnss3-tools
#
# The measure for every odd case is what a browser makes of it (level 2,
# Firefox and Chrome). One server of the try's own answers over https (br and
# zstd are offered there only) on a name per case and per side: k-<case>.test
# for levels 1 and 2, z-<case>.test for level 0, so that no pause, cooldown or
# scout of one case reaches another. The server prints what was offered and
# what it sent: no answer counts for a request that never arrived.
set -uo pipefail
source "${QA3}/lib.sh"

CASES=(identity gzip br zstd deflate deflate-raw upper x-gzip list lines unknown mislabelled cut empty-plain empty two-once two-twice)
# What RFC 9110 and every browser read: these have one right answer.
PLAIN_CODINGS=(gzip br zstd deflate)
# Here the documents say nothing for levels 0 and 1: the browser is the measure.
ODD=(deflate-raw upper x-gzip list lines unknown mislabelled cut empty two-once two-twice)
LIMITS=(limit-gzip limit-br)
LIMIT=20000

WORK="$(mktemp --directory /tmp/qa3-066.XXXXXX)"
chmod 755 "${WORK}"
mkdir -p "${OUT}/answers"
tidy() {
    docker logs "qa3-${WORLD}-codings" > "${OUT}/codings-site.log" 2>&1
    docker rm --force "qa3-${WORLD}-codings" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap tidy EXIT
broken() { echo "BROKEN $1"; exit 3; }

NAMES=()
for c in "${CASES[@]}" "${LIMITS[@]}" retry; do NAMES+=("k-${c}.test" "z-${c}.test"); done

# --- certificates ---------------------------------------------------------

openssl req -x509 -newkey rsa:2048 -nodes -keyout "${WORK}/ca.key" -out "${WORK}/ca.pem" -days 2 \
    -subj "/CN=qa3 try 066 root" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" > /dev/null 2>&1 || broken "no authority"
openssl req -newkey rsa:2048 -nodes -keyout "${WORK}/leaf.key" -out "${WORK}/leaf.csr" -subj "/CN=k-identity.test" \
    > /dev/null 2>&1 || broken "no request for a certificate"
printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' \
    "$(printf 'DNS:%s,' "${NAMES[@]}" | sed 's/,$//')" > "${WORK}/leaf.ext"
openssl x509 -req -in "${WORK}/leaf.csr" -CA "${WORK}/ca.pem" -CAkey "${WORK}/ca.key" -CAcreateserial \
    -out "${WORK}/leaf.pem" -days 2 -sha256 -extfile "${WORK}/leaf.ext" > /dev/null 2>&1 || broken "no certificate"
chmod 644 "${WORK}/ca.pem"

# --- the site -------------------------------------------------------------

{
    printf 'const KEY = %s;\n' "$(jq --raw-input --slurp . < "${WORK}/leaf.key")"
    printf 'const CERT = %s;\n' "$(jq --raw-input --slurp . < "${WORK}/leaf.pem")"
    cat <<'JS'
import https from 'node:https';
import zlib from 'node:zlib';

const WORDS = ['harbour', 'boat', 'ticket', 'winter', 'office', 'quarter', 'morning', 'ferry',
  'timetable', 'crossing', 'pier', 'signal', 'weather', 'season', 'evening', 'passage'];
// The head with the first half of the paragraphs, and the rest.
const halves = (name, count) => {
  let seed = 7;
  const word = () => WORDS[((seed = (seed * 1103515245 + 12345) % 2147483648) >> 16) % WORDS.length];
  const note = (i) => `<p>Note ${i}: ${Array.from({ length: 18 }, word).join(' ')}.</p>`;
  const notes = Array.from({ length: count }, (_, i) => note(i + 1));
  return [
    `<!doctype html><html><head><meta charset="utf-8"><title>Harbour notes</title></head><body><h1>KSTART-${name}</h1>${notes.slice(0, count / 2).join('')}`,
    `${notes.slice(count / 2).join('')}<p>KEND-${name}</p></body></html>`,
  ];
};
const gz = (b) => zlib.gzipSync(b);
const br = (b) => zlib.brotliCompressSync(b);

// What a case sends: the Content-Encoding and the bytes, in one piece or two.
const make = (name) => {
  const [first, rest] = halves(name, name.startsWith('limit-') ? 330 : 12);
  const page = Buffer.from(first + rest);
  switch (name) {
    case 'gzip': return { coding: 'gzip', parts: [gz(page)] };
    case 'br': return { coding: 'br', parts: [br(page)] };
    case 'zstd': return zlib.zstdCompressSync ? { coding: 'zstd', parts: [zlib.zstdCompressSync(page)] } : null;
    case 'deflate': return { coding: 'deflate', parts: [zlib.deflateSync(page)] };
    case 'deflate-raw': return { coding: 'deflate', parts: [zlib.deflateRawSync(page)] };
    case 'upper': return { coding: 'GZIP', parts: [gz(page)] };
    case 'x-gzip': return { coding: 'x-gzip', parts: [gz(page)] };
    case 'list': return { coding: 'gzip, br', parts: [br(gz(page))] };
    case 'lines': return { coding: ['gzip', 'br'], parts: [br(gz(page))] };
    case 'unknown': return { coding: 'kage-unknown', parts: [page] };
    case 'mislabelled': return { coding: 'gzip', parts: [page] };
    case 'cut': { const whole = gz(page); return { coding: 'gzip', parts: [whole.subarray(0, whole.length >> 1)] }; }
    case 'empty-plain': return { coding: null, parts: [Buffer.alloc(0)] };
    case 'empty': return { coding: 'gzip', parts: [Buffer.alloc(0)] };
    case 'two-once': return { coding: 'gzip', parts: [Buffer.concat([gz(first), gz(rest)])] };
    case 'two-twice': return { coding: 'gzip', parts: [gz(first), gz(rest)] };
    case 'limit-gzip': return { coding: 'gzip', parts: [gz(page)] };
    case 'limit-br': return { coding: 'br', parts: [br(page)] };
    // Every answer of the retry names is a cut one.
    case 'retry': { const whole = gz(page); return { coding: 'gzip', parts: [whole.subarray(0, whole.length >> 1)] }; }
    default: return { coding: null, parts: [page] };
  }
};

https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const path = new URL(req.url, 'https://site.invalid').pathname;
  const host = String(req.headers.host).split(':')[0];
  if (!path.startsWith('/c/')) { res.writeHead(404, { 'content-length': '0' }); return res.end(); }
  const made = make(path.slice(3));
  if (made === null) { console.log(`NO-CODER ${path}`); res.writeHead(404, { 'content-length': '0' }); return res.end(); }
  const length = made.parts.reduce((sum, part) => sum + part.length, 0);
  console.log(`GOT ${host} ${req.method} ${path} offered=[${req.headers['accept-encoding'] ?? ''}] coding=[${made.coding ?? ''}] bytes=${length}`);
  const headers = { 'content-type': 'text/html; charset=utf-8', 'content-length': String(length), 'cache-control': 'no-store' };
  if (made.coding !== null) headers['content-encoding'] = made.coding;
  res.writeHead(200, headers);
  if (req.method === 'HEAD') return res.end();
  if (made.parts.length === 1) return res.end(made.parts[0]);
  res.write(made.parts[0]);
  setTimeout(() => res.end(made.parts[1]), 1000);
}).listen(443, '0.0.0.0', () => console.log(`listening on node ${process.version}`));
JS
} > "${WORK}/site.mjs"
chmod a+r "${WORK}/site.mjs"

# --- the world ------------------------------------------------------------

# The proxies of the round, with this try's names added to their lists, and
# Kage given the authority.
more="$(printf '%s:443,' "${NAMES[@]}")"
{
    echo 'services:'
    sed 's/\r$//' "${QA3}/world.yaml" | sed --quiet '/^  proxy-a:/,$p' | sed "s/try-a\.test:443,/try-a.test:443,${more}/"
} > "${WORK}/over.yaml"
[ "$(grep --count 'k-identity\.test:443' "${WORK}/over.yaml")" = 3 ] || broken "the proxies' lists did not take the names"
printf '\n  kage:\n    volumes:\n      - %s/ca.pem:/run/qa/ca.pem:ro\n' "${WORK}" >> "${WORK}/over.yaml"

up KAGE__HTTP__CA_FILE=/run/qa/ca.pem "--overlay=${WORK}/over.yaml" || exit 3

aliases=()
for one in "${NAMES[@]}"; do aliases+=(--network-alias "${one}"); done
docker rm --force "qa3-${WORLD}-codings" > /dev/null 2>&1
docker run --detach --label qa3 --name "qa3-${WORLD}-codings" --network "qa-${WORLD}_default" "${aliases[@]}" \
    --read-only --cap-drop ALL --security-opt no-new-privileges:true --init --memory 256m \
    --volume "${WORK}/site.mjs:/try.mjs:ro" --entrypoint node kage-browser-chromium:dev /try.mjs > /dev/null \
    || broken "the site did not start"
listening() { grep --quiet listening <<< "$(served codings)"; }
until_true 30 "the site listens" listening
listening || broken "the site never listened"
note "$(served codings | head -n 1)"

echo "==> the browsers are told to trust the try's authority"
sudo --preserve-env env "PATH=${PATH}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${WORK}/ca.pem" || note "trust.sh did not end well"
svc restart browser-chromium browser-firefox > /dev/null 2>&1
browsers_back() { healthy browser-chromium && healthy browser-firefox; }
until_true 180 "both sidecars are healthy again" browsers_back
ready 180

# --- one fetch ------------------------------------------------------------

# A side: 0, 1 (a Firefox persona's client), f and c (level 2, Firefox and Chrome).
SIDES=(f c 1 0)
declare -A SIDE_NAME=([0]="level 0" [1]="level 1" [f]="level 2 Firefox" [c]="level 2 Chrome")
declare -A KIND OUTCOME TEXT CUT ARRIVED SHOWN
host_of() { if [ "$2" = 0 ]; then echo "z-$1.test"; else echo "k-$1.test"; fi; }
asked_n() { served codings | grep --count --fixed-strings -- "GOT $1 $2 /c/$3 "; }

# The text of the last answer: whole, part (the beginning, not the end), empty
# (nothing to read) or other (bytes that are not the page, or nothing handed over).
text_of() {
    value "(.raw_body // .dom_html) as \$t
        | if \$t == null then \"none\"
          elif (\$t | contains(\"<h1>KSTART-$1</h1>\")) then
            (if (\$t | contains(\"<p>KEND-$1</p>\")) and ((\$t | split(\"<p>Note \") | length) == 13) then \"whole\" else \"part\" end)
          elif \$t == \"\" or \$t == \"<html><head></head><body></body></html>\" then \"empty\"
          else \"other\" end"
}
# header <name>: its values in the headers shown, or "-".
header() { value "[.headers[]? | select((.name | ascii_downcase) == \"$1\") | .value] | if length == 0 then \"-\" else join(\" + \") end"; }

# one <case> <side> [more members] [method]
one() {
    local c="$1" side="$2" more="${3:-\"max_retries\":0}" method="${4:-GET}" level="$2" engine="" host before body
    case "${side}" in
    f) level=2 engine=firefox ;;
    c) level=2 engine=chromium ;;
    1) engine=firefox ;;
    esac
    host="$(host_of "$c" "${side}")"
    before="$(asked_n "${host}" "${method}" "$c")"
    # Levels 0 and 1 have no DOM and refuse to be asked for one.
    local parts='"raw","headers","extract"'
    if [ "${level}" = 2 ]; then parts="${parts},\"dom\""; fi
    body="${more},\"include\":[${parts}]"
    if [ -n "${engine}" ]; then body="${body},\"persona\":{\"engines\":[\"${engine}\"]}"; fi
    if [ "${method}" != GET ]; then body="${body},\"method\":\"${method}\""; fi
    fetch "https://${host}/c/$c" "${level}" "${body}"
    ARRIVED[$c,${side}]=$(($(asked_n "${host}" "${method}" "$c") - before))
    printf '%s\n' "${BODY}" > "${OUT}/answers/$c-${side}-${method}.json"
    OUTCOME[$c,${side}]="$(value '.outcome // "no-outcome"')"
    TEXT[$c,${side}]="$(text_of "$c")"
    CUT[$c,${side}]="$(value '.truncated')"
    if [ "${OUTCOME[$c,${side}]}" = ok ]; then
        KIND[$c,${side}]="ok/${TEXT[$c,${side}]}"
        if [ "${KIND[$c,${side}]}" = ok/none ]; then KIND[$c,${side}]=ok/other; fi
    else
        KIND[$c,${side}]=failed
    fi
    SHOWN[$c,${side}]="Content-Encoding: $(header content-encoding), Content-Length: $(header content-length)"
    note "$c ${method} ${SIDE_NAME[${side}]}: HTTP ${STATUS} outcome=${OUTCOME[$c,${side}]} reason=$(value '.reason // "-"') status=$(value '.status // "-"') truncated=${CUT[$c,${side}]} text=${TEXT[$c,${side}]} asked=${ARRIVED[$c,${side}]} attempts=$(value '.attempts | length') took=${TOOK}s shown[${SHOWN[$c,${side}]}]"
}
# came <case> <side> <what>: the request reached the site; else not met.
came() {
    if [ "${ARRIVED[$1,$2]:-0}" -ge 1 ]; then return 0; fi
    not_met "$3 (the site was never asked: ${OUTCOME[$1,$2]:-no answer})"
    return 1
}

# works <side> <what>: that side read the uncoded page; else not met.
works() {
    if [ "${WORKS[$1]}" = true ]; then return 0; fi
    not_met "$2 (its control failed)"
    return 1
}

# --- every case on every side ---------------------------------------------

for c in "${CASES[@]}"; do
    for side in "${SIDES[@]}"; do one "$c" "${side}"; done
done
served codings | grep --fixed-strings ' /c/gzip ' | head -n 8 | sed 's/^/     /'

# Controls: without a coding every side reads the page, and https offered br and zstd.
declare -A WORKS
for side in "${SIDES[@]}"; do
    equal "control: ${SIDE_NAME[${side}]} reads an uncoded page whole" "${KIND[identity,${side}]}" ok/whole
    WORKS[${side}]="${HELD}"
done
equal "control: br and zstd were offered for the br page on all four sides" \
    "$(served codings | grep --fixed-strings ' GET /c/br ' | grep 'offered=\[[^]]*br' | grep --count 'offered=\[[^]]*zstd')" 4

echo "==> the four codings"
for c in "${PLAIN_CODINGS[@]}"; do
    for side in "${SIDES[@]}"; do
        what="${SIDE_NAME[${side}]} reads a ${c} page whole"
        works "${side}" "${what}" || continue
        came "$c" "${side}" "${what}" || continue
        equal "${what}" "${KIND[$c,${side}]}" ok/whole
    done
done

echo "==> the odd cases, against the browsers"
for c in "${ODD[@]}"; do
    note "$c: Firefox ${KIND[$c,f]}, Chrome ${KIND[$c,c]}, level 1 ${KIND[$c,1]}, level 0 ${KIND[$c,0]}"
    for side in 1 0; do
        what="${SIDE_NAME[${side}]} makes of '$c' what a browser does"
        if [ "${WORKS[${side}]}" != true ] || [ "${WORKS[f]}" != true ] || [ "${WORKS[c]}" != true ]; then not_met "${what} (a control failed)"; continue; fi
        came "$c" "${side}" "${what}" || continue
        came "$c" f "${what}" || continue
        came "$c" c "${what}" || continue
        if [ "${KIND[$c,${side}]}" = "${KIND[$c,f]}" ] || [ "${KIND[$c,${side}]}" = "${KIND[$c,c]}" ]; then
            pass "${what}"
        else
            fail "${what}" "expected: ${KIND[$c,f]} (Firefox) or ${KIND[$c,c]} (Chrome)"$'\n'"got: ${KIND[$c,${side}]}"
        fi
    done
done

echo "==> an empty body"
for side in "${SIDES[@]}"; do
    what="${SIDE_NAME[${side}]}: an empty body labelled gzip ends as an unlabelled empty one"
    works "${side}" "${what}" || continue
    came empty "${side}" "${what}" || continue
    came empty-plain "${side}" "${what}" || continue
    equal "${what}" "${KIND[empty,${side}]}" "${KIND[empty-plain,${side}]}"
done

echo "==> two gzip members: the same answer, however the bytes arrive"
for side in "${SIDES[@]}"; do
    what="${SIDE_NAME[${side}]}: two members in one write and in two give the same"
    works "${side}" "${what}" || continue
    came two-once "${side}" "${what}" || continue
    came two-twice "${side}" "${what}" || continue
    equal "${what}" "${KIND[two-twice,${side}]}" "${KIND[two-once,${side}]}"
done

echo "==> half a page is not a whole one"
for c in cut two-once two-twice deflate-raw; do
    for side in "${SIDES[@]}"; do
        what="${SIDE_NAME[${side}]}: '$c' is not ok, truncated=false with only the beginning"
        works "${side}" "${what}" || continue
        came "$c" "${side}" "${what}" || continue
        equal "${what}" "$([ "${KIND[$c,${side}]}" = ok/part ] && [ "${CUT[$c,${side}]}" = false ] && echo half-a-page-as-whole || echo not)" not
    done
done

echo "==> the headers shown of a gzip page"
for side in 1 0; do
    what="${SIDE_NAME[${side}]} shows Content-Encoding and Content-Length of a gzip page as level 2 does"
    works "${side}" "${what}" || continue
    works f "${what}" || continue
    came gzip "${side}" "${what}" || continue
    came gzip f "${what}" || continue
    equal "${what}" "${SHOWN[gzip,${side}]}" "${SHOWN[gzip,f]}"
done

echo "==> HEAD"
for side in 1 0; do
    for c in identity gzip; do
        one "$c" "${side}" '"max_retries":0' HEAD
        what="${SIDE_NAME[${side}]}: HEAD of the ${c} page"
        works "${side}" "${what}" || continue
        came "$c" "${side}" "${what}" || continue
        equal "${what} is ok, one request, no body" \
            "${OUTCOME[$c,${side}]} ${ARRIVED[$c,${side}]} $(value '.raw_body // "" | length')" "ok 1 0"
        length="$(served codings | grep --fixed-strings "GOT $(host_of "$c" "${side}") HEAD /c/$c " | tail -n 1 | sed 's/.* bytes=//')"
        if [ "$c" = gzip ]; then
            equal "${what} shows the Content-Encoding the site sent" "$(header content-encoding)" gzip
        fi
        equal "${what} shows the Content-Length the site sent" "$(header content-length)" "${length}"
    done
done

echo "==> a small coded body that unpacks over max_body_bytes"
for c in "${LIMITS[@]}"; do
    for side in "${SIDES[@]}"; do
        one "$c" "${side}" "\"max_retries\":0,\"max_body_bytes\":${LIMIT}"
        what="${SIDE_NAME[${side}]}: ${c} over the limit"
        came "$c" "${side}" "${what}" || continue
        sent="$(served codings | grep --fixed-strings "GOT $(host_of "$c" "${side}") GET /c/$c " | tail -n 1 | sed 's/.* bytes=//')"
        equal "control: ${what}: what was sent is under the limit" "$([ "${sent}" -lt "${LIMIT}" ] && echo under)" under
        equal "${what} is ok and says truncated, on the result, the attempt and the extraction" \
            "${OUTCOME[$c,${side}]} ${CUT[$c,${side}]} $(value '.attempts[-1].truncated') $(value '.extract.truncated')" \
            "ok true true max_body_bytes"
        equal "${what} holds the beginning, without the end" "${TEXT[$c,${side}]}" part
        equal "${what}: raw_body and dom_html are within the limit and not empty" \
            "$(value "[.raw_body, .dom_html] | map(select(. != null) | utf8bytelength) | if length == 0 then \"none\" elif (max <= ${LIMIT}) and (min > 1000) then \"within\" else tostring end")" within
    done
done

echo "==> a cut body with the retries of the policy"
for side in 1 0; do
    one retry "${side}" '"max_retries":2'
    what="${SIDE_NAME[${side}]}: a cut gzip body, retried"
    came retry "${side}" "${what}" || continue
    note "$(value '[.attempts[] | "\(.n):\(.outcome):\(.reason // "-")"] | join(" ")') retry_at=$(value '.retry_at // "-"')"
    equal "${what}: the API answers with an outcome" "${STATUS} $([ "${OUTCOME[retry,${side}]}" != no-outcome ] && echo yes)" "200 yes"
    equal "${what}: the site was asked at most three times" "$([ "${ARRIVED[retry,${side}]}" -le 3 ] && echo yes)" yes
    equal "${what}: every request is an attempt of the answer" "$(value '.attempts | length')" "${ARRIVED[retry,${side}]}"
done

equal "the server answers /readyz at the end" "$(call GET /readyz; echo "${STATUS}")" 200
klog kage | grep --ignore-case --count 'panicked' | sed 's/^/     lines of Kage with a panic: /'
finish
