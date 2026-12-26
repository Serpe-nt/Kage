#!/usr/bin/env bash
# try: sitemaps a caller names to a level 0 crawl: refused ones, the same spelled twice, port and scheme, 404, empty, gzip, text, index of indexes, redirects, one of 65 s, one of 13 MB
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/053.md; "P" marks
# a probe that was added after the code was read. That a check can fail: the
# two helpers are tried on a doctored view and log first, and every "not asked"
# stands beside a file of the same log that was asked once.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

# ---------------------------------------------------------------- the site
cat > "${OUT}/site053.mjs" <<'JS'
import http from 'node:http';
import zlib from 'node:zlib';

const log = [];
const words = 'The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.';
const page = (title) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1><p>${words} This is ${title}.</p></body></html>`;
const file = (root, child, inner) =>
  `<?xml version="1.0" encoding="UTF-8"?><${root} xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">${inner}</${root}>`;
const set = (urls) => file('urlset', 'url', urls.map((u) => `<url><loc>${u}</loc></url>`).join(''));
const index = (urls) => file('sitemapindex', 'sitemap', urls.map((u) => `<sitemap><loc>${u}</loc></sitemap>`).join(''));
// 5000 pages with the alternates a site with many languages lists: about 13 MB,
// under the protocol's 50 MB and under max_sitemap_urls.
const big = (base) =>
  file('urlset', 'url', Array.from({ length: 5000 }, (_, n) =>
    `<url><loc>${base}/big/${n}</loc>` +
    Array.from({ length: 28 }, (_, l) => `<xhtml:link rel="alternate" hreflang="x-${l}" href="${base}/big/alternate/${l}/${n}"/>`).join('') +
    '</url>').join(''));

const handler = (req, res) => {
  const url = new URL(req.url, 'http://site');
  if (url.pathname === '/__log') return res.end(JSON.stringify(log));
  const name = (req.headers.host ?? '').replace(/:\d+$/, '').replace(/\.$/, '');
  const base = `http://${name}`;
  log.push({ n: log.length + 1, at: Date.now(), method: req.method, host: req.headers.host, port: req.socket.localPort, url: req.url });
  console.log(new Date().toISOString(), req.socket.localPort, req.method, req.headers.host, req.url);
  const send = (status, type, body, headers = {}) => {
    res.writeHead(status, { 'content-type': type, ...headers });
    res.end(body);
  };
  const xml = (body) => send(200, 'application/xml', body);
  const path = url.pathname;
  if (path === '/' || path.startsWith('/p/')) return send(200, 'text/html; charset=utf-8', page(`Page ${path}`));
  if (path === '/sitemap.xml') return xml(set([`${base}/p/guessed`]));
  const map = /^\/maps\/([a-z0-9-]+)\.(xml|txt|xml\.gz)$/.exec(path);
  if (!map) return send(404, 'text/html; charset=utf-8', page('Not here'));
  const one = map[1];
  if (one === 'missing') return send(404, 'text/html; charset=utf-8', page('Not here'));
  if (one === 'empty') return send(200, 'application/xml', '');
  if (one === 'empty-html') return send(200, 'text/html; charset=utf-8', '');
  if (one === 'gz') return send(200, 'application/gzip', zlib.gzipSync(set([`${base}/p/gz`])));
  if (one === 'list') return send(200, 'text/plain; charset=utf-8', `${base}/p/list1\n${base}/p/list2\n`);
  if (one === 'prose') return send(200, 'text/plain; charset=utf-8', 'The pages of this site are not listed here.\nPlease ask at the desk.\n');
  if (one === 'htmlpage') return send(200, 'text/html; charset=utf-8', page('Welcome'));
  if (one === 'to-denied') return send(302, 'text/plain', '', { location: '/maps/secret.xml' });
  if (one === 'to-ok') return send(302, 'text/plain', '', { location: '/maps/target.xml' });
  if (one === 'index1')
    return xml(index([`${base}/maps/index2.xml`, `${base}/maps/index1.xml`, 'http://try-d.test/maps/foreign.xml',
      `${base}/maps/a.xml`, `http://${name}./maps/dot.xml`, `${base}/maps/b.xml#more`]));
  if (one === 'index2') return xml(index([`${base}/maps/leaf.xml`, `${base}/maps/index1.xml`]));
  if (one === 'slow') return setTimeout(() => xml(set([`${base}/p/slow`])), 65000);
  if (one === 'big') {
    const body = big(base);
    console.log('big.xml is', Buffer.byteLength(body), 'bytes');
    return xml(body);
  }
  return xml(set([`${base}/p/${one}`]));
};
for (const port of [80, 8080]) http.createServer(handler).listen(port, '0.0.0.0', () => console.log('listening', port));
JS

# ---------------------------------------------------------------- helpers of the try
# state_of <view> <file>, urls_of <view> <file>: of the row the job's view has.
state_of() { jq -r --arg u "$2" '[.crawl.sitemaps[] | select(.url == $u) | .state] | if length == 0 then "absent" else join(",") end' <<< "$1"; }
urls_of() { jq -r --arg u "$2" '[.crawl.sitemaps[] | select(.url == $u) | .urls] | join(",")' <<< "$1"; }
# times <log> <path>: how often the path was asked, whatever its query.
times() { jq --arg p "$2" '[.[] | select((.url | split("?")[0]) == $p)] | length' <<< "$1"; }
log_of() { get "http://try-$1.test/__log"; }
# one_of <what> <got> <allowed> <allowed ...>
one_of() {
    local what="$1" got="$2" allowed
    shift 2
    for allowed in "$@"; do [ "${got}" = "${allowed}" ] && { pass "${what} (${got})"; return 0; }; done
    fail "${what}" "expected one of: $*"$'\n'"got: ${got}"
}

doctored='{"crawl":{"sitemaps":[{"url":"u","state":"waiting","urls":3}]}}'
equal "self-test: a row's state is read" "$(state_of "${doctored}" u) $(urls_of "${doctored}" u) $(state_of "${doctored}" v)" "waiting 3 absent"
equal "self-test: two requests of one path are counted as two" "$(times '[{"url":"/m?x=1"},{"url":"/m"},{"url":"/n"}]' /m)" 2

# ---------------------------------------------------------------- the world
up || exit 3
for one in a b c d e f; do serve "try-${one}.test" "${OUT}/site053.mjs" || exit 3; done
must ready

A=http://try-a.test B=http://try-b.test C=http://try-c.test D=http://try-d.test E=http://try-e.test F=http://try-f.test

# crawl_of <seed origin> <max_pages> <sitemaps, as JSON> [more members]
crawl_of() {
    jq -cn --arg seed "$1/" --argjson pages "$2" --argjson maps "$3" --argjson more "{${4:-}}" \
        '{type: "crawl", seeds: [$seed], max_depth: 0, max_pages: $pages, sitemaps: $maps, defaults: {level: 0}} + $more'
}
list() { jq -cn '$ARGS.positional' --args "$@"; }

# ---------------------------------------------------------------- refusals (4, 5, 6)
# refused <what> <code, or - for any> <item, or - for any> <maps as JSON> [more members]
refused() {
    call POST /v1/jobs "$(crawl_of "${A}" 3 "$4" "${5:-}")"
    note "$1: HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"
    if [ "${STATUS}" = 422 ] && { [ "$2" = - ] || [ "$(value .code)" = "$2" ]; } && { [ "$3" = - ] || [ "$(value .item)" = "$3" ]; }; then
        pass "$1"
    else
        fail "$1" "expected: HTTP 422, code $2, item $3"$'\n'"got: HTTP ${STATUS} ${BODY}"
        # One that was taken must not go on beside the rest.
        if [ -n "$(value '.id // empty')" ]; then call POST "/v1/jobs/$(value .id)/cancel"; fi
    fi
}
refused "4: a file of another site, at its place" - 1 "$(list "${A}/maps/good.xml" "${B}/maps/good.xml")"
refused "5: a private address" ssrf_denied 0 "$(list http://10.0.0.1/sitemap.xml)"
refused "5: no address" invalid_url 1 "$(list "${A}/maps/good.xml" maps/good.xml)"
refused "5: a match of deny" - 1 "$(list "${A}/maps/good.xml" "${A}/maps/secret.xml")" '"deny":["secret"]'
refused "5: a scheme that is no web address" - 0 "$(list ftp://try-a.test/maps/good.xml)"
refused "6: eleven files of one site" - - "$(list "${A}"/maps/{n1,n2,n3,n4,n5,n6,n7,n8,n9,n10,n11}.xml)"
equal "4-6: the refused crawls made no job" "$(sql "SELECT count(*) FROM jobs")" 0
equal "4-6: and asked nothing of try-a" "$(log_of a | jq length)" 0
equal "4-6: nor of try-b" "$(log_of b | jq length)" 0

# ---------------------------------------------------------------- the crawls
declare -A IDS VIEW
start() { # start <name> <json>
    job "$2"
    if [ -z "${JOB}" ]; then fail "$1: the crawl is accepted" "HTTP ${STATUS} ${BODY}"; else IDS[$1]="${JOB}"; note "$1: ${JOB}"; fi
}
ended() { # ended <name ...>: waits, keeps each view, and checks what holds for all
    local name
    for name in "$@"; do
        VIEW[${name}]='{"crawl":{"sitemaps":[]}}'
        [ -n "${IDS[${name}]:-}" ] || continue
        job_end "${IDS[${name}]}" 300
        VIEW[${name}]="${BODY}"
        note "${name}: $(jq -c '{state, error, paused, items, crawl: (.crawl | {ended, fetched, failed, skipped, sitemaps: [.sitemaps[] | [.url, .state, .urls]]})}' <<< "${BODY}")"
        equal "16: ${name}: the crawl ends succeeded" "$(value .state)" succeeded
        equal "16: ${name}: no file is waiting at the end" "$(jq '[.crawl.sitemaps[] | select(.state == "waiting")] | length' <<< "${BODY}")" 0
    done
}
# pages_of <name>: the paths of its items that a sitemap named, sorted.
pages_of() {
    call GET "/v1/jobs/${IDS[$1]:-none}/items?limit=100"
    jq -r '[.items[] | select(.crawl.found_by == "sitemap") | .url | sub("^[a-z]+://[^/]+"; "")] | sort | join(" ")' <<< "${BODY}"
}

# ---- wave 1: the kinds (try-a), the spellings (try-b), ten files (try-d), the indexes (try-e)
start kinds "$(crawl_of "${A}" 12 "$(list "${A}"/maps/{missing.xml,empty.xml,gz.xml.gz,list.txt,prose.txt,htmlpage.xml,to-denied.xml,to-ok.xml,good.xml})" '"deny":["secret"]')"
start spell "$(crawl_of "${B}" 12 "$(list "${B}/maps/up.xml" 'HTTP://TRY-B.TEST:80/maps/up.xml' "${B}/maps/frag.xml" "${B}/maps/frag.xml#two" \
    "${B}/maps/q.xml?x=1&y=2" "${B}/maps/q.xml?y=2&x=1" "${B}/maps/root.xml" 'http://try-b.test./maps/root.xml' "${B}/sitemap.xml")" '"use_sitemaps":true')"
start ten "$(crawl_of "${D}" 3 "$(list "${D}"/maps/{n1,n2,n3,n4,n5,n6,n7,n8,n9,n10}.xml)" '"use_sitemaps":true')"
start index "$(crawl_of "${E}" 10 "$(list "${E}"/maps/{index1,a,dot,b}.xml)")"
ended kinds spell ten index

log="$(log_of a)" view="${VIEW[kinds]}"
note "kinds: asked: $(jq -c '[.[].url]' <<< "${log}")"
equal "8: the 404 file is missing" "$(state_of "${view}" "${A}/maps/missing.xml")" missing
one_of "9: the empty file (application/xml)" "$(state_of "${view}" "${A}/maps/empty.xml")" sitemap_unreadable read
equal "10: the gzipped file is read" "$(state_of "${view}" "${A}/maps/gz.xml.gz") $(urls_of "${view}" "${A}/maps/gz.xml.gz")" "read 1"
one_of "11: the list of two addresses" "$(state_of "${view}" "${A}/maps/list.txt") $(urls_of "${view}" "${A}/maps/list.txt")" "read 2" "sitemap_unreadable 0"
equal "9: text that names no address is no sitemap at all (openapi)" "$(state_of "${view}" "${A}/maps/prose.txt")" sitemap_unreadable
equal "9: an HTML page is no sitemap" "$(state_of "${view}" "${A}/maps/htmlpage.xml")" sitemap_unreadable
equal "13: the redirect to a denied file is failed" "$(state_of "${view}" "${A}/maps/to-denied.xml")" failed
equal "13: and the target is never asked" "$(times "${log}" /maps/secret.xml)" 0
equal "14: the redirect to another file is read" "$(state_of "${view}" "${A}/maps/to-ok.xml") $(urls_of "${view}" "${A}/maps/to-ok.xml")" "read 1"
equal "16: the good file, named last, is read" "$(state_of "${view}" "${A}/maps/good.xml") $(urls_of "${view}" "${A}/maps/good.xml")" "read 1"
equal "1: /sitemap.xml is not asked without use_sitemaps" "$(times "${log}" /sitemap.xml)" 0
for one in missing.xml empty.xml gz.xml.gz list.txt prose.txt htmlpage.xml to-denied.xml to-ok.xml target.xml good.xml; do
    equal "18: ${one} asked once" "$(times "${log}" "/maps/${one}")" 1
done
pages="$(pages_of kinds)"
for one in /p/gz /p/target /p/good; do
    equal "16: kinds: ${one} is read, found by sitemap" "$(grep -cw -- "${one}" <<< "${pages}")" 1
done
note "kinds: pages found by sitemap: ${pages}"

log="$(log_of b)" view="${VIEW[spell]}"
note "spell: asked: $(jq -c '[.[] | "\(.host)\(.url)"]' <<< "${log}")"
equal "7: host in capitals and :80: asked once" "$(times "${log}" /maps/up.xml)" 1
equal "7: with a fragment and without: asked once" "$(times "${log}" /maps/frag.xml)" 1
equal "7: the query in two orders: asked once" "$(times "${log}" /maps/q.xml)" 1
equal "7: with the root's dot and without: asked once" "$(times "${log}" /maps/root.xml)" 1
equal "7: /sitemap.xml named and use_sitemaps: asked once" "$(times "${log}" /sitemap.xml)" 1
equal "7: one row for each of the five files" "$(jq '.crawl.sitemaps | length' <<< "${view}")" 5

log="$(log_of d)" view="${VIEW[ten]}"
note "ten: asked: $(jq -c '[.[].url]' <<< "${log}")"
equal "6: ten named files are all read" "$(jq '[.crawl.sitemaps[] | select((.url | test("/maps/n[0-9]+\\.xml$")) and .state == "read")] | length' <<< "${view}")" 10
equal "6: /sitemap.xml, the eleventh, is not asked" "$(times "${log}" /sitemap.xml)" 0
equal "6: and is listed not_read" "$(state_of "${view}" "${D}/sitemap.xml")" not_read
equal "12: the file of another site that an index names is not asked" "$(times "${log}" /maps/foreign.xml)" 0

log="$(log_of e)" view="${VIEW[index]}"
note "index: asked: $(jq -c '[.[] | "\(.host)\(.url)"]' <<< "${log}")"
equal "12: the index of an index is an index" "$(state_of "${view}" "${E}/maps/index1.xml") $(state_of "${view}" "${E}/maps/index2.xml")" "index index"
equal "12: the list under two indexes is read" "$(state_of "${view}" "${E}/maps/leaf.xml") $(urls_of "${view}" "${E}/maps/leaf.xml")" "read 1"
equal "12: an index that names itself, and is named by the next, is asked once" "$(times "${log}" /maps/index1.xml)" 1
equal "7: a named file the index names again, as it stands: asked once" "$(times "${log}" /maps/a.xml)" 1
equal "7: ... with the root's dot: asked once" "$(times "${log}" /maps/dot.xml)" 1
equal "7: ... with a fragment: asked once" "$(times "${log}" /maps/b.xml)" 1
pages="$(pages_of index)"
equal "16: index: the page under two indexes is read" "$(grep -cw -- /p/leaf <<< "${pages}")" 1
equal "7: index: one row for each of the six files" "$(jq '.crawl.sitemaps | length' <<< "${view}")" 6

# ---- wave 2: an empty file that says it is HTML (try-b), 65 s (try-f), 13 MB (try-a)
before_b="$(log_of b | jq length)"
start html "$(crawl_of "${B}" 5 "$(list "${B}/maps/empty-html.xml" "${B}/maps/after.xml")")"
start slow "$(crawl_of "${F}" 6 "$(list "${F}/maps/slow.xml" "${F}/maps/good.xml")" '"use_sitemaps":true')"
start big "$(crawl_of "${A}" 2 "$(list "${A}/maps/big.xml" "${A}/maps/after.xml")" '"deny":["/big/"]')"
slow_there() { [ "$(times "$(log_of f)" /maps/slow.xml)" -ge 1 ]; }
until_true 90 "the slow file is asked for" slow_there
if [ "${HELD}" = true ] && [ -n "${IDS[slow]:-}" ]; then
    call GET "/v1/jobs/${IDS[slow]}"
    note "slow, while its file is under way: $(jq -c '{state, crawl: (.crawl | {fetched, sitemaps})}' <<< "${BODY}")"
    equal "15: while the file is under way no page is asked" "$(jq '[.[] | select(.url == "/" or (.url | startswith("/p/")))] | length' <<< "$(log_of f)")" 0
fi
ended html slow big

log="$(log_of b | jq -c --argjson skip "${before_b}" '.[$skip:]')" view="${VIEW[html]}"
note "html: asked: $(jq -c '[.[].url]' <<< "${log}")"
one_of "9: the empty file (text/html)" "$(state_of "${view}" "${B}/maps/empty-html.xml")" sitemap_unreadable read
equal "9: the file after it is read" "$(state_of "${view}" "${B}/maps/after.xml")" read
equal "18: the empty file asked once" "$(times "${log}" /maps/empty-html.xml)" 1
equal "9: the seed is read after it" "$(times "${log}" /)" 1

log="$(log_of f)" view="${VIEW[slow]}"
note "slow: asked (ms after the first): $(jq -c '(.[0].at) as $t | [.[] | [.url, .at - $t]]' <<< "${log}")"
equal "15: the file of 65 s is failed" "$(state_of "${view}" "${F}/maps/slow.xml")" failed
equal "15: and was asked at most three times" "$([ "$(times "${log}" /maps/slow.xml)" -le 3 ] && echo yes)" yes
note "slow: asked $(times "${log}" /maps/slow.xml) time(s)"
equal "16: the file after it is read" "$(state_of "${view}" "${F}/maps/good.xml") $(urls_of "${view}" "${F}/maps/good.xml")" "read 1"
equal "16: slow: the seed and the page the other file names are read" "$(times "${log}" /) $(times "${log}" /p/good)" "1 1"
equal "2: /sitemap.xml is asked once, after every named file" \
    "$(times "${log}" /sitemap.xml) $(jq '([.[] | select(.url == "/sitemap.xml") | .n] | min) > ([.[] | select(.url | startswith("/maps/")) | .n] | max)' <<< "${log}")" "1 true"

view="${VIEW[big]}"
note "big: $(served try-a.test | grep 'big.xml is' | tail -n 1); the crawl's denied: $(jq .crawl.skipped.denied <<< "${view}")"
equal "P: the 13 MB file of 5000 addresses is read whole" "$(state_of "${view}" "${A}/maps/big.xml") $(urls_of "${view}" "${A}/maps/big.xml")" "read 5000"
equal "16: big: the file after it is read" "$(state_of "${view}" "${A}/maps/after.xml")" read

# ---- wave 3: another port and another scheme (try-c), last: a tunnel that fails may count against its proxy
start port "$(crawl_of "${C}" 5 "$(list "${C}:8080/maps/port.xml" https://try-c.test/maps/tls.xml "${C}/maps/after.xml")" '"use_sitemaps":true,"deny":["/sitemap\\.xml"]')"
ended port
log="$(log_of c)" view="${VIEW[port]}"
note "port: asked: $(jq -c '[.[] | "\(.port) \(.host)\(.url)"]' <<< "${log}")"
equal "3: the file at another port is read" "$(state_of "${view}" "${C}:8080/maps/port.xml") $(urls_of "${view}" "${C}:8080/maps/port.xml")" "read 1"
equal "3: and was asked at that port" "$(jq '[.[] | select(.url == "/maps/port.xml") | .port] | join(",")' -r <<< "${log}")" 8080
equal "3: the https file, where nothing answers, is failed" "$(state_of "${view}" https://try-c.test/maps/tls.xml)" failed
equal "3: the file after it is read" "$(state_of "${view}" "${C}/maps/after.xml")" read
equal "5: /sitemap.xml that deny names is not asked, nor listed" "$(times "${log}" /sitemap.xml) $(state_of "${view}" "${C}/sitemap.xml")" "0 absent"
equal "16: port: the seed is read" "$(times "${log}" /)" 1

# What the documents do not settle: said, not judged.
for one in "six files, each twice:$(list "${A}"/maps/{n1,n2,n3,n4,n5,n6}.xml "${A}"/maps/{n1,n2,n3,n4,n5,n6}.xml)" \
    "port 22:$(list http://try-a.test:22/maps/good.xml)"; do
    call POST /v1/jobs "$(crawl_of "${A}" 3 "${one#*:}")"
    note "P: ${one%%:*}: HTTP ${STATUS} $(head -c 400 <<< "${BODY}")"
    if [ -n "$(value '.id // empty')" ]; then
        call POST "/v1/jobs/$(value .id)/cancel"
        sleep 1
    fi
done
# ---------------------------------------------------------------- the end
equal "18: nobody asked for /robots.txt" \
    "$(for one in a b c d e f; do times "$(log_of "${one}")" /robots.txt; done | jq -s add)" 0
note "Kage's lines of level WARN or about a sitemap:"
klog | grep -i '"level":"WARN"\|sitemap' | grep -v '"level":"DEBUG"' | cut -c 1-500 | tail -n 40 | sed 's/^/     | /'
books
finish
