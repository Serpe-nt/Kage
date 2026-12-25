// Tests of what the live checks read of a sidecar's log
// (tests/live/background-traffic.mjs, netlog-hosts.mjs, warnings.sh), on
// lines recorded from the sidecars of QA round three
// (tests/fixtures/sidecar-log/). A log that cannot be read is an error.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repo = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const recorded = (name) => readFileSync(repo(`tests/fixtures/sidecar-log/${name}.log`), 'utf8');
const dir = mkdtempSync(join(tmpdir(), 'live-logs-'));
after(() => rmSync(dir, { recursive: true, force: true }));

const LOG = recorded('selftest');
// When the recorded context opened, and when its self-test was asked for.
const OPENED = Date.parse('2026-11-07T21:57:31.652Z');
const ASKED = Date.parse('2026-11-07T22:03:46.765Z');
/** The lines of the log that do not hold the text. */
const without = (text) => LOG.split('\n').filter((line) => !line.includes(text)).join('\n');
// As the sidecar wrote before Kage's line shape (F144).
const OLD = [
  { level: 30, time: OPENED - 1000, req: { method: 'GET', url: '/v1/health' }, msg: 'incoming request' },
  { level: 30, time: OPENED, msg: 'context opened' },
  { level: 40, time: OPENED + 1, msg: 'the sound server exited' },
  { level: 30, time: ASKED, req: { method: 'POST', url: '/v1/contexts/c/selftest' }, msg: 'incoming request' },
]
  .map((line) => JSON.stringify(line))
  .join('\n');

/** Runs one of the two readers on a measurement, a log and what the self-test printed. */
function read(script, measured, log, report) {
  const files = Object.entries({ measured, log, report }).map(([name, text]) => {
    writeFileSync(join(dir, name), text);
    return join(dir, name);
  });
  return spawnSync(process.execPath, [repo(`tests/live/${script}`), ...files], { encoding: 'utf8' });
}

// A sample every five seconds, from a minute before the context opened to a
// minute after it was asked: 1 kB in and 0.5 kB out between two.
const SAMPLES = Array.from({ length: 100 }, (_, n) => `${OPENED - 60_000 + n * 5000} ${n * 1000} ${n * 500}`).join('\n');
const RAN = '{ "passed": true }';
const traffic = (log, samples = SAMPLES, report = RAN) => read('background-traffic.mjs', samples, log, report);

// Chrome's clock begins somewhere; its events count from there.
const event = (at, id, url) => ({ time: String(at - OPENED + 5000), source: { id }, params: { url } });
const NETLOG = {
  constants: { timeTickOffset: OPENED - 5000 },
  events: [
    event(OPENED - 1000, 1, 'https://before.example/'),
    event(OPENED + 2000, 2, 'https://update.example/check?os=linux'),
    event(OPENED + 2001, 2, 'https://update.example/check?os=linux'),
    event(ASKED + 1000, 3, 'https://page.example/'),
  ],
};
const hosts = (log, netlog = NETLOG, report = RAN) =>
  read('netlog-hosts.mjs', typeof netlog === 'string' ? netlog : JSON.stringify(netlog), log, report);

test('the bytes of the idle window are counted from a recorded log', () => {
  const ran = traffic(LOG);
  assert.equal(ran.status, 0, ran.stderr);
  assert.match(ran.stdout, /one idle context, 375 s after it opened/);
  assert.match(ran.stdout, /received 75\.0 kB, sent 37\.5 kB, together 112\.5 kB/);
});

test('the hosts of the idle window are named from a recorded log, and no others', () => {
  const ran = hosts(LOG);
  assert.equal(ran.status, 0, ran.stderr);
  assert.match(ran.stdout, /idle window \(375 s\): 1 requests, 1 hosts\n {6}update\.example 1\n$/);
  // One Chrome had no time to finish ends with an event and a comma.
  const cut = hosts(LOG, JSON.stringify(NETLOG).replace(/\]\}$/, ',\n'));
  assert.equal(cut.status, 0, cut.stderr);
  assert.equal(cut.stdout, ran.stdout);
});

test('a log that cannot be read is an error, not an empty measurement', () => {
  const renamed = LOG.replace('context opened', 'context ready');
  for (const [log, why] of [
    ['', /cannot be read: no line/],
    [OLD, /cannot be read: no line/],
    [renamed, /cannot be read: a self-test ran/],
    // The route has another name: the command says that it ran.
    [LOG.replace('/selftest', '/check'), /cannot be read: a self-test ran/],
  ]) {
    for (const ran of [traffic(log), hosts(log)]) {
      assert.equal(ran.status, 1, ran.stdout);
      assert.match(ran.stderr, why);
      assert.equal(ran.stdout, '');
    }
  }
  // The log alone says so too, where the command printed nothing.
  assert.equal(traffic(renamed, SAMPLES, '').status, 1);
});

test('samples and a NetLog that cannot be read are errors too', () => {
  for (const samples of ['', 'no numbers here', SAMPLES.replace(/^\d+/gm, (at) => String(Number(at) / 1000))]) {
    const ran = traffic(LOG, samples);
    assert.equal(ran.status, 1, ran.stdout);
    assert.match(ran.stderr, /0 of them from the idle window/);
  }
  // Taken for the first minutes only, or the last.
  for (const samples of [SAMPLES.split('\n').slice(0, 40), SAMPLES.split('\n').slice(40)]) {
    const ran = traffic(LOG, samples.join('\n'));
    assert.equal(ran.status, 1, ran.stdout);
    assert.match(ran.stderr, /do not cover the idle window/);
  }
  for (const netlog of [
    '',
    'cut short',
    {},
    { events: NETLOG.events },
    { ...NETLOG, constants: { timeTickOffset: null } },
    { ...NETLOG, events: [] },
    { ...NETLOG, events: NETLOG.events.map(({ time: _time, ...rest }) => rest) },
  ]) {
    const ran = hosts(LOG, netlog);
    assert.equal(ran.status, 1, ran.stdout);
    assert.match(ran.stderr, /the NetLog cannot be read/);
  }
});

test('a self-test that never came to its pages is said, and is no error', () => {
  for (const log of [without('/selftest'), without('/contexts').replace(/.*context opened.*\n/, '')]) {
    for (const ran of [traffic(log, SAMPLES, ''), hosts(log, NETLOG, '')]) {
      assert.equal(ran.status, 0, ran.stderr);
      assert.match(ran.stdout, /not measured \(the self-test did not come to its pages\)/);
    }
  }
});

test('the warnings of a log are shown without an address, and a log that cannot be read is said', () => {
  const warnings = (log, last = '15') => spawnSync('bash', [repo('tests/live/warnings.sh'), last], { encoding: 'utf8', input: log });
  const [, warning] = recorded('warning').split('\n');
  const failed = warning.replace('WARN', 'ERROR').replace('the sound server exited', 'no answer from 192.0.2.7');
  const shown = warnings(`${recorded('warning')}${failed}\nnot a line of ours\n`);
  assert.equal(shown.status, 0, shown.stderr);
  assert.equal(shown.stdout, `${warning}\n${failed.replace('192.0.2.7', '[address]')}\n`);
  assert.equal(warnings(`${recorded('warning')}${failed}\n`, '1').stdout.split('\n').length, 2);
  // One without a warning is read, and has none.
  assert.deepEqual([warnings(LOG).status, warnings(LOG).stdout], [0, '']);
  for (const log of ['', OLD]) {
    assert.equal(warnings(log).status, 1);
    assert.match(warnings(log).stderr, /no line of this log could be read/);
  }
});
