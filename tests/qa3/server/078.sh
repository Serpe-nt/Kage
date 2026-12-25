#!/usr/bin/env bash
# try: Postgres is paused under a flow: before its first click (5 s, 30 s), after it, while its captures are stored, as it ends
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/078.md. While the
# database is paused nothing asks it anything: the moments hang on the site's
# own log, or on a statement of Kage's seen to wait for a lock before the pause.
# Each engine runs one flow with the database left alone first: it shows that
# the flow works and how long after its button appears the flow is marked,
# which says where the 5 s pause lies. Whether a pause lay over the click is
# read from the run itself (the mark's time, the attempts), never assumed.
# Offsets come from the seed below (QA3_SEED=n draws them again). No round is
# begun after 25 minutes: what is left out is named, and the books still run.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up || exit 3

# /form shows its button after 6 s; a second before that the page says so
# (/__soon), and again as it does (/__now). The form is answered after 2 s.
cat > "${OUT}/site078.mjs" <<'JS'
import http from 'node:http';
const log = [];
const page = (body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Harbour</title></head><body><h1>Harbour</h1>${body}` +
  '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>';
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    req.resume();
    req.on('end', () => {
      if (url.pathname === '/__log') return res.end(JSON.stringify(log));
      const r = String(Number(url.searchParams.get('r') ?? '0'));
      const entry = { at: new Date().toISOString(), method: req.method, path: url.pathname, r };
      log.push(entry);
      console.log(entry.at, entry.method, entry.path, `r=${r};`);
      let status = 200;
      let ms = 0;
      let body = '';
      if (url.pathname === '/form')
        body = page(
          `<form id="order" method="post" action="/send?r=${r}"><input type="hidden" name="r" value="${r}"></form>` +
            `<script>setTimeout(() => fetch('/__soon?r=${r}'), 5000);` +
            `setTimeout(() => { document.getElementById('order').insertAdjacentHTML('beforeend', '<button id="send">Send the order</button>'); fetch('/__now?r=${r}'); }, 6000);</script>`,
        );
      else if (url.pathname === '/send') [body, ms] = [page(`<p id="sent">It was taken.</p><p>Order ${r}.</p>`), 2000];
      else if (url.pathname === '/__soon' || url.pathname === '/__now') body = 'ok';
      else [status, body] = [404, page('')];
      setTimeout(() => {
        res.writeHead(status, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
        res.end(body);
      }, ms);
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site078.mjs" || exit 3
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y
page '{"path":"/held","body":"<h1>Held</h1><p>A page with some words for whoever asks for it.</p>","delay_ms":4000}'

A=http://try-a.test
PG="$(_container postgres)"
trap 'docker unpause "${PG}" > /dev/null 2>&1' EXIT
utc() { date -u +%Y-%m-%dT%H:%M:%S.%3NZ; }
ms_of() { date -u -d "$1" +%s%3N; }
nap() { sleep "$(($1 / 1000)).$(printf '%03d' $(($1 % 1000)))"; }

# flow <round> <engine>: goto, wait_for, click, wait_for, extract, final.
flow() {
    cat <<J
{"type":"flow","level":3,"persona":{"engines":["$2"]},"behavior":{"dwell_ms":1000},"timeout_ms":150000,"max_retries":2,
"webhook":{"url":"${HOOKS}/078","secret":"${HOOK_SECRET}"},"actions":[
{"action":"goto","url":"${A}/form?r=$1"},
{"action":"wait_for","selector":"#send","timeout_ms":60000},
{"action":"click","selector":"#send"},
{"action":"wait_for","selector":"#sent","timeout_ms":90000},
{"action":"extract"}]}
J
}

# --- waiting --------------------------------------------------------------

# site_wait <method> <path> <round>: until the site's own log has it.
site_wait() {
    local end=$((SECONDS + 90))
    until served try-a.test | grep --quiet --fixed-strings -- " $1 $2 r=$3;"; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 0.1
    done
}
# db_wait <query> [seconds]: until it has a row; asked every 20 ms inside Postgres.
db_wait() {
    docker exec "${PG}" psql --username kage --dbname kage --quiet --set ON_ERROR_STOP=1 --command \
        "DO \$do\$ DECLARE began timestamptz := clock_timestamp(); BEGIN LOOP PERFORM pg_stat_clear_snapshot();
         IF EXISTS ($1) THEN RETURN; END IF;
         IF clock_timestamp() - began > interval '${2:-60} seconds' THEN RAISE EXCEPTION 'never'; END IF;
         PERFORM pg_sleep(0.02); END LOOP; END \$do\$;" > /dev/null 2>&1
}
# hold <statement that locks>: a session of the try's own that keeps it.
hold() {
    docker exec --env PGAPPNAME=qa078 "${PG}" psql --username kage --dbname kage --quiet \
        --command "BEGIN; $1; SELECT pg_sleep(300); COMMIT;" > /dev/null 2>&1 &
    db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name = 'qa078' AND wait_event = 'PgSleep'" 20
}
release() { sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name = 'qa078'" > /dev/null; }
# blocked <what the statement says>: until a statement of Kage's waits for a lock.
blocked() { db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock' AND query ~* '$1'" 90; }

# away <seconds>: the database is paused; leaves FROM and TO, the moments between.
away() {
    docker pause "${PG}" > /dev/null 2>&1
    FROM="$(utc)"
    [ "$(docker inspect --format '{{.State.Paused}}' "${PG}")" = true ] || not_met "${W}: Postgres did not pause"
    sleep "$1"
    TO="$(utc)"
    docker unpause "${PG}" > /dev/null 2>&1
    note "paused from ${FROM} to ${TO}"
}

# seen <log> <round> <method> <path>: the moments it came, one a line.
seen() { jq --raw-output --arg r "$2" --arg m "$3" --arg p "$4" '.[] | select(.r == $r and .method == $m and .path == $p) | .at' <<< "$1"; }

# free <engine> <persona handles, a line each>: every ready persona of the
# engine is given a page at once; the flow's own have to be among those served.
free() {
    local count i host got='' begun="${SECONDS}" folder missing one answered=0
    count="$(cli persona list --json | jq --arg e "$1" '[.personas[] | select(.engine == $e and .ready)] | length')"
    folder="$(mktemp --directory)"
    i=0
    local pids=()
    for host in a b c d e; do
        [ "${i}" -lt "${count:-0}" ] || break
        i=$((i + 1))
        (
            CALL_LIMIT=100 fetch "http://page-${host}.test:8091/held" 3 "\"persona\":{\"engines\":[\"$1\"]},\"timeout_ms\":60000,\"max_retries\":0,\"cache_ttl_s\":0"
            jq --null-input --compact-output --arg s "${STATUS}" --arg t "${TOOK}" --arg b "${BODY}" \
                '($b | fromjson? // {}) as $r | {status: $s, took: $t, outcome: $r.outcome, reason: $r.reason, persona: $r.persona.id}' > "${folder}/${host}"
        ) &
        pids+=("$!")
    done
    [ "${#pids[@]}" -eq 0 ] || wait "${pids[@]}"
    got="$(cat "${folder}"/* 2> /dev/null)"
    rm -rf "${folder}"
    note "${W}: ${count} ready ${1} personas; after $((SECONDS - begun)) s:" "$(tr '\n' ' ' <<< "${got}")"
    answered="$(jq --slurp '[.[] | select(.status == "200" and .outcome == "ok")] | length' <<< "${got}")"
    equal "9 (${W}): each of the engine's personas answers a page within 100 s of the flow's end" "${answered}" "${count}"
    missing=''
    while read -r one; do
        [ -n "${one}" ] || continue
        jq --exit-status --slurp --arg p "${one}" 'any(.[]; .persona == $p and .status == "200")' <<< "${got}" > /dev/null || missing+="${one} "
    done <<< "$2"
    equal "9 (${W}): the flow's own personas are among them" "${missing}" ''
}

# start <engine>: a new round; leaves N, ID.
N=0
start() {
    N=$((N + 1))
    RESTARTS="$(restarts kage)"
    job "$(flow "${N}" "$1")"
    ID="${JOB}"
    [ -n "${ID}" ] || fail "${W}: the job was taken" "${STATUS} ${BODY}"
    [ -n "${ID}" ]
}

# look: waits for the job's end (cancels what does not end), then leaves J, I,
# R (the last item's result), LOG, FORMS, POSTED, ACTED, STATE, OUTCOME, REASON.
look() {
    local rid failed="${_failed}"
    job_end "${ID}" "${1:-150}"
    STUCK=no
    if [ "${_failed}" -gt "${failed}" ]; then
        STUCK=yes
        note "${W}: items $(call GET "/v1/jobs/${ID}/items"; head -c 1500 <<< "${BODY}")"
        call POST "/v1/jobs/${ID}/cancel"
        sleep 5
    fi
    call GET "/v1/jobs/${ID}"; J="${BODY}"
    call GET "/v1/jobs/${ID}/items?limit=50"; I="${BODY}"
    rid="$(jq -r '.items[-1].request_id // empty' <<< "${I}")"
    R='{}'
    if [ -n "${rid}" ]; then call GET "/v1/results/${rid}"; RSTATUS="${STATUS}"; R="${BODY}"; else RSTATUS=none; fi
    LOG="$(get "${A}/__log")"
    FORMS="$(seen "${LOG}" "${N}" POST /send | grep -c .)"
    POSTED="$(seen "${LOG}" "${N}" POST /send | head -n 1)"
    ACTED="$(sql "SELECT to_char(acted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') FROM requests WHERE job_id = '${ID}' AND acted_at IS NOT NULL LIMIT 1")"
    STATE="$(jq -r '.state // "-"' <<< "${J}")"
    OUTCOME="$(jq -r '.outcome // "-"' <<< "${R}")"
    REASON="$(jq -r '.reason // "-"' <<< "${R}")"
    ATTEMPTS="$(jq -c '[(.attempts // [])[] | [.n, .outcome, .reason, .persona]]' <<< "${R}")"
    PERSONAS="$(jq -r '(.attempts // [])[].persona // empty, .persona.id // empty' <<< "${R}" | sort -u)"
    note "${W}: job ${STATE} (ended $(jq -r '.finished_at // "-"' <<< "${J}")), result HTTP ${RSTATUS} ${OUTCOME} ${REASON}, attempts ${ATTEMPTS}"
    note "${W}: acted_at ${ACTED:--}, button $(seen "${LOG}" "${N}" GET /__now | tr '\n' ' '), form(s) ${FORMS} at $(seen "${LOG}" "${N}" POST /send | tr '\n' ' ')"
    note "${W}: items $(jq -c '(.items // []) | map([.seq, .state, .step.action, .step.ok, .error])' <<< "${I}")"
}

# common <failed before>: what holds after every pause.
common() {
    equal "4 (${W}): the form came at most once" "$([ "${FORMS}" -le 1 ] && echo yes || echo "${FORMS}")" yes
    if [ "${FORMS}" -ge 1 ]; then
        equal "2 (${W}): the form that came was marked before it came" \
            "$([[ -n "${ACTED}" && ! "${ACTED}" > "${POSTED}" ]] && echo yes || echo "acted_at ${ACTED:--}, form ${POSTED}")" yes
    fi
    equal "8 (${W}): the job ended by itself" "${STUCK}" no
    equal "10 (${W}): the server was not restarted" "$(restarts kage)" "${RESTARTS}"
    until_true 60 "${W}: ready again" curl --silent --fail --max-time 3 "$(base)/readyz"
    [ "${HELD}" = true ] || fail "10 (${W}): /readyz is 200 again within 60 s"
    if [ "${_failed}" -gt "$1" ]; then
        note "result: $(head -c 700 <<< "${R}")"
        note "Kage on this job:"
        klog | grep -E "${ID}|\"level\":\"(WARN|ERROR)\"" | tail -n 30 | cut -c 1-450 | sed 's/^/     | /'
    fi
}

# whole: the flow succeeded and what it read can be read.
whole() {
    local rid
    equal "$1 (${W}): the job succeeded" "${STATE}" succeeded
    check "$1 (${W}): all 6 of its items succeeded" '(.items | length) == 6 and (.items | all(.state == "succeeded"))' "${I}"
    for rid in $(jq -r '(.items // []) | [.[4].request_id, .[5].request_id] | map(select(. != null)) | unique[]' <<< "${I}"); do
        call GET "/v1/results/${rid}"
        equal "$1 (${W}): result ${rid:0:13} holds the page that was read" "$([[ "${STATUS}" = 200 && "${BODY}" == *"It was taken."* ]] && echo yes || echo "HTTP ${STATUS}: ${BODY:0:300}")" yes
    done
}

# told <number>: it succeeded whole, or its loss is said; never no result.
told() {
    equal "$1 (${W}): the result can be read" "${RSTATUS}" 200
    if [ "${STATE}" = succeeded ]; then
        whole "$1"
    else
        note "LOST: ${W}: the flow clicked, sent its form, and ended ${STATE} ${OUTCOME} ${REASON}"
        equal "$1 (${W}): a flow that did not succeed says flow_acted" "${REASON}" flow_acted
        check "$1 (${W}): no item is left open" '(.items | length) == 6 and (.items | all(.state == "failed" or .state == "succeeded"))' "${I}"
    fi
}

echo "==> the witness, and who is there"
# The witness can say two and none.
dc exec -T world node -e "const send=()=>fetch('${A}/send?r=999',{method:'POST',body:'r=999'}).then((a)=>a.text());send().then(send)" > /dev/null 2>&1
log="$(get "${A}/__log")"
equal "4: the witness reads 2 for a form sent twice" "$(seen "${log}" 999 POST /send | grep -c .)" 2
equal "4: and 0 for one nobody sent" "$(seen "${log}" 998 POST /send | grep -c .)" 0
note "ready personas by engine: $(cli persona list --json | jq -c '[.personas[] | select(.ready) | .engine] | group_by(.) | map({(.[0]): length}) | add')"

declare -A GAP
# in_time <what>: whether another round may begin.
in_time() {
    [ "${SECONDS}" -lt 1500 ] && return 0
    not_met "$1: left out, the try had run ${SECONDS} s"
    return 1
}

for engine in chromium firefox; do
    echo "==> ${engine}: left alone"
    W="${engine}, not paused"
    before="${_failed}"
    if start "${engine}"; then
        look
        whole 4
        equal "4 (${W}): the witness saw its form once" "${FORMS}" 1
        now="$(seen "${LOG}" "${N}" GET /__now | head -n 1)"
        if [ -n "${now}" ] && [ -n "${ACTED}" ]; then GAP[${engine}]=$(($(ms_of "${ACTED}") - $(ms_of "${now}"))); else GAP[${engine}]=1500; fi
        note "${W}: the flow was marked ${GAP[${engine}]} ms after the button, the form came ${POSTED:--}"
        common "${before}"
    fi
    gap="${GAP[${engine}]:-1500}"
    # The 5 s pause begins 2.5 s before the mark would be written (the page
    # says /__soon 1 s before the button); the 30 s one at /__soon.
    lead=$((gap > 1500 ? gap - 1500 : 0))

    for seconds in 5 30; do
        W="${engine}, ${seconds} s before the click"
        echo "==> ${W}"
        before="${_failed}"
        in_time "${W}" || continue
        start "${engine}" || continue
        if ! site_wait GET /__soon "${N}"; then
            not_met "${W}: the button was never announced"
            look
            continue
        fi
        nap $(((seconds == 5 ? lead : 0) + RANDOM % 300))
        away "${seconds}"
        look
        # The mark's time is Kage's clock as the flow asked to act. Where the
        # write failed there is none, and the attempt says so.
        first="$(jq -r '(.attempts // [])[0].reason // "-"' <<< "${R}")"
        refused="$(jq '[(.attempts // [])[] | select(.reason == "flow_not_permitted")] | length' <<< "${R}")"
        caught=no
        if [ "${seconds}" = 5 ]; then
            if [[ -n "${ACTED}" && ! "${ACTED}" < "${FROM}" && ! "${ACTED}" > "${TO}" ]]; then caught=yes; fi
            [ "${refused:-0}" = 0 ] || caught=yes
        else
            if [[ -n "${ACTED}" && ! "${ACTED}" < "${FROM}" ]] && [ "$(ms_of "${ACTED}")" -le $(($(ms_of "${TO}") - 11000)) ]; then caught=yes; fi
            [ "${first}" != flow_not_permitted ] || caught=yes
        fi
        if [ "${caught}" = no ]; then
            not_met "${W}: the pause did not lie over the click"
        else
            equal "2 (${W}): no form came while the database was away" \
                "$(seen "${LOG}" "${N}" POST /send | awk -v from="${FROM}" -v to="${TO}" '$0 > from && $0 < to' | grep -c .)" 0
            [ -z "${POSTED}" ] || note "${W}: the form came $(($(ms_of "${POSTED}") - $(ms_of "${TO}"))) ms after the database was back"
            equal "3 (${W}): the form came exactly once" "${FORMS}" 1
            whole 3
            equal "3 (${W}): the result does not say flow_acted" "$([ "${REASON}" != flow_acted ] && echo yes || echo no)" yes
            if [ "${seconds}" = 5 ]; then
                equal "1 (${W}): no attempt says flow_not_permitted" "$(jq '[(.attempts // [])[] | select(.reason == "flow_not_permitted")] | length' <<< "${R}")" 0
            else
                equal "2 (${W}): the first attempt says flow_not_permitted" "$(jq -r '(.attempts // [])[0].reason // "-"' <<< "${R}")" flow_not_permitted
                check "2 (${W}): and it was run again" '((.attempts // []) | length) >= 2' "${R}"
            fi
        fi
        common "${before}"
        if [ "${seconds}" = 30 ]; then free "${engine}" "${PERSONAS}"; fi
    done

    W="${engine}, 30 s after the click"
    echo "==> ${W}"
    before="${_failed}"
    if in_time "${W}" && start "${engine}"; then
        if site_wait POST /send "${N}"; then
            nap $((RANDOM % 800))
            away 30
            look
            ended="$(jq -r '.finished_at // empty' <<< "${J}")"
            if [ -n "${ended}" ] && [ "$(ms_of "${ended}")" -lt "$(ms_of "${FROM}")" ]; then not_met "${W}: the job had ended before the pause"; fi
            equal "4 (${W}): the form came exactly once" "${FORMS}" 1
            told 5
            common "${before}"
            free "${engine}" "${PERSONAS}"
        else
            not_met "${W}: the form never came"
            look
        fi
    fi

    # A write of Kage's is made to wait behind a lock: the pause then falls on it.
    for held in artifacts job_items; do
        if [ "${held}" = artifacts ]; then
            number=6 verb='insert[[:space:]]+into' W="${engine}, 30 s while the captures are stored"
        else
            number=7 verb='update' W="${engine}, 30 s as the flow ends"
        fi
        echo "==> ${W}"
        before="${_failed}"
        in_time "${W}" || continue
        start "${engine}" || continue
        if site_wait POST /send "${N}" && hold "LOCK TABLE ${held} IN EXCLUSIVE MODE" && blocked "${verb}[[:space:]]+${held}"; then
            stored="$(sql "SELECT (SELECT count(*) FROM attempts a JOIN requests q ON q.id = a.request_id WHERE q.job_id = '${ID}'), (SELECT count(*) FROM results s JOIN requests q ON q.id = s.request_id WHERE q.job_id = '${ID}')")"
            note "${W}: attempts|results stored: ${stored}; waiting: $(sql "SELECT left(regexp_replace(query, '\s+', ' ', 'g'), 120) FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock'")"
            if [ "${held}" = job_items ] && [ "${stored%%|*}" = 0 ]; then not_met "${W}: the flow was not over yet, its attempt not written"; fi
            away 30
            release
            look
            equal "4 (${W}): the form came exactly once" "${FORMS}" 1
            equal "${number} (${W}): the result can be read" "${RSTATUS}" 200
            whole "${number}"
        else
            not_met "${W}: no write of ${held} was seen to wait"
            release
            look
        fi
        common "${before}"
        free "${engine}" "${PERSONAS}"
    done
done

echo "==> what has to hold at the end"
books 300
log="$(get "${A}/__log")"
equal "4: after everything came to rest, no flow's form came twice" "$(jq '[.[] | select(.method == "POST" and .r != "999")] | group_by(.r) | map(select(length > 1)) | length' <<< "${log}")" 0
equal "books: /robots.txt was never asked" "$(jq '[.[] | select(.path == "/robots.txt")] | length' <<< "${log}")" 0
finish
