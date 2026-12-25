#!/usr/bin/env bash
# try: in each engine the browser process is killed while the hand types a note; the flow's end, what the site got, the persona's next pages, what is left behind
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

# Kage closes an idle browser after 45 s (not 5 min), so that "nothing is left
# once all is closed" can be asked within the try.
up KAGE__SCHEDULER__CONTEXT_IDLE=45s || exit 3

cat > "${OUT}/site.mjs" << 'EOF'
import http from 'node:http';
const log = [];
const head = '<!doctype html><html lang="en"><head><meta charset="utf-8"><link rel="stylesheet" href="/style.css">';
const form = (title, text, e) => `${head}<title>${title}</title></head><body><h1>${title}</h1><p>${text}</p>
<form method="post" action="/send?e=${e}"><label for="note">Your note</label>
<input id="note" name="note" type="text" autocomplete="off" size="80"> <button type="submit">Send</button></form>
<ol id="record"></ol><script src="/page.js"></script></body></html>`;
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
heard('loaded ' + location.pathname);`;
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const send = (type, body, extra = {}) => {
        res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store', ...extra });
        res.end(body);
      };
      if (url.pathname === '/record') return send('application/json', JSON.stringify(log));
      const e = url.searchParams.get('e') ?? '';
      log.push({
        method: req.method,
        path: url.pathname,
        e,
        cookie: /visit=1/.test(req.headers.cookie ?? ''),
        body: Buffer.concat(chunks).toString('utf8').slice(0, 600),
      });
      const html = 'text/html; charset=utf-8';
      const cookie = { 'set-cookie': 'visit=1; Max-Age=86400; Path=/' };
      if (url.pathname === '/form') return send(html, form('Leave a note', 'Write a few words about the weather and send them.', e), cookie);
      if (url.pathname === '/again') return send(html, form('Another note', 'One more short note, if you like.', e), cookie);
      if (url.pathname === '/plain')
        return send(html, `${head}<title>A quiet page</title></head><body><h1>A quiet page</h1><p>The garden is calm today and the gate stands open for anyone who passes.</p><ol id="record"></ol><script src="/page.js"></script></body></html>`, cookie);
      if (url.pathname === '/send')
        return send(html, `${head}<title>Kept</title></head><body><p id="thanks">Thank you, your note was kept.</p></body></html>`);
      if (url.pathname === '/page.js') return send('text/javascript', script);
      if (url.pathname === '/style.css') return send('text/css', 'body { font-family: sans-serif; max-width: 48rem; margin: 2rem auto } input { padding: .4rem; max-width: 100% }');
      if (url.pathname === '/heard' || url.pathname === '/favicon.ico') {
        res.writeHead(204).end();
        return;
      }
      res.writeHead(404, { 'content-type': 'text/plain' }).end('no such page');
    });
  })
  .listen(80, () => console.log('listening'));
EOF
serve try-a.test "${OUT}/site.mjs" || exit 3
SITE_A=http://try-a.test
TEXT='The river was quiet this morning and the boats went slowly past the old stone bridge while the light came up over the fields. A few birds went back to their nests along the bank and somebody on the far side was mending a fence. By noon the wind had turned and the clouds gathered over the hills, so we packed up and walked home again.'

# --- the site's record ------------------------------------------------------
record() { get "${SITE_A}/record"; }
# count <engine> <method> <path>
count() { record | jq --arg e "$1" --arg m "$2" --arg p "$3" '[.[] | select(.e == $e and .method == $m and .path == $p)] | length'; }
# heard_most <engine>: the longest the note has been, as the page told it.
heard_most() { record | jq --arg e "$1" '[.[] | select(.e == $e and .path == "/heard" and (.body | startswith("input "))) | .body[6:] | tonumber] | max // 0'; }
typed_at_least() { [ "$(heard_most "$1")" -ge "$2" ]; }
site_record() { record | jq -c --arg e "$1" '[.[] | select(.e == $e and (.body | startswith("input ") | not)) | {method, path, cookie, body}]'; }

# --- inside the sidecar's container, seen from outside ----------------------
# procs <engine>: pid ppid stat args; the pids are the host's.
procs() { docker top "$(_container "browser-$1")" -eww -o pid,ppid,stat,args 2> /dev/null | tail -n +2; }
browsers() { procs "$1" | grep -E '/opt/(google/chrome|camoufox)/|chrome_crashpad|Xvfb|<defunct>'; }
brief() { cut -c 1-170; }
mains() { procs "$1" | grep -E -- '(--user-data-dir=|-profile )/var/lib/kage/personas/' | grep -v -E -- '--type=|-contentproc'; }
displays() { procs "$1" | awk '$4 ~ /(^|\/)Xvfb$/ { print $1 }'; }
zombies() { procs "$1" | awk '$3 ~ /^Z/'; }
inside() { docker exec "$(_container "browser-$1")" sh -c "$2" 2> /dev/null; }
tmp_list() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1; find /tmp/.X11-unix -mindepth 1' | sort; }
downloads() { inside "$1" 'find /tmp -mindepth 1 -maxdepth 1 -name "kage-downloads-*"' | sort; }
ours_in_tmp() { tmp_list "$1" | grep -E '/kage-downloads-|/kage-print-|/playwright|/\.X[0-9]+-lock$|/\.X11-unix/X'; }
locks() { inside "$1" 'find /var/lib/kage/personas \( -path "*/user-data/Singleton*" -o -path "*/user-data/lock" \)'; }
# gone_within <seconds> <command ...>: until the command prints nothing.
gone_within() {
    local end=$((SECONDS + $1))
    shift
    while [ -n "$("$@")" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
# still_of <engine> <pids>: those of the pids that are still in the container.
still_of() { procs "$1" | awk -v list="$2" 'BEGIN { n = split(list, a); for (i = 1; i <= n; i++) old[a[i]] = 1 } $1 in old'; }

# --- one engine -------------------------------------------------------------
one() {
    local e="$1" persona session="try080-$1" main pid took killed restarted old_display old_download old_pids tmp_before items heard now
    echo "==> ${e}"
    must until_true 150 "${e}: no browser and no display runs before the try" gone_within 0 browsers "${e}"
    tmp_before="$(tmp_list "${e}")"
    restarted="$(restarts "browser-${e}")"

    call POST /v1/sessions "{\"id\":\"${session}\",\"domain\":\"try-a.test\",\"persona\":{\"engines\":[\"${e}\"]}}"
    must expect 201 "${e}: a session is opened, so that the next page is the same persona's"
    persona="$(value .persona.id)"
    equal "${e}: the session's persona is of that engine" "$(value .persona.engine)" "${e}"

    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${session}\",\"timeout_ms\":240000,\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/form?e=${e}\"},
      {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"${TEXT}\",\"timeout_ms\":150000},
      {\"action\":\"press\",\"key\":\"Enter\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000},
      {\"action\":\"extract\",\"include\":[\"dom\"]}]}"
    must expect 201 "${e}: the flow is accepted"

    must until_true 200 "${e}: the page heard 100 characters of the note" typed_at_least "${e}" 100
    equal "${e}: one browser process runs on a persona's profile" "$(mains "${e}" | wc -l | tr -d ' ')" 1
    main="$(mains "${e}" | head -n 1)"
    pid="$(awk '{ print $1 }' <<< "${main}")"
    [ -n "${pid}" ] || { fail "${e}: the browser process was found" "$(procs "${e}" | brief)"; return; }
    old_display="$(displays "${e}")"
    old_download="$(downloads "${e}")"
    old_pids="$(browsers "${e}" | grep -v -E 'Xvfb|/chrome_crashpad' | awk '{ print $1 }' | tr '\n' ' ')"
    equal "${e}: it has one display" "$(wc -w <<< "${old_display}" | tr -d ' ')" 1
    note "${e}: processes before the kill: $(wc -w <<< "${old_pids}") of the browser"
    sudo kill -KILL "${pid}" || { _bench "the browser could not be killed"; finish; }
    killed="${SECONDS}"

    job_end "${JOB}" 240
    took=$((SECONDS - killed))
    heard="$(heard_most "${e}")"
    note "${e}: the job ended ${took} s after the kill; the page had heard ${heard} of ${#TEXT} characters"
    if [ "${heard}" -ge "${#TEXT}" ]; then not_met "${e}: the browser was killed in the middle of the text"; fi
    equal "${e}: the job ended within 60 s of the kill" "$([ "${took}" -le 60 ] && echo yes || echo "${took} s")" yes
    check "${e}: the job is partial (its goto succeeded)" '.state == "partial"'

    call GET "/v1/jobs/${JOB}/items"
    items="${BODY}"
    check "${e}: there are six items, five steps and the last page" '.items | length == 6' "${items}"
    check "${e}: goto is ok" '.items[0].step.ok == true' "${items}"
    check "${e}: type is not ok and says browser_ended" '.items[1].step.ok == false and (.items[1].step.error // "" | startswith("browser_ended"))' "${items}"
    check "${e}: the steps after it did not run" '[.items[2, 3, 4] | [.state, .error, .step.ok]] == [["failed","not_run",null],["failed","not_run",null],["failed","not_run",null]]' "${items}"
    check "${e}: the flow ended provider_error, flow_acted" '.items[5].result | .outcome == "provider_error" and .reason == "flow_acted"' "${items}"
    check "${e}: one attempt, of that engine, that says browser_ended" "(.items[5].result.attempts | length) == 1 and .items[5].result.attempts[0].engine == \"${e}\" and .items[5].result.attempts[0].reason == \"browser_ended\"" "${items}"
    equal "${e}: the flow's page was asked for once" "$(count "${e}" GET /form)" 1
    equal "${e}: the form was not sent" "$(count "${e}" POST /send)" 0

    # The killed browser's own processes.
    if gone_within 30 still_of "${e}" "${old_pids}"; then pass "${e}: no process of the killed browser runs on"; else
        fail "${e}: no process of the killed browser runs on" "$(still_of "${e}" "${old_pids}" | brief)"
    fi
    equal "${e}: no zombie is left" "$(zombies "${e}" | brief)" ""
    equal "${e}: the sidecar itself was not started again" "$(restarts "browser-${e}")" "${restarted}"
    # The spec says both "closed and reported, never left in the table" and
    # "replaced as its context is opened next": what is there now is only said.
    note "${e}: right after the job: displays '$(displays "${e}" | tr '\n' ' ')' (the dead one's was ${old_display}), download directories: $(downloads "${e}" | tr '\n' ' ')"
    note "${e}: profile locks right after the job: $(locks "${e}" | sed 's~.*/~~' | tr '\n' ' ')"

    # The same persona, a plain fetch.
    fetch "${SITE_A}/plain?e=${e}" 3 "\"session_id\":\"${session}\""
    note "${e}: the next fetch took ${TOOK} s"
    expect 200 "${e}: the next fetch of that persona is answered"
    check "${e}: it is ok, by the same persona, at its first attempt" ".outcome == \"ok\" and .persona.id == \"${persona}\" and (.attempts | length) == 1 and .attempts[0].engine == \"${e}\"" "$(jq -c 'del(.dom_html)' <<< "${BODY}")"
    check "${e}: it holds the page, and the page's script ran" '.dom_html // "" | contains("A quiet page") and contains("loaded /plain")'
    equal "${e}: the flow's page was not asked for again (no restored tab)" "$(count "${e}" GET /form)" 1
    equal "${e}: still no form was sent" "$(count "${e}" POST /send)" 0
    note "${e}: the cookie the flow's page set came with the next page: $(record | jq --arg e "${e}" '[.[] | select(.e == $e and .path == "/plain") | .cookie] | first')"
    now="$(displays "${e}")"
    equal "${e}: one display, the new browser's" "$(wc -w <<< "${now}" | tr -d ' ') $([ "${now}" != "${old_display}" ] && echo new)" "1 new"
    now="$(downloads "${e}")"
    equal "${e}: one download directory, not the dead browser's" "$(grep -c . <<< "${now}") $(grep -c -x -F "${old_download:-none}" <<< "${now}")" "1 0"
    equal "${e}: one browser process on a profile" "$(mains "${e}" | wc -l | tr -d ' ')" 1

    # Does the hand reach the page of the browser that came in its place?
    job "{\"type\":\"flow\",\"level\":3,\"session_id\":\"${session}\",\"actions\":[
      {\"action\":\"goto\",\"url\":\"${SITE_A}/again?e=${e}\"},
      {\"action\":\"type\",\"selector\":\"#note\",\"text\":\"back again\"},
      {\"action\":\"press\",\"key\":\"Enter\"},
      {\"action\":\"wait_for\",\"selector\":\"#thanks\",\"timeout_ms\":15000}]}"
    must expect 201 "${e}: a second flow is accepted"
    job_end "${JOB}" 240
    check "${e}: the second flow succeeded" '.state == "succeeded"'
    if [ "$(value .state)" != succeeded ]; then
        call GET "/v1/jobs/${JOB}/items"
        note "$(jq -c '[.items[] | {state, error, step}]' <<< "${BODY}" | head -c 1500)"
    fi
    equal "${e}: its form was sent once, with what was typed" "$(record | jq -c --arg e "${e}" '[.[] | select(.e == $e and .path == "/send") | .body]')" '["note=back+again"]'

    # Kage closes the idle browser: then nothing of either is left.
    if gone_within 150 browsers "${e}"; then pass "${e}: after the idle close no browser and no display runs"; else
        fail "${e}: after the idle close no browser and no display runs" "$(browsers "${e}" | brief)"
    fi
    gone_within 20 ours_in_tmp "${e}" || true
    equal "${e}: no download or print directory, no display file is left in /tmp" "$(ours_in_tmp "${e}" | tr '\n' ' ')" ""
    equal "${e}: no profile is locked" "$(locks "${e}" | sed 's~.*/~~' | tr '\n' ' ')" ""
    note "${e}: entries of /tmp that were not there before: $(comm -13 <(echo "${tmp_before}") <(tmp_list "${e}") | tr '\n' ' ')"
    equal "${e}: the form of the killed flow was never sent late" "$(count "${e}" GET /form) $(record | jq --arg e "${e}" '[.[] | select(.e == $e and .path == "/send" and (.body | contains("river")))] | length')" "1 0"
    if healthy "browser-${e}"; then pass "${e}: the sidecar is healthy"; else fail "${e}: the sidecar is healthy"; fi
    note "${e}: the site's record: $(site_record "${e}" | head -c 1500)"
    note "${e}: the sidecar's warnings and errors: $(klog "browser-${e}" | grep -E '"level":"(WARN|ERROR|FATAL)"' | jq -r -R 'fromjson? | .fields.message' 2> /dev/null | sort | uniq -c | tr '\n' ';' | head -c 900)"
}

one chromium
one firefox
finish
