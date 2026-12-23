#!/usr/bin/env bash
# Records which assets in its cache the pinned Camoufox asks for again, and
# with which validators, on a second visit, after a restart and once more,
# and writes it to tests/fixtures/http-cache/firefox-<major>.json (spec §9,
# F26). The tests of `kage-http`'s asset cache replay the file.
#
#   scripts/capture-browser-cache.sh
#
# Run it when the pinned browser moves. Everything stays on this machine:
# the site is a server of the capture itself on loopback, and the browser
# reaches it through a local proxy that relays nothing else.
#
# Needs the pinned browser and Xvfb (`just setup-camoufox`), `certutil`
# (libnss3-tools), `openssl`, and a user that is not root.
set -euo pipefail
cd "$(dirname "$0")/.."

out_dir="tests/fixtures/http-cache"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

(cd sidecar && pnpm run build > /dev/null)
node sidecar/packages/engine-firefox/dist/testing/capture-cache-bin.js --out "${work}/capture.json"
major="$(node -p 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).browser_version.split(".")[0]' "${work}/capture.json")"
mkdir -p "${out_dir}"
cp "${work}/capture.json" "${out_dir}/firefox-${major}.json"

echo "==> ${out_dir}/firefox-${major}.json. Review its diff, then run:"
echo "    cargo test --package kage-http --lib asset_cache"
