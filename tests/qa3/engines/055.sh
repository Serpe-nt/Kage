#!/usr/bin/env bash
# try: two selects by hand, the second filled by the server or by the page, with groups, and selects that send their form or change the page, mid-flow and last
# limit: 25m
#
# Three small pages, each in both browsers:
#   travel  a country (in groups) whose cities the server sends, in groups too; country and city are chosen,
#           then both again (upwards in the first list), and the booking is sent.
#   shop    a currency that sends its form by POST, a sort order that sends its form by GET and a category
#           that goes to another address, each as it changes: first the currency already chosen, then all three
#           in a row, then a button on the last page.
#   plan    a plan whose choice takes its own select out of the page and puts a second one (in groups) there.
#   last-*  the same currency, category and plan choices as the last step of a flow, two with a slow server.
# Every page tells its server each input, change, submit and click it hears, in order (also kept in #record),
# and the server notes what it was asked.
# Expected: every step `ok`; the page heard one input and one change per choice, with the asked value and no
# other; the server got each form and address once, with the asked values; the flow's last page shows what
# the last choice did to it, where the page did it itself.
set -uo pipefail
source "${QA3}/lib.sh"

cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';

const option = ([value, text], chosen) =>
  `<option value="${value}"${value === chosen ? ' selected' : ''}>${text}</option>`;
const options = (list, chosen) => list.map((entry) => option(entry, chosen)).join('');
const group = (label, list) => `<optgroup label="${label}">${options(list)}</optgroup>`;

const CITIES = {
  at: [['Large towns', [['at-vie', 'Vienna'], ['at-gra', 'Graz']]], ['Small towns', [['at-bad', 'Baden'], ['at-mel', 'Melk']]]],
  de: [['Large towns', [['de-ber', 'Berlin'], ['de-ham', 'Hamburg'], ['de-muc', 'Munich']]],
    ['Small towns', [['de-ulm', 'Ulm'], ['de-jen', 'Jena']]]],
};

const STYLE = 'body { font-family: sans-serif; max-width: 34rem; margin: 2rem auto } label { display: block } '
  + 'select { width: 18rem; padding: .3rem; font-size: 16px } button { padding: .5rem 1.5rem } #record { font-size: 11px }';

const SCRIPT = `
const run = document.body.dataset.run;
const record = document.getElementById('record');
const kept = () => JSON.parse(sessionStorage.getItem('record') || '[]');
function draw(list) {
  record.replaceChildren(...list.map((what) => Object.assign(document.createElement('li'), { textContent: JSON.stringify(what) })));
}
function heard(...what) {
  const list = kept();
  list.push(what);
  sessionStorage.setItem('record', JSON.stringify(list));
  draw(list);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify({ n: list.length, what }));
}
for (const type of ['input', 'change']) {
  addEventListener(type, (event) => {
    if (event.target.localName === 'select') heard(type, event.target.id, event.target.value);
  }, true);
}
addEventListener('submit', (event) => heard('submit', event.target.id), true);
addEventListener('click', (event) => {
  if (event.target.localName === 'button') heard('click', event.target.id);
}, true);
heard('loaded', location.pathname);
`;

const TRAVEL = `
const country = document.getElementById('country');
const city = document.getElementById('city');
country.addEventListener('change', async () => {
  const asked = country.value;
  city.disabled = true;
  delete city.dataset.for;
  city.replaceChildren(new Option('Loading', ''));
  const groups = await (await fetch('/cities?run=' + run + '&c=' + encodeURIComponent(asked))).json();
  if (country.value !== asked) return;
  city.replaceChildren(new Option('Choose a city', ''), ...groups.map(([label, list]) => {
    const set = document.createElement('optgroup');
    set.label = label;
    set.append(...list.map(([value, text]) => new Option(text, value)));
    return set;
  }));
  city.dataset.for = asked;
  city.disabled = false;
});
document.body.dataset.ready = 'yes';
`;

const SHOP = `
document.getElementById('cat').addEventListener('change', (event) => {
  if (!event.target.value) return;
  const to = new URLSearchParams(location.search);
  to.set('cat', event.target.value);
  to.set('moved', '1');
  location.assign('/shop?' + to);
});
document.getElementById('first').addEventListener('click', () => { document.body.dataset.added = 'yes'; });
document.body.dataset.ready = 'yes';
`;

const PLAN = `
document.getElementById('plan').addEventListener('change', (event) => {
  const plan = event.target.value;
  if (!plan) return;
  document.getElementById('choice').innerHTML =
    '<input type="hidden" name="plan" value="' + plan + '"><p id="chosen">Your plan: ' + plan + '</p>'
    + '<p><label for="term">Term</label><select id="term" name="term"><option value="">Choose a term</option>'
    + '<optgroup label="Monthly"><option value="m1">1 month</option><option value="m3">3 months</option></optgroup>'
    + '<optgroup label="Yearly"><option value="y1">1 year</option><option value="y2">2 years</option></optgroup></select></p>';
  document.body.dataset.plan = plan;
});
`;

const page = (title, body, data = '', scripts = []) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title><link rel="stylesheet" href="/style.css"></head><body ${data}>${body}<ol id="record"></ol>
${scripts.map((src) => `<script src="${src}"></script>`).join('')}</body></html>`;

const hidden = (name, value) => `<input type="hidden" name="${name}" value="${value}">`;

const travel = (run) => page('Book a visit', `<h1>Book a visit</h1><p>Choose where we should meet.</p>
<form id="booking" method="post" action="/book">${hidden('run', run)}
<p><label for="country">Country</label><select id="country" name="country"><option value="">Choose a country</option>
${group('In the Alps', [['at', 'Austria'], ['ch', 'Switzerland']])}
${group('North of them', [['be', 'Belgium'], ['de', 'Germany'], ['no', 'Norway']])}</select></p>
<p><label for="city">City</label><select id="city" name="city" disabled><option value="">Choose a country first</option></select></p>
<p><button id="send" type="submit">Book</button></p></form>`, `data-run="${run}"`, ['/page.js', '/travel.js']);

const shop = (run, query) => {
  const currency = query.get('currency') ?? 'eur';
  const sort = query.get('sort') ?? 'pop';
  const cat = query.get('cat') ?? '';
  const slow = query.get('slow') ? hidden('slow', '1') : '';
  return page('Lantern shop', `<h1>Lantern shop</h1><p>Prices are shown in your currency.</p>
<form id="money" method="post" action="/currency">${hidden('run', run)}${slow}
<p><label for="currency">Currency</label><select id="currency" name="currency" onchange="this.form.requestSubmit()">
${options([['eur', 'Euro'], ['gbp', 'Pound'], ['chf', 'Franc'], ['usd', 'Dollar']], currency)}</select></p></form>
<form id="order" method="get" action="/shop">${hidden('run', run)}${hidden('currency', currency)}${hidden('moved', '1')}${slow}
<p><label for="sort">Sort by</label><select id="sort" name="sort" onchange="this.form.submit()">
${options([['pop', 'Popular'], ['new', 'Newest'], ['price-asc', 'Price, low to high'], ['price-desc', 'Price, high to low']], sort)}</select></p></form>
<p><label for="cat">Go to a category</label><select id="cat">
${options([['', 'All goods'], ['lamps', 'Lamps'], ['rugs', 'Rugs'], ['chairs', 'Chairs']], cat)}</select></p>
<p><button id="first" type="button">Add the first to the basket</button></p>`,
  `data-run="${run}" data-currency="${currency}" data-sort="${sort}" data-cat="${cat}"`, ['/page.js', '/shop.js']);
};

const plan = (run) => page('Subscribe', `<h1>Subscribe</h1><p>A plan first, then how long.</p>
<form id="subscription" method="post" action="/book2">${hidden('run', run)}
<div id="choice"><p><label for="plan">Plan</label><select id="plan" name="plan">
${options([['', 'Choose a plan'], ['solo', 'Solo'], ['family', 'Family'], ['team', 'Team']])}</select></p></div>
<p><button id="send" type="submit">Subscribe</button></p></form>`, `data-run="${run}"`, ['/page.js', '/plan.js']);

const thanks = page('Thank you', '<h1>Thank you</h1><p id="thanks">We have it, and will write soon.</p>');

const log = [];
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const send = (status, type, text = '', headers = {}) => {
        res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store', ...headers });
        res.end(text);
      };
      const later = (ms, act) => setTimeout(act, ms);
      const html = 'text/html; charset=utf-8';
      const body = Buffer.concat(chunks).toString('utf8');
      const form = new URLSearchParams(body);
      const run = url.searchParams.get('run') ?? form.get('run') ?? '';
      if (url.pathname === '/record') return send(200, 'application/json', JSON.stringify(log.filter((e) => e.run === run)));
      if (url.pathname === '/heard') {
        log.push({ run, t: 'heard', ...JSON.parse(body) });
        return send(204, 'text/plain');
      }
      if (url.pathname === '/travel') return send(200, html, travel(run));
      if (url.pathname === '/cities') {
        const c = url.searchParams.get('c');
        log.push({ run, t: 'cities', c });
        return later(1500, () => send(200, 'application/json', JSON.stringify(CITIES[c] ?? [])));
      }
      if (url.pathname === '/shop') {
        const q = url.searchParams;
        log.push({ run, t: 'shop', shown: [q.get('currency') ?? 'eur', q.get('sort') ?? 'pop', q.get('cat') ?? ''] });
        const wait = q.get('cat') && q.get('slow') ? 4000 : q.get('moved') ? 1200 : 0;
        return later(wait, () => send(200, html, shop(run, q)));
      }
      if (url.pathname === '/currency' && req.method === 'POST') {
        const currency = form.get('currency');
        log.push({ run, t: 'currency', currency });
        const to = new URLSearchParams({ run, currency, moved: '1' });
        return later(form.get('slow') ? 4000 : 1200, () => send(303, 'text/plain', '', { location: `/shop?${to}` }));
      }
      if (url.pathname === '/plan') return send(200, html, plan(run));
      if ((url.pathname === '/book' || url.pathname === '/book2') && req.method === 'POST') {
        form.delete('run');
        log.push({ run, t: 'book', form: [...form] });
        return send(200, html, thanks);
      }
      if (url.pathname === '/page.js') return send(200, 'text/javascript', SCRIPT);
      if (url.pathname === '/travel.js') return send(200, 'text/javascript', TRAVEL);
      if (url.pathname === '/shop.js') return send(200, 'text/javascript', SHOP);
      if (url.pathname === '/plan.js') return send(200, 'text/javascript', PLAN);
      if (url.pathname === '/style.css') return send(200, 'text/css', STYLE);
      return send(url.pathname === '/favicon.ico' ? 204 : 404, 'text/plain');
    });
  })
  .listen(80, () => console.log('listening'));
EOF

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3
BASE=http://try-a.test

# The page each case starts on.
declare -A START=([travel]=/travel [shop]=/shop [plan]=/plan [last-post]=/shop [last-slow]=/shop
    [last-jump]=/shop [last-plan]=/plan)
declare -A MORE=([last-slow]='&slow=1' [last-jump]='&slow=1')

# The steps after the `goto`.
steps_of() { # <case>
    case "$1" in
    travel) cat << 'J' ;;
[{"action":"select","selector":"#country","value":"de"},
 {"action":"wait_for","selector":"#city[data-for='de'] option[value='de-jen']","timeout_ms":20000},
 {"action":"select","selector":"#city","value":"de-ulm"},
 {"action":"select","selector":"#country","value":"at"},
 {"action":"wait_for","selector":"#city[data-for='at'] option[value='at-mel']","timeout_ms":20000},
 {"action":"select","selector":"#city","value":"at-bad"},
 {"action":"click","selector":"#send"},
 {"action":"wait_for","selector":"#thanks","timeout_ms":20000}]
J
    shop) cat << 'J' ;;
[{"action":"select","selector":"#currency","value":"eur"},
 {"action":"select","selector":"#currency","value":"chf"},
 {"action":"wait_for","selector":"body[data-currency='chf'][data-ready]","timeout_ms":20000},
 {"action":"select","selector":"#sort","value":"price-desc"},
 {"action":"wait_for","selector":"body[data-sort='price-desc'][data-ready]","timeout_ms":20000},
 {"action":"select","selector":"#cat","value":"rugs"},
 {"action":"wait_for","selector":"body[data-cat='rugs'][data-ready]","timeout_ms":20000},
 {"action":"click","selector":"#first"},
 {"action":"wait_for","selector":"body[data-added]","timeout_ms":10000}]
J
    plan) cat << 'J' ;;
[{"action":"select","selector":"#plan","value":"family"},
 {"action":"wait_for","selector":"#term","timeout_ms":20000},
 {"action":"select","selector":"#term","value":"y1"},
 {"action":"click","selector":"#send"},
 {"action":"wait_for","selector":"#thanks","timeout_ms":20000}]
J
    last-post | last-slow) echo '[{"action":"select","selector":"#currency","value":"chf"}]' ;;
    last-jump) echo '[{"action":"select","selector":"#cat","value":"rugs"}]' ;;
    last-plan) echo '[{"action":"select","selector":"#plan","value":"family"}]' ;;
    esac
}

# What the page is to hear changed (and, the same, put in), in order: [id, value].
declare -A CHANGES=(
    [travel]='[["country","de"],["city","de-ulm"],["country","at"],["city","at-bad"]]'
    [shop]='[["currency","chf"],["sort","price-desc"],["cat","rugs"]]'
    [plan]='[["plan","family"],["term","y1"]]'
    [last-post]='[["currency","chf"]]'
    [last-slow]='[["currency","chf"]]'
    [last-jump]='[["cat","rugs"]]'
    [last-plan]='[["plan","family"]]'
)
# What the server is to have been asked, but for the beacons, in order.
declare -A ASKED=(
    [travel]='[{"t":"cities","c":"de"},{"t":"cities","c":"at"},{"t":"book","form":[["country","at"],["city","at-bad"]]}]'
    [shop]='[{"t":"shop","shown":["eur","pop",""]},{"t":"currency","currency":"chf"},{"t":"shop","shown":["chf","pop",""]},{"t":"shop","shown":["chf","price-desc",""]},{"t":"shop","shown":["chf","price-desc","rugs"]}]'
    [plan]='[{"t":"book","form":[["plan","family"],["term","y1"]]}]'
    [last-post]='[{"t":"shop","shown":["eur","pop",""]},{"t":"currency","currency":"chf"},{"t":"shop","shown":["chf","pop",""]}]'
    [last-slow]='[{"t":"shop","shown":["eur","pop",""]},{"t":"currency","currency":"chf"},{"t":"shop","shown":["chf","pop",""]}]'
    [last-jump]='[{"t":"shop","shown":["eur","pop",""]},{"t":"shop","shown":["eur","pop","rugs"]}]'
    [last-plan]='[]'
)

flow_of() { # <case> <engine>
    jq -nc --arg url "${BASE}${START[$1]}?run=$2-$1${MORE[$1]:-}" --arg e "$2" --argjson rest "$(steps_of "$1")" '
    {type: "flow", level: 3, persona: {engines: [$e]}, timeout_ms: 180000, include: ["dom"],
     behavior: {dwell_ms: 2500}, actions: ([{action: "goto", url: $url}] + $rest)}'
}

record_of() { get "${BASE}/record?run=$1"; }
asked_of() { jq -c '[.[] | select(.t != "heard") | del(.run)]' <<< "$1" 2> /dev/null; }

# judge <case> <engine> <job id>
judge() {
    local c="$1" e="$2" id="$3" who="$2 $1" run="$2-$1"
    local before="${_failed}" items log heard changes inputs asked count want end result dom
    job_end "${id}" 420
    call GET "/v1/jobs/${id}/items?limit=20"
    items="${BODY}"
    printf '%s\n' "${items}" > "${OUT}/${run}-items.json"

    # A form the last step sent may reach the server after the flow ended: wait for as many
    # requests as expected, then compare.
    want="$(jq 'length' <<< "${ASKED[$c]}")"
    end=$((SECONDS + 20))
    while :; do
        log="$(record_of "${run}")"
        asked="$(asked_of "${log}")"
        count="$(jq 'length' <<< "${asked}" 2> /dev/null)"
        if [ "${count:-0}" -ge "${want}" ] || [ "${SECONDS}" -ge "${end}" ]; then break; fi
        sleep 1
    done
    printf '%s\n' "${log}" > "${OUT}/${run}-record.json"
    heard="$(jq -c '[.[] | select(.t == "heard")] | sort_by(.n) | map(.what)' <<< "${log}" 2> /dev/null)"

    # First: the page came, its script ran, and the flow reached its first select.
    if [ "$(jq 'any(.[]; .[0] == "loaded")' <<< "${heard}" 2> /dev/null)" != true ] ||
        [ "$(value '.items[0].step.ok == true and .items[1].step.action == "select" and (.items[1].step.ok | type) == "boolean"' "${items}")" != true ]; then
        fail "${who}: the page came and the first select step ran" \
            "steps: $(jq -c '[.items[] | [.seq, .step.action, .step.ok, .step.error, .error]]' <<< "${items}" 2> /dev/null)"$'\n'"server: ${log}"$'\n'"HTTP ${STATUS} ${items}"
        return
    fi
    pass "${who}: the page came and the first select step ran"
    check "${who}: one attempt, by that browser" "[.items[-1].result.attempts[].engine] == [\"${e}\"]" "${items}"

    check "${who}: every step is ok" \
        "[.items[] | select(.step.action != \"final\") | .step.ok] | length == $(($(steps_of "${c}" | jq 'length') + 1)) and all(. == true)" "${items}"
    check "${who}: the flow's last page is there" '.items[-1].step.action == "final" and .items[-1].result.outcome == "ok"' "${items}"

    changes="$(jq -c 'map(select(.[0] == "change") | .[1:])' <<< "${heard}" 2> /dev/null)"
    inputs="$(jq -c 'map(select(.[0] == "input") | .[1:])' <<< "${heard}" 2> /dev/null)"
    equal "${who}: the page heard one change per choice, with the asked value and no other" "${changes}" "${CHANGES[$c]}"
    equal "${who}: the page heard one input per choice, with the asked value and no other" "${inputs}" "${CHANGES[$c]}"
    equal "${who}: the server was asked what the choices ask for, each once" "${asked}" "${ASKED[$c]}"

    case "${c}" in
    shop)
        equal "${who}: the button on the last page heard one click" \
            "$(jq -c 'map(select(.[0] == "click") | .[1])' <<< "${heard}" 2> /dev/null)" '["first"]'
        check "${who}: the flow ended on the category's page" '.items[-1].result.final_url | test("cat=rugs")' "${items}"
        ;;
    last-plan)
        result="$(value '.items[-1].request_id // empty' "${items}")"
        if [ -z "${result}" ]; then
            fail "${who}: the last page has a stored result" "${items}"
        else
            call GET "/v1/results/${result}"
            dom="$(value '.dom_html // empty')"
            if [[ "${dom}" != *'Subscribe'* ]]; then
                fail "${who}: the last page's document is the plan page" "HTTP ${STATUS} ${BODY}"
            elif [[ "${dom}" == *'id="term"'* && "${dom}" != *'id="plan"'* ]]; then
                pass "${who}: the last page shows the second select in place of the first"
            else
                fail "${who}: the last page shows the second select in place of the first" "${dom}"
            fi
        fi
        ;;
    last-*)
        note "${who}: the flow's last page is $(value '.items[-1].result.final_url' "${items}") (the page before is allowed)"
        ;;
    esac

    if [ "${_failed}" -gt "${before}" ]; then
        echo "     -- ${who}: steps [seq, action, ok, error, ms]"
        jq -c '.items[] | [.seq, .step.action, .step.ok, .step.error, .step.duration_ms]' <<< "${items}" 2> /dev/null
        echo "     -- ${who}: what the page heard"
        jq -c '.[]' <<< "${heard}" 2> /dev/null | head -n 60
        echo "     -- ${who}: what the server was asked"
        echo "     ${asked}"
    fi
}

# One case after the other, each in both browsers side by side.
for c in travel shop plan last-post last-slow last-jump last-plan; do
    echo "==> ${c}"
    declare -A jobs=()
    for e in chromium firefox; do
        job "$(flow_of "${c}" "${e}")"
        if [ "${STATUS}" = 201 ] && [ -n "${JOB}" ]; then jobs[${e}]="${JOB}"; else
            fail "${e} ${c}: the flow is taken" "HTTP ${STATUS} ${BODY}"
        fi
    done
    for e in chromium firefox; do
        if [ -n "${jobs[${e}]:-}" ]; then judge "${c}" "${e}" "${jobs[${e}]}"; fi
    done
    unset jobs
done
finish
