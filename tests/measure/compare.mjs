// compare.mjs FILE: what a page heard from the `Tab` that left it until it had the keys again, kind by kind.
import { readFileSync } from 'node:fs';

const rows = readFileSync(process.argv[2], 'utf8')
  .split('\n')
  .filter((line) => line !== '')
  .map((line) => JSON.parse(line));

/** From the last `Tab` before the window lost the focus to the first key after it has it again. */
function part({ told }) {
  const blur = told.findIndex(([, what]) => what === 'blur window');
  if (blur < 0) return null;
  const down = told.slice(0, blur).findLastIndex(([, what]) => what.startsWith('keydown Tab'));
  const focus = told.findIndex(([, what], at) => at > blur && what === 'focus window');
  const next = focus < 0 ? -1 : told.findIndex(([, what], at) => at > focus && what.startsWith('keydown'));
  return {
    heard: told
      .slice(Math.max(0, down), next < 0 ? undefined : next)
      .map(([, what, has]) => `${what}${has ? '' : ' (no focus)'}`)
      .join(' | '),
    out: down < 0 ? null : told[blur][0] - told[down][0],
    away: focus < 0 ? null : told[focus][0] - told[blur][0],
  };
}
const spread = (values) => {
  const given = values.filter((value) => value !== null).sort((one, other) => one - other);
  return given.length === 0 ? 'none' : `${given[0]} / ${given[Math.floor(given.length / 2)]} / ${given.at(-1)} ms`;
};
const count = (values) => {
  const seen = new Map();
  for (const value of values) seen.set(value, (seen.get(value) ?? 0) + 1);
  return [...seen].sort(([, one], [, other]) => other - one);
};

const FIRST = new Set(['first', 'driver-first']);
const groups = new Map();
for (const row of rows) {
  const from = row.what === 'next' ? 'the next request' : FIRST.has(row.what) ? 'before the first field' : 'past the last field';
  const name = `${row.kind}, ${row.what}, ${row.load}`;
  const group = groups.get(from) ?? new Map();
  group.set(name, [...(group.get(name) ?? []), row]);
  groups.set(from, group);
}
for (const [from, group] of groups) {
  console.log(`\n=== ${from}`);
  for (const [name, runs] of group) {
    const parts = runs.map(part);
    console.log(`${name}: ${runs.length} runs`);
    if (from === 'the next request') {
      for (const [end, times] of count(runs.map((row) => `field ${JSON.stringify(row.field)}, focus ${row.focused}`))) console.log(`    ${times}x ${end}`);
      continue;
    }
    for (const [heard, times] of count(parts.map((one) => one?.heard ?? 'the window kept the focus'))) console.log(`    ${times}x ${heard}`);
    console.log(`    from the key to the blur (least / middle / most): ${spread(parts.map((one) => one?.out ?? null))}`);
    console.log(`    away: ${spread(parts.map((one) => one?.away ?? null))}`);
    for (const [end, times] of count(runs.map((row) => `at the end: focus ${row.focused}, in ${row.active}, field ${JSON.stringify(row.field)}`))) console.log(`    ${times}x ${end}`);
    for (const [error, times] of count(runs.flatMap((row) => row.errors))) console.log(`    ${times}x error: ${error}`);
  }
}
const missed = rows.filter((row) => row.told.length === 0 || row.errors.some((error) => error.startsWith('not measured')));
if (rows.length === 0 || missed.length > 0) {
  console.error(`\n${missed.length} of ${rows.length} runs were not measured`);
  process.exitCode = 1;
}
