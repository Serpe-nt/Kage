#!/usr/bin/env bash
# Runs the tries of a job one after another, each by itself: a log of its own,
# a time limit, the logs of its world beside it, and nothing left of it for
# the next. What came of it is in /out/qa3/NNN/result.json.
#
#   passed      it ended with 0
#   failed      it ended with 1, or a check of lib.sh did not hold
#   not met     it ended with 4: the moment it was after never came
#   timed out   it was stopped at its limit
#   bench       its world did not come up: the bench's fault until shown otherwise
#   broken      the script itself is at fault: another exit code, a command
#               that does not exist, a test that does not compile
set -uo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "only on a runner of GitHub's: this removes every container of the machine" >&2; exit 2; }
cd "$(dirname "$0")/../.." || exit 2
here="${PWD}"

# In the group whose packets stay on this machine (close.sh).
as_try() {
    sudo --preserve-env env "PATH=${PATH}" "HOME=${HOME}" \
        setpriv --reuid "$(id -u)" --regid qa3 --init-groups "$@"
}
header() { sed --quiet --regexp-extended "1,20s~^(#|//) $2: *(.*)$~\2~p" "$1" | tr -d '\r' | sed 's/ *$//' | head -n 1; }

# What the try left running, a browser for one, and everything Docker has,
# which is all the try's: the logs, then away with it.
clean() {
    sudo pkill -KILL -G qa3 || true
    local logs="$1/logs" run name id
    mkdir -p "${logs}"
    docker ps --quiet --filter status=paused | xargs --no-run-if-empty docker unpause > /dev/null
    for run in /target/qa/runs/*/env.sh; do
        [ -f "${run}" ] || continue
        name="$(basename "$(dirname "${run}")")"
        QA_REPO="${here}" timeout 120 bash tests/qa/stack.sh logs "${name}" > /dev/null 2>&1
        if [ -f "/target/qa/runs/${name}/admin.token" ]; then
            QA_REPO="${here}" QA_MAX_TIME=10 timeout 30 bash tests/qa/stack.sh call "${name}" GET /metrics \
                "$(cat "/target/qa/runs/${name}/admin.token")" > "/out/qa/logs/${name}/metrics.txt" 2>&1
        fi
    done
    cp --recursive /out/qa/logs/. "${logs}/"
    for id in $(docker ps --all --quiet --filter label=qa3) $(docker ps --all --quiet --filter label=org.testcontainers.managed-by=testcontainers); do
        docker logs "${id}" > "${logs}/$(docker inspect --format '{{.Name}}' "${id}" | tr -d /).log" 2>&1
    done
    # A stack that was typed (outside in lib.sh) is the project `kage`.
    for id in $(docker ps --all --quiet --filter label=com.docker.compose.project=kage); do
        docker logs "${id}" > "${logs}/typed-$(docker inspect --format '{{index .Config.Labels "com.docker.compose.service"}}' "${id}").log" 2>&1
    done
    if [ -f /target/qa/outside/asked.log ]; then
        cp /target/qa/outside/asked.log "${logs}/outside.log"
    fi
    docker ps --all --format '{{.Names}}: {{.Image}}, {{.Status}}' > "${logs}/containers.txt"
    docker ps --all --quiet | xargs --no-run-if-empty docker rm --force --volumes > /dev/null
    docker volume ls --quiet | xargs --no-run-if-empty docker volume rm --force > /dev/null
    docker network prune --force > /dev/null
    # Once nobody is left who could still ask.
    if [ -f /target/qa/outside/asked.log ]; then
        : > /target/qa/outside/asked.log
        curl --silent --output /dev/null --max-time 5 --request POST http://11.0.0.53:8099/__reset
    fi
    sudo rm -rf /target/qa/runs /target/qa/typed /out/qa/logs
    mkdir -p /target/qa/runs /out/qa/logs
}

for number in ${TRIES}; do
    file="$(ls "tests/qa3/${LANE}/${number}".{sh,rs,test.ts} 2> /dev/null | head -n 1)"
    out="/out/qa3/${number}"
    mkdir -p "${out}"
    limit="$(header "${file}" limit)"
    limit="${limit:-15m}"
    case "${KIND}" in
    stack)
        sed --in-place 's/\r$//' "${file}"
        command=(bash "${here}/${file}")
        ;;
    rust)
        crate="$(header "${file}" crate)"
        command=(cargo test --locked --offline --all-features --package "${crate}" --test "qa3_${number}" -- --nocapture)
        ;;
    sidecar)
        package="$(header "${file}" package)"
        command=(pnpm --dir sidecar exec vitest run --project rest "packages/${package}/src/qa3-${number}.test.ts")
        ;;
    esac
    echo "==> ${LANE} ${number} (at most ${limit}): $(header "${file}" try)"
    sudo iptables --zero DOCKER-USER
    begun="$(date +%s)"
    status=0
    if [ -f "${out}/.broken" ]; then
        cp "${out}/build.log" "${out}/try.log"
        status=101
    else
        LANE="${LANE}" TRY="${number}" OUT="${out}" HERE="${here}/tests/qa3/${LANE}" QA3="${here}/tests/qa3" QA_REPO="${here}" \
            as_try timeout --kill-after=30s "${limit}" "${command[@]}" < /dev/null > "${out}/try.log" 2>&1 || status=$?
    fi
    seconds=$(($(date +%s) - begun))

    if [ "${status}" -eq 124 ] || [ "${status}" -eq 137 ]; then state='timed out'
    elif [ -f "${out}/.bench" ] && [ "${status}" -ne 0 ]; then state=bench
    elif [ -f "${out}/.broken" ]; then state=broken
    elif [ "${status}" -eq 0 ] && [ ! -f "${out}/.failed" ]; then state=passed
    elif [ "${status}" -eq 0 ] || [ "${status}" -eq 1 ]; then state=failed
    # What cargo says of a test that failed.
    elif [ "${KIND}" = rust ] && [ "${status}" -eq 101 ]; then state=failed
    elif [ "${status}" -eq 4 ]; then state='not met'
    else state=broken
    fi
    held="$(grep --count --extended-regexp '^ *(PASS|ok [0-9]|CHECK [0-9]+ PASS|test .* ok$)' "${out}/try.log")"
    not="$(grep --count --extended-regexp '^ *(FAIL|not ok|CHECK [0-9]+ FAIL|test .* FAILED$)' "${out}/try.log")"
    jq --null-input --arg state "${state}" --argjson seconds "${seconds}" --argjson exit "${status}" \
        --arg lines "${held} held, ${not} not" --arg what "$(header "${file}" try)" --arg expect "$(header "${file}" expect)" \
        '{state: $state, seconds: $seconds, exit: $exit, lines: $lines, what: $what, expect: $expect}' > "${out}/result.json"

    # A line of the try's is never a command to the runner.
    echo "::group::${number}: ${state}, exit ${status}, ${seconds} s"
    tail --lines 400 "${out}/try.log" | sed 's/^\( *\)::/\1: :/; s/##\[/# #[/g'
    echo '::endgroup::'
    sudo iptables --list DOCKER-USER --verbose --numeric --exact > "${out}/dropped.txt"
    clean "${out}"
    echo "    ${state} after ${seconds} s; packets of containers that wanted out: $(awk '$3 == "DROP" { sum += $1 } END { print sum + 0 }' "${out}/dropped.txt")"
done
exit 0
