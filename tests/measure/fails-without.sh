#!/usr/bin/env bash
# fails-without.sh: the tests of the change fail with the engine as it was,
# each of them, and pass with it as it is, in both engines.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
engine="${root}/sidecar/packages/engine-chromium/src/engine.ts"
mkdir -p measured
cp "${engine}" "${RUNNER_TEMP}/engine-now.ts"
trap 'cp "${RUNNER_TEMP}/engine-now.ts" "${engine}"' EXIT
cd sidecar
# tests ENGINE NAME EXPECTED
tests() {
    local out="${root}/measured/$2.json"
    ./node_modules/.bin/vitest run --project "parity-$1-*" --testNamePattern '\(F64\)' \
        --reporter=default --reporter=json --outputFile.json="${out}" || true
    node -e '
        const ran = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).testResults
          .flatMap((file) => file.assertionResults).filter(({ title }) => title.includes("(F64)"))
          .filter(({ status }) => status === "passed" || status === "failed");
        for (const { status, title } of ran) console.log(`${process.argv[2]}: ${status}: ${title}`);
        if (ran.length !== 2 || ran.some(({ status }) => status !== process.argv[3])) {
          console.error(`expected two tests, each ${process.argv[3]}`);
          process.exit(1);
        }' "${out}" "$2" "$3" | tee --append "${root}/measured/tests.txt"
}
cp "${RUNNER_TEMP}/engine-before.ts" "${engine}"
tests chromium chromium-before failed
cp "${RUNNER_TEMP}/engine-now.ts" "${engine}"
tests chromium chromium-now passed
tests firefox firefox-now passed
