#!/usr/bin/env bash
# try: a browser or a sidecar dies hard with a persona's browser open, both engines: the same persona, with its cookie, reads again (F515)
# limit: 45m
#
# Cases, each for chromium and then for firefox:
#   a  kill -9 of the browser's main process; the next page in the same container
#   b  the same, then the container is replaced before the next page
#   c  docker kill (SIGKILL) of the sidecar, back by docker start
#   d  docker kill, and the container is replaced
#   e  a lock of a former container lies in the profile while ANOTHER browser
#      really runs on it: that one is not disturbed
#
# How a case is told apart from Docker's own 10 s limit (the sidecars have no
# stop_grace_period, so a `docker stop` of one is a kill after 10 s):
#   a, c, e  no container is stopped with `docker stop` or by compose at all;
#   b        the browser is already dead by SIGKILL, and its lock files are
#            read, BEFORE the container is stopped. The stop's duration and
#            exit code are printed (137 after 10 s or more = Docker's kill);
#   d        the container is dead by `docker kill` (exit 137 at once) before
#            anything else; compose only removes what is dead.
#
# The cookie: the site sets it, Kage closes the browser in good order by
# itself (scheduler.context_idle), a new browser is opened and sends it (check
# .0), and THAT browser is the one that dies. So what is asked for after the
# damage was on the profile's disk in good order; it is judged in every case.
#
# Differences from a shipped stack: scheduler.context_idle 20s (5m), so that
# the good close comes within a try; sessions.idle_ttl 2h, so that no session
# ends by itself; pace `fast`, no warm-up (the bench). The session pins the
# persona, and the key is an admin's so that the answer names its real id.
# In e the other browser is started by this try inside the sidecar's container
# (the image's own browser, driver and Xvfb), and the lock of the former
# container is written over the profile's lock by hand.
#
# A case that fails is put right (lock files removed, sidecar made anew; if
# that is not enough, a new world) before the next one.
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
OTHER_IN=''
cleanup() {
    if [ -n "${OTHER_IN}" ]; then docker exec "${OTHER_IN}" touch /tmp/o87/stop > /dev/null 2>&1; fi
    rm -rf "${WORK}"
}
trap cleanup EXIT

declare -A PERSONA FOLDER
VOLUME='' HAVE_COOKIE=no WORLDS=1

# t <no> <what> <must> <got> <yes|no>
t() {
    local line="$1 $2 | must: $3 | got: $(tr '\n' ' ' <<< "$4" | head -c 1400)"
    if [ "$5" = yes ]; then pass "${line}"; else fail "${line}"; fi
}
# No address and no credential gets into what is printed or kept.
scrub() {
    sed -E 's#(--proxy-server=)[^" ]+#\1[proxy]#g; s#//[^/@" ]+@#//[cred]@#g; s#([0-9]{1,3}\.){3}[0-9]{1,3}(:[0-9]+)?#[address]#g; s#proxy-[a-c](:[0-9]+)?#[proxy]#g; s#e2e-only-[a-z]+#[cut]#g'
}

# --- the sidecar, its browser, the profile ---------------------------------

cid() { _container "browser-$1"; }
in_profile() { echo "/var/lib/kage/personas/${FOLDER[$1]}/user-data"; }
on_host() { echo "${VOLUME}/${FOLDER[$1]}/user-data"; }
# mains <engine>: host pids of the browser main processes on the persona's profile
mains() {
    docker top "$(cid "$1")" -eo pid,args 2> /dev/null | awk -v engine="$1" -v dir="$(in_profile "$1")" '
        NR > 1 {
            line = $0 " "
            if (engine == "chromium") { if (index(line, "--user-data-dir=" dir " ") && !index(line, " --type=")) print $1 }
            else if (index(line, " -profile " dir " ") && !index(line, " -contentproc")) print $1
        }'
}
# opens <engine> <pid>: that process has a file of the profile open (no lock file)
opens() {
    sudo ls -l "/proc/$2/fd" 2> /dev/null | grep -F -- "-> $(in_profile "$1")/" | grep -vE '/(\.parentlock|lock)$' > /dev/null
}
# wait_closed <engine> <seconds>: until no browser runs on the profile
wait_closed() {
    local end=$((SECONDS + $2))
    while [ -n "$(mains "$1")" ]; do
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 1
    done
}
# locks <engine>: which lock files the profile holds
locks() {
    local dir file target host out=''
    dir="$(on_host "$1")"
    host="$(docker inspect --format '{{.Config.Hostname}}' "$(cid "$1")" 2> /dev/null)"
    for file in SingletonLock lock .parentlock; do
        if sudo test -L "${dir}/${file}" || sudo test -e "${dir}/${file}"; then
            out="${out} ${file}"
            if [ "${file}" = SingletonLock ]; then
                target="$(sudo readlink "${dir}/${file}")"
                if [ "${target%-*}" = "${host}" ]; then out="${out}(names this container)"; else out="${out}(names another host)"; fi
            fi
        fi
    done
    echo "${out:- none}"
}
# side_line <since> <engine>: what the sidecar says of the error
side_line() {
    local log
    log="$(docker logs --since "$1" "$(cid "$2")" 2>&1 | scrub)"
    grep -oE '(The profile appears to be in use|Firefox is already running|already running, but is not responding|[Pp]rocess did exit)[^"\\]{0,200}' <<< "${log}" | head -n 2
    grep -E '"level":(40|50|60|"warn"|"error"|"fatal")' <<< "${log}" | tail -n 2 | cut -c 1-500
}
wait_healthy() {
    local end=$((SECONDS + 120))
    until healthy "$1" 2> /dev/null; do
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 1
    done
}
keep() { docker logs "$(cid "$1")" 2>&1 | scrub > "${OUT}/$2.log"; }
# replace <engine> <no>: the container is made anew, as `up` after a change does
replace() {
    local before after
    before="$(docker inspect --format '{{.Config.Hostname}}' "$(cid "$1")")"
    if ! dc up --detach --no-deps --force-recreate --wait --wait-timeout 300 "browser-$1" >> "${OUT}/replace.log" 2>&1; then
        fail "$2 the replaced browser-$1 becomes healthy | must: healthy within 300 s | got: it did not"
        return 1
    fi
    after="$(docker inspect --format '{{.Config.Hostname}}' "$(cid "$1")")"
    note "$2: browser-$1 replaced, host name changed: $([ "${before}" != "${after}" ] && echo yes || echo no)"
}
dead() { [ "$(docker inspect --format '{{.State.Status}}' "$1")" = exited ]; }

# --- the world, the session, the pages -------------------------------------

start_world() {
    local engine
    up KAGE__SCHEDULER__CONTEXT_IDLE=20s KAGE__SESSIONS__IDLE_TTL=2h || return 1
    client_key "fetch,sessions,admin" || return 1
    VOLUME="$(docker volume inspect "qa-${WORLD}_personas" --format '{{.Mountpoint}}')" || return 1
    for engine in chromium firefox; do
        call POST /v1/sessions "{\"id\":\"s087-${engine}\",\"persona\":{\"engines\":[\"${engine}\"]}}"
        PERSONA[${engine}]="$(value '.persona.id // empty')"
        [ -n "${PERSONA[${engine}]}" ] || { note "no ${engine} session: HTTP ${STATUS} ${BODY}"; return 1; }
        FOLDER[${engine}]="$(sql "SELECT profile_dir FROM personas WHERE id = '${PERSONA[${engine}]}'")"
        [ -n "${FOLDER[${engine}]}" ] || { note "no profile folder for the ${engine} persona"; return 1; }
    done
}
new_world() {
    note "a new world, so that this case does not inherit the last one's state"
    keep_logs
    dc down --volumes --remove-orphans > /dev/null 2>&1
    WORLDS=$((WORLDS + 1))
    WORLD="w${WORLDS}"
    start_world
}
route() { # <path> [more response headers, as JSON members]
    page "{\"path\":\"$1\",\"headers\":{\"content-type\":\"text/html; charset=utf-8\",\"cache-control\":\"no-store\"${2:+,$2}},\"body\":\"<html><head><title>Page of $1</title></head><body><h1>A page</h1><p>Some words to read on the page at $1, and a few more of them.</p></body></html>\"}"
}
# read_as <engine> <host letter> <path>: a level 2 fetch in the persona's session
read_as() { fetch "http://page-$2.test:8091$3" 2 "\"session_id\":\"s087-$1\""; }
is_ok() { [ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ]; }
got() { echo "HTTP ${STATUS} $(value '"outcome=\(.outcome // .code // "-") reason=\(.reason // "-") persona=\(.persona.id // "-") attempts=\([.attempts[]? | .reason // .outcome] | join(","))"')"; }
# sent <path> <cookie>: the site's word for what the last request of the path brought
sent() {
    pages_seen | jq --exit-status --arg path "$1" --arg cookie "$2=kept" \
        '[.[] | select(.url == $path)] | (last.headers.cookie // "") | contains($cookie)' > /dev/null 2>&1
}

# setup <no> <engine> <case> <host>: leaves the persona's browser open, holding
# a cookie that a browser closed in good order had written to the profile.
setup() {
    local engine="$2" key="$2-$3" cookie="m087_$2_$3"
    HAVE_COOKIE=no
    route "/087/${key}/set" "\"set-cookie\":\"${cookie}=kept; Max-Age=86400; Path=/\""
    route "/087/${key}/before"
    route "/087/${key}/after"
    read_as "${engine}" "$4" "/087/${key}/set"
    is_ok || { note "$1 setup, the page that sets the cookie: $(got)"; return 1; }
    wait_closed "${engine}" 90 || { note "$1 setup: Kage did not close the idle browser within 90 s"; return 1; }
    sleep 2
    read_as "${engine}" "$4" "/087/${key}/before"
    is_ok || { note "$1 setup, the page before the damage: $(got); sidecar: $(side_line 2m "${engine}")"; return 1; }
    if sent "/087/${key}/before" "${cookie}"; then HAVE_COOKIE=yes; fi
    [ -n "$(mains "${engine}")" ] || {
        note "$1 setup: no browser process was found on the profile: $(docker top "$(cid "${engine}")" -eo pid,args 2>&1 | scrub | cut -c 1-200 | head -n 20)"
        return 1
    }
}
# repair <engine>: whatever a failed case left is taken away. Not judged.
repair() {
    local pid dir
    note "putting the $1 persona's profile right for the next case"
    for pid in $(mains "$1"); do sudo kill -9 "${pid}" 2> /dev/null; done
    dir="$(on_host "$1")"
    sudo rm -f "${dir}/SingletonLock" "${dir}/SingletonSocket" "${dir}/SingletonCookie" "${dir}/lock" "${dir}/.parentlock"
    keep "$1" "before-repair-$1-$(date +%s)"
    dc up --detach --no-deps --force-recreate --wait --wait-timeout 300 "browser-$1" >> "${OUT}/replace.log" 2>&1
}
prepare() { # <no> <engine> <case> <host>
    setup "$@" && return 0
    repair "$2"
    setup "$@" && return 0
    new_world && setup "$@"
}

# verdict <no> <engine> <case> <host> <since>: the first fetch after
verdict() {
    local no="$1" engine="$2" key="$2-$3" cookie="m087_$2_$3" ok=no detail answered held live same
    read_as "${engine}" "$4" "/087/${key}/after"
    is_ok && ok=yes
    answered="$(value '.persona.id // empty')"
    detail="$(got) after ${TOOK} s; lock files now: $(locks "${engine}")"
    if [ "${ok}" = no ]; then detail="${detail}; sidecar: $(side_line "$5" "${engine}")"; fi
    t "${no}.1" "the first fetch after is ok" "200 outcome ok" "${detail}" "${ok}"

    call GET "/v1/sessions/s087-${engine}"
    held="$(value '.persona.id // empty')"
    live="$(sql "SELECT count(*) FROM personas WHERE id = '${PERSONA[${engine}]}' AND retired_at IS NULL")"
    same=no
    if [ "${held}" = "${PERSONA[${engine}]}" ] && [ "${live}" = 1 ] &&
        { [ "${answered}" = "${PERSONA[${engine}]}" ] || { [ "${ok}" = no ] && [ -z "${answered}" ]; }; }; then
        same=yes
    fi
    t "${no}.2" "the same persona, not lost" "session and answer: ${PERSONA[${engine}]}, not retired" \
        "session: HTTP ${STATUS} ${held:-none}, answer: ${answered:-none}, live rows: ${live}$([ "${same}" = no ] && echo ', persona lost')" "${same}"

    if [ "${ok}" = no ]; then
        skip "${no}.3 the cookie: the first fetch after was not ok"
        sleep 30
        read_as "${engine}" "$4" "/087/${key}/after"
        note "${no}: 30 s later: $(got)"
        is_ok && ok=later
        if [ "${ok}" = no ]; then repair "${engine}"; fi
    elif [ "${HAVE_COOKIE}" != yes ]; then
        skip "${no}.3 the cookie: it was not sent before the damage (see .0)"
    else
        t "${no}.3" "the cookie from before is sent again" "${cookie} in the request" \
            "$(sent "/087/${key}/after" "${cookie}" && echo sent || echo not sent)" \
            "$(sent "/087/${key}/after" "${cookie}" && echo yes || echo no)"
    fi
}

# --- the damage ------------------------------------------------------------

kill_browser() { # <no> <engine>
    local pid
    for pid in $(mains "$2"); do sudo kill -9 "${pid}"; done
    if ! wait_closed "$2" 15; then note "$1: a browser still runs on the profile 15 s after kill -9"; return 1; fi
    sleep 2
    note "$1: the browser is dead by kill -9; lock files left: $(locks "$2")"
}
damage_a() { kill_browser "$1" "$2"; }
damage_b() {
    local from took code
    kill_browser "$1" "$2" || return 1
    from="$(date +%s%3N)"
    docker stop "$(cid "$2")" > /dev/null
    took=$(($(date +%s%3N) - from))
    code="$(docker inspect --format '{{.State.ExitCode}}' "$(cid "$2")")"
    note "$1: docker stop took ${took} ms, exit code ${code}$([ "${took}" -ge 10000 ] && [ "${code}" = 137 ] && echo " (Docker's 10 s limit, not the browser's death)")"
    keep "$2" "$1-stopped"
    replace "$2" "$1"
}
sidecar_killed() { # <no> <engine>
    docker kill "$(cid "$2")" > /dev/null || return 1
    until_true 20 "$1: the sidecar is dead" dead "$(cid "$2")"
    note "$1: exit code $(docker inspect --format '{{.State.ExitCode}}' "$(cid "$2")"); lock files left: $(locks "$2")"
    keep "$2" "$1-stopped"
}
damage_c() {
    sidecar_killed "$1" "$2" || return 1
    docker start "$(cid "$2")" > /dev/null
    if ! wait_healthy "browser-$2"; then
        fail "$1 the sidecar comes back after docker start | must: healthy within 120 s | got: it did not"
        return 1
    fi
}
damage_d() {
    sidecar_killed "$1" "$2" || return 1
    replace "$2" "$1"
}

run_case() { # <engine> <case> <host>
    local engine="$1" case="$2" no="$1-$2" since
    echo "==> ${no}"
    if ! prepare "${no}" "${engine}" "${case}" "$3"; then
        skip "${no} could not be tried: no open browser with a cookie, also after a new world"
        return
    fi
    t "${no}.0" "a cookie survives a close in good order, before the damage" "sent by the browser opened next" "sent: ${HAVE_COOKIE}" "${HAVE_COOKIE}"
    since="$(date +%s)"
    if ! "damage_${case}" "${no}" "${engine}"; then
        skip "${no} the damage could not be done"
        repair "${engine}"
        return
    fi
    verdict "${no}" "${engine}" "${case}" "$3" "${since}"
}

# --- e: another browser runs on the profile --------------------------------

# A browser of the image, started by the try on a persona's profile. It opens
# a page when asked (a file), and closes in good order when told.
cat > "${WORK}/o87.cjs" << 'JS'
const { createRequire } = require('node:module');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const [engine, profile] = process.argv.slice(2);
const dir = '/tmp/o87';
const load = createRequire(`/app/sidecar/packages/engine-${engine}/package.json`);
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const read = (name) => { try { return fs.readFileSync(`${dir}/${name}`, 'utf8').trim(); } catch { return ''; } };
(async () => {
  fs.mkdirSync(`${dir}/home`, { recursive: true });
  const x = spawn('Xvfb', [':87', '-screen', '0', '1280x800x24', '-nolisten', 'tcp'], { stdio: 'ignore' });
  await sleep(2000);
  const env = { PATH: process.env.PATH, HOME: `${dir}/home`, XDG_CONFIG_HOME: `${dir}/home/.config`,
    XDG_CACHE_HOME: `${dir}/home/.cache`, DISPLAY: ':87' };
  const options = { headless: false, env, viewport: null, timeout: 60000 };
  const browser = engine === 'chromium'
    ? await load('patchright').chromium.launchPersistentContext(profile, { ...options, executablePath: '/opt/google/chrome/chrome' })
    : await load('playwright-core').firefox.launchPersistentContext(profile, { ...options, executablePath: '/opt/camoufox/camoufox-bin' });
  const page = browser.pages()[0] ?? (await browser.newPage());
  fs.writeFileSync(`${dir}/ready`, 'yes');
  let last = '';
  while (!fs.existsSync(`${dir}/stop`)) {
    const ask = read('ask');
    if (ask !== '' && ask !== last) {
      last = ask;
      let answer;
      try {
        await page.goto(`data:text/html,<title>page-${ask}</title>`, { timeout: 15000 });
        answer = await page.title();
      } catch (error) {
        answer = `error ${String(error.message).slice(0, 200)}`;
      }
      fs.writeFileSync(`${dir}/answer`, `${ask} ${answer}`);
    }
    await sleep(200);
  }
  await browser.close();
  x.kill();
  fs.writeFileSync(`${dir}/stopped`, 'yes');
  process.exit(0);
})().catch((error) => {
  fs.writeFileSync(`${dir}/failed`, String(error.message ?? error).slice(0, 800));
  process.exit(1);
});
JS

has() { docker exec "$1" test -e "/tmp/o87/$2"; }
# ask <container> <n>: a page of the other browser; prints its answer
ask() {
    local answer
    docker exec "$1" sh -c "echo $2 > /tmp/o87/ask.new && mv /tmp/o87/ask.new /tmp/o87/ask" > /dev/null 2>&1
    for _ in $(seq 1 40); do
        answer="$(docker exec "$1" cat /tmp/o87/answer 2> /dev/null)"
        case "${answer}" in "$2 "*) echo "${answer}"; return ;; esac
        sleep 0.5
    done
    echo "no answer within 20 s"
}

run_e() { # <engine> <host>
    local engine="$1" no="$1-e" box other answer since dir pid end second=no job seen=''
    local -A first_seen=()
    echo "==> ${no}"
    if ! prepare "${no}" "${engine}" e "$2"; then
        skip "${no} could not be tried: no open browser with a cookie, also after a new world"
        return
    fi
    t "${no}.0" "a cookie survives a close in good order, before the damage" "sent by the browser opened next" "sent: ${HAVE_COOKIE}" "${HAVE_COOKIE}"
    if ! wait_closed "${engine}" 90; then skip "${no} Kage did not close its idle browser within 90 s"; return; fi
    box="$(cid "${engine}")"
    docker exec -i "${box}" sh -c 'rm -rf /tmp/o87 && mkdir -p /tmp/o87 && cat > /tmp/o87.cjs' < "${WORK}/o87.cjs"
    docker exec --detach "${box}" node /tmp/o87.cjs "${engine}" "$(in_profile "${engine}")"
    OTHER_IN="${box}"
    end=$((SECONDS + 90))
    until has "${box}" ready || has "${box}" failed || [ "${SECONDS}" -ge "${end}" ]; do sleep 1; done
    other="$(mains "${engine}")"
    if ! has "${box}" ready || [ "$(wc -w <<< "${other}")" != 1 ]; then
        skip "${no} the other browser could not be started on the profile: $(docker exec "${box}" cat /tmp/o87/failed 2> /dev/null | scrub | tr '\n' ' ' | head -c 500)"
        docker exec "${box}" touch /tmp/o87/stop
        repair "${engine}"
        OTHER_IN=''
        return
    fi
    note "${no}: the other browser has files of the profile open: $(opens "${engine}" "${other}" && echo yes || echo no)"
    answer="$(ask "${box}" 1)"
    t "${no}.1" "the other browser answers before" "1 page-1" "${answer}" "$([ "${answer}" = '1 page-1' ] && echo yes || echo no)"

    note "${no}: lock files of the running browser: $(locks "${engine}")"
    dir="$(on_host "${engine}")"
    if [ "${engine}" = chromium ]; then
        sudo rm -f "${dir}/SingletonLock"
        sudo ln -s 9a9a9a9a9a9a-999 "${dir}/SingletonLock"
        sudo chown --no-dereference 65532:65532 "${dir}/SingletonLock"
    else
        sudo rm -f "${dir}/lock"
        sudo ln -s '10.255.255.254:+999' "${dir}/lock"
        sudo chown --no-dereference 65532:65532 "${dir}/lock"
    fi
    note "${no}: the lock of a former container is written; lock files: $(locks "${engine}")"

    since="$(date +%s)"
    (
        read_as "${engine}" "$2" "/087/${engine}-e/before"
        got > "${WORK}/during"
    ) &
    job=$!
    answer="$(ask "${box}" 2)"
    t "${no}.2" "the other browser answers while Kage asks for a page of the persona" "2 page-2" "${answer}" \
        "$([ "${answer}" = '2 page-2' ] && echo yes || echo no)"
    # A second browser that is refused ends at once; one that stays 5 s runs beside the first.
    end=0
    while :; do
        for pid in $(mains "${engine}"); do
            if [ "${pid}" != "${other}" ]; then
                seen="${pid}"
                : "${first_seen[${pid}]:=${SECONDS}}"
                # Firefox may wait at its "already running" window: a
                # process runs on the profile only with its files open.
                if [ $((SECONDS - first_seen[${pid}])) -ge 5 ] && opens "${engine}" "${pid}"; then second=yes; fi
            fi
        done
        if [ "${end}" = 0 ] && ! kill -0 "${job}" 2> /dev/null; then end=$((SECONDS + 10)); fi
        if [ "${end}" != 0 ] && [ "${SECONDS}" -ge "${end}" ]; then break; fi
        sleep 1
    done
    wait "${job}"
    note "${no}: Kage's answer meanwhile (not judged): $(cat "${WORK}/during")"
    note "${no}: another browser process was seen beside it: $([ -n "${seen}" ] && echo yes || echo no)"
    note "${no}: sidecar meanwhile: $(side_line "${since}" "${engine}" | tr '\n' ' ' | head -c 900)"
    t "${no}.3" "no second browser runs on the profile beside the first" "none that lasts 5 s with the profile open" "a second one ran on it: ${second}" \
        "$([ "${second}" = no ] && echo yes || echo no)"
    answer="$(ask "${box}" 3)"
    t "${no}.4" "the other browser is still the same process and answers after" "3 page-3, same process" \
        "${answer}; same process alive: $(mains "${engine}" | grep -qx "${other}" && echo yes || echo no)" \
        "$([ "${answer}" = '3 page-3' ] && mains "${engine}" | grep -qx "${other}" && echo yes || echo no)"

    docker exec "${box}" touch /tmp/o87/stop
    end=$((SECONDS + 60))
    until has "${box}" stopped || [ "${SECONDS}" -ge "${end}" ]; do sleep 1; done
    OTHER_IN=''
    if ! has "${box}" stopped; then
        note "${no}: the other browser did not close within 60 s: killed"
        sudo kill -9 "${other}" 2> /dev/null
    fi
    sleep 2
    note "${no}: the other browser is closed; lock files: $(locks "${engine}")"
    verdict "${no}.after" "${engine}" e "$2" "$(date +%s)"
}

start_world || exit 3
note "personas: chromium ${PERSONA[chromium]}, firefox ${PERSONA[firefox]}"

for engine in chromium firefox; do
    run_case "${engine}" a a
    run_case "${engine}" b b
    run_case "${engine}" c c
    run_case "${engine}" d d
done
run_e chromium e
run_e firefox e

finish
