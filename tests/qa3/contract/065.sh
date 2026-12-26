#!/usr/bin/env bash
# try: a sidecar alone, two contexts open, cookies and localStorage just set, docker stop, start, the same personas again; both engines
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

SITE_AT=http://page-a.test:8091
SIDE=''
WORK="$(mktemp --directory)"
# The sidecar's shared secret, made now and never printed.
SIDECAR_TOKEN="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
export SIDECAR_TOKEN

clean() {
    local engine
    for engine in chromium firefox; do
        docker rm --force "qa3-${WORLD}-side-${engine}" > /dev/null 2>&1
        docker volume rm --force "qa3-${TRY}-${engine}-personas" "qa3-${TRY}-${engine}-files" > /dev/null 2>&1
    done
    rm -rf "${WORK}"
}
trap clean EXIT

# A caller of the sidecar's own API, run inside its container; the body on stdin.
cat > "${OUT}/client.mjs" <<'JS'
const [method, path] = process.argv.slice(2);
const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const body = Buffer.concat(chunks).toString();
try {
  const answer = await fetch(`http://127.0.0.1:8090${path}`, {
    method,
    headers: {
      'x-kage-sidecar-token': process.env.SIDECAR_TOKEN,
      ...(body === '' ? {} : { 'content-type': 'application/json' }),
    },
    ...(body === '' ? {} : { body }),
    signal: AbortSignal.timeout(150_000),
  });
  process.stdout.write(`${answer.status}\n${await answer.text()}`);
} catch (error) {
  process.stdout.write(`000\n${JSON.stringify({ code: 'no_answer', message: String(error.cause?.code ?? error.message) })}`);
}
JS
chmod a+r "${OUT}/client.mjs"

# side <method> <path> [json]: of the sidecar under test; leaves STATUS and BODY.
side() {
    local answer
    answer="$(printf '%s' "${3:-}" | timeout 180 docker exec -i "${SIDE}" node /client.mjs "$1" "$2" 2>&1)"
    STATUS="${answer%%$'\n'*}"
    BODY="${answer#*$'\n'}"
}
side_healthy() { timeout 20 docker exec "${SIDE}" node dist/healthcheck.js; }
# side_start <engine>: set up as deploy/compose.yaml does it, on volumes of its own.
side_start() {
    local engine="$1" extra=()
    if [ "${engine}" = chromium ]; then extra=(--security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    docker run --detach --label qa3 --name "${SIDE}" --network "qa-${WORLD}_default" \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${extra[@]}" \
        --restart unless-stopped --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 --pids-limit 4096 \
        --volume "qa3-${TRY}-${engine}-personas:/var/lib/kage/personas" \
        --volume "qa3-${TRY}-${engine}-files:/var/lib/kage/artifacts/sidecar" \
        --volume "$(realpath "${OUT}/client.mjs"):/client.mjs:ro" \
        --env "ENGINE=${engine}" --env SIDECAR_TOKEN --env LOG_LEVEL=info --env SIDECAR_MAX_CONTEXTS=3 \
        --env SIDECAR_CONTEXT_IDLE_MS=360000 --env SIDECAR_STALL_MS=30000 --env SIDECAR_GL=llvmpipe \
        --env SIDECAR_AUDIO=pulse --env SIDECAR_FIREFOX_GENERATOR=camoufox-js \
        "kage-browser-${engine}:dev" > /dev/null
}
browsers() {
    local all
    all="$(docker top "${SIDE}" -eo pid,args 2> /dev/null)"
    if [ "$1" = chromium ]; then
        grep -- '--user-data-dir=' <<< "${all}" | grep -vc -- '--type='
    else
        grep -- '-juggler-pipe' <<< "${all}" | grep -vc -- '-contentproc'
    fi
}

# persona <engine> <a|b>: generates it and writes the one open request both opens use.
persona() {
    local engine="$1" p="$2" os=linux generator=null id letter_proxy="$2"
    if [ "${engine}" = firefox ]; then os=windows generator='"camoufox-js"'; fi
    id="0199c1f2-6b7a-7c3e-9d41-2f8a5b6c065${p}"
    side POST /v1/personas/generate "{\"seed\":\"$(printf '%063d%s' 65 "${p}")\",\"claimed_os\":\"${os}\",\"languages\":[\"de-DE\",\"de\",\"en-US\",\"en\"],\"generator\":${generator}}"
    expect 200 "${engine} ${p}: a persona is generated"
    [ "${HELD}" = true ] || return 1
    printf '%s' "${BODY}" > "${WORK}/${engine}-${p}.persona"
    jq --null-input --compact-output --slurpfile g "${WORK}/${engine}-${p}.persona" \
        --arg id "${id}" --arg server "http://proxy-${letter_proxy}:3128" --arg user "provider-${letter_proxy}" \
        --arg pass "e2e-only-${letter_proxy}" --arg dir "${engine}/p065-${p}" \
        '{persona_id: $id, fingerprint: $g[0].fingerprint, proxy: {server: $server, username: $user, password: $pass},
          locale: "de-DE", languages: ["de-DE", "de", "en-US", "en"], timezone: "Europe/Berlin",
          geolocation: {latitude: 52.52, longitude: 13.405, accuracy_m: 35}, screen: $g[0].summary.screen,
          profile_dir: $dir}' > "${WORK}/${engine}-${p}.open"
}
# open <engine> <p> <what>: leaves CTX[p].
declare -A CTX
open() {
    side POST /v1/contexts "$(cat "${WORK}/$1-$2.open")"
    expect 201 "$3"
    [ "${HELD}" = true ] || return 1
    CTX[$2]="$(value .context_id)"
    check "$3: a new browser (reused false)" '.reused == false'
}
# visit <p> <path>: a navigation in that persona's context.
visit() {
    side POST "/v1/contexts/${CTX[$1]}/navigate" "{\"url\":\"${SITE_AT}$2\",\"wait\":{\"until\":\"load\"},\"capture\":{\"dom\":true,\"raw\":false,\"xhr\":null,\"console\":false,\"screenshot\":null,\"pdf\":null},\"timeout_ms\":60000}"
}
# set_state <engine> <p> <round>: a page that sets two lasting cookies, a session cookie and localStorage.
set_state() {
    local tag="$1-$2$3" path="/set065-$1-$2$3"
    page "$(jq --null-input --compact-output --arg path "${path}" --arg tag "${tag}" \
        '{path: $path, headers: {"content-type": "text/html; charset=utf-8", "set-cookie": ("kept=" + $tag + "; Max-Age=86400; Path=/")},
          body: ("<h1>Set</h1><p>Some words to read on this page.</p><p id=r>nothing</p><script>localStorage.setItem(\"k065\",\"" + $tag
            + "\");document.cookie=\"js=" + $tag + "; max-age=86400; path=/\";document.cookie=\"sess=" + $tag
            + "; path=/\";document.getElementById(\"r\").textContent=\"stored \"+localStorage.getItem(\"k065\")</script>")}')" || exit 3
    visit "$2" "${path}"
    check "$1 $2: round $3, the page stored its cookies and localStorage" ".status == 200 and (.dom_html | contains(\"stored ${tag}\"))"
}
# cookie_of <path>: the Cookie header of the last request the site got for it.
cookie_of() { jq --raw-output --arg path "$1" '[.[] | select(.url == $path)] | last | .headers.cookie // ""' <<< "$(pages_seen)"; }
has() { grep --quiet --extended-regexp "(^|; )$2(;|\$)" <<< "$1"; }
# read_state <engine> <p> <round> <name of this read>: what the page reads and what the site is sent.
read_state() {
    local tag="$1-$2$3" path="/read065-$1-$2-$4" sent
    page "$(jq --null-input --compact-output --arg path "${path}" \
        '{path: $path, body: "<h1>Read</h1><p>Some words to read on this page.</p><p id=r>nothing</p><script>document.getElementById(\"r\").textContent=\"ls=[\"+localStorage.getItem(\"k065\")+\"] doc=[\"+document.cookie+\"]\"</script>"}')" || exit 3
    visit "$2" "${path}"
    check "$1 $2 ($4): the page reads its own localStorage value ${tag}" ".status == 200 and (.dom_html | contains(\"ls=[${tag}]\"))"
    equal "$1 $2 ($4): the site was asked once for the page" "$(asked "${path}")" 1
    sent="$(cookie_of "${path}")"
    if has "${sent}" "kept=${tag}" && has "${sent}" "js=${tag}" && [ "$(grep -o 'kept=' <<< "${sent}" | wc -l)" -eq 1 ]; then
        pass "$1 $2 ($4): the site is sent this persona's two lasting cookies, and one of each only"
    else
        fail "$1 $2 ($4): the site is sent this persona's two lasting cookies" "expected: kept=${tag}; js=${tag}"$'\n'"got: '${sent}'"
    fi
    note "$1 $2 ($4): the site was sent: '${sent}'"
}
# exported <engine> <p> <round> <what> <with storage: true|false>
exported() {
    local tag="$1-$2$3"
    side POST "/v1/contexts/${CTX[$2]}/state/export" "{\"origin\":\"${SITE_AT}\",\"include_storage\":$5}"
    check "$1 $2: $4, the browser holds kept and js of ${tag}" \
        "([.cookies[] | select(.name == \"kept\") | .value] == [\"${tag}\"]) and ([.cookies[] | select(.name == \"js\") | .value] == [\"${tag}\"])"
    if [ "$5" = true ]; then
        check "$1 $2: $4, the export has localStorage k065 = ${tag}" \
            "[.local_storage[]? | select(.name == \"k065\") | .value] == [\"${tag}\"]"
    fi
}

# in_profile <engine> <p> <file>: a file of the profile, also of a stopped container.
in_profile() { docker cp "${SIDE}:/var/lib/kage/personas/$1/p065-$2/user-data/$3" - 2> /dev/null | tar -xO 2> /dev/null; }
# marks <engine> <p>: what a browser leaves in its profile that says how it ended.
marks() {
    local list locks end
    list="$(docker cp "${SIDE}:/var/lib/kage/personas/$1/p065-$2/user-data" - 2> /dev/null | tar -t 2> /dev/null)"
    if [ -z "${list}" ]; then echo "the profile could not be read"; return; fi
    if [ "$1" = chromium ]; then
        locks="$(grep -E '^user-data/Singleton[A-Za-z]*$' <<< "${list}" | sed 's|user-data/||' | sort | tr '\n' ' ')"
        end="$(in_profile "$1" "$2" Default/Preferences | jq --raw-output '.profile.exit_type // "absent"' 2> /dev/null)"
        echo "locks=[${locks}] exit_type=${end:-unreadable}"
    else
        locks="$(grep -x 'user-data/lock' <<< "${list}" | sed 's|user-data/||' | tr '\n' ' ')"
        end="$(in_profile "$1" "$2" sessionCheckpoints.json | jq --raw-output '."profile-before-change" // "absent"' 2> /dev/null)"
        echo "locks=[${locks}] profile-before-change=${end:-no-file}"
    fi
}
# clean_marks <engine> <marks> <what>
clean_marks() {
    local bad=''
    case "$2" in
    *"could not be read"*) bad=unreadable ;;
    *'locks=[]'*) ;;
    *) bad='a lock of the browser is left' ;;
    esac
    case "$2" in *exit_type=Crashed*) bad="${bad} marked as crashed" ;; esac
    equal "$3: no lock left and not marked as crashed ($2)" "${bad:-clean}" clean
}

side_log() {
    echo "--- the sidecar's last lines"
    docker logs "${SIDE}" 2>&1 | tail -n 50 | cut -c 1-600
    echo "--- what the site was asked, the last"
    pages_seen | jq --compact-output '.[] | [.at, .method, .url, .headers.cookie]' | tail -n 15
}

run_engine() {
    local engine="$1" p code ms begun old_a mark set_at failed_so_far
    declare -A ref after
    SIDE="qa3-${WORLD}-side-${engine}"
    echo "==> ${engine}"
    side_start "${engine}" || { fail "${engine}: the sidecar container starts"; return 1; }
    until_true 90 "${engine}: the sidecar is healthy" side_healthy
    [ "${HELD}" = true ] || return 1

    echo "--> the ordinary case: open, store, DELETE, open again"
    for p in a b; do
        persona "${engine}" "${p}" || return 1
        open "${engine}" "${p}" "${engine} ${p}: the context opens" || return 1
    done
    for p in a b; do
        set_state "${engine}" "${p}" 1
        [ "${HELD}" = true ] || return 1
    done
    for p in a b; do
        side DELETE "/v1/contexts/${CTX[$p]}"
        expect 204 "${engine} ${p}: the context closes by DELETE"
        ref[$p]="$(marks "${engine}" "${p}")"
        clean_marks "${engine}" "${ref[$p]}" "${engine} ${p}: the profile after DELETE"
    done
    for p in a b; do
        open "${engine}" "${p}" "${engine} ${p}: it opens again after DELETE" || return 1
        failed_so_far="${_failed}"
        read_state "${engine}" "${p}" 1 afterdelete
        [ "${_failed}" -eq "${failed_so_far}" ] || return 1
    done

    echo "--> new values in both, and at once docker stop"
    for p in a b; do
        set_state "${engine}" "${p}" 2
        [ "${HELD}" = true ] || return 1
    done
    set_at="${SECONDS}"
    for p in a b; do exported "${engine}" "${p}" 2 "before the stop" true; done
    old_a="${CTX[a]}"
    side GET /v1/health
    check "${engine}: two contexts are open as the stop comes" '.contexts_in_use == 2'
    [ "${HELD}" = true ] || { not_met "${engine}: the stop did not meet two open browsers"; return 1; }
    ms="$(browsers "${engine}")"
    if [ "${ms}" -ge 2 ]; then
        pass "${engine}: the middle was met: ${ms} browser processes run"
    else
        not_met "${engine}: the stop did not meet two browsers (${ms} processes seen)"
    fi
    begun="$(date +%s%3N)"
    note "${engine}: docker stop, $((SECONDS - set_at)) s after the last value was set"
    timeout 60 docker stop "${SIDE}" > /dev/null || _bench "docker stop failed"
    ms=$(($(date +%s%3N) - begun))
    code="$(docker inspect --format '{{.State.ExitCode}}' "${SIDE}")"
    note "${engine}: docker stop took ${ms} ms, exit code ${code}"
    equal "${engine}: exit code 0 (137: Docker had to kill it)" "${code}" 0
    equal "${engine}: ended inside Docker's 10 s" "$([ "${ms}" -lt 9500 ] && echo yes || echo "no: ${ms} ms")" yes
    docker logs "${SIDE}" 2>&1 | sed -n '/shutting down/,$p' > "${OUT}/shutdown-${engine}.log"
    equal "${engine}: the sidecar logged that it shuts down" "$(grep -q 'shutting down' "${OUT}/shutdown-${engine}.log" && echo yes || echo no)" yes
    equal "${engine}: no error and no failed close while it shut down" \
        "$(grep -E '"level":"(ERROR|FATAL)"|closing the browser failed|shutdown failed' "${OUT}/shutdown-${engine}.log" | head -n 5 | cut -c 1-500)" ''
    echo "--- the shutdown's lines"
    head -n 20 "${OUT}/shutdown-${engine}.log" | cut -c 1-500
    for p in a b; do
        after[$p]="$(marks "${engine}" "${p}")"
        clean_marks "${engine}" "${after[$p]}" "${engine} ${p}: the profile after docker stop"
        equal "${engine} ${p}: the profile is left as DELETE leaves it" "${after[$p]}" "${ref[$p]}"
    done

    echo "--> docker start, the same open requests"
    mark="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    timeout 60 docker start "${SIDE}" > /dev/null || { fail "${engine}: docker start"; return 1; }
    until_true 90 "${engine}: the started sidecar is healthy" side_healthy
    [ "${HELD}" = true ] || return 1
    side GET /v1/health
    check "${engine}: no context is open by itself after the start" '.contexts_in_use == 0'
    visit a /never065
    expect 404 "${engine}: the context of before the stop is unknown"
    note "${engine}: it answered ${BODY:0:300} (context ${old_a})"
    for p in a b; do
        open "${engine}" "${p}" "${engine} ${p}: it opens at the first try after the stop" || return 1
    done
    # Before any page: what the profile brought back.
    for p in a b; do exported "${engine}" "${p}" 2 "after the start, before any page" false; done
    for p in a b; do
        read_state "${engine}" "${p}" 2 afterstop
        exported "${engine}" "${p}" 2 "after its first page" true
    done
    equal "${engine}: no error in the log since the start" \
        "$(docker logs --since "${mark}" "${SIDE}" 2>&1 | grep -E '"level":"(ERROR|FATAL)"' | head -n 5 | cut -c 1-500)" ''
    echo "--- warnings since the start (for the reader, no check)"
    docker logs --since "${mark}" "${SIDE}" 2>&1 | grep '"level":"WARN"' | head -n 10 | cut -c 1-500
    for p in a b; do
        side DELETE "/v1/contexts/${CTX[$p]}"
        expect 204 "${engine} ${p}: the context closes at the end"
    done
    equal "${engine}: the sidecar was never started again by its restart policy" \
        "$(docker inspect --format '{{.RestartCount}}' "${SIDE}")" 0
}

up || exit 3
for engine in chromium firefox; do
    before="${_failed}"
    unmet_before="${_unmet}"
    run_engine "${engine}" || note "${engine}: ended early"
    if [ "${_failed}" -gt "${before}" ] || [ "${_unmet}" -gt "${unmet_before}" ]; then side_log; fi
    docker rm --force "qa3-${WORLD}-side-${engine}" > /dev/null 2>&1
done
finish
