#!/usr/bin/env bash
# try: docker kill at 25 moments of three crawls with sitemaps, around each sitemap's request and each page's end
# limit: 55m
#
# The numbers in the checks are those of "Expected" in agents/074.md. Four
# sites of one server (try-a to try-d): try-d is crawled with the server left
# alone, the other three with it killed. What a kill cut is read from the
# database while the server is dead, and what was asked from the sites' own
# logs. A crawl gets at most three kills before its first page has ended,
# since five in a row end a job `worker_lost`. Offsets come from the seed
# below (QA3_SEED=n draws them again).
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${QA3_SEED:-$(($(date +%s) % 100000))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__JOBS__LEASE=5s || exit 3

cat > "${OUT}/site074.mjs" <<'JS'
// A blog of 15 pages: / leads along a chain to /p/9; /p/10 to /p/14 are named
// by sitemaps only. One line when a request comes (ARRIVE), one when its
// answer left (SENT) or the other side went away first (GONE).
import http from 'node:http';
const say = (what, path) => console.log(what, new Date().toISOString(), `${path};`);
const html = (title, body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1>${body}` +
  `<p>This is the text of ${title} and of no other page. The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>`;
http
  .createServer((req, res) => {
    const path = new URL(req.url, 'http://site').pathname;
    const host = `http://${req.headers.host}`;
    const set = (paths) => `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${paths.map((p) => `<url><loc>${host}${p}</loc></url>`).join('')}</urlset>`;
    say('ARRIVE', path);
    res.on('close', () => say(res.writableFinished ? 'SENT' : 'GONE', path));
    let status = 200;
    let type = 'text/html; charset=utf-8';
    let ms = 2500;
    let body;
    const page = /^\/p\/(\d+)$/.exec(path);
    if (path.endsWith('.xml')) {
      [type, ms] = ['application/xml', 4000];
      if (path === '/named.xml') body = set(['/p/10', '/p/11']);
      else if (path === '/sitemap.xml')
        body = `<?xml version="1.0" encoding="UTF-8"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><sitemap><loc>${host}/maps/a.xml</loc></sitemap><sitemap><loc>${host}/maps/gone.xml</loc></sitemap></sitemapindex>`;
      else if (path === '/maps/a.xml') body = set(['/p/12', '/p/13', '/p/14']);
      else [status, type, body] = [404, 'text/html; charset=utf-8', html('Not here', '')];
    } else if (path === '/robots.txt') {
      [type, ms, body] = ['text/plain', 0, `User-agent: *\nDisallow:\nSitemap: ${host}/maps/trap.xml\n`];
    } else if (path === '/') body = html('Home', '<p><a href="/p/1">The first article</a></p>');
    else if (page && Number(page[1]) >= 1 && Number(page[1]) <= 14)
      body = html(`Article ${page[1]}`, Number(page[1]) < 9 ? `<p><a href="/p/${Number(page[1]) + 1}">The article after ${page[1]}</a></p>` : '');
    else [status, ms, body] = [404, 0, html('Not here', '')];
    setTimeout(() => {
      res.writeHead(status, { 'content-type': type });
      res.end(body);
    }, ms);
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
for h in a b c d; do serve "try-${h}.test" "${OUT}/site074.mjs" || exit 3; done
add_rules <<'Y' > /dev/null
  try-a.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-b.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-c.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
  try-d.test: { pacing: fast, min_dwell: 500ms, active_hours: ignore }
Y

# One key for all four crawls, with a daily budget that the end measures.
BUDGET=120
client_key "fetch,jobs,crawl" "\"requests_per_minute\":6000,\"max_concurrent\":32,\"daily_page_budget\":${BUDGET}" \
    || { _bench "no key with a budget"; exit 3; }
DAY="$(date -u +%F)"

PG="$(_container postgres)"
KAGE="$(_container kage)"
FILES=(/named.xml /sitemap.xml /maps/a.xml /maps/gone.xml)
PAGE_RE='(/|/p/[0-9]+)'
utc() { date -u "$@" +%Y-%m-%dT%H:%M:%S.%3NZ; }
ms_of() { date -u -d "$1" +%s%3N; }
nap() { sleep "$(($1 / 1000)).$(printf '%03d' $(($1 % 1000)))"; }

# count <host> <ARRIVE|SENT|GONE> <path or regex>: lines of the site's log.
count() { served "$1" | grep -c -E "^$2 [^ ]+ $3;\$"; }
# first_arrival <host> <path> <from>: the time of the first one after <from>.
first_arrival() { served "$1" | awk -v p="$2;" -v from="$3" '$1 == "ARRIVE" && $3 == p && $2 > from { print $2; exit }'; }

# db_wait <query> [seconds]: until it has a row; asked every 20 ms inside Postgres.
db_wait() {
    docker exec "${PG}" psql --username kage --dbname kage --quiet --set ON_ERROR_STOP=1 --command \
        "DO \$do\$ DECLARE began timestamptz := clock_timestamp(); BEGIN LOOP PERFORM pg_stat_clear_snapshot();
         IF EXISTS ($1) THEN RETURN; END IF;
         IF clock_timestamp() - began > interval '${2:-240} seconds' THEN RAISE EXCEPTION 'never'; END IF;
         PERFORM pg_sleep(0.02); END LOOP; END \$do\$;" > /dev/null 2>&1
}

# A write of Kage's is held back by a lock of the try's own.
hold() {
    docker exec --env PGAPPNAME=qa074 "${PG}" psql --username kage --dbname kage --quiet \
        --command "BEGIN; $1; SELECT pg_sleep(120); COMMIT;" > /dev/null 2>&1 &
    db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name = 'qa074' AND wait_event = 'PgSleep'" 20
}
release() { sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name = 'qa074'" > /dev/null; }
end_kage_sessions() { sql "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE application_name LIKE 'kage %'" > /dev/null; }
blocked() { db_wait "SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %' AND wait_event_type = 'Lock' AND query ~* '$1'" 90; }
# unanswered <host> <path> <time>: the last request for it before that time
# had no answer sent by then.
unanswered() {
    served "$1" | awk -v p="$2;" -v to="$3" '$3 == p && $2 < to && $1 == "ARRIVE" { open = 1 } $3 == p && $2 < to && $1 == "SENT" { open = 0 } END { exit !open }'
}

# Of the crawl in hand, J:
ended_items() { sql "SELECT count(*) FROM job_items WHERE job_id = '${J}' AND state = 'succeeded'"; }
state_sql() { echo "SELECT e->>'state' FROM jobs j, jsonb_array_elements(j.crawl->'progress'->'sitemaps') e WHERE j.id = '${J}' AND e->>'url' = '$1'"; }
# file_rows <url>: id|open|outcome|reason|finished_at of its requests, oldest first.
file_rows() {
    sql "SELECT r.id, (r.finished_at IS NULL)::int, coalesce(s.outcome, '-'), coalesce(s.reason, '-'),
         coalesce(to_char(r.finished_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), '-')
         FROM requests r LEFT JOIN results s ON s.request_id = r.id
         WHERE r.job_id = '${J}' AND r.spec @> '{\"sitemap\": true}' AND r.spec->>'url' = '$1' ORDER BY r.created_at, r.id"
}
over() { [ -n "$(sql "SELECT 1 FROM jobs WHERE id = '${J}' AND finished_at IS NOT NULL")" ]; }
# site_wait <kind> <path or regex> <base>: until the log has more such lines.
site_wait() {
    local end=$((SECONDS + 300)) turn=0
    while [ "$(count "${HOST}" "$1" "$2")" -le "$3" ]; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        turn=$((turn + 1))
        if ((turn % 30 == 0)) && over; then return 1; fi
        sleep 0.1
    done
}
# items_wait <n>: until n pages of the crawl have ended.
items_wait() { db_wait "SELECT 1 FROM job_items WHERE job_id = '${J}' AND state = 'succeeded' HAVING count(*) >= $1" 300; }

job_of() {
    local h="http://$1"
    cat <<JS
{"type":"crawl","seeds":["${h}/"],"use_sitemaps":true,"sitemaps":["${h}/named.xml"],"max_depth":20,"max_pages":30,
"webhook":{"url":"${HOOKS}/074","secret":"${HOOK_SECRET}"},"defaults":{"level":2}}
JS
}
# look: leaves VIEW (the job) and ITEMS of J.
look() {
    call GET "/v1/jobs/${J}"; VIEW="${BODY}"
    call GET "/v1/jobs/${J}/items?limit=50"; ITEMS="${BODY}"
}
maps_of() { jq -c --arg h "http://$1" '[.crawl.sitemaps[] | [(.url | ltrimstr($h)), .state, .urls]] | sort' <<< "${VIEW}"; }
pages_of() { jq -c --arg h "http://$1" '[.items[].url | ltrimstr($h)] | sort' <<< "${ITEMS}"; }
show() {
    note "job: $(jq -c '{state, error, items, crawl: (.crawl | {discovered, fetched, failed, pages, ended, skipped})}' <<< "${VIEW}")"
    note "sitemaps: $(maps_of "${HOST}")"
    note "items: $(jq -c --arg h "http://${HOST}" '[.items[] | [(.url // "-" | ltrimstr($h)), .state, .outcome, .error, .crawl.reached, .crawl.backs]]' <<< "${ITEMS}")"
}

# --- the crawl nobody stops ---------------------------------------------------

echo "==> try-d.test: a crawl with the server left alone, and the witness"
HOST=try-d.test
begun="${SECONDS}"
job "$(job_of "${HOST}")"; J="${JOB}"
must equal "6 (unkilled): the job was taken" "$([ -n "${J}" ] && echo yes || echo "${STATUS} ${BODY}")" yes
job_end "${J}" 600
look
show
note "unkilled: $((SECONDS - begun)) s"
served "${HOST}" | grep -E '^(ARRIVE|SENT|GONE)' | cut -c 1-120 | head -n 60 | sed 's/^/     | /'
must equal "6 (unkilled): the crawl succeeds" "$(jq -r .state <<< "${VIEW}")" succeeded
equal "6 (unkilled): ended completed, 0 failed" "$(jq -r '"\(.crawl.ended) \(.crawl.failed)"' <<< "${VIEW}")" "completed 0"
BASE_PAGES="$(pages_of "${HOST}")"
BASE_MAPS="$(maps_of "${HOST}")"
BASE_DISCOVERED="$(jq -r .crawl.discovered <<< "${VIEW}")"
equal "6 (unkilled): its pages are the site's 15" "$(jq length <<< "${BASE_PAGES}")" 15
equal "7 (unkilled): each sitemap with its true state" "$(jq -c 'map([.[0], .[1]])' <<< "${BASE_MAPS}")" \
    '[["/maps/a.xml","read"],["/maps/gone.xml","missing"],["/named.xml","read"],["/sitemap.xml","index"]]'
equal "7 (unkilled): the named file gave 2 addresses, the child 3" \
    "$(jq -r '[.[] | select(.[0] == "/named.xml" or .[0] == "/maps/a.xml") | .[2]] | join(" ")' <<< "${BASE_MAPS}")" "3 2"
for one in "${FILES[@]}"; do
    equal "2 (unkilled): ${one} asked once" "$(count "${HOST}" ARRIVE "${one}")" 1
done
sitemap_rows_total=0
for one in "${FILES[@]}"; do
    sitemap_rows_total=$((sitemap_rows_total + $(file_rows "http://${HOST}${one}" | grep -c .)))
done
equal "10 (unkilled): one request per sitemap file" "${sitemap_rows_total}" 4
equal "3 (unkilled): the witness of a file's state in the store reads it" "$(sql "$(state_sql "http://${HOST}/named.xml")")" read
dc exec -T world node -e "const u='http://try-d.test/canary';fetch(u).then((a)=>a.text()).then(()=>fetch(u)).then((a)=>a.text())" > /dev/null 2>&1
equal "1: the witness reads 2 for a path asked twice" "$(count "${HOST}" ARRIVE /canary)" 2
equal "1: and 0 for one nobody asked" "$(count "${HOST}" ARRIVE /nobody)" 0

# --- the killed crawls --------------------------------------------------------

table=()
caught_sm_open=0 caught_sm_recorded=0 caught_pg_way=0 caught_pg_stored=0 caught_between=0 moment_n=0 sm_rows_total=4
CUT_ROWS=()

# crawl_killed <letter> <moment ...>. A moment is "<kind> <path>" for a
# sitemap (ask, sent, row, recorded), or "p-<kind> <gap>" for a page (ask,
# sent, stored, ended): after <gap> more pages have ended, the next one. At
# p-stored the write that ends the page's item is held by a lock, so that the
# kill finds the result stored and the item open.
crawl_killed() {
    HOST="try-$1.test"
    shift
    local h="http://${HOST}" moment kind arg lo hi offset came dead back w one url path rows last open state
    local base_ended=0 base_arrivals=0 base_sent=0
    declare -A sm_base=() sm_cuts=() sm_open=() sm_frozen=() sm_counted=() pg_cuts=() pg_frozen=()

    echo "==> ${HOST}: killed $# times"
    job "$(job_of "${HOST}")"; J="${JOB}"
    if [ -z "${J}" ]; then fail "6 (${HOST}): the job was taken" "${STATUS} ${BODY}"; return 0; fi

    for moment in "$@"; do
        moment_n=$((moment_n + 1))
        read -r kind arg <<< "${moment}"
        case "${kind}" in
        ask) lo=100 hi=2200 ;;
        sent) lo=0 hi=1200 ;;
        p-ask) lo=100 hi=1800 ;;
        p-sent) lo=0 hi=1500 ;;
        *) lo=0 hi=120 ;;
        esac
        offset=$((lo + RANDOM % (hi - lo + 1)))
        w="m${moment_n} ${HOST} ${moment} +${offset}ms"
        echo "--> ${w}"
        if over; then not_met "${w}: the crawl had ended"; continue; fi

        came=yes
        case "${kind}" in
        ask) site_wait ARRIVE "${arg}" "${sm_base[${arg}]:-0}" || came=no ;;
        sent) site_wait SENT "${arg}" 0 || came=no ;;
        row) db_wait "SELECT 1 FROM requests WHERE job_id = '${J}' AND spec @> '{\"sitemap\": true}' AND spec->>'url' = '${h}${arg}'" || came=no ;;
        recorded) db_wait "$(state_sql "${h}${arg}") AND e->>'state' <> 'waiting'" || came=no ;;
        p-*)
            if [ "${arg}" -gt 0 ]; then
                if items_wait $((base_ended + arg)); then
                    base_arrivals="$(count "${HOST}" ARRIVE "${PAGE_RE}")"
                    base_sent="$(count "${HOST}" SENT "${PAGE_RE}")"
                else
                    came=no
                fi
            fi
            if [ "${came}" = yes ]; then
                case "${kind}" in
                p-ask) site_wait ARRIVE "${PAGE_RE}" "${base_arrivals}" || came=no ;;
                p-sent) site_wait SENT "${PAGE_RE}" "${base_sent}" || came=no ;;
                p-stored)
                    { site_wait ARRIVE "${PAGE_RE}" "${base_arrivals}" && hold "LOCK TABLE job_items IN EXCLUSIVE MODE" && blocked 'job_items'; } || came=no
                    ;;
                p-ended) items_wait $(($(ended_items) + 1)) || came=no ;;
                esac
            fi
            ;;
        esac
        if [ "${came}" != yes ]; then release; not_met "${w}: what the moment hangs on never came"; continue; fi
        nap "${offset}"

        docker kill "${KAGE}" > /dev/null 2>&1
        docker wait "${KAGE}" > /dev/null 2>&1
        dead="$(utc -d "$(docker inspect --format '{{.State.FinishedAt}}' "${KAGE}")")"
        [ "$(docker inspect --format '{{.State.Running}}' "${KAGE}")" = false ] || fail "${w}: the server is dead after the kill"
        # A held write goes with the server.
        if [ "${kind}" = p-stored ]; then end_kage_sessions; release; fi
        db_wait "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE application_name LIKE 'kage %')" 15 \
            || note "sessions of the dead server are still there after 15 s"
        nap 1500

        # What there is while nobody runs.
        base_ended="$(ended_items)"
        base_arrivals="$(count "${HOST}" ARRIVE "${PAGE_RE}")"
        base_sent="$(count "${HOST}" SENT "${PAGE_RE}")"
        local line="${w}: ${base_ended} pages ended, lost_leases $(sql "SELECT lost_leases FROM jobs WHERE id = '${J}'")"

        # The sitemaps.
        for one in "${FILES[@]}"; do
            url="${h}${one}"
            sm_base[${one}]="$(count "${HOST}" ARRIVE "${one}")"
            state="$(sql "$(state_sql "${url}")")"
            rows="$(file_rows "${url}")"
            if [ -n "${state}" ] && [ "${state}" != waiting ]; then
                sm_frozen[${one}]="${sm_frozen[${one}]:-${sm_base[${one}]}}"
                if [ "${kind}" = recorded ] && [ "${one}" = "${arg}" ]; then caught_sm_recorded=$((caught_sm_recorded + 1)); fi
                continue
            fi
            [ -n "${rows}" ] || continue
            IFS='|' read -r last open _ reason _ <<< "$(tail -n 1 <<< "${rows}")"
            if [ "${sm_counted[${one}]:-}" != "${last}" ] && { [ "${open}" = 1 ] || [ "${reason}" != interrupted ]; }; then
                sm_counted[${one}]="${last}"
                sm_cuts[${one}]=$((${sm_cuts[${one}]:-0} + 1))
                line+=", ${one} being asked for (open ${open}, site asked ${sm_base[${one}]})"
                if [ "${open}" = 1 ]; then
                    caught_sm_open=$((caught_sm_open + 1))
                    sm_open[${one}]=$((${sm_open[${one}]:-0} + 1))
                    CUT_ROWS+=("${J}|${HOST}|${one}|${last}|${dead}")
                fi
            fi
        done
        # That the moment was caught.
        if [ "${kind}" = ask ]; then
            if unanswered "${HOST}" "${arg}" "${dead}"; then
                equal "4 (${w}): while dead the file's request is in the store, open" \
                    "$(file_rows "${h}${arg}" | awk -F'|' '$2 == 1' | grep -c .)" 1
            else
                not_met "${w}: the file had been answered before the kill"
            fi
        elif [ "${kind}" = p-ask ]; then
            path="$(served "${HOST}" | grep -E "^ARRIVE [^ ]+ ${PAGE_RE};\$" | tail -n 1 | awk '{print $3}')"
            unanswered "${HOST}" "${path%;}" "${dead}" || not_met "${w}: ${path%;} had been answered before the kill"
        fi

        # The pages.
        local had=0
        while IFS='|' read -r url open; do
            [ -n "${url}" ] || continue
            path="${url#"${h}"}"
            if [ "${open}" = 1 ]; then
                pg_cuts[${path}]=$((${pg_cuts[${path}]:-0} + 1))
                had=1
                if [ "$(count "${HOST}" ARRIVE "${path}")" -ge 1 ]; then
                    caught_pg_way=$((caught_pg_way + 1))
                    line+=", ${path} under way"
                fi
            else
                pg_frozen[${path}]="${pg_frozen[${path}]:-$(count "${HOST}" ARRIVE "${path}")}"
            fi
        done <<< "$(sql "SELECT r.url, (s.request_id IS NULL)::int FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.job_id = '${J}' AND NOT r.spec @> '{\"sitemap\": true}'")"
        local stored_open
        stored_open="$(sql "SELECT string_agg(r.url, ' ') FROM job_items i JOIN requests r ON r.id = i.request_id JOIN results s ON s.request_id = r.id WHERE i.job_id = '${J}' AND i.state = 'running'")"
        if [ -n "${stored_open}" ]; then
            caught_pg_stored=$((caught_pg_stored + 1))
            line+=", result stored and item open: ${stored_open//${h}/}"
        elif [ "${had}" = 0 ] && [ "${base_ended}" -gt 0 ]; then
            caught_between=$((caught_between + 1))
            line+=", between two pages"
        fi
        note "${line}"
        table+=("${line}")

        back="$(utc)"
        svc start kage > /dev/null 2>&1
        until_true 120 "${w}: ready again (started ${back})" curl --silent --fail --max-time 3 "$(base)/readyz"
    done

    job_end "${J}" 900
    look
    show
    local failed_before="${_failed}" asks allowed least n_rows

    equal "9 (${HOST}): the job did not end worker_lost" "$(jq -r '.error // "none"' <<< "${VIEW}")" none
    equal "6 (${HOST}): the crawl succeeds" "$(jq -r .state <<< "${VIEW}")" succeeded
    equal "6 (${HOST}): ended completed, 0 failed" "$(jq -r '"\(.crawl.ended) \(.crawl.failed)"' <<< "${VIEW}")" "completed 0"
    check "6 (${HOST}): every item succeeded" '.items | length > 0 and all(.state == "succeeded" and .outcome == "ok")' "${ITEMS}"
    equal "6 (${HOST}): the pages are those of the unkilled crawl, each one item" "$(pages_of "${HOST}")" "${BASE_PAGES}"
    equal "7 (${HOST}): the sitemaps are those of the unkilled crawl" "$(maps_of "${HOST}")" "${BASE_MAPS}"
    equal "8 (${HOST}): items.total, crawl.pages and crawl.fetched" \
        "$(jq -r '"\(.items.total) \(.crawl.pages) \(.crawl.fetched)"' <<< "${VIEW}")" "15 15 15"
    equal "8 (${HOST}): distinct pages the site was asked for" \
        "$(served "${HOST}" | grep -E "^ARRIVE [^ ]+ ${PAGE_RE};\$" | awk '{print $3}' | sort -u | grep -c .)" 15
    equal "8 (${HOST}): discovered as unkilled" "$(jq -r .crawl.discovered <<< "${VIEW}")" "${BASE_DISCOVERED}"

    for one in "${FILES[@]}"; do
        asks="$(count "${HOST}" ARRIVE "${one}")"
        allowed=$((1 + ${sm_cuts[${one}]:-0}))
        equal "2 (${HOST}): ${one} asked ${asks} times, at most 1 + ${sm_cuts[${one}]:-0} kills that cut it" \
            "$([ "${asks}" -ge 1 ] && [ "${asks}" -le "${allowed}" ] && echo yes || echo "${asks}")" yes
        if [ -n "${sm_frozen[${one}]:-}" ]; then
            equal "3 (${HOST}): ${one} not asked again once its reading was recorded" "${asks}" "${sm_frozen[${one}]}"
        fi
        rows="$(file_rows "http://${HOST}${one}")"
        # A request found open was cut, and another one is owed. Where it had
        # ended and the file was not recorded, the documents promise neither.
        n_rows="$(grep -c . <<< "${rows}")"
        sm_rows_total=$((sm_rows_total + n_rows))
        least=$((1 + ${sm_open[${one}]:-0}))
        equal "10 (${HOST}): ${one} has ${n_rows} requests: one, one for each of the ${sm_open[${one}]:-0} kills that found one open, at most ${allowed}" \
            "$([ "${n_rows}" -ge "${least}" ] && [ "${n_rows}" -le "${allowed}" ] && echo yes || echo "${n_rows}")" yes
        equal "4 (${HOST}): no request of ${one} stays open" "$(awk -F'|' '$2 == 1' <<< "${rows}" | grep -c .)" 0
    done
    local twice='' again=''
    while read -r asks path; do
        [ -n "${path:-}" ] || continue
        path="${path%;}"
        allowed=$((1 + ${pg_cuts[${path}]:-0}))
        [ "${asks}" -le "${allowed}" ] || twice+="${path}: asked ${asks} times, cut ${pg_cuts[${path}]:-0} times"$'\n'
        if [ -n "${pg_frozen[${path}]:-}" ] && [ "${asks}" -ne "${pg_frozen[${path}]}" ]; then
            again+="${path}: asked ${pg_frozen[${path}]} times when its result was stored, ${asks} at the end"$'\n'
        fi
    done <<< "$(served "${HOST}" | grep -E "^ARRIVE [^ ]+ ${PAGE_RE};\$" | awk '{print $3}' | sort | uniq -c)"
    equal "5 (${HOST}): no page asked more than once and once for each kill that cut it" "${twice}" ''
    equal "5 (${HOST}): no page asked again after its result was stored" "${again}" ''
    equal "10 (${HOST}): each page has one request" \
        "$(sql "SELECT url, count(*) FROM requests WHERE job_id = '${J}' AND NOT spec @> '{\"sitemap\": true}' GROUP BY url HAVING count(*) <> 1")" ''

    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "what the site of ${HOST} saw:"
        served "${HOST}" | grep -E '^(ARRIVE|SENT|GONE)' | head -n 120 | sed 's/^/     | /'
        note "sitemap requests:"
        for one in "${FILES[@]}"; do file_rows "http://${HOST}${one}" | sed "s|^|     \| ${one} |"; done
        note "Kage on this job:"
        klog | grep -E "${J}|\"level\":\"(WARN|ERROR)\"" | tail -n 30 | cut -c 1-500 | sed 's/^/     | /'
    fi
    JOBS+=("${J}")
}

JOBS=("${J}")
crawl_killed a 'ask /named.xml' 'sent /sitemap.xml' 'ask /maps/a.xml' \
    'p-ask 1' 'p-sent 1' 'p-stored 1' 'p-ask 0' 'p-ended 1'
crawl_killed b 'row /sitemap.xml' 'sent /maps/a.xml' 'ask /maps/gone.xml' \
    'p-ask 1' 'p-stored 1' 'p-sent 0' 'p-ask 1' 'p-stored 1'
crawl_killed c 'ask /named.xml' 'ask /named.xml' 'recorded /named.xml' \
    'p-ask 1' 'p-ask 0' 'p-sent 1' 'p-stored 0' 'p-ended 1' 'p-stored 1'

# --- the requests the kills cut ------------------------------------------------

echo "==> the requests of the sitemaps that a kill cut"
for one in "${CUT_ROWS[@]:-}"; do
    [ -n "${one}" ] || continue
    IFS='|' read -r J host file rid dead <<< "${one}"
    row="$(file_rows "http://${host}${file}" | grep "^${rid}|")"
    IFS='|' read -r _ open outcome reason finished <<< "${row}"
    next="$(first_arrival "${host}" "${file}" "${dead}")"
    note "${host}${file}: killed ${dead}, request ended ${finished} ${outcome} ${reason}, site asked again ${next:--}"
    equal "4 (${host}${file}): the cut request ends provider_error, interrupted" "${outcome} ${reason}" "provider_error interrupted"
    if [ -n "${next}" ] && [ "${finished}" != - ]; then
        equal "4 (${host}${file}): it ended before the site was asked again" \
            "$([ "$(ms_of "${finished}")" -le "$(ms_of "${next}")" ] && echo yes || echo "ended ${finished}, asked ${next}")" yes
    fi
    call GET "/v1/results/${rid}"
    equal "11 (${host}${file}): it can be read by its id" \
        "${STATUS} $(value .outcome) $(value .reason)" "200 provider_error interrupted"
done

# --- after everything ------------------------------------------------------------

echo "==> what has to hold at the end"
books 600
for h in a b c d; do
    equal "1 (try-${h}.test): /robots.txt was never asked" "$(count "try-${h}.test" ARRIVE /robots.txt)" 0
    equal "1 (try-${h}.test): nor the sitemap only robots.txt names" "$(count "try-${h}.test" ARRIVE /maps/trap.xml)" 0
done

if [ "$(date -u +%F)" != "${DAY}" ]; then
    skip "10: the run crossed midnight UTC, the key's day began anew"
else
    wanted=$((4 * 15 + sm_rows_total))
    key="$(sql "SELECT api_key_id FROM jobs WHERE id = '${JOBS[0]}'")"
    equal "10: the key's stored requests of the day: 60 pages, ${sm_rows_total} of sitemaps" \
        "$(sql "SELECT count(*) FROM requests WHERE api_key_id = '${key}' AND created_at >= '${DAY}T00:00:00Z'")" "${wanted}"
    taken=0
    for n in $(seq 1 $((BUDGET - wanted + 25))); do
        page "{\"path\":\"/probe-${n}\",\"body\":\"<h1>Probe ${n}</h1><p>One page of the key's day.</p>\"}" || break
        fetch "${PAGES}/probe-${n}" 0
        if [ "${STATUS}" = 429 ]; then break; fi
        taken=$((taken + 1))
    done
    note "after ${taken} more fetches: HTTP ${STATUS} $(value .code)"
    equal "10: the budget of ${BUDGET} leaves exactly the rest" "${taken} ${STATUS} $(value .code)" "$((BUDGET - wanted)) 429 budget_exhausted"
fi

echo "==> the moments"
printf '     %s\n' "${table[@]}"
note "caught: ${caught_sm_open} sitemap requests open, ${caught_sm_recorded} sitemaps just recorded, ${caught_pg_way} pages under way, ${caught_pg_stored} with the result stored and the item open, ${caught_between} between two pages"
[ "${caught_sm_open}" -ge 5 ] || not_met "fewer than 5 kills found a sitemap's request open"
[ "${caught_pg_way}" -ge 5 ] || not_met "fewer than 5 kills found a page under way"
[ "${caught_pg_stored}" -ge 1 ] || not_met "no kill found a result stored and its item open"
finish
