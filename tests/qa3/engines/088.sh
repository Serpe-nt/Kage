#!/usr/bin/env bash
# try: a select by hand past a separator, hidden or greyed-out entries, in a list that is always open, and on a greyed-out select
# limit: 25m
#
# An order form as a shop has it, one field to choose per flow: the visitor writes a note, chooses, presses
# "Send order". The page notes every input, change, key, press on the button and submit, and tells its server.
#   control   an ordinary select
#   sep       a country list with a line of dashes (a disabled option) between
#   hidden    a list with an option the shop has hidden
#   group     a list whose first group of days is disabled
#   multiple  a list where several may be chosen
#   sized     a list that shows six rows (size="6")
#   disabled  a select that is greyed out until something else is chosen
# Expected: `ok` only where the asked option is the chosen one, and the server gets it; on the greyed-out
# select a failed step that changes and sends nothing.
set -uo pipefail
source "${QA3}/lib.sh"

cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';

const options = (list) => list.map(([value, text, more = '']) => `<option value="${value}"${more}>${text}</option>`).join('');
const select = (id, label, inner, more = '') =>
  `<p><label for="${id}">${label}</label><select id="${id}" name="${id}"${more}>${inner}</select></p>`;

const FIELDS = {
  control: select('month', 'Delivery month', options([['', 'Choose a month'], ['1', 'January'], ['2', 'February'],
    ['3', 'March'], ['4', 'April'], ['5', 'May'], ['6', 'June']])),
  sep: select('country', 'Country', options([['', 'Choose a country'], ['us', 'United States'], ['gb', 'United Kingdom'],
    ['-', '──────────', ' disabled'], ['at', 'Austria'], ['be', 'Belgium'], ['dk', 'Denmark'], ['fr', 'France'],
    ['de', 'Germany'], ['nl', 'Netherlands'], ['se', 'Sweden']])),
  hidden: select('ship', 'Ship to', options([['', 'Choose a country'], ['at', 'Austria'], ['be', 'Belgium', ' hidden'],
    ['dk', 'Denmark'], ['fr', 'France'], ['de', 'Germany'], ['nl', 'Netherlands']])),
  group: select('day', 'Delivery day', `<option value="">Choose a day</option>
    <optgroup label="This week (full)" disabled>${options([['mon', 'Monday'], ['tue', 'Tuesday']])}</optgroup>
    <optgroup label="Next week">${options([['wed', 'Wednesday'], ['thu', 'Thursday'], ['fri', 'Friday'], ['sat', 'Saturday']])}</optgroup>`),
  multiple: select('extras', 'Extras', options([['gift', 'Gift wrapping'], ['card', 'Greeting card'], ['bag', 'Paper bag'],
    ['ribbon', 'Ribbon'], ['box', 'Box'], ['seal', 'Wax seal'], ['tag', 'Name tag'], ['note', 'Printed note']]), ' multiple'),
  sized: select('size', 'Size', options([['xs', 'Extra small'], ['s', 'Small'], ['m', 'Medium'], ['l', 'Large'],
    ['xl', 'Extra large'], ['xxl', 'Double extra large'], ['3xl', 'Triple extra large'], ['4xl', 'Four extra large']]), ' size="6"'),
  disabled: select('city', 'Pick-up point (choose a country first)', options([['', 'No country chosen yet'],
    ['vie', 'Vienna'], ['gra', 'Graz'], ['lnz', 'Linz']]), ' disabled'),
};

const STYLE = 'body { font-family: sans-serif; max-width: 34rem; margin: 2rem auto } label { display: block } '
  + 'input, select { width: 18rem; padding: .3rem; font-size: 16px } button { padding: .5rem 1.5rem } #record { font-size: 11px }';

const SCRIPT = `
const record = document.getElementById('record');
let n = 0;
function heard(...what) {
  n += 1;
  const line = document.createElement('li');
  line.textContent = JSON.stringify(what);
  record.append(line);
  fetch('/heard' + location.search, { method: 'POST', body: JSON.stringify({ n, what }), keepalive: true }).catch(() => {});
}
const held = (list) => Array.from(list.selectedOptions, (option) => option.value).join('+');
const name = (at) => (at && (at.id || at.localName)) || 'nothing';
for (const list of document.querySelectorAll('select')) heard('loaded', list.id, held(list));
for (const type of ['input', 'change']) {
  addEventListener(type, (event) => {
    if (event.target.localName === 'select') heard(type, event.target.id, held(event.target));
  }, true);
}
addEventListener('keydown', (event) => heard('keydown', event.key, name(document.activeElement)), true);
addEventListener('pointerdown', (event) => heard('pointerdown', name(event.target)), true);
document.querySelector('form').addEventListener('submit', () => heard('submit'));
`;

const page = (title, body, script = '') => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<link rel="stylesheet" href="/style.css"></head><body>${body}${script}</body></html>`;

const log = [];
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const send = (status, type, text = '') => {
        res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
        res.end(text);
      };
      const body = Buffer.concat(chunks).toString('utf8');
      const c = url.searchParams.get('c') ?? '';
      const e = url.searchParams.get('e') ?? '';
      const html = 'text/html; charset=utf-8';
      if (url.pathname === '/record') return send(200, 'application/json', JSON.stringify(log));
      if (url.pathname === '/heard') {
        log.push({ c, e, path: '/heard', ...JSON.parse(body) });
        return send(204, 'text/plain');
      }
      if (url.pathname === '/send' && req.method === 'POST') {
        log.push({ c, e, path: '/send', form: [...new URLSearchParams(body)] });
        return send(200, html, page('Order kept', '<h1>Thank you</h1><p id="thanks">Your order was kept, we will write soon.</p>'));
      }
      if (url.pathname === '/form' && FIELDS[c]) {
        return send(200, html, page('Your order', `<h1>Your order</h1><p>A few details and the parcel is on its way.</p>
<form method="post" action="/send?c=${c}&amp;e=${e}">
<p><label for="note">Note for the packer</label><input id="note" name="note" type="text" autocomplete="off"></p>
${FIELDS[c]}
<p><button id="send" type="submit">Send order</button></p>
</form><ol id="record"></ol>`, '<script src="/page.js"></script>'));
      }
      if (url.pathname === '/page.js') return send(200, 'text/javascript', SCRIPT);
      if (url.pathname === '/style.css') return send(200, 'text/css', STYLE);
      return send(url.pathname === '/favicon.ico' ? 204 : 404, 'text/plain');
    });
  })
  .listen(80, () => console.log('listening'));
EOF

up || exit 3
serve try-a.test "${OUT}/site.mjs" || exit 3
BASE=http://try-a.test

declare -A FIELD=([control]=month [sep]=country [hidden]=ship [group]=day [multiple]=extras [sized]=size [disabled]=city)
declare -A WANT=([control]=3 [sep]=be [hidden]=dk [group]=wed [multiple]=gift [sized]=xs [disabled]=gra)

flow_of() { # <case> <engine>
    jq -nc --arg url "${BASE}/form?c=$1&e=$2" --arg e "$2" --arg selector "#${FIELD[$1]}" --arg value "${WANT[$1]}" '
    {type: "flow", level: 3, persona: {engines: [$e]}, timeout_ms: 180000, behavior: {dwell_ms: 2500}, actions: [
        {action: "goto", url: $url},
        {action: "type", selector: "#note", text: "two please"},
        {action: "select", selector: $selector, value: $value},
        {action: "wait_for", ms: 1500},
        {action: "click", selector: "#send", timeout_ms: 10000},
        {action: "wait_for", selector: "#thanks", timeout_ms: 10000}
    ]}'
}

# judge <case> <engine> <job id>
judge() {
    local c="$1" e="$2" id="$3" field="${FIELD[$1]}" want="${WANT[$1]}" who="$2 $1"
    local before="${_failed}" items all heard sends ok error held
    job_end "${id}" 420
    call GET "/v1/jobs/${id}/items?limit=20"
    items="${BODY}"
    printf '%s\n' "${items}" > "${OUT}/${e}-${c}-items.json"
    all="$(get "${BASE}/record")"
    heard="$(jq -c --arg c "${c}" --arg e "${e}" '[.[] | select(.c == $c and .e == $e and .path == "/heard")] | sort_by(.n) | map(.what)' <<< "${all}")"
    sends="$(jq -c --arg c "${c}" --arg e "${e}" '[.[] | select(.c == $c and .e == $e and .path == "/send") | .form]' <<< "${all}")"
    printf '%s\n' "{\"heard\":${heard:-null},\"sends\":${sends:-null}}" > "${OUT}/${e}-${c}-record.json"

    # First: the page came and was heard from, the field was typed in, the select step ran.
    if [ "$(jq --arg f "${field}" 'any(.[]; .[0] == "loaded" and .[1] == $f)' <<< "${heard}" 2> /dev/null)" != true ] ||
        [ "$(value '.items[0].step.ok == true and .items[1].step.ok == true and .items[2].step.action == "select" and (.items[2].step.ok | type) == "boolean"' "${items}")" != true ]; then
        fail "${who}: the form came and the select step ran" \
            "steps: $(jq -c '[.items[] | [.seq, .step.action, .step.ok, .step.error]]' <<< "${items}" 2> /dev/null)"$'\n'"record: ${heard}"$'\n'"HTTP ${STATUS} ${items}"
        return
    fi
    pass "${who}: the form came and the select step ran"
    check "${who}: one attempt, by that browser" "[.items[-1].result.attempts[].engine] == [\"${e}\"]" "${items}"

    ok="$(value '.items[2].step.ok' "${items}")"
    error="$(value '.items[2].step.error // ""' "${items}")"
    # What the page holds now: the last word of that field.
    held="$(jq -r --arg f "${field}" '[.[] | select((.[0] == "loaded" or .[0] == "input" or .[0] == "change") and .[1] == $f) | .[2]] | last' <<< "${heard}")"
    note "${who}: the step said ok=${ok} ${error}; asked '${want}', the page holds '${held}'"
    note "${who}: heard of the field: $(jq -c --arg f "${field}" '[.[] | select((.[0] == "input" or .[0] == "change") and .[1] == $f) | "\(.[0]) \(.[2])"]' <<< "${heard}")"
    note "${who}: keys after the note: $(jq -c '[.[] | select(.[0] == "keydown" and (.[1] | length) > 1 and .[1] != "Shift") | "\(.[1]) at \(.[2])"]' <<< "${heard}")"
    note "${who}: the server got: ${sends}"

    check "${who}: the select step sent no form (only the click on Send does)" \
        '(map(. == ["pointerdown","send"]) | index(true)) as $click | (if $click == null then . else .[:$click] end) | all(.[0] != "submit")' "${heard}"

    if [ "${c}" = disabled ]; then
        equal "${who}: the step on a greyed-out select is not ok" "${ok}" false
        check "${who}: the page heard no input and no change of it" \
            '[.[] | select((.[0] == "input" or .[0] == "change") and .[1] == "city")] == []' "${heard}"
    else
        equal "${who}: the step is ok" "${ok}" true
        equal "${who}: the asked option, and it alone, is the chosen one" "${held}" "${want}"
        if [ "${c}" = control ]; then
            check "${who}: the page heard one input and one change, with the value" \
                "[.[] | select((.[0] == \"input\" or .[0] == \"change\") and .[1] == \"month\")] == [[\"input\",\"month\",\"3\"],[\"change\",\"month\",\"3\"]]" "${heard}"
        fi
        if [ "${ok}" = true ]; then
            check "${who}: the server got one order, with the asked option and the note" \
                "length == 1 and [.[0][] | select(.[0] == \"${field}\") | .[1]] == [\"${want}\"] and [.[0][] | select(.[0] == \"note\") | .[1]] == [\"two please\"]" "${sends}"
        else
            skip "${who}: what the server got: the flow ended at the select"
        fi
    fi

    if [ "${_failed}" -gt "${before}" ]; then
        echo "     -- ${who}: steps [seq, action, ok, error]"
        jq -c '.items[] | [.seq, .step.action, .step.ok, .step.error]' <<< "${items}" 2> /dev/null
        echo "     -- ${who}: what the page heard"
        jq -c '.[]' <<< "${heard}" 2> /dev/null | head -n 60
    fi
}

# One case after the other, each in both browsers side by side.
for c in control sep hidden group multiple sized disabled; do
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
