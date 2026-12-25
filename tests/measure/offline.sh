#!/usr/bin/env bash
# offline.sh COMMAND...: runs the command as this user in a network of its
# own, from which nothing leaves this machine: loopback, and a cable with
# nobody at its other end, so that a browser takes itself for online. What
# goes into the cable went around the proxy; it is counted, and lost.
set -euo pipefail
if [ "${1:-}" != --inside ]; then
    exec sudo --preserve-env env "PATH=${PATH}" "HOME=${HOME}" \
        unshare --net -- "$(realpath "$0")" --inside "$(id -u)" "$(id -g)" "$@"
fi
uid="$2"
gid="$3"
shift 3
sysctl --quiet --write net.ipv6.conf.all.disable_ipv6=1 net.ipv6.conf.default.disable_ipv6=1
ip link set lo up
ip link add out0 type veth peer name out1
ip address add 192.0.2.2/24 dev out0
ip link set out0 up
ip link set out1 up
ip route add default via 192.0.2.1
up="$(ip -oneline link show up | awk -F': ' '{ sub(/@.*/, "", $2); print $2 }' | sort | xargs)"
if [ "${up}" != "lo out0 out1" ]; then
    echo "error: this network has more than it should: ${up}" >&2
    exit 1
fi
status=0
setpriv --reuid "${uid}" --regid "${gid}" --init-groups -- "$@" || status=$?
around="$(awk '$1 == "out0:" { print $11 }' /proc/net/dev)"
echo "packets that went around the proxy, and nowhere: ${around}"
exit "${status}"
