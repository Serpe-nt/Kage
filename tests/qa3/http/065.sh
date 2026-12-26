#!/usr/bin/env bash
# try: answers without a body (empty 200, 204, 205, empty 404 and 500, HEAD, no length) at levels 0, 1 and 2
# limit: 40m
# needs: apt:libnss3-tools
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
cleanup() {
    if declare -F requests > /dev/null; then requests > "${OUT}/requests.json" 2> /dev/null; fi
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# --- the names: a site of its own for each cell ------------------------------
# c-* are asked over https, p-* over plain http (the browsers' own error page
# for an empty error answer is judged differently over the two). Plain http is
# on port 8080, where no browser tries https first.
CASES=(e200html e200none s204 s205 e404 e500 head nolen chunked)
HOSTS=(c-dom0.test c-l2-head.test c-l2c-control.test c-l2f-control.test)
for case in "${CASES[@]}"; do
    HOSTS+=("c-l0-${case}.test" "c-l1-${case}.test")
    if [ "${case}" != head ]; then HOSTS+=("c-l2c-${case}.test" "c-l2f-${case}.test"); fi
done
for eng in c f; do HOSTS+=("p-l2${eng}-e404.test" "p-l2${eng}-e500.test"); done

# --- a CA of the try's own, and the world that knows it and the names --------
(
    cd "${WORK}" || exit 1
    sans="$(printf 'DNS:%s,' "${HOSTS[@]}")"
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try065 Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' "${sans%,}" > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext
) > "${WORK}/openssl.log" 2>&1 || { echo "BROKEN no certificates"; exit 3; }
cp "${WORK}/ca.pem" "${OUT}/ca.pem"
chmod a+r "${OUT}/ca.pem"

ALLOW="$(sed -n 's/.*--pass, e2e-only-a, --allow, "\([^"]*\)".*/\1/p' "${QA3}/world.yaml")"
[ -n "${ALLOW}" ] || { echo "BROKEN world.yaml has no allow list"; exit 3; }
for h in "${HOSTS[@]}"; do ALLOW="${ALLOW},${h}:8080,${h}:443"; done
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

# --- the browsers trust that CA too -------------------------------------------
# As `trust_browsers` of the helpers does for a typed stack: into each
# persona's own database, then both sidecars are started again.
trust() {
    local volume rows engine folder database
    volume="$(docker volume inspect "qa-${WORLD}_personas" --format '{{.Mountpoint}}')" || return 1
    rows="$(sql "SELECT engine, profile_dir FROM personas WHERE retired_at IS NULL")"
    [ -n "${rows}" ] || return 1
    while IFS='|' read -r engine folder; do
        database="${volume}/${folder}/user-data"
        if [ "${engine}" = chromium ]; then database="${volume}/${folder}/home/.pki/nssdb"; fi
        sudo mkdir -p "${database}"
        sudo test -f "${database}/cert9.db" || sudo certutil -d "sql:${database}" -N --empty-password
        sudo certutil -d "sql:${database}" -A -t C,, -n qa3-065 -i "${OUT}/ca.pem" || return 1
        sudo chown --recursive 65532:65532 "${volume}/${folder%%/*}"
        sudo chmod 700 "${database}"
    done <<< "${rows}"
    svc restart browser-chromium browser-firefox > /dev/null 2>&1
}
trust || note "the CA did not get into the profiles: the https controls of level 2 will say"
both_healthy() { healthy browser-chromium && healthy browser-firefox; }
must until_true 120 "both sidecars are healthy" both_healthy
must ready 180

# --- the site: every answer byte for byte, then the connection ends -----------
cat > "${OUT}/sites.mjs" <<'JS'
import net from 'node:net';
import tls from 'node:tls';
const [cert, key] = process.argv.slice(2);
const prose = [
  'The harbour wakes before the town does. Two boats come in with the early tide, and the men on the quay count the crates without saying much.',
  'By nine the market has filled. A woman sells smoked fish from a blue table, and next to her a boy stacks loaves that are still warm from the oven.',
  'In the afternoon the wind turns to the west. The nets are spread on the stones to dry, the gulls walk between them, and somebody repairs a torn corner with green twine.',
  'When evening comes the lamps go on along the pier. The last ferry leaves at seven, and after that the only sound is water against the hulls and a bell far out.',
];
const page = (name) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>The harbour</title></head><body><main><article><h1>The harbour</h1>${prose
    .map((text) => `<p>${text}</p>`)
    .join('')}<p>The note of this page ends with the mark tail-of-${name}.</p></article></main></body></html>`;
const html = 'Content-Type: text/html; charset=utf-8';

function answer(method, path) {
  const name = path.slice(1).split('?')[0];
  const whole = page(name);
  const length = `Content-Length: ${Buffer.byteLength(whole)}`;
  const empty = (status, ...headers) => ({ status, headers, body: '' });
  let made;
  switch (name) {
    case 'e200html': made = empty('200 OK', html, 'Content-Length: 0'); break;
    case 'e200none': made = empty('200 OK', 'Content-Length: 0'); break;
    case 's204': made = empty('204 No Content'); break;
    case 's205': made = empty('205 Reset Content', 'Content-Length: 0'); break;
    case 'e404': made = empty('404 Not Found', html, 'Content-Length: 0'); break;
    case 'e500': made = empty('500 Internal Server Error', html, 'Content-Length: 0'); break;
    case 'head':
    case 'control': made = { status: '200 OK', headers: [html, length], body: whole }; break;
    case 'nolen': made = { status: '200 OK', headers: [html], body: whole }; break;
    case 'chunked': {
      const half = Math.floor(whole.length / 2);
      const chunk = (part) => `${Buffer.byteLength(part).toString(16)}\r\n${part}\r\n`;
      made = { status: '200 OK', headers: [html, 'Transfer-Encoding: chunked'], body: `${chunk(whole.slice(0, half))}${chunk(whole.slice(half))}0\r\n\r\n` };
      break;
    }
    default: made = empty('404 Not Found', 'Content-Length: 0');
  }
  if (method === 'HEAD') made.body = '';
  return made;
}

const handle = (scheme) => (socket) => {
  let asked = '';
  let done = false;
  socket.on('error', () => {});
  socket.on('data', (chunk) => {
    if (done) return;
    asked += chunk.toString('latin1');
    if (!asked.includes('\r\n\r\n')) return;
    done = true;
    const [method, path] = asked.split('\r\n')[0].split(' ');
    const host = (/\r\nhost: *([^\r\n:]+)/i.exec(asked) ?? [])[1] ?? '';
    const made = answer(method, path);
    console.log(
      'REQ ' +
        JSON.stringify({
          scheme,
          host,
          method,
          path,
          status: made.status.slice(0, 3),
          contentLength: made.headers.some((h) => h.startsWith('Content-Length')),
          bytes: Buffer.byteLength(made.body),
        }),
    );
    socket.end(`HTTP/1.1 ${made.status}\r\n${[...made.headers, 'Connection: close'].join('\r\n')}\r\n\r\n${made.body}`);
  });
};
let listening = 0;
const up = () => { listening += 1; if (listening === 2) console.log('listening'); };
net.createServer(handle('http')).listen(8080, '0.0.0.0', up);
tls.createServer({ cert, key }, handle('https')).listen(443, '0.0.0.0', up);
JS
serve try-a.test "${OUT}/sites.mjs" "$(cat "${WORK}/leaf.pem")" "$(cat "${WORK}/leaf.key")" || exit 3
listens() { grep --quiet --line-regexp listening <<< "$(served try-a.test)"; }
must until_true 20 "the site listens on 8080 and 443" listens
ALIASES=(--alias try-a.test)
for h in "${HOSTS[@]}"; do ALIASES+=(--alias "${h}"); done
NET="qa-${WORLD}_default"
docker network disconnect "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null &&
    docker network connect "${ALIASES[@]}" "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null ||
    { _bench "the site got no names"; exit 3; }
reachable() { get http://c-dom0.test:8080/ping && get http://p-l2f-e500.test:8080/ping; }
must until_true 30 "the names answer in the world" reachable

requests() { served try-a.test | sed -n 's/^REQ //p' | jq --compact-output --slurp .; }
# count <host> <method> <path>: how often the site was asked so.
count() { requests | jq --arg h "$1" --arg m "$2" --arg p "$3" '[.[] | select(.host == $h and .method == $m and .path == $p)] | length'; }

personas_of() { sql "SELECT count(*) FROM personas WHERE retired_at IS NULL AND engine = '$1'" | tr -d ' \r'; }
N_CHROMIUM="$(personas_of chromium)"
N_FIREFOX="$(personas_of firefox)"
note "personas: ${N_CHROMIUM} chromium, ${N_FIREFOX} firefox (level 1 is Firefox's)"

# --- one cell ------------------------------------------------------------------
# What a stored result and a cache hit must say as the fresh answer did.
PICK='{outcome, status, final_url, truncated, raw_body, dom_html, extract, missing, block: (.block.type?)}'
differs() { # <json> <json>: the names of the members of PICK that differ
    jq --null-input --raw-output --argjson a "$(jq -c "${PICK}" <<< "$1" 2> /dev/null || echo '{}')" \
        --argjson b "$(jq -c "${PICK}" <<< "$2" 2> /dev/null || echo '{}')" \
        '[($a + $b | keys[]) as $k | select($a[$k] != $b[$k]) | $k] | join(",")'
}
# yes_in <n> <low> <high>
within() { [ "$1" -ge "$2" ] && [ "$1" -le "$3" ] && echo yes || echo "no: $1, wanted $2 to $3"; }

# ask_cell <url> <level> <engine|-> <method> <more members>
ask_cell() {
    local url="$1" level="$2" engine="$3" method="$4" more="${5:-}" include='["raw","extract","headers"]' who=''
    if [ "${level}" = 2 ]; then include='["raw","dom","extract","headers"]'; fi
    if [ "${engine}" != - ]; then who=",\"persona\":{\"engines\":[\"${engine}\"]}"; fi
    call POST /v1/fetch "{\"url\":\"${url}\",\"level\":${level},\"method\":\"${method}\",\"include\":${include},\"cache_ttl_s\":600${who}${more:+,${more}}}"
}

# cell <level> <engine|-> <scheme> <case>
cell() {
    local level="$1" engine="$2" scheme="$3" case="$4"
    local tag="l${level}" prefix=c method=GET n_engine=0 id host url what
    case "${engine}" in chromium) tag+=c n_engine="${N_CHROMIUM}" ;; firefox) tag+=f n_engine="${N_FIREFOX}" ;; esac
    if [ "${level}" = 1 ]; then n_engine="${N_FIREFOX}"; fi
    if [ "${scheme}" = http ]; then prefix=p; fi
    if [ "${case}" = head ]; then method=HEAD; fi
    host="${prefix}-${tag}-${case}.test"
    url="${scheme}://${host}/${case}"
    if [ "${scheme}" = http ]; then url="http://${host}:8080/${case}"; fi
    what="${tag} ${scheme} ${case}"
    echo "--- ${what}"

    # What the documents say it is.
    local outcome=ok status=200 reason=null low=1 high=1
    local eligible=$((n_engine < 3 ? n_engine : 3))
    case "${case}" in
    e200html)
        outcome=soft_block
        if [ "${level}" != 0 ]; then low="${eligible}" high="${eligible}"; fi
        ;;
    s204) status=204 ;;
    s205) status=205 ;;
    e404)
        status=404
        if [ "${scheme}" = http ]; then outcome=provider_error reason=navigation_failed high=3; fi
        ;;
    e500)
        outcome=provider_error status=500
        if [ "${level}" = 0 ]; then
            low=3 high=3
        else
            low=$((eligible < 2 ? 1 : 2)) high=3
        fi
        if [ "${level}" = 2 ]; then reason=navigation_failed low=1; fi
        ;;
    esac

    ask_cell "${url}" "${level}" "${engine}" "${method}" '"timeout_ms":90000'
    local first="${BODY}" first_status="${STATUS}"
    local asked_first attempts
    asked_first="$(count "${host}" "${method}" "/${case}")"
    attempts="$(value '.attempts | length' "${first}")"
    note "attempts: $(value '[.attempts[] | "\(.outcome)/\(.status)/\(.reason)"] | join(" ")' "${first}"), asked ${asked_first}, missing $(value '.missing | tojson' "${first}")"
    if [ "${reason}" = null ]; then
        equal "${what}: answered, outcome, status" "${first_status} $(value .outcome "${first}") $(value .status "${first}")" "200 ${outcome} ${status}"
    else
        equal "${what}: answered, outcome, status, reason" "${first_status} $(value .outcome "${first}") $(value .status "${first}") $(value .reason "${first}")" "200 ${outcome} ${status} ${reason}"
    fi
    if [ "${HELD}" != true ]; then note "$(head -c 900 <<< "${first}")"; fi
    equal "${what}: the site was asked once for each attempt" "asked ${asked_first}" "asked ${attempts:-none}"
    equal "${what}: the number of attempts" "$(within "${attempts:-0}" "${low}" "${high}")" yes
    if [ "${level}" != 0 ] && [ "${outcome}" = soft_block ]; then
        check "${what}: each retry by another persona" '([.attempts[].persona] | length) == ([.attempts[].persona] | unique | length)' "${first}"
    fi
    if [ "${scheme}" = http ]; then
        check "${what}: the site was asked over plain http only (control)" \
            "[.[] | select(.host == \"${host}\" and .path == \"/${case}\")] | length >= 1 and all(.scheme == \"http\")" "$(requests)"
    fi
    case "${outcome}" in
    soft_block)
        if [ "${level}" = 2 ]; then
            check "${what}: a block is named" '.block != null' "${first}"
        else
            check "${what}: the block is empty_body" '.block.type == "empty_body"' "${first}"
        fi
        ;;
    *)
        # A 5xx that Kage read itself is the signature file's "server error"; the
        # documents do not say whether the result names it, so it is only shown.
        if [ "${case}" = e500 ] && [ "${level}" != 2 ]; then
            note "block: $(value '.block | tojson' "${first}")"
        else
            check "${what}: no block" '.block == null' "${first}"
        fi
        ;;
    esac

    # The parts asked for: there, or named in `missing`; none named for a failure.
    local parts='["raw_body"]'
    if [ "${level}" = 2 ]; then parts='["raw_body","dom_html"]'; fi
    if [ "${outcome}" = ok ]; then
        check "${what}: every part asked for is there or named in missing" \
            ". as \$r | [${parts}[] | . as \$p | select(\$r[\$p] == null and ([\$r.missing[] | select(.what == \$p)] | length) == 0)] == []" "${first}"
    else
        check "${what}: a fetch that failed lists nothing as missing" '.missing == []' "${first}"
    fi
    check "${what}: not truncated" '.truncated == false' "${first}"
    case "${case}" in
    nolen | chunked)
        check "${what}: the site sent no length (control)" \
            "[.[] | select(.host == \"${host}\" and .path == \"/${case}\")] | length >= 1 and all(.contentLength == false)" "$(requests)"
        check "${what}: raw_body is the whole page" "(.raw_body // \"\") | startswith(\"<!doctype html>\") and contains(\"tail-of-${case}\") and endswith(\"</html>\")" "${first}"
        if [ "${level}" = 2 ]; then
            check "${what}: dom_html has the page's end" "(.dom_html // \"\") | contains(\"tail-of-${case}\")" "${first}"
        fi
        check "${what}: the body is kept as an artifact" '.artifacts.raw_body != null' "${first}"
        check "${what}: extract has the text, not thin" "(.extract.text // \"\") as \$t | (\$t | contains(\"tail-of-${case}\")) and .extract.thin_content == false" "${first}"
        ;;
    e200none | e404)
        if [ "${outcome}" = ok ]; then
            check "${what}: raw_body is null or empty" '(.raw_body // "") == ""' "${first}"
            check "${what}: extract is null or says nothing" '.extract == null or ((.extract.text // "") == "")' "${first}"
        else
            check "${what}: extract is null" '.extract == null' "${first}"
        fi
        ;;
    *)
        check "${what}: raw_body is null or empty" '(.raw_body // "") == ""' "${first}"
        check "${what}: extract is null" '.extract == null' "${first}"
        ;;
    esac
    if [ "${level}" = 2 ]; then
        check "${what}: dom_html is no error page of the browser's" \
            '(.dom_html // "") | test("chrome-error|neterror|HTTP ERROR|ERR_HTTP|isn.t working|File Not Found") | not' "${first}"
        if [ "${case}" = s204 ] || [ "${case}" = s205 ]; then
            check "${what}: no document" '.dom_html == null' "${first}"
        fi
    fi

    # What was stored.
    local part art
    for part in raw_body dom_html; do
        art="$(value ".artifacts.${part} // empty" "${first}")"
        [ -n "${art}" ] || continue
        call GET "/v1/artifacts/${art}"
        if [ "$(value ".${part} != null" "${first}")" = true ]; then
            equal "${what}: artifact ${part} can be read and is the inline body" "${STATUS} ${BODY}" "200 $(value ".${part}" "${first}")"
        else
            equal "${what}: artifact ${part} can be read" "${STATUS}" 200
        fi
    done
    id="$(value '.id // empty' "${first}")"
    call GET "/v1/results/${id}"
    equal "${what}: GET /v1/results says the same (members that differ)" "${STATUS} $(differs "${first}" "${BODY}")" "200 "

    # Again: from the cache or not (spec §15).
    local cacheable before
    cacheable="$(jq '(.outcome == "ok" or .outcome == "challenge_passed") and (.status >= 200 and .status < 300)
        and (.extract == null or .extract.thin_content == false) and all(.missing[]; .reason == "no_document")' <<< "${first}" 2> /dev/null)"
    before="$(count "${host}" "${method}" "/${case}")"
    CALL_LIMIT=100 ask_cell "${url}" "${level}" "${engine}" "${method}" '"timeout_ms":60000,"max_retries":0'
    if [ "${cacheable}" = true ]; then
        equal "${what}: again: from the cache, the site not asked" "${STATUS} $(value .cached) $(count "${host}" "${method}" "/${case}")" "200 true ${before}"
        equal "${what}: the cache hit says the same (members that differ)" "$(differs "${first}" "${BODY}")" ""
    else
        equal "${what}: again: answered, not from the cache" "$([ "${STATUS}" != 000 ] && echo answered) $(value '.cached == true')" "answered false"
        note "again: $(value '"\(.outcome) \(.reason) \(.status)"')"
    fi

    if [ "${case}" = head ]; then
        ask_cell "${url}" "${level}" "${engine}" GET '"timeout_ms":60000'
        equal "${what}: a GET after the HEAD is asked of the site, once" "${STATUS} $(value .outcome) $(value '.cached') $(count "${host}" GET "/${case}")" "200 ok false 1"
        check "${what}: and gets the page" "(.raw_body // \"\") | contains(\"tail-of-head\")"
    fi
}

# --- levels 0 and 1 ------------------------------------------------------------
for case in "${CASES[@]}"; do cell 0 - https "${case}"; done
for case in "${CASES[@]}"; do cell 1 - https "${case}"; done

echo "--- what a level refuses"
call POST /v1/fetch '{"url":"https://c-dom0.test/control","level":0,"include":["dom"]}'
problem 422 level_include_conflict "include dom at level 0 is refused (spec §16.5)"
equal "and the site was not asked" "$(count c-dom0.test GET /control)" 0
call POST /v1/fetch '{"url":"https://c-l2-head.test/head","level":2,"method":"HEAD"}'
problem 422 level_needs_http "HEAD at level 2 is refused"
equal "and the site was not asked" "$(count c-l2-head.test HEAD /head)" 0

# --- level 2, each engine behind a control: the browser does read the site -----
for engine in chromium firefox; do
    tag="l2${engine:0:1}"
    echo "--- ${tag} control"
    ask_cell "https://c-${tag}-control.test/control" 2 "${engine}" GET '"timeout_ms":90000'
    if [ "${STATUS} $(value .outcome)" = "200 ok" ] && [[ "$(value .dom_html)" == *tail-of-control* ]]; then
        pass "${tag}: the browser reads a page of the try's https site (control)"
        for case in "${CASES[@]}"; do
            [ "${case}" = head ] || cell 2 "${engine}" https "${case}"
        done
    else
        not_met "${tag}: the browser does not read the try's https site: ${STATUS} $(value .outcome) $(value .reason)"
        note "$(head -c 700 <<< "${BODY}")"
    fi
    # Over plain http: the browser's own page stands in for the empty error answer.
    cell 2 "${engine}" http e404
    cell 2 "${engine}" http e500
done

echo "--- and Kage is as it was"
equal "no panic in Kage's log" "$(klog | grep --count 'panicked at')" 0
equal "Kage did not restart" "$(restarts kage)" 0
finish
