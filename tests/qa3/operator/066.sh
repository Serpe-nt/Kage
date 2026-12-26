#!/usr/bin/env bash
# try: `kage fetch` beside a running server: every flag together, --output, a browser the server holds, interrupted
# limit: 35m
#
# What an operator types is `docker compose exec kage kage fetch ...`
# (docs/runbooks/fetching.md). Where this differs:
#   - with -T (no terminal) but for the Ctrl-C case, which is typed at a
#     terminal of `script`;
#   - the --output files are prepared and read on the machine, through the
#     artifacts volume, since the image has no shell to do it with;
#   - SIGTERM is sent to the command's process from the machine.
# Shown by tests already and left out: each level and its refusals, --engine
# and --persona alone (tests/e2e/fetch.sh), the report, --extract and the
# cache of the command (crates/kage/tests/fetch_cli.rs), the bounds of
# --timeout and a URL with credentials (unit tests of crates/kage).
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

W="$(mktemp --directory)"
typed='' bg=''
cleanup() {
    exec 9>&-
    sudo pkill -KILL -f '^/usr/local/bin/kage fetch http://page-' > /dev/null 2>&1
    [ -z "${typed}" ] || kill "${typed}" > /dev/null 2>&1
    [ -z "${bg}" ] || kill "${bg}" > /dev/null 2>&1
    rm -rf "${W}"
}
trap cleanup EXIT
trap 'exit 143' TERM INT

N=0
# chk <what> <must> <got> <yes or nothing>
chk() {
    N=$((N + 1))
    local line
    line="${N} $1 | must: $2 | got: $(tr '\n' ' ' <<< "$3" | head -c 900)"
    if [ "$4" = yes ]; then pass "${line}"; else fail "${line}"; fi
}

RC=0
# run_fetch <name> <arguments of kage fetch ...>: beside the server, with --json.
run_fetch() {
    local name="$1"
    shift
    timeout 200 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T kage /usr/local/bin/kage fetch "$@" --json \
        < /dev/null > "${W}/${name}.json" 2> "${W}/${name}.err"
    RC=$?
}
j() { jq --raw-output "$2" "${W}/$1.json" 2> /dev/null; }
# said <name>: exit code, the report in short, and the last words on stderr.
said() {
    echo "exit ${RC}; $(jq --compact-output '{outcome, reason, cached, cache_ttl_s, pacing: .pacing.applied, relayed_bytes,
        attempts: [.attempts[] | {persona_id, engine, outcome, reason}]}' "${W}/$1.json" 2> /dev/null)" \
        "stderr: $(grep -v '"level":"\(INFO\|DEBUG\)"' "${W}/$1.err" | tail -n 3 | head -c 500)"
}
contexts() { dc exec -T "browser-$1" node dist/healthcheck.js < /dev/null 2> /dev/null | jq -r .contexts_in_use; }
running() { pgrep -f "^/usr/local/bin/kage fetch $1( |\$)" > /dev/null; }
# gone <url> <seconds>: whether the command's process ends within that time.
gone() {
    local end=$((SECONDS + $2))
    while running "$1"; do
        [ "${SECONDS}" -lt "${end}" ] || return 1
        sleep 1
    done
}
under_way() { [ "$(asked "$1")" -ge 1 ]; }
# ended <url>: "requests without an end|requests" of that address.
ended() { sql "SELECT count(*) FILTER (WHERE finished_at IS NULL), count(*) FROM requests WHERE url = '$1'"; }
audited() { sql "SELECT count(*) FROM audit_events WHERE actor = 'cli' AND action = 'fetch' AND target = '$1'"; }

personas="$(cli persona list --json < /dev/null)"
# E1: the engine with one persona only, P1 it. E2, P2: the other.
E1="$(jq -r '[.personas[] | select(.ready)] | group_by(.engine) | sort_by(length)[0][0].engine' <<< "${personas}")"
N1="$(jq -r --arg e "${E1}" '[.personas[] | select(.ready and .engine == $e)] | length' <<< "${personas}")"
P1="$(jq -r --arg e "${E1}" '[.personas[] | select(.ready and .engine == $e)][0].id' <<< "${personas}")"
E2="$(jq -r --arg e "${E1}" '[.personas[] | select(.ready and .engine != $e)][0].engine' <<< "${personas}")"
P2="$(jq -r --arg e "${E1}" '[.personas[] | select(.ready and .engine != $e)][0].id' <<< "${personas}")"
if [ "${N1}" != 1 ] || [ "${E2}" = null ]; then
    _bench "the world has not one persona alone on an engine: ${N1} on ${E1}, other ${E2}"
    exit 3
fi
note "alone on ${E1}: ${P1}; used for the flags: ${P2} on ${E2}"

ART="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/var/lib/kage/artifacts"}}{{.Source}}{{end}}{{end}}' "$(_container kage)")"
IN=/var/lib/kage/artifacts
sudo test -d "${ART}" || { _bench "the artifacts volume cannot be found"; exit 3; }

words="$(printf 'The shop sells lamps and chairs to everybody who asks for them today. %.0s' $(seq 1 20))"
text="<html><head><title>Every flag</title></head><body><main><h1>Every flag</h1><p>${words}</p><a href=\\\"/more\\\">more</a></main></body></html>"
for path in all ro null good pace c1 c2 c3 c4 next server back; do
    page "{\"path\":\"/${path}\",\"body\":\"${text}\"}"
done

echo "==> every flag at once, beside the server"
URL_A=http://page-a.test:8091/all
flags=("${URL_A}" --level 3 --persona "${P2}" --engine "${E2}" --timeout 45s --retries 1 --pacing fast
    --extract --cache-ttl 10m --output "${IN}/qa3-all.html")
run_fetch all "${flags[@]}"
chk "every flag together" "exit 0, ok by that persona, title read, pace fast, 600 s in the cache, the page in the file" \
    "$(said all); title $(j all .extract.title); file bytes $(sudo stat -c %s "${ART}/qa3-all.html" 2> /dev/null)" \
    "$([ "${RC}" = 0 ] && [ "$(j all .outcome)" = ok ] && [ "$(j all '.attempts[-1].persona_id')" = "${P2}" ] \
        && [ "$(j all .extract.title)" = 'Every flag' ] && [ "$(j all .pacing.applied)" = fast ] && [ "$(j all .cache_ttl_s)" = 600 ] \
        && sudo grep -q 'Every flag' "${ART}/qa3-all.html" && echo yes)"
sudo rm -f "${ART}/qa3-all.html"
run_fetch again "${flags[@]}"
chk "the same again, from the cache" "exit 0, cached, no attempt, nothing relayed, the stored page in the file, the site asked once" \
    "$(said again); asked $(asked /all); file bytes $(sudo stat -c %s "${ART}/qa3-all.html" 2> /dev/null)" \
    "$([ "${RC}" = 0 ] && [ "$(j again .cached)" = true ] && [ "$(j again '.attempts | length')" = 0 ] \
        && [ "$(j again '.relayed_bytes.up + .relayed_bytes.down')" = 0 ] && [ "$(asked /all)" = 1 ] \
        && sudo grep -q 'Every flag' "${ART}/qa3-all.html" && echo yes)"
chk "a command that ran to its end has its request ended and its audit event (the control for later)" \
    "requests 0|2 (none without an end), 2 audit events" "requests $(ended "${URL_A}"), audit $(audited "${URL_A}")" \
    "$([ "$(ended "${URL_A}")" = '0|2' ] && [ "$(audited "${URL_A}")" = 2 ] && echo yes)"

echo "==> --output and --pacing at their edges"
sudo install -m 0400 -o 65532 -g 65532 /dev/null "${ART}/qa3-ro.html"
run_fetch ro http://page-d.test:8091/ro --level 0 --output "${IN}/qa3-ro.html"
chk "a file that cannot be written is refused before the site is asked" \
    "exit non-zero, site asked 0 times (fetching.md: checked before a site is asked)" \
    "$(said ro); asked $(asked /ro)" "$([ "${RC}" != 0 ] && [ "$(asked /ro)" = 0 ] && echo yes)"
run_fetch null http://page-d.test:8091/null --level 0 --output /dev/null
chk "--output /dev/null, which can be written" "exit 0, the site asked once (the check is whether the file can be written)" \
    "$(said null); asked $(asked /null)" "$([ "${RC}" = 0 ] && [ "$(asked /null)" = 1 ] && echo yes)"

run_fetch good http://page-e.test:8091/good --level 0 --output "${IN}/qa3-good.html"
before="$(sudo stat -c %s "${ART}/qa3-good.html" 2> /dev/null)"
if [ "${RC}" = 0 ] && [ "${before:-0}" -gt 0 ]; then
    page '{"path":"/nothing","never":true}'
    run_fetch none http://page-e.test:8091/nothing --level 0 --timeout 3s --retries 0 --output "${IN}/qa3-good.html"
    after="$(sudo stat -c %s "${ART}/qa3-good.html" 2> /dev/null)"
    chk "a fetch that got no document leaves the earlier file as it was" \
        "exit non-zero, the file still has ${before} bytes (no document says a failed fetch empties it)" \
        "$(said none); file bytes ${before} then ${after}" "$([ "${RC}" != 0 ] && [ "${after}" = "${before}" ] && echo yes)"
else
    skip "the earlier file for a failed fetch could not be made: $(said good)"
fi

run_fetch pace http://page-d.test:8091/pace --level 3 --pacing no-such-profile
chk "a pacing profile that does not exist" "exit non-zero, named, the site not asked" \
    "$(said pace); asked $(asked /pace)" \
    "$([ "${RC}" != 0 ] && [ "$(asked /pace)" = 0 ] && grep -q 'no-such-profile' "${W}/pace.err" && echo yes)"

echo "==> the server holds a persona's browser open"
fetch http://page-a.test:8091/c1 3 "\"persona\":{\"engines\":[\"${E1}\"]}"
note "server: HTTP ${STATUS} $(value '.outcome'), persona $(value '.persona.id')"
held1="$(contexts "${E1}")"
if [ "$(value .outcome)" = ok ] && [ "${held1}" = 1 ]; then
    run_fetch pinned http://page-c.test:8091/c2 --level 3 --persona "${P1}"
    chk "the command pinned to the persona the server holds" \
        "exit non-zero, context_conflict, the site not asked (fetching.md)" "$(said pinned); asked $(asked /c2)" \
        "$([ "${RC}" != 0 ] && [ "$(asked /c2)" = 0 ] && grep -q context_conflict "${W}/pinned.json" && echo yes)"
    run_fetch free http://page-c.test:8091/c3 --level 3
    chk "the command not pinned, beside it" "exit 0, another persona takes it (fetching.md)" "$(said free)" \
        "$([ "${RC}" = 0 ] && [ "$(j free '.attempts[-1].persona_id')" != "${P1}" ] && echo yes)"
    chk "the command leaves no browser open and takes none of the server's" \
        "${E1} still 1 (the server's), ${E2} 0" "${E1} $(contexts "${E1}"), ${E2} $(contexts "${E2}")" \
        "$([ "$(contexts "${E1}")" = 1 ] && [ "$(contexts "${E2}")" = 0 ] && echo yes)"
    fetch http://page-a.test:8091/c4 3 "\"persona\":{\"engines\":[\"${E1}\"]}"
    chk "the server reads on with its browser" "HTTP 200 ok" "HTTP ${STATUS} $(value .outcome) $(value .reason)" \
        "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && echo yes)"
else
    skip "the server holds no browser of ${P1}: HTTP ${STATUS}, ${E1} contexts ${held1}"
fi

echo "==> Ctrl-C while the page is on the way (level 3)"
svc restart kage > /dev/null 2>&1
must ready 180
none_open() { [ "$(contexts "${E1}")" = 0 ] && [ "$(contexts "${E2}")" = 0 ]; }
must until_true 420 "no browser is open before the interruption" none_open
URL_D=http://page-b.test:8091/d1
page '{"path":"/d1","body":"<h1>Slow</h1><p>It takes a minute.</p>","delay_ms":60000}'
mkfifo "${W}/keys"
script --quiet --flush --return --command "exec bash /scripts/qa/stack.sh dc ${WORLD} exec kage /usr/local/bin/kage fetch ${URL_D} --level 3 --persona ${P1} --timeout 90s --output ${IN}/qa3-int.html" \
    "${W}/typed.log" < "${W}/keys" > /dev/null 2>&1 &
typed=$!
exec 9> "${W}/keys"
until_true 90 "the typed command's page is under way" under_way /d1
if [ "${HELD}" = true ] && running "${URL_D}"; then
    printf '\003' >&9
    T0=${SECONDS}
    if gone "${URL_D}" 15; then
        wait "${typed}"
        rc=$?
        chk "Ctrl-C ends the command" "its process ends at once, exit non-zero" "exit ${rc} after $((SECONDS - T0)) s" \
            "$([ "${rc}" != 0 ] && echo yes)"
    else
        chk "Ctrl-C ends the command" "its process ends at once, exit non-zero" "still running after 15 s: $(tail -n 3 "${W}/typed.log")" ''
        sudo pkill -INT -f "^/usr/local/bin/kage fetch ${URL_D}"
        gone "${URL_D}" 15 || sudo pkill -KILL -f "^/usr/local/bin/kage fetch ${URL_D}"
        wait "${typed}"
    fi
    typed=''
    exec 9>&-

    end=$((SECONDS + 20))
    while [ "$(contexts "${E1}")" != 0 ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 2; done
    chk "no browser stays open for the interrupted command" "0 contexts in the ${E1} sidecar 20 s later" \
        "$(contexts "${E1}") open" "$([ "$(contexts "${E1}")" = 0 ] && echo yes)"
    run_fetch next http://page-c.test:8091/next --level 3 --persona "${P1}"
    chk "the next command with that persona" "exit 0, ok at once" "$(said next)" \
        "$([ "${RC}" = 0 ] && [ "$(j next .outcome)" = ok ] && echo yes)"
    fetch http://page-a.test:8091/server 3 "\"persona\":{\"engines\":[\"${E1}\"]}"
    chk "a caller's request that needs that persona (the only one on ${E1})" "HTTP 200 ok, as before the interruption" \
        "HTTP ${STATUS} $(value .outcome) $(value .reason) after ${TOOK} s; $(value '.detail // empty')" \
        "$([ "${STATUS}" = 200 ] && [ "$(value .outcome)" = ok ] && echo yes)"
    chk "the interrupted command's request has an end" "0|1: stored, and not left running" "$(ended "${URL_D}")" \
        "$([ "$(ended "${URL_D}")" = '0|1' ] && echo yes)"
    chk "the interrupted command is on the audit trail" "1 event or more (spec 16.3: every change at the command line)" \
        "$(audited "${URL_D}") events" "$([ "$(audited "${URL_D}")" -ge 1 ] && echo yes)"
    left="$(sudo find "${ART}" -maxdepth 1 \( -name '.kage-output-*' -o -name 'qa3-int.html' \) -printf '%f ')"
    chk "nothing at --output, the site asked once" "no file, no probe file, 1 request" \
        "files '${left}', asked $(asked /d1)" "$([ -z "${left}" ] && [ "$(asked /d1)" = 1 ] && echo yes)"

    end=$((SECONDS + 480))
    while [ "$(contexts "${E1}")" != 0 ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 10; done
    note "the ${E1} sidecar has $(contexts "${E1}") contexts $((SECONDS - T0)) s after Ctrl-C"
    run_fetch back http://page-c.test:8091/back --level 3 --persona "${P1}"
    chk "the persona serves again by itself, later" "exit 0 once the browser left behind is closed" \
        "$((SECONDS - T0)) s after Ctrl-C: $(said back)" "$([ "${RC}" = 0 ] && echo yes)"
else
    skip "Ctrl-C: the typed command did not get as far as the site: $(tail -n 5 "${W}/typed.log" | tr '\n' ' ' | head -c 600)"
fi

echo "==> SIGTERM while a plain request is on the way (level 0)"
URL_T=http://page-f.test:8091/d2
page '{"path":"/d2","never":true}'
echo 'kept from before' | sudo tee "${ART}/qa3-keep.html" > /dev/null
sudo chown 65532:65532 "${ART}/qa3-keep.html"
timeout 200 bash /scripts/qa/stack.sh dc "${WORLD}" exec -T kage /usr/local/bin/kage fetch "${URL_T}" --level 0 --timeout 90s \
    --output "${IN}/qa3-keep.html" < /dev/null > "${W}/term.json" 2> "${W}/term.err" &
bg=$!
until_true 60 "the plain request is under way" under_way /d2
if [ "${HELD}" = true ] && running "${URL_T}"; then
    sudo pkill -TERM -f "^/usr/local/bin/kage fetch ${URL_T}"
    if gone "${URL_T}" 15; then
        wait "${bg}"
        rc=$?
        bg=''
        left="$(sudo find "${ART}" -maxdepth 1 -name '.kage-output-*' -printf '%f ')"
        chk "SIGTERM ends it and leaves the file at --output alone" "exit non-zero, the old words in the file, no probe file" \
            "exit ${rc}; file: $(sudo head -c 60 "${ART}/qa3-keep.html"); probe files '${left}'" \
            "$([ "${rc}" != 0 ] && [ "$(sudo cat "${ART}/qa3-keep.html")" = 'kept from before' ] && [ -z "${left}" ] && echo yes)"
        note "its request (without an end|all): $(ended "${URL_T}"); audit events: $(audited "${URL_T}")"
    else
        chk "SIGTERM ends it" "the process ends" "still running after 15 s" ''
    fi
else
    skip "SIGTERM: the command did not get as far as the site: $(tail -n 3 "${W}/term.err" | head -c 500)"
fi

finish
