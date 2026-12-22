// Judges the report of the live browser self-test.
//
//   node check-browser-selftest.mjs <report json> <baseline directory> [--record]
//
// The report is the output of `kage selftest browser --json`. The check
// passes when the sidecar passed the self-test, no check carries an
// automation flag or an identity mismatch (a hard failure), every page
// could be read (a page the sidecar had to load twice counts as read, and
// the check says so; F95), and no check is worse than in the recorded baseline
// (`<baseline directory>/<engine>-<major>-live.json`). An engine and major
// without a baseline fail the check: record one first. A recording run of
// a major that has none yet is judged against the newest baseline of an
// older major of the same engine, when there is one: the browser that
// image ran, which the new one must not be worse than.
//
// `--record` writes the findings as the new baseline. What is written holds
// no address: the report names none, and anything that looks like one in
// what a page showed is replaced before it is stored.
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [reportFile, baselineDir, flag] = process.argv.slice(2);
if (!reportFile || !baselineDir || (flag !== undefined && flag !== "--record")) {
  console.error("usage: check-browser-selftest.mjs <report json> <baseline directory> [--record]");
  process.exit(2);
}

let report;
try {
  report = JSON.parse(readFileSync(reportFile, "utf8"));
} catch (error) {
  console.error(`error: no report (${error.message})`);
  process.exit(1);
}

const IPV4 = /(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.])/g;
const IPV6 = /\b(?:[0-9a-f]{1,4}:){3,7}[0-9a-f]{1,4}\b/gi;
// Four dotted numbers are an address, with one exception: the version of a
// reduced user agent, `Chrome/155.0.0.0`, is a name, a slash and a number
// followed by three zeros. The user agent is a value the baseline should keep.
const address = (found, offset, text) =>
  /^\d{1,3}\.0\.0\.0$/.test(found) && /[A-Za-z]\/$/.test(text.slice(0, offset))
    ? found
    : "[address]";
/** What a page showed, without anything that looks like an address. */
export const scrub = (text) =>
  typeof text === "string" ? text.replace(IPV4, address).replace(IPV6, "[address]") : text;

const RANK = { pass: 0, warn: 1, fail: 2 };
const problems = [];
const findings = report.findings ?? [];
const pages = report.pages ?? [];
const persona = report.persona ?? {};
const name = `${report.engine} ${persona.browser_version} on ${persona.claimed_os}`;

console.log(`    ${name}: ${report.score === null ? "no score" : `score ${report.score} of 100`}, threshold ${report.min_score}`);
for (const page of pages) {
  // A sidecar of 1.6.0 says how many times it loaded the page: twice when
  // the first navigation failed (F95). An older one loaded every page once.
  const attempts = page.attempts ?? 1;
  const loads = attempts > 1 ? `, loaded on attempt ${attempts}` : "";
  console.log(
    `      page ${page.id} (${page.kind}): ${page.status}, HTTP ${page.http_status ?? "-"}${loads}`,
  );
  if (page.status !== "ok") {
    problems.push(`page ${page.id} is ${page.status}: the verdict would rest on fewer checks`);
  }
}
for (const finding of findings) {
  const label = finding.status === "fail" && finding.hard ? "FAIL" : finding.status;
  console.log(`      ${finding.page}/${finding.check}: ${label} (${scrub(finding.observed) ?? "-"})`);
  if (finding.status === "fail" && finding.hard) {
    problems.push(`${finding.page}/${finding.check} failed: ${scrub(finding.observed) ?? "-"}`);
  }
}
if (findings.length === 0) {
  problems.push("the report holds no finding");
}
if (report.passed !== true) {
  problems.push("the sidecar did not pass the self-test");
}

const major = String(persona.browser_major ?? "unknown");
const baselineFile = join(baselineDir, `${report.engine}-${major}-live.json`);
/** The newest baseline of an older major of this engine, for a new major's first run. */
const previousBaseline = () => {
  const own = new RegExp(`^${report.engine}-(\\d+)-live\\.json$`);
  const older = (existsSync(baselineDir) ? readdirSync(baselineDir) : [])
    .map((file) => [file, Number(own.exec(file)?.[1])])
    .filter(([, found]) => Number.isInteger(found) && found < Number(major))
    .sort((a, b) => b[1] - a[1]);
  return older.length > 0 ? join(baselineDir, older[0][0]) : null;
};
const compareWith = existsSync(baselineFile)
  ? baselineFile
  : flag === "--record"
    ? previousBaseline()
    : null;
if (compareWith !== null) {
  const baseline = JSON.parse(readFileSync(compareWith, "utf8"));
  if (compareWith !== baselineFile) {
    console.log(`    no baseline of ${report.engine} ${major} yet: judged against the previous major's, ${compareWith}`);
  }
  const before = new Map(
    baseline.findings.map((finding) => [`${finding.page}/${finding.check}`, finding.status]),
  );
  for (const finding of findings) {
    const key = `${finding.page}/${finding.check}`;
    const was = before.get(key);
    // A check that could not be read on either side says nothing.
    if (was in RANK && finding.status in RANK && RANK[finding.status] > RANK[was]) {
      problems.push(`${key} was ${was} in the baseline of ${baseline.recorded} and is ${finding.status} now`);
    }
  }
  for (const key of before.keys()) {
    if (!findings.some((finding) => `${finding.page}/${finding.check}` === key)) {
      problems.push(`${key} is in the baseline of ${baseline.recorded} and was not checked now`);
    }
  }
  console.log(`    compared with the baseline of ${baseline.recorded} (${before.size} checks)`);
} else if (flag === "--record") {
  console.log(`    no baseline yet (${baselineFile}); this run records it when it passes`);
} else {
  // Without a baseline nothing says what this browser showed when it was
  // last looked at: a run that only got worse would pass.
  problems.push(
    `there is no baseline for ${report.engine} ${major} (${baselineFile}): look at the findings above, then run the live suite once with KAGE_LIVE_RECORD=1 (KAGE_LIVE_ENGINES=${report.engine} records this engine alone) and commit the file it writes`,
  );
}

if (flag === "--record") {
  if (problems.length > 0) {
    console.error("error: a failing run is not recorded as the baseline");
  } else {
    mkdirSync(baselineDir, { recursive: true });
    const document = {
      engine: report.engine,
      browser_version: persona.browser_version,
      claimed_os: persona.claimed_os,
      recorded: new Date().toISOString().slice(0, 10),
      score: report.score,
      min_score: report.min_score,
      pages: pages.map((page) => ({ id: page.id, kind: page.kind, url: page.url })),
      findings: findings.map((finding) => ({
        page: finding.page,
        check: finding.check,
        status: finding.status,
        hard: finding.hard,
        weight: finding.weight,
        observed: scrub(finding.observed),
        expected: scrub(finding.expected),
      })),
    };
    writeFileSync(baselineFile, `${JSON.stringify(document, null, 2)}\n`);
    console.log(`    recorded ${baselineFile}`);
  }
}

if (problems.length > 0) {
  for (const problem of problems) {
    console.error(`error: ${problem}`);
  }
  process.exit(1);
}
console.log("    the browser self-test passed: no automation flag, the identity is coherent");
