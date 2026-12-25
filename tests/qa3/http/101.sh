#!/usr/bin/env bash
# try: the declared list's file is cut to nothing, and the operator runs `kage proxy retire`
# limit: 25m
#
# From the documents: "Left out unless named by id: everything when the list is
# empty" (docs/01-spec.md 7.3, `kage proxy retire`), and "An empty list retires
# nothing (`provider_list_suspect`): a file that was just truncated looks the
# same" (docs/runbooks/proxies.md). So with an emptied file the command may
# propose nothing by itself, and a count given to --confirm is refused.
set -uo pipefail
source "${QA3}/lib.sh"

# The list's folder is outside OUT (it holds the world's logins). A folder is
# mounted, not a file, so that a file renamed into place is seen.
TMP="$(mktemp --directory /tmp/qa3-101.XXXXXX)"
mkdir "${TMP}/list"
chmod 755 "${TMP}" "${TMP}/list"
trap 'rm -rf "${TMP}"' EXIT
put() { # the whole file, in one rename; what it holds comes on stdin
    cat > "${TMP}/list/.new"
    chmod 644 "${TMP}/list/.new"
    mv "${TMP}/list/.new" "${TMP}/list/proxies.txt"
}
good() {
    echo "proxies:"
    local x
    for x in a b c; do
        echo "  - {host: proxy-${x}, port: 3128, username: provider-${x}, password: e2e-only-${x}, country: DE}"
    done
}
good | put
cat > "${TMP}/overlay.yaml" <<EOF
services:
  kage:
    environment:
      KAGE__PROXIES__STATIC_LIST: ""
      KAGE__PROXIES__STATIC_LIST_FILE: /etc/kage/list/proxies.txt
    volumes:
      - ${TMP}/list:/etc/kage/list:ro
EOF

# At debug kage_proxy says each sync, which is what the try waits for.
up "--overlay=${TMP}/overlay.yaml" KAGE__PROXIES__SYNC_INTERVAL=15s KAGE__PERSONAS__SWEEP_INTERVAL=15s \
    RUST_LOG=info,kage_proxy=debug || exit 3

live() { sql "SELECT count(*) FROM proxies WHERE retired_at IS NULL"; }
personas() { sql "SELECT coalesce(string_agg(id::text, ',' ORDER BY id), '') FROM personas WHERE retired_at IS NULL"; }
suspects() { klog kage | grep -c '"alert":"provider_list_suspect"'; }
syncs() { klog kage | grep -c 'proxy pool synced with the provider'; }
more_syncs() { [ "$(syncs)" -ge "${WANTED}" ]; }
wait_syncs() { WANTED=$(($(syncs) + $1)); must until_true 120 "$1 more syncs of the server" more_syncs; }
# proposed: what `kage proxy retire` shows. It changes nothing without --confirm.
proposed() {
    SHOWN="$(cli proxy retire --json 2> /dev/null)"
    note "$1: kage proxy retire says $(jq -c '{provider, proposed: (.proxies | length), with_a_persona: ([.proxies[] | select(.persona != null)] | length), why: ([.proxies[].why] | unique), left_out}' <<< "${SHOWN}")"
}
offered() { jq '.proxies | length' <<< "${SHOWN}"; }

must equal "control: the file's three proxies are live" "$(live)" 3
BEFORE="$(personas)"
must equal "control: each has a persona" "$(tr ',' '\n' <<< "${BEFORE}" | grep -c .)" 3
wait_syncs 1
proposed "the whole list"
must equal "control: with the whole list nothing is proposed" "$(offered)" 0

echo "==> a file that holds only a comment"
echo '# nothing here' | put
wait_syncs 2
proposed "only a comment"
equal "only a comment: nothing is proposed" "$(offered)" 0
equal "only a comment: the server retired nothing" "$(live) $(personas)" "3 ${BEFORE}"

echo "==> a file of one empty line"
echo | put
wait_syncs 2
proposed "one empty line"
equal "one empty line: nothing is proposed" "$(offered)" 0
equal "one empty line: the server retired nothing" "$(live) $(personas)" "3 ${BEFORE}"

echo "==> a file cut to nothing"
: | put
wait_syncs 4
equal "cut to nothing: the server calls the list suspect" "$([ "$(suspects)" -ge 1 ] && echo yes)" yes
equal "cut to nothing: the server retired nothing after four syncs" "$(live) $(personas)" "3 ${BEFORE}"
note "kage proxy list --sync says: $(cli proxy list --sync --json 2> /dev/null | jq -c '.sync' 2> /dev/null | head -c 400)"
proposed "cut to nothing"
MANY="$(offered)"
equal "cut to nothing: nothing is proposed" "${MANY}" 0

echo "==> the operator confirms the number that is shown"
if [ "${MANY:-0}" -gt 0 ]; then WANT="${MANY}"; else WANT=3; fi
cli proxy retire --confirm "${WANT}" --json > /dev/null 2>&1
note "kage proxy retire --confirm ${WANT} ended with $?"
equal "confirmed: no proxy was retired on the word of an empty list" "$(live)" 3
sleep 40 # two sweeps of the personas
equal "confirmed: every persona is still there" "$(personas)" "${BEFORE}"

echo "==> the file is mended"
good | put
wait_syncs 2
all_back() { [ "$(live)" = 3 ] && [ "$(personas | tr ',' '\n' | grep -c .)" = 3 ]; }
until_true 180 "three proxies with a persona each" all_back
equal "mended: they are the personas from before" "$(personas)" "${BEFORE}"
finish
