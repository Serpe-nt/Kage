#!/usr/bin/env bash
# Records what the pinned Camoufox sends when a page's script asks for
# something with headers of its own: the CORS preflight and the request after
# it, when a preflight is spared or refused, and what a redirect changes.
# Writes it to tests/fixtures/http-preflight/firefox-<major>.json (spec §9,
# F32), which the tests of `kage-http` compare its own requests with.
#
#   scripts/capture-browser-preflight.sh
#
# Run it when the pinned browser moves. Everything stays on this machine:
# the sites are servers of the capture itself on loopback, and the browser
# reaches them through a local proxy that relays nothing else.
#
# Needs the pinned browser and Xvfb (`just setup-camoufox`), `certutil`
# (libnss3-tools), `openssl`, and a user that is not root.
set -euo pipefail
cd "$(dirname "$0")/.."

out_dir="tests/fixtures/http-preflight"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

(cd sidecar && pnpm run build > /dev/null)
node sidecar/packages/engine-firefox/dist/testing/capture-preflight-bin.js --out "${work}/capture.json"
major="$(node -p 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).browser_version.split(".")[0]' "${work}/capture.json")"
mkdir -p "${out_dir}"
cp "${work}/capture.json" "${out_dir}/firefox-${major}.json"

echo "==> ${out_dir}/firefox-${major}.json. Review its diff, then run:"
echo "    cargo test --package kage-http --test preflight"
