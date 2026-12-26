// without.mjs FILE: which tests failed without the change, and whether those that have to are among them.
import { readFileSync } from 'node:fs';

/** A part of the full name of each. */
const MUST_FAIL = [
  'clears what a browser of another container left',
  'never clears that of a browser that still runs',
  'waits for a browser that is about to end',
  'starts no second one on a profile, and says why',
  'closes a context an operation runs on, and one while another still opens',
  'ends a visit under way with its browser, and answers it',
  'the chromium sidecar told to stop by SIGTERM',
  'the chromium sidecar opens a persona whose container was replaced',
];

const ran = JSON.parse(readFileSync(process.argv[2], 'utf8')).testResults.flatMap(
  ({ name, message, assertionResults }) => {
    if (assertionResults.length === 0) console.log(`no test of ${name} ran: ${message}`);
    return assertionResults;
  },
);
for (const { status, fullName, failureMessages } of ran) {
  if (status === 'failed') console.log(`failed: ${fullName}\n    ${failureMessages[0]?.split('\n')[0]}`);
}
console.log(`${ran.filter(({ status }) => status === 'passed').length} passed`);
let wrong = 0;
for (const part of MUST_FAIL) {
  if (ran.filter(({ status, fullName }) => status === 'failed' && fullName.includes(part)).length !== 1) {
    wrong += 1;
    console.error(`did not fail: ${part}`);
  }
}
process.exitCode = wrong === 0 ? 0 : 1;
