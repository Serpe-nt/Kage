#!/usr/bin/env bash
# reference.sh OUT DESKTOP cases ROUND | clicks COUNT
#
# The pinned Chrome as a person has it, with no driver and no debugging port,
# clicked by xdotool. DESKTOP: `managed`, a window manager as on a person's
# desktop, or `bare`, the display as Kage has it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$1" desktop="$2" what="$3" number="$4"
core="${here}/../../sidecar/packages/engine-core/dist/index.js"
export DISPLAY=:83
port=8790 x=300 width=1920 height=1080
started=()
work="$(mktemp --directory)"
chrome="" profile=""
stop() {
    local pid
    [ -z "${chrome}" ] || kill -KILL "${chrome}" 2> /dev/null || true
    for pid in "${started[@]}"; do kill "${pid}" 2> /dev/null || true; done
    wait || true
    rm -rf "${work}"
}
trap stop EXIT

Xvfb "${DISPLAY}" -screen 0 "${width}x${height}x24" -nolisten tcp -noreset > /dev/null 2>&1 &
started+=("$!")
sleep 2
if [ "${desktop}" = managed ]; then
    openbox > /dev/null 2>&1 &
else
    node "${here}/desk.mjs" "${DISPLAY}" "${core}" &
fi
started+=("$!")
node "${here}/serve.mjs" "${port}" "${out}" "reference ${desktop}" &
started+=("$!")
sleep 1

windows() { xdotool search --onlyvisible --name "$1" 2> /dev/null || true; }
front() {
    local window
    window="$(windows "$1" | tail -n 1)"
    if [ -z "${window}" ]; then echo "no window named $1" >&2; return 0; fi
    if [ "${desktop}" = managed ]; then
        timeout 5 xdotool windowactivate --sync "${window}" || true
    else
        xdotool windowraise "${window}" windowfocus "${window}" || true
    fi
}
top=0
click() {
    local y
    case "$1" in nothing) y=45 ;; tab) y=155 ;; window) y=265 ;; self) y=375 ;; esac
    y=$((top + y))
    xdotool mousemove $((x - 40)) $((y - 15))
    sleep 0.1
    xdotool mousemove "${x}" "${y}"
    sleep 0.15
    xdotool mousedown 1
    sleep 0.09
    xdotool mouseup 1
}
# Starts a browser on the page of a run, and waits until the page is there.
start() {
    local try
    profile="$(mktemp --directory --tmpdir="${work}")"
    /opt/google/chrome/chrome --user-data-dir="${profile}" --no-first-run \
        --no-default-browser-check --password-store=basic --window-position=0,32 \
        --window-size="${width},$((height - 32))" \
        "http://127.0.0.1:${port}/?run=$1" > /dev/null 2>&1 &
    chrome="$!"
    top=""
    for try in $(seq 100); do
        top="$(curl --silent "http://127.0.0.1:${port}/top?run=$1" || true)"
        [ -z "${top}" ] || break
        sleep 0.2
    done
    if [ -z "${top}" ]; then echo "$1: the page did not come" >&2; top=119; fi
    # The first window of a display without a manager is given the focus, as Kage does.
    [ "${desktop}" = managed ] || front '^focus'
    sleep 1.5
}
end() {
    # At once: a browser that closes its windows tells the page so.
    kill -KILL "${chrome}" 2> /dev/null || true
    wait "${chrome}" 2> /dev/null || true
    chrome=""
    rm -rf "${profile}" || true
}

if [ "${what}" = clicks ]; then
    start "many.nothing.stay.${desktop}"
    for _ in $(seq "${number}"); do
        click nothing
        sleep 0.4
    done
    sleep 2
    end
    exit 0
fi

one() {
    local first="$1" kind="$2" back="$3"
    start "${first}.${kind}.${back}.${number}"
    if [ "${first}" = clicked ]; then
        click nothing
        sleep 1
    fi
    [ "${kind}" = none ] || click "${kind}"
    sleep 1.5
    case "${kind}.${back}" in
        tab.switch) xdotool key ctrl+shift+Tab ;;
        tab.close) xdotool key ctrl+w ;;
        window.switch) front '^focus' ;;
        window.close)
            [ "${desktop}" = managed ] || front '^opened'
            xdotool key ctrl+w
            ;;
        self.stay)
            sleep 1
            click nothing
            ;;
    esac
    sleep 1.5
    end
}
for first in fresh clicked; do
    for kind in none nothing self; do one "${first}" "${kind}" stay; done
    for kind in tab window; do
        for back in stay switch close; do one "${first}" "${kind}" "${back}"; done
    done
done
