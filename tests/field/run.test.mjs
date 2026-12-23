// The field campaign's runner as it is run (node --test, in
// `just test-scripts`): tests/field/field.mjs in a process of its own,
// against a stand-in for Kage's API on the loopback and a stand-in for the
// store's psql. What a transient error, a lasting one and a document that is
// gone do to a batch (F94); tests/e2e/field.sh runs it against a real stack.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const runner = fileURLToPath(new URL('./field.mjs', import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'field-run-'));
after(() => rmSync(root, { recursive: true, force: true }));

const PERSONA = '01900000-0000-7000-8000-00000000000a';
const JOB = '01900000-0000-7000-8000-0000000000b0';
// A zone where it is about noon now, so that no run meets the end of the day.
const hour = new Date().getUTCHours();
const ZONE = hour === 12 ? 'Etc/UTC' : hour < 12 ? `Etc/GMT-${12 - hour}` : `Etc/GMT+${hour - 12}`;
const hoursOn = (hours) => new Date(Date.now() + hours * 3_600_000).toISOString();
const ENTRY = { min_level: 3, pacing: 'human', pacing_locked: true, behavior_locked: true, robots: 'enforce', active_hours: 'enforce', retries: 2, breaker_threshold: 5 };

let dir;
let sites;
beforeEach(() => {
  dir = mkdtempSync(join(root, 'case-'));
  mkdirSync(join(dir, 'bin'));
  sites = {
    round: 'run-test',
    draw_seed: 'a seed for the tests',
    since: '2026-10-24T00:00:00Z',
    sites: [
      {
        index: '7', domain: 'shop.example', seed: 'https://www.shop.example/', category: 'retail', country: 'FR',
        engine: 'firefox', persona: PERSONA, timezone: ZONE, window: { from: '00:00', until: '23:59' }, pages: 3,
      },
    ],
  };
  // The store: no page asked yet, and a site whose hour holds 5 MB before
  // the batch and 7 MB after it.
  writeFileSync(
    join(dir, 'bin', 'docker'),
    `#!/usr/bin/env node
const { existsSync, readFileSync, writeFileSync } = require('node:fs');
const query = readFileSync(0, 'utf8');
const rows = () => {
  if (query.includes('AS today')) return [{ today: 0, site: 0, days: 0 }];
  if (query.includes('AS round')) return [{ round: 0 }];
  if (query.includes("usage.egress = 'pool'")) return [{ bytes: 0 }];
  if (query.includes('bandwidth_usage')) {
    const asked = ${JSON.stringify(join(dir, 'asked'))};
    const bytes = existsSync(asked) ? 7000000 : 5000000;
    writeFileSync(asked, '');
    return [{ bytes, down: bytes }];
  }
  return [];
};
console.log(JSON.stringify(rows()));
`,
  );
  chmodSync(join(dir, 'bin', 'docker'), 0o755);
});

const page = (seq, result = {}) => ({
  seq,
  url: `https://www.shop.example/${seq}`,
  state: 'succeeded',
  result: { state: 'finished', outcome: 'ok', status: 200, persona: { id: PERSONA }, attempts: [{ total_ms: 1000 }], headers: [], ...result },
});

/**
 * Runs a command of the runner against an API that answers `answer(call, n)`
 * (`[status, body]`, or null for a connection cut) where it has one for the
 * n-th call of its kind, and as a healthy Kage does otherwise. The runner
 * gets SIGTERM at its first `stopAt`, which is answered only once it said so:
 * what it does then, it does as a runner that was told to stop. The persona
 * has `cooledBefore`, and `cooldowns` once the crawl was asked for. `answered`
 * is when each call was, in the order of `log`.
 */
async function field(args, { items = [page(0)], cooldowns = [], cooledBefore = [], states = ['running', 'succeeded'], answer = () => undefined, stopAt = null } = {}) {
  const calls = [];
  const log = [];
  let told = false;
  let cancelled = false;
  let looks = 0;
  const healthy = (call) => {
    const [method, path] = call.split(' ');
    if (path === '/readyz') return [200, {}];
    if (path === '/v1/admin/pool') return [200, { proxies: { usable: 20 }, bandwidth: { share: 0 } }];
    if (path === `/v1/admin/personas/${PERSONA}`) {
      return [200, { id: PERSONA, state: 'active', ready: true, engine: 'firefox', country: 'FR', claimed_os: 'windows', cooldowns: calls.includes('POST /v1/jobs') ? cooldowns : cooledBefore }];
    }
    if (path.startsWith('/v1/policies/domains/')) return [200, { policy: { ...ENTRY, countries: ['FR'], engines: ['firefox'] } }];
    if (path === '/v1/sessions') return [201, { id: 'the-session', persona: { id: PERSONA, engine: 'firefox', country: 'FR' } }];
    if (path.startsWith('/v1/sessions/')) return [204, null];
    if (path === '/v1/jobs') return [201, { id: JOB, state: 'queued', created_at: new Date().toISOString() }];
    if (path === `/v1/jobs/${JOB}/cancel`) {
      cancelled = true;
      return [200, {}];
    }
    if (path === `/v1/jobs/${JOB}`) {
      const state = cancelled ? 'cancelled' : states[Math.min(looks, states.length - 1)];
      looks += 1;
      return [200, { id: JOB, state, created_at: new Date().toISOString() }];
    }
    if (path.startsWith(`/v1/jobs/${JOB}/items`)) return [200, { items, next_cursor: null }];
    if (path === '/metrics') return [200, ''];
    return [404, { code: `no stand-in for ${method}` }];
  };
  const server = http.createServer((request, response) => {
    request.resume().on('end', async () => {
      const call = `${request.method} ${request.url.split('?')[0]}`;
      calls.push(call.replace(/^(DELETE .v1.sessions).*/, '$1/{id}'));
      const kind = calls.at(-1);
      log.push(kind);
      const n = calls.filter((one) => one === kind).length;
      if (kind === stopAt && !told) {
        told = true;
        child.kill('SIGTERM');
        while (!said.includes('stopped by') && child.exitCode === null && child.signalCode === null) await sleep(5);
      }
      const given = await answer(call, n, child);
      log.push(`answered ${kind}`);
      if (given === null) return void request.socket.destroy();
      const [status, body] = given ?? healthy(call);
      response.writeHead(status, { 'content-type': typeof body === 'string' ? 'text/plain' : 'application/json' });
      response.end(body === null ? '' : typeof body === 'string' ? body : JSON.stringify(body));
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  writeFileSync(join(dir, 'sites.json'), JSON.stringify(sites));
  const child = spawn(process.execPath, [runner, ...args], {
    env: {
      ...process.env,
      PATH: `${join(dir, 'bin')}${delimiter}${process.env.PATH}`,
      KAGE_FIELD: '1',
      KAGE_FIELD_SITES: join(dir, 'sites.json'),
      KAGE_FIELD_DIR: join(dir, 'private'),
      KAGE_API_URL: `http://127.0.0.1:${server.address().port}`,
      KAGE_FIELD_KEY: `kage_${'0'.repeat(32)}_test`,
      KAGE_FIELD_POSTGRES: 'a-stand-in',
      KAGE_FIELD_POLL_S: '0.01',
      KAGE_FIELD_FLUSH_S: '0',
      KAGE_FIELD_RETRY_S: '0.001',
    },
  });
  let said = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (chunk) => (said += chunk));
  const status = await new Promise((resolve) => child.on('close', resolve));
  await new Promise((resolve) => server.close(resolve));
  const at = join(dir, 'private', 'records', 'site-7-pass1.json');
  return { status, said, calls, log, record: existsSync(at) ? JSON.parse(readFileSync(at, 'utf8')) : null };
}

const LOOK = `GET /v1/jobs/${JOB}`;
const CANCEL = `POST /v1/jobs/${JOB}/cancel`;
const CLOSE = 'DELETE /v1/sessions/{id}';

test('a batch goes on through errors that pass', async () => {
  const ran = await field(['run', '7'], {
    answer: (call, n) => (call === LOOK && n === 1 ? [503, {}] : call === LOOK && n === 2 ? null : call === 'GET /v1/admin/pool' && n === 2 ? [500, {}] : undefined),
  });
  assert.equal(ran.status, 0, ran.said);
  assert.equal(ran.record.ended, 'succeeded');
  assert.ok(!ran.calls.includes(CANCEL), ran.said);
  assert.equal(ran.calls.filter((call) => call === CLOSE).length, 1);
  assert.match(ran.said, /the look at the crawl failed .*; try 2 of 6 follows/);
});

test('a batch that can no longer be watched is cancelled, and its session closed', async () => {
  for (const lasting of [[503, {}], null, [404, {}]]) {
    const ran = await field(['run', '7'], { answer: (call) => (call === LOOK ? lasting : undefined) });
    assert.equal(ran.status, 1, ran.said);
    assert.ok(ran.calls.indexOf(CANCEL) > 0, ran.said);
    assert.ok(ran.calls.indexOf(CLOSE) > ran.calls.indexOf(CANCEL), ran.said);
    assert.match(ran.said, new RegExp(`no longer watched; its record: .record 7 --job ${JOB}`));
    // One that is refused is not asked for six times.
    assert.equal(ran.calls.filter((call) => call === LOOK).length, lasting?.[0] === 404 ? 1 : 6);
  }
});

test('a runner that is told to stop ends its batch first', async () => {
  // While it watches, and while the crawl is still on its way to Kage.
  for (const stopAt of [LOOK, 'POST /v1/jobs']) {
    const ran = await field(['run', '7'], { stopAt, states: ['running'] });
    assert.equal(ran.status, 1, ran.said);
    assert.match(ran.said, /stopped by SIGTERM: ending the batch; if this does not get to its end: /);
    assert.ok(ran.calls.indexOf(CANCEL) > 0, ran.said);
    assert.ok(ran.calls.indexOf(CLOSE) > ran.calls.indexOf(CANCEL), ran.said);
    assert.match(ran.said, new RegExp(`no longer watched; its record: .record 7 --job ${JOB}`));
    // Only the crawl that is on its way has no id to give yet.
    assert.equal(/look for a crawl of the round among the running jobs/.test(ran.said), stopAt === 'POST /v1/jobs', ran.said);
  }
});

const count = (ran, call) => ran.calls.filter((one) => one === call).length;

test('a stopped runner begins no crawl, and ends one it may have begun', async () => {
  const refused = await field(['run', '7'], { stopAt: 'POST /v1/jobs', answer: (call) => (call === 'POST /v1/jobs' ? [503, {}] : undefined) });
  assert.equal(refused.status, 1, refused.said);
  assert.equal(count(refused, 'POST /v1/jobs'), 1, refused.said);
  assert.ok(!refused.calls.includes(CANCEL));
  assert.match(refused.said, /WARNING: no answer to the crawl request came: look for a crawl/);
  // Its answer was lost: the same request again says which crawl it was.
  const lost = await field(['run', '7'], { stopAt: 'POST /v1/jobs', states: ['running'], answer: (call, n) => (call === 'POST /v1/jobs' && n === 1 ? null : undefined) });
  assert.equal(count(lost, 'POST /v1/jobs'), 2, lost.said);
  assert.ok(lost.calls.indexOf(CANCEL) > 0, lost.said);
  // Stopped before it: none is asked for.
  const before = await field(['run', '7'], { stopAt: 'POST /v1/sessions' });
  assert.ok(!before.calls.includes('POST /v1/jobs'), before.said);
});

test('a session on its way when the runner is stopped is closed after it opened, and no other is opened', async () => {
  const other = { id: 'the-session', persona: { id: 'another', engine: 'firefox', country: 'FR' } };
  const ran = await field(['run', '7'], { stopAt: 'POST /v1/sessions', answer: async (call) => {
    if (call !== 'POST /v1/sessions') return undefined;
    // Time for a close that does not wait for this answer.
    await sleep(300);
    return [201, other];
  } });
  assert.equal(ran.status, 1, ran.said);
  assert.equal(count(ran, 'POST /v1/sessions'), 1, ran.said);
  const opened = ran.log.indexOf('answered POST /v1/sessions');
  assert.ok(opened > 0 && ran.log.indexOf(CLOSE) > opened, ran.log.join('\n'));
});

test('a runner stopped after its batch says how to make the record', async () => {
  const ran = await field(['run', '7'], { stopAt: CLOSE });
  assert.equal(ran.status, 1, ran.said);
  assert.ok(!ran.calls.includes(CANCEL), ran.said);
  assert.match(ran.said, /closing the session: done/);
  assert.match(ran.said, new RegExp(`the batch ended and has no record \\(the runner was stopped by SIGTERM\\).*record 7 --job ${JOB}`));
  assert.equal(ran.record, null);
});

test('another signal ends a stopped runner on the spot, one of the same moment does not', async () => {
  // The cancel is never answered, so only the last signal can end it.
  const ran = await field(['run', '7'], {
    stopAt: LOOK,
    states: ['running'],
    answer: async (call, n, child) => {
      if (call !== CANCEL || n > 1) return undefined;
      const ended = new Promise((resolve) => child.on('exit', resolve));
      await sleep(1100);
      child.kill('SIGINT');
      await ended;
      return null;
    },
  });
  assert.equal(ran.status, 1, ran.said);
  assert.ok(!ran.calls.includes(CLOSE), ran.said);
  const twice = await field(['run', '7'], { stopAt: LOOK, states: ['running'], answer: (call, n, child) => { if (call === LOOK && n === 1) child.kill('SIGHUP'); } });
  assert.ok(twice.calls.includes(CANCEL) && twice.calls.includes(CLOSE), twice.said);
});

test('a persona a site refused is not sent there while it cools', async () => {
  const cooled = (domain) => field(['run', '7'], { cooledBefore: [{ domain, cooling_until: hoursOn(5) }] });
  const own = await cooled('help.shop.example');
  assert.equal(own.status, 1, own.said);
  assert.match(own.said, /refused: the site refused its persona, which cools until /);
  assert.ok(!own.calls.includes('POST /v1/sessions') && !own.calls.includes('POST /v1/jobs'));
  // A host that is none of the site's holds nothing, until a page was sent there.
  assert.equal((await cooled('queue.vendor.test')).status, 0);
  await field(['run', '7'], { items: [page(0, { final_url: 'https://queue.vendor.test/wall' })] });
  assert.match((await cooled('queue.vendor.test')).said, /refused: the site refused its persona/);
});

test('a session is never left open without a word', async () => {
  // Its answer was lost, so nobody knows whether it was opened.
  const lost = await field(['run', '7'], { answer: (call) => (call === 'POST /v1/sessions' ? null : undefined) });
  assert.equal(lost.status, 1, lost.said);
  assert.equal(lost.calls.filter((call) => call === CLOSE).length, 1, lost.said);
  assert.ok(!lost.calls.includes('POST /v1/jobs'));
  assert.doesNotMatch(lost.said, /no answer to the crawl request/);
  // It cannot be closed at the batch's own end: said, and recorded all the same.
  const open = await field(['run', '7'], { answer: (call) => (call.startsWith('DELETE') ? [503, {}] : undefined) });
  assert.equal(open.status, 0, open.said);
  assert.match(open.said, /WARNING: closing the session failed .*: do it by hand, DELETE \/v1\/sessions\//);
  assert.equal(open.record.ended, 'succeeded');
});

test('a batch that ended and cannot be recorded says how it can be', async () => {
  const ran = await field(['run', '7'], { answer: (call) => (call === 'GET /metrics' ? [503, {}] : undefined) });
  assert.equal(ran.status, 1);
  assert.match(ran.said, new RegExp(`the batch ended and has no record .*record 7 --job ${JOB}`));
});

test('a block shown off the site ends the day by its cooldown there', async () => {
  const wall = { outcome: 'forbidden', status: 403, final_url: 'https://queue.vendor.test/wall', block: { vendor: 'generic', type: 'access_denied', confidence: 0.95 } };
  const ran = await field(['run', '7'], { items: [page(0, wall)], cooldowns: [{ domain: 'queue.vendor.test', cooling_until: hoursOn(20) }], states: ['running'] });
  assert.match(ran.record.ended, /^cancelled by the runner: a block \(forbidden\) cools the persona until /, ran.said);
  // Who showed it is not said: the runner does not go on in doubt.
  const nameless = await field(['run', '7'], { items: [page(0, { ...wall, final_url: null })], states: ['running'] });
  assert.match(nameless.record.ended, /^cancelled by the runner: a block \(forbidden\) on an address the result does not name/, nameless.said);
});

test('the crawl of an earlier run keeps its own beginning', async () => {
  const first = await field(['run', '7']);
  const again = await field(['run', '7'], { answer: (call) => (call === 'POST /v1/jobs' ? [200, { id: JOB, state: 'running', created_at: new Date().toISOString() }] : undefined) });
  assert.equal(again.status, 0, again.said);
  assert.deepEqual([again.record.bytes, again.record.started_at], [first.record.bytes, first.record.started_at]);
});

test('what cannot be ended is said, with the call to make by hand', async () => {
  const ran = await field(['run', '7'], { answer: (call) => (call === LOOK || call === CANCEL ? [503, {}] : undefined) });
  assert.equal(ran.status, 1, ran.said);
  assert.match(ran.said, new RegExp(`WARNING: cancelling the crawl failed .*: do it by hand, POST /v1/jobs/${JOB}/cancel`));
  assert.ok(ran.calls.includes(CLOSE), 'the session is closed all the same');
});

test('a block ends the day by the cooldown Kage booked, not by the outcome', async () => {
  const items = [page(0, { outcome: 'forbidden', status: 403, block: { vendor: 'akamai', type: 'access_denied', confidence: 0.95 } })];
  const long = await field(['run', '7'], { items, cooldowns: [{ domain: 'shop.example', cooling_until: hoursOn(20) }], states: ['running'] });
  assert.equal(long.status, 0, long.said);
  assert.match(long.record.ended, /^cancelled by the runner: a block \(forbidden\) cools the persona until /);
  const short = await field(['run', '7'], { items, cooldowns: [{ domain: 'shop.example', cooling_until: hoursOn(1) }] });
  assert.equal(short.status, 0, short.said);
  assert.equal(short.record.ended, 'succeeded');
  assert.match(short.said, /a block \(forbidden\) cools the persona until .*; the day goes on/);
});

test('a Kage that does not say until when a persona cools gets no batch', async () => {
  const ran = await field(['run', '7'], { cooldowns: undefined, answer: (call) => (call === `GET /v1/admin/personas/${PERSONA}` ? [200, { id: PERSONA, state: 'active', ready: true, engine: 'firefox', country: 'FR' }] : undefined) });
  assert.equal(ran.status, 1);
  assert.match(ran.said, /refused: this Kage does not say until when a persona cools/);
  assert.ok(!ran.calls.includes('POST /v1/sessions') && !ran.calls.includes('POST /v1/jobs'));
});

test('a batch is charged its own bytes, by its run and by its record made again', async () => {
  const ran = await field(['run', '7']);
  assert.deepEqual([ran.record.bytes, ran.record.bytes_before], [2_000_000, 5_000_000], ran.said);
  const again = await field(['record', '7', '--job', JOB]);
  assert.equal(again.status, 0, again.said);
  assert.deepEqual([again.record.bytes, again.record.bytes_before], [2_000_000, 5_000_000]);
  assert.equal(again.record.started_at, ran.record.started_at);
  // One made where the batch was not run cannot know, and says so.
  rmSync(join(dir, 'private'), { recursive: true });
  const elsewhere = await field(['record', '7', '--job', JOB]);
  assert.deepEqual([elsewhere.record.bytes, elsewhere.record.bytes_before], [7_000_000, null]);
  assert.match(elsewhere.said, /WARNING: no count of the site's bytes from before the batch/);
});

test('a document that is gone is no consent read, and no reason to have no record', async () => {
  const items = [page(0, { artifacts: { dom_html: 'gone' } }), page(1, { artifacts: { dom_html: 'kept' } })];
  const ran = await field(['run', '7', '--dom'], {
    items,
    answer: (call) => (call === 'GET /v1/artifacts/gone' ? [404, {}] : call === 'GET /v1/artifacts/kept' ? [200, '<div id="onetrust-banner-sdk">'] : undefined),
  });
  assert.equal(ran.status, 0, ran.said);
  assert.deepEqual(ran.record.pages.map((one) => [one.consent, one.consent_unread]), [[undefined, 'the document is gone'], ['onetrust', undefined]]);
});

test('a report that names a host a page was sent to is not written', async () => {
  await field(['run', '7'], { items: [page(0, { final_url: 'https://www.parent-group.test/', redirects: ['https://www.parent-group.test/'] })] });
  const file = join(dir, 'report.md');
  writeFileSync(join(dir, 'epilogue.md'), 'It belongs to parent-group.test.\n');
  const refused = await field(['report', file, '--epilogue', join(dir, 'epilogue.md')]);
  assert.equal(refused.status, 1);
  assert.match(refused.said, /the report would carry the name "parent-group.test", the name "parent-group": nothing written/);
  assert.ok(!existsSync(file));
  const written = await field(['report', file]);
  assert.equal(written.status, 0, written.said);
});

test('the entry of a control is under its anonymous key', async () => {
  sites.sites = [{ ...sites.sites[0], index: 'C1', control: true, persona: undefined }];
  const ran = await field(['entry', 'C1']);
  assert.match(ran.said, /^ {2}"site-c1\.example": # site C1\n/);
});
