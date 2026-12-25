// without.mjs FILE: which tests failed without the change, and whether those that have to are among them.
import { readFileSync } from 'node:fs';

/** A part of the title of each, and how many tests have it. */
const MUST_FAIL = [
  ['take little memory for 100 MB unpacked', 1],
  ['longer as sent than the driver keeps', 1],
  ['are left out at 100 MB unpacked', 1],
  ['has a driver that bounds what it unpacks', 1],
  ['(F464)', 1],
  ['(F463)', 2],
  ['waits for no other, and none for it, once', 4],
];

const ran = JSON.parse(readFileSync(process.argv[2], 'utf8')).testResults.flatMap(
  ({ name, message, assertionResults }) => {
    if (assertionResults.length === 0) console.log(`no test of ${name} ran: ${message}`);
    return assertionResults;
  },
);
for (const { status, title } of ran) {
  if (status === 'failed') console.log(`failed: ${title}`);
}
console.log(`${ran.filter(({ status }) => status === 'passed').length} passed`);
let wrong = 0;
for (const [part, count] of MUST_FAIL) {
  const failed = ran.filter(({ status, title }) => status === 'failed' && title.includes(part));
  if (failed.length !== count) {
    wrong += 1;
    console.error(`${failed.length} of ${count} failed: ${part}`);
  }
}
process.exitCode = wrong === 0 ? 0 : 1;
