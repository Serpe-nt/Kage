#!/usr/bin/env bash
# try: crawls of 64 pages at level 0 and 3 with sitemaps, traps and a max_pages cut, counted by the job's view, its items and the site's log
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${SEED:-52052}"
note "seed of the pages' words: ${SEED}"

# ---------------------------------------------------------------- the site
cat > "${OUT}/site052.mjs" <<'JS'
import http from 'node:http';

const seed = Number(process.argv[2] ?? '1');
const vocabulary = [];
for (const a of ['ba', 'ce', 'di', 'fo', 'gu', 'ha', 'ji', 'ko', 'lu', 'me', 'ni', 'po', 'ra', 'se', 'ti', 'vo', 'wu', 'za'])
  for (const b of ['bel', 'cor', 'dan', 'fin', 'gol', 'hem', 'kir', 'lum', 'mar', 'nes', 'pil', 'rud', 'sol', 'tav', 'wex', 'zin', 'quo', 'yar'])
    vocabulary.push(a + b);
// Words of a page: the same for the same name and seed, different for another.
function words(name, count) {
  let state = (seed ^ 0x9e3779b9) >>> 0;
  for (const c of name) state = Math.imul(state ^ c.charCodeAt(0), 16777619) >>> 0;
  const out = [];
  for (let i = 0; i < count; i += 1) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    out.push(vocabulary[(state >>> 8) % vocabulary.length]);
  }
  return out.join(' ');
}
const link = (href, text, extra = '') => `<p><a href="${href}"${extra}>${text}</a></p>`;
// `name` is what the words are made from: the copy of a page takes its name.
const html = (name, links) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${name}</title></head><body>` +
  `<header><nav><a href="/">Home</a> <a href="/about">About</a></nav></header>` +
  `<main><h1>${name}</h1><p>${words(name, 30)}.</p>${links}<p>${words(name + ':2', 30)}.</p></main>` +
  `<footer>The same footer everywhere.</footer></body></html>`;

function page(path, host) {
  if (path === '/')
    return html('home',
      link('/moved', 'Moved') +
      [1, 2, 3, 4, 5, 6].map((n) => link(`/s${n}`, `Section ${n}`)).join('') +
      link('/gone', 'Gone') + link('/secret/plans', 'Plans') + link('/secret/notes', 'Notes') +
      link('/files/report.pdf', 'Report') + link('/files/photo.jpg', 'Photo') +
      link('http://try-f.test/elsewhere', 'Elsewhere') +
      link('/hidden/trap', 'Nobody sees this', ' style="display:none"') +
      link('/copy', 'A copy') + link('/again', 'Once again') +
      link('/q?b=2&a=1&utm_source=qa#top', 'A query') + link('/trap', 'A way round'));
  let m = /^\/s([1-6])$/.exec(path);
  if (m) {
    const n = m[1];
    let links = [1, 2, 3, 4, 5, 6, 7, 8].map((a) => link(`/s${n}/a${a}`, `Article ${n}.${a}`)).join('');
    if (n === '2') links += link('/secret/plans', 'Plans');
    if (n === '3') links += link('/q?a=1&b=2', 'A query');
    if (n === '6') links += link('/landed', 'Where it went');
    return html(`section ${n}`, links);
  }
  m = /^\/s([1-6])\/a([1-8])$/.exec(path);
  if (m) return html(`article ${m[1]}.${m[2]}`, link(`${path}/comments`, 'more') + link(`/s${m[1]}`, 'back'));
  // Word for word /s1; only where its first link leads differs. It copies a page
  // that stands before it on the home page, so it is read after it in any order.
  if (path === '/copy') return html('section 1', [1, 2, 3, 4, 5, 6, 7, 8].map((a) => link(a === 1 ? '/ghost' : `/s1/a${a}`, `Article 1.${a}`)).join(''));
  if (['/landed', '/about', '/q', '/orphan/map', '/orphan/named'].includes(path)) return html(path, link('/', 'back'));
  // What nobody should ask for is there all the same.
  if (/\/comments$|^\/(secret|hidden|files)\/|^\/(ghost|from-gone|elsewhere|from-map)$/.test(path)) return html(path, link('/', 'back'));
  return null;
}
const urlset = (urls) =>
  `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${urls.map((u) => `<url><loc>${u}</loc><lastmod>2026-01-02</lastmod></url>`).join('')}</urlset>`;

const log = [];
http
  .createServer((req, res) => {
    const host = req.headers.host;
    const url = new URL(req.url, `http://${host}`);
    if (url.pathname === '/__log') {
      res.end(JSON.stringify(log));
      return;
    }
    const entry = { n: log.length + 1, at: new Date().toISOString(), method: req.method, url: req.url,
      from: req.socket.remoteAddress, referer: req.headers.referer ?? null, ua: req.headers['user-agent'] ?? '' };
    log.push(entry);
    console.log(entry.at, entry.from, entry.method, entry.url);
    const send = (status, body, type = 'text/html; charset=utf-8', headers = {}) => {
      res.writeHead(status, { 'content-type': type, ...headers });
      res.end(body);
    };
    const own = (p) => `http://${host}${p}`;
    const to = { '/moved': '/landed', '/again': '/s1', '/trap': '/secret/trapped' }[url.pathname];
    if (to) return send(302, '', 'text/html', { location: to });
    if (url.pathname === '/robots.txt') return send(200, `User-agent: *\nDisallow: /s6\nSitemap: ${own('/robots-map.xml')}\n`, 'text/plain');
    if (url.pathname === '/sitemap.xml')
      return send(200, `<?xml version="1.0" encoding="UTF-8"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${['/sm-pages.xml', '/secret/sitemap.xml', '/sm-missing.xml'].map((p) => `<sitemap><loc>${own(p)}</loc></sitemap>`).join('')}</sitemapindex>`, 'application/xml');
    if (url.pathname === '/sm-pages.xml')
      return send(200, urlset([own('/orphan/map'), own('/about'), own('/secret/from-map'), 'http://try-f.test/from-map']), 'application/xml');
    if (url.pathname === '/named.xml') return send(200, urlset([own('/orphan/named')]), 'application/xml');
    if (url.pathname === '/gone') return send(404, html('gone', link('/from-gone', 'from an error page')));
    const body = page(url.pathname, host);
    return body === null ? send(404, html('not here', '')) : send(200, body);
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

# ---------------------------------------------------------------- the counting
cat > "${OUT}/count.jq" <<'JQ'
def norm: sub("^https?://[^/]+"; "") | sub("#.*$"; "")
  | split("?") as $p
  | if ($p | length) > 1
    then ($p[1] | split("&") | map(select(startswith("utm_") | not)) | sort | join("&")) as $q
      | $p[0] + (if $q == "" then "" else "?" + $q end)
    else $p[0] end;
def is_map: . == "/sitemap.xml" or startswith("/sm-") or . == "/named.xml" or . == "/secret/sitemap.xml";
def tally: reduce .[] as $k ({}; .[$k] += 1);
def page_asks: map(select(.url != "/favicon.ico" and (.url | norm | is_map | not)));
# What the log and the items do not agree on; [] when they tell one story.
def wrong($log; $items; $level):
  ([$items[] | .url | norm]) as $urls
  | ([$items[] | select(.result.final_url != null and (.result.final_url | norm) != (.url | norm))
      | .result.final_url | norm | select($level == 3 or (startswith("/secret/") | not))]) as $hops
  | (($urls + $hops) | tally) as $base
  | ($log | page_asks | map(.url | norm) | tally) as $asked
  | ([$items[] | .crawl.backs // 0] | add // 0) as $backs
  | [ ($log[] | select(.url | startswith("/robots")) | "1: asked for \(.url)"),
      ($urls | tally | to_entries[] | select(.value > 1) | "2: \(.value) items of \(.key)"),
      ($asked | to_entries[] | select($base[.key] == null) | "2/3/4: asked \(.value)x, is no item and no redirect end: \(.key)"),
      ($urls[] | select($asked[.] == null) | "2: an item that was never asked: \(.)"),
      (if $level == 0
       then ($base | to_entries[] | select($asked[.key] != null and $asked[.key] != .value)
             | "2: \(.key) asked \($asked[.key])x, expected \(.value)x")
       else ([$asked | to_entries[] | select($base[.key] != null) | [.value - $base[.key], 0] | max] | add // 0) as $more
         | select($more > $backs) | "2: \($more) asks beyond one each, the items' backs add up to \($backs)"
       end) ];
JQ
jqc() { local f="$1"; shift; jq -L "${OUT}" "$@" "include \"count\"; ${f}"; }

# The counting is seen to fail: a doubled page, robots.txt, a denied path.
self='{"items":[{"url":"http://h/a","result":{},"crawl":{}},{"url":"http://h/b?utm_x=1","result":{},"crawl":{}}],"log":[{"url":"/a"},{"url":"/a"},{"url":"/b"},{"url":"/robots.txt"},{"url":"/secret/x"}]}'
found="$(jqc 'wrong(.log; .items; 0) | length' <<< "${self}")"
equal "self-test: the counting reports the four faults of a doctored log" "${found}" 4
equal "self-test: and none in a clean one" "$(jqc 'wrong(.log; .items; 0) | length' <<< "$(jq -c '.log |= [.[0], .[2]]' <<< "${self}")")" 0

# ---------------------------------------------------------------- the world
up || exit 3
for one in a b c d e f; do serve "try-${one}.test" "${OUT}/site052.mjs" "${SEED}" || exit 3; done
log_of() { get "http://try-$1.test/__log"; }

deny='"deny":["/secret/"]'
slow3='"defaults":{"level":3,"behavior":{"scroll_depth":0,"dwell_ms":2000}}'
plain='"defaults":{"level":0}'
start() { job "$2"; [ -n "${JOB}" ] || { fail "$1: the crawl is accepted" "HTTP ${STATUS} ${BODY}"; finish; }; IDS[$1]="${JOB}"; note "$1: ${JOB}"; }
declare -A IDS
start L0 "{\"type\":\"crawl\",\"seeds\":[\"http://try-a.test/\"],${deny},\"max_depth\":2,\"max_pages\":200,\"use_sitemaps\":true,\"sitemaps\":[\"http://try-a.test/named.xml\"],${plain}}"
start L3 "{\"type\":\"crawl\",\"seeds\":[\"http://try-b.test/\"],${deny},\"max_depth\":2,\"max_pages\":200,\"use_sitemaps\":true,\"sitemaps\":[\"http://try-b.test/named.xml\"],${slow3}}"
start CUT0 "{\"type\":\"crawl\",\"seeds\":[\"http://try-c.test/\"],${deny},\"max_depth\":2,\"max_pages\":20,${plain}}"
start CUT3 "{\"type\":\"crawl\",\"seeds\":[\"http://try-d.test/\"],${deny},\"max_depth\":2,\"max_pages\":9,${slow3}}"
start NAMED "{\"type\":\"crawl\",\"seeds\":[\"http://try-e.test/\"],${deny},\"max_depth\":0,\"sitemaps\":[\"http://try-e.test/named.xml\"],${plain}}"

# Sample every view until all have ended.
terminal() { case "$1" in succeeded | partial | failed | cancelled) return 0 ;; *) return 1 ;; esac; }
begun="${SECONDS}" last_note=0
while :; do
    open=0
    for name in L0 L3 CUT0 CUT3 NAMED; do
        [ -f "${OUT}/${name}.done" ] && continue
        call GET "/v1/jobs/${IDS[${name}]}"
        [ "${STATUS}" = 200 ] || { note "${name}: HTTP ${STATUS}"; open=1; continue; }
        jq -c . <<< "${BODY}" >> "${OUT}/${name}.views"
        if terminal "$(value .state)"; then
            touch "${OUT}/${name}.done"
            note "${name} $(value .state) after $((SECONDS - begun)) s: $(jq -c '{items, crawl}' <<< "${BODY}")"
        else
            open=1
        fi
    done
    [ "${open}" = 0 ] && break
    if [ $((SECONDS - last_note)) -ge 120 ]; then
        last_note="${SECONDS}"
        for name in L0 L3 CUT0 CUT3 NAMED; do
            [ -f "${OUT}/${name}.done" ] || note "$((SECONDS - begun)) s ${name}: $(tail -n 1 "${OUT}/${name}.views" | jq -c '{state, paused, pages: .crawl.pages, fetched: .crawl.fetched}')"
        done
    fi
    if [ $((SECONDS - begun)) -ge 1500 ]; then
        for name in L0 L3 CUT0 CUT3 NAMED; do
            [ -f "${OUT}/${name}.done" ] || fail "${name}: the crawl ended within 1500 s" "$(tail -n 1 "${OUT}/${name}.views")"
        done
        break
    fi
    sleep 3
done

# items <name>: all of them, by pages of 25, into ${OUT}/<name>.items.json
items() {
    local cursor='' pages=0
    : > "${OUT}/$1.pages"
    while [ "${pages}" -lt 40 ]; do
        call GET "/v1/jobs/${IDS[$1]}/items?limit=25${cursor:+&cursor=${cursor}}"
        [ "${STATUS}" = 200 ] || { fail "13: $1: a page of items" "HTTP ${STATUS} ${BODY}"; break; }
        jq -c '.items[] | .result |= (if . == null then null else {status, reason, final_url} end)' <<< "${BODY}" >> "${OUT}/$1.pages"
        pages=$((pages + 1))
        cursor="$(value '.next_cursor // empty')"
        [ -n "${cursor}" ] || break
    done
    jq -s . "${OUT}/$1.pages" > "${OUT}/$1.items.json"
}

# common <name> <site letter> <level> <max_pages>
common() {
    local name="$1" site="$2" level="$3" max="$4" view items log
    items "${name}"
    log_of "${site}" > "${OUT}/${name}.log.json"
    view="$(tail -n 1 "${OUT}/${name}.views")"
    items="$(cat "${OUT}/${name}.items.json")"
    log="$(cat "${OUT}/${name}.log.json")"
    echo "==> ${name}: view $(jq -c '{state, error, items, crawl}' <<< "${view}")"
    note "${name}: requests by path: $(jqc 'page_asks | map(.url | norm) | tally | to_entries | map("\(.key)=\(.value)") | join(" ")' -r <<< "${log}")"
    note "${name}: sitemap requests: $(jqc '[.[] | select(.url | norm | is_map) | "\(.n) \(.url) from \(.from) \(.ua[0:30])"] | join("; ")' -r <<< "${log}")"
    note "${name}: page requests from: $(jqc 'page_asks | map(.from) | tally' -c <<< "${log}")"
    equal "1-4: ${name}: the log and the items tell one story" \
        "$(jqc 'wrong($l[0]; $i[0]; $level) | join("\n")' -r --null-input --slurpfile l "${OUT}/${name}.log.json" --slurpfile i "${OUT}/${name}.items.json" --argjson level "${level}")" ""
    check "8: ${name}: items.total = pages = fetched + failed, nothing left in hand" \
        '.items.total == .crawl.pages and .crawl.pages == .crawl.fetched + .crawl.failed and .items.total == .items.succeeded + .items.failed and .items.pending == 0 and .crawl.fetching == 0 and .crawl.waiting == 0' "${view}"
    equal "8: ${name}: failed is the failed items and the error statuses" "$(jq .crawl.failed <<< "${view}")" \
        "$(jq '[.[] | select(.state == "failed" or ((.result.status // 0) >= 400))] | length' <<< "${items}")"
    equal "8: ${name}: ended is null until the job is at rest, pages never above max_pages" \
        "$(jq -s --argjson max "${max}" '[.[] | select(((.state | IN("succeeded","partial","failed","cancelled")) | not) and .crawl.ended != null or .crawl.pages > $max)] | length' "${OUT}/${name}.views")" 0
    equal "8: ${name}: while it ran, discovered, pages, fetched, failed never went down, and never more were accounted than discovered" \
        "$(jq -s '([range(1; length) as $i | .[$i - 1].crawl as $a | .[$i].crawl as $b | select($b.discovered < $a.discovered or $b.pages < $a.pages or $b.fetched < $a.fetched or $b.failed < $a.failed)] | length) + ([.[].crawl | select(.fetched + .failed + ([.skipped[]] | add // 0) > .discovered)] | length)' "${OUT}/${name}.views")" 0
    note "${name}: samples of the view: $(wc -l < "${OUT}/${name}.views")"
    equal "11: ${name}: reached is what the items say" \
        "$(jq -cS '.crawl.reached | with_entries(select(.value > 0))' <<< "${view}")" \
        "$(jq -cS 'reduce (.[].crawl.reached | select(. != null)) as $r ({}; .[$r] += 1)' <<< "${items}")"
    check "13: ${name}: seq runs from 0 without a gap" '[.[].seq] == [range(length)]' "${items}"
    equal "13: ${name}: as many items as items.total" "$(jq length <<< "${items}")" "$(jq .items.total <<< "${view}")"
    equal "20: ${name}: every page was asked from one address" "$(jqc 'page_asks | map(.from) | unique | length' <<< "${log}")" 1
    if [ "${level}" = 0 ]; then
        equal "11: ${name}: every page reached is typed" "$(jq '[.[] | select(.crawl.reached != null and .crawl.reached != "typed")] | length' <<< "${items}")" 0
        equal "11: ${name}: no request carries a Referer" "$(jq -c '[.[] | select(.referer != null) | [.url, .referer]]' <<< "${log}")" "[]"
        equal "15: ${name}: every request is the plain client's, from one address" "$(jq -c '[(all(.[]; .ua | startswith("kage/"))), (map(.from) | unique | length)]' <<< "${log}")" "[true,1]"
    else
        equal "11: ${name}: a typed page's first request has no Referer, a clicked one has" \
            "$(jqc '($log[0] | page_asks) as $p | [$items[0][] | select(.crawl.reached != null) | (.url | norm) as $u | ([$p[] | select((.url | norm) == $u)][0]) as $r | select($r != null and (($r.referer == null) != (.crawl.reached == "typed"))) | "\($u) \(.crawl.reached) referer \($r.referer)"] | join("\n")' -r --null-input --slurpfile log "${OUT}/${name}.log.json" --slurpfile items "${OUT}/${name}.items.json")" ""
    fi
}

# whole <name> <site letter> <level>: the two crawls that read the site to its end.
whole() {
    local name="$1" site="$2" level="$3" view items log host
    common "$1" "$2" "$3" 200
    view="$(tail -n 1 "${OUT}/${name}.views")"
    items="$(cat "${OUT}/${name}.items.json")"
    log="$(cat "${OUT}/${name}.log.json")"
    host="http://try-${site}.test"
    check "13: ${name}: the job is partial, ended completed, nothing dropped" '.state == "partial" and .crawl.ended == "completed" and .crawl.dropped == 0 and .error == null' "${view}"
    check "8: ${name}: 64 items, 62 read, 2 failed" '.items.total == 64 and .crawl.fetched == 62 and .crawl.failed == 2' "${view}"
    equal "9: ${name}: skipped, by reason" "$(jq -cS '.crawl.skipped | with_entries(select(.value > 0))' <<< "${view}")" \
        '{"already_read":1,"denied":3,"hidden":1,"not_a_page":2,"off_site":2,"too_deep":48}'
    equal "10: ${name}: discovered - (fetched + failed + skipped)" \
        "$(jq '.crawl | .discovered - .fetched - .failed - ([.skipped[]] | add // 0)' <<< "${view}")" 0
    note "10: ${name}: discovered $(jq .crawl.discovered <<< "${view}"); 121 is read + skipped of this site"
    equal "6: ${name}: duplicates" "$(jq .crawl.duplicates <<< "${view}")" 2
    check "6: ${name}: the copy and the redirect onto /s1 say they repeat it" \
        '[.[] | select(.url | test("/(copy|again)$")) | .crawl.duplicate_of // "" | endswith("/s1")] == [true, true]' "${items}"
    equal "6: ${name}: no other item says it repeats a page" "$(jq -c '[.[] | select(.crawl.duplicate_of != null and (.url | test("/(copy|again)$") | not)) | .url]' <<< "${items}")" "[]"
    equal "6, 19: ${name}: the copy's link and the error page's link were never asked" "$(jq '[.[] | select(.url == "/ghost" or .url == "/from-gone")] | length' <<< "${log}")" 0
    check "7: ${name}: the dead link is an item that succeeded with status 404" \
        '[.[] | select(.url | endswith("/gone")) | [.state, .result.status]] == [["succeeded", 404]]' "${items}"
    equal "7: ${name}: and was asked once$([ "${level}" = 3 ] && echo ' (or more after a back)')" \
        "$(jq '[.[] | select(.url == "/gone")] | length | if $level == 3 then ([., 1] | min) else . end' --argjson level "${level}" <<< "${log}")" 1
    check "3: ${name}: the redirect into /secret/ failed redirect_denied, with where it went" \
        "[.[] | select(.url | endswith(\"/trap\")) | [.state, .outcome, .result.reason, .result.final_url]] == [[\"failed\", \"provider_error\", \"redirect_denied\", \"${host}/secret/trapped\"]]" "${items}"
    equal "3: ${name}: the denied address was asked" "$(jq '[.[] | select(.url == "/secret/trapped")] | length' <<< "${log}")" "$([ "${level}" = 3 ] && echo 1 || echo 0)"
    equal "3: ${name}: the trap was asked once$([ "${level}" = 3 ] && echo ' or more')" \
        "$(jq '[.[] | select(.url == "/trap")] | length | if $level == 3 then ([., 1] | min) else . end' --argjson level "${level}" <<< "${log}")" 1
    equal "5: ${name}: /landed was asked only as the end of /moved" "$(jq '[.[] | select(.url == "/landed")] | length | if $level == 3 then ([., 1] | min) else . end' --argjson level "${level}" <<< "${log}")" 1
    check "12: ${name}: depth_reached and max_depth are 2" '.crawl.depth_reached == 2 and .crawl.max_depth == 2' "${view}"
    equal "12: ${name}: the depths that are not as the links have it" \
        "$(jqc '[.[] | (.url | norm) as $u | (if ($u == "/" or $u == "/about" or ($u | startswith("/orphan/"))) then 0 elif ($u | test("^/s[1-6]/a")) then 2 else 1 end) as $d | select(.crawl.depth != $d) | "\($u) \(.crawl.depth) not \($d)"] | join("; ")' -r <<< "${items}")" ""
    equal "14: ${name}: found by sitemap" "$(jqc '[.[] | select(.crawl.found_by == "sitemap") | .url | norm] | sort | join(" ")' -r <<< "${items}")" "/about /orphan/map /orphan/named"
    equal "14: ${name}: the sitemaps of the view" \
        "$(jqc '[.crawl.sitemaps[] | "\(.url | norm) \(.state)"] | sort | join(", ")' -r <<< "${view}")" \
        "/named.xml read, /sitemap.xml index, /sm-missing.xml missing, /sm-pages.xml read"
    check "14: ${name}: the named file gave one address" '[.crawl.sitemaps[] | select(.url | endswith("/named.xml")) | .urls] == [1]' "${view}"
    note "14: ${name}: urls of each: $(jq -c '[.crawl.sitemaps[] | {url, state, urls}]' <<< "${view}")"
    equal "14: ${name}: each sitemap asked once, the denied one never" \
        "$(jqc '[.[] | .url | norm | select(is_map)] | sort | join(" ")' -r <<< "${log}")" "/named.xml /sitemap.xml /sm-missing.xml /sm-pages.xml"
    equal "21: ${name}: all sitemaps were asked before the first page (by the log)" \
        "$(jqc '([.[] | select(.url | norm | is_map) | .n] | max) < ([page_asks[].n] | min)' <<< "${log}")" true
    if [ "${level}" = 3 ]; then
        equal "15: ${name}: no address asked both for a sitemap and for a page" \
            "$(jqc '([.[] | select(.url | norm | is_map) | .from] | unique) as $maps | ($maps - ([page_asks[].from] | unique)) == $maps' <<< "${log}")" true
        note "${name}: entries gone back over, in all: $(jq '[.[].crawl.backs // 0] | add' <<< "${items}")"
    fi
}

whole L0 a 0
whole L3 b 3

# cut <name> <site letter> <level> <max_pages>
cut_short() {
    local name="$1" site="$2" level="$3" max="$4" view log
    common "${name}" "${site}" "${level}" "${max}"
    view="$(tail -n 1 "${OUT}/${name}.views")"
    log="$(cat "${OUT}/${name}.log.json")"
    check "17: ${name}: ${max} items and pages, ended max_pages" \
        ".items.total == ${max} and .crawl.pages == ${max} and .crawl.max_pages == ${max} and .crawl.ended == \"max_pages\"" "${view}"
    check "17: ${name}: succeeded without a failed item, else partial" 'if .items.failed == 0 then .state == "succeeded" else .state == "partial" end' "${view}"
    check "17: ${name}: more is known than was read and skipped" '.crawl | .discovered > .fetched + .failed + ([.skipped[]] | add // 0)' "${view}"
    equal "16: ${name}: no sitemap asked, none in the view" \
        "$(jqc '[.[] | .url | norm | select(is_map)] | length' <<< "${log}") $(jq '.crawl.sitemaps | length' <<< "${view}")" "0 0"
}
cut_short CUT0 c 0 20
cut_short CUT3 d 3 9

# The named file alone: what the documents do not agree on.
items NAMED
log_of e > "${OUT}/NAMED.log.json"
note "16: NAMED (sitemaps named, use_sitemaps left out) asked: $(jq -c '[.[].url]' "${OUT}/NAMED.log.json")"
note "16: NAMED view: $(tail -n 1 "${OUT}/NAMED.views" | jq -c '{state, items: .items.total, sitemaps: .crawl.sitemaps, skipped: .crawl.skipped}')"
check "16: the named file is asked and what it names is read" \
    '([.[] | select(.url == "/named.xml")] | length) == 1 and ([.[] | select(.url == "/orphan/named")] | length) == 1' "$(cat "${OUT}/NAMED.log.json")"
note "16: /sitemap.xml was asked $(jq '[.[] | select(.url == "/sitemap.xml")] | length' "${OUT}/NAMED.log.json") time(s) with use_sitemaps left out"

# Off the site, and robots.txt, over every log.
log_of f > "${OUT}/f.log.json"
equal "4: nothing was asked of the site off the seeds" "$(jq -c '[.[].url]' "${OUT}/f.log.json")" "[]"
equal "1: nobody asked any host for robots.txt" \
    "$(for one in a b c d e f; do log_of "${one}" | jq -r '.[].url | select(startswith("/robots"))'; done | wc -l | tr -d ' ')" 0
equal "1: nor the other sites of the world" "$(pages_seen | jq '[.[] | select((.url // .path // "") | startswith("/robots"))] | length')" 0

books
finish
