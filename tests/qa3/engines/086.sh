#!/usr/bin/env bash
# try: clicks on elements taller than the window, cut by its edges or beside it: a step that says ok was heard by its element
# limit: 30m
#
# Five small pages of our own, each walked by one flow in chromium and one in
# firefox, with the persona's own hand. Every page tells its server each click
# (target, place, window) and each time it lost the focus.
#
#   tall    a column four windows high, clicked 16 times
#   cut     opened at an anchor: two cards cut by the upper edge, one by the lower
#   drawer  a link in a closed side menu, left of the window
#   form    a field in that menu, typed into
#   wide    a button in the last column of a table that scrolls sideways
#
# Each page has an ordinary button as the control (not on `form`).
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const head = '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>try</title><link rel="icon" href="data:,">'
  + '<style>body{margin:0;font:16px sans-serif}p,h1{margin:8px 40px}'
  + '#record{position:fixed;left:0;top:0;width:10px;height:10px;overflow:hidden;pointer-events:none;font-size:2px}</style></head><body>';

const script = `<pre id="record">[]</pre><script>
const query = new URLSearchParams(location.search);
const record = [];
function note(entry) {
  Object.assign(entry, { c: query.get('c'), e: query.get('e'), w: innerWidth, h: innerHeight, sy: Math.round(scrollY) });
  record.push(entry);
  document.getElementById('record').textContent = JSON.stringify(record.slice(-40));
  fetch('/heard', { method: 'POST', body: JSON.stringify(entry), keepalive: true });
}
const name = (at) => (at && at.closest && at.closest('[id]') ? at.closest('[id]').id : (at && at.tagName) || '?');
addEventListener('click', (event) => {
  event.preventDefault();
  note({ k: 'click', t: name(event.target), x: event.clientX, y: event.clientY, trusted: event.isTrusted });
}, true);
addEventListener('keydown', (event) => note({ k: 'key', t: name(event.target) }), true);
addEventListener('input', (event) => note({ k: 'input', t: name(event.target), v: event.target.value }), true);
addEventListener('blur', (event) => { if (event.target === window) note({ k: 'blur' }); });
addEventListener('load', () => setTimeout(() => {
  const boxes = {};
  for (const element of document.querySelectorAll('[data-m]')) {
    const box = element.getBoundingClientRect();
    boxes[element.id] = [box.left, box.top, box.width, box.height].map(Math.round);
  }
  note({ k: 'geo', boxes });
}, 1000));
</script></body></html>`;

const button = (style) => '<button id="control" data-m style="width:200px;height:60px;' + style + '">Control</button>';

const pages = {
  '/tall': '<h1>A long story</h1><p>A column of text, several windows high.</p>'
    + button('display:block;margin:40px auto')
    + '<div id="tall" data-m style="width:240px;height:400vh;margin:0 auto;background:#dde">The whole column is one thing to click.</div>'
    + '<div style="height:100vh"><p>The end.</p></div>',
  '/cut': '<div style="height:100vh"><h1>Cards</h1><p>What comes before the mark.</p></div>'
    + '<div style="position:relative;height:200vh"><a id="mark" style="position:absolute;top:0;left:0;width:1px;height:1px"></a>'
    + '<div id="upper" data-m style="position:absolute;top:-130px;left:30%;width:160px;height:320px;background:#cde">A card.</div>'
    + '<div id="strip" data-m style="position:absolute;top:-34px;left:45%;width:160px;height:100px;background:#dec">A small card.</div>'
    + button('position:absolute;top:40vh;left:45%')
    + '<div id="lower" data-m style="position:absolute;top:calc(100vh - 150px);left:60%;width:160px;height:240px;background:#edc">A card at the fold.</div></div>',
  '/drawer': '<a id="rail" href="#rail" style="position:fixed;left:0;top:0;bottom:0;width:32px;background:#eee">share</a>'
    + '<nav style="position:fixed;top:0;left:0;bottom:0;width:260px;transform:translateX(-100%);background:#fff">'
    + '<a id="account" data-m href="#account" style="display:block;margin:200px 20px 0;height:40px">Account</a>'
    + '<input id="q" data-m name="q" style="display:block;margin:20px;width:200px"></nav>'
    + '<div style="padding-left:60px"><h1>Shop</h1><p>The menu is closed.</p>' + button('display:block;margin:40px auto') + '</div>',
  '/wide': '<h1>Orders</h1><p>A wide table that scrolls sideways.</p>'
    + button('display:block;margin:20px auto')
    + '<div id="wrap" style="overflow-x:auto;width:100%"><table style="width:300vw"><tr style="height:80px">'
    + '<td style="width:60px">Order</td><td style="width:280vw">Notes</td>'
    + '<td><button id="last" data-m style="width:100px;height:40px">Edit</button></td></tr></table></div>',
};

http.createServer((request, response) => {
  const url = new URL(request.url, 'http://try-a.test');
  if (request.method === 'POST' && url.pathname === '/heard') {
    let body = '';
    request.on('data', (chunk) => (body += chunk));
    request.on('end', () => {
      console.log('HEARD ' + body);
      response.writeHead(204).end();
    });
    return;
  }
  console.log(request.method + ' ' + request.url);
  const page = pages[url.pathname];
  if (!page) {
    response.writeHead(404).end();
    return;
  }
  response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  response.end(head + page + script);
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

ENGINES="chromium firefox"
declare -A ITEMS JOBS
ACTIONS='[]'

# clicks <selector> <how many>
clicks() { jq -cn --arg s "$1" --argjson n "$2" '[range($n) | {action:"click", selector:$s, timeout_ms:20000}]'; }

# walk <case> <page> <fragment> <steps after the goto, JSON>: one flow per engine, both at once.
walk() {
    local name="$1" page="$2" fragment="$3" steps="$4" engine flow
    echo "==> ${name}"
    for engine in ${ENGINES}; do
        flow="$(jq -cn --arg e "${engine}" --arg url "http://try-a.test/${page}?c=${name}&e=${engine}${fragment}" --argjson steps "${steps}" \
            '{type:"flow", level:2, max_retries:0, timeout_ms:300000, persona:{engines:[$e]}, include:["extract"],
              actions:([{action:"goto", url:$url}] + $steps)}')"
        ACTIONS="$(jq -c .actions <<< "${flow}")"
        job "${flow}"
        JOBS[${engine}]="${JOB}"
        [ -n "${JOB}" ] || fail "${name} ${engine}: the flow was taken" "HTTP ${STATUS} ${BODY}"
    done
    for engine in ${ENGINES}; do
        ITEMS[${engine}]='{"items":[]}'
        [ -n "${JOBS[${engine}]}" ] || continue
        job_end "${JOBS[${engine}]}" 420
        call GET "/v1/jobs/${JOBS[${engine}]}/items?limit=200"
        ITEMS[${engine}]="${BODY}"
    done
}

# heard <case> <engine>: what the pages told, one JSON array in order.
heard() {
    served try-a.test | sed -n 's/^HEARD //p' | jq -cs --arg c "$1" --arg e "$2" '[.[] | select(.c == $c and .e == $e)]'
}
# steps <engine> <selector> <jq test of the step>: how many steps on that selector pass it.
steps() {
    jq --argjson actions "${ACTIONS}" --arg s "$2" \
        "[.items | sort_by(.seq) | to_entries[] | select(\$actions[.key].selector == \$s) | .value.step | select($3)] | length" <<< "${ITEMS[$1]}"
}
# said <engine>: the steps as the job reports them, in one line each kind.
said() {
    jq -c '[.items | sort_by(.seq)[] | .step | "\(.action) \(.ok) \(.error // "")"] | group_by(.) | map({step: .[0], n: length})' <<< "${ITEMS[$1]}"
}
# told <case> <engine>: the page's record and what its final extract read, for a failure.
told() {
    echo "steps: $(said "$2")"
    echo "heard: $(heard "$1" "$2" | jq -c '[.[] | if .k == "click" then "click \(.t) \(.x),\(.y) of \(.w)x\(.h) sy \(.sy)" elif .k == "geo" then "geo \(.boxes) window \(.w)x\(.h) sy \(.sy)" else "\(.k) \(.t // "") \(.v // "")" end]')"
    echo "gets: $(served try-a.test | grep -c "^GET /[a-z]*?c=$1&e=$2")"
    echo "extract: $(jq -r '.items | sort_by(.seq) | last | .result.extract.text // "none"' <<< "${ITEMS[$2]}" | head -c 500)"
}

# came <case> <engine>: the page was served, the goto ran, the page reported, and that engine did it.
came() {
    local ok
    ok="$(jq '.items | sort_by(.seq) | .[0].step.ok' <<< "${ITEMS[$2]}")"
    if [ "${ok}" != true ] || [ "$(heard "$1" "$2" | jq '[.[] | select(.k == "geo")] | length')" -lt 1 ]; then
        fail "$1 $2: the page came and reported" "$(told "$1" "$2")"
        return 1
    fi
    pass "$1 $2: the page came and reported"
    equal "$1 $2: that engine did it" "$(jq -c '[.items[].result.attempts[]?.engine] | unique' <<< "${ITEMS[$2]}")" "[\"$2\"]"
}
# geometry <case> <engine> <what> <jq test of the geo entry>: the page lies as the try means it to.
geometry() {
    local geo
    geo="$(heard "$1" "$2" | jq -c '[.[] | select(.k == "geo")][0]')"
    if [ "$(jq "$4" <<< "${geo}")" = true ]; then pass "$1 $2: $3"; else not_met "$1 $2: $3 (${geo})"; fi
}
# reached <case> <engine> <id> <n>: an element that shows: all n steps ok and all n clicks heard on it.
reached() {
    local ok ran on
    ok="$(steps "$2" "#$3" '.ok == true')"
    ran="$(steps "$2" "#$3" '.ok != null')"
    on="$(heard "$1" "$2" | jq --arg t "$3" '[.[] | select(.k == "click" and .t == $t and .trusted)] | length')"
    note "$1 $2 #$3: asked $4, ran ${ran}, ok ${ok}, heard on it ${on}"
    if [ "${ran}" -eq 0 ]; then
        skip "$1 $2 #$3: the flow ended before its clicks"
        return
    fi
    if [ "${ok}" -eq "$4" ] && [ "${on}" -eq "$4" ]; then
        pass "$1 $2: all $4 clicks on #$3 are ok and it heard all $4"
    else
        fail "$1 $2: all $4 clicks on #$3 are ok and it heard all $4" "ok ${ok}, heard ${on}"$'\n'"$(told "$1" "$2")"
    fi
}
# honest <case> <engine> <id>: an element beside the window: a step that says ok was heard by it, one that was not says so.
honest() {
    local ok ran on
    ok="$(steps "$2" "#$3" '.ok == true')"
    ran="$(steps "$2" "#$3" '.ok != null')"
    on="$(heard "$1" "$2" | jq --arg t "$3" '[.[] | select(.k == "click" and .t == $t and .trusted)] | length')"
    note "$1 $2 #$3: ran ${ran}, ok ${ok}, heard on it ${on}"
    if [ "${ran}" -eq 0 ]; then
        fail "$1 $2: a click on #$3 ran" "$(told "$1" "$2")"
        return
    fi
    if [ "${ok}" -eq "${on}" ]; then
        pass "$1 $2: every click on #$3 that says ok was heard by it (${ok} ok of ${ran})"
    else
        fail "$1 $2: every click on #$3 that says ok was heard by it" "ok ${ok}, heard ${on}"$'\n'"$(told "$1" "$2")"
    fi
}
# nothing_else <case> <engine> <ids, a JSON array>: no click reached a thing the flow did not name.
nothing_else() {
    local others
    others="$(heard "$1" "$2" | jq -c --argjson named "$3" '[.[] | select(.k == "click" and (.t as $t | $named | index($t) | not)) | "\(.t) at \(.x),\(.y) of \(.w)x\(.h)"]')"
    if [ "${others}" = '[]' ]; then
        pass "$1 $2: no click reached a thing the flow did not name"
    else
        fail "$1 $2: no click reached a thing the flow did not name" "${others}"
    fi
}

walk tall tall '' "$(jq -cs add <(clicks '#control' 3) <(clicks '#tall' 16))"
for engine in ${ENGINES}; do
    came tall "${engine}" || continue
    geometry tall "${engine}" "the column is more than three windows high" '.boxes.tall[3] > 3 * .h'
    reached tall "${engine}" control 3
    reached tall "${engine}" tall 16
    nothing_else tall "${engine}" '["control","tall"]'
done

walk cut cut '#mark' "$(jq -cs add <(clicks '#control' 3) <(clicks '#lower' 10) <(clicks '#strip' 14) <(clicks '#upper' 12))"
for engine in ${ENGINES}; do
    came cut "${engine}" || continue
    geometry cut "${engine}" "two cards are cut by the upper edge, their middles in view" \
        '[.boxes.upper, .boxes.strip] | all(.[1] < 0 and .[1] + .[3] / 2 >= 12)'
    geometry cut "${engine}" "one card is cut by the lower edge, its middle in view" \
        '.boxes.lower[1] + .boxes.lower[3] > .h and .boxes.lower[1] + .boxes.lower[3] / 2 <= .h - 12'
    reached cut "${engine}" control 3
    reached cut "${engine}" lower 10
    reached cut "${engine}" strip 14
    reached cut "${engine}" upper 12
    nothing_else cut "${engine}" '["control","lower","strip","upper"]'
done

walk drawer drawer '' "$(jq -cs add <(clicks '#control' 2) <(clicks '#account' 4))"
for engine in ${ENGINES}; do
    came drawer "${engine}" || continue
    geometry drawer "${engine}" "the link lies left of the window" '.boxes.account[0] + .boxes.account[2] <= 0'
    reached drawer "${engine}" control 2
    honest drawer "${engine}" account
    nothing_else drawer "${engine}" '["control","account"]'
done

walk form drawer '' '[{"action":"type","selector":"#q","text":"lamp","timeout_ms":30000}]'
for engine in ${ENGINES}; do
    came form "${engine}" || continue
    geometry form "${engine}" "the field lies left of the window" '.boxes.q[0] + .boxes.q[2] <= 0'
    typed="$(steps "${engine}" '#q' '.ok == true')"
    ran="$(steps "${engine}" '#q' '.ok != null')"
    value="$(heard form "${engine}" | jq -r '[.[] | select(.k == "input" and .t == "q") | .v] | last // ""')"
    note "form ${engine}: ran ${ran}, ok ${typed}, the field holds '${value}'"
    if [ "${ran}" -eq 0 ]; then
        fail "form ${engine}: the type step ran" "$(told form "${engine}")"
    elif [ "${typed}" -eq 0 ] || [ "${value}" = lamp ]; then
        pass "form ${engine}: a type step that says ok has its text in the field"
    else
        fail "form ${engine}: a type step that says ok has its text in the field" \
            "ok, the field holds '${value}'"$'\n'"$(told form "${engine}")"
    fi
done

walk wide wide '' "$(jq -cs add <(clicks '#control' 2) <(clicks '#last' 4))"
for engine in ${ENGINES}; do
    came wide "${engine}" || continue
    geometry wide "${engine}" "the button lies right of the window" '.boxes.last[0] >= .w'
    reached wide "${engine}" control 2
    honest wide "${engine}" last
    nothing_else wide "${engine}" '["control","last"]'
done

finish
