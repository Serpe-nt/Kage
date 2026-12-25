#!/usr/bin/env bash
# held-window.sh ROUNDS: a visit whose link opens a tab that never answers
# (F280's test), with the hold of a new window (F507) and without it, on a
# quiet machine and on a busy one, by turns. measured/runs.jsonl has a line a
# run; `holds` are the milliseconds each window was held, -1000 where only the
# limit let it go.
set -uo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${root}/measured"
mkdir -p "${out}"
cd "${root}/sidecar" || exit 1
engine=packages/engine-chromium/src/engine.ts
hold=packages/engine-chromium/src/driver-opened.ts
node -e '
  const { readFileSync, writeFileSync } = require("node:fs");
  const file = process.argv[1];
  const before = readFileSync(file, "utf8");
  const after = before
    .replace("import type { Page } from", "import { appendFileSync } from \"node:fs\";\nimport type { Page } from")
    .replace("  return new Promise((resolve) => {\n    const longest = setTimeout(resolve, ms);",
      "  const began = Date.now();\n  const note = (took: number) => { appendFileSync(process.env[\"KAGE_HOLDS\"] ?? \"/dev/null\", `${String(took)}\\n`); };\n  return new Promise((resolve) => {\n    const longest = setTimeout(() => { note(-ms); resolve(); }, ms);")
    .replace("      clearTimeout(longest);\n", "      clearTimeout(longest);\n      note(Date.now() - began);\n");
  if (after.split("note(").length !== 3 + 0 || !after.includes("appendFileSync")) throw new Error("not patched");
  writeFileSync(file, after);
' "${hold}" || exit 1
cp "${engine}" "${RUNNER_TEMP}/with.ts"
sed '/^ *holdOpenedWindows(first);$/d' "${engine}" > "${RUNNER_TEMP}/without.ts"
if cmp --silent "${RUNNER_TEMP}/with.ts" "${RUNNER_TEMP}/without.ts"; then echo "error: the call was not taken out" >&2; exit 1; fi
busy=()
quiet() { [ "${#busy[@]}" = 0 ] || kill "${busy[@]}" 2> /dev/null; wait "${busy[@]}" 2> /dev/null; busy=(); }
for round in $(seq "$1"); do
    for load in quiet busy; do
        for variant in with without; do
            cp "${RUNNER_TEMP}/${variant}.ts" "${engine}"
            name="${load}-${variant}-${round}"
            if [ "${load}" = busy ]; then for _ in $(seq "$(nproc)"); do (while :; do :; done) & busy+=("$!"); done; fi
            : > "${out}/${name}.holds"
            KAGE_HOLDS="${out}/${name}.holds" timeout 300 ./node_modules/.bin/vitest run --reporter=json \
                --outputFile.json="${out}/${name}.json" --project 'parity-chromium-*' \
                --testNamePattern 'scrolls the page of a visit though such a tab opened' > "${out}/${name}.log" 2>&1
            quiet
            node -e '
              const { existsSync, readFileSync, appendFileSync } = require("node:fs");
              const [, out, name, load, variant] = process.argv;
              const ran = existsSync(`${out}/${name}.json`) ? JSON.parse(readFileSync(`${out}/${name}.json`, "utf8")).testResults
                .flatMap((one) => one.assertionResults).filter(({ status }) => status === "passed" || status === "failed") : [];
              const holds = readFileSync(`${out}/${name}.holds`, "utf8").trim().split("\n").filter(Boolean).map(Number);
              const line = JSON.stringify({ name, load, variant, status: ran[0]?.status ?? "none", ms: Math.round(ran[0]?.duration ?? 0), holds,
                failure: (ran[0]?.failureMessages?.[0] ?? "").split("\n")[0].slice(0, 160) });
              console.log(line);
              appendFileSync(`${out}/runs.jsonl`, `${line}\n`);
            ' "${out}" "${name}" "${load}" "${variant}"
            rm -f "${out}/${name}.json" "${out}/${name}.holds"
        done
    done
done
