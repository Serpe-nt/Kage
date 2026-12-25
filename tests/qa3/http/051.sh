#!/usr/bin/env bash
# try: a crawl's headers, page by page (links, redirects, sitemaps, two origins) at levels 0 and 1, and the jobs that refuse a credential
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
cleanup() {
    docker rm --force "qa3-${WORLD}-try-a.test" "qa3-${WORLD}-try-b.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# One random word for each value, so that a find says which. None is printed.
declare -A S
for name in key agent language referer xrw refused; do
    S[${name}]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
done
UA="qa3-agent/${S[agent]}"
AL="fi,x-${S[language]};q=0.5"
XRW="${S[xrw]}"

# --- two sites of the try's own ---------------------------------------------
# try-a.test is read at level 0, try-b.test at level 1. Each has two origins:
# port 80 ("A") and port 8080 ("B").
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const [site] = process.argv.slice(2);
const A = `http://${site}`;
const B = `http://${site}:8080`;
// What a path answers: a redirect, a sitemap, or a page with these links.
function answerFor(path) {
  const [, level, crawl, name] = path.split('/');
  const p = `/${level}/${crawl}`;
  const moved = {
    'one/rseed': `${B}${p}/landed`,
    'one/hop': `${B}${p}/hop-landed`,
    'one/back': `${A}${p}/back-landed`,
    'two/start': `${B}${p}/landed`,
  }[`${crawl}/${name}`];
  if (moved) return { moved };
  if (name === 'sitemap.xml') {
    const urls = [`${A}${p}/sm-a`, `${B}${p}/sm-b`].map((u) => `<url><loc>${u}</loc></url>`).join('');
    return { xml: `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${urls}</urlset>` };
  }
  const links = {
    'one/seed': [`${A}${p}/a-link`, `${B}${p}/b-link`, `${A}${p}/hop`, `${B}${p}/back`],
    'one/b-link': [`${A}${p}/a-from-b`],
    'two/seed': [`${B}${p}/link`],
  }[`${crawl}/${name}`];
  return { links: links ?? [] };
}
// The log stays in memory (GET /__log): it holds the header values, and a
// container's output is kept with the run.
const log = [];
let listening = 0;
for (const port of [80, 8080]) {
  http
    .createServer((req, res) => {
      const path = req.url.split('?')[0];
      if (path === '/__log') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify(log));
        return;
      }
      log.push({ port, url: req.url, path, headers: req.headers });
      const answer = /^\/l[01]\/(one|two|map)\//.test(path) ? answerFor(path) : null;
      if (!answer) {
        res.writeHead(404, { 'content-type': 'text/plain' });
        res.end('not here');
      } else if (answer.moved) {
        res.writeHead(302, { location: answer.moved });
        res.end();
      } else if (answer.xml) {
        res.writeHead(200, { 'content-type': 'application/xml' });
        res.end(answer.xml);
      } else {
        const links = answer.links.map((u, i) => `<p>Read the next article, number ${i + 1}: <a href="${u}">${u.split('/').pop()}</a>.</p>`).join('');
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
        res.end(`<html><head><title>${path}</title></head><body><h1>${path} on ${port}</h1><p>This is the page ${path} with words of its own.</p>${links}</body></html>`);
      }
    })
    .listen(port, '0.0.0.0', () => {
      listening += 1;
      if (listening === 2) console.log('listening');
    });
}
JS

seen() { get "http://$1/__log"; }
# said <request> : which of the caller's values that one request carried.
said() {
    jq --raw-output --arg k "${S[key]}" --arg u "${UA}" --arg uw "${S[agent]}" --arg l "${AL}" --arg lw "${S[language]}" \
        --arg x "${XRW}" --arg r "${REF}" --arg a "http://${SITEHOST}" --arg lvl "/l${LEVEL}/" '
        def flag(n; whole; word): if .headers[n] == whole then "1" elif ((.headers | tostring) + .url | contains(word)) then "elsewhere" else "0" end;
        (.headers.referer) as $f
        | (if $f == null then "none" elif $f == $r then "mine" elif $f == ($a + "/") then "originA"
           elif $f == ($a + ":8080/") then "originB" elif ($f | startswith($a + ":8080" + $lvl)) then "pageB"
           elif ($f | startswith($a + $lvl)) then "pageA" else "other" end) as $ref
        | "port=\(.port) key=\(flag("x-try-key"; $k; $k)) ua=\(flag("user-agent"; $u; $uw)) al=\(flag("accept-language"; $l; $lw)) xrw=\(flag("x-requested-with"; $x; $x)) ref=\($ref)"
    ' <<< "$1"
}

# The filter is tried on a request made by hand before anything is judged by it.
LEVEL=0 SITEHOST=try-a.test REF="http://try-a.test/came-from/${S[referer]}"
HAND="$(jq --null-input --compact-output --arg k "${S[key]}" --arg u "${UA}" --arg r "${REF}" --arg x "${XRW}" \
    '{port: 80, url: "/x", path: "/x", headers: {"x-try-key": $k, "user-agent": $u, "accept-language": "other", "referer": $r, "x-requested-with": ("more " + $x)}}')"
if [ "$(said "${HAND}")" != "port=80 key=1 ua=1 al=0 xrw=elsewhere ref=mine" ]; then
    echo "BROKEN the filter of this try says: $(said "${HAND}")" >&2
    exit 2
fi

up || exit 3
serve try-a.test "${OUT}/site.mjs" try-a.test || exit 3
serve try-b.test "${OUT}/site.mjs" try-b.test || exit 3

# came <what> <path below /lN/> <expected>: the one request for that path (in
# HOPS) carried exactly this. "ref=*": the documents do not say which Referer;
# it is noted, not judged. A page nobody asked for is "not met", never a pass.
came() {
    local found count got want="$3" path="/l${LEVEL}/$2"
    found="$(jq --compact-output --arg p "${path}" '[.[] | select(.path == $p)]' <<< "${HOPS}")"
    count="$(jq length <<< "${found}")"
    if [ "${count:-0}" -eq 0 ]; then not_met "level ${LEVEL}, $1: ${path} was never asked for"; return 0; fi
    if [ "${count}" -ne 1 ]; then fail "level ${LEVEL}, $1: ${path} is asked for once" "asked ${count} times"; return 0; fi
    got="$(said "$(jq --compact-output '.[0]' <<< "${found}")")"
    if [[ "${want}" == *"ref=*" ]]; then
        note "level ${LEVEL}, ${path}: the Referer is ${got##*ref=} (documents silent)"
        got="${got% ref=*}" want="${want% ref=\*}"
    fi
    equal "level ${LEVEL}, $1 (${path})" "${got}" "${want}"
}
# crawl <members besides type and defaults>: starts it, waits for its end.
crawl() {
    local persona=""
    [ "${LEVEL}" -eq 0 ] || persona=',"persona":{"engines":["firefox"]}'
    call POST /v1/jobs "{\"type\":\"crawl\",$1,\"max_depth\":3,\"max_pages\":20,\"defaults\":{\"level\":${LEVEL},\"headers\":${SENT}${persona}}}"
    JOB="$(value '.id // empty')"
    if [ -z "${JOB}" ]; then fail "level ${LEVEL}: the crawl is taken" "HTTP ${STATUS} $(value '.code // "?"') $(value '.header // ""')"; return 1; fi
    pass "level ${LEVEL}: the crawl is taken"
    job_end "${JOB}" 240
    equal "level ${LEVEL}: the crawl ends succeeded" "$(value .state)" succeeded
    note "crawl: paused=$(value '.paused.reason // "-"') fetched=$(value .crawl.fetched) failed=$(value .crawl.failed) ended=$(value .crawl.ended) skipped=$(value '.crawl.skipped | tostring')"
    HOPS="$(seen "${SITEHOST}")"
}

for LEVEL in 0 1; do
    if [ "${LEVEL}" -eq 0 ]; then SITEHOST=try-a.test; else SITEHOST=try-b.test; fi
    A="http://${SITEHOST}" B="http://${SITEHOST}:8080"
    REF="${A}/came-from/${S[referer]}"
    if [ "${LEVEL}" -eq 0 ]; then
        SENT="$(jq --null-input --compact-output --arg k "${S[key]}" --arg u "${UA}" --arg l "${AL}" --arg r "${REF}" --arg x "${XRW}" \
            '{"X-Try-Key": $k, "User-Agent": $u, "Accept-Language": $l, "Referer": $r, "X-Requested-With": $x}')"
        TYPED="port=80 key=1 ua=1 al=1 xrw=1 ref=mine" LINKED="port=80 key=1 ua=1 al=1 xrw=1 ref=mine"
        CROSS="port=8080 key=0 ua=1 al=1 xrw=1 ref=none"
        BACK="port=80 key=0 ua=1 al=1 xrw=1 ref=none"
        SEED_B="port=8080 key=1 ua=1 al=1 xrw=1 ref=mine" LINK_B="port=8080 key=1 ua=1 al=1 xrw=1 ref=mine"
    else
        SENT="$(jq --null-input --compact-output --arg k "${S[key]}" --arg r "${REF}" --arg x "${XRW}" \
            '{"X-Try-Key": $k, "Referer": $r, "X-Requested-With": $x}')"
        TYPED="port=80 key=1 ua=0 al=0 xrw=1 ref=mine" LINKED="port=80 key=1 ua=0 al=0 xrw=1 ref=*"
        CROSS="port=8080 key=0 ua=0 al=0 xrw=1 ref=originA"
        BACK="port=80 key=0 ua=0 al=0 xrw=1 ref=*"
        SEED_B="port=8080 key=1 ua=0 al=0 xrw=1 ref=originA" LINK_B="port=8080 key=1 ua=0 al=0 xrw=1 ref=*"
    fi

    echo "==> level ${LEVEL}: seeds on one origin, links and redirects to and from another"
    if crawl "\"seeds\":[\"${A}/l${LEVEL}/one/seed\",\"${A}/l${LEVEL}/one/rseed\"]"; then
        came "a seed has all of them" one/seed "${TYPED}"
        came "a seed that redirects has all of them on its own origin" one/rseed "${TYPED}"
        came "the redirect from that seed to another origin" one/landed "${CROSS}"
        came "a linked page of the seeds' origin" one/a-link "${LINKED}"
        came "a linked page of another origin" one/b-link "${CROSS}"
        came "a page of the seeds' origin linked from another origin's page" one/a-from-b "${LINKED}"
        came "a linked page of the seeds' origin that redirects" one/hop "${LINKED}"
        came "its redirect to another origin" one/hop-landed "${CROSS}"
        came "a linked page of another origin that redirects back" one/back "${CROSS}"
        came "the redirect back to the seeds' origin brings nothing back" one/back-landed "${BACK}"
    fi

    echo "==> level ${LEVEL}: seeds on two origins, one redirects to the other"
    if crawl "\"seeds\":[\"${A}/l${LEVEL}/two/start\",\"${B}/l${LEVEL}/two/seed\"]"; then
        came "the first seed has all of them" two/start "${TYPED}"
        came "the second seed, on the other origin, has all of them (control)" two/seed "${SEED_B}"
        came "a page linked there has all of them (control)" two/link "${LINK_B}"
        came "a redirect into another seed's origin takes only what crosses" two/landed "${CROSS}"
    fi

    echo "==> level ${LEVEL}: a sitemap on the seeds' origin naming a page of each origin"
    if crawl "\"seeds\":[\"${A}/l${LEVEL}/map/seed\"],\"sitemaps\":[\"${A}/l${LEVEL}/map/sitemap.xml\"]"; then
        note "the job's sitemaps: $(value '[.crawl.sitemaps[]? | .state] | tostring')"
        came "the seed has all of them" map/seed "${TYPED}"
        came "the sitemap itself has none of them (at level 1 a browser reads it: a control there)" map/sitemap.xml "port=80 key=0 ua=0 al=0 xrw=0 ref=none"
        came "a page of the seeds' origin that the sitemap names" map/sm-a "${TYPED}"
        came "a page of another origin that the sitemap names" map/sm-b "${CROSS}"
        if [ "${LEVEL}" -eq 0 ]; then
            equal "level 0: the sitemap is asked for as Kage" \
                "$(jq '[.[] | select(.path == "/l0/map/sitemap.xml") | .headers["user-agent"] // "" | startswith("kage/")] | length > 0 and all' <<< "${HOPS}")" true
        fi
    fi

    if [ "${LEVEL}" -eq 1 ]; then
        equal "level 1: every page was asked for with a Firefox persona's own User-Agent" \
            "$(jq '[.[] | select((.path | startswith("/l1/")) and (.path | endswith("sitemap.xml") | not)) | .headers["user-agent"] // "" | contains("Firefox/")] | length > 0 and all' <<< "$(seen try-b.test)")" true
    fi
done

# --- what a job refuses -----------------------------------------------------
# Not repeated (crates/kage-api/tests): a crawl's Cookie and authorization at
# levels 0 and 1, a batch's defaults Cookie and item Authorization at level 0.
echo "==> jobs that would have to keep a credential"
URL=http://try-a.test/ref/page
VALUE="s=${S[refused]}"
jobs_stored() { sql "SELECT count(*) FROM jobs"; }
# refused <what> <header> <job>
refused() {
    call POST /v1/jobs "$3"
    equal "$1" "${STATUS} $(value '.code // "-"') $(value '.header // "-" | ascii_downcase')" "422 header_denied ${2,,}"
}
in_defaults() { echo "{\"type\":\"batch\",\"urls\":[\"${URL}\"],\"defaults\":{\"level\":$1,\"headers\":{\"$2\":\"${VALUE}\"}}}"; }
in_item() { echo "{\"type\":\"batch\",\"defaults\":{\"level\":$1},\"items\":[{\"url\":\"${URL}\",\"headers\":{\"$2\":\"${VALUE}\"}}]}"; }
# defaults that no item uses, since each item has headers of its own.
unused() { echo "{\"type\":\"batch\",\"defaults\":{\"level\":$1,\"headers\":{\"$2\":\"${VALUE}\"}},\"items\":[{\"url\":\"${URL}\",\"headers\":{\"X-Requested-With\":\"own\"}}]}"; }
in_crawl() { echo "{\"type\":\"crawl\",\"seeds\":[\"${URL}\"],\"defaults\":{\"level\":$1,\"headers\":{\"$2\":\"${VALUE}\"}}}"; }

BEFORE="$(jobs_stored)"
equal "control: the crawls above are in the table of jobs" "$([ "${BEFORE:-0}" -ge 1 ] && echo yes)" yes
refused "level 0, batch defaults, Authorization" Authorization "$(in_defaults 0 Authorization)"
refused "level 1, batch defaults, Cookie" Cookie "$(in_defaults 1 Cookie)"
refused "level 1, batch defaults, authorization" authorization "$(in_defaults 1 authorization)"
refused "level 0, batch item, Cookie" Cookie "$(in_item 0 Cookie)"
refused "level 1, batch item, cookie" cookie "$(in_item 1 cookie)"
refused "level 1, batch item, AUTHORIZATION" AUTHORIZATION "$(in_item 1 AUTHORIZATION)"
for level in 0 1; do
    refused "level ${level}, batch defaults that every item replaces, Cookie" Cookie "$(unused "${level}" Cookie)"
    refused "level ${level}, batch defaults that every item replaces, Authorization" Authorization "$(unused "${level}" Authorization)"
    refused "level ${level}, crawl defaults, COOKIE" COOKIE "$(in_crawl "${level}" COOKIE)"
    refused "level ${level}, crawl defaults, AuThOrIzAtIoN" AuThOrIzAtIoN "$(in_crawl "${level}" AuThOrIzAtIoN)"
done
refused "level 1, crawl defaults, User-Agent" User-Agent "$(in_crawl 1 User-Agent)"
refused "level 1, crawl defaults, accept-language" accept-language "$(in_crawl 1 accept-language)"
refused "level 1, batch defaults, User-Agent" User-Agent "$(in_defaults 1 User-Agent)"
refused "level 1, batch item, Accept-Language" Accept-Language "$(in_item 1 Accept-Language)"
equal "no job was stored by any of them" "$(jobs_stored)" "${BEFORE}"

# found_in <word>: the tables of the database that have it in any column.
found_in() {
    sql "SELECT coalesce(string_agg(tablename, ',' ORDER BY tablename), '') FROM pg_tables WHERE schemaname = 'public' AND (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I x WHERE position(%L in x::text) > 0', tablename, '$1'), false, true, '')))[1]::text::int > 0"
}
equal "control: the search of the database finds the crawls' unknown header" "$([ -n "$(found_in "${S[key]}")" ] && echo yes)" yes
equal "the refused value is in no table" "$(found_in "${S[refused]}")" ""
klog kage > "${WORK}/kage.log"
equal "control: Kage's log was read" "$([ -s "${WORK}/kage.log" ] && echo yes)" yes
equal "the refused value is not in Kage's log" "$(grep --count "${S[refused]}" "${WORK}/kage.log")" 0

# The same bodies without the header are taken: the refusal was the header's.
for level in 0 1; do
    for one in "batch,\"urls\":[\"${URL}\"]" "batch,\"items\":[{\"url\":\"${URL}\"}]" "crawl,\"seeds\":[\"${URL}\"]"; do
        call POST /v1/jobs "{\"type\":\"${one%%,*}\",${one#*,},\"defaults\":{\"level\":${level}}}"
        equal "control: level ${level}, the ${one%%,*} without the header is taken" "${STATUS}" 201
    done
done
finish
