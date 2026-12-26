#!/usr/bin/env bash
# try: a Chromium sidecar alone: one persona opened ten times with lives of 1, 60 and 200 s (and over a docker stop), a second one closed by the idle limit: do the files in BrowserMetrics pile up
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

# The sidecar is one of the try's own, set up as deploy/compose.yaml does, on
# the world's network; its caller is a container beside it. Everything about
# the profile is looked at from outside, on the volume.
#
# PASS or FAIL is said of one thing: after a persona's last round the room
# (blocks) its BrowserMetrics takes is no more than that of two files. No
# document sets a limit. Everything else is told in plain lines; a line that
# says FAIL beside that one means that an ordinary step did not work.
up || exit 3

for host in page-a.test page-b.test; do
    page '{"host":"'"${host}"'","path":"*","headers":{"content-type":"text/html; charset=utf-8","cache-control":"no-store","set-cookie":"kept=1; Max-Age=86400; Path=/"},"body":"<!doctype html><html><head><meta charset=\"utf-8\"><title>A round</title></head><body><h1>A round</h1><p>A page with some words on it.</p></body></html>"}' || exit 3
    page '{"host":"'"${host}"'","path":"/favicon.ico","status":404,"headers":{"content-type":"text/plain"},"body":"none"}' || exit 3
done

cat > "${OUT}/client.mjs" << 'JS'
// node client.mjs visit URL | close CONTEXT | health
import http from 'node:http';

const [mode, argument] = process.argv.slice(2);
const { SEED, PERSONA, SIDECAR, SIDECAR_TOKEN, PROXY_SERVER, PROXY_USER, PROXY_PASS } = process.env;
const say = (line) => process.stdout.write(`${line}\n`);
const brief = (answer) =>
  JSON.stringify(answer, (key, value) => (typeof value === 'string' && value.length > 200 ? `${value.slice(0, 200)}...` : value)).slice(0, 1500);

function call(method, route, body) {
  return new Promise((resolve) => {
    const data = body === undefined ? undefined : JSON.stringify(body);
    const headers = { 'x-kage-sidecar-token': SIDECAR_TOKEN, connection: 'close' };
    if (data !== undefined) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(data);
    }
    const request = http.request({ host: SIDECAR, port: 8090, method, path: route, headers, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let parsed = text;
        try {
          parsed = JSON.parse(text);
        } catch {}
        resolve({ status: res.statusCode, body: parsed });
      });
      res.on('error', (error) => resolve({ status: 0, error: error.message }));
    });
    request.on('error', (error) => resolve({ status: 0, error: error.message }));
    request.setTimeout(150_000, () => request.destroy(new Error('no answer within 150 s')));
    request.end(data);
  });
}

// The same seed gives the same device, so every open of the persona is the same request.
async function opening() {
  const generated = await call('POST', '/v1/personas/generate', {
    seed: SEED,
    claimed_os: 'linux',
    languages: ['en-GB', 'en'],
    generator: null,
  });
  if (generated.status !== 200) throw new Error(`generate: ${brief(generated)}`);
  return {
    persona_id: PERSONA,
    fingerprint: generated.body.fingerprint,
    proxy: { server: PROXY_SERVER, username: PROXY_USER, password: PROXY_PASS },
    locale: 'en-GB',
    languages: ['en-GB', 'en'],
    timezone: 'Europe/London',
    geolocation: null,
    screen: generated.body.summary.screen,
    profile_dir: `personas/${PERSONA}`,
  };
}

try {
  if (mode === 'visit') {
    const opened = await call('POST', '/v1/contexts', await opening());
    if (opened.status !== 201 || opened.body.reused !== false) say(`open: ${brief(opened)}`);
    if (opened.status === 201) {
      say(`CTX ${opened.body.context_id}`);
      const answer = await call('POST', `/v1/contexts/${opened.body.context_id}/navigate`, {
        url: argument,
        wait: { until: 'load' },
        capture: { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
        timeout_ms: 60_000,
      });
      const body = answer.body ?? {};
      if (answer.status === 200 && body.error === null && body.status === 200 && body.title === 'A round') say('PAGE ok');
      else say(`navigate: ${brief(answer)}`);
    }
  } else if (mode === 'close') {
    const answer = await call('DELETE', `/v1/contexts/${argument}`);
    say(`CLOSED ${answer.status}`);
    if (answer.status !== 204) say(`close: ${brief(answer)}`);
  } else {
    const health = await call('GET', '/v1/health');
    say(health.status === 200 ? `USE ${health.body.contexts_in_use}` : `health: ${brief(health)}`);
  }
} catch (error) {
  say(`the client failed: ${String(error?.stack ?? error).slice(0, 1500)}`);
}
process.exit(0);
JS
chmod a+r "${OUT}/client.mjs"

SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN
FIRST=qa3-090-delete SECOND=qa3-090-idle

cleanup() {
    local name
    docker rm --force qa3-090-client > /dev/null 2>&1
    for name in "${FIRST}" "${SECOND}"; do
        docker rm --force "${name}" > /dev/null 2>&1
        docker volume rm --force "${name}-personas" "${name}-artifacts" > /dev/null 2>&1
    done
}
trap cleanup EXIT

scrub() { sed "s/${SIDECAR_TOKEN}/<token>/g; s/e2e-only-[abc]/<password>/g"; }
sidecar_log() { docker logs "${NAME}" 2>&1 | scrub; }
log_tail() { note "the sidecar's last log lines:"; sidecar_log | tail -n 25 | cut -c 1-400 | sed 's/^/     | /'; }
# hold <what> <got> <expected>: an ordinary step. A plain line when it is as expected.
hold() { if [ "$2" = "$3" ]; then note "as expected: $1 ($2)"; else fail "$1" "expected: $3"$'\n'"got: $2"; fi; }

# speak <arguments of client.mjs>: what it says.
speak() {
    timeout 200 docker run --rm --name qa3-090-client --network "qa-${WORLD}_default" --label qa3 \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true --no-healthcheck \
        --volume "$(realpath "${OUT}/client.mjs"):/try.mjs:ro" \
        --env SEED --env PERSONA --env SIDECAR --env SIDECAR_TOKEN --env PROXY_SERVER --env PROXY_USER --env PROXY_PASS \
        --entrypoint node kage-browser-chromium:dev /try.mjs "$@" 2>&1 | scrub
    docker rm --force qa3-090-client > /dev/null 2>&1
}
healthy_again() { docker exec "${NAME}" node dist/healthcheck.js; }
chromes() { docker top "${NAME}" -eo pid,comm 2> /dev/null | awk 'NR > 1 && $2 == "chrome"' | wc -l | tr -d ' '; }
no_browser() { [ "$(chromes)" = 0 ]; }

# start_sidecar <name> <idle limit in ms> <proxy letter>: with volumes of its own.
start_sidecar() {
    NAME="$1"
    SEED="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
    PERSONA="$(cat /proc/sys/kernel/random/uuid)"
    SIDECAR="${NAME}" PROXY_SERVER="http://proxy-$3:3128" PROXY_USER="provider-$3" PROXY_PASS="e2e-only-$3"
    export SEED PERSONA SIDECAR PROXY_SERVER PROXY_USER PROXY_PASS
    note "==> ${NAME}: persona ${PERSONA}, seed ${SEED}, SIDECAR_CONTEXT_IDLE_MS=$2"
    docker volume create "${NAME}-personas" > /dev/null
    docker volume create "${NAME}-artifacts" > /dev/null
    docker run --detach --label qa3 --name "${NAME}" --network "qa-${WORLD}_default" \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true \
        --security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 --pids-limit 1024 --no-healthcheck \
        --volume "${NAME}-personas:/var/lib/kage/personas" --volume "${NAME}-artifacts:/var/lib/kage/artifacts/sidecar" \
        --env ENGINE=chromium --env SIDECAR_TOKEN --env "SIDECAR_CONTEXT_IDLE_MS=$2" --env SIDECAR_MAX_CONTEXTS=3 \
        --env SIDECAR_GL=llvmpipe --env SIDECAR_AUDIO=pulse --env SIDECAR_STALL_MS=30000 \
        kage-browser-chromium:dev > /dev/null || { _bench "${NAME} did not start"; finish; }
    VOL="$(docker volume inspect --format '{{.Mountpoint}}' "${NAME}-personas")"
    until_true 90 "${NAME} answers its health check" healthy_again
    if [ "${HELD}" != true ]; then log_tail; finish; fi
    MAXONE=0 STARTS=0 TAKEN_AWAY=0 PREV='' T0="${SECONDS}" PATHS=0
    SEEN=()
}

declare -A SEEN=()
profile() { echo "${VOL}/personas/${PERSONA}"; }
metrics() { echo "$(profile)/user-data/BrowserMetrics"; }
listing() { sudo find "$(metrics)" -maxdepth 1 -type f -printf '%f %s %b %T@\n' 2> /dev/null | LC_ALL=C sort; }

# look <label> [quiet]: the files of BrowserMetrics, their sizes and their room.
# quiet: says something only when a file has come or gone. Leaves COUNT, ROOM.
look() {
    local now names gone came name size blocks changed one first apparent=0 told='' whole folder
    now="$(listing)"
    COUNT=0 ROOM=0
    while read -r name size blocks changed; do
        [ -n "${name}" ] || continue
        one=$((blocks * 512))
        COUNT=$((COUNT + 1)) ROOM=$((ROOM + one)) apparent=$((apparent + size))
        if [ "${one}" -gt "${MAXONE}" ]; then MAXONE="${one}"; fi
        if [ -z "${SEEN[${name}]:-}" ]; then SEEN[${name}]="${SECONDS}"; fi
        told+="${name}  ls: ${size} B  room: ${one} B"$'\n'
    done <<< "${now}"
    names="$(awk 'NF { print $1 }' <<< "${now}")"
    gone="$(LC_ALL=C comm -23 <(echo "${PREV}") <(echo "${names}") | grep . || true)"
    came="$(LC_ALL=C comm -13 <(echo "${PREV}") <(echo "${names}") | grep . || true)"
    PREV="${names}"
    for name in ${gone}; do
        TAKEN_AWAY=$((TAKEN_AWAY + 1))
        first="${SEEN[${name}]}"
        note "[$1] TAKEN AWAY: ${name}, $((SECONDS - first)) s after it was first seen"
    done
    if [ -n "${2:-}" ] && [ -z "${gone}${came}" ]; then return 0; fi
    whole="$(sudo du -sk "$(profile)" 2> /dev/null | cut -f 1)"
    folder="$(sudo du -sk "$(metrics)" 2> /dev/null | cut -f 1)"
    note "[$1] at $((SECONDS - T0)) s: BrowserMetrics: ${COUNT} files, as ls: ${apparent} B, room: ${ROOM} B (du of the folder: ${folder:-0} KiB); whole profile, du: ${whole:-0} KiB"
    printf '%s' "${told}" | sed 's/^/     | /'
}

# visit <path>: opens the persona and reads that page; leaves CTX and SAID. 1: it did not.
visit() {
    SAID="$(speak visit "${SITE}/$1")"
    CTX="$(sed --quiet 's/^CTX //p' <<< "${SAID}" | head -n 1)"
    if [ -n "${CTX}" ] && grep --quiet '^PAGE ok$' <<< "${SAID}"; then
        STARTS=$((STARTS + 1)) PATHS=$((PATHS + 1))
        return 0
    fi
    return 1
}
leave() {
    local said
    said="$(speak close "${CTX}")"
    if ! grep --quiet '^CLOSED 204$' <<< "${said}"; then
        fail "$1: DELETE of the context answers 204" "${said}"
    fi
    until_true 30 "$1: no chrome process is left" no_browser
}
# stay <seconds> <label>: the browser stays open; a look every 5 s.
stay() {
    local begun="${SECONDS}" end=$((SECONDS + $1)) left
    while [ "${SECONDS}" -lt "${end}" ]; do
        left=$((end - SECONDS))
        sleep "$((left < 5 ? left : 5))"
        look "$2, open for $((SECONDS - begun)) s" quiet
    done
}
# turn <label> <path> <life in s>: open, navigate, stay open, DELETE.
turn() {
    local opened
    if ! visit "$2"; then
        fail "$1: the open and the page are answered" "${SAID}"
        log_tail
        [ -z "${CTX}" ] || speak close "${CTX}" > /dev/null
        return 1
    fi
    opened="${SECONDS}"
    look "$1, open, page read"
    stay "$3" "$1"
    look "$1, before the DELETE"
    leave "$1"
    note "$1: the browser was open for $((SECONDS - opened)) s after its page"
    look "$1, closed"
}

# verdict <who>: the one thing that is judged.
verdict() {
    if [ "${STARTS}" -lt 3 ]; then
        not_met "$1: only ${STARTS} opens worked, too few to say whether files pile up"
    elif [ "${MAXONE}" -eq 0 ]; then
        not_met "$1: no file was ever seen in BrowserMetrics after ${STARTS} opens (looked in $(metrics | sed "s|^${VOL}/||"))"
    elif [ "${ROOM}" -le $((2 * MAXONE)) ]; then
        pass "$1: after ${STARTS} starts of Chrome BrowserMetrics takes ${ROOM} B in ${COUNT} files, no more than two files (2 x ${MAXONE} B)"
    else
        fail "$1: after ${STARTS} starts of Chrome BrowserMetrics takes no more room than two files (2 x ${MAXONE} B)" \
            "expected: at most $((2 * MAXONE)) B"$'\n'"got: ${ROOM} B in ${COUNT} files"$'\n'"$(listing)"
    fi
    note "$1: ${#SEEN[@]} files were seen in BrowserMetrics in all, ${TAKEN_AWAY} were taken away"
    note "$1: other *.pma files of the profile (path, size as ls, blocks of 512 B):"
    sudo find "$(profile)" -type f -name '*.pma' -not -path '*/BrowserMetrics/*' -printf '%P %s %b\n' 2> /dev/null | sed 's/^/     | /'
    note "$1: the largest folders of the profile (du, KiB):"
    sudo du --kilobytes --max-depth=3 "$(profile)" 2> /dev/null | sort --numeric-sort --reverse | head -n 10 | sed "s|${VOL}/||; s/^/     | /"
}

# site_side <who> <host> <letter of the paths>: what the fake site was asked.
site_side() {
    local seen
    seen="$(pages_seen | jq --compact-output --arg host "$2" --arg paths "^/$3[0-9]+\$" '[.[] | select(.host == $host and (.url | test($paths)))]')"
    hold "$1: pages the site was asked for, and different ones among them" \
        "$(jq -r '"\(length) \([.[].url] | unique | length)"' <<< "${seen}")" "${PATHS} ${PATHS}"
    hold "$1: asks by something else than Chrome" \
        "$(jq '[.[] | select((.headers["user-agent"] // "") | contains("Chrome/") | not)] | length' <<< "${seen}")" 0
    hold "$1: later rounds that came without the cookie of the first (the profile is kept)" \
        "$(jq --arg first "/${3}1" '[.[] | select(.url != $first and ((.headers.cookie // "") | contains("kept=1") | not))] | length' <<< "${seen}")" 0
}

# --- the first persona: closed by DELETE ----------------------------------

SITE=http://page-a.test:8091
start_sidecar "${FIRST}" 360000 a
if ! visit r1; then
    not_met "the ordinary case on this bench: the first open and page: ${SAID}"
    log_tail
    finish
fi
note "the ordinary case works: the first open and its page"
look "round 1 (1 s), open, page read"
sleep 1
look "round 1 (1 s), before the DELETE"
leave "round 1"
look "round 1 (1 s), closed"
turn "round 2 (1 s)" r2 1
turn "round 3 (1 s)" r3 1
turn "round 4 (60 s)" r4 60
turn "round 5 (60 s)" r5 60
turn "round 6 (60 s)" r6 60
turn "round 7 (200 s)" r7 200
turn "round 8 (200 s)" r8 200

# --- docker stop with the browser open, a new start on the same volumes ----

if visit r9; then
    look "round 9, open, about to stop the sidecar"
    in_use="$(speak health)" running="$(chromes)"
    if [ "${in_use}" = "USE 1" ] && [ "${running}" -gt 0 ]; then
        note "the browser is open at the stop: health says ${in_use}, ${running} chrome processes"
        begun="${SECONDS}"
        docker stop "${NAME}" > /dev/null
        note "docker stop took $((SECONDS - begun)) s, the sidecar's exit code: $(docker inspect --format '{{.State.ExitCode}}' "${NAME}")"
        hold "the sidecar is stopped" "$(docker inspect --format '{{.State.Running}}' "${NAME}")" false
        look "stopped"
        note "left in user-data: $(sudo find "$(profile)/user-data" -maxdepth 1 -name 'Singleton*' -printf '%f ' 2> /dev/null)(Singleton files)"
        # The same container, as `docker compose` starts a stopped one again.
        docker start "${NAME}" > /dev/null
        until_true 90 "the sidecar answers its health check again" healthy_again
        if [ "${HELD}" = true ]; then
            look "started again, before any open"
            turn "round 10, after the new start (60 s)" r10 60
        else
            log_tail
        fi
    else
        not_met "the sidecar was to be stopped with the browser open: ${in_use}, ${running} chrome processes"
        leave "round 9"
    fi
else
    fail "round 9: the open and the page are answered" "${SAID}"
    log_tail
fi
verdict "persona closed by DELETE"
site_side "persona closed by DELETE" page-a.test r
note "warnings and errors in the first sidecar's log: $(sidecar_log | grep --count --extended-regexp '"level":("(warn|error|fatal)"|[456]0)')"
sidecar_log | grep --extended-regexp '"level":("(warn|error|fatal)"|[456]0)' | cut -c 1-400 | tail -n 10 | sed 's/^/     | /'
docker stop "${FIRST}" > /dev/null 2>&1

# --- the second persona: closed by the sidecar's idle limit ----------------

SITE=http://page-b.test:8091
start_sidecar "${SECOND}" 20000 b
idle_closes() { sidecar_log | grep --count 'closing an idle context'; }
closed_more_than() { [ "$(idle_closes)" -gt "$1" ] && no_browser && [ "$(speak health)" = "USE 0" ]; }
for round in 1 2 3; do
    closes="$(idle_closes)"
    if ! visit "i${round}"; then
        if [ "${round}" = 1 ]; then not_met "the second sidecar's first open and page: ${SAID}"; else fail "idle round ${round}: the open and the page are answered" "${SAID}"; fi
        log_tail
        break
    fi
    opened="${SECONDS}"
    look "idle round ${round}, open, page read"
    until_true 90 "idle round ${round}: the sidecar closed the context by itself" closed_more_than "${closes}"
    if [ "${HELD}" != true ]; then
        log_tail
        break
    fi
    note "idle round ${round}: closed $((SECONDS - opened)) s after its page"
    look "idle round ${round}, closed by the idle limit"
done
if [ "${STARTS}" -gt 0 ]; then
    verdict "persona closed by the idle limit"
    site_side "persona closed by the idle limit" page-b.test i
fi
finish
