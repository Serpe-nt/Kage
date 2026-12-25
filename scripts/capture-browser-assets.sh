#!/usr/bin/env bash
# Records what the pinned Camoufox sends for what a page's markup asks for
# (stylesheets, scripts, modules, images, fonts, the icon), on how many
# connections and in which order, and what a script asks another site for with a
# preflight, and writes it to
# tests/fixtures/http-assets/firefox-<major>.json (spec §9, F489).
#
#   scripts/capture-browser-assets.sh
#
# Run it when the pinned browser moves. Everything stays on this machine:
# the sites are servers of the capture itself on loopback, and the browser
# reaches them through a local proxy that relays nothing else.
#
# Needs the pinned browser and Xvfb (`just setup-camoufox`), `certutil`
# (libnss3-tools), `openssl`, and a user that is not root.
set -euo pipefail
cd "$(dirname "$0")/.."

out_dir="tests/fixtures/http-assets"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

(cd sidecar && pnpm run build > /dev/null)
node sidecar/packages/engine-firefox/dist/testing/capture-assets-bin.js --out "${work}/capture.json"
major="$(node -p 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).browser_version.split(".")[0]' "${work}/capture.json")"
mkdir -p "${out_dir}"
cp "${work}/capture.json" "${out_dir}/firefox-${major}.json"

echo "==> ${out_dir}/firefox-${major}.json. Review its diff."
