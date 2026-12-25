#!/usr/bin/env bash
# try: a crawl with sitemaps and 16 pages, stopped and started at 15 moments (the first within its sitemaps), and one cut by a kill and short stops
# limit: 45m
#
# The numbers in the checks are those of "Expected" in agents/071.md. Three
# crawls of the same small site, each on a name of its own: try-b is read
# undisturbed (what the others are held against), try-a with the shipped
# wind_down (150 s: nothing is cut) and 15 stops, try-c with a wind_down of
# 1 s and a lease of 10 s: a SIGKILL during a sitemap, two stops during
# sitemaps and two during pages. The moments hang on what the site has been
# asked, plus a time drawn from the seed below (QA3_SEED=n draws them again).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

# --- the site ----------------------------------------------------------------
# node site.mjs '<json: path -> ms>' <ms of another page> <ms of another sitemap>
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
import { createHash } from 'node:crypto';

const DELAYS = JSON.parse(process.argv[2] ?? '{}');
const PAGE_MS = Number(process.argv[3] ?? '0');
const MAP_MS = Number(process.argv[4] ?? '0');
const WORDS = ('harbour letter lamp table morning window garden river bridge market baker violin ledger ' +
  'orchard cellar lantern meadow copper engine saddle pepper walnut ribbon anchor bishop candle ' +
  'dolphin ember falcon granite hammock iris juniper kettle linen marble nutmeg oyster parcel ' +
  'quarry raven sandal thimble umber velvet willow yarrow zephyr almond basket cobble drum').split(' ');
const words = (name) =>
  Array.from({ length: 90 }, (_, i) => WORDS[createHash('sha256').update(`${name}:${i}`).digest().readUInt16BE(0) % WORDS.length]).join(' ');
const link = (href, more = '') => `<p><a href="${href}"${more}>Read ${href.replace(/[^a-z0-9]+/g, ' ')}</a></p>`;
const html = (name, links) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${name}</title></head><body>` +
  `<h1>About ${name}</h1><p>${words(name)}.</p>${links}</body></html>`;

const PAGES = {
  '/': html('home', link('/a1') + link('/a2') + link('/a3') + link('/list') + link('/gone') + link('/report.pdf') +
    link('/trap', ' style="display:none"') + link('http://try-d.test/x') + link('/private')),
  '/a1': html('a1', link('/a2')),
  '/a2': html('a2', link('/a3')),
  '/a3': html('a3', link('/')),
  '/list': html('list', [1, 2, 3, 4, 5, 6].map((n) => link(`/p${n}`)).join('')),
  '/p1': html('p1', link('/deep')),
  // Word for word /p1.
  '/p6': html('p1', link('/deep')),
};
for (const n of [2, 3, 4, 5]) PAGES[`/p${n}`] = html(`p${n}`, link('/list'));
for (const n of [1, 2, 3, 4]) PAGES[`/only-${n}`] = html(`only-${n}`, link('/a1'));

const xml = (root, item, locs) =>
  `<?xml version="1.0" encoding="UTF-8"?><${root} xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">` +
  locs.map((loc) => `<${item}><loc>${loc}</loc></${item}>`).join('') + `</${root}>`;

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const path = url.pathname;
    const base = `http://${req.headers.host}`;
    console.log(JSON.stringify({ at: Date.now(), method: req.method, url: req.url, from: req.socket.remoteAddress, ref: req.headers.referer ?? '' }));
    const map = path === '/sitemap.xml' || path.startsWith('/maps/');
    const ms = DELAYS[path] ?? (map ? MAP_MS : path === '/favicon.ico' ? 0 : PAGE_MS);
    const send = (status, body, type = 'text/html; charset=utf-8') =>
      setTimeout(() => {
        res.writeHead(status, { 'content-type': type });
        res.end(body);
      }, ms);
    if (path === '/sitemap.xml') send(200, xml('sitemapindex', 'sitemap', [`${base}/maps/child.xml`]), 'application/xml');
    else if (path === '/maps/named.xml') send(200, xml('urlset', 'url', [`${base}/only-1`, `${base}/only-2`]), 'application/xml');
    else if (path === '/maps/child.xml') send(200, xml('urlset', 'url', [`${base}/only-3`, `${base}/only-4`]), 'application/xml');
    else if (path === '/maps/notes.xml') send(200, html('notes', ''));
    else if (PAGES[path]) send(200, PAGES[path]);
    else send(404, html(`no-${path}`, ''));
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" '{}' 4000 9000 || exit 3
serve try-b.test "${OUT}/site.mjs" '{}' 0 0 || exit 3
serve try-c.test "${OUT}/site.mjs" '{"/maps/named.xml":9000,"/sitemap.xml":9000,"/maps/child.xml":9000,"/a2":9000,"/list":9000}' 0 0 || exit 3
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 300ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 300ms, active_hours: ignore }
  try-c.test: { pacing: fast, min_dwell: 300ms, active_hours: ignore }
Y

# The 16 pages the crawl may read, and the files its sitemaps are.
WANT_PAGES='["/","/a1","/a2","/a3","/gone","/list","/only-1","/only-2","/only-3","/only-4","/p1","/p2","/p3","/p4","/p5","/p6"]'
WANT_MAPS='[{"p":"/maps/child.xml","state":"read","urls":2},{"p":"/maps/gone.xml","state":"missing","urls":0},{"p":"/maps/named.xml","state":"read","urls":2},{"p":"/maps/notes.xml","state":"sitemap_unreadable","urls":0},{"p":"/sitemap.xml","state":"index","urls":1}]'
MAP_RE='^/(maps/|sitemap[.]xml)'

# --- the witness: the site's own log -----------------------------------------
log_of() { served "$1" | grep '^{' | jq -s -c '.'; }
# count_of <host> <jq test of one entry>
count_of() { log_of "$1" | jq "[.[] | select($2)] | length"; }
map_files() { log_of "$1" | jq --arg m "${MAP_RE}" '[.[] | .url | select(test($m))] | unique | length'; }
page_asks() { log_of "$1" | jq --arg m "${MAP_RE}" '[.[] | .url | select((test($m) or . == "/favicon.ico" or . == "/robots.txt") | not)] | length'; }

# --- the job -----------------------------------------------------------------
# crawl_job <host>
crawl_job() {
    local s="http://$1"
    job "{\"type\":\"crawl\",\"seeds\":[\"${s}/\"],\"deny\":[\"/private\"],\"max_depth\":2,\"use_sitemaps\":true,\"sitemaps\":[\"${s}/maps/named.xml\",\"${s}/maps/gone.xml\",\"${s}/maps/notes.xml\"],\"defaults\":{\"level\":3},\"webhook\":{\"url\":\"${HOOKS}/071\",\"secret\":\"${HOOK_SECRET}\"}}"
}
job_state() { sql "SELECT state FROM jobs WHERE id = '$1'"; }
ended() { case "$(job_state "$1")" in succeeded | partial | failed | cancelled) return 0 ;; *) return 1 ;; esac; }
is_ready() { curl --silent --fail --max-time 3 "$(base)/readyz"; }
lines() { klog | grep -c -- "$1"; }
pause_ms() { sleep "$(awk -v ms="$1" 'BEGIN { printf "%.3f", ms / 1000 }')"; }

STOPS=0 BAD_STOP='' BAD_HELD='' BAD_LOST='' BAD_READY='' WAITED=0
# stop_server: stops it and says how that went. WAITED: pages the log says it waited for.
stop_server() {
    local before after begun code held
    before="$(lines 'the server stops: the pages that are being read')"
    begun="$(date +%s%3N)"
    svc stop kage > /dev/null 2>&1
    TOOK_MS=$(($(date +%s%3N) - begun))
    code="$(exit_code kage)"
    after="$(lines 'the server stops: the pages that are being read')"
    WAITED=0
    if [ "${after}" -gt "${before}" ]; then
        WAITED="$(klog | grep 'the server stops: the pages that are being read' | tail -n 1 | jq -r '.attempts // .fields.attempts // 1')"
    fi
    note "signal at ${begun}: stopped after ${TOOK_MS} ms, exit ${code}, attempts waited for: ${WAITED}; job $(job_state "${JOB}")"
    if [ "${code}" = 137 ] || [ "${TOOK_MS}" -gt 200000 ]; then BAD_STOP+="stop at ${begun}: ${TOOK_MS} ms, exit ${code}"$'\n'; fi
    held="$(sql "SELECT id, state FROM jobs WHERE worker IS NOT NULL AND state IN ('queued','running','paused')")"
    if [ -n "${held}" ]; then BAD_HELD+="after the stop at ${begun}: ${held}"$'\n'; fi
}
start_server() {
    local begun="${SECONDS}"
    svc start kage > /dev/null 2>&1
    until is_ready > /dev/null 2>&1; do
        if [ $((SECONDS - begun)) -ge 90 ]; then BAD_READY+="not ready 90 s after a start"$'\n'; return 0; fi
        sleep 0.5
    done
    note "ready again after $((SECONDS - begun)) s"
}
# snap <file>: the job as it is shown now, with the moment.
snap() {
    call GET "/v1/jobs/${JOB}"
    [ "${STATUS}" = 200 ] || return 0
    jq -c --argjson t "$(date +%s%3N)" '{t: $t, state, ended: .crawl.ended, pages: .crawl.pages, sitemaps: [.crawl.sitemaps[] | {url, state, urls}]}' <<< "${BODY}" >> "$1"
    note "shown: $(jq -r '"\(.state), pages \(.crawl.pages), fetched \(.crawl.fetched), fetching \(.crawl.fetching); " + ([.crawl.sitemaps[] | "\(.url | sub("^http://[^/]+"; "")) \(.state) \(.urls)"] | join(", "))' <<< "${BODY}")"
}

# verify <label> <host> <job> <snapshots>: what holds of every one of the
# crawls. Leaves VIEW, ITEMS, LOG, NORM.
verify() {
    local label="$1" host="$2" id="$3" snaps="$4" table id_ wrong
    call GET "/v1/jobs/${id}"
    VIEW="${BODY}"
    call GET "/v1/jobs/${id}/items?limit=100"
    ITEMS="${BODY}"
    LOG="$(log_of "${host}")"
    note "${label}: the view: $(jq -c '{state, error, items, crawl: (.crawl | del(.sitemaps))}' <<< "${VIEW}")"
    note "${label}: sitemaps: $(jq -c '[.crawl.sitemaps[] | {url, state, urls}]' <<< "${VIEW}")"
    note "${label}: the site was asked, in this order:"
    jq -r '(.[0].at) as $t | .[] | select(.url != "/favicon.ico") | "     +\(.at - $t) ms \(.url) from \(.from) \(if .ref == "" then "typed" else "referer " + (.ref | sub("^http://[^/]+"; "")) end)"' <<< "${LOG}"
    table="$(jq -c '[.items[] | {seq, p: (.url | sub("^http://[^/]+"; "")), state, outcome, error, reached: .crawl.reached,
        found_by: .crawl.found_by, depth: .crawl.depth,
        attempts: [(.result.attempts // [])[] | "\(.outcome)/\(.reason // "-")" | select(test("context_|store_unavailable") | not)]}]' <<< "${ITEMS}")"
    jq -r '.[] | "     item \(.seq) \(.p) \(.state) \(.found_by) depth \(.depth) reached \(.reached) \(.attempts | join(" "))"' <<< "${table}"
    TABLE="${table}"
    NORM="$(jq -c -n --argjson v "${VIEW}" --argjson t "${table}" '{
        pages: ([$t[] | .p] | sort),
        items: ([$t[] | {p, state, found_by, depth}] | sort_by(.p)),
        counts: ($v.crawl | {discovered, waiting, fetching, fetched, failed, skipped, dropped, duplicates, near_duplicates, depth_reached, pages, ended}),
        sitemaps: ([$v.crawl.sitemaps[] | {p: (.url | sub("^http://[^/]+"; "")), state, urls}] | sort_by(.p))}')"

    check "14: ${label}: the job succeeded" '.state == "succeeded" and .error == null' "${VIEW}"
    equal "1: ${label}: the pages read are the 16 of the site's scope, each once an item" "$(jq -c '.pages' <<< "${NORM}")" "${WANT_PAGES}"
    equal "1: ${label}: nothing outside the scope was asked for (denied, hidden, a file, too deep)" \
        "$(jq -c '[.[] | select(.url | test("^/(private|trap|report|deep)")) | .url]' <<< "${LOG}")" "[]"
    equal "6: ${label}: each sitemap is shown with its true state and count" "$(jq -c '.sitemaps' <<< "${NORM}")" "${WANT_MAPS}"
}
# The view's numbers against the site's log.
counts_agree() {
    local label="$1" got
    got="$(jq -c -n --argjson v "${VIEW}" --argjson log "${LOG}" --arg m "${MAP_RE}" '
        ([$log[] | .url | select((test($m) or . == "/favicon.ico" or . == "/robots.txt") | not)] | unique | length) as $n
        | {asked: $n, total: $v.items.total, pages: $v.crawl.pages, sum: ($v.crawl.fetched + $v.crawl.failed),
           failed: $v.crawl.failed, waiting: $v.crawl.waiting, fetching: $v.crawl.fetching, ended: $v.crawl.ended}')"
    equal "10: ${label}: the view's counts agree with the site's log" "${got}" \
        "{\"asked\":16,\"total\":16,\"pages\":16,\"sum\":16,\"failed\":1,\"waiting\":0,\"fetching\":0,\"ended\":\"completed\"}"
}

more_checks() {
    local label="$1" host="$2" id="$3" snaps="$4" wrong='' rid
    # 7: every sitemap before the first page.
    equal "7: ${label}: every sitemap was asked for before the first page" \
        "$(jq -r --arg m "${MAP_RE}" '([.[] | select(.url | test($m)) | .at] | max) as $last | [.[] | select((.url | test($m) or . == "/favicon.ico") | not) | .at] | min > $last' <<< "${LOG}")" true
    # 8: who asks for them.
    equal "8: ${label}: the sitemaps came from one address, which asked for no page" \
        "$(jq -c --arg m "${MAP_RE}" '([.[] | select(.url | test($m)) | .from] | unique) as $s | ([.[] | select((.url | test($m) or . == "/favicon.ico") | not) | .from] | unique) as $r | [($s | length), ($r | length), (($s - $r) == $s)]' <<< "${LOG}")" "[1,1,true]"
    equal "8: ${label}: no sitemap request has a Referer" "$(jq --arg m "${MAP_RE}" '[.[] | select((.url | test($m)) and .ref != "")] | length' <<< "${LOG}")" 0
    local scouts readers
    scouts="$(sql "SELECT DISTINCT a.persona_id FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${id}' AND r.url ~ '(/maps/|/sitemap[.]xml)' AND a.persona_id IS NOT NULL")"
    readers="$(sql "SELECT DISTINCT a.persona_id FROM attempts a JOIN requests r ON r.id = a.request_id WHERE r.job_id = '${id}' AND r.url !~ '(/maps/|/sitemap[.]xml)' AND a.persona_id IS NOT NULL AND coalesce(a.reason,'') NOT IN ('context_busy','context_conflict','store_unavailable')")"
    note "${label}: scout(s) $(tr '\n' ' ' <<< "${scouts}"), reader(s) $(tr '\n' ' ' <<< "${readers}")"
    equal "9: ${label}: one persona read the site" "$(grep -c . <<< "${readers}")" 1
    equal "8: ${label}: one persona asked for the sitemaps, another than the reader" \
        "$(grep -c . <<< "${scouts}")|$([ "${scouts}" != "${readers}" ] && echo other)" "1|other"
    # 10: how the pages were reached, in numbers and item by item.
    equal "10: ${label}: crawl.reached counts what the items say" \
        "$(jq -c '.crawl.reached | with_entries(select(.value > 0))' <<< "${VIEW}" | jq -S -c .)" \
        "$(jq -S -c '[.[] | select(.reached != null) | .reached] | group_by(.) | map({(.[0]): length}) | add // {}' <<< "${TABLE}")"
    # 11: what an item says of how it was reached, against the last request for it.
    equal "11: ${label}: a clicked page came with a Referer, a typed one without" \
        "$(jq -c -n --argjson t "${TABLE}" --argjson log "${LOG}" '[$t[] | . as $i | ([$log[] | select(.url == $i.p)] | last) as $l
            | select($l != null and $i.reached != null and (($i.reached == "typed") != ($l.ref == ""))) | {p: $i.p, reached: $i.reached, ref: $l.ref}]')" "[]"
    equal "13: ${label}: no /robots.txt" "$(jq '[.[] | select(.url == "/robots.txt")] | length' <<< "${LOG}")" 0
    equal "13: ${label}: only GET" "$(jq '[.[] | select(.method != "GET")] | length' <<< "${LOG}")" 0
    # 12: every request of the job is closed and can be read.
    equal "12: ${label}: no request of the job is open" "$(sql "SELECT id, url FROM requests WHERE job_id = '${id}' AND finished_at IS NULL")" ""
    note "${label}: the requests of the sitemaps:"
    while IFS= read -r rid; do
        [ -n "${rid}" ] || continue
        call GET "/v1/results/${rid}"
        if [ "${STATUS}" != 200 ] || [ "$(value .state)" = running ]; then wrong+="result ${rid}: HTTP ${STATUS} $(head -c 200 <<< "${BODY}")"$'\n'; fi
        note "  $(value '"\(.url // .requested_url // "?" ) \(.outcome) \(.reason) \([(.attempts // [])[] | "\(.outcome)/\(.reason // "-")"] | join(" "))"')"
    done <<< "$(sql "SELECT id FROM requests WHERE job_id = '${id}' AND url ~ '(/maps/|/sitemap[.]xml)' ORDER BY created_at")"
    equal "12: ${label}: every sitemap request has a result that can be read" "${wrong}" ""
    # What was shown while it ran.
    equal "10: ${label}: crawl.ended was null while the job had not ended" \
        "$(jq -s -c '[.[] | select((.state | IN("succeeded","partial","failed","cancelled") | not) and .ended != null)]' "${snaps}")" "[]"
    equal "6: ${label}: no sitemap was shown in another state than waiting or its true one" \
        "$(jq -s -c --argjson v "${VIEW}" '($v.crawl.sitemaps | map({(.url): .state}) | add) as $f | [.[] | .sitemaps[] | select(.state != "waiting" and .state != $f[.url]) | {url, state}] | unique' "${snaps}")" "[]"
    equal "6: ${label}: no sitemap was shown as read before the site had been asked for it" \
        "$(jq -s -c --argjson log "${LOG}" '[.[] | .t as $t | .sitemaps[] | select(.state != "waiting") | (.url | sub("^http://[^/]+"; "")) as $p
            | select([$log[] | select(.url == $p and .at <= $t)] | length == 0) | $p] | unique' "${snaps}")" "[]"
}

# twice <log>: what was asked for more than once (the icon aside), and how often.
twice() { jq -c '[.[] | select(.url != "/favicon.ico")] | group_by(.url) | map(select(length > 1) | {(.[0].url): length}) | add // {}' <<< "$1"; }

# --- 1: the crawl nobody stops ------------------------------------------------
echo "==> the crawl nobody stops (try-b)"
crawl_job try-b.test
must expect 201 "the crawl of try-b is accepted"
: > "${OUT}/snaps-b"
job_end "${JOB}" 300
note "it ended at ${SECONDS} s"
verify "undisturbed" try-b.test "${JOB}" "${OUT}/snaps-b"
counts_agree "undisturbed"
snap "${OUT}/snaps-b"
more_checks "undisturbed" try-b.test "${JOB}" "${OUT}/snaps-b"
equal "2: undisturbed: nothing was asked for twice" "$(twice "${LOG}")" "{}"
BASE="${NORM}"

# --- 2: fifteen stops -----------------------------------------------------------
echo "==> the crawl with 15 stops (try-a): sitemaps answer after 9 s, pages after 4 s"
crawl_job try-a.test
must expect 201 "the crawl of try-a is accepted"
A="${JOB}"
: > "${OUT}/snaps-a"
UNDER_MAP=0 UNDER_PAGE=0 MAP_STOPS=0 PAGE_STOPS=0

# The first, about when the first file is asked for.
pause_ms $((RANDOM % 2500))
STOPS=1 MAP_STOPS=1
note "stop 1: early, $(map_files try-a.test) sitemap files asked"
stop_server
[ "${WAITED}" = 0 ] || UNDER_MAP=$((UNDER_MAP + 1))
start_server
snap "${OUT}/snaps-a"

# One in each file that is still to be asked for.
seen="$(map_files try-a.test)"
while [ "${seen}" -lt 5 ] && [ "${SECONDS}" -lt 900 ]; do
    limit=$((SECONDS + 40))
    until [ "$(map_files try-a.test)" -gt "${seen}" ] || [ "${SECONDS}" -ge "${limit}" ]; do sleep 0.3; done
    if [ "$(map_files try-a.test)" -le "${seen}" ]; then note "no further sitemap file was asked for in 40 s"; break; fi
    offset=$((RANDOM % 3500))
    pause_ms "${offset}"
    seen="$(map_files try-a.test)"
    STOPS=$((STOPS + 1)) MAP_STOPS=$((MAP_STOPS + 1))
    note "stop ${STOPS}: ${offset} ms into sitemap file ${seen}"
    stop_server
    [ "${WAITED}" = 0 ] || UNDER_MAP=$((UNDER_MAP + 1))
    start_server
    snap "${OUT}/snaps-a"
done

# Then among the pages.
base_asks="$(page_asks try-a.test)"
while [ "${STOPS}" -lt 15 ] && [ "${SECONDS}" -lt 1200 ]; do
    limit=$((SECONDS + 40))
    until [ "$(page_asks try-a.test)" -gt "${base_asks}" ] || ended "${A}" || [ "${SECONDS}" -ge "${limit}" ]; do sleep 0.2; done
    offset=$((RANDOM % 3000))
    pause_ms "${offset}"
    if ended "${A}"; then break; fi
    STOPS=$((STOPS + 1)) PAGE_STOPS=$((PAGE_STOPS + 1))
    note "stop ${STOPS}: ${offset} ms after page request $((base_asks + 1)) or later; $(page_asks try-a.test) page requests so far"
    stop_server
    [ "${WAITED}" = 0 ] || UNDER_PAGE=$((UNDER_PAGE + 1))
    base_asks="$(page_asks try-a.test)"
    start_server
    snap "${OUT}/snaps-a"
done
note "stops: ${STOPS} (${MAP_STOPS} within the sitemaps, ${UNDER_MAP} of them with a request under way; ${PAGE_STOPS} among the pages, ${UNDER_PAGE} under way)"
if [ "${STOPS}" -ge 12 ]; then pass "the run: ${STOPS} stops fell on an unfinished crawl"; else not_met "only ${STOPS} stops fell on the unfinished crawl"; fi
if [ "${UNDER_MAP}" -ge 3 ]; then pass "the run: ${UNDER_MAP} stops found a sitemap under way"; else not_met "only ${UNDER_MAP} stops found a sitemap under way"; fi
if [ "${UNDER_PAGE}" -ge 3 ]; then pass "the run: ${UNDER_PAGE} stops found a page under way"; else not_met "only ${UNDER_PAGE} stops found a page under way"; fi
JOB="${A}"
job_end "${A}" 240
note "it ended at ${SECONDS} s"
equal "15: every stop ended by itself within the grace period" "${BAD_STOP}" ""
equal "15: the server was ready after every start" "${BAD_READY}" ""
equal "12: after a stop no job was left in a worker's hands" "${BAD_HELD}" ""
equal "12: a stop is no lost worker" "$(sql "SELECT lost_leases FROM jobs WHERE id = '${A}'")|$(lines 'lost its worker')" "0|0"
equal "3: the shipped wind_down cut nothing" "$(lines 'pages were still being read when the wait was over')" 0
verify "15 stops" try-a.test "${A}" "${OUT}/snaps-a"
counts_agree "15 stops"
snap "${OUT}/snaps-a"
more_checks "15 stops" try-a.test "${A}" "${OUT}/snaps-a"
equal "2, 3: 15 stops: every page and every sitemap file was asked for once" "$(twice "${LOG}")" "{}"
equal "3: 15 stops: one stored request for each sitemap file" \
    "$(sql "SELECT count(*), count(DISTINCT url) FROM requests WHERE job_id = '${A}' AND url ~ '(/maps/|/sitemap[.]xml)'")" "5|5"
equal "2: 15 stops: every item has one attempt that asked, ok" "$(jq -c '[.[] | select((.attempts | length) != 1 or (.attempts[0] | startswith("ok/") | not)) | {p, attempts}]' <<< "${TABLE}")" "[]"
equal "1: 15 stops: the items are those of the undisturbed crawl" "$(jq -S -c .items <<< "${NORM}")" "$(jq -S -c .items <<< "${BASE}")"
equal "10: 15 stops: the counts are those of the undisturbed crawl" "$(jq -S -c .counts <<< "${NORM}")" "$(jq -S -c .counts <<< "${BASE}")"
note "ERROR and WARN lines so far:"
klog | grep -E '"level":"(ERROR|WARN)"' | cut -c 1-400 | head -n 25 | sed 's/^/     | /'

# --- 3: a kill and short stops ----------------------------------------------------
if [ "${SECONDS}" -gt 1700 ]; then
    not_met "4, 5: no time left for the round with a kill and short stops (${SECONDS} s)"
    books 120
    finish
fi
echo "==> wind_down 1 s, lease 10 s (try-c): a kill and two stops within sitemaps, two stops among pages"
setting KAGE__JOBS__WIND_DOWN=1s KAGE__JOBS__LEASE=10s
recreate kage > /dev/null 2>&1
must ready 120
BAD_STOP='' BAD_READY='' BAD_HELD=''
crawl_job try-c.test
must expect 201 "the crawl of try-c is accepted"
C="${JOB}"
: > "${OUT}/snaps-c"
asked_c() { [ "$(count_of try-c.test ".url == \"$1\"")" -ge 1 ]; }
CUT_PATHS=''
# under <path>: milliseconds since it was first asked for.
since() { echo $(($(date +%s%3N) - $(log_of try-c.test | jq "[.[] | select(.url == \"$1\") | .at] | min"))); }

must until_true 90 "the first sitemap file is asked for" asked_c /maps/named.xml
pause_ms $((500 + RANDOM % 2000))
svc kill kage > /dev/null 2>&1
age="$(since /maps/named.xml)"
note "SIGKILL ${age} ms after /maps/named.xml was asked for"
if [ "${age}" -lt 8000 ]; then CUT_PATHS+="/maps/named.xml "; else not_met "4: the kill came after named.xml had been answered"; fi
start_server
snap "${OUT}/snaps-c"

# cut_at <path>: a stop with wind_down 1 s while that is under way. That it
# was under way is the server's own word: it says that it cut something.
cut_at() {
    local end=$((SECONDS + 90)) age before
    until asked_c "$1"; do
        if [ "${SECONDS}" -ge "${end}" ]; then not_met "4, 5: $1 was never asked for"; return 0; fi
        sleep 0.2
    done
    pause_ms $((200 + RANDOM % 1500))
    age="$(since "$1")"
    note "stop ${age} ms after $1 was asked for"
    before="$(lines 'pages were still being read when the wait was over')"
    stop_server
    if [ "$(lines 'pages were still being read when the wait was over')" -gt "${before}" ]; then
        CUT_PATHS+="$1 "
    else
        not_met "4, 5: nothing was cut at the stop during $1 (${age} ms, waited for ${WAITED})"
    fi
    start_server
    snap "${OUT}/snaps-c"
}
cut_at /sitemap.xml
cut_at /maps/child.xml
cut_at /a2
cut_at /list
JOB="${C}"
job_end "${C}" 240
note "it ended at ${SECONDS} s; cut: ${CUT_PATHS}"
equal "15: cut round: every stop ended by itself" "${BAD_STOP}" ""
equal "15: cut round: ready after every start" "${BAD_READY}" ""
equal "12: cut round: after a stop no job was left in a worker's hands" "${BAD_HELD}" ""
equal "12: cut round: the lost worker's count is back at 0" "$(sql "SELECT lost_leases FROM jobs WHERE id = '${C}'")" 0
verify "cut" try-c.test "${C}" "${OUT}/snaps-c"
counts_agree "cut"
snap "${OUT}/snaps-c"
more_checks "cut" try-c.test "${C}" "${OUT}/snaps-c"
want_twice="$(tr ' ' '\n' <<< "${CUT_PATHS}" | grep . | jq -R . | jq -s -S -c 'map({(.): 2}) | add // {}')"
equal "2, 4, 5: cut round: what was cut was asked for twice, everything else once" "$(twice "${LOG}" | jq -S -c .)" "${want_twice}"
equal "5: cut round: a cut page's record says interrupted, then ok; every other says ok" \
    "$(jq -c --arg cut "${CUT_PATHS}" '($cut | split(" ")) as $c | [.[] | . as $i | (.attempts | map(if startswith("ok/") then "ok" else . end)) as $a
        | select($a != (if ($c | index([$i.p])) then ["provider_error/interrupted","ok"] else ["ok"] end)) | {p, attempts}]' <<< "${TABLE}")" "[]"
for file in ${CUT_PATHS}; do
    case "${file}" in
    /maps/* | /sitemap.xml)
        ids="$(sql "SELECT id FROM requests WHERE job_id = '${C}' AND url = 'http://try-c.test${file}' ORDER BY created_at")"
        said=''
        while IFS= read -r rid; do
            [ -n "${rid}" ] || continue
            call GET "/v1/results/${rid}"
            said+="${STATUS}:$(value .outcome):$(value .reason) "
        done <<< "${ids}"
        note "requests of ${file}: ${said}"
        equal "4: cut round: ${file} has two requests, the first ended interrupted, the second ok" \
            "$(grep -c . <<< "${ids}")|$(awk '{ print $1 ~ /:provider_error:interrupted$/ ? "cut" : $1; print $2 ~ /^200:ok:/ ? "ok" : $2 }' <<< "${said}" | tr '\n' ' ')" "2|cut ok "
        ;;
    esac
done
equal "1: cut round: the items are those of the undisturbed crawl" "$(jq -S -c .items <<< "${NORM}")" "$(jq -S -c .items <<< "${BASE}")"
equal "10: cut round: the counts are those of the undisturbed crawl" "$(jq -S -c .counts <<< "${NORM}")" "$(jq -S -c .counts <<< "${BASE}")"

# --- the end -----------------------------------------------------------------------
# A witness that could not see would pass the checks above: it does see.
equal "the witness reads 0 for a page nobody sent" "$(count_of try-c.test '.url == "/nobody"')" 0
equal "and 1 or more for one that was" "$([ "$(count_of try-c.test '.url == "/a1"')" -ge 1 ] && echo yes)" yes
books 120
klog | grep -E '"level":"(ERROR|WARN)"' | cut -c 1-400 | head -n 30 | sed 's/^/     | /'
finish
