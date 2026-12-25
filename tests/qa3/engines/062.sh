#!/usr/bin/env bash
# try: a picture and an advert come in above a button while the hand is on its way: does the button get the click, or does the step fail?
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

# The flow: goto, click #agree, click #send. #agree only arms the page, so the
# shift cannot come from the hand's wandering on the page before it: what the
# pointer does after that click is its way to #send.
#
# Three cases, each in both browsers:
#   below (control): 50 ms after the pointer is 60 px from #agree, the picture and the advert
#                    come in BELOW #send. The step is ok, #send heard the click, and the
#                    record shows the shift before the press.
#   way:             the same moment, but they come in ABOVE #send, which moves down 250 px;
#                    the advert now lies where #send was.
#   arrive:          they come in above at once when the pointer reaches #send.
# In way and arrive: a step that says ok was heard by #send (one click, one
# POST /send), and nothing else got a press; a step that fails pressed nothing else.
# Not met: no shift, or a press that came before it.
#
# Time: 6 flows, each at most 60 s of flow and 100 s of waiting, and the world: under 13 min.

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const heard = {};
const got = {};

const picture = '<svg xmlns="http://www.w3.org/2000/svg" width="900" height="90"><rect width="900" height="90" fill="#9bd"/>'
  + '<circle cx="80" cy="45" r="30" fill="#fe9"/><circle cx="200" cy="45" r="30" fill="#fe9"/></svg>';

const page = (run, shift) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Order a lamp</title><style>
body{margin:0;font:16px sans-serif} button{box-sizing:border-box;height:44px;font:inherit}
.head{height:180px;padding:20px 40px;box-sizing:border-box} .head p{margin:0 0 16px}
#agree{width:200px} #send{display:block;width:200px;margin-left:600px}
#advert{display:block;width:900px;height:160px;background:#fc6;font-size:28px}
#picture{display:block}
</style></head><body>
<div class="head"><p>A desk lamp, delivered within the week.</p><button type="button" id="agree">Show delivery</button></div>
<div id="slot"></div>
<button type="button" id="send">Send order</button>
<div id="under"></div>
<pre id="log" hidden></pre>
<script>
const run = ${JSON.stringify(run)};
const shift = ${JSON.stringify(shift)};
const send = document.getElementById('send');
let n = 0;
let armed = null;
let due = false;
const all = [];
function tell(entry) {
  entry.n = ++n;
  all.push(entry);
  document.getElementById('log').textContent = JSON.stringify(all);
  navigator.sendBeacon('/heard?run=' + run, JSON.stringify(entry));
}
const box = () => { const r = send.getBoundingClientRect(); return { left: Math.round(r.left), top: Math.round(r.top) }; };
function comeIn(x, y) {
  const before = box();
  document.getElementById(shift === 'below' ? 'under' : 'slot').innerHTML =
    '<a id="advert" href="/advert?run=' + run + '">Advertisement: lamps for every desk</a>'
    + '<img id="picture" src="/picture?run=' + run + '" width="900" height="90" alt="A row of lamps">';
  tell({ t: 'shift', x: Math.round(x), y: Math.round(y), before, after: box(), scroll: Math.round(scrollY) });
}
for (const type of ['pointerdown', 'click']) {
  addEventListener(type, (event) => {
    const at = event.target.closest('[id]')?.id ?? event.target.localName;
    tell({ t: type, at, x: Math.round(event.clientX), y: Math.round(event.clientY), trusted: event.isTrusted });
  }, true);
}
document.getElementById('agree').addEventListener('click', (event) => {
  if (armed === null) {
    armed = { x: event.clientX, y: event.clientY };
    tell({ t: 'arm' });
  }
});
addEventListener('pointermove', (event) => {
  if (shift === 'arrive' || armed === null || due) return;
  if (Math.hypot(event.clientX - armed.x, event.clientY - armed.y) < 60) return;
  due = true;
  setTimeout(comeIn, 50, event.clientX, event.clientY);
}, true);
send.addEventListener('pointerover', (event) => {
  if (shift !== 'arrive' || armed === null || due) return;
  due = true;
  comeIn(event.clientX, event.clientY);
});
send.addEventListener('click', () => { fetch('/send?run=' + run, { method: 'POST', keepalive: true }); });
addEventListener('load', () => tell({ t: 'ready' }));
</script>
</body></html>`;

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run');
  const answer = (status, type, body) => res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' }).end(body);
  if (url.pathname === '/log') {
    answer(200, 'application/json', JSON.stringify({ heard, got }));
    return;
  }
  if (url.pathname === '/heard') {
    let text = '';
    req.on('data', (chunk) => { text += chunk; });
    req.on('end', () => {
      (heard[run] ??= []).push(JSON.parse(text));
      res.writeHead(204).end();
    });
    return;
  }
  if (url.pathname === '/picture') {
    answer(200, 'image/svg+xml', picture);
    return;
  }
  if (url.pathname === '/form') {
    (got[run] ??= []).push('GET /form');
    answer(200, 'text/html', page(run, url.searchParams.get('shift')));
    return;
  }
  if (url.pathname === '/send' && req.method === 'POST') {
    (got[run] ??= []).push('POST /send');
    res.writeHead(204).end();
    return;
  }
  if (url.pathname === '/advert') {
    (got[run] ??= []).push('GET /advert');
    answer(200, 'text/html', '<!doctype html><title>Lamps</title><h1>Lamps for every desk</h1><p>The page of the advertiser.</p>');
    return;
  }
  answer(404, 'text/plain', 'no such page');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

# one <engine> <below|way|arrive>
one() {
    local engine="$1" shift_="$2" run="$1-$2" failed="${_failed}" items heard got seen body engines ok
    echo "==> ${run}"
    body="$(jq -cn --arg engine "${engine}" --arg url "http://try-a.test/form?run=${run}&shift=${shift_}" '
        {type: "flow", level: 3, max_retries: 0, timeout_ms: 60000, persona: {engines: [$engine]},
         behavior: {dwell_ms: 1000},
         actions: [{action: "goto", url: $url},
                   {action: "click", selector: "#agree", timeout_ms: 15000},
                   {action: "click", selector: "#send", timeout_ms: 15000}]}')"
    job "${body}"
    if [ -z "${JOB}" ]; then fail "${run}: the flow was taken" "HTTP ${STATUS} ${BODY}"; return; fi
    job_end "${JOB}" 100
    call GET "/v1/jobs/${JOB}/items"
    items="$(jq -c '[.items[] | {step, outcome, error, url: .result.final_url, attempts: [.result.attempts[]?.engine]}]' <<< "${BODY}" 2> /dev/null)"
    seen="$(get http://try-a.test/log)"
    heard="$(jq -c --arg run "${run}" '.heard[$run] // [] | sort_by(.n)' <<< "${seen}" 2> /dev/null)"
    got="$(jq -c --arg run "${run}" '.got[$run] // []' <<< "${seen}" 2> /dev/null)"
    seen="$(jq -cn --argjson items "${items:-[]}" --argjson heard "${heard:-[]}" --argjson got "${got:-[]}" '
        ($heard | map(select(.t == "arm")) | .[0].n) as $arm
        | {items: $items, heard: $heard, got: $got,
           shift: ($heard | map(select(.t == "shift")) | .[0]),
           presses: (if $arm == null then [] else [$heard[] | select((.t == "pointerdown" or .t == "click") and .n > $arm)] end)}')"

    # Nothing is judged before the page came, its record is there and the steps ran.
    if [ "$(jq '(.heard | any(.t == "ready") and any(.t == "arm"))
            and .items[1].step.ok == true
            and .items[2].step.action == "click" and (.items[2].step.ok | type) == "boolean"' <<< "${seen}" 2> /dev/null)" != true ]; then
        fail "${run}: the page came, was armed, and the click on #send ran" "items: ${items}"$'\n'"heard: ${heard}"$'\n'"got: ${got}"
        return
    fi
    engines="$(jq -r '[.items[].attempts[]] | unique | join(",")' <<< "${seen}")"
    # A flow that ended at a failed step may hold no result, and so no attempt.
    if [ -z "${engines}" ]; then skip "${run}: no attempt names a browser"; else equal "${run}: done by ${engine}" "${engines}" "${engine}"; fi
    ok="$(jq -r '.items[2].step.ok' <<< "${seen}")"
    note "${run}: ok=${ok} error=$(jq -c '.items[2].step.error' <<< "${seen}") shift=$(jq -c '.shift' <<< "${seen}")"
    note "${run}: presses after the arm: $(jq -c '[.presses[] | "\(.t) \(.at) \(.x),\(.y)"]' <<< "${seen}")"

    if [ "$(jq '.shift != null' <<< "${seen}")" != true ]; then
        not_met "${run}: the picture and the advert never came in"
    elif [ "$(jq '.shift as $s | any(.presses[]; .n < $s.n)' <<< "${seen}")" = true ]; then
        not_met "${run}: the press came before the shift"
    elif [ "${shift_}" = below ]; then
        check "${run}: the step is ok, the shift came before the press, and #send did not move" \
            '.items[2].step.ok == true and (.presses | length) > 0 and .shift.before == .shift.after' "${seen}"
        check "${run}: #send heard one trusted click and its server got one order" \
            '([.presses[] | select(.t == "click" and .at == "send" and .trusted)] | length) == 1 and ([.got[] | select(. == "POST /send")] | length) == 1' "${seen}"
        check "${run}: nothing else got a press" \
            '(all(.presses[]; .at == "send")) and (any(.got[]; . == "GET /advert") | not)' "${seen}"
    else
        if [ "$(jq '.shift.after.top - .shift.before.top >= 88 and .shift.scroll == 0' <<< "${seen}")" != true ]; then
            not_met "${run}: #send did not move from under the old place"
        else
            check "${run}: a click that says ok was heard by #send, once, and its server got one order" \
                '.items[2].step.ok == false or
                 (([.presses[] | select(.t == "click" and .at == "send" and .trusted)] | length) == 1 and ([.got[] | select(. == "POST /send")] | length) == 1)' "${seen}"
            check "${run}: neither the advert nor the picture nor anything else got a press" \
                '(all(.presses[]; .at == "send")) and (any(.got[]; . == "GET /advert") | not)' "${seen}"
        fi
    fi

    if [ "${_failed}" -gt "${failed}" ]; then
        printf 'items: %s\nheard: %s\ngot: %s\n' "${items}" "${heard}" "${got}" | sed 's/^/     | /'
    fi
}

for engine in chromium firefox; do
    one "${engine}" below
    one "${engine}" way
    one "${engine}" arrive
done
finish
