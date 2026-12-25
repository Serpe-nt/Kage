// compare.mjs ROWS: the ways beside each other, case by case. A value stands
// once for all ways that gave it, with how many of their runs did.
import { readFileSync } from 'node:fs';

const rows = readFileSync(process.argv[2], 'utf8').trim().split('\n').map((line) => ({ asks: [], pages: [], driver: [], ...JSON.parse(line) }));
const engine = rows[0]?.engine;
const names = (events) => events.map(([, what, more]) => (more === null ? what : `${what} (${more})`));
/** A row of the same thing said once, with how often. */
const short = (list) => {
  const out = [];
  for (const one of list) {
    if (out.at(-1)?.[0] === one) out.at(-1)[1] += 1;
    else out.push([one, 1]);
  }
  return out.map(([one, times]) => (times > 1 ? `${one} x${times}` : one)).join(', ') || 'nothing';
};
const TYPED = /^(first|later|autofocus|again|new tab)$/;

function facts(row) {
  const page = row.pages.at(-1);
  const wanted = row.asks.filter((ask) => ask.ours && ask.path !== '/favicon.ico');
  const begin = wanted[0]?.at ?? Infinity;
  const enter = row.entered ?? begin;
  const others = (from, to) =>
    [...new Set(row.asks.filter((ask) => !ask.ours && ask.kind !== 'open' && ask.at >= from && ask.at < to).map((ask) => `${ask.kind} ${ask.host}`))].sort().join(', ') || 'nobody';
  const said = {
    errors: row.errors.join('; ') || 'none',
    'asked for': wanted.map((ask) => `${ask.method} ${ask.host}${ask.path.length > 80 ? `${ask.path.slice(0, 40)}… (${ask.path.length})` : ask.path}`).join(', ') || 'nothing',
    'our server asked before Enter': row.entered == null ? 'no Enter' : String(wanted.filter((ask) => ask.at < enter).length),
    'connections opened before Enter': row.entered == null ? 'no Enter' : String(row.asks.filter((ask) => ask.kind === 'open' && ask.at < enter).length),
    'others asked before Enter': others(row.began, enter),
    'others asked after Enter': others(enter, Infinity),
    direct: String(row.asks.filter((ask) => ask.kind === 'direct').length),
  };
  if (wanted[0]?.headers) {
    said.headers = wanted[0].headers.map(([name, value]) => (/^(sec-fetch|sec-purpose|cache|pragma|upgrade|priority|referer|accept$)/i.test(name) ? `${name}: ${value}` : name)).join(' | ');
  }
  if (row.driver.length > 0) {
    const first = row.driver[0][0];
    said.driver = short(row.driver.map(([, what]) => (what.length > 160 ? `${what.slice(0, 160)}…` : what)));
    said['driver spoke first'] = first < enter ? 'before Enter' : 'after Enter';
  }
  if (page === undefined) return said;
  const border = row.pressed == null ? Infinity : row.pressed - page.origin;
  const before = page.events.filter(([time]) => time < border);
  const after = page.events.filter(([time]) => time >= border);
  said['the page heard by itself'] = short(names(before));
  if (row.pressed != null) said['and of the keys after it'] = short(names(after));
  for (const [when, state] of Object.entries(page.states)) {
    if (state !== null && typeof state === 'object') {
      const { at: _, ...rest } = state;
      said[`state, ${when}`] = JSON.stringify(rest);
    } else {
      said[when] = JSON.stringify(state);
    }
  }
  return said;
}

const cases = new Map();
for (const row of rows) {
  if (row.case !== 'idle' && row.round !== 0) {
    if (!cases.has(row.case)) cases.set(row.case, []);
    cases.get(row.case).push([row, facts(row)]);
  }
}
/** What names a run, and says nothing: its marks in the address. */
const plain = (value) => value.replaceAll(/\b[sbkh][123](-\d)?\b/g, '…');

for (const [name, list] of cases) {
  console.log(`\n=== ${engine}: ${name}`);
  const all = [...new Set(list.flatMap(([, said]) => Object.keys(said)))];
  for (const fact of all) {
    const values = new Map();
    for (const [row, said] of list) {
      const value = plain(said[fact] ?? 'not said');
      if (!values.has(value)) values.set(value, new Map());
      const ways = values.get(value);
      ways.set(row.way, (ways.get(row.way) ?? 0) + 1);
    }
    // Away from the plain cases only what tells the ways apart is worth a line.
    if (values.size === 1 && !TYPED.test(name) && !/^(asked for|errors)$/.test(fact)) continue;
    console.log(`  ${fact}`);
    for (const [value, ways] of values) {
      console.log(`    ${[...ways].map(([way, times]) => `${way} ${times}x`).join(' ')}: ${value}`);
    }
  }
}

console.log(`\n=== ${engine}: nobody at the keys`);
for (const row of rows.filter((one) => one.case === 'idle')) {
  const who = new Map();
  for (const ask of row.asks) if (ask.kind !== 'open') who.set(`${ask.kind} ${ask.host}`, (who.get(`${ask.kind} ${ask.host}`) ?? 0) + 1);
  console.log(`  ${row.way}: ${[...who].map(([one, times]) => `${one} x${times}`).join(', ') || 'nobody'} ${row.errors.join('; ')}`);
}

console.log(`\n=== ${engine}: a coarse look at times, on a shared machine (ms, least / middle / most)`);
const spans = new Map();
for (const row of rows) {
  const ask = row.asks.find((one) => one.ours);
  if (row.entered == null || ask === undefined || row.round === 0) continue;
  const key = `${row.way}, Enter to the server`;
  if (!spans.has(key)) spans.set(key, []);
  spans.get(key).push(ask.at - row.entered);
}
for (const [key, list] of spans) {
  list.sort((a, b) => a - b);
  console.log(`  ${key}: ${list[0]} / ${list[Math.floor(list.length / 2)]} / ${list.at(-1)} (${list.length})`);
}
const missed = rows.filter((row) => row.errors.some((error) => error.startsWith('not measured')));
console.log(`\n${rows.length} rows, ${missed.length} not measured`);
