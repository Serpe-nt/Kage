// seen.mjs DIR NAME EXPECTED: what one run of the tests came to; ends with 1 where it was not EXPECTED.
import { existsSync, readFileSync } from 'node:fs';

const [, , out, name, expected] = process.argv;
const ran = JSON.parse(readFileSync(`${out}/${name}.json`, 'utf8'))
  .testResults.flatMap((file) => file.assertionResults)
  .filter(({ fullName }) => fullName.includes('(F526, F527)'))
  .filter(({ status }) => status === 'passed' || status === 'failed');
const failed = ran.filter(({ status }) => status === 'failed');
console.log(`== ${name}: ${ran.length - failed.length} passed, ${failed.length} failed`);
for (const { status, title, failureMessages } of ran) {
  console.log(`  ${status}: ${title}`);
  if (status === 'failed') {
    console.log(`    ${(failureMessages[0] ?? '').split('\n').slice(0, 4).join('\n    ')}`);
  }
}
const notes = `${out}/${name}.jsonl`;
for (const line of existsSync(notes) ? readFileSync(notes, 'utf8').trim().split('\n') : []) {
  console.log(`  ${line}`);
}
// Without the change these three have to fail, each for itself. The other two
// hold what a hand could press before as well: they are read, not judged.
const FAIL_WITHOUT = ['brings an element out', 'waits for a veil', 'presses nothing where'];
const right =
  expected === 'passed'
    ? failed.length === 0
    : FAIL_WITHOUT.every((start) => failed.some(({ title }) => title.startsWith(start)));
if (ran.length !== 5 || !right) {
  console.error(`expected: ${expected}, of 5 tests`);
  process.exit(1);
}
