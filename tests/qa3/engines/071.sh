#!/usr/bin/env bash
# try: clicks over three redirects, a 303 after a POST, a page that moves itself on and one that reloads: final_url, chain, back
# limit: 20m
#
# A small shop on try-a.test (Chrome) and try-b.test (Firefox), with a third
# host, try-c.test, in the middle of one redirect chain. Each flow comes to a
# page, captures it, goes back and captures again. The pages keep what they
# heard in sessionStorage and write it into #heard; the servers print what
# they were asked. The last two pages are also fetched by themselves.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const HOP = 'try-c.test';
const style = 'body { font: 16px/1.5 sans-serif; margin: 24px; } input, button { font: inherit; padding: 6px 12px; } a { font-size: 20px; }';
const script = `
const name = document.body.dataset.page;
const k = new URLSearchParams(location.search).get('k');
const read = () => JSON.parse(sessionStorage.getItem('heard') || '[]');
const hear = (what) => {
  const all = read();
  all.push(what);
  sessionStorage.setItem('heard', JSON.stringify(all));
  document.getElementById('heard').textContent = all.join(' ');
};
document.addEventListener('click', (event) => hear('click:' + event.target.id + ':' + event.isTrusted), true);
addEventListener('pageshow', () => {
  const again = read().includes('show:' + name);
  hear('show:' + name);
  if (again) document.body.dataset.again = '1';
});
if (name === 'jump') addEventListener('load', () => setTimeout(() => location.replace('/arrived?k=' + k), 1500));
if (name === 'first') addEventListener('load', () => setTimeout(() => location.reload(), 1500));
`;
const page = (name, title, more = '') => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<title>${title}</title><link rel="stylesheet" href="/style.css"></head>
<body data-page="${name}">
<h1>${title}</h1>
<p>Our lamps are made by hand in a small workshop and sent out twice a week.</p>
${more}
<pre id="heard"></pre>
<script src="/page.js"></script>
</body></html>`;

http.createServer((req, res) => {
  const host = String(req.headers.host || '').split(':')[0];
  const url = new URL(req.url, 'http://try-a.test');
  const k = (url.searchParams.get('k') || '').replace(/[^a-z0-9-]/g, '');
  const cookie = req.headers.cookie || '';
  const send = (status, headers, body = '') => {
    res.writeHead(status, headers);
    res.end(body);
  };
  const show = (name, title, more, headers = {}) =>
    send(200, { 'content-type': 'text/html; charset=utf-8', 'x-page': name, ...headers }, page(name, title, more));
  const fresh = { 'cache-control': 'no-store' };
  let body = '';
  req.on('data', (piece) => (body += piece));
  req.on('end', () => {
    const path = url.pathname;
    if (path === '/style.css') return send(200, { 'content-type': 'text/css' }, style);
    if (path === '/page.js') return send(200, { 'content-type': 'text/javascript' }, script);
    if (path === '/favicon.ico') return send(404, { 'content-type': 'text/plain' }, 'none');
    console.log(JSON.stringify({ host, method: req.method, path, k, cookie, body }));
    if (path === '/start') {
      const to = (url.searchParams.get('to') || '').replace(/[^a-z0-9]/g, '');
      return show('start', 'The lamp shop', `<p><a id="go" href="/${to}?k=${k}">See the lamp of the week</a></p>`);
    }
    if (path === '/r1') return send(302, { location: `/r2?k=${k}`, 'set-cookie': `c1-${k}=one; Path=/` });
    if (path === '/r2') {
      return send(302, { location: `http://${HOP}:8080/r3?k=${k}&back=${host}`, 'set-cookie': `c2-${k}=two; Path=/` });
    }
    if (path === '/r3') {
      const back = url.searchParams.get('back') === 'try-b.test' ? 'try-b.test' : 'try-a.test';
      return send(307, { location: `http://${back}:8080/land?k=${k}`, 'set-cookie': `h-${k}=hop; Path=/` });
    }
    if (path === '/land') return show('land', 'The lamp of the week', '', fresh);
    if (path === '/form') {
      return show('form', 'Order a lamp', `<form method="post" action="/submit?k=${k}">
<p><label for="item">Which lamp</label> <input id="item" name="item" autocomplete="off"></p>
<p><button id="send">Send the order</button></p></form>`);
    }
    if (path === '/submit' && req.method === 'POST') {
      return send(303, { location: `/done?k=${k}`, 'set-cookie': `order-${k}=1; Path=/` });
    }
    if (path === '/done') return show('done', 'Your order is in', '', fresh);
    if (path === '/jump') return show('jump', 'One moment', '<p>We take you to the shelf.</p>', fresh);
    if (path === '/arrived') return show('arrived', 'The shelf', '', fresh);
    if (path === '/again') {
      if (cookie.includes(`seen-${k}=1`)) {
        return show('second', 'The lamp list', '<p>Here is the list.</p>', { ...fresh, 'x-visit': '2' });
      }
      return show('first', 'The lamp list', '<p>We set the list up for you.</p>',
        { ...fresh, 'x-visit': '1', 'set-cookie': `seen-${k}=1; Path=/` });
    }
    return send(404, { 'content-type': 'text/plain' }, 'nothing here');
  });
}).listen(8080, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
serve try-b.test "${OUT}/site.mjs" || exit 3
serve try-c.test "${OUT}/site.mjs" || exit 3

# record <k>: what the three servers were asked with that key, in each one's order.
record() {
    { served try-a.test; served try-b.test; served try-c.test; } | grep '^{' | jq -sc --arg k "$1" '[.[] | select(.k == $k)]'
}
# shown <result json>: the parts of a result the checks compare.
shown() {
    jq -c '{outcome, status, final_url, redirects,
        page: ([.headers[]? | select((.name | ascii_downcase) == "x-page") | .value] | first)}' <<< "$1" 2> /dev/null
}
# wanted <final_url> <redirects json> <page>
wanted() { echo "{\"outcome\":\"ok\",\"status\":200,\"final_url\":\"$1\",\"redirects\":$2,\"page\":\"$3\"}"; }
# part <name> <text>: kept for the end of a case in which a check failed.
part() { ABOUT+="$1: ${2:0:4000}"$'\n'; }
# heard <result json>: the page's own record, from the document of the result.
heard() { jq -r '.dom_html // ""' <<< "$1" 2> /dev/null | sed -n 's/.*<pre id="heard">\([^<]*\)<\/pre>.*/\1/p'; }

# flow <redirects|post|script|reload> <chromium|firefox> <site>
flow() {
    local way="$1" engine="$2" base="http://$3:8080" k="$1-$2" hop="http://try-c.test:8080"
    local start="" landed="" chain="" page="" record_wanted="" to="" acting=""
    echo "==> ${k}"
    case "${way}" in
    redirects)
        to=r1 page=land landed="${base}/land?k=${k}"
        chain="[\"${base}/r1?k=${k}\",\"${base}/r2?k=${k}\",\"${hop}/r3?k=${k}&back=$3\"]"
        record_wanted="show:start click:go:true show:land show:start"
        ;;
    post)
        page=done landed="${base}/done?k=${k}" chain="[\"${base}/submit?k=${k}\"]"
        record_wanted="show:form click:send:true show:done show:form"
        ;;
    script)
        to=jump page=arrived landed="${base}/arrived?k=${k}"
        record_wanted="show:start click:go:true show:jump show:arrived show:start"
        ;;
    reload)
        to=again page=second landed="${base}/again?k=${k}"
        record_wanted="show:start click:go:true show:first show:second show:start"
        ;;
    esac
    if [ "${way}" = post ]; then
        start="${base}/form?k=${k}"
        acting='{"action":"type","selector":"#item","text":"lantern"},{"action":"click","selector":"#send"}'
    else
        start="${base}/start?k=${k}&to=${to}"
        acting='{"action":"click","selector":"#go"}'
    fi
    local first=start
    if [ "${way}" = post ]; then first=form; fi

    job "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"timeout_ms\":200000,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":500},\"actions\":[
        {\"action\":\"goto\",\"url\":\"${start}\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-page=${first}]\"},
        ${acting},
        {\"action\":\"wait_for\",\"selector\":\"body[data-page=${page}]\",\"timeout_ms\":20000},
        {\"action\":\"extract\"},
        {\"action\":\"back\"},
        {\"action\":\"wait_for\",\"selector\":\"body[data-again]\",\"timeout_ms\":20000},
        {\"action\":\"extract\"}]}"
    if [ -z "${JOB}" ]; then fail "${k}: the flow was accepted" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 240
    part job "${BODY}"
    call GET "/v1/jobs/${JOB}/items"
    local items="${BODY}" got steps
    got="$(record "${k}")"
    part "the servers' record" "${got}"
    part items "${items}"
    steps="$(jq -c '[.items[] | select(.step.action != "final") | {action: .step.action, ok: .step.ok, error: (.error // .step.error)}]' <<< "${items}" 2> /dev/null)"
    local engines
    engines="$(jq -r '[.items[-1].result.attempts[]?.engine] | unique | join(",")' <<< "${items}" 2> /dev/null)"
    if [ "${engines}" != "${engine}" ]; then
        fail "${k}: ${engine} did it" "expected: ${engine}"$'\n'"got: ${engines}"$'\n'"steps: ${steps}"
        return
    fi
    pass "${k}: ${engine} did it"
    local all_ok
    all_ok="$(jq 'length > 0 and all(.[]; .ok == true)' <<< "${steps}" 2> /dev/null)"
    if [ "${all_ok}" != true ]; then
        fail "${k}: every step said ok" "expected: all steps ok"$'\n'"got: ${steps}"
        return
    fi
    pass "${k}: every step said ok"

    local one two after back final
    one="$(jq -r '[.items[] | select(.step.action == "extract") | .request_id][0] // empty' <<< "${items}")"
    two="$(jq -r '[.items[] | select(.step.action == "extract") | .request_id][1] // empty' <<< "${items}")"
    if [ -z "${one}" ] || [ -z "${two}" ]; then fail "${k}: both captures name a result" "${items}"; return; fi
    call GET "/v1/results/${one}"
    after="${BODY}"
    call GET "/v1/results/${two}"
    back="${BODY}"
    final="$(jq -c '.items[-1].result' <<< "${items}")"

    part "the capture after the way there" "${after}"
    part "the capture after back" "${back}"
    part "the pages' record" "$(heard "${back}")"

    # The page that was come to.
    if [ -n "${chain}" ]; then
        equal "${k}: the capture after the way there has its address, the chain, its status and headers" \
            "$(shown "${after}")" "$(wanted "${landed}" "${chain}" "${page}")"
    else
        # No server redirected here: whether the page that moved on is listed
        # is not said, so it may be, and nothing else.
        note "redirects said: $(jq -c '.redirects' <<< "${after}")"
        equal "${k}: the capture after the way there has its address, status and headers" \
            "$(shown "${after}" | jq -c 'del(.redirects)')" \
            "{\"outcome\":\"ok\",\"status\":200,\"final_url\":\"${landed}\",\"page\":\"${page}\"}"
        check "${k}: its redirects name at most the page that moved on" \
            "(.redirects | type) == \"array\" and all(.redirects[]; . == \"${base}/${to}?k=${k}\")" "${after}"
    fi
    check "${k}: that capture's document is that page's" "(.dom_html // \"\") | contains(\"data-page=\\\"${page}\\\"\")" "${after}"
    # The page that came back.
    equal "${k}: the capture after back is the first page's, with no redirects" \
        "$(shown "${back}")" "$(wanted "${start}" "[]" "${first}")"
    equal "${k}: the flow's last item is that page too" \
        "$(shown "${final}")" "$(wanted "${start}" "[]" "${first}")"
    # What the page heard, in order (the click into the field is the hand's own way).
    equal "${k}: the pages heard one click that was trusted and were shown in this order" \
        "$(heard "${back}" | sed 's/ click:item:true//g')" "${record_wanted}"

    # What the servers got.
    note "server got: $(jq -c '[.[] | "\(.host) \(.method) \(.path)"]' <<< "${got}")"
    case "${way}" in
    redirects)
        check "${k}: each hop and the landing were asked once" \
            '. as $all | ["/r1", "/r2", "/r3", "/land"] | all(. as $p | ([$all[] | select(.path == $p)] | length) == 1)' "${got}"
        check "${k}: the cookie set on the first hop went to the second" \
            "[.[] | select(.path == \"/r2\")][0].cookie | contains(\"c1-${k}=one\")" "${got}"
        check "${k}: the other host got none of this site's cookies" \
            "[.[] | select(.path == \"/r3\")][0].cookie | (contains(\"c1-\") or contains(\"c2-\")) | not" "${got}"
        check "${k}: the landing got both cookies of the chain and not the other host's" \
            "[.[] | select(.path == \"/land\")][0].cookie | contains(\"c1-${k}=one\") and contains(\"c2-${k}=two\") and (contains(\"h-${k}\") | not)" "${got}"
        ;;
    post)
        check "${k}: the form was posted once, with the typed text, and back did not post it again" \
            '[.[] | select(.method == "POST") | {path, body}] == [{"path": "/submit", "body": "item=lantern"}]' "${got}"
        check "${k}: the page after the 303 was asked once, with its cookie" \
            "[.[] | select(.path == \"/done\")] | length == 1 and .[0].method == \"GET\" and (.[0].cookie | contains(\"order-${k}=1\"))" "${got}"
        ;;
    script)
        check "${k}: the page that moves itself on and the next were asked once" \
            '([.[] | select(.path == "/jump")] | length) == 1 and ([.[] | select(.path == "/arrived")] | length) == 1' "${got}"
        ;;
    reload)
        check "${k}: the page was asked twice, the second time with its cookie" \
            "[.[] | select(.path == \"/again\") | .cookie | contains(\"seen-${k}=1\")] == [false, true]" "${got}"
        check "${k}: the capture has the second answer's headers" \
            '[.headers[]? | select((.name | ascii_downcase) == "x-visit") | .value] == ["2"]' "${after}"
        ;;
    esac
}

# alone <script|reload> <chromium|firefox> <site>: the page fetched by itself,
# waiting for what it leads to.
alone() {
    local way="$1" engine="$2" base="http://$3:8080" k="alone-$1-$2" path page landed
    echo "==> ${k}"
    if [ "${way}" = script ]; then
        path=jump page=arrived landed="${base}/arrived?k=${k}"
    else
        path=again page=second landed="${base}/again?k=${k}"
    fi
    fetch "${base}/${path}?k=${k}" 2 "\"persona\":{\"engines\":[\"${engine}\"]},\"max_retries\":0,\"include\":[\"dom\",\"headers\"],\"wait\":{\"selector\":\"body[data-page=${page}]\"}"
    local result="${BODY}" got
    got="$(record "${k}")"
    part "the servers' record" "${got}"
    part answer "HTTP ${STATUS} ${result}"
    note "server got: $(jq -c '[.[] | "\(.method) \(.path)"]' <<< "${got}")"
    if [ "${STATUS}" != 200 ]; then fail "${k}: the fetch was answered" "expected: HTTP 200"$'\n'"got: HTTP ${STATUS} ${BODY}"; return; fi
    equal "${k}: ${engine} did it" "$(jq -r '[.attempts[]?.engine] | unique | join(",")' <<< "${result}")" "${engine}"
    note "redirects said: $(jq -c '.redirects' <<< "${result}")"
    equal "${k}: the result is the page it led to" \
        "$(shown "${result}" | jq -c 'del(.redirects)')" \
        "{\"outcome\":\"ok\",\"status\":200,\"final_url\":\"${landed}\",\"page\":\"${page}\"}"
    check "${k}: the redirects name nothing but the address that was asked" \
        "(.redirects | type) == \"array\" and all(.redirects[]; . == \"${base}/${path}?k=${k}\")" "${result}"
    check "${k}: the document is that page's" "(.dom_html // \"\") | contains(\"data-page=\\\"${page}\\\"\")" "${result}"
    if [ "${way}" = script ]; then
        check "${k}: each of the two pages was asked once" \
            '[.[] | .path] == ["/jump", "/arrived"]' "${got}"
    else
        check "${k}: the page was asked twice" '[.[] | .path] == ["/again", "/again"]' "${got}"
    fi
}

# one <case ...>: that case, and its raw answers when a check of it failed.
one() {
    local before="${_failed}"
    ABOUT=""
    "$@"
    if [ "${_failed}" -gt "${before}" ]; then sed 's/^/     | /' <<< "${ABOUT}"; fi
}

for engine in chromium firefox; do
    site=try-a.test
    if [ "${engine}" = firefox ]; then site=try-b.test; fi
    for way in redirects post script reload; do
        one flow "${way}" "${engine}" "${site}"
    done
    one alone script "${engine}" "${site}"
    one alone reload "${engine}" "${site}"
done
finish
