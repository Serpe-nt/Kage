#!/usr/bin/env bash
# The test of a form filled again (F512) fails without the setting in Chrome
# and passes with it, and passes in Firefox. What came of each is printed.
set -uo pipefail
cd "$(dirname "$0")/../../sidecar" || exit 1
plan=packages/engine-chromium/src/launch-plan.ts
status=0
run() { # NAME EXPECTED ENGINE
    ./node_modules/.bin/vitest run --reporter=json --outputFile.json="${RUNNER_TEMP}/$1.json" --project "parity-$3-*" --testNamePattern '\(F512\)' > "${RUNNER_TEMP}/$1.log" 2>&1
    node -e '
      const [, file, name, expected] = process.argv;
      const ran = JSON.parse(require("node:fs").readFileSync(file, "utf8")).testResults.flatMap((one) => one.assertionResults).filter(({ status }) => status === "passed" || status === "failed");
      console.log(name, ran.map(({ status, failureMessages }) => `${status} ${(failureMessages[0] ?? "").split("\n").slice(0, 24).join(" ").slice(0, 600)}`).join(" | "));
      process.exit(ran.length === 1 && ran[0].status === expected ? 0 : 1);' "${RUNNER_TEMP}/$1.json" "$1" "$2" || { echo "expected: $2"; status=1; }
}
cp "${plan}" "${RUNNER_TEMP}/plan.ts"
sed -i 's/autofill: { profile_enabled: false }/autofill: { profile_enabled: true }/' "${plan}"
cmp --silent "${plan}" "${RUNNER_TEMP}/plan.ts" && { echo "nothing was taken out"; exit 1; }
for round in 1 2 3; do run "without-${round}" failed chromium; done
cp "${RUNNER_TEMP}/plan.ts" "${plan}"
for round in 1 2 3 4 5; do run "with-${round}" passed chromium; done
for round in 1 2; do run "firefox-${round}" passed firefox; done
exit "${status}"
