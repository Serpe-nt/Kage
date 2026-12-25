// compare.mjs ROWS: the engine as it was beside the engine as it is.
import { readFileSync } from 'node:fs';

const rows = readFileSync(process.argv[2], 'utf8').trim().split('\n').map((line) => JSON.parse(line));
const spread = (numbers) => {
  const sorted = numbers.toSorted((a, b) => a - b);
  return `${sorted[0]} / ${sorted[Math.floor((sorted.length - 1) / 2)]} / ${sorted.at(-1)}`;
};
const hostOf = ({ kind, what }) => `${kind} ${what.replace(/\/(before|now)\//, '/').split('?')[0]}`;
for (const name of [...new Set(rows.map((row) => row.name))]) {
  console.log(`\n# ${name}: least / median / most of each start`);
  const of = (variant) => rows.filter((row) => row.variant === variant && row.name === name);
  const both = [of('before'), of('now')];
  console.log(`starts: ${both.map((some) => some.length).join(' | ')}; errors: ${both.map((some) => some.flatMap((row) => row.errors).length).join(' | ')}`);
  console.log(`ms to open: ${both.map((some) => spread(some.map((row) => row.opening))).join(' | ')}`);
  for (const [label, within] of [
    ['from the start to the second page, together', (ask, row) => ask.at < row.went[1]],
    ['before the first page was asked for', (ask, row) => ask.at < row.went[0]],
    ['from there to the second', (ask, row) => ask.at >= row.went[0] && ask.at < row.went[1]],
    ['after that', (ask, row) => ask.at >= row.went[1]],
  ]) {
    console.log(`${label} (before | now)`);
    const all = both.flat().flatMap((row) => row.asks.filter((ask) => within(ask, row)).map(hostOf));
    for (const host of [...new Set(all)].sort()) {
      const counts = both.map((some) =>
        spread(some.map((row) => row.asks.filter((ask) => within(ask, row) && hostOf(ask) === host).length)));
      console.log(`  ${host}: ${counts.join(' | ')}`);
    }
  }
  const seen = (what) => {
    const values = both.map((some) => [...new Set(some.map((row) => JSON.stringify(what(row))))].sort());
    return values[0].join('\n    ') === values[1].join('\n    ')
      ? `the same: ${values[0].join('\n    ')}`
      : `DIFFERENT\n    before ${values[0].join('\n    before ')}\n    now ${values[1].join('\n    now ')}`;
  };
  console.log(`tabs at the start: ${seen((row) => row.tabs)}`);
  console.log(`windows: ${seen((row) => row.windows)}`);
  for (const [index, which] of ['first', 'second'].entries()) {
    console.log(`${which} page, at its first script: ${seen((row) => row.pages[index]?.first)}`);
    console.log(`${which} page, at the end: ${seen((row) => row.pages[index]?.now)}`);
    console.log(`${which} page, events: ${seen((row) => row.pages[index]?.events)}`);
  }
}
