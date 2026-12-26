#!/usr/bin/env bash
# try: one Firefox session, level 1 and level 3 under way together, then in turn: does each request send every cookie once, at its latest value?
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# The site keeps its own book of what a browser must hold: every page it
# answers sets turn=<tag> (all share the name), k_<tag> (lasts) and s_<tag>
# (a session cookie), and `del=` ends one. What a request brought is judged
# against the book as it stood when the request came.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const book = new Map(); // name -> the values it may have
const held = new Map(); // tag -> answers the held request
let armed = false;
let told = false;
const say = (line) => console.log(JSON.stringify(line));
const parse = (header = '') =>
  header.split(';').map((s) => s.trim()).filter(Boolean).map((s) => [s.slice(0, s.indexOf('=')), s.slice(s.indexOf('=') + 1)]);
const judge = (got) => {
  const names = got.map(([n]) => n);
  return {
    missing: [...book.keys()].filter((n) => !names.includes(n)),
    old: got.filter(([n, v]) => book.has(n) && !book.get(n).includes(v)).map(([n, v]) => `${n}=${v}`),
    extra: got.filter(([n]) => !book.has(n)).map(([n, v]) => `${n}=${v}`),
    doubled: [...new Set(names.filter((n, i) => names.indexOf(n) !== i))],
  };
};

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const tag = url.searchParams.get('tag') ?? '';
    const got = parse(req.headers.cookie);
    if (url.pathname === '/p') {
      const sent = got.map((c) => c.join('='));
      say({ ev: 'in', tag, diff: judge(got), got: sent, want: [...book].map(([n, v]) => `${n}=${v.join('|')}`) });
      const answer = () => {
        const set = [`turn=${tag}; Path=/; Max-Age=900`, `k_${tag}=1; Path=/; Max-Age=900`, `s_${tag}=1; Path=/`];
        book.set('turn', [tag]).set(`k_${tag}`, ['1']).set(`s_${tag}`, ['1']);
        const del = url.searchParams.get('del');
        if (del) {
          set.push(`${del}=; Path=/; Max-Age=0`);
          book.delete(del);
        }
        // Set by this page and by the open page's own request: either may stand.
        if (url.searchParams.has('both')) {
          set.push(`both=${tag}; Path=/; Max-Age=900`);
          book.set('both', [...(book.get('both') ?? []), tag]);
        }
        const script = url.searchParams.has('watch') ? "<script>setInterval(() => fetch('/tick').catch(() => {}), 1000);</script>" : '';
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store', 'set-cookie': set });
        res.end(`<!doctype html><link rel="icon" href="data:,"><h1>Page ${tag}</h1><p>This page was sent: ${sent.join(', ')}.</p>${script}`);
        say({ ev: 'out', tag });
      };
      if (url.searchParams.has('hold')) held.set(tag, answer);
      else answer();
      return;
    }
    if (url.pathname === '/release') {
      const answer = held.get(tag);
      held.delete(tag);
      answer?.();
      res.end(answer ? 'ok' : 'nothing held');
      return;
    }
    if (url.pathname === '/arm') {
      armed = true;
      res.end('ok');
      return;
    }
    if (url.pathname === '/tick') {
      const set = [];
      if (armed) {
        armed = false;
        set.push('bg=1; Path=/; Max-Age=900', 'both=page; Path=/; Max-Age=900');
        book.set('bg', ['1']).set('both', ['page']);
        say({ ev: 'set-by-page' });
      } else if (!told && book.has('bg') && got.some(([n]) => n === 'bg')) {
        told = true;
        say({ ev: 'page-holds' });
      }
      res.writeHead(204, set.length ? { 'set-cookie': set } : {}).end();
      return;
    }
    res.writeHead(404).end();
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3

call POST /v1/sessions '{"id":"s070","persona":{"engines":["firefox"]},"domain":"try-a.test"}'
must expect 201 "a session of a Firefox persona"
WHO="$(value .persona.id)"

SENT=0
seen_log() { served try-a.test | grep '^{' | jq --slurp --compact-output .; }
arrived() { [ "$(seen_log | jq --arg t "$1" '[.[] | select(.ev == "in" and .tag == $t)] | length')" -ge 1 ]; }
logged() { [ "$(seen_log | jq --arg e "$1" '[.[] | select(.ev == $e)] | length')" -ge 1 ]; }
entry() { seen_log | jq --compact-output --arg t "$1" '[.[] | select(.ev == "in" and .tag == $t)][0] // {}'; }
# request <level> <tag> [query]: the body of a fetch in the session.
request() {
    local more=''
    if [ "$1" = 3 ]; then more=',"behavior":{"scroll_depth":0,"dwell_ms":1000}'; fi
    printf '{"url":"http://try-a.test/p?tag=%s%s","level":%s,"session_id":"s070","timeout_ms":60000,"max_retries":0%s}' \
        "$2" "${3:+&$3}" "$1" "${more}"
}
# answered <tag>: of STATUS and BODY, the answer of that request.
answered() {
    check "$1: answered ok (HTTP ${STATUS}), one attempt, by the session's persona" \
        ".outcome == \"ok\" and .status == 200 and .persona.id == \"${WHO}\" and (.attempts | length) == 1"
}
# right <tag>: what the site was sent with that request.
right() {
    check "$1: sent every cookie once, at its latest value, and none that was ended" \
        '.diff == {"missing":[],"old":[],"extra":[],"doubled":[]}' "$(entry "$1")"
}
# send <tag> <level> [query]: a request in the background; take <tag>: its answer.
send() {
    SENT=$((SENT + 1))
    (
        call POST /v1/fetch "$(request "$2" "$1" "${3:-}")"
        printf '%s' "${BODY}" > "${OUT}/$1.body"
        printf '%s' "${STATUS}" > "${OUT}/$1.status"
    ) &
}
take() { STATUS="$(cat "${OUT}/$1.status")" BODY="$(cat "${OUT}/$1.body")"; }
# alone <tag> <level> [query]: one request by itself, judged.
alone() {
    SENT=$((SENT + 1))
    call POST /v1/fetch "$(request "$2" "$1" "${3:-}")"
    answered "$1"
    right "$1"
}
let_go() { get "http://try-a.test/release?tag=$1" > /dev/null; }

echo "==> the ordinary case, in turn: 1, 3, 1, 3, each ending a cookie the other level set"
SENT=$((SENT + 1))
call POST /v1/fetch "$(request 1 a1)"
must answered a1
right a1
SENT=$((SENT + 1))
call POST /v1/fetch "$(request 3 b1 del=k_a1)"
must answered b1
right b1
alone a2 1 del=k_b1
alone b2 3

# together <level> <tag> <query> <level> <tag> <query>: the first is held at
# the site; the second is sent while it is out.
together() {
    local end
    send "$2" "$1" "hold=1&$3"
    until_true 60 "the level $1 request is at the site, unanswered" arrived "$2"
    if [ "${HELD}" = true ]; then
        send "$5" "$4" "$6"
        # Whether Kage lets it to the site meanwhile is its choice: give it 8 s.
        end=$((SECONDS + 8))
        while [ "${SECONDS}" -lt "${end}" ] && ! arrived "$5"; do sleep 0.5; done
        if [ -s "${OUT}/$2.status" ] || [ -s "${OUT}/$5.status" ]; then
            not_met "$2 and $5 under way together (one was answered before the held page was let go)"
        elif arrived "$5"; then
            note "both are at the site together"
        else
            note "$5 (level $4) is unanswered for 8 s while $2 is held, and the site has not been asked: Kage runs them in turn"
        fi
    else
        send "$5" "$4" "$6"
    fi
    let_go "$2"
    wait
    take "$2"
    answered "$2"
    right "$2"
    take "$5"
    answered "$5"
    right "$5"
}

echo "==> together: level 3 held, level 1 sent meanwhile; then each level by itself"
together 3 h3 del=k_a2 1 w1 del=k_b2
alone c3 3
alone c1 1

echo "==> together: level 1 held, level 3 sent meanwhile; then each level by itself"
together 1 h1 del=k_h3 3 w3 del=k_w1
alone d3 3
alone d1 1

echo "==> together: both fired in the same moment, three times; then each level by itself"
for round in 1 2 3; do
    send "f3_${round}" 3
    send "f1_${round}" 1
    wait
    for one in "f3_${round}" "f1_${round}"; do
        take "${one}"
        answered "${one}"
        right "${one}"
    done
done
alone e3 3
alone e1 1

echo "==> the page a level 3 visit left open sets cookies while a level 1 request is out"
alone o3 3 watch=1
send o1 1 'hold=1&both=1'
until_true 60 "the level 1 request is at the site, unanswered" arrived o1
if [ "${HELD}" = true ]; then
    get http://try-a.test/arm > /dev/null
    until_true 20 "the open page's own request was answered with cookies" logged set-by-page
    until_true 20 "and the browser sends them: it holds them" logged page-holds
    if [ -s "${OUT}/o1.status" ]; then not_met "level 1 still out when the browser took the cookies"; fi
fi
let_go o1
wait
take o1
answered o1
right o1
# Level 3 first: what an open page got reaches level 1 with the next page in the browser (spec 6.4).
alone g3 3
alone g1 1
both_of() { entry "$1" | jq --raw-output '[.got[]? | select(startswith("both="))] | join(" ")'; }
note "the cookie both sides set: level 3 sends '$(both_of g3)', level 1 sends '$(both_of g1)'"
equal "both levels send the same one value of the cookie both sides set" "$(both_of g1)" "$(both_of g3)"

echo "==> the site's side"
equal "the site was asked for a page once per request" \
    "$(seen_log | jq --compact-output '[.[] | select(.ev == "in") | .tag] | [length, (unique | length)]')" "[${SENT},${SENT}]"
note "the order the site was asked and answered in: $(seen_log | jq --raw-output '[.[] | select(.ev == "in" or .ev == "out") | "\(.ev):\(.tag)"] | join(" ")')"

if [ -e "${OUT}/.failed" ]; then
    echo "==> the site's lines that were not right"
    seen_log | jq --compact-output '.[] | select(.ev == "in" and (.diff | [.[]] | add | length) > 0)' | cut -c 1-2000
    echo "==> the last lines of kage"
    klog | tail -n 40 | cut -c 1-600
    echo "==> the last lines of the Firefox sidecar"
    klog browser-firefox | tail -n 30 | cut -c 1-600
fi
finish
