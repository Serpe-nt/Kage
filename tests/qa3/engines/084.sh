#!/usr/bin/env bash
# try: fifty requests in a row per persona (visits, flows with popups, files, PDFs, forms): nothing left in the sidecars, nothing slower
# limit: 40m
# needs: apt:libnss3-tools
#
# Two sessions, one with a Chrome persona and one with a Firefox persona, side
# by side, each one request after the other: ten rounds of a visit, a flow with
# two tabs its page opens, a fetch of a file, a fetch with a PDF and a flow with
# a form, a screenshot and a click on a download link. Each sidecar is looked at
# from outside before the first request, after rounds 1, 5 and 10, and once
# its browser was closed for being idle (processes, X servers, open files, /tmp,
# saved files, memory). Every page says once every 1.5 s that it is still there.
#
# https with a CA of the try's own (as 076): over plain http Chrome may hold a
# file for a person to allow (`download_held`, spec §10.2).
set -uo pipefail
source "${QA3}/lib.sh"

ROUNDS=10
SHOP=https://try-a.test
tmp="$(mktemp --directory)" # keys stay here, never in OUT

# --- a CA and a certificate for try-a.test --------------------------------
(
    cd "${tmp}" || exit 1
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -subj "/CN=Try Root" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" &&
        openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=try-a.test" &&
        printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:try-a.test\n' > leaf.ext &&
        openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 30 -sha256 -extfile leaf.ext &&
        chmod 644 ca.pem
) > /dev/null 2>&1 || { echo "BENCH the certificates were not made"; exit 3; }

printf 'services:\n  kage:\n    environment:\n      KAGE__HTTP__CA_FILE: /run/qa/ca.pem\n    volumes:\n      - %s/ca.pem:/run/qa/ca.pem:ro\n' "${tmp}" > "${tmp}/ca.yaml"

# --- the site -------------------------------------------------------------
{
    echo "const KEY = \`$(cat "${tmp}/leaf.key")\`;"
    echo "const CERT = \`$(cat "${tmp}/leaf.pem")\`;"
    cat << 'JS'
import https from 'node:https';

const css = `body{font:16px sans-serif;margin:2rem}main{max-width:40rem}input,button,a.button{font-size:1rem;padding:.4rem .7rem}
a.button{display:inline-block;border:1px solid #444;text-decoration:none}table{border-collapse:collapse}td,th{border:1px solid #999;padding:.3rem .8rem}`;

// Every page says that it is there, at once and then every 1.5 s.
const js = `(() => {
  const id = document.body.dataset.page;
  const tag = id.split('-')[1];
  const beat = () => fetch('/beat?id=' + id, { cache: 'no-store' }).catch(() => {});
  beat();
  setInterval(beat, 1500);
  const say = (text) => { const p = document.createElement('p'); p.id = 'said'; p.textContent = text; document.querySelector('main').append(p); };
  const on = (name, run) => document.getElementById(name)?.addEventListener('click', run);
  on('open', () => window.open('/child?t=' + tag + '&w=b'));
  on('after', (e) => say('noted trusted=' + e.isTrusted));
  on('again', (e) => say('closed trusted=' + e.isTrusted));
})();`;

const page = (title, id, body) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/site.css"></head>
<body data-page="${id}"><main><h1>${title}</h1>${body}</main><script src="/site.js"></script></body></html>`;

const rows = Array.from({ length: 30 }, (_, i) => `<tr><td>Lamp shade no. ${i + 1}</td><td>${i + 3} EUR</td></tr>`).join('');

const pages = {
  '/visit': (t) => page(`Visit ${t}`, `visit-${t}`, `<p>Notes of the day, entry ${t}. A short text about oak lamps and their shades.</p><p>The workshop opens at nine.</p>`),
  '/pop': (t) => page(`Offers ${t}`, `pop-${t}`, `<p>Two more pages belong to this offer: the terms and the size table.</p>
<p><a id="blank" href="/child?t=${t}&w=a" target="_blank" rel="noopener">Open the terms in a new tab</a></p>
<p><button id="open" type="button">Show the size table</button></p>
<p><button id="after" type="button">Noted</button></p>`),
  '/child': (t, w) => page(`Terms and sizes ${t} ${w}`, `child${w}-${t}`, `<p>The terms and the sizes of entry ${t}, part ${w}.</p>`),
  '/print': (t) => page(`Invoice ${t}`, `print-${t}`, `<p>Invoice ${t} for thirty shades.</p><table><tr><th>Item</th><th>Price</th></tr>${rows}</table>`),
  '/form': (t) => page(`Order ${t}`, `form-${t}`, `<p>Name the lamp you would like.</p>
<form method="post" action="/sent?t=${t}"><p><label>Lamp <input id="word" name="word"></label></p>
<p><button id="send" type="submit">Send the order</button></p></form>`),
  '/done': (t) => page(`Sent ${t}`, `done-${t}`, `<p id="done">Thank you, order ${t} was noted.</p>
<p><a id="get" class="button" href="/file?t=${t}&k=click" download>Save the receipt</a></p>
<p><button id="again" type="button">Close the note</button></p>`),
};

const send = (res, status, headers, body) => {
  res.writeHead(status, { 'cache-control': 'no-store', 'content-length': Buffer.byteLength(body), ...headers });
  res.end(body);
};

const server = https.createServer({ key: KEY, cert: CERT }, (req, res) => {
  const chunks = [];
  req.on('data', (chunk) => chunks.push(chunk));
  req.on('end', () => {
    const url = new URL(req.url, 'https://try-a.test');
    const t = url.searchParams.get('t') ?? '';
    if (url.pathname === '/beat') {
      console.log(`BEAT ${url.searchParams.get('id')} ${Date.now()}`);
      res.writeHead(204, { 'cache-control': 'no-store' });
      res.end();
      return;
    }
    if (url.pathname === '/site.css') return send(res, 200, { 'content-type': 'text/css' }, css);
    if (url.pathname === '/site.js') return send(res, 200, { 'content-type': 'text/javascript; charset=utf-8' }, js);
    const known = url.pathname in pages || url.pathname === '/file' || url.pathname === '/sent';
    if (!known) return send(res, 404, { 'content-type': 'text/plain' }, 'nothing here');
    const sid = /(?:^|; )sid=([A-Za-z0-9-]+)/.exec(req.headers.cookie ?? '')?.[1];
    const w = url.searchParams.get('w') ?? url.searchParams.get('k') ?? '';
    const body = Buffer.concat(chunks).toString('utf8').slice(0, 200);
    console.log(`REQ ${req.method} ${url.pathname} t=${t} w=${w} sid=${sid ?? '-'} body=${body}`);
    if (url.pathname === '/sent') return send(res, 303, { location: `/done?t=${t}` }, '');
    if (url.pathname === '/file') {
      const file = `tag,row\n${t},${w}\n${t},end\n`;
      return send(res, 200, { 'content-type': 'text/csv; charset=utf-8', 'content-disposition': `attachment; filename="report-${t}-${w}.csv"` }, file);
    }
    const headers = { 'content-type': 'text/html; charset=utf-8' };
    if (sid === undefined) headers['set-cookie'] = `sid=first-${t}; Path=/; Max-Age=86400; Secure`;
    send(res, 200, headers, pages[url.pathname](t, w));
  });
});
server.on('tlsClientError', (error) => console.log(`TLSERR ${error.code ?? error.message}`));
server.listen(443, '0.0.0.0', () => console.log('listening'));
JS
} > "${tmp}/site.mjs"

# --- the world ------------------------------------------------------------
# A browser is closed after 45 s without work, so that the try can see what is
# left then. No scheduled self-test, which would open browsers of its own.
up "--overlay=${tmp}/ca.yaml" KAGE__SCHEDULER__CONTEXT_IDLE=45s 'KAGE_E2E_SELFTEST_PAGES=[]' || exit 3
serve try-a.test "${tmp}/site.mjs" || exit 3
if ! sudo env "QA_REPO=${QA_REPO}" bash /scripts/qa/infra/tls/trust.sh "${WORLD}" "${tmp}/ca.pem" > "${OUT}/trust.log" 2>&1 ||
    ! grep --quiet '^chromium .*: 1 CA entry' "${OUT}/trust.log" || ! grep --quiet '^firefox .*: 1 CA entry' "${OUT}/trust.log"; then
    _bench "the personas were not told the CA: $(tail -n 5 "${OUT}/trust.log")"
    exit 3
fi
svc restart browser-chromium browser-firefox > /dev/null 2>&1
both_healthy() { healthy browser-chromium && healthy browser-firefox; }
must until_true 120 "the sidecars are healthy again" both_healthy
must ready 180

ENGINES=(chromium firefox)
declare -A LETTER=([chromium]=c [firefox]=f) HANDLE SESSION CID
for engine in "${ENGINES[@]}"; do
    mkdir -p "${OUT}/${engine}"
    CID[${engine}]="$(dc ps --all --quiet "browser-${engine}" | head -n 1)"
    SESSION[${engine}]="try-${engine}"
    call POST /v1/sessions "{\"id\":\"try-${engine}\",\"persona\":{\"engines\":[\"${engine}\"]}}"
    must expect 201 "${engine}: a session is opened"
    HANDLE[${engine}]="$(value '.persona.id')"
    must equal "${engine}: the session's persona is of that engine" "$(value .persona.engine)" "${engine}"
done

# --- the sidecar, seen from outside ---------------------------------------
# measure <engine> <label>: numbers of that sidecar into <label>.m (name=value),
# its processes into <label>.ps, what /tmp holds into <label>.tmp.
measure() {
    local engine="$1" label="$2" cid="${CID[$1]}" root pid comm cmd state fds out
    local procs=0 zombies=0 xvfb=0 all_fds=0 node_fds=0 xvfb_fds=0 pulse_fds=0
    out="${OUT}/${engine}/${label}"
    root="/proc/$(docker inspect --format '{{.State.Pid}}' "${cid}")/root"
    : > "${out}.ps"
    for pid in $(docker top "${cid}" -eo pid | tail -n +2); do
        comm="$(sudo cat "/proc/${pid}/comm" 2> /dev/null)" || continue
        cmd="$(sudo cat "/proc/${pid}/cmdline" 2> /dev/null | tr '\0' ' ')"
        state="$(sudo sed --quiet 's/^State:[[:space:]]*\(.\).*/\1/p' "/proc/${pid}/status" 2> /dev/null)"
        # Docker's own health check, which comes and goes, is not the sidecar's.
        case "${cmd}" in *healthcheck.js*) continue ;; esac
        case "${comm}" in runc*) continue ;; esac
        if [ -z "${cmd}" ] && [ "${state}" != Z ]; then continue; fi # gone meanwhile
        fds="$(sudo ls "/proc/${pid}/fd" 2> /dev/null | wc -l)"
        procs=$((procs + 1))
        all_fds=$((all_fds + fds))
        if [ "${state}" = Z ]; then zombies=$((zombies + 1)); fi
        case "${comm}" in
        Xvfb) xvfb=$((xvfb + 1)); xvfb_fds=$((xvfb_fds + fds)) ;;
        pulseaudio) pulse_fds=$((pulse_fds + fds)) ;;
        esac
        # By its command line: Node names its main thread as it likes.
        case "${cmd}" in "node dist/main.js"* | */"node dist/main.js"*) node_fds=$((node_fds + fds)) ;; esac
        printf '%s\t%s\t%s\t%s\t%s\n' "${pid}" "${state}" "${fds}" "${comm}" "${cmd:0:160}" >> "${out}.ps"
    done
    sudo find "${root}/tmp/" -mindepth 1 -printf '%P\n' 2> /dev/null > "${out}.tmp"
    {
        echo "procs=${procs}"
        echo "zombies=${zombies}"
        echo "xvfb=${xvfb}"
        echo "fds=${all_fds}"
        echo "node_fds=${node_fds}"
        echo "xvfb_fds=${xvfb_fds}"
        echo "pulse_fds=${pulse_fds}"
        echo "tmp_top=$(grep --count --invert-match / "${out}.tmp")"
        echo "tmp_all=$(wc -l < "${out}.tmp")"
        echo "saved_dirs=$(grep --count --extended-regexp '^kage-downloads-[^/]*$' "${out}.tmp")"
        echo "saved_files=$(sudo find "${root}/tmp/" -path '*kage-downloads-*' -type f 2> /dev/null | wc -l)"
        echo "handed_files=$(sudo find "${root}/var/lib/kage/artifacts/sidecar" -type f 2> /dev/null | wc -l)"
        docker exec "${cid}" cat /sys/fs/cgroup/memory.stat 2> /dev/null |
            awk '$1 == "anon" { a = $2 } $1 == "shmem" { s = $2 } END { printf "anon_mb=%d\nshmem_mb=%d\n", a / 1048576, s / 1048576 }'
    } > "${out}.m"
}
num() { sed --quiet "s/^$3=//p" "${OUT}/$1/$2.m" 2> /dev/null; } # num <engine> <label> <name>

# --- one persona's requests -----------------------------------------------
ms() { date +%s%3N; }
# log_time <engine> <round> <kind> <from> <to>
log_time() { echo "$2 $3 $4 $5" >> "${OUT}/$1/times"; }
# a_fetch <engine> <round> <tag> <kind> <url> <more members>
a_fetch() {
    local engine="$1" from
    from="$(ms)"
    CALL_LIMIT=200 call POST /v1/fetch "{\"url\":\"$5\",\"level\":3,\"session_id\":\"${SESSION[${engine}]}\",$6}"
    log_time "${engine}" "$2" "$4" "${from}" "$(ms)"
    printf '%s' "${BODY}" > "${OUT}/${engine}/$3-$4.json"
    echo "     ${engine} $3 $4: HTTP ${STATUS} $(value '.outcome // .code // ""') ${TOOK}s"
}
# a_flow <engine> <round> <tag> <kind> <actions, a JSON array>
a_flow() {
    local engine="$1" from id state='' end last
    local body
    body="$(jq --null-input --compact-output --arg session "${SESSION[${engine}]}" --argjson actions "$5" \
        '{type: "flow", level: 3, session_id: $session, timeout_ms: 150000, max_retries: 0, behavior: {dwell_ms: 2000}, include: ["dom", "headers"], actions: $actions}')"
    from="$(ms)"
    call POST /v1/jobs "${body}"
    id="$(value '.id // empty')"
    if [ -z "${id}" ]; then
        printf '%s' "${BODY}" > "${OUT}/${engine}/$3-$4.items.json"
        log_time "${engine}" "$2" "$4" "${from}" "$(ms)"
        echo "     ${engine} $3 $4: not accepted: HTTP ${STATUS} ${BODY:0:300}"
        return
    fi
    end=$((SECONDS + 200))
    while [ "${SECONDS}" -lt "${end}" ]; do
        call GET "/v1/jobs/${id}"
        state="$(value .state)"
        case "${state}" in succeeded | partial | failed | cancelled) break ;; esac
        sleep 0.5
    done
    log_time "${engine}" "$2" "$4" "${from}" "$(ms)"
    echo "${state}" > "${OUT}/${engine}/$3-$4.state"
    call GET "/v1/jobs/${id}/items?limit=100"
    printf '%s' "${BODY}" > "${OUT}/${engine}/$3-$4.items.json"
    # The list never carries a document: the page's own result does.
    last="$(value '.items[-1].request_id // empty')"
    : > "${OUT}/${engine}/$3-$4.json"
    if [ -n "${last}" ]; then
        call GET "/v1/results/${last}"
        printf '%s' "${BODY}" > "${OUT}/${engine}/$3-$4.json"
    fi
    echo "     ${engine} $3 $4: ${state}"
}

persona_loop() {
    local engine="$1" l="${LETTER[$1]}" round tag until_s=$((SECONDS + 1500)) artifact
    for round in $(seq 1 "${ROUNDS}"); do
        if [ "${SECONDS}" -ge "${until_s}" ]; then echo "     ${engine}: out of time before round ${round}"; break; fi
        tag="${l}$(printf '%02d' "${round}")"
        a_fetch "${engine}" "${round}" "${tag}" visit "${SHOP}/visit?t=${tag}" \
            '"include":["dom","extract"],"behavior":{"scroll_depth":0,"dwell_ms":2000}'
        a_flow "${engine}" "${round}" "${tag}" popups "$(jq --null-input --compact-output --arg url "${SHOP}/pop?t=${tag}" '[
            {action: "goto", url: $url},
            {action: "click", selector: "#blank"},
            {action: "wait_for", ms: 1500},
            {action: "click", selector: "#open"},
            {action: "wait_for", ms: 1500},
            {action: "click", selector: "#after"},
            {action: "wait_for", selector: "#said", timeout_ms: 10000},
            {action: "extract", include: ["dom"]}]')"
        a_fetch "${engine}" "${round}" "${tag}" file "${SHOP}/file?t=${tag}&k=fetch" '"include":["raw"]'
        a_fetch "${engine}" "${round}" "${tag}" pdf "${SHOP}/print?t=${tag}" \
            '"include":["dom","pdf"],"behavior":{"scroll_depth":0,"dwell_ms":2000}'
        artifact="$(jq --raw-output '.artifacts.pdf // empty' "${OUT}/${engine}/${tag}-pdf.json" 2> /dev/null)"
        if [ -n "${artifact}" ]; then
            curl --silent --max-time 60 --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${artifact}" |
                head -c 4 > "${OUT}/${engine}/${tag}-pdf.head"
        fi
        a_flow "${engine}" "${round}" "${tag}" form "$(jq --null-input --compact-output --arg url "${SHOP}/form?t=${tag}" --arg word "oak lamp" '[
            {action: "goto", url: $url},
            {action: "type", selector: "#word", text: $word},
            {action: "click", selector: "#send"},
            {action: "wait_for", selector: "#done", timeout_ms: 20000},
            {action: "screenshot"},
            {action: "click", selector: "#get"},
            {action: "wait_for", ms: 2000},
            {action: "click", selector: "#again"},
            {action: "wait_for", selector: "#said", timeout_ms: 10000},
            {action: "extract", include: ["dom"]}]')"
        case "${round}" in
        1) sleep 3; measure "${engine}" start ;;
        5) sleep 3; measure "${engine}" middle ;;
        "${ROUNDS}") sleep 3; measure "${engine}" end ;;
        esac
    done
}

declare -A RESTARTS
for engine in "${ENGINES[@]}"; do
    measure "${engine}" before
    RESTARTS[${engine}]="$(restarts "browser-${engine}")"
done

persona_loop chromium &
loop_c=$!
persona_loop firefox &
loop_f=$!
wait "${loop_c}" "${loop_f}"
served try-a.test > "${OUT}/site.log"

# --- left idle: the browsers are closed ------------------------------------
displays_gone() {
    local engine
    for engine in "${ENGINES[@]}"; do
        if docker top "${CID[${engine}]}" -eo pid,comm | grep --quiet Xvfb; then return 1; fi
    done
}
until_true 150 "no X server is left in either sidecar after 45 s without work" displays_gone
sleep 8 # processes on their way out; nothing to wait for by name
for engine in "${ENGINES[@]}"; do measure "${engine}" closed; done
served try-a.test > "${OUT}/site.log" # with whatever still spoke meanwhile
idle_since="$(ms)"

# And the persona goes on after it: a new browser on the old profile.
for engine in "${ENGINES[@]}"; do
    a_fetch "${engine}" 99 "${LETTER[${engine}]}99" visit "${SHOP}/visit?t=${LETTER[${engine}]}99" \
        '"include":["dom"],"behavior":{"scroll_depth":0,"dwell_ms":2000}'
done
served try-a.test > "${OUT}/site-after.log"

# --- the judgement ---------------------------------------------------------
LOG="${OUT}/site.log"
# wrong <group> <tag kind> <what> <got> <expected>: noted when they differ.
wrong() {
    [ "$4" = "$5" ] || printf '%s: %s: expected %s, got %s\n' "$2" "$3" "$5" "${4:-<nothing>}" >> "${OUT}/bad-$1"
}
# verdict <group> <what>: one line for all of them.
verdict() {
    local file="${OUT}/bad-$1"
    if [ ! -s "${file}" ]; then pass "$2"; return; fi
    fail "$2" "$(wc -l < "${file}") differences, the first of them:"$'\n'"$(head -n 14 "${file}")"
}
# raw <engine> <tag> <kind>: what came, and what the site saw of that tag.
raw() {
    echo "     ---- ${1} ${2} ${3}"
    if [ -f "${OUT}/$1/$2-$3.items.json" ]; then
        jq --compact-output '.items[]? | [.seq, .step.action, .step.ok, .step.error, .step.opened_tabs, .outcome, .error]' "${OUT}/$1/$2-$3.items.json" 2> /dev/null | head -n 14
        head -c 300 "${OUT}/$1/$2-$3.items.json"; echo
    fi
    jq --compact-output 'del(.dom_html, .extract.markdown, .headers)' "${OUT}/$1/$2-$3.json" 2> /dev/null | head -c 1500; echo
    grep --extended-regexp "^REQ .* t=$2 " "${LOG}" | head -n 8
}
# asked_for <path> <tag> <w>: how often the site got that.
asked_for() { grep --count --extended-regexp "^REQ [A-Z]+ $1 t=$2 w=$3 " "$4"; }

# who <engine>: the members every result of the persona must have.
who_of() { jq --raw-output '"\(.outcome)|\(.persona.id)|\(.persona.engine)|\([.attempts[].engine] | join(","))"' "$1" 2> /dev/null; }

for engine in "${ENGINES[@]}"; do
    l="${LETTER[${engine}]}"
    expected_who="ok|${HANDLE[${engine}]}|${engine}|${engine}"
    done_count="$(grep --count --extended-regexp '^([1-9]|10) ' "${OUT}/${engine}/times")"
    equal "${engine}: all fifty requests were made" "${done_count}" $((ROUNDS * 5))
    bad=()
    for round in $(seq 1 "${ROUNDS}"); do
        tag="${l}$(printf '%02d' "${round}")"
        dir="${OUT}/${engine}"

        # the visit
        f="${dir}/${tag}-visit.json"
        wrong "${engine}-visit" "${tag}" "outcome, persona, engine of persona and attempts" "$(who_of "${f}")" "${expected_who}"
        wrong "${engine}-visit" "${tag}" "extract.title" "$(jq -r '.extract.title' "${f}" 2> /dev/null)" "Visit ${tag}"
        wrong "${engine}-visit" "${tag}" "the document is its own" "$(jq -r ".dom_html | contains(\"entry ${tag}.\")" "${f}" 2> /dev/null)" true
        wrong "${engine}-visit" "${tag}" "the site was asked" "$(asked_for /visit "${tag}" '' "${LOG}")" 1

        # the flow with two tabs
        items="${dir}/${tag}-popups.items.json"
        g="${engine}-popups"
        wrong "${g}" "${tag}" "job state" "$(cat "${dir}/${tag}-popups.state" 2> /dev/null)" succeeded
        wrong "${g}" "${tag}" "ok of the 8 steps" "$(jq -r '[.items[] | select(.step != null and .step.action != "final") | .step.ok] | "\(length) \(all(. == true))"' "${items}" 2> /dev/null)" "8 true"
        for w in a b; do
            wrong "${g}" "${tag}" "one step names the tab ${w} in opened_tabs" \
                "$(jq -r "[.items[] | select(.step != null) | .step.opened_tabs[]? | select(. == \"${SHOP}/child?t=${tag}&w=${w}\")] | length" "${items}" 2> /dev/null)" 1
            wrong "${g}" "${tag}" "the site was asked for tab ${w}" "$(asked_for /child "${tag}" "${w}" "${LOG}")" 1
        done
        f="${dir}/${tag}-popups.json"
        wrong "${g}" "${tag}" "outcome, persona, engine" "$(who_of "${f}")" "${expected_who}"
        wrong "${g}" "${tag}" "the final page is the flow's own" "$(jq -r .final_url "${f}" 2> /dev/null)" "${SHOP}/pop?t=${tag}"
        wrong "${g}" "${tag}" "the page heard the click after the tabs" "$(jq -r '.dom_html | contains("noted trusted=true")' "${f}" 2> /dev/null)" true

        # the file
        f="${dir}/${tag}-file.json"
        g="${engine}-file"
        wrong "${g}" "${tag}" "outcome, persona, engine" "$(who_of "${f}")" "${expected_who}"
        wrong "${g}" "${tag}" "reason and file name" "$(jq -r '"\(.reason) \(.download.file_name)"' "${f}" 2> /dev/null)" "download report-${tag}-fetch.csv"
        wrong "${g}" "${tag}" "raw_body is that file" "$(jq -r ".raw_body == \"tag,row\\n${tag},fetch\\n${tag},end\\n\"" "${f}" 2> /dev/null)" true
        wrong "${g}" "${tag}" "the site was asked" "$(asked_for /file "${tag}" fetch "${LOG}")" 1

        # the PDF
        f="${dir}/${tag}-pdf.json"
        g="${engine}-pdf"
        wrong "${g}" "${tag}" "outcome, persona, engine" "$(who_of "${f}")" "${expected_who}"
        wrong "${g}" "${tag}" "nothing of the pdf is missing" "$(jq -r '[.missing[]? | select(.what == "pdf") | .reason] | join(",")' "${f}" 2> /dev/null)" ""
        wrong "${g}" "${tag}" "the artifact is a PDF" "$(cat "${dir}/${tag}-pdf.head" 2> /dev/null)" "%PDF"
        wrong "${g}" "${tag}" "the site was asked" "$(asked_for /print "${tag}" '' "${LOG}")" 1

        # the form
        items="${dir}/${tag}-form.items.json"
        g="${engine}-form"
        wrong "${g}" "${tag}" "job state" "$(cat "${dir}/${tag}-form.state" 2> /dev/null)" succeeded
        wrong "${g}" "${tag}" "ok of the 10 steps" "$(jq -r '[.items[] | select(.step != null and .step.action != "final") | .step.ok] | "\(length) \(all(. == true))"' "${items}" 2> /dev/null)" "10 true"
        wrong "${g}" "${tag}" "no step names a tab" "$(jq -r '[.items[] | .step.opened_tabs[]?] | length' "${items}" 2> /dev/null)" 0
        wrong "${g}" "${tag}" "the screenshot step has its picture" "$(jq -r '[.items[] | select(.step.action == "screenshot") | .result.artifacts.screenshot // empty] | length' "${items}" 2> /dev/null)" 1
        f="${dir}/${tag}-form.json"
        wrong "${g}" "${tag}" "outcome, persona, engine" "$(who_of "${f}")" "${expected_who}"
        wrong "${g}" "${tag}" "the page heard the click after the saved file" "$(jq -r '.dom_html | contains("closed trusted=true")' "${f}" 2> /dev/null)" true
        wrong "${g}" "${tag}" "what the site got" "$(grep --extended-regexp "^REQ POST /sent t=${tag} " "${LOG}" | sed 's/.* body=//' | paste -sd ,)" "word=oak+lamp"
        wrong "${g}" "${tag}" "the site was asked for the receipt" "$(asked_for /file "${tag}" click "${LOG}")" 1

        for kind in visit popups file pdf form; do
            if grep --quiet --no-messages "^${tag}:" "${OUT}/bad-${engine}-${kind}"; then bad+=("${tag} ${kind}"); fi
        done
    done
    verdict "${engine}-visit" "${engine}: ten visits, each of its own page, by the session's persona"
    verdict "${engine}-popups" "${engine}: ten flows with two tabs: every step ok, both tabs named, the flow's page kept"
    verdict "${engine}-file" "${engine}: ten files, each its own, asked for once"
    verdict "${engine}-pdf" "${engine}: ten PDFs"
    verdict "${engine}-form" "${engine}: ten forms: the typed text once, the picture, the saved receipt"
    if [ "${#bad[@]}" -gt 0 ]; then
        raw "${engine}" ${bad[0]}
        if [ "${#bad[@]}" -gt 1 ]; then raw "${engine}" ${bad[${#bad[@]} - 1]}; fi
    fi

    # The persona's cookie of the first visit is sent ever after.
    sids="$(grep --extended-regexp "^REQ .* t=${l}[0-9]+ " "${OUT}/site-after.log" | tail -n +2 | sed 's/.* sid=\([^ ]*\) .*/\1/')"
    equal "${engine}: every request after the first carries the first visit's cookie, also after the browser was closed" \
        "$(sort -u <<< "${sids}" | paste -sd ,)" "first-${l}01"
    note "${engine}: cookie values the site got, with counts: $(sort <<< "${sids}" | uniq -c | sed 's/^ *//' | paste -sd ,)"
    wrong "${engine}-after" "${l}99 visit" "outcome, persona, engine" "$(who_of "${OUT}/${engine}/${l}99-visit.json")" "${expected_who}"
    verdict "${engine}-after" "${engine}: the persona reads again after its browser was closed"
done

# --- no page speaks after its time -----------------------------------------
# A tab the page opened is closed when its flow ends; the page of a request may
# live until the next request takes a fresh tab (spec §10.5, §10.6).
declare -A END_OF
for engine in "${ENGINES[@]}"; do
    while read -r round kind from to; do
        END_OF["${LETTER[${engine}]}$(printf '%02d' "${round}") ${kind}"]="${to}"
    done < "${OUT}/${engine}/times"
done
awk '$1 == "BEAT" { last[$2] = $3; n[$2]++ } END { for (id in last) print id, n[id], last[id] }' "${LOG}" | sort > "${OUT}/beats"
note "pages that spoke: $(wc -l < "${OUT}/beats"), of them more than once: $(awk '$2 > 1' "${OUT}/beats" | wc -l)"
equal "the pages' own signal works (more than 40 pages spoke twice)" "$([ "$(awk '$2 > 1' "${OUT}/beats" | wc -l)" -gt 40 ] && echo yes)" yes
# Silence proves something only for a tab that was heard at all.
heard_tabs="$(grep --count '^child' "${OUT}/beats")"
if [ "${heard_tabs}" -ge $((ROUNDS * 4)) ]; then pass "all forty tabs the pages opened were heard"; else not_met "only ${heard_tabs} of the forty tabs the pages opened were heard"; fi
late_tabs='' late_pages=''
while read -r id count last; do
    name="${id%-*}" tag="${id##*-}" after=''
    case "${name}" in
    childa | childb) after="${tag} popups" ;;
    visit) after="${tag} popups" ;;
    pop) after="${tag} file" ;;
    print | form) after="${tag} form" ;;
    done) after="${tag:0:1}$(printf '%02d' $((10#${tag:1} + 1))) visit" ;;
    esac
    limit="${END_OF[${after}]:-}"
    # The last page of all: it has until its browser is closed.
    if [ -z "${limit}" ]; then limit="${idle_since}"; fi
    if [ "${last}" -gt $((limit + 3000)) ]; then
        line="${id}: spoke ${count} times, the last $(((last - limit) / 1000)) s after '${after}' had ended"$'\n'
        case "${name}" in child*) late_tabs+="${line}" ;; *) late_pages+="${line}" ;; esac
    fi
done < "${OUT}/beats"
if [ -z "${late_tabs}" ]; then pass "no tab a flow's page opened lived past its flow"; else fail "no tab a flow's page opened lived past its flow" "expected: silent once the flow is done"$'\n'"${late_tabs}"; fi
if [ -z "${late_pages}" ]; then pass "no page lived past the request after its own"; else fail "no page lived past the request after its own" "expected: gone with the next request"$'\n'"${late_pages}"; fi

# --- the sidecars ----------------------------------------------------------
# le <what> <got> <most>
le() {
    if [ -n "$2" ] && [ -n "$3" ] && [ "$2" -le "$3" ]; then pass "$1 ($2, at most $3)"; else fail "$1" "expected: at most $3"$'\n'"got: ${2:-<not measured>}"; fi
}
# names <engine> <label>: the processes by name, with counts.
names() { cut -f 4 "${OUT}/$1/$2.ps" | sort | uniq -c | sed 's/^ *//' | paste -sd ';'; }

for engine in "${ENGINES[@]}"; do
    equal "${engine}: the sidecar was not started again" "$(restarts "browser-${engine}")" "${RESTARTS[${engine}]}"
    if [ ! -f "${OUT}/${engine}/start.m" ] || [ ! -f "${OUT}/${engine}/end.m" ] || [ ! -f "${OUT}/${engine}/middle.m" ]; then
        fail "${engine}: the sidecar was measured at start, middle and end" "expected: three measures"$'\n'"got: $(ls "${OUT}/${engine}" | grep '\.m$' | paste -sd ' ')"
        continue
    fi
    equal "${engine}: the measuring sees the sidecar's process and its X server" \
        "$([ "$(num "${engine}" start node_fds)" -gt 0 ] && [ "$(num "${engine}" start xvfb_fds)" -gt 0 ] && echo yes)" yes
    for label in start middle end; do
        equal "${engine}: one X server at the ${label}" "$(num "${engine}" "${label}" xvfb)" 1
        equal "${engine}: no saved file left at the ${label}" "$(num "${engine}" "${label}" saved_files)" 0
    done
    for label in middle end; do
        le "${engine}: processes at the ${label} against the start" "$(num "${engine}" "${label}" procs)" $(($(num "${engine}" start procs) + 6))
        le "${engine}: dead processes nobody collected, ${label}" "$(num "${engine}" "${label}" zombies)" $(($(num "${engine}" start zombies) + 2))
        le "${engine}: files the sidecar's own process has open, ${label}" "$(num "${engine}" "${label}" node_fds)" $(($(num "${engine}" start node_fds) + 15))
        le "${engine}: files and connections the X server has open, ${label}" "$(num "${engine}" "${label}" xvfb_fds)" $(($(num "${engine}" start xvfb_fds) + 15))
        le "${engine}: files the sound server has open, ${label}" "$(num "${engine}" "${label}" pulse_fds)" $(($(num "${engine}" start pulse_fds) + 10))
        s="$(num "${engine}" start fds)"
        le "${engine}: open files of all processes, ${label}" "$(num "${engine}" "${label}" fds)" $((s + s * 3 / 10 + 100))
        le "${engine}: entries at the top of /tmp, ${label}" "$(num "${engine}" "${label}" tmp_top)" $(($(num "${engine}" start tmp_top) + 10))
        le "${engine}: download directories, ${label}" "$(num "${engine}" "${label}" saved_dirs)" "$(num "${engine}" start saved_dirs)"
        s="$(num "${engine}" start anon_mb)"
        le "${engine}: memory of the sidecar (anon, MB), ${label}" "$(num "${engine}" "${label}" anon_mb)" $((s + s * 6 / 10 + 200))
    done
    # Idle: as before the first request.
    equal "${engine}: no X server after the idle time" "$(num "${engine}" closed xvfb)" 0
    equal "${engine}: no download directory after the idle time" "$(num "${engine}" closed saved_dirs)" 0
    extra="$(comm -13 <(cut -f 4 "${OUT}/${engine}/before.ps" | sort) <(cut -f 4 "${OUT}/${engine}/closed.ps" | sort) | paste -sd ,)"
    equal "${engine}: no process that was not there before the first request" "${extra}" ""
    le "${engine}: files the sidecar's own process has open, idle against before" "$(num "${engine}" closed node_fds)" $(($(num "${engine}" before node_fds) + 15))
    le "${engine}: entries at the top of /tmp, idle against before" "$(num "${engine}" closed tmp_top)" $(($(num "${engine}" before tmp_top) + 5))
    le "${engine}: memory (anon, MB), idle against before" "$(num "${engine}" closed anon_mb)" $(($(num "${engine}" before anon_mb) + 250))
    note "${engine}: in /tmp when idle and not before: $(comm -13 <(grep -v / "${OUT}/${engine}/before.tmp" | sort) <(grep -v / "${OUT}/${engine}/closed.tmp" | sort) | paste -sd ' ' | head -c 600)"
    for label in before start middle end closed; do note "${engine} ${label}: $(names "${engine}" "${label}")"; done
done
equal "no file the sidecars handed to Kage is left in their folder" "$(num chromium closed handed_files)" 0

# --- nothing slower --------------------------------------------------------
# median <engine> <kind> <first round> <last round>: in ms.
median() {
    awk -v kind="$2" -v a="$3" -v b="$4" '$2 == kind && $1 >= a && $1 <= b { print $4 - $3 }' "${OUT}/$1/times" |
        sort -n | awk '{ v[NR] = $1 } END { if (NR) print int((v[int((NR + 1) / 2)] + v[int(NR / 2) + 1]) / 2) }'
}
secs() { if [ -n "$1" ]; then awk -v ms="$1" 'BEGIN { printf "%.1f", ms / 1000 }'; else echo -; fi; }
for engine in "${ENGINES[@]}"; do
    for kind in visit popups file pdf form; do
        # Round 1 starts the browser: the start is rounds 2 to 4.
        s="$(median "${engine}" "${kind}" 2 4)" e="$(median "${engine}" "${kind}" 8 10)"
        if [ -n "${s}" ] && [ -n "${e}" ]; then
            le "${engine} ${kind}: ms at the end (rounds 8-10) against rounds 2-4, half as long again and 4 s" "${e}" $((s + s / 2 + 4000))
        else
            fail "${engine} ${kind}: times of rounds 2-4 and 8-10" "expected: both"$'\n'"got: '${s}' and '${e}'"
        fi
    done
done

# --- the numbers -----------------------------------------------------------
echo
echo "The sidecars (before: no request yet; start, middle, end: after 5, 25, 50 requests; idle: browser closed)"
printf '%-30s %8s %8s %8s %8s %8s\n' '' before start middle end idle
for engine in "${ENGINES[@]}"; do
    for one in procs zombies xvfb fds node_fds xvfb_fds pulse_fds tmp_top tmp_all saved_dirs saved_files handed_files anon_mb shmem_mb; do
        printf '%-30s %8s %8s %8s %8s %8s\n' "${engine} ${one}" "$(num "${engine}" before "${one}")" "$(num "${engine}" start "${one}")" \
            "$(num "${engine}" middle "${one}")" "$(num "${engine}" end "${one}")" "$(num "${engine}" closed "${one}")"
    done
done
echo
echo "Seconds per request, median (handed_files above may be the other persona's request under way)"
printf '%-30s %8s %8s %8s %8s\n' '' 'round 1' '2-4' '5-7' '8-10'
for engine in "${ENGINES[@]}"; do
    for kind in visit popups file pdf form; do
        printf '%-30s %8s %8s %8s %8s\n' "${engine} ${kind}" "$(secs "$(median "${engine}" "${kind}" 1 1)")" "$(secs "$(median "${engine}" "${kind}" 2 4)")" \
            "$(secs "$(median "${engine}" "${kind}" 5 7)")" "$(secs "$(median "${engine}" "${kind}" 8 10)")"
    done
done
echo
for engine in "${ENGINES[@]}"; do
    note "${engine} sidecar, warnings and errors: $(klog "browser-${engine}" | jq -rR 'fromjson? | select((.level | type) == "number" and .level >= 40 or .level == "warn" or .level == "error") | .msg' 2> /dev/null | sort | uniq -c | sort -rn | head -n 8 | sed 's/^ *//' | paste -sd ';' | head -c 900)"
done
call GET /metrics '' "$(admin)"
note "browsers replaced: $(grep '^[a-z_]*browser_recycles' <<< "${BODY}" | paste -sd ' ' || true)"
finish
