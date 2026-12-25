#!/usr/bin/env bash
# Helpers for a try of the kind `stack` (BENCH.md has the page about them):
#
#   source "${QA3}/lib.sh"
#
# The runner gives a try: LANE, TRY (its number), HERE (its lane's folder),
# QA3 (tests/qa3), OUT (a folder that is kept with its log and is public).
# Nothing here sets a shell option or a trap: those are the try's own.
#
# WORLD names the world every helper speaks to (default `w`), SERVER=2 the
# second server of it:   WORLD=x up;  SERVER=2 call GET /readyz

WORLD="${WORLD:-w}"
SERVER="${SERVER:-1}"
RUNS=/target/qa/runs
OLD=/target/qa/v2.2.1 # the tree of 2.2.1 (needs: 2.2.1)
SITE=http://fixture.kage.test:8088
PAGES=http://qa.kage.test:8091
HOOKS=http://hooks.kage.test:8090
HOOK_SECRET=e2e-only-webhook-secret
STATUS=000 BODY='' HEADERS='' TOOK=0 HELD=true
export QA_REPO WORLD
_held=0 _failed=0 _unmet=0

# --- what is said, and how a try ends -------------------------------------

note() { echo "     $*"; }
pass() { HELD=true; _held=$((_held + 1)); echo "PASS $1"; }
# fail <what> [detail]: a check that did not hold. The try goes on.
fail() {
    HELD=false; _failed=$((_failed + 1)); touch "${OUT}/.failed"
    echo "FAIL $1"
    if [ -n "${2:-}" ]; then sed 's/^/     | /' <<< "${2:0:3000}"; fi
}
# not_met <what>: the moment the try was after did not come: neither held nor not.
not_met() { HELD=false; _unmet=$((_unmet + 1)); echo "NOT MET $1"; }
skip() { echo "SKIP $1"; }
# must <check ...>: that check, and the end of the try when it does not hold.
must() { "$@"; [ "${HELD}" = true ] || { echo "     the rest needs this: ending here"; finish; }; }
# finish: counts, and ends the try: 0 all held, 1 a check failed, 4 not met.
finish() {
    echo "${_held} held, ${_failed} failed, ${_unmet} not met"
    if [ "${_failed}" -gt 0 ]; then exit 1; fi
    if [ "${_unmet}" -gt 0 ]; then exit 4; fi
    if [ "${_held}" -eq 0 ]; then echo "no check was made"; exit 3; fi
    exit 0
}
# A helper that does not exist is a broken try, not one that passes.
command_not_found_handle() { touch "${OUT}/.broken"; echo "BROKEN there is no command $1" >&2; return 127; }
_bench() { touch "${OUT}/.bench"; echo "BENCH $*" >&2; }

# --- checks ---------------------------------------------------------------

# value <jq expression> [json]: of the last answer's body, or of the json.
value() { jq --raw-output "$1" <<< "${2-${BODY}}" 2> /dev/null; }
# check <what> <jq expression> [json]: holds when the expression is true.
check() {
    local json="${3-${BODY}}"
    if [ "$(jq "$2" <<< "${json}" 2> /dev/null | tail -n 1)" = true ]; then pass "$1"; else fail "$1" "expected: $2"$'\n'"got: ${json}"; fi
}
# equal <what> <got> <expected>
equal() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1" "expected: $3"$'\n'"got: $2"; fi; }
# expect <status> <what>: of the last call.
expect() { if [ "${STATUS}" = "$1" ]; then pass "$2"; else fail "$2" "expected: HTTP $1"$'\n'"got: HTTP ${STATUS} ${BODY}"; fi; }
# problem <status> <code> <what>: the last call was refused with that code.
problem() {
    if [ "${STATUS}" = "$1" ] && [ "$(value .code)" = "$2" ]; then pass "$3"; else fail "$3" "expected: HTTP $1 $2"$'\n'"got: HTTP ${STATUS} ${BODY}"; fi
}
# until_true <seconds> <what> <command ...>: asks once a second until the
# command succeeds; not met when it never does. Prints nothing of it.
until_true() {
    local end=$((SECONDS + $1)) what="$2" begun="${SECONDS}"
    shift 2
    while ! "$@" > /dev/null 2>&1; do
        if [ "${SECONDS}" -ge "${end}" ]; then not_met "${what} (waited $((SECONDS - begun)) s)"; return 0; fi
        sleep 1
    done
    HELD=true
    note "after $((SECONDS - begun)) s: ${what}"
}

# --- the world ------------------------------------------------------------

stack() { bash /scripts/qa/stack.sh "$@"; }
dc() { stack dc "${WORLD}" "$@"; }                      # docker compose of this world
cli() { dc exec -T kage /usr/local/bin/kage "$@"; }     # `kage ...` beside the server
sql() { stack sql "${WORLD}" "$1"; }                    # rows as text, columns split by |
get() { stack get "${WORLD}" "$1"; }                    # GET from inside the world
klog() { dc logs --no-color --no-log-prefix "${1:-kage}" 2>&1; }  # a service's log
run_dir() { echo "${RUNS}/${WORLD}"; }
policies() { echo "${RUNS}/${WORLD}/policies"; }        # its policy files; reload after a change
admin() { cat "${RUNS}/${WORLD}/admin.token"; }
client() { cat "${RUNS}/${WORLD}/client.token"; }

# up [--shipped] [--old] [--overlay=FILE ...] [KAGE__SECTION__KEY=value | NAME=value ...]
# A world of its own: Kage, both sidecars, Postgres, three proxies with a
# persona each, the fake sites. Then an admin's key and a client's, and a
# pace without breaks and sleeping hours (--shipped: the policies as
# shipped). --old: of 2.2.1. Not with the three personas: QA_PERSONAS=N.
up() {
    local shipped=0 pairs=() one repo="${QA_REPO}" begun="${SECONDS}"
    for one in "$@"; do
        case "${one}" in
        --shipped) shipped=1 ;;
        --old)
            repo="${OLD}"
            pairs+=("repo=${OLD}" KAGE_IMAGE=kage:2.2.1 KAGE_BROWSER_CHROMIUM_IMAGE=kage-browser-chromium:2.2.1
                KAGE_BROWSER_FIREFOX_IMAGE=kage-browser-firefox:2.2.1)
            ;;
        *) pairs+=("${one}") ;;
        esac
    done
    if ! QA_REPO="${repo}" stack up "${WORLD}" "--overlay=${QA3}/world.yaml" "${pairs[@]}"; then
        _bench "the world ${WORLD} did not come up"
        return 1
    fi
    if [ "${shipped}" -eq 0 ]; then quick; fi
    client_key || { _bench "no client key"; return 1; }
    note "world ${WORLD} is up after $((SECONDS - begun)) s"
}
# quick: the shipped policies at the pace `fast`, at any hour.
quick() {
    sed --in-place 's/^  active_hours: prefer$/  active_hours: ignore/; s/^  pacing: human$/  pacing: fast/' "$(policies)/domains.yaml"
    reload
}
reload() { call POST /v1/admin/policies/reload '' "$(admin)"; [ "${STATUS}" = 200 ] || note "reload: HTTP ${STATUS} ${BODY}"; }
# add_rules: domain rules from stdin, indented by two spaces, then a reload.
add_rules() { stack add-domains "${WORLD}"; }
# client_key [scopes] [more members]: makes the client's key anew.
client_key() {
    stack key "${WORLD}" "client-$(date +%s%N)" "${1:-fetch,jobs,crawl,sessions}" "${2:-\"requests_per_minute\":6000,\"max_concurrent\":32}" > "${RUNS}/${WORLD}/client.token"
    grep --quiet . "${RUNS}/${WORLD}/client.token"
}
# admin_key: for a database that is new. client_key makes the client's then.
admin_key() { cli key create --name "admin-$(date +%s)" --scope admin --json | jq --raw-output .token > "${RUNS}/${WORLD}/admin.token"; }
# ready [seconds] [personas]: until the server is ready with that many personas.
ready() { until_true "${1:-180}" "ready with ${2:-3} personas" _ready "${2:-3}"; }
_ready() { [ "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" -ge "$1" ] && curl --silent --fail --max-time 3 "$(base)/readyz"; }

# --- calls ----------------------------------------------------------------

base() {
    local port
    port="$(sed --quiet 's/^export KAGE_PUBLISH_PORT=//p' "${RUNS}/${WORLD}/env.sh" | tail -n 1)"
    if [ "${SERVER}" = 2 ]; then port=$((port + 1000)); fi
    echo "http://127.0.0.1:${port}"
}
# call <method> <path> [json] [token]: leaves STATUS (000: no answer), BODY,
# HEADERS and TOOK (seconds). The token is the client's; '' sends none.
# CALL_LIMIT is how long to wait (200 s).
call() {
    local token folder answer
    if [ "$#" -ge 4 ]; then token="$4"; else token="$(client)"; fi
    folder="$(mktemp --directory)"
    local arguments=(--silent --max-time "${CALL_LIMIT:-200}" --request "$1" --dump-header "${folder}/headers"
        --output "${folder}/body" --write-out '%{http_code} %{time_total}')
    if [ -n "${token}" ]; then arguments+=(--header "Authorization: Bearer ${token}"); fi
    if [ -n "${3:-}" ]; then arguments+=(--header 'Content-Type: application/json' --data-binary "$3"); fi
    answer="$(curl "${arguments[@]}" "$(base)$2")" || true
    STATUS="${answer%% *}" TOOK="${answer##* }"
    BODY="$(cat "${folder}/body" 2> /dev/null)"
    HEADERS="$(tr -d '\r' < "${folder}/headers" 2> /dev/null)"
    rm -rf "${folder}"
}
# fetch <url> <level> [more members, e.g. '"persona":{"engines":["firefox"]}']
fetch() { call POST /v1/fetch "{\"url\":\"$1\",\"level\":$2${3:+,$3}}"; }
# job <json>: starts one; leaves JOB, its id.
job() { call POST /v1/jobs "$1"; JOB="$(value '.id // empty')"; [ -n "${JOB}" ] || note "no job: HTTP ${STATUS} ${BODY}"; }
# job_end [id] [seconds]: waits for its end; leaves the job in BODY.
job_end() {
    local id="${1:-${JOB}}" end=$((SECONDS + ${2:-300}))
    while :; do
        call GET "/v1/jobs/${id}"
        case "$(value .state)" in
        succeeded | partial | failed | cancelled) HELD=true; note "job ${id}: $(value .state)"; return 0 ;;
        esac
        if [ "${SECONDS}" -ge "${end}" ]; then fail "job ${id} ended within ${2:-300} s" "${BODY}"; return 0; fi
        sleep 1
    done
}

# --- the sites ------------------------------------------------------------

# page <json>: an answer of the responder (tests/qa/responder.mjs), e.g.
#   page '{"path":"/late","body":"<p>late</p>","delay_ms":8000}'      also "never", "cut", "drip", "raw", "times", "host"
page() { [ "$(stack responder "${WORLD}" "$1")" = ok ] || { _bench "the responder refused $1"; return 1; }; }
pages_seen() { get "${PAGES}/__log"; }           # JSON: what the responder was asked
site_seen() { get "${SITE}/__kage/requests"; }   # JSON: what the fixture site was asked
hooks_seen() { get "${HOOKS}/__deliveries"; }    # JSON: the webhooks that came
# asked <path> [json]: how often the responder (or the log given) was asked for a path.
asked() { jq --arg path "$1" '[.[] | select((.url // .path) == $path)] | length' <<< "${2-$(pages_seen)}"; }
# serve <try-a.test .. try-f.test> <file.mjs> [arguments]: a server of the
# try's own, in the world, on port 80, 443 or 8080. It prints a line once it listens.
serve() {
    local name="$1" file="$2"
    shift 2
    chmod a+r "${file}"
    docker rm --force "qa3-${WORLD}-${name}" > /dev/null 2>&1
    docker run --detach --label qa3 --name "qa3-${WORLD}-${name}" --network "qa-${WORLD}_default" --network-alias "${name}" \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true --init --memory 256m \
        --volume "$(realpath "${file}"):/try.mjs:ro" --entrypoint node kage-browser-chromium:dev /try.mjs "$@" > /dev/null \
        || { _bench "${name} did not start"; return 1; }
    for _ in $(seq 1 60); do
        if [ -n "$(served "${name}")" ]; then return 0; fi
        sleep 0.5
    done
    _bench "${name} printed no line"
    return 1
}
served() { docker logs "qa3-${WORLD}-$1" 2>&1; }  # what that server printed

# --- what goes wrong ------------------------------------------------------

# svc stop|start|restart|kill|pause|unpause <service>: kage, browser-chromium,
# browser-firefox, postgres, proxy-a/b/c, fixture, responder, hooks, world.
# After `kill` nothing starts it again; `crash` is what the system would do.
svc() { dc "$@"; }
_container() { dc ps --all --quiet "$1" | head -n 1; }
_pid() { docker inspect --format '{{.State.Pid}}' "$(_container "$1")"; }
# crash <service> [signal]: its process dies by itself, and its restart policy works.
crash() { sudo kill "-${2:-KILL}" "$(_pid "$1")"; }
restarts() { docker inspect --format '{{.RestartCount}}' "$(_container "$1")"; }
healthy() { [ "$(docker inspect --format '{{.State.Health.Status}}' "$(_container "$1")")" = healthy ]; }
exit_code() { docker inspect --format '{{.State.ExitCode}}' "$(_container "$1")"; }
# cut_off <service> <other>, heal <service> <other>: no packet between the two.
cut_off() { _wire --insert "$@"; }
heal() { _wire --delete "$@"; }
_wire() {
    local pid address
    pid="$(_pid "$2")"
    for address in $(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(_container "$3")"); do
        sudo nsenter --target "${pid}" --net iptables "$1" OUTPUT --destination "${address}" --jump DROP
        sudo nsenter --target "${pid}" --net iptables "$1" INPUT --source "${address}" --jump DROP
    done
}
# keep_logs: the logs so far, before a container is made anew and they go.
keep_logs() {
    local to
    to="${OUT}/logs-before-$(date +%H%M%S)-${WORLD}"
    stack logs "${WORLD}" > /dev/null && cp --recursive "/out/qa/logs/${WORLD}" "${to}"
}
# setting <KAGE__SECTION__KEY=value | NAME=value ...>: for the next start of
# a service (a value for kage, or a variable of the compose files). Then
#   recreate kage
setting() {
    local pair file
    for pair in "$@"; do
        case "${pair}" in
        KAGE__*)
            file="$(run_dir)/overlay-9$(date +%s%N).yaml"
            jq --null-input --arg key "${pair%%=*}" --arg value "${pair#*=}" '{services: {kage: {environment: {($key): $value}}}}' > "${file}"
            ;;
        *) printf 'export %s=%q\n' "${pair%%=*}" "${pair#*=}" >> "$(run_dir)/env.sh" ;;
        esac
    done
}
# recreate <service ...>: made anew with the settings and images of now.
recreate() { keep_logs; dc up --detach --no-deps --force-recreate --wait --wait-timeout 300 "$@"; }
# release old|new: this world is of 2.2.1 or 3.0.0 from its next `dc up` on:
# compose files, images and shipped policies. Nothing is started or removed.
release() {
    local repo="${QA_REPO}" tag=dev
    if [ "$1" = old ]; then repo="${OLD}" tag=2.2.1; fi
    setting "repo=${repo}" "KAGE_IMAGE=kage:${tag}" "KAGE_BROWSER_CHROMIUM_IMAGE=kage-browser-chromium:${tag}" \
        "KAGE_BROWSER_FIREFOX_IMAGE=kage-browser-firefox:${tag}"
    cp "${repo}"/policies/*.yaml "$(policies)/"
}
# second define|start|wait|stop|kill: another server on this database,
# `kage2`. Then: SERVER=2 call ..., klog kage2, exit_code kage2.
second() { bash /scripts/qa/infra/lock/second.sh "${WORLD}" "$1"; }
# kage_alone <arguments>: the CLI by itself, without a world or a network;
# every KAGE__* variable and KAGE_CONFIG goes with it (files under /tmp or OUT).
kage_alone() { bash /scripts/qa/cli/k4.sh "$@"; }

# --- a stack that is typed (needs: outside) ---------------------------------

# outside [2.2.1]: from here on this shell is a new machine's, in an empty
# folder. What a document says is typed as it stands: the clone comes from a
# copy of the repository (v3.0.0 is the release that is tried), the images are
# there already, and Kage's outside services answer (outside/outside.mjs).
# Two things are not the operator's: `kage` trusts an authority of the
# bench's, and `docker compose` leaves out what would build or pull.
outside() {
    local tag="${1:-dev}"
    mkdir -p /target/qa/typed && cd /target/qa/typed || return 1
    case "${PATH}" in "${QA3}/outside/bin:"*) ;; *) PATH="${QA3}/outside/bin:${PATH}" ;; esac
    chmod +x "${QA3}/outside/bin/docker"
    export PATH KAGE_IMAGE="kage:${tag}-outside" KAGE_BROWSER_CHROMIUM_IMAGE="kage-browser-chromium:${tag}" \
        KAGE_BROWSER_FIREFOX_IMAGE="kage-browser-firefox:${tag}" \
        GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=url.file:///target/qa/kage.git.insteadOf \
        GIT_CONFIG_VALUE_0=https://github.com/Serpe-nt/Kage.git
}
# block <document> <text>: its first ```bash block that has the text, to be
# typed from a file (`exec` reads what is left of a script on stdin):
#   block README.md 'git clone' > one.sh; bash -ex one.sh
# A <placeholder> in it is a redirection to bash: put a value there first.
block() {
    awk -v text="$2" '{ sub(/\r$/, "") }
        /^ *```bash$/ { on = 1; held = ""; pad = index($0, "`") - 1; next }
        /^ *```$/ { if (on && index(held, text)) { printf "%s", held; found = 1; exit } on = 0; next }
        on { held = held (substr($0, 1, pad) ~ /^ *$/ ? substr($0, pad + 1) : $0) "\n" }
        END { exit !found }' "${QA_REPO}/$1" || { touch "${OUT}/.broken"; echo "BROKEN $1 has no block with: $2" >&2; return 1; }
}
# outside_says <json>: the answer of one of its hosts from now on (outside.mjs),
# e.g. '{"host":"ipinfo.io","status":503}'. outside_asked: its log, JSON lines.
outside_says() { [ "$(curl --silent --max-time 5 --data-binary "$1" http://11.0.0.53:8099/__set)" = ok ] || { _bench "the outside refused $1"; return 1; }; }
outside_asked() { cat /target/qa/outside/asked.log; }
# trust_browsers: the personas' browsers of a typed stack trust the bench's
# authority too, which an https page at level 2 or 3 needs. It starts both
# sidecars again. Call it once /readyz has answered 200.
trust_browsers() {
    local volume postgres rows engine folder database one
    volume="$(docker volume inspect kage_personas --format '{{.Mountpoint}}')" || return 1
    postgres="$(docker ps --quiet --filter label=com.docker.compose.project=kage --filter label=com.docker.compose.service=postgres)"
    rows="$(docker exec "${postgres}" psql --username kage --dbname kage --tuples-only --no-align \
        --command 'SELECT engine, profile_dir FROM personas WHERE retired_at IS NULL')"
    [ -n "${rows}" ] || { _bench "there is no persona whose browser could trust anybody"; return 1; }
    while IFS='|' read -r engine folder; do
        database="${volume}/${folder}/user-data"
        if [ "${engine}" = chromium ]; then database="${volume}/${folder}/home/.pki/nssdb"; fi
        sudo mkdir -p "${database}"
        sudo test -f "${database}/cert9.db" || sudo certutil -d "sql:${database}" -N --empty-password
        sudo certutil -d "sql:${database}" -A -t C,, -n qa3-outside -i /target/qa/outside/ca.pem || { _bench "no trust for ${engine}"; return 1; }
        sudo chown --recursive 65532:65532 "${volume}/${folder%%/*}"
        sudo chmod 700 "${database}"
    done <<< "${rows}"
    for one in browser-chromium browser-firefox; do
        docker restart "$(docker ps --quiet --filter label=com.docker.compose.project=kage --filter "label=com.docker.compose.service=${one}")" > /dev/null
    done
    until_true 90 "both sidecars are healthy again" _typed_healthy
}
_typed_healthy() { [ "$(docker ps --quiet --filter label=com.docker.compose.project=kage --filter health=healthy | wc -l)" -ge 4 ]; }
