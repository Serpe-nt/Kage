#!/usr/bin/env bash
# try: a second server while the first works jobs, then the first killed: refused with the text, then at once
# limit: 25m
#
# The documents give no command for a second server, so none is typed: it is
# the bench's `kage2`, a compose service of its own on the same database, with
# `restart: "no"` and a forwarder name of its own. The job lease is the shipped
# one (60 s), not the 10 s of the end-to-end world.
# Shown by tests already, and only a step here: the text, exit 1 and the first
# staying healthy at rest (crates/kage/tests/cli.rs, tests/e2e/jobs.sh), the
# lock going with its session (crates/kage-store/tests/server_lock.rs), a
# second one serving at some time after the first is killed (bench/005.sh).
# New: with jobs under way, the times, the leases, each page's count, the way
# back, and a server that crashes and is started by compose.
set -uo pipefail
source "${QA3}/lib.sh"

N=0
# chk <what> <must> <got> <yes or nothing>
chk() {
    N=$((N + 1))
    local line
    line="${N} $1 | must: $2 | got: $(tr '\n' ' ' <<< "$3" | head -c 700)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
now() { date +%s.%N; }
since() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.1f", b - a }'; }
at_most() { awk -v a="${1:-x}" -v b="$2" 'BEGIN { if (a ~ /^-?[0-9.]+$/ && a + 0 <= b) print "yes" }'; }

WORDS='The shop sells lamps and chairs to everybody who asks for them, and has done so for many years.'
# pages <host> <letter> <count> <delay ms>: programs them and prints the URLs as JSON.
pages() {
    local i urls=()
    for i in $(seq 1 "$3"); do
        page "{\"path\":\"/$2${i}\",\"body\":\"<html><head><title>Page $2${i}</title></head><body><h1>Page $2${i}</h1><p>${WORDS}</p></body></html>\",\"delay_ms\":$4}" || exit 3
        urls+=("\"http://$1:8091/$2${i}\"")
    done
    (IFS=,; echo "[${urls[*]}]")
}
# batch <level> <urls json>: leaves JOB.
batch() {
    job "{\"type\":\"batch\",\"urls\":$2,\"defaults\":{\"level\":$1}}"
    [ -n "${JOB}" ] || { fail "a batch at level $1 is taken" "HTTP ${STATUS} ${BODY}"; finish; }
}

LOCK_SQL="SELECT l.pid, a.application_name FROM pg_locks l JOIN pg_stat_activity a USING (pid) WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1 AND ((l.classid::bigint << 32) | l.objid::bigint) = $((0x6b61676573657276))"
holder() { sql "${LOCK_SQL}"; }
one_line() { [ -n "$1" ] && [ "$(grep -c . <<< "$1")" = 1 ]; }
status_of() { docker inspect --format '{{.State.Status}}' "$(_container "$1")" 2> /dev/null; }
refusals() { klog "$1" | grep --count 'another kage server is running on this database'; }
ready_code() { curl --silent --output /dev/null --max-time 3 --write-out '%{http_code}' "$(SERVER="$1" base)/readyz"; }
# ready_after <server> <from> <limit s>: seconds from <from> to its first 200, or "never".
ready_after() {
    local url end=$((SECONDS + $3))
    url="$(SERVER="$1" base)/readyz"
    while [ "${SECONDS}" -lt "${end}" ]; do
        if curl --silent --fail --output /dev/null --max-time 2 "${url}"; then
            since "$2"
            return 0
        fi
        sleep 0.5
    done
    echo never
}
# items <job> <server>: leaves the items in BODY.
items() { SERVER="$2" call GET "/v1/jobs/$1/items?limit=50&results=false"; }
done_paths() { jq --raw-output '.items[] | select(.state == "succeeded") | .url' <<< "${BODY}" | sed 's#^http://[^/]*##' | tr '\n' ' '; }
# read_whole <job> <server> <letter> <count> <paths done before the kill> <label>
read_whole() {
    local seen i times counts='' none=0 twice=0 more=0 again=''
    SERVER="$2" job_end "$1" 240
    chk "$6: the job the killed server held ends well" "succeeded" "$(value '{state, error, paused}|tostring')" \
        "$([ "$(value .state)" = succeeded ] && echo yes)"
    items "$1" "$2"
    chk "$6: every item of it" "$4 items, each succeeded with outcome ok" \
        "$(jq --compact-output '[.items[] | "\(.seq):\(.state):\(.outcome):\(.error)"]' <<< "${BODY}")" \
        "$([ "$(value "(.items | length == $4) and all(.items[]; .state == \"succeeded\" and .outcome == \"ok\")")" = true ] && echo yes)"
    seen="$(pages_seen)"
    for i in $(seq 1 "$4"); do
        times="$(asked "/$3${i}" "${seen}")"
        counts+="$3${i}=${times} "
        [ "${times}" != 0 ] || none=$((none + 1))
        [ "${times}" != 2 ] || twice=$((twice + 1))
        [ "${times}" -le 2 ] || more=$((more + 1))
    done
    chk "$6: what the site was asked" "each page once; only the one under way at the kill may be asked twice" "${counts}" \
        "$([ "${none}" = 0 ] && [ "${twice}" -le 1 ] && [ "${more}" = 0 ] && echo yes)"
    for i in $5; do
        [ "$(asked "${i}" "${seen}")" = 1 ] || again+="${i} "
    done
    chk "$6: what was done before the kill is not asked for again" "asked once: ${5:-none was done}" "asked more often: ${again:-none}" \
        "$([ -z "${again}" ] && echo yes)"
}

up KAGE__JOBS__LEASE=60s || exit 3
trap 'second kill > /dev/null 2>&1' EXIT
lease_set="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container kage)" | grep '^KAGE__JOBS__LEASE=')"
[ "${lease_set}" = "KAGE__JOBS__LEASE=60s" ] || { _bench "the lease is not the shipped one: ${lease_set}"; exit 3; }
second define || { _bench "the second server cannot be defined"; exit 3; }

urls_a="$(pages page-a.test a 12 4000)"
urls_b="$(pages page-b.test b 8 3000)"

echo "==> two jobs on the first server"
batch 0 "${urls_a}"
A="${JOB}"
batch 2 "${urls_b}"
B="${JOB}"
both_under_way() { [ "$(asked /a2)" -ge 1 ] && [ "$(asked /b1)" -ge 1 ]; }
must until_true 120 "both jobs are under way" both_under_way
held_by="$(holder)"
chk "one session holds the server's lock" "one, named kage <id>" "${held_by}" \
    "$(one_line "${held_by}" && grep -q '|kage ' <<< "${held_by}" && echo yes)"
claims="$(sql "SELECT id, worker FROM jobs ORDER BY id")"

echo "==> a second server while the first works"
second start
exited() { [ "$(status_of kage2)" = exited ]; }
until_true 60 "the second server has exited" exited
chk "it does not stay" "exited, code 1 (75 is only for a lock that was lost)" "$(status_of kage2), code $(exit_code kage2)" \
    "$([ "$(status_of kage2)" = exited ] && [ "$(exit_code kage2)" = 1 ] && echo yes)"
times="$(docker inspect --format '{{.State.StartedAt}} {{.State.FinishedAt}}' "$(_container kage2)")"
took="$(awk -v a="$(date -d "${times% *}" +%s.%N)" -v b="$(date -d "${times#* }" +%s.%N)" 'BEGIN { printf "%.1f", b - a }')"
chk "it exits at once" "within 10 s of its start" "${took} s" "$(at_most "${took}" 10)"
said="$(klog kage2)"
chk "it says why" "another kage server is running on this database" \
    "$(grep 'another kage server' <<< "${said}" | head -n 1)" \
    "$(grep -q 'another kage server is running on this database' <<< "${said}" && echo yes)"
started="$(grep -E -c 'policies loaded|the forwarder listens' <<< "${said}")"
chk "and has started nothing before it" "no line of policies or a forwarder" "${started} such lines of $(grep -c . <<< "${said}")" \
    "$([ "${started}" = 0 ] && echo yes)"
chk "the first is still ready" "200" "$(ready_code 1)" "$([ "$(ready_code 1)" = 200 ] && echo yes)"
call GET /metrics '' "$(admin)"
metric="$(grep '^kage_server_lock_held' <<< "${BODY}")"
chk "and says it holds the lock" "kage_server_lock_held 1" "HTTP ${STATUS} ${metric}" "$([ "${metric}" = 'kage_server_lock_held 1' ] && echo yes)"
chk "the lock is the same session's" "${held_by}" "$(holder)" "$([ "$(holder)" = "${held_by}" ] && echo yes)"
chk "the jobs are still the first's" "the same claim on each" "$(sql "SELECT id, worker FROM jobs ORDER BY id")" \
    "$([ "$(sql "SELECT id, worker FROM jobs ORDER BY id")" = "${claims}" ] && echo yes)"

echo "==> the first is killed, the second started at once"
items "${A}" 1
done_a="$(done_paths)"
a_left="$(value '[.items[] | select(.state != "succeeded")] | length')"
items "${B}" 1
done_b="$(done_paths)"
b_left="$(value '[.items[] | select(.state != "succeeded")] | length')"
if [ "${a_left:-0}" = 0 ] || [ "${b_left:-0}" = 0 ]; then
    not_met "both jobs still have pages to do at the kill (left: ${a_left:-?} and ${b_left:-?})"
    finish
fi
before="$(refusals kage2)"
killed="$(now)"
svc kill kage > /dev/null 2>&1
lease_a="$(sql "SELECT worker, extract(epoch FROM lease_until) FROM jobs WHERE id = '${A}'")"
lease_b="$(sql "SELECT worker, extract(epoch FROM lease_until) FROM jobs WHERE id = '${B}'")"
second start
took="$(ready_after 2 "${killed}" 120)"
chk "the next one serves at once" "/readyz 200 within 30 s of the kill" "${took} s" "$(at_most "${took}" 30)"
chk "and was not refused once" "no new refusal in its log, running" "$(refusals kage2) refusals (before: ${before}), $(status_of kage2)" \
    "$([ "$(refusals kage2)" -le "${before}" ] && [ "$(status_of kage2)" = running ] && echo yes)"
if [ "${took}" = never ]; then
    note "$(klog kage2 | tail -n 5 | head -c 1500)"
    finish
fi
now_held="$(holder)"
chk "it holds the lock, alone" "one session, not the killed one's (${held_by})" "${now_held}" \
    "$(one_line "${now_held}" && [ "${now_held}" != "${held_by}" ] && echo yes)"

echo "==> the jobs, once their leases run out"
# look <job> <"worker|lease_until" at the kill>: once another claim holds it,
# the seconds since that lease ran out.
look() {
    local row
    row="$(sql "SELECT COALESCE(worker::text, '-'), extract(epoch FROM now()) FROM jobs WHERE id = '$1'")"
    [ -n "${row}" ] && [ "${row%%|*}" != "${2%%|*}" ] || return 0
    awk -v a="${2##*|}" -v b="${row##*|}" 'BEGIN { printf "%.1f", b - a }'
}
# Both in one loop: the two leases end up to 20 s apart.
late_a='' late_b=''
end=$((SECONDS + 100))
while [ "${SECONDS}" -lt "${end}" ] && { [ -z "${late_a}" ] || [ -z "${late_b}" ]; }; do
    [ -n "${late_a}" ] || late_a="$(look "${A}" "${lease_a}")"
    [ -n "${late_b}" ] || late_b="$(look "${B}" "${lease_b}")"
    sleep 1
done
for one in "level 0:${late_a}" "level 2:${late_b}"; do
    late="${one#*:}"
    chk "${one%%:*}: taken up when its lease ran out" "0 to 15 s after the lease's end (looked at about each second)" \
        "${late:-no new claim within 100 s} s after it" \
        "$(awk -v l="${late:-x}" 'BEGIN { if (l ~ /^-?[0-9.]+$/ && l + 0 >= 0 && l + 0 <= 15) print "yes" }')"
done
read_whole "${A}" 2 a 12 "${done_a}" "level 0"
# The killed server's browser context is still open, with its forwarder: a
# context_conflict in these items is known.md's F523, met after a kill.
read_whole "${B}" 2 b 8 "${done_b}" "level 2 (context_conflict here: compare F523)"
open="$(sql "SELECT count(*) FILTER (WHERE finished_at IS NULL), count(*) FROM requests")"
chk "no request is left without an end" "0 open" "open|all: ${open}" "$([ "${open%%|*}" = 0 ] && echo yes)"

echo "==> the way back: the first is started beside the second, then the second stopped"
before="$(refusals kage)"
second_held="$(holder)"
# `docker start`, not `compose start`, which would run `migrate` again first.
docker start "$(_container kage)" > /dev/null
first_refused() { [ "$(refusals kage)" -gt "${before}" ]; }
until_true 60 "the first, started again, is refused" first_refused
chk "the first is refused in its turn" "a refusal in its log" "$(($(refusals kage) - before)) refusals" \
    "$([ "$(refusals kage)" -gt "${before}" ] && echo yes)"
sleep 10
chk "compose's restarts of it leave the second alone" "200, the same lock session" "$(ready_code 2), $(holder)" \
    "$([ "$(ready_code 2)" = 200 ] && [ "$(holder)" = "${second_held}" ] && echo yes)"
second stop > /dev/null 2>&1
stopped="$(now)"
chk "the second stops cleanly" "exited, code 0" "$(status_of kage2), code $(exit_code kage2)" \
    "$([ "$(status_of kage2)" = exited ] && [ "$(exit_code kage2)" = 0 ] && echo yes)"
took="$(ready_after 1 "${stopped}" 120)"
chk "the first serves again with nothing more done" "/readyz 200 within 90 s (compose's restart waits at most 60 s)" "${took} s" \
    "$(at_most "${took}" 90)"
[ "${took}" != never ] || { note "$(klog kage | tail -n 5 | head -c 1500)"; finish; }

echo "==> a server that crashes under way, and is started by compose"
urls_c="$(pages page-c.test c 12 4000)"
urls_d="$(pages page-d.test d 8 3000)"
batch 0 "${urls_c}"
C="${JOB}"
batch 2 "${urls_d}"
D="${JOB}"
again_under_way() { [ "$(asked /c2)" -ge 1 ] && [ "$(asked /d1)" -ge 1 ]; }
must until_true 120 "both jobs are under way" again_under_way
# A server that has run for 10 s is started again by Docker without a wait.
sleep 8
items "${C}" 1
done_c="$(done_paths)"
items "${D}" 1
done_d="$(done_paths)"
before="$(refusals kage)"
starts="$(restarts kage)"
crashed="$(now)"
crash kage
restarted() { [ "$(restarts kage)" -gt "${starts}" ]; }
must until_true 60 "compose started it again" restarted
took="$(ready_after 1 "${crashed}" 120)"
chk "a killed server holds nothing" "/readyz 200 within 30 s of the kill" "${took} s" "$(at_most "${took}" 30)"
chk "and the one started after it is not refused once" "no new refusal, one restart" \
    "$(($(refusals kage) - before)) new refusals, $(($(restarts kage) - starts)) restarts" \
    "$([ "$(refusals kage)" = "${before}" ] && [ "$(($(restarts kage) - starts))" = 1 ] && echo yes)"
[ "${took}" != never ] || { note "$(klog kage | tail -n 5 | head -c 1500)"; finish; }
read_whole "${C}" 1 c 12 "${done_c}" "after a crash, level 0"
read_whole "${D}" 1 d 8 "${done_d}" "after a crash, level 2"
open="$(sql "SELECT count(*) FILTER (WHERE finished_at IS NULL), count(*) FROM requests")"
chk "no request is left without an end after the crash" "0 open" "open|all: ${open}" "$([ "${open%%|*}" = 0 ] && echo yes)"
finish
