// switches.mjs ROWS...: the ways beside each other, the rows of all machines together.
import { readFileSync } from 'node:fs';

const rows = process.argv.slice(2).flatMap((file) => readFileSync(file, 'utf8').trim().split('\n').map((line) => JSON.parse(line)));
const ways = [...new Set(rows.map(({ way }) => way))].toSorted();
const median = (numbers) => numbers.toSorted((a, b) => a - b)[Math.floor((numbers.length - 1) / 2)];
const unset = ({ timeline }) => timeline[0][1].outer === '0x0';
const counted = (values) => {
  const counts = new Map();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1]).map(([value, count]) => `${value} (${count})`).join('  ');
};
const cell = (some) => `${some.filter(unset).length} of ${some.length}`;
const under = ' '.repeat(21);

console.log('# A window of 0x0 at the first script, every page answered 400 ms late');
for (const way of ways) {
  const own = rows.filter((row) => row.way === way);
  const pages = own.filter(({ row, search }) => row === 'report' && /kind=(same|other)/.test(search));
  const of = (kind) => pages.filter(({ search }) => search.includes(`kind=${kind}`));
  const rounds = [...new Set(pages.map(({ round }) => round))].map((round) => pages.filter((page) => page.round === round && unset(page)).length);
  const wrong = pages.filter(unset).map(({ timeline }) => timeline.find(([, seen]) => seen.outer !== '0x0')?.[0] ?? Infinity);
  const share = pages.length === 0 ? 0 : Math.round((1000 * wrong.length) / pages.length) / 10;
  console.log(`${way.padEnd(20)} ${cell(pages).padEnd(12)} ${String(share).padEnd(5)}%  same ${cell(of('same'))}, other ${cell(of('other'))}; by round ${rounds.join(' ')}${wrong.length === 0 ? '' : `; right after ${median(wrong)} ms (median)`}`);
  console.log(`${under}${(own.find(({ row }) => row === 'switches')?.switches ?? []).join(' ') || 'no switch of these'}`);
  for (const { what, round } of own.filter(({ row }) => row === 'lost')) console.log(`${under}round ${round}: ${what}`);
}

console.log('\n# A window a page opens with no driver: what the opener reads at once, and how long window.open took');
for (const way of ways) {
  const opened = rows.filter((row) => row.way === way && row.row === 'atonce' && row.seen !== null);
  if (opened.length === 0) continue;
  const took = opened.map((row) => Math.round(row.took * 10) / 10);
  console.log(`${way.padEnd(20)} ${counted(opened.map(({ seen }) => `${seen.outer} inner ${seen.inner}`))}; ${Math.min(...took)} to ${Math.max(...took)} ms, median ${median(took)}`);
}
