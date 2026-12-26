#!/usr/bin/env bash
# try: a sidecar's container is replaced under a persona's open browser, five ways, both engines
# limit: 60m
#
# For F515. Each case: a session pins a persona of the engine, a site sets a
# cookie, the page after it sends it back, the sidecar is taken away under the
# open browser, and the same session fetches again.
#
#   a  up --detach --wait --force-recreate of the one sidecar, browser idle
#   b  the same while a slow page (25 s) is under way
#   c  compose stop, compose rm, compose up
#   e  docker restart of the same container
#   d  the whole stack down (volumes kept) and up, both engines' browsers open
#
# How a case is told apart from Docker's own limit (10 s unless compose says
# more): the old container's `kill` and `die` events are followed while it
# goes. A stop "by itself" has no SIGKILL and no exit 137, however long it
# took; signal 9 or exit 137 says that Docker's grace ran out and it killed
# the sidecar. The time from the first signal to the end is printed. That the
# stop ends by itself is a check of its own (x.1, F515 with contract-23); the
# cookie is judged only after such a stop, and only noted after a kill.
#
# The first fetch after is to be `ok`: no document names one that may fail.
# Only where it is not, one is asked again every 15 s for 90 s, to tell "once"
# from "never".
#
# Where this differs from what an operator types: compose is the world's `dc`
# with --wait-timeout; `rm` has --force (nobody is there to say yes); the
# stopped container's log is followed while it stops (and in c also read with
# `docker logs` after the stop), so that (a) stays one command. Pages are
# level 2, at the pace `fast`. After a case with a failure the next one gets a
# world of its own, so that a persona that was broken cannot fail it.
#
# Not here: the sidecar that ends itself and is started again in the same
# container, which tests/e2e/extract.sh shows for Chromium.
set -uo pipefail
source "${QA3}/lib.sh"

COOKIE=kq086
WORK="$(mktemp --directory)"
PIDS=()
STALE=0 WORLDS=1
declare -A SESSION PERSONA FOLDER OLD_ID EVENTS LOGS GOOD

cleanup() {
    local pid
    for pid in "${PIDS[@]:-}"; do
        if [ -n "${pid}" ]; then kill "${pid}" 2> /dev/null; fi
    done
    rm -rf "${WORK}"
}
trap cleanup EXIT

# t <no> <what> <must> <got> <0 = it held>
t() {
    local line="$1 $2 | must: $3 | got: $(tr '\n' ' ' <<< "$4" | head -c 500)"
    if [ "$5" -eq 0 ]; then pass "${line}"; else fail "${line}"; fi
}

# No address of a proxy and no secret goes into what is kept.
redact() {
    sed -E 's#(https?|socks5)://[^ "\\]+#<url>#g; s#(--proxy-server=)[^ "\\]+#\1<x>#g; s#([0-9]{1,3}\.){3}[0-9]{1,3}#<ip>#g; s#(proxy-[abc]|kage):[0-9]+#<proxy>#g; s#("(password|username|token|authorization|secret)"[ ]*:[ ]*)"[^"]*"#\1"<x>"#gI'
}

# The operator's compose command, with a limit of its own.
compose() { timeout 420 bash /scripts/qa/stack.sh dc "${WORLD}" "$@" >> "${OUT}/compose.log" 2>&1; }
# command_ok <no> <what> <command ...>
command_ok() {
    local no="$1" what="$2" code
    shift 2
    "$@"
    code=$?
    t "${no}" "${what}" "exit 0" "exit ${code}" "${code}"
    if [ "${code}" -ne 0 ]; then tail -n 15 "${OUT}/compose.log" | redact; fi
}

html() { echo "<html><head><title>Page $1</title></head><body><h1>Page $1</h1><p>A page with some words to read, for $1.</p></body></html>"; }
got() { echo "HTTP ${STATUS} $(value '"outcome=\(.outcome // .code // "-") reason=\(.reason // "-") persona=\(.persona.id // "-") attempts=\([.attempts[]? | "\(.engine // "-"):\(.reason // .outcome)"] | join(","))"') after ${TOOK} s"; }
is_ok() { [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]; }
cookie_at() { jq -r --arg p "$1" '[.[] | select(.url == $p)] | last | .headers.cookie // ""' <<< "$(pages_seen)"; }
retired() { cli persona list --json | jq -r --arg id "$1" '.personas[] | select(.id == $id) | if .retired_at == null then "not retired" else "retired (\(.retire_reason // "-"))" end'; }

# locks <engine>: which locks the persona's profile folder holds. The folder's
# name was asked while the database was there (prepare).
locks() {
    local folder="${FOLDER[$1]:-}" volume name found=''
    volume="$(docker volume inspect "qa-${WORLD}_personas" --format '{{.Mountpoint}}')"
    if [ -z "${folder}" ] || [ -z "${volume}" ] || ! sudo test -d "${volume}/${folder}/user-data"; then
        echo "the profile's folder was not found"
        return
    fi
    for name in SingletonLock lock .parentlock; do
        local path="${volume}/${folder}/user-data/${name}"
        if sudo test -L "${path}" || sudo test -e "${path}"; then
            found="${found} ${name}"
            # Chrome's names the host and the process that hold it.
            if [ "${name}" = SingletonLock ]; then found="${found}(-> $(sudo readlink "${path}"))"; fi
        fi
    done
    echo "locks in the profile:${found:- none}"
}

# error_lines: of a sidecar's log on stdin, what says why a browser did not open.
error_lines() {
    local all
    all="$(cat)"
    {
        grep -oiE '.{0,200}(SingletonLock|ProcessSingleton|profile appears|in use by another|already running|parentlock).{0,200}' <<< "${all}" | tail -n 3
        grep -E '"level":(50|60)|browser_launch_failed' <<< "${all}" | tail -n 3 | cut -c 1-500
    } | redact
}
# diagnose <engine>: after a failure.
diagnose() {
    note "$(locks "$1")"
    note "the sidecar's lines of now:"
    klog "browser-$1" | error_lines | sed 's/^/     | /'
    note "the stopped sidecar's lines:"
    if [ -f "${WORK}/$1.log" ]; then error_lines < "${WORK}/$1.log" | sed 's/^/     | /'; fi
}

# A world of its own after a case that failed.
fresh() {
    if [ "${STALE}" -eq 0 ]; then return; fi
    stack down "${WORLD}" > /dev/null 2>&1
    WORLDS=$((WORLDS + 1))
    WORLD="w${WORLDS}"
    export WORLD
    up || exit 3
    STALE=0
}

# prepare <no> <engine> <host> <key>: a session, a cookie, and it comes back.
prepare() {
    local no="$1" engine="$2" host="$3" k="$4" at="http://page-$3.test:8091/086/$4"
    call POST /v1/sessions "{\"persona\":{\"engines\":[\"${engine}\"]},\"domain\":\"page-${host}.test\"}"
    SESSION[${engine}]="$(value '.id // empty')"
    PERSONA[${engine}]="$(value '.persona.id // empty')"
    if [ -z "${SESSION[${engine}]}" ] || [ -z "${PERSONA[${engine}]}" ]; then
        t "${no}.0" "a session pins a ${engine} persona" "a session with a persona" "HTTP ${STATUS} ${BODY}" 1
        return 1
    fi
    FOLDER[${engine}]="$(sql "SELECT profile_dir FROM personas WHERE id = '${PERSONA[${engine}]}'")"
    page "{\"path\":\"/086/${k}/set\",\"headers\":{\"content-type\":\"text/html; charset=utf-8\",\"set-cookie\":\"${COOKIE}=${k}; Max-Age=86400; Path=/\"},\"body\":\"$(html "${k}-set")\"}"
    page "{\"path\":\"/086/${k}/before\",\"body\":\"$(html "${k}-before")\"}"
    fetch "${at}/set" 2 "\"session_id\":\"${SESSION[${engine}]}\""
    local first
    first="$(got)"
    fetch "${at}/before" 2 "\"session_id\":\"${SESSION[${engine}]}\""
    local sent held=1
    sent="$(cookie_at "/086/${k}/before")"
    if is_ok && grep -qF "${COOKIE}=${k}" <<< "${sent}" && [ "$(value .persona.id)" = "${PERSONA[${engine}]}" ]; then held=0; fi
    t "${no}.0" "before: ${engine} persona ${PERSONA[${engine}]} reads and sends the site's cookie" "ok, ${COOKIE}=${k}" "${first}; then $(got); cookie '${sent}'" "${held}"
    return "${held}"
}

# watch <engine ...>: follows the sidecar's container that is about to go.
watch() {
    local engine
    for engine in "$@"; do
        OLD_ID[${engine}]="$(docker inspect --format '{{.Id}}' "$(_container "browser-${engine}")")"
        docker events --filter "container=${OLD_ID[${engine}]}" --filter event=kill --filter event=die \
            --format '{{.TimeNano}} {{.Action}} {{index .Actor.Attributes "signal"}}{{index .Actor.Attributes "exitCode"}}' \
            > "${WORK}/${engine}.events" 2>&1 &
        EVENTS[${engine}]=$!
        PIDS+=("$!")
        docker logs --follow "${OLD_ID[${engine}]}" > "${WORK}/${engine}.log" 2>&1 &
        LOGS[${engine}]=$!
        PIDS+=("$!")
    done
    sleep 2
}

# stopped <no> <engine> <key>: how the old container ended. Sets GOOD[engine].
stopped() {
    local no="$1" engine="$2" k="$3" killed seconds signals code
    sleep 2
    kill "${EVENTS[${engine}]}" "${LOGS[${engine}]}" 2> /dev/null
    tail -n 400 "${WORK}/${engine}.log" | redact > "${OUT}/${k}-stopped-sidecar.log"
    read -r killed seconds signals code < <(awk '
        $2 == "kill" { if (!from) from = $1; signals = signals (signals ? "," : "") $3; if ($3 == "9") killed = 1 }
        $2 == "die" && !to { to = $1; code = $3 }
        END {
            if (code == "137") killed = 1
            printf "%d %s %s %s\n", killed, (from && to) ? sprintf("%.1f", (to - from) / 1e9) : "-", signals ? signals : "-", to ? code : "-"
        }' "${WORK}/${engine}.events")
    GOOD[${engine}]=no
    note "after the old ${engine} sidecar ended, $(locks "${engine}")"
    if [ "${code:--}" = - ]; then
        not_met "${no}.1 the end of the old ${engine} sidecar was seen"
        return
    fi
    if [ "${killed}" = 0 ]; then GOOD[${engine}]=yes; fi
    t "${no}.1" "the ${engine} sidecar's stop ends by itself, not by Docker's kill" "no signal 9, no exit 137" \
        "signals ${signals}, exit ${code}, ${seconds} s" "${killed}"
}

# cookie <no> <engine> <key> <path of the first page that was ok>
cookie() {
    local sent held=1
    sent="$(cookie_at "$4")"
    if grep -qF "${COOKIE}=$3" <<< "${sent}"; then held=0; fi
    if [ "${GOOD[$2]}" != yes ]; then
        note "$1.4 not judged, the browser was not ended in good order; the site got the cookie '${sent}'"
    else
        t "$1.4" "the cookie of before is sent again by the ${2} persona" "${COOKIE}=$3" "'${sent}'" "${held}"
    fi
}

# after <no> <engine> <host> <key> <failures before the case>: the same session once more.
after() {
    local no="$1" engine="$2" k="$4" at="http://page-$3.test:8091/086/$4" held state id failed="$5"
    until_true 90 "browser-${engine} is healthy again" healthy "browser-${engine}"
    page "{\"path\":\"/086/${k}/after\",\"body\":\"$(html "${k}-after")\"}"
    fetch "${at}/after" 2 "\"session_id\":\"${SESSION[${engine}]}\""
    # The one later fetch a document names: a site paused for its errors (8.3).
    if [ "$(value .reason)" = server_errors ]; then
        note "the site is paused (server_errors): asked again after 40 s"
        sleep 40
        fetch "${at}/after" 2 "\"session_id\":\"${SESSION[${engine}]}\""
    fi
    id="$(value '.persona.id // empty')"
    local answer
    answer="$(got)"
    state="$(retired "${PERSONA[${engine}]}")"
    held=1
    if [ "${id}" = "${PERSONA[${engine}]}" ] && [ "${state}" = "not retired" ]; then held=0; fi
    t "${no}.2" "the same ${engine} persona is asked, and is there still (else: persona lost)" "${PERSONA[${engine}]}, not retired" "${id:-none}, ${state:-gone}" "${held}"
    if is_ok; then
        t "${no}.3" "the first fetch after is ok (${engine})" "200 ok" "${answer}" 0
        cookie "${no}" "${engine}" "${k}" "/086/${k}/after"
    else
        t "${no}.3" "the first fetch after is ok (${engine})" "200 ok" "${answer}; ${BODY}" 1
        diagnose "${engine}"
        page "{\"path\":\"/086/${k}/later\",\"body\":\"$(html "${k}-later")\"}"
        local end=$((SECONDS + 90))
        while :; do
            sleep 15
            fetch "${at}/later" 2 "\"session_id\":\"${SESSION[${engine}]}\""
            if is_ok || [ "${SECONDS}" -ge "${end}" ]; then break; fi
        done
        held=1
        if is_ok && [ "$(value .persona.id)" = "${PERSONA[${engine}]}" ]; then held=0; fi
        t "${no}.5" "a later fetch within 90 s is ok, by the same ${engine} persona" "200 ok" "$(got); persona $(retired "${PERSONA[${engine}]}")" "${held}"
        if [ "${held}" -eq 0 ]; then
            cookie "${no}" "${engine}" "${k}" "/086/${k}/later"
        else
            skip "${no}.4 no page after, so no cookie to see (${engine})"
        fi
    fi
    # Any failure of the case, the stop's too.
    if [ "${_failed}" -gt "${failed}" ]; then diagnose "${engine}"; fi
    call DELETE "/v1/sessions/${SESSION[${engine}]}"
}

same_kage() {
    local now
    now="$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage)")"
    local held=1
    if [ "${now}" = "$2" ]; then held=0; fi
    t "$1.7" "Kage was not restarted" "$2" "${now}" "${held}"
}

under_way() { [ "$(asked "${SLOW}")" -ge 1 ]; }

# one <no> <a|b|c|e> <engine> <host>
one() {
    local no="$1" way="$2" engine="$3" host="$4" service="browser-$3" began failed unmet slow_pid=''
    local k="${way}-${engine}"
    fresh
    echo "==> case ${no}: (${way}) ${engine}"
    failed="${_failed}" unmet="${_unmet}"
    if ! prepare "${no}" "${engine}" "${host}" "${k}"; then
        STALE=1
        return
    fi
    began="$(docker inspect --format '{{.State.StartedAt}}' "$(_container kage)")"
    if [ "${way}" = b ]; then
        SLOW="/086/${k}/slow"
        page "{\"path\":\"${SLOW}\",\"times\":[{\"delay_ms\":25000,\"body\":\"$(html "${k}-slow")\"},{\"body\":\"$(html "${k}-slow")\"}]}"
        rm -f "${WORK}/answer"
        (
            fetch "http://page-${host}.test:8091${SLOW}" 2 "\"session_id\":\"${SESSION[${engine}]}\""
            echo "${STATUS}" > "${WORK}/status"
            echo "${BODY}" > "${WORK}/answer"
        ) &
        slow_pid=$!
        PIDS+=("${slow_pid}")
        until_true 60 "the slow page is under way" under_way
    fi
    watch "${engine}"
    case "${way}" in
    a | b)
        command_ok "${no}.6a" "up --detach --wait --force-recreate ${service}" \
            compose up --detach --wait --wait-timeout 300 --force-recreate "${service}"
        stopped "${no}" "${engine}" "${k}"
        ;;
    c)
        command_ok "${no}.6a" "compose stop ${service}" compose stop "${service}"
        docker logs "${OLD_ID[${engine}]}" 2>&1 | tail -n 400 | redact > "${OUT}/${k}-after-stop.log"
        stopped "${no}" "${engine}" "${k}"
        command_ok "${no}.6b" "compose rm ${service}" compose rm --force "${service}"
        command_ok "${no}.6c" "compose up --detach --wait ${service}" compose up --detach --wait --wait-timeout 300 "${service}"
        ;;
    e)
        command_ok "${no}.6a" "docker restart of the ${engine} sidecar's container" \
            timeout 300 docker restart "${OLD_ID[${engine}]}"
        stopped "${no}" "${engine}" "${k}"
        ;;
    esac
    if [ -n "${slow_pid}" ]; then
        # curl has a limit of its own (200 s).
        wait "${slow_pid}"
        local status outcome held=1
        status="$(cat "${WORK}/status" 2> /dev/null)"
        outcome="$(value '.outcome // empty' "$(cat "${WORK}/answer" 2> /dev/null)")"
        if [ "${status}" = 200 ] && [ -n "${outcome}" ]; then held=0; fi
        t "${no}.8" "the caller of the page under way gets an answer" "200 with an outcome" \
            "HTTP ${status} ${outcome} $(value '"\(.reason // "-") \([.attempts[]? | .reason // .outcome] | join(","))"' "$(cat "${WORK}/answer" 2> /dev/null)")" "${held}"
    fi
    after "${no}" "${engine}" "${host}" "${k}" "${failed}"
    same_kage "${no}" "${began}"
    if [ "${_failed}" -gt "${failed}" ] || [ "${_unmet}" -gt "${unmet}" ]; then STALE=1; fi
}

# (d): the whole stack down and up, a browser of each engine open.
whole_stack() {
    local no=9 engine failed ready_engines=()
    fresh
    echo "==> case ${no}: (d) down and up, both engines"
    if prepare "${no}c" chromium e d-chromium; then ready_engines+=(chromium); fi
    if prepare "${no}f" firefox f d-firefox; then ready_engines+=(firefox); fi
    if [ "${#ready_engines[@]}" -eq 0 ]; then return; fi
    failed="${_failed}"
    watch "${ready_engines[@]}"
    command_ok "${no}.6a" "compose down, volumes kept" compose down
    for engine in "${ready_engines[@]}"; do
        stopped "${no}${engine:0:1}" "${engine}" "d-${engine}"
    done
    command_ok "${no}.6b" "compose up --detach --wait" compose up --detach --wait --wait-timeout 300
    ready 180
    for engine in "${ready_engines[@]}"; do
        if [ "${engine}" = chromium ]; then
            after "${no}c" chromium e d-chromium "${failed}"
        else
            after "${no}f" firefox f d-firefox "${failed}"
        fi
    done
}

up || exit 3
note "Docker $(docker version --format '{{.Server.Version}}'), $(docker compose version --short)"
note "stop timeout of the sidecars' containers: chromium $(docker inspect --format '{{.Config.StopTimeout}}' "$(_container browser-chromium)"), firefox $(docker inspect --format '{{.Config.StopTimeout}}' "$(_container browser-firefox)") (<no value>: Docker's 10 s)"

one 1 a chromium a
one 2 a firefox a
one 3 b chromium b
one 4 b firefox b
one 5 c chromium c
one 6 c firefox c
one 7 e chromium d
one 8 e firefox d
# The last: its failures spoil nothing after it.
whole_stack

finish
