#!/usr/bin/env bash
# try: the persona's own hand meets a panel not shown yet, a field that holds text, a way back up, a locked field
# limit: 45m
#
# Expected, one line per check. "note" lines print what happened and judge nothing:
# the documents say nothing about it.
#   all   every flow is taken, its page came, and the browser asked for is the one that did it
#   A1    control: elements that are appended once the data came are waited for, clicked, hovered, typed into
#   A2    click, hover, type on an element that is in the document and not displayed yet: the step does not
#         say that no element matches (whether it waits for the panel: note)
#   A3    a click step on a panel that is still `visibility: hidden` that says ok reached its button
#   A4    note: `wait_for` the element first, and `human: false`
#   B1    control: a text typed into an empty search box is what the server is asked for
#   B2    a box that holds the last query: the new text is in what the server got, whole
#         (where it lands in the old one, and `human: false`: note)
#   C1    control: `scroll` to depth 1 brings an article to its end
#   C2    `scroll` to depth 0 that says ok has brought it back to its top
#   C3    note: a page whose body does not scroll, and `human: false`
#   D1    control: a field that a tick unlocked holds what is typed into it
#   D2    `type` into a disabled or read-only field: a step that says ok put the text into that field
#   D3    and no other field got any of it
#   D4    note: `human: false`
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const say = (line) => console.log(JSON.stringify(line));
const esc = (text) => String(text).replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');

const COMMON = `
const RUN = new URLSearchParams(location.search).get('run');
let N = 0; // beacons may arrive out of order
function note(what, data) {
  N += 1;
  document.getElementById('log').textContent += what + ' ' + JSON.stringify(data ?? null) + '\\n';
  navigator.sendBeacon('/note', JSON.stringify({ run: RUN, n: N, what, data: data ?? null }));
}`;

const html = (title, style, body, script) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<style>
body { font: 16px/1.5 sans-serif; margin: 32px; max-width: 640px; }
button, input { font: inherit; padding: 8px 14px; }
label { display: block; margin: 12px 0; }
#log { display: none; }
${style}
</style></head>
<body>${body}<pre id="log"></pre><script>${COMMON}${script}</script></body></html>`;

// A panel that opens once its data came: hidden by `display: none`, hidden by
// `visibility: hidden`, or (late) with nothing in it until then.
const PARTS = '<p>Pick what suits you.</p><button id="apply" type="button">Apply offer</button> '
  + '<span id="tip" title="Terms of the offer">Terms of the offer</span> '
  + '<input id="extra" autocomplete="off" placeholder="A note for the driver">';
const offers = (kind) => html('Offers', `
#panel { border: 1px solid #888; padding: 16px; margin-top: 16px; }
${kind === 'veiled'
    ? '#panel { visibility: hidden; opacity: 0; transition: opacity .2s; } #panel.ready { visibility: visible; opacity: 1; }'
    : '#panel { display: none; } #panel.ready { display: block; }'}`,
  `<h1>Offers for your trip</h1><p>Press the button and the offers are fetched for you.</p>
<button id="open" type="button">Show offers</button>
<section id="panel">${kind === 'late' ? '' : PARTS}</section>`, `
const panel = document.getElementById('panel');
document.addEventListener('click', (e) => note('click', e.target.id || e.target.tagName.toLowerCase()));
document.addEventListener('mouseover', (e) => { if (e.target.id === 'tip') note('over', 'tip'); });
document.addEventListener('input', (e) => note('input', { id: e.target.id, value: e.target.value }));
document.getElementById('open').addEventListener('click', async () => {
  await (await fetch('/data?run=' + RUN)).json();
  ${kind === 'late' ? `panel.innerHTML = ${JSON.stringify(PARTS)};` : ''}
  panel.classList.add('ready');
  note('panel', 'shown');
});
const apply = document.getElementById('apply');
note('page', { inDocument: !!apply, laidOut: !!apply && apply.getClientRects().length > 0 });`);

// A search page that keeps the last query in its box.
const search = (run, q) => html('Search', '#q { width: 320px; }',
  `<h1>Furniture search</h1>
<form action="/search" method="get">
<input type="hidden" name="run" value="${esc(run)}"><input type="hidden" name="go" id="go" value="1">
<input id="q" name="q" autocomplete="off" value="${esc(q)}"> <button type="submit">Search</button>
</form>
<p>Showing results for: <b>${esc(q) || 'everything'}</b></p>`, `
note('box', document.getElementById('q').value);`);

const article = () => html('A long read', 'section { height: 420px; }',
  '<h1>The long way round</h1>'
  + Array.from({ length: 8 }, (_, i) => `<section><h2>Stretch ${i + 1}</h2><p>A few words about this part of the road.</p></section>`).join('')
  + '<p>The end.</p>', `
const where = () => ({ y: Math.round(scrollY), max: document.documentElement.scrollHeight - innerHeight });
let timer;
addEventListener('scroll', () => { clearTimeout(timer); timer = setTimeout(() => note('at', where()), 200); });
note('at', where());`);

// An application's layout: the window never scrolls, the list in it does.
const app = () => html('Inbox', `
html, body { height: 100%; overflow: hidden; margin: 0; max-width: none; }
header { height: 60px; padding: 0 24px; overflow: hidden; }
header h1 { margin: 0; line-height: 60px; font-size: 22px; }
main { height: calc(100% - 60px); overflow-y: auto; padding: 0 24px; }
main p { height: 140px; border-bottom: 1px solid #ccc; }`,
  '<header><h1>Inbox</h1></header><main id="list">'
  + Array.from({ length: 24 }, (_, i) => `<p>Message ${i + 1}: the parcel is on its way.</p>`).join('')
  + '</main>', `
const list = document.getElementById('list');
const where = () => ({ y: Math.round(list.scrollTop), max: list.scrollHeight - list.clientHeight, page: document.documentElement.scrollHeight - innerHeight });
let timer;
list.addEventListener('scroll', () => { clearTimeout(timer); timer = setTimeout(() => note('at', where()), 200); });
note('at', where());`);

// An order form with fields that are locked until a box is ticked.
const form = () => html('Order', 'input:disabled, input[readonly] { background: #eee; }',
  `<h1>Your order</h1><p>Some fields open when you tick their box.</p>
<form onsubmit="return false">
<label>Your name <input id="name" autocomplete="off"></label>
<label><input type="checkbox" id="business"> I order for a business</label>
<label>VAT number <input id="vat" autocomplete="off" disabled></label>
<label><input type="checkbox" id="has"> I have a reference number</label>
<label>Reference <input id="ref" autocomplete="off" readonly></label>
</form>`, `
const at = (id) => document.getElementById(id);
const values = () => note('values', { name: at('name').value, vat: at('vat').value, ref: at('ref').value });
document.addEventListener('input', values);
at('business').addEventListener('change', (e) => { at('vat').disabled = !e.target.checked; });
at('has').addEventListener('change', (e) => { at('ref').readOnly = !e.target.checked; });
let keysAt = null;
document.addEventListener('keydown', (e) => {
  const to = e.target.id || e.target.tagName.toLowerCase();
  if (to !== keysAt) { keysAt = to; note('keys', to); }
});
values();`);

http.createServer((req, res) => {
  const url = new URL(req.url, 'http://try-a.test');
  const run = url.searchParams.get('run') ?? 'none';
  const send = (status, type, body) => {
    res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
    res.end(body);
  };
  if (url.pathname === '/note') {
    let body = '';
    req.on('data', (chunk) => { body += chunk; });
    req.on('end', () => { say({ kind: 'note', ...JSON.parse(body) }); res.writeHead(204); res.end(); });
    return;
  }
  say({ kind: 'request', run, path: url.pathname, query: Object.fromEntries(url.searchParams), ua: req.headers['user-agent'] });
  if (url.pathname === '/data') return setTimeout(() => send(200, 'application/json', '{"offers":3}'), 15000);
  const pages = {
    '/offers': () => offers(url.searchParams.get('kind')),
    '/search': () => search(run, url.searchParams.get('q') ?? ''),
    '/article': article,
    '/app': app,
    '/order': form,
  };
  const page = pages[url.pathname];
  if (page) return send(200, 'text/html; charset=utf-8', page());
  return send(404, 'text/html', '<p>There is nothing here.</p>');
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
# Only for the flows that ask for the driver (`human: false`).
add_rules <<'Y' > /dev/null
  try-a.test: { driver_input: true }
Y

BASE=http://try-a.test
declare -A JOBS=()
ITEMS='' RECORD='' RUN_ID='' BEFORE=0

# submit <engine> <case> <actions: a jq array, $u is the address of the page's run> <path?query>
submit() {
    local run="$1-$2" url actions
    url="${BASE}$4$([[ "$4" == *\?* ]] && echo '&' || echo '?')run=${run}"
    actions="$(jq -nc --arg u "${url}" "$3")" || { _bench "bad actions for ${run}"; return 1; }
    job "$(jq -nc --arg engine "$1" --argjson actions "${actions}" \
        '{type: "flow", level: 3, max_retries: 0, timeout_ms: 180000, persona: {engines: [$engine]},
          behavior: {dwell_ms: 2000, typos: false}, actions: $actions}')"
    if [ -z "${JOB}" ]; then fail "${run}: the flow is taken" "HTTP ${STATUS} ${BODY}"; else JOBS[${run}]="${JOB}"; fi
}

# collect <engine> <case> <path>: waits for the flow, leaves ITEMS and RECORD.
# Fails, and says no, when there is no flow or its page did not come.
collect() {
    RUN_ID="$1-$2" BEFORE="${_failed}"
    local family=Chrome ua
    [ "$1" = firefox ] && family=Firefox
    [ -n "${JOBS[${RUN_ID}]:-}" ] || return 1
    echo "==> ${RUN_ID}"
    job_end "${JOBS[${RUN_ID}]}" 420
    call GET "/v1/jobs/${JOBS[${RUN_ID}]}/items?limit=50"
    ITEMS="${BODY}"
    RECORD="$(served try-a.test | grep '^{' | jq -sc --arg run "${RUN_ID}" '[.[] | select(.run == $run)]')"
    printf '%s\n' "${ITEMS}" > "${OUT}/${RUN_ID}-items.json"
    printf '%s\n' "${RECORD}" > "${OUT}/${RUN_ID}-server.json"
    steps | sed 's/^/     /'
    if ! jq -e --arg path "$3" 'any(.[]; .kind == "request" and .path == $path) and any(.[]; .kind == "note")' <<< "${RECORD}" > /dev/null \
        || [ "$(ok_of 0)" != true ]; then
        fail "${RUN_ID}: the page came and keeps a record" "items: ${ITEMS}"$'\n'"server: ${RECORD}"
        return 1
    fi
    ua="$(jq -r '[.[] | select(.kind == "request") | .ua] | first // ""' <<< "${RECORD}")"
    if [[ "${ua}" == *"${family}/"* ]] && jq -e --arg e "$1" '[.items[].result.attempts[]?.engine] | all(. == $e)' <<< "${ITEMS}" > /dev/null; then
        pass "${RUN_ID}: $1 did it"
    else
        fail "${RUN_ID}: $1 did it" "User-Agent ${ua}"$'\n'"${ITEMS}"
    fi
}
steps() { value '.items[] | "\(.seq) \(.step.action) ok=\(.step.ok) ms=\(.step.duration_ms) paced=\(.step.paced_ms) \(.step.error // .error // "")"' "${ITEMS}"; }
# Of the step with that place among the actions.
ok_of() { jq -r ".items[] | select(.seq == $1) | .step.ok" <<< "${ITEMS}" 2> /dev/null; }
err_of() { jq -r ".items[] | select(.seq == $1) | .step.error // \"\"" <<< "${ITEMS}" 2> /dev/null; }
ms_of() { jq -r ".items[] | select(.seq == $1) | .step.duration_ms" <<< "${ITEMS}" 2> /dev/null; }
# ran <place>: the step was run and says ok or not.
ran() {
    case "$(ok_of "$1")" in
    true | false) return 0 ;;
    esac
    fail "${RUN_ID}: step $1 ran" "$(steps)"
    return 1
}
# heard <jq test of a note>: whether the page noted such a thing.
heard() { jq -e "any(.[] | select(.kind == \"note\"); $1)" <<< "${RECORD}" > /dev/null; }
last_of() { jq -c "[.[] | select(.kind == \"note\" and .what == \"$1\")] | sort_by(.n) | last | .data" <<< "${RECORD}"; }
# after <case>: the records, where a check of it did not hold.
after() {
    [ "${_failed}" -gt "${BEFORE}" ] || return 0
    echo "     items: $(jq -c '[.items[] | [.seq, .step, .state, .outcome, .error]]' <<< "${ITEMS}" | head -c 2000)"
    echo "     server and page: $(head -c 2500 <<< "${RECORD}")"
}

# --- A: a panel that opens after its data came (15 s) ---------------------

open='{action: "goto", url: $u}, {action: "click", selector: "#open"}'
rest='{action: "wait_for", ms: 1500}'
for engine in chromium firefox; do
    submit "${engine}" late "[${open}, {action: \"click\", selector: \"#apply\", timeout_ms: 40000}, {action: \"hover\", selector: \"#tip\"}, {action: \"type\", selector: \"#extra\", text: \"two bags\"}, ${rest}]" '/offers?kind=late'
    submit "${engine}" a-click "[${open}, {action: \"click\", selector: \"#apply\", timeout_ms: 40000}, ${rest}]" '/offers?kind=hidden'
    submit "${engine}" a-hover "[${open}, {action: \"hover\", selector: \"#tip\", timeout_ms: 40000}, ${rest}]" '/offers?kind=hidden'
    submit "${engine}" a-type "[${open}, {action: \"type\", selector: \"#extra\", text: \"two bags\", timeout_ms: 40000}, ${rest}]" '/offers?kind=hidden'
    submit "${engine}" veiled "[${open}, {action: \"click\", selector: \"#apply\", timeout_ms: 40000}, ${rest}]" '/offers?kind=veiled'
    submit "${engine}" waitfor "[${open}, {action: \"wait_for\", selector: \"#apply\", timeout_ms: 40000}, {action: \"click\", selector: \"#apply\", timeout_ms: 40000}, ${rest}]" '/offers?kind=hidden'
    submit "${engine}" driven "[${open}, {action: \"click\", selector: \"#apply\", timeout_ms: 40000, human: false}, ${rest}]" '/offers?kind=hidden'
done

for engine in chromium firefox; do
    if collect "${engine}" late /offers; then
        if heard '.what == "page" and .data.inDocument == false' && [ "$(jq '[.items[] | select(.step.action != "final") | .step.ok == true] | length == 6 and all' <<< "${ITEMS}")" = true ] \
            && heard '.what == "click" and .data == "apply"' && heard '.what == "over"' && heard '.what == "input" and .data.value == "two bags"'; then
            pass "A1 ${engine}: appended elements are waited for, clicked, hovered and typed into"
        else
            fail "A1 ${engine}: appended elements are waited for, clicked, hovered and typed into" "$(steps)"
        fi
        after
    fi
    for one in a-click:click a-hover:hover a-type:type; do
        collect "${engine}" "${one%:*}" /offers || continue
        what="${one#*:}"
        if ran 2; then
            if ! heard '.what == "page" and .data.inDocument == true and .data.laidOut == false' || ! heard '.what == "click" and .data == "open"'; then
                fail "A2 ${engine} ${what}: the panel was closed and its button pressed" "${RECORD}"
            elif [[ "$(err_of 2)" == *"no element match"* ]]; then
                fail "A2 ${engine} ${what}: an element that is in the document is not said to match nothing" \
                    "step: ok=$(ok_of 2) after $(ms_of 2) ms of 40000: $(err_of 2)"
            else
                pass "A2 ${engine} ${what}: an element that is in the document is not said to match nothing"
            fi
            note "${engine} ${what} on the closed panel: ok=$(ok_of 2) after $(ms_of 2) ms, error '$(err_of 2)', panel shown before the flow ended: $(heard '.what == "panel"' && echo yes || echo no)"
        fi
        after
    done
    if collect "${engine}" veiled /offers; then
        if ran 2; then
            if [ "$(ok_of 2)" != true ] || heard '.what == "click" and .data == "apply"'; then
                pass "A3 ${engine}: a click that says ok reached its button"
            else
                fail "A3 ${engine}: a click that says ok reached its button" \
                    "ok after $(ms_of 2) ms; the page heard clicks on: $(jq -c '[.[] | select(.what == "click") | .data]' <<< "${RECORD}")"
            fi
        fi
        after
    fi
    if collect "${engine}" waitfor /offers; then
        note "${engine} wait_for then click: wait_for ok=$(ok_of 2) after $(ms_of 2) ms; click ok=$(ok_of 3) '$(err_of 3)'"
    fi
    if collect "${engine}" driven /offers; then
        note "${engine} human:false click on the closed panel: ok=$(ok_of 2) after $(ms_of 2) ms '$(err_of 2)', heard on the button: $(heard '.what == "click" and .data == "apply"' && echo yes || echo no)"
    fi
done

# --- B: a search box that keeps the last query; C: scrolling --------------

new='walnut desk'
long='solid oak dining table with two benches and six chairs in a natural oiled finish'
typed='{action: "goto", url: $u}, {action: "type", selector: "#q", text: "walnut desk"'
send='{action: "press", key: "Enter"}, {action: "wait_for", url: "**/search?*go=1*", timeout_ms: 20000}'
down='{action: "scroll", depth: 1, timeout_ms: 60000'
up_again='{action: "scroll", depth: 0, timeout_ms: 60000'
for engine in chromium firefox; do
    # The first load carries no `go`: the wait is for the page the form asks for.
    submit "${engine}" empty "[${typed}}, ${send}]" '/search?q='
    submit "${engine}" short "[${typed}}, ${send}]" '/search?q=lamp'
    submit "${engine}" full "[${typed}}, ${send}]" "/search?q=$(sed 's/ /+/g' <<< "${long}")"
    submit "${engine}" replaced "[${typed}, human: false}, ${send}]" "/search?q=$(sed 's/ /+/g' <<< "${long}")"
    submit "${engine}" article "[{action: \"goto\", url: \$u}, ${down}}, ${rest}, ${up_again}}, ${rest}]" /article
    submit "${engine}" article-driven "[{action: \"goto\", url: \$u}, ${down}, human: false}, ${rest}, ${up_again}, human: false}, ${rest}]" /article
    submit "${engine}" app "[{action: \"goto\", url: \$u}, ${down}}, ${rest}]" /app
done

for engine in chromium firefox; do
    for one in empty:'' short:lamp full:"${long}" replaced:"${long}"; do
        case_name="${one%%:*}" old="${one#*:}"
        collect "${engine}" "${case_name}" /search || continue
        asked_for="$(jq -c '[.[] | select(.kind == "request" and .path == "/search" and .query.go == "1") | .query.q]' <<< "${RECORD}")"
        got="$(jq -r 'first // ""' <<< "${asked_for}")"
        if ran 1; then
            if [ "${case_name}" = empty ]; then
                equal "B1 ${engine}: the empty box sends what was typed" "${asked_for}" "[\"${new}\"]"
            elif [ "${case_name}" = replaced ]; then
                note "${engine} human:false into a box holding '${old}': type ok=$(ok_of 1); the server got ${asked_for}"
            else
                if [ "$(ok_of 1)" != true ]; then
                    note "${engine} ${case_name}: the type step failed: $(err_of 1)"
                elif [[ "${got}" == *"${new}"* ]]; then
                    pass "B2 ${engine} ${case_name}: the new text reached the server whole"
                else
                    fail "B2 ${engine} ${case_name}: the new text reached the server whole" "the server got ${asked_for}"
                fi
                front="${got%%"${new}"*}"
                note "${engine} ${case_name}: box held '${old}', type ok=$(ok_of 1), press ok=$(ok_of 2); the server got ${asked_for}; the new text begins at character ${#front} of the ${#old} old ones"
            fi
        fi
        after
    done

    if collect "${engine}" article /article; then
        bottom="$(jq '[.[] | select(.what == "at") | .data | .y / .max] | max' <<< "${RECORD}")"
        end="$(last_of at)"
        if ran 1; then
            if [ "$(ok_of 1)" = true ] && jq -e '. >= 0.9' <<< "${bottom}" > /dev/null; then
                pass "C1 ${engine}: depth 1 brings the article to its end"
            else
                fail "C1 ${engine}: depth 1 brings the article to its end" "ok=$(ok_of 1), furthest ${bottom}: $(err_of 1)"
            fi
        fi
        if ran 3; then
            if ! jq -e '. >= 0.9' <<< "${bottom}" > /dev/null; then
                skip "C2 ${engine}: the article was never scrolled to its end, so there is no way back to see"
            elif [ "$(ok_of 3)" != true ] || jq -e '.y <= 100' <<< "${end}" > /dev/null; then
                pass "C2 ${engine}: depth 0 that says ok is back at the top"
            else
                fail "C2 ${engine}: depth 0 that says ok is back at the top" "ok after $(ms_of 3) ms; the page stands at ${end}"
            fi
            note "${engine} depth 0: ok=$(ok_of 3) '$(err_of 3)', page stands at ${end}"
        fi
        after
    fi
    if collect "${engine}" article-driven /article; then
        note "${engine} human:false depth 1 then 0: ok=$(ok_of 1),$(ok_of 3); furthest $(jq '[.[] | select(.what == "at") | .data.y] | max' <<< "${RECORD}"), stands at $(last_of at)"
    fi
    if collect "${engine}" app /app; then
        note "${engine} depth 1 where only the list scrolls: ok=$(ok_of 1) after $(ms_of 1) ms '$(err_of 1)'; the list stands at $(last_of at)"
    fi
done

# --- D: a field locked until its box is ticked ----------------------------

named='{action: "goto", url: $u}, {action: "type", selector: "#name", text: "Ada Example"}'
vat='{action: "type", selector: "#vat", text: "XX811223344"'
ref='{action: "type", selector: "#ref", text: "ORDER7781"'
for engine in chromium firefox; do
    submit "${engine}" unlocked "[${named}, {action: \"click\", selector: \"#business\"}, ${vat}}, {action: \"click\", selector: \"#has\"}, ${ref}}, ${rest}]" /order
    submit "${engine}" disabled "[${named}, ${vat}, timeout_ms: 15000}, ${rest}]" /order
    submit "${engine}" readonly "[${named}, ${ref}, timeout_ms: 15000}, ${rest}]" /order
    submit "${engine}" locked-driven "[${named}, ${vat}, human: false, timeout_ms: 6000}, ${rest}]" /order
done

for engine in chromium firefox; do
    if collect "${engine}" unlocked /order; then
        equal "D1 ${engine}: the unlocked fields hold what was typed" "$(last_of values | jq -cS .)" \
            '{"name":"Ada Example","ref":"ORDER7781","vat":"XX811223344"}'
        after
    fi
    for one in disabled:vat:XX811223344 readonly:ref:ORDER7781; do
        IFS=: read -r case_name field text <<< "${one}"
        collect "${engine}" "${case_name}" /order || continue
        now="$(last_of values)"
        if ran 2; then
            if [ "$(jq -r .name <<< "${now}")" = '' ]; then
                fail "${RUN_ID}: the name was typed first" "${RECORD}"
            elif [ "$(ok_of 2)" != true ] || [ "$(jq -r ".${field}" <<< "${now}")" = "${text}" ]; then
                pass "D2 ${engine} ${case_name}: a type that says ok put the text into its field"
            else
                fail "D2 ${engine} ${case_name}: a type that says ok put the text into its field" "ok after $(ms_of 2) ms; the fields hold ${now}"
            fi
            equal "D3 ${engine} ${case_name}: no other field got any of it" "$(jq -cS "del(.${field})" <<< "${now}")" \
                "$(jq -ncS --arg f "${field}" '{name: "Ada Example", vat: "", ref: ""} | del(.[$f])')"
            note "${engine} ${case_name}: ok=$(ok_of 2) '$(err_of 2)'; fields ${now}; keys went to $(jq -c '[.[] | select(.what == "keys") | .data]' <<< "${RECORD}")"
        fi
        after
    done
    if collect "${engine}" locked-driven /order; then
        note "${engine} human:false into the disabled field: ok=$(ok_of 2) after $(ms_of 2) ms '$(err_of 2)'; fields $(last_of values)"
    fi
done

finish
