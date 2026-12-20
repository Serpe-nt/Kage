// Tests of how the live http self-test picks and passes over proxies
// (tests/live/pick-selftest-pair.mjs, run-http-selftests.mjs; F152), with a
// `kage` of their own: nothing here leaves the machine.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const live = (name) => fileURLToPath(new URL(`../tests/live/${name}`, import.meta.url));
let dir;
before(() => {
  dir = mkdtempSync(join(tmpdir(), 'live-http-selftest-'));
  // Answers as `kage selftest http` does: `dead` ids open no tunnel, `bad`
  // ones report a difference.
  writeFileSync(
    join(dir, 'kage.mjs'),
    `const of = (flag) => process.argv[process.argv.indexOf(flag) + 1];
     const [dead, bad] = [process.env.DEAD, process.env.BAD].map((ids) => (ids ?? '').split(','));
     if (dead.includes(of('--proxy'))) {
       console.error('Error: the self-test could not be judged: the proxy did not open the tunnel');
       process.exit(1);
     }
     console.log(JSON.stringify({ profile: of('--profile'), proxy: of('--proxy') }));
     process.exit(bad.includes(of('--proxy')) ? 1 : 0);`,
  );
  writeFileSync(
    join(dir, 'config.json'),
    JSON.stringify({ http: { exact_profiles: { chromium: [148, 149], firefox: [151] } } }),
  );
});
after(() => rmSync(dir, { recursive: true, force: true }));

/** The picks of a day in a pool of this size, one line each. */
function picks(size, day) {
  const proxies = Array.from({ length: size }, (_, at) => ({
    id: `p${String(at).padStart(2, '0')}`,
    state: 'healthy',
    country: 'DE',
    host: '192.0.2.1',
  }));
  writeFileSync(join(dir, 'proxies.json'), JSON.stringify({ proxies }));
  const run = spawnSync(
    process.execPath,
    [live('pick-selftest-pair.mjs'), join(dir, 'proxies.json'), join(dir, 'config.json'), String(day)],
    { encoding: 'utf8' },
  );
  assert.equal(run.status, 0, run.stderr);
  return run.stdout;
}

function selftests(env) {
  writeFileSync(join(dir, 'picks.txt'), picks(20, 5));
  const run = spawnSync(
    process.execPath,
    [live('run-http-selftests.mjs'), join(dir, 'picks.txt'), dir, process.execPath, join(dir, 'kage.mjs')],
    { encoding: 'utf8', env: { ...process.env, ...env } },
  );
  const proxyOf = (profile) => JSON.parse(readFileSync(join(dir, `${profile}.json`), 'utf8')).proxy;
  return { ...run, proxyOf };
}

test("the day's pair comes first, then the pairs of the days before", () => {
  assert.equal(
    picks(20, 5),
    [
      'chrome_149 p10 11 of 20 (DE)',
      'firefox_151 p11 12 of 20 (DE)',
      'chrome_149 p08 9 of 20 (DE)',
      'firefox_151 p09 10 of 20 (DE)',
      'chrome_149 p06 7 of 20 (DE)',
      'firefox_151 p07 8 of 20 (DE)',
      '',
    ].join('\n'),
  );
  // Around the ends of the pool, and in one with fewer proxies than tries.
  assert.match(picks(20, 0), /^chrome_149 p00 .*\nfirefox_151 p01 .*\nchrome_149 p18 /);
  const ids = picks(3, 4).trim().split('\n').map((line) => line.split(' ')[1]);
  assert.deepEqual(ids.toSorted(), ['p00', 'p01', 'p02']);
});

test('a proxy that opens no tunnel is passed over and named, without its address', () => {
  const run = selftests({ DEAD: 'p10' });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.proxyOf('chrome_149'), 'p08');
  assert.equal(run.proxyOf('firefox_151'), 'p11');
  assert.match(run.stdout, /proxy 11 of 20 \(DE\) did not open the tunnel/);
  assert.doesNotMatch(run.stdout + run.stderr, /192\.0\.2\.1/);
});

test('a self-test that was judged is never asked again, whatever it found', () => {
  const run = selftests({ BAD: 'p10' });
  assert.equal(run.status, 1);
  assert.equal(run.proxyOf('chrome_149'), 'p10');
});

test('a profile none of whose proxies opens a tunnel fails the run', () => {
  const run = selftests({ DEAD: 'p11,p09,p07' });
  assert.equal(run.status, 1);
  assert.match(run.stderr, /none of 3 proxies opened a tunnel for firefox_151/);
});
