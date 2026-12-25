#!/usr/bin/env bash
# fails-without.sh: the tests of the change fail with the launch plan as it
# was and pass with it as it is: the browser's, in both engines and five times
# over, and the plan's own.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"
plan="${root}/sidecar/packages/engine-chromium/src/launch-plan.ts"
mkdir -p measured
cp "${plan}" "${RUNNER_TEMP}/plan-now.ts"
trap 'cp "${RUNNER_TEMP}/plan-now.ts" "${plan}"' EXIT
cd sidecar
# tests NAME EXPECTED ONLY VITEST-ARGUMENT...: with `failed` one test at least
# has to fail, of those whose title has ONLY, and with `passed` none.
tests() {
    local name="$1" expected="$2" only="$3" out="${root}/measured/$1.json"
    shift 3
    rm -f "${out}"
    ./node_modules/.bin/vitest run --reporter=default --reporter=json --outputFile.json="${out}" "$@" || true
    node -e '
        const [, file, name, expected, only] = process.argv;
        const ran = JSON.parse(require("node:fs").readFileSync(file, "utf8")).testResults
          .flatMap((one) => one.assertionResults).filter(({ title }) => title.includes(only))
          .filter(({ status }) => status === "passed" || status === "failed");
        const failed = ran.filter(({ status }) => status === "failed");
        console.log(`${name}: ${ran.length - failed.length} passed, ${failed.length} failed`);
        for (const { title, failureMessages } of failed) {
          console.log(`  failed: ${title}\n    ${(failureMessages[0] ?? "").split("\n").slice(0, 12).join("\n    ")}`);
        }
        if (ran.length === 0 || (failed.length > 0) !== (expected === "failed")) {
          console.error(`expected: ${expected}`);
          process.exit(1);
        }' "${out}" "${name}" "${expected}" "${only}" | tee --append "${root}/measured/tests.txt"
}
browsers() {
    tests "$2" "$3" '(F506)' --project "parity-$1-*" --testNamePattern '\(F506\)'
}
unit() {
    tests "$1" "$2" '' --project rest packages/engine-chromium/src/index.test.ts
}
cp "${RUNNER_TEMP}/plan-before.ts" "${plan}"
browsers chromium chromium-before failed
unit plan-before failed
cp "${RUNNER_TEMP}/plan-now.ts" "${plan}"
unit plan-now passed
for round in 1 2 3 4 5; do
    browsers chromium "chromium-now-${round}" passed
    browsers firefox "firefox-now-${round}" passed
done
