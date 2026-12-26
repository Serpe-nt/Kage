#!/usr/bin/env bash
# try: level 1's asset cache over a stop, a kill -9 and a stop past the lifetimes: what the site is asked, with which validators
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# Visits of one page by one persona (spec §9), http.fetch_subresources on:
#   V1, V2 | stop, start | V3 | kill -9, start | V4 (new cookie), V5 | stop,
#   the short lifetimes run out, start | V6 | stop, start | V7
# Not here: `kage cookies clear` (059.sh, crates/kage/tests/cookies_cli.rs),
# another persona and level 0 (crates/kage-http/tests/asset_store.rs).

ASSETS=(fresh.css etag.js lmold.js lmrun.js short.css vary.css gone.js gonettl.js relm.js err.js icon.png)
W1="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
W2="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"

WORK="$(mktemp --directory)"
cleanup() {
    hits > "${OUT}/requests.json" 2> /dev/null
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
hits() { served try-a.test | sed -n 's/^REQ //p' | jq --compact-output --slurp .; }
trap cleanup EXIT

up KAGE__HTTP__FETCH_SUBRESOURCES=true || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const [w1, w2] = process.argv.slice(2);
const start = Date.now();
const ago = (seconds) => new Date(start - seconds * 1000).toUTCString();
const old = ago(30 * 86400);
// A tenth of its age is some 240 s: fresh for that long.
const running = ago(2400);
const other = ago(20 * 86400);
const scrub = (text) => text.split(w1).join('w1').split(w2).join('w2');
const css = 'text/css';
const js = 'text/javascript';
// name: media type, status, headers of the first answer
const assets = {
  'fresh.css': [css, 200, { 'cache-control': 'max-age=3600', etag: '"f1"' }],
  'etag.js': [js, 200, { etag: '"e1"' }],
  'lmold.js': [js, 200, { 'last-modified': old }],
  'lmrun.js': [js, 200, { 'last-modified': running }],
  'short.css': [css, 200, { 'cache-control': 'max-age=240', etag: '"s1"', 'last-modified': old }],
  'vary.css': [css, 200, { 'cache-control': 'max-age=3600', vary: 'Cookie', etag: '"v1"', 'last-modified': old }],
  'gone.js': [js, 410, { etag: '"g1"', 'last-modified': old }],
  'gonettl.js': [js, 410, { 'cache-control': 'max-age=240', etag: '"h1"', 'last-modified': old }],
  'relm.js': [js, 200, { 'cache-control': 'max-age=0', etag: '"r1"', 'last-modified': old }],
  'err.js': [js, 200, { 'cache-control': 'max-age=0', etag: '"x1"' }],
  'icon.png': ['image/png', 200, { 'cache-control': 'max-age=3600' }],
};
const links = Object.keys(assets)
  .map((name) =>
    name.endsWith('.css') ? `<link rel="stylesheet" href="/a/${name}">`
    : name.endsWith('.js') ? `<script src="/a/${name}"></script>`
    : `<link rel="icon" href="/a/${name}">`)
  .join('\n');
let visit = 0;
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const name = url.pathname.startsWith('/a/') ? url.pathname.slice(3) : '';
    const inm = req.headers['if-none-match'];
    const ims = req.headers['if-modified-since'];
    const asset = assets[name];
    const asked = [
      ...(inm === undefined ? [] : [`etag:${inm.replaceAll('"', '')}`]),
      ...(ims === undefined ? [] : [ims === asset?.[2]['last-modified'] ? 'since' : 'since-other']),
    ].join('+') || 'plain';
    if (url.pathname === '/page') visit = Number(url.searchParams.get('n'));
    console.log('REQ ' + JSON.stringify({ visit, path: url.pathname, asked, cookie: scrub(req.headers.cookie ?? '') }));
    if (url.pathname === '/page') {
      const head = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
      if (visit === 1) head['set-cookie'] = `v=${w1}; Path=/; Max-Age=3600`;
      if (visit === 4) head['set-cookie'] = `v=${w2}; Path=/; Max-Age=3600`;
      res.writeHead(200, head);
      return res.end(`<!doctype html><html><head><title>A page</title>\n${links}\n</head><body><h1>A page</h1><p>A page of the try, with some words to read on it.</p></body></html>`);
    }
    if (!asset) return res.writeHead(404).end('not here');
    const [type, status, headers] = asset;
    const send = (code, more) => {
      res.writeHead(code, { 'content-type': type, ...more });
      res.end(code === 304 ? undefined : '/* x */');
    };
    if (name === 'err.js' && visit === 2) return send(500, {});
    const validated = status === 200 && (inm !== undefined || ims !== undefined);
    if (!validated) return send(status, headers);
    // A 304 that names another ETag, one that names another Last-Modified,
    // and one that gives a longer life.
    if (name === 'etag.js') return send(304, { etag: '"e2"' });
    if (name === 'relm.js' && visit === 2) return send(304, { ...headers, 'last-modified': other });
    if (name === 'short.css') return send(304, { 'cache-control': 'max-age=3600', etag: '"s1"' });
    return send(304, headers);
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" "${W1}" "${W2}" || exit 3
reaches() { get http://try-a.test/ping; }
must until_true 30 "the site answers in the world" reaches

call POST /v1/sessions '{"id":"try061","persona":{"engines":["firefox"]},"domain":"try-a.test"}'
must expect 201 "a session with a Firefox persona"
PERSONA="$(value .persona.id)"

# visit <n>: a level-1 fetch in the session. Leaves H, what the site was asked
# meanwhile, and AT, when the visit was begun.
visit() {
    local n="$1" from
    from="$(hits | jq length)"
    AT="$(date +%s)"
    fetch "http://try-a.test/page?n=${n}" 1 '"session_id":"try061","max_retries":0'
    must equal "V${n}: ok at level 1, by the session's persona" \
        "${STATUS} $(value .outcome) $(value .level) $(value .persona.id)" "200 ok 1 ${PERSONA}"
    sleep 1
    H="$(hits | jq --compact-output ".[${from}:]")"
    must equal "V${n} control: the site was asked for the page once" \
        "$(jq '[.[] | select(.path == "/page")] | length' <<< "${H}")" 1
    note "V${n}: $(jq --raw-output '[.[] | select(.path != "/page") | "\(.path[3:])=\(.asked)"] | sort | join("  ")' <<< "${H}")"
}
got() { jq --raw-output --arg p "/a/$1" '[.[] | select(.path == $p) | .asked] | if length == 0 then "-" else join(",") end' <<< "${H}"; }
cookie_of() { jq --raw-output --arg p "/a/$1" '[.[] | select(.path == $p) | .cookie] | join(",")' <<< "${H}"; }
# wants <n> <what it shows> <asset=expected ...>: an asset not named is not to
# be asked for. A lifetime of 240 s must not have run out before V6.
wants() {
    local n="$1" why="$2" name pair want
    shift 2
    for name in "${ASSETS[@]}"; do
        want=-
        for pair in "$@"; do
            if [ "${pair%%=*}" = "${name}" ]; then want="${pair#*=}"; fi
        done
        case "${name}" in
        lmrun.js | short.css | gonettl.js)
            if [ "${n}" -ge 2 ] && [ "${n}" -le 5 ] && [ $((AT - T1)) -ge 225 ]; then
                not_met "V${n} ${name}: the visit came $((AT - T1)) s after the first, its lifetime is over"
                continue
            fi
            ;;
        esac
        equal "V${n} ${name} (${why})" "$(got "${name}")" "${want}"
    done
}
running() { docker inspect --format '{{.State.Running}}' "$(_container kage)"; }
stop_kage() { svc stop kage > /dev/null 2>&1; must equal "control: kage was stopped" "$(running)" false; }
kill_kage() { svc kill kage > /dev/null 2>&1; must equal "control: kage was killed" "$(running)" false; }
start_kage() { svc start kage > /dev/null 2>&1; must ready 180; }
# row <asset> <columns>
row() { sql "SELECT $2 FROM http_assets WHERE url = 'http://try-a.test/a/$1'"; }
rows() { sql "SELECT count(*), count(DISTINCT persona_id) FROM http_assets"; }

echo "==> V1: a first visit"
visit 1
T1="${AT}"
ALL=()
for name in "${ASSETS[@]}"; do ALL+=("${name}=plain"); done
wants 1 "first visit: asked plainly" "${ALL[@]}"
must equal "V1 control: the stylesheet that varies was sent with the first cookie" "$(cookie_of vary.css)" "v=w1"
must equal "database: 11 assets of one persona" "$(rows)" "11|1"
equal "database: no validator is kept of a 410" "$(row gone.js "etag IS NULL AND last_modified IS NULL")" t

echo "==> V2: again at once"
visit 2
wants 2 "second visit" etag.js=etag:e1 relm.js=etag:r1+since err.js=etag:x1
equal "database: a 304 that named another ETag did not replace it" "$(row etag.js etag)" '"e1"'
equal "database: the 304 with another Last-Modified ended its entry" "$(row relm.js "count(*)")" 0
equal "database: the 500 ended its entry" "$(row err.js "count(*)")" 0

echo "==> V3: after a stop and a start"
stop_kage
start_kage
visit 3
wants 3 "after a restart; relm and err were forgotten" etag.js=etag:e1 relm.js=plain err.js=plain

echo "==> V4, V5: after kill -9; the page gives a new cookie"
kill_kage
start_kage
visit 4
must equal "V4 control: the cookie for the stylesheet had changed" "$(cookie_of vary.css)" "v=w2"
wants 4 "after kill -9; the cookie changed: by the ETag alone" \
    vary.css=etag:v1 etag.js=etag:e1 relm.js=etag:r1+since err.js=etag:x1
visit 5
wants 5 "the 304 renewed the variant" etag.js=etag:e1 relm.js=etag:r1+since err.js=etag:x1

echo "==> V6: the short lifetimes run out while kage is stopped"
stop_kage
SHORT="url IN ('http://try-a.test/a/lmrun.js','http://try-a.test/a/short.css','http://try-a.test/a/gonettl.js')"
must equal "control: the database holds the three with a short life" "$(sql "SELECT count(*) FROM http_assets WHERE ${SHORT}")" 3
ran_out() { [ "$(sql "SELECT count(*) FROM http_assets WHERE ${SHORT} AND fresh_until > now()")" = 0 ]; }
must until_true 360 "the three lifetimes ran out" ran_out
# A second more: the site's dates and Kage's moments are whole seconds.
sleep 2
start_kage
visit 6
wants 6 "what ran out while kage was down" lmrun.js=since short.css=etag:s1+since gonettl.js=plain \
    etag.js=etag:e1 relm.js=etag:r1+since err.js=etag:x1

echo "==> V7: the renewals outlive a restart"
stop_kage
start_kage
visit 7
wants 7 "renewed at V6, kept over a restart" etag.js=etag:e1 relm.js=etag:r1+since err.js=etag:x1

echo "==> what is stored and said"
equal "database: the one that varies holds a digest of the cookie" \
    "$(row vary.css "varied_by ~ '^cookie=[0-9a-f]{32}$'")" t
equal "database: no cookie value in http_assets" \
    "$(sql "SELECT count(*) FROM http_assets a WHERE a::text LIKE '%${W1}%' OR a::text LIKE '%${W2}%'")" 0
klog > "${WORK}/kage.log"
must equal "control: kage's log was read" "$([ -s "${WORK}/kage.log" ] && echo yes)" yes
equal "log: lines with a cookie value" "$(grep --count --fixed-strings -e "${W1}" -e "${W2}" "${WORK}/kage.log")" 0
equal "log: the asset cache was always read and saved" \
    "$(grep --count --extended-regexp 'the asset cache (could not be|was not)' "${WORK}/kage.log")" 0

finish
