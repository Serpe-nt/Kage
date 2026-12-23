// The policies every end-to-end world starts from (tests/e2e/policies.sh):
// no step may depend on how long a persona's break happens to be (F347), or
// on the hour of the day (F154).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseYaml } from './yaml.mjs';

const repo = fileURLToPath(new URL('..', import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'e2e-policies-'));
process.on('exit', () => rmSync(directory, { recursive: true, force: true }));
const made = spawnSync('bash', ['tests/e2e/policies.sh', directory], { cwd: repo, encoding: 'utf8' });

const shipped = (name) => readFileSync(join(repo, 'policies', name), 'utf8');
const world = (name) => readFileSync(join(directory, name), 'utf8');

test('a world has the shipped policies but for two of the defaults', () => {
  assert.equal(made.status, 0, made.stderr);
  const names = readdirSync(join(repo, 'policies')).filter((name) => name.endsWith('.yaml')).sort();
  assert.deepEqual(readdirSync(directory).sort(), names);
  for (const name of names.filter((one) => one !== 'domains.yaml')) assert.equal(world(name), shipped(name), name);
  const before = parseYaml(shipped('domains.yaml'));
  assert.deepEqual(parseYaml(world('domains.yaml')), {
    ...before,
    defaults: { ...before.defaults, active_hours: 'ignore', pacing: 'fast' },
  });
});

test('the longest wait between two pages of a world is seconds, whatever is drawn', () => {
  const { defaults } = parseYaml(world('domains.yaml'));
  const profile = parseYaml(world('pacing-profiles.yaml'))[defaults.pacing];
  // A log-normal without a `max` has no longest draw.
  const longest = (distribution) => distribution?.max ?? (distribution ? Infinity : 0);
  const wait = longest(profile.gap_ms) + longest(profile.rest_ms) + longest(profile.burst_break_ms);
  assert.ok(wait <= 5000, `${defaults.pacing}: up to ${wait} ms`);
  assert.equal(profile.visit_bursts, undefined);
  assert.equal(profile.visit_break_ms, undefined);
  // Nor does a cap hold a page: no script asks for as much under the default.
  assert.ok(profile.domain_rpm >= 100, `${profile.domain_rpm} a minute`);
  assert.ok(profile.domain_concurrency >= 3, `${profile.domain_concurrency} at once`);
  assert.ok(profile.daily_cap_per_persona_per_domain >= 300, `${profile.daily_cap_per_persona_per_domain} a day`);
});

/** The scripts and the API clients they run, without comments and with JSON's escaped quotes as plain ones. */
const sources = ['tests/e2e', 'tests/api-client/src']
  .flatMap((where) => readdirSync(join(repo, where)).map((name) => [name, join(repo, where, name)]))
  .filter(([name]) => /^(?!policies)[a-z]+\.sh$|^e2e.*\.ts$/.test(name))
  .sort(([a], [b]) => (a < b ? -1 : 1))
  .map(([name, path]) => [
    name,
    readFileSync(path, 'utf8')
      .split('\n')
      .filter((line) => !/^\s*(#|\/?\*|\/\/)/.test(line))
      .join('\n')
      .replaceAll('\\"', '"'),
  ]);
/** `<source> <use>` for every use of the pattern. */
const uses = (pattern) => sources.flatMap(([name, text]) => (text.match(pattern) ?? []).map((use) => `${name} ${use}`));

test('every world starts from policies.sh', () => {
  const without = sources.filter(
    ([, text]) => text.includes('KAGE_E2E_POLICIES=') && !text.includes('tests/e2e/policies.sh "${policies}"'),
  );
  assert.deepEqual(without.map(([name]) => name), []);
});

test('only the steps that show the shipped human profile name one with breaks', () => {
  assert.deepEqual(uses(/\b(?:pacing|profile)["']?\s*:\s*["']?(?:human|patient)\b|--pacing[ =]["']?(?:human|patient)\b/g), [
    'api.sh profile":"human',
    'fetch.sh pacing: human',
  ]);
});

test('only the load test makes a profile with breaks', () => {
  const breaks = uses(/\b(?:burst|visit)_break_ms["']?\s*:\s*\{[^}]*\}/g).filter((use) => !/\bmax["']?\s*:\s*0\s*\}/.test(use));
  assert.deepEqual(breaks.map((use) => use.split(' ')[0]), ['load.sh']);
});
