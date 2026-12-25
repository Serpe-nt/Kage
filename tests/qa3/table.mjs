// One table of what came of the tries.
//
//   TRIES="001 002" node tests/qa3/table.mjs <folder with NNN/result.json>
//
// Fails when a try has no result, did not get its world or did not end as
// its `expect:` says (the bench's own tries have one): then the bench is at
// fault. A try that failed is a result.
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

const folder = process.argv[2];
const rows = (process.env.TRIES ?? '').split(' ').filter(Boolean).map((number) => {
  const file = join(folder, number, 'result.json');
  if (!existsSync(file)) return { number, state: 'no result', seconds: '', lines: '', what: 'its job ended before it' };
  return { number, ...JSON.parse(readFileSync(file, 'utf8')) };
});
const broken = rows.filter((row) => ['no result', 'bench'].includes(row.state) || (row.expect && row.expect !== row.state));

const columns = [
  ['try', (row) => row.number],
  ['result', (row) => row.state],
  ['seconds', (row) => String(row.seconds)],
  ['checks', (row) => row.lines],
  ['what', (row) => row.what],
];
const cells = rows.map((row) => columns.map(([, cell]) => cell(row)));
const widths = columns.map(([name], index) => Math.max(name.length, ...cells.map((line) => line[index].length)));
const text = [columns.map(([name]) => name), ...cells].map((line) => line.map((cell, index) => cell.padEnd(widths[index])).join('  ').trimEnd());
console.log(text.join('\n'));
const count = (state) => rows.filter((row) => row.state === state).length;
const states = [...new Set(rows.map((row) => row.state))].map((state) => `${String(count(state))} ${state}`).join(', ');
console.log(`\n${String(rows.length)} tries: ${states}`);
if (process.env.GITHUB_STEP_SUMMARY) {
  const markdown = (line) => `| ${line.map((cell) => cell.replaceAll('|', '\\|')).join(' | ')} |\n`;
  appendFileSync(process.env.GITHUB_STEP_SUMMARY, markdown(columns.map(([name]) => name)) + markdown(columns.map(() => '---')) + cells.map(markdown).join('') + `\n${states}\n`);
}
for (const row of broken) console.log(`::error::${row.number}: ${row.state}${row.expect ? `, and it is there to be: ${row.expect}` : ''}`);
if (broken.length > 0) process.exit(1);
