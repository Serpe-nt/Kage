#!/usr/bin/env bash
# opened.sh now: the test of a window's size at once (F507) fails without the
# change and passes with it, five times over in Chrome and twice in Firefox.
# Beside it, what a hold of a fixed time comes to in place of the page's answer.
# opened.sh old: the same test in the checkout KAGE_ROOT, whatever comes of it.
# What the opener read, and how long window.open took, is in measured/.
set -euo pipefail
root="${KAGE_ROOT:-$(cd "$(dirname "$0")/../.." && pwd)}"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar"
# tests NAME EXPECTED ENGINE: with `failed` the test has to fail, with `passed`
# to pass, and with `either` to run. Every NAME is used once.
tests() {
    local name="$1" expected="$2" engine="$3"
    KAGE_PARITY_NOTES="${out}/${name}.jsonl" ./node_modules/.bin/vitest run --reporter=default \
        --reporter=json --outputFile.json="${out}/${name}.json" \
        --project "parity-${engine}-*" --testNamePattern '\(F507\)' || true
    node -e '
        const { existsSync, readFileSync } = require("node:fs");
        const [, out, name, expected] = process.argv;
        const ran = JSON.parse(readFileSync(`${out}/${name}.json`, "utf8")).testResults
          .flatMap((one) => one.assertionResults).filter(({ title }) => title.includes("(F507)"))
          .filter(({ status }) => status === "passed" || status === "failed");
        const failed = ran.filter(({ status }) => status === "failed");
        console.log(`${name}: ${ran.length - failed.length} passed, ${failed.length} failed`);
        for (const { failureMessages } of failed) {
          console.log(`  ${(failureMessages[0] ?? "").split("\n").slice(0, 6).join("\n  ")}`);
        }
        const notes = `${out}/${name}.jsonl`;
        for (const line of existsSync(notes) ? readFileSync(notes, "utf8").trim().split("\n") : []) {
          const { how, outer, inner, took } = JSON.parse(line);
          console.log(`  ${how}: outer ${outer.join("x")}, inner ${inner.join("x")}, ${took.toFixed(1)} ms`);
        }
        if (ran.length === 0 || (expected !== "either" && (failed.length > 0) !== (expected === "failed"))) {
          console.error(`expected: ${expected}`);
          process.exit(1);
        }' "${out}" "${name}" "${expected}" | tee --append "${out}/tests.txt"
}
if [ "$1" = old ]; then
    for round in 1 2 3; do tests "old-${round}" either chromium; done
    exit 0
fi
engine="packages/engine-chromium/src/engine.ts"
hold="packages/engine-chromium/src/driver-opened.ts"
cp "${engine}" "${RUNNER_TEMP}/engine.ts"
cp "${hold}" "${RUNNER_TEMP}/hold.ts"
as_it_is() {
    cp "${RUNNER_TEMP}/engine.ts" "${engine}"
    cp "${RUNNER_TEMP}/hold.ts" "${hold}"
}
trap as_it_is EXIT
status=0
# The change without its call in the engine.
sed -i '/^ *holdOpenedWindows(first);$/d' "${engine}"
if cmp --silent "${engine}" "${RUNNER_TEMP}/engine.ts"; then
    echo "error: the call was not taken out" >&2
    exit 1
fi
for round in 1 2 3; do tests "without-${round}" failed chromium || status=1; done
as_it_is
for ms in 0 50 250; do
    sed -i "s/return atMost(answered, LONGEST_HOLD_MS)/return atMost(new Promise(() => undefined), ${ms})/" "${hold}"
    if cmp --silent "${hold}" "${RUNNER_TEMP}/hold.ts"; then
        echo "error: the hold was not changed" >&2
        exit 1
    fi
    tests "hold-${ms}" either chromium || status=1
    as_it_is
done
for round in 1 2 3 4 5; do tests "now-${round}" passed chromium || status=1; done
for round in 1 2; do tests "firefox-${round}" passed firefox || status=1; done
exit "${status}"
