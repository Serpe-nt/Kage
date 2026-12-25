// compare.mjs ROWS: the ways beside each other.
import { readFileSync } from 'node:fs';

const rows = readFileSync(process.argv[2], 'utf8').trim().split('\n').map((line) => JSON.parse(line));
const ways = [...new Set(rows.map(({ engine, way }) => `${engine} ${way}`))];
const of = (way) => rows.filter((row) => `${row.engine} ${row.way}` === way);
/** Each value and how often, the most frequent first. */
const counted = (values) => {
  const counts = new Map();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1]).map(([value, count]) => (values.length === count ? value : `${value} (${count})`)).join('  ');
};
const median = (numbers) => numbers.toSorted((a, b) => a - b)[Math.floor((numbers.length - 1) / 2)];
const unset = ({ outer }) => outer === '0x0';

console.log('# A window of 0x0 at the first script: pages of all, at once / answered 400 ms late');
for (const way of ways) {
  console.log(`\n${way}`);
  const plans = of(way).filter(({ row }) => row === 'plan').map(({ window, preferences }) => `${window.join(' ') || 'no switch for the window'}, ${JSON.stringify(preferences)}`);
  if (plans.length > 0) console.log(`  started with: ${counted(plans)}`);
  const reports = of(way).filter(({ row }) => row === 'report');
  for (const { manager, area } of of(way).filter(({ row }) => row === 'desktop')) console.log(`  window manager: ${manager}, ${area}`);
  for (const kind of ['first', 'typed', 'newtab', 'same', 'other', 'tab', 'popup']) {
    const pages = reports.filter(({ search }) => new URLSearchParams(search).get('kind') === kind);
    if (pages.length === 0) continue;
    const cell = (some) => `${some.filter(({ timeline }) => unset(timeline[0][1])).length} of ${some.length}`;
    const late = ({ search }) => search.includes('slow=');
    const wrong = pages.filter(({ timeline }) => unset(timeline[0][1]));
    const right = wrong.map(({ timeline }) => timeline.find(([, seen]) => !unset(seen))?.[0] ?? Infinity);
    const never = right.filter((ms) => ms === Infinity).length;
    const still = (mark) => wrong.filter(({ marks }) => marks[mark] && unset(marks[mark][1])).length;
    console.log(
      `  ${kind.padEnd(7)}${cell(pages.filter((page) => !late(page)))} / ${cell(pages.filter(late))}` +
        (wrong.length === 0 ? '' : `; right after ${median(right)} ms (median), ${Math.max(...right)} ms at most, never seen right ${never}; still 0x0 when parsed ${still('parsed')}, at load ${still('load')}`),
    );
    console.log(`         first script: ${counted(pages.map(({ timeline: [[, seen]] }) => `${seen.outer}@${seen.at} inner ${seen.inner}`))}`);
    console.log(`         at the end:   ${counted(pages.map(({ timeline }) => timeline.at(-1)[1]).map((seen) => `${seen.outer}@${seen.at} inner ${seen.inner}`))}`);
    console.log(`         resizes: ${counted(pages.map(({ resizes }) => String(resizes)))}; screen ${counted(pages.map(({ timeline }) => timeline.at(-1)[1].screen))}`);
  }
  const lost = of(way).filter(({ row }) => row === 'lost').map(({ what }) => what);
  if (lost.length > 0) console.log(`  not measured: ${lost.join('; ')}`);
}

console.log('\n\n# Windows a page opens and moves: what it reads (outer size @ place, inner size), and what the display has');
const moved = rows.filter(({ row }) => row === 'moved');
for (const name of [...new Set(moved.map((row) => row.name))]) {
  console.log(`\n## ${name}`);
  const steps = [...new Set(moved.filter((row) => row.name === name).flatMap((row) => row.rows.map(([what]) => what)))];
  for (const step of steps) {
    console.log(`  ${step}`);
    for (const way of ways) {
      const seen = of(way).filter((row) => row.row === 'moved' && row.name === name)
        .flatMap((row) => row.rows.filter(([what]) => what === step))
        .map(([, page, windows]) => `${page.outer}@${page.at} inner ${page.inner}${windows.length > 0 ? ` | ${windows.join(' ')}` : ''}`);
      if (seen.length > 0) console.log(`    ${way.padEnd(24)} ${counted(seen)}`);
    }
  }
  for (const way of ways) {
    const none = of(way).filter((row) => row.row === 'moved' && row.name === name && row.rows.length === 0).length;
    if (none > 0) console.log(`    ${way}: refused ${none}`);
  }
}
