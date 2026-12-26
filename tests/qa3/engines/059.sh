#!/usr/bin/env bash
# try: a list that loads twenty more at each end: scroll, click the 60th entry, go back, scroll to its end; nothing asked for twice
# limit: 20m
#
# 20 entries come with the page, 20 more by script each time its end comes near,
# five times (120). The browser may keep every answer for ten minutes, as a real
# site lets it, and a list loaded again (no back/forward cache) builds itself
# from what the history holds. Chromium has try-a.test, Firefox try-b.test.
#
# Flow `main`: goto, scroll, wait for the 40th, scroll, wait for the 60th, scroll
#   past it (so that no load is on the way when the page is left), click the
#   60th, capture the entry, back, scroll on to the 120th and past it, capture.
# Flow `one`: one scroll of depth 1 by itself; how far one step follows a list
#   that grows under it is written down, not judged.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const PLACES = ['harbour', 'orchard', 'mill', 'station', 'library', 'bridge', 'market', 'garden'];
const item = (n) => ({ n, title: `Entry ${n}: the ${PLACES[n % PLACES.length]}`, text: `A short note about walk number ${n}.` });
const range = (page) => Array.from({ length: 20 }, (_, i) => item((page - 1) * 20 + i + 1));
const card = (f, e) => `<article id="e${e.n}"><h2><a id="a${e.n}" href="/entry/${e.n}?f=${f}">${e.title}</a></h2><p>${e.text}</p></article>`;
const head = (f, title) => '<!doctype html><html lang="en"><head><meta charset="utf-8">'
  + '<meta name="viewport" content="width=device-width,initial-scale=1">'
  + `<title>${title}</title><link rel="icon" href="data:,"><link rel="stylesheet" href="/style.css?f=${f}"></head>`;
const list = (f) => `${head(f, 'Walks')}<body data-page="list"><main><h1>Walks</h1><p>Every walk we have written up, newest first.</p>
<div id="list">${range(1).map((e) => card(f, e)).join('')}</div>
<p id="more">More walks load as you read on.</p></main><pre id="record"></pre><script src="/page.js?f=${f}"></script></body></html>`;
const entry = (f, n) => `${head(f, item(n).title)}<body data-page="entry" data-n="${n}"><main><h1>${item(n).title}</h1>
<p>${item(n).text} It starts at the old gate and takes about an hour.</p></main><pre id="record"></pre><script src="/page.js?f=${f}"></script></body></html>`;

const style = 'body { font: 16px/1.4 sans-serif; max-width: 40rem; margin: 0 auto; padding: 0 16px }'
  + 'article { height: 130px; border-top: 1px solid #ccc; overflow: hidden } h2 { font-size: 18px; margin: 16px 0 4px }'
  + '#more { height: 60px } #record { height: 16px; overflow: hidden; font-size: 9px; margin: 0 }';

const script = `
const f = new URLSearchParams(location.search).get('f');
const kept = () => JSON.parse(sessionStorage.getItem('record-' + f) || '[]');
const render = () => { document.getElementById('record').textContent = kept().join(' '); };
const tell = (word) => {
  sessionStorage.setItem('record-' + f, JSON.stringify([...kept(), word]));
  render();
  navigator.sendBeacon('/heard?f=' + f, word);
};
let wheeled = false;
addEventListener('wheel', (event) => {
  if (!event.isTrusted) tell('untrusted-wheel');
  else if (!wheeled) { wheeled = true; tell('wheel'); }
}, { passive: true });
addEventListener('pageshow', (event) => { if (event.persisted) tell('back-from-cache'); });
addEventListener('click', (event) => {
  const link = event.target.closest('a');
  tell('click:' + (link ? link.id : event.target.localName) + (event.isTrusted ? '' : ':untrusted'));
  if (document.body.dataset.page === 'list') keep();
}, true);

let pages = 1;
let busy = false;
const keep = () => history.replaceState({ pages, y: scrollY }, '');
const add = async (page) => {
  const items = await (await fetch('/api?f=' + f + '&page=' + page)).json();
  const list = document.getElementById('list');
  for (const e of items) {
    const article = document.createElement('article');
    article.id = 'e' + e.n;
    const h2 = document.createElement('h2');
    const a = document.createElement('a');
    a.id = 'a' + e.n;
    a.href = '/entry/' + e.n + '?f=' + f;
    a.textContent = e.title;
    h2.append(a);
    const p = document.createElement('p');
    p.textContent = e.text;
    article.append(h2, p);
    list.append(article);
  }
  pages = page;
};
const run = async () => {
  if (document.body.dataset.page === 'entry') {
    tell('entry' + document.body.dataset.n);
    return;
  }
  history.scrollRestoration = 'manual';
  const state = history.state;
  if (state && state.pages > 1) {
    busy = true;
    for (let page = 2; page <= state.pages; page += 1) await add(page);
    busy = false;
    scrollTo(0, state.y);
    tell('back-loaded-again:' + pages);
  } else {
    tell('list');
    if (state) scrollTo(0, state.y);
  }
  new IntersectionObserver(async (seen) => {
    if (!seen.at(-1).isIntersecting || busy || pages >= 6) return;
    busy = true;
    const page = pages + 1;
    tell('ask' + page);
    await new Promise((done) => setTimeout(done, 700));
    await add(page);
    busy = false;
    keep();
    tell('got' + page);
    if (page === 6) document.getElementById('more').textContent = 'That is every walk.';
  }, { rootMargin: '0px 0px 300px 0px' }).observe(document.getElementById('more'));
};
render();
run();
`;

const answer = (res, type, body, status = 200) => {
  res.writeHead(status, { 'content-type': type, 'cache-control': status === 200 ? 'private, max-age=600' : 'no-store' });
  res.end(body);
};
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const f = (url.searchParams.get('f') || '').replace(/[^a-z-]/g, '');
  if (url.pathname === '/heard') {
    let body = '';
    req.on('data', (piece) => (body += piece));
    req.on('end', () => {
      console.log(`HEARD ${f} ${body}`);
      res.writeHead(204).end();
    });
    return;
  }
  console.log(`${req.method} ${req.url}`);
  const n = Number(url.pathname.split('/')[2]);
  if (url.pathname === '/list') answer(res, 'text/html; charset=utf-8', list(f));
  else if (url.pathname.startsWith('/entry/') && n >= 1) answer(res, 'text/html; charset=utf-8', entry(f, n));
  else if (url.pathname === '/api') answer(res, 'application/json', JSON.stringify(range(Number(url.searchParams.get('page')))));
  else if (url.pathname === '/style.css') answer(res, 'text/css', style);
  else if (url.pathname === '/page.js') answer(res, 'text/javascript', script);
  else answer(res, 'text/plain', 'nothing here', 404);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
serve try-b.test "${OUT}/site.mjs" || exit 3

declare -A HOST=([chromium]=try-a.test [firefox]=try-b.test)
declare -A JOBS ITEMS RECORD

# start <engine> <flow name> <steps after the goto, JSON>
start() {
    local engine="$1" name="$2" k="$1-$2" body
    body="$(jq -cn --arg e "${engine}" --arg url "http://${HOST[$1]}/list?f=${k}" --argjson steps "$3" \
        '{type:"flow", level:3, max_retries:0, timeout_ms:300000, persona:{engines:[$e]}, behavior:{dwell_ms:2000},
          include:["extract"], actions:([{action:"goto", url:$url}] + $steps)}')"
    echo "==> ${name} ${engine}"
    job "${body}"
    JOBS[${k}]="${JOB}"
    [ -n "${JOB}" ] || fail "${name} ${engine}: the flow was taken" "HTTP ${STATUS} ${BODY}"
}
# ended <engine> <flow name>: waits, keeps the items and the record read by the last extract step.
ended() {
    local k="$1-$2" id
    ITEMS[${k}]='{"items":[]}'
    RECORD[${k}]=''
    [ -n "${JOBS[${k}]}" ] || return 0
    job_end "${JOBS[${k}]}" 420
    call GET "/v1/jobs/${JOBS[${k}]}/items?limit=200"
    ITEMS[${k}]="${BODY}"
    id="$(value '[.items | sort_by(.seq)[] | select(.step.action == "extract" and .step.ok == true) | .request_id] | last // empty')"
    if [ -n "${id}" ]; then
        call GET "/v1/results/${id}"
        RECORD[${k}]="$(value '.dom_html // ""' | grep -o '<pre id="record">[^<]*</pre>' | sed 's/<[^>]*>//g')"
    fi
}
# gets <engine> <flow name>: every request its site got for that flow, in order.
gets() { served "${HOST[$1]}" | grep -E "^[A-Z]+ /[^ ]*[?&]f=$1-$2(&|\$)"; }
asked_for() { gets "$1" "$2" | grep -cxF "GET $3"; }
heard() { served "${HOST[$1]}" | sed -n "s/^HEARD $1-$2 //p" | tr '\n' ' '; }
said() { jq -c '[.items | sort_by(.seq)[] | select(.step.action != "final") | "\(.step.action) \(.step.ok) \(.step.error // "")"]' <<< "${ITEMS[$1-$2]}" 2> /dev/null; }
# told <engine> <flow name>: what there is to see where a check fails.
told() {
    echo "steps: $(said "$1" "$2")"
    echo "record (read by extract): ${RECORD[$1-$2]}"
    echo "heard by the server: $(heard "$1" "$2")"
    echo "server got: $(gets "$1" "$2" | tr '\n' ';')"
}
# word <engine> <flow name> <word>: how often the page's record holds it.
word() { tr ' ' '\n' <<< "${RECORD[$1-$2]}" | grep -cxF "$3"; }
# ran <engine> <flow name> <step number from 0>: that step and all before it were ok.
ran() { [ "$(jq --argjson n "$3" '[.items | sort_by(.seq)[:($n + 1)][] | select(.step.ok == true)] | length == ($n + 1)' <<< "${ITEMS[$1-$2]}" 2> /dev/null)" = true ]; }

came() {
    local k="$1-$2"
    if [ "$(jq '.items | sort_by(.seq) | .[0].step.ok' <<< "${ITEMS[${k}]}" 2> /dev/null)" != true ] ||
        [ "$(asked_for "$1" "$2" "/list?f=${k}")" -lt 1 ] || ! heard "$1" "$2" | grep -qw list; then
        fail "$2 $1: the list came and its script ran" "$(told "$1" "$2")"$'\n'"items: ${ITEMS[${k}]}"
        return 1
    fi
    pass "$2 $1: the list came and its script ran"
    equal "$2 $1: that engine did it" "$(jq -c '[.items[].result.attempts[]?.engine] | unique' <<< "${ITEMS[${k}]}")" "[\"$1\"]"
}

MAIN='[
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e40","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e60","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e80","timeout_ms":20000},
 {"action":"wait_for","ms":4000},
 {"action":"click","selector":"#a60"},
 {"action":"wait_for","url":"**/entry/60**","timeout_ms":20000},
 {"action":"extract","include":["extract"]},
 {"action":"back"},
 {"action":"wait_for","selector":"#e60","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e80","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e100","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","selector":"#e120","timeout_ms":20000},
 {"action":"scroll","depth":1,"timeout_ms":60000},
 {"action":"wait_for","ms":3000},
 {"action":"extract","include":["dom","extract"]}]'
ONE='[
 {"action":"scroll","depth":1,"timeout_ms":150000},
 {"action":"wait_for","ms":3000},
 {"action":"extract","include":["dom","extract"]}]'

for engine in chromium firefox; do start "${engine}" main "${MAIN}"; done
for engine in chromium firefox; do ended "${engine}" main; done

for engine in chromium firefox; do
    k="${engine}-main"
    came "${engine}" main || continue
    note "steps: $(said "${engine}" main)"
    note "record: ${RECORD[${k}]:-$(heard "${engine}" main)}"
    check "main ${engine}: all 22 steps are reported and ok" \
        '[.items[] | select(.step.action != "final")] | length == 22 and all(.[]; .step.ok == true)' "${ITEMS[${k}]}"
    [ "${HELD}" = true ] || told "${engine}" main | sed 's/^/     | /'

    if ran "${engine}" main 4; then
        all="$(heard "${engine}" main)"
        if grep -qw wheel <<< "${all}" && ! grep -qw untrusted-wheel <<< "${all}"; then
            pass "main ${engine}: the page heard the wheel, trusted"
        else
            fail "main ${engine}: the page heard the wheel, trusted" "expected: wheel, no untrusted-wheel"$'\n'"$(told "${engine}" main)"
        fi
    else
        skip "main ${engine}: the wheel: the flow ended before the 60th entry was there"
    fi

    if ran "${engine}" main 9; then
        equal "main ${engine}: the server was asked for entry 60 once and for no other" \
            "$(gets "${engine}" main | grep '^GET /entry/' | tr '\n' ';')" "GET /entry/60?f=${k};"
        equal "main ${engine}: the page heard one trusted click, on the 60th entry" \
            "$(heard "${engine}" main | tr ' ' '\n' | grep '^click:' | tr '\n' ' ')" "click:a60 "
    else
        skip "main ${engine}: the click: the flow ended before the entry's address came"
    fi
    if ran "${engine}" main 10; then
        check "main ${engine}: the capture after the click is entry 60" \
            "[.items | sort_by(.seq) | .[10].result | {t: .extract.title, u: .final_url}] | .[0].t == \"Entry 60: the library\" and .[0].u == \"http://${HOST[${engine}]}/entry/60?f=${k}\"" "${ITEMS[${k}]}"
    else
        skip "main ${engine}: the entry's capture: the flow ended before it"
    fi

    if ran "${engine}" main 21; then
        equal "main ${engine}: the last capture is the list" \
            "$(jq -r '.items | sort_by(.seq) | .[21].result.final_url' <<< "${ITEMS[${k}]}")" "http://${HOST[${engine}]}/list?f=${k}"
        links="$(jq -c '[.items | sort_by(.seq) | .[21].result.extract.links[]?.url | select(test("/entry/[0-9]+")) | capture("/entry/(?<n>[0-9]+)").n | tonumber]' <<< "${ITEMS[${k}]}")"
        equal "main ${engine}: the last capture links to entries 1 to 120, each once, in order" \
            "${links}" "$(jq -cn '[range(1; 121)]')"
        equal "main ${engine}: the page's record reads ask2 to ask6 once each, in order" \
            "$(tr ' ' '\n' <<< "${RECORD[${k}]}" | grep '^ask' | tr '\n' ' ')" "ask2 ask3 ask4 ask5 ask6 "
        for page in 2 3 4 5 6; do
            equal "main ${engine}: the server was asked for page ${page} once" "$(asked_for "${engine}" main "/api?f=${k}&page=${page}")" 1
        done
        equal "main ${engine}: the server was asked for the list once, back included" "$(asked_for "${engine}" main "/list?f=${k}")" 1
        note "main ${engine}: after back, from the cache: $(word "${engine}" main back-from-cache), loaded again: $(tr ' ' '\n' <<< "${RECORD[${k}]}" | grep '^back-loaded' | tr '\n' ' ')"
    else
        skip "main ${engine}: the whole list: the flow ended before its last capture"
    fi

    # Whatever the flow came to: nothing twice.
    twice="$(gets "${engine}" main | sort | uniq -cd)"
    if [ -z "${twice}" ]; then
        pass "main ${engine}: nothing was asked for twice"
    else
        fail "main ${engine}: nothing was asked for twice" "asked more than once:"$'\n'"${twice}"$'\n'"$(told "${engine}" main)"
    fi
done

for engine in chromium firefox; do start "${engine}" one "${ONE}"; done
for engine in chromium firefox; do ended "${engine}" one; done

for engine in chromium firefox; do
    k="${engine}-one"
    came "${engine}" one || continue
    check "one ${engine}: the one scroll and the steps after it are ok" \
        '[.items[] | select(.step.action != "final")] | length == 4 and all(.[]; .step.ok == true)' "${ITEMS[${k}]}"
    if [ "${HELD}" != true ]; then
        told "${engine}" one | sed 's/^/     | /'
        continue
    fi
    if [ "$(word "${engine}" one ask2)" = 1 ] && [ "$(word "${engine}" one got2)" = 1 ]; then
        pass "one ${engine}: a scroll to depth 1 reached the end and set off the next twenty"
    else
        fail "one ${engine}: a scroll to depth 1 reached the end and set off the next twenty" \
            "expected: ask2 and got2 in the record"$'\n'"$(told "${engine}" one)"
    fi
    note "one ${engine}: one scroll step took $(jq '.items | sort_by(.seq) | .[1].step.duration_ms' <<< "${ITEMS[${k}]}") ms and the list then held $(jq '[.items | sort_by(.seq) | .[3].result.extract.links[]?.url | select(test("/entry/"))] | length' <<< "${ITEMS[${k}]}") entries"
done
finish
