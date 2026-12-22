// When the pages of a load run began, by each of the three clocks that saw
// it (F84). tests/e2e/load.sh runs it:
//
//   node starts.mjs <directory>
//
//   kage.log       Kage's log, with the grants of its scheduler:
//                  RUST_LOG=info,kage_scheduler::scheduler=debug
//   attempts.json  the job's attempts from the store: [{ persona, started_at, path }]
//   site.json      the fixture site's log: [{ path, at }], `at` in ms
//
// Prints one JSON object. The caps hold on the grants: the scheduler plans
// by that moment, and `started_at` is written down only after the attempt
// was counted in the store and its persona read from it. Two starts written
// down differ from the two grants by the difference of those two reads, so
// 21 grants 60 s apart were seen as 59.7 s. The grants need no tolerance.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { argv } from 'node:process';
import { pathToFileURL } from 'node:url';

export const GRANTED = 'an attempt was granted';
export const MINUTE_MS = 60_000;

/** The grants a log of Kage's holds, `{ persona, domain, at }` with `at` in ms, by time. */
export function grantsIn(log) {
  return log
    .split('\n')
    .filter((line) => line.includes(GRANTED))
    .map((line) => JSON.parse(line.slice(line.indexOf('{'))).fields)
    .filter((fields) => fields.message === GRANTED)
    .map(({ persona, domain, at }) => ({ persona, domain, at: Date.parse(at) }))
    .sort((a, b) => a.at - b.at);
}

/** The least time 21 starts in a row took; null for fewer than 21. */
export function leastSpanOf21(times) {
  const sorted = times.toSorted((a, b) => a - b);
  const spans = sorted.slice(20).map((at, n) => at - sorted[n]);
  return spans.length === 0 ? null : Math.min(...spans);
}

/** The most starts within any `span` ms, a start at its very end not counted. */
export function mostWithin(times, span = MINUTE_MS) {
  const sorted = times.toSorted((a, b) => a - b);
  let most = 0;
  for (let i = 0, j = 0; i < sorted.length; i += 1) {
    while (sorted[i] - sorted[j] >= span) j += 1;
    most = Math.max(most, i - j + 1);
  }
  return most;
}

const summary = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const at = (share) => sorted[Math.min(sorted.length - 1, Math.floor(share * sorted.length))];
  return { least: sorted[0], median: at(0.5), p95: at(0.95), most: sorted.at(-1) };
};

/**
 * The run by its clocks. A persona makes one attempt at a time, so its n-th
 * grant is its n-th attempt, and the page of that attempt is the arrival at
 * the site. Throws where the three do not tell of the same attempts.
 */
export function compare({ grants, attempts, site }) {
  if (grants.length !== attempts.length) {
    throw new Error(`Kage's log has ${grants.length} grants, its store ${attempts.length} attempts`);
  }
  const arrivals = new Map(site.map((request) => [request.path, request.at]));
  const byPersona = Map.groupBy(grants, (grant) => grant.persona);
  const taken = new Map();
  const starts = attempts
    .map((attempt) => ({ ...attempt, started: Date.parse(attempt.started_at) }))
    .sort((a, b) => a.started - b.started)
    .map(({ persona, path, started }) => {
      const n = taken.get(persona) ?? 0;
      taken.set(persona, n + 1);
      const granted = byPersona.get(persona)?.[n]?.at;
      const arrived = arrivals.get(path);
      if (granted === undefined || granted > started) throw new Error(`no grant for the attempt at ${path}`);
      if (arrived === undefined) throw new Error(`the site was not asked for ${path}`);
      return { granted, started, arrived };
    });
  const granted = starts.map((start) => start.granted);
  const arrived = starts.map((start) => start.arrived);
  const travel = summary(starts.map((start) => start.arrived - start.granted));
  return {
    grants: grants.length,
    least_span_of_21_ms: leastSpanOf21(granted),
    most_in_60s: mostWithin(granted),
    written_least_span_of_21_ms: leastSpanOf21(starts.map((start) => start.started)),
    grant_to_written_ms: summary(starts.map((start) => start.started - start.granted)),
    site_least_span_of_21_ms: leastSpanOf21(arrived),
    site_most_in_60s: mostWithin(arrived),
    grant_to_arrival_ms: travel,
    // Pages that arrived within a minute were granted within a minute and
    // the difference of the slowest and the quickest way there.
    most_granted_in_a_minute_and_the_spread: mostWithin(granted, MINUTE_MS + travel.most - travel.least + 1),
  };
}

if (argv[1] !== undefined && import.meta.url === pathToFileURL(argv[1]).href) {
  const read = (name) => readFileSync(join(argv[2], name), 'utf8');
  console.log(
    JSON.stringify(
      compare({ grants: grantsIn(read('kage.log')), attempts: JSON.parse(read('attempts.json')), site: JSON.parse(read('site.json')) }),
    ),
  );
}
