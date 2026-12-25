#!/usr/bin/env bash
# try: docker kill at 33 moments of a flow whose first click sends a form, from the accepted job to its ended one
# limit: 55m
#
# The numbers in the checks are those of "Expected" in agents/072.md. What a
# run must end as is read from the database while the server is dead (the job
# ended, the result stored, the mark set, or none of them), not guessed from
# the time of the kill. Round 0 is not killed: it shows that the witness reads
# 1 for a form that came, 0 for one nobody sent and 2 for one sent twice.
# Offsets come from the seed below (QA3_SEED=n draws them again).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
FLIP=$((RANDOM % 2))
note "seed ${SEED}"

up KAGE__JOBS__LEASE=5s || exit 3

cat > "${OUT}/site072.mjs" <<'JS'
import http from 'node:http';
const log = [];
const page = (body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Harbour</title></head><body><h1>Harbour</h1>${body}` +
  '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>';
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      if (url.pathname === '/__log') return res.end(JSON.stringify(log));
      const r = url.searchParams.get('r') ?? '';
      const entry = { at: new Date().toISOString(), method: req.method, path: url.pathname, r, body: Buffer.concat(chunks).toString('utf8').slice(0, 200) };
      log.push(entry);
      console.log(entry.at, entry.method, entry.path, `r=${r};`);
      let status = 200;
      let ms = 0;
      let body;
      if (url.pathname === '/start') [body, ms] = [page('<p id="here">The first page.</p>'), 1500];
      else if (url.pathname === '/form')
        [body, ms] = [page(`<form method="post" action="/send?r=${Number(r)}"><input type="hidden" name="r" value="${Number(r)}"><button id="send">Send the order</button></form>`), 1500];
      else if (url.pathname === '/send') [body, ms] = [page('<p id="sent">It was taken.</p>'), 2000];
      else [status, body] = [404, page('')];
      setTimeout(() => {
        res.writeHead(status, { 'content-type': 'text/html; charset=utf-8' });
        res.end(body);
      }, ms);
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site072.mjs" || exit 3
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

A=http://try-a.test
PG="$(_container postgres)"
KAGE="$(_container kage)"
utc() { date -u "$@" +%Y-%m-%dT%H:%M:%S.%3NZ; }
ms_of() { date -u -d "$1" +%s%3N; }
nap() { sleep "$(($1 / 1000)).$(printf '%03d' $(($1 % 1000)))"; }

# flow <round> <engine>: six items; the third step is the first that acts.
flow() {
    cat <<J
{"type":"flow","level":3,"persona":{"engines":["$2"]},"behavior":{"dwell_ms":1000},"timeout_ms":90000,
"webhook":{"url":"${HOOKS}/072","secret":"${HOOK_SECRET}"},"actions":[
{"action":"goto","url":"${A}/start?r=$1"},
{"action":"goto","url":"${A}/form?r=$1"},
{"action":"click","selector":"#send"},
{"action":"wait_for","selector":"#sent"},
{"action":"extract"}]}
J
}

# --- waiting --------------------------------------------------------------

# site_wait <method> <path> <round>: until the site's own log has it.
site_wait() {
    local end=$((SECONDS + 60))
    until served try-a.test | grep --quiet --fixed-strings -- " $1 $2 r=$3;"; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 0.1
    done
}
# db_wait <query>: until it has a row; asked every 20 ms inside Postgres.
db_wait() {
    docker exec "${PG}" psql --username kage --dbname kage --quiet --set ON_ERROR_STOP=1 --command \
        "DO \$do\$ DECLARE began timestamptz := clock_timestamp(); BEGIN LOOP PERFORM pg_stat_clear_snapshot();
         IF EXISTS ($1) THEN RETURN; END IF;
         IF clock_timestamp() - began > interval '${2:-60} seconds' THEN RAISE EXCEPTION 'never'; END IF;
         PERFORM pg_sleep(0.02); END LOOP; END \$do\$;" > /dev/null 2>&1
}
# hold <statement that locks>: a session of the try's own that keeps it.
hold() {
    docker exec --env PGAPPNAME=qa072 "${PG}" psql --username kage --dbname kage --quiet \
        --command "BEGIN; $1; SELECT pg_sleep(120); COMMIT;" > /dev/null 2>&1 &
    db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name = 'qa072' AND wait_event = 'PgSleep'" 20
}
release() { sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name = 'qa072'" > /dev/null; }
end_kage_sessions() { sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name LIKE 'kage %'" > /dev/null; }
# blocked <what the statement says>: until a statement of Kage's waits for a lock.
blocked() { db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock' AND query ~* '$1'" 60; }

# --- what there is ----------------------------------------------------------

# state_of <job>: acted_at|attempts|results|job ended|job state, of the flow's request.
state_of() {
    sql "SELECT coalesce(to_char(r.acted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), '-'),
         (SELECT count(*) FROM attempts a WHERE a.request_id = r.id),
         (SELECT count(*) FROM results s WHERE s.request_id = r.id),
         (j.finished_at IS NOT NULL)::int, j.state
         FROM jobs j LEFT JOIN LATERAL (SELECT id, acted_at FROM requests WHERE job_id = j.id
              ORDER BY (acted_at IS NULL), created_at, id LIMIT 1) r ON true WHERE j.id = '$1'"
}
# ended_as <job>: its state, items and end events, to see that nothing moves.
ended_as() {
    sql "SELECT j.state, (SELECT string_agg(i.seq || ':' || i.state || ':' || coalesce(i.error, ''), ',' ORDER BY i.seq) FROM job_items i WHERE i.job_id = j.id),
         (SELECT count(*) FROM webhook_deliveries d WHERE d.job_id = j.id AND d.event <> 'job.progress') FROM jobs j WHERE j.id = '$1'"
}
# look <job>: leaves J (the job), I (its items), R (the last item's result).
look() {
    call GET "/v1/jobs/$1"; J="${BODY}"
    call GET "/v1/jobs/$1/items?limit=50"; I="${BODY}"
    local rid
    rid="$(jq -r '.items[-1].request_id // empty' <<< "${I}")"
    R='{}'
    if [ -n "${rid}" ]; then call GET "/v1/results/${rid}"; R="${BODY}"; fi
}
told() { jq -c '.items | map([.seq, .state, .step.action, .step.ok, .outcome, .error, (.request_id != null)])' <<< "${I}"; }
# count <log> <round> <method> <path>
count() { jq --arg r "$2" --arg m "$3" --arg p "$4" '[.[] | select(.r == $r and .method == $m and .path == $p)] | length' <<< "$1"; }

# --- round 0: not killed ------------------------------------------------------

echo "==> round 0: the flow with the server left alone, and the witness"
r=0
for engine in chromium firefox; do
    r=$((r + 901))
    begun="${SECONDS}"
    job "$(flow "${r}" "${engine}")"; first="${JOB}"
    job_end "${first}" 180
    look "${first}"
    note "${engine}: $((SECONDS - begun)) s; $(told)"
    equal "3 (round 0, ${engine}): the flow succeeds" "$(jq -r .state <<< "${J}")" succeeded
    check "3 (round 0, ${engine}): all 6 of its items succeeded" '(.items | length) == 6 and (.items | all(.state == "succeeded"))' "${I}"
    log="$(get "${A}/__log")"
    equal "1 (round 0, ${engine}): the witness saw its form once" "$(count "${log}" "${r}" POST /send)" 1
    equal "7 (round 0, ${engine}): its first page was asked once" "$(count "${log}" "${r}" GET /start)" 1
    IFS='|' read -r acted _ <<< "$(state_of "${first}")"
    posted="$(jq -r --arg r "${r}" '[.[] | select(.r == $r and .method == "POST") | .at] | first // "-"' <<< "${log}")"
    note "acted_at ${acted}, the form came ${posted}"
    equal "2 (round 0, ${engine}): the mark was set before the form came" "$([[ "${acted}" != - && ! "${acted}" > "${posted}" ]] && echo yes || echo no)" yes
    r=$((r - 901 + 1))
done
dc exec -T world node -e "const send=()=>fetch('${A}/send?r=999',{method:'POST',body:'r=999'}).then((a)=>a.text());send().then(send)" > /dev/null 2>&1
log="$(get "${A}/__log")"
equal "1 (round 0): the witness reads 2 for a form sent twice" "$(count "${log}" 999 POST /send)" 2
equal "1 (round 0): and 0 for one nobody sent" "$(count "${log}" 998 POST /send)" 0

# --- the moments --------------------------------------------------------------

# trigger, then a time between two in ms, then for a held write whether the
# server's sessions end with it (end) or the statement still commits (late).
MOMENTS=(
    # before the first acting step
    'job 0 0' 'job 250 900' 'start 0 200' 'start 1600 2200' 'form 0 200' 'form 1500 1650' 'form 2000 2700' 'form 2700 3800'
    # while the mark is being written
    'markheld 0 0 end' 'markheld 0 0 late'
    # close around the first click: after the mark
    'mark 0 0' 'mark 20 60' 'mark 80 140' 'mark 160 250' 'mark 280 380' 'mark 420 550' 'mark 600 800' 'mark 900 1300'
    # after the form came
    'post 0 50' 'post 600 1400' 'post 2000 2100' 'post 2500 3400' 'post 3500 4800'
    # between the end of the flow and the end of its job
    'hold:attempts 0 0 end' 'hold:attempts 0 0 late' 'hold:results 0 0 end' 'hold:results 0 0 late'
    'hold:job_items 0 0 end' 'hold:job_items 0 0 late' 'hold:webhook_deliveries 0 0 end'
    'row:attempts 0 0' 'row:results 0 0' 'row:done 0 100'
)
caught_unacted=0 caught_mark_only=0 caught_acted=0 caught_stored=0 caught_done=0
table=() rounds=()

n=0
for moment in "${MOMENTS[@]}"; do
    n=$((n + 1))
    read -r trigger lo hi variant <<< "${moment}"
    offset=$((lo + RANDOM % (hi - lo + 1)))
    if (((n + FLIP) % 2 == 0)); then engine=chromium; else engine=firefox; fi
    w="m${n} ${trigger}${variant:+-${variant}}+${offset}ms ${engine}"
    echo "==> ${w}"
    failed_before="${_failed}"

    job "$(flow "${n}" "${engine}")"; first="${JOB}"
    if [ -z "${first}" ]; then fail "11 (${w}): the job was taken" "${STATUS} ${BODY}"; continue; fi
    rounds+=("${n}")

    came=yes
    case "${trigger}" in
    job) ;;
    start) site_wait GET /start "${n}" || came=no ;;
    form) site_wait GET /form "${n}" || came=no ;;
    post) site_wait POST /send "${n}" || came=no ;;
    mark) db_wait "SELECT 1 FROM requests WHERE job_id = '${first}' AND acted_at IS NOT NULL" || came=no ;;
    markheld)
        # The flow's request is locked while its page is read: the write of
        # the mark waits, and the server is killed while it does.
        { site_wait GET /form "${n}" && hold "SELECT 1 FROM requests WHERE job_id = '${first}' FOR UPDATE" && blocked 'acted_at'; } || came=no
        ;;
    hold:*)
        table_name="${trigger#hold:}"
        verb='insert into'
        if [ "${table_name}" = job_items ]; then verb=update; fi
        { site_wait POST /send "${n}" && hold "LOCK TABLE ${table_name} IN EXCLUSIVE MODE" && blocked "${verb}[[:space:]]+${table_name}"; } || came=no
        ;;
    row:attempts) db_wait "SELECT 1 FROM attempts a JOIN requests q ON q.id = a.request_id WHERE q.job_id = '${first}'" || came=no ;;
    row:results) db_wait "SELECT 1 FROM results s JOIN requests q ON q.id = s.request_id WHERE q.job_id = '${first}'" || came=no ;;
    row:done) db_wait "SELECT 1 FROM jobs WHERE id = '${first}' AND finished_at IS NOT NULL" || came=no ;;
    esac
    [ "${came}" = yes ] || not_met "${w}: what the moment hangs on never came"
    nap "${offset}"

    docker kill "${KAGE}" > /dev/null 2>&1
    dead="$(utc -d "$(docker inspect --format '{{.State.FinishedAt}}' "${KAGE}")")"
    running="$(docker inspect --format '{{.State.Running}}' "${KAGE}")"
    [ "${running}" = false ] || fail "${w}: the server is dead after the kill" "${running}"
    # A held write: with `end` it goes with the server, else it may still commit.
    if [ "${variant}" = end ]; then end_kage_sessions; fi
    release
    db_wait "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %')" 15 \
        || note "sessions of the dead server are still there after 15 s"
    IFS='|' read -r acted_dead attempts_dead results_dead done_dead state_dead <<< "$(state_of "${first}")"
    before=''
    if [ "${done_dead}" = 1 ]; then before="$(ended_as "${first}")"; fi
    nap 3000 # a window in which the flow may begin no further page
    back="$(utc)"
    svc start kage > /dev/null 2>&1
    until_true 120 "${w}: ready again" curl --silent --fail --max-time 3 "$(base)/readyz"
    job_end "${first}" 180
    look "${first}"
    log="$(get "${A}/__log")"

    state="$(jq -r .state <<< "${J}")"
    outcome="$(jq -r '.outcome // "-"' <<< "${R}")"
    reason="$(jq -r '.reason // "-"' <<< "${R}")"
    forms="$(count "${log}" "${n}" POST /send)"
    starts="$(count "${log}" "${n}" GET /start)"
    formpages="$(count "${log}" "${n}" GET /form)"
    posted="$(jq -r --arg r "${n}" '[.[] | select(.r == $r and .method == "POST") | .at] | first // "-"' <<< "${log}")"
    IFS='|' read -r acted_end attempts_end _ <<< "$(state_of "${first}")"
    attempts="$(jq -c '[(.attempts // [])[] | [.n, .outcome, .reason]]' <<< "${R}")"

    after_mark=-
    if [ "${acted_dead}" != - ]; then after_mark="$(($(ms_of "${dead}") - $(ms_of "${acted_dead}"))) ms"; fi
    form_from_kill=-
    if [ "${posted}" != - ]; then form_from_kill="$(($(ms_of "${posted}") - $(ms_of "${dead}"))) ms"; fi
    line="${w}: at death acted_at ${acted_dead} (killed ${after_mark} after it), ${attempts_dead} attempts, ${results_dead} results, job ${state_dead}"
    line+=" | end ${state} ${outcome} ${reason}, attempts ${attempts}, acted_at ${acted_end}; first page asked ${starts}, form page ${formpages}, forms ${forms} (came ${form_from_kill} from the kill)"
    note "${line}"
    table+=("${line}")

    equal "1 (${w}): the form came at most once" "$([ "${forms}" -le 1 ] && echo yes || echo "${forms}")" yes
    if [ "${forms}" -ge 1 ]; then
        equal "2 (${w}): a form that came was marked before it came" \
            "$([[ "${acted_end}" != - && ! "${acted_end}" > "${posted}" ]] && echo yes || echo "acted_at ${acted_end}, form ${posted}")" yes
    fi
    case "${trigger}:${offset}" in
    job:* | start:* | form:[0-9] | form:[0-9][0-9] | form:[0-9][0-9][0-9] | form:1[5-6]??)
        equal "6 (${w}): no mark this long before the click" "${acted_dead}" - ;;
    esac
    equal "7 (${w}): the first page was asked at most twice" "$([ "${starts}" -le 2 ] && echo yes || echo "${starts}")" yes
    # A second is left to a request that was on its way when the server died.
    from_ms=$(($(ms_of "${dead}") + 1000))
    late="$(jq -c --arg r "${n}" --arg from "$(utc -d "@${from_ms:0:-3}.${from_ms: -3}")" --arg to "${back}" \
        '[.[] | select(.r == $r and .method == "GET" and .at > $from and .at < $to) | [.at, .path]]' <<< "${log}")"
    equal "7 (${w}): no page was asked while the server was gone" "${late}" '[]'
    equal "9 (${w}): no attempt says interrupted" "$(jq '[(.attempts // [])[] | select(.reason == "interrupted")] | length' <<< "${R}")" 0

    if [ "${done_dead}" = 1 ]; then
        caught_done=$((caught_done + 1))
        equal "10 (${w}): a job that had ended stands as it did" "$(ended_as "${first}")" "${before}"
        equal "5 (${w}): it had succeeded" "${state}" succeeded
        equal "5 (${w}): its form came once and its first page once" "${forms}/${starts}" 1/1
    elif [ "${results_dead:-0}" -ge 1 ]; then
        caught_stored=$((caught_stored + 1))
        equal "5 (${w}): ended by the stored result: not run again, one form" "${forms}/${starts}/${formpages}" 1/1/1
        check "5 (${w}): the last item succeeded and names the result" '.items[-1] | .state == "succeeded" and .request_id != null' "${I}"
        equal "5 (${w}): the job is over and the result is no flow_acted" "$([[ "${state}" =~ ^(succeeded|partial)$ && "${reason}" != flow_acted ]] && echo yes || echo "${state} ${reason}")" yes
    elif [ "${acted_dead:--}" != - ]; then
        caught_acted=$((caught_acted + 1))
        if [ "${forms}" = 0 ]; then caught_mark_only=$((caught_mark_only + 1)); fi
        equal "4 (${w}): a marked flow ends flow_acted" "${reason}" flow_acted
        equal "4 (${w}): with provider_error" "${outcome}" provider_error
        equal "4 (${w}): its job failed or is partial" "$([[ "${state}" =~ ^(failed|partial)$ ]] && echo yes || echo "${state}")" yes
        equal "4 (${w}): the last item says flow_acted" "$(jq -r '.items[-1].error' <<< "${I}")" flow_acted
        equal "4 (${w}): no page of it was asked again" "${starts}/${formpages}" 1/1
        check "8 (${w}): no step is open, claimed ok or names a result" \
            '(.items | length) == 6 and (.items[:-1] | all(.state == "failed" and .step.ok != true and .request_id == null and .result == null))' "${I}"
    else
        caught_unacted=$((caught_unacted + 1))
        equal "3 (${w}): a flow with no mark runs again and succeeds" "${state}" succeeded
        check "3 (${w}): all 6 of its items succeeded" '(.items | length) == 6 and (.items | all(.state == "succeeded"))' "${I}"
        equal "3 (${w}): it never says flow_acted" "${reason}" -
        equal "3 (${w}): its form came exactly once" "${forms}" 1
    fi

    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "items: $(told)"
        note "result: $(head -c 900 <<< "${R}")"
        note "Kage on this job:"
        klog | grep -E "${first}|\"level\":\"(WARN|ERROR)\"" | tail -n 25 | cut -c 1-500 | sed 's/^/     | /'
    fi
done

# --- after everything ---------------------------------------------------------

echo "==> what has to hold at the end"
books 600
log="$(get "${A}/__log")"
twice=''
for one in "${rounds[@]}"; do
    f="$(count "${log}" "${one}" POST /send)"
    [ "${f}" -le 1 ] || twice+="round ${one}: ${f} forms"$'\n'
done
equal "1: after everything came to rest, no form of any flow came twice" "${twice}" ''
equal "7: /robots.txt was never asked" "$(jq '[.[] | select(.path == "/robots.txt")] | length' <<< "${log}")" 0

echo "==> the runs"
printf '     %s\n' "${table[@]}"
note "caught: ${caught_unacted} with no mark, ${caught_acted} marked with no result (${caught_mark_only} of them without a form), ${caught_stored} with the result stored, ${caught_done} with the job ended"
[ "${caught_unacted}" -ge 1 ] || not_met "no flow was killed before it was marked"
[ "${caught_acted}" -gt "${caught_mark_only}" ] || not_met "no flow was killed after its form came and before its result"
[ "${caught_stored}" -ge 1 ] || not_met "no flow was killed with its result stored and its job open"
[ "${caught_done}" -ge 1 ] || not_met "no flow was killed after its job ended"
finish
