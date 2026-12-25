#!/usr/bin/env bash
# try: menus that open on hover, across a small gap, one with a second level: hover, click in the submenu, land on that page
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# A shop's header with two menus, as such menus are built:
#   Products: stays open 0.4 s after the pointer left (the usual closing delay),
#             6 px below its item, "Tools" has a second level 6 px to its right.
#   Services: display none/block on :hover alone, the 6 px gap bridged by a ::before.
# The page records what it heard in sessionStorage and shows it in #log, on the
# page clicked from and on the page arrived at. The server keeps what was asked.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const names = {
  products: 'Products', garden: 'Garden', tools: 'Tools', paint: 'Paint', saws: 'Saws',
  drills: 'Drills', chisels: 'Chisels', services: 'Services', delivery: 'Delivery',
  repairs: 'Repairs', hire: 'Hire',
};

const style = `
  body { margin: 0; font: 16px sans-serif; }
  nav ul { margin: 0; padding: 0; list-style: none; }
  nav > ul { display: flex; margin: 12px 0 0 20px; }
  nav li { position: relative; width: 200px; }
  nav a { display: block; box-sizing: border-box; width: 200px; height: 48px; line-height: 48px;
          padding: 0 16px; background: #eee; color: #111; text-decoration: none; }
  nav a:hover { background: #cde; }
  nav ul.sub { position: absolute; top: 54px; left: 0; }
  nav ul.fly { position: absolute; top: 0; left: 206px; }
  li.delayed > ul { visibility: hidden; transition: visibility 0s linear 0.4s; }
  li.delayed:hover > ul { visibility: visible; transition-delay: 0s; }
  li.plain > ul { display: none; }
  li.plain:hover > ul { display: block; }
  li.plain > ul::before { content: ""; position: absolute; left: 0; right: 0; top: -6px; height: 6px; }
  main { margin: 40px 20px; max-width: 640px; }
`;

const script = `
  const show = (all) => { document.getElementById('log').textContent = all.join(';'); };
  const heard = () => JSON.parse(sessionStorage.getItem('heard') || '[]');
  const say = (what) => { const all = heard(); all.push(what); sessionStorage.setItem('heard', JSON.stringify(all)); show(all); };
  const open = (list) => list.getClientRects().length > 0 && getComputedStyle(list).visibility === 'visible';
  show(heard());
  for (const item of document.querySelectorAll('nav li[data-name]')) {
    item.addEventListener('mouseenter', () => say('in:' + item.dataset.name));
    item.addEventListener('mouseleave', () => say('out:' + item.dataset.name));
  }
  document.addEventListener('click', (event) => {
    const link = event.target.closest('a');
    const list = link && link.closest('ul[id]');
    say('click:' + (link ? link.id : event.target.tagName) + ':trusted=' + event.isTrusted +
        ':open=' + (list ? (open(list) ? 'yes' : 'no') : '-'));
  }, true);
  setInterval(() => {
    document.body.dataset.open = [...document.querySelectorAll('nav ul[id]')].filter(open).map((list) => list.id).join(' ');
  }, 100);
`;

function render(run, heading, landed) {
  const link = (name, more = '') => `<a id="${name}" href="/go/${name}?run=${run}">${names[name]}${more}</a>`;
  const item = (name) => `<li data-name="${name}">${link(name)}</li>`;
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${heading} - Hardware</title>
<style>${style}</style></head><body>
<nav><ul>
  <li data-name="products" class="delayed">${link('products')}
    <ul class="sub" id="sub-products">
      ${item('garden')}
      <li data-name="tools" class="delayed">${link('tools', ' &rsaquo;')}
        <ul class="fly" id="fly-tools">${item('saws')}${item('drills')}${item('chisels')}</ul>
      </li>
      ${item('paint')}
    </ul>
  </li>
  <li data-name="services" class="plain">${link('services')}
    <ul class="sub" id="sub-services">${item('delivery')}${item('repairs')}${item('hire')}</ul>
  </li>
</ul></nav>
<main>
  <h1${landed ? ' id="landed"' : ''}>${heading}</h1>
  <p>We sell tools for the house and the garden, and we repair what we sell.
     The shop is open on weekdays, and orders placed before noon leave the same day.</p>
  <p>Pick a department from the menu at the top of the page.</p>
  <pre id="log"></pre>
</main>
<script>${landed ? '' : "sessionStorage.removeItem('heard');"}${script}</script>
</body></html>`;
}

http.createServer((req, res) => {
  console.log(`GET ${req.url} ref=${req.headers.referer || '-'}`);
  const url = new URL(req.url, 'http://try-a.test');
  const run = (url.searchParams.get('run') || 'none').replace(/[^a-z-]/g, '');
  const name = url.pathname.startsWith('/go/') ? url.pathname.slice(4) : '';
  let body = null;
  if (url.pathname === '/start') body = render(run, 'Welcome', false);
  else if (names[name]) body = render(run, names[name], true);
  res.writeHead(body ? 200 : 404, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(body || '<p>There is nothing here.</p>');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

ITEMS=''
# flow <engine> <run> <the steps after the goto, JSON members>: leaves ITEMS.
flow() {
    ITEMS=''
    job "{\"type\":\"flow\",\"level\":3,\"persona\":{\"engines\":[\"$1\"]},\"include\":[\"dom\"],\"actions\":[{\"action\":\"goto\",\"url\":\"http://try-a.test/start?run=$2\"},$3]}"
    [ -n "${JOB}" ] || return 1
    job_end "${JOB}" 300
    call GET "/v1/jobs/${JOB}/items?limit=50"
    ITEMS="${BODY}"
}
# The steps as told, one line each.
steps() { value '.items[] | "\(.step.action) ok=\(.step.ok) ms=\(.step.duration_ms) paced=\(.step.paced_ms) \(.step.error // .error // "")"' "${ITEMS}"; }
# dom_of <jq filter giving an item's result>: leaves DOM, its document. An item
# names it as an artifact and does not carry it.
DOM=''
dom_of() {
    local id
    DOM=''
    id="$(value "$1.artifacts.dom_html // empty" "${ITEMS}")"
    [ -n "${id}" ] || return 0
    call GET "/v1/artifacts/${id}"
    if [ "${STATUS}" = 200 ]; then DOM="${BODY}"; else note "artifact ${id}: HTTP ${STATUS} ${BODY}"; fi
}
# log_in: what that document shows in #log.
log_in() { grep -o '<pre id="log">[^<]*' <<< "${DOM}" | sed 's/^<pre id="log">//'; }
asked_go() { served try-a.test | grep "^GET /go/[a-z]*?run=$1 "; }

# good <engine> <run> <actions after goto> <count of steps with goto> <link> <heading> <heard before the click ...>
good() {
    local engine="$1" run="$2" actions="$3" count="$4" link="$5" heading="$6" before after clicks
    shift 6
    echo "==> ${run}: hover, then click '${heading}' in the submenu (${engine})"
    if ! flow "${engine}" "${run}" "${actions}"; then
        fail "${run}: the flow was accepted" "HTTP ${STATUS} ${BODY}"
        return
    fi
    if [ "$(value '.items | length' "${ITEMS}")" != "$((count + 1))" ]; then
        fail "${run}: an item for every step and one for the last page" "${ITEMS}"
        return
    fi
    steps | sed 's/^/     /'
    if [ "$(value '[.items[] | select(.step.action != "final") | .step.ok == true] | all' "${ITEMS}")" = true ]; then
        pass "${run}: every step is ok"
    else
        fail "${run}: every step is ok" "$(steps)"
    fi
    check "${run}: ${engine} did it" "[.items[].result.attempts[]?.engine] | unique == [\"${engine}\"]" "${ITEMS}"

    dom_of '.items[] | select(.step.action == "extract") | .result'
    before="$(log_in)"
    if [ -z "${before}" ]; then
        fail "${run}: the page's record before the click is there" "$(steps)"
    else
        local want missing=''
        for want in "$@"; do
            case ";${before};" in *";${want};"*) ;; *) missing="${missing} ${want}" ;; esac
        done
        case "${before}" in *click:*) missing="${missing} (and a click came before the click step)" ;; esac
        if [ -z "${missing}" ]; then pass "${run}: the page heard the pointer arrive, and no click yet"; else
            fail "${run}: the page heard the pointer arrive, and no click yet" "missing:${missing}"$'\n'"heard: ${before}"
        fi
    fi

    dom_of '.items[-1].result'
    after="$(log_in)"
    equal "${run}: the last page is the one the link leads to" \
        "$(value '.items[-1].result.final_url // empty' "${ITEMS}")" "http://try-a.test/go/${link}?run=${run}"
    if grep -q "<h1 id=\"landed\">${heading}</h1>" <<< "${DOM}"; then
        pass "${run}: and shows '${heading}'"
    else
        fail "${run}: and shows '${heading}'" "${DOM:-$(value '.items[-1]' "${ITEMS}")}"
    fi
    clicks="$(echo "${after}" | tr ';' '\n' | grep '^click:')"
    equal "${run}: the page heard one click, on that link, its menu open" "${clicks}" "click:${link}:trusted=true:open=yes"
    [ "${HELD}" = true ] || note "the page's record: ${after:-nothing}"
    equal "${run}: the site was asked for that page once, from the start page, and for no other" \
        "$(asked_go "${run}")" "GET /go/${link}?run=${run} ref=http://try-a.test/start?run=${run}"
}

for engine in chromium firefox; do
    # One level: :hover alone, the gap bridged; the flow waits with the menu open.
    good "${engine}" "${engine}-one" \
        '{"action":"hover","selector":"#services"},
         {"action":"wait_for","ms":1500},
         {"action":"assert","selector":"body[data-open~=\"sub-services\"]"},
         {"action":"extract","include":["dom"]},
         {"action":"click","selector":"#repairs"},
         {"action":"wait_for","selector":"#landed","timeout_ms":20000}' \
        7 repairs Repairs in:services

    # Two levels: across the gap to the first, across the next gap and a
    # neighbour's row (a slanted way) to the third entry of the second.
    good "${engine}" "${engine}-two" \
        '{"action":"hover","selector":"#products"},
         {"action":"hover","selector":"#tools"},
         {"action":"wait_for","ms":1500},
         {"action":"assert","selector":"body[data-open~=\"fly-tools\"]"},
         {"action":"extract","include":["dom"]},
         {"action":"click","selector":"#chisels"},
         {"action":"wait_for","selector":"#landed","timeout_ms":20000}' \
        8 chisels Chisels in:products in:tools
done

# Told, not judged: the documents do not say what a `click` on an entry of a
# closed menu does. Chisels is closed by `visibility`, Repairs by `display`.
for engine in chromium firefox; do
    echo "==> ${engine}-shut: click entries of menus nobody opened (observation only)"
    if flow "${engine}" "${engine}-shut" \
        '{"action":"click","selector":"#chisels","timeout_ms":15000},
         {"action":"click","selector":"#repairs","timeout_ms":15000},
         {"action":"extract","include":["dom"]}'; then
        steps | sed 's/^/     /'
        dom_of '.items[-1].result'
        note "the page's record: $(log_in)"
        note "the last page: $(value '.items[-1].result.final_url // empty' "${ITEMS}")"
        note "asked of the site beyond the start: $(asked_go "${engine}-shut" | tr '\n' ' ')"
    else
        note "the flow was not accepted: HTTP ${STATUS} ${BODY}"
    fi
done
finish
