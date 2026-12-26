// again.mjs DIR NAME EXPECTED: what one run of the tests came to; ends with 1 where it was not EXPECTED.
import { existsSync, readFileSync } from 'node:fs';

const [, , out, name, expected] = process.argv;
const ran = JSON.parse(readFileSync(`${out}/${name}.json`, 'utf8'))
  .testResults.flatMap((file) => file.assertionResults)
  .filter(({ fullName }) => fullName.includes('(F531)'))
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
// Without the change the first has to fail; the others are read, not judged.
const right =
  expected === 'passed'
    ? failed.length === 0
    : expected === 'either' || failed.some(({ title }) => title.startsWith('hears nothing'));
if (ran.length !== 3 || !right) {
  console.error(`expected: ${expected}, of 3 tests`);
  process.exit(1);
}
