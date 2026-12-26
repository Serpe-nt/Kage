// scroll.mjs DIR NAME EXPECTED ENGINE: what one run of the tests came to; ends with 1 where it was not EXPECTED.
import { existsSync, readFileSync } from 'node:fs';

const [, , out, name, expected, engine] = process.argv;
const ran = JSON.parse(readFileSync(`${out}/${name}.json`, 'utf8'))
  .testResults.flatMap((file) => file.assertionResults)
  .filter(({ fullName }) => /\((F530|F573)\)/.test(fullName))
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
// Without the changes these have to fail, each for itself. The others hold what
// a visit and a click did before as well: they are read, not judged.
const firefox = engine === 'firefox';
const FAIL_WITHOUT = [
  'goes up to a place',
  'scrolls the box',
  'goes on past boxes',
  ...(firefox ? ['ends the driver’s click'] : []),
];
const tests = firefox ? 6 : 4;
const right =
  expected === 'passed'
    ? failed.length === 0
    : FAIL_WITHOUT.every((start) => failed.some(({ title }) => title.startsWith(start)));
if (ran.length !== tests || !right) {
  console.error(`expected: ${expected}, of ${tests} tests`);
  process.exit(1);
}
