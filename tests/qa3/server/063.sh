#!/usr/bin/env bash
# try: a receiver of webhooks with a bad day: down five minutes, 500, a redirect, a hang, slow, 410, one bad path, Retry-After, five jobs at once, progress; then the server stopped and killed in the middle of a send
# limit: 50m
#
# The numbers in the checks are those of "Expected" in agents/063.md. The
# receiver is this try's own (try-b.test): every behaviour has a port of its
# own, so each is a receiver of its own whether Kage takes a receiver to be an
# origin or a URL. It checks each signature with the runbook's words alone.
# The documented schedule (30 s, 2 min, 8 min) is left as it ships for the
# first part; the last part starts the server again with 1 s, doubling, to
# see all six attempts.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SECRET063="receiver-of-063-$(date +%s)-${RANDOM}${RANDOM}"
MARK=pathmark063zz
R=http://try-b.test

ORIGINS="\"${HOOKS}\""
for p in $(seq 8101 8119); do ORIGINS+=",\"${R}:${p}\""; done

up "KAGE__WEBHOOKS__ALLOWED_ORIGINS=[${ORIGINS}]" "KAGE__WEBHOOKS__PRIVATE_ORIGINS=[${ORIGINS}]" \
    KAGE__WEBHOOKS__FIRST_RETRY=30s KAGE__JOBS__MAX_RUNNING=32 KAGE__JOBS__MAX_OPEN_PER_KEY=500 \
    KAGE__SERVER__REQUESTS_PER_MINUTE=0 || exit 3

# --- the receiver -------------------------------------------------------------
cat > "${OUT}/receiver.mjs" <<'JS'
// The receiver of try 063. A request's query says what to answer, one step per
// request of the same URL, the last step for ever:
//   204 | 500 | ...         that status
//   r302:<port>:<path>      a redirect to another origin
//   r307same                a redirect to /same063 here
//   ra503:<s> | rad503:<s>  that status, Retry-After in seconds | as a date
//   hang                    no answer at all
//   slow:<ms>               204 after that long
//   drip                    200 at once, a body that takes 30 s
// Port 80: /__log (JSON), /__down?port=&s= (close that port for s seconds).
import http from 'node:http';
import crypto from 'node:crypto';

const secret = process.argv[2];
const log = [];
const ups = [];
const counts = new Map();
const live = new Map();
const servers = new Map();

// docs/runbooks/api.md, "Webhooks": nothing but its words.
function verify(headers, rawBody) {
  const expected = 'sha256=' + crypto.createHmac('sha256', secret)
    .update(headers['x-kage-timestamp'] + '.' + rawBody).digest('hex');
  const fresh = Math.abs(Date.now() / 1000 - Number(headers['x-kage-timestamp'])) <= 300;
  const given = String(headers['x-kage-signature'] ?? '');
  if (given.length !== expected.length) return false;
  return fresh && crypto.timingSafeEqual(Buffer.from(expected), Buffer.from(given));
}

function handler(port) {
  return (req, res) => {
    const at = Date.now();
    live.set(port, (live.get(port) ?? 0) + 1);
    const concurrent = live.get(port);
    let record = null;
    res.on('close', () => {
      live.set(port, live.get(port) - 1);
      if (record && !res.writableFinished) record.closed_before = true;
    });
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const rawBody = Buffer.concat(chunks);
      const url = new URL(req.url, 'http://receiver');
      let body = null;
      try {
        body = JSON.parse(rawBody.toString('utf8'));
      } catch {
        // kept as null
      }
      record = {
        n: log.length + 1, port, path: url.pathname, at, concurrent, method: req.method,
        event: req.headers['x-kage-event'] ?? null, delivery: req.headers['x-kage-delivery'] ?? null,
        ts: req.headers['x-kage-timestamp'] ?? null, ok: verify(req.headers, rawBody),
        ua: req.headers['user-agent'] ?? null, ct: req.headers['content-type'] ?? null,
        body, answered: null, answered_at: null, closed_before: false,
      };
      log.push(record);
      console.log(new Date(at).toISOString(), port, url.pathname, record.event, record.delivery);
      const plan = (url.searchParams.get('plan') ?? '204').split('_');
      const key = `${port}|${req.url}`;
      const k = counts.get(key) ?? 0;
      counts.set(key, k + 1);
      const step = plan[Math.min(k, plan.length - 1)];
      const answer = (status, headers = {}) => {
        if (res.destroyed) {
          record.closed_before = true;
          return;
        }
        res.writeHead(status, headers);
        res.end();
        record.answered = status;
        record.answered_at = Date.now();
      };
      let found;
      if (step === 'hang') return;
      else if ((found = /^slow:(\d+)$/.exec(step))) setTimeout(() => answer(204), Number(found[1]));
      else if ((found = /^r302:(\d+):(.+)$/.exec(step))) answer(302, { location: `http://try-b.test:${found[1]}${found[2]}` });
      else if (step === 'r307same') answer(307, { location: '/same063' });
      else if ((found = /^ra(\d{3}):(\d+)$/.exec(step))) answer(Number(found[1]), { 'retry-after': found[2] });
      else if ((found = /^rad(\d{3}):(\d+)$/.exec(step)))
        answer(Number(found[1]), { 'retry-after': new Date(Date.now() + Number(found[2]) * 1000).toUTCString() });
      else if (step === 'drip') {
        res.writeHead(200, { 'content-type': 'text/plain' });
        res.flushHeaders();
        record.answered = 200;
        record.answered_at = Date.now();
        let sent = 0;
        const timer = setInterval(() => {
          res.write('.');
          sent += 1;
          if (sent === 10) {
            clearInterval(timer);
            res.end();
          }
        }, 3000);
        res.on('close', () => clearInterval(timer));
      } else answer(Number(step));
    });
  };
}

function start(port) {
  const server = http.createServer(handler(port));
  server.listen(port, '0.0.0.0');
  servers.set(port, server);
}
for (let port = 8101; port <= 8119; port += 1) start(port);

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://control');
    if (url.pathname === '/__down') {
      const port = Number(url.searchParams.get('port'));
      const server = servers.get(port);
      server.close();
      server.closeAllConnections();
      setTimeout(() => {
        start(port);
        ups.push({ port, at: Date.now() });
      }, Number(url.searchParams.get('s')) * 1000);
      res.end('down');
      return;
    }
    res.end(JSON.stringify({ log, ups, now: Date.now() }));
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-b.test "${OUT}/receiver.mjs" "${SECRET063}" || exit 3

# --- the pages ----------------------------------------------------------------
words='<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp.</p>'
route() { page "{\"path\":\"$1\",\"body\":\"<h1>Page</h1>${words}\",\"delay_ms\":$2${3:+,$3}}"; }
route /ok063 1000 || exit 3
route /p063 1500 || exit 3
route /q063 3000 || exit 3
route /hold063 20000 || exit 3
route /bad063 1000 '"status":500' || exit 3
u() { echo "http://page-$1.test:8091$2"; }
urls() { jq --null-input --compact-output '$ARGS.positional' --args "$@"; }

# --- helpers --------------------------------------------------------------
declare -A J
# mk <name> <port> <plan> <path> <urls, a JSON array> [more members of webhook]
mk() {
    job "{\"type\":\"batch\",\"urls\":$5,\"defaults\":{\"level\":0,\"max_retries\":0},\"webhook\":{\"url\":\"${R}:$2$4?plan=$3&t=${MARK}\",\"secret\":\"${SECRET063}\"${6:+,$6}}}"
    if [ -z "${JOB}" ]; then fail "setup: the job $1 was taken" "HTTP ${STATUS} ${BODY}"; J[$1]=00000000-0000-0000-0000-000000000000; return 1; fi
    J[$1]="${JOB}"
}
rlog() { get "${R}/__log"; }
# recs <port> [log]: what that port got, as a JSON array.
recs() { jq --compact-output --argjson p "$1" '[.log[] | select(.port == $p)]' <<< "${2-$(rlog)}"; }
# of the end event of a job:
did() { sql "SELECT id FROM webhook_deliveries WHERE job_id = '${J[$1]}' AND event <> 'job.progress'"; }
dstate() { sql "SELECT state FROM webhook_deliveries WHERE job_id = '${J[$1]}' AND event <> 'job.progress'"; }
tries() { sql "SELECT attempts FROM webhook_deliveries WHERE job_id = '${J[$1]}' AND event <> 'job.progress'"; }
told() { local n; for n in "$@"; do [ "$(dstate "$n")" = delivered ] || return 1; done; }
# gaps <delivery id>: seconds from the end of each attempt to the start of the next.
gaps() { sql "SELECT string_agg(round(extract(epoch FROM (a.started_at - (p.started_at + p.duration_ms * interval '1 millisecond')))::numeric, 1)::text, ' ' ORDER BY a.n) FROM webhook_attempts a JOIN webhook_attempts p ON p.delivery_id = a.delivery_id AND p.n = a.n - 1 WHERE a.delivery_id = '$1'"; }
said() { sql "SELECT string_agg(coalesce(status::text, error), ' ' ORDER BY n) FROM webhook_attempts WHERE delivery_id = '$1'"; }
# waited <name>: seconds from the job's end to the first attempt at its end event.
waited() { sql "SELECT round(extract(epoch FROM ((SELECT min(a.started_at) FROM webhook_attempts a JOIN webhook_deliveries d ON d.id = a.delivery_id WHERE d.job_id = j.id AND d.event <> 'job.progress') - j.finished_at))) FROM jobs j WHERE j.id = '${J[$1]}'"; }
# on_schedule <what> <gaps> <documented waits>: each within a fifth, and the polls.
on_schedule() {
    if awk -v g="$2" -v b="$3" 'BEGIN { n = split(g, x, " "); m = split(b, y, " "); if (n != m) exit 1; for (i = 1; i <= m; i++) if (x[i] < 0.8 * y[i] - 0.5 || x[i] > 1.2 * y[i] + 4) exit 1 }'; then
        pass "$1 (gaps: $2 s)"
    else
        fail "$1" "gaps: $2 s, documented: $3 s, each moved by up to a fifth"
    fi
}
table() {
    sql "SELECT right(d.origin, 4), d.event, d.state, d.attempts, to_char(d.created_at, 'HH24:MI:SS'), coalesce(to_char(d.next_attempt_at, 'HH24:MI:SS'), '-'), (SELECT string_agg(to_char(a.started_at, 'HH24:MI:SS') || '=' || coalesce(a.status::text, a.error) || '/' || a.duration_ms, ' ' ORDER BY a.n) FROM webhook_attempts a WHERE a.delivery_id = d.id), left(d.job_id::text, 4) || right(d.job_id::text, 6) FROM webhook_deliveries d ORDER BY d.origin, d.created_at" | sed 's/^/     | /'
}

# --- first: one good day, and a check that can fail ---------------------------
note "a healthy receiver"
mk OK 8115 204 /ok "$(urls "$(u a '/ok063?j=ok')")" || finish
job_end "${J[OK]}" 120
must until_true 30 "1: the healthy receiver was told of the first job" told OK
L="$(rlog)"
must equal "4: the runbook's words verify it" "$(recs 8115 "${L}" | jq -c '[.[].ok]')" '[true]'
dc exec -T world node -e "fetch('${R}:8115/forged', {method: 'POST', headers: {'x-kage-timestamp': String(Math.floor(Date.now() / 1000)), 'x-kage-signature': 'sha256=' + '0'.repeat(64)}, body: '{}'}).then(() => 0)" > /dev/null 2>&1
equal "setup: the receiver's check says no to a signature that is wrong" "$(recs 8115 | jq -c '[.[] | select(.path == "/forged") | .ok]')" '[false]'

# --- the bad day ----------------------------------------------------------
T0=${SECONDS}
equal "setup: port 8101 is closed for five minutes" "$(get "${R}/__down?port=8101&s=300")" down

note "five jobs that end at once, to the receiver that is down"
mk A 8101 204 /five "$(urls "$(u a '/q063?j=A')")"
mk B 8101 204 /five "$(urls "$(u b '/bad063?j=B')")"
mk C 8101 204 /five "$(urls "$(u c '/q063?j=C')" "$(u c '/bad063?j=C')")"
mk D 8101 204 /five "$(urls "$(u d '/hold063?j=D')" "$(u d '/ok063?j=D')")"
mk F 8101 204 /five "$(urls "$(u e '/q063?j=F')")"
held_asked() { [ "$(asked '/hold063?j=D')" -ge 1 ]; }
until_true 90 "the page of the job that will be cancelled is under way" held_asked
call POST "/v1/jobs/${J[D]}/cancel"
expect 200 "setup: the job D is cancelled with its page under way"
note "five more to one that says 500 twice"
for n in 1 2 3 4 5; do
    letters=(x a b c d e)
    mk "G${n}" 8102 500_500_204 /five "$(urls "$(u "${letters[n]}" "/q063?j=G${n}")")"
done
note "five more to one that answers after 8 s"
for n in 1 2 3 4 5; do
    mk "H${n}" 8105 slow:8000 /slow "$(urls "$(u "${letters[n]}" "/q063?j=H${n}")")"
done
mk REDIRECT 8103 r302:8109:/stolen_r307same_204 /moved "$(urls "$(u a '/ok063?j=redirect')")"
mk HANG 8104 hang_204 /hang "$(urls "$(u b '/ok063?j=hang')")"
mk DRIP 8106 drip /drip "$(urls "$(u c '/ok063?j=drip')")"
mk AFTER 8110 ra503:90_204 /after "$(urls "$(u d '/ok063?j=after')")"
mk DATE 8111 rad503:90_204 /date "$(urls "$(u e '/ok063?j=date')")"
mk DAY 8112 ra503:86400 /day "$(urls "$(u a '/ok063?j=day')")"
mk ONE 8119 500_500_500_204 /one "$(urls "$(u b '/ok063?j=one')")"
note "two jobs whose path is gone, one path that is wrong for a while, then good ones at the same two receivers"
mk GONE1 8107 410 /gone "$(urls "$(u c '/ok063?j=gone1')")"
mk GONE2 8107 410 /gone "$(urls "$(u d '/ok063?j=gone2')")"
mk WRONG 8108 404_404_404_204 /wrong "$(urls "$(u e '/ok063?j=wrong')")"
job_end "${J[GONE1]}" 120
job_end "${J[GONE2]}" 120
job_end "${J[WRONG]}" 120
mk GOOD7 8107 204 /good "$(urls "$(u a '/ok063?j=good7')")"
mk GOOD8 8108 204 /good "$(urls "$(u b '/ok063?j=good8')")"
note "progress: a healthy receiver, and one that refuses the first"
mk P 8113 204 /progress "$(urls "$(u f '/p063?n=1')" "$(u f '/p063?n=2')" "$(u f '/p063?n=3')" "$(u f '/p063?n=4')" "$(u f '/p063?n=5')" "$(u f '/p063?n=6')")" '"progress_every":2'
mk Q 8114 500_204 /progress "$(urls "$(u e '/q063?n=1')" "$(u e '/q063?n=2')" "$(u e '/q063?n=3')" "$(u e '/q063?n=4')")" '"progress_every":1'

for n in A B C D F G1 G2 G3 G4 G5 H1 H2 H3 H4 H5 REDIRECT HANG DRIP AFTER DATE DAY ONE GOOD7 GOOD8 P Q; do
    job_end "${J[$n]}" 180
done
note "all jobs have ended $((SECONDS - T0)) s after the port went down"
equal "setup: the states of A B C D F" "$(for n in A B C D F; do sql "SELECT state FROM jobs WHERE id = '${J[$n]}'"; done | tr '\n' ' ')" "succeeded failed partial cancelled succeeded "

mk WHILE 8115 204 /ok "$(urls "$(u a '/ok063?j=while')")"
job_end "${J[WHILE]}" 120
until_true 20 "13: a healthy receiver is told within 20 s while another is down and one hangs" told WHILE

until_true 150 "5: the five jobs at the slow receiver were told" told H1 H2 H3 H4 H5
L="$(rlog)"
equal "5: the slow receiver got each once" "$(recs 8105 "${L}" | jq length)" 5
equal "11: never two at once at the slow receiver" "$(recs 8105 "${L}" | jq '[.[].concurrent] | max')" 1
equal "5: and each took one attempt" "$(for n in H1 H2 H3 H4 H5; do tries "$n"; done | tr '\n' ' ')" "1 1 1 1 1 "

until_true 30 "5: the 200 with a body of 30 s is a delivery" told DRIP
equal "5: in one attempt" "$(tries DRIP) $(said "$(did DRIP)")" "1 200"

until_true 90 "6: the event that hung came again and was taken" told HANG
equal "6: the hang is a timeout, then taken" "$(said "$(did HANG)")" "timeout 204"
on_schedule "7: and the retry after a hang keeps the schedule" "$(gaps "$(did HANG)")" "30"

# --- one request per step, not one per job --------------------------------
down_tried() { [ "$(sql "SELECT max(attempts) FROM webhook_deliveries WHERE origin = '${R}:8101'")" -ge 3 ]; }
must until_true 240 "the receiver that is down has been tried three times" down_tried
equal "setup: and it is still down" "$(rlog | jq '[.ups[] | select(.port == 8101)] | length')" 0
equal "12: of the five events one was tried, the others not once" \
    "$(sql "SELECT count(*), count(*) FILTER (WHERE attempts > 0), sum(attempts) FROM webhook_deliveries WHERE origin = '${R}:8101'")" "5|1|3"
equal "17: the error of a receiver that is down is connect" "$(sql "SELECT DISTINCT a.error FROM webhook_attempts a JOIN webhook_deliveries d ON d.id = a.delivery_id WHERE d.origin = '${R}:8101'")" connect
call GET "/v1/jobs/${J[A]}"
note "the job A while its receiver is down: $(jq -c '.webhook' <<< "${BODY}")"
check "16: the job's log says pending, when next, and why" '.webhook.deliveries | length == 1 and (.[0] | .state == "pending" and .next_attempt_at != null and (.attempts == 0 or .last_error == "connect"))'
check "16: and it has the time of the last attempt, as S §16.6 and the runbook say" '.webhook.deliveries[0] | has("last_attempt_at") or has("attempted_at") or has("last_at")'

# --- redirect, 410, Retry-After, 500 twice ----------------------------------
until_true 260 "8: the event that was sent elsewhere came again and was taken" told REDIRECT
equal "8: the two redirects are failures, then taken" "$(said "$(did REDIRECT)")" "302 307 204"
on_schedule "7: after a redirect the schedule" "$(gaps "$(did REDIRECT)")" "30 120"
L="$(rlog)"
equal "8: nothing came where the redirect pointed, on another origin" "$(recs 8109 "${L}" | jq length)" 0
equal "8: nor on its own" "$(recs 8103 "${L}" | jq '[.[] | select(.path == "/same063")] | length')" 0

until_true 200 "10: the Retry-After of 90 s: told" told AFTER
equal "10: the next attempt waited the 90 s asked for, not the 30 s of the schedule" "$(awk -v g="$(gaps "$(did AFTER)")" 'BEGIN { print (g >= 89 && g <= 100) ? "yes" : "waited " g " s" }')" yes
until_true 200 "10: the Retry-After as a date: told" told DATE
note "Retry-After as a date 90 s ahead: waited $(gaps "$(did DATE)") s"
equal "10: the next attempt waited for the date in Retry-After (90 s ahead)" "$(awk -v g="$(gaps "$(did DATE)")" 'BEGIN { print (g >= 85 ? "yes" : "no") }')" yes
day="$(sql "SELECT d.state, round(extract(epoch FROM d.next_attempt_at - (SELECT max(started_at) FROM webhook_attempts WHERE delivery_id = d.id))) FROM webhook_deliveries d WHERE d.job_id = '${J[DAY]}'")"
equal "10: a Retry-After of a day is taken as an hour" "$(awk -F'|' -v r="${day}" 'BEGIN { split(r, x, "|"); print (x[1] == "pending" && x[2] >= 3590 && x[2] <= 3610) ? "yes" : r }')" yes

until_true 300 "12: the five at the receiver that said 500 twice were told" told G1 G2 G3 G4 G5
L="$(rlog)"
equal "12: it got 2 refused requests and 5 taken, not one refusal per job" \
    "$(recs 8102 "${L}" | jq -c '[([.[] | select(.answered == 500)] | length), ([.[] | select(.answered == 204)] | length)]')" '[2,5]'
equal "12: both refused ones were the same event" "$(recs 8102 "${L}" | jq '[.[] | select(.answered == 500) | .delivery] | unique | length')" 1
equal "12: once the probe was taken the others followed within 10 s" \
    "$(recs 8102 "${L}" | jq '[.[] | select(.answered == 204) | .at] | (max - min) <= 10000')" true
equal "11: never two at once there" "$(recs 8102 "${L}" | jq '[.[].concurrent] | max')" 1

until_true 300 "9: the good job after two that are gone was told at last" told GOOD7
equal "9: the gone ones ended at once, one attempt each" "$(for n in GONE1 GONE2; do echo "$(dstate "$n"):$(tries "$n"):$(said "$(did "$n")")"; done | tr '\n' ' ')" "failed:1:410 failed:1:410 "
w="$(waited GOOD7)"
note "the good job behind two 410s was first tried ${w} s after its end"
equal "9: a 410 for one job holds up no other job's event (first tried within 25 s)" "$([ "${w}" -le 25 ] && echo yes || echo "${w} s")" yes

# --- the receiver comes back ------------------------------------------------
back() { [ "$(rlog | jq '[.ups[] | select(.port == 8101)] | length')" -ge 1 ]; }
must until_true 320 "the port is open again" back
note "it is open again $((SECONDS - T0)) s after it closed"
until_true 620 "14: everything the receiver missed was told afterwards" told A B C D F
L="$(rlog)"
probe="$(sql "SELECT id FROM webhook_deliveries WHERE origin = '${R}:8101' ORDER BY attempts DESC, created_at LIMIT 1")"
on_schedule "14: the event that probed the receiver kept 30 s, 2 min, 8 min" "$(gaps "${probe}")" "30 120 480"
equal "14: the receiver got five events, each once" "$(recs 8101 "${L}" | jq -c '[length, ([.[].delivery] | unique | length)]')" '[5,5]'
equal "12: the four that waited were tried once, the probe four times" \
    "$(sql "SELECT string_agg(attempts::text, ' ' ORDER BY attempts) FROM webhook_deliveries WHERE origin = '${R}:8101'")" "1 1 1 1 4"

until_true 320 "7: one event alone, refused three times, was told" told ONE
on_schedule "7: one event alone keeps 30 s, 2 min, 8 min" "$(gaps "$(did ONE)")" "30 120 480"

until_true 320 "12: the good job beside a path that was wrong for a while was told" told GOOD8
w="$(waited GOOD8)"
note "the good job beside the wrong path was first tried ${w} s after its end; the wrong one: $(said "$(did WRONG)"), gaps $(gaps "$(did WRONG)")"
equal "12: one path that answers 404 does not keep another path of that host untold (first tried within 60 s)" "$([ "${w}" -le 60 ] && echo yes || echo "${w} s")" yes

# --- progress ---------------------------------------------------------------
pending_none() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id IN ('${J[P]}', '${J[Q]}') AND state = 'pending'")" = 0 ]; }
until_true 60 "15: nothing of the two jobs with progress waits" pending_none
L="$(rlog)"
note "progress at the healthy receiver: $(recs 8113 "${L}" | jq -c '[.[] | [.event, .body.job.state, (.body.job.items | .succeeded + .failed + .cancelled)]]')"
equal "15: progress at 2 and 4 items over, then the end at 6, nothing else" \
    "$(recs 8113 "${L}" | jq -c '[.[] | [.event, (.body.job.items | .succeeded + .failed + .cancelled)]]')" \
    '[["job.progress",2],["job.progress",4],["job.completed",6]]'
equal "15: a progress shows a job that has not ended" "$(recs 8113 "${L}" | jq '[.[] | select(.event == "job.progress") | .body.job.finished_at] | all(. == null)')" true
call GET "/v1/jobs/${J[Q]}"
note "the refusing receiver got: $(recs 8114 "${L}" | jq -c '[.[] | [.event, .answered]]'); the job's log: $(jq -c '[.webhook.deliveries[] | [.type, .state, .attempts, .last_status]]' <<< "${BODY}")"
check "15: the end event came, what waited before it is superseded, nothing pending" \
    '.webhook.deliveries | ([.[] | select(.type == "job.completed" and .state == "delivered")] | length == 1) and ([.[] | select(.type == "job.progress")] | all(.state == "superseded" or .state == "delivered"))'
equal "15: no progress came after the end" "$(recs 8114 "${L}" | jq '[.[].event] | index("job.completed") == (length - 1)')" true

# --- everything that came ---------------------------------------------------
L="$(rlog)"
ALL="$(jq -c '[.log[] | select(.path != "/forged")]' <<< "${L}")"
note "$(jq length <<< "${ALL}") requests came to the receiver"
equal "4: every one verifies by the runbook's words" "$(jq '[.[] | select(.ok | not)] | length' <<< "${ALL}")" 0
equal "4: the delivery header is the body's id, the event header its type" "$(jq '[.[] | select(.delivery != .body.id or .event != .body.type)] | length' <<< "${ALL}")" 0
equal "4: POST, JSON, and kage says who it is" "$(jq '[.[] | select((.method != "POST") or (.ct != "application/json") or ((.ua // "") | startswith("kage/") | not))] | length' <<< "${ALL}")" 0
equal "4: each attempt at one event is signed at its own time" "$(jq '[group_by(.delivery)[] | select(([.[].ts] | unique | length) != length)] | length' <<< "${ALL}")" 0
equal "3: the body has id, type, created_at, job" "$(jq -c '[.[] | .body | keys] | unique' <<< "${ALL}")" '[["created_at","id","job","type"]]'
equal "3: no page, proxy or persona id in any body" "$(jq '[.[] | .body | tostring | select(test("page-[a-f]\\.test|proxy-[abc]|persona_id"))] | length' <<< "${ALL}")" 0
equal "1: each job's end was taken once, and only once" \
    "$(jq -c '[.[] | select(.event != "job.progress" and .answered != null and .answered < 300)] | group_by(.body.job.id) | map(length) | unique' <<< "${ALL}")" '[1]'
equal "1: and one event of the end per job came" "$(jq '[.[] | select(.event != "job.progress")] | group_by(.body.job.id) | map(select(([.[].delivery] | unique | length) != 1)) | length' <<< "${ALL}")" 0
equal "2: a succeeded job is job.completed, a failed one job.failed" \
    "$(jq '[.[] | select((.body.job.state == "succeeded" and .event != "job.completed" and .event != "job.progress") or (.body.job.state == "failed" and .event != "job.failed"))] | length' <<< "${ALL}")" 0
note "2: partial is told as $(jq -r --arg j "${J[C]}" '[.[] | select(.body.job.id == $j) | .event] | unique | join(",")' <<< "${ALL}"), cancelled as $(jq -r --arg j "${J[D]}" '[.[] | select(.body.job.id == $j) | .event] | unique | join(",")' <<< "${ALL}")"
differ=''
for n in "${!J[@]}"; do
    mine="$(jq -cS --arg j "${J[$n]}" '[.[] | select(.body.job.id == $j and .event != "job.progress")] | last // empty | .body.job | (.webhook.deliveries) |= []' <<< "${ALL}")"
    [ -n "${mine}" ] || continue
    call GET "/v1/jobs/${J[$n]}"
    now="$(jq -cS '(.webhook.deliveries) |= []' <<< "${BODY}")"
    [ "${mine}" = "${now}" ] || differ+="$n told: ${mine}"$'\n'"$n shows: ${now}"$'\n'
    if grep --quiet -e "${MARK}" -e "${SECRET063}" <<< "${BODY}"; then differ+="$n shows the secret or the path of its webhook"$'\n'; fi
done
if [ -z "${differ}" ]; then pass "3: every job's end said what the job shows, and no job shows its webhook's path or secret"; else fail "3: every job's end said what the job shows (20: and shows no path or secret)" "${differ}"; fi
equal "3: the job in a body has no deliveries" "$(jq -c '[.[].body.job.webhook.deliveries | length] | unique' <<< "${ALL}")" '[0]'
call GET '/v1/jobs?limit=200'
equal "20: nor does the list of jobs show a path or a secret" "$(grep -c -e "${MARK}" -e "${SECRET063}" <<< "${BODY}")" 0

# attempts, as the store says, against what came (every receiver but the closed one)
wrong=''
while IFS='|' read -r id origin state n; do
    [ -n "${id}" ] || continue
    [ "${origin}" != "${R}:8101" ] || continue
    came="$(jq --arg d "${id}" '[.[] | select(.delivery == $d)] | length' <<< "${ALL}")"
    [ "${came}" = "${n}" ] || wrong+="${origin} ${state}: the log says ${n} attempts, ${came} requests came"$'\n'
done <<< "$(sql "SELECT id, origin, state, attempts FROM webhook_deliveries WHERE origin LIKE '${R}:%'")"
if [ -z "${wrong}" ]; then pass "16: the attempts of each event are the requests that came"; else fail "16: the attempts of each event are the requests that came" "${wrong}"; fi

# --- the counters, before the server is started again ----------------------
call GET /metrics '' "$(admin)"
METRICS="${BODY}"
grep '^kage_webhook_deliveries' <<< "${METRICS}" | sed 's/^/     | /'
counted() { grep '^kage_webhook_deliveries_total{' <<< "${METRICS}" | grep "result=\"$1\"" | awk '{ s += $NF } END { print s + 0 }'; }
equal "21: delivered, retry and failed add up to the store's attempts" \
    "$(($(counted delivered) + $(counted retry) + $(counted failed))) $(counted delivered) $(counted failed)" \
    "$(sql "SELECT count(*) || ' ' || count(*) FILTER (WHERE status BETWEEN 200 AND 299) FROM webhook_attempts") $(sql "SELECT count(*) FROM webhook_deliveries WHERE state = 'failed'")"
equal "21: the pending gauge is what waits (the event told to come in an hour)" \
    "$(grep '^kage_webhook_deliveries_pending' <<< "${METRICS}" | awk '{ print int($NF) }')" \
    "$(sql "SELECT count(*) FROM webhook_deliveries WHERE state = 'pending'")"
note "the deliveries of the first part:"
table
klog > "${OUT}/kage-first-part.log"

# --- stop and kill in the middle of a send ----------------------------------
note "the server again, with 1 s doubling for the last part"
setting KAGE__WEBHOOKS__FIRST_RETRY=1s KAGE__WEBHOOKS__BACKOFF_FACTOR=2
recreate kage > /dev/null 2>&1
must ready 180

# arrived <path>: the request to that path has come to port 8116 and is not answered.
open_at() { [ "$(recs 8116 | jq --arg p "$1" '[.[] | select(.path == $p)] | length')" -ge 1 ]; }
of_path() { jq -c --arg p "$1" '[.log[] | select(.port == 8116 and .path == $p)]' <<< "$(rlog)"; }

mk STOP 8116 slow:8000 /stop "$(urls "$(u a '/ok063?j=stop')")"
must until_true 90 "a send is under way at the slow receiver (stop)" open_at /stop
before="$(of_path /stop | jq -r '.[0].answered')"
begun=${SECONDS}
svc stop kage > /dev/null 2>&1
note "the stop took $((SECONDS - begun)) s; unanswered when it was asked: ${before}"
[ "${before}" = null ] || not_met "19: the send was still open when the server was told to stop"
note "after the stop the receiver's record: $(of_path /stop | jq -c '[.[] | [.answered, .closed_before]]')"
svc start kage > /dev/null 2>&1
must ready 180
until_true 90 "19: after a stop in a send the job's log says delivered" told STOP
S="$(of_path /stop)"
note "stop: $(jq -c '[.[] | [.answered, .closed_before]]' <<< "${S}"), attempts $(tries STOP)"
equal "19: the receiver got it under one id, and its 2xx reached the server at least once" "$(jq -c '[([.[].delivery] | unique | length), ([.[] | select(.answered == 204 and (.closed_before | not))] | length >= 1)]' <<< "${S}")" '[1,true]'
equal "19: a clean stop lets the send end: one request" "$(jq length <<< "${S}")" 1

mk KILL 8116 slow:8000 /kill "$(urls "$(u b '/ok063?j=kill')")"
must until_true 90 "a send is under way at the slow receiver (kill)" open_at /kill
before="$(of_path /kill | jq -r '.[0].answered')"
svc kill kage > /dev/null 2>&1
[ "${before}" = null ] || not_met "19: the send was still open when the server was killed"
svc start kage > /dev/null 2>&1
must ready 180
begun=${SECONDS}
until_true 120 "19: after a kill in a send the event is sent again and the log says delivered" told KILL
note "told $((SECONDS - begun)) s after ready"
K="$(of_path /kill)"
note "kill: $(jq -c '[.[] | [.answered, .closed_before, .ok]]' <<< "${K}"), attempts $(tries KILL)"
equal "19: two requests, one id, the second taken" "$(jq -c '[length, ([.[].delivery] | unique | length), .[-1].answered]' <<< "${K}")" '[2,1,204]'

mk WAIT 8117 ra503:45_204 /wait "$(urls "$(u c '/ok063?j=wait')")"
once() { [ "$(tries WAIT)" = 1 ] && [ "$(dstate WAIT)" = pending ]; }
must until_true 90 "18: a retry is waiting" once
svc stop kage > /dev/null 2>&1
svc start kage > /dev/null 2>&1
must ready 180
until_true 120 "18: what waited was sent after the restart" told WAIT
equal "18: under the same id, two attempts" "$(recs 8117 | jq -c '[length, ([.[].delivery] | unique | length)]') $(tries WAIT)" "[2,1] 2"
equal "10: and not before the 45 s the receiver had asked for, over a restart" "$(awk -v g="$(gaps "$(did WAIT)")" 'BEGIN { print (g >= 44) ? "yes" : "waited " g " s" }')" yes

mk NEVER 8118 500 /never "$(urls "$(u d '/ok063?j=never')")"
given_up() { [ "$(dstate NEVER)" = failed ]; }
must until_true 120 "7: the event that is always refused is given up" given_up
mk NEXT 8118 204 /next "$(urls "$(u e '/ok063?j=next')")"
equal "7: six attempts, one and five retries" "$(tries NEVER) $(recs 8118 | jq '[.[] | select(.path == "/never")] | length')" "6 6"
on_schedule "7: each wait twice the one before (1 s here)" "$(gaps "$(did NEVER)")" "1 2 4 8 16"
call GET "/v1/jobs/${J[NEVER]}"
check "16: the job shows failed, no next attempt, the 500" '.webhook.deliveries[0] | .state == "failed" and .next_attempt_at == null and .last_status == 500 and .attempts == 6'
must until_true 120 "9: the next job of that receiver is told" told NEXT
w="$(waited NEXT)"
note "after an event was given up, the next job's event at that receiver was first tried ${w} s after its end (with the shipped waits the same rule makes $((30 * 4 * 4 * 4 * 4)) s)"
equal "9: after an event is given up the next one is not held back (first tried within 8 s)" "$([ "${w}" -le 8 ] && echo yes || echo "${w} s")" yes

# --- the end ----------------------------------------------------------------
note "all deliveries:"
table
equal "20: the server's log holds neither the secret nor the path of a webhook" \
    "$({ cat "${OUT}/kage-first-part.log"; klog; } | grep -c -e "${MARK}" -e "${SECRET063}")" 0
klog | grep 'webhook' | grep -v '"message":"webhook attempt"' | cut -c 1-300 | head -n 10 | sed 's/^/     | /'
equal "no page was asked for twice" "$(pages_seen | jq '[.[] | select(.url | test("063\\?")) | .host + .url] | group_by(.) | map(select(length > 1)) | length')" 0
equal "no robots.txt was asked for" "$(pages_seen | jq '[.[] | select(.url == "/robots.txt")] | length')" 0
books
finish
