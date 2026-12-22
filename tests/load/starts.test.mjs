// The load test's clocks (node --test, in `just test-scripts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { compare, GRANTED, grantsIn, leastSpanOf21, mostWithin } from './starts.mjs';

const T0 = Date.parse('2026-12-22T10:00:00Z');
const iso = (ms) => new Date(T0 + ms).toISOString();

/** 21 pages of three personas, every 3 s but the last at `last`; each written down and arrived `late(n)` after. */
function run({ last = 60_000, written = () => 5, way = () => 2000 } = {}) {
  const at = Array.from({ length: 21 }, (_, n) => (n === 20 ? last : n * 2900));
  const persona = (n) => `persona-${n % 3}`;
  return {
    grants: at.map((ms, n) => ({ persona: persona(n), domain: 'site', at: T0 + ms })),
    attempts: at.map((ms, n) => ({ persona: persona(n), path: `/${n}`, started_at: iso(ms + written(n)) })),
    site: at.map((ms, n) => ({ path: `/${n}`, at: T0 + ms + way(n) })),
  };
}

test('grants are read from the log, among its other lines, in order of time', () => {
  const line = (message, fields = {}) => JSON.stringify({ level: 'DEBUG', fields: { message, ...fields }, target: 'kage_scheduler::scheduler' });
  const log = [
    line('kage starting'),
    line(GRANTED, { at: '2026-12-22T10:00:03.000200Z', persona: 'b', domain: 'site' }),
    `kage-1  | ${line(GRANTED, { at: '2026-12-22T10:00:00.123456Z', persona: 'a', domain: 'site' })}`,
    line(`a message that quotes "${GRANTED}"`),
    '',
  ].join('\n');
  assert.deepEqual(grantsIn(log), [
    { persona: 'a', domain: 'site', at: T0 + 123 },
    { persona: 'b', domain: 'site', at: T0 + 3000 },
  ]);
});

test('a minute holds the starts before its end, and 21 starts have one span', () => {
  assert.equal(leastSpanOf21(Array.from({ length: 20 }, (_, n) => n)), null);
  assert.equal(leastSpanOf21(Array.from({ length: 22 }, (_, n) => n * 3000 + (n === 21 ? 500 : 0))), 60_000);
  assert.equal(mostWithin([0, 1, 59_999, 60_000, 60_001]), 3);
  assert.equal(mostWithin([]), 0);
});

test('a start written down late is no broken cap, and an early grant is one', () => {
  // The failure of 2.0.0's gate: the first start was written 311 ms after
  // its grant, the 21st at once, and the two were 59,689 ms apart.
  const noise = compare(run({ written: (n) => (n === 0 ? 311 : 0) }));
  assert.equal(noise.written_least_span_of_21_ms, 59_689);
  assert.equal(noise.least_span_of_21_ms, 60_000);
  assert.equal(noise.most_in_60s, 20);
  // One millisecond too early is seen, whatever the writing down adds.
  const early = compare(run({ last: 59_999, written: (n) => (n === 20 ? 500 : 0) }));
  assert.equal(early.least_span_of_21_ms, 59_999);
  assert.equal(early.most_in_60s, 21);
  assert.ok(early.written_least_span_of_21_ms > 60_000);
});

test('the site sees more in a minute by as much as the ways there differ', () => {
  const seen = compare(run({ way: (n) => (n === 0 ? 4000 : 1000) }));
  assert.deepEqual([seen.most_in_60s, seen.site_most_in_60s], [20, 21]);
  assert.equal(seen.site_least_span_of_21_ms, 57_100);
  assert.deepEqual(seen.grant_to_arrival_ms, { least: 1000, median: 1000, p95: 1000, most: 4000 });
  assert.equal(seen.most_granted_in_a_minute_and_the_spread, 21);
});

test('clocks that tell of different attempts are no measurement', () => {
  const whole = run();
  assert.throws(() => compare({ ...whole, grants: whole.grants.slice(1) }), /20 grants, its store 21 attempts/);
  assert.throws(() => compare({ ...whole, site: whole.site.slice(1) }), /was not asked for \/0/);
  const later = whole.grants.map((grant) => ({ ...grant, at: grant.at + 1000 }));
  assert.throws(() => compare({ ...whole, grants: later }), /no grant for the attempt/);
});
