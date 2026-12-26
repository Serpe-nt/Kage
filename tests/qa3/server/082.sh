#!/usr/bin/env bash
# try: pairs at one instant, many times each: cached fetches, the last free place of a key, cancel against end and list, session end against use, purge against send, rotate against revoke
# limit: 40m
#
# The numbers in the checks are those of "Expected" in agents/082.md.
#
# The pairs are sent by one node process (below), each request on a connection
# of its own, so that the two leave within a millisecond or at an offset drawn
# from the seed it prints. The sites' own logs say what was asked. Controls show
# that the witnesses can say no: the same pair without a cache is two visits,
# two jobs with room for both are both taken, a live key answers the probe.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE__JOBS__MAX_OPEN_PER_KEY=2 KAGE__JOBS__MAX_ITEMS=10 \
    KAGE__JOBS__MAX_QUEUED_ITEMS_PER_KEY=10 KAGE__SESSIONS__MAX_OPEN_PER_KEY=2 || exit 3
for h in a b c d e; do serve "try-${h}.test" "${HERE}/site.mjs" || exit 3; done
client_key fetch,jobs,crawl,sessions '"requests_per_minute":100000,"max_concurrent":64' || exit 3

work="$(mktemp --directory)"
cat > "${work}/pairs.mjs" <<'JS'
import http from 'node:http';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const { BASE, RUN_DIR, WORLD, HOOKS, HOOK_SECRET } = process.env;
const CLIENT = readFileSync(`${RUN_DIR}/client.token`, 'utf8').trim();
const FIRST_ADMIN = readFileSync(`${RUN_DIR}/admin.token`, 'utf8').trim();
const seed = Number(process.env.SEED);
let state = seed;
const rnd = () => (state = (state * 48271) % 2147483647) / 2147483647;
const between = (a, b) => Math.round(a + rnd() * (b - a));
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const begun = Date.now();
const since = () => ((Date.now() - begun) / 1000).toFixed(0);
const say = (line) => console.log(line);
say(`     seed ${seed}`);

// --- requests ----------------------------------------------------------------
const odd = [];
let sent = 0;
function once({ method, path, token, body, headers = {}, delay = 0 }) {
  return new Promise((resolve) => {
    setTimeout(() => {
      sent += 1;
      const data = body === undefined ? null : JSON.stringify(body);
      const t0 = Date.now();
      const all = { ...headers };
      if (token) all.authorization = `Bearer ${token}`;
      if (data !== null) {
        all['content-type'] = 'application/json';
        all['content-length'] = Buffer.byteLength(data);
      }
      const done = (status, text, got) => {
        let json = null;
        try { json = JSON.parse(text); } catch {}
        resolve({ status, body: json, text, headers: got, ms: Date.now() - t0 });
      };
      const request = http.request(BASE + path, { method, agent: false, headers: all }, (response) => {
        const chunks = [];
        response.on('data', (chunk) => chunks.push(chunk));
        response.on('end', () => done(response.statusCode, Buffer.concat(chunks).toString('utf8'), response.headers));
        response.on('error', (error) => done(0, String(error.message), {}));
      });
      request.setTimeout(90000, () => request.destroy(new Error('no answer in 90 s')));
      request.on('error', (error) => done(0, String(error.message), {}));
      request.end(data ?? undefined);
    }, delay);
  });
}
/** An answer as it may be printed: never a token. */
const show = (a) => `${a.status} ${String(a.body ? JSON.stringify({ ...a.body, token: undefined, raw_body: undefined, attempts: undefined }) : a.text).slice(0, 350)}`;
async function send(request) {
  const answer = await once(request);
  if (answer.status === 0 || answer.status >= 500) odd.push(`[${since()} s] ${request.method} ${request.path.slice(0, 80)} -> ${show(answer)}`);
  return answer;
}
/** Two at one instant; `offset` > 0 sends the second that many ms later. */
const pair = (one, other, offset = 0) =>
  Promise.all([send({ ...one, delay: Math.max(0, -offset) }), send({ ...other, delay: Math.max(0, offset) })]);
const code = (a) => a.body?.code;
const statuses = (answers) => answers.map((a) => a.status).sort().join('+');

// --- checks ------------------------------------------------------------------
const books = new Map();
function must(n, holds, sample) {
  const entry = books.get(n) ?? { total: 0, bad: [] };
  entry.total += 1;
  if (!holds) entry.bad.push(`[${since()} s] ${typeof sample === 'function' ? sample() : sample}`);
  books.set(n, entry);
}
let failed = 0;
let unmet = 0;
function verdict(n, text) {
  const entry = books.get(n);
  books.delete(n);
  if (!entry) { unmet += 1; say(`NOT MET ${n}: ${text} (never checked)`); return; }
  if (entry.bad.length === 0) { say(`ok ${n}: ${text} (${entry.total} checks)`); return; }
  failed += 1;
  say(`not ok ${n}: ${text} (${entry.bad.length} of ${entry.total} checks)`);
  for (const one of entry.bad.slice(0, 6)) say(`     | ${one.slice(0, 700)}`);
}
function phase(what, holds) {
  if (!holds) { unmet += 1; say(`NOT MET phase: ${what}`); } else say(`     phase reached: ${what}`);
}
const tally = () => {
  const counts = {};
  const add = (key) => { counts[key] = (counts[key] ?? 0) + 1; };
  return { add, counts, of: (key) => counts[key] ?? 0, text: () => JSON.stringify(counts) };
};
async function section(name, run) {
  say(`==> [${since()} s] ${name}`);
  try { await run(); } catch (error) { failed += 1; say(`not ok section "${name}" threw: ${error.stack}`); }
}
/** No section starts a round past this many seconds: the try has to end. */
const late = (limit) => (Date.now() - begun) / 1000 > limit;

// --- the world ---------------------------------------------------------------
const inside = (url) => JSON.parse(execFileSync('bash', ['/scripts/qa/stack.sh', 'get', WORLD, url], { maxBuffer: 1 << 26 }).toString());
const siteLog = (site) => inside(`http://${site}/__log`);
const times = (log, url) => log.filter((one) => one.url === url).length;

let ADMIN = FIRST_ADMIN;
let keys = 0;
async function newKey(scopes, more = {}) {
  keys += 1;
  const body = { name: `try082-${keys}`, scopes, requests_per_minute: 100000, max_concurrent: 64, ...more };
  const answer = await send({ method: 'POST', path: '/v1/admin/keys', token: ADMIN, body });
  if (answer.status !== 201) throw new Error(`no key: ${show(answer)}`);
  return { token: answer.body.token, id: answer.body.key.id };
}
const get = (path, token = CLIENT) => send({ method: 'GET', path, token });
const post = (path, body, token = CLIENT, headers) => send({ method: 'POST', path, body, token, headers });
const del = (path, token = CLIENT) => send({ method: 'DELETE', path, token });
const ENDED = ['succeeded', 'partial', 'failed', 'cancelled'];
async function jobUntil(id, token, holds, seconds, every = 100) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    const answer = await get(`/v1/jobs/${id}`, token);
    if (answer.status !== 200 || holds(answer.body) || Date.now() > end) return answer;
    await sleep(every);
  }
}
const jobEnd = (id, token = CLIENT, seconds = 60, every = 100) => jobUntil(id, token, (job) => ENDED.includes(job.state), seconds, every);
async function cancelAndWait(id, token = CLIENT) {
  await post(`/v1/jobs/${id}/cancel`, undefined, token);
  const answer = await jobEnd(id, token);
  if (!ENDED.includes(answer.body?.state)) throw new Error(`job ${id} did not end after its cancel: ${show(answer)}`);
  return answer;
}

// --- A: the same fetch at once -----------------------------------------------
await section('1-3: the same fetch with cache_ttl_s, twice at once', async () => {
  const fetch = (url, level, ttl = true) => ({ method: 'POST', path: '/v1/fetch', token: CLIENT,
    body: { url, level, include: ['raw'], ...(ttl ? { cache_ttl_s: 600 } : {}) } });

  // Control: without the cache the same pair is two visits.
  const plain = fetch('http://try-a.test/page/900?ms=200', 0, false);
  await pair(plain, plain);
  const control = times(siteLog('try-a.test'), '/page/900?ms=200');
  say(`     control: without cache_ttl_s the pair asked the site ${control} times`);
  phase('the site log counts two visits of a pair without a cache', control === 2);

  async function one(n, host, level, i, ms, offset, rounds) {
    const path = `/page/${i}?ms=${ms}`;
    const request = fetch(`http://${host}${path}`, level);
    const both = await pair(request, request, offset);
    const ok = both.every((a) => a.status === 200 && a.body?.outcome === 'ok');
    must(n, ok, () => `round ${i} offset ${offset}: ${both.map(show).join(' || ')}`);
    if (!ok) return;
    const hits = both.filter((a) => a.body.cached === true);
    must(n, hits.length === 1, () => `round ${i} offset ${offset}: ${hits.length} cached: ${both.map(show).join(' || ')}`);
    must(n, both[0].body.id !== both[1].body.id, `round ${i}: one id for two`);
    for (const hit of hits) must(n, hit.body.attempts.length === 0 && !!hit.body.cached_at, () => `round ${i}: the hit: ${show(hit)}`);
    for (const a of both) {
      must(n, String(a.body.raw_body).includes(`This is page ${i}.`), () => `round ${i}: no body: ${show(a)}`);
      const stored = await get(`/v1/results/${a.body.id}`);
      must(n, stored.status === 200 && stored.body?.state === 'finished', () => `round ${i}: its result: ${show(stored)}`);
    }
    rounds.push(path);
  }

  const zero = [];
  for (let i = 1; i <= 50 && !late(150); i += 1) await one(1, 'try-a.test', 0, i, 200, i <= 35 ? between(-2, 2) : between(3, 320), zero);
  let log = siteLog('try-a.test');
  for (const path of zero) must(1, times(log, path) === 1, () => `${path} was asked ${times(log, path)} times`);
  verdict(1, `level 0: two at once are one visit, one answer cached (${zero.length} pairs)`);

  const three = [];
  for (let i = 1; i <= 6 && !late(230); i += 1) await one(2, 'try-b.test', 3, i, 100, between(-2, 2), three);
  log = siteLog('try-b.test');
  for (const path of three) must(2, times(log, path) === 1, () => `${path} was asked ${times(log, path)} times`);
  verdict(2, `level 3: two at once are one visit (${three.length} pairs)`);

  const asked = [];
  for (let i = 1; i <= 25 && !late(280); i += 1) {
    const path = `/status/404?i=${i}&ms=150`;
    const request = fetch(`http://try-d.test${path}`, 0);
    const both = await pair(request, request, i <= 18 ? between(-2, 2) : between(3, 200));
    must(3, both.every((a) => a.status === 200 && a.body?.cached === false && a.body?.status === 404), () => `round ${i}: ${both.map(show).join(' || ')}`);
    asked.push(path);
  }
  log = siteLog('try-d.test');
  for (const path of asked) must(3, times(log, path) === 2, () => `${path} was asked ${times(log, path)} times`);
  verdict(3, `a page that is not kept: the second makes its own visit (${asked.length} pairs)`);
});

// --- B: the key's last free place --------------------------------------------
const fast = await newKey(['admin']);
ADMIN = fast.token;

await section('4-6: two jobs at the last free place of a key', async () => {
  // A key whose day is spent: its jobs wait (paused) and ask no site.
  const key = await newKey(['fetch', 'jobs', 'crawl'], { daily_page_budget: 1 });
  const spent = await post('/v1/fetch', { url: 'http://try-e.test/page/1000', level: 0 }, key.token);
  must('4', spent.status === 200, () => `the fetch that spends the budget: ${show(spent)}`);
  const url = (tag) => `http://try-e.test/page/${tag}`;
  const bodyOf = (kind, tag) => kind === 'batch' ? { type: 'batch', urls: [url(tag)], defaults: { level: 0 } }
    : kind === 'crawl' ? { type: 'crawl', seeds: [url(tag)], max_pages: 1, use_sitemaps: false, defaults: { level: 0 } }
      : { type: 'flow', level: 2, actions: [{ action: 'goto', url: url(tag) }] };
  const job = (body, headers) => ({ method: 'POST', path: '/v1/jobs', token: key.token, body, headers });
  const limited = (a) => a.status === 429 && code(a) === 'jobs_limited' && !!a.headers['retry-after'];
  const kinds = ['batch', 'crawl', 'flow'];
  const taken = async (answers) => { for (const a of answers) if (a.status === 201 || a.status === 200) await cancelAndWait(a.body.id, key.token); };

  // Control: with room for both, both are taken.
  const roomy = await pair(job(bodyOf('batch', 'c1')), job(bodyOf('batch', 'c2')));
  phase('with two places free both jobs of a pair are taken', statuses(roomy) === '201+201');
  await taken(roomy);

  const hold = await post('/v1/jobs', bodyOf('batch', 'hold'), key.token);
  if (hold.status !== 201) throw new Error(`no holder: ${show(hold)}`);
  const waiting = await jobUntil(hold.body.id, key.token, (j) => j.state === 'paused', 20);
  phase(`the holder waits (${waiting.body?.state}, ${waiting.body?.paused?.reason}) and keeps its place`, waiting.body?.state === 'paused');

  const seen = tally();
  for (let i = 1; i <= 50 && !late(330); i += 1) {
    const [x, y] = [kinds[between(0, 2)], kinds[between(0, 2)]];
    const both = await pair(job(bodyOf(x, `a${i}`)), job(bodyOf(y, `b${i}`)), between(-2, 2));
    seen.add(statuses(both));
    const refused = both.find((a) => a.status === 429);
    must('4', statuses(both) === '201+429' && limited(refused) && refused.body.open_jobs === 2 && refused.body.max_open_jobs === 2,
      () => `round ${i} ${x}/${y}: ${both.map(show).join(' || ')}`);
    await taken(both);
  }
  say(`     open jobs: ${seen.text()}`);
  verdict('4', 'one place free: exactly one job of two, the other 429 jobs_limited with the counts');

  const replays = tally();
  for (let i = 1; i <= 50 && !late(390); i += 1) {
    const body = bodyOf(kinds[between(0, 2)], `i${i}`);
    const one = job(body, { 'idempotency-key': `try082-${i}` });
    const both = await pair(one, one, i <= 40 ? between(-2, 2) : between(1, 15));
    replays.add(statuses(both));
    const replay = both.find((a) => a.status === 200);
    const made = both.find((a) => a.status === 201);
    must('6', !!replay && !!made && replay.headers['idempotency-replayed'] === 'true' && replay.body.id === made.body.id,
      () => `round ${i}: ${both.map(show).join(' || ')}`);
    const again = await send(one);
    must('6', !made || (again.status === 200 && again.body?.id === made.body.id), () => `round ${i}: sent again while the key is full: ${show(again)}`);
    await taken(both.filter((a) => a.status === 201));
  }
  say(`     one Idempotency-Key twice: ${replays.text()}`);
  verdict('6', 'the same Idempotency-Key twice at the last place: one job and a replay');

  await cancelAndWait(hold.body.id, key.token);
  const six = (tag) => ({ type: 'batch', urls: [1, 2, 3, 4, 5, 6].map((n) => url(`${tag}-${n}`)), defaults: { level: 0 } });
  const items = tally();
  for (let i = 1; i <= 50 && !late(440); i += 1) {
    const both = await pair(job(six(`m${i}`)), job(six(`n${i}`)), between(-2, 2));
    items.add(statuses(both));
    const refused = both.find((a) => a.status === 429);
    must('5', statuses(both) === '201+429' && limited(refused) && refused.body.max_queued_items === 10, () => `round ${i}: ${both.map(show).join(' || ')}`);
    await taken(both);
  }
  say(`     waiting items: ${items.text()}`);
  verdict('5', 'two jobs that fit one by one and not together: exactly one');
  const log = siteLog('try-e.test');
  must(0, !log.some((one) => one.url !== '/page/1000' && /\/page\/(c1|c2|hold|[abimn]\d)/.test(one.url)),
    () => `jobs of a key whose day is spent asked the site: ${JSON.stringify(log.slice(-5))}`);
});

await section('7: two sessions at the last free place', async () => {
  const key = await newKey(['sessions']);
  const open = (id) => ({ method: 'POST', path: '/v1/sessions', token: key.token, body: { id } });
  const end = (id) => del(`/v1/sessions/${id}`, key.token);
  const roomy = await pair(open('c1'), open('c2'));
  phase('with two places free both sessions of a pair open', statuses(roomy) === '201+201');
  await end('c1');
  await end('c2');
  const held = await send(open('holder'));
  must('7', held.status === 201, () => `the holder: ${show(held)}`);
  for (let i = 1; i <= 50 && !late(470); i += 1) {
    const both = await pair(open(`a${i}`), open(`b${i}`), between(-2, 2));
    const refused = both.find((a) => a.status === 429);
    must('7', statuses(both) === '201+429' && code(refused) === 'sessions_limited' && refused.body.open_sessions === 2,
      () => `round ${i}: ${both.map(show).join(' || ')}`);
    for (const a of both) if (a.status === 201) await end(a.body.id);
  }
  for (let i = 1; i <= 25 && !late(490); i += 1) {
    const both = await pair(open(`s${i}`), open(`s${i}`), between(-2, 2));
    must('7', statuses(both) === '200+201' && both[0].body.persona.id === both[1].body.persona.id,
      () => `same id, round ${i}: ${both.map(show).join(' || ')}`);
    await end(`s${i}`);
  }
  verdict('7', 'one place free: one session of two; one id twice: 201 and 200, one persona');
});

await section('8: the last page of the day, and the one place in flight', async () => {
  const paths = [];
  for (let i = 1; i <= 50 && !late(520); i += 1) {
    const key = await newKey(['fetch'], { daily_page_budget: 1 });
    const one = (side) => ({ method: 'POST', path: '/v1/fetch', token: key.token, body: { url: `http://try-a.test/page/${i}?ms=150&day=${side}`, level: 0 } });
    const both = await pair(one('x'), one('y'), between(-2, 2));
    const refused = both.find((a) => a.status === 429);
    must('8', statuses(both) === '200+429' && code(refused) === 'budget_exhausted', () => `budget, round ${i}: ${both.map(show).join(' || ')}`);
    paths.push(i);
  }
  const log = siteLog('try-a.test');
  for (const i of paths) {
    const got = times(log, `/page/${i}?ms=150&day=x`) + times(log, `/page/${i}?ms=150&day=y`);
    must('8', got === 1, () => `budget, round ${i}: the site was asked ${got} times for a day of one page`);
  }
  const key = await newKey(['fetch'], { max_concurrent: 1 });
  for (let i = 1; i <= 50 && !late(540); i += 1) {
    const one = (side) => ({ method: 'POST', path: '/v1/fetch', token: key.token, body: { url: `http://try-a.test/page/${i}?ms=150&flight=${side}`, level: 0 } });
    const both = await pair(one('x'), one('y'), between(-2, 2));
    const refused = both.find((a) => a.status === 429);
    must('8', statuses(both) === '200+429' && code(refused) === 'concurrency_limited', () => `in flight, round ${i}: ${both.map(show).join(' || ')}`);
  }
  verdict('8', 'a day of one page and one place in flight: one of two, the other 429');
});

// --- C: rotate and revoke ----------------------------------------------------
await section('17-19: rotate and revoke at once', async () => {
  const probe = async (token) => get('/v1/results/00000000-0000-7000-8000-000000000001', token);
  const dead = (a) => a.status === 401 && ['invalid_key', 'key_disabled'].includes(code(a));
  const rotate = (id) => ({ method: 'POST', path: `/v1/admin/keys/${id}/rotate`, token: ADMIN });
  const revoke = (id) => ({ method: 'DELETE', path: `/v1/admin/keys/${id}`, token: ADMIN });

  const live = await newKey(['fetch']);
  const alive = await probe(live.token);
  phase(`a live key answers the probe 404 (${alive.status})`, alive.status === 404);

  const seen = tally();
  const made = [];
  for (let i = 1; i <= 50 && !late(570); i += 1) {
    const key = await newKey(['fetch']);
    const [off, turned] = await pair(revoke(key.id), rotate(key.id), between(-3, 3));
    seen.add(`${off.status}/${turned.status}`);
    must('17', off.status === 200 && off.body?.active === false, () => `round ${i}: revoke ${show(off)}`);
    must('17', turned.status === 200 || (turned.status === 409 && code(turned) === 'conflict'), () => `round ${i}: rotate ${show(turned)}`);
    const old = await probe(key.token);
    must('17', dead(old), () => `round ${i}: the old token after both: ${show(old)}`);
    if (turned.status === 200) {
      const fresh = await probe(turned.body.token);
      must('17', dead(fresh), () => `round ${i}: the new token of a revoked key: ${show(fresh)}`);
    }
    made.push(key.id);
  }
  const list = await get('/v1/admin/keys', ADMIN);
  for (const id of made) {
    const entry = list.body?.keys?.find((k) => k.id === id);
    must('17', !entry || entry.active === false, () => `key ${id} is listed as ${JSON.stringify(entry)}`);
  }
  say(`     revoke/rotate: ${seen.text()}`);
  verdict('17', 'after a revoke and a rotation at once no token of the key opens anything');

  for (let i = 1; i <= 50 && !late(595); i += 1) {
    const key = await newKey(['fetch']);
    const both = await pair(rotate(key.id), rotate(key.id), between(-2, 2));
    must('18', statuses(both) === '200+200', () => `round ${i}: ${both.map(show).join(' || ')}`);
    const old = await probe(key.token);
    must('18', dead(old), () => `round ${i}: the old token: ${show(old)}`);
    if (statuses(both) !== '200+200') continue;
    const tried = [await probe(both[0].body.token), await probe(both[1].body.token)];
    must('18', statuses(tried) === '401+404', () => `round ${i}: the two new tokens: ${tried.map((a) => a.status).join(' and ')}`);
  }
  verdict('18', 'two rotations at once: both 200, exactly one new token works');

  for (let i = 1; i <= 50 && !late(615); i += 1) {
    const key = await newKey(['fetch']);
    const turn = i % 2 === 0;
    const fetch = { method: 'POST', path: '/v1/fetch', token: key.token, body: { url: `http://try-a.test/page/${i}?ms=50&key=${i}`, level: 0 } };
    const [changed, got] = await pair(turn ? rotate(key.id) : revoke(key.id), fetch, between(-4, 4));
    must('19', changed.status === 200, () => `round ${i}: ${turn ? 'rotate' : 'revoke'}: ${show(changed)}`);
    must('19', got.status === 200 || (got.status === 401 && code(got) === (turn ? 'invalid_key' : 'key_disabled')),
      () => `round ${i}: the fetch beside a ${turn ? 'rotation' : 'revoke'}: ${show(got)}`);
    const after = await send(fetch);
    must('19', after.status === 401, () => `round ${i}: the old token afterwards: ${show(after)}`);
  }
  verdict('19', 'a fetch beside a rotation or a revoke is 200 or 401; afterwards 401');
});

// --- D: end a session and use it ---------------------------------------------
await section('11-12: a session ended while it is used', async () => {
  const key = await newKey(['fetch', 'sessions']);
  const open = (id) => ({ method: 'POST', path: '/v1/sessions', token: key.token, body: { id } });
  const end = (id) => ({ method: 'DELETE', path: `/v1/sessions/${id}`, token: key.token });
  const use = (id, i, level) => ({ method: 'POST', path: '/v1/fetch', token: key.token, body: { url: `http://try-c.test/page/${i}?ms=150&s=${id}`, level, session_id: id } });
  const gone = (a) => a.status === 404 && code(a) === 'session_not_found';
  const seen = tally();
  for (let i = 1; i <= 58 && !late(700); i += 1) {
    const level = i > 50 ? 3 : 1;
    const id = `e${i}`;
    const opened = await send(open(id));
    must('11', opened.status === 201, () => `round ${i}: open: ${show(opened)}`);
    // The delete leaves before the fetch, with it, or while its page is on the way.
    const after = i % 3 === 0 ? between(-10, 3) : between(0, level === 3 ? 2500 : 300);
    const [got, ended] = await pair(use(id, i, level), end(id), after);
    const word = got.status === 200 ? `${got.body.outcome}${got.body.reason ? `:${got.body.reason}` : ''}` : code(got);
    seen.add(`level ${level} ${got.status} ${word}`);
    must('11', ended.status === 204, () => `round ${i} (+${after} ms): delete: ${show(ended)}`);
    must('11', got.status === 200 || (got.status >= 400 && got.status < 500), () => `round ${i} (+${after} ms): the fetch: ${show(got)}`);
    if (got.status === 200) {
      const stored = await get(`/v1/results/${got.body.id}`, key.token);
      must('11', stored.status === 200 && stored.body?.state === 'finished', () => `round ${i}: its result: ${show(stored)}`);
    }
    const look = await get(`/v1/sessions/${id}`, key.token);
    const again = await send(use(id, i, level));
    must('11', gone(look) && gone(again), () => `round ${i}: afterwards: ${show(look)} || ${show(again)}`);
    const reopened = await send(open(id));
    must('11', reopened.status === 201, () => `round ${i}: the id again: ${show(reopened)}`);
    await send(end(id));
  }
  say(`     delete beside a fetch: ${seen.text()}`);
  const count = (prefix) => Object.entries(seen.counts).filter(([k]) => k.includes(prefix)).reduce((sum, [, n]) => sum + n, 0);
  phase('some fetches were answered 200 and some found the session gone', count(' 200 ') >= 5 && count(' 404 ') >= 5);
  verdict('11', 'DELETE 204; the fetch beside it 200 or 4xx; then not found, and the id is free');

  const twice = tally();
  for (let i = 1; i <= 25 && !late(715); i += 1) {
    await send(open(`d${i}`));
    const both = await pair(end(`d${i}`), end(`d${i}`), between(-2, 2));
    twice.add(statuses(both));
    must('12', ['204+204', '204+404'].includes(statuses(both)), () => `round ${i}: ${both.map(show).join(' || ')}`);
  }
  const reopen = tally();
  for (let i = 1; i <= 25 && !late(725); i += 1) {
    await send(open(`x${i}`));
    const [ended, opened] = await pair(end(`x${i}`), open(`x${i}`), between(-3, 3));
    reopen.add(`${ended.status}/${opened.status}`);
    must('12', ended.status === 204 && [200, 201].includes(opened.status), () => `delete beside open, round ${i}: ${show(ended)} || ${show(opened)}`);
    const look = await get(`/v1/sessions/x${i}`, key.token);
    // 201: the new one was made after the delete and lives. 200: it was the deleted one.
    must('12', opened.status === 201 ? look.status === 200 : opened.status === 200 ? look.status === 404 : true,
      () => `round ${i}: open said ${opened.status}, then GET ${show(look)}`);
    await send(end(`x${i}`));
  }
  say(`     two deletes: ${twice.text()}; delete/open: ${reopen.text()}`);
  const last = [await send(open('n1')), await send(open('n2')), await send(open('n3'))];
  must('12', last[0].status === 201 && last[1].status === 201 && last[2].status === 429, () => `places after it all: ${last.map(show).join(' || ')}`);
  await send(end('n1'));
  await send(end('n2'));
  verdict('12', 'two deletes, delete beside open: consistent, and no place stays taken');
});

await section('13: a session ended under its batch', async () => {
  const seen = tally();
  for (let i = 1; i <= 10 && !late(750); i += 1) {
    const id = `batch${i}`;
    await post('/v1/sessions', { id });
    const made = await post('/v1/jobs', { type: 'batch', session_id: id, defaults: { level: 1 },
      urls: [`http://try-c.test/page/${i}1?ms=300&job=${i}`, `http://try-c.test/page/${i}2?ms=300&job=${i}`] });
    must('13', made.status === 201, () => `round ${i}: ${show(made)}`);
    await sleep(between(0, 1500));
    const ended = await del(`/v1/sessions/${id}`);
    must('13', ended.status === 204, () => `round ${i}: delete: ${show(ended)}`);
    if (made.status !== 201) continue;
    const done = await jobEnd(made.body.id, CLIENT, 60);
    const items = await get(`/v1/jobs/${made.body.id}/items`);
    const words = (items.body?.items ?? []).map((item) => `${item.state}${item.error ? `:${item.error}` : ''}`);
    seen.add(words.join(','));
    must('13', ENDED.includes(done.body?.state) && words.every((w) => w === 'succeeded' || w.startsWith('failed:session_not_found')),
      () => `round ${i}: job ${done.body?.state}, items ${words.join(', ')}`);
    if (!ENDED.includes(done.body?.state)) await cancelAndWait(made.body.id);
  }
  say(`     items: ${seen.text()}`);
  verdict('13', 'the job ends; every item succeeded or failed session_not_found');
});

// --- E: cancel and end, cancel and list --------------------------------------
await section('9: a cancel about when the job ends', async () => {
  const webhook = { url: `${HOOKS}/082`, secret: HOOK_SECRET };
  const page = (tag, ms) => `http://try-e.test/page/${tag}?ms=${ms}`;
  const kinds = {
    one: { rounds: 24, body: (i) => ({ type: 'batch', urls: [page(`9001${i}`, 400)], defaults: { level: 0 }, webhook }) },
    two: { rounds: 14, body: (i) => ({ type: 'batch', urls: [page(`9002${i}`, 250), page(`9003${i}`, 250)], defaults: { level: 0 }, webhook }) },
    crawl: { rounds: 7, body: (i) => ({ type: 'crawl', seeds: [page(`9004${i}`, 300)], max_pages: 1, use_sitemaps: false, defaults: { level: 0 }, webhook }) },
    flow: { rounds: 7, body: (i) => ({ type: 'flow', level: 2, actions: [{ action: 'goto', url: page(`9005${i}`, 300) }], webhook }) },
    begin: { rounds: 12, body: (i) => ({ type: 'batch', urls: [page(`9006${i}`, 200)], defaults: { level: 0 }, webhook }) },
  };
  const finals = new Map();
  const counted = (job) => job.items.total === job.items.succeeded + job.items.failed + job.items.cancelled + job.items.pending;
  const shaped = (job) => counted(job) && (ENDED.includes(job.state) === !!job.finished_at);
  const seen = tally();
  const when = tally();
  for (const [name, kind] of Object.entries(kinds)) {
    let delay = 10;
    if (name !== 'begin') {
      const measured = [];
      for (let i = 1; i <= 2; i += 1) {
        const made = await post('/v1/jobs', kind.body(`0${i}`));
        if (made.status !== 201) throw new Error(`${name}: ${show(made)}`);
        const t0 = Date.now();
        await jobEnd(made.body.id, CLIENT, 60, 15);
        measured.push(Date.now() - t0);
      }
      delay = Math.min(...measured);
      say(`     ${name}: uncancelled it ends ${measured.join(' and ')} ms after its 201`);
    }
    for (let i = 1; i <= kind.rounds && !late(870); i += 1) {
      const made = await post('/v1/jobs', kind.body(`1${i}`));
      must('9', made.status === 201, () => `${name} ${i}: ${show(made)}`);
      if (made.status !== 201) continue;
      const id = made.body.id;
      const wait = name === 'begin' ? between(0, 60) : Math.max(0, Math.round(delay));
      await sleep(wait);
      const cancel = await post(`/v1/jobs/${id}/cancel`);
      must('9', cancel.status === 200, () => `${name} ${i} (+${wait} ms): cancel: ${show(cancel)}`);
      const done = await jobEnd(id);
      const job = done.body ?? {};
      if (!ENDED.includes(job.state)) { must('9', false, () => `${name} ${i}: it never ended: ${show(done)}`); await cancelAndWait(id); continue; }
      const early = cancel.body;
      const lateOne = ENDED.includes(early?.state);
      when.add(`${name} ${lateOne ? 'after the end' : 'before the end'}`);
      seen.add(`${name} answered ${early?.state} then ${job.state} ${job.items.succeeded}/${job.items.total}`);
      must('9', ['succeeded', 'cancelled'].includes(job.state), () => `${name} ${i} (+${wait} ms): ended ${show(done)}`);
      must('9', shaped(job) && job.items.pending === 0, () => `${name} ${i}: ${show(done)}`);
      must('9', !early?.state || shaped(early), () => `${name} ${i}: the cancel's answer: ${show(cancel)}`);
      if (job.state === 'succeeded') must('9', job.items.succeeded === job.items.total, () => `${name} ${i}: ${show(done)}`);
      if (lateOne) must('9', early.state === job.state && early.finished_at === job.finished_at, () => `${name} ${i}: the cancel said ${early.state} ${early.finished_at}, later ${job.state} ${job.finished_at}`);
      const again = await post(`/v1/jobs/${id}/cancel`);
      must('9', again.status === 200 && again.body?.state === job.state && again.body?.finished_at === job.finished_at,
        () => `${name} ${i}: cancelled again: ${show(again)}`);
      const items = await get(`/v1/jobs/${id}/items`);
      for (const item of items.body?.items ?? []) {
        must('9', ['succeeded', 'failed', 'cancelled'].includes(item.state), () => `${name} ${i}: item ${JSON.stringify(item).slice(0, 300)}`);
        if (!item.request_id) continue;
        const stored = await get(`/v1/results/${item.request_id}`);
        must('9', stored.status === 200 && stored.body?.state === 'finished', () => `${name} ${i}: item ${item.state}, its result: ${show(stored)}`);
      }
      finals.set(id, job.state);
      // Towards the boundary: earlier after a late cancel, later after an early one.
      if (name !== 'begin') delay += (lateOne ? -1 : 1) * between(8, 30);
    }
  }
  say(`     ${when.text()}`);
  say(`     ${seen.text()}`);
  const sum = (word) => Object.entries(when.counts).filter(([k]) => k.includes(word)).reduce((s, [, n]) => s + n, 0);
  phase('cancels came on both sides of the end', sum('after the end') >= 5 && sum('before the end') >= 5);
  verdict('9', 'the cancel is 200, one end stands, counters and results agree');

  // The receiver answers its first delivery 503: it comes again after half a minute.
  let ends = [];
  for (let waited = 0; waited < 75; waited += 5) {
    ends = inside(`${HOOKS}/__deliveries`).filter((d) => d.path === '/082' && d.answered < 300 && d.event !== 'job.progress');
    const got = new Set(ends.map((d) => d.body?.job?.id));
    if ([...finals.keys()].every((id) => got.has(id))) break;
    await sleep(5000);
  }
  for (const [id, stateOf] of finals) {
    const mine = ends.filter((d) => d.body?.job?.id === id);
    const distinct = new Set(mine.map((d) => d.delivery));
    must('9w', distinct.size === 1 && mine.every((d) => d.body.job.state === stateOf && d.verified),
      () => `job ${id} ended ${stateOf}: ${distinct.size} end events ${mine.map((d) => `${d.event}/${d.body.job.state}`).join(' ')}`);
  }
  verdict('9w', `one end event for each job, of the job's state (${finals.size} jobs)`);
});

await section('10: cancel beside cancel, list and items', async () => {
  for (let i = 1; i <= 40 && !late(930); i += 1) {
    const made = await post('/v1/jobs', { type: 'batch', defaults: { level: 0 },
      urls: [`http://try-e.test/page/8001${i}?ms=200`, `http://try-e.test/page/8002${i}?ms=200`] });
    must('10', made.status === 201, () => `round ${i}: ${show(made)}`);
    if (made.status !== 201) continue;
    const id = made.body.id;
    await sleep(between(0, 600));
    const request = (method, path) => ({ method, path, token: CLIENT });
    const all = await Promise.all([
      send(request('POST', `/v1/jobs/${id}/cancel`)), send(request('POST', `/v1/jobs/${id}/cancel`)),
      send(request('GET', '/v1/jobs?limit=5')), send(request('GET', `/v1/jobs/${id}/items`)),
    ]);
    must('10', all.every((a) => a.status === 200), () => `round ${i}: ${all.map(show).join(' || ')}`);
    const listed = all[2].body?.jobs?.filter((j) => j.id === id) ?? [];
    const sound = (job) => job.items.total === job.items.succeeded + job.items.failed + job.items.cancelled + job.items.pending
      && ENDED.includes(job.state) === !!job.finished_at;
    must('10', listed.length === 1 && sound(listed[0]), () => `round ${i}: listed: ${JSON.stringify(listed).slice(0, 500)}`);
    must('10', all[3].body?.items?.length === 2, () => `round ${i}: items: ${show(all[3])}`);
    const done = await jobEnd(id);
    for (const a of all.slice(0, 2)) {
      must('10', !ENDED.includes(a.body?.state) || (a.body.state === done.body?.state && a.body.finished_at === done.body?.finished_at),
        () => `round ${i}: a cancel said ${a.body?.state}, later ${done.body?.state}`);
    }
    if (!ENDED.includes(done.body?.state)) { must('10', false, () => `round ${i}: it never ended: ${show(done)}`); await cancelAndWait(id); }
  }
  verdict('10', 'all 200, the job once in the list and sound, one end');
  const log = siteLog('try-e.test');
  const count = new Map();
  for (const one of log) count.set(one.url, (count.get(one.url) ?? 0) + 1);
  for (const [url, n] of count) must(0, n === 1 || !/\/page\/(8|9)00/.test(url), () => `${url} was asked ${n} times by a job`);
});

// --- F: purge and send -------------------------------------------------------
await section('14-16: purge beside a fetch, a cached fetch and the end of a job', async () => {
  const key = await newKey(['fetch', 'jobs']);
  const purge = { method: 'POST', path: '/v1/admin/purge', token: ADMIN, body: { key_id: key.id } };
  const fetch = (url) => ({ method: 'POST', path: '/v1/fetch', token: key.token, body: { url, level: 0, include: ['raw'], cache_ttl_s: 600 } });
  const seen = tally();
  async function whole(n, id, what) {
    const stored = await get(`/v1/results/${id}`, key.token);
    must(n, stored.status === 404 || (stored.status === 200 && stored.body?.state === 'finished'), () => `${what}: the result: ${show(stored)}`);
    if (stored.status !== 200) { seen.add(`${n} gone`); return; }
    seen.add(`${n} stays`);
    for (const [kind, artifact] of Object.entries(stored.body?.artifacts ?? {})) {
      const file = await get(`/v1/artifacts/${artifact}`, key.token);
      must(n, file.status === 200, () => `${what}: the result stays, its ${kind} is ${show(file)}`);
    }
  }
  for (let i = 1; i <= 30 && !late(960); i += 1) {
    const url = `http://try-a.test/page/${i}?ms=60&p=fresh`;
    const offset = between(-10, 130);
    const [got, gone] = await pair(fetch(url), purge, offset);
    must('14', gone.status === 200, () => `round ${i}: purge: ${show(gone)}`);
    must('14', got.status === 200 && got.body?.outcome === 'ok', () => `round ${i} (+${offset} ms): fetch: ${show(got)}`);
    if (got.status === 200) await whole('14', got.body.id, `round ${i} (+${offset} ms)`);
    // What the cache says next has its body.
    const next = await send(fetch(url));
    must('14', next.status === 200 && String(next.body?.raw_body).includes(`This is page ${i}.`), () => `round ${i}: the same again: ${show(next)}`);
  }
  phase('purges came before and after a fresh fetch was stored', seen.of('14 gone') >= 1 && seen.of('14 stays') >= 1);
  verdict('14', 'purge and fetch both 200; the result is whole or gone');

  for (let i = 1; i <= 40 && !late(990); i += 1) {
    const url = `http://try-a.test/page/${i}?ms=10&p=hit`;
    const filled = await send(fetch(url));
    const offset = between(-6, 20);
    const [got, gone] = await pair(fetch(url), purge, offset);
    must('15', filled.status === 200 && gone.status === 200, () => `round ${i}: fill ${show(filled)} purge ${show(gone)}`);
    const sound = got.status === 200 && got.body?.outcome === 'ok' && String(got.body?.raw_body).includes(`This is page ${i}.`);
    must('15', sound, () => `round ${i} (+${offset} ms): the cached fetch: ${show(got)}`);
    if (got.status === 200) { seen.add(`cached ${got.body.cached}`); await whole('15', got.body.id, `round ${i} (+${offset} ms) cached ${got.body.cached}`); }
  }
  phase('purges came before and after the cache was read', seen.of('cached true') >= 1 && seen.of('cached false') >= 1);
  verdict('15', 'a cached fetch beside a purge is 200 with its body');

  let delay = null;
  for (let i = 0; i <= 25 && !late(1030); i += 1) {
    const made = await post('/v1/jobs', { type: 'batch', urls: [`http://try-a.test/page/${i}?ms=200&p=job`], defaults: { level: 0, include: ['raw'] } }, key.token);
    must('16', made.status === 201, () => `round ${i}: ${show(made)}`);
    if (made.status !== 201) continue;
    const id = made.body.id;
    if (delay === null) {
      const t0 = Date.now();
      await jobEnd(id, key.token, 60, 15);
      delay = Date.now() - t0;
      await send(purge);
      continue;
    }
    await sleep(Math.max(0, Math.round(delay)));
    const gone = i % 5 === 0 ? (await pair(purge, purge, between(-2, 2))) : [await send(purge)];
    must('16', gone.every((a) => a.status === 200), () => `round ${i}: purge: ${gone.map(show).join(' || ')}`);
    const took = gone.reduce((s, a) => s + (a.body?.jobs ?? 0), 0);
    delay += (took > 0 ? -1 : 1) * between(8, 30);
    const look = await jobUntil(id, key.token, (j) => ENDED.includes(j.state), 60);
    seen.add(`job ${look.status === 404 ? 'gone' : 'stays'}`);
    must('16', look.status === 404 || (look.status === 200 && ENDED.includes(look.body?.state)), () => `round ${i}: the job: ${show(look)}`);
    if (look.status === 200) {
      const items = await get(`/v1/jobs/${id}/items`, key.token);
      must('16', items.status === 404 || (items.status === 200 && items.body?.items?.length === 1), () => `round ${i}: items: ${show(items)}`);
      for (const item of items.body?.items ?? []) {
        if (item.request_id) await whole('16', item.request_id, `round ${i}: item of a job that stays`);
      }
      // A job that stays is whole: its result is there unless the job goes too.
      const still = await get(`/v1/jobs/${id}`, key.token);
      if (still.status === 200) {
        for (const item of items.body?.items ?? []) {
          const stored = await get(`/v1/results/${item.request_id}`, key.token);
          must('16', stored.status === 200, () => `round ${i}: the job is there and its item's result is ${show(stored)}`);
        }
      }
      await send(purge);
    }
  }
  say(`     ${seen.text()}`);
  phase('purges came on both sides of a job end', seen.of('job gone') >= 1 && seen.of('job stays') >= 1);
  verdict('16', 'a purge beside the end of a job: the job is gone or whole');
});

for (const line of odd) must(0, false, line);
if (odd.length === 0) must(0, true, '');
verdict(0, `no 500 and no request without an answer (${sent} requests); no job page asked twice`);
say(`     ${failed} not ok, ${unmet} not met, after ${since()} s`);
process.exitCode = failed > 0 ? 1 : unmet > 0 ? 4 : 0;
JS

seed="${QA_SEED:-$((($(date +%s) % 2147480000) + 1))}"
BASE="$(base)" RUN_DIR="$(run_dir)" WORLD="${WORLD}" HOOKS="${HOOKS}" HOOK_SECRET="${HOOK_SECRET}" SEED="${seed}" \
    timeout 1500 node "${work}/pairs.mjs"
code=$?
case "${code}" in
0) pass "the pairs: every expectation above held" ;;
1) fail "the pairs: see the lines 'not ok' above" ;;
4) not_met "the pairs: see the lines 'NOT MET' above" ;;
*) fail "the pairs: the program ended with ${code}" ;;
esac

# The items' results are read with the client's key: only its jobs have them.
BOOKS_ONLY="AND j.api_key_id = '$(client | cut -d_ -f2)'"
books
note "sessions left: $(sql "SELECT count(*) FROM sessions WHERE expires_at > now()" 2>&1 | head -c 200)"
note "why requests ended: $(sql "SELECT string_agg(x, ' ') FROM (SELECT coalesce(r.outcome,'-') || ':' || count(*) AS x FROM requests r GROUP BY r.outcome) t" 2>&1 | head -c 300)"
klog | grep '"level":"WARN"' | cut -c 1-300 | sort -u -t: -k 4 | head -n 10 | sed 's/^/     | /'
finish
