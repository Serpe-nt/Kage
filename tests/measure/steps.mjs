// steps.mjs DIR NAME EXPECTED GROUP ENGINE: what one run of the tests came to; ends with 1 where it was not EXPECTED.
import { existsSync, readFileSync } from 'node:fs';

const [, , out, name, expected, group, engine] = process.argv;
// How many tests there are, and which have to fail without the changes, each
// for itself. The others hold what went well before as well: read, not judged.
const { count, fail } = {
  waits: {
    count: 6,
    fail: [
      'waits for a veil',
      'presses nothing where',
      ...(engine === 'firefox' ? ['goes back to the flow’s page from a tab'] : []),
    ],
  },
  fields: {
    count: 9,
    fail: [
      'counts only what',
      'clicks the option in a list',
      'says why where the option',
      'says so where a field takes no text',
      'takes no right letter back',
      engine === 'firefox' ? 'types a date and a time' : 'goes on after a click on a colour',
    ],
  },
}[group];
const ran = JSON.parse(readFileSync(`${out}/${name}.json`, 'utf8'))
  .testResults.flatMap((file) => file.assertionResults)
  .filter(({ status }) => status === 'passed' || status === 'failed');
const failed = ran.filter(({ status }) => status === 'failed');
console.log(`== ${name}: ${ran.length - failed.length} passed, ${failed.length} failed`);
for (const { status, title, failureMessages } of ran) {
  console.log(`  ${status}: ${title}`);
  if (status === 'failed') {
    console.log(`    ${(failureMessages[0] ?? '').split('\n').slice(0, 14).join('\n    ')}`);
  }
}
const notes = `${out}/${name}.jsonl`;
for (const line of existsSync(notes) ? readFileSync(notes, 'utf8').trim().split('\n') : []) {
  console.log(`  ${line}`);
}
const missing = fail.filter((start) => !failed.some(({ title }) => title.startsWith(start)));
if (ran.length !== count || (expected === 'passed' ? failed.length > 0 : missing.length > 0)) {
  console.error(`expected: ${expected}, of ${count} tests; not failed: ${missing.join('; ')}`);
  process.exit(1);
}
