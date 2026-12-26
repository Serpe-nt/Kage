#!/usr/bin/env bash
# try: two personas of one engine type long texts at once while a third's browser opens, types, closes and opens again: every letter in its own page, each new browser hears its first key
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';
const fields = Number(process.argv[2]);
const log = [];
const head = '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Notebook</title><link rel="stylesheet" href="/style.css"></head><body>';
const page = (v) => `${head}<h1>Notebook</h1><p>A few lines for the day, written down as they come.</p>
<form method="post" action="/send?v=${v}">
${Array.from({ length: fields }, (_, i) => `<p><label for="f${i + 1}">Entry ${i + 1}</label><br><textarea id="f${i + 1}" name="f${i + 1}" rows="3" cols="80"></textarea></p>`).join('\n')}
<p><button id="send" type="submit">Keep</button></p></form>
<pre id="record"></pre><script src="/page.js"></script></body></html>`;
const script = `
const record = document.getElementById('record');
const fields = [...document.querySelectorAll('textarea')];
const heard = { keys: '', down: 0, up: 0, other: [], untrusted: 0 };
const write = () => {
  record.textContent = JSON.stringify({ ...heard, values: fields.map((f) => f.value) });
  record.dataset.keys = heard.down === heard.up ? 'up' : 'held';
};
for (const type of ['keydown', 'keyup']) {
  document.addEventListener(type, (e) => {
    if (!e.isTrusted) heard.untrusted += 1;
    if (e.key === 'Shift') return;
    if (type === 'keyup') heard.up += 1;
    else {
      heard.down += 1;
      if (e.key.length === 1) heard.keys += e.key;
      else heard.other.push(e.key);
      fetch('/key' + location.search, { method: 'POST', body: e.key }).catch(() => {});
    }
    write();
  }, true);
}
for (const f of fields) f.addEventListener('input', write);
write();`;
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try.test');
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const send = (type, body) => {
        res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
        res.end(body);
      };
      const v = Number(url.searchParams.get('v') ?? 0);
      const body = Buffer.concat(chunks).toString('utf8');
      if (url.pathname === '/record') return send('application/json', JSON.stringify(log));
      if (url.pathname === '/now') return send('text/plain', String(Date.now()));
      if (url.pathname === '/p') return send('text/html; charset=utf-8', page(v));
      if (url.pathname === '/key') {
        log.push({ kind: 'key', v, t: Date.now(), k: body });
        res.writeHead(204).end();
        return;
      }
      if (url.pathname === '/send' && req.method === 'POST') {
        const form = new URLSearchParams(body);
        log.push({ kind: 'sent', v, t: Date.now(), values: Array.from({ length: fields }, (_, i) => form.get(`f${i + 1}`)) });
        return send('text/html; charset=utf-8', `${head}<p id="thanks">Thank you, it was kept.</p></body></html>`);
      }
      if (url.pathname === '/page.js') return send('text/javascript', script);
      if (url.pathname === '/style.css')
        return send('text/css', 'body { font-family: sans-serif; max-width: 48rem; margin: 1rem auto } p { margin: .4rem 0 } textarea { max-width: 100% } pre { white-space: pre-wrap; word-break: break-all }');
      res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    });
  })
  .listen(80, () => console.log('listening'));
EOF

# The three writers use letters and digits of their own (only the space is
# shared), so a letter in a wrong page names where it came from.
A=(
    'Sad deer stare at 12 red trees. A safe raft rests east. Ada sees a rare feast after a dare. Dads read faded dates at dessert. Freed steeds trade sad tears 3.'
    'Sara sees a deserted estate. Adders stare at 23 sad feet. Trees feed a fat steer. A seat rests at a faster rate. Dads assess sad dresses 1.'
    'At a feast Ada tastes 31 rare seeds. Staff set a safe draft. Defeated rats retreat east. Sad stars fade after a dart. Seats are stressed 2.'
    'Dear ferrets rest after a stressed feat 13. Starts are fast. Asters attest a rare date. Steadfast feeders address sad treats 2.'
    'Seated at a desert feast Dad asserts a tested date. Sad starts fade as a draft rests. Ada reads 32 sad feats. Seeds are far east 1.'
)
B=(
    'Nilo pin 45 pink pill, Lion kin join in on polo, Ninon link 6 loop, In oil on kiln, Illinoi poll pink koi, Noon pool nook pillion, Lop onion ion, Pip nip ink'
    'Lin pool 54 onion, Niko join kin in pink lino, Lino kiln pop, Ion oil pin, Polo pipkin loll on, Noli join 6 lion, Iniko link pill in nook'
    'In Nippon oil, Lilo nip 46 kilo, Nil pop nook, Inkpin join pool on lip, Lion loll, Poppin kin on pink pillion, Loop 5 pin, Oil nil'
    'Noki plonk 65 koi in pool, Lipo pinion join, Nil oil on lino, Look in kiln, Pilo pop 4 pill, Lion link lip, Ninon nip lip'
    'Linio pin 56 lino, Nip no oil, Join in on polio, Koko kip in nook, Pippin ink on pool, Loni loop 4 pin, Kiln poll, Lilo join pinion'
)
C=(
    'Chum hug 789 gum-mug'
    'Bug hum 87 chug-bum'
    'Hug much mum 98-hub'
    'Mug chum 79 bub-hum'
    'Humbug chug 8-gum'
    'Bum hub much 97-cub'
)

# --- inside the sidecar, seen from outside ----------------------------------
procs() { docker top "$(_container "browser-${E}")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
mains() { procs | grep -E -- '(--user-data-dir=|-profile )/var/lib/kage/personas/' | grep -v -E -- '--type=|-contentproc'; }
profiles() { mains | grep -o -E -- '(--user-data-dir=|-profile )/var/lib/kage/personas/[^ ]*' | grep -o '/var/lib/.*' | sort -u; }
# the browsers on a profile that is neither of the two long writers'
thirds() { profiles | grep -v -x -F -f <(printf '%s\n' "${AB}"); }

# --- the sites' records -----------------------------------------------------
record() { get "http://try-$1.test/record"; }
keys_of() { record "$1" | jq '[.[] | select(.kind == "key")] | length'; }
both_typing() { [ "$(keys_of a)" -ge 10 ] && [ "$(keys_of b)" -ge 10 ]; }
# span <record> <visit>: "first last" key of that visit at the server, ms.
span() { jq -r --argjson v "$2" '[.[] | select(.kind == "key" and .v == $v) | .t] | if length == 0 then "0 0" else "\(min) \(max)" end' <<< "$1"; }
running() {
    call GET "/v1/jobs/$1"
    case "$(value .state)" in queued | running | paused) return 0 ;; *) return 1 ;; esac
}

# flow <site> <version> <dwell or ''> <text ...>: the job's body
flow() {
    local site="$1" v="$2" dwell="$3" n=0 text types=''
    shift 3
    for text in "$@"; do
        n=$((n + 1))
        types+="{\"action\":\"type\",\"selector\":\"#f${n}\",\"text\":\"${text}\",\"timeout_ms\":90000},"
    done
    echo "{\"type\":\"flow\",\"level\":3,\"max_retries\":0,\"timeout_ms\":300000,\"persona\":{\"engines\":[\"${E}\"]},
      \"behavior\":{\"typos\":false${dwell:+,\"dwell_ms\":${dwell}}},\"actions\":[
      {\"action\":\"goto\",\"url\":\"http://try-${site}.test/p?v=${v}\"},
      ${types}
      {\"action\":\"wait_for\",\"selector\":\"#record[data-keys=up]\",\"timeout_ms\":15000},
      {\"action\":\"extract\",\"include\":[\"dom\"]},
      {\"action\":\"click\",\"selector\":\"#send\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":30000}]}"
}

# judge <name> <job> <site> <version> <text ...>: the job, its steps, what the
# page heard and held, what its server got. Leaves PERSONA.
judge() {
    local name="$1" id="$2" site="$3" v="$4" items rid dom rec want joined sent steps
    shift 4
    PERSONA=''
    steps=$(($# + 5))
    want="$(printf '%s\n' "$@" | jq -R . | jq -sc .)"
    joined="$(jq -r 'join("")' <<< "${want}")"
    call GET "/v1/jobs/${id}"
    equal "${name}: the job succeeded" "$(value .state)" succeeded
    if [ "$(value .state)" != succeeded ]; then
        note "${name}: the keys its site's server got, as they arrived: $(record "${site}" | jq -r --argjson v "${v}" '[.[] | select(.kind == "key" and .v == $v) | .k] | join("")' | head -c 1500)"
    fi
    call GET "/v1/jobs/${id}/items"
    items="${BODY}"
    check "${name}: all ${steps} steps are ok" "(.items | length) == $((steps + 1)) and ([.items[0:${steps}][].step.ok] | all(. == true))" "$(jq -c '{items: [.items[] | {state, error, step: (.step | {action, ok, error, duration_ms})}]}' <<< "${items}")"
    PERSONA="$(value ".items[${steps}].result.persona.id // empty" "${items}")"
    check "${name}: ${E} did it, at the first attempt" ".items[${steps}].result | [.attempts[].engine] == [\"${E}\"] and .persona.engine == \"${E}\"" "$(jq -c '{items: (.items | map({result: (.result // {} | {outcome, reason, persona, attempts})}))}' <<< "${items}")"
    rid="$(value ".items[$((steps - 3))].request_id // empty" "${items}")"
    [ -n "${rid}" ] || { fail "${name}: the extract step names a result" "${items}"; return; }
    call GET "/v1/results/${rid}"
    dom="$(value '.dom_html // empty')"
    rec="$(grep -o '<pre id="record"[^>]*>[^<]*</pre>' <<< "${dom}" | sed 's/^<pre id="record"[^>]*>//; s/<\/pre>$//')"
    if ! jq -e '.values' <<< "${rec}" > /dev/null 2>&1; then
        fail "${name}: the captured page holds its record" "HTTP ${STATUS} ${BODY:0:1500}"
        return
    fi
    equal "${name}: the first key of the new browser was heard" "$(jq -r '.keys[0:1]' <<< "${rec}")" "${joined:0:1}"
    equal "${name}: each field holds exactly its text" "$(jq -c '.values' <<< "${rec}")" "${want}"
    equal "${name}: the page heard exactly its own keys, in order" "$(jq -r '.keys' <<< "${rec}")" "${joined}"
    check "${name}: no other key, every key came up, all trusted" '.other == [] and .down == .up and .untrusted == 0' "$(jq -c '{down, up, other, untrusted}' <<< "${rec}")"
    sent="$(record "${site}" | jq -c --argjson v "${v}" '[.[] | select(.kind == "sent" and .v == $v) | .values]')"
    equal "${name}: the server got the form once, with exactly the texts" "${sent}" "[${want}]"
}

# --- one engine, in a world of three personas of it --------------------------
one() {
    E="$1"
    local os="$2" ja jb v n jc seen pid now end state lo hi a0 a1 b0 b1 c0 c1 inside=0 ra rb rc pa pb restarted
    local -a jobs_c=() pids=() closed=()
    WORLD="${E}"
    echo "==> ${E}"
    up "KAGE__PERSONAS__MIX=[{engine=\"${E}\",os=\"${os}\",weight=1}]" KAGE__SCHEDULER__CONTEXT_IDLE=3s || exit 3
    serve try-a.test "${OUT}/site.mjs" 5 || exit 3
    serve try-b.test "${OUT}/site.mjs" 5 || exit 3
    serve try-c.test "${OUT}/site.mjs" 1 || exit 3
    restarted="$(restarts "browser-${E}")"
    AB=''

    job "$(flow a 1 '' "${A[@]}")"
    ja="${JOB}"
    job "$(flow b 1 '' "${B[@]}")"
    jb="${JOB}"
    if [ -z "${ja}" ] || [ -z "${jb}" ]; then
        fail "${E}: both long flows are accepted"
        return
    fi
    until_true 200 "${E}: both long pages are being typed into" both_typing
    AB="$(profiles)"
    if [ "$(grep -c . <<< "${AB}")" != 2 ]; then
        not_met "${E}: two browsers, the two writers', are open as they type"
        note "$(procs | cut -c 1-200)"
        AB=none
    fi

    # The third: as often as it fits while both writers are at it.
    for v in 1 2 3 4 5 6; do
        [ "${AB}" != none ] && running "${ja}" && running "${jb}" || break
        job "$(flow c "${v}" 2000 "${C[$((v - 1))]}")"
        jc="${JOB}"
        [ -n "${jc}" ] || { fail "${E}: visit ${v} of the third is accepted" "${BODY}"; break; }
        jobs_c[v]="${jc}"
        seen='' end=$((SECONDS + 200))
        while running "${jc}" && [ "${SECONDS}" -lt "${end}" ]; do
            if [ -z "${seen}" ]; then
                seen="$(thirds | head -n 1)"
                if [ -n "${seen}" ]; then pids[v]="$(mains | grep -F "${seen}" | awk '{ print $1 }' | head -n 1)"; fi
            fi
            sleep 0.5
        done
        state="$(value .state)"
        note "${E}: visit ${v} of the third: ${state}, its browser's pid ${pids[v]:-not seen}"
        if running "${jc}"; then
            fail "${E}: visit ${v} of the third ended within 200 s" "${BODY}"
            break
        fi
        end=$((SECONDS + 60))
        while [ -n "$(thirds)" ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 1; done
        if [ -n "$(thirds)" ]; then
            fail "${E}: the third's browser is closed once it is idle (visit ${v}, context_idle 3 s, waited 60 s)" "$(mains | cut -c 1-200)"
            break
        fi
        closed[v]="$(get http://try-c.test/now)"
    done
    job_end "${ja}" 330
    job_end "${jb}" 330

    judge "${E} A" "${ja}" a 1 "${A[@]}"
    pa="${PERSONA}"
    judge "${E} B" "${jb}" b 1 "${B[@]}"
    pb="${PERSONA}"

    ra="$(record a)" rb="$(record b)" rc="$(record c)"
    read -r a0 a1 <<< "$(span "${ra}" 1)"
    read -r b0 b1 <<< "$(span "${rb}" 1)"
    lo=$((a0 > b0 ? a0 : b0))
    hi=$((a1 < b1 ? a1 : b1))
    note "${E}: A typed for $(((a1 - a0) / 1000)) s, B for $(((b1 - b0) / 1000)) s, both at once for $(((hi - lo) / 1000)) s"
    if [ -z "${pa}" ] || [ "${pa}" = "${pb}" ] || [ $((hi - lo)) -lt 10000 ]; then
        not_met "${E}: two personas typed at the same time for 10 s or more (A ${pa:-none}, B ${pb:-none})"
    fi
    for v in "${!jobs_c[@]}"; do
        judge "${E} C visit ${v}" "${jobs_c[v]}" c "${v}" "${C[$((v - 1))]}"
        rc="$(record c)"
        read -r c0 c1 <<< "$(span "${rc}" "${v}")"
        if [ -n "${PERSONA}" ] && [ "${PERSONA}" != "${pa}" ] && [ "${PERSONA}" != "${pb}" ] && [ -n "${pids[v]:-}" ] &&
            [ "${c0}" -gt "${lo}" ] && [ "${c1}" -lt "${hi}" ] && [ "${closed[v]:-9999999999999}" -lt "${hi}" ]; then
            inside=$((inside + 1))
        fi
    done
    note "${E}: visits of the third that opened, typed and closed while both typed: ${inside}"
    if [ "${inside}" -lt 1 ]; then not_met "${E}: a third persona's browser opened, typed and closed while both typed"; fi
    n="$(printf '%s\n' "${pids[@]}" | grep -c .)"
    if [ "${n}" -lt 2 ]; then
        not_met "${E}: the third's browser was seen in two visits or more, so that a second one was opened after a close (seen in ${n})"
    else
        equal "${E}: each visit of the third had a browser of its own" "$(printf '%s\n' "${pids[@]}" | sort -u | grep -c .)" "${n}"
    fi
    equal "${E}: the sidecar was not started again" "$(restarts "browser-${E}")" "${restarted}"
    note "${E}: the sidecar's warnings and errors: $(klog "browser-${E}" | grep -E '"level":"(WARN|ERROR|FATAL)"' | jq -r -R 'fromjson? | .fields.message' 2> /dev/null | sort | uniq -c | tr '\n' ';' | head -c 900)"
}

one chromium linux
keep_logs # the next world is another one: these are kept here
svc stop > /dev/null 2>&1
one firefox windows
keep_logs
finish
