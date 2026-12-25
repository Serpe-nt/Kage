# The books: what has to hold once everything a try sent has come to rest,
# whatever the try is about. For every try of the lane `server`:
#
#   source "${QA3}/lib.sh"; source "${HERE}/books.sh"
#   ...
#   books            # before `finish`; `books 600` waits ten minutes for the rest
#
# It asks the API with the client's key (books_as TOKEN for another) and reads
# the database. Each line is a check of its own, so a try may say afterwards
# which of them it expects not to hold, and why.

_rest() { [ "$(sql "SELECT count(*) FROM jobs WHERE state IN ('queued','running','paused')")" = 0 ] \
    && [ "$(sql "SELECT count(*) FROM requests WHERE finished_at IS NULL AND api_key_id IS NOT NULL AND job_id IS NULL")" = 0 ]; }
# none <what> <query that lists the rows that must not be>
none() {
    local rows
    rows="$(sql "$2" 2>&1)"
    if [ -z "${rows}" ]; then pass "$1"; else fail "$1" "${rows}"; fi
}

books() {
    until_true "${1:-300}" "every job and every fetch has come to rest" _rest
    if [ "${HELD}" = false ]; then
        fail "books: everything ends" "$(sql "SELECT 'job', id, kind, state, paused_until, waits FROM (SELECT id, kind, state, paused_until, lost_leases AS waits FROM jobs WHERE state IN ('queued','running','paused')) j")$(sql "SELECT 'request', id, url, created_at FROM requests WHERE finished_at IS NULL AND api_key_id IS NOT NULL AND job_id IS NULL")"
    fi
    none "books: no request is open whose job has ended" \
        "SELECT r.id, j.id, j.kind, j.state, j.error, r.url FROM requests r JOIN jobs j ON j.id = r.job_id WHERE r.finished_at IS NULL AND j.finished_at IS NOT NULL"
    none "books: no item is open in a job that has ended" \
        "SELECT i.job_id, i.seq, i.state FROM job_items i JOIN jobs j ON j.id = i.job_id WHERE j.finished_at IS NOT NULL AND i.state IN ('queued','running')"
    none "books: a job's counters are those of its items" \
        "SELECT j.id, j.kind, j.items_total, j.items_succeeded, j.items_failed, j.items_cancelled, count(i.id), count(i.id) FILTER (WHERE i.state='succeeded'), count(i.id) FILTER (WHERE i.state='failed'), count(i.id) FILTER (WHERE i.state='cancelled') FROM jobs j LEFT JOIN job_items i ON i.job_id = j.id WHERE j.finished_at IS NOT NULL GROUP BY j.id HAVING j.items_total <> count(i.id) OR j.items_succeeded <> count(i.id) FILTER (WHERE i.state='succeeded') OR j.items_failed <> count(i.id) FILTER (WHERE i.state='failed') OR j.items_cancelled <> count(i.id) FILTER (WHERE i.state='cancelled')"
    none "books: a job with a webhook has one event of its end" \
        "SELECT j.id, j.kind, j.state, count(d.id) FROM jobs j LEFT JOIN webhook_deliveries d ON d.job_id = j.id AND d.event <> 'job.progress' WHERE j.finished_at IS NOT NULL AND j.webhook_url IS NOT NULL GROUP BY j.id HAVING count(d.id) <> 1"
    none "books: a request that has ended has a result" \
        "SELECT r.id, r.url, r.outcome FROM requests r LEFT JOIN results s ON s.request_id = r.id WHERE r.finished_at IS NOT NULL AND r.api_key_id IS NOT NULL AND s.request_id IS NULL"
    local wrong='' id state outcome
    while IFS='|' read -r id state outcome; do
        [ -n "${id}" ] || continue
        call GET "/v1/results/${id}" '' "${BOOKS_TOKEN:-$(client)}"
        if [ "${STATUS}" != 200 ] || [ "$(value .state)" = running ]; then
            wrong+="item ${state}/${outcome}: result ${id}: HTTP ${STATUS} $(head -c 200 <<< "${BODY}")"$'\n'
        elif [ -n "${outcome}" ] && [ "$(value .outcome)" != "${outcome}" ]; then
            wrong+="item ${state}/${outcome}: result ${id} says $(value .outcome) $(value .reason)"$'\n'
        fi
    done <<< "$(sql "SELECT DISTINCT i.request_id, i.state, i.outcome FROM job_items i JOIN jobs j ON j.id = i.job_id WHERE j.finished_at IS NOT NULL AND i.request_id IS NOT NULL ${BOOKS_ONLY:-} LIMIT 300")"
    if [ -z "${wrong}" ]; then pass "books: every item's result can be read and agrees with it"; else fail "books: every item's result can be read and agrees with it" "${wrong}"; fi
    if klog | grep --quiet -i 'panicked\|a panic'; then fail "books: no panic in the log" "$(klog | grep -i -m 5 'panicked\|a panic')"; else pass "books: no panic in the log"; fi
    note "ERROR lines of the server: $(klog | grep --count '"level":"ERROR"')"
    klog | grep '"level":"ERROR"' | cut -c 1-400 | sort -u -t: -k 4 | head -n 12 | sed 's/^/     | /'
}
books_as() { BOOKS_TOKEN="$1" books "${2:-300}"; }
