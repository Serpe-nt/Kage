#!/usr/bin/env bash
# try: in each engine the persona's X server is killed (idle, under a waiting step, while the hand moves, while it types): a typed end soon, then a sound browser
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

# Kage closes an idle browser after 45 s (not 5 min), so that "nothing is left
# once all is closed" can be asked within the try.
up KAGE__SCHEDULER__CONTEXT_IDLE=45s || exit 3

# --- the site ---------------------------------------------------------------
# /wait has no #ready at its first reading and has it at every later one, so
# that a flow that is run again comes to its end.
cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';
const log = [];
const seen = {};
const head = (title) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/style.css"></head><body><main><h1>${title}</h1>`;
const tail = '<ol id="record"></ol></main><script src="/page.js"></script></body></html>';
const text = Array.from({ length: 6 }, (_, i) => `<p>Paragraph ${i + 1}: the garden is calm today and the gate stands open for anyone who passes by on the way to the river.</p>`).join('');
const form = (title, e) => `${head(title)}<p>Write a few words about the weather and send them.</p>
<form method="post" action="/send?e=${e}"><label for="note">Your note</label>
<input id="note" name="note" type="text" autocomplete="off" size="80"> <button type="submit">Send</button></form>${tail}`;
const script = `
const record = document.getElementById('record');
function heard(what) {
  const line = document.createElement('li');
  line.textContent = what;
  record.append(line);
  fetch('/heard' + location.search, { method: 'POST', body: what, keepalive: true }).catch(() => {});
}
const note = document.getElementById('note');
if (note) {
  note.addEventListener('input', () => heard('input ' + note.value.length));
  note.form.addEventListener('submit', () => heard('submit'));
}
// One mousemove may come by itself; three at changing places are a hand.
let moves = 0;
let place = '';
document.addEventListener('mousemove', (event) => {
  const now = event.clientX + ',' + event.clientY;
  if (now === place) return;
  place = now;
  if (++moves === 3) heard('moved ' + location.pathname);
});
heard('loaded ' + location.pathname);`;
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const send = (type, body) => {
        res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
        res.end(body);
      };
      if (url.pathname === '/record') return send('application/json', JSON.stringify(log));
      const e = url.searchParams.get('e') ?? '';
      log.push({ method: req.method, path: url.pathname, e, body: Buffer.concat(chunks).toString('utf8').slice(0, 600) });
      const html = 'text/html; charset=utf-8';
      if (url.pathname === '/plain') return send(html, `${head('A quiet page')}${text}${tail}`);
      if (url.pathname === '/read') return send(html, `${head('A reading room')}${text}${tail}`);
      if (url.pathname === '/wait') {
        seen[e] = (seen[e] ?? 0) + 1;
        const ready = seen[e] > 1 ? '<p id="ready">The answer is ready now.</p>' : '<p>The answer is not there yet.</p>';
        return send(html, `${head('The waiting room')}${ready}${tail}`);
      }
      if (url.pathname === '/form') return send(html, form('Leave a note', e));
      if (url.pathname === '/again') return send(html, form('Another note', e));
      if (url.pathname === '/send') return send(html, `${head('Kept')}<p id="thanks">Thank you, your note was kept.</p></main></body></html>`);
      if (url.pathname === '/page.js') return send('text/javascript', script);
      if (url.pathname === '/style.css') return send('text/css', 'body { font-family: sans-serif; max-width: 48rem; margin: 2rem auto } input { padding: .4rem; max-width: 100% }');
      res.writeHead(204).end();
    });
  })
  .listen(80, () => console.log('listening'));
EOF
serve try-a.test "${OUT}/site.mjs" || exit 3
SITE_A=http://try-a.test
TEXT='The river was quiet this morning and the boats went slowly past the old stone bridge while the light came up over the fields. A few birds went back to their nests along the bank and somebody on the far side was mending a fence.'

# --- the site's record ------------------------------------------------------
record() { get "${SITE_A}/record"; }
# count <engine> <method> <path>
count() { record | jq --arg e "$1" --arg m "$2" --arg p "$3" '[.[] | select(.e == $e and .method == $m and .path == $p)] | length'; }
# heard <engine> <what>: how often a page said exactly that.
heard() { record | jq --arg e "$1" --arg w "$2" '[.[] | select(.e == $e and .path == "/heard" and .body == $w)] | length'; }
typed() { record | jq --arg e "$1" '[.[] | select(.e == $e and .path == "/heard" and (.body | startswith("input "))) | .body[6:] | tonumber] | max // 0'; }
site_record() { record | jq -c --arg e "$1" '[.[] | select(.e == $e and (.body | startswith("input ") | not)) | {method, path, body}]'; }

# --- inside the sidecar's container, seen from outside ----------------------
# procs <engine>: pid ppid stat args; the pids are the host's.
procs() { docker top "$(_container "browser-$1")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
browsers() { procs "$1" | grep -E '/opt/(google/chrome|camoufox)/|chrome_crashpad|Xvfb|<defunct>'; }
brief() { cut -c 1-170; }
displays() { procs "$1" | awk '$4 ~ /(^|\/)Xvfb$/ { print $1 }'; }
zombies() { procs "$1" | awk '$3 ~ /^Z/'; }
inside() { docker exec "$(_container "browser-$1")" sh -c "$2" 2> /dev/null; }
x_files() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1 -name ".*X*-lock"; find /tmp/.X11-unix -mindepth 1; find /tmp -mindepth 1 -maxdepth 1 -name "kage-downloads-*"'; }
gone_within() {
    local end=$((SECONDS + $1))
    shift
    while [ -n "$("$@")" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
still_of() { procs "$1" | awk -v list="$2" 'BEGIN { n = split(list, a); for (i = 1; i <= n; i++) old[a[i]] = 1 } $1 in old'; }

over() {
    call GET "/v1/jobs/${JOB}"
    case "$(value .state)" in succeeded | partial | failed | cancelled) return 0 ;; esac
    return 1
}
# soon <seconds> <command ...>: asks five times a second (a moving hand does
# not wait); false when the command never held.
soon() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 0.2
    done
}
said() { [ "$(heard "$1" "$2")" -ge 1 ]; }
typed_at_least() { [ "$(typed "$1")" -ge "$2" ]; }

# kill_display <engine>: kills the one X server of that sidecar; leaves
# OLD_DISPLAY, OLD_PIDS (the browser's) and KILLED.
kill_display() {
    OLD_DISPLAY="$(displays "$1")"
    if [ "$(wc -w <<< "${OLD_DISPLAY}" | tr -d ' ')" != 1 ]; then
        fail "$1: one X server runs, the persona's" "$(procs "$1" | brief)"
        return 1
    fi
    OLD_PIDS="$(browsers "$1" | grep -v -E 'Xvfb|chrome_crashpad' | awk '{ print $1 }' | tr '\n' ' ')"
    if [ -z "${OLD_PIDS// /}" ]; then
        fail "$1: a browser runs on that X server" "$(procs "$1" | brief)"
        return 1
    fi
    sudo kill -KILL "${OLD_DISPLAY}" || { _bench "the X server could not be killed"; finish; }
    KILLED="${SECONDS}"
    note "$1: the X server was killed ($(wc -w <<< "${OLD_PIDS}" | tr -d ' ') processes of the browser ran)"
}
# sound <engine> <what>: nothing of the old browser is left, one new display.
sound() {
    local e="$1" now
    if gone_within 30 still_of "${e}" "${OLD_PIDS}"; then pass "${e}: $2: no process of the browser that lost its display runs on"; else
        fail "${e}: $2: no process of the browser that lost its display runs on" "$(still_of "${e}" "${OLD_PIDS}" | brief)"
    fi
    equal "${e}: $2: no zombie is left" "$(zombies "${e}" | brief)" ""
    now="$(displays "${e}")"
    equal "${e}: $2: one X server, a new one" "$(wc -w <<< "${now}" | tr -d ' ') $([ "${now}" != "${OLD_DISPLAY}" ] && echo new)" "1 new"
}
steps_said() { value '[.items[] | select(.step != null) | "\(.step.action)=\(.step.ok) \(.step.error // "")"] | join("; ")' "${ITEMS}"; }
attempts_said() { value '.items[-1].result | {outcome, reason, attempts: [.attempts[] | {engine, outcome, reason}]} | tojson' "${ITEMS}"; }
items_of() { call GET "/v1/jobs/${JOB}/items"; ITEMS="${BODY}"; }

# plain <engine> <n> <what>: a fetch of the session is ok at its first attempt.
plain() {
    local e="$1"
    CALL_LIMIT=150 fetch "${SITE_A}/plain?e=${e}&n=$2" 3 "\"session_id\":\"${SESSION}\""
    note "${e}: $3: the fetch took ${TOOK} s"
    expect 200 "${e}: $3: the fetch is answered"
    note "${e}: $3: attempts: $(value '[.attempts[]? | {engine, outcome, reason}] | tojson')"
    equal "${e}: $3: answered within 90 s" "$(jq -n "${TOOK} <= 90")" true
    check "${e}: $3: it is ok, by the session's persona and engine" \
        ".outcome == \"ok\" and .persona.id == \"${PERSONA}\" and .attempts[-1].engine == \"${e}\"" "$(jq -c 'del(.dom_html)' <<< "${BODY}")"
    # The spec promises it for Chrome ("the browser ended of itself", 10.6).
    check "${e}: $3: at its first attempt" '(.attempts | length) == 1' "$(jq -c 'del(.dom_html)' <<< "${BODY}")"
    check "${e}: $3: it holds the page, and the page's script ran" '(.dom_html // "") | contains("A quiet page") and contains("loaded /plain")'
}

# captured <engine> <what> <step index> <words> <path>: the result that step's
# item names holds the page and what its script said.
captured() {
    local id
    id="$(value ".items[$3].request_id // empty" "${ITEMS}")"
    if [ -z "${id}" ]; then fail "$1: $2: the extract names a result" "${ITEMS}"; return; fi
    call GET "/v1/results/${id}"
    check "$1: $2: the extract holds the page and what its script said" \
        "(.dom_html // \"\") | contains(\"$4\") and contains(\"loaded $5\")" "$(jq -c '{outcome, reason, dom_html: (.dom_html // "" | .[0:1500])}' <<< "${BODY}")"
}

# reading <engine> <what> <number of steps> <extract's index> <words> <path>:
# a flow that only reads was run again by the same persona and succeeded.
reading() {
    local e="$1" took
    job_end "${JOB}" 280
    took=$((SECONDS - KILLED))
    note "${e}: $2: the job ended ${took} s after the kill"
    equal "${e}: $2: the job ended within 120 s of the kill" "$([ "${took}" -le 120 ] && echo yes || echo "${took} s")" yes
    check "${e}: $2: the job succeeded (a flow that only reads is run again)" '.state == "succeeded"'
    items_of
    note "${e}: $2: $(steps_said) | $(attempts_said)"
    if [ "$(value '.items[-1].result | [.attempts[].outcome] == ["ok"]' "${ITEMS}")" = true ]; then
        not_met "${e}: $2: the kill came while the flow still ran (it ended ok at its first attempt)"
        return
    fi
    check "${e}: $2: every step ok" "(.items | length) == $(($3 + 1)) and ([.items[:-1][].step.ok] | all(. == true))" "${ITEMS}"
    check "${e}: $2: two attempts by the session's persona: browser_ended, then ok" \
        "[.items[-1].result.attempts[] | [.engine, .persona, .outcome, .reason]] == [[\"${e}\",\"${PERSONA}\",\"provider_error\",\"browser_ended\"],[\"${e}\",\"${PERSONA}\",\"ok\",null]]" "${ITEMS}"
    check "${e}: $2: the flow ended ok, without flow_acted" '.items[-1].result | .outcome == "ok" and .reason == null' "${ITEMS}"
    captured "${e}" "$2" "$4" "$5" "$6"
}

one() {
    local e="$1" restarted took reached
    SESSION="try083-$1"
    echo "==> ${e}"
    must until_true 150 "${e}: no browser and no display runs before the try" gone_within 0 browsers "${e}"
    restarted="$(restarts "browser-${e}")"
    call POST /v1/sessions "{\"id\":\"${SESSION}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${e}\"]}}"
    must expect 201 "${e}: a session is opened, so that every run is the same persona's"
    PERSONA="$(value .persona.id)"
    equal "${e}: the session's persona is of that engine" "$(value .persona.engine)" "${e}"

    echo "--> ${e}: the display dies under an idle browser"
    plain "${e}" 1 "before any kill"
    [ "${HELD}" = true ] || return
    if kill_display "${e}"; then
        # The documents do not say what a browser does without its display.
        if gone_within 20 still_of "${e}" "${OLD_PIDS}"; then note "${e}: the browser ended $((SECONDS - KILLED)) s after its display"; else
            note "${e}: the browser still ran 20 s after its display was killed: $(still_of "${e}" "${OLD_PIDS}" | brief | head -n 3)"
        fi
        plain "${e}" 2 "after a kill at rest"
        sound "${e}" "after a kill at rest"
    fi

    echo "--> ${e}: the display dies while a step waits for an element"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"timeout_ms\":240000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/wait?e=${e}\"},
      {\"action\":\"wait_for\",\"selector\":\"#ready\",\"timeout_ms\":90000},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    must expect 201 "${e}: the waiting flow is accepted"
    must until_true 120 "${e}: the waiting room's script ran" said "${e}" "loaded /wait"
    # Nothing outside tells that the dwell on the page is over and wait_for
    # has begun: 25 s is past both, and well inside the step's 90 s.
    sleep 25
    if over; then not_met "${e}: the flow still waited when its display was to be killed"; elif kill_display "${e}"; then
        reading "${e}" "killed under wait_for" 3 2 "The answer is ready now" /wait
        equal "${e}: killed under wait_for: the page was asked for twice, once a run" "$(count "${e}" GET /wait)" 2
        sound "${e}" "killed under wait_for"
    fi

    echo "--> ${e}: the display dies while the hand moves over a page it reads"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"timeout_ms\":240000,\"behavior\":{\"dwell_ms\":20000},\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/read?e=${e}\"},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    must expect 201 "${e}: the reading flow is accepted"
    if ! soon 120 said "${e}" "moved /read"; then
        not_met "${e}: the page heard the hand move"
        job_end "${JOB}" 280
    elif kill_display "${e}"; then
        reading "${e}" "killed under a moving hand" 2 1 "A reading room" /read
        equal "${e}: killed under a moving hand: the page was asked for twice, once a run" "$(count "${e}" GET /read)" 2
        sound "${e}" "killed under a moving hand"
    fi

    echo "--> ${e}: the display dies while the hand types"
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"timeout_ms\":240000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/form?e=${e}\"},
      {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"${TEXT}\",\"timeout_ms\":150000},
      {\"action\":\"press\",\"key\":\"Enter\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}]}"
    must expect 201 "${e}: the typing flow is accepted"
    if ! soon 150 typed_at_least "${e}" 10; then
        not_met "${e}: the page heard ten characters of the note"
        job_end "${JOB}" 280
    elif kill_display "${e}"; then
        job_end "${JOB}" 280
        took=$((SECONDS - KILLED))
        reached="$(typed "${e}")"
        note "${e}: the job ended ${took} s after the kill; the page had heard ${reached} of ${#TEXT} characters"
        if [ "${reached}" -ge "${#TEXT}" ]; then not_met "${e}: the display was killed in the middle of the text"; else
            items_of
            note "${e}: typing: $(steps_said) | $(attempts_said)"
            equal "${e}: typing: the job ended within 60 s of the kill" "$([ "${took}" -le 60 ] && echo yes || echo "${took} s")" yes
            check "${e}: typing: four steps and the last page, goto ok" '(.items | length) == 5 and .items[0].step.ok == true' "${ITEMS}"
            check "${e}: typing: type is not ok" '.items[1].step.ok == false' "${ITEMS}"
            check "${e}: typing: type says browser_ended" '(.items[1].step.error // "") | startswith("browser_ended")' "${ITEMS}"
            check "${e}: typing: the steps after it did not run" '[.items[2, 3].step.ok] == [null, null]' "${ITEMS}"
            check "${e}: typing: the flow ended provider_error, flow_acted" '.items[-1].result | .outcome == "provider_error" and .reason == "flow_acted"' "${ITEMS}"
            check "${e}: typing: one attempt, which says browser_ended" \
                "[.items[-1].result.attempts[] | [.engine, .persona, .reason]] == [[\"${e}\",\"${PERSONA}\",\"browser_ended\"]]" "${ITEMS}"
        fi
        equal "${e}: typing: the form's page was asked for once" "$(count "${e}" GET /form)" 1
        equal "${e}: typing: the form was not sent" "$(count "${e}" POST /send)" 0

        echo "--> ${e}: the persona afterwards"
        plain "${e}" 3 "after a kill while typing"
        sound "${e}" "after a kill while typing"
        job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${SESSION}\",\"actions\":[
          {\"action\":\"goto\",\"url\":\"${SITE_A}/again?e=${e}\"},
          {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"back again\"},
          {\"action\":\"press\",\"key\":\"Enter\"},
          {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}]}"
        must expect 201 "${e}: a flow that types is accepted afterwards"
        job_end "${JOB}" 280
        check "${e}: afterwards: the flow that types succeeded" '.state == "succeeded"'
        items_of
        note "${e}: afterwards: $(steps_said) | $(attempts_said)"
        check "${e}: afterwards: it was ${e} that did it, at its one attempt" "[.items[-1].result.attempts[].engine] == [\"${e}\"]" "${ITEMS}"
        equal "${e}: afterwards: the server got the one form, as typed" \
            "$(record | jq -c --arg e "${e}" '[.[] | select(.e == $e and .path == "/send") | .body]')" '["note=back+again"]'
    fi

    # Kage closes the idle browser: then nothing is left.
    if gone_within 150 browsers "${e}"; then pass "${e}: after the idle close no browser and no display runs"; else
        fail "${e}: after the idle close no browser and no display runs" "$(browsers "${e}" | brief)"
    fi
    gone_within 20 x_files "${e}" || true
    equal "${e}: no display's file and no download directory is left in /tmp" "$(x_files "${e}" | tr '\n' ' ')" ""
    equal "${e}: the sidecar itself was not started again" "$(restarts "browser-${e}")" "${restarted}"
    if healthy "browser-${e}"; then pass "${e}: the sidecar is healthy"; else fail "${e}: the sidecar is healthy"; fi
    note "${e}: the site's record: $(site_record "${e}" | head -c 2500)"
    note "${e}: the sidecar's warnings and errors:"
    klog "browser-${e}" | grep -E '"level":"?(WARN|ERROR|FATAL|warn|error|fatal|40|50|60)' | cut -c 1-400 | tail -n 25
}

one chromium
one firefox
finish
