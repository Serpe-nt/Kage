#!/usr/bin/env bash
# try: a print page with a long table, print styles and window.print() at load: each pdf has that page, all rows, the documented paper, also after a second tab
# limit: 15m
# needs: apt:poppler-utils
#
# Four flows, two in each engine, with the persona's own hand. The page is a
# stock report of 260 rows. Its variant auto=1 prints itself as it loads, and so
# does the slip it opens in a second tab; auto=0 is the same page without that
# (the control, which runs first). Each flow: goto, wait for the last row,
# extract, pdf, click the link to the slip (a new tab), pdf, pdf with other
# options, click a button, extract; and the PDF of the final page. The server
# keeps what the pages told it. Every PDF is read with pdftotext and pdfinfo.
set -uo pipefail
source "${QA3}/lib.sh"

command -v pdftotext > /dev/null && command -v pdfinfo > /dev/null || { _bench "no pdftotext or pdfinfo"; exit 3; }

up || exit 3

cat > "${OUT}/site.mjs" << 'JS'
import http from 'node:http';

const log = [];
const head = (title) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="icon" href="data:,">` +
  '<link rel="stylesheet" href="/style.css"></head><body>';

const style = `
body { margin: 24px; font: 15px/1.4 sans-serif; color: #111; background: #fff }
.toolbar { display: flex; gap: 24px; align-items: center; padding: 12px; background: #e8eef5 }
.toolbar button { padding: 8px 20px }
table { width: 100%; border-collapse: collapse }
th, td { border: 1px solid #999; padding: 3px 8px; text-align: left }
thead { display: table-header-group }
tr { break-inside: avoid }
.print-only { display: none }
@media print {
  .screen-only { display: none !important }
  .print-only { display: block }
  body { margin: 0 }
}
`;

const rows = Array.from({ length: 260 }, (_, i) => {
  const n = String(i + 1).padStart(3, '0');
  return `<tr id="row-${n}"><td>ROW${n}</td><td>Spare part for the pump</td><td>${(i % 9) + 1}</td></tr>`;
}).join('\n');

const report = () => `${head('Stock report')}
<div class="toolbar screen-only"><span>SCREENONLY</span>
<a id="slip" href="#" target="_blank">Open the delivery slip</a>
<button id="ack" type="button">I have read it</button></div>
<main><h1>Stock report</h1>
<p>All the spare parts in the store, one line each.</p>
<p class="print-only">PRINTEDONLY copy for the store room.</p>
<p id="stamp"></p>
<table><thead><tr><th>Number</th><th>Part</th><th>Count</th></tr></thead><tbody>
${rows}
</tbody></table>
<p>ENDOFREPORT</p></main>
<ol id="record" class="screen-only"></ol>
<script src="/report.js"></script></body></html>`;

const reportScript = `
const query = new URLSearchParams(location.search);
const e = query.get('e');
const auto = query.get('auto');
const slip = document.getElementById('slip');
slip.href = '/slip?e=' + e + '&auto=' + auto;
function tell(what, more) {
  navigator.sendBeacon('/heard', JSON.stringify(Object.assign({ e, auto, page: 'report', what }, more)));
  const item = document.createElement('li');
  item.textContent = what;
  document.getElementById('record').append(item);
}
addEventListener('beforeprint', () => {
  document.getElementById('stamp').textContent = 'STAMPED as it was printed.';
  tell('beforeprint');
});
addEventListener('afterprint', () => {
  document.getElementById('stamp').textContent = '';
  tell('afterprint');
});
addEventListener('storage', (event) => {
  if (event.key !== 'slip-' + e + '-' + auto || document.getElementById('slip-open')) return;
  const mark = document.createElement('p');
  mark.id = 'slip-open';
  mark.className = 'screen-only';
  mark.textContent = 'The slip is open in its own tab.';
  document.querySelector('.toolbar').after(mark);
  tell('slip-open');
});
document.getElementById('ack').addEventListener('click', (event) => {
  tell('ack', {
    trusted: event.isTrusted,
    toolbar: getComputedStyle(document.querySelector('.toolbar')).display,
    print: matchMedia('print').matches,
  });
});
addEventListener('load', () => {
  tell('load');
  if (auto === '1') {
    tell('print-called');
    window.print();
    tell('print-returned');
  }
});
`;

const slipPage = () => `${head('Delivery slip')}
<main><h1>Delivery slip</h1><p>SLIPONLY: one parcel, to be signed at the door.</p></main>
<script src="/slip.js"></script></body></html>`;

const slipScript = `
const query = new URLSearchParams(location.search);
const e = query.get('e');
const auto = query.get('auto');
const tell = (what) => navigator.sendBeacon('/heard', JSON.stringify({ e, auto, page: 'slip', what }));
addEventListener('load', () => {
  localStorage.setItem('slip-' + e + '-' + auto, String(Date.now()));
  tell('load');
  if (auto === '1') {
    tell('print-called');
    window.print();
    tell('print-returned');
  }
});
`;

http.createServer((request, response) => {
  const url = new URL(request.url, 'http://try-a.test');
  let body = '';
  request.on('data', (part) => { body += part; });
  request.on('end', () => {
    const send = (type, text) => {
      response.writeHead(200, { 'content-type': type + '; charset=utf-8', 'cache-control': 'no-store' });
      response.end(text);
    };
    if (url.pathname === '/__log') return send('application/json', JSON.stringify(log));
    if (url.pathname === '/heard') {
      log.push({ method: request.method, path: url.pathname, ...JSON.parse(body) });
      response.writeHead(204).end();
      return;
    }
    log.push({ method: request.method, path: url.pathname, e: url.searchParams.get('e'), auto: url.searchParams.get('auto') });
    if (url.pathname === '/report') return send('text/html', report());
    if (url.pathname === '/report.js') return send('text/javascript', reportScript);
    if (url.pathname === '/slip') return send('text/html', slipPage());
    if (url.pathname === '/slip.js') return send('text/javascript', slipScript);
    if (url.pathname === '/style.css') return send('text/css', style);
    response.writeHead(404).end();
  });
}).listen(80, () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3

record() { get http://try-a.test/__log; }
# heard <engine> <auto> <page> <what>: how often that page told of that.
heard() { record | jq --arg e "$1" --arg a "$2" --arg p "$3" --arg w "$4" '[.[] | select(.e == $e and .auto == $a and .page == $p and .what == $w)] | length'; }
# pages <engine> <auto> <path>: how often the server was asked for that page.
pages() { record | jq --arg e "$1" --arg a "$2" --arg p "$3" '[.[] | select(.e == $e and .auto == $a and .path == $p)] | length'; }
told() { record | jq -r --arg e "$1" --arg a "$2" '[.[] | select(.e == $e and .auto == $a) | if .what then "\(.page):\(.what)" else .path end] | join(" ")'; }

# papers <file>: the paper of its pages, each kind once.
papers() {
    pdfinfo -f 1 -l 500 "$1" 2> /dev/null | awk '
        function near(a, b) { return a > b - 3 && a < b + 3 }
        /^Page +[0-9]+ size:/ {
            w = $4; h = $6; p = "other-" w "x" h
            if (near(w, 612) && near(h, 792)) p = "letter"
            if (near(w, 792) && near(h, 612)) p = "letter-landscape"
            if (near(w, 595) && near(h, 842)) p = "a4"
            if (near(w, 842) && near(h, 595)) p = "a4-landscape"
            print p
        }' | sort -u | paste -sd, -
}

# read_result <step index> <label>: the result that item names, in BODY.
read_result() {
    local id
    id="$(value ".items[$1].request_id // empty" "${ITEMS}")"
    if [ -z "${id}" ]; then BODY='{}'; fail "$2: the item names a result" "$(jq -c ".items[$1]" <<< "${ITEMS}" | head -c 1500)"; return 1; fi
    call GET "/v1/results/${id}"
    if [ "${STATUS}" != 200 ]; then fail "$2: its result can be read" "expected: HTTP 200"$'\n'"got: HTTP ${STATUS} ${BODY}"; return 1; fi
}

short_result() { jq -c '{outcome, reason, artifacts, missing, side_effects, capture_notes, persona: (.persona | {engine, claimed_os, country})}' <<< "${BODY}"; }

# a_pdf <label> <engine> <wanted paper> <note: yes|no|any>: of the result in BODY.
a_pdf() {
    local label="$1" e="$2" wanted="$3" note_wanted="$4" id file text found missing count pages
    # Only the last page's result is documented clearly to name them; what a
    # step's result says is noted.
    case "${label}" in
    *"final page"*) check "${label}: the result names the print's events" \
        '.side_effects | (index("beforeprint") != null and index("afterprint") != null)' "$(short_result)" ;;
    *) note "${label}: its result names these events of the print: $(value '.side_effects | join(",")')" ;;
    esac
    case "${note_wanted}" in
    yes) check "${label}: capture_notes says an option was not followed" \
        '[.capture_notes[] | select(.capture == "pdf") | .kind] == ["options_ignored"]' "$(short_result)" ;;
    no) check "${label}: no capture_notes about the pdf" '[.capture_notes[] | select(.capture == "pdf")] == []' "$(short_result)" ;;
    esac
    id="$(value '.artifacts.pdf // empty')"
    if [ -z "${id}" ]; then fail "${label}: the result has a PDF" "$(short_result)"; return 0; fi
    file="${OUT}/${label//[^a-z0-9]/-}.pdf"
    curl --silent --max-time 60 --output "${file}" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}"
    equal "${label}: the artifact is a PDF" "$(head -c 5 "${file}")" "%PDF-"
    text="$(pdftotext "${file}" - 2> /dev/null | tr -d ' ')"
    found="$(grep -oE 'ROW[0-9]{3}' <<< "${text}")"
    count="$(sort -u <<< "${found}" | grep -c ROW)"
    missing="$(comm -23 <(seq -f 'ROW%03g' 1 260) <(sort -u <<< "${found}") | head -n 12 | paste -sd' ' -)"
    equal "${label}: all 260 rows are in the PDF (the first missing: ${missing:-none})" "${count}" 260
    equal "${label}: no row is in it twice" "$(sort <<< "${found}" | uniq -d | head -n 5 | paste -sd' ' -)" ""
    equal "${label}: it is the report to its end, with the print styles and what beforeprint wrote" \
        "$(for one in ENDOFREPORT PRINTEDONLY STAMPED SCREENONLY SLIPONLY; do grep -q "${one}" <<< "${text}" && printf '%s ' "${one}"; done)" \
        "ENDOFREPORT PRINTEDONLY STAMPED "
    pages="$(pdfinfo "${file}" 2> /dev/null | awk '/^Pages:/ { print $2 }')"
    equal "${label}: it has many pages (${pages:-none})" "$([ "${pages:-0}" -ge 4 ] && echo yes)" yes
    equal "${label}: every page is on the documented paper" "$(papers "${file}")" "${wanted}"
}

# --- one flow ----------------------------------------------------------------
flow() {
    local e="$1" auto="$2" tag step index claimed country own note_default
    tag="${e}/$([ "${auto}" = 1 ] && echo prints-at-load || echo control)"
    echo "==> ${tag}"
    job "$(jq -cn --arg e "${e}" --arg url "http://try-a.test/report?e=${e}&auto=${auto}" '{
        type: "flow", level: 3, max_retries: 0, timeout_ms: 150000, persona: {engines: [$e]},
        include: ["dom", "pdf"],
        actions: [
            {action: "goto", url: $url, timeout_ms: 45000},
            {action: "wait_for", selector: "#row-260", timeout_ms: 20000},
            {action: "extract", include: ["dom"]},
            {action: "pdf", timeout_ms: 60000},
            {action: "click", selector: "#slip", timeout_ms: 20000},
            {action: "wait_for", selector: "#slip-open", timeout_ms: 20000},
            {action: "wait_for", ms: 3000},
            {action: "pdf", timeout_ms: 60000},
            {action: "pdf", options: {format: "letter", landscape: true}, timeout_ms: 60000},
            {action: "click", selector: "#ack", timeout_ms: 20000},
            {action: "extract", include: ["dom"]}]}')"
    if [ -z "${JOB}" ]; then fail "${tag}: the flow is accepted" "HTTP ${STATUS} ${BODY}"; return 0; fi
    job_end "${JOB}" 170
    local job_body="${BODY}"
    call GET "/v1/jobs/${JOB}/items"
    ITEMS="${BODY}"
    note "${tag}: steps: $(value '[.items[] | select(.step.action != "final") | "\(.step.action)=\(.step.ok)\(if .step.error then " (" + .step.error + ")" else "" end)"] | join("; ")' "${ITEMS}")"
    note "${tag}: the pages told: $(told "${e}" "${auto}")"
    check "${tag}: the job succeeded and every step is ok" \
        '(.items | length) == 12 and ([.items[:-1][].step.ok] | all(. == true))' \
        "$(jq -c '{items: [.items[] | {seq, state, error, outcome, step}]}' <<< "${ITEMS}")"
    equal "${tag}: the job's state" "$(value .state "${job_body}")" succeeded
    [ "$(value .state "${job_body}")" = succeeded ] || note "${tag}: the job: $(head -c 800 <<< "${job_body}")"

    equal "${tag}: the server was asked for the report once" "$(pages "${e}" "${auto}" /report)" 1
    equal "${tag}: the report loaded" "$([ "$(heard "${e}" "${auto}" report load)" -ge 1 ] && echo yes)" yes
    if [ "${auto}" = 1 ]; then
        equal "${tag}: the report called window.print() as it loaded" "$(heard "${e}" "${auto}" report print-called)" 1
        note "${tag}: print() returned: report $(heard "${e}" "${auto}" report print-returned), slip $(heard "${e}" "${auto}" slip print-returned)"
    fi

    # The page's extract before any pdf step.
    if [ "$(value '.items[2].step.ok' "${ITEMS}")" = true ] && read_result 2 "${tag}: the first extract"; then
        check "${tag}: the extract holds the report with its first and last row" \
            '.outcome == "ok" and .first and .last' \
            "$(jq -c '(.dom_html // "") as $d | {outcome, reason, first: ($d | contains("ROW001")), last: ($d | contains("ROW260")), start: $d[0:600]}' <<< "${BODY}")"
    fi

    # The final page: who did it, and the paper this persona is documented to have.
    claimed=''
    country=''
    equal "${tag}: the last item is the final page" "$(value '.items[11].step.action' "${ITEMS}")" final
    if read_result 11 "${tag}: the final page"; then
        check "${tag}: the final page is ok, done once, by ${e}" \
            ".outcome == \"ok\" and ([.attempts[].engine] == [\"${e}\"])" "$(jq -c '{outcome, reason, attempts}' <<< "${BODY}")"
        claimed="$(value '.persona.claimed_os // empty')"
        country="$(value '.persona.country // empty')"
    fi
    note_default=no
    if [ "${e}" = chromium ]; then
        own=a4
    else
        own=letter
        # The letter countries are the engine's table (paperOf, launch-plan.ts).
        if [ "${claimed}" = linux ]; then
            case " BZ CA CL CO CR GT MX NI PA PH PR SV US VE " in *" ${country} "*) ;; *) own=a4 ;; esac
        fi
        # a4 is what is asked by default: a note only where the paper differs.
        # (On a4 the OpenAPI text promises a note all the same: F554, known.)
        if [ "${own}" = letter ]; then note_default=yes; else note_default=any; fi
        note "${tag}: the persona claims ${claimed:-?}, ${country:-?}: its paper is ${own}"
    fi

    for step in "3 the first pdf" "7 the pdf after the second tab" "8 the pdf asked as letter landscape"; do
        index="${step%% *}"
        local label="${tag} ${step#* }"
        if [ "$(value ".items[${index}].step.ok" "${ITEMS}")" != true ]; then
            skip "${label}: the step did not succeed (see the steps above)"
            continue
        fi
        read_result "${index}" "${label}" || continue
        if [ "${index}" != 8 ]; then
            a_pdf "${label}" "${e}" "${own}" "${note_default}"
        elif [ "${e}" = chromium ]; then
            a_pdf "${label}" "${e}" letter-landscape no
        else
            a_pdf "${label}" "${e}" "${own}" yes
        fi
    done
    if read_result 11 "${tag} the final page's pdf"; then
        a_pdf "${tag} the final page's pdf" "${e}" "${own}" "${note_default}"
    fi

    # The page's own record, as the last step read it.
    if [ "$(value '.items[10].step.ok' "${ITEMS}")" = true ] && read_result 10 "${tag}: the last extract"; then
        local kept
        kept="$(jq -r '.dom_html // "" | capture("<ol id=\"record\"[^>]*>(?<r>.*?)</ol>") | .r | gsub("</li><li>"; " ") | gsub("</?li>"; "")' <<< "${BODY}")"
        note "${tag}: the page's record: ${kept:-none}"
        equal "${tag}: the page's record holds the click on the button" "$(grep -qw ack <<< "${kept}" && echo yes)" yes
    fi

    # The second tab, and the page's input after all the printing.
    if [ "$(value '.items[4].step.ok' "${ITEMS}")" = true ]; then
        check "${tag}: the click on the link names the tab it opened" \
            '.opened_tabs | length == 1 and (.[0] | contains("/slip?"))' "$(jq -c '.items[4].step' <<< "${ITEMS}")"
        equal "${tag}: the slip was asked for once and loaded once" "$(pages "${e}" "${auto}" /slip) $(heard "${e}" "${auto}" slip load)" "1 1"
    else
        skip "${tag}: the tab: the click did not succeed"
    fi
    if [ "$(value '.items[9].step.ok' "${ITEMS}")" = true ]; then
        equal "${tag}: the button heard one click, trusted, on the page shown for the screen again" \
            "$(record | jq -c --arg e "${e}" --arg a "${auto}" '[.[] | select(.e == $e and .auto == $a and .what == "ack") | [.trusted, .toolbar, .print]]')" \
            '[[true,"flex",false]]'
        local before
        before="$(heard "${e}" "${auto}" report beforeprint)"
        # Four PDFs, and the page's own print where it prints at load.
        equal "${tag}: the page heard beforeprint for every print, $((4 + auto)) (heard ${before}, after $(heard "${e}" "${auto}" report afterprint) afterprint)" \
            "$([ "${before}" -ge $((4 + auto)) ] && echo yes)" yes
    else
        skip "${tag}: the button: its click did not succeed"
    fi
}

for engine in chromium firefox; do
    flow "${engine}" 0
    flow "${engine}" 1
done
finish
