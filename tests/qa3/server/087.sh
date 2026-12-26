#!/usr/bin/env bash
# try: long and odd links, statuses 600 to 999, zero characters and headers in a fetch, a batch, a flow and crawls at levels 0 to 3, with a kill and a cancel
# limit: 45m
#
# The numbers in the checks are those of "Expected" in the trier's page.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

T="$(mktemp --directory)"
HOSTS=(try-a.test try-b.test try-c.test try-d.test try-e.test try-f.test)

# --- the site ---------------------------------------------------------------
cat > "${OUT}/site087.mjs" <<'JS'
import http from 'node:http';

let log = [];
let delay = 0;
const WORDS = ('harbour lantern meadow ledger orchard ribbon cellar compass mirror saddle thimble violin ' +
  'walnut yonder quarry badger cobble fennel gimlet hollow inkwell juniper kettle morning').split(' ');
function words(seed) {
  let x = 7;
  for (const c of seed) x = (Math.imul(x, 31) + c.charCodeAt(0)) >>> 0;
  const out = [];
  for (let i = 0; i < 60; i++) {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    out.push(WORDS[(x >>> 8) % WORDS.length]);
  }
  return out.join(' ') + '.';
}
const sized = (base, name, total, tail) => {
  const head = `${base}/${name}?q=`;
  return head + 'a'.repeat(total - head.length - tail.length) + tail;
};
const seedLinks = (base) => [
  sized(base, 'long3000', 3000, 'zz'),
  sized(base, 'long6000', 6000, 'x'),
  sized(base, 'long6000', 6000, 'y'),
  sized(base, 'max', 8192, 'm'),
  sized(base, 'over', 8193, 'o'),
  sized(base, 'over', 9000, 'p'),
  '/dir\\sub\\page',
  '/bs?p=a\\b',
  '/pct/100%',
  '/pct?v=%zz&w=50%25',
  '/pct/a%20b',
  '/über/straße?q=grün',
  '/%C3%BCber/stra%C3%9Fe?q=gr%C3%BCn',
  '/страница/頁?ключ=значение',
  '/\u{1F600}?q=مرحبا',
  '/order?b=2&a=1',
  '/order?a=1&b=2',
  '/status/600',
  '/status/799',
  '/status/999',
  '/nul',
];
// What a browser asks for of all that: each address once, none above 8192.
const expected = (base) => {
  const all = seedLinks(base)
    .filter((h) => h !== '/order?a=1&b=2')
    .map((h) => new URL(h, `${base}/`))
    .filter((u) => u.href.length <= 8192)
    .map((u) => u.pathname + u.search);
  return [...new Set(['/', ...all, '/z%EF%BF%BDz', '/child-of-long'])].sort();
};
const attr = (s) => s.replaceAll('&', '&amp;').replaceAll('"', '&quot;');
const html = (title, body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1>${body}</body></html>`;
// Literal zero bytes, but in the two scripts, which hold the escape.
const nulPage =
  '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Ti\0tle</title>' +
  '<meta name="description" content="Des\0cr"><meta name="x\0name" content="v\0v">' +
  '<meta property="og:title" content="Og\0t"><meta http-equiv="content-language" content="de\0">' +
  '<script type="application/ld+json">{"@type":"Article","name":"Js\\u0000ld","k\\u0000ey":"v"}</script>' +
  '</head><body><main><h1>Head\0ing</h1>' +
  `<p>Bo\0dy of the page with the odd character. ${words('nul one')}</p><p>${words('nul two')}</p>` +
  '<p><a href="/z\0z">Li\0nk onwards</a></p></main>' +
  "<script>console.log('co\\u0000n');fetch('/data').then(r=>r.text()).then(()=>{})</script></body></html>";

http
  .createServer((req, res) => {
    const host = (req.headers.host ?? '').replace(/:\d+$/, '');
    const base = `http://${host}`;
    if (req.url.startsWith('/__')) {
      const u = new URL(req.url, base);
      if (u.pathname === '/__log') return res.end(JSON.stringify(log));
      if (u.pathname === '/__expected') return res.end(JSON.stringify(expected(base)));
      if (u.pathname === '/__reset') log = [];
      if (u.pathname === '/__delay') delay = Number(u.searchParams.get('ms'));
      return res.end('ok');
    }
    const kept = {};
    for (const name of ['accept', 'x-api-key', 'referer', 'user-agent', 'x-own']) {
      if (req.headers[name] !== undefined) kept[name] = String(req.headers[name]).slice(0, 200);
    }
    log.push({ at: new Date().toISOString(), url: req.url, headers: kept });
    const send = (status, body, type = 'text/html; charset=utf-8') =>
      setTimeout(() => {
        res.writeHead(status, { 'content-type': type });
        res.end(body);
      }, delay);
    const path = req.url.split('?')[0];
    const status = /^\/status\/(\d{3})$/.exec(path);
    if (path === '/favicon.ico') return send(404, 'none', 'text/plain');
    if (path === '/data') return send(200, '{"v":"x\0y"}', 'application/json');
    if (req.url === '/') {
      const list = seedLinks(base).map((h, i) => `<li><a href="${attr(h)}">link number ${i}</a></li>`).join('');
      return send(200, html('Shop', `<p>${words('seed')}</p><ul>${list}</ul>`));
    }
    if (status) {
      const code = Number(status[1]);
      return send(code, html(`Status ${code}`, `<p>${words(req.url)}</p><p><a href="/from-error">on from the error</a></p>`));
    }
    if (path === '/nul') return send(200, nulPage);
    const tag = `${path.slice(0, 20)} ${req.url.length} ${req.url.slice(-4).replace(/[<&]/g, '')}`;
    const on = path === '/long6000' && req.url.endsWith('x') ? '<p><a href="/child-of-long">the child of a long one</a></p>' : '';
    send(200, html(`Page ${tag}`, `<p>${words(req.url)}</p><p>${words(`${req.url}.`)}</p>${on}`));
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

up KAGE__JOBS__LEASE=15s || exit 3
for host in "${HOSTS[@]}"; do
    serve "${host}" "${OUT}/site087.mjs" || exit 3
done
add_rules <<'Y' > /dev/null
  try-a.test: { min_dwell: 500ms }
  try-b.test: { min_dwell: 500ms }
  try-c.test: { min_dwell: 500ms }
  try-d.test: { min_dwell: 500ms }
  try-e.test: { min_dwell: 500ms }
  try-f.test: { min_dwell: 500ms }
Y
must ready 180

# --- small helpers ------------------------------------------------------------
# Zero characters in every string and member name, the bodies aside (they are
# the bytes that came).
nuls() {
    jq '[walk(if type == "object" then del(.raw_body, .dom_html) else . end) | .. | (strings, (objects | keys_unsorted[]))] | map(explode | map(select(. == 0)) | length) | add // 0' <<< "$1"
}
said() {
    jq -S -c '{title: .extract.title, description: .extract.description, meta: .extract.meta, og: .extract.opengraph,
        jsonld: .extract.jsonld, text: .extract.text, xhr: [.xhr.responses[]?.body], console: [.console[]?.text]}' <<< "$1"
}
SHORT='def short: if length > 100 then "\(.[0:40])...\(.[-8:]) (\(length) chars)" else . end;'
short() { jq -R -r "${SHORT} short" <<< "$1"; }
sized() { # host name total tail
    local head="http://$1/$2?q=" tail="$4"
    printf '%s%s%s' "${head}" "$(head -c "$(($3 - ${#head} - ${#tail}))" /dev/zero | tr '\0' a)" "${tail}"
}
log_of() { get "http://$1/__log"; }
asked_of() { jq -c '[.[] | .url | select(. != "/favicon.ico" and . != "/data")]' <<< "$(log_of "$1")"; }
count_of() { jq length <<< "$(asked_of "$1")"; }
times_of() { jq --arg u "$2" '[.[] | select(.url == $u)] | length' <<< "$(log_of "$1")"; }
# members <level> <engine>: what a fetch or a job's defaults say besides.
members() {
    local m='"include":["extract","raw","headers"]'
    if [ "$1" -ge 2 ]; then
        m='"include":["extract","dom","headers","xhr","console"],"xhr":{"content_types":["application/json"]},"wait":{"until":"network_idle"}'
    fi
    if [ -n "$2" ]; then m+=",\"persona\":{\"engines\":[\"$2\"]}"; fi
    if [ "$1" = 3 ]; then m+=',"behavior":{"scroll_depth":0}'; fi
    echo "${m}"
}

# The check of zero characters can fail: a document that has two.
equal "0: the count of zero characters sees them" "$(nuls '{"a":"x\u0000y","k\u0000":1}')" 2
WANT="${T}/want.json"
get http://try-a.test/__expected > "${WANT}"
EXPECTED_N="$(jq length "${WANT}")"
note "the crawls should ask for ${EXPECTED_N} addresses"

VARIANTS=("0:" "1:firefox" "2:chromium" "2:firefox" "3:chromium" "3:firefox")

# === fetch: statuses ===========================================================
note "=== statuses in a fetch"
for variant in "${VARIANTS[@]}"; do
    level="${variant%%:*}" engine="${variant#*:}" tag="${variant/:/-}"
    for code in 600 799 999; do
        fetch "http://try-a.test/status/${code}?v=${tag}" "${level}" "$(members "${level}" "${engine}"),\"timeout_ms\":60000"
        note "${tag} ${code}: HTTP ${STATUS} in ${TOOK} s: $(value '[.outcome, .reason, .status, (.attempts | length), [.attempts[].status]] | tojson')"
        if [ "${STATUS}" != 200 ]; then
            fail "6/7: ${tag}: a page with status ${code} is answered 200" "HTTP ${STATUS} ${BODY:0:600}"
            continue
        fi
        check "6/7: ${tag}: ${code} is the status as it came, of the result and its last attempt" ".status == ${code} and .attempts[-1].status == ${code}"
        id="$(value .id)"
        call GET "/v1/results/${id}"
        check "6/7: ${tag}: the stored result of ${code} says it too" ".state == \"finished\" and .status == ${code}"
        n="$(times_of try-a.test "/status/${code}?v=${tag}")"
        equal "6/7: ${tag}: ${code} was asked no more than three times (${n})" "$([ "${n}" -ge 1 ] && [ "${n}" -le 3 ] && echo yes)" yes
    done
done

# === fetch: the zero character =================================================
note "=== a zero character in a fetch"
for variant in "${VARIANTS[@]}"; do
    level="${variant%%:*}" engine="${variant#*:}" tag="${variant/:/-}"
    fetch "http://try-a.test/nul?v=${tag}" "${level}" "$(members "${level}" "${engine}"),\"timeout_ms\":60000"
    answer="${BODY}"
    if [ "${STATUS}" != 200 ]; then
        fail "9: ${tag}: the page with a zero character is answered 200" "HTTP ${STATUS} ${BODY:0:600}"
        continue
    fi
    check "9: ${tag}: the page is ok" '.outcome == "ok"'
    id="$(value .id)"
    call GET "/v1/results/${id}"
    stored="${BODY}"
    note "${tag} stored: $(said "${stored}" | head -c 700)"
    equal "9: ${tag}: no zero character in the stored result" "$(nuls "${stored}")" 0
    check "9: ${tag}: title, description and JSON-LD name and key hold U+FFFD" \
        '.extract.title == "Ti\uFFFDtle" and .extract.description == "Des\uFFFDcr" and (.extract.jsonld[0] | .name == "Js\uFFFDld" and has("k\uFFFDey"))'
    check "12: ${tag}: the link with a zero character is listed under U+FFFD" 'any(.extract.links[]?; .url | endswith("/z%EF%BF%BDz"))'
    equal "10: ${tag}: zero characters in the answer of POST /v1/fetch" "$(nuls "${answer}")" 0
    equal "10: ${tag}: the answer and the stored result say the same" "$(said "${answer}")" "$(said "${stored}")"
    if [ "${level}" -ge 2 ]; then
        note "${tag}: xhr $(jq -c '[.xhr.responses[]? | [.url, .body]]' <<< "${stored}"), console $(jq -c '[.console[]?.text]' <<< "${stored}" | head -c 300)"
    else
        note "${tag}: zero characters in raw_body: $(jq '(.raw_body // "") | explode | map(select(. == 0)) | length' <<< "${stored}")"
    fi
done

# === fetch: long addresses =====================================================
note "=== long addresses in a fetch"
for variant in "0:" "1:firefox" "3:chromium" "3:firefox"; do
    level="${variant%%:*}" engine="${variant#*:}" tag="${variant/:/-}"
    for length in 3000 6000 8192; do
        url="$(sized try-a.test f "${length}" "-${tag}")"
        fetch "${url}" "${level}" "$(members "${level}" "${engine}"),\"timeout_ms\":60000,\"max_retries\":0"
        got="$(value '[.outcome, .status] | tojson')"
        final="$(value .final_url)"
        equal "20: ${tag}: ${length} bytes: got its page" "${got}" '["ok",200]'
        equal "20: ${tag}: ${length} bytes: final_url is the address" "$([ "${final}" = "${url}" ] && echo same || short "${final}")" same
        equal "20: ${tag}: ${length} bytes: asked once" "$(times_of try-a.test "${url#http://try-a.test}")" 1
    done
done

# --- refused above the limit
before="$(sql "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM requests)")"
long="$(sized try-a.test over 8193 z)"
fetch "${long}" 0
equal "19: a fetch of 8193 bytes is refused" "${STATUS}" 422
note "$(value '[.code, .field] | tojson')"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"http://try-a.test/ok\",\"${long}\"],\"defaults\":{\"level\":0}}"
equal "19: a batch with one of 8193 bytes is refused" "${STATUS}" 422
check "19: and names the item" '.item == 1'
call POST /v1/jobs "{\"type\":\"crawl\",\"seeds\":[\"${long}\"],\"defaults\":{\"level\":0}}"
equal "19: a crawl seeded with one of 8193 bytes is refused" "${STATUS}" 422
equal "19: nothing of them is stored" "$(sql "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM requests)")" "${before}"

# === batch =====================================================================
note "=== batches"
items_of() { # job file
    local cursor='' pages=0
    : > "$2.raw"
    while :; do
        call GET "/v1/jobs/$1/items?limit=7${cursor:+&cursor=${cursor}}"
        if [ "${STATUS}" != 200 ]; then fail "4: a page of the items of job $1" "HTTP ${STATUS} ${BODY:0:600}"; break; fi
        jq -c '.items[]' <<< "${BODY}" >> "$2.raw"
        cursor="$(jq -r '.next_cursor // empty | @uri' <<< "${BODY}")"
        pages=$((pages + 1))
        [ -n "${cursor}" ] && [ "${pages}" -lt 40 ] || break
    done
    jq -s . "$2.raw" > "$2"
}
for variant in "0:" "3:firefox" "2:chromium"; do
    level="${variant%%:*}" engine="${variant#*:}" tag="batch-${variant/:/-}"
    m="\"level\":${level},$(members "${level}" "${engine}")"
    u1="$(sized try-b.test b 6000 "-${tag}x")" u2="$(sized try-b.test b 6000 "-${tag}y")" u3="$(sized try-b.test b 8192 "-${tag}")"
    urls="\"${u1}\",\"${u2}\",\"${u3}\""
    for p in status/600 status/799 status/999 nul; do urls+=",\"http://try-b.test/${p}?v=${tag}\""; done
    job "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{${m}},\"webhook\":{\"url\":\"${HOOKS}/087/${tag}\",\"secret\":\"${HOOK_SECRET}\"}}"
    must equal "8: ${tag}: accepted" "${STATUS}" 201
    job_end "${JOB}" 600
    check "8: ${tag}: succeeded, seven of seven" '.state == "succeeded" and .items.total == 7 and .items.succeeded == 7'
    items_of "${JOB}" "${T}/${tag}.json"
    check "4: ${tag}: seven items, each once" 'map(.seq) == [range(7)]' "$(cat "${T}/${tag}.json")"
    check "8: ${tag}: statuses as they came" \
        '[.[] | select(.url | test("/status/")) | .result.status] == [600, 799, 999]' "$(cat "${T}/${tag}.json")"
    note "${tag}: $(jq -c '[.[] | [.outcome, .result.status]]' "${T}/${tag}.json")"
    nul="$(jq -c '.[] | select(.url | test("/nul")) | .result' "${T}/${tag}.json")"
    equal "9: ${tag}: no zero character in any item" "$(nuls "$(cat "${T}/${tag}.json")")" 0
    check "9: ${tag}: the item's title holds U+FFFD" '.extract.title == "Ti\uFFFDtle"' "${nul}"
    call GET "/v1/results/$(jq -r '.[] | select(.url | test("/nul")) | .request_id' "${T}/${tag}.json")"
    equal "10: ${tag}: the item and GET /v1/results say the same" "$(said "${nul}")" "$(said "${BODY}")"
    for u in "${u1}" "${u2}" "${u3}"; do
        equal "20: ${tag}: $(short "${u}") asked once" "$(times_of try-b.test "${u#http://try-b.test}")" 1
    done
done

# === flow ======================================================================
note "=== flows"
for variant in "2:chromium" "3:firefox"; do
    level="${variant%%:*}" engine="${variant#*:}" tag="flow-${variant/:/-}"
    job "{\"type\":\"flow\",\"level\":${level},\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"extract\"],\"actions\":[
        {\"action\":\"goto\",\"url\":\"http://try-b.test/nul?v=${tag}\"},
        {\"action\":\"extract\",\"include\":[\"extract\",\"dom\",\"console\"]},
        {\"action\":\"goto\",\"url\":\"http://try-b.test/status/999?v=${tag}\"},
        {\"action\":\"extract\",\"include\":[\"extract\"]}],
        \"webhook\":{\"url\":\"${HOOKS}/087/${tag}\",\"secret\":\"${HOOK_SECRET}\"}}"
    must equal "11: ${tag}: accepted" "${STATUS}" 201
    job_end "${JOB}" 400
    check "11: ${tag}: the flow ends succeeded" '.state == "succeeded"'
    items_of "${JOB}" "${T}/${tag}.json"
    note "${tag}: $(jq -c '[.[] | [.seq, .state, .outcome, .error, .result.status, .result.extract.title]]' "${T}/${tag}.json")"
    equal "11: ${tag}: no zero character in any item" "$(nuls "$(cat "${T}/${tag}.json")")" 0
    check "11: ${tag}: the extract step's title holds U+FFFD" 'any(.[]; .result.extract.title == "Ti\uFFFDtle")' "$(cat "${T}/${tag}.json")"
    check "8: ${tag}: a result says 999" 'any(.[]; .result.status == 999)' "$(cat "${T}/${tag}.json")"
    equal "8: ${tag}: each page asked once" "$(times_of try-b.test "/nul?v=${tag}") $(times_of try-b.test "/status/999?v=${tag}")" "1 1"
done

# === crawls ====================================================================
declare -A JOBS
crawl_start() { # name host level engine
    local m="\"level\":$3,\"include\":[\"extract\",\"headers\"]"
    if [ -n "$4" ]; then m+=",\"persona\":{\"engines\":[\"$4\"]}"; fi
    if [ "$3" = 3 ]; then m+=',"behavior":{"scroll_depth":0}'; fi
    get "http://$2/__reset" > /dev/null
    job "{\"type\":\"crawl\",\"seeds\":[\"http://$2/\"],\"max_depth\":2,\"max_pages\":40,\"defaults\":{${m}},\"webhook\":{\"url\":\"${HOOKS}/087/$1\",\"secret\":\"${HOOK_SECRET}\"}}"
    must equal "3: $1: accepted" "${STATUS}" 201
    JOBS[$1]="${JOB}"
}
# compare <asked-file> <level>: what is missing, what is too much, what came twice.
# A browser loads anew a page its tab goes back over (S §13, "An entry the
# persona goes back over"): of the three pages here that have links, a second
# asking at levels 2 and 3 is counted as that, and printed.
compare() {
    jq -n -c --slurpfile a "$1" --slurpfile w "${WANT}" --argjson level "$2" "${SHORT}"'
        def passed: . == "/" or . == "/nul" or (startswith("/long6000?") and endswith("x"));
        $a[0] as $a | $w[0] as $w
        | [$a | group_by(.)[] | select(length > 1) | {url: .[0], n: length}] as $more
        | {missing: (($w - $a) | map(short)), extra: (($a - $w) | map(short)),
           twice: [$more[] | select($level < 2 or (.url | passed | not)) | .url |= short],
           gone_back_over: [$more[] | select($level >= 2 and (.url | passed)) | .url |= short]}'
}
told() { [ "$(ends_of "$1" | jq length)" -ge 1 ]; }
ends_of() { hooks_seen | jq -c --arg p "/087/$1" '[.[] | select(.path == $p and .answered < 300 and .event != "job.progress")] | unique_by(.delivery)'; }
report_of() { # name: the end event and the list say what the job says
    local id="${JOBS[$1]}" job ends state
    call GET "/v1/jobs/${id}"
    job="${BODY}"
    until_true 180 "$1: its end is told" told "$1"
    ends="$(ends_of "$1")"
    equal "5: $1: one event of its end" "$(jq length <<< "${ends}")" 1
    equal "5: $1: the event's state and crawl counts are the job's" \
        "$(jq -S -c '.[0].body.job | [.state, .crawl]' <<< "${ends}")" "$(jq -S -c '[.state, .crawl]' <<< "${job}")"
    call GET "/v1/jobs?limit=200"
    state="$(jq -r .state <<< "${job}")"
    check "5: $1: the list of jobs has it once, in its state" "[.jobs[] | select(.id == \"${id}\") | .state] == [\"${state}\"]"
}

crawl_checks() { # name host level
    local name="$1" host="$2" level="$3" id="${JOBS[$1]}" asked="${T}/$1.asked" items="${T}/$1.items"
    job_end "${id}" 1500
    note "${name}: $(value '{state, error, items, crawl: (.crawl | del(.sitemaps))} | tojson')"
    check "3: ${name}: succeeded, ended completed" '.state == "succeeded" and .crawl.ended == "completed"'
    check "2: ${name}: the two links above 8192 bytes are counted invalid_url" '.crawl.skipped.invalid_url == 2'
    check "8: ${name}: every page asked is fetched or failed" '.crawl.fetched + .crawl.failed == .crawl.pages'
    asked_of "${host}" > "${asked}"
    local diff
    diff="$(compare "${asked}" "${level}")"
    note "${name}: asked $(jq length "${asked}") times: ${diff}"
    check "1: ${name}: every address is asked for" '.missing == []' "${diff}"
    check "1: ${name}: and no other" '.extra == []' "${diff}"
    check "1: ${name}: none twice" '.twice == []' "${diff}"
    items_of "${id}" "${items}"
    check "4: ${name}: items are numbered once each" 'length > 0 and map(.seq) == [range(length)]' "$(jq -c 'map({seq})' "${items}")"
    equal "4: ${name}: as many items as addresses" "$(jq length "${items}")" "${EXPECTED_N}"
    equal "4: ${name}: no address has two items" "$(jq '(map(.url) | length) - (map(.url) | unique | length)' "${items}")" 0
    equal "3: ${name}: items that are not succeeded" "$(jq -c "${SHORT}"' [.[] | select(.state != "succeeded") | [(.url | short), .state, .outcome, .error]]' "${items}")" '[]'
    local wrong='' rid url
    while IFS=$'\t' read -r rid url; do
        call GET "/v1/results/${rid}"
        if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ] || [ "$(value .final_url)" != "${url}" ]; then
            wrong+="$(short "${url}"): HTTP ${STATUS} $(value '[.outcome, .reason, .status] | tojson') final_url $(short "$(value .final_url)")"$'\n'
        fi
    done < <(jq -r '.[] | [.request_id, .url] | join("\t")' "${items}")
    equal "3: ${name}: every item's result is ok with the address as final_url" "${wrong}" ''
    check "8: ${name}: the status items say 600, 799, 999" \
        '[.[] | select(.url | test("/status/")) | .result.status] | sort == [600, 799, 999]' "$(cat "${items}")"
    equal "9: ${name}: no zero character in any item" "$(nuls "$(cat "${items}")")" 0
    check "9: ${name}: the title of the page with one holds U+FFFD" 'any(.[]; .result.extract.title == "Ti\uFFFDtle")' "$(cat "${items}")"
    report_of "${name}"
}

note "=== crawls, six side by side"
crawl_start c0 try-a.test 0 ''
crawl_start c1 try-b.test 1 firefox
crawl_start c2c try-c.test 2 chromium
crawl_start c2f try-d.test 2 firefox
crawl_start c3c try-e.test 3 chromium
crawl_start c3f try-f.test 3 firefox
crawl_checks c0 try-a.test 0
crawl_checks c1 try-b.test 1
crawl_checks c2c try-c.test 2
crawl_checks c2f try-d.test 2
crawl_checks c3c try-e.test 3
crawl_checks c3f try-f.test 3

# === the server is killed in the middle ========================================
note "=== kill"
get "http://try-a.test/__delay?ms=4000" > /dev/null
get "http://try-c.test/__delay?ms=1500" > /dev/null
crawl_start k0 try-a.test 0 ''
crawl_start k2 try-c.test 2 chromium
in_middle() { [ "$(count_of try-a.test)" -ge 7 ] && [ "$(count_of try-c.test)" -ge 6 ]; }
until_true 600 "both crawls are in their middle" in_middle
n0="$(count_of try-a.test)" n2="$(count_of try-c.test)"
running="$(sql "SELECT count(*) FROM jobs WHERE kind = 'crawl' AND state = 'running'")"
svc kill kage > /dev/null 2>&1
note "killed at $(date -u +%T) with ${n0} and ${n2} of ${EXPECTED_N} asked, ${running} crawls running; under way: $(short "$(jq -r '.[-1]' <<< "$(asked_of try-a.test)")") and $(short "$(jq -r '.[-1]' <<< "$(asked_of try-c.test)")")"
if [ "${n0}" -ge "${EXPECTED_N}" ] || [ "${n2}" -ge "${EXPECTED_N}" ] || [ "${running}" != 2 ]; then
    not_met "14: both crawls were under way at the kill"
else
    pass "14: both crawls were under way at the kill"
fi
keep_logs
svc start kage > /dev/null 2>&1
up_again() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
until_true 180 "the server is ready again" up_again
for pair in k0:try-a.test:0 k2:try-c.test:2; do
    IFS=: read -r name host level <<< "${pair}"
    job_end "${JOBS[$name]}" 1500
    note "${name} ended at $(date -u +%T): $(value '{state, error, items, crawl: (.crawl | del(.sitemaps))} | tojson')"
    check "14: ${name}: succeeded, ended completed" '.state == "succeeded" and .crawl.ended == "completed"'
    check "14: ${name}: the two above the limit are still two" '.crawl.skipped.invalid_url == 2'
    asked_of "${host}" > "${T}/${name}.asked"
    diff="$(compare "${T}/${name}.asked" "${level}")"
    note "${name}: ${diff}"
    check "14: ${name}: every address was asked" '.missing == []' "${diff}"
    check "14: ${name}: and no other" '.extra == []' "${diff}"
    check "14: ${name}: at most the one under way was asked twice" '(.twice | length) <= 1 and all(.twice[]; .n == 2)' "${diff}"
    items_of "${JOBS[$name]}" "${T}/${name}.items"
    equal "14: ${name}: one item for each address" "$(jq '[length, (map(.url) | unique | length)] | tojson' -r "${T}/${name}.items")" "[${EXPECTED_N},${EXPECTED_N}]"
    equal "14: ${name}: items that are not succeeded" "$(jq -c "${SHORT}"' [.[] | select(.state != "succeeded") | [(.url | short), .state, .outcome, .error]]' "${T}/${name}.items")" '[]'
    report_of "${name}"
done
for host in try-a.test try-c.test; do get "http://${host}/__delay?ms=0" > /dev/null; done

# === a cancel in the middle ====================================================
note "=== cancel"
get "http://try-d.test/__delay?ms=3000" > /dev/null
get "http://try-f.test/__delay?ms=1500" > /dev/null
crawl_start x0 try-d.test 0 ''
crawl_start x3 try-f.test 3 firefox
for pair in x0:try-d.test:0 x3:try-f.test:3; do
    IFS=: read -r name host level <<< "${pair}"
    some() { [ "$(count_of "${host}")" -ge 5 ]; }
    until_true 600 "${name} is in its middle" some
    call GET "/v1/jobs/${JOBS[$name]}"
    state="$(value .state)" n="$(count_of "${host}")"
    call POST "/v1/jobs/${JOBS[$name]}/cancel"
    note "${name}: cancelled with state ${state}, ${n} of ${EXPECTED_N} asked: HTTP ${STATUS}"
    if [ "${state}" = running ] && [ "${n}" -lt "${EXPECTED_N}" ]; then pass "15: ${name}: cancelled in its middle"; else not_met "15: ${name}: cancelled in its middle"; fi
done
for pair in x0:try-d.test:0 x3:try-f.test:3; do
    IFS=: read -r name host level <<< "${pair}"
    job_end "${JOBS[$name]}" 300
    note "${name}: $(value '{state, error, items, crawl: (.crawl | del(.sitemaps))} | tojson')"
    check "15: ${name}: cancelled, and ended says so" '.state == "cancelled" and .crawl.ended == "cancelled"'
    n="$(count_of "${host}")"
    sleep 20
    equal "15: ${name}: nothing is asked after the end" "$(count_of "${host}")" "${n}"
    asked_of "${host}" > "${T}/${name}.asked"
    check "15: ${name}: none asked twice" '.twice == [] and .extra == []' "$(compare "${T}/${name}.asked" "${level}")"
    items_of "${JOBS[$name]}" "${T}/${name}.items"
    note "${name}: items $(jq -c 'group_by(.state) | map({(.[0].state): length}) | add' "${T}/${name}.items")"
    check "15: ${name}: no item is open" 'all(.[]; .state == "succeeded" or .state == "failed" or .state == "cancelled")' "$(jq -c 'map({state})' "${T}/${name}.items")"
    report_of "${name}"
done
for host in try-d.test try-f.test; do get "http://${host}/__delay?ms=0" > /dev/null; done

# === headers and credentials ===================================================
note "=== headers"
MARK="zqmark087r${RANDOM}${RANDOM}"
SECRET="zqsecret087r${RANDOM}${RANDOM}"
get http://try-e.test/__reset > /dev/null
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"http://try-e.test/h1\"],\"items\":[{\"url\":\"http://try-e.test/h2\",\"headers\":{\"X-Own\":\"own-value\",\"User-Agent\":\"Try/1.0\"}}],\"defaults\":{\"level\":0,\"headers\":{\"Accept\":\"text/html\",\"X-Api-Key\":\"${MARK}\",\"Referer\":\"http://try-e.test/from\"}}}"
must equal "16: a batch with ordinary headers is accepted" "${STATUS}" 201
job_end "$(value .id)" 200
check "16: it succeeds" '.state == "succeeded" and .items.succeeded == 2'
seen="$(log_of try-e.test)"
note "h1 and h2 came with: $(jq -c '[.[] | {url, names: (.headers | keys)}]' <<< "${seen}")"
check "16: the item without headers has the defaults'" \
    "any(.[]; .url == \"/h1\" and .headers[\"x-api-key\"] == \"${MARK}\" and .headers.accept == \"text/html\" and .headers.referer == \"http://try-e.test/from\")" "${seen}"
check "16: the item with its own has those in their place" \
    'any(.[]; .url == "/h2" and .headers["x-own"] == "own-value" and .headers["user-agent"] == "Try/1.0" and (.headers | has("x-api-key") | not))' "${seen}"

refused() { # what path json code [jq of the problem]
    call POST "$2" "$3"
    note "$1: HTTP ${STATUS} $(jq -c '{code, header, field, item}' <<< "${BODY}" 2> /dev/null)"
    if [ "${STATUS}" = 422 ] && [ "$(value .code)" = "$4" ] && [ "$(value "${5:-true}")" = true ]; then
        pass "17: $1 is $4"
    else
        fail "17: $1 is $4" "HTTP ${STATUS} ${BODY//${SECRET}/<secret>}"
    fi
    case "${BODY}" in *"${SECRET}"*) fail "18: $1: the refusal does not repeat the credential" ;; esac
}
B='{"type":"batch","urls":["http://try-e.test/r"],"defaults":{"level":0,"headers":{'
refused "Authorization in defaults.headers" /v1/jobs "${B}\"Authorization\":\"Bearer ${SECRET}\"}}}" header_denied '.header == "Authorization"'
refused "cookie in defaults.headers, every item with its own" /v1/jobs \
    "{\"type\":\"batch\",\"items\":[{\"url\":\"http://try-e.test/r\",\"headers\":{\"Accept\":\"*/*\"}}],\"defaults\":{\"level\":0,\"headers\":{\"cookie\":\"s=${SECRET}\"}}}" header_denied
refused "' Authorization' in defaults" /v1/jobs "${B}\" Authorization\":\"Bearer ${SECRET}\"}}}" header_invalid
refused "'Cookie<tab>' in defaults" /v1/jobs "${B}\"Cookie\\t\":\"s=${SECRET}\"}}}" header_invalid
refused "'Authorization<newline>' in defaults" /v1/jobs "${B}\"Authorization\\n\":\"Bearer ${SECRET}\"}}}" header_invalid
refused "a no-break space before Cookie in defaults" /v1/jobs "${B}\"\\u00a0Cookie\":\"s=${SECRET}\"}}}" header_invalid
I='{"type":"batch","urls":["http://try-e.test/r"],"defaults":{"level":0},"items":[{"url":"http://try-e.test/s","headers":{'
refused "Cookie in an item" /v1/jobs "${I}\"Cookie\":\"s=${SECRET}\"}}]}" header_denied '.item == 1'
refused "'AUTHORIZATION ' in an item" /v1/jobs "${I}\"AUTHORIZATION \":\"Bearer ${SECRET}\"}}]}" header_invalid '.item == 1'
C='{"type":"crawl","seeds":["http://try-e.test/"],"defaults":{"level":0,"headers":{'
refused "Authorization in a crawl's defaults" /v1/jobs "${C}\"authorization\":\"Bearer ${SECRET}\"}}}" header_denied
refused "'Cookie ' in a crawl's defaults" /v1/jobs "${C}\"Cookie \":\"s=${SECRET}\"}}}" header_invalid
refused "' Authorization' in a fetch" /v1/fetch "{\"url\":\"http://try-e.test/r\",\"level\":0,\"headers\":{\" Authorization\":\"Bearer ${SECRET}\"}}" header_invalid
refused "'Cookie<cr><lf>' in a fetch" /v1/fetch "{\"url\":\"http://try-e.test/r\",\"level\":0,\"headers\":{\"Cookie\\r\\n\":\"s=${SECRET}\"}}" header_invalid
fetch http://try-e.test/value 0 "\"headers\":{\"Authorization\":\"Bearer ${SECRET}\\n\"}"
note "a credential whose value ends with a newline: HTTP ${STATUS} $(value '[.code, .header, .outcome] | tojson')"
equal "17: nothing of a refused one reached the site" "$(jq '[.[] | select(.url == "/r" or .url == "/s")] | length' <<< "$(log_of try-e.test)")" 0
fetch http://try-e.test/carry 0 "\"headers\":{\"Cookie\":\"s=${SECRET}\",\"Authorization\":\"Bearer ${SECRET}\"}"
check "18: a level-0 fetch with a credential gets its page" '.outcome == "ok"'

columns="$(sql "SELECT table_name, column_name, udt_name FROM information_schema.columns WHERE table_schema = 'public' AND udt_name IN ('text', 'jsonb', 'json', 'varchar', '_text', 'bytea') ORDER BY 1, 2")"
holds() { # word: every column that has it
    local query='' table column type condition
    while IFS='|' read -r table column type; do
        [ -n "${table}" ] || continue
        if [ "${type}" = bytea ]; then condition="position(convert_to('$1', 'UTF8') in \"${column}\") > 0"; else condition="\"${column}\"::text LIKE '%$1%'"; fi
        query+="${query:+ UNION ALL }SELECT '${table}.${column}', count(*) FROM \"${table}\" WHERE ${condition} HAVING count(*) > 0"
    done <<< "${columns}"
    sql "${query}" 2>&1
}
note "searched $(grep -c . <<< "${columns}") columns; the ordinary X-Api-Key is in: $(holds "${MARK}" | tr '\n' ' ')"
equal "18: the search finds a word that is stored" "$([ -n "$(holds "${MARK}")" ] && echo yes)" yes
equal "18: the credential is in no column" "$(holds "${SECRET}")" ''
equal "18: and in no line of the log" "$(klog | grep --count "${SECRET}")" 0

note "=== books"
note "panics or errors of the sidecars: $(klog browser-chromium | grep -c '"level":50') chromium, $(klog browser-firefox | grep -c '"level":50') firefox"
books 600
finish
