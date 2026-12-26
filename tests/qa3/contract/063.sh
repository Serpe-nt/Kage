#!/usr/bin/env bash
# try: each sidecar alone, one persona, twenty times open, navigate with picture and PDF, close: what grows from round 2 to round 20
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# The sidecar is one of the try's own, set up as deploy/compose.yaml does, on
# the world's network; its caller is a container beside it, so that nothing of
# the caller is counted. Everything is counted from outside: processes and
# their open files, /tmp, /dev/shm, the profile volume and the artifact volume.
up || exit 3

for host in page-a.test page-b.test; do
    page '{"host":"'"${host}"'","path":"*","headers":{"content-type":"text/html; charset=utf-8","cache-control":"no-store","set-cookie":"kept=1; Max-Age=86400; Path=/"},"body":"<!doctype html><html><head><meta charset=\"utf-8\"><title>A round</title></head><body><h1>A round</h1><p>A page with some words on it.</p></body></html>"}' || exit 3
    page '{"host":"'"${host}"'","path":"/favicon.ico","status":404,"headers":{"content-type":"text/plain"},"body":"none"}' || exit 3
done

cat > "${OUT}/client.mjs" << 'JS'
// node client.mjs rounds FROM TO | hold N | release
import http from 'node:http';

const [mode, a, b] = process.argv.slice(2);
const { ENGINE, SEED, PERSONA, SIDECAR, SIDECAR_TOKEN, PROXY_SERVER, PROXY_USER, PROXY_PASS, SITE } = process.env;
const say = (line) => process.stdout.write(`${line}\n`);
const brief = (answer) =>
  JSON.stringify(answer, (key, value) => (typeof value === 'string' && value.length > 160 ? `${value.slice(0, 160)}...` : value)).slice(0, 1500);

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

async function opening() {
  const generated = await call('POST', '/v1/personas/generate', {
    seed: SEED,
    claimed_os: ENGINE === 'chromium' ? 'linux' : 'windows',
    languages: ['en-GB', 'en'],
    generator: ENGINE === 'chromium' ? null : 'camoufox-js',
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

const wrong = { open: 0, page: 0, captures: 0, close: 0, health: 0 };

async function open(request, round, reused) {
  const answer = await call('POST', '/v1/contexts', request);
  if (answer.status !== 201 || answer.body.reused !== reused) {
    wrong.open += 1;
    say(`     round ${round}: open: ${brief(answer)}`);
  }
  return answer.status === 201 ? answer.body.context_id : null;
}

async function navigate(context, round) {
  const url = `${SITE}/r${round}`;
  const answer = await call('POST', `/v1/contexts/${context}/navigate`, {
    url,
    wait: { until: 'load' },
    capture: { dom: true, raw: false, xhr: null, console: false, screenshot: { full_page: false, format: 'png' }, pdf: {} },
    timeout_ms: 60_000,
  });
  const body = answer.body ?? {};
  if (answer.status !== 200 || body.error !== null || body.status !== 200 || body.title !== 'A round' || body.final_url !== url) {
    wrong.page += 1;
    say(`     round ${round}: navigate: ${brief(answer)}`);
  }
  for (const [kind, file] of [['png', body.screenshot], ['pdf', body.pdf]]) {
    if (file) say(`ART ${round} ${kind} ${file.path} ${file.bytes} ${file.sha256}`);
    else {
      wrong.captures += 1;
      say(`     round ${round}: no ${kind}: ${JSON.stringify(body.capture_notes ?? body.code)} ${JSON.stringify(body.missing ?? null)}`);
    }
  }
}

async function close(context, round) {
  const answer = await call('DELETE', `/v1/contexts/${context}`);
  if (answer.status !== 204) {
    wrong.close += 1;
    say(`     round ${round}: close: ${brief(answer)}`);
  }
  const health = await call('GET', '/v1/health');
  if (health.status !== 200 || health.body.contexts_in_use !== 0) {
    wrong.health += 1;
    say(`     round ${round}: health after the close: ${brief(health)}`);
  }
}

try {
  const request = await opening();
  if (mode === 'rounds') {
    for (let round = Number(a); round <= Number(b); round += 1) {
      const began = Date.now();
      const context = await open(request, round, false);
      if (context !== null) {
        await navigate(context, round);
        await close(context, round);
      }
      say(`     round ${round} took ${((Date.now() - began) / 1000).toFixed(1)} s`);
      if (Object.values(wrong).reduce((sum, n) => sum + n, 0) > 8) break;
      say(`ROUND ${round}`);
    }
  } else if (mode === 'hold') {
    const context = await open(request, a, false);
    if (context !== null) await navigate(context, a);
  } else {
    // The same open answers with the context that is open.
    const context = await open(request, 'release', true);
    if (context !== null) {
      await close(context, 'release');
      say('ROUND released');
    }
  }
  say(`WRONG ${wrong.open} ${wrong.page} ${wrong.captures} ${wrong.close} ${wrong.health}`);
} catch (error) {
  say(`     the client failed: ${String(error?.stack ?? error).slice(0, 1500)}`);
}
process.exit(0);
JS
chmod a+r "${OUT}/client.mjs"

SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN
# What a browser's and its display's processes are called.
BROWSERISH='chrome|camoufox|Xvfb|xkbcomp|Web Content|Isolated|Privileged|WebExtensions|forkserver|Utility Proc|RDD Proc|Socket Proc|glxtest'

cleanup() {
    local engine
    docker rm --force qa3-063-client > /dev/null 2>&1
    for engine in chromium firefox; do
        docker rm --force "qa3-063-${engine}" > /dev/null 2>&1
        docker volume rm --force "qa3-063-${engine}-personas" "qa3-063-${engine}-artifacts" > /dev/null 2>&1
    done
}
trap cleanup EXIT

volume_of() { docker volume inspect --format '{{.Mountpoint}}' "$1"; }
scrubbed_log() { docker logs "$1" 2>&1 | sed "s/${SIDECAR_TOKEN}/<token>/g; s/${PROXY_PASS}/<password>/g"; }

# snapshot <engine> <label>: everything that is counted, into ${OUT}/<engine>/<label>/.
snapshot() {
    local name="qa3-063-$1" to="${OUT}/$1/$2" init pid comm
    mkdir -p "${to}"
    init="$(docker inspect --format '{{.State.Pid}}' "${name}")"
    docker top "${name}" -eo pid,ppid,stat,comm | tail -n +2 > "${to}/ps"
    awk '{ $1 = ""; $2 = ""; $3 = ""; sub(/^ +/, ""); print }' "${to}/ps" | sort > "${to}/names"
    awk '$3 ~ /^Z/' "${to}/ps" > "${to}/zombies"
    : > "${to}/fds"
    while read -r pid; do
        comm="$(sudo cat "/proc/${pid}/comm" 2> /dev/null < /dev/null)"
        sudo ls -l "/proc/${pid}/fd" 2> /dev/null < /dev/null \
            | awk -v comm="${comm}" '/->/ { sub(/.*-> /, ""); sub(/\[[0-9]+\]/, ""); print comm ": " $0 }' >> "${to}/fds"
    done < <(awk '{ print $1 }' "${to}/ps")
    sort --output="${to}/fds" "${to}/fds"
    sudo find "/proc/${init}/root/tmp/" -mindepth 1 -printf '%y %P\n' 2> /dev/null | sort > "${to}/tmp"
    sudo find "/proc/${init}/root/dev/shm/" -mindepth 1 -printf '%y %P\n' 2> /dev/null | sort > "${to}/shm"
    sudo find "$(volume_of "${name}-personas")" -mindepth 1 -printf '%y\t%s\t%P\n' | sort --field-separator=$'\t' --key=3 > "${to}/profile"
    sudo find "$(volume_of "${name}-artifacts")" -mindepth 1 -printf '%y %P\n' | sort > "${to}/artifacts"
}
lines() { wc -l < "$1" | tr -d ' '; }
kept_entries() { awk -F '\t' 'tolower($3) !~ /cache/ { print $1 " " $3 }' "$1"; } # the profile, without its caches
bytes_of() { awk -F '\t' '$1 == "f" { n += $2 } END { print n + 0 }' "$1"; }

# settled <engine> <label>: until no process of a browser or a display is left
# and three looks in a row count the same. 1: not within 60 s.
settled() {
    local end=$((SECONDS + 60)) same=0 last='' now to="${OUT}/$1/$2"
    while :; do
        snapshot "$1" "$2"
        now="$(cat "${to}/names" "${to}/tmp" "${to}/shm"; lines "${to}/fds")"
        if ! grep --quiet --extended-regexp "${BROWSERISH}" "${to}/names" && [ "${now}" = "${last}" ]; then
            same=$((same + 1))
        else
            same=0
        fi
        if [ "${same}" -ge 2 ]; then return 0; fi
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        last="${now}"
        sleep 1
    done
}

# client <engine> <arguments>: runs it; leaves ROUNDS (how many it finished),
# WRONG ("open page captures close health") and adds its files to ${OUT}/<engine>/named.
client() {
    local engine="$1" line
    shift
    ROUNDS=0 WRONG='no answer'
    while IFS= read -r line; do
        case "${line}" in
        "ART "*) echo "${line#ART }" >> "${OUT}/${engine}/named" ;;
        "ROUND "*) ROUNDS=$((ROUNDS + 1)) ;;
        "WRONG "*) WRONG="${line#WRONG }" ;;
        *) echo "${line}" ;;
        esac
    done < <(timeout 900 docker run --rm --name qa3-063-client --network "qa-${WORLD}_default" --label qa3 \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true --no-healthcheck \
        --volume "$(realpath "${OUT}/client.mjs"):/try.mjs:ro" \
        --env ENGINE --env SEED --env PERSONA --env SIDECAR --env SIDECAR_TOKEN \
        --env PROXY_SERVER --env PROXY_USER --env PROXY_PASS --env SITE \
        --entrypoint node kage-browser-chromium:dev /try.mjs "$@" 2>&1)
    docker rm --force qa3-063-client > /dev/null 2>&1
}

# take <engine>: every file an answer named is checked, then removed, as Kage
# does with what it took (the file, nothing else). Adds to TAKEN and BAD.
take() {
    local art round kind path bytes sha file came magic
    art="$(volume_of "qa3-063-$1-artifacts")"
    while read -r round kind path bytes sha; do
        file="${art}/${path#sidecar/}"
        magic=89504e47
        if [ "${kind}" = pdf ]; then magic=25504446; fi
        came="$(sudo stat --format %s "${file}" < /dev/null 2> /dev/null) $(sudo sha256sum "${file}" < /dev/null 2> /dev/null | cut -d ' ' -f 1) $(sudo head --bytes 4 "${file}" < /dev/null 2> /dev/null | od --address-radix=n --format=x1 | tr -d ' \n')"
        if [ "${path#sidecar/}" != "${path}" ] && [ "${came}" = "${bytes} ${sha} ${magic}" ]; then
            TAKEN=$((TAKEN + 1))
        else
            BAD=$((BAD + 1))
            note "$1 round ${round} ${kind} ${path}: named ${bytes} ${sha}, on the volume: ${came}"
        fi
        sudo rm --force "${file}" < /dev/null
    done < "${OUT}/$1/named"
    : > "${OUT}/$1/named"
}

# grown <engine> <what> <count after 2> <count after 20> <more allowed> [list after 2] [list after 20]
grown() {
    local more=$(($4 - $3))
    if [ "${more}" -le "$5" ]; then
        pass "$1: $2: after round 2: $3, after round 20: $4 (at most $5 more allowed)"
    else
        fail "$1: $2: after round 2: $3, after round 20: $4 (at most $5 more allowed)" \
            "$([ -z "${6:-}" ] || diff "$6" "$7" | grep '^[<>]' | head -n 60)"
    fi
}

one_engine() {
    local engine="$1" name="qa3-063-$1" host="$2" proxy="$3" own=() done_rounds=0 wrong two twenty open_at n
    export ENGINE="${engine}" SIDECAR="${name}" SITE="http://${host}:8091"
    export PROXY_SERVER="http://proxy-${proxy}:3128" PROXY_USER="provider-${proxy}" PROXY_PASS="e2e-only-${proxy}"
    SEED="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
    PERSONA="$(cat /proc/sys/kernel/random/uuid)"
    export SEED PERSONA
    note "==> ${engine} (seed ${SEED})"
    mkdir -p "${OUT}/${engine}"
    : > "${OUT}/${engine}/named"
    TAKEN=0 BAD=0

    if [ "${engine}" = chromium ]; then own=(--security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    docker volume create "${name}-personas" > /dev/null
    docker volume create "${name}-artifacts" > /dev/null
    docker run --detach --label qa3 --name "${name}" --network "qa-${WORLD}_default" \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${own[@]}" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 --pids-limit 4096 --no-healthcheck \
        --volume "${name}-personas:/var/lib/kage/personas" --volume "${name}-artifacts:/var/lib/kage/artifacts/sidecar" \
        --env SIDECAR_TOKEN --env SIDECAR_CONTEXT_IDLE_MS=360000 --env SIDECAR_MAX_CONTEXTS=3 \
        "kage-browser-${engine}:dev" > /dev/null || { _bench "the ${engine} sidecar did not start"; return; }
    until_true 90 "the ${engine} sidecar answers its health check" docker exec "${name}" node dist/healthcheck.js
    if [ "${HELD}" != true ]; then
        scrubbed_log "${name}" | tail -n 30
        return
    fi
    settled "${engine}" idle || note "${engine}: the sidecar was not still before the first open"
    note "${engine}, before any context: $(lines "${OUT}/${engine}/idle/ps") processes ($(tr '\n' ',' < "${OUT}/${engine}/idle/names")), $(lines "${OUT}/${engine}/idle/fds") open files"

    client "${engine}" rounds 1 2
    done_rounds="${ROUNDS}" wrong="${WRONG}"
    take "${engine}"
    equal "${engine}: ordinary case, rounds 1 and 2: finished; refused opens, pages, missing captures, closes, health" \
        "${done_rounds}; ${wrong}" "2; 0 0 0 0 0"
    if [ "${HELD}" != true ]; then
        scrubbed_log "${name}" | tail -n 30
        return
    fi
    if ! settled "${engine}" two; then
        fail "${engine}: after the close of round 2 the sidecar is still within 60 s, with no browser or display left" \
            "$(cat "${OUT}/${engine}/two/ps")"
    fi

    # Round 3 stays open for a look: the counting has to see a browser.
    client "${engine}" hold 3
    wrong="${WRONG}"
    snapshot "${engine}" open
    open_at="${OUT}/${engine}/open"
    equal "${engine}: round 3 open and read" "${wrong}" "0 0 0 0 0"
    if grep --quiet --extended-regexp "${BROWSERISH}" "${open_at}/names"; then
        pass "${engine}: while a context is open the count sees its browser: $(lines "${open_at}/ps") processes, $(lines "${open_at}/fds") open files, $(lines "${open_at}/tmp") entries in /tmp"
    else
        not_met "${engine}: the count did not see a browser while a context was open: $(tr '\n' ',' < "${open_at}/names")"
    fi
    client "${engine}" release
    equal "${engine}: the same open answered with the open context, which closed" "${ROUNDS}; ${WRONG}" "1; 0 0 0 0 0"
    [ "${HELD}" = true ] && done_rounds=3

    client "${engine}" rounds 4 20
    done_rounds=$((done_rounds + ROUNDS)) wrong="${WRONG}"
    take "${engine}"
    equal "${engine}: rounds 4 to 20: finished; refused opens, pages, missing captures, closes, health" \
        "${ROUNDS}; ${wrong}" "17; 0 0 0 0 0"
    equal "${engine}: files the answers named that are there as named (size, SHA-256, PNG or PDF); not so" \
        "${TAKEN}; ${BAD}" "40; 0"

    local still=0
    settled "${engine}" twenty || still=1
    two="${OUT}/${engine}/two" twenty="${OUT}/${engine}/twenty"
    if [ "${still}" = 0 ]; then
        pass "${engine}: after the last close the sidecar is still within 60 s, with no browser or display left"
    else
        fail "${engine}: after the last close the sidecar is still within 60 s, with no browser or display left" "$(cat "${twenty}/ps")"
    fi

    # The site's side.
    local seen
    seen="$(pages_seen | jq --compact-output --arg host "${host}" '[.[] | select(.host == $host and (.url | test("^/r[0-9]+$")))]')"
    check "${engine}: the site was asked for each of the 20 rounds' page once, and for no other round" \
        '(length == 20) and ([.[].url] | unique | length == 20)' "${seen}"
    local browser=Chrome/
    if [ "${engine}" = firefox ]; then browser=Firefox/; fi
    check "${engine}: every time by the persona's browser" \
        "all(.[]; .headers[\"user-agent\"] | contains(\"${browser}\"))" "$(jq --compact-output '[.[] | {url, headers: {"user-agent": .headers["user-agent"]}}]' <<< "${seen}")"
    equal "${engine}: the cookie of the round before came back in rounds 2 to 20 (the profile is kept)" \
        "$(jq '[.[] | select(.url != "/r1" and ((.headers.cookie // "") | contains("kept=1")))] | length' <<< "${seen}")" 19

    if [ "${done_rounds}" -ne 20 ]; then
        not_met "${engine}: only ${done_rounds} rounds were finished, so nothing is said of growth"
    else
        grown "${engine}" "processes" "$(lines "${two}/ps")" "$(lines "${twenty}/ps")" 0 "${two}/names" "${twenty}/names"
        grown "${engine}" "zombie processes" 0 "$(lines "${twenty}/zombies")" 0
        grown "${engine}" "open files of all its processes" "$(lines "${two}/fds")" "$(lines "${twenty}/fds")" 5 "${two}/fds" "${twenty}/fds"
        grown "${engine}" "entries in /tmp" "$(lines "${two}/tmp")" "$(lines "${twenty}/tmp")" 3 "${two}/tmp" "${twenty}/tmp"
        grown "${engine}" "entries in /dev/shm" "$(lines "${two}/shm")" "$(lines "${twenty}/shm")" 3 "${two}/shm" "${twenty}/shm"
        equal "${engine}: no download or print folder is left in /tmp" "$(grep --count --extended-regexp 'kage-(downloads|print)-' "${twenty}/tmp")" 0

        equal "${engine}: profile folders" "$(awk -F '\t' '$1 == "d" && $3 ~ /^personas\/[^\/]+$/' "${twenty}/profile" | wc -l | tr -d ' ')" 1
        kept_entries "${two}/profile" > "${two}/profile.kept"
        kept_entries "${twenty}/profile" > "${twenty}/profile.kept"
        # One more file per start of the browser would be 18 more.
        grown "${engine}" "files and folders on the profile volume, caches left out" \
            "$(lines "${two}/profile.kept")" "$(lines "${twenty}/profile.kept")" 14 "${two}/profile.kept" "${twenty}/profile.kept"
        note "${engine}: profile volume, bytes: after round 2: $(bytes_of "${two}/profile"), after round 20: $(bytes_of "${twenty}/profile"); entries with caches: $(lines "${two}/profile") and $(lines "${twenty}/profile")"
        note "${engine}: the largest files of the profile volume after round 20:"
        awk -F '\t' '$1 == "f"' "${twenty}/profile" | sort --field-separator=$'\t' --key=2 --numeric-sort --reverse | head -n 8 | sed 's/^/     | /'

        n="$(grep --count '^f ' "${twenty}/artifacts")"
        equal "${engine}: files left on the artifact volume once every named one was taken" "${n}" 0
        [ "${n}" = 0 ] || grep '^f ' "${twenty}/artifacts" | head -n 20
        grown "${engine}" "folders left on the artifact volume, every named file taken" \
            "$(grep --count '^d ' "${two}/artifacts")" "$(grep --count '^d ' "${twenty}/artifacts")" 0 "${two}/artifacts" "${twenty}/artifacts"
    fi

    note "${engine}: warnings and errors of the sidecar's log: $(scrubbed_log "${name}" | grep --count --extended-regexp '"level":("(warn|error|fatal)"|[456]0)')"
    scrubbed_log "${name}" | grep --extended-regexp '"level":("(warn|error|fatal)"|[456]0)' | cut -c 1-400 | tail -n 12 | sed 's/^/     | /'
    equal "${engine}: the sidecar ran through, never started again" \
        "$(docker inspect --format '{{.State.Running}} {{.RestartCount}}' "${name}")" "true 0"
    if [ -f "${OUT}/.failed" ]; then scrubbed_log "${name}" | tail -n 30 | cut -c 1-400; fi
    docker rm --force "${name}" > /dev/null 2>&1
}

one_engine chromium page-a.test a
one_engine firefox page-b.test b
finish
