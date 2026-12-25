#!/usr/bin/env bash
# try: a client whose line breaks at many points of POST /v1/jobs sends the same again (Idempotency-Key)
# limit: 25m
#
# The numbers in the checks are those of the list "Expected" of this try's notes:
#   1 one job after a dropped connection   2 each page and form once        3 one end event
#   4 twice at once                        5 members in another order       6 another body
#   7 another API key                      8 after the end                  9 after a cancel
#  10 replay at the limit                 11 twice at once at the limit    12 429 at the limit
#  13 another body at the limit           14 after the key's time          15 after a purge
#  16 a key that is none                  17 a database that does not write 18 a crawl cut off
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

SEED="${SEED:-$((RANDOM + 1))}"
RANDOM="${SEED}"
note "seed ${SEED}"

up KAGE__JOBS__MAX_OPEN_PER_KEY=200 KAGE__SERVER__REQUESTS_PER_MINUTE=0 || exit 3
serve try-a.test "${HERE}/site.mjs" || exit 3
SITE_A=http://try-a.test

# --- the client that can lose its line -------------------------------------

cat > "${OUT}/client.py" << 'PY'
import http.client, json, os, select, socket, struct, sys, threading, time

PORT = int(os.environ['PORT'])
TOKEN = os.environ['TOKEN']


def parts(key, body):
    head = ('POST /v1/jobs HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nAuthorization: Bearer %s\r\n'
            'Content-Type: application/json\r\nContent-Length: %d\r\n' % (PORT, TOKEN, len(body))).encode()
    if key is not None:
        head += b'Idempotency-Key: ' + key + b'\r\n'
    return head + b'\r\n', body


def connect():
    sock = socket.create_connection(('127.0.0.1', PORT), timeout=60)
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return sock


def answered(sock):
    if not select.select([sock], [], [], 0)[0]:
        return '-'
    seen = sock.recv(64, socket.MSG_PEEK)
    return seen[9:12].decode() if seen else 'closed'


def close(sock, how):
    if how == 'rst':
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack('ii', 1, 0))
    sock.close()


def read(sock):
    try:
        response = http.client.HTTPResponse(sock)
        response.begin()
        raw = response.read()
        replayed = response.getheader('idempotency-replayed') or '-'
        body = json.loads(raw) if raw else {}
        return '%d %s %s %s' % (response.status, replayed, body.get('id', '-'), body.get('code', '-'))
    except Exception as error:
        return '000 - - %s' % type(error).__name__


mode = sys.argv[1]
if mode == 'drop':  # drop <how> <delay_ms> <key> <bodyfile>
    how, delay, key, path = sys.argv[2], int(sys.argv[3]), sys.argv[4].encode(), sys.argv[5]
    head, body = parts(key, open(path, 'rb').read().rstrip())
    sock = connect()
    if how == 'line':
        sock.sendall(b'POST /v1/jobs HTTP/1.1\r\n')
    elif how == 'headers':
        sock.sendall(head[:len(head) // 2])
    elif how == 'nobody':
        sock.sendall(head)
    elif how == 'half':
        sock.sendall(head + body[:len(body) // 2])
    elif how == 'short':
        sock.sendall(head + body[:-1])
    else:
        sock.sendall(head + body)
    if how in ('line', 'headers', 'nobody', 'half', 'short'):
        time.sleep(0.2)
        print('answered=%s' % answered(sock))
        close(sock, 'fin')
    elif how in ('first', 'rstfirst'):
        print('answered=first-byte:%r' % sock.recv(1))
        close(sock, 'rst' if how == 'rstfirst' else 'fin')
    elif how == 'shut':
        sock.shutdown(socket.SHUT_WR)
        print('answered-to-a-half-close=%s' % read(sock))
        sock.close()
    else:  # fin, rst
        time.sleep(delay / 1000)
        print('answered=%s' % answered(sock))
        close(sock, how)
elif mode == 'hold':  # hold <signalfile> <fin|rst> <key> <bodyfile>: send, drop when the file is there
    signal, how, key, path = sys.argv[2], sys.argv[3], sys.argv[4].encode(), sys.argv[5]
    head, body = parts(key, open(path, 'rb').read().rstrip())
    sock = connect()
    sock.sendall(head + body)
    for _ in range(600):
        if os.path.exists(signal):
            break
        time.sleep(0.05)
    print('answered=%s' % answered(sock))
    close(sock, how)
elif mode == 'race':  # race <n> <key> <bodyfile> [bodyfile ...]: n at once, the last byte together
    count, key = int(sys.argv[2]), sys.argv[3].encode()
    bodies = [open(path, 'rb').read().rstrip() for path in sys.argv[4:]]
    socks, last = [], []
    for index in range(count):
        head, body = parts(key, bodies[index % len(bodies)])
        sock = connect()
        sock.sendall(head + body[:-1])
        socks.append(sock)
        last.append(body[-1:])
    time.sleep(0.1)
    for sock, byte in zip(socks, last):
        sock.sendall(byte)
    lines = [None] * count

    def one(index):
        lines[index] = read(socks[index])

    threads = [threading.Thread(target=one, args=(index,)) for index in range(count)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    print('\n'.join(lines))
elif mode == 'key':  # key <hex of the header's value> <bodyfile>
    head, body = parts(bytes.fromhex(sys.argv[2]), open(sys.argv[3], 'rb').read())
    sock = connect()
    sock.sendall(head + body)
    print(read(sock))
PY

py() { # py <token> <arguments of client.py>
    local token="$1" url
    shift
    url="$(base)"
    PORT="${url##*:}" TOKEN="${token}" timeout 90 python3 "${OUT}/client.py" "$@"
}

# post <key> <body> [token]: STATUS, BODY, HEADERS, as `call` leaves them.
post() {
    local folder answer token="${3:-$(client)}"
    folder="$(mktemp --directory)"
    answer="$(curl --silent --max-time "${CALL_LIMIT:-60}" --request POST --dump-header "${folder}/headers" \
        --output "${folder}/body" --write-out '%{http_code} %{time_total}' \
        --header "Authorization: Bearer ${token}" --header 'Content-Type: application/json' \
        --header "Idempotency-Key: $1" --data-binary "$2" "$(base)/v1/jobs")" || true
    STATUS="${answer%% *}" TOOK="${answer##* }"
    BODY="$(cat "${folder}/body" 2> /dev/null)"
    HEADERS="$(tr -d '\r' < "${folder}/headers" 2> /dev/null)"
    rm -rf "${folder}"
}
was_replayed() { grep --quiet --ignore-case '^idempotency-replayed: true' <<< "${HEADERS}"; }
# made <what>: the last post made a job (201, no replay header); leaves ID.
made() {
    ID="$(value '.id // empty')"
    if [ "${STATUS}" = 201 ] && [ -n "${ID}" ] && ! was_replayed; then pass "$1"; else fail "$1" "HTTP ${STATUS} ${BODY}"; fi
}
# replay <what> <id>: the last post was answered with that job.
replay() {
    if [ "${STATUS}" = 200 ] && [ "$(value .id)" = "$2" ] && was_replayed; then pass "$1"; else fail "$1" "wanted 200 replay of $2"$'\n'"got: HTTP ${STATUS} ${BODY}"; fi
}
# once <what>: the last post was a 201 or a 200 replay; leaves ID.
once() {
    ID="$(value '.id // empty')"
    if [ -n "${ID}" ] && { { [ "${STATUS}" = 201 ] && ! was_replayed; } || { [ "${STATUS}" = 200 ] && was_replayed; }; }; then
        pass "$1"
    else fail "$1" "HTTP ${STATUS} ${BODY}"; fi
}

# The ledger: every job of this try has a tag of its own in its page and its
# webhook; at the end each tag has as many jobs, page loads and end events as
# written here.
declare -A JOBS PAGE_LOADS
ledger() { JOBS["$1"]="$2"; PAGE_LOADS["$1"]="${3:-$2}"; }
hook() { echo "\"webhook\":{\"url\":\"${HOOKS}/h/$1.x\",\"secret\":\"${HOOK_SECRET}\"}"; }
page_of() { echo "${SITE_A}/page/1?j=$1.x"; }
# batch <tag> [more of the defaults]
batch() { echo "{\"type\":\"batch\",\"urls\":[\"$(page_of "$1")\"],\"defaults\":{\"level\":0${2:+,$2}},$(hook "$1")}"; }
crawl() { echo "{\"type\":\"crawl\",\"seeds\":[\"$(page_of "$1")\"],\"max_pages\":1,\"max_depth\":0,\"defaults\":{\"level\":0},$(hook "$1")}"; }
jobs_of() { sql "SELECT count(*) FROM jobs WHERE webhook_url LIKE '%/h/$1.x'"; }
state_of() { sql "SELECT state FROM jobs WHERE id = '$1'"; }
ended() { case "$(state_of "$1")" in succeeded | partial | failed | cancelled) return 0 ;; *) return 1 ;; esac }
site_log() { get "${SITE_A}/__log"; }
loads() { jq --arg tail "$1" '[.[] | select(.url | endswith($tail))] | length' <<< "$2"; } # loads <end of url> <log>
newkey() { stack key "${WORLD}" "k$1-$(date +%s%N)" "fetch,jobs,crawl" '"requests_per_minute":6000,"max_concurrent":32'; }

echo "==> the witnesses can see two where there are two"
body="$(batch control)"
post control-1 "${body}"
must made "0: a job is made"
first="${ID}"
post control-2 "${body}"
must made "0: and a second one under another key"
ledger control 2
equal "0: the count of jobs sees both" "$(jobs_of control)" 2
both() { [ "$(loads 'j=control.x' "$(site_log)")" = 2 ]; }
until_true 90 "0: the site's log sees both loads" both

echo "==> the line breaks at many points (no database trick): each is sent again at once"
t_before="${SECONDS}"
body="$(batch timing)"
post timing-key "${body}"
must made "0: a job to time the POST by"
ledger timing 1
ms="$(awk -v took="${TOOK}" 'BEGIN { printf "%d", took * 1000 + 1 }')"
note "a POST takes about ${ms} ms"
cases=("line 0" "headers 0" "nobody 0" "half 0" "short 0" "fin 0" "rst 0" "first 0" "rstfirst 0" "shut 0")
for _ in $(seq 1 10); do cases+=("fin $((RANDOM % (ms + 10)))" "rst $((RANDOM % (ms + 10)))"); done
i=0
stored=0 unstored=0
for one in "${cases[@]}"; do
    i=$((i + 1))
    read -r how delay <<< "${one}"
    tag="d${i}${how}"
    batch "${tag}" > "${OUT}/body-${tag}.json"
    body="$(cat "${OUT}/body-${tag}.json")"
    got="$(py "$(client)" drop "${how}" "${delay}" "key-${tag}" "${OUT}/body-${tag}.json" 2>&1)"
    post "key-${tag}" "${body}"
    note "drop ${i}: ${how} after ${delay} ms, ${got}; sent again: HTTP ${STATUS}"
    ledger "${tag}" 1
    case "${how}" in
    line | headers | nobody | half | short) made "1: ${tag}: a request that never came whole made nothing, the second makes the job" ;;
    first | rstfirst)
        once "1: ${tag}: sent again after the answer began"
        equal "1: ${tag}: and it is a replay" "${STATUS}" 200
        ;;
    *)
        once "1: ${tag}: sent again, one job"
        if [ "${STATUS}" = 200 ]; then stored=$((stored + 1)); else unstored=$((unstored + 1)); fi
        ;;
    esac
    kept="${ID}"
    post "key-${tag}" "${body}"
    replay "1: ${tag}: a third time is a replay of the same job" "${kept}"
done
note "of the whole requests that were dropped, ${stored} had made their job and ${unstored} had not; part took $((SECONDS - t_before)) s"

echo "==> the line breaks while the database writes (a trigger makes the INSERT, or the COMMIT, take 6 s)"
sql "CREATE OR REPLACE FUNCTION try_sleep() RETURNS trigger LANGUAGE plpgsql AS \$f\$ BEGIN PERFORM pg_sleep(6); RETURN NEW; END \$f\$;
CREATE TRIGGER try_insert BEFORE INSERT ON jobs FOR EACH ROW WHEN (NEW.webhook_url LIKE '%slowinsert%') EXECUTE FUNCTION try_sleep();
CREATE CONSTRAINT TRIGGER try_commit AFTER INSERT ON jobs DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.webhook_url LIKE '%slowcommit%') EXECUTE FUNCTION try_sleep();" > /dev/null
equal "0: the triggers are in place" "$(sql "SELECT count(*) FROM pg_trigger WHERE tgname IN ('try_insert','try_commit')")" 2
sleeping() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event = 'PgSleep' AND datname = current_database()")" -ge 1 ]; }
awake() { ! sleeping; }
# cut <tag> <key> <body> <fin|rst> [token]: sends, and drops once the write is under way.
cut() {
    local token="${5:-$(client)}" pid
    echo "$3" > "${OUT}/body-$1.json"
    rm -f "${OUT}/signal-$1"
    py "${token}" hold "${OUT}/signal-$1" "$4" "$2" "${OUT}/body-$1.json" > "${OUT}/held-$1" 2>&1 &
    pid=$!
    until_true 20 "1: $1: the write is under way in the database" sleeping
    note "$1: the database is in: $(sql "SELECT left(query, 30) FROM pg_stat_activity WHERE wait_event = 'PgSleep' AND datname = current_database()" | tr '\n' ' ')"
    touch "${OUT}/signal-$1"
    wait "${pid}"
    note "$1: dropped (${4}), $(cat "${OUT}/held-$1")"
    grep --quiet '^answered=-' "${OUT}/held-$1" || not_met "1: $1: the line broke before any answer"
}
for phase in slowinsert slowcommit; do
    for how in fin rst; do
        tag="${phase}-${how}"
        body="$(batch "${tag}")"
        cut "${tag}" "key-${tag}" "${body}" "${how}"
        post "key-${tag}" "${body}"
        note "${tag}: sent again at once: HTTP ${STATUS} after ${TOOK} s"
        once "1: ${tag}: sent again while the first write ran, one job"
        kept="${ID}"
        post "key-${tag}" "${body}"
        replay "1: ${tag}: and once more, a replay" "${kept}"
        ledger "${tag}" 1
    done
done
echo "==> two under way, the first one's line breaks"
tag=slowinsert-two
body="$(batch "${tag}")"
echo "${body}" > "${OUT}/body-${tag}.json"
rm -f "${OUT}/signal-${tag}"
py "$(client)" hold "${OUT}/signal-${tag}" rst "key-${tag}" "${OUT}/body-${tag}.json" > "${OUT}/held-${tag}" 2>&1 &
held_pid=$!
until_true 20 "1: ${tag}: the first write is under way" sleeping
(post "key-${tag}" "${body}" && echo "${STATUS} $(value '.id // .code')" > "${OUT}/second-${tag}") &
second_pid=$!
sleep 0.5
touch "${OUT}/signal-${tag}"
wait "${held_pid}" "${second_pid}"
note "${tag}: the first: $(cat "${OUT}/held-${tag}"); the second: $(cat "${OUT}/second-${tag}")"
read -r status kept < "${OUT}/second-${tag}"
case "${status}" in 200 | 201) pass "1: ${tag}: the second is answered with a job" ;; *) fail "1: ${tag}: the second is answered with a job" "$(cat "${OUT}/second-${tag}")" ;; esac
post "key-${tag}" "${body}"
replay "1: ${tag}: and it is the one the key names" "${kept}"
ledger "${tag}" 1

echo "==> a crawl and a flow cut off in their COMMIT"
tag=slowcommit-crawl
body="$(crawl "${tag}")"
cut "${tag}" "key-${tag}" "${body}" fin
post "key-${tag}" "${body}"
once "1: ${tag}: sent again, one job"
note "${tag}: the replay says crawl: $(value '.crawl | tostring' | head -c 200)"
kept="${ID}"
post "key-${tag}" "${body}"
replay "1: ${tag}: and once more, a replay" "${kept}"
ledger "${tag}" 1
flow="{\"type\":\"flow\",\"level\":3,\"actions\":[{\"action\":\"goto\",\"url\":\"${SITE_A}/form?sent=701&j=slowcommit-flow.x\"},{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"ada\"},{\"action\":\"click\",\"selector\":\"#send\"},{\"action\":\"wait_for\",\"selector\":\"#sent\"}],$(hook slowcommit-flow)}"
cut slowcommit-flow key-flow "${flow}" rst
post key-flow "${flow}"
once "1: the flow sent again is one job"
FLOW_JOB="${ID}"
ledger slowcommit-flow 1

echo "==> twice and five times at once"
bad=''
for round in $(seq 1 30); do
    tag="two${round}"
    batch "${tag}" > "${OUT}/body-race.json"
    lines="$(py "$(client)" race 2 "key-${tag}" "${OUT}/body-race.json")"
    got="$(awk '{print $1":"$2}' <<< "${lines}" | sort | tr '\n' ' ')"
    ids="$(awk '{print $3}' <<< "${lines}" | sort -u | wc -l)"
    if [ "${got}" != "200:true 201:- " ] || [ "${ids}" != 1 ]; then bad+="${tag}: ${lines}"$'\n'; fi
    ledger "${tag}" 1
done
equal "4: thirty times two at once: one 201, one replay, one id" "${bad}" ''
bad=''
for round in $(seq 1 6); do
    tag="five${round}"
    batch "${tag}" > "${OUT}/body-race.json"
    lines="$(py "$(client)" race 5 "key-${tag}" "${OUT}/body-race.json")"
    if [ "$(grep -c '^201 - ' <<< "${lines}")" != 1 ] || [ "$(grep -c '^200 true ' <<< "${lines}")" != 4 ] \
        || [ "$(awk '{print $3}' <<< "${lines}" | sort -u | wc -l)" != 1 ]; then bad+="${tag}: ${lines}"$'\n'; fi
    ledger "${tag}" 1
done
equal "4: six times five at once: one 201, four replays, one id" "${bad}" ''
bad=''
for round in $(seq 1 8); do
    tag="differ${round}"
    batch "${tag}" > "${OUT}/body-race.json"
    batch "${tag}" '"max_retries":1' > "${OUT}/body-race-2.json"
    lines="$(py "$(client)" race 2 "key-${tag}" "${OUT}/body-race.json" "${OUT}/body-race-2.json")"
    if [ "$(grep -c '^201 - ' <<< "${lines}")" != 1 ] || [ "$(grep -c '^409 - - idempotency_key_reused' <<< "${lines}")" != 1 ]; then bad+="${tag}: ${lines}"$'\n'; fi
    ledger "${tag}" 1
done
equal "6: two bodies under one key at once: one 201, one 409" "${bad}" ''

echo "==> the same in another order, another body, another API key"
tag=order
a="$(page_of order)"
w="${HOOKS}/h/order.x"
body="{\"type\":\"batch\",\"urls\":[\"${a}\",\"${a}&n=2\"],\"defaults\":{\"level\":0,\"max_retries\":1},\"webhook\":{\"url\":\"${w}\",\"secret\":\"${HOOK_SECRET}\"}}"
turned="{\"webhook\":{\"secret\":\"${HOOK_SECRET}\",\"url\":\"${w}\"},\"defaults\":{\"max_retries\":1,\"level\":0},\"urls\":[\"${a}\",\"${a}&n=2\"],\"type\":\"batch\"}"
post key-order "${body}"
must made "5: the job"
ORDER="${ID}"
ledger order 1
post key-order "${turned}"
replay "5: members in another order, at every depth" "${ORDER}"
post key-order "$(jq --indent 4 . <<< "${body}")"
replay "5: the same laid out over several lines" "${ORDER}"
for other in \
    "urls in another order|$(jq --compact-output '.urls |= reverse' <<< "${body}")" \
    "another secret|$(jq --compact-output '.webhook.secret = "another-secret-of-its-own"' <<< "${body}")" \
    "a member more|$(jq --compact-output '.defaults.timeout_ms = 60000' <<< "${body}")" \
    "a crawl|$(crawl order)"; do
    post key-order "${other#*|}"
    problem 409 idempotency_key_reused "6: ${other%%|*} is another request"
    equal "6: ${other%%|*}: job_id names the job" "$(value .job_id)" "${ORDER}"
done
OTHER_TOKEN="$(newkey other)"
post key-order "${body}" "${OTHER_TOKEN}"
made "7: another API key with the same Idempotency-Key makes its own"
JOBS[order]=2
PAGE_LOADS[order]=2

echo "==> after the end, and after a cancel"
until_true 120 "8: the job of the order test ended" ended "${ORDER}"
post key-order "${body}"
replay "8: after the end: the same job" "${ORDER}"
check "8: and it says it succeeded" '.state == "succeeded"'
body="{\"type\":\"batch\",\"urls\":[\"${SITE_A}/page/1?ms=8000&j=cancel.x\"],\"defaults\":{\"level\":0},$(hook cancel)}"
post key-cancel "${body}"
must made "9: a job to cancel"
CANCEL="${ID}"
under_way() { [ "$(loads 'ms=8000&j=cancel.x' "$(site_log)")" -ge 1 ]; }
until_true 90 "9: its page is under way" under_way
call POST "/v1/jobs/${CANCEL}/cancel"
expect 200 "9: cancelled"
post key-cancel "${body}"
replay "9: sent again while the cancel waits for the page" "${CANCEL}"
until_true 60 "9: the job ended" ended "${CANCEL}"
post key-cancel "${body}"
replay "9: sent again after it" "${CANCEL}"
check "9: it says cancelled" '.state == "cancelled"'
ledger cancel 1 1

echo "==> keys that are none"
batch badkey > "${OUT}/body-badkey.json"
for one in "empty|" "256 characters|$(printf 'k%.0s' $(seq 1 256))" "a space inside|a b" "not ASCII|clé"; do
    hex="$(printf '%s' "${one#*|}" | od -An -tx1 | tr -d ' \n')"
    line="$(py "$(client)" key "${hex}" "${OUT}/body-badkey.json")"
    note "${one%%|*}: ${line}"
    case "${line}" in 4*) pass "16: a key that is ${one%%|*} is refused" ;; *) fail "16: a key that is ${one%%|*} is refused" "${line}" ;; esac
done
equal "16: and no job was made" "$(jobs_of badkey)" 0
post "$(printf 'k%.0s' $(seq 1 255))" "$(batch longkey)"
made "16: 255 characters are a key"
ledger longkey 1

echo "==> after a purge"
PURGE_TOKEN="$(newkey purge)"
body="$(batch purge)"
post key-purge "${body}" "${PURGE_TOKEN}"
must made "15: a job to purge"
purged="${ID}"
purge_key="$(sql "SELECT api_key_id FROM jobs WHERE id = '${purged}'")"
told() { [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE job_id = '${purged}' AND state = 'delivered'")" = 1 ]; }
until_true 120 "15: it ended and its event came" told
call POST /v1/admin/purge "{\"key_id\":\"${purge_key}\"}" "$(admin)"
expect 200 "15: the purge"
equal "15: the job is gone" "$(sql "SELECT count(*) FROM jobs WHERE id = '${purged}'")" 0
post key-purge "${body}" "${PURGE_TOKEN}"
note "15: WHAT THE KEY SAYS AFTER A PURGE: HTTP ${STATUS} $(value '{id, state, code} | tostring')"
case "${STATUS}" in
201)
    pass "15: after the purge the answer is a new job (the site is asked again)"
    # One job is left in the database; two events and two loads have been.
    JOBS[purge]=1
    PAGE_LOADS[purge]=2
    ;;
200)
    again="$(value .id)"
    call GET "/v1/jobs/${again}" '' "${PURGE_TOKEN}"
    expect 200 "15: the replay names a job that can be read"
    JOBS[purge]=0
    PAGE_LOADS[purge]=1
    ;;
*) fail "15: after the purge the answer is a job" "HTTP ${STATUS} ${BODY}" ;;
esac

echo "==> the limit of open jobs is 1, the request timeout 5 s"
# What is under way ends first: the recreate is no part of this try.
quiet() { [ "$(sql "SELECT count(*) FROM jobs WHERE state IN ('queued','running','paused')")" = 0 ]; }
until_true 300 "every job so far ended" quiet
setting KAGE__JOBS__MAX_OPEN_PER_KEY=1 KAGE__SERVER__REQUEST_TIMEOUT=5s
recreate kage > /dev/null 2>&1
must ready 180
L="$(newkey limit)"
a="$(page_of limit1)"
body="{\"type\":\"batch\",\"urls\":[\"${SITE_A}/page/1?ms=15000&j=limit1.x\"],\"defaults\":{\"level\":0},$(hook limit1)}"
post key-limit "${body}" "${L}"
must made "10: the one job the key may have"
LIMIT="${ID}"
ledger limit1 1
post key-limit "${body}" "${L}"
replay "10: at the limit the same request is a replay" "${LIMIT}"
refused="$(batch limit2)"
post key-limit-2 "${refused}" "${L}"
problem 429 jobs_limited "12: another job at the limit"
check "12: with the counts" '.open_jobs == 1 and .max_open_jobs == 1'
equal "12: and Retry-After" "$(grep -i '^retry-after:' <<< "${HEADERS}" | awk '{print $2}')" 60
equal "12: nothing stored" "$(jobs_of limit2)" 0
post key-limit "${refused}" "${L}"
note "13: another body under a used key at the limit: HTTP ${STATUS} $(value .code)"
problem 409 idempotency_key_reused "13: another body under a used key at the limit"
! ended "${LIMIT}" || not_met "10: the one job was still open while the limit was asked about"
until_true 90 "12: the first job ended" ended "${LIMIT}"
post key-limit-2 "${refused}" "${L}"
made "12: the refused key and body, sent again later, make the job"
ledger limit2 1

echo "==> twice at once at the limit"
bad=''
for round in $(seq 1 25); do
    tag="full${round}"
    token="$(newkey "${tag}")"
    batch "${tag}" > "${OUT}/body-race.json"
    n=$((2 + (round % 5 == 0) * 3))
    lines="$(py "${token}" race "${n}" "key-${tag}" "${OUT}/body-race.json")"
    if [ "$(grep -c '^201 - ' <<< "${lines}")" != 1 ] || [ "$(grep -c '^200 true ' <<< "${lines}")" != $((n - 1)) ]; then bad+="${tag}: ${lines}"$'\n'; fi
    ledger "${tag}" 1
done
equal "11: at a limit of one, the same at once is one 201 and replays, never 429" "${bad}" ''

echo "==> twice at once at the limit, both held at the write by a lock on the table"
lock_held() { [ "$(sql "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE c.relname = 'jobs' AND l.mode = 'ExclusiveLock' AND l.granted")" -ge 1 ]; }
waiter() { [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database() AND (query ILIKE '%INSERT INTO jobs%' OR query ILIKE '%idempotency_key = NULL%')")" -ge 1 ]; }
lock_for() { sql "BEGIN; LOCK TABLE jobs IN EXCLUSIVE MODE; SELECT pg_sleep($1); COMMIT" > /dev/null 2>&1; }
token="$(newkey locked)"
batch locked2 > "${OUT}/body-race.json"
lock_for 4 &
lock_pid=$!
until_true 20 "11: the table is locked" lock_held
py "${token}" race 2 key-locked2 "${OUT}/body-race.json" > "${OUT}/locked2" &
race_pid=$!
until_true 10 "11: a write waits for the lock" waiter
wait "${lock_pid}" "${race_pid}"
note "$(cat "${OUT}/locked2")"
equal "11: held at the write, at the limit: one 201 and one replay" "$(awk '{print $1":"$2}' "${OUT}/locked2" | sort | tr '\n' ' ')" "200:true 201:- "
ledger locked2 1

echo "==> a database that does not take the write within the request's time"
token="$(newkey late)"
body="$(batch late)"
lock_for 12 &
lock_pid=$!
until_true 20 "17: the table is locked" lock_held
post key-late "${body}" "${token}"
note "17: HTTP ${STATUS} $(value .code) after ${TOOK} s"
case "${STATUS}" in 408 | 500 | 503) pass "17: the client hears that it was not done" ;; *) fail "17: the client hears that it was not done" "HTTP ${STATUS} ${BODY}" ;; esac
wait "${lock_pid}"
post key-late "${body}" "${token}"
once "17: sent again, one job"
kept="${ID}"
post key-late "${body}" "${token}"
replay "17: and then a replay" "${kept}"
ledger late 1

echo "==> the key's time is 20 s, one job runs at a time, a key may have 100 items waiting"
until_true 300 "every job so far ended" quiet
setting KAGE__JOBS__MAX_OPEN_PER_KEY=200 KAGE__SERVER__REQUEST_TIMEOUT=30s KAGE__JOBS__IDEMPOTENCY_TTL=20s \
    KAGE__JOBS__MAX_RUNNING=1 KAGE__JOBS__MAX_ITEMS=50 KAGE__JOBS__MAX_QUEUED_ITEMS_PER_KEY=100
recreate kage > /dev/null 2>&1
must ready 180
expired() { [ "$(sql "SELECT count(*) FROM jobs WHERE id = '$1' AND idempotency_until <= now()")" = 1 ]; }
body="$(batch ttl)"
post key-ttl "${body}"
must made "14: a job"
old="${ID}"
post key-ttl "${body}"
replay "14: within its time the key names it" "${old}"
body2="$(batch ttltwo)"
post key-ttltwo "${body2}"
made "14: another job"
old2="${ID}"
until_true 40 "14: the first key's time is over" expired "${old}"
post key-ttl "${body}"
made "14: after its time the same request makes a new job"
new="${ID}"
equal "14: another id" "$([ "${new}" != "${old}" ] && echo another)" another
post key-ttl "${body}"
replay "14: and the key names the new one" "${new}"
ledger ttl 2
until_true 40 "14: the second key's time is over" expired "${old2}"
echo "${body2}" > "${OUT}/body-race.json"
lines="$(py "$(client)" race 2 key-ttltwo "${OUT}/body-race.json")"
note "${lines}"
equal "14: twice at once after the time: one new job and its replay" "$(awk '{print $1":"$2}' <<< "${lines}" | sort | tr '\n' ' ')$(awk '{print $3}' <<< "${lines}" | sort -u | grep -vc "${old2}")" "200:true 201:- 1"
ledger ttltwo 2
until_true 90 "every job so far ended" quiet

echo "==> a crawl cut off in its COMMIT, behind a job that takes the one place"
equal "18: the trigger is still there" "$(sql "SELECT count(*) FROM pg_trigger WHERE tgname = 'try_commit'")" 1
BLOCK="$(newkey block)"
post key-block "{\"type\":\"batch\",\"urls\":[\"${SITE_A}/page/1?ms=70000&j=block.x\"],\"defaults\":{\"level\":0,\"timeout_ms\":120000},$(hook block)}" "${BLOCK}"
must made "18: the job that holds the place"
BLOCKER="${ID}"
ledger block 1
blocking() { [ "$(loads 'ms=70000&j=block.x' "$(site_log)")" -ge 1 ]; }
until_true 30 "18: its page is under way" blocking
# Five pages in one batch, for the weighing below.
five() {
    local urls='' n
    for n in 1 2 3 4 5; do urls+="${urls:+,}\"${SITE_A}/page/${n}?j=$1.x\""; done
    echo "{\"type\":\"batch\",\"urls\":[${urls}],\"defaults\":{\"level\":0},$(hook "$1")}"
}
CONTROL="$(newkey crawlcontrol)"
for n in 1 2; do
    post "key-cc${n}" "$(crawl "cc${n}")" "${CONTROL}"
    made "18: control: crawl ${n} of one page, its line whole"
    check "18: control: it shows its crawl" '.crawl != null and .crawl.max_pages == 1'
    ledger "cc${n}" 1
done
post key-cc5 "$(five cc5)" "${CONTROL}"
made "18: control: two crawls of one page and five pages more fit a bound of 100"
ledger cc5 1 5
CUT="$(newkey crawlcut)"
for n in 1 2; do
    tag="slowcommit-cr${n}"
    body="$(crawl "${tag}")"
    cut "${tag}" "key-${tag}" "${body}" fin "${CUT}"
    until_true 20 "18: ${tag}: the write is over" awake
    post "key-${tag}" "${body}" "${CUT}"
    once "1: ${tag}: sent again, one job"
    note "18: ${tag}: state $(value .state), crawl $(value '.crawl | tostring' | head -c 200)"
    check "18: ${tag}: a job of kind crawl shows its crawl" '.state != "queued" or (.crawl != null and .crawl.max_pages == 1)'
    ledger "${tag}" 1
done
[ "$(state_of "${BLOCKER}")" = running ] || not_met "18: the one place was still held when the crawls were looked at"
body="$(five cr5)"
post key-cr5 "${body}" "${CUT}"
note "18: five pages after two cut crawls of one page: HTTP ${STATUS} $(value '{code, open_jobs, queued_items, max_queued_items} | tostring')"
if [ "${STATUS}" = 201 ]; then
    pass "18: two crawls of one page whose line broke and five pages more fit a bound of 100"
    ledger cr5 1 5
else
    fail "18: two crawls of one page whose line broke and five pages more fit a bound of 100" "HTTP ${STATUS} ${BODY}"
    ledger cr5 0 0
fi

echo "==> at the end: every tag's jobs, page loads, form and events"
until_true 240 "every job ended" quiet
post key-after "$(batch afterall)"
made "1: after all these drops a new job is still accepted"
ledger afterall 1
CALL_LIMIT=10 call GET /readyz '' ''
expect 200 "1: and the server is ready"
# The results of the other keys' jobs are not the client's to read.
BOOKS_ONLY="AND j.api_key_id = '$(client | cut -d _ -f 2)'"
books 300
all_told() {
    [ "$(sql "SELECT count(*) FROM webhook_deliveries WHERE state NOT IN ('delivered','superseded')")" = 0 ]
}
until_true 180 "3: every event is delivered" all_told
log="$(site_log)"
hooks="$(hooks_seen)"
wrong_jobs='' wrong_pages='' wrong_events=''
for tag in "${!JOBS[@]}"; do
    got="$(jobs_of "${tag}")"
    [ "${got}" = "${JOBS[${tag}]}" ] || wrong_jobs+="${tag}: ${got} jobs, wanted ${JOBS[${tag}]}"$'\n'
    want="${JOBS[${tag}]}"
    # A purged job is gone from the database, its event had come before.
    if [ "${tag}" = purge ]; then want=$((want + 1)); fi
    events="$(jq --arg path "/h/${tag}.x" '[.[] | select(.path == $path and .event != "job.progress" and .verified) | .delivery] | unique | length' <<< "${hooks}")"
    [ "${events}" = "${want}" ] || wrong_events+="${tag}: ${events} events, wanted ${want}"$'\n'
    got="$(loads "j=${tag}.x" "${log}")"
    [ "${got}" = "${PAGE_LOADS[${tag}]}" ] || wrong_pages+="${tag}: ${got} loads, wanted ${PAGE_LOADS[${tag}]}"$'\n'
done
note "${#JOBS[@]} tags, $(jq length <<< "${log}") requests at the site, $(jq length <<< "${hooks}") deliveries"
equal "1: every tag has its jobs and no more" "${wrong_jobs}" ''
equal "2: every page was asked for as often as its jobs" "${wrong_pages}" ''
equal "2: the flow's form came once" "$(jq '[.[] | select(.method == "POST" and (.url | endswith("/send?ms=701")))] | length' <<< "${log}")" 1
equal "3: every job had one end event, signed" "${wrong_events}" ''
equal "3: the flow's job succeeded" "$(state_of "${FLOW_JOB}")" succeeded
equal "2: /robots.txt was never asked for" "$(jq '[.[] | select(.url | test("robots.txt"))] | length' <<< "${log}")" 0
finish
