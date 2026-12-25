#!/usr/bin/env bash
# Closes the world: from here on nothing a try starts leaves this machine,
# and the runner keeps its own connection to GitHub, without which the job
# would be lost (tests/qa/stack.sh fw-on would take it too).
#
# - No container has a way out (DOCKER-USER), and Docker's resolver has
#   nobody to ask about a name it does not know.
# - A try runs in the group qa3 (as_try in run.sh), whose packets go no
#   further than this machine and its containers.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "only on a runner of GitHub's: this takes the machine over" >&2; exit 2; }

# An address of the documentation's own network (RFC 5737): nobody is there.
resolver=192.0.2.53
# Or, with `needs: outside`, our own: an address of a public range on this
# machine, where outside.mjs is every name there is.
outside=''
case " ${NEEDS:-} " in *' outside '*) outside=11.0.0.53 ;; esac
if [ -n "${outside}" ]; then
    sudo ip address add "${outside}/32" dev lo
    sudo systemd-run --quiet --unit qa3-outside --property=Restart=always "$(command -v node)" "${PWD}/tests/qa3/outside/outside.mjs" \
        "${outside}" /target/qa/outside /target/qa/outside/asked.log
fi
config=/etc/docker/daemon.json
daemon="$(sudo cat "${config}" 2> /dev/null || echo '{}')"
jq --arg resolver "${outside:-${resolver}}" '.dns = [$resolver]' <<< "${daemon}" | sudo tee "${config}" > /dev/null
sudo systemctl restart docker

out="$(ip -4 route show default | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -n 1)"
[ -n "${out}" ] || { echo "::error::no way out was found to close" >&2; exit 1; }
sudo groupadd --force qa3
# Closed is every way but to this machine and its containers, whatever the
# interface: a runner can have more than the one of its default route.
sudo iptables --insert DOCKER-USER --jump DROP
for bridge in docker0 br-+; do sudo iptables --insert DOCKER-USER --out-interface "${bridge}" --jump RETURN; done
sudo iptables --insert DOCKER-USER --destination "${resolver}" --jump REJECT
sudo iptables --insert OUTPUT --destination "${resolver}" --jump REJECT
for tables in iptables ip6tables; do
    sudo "${tables}" --insert OUTPUT --match owner --gid-owner qa3 --jump DROP
    for inside in lo docker0 br-+; do
        sudo "${tables}" --insert OUTPUT --out-interface "${inside}" --match owner --gid-owner qa3 --jump ACCEPT
    done
    # The machine's own resolver would ask on its behalf.
    for protocol in udp tcp; do
        sudo "${tables}" --insert OUTPUT --protocol "${protocol}" --dport 53 --match owner --gid-owner qa3 --jump REJECT
    done
done

# Some runners have a relay of their own to GitHub on this machine: a name of
# GitHub's is an address of loopback there, which a try is let through to.
# Seen on 2026-12-25: api.github.com was 127.0.0.2 on two of the machines.
# So is whatever serves the web on loopback before the first try has begun.
relays="$({
    getent ahostsv4 api.github.com github.com codeload.github.com | awk '$1 ~ /^127\./ { print $1 }'
    ss --no-header --listening --tcp --numeric | awk '$4 ~ /^127\..*:(80|443)$/ { sub(/:[0-9]+$/, "", $4); print $4 }'
} | sort --unique || true)"
for relay in ${relays}; do
    echo "a relay to GitHub on this machine, closed to the tries: ${relay}"
    sudo iptables --insert OUTPUT --protocol tcp --match multiport --dports 80,443 --destination "${relay}" --match owner --gid-owner qa3 --jump REJECT
done

# Closed? Shown at an address of GitHub's that is not this machine's, and at
# each relay: both answered the runner itself.
github=''
name=''
for name in api.github.com github.com codeload.github.com; do
    github="$(getent ahostsv4 "${name}" | awk '$1 !~ /^127\./ { print $1; exit }' || true)"
    [ -z "${github}" ] || break
done
[ -n "${github}" ] || { echo "::error::no address of GitHub's outside this machine is known, so nothing can be shown" >&2; exit 1; }
reached() { # NAME ADDRESS: whether a try gets an answer there
    sudo setpriv --reuid "$(id -u)" --regid qa3 --init-groups \
        curl --silent --output /dev/null --max-time 5 --resolve "$1:443:$2" "https://$1"
}
proof="${name}=${github}"
for relay in ${relays}; do proof="${proof} api.github.com=${relay}"; done
for one in ${proof}; do
    if reached "${one%%=*}" "${one#*=}"; then
        echo "::error::a try could reach the network" >&2
        ip route get "${one#*=}" >&2
        ip -4 route show >&2
        sudo iptables --list OUTPUT --verbose --numeric >&2
        exit 1
    fi
done
if [ "${KIND}" = stack ] && docker run --rm --entrypoint node kage-browser-chromium:dev --eval \
    "const s = require('node:net').connect(443, '${github}', () => process.exit(0)); s.on('error', () => process.exit(1)); setTimeout(() => process.exit(1), 5000)"; then
    echo "::error::a container could reach the network" >&2
    exit 1
fi
if [ -n "${outside}" ]; then
    docker network create qa3-proof > /dev/null
    docker run --rm --network qa3-proof --entrypoint node kage-browser-chromium:dev --eval \
        "fetch('http://api.ipify.org/').then((r) => r.text()).then((t) => console.log('the outside answers', t.trim()), (e) => { console.error(e); process.exit(1); })" \
        || { echo "::error::the outside does not answer" >&2; sudo journalctl --unit qa3-outside --no-pager | tail -n 20; exit 1; }
    docker network rm qa3-proof > /dev/null
fi
curl --silent --fail --output /dev/null --max-time 20 https://api.github.com/zen || echo "::warning::the runner itself did not reach GitHub just now"
echo "the world is closed (the default way out was ${out})"
